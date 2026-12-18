//! Quake III Arena C preprocessor (`code/tools/lcc/cpp`).
//!
//! Pure-Rust port of the `lcc` preprocessor used by `q3lcc` / `q3asm` toolchains.
//! Supports line splicing (`\\\n`), C/C++ comment stripping, `#define` (object-like
//! and function-like macros with `#` stringizing, `##` token pasting, and C99
//! blue-paint recursion guards), `#undef`, `#include` (`"..."` and `<...>`),
//! conditional compilation (`#if`, `#ifdef`, `#ifndef`, `#elif`, `#else`, `#endif`)
//! with a full C99 constant integer expression evaluator, `#error`, `#line`,
//! `#pragma` pass-through, and built-in macros (`__LINE__`, `__FILE__`, `__Q3_VM__`).
//!
//! # Examples
//!
//! ```
//! use ioq3_qcommon::q3cpp::{CppConfig, MapIncludeResolver, Preprocessor};
//!
//! let mut resolver = MapIncludeResolver::new()
//!     .with_file("defs.h", "#define ANSWER 42\n");
//! let cpp = Preprocessor::new(CppConfig::new().with_q3_vm());
//! let out = cpp.preprocess(
//!     "main.c",
//!     "#include \"defs.h\"\n#ifdef __Q3_VM__\nint x = ANSWER;\n#endif\n",
//!     &mut resolver,
//! )?;
//! assert_eq!(out.text.trim(), "int x = 42;");
//! assert_eq!(out.included_files, vec!["defs.h"]);
//! # Ok::<(), ioq3_qcommon::q3cpp::CppError>(())
//! ```

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

/// Default maximum `#include` nesting depth.
pub const DEFAULT_MAX_INCLUDE_DEPTH: usize = 32;

/// Default maximum nested macro expansion depth.
pub const DEFAULT_MAX_MACRO_DEPTH: usize = 128;

/// Preprocessor diagnostic error with source file and line location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CppError {
    /// Logical file name where the error occurred.
    pub file: String,
    /// 1-based logical line number where the error occurred.
    pub line: usize,
    /// Human-readable error description.
    pub message: String,
}

impl CppError {
    /// Construct a new preprocessor error.
    pub fn new(file: impl Into<String>, line: usize, message: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for CppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.file, self.line, self.message)
    }
}

impl std::error::Error for CppError {}

/// Controls whether `#line` markers are emitted into preprocessed output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineMarkerMode {
    /// Do not emit `#line` directives into the output stream.
    #[default]
    None,
    /// Emit `#line <line> "<file>"` directives on file transitions and `#line` directives.
    Emit,
}

/// Syntax kind of a `#include` directive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IncludeKind {
    /// Quoted header (`#include "path"`).
    Quoted,
    /// Angle-bracket header (`#include <path>`).
    Angled,
}

/// Configuration for [`Preprocessor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CppConfig {
    /// Predefined object-like macros as `(name, replacement_text)` pairs.
    pub predefines: Vec<(String, String)>,
    /// Maximum `#include` nesting depth before reporting an error.
    pub max_include_depth: usize,
    /// Maximum nested macro expansion depth before reporting an error.
    pub max_macro_depth: usize,
    /// Whether to emit `#line` markers into preprocessed output.
    pub emit_line_markers: LineMarkerMode,
}

impl Default for CppConfig {
    fn default() -> Self {
        Self {
            predefines: Vec::new(),
            max_include_depth: DEFAULT_MAX_INCLUDE_DEPTH,
            max_macro_depth: DEFAULT_MAX_MACRO_DEPTH,
            emit_line_markers: LineMarkerMode::None,
        }
    }
}

impl CppConfig {
    /// Create a configuration with default limits and no predefines.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a predefined macro `(name, value)`.
    #[must_use]
    pub fn with_predefine(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.predefines.push((name.into(), value.into()));
        self
    }

    /// Define `__Q3_VM__` as `1` (matching `q3lcc` QVM compilation mode).
    #[must_use]
    pub fn with_q3_vm(self) -> Self {
        self.with_predefine("__Q3_VM__", "1")
    }

    /// Set the maximum `#include` nesting depth.
    #[must_use]
    pub fn with_max_include_depth(mut self, depth: usize) -> Self {
        self.max_include_depth = depth;
        self
    }

    /// Set the maximum macro expansion nesting depth.
    #[must_use]
    pub fn with_max_macro_depth(mut self, depth: usize) -> Self {
        self.max_macro_depth = depth;
        self
    }

    /// Configure `#line` marker emission mode.
    #[must_use]
    pub fn with_line_markers(mut self, mode: LineMarkerMode) -> Self {
        self.emit_line_markers = mode;
        self
    }
}

/// Result of preprocessing a translation unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CppOutput {
    /// Preprocessed source text.
    pub text: String,
    /// Resolved names of all files included via `#include`, in inclusion order.
    pub included_files: Vec<String>,
    /// Number of user-defined and preconfigured macros active at the end of preprocessing.
    pub defined_macros: usize,
}

/// Resolves `#include` directives to `(resolved_name, content)`.
pub trait IncludeResolver {
    /// Resolve `path` included with `kind` from `current_file`.
    ///
    /// Returns `Some((resolved_name, content))` when found, or `None` if missing.
    fn resolve(
        &mut self,
        path: &str,
        kind: IncludeKind,
        current_file: &str,
    ) -> Option<(String, String)>;
}

/// An [`IncludeResolver`] that resolves no files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoopIncludeResolver;

impl IncludeResolver for NoopIncludeResolver {
    fn resolve(
        &mut self,
        _path: &str,
        _kind: IncludeKind,
        _current_file: &str,
    ) -> Option<(String, String)> {
        None
    }
}

/// In-memory [`IncludeResolver`] backed by maps of quoted and system headers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapIncludeResolver {
    files: BTreeMap<String, String>,
    system_files: BTreeMap<String, String>,
}

impl MapIncludeResolver {
    /// Create an empty in-memory include resolver.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a local/quoted header into the resolver.
    pub fn insert(&mut self, path: impl Into<String>, content: impl Into<String>) {
        self.files.insert(path.into(), content.into());
    }

    /// Insert a system/angle-bracket header into the resolver.
    pub fn insert_system(&mut self, path: impl Into<String>, content: impl Into<String>) {
        self.system_files.insert(path.into(), content.into());
    }

    /// Builder helper to insert a local/quoted header.
    #[must_use]
    pub fn with_file(mut self, path: impl Into<String>, content: impl Into<String>) -> Self {
        self.insert(path, content);
        self
    }

    /// Builder helper to insert a system/angle-bracket header.
    #[must_use]
    pub fn with_system_file(mut self, path: impl Into<String>, content: impl Into<String>) -> Self {
        self.insert_system(path, content);
        self
    }
}

impl IncludeResolver for MapIncludeResolver {
    fn resolve(
        &mut self,
        path: &str,
        kind: IncludeKind,
        current_file: &str,
    ) -> Option<(String, String)> {
        match kind {
            IncludeKind::Quoted => {
                if let Some(rel) = join_relative_path(current_file, path)
                    && let Some(content) = self.files.get(&rel)
                {
                    return Some((rel, content.clone()));
                }
                if let Some(content) = self.files.get(path) {
                    return Some((path.to_owned(), content.clone()));
                }
                if let Some(content) = self.system_files.get(path) {
                    return Some((path.to_owned(), content.clone()));
                }
                None
            }
            IncludeKind::Angled => {
                if let Some(content) = self.system_files.get(path) {
                    return Some((path.to_owned(), content.clone()));
                }
                if let Some(content) = self.files.get(path) {
                    return Some((path.to_owned(), content.clone()));
                }
                None
            }
        }
    }
}

