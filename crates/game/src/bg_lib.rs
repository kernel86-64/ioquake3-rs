//! QVM-safe formatting, string, and numeric utilities ported from
//! `code/game/bg_lib.c`, plus the native Rust server-game ABI traits and
//! snapshot types from `code/game/g_public.h`.
//!
//! All functions in this module are panic-free, `unsafe`-free, and deterministic
//! so game logic can run identically across native hosts without depending on
//! C variadic arguments or platform `libc` quirks.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;

/// Server-game ABI version (`GAME_API_VERSION` in `code/game/g_public.h`).
pub const GAME_API_VERSION: i32 = 8;

/// Do not send this entity to clients, even if it has effects (`SVF_NOCLIENT`).
pub const SVF_NOCLIENT: i32 = 0x0000_0001;
/// Interpret `singleClient` as a 32-bit client bitmask (`SVF_CLIENTMASK`).
pub const SVF_CLIENTMASK: i32 = 0x0000_0002;
/// Set if the entity belongs to a bot client (`SVF_BOT`).
pub const SVF_BOT: i32 = 0x0000_0008;
/// Broadcast this entity to all connected clients (`SVF_BROADCAST`).
pub const SVF_BROADCAST: i32 = 0x0000_0020;
/// Merge a second PVS at `origin2` into client snapshots (`SVF_PORTAL`).
pub const SVF_PORTAL: i32 = 0x0000_0040;
/// Use `currentOrigin` instead of `s.origin` when linking (`SVF_USE_CURRENT_ORIGIN`).
pub const SVF_USE_CURRENT_ORIGIN: i32 = 0x0000_0080;
/// Only send this entity to `singleClient` (`SVF_SINGLECLIENT`).
pub const SVF_SINGLECLIENT: i32 = 0x0000_0100;
/// Do not send `CS_SERVERINFO` updates to this client (`SVF_NOSERVERINFO`).
pub const SVF_NOSERVERINFO: i32 = 0x0000_0200;
/// Use a capsule rather than an axis-aligned box for collision (`SVF_CAPSULE`).
pub const SVF_CAPSULE: i32 = 0x0000_0400;
/// Send this entity to every client except `singleClient` (`SVF_NOTSINGLECLIENT`).
pub const SVF_NOTSINGLECLIENT: i32 = 0x0000_0800;

/// Maximum decimal precision accepted by [`q_vsnprintf`] floating-point
/// conversions to prevent unbounded allocation from hostile format strings.
const MAX_FLOAT_PRECISION: usize = 128;

// ============================================================================
// bg_lib.c Printf Engine
// ============================================================================

/// Typed format argument passed to [`q_vsnprintf`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FmtArg<'a> {
    /// Signed 64-bit integer value (`%d`, `%i`, dynamic `*` width/precision).
    Int(i64),
    /// Unsigned 64-bit integer value (`%u`, `%x`, `%X`, `%o`).
    Uint(u64),
    /// Double-precision floating-point value (`%f`, `%F`, `%e`, `%E`, `%g`, `%G`).
    Float(f64),
    /// UTF-8 string slice (`%s`).
    Str(&'a str),
    /// Single Unicode scalar value (`%c`).
    Char(char),
}

impl From<i32> for FmtArg<'_> {
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<i64> for FmtArg<'_> {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<u32> for FmtArg<'_> {
    fn from(value: u32) -> Self {
        Self::Uint(u64::from(value))
    }
}

impl From<u64> for FmtArg<'_> {
    fn from(value: u64) -> Self {
        Self::Uint(value)
    }
}

impl From<f32> for FmtArg<'_> {
    fn from(value: f32) -> Self {
        Self::Float(f64::from(value))
    }
}

impl From<f64> for FmtArg<'_> {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl<'a> From<&'a str> for FmtArg<'a> {
    fn from(value: &'a str) -> Self {
        Self::Str(value)
    }
}

