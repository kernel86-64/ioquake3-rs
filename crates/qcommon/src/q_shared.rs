//! Port of `code/qcommon/q_shared.c`.
//!
//! Q3's string APIs are byte-oriented (`char *`); this module keeps the same
//! byte semantics (`&[u8]` / `Vec<u8>`) instead of assuming UTF-8.

use std::fmt;

pub const MAX_TOKEN_CHARS: usize = 1024;
pub const MAX_INFO_STRING: usize = 1024;
pub const MAX_INFO_KEY: usize = 1024;
pub const MAX_INFO_VALUE: usize = 1024;
pub const BIG_INFO_STRING: usize = 8192;
pub const BIG_INFO_KEY: usize = 8192;
pub const BIG_INFO_VALUE: usize = 8192;
pub const TRUNCATE_LENGTH: usize = 64;
pub const Q_COLOR_ESCAPE: u8 = b'^';

fn c_char(byte: u8) -> i32 {
    i32::from(i8::from_ne_bytes([byte]))
}

fn byte_at(data: &[u8], idx: usize) -> u8 {
    data.get(idx).copied().unwrap_or(0)
}

/// `Q_IsColorString`: `^` followed by ASCII alphanumeric.
#[must_use]
pub fn q_is_color_string(p: Option<&[u8]>) -> bool {
    let Some(p) = p else { return false };
    if p.first().copied() != Some(Q_COLOR_ESCAPE) {
        return false;
    }
    let Some(&second) = p.get(1) else {
        return false;
    };
    if second == 0 {
        return false;
    }
    matches!(second, b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z')
}

/// `Com_Clamp`.
#[must_use]
pub fn com_clamp(min: f32, max: f32, value: f32) -> f32 {
    if value < min {
        return min;
    }
    if value > max {
        return max;
    }
    value
}

/// `COM_SkipPath`.
#[must_use]
pub fn com_skip_path(path: &[u8]) -> &[u8] {
    let end = path.iter().position(|&b| b == 0).unwrap_or(path.len());
    let path = &path[..end];
    match path.iter().rposition(|&b| b == b'/') {
        Some(pos) => &path[pos + 1..],
        None => path,
    }
}

/// `COM_GetExtension`.
#[must_use]
pub fn com_get_extension(name: &[u8]) -> &[u8] {
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    let name = &name[..end];
    let dot = name.iter().rposition(|&b| b == b'.');
    let slash = name.iter().rposition(|&b| b == b'/');
    match dot {
        Some(dot) if slash.is_none_or(|slash| slash < dot) => &name[dot + 1..],
        _ => b"",
    }
}

/// `Q_strncpyz` into an existing buffer.
///
/// # Errors
///
/// Returns [`StrError::BadDestination`] when `dest` is empty.
pub fn q_strncpyz_into(src: &[u8], dest: &mut [u8]) -> Result<(), StrError> {
    if dest.is_empty() {
        return Err(StrError::BadDestination);
    }
    let destsize = dest.len();
    let srclen = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    let copy_len = srclen.min(destsize - 1);
    dest[..copy_len].copy_from_slice(&src[..copy_len]);
    for slot in &mut dest[copy_len..] {
        *slot = 0;
    }
    Ok(())
}

/// `Q_strncpyz` returning a new `destsize`-length buffer.
#[must_use]
pub fn q_strncpyz(src: &[u8], destsize: usize) -> Vec<u8> {
    let mut out = vec![0_u8; destsize];
    let _ = q_strncpyz_into(src, &mut out);
    out
}

/// `COM_StripExtension` (non-aliasing form; `out` is the destination buffer).
///
/// # Errors
///
/// Returns [`StrError::BadDestination`] if the effective destination size is 0.
pub fn com_strip_extension_into(input: &[u8], out: &mut [u8]) -> Result<(), StrError> {
    if out.is_empty() {
        return Err(StrError::BadDestination);
    }
    let end = input.iter().position(|&b| b == 0).unwrap_or(input.len());
    let input = &input[..end];
    let dot = input.iter().rposition(|&b| b == b'.');
    let slash = input.iter().rposition(|&b| b == b'/');
    let mut destsize = out.len();
    if let Some(dot) = dot
        && slash.is_none_or(|slash| slash < dot)
    {
        destsize = destsize.min(dot + 1);
    }
    q_strncpyz_into(input, &mut out[..destsize])
}

/// `COM_CompareExtension`.
#[must_use]
pub fn com_compare_extension(input: &[u8], ext: &[u8]) -> bool {
    let input = &input[..input.iter().position(|&b| b == 0).unwrap_or(input.len())];
    let ext = &ext[..ext.iter().position(|&b| b == 0).unwrap_or(ext.len())];
    if ext.len() <= input.len() {
        let tail = &input[input.len() - ext.len()..];
        q_stricmp(Some(tail), Some(ext)) == 0
    } else {
        false
    }
}

/// `Q_strcat` into a NUL-terminated buffer.
///
/// # Errors
///
/// Returns [`StrError::Overflow`] if the destination is already full or not
/// NUL-terminated within the slice.
pub fn q_strcat_into(dest: &mut [u8], src: &[u8]) -> Result<(), StrError> {
    let size = dest.len();
    let Some(l1) = dest.iter().position(|&b| b == 0) else {
        return Err(StrError::Overflow);
    };
    if l1 >= size {
        return Err(StrError::Overflow);
    }
    q_strncpyz_into(src, &mut dest[l1..])
}

/// `COM_DefaultExtension` on a NUL-terminated mutable buffer.
///
/// # Errors
///
/// Returns [`StrError::Overflow`] if the buffer has no room for the extension.
pub fn com_default_extension(path: &mut [u8], extension: &[u8]) -> Result<(), StrError> {
    let end = path.iter().position(|&b| b == 0).unwrap_or(path.len());
    let view = &path[..end];
    let dot = view.iter().rposition(|&b| b == b'.');
    let slash = view.iter().rposition(|&b| b == b'/');
    if dot.is_some_and(|dot| slash.is_none_or(|slash| slash < dot)) {
        return Ok(());
    }
    q_strcat_into(path, extension)
}

/// Byte-order: `CopyShortSwap`.
pub fn copy_short_swap(dest: &mut [u8], src: &[u8]) {
    if dest.len() >= 2 && src.len() >= 2 {
        dest[0] = src[1];
        dest[1] = src[0];
    }
}

/// Byte-order: `CopyLongSwap`.
pub fn copy_long_swap(dest: &mut [u8], src: &[u8]) {
    if dest.len() >= 4 && src.len() >= 4 {
        for i in 0..4 {
            dest[i] = src[3 - i];
        }
    }
}

/// Byte-order: `ShortSwap`.
#[must_use]
pub const fn short_swap(l: i16) -> i16 {
    l.swap_bytes()
}
/// Byte-order: `ShortNoSwap`.
#[must_use]
pub const fn short_no_swap(l: i16) -> i16 {
    l
}
/// Byte-order: `LongSwap`.
#[must_use]
pub const fn long_swap(l: i32) -> i32 {
    l.swap_bytes()
}
/// Byte-order: `LongNoSwap`.
#[must_use]
pub const fn long_no_swap(l: i32) -> i32 {
    l
}

/// Mirror of the C `qint64` byte struct.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QInt64 {
    pub bytes: [u8; 8],
}

