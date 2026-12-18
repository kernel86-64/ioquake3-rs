//! OS platform abstraction layer ported from `code/sys/sys_main.c` and
//! `code/sys/sys_unix.c`.
//!
//! Provides safe, idiomatic Rust equivalents for:
//! - Monotonic millisecond clock and testable clock wrapper (`Sys_Milliseconds`, `Sys_Sleep`)
//! - Platform home/base paths and recursive directory creation (`Sys_DefaultHomePath`,
//!   `Sys_DefaultBasePath`, `Sys_Mkdir`)
//! - Q3A wildcard glob matching and deterministic directory listing (`Com_Filter`,
//!   `Com_FilterPath`, `Sys_ListFiles`, `Sys_ListFilteredFiles`)
//! - Buffered `qconsole.log` file sink with color-code stripping and size-based rotation
//! - Startup command-line normalization (`Sys_ParseArgs`, `Com_ParseCommandLine`)
//! - Host platform telemetry (`SysPlatformInfo`)

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use crate::files::sort_file_list;

/// Default idle sleep duration in milliseconds when [`sys_sleep`] receives a
/// negative timeout (mirrors `code/sys/sys_unix.c`'s non-TTY fallback).
pub const DEFAULT_IDLE_SLEEP_MS: i32 = 10;

/// Default console log filename (`qconsole.log`).
pub const DEFAULT_CONSOLE_LOG_NAME: &str = "qconsole.log";

/// Application directory appended to `$XDG_DATA_HOME` on Unix systems.
pub const XDG_APP_DIR: &str = "ioq3";

/// Legacy Quake III Arena dot-directory appended to `$HOME` on Unix systems.
pub const LEGACY_UNIX_HOME_DIR: &str = ".q3a";

/// Bitmask keeping wrapped millisecond timestamps within `0..=i32::MAX`
/// (~24.85 days, matching ioq3's signed 32-bit `curtime`).
const CLOCK_MASK_U128: u128 = 0x7fff_ffff;

/// Process-wide monotonic epoch used by [`sys_milliseconds`].
static PROCESS_EPOCH: OnceLock<Instant> = OnceLock::new();

/// Errors produced by OS abstraction operations in [`crate::sys`].
#[derive(Debug)]
pub enum SysError {
    /// Filesystem or operating-system I/O failure associated with `path`.
    Io {
        /// Path involved in the failing operation.
        path: PathBuf,
        /// Underlying OS error.
        source: io::Error,
    },
    /// Caller supplied an invalid or empty path.
    InvalidPath {
        /// Human-readable reason the path was rejected.
        reason: &'static str,
    },
    /// Caller supplied an invalid configuration value.
    InvalidConfig {
        /// Human-readable reason the configuration was rejected.
        reason: &'static str,
    },
}

impl SysError {
    /// Construct a [`SysError::Io`] preserving `path` and the underlying `source`.
    #[must_use]
    pub fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

impl fmt::Display for SysError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "system I/O error for '{}': {source}", path.display())
            }
            Self::InvalidPath { reason } => write!(f, "invalid system path: {reason}"),
            Self::InvalidConfig { reason } => write!(f, "invalid system configuration: {reason}"),
        }
    }
}

impl std::error::Error for SysError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::InvalidPath { .. } | Self::InvalidConfig { .. } => None,
        }
    }
}

/// Wrap an unsigned elapsed millisecond count cleanly into non-negative `i32`
/// (`0..=i32::MAX`), matching ioq3's signed 32-bit millisecond clock range.
#[must_use]
pub fn wrap_milliseconds(elapsed_ms: u128) -> i32 {
    let masked = elapsed_ms & CLOCK_MASK_U128;
    i32::try_from(masked).unwrap_or(0)
}

/// Return monotonic milliseconds elapsed since the first call in this process
/// (`Sys_Milliseconds`).
///
/// Anchors a process-wide [`Instant`] on first invocation and wraps cleanly
/// within non-negative `i32` (`0..=i32::MAX`).
#[must_use]
pub fn sys_milliseconds() -> i32 {
    let epoch = PROCESS_EPOCH.get_or_init(Instant::now);
    wrap_milliseconds(epoch.elapsed().as_millis())
}

