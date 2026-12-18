//! Botlib chat AI engine: console message queue, pattern matching, synonyms,
//! random string expansion, reply chats, and per-bot chat files
//! (`be_ai_chat.c`).
//!
//! Ported from `code/botlib/be_ai_chat.c` and `code/botlib/be_ai_chat.h`:
//!
//! * [`Synonyms`] (`botfiles/syn.c`), [`RandomStrings`] (`botfiles/rnd.c`),
//!   [`MatchTemplates`] (`botfiles/match.c`), [`ReplyChats`]
//!   (`botfiles/rchat.c`), and [`ChatFile`] (`botfiles/bots/*_t.c`) parse
//!   Quake III Arena chat scripts through [`crate::precomp::Precompiler`]
//!   using a caller-supplied virtual file loader (compatible with both
//!   `PakSet` archives and in-memory maps).
//! * [`BotConsoleMessage`], [`BotMatchVariable`], [`BotMatch`],
//!   [`strings_match`], [`string_contains`], [`string_contains_word`],
//!   [`string_replace_words`], [`unify_white_spaces`], and
//!   [`bot_remove_tildes`] mirror the C chat string matching and normalization
//!   primitives.
//! * [`ChatEngine`] owns the shared chat tables loaded by `BotSetupChatAI`,
//!   while [`BotChatState`] owns per-bot console message queues, gender/name
//!   metadata, loaded [`ChatFile`], and constructed output buffers.
//! * [`BotChatAi`] and [`ChatStateHandle`] provide safe, context-owned
//!   equivalents of the handle-based `BotAllocChatState` / `BotFreeChatState`
//!   / `BotSetupChatAI` / `BotShutdownChatAI` API without global mutable state.
//! * [`ChatGender`] and [`replace_gender_pronouns`] model bot gender
//!   (`CHAT_GENDERLESS`, `CHAT_GENDERFEMALE`, `CHAT_GENDERMALE`) for both
//!   reply-chat key filtering (`it`, `female`, `male`) and explicit
//!   `he/she/it` pronoun template substitution.
//!
//! Notable C bugs fixed in this safe Rust port:
//! * `UnifyWhiteSpaces` in C omitted `ptr = oldptr` after `memmove`, leaving
//!   duplicate spaces when a short word followed a long whitespace run; here
//!   all internal runs of whitespace collapse to a single `' '`.
//! * `StringContainsWord` in C could skip a word immediately following two
//!   adjacent delimiters (such as `", "`); here word boundaries are checked
//!   against the full string cleanly.
//! * `StringReplaceWords` in C could read past the terminating NUL when
//!   skipping an overlapping replacement near the end of the string; here
//!   cursor advancement stays strictly in bounds.
//! * `BotExpandChatMessage` in C checked `num > MAX_MATCHVARIABLES` (off by
//!   one for an 8-element array) and could write one byte past
//!   `MAX_MESSAGE_SIZE`; here indices are checked with `< MAX_MATCHVARIABLES`
//!   and lengths are bounded to `MAX_MESSAGE_SIZE - 1` bytes.
//! * `BotReplyChat` in C compared `rchat->priority` against an `int`
//!   `bestpriority` and checked `m->time > AAS_Time()` after decrementing the
//!   random message index; here priorities stay `f32` and non-recent messages
//!   are filtered before selection (falling back to the least-recently-used
//!   message when all messages were recently used).

use std::collections::VecDeque;
use std::fmt;
use std::path::Path;

use ioq3_qcommon::q_math::q_random;

use crate::precomp::{PrecompError, Precompiler, SourceHandle, TT_INTEGER, TokenType};

/// Maximum chat/console message buffer size in bytes, including NUL
/// (`MAX_MESSAGE_SIZE` in `be_ai_chat.h`).
pub const MAX_MESSAGE_SIZE: usize = 256;
/// Maximum chat type name buffer size in bytes, including NUL
/// (`MAX_CHATTYPE_NAME` in `be_ai_chat.h`).
pub const MAX_CHATTYPE_NAME: usize = 32;
/// Maximum number of match variables per template (`MAX_MATCHVARIABLES`).
pub const MAX_MATCHVARIABLES: usize = 8;

/// Gender code: genderless / `"it"` (`CHAT_GENDERLESS`).
pub const CHAT_GENDERLESS: i32 = 0;
/// Gender code: female (`CHAT_GENDERFEMALE`).
pub const CHAT_GENDERFEMALE: i32 = 1;
/// Gender code: male (`CHAT_GENDERMALE`).
pub const CHAT_GENDERMALE: i32 = 2;

/// Chat send target: broadcast to all clients (`CHAT_ALL`).
pub const CHAT_ALL: i32 = 0;
/// Chat send target: send to team (`CHAT_TEAM`).
pub const CHAT_TEAM: i32 = 1;
/// Chat send target: private tell to one client (`CHAT_TELL`).
pub const CHAT_TELL: i32 = 2;

/// Console message type: normal game/system console message (`CMS_NORMAL`).
pub const CMS_NORMAL: i32 = 0;
/// Console message type: player chat message (`CMS_CHAT`).
pub const CMS_CHAT: i32 = 1;

/// Escape character used inside parsed chat message templates (`ESCAPE_CHAR`).
pub const ESCAPE_CHAR: char = '\x01';
/// Escape byte used inside parsed chat message templates.
pub const ESCAPE_BYTE: u8 = 0x01;

/// Match piece type: variable capture (`MT_VARIABLE`).
pub const MT_VARIABLE: i32 = 1;
/// Match piece type: literal string or alternation (`MT_STRING`).
pub const MT_STRING: i32 = 2;

/// Reply chat key flag: key must be present (`RCKFL_AND`).
pub const RCKFL_AND: u32 = 1;
/// Reply chat key flag: key must be absent (`RCKFL_NOT`).
pub const RCKFL_NOT: u32 = 2;
/// Reply chat key flag: bot name must match (`RCKFL_NAME`).
pub const RCKFL_NAME: u32 = 4;
/// Reply chat key flag: word string key (`RCKFL_STRING`).
pub const RCKFL_STRING: u32 = 8;
/// Reply chat key flag: variable match template (`RCKFL_VARIABLES`).
pub const RCKFL_VARIABLES: u32 = 16;
/// Reply chat key flag: `<"bot1", "bot2">` bot-name list (`RCKFL_BOTNAMES`).
pub const RCKFL_BOTNAMES: u32 = 32;
/// Reply chat key flag: bot must be female (`RCKFL_GENDERFEMALE`).
pub const RCKFL_GENDERFEMALE: u32 = 64;
/// Reply chat key flag: bot must be male (`RCKFL_GENDERMALE`).
pub const RCKFL_GENDERMALE: u32 = 128;
/// Reply chat key flag: bot must be genderless (`RCKFL_GENDERLESS`).
pub const RCKFL_GENDERLESS: u32 = 256;

/// Cooldown seconds before reusing a chat line (`CHATMESSAGE_RECENTTIME`).
pub const CHATMESSAGE_RECENTTIME: f32 = 20.0;
/// Maximum nested random-string expansion passes in [`ChatEngine::construct_chat_message`].
pub const MAX_CHAT_EXPANSIONS: usize = 10;
/// Maximum number of nested context levels in `syn.c`.
pub const MAX_SYNONYM_CONTEXT_DEPTH: usize = 32;
/// Maximum console message handle before wrapping back to `1`.
pub const MAX_CONSOLE_HANDLE: i32 = 8192;
/// Default console message queue capacity (`max_messages` libvar default).
pub const DEFAULT_MAX_MESSAGES: usize = 1024;
/// Maximum stored bot name buffer length in bytes, including NUL (`char name[32]`).
pub const MAX_CHAT_NAME_SIZE: usize = 32;
/// Maximum number of concurrent bot chat states (`MAX_CLIENTS`).
pub const MAX_CLIENTS: usize = 64;
/// Base folder inside Q3A pak archives for bot scripts (`BOTFILESBASEFOLDER`).
pub const BOTFILES_BASE_FOLDER: &str = "botfiles";

/// Default synonyms script filename (`synfile` libvar default).
pub const DEFAULT_SYN_FILE: &str = "syn.c";
/// Default random strings script filename (`rndfile` libvar default).
pub const DEFAULT_RND_FILE: &str = "rnd.c";
/// Default match templates script filename (`matchfile` libvar default).
pub const DEFAULT_MATCH_FILE: &str = "match.c";
/// Default reply chat script filename (`rchatfile` libvar default).
pub const DEFAULT_RCHAT_FILE: &str = "rchat.c";

/// Error returned while loading, parsing, or expanding bot chat resources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatError {
    /// Requested script file could not be opened from the virtual loader or filesystem.
    FileNotFound {
        /// Requested file path.
        filename: String,
        /// Underlying loader or I/O detail.
        message: String,
    },
    /// Error emitted by [`Precompiler`] during preprocessing or tokenization.
    Precomp(PrecompError),
    /// Syntax or semantic error inside a chat script.
    Parse {
        /// Source file name.
        filename: String,
        /// 1-based source line number.
        line: u32,
        /// Human-readable error message.
        message: String,
    },
    /// Requested `chat "<name>"` block was not found in the chat file.
    ChatNotFound {
        /// Chat file path.
        filename: String,
        /// Requested chat character name.
        chat_name: String,
    },
    /// Expanded or parsed chat message exceeded [`MAX_MESSAGE_SIZE`] - 1 bytes.
    MessageTooLong {
        /// Offending message or context description.
        message: String,
    },
    /// Chat template referenced a variable index `>= MAX_MATCHVARIABLES`.
    VariableOutOfRange {
        /// Referenced variable index.
        variable: usize,
    },
    /// Chat template referenced a random string list not present in [`RandomStrings`].
    UnknownRandomString {
        /// Missing random string key name.
        name: String,
    },
    /// Chat template contained a malformed [`ESCAPE_CHAR`] escape sequence.
    InvalidEscape {
        /// Offending template string.
        template: String,
    },
    /// Chat state handle did not refer to an allocated [`BotChatState`].
    InvalidChatState {
        /// Numeric handle value.
        handle: i32,
    },
}

impl fmt::Display for ChatError {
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
            Self::ChatNotFound {
                filename,
                chat_name,
            } => write!(f, "couldn't find chat {chat_name} in {filename}"),
            Self::MessageTooLong { message } => {
                write!(f, "chat message too long: \"{message}\"")
            }
            Self::VariableOutOfRange { variable } => {
                write!(
                    f,
                    "match variable {variable} out of range (max {MAX_MATCHVARIABLES})"
                )
            }
            Self::UnknownRandomString { name } => {
                write!(f, "unknown random string {name}")
            }
            Self::InvalidEscape { template } => {
                write!(f, "invalid escape character in chat message \"{template}\"")
            }
            Self::InvalidChatState { handle } => {
                write!(f, "invalid chat state {handle}")
            }
        }
    }
}

impl std::error::Error for ChatError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Precomp(err) => Some(err),
            Self::FileNotFound { .. }
            | Self::Parse { .. }
            | Self::ChatNotFound { .. }
            | Self::MessageTooLong { .. }
            | Self::VariableOutOfRange { .. }
            | Self::UnknownRandomString { .. }
            | Self::InvalidEscape { .. }
            | Self::InvalidChatState { .. } => None,
        }
    }
}

impl From<PrecompError> for ChatError {
    fn from(err: PrecompError) -> Self {
        Self::Precomp(err)
    }
}

/// Case-sensitivity mode for [`string_contains`] and [`string_contains_word`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseSensitivity {
    /// ASCII case-insensitive comparison (`qfalse` in C).
    Insensitive,
    /// Exact byte-for-byte comparison (`qtrue` in C).
    Sensitive,
}

/// Expansion mode controlling how variable synonyms are rewritten in
/// [`ChatEngine::expand_chat_message`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatExpansionMode {
    /// Initial chat expansion (`reply = qfalse`): uses [`Synonyms::replace_synonyms`].
    Initial,
    /// Reply chat expansion (`reply = qtrue`): uses [`Synonyms::replace_reply_synonyms`].
    Reply,
}

/// Bot gender used for reply-chat key matching and pronoun substitution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChatGender {
    /// Genderless / `"it"` (`CHAT_GENDERLESS`).
    #[default]
    Genderless,
    /// Female (`CHAT_GENDERFEMALE`).
    Female,
    /// Male (`CHAT_GENDERMALE`).
    Male,
}

impl ChatGender {
    /// Convert a C `CHAT_GENDER*` integer code into [`ChatGender`], mirroring
    /// `BotSetChatGender` (unknown values default to [`Self::Genderless`]).
    pub const fn from_raw(raw: i32) -> Self {
        match raw {
            CHAT_GENDERFEMALE => Self::Female,
            CHAT_GENDERMALE => Self::Male,
            _ => Self::Genderless,
        }
    }

    /// Parse a character gender string (`"female"`, `"male"`, `"it"`).
    pub fn from_name(name: &str) -> Self {
        if name.eq_ignore_ascii_case("female") {
            Self::Female
        } else if name.eq_ignore_ascii_case("male") {
            Self::Male
        } else {
            Self::Genderless
        }
    }

