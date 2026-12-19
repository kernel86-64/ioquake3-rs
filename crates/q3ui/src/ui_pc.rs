//! Lightweight C-style preprocessor and tokenizer backing the `UI_PC_*` QVM syscalls
//! (`UI_PC_ADD_GLOBAL_DEFINE` .. `UI_PC_SOURCE_FILE_AND_LINE`, syscalls `57..=61`).
//!
//! Mirrors the token types, subtypes, and `pc_token_t` ABI of authentic ioquake3's
//! `code/botlib/l_script.c` and `code/botlib/l_precomp.c` so Quake III: Team Arena
//! (`missionpack`) `vm/ui.qvm` can load and parse `ui/menus.txt` and `.menu` scripts
//! (including `#include` and `#define` from `ui/menudef.h`) directly through `PakSet`.

use std::collections::{HashMap, VecDeque};

use ioq3_qcommon::pak::PakSet;

/// `MAX_TOKENLENGTH` from `code/qcommon/q_shared.h`.
pub const MAX_TOKEN_LENGTH: usize = 1_024;
/// Byte size of `pc_token_t` (`4 * 4 + MAX_TOKENLENGTH`).
pub const PC_TOKEN_STRUCT_SIZE: usize = 16 + MAX_TOKEN_LENGTH;
/// Maximum simultaneously open `UI_PC_LOAD_SOURCE` handles (`MAX_SOURCEFILES`).
pub const MAX_PC_SOURCES: usize = 64;
/// Maximum nested `#include` depth.
pub const MAX_INCLUDE_DEPTH: usize = 16;
/// Maximum nested macro expansion depth.
pub const MAX_MACRO_EXPANSION_DEPTH: usize = 16;

// --- Token types (`code/botlib/l_script.h`) ---

/// Double-quoted string literal (`TT_STRING`).
pub const TT_STRING: i32 = 1;
/// Single-quoted character literal (`TT_LITERAL`).
pub const TT_LITERAL: i32 = 2;
/// Numeric literal (`TT_NUMBER`).
pub const TT_NUMBER: i32 = 3;
/// Identifier / keyword (`TT_NAME`).
pub const TT_NAME: i32 = 4;
/// Punctuation / operator (`TT_PUNCTUATION`).
pub const TT_PUNCTUATION: i32 = 5;

// --- Numeric subtypes (`code/botlib/l_script.h`) ---

/// Decimal number (`TT_DECIMAL`).
pub const TT_DECIMAL: i32 = 0x0008;
/// Hexadecimal number (`TT_HEX`).
pub const TT_HEX: i32 = 0x0100;
/// Octal number (`TT_OCTAL`).
pub const TT_OCTAL: i32 = 0x0200;
/// Binary number (`TT_BINARY`).
pub const TT_BINARY: i32 = 0x0400;
/// Floating-point number (`TT_FLOAT`).
pub const TT_FLOAT: i32 = 0x0800;
/// Integer number (`TT_INTEGER`).
pub const TT_INTEGER: i32 = 0x1000;
/// Long suffix (`TT_LONG`).
pub const TT_LONG: i32 = 0x2000;
/// Unsigned suffix (`TT_UNSIGNED`).
pub const TT_UNSIGNED: i32 = 0x4000;

/// Preprocessor `#` punctuation subtype (`P_PRECOMP`).
pub const P_PRECOMP: i32 = 51;
/// Backslash `\` punctuation subtype (`P_BACKSLASH`).
pub const P_BACKSLASH: i32 = 50;

/// Default punctuation table matching `default_punctuations` in `code/botlib/l_script.c`
/// (longest tokens first so multi-character operators match greedily).
const PUNCTUATIONS: &[(&str, i32)] = &[
    (">>=", 1),
    ("<<=", 2),
    ("...", 3),
    ("##", 4),
    ("&&", 5),
    ("||", 6),
    (">=", 7),
    ("<=", 8),
    ("==", 9),
    ("!=", 10),
    ("*=", 11),
    ("/=", 12),
    ("%=", 13),
    ("+=", 14),
    ("-=", 15),
    ("++", 16),
    ("--", 17),
    ("&=", 18),
    ("|=", 19),
    ("^=", 20),
    (">>", 21),
    ("<<", 22),
    ("->", 23),
    ("::", 24),
    (".*", 25),
    ("*", 26),
    ("/", 27),
    ("%", 28),
    ("+", 29),
    ("-", 30),
    ("=", 31),
    ("&", 32),
    ("|", 33),
    ("^", 34),
    ("~", 35),
    ("!", 36),
    (">", 37),
    ("<", 38),
    (".", 39),
    (",", 40),
    (";", 41),
    (":", 42),
    ("?", 43),
    ("(", 44),
    (")", 45),
    ("{", 46),
    ("}", 47),
    ("[", 48),
    ("]", 49),
    ("\\", P_BACKSLASH),
    ("#", P_PRECOMP),
    ("$", 52),
];