/// Convert an ioq3 `Sys_Sleep(msec)` argument into an optional [`Duration`].
///
/// - `0` returns `None` (no sleep).
/// - Negative values return [`DEFAULT_IDLE_SLEEP_MS`] (10 ms), matching the
///   non-TTY fallback in `code/sys/sys_unix.c`.
/// - Positive values return `Duration::from_millis(msec)`.
#[must_use]
pub fn sleep_duration_for_msec(msec: i32) -> Option<Duration> {
    if msec == 0 {
        return None;
    }
    let millis = if msec < 0 {
        u64::try_from(DEFAULT_IDLE_SLEEP_MS).unwrap_or(10)
    } else {
        u64::try_from(msec).unwrap_or(0)
    };
    Some(Duration::from_millis(millis))
}

/// Pause the current thread for `msec` milliseconds (`Sys_Sleep`).
///
/// A zero argument returns immediately; a negative argument sleeps for
/// [`DEFAULT_IDLE_SLEEP_MS`] (10 ms), mirroring `code/sys/sys_unix.c` when
/// standard input is not being waited on.
pub fn sys_sleep(msec: i32) {
    if let Some(duration) = sleep_duration_for_msec(msec) {
        thread::sleep(duration);
    }
}

/// Testable engine millisecond clock wrapping [`sys_milliseconds`] or a
/// deterministic manually stepped counter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SysClock {
    /// Delegates to the process-wide monotonic wall clock ([`sys_milliseconds`]).
    #[default]
    System,
    /// Deterministic clock returning a caller-controlled non-negative timestamp.
    Manual(i32),
}

impl SysClock {
    /// Construct a clock backed by [`sys_milliseconds`].
    #[must_use]
    pub const fn system() -> Self {
        Self::System
    }

    /// Construct a deterministic manual clock initialized to `initial_ms`
    /// (negative values are clamped to `0`).
    #[must_use]
    pub const fn manual(initial_ms: i32) -> Self {
        let clamped = if initial_ms < 0 { 0 } else { initial_ms };
        Self::Manual(clamped)
    }

    /// Read the current timestamp in non-negative milliseconds.
    #[must_use]
    pub fn now_ms(&self) -> i32 {
        match self {
            Self::System => sys_milliseconds(),
            Self::Manual(ms) => (*ms).max(0),
        }
    }

    /// Advance a [`SysClock::Manual`] clock by `delta_ms` milliseconds, wrapping
    /// cleanly within `0..=i32::MAX`, and return the resulting timestamp.
    ///
    /// Negative `delta_ms` values are treated as `0` so the clock never steps
    /// backward. Calling this on [`SysClock::System`] returns the live
    /// [`sys_milliseconds`] reading unchanged.
    pub fn advance(&mut self, delta_ms: i32) -> i32 {
        match self {
            Self::System => sys_milliseconds(),
            Self::Manual(ms) => {
                let current = u128::from(u32::try_from((*ms).max(0)).unwrap_or(0));
                let step = u128::from(u32::try_from(delta_ms.max(0)).unwrap_or(0));
                let next = wrap_milliseconds(current.saturating_add(step));
                *ms = next;
                next
            }
        }
    }

    /// Set a [`SysClock::Manual`] clock to `ms` (negative values clamp to `0`).
    ///
    /// Has no effect on [`SysClock::System`].
    pub const fn set_ms(&mut self, ms: i32) {
        if let Self::Manual(current) = self {
            *current = if ms < 0 { 0 } else { ms };
        }
    }

    /// Sleep via [`sys_sleep`] for [`SysClock::System`], or deterministically
    /// advance the clock for [`SysClock::Manual`].
    pub fn sleep(&mut self, msec: i32) {
        match self {
            Self::System => sys_sleep(msec),
            Self::Manual(_) => {
                if msec > 0 {
                    let _ = self.advance(msec);
                } else if msec < 0 {
                    let _ = self.advance(DEFAULT_IDLE_SLEEP_MS);
                }
            }
        }
    }
}

/// Resolve the default user home directory from explicit environment values.
///
/// Prefers `<xdg_data_home>/ioq3` when `xdg_data_home` is set and non-empty,
/// falling back to `<home>/.q3a` when `home` is set and non-empty. Returns
/// `None` when neither value is available.
#[must_use]
pub fn resolve_home_path(xdg_data_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(xdg) = xdg_data_home.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(xdg).join(XDG_APP_DIR));
    }
    if let Some(home_dir) = home.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(home_dir).join(LEGACY_UNIX_HOME_DIR));
    }
    None
}