/// Byte-order: `Long64Swap`.
#[must_use]
pub const fn long64_swap(ll: QInt64) -> QInt64 {
    let b = ll.bytes;
    QInt64 {
        bytes: [b[7], b[6], b[5], b[4], b[3], b[2], b[1], b[0]],
    }
}

/// Byte-order: `Long64NoSwap`.
#[must_use]
pub const fn long64_no_swap(ll: QInt64) -> QInt64 {
    ll
}

/// Byte-order: `FloatSwap`.
#[must_use]
pub fn float_swap(f: f32) -> f32 {
    f32::from_bits(f.to_bits().swap_bytes())
}

/// Byte-order: `FloatNoSwap`.
#[must_use]
pub fn float_no_swap(f: f32) -> f32 {
    f
}

/// `Q_isprint`.
#[must_use]
pub const fn q_isprint(c: i32) -> bool {
    c >= 0x20 && c <= 0x7e
}
/// `Q_islower`.
#[must_use]
pub const fn q_islower(c: i32) -> bool {
    c >= 0x61 && c <= 0x7a
}
/// `Q_isupper`.
#[must_use]
pub const fn q_isupper(c: i32) -> bool {
    c >= 0x41 && c <= 0x5a
}
/// `Q_isalpha`.
#[must_use]
pub const fn q_isalpha(c: i32) -> bool {
    q_islower(c) || q_isupper(c)
}

