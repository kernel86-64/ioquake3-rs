//! Bot library script precompiler, ported from `code/botlib/l_precomp.c`.
//!
//! The C precompiler combines `l_precomp.c` with tokenization from
//! `l_script.c`. This port keeps that behavior in safe Rust using owned
//! `String`/`Vec` data instead of raw pointers and heap pools:
//!
//! * [`Precompiler`] owns all loaded [`Source`]s, global defines, include
//!   paths, punctuation tables, an optional virtual file loader, and
//!   diagnostics.
//! * [`Precompiler::load_source_memory`] / [`Precompiler::load_source_file`]
//!   create a [`SourceHandle`] with the C builtin defines (`__LINE__`,
//!   `__FILE__`, `__DATE__`, `__TIME__`) plus copied global defines.
//! * Tokenization mirrors `l_script.c`: C/C++ comments, quoted strings with
//!   escape decoding and adjacent-string concatenation, character literals
//!   (parsed through the same string reader, like the C tokenizer), decimal/
//!   octal/hex/binary/float numbers, names, and the default punctuation table.
//! * Directives and macro expansion mirror `l_precomp.c`, including `#include`,
//!   object/function-like defines, `#` stringizing, `##` token pasting,
//!   conditionals, `#eval`/`#evalfloat`, `$evalint`/`$evalfloat`, and `defined`.
//!
//! `__DATE__` and `__TIME__` expand to the current UTC date/time formatted as
//! `"Mmm dd yyyy"` and `"hh:mm:ss"` (including the surrounding quotes, like
//! the C `ctime`-derived implementation). They are therefore not deterministic
//! across runs; tests only rely on their presence/shape.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum token/string length (`MAX_TOKEN` in `l_script.h`).
pub const MAX_TOKEN: usize = 1024;

/// Token type codes (`TT_*` in `l_script.h`).
pub const TT_STRING: i32 = 1;
/// `TT_LITERAL`
pub const TT_LITERAL: i32 = 2;
/// `TT_NUMBER`
pub const TT_NUMBER: i32 = 3;
/// `TT_NAME`
pub const TT_NAME: i32 = 4;
/// `TT_PUNCTUATION`
pub const TT_PUNCTUATION: i32 = 5;

/// Number subtype: decimal.
pub const TT_DECIMAL: i32 = 0x0008;
/// Number subtype: hexadecimal.
pub const TT_HEX: i32 = 0x0100;
/// Number subtype: octal.
pub const TT_OCTAL: i32 = 0x0200;
/// Number subtype: binary.
pub const TT_BINARY: i32 = 0x0400;
/// Number subtype: floating point.
pub const TT_FLOAT: i32 = 0x0800;
/// Number subtype: integer.
pub const TT_INTEGER: i32 = 0x1000;
/// Number subtype: long.
pub const TT_LONG: i32 = 0x2000;
/// Number subtype: unsigned.
pub const TT_UNSIGNED: i32 = 0x4000;

/// Punctuation ids (`P_*` in `l_script.h`).
pub const P_RSHIFT_ASSIGN: i32 = 1;
/// `P_LSHIFT_ASSIGN`
pub const P_LSHIFT_ASSIGN: i32 = 2;
/// `P_PARMS`
pub const P_PARMS: i32 = 3;
/// `P_PRECOMPMERGE`
pub const P_PRECOMPMERGE: i32 = 4;
/// `P_LOGIC_AND`
pub const P_LOGIC_AND: i32 = 5;
/// `P_LOGIC_OR`
pub const P_LOGIC_OR: i32 = 6;
/// `P_LOGIC_GEQ`
pub const P_LOGIC_GEQ: i32 = 7;
/// `P_LOGIC_LEQ`
pub const P_LOGIC_LEQ: i32 = 8;
/// `P_LOGIC_EQ`
pub const P_LOGIC_EQ: i32 = 9;
/// `P_LOGIC_UNEQ`
pub const P_LOGIC_UNEQ: i32 = 10;
/// `P_MUL_ASSIGN`
pub const P_MUL_ASSIGN: i32 = 11;
/// `P_DIV_ASSIGN`
pub const P_DIV_ASSIGN: i32 = 12;
/// `P_MOD_ASSIGN`
pub const P_MOD_ASSIGN: i32 = 13;
/// `P_ADD_ASSIGN`
pub const P_ADD_ASSIGN: i32 = 14;
/// `P_SUB_ASSIGN`
pub const P_SUB_ASSIGN: i32 = 15;
/// `P_INC`
pub const P_INC: i32 = 16;
/// `P_DEC`
pub const P_DEC: i32 = 17;
/// `P_BIN_AND_ASSIGN`
pub const P_BIN_AND_ASSIGN: i32 = 18;
/// `P_BIN_OR_ASSIGN`
pub const P_BIN_OR_ASSIGN: i32 = 19;
/// `P_BIN_XOR_ASSIGN`
pub const P_BIN_XOR_ASSIGN: i32 = 20;
/// `P_RSHIFT`
pub const P_RSHIFT: i32 = 21;
/// `P_LSHIFT`
pub const P_LSHIFT: i32 = 22;
/// `P_POINTERREF`
pub const P_POINTERREF: i32 = 23;
/// `P_CPP1`
pub const P_CPP1: i32 = 24;
/// `P_CPP2`
pub const P_CPP2: i32 = 25;
/// `P_MUL`
pub const P_MUL: i32 = 26;
/// `P_DIV`
pub const P_DIV: i32 = 27;
/// `P_MOD`
pub const P_MOD: i32 = 28;
/// `P_ADD`
pub const P_ADD: i32 = 29;
/// `P_SUB`
pub const P_SUB: i32 = 30;
/// `P_ASSIGN`
pub const P_ASSIGN: i32 = 31;
/// `P_BIN_AND`
pub const P_BIN_AND: i32 = 32;
/// `P_BIN_OR`
pub const P_BIN_OR: i32 = 33;
/// `P_BIN_XOR`
pub const P_BIN_XOR: i32 = 34;
/// `P_BIN_NOT`
pub const P_BIN_NOT: i32 = 35;
/// `P_LOGIC_NOT`
pub const P_LOGIC_NOT: i32 = 36;
/// `P_LOGIC_GREATER`
pub const P_LOGIC_GREATER: i32 = 37;
/// `P_LOGIC_LESS`
pub const P_LOGIC_LESS: i32 = 38;
/// `P_REF`
pub const P_REF: i32 = 39;
/// `P_COMMA`
pub const P_COMMA: i32 = 40;
/// `P_SEMICOLON`
pub const P_SEMICOLON: i32 = 41;
/// `P_COLON`
pub const P_COLON: i32 = 42;
/// `P_QUESTIONMARK`
pub const P_QUESTIONMARK: i32 = 43;
/// `P_PARENTHESESOPEN`
pub const P_PARENTHESESOPEN: i32 = 44;
/// `P_PARENTHESESCLOSE`
pub const P_PARENTHESESCLOSE: i32 = 45;
/// `P_BRACEOPEN`
pub const P_BRACEOPEN: i32 = 46;
/// `P_BRACECLOSE`
pub const P_BRACECLOSE: i32 = 47;
/// `P_SQBRACKETOPEN`
pub const P_SQBRACKETOPEN: i32 = 48;
/// `P_SQBRACKETCLOSE`
pub const P_SQBRACKETCLOSE: i32 = 49;
/// `P_BACKSLASH`
pub const P_BACKSLASH: i32 = 50;
/// `P_PRECOMP`
pub const P_PRECOMP: i32 = 51;
/// `P_DOLLAR`
pub const P_DOLLAR: i32 = 52;

/// `DEFINE_FIXED` flag: define is a builtin and cannot be undefined/redefined.
pub const DEFINE_FIXED: i32 = 0x0001;
/// `BUILTIN_LINE`
pub const BUILTIN_LINE: i32 = 1;
/// `BUILTIN_FILE`
pub const BUILTIN_FILE: i32 = 2;
/// `BUILTIN_DATE`
pub const BUILTIN_DATE: i32 = 3;
/// `BUILTIN_TIME`
pub const BUILTIN_TIME: i32 = 4;
/// `BUILTIN_STDC`
pub const BUILTIN_STDC: i32 = 5;

/// Script flags accepted by the C script layer (kept for API parity).
pub const SCFL_NOERRORS: i32 = 0x0001;
/// `SCFL_NOWARNINGS`
pub const SCFL_NOWARNINGS: i32 = 0x0002;
/// `SCFL_NOSTRINGWHITESPACES`
pub const SCFL_NOSTRINGWHITESPACES: i32 = 0x0004;
/// `SCFL_NOSTRINGESCAPECHARS`
pub const SCFL_NOSTRINGESCAPECHARS: i32 = 0x0008;
/// `SCFL_PRIMITIVE`
pub const SCFL_PRIMITIVE: i32 = 0x0010;
/// `SCFL_NOBINARYNUMBERS`
pub const SCFL_NOBINARYNUMBERS: i32 = 0x0020;
/// `SCFL_NONUMBERVALUES`
pub const SCFL_NONUMBERVALUES: i32 = 0x0040;

const MAX_DEFINE_PARMS: usize = 128;
const MAX_MACRO_EXPANSIONS: usize = 1024;

/// Token type mirroring the `TT_*` codes from `l_script.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenType {
    /// Quoted string (`TT_STRING`).
    String,
    /// Character/literal quote (`TT_LITERAL`).
    Literal,
    /// Numeric literal (`TT_NUMBER`).
    Number,
    /// Identifier or keyword (`TT_NAME`).
    Name,
    /// Punctuation/operator token (`TT_PUNCTUATION`).
    Punctuation,
}

impl TokenType {
    /// C `TT_*` code for this token type.
    #[must_use]
    pub const fn code(self) -> i32 {
        match self {
            Self::String => TT_STRING,
            Self::Literal => TT_LITERAL,
            Self::Number => TT_NUMBER,
            Self::Name => TT_NAME,
            Self::Punctuation => TT_PUNCTUATION,
        }
    }

    /// Convert a C `TT_*` code into a [`TokenType`].
    #[must_use]
    pub const fn from_code(code: i32) -> Option<Self> {
        match code {
            TT_STRING => Some(Self::String),
            TT_LITERAL => Some(Self::Literal),
            TT_NUMBER => Some(Self::Number),
            TT_NAME => Some(Self::Name),
            TT_PUNCTUATION => Some(Self::Punctuation),
            _ => None,
        }
    }
}

/// One entry of a punctuation table (`punctuation_t` in `l_script.h`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Punctuation {
    /// Text of the punctuation token.
    pub p: String,
    /// Punctuation id (`P_*` constant).
    pub n: i32,
}

impl Punctuation {
    /// Create a punctuation entry.
    #[must_use]
    pub fn new(p: impl Into<String>, n: i32) -> Self {
        Self { p: p.into(), n }
    }

    /// Text of the punctuation token.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.p
    }

    /// Punctuation id.
    #[must_use]
    pub const fn id(&self) -> i32 {
        self.n
    }
}

/// The default C/C++ punctuation table from `l_script.c`.
#[must_use]
pub fn default_punctuations() -> Vec<Punctuation> {
    vec![
        Punctuation::new(">>=", P_RSHIFT_ASSIGN),
        Punctuation::new("<<=", P_LSHIFT_ASSIGN),
        Punctuation::new("...", P_PARMS),
        Punctuation::new("##", P_PRECOMPMERGE),
        Punctuation::new("&&", P_LOGIC_AND),
        Punctuation::new("||", P_LOGIC_OR),
        Punctuation::new(">=", P_LOGIC_GEQ),
        Punctuation::new("<=", P_LOGIC_LEQ),
        Punctuation::new("==", P_LOGIC_EQ),
        Punctuation::new("!=", P_LOGIC_UNEQ),
        Punctuation::new("*=", P_MUL_ASSIGN),
        Punctuation::new("/=", P_DIV_ASSIGN),
        Punctuation::new("%=", P_MOD_ASSIGN),
        Punctuation::new("+=", P_ADD_ASSIGN),
        Punctuation::new("-=", P_SUB_ASSIGN),
        Punctuation::new("++", P_INC),
        Punctuation::new("--", P_DEC),
        Punctuation::new("&=", P_BIN_AND_ASSIGN),
        Punctuation::new("|=", P_BIN_OR_ASSIGN),
        Punctuation::new("^=", P_BIN_XOR_ASSIGN),
        Punctuation::new(">>", P_RSHIFT),
        Punctuation::new("<<", P_LSHIFT),
        Punctuation::new("->", P_POINTERREF),
        Punctuation::new("::", P_CPP1),
        Punctuation::new(".*", P_CPP2),
        Punctuation::new("*", P_MUL),
        Punctuation::new("/", P_DIV),
        Punctuation::new("%", P_MOD),
        Punctuation::new("+", P_ADD),
        Punctuation::new("-", P_SUB),
        Punctuation::new("=", P_ASSIGN),
        Punctuation::new("&", P_BIN_AND),
        Punctuation::new("|", P_BIN_OR),
        Punctuation::new("^", P_BIN_XOR),
        Punctuation::new("~", P_BIN_NOT),
        Punctuation::new("!", P_LOGIC_NOT),
        Punctuation::new(">", P_LOGIC_GREATER),
        Punctuation::new("<", P_LOGIC_LESS),
        Punctuation::new(".", P_REF),
        Punctuation::new(",", P_COMMA),
        Punctuation::new(";", P_SEMICOLON),
        Punctuation::new(":", P_COLON),
        Punctuation::new("?", P_QUESTIONMARK),
        Punctuation::new("(", P_PARENTHESESOPEN),
        Punctuation::new(")", P_PARENTHESESCLOSE),
        Punctuation::new("{", P_BRACEOPEN),
        Punctuation::new("}", P_BRACECLOSE),
        Punctuation::new("[", P_SQBRACKETOPEN),
        Punctuation::new("]", P_SQBRACKETCLOSE),
        Punctuation::new("\\", P_BACKSLASH),
        Punctuation::new("#", P_PRECOMP),
        Punctuation::new("$", P_DOLLAR),
    ]
}

/// Punctuation lookup table sorted longest-first per first byte, like
/// `PS_CreatePunctuationTable`.
#[derive(Clone, Debug)]
struct PunctuationTable {
    buckets: Vec<Vec<Punctuation>>,
}

impl PunctuationTable {
    fn new(punctuations: &[Punctuation]) -> Self {
        let mut buckets: Vec<Vec<Punctuation>> = vec![Vec::new(); 256];
        for punctuation in punctuations {
            if let Some(&first) = punctuation.p.as_bytes().first() {
                buckets[usize::from(first)].push(punctuation.clone());
            }
        }
        for bucket in &mut buckets {
            bucket.sort_by_key(|punctuation| std::cmp::Reverse(punctuation.p.len()));
        }
        Self { buckets }
    }

    fn find(&self, bytes: &[u8], pos: usize) -> Option<&Punctuation> {
        let first = *bytes.get(pos)?;
        self.buckets
            .get(usize::from(first))?
            .iter()
            .find(|punctuation| bytes[pos..].starts_with(punctuation.p.as_bytes()))
    }
}

/// A preprocessor token (`token_t` in `l_script.h`).
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    /// Token text. Strings include their surrounding quotes.
    pub string: String,
    /// Token category.
    pub kind: TokenType,
    /// Type-specific subtype (string/name length, number flags, or `P_*`).
    pub subtype: i32,
    /// Parsed integer value for numbers.
    pub int_value: u64,
    /// Parsed floating point value for numbers.
    pub float_value: f32,
    /// Whether whitespace/comments appeared before this token.
    pub whitespace_before: bool,
    /// Source line the token starts on.
    pub line: u32,
    /// Number of newlines crossed before this token.
    pub lines_crossed: u32,
}

impl Token {
    fn new(kind: TokenType, line: u32, lines_crossed: u32) -> Self {
        Self {
            string: String::new(),
            kind,
            subtype: 0,
            int_value: 0,
            float_value: 0.0,
            whitespace_before: false,
            line,
            lines_crossed,
        }
    }

    /// Token text (same as [`Token::string`]).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.string
    }

    /// Remove leading and trailing double quotes from the token text, like
    /// `StripDoubleQuotes`.
    #[must_use]
    pub fn strip_double_quotes(&self) -> String {
        strip_quotes(&self.string, '"')
    }

    /// Whether the token is punctuation with the given id.
    #[must_use]
    pub fn is_punctuation(&self, id: i32) -> bool {
        self.kind == TokenType::Punctuation && self.subtype == id
    }

    /// Whether the token's text matches `text` exactly.
    #[must_use]
    pub fn is_text(&self, text: &str) -> bool {
        self.string == text
    }
}