    /// Return the C `CHAT_GENDER*` integer constant.
    pub const fn as_raw(self) -> i32 {
        match self {
            Self::Genderless => CHAT_GENDERLESS,
            Self::Female => CHAT_GENDERFEMALE,
            Self::Male => CHAT_GENDERMALE,
        }
    }

    /// Return the reply-chat key keyword for this gender (`"it"`, `"female"`, `"male"`).
    pub const fn key_name(self) -> &'static str {
        match self {
            Self::Genderless => "it",
            Self::Female => "female",
            Self::Male => "male",
        }
    }

    /// Subject pronoun (`"it"`, `"she"`, `"he"`).
    pub const fn subject_pronoun(self) -> &'static str {
        match self {
            Self::Genderless => "it",
            Self::Female => "she",
            Self::Male => "he",
        }
    }

    /// Object pronoun (`"it"`, `"her"`, `"him"`).
    pub const fn object_pronoun(self) -> &'static str {
        match self {
            Self::Genderless => "it",
            Self::Female => "her",
            Self::Male => "him",
        }
    }

    /// Possessive determiner (`"its"`, `"her"`, `"his"`).
    pub const fn possessive_pronoun(self) -> &'static str {
        match self {
            Self::Genderless => "its",
            Self::Female => "her",
            Self::Male => "his",
        }
    }

    /// Reflexive pronoun (`"itself"`, `"herself"`, `"himself"`).
    pub const fn reflexive_pronoun(self) -> &'static str {
        match self {
            Self::Genderless => "itself",
            Self::Female => "herself",
            Self::Male => "himself",
        }
    }
}

/// Synonym context bitmasks passed to chat construction and reply expansion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChatContexts {
    /// Context bitmask applied to weighted synonym replacement of the expanded message (`mcontext`).
    pub message: u64,
    /// Context bitmask applied to substituted match variables (`vcontext`).
    pub variable: u64,
}

impl ChatContexts {
    /// Construct explicit message and variable synonym context bitmasks.
    pub const fn new(message: u64, variable: u64) -> Self {
        Self { message, variable }
    }

    /// Construct contexts for an initial chat (`vcontext = 0`).
    pub const fn initial(message: u64) -> Self {
        Self {
            message,
            variable: 0,
        }
    }
}

/// Outbound chat command produced by [`BotChatState::enter_chat`] (mirroring
/// the `EA_Command` payload generated by `BotEnterChat`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatCommand {
    /// Sending bot client slot.
    pub client: i32,
    /// Destination client slot (used when `send_to == CHAT_TELL`).
    pub client_to: i32,
    /// Send target (`CHAT_ALL`, `CHAT_TEAM`, or `CHAT_TELL`).
    pub send_to: i32,
    /// Final chat message with tildes removed.
    pub message: String,
    /// Formatted engine console command (`say ...`, `say_team ...`, or `tell <client> ...`).
    pub command: String,
}

/// A queued console message (`bot_consolemessage_t` in `be_ai_chat.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BotConsoleMessage {
    /// Cyclic queue handle in `1..=8192`.
    pub handle: i32,
    /// Timestamp when the message was queued.
    pub time: f32,
    /// Message type (`CMS_NORMAL` or `CMS_CHAT`).
    pub message_type: i32,
    /// Console message text (bounded to `MAX_MESSAGE_SIZE - 1` bytes).
    pub message: String,
}

/// Byte span of a captured match variable (`bot_matchvariable_t` in `be_ai_chat.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotMatchVariable {
    /// Starting byte offset into [`BotMatch::string`], or `-1` when unset.
    pub offset: i32,
    /// Captured byte length.
    pub length: usize,
}

impl BotMatchVariable {
    /// An unset match variable (`offset = -1`, `length = 0`).
    pub const UNSET: Self = Self {
        offset: -1,
        length: 0,
    };

    /// Whether this variable holds a captured span.
    pub const fn is_set(self) -> bool {
        self.offset >= 0
    }
}

impl Default for BotMatchVariable {
    fn default() -> Self {
        Self::UNSET
    }
}

/// Result of matching a console or chat string against a [`MatchTemplate`]
/// (`bot_match_t` in `be_ai_chat.h`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotMatch {
    /// Source string that was matched (trailing newlines stripped).
    pub string: String,
    /// Matched message type (`MSG_*` from `match.h`).
    pub match_type: i32,
    /// Matched subtype bitmask (`ST_*` from `match.h`).
    pub subtype: i32,
    /// Captured variable spans indexed by `0..MAX_MATCHVARIABLES`.
    pub variables: [BotMatchVariable; MAX_MATCHVARIABLES],
}

impl BotMatch {
    /// Create an empty match result with all variables unset.
    pub fn new() -> Self {
        Self {
            string: String::new(),
            match_type: 0,
            subtype: 0,
            variables: [BotMatchVariable::UNSET; MAX_MATCHVARIABLES],
        }
    }

    /// Reset all variable captures to [`BotMatchVariable::UNSET`].
    pub fn clear_variables(&mut self) {
        self.variables = [BotMatchVariable::UNSET; MAX_MATCHVARIABLES];
    }

    /// Return the captured slice for variable `index`, or `None` if out of range
    /// or unset.
    pub fn variable(&self, index: usize) -> Option<&str> {
        let var = self.variables.get(index)?;
        let start = usize::try_from(var.offset).ok()?;
        let end = start.checked_add(var.length)?;
        self.string.get(start..end)
    }

    /// Extract variable `index` into a buffer capped to `max_size` bytes
    /// (including NUL, matching `BotMatchVariable(match, variable, buf, size)`).
    pub fn variable_truncated(&self, index: usize, max_size: usize) -> String {
        bot_match_variable(self, index, max_size)
    }

    /// Append a variable value to `self.string` and record its span at `index`.
    fn append_variable(&mut self, index: usize, value: &str) {
        if index >= MAX_MATCHVARIABLES {
            return;
        }
        let start = self.string.len();
        self.string.push_str(value);
        if let Ok(offset) = i32::try_from(start) {
            self.variables[index] = BotMatchVariable {
                offset,
                length: value.len(),
            };
        }
    }
}

impl Default for BotMatch {
    fn default() -> Self {
        Self::new()
    }
}

// =========================================================================
// String utilities (be_ai_chat.c lines 414-576)
// =========================================================================

/// Classify whitespace exactly like `IsWhiteSpace` in `be_ai_chat.c`.
///
/// Letters, digits, and the punctuation set `()?: '/, .[]-_+=` (excluding
/// space) are treated as non-whitespace; every other byte is treated as
/// whitespace.
pub const fn is_white_space(byte: u8) -> bool {
    !matches!(
        byte,
        b'a'..=b'z'
            | b'A'..=b'Z'
            | b'0'..=b'9'
            | b'('
            | b')'
            | b'?'
            | b':'
            | b'\''
            | b'/'
            | b','
            | b'.'
            | b'['
            | b']'
            | b'-'
            | b'_'
            | b'+'
            | b'='
    )
}

/// Word boundary delimiters used by `StringContainsWord` in `be_ai_chat.c`.
const fn is_word_delimiter(byte: u8) -> bool {
    matches!(byte, b' ' | b'.' | b',' | b'!')
}

/// Remove all `~` synonym-protection tildes from `message` (`BotRemoveTildes`).
pub fn bot_remove_tildes(message: &mut String) {
    message.retain(|ch| ch != '~');
}

/// Trim leading/trailing [`is_white_space`] bytes and collapse every internal
/// run of whitespace bytes into a single ASCII `' '` (`UnifyWhiteSpaces`).
pub fn unify_white_spaces(text: &mut String) {
    let mut out = String::with_capacity(text.len());
    let mut in_whitespace = false;
    let mut saw_non_ws = false;

    for ch in text.chars() {
        let ws = if ch.is_ascii() {
            let mut buf = [0_u8; 4];
            let encoded = ch.encode_utf8(&mut buf);
            is_white_space(encoded.as_bytes()[0])
        } else {
            true
        };
        if ws {
            in_whitespace = true;
        } else {
            if in_whitespace && saw_non_ws {
                out.push(' ');
            }
            out.push(ch);
            in_whitespace = false;
            saw_non_ws = true;
        }
    }
    *text = out;
}

/// Compare two equal-length byte slices using [`CaseSensitivity`].
fn bytes_match(a: &[u8], b: &[u8], sensitivity: CaseSensitivity) -> bool {
    if a.len() != b.len() {
        return false;
    }
    match sensitivity {
        CaseSensitivity::Sensitive => a == b,
        CaseSensitivity::Insensitive => a.eq_ignore_ascii_case(b),
    }
}

/// Return the starting byte index of `needle` inside `haystack`, or `None` if
/// absent (`StringContains` in `be_ai_chat.c`).
pub fn string_contains(
    haystack: &str,
    needle: &str,
    sensitivity: CaseSensitivity,
) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return None;
    }
    let last = h.len() - n.len();
    for pos in 0..=last {
        if bytes_match(&h[pos..pos + n.len()], n, sensitivity)
            && haystack.is_char_boundary(pos)
            && haystack.is_char_boundary(pos + n.len())
        {
            return Some(pos);
        }
    }
    None
}

/// Check whether `word` occurs as a delimited word starting exactly at `pos`
/// within `haystack`.
fn matches_word_at(haystack: &str, pos: usize, word: &str, sensitivity: CaseSensitivity) -> bool {
    let h = haystack.as_bytes();
    let w = word.as_bytes();
    let Some(end) = pos.checked_add(w.len()) else {
        return false;
    };
    if end > h.len() {
        return false;
    }
    let left_ok = pos == 0 || is_word_delimiter(h[pos - 1]);
    let right_ok = end == h.len() || is_word_delimiter(h[end]);
    left_ok
        && right_ok
        && haystack.is_char_boundary(pos)
        && haystack.is_char_boundary(end)
        && bytes_match(&h[pos..end], w, sensitivity)
}

/// Find the first delimited word match of `word` in `haystack` starting at or
/// after `start`, checking boundaries against the full `haystack`.
fn find_word_from(
    haystack: &str,
    start: usize,
    word: &str,
    sensitivity: CaseSensitivity,
) -> Option<usize> {
    let h = haystack.as_bytes();
    let w = word.as_bytes();
    if start > h.len() || w.len() > h.len().saturating_sub(start) {
        return None;
    }
    let last = h.len() - w.len();
    (start..=last).find(|&pos| matches_word_at(haystack, pos, word, sensitivity))
}

/// Return the starting byte index of delimited word `word` inside `haystack`,
/// or `None` if absent (`StringContainsWord` in `be_ai_chat.c`).
///
/// Word delimiters match C: `' '`, `'.'`, `','`, and `'!'` (plus start/end of
/// string). Prefixing a word with `~` (e.g. `"~Sarge"`) prevents a match so
/// synonym replacement skips protected words.
pub fn string_contains_word(
    haystack: &str,
    word: &str,
    sensitivity: CaseSensitivity,
) -> Option<usize> {
    find_word_from(haystack, 0, word, sensitivity)
}

/// Replace all delimited occurrences of `synonym` in `text` with `replacement`
/// (case-insensitive), skipping any occurrence already inside an existing
/// `replacement` word (`StringReplaceWords` in `be_ai_chat.c`).
pub fn string_replace_words(text: &mut String, synonym: &str, replacement: &str) {
    if synonym.is_empty() {
        return;
    }
    let mut cursor = 0_usize;
    while let Some(pos) = find_word_from(text, cursor, synonym, CaseSensitivity::Insensitive) {
        let covered_end = find_covering_replacement_end(text, pos, replacement);
        if let Some(end) = covered_end {
            cursor = end.max(pos + synonym.len()).min(text.len());
        } else {
            text.replace_range(pos..pos + synonym.len(), replacement);
            cursor = pos.saturating_add(replacement.len()).min(text.len());
        }
    }
}

/// Check if `pos` falls inside an existing delimited occurrence of
/// `replacement` in `text`, returning the covering occurrence's end offset.
fn find_covering_replacement_end(text: &str, pos: usize, replacement: &str) -> Option<usize> {
    if replacement.is_empty() {
        return None;
    }
    let mut search = 0_usize;
    while let Some(found) = find_word_from(text, search, replacement, CaseSensitivity::Insensitive)
    {
        let end = found + replacement.len();
        if found <= pos && pos < end {
            return Some(end);
        }
        search = found + 1;
    }
    None
}

/// Extract variable `variable` from `match_data`, truncated to at most
/// `max_size.saturating_sub(1)` bytes (`BotMatchVariable` in `be_ai_chat.c`).
pub fn bot_match_variable(match_data: &BotMatch, variable: usize, max_size: usize) -> String {
    if max_size <= 1 {
        return String::new();
    }
    let Some(value) = match_data.variable(variable) else {
        return String::new();
    };
    truncate_utf8(value, max_size - 1)
}