/// `Q_isanumber`.
#[must_use]
pub fn q_isanumber(s: &[u8]) -> bool {
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    let s = &s[..end];
    if s.is_empty() {
        return false;
    }
    let Ok(text) = std::str::from_utf8(s) else {
        return false;
    };
    let trimmed = text.trim_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.is_empty() {
        return false;
    }
    trimmed.parse::<f64>().is_ok()
}

/// `Q_isintegral`.
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "mirrors C (int)f == f for representable values"
)]
pub fn q_isintegral(f: f32) -> bool {
    let i = f as i32;
    (i as f32) == f
}

/// `Q_stricmpn`.
#[must_use]
pub fn q_stricmpn(s1: Option<&[u8]>, s2: Option<&[u8]>, mut n: i32) -> i32 {
    let (Some(s1), Some(s2)) = (s1, s2) else {
        return match (s1, s2) {
            (None, None) => 0,
            (None, Some(_)) => -1,
            _ => 1,
        };
    };
    let mut i = 0_usize;
    loop {
        let mut c1 = c_char(byte_at(s1, i));
        let mut c2 = c_char(byte_at(s2, i));
        i += 1;
        if n == 0 {
            return 0;
        }
        n -= 1;
        if c1 != c2 {
            if (i32::from(b'a')..=i32::from(b'z')).contains(&c1) {
                c1 -= i32::from(b'a') - i32::from(b'A');
            }
            if (i32::from(b'a')..=i32::from(b'z')).contains(&c2) {
                c2 -= i32::from(b'a') - i32::from(b'A');
            }
            if c1 != c2 {
                return if c1 < c2 { -1 } else { 1 };
            }
        }
        if c1 == 0 {
            return 0;
        }
    }
}

/// `Q_strncmp`.
#[must_use]
pub fn q_strncmp(s1: &[u8], s2: &[u8], mut n: i32) -> i32 {
    let mut i = 0_usize;
    loop {
        let c1 = c_char(byte_at(s1, i));
        let c2 = c_char(byte_at(s2, i));
        i += 1;
        if n == 0 {
            return 0;
        }
        n -= 1;
        if c1 != c2 {
            return if c1 < c2 { -1 } else { 1 };
        }
        if c1 == 0 {
            return 0;
        }
    }
}

/// `Q_stricmp`.
#[must_use]
pub fn q_stricmp(s1: Option<&[u8]>, s2: Option<&[u8]>) -> i32 {
    if s1.is_some() && s2.is_some() {
        q_stricmpn(s1, s2, 99999)
    } else {
        -1
    }
}

/// `Q_strlwr` in place (up to the first NUL).
pub fn q_strlwr(s1: &mut [u8]) {
    for slot in s1 {
        if *slot == 0 {
            break;
        }
        if slot.is_ascii_uppercase() {
            *slot = slot.to_ascii_lowercase();
        }
    }
}

/// `Q_strupr` in place (up to the first NUL).
pub fn q_strupr(s1: &mut [u8]) {
    for slot in s1 {
        if *slot == 0 {
            break;
        }
        if slot.is_ascii_lowercase() {
            *slot = slot.to_ascii_uppercase();
        }
    }
}

/// `Q_stristr`; returns the suffix starting at the match.
#[must_use]
pub fn q_stristr<'a>(s: &'a [u8], find: &[u8]) -> Option<&'a [u8]> {
    let s_end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    let find_end = find.iter().position(|&b| b == 0).unwrap_or(find.len());
    let s = &s[..s_end];
    let find = &find[..find_end];
    if find.is_empty() {
        return Some(s);
    }
    if find.len() > s.len() {
        return None;
    }
    for pos in 0..=s.len() - find.len() {
        if q_stricmpn(
            Some(&s[pos..]),
            Some(find),
            i32::try_from(find.len()).unwrap_or(i32::MAX),
        ) == 0
        {
            return Some(&s[pos..]);
        }
    }
    None
}

/// `Q_PrintStrlen`.
#[must_use]
pub fn q_print_strlen(string: Option<&[u8]>) -> i32 {
    let Some(string) = string else {
        return 0;
    };
    let mut len = 0_i32;
    let mut p = 0_usize;
    while byte_at(string, p) != 0 {
        if q_is_color_string(Some(&string[p..])) {
            p += 2;
            continue;
        }
        p += 1;
        len += 1;
    }
    len
}