/// Remove one leading and one trailing `quote` byte/char from `text`.
fn strip_quotes(text: &str, quote: char) -> String {
    let mut result = text;
    if let Some(stripped) = result.strip_prefix(quote) {
        result = stripped;
    }
    if let Some(stripped) = result.strip_suffix(quote) {
        result = stripped;
    }
    result.to_string()
}

/// Bulitin macro identifiers from `l_precomp.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinFunction {
    /// `__LINE__`
    Line,
    /// `__FILE__`
    File,
    /// `__DATE__`
    Date,
    /// `__TIME__`
    Time,
    /// `__STDC__` (not installed by the C builtin table, kept for parity).
    Stdc,
}

impl BuiltinFunction {
    /// Numeric `BUILTIN_*` code.
    #[must_use]
    pub const fn code(self) -> i32 {
        match self {
            Self::Line => BUILTIN_LINE,
            Self::File => BUILTIN_FILE,
            Self::Date => BUILTIN_DATE,
            Self::Time => BUILTIN_TIME,
            Self::Stdc => BUILTIN_STDC,
        }
    }
}

/// A macro definition (`define_t` in `l_precomp.h`).
#[derive(Clone, Debug, PartialEq)]
pub struct Define {
    /// Macro name (case-sensitive).
    pub name: String,
    /// Flags such as [`DEFINE_FIXED`].
    pub flags: i32,
    /// Builtin macro implementation, if any.
    pub builtin: Option<BuiltinFunction>,
    /// Parameter names for function-like macros.
    pub params: Vec<String>,
    /// Replacement tokens.
    pub tokens: Vec<Token>,
}

impl Define {
    /// Whether this is a fixed/builtin define.
    #[must_use]
    pub const fn is_fixed(&self) -> bool {
        self.flags & DEFINE_FIXED != 0
    }

    /// Whether this macro takes parameters.
    #[must_use]
    pub fn is_function_like(&self) -> bool {
        !self.params.is_empty()
    }
}

/// `BuiltinFunction` from the `QUAKEC` section of `l_precomp.c`: `#` is only
/// treated as a directive when the next token is not a number.
#[must_use]
pub fn builtin_function(next: Option<&Token>) -> bool {
    matches!(next, Some(token) if token.kind == TokenType::Number)
}

/// `QuakeCMacro` from the `QUAKEC` section of `l_precomp.c`: the next token is
/// not one of the dollar directives.
#[must_use]
pub fn quake_c_macro(next: Option<&Token>) -> bool {
    match next {
        Some(token) if token.kind == TokenType::Name => {
            !matches!(token.string.as_str(), "evalint" | "evalfloat")
        }
        _ => true,
    }
}

/// Severity level for [`Diagnostic`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticLevel {
    /// Fatal for the current operation (also returned as [`PrecompError`]).
    Error,
    /// Non-fatal preprocessor warning.
    Warning,
}

/// A diagnostic emitted by the precompiler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Error or warning.
    pub level: DiagnosticLevel,
    /// File name where the diagnostic occurred.
    pub filename: String,
    /// Line number where the diagnostic occurred.
    pub line: u32,
    /// Diagnostic text.
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level = match self.level {
            DiagnosticLevel::Error => "error",
            DiagnosticLevel::Warning => "warning",
        };
        write!(
            f,
            "{level}: file {}, line {}: {}",
            self.filename, self.line, self.message
        )
    }
}

/// Error returned by precompiler operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrecompError {
    /// File name associated with the error.
    pub filename: String,
    /// Line number associated with the error.
    pub line: u32,
    /// Human-readable error message.
    pub message: String,
}