/// Replace explicit gender pronoun placeholders (`he/she/it`, `he/she`,
/// `him/her/it`, `him/her`, `his/her/its`, `his/her`,
/// `himself/herself/itself`, `himself/herself`) with the pronoun for `gender`,
/// preserving initial uppercase capitalization.
///
/// Ordinary English text without slash placeholders is returned unchanged.
pub fn replace_gender_pronouns(text: &str, gender: ChatGender) -> String {
    let patterns: [(&str, &str); 8] = [
        ("himself/herself/itself", gender.reflexive_pronoun()),
        ("himself/herself", gender.reflexive_pronoun()),
        ("he/she/it", gender.subject_pronoun()),
        ("he/she", gender.subject_pronoun()),
        ("him/her/it", gender.object_pronoun()),
        ("him/her", gender.object_pronoun()),
        ("his/her/its", gender.possessive_pronoun()),
        ("his/her", gender.possessive_pronoun()),
    ];

    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut pos = 0_usize;
    while pos < bytes.len() {
        let mut matched = false;
        for (pattern, replacement) in patterns {
            let pat_len = pattern.len();
            if pos + pat_len <= bytes.len()
                && bytes[pos..pos + pat_len].eq_ignore_ascii_case(pattern.as_bytes())
                && is_pronoun_boundary(bytes, pos, pos + pat_len)
            {
                let case = if bytes[pos].is_ascii_uppercase() {
                    PronounCase::CapitalizeFirst
                } else {
                    PronounCase::Lower
                };
                push_with_capitalization(&mut out, replacement, case);
                pos += pat_len;
                matched = true;
                break;
            }
        }
        if !matched {
            if let Some(ch) = text[pos..].chars().next() {
                out.push(ch);
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PronounCase {
    Lower,
    CapitalizeFirst,
}

fn is_pronoun_boundary(bytes: &[u8], start: usize, end: usize) -> bool {
    let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
    let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
    left_ok && right_ok
}

fn push_with_capitalization(out: &mut String, word: &str, case: PronounCase) {
    let mut chars = word.chars();
    if let Some(first) = chars.next() {
        if case == PronounCase::CapitalizeFirst {
            for upper in first.to_uppercase() {
                out.push(upper);
            }
        } else {
            out.push(first);
        }
        out.push_str(chars.as_str());
    }
}

// =========================================================================
// Synonyms (`botfiles/syn.c`)
// =========================================================================

/// Single synonym entry and selection weight (`bot_synonym_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct SynonymEntry {
    /// Synonym phrase.
    pub string: String,
    /// Relative selection weight for [`Synonyms::replace_weighted_synonyms`].
    pub weight: f32,
}

/// Context-scoped equivalence group of synonyms (`bot_synonymlist_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct SynonymList {
    /// Bitmask of active synonym contexts (`CONTEXT_*` from `syn.h`).
    pub context: u64,
    /// Sum of weights across [`Self::entries`].
    pub total_weight: f32,
    /// Synonym entries; index `0` is the canonical replacement form.
    pub entries: Vec<SynonymEntry>,
}

/// Collection of parsed synonym lists from `botfiles/syn.c`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Synonyms {
    /// Parsed synonym groups in file order.
    pub lists: Vec<SynonymList>,
}

impl Synonyms {
    /// Load and parse a synonyms file (`botfiles/syn.c`) using a virtual file
    /// `loader` (`BotLoadSynonyms` in `be_ai_chat.c`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened, preprocessing
    /// fails, or the synonym syntax is malformed.
    pub fn load<F>(filename: &str, loader: F) -> Result<Self, ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let mut pc = make_botfiles_precompiler(loader);
        Self::load_with_precompiler(&mut pc, filename)
    }

    /// Parse synonyms directly from an in-memory string (without filesystem
    /// access).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if preprocessing or parsing fails.
    pub fn load_from_str(filename: &str, source: &str) -> Result<Self, ChatError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory(filename, source.as_bytes())?;
        let result = parse_synonyms_handle(&mut pc, handle);
        pc.free_source(handle);
        result
    }

    /// Load and parse a synonyms file through an existing [`Precompiler`].
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened or parsing fails.
    pub fn load_with_precompiler(pc: &mut Precompiler, filename: &str) -> Result<Self, ChatError> {
        let handle = open_botfile_source(pc, filename)?;
        let result = parse_synonyms_handle(pc, handle);
        pc.free_source(handle);
        result
    }

    /// Number of loaded synonym lists.
    pub fn len(&self) -> usize {
        self.lists.len()
    }

    /// Whether no synonym lists are loaded.
    pub fn is_empty(&self) -> bool {
        self.lists.is_empty()
    }

    /// Replace every non-canonical synonym in active `context` with its group's
    /// canonical first entry (`BotReplaceSynonyms` in `be_ai_chat.c`).
    pub fn replace_synonyms(&self, text: &mut String, context: u64) {
        for list in &self.lists {
            if (list.context & context) == 0 {
                continue;
            }
            let Some((canonical, rest)) = list.entries.split_first() else {
                continue;
            };
            for synonym in rest {
                string_replace_words(text, &synonym.string, &canonical.string);
            }
        }
    }

    /// Replace synonyms in active `context` with a weighted random synonym
    /// using `q_random(rng_seed)` (`BotReplaceWeightedSynonyms`).
    pub fn replace_weighted_synonyms(&self, text: &mut String, context: u64, rng_seed: &mut i32) {
        self.replace_weighted_synonyms_with_rng(text, context, || q_random(rng_seed));
    }

    /// Replace synonyms in active `context` with a weighted random synonym
    /// drawn from `next_rand` (returning values in `[0.0, 1.0)`).
    pub fn replace_weighted_synonyms_with_rng(
        &self,
        text: &mut String,
        context: u64,
        mut next_rand: impl FnMut() -> f32,
    ) {
        for list in &self.lists {
            if (list.context & context) == 0 {
                continue;
            }
            let weight = next_rand() * list.total_weight;
            if weight <= 0.0 || !weight.is_finite() {
                continue;
            }
            let mut cur_weight = 0.0_f32;
            let mut selected_idx = None;
            for (idx, entry) in list.entries.iter().enumerate() {
                cur_weight += entry.weight;
                if weight < cur_weight {
                    selected_idx = Some(idx);
                    break;
                }
            }
            let Some(replacement_idx) = selected_idx else {
                continue;
            };
            let replacement = &list.entries[replacement_idx].string;
            for (idx, entry) in list.entries.iter().enumerate() {
                if idx == replacement_idx {
                    continue;
                }
                string_replace_words(text, &entry.string, replacement);
            }
        }
    }

    /// Perform single-pass left-to-right reply synonym substitution (e.g.
    /// flipping `"I"` <-> `"you"`, `"my"` <-> `"your"`) for `context`
    /// (`BotReplaceReplySynonyms` in `be_ai_chat.c`).
    pub fn replace_reply_synonyms(&self, text: &mut String, context: u64) {
        let mut pos = 0_usize;
        while pos < text.len() {
            while let Some(&byte) = text.as_bytes().get(pos) {
                if byte > b' ' {
                    break;
                }
                pos += 1;
            }
            if pos >= text.len() {
                break;
            }

            let mut replaced_len = None;
            'lists: for list in &self.lists {
                if (list.context & context) == 0 {
                    continue;
                }
                let Some((canonical, rest)) = list.entries.split_first() else {
                    continue;
                };
                for synonym in rest {
                    if !matches_word_at(text, pos, &synonym.string, CaseSensitivity::Insensitive) {
                        continue;
                    }
                    if matches_word_at(text, pos, &canonical.string, CaseSensitivity::Insensitive) {
                        continue;
                    }
                    text.replace_range(pos..pos + synonym.string.len(), &canonical.string);
                    replaced_len = Some(canonical.string.len());
                    break 'lists;
                }
            }

            if let Some(len) = replaced_len {
                pos = pos.saturating_add(len).min(text.len());
            }
            while let Some(&byte) = text.as_bytes().get(pos) {
                if byte <= b' ' {
                    break;
                }
                pos += 1;
            }
        }
    }
}

fn parse_synonyms_handle(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<Synonyms, ChatError> {
    let mut lists = Vec::new();
    let mut context: u64 = 0;
    let mut context_stack: Vec<u64> = Vec::new();

    while let Some(token) = pc.read_token(handle)? {
        if token.kind == TokenType::Number {
            if context_stack.len() >= MAX_SYNONYM_CONTEXT_DEPTH {
                return Err(parse_error(
                    pc,
                    handle,
                    token.line,
                    format!("more than {MAX_SYNONYM_CONTEXT_DEPTH} context levels"),
                ));
            }
            context |= token.int_value;
            context_stack.push(token.int_value);
            pc.expect_token_string(handle, "{")?;
        } else if token.kind == TokenType::Punctuation {
            if token.is_text("}") {
                let Some(popped) = context_stack.pop() else {
                    return Err(parse_error(pc, handle, token.line, "too many }"));
                };
                context &= !popped;
            } else if token.is_text("[") {
                let list = parse_synonym_list(pc, handle, context, token.line)?;
                lists.push(list);
            } else {
                return Err(parse_error(
                    pc,
                    handle,
                    token.line,
                    format!("unexpected {}", token.string),
                ));
            }
        } else {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unexpected {}", token.string),
            ));
        }
    }

    if !context_stack.is_empty() {
        let line = pc
            .source(handle)
            .map_or(0, crate::precomp::Source::current_line);
        return Err(parse_error(pc, handle, line, "missing }"));
    }

    Ok(Synonyms { lists })
}

fn parse_synonym_list(
    pc: &mut Precompiler,
    handle: SourceHandle,
    context: u64,
    start_line: u32,
) -> Result<SynonymList, ChatError> {
    let mut entries = Vec::new();
    let mut total_weight = 0.0_f32;

    loop {
        pc.expect_token_string(handle, "(")?;
        let str_tok = pc.expect_token_type(handle, TokenType::String, 0)?;
        let text = str_tok.strip_double_quotes();
        if text.is_empty() {
            return Err(parse_error(pc, handle, str_tok.line, "empty string"));
        }
        pc.expect_token_string(handle, ",")?;
        let weight_tok = pc.expect_token_type(handle, TokenType::Number, 0)?;
        let weight = weight_tok.float_value;
        pc.expect_token_string(handle, ")")?;

        total_weight += weight;
        entries.push(SynonymEntry {
            string: text,
            weight,
        });

        if try_check_token_string(pc, handle, "]")? {
            break;
        }
        pc.expect_token_string(handle, ",")?;
    }

    if entries.len() < 2 {
        return Err(parse_error(
            pc,
            handle,
            start_line,
            "synonym must have at least two entries",
        ));
    }

    Ok(SynonymList {
        context,
        total_weight,
        entries,
    })
}

// =========================================================================
// Chat message template parser (BotLoadChatMessage)
// =========================================================================

fn parse_chat_message(pc: &mut Precompiler, handle: SourceHandle) -> Result<String, ChatError> {
    let mut out = String::new();
    loop {
        let token = pc.expect_any_token(handle)?;
        if token.kind == TokenType::String {
            let piece = token.strip_double_quotes();
            if out.len() + piece.len() >= MAX_MESSAGE_SIZE {
                return Err(parse_error(pc, handle, token.line, "chat message too long"));
            }
            out.push_str(&piece);
        } else if token.kind == TokenType::Number && (token.subtype & TT_INTEGER) != 0 {
            let encoded = format!("{ESCAPE_CHAR}v{}{ESCAPE_CHAR}", token.int_value);
            if out.len() + encoded.len() >= MAX_MESSAGE_SIZE {
                return Err(parse_error(pc, handle, token.line, "chat message too long"));
            }
            out.push_str(&encoded);
        } else if token.kind == TokenType::Name {
            let encoded = format!("{ESCAPE_CHAR}r{}{ESCAPE_CHAR}", token.string);
            if out.len() + encoded.len() >= MAX_MESSAGE_SIZE {
                return Err(parse_error(pc, handle, token.line, "chat message too long"));
            }
            out.push_str(&encoded);
        } else {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unknown message component {}", token.string),
            ));
        }

        if try_check_token_string(pc, handle, ";")? {
            break;
        }
        pc.expect_token_string(handle, ",")?;
    }
    Ok(out)
}

// =========================================================================
// RandomStrings (`botfiles/rnd.c`)
// =========================================================================

/// Named group of random chat strings (`bot_randomlist_t`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RandomStringList {
    /// Lookup keyword name (case-sensitive).
    pub name: String,
    /// Encoded chat message templates belonging to this keyword.
    pub strings: Vec<String>,
}

/// Collection of named random string lists loaded from `botfiles/rnd.c`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RandomStrings {
    /// Random string groups in file order.
    pub lists: Vec<RandomStringList>,
}