/// `Q_CleanStr` in place; returns the new length.
pub fn q_clean_str(string: &mut [u8]) -> usize {
    let mut s = 0_usize;
    let mut d = 0_usize;
    while byte_at(string, s) != 0 {
        let c = string[s];
        if q_is_color_string(Some(&string[s..])) {
            s += 1;
        } else if (0x20..=0x7e).contains(&c) {
            string[d] = c;
            d += 1;
        }
        s += 1;
    }
    if d < string.len() {
        string[d] = 0;
    }
    d
}

/// `Q_CountChar`.
#[must_use]
pub fn q_count_char(string: &[u8], tocount: u8) -> i32 {
    let mut count = 0_i32;
    let mut i = 0_usize;
    while byte_at(string, i) != 0 {
        if string[i] == tocount {
            count += 1;
        }
        i += 1;
    }
    count
}

/// `Com_TruncateLongString`.
///
/// # Errors
///
/// Returns an error if `buffer` cannot hold the truncated result.
pub fn com_truncate_long_string(s: &[u8], buffer: &mut [u8]) -> Result<(), StrError> {
    if buffer.len() < TRUNCATE_LENGTH {
        return Err(StrError::BadDestination);
    }
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    let s = &s[..end];
    if s.len() <= TRUNCATE_LENGTH {
        return q_strncpyz_into(s, &mut buffer[..TRUNCATE_LENGTH]);
    }
    q_strncpyz_into(s, &mut buffer[..TRUNCATE_LENGTH / 2 - 3])?;
    q_strcat_into(buffer, b" ... ")?;
    let tail_start = s.len().saturating_sub(TRUNCATE_LENGTH / 2) + 3;
    q_strcat_into(buffer, &s[tail_start.min(s.len())..])
}

/// `Com_HexStrToInt`.
#[must_use]
pub fn com_hex_str_to_int(s: Option<&[u8]>) -> i32 {
    let Some(s) = s else { return -1 };
    let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    let s = &s[..end];
    if s.len() < 3 || s[0] != b'0' || s[1] != b'x' {
        return -1;
    }
    let mut n = 0_i32;
    for &b in &s[2..] {
        let digit = b.to_ascii_lowercase();
        let val = match digit {
            b'0'..=b'9' => i32::from(digit - b'0'),
            b'a'..=b'f' => i32::from(digit - b'a' + 10),
            _ => return -1,
        };
        n = n.wrapping_mul(16).wrapping_add(val);
    }
    n
}

/// Parser cursor error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// `COM_MatchToken` saw a different token.
    UnexpectedToken { expected: Vec<u8>, got: Vec<u8> },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedToken { expected, got } => write!(
                f,
                "MatchToken: {} != {}",
                String::from_utf8_lossy(got),
                String::from_utf8_lossy(expected)
            ),
        }
    }
}

impl std::error::Error for ParseError {}

/// String/buffer error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrError {
    BadDestination,
    Overflow,
}

/// Info string error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InfoError {
    Oversize,
    InvalidChar(u8),
    LengthExceeded,
}

impl fmt::Display for InfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Oversize => write!(f, "info string oversize"),
            Self::InvalidChar(c) => write!(f, "illegal info character {c:?}"),
            Self::LengthExceeded => write!(f, "info string length exceeded"),
        }
    }
}
impl std::error::Error for InfoError {}

/// Parser state replacing `q_shared.c`'s file-static globals.
#[derive(Clone, Debug)]
pub struct Parser {
    token: Vec<u8>,
    parse_name: Vec<u8>,
    lines: i32,
    token_line: i32,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    #[must_use]
    pub fn new() -> Self {
        Self {
            token: Vec::new(),
            parse_name: Vec::new(),
            lines: 0,
            token_line: 0,
        }
    }

    /// `COM_BeginParseSession`.
    pub fn begin_parse_session(&mut self, name: &[u8]) {
        self.lines = 1;
        self.token_line = 0;
        self.parse_name = name.to_vec();
    }

    /// `COM_GetCurrentParseLine`.
    #[must_use]
    pub const fn current_parse_line(&self) -> i32 {
        if self.token_line != 0 {
            self.token_line
        } else {
            self.lines
        }
    }