impl PrecompError {
    fn new(filename: impl Into<String>, line: u32, message: impl Into<String>) -> Self {
        Self {
            filename: filename.into(),
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for PrecompError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.filename.is_empty() {
            write!(f, "line {}: {}", self.line, self.message)
        } else {
            write!(
                f,
                "file {}, line {}: {}",
                self.filename, self.line, self.message
            )
        }
    }
}

impl std::error::Error for PrecompError {}

/// Handle identifying a loaded source owned by a [`Precompiler`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceHandle(usize);

impl SourceHandle {
    /// Numeric slot index (slot 0 is reserved as an invalid handle).
    #[must_use]
    pub const fn index(self) -> usize {
        self.0
    }
}

fn push_diagnostic(
    diagnostics: &mut Vec<Diagnostic>,
    level: DiagnosticLevel,
    filename: &str,
    line: u32,
    message: impl Into<String>,
) {
    diagnostics.push(Diagnostic {
        level,
        filename: filename.to_string(),
        line,
        message: message.into(),
    });
}

fn tokenizer_error(
    diagnostics: &mut Vec<Diagnostic>,
    filename: &str,
    line: u32,
    message: impl Into<String>,
) -> PrecompError {
    let message = message.into();
    push_diagnostic(
        diagnostics,
        DiagnosticLevel::Error,
        filename,
        line,
        message.clone(),
    );
    PrecompError::new(filename, line, message)
}

#[derive(Debug)]
struct Script {
    id: u64,
    filename: String,
    bytes: Vec<u8>,
    pos: usize,
    line: u32,
    last_line: u32,
}

impl Script {
    fn end_of_script(&self) -> bool {
        self.pos >= self.bytes.len()
    }
}

fn read_whitespace(
    script: &mut Script,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<bool, PrecompError> {
    loop {
        while let Some(&byte) = script.bytes.get(script.pos) {
            if byte > b' ' {
                break;
            }
            if byte == b'\n' {
                script.line = script.line.saturating_add(1);
            }
            script.pos += 1;
        }
        if script.end_of_script() {
            return Ok(false);
        }
        if script.bytes.get(script.pos) == Some(&b'/') {
            match script.bytes.get(script.pos + 1).copied() {
                Some(b'/') => {
                    script.pos += 2;
                    while let Some(&byte) = script.bytes.get(script.pos) {
                        if byte == b'\n' {
                            break;
                        }
                        script.pos += 1;
                    }
                    if let Some(&b'\n') = script.bytes.get(script.pos) {
                        script.line = script.line.saturating_add(1);
                        script.pos += 1;
                    }
                    continue;
                }
                Some(b'*') => {
                    let start_line = script.line;
                    script.pos += 2;
                    loop {
                        let Some(&byte) = script.bytes.get(script.pos) else {
                            return Err(tokenizer_error(
                                diagnostics,
                                &script.filename,
                                start_line,
                                "unterminated comment",
                            ));
                        };
                        if byte == b'\n' {
                            script.line = script.line.saturating_add(1);
                        }
                        if byte == b'*' && script.bytes.get(script.pos + 1) == Some(&b'/') {
                            script.pos += 2;
                            break;
                        }
                        script.pos += 1;
                    }
                    continue;
                }
                _ => {}
            }
        }
        return Ok(true);
    }
}

fn hex_digit(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some(u32::from(byte - b'0')),
        b'a'..=b'f' => Some(u32::from(byte - b'a') + 10),
        b'A'..=b'F' => Some(u32::from(byte - b'A') + 10),
        _ => None,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "mirrors PS_ReadEscapeCharacter escape table"
)]
fn read_escape_character(
    script: &mut Script,
    diagnostics: &mut Vec<Diagnostic>,
    out: &mut Vec<u8>,
) -> Result<(), PrecompError> {
    // Skip the leading backslash.
    script.pos += 1;
    let Some(&escaped) = script.bytes.get(script.pos) else {
        return Err(tokenizer_error(
            diagnostics,
            &script.filename,
            script.line,
            "unknown escape char",
        ));
    };
    let byte = match escaped {
        b'\\' => {
            script.pos += 1;
            b'\\'
        }
        b'n' => {
            script.pos += 1;
            b'\n'
        }
        b'r' => {
            script.pos += 1;
            b'\r'
        }
        b't' => {
            script.pos += 1;
            b'\t'
        }
        b'v' => {
            script.pos += 1;
            0x0b
        }
        b'b' => {
            script.pos += 1;
            0x08
        }
        b'f' => {
            script.pos += 1;
            0x0c
        }
        b'a' => {
            script.pos += 1;
            0x07
        }
        b'\'' => {
            script.pos += 1;
            b'\''
        }
        b'"' => {
            script.pos += 1;
            b'"'
        }
        b'?' => {
            script.pos += 1;
            b'?'
        }
        b'x' => {
            script.pos += 1;
            let mut value: u32 = 0;
            while let Some(digit) = script.bytes.get(script.pos).and_then(|&b| hex_digit(b)) {
                value = (value << 4) + digit;
                script.pos += 1;
            }
            if value > 0xFF {
                push_diagnostic(
                    diagnostics,
                    DiagnosticLevel::Warning,
                    &script.filename,
                    script.line,
                    "too large value in escape character",
                );
                value = 0xFF;
            }
            u8::try_from(value).unwrap_or(u8::MAX)
        }
        b'0'..=b'9' => {
            let mut value: u32 = 0;
            while let Some(&digit) = script.bytes.get(script.pos) {
                if !digit.is_ascii_digit() {
                    break;
                }
                value = value
                    .saturating_mul(10)
                    .saturating_add(u32::from(digit - b'0'));
                script.pos += 1;
            }
            if value > 0xFF {
                push_diagnostic(
                    diagnostics,
                    DiagnosticLevel::Warning,
                    &script.filename,
                    script.line,
                    "too large value in escape character",
                );
                value = 0xFF;
            }
            u8::try_from(value).unwrap_or(u8::MAX)
        }
        _ => {
            return Err(tokenizer_error(
                diagnostics,
                &script.filename,
                script.line,
                "unknown escape char",
            ));
        }
    };
    out.push(byte);
    Ok(())
}

fn read_string(
    script: &mut Script,
    token: &mut Token,
    quote: u8,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), PrecompError> {
    token.kind = if quote == b'"' {
        TokenType::String
    } else {
        TokenType::Literal
    };
    let mut out: Vec<u8> = Vec::new();
    out.push(quote);
    script.pos += 1;

    loop {
        if out.len() >= MAX_TOKEN - 2 {
            return Err(tokenizer_error(
                diagnostics,
                &script.filename,
                script.line,
                format!("string longer than MAX_TOKEN = {MAX_TOKEN}"),
            ));
        }
        let Some(&byte) = script.bytes.get(script.pos) else {
            return Err(tokenizer_error(
                diagnostics,
                &script.filename,
                script.line,
                "missing trailing quote",
            ));
        };
        if byte == b'\\' {
            read_escape_character(script, diagnostics, &mut out)?;
        } else if byte == quote {
            script.pos += 1;
            let saved_pos = script.pos;
            let saved_line = script.line;
            let has_more = read_whitespace(script, diagnostics)?;
            if has_more && script.bytes.get(script.pos) == Some(&quote) {
                script.pos += 1;
            } else {
                script.pos = saved_pos;
                script.line = saved_line;
                break;
            }
        } else if byte == b'\n' {
            return Err(tokenizer_error(
                diagnostics,
                &script.filename,
                script.line,
                "newline inside string",
            ));
        } else {
            out.push(byte);
            script.pos += 1;
        }
    }
    out.push(quote);
    token.string = String::from_utf8_lossy(&out).into_owned();
    token.subtype = i32::try_from(out.len()).unwrap_or(i32::MAX);
    Ok(())
}

fn read_name(
    script: &mut Script,
    token: &mut Token,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), PrecompError> {
    token.kind = TokenType::Name;
    let mut out = Vec::new();
    while let Some(&byte) = script.bytes.get(script.pos) {
        let valid = byte.is_ascii_alphanumeric() || byte == b'_';
        if !valid {
            break;
        }
        if out.len() + 1 >= MAX_TOKEN {
            return Err(tokenizer_error(
                diagnostics,
                &script.filename,
                script.line,
                format!("name longer than MAX_TOKEN = {MAX_TOKEN}"),
            ));
        }
        out.push(byte);
        script.pos += 1;
    }
    token.string = String::from_utf8_lossy(&out).into_owned();
    token.subtype = i32::try_from(out.len()).unwrap_or(i32::MAX);
    Ok(())
}

fn u64_to_f32(value: u64) -> f32 {
    value.to_string().parse::<f32>().unwrap_or(0.0)
}

fn number_value(text: &str, subtype: i32) -> (u64, f32) {
    if subtype & TT_FLOAT != 0 {
        let mut float_value: f32 = 0.0;
        let mut divisor: f32 = 0.0;
        for byte in text.bytes() {
            if byte == b'.' {
                if divisor != 0.0 {
                    break;
                }
                divisor = 10.0;
                continue;
            }
            if !byte.is_ascii_digit() {
                continue;
            }
            let digit = f32::from(byte - b'0');
            if divisor == 0.0 {
                float_value = float_value * 10.0 + digit;
            } else {
                float_value += digit / divisor;
                divisor *= 10.0;
            }
        }
        let int_part = text.split('.').next().unwrap_or("0");
        let int_value = int_part.parse::<u64>().unwrap_or(0);
        return (int_value, float_value);
    }
    let mut int_value: u64 = 0;
    if subtype & TT_HEX != 0 {
        for byte in text.bytes().skip(2) {
            let Some(digit) = hex_digit(byte) else {
                break;
            };
            int_value = int_value.wrapping_mul(16).wrapping_add(u64::from(digit));
        }
    } else if subtype & TT_OCTAL != 0 {
        for byte in text.bytes().skip(1) {
            if !byte.is_ascii_digit() {
                break;
            }
            int_value = int_value
                .wrapping_mul(8)
                .wrapping_add(u64::from(byte - b'0'));
        }
    } else if subtype & TT_BINARY != 0 {
        for byte in text.bytes().skip(2) {
            match byte {
                b'0' | b'1' => {
                    int_value = int_value
                        .wrapping_mul(2)
                        .wrapping_add(u64::from(byte - b'0'));
                }
                _ => break,
            }
        }
    } else {
        for byte in text.bytes() {
            if !byte.is_ascii_digit() {
                break;
            }
            int_value = int_value
                .wrapping_mul(10)
                .wrapping_add(u64::from(byte - b'0'));
        }
    }
    (int_value, u64_to_f32(int_value))
}

fn read_number(
    script: &mut Script,
    token: &mut Token,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), PrecompError> {
    token.kind = TokenType::Number;
    let mut out: Vec<u8> = Vec::new();
    let mut subtype: i32 = 0;

    if script.bytes.get(script.pos) == Some(&b'0')
        && matches!(script.bytes.get(script.pos + 1), Some(b'x' | b'X'))
    {
        out.push(b'0');
        out.push(script.bytes[script.pos + 1]);
        script.pos += 2;
        while let Some(&byte) = script.bytes.get(script.pos) {
            if hex_digit(byte).is_none() {
                break;
            }
            if out.len() >= MAX_TOKEN - 1 {
                return Err(tokenizer_error(
                    diagnostics,
                    &script.filename,
                    script.line,
                    format!("hexadecimal number longer than MAX_TOKEN = {MAX_TOKEN}"),
                ));
            }
            out.push(byte);
            script.pos += 1;
        }
        subtype |= TT_HEX;
    } else if script.bytes.get(script.pos) == Some(&b'0')
        && matches!(script.bytes.get(script.pos + 1), Some(b'b' | b'B'))
    {
        out.push(b'0');
        out.push(script.bytes[script.pos + 1]);
        script.pos += 2;
        while let Some(&byte) = script.bytes.get(script.pos) {
            if byte != b'0' && byte != b'1' {
                break;
            }
            if out.len() >= MAX_TOKEN - 1 {
                return Err(tokenizer_error(
                    diagnostics,
                    &script.filename,
                    script.line,
                    format!("binary number longer than MAX_TOKEN = {MAX_TOKEN}"),
                ));
            }
            out.push(byte);
            script.pos += 1;
        }
        subtype |= TT_BINARY;
    } else {
        let mut octal = script.bytes.get(script.pos) == Some(&b'0');
        let mut dot = false;
        while let Some(&byte) = script.bytes.get(script.pos) {
            if byte == b'.' {
                dot = true;
            } else if byte == b'8' || byte == b'9' {
                octal = false;
            } else if !byte.is_ascii_digit() {
                break;
            }
            if out.len() >= MAX_TOKEN - 1 {
                return Err(tokenizer_error(
                    diagnostics,
                    &script.filename,
                    script.line,
                    format!("number longer than MAX_TOKEN = {MAX_TOKEN}"),
                ));
            }
            out.push(byte);
            script.pos += 1;
        }
        if octal {
            subtype |= TT_OCTAL;
        } else {
            subtype |= TT_DECIMAL;
        }
        if dot {
            subtype |= TT_FLOAT;
        }
    }
    for _ in 0..2 {
        if let Some(&byte) = script.bytes.get(script.pos) {
            if (byte == b'l' || byte == b'L') && subtype & TT_LONG == 0 {
                script.pos += 1;
                subtype |= TT_LONG;
            } else if (byte == b'u' || byte == b'U') && subtype & (TT_UNSIGNED | TT_FLOAT) == 0 {
                script.pos += 1;
                subtype |= TT_UNSIGNED;
            }
        }
    }
    if subtype & TT_FLOAT == 0 {
        subtype |= TT_INTEGER;
    }
    let text = String::from_utf8_lossy(&out).into_owned();
    let (int_value, float_value) = number_value(&text, subtype);
    token.string = text;
    token.subtype = subtype;
    token.int_value = int_value;
    token.float_value = float_value;
    Ok(())
}

fn read_script_token(
    script: &mut Script,
    punctuations: &PunctuationTable,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<Token>, PrecompError> {
    script.last_line = script.line;
    let whitespace_start = script.pos;
    if !read_whitespace(script, diagnostics)? {
        return Ok(None);
    }
    let whitespace_end = script.pos;
    let line = script.line;
    let lines_crossed = line.saturating_sub(script.last_line);
    let whitespace_before = whitespace_end > whitespace_start;
    let Some(&first) = script.bytes.get(script.pos) else {
        return Ok(None);
    };

    let mut token = if first == b'"' {
        let mut token = Token::new(TokenType::String, line, lines_crossed);
        read_string(script, &mut token, b'"', diagnostics)?;
        token
    } else if first == b'\'' {
        let mut token = Token::new(TokenType::Literal, line, lines_crossed);
        read_string(script, &mut token, b'\'', diagnostics)?;
        token
    } else if first.is_ascii_digit()
        || (first == b'.'
            && script
                .bytes
                .get(script.pos + 1)
                .is_some_and(u8::is_ascii_digit))
    {
        let mut token = Token::new(TokenType::Number, line, lines_crossed);
        read_number(script, &mut token, diagnostics)?;
        token
    } else if first.is_ascii_alphabetic() || first == b'_' {
        let mut token = Token::new(TokenType::Name, line, lines_crossed);
        read_name(script, &mut token, diagnostics)?;
        token
    } else if let Some(punctuation) = punctuations.find(&script.bytes, script.pos) {
        script.pos += punctuation.p.len();
        let mut token = Token::new(TokenType::Punctuation, line, lines_crossed);
        token.string.clone_from(&punctuation.p);
        token.subtype = punctuation.n;
        token
    } else {
        return Err(tokenizer_error(
            diagnostics,
            &script.filename,
            script.line,
            "can't read token",
        ));
    };
    token.whitespace_before = whitespace_before;
    Ok(Some(token))
}

fn convert_path(path: &str) -> String {
    let mut out = String::new();
    let mut last_was_sep = false;
    for ch in path.chars() {
        if ch == '/' || ch == '\\' {
            if !last_was_sep {
                out.push('/');
            }
            last_was_sep = true;
        } else {
            out.push(ch);
            last_was_sep = false;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IndentKind {
    If,
    Else,
    Elif,
    IfDef,
    IfNdef,
}

#[derive(Debug)]
struct Indent {
    kind: IndentKind,
    skip: bool,
    script_id: u64,
    parent_skipping: bool,
    branch_taken: bool,
}

/// A loaded preprocessor source: a stack of scripts (includes), macro-expanded
/// token pushback, defines, and conditional-indent state.
#[derive(Debug)]
pub struct Source {
    filename: String,
    scripts: Vec<Script>,
    tokens: Vec<Token>,
    defines: HashMap<String, Define>,
    indents: Vec<Indent>,
    skip: i32,
    last_token: Option<Token>,
}

impl Source {
    /// Initial source file name.
    #[must_use]
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// Current script file name (top of include stack).
    #[must_use]
    pub fn current_filename(&self) -> &str {
        self.scripts
            .last()
            .map_or(self.filename.as_str(), |script| script.filename.as_str())
    }

    /// Current line in the top script.
    #[must_use]
    pub fn current_line(&self) -> u32 {
        self.scripts.last().map_or(0, |script| script.line)
    }

    /// Whether `name` is currently defined in this source.
    #[must_use]
    pub fn is_defined(&self, name: &str) -> bool {
        self.defines.contains_key(name)
    }

    /// Names of currently defined macros.
    #[must_use]
    pub fn define_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.defines.keys().cloned().collect();
        names.sort();
        names
    }

    fn current_location(&self) -> (String, u32) {
        self.scripts.last().map_or_else(
            || (self.filename.clone(), 0),
            |script| (script.filename.clone(), script.line),
        )
    }
}

/// Result of expression evaluation (both integer and float interpretations).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvalValue {
    /// Signed integer result.
    pub int_value: i64,
    /// Floating point result.
    pub float_value: f32,
}

impl EvalValue {
    fn from_number(token: &Token) -> Self {
        Self {
            int_value: i64::from_ne_bytes(token.int_value.to_ne_bytes()),
            float_value: token.float_value,
        }
    }

    const TRUE: Self = Self {
        int_value: 1,
        float_value: 1.0,
    };
    const FALSE: Self = Self {
        int_value: 0,
        float_value: 0.0,
    };
}

/// Expression evaluation mode (`integer` flag in `PC_EvaluateTokens`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvalMode {
    /// Integer arithmetic and operators.
    Integer,
    /// Floating point arithmetic (bitwise operators and `%` rejected).
    Float,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnaryOp {
    Not,
    BitNot,
    Neg,
    Plus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BinaryOp {
    Mul,
    Div,
    Mod,
    Add,
    Sub,
    Shl,
    Shr,
    Less,
    LessEq,
    Greater,
    GreaterEq,
    Eq,
    NotEq,
    BitAnd,
    BitXor,
    BitOr,
    LogicAnd,
    LogicOr,
}

#[derive(Debug)]
enum Expr {
    Value(EvalValue),
    Unary(UnaryOp, Box<Self>),
    Binary(BinaryOp, Box<Self>, Box<Self>),
    Ternary(Box<Self>, Box<Self>, Box<Self>),
}

fn float_is_zero(value: f32) -> bool {
    value.to_bits().trailing_zeros() >= 31
}

fn float_equal(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits() || (float_is_zero(a) && float_is_zero(b))
}

struct EvalParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    defines: &'a HashMap<String, Define>,
    mode: EvalMode,
}

impl<'a> EvalParser<'a> {
    fn new(tokens: &'a [Token], defines: &'a HashMap<String, Define>, mode: EvalMode) -> Self {
        Self {
            tokens,
            pos: 0,
            defines,
            mode,
        }
    }

    fn parse(mut self) -> Result<EvalValue, String> {
        let expr = self.parse_ternary()?;
        if let Some(token) = self.tokens.get(self.pos) {
            if token.is_punctuation(P_PARENTHESESCLOSE) {
                return Err("too many ) in #if/#elsif".to_string());
            }
            if token.is_punctuation(P_COLON) {
                return Err(": without ? in #if/#elif".to_string());
            }
            return Err(format!("trailing operator {} in #if/#elif", token.string));
        }
        self.eval(&expr)
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn peek_punctuation(&self) -> Option<i32> {
        self.peek()
            .filter(|token| token.kind == TokenType::Punctuation)
            .map(|token| token.subtype)
    }

    fn parse_ternary(&mut self) -> Result<Expr, String> {
        let condition = self.parse_binary(0)?;
        if self.peek_punctuation() == Some(P_QUESTIONMARK) {
            self.pos += 1;
            let then_expr = self.parse_ternary()?;
            if self.peek_punctuation() != Some(P_COLON) {
                return Err("? without : in #if/#elif".to_string());
            }
            self.pos += 1;
            let else_expr = self.parse_ternary()?;
            return Ok(Expr::Ternary(
                Box::new(condition),
                Box::new(then_expr),
                Box::new(else_expr),
            ));
        }
        Ok(condition)
    }

    fn parse_binary(&mut self, level: usize) -> Result<Expr, String> {
        const LEVELS: [&[i32]; 10] = [
            &[P_LOGIC_OR],
            &[P_LOGIC_AND],
            &[P_BIN_OR],
            &[P_BIN_XOR],
            &[P_BIN_AND],
            &[P_LOGIC_EQ, P_LOGIC_UNEQ],
            &[P_LOGIC_LESS, P_LOGIC_LEQ, P_LOGIC_GREATER, P_LOGIC_GEQ],
            &[P_RSHIFT, P_LSHIFT],
            &[P_ADD, P_SUB],
            &[P_MUL, P_DIV, P_MOD],
        ];
        if level >= LEVELS.len() {
            return self.parse_unary();
        }
        let mut left = self.parse_binary(level + 1)?;
        while let Some(op) = self.peek_punctuation() {
            if !LEVELS[level].contains(&op) {
                break;
            }
            self.pos += 1;
            let right = self.parse_binary(level + 1)?;
            let binary = match op {
                P_MUL => BinaryOp::Mul,
                P_DIV => BinaryOp::Div,
                P_MOD => BinaryOp::Mod,
                P_ADD => BinaryOp::Add,
                P_SUB => BinaryOp::Sub,
                P_RSHIFT => BinaryOp::Shr,
                P_LSHIFT => BinaryOp::Shl,
                P_LOGIC_LESS => BinaryOp::Less,
                P_LOGIC_LEQ => BinaryOp::LessEq,
                P_LOGIC_GREATER => BinaryOp::Greater,
                P_LOGIC_GEQ => BinaryOp::GreaterEq,
                P_LOGIC_EQ => BinaryOp::Eq,
                P_LOGIC_UNEQ => BinaryOp::NotEq,
                P_BIN_AND => BinaryOp::BitAnd,
                P_BIN_XOR => BinaryOp::BitXor,
                P_BIN_OR => BinaryOp::BitOr,
                P_LOGIC_AND => BinaryOp::LogicAnd,
                P_LOGIC_OR => BinaryOp::LogicOr,
                _ => return Err("invalid operator".to_string()),
            };
            left = Expr::Binary(binary, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        let Some(token) = self.peek() else {
            return Err("syntax error in #if/#elif".to_string());
        };
        if token.kind == TokenType::Punctuation {
            let op = match token.subtype {
                P_LOGIC_NOT => Some(UnaryOp::Not),
                P_BIN_NOT => Some(UnaryOp::BitNot),
                P_SUB => Some(UnaryOp::Neg),
                P_ADD => Some(UnaryOp::Plus),
                P_INC | P_DEC => {
                    return Err("++ or -- used in #if/#elif".to_string());
                }
                _ => None,
            };
            if let Some(op) = op {
                self.pos += 1;
                let operand = self.parse_unary()?;
                return Ok(Expr::Unary(op, Box::new(operand)));
            }
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        let Some(token) = self.peek() else {
            return Err("syntax error in #if/#elif".to_string());
        };
        match token.kind {
            TokenType::Number => {
                self.pos += 1;
                Ok(Expr::Value(EvalValue::from_number(token)))
            }
            TokenType::Name => {
                if token.string == "defined" {
                    self.pos += 1;
                    let parenthesized = self.peek_punctuation() == Some(P_PARENTHESESOPEN);
                    if parenthesized {
                        self.pos += 1;
                    }
                    let Some(name_token) = self.peek() else {
                        return Err("defined without name in #if/#elif".to_string());
                    };
                    if name_token.kind != TokenType::Name {
                        return Err("defined without name in #if/#elif".to_string());
                    }
                    let defined = self.defines.contains_key(&name_token.string);
                    self.pos += 1;
                    if parenthesized {
                        if self.peek_punctuation() != Some(P_PARENTHESESCLOSE) {
                            return Err("defined without ) in #if/#elif".to_string());
                        }
                        self.pos += 1;
                    }
                    Ok(Expr::Value(if defined {
                        EvalValue::TRUE
                    } else {
                        EvalValue::FALSE
                    }))
                } else {
                    Err(format!("undefined name {} in #if/#elif", token.string))
                }
            }
            TokenType::Punctuation if token.subtype == P_PARENTHESESOPEN => {
                self.pos += 1;
                let expr = self.parse_ternary()?;
                if self.peek_punctuation() != Some(P_PARENTHESESCLOSE) {
                    return Err("too many ( in #if/#elif".to_string());
                }
                self.pos += 1;
                Ok(expr)
            }
            _ => Err(format!("invalid operator {} in #if/#elif", token.string)),
        }
    }

    fn truthy(&self, value: &EvalValue) -> bool {
        match self.mode {
            EvalMode::Integer => value.int_value != 0,
            EvalMode::Float => !float_is_zero(value.float_value),
        }
    }

    fn eval(&self, expr: &Expr) -> Result<EvalValue, String> {
        match expr {
            Expr::Value(value) => Ok(*value),
            Expr::Unary(op, operand) => {
                let value = self.eval(operand)?;
                self.eval_unary(*op, value)
            }
            Expr::Binary(BinaryOp::LogicAnd, left, right) => {
                let left_value = self.eval(left)?;
                if !self.truthy(&left_value) {
                    return Ok(EvalValue::FALSE);
                }
                let right_value = self.eval(right)?;
                Ok(if self.truthy(&right_value) {
                    EvalValue::TRUE
                } else {
                    EvalValue::FALSE
                })
            }
            Expr::Binary(BinaryOp::LogicOr, left, right) => {
                let left_value = self.eval(left)?;
                if self.truthy(&left_value) {
                    return Ok(EvalValue::TRUE);
                }
                let right_value = self.eval(right)?;
                Ok(if self.truthy(&right_value) {
                    EvalValue::TRUE
                } else {
                    EvalValue::FALSE
                })
            }
            Expr::Binary(op, left, right) => {
                let left_value = self.eval(left)?;
                let right_value = self.eval(right)?;
                self.eval_binary(*op, left_value, right_value)
            }
            Expr::Ternary(condition, then_expr, else_expr) => {
                let condition_value = self.eval(condition)?;
                if self.truthy(&condition_value) {
                    self.eval(then_expr)
                } else {
                    self.eval(else_expr)
                }
            }
        }
    }

    fn eval_unary(&self, op: UnaryOp, value: EvalValue) -> Result<EvalValue, String> {
        match op {
            UnaryOp::Not => Ok(EvalValue {
                int_value: i64::from(value.int_value == 0),
                float_value: if float_is_zero(value.float_value) {
                    1.0
                } else {
                    0.0
                },
            }),
            UnaryOp::BitNot => {
                if self.mode == EvalMode::Float {
                    return Err("illegal operator ~ on floating point operands".to_string());
                }
                Ok(EvalValue {
                    int_value: !value.int_value,
                    float_value: value.float_value,
                })
            }
            UnaryOp::Neg => Ok(EvalValue {
                int_value: value.int_value.wrapping_neg(),
                float_value: -value.float_value,
            }),
            UnaryOp::Plus => Ok(value),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "binary operator table mirrors PC_EvaluateTokens"
    )]
    fn eval_binary(
        &self,
        op: BinaryOp,
        left: EvalValue,
        right: EvalValue,
    ) -> Result<EvalValue, String> {
        if self.mode == EvalMode::Float
            && matches!(
                op,
                BinaryOp::Mod
                    | BinaryOp::Shl
                    | BinaryOp::Shr
                    | BinaryOp::BitAnd
                    | BinaryOp::BitXor
                    | BinaryOp::BitOr
            )
        {
            return Err("illegal operator on floating point operands".to_string());
        }
        let result = match op {
            BinaryOp::Mul => EvalValue {
                int_value: left.int_value.wrapping_mul(right.int_value),
                float_value: left.float_value * right.float_value,
            },
            BinaryOp::Div => {
                if self.mode == EvalMode::Integer {
                    if right.int_value == 0 {
                        return Err("divide by zero in #if/#elif".to_string());
                    }
                } else if float_is_zero(right.float_value) {
                    return Err("divide by zero in #if/#elif".to_string());
                }
                EvalValue {
                    int_value: if right.int_value == 0 {
                        0
                    } else {
                        left.int_value.wrapping_div(right.int_value)
                    },
                    float_value: if float_is_zero(right.float_value) {
                        0.0
                    } else {
                        left.float_value / right.float_value
                    },
                }
            }
            BinaryOp::Mod => {
                if right.int_value == 0 {
                    return Err("divide by zero in #if/#elif".to_string());
                }
                EvalValue {
                    int_value: left.int_value.wrapping_rem(right.int_value),
                    float_value: left.float_value,
                }
            }
            BinaryOp::Add => EvalValue {
                int_value: left.int_value.wrapping_add(right.int_value),
                float_value: left.float_value + right.float_value,
            },
            BinaryOp::Sub => EvalValue {
                int_value: left.int_value.wrapping_sub(right.int_value),
                float_value: left.float_value - right.float_value,
            },
            BinaryOp::Shl => {
                let amount = u32::try_from(right.int_value)
                    .ok()
                    .filter(|&amount| amount < 64)
                    .ok_or_else(|| "invalid shift count in #if/#elif".to_string())?;
                EvalValue {
                    int_value: left.int_value.wrapping_shl(amount),
                    float_value: left.float_value,
                }
            }
            BinaryOp::Shr => {
                let amount = u32::try_from(right.int_value)
                    .ok()
                    .filter(|&amount| amount < 64)
                    .ok_or_else(|| "invalid shift count in #if/#elif".to_string())?;
                EvalValue {
                    int_value: left.int_value.wrapping_shr(amount),
                    float_value: left.float_value,
                }
            }
            BinaryOp::Less => {
                if left.int_value < right.int_value {
                    EvalValue::TRUE
                } else {
                    EvalValue::FALSE
                }
            }
            BinaryOp::LessEq => {
                if left.int_value <= right.int_value {
                    EvalValue::TRUE
                } else {
                    EvalValue::FALSE
                }
            }
            BinaryOp::Greater => {
                if left.int_value > right.int_value {
                    EvalValue::TRUE
                } else {
                    EvalValue::FALSE
                }
            }
            BinaryOp::GreaterEq => {
                if left.int_value >= right.int_value {
                    EvalValue::TRUE
                } else {
                    EvalValue::FALSE
                }
            }
            BinaryOp::Eq => EvalValue {
                int_value: i64::from(left.int_value == right.int_value),
                float_value: f32::from(u8::from(float_equal(left.float_value, right.float_value))),
            },
            BinaryOp::NotEq => EvalValue {
                int_value: i64::from(left.int_value != right.int_value),
                float_value: f32::from(u8::from(!float_equal(left.float_value, right.float_value))),
            },
            BinaryOp::BitAnd => EvalValue {
                int_value: left.int_value & right.int_value,
                float_value: left.float_value,
            },
            BinaryOp::BitXor => EvalValue {
                int_value: left.int_value ^ right.int_value,
                float_value: left.float_value,
            },
            BinaryOp::BitOr => EvalValue {
                int_value: left.int_value | right.int_value,
                float_value: left.float_value,
            },
            BinaryOp::LogicAnd | BinaryOp::LogicOr => {
                return Err("internal logic operator error".to_string());
            }
        };
        let adjusted = match op {
            BinaryOp::Less | BinaryOp::LessEq | BinaryOp::Greater | BinaryOp::GreaterEq => {
                let float_result = match op {
                    BinaryOp::Less => left.float_value < right.float_value,
                    BinaryOp::LessEq => left.float_value <= right.float_value,
                    BinaryOp::Greater => left.float_value > right.float_value,
                    BinaryOp::GreaterEq => left.float_value >= right.float_value,
                    _ => false,
                };
                EvalValue {
                    int_value: result.int_value,
                    float_value: f32::from(u8::from(float_result)),
                }
            }
            _ => result,
        };
        Ok(adjusted)
    }
}

/// Evaluate a token slice with the given defines and mode.
fn evaluate_token_list(
    tokens: &[Token],
    defines: &HashMap<String, Define>,
    mode: EvalMode,
) -> Result<EvalValue, String> {
    EvalParser::new(tokens, defines, mode).parse()
}

type FileLoader = Box<dyn FnMut(&str) -> Option<Vec<u8>>>;

/// Owns loaded sources, global defines, include paths, and diagnostics.
pub struct Precompiler {
    sources: Vec<Option<Source>>,
    global_defines: HashMap<String, Define>,
    include_paths: Vec<PathBuf>,
    punctuations: PunctuationTable,
    loader: Option<FileLoader>,
    diagnostics: Vec<Diagnostic>,
    next_script_id: u64,
}

impl fmt::Debug for Precompiler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active_sources = self
            .sources
            .iter()
            .filter(|source| source.is_some())
            .count();
        f.debug_struct("Precompiler")
            .field("sources", &active_sources)
            .field(
                "global_defines",
                &self.global_defines.keys().collect::<Vec<_>>(),
            )
            .field("include_paths", &self.include_paths)
            .field("has_loader", &self.loader.is_some())
            .field("diagnostics", &self.diagnostics)
            .finish_non_exhaustive()
    }
}

impl Default for Precompiler {
    fn default() -> Self {
        Self::new()
    }
}

impl Precompiler {
    /// Create an empty precompiler with default C/C++ punctuations and no
    /// include paths.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sources: vec![None],
            global_defines: HashMap::new(),
            include_paths: Vec::new(),
            punctuations: PunctuationTable::new(&default_punctuations()),
            loader: None,
            diagnostics: Vec::new(),
            next_script_id: 1,
        }
    }

    /// Set a virtual-file loader consulted before the filesystem for `#include`
    /// and [`Precompiler::load_source_file`].
    ///
    /// The callback receives each candidate path and returns file bytes, or
    /// `None` to allow trying the next candidate / filesystem fallback.
    pub fn set_loader<F>(&mut self, loader: F)
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        self.loader = Some(Box::new(loader));
    }

    /// Alias for [`Precompiler::set_loader`].
    pub fn set_file_loader<F>(&mut self, loader: F)
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        self.set_loader(loader);
    }

    /// Remove any configured virtual-file loader.
    pub fn clear_loader(&mut self) {
        self.loader = None;
    }

    /// Return diagnostics emitted so far.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Clear accumulated diagnostics.
    pub fn clear_diagnostics(&mut self) {
        self.diagnostics.clear();
    }

    /// Take and clear accumulated diagnostics.
    pub fn take_diagnostics(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    /// Add a global define from text such as `"BOT_NAME 1"` or `"ADD(a,b) ((a)+(b))"`.
    ///
    /// A leading `#define` is accepted for convenience. Global defines are
    /// copied into sources created afterwards.
    ///
    /// # Errors
    ///
    /// Returns an error when the define syntax is invalid.
    pub fn add_global_define(&mut self, text: &str) -> Result<(), PrecompError> {
        let trimmed = text.trim_start();
        let body = trimmed
            .strip_prefix("#define")
            .map_or(trimmed, str::trim_start);
        let filename = "*extern".to_string();
        let script = self.make_script(filename.clone(), body.as_bytes().to_vec());
        let mut temp = Source {
            filename: filename.clone(),
            scripts: vec![script],
            tokens: Vec::new(),
            defines: HashMap::new(),
            indents: Vec::new(),
            skip: 0,
            last_token: None,
        };
        self.directive_define(&mut temp)?;
        let Some(define) = temp.defines.into_values().next() else {
            return Err(self.fail(&filename, 1, "#define without name"));
        };
        self.global_defines.insert(define.name.clone(), define);
        Ok(())
    }

    /// Remove a global define by name; returns whether it existed.
    pub fn remove_global_define(&mut self, name: &str) -> bool {
        self.global_defines.remove(name).is_some()
    }

    /// Remove every global define.
    pub fn remove_all_global_defines(&mut self) {
        self.global_defines.clear();
    }

    /// Replace the include search paths with a single path (empty clears).
    pub fn set_include_path(&mut self, path: impl Into<PathBuf>) {
        let path = path.into();
        self.include_paths.clear();
        if !path.as_os_str().is_empty() {
            self.include_paths.push(path);
        }
    }

    /// Append an include search path.
    pub fn add_include_path(&mut self, path: impl Into<PathBuf>) {
        let path = path.into();
        if !path.as_os_str().is_empty() {
            self.include_paths.push(path);
        }
    }

    /// Clear include search paths.
    pub fn clear_include_paths(&mut self) {
        self.include_paths.clear();
    }

    /// Replace the punctuation table (see [`default_punctuations`]).
    pub fn set_punctuations(&mut self, punctuations: impl AsRef<[Punctuation]>) {
        self.punctuations = PunctuationTable::new(punctuations.as_ref());
    }

    /// Restore the default C/C++ punctuation table.
    pub fn reset_punctuations(&mut self) {
        self.punctuations = PunctuationTable::new(&default_punctuations());
    }

    /// Load a source from memory, copying global defines and builtin defines.
    ///
    /// # Errors
    ///
    /// Currently infallible; returns `Result` for API symmetry with
    /// [`Precompiler::load_source_file`].
    pub fn load_source_memory(
        &mut self,
        name: impl Into<String>,
        bytes: impl AsRef<[u8]>,
    ) -> Result<SourceHandle, PrecompError> {
        let filename = name.into();
        let bytes = bytes.as_ref().to_vec();
        Ok(self.insert_source(filename, bytes))
    }

    /// Load a source from a file (or virtual loader).
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read.
    pub fn load_source_file(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<SourceHandle, PrecompError> {
        let path = path.as_ref();
        let filename = path.to_string_lossy().into_owned();
        let loaded = self.loader.as_mut().and_then(|loader| loader(&filename));
        let bytes = match loaded {
            Some(bytes) => bytes,
            None => fs::read(path)
                .map_err(|e| self.fail(&filename, 0, format!("file {filename} not found: {e}")))?,
        };
        Ok(self.insert_source(filename, bytes))
    }

    fn make_script(&mut self, filename: String, mut bytes: Vec<u8>) -> Script {
        if let Some(nul) = bytes.iter().position(|&byte| byte == 0) {
            bytes.truncate(nul);
        }
        let id = self.next_script_id;
        self.next_script_id = self.next_script_id.wrapping_add(1);
        Script {
            id,
            filename,
            bytes,
            pos: 0,
            line: 1,
            last_line: 1,
        }
    }

    fn insert_source(&mut self, filename: String, bytes: Vec<u8>) -> SourceHandle {
        let script = self.make_script(filename.clone(), bytes);
        let mut defines = self.global_defines.clone();
        add_builtin_defines(&mut defines);
        let source = Source {
            filename,
            scripts: vec![script],
            tokens: Vec::new(),
            defines,
            indents: Vec::new(),
            skip: 0,
            last_token: None,
        };
        let slot = self
            .sources
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(index, entry)| entry.is_none().then_some(index));
        if let Some(index) = slot {
            self.sources[index] = Some(source);
            SourceHandle(index)
        } else {
            let index = self.sources.len();
            self.sources.push(Some(source));
            SourceHandle(index)
        }
    }

    /// Free a source handle, releasing its scripts and define table.
    pub fn free_source(&mut self, handle: SourceHandle) -> bool {
        let Some(entry) = self.sources.get_mut(handle.0) else {
            return false;
        };
        entry.take().is_some()
    }

    /// Return the initial source filename and current line for a handle.
    #[must_use]
    pub fn source_file_and_line(&self, handle: SourceHandle) -> Option<(String, u32)> {
        let source = self.sources.get(handle.0)?.as_ref()?;
        let line = source.current_line();
        Some((source.filename.clone(), line))
    }

    /// Access a loaded source by handle.
    #[must_use]
    pub fn source(&self, handle: SourceHandle) -> Option<&Source> {
        self.sources.get(handle.0)?.as_ref()
    }

    fn fail(&mut self, filename: &str, line: u32, message: impl Into<String>) -> PrecompError {
        let message = message.into();
        push_diagnostic(
            &mut self.diagnostics,
            DiagnosticLevel::Error,
            filename,
            line,
            message.clone(),
        );
        PrecompError::new(filename, line, message)
    }

    fn warn(&mut self, filename: &str, line: u32, message: impl Into<String>) {
        push_diagnostic(
            &mut self.diagnostics,
            DiagnosticLevel::Warning,
            filename,
            line,
            message,
        );
    }

    fn fail_current(&mut self, source: &Source, message: impl Into<String>) -> PrecompError {
        let (filename, line) = source.current_location();
        self.fail(&filename, line, message)
    }

    fn warn_current(&mut self, source: &Source, message: impl Into<String>) {
        let (filename, line) = source.current_location();
        self.warn(&filename, line, message);
    }

    fn with_source<T, F>(&mut self, handle: SourceHandle, f: F) -> Result<T, PrecompError>
    where
        F: FnOnce(&mut Self, &mut Source) -> Result<T, PrecompError>,
    {
        let taken = self.sources.get_mut(handle.0).and_then(Option::take);
        let Some(mut source) = taken else {
            return Err(self.fail("", 0, format!("invalid source handle {}", handle.0)));
        };
        let result = f(self, &mut source);
        self.sources[handle.0] = Some(source);
        result
    }

    /// Read the next preprocessed token, or `None` at end of source.
    ///
    /// Directives and macro expansion are handled transparently.
    ///
    /// # Errors
    ///
    /// Returns an error on malformed input, directive/evaluation failures, or
    /// invalid source handles.
    pub fn read_token(&mut self, handle: SourceHandle) -> Result<Option<Token>, PrecompError> {
        self.with_source(handle, Self::read_token_state)
    }

    fn read_token_state(&mut self, source: &mut Source) -> Result<Option<Token>, PrecompError> {
        let mut expansions = 0_usize;
        loop {
            let Some(mut token) = self.read_source_token(source)? else {
                return Ok(None);
            };
            if token.kind == TokenType::Punctuation && token.is_text("#") {
                self.read_directive(source)?;
                continue;
            }
            if token.kind == TokenType::Punctuation && token.is_text("$") {
                if source.skip == 0 {
                    self.read_dollar_directive(source)?;
                }
                continue;
            }
            if source.skip > 0 {
                continue;
            }
            if token.kind == TokenType::String
                && let Some(next) = self.read_token_state(source)?
            {
                if next.kind == TokenType::String {
                    if token.string.ends_with('"') {
                        token.string.pop();
                    }
                    if let Some(rest) = next.string.strip_prefix('"') {
                        token.string.push_str(rest);
                    } else {
                        token.string.push_str(&next.string);
                    }
                    if token.string.len() >= MAX_TOKEN {
                        return Err(self.fail(
                            &source.current_location().0,
                            token.line,
                            format!("string longer than MAX_TOKEN {MAX_TOKEN}"),
                        ));
                    }
                    token.subtype = i32::try_from(token.string.len()).unwrap_or(i32::MAX);
                } else {
                    source.tokens.push(next);
                }
            }
            if token.kind == TokenType::Name
                && let Some(define) = source.defines.get(&token.string).cloned()
            {
                let expanded = self.expand_define(source, &token, &define)?;
                push_tokens_to_source(source, expanded);
                expansions += 1;
                if expansions > MAX_MACRO_EXPANSIONS {
                    return Err(self.fail_current(
                        source,
                        format!(
                            "macro expansion too deep (recursive define {})",
                            token.string
                        ),
                    ));
                }
                continue;
            }
            source.last_token = Some(token.clone());
            return Ok(Some(token));
        }
    }

    fn read_source_token(&mut self, source: &mut Source) -> Result<Option<Token>, PrecompError> {
        loop {
            if let Some(token) = source.tokens.pop() {
                return Ok(Some(token));
            }
            let Some(script) = source.scripts.last_mut() else {
                return Ok(None);
            };
            let token = read_script_token(script, &self.punctuations, &mut self.diagnostics)?;
            let ended_id = script.id;
            let filename = script.filename.clone();
            let line = script.line;
            if let Some(token) = token {
                return Ok(Some(token));
            }
            while source
                .indents
                .last()
                .is_some_and(|indent| indent.script_id == ended_id)
            {
                self.warn(&filename, line, "missing #endif");
                pop_indent_raw(source);
            }
            if source.scripts.len() <= 1 {
                return Ok(None);
            }
            source.scripts.pop();
        }
    }

    fn read_line(&mut self, source: &mut Source) -> Result<Option<Token>, PrecompError> {
        let mut crossline = 0_u32;
        loop {
            let Some(token) = self.read_source_token(source)? else {
                return Ok(None);
            };
            if token.lines_crossed > crossline {
                push_tokens_to_source(source, vec![token]);
                return Ok(None);
            }
            crossline = 1;
            if !token.is_text("\\") {
                return Ok(Some(token));
            }
        }
    }

    /// Push a token back onto the source's token queue.
    pub fn unread_token(&mut self, handle: SourceHandle, token: Token) -> bool {
        let Some(source) = self.sources.get_mut(handle.0).and_then(Option::as_mut) else {
            return false;
        };
        source.tokens.push(token);
        true
    }

    /// Push back the last token returned by [`Precompiler::read_token`].
    pub fn unread_last_token(&mut self, handle: SourceHandle) -> bool {
        let Some(source) = self.sources.get_mut(handle.0).and_then(Option::as_mut) else {
            return false;
        };
        let Some(token) = source.last_token.clone() else {
            return false;
        };
        source.tokens.push(token);
        true
    }

    fn read_directive(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        let Some(token) = self.read_source_token(source)? else {
            return Err(self.fail_current(source, "found # without name"));
        };
        if token.lines_crossed > 0 {
            push_tokens_to_source(source, vec![token]);
            return Err(self.fail_current(source, "found # at end of line"));
        }
        if token.kind == TokenType::Name {
            match token.string.as_str() {
                "if" => return self.directive_if(source),
                "ifdef" => return self.directive_if_def(source, IndentKind::IfDef),
                "ifndef" => return self.directive_if_def(source, IndentKind::IfNdef),
                "elif" => return self.directive_elif(source),
                "else" => return self.directive_else(source),
                "endif" => return self.directive_endif(source),
                "include" => return self.directive_include(source),
                "define" => return self.directive_define(source),
                "undef" => return self.directive_undef(source),
                "line" => return self.directive_line(source),
                "error" => return self.directive_error(source),
                "pragma" => return self.directive_pragma(source),
                "eval" => return self.directive_eval(source, EvalMode::Integer),
                "evalfloat" => return self.directive_eval(source, EvalMode::Float),
                _ => {}
            }
        }
        Err(self.fail_current(
            source,
            format!("unknown precompiler directive {}", token.string),
        ))
    }

    fn read_dollar_directive(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        let Some(token) = self.read_source_token(source)? else {
            return Err(self.fail_current(source, "found $ without name"));
        };
        if token.lines_crossed > 0 {
            push_tokens_to_source(source, vec![token]);
            return Err(self.fail_current(source, "found $ at end of line"));
        }
        if token.kind == TokenType::Name {
            match token.string.as_str() {
                "evalint" => return self.dollar_directive_eval(source, EvalMode::Integer),
                "evalfloat" => return self.dollar_directive_eval(source, EvalMode::Float),
                _ => {}
            }
        }
        let name = token.string.clone();
        push_tokens_to_source(source, vec![token]);
        Err(self.fail_current(source, format!("unknown precompiler directive {name}")))
    }

    fn consume_rest_of_line(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        while self.read_line(source)?.is_some() {}
        Ok(())
    }

    fn directive_if(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        let parent_skipping = source.skip > 0;
        let condition = if parent_skipping {
            self.consume_rest_of_line(source)?;
            false
        } else {
            self.evaluate_in_state(source, EvalMode::Integer)?.int_value != 0
        };
        let active = !parent_skipping && condition;
        let inline = source.scripts.last().map(|script| script.id);
        let Some(script_id) = inline else {
            return Err(self.fail_current(source, "#if outside script"));
        };
        push_indent(
            source,
            Indent {
                kind: IndentKind::If,
                skip: !active,
                script_id,
                parent_skipping,
                branch_taken: active,
            },
        );
        Ok(())
    }

    fn directive_if_def(
        &mut self,
        source: &mut Source,
        kind: IndentKind,
    ) -> Result<(), PrecompError> {
        let parent_skipping = source.skip > 0;
        let Some(token) = self.read_line(source)? else {
            return Err(self.fail_current(source, "#ifdef without name"));
        };
        if token.kind != TokenType::Name {
            let text = token.string.clone();
            push_tokens_to_source(source, vec![token]);
            return Err(
                self.fail_current(source, format!("expected name after #ifdef, found {text}"))
            );
        }
        let defined = source.defines.contains_key(&token.string);
        let condition = match kind {
            IndentKind::IfDef => defined,
            IndentKind::IfNdef => !defined,
            _ => false,
        };
        let active = !parent_skipping && condition;
        let script_id = source.scripts.last().map_or(0, |script| script.id);
        push_indent(
            source,
            Indent {
                kind,
                skip: !active,
                script_id,
                parent_skipping,
                branch_taken: active,
            },
        );
        Ok(())
    }

    fn directive_elif(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        let Some(popped) = pop_indent(source) else {
            return Err(self.fail_current(source, "misplaced #elif"));
        };
        if popped.kind == IndentKind::Else {
            return Err(self.fail_current(source, "misplaced #elif"));
        }
        let parent_skipping = popped.parent_skipping;
        let branch_taken = popped.branch_taken;
        let (active, new_branch_taken) = if parent_skipping || branch_taken {
            self.consume_rest_of_line(source)?;
            (false, branch_taken)
        } else {
            let condition = self.evaluate_in_state(source, EvalMode::Integer)?.int_value != 0;
            (condition, condition)
        };
        let script_id = source.scripts.last().map_or(0, |script| script.id);
        push_indent(
            source,
            Indent {
                kind: IndentKind::Elif,
                skip: !active,
                script_id,
                parent_skipping,
                branch_taken: new_branch_taken,
            },
        );
        Ok(())
    }

    fn directive_else(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        let Some(popped) = pop_indent(source) else {
            return Err(self.fail_current(source, "misplaced #else"));
        };
        if popped.kind == IndentKind::Else {
            return Err(self.fail_current(source, "#else after #else"));
        }
        let active = !popped.parent_skipping && !popped.branch_taken;
        let script_id = source.scripts.last().map_or(0, |script| script.id);
        push_indent(
            source,
            Indent {
                kind: IndentKind::Else,
                skip: !active,
                script_id,
                parent_skipping: popped.parent_skipping,
                branch_taken: true,
            },
        );
        Ok(())
    }

    fn directive_endif(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        if pop_indent(source).is_none() {
            return Err(self.fail_current(source, "misplaced #endif"));
        }
        Ok(())
    }

    fn directive_undef(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        if source.skip > 0 {
            return Ok(());
        }
        let Some(token) = self.read_line(source)? else {
            return Err(self.fail_current(source, "undef without name"));
        };
        if token.kind != TokenType::Name {
            let text = token.string.clone();
            push_tokens_to_source(source, vec![token]);
            return Err(self.fail_current(source, format!("expected name, found {text}")));
        }
        if let Some(define) = source.defines.get(&token.string) {
            if define.is_fixed() {
                let name = token.string.clone();
                self.warn_current(source, format!("can't undef {name}"));
            } else {
                source.defines.remove(&token.string);
            }
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "mirrors PC_Directive_define parsing stages"
    )]
    fn directive_define(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        if source.skip > 0 {
            return Ok(());
        }
        let Some(name_token) = self.read_line(source)? else {
            return Err(self.fail_current(source, "#define without name"));
        };
        if name_token.kind != TokenType::Name {
            let text = name_token.string.clone();
            push_tokens_to_source(source, vec![name_token]);
            return Err(
                self.fail_current(source, format!("expected name after #define, found {text}"))
            );
        }
        let name = name_token.string;
        if let Some(existing) = source.defines.get(&name) {
            if existing.is_fixed() {
                return Err(self.fail_current(source, format!("can't redefine {name}")));
            }
            self.warn_current(source, format!("redefinition of {name}"));
            source.defines.remove(&name);
        }

        let mut define = Define {
            name: name.clone(),
            flags: 0,
            builtin: None,
            params: Vec::new(),
            tokens: Vec::new(),
        };
        let Some(mut token) = self.read_line(source)? else {
            source.defines.insert(name, define);
            return Ok(());
        };
        if !token.whitespace_before && token.is_text("(") {
            let Some(close) = self.read_line(source)? else {
                return Err(self.fail_current(source, "define parameters not terminated"));
            };
            if close.is_text(")") {
                // Empty parameter list; read the body next if present.
                if let Some(next) = self.read_line(source)? {
                    token = next;
                } else {
                    source.defines.insert(name, define);
                    return Ok(());
                }
            } else {
                token = close;
                loop {
                    if token.kind != TokenType::Name {
                        return Err(self.fail_current(source, "invalid define parameter"));
                    }
                    if define.params.iter().any(|param| param == &token.string) {
                        return Err(self.fail_current(source, "two the same define parameters"));
                    }
                    let param = token.string.clone();
                    if define.params.len() >= MAX_DEFINE_PARMS {
                        return Err(self.fail_current(
                            source,
                            format!("define with more than {MAX_DEFINE_PARMS} parameters"),
                        ));
                    }
                    define.params.push(param);
                    let Some(next) = self.read_line(source)? else {
                        return Err(self.fail_current(source, "define parameters not terminated"));
                    };
                    if next.is_text(")") {
                        break;
                    }
                    if !next.is_text(",") {
                        return Err(self.fail_current(source, "define not terminated"));
                    }
                    let Some(param_token) = self.read_line(source)? else {
                        return Err(self.fail_current(source, "expected define parameter"));
                    };
                    token = param_token;
                }
                if let Some(next) = self.read_line(source)? {
                    token = next;
                } else {
                    source.defines.insert(name, define);
                    return Ok(());
                }
            }
        }

        loop {
            if token.kind == TokenType::Name && token.string == name {
                self.warn_current(source, "recursive define (removed recursion)");
            } else {
                let mut stored = token;
                stored.whitespace_before = false;
                stored.lines_crossed = 0;
                define.tokens.push(stored);
            }
            let Some(next) = self.read_line(source)? else {
                break;
            };
            token = next;
        }
        if let Some(first) = define.tokens.first()
            && first.is_text("##")
        {
            return Err(self.fail_current(source, "define with misplaced ##"));
        }
        if let Some(last) = define.tokens.last()
            && last.is_text("##")
        {
            return Err(self.fail_current(source, "define with misplaced ##"));
        }
        source.defines.insert(name, define);
        Ok(())
    }

    fn directive_include(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        if source.skip > 0 {
            return Ok(());
        }
        let Some(token) = self.read_source_token(source)? else {
            return Err(self.fail_current(source, "#include without file name"));
        };
        if token.lines_crossed > 0 {
            return Err(self.fail_current(source, "#include without file name"));
        }
        let candidates = if token.kind == TokenType::String {
            let requested = convert_path(&token.strip_double_quotes());
            self.quote_include_candidates(source, &requested)
        } else if token.kind == TokenType::Punctuation && token.string.starts_with('<') {
            let mut requested = String::new();
            let mut closed = false;
            while let Some(next) = self.read_source_token(source)? {
                if next.lines_crossed > 0 {
                    push_tokens_to_source(source, vec![next]);
                    break;
                }
                if next.kind == TokenType::Punctuation && next.string.starts_with('>') {
                    closed = true;
                    break;
                }
                requested.push_str(&next.string);
            }
            if !closed {
                self.warn_current(source, "#include missing trailing >");
            }
            if requested.is_empty() {
                return Err(self.fail_current(source, "#include without file name between < >"));
            }
            let requested = convert_path(&requested);
            self.angle_include_candidates(&requested)
        } else {
            return Err(self.fail_current(source, "#include without file name"));
        };

        for candidate in &candidates {
            if let Some(bytes) = self.read_external_file(candidate) {
                return self.push_include(source, candidate.clone(), bytes);
            }
        }
        let requested = candidates.last().cloned().unwrap_or_default();
        Err(self.fail_current(source, format!("file {requested} not found")))
    }

    fn quote_include_candidates(&self, source: &Source, requested: &str) -> Vec<String> {
        let mut candidates = Vec::new();
        let path = Path::new(requested);
        candidates.push(requested.to_string());
        if !path.is_absolute() {
            if let Some(script) = source.scripts.last()
                && let Some(parent) = Path::new(&script.filename).parent()
                && !parent.as_os_str().is_empty()
            {
                candidates.push(parent.join(requested).to_string_lossy().into_owned());
            }
            for base in &self.include_paths {
                candidates.push(base.join(requested).to_string_lossy().into_owned());
            }
        }
        candidates
    }

    fn angle_include_candidates(&self, requested: &str) -> Vec<String> {
        let path = Path::new(requested);
        if path.is_absolute() || self.include_paths.is_empty() {
            return vec![requested.to_string()];
        }
        self.include_paths
            .iter()
            .map(|base| base.join(requested).to_string_lossy().into_owned())
            .collect()
    }

    fn read_external_file(&mut self, filename: &str) -> Option<Vec<u8>> {
        if let Some(loader) = self.loader.as_mut()
            && let Some(bytes) = loader(filename)
        {
            return Some(bytes);
        }
        fs::read(filename).ok()
    }

    fn push_include(
        &mut self,
        source: &mut Source,
        filename: String,
        bytes: Vec<u8>,
    ) -> Result<(), PrecompError> {
        if source
            .scripts
            .iter()
            .any(|script| script.filename.eq_ignore_ascii_case(&filename))
        {
            return Err(self.fail_current(source, format!("{filename} recursively included")));
        }
        let script = self.make_script(filename, bytes);
        source.scripts.push(script);
        Ok(())
    }

    fn directive_line(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        if source.skip > 0 {
            self.consume_rest_of_line(source)?;
            return Ok(());
        }
        Err(self.fail_current(source, "#line directive not supported"))
    }

    fn directive_error(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        if source.skip > 0 {
            self.consume_rest_of_line(source)?;
            return Ok(());
        }
        let token = self.read_source_token(source)?;
        let text = token.map_or_else(String::new, |token| token.string);
        Err(self.fail_current(source, format!("#error directive: {text}")))
    }

    fn directive_pragma(&mut self, source: &mut Source) -> Result<(), PrecompError> {
        self.warn_current(source, "#pragma directive not supported");
        self.consume_rest_of_line(source)
    }

    fn directive_eval(&mut self, source: &mut Source, mode: EvalMode) -> Result<(), PrecompError> {
        if source.skip > 0 {
            return self.consume_rest_of_line(source);
        }
        let value = self.evaluate_in_state(source, mode)?;
        unread_eval_result(source, value, mode);
        Ok(())
    }

    fn dollar_directive_eval(
        &mut self,
        source: &mut Source,
        mode: EvalMode,
    ) -> Result<(), PrecompError> {
        let value = self.dollar_evaluate_in_state(source, mode)?;
        unread_eval_result(source, value, mode);
        Ok(())
    }

    fn expand_define(
        &mut self,
        source: &mut Source,
        define_token: &Token,
        define: &Define,
    ) -> Result<Vec<Token>, PrecompError> {
        if define.builtin.is_some() {
            return Ok(expand_builtin_define(source, define_token, define));
        }
        let parameters = if define.params.is_empty() {
            Vec::new()
        } else {
            self.read_define_params(source, define)?
        };
        let mut expanded: Vec<Token> = Vec::new();
        let mut index = 0_usize;
        while index < define.tokens.len() {
            let token = &define.tokens[index];
            let parm = if token.kind == TokenType::Name {
                define
                    .params
                    .iter()
                    .position(|param| param == &token.string)
            } else {
                None
            };
            if let Some(parm_index) = parm {
                if let Some(tokens) = parameters.get(parm_index) {
                    expanded.extend(tokens.iter().cloned());
                }
            } else if token.is_text("#") {
                let next = define.tokens.get(index + 1);
                let parm_index = next.and_then(|next_token| {
                    if next_token.kind == TokenType::Name {
                        define
                            .params
                            .iter()
                            .position(|param| param == &next_token.string)
                    } else {
                        None
                    }
                });
                if let Some(parm_index) = parm_index {
                    index += 1;
                    let parm_tokens = parameters.get(parm_index).map_or(&[][..], Vec::as_slice);
                    let stringized = stringize_tokens(parm_tokens, token.line);
                    expanded.push(stringized);
                } else {
                    self.warn_current(source, "stringizing operator without define parameter");
                }
            } else {
                expanded.push(token.clone());
            }
            index += 1;
        }
        merge_pasted_tokens(source, &mut expanded, self)?;
        Ok(expanded)
    }

    fn read_define_params(
        &mut self,
        source: &mut Source,
        define: &Define,
    ) -> Result<Vec<Vec<Token>>, PrecompError> {
        let Some(token) = self.read_source_token(source)? else {
            return Err(self.fail_current(source, format!("define {} missing parms", define.name)));
        };
        if define.params.len() > MAX_DEFINE_PARMS {
            return Err(self.fail_current(
                source,
                format!("define with more than {MAX_DEFINE_PARMS} parameters"),
            ));
        }
        if !token.is_text("(") {
            push_tokens_to_source(source, vec![token]);
            return Err(self.fail_current(source, format!("define {} missing parms", define.name)));
        }
        let mut parameters: Vec<Vec<Token>> = Vec::new();
        let mut current: Vec<Token> = Vec::new();
        let mut indent = 0_i32;
        let mut saw_comma = false;
        loop {
            let Some(token) = self.read_source_token(source)? else {
                return Err(self.fail_current(source, format!("define {} incomplete", define.name)));
            };
            if token.is_text("(") {
                indent += 1;
                current.push(token);
                continue;
            }
            if token.is_text(")") {
                if indent == 0 {
                    parameters.push(current);
                    break;
                }
                indent -= 1;
                current.push(token);
                continue;
            }
            if token.is_text(",") && indent == 0 {
                if current.is_empty() && !saw_comma {
                    self.warn_current(source, "too many comma's");
                }
                parameters.push(std::mem::take(&mut current));
                saw_comma = false;
                if parameters.len() >= MAX_DEFINE_PARMS {
                    return Err(self.fail_current(
                        source,
                        format!("define {} with too many parms", define.name),
                    ));
                }
                if parameters.len() > define.params.len() {
                    self.warn_current(source, format!("define {} has too many parms", define.name));
                    return Err(self.fail_current(
                        source,
                        format!("define {} has too many parms", define.name),
                    ));
                }
                continue;
            }
            saw_comma = true;
            current.push(token);
        }
        if parameters.len() > define.params.len() {
            self.warn_current(source, format!("define {} has too many parms", define.name));
            return Err(
                self.fail_current(source, format!("define {} has too many parms", define.name))
            );
        }
        while parameters.len() < define.params.len() {
            parameters.push(Vec::new());
        }
        if parameters.last().is_some_and(Vec::is_empty) {
            self.warn_current(source, "too few define parms");
        }
        Ok(parameters)
    }

    fn evaluate_in_state(
        &mut self,
        source: &mut Source,
        mode: EvalMode,
    ) -> Result<EvalValue, PrecompError> {
        let Some(mut token) = self.read_line(source)? else {
            return Err(self.fail_current(source, "no value after #if/#elif"));
        };
        let mut tokens = Vec::new();
        let mut defined = false;
        let mut expansions = 0_usize;
        loop {
            match token.kind {
                TokenType::Name => {
                    if defined {
                        defined = false;
                        tokens.push(token.clone());
                    } else if token.string == "defined" {
                        defined = true;
                        tokens.push(token.clone());
                    } else if let Some(define) = source.defines.get(&token.string).cloned() {
                        let expanded = self.expand_define(source, &token, &define)?;
                        push_tokens_to_source(source, expanded);
                        expansions += 1;
                        if expansions > MAX_MACRO_EXPANSIONS {
                            return Err(self.fail_current(
                                source,
                                format!(
                                    "macro expansion too deep (recursive define {})",
                                    token.string
                                ),
                            ));
                        }
                    } else {
                        return Err(self.fail_current(
                            source,
                            format!("can't evaluate {}, not defined", token.string),
                        ));
                    }
                }
                TokenType::Number | TokenType::Punctuation => tokens.push(token.clone()),
                TokenType::String | TokenType::Literal => {
                    return Err(
                        self.fail_current(source, format!("can't evaluate {}", token.string))
                    );
                }
            }
            let Some(next) = self.read_line(source)? else {
                break;
            };
            token = next;
        }
        let macro_table = source.defines.clone();
        evaluate_token_list(&tokens, &macro_table, mode).map_err(|message| {
            let (filename, line) = source.current_location();
            self.fail(&filename, line, message)
        })
    }

    fn dollar_evaluate_in_state(
        &mut self,
        source: &mut Source,
        mode: EvalMode,
    ) -> Result<EvalValue, PrecompError> {
        let Some(first) = self.read_source_token(source)? else {
            return Err(self.fail_current(source, "no leading ( after $evalint/$evalfloat"));
        };
        if !first.is_text("(") {
            push_tokens_to_source(source, vec![first]);
            return Err(self.fail_current(source, "no leading ( after $evalint/$evalfloat"));
        }
        let mut indent = 1_i32;
        let mut tokens = Vec::new();
        let mut defined = false;
        let mut expansions = 0_usize;
        loop {
            let Some(token) = self.read_source_token(source)? else {
                return Err(self.fail_current(source, "missing ) in $eval expression"));
            };
            match token.kind {
                TokenType::Name => {
                    if defined {
                        defined = false;
                        tokens.push(token);
                    } else if token.string == "defined" {
                        defined = true;
                        tokens.push(token);
                    } else if let Some(define) = source.defines.get(&token.string).cloned() {
                        let expanded = self.expand_define(source, &token, &define)?;
                        push_tokens_to_source(source, expanded);
                        expansions += 1;
                        if expansions > MAX_MACRO_EXPANSIONS {
                            return Err(self.fail_current(
                                source,
                                format!(
                                    "macro expansion too deep (recursive define {})",
                                    token.string
                                ),
                            ));
                        }
                    } else {
                        return Err(self.fail_current(
                            source,
                            format!("can't evaluate {}, not defined", token.string),
                        ));
                    }
                }
                TokenType::Number => tokens.push(token),
                TokenType::Punctuation => {
                    if token.is_punctuation(P_PARENTHESESOPEN) {
                        indent += 1;
                    } else if token.is_punctuation(P_PARENTHESESCLOSE) {
                        indent -= 1;
                        if indent <= 0 {
                            break;
                        }
                    }
                    tokens.push(token);
                }
                TokenType::String | TokenType::Literal => {
                    return Err(
                        self.fail_current(source, format!("can't evaluate {}", token.string))
                    );
                }
            }
        }
        let macro_table = source.defines.clone();
        evaluate_token_list(&tokens, &macro_table, mode).map_err(|message| {
            let (filename, line) = source.current_location();
            self.fail(&filename, line, message)
        })
    }

    /// Evaluate the next line of a source as an integer expression.
    ///
    /// # Errors
    ///
    /// Returns an error on undefined names, syntax errors, or division by zero.
    pub fn evaluate(&mut self, handle: SourceHandle) -> Result<i64, PrecompError> {
        self.with_source(handle, |pc, source| {
            pc.evaluate_in_state(source, EvalMode::Integer)
                .map(|value| value.int_value)
        })
    }

    /// Evaluate the next line of a source as a floating point expression.
    ///
    /// # Errors
    ///
    /// Returns an error on undefined names, syntax errors, or division by zero.
    pub fn evaluate_float(&mut self, handle: SourceHandle) -> Result<f32, PrecompError> {
        self.with_source(handle, |pc, source| {
            pc.evaluate_in_state(source, EvalMode::Float)
                .map(|value| value.float_value)
        })
    }

    /// Evaluate a dollar-parenthesized expression (`( ... )`) as an integer.
    ///
    /// # Errors
    ///
    /// Returns an error on malformed input or evaluation failures.
    pub fn dollar_evaluate(&mut self, handle: SourceHandle) -> Result<i64, PrecompError> {
        self.with_source(handle, |pc, source| {
            pc.dollar_evaluate_in_state(source, EvalMode::Integer)
                .map(|value| value.int_value)
        })
    }

    /// Evaluate a dollar-parenthesized expression (`( ... )`) as a float.
    ///
    /// # Errors
    ///
    /// Returns an error on malformed input or evaluation failures.
    pub fn dollar_evaluate_float(&mut self, handle: SourceHandle) -> Result<f32, PrecompError> {
        self.with_source(handle, |pc, source| {
            pc.dollar_evaluate_in_state(source, EvalMode::Float)
                .map(|value| value.float_value)
        })
    }

    /// Evaluate an explicit token slice using a source's defines.
    ///
    /// # Errors
    ///
    /// Returns an error on malformed expressions or evaluation failures.
    pub fn evaluate_tokens(
        &mut self,
        handle: SourceHandle,
        tokens: &[Token],
        mode: EvalMode,
    ) -> Result<EvalValue, PrecompError> {
        self.with_source(handle, |pc, source| {
            let defines = source.defines.clone();
            evaluate_token_list(tokens, &defines, mode)
                .map_err(|message| pc.fail_current(source, message))
        })
    }

    /// Expect the next token to have exact text `string`.
    ///
    /// # Errors
    ///
    /// Returns an error at end of source or when the text differs.
    pub fn expect_token_string(
        &mut self,
        handle: SourceHandle,
        string: &str,
    ) -> Result<(), PrecompError> {
        let Some(token) = self.read_token(handle)? else {
            let (filename, line) = self.current_location_for(handle);
            return Err(self.fail(&filename, line, format!("couldn't find expected {string}")));
        };
        if token.string != string {
            let (filename, line) = self.location_for_token(handle, &token);
            return Err(self.fail(
                &filename,
                line,
                format!("expected {string}, found {}", token.string),
            ));
        }
        Ok(())
    }

    /// Expect the next token to have the given type/subtype.
    ///
    /// # Errors
    ///
    /// Returns an error at end of source or when the type/subtype differs.
    pub fn expect_token_type(
        &mut self,
        handle: SourceHandle,
        token_type: TokenType,
        subtype: i32,
    ) -> Result<Token, PrecompError> {
        let Some(token) = self.read_token(handle)? else {
            let (filename, line) = self.current_location_for(handle);
            return Err(self.fail(&filename, line, "couldn't read expected token"));
        };
        let type_ok = token.kind == token_type
            && (token_type != TokenType::Number || token.subtype & subtype == subtype)
            && (token_type != TokenType::Punctuation || token.subtype == subtype);
        if !type_ok {
            let (filename, line) = self.location_for_token(handle, &token);
            return Err(self.fail(
                &filename,
                line,
                format!("expected a {token_type:?}, found {}", token.string),
            ));
        }
        Ok(token)
    }

    /// Read the next preprocessed token.
    ///
    /// # Errors
    ///
    /// Returns an error at end of source or on malformed input.
    pub fn expect_any_token(&mut self, handle: SourceHandle) -> Result<Token, PrecompError> {
        let Some(token) = self.read_token(handle)? else {
            let (filename, line) = self.current_location_for(handle);
            return Err(self.fail(&filename, line, "couldn't read expected token"));
        };
        Ok(token)
    }

    /// Read a token and return whether its text matches `string`.
    ///
    /// When it does not match, the token is pushed back.
    #[must_use]
    pub fn check_token_string(&mut self, handle: SourceHandle, string: &str) -> bool {
        let Ok(Some(token)) = self.read_token(handle) else {
            return false;
        };
        if token.string == string {
            return true;
        }
        self.unread_token(handle, token);
        false
    }

    /// Read a token and return it when it has the given type/subtype.
    ///
    /// When it does not match, the token is pushed back.
    #[must_use]
    pub fn check_token_type(
        &mut self,
        handle: SourceHandle,
        token_type: TokenType,
        subtype: i32,
    ) -> Option<Token> {
        let Ok(Some(token)) = self.read_token(handle) else {
            return None;
        };
        let matches = token.kind == token_type
            && (token_type != TokenType::Number || token.subtype & subtype == subtype)
            && (token_type != TokenType::Punctuation || token.subtype == subtype);
        if matches {
            return Some(token);
        }
        self.unread_token(handle, token);
        None
    }

    /// Skip tokens until one with exact text `string` is read.
    ///
    /// # Errors
    ///
    /// Returns an error on malformed input (end of source returns `Ok(false)`).
    pub fn skip_until_string(
        &mut self,
        handle: SourceHandle,
        string: &str,
    ) -> Result<bool, PrecompError> {
        while let Some(token) = self.read_token(handle)? {
            if token.string == string {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn current_location_for(&self, handle: SourceHandle) -> (String, u32) {
        self.sources
            .get(handle.0)
            .and_then(Option::as_ref)
            .map_or_else(|| (String::new(), 0), Source::current_location)
    }

    fn location_for_token(&self, handle: SourceHandle, token: &Token) -> (String, u32) {
        let (filename, line) = self.current_location_for(handle);
        (filename, if token.line == 0 { line } else { token.line })
    }
}

fn add_builtin_defines(defines: &mut HashMap<String, Define>) {
    let builtins = [
        ("__LINE__", BuiltinFunction::Line),
        ("__FILE__", BuiltinFunction::File),
        ("__DATE__", BuiltinFunction::Date),
        ("__TIME__", BuiltinFunction::Time),
    ];
    for (name, builtin) in builtins {
        defines.insert(
            name.to_string(),
            Define {
                name: name.to_string(),
                flags: DEFINE_FIXED,
                builtin: Some(builtin),
                params: Vec::new(),
                tokens: Vec::new(),
            },
        );
    }
}

fn push_tokens_to_source(source: &mut Source, tokens: Vec<Token>) {
    for token in tokens.into_iter().rev() {
        source.tokens.push(token);
    }
}

fn push_indent(source: &mut Source, indent: Indent) {
    if indent.skip {
        source.skip += 1;
    }
    source.indents.push(indent);
}

fn unread_eval_result(source: &mut Source, value: EvalValue, mode: EvalMode) {
    let line = source.current_line();
    let (mut token, notify_sign) = match mode {
        EvalMode::Integer => {
            let number = value.int_value.wrapping_abs();
            let text = number.to_string();
            let int_value = value.int_value.unsigned_abs();
            let mut token = Token::new(TokenType::Number, line, 0);
            token.string = text;
            token.subtype = TT_INTEGER | TT_LONG | TT_DECIMAL;
            token.int_value = int_value;
            token.float_value = u64_to_f32(int_value);
            (token, value.int_value < 0)
        }
        EvalMode::Float => {
            let abs = value.float_value.abs();
            let mut token = Token::new(TokenType::Number, line, 0);
            token.string = format!("{abs:.2}");
            token.subtype = TT_FLOAT | TT_LONG | TT_DECIMAL;
            token.float_value = abs;
            token.int_value = token
                .string
                .parse::<u64>()
                .unwrap_or_else(|_| abs.trunc().to_string().parse::<u64>().unwrap_or(0));
            (token, value.float_value < 0.0)
        }
    };
    push_tokens_to_source(source, vec![token.clone()]);
    if notify_sign {
        token = Token::new(TokenType::Punctuation, line, 0);
        token.string = "-".to_string();
        token.subtype = P_SUB;
        push_tokens_to_source(source, vec![token]);
    }
}

fn expand_builtin_define(source: &Source, define_token: &Token, define: &Define) -> Vec<Token> {
    let Some(builtin) = define.builtin else {
        return Vec::new();
    };
    let mut token = define_token.clone();
    match builtin {
        BuiltinFunction::Line => {
            let line = define_token.line;
            token.string = line.to_string();
            token.kind = TokenType::Number;
            token.subtype = TT_DECIMAL | TT_INTEGER;
            token.int_value = u64::from(line);
            token.float_value = u64_to_f32(u64::from(line));
            vec![token]
        }
        BuiltinFunction::File => {
            token.string = source.current_filename().to_string();
            token.kind = TokenType::Name;
            token.subtype = i32::try_from(token.string.len()).unwrap_or(i32::MAX);
            vec![token]
        }
        BuiltinFunction::Date => {
            let (year, month, day) = current_utc_date();
            let month_name = month_abbreviation(month);
            token.string = format!("\"{month_name} {day:02} {year:04}\"");
            token.kind = TokenType::Name;
            token.subtype = i32::try_from(token.string.len()).unwrap_or(i32::MAX);
            vec![token]
        }
        BuiltinFunction::Time => {
            let (hour, minute, second) = current_utc_time();
            token.string = format!("\"{hour:02}:{minute:02}:{second:02}\"");
            token.kind = TokenType::Name;
            token.subtype = i32::try_from(token.string.len()).unwrap_or(i32::MAX);
            vec![token]
        }
        BuiltinFunction::Stdc => Vec::new(),
    }
}

fn pop_indent_raw(source: &mut Source) -> Option<Indent> {
    let indent = source.indents.pop()?;
    if indent.skip {
        source.skip = source.skip.saturating_sub(1);
    }
    Some(indent)
}

fn pop_indent(source: &mut Source) -> Option<Indent> {
    let current_id = source.scripts.last().map(|script| script.id)?;
    if source.indents.last()?.script_id != current_id {
        return None;
    }
    pop_indent_raw(source)
}

fn stringize_tokens(tokens: &[Token], line: u32) -> Token {
    let mut string = String::new();
    string.push('"');
    for token in tokens {
        string.push_str(&token.string);
    }
    string.push('"');
    let mut result = Token::new(TokenType::String, line, 0);
    result.subtype = i32::try_from(string.len()).unwrap_or(i32::MAX);
    result.string = string;
    result
}

fn merge_pasted_tokens(
    source: &mut Source,
    tokens: &mut Vec<Token>,
    precompiler: &mut Precompiler,
) -> Result<(), PrecompError> {
    let mut index = 0_usize;
    while index + 1 < tokens.len() {
        if !tokens[index + 1].is_text("##") {
            index += 1;
            continue;
        }
        let Some(right) = tokens.get(index + 2).cloned() else {
            break;
        };
        let left = &mut tokens[index];
        if left.kind == TokenType::Name
            && (right.kind == TokenType::Name || right.kind == TokenType::Number)
        {
            left.string.push_str(&right.string);
            left.subtype = i32::try_from(left.string.len()).unwrap_or(i32::MAX);
        } else if left.kind == TokenType::String && right.kind == TokenType::String {
            if left.string.ends_with('"') {
                left.string.pop();
            }
            if let Some(rest) = right.string.strip_prefix('"') {
                left.string.push_str(rest);
            } else {
                left.string.push_str(&right.string);
            }
            left.subtype = i32::try_from(left.string.len()).unwrap_or(i32::MAX);
        } else {
            let message = format!("can't merge {} with {}", left.string, right.string);
            return Err(precompiler.fail_current(source, message));
        }
        tokens.drain(index + 1..=index + 2);
    }
    Ok(())
}

fn current_utc_date() -> (i64, i64, i64) {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    civil_from_days(days)
}

fn current_utc_time() -> (u32, u32, u32) {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let day_seconds = seconds % 86_400;
    let hour = u32::try_from(day_seconds / 3_600).unwrap_or(0);
    let minute = u32::try_from((day_seconds % 3_600) / 60).unwrap_or(0);
    let second = u32::try_from(day_seconds % 60).unwrap_or(0);
    (hour, minute, second)
}

/// Convert days since Unix epoch to Gregorian `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
}

fn month_abbreviation(month: i64) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "???",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(pc: &mut Precompiler, handle: SourceHandle) -> Result<Vec<Token>, PrecompError> {
        let mut tokens = Vec::new();
        while let Some(token) = pc.read_token(handle)? {
            tokens.push(token);
        }
        Ok(tokens)
    }

    fn strings(tokens: &[Token]) -> Vec<String> {
        tokens.iter().map(|token| token.string.clone()).collect()
    }

    fn script_tokens(
        name: &str,
        text: &str,
    ) -> Result<(Precompiler, SourceHandle, Vec<Token>), PrecompError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory(name, text.as_bytes())?;
        let tokens = read_all(&mut pc, handle)?;
        Ok((pc, handle, tokens))
    }

    fn eval_int(expr: &str) -> Result<i64, PrecompError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory("expr", expr.as_bytes())?;
        pc.evaluate(handle)
    }

    fn eval_float(expr: &str) -> Result<f32, PrecompError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory("expr", expr.as_bytes())?;
        pc.evaluate_float(handle)
    }

