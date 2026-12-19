//! Automatic multiplayer `.pk3` downloader supporting both HTTP/HTTPS redirects
//! (`sv_dlURL` / `sv_wwwBaseURL`) and classic Quake III Arena UDP block transfers
//! (`download` -> `SVC_DOWNLOAD` -> `nextdl` -> `donedl`).
//!
//! Mirrors authentic ioquake3 (`code/client/cl_parse.c`, `code/client/cl_main.c`,
//! `code/client/cl_http_curl.c`, `code/qcommon/files.c`):
//! - Parses `CS_SYSTEMINFO` / `CS_SERVERINFO` (`sv_referencedPakNames`,
//!   `sv_referencedPaks`, `sv_pakNames`, `sv_paks`, `sv_allowDownload`, `sv_dlURL`,
//!   `sv_wwwDownload`, `sv_wwwBaseURL`, `sv_wwwDlDisconnected`, `fs_game`).
//! - Never autodownloads official id Software paks (`baseq3/pak0..8`,
//!   `missionpack/pak0..3`) and strictly rejects path traversal (`..`, `\`, `:`,
//!   leading `/`, control characters, or non-`.pk3` files).
//! - Runs HTTP/HTTPS downloads in a background worker thread so the SDL2 render
//!   loop never stalls, with instant cancellation via `AtomicBool`.
//! - Automatically falls back from HTTP to UDP when permitted by server and client
//!   download policy.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "helper accessors and test hooks are consumed across client integration and unit tests"
    )
)]

use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use ioq3_qcommon::files::{check_dir_traversal, invalid_game_dir};
use ioq3_qcommon::http_dl::{
    DLF_ENABLE, DLF_NO_REDIRECT, DLF_NO_UDP, DownloadPolicy, MAX_REDIRECTS, build_pak_download_url,
    validate_redirect_base_url,
};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::paks_download::{DownloadBlock, is_protected_id_pak};

use crate::mp_world::{MpGamestateReady, MpWorldClient, ServerDownloadMeta};

/// Last-resort relative fallback directory for downloaded `.pk3` files when both `<basedir>`
/// and `$HOME/.q3a` are unavailable.
pub(crate) const DEFAULT_DOWNLOAD_FALLBACK_DIR: &str = "downloads";

/// Default fallback root for downloaded `.pk3` files when `<basedir>` is not writable:
/// matches authentic ioquake3 `fs_homepath` (`~/.q3a`), falling back to `./downloads`
/// only when `$HOME` is unset.
#[must_use]
pub(crate) fn default_download_fallback_root() -> PathBuf {
    ioq3_qcommon::pak::default_q3_homepath()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DOWNLOAD_FALLBACK_DIR))
}

/// Maximum permitted size of a single downloaded `.pk3` archive (512 MiB).
const MAX_DOWNLOAD_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum permitted HTTP response header size (64 KiB).
const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;

/// TCP connect timeout for pure-Rust HTTP downloads.
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Short socket read timeout enabling responsive cancellation checks during HTTP transfers.
const HTTP_READ_POLL_TIMEOUT: Duration = Duration::from_millis(250);

/// Maximum idle duration without receiving bytes before aborting an HTTP transfer.
const HTTP_IDLE_TIMEOUT: Duration = Duration::from_secs(20);

/// Maximum idle duration without receiving a UDP `SVC_DOWNLOAD` block before timing out.
const UDP_DOWNLOAD_STALL_TIMEOUT_MS: i32 = 15_000;

/// Maximum wait after sending `donedl` before falling back to loading the saved gamestate directly.
const POST_DOWNLOAD_GAMESTATE_FALLBACK_MS: i32 = 3_000;

/// Minimum bytes between progress messages emitted by the HTTP worker thread.
const HTTP_PROGRESS_REPORT_STEP: u64 = 32 * 1024;

/// A single `.pk3` archive missing locally and queued for download.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MissingPak {
    /// Validated game directory (`"baseq3"`, `"cpma"`, etc.).
    pub(crate) game_dir: String,
    /// Validated pak filename stem without `.pk3` (e.g. `"q3wcp9"`).
    pub(crate) pak_stem: String,
    /// Remote relative path sent to UDP `download` and appended to HTTP base URL
    /// (e.g. `"baseq3/q3wcp9.pk3"`).
    pub(crate) remote_rel_path: String,
    /// Expected signed 32-bit ioquake3 ZIP checksum (`pack->checksum`), if supplied.
    pub(crate) expected_checksum: Option<i32>,
}

/// Active download transport displayed on the connecting screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DownloadTransport {
    Http,
    Udp,
}

impl DownloadTransport {
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Udp => "UDP",
        }
    }
}

/// Live UI progress snapshot rendered on the Quake III connecting overlay.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DownloadUiProgress {
    /// Primary status line (e.g. `"Downloading baseq3/q3wcp9.pk3 (HTTP)"`).
    pub(crate) headline: String,
    /// Secondary progress line (e.g. `"42%  (1.25 MB / 3.00 MB)"`).
    pub(crate) detail: String,
    /// Optional completion fraction in `0.0..=1.0` for drawing a progress bar.
    pub(crate) fraction: Option<f32>,
    /// Active transport (`HTTP` or `UDP`).
    pub(crate) transport: DownloadTransport,
    /// Relative path of the file currently downloading.
    pub(crate) remote_rel_path: String,
    /// Bytes downloaded so far for the current file.
    pub(crate) bytes_downloaded: u64,
    /// Total file size in bytes, if announced by the server.
    pub(crate) total_bytes: Option<u64>,
    /// Client clock timestamp (`cls.realtime`, ms) when this file transfer started (`cl_downloadTime`).
    pub(crate) started_at_ms: i32,
}

/// Outcome of evaluating missing paks and starting downloads upon `SVC_GAMESTATE`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DownloadStartResult {
    /// All required paks are already loaded in `PakSet`.
    NoDownloadsNeeded,
    /// Missing paks were already present on disk in the download directory and can be hot-loaded immediately.
    LocalCacheHits(Vec<PathBuf>),
    /// Active downloads were started (plus any cached paks already found on disk).
    Started {
        logs: Vec<String>,
        disconnect_for_http: bool,
        already_cached: Vec<PathBuf>,
    },
    /// Paks are missing, but local or server policy forbids downloading them.
    Blocked {
        reason: String,
        missing_list: Vec<String>,
    },
}

/// Events surfaced each frame by [`PakDownloadManager::poll`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DownloadStepEvent {
    /// Informational or warning log line for the console.
    Log(String),
    /// One `.pk3` finished downloading and was verified on disk.
    PakCompleted(PathBuf),
    /// All queued downloads completed; caller should hot-load `downloaded_paths` and
    /// either reconnect (`needs_reconnect == true`) or wait for the post-`donedl` gamestate.
    AllCompleted {
        downloaded_paths: Vec<PathBuf>,
        saved_gamestate: MpGamestateReady,
        needs_reconnect: bool,
    },
    /// Download failed across all available transports.
    Failed {
        reason: String,
        saved_gamestate: MpGamestateReady,
    },
    /// Server did not resend `SVC_GAMESTATE` after `donedl`, so caller may fall back
    /// to loading the saved gamestate directly.
    PostDownloadGamestateFallback(MpGamestateReady),
}

/// Strictly validate a remote pak specification (such as `"baseq3/q3wcp9"` or
/// `"baseq3/q3wcp9.pk3"`) against Quake III path-safety rules (`FS_CheckDirTraversal`,
/// `FS_InvalidGameDir`, `FS_idPak`).
///
/// Rejects:
/// - empty paths, NUL or control characters, `?`, `#`
/// - `..` directory traversal segments
/// - leading or trailing `/`, backslashes (`\`), colons (`:`)
/// - deeper-than-two-segment paths (`a/b/c`)
/// - official id Software archives (`baseq3/pak0..8`, `missionpack/pak0..3`)
///
/// Returns `(game_dir, pak_stem)` without `.pk3`.
pub(crate) fn validate_remote_pak_spec(
    raw: &str,
    default_game_dir: &str,
) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.bytes().any(|b| b == 0 || b.is_ascii_control())
        || trimmed.contains("..")
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || check_dir_traversal(trimmed.as_bytes())
    {
        return Err(format!("unsafe pak path \"{raw}\""));
    }

    let segments: Vec<&str> = trimmed.split('/').collect();
    let (game_dir, raw_name) = match segments.as_slice() {
        [dir, name] => (*dir, *name),
        [name] => {
            let fallback =
                if default_game_dir.is_empty() || invalid_game_dir(default_game_dir.as_bytes()) {
                    "baseq3"
                } else {
                    default_game_dir
                };
            (fallback, *name)
        }
        _ => {
            return Err(format!("invalid pak path depth \"{raw}\""));
        }
    };

    if game_dir.is_empty()
        || game_dir == "."
        || invalid_game_dir(game_dir.as_bytes())
        || check_dir_traversal(game_dir.as_bytes())
    {
        return Err(format!("invalid game directory \"{game_dir}\""));
    }

    if raw_name.is_empty() || raw_name == "." {
        return Err(format!("invalid pak name \"{raw_name}\""));
    }

    let stem = strip_pk3_suffix_ci(raw_name).unwrap_or(raw_name);
    if stem.is_empty() || stem == "." || stem.ends_with('.') {
        return Err(format!("invalid pak stem \"{raw_name}\""));
    }

    // Reject explicit non-pk3 executable/script extensions if a server ever embeds one.
    if let Some((_, ext)) = stem.rsplit_once('.')
        && matches!(
            ext.to_ascii_lowercase().as_str(),
            "exe" | "dll" | "so" | "dylib" | "sh" | "bat" | "cmd" | "cfg" | "qvm" | "pk3dir"
        )
    {
        return Err(format!("forbidden pak extension in \"{raw}\""));
    }

    let combined = format!("{game_dir}/{stem}");
    if is_protected_id_pak(&combined) {
        return Err(format!("protected official id pak \"{combined}.pk3\""));
    }

    Ok((game_dir.to_owned(), stem.to_owned()))
}

/// Strictly validate a relative `.pk3` path (`"<gamedir>/<name>.pk3"`).
pub(crate) fn validate_pk3_rel_path(rel_path: &str) -> Result<(String, String), String> {
    let trimmed = rel_path.trim();
    if strip_pk3_suffix_ci(trimmed).is_none() {
        return Err(format!("pak path \"{rel_path}\" must end with .pk3"));
    }
    validate_remote_pak_spec(trimmed, "baseq3")
}

fn strip_pk3_suffix_ci(input: &str) -> Option<&str> {
    if input.len() >= 4 && input[input.len() - 4..].eq_ignore_ascii_case(".pk3") {
        Some(&input[..input.len() - 4])
    } else {
        None
    }
}

/// Compare the server's `CS_SYSTEMINFO` referenced paks (and `sv_pakNames` fallback when
/// `maps/<map_name>.bsp` is missing locally) against currently loaded [`PakSet`] archives,
/// returning the ordered deduplicated queue of missing custom `.pk3` files.
#[must_use]
pub(crate) fn detect_missing_paks(
    meta: &ServerDownloadMeta,
    map_name: &str,
    paks: &PakSet,
) -> Vec<MissingPak> {
    let default_game = meta.fs_game.trim();
    let mut missing = collect_missing_from_lists(
        &meta.sv_referenced_pak_names,
        &meta.sv_referenced_paks,
        default_game,
        paks,
    );

    let map_missing = !map_name.is_empty() && !paks.contains_file(&bsp_entry_for_map(map_name));
    if map_missing && missing.is_empty() {
        let mut fallback =
            collect_missing_from_lists(&meta.sv_pak_names, &meta.sv_paks, default_game, paks);
        let map_lower = map_name.to_ascii_lowercase();
        // Download any pak whose filename mentions the missing map first.
        fallback.sort_by_key(|pak| !pak.pak_stem.to_ascii_lowercase().contains(&map_lower));
        missing = fallback;
    }

    missing
}