    /// `COM_ParseExt`; advances the cursor slice (or `None` at end).
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C qboolean allowLineBreaks parameter"
    )]
    pub fn parse_ext(&mut self, data: &mut Option<&[u8]>, allow_line_breaks: bool) -> Vec<u8> {
        self.token.clear();
        self.token_line = 0;
        let Some(mut cur) = *data else {
            *data = None;
            return Vec::new();
        };
        let mut has_new_lines = false;
        let c;
        loop {
            let mut idx = 0_usize;
            loop {
                let byte = byte_at(cur, idx);
                let cc = c_char(byte);
                if cc == 0 {
                    *data = None;
                    self.token.clear();
                    return Vec::new();
                }
                if cc > i32::from(b' ') {
                    break;
                }
                if cc == i32::from(b'\n') {
                    self.lines += 1;
                    has_new_lines = true;
                }
                idx += 1;
            }
            cur = &cur[idx..];
            if has_new_lines && !allow_line_breaks {
                *data = Some(cur);
                self.token.clear();
                return Vec::new();
            }
            let first = byte_at(cur, 0);
            if first == b'/' && byte_at(cur, 1) == b'/' {
                cur = &cur[2.min(cur.len())..];
                while !cur.is_empty() && cur[0] != 0 && cur[0] != b'\n' {
                    cur = &cur[1..];
                }
            } else if first == b'/' && byte_at(cur, 1) == b'*' {
                cur = &cur[2.min(cur.len())..];
                while !cur.is_empty() && cur[0] != 0 && !(cur[0] == b'*' && byte_at(cur, 1) == b'/')
                {
                    if cur[0] == b'\n' {
                        self.lines += 1;
                    }
                    cur = &cur[1..];
                }
                if !cur.is_empty() && cur[0] != 0 {
                    cur = &cur[2.min(cur.len())..];
                }
            } else {
                c = first;
                break;
            }
        }
        self.token_line = self.lines;
        if c == b'"' {
            cur = &cur[1.min(cur.len())..];
            loop {
                let byte = byte_at(cur, 0);
                let cc = c_char(byte);
                cur = &cur[1.min(cur.len())..];
                if cc == i32::from(b'"') || cc == 0 {
                    *data = Some(cur);
                    return self.token.clone();
                }
                if cc == i32::from(b'\n') {
                    self.lines += 1;
                }
                if self.token.len() < MAX_TOKEN_CHARS - 1 {
                    self.token.push(byte);
                }
            }
        }
        let mut idx = 0_usize;
        loop {
            let byte = byte_at(cur, idx);
            if self.token.len() < MAX_TOKEN_CHARS - 1 {
                self.token.push(byte);
            }
            idx += 1;
            let next = c_char(byte_at(cur, idx));
            if next <= i32::from(b' ') {
                break;
            }
        }
        cur = &cur[idx.min(cur.len())..];
        *data = Some(cur);
        self.token.clone()
    }

    /// `COM_Parse`.
    pub fn parse(&mut self, data: &mut Option<&[u8]>) -> Vec<u8> {
        self.parse_ext(data, true)
    }

    /// `COM_MatchToken`.
    ///
    /// # Errors
    ///
    /// Returns [`ParseError::UnexpectedToken`] when the token differs.
    pub fn match_token(
        &mut self,
        data: &mut Option<&[u8]>,
        expected: &[u8],
    ) -> Result<(), ParseError> {
        let token = self.parse(data);
        if token == expected {
            Ok(())
        } else {
            Err(ParseError::UnexpectedToken {
                expected: expected.to_vec(),
                got: token,
            })
        }
    }

    /// `SkipBracedSection`.
    pub fn skip_braced_section(&mut self, program: &mut Option<&[u8]>, mut depth: i32) -> bool {
        loop {
            let token = self.parse_ext(program, true);
            if token.len() == 1 {
                if token[0] == b'{' {
                    depth += 1;
                } else if token[0] == b'}' {
                    depth -= 1;
                }
            }
            if depth == 0 || program.is_none() {
                break;
            }
        }
        depth == 0
    }

    /// `SkipRestOfLine`; updates parser line count.
    pub fn skip_rest_of_line(&mut self, data: &mut &[u8]) {
        if data.is_empty() || data[0] == 0 {
            return;
        }
        let mut idx = 0_usize;
        while idx < data.len() {
            let c = data[idx];
            idx += 1;
            if c == b'\n' {
                self.lines += 1;
                break;
            }
            if c == 0 {
                break;
            }
        }
        *data = &data[idx.min(data.len())..];
    }

    /// `Parse1DMatrix`.
    ///
    /// # Errors
    ///
    /// Returns a parse error when parentheses are missing.
    pub fn parse_1d_matrix(
        &mut self,
        buf: &mut Option<&[u8]>,
        x: usize,
    ) -> Result<Vec<f32>, ParseError> {
        self.match_token(buf, b"(")?;
        let mut out = Vec::with_capacity(x);
        for _ in 0..x {
            let token = self.parse(buf);
            out.push(c_atof(&token));
        }
        self.match_token(buf, b")")?;
        Ok(out)
    }

    /// `Parse2DMatrix`.
    ///
    /// # Errors
    ///
    /// Returns a parse error when parentheses are missing.
    pub fn parse_2d_matrix(
        &mut self,
        buf: &mut Option<&[u8]>,
        y: usize,
        x: usize,
    ) -> Result<Vec<f32>, ParseError> {
        self.match_token(buf, b"(")?;
        let mut out = Vec::with_capacity(x * y);
        for _ in 0..y {
            out.extend(self.parse_1d_matrix(buf, x)?);
        }
        self.match_token(buf, b")")?;
        Ok(out)
    }

    /// `Parse3DMatrix`.
    ///
    /// # Errors
    ///
    /// Returns a parse error when parentheses are missing.
    pub fn parse_3d_matrix(
        &mut self,
        buf: &mut Option<&[u8]>,
        z: usize,
        y: usize,
        x: usize,
    ) -> Result<Vec<f32>, ParseError> {
        self.match_token(buf, b"(")?;
        let mut out = Vec::with_capacity(x * y * z);
        for _ in 0..z {
            out.extend(self.parse_2d_matrix(buf, y, x)?);
        }
        self.match_token(buf, b")")?;
        Ok(out)
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C atof returns double then assignment to float rounds it"
)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