    fn temp_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ioq3_precomp_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn tokenizes_comments_strings_literals_numbers_names_and_punctuation() {
        let text = "// line comment\n/* block\ncomment */\n\"hello\\n\\x41\" \" two\" 'z' 42 0xFF 0b101 0123 3.5 .5 ... >= && name_1\nnext\n";
        let (_pc, _handle, tokens) = script_tokens("tokens", text).expect("tokenize script");
        assert_eq!(
            strings(&tokens),
            vec![
                "\"hello\nA two\"".to_string(),
                "'z'".to_string(),
                "42".to_string(),
                "0xFF".to_string(),
                "0b101".to_string(),
                "0123".to_string(),
                "3.5".to_string(),
                ".5".to_string(),
                "...".to_string(),
                ">=".to_string(),
                "&&".to_string(),
                "name_1".to_string(),
                "next".to_string(),
            ],
            "token strings"
        );
        let first = &tokens[0];
        assert_eq!(first.kind, TokenType::String, "first kind");
        assert_eq!(first.line, 4, "line after comments");
        assert_eq!(first.lines_crossed, 3, "lines crossed");
        assert!(first.whitespace_before, "leading whitespace/comments");
        assert_eq!(
            first.subtype,
            i32::try_from(first.string.len()).unwrap_or(0),
            "string subtype length"
        );
        assert_eq!(tokens[1].kind, TokenType::Literal, "literal kind");
        let num42 = &tokens[2];
        assert_eq!(num42.kind, TokenType::Number, "number kind");
        assert_ne!(num42.subtype & TT_DECIMAL, 0, "decimal subtype");
        assert_ne!(num42.subtype & TT_INTEGER, 0, "integer subtype");
        assert_eq!(num42.int_value, 42, "decimal value");
        assert!(
            (num42.float_value - 42.0).abs() < f32::EPSILON,
            "decimal float value"
        );
        assert_ne!(tokens[3].subtype & TT_HEX, 0, "hex subtype");
        assert_eq!(tokens[3].int_value, 0xFF, "hex value");
        assert_ne!(tokens[4].subtype & TT_BINARY, 0, "binary subtype");
        assert_eq!(tokens[4].int_value, 5, "binary value");
        assert_ne!(tokens[5].subtype & TT_OCTAL, 0, "octal subtype");
        assert_eq!(tokens[5].int_value, 0o123, "octal value");
        assert_ne!(tokens[6].subtype & TT_FLOAT, 0, "float subtype");
        assert_eq!(tokens[6].int_value, 3, "float int part");
        assert!((tokens[6].float_value - 3.5).abs() < 0.0001, "float value");
        assert_ne!(tokens[7].subtype & TT_FLOAT, 0, ".5 float subtype");
        assert_eq!(tokens[7].int_value, 0, ".5 int part");
        assert!((tokens[7].float_value - 0.5).abs() < 0.0001, ".5 value");
        assert!(tokens[8].is_punctuation(P_PARMS), "ellipsis id");
        assert!(tokens[9].is_punctuation(P_LOGIC_GEQ), ">= id");
        assert!(tokens[10].is_punctuation(P_LOGIC_AND), "&& id");
        assert_eq!(tokens[11].kind, TokenType::Name, "name kind");
        assert_eq!(tokens[11].subtype, 6, "name length");
        assert_eq!(tokens[12].line, 5, "next line");
        assert_eq!(tokens[12].lines_crossed, 1, "one line crossed");
        assert!(tokens[12].whitespace_before, "next line whitespace");
        assert_eq!(tokens[12].strip_double_quotes(), "next", "strip helper");
    }

