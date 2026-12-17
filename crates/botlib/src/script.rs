//! Bot library script tokenizer, ported from `code/botlib/l_script.c`.
//!
//! The module reuses [`crate::precomp`] token, punctuation, flag, and
//! diagnostic types so `l_script` and `l_precomp` stay consistent. All script
//! cursor state is owned by [`Script`]; no raw pointers or heap pools are used.
//!
//! Base folder note: the C implementation keeps a process-global `basefolder`
//! string set by `PS_SetBaseFolder`. This port stores a `base_folder` on each
//! [`Script`] (with [`Script::set_base_folder`]) and also exposes the global
//! helper [`ps_set_base_folder`] used by [`Script::load_file`] for C-style
//! compatibility. [`Script::load_file_with_base`] avoids global state entirely.
//!
//! Character literals (`'x'`) are tokenized through the string reader in
//! `PS_ReadToken` exactly like the C implementation. [`Script::ps_read_literal`]
//! is also provided as the faithful safe port of the (unused-by-`PS_ReadToken`)
//! `PS_ReadLiteral` helper.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub use crate::precomp::{
    Diagnostic, DiagnosticLevel, P_ADD, P_ADD_ASSIGN, P_ASSIGN, P_BACKSLASH, P_BIN_AND,
    P_BIN_AND_ASSIGN, P_BIN_NOT, P_BIN_OR, P_BIN_OR_ASSIGN, P_BIN_XOR, P_BIN_XOR_ASSIGN,
    P_BRACECLOSE, P_BRACEOPEN, P_COLON, P_COMMA, P_CPP1, P_CPP2, P_DEC, P_DIV, P_DIV_ASSIGN,
    P_DOLLAR, P_INC, P_LOGIC_AND, P_LOGIC_EQ, P_LOGIC_GEQ, P_LOGIC_GREATER, P_LOGIC_LEQ,
    P_LOGIC_LESS, P_LOGIC_NOT, P_LOGIC_OR, P_LOGIC_UNEQ, P_LSHIFT, P_LSHIFT_ASSIGN, P_MOD,
    P_MOD_ASSIGN, P_MUL, P_MUL_ASSIGN, P_PARENTHESESCLOSE, P_PARENTHESESOPEN, P_PARMS,
    P_POINTERREF, P_PRECOMP, P_PRECOMPMERGE, P_QUESTIONMARK, P_REF, P_RSHIFT, P_RSHIFT_ASSIGN,
    P_SEMICOLON, P_SQBRACKETCLOSE, P_SQBRACKETOPEN, P_SUB, P_SUB_ASSIGN, Punctuation,
    SCFL_NOBINARYNUMBERS, SCFL_NOERRORS, SCFL_NONUMBERVALUES, SCFL_NOSTRINGESCAPECHARS,
    SCFL_NOSTRINGWHITESPACES, SCFL_NOWARNINGS, SCFL_PRIMITIVE, TT_BINARY, TT_DECIMAL, TT_FLOAT,
    TT_HEX, TT_INTEGER, TT_LITERAL, TT_LONG, TT_NAME, TT_NUMBER, TT_OCTAL, TT_PUNCTUATION,
    TT_STRING, TT_UNSIGNED, Token, TokenType, default_punctuations,
};

const MAX_TOKEN: usize = crate::precomp::MAX_TOKEN;

static BASE_FOLDER: Mutex<String> = Mutex::new(String::new());

/// `PS_SetBaseFolder`: set the process-wide base folder used by
/// [`Script::load_file`] for relative paths.
pub fn ps_set_base_folder(path: impl Into<String>) {
    if let Ok(mut guard) = BASE_FOLDER.lock() {
        *guard = path.into();
    }
}

/// Current process-wide base folder (empty when unset).
#[must_use]
pub fn ps_get_base_folder() -> String {
    BASE_FOLDER
        .lock()
        .map_or_else(|_| String::new(), |guard| guard.clone())
}

/// Error returned by script loading and tokenization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptError {
    /// File name associated with the error.
    pub filename: String,
    /// Line number associated with the error.
    pub line: u32,
    /// Human-readable error message.
    pub message: String,
}