/// Resolve the platform default user home directory (`Sys_DefaultHomePath`).
///
/// On Unix, returns `$XDG_DATA_HOME/ioq3` if `XDG_DATA_HOME` is set and
/// non-empty, otherwise `$HOME/.q3a` if `HOME` is set and non-empty.
#[must_use]
pub fn default_home_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let appdata = std::env::var("APPDATA").ok();
        let profile = std::env::var("USERPROFILE").ok();
        resolve_home_path(appdata.as_deref(), profile.as_deref())
    }
    #[cfg(not(windows))]
    {
        let xdg = std::env::var("XDG_DATA_HOME").ok();
        let home = std::env::var("HOME").ok();
        resolve_home_path(xdg.as_deref(), home.as_deref())
    }
}

/// Resolve the default base directory from explicit executable and working
/// directory candidates.
///
/// Prefers the parent directory of `exe_path` when present and non-empty,
/// falling back to `cwd` when non-empty, and finally `"."`.
#[must_use]
pub fn resolve_base_path(exe_path: Option<&Path>, cwd: Option<&Path>) -> PathBuf {
    if let Some(exe) = exe_path
        && let Some(parent) = exe.parent()
        && !parent.as_os_str().is_empty()
    {
        return parent.to_path_buf();
    }
    if let Some(dir) = cwd
        && !dir.as_os_str().is_empty()
    {
        return dir.to_path_buf();
    }
    PathBuf::from(".")
}

/// Resolve the default game base directory (`Sys_DefaultBasePath` /
/// `Sys_DefaultInstallPath`).
///
/// Uses the directory containing the running executable when available, falling
/// back to the current working directory and finally `"."`.
#[must_use]
pub fn default_base_path() -> PathBuf {
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    resolve_base_path(exe.as_deref(), cwd.as_deref())
}

/// Ensure that `path` and all of its parent directories exist (`Sys_Mkdir` /
/// recursive parent creation).
///
/// Succeeds if `path` already exists as a directory.
///
/// # Errors
///
/// Returns [`SysError::InvalidPath`] if `path` is empty, or [`SysError::Io`]
/// if directory creation fails (for example, when an existing regular file
/// occupies `path` or permissions are insufficient).
pub fn ensure_dir_tree(path: &Path) -> Result<(), SysError> {
    if path.as_os_str().is_empty() {
        return Err(SysError::InvalidPath {
            reason: "directory path must not be empty",
        });
    }
    fs::create_dir_all(path).map_err(|source| SysError::io(path, source))
}

/// Case-comparison policy for [`wildcard_matches`] and [`filter_path_matches`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CaseMode {
    /// Compare characters with exact case (`"A"` != `"a"`).
    Sensitive,
    /// Compare characters case-insensitively (`"A"` == `"a"`).
    #[default]
    Insensitive,
}

/// Entry filter passed to [`list_filtered_files`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ListKind {
    /// Include only files (regular files and symlinks resolving to files).
    #[default]
    FilesOnly,
    /// Include only directories.
    DirectoriesOnly,
    /// Include both files and directories.
    FilesAndDirs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryKind {
    File,
    Directory,
}

const fn kind_matches(kind: ListKind, entry: EntryKind) -> bool {
    match kind {
        ListKind::FilesOnly => matches!(entry, EntryKind::File),
        ListKind::DirectoriesOnly => matches!(entry, EntryKind::Directory),
        ListKind::FilesAndDirs => true,
    }
}

fn glob_match_slice<T: Copy>(
    pat: &[T],
    txt: &[T],
    is_star: impl Fn(T) -> bool,
    is_qmark: impl Fn(T) -> bool,
    eq: impl Fn(T, T) -> bool,
) -> bool {
    let mut pat_idx = 0_usize;
    let mut txt_idx = 0_usize;
    let mut star_pat_idx: Option<usize> = None;
    let mut star_txt_idx = 0_usize;

    while txt_idx < txt.len() {
        if let Some(&pat_ch) = pat.get(pat_idx)
            && is_star(pat_ch)
        {
            star_pat_idx = Some(pat_idx);
            pat_idx += 1;
            star_txt_idx = txt_idx;
        } else if let Some(&pat_ch) = pat.get(pat_idx)
            && let Some(&txt_ch) = txt.get(txt_idx)
            && (is_qmark(pat_ch) || eq(pat_ch, txt_ch))
        {
            pat_idx += 1;
            txt_idx += 1;
        } else if let Some(saved_pat_idx) = star_pat_idx {
            star_txt_idx += 1;
            txt_idx = star_txt_idx;
            pat_idx = saved_pat_idx + 1;
        } else {
            return false;
        }
    }

    while let Some(&pat_ch) = pat.get(pat_idx) {
        if !is_star(pat_ch) {
            break;
        }
        pat_idx += 1;
    }

    pat_idx == pat.len()
}