    #[test]
    fn tokenizer_reports_comment_string_and_unknown_token_errors() {
        let mut pc = Precompiler::new();
        let handle = pc
            .load_source_memory("bad_comment", b"/* unterminated")
            .expect("load");
        let error = pc
            .read_token(handle)
            .expect_err("unterminated comment error");
        assert!(
            error.message.contains("unterminated comment"),
            "message was {}",
            error.message
        );

        let handle = pc
            .load_source_memory("bad_string", b"\"unterminated")
            .expect("load");
        let error = pc
            .read_token(handle)
            .expect_err("unterminated string error");
        assert!(
            error.message.contains("missing trailing quote"),
            "message was {}",
            error.message
        );

        let handle = pc.load_source_memory("bad_char", b"@").expect("load");
        let error = pc
            .read_token(handle)
            .expect_err("unknown punctuation error");
        assert!(
            error.message.contains("can't read token"),
            "message was {}",
            error.message
        );
        assert!(
            pc.diagnostics()
                .iter()
                .any(|diag| diag.level == DiagnosticLevel::Error),
            "errors recorded"
        );
    }

    #[test]
    fn object_and_function_macros_expand_with_stringize_and_paste() {
        let text = "\
#define A 10
#define B A + 5
#define NAME \"bot\"
#define STR(x) #x
#define CAT(a, b) a ## b
#define ADD(a, b) ((a) + (b))
#define MERGE(a, b) a ## b
B NAME ; STR(hello) ; STR(a + b) ; CAT(foo, bar) ADD(2, 3) MERGE(\"x\", \"y\")
";
        let (_pc, _handle, tokens) = script_tokens("macros", text).expect("expand macros");
        assert_eq!(
            strings(&tokens),
            vec![
                "10",
                "+",
                "5",
                "\"bot\"",
                ";",
                "\"hello\"",
                ";",
                "\"a+b\"",
                ";",
                "foobar",
                "(",
                "(",
                "2",
                ")",
                "+",
                "(",
                "3",
                ")",
                ")",
                "\"xy\"",
            ],
            "expanded token strings"
        );
        assert_eq!(tokens[3].kind, TokenType::String, "NAME string kind");
        assert_eq!(tokens[5].kind, TokenType::String, "STR string kind");
        assert_eq!(tokens[9].kind, TokenType::Name, "paste name kind");
        assert_eq!(tokens[19].kind, TokenType::String, "string paste kind");
    }

    #[test]
    fn macro_recursion_guard_removes_direct_self_and_stops_mutual_cycle() {
        let (pc, _handle, tokens) =
            script_tokens("recursive", "#define SELF SELF + 1\nSELF\n").expect("direct recursion");
        assert_eq!(strings(&tokens), vec!["+", "1"], "self token removed");
        assert!(
            pc.diagnostics().iter().any(|diag| {
                diag.level == DiagnosticLevel::Warning && diag.message.contains("recursive define")
            }),
            "recursion warning recorded"
        );

        let mut mutual = Precompiler::new();
        let handle = mutual
            .load_source_memory("mutual", b"#define X Y\n#define Y X\nX\n")
            .expect("load");
        let error = mutual
            .read_token(handle)
            .expect_err("mutual recursion must be stopped");
        assert!(
            error.message.contains("macro expansion too deep"),
            "message was {}",
            error.message
        );
    }

    #[test]
    fn conditionals_ifdef_ifndef_if_elif_else_endif_and_short_circuit() {
        let text = "\
#define FEATURE 1
#define OTHER 0
#if defined(FEATURE) && FEATURE == 1
first
#elif 1
second
#else
third
#endif
#if OTHER
no1
#elif FEATURE + 1 == 2
elif_ok
#else
no2
#endif
#ifndef MISSING
ndef_ok
#endif
#ifdef MISSING
bad
#else
else_ok
#endif
#if 0
nested_bad
#if 1
nested_inner_bad
#endif
#endif
#if 1
#if 0
inner_bad
#else
inner_else_ok
#endif
#endif
#undef FEATURE
#ifdef FEATURE
undef_bad
#else
undef_ok
#endif
#if 0 && (1 / 0)
short_and_bad
#endif
#if 1 || (1 / 0)
short_or_ok
#endif
#if 0 ? (1 / 0) : 7
ternary_ok
#endif
";
        let (_pc, _handle, tokens) = script_tokens("conditionals", text).expect("conditionals");
        assert_eq!(
            strings(&tokens),
            vec![
                "first",
                "elif_ok",
                "ndef_ok",
                "else_ok",
                "inner_else_ok",
                "undef_ok",
                "short_or_ok",
                "ternary_ok",
            ],
            "conditional selection"
        );
    }

    #[test]
    fn conditional_directive_errors_are_reported() {
        for text in [
            "#else\n",
            "#endif\n",
            "#elif 1\n",
            "#if 1\n#else\n#else\n#endif\n",
            "#if 1\n#else\n#elif 1\n#endif\n",
            "#ifdef\n#endif\n",
        ] {
            let mut pc = Precompiler::new();
            let handle = pc
                .load_source_memory("bad_cond", text.as_bytes())
                .expect("load");
            let result = read_all(&mut pc, handle);
            assert!(result.is_err(), "expected error for {text:?}");
        }
        let mut pc = Precompiler::new();
        let handle = pc
            .load_source_memory("missing_endif", b"#if 1\nbody\n")
            .expect("load");
        assert_eq!(
            strings(&read_all(&mut pc, handle).expect("missing endif is warning")),
            vec!["body"],
            "missing endif body"
        );
        assert!(
            pc.diagnostics().iter().any(|diag| {
                diag.level == DiagnosticLevel::Warning && diag.message.contains("missing #endif")
            }),
            "missing endif warning"
        );
    }

    #[test]
    fn integer_evaluator_precedence_operators_ternary_and_short_circuit() {
        let cases: &[(&str, i64)] = &[
            ("1 + 2 * 3", 7),
            ("(1 + 2) * 3", 9),
            ("20 / 3", 6),
            ("20 % 3", 2),
            ("10 - 3 - 2", 5),
            ("1 << 4", 16),
            ("32 >> 2", 8),
            ("1 << 4 | 3 & 1", 17),
            ("~0", -1),
            ("!0", 1),
            ("!5", 0),
            ("-5 + 2", -3),
            ("-(2 + 3) * -2", 10),
            ("2 < 3", 1),
            ("3 <= 2", 0),
            ("3 <= 3", 1),
            ("4 == 4", 1),
            ("4 != 5", 1),
            ("3 > 4", 0),
            ("4 >= 4", 1),
            ("0 && 1", 0),
            ("1 && 2", 1),
            ("0 || 0", 0),
            ("0 || 3", 1),
            ("0 && (1 / 0)", 0),
            ("1 || (1 / 0)", 1),
            ("1 ? 10 : 20", 10),
            ("0 ? 10 : 20", 20),
            ("0 ? (1 / 0) : 7", 7),
            ("1 ? 2 : 3 ? 4 : 5", 2),
            ("0 ? 2 : 1 ? 4 : 5", 4),
            ("1 + 2 == 3 ? 4 + 1 : 0", 5),
        ];
        for &(expr, expected) in cases {
            let actual = eval_int(expr).unwrap_or_else(|err| panic!("eval {expr:?}: {err}"));
            assert_eq!(actual, expected, "expression {expr:?}");
        }
        let error = eval_int("1 / 0").expect_err("divide by zero");
        assert!(
            error.message.contains("divide by zero"),
            "message was {}",
            error.message
        );
        let error = eval_int("5 % 0").expect_err("modulo by zero");
        assert!(
            error.message.contains("divide by zero"),
            "message was {}",
            error.message
        );
        assert!(eval_int("1 +").is_err(), "trailing operator error");
        assert!(eval_int("(1 + 2").is_err(), "unclosed paren error");
        assert!(eval_int("1 + 2)").is_err(), "extra paren error");
    }

    #[test]
    fn float_evaluator_and_defined_handling() {
        let cases: &[(&str, f32)] = &[
            ("1.5 + 2.25", 3.75),
            ("3.0 / 2", 1.5),
            ("2 * 3.5 - 1", 6.0),
            ("0.5 + 0.25 * 4", 1.5),
            ("1 < 2", 1.0),
            ("0.0 ? (1.0 / 0.0) : 2.5", 2.5),
            ("1.0 || (1.0 / 0.0)", 1.0),
        ];
        for &(expr, expected) in cases {
            let actual = eval_float(expr).unwrap_or_else(|err| panic!("eval {expr:?}: {err}"));
            assert!((actual - expected).abs() < 0.0001, "expression {expr:?}");
        }
        assert!(eval_float("3 & 1").is_err(), "bitwise rejected for float");
        let error = eval_float("1.0 / 0.0").expect_err("float division by zero");
        assert!(
            error.message.contains("divide by zero"),
            "message was {}",
            error.message
        );

        let mut pc = Precompiler::new();
        pc.add_global_define("X 1").expect("add global define");
        let handle = pc
            .load_source_memory("defined_eval", b"defined(X) ? 5 : 6")
            .expect("load");
        assert_eq!(
            pc.evaluate(handle).expect("evaluate defined true"),
            5,
            "defined true"
        );
        assert!(pc.remove_global_define("X"), "removed global define");
        assert!(
            !pc.remove_global_define("X"),
            "removing again returns false"
        );
        let handle = pc
            .load_source_memory("defined_eval_false", b"defined(X) ? 5 : 6")
            .expect("load");
        assert_eq!(
            pc.evaluate(handle).expect("evaluate defined false"),
            6,
            "defined false"
        );

        pc.add_global_define("#define VAL 4")
            .expect("hash define global");
        let handle = pc
            .load_source_memory("global_expand", b"VAL * 3")
            .expect("load");
        assert_eq!(
            pc.evaluate(handle).expect("evaluate global"),
            12,
            "global macro expanded"
        );
        pc.remove_all_global_defines();
        let handle = pc
            .load_source_memory("global_gone", b"defined(VAL)")
            .expect("load");
        assert_eq!(
            pc.evaluate(handle).expect("evaluate after clear"),
            0,
            "global cleared"
        );
    }

    #[test]
    fn dollar_and_hash_eval_directives_emit_tokens() {
        let text = "\
#define X 4
$evalint(X * 2 + 1)
$evalfloat(1.5 + 0.25)
#eval (2 + 3) * 4
#evalfloat 1 / 2
$evalint(-5)
";
        let (_pc, _handle, tokens) =
            script_tokens("eval_directives", text).expect("eval directives");
        assert_eq!(
            strings(&tokens),
            vec!["9", "1.75", "20", "0.50", "-", "5"],
            "eval result tokens"
        );
        assert_eq!(tokens[0].kind, TokenType::Number, "evalint number kind");
        assert_eq!(tokens[0].int_value, 9, "evalint value");
        assert_ne!(tokens[0].subtype & TT_INTEGER, 0, "evalint subtype");
        assert_ne!(tokens[1].subtype & TT_FLOAT, 0, "evalfloat subtype");
        assert!(
            (tokens[1].float_value - 1.75).abs() < 0.001,
            "evalfloat value"
        );
        assert!(
            (tokens[3].float_value - 0.5).abs() < 0.001,
            "hash evalfloat value"
        );
        assert!(tokens[4].is_punctuation(P_SUB), "negative sign token");
        assert_eq!(tokens[5].int_value, 5, "negative magnitude");

        let mut pc = Precompiler::new();
        let handle = pc
            .load_source_memory("dollar_fn", b"((2 + 5) * 3)")
            .expect("load");
        assert_eq!(
            pc.dollar_evaluate(handle).expect("dollar eval"),
            21,
            "dollar_evaluate"
        );
        let handle = pc
            .load_source_memory("dollar_float_fn", b"(1.5 + 2.5)")
            .expect("load");
        let value = pc.dollar_evaluate_float(handle).expect("dollar eval float");
        assert!((value - 4.0).abs() < 0.0001, "dollar_evaluate_float");
        let handle = pc.load_source_memory("dollar_bad", b"1 + 2").expect("load");
        assert!(pc.dollar_evaluate(handle).is_err(), "missing leading paren");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one test exercises all non-conditional preprocessor directives and their errors"
    )]
    fn directives_undef_pragma_error_line_and_unknown() {
        let (pc, _handle, tokens) = script_tokens("pragma", "#pragma todo\nok\n").expect("pragma");
        assert_eq!(strings(&tokens), vec!["ok"], "pragma skipped");
        assert!(
            pc.diagnostics().iter().any(|diag| {
                diag.level == DiagnosticLevel::Warning
                    && diag.message.contains("#pragma directive not supported")
            }),
            "pragma warning"
        );

        let (pc, _handle, tokens) = script_tokens(
            "redefine",
            "#define FOO 1\n#define FOO 2\nFOO\n#undef FOO\n#ifdef FOO\nbad\n#else\nok\n#endif\n",
        )
        .expect("redefine");
        assert_eq!(strings(&tokens), vec!["2", "ok"], "redefine and undef");
        assert!(
            pc.diagnostics().iter().any(|diag| {
                diag.level == DiagnosticLevel::Warning
                    && diag.message.contains("redefinition of FOO")
            }),
            "redefinition warning"
        );

        let mut pc = Precompiler::new();
        let handle = pc
            .load_source_memory("undef_fixed", b"#undef __LINE__\n__LINE__\n")
            .expect("load");
        let tokens = read_all(&mut pc, handle).expect("undef fixed");
        assert_eq!(strings(&tokens), vec!["2"], "fixed define survives undef");
        assert!(
            pc.diagnostics().iter().any(|diag| {
                diag.level == DiagnosticLevel::Warning
                    && diag.message.contains("can't undef __LINE__")
            }),
            "fixed undef warning"
        );

        let handle = pc
            .load_source_memory("redefine_fixed", b"#define __LINE__ 5\n")
            .expect("load");
        let error = pc.read_token(handle).expect_err("fixed redefine error");
        assert!(
            error.message.contains("can't redefine __LINE__"),
            "message was {}",
            error.message
        );

        let handle = pc
            .load_source_memory("error_directive", b"#error boom\n")
            .expect("load");
        let error = pc.read_token(handle).expect_err("#error directive error");
        assert!(
            error.message.contains("#error directive: boom"),
            "message was {}",
            error.message
        );

        let handle = pc
            .load_source_memory("error_skipped", b"#if 0\n#error hidden\n#endif\nok\n")
            .expect("load");
        assert_eq!(
            strings(&read_all(&mut pc, handle).expect("skipped error")),
            vec!["ok"],
            "skipped #error ignored"
        );

        let handle = pc
            .load_source_memory("line_directive", b"#line 10\n")
            .expect("load");
        let error = pc.read_token(handle).expect_err("#line error");
        assert!(
            error.message.contains("#line directive not supported"),
            "message was {}",
            error.message
        );

        let handle = pc
            .load_source_memory("unknown_directive", b"#bogus\n")
            .expect("load");
        let error = pc.read_token(handle).expect_err("unknown directive error");
        assert!(
            error
                .message
                .contains("unknown precompiler directive bogus"),
            "message was {}",
            error.message
        );

        let handle = pc
            .load_source_memory("unknown_dollar", b"$bogus\n")
            .expect("load");
        let error = pc
            .read_token(handle)
            .expect_err("unknown dollar directive error");
        assert!(
            error
                .message
                .contains("unknown precompiler directive bogus"),
            "message was {}",
            error.message
        );

        let handle = pc.load_source_memory("hash_eof", b"#").expect("load");
        let error = pc.read_token(handle).expect_err("hash without name");
        assert!(
            error.message.contains("found # without name"),
            "message was {}",
            error.message
        );
    }