pub(crate) fn c_atof(token: &[u8]) -> f32 {
    let Ok(text) = std::str::from_utf8(token) else {
        return 0.0;
    };
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))
        && !hex.is_empty()
    {
        let mut digits = 0_usize;
        let mut value = 0_f64;
        let mut frac_scale = 1.0_f64;
        let mut after_dot = false;
        for ch in hex.chars() {
            if ch == '.' && !after_dot {
                after_dot = true;
                continue;
            }
            let Some(d) = ch.to_digit(16) else { break };
            digits += 1;
            if after_dot {
                frac_scale /= 16.0;
                value += f64::from(d) * frac_scale;
            } else {
                value = value * 16.0 + f64::from(d);
            }
        }
        if digits > 0 {
            return f64_to_f32(value);
        }
    }
    for end in (1..=text.len()).rev() {
        if !text.is_char_boundary(end) {
            continue;
        }
        if let Ok(v) = text[..end].parse::<f64>() {
            return f64_to_f32(v);
        }
    }
    0.0
}

/// `COM_Compress`; returns the new length (including terminating NUL).
pub fn com_compress(data: &mut [u8]) -> usize {
    let mut in_idx = 0_usize;
    let mut out_idx = 0_usize;
    let mut newline = false;
    let mut whitespace = false;
    let len = data.len();
    while in_idx < len && data[in_idx] != 0 {
        let c = data[in_idx];
        if c == b'/' && byte_at(data, in_idx + 1) == b'/' {
            while in_idx < len && data[in_idx] != 0 && data[in_idx] != b'\n' {
                in_idx += 1;
            }
        } else if c == b'/' && byte_at(data, in_idx + 1) == b'*' {
            while in_idx < len
                && data[in_idx] != 0
                && !(data[in_idx] == b'*' && byte_at(data, in_idx + 1) == b'/')
            {
                in_idx += 1;
            }
            if in_idx < len && data[in_idx] != 0 {
                in_idx = (in_idx + 2).min(len);
            }
        } else if c == b'\n' || c == b'\r' {
            newline = true;
            in_idx += 1;
        } else if c == b' ' || c == b'\t' {
            whitespace = true;
            in_idx += 1;
        } else {
            if newline {
                if out_idx < len {
                    data[out_idx] = b'\n';
                }
                out_idx += 1;
                newline = false;
                whitespace = false;
            }
            if whitespace {
                if out_idx < len {
                    data[out_idx] = b' ';
                }
                out_idx += 1;
                whitespace = false;
            }
            if c == b'"' {
                if out_idx < len {
                    data[out_idx] = c;
                }
                out_idx += 1;
                in_idx += 1;
                loop {
                    let ch = byte_at(data, in_idx);
                    if ch != 0 && ch != b'"' {
                        if out_idx < len {
                            data[out_idx] = ch;
                        }
                        out_idx += 1;
                        in_idx += 1;
                    } else {
                        let is_quote = ch == b'"';
                        if is_quote {
                            if out_idx < len {
                                data[out_idx] = ch;
                            }
                            out_idx += 1;
                            in_idx += 1;
                        }
                        break;
                    }
                }
            } else {
                if out_idx < len {
                    data[out_idx] = c;
                }
                out_idx += 1;
                in_idx += 1;
            }
        }
    }
    if out_idx < len {
        data[out_idx] = 0;
    }
    out_idx
}