impl RandomStrings {
    /// Load and parse a random strings file (`botfiles/rnd.c`) using a virtual
    /// file `loader` (`BotLoadRandomStrings` in `be_ai_chat.c`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened, preprocessing
    /// fails, or any random block is malformed.
    pub fn load<F>(filename: &str, loader: F) -> Result<Self, ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let mut pc = make_botfiles_precompiler(loader);
        Self::load_with_precompiler(&mut pc, filename)
    }

    /// Parse random strings directly from an in-memory string.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if preprocessing or parsing fails.
    pub fn load_from_str(filename: &str, source: &str) -> Result<Self, ChatError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory(filename, source.as_bytes())?;
        let result = parse_random_strings_handle(&mut pc, handle);
        pc.free_source(handle);
        result
    }

    /// Load and parse random strings using an existing [`Precompiler`].
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened or parsing fails.
    pub fn load_with_precompiler(pc: &mut Precompiler, filename: &str) -> Result<Self, ChatError> {
        let handle = open_botfile_source(pc, filename)?;
        let result = parse_random_strings_handle(pc, handle);
        pc.free_source(handle);
        result
    }

    /// Number of random string groups.
    pub fn len(&self) -> usize {
        self.lists.len()
    }

    /// Whether no random string groups are loaded.
    pub fn is_empty(&self) -> bool {
        self.lists.is_empty()
    }

    /// Return the slice of template strings for exact keyword `name`.
    pub fn get(&self, name: &str) -> Option<&[String]> {
        self.lists
            .iter()
            .find(|list| list.name == name)
            .map(|list| list.strings.as_slice())
    }

    /// Pick one random template for exact keyword `name` using
    /// `q_random(rng_seed)` (`RandomString` in `be_ai_chat.c`).
    pub fn random_string(&self, name: &str, rng_seed: &mut i32) -> Option<&str> {
        self.random_string_with_rng(name, || q_random(rng_seed))
    }

    /// Pick one random template for exact keyword `name` using a caller RNG
    /// returning values in `[0.0, 1.0)`.
    pub fn random_string_with_rng(
        &self,
        name: &str,
        next_rand: impl FnMut() -> f32,
    ) -> Option<&str> {
        let strings = self.get(name)?;
        if strings.is_empty() {
            return None;
        }
        let idx = random_index(strings.len(), next_rand);
        strings.get(idx).map(String::as_str)
    }

    /// Return all missing random string keyword names referenced inside
    /// `template` (`BotCheckChatMessageIntegrety`).
    pub fn find_missing_randoms(&self, template: &str) -> Vec<String> {
        let mut missing = Vec::new();
        collect_missing_randoms(self, template, &mut missing);
        missing
    }
}

fn collect_missing_randoms(randoms: &RandomStrings, template: &str, missing: &mut Vec<String>) {
    let bytes = template.as_bytes();
    let mut pos = 0_usize;
    while pos < bytes.len() {
        if bytes[pos] == ESCAPE_BYTE {
            pos += 1;
            match bytes.get(pos).copied() {
                Some(b'v') => {
                    pos += 1;
                    while pos < bytes.len() && bytes[pos] != ESCAPE_BYTE {
                        pos += 1;
                    }
                    if pos < bytes.len() {
                        pos += 1;
                    }
                }
                Some(b'r') => {
                    pos += 1;
                    let start = pos;
                    while pos < bytes.len() && bytes[pos] != ESCAPE_BYTE {
                        pos += 1;
                    }
                    if let Some(name) = template.get(start..pos)
                        && randoms.get(name).is_none_or(<[String]>::is_empty)
                        && !missing.iter().any(|existing| existing == name)
                    {
                        missing.push(name.to_string());
                    }
                    if pos < bytes.len() {
                        pos += 1;
                    }
                }
                _ => {}
            }
        } else {
            pos += 1;
        }
    }
}

fn parse_random_strings_handle(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<RandomStrings, ChatError> {
    let mut lists = Vec::new();
    while let Some(token) = pc.read_token(handle)? {
        if token.kind != TokenType::Name {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unknown random {}", token.string),
            ));
        }
        let name = token.string;
        pc.expect_token_string(handle, "=")?;
        pc.expect_token_string(handle, "{")?;
        let mut strings = Vec::new();
        while !try_check_token_string(pc, handle, "}")? {
            strings.push(parse_chat_message(pc, handle)?);
        }
        lists.push(RandomStringList { name, strings });
    }
    Ok(RandomStrings { lists })
}

// =========================================================================
// MatchTemplates (`botfiles/match.c`)
// =========================================================================

/// One piece of a match template (`bot_matchpiece_t` in `be_ai_chat.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchPiece {
    /// Capturing variable slot in `0..MAX_MATCHVARIABLES` (`MT_VARIABLE`).
    Variable(usize),
    /// Literal string or `|`-separated alternatives (`MT_STRING`).
    String(Vec<String>),
}

impl MatchPiece {
    /// Return the C `MT_*` type constant (`MT_VARIABLE` or `MT_STRING`).
    pub const fn piece_type(&self) -> i32 {
        match self {
            Self::Variable(_) => MT_VARIABLE,
            Self::String(_) => MT_STRING,
        }
    }
}

/// One parsed pattern rule from `botfiles/match.c` (`bot_matchtemplate_t`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchTemplate {
    /// Bitmask of contexts (`MTCONTEXT_*` from `match.h`).
    pub context: u64,
    /// Message type (`MSG_*` from `match.h`).
    pub match_type: i32,
    /// Subtype flags (`ST_*` from `match.h`).
    pub subtype: i32,
    /// Ordered sequence of literal and variable capture pieces.
    pub pieces: Vec<MatchPiece>,
}

/// Collection of match templates parsed from `botfiles/match.c`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchTemplates {
    /// Match templates in file order.
    pub templates: Vec<MatchTemplate>,
}

impl MatchTemplates {
    /// Load and parse a match templates file (`botfiles/match.c`) using a
    /// virtual file `loader` (`BotLoadMatchTemplates` in `be_ai_chat.c`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened, preprocessing
    /// fails, or any match template is invalid.
    pub fn load<F>(filename: &str, loader: F) -> Result<Self, ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let mut pc = make_botfiles_precompiler(loader);
        Self::load_with_precompiler(&mut pc, filename)
    }

    /// Parse match templates directly from an in-memory string.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if preprocessing or parsing fails.
    pub fn load_from_str(filename: &str, source: &str) -> Result<Self, ChatError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory(filename, source.as_bytes())?;
        let result = parse_match_templates_handle(&mut pc, handle);
        pc.free_source(handle);
        result
    }

    /// Load and parse match templates using an existing [`Precompiler`].
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened or parsing fails.
    pub fn load_with_precompiler(pc: &mut Precompiler, filename: &str) -> Result<Self, ChatError> {
        let handle = open_botfile_source(pc, filename)?;
        let result = parse_match_templates_handle(pc, handle);
        pc.free_source(handle);
        result
    }

    /// Number of loaded match templates.
    pub fn len(&self) -> usize {
        self.templates.len()
    }

    /// Whether no match templates are loaded.
    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }

    /// Match `text` against all templates matching `context` (`BotFindMatch`).
    pub fn find_match(&self, text: &str, context: u64) -> Option<BotMatch> {
        let mut result = BotMatch::new();
        if self.find_match_into(text, &mut result, context) {
            Some(result)
        } else {
            None
        }
    }

    /// Alias for [`Self::find_match`] matching the `BotMatchMessage` naming.
    pub fn match_message(&self, text: &str, context: u64) -> Option<BotMatch> {
        self.find_match(text, context)
    }

    /// Match `text` into an existing [`BotMatch`] buffer (`BotFindMatch`).
    pub fn find_match_into(&self, text: &str, out: &mut BotMatch, context: u64) -> bool {
        out.string = truncate_utf8(text, MAX_MESSAGE_SIZE - 1);
        while out.string.ends_with('\n') {
            out.string.pop();
        }
        for template in &self.templates {
            if (template.context & context) == 0 {
                continue;
            }
            out.clear_variables();
            if strings_match(&template.pieces, out) {
                out.match_type = template.match_type;
                out.subtype = template.subtype;
                return true;
            }
        }
        false
    }
}

/// Match `match_data.string` against `pieces`, filling `match_data.variables`
/// for each captured variable (`StringsMatch` in `be_ai_chat.c`).
pub fn strings_match(pieces: &[MatchPiece], match_data: &mut BotMatch) -> bool {
    let mut last_variable: Option<usize> = None;
    let mut pos: usize = 0;

    for piece in pieces {
        match piece {
            MatchPiece::String(alternatives) => {
                let mut matched_end: Option<usize> = None;
                for alt in alternatives {
                    if alt.is_empty() {
                        matched_end = Some(pos);
                        break;
                    }
                    let tail = &match_data.string[pos..];
                    if let Some(rel) = string_contains(tail, alt, CaseSensitivity::Insensitive) {
                        let found_pos = pos + rel;
                        if let Some(var_idx) = last_variable {
                            if let Ok(var_start) =
                                usize::try_from(match_data.variables[var_idx].offset)
                            {
                                match_data.variables[var_idx].length =
                                    found_pos.saturating_sub(var_start);
                            }
                            last_variable = None;
                            matched_end = Some(found_pos + alt.len());
                            break;
                        } else if rel == 0 {
                            matched_end = Some(found_pos + alt.len());
                            break;
                        }
                    }
                }
                let Some(next_pos) = matched_end else {
                    return false;
                };
                pos = next_pos;
            }
            MatchPiece::Variable(var_idx) => {
                if *var_idx >= MAX_MATCHVARIABLES {
                    return false;
                }
                let Ok(offset) = i32::try_from(pos) else {
                    return false;
                };
                match_data.variables[*var_idx] = BotMatchVariable { offset, length: 0 };
                last_variable = Some(*var_idx);
            }
        }
    }

    if let Some(var_idx) = last_variable {
        if let Ok(var_start) = usize::try_from(match_data.variables[var_idx].offset) {
            match_data.variables[var_idx].length =
                match_data.string.len().saturating_sub(var_start);
            return true;
        }
        return false;
    }

    pos == match_data.string.len()
}

fn parse_match_pieces(
    pc: &mut Precompiler,
    handle: SourceHandle,
    end_token: &str,
) -> Result<Vec<MatchPiece>, ChatError> {
    let mut pieces = Vec::new();
    let mut last_was_variable = false;

    loop {
        let Some(token) = pc.read_token(handle)? else {
            let line = pc
                .source(handle)
                .map_or(0, crate::precomp::Source::current_line);
            return Err(parse_error(
                pc,
                handle,
                line,
                format!("unexpected end of file before {end_token}"),
            ));
        };

        if token.kind == TokenType::Number && (token.subtype & TT_INTEGER) != 0 {
            let var_idx = usize::try_from(token.int_value).unwrap_or(usize::MAX);
            if var_idx >= MAX_MATCHVARIABLES {
                return Err(parse_error(
                    pc,
                    handle,
                    token.line,
                    format!("can't have more than {MAX_MATCHVARIABLES} match variables"),
                ));
            }
            if last_was_variable {
                return Err(parse_error(
                    pc,
                    handle,
                    token.line,
                    "not allowed to have adjacent variables",
                ));
            }
            last_was_variable = true;
            pieces.push(MatchPiece::Variable(var_idx));
        } else if token.kind == TokenType::String {
            let mut alternatives = vec![token.strip_double_quotes()];
            while try_check_token_string(pc, handle, "|")? {
                let alt = pc.expect_token_type(handle, TokenType::String, 0)?;
                alternatives.push(alt.strip_double_quotes());
            }
            let has_empty = alternatives.iter().any(String::is_empty);
            if !has_empty {
                last_was_variable = false;
            }
            pieces.push(MatchPiece::String(alternatives));
        } else {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("invalid token {}", token.string),
            ));
        }

        if try_check_token_string(pc, handle, end_token)? {
            break;
        }
        pc.expect_token_string(handle, ",")?;
    }

    Ok(pieces)
}

fn parse_match_templates_handle(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<MatchTemplates, ChatError> {
    let mut templates = Vec::new();

    while let Some(token) = pc.read_token(handle)? {
        if token.kind != TokenType::Number || (token.subtype & TT_INTEGER) == 0 {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("expected integer, found {}", token.string),
            ));
        }
        let context = token.int_value;
        pc.expect_token_string(handle, "{")?;

        loop {
            let Some(inner) = pc.read_token(handle)? else {
                let line = pc
                    .source(handle)
                    .map_or(0, crate::precomp::Source::current_line);
                return Err(parse_error(pc, handle, line, "missing }"));
            };
            if inner.is_text("}") {
                break;
            }
            pc.unread_token(handle, inner);

            let pieces = parse_match_pieces(pc, handle, "=")?;
            pc.expect_token_string(handle, "(")?;
            let type_tok = pc.expect_token_type(handle, TokenType::Number, TT_INTEGER)?;
            let match_type = u64_to_i32(pc, handle, type_tok.int_value, type_tok.line)?;
            pc.expect_token_string(handle, ",")?;
            let subtype_tok = pc.expect_token_type(handle, TokenType::Number, TT_INTEGER)?;
            let subtype = u64_to_i32(pc, handle, subtype_tok.int_value, subtype_tok.line)?;
            pc.expect_token_string(handle, ")")?;
            pc.expect_token_string(handle, ";")?;

            templates.push(MatchTemplate {
                context,
                match_type,
                subtype,
                pieces,
            });
        }
    }

    Ok(MatchTemplates { templates })
}

// =========================================================================
// ReplyChats (`botfiles/rchat.c`)
// =========================================================================

/// Boolean logic modifier on a reply-chat key (`&`, `!`, or unprefixed OR).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyModifier {
    /// Unprefixed key: at least one `Or` key must match.
    Or,
    /// `&` prefix (`RCKFL_AND`): key must match.
    And,
    /// `!` prefix (`RCKFL_NOT`): key must NOT match.
    Not,
}