impl From<char> for FmtArg<'_> {
    fn from(value: char) -> Self {
        Self::Char(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Align {
    Right,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignMode {
    NegativeOnly,
    AlwaysPlus,
    SpaceForPositive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PadKind {
    Space,
    Zero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AltForm {
    Normal,
    Alternate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaseMode {
    Lower,
    Upper,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FloatStyle {
    Fixed,
    Scientific,
    Shortest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntRadix {
    Octal,
    Decimal,
    Hex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FmtSpec {
    align: Align,
    sign: SignMode,
    pad: PadKind,
    alt: AltForm,
    width: usize,
    precision: Option<usize>,
}

impl Default for FmtSpec {
    fn default() -> Self {
        Self {
            align: Align::Right,
            sign: SignMode::NegativeOnly,
            pad: PadKind::Space,
            alt: AltForm::Normal,
            width: 0,
            precision: None,
        }
    }
}

/// Output buffer that enforces a strict UTF-8-safe byte length ceiling.
struct BoundedBuf {
    out: String,
    max_len: usize,
    truncated: bool,
}

impl BoundedBuf {
    fn new(max_len: usize) -> Self {
        Self {
            out: String::with_capacity(max_len.min(256)),
            max_len,
            truncated: max_len == 0,
        }
    }

    fn push_char(&mut self, ch: char) {
        if self.truncated {
            return;
        }
        if self.out.len().saturating_add(ch.len_utf8()) <= self.max_len {
            self.out.push(ch);
        } else {
            self.truncated = true;
        }
    }

    fn push_str(&mut self, s: &str) {
        if self.truncated {
            return;
        }
        if self.out.len().saturating_add(s.len()) <= self.max_len {
            self.out.push_str(s);
            return;
        }
        for ch in s.chars() {
            if self.out.len().saturating_add(ch.len_utf8()) <= self.max_len {
                self.out.push(ch);
            } else {
                self.truncated = true;
                break;
            }
        }
    }

    fn push_repeat(&mut self, ch: char, count: usize) {
        for _ in 0..count {
            if self.truncated {
                break;
            }
            self.push_char(ch);
        }
    }

    fn into_string(self) -> String {
        self.out
    }
}

struct ArgCursor<'a> {
    args: &'a [FmtArg<'a>],
    index: usize,
}

impl<'a> ArgCursor<'a> {
    const fn new(args: &'a [FmtArg<'a>]) -> Self {
        Self { args, index: 0 }
    }

    fn next(&mut self) -> Option<FmtArg<'a>> {
        let arg = self.args.get(self.index).copied();
        if arg.is_some() {
            self.index = self.index.saturating_add(1);
        }
        arg
    }

    fn next_i64(&mut self) -> i64 {
        match self.next() {
            Some(FmtArg::Int(v)) => v,
            Some(FmtArg::Uint(v)) => i64::from_ne_bytes(v.to_ne_bytes()),
            Some(FmtArg::Char(c)) => i64::from(u32::from(c)),
            Some(FmtArg::Float(_) | FmtArg::Str(_)) | None => 0,
        }
    }

    fn next_u64(&mut self) -> u64 {
        match self.next() {
            Some(FmtArg::Uint(v)) => v,
            Some(FmtArg::Int(v)) => u64::from_ne_bytes(v.to_ne_bytes()),
            Some(FmtArg::Char(c)) => u64::from(u32::from(c)),
            Some(FmtArg::Float(_) | FmtArg::Str(_)) | None => 0,
        }
    }

    fn next_f64(&mut self) -> f64 {
        match self.next() {
            Some(FmtArg::Float(v)) => v,
            Some(FmtArg::Int(v)) => {
                // Use decimal conversion for full-range i64 without `as` casts.
                format!("{v}").parse::<f64>().unwrap_or(0.0)
            }
            Some(FmtArg::Uint(v)) => format!("{v}").parse::<f64>().unwrap_or(0.0),
            Some(FmtArg::Str(_) | FmtArg::Char(_)) | None => 0.0,
        }
    }

    fn next_str(&mut self) -> &'a str {
        match self.next() {
            Some(FmtArg::Str(s)) => s,
            Some(FmtArg::Int(_) | FmtArg::Uint(_) | FmtArg::Float(_) | FmtArg::Char(_)) | None => {
                ""
            }
        }
    }

    fn next_char(&mut self) -> Option<char> {
        match self.next() {
            Some(FmtArg::Char(c)) => Some(c),
            Some(FmtArg::Int(v)) => u32::try_from(v).ok().and_then(char::from_u32),
            Some(FmtArg::Uint(v)) => u32::try_from(v).ok().and_then(char::from_u32),
            Some(FmtArg::Str(s)) => s.chars().next(),
            Some(FmtArg::Float(_)) | None => None,
        }
    }
}

/// Formats `fmt` using Quake III `Q_vsnprintf` (`code/game/bg_lib.c`) semantics
/// and truncates the resulting string safely on a UTF-8 character boundary so
/// that `result.len() <= max_len`.
///
/// Supported conversion specifiers:
/// - Signed integers: `%d`, `%i`
/// - Unsigned integers: `%u`, `%x`, `%X`, `%o`
/// - Floating-point: `%f`, `%F`, `%e`, `%E`, `%g`, `%G`
/// - Strings and characters: `%s`, `%c`
/// - Literal percent: `%%`
///
/// Supported modifiers:
/// - Flags: `-` (left-align), `+` (always show sign), ` ` (leading space for
///   non-negative numbers), `0` (zero-pad), `#` (alternate form)
/// - Width and `.precision` (literal digits or dynamic `*`)
/// - Standard C length modifiers (`h`, `hh`, `l`, `ll`, `L`, `z`)
///
/// Missing arguments safely fall back to zero / empty output without panicking.
/// Unknown conversion specifiers and incomplete trailing `%` sequences are
/// skipped cleanly, matching `bg_lib.c`'s `dopr`.
#[must_use]
pub fn q_vsnprintf(fmt: &str, args: &[FmtArg<'_>], max_len: usize) -> String {
    let mut buf = BoundedBuf::new(max_len);
    let mut cursor = ArgCursor::new(args);
    let mut chars = fmt.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch != '%' {
            buf.push_char(ch);
            continue;
        }

        let spec = parse_spec(&mut chars, &mut cursor);
        let Some(conv) = chars.next() else {
            break;
        };

        match conv {
            '%' => buf.push_char('%'),
            'd' | 'i' => {
                let value = cursor.next_i64();
                format_signed_int(&mut buf, value, spec);
            }
            'u' => {
                let value = cursor.next_u64();
                format_unsigned_int(&mut buf, value, IntRadix::Decimal, CaseMode::Lower, spec);
            }
            'x' => {
                let value = cursor.next_u64();
                format_unsigned_int(&mut buf, value, IntRadix::Hex, CaseMode::Lower, spec);
            }
            'X' => {
                let value = cursor.next_u64();
                format_unsigned_int(&mut buf, value, IntRadix::Hex, CaseMode::Upper, spec);
            }
            'o' => {
                let value = cursor.next_u64();
                format_unsigned_int(&mut buf, value, IntRadix::Octal, CaseMode::Lower, spec);
            }
            'f' => {
                let value = cursor.next_f64();
                format_float(&mut buf, value, FloatStyle::Fixed, CaseMode::Lower, spec);
            }
            'F' => {
                let value = cursor.next_f64();
                format_float(&mut buf, value, FloatStyle::Fixed, CaseMode::Upper, spec);
            }
            'e' => {
                let value = cursor.next_f64();
                format_float(
                    &mut buf,
                    value,
                    FloatStyle::Scientific,
                    CaseMode::Lower,
                    spec,
                );
            }
            'E' => {
                let value = cursor.next_f64();
                format_float(
                    &mut buf,
                    value,
                    FloatStyle::Scientific,
                    CaseMode::Upper,
                    spec,
                );
            }
            'g' => {
                let value = cursor.next_f64();
                format_float(&mut buf, value, FloatStyle::Shortest, CaseMode::Lower, spec);
            }
            'G' => {
                let value = cursor.next_f64();
                format_float(&mut buf, value, FloatStyle::Shortest, CaseMode::Upper, spec);
            }
            's' => {
                let value = cursor.next_str();
                format_str(&mut buf, value, spec);
            }
            'c' => {
                if let Some(ch_arg) = cursor.next_char() {
                    format_char(&mut buf, ch_arg, spec);
                }
            }
            _ => {
                // Unknown specifier: skip without consuming an argument, matching bg_lib.c.
            }
        }
    }

    buf.into_string()
}

fn parse_spec(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    cursor: &mut ArgCursor<'_>,
) -> FmtSpec {
    let mut spec = FmtSpec::default();

    // 1. Flags
    while let Some(&c) = chars.peek() {
        match c {
            '-' => spec.align = Align::Left,
            '+' => spec.sign = SignMode::AlwaysPlus,
            ' ' => {
                if spec.sign == SignMode::NegativeOnly {
                    spec.sign = SignMode::SpaceForPositive;
                }
            }
            '#' => spec.alt = AltForm::Alternate,
            '0' => spec.pad = PadKind::Zero,
            _ => break,
        }
        chars.next();
    }

    // 2. Minimum field width
    if chars.peek() == Some(&'*') {
        chars.next();
        let dyn_width = cursor.next_i64();
        if dyn_width < 0 {
            spec.align = Align::Left;
        }
        spec.width = usize::try_from(dyn_width.unsigned_abs()).unwrap_or(usize::MAX);
    } else {
        while let Some(&c) = chars.peek() {
            let Some(digit) = c.to_digit(10) else {
                break;
            };
            chars.next();
            let d = usize::try_from(digit).unwrap_or(0);
            spec.width = spec.width.saturating_mul(10).saturating_add(d);
        }
    }

    // 3. Precision
    if chars.peek() == Some(&'.') {
        chars.next();
        if chars.peek() == Some(&'*') {
            chars.next();
            let dyn_prec = cursor.next_i64();
            if dyn_prec >= 0 {
                spec.precision = Some(usize::try_from(dyn_prec).unwrap_or(usize::MAX));
            }
        } else {
            let mut prec = 0_usize;
            while let Some(&c) = chars.peek() {
                let Some(digit) = c.to_digit(10) else {
                    break;
                };
                chars.next();
                let d = usize::try_from(digit).unwrap_or(0);
                prec = prec.saturating_mul(10).saturating_add(d);
            }
            spec.precision = Some(prec);
        }
    }

    // 4. Optional C length modifiers (h, hh, l, ll, L, z, j, t)
    match chars.peek().copied() {
        Some('h') => {
            chars.next();
            if chars.peek() == Some(&'h') {
                chars.next();
            }
        }
        Some('l') => {
            chars.next();
            if chars.peek() == Some(&'l') {
                chars.next();
            }
        }
        Some('L' | 'z' | 'j' | 't') => {
            chars.next();
        }
        _ => {}
    }

    spec
}

fn format_str(buf: &mut BoundedBuf, value: &str, spec: FmtSpec) {
    let slice = match spec.precision {
        Some(max_chars) => {
            let byte_end = value
                .char_indices()
                .nth(max_chars)
                .map_or(value.len(), |(idx, _)| idx);
            &value[..byte_end]
        }
        None => value,
    };

    let char_count = slice.chars().count();
    let pad_len = spec.width.saturating_sub(char_count);

    match spec.align {
        Align::Right => {
            buf.push_repeat(' ', pad_len);
            buf.push_str(slice);
        }
        Align::Left => {
            buf.push_str(slice);
            buf.push_repeat(' ', pad_len);
        }
    }
}

fn format_char(buf: &mut BoundedBuf, ch: char, spec: FmtSpec) {
    let pad_len = spec.width.saturating_sub(1);
    match spec.align {
        Align::Right => {
            buf.push_repeat(' ', pad_len);
            buf.push_char(ch);
        }
        Align::Left => {
            buf.push_char(ch);
            buf.push_repeat(' ', pad_len);
        }
    }
}

fn format_signed_int(buf: &mut BoundedBuf, value: i64, spec: FmtSpec) {
    let sign = if value < 0 {
        "-"
    } else {
        match spec.sign {
            SignMode::NegativeOnly => "",
            SignMode::AlwaysPlus => "+",
            SignMode::SpaceForPositive => " ",
        }
    };
    let mag = value.unsigned_abs();
    emit_int_digits(buf, sign, "", mag, IntRadix::Decimal, CaseMode::Lower, spec);
}

fn format_unsigned_int(
    buf: &mut BoundedBuf,
    value: u64,
    radix: IntRadix,
    case: CaseMode,
    spec: FmtSpec,
) {
    let prefix = if spec.alt == AltForm::Alternate && value != 0 {
        match (radix, case) {
            (IntRadix::Hex, CaseMode::Lower) => "0x",
            (IntRadix::Hex, CaseMode::Upper) => "0X",
            (IntRadix::Octal, _) => "0",
            (IntRadix::Decimal, _) => "",
        }
    } else {
        ""
    };
    emit_int_digits(buf, "", prefix, value, radix, case, spec);
}

fn emit_int_digits(
    buf: &mut BoundedBuf,
    sign: &str,
    prefix: &str,
    mag: u64,
    radix: IntRadix,
    case: CaseMode,
    spec: FmtSpec,
) {
    let digits = if mag == 0 && spec.precision == Some(0) {
        if radix == IntRadix::Octal && spec.alt == AltForm::Alternate {
            String::from("0")
        } else {
            String::new()
        }
    } else {
        match (radix, case) {
            (IntRadix::Decimal, _) => format!("{mag}"),
            (IntRadix::Octal, _) => format!("{mag:o}"),
            (IntRadix::Hex, CaseMode::Lower) => format!("{mag:x}"),
            (IntRadix::Hex, CaseMode::Upper) => format!("{mag:X}"),
        }
    };

    let prec_zeros = spec.precision.unwrap_or(0).saturating_sub(digits.len());
    // Alternate octal prefix "0" is redundant if precision already inserts a leading zero.
    let effective_prefix = if radix == IntRadix::Octal && prec_zeros > 0 {
        ""
    } else {
        prefix
    };

    let core_len = sign
        .len()
        .saturating_add(effective_prefix.len())
        .saturating_add(prec_zeros)
        .saturating_add(digits.len());
    let pad_len = spec.width.saturating_sub(core_len);
    let zero_pad_width =
        spec.pad == PadKind::Zero && spec.align == Align::Right && spec.precision.is_none();

    match spec.align {
        Align::Left => {
            buf.push_str(sign);
            buf.push_str(effective_prefix);
            buf.push_repeat('0', prec_zeros);
            buf.push_str(&digits);
            buf.push_repeat(' ', pad_len);
        }
        Align::Right if zero_pad_width => {
            buf.push_str(sign);
            buf.push_str(effective_prefix);
            buf.push_repeat('0', pad_len);
            buf.push_str(&digits);
        }
        Align::Right => {
            buf.push_repeat(' ', pad_len);
            buf.push_str(sign);
            buf.push_str(effective_prefix);
            buf.push_repeat('0', prec_zeros);
            buf.push_str(&digits);
        }
    }
}

fn format_float(
    buf: &mut BoundedBuf,
    value: f64,
    style: FloatStyle,
    case: CaseMode,
    spec: FmtSpec,
) {
    let sign = if value.is_sign_negative() {
        "-"
    } else {
        match spec.sign {
            SignMode::NegativeOnly => "",
            SignMode::AlwaysPlus => "+",
            SignMode::SpaceForPositive => " ",
        }
    };

    if !value.is_finite() {
        let label = match (value.is_nan(), case) {
            (true, CaseMode::Lower) => "nan",
            (true, CaseMode::Upper) => "NAN",
            (false, CaseMode::Lower) => "inf",
            (false, CaseMode::Upper) => "INF",
        };
        let pad_len = spec
            .width
            .saturating_sub(sign.len().saturating_add(label.len()));
        match spec.align {
            Align::Left => {
                buf.push_str(sign);
                buf.push_str(label);
                buf.push_repeat(' ', pad_len);
            }
            Align::Right => {
                buf.push_repeat(' ', pad_len);
                buf.push_str(sign);
                buf.push_str(label);
            }
        }
        return;
    }

    let abs = value.abs();
    let body = match style {
        FloatStyle::Fixed => {
            let prec = spec.precision.unwrap_or(6).min(MAX_FLOAT_PRECISION);
            let mut s = format!("{abs:.prec$}");
            if prec == 0 && spec.alt == AltForm::Alternate && !s.contains('.') {
                s.push('.');
            }
            s
        }
        FloatStyle::Scientific => {
            let prec = spec.precision.unwrap_or(6).min(MAX_FLOAT_PRECISION);
            format_scientific_body(abs, prec, case, spec.alt, TrimZeros::Keep)
        }
        FloatStyle::Shortest => {
            let sig = spec.precision.unwrap_or(6).clamp(1, MAX_FLOAT_PRECISION);
            format_shortest_body(abs, sig, case, spec.alt)
        }
    };

    let pad_len = spec
        .width
        .saturating_sub(sign.len().saturating_add(body.len()));

    match spec.align {
        Align::Left => {
            buf.push_str(sign);
            buf.push_str(&body);
            buf.push_repeat(' ', pad_len);
        }
        Align::Right if spec.pad == PadKind::Zero => {
            buf.push_str(sign);
            buf.push_repeat('0', pad_len);
            buf.push_str(&body);
        }
        Align::Right => {
            buf.push_repeat(' ', pad_len);
            buf.push_str(sign);
            buf.push_str(&body);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrimZeros {
    Keep,
    StripTrailing,
}

fn format_scientific_body(
    abs: f64,
    prec: usize,
    case: CaseMode,
    alt: AltForm,
    trim: TrimZeros,
) -> String {
    let raw = format!("{abs:.prec$e}");
    let (mantissa_raw, exp_str) = raw.split_once('e').unwrap_or((raw.as_str(), "0"));
    let exp = exp_str.parse::<i32>().unwrap_or(0);

    let mut mantissa = mantissa_raw.to_owned();
    if trim == TrimZeros::StripTrailing && alt == AltForm::Normal && mantissa.contains('.') {
        trim_fractional_zeros(&mut mantissa);
    } else if alt == AltForm::Alternate && !mantissa.contains('.') {
        mantissa.push('.');
    }

    let exp_char = match case {
        CaseMode::Lower => 'e',
        CaseMode::Upper => 'E',
    };
    let exp_sign = if exp < 0 { '-' } else { '+' };
    let exp_abs = exp.unsigned_abs();
    format!("{mantissa}{exp_char}{exp_sign}{exp_abs:02}")
}

fn format_shortest_body(abs: f64, sig: usize, case: CaseMode, alt: AltForm) -> String {
    let sci_prec = sig.saturating_sub(1);
    let raw = format!("{abs:.sci_prec$e}");
    let (_, exp_str) = raw.split_once('e').unwrap_or((raw.as_str(), "0"));
    let exp = exp_str.parse::<i32>().unwrap_or(0);
    let sig_i32 = i32::try_from(sig).unwrap_or(i32::MAX);

    if exp < -4 || exp >= sig_i32 {
        format_scientific_body(abs, sci_prec, case, alt, TrimZeros::StripTrailing)
    } else {
        let fixed_prec = usize::try_from(sig_i32 - 1 - exp).unwrap_or(0);
        let mut body = format!("{abs:.fixed_prec$}");
        if alt == AltForm::Normal && body.contains('.') {
            trim_fractional_zeros(&mut body);
        } else if alt == AltForm::Alternate && !body.contains('.') {
            body.push('.');
        }
        body
    }
}

fn trim_fractional_zeros(s: &mut String) {
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
}

// ============================================================================
// Numeric & String Utilities (bg_lib.c)
// ============================================================================

/// Parses a signed 32-bit integer matching Quake III `atoi`/`strtol` semantics
/// from `code/game/bg_lib.c`.
///
/// Behavior:
/// - Skips leading ASCII control/whitespace bytes (`<= b' '`), stopping at NUL.
/// - Accepts an optional leading `+` or `-` sign.
/// - Accepts an optional `0x` / `0X` prefix for hexadecimal integers; all other
///   inputs are parsed as base-10 (leading `0` does **not** select octal).
/// - Stops cleanly at the first non-digit character without panicking.
/// - Clamps out-of-range values to `i32::MIN..=i32::MAX`.
/// - Returns `0` for empty or non-numeric strings.
#[must_use]
pub fn q_atoi(s: &str) -> i32 {
    let bytes = trim_c_leading_ws(s.as_bytes());
    if bytes.is_empty() {
        return 0;
    }

    let (neg, rest) = match bytes[0] {
        b'+' => (false, &bytes[1..]),
        b'-' => (true, &bytes[1..]),
        _ => (false, bytes),
    };

    let (base, digits) =
        if rest.len() >= 2 && rest[0] == b'0' && (rest[1] == b'x' || rest[1] == b'X') {
            (16_i32, &rest[2..])
        } else {
            (10_i32, rest)
        };

    // Accumulate negatively so `i32::MIN` (-2_147_483_648) is represented
    // accurately before clamping positive overflow via `saturating_neg`.
    let mut acc = 0_i32;
    for &b in digits {
        let Some(digit) = parse_digit(b, base) else {
            break;
        };
        acc = acc.saturating_mul(base).saturating_sub(digit);
    }

    if neg { acc } else { acc.saturating_neg() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParseSign {
    Positive,
    Negative,
}

/// Parses a double-precision floating-point number matching Quake III
/// `atof`/`strtod` semantics from `code/game/bg_lib.c`.
///
/// Behavior:
/// - Skips leading ASCII control/whitespace bytes (`<= b' '`), stopping at NUL.
/// - Accepts an optional leading `+` or `-` sign.
/// - Handles case-insensitive `inf` / `infinity` and `nan`.
/// - Supports decimal floats with optional fractional part and `e`/`E`
///   exponents as well as hexadecimal floats (`0x` / `0X`) with optional `.`
///   and `p`/`P` binary exponents.
/// - Stops cleanly at trailing non-numeric characters without panicking.
/// - Returns `0.0` for empty or non-numeric strings.
#[must_use]
pub fn q_atof(s: &str) -> f64 {
    let bytes = trim_c_leading_ws(s.as_bytes());
    if bytes.is_empty() {
        return 0.0;
    }

    let (sign, rest) = match bytes[0] {
        b'+' => (ParseSign::Positive, &bytes[1..]),
        b'-' => (ParseSign::Negative, &bytes[1..]),
        _ => (ParseSign::Positive, bytes),
    };

    if starts_with_ignore_ascii_case(rest, b"nan") {
        return match sign {
            ParseSign::Positive => f64::NAN,
            ParseSign::Negative => -f64::NAN,
        };
    }
    if starts_with_ignore_ascii_case(rest, b"inf") {
        return match sign {
            ParseSign::Positive => f64::INFINITY,
            ParseSign::Negative => f64::NEG_INFINITY,
        };
    }

    let magnitude = if rest.len() >= 2 && rest[0] == b'0' && (rest[1] == b'x' || rest[1] == b'X') {
        parse_hex_float(&rest[2..])
    } else {
        parse_dec_float(rest)
    };

    match (magnitude, sign) {
        (None, _) => 0.0,
        (Some(mag), ParseSign::Positive) => mag,
        (Some(mag), ParseSign::Negative) => -mag,
    }
}

fn trim_c_leading_ws(bytes: &[u8]) -> &[u8] {
    let nul_pos = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let slice = &bytes[..nul_pos];
    let start = slice.iter().position(|&b| b > b' ').unwrap_or(slice.len());
    &slice[start..]
}

fn parse_digit(byte: u8, base: i32) -> Option<i32> {
    let val = match byte {
        b'0'..=b'9' => i32::from(byte - b'0'),
        b'a'..=b'f' => i32::from(byte - b'a') + 10,
        b'A'..=b'F' => i32::from(byte - b'A') + 10,
        _ => return None,
    };
    (val < base).then_some(val)
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn parse_hex_float(bytes: &[u8]) -> Option<f64> {
    let mut idx = 0_usize;
    let mut value = 0.0_f64;
    let mut has_digits = false;

    while idx < bytes.len() {
        let Some(digit) = parse_digit(bytes[idx], 16) else {
            break;
        };
        value = value * 16.0 + f64::from(digit);
        has_digits = true;
        idx += 1;
    }

    if bytes.get(idx) == Some(&b'.') {
        idx += 1;
        let mut place = 1.0_f64 / 16.0_f64;
        while idx < bytes.len() {
            let Some(digit) = parse_digit(bytes[idx], 16) else {
                break;
            };
            value += f64::from(digit) * place;
            place /= 16.0;
            has_digits = true;
            idx += 1;
        }
    }

    if !has_digits {
        return None;
    }

    if matches!(bytes.get(idx), Some(b'p' | b'P')) {
        let exp_start = idx + 1;
        if let Some(exp) = parse_signed_exponent(&bytes[exp_start..]) {
            let clamped = exp.clamp(-2048, 2048);
            value *= 2.0_f64.powi(clamped);
        }
    }

    Some(value)
}

fn parse_dec_float(bytes: &[u8]) -> Option<f64> {
    let mut idx = 0_usize;
    let mut has_digits = false;

    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        has_digits = true;
        idx += 1;
    }

    if bytes.get(idx) == Some(&b'.') {
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            has_digits = true;
            idx += 1;
        }
    }

    if !has_digits {
        return None;
    }

    let mut end = idx;
    if matches!(bytes.get(idx), Some(b'e' | b'E')) {
        let mut exp_idx = idx + 1;
        if matches!(bytes.get(exp_idx), Some(b'+' | b'-')) {
            exp_idx += 1;
        }
        let digit_start = exp_idx;
        while exp_idx < bytes.len() && bytes[exp_idx].is_ascii_digit() {
            exp_idx += 1;
        }
        if exp_idx > digit_start {
            end = exp_idx;
        }
    }

    let magnitude = std::str::from_utf8(&bytes[..end])
        .ok()
        .and_then(|token| token.parse::<f64>().ok())
        .unwrap_or(0.0);

    Some(magnitude)
}

fn parse_signed_exponent(bytes: &[u8]) -> Option<i32> {
    if bytes.is_empty() {
        return None;
    }
    let (neg, rest) = match bytes[0] {
        b'+' => (false, &bytes[1..]),
        b'-' => (true, &bytes[1..]),
        _ => (false, bytes),
    };
    let mut has_digits = false;
    let mut acc = 0_i32;
    for &b in rest {
        let Some(digit) = parse_digit(b, 10) else {
            break;
        };
        has_digits = true;
        acc = acc.saturating_mul(10).saturating_sub(digit);
    }
    if !has_digits {
        return None;
    }
    Some(if neg { acc } else { acc.saturating_neg() })
}

/// Performs an ASCII case-insensitive lexicographical comparison of `a` and
/// `b` (Rust `Ordering` counterpart of Quake III `Q_stricmp`).
#[must_use]
pub fn q_stricmp_cmp(a: &str, b: &str) -> Ordering {
    a.bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()))
}

/// Performs an ASCII case-insensitive lexicographical comparison of at most the
/// first `n` bytes of `a` and `b` (Rust `Ordering` counterpart of Quake III
/// `Q_stricmpn`).
#[must_use]
pub fn q_strnicmp_cmp(a: &str, b: &str, n: usize) -> Ordering {
    a.bytes()
        .take(n)
        .map(|byte| byte.to_ascii_lowercase())
        .cmp(b.bytes().take(n).map(|byte| byte.to_ascii_lowercase()))
}

/// Sorts `slice` deterministically and stably using `cmp` (safe Rust
/// counterpart of `bg_lib.c` `qsort`).
pub fn q_sort<T, F>(slice: &mut [T], cmp: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    slice.sort_by(cmp);
}

// ============================================================================
// Server-Game ABI (g_public.h)
// ============================================================================

/// Distinguishes a client's initial connection from a reconnect across a map
/// change (`firstTime` argument to `GAME_CLIENT_CONNECT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GameConnectKind {
    /// Brand-new connection to the server (`firstTime == qtrue`).
    FirstTime,
    /// Existing client reconnecting after a map transition (`firstTime == qfalse`).
    Reconnect,
}

/// Distinguishes human players from server-managed bots (`isBot` argument to
/// `GAME_CLIENT_CONNECT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GameBotKind {
    /// Human network or local player (`isBot == qfalse`).
    Human,
    /// Server-side AI bot (`isBot == qtrue`).
    Bot,
}

/// Indicates whether `GAME_INIT` / `GAME_SHUTDOWN` is a full level transition
/// or an in-place warmup/map restart (`restart` argument).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GameRestartMode {
    /// Full level load or shutdown (`restart == 0`).
    Normal,
    /// Warmup or `map_restart` transition (`restart != 0`).
    WarmupRestart,
}

/// Area-portal open/closed state passed to `G_ADJUST_AREA_PORTAL_STATE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AreaPortalState {
    /// Portal blocks visibility/sound between areas (`open == qfalse`).
    Closed,
    /// Portal allows visibility/sound between areas (`open == qtrue`).
    Open,
}

/// Native Rust server-game export interface covering all 11 Quake III Arena
/// `gameExport_t` entry points defined in `code/game/g_public.h`.
pub trait GameExport {
    /// `GAME_INIT`: initializes level state, entities, and rules.
    fn init_game(&mut self, level_time: i32, random_seed: i32, restart: GameRestartMode);

    /// `GAME_SHUTDOWN`: tears down level state and flushes session data.
    fn shutdown_game(&mut self, restart: GameRestartMode);

    /// `GAME_CLIENT_CONNECT`: validates a connecting client.
    ///
    /// # Errors
    ///
    /// Returns `Err(reason)` if the server should reject the connection with
    /// the given denial message.
    fn client_connect(
        &mut self,
        client_num: usize,
        first_time: GameConnectKind,
        bot: GameBotKind,
        userinfo: &str,
    ) -> Result<(), String>;

    /// `GAME_CLIENT_BEGIN`: spawns a connected client into the active world.
    fn client_begin(&mut self, client_num: usize);

    /// `GAME_CLIENT_USERINFO_CHANGED`: updates player name, model, and settings
    /// from the new `userinfo` string.
    fn client_userinfo_changed(&mut self, client_num: usize, userinfo: &str);

    /// `GAME_CLIENT_DISCONNECT`: removes a client from the world and updates
    /// match state.
    fn client_disconnect(&mut self, client_num: usize);

    /// `GAME_CLIENT_COMMAND`: handles a client-issued console/chat command.
    fn client_command(&mut self, client_num: usize, cmd: &str);

    /// `GAME_CLIENT_THINK`: runs one player-movement / weapon command tick.
    fn client_think(&mut self, client_num: usize, cmd: &UserCmd);

    /// `GAME_RUN_FRAME`: advances the server simulation to `level_time` (ms).
    fn run_frame(&mut self, level_time: i32);

    /// `GAME_CONSOLE_COMMAND`: handles a server console command, returning
    /// `true` if the game module recognized and executed it.
    fn console_command(&mut self, cmd: &str) -> bool;

    /// `BOTAI_START_FRAME`: runs per-frame bot AI planning at `time` (ms) and
    /// returns the status code (`0` on normal execution).
    fn bot_ai_start_frame(&mut self, time: i32) -> i32;
}

/// Native Rust server-import interface exposing the core engine traps from
/// `gameImport_t` in `code/game/g_public.h`.
pub trait GameImport {
    /// `G_PRINT`: writes a message to the server console.
    fn print(&mut self, text: &str);

    /// `G_ERROR`: reports a fatal game error to the engine.
    fn error(&mut self, message: &str);

    /// `G_MILLISECONDS`: returns wall-clock milliseconds for profiling.
    fn milliseconds(&self) -> i32;

    /// `G_CVAR_SET`: sets console variable `name` to `value`.
    fn cvar_set(&mut self, name: &str, value: &str);

    /// `G_CVAR_VARIABLE_INTEGER_VALUE`: reads an integer cvar value.
    fn cvar_variable_integer(&self, name: &str) -> i32;

    /// `G_CVAR_VARIABLE_STRING_BUFFER`: reads a string cvar value.
    fn cvar_variable_string(&self, name: &str) -> String;

    /// `G_SEND_CONSOLE_COMMAND`: appends a command to the engine command buffer.
    fn send_console_command(&mut self, text: &str);

    /// `G_DROP_CLIENT`: disconnects `client_num` with `reason`.
    fn drop_client(&mut self, client_num: usize, reason: &str);

    /// `G_SEND_SERVER_COMMAND`: sends a reliable command to `Some(client_num)`
    /// or broadcasts to all clients when `None`.
    fn send_server_command(&mut self, client_num: Option<usize>, command: &str);

    /// `G_SET_CONFIGSTRING`: sets configstring slot `index` to `value`.
    fn set_configstring(&mut self, index: usize, value: &str);

    /// `G_GET_CONFIGSTRING`: reads configstring slot `index`.
    fn get_configstring(&self, index: usize) -> Option<String>;

    /// `G_GET_USERINFO`: reads the userinfo string for `client_num`.
    fn get_userinfo(&self, client_num: usize) -> Option<String>;

    /// `G_SET_USERINFO`: updates the userinfo string for `client_num`.
    fn set_userinfo(&mut self, client_num: usize, userinfo: &str);

    /// `G_GET_SERVERINFO`: reads the serverinfo string.
    fn get_serverinfo(&self) -> String;

    /// `G_ADJUST_AREA_PORTAL_STATE`: opens or closes an area portal entity.
    fn adjust_area_portal_state(&mut self, entity_num: usize, state: AreaPortalState);

    /// `G_AREAS_CONNECTED`: returns `true` if BSP areas `area1` and `area2`
    /// can see each other.
    fn areas_connected(&self, area1: i32, area2: i32) -> bool;

    /// `G_GET_USERCMD`: retrieves the latest [`UserCmd`] for `client_num`.
    fn get_usercmd(&self, client_num: usize) -> Option<UserCmd>;
}

/// Safe, read-oriented snapshot export view bundling per-client
/// [`PlayerState`]s, replicated [`EntityState`]s, and server configstrings
/// (replaces raw pointer sharing in `G_LOCATE_GAME_DATA`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameSnapshotView {
    player_states: BTreeMap<usize, PlayerState>,
    shared_entities: Vec<EntityState>,
    configstrings: BTreeMap<usize, String>,
}

impl GameSnapshotView {
    /// Creates an empty [`GameSnapshotView`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces the [`PlayerState`] for `client_num`.
    pub fn set_player_state(&mut self, client_num: usize, state: PlayerState) {
        self.player_states.insert(client_num, state);
    }

    /// Removes and returns the [`PlayerState`] for `client_num`, if present.
    pub fn remove_player_state(&mut self, client_num: usize) -> Option<PlayerState> {
        self.player_states.remove(&client_num)
    }

    /// Appends a replicated [`EntityState`] to the shared entity list.
    pub fn push_entity(&mut self, entity: EntityState) {
        self.shared_entities.push(entity);
    }

    /// Replaces the shared [`EntityState`] list.
    pub fn set_shared_entities(&mut self, entities: Vec<EntityState>) {
        self.shared_entities = entities;
    }

    /// Inserts or updates a configstring entry at `index`.
    pub fn set_configstring(&mut self, index: usize, value: impl Into<String>) {
        self.configstrings.insert(index, value.into());
    }

    /// Returns the [`PlayerState`] for `client_num`, if active in this view.
    #[must_use]
    pub fn player_state(&self, client_num: usize) -> Option<&PlayerState> {
        self.player_states.get(&client_num)
    }

    /// Returns the slice of shared [`EntityState`]s visible to the server.
    #[must_use]
    pub fn shared_entities(&self) -> &[EntityState] {
        &self.shared_entities
    }

    /// Returns the configstring stored at `index`, if present.
    #[must_use]
    pub fn configstring(&self, index: usize) -> Option<&str> {
        self.configstrings.get(&index).map(String::as_str)
    }
}