fn info_len(s: &[u8]) -> usize {
    s.iter().position(|&b| b == 0).unwrap_or(s.len())
}

/// `Info_ValueForKey`.
///
/// # Errors
///
/// Returns [`InfoError::Oversize`] when the info string is too long.
pub fn info_value_for_key(s: &[u8], key: &[u8]) -> Result<Vec<u8>, InfoError> {
    let s = &s[..info_len(s)];
    if s.len() >= BIG_INFO_STRING {
        return Err(InfoError::Oversize);
    }
    let key = &key[..info_len(key)];
    let mut pos = 0_usize;
    if byte_at(s, 0) == b'\\' {
        pos = 1;
    }
    loop {
        let key_start = pos;
        while pos < s.len() && s[pos] != b'\\' {
            if s[pos] == 0 {
                return Ok(Vec::new());
            }
            pos += 1;
        }
        let pkey = &s[key_start..pos.min(s.len())];
        if pos >= s.len() {
            return Ok(Vec::new());
        }
        pos += 1;
        let val_start = pos;
        while pos < s.len() && s[pos] != b'\\' && s[pos] != 0 {
            pos += 1;
        }
        let value = &s[val_start..pos.min(s.len())];
        if q_stricmp(Some(key), Some(pkey)) == 0 {
            return Ok(value.to_vec());
        }
        if pos >= s.len() || s[pos] == 0 {
            break;
        }
        pos += 1;
    }
    Ok(Vec::new())
}

/// `Info_NextPair`; advances `head` like the C `const char **`.
#[must_use]
pub fn info_next_pair(head: &mut &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut s = *head;
    if s.first().copied() == Some(b'\\') {
        s = &s[1..];
    }
    let mut key = Vec::new();
    let mut pos = 0_usize;
    while byte_at(s, pos) != b'\\' {
        if pos >= s.len() || s[pos] == 0 {
            key.clear();
            *head = &s[pos.min(s.len())..];
            return (key, Vec::new());
        }
        key.push(s[pos]);
        pos += 1;
    }
    s = &s[pos + 1..];
    let mut value = Vec::new();
    let mut vpos = 0_usize;
    while vpos < s.len() && s[vpos] != b'\\' && s[vpos] != 0 {
        value.push(s[vpos]);
        vpos += 1;
    }
    *head = &s[vpos..];
    (key, value)
}

fn info_remove_key_impl(s: &mut Vec<u8>, key: &[u8], limit: usize) -> Result<(), InfoError> {
    let end = info_len(s);
    s.truncate(end);
    if s.len() >= limit {
        return Err(InfoError::Oversize);
    }
    if key.contains(&b'\\') {
        return Ok(());
    }
    let key = &key[..info_len(key)];
    let mut pos = 0_usize;
    loop {
        let start = pos;
        if byte_at(s, pos) == b'\\' {
            pos += 1;
        }
        let kstart = pos;
        while pos < s.len() && s[pos] != b'\\' {
            if s[pos] == 0 {
                return Ok(());
            }
            pos += 1;
        }
        if pos >= s.len() {
            return Ok(());
        }
        let pkey = s[kstart..pos].to_vec();
        pos += 1;
        let vstart = pos;
        while pos < s.len() && s[pos] != b'\\' && s[pos] != 0 {
            pos += 1;
        }
        if q_stricmp(Some(key), Some(&pkey)) == 0 {
            s.drain(start..pos.min(s.len()));
            return Ok(());
        }
        let _ = vstart;
        if pos >= s.len() || s[pos] == 0 {
            return Ok(());
        }
    }
}

/// `Info_RemoveKey`.
///
/// # Errors
///
/// Returns [`InfoError::Oversize`] when the info string is too long.
pub fn info_remove_key(s: &mut Vec<u8>, key: &[u8]) -> Result<(), InfoError> {
    info_remove_key_impl(s, key, MAX_INFO_STRING)
}