impl ScriptError {
    fn new(filename: impl Into<String>, line: u32, message: impl Into<String>) -> Self {
        Self {
            filename: filename.into(),
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for ScriptError {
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

impl std::error::Error for ScriptError {}

/// Punctuation lookup table sorted longest-first per first byte, like
/// `PS_CreatePunctuationTable`.
#[derive(Clone, Debug)]
pub struct PunctuationTable {
    buckets: Vec<Vec<Punctuation>>,
}

impl PunctuationTable {
    /// Build a punctuation table from `punctuations`.
    #[must_use]
    pub fn new(punctuations: &[Punctuation]) -> Self {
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

    /// Find the next punctuation matching the bytes at `pos` (longest match
    /// first, preserving table order among equal lengths).
    #[must_use]
    pub fn find(&self, bytes: &[u8], pos: usize) -> Option<&Punctuation> {
        let first = *bytes.get(pos)?;
        self.buckets
            .get(usize::from(first))?
            .iter()
            .find(|punctuation| bytes[pos..].starts_with(punctuation.p.as_bytes()))
    }
}

/// `PS_CreatePunctuationTable`: build a punctuation lookup table.
#[must_use]
pub fn ps_create_punctuation_table(punctuations: &[Punctuation]) -> PunctuationTable {
    PunctuationTable::new(punctuations)
}

fn new_token(kind: TokenType, line: u32, lines_crossed: u32) -> Token {
    Token {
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

/// `StripDoubleQuotes`: remove one leading and trailing `"` from `text`.
#[must_use]
pub fn strip_double_quotes(text: &str) -> String {
    strip_quotes(text, '"')
}

/// `StripSingleQuotes`: remove one leading and trailing `'` from `text`.
#[must_use]
pub fn strip_single_quotes(text: &str) -> String {
    strip_quotes(text, '\'')
}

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

/// `FileLength`: return the size of a file in bytes.
///
/// # Errors
///
/// Returns an error when the file metadata cannot be read.
pub fn file_length(path: impl AsRef<Path>) -> Result<u64, ScriptError> {
    let path = path.as_ref();
    fs::metadata(path)
        .map(|metadata| metadata.len())
        .map_err(|error| {
            let name = path.to_string_lossy().into_owned();
            ScriptError::new(name.clone(), 0, format!("file {name} not found: {error}"))
        })
}

fn hex_digit(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some(u32::from(byte - b'0')),
        b'a'..=b'f' => Some(u32::from(byte - b'a') + 10),
        b'A'..=b'F' => Some(u32::from(byte - b'A') + 10),
        _ => None,
    }
}

fn u64_to_f32(value: u64) -> f32 {
    value.to_string().parse::<f32>().unwrap_or(0.0)
}

/// `NumberValue`: decode a number token's text according to its subtype.
///
/// Returns `(int_value, float_value)`. Mirrors the C accumulation semantics,
/// including wrapping integer arithmetic and decimal-digit float accumulation.
#[must_use]
pub fn number_value(text: &str, subtype: i32) -> (u64, f32) {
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

fn token_type_name(token_type: TokenType) -> &'static str {
    match token_type {
        TokenType::String => "string",
        TokenType::Literal => "literal",
        TokenType::Number => "number",
        TokenType::Name => "name",
        TokenType::Punctuation => "punctuation",
    }
}

/// A loaded botlib script and its tokenizer state (`script_t` in `l_script.h`).
#[derive(Debug)]
pub struct Script {
    filename: String,
    bytes: Vec<u8>,
    pos: usize,
    last_pos: usize,
    whitespace_start: usize,
    whitespace_end: usize,
    line: u32,
    last_line: u32,
    flags: i32,
    punctuations: Vec<Punctuation>,
    punctuation_table: PunctuationTable,
    pending: Option<Token>,
    last_token: Option<Token>,
    base_folder: PathBuf,
    diagnostics: Vec<Diagnostic>,
}

impl Script {
    /// `LoadScriptMemory`: create a script tokenizer from an in-memory buffer.
    ///
    /// A NUL byte terminates the script buffer like the C string tokenizer.
    ///
    /// # Errors
    ///
    /// Returns an error if the name is invalid (currently infallible for valid
    /// owned strings; kept as `Result` for symmetry with
    /// [`Script::load_file`]).
    pub fn load_memory(
        name: impl Into<String>,
        bytes: impl AsRef<[u8]>,
    ) -> Result<Self, ScriptError> {
        let filename = name.into();
        let base_folder = PathBuf::from(ps_get_base_folder());
        Ok(Self::from_loaded(filename, bytes.as_ref(), base_folder))
    }

    /// `LoadScriptFile`: load a script from the filesystem, honoring any
    /// process-wide base folder set with [`ps_set_base_folder`].
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read.
    pub fn load_file(path: impl AsRef<Path>) -> Result<Self, ScriptError> {
        let base_folder = PathBuf::from(ps_get_base_folder());
        Self::load_file_with_base(base_folder, path)
    }

    /// Load a script from a file relative to an explicit base folder.
    ///
    /// Absolute paths ignore the base folder.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read.
    pub fn load_file_with_base(
        base_folder: impl AsRef<Path>,
        path: impl AsRef<Path>,
    ) -> Result<Self, ScriptError> {
        let base_folder = base_folder.as_ref();
        let path = path.as_ref();
        let filename = path.to_string_lossy().into_owned();
        let resolved = if base_folder.as_os_str().is_empty() || path.is_absolute() {
            path.to_path_buf()
        } else {
            base_folder.join(path)
        };
        let bytes = fs::read(&resolved).map_err(|error| {
            ScriptError::new(
                filename.clone(),
                0,
                format!("file {filename} not found: {error}"),
            )
        })?;
        Ok(Self::from_loaded(
            filename,
            &bytes,
            base_folder.to_path_buf(),
        ))
    }

    fn from_loaded(filename: String, bytes: &[u8], base_folder: PathBuf) -> Self {
        let mut data = bytes.to_vec();
        if let Some(nul) = data.iter().position(|&byte| byte == 0) {
            data.truncate(nul);
        }
        let punctuations = default_punctuations();
        let punctuation_table = PunctuationTable::new(&punctuations);
        Self {
            filename,
            bytes: data,
            pos: 0,
            last_pos: 0,
            whitespace_start: 0,
            whitespace_end: 0,
            line: 1,
            last_line: 1,
            flags: 0,
            punctuations,
            punctuation_table,
            pending: None,
            last_token: None,
            base_folder,
            diagnostics: Vec::new(),
        }
    }

    /// Initial script file name.
    #[must_use]
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// Script byte length.
    #[must_use]
    pub fn length(&self) -> usize {
        self.bytes.len()
    }

    /// Current cursor position.
    #[must_use]
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Current line number (1-based).
    #[must_use]
    pub fn line(&self) -> u32 {
        self.line
    }

    /// Line number saved at the start of the last token read.
    #[must_use]
    pub fn last_line(&self) -> u32 {
        self.last_line
    }

    /// Script flags (`SCFL_*`).
    #[must_use]
    pub fn flags(&self) -> i32 {
        self.flags
    }

    /// Current punctuation table.
    #[must_use]
    pub fn punctuations(&self) -> &[Punctuation] {
        &self.punctuations
    }

    /// Underlying script bytes.
    #[must_use]
    pub fn source_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Current per-script base folder.
    #[must_use]
    pub fn base_folder(&self) -> &Path {
        &self.base_folder
    }

    /// Set this script's base folder (does not affect the process-wide helper).
    pub fn set_base_folder(&mut self, path: impl Into<PathBuf>) {
        self.base_folder = path.into();
    }

    /// Diagnostics emitted so far.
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

    fn push_diag(&mut self, level: DiagnosticLevel, line: u32, message: impl Into<String>) {
        if level == DiagnosticLevel::Error && self.flags & SCFL_NOERRORS != 0 {
            return;
        }
        if level == DiagnosticLevel::Warning && self.flags & SCFL_NOWARNINGS != 0 {
            return;
        }
        self.diagnostics.push(Diagnostic {
            level,
            filename: self.filename.clone(),
            line,
            message: message.into(),
        });
    }

    fn error_at(&mut self, line: u32, message: impl Into<String>) -> ScriptError {
        let message = message.into();
        self.push_diag(DiagnosticLevel::Error, line, message.clone());
        ScriptError::new(self.filename.clone(), line, message)
    }

    fn error(&mut self, message: impl Into<String>) -> ScriptError {
        let line = self.line;
        self.error_at(line, message)
    }

    fn warn(&mut self, message: impl Into<String>) {
        let line = self.line;
        self.push_diag(DiagnosticLevel::Warning, line, message);
    }

    /// `SetScriptFlags`.
    pub fn set_script_flags(&mut self, flags: i32) {
        self.flags = flags;
    }

    /// `GetScriptFlags`.
    #[must_use]
    pub fn get_script_flags(&self) -> i32 {
        self.flags
    }

    /// `SetScriptPunctuations`: replace the punctuation table.
    pub fn set_script_punctuations(&mut self, punctuations: impl AsRef<[Punctuation]>) {
        let punctuations = punctuations.as_ref();
        self.punctuations = punctuations.to_vec();
        self.punctuation_table = PunctuationTable::new(punctuations);
    }

    /// `PS_CreatePunctuationTable`: rebuild the lookup table and install
    /// `punctuations` as the active punctuation table.
    pub fn ps_create_punctuation_table(&mut self, punctuations: &[Punctuation]) {
        self.set_script_punctuations(punctuations);
    }

    /// Restore the default C/C++ punctuation table.
    pub fn reset_punctuations(&mut self) {
        self.punctuations = default_punctuations();
        self.punctuation_table = PunctuationTable::new(&self.punctuations);
    }

    /// `PunctuationFromNum`: map a punctuation id to its text.
    #[must_use]
    pub fn punctuation_from_num(&self, num: i32) -> &str {
        self.punctuations
            .iter()
            .find(|punctuation| punctuation.n == num)
            .map_or("unknown punctuation", |punctuation| punctuation.p.as_str())
    }

    /// `ResetScript`: rewind the script cursor and clear token state.
    ///
    /// Flags, punctuation table, base folder, filename, and diagnostics are
    /// preserved.
    pub fn reset(&mut self) {
        self.pos = 0;
        self.last_pos = 0;
        self.whitespace_start = 0;
        self.whitespace_end = 0;
        self.line = 1;
        self.last_line = 1;
        self.pending = None;
        self.last_token = None;
    }

    /// `EndOfScript`: whether the cursor has reached the end of the buffer.
    #[must_use]
    pub fn end_of_script(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// `NumLinesCrossed`: lines crossed between the previous token start and
    /// the current line.
    #[must_use]
    pub fn num_lines_crossed(&self) -> u32 {
        self.line.saturating_sub(self.last_line)
    }

    /// `PS_ReadWhiteSpace`: skip whitespace and C/C++ comments.
    ///
    /// Returns `Ok(true)` when a non-whitespace character is available,
    /// `Ok(false)` at end of script.
    ///
    /// # Errors
    ///
    /// Returns an error on an unterminated block comment.
    pub fn ps_read_white_space(&mut self) -> Result<bool, ScriptError> {
        loop {
            while let Some(byte) = self.bytes.get(self.pos).copied() {
                if byte > b' ' {
                    break;
                }
                if byte == b'\n' {
                    self.line = self.line.saturating_add(1);
                }
                self.pos += 1;
            }
            if self.pos >= self.bytes.len() {
                return Ok(false);
            }
            if self.bytes.get(self.pos) == Some(&b'/') {
                match self.bytes.get(self.pos + 1).copied() {
                    Some(b'/') => {
                        self.pos += 2;
                        while let Some(byte) = self.bytes.get(self.pos).copied() {
                            if byte == b'\n' {
                                break;
                            }
                            self.pos += 1;
                        }
                        if self.bytes.get(self.pos) == Some(&b'\n') {
                            self.line = self.line.saturating_add(1);
                            self.pos += 1;
                        }
                        continue;
                    }
                    Some(b'*') => {
                        let start_line = self.line;
                        self.pos += 2;
                        loop {
                            let Some(byte) = self.bytes.get(self.pos).copied() else {
                                return Err(self.error_at(start_line, "unterminated comment"));
                            };
                            if byte == b'\n' {
                                self.line = self.line.saturating_add(1);
                            }
                            if byte == b'*' && self.bytes.get(self.pos + 1) == Some(&b'/') {
                                self.pos += 2;
                                break;
                            }
                            self.pos += 1;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            return Ok(true);
        }
    }

    /// `PS_ReadEscapeCharacter`: decode the escape sequence at the current
    /// cursor (positioned on `\`) and return the resulting byte.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown escape character.
    pub fn ps_read_escape_character(&mut self) -> Result<u8, ScriptError> {
        self.pos += 1;
        let Some(escaped) = self.bytes.get(self.pos).copied() else {
            return Err(self.error("unknown escape char"));
        };
        let byte = match escaped {
            b'\\' => {
                self.pos += 1;
                b'\\'
            }
            b'n' => {
                self.pos += 1;
                b'\n'
            }
            b'r' => {
                self.pos += 1;
                b'\r'
            }
            b't' => {
                self.pos += 1;
                b'\t'
            }
            b'v' => {
                self.pos += 1;
                0x0b
            }
            b'b' => {
                self.pos += 1;
                0x08
            }
            b'f' => {
                self.pos += 1;
                0x0c
            }
            b'a' => {
                self.pos += 1;
                0x07
            }
            b'\'' => {
                self.pos += 1;
                b'\''
            }
            b'"' => {
                self.pos += 1;
                b'"'
            }
            b'?' => {
                self.pos += 1;
                b'?'
            }
            b'x' => {
                self.pos += 1;
                let mut value: u32 = 0;
                while let Some(digit) = self.bytes.get(self.pos).copied().and_then(hex_digit) {
                    value = (value << 4) + digit;
                    self.pos += 1;
                }
                if value > 0xFF {
                    self.warn("too large value in escape character");
                    value = 0xFF;
                }
                u8::try_from(value).unwrap_or(u8::MAX)
            }
            b'0'..=b'9' => {
                let mut value: u32 = 0;
                while let Some(digit) = self.bytes.get(self.pos).copied() {
                    if !digit.is_ascii_digit() {
                        break;
                    }
                    value = value
                        .saturating_mul(10)
                        .saturating_add(u32::from(digit - b'0'));
                    self.pos += 1;
                }
                if value > 0xFF {
                    self.warn("too large value in escape character");
                    value = 0xFF;
                }
                u8::try_from(value).unwrap_or(u8::MAX)
            }
            _ => {
                return Err(self.error("unknown escape char"));
            }
        };
        Ok(byte)
    }

    fn read_string_into(&mut self, quote: u8, token: &mut Token) -> Result<(), ScriptError> {
        token.kind = if quote == b'"' {
            TokenType::String
        } else {
            TokenType::Literal
        };
        let mut out = Vec::new();
        out.push(quote);
        self.pos += 1;
        loop {
            if out.len() >= MAX_TOKEN - 2 {
                return Err(self.error(format!("string longer than MAX_TOKEN = {MAX_TOKEN}")));
            }
            let Some(byte) = self.bytes.get(self.pos).copied() else {
                return Err(self.error("missing trailing quote"));
            };
            if byte == b'\\' && self.flags & SCFL_NOSTRINGESCAPECHARS == 0 {
                let decoded = self.ps_read_escape_character()?;
                out.push(decoded);
            } else if byte == quote {
                self.pos += 1;
                if self.flags & SCFL_NOSTRINGWHITESPACES != 0 {
                    break;
                }
                let saved_pos = self.pos;
                let saved_line = self.line;
                let has_more = self.ps_read_white_space()?;
                if has_more && self.bytes.get(self.pos) == Some(&quote) {
                    self.pos += 1;
                } else {
                    self.pos = saved_pos;
                    self.line = saved_line;
                    break;
                }
            } else if byte == b'\n' {
                let partial = String::from_utf8_lossy(&out);
                return Err(self.error(format!("newline inside string {partial}")));
            } else {
                out.push(byte);
                self.pos += 1;
            }
        }
        out.push(quote);
        token.string = String::from_utf8_lossy(&out).into_owned();
        token.subtype = i32::try_from(out.len()).unwrap_or(i32::MAX);
        Ok(())
    }

    fn read_name_into(&mut self, token: &mut Token) -> Result<(), ScriptError> {
        token.kind = TokenType::Name;
        let mut out = Vec::new();
        while let Some(byte) = self.bytes.get(self.pos).copied() {
            if !(byte.is_ascii_alphanumeric() || byte == b'_') {
                break;
            }
            if out.len() + 1 >= MAX_TOKEN {
                return Err(self.error(format!("name longer than MAX_TOKEN = {MAX_TOKEN}")));
            }
            out.push(byte);
            self.pos += 1;
        }
        token.string = String::from_utf8_lossy(&out).into_owned();
        token.subtype = i32::try_from(out.len()).unwrap_or(i32::MAX);
        Ok(())
    }

    fn read_number_into(&mut self, token: &mut Token) -> Result<(), ScriptError> {
        token.kind = TokenType::Number;
        let mut out = Vec::new();
        let mut subtype: i32 = 0;
        let is_hex = self.bytes.get(self.pos) == Some(&b'0')
            && matches!(self.bytes.get(self.pos + 1), Some(b'x' | b'X'));
        let is_binary = self.flags & SCFL_NOBINARYNUMBERS == 0
            && self.bytes.get(self.pos) == Some(&b'0')
            && matches!(self.bytes.get(self.pos + 1), Some(b'b' | b'B'));
        if is_hex {
            out.push(b'0');
            out.push(self.bytes[self.pos + 1]);
            self.pos += 2;
            while let Some(byte) = self.bytes.get(self.pos).copied() {
                if hex_digit(byte).is_none() {
                    break;
                }
                if out.len() >= MAX_TOKEN - 1 {
                    return Err(self.error(format!(
                        "hexadecimal number longer than MAX_TOKEN = {MAX_TOKEN}"
                    )));
                }
                out.push(byte);
                self.pos += 1;
            }
            subtype |= TT_HEX;
        } else if is_binary {
            out.push(b'0');
            out.push(self.bytes[self.pos + 1]);
            self.pos += 2;
            while let Some(byte) = self.bytes.get(self.pos).copied() {
                if byte != b'0' && byte != b'1' {
                    break;
                }
                if out.len() >= MAX_TOKEN - 1 {
                    return Err(
                        self.error(format!("binary number longer than MAX_TOKEN = {MAX_TOKEN}"))
                    );
                }
                out.push(byte);
                self.pos += 1;
            }
            subtype |= TT_BINARY;
        } else {
            let mut octal = self.bytes.get(self.pos) == Some(&b'0');
            let mut has_dot = false;
            while let Some(byte) = self.bytes.get(self.pos).copied() {
                if byte == b'.' {
                    has_dot = true;
                } else if byte == b'8' || byte == b'9' {
                    octal = false;
                } else if !byte.is_ascii_digit() {
                    break;
                }
                if out.len() >= MAX_TOKEN - 1 {
                    return Err(self.error(format!("number longer than MAX_TOKEN = {MAX_TOKEN}")));
                }
                out.push(byte);
                self.pos += 1;
            }
            if octal {
                subtype |= TT_OCTAL;
            } else {
                subtype |= TT_DECIMAL;
            }
            if has_dot {
                subtype |= TT_FLOAT;
            }
        }
        for _ in 0..2 {
            if let Some(byte) = self.bytes.get(self.pos).copied() {
                if (byte == b'l' || byte == b'L') && subtype & TT_LONG == 0 {
                    self.pos += 1;
                    subtype |= TT_LONG;
                } else if (byte == b'u' || byte == b'U') && subtype & (TT_UNSIGNED | TT_FLOAT) == 0
                {
                    self.pos += 1;
                    subtype |= TT_UNSIGNED;
                }
            }
        }
        if subtype & TT_FLOAT == 0 {
            subtype |= TT_INTEGER;
        }
        let text = String::from_utf8_lossy(&out).into_owned();
        let (int_value, float_value) = if self.flags & SCFL_NONUMBERVALUES != 0 {
            (0, 0.0)
        } else {
            number_value(&text, subtype)
        };
        token.string = text;
        token.subtype = subtype;
        token.int_value = int_value;
        token.float_value = float_value;
        Ok(())
    }

    /// `PS_ReadLiteral`: read a single-quoted literal, setting subtype to the
    /// character byte value. This is the literal-specific helper; like the C
    /// `PS_ReadToken`, tokenization of `'...'` in [`Script::ps_read_token`]
    /// uses the string reader.
    ///
    /// # Errors
    ///
    /// Returns an error at end of input before the closing quote.
    pub fn ps_read_literal(&mut self) -> Result<Token, ScriptError> {
        let line = self.line;
        let mut out = Vec::new();
        let Some(opening) = self.bytes.get(self.pos).copied() else {
            return Err(self.error("end of file before trailing '"));
        };
        out.push(opening);
        self.pos += 1;
        let Some(next) = self.bytes.get(self.pos).copied() else {
            return Err(self.error("end of file before trailing '"));
        };
        let inner = if next == b'\\' {
            let decoded = self.ps_read_escape_character()?;
            out.push(decoded);
            decoded
        } else {
            out.push(next);
            self.pos += 1;
            next
        };
        if self.bytes.get(self.pos) == Some(&b'\'') {
            out.push(b'\'');
            self.pos += 1;
        } else {
            self.warn("too many characters in literal, ignored");
            while let Some(byte) = self.bytes.get(self.pos).copied() {
                if byte == b'\'' || byte == b'\n' {
                    break;
                }
                self.pos += 1;
            }
            if self.bytes.get(self.pos) == Some(&b'\'') {
                self.pos += 1;
            }
            out.push(b'\'');
        }
        let mut token = new_token(TokenType::Literal, line, 0);
        token.string = String::from_utf8_lossy(&out).into_owned();
        token.subtype = i32::from(inner);
        Ok(token)
    }

    fn read_primitive_into(&mut self, token: &mut Token) -> Result<(), ScriptError> {
        token.kind = TokenType::Name;
        token.subtype = 0;
        let mut out = Vec::new();
        while let Some(byte) = self.bytes.get(self.pos).copied() {
            if byte <= b' ' || byte == b';' {
                break;
            }
            if out.len() >= MAX_TOKEN - 1 {
                return Err(self.error(format!(
                    "primitive token longer than MAX_TOKEN = {MAX_TOKEN}"
                )));
            }
            out.push(byte);
            self.pos += 1;
        }
        token.string = String::from_utf8_lossy(&out).into_owned();
        Ok(())
    }

    fn read_punctuation_into(&mut self, token: &mut Token) -> bool {
        let Some(punctuation) = self.punctuation_table.find(&self.bytes, self.pos).cloned() else {
            return false;
        };
        self.pos += punctuation.p.len();
        token.kind = TokenType::Punctuation;
        token.string = punctuation.p;
        token.subtype = punctuation.n;
        true
    }

    /// `PS_ReadToken`: read the next token, or `None` at end of script.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed strings/comments, unknown punctuation,
    /// or overlong tokens.
    pub fn ps_read_token(&mut self) -> Result<Option<Token>, ScriptError> {
        if let Some(token) = self.pending.take() {
            self.last_token = Some(token.clone());
            return Ok(Some(token));
        }
        self.last_pos = self.pos;
        self.last_line = self.line;
        self.whitespace_start = self.pos;
        if !self.ps_read_white_space()? {
            return Ok(None);
        }
        self.whitespace_end = self.pos;
        let line = self.line;
        let lines_crossed = line.saturating_sub(self.last_line);
        let whitespace_before = self.whitespace_end > self.whitespace_start;
        let Some(first) = self.bytes.get(self.pos).copied() else {
            return Ok(None);
        };
        let mut token = if first == b'"' {
            let mut token = new_token(TokenType::String, line, lines_crossed);
            self.read_string_into(b'"', &mut token)?;
            token
        } else if first == b'\'' {
            let mut token = new_token(TokenType::Literal, line, lines_crossed);
            self.read_string_into(b'\'', &mut token)?;
            token
        } else if first.is_ascii_digit()
            || (first == b'.' && self.bytes.get(self.pos + 1).is_some_and(u8::is_ascii_digit))
        {
            let mut token = new_token(TokenType::Number, line, lines_crossed);
            self.read_number_into(&mut token)?;
            token
        } else if self.flags & SCFL_PRIMITIVE != 0 && first > b' ' && first != b';' {
            let mut token = new_token(TokenType::Name, line, lines_crossed);
            self.read_primitive_into(&mut token)?;
            token
        } else if first.is_ascii_alphabetic() || first == b'_' {
            let mut token = new_token(TokenType::Name, line, lines_crossed);
            self.read_name_into(&mut token)?;
            token
        } else {
            let mut token = new_token(TokenType::Punctuation, line, lines_crossed);
            if !self.read_punctuation_into(&mut token) {
                return Err(self.error("can't read token"));
            }
            token
        };
        token.whitespace_before = whitespace_before;
        self.last_token = Some(token.clone());
        Ok(Some(token))
    }

    /// `PS_NextWhiteSpaceChar`: consume and return the next byte of whitespace
    /// that preceded the last token, or `0` when exhausted.
    pub fn ps_next_white_space_char(&mut self) -> u8 {
        if self.whitespace_start == self.whitespace_end {
            0
        } else {
            let pos = self.whitespace_start;
            self.whitespace_start = self.whitespace_start.saturating_add(1);
            self.bytes.get(pos).copied().unwrap_or(0)
        }
    }

    /// `PS_ExpectTokenString`: read a token and require exact text `string`.
    ///
    /// # Errors
    ///
    /// Returns an error at end of script or when the token text differs.
    pub fn ps_expect_token_string(&mut self, string: &str) -> Result<(), ScriptError> {
        let Some(token) = self.ps_read_token()? else {
            return Err(self.error(format!("couldn't find expected {string}")));
        };
        if token.string != string {
            return Err(self.error(format!("expected {string}, found {}", token.string)));
        }
        Ok(())
    }

    /// `PS_ExpectTokenType`: read a token and require the given type/subtype.
    ///
    /// # Errors
    ///
    /// Returns an error at end of script or when the type/subtype differs.
    pub fn ps_expect_token_type(
        &mut self,
        token_type: TokenType,
        subtype: i32,
    ) -> Result<Token, ScriptError> {
        let Some(token) = self.ps_read_token()? else {
            return Err(self.error("couldn't read expected token"));
        };
        if token.kind != token_type {
            return Err(self.error(format!(
                "expected a {}, found {}",
                token_type_name(token_type),
                token.string
            )));
        }
        if token_type == TokenType::Number && token.subtype & subtype != subtype {
            let mut expected = String::new();
            if subtype & TT_DECIMAL != 0 {
                expected.push_str("decimal");
            }
            if subtype & TT_HEX != 0 {
                if !expected.is_empty() {
                    expected.push(' ');
                }
                expected.push_str("hex");
            }
            if subtype & TT_OCTAL != 0 {
                if !expected.is_empty() {
                    expected.push(' ');
                }
                expected.push_str("octal");
            }
            if subtype & TT_BINARY != 0 {
                if !expected.is_empty() {
                    expected.push(' ');
                }
                expected.push_str("binary");
            }
            if subtype & TT_LONG != 0 {
                if !expected.is_empty() {
                    expected.push(' ');
                }
                expected.push_str("long");
            }
            if subtype & TT_UNSIGNED != 0 {
                if !expected.is_empty() {
                    expected.push(' ');
                }
                expected.push_str("unsigned");
            }
            if subtype & TT_FLOAT != 0 {
                if !expected.is_empty() {
                    expected.push(' ');
                }
                expected.push_str("float");
            }
            if subtype & TT_INTEGER != 0 {
                if !expected.is_empty() {
                    expected.push(' ');
                }
                expected.push_str("integer");
            }
            return Err(self.error(format!("expected {expected}, found {}", token.string)));
        }
        if token_type == TokenType::Punctuation && token.subtype != subtype {
            let punctuation = self.punctuation_from_num(subtype).to_string();
            return Err(self.error(format!("expected {punctuation}, found {}", token.string)));
        }
        Ok(token)
    }

    /// `PS_ExpectAnyToken`: read and return the next token.
    ///
    /// # Errors
    ///
    /// Returns an error at end of script or on malformed input.
    pub fn ps_expect_any_token(&mut self) -> Result<Token, ScriptError> {
        let Some(token) = self.ps_read_token()? else {
            return Err(self.error("couldn't read expected token"));
        };
        Ok(token)
    }

    /// `PS_CheckTokenString`: read a token and return whether its text matches
    /// `string`; a mismatching token is unread.
    #[must_use]
    pub fn ps_check_token_string(&mut self, string: &str) -> bool {
        let Ok(Some(token)) = self.ps_read_token() else {
            return false;
        };
        if token.string == string {
            return true;
        }
        self.ps_unread_token(token);
        false
    }

    /// `PS_CheckTokenType`: read a token and return it when type/subtype match;
    /// a mismatching token is unread.
    #[must_use]
    pub fn ps_check_token_type(&mut self, token_type: TokenType, subtype: i32) -> Option<Token> {
        let Ok(Some(token)) = self.ps_read_token() else {
            return None;
        };
        if token.kind == token_type && token.subtype & subtype == subtype {
            return Some(token);
        }
        self.ps_unread_token(token);
        None
    }

    /// `PS_SkipUntilString`: skip tokens until `string` is read.
    ///
    /// # Errors
    ///
    /// Returns an error on malformed input; end of script returns `Ok(false)`.
    pub fn ps_skip_until_string(&mut self, string: &str) -> Result<bool, ScriptError> {
        while let Some(token) = self.ps_read_token()? {
            if token.string == string {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `PS_UnreadLastToken`: push the last read token back.
    pub fn ps_unread_last_token(&mut self) -> bool {
        let Some(token) = self.last_token.clone() else {
            return false;
        };
        self.pending = Some(token);
        true
    }

    /// `PS_UnreadToken`: push `token` back so the next read returns it.
    pub fn ps_unread_token(&mut self, token: Token) -> bool {
        self.last_token = Some(token.clone());
        self.pending = Some(token);
        true
    }

    /// `ScriptSkipTo`: skip whitespace/characters until `value` is found.
    ///
    /// # Errors
    ///
    /// Returns an error on an unterminated block comment.
    pub fn script_skip_to(&mut self, value: &str) -> Result<bool, ScriptError> {
        if value.is_empty() {
            return Ok(false);
        }
        let needle = value.as_bytes();
        loop {
            if !self.ps_read_white_space()? {
                return Ok(false);
            }
            if self.pos >= self.bytes.len() {
                return Ok(false);
            }
            if self.bytes[self.pos..].starts_with(needle) {
                return Ok(true);
            }
            self.pos += 1;
        }
    }

    /// `ReadSignedInt`: read an optional unary `-` followed by an integer token.
    ///
    /// # Errors
    ///
    /// Returns an error at end of input or when the token is not an integer.
    pub fn read_signed_int(&mut self) -> Result<i64, ScriptError> {
        let mut negative = false;
        let mut token = self.ps_expect_any_token()?;
        if token.string == "-" {
            negative = true;
            let Ok(next) = self.ps_expect_any_token() else {
                return Err(self.error("Missing integer value"));
            };
            token = next;
        }
        if token.kind != TokenType::Number || token.subtype & TT_FLOAT != 0 {
            return Err(self.error(format!("expected integer value, found {}", token.string)));
        }
        let value = i64::from_ne_bytes(token.int_value.to_ne_bytes());
        Ok(if negative {
            value.wrapping_neg()
        } else {
            value
        })
    }

    /// `ReadSignedFloat`: read an optional unary `-` followed by a number token.
    ///
    /// # Errors
    ///
    /// Returns an error at end of input or when the token is not a number.
    pub fn read_signed_float(&mut self) -> Result<f32, ScriptError> {
        let mut sign = 1.0_f32;
        let mut token = self.ps_expect_any_token()?;
        if token.string == "-" {
            sign = -1.0;
            let Ok(next) = self.ps_expect_any_token() else {
                return Err(self.error("Missing float value"));
            };
            token = next;
        }
        if token.kind != TokenType::Number {
            return Err(self.error(format!("expected float value, found {}", token.string)));
        }
        Ok(sign * token.float_value)
    }
}

/// Free-function wrapper for [`Script::ps_read_token`].
///
/// # Errors
///
/// Propagates tokenizer errors.
pub fn ps_read_token(script: &mut Script) -> Result<Option<Token>, ScriptError> {
    script.ps_read_token()
}

/// Free-function wrapper for [`Script::ps_read_literal`].
///
/// # Errors
///
/// Propagates literal errors.
pub fn ps_read_literal(script: &mut Script) -> Result<Token, ScriptError> {
    script.ps_read_literal()
}

/// Free-function wrapper for [`Script::ps_expect_token_string`].
///
/// # Errors
///
/// Propagates expectation errors.
pub fn ps_expect_token_string(script: &mut Script, string: &str) -> Result<(), ScriptError> {
    script.ps_expect_token_string(string)
}

/// Free-function wrapper for [`Script::ps_expect_token_type`].
///
/// # Errors
///
/// Propagates expectation errors.
pub fn ps_expect_token_type(
    script: &mut Script,
    token_type: TokenType,
    subtype: i32,
) -> Result<Token, ScriptError> {
    script.ps_expect_token_type(token_type, subtype)
}

/// Free-function wrapper for [`Script::ps_expect_any_token`].
///
/// # Errors
///
/// Propagates read errors.
pub fn ps_expect_any_token(script: &mut Script) -> Result<Token, ScriptError> {
    script.ps_expect_any_token()
}

/// Free-function wrapper for [`Script::ps_check_token_string`].
#[must_use]
pub fn ps_check_token_string(script: &mut Script, string: &str) -> bool {
    script.ps_check_token_string(string)
}

/// Free-function wrapper for [`Script::ps_check_token_type`].
#[must_use]
pub fn ps_check_token_type(
    script: &mut Script,
    token_type: TokenType,
    subtype: i32,
) -> Option<Token> {
    script.ps_check_token_type(token_type, subtype)
}

/// Free-function wrapper for [`Script::ps_skip_until_string`].
///
/// # Errors
///
/// Propagates tokenizer errors.
pub fn ps_skip_until_string(script: &mut Script, string: &str) -> Result<bool, ScriptError> {
    script.ps_skip_until_string(string)
}

/// Free-function wrapper for [`Script::ps_unread_last_token`].
pub fn ps_unread_last_token(script: &mut Script) -> bool {
    script.ps_unread_last_token()
}

/// Free-function wrapper for [`Script::ps_unread_token`].
pub fn ps_unread_token(script: &mut Script, token: Token) -> bool {
    script.ps_unread_token(token)
}

/// Free-function wrapper for [`Script::ps_next_white_space_char`].
pub fn ps_next_white_space_char(script: &mut Script) -> u8 {
    script.ps_next_white_space_char()
}

/// Free-function wrapper for [`Script::set_script_flags`].
pub fn set_script_flags(script: &mut Script, flags: i32) {
    script.set_script_flags(flags);
}

/// Free-function wrapper for [`Script::get_script_flags`].
#[must_use]
pub fn get_script_flags(script: &Script) -> i32 {
    script.get_script_flags()
}

/// Free-function wrapper for [`Script::set_script_punctuations`].
pub fn set_script_punctuations(script: &mut Script, punctuations: impl AsRef<[Punctuation]>) {
    script.set_script_punctuations(punctuations);
}

/// Free-function `PunctuationFromNum`.
#[must_use]
pub fn punctuation_from_num(script: &Script, num: i32) -> &str {
    script.punctuation_from_num(num)
}

/// Free-function wrapper for [`Script::read_signed_int`].
///
/// # Errors
///
/// Propagates parse errors.
pub fn read_signed_int(script: &mut Script) -> Result<i64, ScriptError> {
    script.read_signed_int()
}

/// Free-function wrapper for [`Script::read_signed_float`].
///
/// # Errors
///
/// Propagates parse errors.
pub fn read_signed_float(script: &mut Script) -> Result<f32, ScriptError> {
    script.read_signed_float()
}

/// Free-function wrapper for [`Script::reset`].
pub fn reset_script(script: &mut Script) {
    script.reset();
}

/// Free-function wrapper for [`Script::end_of_script`].
#[must_use]
pub fn end_of_script(script: &Script) -> bool {
    script.end_of_script()
}

/// Free-function wrapper for [`Script::num_lines_crossed`].
#[must_use]
pub fn num_lines_crossed(script: &Script) -> u32 {
    script.num_lines_crossed()
}

/// Free-function wrapper for [`Script::script_skip_to`].
///
/// # Errors
///
/// Propagates tokenizer errors.
pub fn script_skip_to(script: &mut Script, value: &str) -> Result<bool, ScriptError> {
    script.script_skip_to(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn read_all(script: &mut Script) -> Result<Vec<Token>, ScriptError> {
        let mut tokens = Vec::new();
        while let Some(token) = script.ps_read_token()? {
            tokens.push(token);
        }
        Ok(tokens)
    }

    fn token_strings(tokens: &[Token]) -> Vec<String> {
        tokens.iter().map(|token| token.string.clone()).collect()
    }

    fn script_tokens(name: &str, text: &str) -> Result<(Script, Vec<Token>), ScriptError> {
        let mut script = Script::load_memory(name, text.as_bytes())?;
        let tokens = read_all(&mut script)?;
        Ok((script, tokens))
    }

    fn temp_test_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "ioq3_script_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn tokenizes_comments_strings_literals_numbers_names_and_punctuation() {
        let text = "// line comment\n/* block\ncomment */\n\"hello\\n\\x41\" \" two\" 'z' 42 0xFF 0b101 0123 3.5 .5 ... >= && name_1\nnext\n";
        let (_script, tokens) = script_tokens("tokens", text).expect("tokenize script");
        assert_eq!(
            token_strings(&tokens),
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
        assert_eq!(tokens[1].subtype, 3, "literal uses string subtype length");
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
        assert_eq!(
            strip_double_quotes(&tokens[0].string),
            "hello\nA two",
            "strip helper"
        );
    }

    #[test]
    fn numbers_suffixes_and_number_value_helper() {
        let (_script, tokens) = script_tokens("nums", "42L 7u 0xFFul 0b101U 0123L 1.5 .25 1e5")
            .expect("tokenize numbers");
        assert_eq!(
            token_strings(&tokens),
            vec!["42", "7", "0xFF", "0b101", "0123", "1.5", ".25", "1", "e5"],
            "number and exponent-like tokens"
        );
        assert_ne!(tokens[0].subtype & TT_LONG, 0, "long suffix");
        assert_ne!(tokens[0].subtype & TT_INTEGER, 0, "integer subtype");
        assert_ne!(tokens[1].subtype & TT_UNSIGNED, 0, "unsigned suffix");
        assert_ne!(tokens[2].subtype & TT_HEX, 0, "hex suffix subtype");
        assert_ne!(tokens[2].subtype & TT_LONG, 0, "hex long suffix");
        assert_ne!(tokens[2].subtype & TT_UNSIGNED, 0, "hex unsigned suffix");
        assert_eq!(tokens[2].int_value, 0xFF, "hex value");
        assert_ne!(tokens[3].subtype & TT_BINARY, 0, "binary subtype");
        assert_ne!(tokens[3].subtype & TT_UNSIGNED, 0, "binary unsigned suffix");
        assert_eq!(tokens[5].int_value, 1, "1.5 int part");
        assert!((tokens[5].float_value - 1.5).abs() < 0.0001, "1.5 float");
        assert_eq!(tokens[7].kind, TokenType::Number, "1e5 number part");
        assert_eq!(
            tokens[8].kind,
            TokenType::Name,
            "1e5 exponent unsupported like C"
        );

        assert_eq!(number_value("42", TT_DECIMAL), (42, 42.0), "decimal helper");
        assert_eq!(number_value("0x1F", TT_HEX), (31, 31.0), "hex helper");
        assert_eq!(
            number_value("0123", TT_OCTAL),
            (0o123, 83.0),
            "octal helper"
        );
        assert_eq!(number_value("0b101", TT_BINARY), (5, 5.0), "binary helper");
        let (int_part, float_part) = number_value("3.5", TT_DECIMAL | TT_FLOAT);
        assert_eq!(int_part, 3, "float helper int");
        assert!((float_part - 3.5).abs() < 0.0001, "float helper value");
    }

    #[test]
    fn tokenizer_errors_and_diagnostics() {
        let mut script = Script::load_memory("bad_comment", b"/* unterminated").expect("load");
        let error = script.ps_read_token().expect_err("unterminated comment");
        assert!(
            error.message.contains("unterminated comment"),
            "message was {}",
            error.message
        );
        assert!(
            script
                .diagnostics()
                .iter()
                .any(|diag| diag.level == DiagnosticLevel::Error),
            "error recorded"
        );

        let mut script = Script::load_memory("bad_string", b"\"unterminated").expect("load");
        let error = script.ps_read_token().expect_err("unterminated string");
        assert!(
            error.message.contains("missing trailing quote"),
            "message was {}",
            error.message
        );

        let mut script = Script::load_memory("newline_string", b"\"line1\nline2\"").expect("load");
        let error = script.ps_read_token().expect_err("newline in string");
        assert!(
            error.message.contains("newline inside string"),
            "message was {}",
            error.message
        );

        let mut script = Script::load_memory("bad_escape", b"\"\\z\"").expect("load");
        let error = script.ps_read_token().expect_err("unknown escape");
        assert!(
            error.message.contains("unknown escape char"),
            "message was {}",
            error.message
        );

        let mut script = Script::load_memory("bad_punct", b"@").expect("load");
        let error = script.ps_read_token().expect_err("unknown punctuation");
        assert!(
            error.message.contains("can't read token"),
            "message was {}",
            error.message
        );

        let long_string = format!("\"{}\"", "a".repeat(MAX_TOKEN + 4));
        let mut script = Script::load_memory("long_string", long_string.as_bytes()).expect("load");
        let error = script.ps_read_token().expect_err("overlong string");
        assert!(
            error.message.contains("string longer than MAX_TOKEN"),
            "message was {}",
            error.message
        );

        let mut script = Script::load_memory("suppressed", b"@").expect("load");
        script.set_script_flags(SCFL_NOERRORS);
        assert!(script.ps_read_token().is_err(), "error still returned");
        assert!(
            script.diagnostics().is_empty(),
            "NOERRORS suppresses diagnostics"
        );

        let mut script = Script::load_memory("literal_warn", b"'abc'").expect("load");
        script.set_script_flags(SCFL_NOWARNINGS);
        let token = script.ps_read_literal().expect("literal");
        assert!(
            script.diagnostics().is_empty(),
            "NOWARNINGS suppresses warnings"
        );
        assert_eq!(token.string, "'a'", "safe literal token");
    }

    #[test]
    fn string_flags_and_escape_sequences() {
        let mut script = Script::load_memory("adjacent", b"\"a\" \"b\"").expect("load");
        let token = script.ps_read_token().expect("read").expect("token");
        assert_eq!(token.string, "\"ab\"", "adjacent strings merge");

        let mut script = Script::load_memory("no_adjacent", b"\"a\" \"b\"").expect("load");
        script.set_script_flags(SCFL_NOSTRINGWHITESPACES);
        let first = script.ps_read_token().expect("read").expect("first");
        let second = script.ps_read_token().expect("read").expect("second");
        assert_eq!(first.string, "\"a\"", "first unmerged string");
        assert_eq!(second.string, "\"b\"", "second unmerged string");

        let mut script =
            Script::load_memory("escapes", b"\"a\\n\\t\\r\\x41\\65\\\\\\\"\"").expect("load");
        let token = script.ps_read_token().expect("read").expect("token");
        assert_eq!(token.string, "\"a\n\t\rAA\\\"\"", "escape decoding");

        let mut script = Script::load_memory("no_escapes", b"\"a\\nb\"").expect("load");
        script.set_script_flags(SCFL_NOSTRINGESCAPECHARS);
        let token = script.ps_read_token().expect("read").expect("token");
        assert_eq!(token.string, "\"a\\nb\"", "escapes disabled");

        let mut script = Script::load_memory("single_literal", b"'\\n'").expect("load");
        let token = script.ps_read_token().expect("read").expect("token");
        assert_eq!(token.kind, TokenType::Literal, "literal kind");
        assert_eq!(
            token.string, "'\n'",
            "single-quoted escape via string reader"
        );
    }

    #[test]
    fn literal_helper_escape_helper_and_flags() {
        let mut script = Script::load_memory("lit", b"'A' '\\n'").expect("load");
        let literal = script.ps_read_literal().expect("literal A");
        assert_eq!(literal.string, "'A'", "literal text");
        assert_eq!(literal.subtype, i32::from(b'A'), "literal subtype ASCII");
        script.ps_read_white_space().expect("skip space");
        let literal = script.ps_read_literal().expect("literal newline");
        assert_eq!(literal.string, "'\n'", "escaped literal text");
        assert_eq!(literal.subtype, i32::from(b'\n'), "escaped literal subtype");

        let mut script = Script::load_memory("escape", b"\\x42 \\65 \\n").expect("load");
        assert_eq!(
            script.ps_read_escape_character().expect("hex"),
            b'B',
            "hex escape"
        );
        script.ps_read_white_space().expect("skip space");
        assert_eq!(
            script.ps_read_escape_character().expect("dec"),
            b'A',
            "decimal escape"
        );
        script.ps_read_white_space().expect("skip space");
        assert_eq!(
            script.ps_read_escape_character().expect("newline"),
            b'\n',
            "simple escape"
        );

        let mut script =
            Script::load_memory("primitive", b"abc; def ghi \"str\" 42").expect("load");
        script.set_script_flags(SCFL_PRIMITIVE);
        let tokens = read_all(&mut script).expect("primitive tokens");
        assert_eq!(
            token_strings(&tokens),
            vec!["abc", ";", "def", "ghi", "\"str\"", "42"],
            "primitive mode token strings"
        );
        assert_eq!(tokens[0].kind, TokenType::Name, "primitive kind");
        assert_eq!(tokens[0].subtype, 0, "primitive subtype zero");

        let mut script = Script::load_memory("nobinary", b"0b101").expect("load");
        script.set_script_flags(SCFL_NOBINARYNUMBERS);
        let tokens = read_all(&mut script).expect("nobinary tokens");
        assert_eq!(token_strings(&tokens), vec!["0", "b101"], "binary disabled");
        assert_eq!(tokens[0].kind, TokenType::Number, "leading zero number");
        assert_eq!(tokens[1].kind, TokenType::Name, "rest is name");

        let mut script = Script::load_memory("nonumbervalues", b"42 3.5").expect("load");
        script.set_script_flags(SCFL_NONUMBERVALUES);
        let tokens = read_all(&mut script).expect("nonumbervalues tokens");
        assert_eq!(tokens.len(), 2, "two number tokens");
        assert_eq!(tokens[0].int_value, 0, "int value suppressed");
        assert_eq!(tokens[1].float_value, 0.0, "float value suppressed");
        assert_ne!(tokens[0].subtype & TT_INTEGER, 0, "subtype still set");

        script.set_script_flags(0);
        assert_eq!(script.get_script_flags(), 0, "flags getter");
        script.set_script_flags(SCFL_NOWARNINGS);
        assert_eq!(script.flags(), SCFL_NOWARNINGS, "flags field getter");
    }

    #[test]
    fn punctuation_table_custom_lookup_and_punctuation_from_num() {
        let mut script = Script::load_memory("custom_punct", b"@@ @ +").expect("load");
        assert_eq!(script.punctuation_from_num(P_ADD), "+", "default mapping");
        script.set_script_punctuations(vec![
            Punctuation::new("@@", 777),
            Punctuation::new("@", 778),
        ]);
        assert_eq!(script.punctuation_from_num(777), "@@", "custom mapping");
        assert_eq!(
            script.punctuation_from_num(999),
            "unknown punctuation",
            "unknown mapping"
        );
        let first = script.ps_read_token().expect("read").expect("token");
        let second = script.ps_read_token().expect("read").expect("token");
        assert!(first.is_punctuation(777), "longest punctuation first");
        assert_eq!(first.string, "@@", "longest text");
        assert!(second.is_punctuation(778), "shorter punctuation second");
        assert_eq!(second.string, "@", "shorter text");
        assert!(
            script.ps_read_token().is_err(),
            "unknown after custom table"
        );

        let table = ps_create_punctuation_table(&[
            Punctuation::new("...", P_PARMS),
            Punctuation::new("..", 900),
            Punctuation::new(".", P_REF),
        ]);
        assert_eq!(
            table.find(b"..x", 0).map(|punctuation| punctuation.n),
            Some(900),
            "longer custom match"
        );
        assert_eq!(
            table
                .find(b".", 0)
                .map(|punctuation| punctuation.p.as_str()),
            Some("."),
            "single dot match"
        );
        script.reset_punctuations();
        assert_eq!(
            script.punctuation_from_num(P_ADD),
            "+",
            "reset restores default"
        );
        let mut script = Script::load_memory("punct_default", b"... .>>=").expect("load");
        let tokens = read_all(&mut script).expect("default punct tokens");
        assert_eq!(tokens.len(), 3, "three default punctuation tokens");
        assert_eq!(tokens[0].string, "...", "ellipsis");
        assert!(tokens[0].is_punctuation(P_PARMS), "ellipsis id");
        assert_eq!(tokens[1].string, ".", "dot");
        assert!(tokens[1].is_punctuation(P_REF), "dot id");
        assert_eq!(tokens[2].string, ">>=", "shift-assign");
        assert!(tokens[2].is_punctuation(P_RSHIFT_ASSIGN), "shift-assign id");
    }

    #[test]
    fn whitespace_tracking_and_next_white_space_char() {
        let mut script = Script::load_memory("ws", b"  abc").expect("load");
        let token = script.ps_read_token().expect("read").expect("token");
        assert_eq!(token.string, "abc", "token text");
        assert!(token.whitespace_before, "whitespace before");
        assert_eq!(script.ps_next_white_space_char(), b' ', "first space");
        assert_eq!(script.ps_next_white_space_char(), b' ', "second space");
        assert_eq!(script.ps_next_white_space_char(), 0, "exhausted whitespace");

        let mut script = Script::load_memory("ws2", b"abc").expect("load");
        let token = script.ps_read_token().expect("read").expect("token");
        assert!(!token.whitespace_before, "no whitespace before");
        assert_eq!(script.ps_next_white_space_char(), 0, "no whitespace char");
    }

    #[test]
    fn helpers_expect_check_unread_skip_and_signed_values() {
        let mut script = Script::load_memory("api", b"alpha { \"str\" 123 } tail").expect("load");
        script
            .ps_expect_token_string("alpha")
            .expect("expect alpha");
        script.ps_expect_token_string("{").expect("expect brace");
        let text = script
            .ps_expect_token_type(TokenType::String, 0)
            .expect("expect string");
        assert_eq!(text.string, "\"str\"", "string token");
        let number = script
            .ps_expect_token_type(TokenType::Number, TT_INTEGER)
            .expect("expect integer");
        assert_eq!(number.int_value, 123, "number value");
        assert!(script.ps_check_token_string("}"), "check brace");
        assert!(script.ps_check_token_string("tail"), "check tail");
        assert!(!script.ps_check_token_string("tail"), "check EOF false");

        let mut script = Script::load_memory("api2", b"one two three four").expect("load");
        let first = script.ps_expect_any_token().expect("one");
        assert_eq!(first.string, "one", "first token");
        assert!(!script.ps_check_token_string("nope"), "mismatched check");
        let second = script.ps_expect_any_token().expect("two");
        assert_eq!(second.string, "two", "mismatched token was unread");
        assert!(script.ps_unread_token(second), "unread token");
        let replay = script.ps_expect_any_token().expect("two replay");
        assert_eq!(replay.string, "two", "token replay");
        assert!(script.ps_unread_last_token(), "unread last");
        let replay = script.ps_expect_any_token().expect("two last replay");
        assert_eq!(replay.string, "two", "last token replay");
        assert!(
            script.ps_check_token_type(TokenType::Number, 0).is_none(),
            "check type mismatch"
        );
        assert!(
            script.ps_skip_until_string("four").expect("skip until"),
            "skip to four"
        );
        assert!(
            script.ps_read_token().expect("read EOF").is_none(),
            "EOF after skip"
        );
        assert!(
            !script.ps_skip_until_string("four").expect("skip at EOF"),
            "skip at EOF false"
        );
        assert!(
            script.ps_expect_token_string("missing").is_err(),
            "expect at EOF error"
        );
        assert!(
            script.ps_expect_any_token().is_err(),
            "expect any at EOF error"
        );

        let mut script = Script::load_memory("api3", b"\"str\"").expect("load");
        assert!(
            script.ps_expect_token_type(TokenType::Name, 0).is_err(),
            "wrong token type error"
        );

        let mut script = Script::load_memory("signed", b"-42 42 -3.5 3.5").expect("load");
        assert_eq!(
            script.read_signed_int().expect("negative int"),
            -42,
            "negative int"
        );
        assert_eq!(
            script.read_signed_int().expect("positive int"),
            42,
            "positive int"
        );
        assert!(
            (script.read_signed_float().expect("negative float") + 3.5).abs() < 0.0001,
            "negative float"
        );
        assert!(
            (script.read_signed_float().expect("positive float") - 3.5).abs() < 0.0001,
            "positive float"
        );

        let mut script = Script::load_memory("signed_bad", b"1.5").expect("load");
        assert!(script.read_signed_int().is_err(), "float rejected for int");
        let mut script = Script::load_memory("signed_bad2", b"name").expect("load");
        assert!(
            script.read_signed_float().is_err(),
            "name rejected for float"
        );
        let mut script = Script::load_memory("signed_bad3", b"-").expect("load");
        assert!(script.read_signed_int().is_err(), "missing int after minus");
        let mut script = Script::load_memory("signed_bad4", b"-").expect("load");
        assert!(
            script.read_signed_float().is_err(),
            "missing float after minus"
        );
    }

    #[test]
    fn strip_quotes_and_literal_warning() {
        assert_eq!(strip_double_quotes("\"hello\""), "hello", "double strip");
        assert_eq!(strip_double_quotes("hello"), "hello", "no double quotes");
        assert_eq!(strip_double_quotes("\"\""), "", "empty double strip");
        assert_eq!(strip_single_quotes("'hi'"), "hi", "single strip");
        assert_eq!(strip_single_quotes("hi"), "hi", "no single quotes");
        assert_eq!(strip_single_quotes("'"), "", "lone quote strip");

        let mut script = Script::load_memory("literal_many", b"'abc'").expect("load");
        let token = script.ps_read_literal().expect("literal");
        assert_eq!(token.string, "'a'", "literal keeps first char");
        assert_eq!(token.subtype, i32::from(b'a'), "literal subtype first char");
        assert!(
            script.diagnostics().iter().any(|diag| {
                diag.level == DiagnosticLevel::Warning
                    && diag.message.contains("too many characters in literal")
            }),
            "literal warning"
        );
    }

    #[test]
    fn reset_end_of_script_lines_crossed_and_skip_to() {
        let mut script = Script::load_memory("reset", b"line1\nline2 token\n").expect("load");
        assert!(!script.end_of_script(), "not at EOF initially");
        let first = script.ps_read_token().expect("read").expect("first");
        assert_eq!(first.string, "line1", "first token");
        assert_eq!(first.line, 1, "first line");
        let second = script.ps_read_token().expect("read").expect("second");
        assert_eq!(second.string, "line2", "second token");
        assert_eq!(second.line, 2, "second line");
        assert_eq!(second.lines_crossed, 1, "second token crossed line");
        assert_eq!(script.num_lines_crossed(), 1, "num lines crossed");
        let third = script.ps_read_token().expect("read").expect("third");
        assert_eq!(third.string, "token", "third token");
        assert!(script.ps_read_token().expect("EOF").is_none(), "EOF");
        assert!(script.end_of_script(), "end of script");

        script.reset();
        assert_eq!(script.line(), 1, "reset line");
        assert_eq!(script.last_line(), 1, "reset last line");
        assert_eq!(script.position(), 0, "reset position");
        assert_eq!(script.num_lines_crossed(), 0, "reset lines crossed");
        assert!(!script.end_of_script(), "reset not EOF");
        assert_eq!(
            script
                .ps_expect_any_token()
                .expect("token after reset")
                .string,
            "line1",
            "reset token replay"
        );

        let mut script =
            Script::load_memory("skip_to", b"abc /* comment */\n NEEDLE rest").expect("load");
        assert!(
            script.script_skip_to("NEEDLE").expect("skip to"),
            "found NEEDLE"
        );
        let token = script.ps_read_token().expect("read").expect("token");
        assert_eq!(token.string, "NEEDLE", "skip_to leaves needle");
        assert_eq!(token.line, 2, "skip_to line tracking");
        assert!(
            !script.script_skip_to("missing").expect("skip missing"),
            "missing returns false"
        );
        assert!(
            !script.script_skip_to("").expect("skip empty"),
            "empty needle false"
        );
    }

    #[test]
    fn loading_from_memory_and_files_with_base_folder() {
        let dir = temp_test_dir("load");
        let path = dir.join("sample.cfg");
        fs::write(&path, b"// c\nvalue 123\n").expect("write sample");
        assert_eq!(file_length(&path).expect("file length"), 15, "file length");
        assert!(
            file_length(dir.join("missing")).is_err(),
            "missing file length error"
        );

        let mut script = Script::load_file(&path).expect("load file");
        assert_eq!(
            script.filename(),
            path.to_string_lossy(),
            "filename preserved"
        );
        assert_eq!(script.length(), 15, "script length");
        let tokens = read_all(&mut script).expect("tokens from file");
        assert_eq!(token_strings(&tokens), vec!["value", "123"], "file tokens");

        fs::write(dir.join("relative.cfg"), b"relative ok").expect("write relative");
        let mut script =
            Script::load_file_with_base(&dir, "relative.cfg").expect("load relative with base");
        assert_eq!(script.base_folder(), dir.as_path(), "base folder stored");
        script.set_base_folder(dir.join("other"));
        assert_eq!(
            script.base_folder(),
            dir.join("other").as_path(),
            "set base folder"
        );
        let tokens = read_all(&mut script).expect("relative tokens");
        assert_eq!(
            token_strings(&tokens),
            vec!["relative", "ok"],
            "relative tokens"
        );

        ps_set_base_folder(dir.to_string_lossy().into_owned());
        let loaded = Script::load_file("relative.cfg");
        ps_set_base_folder("");
        let mut script = loaded.expect("load file via global base folder");
        assert_eq!(
            token_strings(&read_all(&mut script).expect("global base tokens")),
            vec!["relative", "ok"],
            "global base folder load"
        );
        assert!(
            Script::load_file(dir.join("missing.cfg")).is_err(),
            "missing file error"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn realistic_arena_and_bot_chat_snippets() {
        let arena = "\
// arena definition
{
  map \"q3dm1\"
  longname \"Quake III Arena\"
  num_players 2
  bot \"sarge\"
  score 100
}
";
        let (_script, tokens) = script_tokens("arena", arena).expect("tokenize arena");
        assert_eq!(
            token_strings(&tokens),
            vec![
                "{",
                "map",
                "\"q3dm1\"",
                "longname",
                "\"Quake III Arena\"",
                "num_players",
                "2",
                "bot",
                "\"sarge\"",
                "score",
                "100",
                "}",
            ],
            "arena token stream"
        );
        assert_eq!(tokens[0].line, 2, "arena brace line");
        assert_eq!(tokens[3].line, 4, "arena longname line");
        assert_eq!(tokens[11].line, 8, "arena closing brace line");

        let chat = "\
// bot chat
chat \"hello world\" {
  {
    0 \"Greetings, human.\"
  }
}
";
        let mut script = Script::load_memory("chat", chat.as_bytes()).expect("load chat");
        let tokens = read_all(&mut script).expect("tokenize chat");
        assert_eq!(
            token_strings(&tokens),
            vec![
                "chat",
                "\"hello world\"",
                "{",
                "{",
                "0",
                "\"Greetings, human.\"",
                "}",
                "}",
            ],
            "chat token stream"
        );
        assert_eq!(tokens[5].line, 4, "chat string line");
    }
}