fn bsp_entry_for_map(map_name: &str) -> String {
    if map_name.len() >= 4 && map_name[map_name.len() - 4..].eq_ignore_ascii_case(".bsp") {
        format!("maps/{map_name}")
    } else {
        format!("maps/{map_name}.bsp")
    }
}

fn collect_missing_from_lists(
    names_list: &str,
    checksums_list: &str,
    default_game_dir: &str,
    paks: &PakSet,
) -> Vec<MissingPak> {
    let names: Vec<&str> = names_list.split_whitespace().collect();
    let checksums: Vec<Option<i32>> = checksums_list
        .split_whitespace()
        .map(|tok| tok.parse::<i32>().ok())
        .collect();

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut out = Vec::new();

    for (idx, raw_name) in names.iter().enumerate() {
        let Ok((game_dir, pak_stem)) = validate_remote_pak_spec(raw_name, default_game_dir) else {
            continue;
        };
        let expected_checksum = checksums.get(idx).copied().flatten();
        let already_loaded = match expected_checksum {
            Some(chk) => paks.has_pak_checksum(chk),
            None => paks.has_pak_stem(&pak_stem),
        };
        if already_loaded {
            continue;
        }
        let dedup_key = (game_dir.to_ascii_lowercase(), pak_stem.to_ascii_lowercase());
        if !seen.insert(dedup_key) {
            continue;
        }
        let remote_rel_path = format!("{game_dir}/{pak_stem}.pk3");
        out.push(MissingPak {
            game_dir,
            pak_stem,
            remote_rel_path,
            expected_checksum,
        });
    }

    out
}

/// Resolve a writable directory for `<game_dir>`, trying `basedir` first and falling
/// back to `<fallback_root>/<game_dir>` (`./downloads/<game_dir>`).
pub(crate) fn resolve_download_dir(
    basedir: Option<&Path>,
    fallback_root: &Path,
    game_dir: &str,
) -> Result<PathBuf, String> {
    if game_dir.is_empty()
        || invalid_game_dir(game_dir.as_bytes())
        || check_dir_traversal(game_dir.as_bytes())
    {
        return Err(format!("invalid download game directory \"{game_dir}\""));
    }

    if let Some(bd) = basedir {
        let candidate = if bd
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(game_dir))
        {
            Some(bd.to_path_buf())
        } else if bd
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("baseq3"))
        {
            bd.parent().map(|parent| parent.join(game_dir))
        } else {
            Some(bd.join(game_dir))
        };

        if let Some(dir) = candidate
            && ensure_dir_writable(&dir).is_ok()
        {
            return Ok(dir);
        }
    }

    let fallback_dir = fallback_root.join(game_dir);
    ensure_dir_writable(&fallback_dir).map_err(|err| {
        format!(
            "cannot create writable download directory {}: {err}",
            fallback_dir.display()
        )
    })?;
    Ok(fallback_dir)
}

fn ensure_dir_writable(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let probe = dir.join(format!(".ioq3_dl_write_probe_{}", std::process::id()));
    File::create(&probe)?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Check whether `pak` already exists on disk in either `<basedir>` or `<fallback_root>`
/// with a matching ZIP checksum (when `expected_checksum` is known) so we never re-download
/// the same `.pk3` twice.
fn find_existing_downloaded_pak(
    basedir: Option<&Path>,
    fallback_root: &Path,
    pak: &MissingPak,
) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(bd) = basedir {
        if bd
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(&pak.game_dir))
        {
            dirs.push(bd.to_path_buf());
        } else if bd
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("baseq3"))
        {
            if let Some(parent) = bd.parent() {
                dirs.push(parent.join(&pak.game_dir));
            }
        } else {
            dirs.push(bd.join(&pak.game_dir));
        }
    }
    dirs.push(fallback_root.join(&pak.game_dir));
    dirs.push(fallback_root.to_path_buf());

    let mut file_names = vec![format!("{}.pk3", pak.pak_stem)];
    if let Some(chk) = pak.expected_checksum {
        file_names.push(format!("{}.{:08x}.pk3", pak.pak_stem, chk.cast_unsigned()));
    }

    for dir in dirs {
        for fname in &file_names {
            let candidate = dir.join(fname);
            if !candidate.is_file() {
                continue;
            }
            if let Ok(actual) = PakSet::zip_file_checksum(&candidate)
                && pak
                    .expected_checksum
                    .is_none_or(|expected| actual == expected)
            {
                return Some(candidate);
            }
        }
    }
    None
}

/// Compute `(tmp_path, final_path)` for downloading `pak`, preserving existing files with
/// different checksums by appending `.<checksum:08x>.pk3` (matching `FS_ComparePaks`).
fn prepare_download_paths(
    basedir: Option<&Path>,
    fallback_root: &Path,
    pak: &MissingPak,
) -> Result<(PathBuf, PathBuf), String> {
    let target_dir = resolve_download_dir(basedir, fallback_root, &pak.game_dir)?;
    let default_final = target_dir.join(format!("{}.pk3", pak.pak_stem));
    let final_path = if default_final.exists() {
        match pak.expected_checksum {
            Some(chk) => {
                target_dir.join(format!("{}.{:08x}.pk3", pak.pak_stem, chk.cast_unsigned()))
            }
            None => default_final,
        }
    } else {
        default_final
    };
    let mut tmp_name = final_path.file_name().map_or_else(
        || format!("{}.pk3", pak.pak_stem),
        |n| n.to_string_lossy().into_owned(),
    );
    tmp_name.push_str(".tmp");
    let tmp_path = target_dir.join(tmp_name);
    Ok((tmp_path, final_path))
}

#[derive(Debug)]
enum HttpWorkerEvent {
    Progress {
        bytes_downloaded: u64,
        total_bytes: Option<u64>,
    },
    Finished(Result<PathBuf, String>),
}

struct HttpTransferState {
    pak: MissingPak,
    url: String,
    tmp_path: PathBuf,
    rx: Receiver<HttpWorkerEvent>,
    cancel: Arc<AtomicBool>,
    bytes_downloaded: u64,
    total_bytes: Option<u64>,
    started_at_ms: i32,
}

impl std::fmt::Debug for HttpTransferState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransferState")
            .field("pak", &self.pak.remote_rel_path)
            .field("url", &self.url)
            .field("bytes_downloaded", &self.bytes_downloaded)
            .field("total_bytes", &self.total_bytes)
            .finish_non_exhaustive()
    }
}

struct UdpTransferState {
    pak: MissingPak,
    tmp_path: PathBuf,
    final_path: PathBuf,
    file: Option<File>,
    expected_block: i32,
    bytes_downloaded: u64,
    total_bytes: Option<u64>,
    started_at_ms: i32,
    last_activity_ms: i32,
}

impl std::fmt::Debug for UdpTransferState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpTransferState")
            .field("pak", &self.pak.remote_rel_path)
            .field("expected_block", &self.expected_block)
            .field("bytes_downloaded", &self.bytes_downloaded)
            .field("total_bytes", &self.total_bytes)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
enum ActiveTransfer {
    Http(HttpTransferState),
    Udp(UdpTransferState),
}

#[derive(Debug)]
struct ActiveQueueState {
    queue: VecDeque<MissingPak>,
    current: ActiveTransfer,
    completed_files: Vec<PathBuf>,
    saved_gamestate: MpGamestateReady,
    http_base_url: Option<String>,
    allow_udp: bool,
    disconnected_for_http: bool,
    download_basedir: Option<PathBuf>,
    fallback_dir: PathBuf,
    total_paks: usize,
    completed_paks: usize,
}

#[derive(Debug, Default)]
enum ManagerState {
    #[default]
    Idle,
    Downloading(Box<ActiveQueueState>),
    AwaitingPostDownloadGamestate {
        saved_gamestate: Box<MpGamestateReady>,
        sent_donedl_at_ms: i32,
    },
}

/// End-to-end multiplayer `.pk3` download orchestrator owned by `ClientSubsystems`.
#[derive(Debug)]
pub(crate) struct PakDownloadManager {
    state: ManagerState,
    fallback_dir: PathBuf,
}

impl Default for PakDownloadManager {
    fn default() -> Self {
        Self::new(default_download_fallback_root())
    }
}

impl PakDownloadManager {
    /// Construct a new idle [`PakDownloadManager`] with an explicit fallback download directory.
    #[must_use]
    pub(crate) fn new(fallback_dir: PathBuf) -> Self {
        Self {
            state: ManagerState::Idle,
            fallback_dir,
        }
    }

    /// True while actively downloading `.pk3` files or waiting for the post-`donedl` gamestate.
    #[must_use]
    pub(crate) const fn is_busy(&self) -> bool {
        !matches!(self.state, ManagerState::Idle)
    }

    /// Map name from the saved gamestate while downloads or post-download reload are active.
    #[must_use]
    pub(crate) fn saved_map_name(&self) -> Option<&str> {
        let name = match &self.state {
            ManagerState::Idle => return None,
            ManagerState::Downloading(active) => active.saved_gamestate.map_name.as_str(),
            ManagerState::AwaitingPostDownloadGamestate {
                saved_gamestate, ..
            } => saved_gamestate.map_name.as_str(),
        };
        (!name.is_empty()).then_some(name)
    }

    /// True while an HTTP download is in flight (allows keeping the download alive if the
    /// game server drops an idle client during a long HTTP transfer).
    #[must_use]
    pub(crate) const fn is_http_downloading(&self) -> bool {
        matches!(
            &self.state,
            ManagerState::Downloading(active) if matches!(active.current, ActiveTransfer::Http(_))
        )
    }

    /// Notify the manager that the UDP game server disconnected while an HTTP download is
    /// in progress, so it will automatically reconnect once the HTTP download finishes.
    pub(crate) fn mark_disconnected_during_http(&mut self) {
        if let ManagerState::Downloading(active) = &mut self.state {
            active.disconnected_for_http = true;
            active.allow_udp = false;
        }
    }

    /// Notify the manager that a fresh `SVC_GAMESTATE` arrived (clearing any pending
    /// post-`donedl` wait).
    pub(crate) fn notify_gamestate_received(&mut self) {
        if matches!(
            self.state,
            ManagerState::AwaitingPostDownloadGamestate { .. }
        ) {
            self.state = ManagerState::Idle;
        }
    }

    /// Cancel any active download, kill running HTTP workers/curl processes, send `stopdl`
    /// if a UDP transfer is active, delete `.tmp` files, and reset to `Idle`.
    pub(crate) fn cancel(&mut self, mp: Option<&mut MpWorldClient>) {
        if let ManagerState::Downloading(active) =
            std::mem::replace(&mut self.state, ManagerState::Idle)
        {
            match active.current {
                ActiveTransfer::Http(http) => {
                    http.cancel.store(true, Ordering::Relaxed);
                    let _ = fs::remove_file(&http.tmp_path);
                    let hdr = header_sidecar_path(&http.tmp_path);
                    let _ = fs::remove_file(hdr);
                }
                ActiveTransfer::Udp(mut udp) => {
                    drop(udp.file.take());
                    let _ = fs::remove_file(&udp.tmp_path);
                    if let Some(client) = mp {
                        client.set_download_expected_block(None);
                        client.send_reliable_command("stopdl");
                    }
                }
            }
        }
    }