    #[test]
    fn builtin_defines_line_file_date_time() {
        let mut pc = Precompiler::new();
        let handle = pc
            .load_source_memory(
                "builtin.q3",
                b"__LINE__ __FILE__\n__LINE__ __DATE__ __TIME__\n",
            )
            .expect("load");
        let tokens = read_all(&mut pc, handle).expect("builtins");
        assert_eq!(tokens.len(), 5, "builtin token count");
        assert_eq!(tokens[0].kind, TokenType::Number, "line number kind");
        assert_eq!(tokens[0].string, "1", "first line number");
        assert_eq!(tokens[0].int_value, 1, "first line value");
        assert_eq!(tokens[1].kind, TokenType::Name, "file token kind");
        assert_eq!(tokens[1].string, "builtin.q3", "file name");
        assert_eq!(tokens[2].string, "2", "second line number");
        assert!(tokens[3].string.starts_with('"'), "date quoted");
        assert!(tokens[3].string.ends_with('"'), "date closing quote");
        assert!(tokens[4].string.starts_with('"'), "time quoted");
        assert!(tokens[4].string.ends_with('"'), "time closing quote");

        let (pc, _handle, tokens) = script_tokens(
            "builtin_check",
            "#ifdef __LINE__\nline_ok\n#endif\n#ifdef __DATE__\ndate_ok\n#endif\n#ifdef __TIME__\ntime_ok\n#endif\n#ifdef __FILE__\nfile_ok\n#endif\n",
        )
        .expect("builtin checks");
        assert_eq!(
            strings(&tokens),
            vec!["line_ok", "date_ok", "time_ok", "file_ok"],
            "builtin conditionals"
        );
        assert!(pc.diagnostics().is_empty(), "no diagnostics");
    }