/// `Info_RemoveKey_Big`.
///
/// # Errors
///
/// Returns [`InfoError::Oversize`] when the info string is too long.
pub fn info_remove_key_big(s: &mut Vec<u8>, key: &[u8]) -> Result<(), InfoError> {
    info_remove_key_impl(s, key, BIG_INFO_STRING)
}

/// `Info_Validate`.
#[must_use]
pub fn info_validate(s: &[u8]) -> bool {
    for &ch in s {
        if ch == 0 {
            break;
        }
        if !q_isprint(i32::from(ch)) || ch == b'"' || ch == b';' {
            return false;
        }
    }
    true
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the normal/big C Info_SetValueForKey pair"
)]
fn info_set_impl(s: &mut Vec<u8>, key: &[u8], value: &[u8], big: bool) -> Result<(), InfoError> {
    let limit = if big {
        BIG_INFO_STRING
    } else {
        MAX_INFO_STRING
    };
    let end = info_len(s);
    s.truncate(end);
    if s.len() >= limit {
        return Err(InfoError::Oversize);
    }
    for &blacklist in b"\\;\"" {
        if key.contains(&blacklist) || value.contains(&blacklist) {
            return Err(InfoError::InvalidChar(blacklist));
        }
    }
    if big {
        info_remove_key_impl(s, key, BIG_INFO_STRING)?;
    } else {
        info_remove_key_impl(s, key, MAX_INFO_STRING)?;
    }
    let key = &key[..info_len(key)];
    let value = &value[..info_len(value)];
    if !big && value.is_empty() {
        return Ok(());
    }
    if key.len() + value.len() + 2 + s.len() >= limit {
        return Err(InfoError::LengthExceeded);
    }
    let mut newi = Vec::with_capacity(1 + key.len() + 1 + value.len());
    newi.push(b'\\');
    newi.extend_from_slice(key);
    newi.push(b'\\');
    newi.extend_from_slice(value);
    if big {
        s.extend_from_slice(&newi);
    } else {
        newi.extend_from_slice(s);
        *s = newi;
    }
    Ok(())
}

/// `Info_SetValueForKey`.
///
/// # Errors
///
/// Returns an [`InfoError`] for oversized input, blacklisted characters, or
/// when the combined info string would exceed the limit (buffer unchanged).
pub fn info_set_value_for_key(s: &mut Vec<u8>, key: &[u8], value: &[u8]) -> Result<(), InfoError> {
    info_set_impl(s, key, value, false)
}

/// `Info_SetValueForKey_Big`.
///
/// # Errors
///
/// Returns an [`InfoError`] for oversized input, blacklisted characters, or
/// when the combined info string would exceed the limit (buffer unchanged).
pub fn info_set_value_for_key_big(
    s: &mut Vec<u8>,
    key: &[u8],
    value: &[u8],
) -> Result<(), InfoError> {
    info_set_impl(s, key, value, true)
}

/// `Com_SkipCharset`: number of leading bytes that occur in `sep`.
#[must_use]
pub fn com_skip_charset(s: &[u8], sep: &[u8]) -> usize {
    let s = match s.iter().position(|&b| b == 0) {
        Some(0) | None if s.is_empty() => return 0,
        Some(nul) => &s[..nul],
        None => s,
    };
    let sep = match sep.iter().position(|&b| b == 0) {
        Some(nul) => &sep[..nul],
        None => sep,
    };
    s.iter().take_while(|byte| sep.contains(byte)).count()
}

/// `Com_SkipTokens`: skip `num_tokens` runs of separator bytes and return the
/// offset reached, or `0` when fewer tokens were found (C returns the original pointer).
#[must_use]
pub fn com_skip_tokens(s: &[u8], num_tokens: i32, sep: &[u8]) -> usize {
    let s = match s.iter().position(|&b| b == 0) {
        Some(nul) => &s[..nul],
        None => s,
    };
    let sep = match sep.iter().position(|&b| b == 0) {
        Some(nul) => &sep[..nul],
        None => sep,
    };
    let mut sep_count = 0_i32;
    let mut p = 0_usize;
    while sep_count < num_tokens {
        let Some(&ch) = s.get(p) else {
            break;
        };
        p += 1;
        if sep.contains(&ch) {
            sep_count = sep_count.saturating_add(1);
            while let Some(&next) = s.get(p) {
                if sep.contains(&next) {
                    p += 1;
                } else {
                    break;
                }
            }
        } else if s.get(p).is_none() {
            break;
        }
    }
    if sep_count == num_tokens { p } else { 0 }
}