fn join_relative_path(current_file: &str, include_path: &str) -> Option<String> {
    if include_path.starts_with('/') {
        return None;
    }
    let slash = current_file.rfind('/')?;
    let base_dir = &current_file[..slash];
    let mut parts: Vec<&str> = base_dir.split('/').filter(|p| !p.is_empty()).collect();
    for segment in include_path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// Quake III Arena C preprocessor.
#[derive(Clone, Debug, Default)]
pub struct Preprocessor {
    config: CppConfig,
}

impl Preprocessor {
    /// Create a preprocessor with the given configuration.
    pub fn new(config: CppConfig) -> Self {
        Self { config }
    }

    /// Inspect the active preprocessor configuration.
    pub fn config(&self) -> &CppConfig {
        &self.config
    }

    /// Preprocess `source` (identified as `filename`), resolving `#include` via `resolver`.
    ///
    /// # Errors
    ///
    /// Returns [`CppError`] on lexing failures (unterminated comments or literals),
    /// malformed directives, invalid `#if` constant expressions, missing or overly
    /// deep `#include` targets, macro arity or depth violations, or active `#error`
    /// directives.
    pub fn preprocess(
        &self,
        filename: &str,
        source: &str,
        resolver: &mut dyn IncludeResolver,
    ) -> Result<CppOutput, CppError> {
        let mut engine = Engine::new(&self.config)?;
        engine.process_unit(filename, source, 0, resolver)?;
        Ok(CppOutput {
            text: engine.output,
            included_files: engine.included_files,
            defined_macros: engine.macros.len(),
        })
    }

    /// Preprocess a standalone source string without resolving `#include` files.
    ///
    /// # Errors
    ///
    /// Returns [`CppError`] on any preprocessing error or if an active `#include` is encountered.
    pub fn preprocess_str(&self, filename: &str, source: &str) -> Result<CppOutput, CppError> {
        let mut noop = NoopIncludeResolver;
        self.preprocess(filename, source, &mut noop)
    }
}

// ============================================================================
// Lexer: Phase 1 (\r\n normalization), Phase 2 (\\\n splicing), Phase 3 tokens
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Ident,
    Number,
    StringLit,
    CharLit,
    Punct,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeadingSpace {
    None,
    Space,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Token {
    kind: TokenKind,
    text: String,
    leading_space: LeadingSpace,
    line: usize,
    hide_set: BTreeSet<String>,
}

impl Token {
    fn new(kind: TokenKind, text: String, leading_space: LeadingSpace, line: usize) -> Self {
        Self {
            kind,
            text,
            leading_space,
            line,
            hide_set: BTreeSet::new(),
        }
    }

    fn is_punct(&self, s: &str) -> bool {
        self.kind == TokenKind::Punct && self.text == s
    }
}

#[derive(Clone, Debug)]
struct LogicalLine {
    start_line: usize,
    tokens: Vec<Token>,
}

fn normalize_newlines(input: &str) -> Cow<'_, str> {
    if !input.contains('\r') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

/// Phase-2 character cursor that transparently splices `\\\n` while tracking
/// 1-based physical line numbers.
struct SplicedCursor<'a> {
    src: &'a str,
    pos: usize,
    line: usize,
}

impl<'a> SplicedCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            line: 1,
        }
    }

    fn skip_splices(&self, mut pos: usize, mut line: usize) -> (usize, usize) {
        let bytes = self.src.as_bytes();
        while pos + 1 < bytes.len() && bytes[pos] == b'\\' && bytes[pos + 1] == b'\n' {
            pos += 2;
            line += 1;
        }
        (pos, line)
    }

    fn peek(&self) -> Option<(char, usize)> {
        let (pos, line) = self.skip_splices(self.pos, self.line);
        let ch = self.src.get(pos..)?.chars().next()?;
        Some((ch, line))
    }

    fn peek_second(&self) -> Option<(char, usize)> {
        let (pos1, line1) = self.skip_splices(self.pos, self.line);
        let ch1 = self.src.get(pos1..)?.chars().next()?;
        let next_pos = pos1 + ch1.len_utf8();
        let next_line = if ch1 == '\n' { line1 + 1 } else { line1 };
        let (pos2, line2) = self.skip_splices(next_pos, next_line);
        let ch2 = self.src.get(pos2..)?.chars().next()?;
        Some((ch2, line2))
    }

    fn next(&mut self) -> Option<(char, usize)> {
        let (pos, line) = self.skip_splices(self.pos, self.line);
        let ch = self.src.get(pos..)?.chars().next()?;
        self.pos = pos + ch.len_utf8();
        self.line = if ch == '\n' { line + 1 } else { line };
        Some((ch, line))
    }
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn lex_lines(filename: &str, source: &str) -> Result<Vec<LogicalLine>, CppError> {
    let normalized = normalize_newlines(source);
    let mut cursor = SplicedCursor::new(normalized.as_ref());
    let mut lines = Vec::new();
    let mut cur_tokens = Vec::new();
    let mut cur_start_line: Option<usize> = None;
    let mut pending_space = LeadingSpace::None;

    while let Some((ch, line)) = cursor.peek() {
        if ch == '\n' {
            cursor.next();
            if !cur_tokens.is_empty() {
                lines.push(LogicalLine {
                    start_line: cur_start_line.unwrap_or(line),
                    tokens: std::mem::take(&mut cur_tokens),
                });
            }
            cur_start_line = None;
            pending_space = LeadingSpace::None;
            continue;
        }

        if ch == ' ' || ch == '\t' || ch == '\x0B' || ch == '\x0C' {
            cursor.next();
            pending_space = LeadingSpace::Space;
            continue;
        }

        // Comments
        if ch == '/' {
            if let Some(('/', _)) = cursor.peek_second() {
                cursor.next();
                cursor.next();
                while let Some((c, _)) = cursor.peek() {
                    if c == '\n' {
                        break;
                    }
                    cursor.next();
                }
                pending_space = LeadingSpace::Space;
                continue;
            }
            if let Some(('*', _)) = cursor.peek_second() {
                let start_line = line;
                cursor.next();
                cursor.next();
                let mut closed = false;
                while let Some((c, _)) = cursor.next() {
                    if c == '*'
                        && let Some(('/', _)) = cursor.peek()
                    {
                        cursor.next();
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err(CppError::new(
                        filename,
                        start_line,
                        "unterminated block comment",
                    ));
                }
                pending_space = LeadingSpace::Space;
                continue;
            }
        }

        let token = lex_single_token(filename, &mut cursor, pending_space)?;
        if cur_start_line.is_none() {
            cur_start_line = Some(token.line);
        }
        cur_tokens.push(token);
        pending_space = LeadingSpace::None;
    }

    if !cur_tokens.is_empty() {
        let fallback_line = cur_tokens.first().map_or(1, |t| t.line);
        lines.push(LogicalLine {
            start_line: cur_start_line.unwrap_or(fallback_line),
            tokens: cur_tokens,
        });
    }

    Ok(lines)
}

fn lex_tokens_flat(filename: &str, text: &str, base_line: usize) -> Result<Vec<Token>, CppError> {
    let lines = lex_lines(filename, text)?;
    let mut out = Vec::new();
    for mut line in lines {
        for tok in &mut line.tokens {
            tok.line = base_line;
        }
        out.append(&mut line.tokens);
    }
    Ok(out)
}

fn lex_single_token(
    filename: &str,
    cursor: &mut SplicedCursor<'_>,
    leading_space: LeadingSpace,
) -> Result<Token, CppError> {
    let Some((ch, line)) = cursor.peek() else {
        return Err(CppError::new(filename, cursor.line, "unexpected EOF"));
    };

    // Wide string or char literal: L"..." or L'...'
    if ch == 'L'
        && let Some((quote @ ('"' | '\''), _)) = cursor.peek_second()
    {
        cursor.next();
        let mut lit = String::from("L");
        lex_quoted(filename, cursor, quote, line, &mut lit)?;
        let kind = if quote == '"' {
            TokenKind::StringLit
        } else {
            TokenKind::CharLit
        };
        return Ok(Token::new(kind, lit, leading_space, line));
    }

    // String or char literal
    if ch == '"' || ch == '\'' {
        let mut lit = String::new();
        lex_quoted(filename, cursor, ch, line, &mut lit)?;
        let kind = if ch == '"' {
            TokenKind::StringLit
        } else {
            TokenKind::CharLit
        };
        return Ok(Token::new(kind, lit, leading_space, line));
    }

    // Identifier
    if is_ident_start(ch) {
        let mut ident = String::new();
        while let Some((c, _)) = cursor.peek() {
            if is_ident_continue(c) {
                cursor.next();
                ident.push(c);
            } else {
                break;
            }
        }
        return Ok(Token::new(TokenKind::Ident, ident, leading_space, line));
    }

    // Preprocessing number: digit, or '.' followed by digit
    if ch.is_ascii_digit()
        || (ch == '.'
            && cursor
                .peek_second()
                .is_some_and(|(c2, _)| c2.is_ascii_digit()))
    {
        let num = lex_pp_number(cursor);
        return Ok(Token::new(TokenKind::Number, num, leading_space, line));
    }

    // Punctuators (multi-char and single-char)
    if let Some(punct) = lex_punctuator(cursor) {
        return Ok(Token::new(TokenKind::Punct, punct, leading_space, line));
    }

    // Any other single character
    cursor.next();
    Ok(Token::new(
        TokenKind::Other,
        ch.to_string(),
        leading_space,
        line,
    ))
}

fn lex_quoted(
    filename: &str,
    cursor: &mut SplicedCursor<'_>,
    quote: char,
    start_line: usize,
    out: &mut String,
) -> Result<(), CppError> {
    let Some((open, _)) = cursor.next() else {
        return Err(CppError::new(filename, start_line, "unterminated literal"));
    };
    out.push(open);
    while let Some((c, _)) = cursor.peek() {
        if c == '\n' {
            return Err(CppError::new(
                filename,
                start_line,
                if quote == '"' {
                    "unterminated string literal"
                } else {
                    "unterminated character literal"
                },
            ));
        }
        cursor.next();
        out.push(c);
        if c == '\\' {
            let Some((esc, _)) = cursor.next() else {
                return Err(CppError::new(
                    filename,
                    start_line,
                    "unterminated escape sequence in literal",
                ));
            };
            if esc == '\n' {
                return Err(CppError::new(filename, start_line, "unterminated literal"));
            }
            out.push(esc);
        } else if c == quote {
            return Ok(());
        }
    }
    Err(CppError::new(
        filename,
        start_line,
        if quote == '"' {
            "unterminated string literal"
        } else {
            "unterminated character literal"
        },
    ))
}

fn lex_pp_number(cursor: &mut SplicedCursor<'_>) -> String {
    let mut num = String::new();
    if let Some((first, _)) = cursor.next() {
        num.push(first);
    }
    while let Some((c, _)) = cursor.peek() {
        if matches!(c, 'e' | 'E' | 'p' | 'P')
            && let Some((sign @ ('+' | '-'), _)) = cursor.peek_second()
        {
            cursor.next();
            cursor.next();
            num.push(c);
            num.push(sign);
            continue;
        }
        if is_ident_continue(c) || c == '.' {
            cursor.next();
            num.push(c);
        } else {
            break;
        }
    }
    num
}

fn lex_punctuator(cursor: &mut SplicedCursor<'_>) -> Option<String> {
    let (c1, _) = cursor.peek()?;
    let c2 = cursor.peek_second().map(|(c, _)| c);

    // 3-char punctuators: ..., <<=, >>=
    if c1 == '.' && c2 == Some('.') {
        let mut probe = SplicedCursor {
            src: cursor.src,
            pos: cursor.pos,
            line: cursor.line,
        };
        probe.next();
        probe.next();
        if let Some(('.', _)) = probe.peek() {
            cursor.next();
            cursor.next();
            cursor.next();
            return Some("...".to_owned());
        }
    }
    if (c1 == '<' && c2 == Some('<')) || (c1 == '>' && c2 == Some('>')) {
        let mut probe = SplicedCursor {
            src: cursor.src,
            pos: cursor.pos,
            line: cursor.line,
        };
        probe.next();
        probe.next();
        if let Some(('=', _)) = probe.peek() {
            cursor.next();
            cursor.next();
            cursor.next();
            return Some(if c1 == '<' {
                "<<=".to_owned()
            } else {
                ">>=".to_owned()
            });
        }
    }

    // 2-char punctuators
    if let Some(second) = c2 {
        let pair = match (c1, second) {
            ('#', '#') => Some("##"),
            ('=', '=') => Some("=="),
            ('!', '=') => Some("!="),
            ('<', '=') => Some("<="),
            ('>', '=') => Some(">="),
            ('<', '<') => Some("<<"),
            ('>', '>') => Some(">>"),
            ('&', '&') => Some("&&"),
            ('|', '|') => Some("||"),
            ('+', '+') => Some("++"),
            ('-', '-') => Some("--"),
            ('-', '>') => Some("->"),
            ('+', '=') => Some("+="),
            ('-', '=') => Some("-="),
            ('*', '=') => Some("*="),
            ('/', '=') => Some("/="),
            ('%', '=') => Some("%="),
            ('&', '=') => Some("&="),
            ('|', '=') => Some("|="),
            ('^', '=') => Some("^="),
            _ => None,
        };
        if let Some(s) = pair {
            cursor.next();
            cursor.next();
            return Some(s.to_owned());
        }
    }

    // Single-char punctuators
    if matches!(
        c1,
        '[' | ']'
            | '('
            | ')'
            | '{'
            | '}'
            | '.'
            | '&'
            | '*'
            | '+'
            | '-'
            | '~'
            | '!'
            | '/'
            | '%'
            | '<'
            | '>'
            | '^'
            | '|'
            | '?'
            | ':'
            | ';'
            | '='
            | ','
            | '#'
    ) {
        cursor.next();
        return Some(c1.to_string());
    }

    None
}

// ============================================================================
// Macro Representation and Preprocessing Engine
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Variadic {
    No,
    Yes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MacroKind {
    Object,
    Function {
        params: Vec<String>,
        variadic: Variadic,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MacroDef {
    kind: MacroKind,
    body: Vec<Token>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BranchActivity {
    Active,
    Inactive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CondBranch {
    Active,
    Waiting,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ElseSeen {
    No,
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CondFrame {
    parent_active: BranchActivity,
    branch: CondBranch,
    else_seen: ElseSeen,
    start_line: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IfExpandMode {
    Normal,
    IfCondition,
}

#[derive(Clone, Debug)]
struct SourceLocation {
    logical_file: String,
    line_offset: isize,
}

impl SourceLocation {
    fn new(file: &str) -> Self {
        Self {
            logical_file: file.to_owned(),
            line_offset: 0,
        }
    }

    fn logical_line(&self, physical_line: usize) -> usize {
        let phys = isize::try_from(physical_line).unwrap_or(isize::MAX);
        let adjusted = phys.saturating_add(self.line_offset);
        usize::try_from(adjusted).unwrap_or(1)
    }

    fn set_line_directive(&mut self, physical_line_of_directive: usize, target_next_line: usize) {
        // The next physical line is `physical_line_of_directive + 1`, and we want
        // `logical_line(physical_line_of_directive + 1) == target_next_line`.
        let next_phys =
            isize::try_from(physical_line_of_directive.saturating_add(1)).unwrap_or(isize::MAX);
        let target = isize::try_from(target_next_line).unwrap_or(isize::MAX);
        self.line_offset = target.saturating_sub(next_phys);
    }
}

struct Engine<'a> {
    config: &'a CppConfig,
    macros: BTreeMap<String, MacroDef>,
    output: String,
    included_files: Vec<String>,
}

impl<'a> Engine<'a> {
    fn new(config: &'a CppConfig) -> Result<Self, CppError> {
        let mut engine = Self {
            config,
            macros: BTreeMap::new(),
            output: String::new(),
            included_files: Vec::new(),
        };
        for (name, value) in &config.predefines {
            if !is_valid_identifier(name) {
                return Err(CppError::new(
                    "<predefine>",
                    1,
                    format!("invalid predefined macro name `{name}`"),
                ));
            }
            if is_unchangeable_builtin(name) {
                return Err(CppError::new(
                    "<predefine>",
                    1,
                    format!("cannot redefine built-in macro `{name}`"),
                ));
            }
            let body = lex_tokens_flat("<predefine>", value, 1)?;
            engine.macros.insert(
                name.clone(),
                MacroDef {
                    kind: MacroKind::Object,
                    body,
                },
            );
        }
        Ok(engine)
    }

    fn emit_line_marker(&mut self, line: usize, file: &str) {
        if self.config.emit_line_markers == LineMarkerMode::Emit {
            let escaped = escape_c_string(file);
            let _ = writeln!(self.output, "#line {line} \"{escaped}\"");
        }
    }

    fn process_unit(
        &mut self,
        filename: &str,
        source: &str,
        depth: usize,
        resolver: &mut dyn IncludeResolver,
    ) -> Result<(), CppError> {
        let lines = lex_lines(filename, source)?;
        let mut loc = SourceLocation::new(filename);
        let mut cond_stack: Vec<CondFrame> = Vec::new();

        self.emit_line_marker(1, &loc.logical_file);

        let mut idx = 0;
        while idx < lines.len() {
            let logical_line = loc.logical_line(lines[idx].start_line);
            let is_directive = lines[idx].tokens.first().is_some_and(|t| t.is_punct("#"));

            if is_directive {
                let directive_tokens = &lines[idx].tokens;
                let phys_line = lines[idx].start_line;
                self.handle_directive(
                    directive_tokens,
                    phys_line,
                    logical_line,
                    &mut loc,
                    &mut cond_stack,
                    depth,
                    resolver,
                )?;
                idx += 1;
                continue;
            }

            if !is_branch_active(&cond_stack) {
                idx += 1;
                continue;
            }

            // Collect tokens for this logical line, allowing multi-line function-like
            // macro invocations to consume subsequent non-directive lines.
            let mut stream: Vec<Token> = lines[idx].tokens.clone();
            idx += 1;
            let expanded = self.expand_line_stream(
                &mut stream,
                &lines,
                &mut idx,
                &loc,
                IfExpandMode::Normal,
                0,
            )?;

            if !expanded.is_empty() {
                render_tokens(&expanded, &mut self.output);
                self.output.push('\n');
            }
        }

        if let Some(unclosed) = cond_stack.last() {
            return Err(CppError::new(
                &loc.logical_file,
                unclosed.start_line,
                "unterminated #if/#ifdef/#ifndef directive",
            ));
        }

        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "directive dispatch needs source location, conditional stack, depth, and resolver"
    )]
    fn handle_directive(
        &mut self,
        tokens: &[Token],
        phys_line: usize,
        logical_line: usize,
        loc: &mut SourceLocation,
        cond_stack: &mut Vec<CondFrame>,
        depth: usize,
        resolver: &mut dyn IncludeResolver,
    ) -> Result<(), CppError> {
        // Null directive `#`
        let Some(kw_tok) = tokens.get(1) else {
            return Ok(());
        };
        if kw_tok.kind != TokenKind::Ident {
            if is_branch_active(cond_stack) {
                return Err(CppError::new(
                    &loc.logical_file,
                    logical_line,
                    format!("invalid preprocessing directive `#{}`", kw_tok.text),
                ));
            }
            return Ok(());
        }

        let kw = kw_tok.text.as_str();
        let rest = &tokens[2..];

        // Conditional directives are processed even in inactive branches to track nesting.
        if matches!(kw, "if" | "ifdef" | "ifndef" | "elif" | "else" | "endif") {
            return self.handle_conditional_directive(kw, rest, loc, logical_line, cond_stack);
        }

        if !is_branch_active(cond_stack) {
            return Ok(());
        }

        match kw {
            "define" => self.handle_define(rest, loc, logical_line),
            "undef" => self.handle_undef(rest, loc, logical_line),
            "include" => self.handle_include(rest, phys_line, logical_line, loc, depth, resolver),
            "error" => {
                let mut msg = String::new();
                render_tokens(rest, &mut msg);
                Err(CppError::new(
                    &loc.logical_file,
                    logical_line,
                    format!("#error {msg}").trim_end().to_owned(),
                ))
            }
            "warning" => Ok(()),
            "line" => self.handle_line_directive(rest, phys_line, logical_line, loc),
            "pragma" => {
                self.output.push_str("#pragma");
                if !rest.is_empty() {
                    self.output.push(' ');
                    let mut normalized = rest.to_vec();
                    if let Some(first) = normalized.first_mut() {
                        first.leading_space = LeadingSpace::None;
                    }
                    render_tokens(&normalized, &mut self.output);
                }
                self.output.push('\n');
                Ok(())
            }
            _ => Err(CppError::new(
                &loc.logical_file,
                logical_line,
                format!("unknown preprocessor directive `#{kw}`"),
            )),
        }
    }

    fn handle_elif_directive(
        &mut self,
        rest: &[Token],
        loc: &SourceLocation,
        logical_line: usize,
        cond_stack: &mut [CondFrame],
    ) -> Result<(), CppError> {
        let Some(top) = cond_stack.last_mut() else {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#elif without matching #if",
            ));
        };
        if top.else_seen == ElseSeen::Yes {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#elif after #else",
            ));
        }
        if top.parent_active == BranchActivity::Inactive {
            return Ok(());
        }
        match top.branch {
            CondBranch::Active | CondBranch::Done => {
                top.branch = CondBranch::Done;
            }
            CondBranch::Waiting => {
                let cond_true = self.eval_if_expr(rest, loc, logical_line)?;
                if cond_true {
                    top.branch = CondBranch::Active;
                }
            }
        }
        Ok(())
    }

    fn handle_else_directive(
        rest: &[Token],
        loc: &SourceLocation,
        logical_line: usize,
        cond_stack: &mut [CondFrame],
    ) -> Result<(), CppError> {
        let Some(top) = cond_stack.last_mut() else {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#else without matching #if",
            ));
        };
        if top.else_seen == ElseSeen::Yes {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "duplicate #else directive",
            ));
        }
        if top.parent_active == BranchActivity::Active && !rest.is_empty() {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "unexpected tokens after #else",
            ));
        }
        top.else_seen = ElseSeen::Yes;
        if top.parent_active == BranchActivity::Active {
            top.branch = match top.branch {
                CondBranch::Waiting => CondBranch::Active,
                CondBranch::Active | CondBranch::Done => CondBranch::Done,
            };
        }
        Ok(())
    }

    fn handle_conditional_directive(
        &mut self,
        kw: &str,
        rest: &[Token],
        loc: &SourceLocation,
        logical_line: usize,
        cond_stack: &mut Vec<CondFrame>,
    ) -> Result<(), CppError> {
        match kw {
            "if" | "ifdef" | "ifndef" => {
                let parent = if is_branch_active(cond_stack) {
                    BranchActivity::Active
                } else {
                    BranchActivity::Inactive
                };
                if parent == BranchActivity::Inactive {
                    cond_stack.push(CondFrame {
                        parent_active: BranchActivity::Inactive,
                        branch: CondBranch::Done,
                        else_seen: ElseSeen::No,
                        start_line: logical_line,
                    });
                    return Ok(());
                }
                let cond_true = match kw {
                    "ifdef" => self.eval_ifdef(rest, loc, logical_line)?,
                    "ifndef" => !self.eval_ifdef(rest, loc, logical_line)?,
                    _ => self.eval_if_expr(rest, loc, logical_line)?,
                };
                cond_stack.push(CondFrame {
                    parent_active: BranchActivity::Active,
                    branch: if cond_true {
                        CondBranch::Active
                    } else {
                        CondBranch::Waiting
                    },
                    else_seen: ElseSeen::No,
                    start_line: logical_line,
                });
            }
            "elif" => self.handle_elif_directive(rest, loc, logical_line, cond_stack)?,
            "else" => Self::handle_else_directive(rest, loc, logical_line, cond_stack)?,
            "endif" => {
                if cond_stack.pop().is_none() {
                    return Err(CppError::new(
                        &loc.logical_file,
                        logical_line,
                        "#endif without matching #if",
                    ));
                }
                if is_branch_active(cond_stack) && !rest.is_empty() {
                    return Err(CppError::new(
                        &loc.logical_file,
                        logical_line,
                        "unexpected tokens after #endif",
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_define(
        &mut self,
        rest: &[Token],
        loc: &SourceLocation,
        logical_line: usize,
    ) -> Result<(), CppError> {
        let Some(name_tok) = rest.first() else {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#define requires a macro name",
            ));
        };
        if name_tok.kind != TokenKind::Ident {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                format!("#define name `{}` is not an identifier", name_tok.text),
            ));
        }
        if is_unchangeable_builtin(&name_tok.text) {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                format!("cannot redefine built-in macro `{}`", name_tok.text),
            ));
        }

        let (kind, body_start) = if let Some(lp) = rest.get(1)
            && lp.is_punct("(")
            && lp.leading_space == LeadingSpace::None
        {
            parse_macro_params(rest, loc, logical_line)?
        } else {
            (MacroKind::Object, 1)
        };

        let mut body = rest[body_start..].to_vec();
        if let Some(first) = body.first_mut() {
            first.leading_space = LeadingSpace::None;
        }
        validate_macro_body(&kind, &body, loc, logical_line)?;

        self.macros
            .insert(name_tok.text.clone(), MacroDef { kind, body });
        Ok(())
    }

    fn handle_undef(
        &mut self,
        rest: &[Token],
        loc: &SourceLocation,
        logical_line: usize,
    ) -> Result<(), CppError> {
        let Some(name_tok) = rest.first() else {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#undef requires a macro name",
            ));
        };
        if name_tok.kind != TokenKind::Ident || rest.len() > 1 {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "syntax error in #undef",
            ));
        }
        if is_unchangeable_builtin(&name_tok.text) {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                format!("cannot #undef built-in macro `{}`", name_tok.text),
            ));
        }
        self.macros.remove(&name_tok.text);
        Ok(())
    }

    fn handle_include(
        &mut self,
        rest: &[Token],
        phys_line: usize,
        logical_line: usize,
        loc: &SourceLocation,
        depth: usize,
        resolver: &mut dyn IncludeResolver,
    ) -> Result<(), CppError> {
        if rest.is_empty() {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#include expects \"FILENAME\" or <FILENAME>",
            ));
        }

        // If the first token isn't `"..."` or `<`, macro-expand the directive tokens first.
        let expanded_storage;
        let tokens = if rest[0].kind == TokenKind::StringLit || rest[0].is_punct("<") {
            rest
        } else {
            expanded_storage = self.expand_tokens_flat(rest, loc, IfExpandMode::Normal, 0)?;
            expanded_storage.as_slice()
        };

        let (kind, path) = parse_include_target(tokens, loc, logical_line)?;

        if depth >= self.config.max_include_depth {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                format!(
                    "#include nested too deeply (limit {}) while including `{path}`",
                    self.config.max_include_depth
                ),
            ));
        }

        let Some((resolved_name, content)) = resolver.resolve(&path, kind, &loc.logical_file)
        else {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                format!("include file not found: `{path}`"),
            ));
        };

        self.included_files.push(resolved_name.clone());
        self.process_unit(&resolved_name, &content, depth + 1, resolver)?;

        let resume_line = loc.logical_line(phys_line.saturating_add(1));
        self.emit_line_marker(resume_line, &loc.logical_file);
        Ok(())
    }

    fn handle_line_directive(
        &mut self,
        rest: &[Token],
        phys_line: usize,
        logical_line: usize,
        loc: &mut SourceLocation,
    ) -> Result<(), CppError> {
        let expanded = self.expand_tokens_flat(rest, loc, IfExpandMode::Normal, 0)?;
        let Some(num_tok) = expanded.first() else {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#line requires a line number",
            ));
        };
        if num_tok.kind != TokenKind::Number {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                format!("invalid line number `{}` in #line", num_tok.text),
            ));
        }
        let target_line: usize = num_tok.text.parse().map_err(|parse_err| {
            CppError::new(
                &loc.logical_file,
                logical_line,
                format!(
                    "invalid line number `{}` in #line: {parse_err}",
                    num_tok.text
                ),
            )
        })?;
        if target_line == 0 {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#line number must be positive",
            ));
        }

        match expanded.len() {
            1 => {}
            2 => {
                let file_tok = &expanded[1];
                if file_tok.kind != TokenKind::StringLit || file_tok.text.starts_with('L') {
                    return Err(CppError::new(
                        &loc.logical_file,
                        logical_line,
                        "expected string literal filename in #line",
                    ));
                }
                let unquoted = unquote_c_string(&file_tok.text);
                loc.logical_file = unquoted;
            }
            _ => {
                return Err(CppError::new(
                    &loc.logical_file,
                    logical_line,
                    "unexpected trailing tokens in #line directive",
                ));
            }
        }

        loc.set_line_directive(phys_line, target_line);
        self.emit_line_marker(target_line, &loc.logical_file);
        Ok(())
    }

    fn eval_ifdef(
        &self,
        rest: &[Token],
        loc: &SourceLocation,
        logical_line: usize,
    ) -> Result<bool, CppError> {
        let Some(tok) = rest.first() else {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#ifdef/#ifndef requires a macro name",
            ));
        };
        if tok.kind != TokenKind::Ident || rest.len() > 1 {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "syntax error in #ifdef/#ifndef",
            ));
        }
        Ok(self.is_macro_defined(&tok.text))
    }

    fn eval_if_expr(
        &mut self,
        rest: &[Token],
        loc: &SourceLocation,
        logical_line: usize,
    ) -> Result<bool, CppError> {
        if rest.is_empty() {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "#if/#elif requires a constant expression",
            ));
        }
        let expanded = self.expand_tokens_flat(rest, loc, IfExpandMode::IfCondition, 0)?;
        let val = eval_constant_expr(&expanded, &loc.logical_file, logical_line)?;
        Ok(val.is_nonzero())
    }

    fn is_macro_defined(&self, name: &str) -> bool {
        self.macros.contains_key(name) || matches!(name, "__LINE__" | "__FILE__")
    }

    fn expand_tokens_flat(
        &self,
        tokens: &[Token],
        loc: &SourceLocation,
        mode: IfExpandMode,
        depth: usize,
    ) -> Result<Vec<Token>, CppError> {
        let mut stream = tokens.to_vec();
        let empty_lines: [LogicalLine; 0] = [];
        let mut idx = 0;
        self.expand_line_stream(&mut stream, &empty_lines, &mut idx, loc, mode, depth)
    }

    fn expand_line_stream(
        &self,
        stream: &mut Vec<Token>,
        lines: &[LogicalLine],
        next_line_idx: &mut usize,
        loc: &SourceLocation,
        mode: IfExpandMode,
        depth: usize,
    ) -> Result<Vec<Token>, CppError> {
        if depth > self.config.max_macro_depth {
            let line = stream.first().map_or(1, |t| loc.logical_line(t.line));
            return Err(CppError::new(
                &loc.logical_file,
                line,
                format!(
                    "maximum macro expansion depth ({}) exceeded",
                    self.config.max_macro_depth
                ),
            ));
        }

        let mut output = Vec::new();
        let mut pos = 0;

        while pos < stream.len() {
            let tok = &stream[pos];

            if tok.kind != TokenKind::Ident {
                output.push(tok.clone());
                pos += 1;
                continue;
            }

            // Special handling of `defined X` and `defined(X)` inside `#if`/`#elif`
            if mode == IfExpandMode::IfCondition && tok.text == "defined" {
                let (val_tok, consumed) = self.eval_defined_operator(stream, pos, loc)?;
                output.push(val_tok);
                pos += consumed;
                continue;
            }

            // Built-in dynamic macros: __LINE__ and __FILE__
            if tok.text == "__LINE__" && !tok.hide_set.contains("__LINE__") {
                let line_num = loc.logical_line(tok.line);
                let mut repl = Token::new(
                    TokenKind::Number,
                    line_num.to_string(),
                    tok.leading_space,
                    tok.line,
                );
                repl.hide_set.clone_from(&tok.hide_set);
                output.push(repl);
                pos += 1;
                continue;
            }
            if tok.text == "__FILE__" && !tok.hide_set.contains("__FILE__") {
                let escaped = escape_c_string(&loc.logical_file);
                let mut repl = Token::new(
                    TokenKind::StringLit,
                    format!("\"{escaped}\""),
                    tok.leading_space,
                    tok.line,
                );
                repl.hide_set.clone_from(&tok.hide_set);
                output.push(repl);
                pos += 1;
                continue;
            }

            // Blue-paint recursion guard
            if tok.hide_set.contains(&tok.text) || !self.macros.contains_key(&tok.text) {
                output.push(tok.clone());
                pos += 1;
                continue;
            }

            if !self.try_expand_macro_at(stream, pos, lines, next_line_idx, loc, depth)? {
                // Function-like macro name not followed by `(`.
                output.push(stream[pos].clone());
                pos += 1;
            }
        }

        Ok(output)
    }

    fn try_expand_macro_at(
        &self,
        stream: &mut Vec<Token>,
        pos: usize,
        lines: &[LogicalLine],
        next_line_idx: &mut usize,
        loc: &SourceLocation,
        depth: usize,
    ) -> Result<bool, CppError> {
        let tok = &stream[pos];
        let macro_name = tok.text.clone();
        let call_space = tok.leading_space;
        let call_line = tok.line;
        let call_hide_set = tok.hide_set.clone();

        let Some(macro_def) = self.macros.get(&macro_name) else {
            return Ok(false);
        };

        match &macro_def.kind {
            MacroKind::Object => {
                let mut replacement = substitute_object_macro(&macro_def.body, call_line, loc)?;
                let mut new_hs = call_hide_set;
                new_hs.insert(macro_name);

                if depth >= self.config.max_macro_depth
                    || new_hs.len() > self.config.max_macro_depth
                {
                    return Err(CppError::new(
                        &loc.logical_file,
                        loc.logical_line(call_line),
                        format!(
                            "maximum macro expansion depth ({}) exceeded",
                            self.config.max_macro_depth
                        ),
                    ));
                }

                apply_hide_set_and_space(&mut replacement, &new_hs, call_space);
                stream.splice(pos..=pos, replacement);
                Ok(true)
            }
            MacroKind::Function { params, variadic } => {
                if pos + 1 >= stream.len() && next_line_starts_with_lparen(lines, *next_line_idx) {
                    let mut next_toks = lines[*next_line_idx].tokens.clone();
                    if let Some(first) = next_toks.first_mut() {
                        first.leading_space = LeadingSpace::Space;
                    }
                    stream.append(&mut next_toks);
                    *next_line_idx += 1;
                }

                if !stream.get(pos + 1).is_some_and(|t| t.is_punct("(")) {
                    return Ok(false);
                }

                let gathered =
                    gather_macro_args(stream, pos, lines, next_line_idx, params, *variadic, loc)?;

                let mut replacement = self.substitute_function_macro(
                    macro_def,
                    params,
                    *variadic,
                    &gathered.args,
                    call_line,
                    loc,
                    depth + 1,
                )?;

                let mut new_hs: BTreeSet<String> = call_hide_set
                    .intersection(&gathered.rparen_hide_set)
                    .cloned()
                    .collect();
                new_hs.insert(macro_name);

                if new_hs.len() > self.config.max_macro_depth {
                    return Err(CppError::new(
                        &loc.logical_file,
                        loc.logical_line(call_line),
                        format!(
                            "maximum macro expansion depth ({}) exceeded",
                            self.config.max_macro_depth
                        ),
                    ));
                }

                apply_hide_set_and_space(&mut replacement, &new_hs, call_space);
                stream.splice(pos..gathered.end_pos, replacement);
                Ok(true)
            }
        }
    }

    fn eval_defined_operator(
        &self,
        stream: &[Token],
        pos: usize,
        loc: &SourceLocation,
    ) -> Result<(Token, usize), CppError> {
        let def_tok = &stream[pos];
        let line = loc.logical_line(def_tok.line);
        let Some(next) = stream.get(pos + 1) else {
            return Err(CppError::new(
                &loc.logical_file,
                line,
                "`defined` operator requires a macro name",
            ));
        };

        let (name, consumed) = if next.kind == TokenKind::Ident {
            (&next.text, 2)
        } else if next.is_punct("(") {
            let Some(ident) = stream.get(pos + 2) else {
                return Err(CppError::new(
                    &loc.logical_file,
                    line,
                    "expected identifier after `defined(`",
                ));
            };
            let Some(rparen) = stream.get(pos + 3) else {
                return Err(CppError::new(
                    &loc.logical_file,
                    line,
                    "expected `)` after `defined(identifier`",
                ));
            };
            if ident.kind != TokenKind::Ident || !rparen.is_punct(")") {
                return Err(CppError::new(
                    &loc.logical_file,
                    line,
                    "invalid syntax for `defined(...)`",
                ));
            }
            (&ident.text, 4)
        } else {
            return Err(CppError::new(
                &loc.logical_file,
                line,
                "invalid syntax for `defined` operator",
            ));
        };

        let val = if self.is_macro_defined(name) {
            "1"
        } else {
            "0"
        };
        Ok((
            Token::new(
                TokenKind::Number,
                val.to_owned(),
                def_tok.leading_space,
                def_tok.line,
            ),
            consumed,
        ))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "function-like macro substitution carries definition, signature, raw args, call site, and depth"
    )]
    fn substitute_function_macro(
        &self,
        macro_def: &MacroDef,
        params: &[String],
        variadic: Variadic,
        args: &[Vec<Token>],
        call_line: usize,
        loc: &SourceLocation,
        depth: usize,
    ) -> Result<Vec<Token>, CppError> {
        let body = &macro_def.body;
        let mut items = Vec::with_capacity(body.len());
        let mut i = 0;

        while i < body.len() {
            let tok = &body[i];

            // `# param` stringizing operator
            if tok.is_punct("#")
                && let Some(param_tok) = body.get(i + 1)
                && let Some(arg_idx) = lookup_param(params, variadic, &param_tok.text)
            {
                let mut str_tok = stringify_tokens(&args[arg_idx], call_line);
                str_tok.leading_space = tok.leading_space;
                items.push(SubstItem::Tokens(vec![str_tok]));
                i += 2;
                continue;
            }

            // `##` paste operator from the macro definition body
            if tok.is_punct("##") {
                items.push(SubstItem::Paste);
                i += 1;
                continue;
            }

            // Parameter reference
            if tok.kind == TokenKind::Ident
                && let Some(arg_idx) = lookup_param(params, variadic, &tok.text)
            {
                let adj_left = i > 0 && body[i - 1].is_punct("##");
                let adj_right = body.get(i + 1).is_some_and(|t| t.is_punct("##"));

                let mut subst = if adj_left || adj_right {
                    // C99 6.10.3.1: arguments adjacent to `##` are NOT pre-expanded.
                    args[arg_idx].clone()
                } else {
                    self.expand_tokens_flat(&args[arg_idx], loc, IfExpandMode::Normal, depth)?
                };
                if let Some(first) = subst.first_mut() {
                    first.leading_space = tok.leading_space;
                }
                items.push(SubstItem::Tokens(subst));
                i += 1;
                continue;
            }

            let mut cloned = tok.clone();
            cloned.line = call_line;
            items.push(SubstItem::Tokens(vec![cloned]));
            i += 1;
        }

        resolve_token_pastes(
            items,
            &loc.logical_file,
            loc.logical_line(call_line),
            call_line,
        )
    }
}