    #[test]
    fn include_from_filesystem_with_include_path_and_relative_dir() {
        let dir = temp_test_dir("include_fs");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).expect("create sub");
        fs::write(dir.join("inc.h"), b"#define INC 7\ninc_tok INC\n").expect("write inc");
        fs::write(sub.join("local.h"), b"local_tok\n").expect("write local");
        let main_path = sub.join("main.txt");
        fs::write(
            &main_path,
            b"#include \"inc.h\"\n#include <sub/local.h>\n#if INC == 7\nmain_ok\n#endif\n",
        )
        .expect("write main");

        let mut pc = Precompiler::new();
        pc.set_include_path(&dir);
        let handle = pc.load_source_file(&main_path).expect("load main");
        let tokens = read_all(&mut pc, handle).expect("include fs");
        assert_eq!(
            strings(&tokens),
            vec!["inc_tok", "7", "local_tok", "main_ok"],
            "filesystem include tokens"
        );

        // Memory source with include path + angle include.
        let handle = pc
            .load_source_memory(
                "memory_main",
                b"#include <inc.h>\n#include \"sub/local.h\"\nmem_ok\n",
            )
            .expect("load memory main");
        let tokens = read_all(&mut pc, handle).expect("include memory with path");
        assert_eq!(
            strings(&tokens),
            vec!["inc_tok", "7", "local_tok", "mem_ok"],
            "memory include tokens"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn include_from_virtual_loader_and_include_errors() {
        let mut pc = Precompiler::new();
        pc.set_loader(|path| match path {
            "virtual/inc.h" => Some(b"#define V 9\nv_tok V\n".to_vec()),
            "angle.h" => Some(b"angle_tok\n".to_vec()),
            "loop.h" => Some(b"#include \"loop.h\"\n".to_vec()),
            _ => None,
        });
        let handle = pc
            .load_source_memory(
                "main",
                b"#include \"virtual/inc.h\"\n#include <angle.h>\nafter\n",
            )
            .expect("load main");
        let tokens = read_all(&mut pc, handle).expect("virtual includes");
        assert_eq!(
            strings(&tokens),
            vec!["v_tok", "9", "angle_tok", "after"],
            "virtual include tokens"
        );

        let handle = pc
            .load_source_memory("loop_main", b"#include \"loop.h\"\n")
            .expect("load loop main");
        let error = pc.read_token(handle).expect_err("recursive include error");
        assert!(
            error.message.contains("recursively included"),
            "message was {}",
            error.message
        );

        let handle = pc
            .load_source_memory("missing_main", b"#include \"missing.h\"\n")
            .expect("load missing main");
        let error = pc.read_token(handle).expect_err("missing include error");
        assert!(
            error.message.contains("not found"),
            "message was {}",
            error.message
        );

        let handle = pc
            .load_source_memory("no_name", b"#include\n")
            .expect("load no name");
        let error = pc.read_token(handle).expect_err("include without name");
        assert!(
            error.message.contains("#include without file name"),
            "message was {}",
            error.message
        );

        let handle = pc
            .load_source_memory("empty_angle", b"#include <>\n")
            .expect("load empty angle");
        let error = pc.read_token(handle).expect_err("empty angle include");
        assert!(
            error
                .message
                .contains("#include without file name between < >"),
            "message was {}",
            error.message
        );

        let missing_path =
            std::env::temp_dir().join(format!("ioq3_precomp_missing_{}.txt", std::process::id()));
        assert!(
            pc.load_source_file(&missing_path).is_err(),
            "missing source file error"
        );
    }

    #[test]
    fn token_helpers_expect_check_unread_and_skip() {
        let mut pc = Precompiler::new();
        let handle = pc
            .load_source_memory("api", b"alpha { \"str\" 123 } tail")
            .expect("load api");
        assert!(
            pc.expect_token_string(handle, "alpha").is_ok(),
            "expect alpha"
        );
        assert!(pc.expect_token_string(handle, "{").is_ok(), "expect brace");
        let text = pc
            .expect_token_type(handle, TokenType::String, 0)
            .expect("expect string");
        assert_eq!(text.string, "\"str\"", "string token");
        let number = pc
            .expect_token_type(handle, TokenType::Number, TT_INTEGER)
            .expect("expect number");
        assert_eq!(number.int_value, 123, "number token value");
        assert!(pc.check_token_string(handle, "}"), "check brace succeeds");
        assert!(pc.check_token_string(handle, "tail"), "check tail succeeds");
        assert!(!pc.check_token_string(handle, "tail"), "EOF check false");

        let handle = pc
            .load_source_memory("api2", b"one two three four")
            .expect("load api2");
        let first = pc.expect_any_token(handle).expect("one");
        assert_eq!(first.string, "one", "first token");
        assert!(!pc.check_token_string(handle, "nope"), "check mismatch");
        let second = pc.expect_any_token(handle).expect("two after unread");
        assert_eq!(second.string, "two", "mismatched token was unread");
        pc.unread_token(handle, second);
        let again = pc.expect_any_token(handle).expect("two unread token");
        assert_eq!(again.string, "two", "unread token replayed");
        assert!(pc.unread_last_token(handle), "unread last token");
        let replay = pc.expect_any_token(handle).expect("last token replay");
        assert_eq!(replay.string, "two", "last token replayed");
        assert!(
            pc.check_token_type(handle, TokenType::Number, 0).is_none(),
            "check type mismatch for name"
        );
        assert!(
            pc.skip_until_string(handle, "four").expect("skip to four"),
            "skip until string"
        );
        assert!(
            pc.read_token(handle).expect("read EOF").is_none(),
            "EOF after skip"
        );
        assert!(
            !pc.skip_until_string(handle, "four").expect("skip EOF"),
            "skip at EOF returns false"
        );

        assert!(
            pc.expect_token_string(handle, "missing").is_err(),
            "expect at EOF errors"
        );
        assert!(
            pc.expect_any_token(handle).is_err(),
            "expect any at EOF errors"
        );

        let handle = pc
            .load_source_memory("api3", b"\"str\"")
            .expect("load api3");
        assert!(
            pc.expect_token_type(handle, TokenType::Name, 0).is_err(),
            "wrong type errors"
        );
        let handle = pc.load_source_memory("api4", b"name").expect("load api4");
        assert!(
            pc.expect_token_type(handle, TokenType::Number, 0).is_err(),
            "wrong number type errors"
        );

        assert!(pc.free_source(handle), "free source");
        assert!(!pc.free_source(handle), "free same source again false");
        assert!(pc.read_token(handle).is_err(), "read freed source errors");
        assert_eq!(
            pc.source_file_and_line(handle),
            None,
            "freed source location none"
        );
    }

    #[test]
    fn custom_punctuations_work() {
        let mut pc = Precompiler::new();
        pc.set_punctuations(vec![Punctuation::new("@@", 777)]);
        let handle = pc.load_source_memory("punct", b"@@ x @@").expect("load");
        let tokens = read_all(&mut pc, handle).expect("custom punct");
        assert_eq!(tokens.len(), 3, "custom punctuation token count");
        assert!(tokens[0].is_punctuation(777), "custom punctuation id");
        assert_eq!(tokens[0].string, "@@", "custom punctuation text");
        assert_eq!(tokens[1].string, "x", "name between punctuation");
        assert!(tokens[2].is_punctuation(777), "second custom punctuation");
        pc.reset_punctuations();
        let handle = pc
            .load_source_memory("punct2", b"#if 1\nok\n#endif\n")
            .expect("load2");
        assert_eq!(
            strings(&read_all(&mut pc, handle).expect("default punct")),
            vec!["ok"],
            "default resumed"
        );
    }

    #[test]
    fn global_define_list_and_diagnostics_management() {
        let mut pc = Precompiler::new();
        pc.add_global_define("ONE 1").expect("global one");
        pc.add_global_define("ADD(a, b) ((a) + (b))")
            .expect("global function macro");
        let handle = pc
            .load_source_memory("globals", b"#if ONE == 1\nADD(2, 3)\n#endif\n")
            .expect("load");
        let tokens = read_all(&mut pc, handle).expect("globals expand");
        assert_eq!(
            strings(&tokens),
            vec!["(", "(", "2", ")", "+", "(", "3", ")", ")"],
            "global macros used"
        );
        assert!(
            pc.add_global_define("(bad)").is_err(),
            "invalid global define rejected"
        );
        assert!(!pc.diagnostics().is_empty(), "diagnostics recorded");
        pc.clear_diagnostics();
        assert!(pc.diagnostics().is_empty(), "diagnostics cleared");
        pc.take_diagnostics();
        assert!(
            pc.add_global_define("").is_err(),
            "empty global define rejected"
        );
        let taken = pc.take_diagnostics();
        assert!(!taken.is_empty(), "take diagnostics returns entries");
        assert!(pc.diagnostics().is_empty(), "take clears diagnostics");
    }

    #[test]
    fn quake_c_macro_helpers() {
        let mut number = Token::new(TokenType::Number, 1, 0);
        number.string = "1".to_string();
        assert!(
            builtin_function(Some(&number)),
            "number triggers builtin function"
        );
        let mut name = Token::new(TokenType::Name, 1, 0);
        name.string = "evalint".to_string();
        assert!(!quake_c_macro(Some(&name)), "evalint is a dollar directive");
        name.string = "other".to_string();
        assert!(quake_c_macro(Some(&name)), "other name is a macro");
        assert!(quake_c_macro(None), "EOF is a macro");
    }
}