    /// Inspect `gs` and `paks` to start downloading any missing custom `.pk3` archives.
    #[expect(
        clippy::too_many_lines,
        reason = "evaluates local cache, client/server download policy, and initiates first HTTP or UDP transfer"
    )]
    pub(crate) fn evaluate_and_start(
        &mut self,
        gs: &MpGamestateReady,
        paks: &PakSet,
        cl_allow_download: i32,
        mp: &mut MpWorldClient,
        now_ms: i32,
    ) -> DownloadStartResult {
        self.cancel(Some(mp));

        let missing_all = detect_missing_paks(&gs.download_meta, &gs.map_name, paks);
        if missing_all.is_empty() {
            return DownloadStartResult::NoDownloadsNeeded;
        }

        let basedir = paks.basedir().map(Path::to_path_buf);
        let mut already_cached = Vec::new();
        let mut to_download = VecDeque::new();
        for pak in missing_all {
            if let Some(existing) =
                find_existing_downloaded_pak(basedir.as_deref(), &self.fallback_dir, &pak)
            {
                already_cached.push(existing);
            } else {
                to_download.push_back(pak);
            }
        }

        if to_download.is_empty() {
            return DownloadStartResult::LocalCacheHits(already_cached);
        }

        let missing_list: Vec<String> = to_download
            .iter()
            .map(|p| p.remote_rel_path.clone())
            .collect();

        let client_policy = DownloadPolicy::from_cvar_flags(cl_allow_download);
        if client_policy == DownloadPolicy::Disabled {
            return DownloadStartResult::Blocked {
                reason: format!(
                    "Auto-download is disabled locally (cl_allowDownload {cl_allow_download}). Set 'seta cl_allowDownload 1' to download missing paks: {}",
                    missing_list.join(", ")
                ),
                missing_list,
            };
        }

        let (http_base_url, allow_udp, disconnect_for_http) =
            resolve_server_transports(&gs.download_meta, client_policy);

        if http_base_url.is_none() && !allow_udp {
            let reason = if gs.download_meta.sv_allow_download == 0
                && gs.download_meta.sv_www_download == 0
                && gs.download_meta.sv_dl_url.trim().is_empty()
                && gs.download_meta.sv_www_base_url.trim().is_empty()
            {
                format!(
                    "Server has downloads disabled (sv_allowDownload=0, no HTTP redirect URL); missing: {}",
                    missing_list.join(", ")
                )
            } else {
                format!(
                    "No compatible download transport (cl_allowDownload={cl_allow_download}, sv_allowDownload={}); missing: {}",
                    gs.download_meta.sv_allow_download,
                    missing_list.join(", ")
                )
            };
            return DownloadStartResult::Blocked {
                reason,
                missing_list,
            };
        }

        let Some(first_pak) = to_download.pop_front() else {
            return DownloadStartResult::NoDownloadsNeeded;
        };
        let total_paks = to_download.len().saturating_add(1);
        let mut logs = vec![format!("Need paks: {}", missing_list.join(", "))];

        let first_transfer = if let Some(base_url) = http_base_url.as_deref() {
            match start_http_transfer(
                &first_pak,
                base_url,
                basedir.as_deref(),
                &self.fallback_dir,
                now_ms,
            ) {
                Ok(http) => {
                    logs.push(format!(
                        "Downloading {} via HTTP ({})",
                        first_pak.remote_rel_path, http.url
                    ));
                    ActiveTransfer::Http(http)
                }
                Err(http_err) => {
                    logs.push(format!(
                        "^3HTTP download setup failed for {}: {http_err}",
                        first_pak.remote_rel_path
                    ));
                    if allow_udp {
                        match start_udp_transfer(
                            &first_pak,
                            basedir.as_deref(),
                            &self.fallback_dir,
                            mp,
                            now_ms,
                        ) {
                            Ok(udp) => {
                                logs.push(format!(
                                    "Falling back to UDP download for {}",
                                    first_pak.remote_rel_path
                                ));
                                ActiveTransfer::Udp(udp)
                            }
                            Err(udp_err) => {
                                return DownloadStartResult::Blocked {
                                    reason: format!(
                                        "Failed to start download for {}: HTTP ({http_err}), UDP ({udp_err})",
                                        first_pak.remote_rel_path
                                    ),
                                    missing_list,
                                };
                            }
                        }
                    } else {
                        return DownloadStartResult::Blocked {
                            reason: format!(
                                "Failed to start HTTP download for {}: {http_err}",
                                first_pak.remote_rel_path
                            ),
                            missing_list,
                        };
                    }
                }
            }
        } else {
            match start_udp_transfer(
                &first_pak,
                basedir.as_deref(),
                &self.fallback_dir,
                mp,
                now_ms,
            ) {
                Ok(udp) => {
                    logs.push(format!(
                        "Downloading {} via UDP...",
                        first_pak.remote_rel_path
                    ));
                    ActiveTransfer::Udp(udp)
                }
                Err(udp_err) => {
                    return DownloadStartResult::Blocked {
                        reason: format!(
                            "Failed to start UDP download for {}: {udp_err}",
                            first_pak.remote_rel_path
                        ),
                        missing_list,
                    };
                }
            }
        };

        let will_disconnect_for_http =
            disconnect_for_http && matches!(first_transfer, ActiveTransfer::Http(_));

        self.state = ManagerState::Downloading(Box::new(ActiveQueueState {
            queue: to_download,
            current: first_transfer,
            completed_files: already_cached.clone(),
            saved_gamestate: gs.clone(),
            http_base_url,
            allow_udp: allow_udp && !will_disconnect_for_http,
            disconnected_for_http: will_disconnect_for_http,
            download_basedir: basedir,
            fallback_dir: self.fallback_dir.clone(),
            total_paks,
            completed_paks: 0,
        }));

        DownloadStartResult::Started {
            logs,
            disconnect_for_http: will_disconnect_for_http,
            already_cached,
        }
    }

    /// Advance active HTTP/UDP transfers, ingest any incoming `SVC_DOWNLOAD` blocks,
    /// handle HTTP->UDP fallback, and emit completion or error events.
    #[expect(
        clippy::too_many_lines,
        reason = "drives HTTP worker channel, UDP block ingestion, fallback, queue progression, and completion"
    )]
    pub(crate) fn poll(
        &mut self,
        download_blocks: &[DownloadBlock],
        mut mp: Option<&mut MpWorldClient>,
        now_ms: i32,
    ) -> Vec<DownloadStepEvent> {
        enum TransferResolution {
            Ongoing,
            Completed(PathBuf),
            HttpFailedFallbackUdp(MissingPak, String),
            Failed(String),
        }

        let mut events = Vec::new();

        match &mut self.state {
            ManagerState::Idle => return events,
            ManagerState::AwaitingPostDownloadGamestate {
                saved_gamestate,
                sent_donedl_at_ms,
            } => {
                let elapsed = now_ms.wrapping_sub(*sent_donedl_at_ms);
                let has_snapshot = mp
                    .as_deref()
                    .is_some_and(MpWorldClient::is_ready_to_render_world);
                if elapsed >= POST_DOWNLOAD_GAMESTATE_FALLBACK_MS && has_snapshot {
                    let gs = (**saved_gamestate).clone();
                    self.state = ManagerState::Idle;
                    events.push(DownloadStepEvent::PostDownloadGamestateFallback(gs));
                }
                return events;
            }
            ManagerState::Downloading(_) => {}
        }

        let resolution = if let ManagerState::Downloading(active) = &mut self.state {
            match &mut active.current {
                ActiveTransfer::Http(http) => {
                    let mut outcome = TransferResolution::Ongoing;
                    loop {
                        match http.rx.try_recv() {
                            Ok(HttpWorkerEvent::Progress {
                                bytes_downloaded,
                                total_bytes,
                            }) => {
                                http.bytes_downloaded = bytes_downloaded;
                                if total_bytes.is_some() {
                                    http.total_bytes = total_bytes;
                                }
                            }
                            Ok(HttpWorkerEvent::Finished(Ok(path))) => {
                                outcome = TransferResolution::Completed(path);
                                break;
                            }
                            Ok(HttpWorkerEvent::Finished(Err(err))) => {
                                if active.allow_udp && !active.disconnected_for_http && mp.is_some()
                                {
                                    outcome = TransferResolution::HttpFailedFallbackUdp(
                                        http.pak.clone(),
                                        err,
                                    );
                                } else {
                                    outcome = TransferResolution::Failed(err);
                                }
                                break;
                            }
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                let err = format!(
                                    "HTTP download worker terminated unexpectedly for {}",
                                    http.pak.remote_rel_path
                                );
                                if active.allow_udp && !active.disconnected_for_http && mp.is_some()
                                {
                                    outcome = TransferResolution::HttpFailedFallbackUdp(
                                        http.pak.clone(),
                                        err,
                                    );
                                } else {
                                    outcome = TransferResolution::Failed(err);
                                }
                                break;
                            }
                        }
                    }
                    outcome
                }
                ActiveTransfer::Udp(udp) => {
                    let mut outcome = TransferResolution::Ongoing;
                    for block in download_blocks {
                        udp.last_activity_ms = now_ms;
                        match ingest_udp_block(udp, block, mp.as_deref_mut(), now_ms) {
                            UdpBlockOutcome::Continue => {}
                            UdpBlockOutcome::Completed(path) => {
                                outcome = TransferResolution::Completed(path);
                                break;
                            }
                            UdpBlockOutcome::Failed(err) => {
                                outcome = TransferResolution::Failed(err);
                                break;
                            }
                        }
                    }
                    if matches!(outcome, TransferResolution::Ongoing)
                        && now_ms.wrapping_sub(udp.last_activity_ms)
                            >= UDP_DOWNLOAD_STALL_TIMEOUT_MS
                    {
                        drop(udp.file.take());
                        let _ = fs::remove_file(&udp.tmp_path);
                        if let Some(client) = mp.as_deref_mut() {
                            client.set_download_expected_block(None);
                            client.send_reliable_command("stopdl");
                            client.flush_reliable_commands(now_ms);
                        }
                        outcome = TransferResolution::Failed(format!(
                            "UDP download timed out for {}",
                            udp.pak.remote_rel_path
                        ));
                    }
                    outcome
                }
            }
        } else {
            TransferResolution::Ongoing
        };

        match resolution {
            TransferResolution::Ongoing => {}
            TransferResolution::HttpFailedFallbackUdp(pak, http_err) => {
                events.push(DownloadStepEvent::Log(format!(
                    "^3HTTP download failed for {}: {http_err}. Falling back to UDP...",
                    pak.remote_rel_path
                )));
                if let ManagerState::Downloading(active) = &mut self.state {
                    if let Some(client) = mp.as_deref_mut() {
                        match start_udp_transfer(
                            &pak,
                            active.download_basedir.as_deref(),
                            &active.fallback_dir,
                            client,
                            now_ms,
                        ) {
                            Ok(udp) => {
                                active.current = ActiveTransfer::Udp(udp);
                            }
                            Err(udp_err) => {
                                let gs = active.saved_gamestate.clone();
                                self.state = ManagerState::Idle;
                                events.push(DownloadStepEvent::Failed {
                                    reason: format!(
                                        "HTTP failed ({http_err}) and UDP fallback failed ({udp_err})"
                                    ),
                                    saved_gamestate: gs,
                                });
                            }
                        }
                    } else {
                        let gs = active.saved_gamestate.clone();
                        self.state = ManagerState::Idle;
                        events.push(DownloadStepEvent::Failed {
                            reason: format!(
                                "HTTP download failed ({http_err}) and server connection closed"
                            ),
                            saved_gamestate: gs,
                        });
                    }
                }
            }
            TransferResolution::Completed(path) => {
                events.push(DownloadStepEvent::Log(format!(
                    "^2Downloaded {}",
                    path.display()
                )));
                events.push(DownloadStepEvent::PakCompleted(path.clone()));

                let next_state_action = if let ManagerState::Downloading(active) = &mut self.state {
                    active.completed_files.push(path);
                    active.completed_paks = active.completed_paks.saturating_add(1);

                    if let Some(next_pak) = active.queue.pop_front() {
                        match start_next_pak(active, &next_pak, mp.as_deref_mut(), now_ms) {
                            Ok((next_transfer, log_line)) => {
                                active.current = next_transfer;
                                events.push(DownloadStepEvent::Log(log_line));
                                None
                            }
                            Err(err) => Some(Err((err, active.saved_gamestate.clone()))),
                        }
                    } else {
                        Some(Ok((
                            active.completed_files.clone(),
                            active.saved_gamestate.clone(),
                            active.disconnected_for_http || mp.is_none(),
                        )))
                    }
                } else {
                    None
                };

                if let Some(done) = next_state_action {
                    match done {
                        Ok((downloaded_paths, saved_gamestate, needs_reconnect)) => {
                            if needs_reconnect {
                                self.state = ManagerState::Idle;
                            } else {
                                if let Some(client) = mp.as_deref_mut() {
                                    client.set_download_expected_block(None);
                                    client.send_reliable_command("donedl");
                                    client.flush_reliable_commands(now_ms);
                                }
                                self.state = ManagerState::AwaitingPostDownloadGamestate {
                                    saved_gamestate: Box::new(saved_gamestate.clone()),
                                    sent_donedl_at_ms: now_ms,
                                };
                            }
                            events.push(DownloadStepEvent::AllCompleted {
                                downloaded_paths,
                                saved_gamestate,
                                needs_reconnect,
                            });
                        }
                        Err((reason, saved_gamestate)) => {
                            self.state = ManagerState::Idle;
                            events.push(DownloadStepEvent::Failed {
                                reason,
                                saved_gamestate,
                            });
                        }
                    }
                }
            }
            TransferResolution::Failed(reason) => {
                if let ManagerState::Downloading(active) =
                    std::mem::replace(&mut self.state, ManagerState::Idle)
                {
                    if let Some(client) = mp {
                        client.set_download_expected_block(None);
                    }
                    events.push(DownloadStepEvent::Failed {
                        reason,
                        saved_gamestate: active.saved_gamestate,
                    });
                }
            }
        }

        events
    }

    /// Snapshot live download progress for rendering on `draw_connecting_screen`.
    #[must_use]
    pub(crate) fn progress_ui(&self) -> Option<DownloadUiProgress> {
        match &self.state {
            ManagerState::Idle => None,
            ManagerState::AwaitingPostDownloadGamestate { .. } => Some(DownloadUiProgress {
                headline: "Reloading downloaded paks...".to_owned(),
                detail: "Syncing gamestate with server...".to_owned(),
                fraction: Some(1.0),
                transport: DownloadTransport::Udp,
                remote_rel_path: String::new(),
                bytes_downloaded: 0,
                total_bytes: None,
                started_at_ms: 0,
            }),
            ManagerState::Downloading(active) => {
                let (transport, remote_rel_path, bytes_downloaded, total_bytes, started_at_ms) =
                    match &active.current {
                        ActiveTransfer::Http(http) => (
                            DownloadTransport::Http,
                            http.pak.remote_rel_path.clone(),
                            http.bytes_downloaded,
                            http.total_bytes,
                            http.started_at_ms,
                        ),
                        ActiveTransfer::Udp(udp) => (
                            DownloadTransport::Udp,
                            udp.pak.remote_rel_path.clone(),
                            udp.bytes_downloaded,
                            udp.total_bytes,
                            udp.started_at_ms,
                        ),
                    };
                let index_suffix = if active.total_paks > 1 {
                    let current_num = active
                        .completed_paks
                        .saturating_add(1)
                        .min(active.total_paks);
                    format!(" [{current_num}/{}]", active.total_paks)
                } else {
                    String::new()
                };
                let headline = format!(
                    "Downloading {remote_rel_path} ({}){index_suffix}",
                    transport.label()
                );
                let (detail, fraction) = format_progress_detail(bytes_downloaded, total_bytes);
                Some(DownloadUiProgress {
                    headline,
                    detail,
                    fraction,
                    transport,
                    remote_rel_path,
                    bytes_downloaded,
                    total_bytes,
                    started_at_ms,
                })
            }
        }
    }
}