/// Match `text` against a Quake III Arena glob `pattern` supporting `*`
/// (zero or more characters) and `?` (exactly one character).
///
/// Performs a full-string match in worst-case `O(pattern.len() * text.len())`
/// time without recursion.
#[must_use]
pub fn wildcard_matches(pattern: &str, text: &str, case_mode: CaseMode) -> bool {
    if pattern.is_ascii() && text.is_ascii() {
        let eq = match case_mode {
            CaseMode::Sensitive => |a: u8, b: u8| a == b,
            CaseMode::Insensitive => |a: u8, b: u8| a.eq_ignore_ascii_case(&b),
        };
        return glob_match_slice(
            pattern.as_bytes(),
            text.as_bytes(),
            |b| b == b'*',
            |b| b == b'?',
            eq,
        );
    }

    let pat_chars: Vec<char> = pattern.chars().collect();
    let txt_chars: Vec<char> = text.chars().collect();
    let eq = match case_mode {
        CaseMode::Sensitive => |a: char, b: char| a == b,
        CaseMode::Insensitive => |a: char, b: char| a.to_lowercase().eq(b.to_lowercase()),
    };
    glob_match_slice(&pat_chars, &txt_chars, |c| c == '*', |c| c == '?', eq)
}

fn normalize_q3_path_separators(input: &str) -> String {
    input
        .chars()
        .map(|ch| if ch == '\\' || ch == ':' { '/' } else { ch })
        .collect()
}

/// Match `path` against `pattern` after normalizing `\` and `:` separators to
/// `/` (`Com_FilterPath`).
#[must_use]
pub fn filter_path_matches(pattern: &str, path: &str, case_mode: CaseMode) -> bool {
    let norm_pattern = normalize_q3_path_separators(pattern);
    let norm_path = normalize_q3_path_separators(path);
    wildcard_matches(&norm_pattern, &norm_path, case_mode)
}

fn extension_matches(name: &str, ext: &str) -> bool {
    if ext.is_empty() {
        return true;
    }
    let name_bytes = name.as_bytes();
    let ext_bytes = ext.as_bytes();
    let Some(start) = name_bytes.len().checked_sub(ext_bytes.len()) else {
        return false;
    };
    name_bytes
        .get(start..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(ext_bytes))
}