/// Condition evaluated by a single reply-chat key (`bot_replychatkey_t`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplyKeyMatcher {
    /// `name` keyword (`RCKFL_NAME`): bot's name appears in the message.
    Name,
    /// `female` keyword (`RCKFL_GENDERFEMALE`): bot is female.
    GenderFemale,
    /// `male` keyword (`RCKFL_GENDERMALE`): bot is male.
    GenderMale,
    /// `it` keyword (`RCKFL_GENDERLESS`): bot is genderless.
    GenderLess,
    /// `(...)` pattern (`RCKFL_VARIABLES`): matches via [`strings_match`] with variable capture.
    Variables(Vec<MatchPiece>),
    /// `<"bot1", "bot2">` (`RCKFL_BOTNAMES`): bot's name matches one of the listed names.
    BotNames(Vec<String>),
    /// `"phrase"` (`RCKFL_STRING`): message contains the delimited word/phrase.
    Word(String),
}

/// One key entry inside a `[...]` reply-chat header (`bot_replychatkey_t`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyChatKey {
    /// Modifier (`Or`, `And`, or `Not`).
    pub modifier: KeyModifier,
    /// Matching condition.
    pub matcher: ReplyKeyMatcher,
}

impl ReplyChatKey {
    /// Return the C `RCKFL_*` flag bitmask for this key.
    pub const fn flags(&self) -> u32 {
        let mod_flag = match self.modifier {
            KeyModifier::Or => 0,
            KeyModifier::And => RCKFL_AND,
            KeyModifier::Not => RCKFL_NOT,
        };
        let kind_flag = match self.matcher {
            ReplyKeyMatcher::Name => RCKFL_NAME,
            ReplyKeyMatcher::GenderFemale => RCKFL_GENDERFEMALE,
            ReplyKeyMatcher::GenderMale => RCKFL_GENDERMALE,
            ReplyKeyMatcher::GenderLess => RCKFL_GENDERLESS,
            ReplyKeyMatcher::Variables(_) => RCKFL_VARIABLES,
            ReplyKeyMatcher::BotNames(_) => RCKFL_BOTNAMES,
            ReplyKeyMatcher::Word(_) => RCKFL_STRING,
        };
        mod_flag | kind_flag
    }
}

/// One chat message template with a cooldown timestamp (`bot_chatmessage_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    /// Encoded template string containing optional `\x01v<n>\x01` and `\x01r<name>\x01` tokens.
    pub text: String,
    /// Earliest timestamp at which this line should be selected again.
    pub time: f32,
}

impl ChatMessage {
    /// Construct a fresh chat message ready for immediate selection.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            time: -2.0 * CHATMESSAGE_RECENTTIME,
        }
    }
}

/// One reply-chat rule from `botfiles/rchat.c` (`bot_replychat_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct ReplyChat {
    /// Key conditions from the `[...]` header.
    pub keys: Vec<ReplyChatKey>,
    /// Match priority (higher values win).
    pub priority: f32,
    /// Candidate reply message templates.
    pub messages: Vec<ChatMessage>,
}

impl ReplyChat {
    /// Run the key-set sanity checks from `BotCheckValidReplyChatKeySet`,
    /// returning human-readable warning strings (empty when clean).
    pub fn validate_key_set(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut all_prefixed = true;
        let mut has_variables_key = false;
        let mut has_string_key = false;

        for (idx, key) in self.keys.iter().enumerate() {
            if key.modifier == KeyModifier::Or {
                all_prefixed = false;
                match &key.matcher {
                    ReplyKeyMatcher::Variables(pieces) => {
                        if pieces
                            .iter()
                            .any(|piece| matches!(piece, MatchPiece::Variable(_)))
                        {
                            has_variables_key = true;
                        }
                    }
                    ReplyKeyMatcher::Word(_) => has_string_key = true,
                    ReplyKeyMatcher::Name
                    | ReplyKeyMatcher::GenderFemale
                    | ReplyKeyMatcher::GenderMale
                    | ReplyKeyMatcher::GenderLess
                    | ReplyKeyMatcher::BotNames(_) => {}
                }
            } else if key.modifier == KeyModifier::And
                && let ReplyKeyMatcher::Word(word) = &key.matcher
            {
                check_and_word_against_templates(&self.keys, idx, word, &mut warnings);
            }

            if key.modifier == KeyModifier::Not
                && let ReplyKeyMatcher::Word(word) = &key.matcher
            {
                check_not_word_against_keys(&self.keys, idx, word, &mut warnings);
            }
        }

        if all_prefixed {
            warnings.push("all keys have a & or ! prefix".to_string());
        }
        if has_variables_key && has_string_key {
            warnings.push(
                "variables from the match template(s) could be invalid when outputting one of the chat messages"
                    .to_string(),
            );
        }
        warnings
    }

    /// Evaluate whether `message` matches this rule's keys for a bot with
    /// `bot_name` and `gender`, returning the captured [`BotMatch`] on match.
    pub fn matches(&self, bot_name: &str, gender: ChatGender, message: &str) -> Option<BotMatch> {
        let mut found = false;
        let mut matched = BotMatch::new();
        matched.string = truncate_utf8(message, MAX_MESSAGE_SIZE - 1);

        for key in &self.keys {
            let res = evaluate_reply_key(key, bot_name, gender, message, &mut matched);
            match key.modifier {
                KeyModifier::And => {
                    if !res {
                        return None;
                    }
                }
                KeyModifier::Not => {
                    if res {
                        return None;
                    }
                }
                KeyModifier::Or => {
                    if res {
                        found = true;
                    }
                }
            }
        }

        if found { Some(matched) } else { None }
    }
}

fn check_and_word_against_templates(
    keys: &[ReplyChatKey],
    skip_idx: usize,
    word: &str,
    warnings: &mut Vec<String>,
) {
    for (idx2, key2) in keys.iter().enumerate() {
        if idx2 == skip_idx || key2.modifier == KeyModifier::Not {
            continue;
        }
        if let ReplyKeyMatcher::Variables(pieces) = &key2.matcher {
            let has_room = pieces.iter().any(|piece| match piece {
                MatchPiece::Variable(_) => true,
                MatchPiece::String(alts) => alts
                    .iter()
                    .any(|alt| string_contains(alt, word, CaseSensitivity::Insensitive).is_some()),
            });
            if !has_room {
                warnings.push(format!(
                    "one of the match templates does not leave space for the key {word} with the & prefix"
                ));
            }
        }
    }
}

fn check_not_word_against_keys(
    keys: &[ReplyChatKey],
    skip_idx: usize,
    word: &str,
    warnings: &mut Vec<String>,
) {
    for (idx2, key2) in keys.iter().enumerate() {
        if idx2 == skip_idx || key2.modifier == KeyModifier::Not {
            continue;
        }
        match &key2.matcher {
            ReplyKeyMatcher::Word(other) => {
                if string_contains(other, word, CaseSensitivity::Insensitive).is_some() {
                    warnings.push(format!(
                        "the key {word} with prefix ! is inside the key {other}"
                    ));
                }
            }
            ReplyKeyMatcher::Variables(pieces) => {
                for piece in pieces {
                    if let MatchPiece::String(alts) = piece {
                        for alt in alts {
                            if string_contains(alt, word, CaseSensitivity::Insensitive).is_some() {
                                warnings.push(format!(
                                    "the key {word} with prefix ! is inside the match template string {alt}"
                                ));
                            }
                        }
                    }
                }
            }
            ReplyKeyMatcher::Name
            | ReplyKeyMatcher::GenderFemale
            | ReplyKeyMatcher::GenderMale
            | ReplyKeyMatcher::GenderLess
            | ReplyKeyMatcher::BotNames(_) => {}
        }
    }
}

fn evaluate_reply_key(
    key: &ReplyChatKey,
    bot_name: &str,
    gender: ChatGender,
    message: &str,
    matched: &mut BotMatch,
) -> bool {
    match &key.matcher {
        ReplyKeyMatcher::Name => {
            !bot_name.is_empty()
                && string_contains(message, bot_name, CaseSensitivity::Insensitive).is_some()
        }
        ReplyKeyMatcher::BotNames(names) => {
            if bot_name.is_empty() {
                return false;
            }
            names.iter().any(|entry| {
                string_contains(entry, bot_name, CaseSensitivity::Insensitive).is_some()
            })
        }
        ReplyKeyMatcher::GenderFemale => gender == ChatGender::Female,
        ReplyKeyMatcher::GenderMale => gender == ChatGender::Male,
        ReplyKeyMatcher::GenderLess => gender == ChatGender::Genderless,
        ReplyKeyMatcher::Variables(pieces) => {
            let mut scratch = BotMatch::new();
            scratch.string.clone_from(&matched.string);
            if strings_match(pieces, &mut scratch) {
                matched.variables = scratch.variables;
                true
            } else {
                false
            }
        }
        ReplyKeyMatcher::Word(word) => {
            string_contains_word(message, word, CaseSensitivity::Insensitive).is_some()
        }
    }
}

/// Collection of reply-chat rules parsed from `botfiles/rchat.c`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReplyChats {
    /// Reply-chat rules in file order.
    pub chats: Vec<ReplyChat>,
}

impl ReplyChats {
    /// Load and parse a reply-chat file (`botfiles/rchat.c`) using a virtual
    /// file `loader` (`BotLoadReplyChat` in `be_ai_chat.c`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened, preprocessing
    /// fails, or any reply-chat block is malformed.
    pub fn load<F>(filename: &str, loader: F) -> Result<Self, ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let mut pc = make_botfiles_precompiler(loader);
        Self::load_with_precompiler(&mut pc, filename)
    }

    /// Parse reply chats directly from an in-memory string.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if preprocessing or parsing fails.
    pub fn load_from_str(filename: &str, source: &str) -> Result<Self, ChatError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory(filename, source.as_bytes())?;
        let result = parse_reply_chats_handle(&mut pc, handle);
        pc.free_source(handle);
        result
    }

    /// Load and parse reply chats using an existing [`Precompiler`].
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened or parsing fails.
    pub fn load_with_precompiler(pc: &mut Precompiler, filename: &str) -> Result<Self, ChatError> {
        let handle = open_botfile_source(pc, filename)?;
        let result = parse_reply_chats_handle(pc, handle);
        pc.free_source(handle);
        result
    }

    /// Number of reply-chat rules.
    pub fn len(&self) -> usize {
        self.chats.len()
    }

    /// Whether no reply-chat rules are loaded.
    pub fn is_empty(&self) -> bool {
        self.chats.is_empty()
    }

    /// Reset all reply-message recent-use timers to `0.0` (`BotResetChatAI`).
    pub fn reset_times(&mut self) {
        for rchat in &mut self.chats {
            for msg in &mut rchat.messages {
                msg.time = 0.0;
            }
        }
    }

    /// Check all reply templates for missing random-string keys
    /// (`BotCheckReplyChatIntegrety`).
    pub fn check_integrity(&self, random_strings: &RandomStrings) -> Vec<String> {
        let mut missing = Vec::new();
        for rchat in &self.chats {
            for msg in &rchat.messages {
                collect_missing_randoms(random_strings, &msg.text, &mut missing);
            }
        }
        missing
    }

    /// Find the highest-priority matching reply chat for `message`, choose a
    /// non-recent message template, mark it recently used, and return
    /// `(template, captured_match)`.
    ///
    /// Equal-priority ties prefer rules appearing later in the file, matching
    /// C's prepended linked-list traversal order.
    pub fn find_reply(
        &mut self,
        bot_name: &str,
        gender: ChatGender,
        message: &str,
        current_time: f32,
        rng_seed: &mut i32,
    ) -> Option<(String, BotMatch)> {
        let mut best: Option<(usize, usize, f32, BotMatch)> = None;

        // Iterate in reverse file order to mirror C's prepended replychatlist.
        for (chat_idx, rchat) in self.chats.iter().enumerate().rev() {
            let Some(matched) = rchat.matches(bot_name, gender, message) else {
                continue;
            };
            let beats_best = match &best {
                None => rchat.priority > -1.0,
                Some((_, _, best_prio, _)) => rchat.priority > *best_prio,
            };
            if !beats_best {
                continue;
            }
            if let Some(msg_idx) =
                choose_message_index(&rchat.messages, current_time, || q_random(rng_seed))
            {
                best = Some((chat_idx, msg_idx, rchat.priority, matched));
            }
        }

        let (chat_idx, msg_idx, _, matched) = best?;
        let msg = &mut self.chats[chat_idx].messages[msg_idx];
        msg.time = current_time + CHATMESSAGE_RECENTTIME;
        Some((msg.text.clone(), matched))
    }
}