fn resolve_server_transports(
    meta: &ServerDownloadMeta,
    client_policy: DownloadPolicy,
) -> (Option<String>, bool, bool) {
    let raw_http_url = if meta.sv_www_download != 0 && !meta.sv_www_base_url.trim().is_empty() {
        Some(meta.sv_www_base_url.trim())
    } else if (meta.sv_allow_download & DLF_ENABLE) != 0
        && (meta.sv_allow_download & DLF_NO_REDIRECT) == 0
    {
        if !meta.sv_dl_url.trim().is_empty() {
            Some(meta.sv_dl_url.trim())
        } else if !meta.sv_www_base_url.trim().is_empty() {
            Some(meta.sv_www_base_url.trim())
        } else {
            None
        }
    } else {
        None
    };

    let http_base_url = if client_policy.allows_http() {
        raw_http_url.and_then(|url| validate_redirect_base_url(url).ok())
    } else {
        None
    };

    let server_udp_allowed =
        (meta.sv_allow_download & DLF_ENABLE) != 0 && (meta.sv_allow_download & DLF_NO_UDP) == 0;
    let allow_udp = client_policy.allows_udp() && server_udp_allowed;
    let disconnect_for_http = meta.sv_www_dl_disconnected != 0;

    (http_base_url, allow_udp, disconnect_for_http)
}

fn start_next_pak(
    active: &ActiveQueueState,
    pak: &MissingPak,
    mp: Option<&mut MpWorldClient>,
    now_ms: i32,
) -> Result<(ActiveTransfer, String), String> {
    if let Some(base_url) = active.http_base_url.as_deref() {
        match start_http_transfer(
            pak,
            base_url,
            active.download_basedir.as_deref(),
            &active.fallback_dir,
            now_ms,
        ) {
            Ok(http) => {
                let log = format!(
                    "Downloading {} via HTTP ({})",
                    pak.remote_rel_path, http.url
                );
                return Ok((ActiveTransfer::Http(http), log));
            }
            Err(http_err) => {
                if !active.allow_udp || active.disconnected_for_http {
                    return Err(format!(
                        "HTTP download failed for {}: {http_err}",
                        pak.remote_rel_path
                    ));
                }
            }
        }
    }

    let Some(client) = mp else {
        return Err(format!(
            "Cannot start UDP download for {}: not connected to server",
            pak.remote_rel_path
        ));
    };
    let udp = start_udp_transfer(
        pak,
        active.download_basedir.as_deref(),
        &active.fallback_dir,
        client,
        now_ms,
    )?;
    let log = format!("Downloading {} via UDP...", pak.remote_rel_path);
    Ok((ActiveTransfer::Udp(udp), log))
}

fn start_http_transfer(
    pak: &MissingPak,
    base_url: &str,
    basedir: Option<&Path>,
    fallback_root: &Path,
    now_ms: i32,
) -> Result<HttpTransferState, String> {
    let pak_filename = format!("{}.pk3", pak.pak_stem);
    let url = build_pak_download_url(base_url, &pak.game_dir, &pak_filename)
        .map_err(|err| err.to_string())?;
    let (tmp_path, final_path) = prepare_download_paths(basedir, fallback_root, pak)?;

    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));

    let worker_url = url.clone();
    let worker_tmp = tmp_path.clone();
    let worker_final = final_path;
    let worker_cancel = Arc::clone(&cancel);
    let expected_checksum = pak.expected_checksum;
    let remote_label = pak.remote_rel_path.clone();

    thread::spawn(move || {
        let result = run_http_download_worker(
            &worker_url,
            &worker_tmp,
            &worker_final,
            expected_checksum,
            &remote_label,
            &worker_cancel,
            &tx,
        );
        let _ = tx.send(HttpWorkerEvent::Finished(result));
    });

    Ok(HttpTransferState {
        pak: pak.clone(),
        url,
        tmp_path,
        rx,
        cancel,
        bytes_downloaded: 0,
        total_bytes: None,
        started_at_ms: now_ms,
    })
}

fn start_udp_transfer(
    pak: &MissingPak,
    basedir: Option<&Path>,
    fallback_root: &Path,
    mp: &mut MpWorldClient,
    now_ms: i32,
) -> Result<UdpTransferState, String> {
    let (tmp_path, final_path) = prepare_download_paths(basedir, fallback_root, pak)?;
    mp.set_download_expected_block(Some(0));
    mp.send_reliable_command(&format!("download {}", pak.remote_rel_path));
    mp.flush_reliable_commands(now_ms);

    Ok(UdpTransferState {
        pak: pak.clone(),
        tmp_path,
        final_path,
        file: None,
        expected_block: 0,
        bytes_downloaded: 0,
        total_bytes: None,
        started_at_ms: now_ms,
        last_activity_ms: now_ms,
    })
}

enum UdpBlockOutcome {
    Continue,
    Completed(PathBuf),
    Failed(String),
}

#[expect(
    clippy::too_many_lines,
    reason = "handles block validation, error/EOF framing, file creation/write, nextdl acks, and atomic finalization"
)]
fn ingest_udp_block(
    udp: &mut UdpTransferState,
    block: &DownloadBlock,
    mp: Option<&mut MpWorldClient>,
    now_ms: i32,
) -> UdpBlockOutcome {
    if block.is_error() {
        drop(udp.file.take());
        let _ = fs::remove_file(&udp.tmp_path);
        if let Some(client) = mp {
            client.set_download_expected_block(None);
        }
        let server_msg = block
            .error_message
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("Server refused file download");
        return UdpBlockOutcome::Failed(format!(
            "Server rejected UDP download for {}: {server_msg}",
            udp.pak.remote_rel_path
        ));
    }

    if block.block != (udp.expected_block & 0xFFFF) {
        return UdpBlockOutcome::Continue;
    }

    if udp.expected_block == 0
        && let Some(total) = block.total_size
        && total >= 0
    {
        udp.total_bytes = u64::try_from(total).ok();
    }

    if udp.file.is_none() {
        match File::create(&udp.tmp_path) {
            Ok(file) => udp.file = Some(file),
            Err(err) => {
                if let Some(client) = mp {
                    client.set_download_expected_block(None);
                    client.send_reliable_command("stopdl");
                    client.flush_reliable_commands(now_ms);
                }
                return UdpBlockOutcome::Failed(format!(
                    "Could not create {}: {err}",
                    udp.tmp_path.display()
                ));
            }
        }
    }

    if !block.data.is_empty() {
        let next_bytes = udp
            .bytes_downloaded
            .saturating_add(u64::try_from(block.data.len()).unwrap_or(0));
        if next_bytes > MAX_DOWNLOAD_FILE_BYTES {
            drop(udp.file.take());
            let _ = fs::remove_file(&udp.tmp_path);
            if let Some(client) = mp {
                client.set_download_expected_block(None);
                client.send_reliable_command("stopdl");
                client.flush_reliable_commands(now_ms);
            }
            return UdpBlockOutcome::Failed(format!(
                "UDP download exceeded size limit for {}",
                udp.pak.remote_rel_path
            ));
        }
        if let Some(file) = udp.file.as_mut()
            && let Err(err) = file.write_all(&block.data)
        {
            drop(udp.file.take());
            let _ = fs::remove_file(&udp.tmp_path);
            if let Some(client) = mp {
                client.set_download_expected_block(None);
                client.send_reliable_command("stopdl");
                client.flush_reliable_commands(now_ms);
            }
            return UdpBlockOutcome::Failed(format!(
                "Write error on {}: {err}",
                udp.tmp_path.display()
            ));
        }
        udp.bytes_downloaded = next_bytes;
    }

    let ack_block = udp.expected_block;
    udp.expected_block = udp.expected_block.wrapping_add(1);

    if let Some(client) = mp {
        client.send_reliable_command(&format!("nextdl {ack_block}"));
        if block.data.is_empty() {
            client.set_download_expected_block(None);
            client.flush_reliable_commands(now_ms);
            client.flush_reliable_commands(now_ms);
        } else {
            client.set_download_expected_block(Some(udp.expected_block));
            client.flush_reliable_commands(now_ms);
        }
    }

    if block.data.is_empty() {
        if let Some(mut file) = udp.file.take()
            && let Err(err) = file.flush()
        {
            let _ = fs::remove_file(&udp.tmp_path);
            return UdpBlockOutcome::Failed(format!(
                "Flush error on {}: {err}",
                udp.tmp_path.display()
            ));
        }

        match verify_and_finalize_pk3(
            &udp.tmp_path,
            &udp.final_path,
            udp.pak.expected_checksum,
            &udp.pak.remote_rel_path,
        ) {
            Ok(()) => UdpBlockOutcome::Completed(udp.final_path.clone()),
            Err(err) => UdpBlockOutcome::Failed(err),
        }
    } else {
        UdpBlockOutcome::Continue
    }
}