fn classify_entry(entry: &fs::DirEntry) -> Result<Option<(EntryKind, RecursePolicy)>, SysError> {
    let path = entry.path();
    let file_type = entry
        .file_type()
        .map_err(|source| SysError::io(&path, source))?;
    if file_type.is_dir() {
        return Ok(Some((EntryKind::Directory, RecursePolicy::Descend)));
    }
    if file_type.is_symlink() {
        let Ok(meta) = fs::metadata(&path) else {
            return Ok(None);
        };
        let kind = if meta.is_dir() {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        return Ok(Some((kind, RecursePolicy::SkipSubtree)));
    }
    Ok(Some((EntryKind::File, RecursePolicy::SkipSubtree)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecursePolicy {
    Descend,
    SkipSubtree,
}

fn walk_filtered_recursive(
    dir: &Path,
    rel_prefix: &str,
    ext: &str,
    filter: &str,
    kind: ListKind,
    out: &mut Vec<String>,
) -> Result<(), SysError> {
    let read_dir = fs::read_dir(dir).map_err(|source| SysError::io(dir, source))?;
    for entry_result in read_dir {
        let entry = entry_result.map_err(|source| SysError::io(dir, source))?;
        let Some((entry_kind, recurse_policy)) = classify_entry(&entry)? else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel_path = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };

        if matches!(recurse_policy, RecursePolicy::Descend) {
            walk_filtered_recursive(&entry.path(), &rel_path, ext, filter, kind, out)?;
        }

        if kind_matches(kind, entry_kind)
            && extension_matches(&rel_path, ext)
            && filter_path_matches(filter, &rel_path, CaseMode::Insensitive)
        {
            out.push(rel_path);
        }
    }
    Ok(())
}

/// List directory entries under `dir` matching optional `extension`, optional
/// wildcard `filter`, and [`ListKind`], sorted deterministically via
/// [`crate::files::sort_file_list`] (`Sys_ListFiles` / `Sys_ListFilteredFiles`).
///
/// - When `filter` is `None`, scans only direct entries of `dir` and returns
///   their basenames.
/// - When `filter` is `Some(pattern)`, walks subdirectories recursively (avoiding
///   symlink directory loops), formats relative `/`-separated paths, and matches
///   each entry with [`filter_path_matches`] (`CaseMode::Insensitive`).
/// - When `extension` is `Some(ext)` and non-empty, requires a case-insensitive
///   suffix match (for example `".pk3"` or `".bsp"`).
///
/// # Errors
///
/// Returns [`SysError::InvalidPath`] if `dir` is empty, or [`SysError::Io`] if
/// `dir` (or a traversed subdirectory) cannot be read.
pub fn list_filtered_files(
    dir: &Path,
    extension: Option<&str>,
    filter: Option<&str>,
    kind: ListKind,
) -> Result<Vec<String>, SysError> {
    if dir.as_os_str().is_empty() {
        return Err(SysError::InvalidPath {
            reason: "directory path must not be empty",
        });
    }

    let ext = extension.unwrap_or("");
    let mut matches = Vec::new();

    if let Some(pattern) = filter {
        walk_filtered_recursive(dir, "", ext, pattern, kind, &mut matches)?;
    } else {
        let read_dir = fs::read_dir(dir).map_err(|source| SysError::io(dir, source))?;
        for entry_result in read_dir {
            let entry = entry_result.map_err(|source| SysError::io(dir, source))?;
            let Some((entry_kind, _)) = classify_entry(&entry)? else {
                continue;
            };
            if !kind_matches(kind, entry_kind) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if extension_matches(&name, ext) {
                matches.push(name);
            }
        }
    }

    // Establish a filesystem-independent tie-breaker before ioq3's stable
    // case-insensitive insertion sort.
    matches.sort();
    let mut byte_list: Vec<Vec<u8>> = matches.into_iter().map(String::into_bytes).collect();
    sort_file_list(&mut byte_list);
    let sorted = byte_list
        .into_iter()
        .map(|bytes| {
            String::from_utf8(bytes)
                .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
        })
        .collect();
    Ok(sorted)
}

/// Controls whether Quake III Arena color escape codes (`^0`..`^7`) are
/// stripped before writing to a [`ConsoleLogSink`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LogColorMode {
    /// Write color codes verbatim into the log output.
    PreserveColors,
    /// Strip `^0`..`^7` color escape sequences before writing.
    #[default]
    StripColors,
}

/// Controls when a [`ConsoleLogSink`] flushes buffered entries to disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LogFlushMode {
    /// Accumulate lines in memory until [`ConsoleLogSink::flush`] is called
    /// (mirrors `logfile 1`).
    #[default]
    Buffered,
    /// Flush immediately after each appended entry (mirrors `logfile 2`).
    Immediate,
}

/// Strip Quake III Arena color escape sequences (`^0`..`^7`) from `text`.
///
/// Any `^` immediately followed by an ASCII digit `'0'..='7'` is removed.
/// Standalone `^` characters (including at the end of the string), non-color
/// `^<char>` sequences, whitespace, newlines, and Unicode text are preserved.
#[must_use]
pub fn strip_q3_color_codes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '^'
            && let Some(&next) = chars.peek()
            && matches!(next, '0'..='7')
        {
            let _ = chars.next();
            continue;
        }
        out.push(ch);
    }
    out
}

/// Configuration options for opening a [`ConsoleLogSink`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleLogConfig {
    /// Destination path for the console log (typically `.../qconsole.log`).
    pub path: PathBuf,
    /// Whether to strip or preserve Quake III Arena `^0`..`^7` color codes.
    pub color_mode: LogColorMode,
    /// Whether writes are buffered until [`ConsoleLogSink::flush`] or flushed immediately.
    pub flush_mode: LogFlushMode,
    /// Optional maximum active file size in bytes before rotating to `<path>.1`.
    pub max_file_bytes: Option<u64>,
}

impl ConsoleLogConfig {
    /// Create a buffered log configuration for `path` with the given `color_mode`
    /// and rotation disabled.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, color_mode: LogColorMode) -> Self {
        Self {
            path: path.into(),
            color_mode,
            flush_mode: LogFlushMode::Buffered,
            max_file_bytes: None,
        }
    }

    /// Configure an optional rotation threshold in bytes.
    #[must_use]
    pub const fn with_max_file_bytes(mut self, max_file_bytes: Option<u64>) -> Self {
        self.max_file_bytes = max_file_bytes;
        self
    }

    /// Configure the [`LogFlushMode`].
    #[must_use]
    pub const fn with_flush_mode(mut self, flush_mode: LogFlushMode) -> Self {
        self.flush_mode = flush_mode;
        self
    }
}