fn parse_reply_chats_handle(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<ReplyChats, ChatError> {
    let mut chats = Vec::new();

    while let Some(token) = pc.read_token(handle)? {
        if !token.is_text("[") {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("expected [, found {}", token.string),
            ));
        }

        let mut keys = Vec::new();
        loop {
            let key = parse_reply_chat_key(pc, handle)?;
            keys.push(key);
            let _ = try_check_token_string(pc, handle, ",")?;
            if try_check_token_string(pc, handle, "]")? {
                break;
            }
        }

        pc.expect_token_string(handle, "=")?;
        let prio_tok = pc.expect_token_type(handle, TokenType::Number, 0)?;
        let priority = prio_tok.float_value;
        pc.expect_token_string(handle, "{")?;

        let mut messages = Vec::new();
        while !try_check_token_string(pc, handle, "}")? {
            let text = parse_chat_message(pc, handle)?;
            messages.push(ChatMessage::new(text));
        }

        chats.push(ReplyChat {
            keys,
            priority,
            messages,
        });
    }

    Ok(ReplyChats { chats })
}

fn parse_reply_chat_key(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<ReplyChatKey, ChatError> {
    let modifier = if try_check_token_string(pc, handle, "&")? {
        KeyModifier::And
    } else if try_check_token_string(pc, handle, "!")? {
        KeyModifier::Not
    } else {
        KeyModifier::Or
    };

    let matcher = if try_check_token_string(pc, handle, "name")? {
        ReplyKeyMatcher::Name
    } else if try_check_token_string(pc, handle, "female")? {
        ReplyKeyMatcher::GenderFemale
    } else if try_check_token_string(pc, handle, "male")? {
        ReplyKeyMatcher::GenderMale
    } else if try_check_token_string(pc, handle, "it")? {
        ReplyKeyMatcher::GenderLess
    } else if try_check_token_string(pc, handle, "(")? {
        let pieces = parse_match_pieces(pc, handle, ")")?;
        ReplyKeyMatcher::Variables(pieces)
    } else if try_check_token_string(pc, handle, "<")? {
        let mut names = Vec::new();
        loop {
            let name_tok = pc.expect_token_type(handle, TokenType::String, 0)?;
            names.push(name_tok.strip_double_quotes());
            if !try_check_token_string(pc, handle, ",")? {
                break;
            }
        }
        pc.expect_token_string(handle, ">")?;
        ReplyKeyMatcher::BotNames(names)
    } else {
        let str_tok = pc.expect_token_type(handle, TokenType::String, 0)?;
        ReplyKeyMatcher::Word(str_tok.strip_double_quotes())
    };

    Ok(ReplyChatKey { modifier, matcher })
}

// =========================================================================
// ChatFile (`botfiles/bots/*_t.c`)
// =========================================================================

/// One named `type "<name>" { ... }` section inside a bot [`ChatFile`]
/// (`bot_chattype_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct ChatType {
    /// Chat type name (e.g. `"game_enter"`, `"kill_insult"`, `"death_rail"`).
    pub name: String,
    /// Candidate chat message templates for this type.
    pub messages: Vec<ChatMessage>,
}

/// Parsed per-bot initial chat file (`bot_chat_t` in `be_ai_chat.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatFile {
    /// Selected `chat "<name>"` character name.
    pub chat_name: String,
    /// Loaded chat type groups in file order.
    pub types: Vec<ChatType>,
}

impl ChatFile {
    /// Load `chat "<chatname>"` from `chatfile` (`botfiles/bots/*_t.c`) using a
    /// virtual file `loader` (`BotLoadInitialChat` in `be_ai_chat.c`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if `chatfile` cannot be opened, preprocessing or
    /// parsing fails, or no `chat "<chatname>"` block is present.
    pub fn load<F>(chatfile: &str, chatname: &str, loader: F) -> Result<Self, ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let mut pc = make_botfiles_precompiler(loader);
        Self::load_with_precompiler(&mut pc, chatfile, chatname)
    }

    /// Parse `chat "<chatname>"` directly from an in-memory string.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if preprocessing/parsing fails or `chatname` is
    /// not found.
    pub fn load_from_str(chatfile: &str, chatname: &str, source: &str) -> Result<Self, ChatError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory(chatfile, source.as_bytes())?;
        let result = parse_chat_file_handle(&mut pc, handle, chatfile, chatname);
        pc.free_source(handle);
        result
    }

    /// Load `chat "<chatname>"` from `chatfile` using an existing [`Precompiler`].
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if the file cannot be opened, parsing fails, or
    /// `chatname` is absent.
    pub fn load_with_precompiler(
        pc: &mut Precompiler,
        chatfile: &str,
        chatname: &str,
    ) -> Result<Self, ChatError> {
        let handle = open_botfile_source(pc, chatfile)?;
        let result = parse_chat_file_handle(pc, handle, chatfile, chatname);
        pc.free_source(handle);
        result
    }

    /// Look up a [`ChatType`] by case-insensitive name.
    ///
    /// When duplicate `type` blocks exist (mirroring C's prepended linked
    /// list), the last-defined block matching `chat_type` is returned.
    pub fn get_chat_type(&self, chat_type: &str) -> Option<&ChatType> {
        self.types
            .iter()
            .rev()
            .find(|t| t.name.eq_ignore_ascii_case(chat_type))
    }

    /// Return the number of chat lines for `chat_type` (`BotNumInitialChats`).
    pub fn num_initial_chats(&self, chat_type: &str) -> usize {
        self.get_chat_type(chat_type)
            .map_or(0, |t| t.messages.len())
    }

    /// Choose one initial chat template for `chat_type`, preferring messages
    /// whose cooldown has expired and marking the chosen message recently used
    /// (`BotChooseInitialChatMessage` / `BotGetInitialChat`).
    pub fn choose_initial_chat(
        &mut self,
        chat_type: &str,
        current_time: f32,
        rng_seed: &mut i32,
    ) -> Option<String> {
        let found = self
            .types
            .iter_mut()
            .rev()
            .find(|t| t.name.eq_ignore_ascii_case(chat_type))?;
        let idx = choose_message_index(&found.messages, current_time, || q_random(rng_seed))?;
        let msg = &mut found.messages[idx];
        if msg.time <= current_time {
            msg.time = current_time + CHATMESSAGE_RECENTTIME;
        }
        Some(msg.text.clone())
    }

    /// Reset all message cooldown timestamps so every chat line is eligible again.
    pub fn reset_times(&mut self) {
        for chat_type in &mut self.types {
            for msg in &mut chat_type.messages {
                msg.time = -2.0 * CHATMESSAGE_RECENTTIME;
            }
        }
    }

    /// Check all initial chat templates for missing random-string keys
    /// (`BotCheckInitialChatIntegrety`).
    pub fn check_integrity(&self, random_strings: &RandomStrings) -> Vec<String> {
        let mut missing = Vec::new();
        for chat_type in &self.types {
            for msg in &chat_type.messages {
                collect_missing_randoms(random_strings, &msg.text, &mut missing);
            }
        }
        missing
    }
}

fn parse_chat_file_handle(
    pc: &mut Precompiler,
    handle: SourceHandle,
    chatfile: &str,
    chatname: &str,
) -> Result<ChatFile, ChatError> {
    let mut found_chat = false;
    let mut matched_name = String::new();
    let mut types = Vec::new();

    while let Some(token) = pc.read_token(handle)? {
        if !token.is_text("chat") {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unknown definition {}", token.string),
            ));
        }
        let name_tok = pc.expect_token_type(handle, TokenType::String, 0)?;
        let block_name = name_tok.strip_double_quotes();
        pc.expect_token_string(handle, "{")?;

        if block_name.eq_ignore_ascii_case(chatname) {
            found_chat = true;
            matched_name = block_name;
            parse_chat_types(pc, handle, &mut types)?;
        } else {
            skip_braced_block(pc, handle)?;
        }
    }

    if !found_chat {
        return Err(ChatError::ChatNotFound {
            filename: chatfile.to_string(),
            chat_name: chatname.to_string(),
        });
    }

    Ok(ChatFile {
        chat_name: matched_name,
        types,
    })
}

fn parse_chat_types(
    pc: &mut Precompiler,
    handle: SourceHandle,
    types: &mut Vec<ChatType>,
) -> Result<(), ChatError> {
    loop {
        let token = pc.expect_any_token(handle)?;
        if token.is_text("}") {
            return Ok(());
        }
        if !token.is_text("type") {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("expected type found {}", token.string),
            ));
        }
        let type_name_tok = pc.expect_token_type(handle, TokenType::String, 0)?;
        let type_name = truncate_utf8(&type_name_tok.strip_double_quotes(), MAX_CHATTYPE_NAME - 1);
        pc.expect_token_string(handle, "{")?;

        let mut messages = Vec::new();
        while !try_check_token_string(pc, handle, "}")? {
            let text = parse_chat_message(pc, handle)?;
            messages.push(ChatMessage::new(text));
        }

        types.push(ChatType {
            name: type_name,
            messages,
        });
    }
}

fn skip_braced_block(pc: &mut Precompiler, handle: SourceHandle) -> Result<(), ChatError> {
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

// =========================================================================
// ChatEngine (shared chat tables & expansion)
// =========================================================================

/// Shared chat AI tables loaded once at startup (`BotSetupChatAI`):
/// [`Synonyms`], [`RandomStrings`], [`MatchTemplates`], and [`ReplyChats`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatEngine {
    /// Synonym table (`botfiles/syn.c`).
    pub synonyms: Synonyms,
    /// Random string table (`botfiles/rnd.c`).
    pub random_strings: RandomStrings,
    /// Console/chat pattern match templates (`botfiles/match.c`).
    pub match_templates: MatchTemplates,
    /// Reply-chat rules (`botfiles/rchat.c`).
    pub reply_chats: ReplyChats,
}