fn verify_and_finalize_pk3(
    tmp_path: &Path,
    final_path: &Path,
    expected_checksum: Option<i32>,
    remote_label: &str,
) -> Result<(), String> {
    let actual_checksum = PakSet::zip_file_checksum(tmp_path).map_err(|err| {
        let _ = fs::remove_file(tmp_path);
        format!("Downloaded {remote_label} is not a valid .pk3 archive: {err}")
    })?;

    if let Some(expected) = expected_checksum
        && actual_checksum != expected
    {
        let _ = fs::remove_file(tmp_path);
        return Err(format!(
            "Checksum mismatch for {remote_label}: expected {expected}, got {actual_checksum}"
        ));
    }

    fs::rename(tmp_path, final_path).map_err(|err| {
        let _ = fs::remove_file(tmp_path);
        format!(
            "Failed to finalize {} -> {}: {err}",
            tmp_path.display(),
            final_path.display()
        )
    })
}

fn run_http_download_worker(
    initial_url: &str,
    tmp_path: &Path,
    final_path: &Path,
    expected_checksum: Option<i32>,
    remote_label: &str,
    cancel: &AtomicBool,
    tx: &Sender<HttpWorkerEvent>,
) -> Result<PathBuf, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Download cancelled".to_owned());
    }

    let outcome = if starts_with_ignore_case(initial_url, "https://") {
        download_via_curl(initial_url, tmp_path, cancel, tx)
    } else {
        download_http_native(initial_url, tmp_path, cancel, tx)
    };

    if let Err(err) = outcome {
        let _ = fs::remove_file(tmp_path);
        return Err(err);
    }

    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(tmp_path);
        return Err("Download cancelled".to_owned());
    }

    verify_and_finalize_pk3(tmp_path, final_path, expected_checksum, remote_label)?;
    Ok(final_path.to_path_buf())
}

#[derive(Debug)]
struct ParsedHttpUrl {
    scheme_is_https: bool,
    host: String,
    port: u16,
    host_header: String,
    origin: String,
    request_target: String,
}

fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, String> {
    let (scheme_is_https, rest) = if starts_with_ignore_case(url, "http://") {
        (false, &url[7..])
    } else if starts_with_ignore_case(url, "https://") {
        (true, &url[8..])
    } else {
        return Err(format!("unsupported URL scheme: {url}"));
    };

    let auth_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let tail = &rest[auth_end..];
    if authority.is_empty() || authority.contains('@') {
        return Err(format!("invalid URL authority in {url}"));
    }

    let default_port: u16 = if scheme_is_https { 443 } else { 80 };
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, rem)) = after_open.split_once(']') else {
            return Err(format!("unterminated IPv6 host in {url}"));
        };
        let port = if rem.is_empty() {
            default_port
        } else if let Some(port_str) = rem.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| format!("invalid port in {url}"))?
        } else {
            return Err(format!("invalid IPv6 authority in {url}"));
        };
        (ipv6.to_owned(), port)
    } else if let Some((h, p_str)) = authority.split_once(':') {
        let port = p_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| format!("invalid port in {url}"))?;
        (h.to_owned(), port)
    } else {
        (authority.to_owned(), default_port)
    };

    if host.is_empty() {
        return Err(format!("empty host in {url}"));
    }

    let request_target = if tail.is_empty() {
        "/".to_owned()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_owned()
    };

    let scheme = if scheme_is_https { "https" } else { "http" };
    let origin = format!("{scheme}://{authority}");

    Ok(ParsedHttpUrl {
        scheme_is_https,
        host,
        port,
        host_header: authority.to_owned(),
        origin,
        request_target,
    })
}

fn resolve_redirect_location(current: &ParsedHttpUrl, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("empty HTTP redirect Location header".to_owned());
    }
    if starts_with_ignore_case(loc, "http://") || starts_with_ignore_case(loc, "https://") {
        return Ok(loc.to_owned());
    }
    if loc.starts_with('/') {
        return Ok(format!("{}{loc}", current.origin));
    }
    let base_path = current.request_target.split('?').next().unwrap_or("/");
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    Ok(format!("{}{dir}{loc}", current.origin))
}

fn download_http_native(
    initial_url: &str,
    tmp_path: &Path,
    cancel: &AtomicBool,
    tx: &Sender<HttpWorkerEvent>,
) -> Result<(), String> {
    let mut current_url = initial_url.to_owned();

    for redirect_hop in 0..=MAX_REDIRECTS {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".to_owned());
        }

        let parsed = parse_http_url(&current_url)?;
        if parsed.scheme_is_https {
            return download_via_curl(&current_url, tmp_path, cancel, tx);
        }

        let addr = (parsed.host.as_str(), parsed.port)
            .to_socket_addrs()
            .map_err(|err| format!("DNS resolve {}: {err}", parsed.host))?
            .next()
            .ok_or_else(|| format!("no addresses resolved for {}", parsed.host))?;

        let mut stream = TcpStream::connect_timeout(&addr, HTTP_CONNECT_TIMEOUT)
            .map_err(|err| format!("connect {addr}: {err}"))?;
        let _ = stream.set_read_timeout(Some(HTTP_READ_POLL_TIMEOUT));
        let _ = stream.set_write_timeout(Some(HTTP_CONNECT_TIMEOUT));

        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: ioquake3-rs/1.36\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            parsed.request_target, parsed.host_header
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|err| format!("send HTTP GET: {err}"))?;

        let (header_bytes, leftover) = read_http_headers(&mut stream, cancel)?;
        let header_text = String::from_utf8_lossy(&header_bytes);
        let mut lines = header_text.split("\r\n");
        let status_line = lines
            .next()
            .ok_or_else(|| format!("empty HTTP status line from {current_url}"))?;
        let status_code = parse_http_status_code(status_line)?;

        let mut content_length: Option<u64> = None;
        let mut location: Option<String> = None;
        let mut is_chunked = false;

        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                let name = name.trim();
                let val = val.trim();
                if name.eq_ignore_ascii_case("content-length") {
                    if let Ok(len) = val.parse::<u64>() {
                        content_length = Some(len);
                    }
                } else if name.eq_ignore_ascii_case("location") {
                    location = Some(val.to_owned());
                } else if name.eq_ignore_ascii_case("transfer-encoding")
                    && val.to_ascii_lowercase().contains("chunked")
                {
                    is_chunked = true;
                }
            }
        }

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            if redirect_hop >= MAX_REDIRECTS {
                return Err(format!(
                    "HTTP redirect limit ({MAX_REDIRECTS}) exceeded for {current_url}"
                ));
            }
            let loc =
                location.ok_or_else(|| format!("HTTP {status_code} missing Location header"))?;
            current_url = resolve_redirect_location(&parsed, &loc)?;
            continue;
        }

        if status_code != 200 {
            return Err(format!("HTTP {status_code} for {current_url}"));
        }

        if let Some(total) = content_length
            && total > MAX_DOWNLOAD_FILE_BYTES
        {
            return Err(format!(
                "HTTP file size {total} bytes exceeds limit ({MAX_DOWNLOAD_FILE_BYTES})"
            ));
        }

        let _ = tx.send(HttpWorkerEvent::Progress {
            bytes_downloaded: 0,
            total_bytes: content_length,
        });

        let mut out_file = File::create(tmp_path)
            .map_err(|err| format!("create {}: {err}", tmp_path.display()))?;

        if is_chunked {
            stream_chunked_body(&mut stream, &leftover, &mut out_file, cancel, tx)?;
        } else {
            stream_plain_body(
                &mut stream,
                &leftover,
                content_length,
                &mut out_file,
                cancel,
                tx,
            )?;
        }

        out_file
            .flush()
            .map_err(|err| format!("flush {}: {err}", tmp_path.display()))?;
        return Ok(());
    }

    Err(format!(
        "HTTP redirect limit ({MAX_REDIRECTS}) exceeded for {initial_url}"
    ))
}

fn read_http_headers(
    stream: &mut TcpStream,
    cancel: &AtomicBool,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0_u8; 4096];
    let mut last_data = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".to_owned());
        }
        if let Some(pos) = find_crlf_crlf(&buf) {
            let leftover = buf[pos + 4..].to_vec();
            buf.truncate(pos);
            return Ok((buf, leftover));
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return Err("HTTP response headers too large".to_owned());
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err("unexpected EOF while reading HTTP headers".to_owned()),
            Ok(n) => {
                last_data = Instant::now();
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                if last_data.elapsed() >= HTTP_IDLE_TIMEOUT {
                    return Err("HTTP header read timed out".to_owned());
                }
            }
            Err(err) => return Err(format!("HTTP header read error: {err}")),
        }
    }
}

fn find_crlf_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_http_status_code(status_line: &str) -> Result<u16, String> {
    let mut parts = status_line.split_whitespace();
    let proto = parts.next().unwrap_or("");
    if !starts_with_ignore_case(proto, "http/") {
        return Err(format!("malformed HTTP status line: \"{status_line}\""));
    }
    let code_str = parts
        .next()
        .ok_or_else(|| format!("missing HTTP status code in \"{status_line}\""))?;
    code_str
        .parse::<u16>()
        .map_err(|err| format!("invalid HTTP status code \"{code_str}\": {err}"))
}

fn stream_plain_body(
    stream: &mut TcpStream,
    leftover: &[u8],
    content_length: Option<u64>,
    out_file: &mut File,
    cancel: &AtomicBool,
    tx: &Sender<HttpWorkerEvent>,
) -> Result<(), String> {
    let mut downloaded: u64 = 0;
    let mut last_reported: u64 = 0;

    if !leftover.is_empty() {
        let take_len = match content_length {
            Some(total) => usize::try_from(total)
                .unwrap_or(leftover.len())
                .min(leftover.len()),
            None => leftover.len(),
        };
        out_file
            .write_all(&leftover[..take_len])
            .map_err(|err| format!("write download chunk: {err}"))?;
        downloaded = u64::try_from(take_len).unwrap_or(0);
        if downloaded > MAX_DOWNLOAD_FILE_BYTES {
            return Err("downloaded file exceeded maximum size limit".to_owned());
        }
        let _ = tx.send(HttpWorkerEvent::Progress {
            bytes_downloaded: downloaded,
            total_bytes: content_length,
        });
        last_reported = downloaded;
        if content_length.is_some_and(|total| downloaded >= total) {
            return Ok(());
        }
    }

    let mut buf = [0_u8; 16 * 1024];
    let mut last_data = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".to_owned());
        }
        if let Some(total) = content_length
            && downloaded >= total
        {
            return Ok(());
        }
        match stream.read(&mut buf) {
            Ok(0) => {
                if let Some(total) = content_length
                    && downloaded < total
                {
                    return Err(format!(
                        "truncated HTTP body: received {downloaded} of {total} bytes"
                    ));
                }
                let _ = tx.send(HttpWorkerEvent::Progress {
                    bytes_downloaded: downloaded,
                    total_bytes: content_length,
                });
                return Ok(());
            }
            Ok(n) => {
                last_data = Instant::now();
                let to_write = match content_length {
                    Some(total) => {
                        let remaining = total.saturating_sub(downloaded);
                        usize::try_from(remaining).unwrap_or(n).min(n)
                    }
                    None => n,
                };
                out_file
                    .write_all(&buf[..to_write])
                    .map_err(|err| format!("write download chunk: {err}"))?;
                downloaded = downloaded.saturating_add(u64::try_from(to_write).unwrap_or(0));
                if downloaded > MAX_DOWNLOAD_FILE_BYTES {
                    return Err("downloaded file exceeded maximum size limit".to_owned());
                }
                if downloaded.saturating_sub(last_reported) >= HTTP_PROGRESS_REPORT_STEP
                    || content_length.is_some_and(|total| downloaded >= total)
                {
                    let _ = tx.send(HttpWorkerEvent::Progress {
                        bytes_downloaded: downloaded,
                        total_bytes: content_length,
                    });
                    last_reported = downloaded;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                if last_data.elapsed() >= HTTP_IDLE_TIMEOUT {
                    return Err("HTTP download timed out waiting for data".to_owned());
                }
            }
            Err(err) => return Err(format!("HTTP read error: {err}")),
        }
    }
}