/// Token produced by `UI_PC_READ_TOKEN`, mirroring `pc_token_t` (`code/qcommon/q_shared.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PcToken {
    /// `TT_STRING`, `TT_LITERAL`, `TT_NUMBER`, `TT_NAME`, or `TT_PUNCTUATION`.
    pub token_type: i32,
    /// Token-kind-specific subtype bitmask or punctuation code.
    pub subtype: i32,
    /// Integer value for numeric and character tokens.
    pub int_value: i32,
    /// Floating-point value for numeric and character tokens.
    pub float_value: f32,
    /// Token text (double quotes already stripped for `TT_STRING`, matching `PC_ReadTokenHandle`).
    pub string: String,
}

impl PcToken {
    /// Serialize this token into an authentic 1040-byte little-endian `pc_token_t` buffer.
    pub fn write_to_bytes(&self, dst: &mut [u8]) {
        if dst.len() < PC_TOKEN_STRUCT_SIZE {
            return;
        }
        let slot = &mut dst[..PC_TOKEN_STRUCT_SIZE];
        slot.fill(0);
        slot[0..4].copy_from_slice(&self.token_type.to_le_bytes());
        slot[4..8].copy_from_slice(&self.subtype.to_le_bytes());
        slot[8..12].copy_from_slice(&self.int_value.to_le_bytes());
        slot[12..16].copy_from_slice(&self.float_value.to_le_bytes());
        let bytes = self.string.as_bytes();
        let copy_len = bytes.len().min(MAX_TOKEN_LENGTH - 1);
        slot[16..16 + copy_len].copy_from_slice(&bytes[..copy_len]);
        slot[16 + copy_len] = 0;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NumberKind {
    Integer,
    Float,
}

#[derive(Clone, Debug)]
struct RawToken {
    token: PcToken,
    lines_crossed: usize,
}

#[derive(Clone, Debug)]
struct ExpandedToken {
    token: PcToken,
    blocked: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BranchGuard {
    Active,
    Skipped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BranchMatch {
    Matched,
    Unmatched,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ConditionalState {
    ParentInactive,
    ActiveBranch,
    AwaitingMatch,
    FinishedBeforeElse,
    ActiveElse,
    InactiveElse,
}

impl ConditionalState {
    const fn from_initial(guard: BranchGuard, matched: BranchMatch) -> Self {
        match (guard, matched) {
            (BranchGuard::Skipped, _) => Self::ParentInactive,
            (BranchGuard::Active, BranchMatch::Matched) => Self::ActiveBranch,
            (BranchGuard::Active, BranchMatch::Unmatched) => Self::AwaitingMatch,
        }
    }

    const fn is_active(self) -> bool {
        matches!(self, Self::ActiveBranch | Self::ActiveElse)
    }

    const fn on_elif(self, matched: BranchMatch) -> Self {
        match (self, matched) {
            (Self::ParentInactive, _) => Self::ParentInactive,
            (Self::ActiveBranch | Self::FinishedBeforeElse, _) => Self::FinishedBeforeElse,
            (Self::AwaitingMatch, BranchMatch::Matched) => Self::ActiveBranch,
            (Self::AwaitingMatch, BranchMatch::Unmatched) => Self::AwaitingMatch,
            (Self::ActiveElse | Self::InactiveElse, _) => Self::InactiveElse,
        }
    }

    const fn on_else(self) -> Self {
        match self {
            Self::ParentInactive => Self::ParentInactive,
            Self::AwaitingMatch => Self::ActiveElse,
            Self::ActiveBranch
            | Self::FinishedBeforeElse
            | Self::ActiveElse
            | Self::InactiveElse => Self::InactiveElse,
        }
    }
}

#[derive(Clone, Debug)]
struct ScriptFrame {
    filename: String,
    bytes: Vec<u8>,
    pos: usize,
    line: i32,
}

impl ScriptFrame {
    fn new(filename: String, text: String) -> Self {
        Self {
            filename,
            bytes: text.into_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos.saturating_add(offset)).copied()
    }

    fn advance(&mut self) -> Option<u8> {
        let ch = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        if ch == b'\n' {
            self.line = self.line.saturating_add(1);
        }
        Some(ch)
    }

    fn skip_whitespace_and_comments(&mut self) -> usize {
        let mut lines_crossed = 0_usize;
        loop {
            while let Some(b) = self.peek(0) {
                if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c) {
                    if b == b'\n' {
                        lines_crossed += 1;
                    }
                    let _ = self.advance();
                } else {
                    break;
                }
            }
            if self.peek(0) == Some(b'/') && self.peek(1) == Some(b'/') {
                let _ = self.advance();
                let _ = self.advance();
                while let Some(b) = self.advance() {
                    if b == b'\n' {
                        lines_crossed += 1;
                        break;
                    }
                }
                continue;
            }
            if self.peek(0) == Some(b'/') && self.peek(1) == Some(b'*') {
                let _ = self.advance();
                let _ = self.advance();
                while let Some(b) = self.advance() {
                    if b == b'\n' {
                        lines_crossed += 1;
                    }
                    if b == b'*' && self.peek(0) == Some(b'/') {
                        let _ = self.advance();
                        break;
                    }
                }
                continue;
            }
            break;
        }
        lines_crossed
    }

    fn read_escape_byte(&mut self) -> u8 {
        match self.advance().unwrap_or(b'\\') {
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'a' => 0x07,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'v' => 0x0b,
            b'0' => 0,
            other => other,
        }
    }

    fn read_string(&mut self) -> PcToken {
        let mut out = Vec::new();
        loop {
            // Consume opening `"`
            let _ = self.advance();
            while let Some(b) = self.advance() {
                if b == b'"' {
                    break;
                }
                let decoded = if b == b'\\' {
                    self.read_escape_byte()
                } else {
                    b
                };
                if out.len() < MAX_TOKEN_LENGTH - 1 {
                    out.push(decoded);
                }
            }
            // Adjacent string literal concatenation (`"foo" "bar"` -> `"foobar"`).
            let saved_pos = self.pos;
            let saved_line = self.line;
            let _ = self.skip_whitespace_and_comments();
            if self.peek(0) != Some(b'"') {
                self.pos = saved_pos;
                self.line = saved_line;
                break;
            }
        }
        let string = String::from_utf8_lossy(&out).into_owned();
        let subtype = i32::try_from(string.len()).unwrap_or(i32::MAX);
        PcToken {
            token_type: TT_STRING,
            subtype,
            int_value: 0,
            float_value: 0.0,
            string,
        }
    }

    fn read_char_literal(&mut self) -> PcToken {
        let _ = self.advance(); // opening '\''
        let mut out = Vec::new();
        while let Some(b) = self.advance() {
            if b == b'\'' {
                break;
            }
            let decoded = if b == b'\\' {
                self.read_escape_byte()
            } else {
                b
            };
            if out.len() < MAX_TOKEN_LENGTH - 1 {
                out.push(decoded);
            }
        }
        let first = out.first().copied().unwrap_or(0);
        let string = String::from_utf8_lossy(&out).into_owned();
        PcToken {
            token_type: TT_LITERAL,
            subtype: i32::from(first),
            int_value: i32::from(first),
            float_value: f32::from(first),
            string,
        }
    }

    fn read_number(&mut self) -> PcToken {
        let start = self.pos;
        if self.peek(0) == Some(b'0') && matches!(self.peek(1), Some(b'x' | b'X')) {
            return self.read_radix_number(start, 16, TT_HEX);
        }
        if self.peek(0) == Some(b'0') && matches!(self.peek(1), Some(b'b' | b'B')) {
            return self.read_radix_number(start, 2, TT_BINARY);
        }

        let mut has_dot = false;
        let mut has_exp = false;
        while let Some(b) = self.peek(0) {
            if b.is_ascii_digit() {
                let _ = self.advance();
            } else if b == b'.' && !has_dot && !has_exp {
                has_dot = true;
                let _ = self.advance();
            } else if matches!(b, b'e' | b'E') && !has_exp {
                has_exp = true;
                let _ = self.advance();
                if matches!(self.peek(0), Some(b'+' | b'-')) {
                    let _ = self.advance();
                }
            } else {
                break;
            }
        }

        let num_end = self.pos;
        let kind = if has_dot || has_exp {
            NumberKind::Float
        } else {
            NumberKind::Integer
        };
        let suffix_flags = self.consume_number_suffixes(kind);
        let raw_num = String::from_utf8_lossy(&self.bytes[start..num_end]).into_owned();
        let full = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();

        if has_dot || has_exp {
            let float_value = raw_num.parse::<f32>().unwrap_or(0.0);
            let int_value = parse_float_int_part(&raw_num, float_value);
            return PcToken {
                token_type: TT_NUMBER,
                subtype: TT_DECIMAL | TT_FLOAT | suffix_flags,
                int_value,
                float_value,
                string: truncate_token_string(full),
            };
        }

        let is_octal = raw_num.len() > 1
            && raw_num.starts_with('0')
            && raw_num.bytes().all(|b| (b'0'..=b'7').contains(&b));
        let (radix, radix_flag) = if is_octal {
            (8, TT_OCTAL)
        } else {
            (10, TT_DECIMAL)
        };
        let parsed = u64::from_str_radix(&raw_num, radix).unwrap_or(0);
        let int_value = u64_low_i32(parsed);
        let float_value = u64_to_f32(parsed);
        PcToken {
            token_type: TT_NUMBER,
            subtype: radix_flag | TT_INTEGER | suffix_flags,
            int_value,
            float_value,
            string: truncate_token_string(full),
        }
    }

    fn read_radix_number(&mut self, start: usize, radix: u32, flag: i32) -> PcToken {
        let _ = self.advance(); // '0'
        let _ = self.advance(); // 'x' or 'b'
        let digits_start = self.pos;
        while let Some(b) = self.peek(0) {
            let valid = if radix == 16 {
                b.is_ascii_hexdigit()
            } else {
                matches!(b, b'0' | b'1')
            };
            if valid {
                let _ = self.advance();
            } else {
                break;
            }
        }
        let digits_end = self.pos;
        let suffix_flags = self.consume_number_suffixes(NumberKind::Integer);
        let digits = String::from_utf8_lossy(&self.bytes[digits_start..digits_end]);
        let parsed = u64::from_str_radix(&digits, radix).unwrap_or(0);
        let full = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
        PcToken {
            token_type: TT_NUMBER,
            subtype: flag | TT_INTEGER | suffix_flags,
            int_value: u64_low_i32(parsed),
            float_value: u64_to_f32(parsed),
            string: truncate_token_string(full),
        }
    }

    fn consume_number_suffixes(&mut self, kind: NumberKind) -> i32 {
        let mut flags = 0_i32;
        if kind == NumberKind::Float {
            if matches!(self.peek(0), Some(b'f' | b'F' | b'l' | b'L')) {
                let _ = self.advance();
            }
            return flags;
        }
        while let Some(b) = self.peek(0) {
            match b {
                b'u' | b'U' => {
                    flags |= TT_UNSIGNED;
                    let _ = self.advance();
                }
                b'l' | b'L' => {
                    flags |= TT_LONG;
                    let _ = self.advance();
                }
                _ => break,
            }
        }
        flags
    }

    fn read_name(&mut self) -> PcToken {
        let start = self.pos;
        while let Some(b) = self.peek(0) {
            if b.is_ascii_alphanumeric() || b == b'_' {
                let _ = self.advance();
            } else {
                break;
            }
        }
        let string = truncate_token_string(
            String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned(),
        );
        let subtype = i32::try_from(string.len()).unwrap_or(i32::MAX);
        PcToken {
            token_type: TT_NAME,
            subtype,
            int_value: 0,
            float_value: 0.0,
            string,
        }
    }

    fn read_punctuation(&mut self) -> PcToken {
        let rest = &self.bytes[self.pos..];
        for &(punct, code) in PUNCTUATIONS {
            if rest.starts_with(punct.as_bytes()) {
                for _ in 0..punct.len() {
                    let _ = self.advance();
                }
                return PcToken {
                    token_type: TT_PUNCTUATION,
                    subtype: code,
                    int_value: 0,
                    float_value: 0.0,
                    string: punct.to_owned(),
                };
            }
        }
        let byte = self.advance().unwrap_or(0);
        PcToken {
            token_type: TT_PUNCTUATION,
            subtype: 0,
            int_value: 0,
            float_value: 0.0,
            string: char::from(byte).to_string(),
        }
    }

    fn next_raw_token(&mut self) -> Option<RawToken> {
        let lines_crossed = self.skip_whitespace_and_comments();
        let ch = self.peek(0)?;
        let token = if ch == b'"' {
            self.read_string()
        } else if ch == b'\'' {
            self.read_char_literal()
        } else if ch.is_ascii_digit()
            || (ch == b'.' && self.peek(1).is_some_and(|next| next.is_ascii_digit()))
        {
            self.read_number()
        } else if ch.is_ascii_alphabetic() || ch == b'_' {
            self.read_name()
        } else {
            self.read_punctuation()
        };
        Some(RawToken {
            token,
            lines_crossed,
        })
    }

    fn read_rest_of_line_tokens(&mut self) -> Vec<PcToken> {
        let mut out = Vec::new();
        loop {
            let saved_pos = self.pos;
            let saved_line = self.line;
            let Some(raw) = self.next_raw_token() else {
                break;
            };
            if raw.lines_crossed > 0 {
                self.pos = saved_pos;
                self.line = saved_line;
                break;
            }
            // Backslash immediately before newline continues the directive onto the next line.
            if raw.token.token_type == TT_PUNCTUATION && raw.token.subtype == P_BACKSLASH {
                if self.peek(0) == Some(b'\n') {
                    let _ = self.advance();
                    continue;
                }
                if self.peek(0) == Some(b'\r') && self.peek(1) == Some(b'\n') {
                    let _ = self.advance();
                    let _ = self.advance();
                    continue;
                }
            }
            out.push(raw.token);
        }
        out
    }
}

fn truncate_token_string(mut text: String) -> String {
    if text.len() >= MAX_TOKEN_LENGTH {
        let mut end = MAX_TOKEN_LENGTH - 1;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

fn u64_low_i32(value: u64) -> i32 {
    let bytes = value.to_le_bytes();
    i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn u64_to_f32(value: u64) -> f32 {
    format!("{value}").parse::<f32>().unwrap_or(0.0)
}

fn parse_float_int_part(raw: &str, float_value: f32) -> i32 {
    if !float_value.is_finite() {
        return 0;
    }
    if !raw.contains(['e', 'E'])
        && let Some((head, _)) = raw.split_once('.')
    {
        return if head.is_empty() {
            0
        } else {
            head.parse::<i64>().ok().map_or(0, |v| {
                i32::try_from(v.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0)
            })
        };
    }
    let truncated = float_value.trunc();
    format!("{truncated:.0}")
        .parse::<i64>()
        .ok()
        .map_or(0, |v| {
            i32::try_from(v.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0)
        })
}

fn normalize_include_path(path: &str) -> String {
    path.trim().replace('\\', "/")
}

fn parent_directory(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

#[derive(Debug)]
struct PcSource {
    root_filename: String,
    script_stack: Vec<ScriptFrame>,
    defines: HashMap<String, Vec<PcToken>>,
    pending: VecDeque<ExpandedToken>,
    conditionals: Vec<ConditionalState>,
}

impl PcSource {
    fn new(filename: String, text: String, global_defines: &HashMap<String, Vec<PcToken>>) -> Self {
        let frame = ScriptFrame::new(filename.clone(), text);
        Self {
            root_filename: filename,
            script_stack: vec![frame],
            defines: global_defines.clone(),
            pending: VecDeque::new(),
            conditionals: Vec::new(),
        }
    }

    fn is_skipping(&self) -> bool {
        self.conditionals.last().is_some_and(|c| !c.is_active())
    }

    fn source_file_and_line(&self) -> (&str, i32) {
        self.script_stack
            .last()
            .map_or((self.root_filename.as_str(), 0), |frame| {
                (frame.filename.as_str(), frame.line)
            })
    }

    fn next_raw_from_stack(&mut self) -> Option<RawToken> {
        loop {
            let frame = self.script_stack.last_mut()?;
            if let Some(raw) = frame.next_raw_token() {
                return Some(raw);
            }
            let _ = self.script_stack.pop();
        }
    }

    fn read_directive_line(&mut self) -> Vec<PcToken> {
        self.script_stack
            .last_mut()
            .map_or_else(Vec::new, ScriptFrame::read_rest_of_line_tokens)
    }

    fn eval_condition(&self, tokens: &[PcToken]) -> bool {
        if tokens.is_empty() {
            return false;
        }
        let mut idx = 0_usize;
        let negate = if tokens
            .first()
            .is_some_and(|t| t.token_type == TT_PUNCTUATION && t.string == "!")
        {
            idx += 1;
            true
        } else {
            false
        };
        let truthy = match tokens.get(idx) {
            Some(tok) if tok.token_type == TT_NUMBER => tok.int_value != 0,
            Some(tok) if tok.token_type == TT_NAME && tok.string == "defined" => {
                let mut name_idx = idx + 1;
                if tokens
                    .get(name_idx)
                    .is_some_and(|t| t.token_type == TT_PUNCTUATION && t.string == "(")
                {
                    name_idx += 1;
                }
                tokens.get(name_idx).is_some_and(|t| {
                    t.token_type == TT_NAME && self.defines.contains_key(&t.string)
                })
            }
            Some(tok) if tok.token_type == TT_NAME => self
                .defines
                .get(&tok.string)
                .and_then(|vals| vals.first())
                .is_some_and(|val| val.token_type == TT_NUMBER && val.int_value != 0),
            _ => false,
        };
        if negate { !truthy } else { truthy }
    }

    fn handle_include<F>(&mut self, args: &[PcToken], loader: &mut F)
    where
        F: FnMut(&str) -> Option<String>,
    {
        if self.script_stack.len() >= MAX_INCLUDE_DEPTH {
            return;
        }
        let raw_path = match args.first() {
            Some(tok) if tok.token_type == TT_STRING => tok.string.clone(),
            Some(tok) if tok.token_type == TT_PUNCTUATION && tok.string == "<" => {
                let mut assembled = String::new();
                for part in args.iter().skip(1) {
                    if part.token_type == TT_PUNCTUATION && part.string == ">" {
                        break;
                    }
                    assembled.push_str(&part.string);
                }
                assembled
            }
            _ => return,
        };
        let path = normalize_include_path(&raw_path);
        if path.is_empty() {
            return;
        }
        if let Some(content) = loader(&path) {
            self.script_stack.push(ScriptFrame::new(path, content));
            return;
        }
        let parent = self
            .script_stack
            .last()
            .map_or("", |f| parent_directory(&f.filename));
        if !parent.is_empty() {
            let relative = format!("{parent}/{path}");
            if let Some(content) = loader(&relative) {
                self.script_stack.push(ScriptFrame::new(relative, content));
            }
        }
    }

    fn handle_directive<F>(&mut self, loader: &mut F)
    where
        F: FnMut(&str) -> Option<String>,
    {
        let line_tokens = self.read_directive_line();
        let Some(first) = line_tokens.first() else {
            return;
        };
        if first.token_type != TT_NAME {
            return;
        }
        let directive = first.string.as_str();
        let rest = &line_tokens[1..];
        let skipping = self.is_skipping();

        let guard = if skipping {
            BranchGuard::Skipped
        } else {
            BranchGuard::Active
        };
        let to_match = |flag: bool| {
            if flag {
                BranchMatch::Matched
            } else {
                BranchMatch::Unmatched
            }
        };

        match directive {
            "ifdef" => {
                let matched = to_match(rest.first().is_some_and(|tok| {
                    tok.token_type == TT_NAME && self.defines.contains_key(&tok.string)
                }));
                self.conditionals
                    .push(ConditionalState::from_initial(guard, matched));
            }
            "ifndef" => {
                let matched = to_match(rest.first().is_some_and(|tok| {
                    tok.token_type == TT_NAME && !self.defines.contains_key(&tok.string)
                }));
                self.conditionals
                    .push(ConditionalState::from_initial(guard, matched));
            }
            "if" => {
                let matched = to_match(self.eval_condition(rest));
                self.conditionals
                    .push(ConditionalState::from_initial(guard, matched));
            }
            "elif" => {
                let matched = to_match(self.eval_condition(rest));
                if let Some(top) = self.conditionals.last_mut() {
                    *top = top.on_elif(matched);
                }
            }
            "else" => {
                if let Some(top) = self.conditionals.last_mut() {
                    *top = top.on_else();
                }
            }
            "endif" => {
                let _ = self.conditionals.pop();
            }
            "include" if !skipping => self.handle_include(rest, loader),
            "define" if !skipping => {
                if let Some(name_tok) = rest.first()
                    && name_tok.token_type == TT_NAME
                {
                    self.defines
                        .insert(name_tok.string.clone(), rest[1..].to_vec());
                }
            }
            "undef" if !skipping => {
                if let Some(name_tok) = rest.first()
                    && name_tok.token_type == TT_NAME
                {
                    self.defines.remove(&name_tok.string);
                }
            }
            _ => {}
        }
    }

    fn read_token<F>(&mut self, loader: &mut F) -> Option<PcToken>
    where
        F: FnMut(&str) -> Option<String>,
    {
        loop {
            if let Some(expanded) = self.pending.pop_front() {
                if let Some(token) = self.try_expand_or_emit(expanded) {
                    return Some(token);
                }
                continue;
            }

            let raw = self.next_raw_from_stack()?;
            if raw.token.token_type == TT_PUNCTUATION && raw.token.subtype == P_PRECOMP {
                self.handle_directive(loader);
                continue;
            }
            if self.is_skipping() {
                continue;
            }
            let item = ExpandedToken {
                token: raw.token,
                blocked: Vec::new(),
            };
            if let Some(token) = self.try_expand_or_emit(item) {
                return Some(token);
            }
        }
    }

    fn try_expand_or_emit(&mut self, item: ExpandedToken) -> Option<PcToken> {
        if item.token.token_type == TT_NAME
            && item.blocked.len() < MAX_MACRO_EXPANSION_DEPTH
            && !item.blocked.contains(&item.token.string)
            && let Some(replacement) = self.defines.get(&item.token.string)
        {
            let mut next_blocked = item.blocked;
            next_blocked.push(item.token.string);
            for tok in replacement.iter().rev() {
                self.pending.push_front(ExpandedToken {
                    token: tok.clone(),
                    blocked: next_blocked.clone(),
                });
            }
            return None;
        }
        Some(item.token)
    }
}

/// Manages `UI_PC_*` global defines and open preprocessed source handles.
#[derive(Debug, Default)]
pub struct UiPrecompiler {
    global_defines: HashMap<String, Vec<PcToken>>,
    sources: HashMap<i32, PcSource>,
}

impl UiPrecompiler {
    /// Create a fresh precompiler with no global defines or open handles.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a global `#define` (`UI_PC_ADD_GLOBAL_DEFINE`, syscall `57`).
    ///
    /// Accepts `"NAME"` or `"NAME replacement tokens"`, matching `PC_AddGlobalDefine`.
    /// Returns `true` if the definition starts with a valid identifier.
    pub fn add_global_define(&mut self, definition: &str) -> bool {
        let mut frame = ScriptFrame::new("<global>".to_owned(), definition.to_owned());
        let Some(first) = frame.next_raw_token() else {
            return false;
        };
        if first.token.token_type != TT_NAME {
            return false;
        }
        let replacement = frame.read_rest_of_line_tokens();
        self.global_defines.insert(first.token.string, replacement);
        true
    }

    /// Load a source file from `PakSet` (`UI_PC_LOAD_SOURCE`, syscall `58`).
    ///
    /// Returns a 1-based handle in `1..=MAX_PC_SOURCES`, or `0` on failure.
    pub fn load_source(&mut self, filename: &str, paks: Option<&PakSet>) -> i32 {
        self.load_source_with_loader(filename, |path| load_text_from_paks(paks, path))
    }

    /// Load a source file using a custom file loader (used by tests and `PakSet` wrappers).
    ///
    /// Returns a 1-based handle in `1..=MAX_PC_SOURCES`, or `0` on failure.
    pub fn load_source_with_loader<F>(&mut self, filename: &str, mut loader: F) -> i32
    where
        F: FnMut(&str) -> Option<String>,
    {
        let normalized = normalize_include_path(filename);
        if normalized.is_empty() {
            return 0;
        }
        let max_handles = i32::try_from(MAX_PC_SOURCES).unwrap_or(64);
        let Some(handle) = (1..=max_handles).find(|h| !self.sources.contains_key(h)) else {
            return 0;
        };
        let Some(text) = loader(&normalized) else {
            return 0;
        };
        let source = PcSource::new(normalized, text, &self.global_defines);
        self.sources.insert(handle, source);
        handle
    }

    /// Close an open source handle (`UI_PC_FREE_SOURCE`, syscall `59`).
    ///
    /// Returns `true` if `handle` was open and freed.
    pub fn free_source(&mut self, handle: i32) -> bool {
        self.sources.remove(&handle).is_some()
    }

    /// Read the next preprocessed token from `handle` using `PakSet` for `#include`s
    /// (`UI_PC_READ_TOKEN`, syscall `60`).
    pub fn read_token(&mut self, handle: i32, paks: Option<&PakSet>) -> Option<PcToken> {
        self.read_token_with_loader(handle, |path| load_text_from_paks(paks, path))
    }

    /// Read the next preprocessed token from `handle` using a custom `#include` loader.
    pub fn read_token_with_loader<F>(&mut self, handle: i32, mut loader: F) -> Option<PcToken>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let source = self.sources.get_mut(&handle)?;
        source.read_token(&mut loader)
    }

    /// Return the active `(filename, line)` for `handle` (`UI_PC_SOURCE_FILE_AND_LINE`, syscall `61`).
    #[must_use]
    pub fn source_file_and_line(&self, handle: i32) -> Option<(&str, i32)> {
        self.sources
            .get(&handle)
            .map(PcSource::source_file_and_line)
    }
}

fn load_text_from_paks(paks: Option<&PakSet>, path: &str) -> Option<String> {
    let bytes = paks?.read_file_with_loose(path).ok().flatten()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_menu_files() -> HashMap<String, String> {
        let mut files: HashMap<String, String> = HashMap::new();
        files.insert(
            "ui/menudef.h".to_owned(),
            r#"
            /* Team Arena menu constants */
            #define ITEM_TYPE_BUTTON 1
            #define ITEM_TYPE_YESNO 11
            #define WINDOW_STYLE_SHADER 3
            #define FEEDER_CINEMATICS 0x0f
            #define VOICECHAT_GETFLAG "getflag"
            "#
            .to_owned(),
        );
        files.insert(
            "ui/test.menu".to_owned(),
            r#"
            #include "ui/menudef.h"
            #define FOCUS_ALPHA .75
            {
                menuDef {
                    name "filter_popmenu"
                    focusColor 1 FOCUS_ALPHA 0 1
                    itemDef {
                        type ITEM_TYPE_YESNO
                        style WINDOW_STYLE_SHADER
                        feeder FEEDER_CINEMATICS
                        text "View " "Empty:"
                        voice VOICECHAT_GETFLAG
                        offset -12
                    }
                }
            }
            "#
            .to_owned(),
        );
        files
    }

    #[test]
    fn lexes_and_preprocesses_menu_with_include_and_define() {
        let files = sample_menu_files();
        let mut pc = UiPrecompiler::new();
        let handle = pc.load_source_with_loader("ui/test.menu", |p| files.get(p).cloned());
        assert_eq!(handle, 1, "first loaded source must receive handle 1");

        let mut tokens = Vec::new();
        while let Some(tok) = pc.read_token_with_loader(handle, |p| files.get(p).cloned()) {
            tokens.push(tok);
        }

        let strings: Vec<&str> = tokens.iter().map(|t| t.string.as_str()).collect();
        assert_eq!(
            strings,
            vec![
                "{",
                "menuDef",
                "{",
                "name",
                "filter_popmenu",
                "focusColor",
                "1",
                ".75",
                "0",
                "1",
                "itemDef",
                "{",
                "type",
                "11",
                "style",
                "3",
                "feeder",
                "0x0f",
                "text",
                "View Empty:",
                "voice",
                "getflag",
                "offset",
                "-",
                "12",
                "}",
                "}",
                "}",
            ],
            "preprocessed token stream must expand #include, #define, and concat adjacent strings"
        );

        assert!(
            pc.free_source(handle),
            "free_source returns true for open handle"
        );
        assert!(!pc.free_source(handle), "double free_source returns false");
    }

    #[test]
    fn lexes_float_hex_and_concatenated_string_token_subtypes() {
        let files = sample_menu_files();
        let mut pc = UiPrecompiler::new();
        let handle = pc.load_source_with_loader("ui/test.menu", |p| files.get(p).cloned());
        let mut tokens = Vec::new();
        while let Some(tok) = pc.read_token_with_loader(handle, |p| files.get(p).cloned()) {
            tokens.push(tok);
        }

        let alpha_tok = tokens
            .iter()
            .find(|t| t.string == ".75")
            .expect("missing .75 token");
        assert_eq!(alpha_tok.token_type, TT_NUMBER, ".75 is TT_NUMBER");
        assert_ne!(alpha_tok.subtype & TT_FLOAT, 0, ".75 has TT_FLOAT subtype");
        assert!(
            (alpha_tok.float_value - 0.75).abs() < 1e-6,
            ".75 float value"
        );

        let feeder_tok = tokens
            .iter()
            .find(|t| t.string == "0x0f")
            .expect("missing hex feeder token");
        assert_eq!(feeder_tok.token_type, TT_NUMBER, "0x0f is TT_NUMBER");
        assert_ne!(feeder_tok.subtype & TT_HEX, 0, "0x0f has TT_HEX subtype");
        assert_eq!(feeder_tok.int_value, 15, "0x0f intvalue == 15");
        assert!(
            (feeder_tok.float_value - 15.0).abs() < 1e-6,
            "0x0f floatvalue == 15.0"
        );

        let text_tok = tokens
            .iter()
            .find(|t| t.string == "View Empty:")
            .expect("missing concatenated string token");
        assert_eq!(
            text_tok.token_type, TT_STRING,
            "concatenated text is TT_STRING"
        );
    }

    #[test]
    fn supports_global_defines_conditionals_and_source_file_and_line() {
        let mut files: HashMap<String, String> = HashMap::new();
        files.insert(
            "ui/cond.menu".to_owned(),
            "alpha\n#ifdef MISSIONPACK\nBETA_VAL\n#else\ngamma\n#endif\n#ifndef UNSET\ndelta\n#endif\n"
                .to_owned(),
        );

        let mut pc = UiPrecompiler::new();
        assert!(
            pc.add_global_define("MISSIONPACK"),
            "flag global define succeeds"
        );
        assert!(
            pc.add_global_define("BETA_VAL 42"),
            "value global define succeeds"
        );
        assert!(
            !pc.add_global_define("123 invalid"),
            "numeric global define name must be rejected"
        );

        let h = pc.load_source_with_loader("ui/cond.menu", |p| files.get(p).cloned());
        assert_eq!(h, 1, "handle 1 allocated");

        let t1 = pc
            .read_token_with_loader(h, |p| files.get(p).cloned())
            .expect("alpha token");
        assert_eq!(t1.string, "alpha");
        assert_eq!(
            pc.source_file_and_line(h),
            Some(("ui/cond.menu", 1)),
            "line number tracked on line 1"
        );

        let t2 = pc
            .read_token_with_loader(h, |p| files.get(p).cloned())
            .expect("BETA_VAL expanded token");
        assert_eq!(t2.token_type, TT_NUMBER);
        assert_eq!(t2.int_value, 42);
        assert_eq!(
            pc.source_file_and_line(h),
            Some(("ui/cond.menu", 3)),
            "line number advances through #ifdef"
        );

        let t3 = pc
            .read_token_with_loader(h, |p| files.get(p).cloned())
            .expect("delta token");
        assert_eq!(t3.string, "delta");
        assert!(
            pc.read_token_with_loader(h, |p| files.get(p).cloned())
                .is_none(),
            "EOF returns None"
        );
    }

    #[test]
    fn prevents_self_referential_macro_infinite_loop() {
        let mut files: HashMap<String, String> = HashMap::new();
        files.insert(
            "ui/loop.menu".to_owned(),
            "#define SELF SELF\nSELF done\n".to_owned(),
        );

        let mut pc = UiPrecompiler::new();
        let h = pc.load_source_with_loader("ui/loop.menu", |p| files.get(p).cloned());
        let first = pc
            .read_token_with_loader(h, |p| files.get(p).cloned())
            .expect("SELF token");
        let second = pc
            .read_token_with_loader(h, |p| files.get(p).cloned())
            .expect("done token");
        assert_eq!(first.string, "SELF");
        assert_eq!(second.string, "done");
    }

    #[test]
    fn pc_token_writes_exact_1040_byte_c_abi() {
        let tok = PcToken {
            token_type: TT_NUMBER,
            subtype: TT_DECIMAL | TT_FLOAT,
            int_value: 3,
            float_value: 3.5,
            string: "3.5".to_owned(),
        };
        let mut buf = vec![0xAA_u8; PC_TOKEN_STRUCT_SIZE + 8];
        tok.write_to_bytes(&mut buf);

        assert_eq!(
            i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            TT_NUMBER
        );
        assert_eq!(
            i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            TT_DECIMAL | TT_FLOAT
        );
        assert_eq!(i32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]), 3);
        assert!(
            (f32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) - 3.5).abs() < 1e-6,
            "floatvalue at offset 12"
        );
        assert_eq!(&buf[16..20], b"3.5\0");
        assert_eq!(buf[PC_TOKEN_STRUCT_SIZE - 1], 0);
        assert_eq!(
            buf[PC_TOKEN_STRUCT_SIZE], 0xAA,
            "bytes past pc_token_t must not be overwritten"
        );
    }
}