impl ChatEngine {
    /// Create an empty [`ChatEngine`] with no loaded tables.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load the default Quake III Arena chat tables (`syn.c`, `rnd.c`,
    /// `match.c`, `rchat.c`) using `loader` (`BotSetupChatAI`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if any script file cannot be opened or fails to
    /// parse.
    pub fn setup<F>(loader: F) -> Result<Self, ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        Self::setup_with_files(
            DEFAULT_SYN_FILE,
            DEFAULT_RND_FILE,
            DEFAULT_MATCH_FILE,
            Some(DEFAULT_RCHAT_FILE),
            loader,
        )
    }

    /// Load chat tables from explicit filenames using `loader`. Pass
    /// `rchat_file = None` when chat replies are disabled (`nochat`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if any requested file cannot be opened or fails
    /// to parse.
    pub fn setup_with_files<F>(
        syn_file: &str,
        rnd_file: &str,
        match_file: &str,
        rchat_file: Option<&str>,
        loader: F,
    ) -> Result<Self, ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let mut pc = make_botfiles_precompiler(loader);
        Self::setup_with_precompiler(&mut pc, syn_file, rnd_file, match_file, rchat_file)
    }

    /// Load chat tables using an already-configured [`Precompiler`].
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if any requested file cannot be opened or fails
    /// to parse.
    pub fn setup_with_precompiler(
        pc: &mut Precompiler,
        syn_file: &str,
        rnd_file: &str,
        match_file: &str,
        rchat_file: Option<&str>,
    ) -> Result<Self, ChatError> {
        let synonyms = Synonyms::load_with_precompiler(pc, syn_file)?;
        let random_strings = RandomStrings::load_with_precompiler(pc, rnd_file)?;
        let match_templates = MatchTemplates::load_with_precompiler(pc, match_file)?;
        let reply_chats = match rchat_file {
            Some(file) => ReplyChats::load_with_precompiler(pc, file)?,
            None => ReplyChats::default(),
        };
        Ok(Self {
            synonyms,
            random_strings,
            match_templates,
            reply_chats,
        })
    }

    /// Match `text` against [`Self::match_templates`] (`BotFindMatch`).
    pub fn find_match(&self, text: &str, context: u64) -> Option<BotMatch> {
        self.match_templates.find_match(text, context)
    }

    /// Alias for [`Self::find_match`] (`BotMatchMessage`).
    pub fn match_message(&self, text: &str, context: u64) -> Option<BotMatch> {
        self.match_templates.match_message(text, context)
    }

    /// Replace synonyms in `text` using `context` (`BotReplaceSynonyms`).
    pub fn replace_synonyms(&self, text: &mut String, context: u64) {
        self.synonyms.replace_synonyms(text, context);
    }

    /// Replace weighted synonyms in `text` (`BotReplaceWeightedSynonyms`).
    pub fn replace_weighted_synonyms(&self, text: &mut String, context: u64, rng_seed: &mut i32) {
        self.synonyms
            .replace_weighted_synonyms(text, context, rng_seed);
    }

    /// Replace reply synonyms in `text` (`BotReplaceReplySynonyms`).
    pub fn replace_reply_synonyms(&self, text: &mut String, context: u64) {
        self.synonyms.replace_reply_synonyms(text, context);
    }

    /// Reset all reply-chat cooldown timers (`BotResetChatAI`).
    pub fn reset_reply_times(&mut self) {
        self.reply_chats.reset_times();
    }

    /// Execute one expansion pass over `template` (`BotExpandChatMessage`):
    /// substitutes `\x01v<n>\x01` match variables and `\x01r<name>\x01` random
    /// strings, then applies weighted synonyms in `contexts.message`.
    ///
    /// Returns `(expanded_text, expanded_any_random)`.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] on out-of-range variable index, unknown random
    /// string keyword, malformed escape token, or message length overflow.
    pub fn expand_chat_message(
        &self,
        template: &str,
        match_data: &BotMatch,
        contexts: ChatContexts,
        mode: ChatExpansionMode,
        rng_seed: &mut i32,
    ) -> Result<(String, bool), ChatError> {
        let bytes = template.as_bytes();
        let mut out = String::new();
        let mut pos = 0_usize;
        let mut expanded_random = false;

        while pos < bytes.len() {
            if bytes[pos] == ESCAPE_BYTE {
                pos += 1;
                match bytes.get(pos).copied() {
                    Some(b'v') => {
                        pos += 1;
                        let (var_idx, next_pos) = parse_escaped_var_index(bytes, pos)?;
                        pos = next_pos;
                        if let Some(raw) = match_data.variable(var_idx) {
                            let mut value = raw.to_string();
                            match mode {
                                ChatExpansionMode::Reply => {
                                    self.synonyms
                                        .replace_reply_synonyms(&mut value, contexts.variable);
                                }
                                ChatExpansionMode::Initial => {
                                    self.synonyms
                                        .replace_synonyms(&mut value, contexts.variable);
                                }
                            }
                            if out.len() + value.len() >= MAX_MESSAGE_SIZE {
                                return Err(ChatError::MessageTooLong {
                                    message: template.to_string(),
                                });
                            }
                            out.push_str(&value);
                        }
                    }
                    Some(b'r') => {
                        pos += 1;
                        let start = pos;
                        while pos < bytes.len() && bytes[pos] != ESCAPE_BYTE {
                            pos += 1;
                        }
                        let Some(name) = template.get(start..pos) else {
                            return Err(ChatError::InvalidEscape {
                                template: template.to_string(),
                            });
                        };
                        if pos < bytes.len() {
                            pos += 1;
                        }
                        let Some(chosen) = self.random_strings.random_string(name, rng_seed) else {
                            return Err(ChatError::UnknownRandomString {
                                name: name.to_string(),
                            });
                        };
                        if out.len() + chosen.len() >= MAX_MESSAGE_SIZE {
                            return Err(ChatError::MessageTooLong {
                                message: template.to_string(),
                            });
                        }
                        out.push_str(chosen);
                        expanded_random = true;
                    }
                    _ => {
                        return Err(ChatError::InvalidEscape {
                            template: template.to_string(),
                        });
                    }
                }
            } else if let Some(ch) = template[pos..].chars().next() {
                if out.len() + ch.len_utf8() >= MAX_MESSAGE_SIZE {
                    break;
                }
                out.push(ch);
                pos += ch.len_utf8();
            } else {
                break;
            }
        }

        self.synonyms
            .replace_weighted_synonyms(&mut out, contexts.message, rng_seed);
        if out.len() >= MAX_MESSAGE_SIZE {
            out = truncate_utf8(&out, MAX_MESSAGE_SIZE - 1);
        }

        Ok((out, expanded_random))
    }

    /// Iteratively expand `template` up to [`MAX_CHAT_EXPANSIONS`] (10) passes
    /// (`BotConstructChatMessage`), returning `(constructed_message, passes)`.
    ///
    /// Note: `~` synonym-protection tildes are preserved until
    /// [`BotChatState::get_chat_message`] / [`BotChatState::enter_chat`] (or an
    /// explicit [`bot_remove_tildes`] call), matching C.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if an expansion pass encounters an error.
    pub fn construct_chat_message(
        &self,
        template: &str,
        match_data: &BotMatch,
        contexts: ChatContexts,
        mode: ChatExpansionMode,
        rng_seed: &mut i32,
    ) -> Result<(String, usize), ChatError> {
        let mut current = template.to_string();
        let mut passes = 0_usize;

        for _ in 0..MAX_CHAT_EXPANSIONS {
            passes += 1;
            let (expanded, did_expand_random) =
                self.expand_chat_message(&current, match_data, contexts, mode, rng_seed)?;
            current = expanded;
            if !did_expand_random {
                break;
            }
        }

        Ok((current, passes))
    }
}

fn parse_escaped_var_index(bytes: &[u8], mut pos: usize) -> Result<(usize, usize), ChatError> {
    let mut num: usize = 0;
    while pos < bytes.len() && bytes[pos] != ESCAPE_BYTE {
        let digit = bytes[pos];
        if !digit.is_ascii_digit() {
            return Err(ChatError::VariableOutOfRange {
                variable: usize::MAX,
            });
        }
        num = num
            .saturating_mul(10)
            .saturating_add(usize::from(digit - b'0'));
        pos += 1;
    }
    if pos < bytes.len() {
        pos += 1;
    }
    if num >= MAX_MATCHVARIABLES {
        return Err(ChatError::VariableOutOfRange { variable: num });
    }
    Ok((num, pos))
}

// =========================================================================
// BotChatState (`bot_chatstate_t`)
// =========================================================================

/// Per-bot chat state (`bot_chatstate_t` in `be_ai_chat.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct BotChatState {
    gender: ChatGender,
    client: i32,
    name: String,
    chat_message: String,
    next_handle: i32,
    max_console_messages: usize,
    console_messages: VecDeque<BotConsoleMessage>,
    chat: Option<ChatFile>,
}

impl BotChatState {
    /// Create a fresh chat state with default console queue capacity
    /// ([`DEFAULT_MAX_MESSAGES`]).
    pub fn new() -> Self {
        Self::with_max_console_messages(DEFAULT_MAX_MESSAGES)
    }

    /// Create a fresh chat state with an explicit console queue capacity.
    pub fn with_max_console_messages(max_console_messages: usize) -> Self {
        Self {
            gender: ChatGender::Genderless,
            client: 0,
            name: String::new(),
            chat_message: String::new(),
            next_handle: 0,
            max_console_messages,
            console_messages: VecDeque::new(),
            chat: None,
        }
    }

    /// Enqueue a console message (`BotQueueConsoleMessage`).
    ///
    /// Returns the assigned handle (`1..=8192`), or `None` if the queue is at
    /// capacity (`empty console message heap`).
    pub fn queue_console_message(
        &mut self,
        message_type: i32,
        message: &str,
        time: f32,
    ) -> Option<i32> {
        if self.console_messages.len() >= self.max_console_messages {
            return None;
        }
        self.next_handle += 1;
        if self.next_handle <= 0 || self.next_handle > MAX_CONSOLE_HANDLE {
            self.next_handle = 1;
        }
        let handle = self.next_handle;
        self.console_messages.push_back(BotConsoleMessage {
            handle,
            time,
            message_type,
            message: truncate_utf8(message, MAX_MESSAGE_SIZE - 1),
        });
        Some(handle)
    }

    /// Remove the queued console message with `handle`
    /// (`BotRemoveConsoleMessage`). Returns `true` if a message was removed.
    pub fn remove_console_message(&mut self, handle: i32) -> bool {
        if let Some(idx) = self
            .console_messages
            .iter()
            .position(|msg| msg.handle == handle)
        {
            self.console_messages.remove(idx);
            true
        } else {
            false
        }
    }

    /// Peek at the oldest queued console message without removing it
    /// (`BotNextConsoleMessage`).
    pub fn next_console_message(&self) -> Option<BotConsoleMessage> {
        self.console_messages.front().cloned()
    }

    /// Return the number of queued console messages (`BotNumConsoleMessages`).
    pub fn num_console_messages(&self) -> usize {
        self.console_messages.len()
    }

    /// Remove all queued console messages.
    pub fn clear_console_messages(&mut self) {
        self.console_messages.clear();
    }

    /// Set the bot's gender using a C `CHAT_GENDER*` integer constant
    /// (`BotSetChatGender`).
    pub fn set_chat_gender(&mut self, gender: i32) {
        self.gender = ChatGender::from_raw(gender);
    }

    /// Set the bot's gender using [`ChatGender`].
    pub const fn set_gender(&mut self, gender: ChatGender) {
        self.gender = gender;
    }

    /// Return the bot's gender as a C `CHAT_GENDER*` constant.
    pub const fn chat_gender(&self) -> i32 {
        self.gender.as_raw()
    }

    /// Return the bot's [`ChatGender`].
    pub const fn gender(&self) -> ChatGender {
        self.gender
    }

    /// Set the bot's name and client number (`BotSetChatName`).
    ///
    /// Truncates `name` to `MAX_CHAT_NAME_SIZE - 1` (31) bytes like C's
    /// `char name[32]`.
    pub fn set_chat_name(&mut self, name: &str, client: i32) {
        self.client = client;
        self.name = truncate_utf8(name, MAX_CHAT_NAME_SIZE - 1);
    }

    /// Return the bot's stored chat name.
    pub fn chat_name(&self) -> &str {
        &self.name
    }

    /// Return the bot's stored client number.
    pub const fn client(&self) -> i32 {
        self.client
    }

    /// Load a bot chat file (`botfiles/bots/*_t.c`) using `loader`
    /// (`BotLoadChatFile`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if loading or parsing fails.
    pub fn load_chat_file<F>(
        &mut self,
        chatfile: &str,
        chatname: &str,
        loader: F,
    ) -> Result<(), ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        self.chat = None;
        let chat = ChatFile::load(chatfile, chatname, loader)?;
        self.chat = Some(chat);
        Ok(())
    }

    /// Load a bot chat file directly from an in-memory string.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if parsing fails or `chatname` is absent.
    pub fn load_chat_file_from_str(
        &mut self,
        chatfile: &str,
        chatname: &str,
        source: &str,
    ) -> Result<(), ChatError> {
        self.chat = None;
        let chat = ChatFile::load_from_str(chatfile, chatname, source)?;
        self.chat = Some(chat);
        Ok(())
    }

    /// Load a bot chat file using an existing [`Precompiler`].
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if opening or parsing fails.
    pub fn load_chat_file_with_precompiler(
        &mut self,
        pc: &mut Precompiler,
        chatfile: &str,
        chatname: &str,
    ) -> Result<(), ChatError> {
        self.chat = None;
        let chat = ChatFile::load_with_precompiler(pc, chatfile, chatname)?;
        self.chat = Some(chat);
        Ok(())
    }

    /// Install an already-loaded [`ChatFile`] into this chat state.
    pub fn set_chat_file(&mut self, chat: ChatFile) {
        self.chat = Some(chat);
    }

    /// Unload any attached [`ChatFile`] (`BotFreeChatFile`).
    pub fn free_chat_file(&mut self) {
        self.chat = None;
    }

    /// Borrow the loaded [`ChatFile`], if any.
    pub const fn chat_file(&self) -> Option<&ChatFile> {
        self.chat.as_ref()
    }

    /// Mutably borrow the loaded [`ChatFile`], if any.
    pub const fn chat_file_mut(&mut self) -> Option<&mut ChatFile> {
        self.chat.as_mut()
    }

    /// Return the number of chat templates for `chat_type`
    /// (`BotNumInitialChats`).
    pub fn num_initial_chats(&self, chat_type: &str) -> usize {
        self.chat
            .as_ref()
            .map_or(0, |chat| chat.num_initial_chats(chat_type))
    }

    /// Pick one raw initial chat template for `chat_type`
    /// (`BotChooseInitialChatMessage` / `BotGetInitialChat`).
    pub fn get_initial_chat(
        &mut self,
        chat_type: &str,
        current_time: f32,
        rng_seed: &mut i32,
    ) -> Option<String> {
        self.chat
            .as_mut()?
            .choose_initial_chat(chat_type, current_time, rng_seed)
    }

    /// Construct a chat message from `template` and store it in the pending
    /// output buffer (`BotConstructChatMessage`).
    ///
    /// Returns the number of expansion iterations performed.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if expansion fails (in which case the pending
    /// output buffer is left unchanged).
    pub fn construct_chat(
        &mut self,
        engine: &ChatEngine,
        template: &str,
        match_data: &BotMatch,
        contexts: ChatContexts,
        mode: ChatExpansionMode,
        rng_seed: &mut i32,
    ) -> Result<usize, ChatError> {
        let (constructed, passes) =
            engine.construct_chat_message(template, match_data, contexts, mode, rng_seed)?;
        self.chat_message = constructed;
        Ok(passes)
    }

    /// Select an initial chat line of `chat_type`, bind up to
    /// [`MAX_MATCHVARIABLES`] variables from `vars`, expand it, and store the
    /// result in the pending output buffer (`BotInitialChat`).
    ///
    /// Returns `true` if a message was selected and constructed.
    pub fn initial_chat(
        &mut self,
        engine: &ChatEngine,
        chat_type: &str,
        mcontext: u64,
        vars: &[Option<&str>],
        current_time: f32,
        rng_seed: &mut i32,
    ) -> bool {
        let Some(template) = self.get_initial_chat(chat_type, current_time, rng_seed) else {
            return false;
        };
        let mut match_data = BotMatch::new();
        for (idx, value) in vars.iter().take(MAX_MATCHVARIABLES).enumerate() {
            if let Some(text) = value {
                match_data.append_variable(idx, text);
            }
        }
        self.construct_chat(
            engine,
            &template,
            &match_data,
            ChatContexts::initial(mcontext),
            ChatExpansionMode::Initial,
            rng_seed,
        )
        .is_ok()
    }

    /// Match `message` against `engine.reply_chats`, attach any caller-supplied
    /// variables in `vars` (preserving match-captured variables for `None`
    /// slots), expand the reply template, and store it in the pending output
    /// buffer (`BotReplyChat`).
    ///
    /// Returns `true` if a reply was matched and constructed.
    pub fn reply_chat(
        &mut self,
        engine: &mut ChatEngine,
        message: &str,
        contexts: ChatContexts,
        vars: &[Option<&str>],
        current_time: f32,
        rng_seed: &mut i32,
    ) -> bool {
        let Some((template, mut best_match)) =
            engine
                .reply_chats
                .find_reply(&self.name, self.gender, message, current_time, rng_seed)
        else {
            return false;
        };
        for (idx, value) in vars.iter().take(MAX_MATCHVARIABLES).enumerate() {
            if let Some(text) = value {
                best_match.append_variable(idx, text);
            }
        }
        self.construct_chat(
            engine,
            &template,
            &best_match,
            contexts,
            ChatExpansionMode::Reply,
            rng_seed,
        )
        .is_ok()
    }

    /// Apply explicit gender pronoun substitution (`he/she/it`, `him/her/it`,
    /// `his/her/its`, `himself/herself/itself`) to the pending chat message
    /// using this state's [`ChatGender`].
    pub fn apply_gender_pronouns(&mut self) {
        self.chat_message = replace_gender_pronouns(&self.chat_message, self.gender);
    }

    /// Byte length of the currently selected pending chat message
    /// (`BotChatLength`).
    pub fn chat_length(&self) -> usize {
        self.chat_message.len()
    }

    /// Peek at the currently constructed chat message without clearing it or
    /// removing tildes.
    pub fn pending_chat_message(&self) -> &str {
        &self.chat_message
    }

    /// Strip tildes from the pending chat message, clear the pending buffer,
    /// and return the formatted outbound [`ChatCommand`] (`BotEnterChat`).
    ///
    /// Returns `None` if no chat message is currently pending.
    pub fn enter_chat(&mut self, client_to: i32, send_to: i32) -> Option<ChatCommand> {
        if self.chat_message.is_empty() {
            return None;
        }
        let mut message = std::mem::take(&mut self.chat_message);
        bot_remove_tildes(&mut message);
        let command = match send_to {
            CHAT_TEAM => format!("say_team {message}"),
            CHAT_TELL => format!("tell {client_to} {message}"),
            _ => format!("say {message}"),
        };
        Some(ChatCommand {
            client: self.client,
            client_to,
            send_to,
            message,
            command,
        })
    }

    /// Strip tildes from the pending chat message, return it, and clear the
    /// pending buffer (`BotGetChatMessage`).
    pub fn get_chat_message(&mut self) -> String {
        let mut message = std::mem::take(&mut self.chat_message);
        bot_remove_tildes(&mut message);
        message
    }

    /// Strip tildes from the pending chat message, clear the pending buffer,
    /// and return it truncated to at most `max_size.saturating_sub(1)` bytes
    /// (`BotGetChatMessage(cs, buf, size)`).
    pub fn get_chat_message_truncated(&mut self, max_size: usize) -> String {
        let message = self.get_chat_message();
        if max_size <= 1 {
            return String::new();
        }
        truncate_utf8(&message, max_size - 1)
    }

    /// Unify whitespace in `text` (`UnifyWhiteSpaces`).
    pub fn unify_white_spaces(text: &mut String) {
        unify_white_spaces(text);
    }

    /// Replace synonyms in `text` using `synonyms` and `context`
    /// (`BotReplaceSynonyms`).
    pub fn replace_synonyms(synonyms: &Synonyms, text: &mut String, context: u64) {
        synonyms.replace_synonyms(text, context);
    }
}