fn stream_chunked_body(
    stream: &mut TcpStream,
    leftover: &[u8],
    out_file: &mut File,
    cancel: &AtomicBool,
    tx: &Sender<HttpWorkerEvent>,
) -> Result<(), String> {
    let mut pending = leftover.to_vec();
    let mut downloaded: u64 = 0;
    let mut last_reported: u64 = 0;
    let mut tmp = [0_u8; 16 * 1024];

    let mut fill_until =
        |buf: &mut Vec<u8>, min_len: usize, stream: &mut TcpStream| -> Result<(), String> {
            let mut last_data = Instant::now();
            while buf.len() < min_len {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Download cancelled".to_owned());
                }
                match stream.read(&mut tmp) {
                    Ok(0) => return Err("unexpected EOF inside HTTP chunked body".to_owned()),
                    Ok(n) => {
                        last_data = Instant::now();
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    Err(err)
                        if matches!(
                            err.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::TimedOut
                                | io::ErrorKind::Interrupted
                        ) =>
                    {
                        if last_data.elapsed() >= HTTP_IDLE_TIMEOUT {
                            return Err("HTTP chunked download timed out".to_owned());
                        }
                    }
                    Err(err) => return Err(format!("HTTP chunked read error: {err}")),
                }
            }
            Ok(())
        };

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".to_owned());
        }

        // Read chunk size line up to `\r\n`.
        let crlf_pos = loop {
            if let Some(pos) = pending.windows(2).position(|w| w == b"\r\n") {
                break pos;
            }
            if pending.len() > 4096 {
                return Err("malformed HTTP chunk header".to_owned());
            }
            let target = pending.len().saturating_add(1);
            fill_until(&mut pending, target, stream)?;
        };

        let size_line = String::from_utf8_lossy(&pending[..crlf_pos]).into_owned();
        pending.drain(..crlf_pos + 2);
        let hex_token = size_line.split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(hex_token, 16)
            .map_err(|err| format!("invalid HTTP chunk size \"{hex_token}\": {err}"))?;

        if chunk_size == 0 {
            let _ = tx.send(HttpWorkerEvent::Progress {
                bytes_downloaded: downloaded,
                total_bytes: Some(downloaded),
            });
            return Ok(());
        }

        let mut remaining = chunk_size;
        while remaining > 0 {
            if pending.is_empty() {
                fill_until(&mut pending, 1, stream)?;
            }
            let take = remaining.min(pending.len());
            out_file
                .write_all(&pending[..take])
                .map_err(|err| format!("write chunked body: {err}"))?;
            pending.drain(..take);
            remaining -= take;
            downloaded = downloaded.saturating_add(u64::try_from(take).unwrap_or(0));
            if downloaded > MAX_DOWNLOAD_FILE_BYTES {
                return Err("chunked download exceeded maximum size limit".to_owned());
            }
            if downloaded.saturating_sub(last_reported) >= HTTP_PROGRESS_REPORT_STEP {
                let _ = tx.send(HttpWorkerEvent::Progress {
                    bytes_downloaded: downloaded,
                    total_bytes: None,
                });
                last_reported = downloaded;
            }
        }

        // Consume trailing `\r\n` after chunk payload.
        fill_until(&mut pending, 2, stream)?;
        if &pending[..2] != b"\r\n" {
            return Err("missing CRLF terminator after HTTP chunk".to_owned());
        }
        pending.drain(..2);
    }
}

fn header_sidecar_path(tmp_path: &Path) -> PathBuf {
    let mut name = tmp_path.file_name().map_or_else(
        || "download.tmp".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    name.push_str(".hdr");
    tmp_path.with_file_name(name)
}

fn parse_last_content_length_from_headers(hdr_path: &Path) -> Option<u64> {
    let text = fs::read_to_string(hdr_path).ok()?;
    let mut found = None;
    for line in text.lines() {
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
            && let Ok(len) = val.trim().parse::<u64>()
        {
            found = Some(len);
        }
    }
    found
}

fn download_via_curl(
    url: &str,
    tmp_path: &Path,
    cancel: &AtomicBool,
    tx: &Sender<HttpWorkerEvent>,
) -> Result<(), String> {
    let hdr_path = header_sidecar_path(tmp_path);
    let _ = fs::remove_file(&hdr_path);

    let mut cmd = Command::new("curl");
    cmd.arg("-fSL")
        .arg("--max-redirs")
        .arg(MAX_REDIRECTS.to_string())
        .arg("--connect-timeout")
        .arg("10")
        .arg("--max-time")
        .arg("180")
        .arg("-D")
        .arg(&hdr_path)
        .arg("-o")
        .arg(tmp_path)
        .arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        /// Win32 `CREATE_NO_WINDOW`: prevents `curl.exe` from flashing a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to launch curl for HTTPS download: {err}"))?;

    let mut last_size = u64::MAX;
    let mut last_total: Option<u64> = None;

    let exit_status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&hdr_path);
            let _ = fs::remove_file(tmp_path);
            return Err("Download cancelled".to_owned());
        }

        let current_size = fs::metadata(tmp_path).map_or(0, |m| m.len());
        let total_bytes = parse_last_content_length_from_headers(&hdr_path);
        if current_size != last_size || total_bytes != last_total {
            last_size = current_size;
            last_total = total_bytes;
            let _ = tx.send(HttpWorkerEvent::Progress {
                bytes_downloaded: current_size,
                total_bytes,
            });
        }

        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&hdr_path);
                return Err(format!("curl process wait error: {err}"));
            }
        }
    };

    let _ = fs::remove_file(&hdr_path);

    if !exit_status.success() {
        let mut stderr_text = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut stderr_text);
        }
        let first_line = stderr_text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("curl exited with non-zero status");
        return Err(format!("HTTPS download failed for {url}: {first_line}"));
    }

    let final_size = fs::metadata(tmp_path).map_or(0, |m| m.len());
    let _ = tx.send(HttpWorkerEvent::Progress {
        bytes_downloaded: final_size,
        total_bytes: Some(final_size),
    });
    Ok(())
}

fn starts_with_ignore_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Format a byte count into a compact human-readable label (`B`, `KB`, `MB`).
#[must_use]
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        let whole = bytes / MIB;
        let hundredths = ((bytes % MIB) * 100) / MIB;
        format!("{whole}.{hundredths:02} MB")
    } else if bytes >= KIB {
        let whole = bytes / KIB;
        let tenths = ((bytes % KIB) * 10) / KIB;
        format!("{whole}.{tenths} KB")
    } else {
        format!("{bytes} B")
    }
}