/// Buffered file sink for Quake III Arena console output (`qconsole.log`).
///
/// Supports optional Q3 `^0`..`^7` color-code stripping, explicit or immediate
/// flushing, byte accounting, and size-based rotation to `<path>.1`.
#[derive(Debug)]
pub struct ConsoleLogSink {
    path: PathBuf,
    file: Option<File>,
    color_mode: LogColorMode,
    flush_mode: LogFlushMode,
    max_file_bytes: Option<u64>,
    pending_entries: Vec<String>,
    buffered_bytes: usize,
    current_file_bytes: u64,
    total_bytes_written: u64,
    rotation_count: u64,
}

impl ConsoleLogSink {
    /// Open a buffered console log sink at `path` with `color_mode` and
    /// rotation disabled.
    ///
    /// # Errors
    ///
    /// Returns [`SysError::InvalidPath`] if `path` is empty or [`SysError::Io`]
    /// if parent directory creation or file opening fails.
    pub fn new(path: impl Into<PathBuf>, color_mode: LogColorMode) -> Result<Self, SysError> {
        Self::open(ConsoleLogConfig::new(path, color_mode))
    }

    /// Open a console log sink from an explicit [`ConsoleLogConfig`].
    ///
    /// Creates any missing parent directories and truncates or creates the
    /// active log file.
    ///
    /// # Errors
    ///
    /// Returns [`SysError::InvalidPath`] if `config.path` is empty,
    /// [`SysError::InvalidConfig`] if `config.max_file_bytes` is `Some(0)`, or
    /// [`SysError::Io`] on filesystem errors.
    pub fn open(config: ConsoleLogConfig) -> Result<Self, SysError> {
        if config.path.as_os_str().is_empty() {
            return Err(SysError::InvalidPath {
                reason: "console log path must not be empty",
            });
        }
        if config.max_file_bytes == Some(0) {
            return Err(SysError::InvalidConfig {
                reason: "max_file_bytes must be greater than zero when enabled",
            });
        }
        if let Some(parent) = config.path.parent()
            && !parent.as_os_str().is_empty()
        {
            ensure_dir_tree(parent)?;
        }

        let file = create_log_file(&config.path)?;
        Ok(Self {
            path: config.path,
            file: Some(file),
            color_mode: config.color_mode,
            flush_mode: config.flush_mode,
            max_file_bytes: config.max_file_bytes,
            pending_entries: Vec::new(),
            buffered_bytes: 0,
            current_file_bytes: 0,
            total_bytes_written: 0,
            rotation_count: 0,
        })
    }

    /// Enable size-based log rotation at `max_bytes` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`SysError::InvalidConfig`] when `max_bytes == 0`.
    pub fn with_max_file_bytes(mut self, max_bytes: u64) -> Result<Self, SysError> {
        if max_bytes == 0 {
            return Err(SysError::InvalidConfig {
                reason: "max_file_bytes must be greater than zero",
            });
        }
        self.max_file_bytes = Some(max_bytes);
        Ok(self)
    }

    /// Configure the [`LogFlushMode`] on an existing sink.
    #[must_use]
    pub const fn with_flush_mode(mut self, flush_mode: LogFlushMode) -> Self {
        self.flush_mode = flush_mode;
        self
    }

    /// Append a console line, applying [`LogColorMode`] and ensuring a trailing
    /// `'\n'`.
    ///
    /// Returns the byte length of the formatted entry. In
    /// [`LogFlushMode::Buffered`] mode the entry remains buffered until
    /// [`ConsoleLogSink::flush`] is called; in [`LogFlushMode::Immediate`] mode
    /// it is flushed right away.
    ///
    /// # Errors
    ///
    /// Returns [`SysError::Io`] if immediate flushing or rotation fails.
    pub fn append_line(&mut self, line: &str) -> Result<usize, SysError> {
        let mut formatted = match self.color_mode {
            LogColorMode::PreserveColors => line.to_owned(),
            LogColorMode::StripColors => strip_q3_color_codes(line),
        };
        if !formatted.ends_with('\n') {
            formatted.push('\n');
        }
        let len = formatted.len();
        self.buffered_bytes = self.buffered_bytes.saturating_add(len);
        self.pending_entries.push(formatted);
        if matches!(self.flush_mode, LogFlushMode::Immediate) {
            let _ = self.flush()?;
        }
        Ok(len)
    }