enum SubstItem {
    Tokens(Vec<Token>),
    Paste,
}

fn parse_macro_params(
    rest: &[Token],
    loc: &SourceLocation,
    logical_line: usize,
) -> Result<(MacroKind, usize), CppError> {
    let mut pos = 2; // skip macro name and `(`
    let mut params = Vec::new();
    let mut variadic = Variadic::No;
    if !rest.get(pos).is_some_and(|t| t.is_punct(")")) {
        loop {
            let Some(tok) = rest.get(pos) else {
                return Err(CppError::new(
                    &loc.logical_file,
                    logical_line,
                    "unterminated macro parameter list",
                ));
            };
            if tok.is_punct("...") {
                variadic = Variadic::Yes;
                pos += 1;
                if !rest.get(pos).is_some_and(|t| t.is_punct(")")) {
                    return Err(CppError::new(
                        &loc.logical_file,
                        logical_line,
                        "`...` must be the last macro parameter",
                    ));
                }
                break;
            }
            if tok.kind != TokenKind::Ident {
                return Err(CppError::new(
                    &loc.logical_file,
                    logical_line,
                    format!("expected macro parameter name, found `{}`", tok.text),
                ));
            }
            if params.contains(&tok.text) {
                return Err(CppError::new(
                    &loc.logical_file,
                    logical_line,
                    format!("duplicate macro parameter `{}`", tok.text),
                ));
            }
            params.push(tok.text.clone());
            pos += 1;

            let Some(sep) = rest.get(pos) else {
                return Err(CppError::new(
                    &loc.logical_file,
                    logical_line,
                    "unterminated macro parameter list",
                ));
            };
            if sep.is_punct(")") {
                break;
            }
            if sep.is_punct(",") {
                pos += 1;
            } else {
                return Err(CppError::new(
                    &loc.logical_file,
                    logical_line,
                    format!(
                        "expected `,` or `)` in macro parameter list, found `{}`",
                        sep.text
                    ),
                ));
            }
        }
    }
    Ok((MacroKind::Function { params, variadic }, pos + 1))
}