/// Format progress detail string and optional completion fraction in `0.0..=1.0`.
#[must_use]
pub(crate) fn format_progress_detail(
    bytes_downloaded: u64,
    total_bytes: Option<u64>,
) -> (String, Option<f32>) {
    match total_bytes {
        Some(total) if total > 0 => {
            let clamped = bytes_downloaded.min(total);
            let permille_u64 = clamped.saturating_mul(1000) / total;
            let pct = permille_u64 / 10;
            let permille_u16 = u16::try_from(permille_u64.min(1000)).unwrap_or(1000);
            let frac = f32::from(permille_u16) / 1000.0;
            let detail = format!(
                "{pct}%  ({} / {})",
                format_bytes(clamped),
                format_bytes(total)
            );
            (detail, Some(frac))
        }
        _ => (
            format!("{} downloaded", format_bytes(bytes_downloaded)),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use ioq3_cgame::cl_parse::{ClientMessageParser, SVC_CONFIGSTRING, SVC_EOF, SVC_GAMESTATE};
    use ioq3_qcommon::huffman::huff_decompress;
    use ioq3_qcommon::msg::{Msg, UserCmd};
    use ioq3_qcommon::net::{MAX_MSGLEN, NetChan, NetSrc};
    use ioq3_qcommon::net_ip::socket_addr_to_net_adr;
    use ioq3_qcommon::paks_download::ServerDownloadSession;
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::shader::ShaderRegistry;
    use ioq3_renderer::{AssetSource, Q3Renderer};

    use super::*;
    use crate::mp_world::{MpWorldClient, MpWorldConfig};
    use crate::net_client::{
        BindScope, CLC_CLIENTCOMMAND, CLC_EOF, ClientUserInfo, OOB_HEADER, UdpClientSession,
    };

    #[derive(Debug)]
    struct EmptyAssets;
    impl AssetSource for EmptyAssets {
        fn read_file(&self, _path: &str) -> Option<Vec<u8>> {
            None
        }
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "ioq3_dl_test_{label}_{}_{}_{nanos}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test temp dir");
        dir
    }

    fn push_u16(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xffff_ffff;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    /// Build a valid stored-entry `.pk3` ZIP archive with genuine CRC-32 values so
    /// `PakSet::zip_file_checksum` computes distinct checksums per archive payload.
    fn make_pk3_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let name_bytes = name.as_bytes();
            let crc = crc32_ieee(data);
            let data_len = u32::try_from(data.len()).unwrap_or(0);
            let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);
            let local_offset = u32::try_from(out.len()).unwrap_or(0);
            push_u32(&mut out, 0x0403_4b50);
            push_u16(&mut out, 20);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u32(&mut out, crc);
            push_u32(&mut out, data_len);
            push_u32(&mut out, data_len);
            push_u16(&mut out, name_len);
            push_u16(&mut out, 0);
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            push_u32(&mut central, 0x0201_4b50);
            push_u16(&mut central, 20);
            push_u16(&mut central, 20);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u32(&mut central, crc);
            push_u32(&mut central, data_len);
            push_u32(&mut central, data_len);
            push_u16(&mut central, name_len);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u32(&mut central, 0);
            push_u32(&mut central, local_offset);
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = u32::try_from(out.len()).unwrap_or(0);
        let cd_size = u32::try_from(central.len()).unwrap_or(0);
        let count = u16::try_from(entries.len()).unwrap_or(0);
        out.extend_from_slice(&central);
        push_u32(&mut out, 0x0605_4b50);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, count);
        push_u16(&mut out, count);
        push_u32(&mut out, cd_size);
        push_u32(&mut out, cd_offset);
        push_u16(&mut out, 0);
        out
    }

    #[test]
    fn cs_systeminfo_missing_pak_diff_skips_id_paks_and_rejects_traversal() {
        let dir = unique_temp_dir("diff");
        let pak0_path = dir.join("pak0.pk3");
        let existing_custom_path = dir.join("already_have.pk3");
        fs::write(&pak0_path, make_pk3_bytes(&[("maps/q3dm1.bsp", b"IBSP0")])).expect("write pak0");
        fs::write(
            &existing_custom_path,
            make_pk3_bytes(&[("maps/have_map.bsp", b"IBSP_HAVE")]),
        )
        .expect("write existing custom");

        let paks = PakSet::open(&dir).expect("open temp pakset");
        let have_chk = PakSet::zip_file_checksum(&existing_custom_path).expect("have checksum");
        let missing_chk: i32 = 0x1357_2468;

        let meta = ServerDownloadMeta {
            fs_game: String::new(),
            sv_referenced_pak_names:
                "baseq3/pak0 baseq3/pak8 missionpack/pak0 baseq3/already_have baseq3/q3wcp9 ../evil baseq3/..\\bad /abs/path baseq3/c:drive"
                    .to_owned(),
            sv_referenced_paks: format!(
                "111 222 333 {have_chk} {missing_chk} 999 888 777 666"
            ),
            ..ServerDownloadMeta::default()
        };

        let missing = detect_missing_paks(&meta, "q3wcp9", &paks);
        assert_eq!(
            missing.len(),
            1,
            "only the valid missing custom pak must be queued"
        );
        assert_eq!(missing[0].game_dir, "baseq3", "game_dir");
        assert_eq!(missing[0].pak_stem, "q3wcp9", "pak_stem");
        assert_eq!(
            missing[0].remote_rel_path, "baseq3/q3wcp9.pk3",
            "remote path"
        );
        assert_eq!(
            missing[0].expected_checksum,
            Some(missing_chk),
            "expected checksum"
        );

        // Fallback to sv_pakNames when map is missing and sv_referencedPakNames is empty.
        let fallback_meta = ServerDownloadMeta {
            fs_game: String::new(),
            sv_pak_names: "baseq3/pak0 baseq3/other_mod baseq3/map_cpm1a".to_owned(),
            sv_paks: "111 444 555".to_owned(),
            ..ServerDownloadMeta::default()
        };
        let fallback_missing = detect_missing_paks(&fallback_meta, "cpm1a", &paks);
        assert_eq!(
            fallback_missing.len(),
            2,
            "both non-id paks queued on fallback"
        );
        assert_eq!(
            fallback_missing[0].pak_stem, "map_cpm1a",
            "pak containing missing map name must be prioritized first"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_pk3_rel_path_enforces_security_rules() {
        assert!(
            validate_pk3_rel_path("baseq3/q3wcp9.pk3").is_ok(),
            "valid custom pk3 must pass"
        );
        assert!(
            validate_pk3_rel_path("cpma/cpm1a_v1.2.pk3").is_ok(),
            "versioned pk3 with dots in stem must pass"
        );
        for bad in [
            "../escape.pk3",
            "baseq3/../escape.pk3",
            "/etc/passwd.pk3",
            "baseq3\\windows.pk3",
            "C:drive.pk3",
            "baseq3/map.exe",
            "baseq3/pak0.pk3",
            "baseq3/pak8.pk3",
            "missionpack/pak3.pk3",
            "baseq3/no_extension",
        ] {
            assert!(
                validate_pk3_rel_path(bad).is_err(),
                "unsafe or protected path {bad:?} must be rejected"
            );
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end localhost HTTP 302 redirect + PakSet hot-load integration test"
    )]
    fn localhost_http_download_with_302_redirect_hot_loads_custom_bsp() {
        let base_dir = unique_temp_dir("http_base");
        let dl_dir = unique_temp_dir("http_dl");
        fs::write(
            base_dir.join("pak0.pk3"),
            make_pk3_bytes(&[("maps/q3dm1.bsp", b"BASE_MAP")]),
        )
        .expect("write base pak0");

        let custom_bsp = b"IBSP_CUSTOM_HTTP_MAP_PAYLOAD_1234567890";
        let custom_pk3 = make_pk3_bytes(&[("maps/testmap.bsp", custom_bsp)]);
        let expected_chk = {
            let probe = dl_dir.join("_probe_chk.pk3");
            fs::write(&probe, &custom_pk3).expect("write probe pk3");
            let chk = PakSet::zip_file_checksum(&probe).expect("probe checksum");
            let _ = fs::remove_file(&probe);
            chk
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind localhost HTTP listener");
        let port = listener.local_addr().expect("listener addr").port();
        let pk3_for_server = custom_pk3.clone();

        let server_thread = thread::spawn(move || {
            // Connection 1: initial request -> 302 redirect to /cdn/baseq3/testmap.pk3
            let (mut s1, _) = listener.accept().expect("accept req 1");
            let mut reader1 = BufReader::new(&s1);
            let mut req_line1 = String::new();
            reader1.read_line(&mut req_line1).expect("read req line 1");
            assert!(
                req_line1.starts_with("GET /baseq3/testmap.pk3 HTTP/1.1"),
                "unexpected initial HTTP request line: {req_line1:?}"
            );
            let redirect_resp = "HTTP/1.1 302 Found\r\nLocation: /cdn/baseq3/testmap.pk3\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            s1.write_all(redirect_resp.as_bytes())
                .expect("write 302 redirect");
            drop(s1);

            // Connection 2: redirected target -> 200 OK with Content-Length + .pk3 bytes
            let (mut s2, _) = listener.accept().expect("accept req 2");
            let mut reader2 = BufReader::new(&s2);
            let mut req_line2 = String::new();
            reader2.read_line(&mut req_line2).expect("read req line 2");
            assert!(
                req_line2.starts_with("GET /cdn/baseq3/testmap.pk3 HTTP/1.1"),
                "unexpected redirected HTTP request line: {req_line2:?}"
            );
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                pk3_for_server.len()
            );
            s2.write_all(header.as_bytes()).expect("write 200 headers");
            s2.write_all(&pk3_for_server).expect("write pk3 payload");
        });

        let tmp_path = dl_dir.join("baseq3").join("testmap.pk3.tmp");
        let final_path = dl_dir.join("baseq3").join("testmap.pk3");
        fs::create_dir_all(dl_dir.join("baseq3")).expect("create dl baseq3 dir");

        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let url = format!("http://127.0.0.1:{port}/baseq3/testmap.pk3");

        let downloaded_path = run_http_download_worker(
            &url,
            &tmp_path,
            &final_path,
            Some(expected_chk),
            "baseq3/testmap.pk3",
            &cancel,
            &tx,
        )
        .expect("HTTP download with 302 redirect must succeed");
        server_thread.join().expect("join mock HTTP server");

        assert_eq!(downloaded_path, final_path, "finalized path");
        assert!(final_path.is_file(), "final pk3 must exist on disk");
        assert!(!tmp_path.exists(), "temp file must be renamed away");

        let mut saw_progress = false;
        while let Ok(ev) = rx.try_recv() {
            if let HttpWorkerEvent::Progress {
                bytes_downloaded,
                total_bytes,
            } = ev
                && total_bytes == Some(u64::try_from(custom_pk3.len()).unwrap_or(0))
                && bytes_downloaded == u64::try_from(custom_pk3.len()).unwrap_or(0)
            {
                saw_progress = true;
            }
        }
        assert!(
            saw_progress,
            "HTTP worker must report exact Content-Length progress"
        );

        // Hot-load into PakSet and read maps/testmap.bsp!
        let mut paks = PakSet::open(&base_dir).expect("open base pakset");
        assert!(
            !paks.contains_file("maps/testmap.bsp"),
            "custom map must not exist before hot-load"
        );
        let loaded_chk = paks
            .add_pk3_file(&downloaded_path)
            .expect("hot-add downloaded pk3");
        assert_eq!(loaded_chk, expected_chk, "loaded pak checksum matches");
        let loaded_bsp = paks
            .load_bsp("testmap")
            .expect("load maps/testmap.bsp from downloaded pk3");
        assert_eq!(
            loaded_bsp, custom_bsp,
            "BSP bytes match downloaded custom map"
        );

        // Startup reopen with extra_dirs finds the downloaded pk3 automatically.
        let reopened = PakSet::open_with_extra_dirs(&base_dir, &[dl_dir.as_path()])
            .expect("open_with_extra_dirs");
        assert_eq!(
            reopened.load_bsp("testmap").expect("reopened testmap"),
            custom_bsp,
            "previously downloaded map must load automatically at startup"
        );

        let _ = fs::remove_dir_all(&base_dir);
        let _ = fs::remove_dir_all(&dl_dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end localhost UDP handshake + 3-block SVC_DOWNLOAD + nextdl + donedl integration test"
    )]
    fn svc_download_wire_parsing_and_localhost_udp_transfer_loads_bsp() {
        // 1. Direct ClientMessageParser SVC_DOWNLOAD parsing check (block 0 + block 1 + EOF + error).
        let mut parser = ClientMessageParser::new();
        parser.set_download_expected_block(Some(0));
        let mut msg0 = Msg::new(MAX_MSGLEN);
        msg0.bitstream();
        msg0.write_long(0);
        DownloadBlock::data_block(0, Some(6), b"abc".to_vec())
            .write_svc_message(&mut msg0)
            .expect("write block 0");
        msg0.write_byte(SVC_EOF);
        let bytes0 = msg0.data()[..usize::try_from(msg0.cursize()).unwrap_or(0)].to_vec();
        let out0 = parser
            .parse_server_message(&bytes0, 1)
            .expect("parse block 0");
        assert_eq!(out0.download_blocks.len(), 1, "one block in msg 0");
        assert_eq!(
            out0.download_blocks[0].total_size,
            Some(6),
            "block 0 total_size"
        );
        assert_eq!(out0.download_blocks[0].data, b"abc", "block 0 data");

        parser.set_download_expected_block(Some(0));
        let mut err_msg = Msg::new(MAX_MSGLEN);
        err_msg.bitstream();
        err_msg.write_long(0);
        DownloadBlock::error("Download disabled")
            .write_svc_message(&mut err_msg)
            .expect("write error block");
        err_msg.write_byte(SVC_EOF);
        let err_bytes = err_msg.data()[..usize::try_from(err_msg.cursize()).unwrap_or(0)].to_vec();
        let out_err = parser
            .parse_server_message(&err_bytes, 2)
            .expect("parse error block");
        assert!(out_err.download_blocks[0].is_error(), "error block flagged");
        assert_eq!(
            out_err.download_blocks[0].error_message.as_deref(),
            Some("Download disabled"),
            "server error message preserved"
        );

        // 2. Full localhost UDP 3-block + EOF download integration test!
        let base_dir = unique_temp_dir("udp_base");
        let dl_dir = unique_temp_dir("udp_dl");
        fs::write(
            base_dir.join("pak0.pk3"),
            make_pk3_bytes(&[("maps/q3dm1.bsp", b"BASE")]),
        )
        .expect("write base pak0");

        // Build a custom .pk3 large enough to span 3 chunks of 256 bytes (+ EOF block 3).
        let custom_bsp = vec![0x42_u8; 640];
        let custom_pk3 = make_pk3_bytes(&[("maps/udpcustom.bsp", &custom_bsp)]);
        let expected_chk = {
            let probe = dl_dir.join("_udp_probe.pk3");
            fs::write(&probe, &custom_pk3).expect("write probe");
            let chk = PakSet::zip_file_checksum(&probe).expect("probe chk");
            let _ = fs::remove_file(&probe);
            chk
        };

        let server_sock = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .expect("bind mock UDP server");
        server_sock
            .set_nonblocking(true)
            .expect("set server nonblocking");
        let server_addr = server_sock.local_addr().expect("server addr");

        let mut renderer = Q3Renderer::with_assets(
            MockGl::new(),
            ShaderRegistry::new(),
            Box::new(EmptyAssets),
            640,
            480,
        );
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            100,
        )
        .expect("connect udp session");
        let mut mp = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        let mut paks = PakSet::open(&base_dir).expect("open base pakset");
        let mut downloader = PakDownloadManager::new(dl_dir.clone());

        let mut server_chan: Option<NetChan> = None;
        let mut client_addr: Option<SocketAddr> = None;
        let mut server_dl: Option<ServerDownloadSession> = None;
        let mut received_reliable: Vec<String> = Vec::new();
        let mut last_client_rel_seq = 0_i32;
        let mut gamestate_sent = false;
        let mut completed_path: Option<PathBuf> = None;

        let build_gamestate = |reliable_ack: i32| -> Vec<u8> {
            let mut m = Msg::new(MAX_MSGLEN);
            m.bitstream();
            m.write_long(reliable_ack);
            m.write_byte(SVC_GAMESTATE);
            m.write_long(0);
            m.write_byte(SVC_CONFIGSTRING);
            m.write_short(0);
            m.write_big_string("\\mapname\\udpcustom\\sv_allowDownload\\1");
            m.write_byte(SVC_CONFIGSTRING);
            m.write_short(1);
            m.write_big_string(&format!(
                "\\sv_serverid\\7\\sv_pure\\0\\sv_referencedPakNames\\baseq3/udpcustom\\sv_referencedPaks\\{expected_chk}"
            ));
            m.write_byte(SVC_EOF);
            m.write_long(0);
            m.write_long(12345);
            m.write_byte(SVC_EOF);
            m.data()[..usize::try_from(m.cursize()).unwrap_or(0)].to_vec()
        };

        let send_netchan =
            |chan: &mut NetChan, sock: &UdpSocket, addr: SocketAddr, body: &[u8], now: i32| {
                let mut sink = |_src: NetSrc, datagram: &[u8], _adr| {
                    let _ = sock.send_to(datagram, addr);
                };
                chan.transmit(body.len(), body, now, &mut sink)
                    .expect("transmit netchan");
            };

        let mut now_ms = 100_i32;
        for _step in 0..120 {
            now_ms += 20;

            // Pump mock server socket
            let mut pkt = [0_u8; MAX_MSGLEN];
            while let Ok((n, from)) = server_sock.recv_from(&mut pkt) {
                client_addr = Some(from);
                if n >= 4 && pkt[..4] == OOB_HEADER {
                    let text = String::from_utf8_lossy(&pkt[4..n]);
                    if text.starts_with("getchallenge") {
                        let client_ch = text.split_whitespace().nth(1).unwrap_or("0");
                        let mut reply = OOB_HEADER.to_vec();
                        reply.extend_from_slice(
                            format!("challengeResponse 4242 {client_ch} 71").as_bytes(),
                        );
                        let _ = server_sock.send_to(&reply, from);
                    } else if text.starts_with("connect ") {
                        let mut decomp = vec![0_u8; MAX_MSGLEN];
                        decomp[..n].copy_from_slice(&pkt[..n]);
                        let len = huff_decompress(&mut decomp, MAX_MSGLEN, 12, n);
                        let full = String::from_utf8_lossy(&decomp[..len]);
                        let qport: i32 = full
                            .split("\\qport\\")
                            .nth(1)
                            .and_then(|s| s.split('\\').next())
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        let mut chan = NetChan::new();
                        chan.setup(
                            NetSrc::Server,
                            socket_addr_to_net_adr(from),
                            qport,
                            4242,
                            false,
                        );
                        server_chan = Some(chan);
                        let mut reply = OOB_HEADER.to_vec();
                        reply.extend_from_slice(b"connectResponse 4242");
                        let _ = server_sock.send_to(&reply, from);
                    }
                } else if let Some(chan) = server_chan.as_mut() {
                    let mut in_msg = Msg::from_packet(&pkt[..n], MAX_MSGLEN);
                    if chan.process(&mut in_msg) {
                        in_msg.bitstream();
                        let _server_id = in_msg.read_long();
                        let _msg_ack = in_msg.read_long();
                        let _rel_ack = in_msg.read_long();
                        loop {
                            let cmd = in_msg.read_byte();
                            if in_msg.readcount() > in_msg.cursize() || cmd == CLC_EOF {
                                break;
                            }
                            if cmd == CLC_CLIENTCOMMAND {
                                let seq = in_msg.read_long();
                                let text = in_msg.read_string();
                                if seq > last_client_rel_seq {
                                    last_client_rel_seq = seq;
                                    received_reliable.push(text.clone());
                                    if text == "download baseq3/udpcustom.pk3" {
                                        let dl = ServerDownloadSession::with_config(
                                            "baseq3/udpcustom.pk3",
                                            custom_pk3.clone(),
                                            256,
                                            8,
                                        )
                                        .expect("create server download session");
                                        server_dl = Some(dl);
                                    } else if let Some(rest) = text.strip_prefix("nextdl ")
                                        && let Ok(blk) = rest.trim().parse::<i32>()
                                        && let Some(dl) = server_dl.as_mut()
                                    {
                                        let _ = dl.acknowledge_block(blk);
                                    }
                                }
                            } else {
                                break;
                            }
                        }

                        if !gamestate_sent && let Some(addr) = client_addr {
                            let gs_body = build_gamestate(last_client_rel_seq);
                            send_netchan(chan, &server_sock, addr, &gs_body, now_ms);
                            gamestate_sent = true;
                        }
                    }
                }
            }

            // Transmit next UDP download block from server if active
            if let (Some(chan), Some(addr), Some(dl)) =
                (server_chan.as_mut(), client_addr, server_dl.as_mut())
                && let Some(block) = dl.next_block_to_send()
            {
                let mut m = Msg::new(MAX_MSGLEN);
                m.bitstream();
                m.write_long(last_client_rel_seq);
                block.write_svc_message(&mut m).expect("write svc_download");
                m.write_byte(SVC_EOF);
                let body = m.data()[..usize::try_from(m.cursize()).unwrap_or(0)].to_vec();
                send_netchan(chan, &server_sock, addr, &body, now_ms);
            }

            // Pump client
            let empty_cmds: &[UserCmd] = &[];
            let poll = mp.poll_network(now_ms, empty_cmds);
            if let Some(gs) = poll.gamestate_ready {
                let start = downloader.evaluate_and_start(&gs, &paks, 1, &mut mp, now_ms);
                assert!(
                    matches!(start, DownloadStartResult::Started { .. }),
                    "expected UDP download to start, got {start:?}"
                );
            }
            for ev in downloader.poll(&poll.download_blocks, Some(&mut mp), now_ms) {
                if let DownloadStepEvent::AllCompleted {
                    downloaded_paths, ..
                } = ev
                {
                    completed_path = downloaded_paths.into_iter().next();
                }
            }

            if completed_path.is_some() && received_reliable.iter().any(|c| c == "donedl") {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        let dl_path = completed_path.expect("UDP download must complete");
        assert!(
            received_reliable.contains(&"download baseq3/udpcustom.pk3".to_owned()),
            "client must send download command: {received_reliable:?}"
        );
        assert!(
            received_reliable.contains(&"nextdl 0".to_owned())
                && received_reliable.contains(&"nextdl 1".to_owned())
                && received_reliable.contains(&"nextdl 2".to_owned()),
            "client must acknowledge blocks 0..=2 with nextdl: {received_reliable:?}"
        );
        assert!(
            received_reliable.contains(&"donedl".to_owned()),
            "client must send donedl on completion: {received_reliable:?}"
        );

        let loaded_chk = paks.add_pk3_file(&dl_path).expect("hot-load UDP pk3");
        assert_eq!(loaded_chk, expected_chk, "UDP downloaded pak checksum");
        let bsp = paks
            .load_bsp("udpcustom")
            .expect("load maps/udpcustom.bsp from UDP downloaded pk3");
        assert_eq!(bsp, custom_bsp, "BSP payload matches after UDP download");

        let _ = fs::remove_dir_all(&base_dir);
        let _ = fs::remove_dir_all(&dl_dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end localhost HTTP chunked download and cl_allowDownload policy test"
    )]
    fn localhost_http_chunked_encoding_and_policy_blocks() {
        let base_dir = unique_temp_dir("chunked_base");
        let dl_dir = unique_temp_dir("chunked_dl");
        fs::write(
            base_dir.join("pak0.pk3"),
            make_pk3_bytes(&[("maps/q3dm1.bsp", b"BASE")]),
        )
        .expect("write base pak0");

        let custom_bsp = b"IBSP_CHUNKED_TEST_MAP";
        let custom_pk3 = make_pk3_bytes(&[("maps/chunkedmap.bsp", custom_bsp)]);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind chunked HTTP listener");
        let port = listener.local_addr().expect("listener addr").port();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept chunked req");
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("read req line");
            let header =
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            stream.write_all(header.as_bytes()).expect("write headers");
            let mid = custom_pk3.len() / 2;
            for part in [&custom_pk3[..mid], &custom_pk3[mid..]] {
                let chunk_hdr = format!("{:x}\r\n", part.len());
                stream.write_all(chunk_hdr.as_bytes()).expect("chunk len");
                stream.write_all(part).expect("chunk data");
                stream.write_all(b"\r\n").expect("chunk crlf");
            }
            stream.write_all(b"0\r\n\r\n").expect("final zero chunk");
        });

        fs::create_dir_all(dl_dir.join("baseq3")).expect("create dl dir");
        let tmp_path = dl_dir.join("baseq3").join("chunkedmap.pk3.tmp");
        let final_path = dl_dir.join("baseq3").join("chunkedmap.pk3");
        let (tx, _rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let url = format!("http://127.0.0.1:{port}/baseq3/chunkedmap.pk3");

        let done = run_http_download_worker(
            &url,
            &tmp_path,
            &final_path,
            None,
            "baseq3/chunkedmap.pk3",
            &cancel,
            &tx,
        )
        .expect("chunked HTTP download must succeed");
        server.join().expect("join chunked server");

        let mut paks = PakSet::open(&base_dir).expect("open base pakset");
        let _ = paks.add_pk3_file(&done).expect("mount chunked pk3");
        assert_eq!(
            paks.load_bsp("chunkedmap").expect("load chunkedmap"),
            custom_bsp,
            "chunked transfer must assemble exact BSP bytes"
        );

        // Policy block checks: cl_allowDownload=0 and sv_allowDownload=0 with no HTTP URL.
        let dummy_sock = UdpSocket::bind("127.0.0.1:0").expect("bind dummy sock");
        let mut renderer = Q3Renderer::with_assets(
            MockGl::new(),
            ShaderRegistry::new(),
            Box::new(EmptyAssets),
            640,
            480,
        );
        let session = UdpClientSession::connect_addr(
            dummy_sock.local_addr().expect("dummy addr"),
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            100,
        )
        .expect("dummy session");
        let mut mp = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        let mut mgr = PakDownloadManager::new(dl_dir.clone());
        let gs_disabled = MpGamestateReady {
            remote_addr: dummy_sock.local_addr().expect("dummy addr"),
            protocol: 71,
            map_name: "missing_map".to_owned(),
            music: String::new(),
            server_id: 1,
            checksum_feed: 0,
            sv_pure: false,
            sv_paks: String::new(),
            download_meta: ServerDownloadMeta {
                sv_referenced_pak_names: "baseq3/missing_map".to_owned(),
                sv_referenced_paks: "999999".to_owned(),
                sv_allow_download: 0,
                ..ServerDownloadMeta::default()
            },
        };

        assert!(
            matches!(
                mgr.evaluate_and_start(&gs_disabled, &paks, 0, &mut mp, 200),
                DownloadStartResult::Blocked { .. }
            ),
            "cl_allowDownload=0 must block download"
        );
        assert!(
            matches!(
                mgr.evaluate_and_start(&gs_disabled, &paks, 1, &mut mp, 200),
                DownloadStartResult::Blocked { .. }
            ),
            "sv_allowDownload=0 with no HTTP URL must block download"
        );

        let _ = fs::remove_dir_all(&base_dir);
        let _ = fs::remove_dir_all(&dl_dir);
    }
}