    /// Append raw console text without forcing a trailing newline, applying
    /// [`LogColorMode`].
    ///
    /// Returns the byte length of the formatted fragment.
    ///
    /// # Errors
    ///
    /// Returns [`SysError::Io`] if immediate flushing or rotation fails.
    pub fn append_text(&mut self, text: &str) -> Result<usize, SysError> {
        let formatted = match self.color_mode {
            LogColorMode::PreserveColors => text.to_owned(),
            LogColorMode::StripColors => strip_q3_color_codes(text),
        };
        if formatted.is_empty() {
            return Ok(0);
        }
        let len = formatted.len();
        self.buffered_bytes = self.buffered_bytes.saturating_add(len);
        self.pending_entries.push(formatted);
        if matches!(self.flush_mode, LogFlushMode::Immediate) {
            let _ = self.flush()?;
        }
        Ok(len)
    }

    /// Flush all buffered log entries to disk, rotating to [`Self::rotated_path`]
    /// whenever writing an entry would exceed `max_file_bytes` on a non-empty
    /// active log file.
    ///
    /// Returns the total number of bytes written during this flush.
    ///
    /// # Errors
    ///
    /// Returns [`SysError::Io`] if writing, flushing, renaming, or reopening
    /// the log file fails.
    pub fn flush(&mut self) -> Result<usize, SysError> {
        if self.pending_entries.is_empty() {
            if let Some(file) = self.file.as_mut() {
                file.flush()
                    .map_err(|source| SysError::io(&self.path, source))?;
            }
            return Ok(0);
        }

        let entries = std::mem::take(&mut self.pending_entries);
        self.buffered_bytes = 0;

        let mut written_this_flush = 0_usize;
        for entry in &entries {
            let bytes = entry.as_bytes();
            let entry_len_u64 = u64::try_from(bytes.len()).unwrap_or(u64::MAX);

            if let Some(limit) = self.max_file_bytes
                && self.current_file_bytes > 0
                && self.current_file_bytes.saturating_add(entry_len_u64) > limit
            {
                self.rotate_file()?;
            }

            let file = self.ensure_file_open()?;
            file.write_all(bytes)
                .map_err(|source| SysError::io(&self.path, source))?;

            self.current_file_bytes = self.current_file_bytes.saturating_add(entry_len_u64);
            self.total_bytes_written = self.total_bytes_written.saturating_add(entry_len_u64);
            written_this_flush = written_this_flush.saturating_add(bytes.len());
        }

        if let Some(file) = self.file.as_mut() {
            file.flush()
                .map_err(|source| SysError::io(&self.path, source))?;
        }

        Ok(written_this_flush)
    }

    fn ensure_file_open(&mut self) -> Result<&mut File, SysError> {
        if self.file.is_none() {
            let opened = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .map_err(|source| SysError::io(&self.path, source))?;
            self.file = Some(opened);
        }
        self.file.as_mut().ok_or_else(|| {
            SysError::io(
                &self.path,
                io::Error::other("console log file handle unexpectedly closed"),
            )
        })
    }

    fn rotate_file(&mut self) -> Result<(), SysError> {
        if let Some(mut file) = self.file.take() {
            file.flush()
                .map_err(|source| SysError::io(&self.path, source))?;
        }

        let backup = self.rotated_path();
        if backup.exists() {
            fs::remove_file(&backup).map_err(|source| SysError::io(&backup, source))?;
        }
        fs::rename(&self.path, &backup).map_err(|source| SysError::io(&self.path, source))?;

        let fresh = create_log_file(&self.path)?;
        self.file = Some(fresh);
        self.current_file_bytes = 0;
        self.rotation_count = self.rotation_count.saturating_add(1);
        Ok(())
    }

    /// Total bytes flushed to disk across the lifetime of this sink (including
    /// bytes written prior to rotations).
    #[must_use]
    pub const fn total_bytes_written(&self) -> u64 {
        self.total_bytes_written
    }

    /// Bytes currently written to the active log file since creation or the
    /// most recent rotation.
    #[must_use]
    pub const fn current_file_bytes(&self) -> u64 {
        self.current_file_bytes
    }

    /// Bytes currently queued in memory waiting for [`ConsoleLogSink::flush`].
    #[must_use]
    pub const fn buffered_bytes(&self) -> usize {
        self.buffered_bytes
    }

    /// Number of size-based rotations completed by this sink.
    #[must_use]
    pub const fn rotation_count(&self) -> u64 {
        self.rotation_count
    }