fn validate_macro_body(
    kind: &MacroKind,
    body: &[Token],
    loc: &SourceLocation,
    logical_line: usize,
) -> Result<(), CppError> {
    if body.first().is_some_and(|t| t.is_punct("##"))
        || body.last().is_some_and(|t| t.is_punct("##"))
    {
        return Err(CppError::new(
            &loc.logical_file,
            logical_line,
            "`##` cannot appear at either end of a macro expansion",
        ));
    }
    if let MacroKind::Function { params, variadic } = kind {
        for i in 0..body.len() {
            if body[i].is_punct("#") {
                let valid_param = body.get(i + 1).is_some_and(|next| {
                    next.kind == TokenKind::Ident
                        && (params.contains(&next.text)
                            || (*variadic == Variadic::Yes && next.text == "__VA_ARGS__"))
                });
                if !valid_param {
                    return Err(CppError::new(
                        &loc.logical_file,
                        logical_line,
                        "`#` is not followed by a macro parameter",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn substitute_object_macro(
    body: &[Token],
    call_line: usize,
    loc: &SourceLocation,
) -> Result<Vec<Token>, CppError> {
    let mut items = Vec::with_capacity(body.len());
    for tok in body {
        if tok.is_punct("##") {
            items.push(SubstItem::Paste);
        } else {
            let mut cloned = tok.clone();
            cloned.line = call_line;
            items.push(SubstItem::Tokens(vec![cloned]));
        }
    }
    resolve_token_pastes(
        items,
        &loc.logical_file,
        loc.logical_line(call_line),
        call_line,
    )
}

fn resolve_token_pastes(
    items: Vec<SubstItem>,
    filename: &str,
    logical_line: usize,
    call_line: usize,
) -> Result<Vec<Token>, CppError> {
    // Fold left-to-right over `SubstItem::Paste` separators.
    let mut groups: Vec<Vec<Token>> = Vec::new();
    let mut pending_paste = false;

    for item in items {
        match item {
            SubstItem::Paste => {
                pending_paste = true;
            }
            SubstItem::Tokens(mut rhs_group) => {
                if !pending_paste {
                    groups.push(rhs_group);
                    continue;
                }
                pending_paste = false;
                let Some(lhs_group) = groups.last_mut() else {
                    groups.push(rhs_group);
                    continue;
                };

                // Placemarker semantics: if either side is empty, result is the other side.
                if lhs_group.is_empty() {
                    *lhs_group = rhs_group;
                    continue;
                }
                if rhs_group.is_empty() {
                    continue;
                }

                let Some(lhs) = lhs_group.pop() else {
                    continue;
                };
                let rhs = rhs_group.remove(0);
                let pasted = paste_two_tokens(&lhs, &rhs, filename, logical_line, call_line)?;
                lhs_group.push(pasted);
                lhs_group.append(&mut rhs_group);
            }
        }
    }

    let mut out = Vec::new();
    for mut g in groups {
        out.append(&mut g);
    }
    Ok(out)
}

fn paste_two_tokens(
    lhs: &Token,
    rhs: &Token,
    filename: &str,
    logical_line: usize,
    call_line: usize,
) -> Result<Token, CppError> {
    let mut combined = String::with_capacity(lhs.text.len() + rhs.text.len());
    combined.push_str(&lhs.text);
    combined.push_str(&rhs.text);

    let lexed = lex_tokens_flat(filename, &combined, call_line)?;
    if lexed.len() != 1 {
        return Err(CppError::new(
            filename,
            logical_line,
            format!(
                "pasting `{}` and `{}` does not give a valid preprocessing token",
                lhs.text, rhs.text
            ),
        ));
    }
    let Some(mut tok) = lexed.into_iter().next() else {
        return Err(CppError::new(
            filename,
            logical_line,
            "empty token produced by `##`",
        ));
    };
    tok.leading_space = lhs.leading_space;
    tok.line = call_line;
    tok.hide_set = lhs.hide_set.intersection(&rhs.hide_set).cloned().collect();
    Ok(tok)
}

fn stringify_tokens(tokens: &[Token], call_line: usize) -> Token {
    let mut out = String::with_capacity(16);
    out.push('"');
    for (idx, tok) in tokens.iter().enumerate() {
        if idx > 0 && tok.leading_space == LeadingSpace::Space {
            out.push(' ');
        }
        let needs_escape = matches!(tok.kind, TokenKind::StringLit | TokenKind::CharLit);
        if needs_escape {
            for ch in tok.text.chars() {
                if ch == '"' || ch == '\\' {
                    out.push('\\');
                }
                out.push(ch);
            }
        } else {
            out.push_str(&tok.text);
        }
    }
    out.push('"');
    Token::new(TokenKind::StringLit, out, LeadingSpace::None, call_line)
}

struct GatheredArgs {
    args: Vec<Vec<Token>>,
    end_pos: usize,
    rparen_hide_set: BTreeSet<String>,
}

fn next_line_starts_with_lparen(lines: &[LogicalLine], next_line_idx: usize) -> bool {
    lines.get(next_line_idx).is_some_and(|line| {
        !line.tokens.first().is_some_and(|t| t.is_punct("#"))
            && line.tokens.first().is_some_and(|t| t.is_punct("("))
    })
}

fn gather_macro_args(
    stream: &mut Vec<Token>,
    macro_pos: usize,
    lines: &[LogicalLine],
    next_line_idx: &mut usize,
    params: &[String],
    variadic: Variadic,
    loc: &SourceLocation,
) -> Result<GatheredArgs, CppError> {
    let macro_name = stream[macro_pos].text.clone();
    let call_line = loc.logical_line(stream[macro_pos].line);

    let mut cur = macro_pos + 2; // skip macro name and `(`
    let mut paren_depth: usize = 1;
    let mut raw_args: Vec<Vec<Token>> = Vec::new();
    let mut current_arg: Vec<Token> = Vec::new();
    let mut saw_any_tokens_in_parens = false;
    let rparen_hide_set: BTreeSet<String>;

    loop {
        while cur >= stream.len() {
            if *next_line_idx >= lines.len() {
                return Err(CppError::new(
                    &loc.logical_file,
                    call_line,
                    format!("unterminated argument list invoking macro `{macro_name}`"),
                ));
            }
            let next_line = &lines[*next_line_idx];
            if next_line.tokens.first().is_some_and(|t| t.is_punct("#")) {
                return Err(CppError::new(
                    &loc.logical_file,
                    loc.logical_line(next_line.start_line),
                    format!("directive inside macro `{macro_name}` argument list"),
                ));
            }
            let mut next_toks = next_line.tokens.clone();
            if let Some(first) = next_toks.first_mut() {
                first.leading_space = LeadingSpace::Space;
            }
            stream.append(&mut next_toks);
            *next_line_idx += 1;
        }

        let tok = &stream[cur];
        if tok.is_punct("(") {
            paren_depth += 1;
            saw_any_tokens_in_parens = true;
            current_arg.push(tok.clone());
            cur += 1;
        } else if tok.is_punct(")") {
            paren_depth -= 1;
            if paren_depth == 0 {
                rparen_hide_set = tok.hide_set.clone();
                cur += 1;
                if saw_any_tokens_in_parens || !raw_args.is_empty() {
                    normalize_arg_leading_space(&mut current_arg);
                    raw_args.push(current_arg);
                }
                break;
            }
            saw_any_tokens_in_parens = true;
            current_arg.push(tok.clone());
            cur += 1;
        } else if tok.is_punct(",") && paren_depth == 1 {
            // For variadic macros, commas beyond fixed params stay in `__VA_ARGS__`.
            if variadic == Variadic::Yes && raw_args.len() >= params.len() {
                saw_any_tokens_in_parens = true;
                current_arg.push(tok.clone());
            } else {
                saw_any_tokens_in_parens = true;
                normalize_arg_leading_space(&mut current_arg);
                raw_args.push(std::mem::take(&mut current_arg));
            }
            cur += 1;
        } else {
            saw_any_tokens_in_parens = true;
            current_arg.push(tok.clone());
            cur += 1;
        }
    }

    validate_macro_arity(
        &mut raw_args,
        params.len(),
        variadic,
        &macro_name,
        loc,
        call_line,
    )?;

    Ok(GatheredArgs {
        args: raw_args,
        end_pos: cur,
        rparen_hide_set,
    })
}

fn validate_macro_arity(
    raw_args: &mut Vec<Vec<Token>>,
    param_count: usize,
    variadic: Variadic,
    macro_name: &str,
    loc: &SourceLocation,
    call_line: usize,
) -> Result<(), CppError> {
    match variadic {
        Variadic::No => {
            if param_count == 1 && raw_args.is_empty() {
                raw_args.push(Vec::new());
            }
            if raw_args.len() != param_count {
                return Err(CppError::new(
                    &loc.logical_file,
                    call_line,
                    format!(
                        "macro `{macro_name}` expects {param_count} argument(s), got {}",
                        raw_args.len()
                    ),
                ));
            }
        }
        Variadic::Yes => {
            if raw_args.len() == param_count {
                raw_args.push(Vec::new());
            } else if raw_args.len() < param_count {
                return Err(CppError::new(
                    &loc.logical_file,
                    call_line,
                    format!(
                        "variadic macro `{macro_name}` expects at least {param_count} argument(s), got {}",
                        raw_args.len()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn normalize_arg_leading_space(arg: &mut [Token]) {
    if let Some(first) = arg.first_mut() {
        first.leading_space = LeadingSpace::None;
    }
}

fn apply_hide_set_and_space(
    tokens: &mut [Token],
    hide_set: &BTreeSet<String>,
    first_space: LeadingSpace,
) {
    for tok in tokens.iter_mut() {
        for name in hide_set {
            tok.hide_set.insert(name.clone());
        }
    }
    if let Some(first) = tokens.first_mut() {
        first.leading_space = first_space;
    }
}

fn lookup_param(params: &[String], variadic: Variadic, name: &str) -> Option<usize> {
    if let Some(idx) = params.iter().position(|p| p == name) {
        return Some(idx);
    }
    if variadic == Variadic::Yes && name == "__VA_ARGS__" {
        return Some(params.len());
    }
    None
}

fn is_branch_active(cond_stack: &[CondFrame]) -> bool {
    cond_stack.last().is_none_or(|frame| {
        frame.parent_active == BranchActivity::Active && frame.branch == CondBranch::Active
    })
}

fn is_valid_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    is_ident_start(first) && chars.all(is_ident_continue)
}

fn is_unchangeable_builtin(name: &str) -> bool {
    matches!(name, "defined" | "__LINE__" | "__FILE__")
}

fn parse_include_target(
    tokens: &[Token],
    loc: &SourceLocation,
    logical_line: usize,
) -> Result<(IncludeKind, String), CppError> {
    let Some(first) = tokens.first() else {
        return Err(CppError::new(
            &loc.logical_file,
            logical_line,
            "missing filename in #include",
        ));
    };

    if first.kind == TokenKind::StringLit && !first.text.starts_with('L') {
        if tokens.len() > 1 {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "unexpected trailing tokens after #include filename",
            ));
        }
        let path = unquote_raw_header(&first.text);
        if path.is_empty() {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "empty filename in #include",
            ));
        }
        return Ok((IncludeKind::Quoted, path));
    }

    if first.is_punct("<") {
        let mut path = String::new();
        let mut idx = 1;
        let mut closed = false;
        while idx < tokens.len() {
            let tok = &tokens[idx];
            if tok.is_punct(">") {
                closed = true;
                idx += 1;
                break;
            }
            if !path.is_empty() && tok.leading_space == LeadingSpace::Space {
                path.push(' ');
            }
            path.push_str(&tok.text);
            idx += 1;
        }
        if !closed || idx != tokens.len() || path.is_empty() {
            return Err(CppError::new(
                &loc.logical_file,
                logical_line,
                "syntax error in #include <...>",
            ));
        }
        return Ok((IncludeKind::Angled, path));
    }

    Err(CppError::new(
        &loc.logical_file,
        logical_line,
        "syntax error in #include",
    ))
}

fn unquote_raw_header(lit: &str) -> String {
    if lit.len() >= 2 && lit.starts_with('"') && lit.ends_with('"') {
        lit[1..lit.len() - 1].to_owned()
    } else {
        lit.to_owned()
    }
}

fn unquote_c_string(lit: &str) -> String {
    let inner = unquote_raw_header(lit);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') | None => out.push('\\'),
                Some('"') => out.push('"'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn escape_c_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

// ============================================================================
// Output Rendering
// ============================================================================

fn render_tokens(tokens: &[Token], out: &mut String) {
    let mut prev: Option<&Token> = None;
    for tok in tokens {
        if let Some(p) = prev
            && (tok.leading_space == LeadingSpace::Space || needs_separator(p, tok))
        {
            out.push(' ');
        }
        out.push_str(&tok.text);
        prev = Some(tok);
    }
}

fn needs_separator(prev: &Token, next: &Token) -> bool {
    let prev_word = matches!(prev.kind, TokenKind::Ident | TokenKind::Number);
    let next_word = matches!(next.kind, TokenKind::Ident | TokenKind::Number);
    if prev_word && next_word {
        return true;
    }
    if prev.kind == TokenKind::Ident
        && prev.text == "L"
        && matches!(next.kind, TokenKind::StringLit | TokenKind::CharLit)
    {
        return true;
    }
    if prev.kind == TokenKind::Number
        && prev.text.ends_with(['e', 'E', 'p', 'P'])
        && (next.is_punct("+") || next.is_punct("-"))
    {
        return true;
    }
    if (prev.kind == TokenKind::Number && next.is_punct("."))
        || (prev.is_punct(".") && next.kind == TokenKind::Number)
    {
        return true;
    }
    if prev.kind == TokenKind::Punct && next.kind == TokenKind::Punct {
        return punct_pair_would_merge(&prev.text, &next.text);
    }
    false
}

fn punct_pair_would_merge(a: &str, b: &str) -> bool {
    matches!(
        (a, b),
        ("+" | "+=", "+" | "=" | "+=")
            | ("-" | "-=", "-" | "=" | ">" | "-=" | "->")
            | ("<" | "<<", "<" | "=" | "<=" | "<<")
            | (">" | ">>", ">" | "=" | ">=" | ">>")
            | ("=" | "!" | "*" | "%" | "^", "=" | "==")
            | ("&", "&" | "=" | "&&")
            | ("|", "|" | "=" | "||")
            | ("/", "/" | "*" | "=" | "==" | "*=")
            | ("#", "#" | "##")
            | (".", "." | "...")
    )
}

// ============================================================================
// C99 #if / #elif Constant Integer Expression Evaluator
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IntVal {
    Signed(i64),
    Unsigned(u64),
}

impl IntVal {
    fn is_nonzero(self) -> bool {
        match self {
            Self::Signed(v) => v != 0,
            Self::Unsigned(v) => v != 0,
        }
    }

    fn as_u64(self) -> u64 {
        match self {
            Self::Signed(v) => v.cast_unsigned(),
            Self::Unsigned(v) => v,
        }
    }

    fn is_unsigned(self) -> bool {
        matches!(self, Self::Unsigned(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EvalMode {
    Evaluate,
    Skip,
}

fn eval_constant_expr(tokens: &[Token], file: &str, line: usize) -> Result<IntVal, CppError> {
    let mut parser = ExprParser {
        tokens,
        pos: 0,
        file,
        line,
    };
    let val = parser.parse_comma(EvalMode::Evaluate)?;
    if let Some(extra) = parser.peek() {
        return Err(CppError::new(
            file,
            line,
            format!("unexpected token `{}` in #if expression", extra.text),
        ));
    }
    Ok(val)
}

struct ExprParser<'a> {
    tokens: &'a [Token],
    pos: usize,
    file: &'a str,
    line: usize,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn consume_punct(&mut self, punct: &str) -> bool {
        if self.peek().is_some_and(|t| t.is_punct(punct)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn err(&self, msg: impl Into<String>) -> CppError {
        CppError::new(self.file, self.line, msg)
    }

    fn parse_comma(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut val = self.parse_ternary(mode)?;
        while self.consume_punct(",") {
            val = self.parse_ternary(mode)?;
        }
        Ok(val)
    }

    fn parse_ternary(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let cond = self.parse_logical_or(mode)?;
        if !self.consume_punct("?") {
            return Ok(cond);
        }

        let (then_mode, else_mode) = match mode {
            EvalMode::Skip => (EvalMode::Skip, EvalMode::Skip),
            EvalMode::Evaluate => {
                if cond.is_nonzero() {
                    (EvalMode::Evaluate, EvalMode::Skip)
                } else {
                    (EvalMode::Skip, EvalMode::Evaluate)
                }
            }
        };

        let then_val = self.parse_comma(then_mode)?;
        if !self.consume_punct(":") {
            return Err(self.err("expected `:` in ternary `?:` expression"));
        }
        let else_val = self.parse_ternary(else_mode)?;

        if mode == EvalMode::Skip {
            return Ok(IntVal::Signed(0));
        }

        // C99 usual arithmetic conversions apply to the result type of `?:`
        let chosen = if cond.is_nonzero() {
            then_val
        } else {
            else_val
        };
        if then_val.is_unsigned() || else_val.is_unsigned() {
            Ok(IntVal::Unsigned(chosen.as_u64()))
        } else {
            Ok(chosen)
        }
    }

    fn parse_logical_or(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_logical_and(mode)?;
        while self.consume_punct("||") {
            let rhs_mode = match mode {
                EvalMode::Skip => EvalMode::Skip,
                EvalMode::Evaluate => {
                    if lhs.is_nonzero() {
                        EvalMode::Skip
                    } else {
                        EvalMode::Evaluate
                    }
                }
            };
            let rhs = self.parse_logical_and(rhs_mode)?;
            if mode == EvalMode::Evaluate {
                lhs = IntVal::Signed(i64::from(lhs.is_nonzero() || rhs.is_nonzero()));
            }
        }
        Ok(lhs)
    }

    fn parse_logical_and(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_bit_or(mode)?;
        while self.consume_punct("&&") {
            let rhs_mode = match mode {
                EvalMode::Skip => EvalMode::Skip,
                EvalMode::Evaluate => {
                    if lhs.is_nonzero() {
                        EvalMode::Evaluate
                    } else {
                        EvalMode::Skip
                    }
                }
            };
            let rhs = self.parse_bit_or(rhs_mode)?;
            if mode == EvalMode::Evaluate {
                lhs = IntVal::Signed(i64::from(lhs.is_nonzero() && rhs.is_nonzero()));
            }
        }
        Ok(lhs)
    }

    fn parse_bit_or(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_bit_xor(mode)?;
        while self.consume_punct("|") {
            let rhs = self.parse_bit_xor(mode)?;
            if mode == EvalMode::Evaluate {
                lhs = eval_bitwise_or(lhs, rhs);
            }
        }
        Ok(lhs)
    }

    fn parse_bit_xor(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_bit_and(mode)?;
        while self.consume_punct("^") {
            let rhs = self.parse_bit_and(mode)?;
            if mode == EvalMode::Evaluate {
                lhs = eval_bitwise_xor(lhs, rhs);
            }
        }
        Ok(lhs)
    }

    fn parse_bit_and(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_equality(mode)?;
        while self.consume_punct("&") {
            let rhs = self.parse_equality(mode)?;
            if mode == EvalMode::Evaluate {
                lhs = eval_bitwise_and(lhs, rhs);
            }
        }
        Ok(lhs)
    }

    fn parse_equality(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_relational(mode)?;
        loop {
            let op = if self.consume_punct("==") {
                EqOp::Eq
            } else if self.consume_punct("!=") {
                EqOp::Ne
            } else {
                break;
            };
            let rhs = self.parse_relational(mode)?;
            if mode == EvalMode::Evaluate {
                lhs = eval_equality(op, lhs, rhs);
            }
        }
        Ok(lhs)
    }

    fn parse_relational(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_shift(mode)?;
        loop {
            let op = if self.consume_punct("<=") {
                RelOp::Le
            } else if self.consume_punct(">=") {
                RelOp::Ge
            } else if self.consume_punct("<") {
                RelOp::Lt
            } else if self.consume_punct(">") {
                RelOp::Gt
            } else {
                break;
            };
            let rhs = self.parse_shift(mode)?;
            if mode == EvalMode::Evaluate {
                lhs = eval_relational(op, lhs, rhs);
            }
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_additive(mode)?;
        loop {
            let op = if self.consume_punct("<<") {
                ShiftOp::Shl
            } else if self.consume_punct(">>") {
                ShiftOp::Shr
            } else {
                break;
            };
            let rhs = self.parse_additive(mode)?;
            if mode == EvalMode::Evaluate {
                lhs = eval_shift(op, lhs, rhs);
            }
        }
        Ok(lhs)
    }

    fn parse_additive(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_multiplicative(mode)?;
        loop {
            let op = if self.consume_punct("+") {
                AddOp::Add
            } else if self.consume_punct("-") {
                AddOp::Sub
            } else {
                break;
            };
            let rhs = self.parse_multiplicative(mode)?;
            if mode == EvalMode::Evaluate {
                lhs = eval_additive(op, lhs, rhs);
            }
        }
        Ok(lhs)
    }

    fn parse_multiplicative(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let mut lhs = self.parse_unary(mode)?;
        loop {
            let op = if self.consume_punct("*") {
                MulOp::Mul
            } else if self.consume_punct("/") {
                MulOp::Div
            } else if self.consume_punct("%") {
                MulOp::Rem
            } else {
                break;
            };
            let rhs = self.parse_unary(mode)?;
            if mode == EvalMode::Evaluate {
                lhs = eval_multiplicative(op, lhs, rhs, self.file, self.line)?;
            }
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        if self.consume_punct("+") {
            return self.parse_unary(mode);
        }
        if self.consume_punct("-") {
            let val = self.parse_unary(mode)?;
            return Ok(match val {
                IntVal::Signed(v) => IntVal::Signed(v.wrapping_neg()),
                IntVal::Unsigned(v) => IntVal::Unsigned(v.wrapping_neg()),
            });
        }
        if self.consume_punct("~") {
            let val = self.parse_unary(mode)?;
            return Ok(match val {
                IntVal::Signed(v) => IntVal::Signed(!v),
                IntVal::Unsigned(v) => IntVal::Unsigned(!v),
            });
        }
        if self.consume_punct("!") {
            let val = self.parse_unary(mode)?;
            return Ok(IntVal::Signed(i64::from(!val.is_nonzero())));
        }
        self.parse_primary(mode)
    }

    fn parse_primary(&mut self, mode: EvalMode) -> Result<IntVal, CppError> {
        let Some(tok) = self.peek() else {
            return Err(self.err("unexpected end of #if expression"));
        };

        if self.consume_punct("(") {
            let val = self.parse_comma(mode)?;
            if !self.consume_punct(")") {
                return Err(self.err("missing closing `)` in #if expression"));
            }
            return Ok(val);
        }

        self.pos += 1;
        match tok.kind {
            TokenKind::Number => parse_int_literal(&tok.text, self.file, self.line),
            TokenKind::CharLit => parse_char_literal(&tok.text, self.file, self.line),
            // Per C99 6.10.1p4, remaining identifiers evaluate to 0.
            TokenKind::Ident => Ok(IntVal::Signed(0)),
            TokenKind::StringLit => Err(self.err("string literal is not valid in #if expression")),
            TokenKind::Punct | TokenKind::Other => {
                Err(self.err(format!("unexpected token `{}` in #if expression", tok.text)))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum EqOp {
    Eq,
    Ne,
}

#[derive(Clone, Copy)]
enum RelOp {
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy)]
enum ShiftOp {
    Shl,
    Shr,
}

#[derive(Clone, Copy)]
enum AddOp {
    Add,
    Sub,
}

#[derive(Clone, Copy)]
enum MulOp {
    Mul,
    Div,
    Rem,
}

fn eval_bitwise_or(lhs: IntVal, rhs: IntVal) -> IntVal {
    if lhs.is_unsigned() || rhs.is_unsigned() {
        IntVal::Unsigned(lhs.as_u64() | rhs.as_u64())
    } else if let (IntVal::Signed(a), IntVal::Signed(b)) = (lhs, rhs) {
        IntVal::Signed(a | b)
    } else {
        IntVal::Unsigned(lhs.as_u64() | rhs.as_u64())
    }
}

fn eval_bitwise_xor(lhs: IntVal, rhs: IntVal) -> IntVal {
    if lhs.is_unsigned() || rhs.is_unsigned() {
        IntVal::Unsigned(lhs.as_u64() ^ rhs.as_u64())
    } else if let (IntVal::Signed(a), IntVal::Signed(b)) = (lhs, rhs) {
        IntVal::Signed(a ^ b)
    } else {
        IntVal::Unsigned(lhs.as_u64() ^ rhs.as_u64())
    }
}

fn eval_bitwise_and(lhs: IntVal, rhs: IntVal) -> IntVal {
    if lhs.is_unsigned() || rhs.is_unsigned() {
        IntVal::Unsigned(lhs.as_u64() & rhs.as_u64())
    } else if let (IntVal::Signed(a), IntVal::Signed(b)) = (lhs, rhs) {
        IntVal::Signed(a & b)
    } else {
        IntVal::Unsigned(lhs.as_u64() & rhs.as_u64())
    }
}

fn eval_equality(op: EqOp, lhs: IntVal, rhs: IntVal) -> IntVal {
    let eq = if lhs.is_unsigned() || rhs.is_unsigned() {
        lhs.as_u64() == rhs.as_u64()
    } else if let (IntVal::Signed(a), IntVal::Signed(b)) = (lhs, rhs) {
        a == b
    } else {
        lhs.as_u64() == rhs.as_u64()
    };
    IntVal::Signed(i64::from(match op {
        EqOp::Eq => eq,
        EqOp::Ne => !eq,
    }))
}

fn eval_relational(op: RelOp, lhs: IntVal, rhs: IntVal) -> IntVal {
    let res = if lhs.is_unsigned() || rhs.is_unsigned() {
        let (a, b) = (lhs.as_u64(), rhs.as_u64());
        match op {
            RelOp::Lt => a < b,
            RelOp::Le => a <= b,
            RelOp::Gt => a > b,
            RelOp::Ge => a >= b,
        }
    } else if let (IntVal::Signed(a), IntVal::Signed(b)) = (lhs, rhs) {
        match op {
            RelOp::Lt => a < b,
            RelOp::Le => a <= b,
            RelOp::Gt => a > b,
            RelOp::Ge => a >= b,
        }
    } else {
        false
    };
    IntVal::Signed(i64::from(res))
}

fn eval_shift(op: ShiftOp, lhs: IntVal, rhs: IntVal) -> IntVal {
    let shift = match rhs {
        IntVal::Signed(v) if v < 0 => return IntVal::Signed(0),
        IntVal::Signed(v) => u32::try_from(v).unwrap_or(64),
        IntVal::Unsigned(v) => u32::try_from(v).unwrap_or(64),
    };
    if shift >= 64 {
        return match lhs {
            IntVal::Signed(v) => match op {
                ShiftOp::Shl => IntVal::Signed(0),
                ShiftOp::Shr => IntVal::Signed(if v < 0 { -1 } else { 0 }),
            },
            IntVal::Unsigned(_) => IntVal::Unsigned(0),
        };
    }
    match lhs {
        IntVal::Signed(v) => match op {
            ShiftOp::Shl => IntVal::Signed(v.wrapping_shl(shift)),
            ShiftOp::Shr => IntVal::Signed(v.wrapping_shr(shift)),
        },
        IntVal::Unsigned(v) => match op {
            ShiftOp::Shl => IntVal::Unsigned(v.wrapping_shl(shift)),
            ShiftOp::Shr => IntVal::Unsigned(v.wrapping_shr(shift)),
        },
    }
}

fn eval_additive(op: AddOp, lhs: IntVal, rhs: IntVal) -> IntVal {
    if lhs.is_unsigned() || rhs.is_unsigned() {
        let (a, b) = (lhs.as_u64(), rhs.as_u64());
        IntVal::Unsigned(match op {
            AddOp::Add => a.wrapping_add(b),
            AddOp::Sub => a.wrapping_sub(b),
        })
    } else if let (IntVal::Signed(a), IntVal::Signed(b)) = (lhs, rhs) {
        IntVal::Signed(match op {
            AddOp::Add => a.wrapping_add(b),
            AddOp::Sub => a.wrapping_sub(b),
        })
    } else {
        IntVal::Signed(0)
    }
}

fn eval_multiplicative(
    op: MulOp,
    lhs: IntVal,
    rhs: IntVal,
    file: &str,
    line: usize,
) -> Result<IntVal, CppError> {
    if matches!(op, MulOp::Div | MulOp::Rem) && !rhs.is_nonzero() {
        return Err(CppError::new(
            file,
            line,
            "division by zero in #if expression",
        ));
    }

    if lhs.is_unsigned() || rhs.is_unsigned() {
        let (a, b) = (lhs.as_u64(), rhs.as_u64());
        let res = match op {
            MulOp::Mul => a.wrapping_mul(b),
            MulOp::Div => a / b,
            MulOp::Rem => a % b,
        };
        Ok(IntVal::Unsigned(res))
    } else if let (IntVal::Signed(a), IntVal::Signed(b)) = (lhs, rhs) {
        let res = match op {
            MulOp::Mul => a.wrapping_mul(b),
            MulOp::Div => a.wrapping_div(b),
            MulOp::Rem => a.wrapping_rem(b),
        };
        Ok(IntVal::Signed(res))
    } else {
        Ok(IntVal::Signed(0))
    }
}

fn parse_int_literal(text: &str, file: &str, line: usize) -> Result<IntVal, CppError> {
    let bytes = text.as_bytes();
    let (radix, mut idx) = if bytes.starts_with(b"0x") || bytes.starts_with(b"0X") {
        (16_u64, 2)
    } else if bytes.starts_with(b"0b") || bytes.starts_with(b"0B") {
        (2_u64, 2)
    } else if bytes.starts_with(b"0") && bytes.len() > 1 && bytes[1].is_ascii_digit() {
        (8_u64, 1)
    } else {
        (10_u64, 0)
    };

    let digit_start = idx;
    let mut val: u64 = 0;

    while idx < bytes.len() {
        let b = bytes[idx];
        let Some(digit) = ascii_digit_value(b) else {
            break;
        };
        if u64::from(digit) >= radix {
            return Err(CppError::new(
                file,
                line,
                format!(
                    "invalid digit `{}` in integer literal `{text}`",
                    char::from(b)
                ),
            ));
        }
        val = val.wrapping_mul(radix).wrapping_add(u64::from(digit));
        idx += 1;
    }

    if idx == digit_start {
        return Err(CppError::new(
            file,
            line,
            format!("invalid integer literal `{text}`"),
        ));
    }

    let suffix = &text[idx..];
    let explicit_unsigned = parse_int_suffix(suffix, text, file, line)?;

    if explicit_unsigned || (radix != 10 && val > i64::MAX.cast_unsigned()) {
        Ok(IntVal::Unsigned(val))
    } else {
        Ok(IntVal::Signed(val.cast_signed()))
    }
}

fn ascii_digit_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_int_suffix(
    suffix: &str,
    full_lit: &str,
    file: &str,
    line: usize,
) -> Result<bool, CppError> {
    match suffix {
        "" | "l" | "L" | "ll" | "LL" => Ok(false),
        "u" | "U" | "ul" | "uL" | "Ul" | "UL" | "lu" | "lU" | "Lu" | "LU" | "ull" | "uLL"
        | "Ull" | "ULL" | "llu" | "llU" | "LLu" | "LLU" => Ok(true),
        _ => Err(CppError::new(
            file,
            line,
            format!("invalid integer constant `{full_lit}` in #if expression"),
        )),
    }
}

fn parse_char_literal(text: &str, file: &str, line: usize) -> Result<IntVal, CppError> {
    let trimmed = text.strip_prefix('L').unwrap_or(text);
    if trimmed.len() < 2 || !trimmed.starts_with('\'') || !trimmed.ends_with('\'') {
        return Err(CppError::new(
            file,
            line,
            format!("invalid character constant `{text}`"),
        ));
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    if inner.is_empty() {
        return Err(CppError::new(file, line, "empty character constant"));
    }

    let mut chars = inner.chars().peekable();
    let code: u64 = match chars.next() {
        Some('\\') => parse_char_escape(&mut chars, file, line)?,
        Some(ch) => u64::from(u32::from(ch)),
        None => return Err(CppError::new(file, line, "empty character constant")),
    };

    Ok(IntVal::Signed(code.cast_signed()))
}

fn parse_char_escape(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    file: &str,
    line: usize,
) -> Result<u64, CppError> {
    let Some(esc) = chars.next() else {
        return Err(CppError::new(file, line, "incomplete escape sequence"));
    };
    match esc {
        'a' => Ok(0x07),
        'b' => Ok(0x08),
        'f' => Ok(0x0C),
        'n' => Ok(0x0A),
        'r' => Ok(0x0D),
        't' => Ok(0x09),
        'v' => Ok(0x0B),
        '\\' => Ok(u64::from(b'\\')),
        '\'' => Ok(u64::from(b'\'')),
        '"' => Ok(u64::from(b'"')),
        '?' => Ok(u64::from(b'?')),
        '0'..='7' => {
            let mut val = u64::from(u32::from(esc) - u32::from('0'));
            for _ in 0..2 {
                if let Some(&next) = chars.peek()
                    && ('0'..='7').contains(&next)
                {
                    chars.next();
                    val = (val << 3) | u64::from(u32::from(next) - u32::from('0'));
                } else {
                    break;
                }
            }
            Ok(val)
        }
        'x' => {
            let mut val: u64 = 0;
            let mut count = 0usize;
            while let Some(&next) = chars.peek() {
                if let Ok(b) = u8::try_from(u32::from(next))
                    && let Some(d) = ascii_digit_value(b)
                {
                    chars.next();
                    val = (val << 4) | u64::from(d);
                    count += 1;
                } else {
                    break;
                }
            }
            if count == 0 {
                return Err(CppError::new(
                    file,
                    line,
                    "\\x used with no following hex digits",
                ));
            }
            Ok(val)
        }
        other => Ok(u64::from(u32::from(other))),
    }
}