impl Default for BotChatState {
    fn default() -> Self {
        Self::new()
    }
}

// =========================================================================
// BotChatAi handle manager (`BotAllocChatState` / `BotFreeChatState`)
// =========================================================================

/// 1-based handle identifying an allocated [`BotChatState`] inside [`BotChatAi`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChatStateHandle(i32);

impl ChatStateHandle {
    /// Numeric 1-based handle value (`1..=MAX_CLIENTS`).
    pub const fn raw(self) -> i32 {
        self.0
    }
}

/// Handle-managed chat AI instance pairing a [`ChatEngine`] with up to
/// [`MAX_CLIENTS`] allocated [`BotChatState`] slots (`BotSetupChatAI`,
/// `BotShutdownChatAI`, `BotAllocChatState`, `BotFreeChatState`).
#[derive(Clone, Debug)]
pub struct BotChatAi {
    /// Shared chat tables (`syn.c`, `rnd.c`, `match.c`, `rchat.c`).
    pub engine: ChatEngine,
    /// Deterministic PRNG state used by handle-level chat operations.
    pub rng_seed: i32,
    states: Vec<Option<BotChatState>>,
    max_console_messages: usize,
}

impl BotChatAi {
    /// Create a [`BotChatAi`] wrapping an existing [`ChatEngine`].
    pub fn new(engine: ChatEngine) -> Self {
        Self {
            engine,
            rng_seed: 1,
            states: vec![None; MAX_CLIENTS],
            max_console_messages: DEFAULT_MAX_MESSAGES,
        }
    }

    /// Set up a [`BotChatAi`] by loading default Q3A chat scripts through
    /// `loader` (`BotSetupChatAI`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError`] if loading any chat table fails.
    pub fn setup<F>(loader: F) -> Result<Self, ChatError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let engine = ChatEngine::setup(loader)?;
        Ok(Self::new(engine))
    }

    /// Clear all chat states and loaded tables (`BotShutdownChatAI`).
    pub fn shutdown(&mut self) {
        self.states.fill(None);
        self.engine = ChatEngine::new();
    }

    /// Reset reply-chat cooldown timers (`BotResetChatAI`).
    pub fn reset(&mut self) {
        self.engine.reset_reply_times();
    }

    /// Allocate a new [`BotChatState`] slot (`BotAllocChatState`).
    ///
    /// Returns `None` if all [`MAX_CLIENTS`] slots are in use.
    pub fn alloc_chat_state(&mut self) -> Option<ChatStateHandle> {
        for (idx, slot) in self.states.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(BotChatState::with_max_console_messages(
                    self.max_console_messages,
                ));
                let raw = i32::try_from(idx + 1).ok()?;
                return Some(ChatStateHandle(raw));
            }
        }
        None
    }

    /// Free an allocated chat state (`BotFreeChatState`).
    ///
    /// # Errors
    ///
    /// Returns [`ChatError::InvalidChatState`] if `handle` is out of range or
    /// not allocated.
    pub fn free_chat_state(&mut self, handle: ChatStateHandle) -> Result<(), ChatError> {
        let idx = handle_to_index(handle)?;
        if self.states[idx].is_none() {
            return Err(ChatError::InvalidChatState { handle: handle.0 });
        }
        self.states[idx] = None;
        Ok(())
    }

    /// Borrow the [`BotChatState`] for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError::InvalidChatState`] if `handle` is invalid.
    pub fn state(&self, handle: ChatStateHandle) -> Result<&BotChatState, ChatError> {
        let idx = handle_to_index(handle)?;
        self.states[idx]
            .as_ref()
            .ok_or(ChatError::InvalidChatState { handle: handle.0 })
    }

    /// Mutably borrow the [`BotChatState`] for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError::InvalidChatState`] if `handle` is invalid.
    pub fn state_mut(&mut self, handle: ChatStateHandle) -> Result<&mut BotChatState, ChatError> {
        let idx = handle_to_index(handle)?;
        self.states[idx]
            .as_mut()
            .ok_or(ChatError::InvalidChatState { handle: handle.0 })
    }

    /// Run [`BotChatState::initial_chat`] on `handle` using this instance's
    /// shared [`ChatEngine`] and PRNG seed.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError::InvalidChatState`] if `handle` is invalid.
    pub fn initial_chat(
        &mut self,
        handle: ChatStateHandle,
        chat_type: &str,
        mcontext: u64,
        vars: &[Option<&str>],
        current_time: f32,
    ) -> Result<bool, ChatError> {
        let idx = handle_to_index(handle)?;
        let Some(state) = self.states[idx].as_mut() else {
            return Err(ChatError::InvalidChatState { handle: handle.0 });
        };
        Ok(state.initial_chat(
            &self.engine,
            chat_type,
            mcontext,
            vars,
            current_time,
            &mut self.rng_seed,
        ))
    }

    /// Run [`BotChatState::reply_chat`] on `handle` using this instance's
    /// shared [`ChatEngine`] and PRNG seed.
    ///
    /// # Errors
    ///
    /// Returns [`ChatError::InvalidChatState`] if `handle` is invalid.
    pub fn reply_chat(
        &mut self,
        handle: ChatStateHandle,
        message: &str,
        contexts: ChatContexts,
        vars: &[Option<&str>],
        current_time: f32,
    ) -> Result<bool, ChatError> {
        let idx = handle_to_index(handle)?;
        let Some(state) = self.states[idx].as_mut() else {
            return Err(ChatError::InvalidChatState { handle: handle.0 });
        };
        Ok(state.reply_chat(
            &mut self.engine,
            message,
            contexts,
            vars,
            current_time,
            &mut self.rng_seed,
        ))
    }
}

fn handle_to_index(handle: ChatStateHandle) -> Result<usize, ChatError> {
    if handle.0 <= 0 {
        return Err(ChatError::InvalidChatState { handle: handle.0 });
    }
    let Ok(idx) = usize::try_from(handle.0 - 1) else {
        return Err(ChatError::InvalidChatState { handle: handle.0 });
    };
    if idx >= MAX_CLIENTS {
        return Err(ChatError::InvalidChatState { handle: handle.0 });
    }
    Ok(idx)
}

// =========================================================================
// Internal helpers
// =========================================================================

fn choose_message_index(
    messages: &[ChatMessage],
    current_time: f32,
    next_rand: impl FnMut() -> f32,
) -> Option<usize> {
    if messages.is_empty() {
        return None;
    }
    let available: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, msg)| (msg.time <= current_time).then_some(idx))
        .collect();
    if !available.is_empty() {
        let pick = random_index(available.len(), next_rand);
        return available.get(pick).copied();
    }
    // All messages were used recently; pick the least-recently-used one.
    let mut best_idx = 0_usize;
    let mut best_time = messages[0].time;
    for (idx, msg) in messages.iter().enumerate().skip(1) {
        if msg.time < best_time {
            best_idx = idx;
            best_time = msg.time;
        }
    }
    Some(best_idx)
}

fn random_index(len: usize, mut next_rand: impl FnMut() -> f32) -> usize {
    if len <= 1 {
        return 0;
    }
    let sample = next_rand();
    let clamped = if sample.is_finite() {
        sample.clamp(0.0, 1.0 - f32::EPSILON)
    } else {
        0.0
    };
    let len_u32 = u32::try_from(len).unwrap_or(u32::MAX);
    let scaled = f64::from(clamped) * f64::from(len_u32);
    f64_to_usize_trunc(scaled).min(len - 1)
}

/// Truncate a non-negative finite `f64` toward zero into `usize` without `as` casts.
fn f64_to_usize_trunc(value: f64) -> usize {
    if !value.is_finite() || value < 1.0 {
        return 0;
    }
    let bits = value.to_bits();
    let exp_biased = (bits >> 52) & 0x7FF;
    if exp_biased < 1023 {
        return 0;
    }
    let exp = exp_biased - 1023;
    if exp >= 63 {
        return usize::MAX;
    }
    let significand = (bits & 0x000F_FFFF_FFFF_FFFF) | (1_u64 << 52);
    let mag = if exp >= 52 {
        significand << (exp - 52)
    } else {
        significand >> (52 - exp)
    };
    usize::try_from(mag).unwrap_or(usize::MAX)
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn make_botfiles_precompiler<F>(loader: F) -> Precompiler
where
    F: FnMut(&str) -> Option<Vec<u8>> + 'static,
{
    let mut pc = Precompiler::new();
    pc.add_include_path(BOTFILES_BASE_FOLDER);
    pc.set_loader(wrap_botfiles_loader(loader));
    pc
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

fn open_botfile_source(pc: &mut Precompiler, filename: &str) -> Result<SourceHandle, ChatError> {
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
            Err(ChatError::FileNotFound {
                filename: filename.to_string(),
                message: first_err.message,
            })
        }
    }
}

fn try_check_token_string(
    pc: &mut Precompiler,
    handle: SourceHandle,
    expected: &str,
) -> Result<bool, ChatError> {
    let Some(token) = pc.read_token(handle)? else {
        return Ok(false);
    };
    if token.is_text(expected) {
        return Ok(true);
    }
    pc.unread_token(handle, token);
    Ok(false)
}

fn parse_error(
    pc: &Precompiler,
    handle: SourceHandle,
    line: u32,
    message: impl Into<String>,
) -> ChatError {
    let filename = pc
        .source(handle)
        .map_or_default(|source| source.current_filename().to_string());
    ChatError::Parse {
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
) -> Result<i32, ChatError> {
    i32::try_from(value).map_err(|err| {
        parse_error(
            pc,
            handle,
            line,
            format!("integer value {value} out of i32 range: {err}"),
        )
    })
}