    /// Active [`LogColorMode`].
    #[must_use]
    pub const fn color_mode(&self) -> LogColorMode {
        self.color_mode
    }

    /// Active [`LogFlushMode`].
    #[must_use]
    pub const fn flush_mode(&self) -> LogFlushMode {
        self.flush_mode
    }

    /// Path of the active console log file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Path of the rotated backup file (`<path>.1`).
    #[must_use]
    pub fn rotated_path(&self) -> PathBuf {
        let mut os = OsString::from(self.path.as_os_str());
        os.push(".1");
        PathBuf::from(os)
    }
}

impl Drop for ConsoleLogSink {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

fn create_log_file(path: &Path) -> Result<File, SysError> {
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|source| SysError::io(path, source))
}

fn is_already_quoted(arg: &str) -> bool {
    arg.len() >= 2
        && arg.starts_with('"')
        && arg.ends_with('"')
        && !arg[1..arg.len() - 1].contains('"')
}

fn needs_q3_quoting(arg: &str) -> bool {
    if arg.is_empty() {
        return true;
    }
    if is_already_quoted(arg) {
        return false;
    }
    arg.chars()
        .any(|ch| ch.is_ascii_whitespace() || ch == ';' || ch == '+')
        || arg.contains("//")
}

fn format_q3_arg(arg: &str) -> String {
    if needs_q3_quoting(arg) {
        format!("\"{arg}\"")
    } else {
        arg.to_owned()
    }
}

/// Normalize OS command-line arguments into newline-delimited Quake III Arena
/// command-buffer statements (`Sys_ParseArgs` / `Com_ParseCommandLine`).
///
/// Each `+command` token starts a new statement whose subsequent arguments are
/// space-joined (quoting tokens that are empty or contain whitespace, `;`, `+`,
/// or `//` unless already wrapped in double quotes).
///
/// Launcher-level `--` flags (such as `--version`, `--help`, or bare `--`) and
/// stray tokens preceding the first `+` command are omitted. Following
/// `code/sys/sys_main.c`, encountering `--uri` stops processing all subsequent
/// arguments.
///
/// # Examples
///
/// ```
/// use ioq3_qcommon::sys::normalize_command_line;
///
/// let script = normalize_command_line(&["+set", "dedicated", "2", "+map", "q3dm17"]);
/// assert_eq!(script, "set dedicated 2\nmap q3dm17\n");
/// ```
#[must_use]
pub fn normalize_command_line(args: &[&str]) -> String {
    let mut statements: Vec<String> = Vec::new();
    let mut current: Option<String> = None;

    for &arg in args {
        if arg == "--uri" {
            break;
        }
        if arg.starts_with("--") {
            if let Some(finished) = current.take() {
                statements.push(finished);
            }
            continue;
        }
        if let Some(rest) = arg.strip_prefix('+') {
            if let Some(finished) = current.take() {
                statements.push(finished);
            }
            let cmd = rest.trim();
            if !cmd.is_empty() {
                current = Some(cmd.to_owned());
            }
            continue;
        }
        if let Some(stmt) = current.as_mut() {
            stmt.push(' ');
            stmt.push_str(&format_q3_arg(arg));
        }
    }

    if let Some(finished) = current {
        statements.push(finished);
    }

    if statements.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    for stmt in statements {
        out.push_str(&stmt);
        out.push('\n');
    }
    out
}

/// Summary of the host operating system, CPU architecture, parallelism, and
/// pointer width (`Sys_Init` `arch` cvar & platform telemetry).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SysPlatformInfo {
    /// Operating system identifier from [`std::env::consts::OS`].
    pub os: &'static str,
    /// CPU architecture identifier from [`std::env::consts::ARCH`].
    pub arch: &'static str,
    /// Available hardware parallelism from [`std::thread::available_parallelism`],
    /// defaulting to `1` if unavailable.
    pub cpu_parallelism: usize,
    /// Target pointer width in bits (`usize::BITS`).
    pub pointer_width_bits: u32,
}

impl SysPlatformInfo {
    /// Detect the current host platform attributes.
    #[must_use]
    pub fn detect() -> Self {
        let cpu_parallelism =
            thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            cpu_parallelism,
            pointer_width_bits: usize::BITS,
        }
    }

    /// Format the ioq3 `arch` cvar string (`"<os> <arch>"`).
    #[must_use]
    pub fn arch_cvar_string(&self) -> String {
        format!("{} {}", self.os, self.arch)
    }
}
