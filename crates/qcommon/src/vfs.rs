//! Multi-directory virtual filesystem, pure-server `.pk3` checksum enforcement,
//! and file handle table ported from `code/qcommon/files.c`.
//!
//! Search-path precedence matches ioquake3's `FS_Startup` and `FS_AddGameDirectory`:
//! `homepath/<mod>` > `basepath/<mod>` > `homepath/baseq3` > `basepath/baseq3`,
//! with loose files overriding `.pk3` archives within the same game directory in
//! unpure mode, and later-named `.pk3` archives overriding earlier ones (so
//! `pak8.pk3` beats `pak0.pk3`).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::DeflateDecoder;

use crate::files;
use crate::md4;

/// Maximum number of concurrently open virtual filesystem file handles (`1..=MAX_FILE_HANDLES`).
pub const MAX_FILE_HANDLES: usize = 64;

/// Default base game directory (`BASEGAME`).
pub const BASEGAME: &str = "baseq3";

/// Default Team Arena expansion game directory (`BASETA`).
pub const BASETA: &str = "missionpack";

/// Number of official Team Arena pak archives (`NUM_TA_PAKS`).
pub const NUM_TA_PAKS: i32 = 4;

/// Reference bit set when any general game asset is read from a `.pk3` (`FS_GENERAL_REF`).
pub const FS_GENERAL_REF: u32 = 0x01;

/// Reference bit set when `ui.qvm` is read from a `.pk3` (`FS_UI_REF`).
pub const FS_UI_REF: u32 = 0x02;

/// Reference bit set when `cgame.qvm` is read from a `.pk3` (`FS_CGAME_REF`).
pub const FS_CGAME_REF: u32 = 0x04;

const PROTOCOL_VERSION: i32 = 71;
const LEGACY_PROTOCOL_VERSION: i32 = 68;
const DEMO_PROTOCOLS: [i32; 2] = [67, 66];

const ZIP_LOCAL_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_DIR_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const ZIP_EOCD_MIN_LEN: u64 = 22;
const ZIP_EOCD_MAX_SEARCH: u64 = 65_557;
const ZIP_METHOD_STORED: u16 = 0;
const ZIP_METHOD_DEFLATE: u16 = 8;

/// Handle into [`VirtualFs`]'s open file table (`1..=MAX_FILE_HANDLES`).
///
/// Handle `0` is never allocated and always denotes an invalid/unopened handle,
/// mirroring C `fileHandle_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileHandle(pub i32);

impl FileHandle {
    /// Return the underlying integer handle value.
    #[must_use]
    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Whether this handle lies within the valid handle range `1..=MAX_FILE_HANDLES`.
    #[must_use]
    pub fn is_in_range(self) -> bool {
        self.0 >= 1 && usize::try_from(self.0 - 1).is_ok_and(|idx| idx < MAX_FILE_HANDLES)
    }
}

/// File open mode mirroring `fsMode_t` in `code/qcommon/q_shared.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsMode {
    /// Open an existing file for reading (`FS_READ`).
    Read,
    /// Create or truncate a file for writing under the write root (`FS_WRITE`).
    Write,
    /// Open or create a file for appending under the write root (`FS_APPEND`).
    Append,
    /// Open or create a file for synchronous appending, flushing every write (`FS_APPEND_SYNC`).
    AppendSync,
}

/// Seek origin mirroring `fsOrigin_t` in `code/qcommon/q_shared.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsOrigin {
    /// Offset relative to the current cursor position (`FS_SEEK_CUR`).
    Cur,
    /// Offset relative to the end of the file (`FS_SEEK_END`).
    End,
    /// Offset relative to the beginning of the file (`FS_SEEK_SET`).
    Set,
}

/// Pure-server enforcement state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PureMode {
    /// Unpure: loose files and all loaded `.pk3` archives are accessible.
    #[default]
    Unpure,
    /// Pure: only server-whitelisted `.pk3` archives are accessible for game assets;
    /// non-exempt loose files and unlisted `.pk3` archives are rejected.
    Pure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteOpenKind {
    Truncate,
    Append,
    AppendSync,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlushPolicy {
    Buffered,
    Sync,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListFilter<'a> {
    Files(&'a [u8]),
    Directories,
}

/// Errors returned by [`VirtualFs`] operations.
#[derive(Debug)]
pub enum VfsError {
    /// Invalid game directory name (`.`, `..`, NUL, or path separators).
    InvalidGameDir(String),
    /// Invalid qpath (empty, absolute, drive/colon, or NUL byte).
    InvalidPath(String),
    /// Rejected directory traversal (`..`, `../`, `..\`, or symlink escape).
    PathTraversal(String),
    /// Requested file was not found in any active search path.
    NotFound(String),
    /// File exists only in a loose directory or non-whitelisted `.pk3` blocked by [`PureMode::Pure`].
    PureModeViolation(String),
    /// File handle is invalid (`0`, out of `1..=MAX_FILE_HANDLES`, or already closed).
    InvalidHandle(FileHandle),
    /// All [`MAX_FILE_HANDLES`] open file slots are currently in use.
    TooManyOpenFiles,
    /// Attempted to read from a write-only handle.
    NotReadable(FileHandle),
    /// Attempted to write to a read-only handle.
    NotWritable(FileHandle),
    /// Invalid seek position (such as negative offset from [`FsOrigin::Set`]).
    InvalidSeek {
        /// Requested byte offset.
        offset: i64,
        /// Requested seek origin.
        origin: FsOrigin,
    },
    /// Malformed or unsupported `.pk3` ZIP archive.
    InvalidArchive {
        /// Path to the offending archive.
        path: PathBuf,
        /// Human-readable reason.
        detail: String,
    },
    /// Underlying OS I/O error.
    Io {
        /// Context describing the operation and target path.
        context: String,
        /// Source I/O error.
        source: io::Error,
    },
}

impl fmt::Display for VfsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidGameDir(dir) => write!(f, "invalid game directory: {dir}"),
            Self::InvalidPath(path) => write!(f, "invalid qpath: {path}"),
            Self::PathTraversal(path) => write!(f, "path traversal rejected: {path}"),
            Self::NotFound(path) => write!(f, "file not found: {path}"),
            Self::PureModeViolation(path) => {
                write!(f, "file blocked by pure-server mode: {path}")
            }
            Self::InvalidHandle(handle) => write!(f, "invalid file handle: {}", handle.0),
            Self::TooManyOpenFiles => {
                write!(f, "no free file handles (limit {MAX_FILE_HANDLES})")
            }
            Self::NotReadable(handle) => {
                write!(f, "file handle {} is not open for reading", handle.0)
            }
            Self::NotWritable(handle) => {
                write!(f, "file handle {} is not open for writing", handle.0)
            }
            Self::InvalidSeek { offset, origin } => {
                write!(f, "invalid seek offset {offset} from {origin:?}")
            }
            Self::InvalidArchive { path, detail } => {
                write!(f, "invalid pk3 archive {}: {detail}", path.display())
            }
            Self::Io { context, source } => write!(f, "{context}: {source}"),
        }
    }
}

impl std::error::Error for VfsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Metadata and checksum state for a loaded `.pk3` archive, mirroring `pack_t`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PakDescriptor {
    /// Full OS path to the `.pk3` file.
    pub path: PathBuf,
    /// Game directory containing this `.pk3` (e.g. `baseq3` or a mod folder).
    pub pak_gamedir: String,
    /// Archive basename without the `.pk3` suffix (e.g. `pak0`).
    pub pak_basename: String,
    /// Regular checksum computed via `md4::block_checksum` over non-empty entry CRCs.
    pub checksum: i32,
    /// Pure checksum computed via `md4::block_checksum` over `[checksum_feed, crcs...]`.
    pub pure_checksum: i32,
    /// Total number of central-directory entries in the `.pk3`.
    pub num_files: usize,
    /// Whether this archive has been referenced by a game-asset read.
    pub referenced: bool,
    /// Bitmask of `FS_GENERAL_REF`, `FS_UI_REF`, `FS_CGAME_REF` reference flags.
    pub referenced_flags: u32,
    /// Whether this archive matches an official id Software `baseq3`/`missionpack` pak name.
    pub is_id_pak: bool,
}

/// Indexed ZIP central-directory record for on-demand decompression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PakEntry {
    /// Original entry path inside the `.pk3`.
    pub name: String,
    /// ZIP CRC-32 stored in the central directory.
    pub crc32: u32,
    /// Uncompressed entry size in bytes.
    pub uncompressed_size: u32,
    compressed_size: u32,
    method: u16,
    local_header_offset: u64,
}

/// One element of the virtual filesystem search path, highest priority first.
#[derive(Debug)]
pub enum SearchEntry {
    /// A loose game directory (`root / gamedir`).
    Directory {
        /// Base or home root directory.
        root: PathBuf,
        /// Game subdirectory name (e.g. `baseq3`, a mod directory, or a `.pk3dir`).
        gamedir: String,
    },
    /// A loaded `.pk3` archive indexed for on-demand reads.
    Pak {
        /// Archive metadata, checksums, and reference tracking state.
        descriptor: PakDescriptor,
        /// Indexed ZIP entries keyed by case- and separator-folded qpath.
        entries: HashMap<String, PakEntry>,
    },
}

#[derive(Debug)]
enum OpenFileKind {
    LooseRead { file: File, len: u64 },
    LooseWrite { file: File, flush: FlushPolicy },
    PakRead { cursor: Cursor<Vec<u8>> },
}

#[derive(Debug)]
struct OpenFile {
    name: String,
    kind: OpenFileKind,
}

/// Virtual filesystem managing search paths, `.pk3` archives, pure-server checks,
/// and the `1..=MAX_FILE_HANDLES` open file handle table.
#[derive(Debug)]
pub struct VirtualFs {
    basepath: PathBuf,
    homepath: Option<PathBuf>,
    basegame: String,
    gamedir: String,
    checksum_feed: i32,
    search_paths: Vec<SearchEntry>,
    search_order: Vec<usize>,
    pure_mode: PureMode,
    server_paks: Vec<i32>,
    server_pak_names: Vec<String>,
    reordered: bool,
    handles: [Option<OpenFile>; MAX_FILE_HANDLES],
    read_count: u64,
}

impl VirtualFs {
    /// Initialize the virtual filesystem from `basepath`, optional `homepath`, and
    /// `gamedir` (empty or `"baseq3"` selects base Quake III; another name adds that
    /// mod above `baseq3`).
    ///
    /// Search-path precedence matches ioquake3:
    /// `homepath/<mod>` > `basepath/<mod>` > `homepath/baseq3` > `basepath/baseq3`,
    /// with loose files overriding `.pk3` files in the same directory and higher-named
    /// `.pk3` files overriding lower-named ones (`pak8.pk3` beats `pak0.pk3`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidGameDir`] if `gamedir` contains path separators,
    /// NUL bytes, or is `.` / `..`.
    pub fn startup(
        basepath: &Path,
        homepath: Option<&Path>,
        gamedir: &str,
    ) -> Result<Self, VfsError> {
        Self::startup_with_feed(basepath, homepath, gamedir, 0)
    }

    /// Initialize the virtual filesystem with an explicit pure-server checksum feed.
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidGameDir`] if `gamedir` is invalid.
    pub fn startup_with_feed(
        basepath: &Path,
        homepath: Option<&Path>,
        gamedir: &str,
        checksum_feed: i32,
    ) -> Result<Self, VfsError> {
        validate_gamedir(gamedir)?;
        let active_gamedir = if gamedir.is_empty() || gamedir.eq_ignore_ascii_case(BASEGAME) {
            BASEGAME.to_string()
        } else {
            gamedir.to_string()
        };

        let mut vfs = Self {
            basepath: basepath.to_path_buf(),
            homepath: homepath.map(Path::to_path_buf),
            basegame: BASEGAME.to_string(),
            gamedir: active_gamedir,
            checksum_feed,
            search_paths: Vec::new(),
            search_order: Vec::new(),
            pure_mode: PureMode::Unpure,
            server_paks: Vec::new(),
            server_pak_names: Vec::new(),
            reordered: false,
            handles: std::array::from_fn(|_| None),
            read_count: 0,
        };
        vfs.rebuild_search_paths();
        Ok(vfs)
    }

    /// Close all open handles, update the pure-server `checksum_feed`, clear pak
    /// references, and rebuild all search paths (mirroring `FS_Restart`).
    ///
    /// # Errors
    ///
    /// Returns an error if closing a writable handle fails to flush.
    pub fn restart(&mut self, checksum_feed: i32) -> Result<(), VfsError> {
        for slot in &mut self.handles {
            if let Some(open) = slot.take()
                && let OpenFileKind::LooseWrite { mut file, .. } = open.kind
            {
                file.flush().map_err(|source| VfsError::Io {
                    context: format!("flush {}", open.name),
                    source,
                })?;
            }
        }
        self.checksum_feed = checksum_feed;
        self.rebuild_search_paths();
        if self.pure_mode == PureMode::Pure {
            self.reorder_pure_paks();
        }
        Ok(())
    }

    /// Configure pure-server allowed `.pk3` checksums and names, mirroring
    /// `FS_PureServerSetLoadedPaks` and `FS_ReorderPurePaks`.
    ///
    /// Passing an empty `checksums` slice returns the filesystem to [`PureMode::Unpure`]
    /// and restores the original search-path order. Passing one or more checksums
    /// enables [`PureMode::Pure`] and reorders matching `.pk3` archives to the front
    /// in server order.
    pub fn set_pure_server_paks(&mut self, checksums: &[i32], names: &[String]) {
        self.server_paks = checksums.to_vec();
        self.server_pak_names = names.to_vec();
        if checksums.is_empty() {
            self.pure_mode = PureMode::Unpure;
            if self.reordered {
                self.restore_search_order();
            }
        } else {
            self.pure_mode = PureMode::Pure;
            self.reorder_pure_paks();
        }
    }

    /// Explicitly switch pure mode without altering the stored server pak list.
    pub fn set_pure_mode(&mut self, mode: PureMode) {
        self.pure_mode = mode;
        match mode {
            PureMode::Pure => self.reorder_pure_paks(),
            PureMode::Unpure => {
                if self.reordered {
                    self.restore_search_order();
                }
            }
        }
    }

    /// Current pure-server enforcement mode.
    #[must_use]
    pub const fn pure_mode(&self) -> PureMode {
        self.pure_mode
    }

    /// Active game directory name (e.g. `baseq3` or the loaded mod directory).
    #[must_use]
    pub fn current_gamedir(&self) -> &str {
        &self.gamedir
    }

    /// Configured base installation path.
    #[must_use]
    pub fn basepath(&self) -> &Path {
        &self.basepath
    }

    /// Configured user home path, if distinct from `basepath`.
    #[must_use]
    pub fn homepath(&self) -> Option<&Path> {
        self.homepath.as_deref()
    }

    /// Directory where write/append operations create files (`homepath_or_basepath / gamedir`).
    #[must_use]
    pub fn write_dir(&self) -> PathBuf {
        self.homepath
            .as_deref()
            .unwrap_or(&self.basepath)
            .join(&self.gamedir)
    }

    /// Current pure-server checksum feed.
    #[must_use]
    pub const fn checksum_feed(&self) -> i32 {
        self.checksum_feed
    }

    /// Total number of bytes read through [`VirtualFs::read`].
    #[must_use]
    pub const fn read_count(&self) -> u64 {
        self.read_count
    }

    /// Number of currently open file handles.
    #[must_use]
    pub fn open_handle_count(&self) -> usize {
        self.handles.iter().filter(|slot| slot.is_some()).count()
    }

    /// Ordered search-path entries from highest to lowest priority.
    #[must_use]
    pub fn search_paths(&self) -> &[SearchEntry] {
        &self.search_paths
    }

    /// All loaded `.pk3` descriptors in current search-path order.
    #[must_use]
    pub fn paks(&self) -> Vec<&PakDescriptor> {
        self.search_paths
            .iter()
            .filter_map(|entry| match entry {
                SearchEntry::Pak { descriptor, .. } => Some(descriptor),
                SearchEntry::Directory { .. } => None,
            })
            .collect()
    }

    /// Clear pak reference flags matching `flags` (passing `0` clears all flags),
    /// mirroring `FS_ClearPakReferences`.
    pub fn clear_pak_references(&mut self, flags: u32) {
        let mask = if flags == 0 { u32::MAX } else { flags };
        for entry in &mut self.search_paths {
            if let SearchEntry::Pak { descriptor, .. } = entry {
                descriptor.referenced_flags &= !mask;
                descriptor.referenced = descriptor.referenced_flags != 0;
            }
        }
    }

    /// Space-separated checksums of all loaded `.pk3` archives in search-path order
    /// (`FS_LoadedPakChecksums`).
    #[must_use]
    pub fn loaded_pak_checksums(&self) -> String {
        self.paks()
            .into_iter()
            .map(|pak| pak.checksum.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Space-separated basenames (without `.pk3`) of all loaded `.pk3` archives
    /// (`FS_LoadedPakNames`).
    #[must_use]
    pub fn loaded_pak_names(&self) -> String {
        self.paks()
            .into_iter()
            .map(|pak| pak.pak_basename.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Space-separated pure checksums of all loaded `.pk3` archives
    /// (`FS_LoadedPakPureChecksums`).
    #[must_use]
    pub fn loaded_pak_pure_checksums(&self) -> String {
        self.paks()
            .into_iter()
            .map(|pak| pak.pure_checksum.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Space-separated checksums of referenced `.pk3` archives (plus all non-basegame
    /// mod archives), mirroring `FS_ReferencedPakChecksums`.
    #[must_use]
    pub fn referenced_pak_checksums(&self) -> String {
        self.paks()
            .into_iter()
            .filter(|pak| self.is_pak_reported_referenced(pak))
            .map(|pak| pak.checksum.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Space-separated `gamedir/basename` names of referenced `.pk3` archives (plus
    /// all non-basegame mod archives), mirroring `FS_ReferencedPakNames`.
    #[must_use]
    pub fn referenced_pak_names(&self) -> String {
        self.paks()
            .into_iter()
            .filter(|pak| self.is_pak_reported_referenced(pak))
            .map(|pak| format!("{}/{}", pak.pak_gamedir, pak.pak_basename))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Pure-server client verification string (`"cgame ui @ ref1 ref2 ... encoded_xor"`),
    /// mirroring `FS_ReferencedPakPureChecksums`.
    #[must_use]
    pub fn referenced_pak_pure_checksums(&self) -> String {
        let mut tokens: Vec<String> = Vec::new();
        let mut checksum = self.checksum_feed;
        let mut num_paks = 0_i32;

        for flag in [FS_CGAME_REF, FS_UI_REF, FS_GENERAL_REF] {
            if flag == FS_GENERAL_REF {
                tokens.push("@".to_string());
            }
            for pak in self.paks() {
                if (pak.referenced_flags & flag) != 0 {
                    tokens.push(pak.pure_checksum.to_string());
                    if (flag & (FS_CGAME_REF | FS_UI_REF)) != 0 {
                        break;
                    }
                    checksum ^= pak.pure_checksum;
                    num_paks = num_paks.wrapping_add(1);
                }
            }
        }
        checksum ^= num_paks;
        tokens.push(checksum.to_string());
        tokens.join(" ")
    }

    /// Whether `qpath` exists in an allowed search path without marking pak references.
    #[must_use]
    pub fn file_exists(&self, qpath: &str) -> bool {
        let Ok(rel) = validate_qpath(qpath) else {
            return false;
        };
        let lookup = normalize_lookup_key(&rel);
        let local_cfg = is_local_config_name(&lookup);
        for entry in &self.search_paths {
            match entry {
                SearchEntry::Pak {
                    descriptor,
                    entries,
                } => {
                    if local_cfg || !self.is_pak_pure(descriptor) {
                        continue;
                    }
                    if entries.contains_key(&lookup) {
                        return true;
                    }
                }
                SearchEntry::Directory { root, gamedir } => {
                    if self.pure_mode == PureMode::Pure && !is_pure_exempt_loose_file(&rel) {
                        continue;
                    }
                    if root.join(gamedir).join(&rel).is_file() {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// If `qpath` exists inside an allowed `.pk3` archive, return that archive's
    /// `pure_checksum` (mirroring `FS_FileIsInPAK`).
    #[must_use]
    pub fn file_is_in_pak(&self, qpath: &str) -> Option<i32> {
        let rel = validate_qpath(qpath).ok()?;
        let lookup = normalize_lookup_key(&rel);
        for entry in &self.search_paths {
            if let SearchEntry::Pak {
                descriptor,
                entries,
            } = entry
                && self.is_pak_pure(descriptor)
                && entries.contains_key(&lookup)
            {
                return Some(descriptor.pure_checksum);
            }
        }
        None
    }

    /// Open `qpath` using the requested [`FsMode`] (`FS_FOpenFileByMode`).
    ///
    /// # Errors
    ///
    /// Returns errors from [`VirtualFs::fopen_read`], [`VirtualFs::fopen_write`],
    /// [`VirtualFs::fopen_append`], or [`VirtualFs::fopen_append_sync`].
    pub fn fopen_by_mode(&mut self, qpath: &str, mode: FsMode) -> Result<FileHandle, VfsError> {
        match mode {
            FsMode::Read => self.fopen_read(qpath),
            FsMode::Write => self.fopen_write(qpath),
            FsMode::Append => self.fopen_append(qpath),
            FsMode::AppendSync => self.fopen_append_sync(qpath),
        }
    }

    /// Open `qpath` for reading from the highest-priority allowed search path,
    /// marking the serving `.pk3` archive as referenced when applicable (`FS_FOpenFileRead`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::PathTraversal`] or [`VfsError::InvalidPath`] for unsafe paths,
    /// [`VfsError::TooManyOpenFiles`] if all 64 handle slots are busy,
    /// [`VfsError::PureModeViolation`] if the file exists only in pure-disallowed sources,
    /// [`VfsError::NotFound`] if the file does not exist, or archive/I/O errors.
    pub fn fopen_read(&mut self, qpath: &str) -> Result<FileHandle, VfsError> {
        let rel = validate_qpath(qpath)?;
        let (slot_idx, handle) = self.find_free_handle()?;
        let lookup = normalize_lookup_key(&rel);
        let local_cfg = is_local_config_name(&lookup);
        let pure_mode = self.pure_mode;
        let mut blocked_by_pure = false;

        for idx in 0..self.search_paths.len() {
            let entry_is_pure_pak = match &self.search_paths[idx] {
                SearchEntry::Pak { descriptor, .. } => self.is_pak_pure(descriptor),
                SearchEntry::Directory { .. } => false,
            };

            match &mut self.search_paths[idx] {
                SearchEntry::Pak {
                    descriptor,
                    entries,
                } => {
                    if local_cfg {
                        continue;
                    }
                    let Some(pak_entry) = entries.get(&lookup).cloned() else {
                        continue;
                    };
                    if !entry_is_pure_pak {
                        blocked_by_pure = true;
                        continue;
                    }
                    let bytes = read_pak_entry_bytes(&descriptor.path, &pak_entry)?;
                    mark_pak_referenced(descriptor, &lookup);
                    self.handles[slot_idx] = Some(OpenFile {
                        name: rel,
                        kind: OpenFileKind::PakRead {
                            cursor: Cursor::new(bytes),
                        },
                    });
                    return Ok(handle);
                }
                SearchEntry::Directory { root, gamedir } => {
                    let full_path = root.join(&*gamedir).join(&rel);
                    if !full_path.is_file() {
                        continue;
                    }
                    if pure_mode == PureMode::Pure && !is_pure_exempt_loose_file(&rel) {
                        blocked_by_pure = true;
                        continue;
                    }
                    let file = File::open(&full_path).map_err(|source| VfsError::Io {
                        context: format!("open {}", full_path.display()),
                        source,
                    })?;
                    let len = file
                        .metadata()
                        .map_err(|source| VfsError::Io {
                            context: format!("stat {}", full_path.display()),
                            source,
                        })?
                        .len();
                    self.handles[slot_idx] = Some(OpenFile {
                        name: rel,
                        kind: OpenFileKind::LooseRead { file, len },
                    });
                    return Ok(handle);
                }
            }
        }

        if blocked_by_pure {
            Err(VfsError::PureModeViolation(qpath.to_string()))
        } else {
            Err(VfsError::NotFound(qpath.to_string()))
        }
    }

    /// Open `qpath` for writing (creating parent directories and truncating any
    /// existing file), strictly confined under `homepath/gamedir` (or `basepath/gamedir`
    /// when `homepath` is `None`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::PathTraversal`] if `qpath` attempts directory traversal or
    /// escapes the write root, [`VfsError::InvalidPath`] for malformed paths,
    /// [`VfsError::TooManyOpenFiles`] if all 64 handle slots are busy, or [`VfsError::Io`].
    pub fn fopen_write(&mut self, qpath: &str) -> Result<FileHandle, VfsError> {
        self.open_write_handle(qpath, WriteOpenKind::Truncate)
    }

    /// Open `qpath` for appending under the confined write directory (`FS_FOpenFileAppend_HomeData`).
    ///
    /// # Errors
    ///
    /// Same error conditions as [`VirtualFs::fopen_write`].
    pub fn fopen_append(&mut self, qpath: &str) -> Result<FileHandle, VfsError> {
        self.open_write_handle(qpath, WriteOpenKind::Append)
    }

    /// Open `qpath` for synchronous appending (flushing after each write) under the
    /// confined write directory (`FS_APPEND_SYNC`).
    ///
    /// # Errors
    ///
    /// Same error conditions as [`VirtualFs::fopen_write`].
    pub fn fopen_append_sync(&mut self, qpath: &str) -> Result<FileHandle, VfsError> {
        self.open_write_handle(qpath, WriteOpenKind::AppendSync)
    }

    /// Read up to `buf.len()` bytes from `handle`, retrying partial reads until `buf`
    /// is full or EOF is reached (`FS_Read`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidHandle`], [`VfsError::NotReadable`], or [`VfsError::Io`].
    pub fn read(&mut self, handle: FileHandle, buf: &mut [u8]) -> Result<usize, VfsError> {
        let idx = handle_index(handle)?;
        let Some(open) = self.handles[idx].as_mut() else {
            return Err(VfsError::InvalidHandle(handle));
        };
        let total = match &mut open.kind {
            OpenFileKind::LooseRead { file, .. } => read_full_or_eof(file, buf, &open.name)?,
            OpenFileKind::PakRead { cursor } => read_full_or_eof(cursor, buf, &open.name)?,
            OpenFileKind::LooseWrite { .. } => return Err(VfsError::NotReadable(handle)),
        };
        if let Ok(added) = u64::try_from(total) {
            self.read_count = self.read_count.saturating_add(added);
        }
        Ok(total)
    }

    /// Write all bytes of `data` to `handle`, flushing immediately if opened with
    /// [`FsMode::AppendSync`] (`FS_Write`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidHandle`], [`VfsError::NotWritable`], or [`VfsError::Io`].
    pub fn write(&mut self, handle: FileHandle, data: &[u8]) -> Result<usize, VfsError> {
        let idx = handle_index(handle)?;
        let Some(open) = self.handles[idx].as_mut() else {
            return Err(VfsError::InvalidHandle(handle));
        };
        match &mut open.kind {
            OpenFileKind::LooseWrite { file, flush } => {
                file.write_all(data).map_err(|source| VfsError::Io {
                    context: format!("write {}", open.name),
                    source,
                })?;
                if *flush == FlushPolicy::Sync {
                    file.flush().map_err(|source| VfsError::Io {
                        context: format!("flush {}", open.name),
                        source,
                    })?;
                }
                Ok(data.len())
            }
            OpenFileKind::LooseRead { .. } | OpenFileKind::PakRead { .. } => {
                Err(VfsError::NotWritable(handle))
            }
        }
    }

    /// Reposition the read/write cursor of `handle` and return the new byte offset from
    /// the start of the file (`FS_Seek`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidHandle`], [`VfsError::InvalidSeek`], or [`VfsError::Io`].
    pub fn seek(
        &mut self,
        handle: FileHandle,
        offset: i64,
        origin: FsOrigin,
    ) -> Result<u64, VfsError> {
        let idx = handle_index(handle)?;
        let Some(open) = self.handles[idx].as_mut() else {
            return Err(VfsError::InvalidHandle(handle));
        };
        let seek_from = match origin {
            FsOrigin::Set => {
                let Ok(pos) = u64::try_from(offset) else {
                    return Err(VfsError::InvalidSeek { offset, origin });
                };
                SeekFrom::Start(pos)
            }
            FsOrigin::Cur => SeekFrom::Current(offset),
            FsOrigin::End => SeekFrom::End(offset),
        };
        match &mut open.kind {
            OpenFileKind::LooseRead { file, .. } | OpenFileKind::LooseWrite { file, .. } => {
                file.seek(seek_from).map_err(|source| VfsError::Io {
                    context: format!("seek {}", open.name),
                    source,
                })
            }
            OpenFileKind::PakRead { cursor } => {
                cursor.seek(seek_from).map_err(|source| VfsError::Io {
                    context: format!("seek {}", open.name),
                    source,
                })
            }
        }
    }

    /// Return the current cursor offset of `handle` in bytes (`FS_FTell`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidHandle`] or [`VfsError::Io`].
    pub fn ftell(&self, handle: FileHandle) -> Result<u64, VfsError> {
        let idx = handle_index(handle)?;
        let Some(open) = self.handles[idx].as_ref() else {
            return Err(VfsError::InvalidHandle(handle));
        };
        match &open.kind {
            OpenFileKind::LooseRead { file, .. } | OpenFileKind::LooseWrite { file, .. } => {
                let mut reader = file;
                reader.stream_position().map_err(|source| VfsError::Io {
                    context: format!("ftell {}", open.name),
                    source,
                })
            }
            OpenFileKind::PakRead { cursor } => Ok(cursor.position()),
        }
    }

    /// Return the total length of the open file in bytes without moving its cursor
    /// (`FS_filelength`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidHandle`] or [`VfsError::Io`].
    pub fn file_length(&self, handle: FileHandle) -> Result<u64, VfsError> {
        let idx = handle_index(handle)?;
        let Some(open) = self.handles[idx].as_ref() else {
            return Err(VfsError::InvalidHandle(handle));
        };
        match &open.kind {
            OpenFileKind::LooseRead { len, .. } => Ok(*len),
            OpenFileKind::LooseWrite { file, .. } => file
                .metadata()
                .map(|meta| meta.len())
                .map_err(|source| VfsError::Io {
                    context: format!("stat {}", open.name),
                    source,
                }),
            OpenFileKind::PakRead { cursor } => {
                u64::try_from(cursor.get_ref().len()).map_err(|source| VfsError::Io {
                    context: format!("length overflow for {}: {source}", open.name),
                    source: io::Error::new(io::ErrorKind::InvalidData, source),
                })
            }
        }
    }

    /// Flush buffered writes on `handle` (`FS_Flush`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidHandle`] or [`VfsError::Io`].
    pub fn flush(&mut self, handle: FileHandle) -> Result<(), VfsError> {
        let idx = handle_index(handle)?;
        let Some(open) = self.handles[idx].as_mut() else {
            return Err(VfsError::InvalidHandle(handle));
        };
        if let OpenFileKind::LooseWrite { file, .. } = &mut open.kind {
            file.flush().map_err(|source| VfsError::Io {
                context: format!("flush {}", open.name),
                source,
            })?;
        }
        Ok(())
    }

    /// Close `handle` and release its slot in the handle table (`FS_FCloseFile`).
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::InvalidHandle`] if `handle` is not open, or [`VfsError::Io`]
    /// if flushing a writable handle fails.
    pub fn fclose(&mut self, handle: FileHandle) -> Result<(), VfsError> {
        let idx = handle_index(handle)?;
        let Some(open) = self.handles[idx].take() else {
            return Err(VfsError::InvalidHandle(handle));
        };
        if let OpenFileKind::LooseWrite { mut file, .. } = open.kind {
            file.flush().map_err(|source| VfsError::Io {
                context: format!("flush {}", open.name),
                source,
            })?;
        }
        Ok(())
    }

    /// Read an entire file into memory from the highest-priority allowed search path,
    /// marking the serving `.pk3` archive as referenced (`FS_ReadFile`).
    ///
    /// Returns `Ok(None)` when the file does not exist or is hidden by [`PureMode::Pure`].
    ///
    /// # Errors
    ///
    /// Returns [`VfsError::PathTraversal`] or [`VfsError::InvalidPath`] for invalid
    /// paths, or archive/I/O errors if reading an existing file fails.
    pub fn read_file(&mut self, qpath: &str) -> Result<Option<Vec<u8>>, VfsError> {
        let rel = validate_qpath(qpath)?;
        let lookup = normalize_lookup_key(&rel);
        let local_cfg = is_local_config_name(&lookup);
        let pure_mode = self.pure_mode;

        for idx in 0..self.search_paths.len() {
            let entry_is_pure_pak = match &self.search_paths[idx] {
                SearchEntry::Pak { descriptor, .. } => self.is_pak_pure(descriptor),
                SearchEntry::Directory { .. } => false,
            };

            match &mut self.search_paths[idx] {
                SearchEntry::Pak {
                    descriptor,
                    entries,
                } => {
                    if local_cfg || !entry_is_pure_pak {
                        continue;
                    }
                    let Some(pak_entry) = entries.get(&lookup).cloned() else {
                        continue;
                    };
                    let bytes = read_pak_entry_bytes(&descriptor.path, &pak_entry)?;
                    mark_pak_referenced(descriptor, &lookup);
                    if let Ok(added) = u64::try_from(bytes.len()) {
                        self.read_count = self.read_count.saturating_add(added);
                    }
                    return Ok(Some(bytes));
                }
                SearchEntry::Directory { root, gamedir } => {
                    if pure_mode == PureMode::Pure && !is_pure_exempt_loose_file(&rel) {
                        continue;
                    }
                    let full_path = root.join(&*gamedir).join(&rel);
                    if !full_path.is_file() {
                        continue;
                    }
                    let bytes = fs::read(&full_path).map_err(|source| VfsError::Io {
                        context: format!("read {}", full_path.display()),
                        source,
                    })?;
                    if let Ok(added) = u64::try_from(bytes.len()) {
                        self.read_count = self.read_count.saturating_add(added);
                    }
                    return Ok(Some(bytes));
                }
            }
        }

        Ok(None)
    }

    /// List files directly under `directory` matching `extension` (case-insensitive;
    /// empty matches all files; `"/"` lists subdirectories), deduplicated keeping the
    /// highest-priority occurrence and sorted with [`files::sort_file_list`].
    ///
    /// In [`PureMode::Pure`], loose directories and non-whitelisted `.pk3` archives are
    /// skipped, mirroring `FS_ListFilteredFiles`.
    #[must_use]
    pub fn list_files(&self, directory: &str, extension: &str) -> Vec<String> {
        let Ok(dir_norm) = normalize_list_dir(directory) else {
            return Vec::new();
        };
        let filter = if extension == "/" {
            ListFilter::Directories
        } else {
            ListFilter::Files(extension.as_bytes())
        };
        let prefix = if dir_norm.is_empty() {
            String::new()
        } else {
            format!("{dir_norm}/")
        };
        let mut seen: HashSet<String> = HashSet::new();
        let mut names: Vec<String> = Vec::new();

        for entry in &self.search_paths {
            match entry {
                SearchEntry::Pak {
                    descriptor,
                    entries,
                } => {
                    if !self.is_pak_pure(descriptor) {
                        continue;
                    }
                    collect_pak_list_entries(entries, &prefix, filter, &mut names, &mut seen);
                }
                SearchEntry::Directory { root, gamedir } => {
                    if self.pure_mode == PureMode::Pure {
                        continue;
                    }
                    let scan_dir = if dir_norm.is_empty() {
                        root.join(gamedir)
                    } else {
                        root.join(gamedir).join(&dir_norm)
                    };
                    collect_dir_list_entries(&scan_dir, filter, &mut names, &mut seen);
                }
            }
        }

        let mut as_bytes: Vec<Vec<u8>> = names.into_iter().map(String::into_bytes).collect();
        files::sort_file_list(&mut as_bytes);
        as_bytes
            .into_iter()
            .map(|bytes| {
                String::from_utf8(bytes)
                    .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
            })
            .collect()
    }

    fn rebuild_search_paths(&mut self) {
        self.search_paths.clear();
        self.search_order.clear();
        self.reordered = false;

        let basegame = self.basegame.clone();
        self.add_game_directories(&basegame);

        if !self.gamedir.is_empty() && !self.gamedir.eq_ignore_ascii_case(&basegame) {
            let gamedir = self.gamedir.clone();
            self.add_game_directories(&gamedir);
        }

        self.search_order = (0..self.search_paths.len()).collect();
    }

    fn add_game_directories(&mut self, dir: &str) {
        let basepath = self.basepath.clone();
        self.add_game_directory(&basepath, dir);
        if let Some(homepath) = self.homepath.clone() {
            self.add_game_directory(&homepath, dir);
        }
    }

    fn add_game_directory(&mut self, root: &Path, gamedir: &str) {
        // Avoid duplicating identical (root, gamedir) pairs, matching FS_AddGameDirectory.
        let already_present = self.search_paths.iter().any(|entry| match entry {
            SearchEntry::Directory {
                root: existing_root,
                gamedir: existing_dir,
            } => {
                existing_root
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&root.to_string_lossy())
                    && existing_dir.eq_ignore_ascii_case(gamedir)
            }
            SearchEntry::Pak { .. } => false,
        });
        if already_present {
            return;
        }

        let full_dir = root.join(gamedir);
        if let Ok(read_dir) = fs::read_dir(&full_dir) {
            let mut pk3_names: Vec<String> = Vec::new();
            let mut pk3dir_names: Vec<String> = Vec::new();

            for entry in read_dir.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::metadata(&path) else {
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                if meta.is_file() && files::is_ext(name.as_bytes(), b".pk3", name.len()) {
                    pk3_names.push(name);
                } else if meta.is_dir() && files::is_ext(name.as_bytes(), b".pk3dir", name.len()) {
                    pk3dir_names.push(name);
                }
            }

            let sort_by_path_cmp = |a: &String, b: &String| {
                let cmp = files::path_cmp(a.as_bytes(), b.as_bytes());
                if cmp == 0 { a.cmp(b) } else { cmp.cmp(&0) }
            };
            pk3_names.sort_by(sort_by_path_cmp);
            pk3dir_names.sort_by(sort_by_path_cmp);

            // Merge .pk3 files and .pk3dir folders in ascending path_cmp order,
            // prepending each to search_paths so later names have higher priority.
            let mut file_idx = 0_usize;
            let mut dir_idx = 0_usize;
            while file_idx < pk3_names.len() || dir_idx < pk3dir_names.len() {
                let take_file = if file_idx >= pk3_names.len() {
                    false
                } else if dir_idx >= pk3dir_names.len() {
                    true
                } else {
                    files::path_cmp(
                        pk3_names[file_idx].as_bytes(),
                        pk3dir_names[dir_idx].as_bytes(),
                    ) < 0
                };

                if take_file {
                    let filename = &pk3_names[file_idx];
                    file_idx += 1;
                    let pak_path = full_dir.join(filename);
                    if let Ok((descriptor, entries)) =
                        load_pak_archive(&pak_path, gamedir, filename, self.checksum_feed)
                    {
                        self.search_paths.insert(
                            0,
                            SearchEntry::Pak {
                                descriptor,
                                entries,
                            },
                        );
                    }
                } else {
                    let dir_name = pk3dir_names[dir_idx].clone();
                    dir_idx += 1;
                    self.search_paths.insert(
                        0,
                        SearchEntry::Directory {
                            root: full_dir.clone(),
                            gamedir: dir_name,
                        },
                    );
                }
            }
        }

        // Prepend the loose directory ahead of its .pk3 archives, matching FS_AddGameDirectory.
        self.search_paths.insert(
            0,
            SearchEntry::Directory {
                root: root.to_path_buf(),
                gamedir: gamedir.to_string(),
            },
        );
    }

    fn is_pak_pure(&self, pak: &PakDescriptor) -> bool {
        match self.pure_mode {
            PureMode::Unpure => true,
            PureMode::Pure => self.server_paks.contains(&pak.checksum),
        }
    }

    fn is_pak_reported_referenced(&self, pak: &PakDescriptor) -> bool {
        pak.referenced || !pak.pak_gamedir.eq_ignore_ascii_case(&self.basegame)
    }

    fn reorder_pure_paks(&mut self) {
        if self.server_paks.is_empty() {
            return;
        }
        let mut insert_at = 0_usize;
        for &server_checksum in &self.server_paks {
            let found = self.search_paths[insert_at..].iter().position(|entry| {
                matches!(
                    entry,
                    SearchEntry::Pak { descriptor, .. } if descriptor.checksum == server_checksum
                )
            });
            if let Some(rel_idx) = found {
                let actual_idx = insert_at + rel_idx;
                let entry = self.search_paths.remove(actual_idx);
                let orig = self.search_order.remove(actual_idx);
                self.search_paths.insert(insert_at, entry);
                self.search_order.insert(insert_at, orig);
                insert_at += 1;
                self.reordered = true;
            }
        }
    }

    fn restore_search_order(&mut self) {
        let mut paired: Vec<(usize, SearchEntry)> = self
            .search_order
            .drain(..)
            .zip(self.search_paths.drain(..))
            .collect();
        paired.sort_by_key(|(order, _)| *order);
        for (order, entry) in paired {
            self.search_order.push(order);
            self.search_paths.push(entry);
        }
        self.reordered = false;
    }

    fn find_free_handle(&self) -> Result<(usize, FileHandle), VfsError> {
        for (idx, slot) in self.handles.iter().enumerate() {
            if slot.is_none() {
                let Ok(raw) = i32::try_from(idx + 1) else {
                    return Err(VfsError::TooManyOpenFiles);
                };
                return Ok((idx, FileHandle(raw)));
            }
        }
        Err(VfsError::TooManyOpenFiles)
    }

    fn open_write_handle(
        &mut self,
        qpath: &str,
        kind: WriteOpenKind,
    ) -> Result<FileHandle, VfsError> {
        let rel = validate_qpath(qpath)?;
        let (slot_idx, handle) = self.find_free_handle()?;
        let target = self.prepare_write_target(&rel, qpath)?;

        let mut opts = OpenOptions::new();
        opts.create(true);
        let flush = match kind {
            WriteOpenKind::Truncate => {
                opts.write(true).truncate(true);
                FlushPolicy::Buffered
            }
            WriteOpenKind::Append => {
                opts.append(true);
                FlushPolicy::Buffered
            }
            WriteOpenKind::AppendSync => {
                opts.append(true);
                FlushPolicy::Sync
            }
        };

        let file = opts.open(&target).map_err(|source| VfsError::Io {
            context: format!("open write {}", target.display()),
            source,
        })?;
        self.handles[slot_idx] = Some(OpenFile {
            name: rel,
            kind: OpenFileKind::LooseWrite { file, flush },
        });
        Ok(handle)
    }

    fn prepare_write_target(&self, rel: &str, original: &str) -> Result<PathBuf, VfsError> {
        let rel_path = Path::new(rel);
        if rel_path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(VfsError::PathTraversal(original.to_string()));
        }

        let write_root = self.write_dir();
        let target = write_root.join(rel_path);
        let Some(parent) = target.parent() else {
            return Err(VfsError::InvalidPath(original.to_string()));
        };

        fs::create_dir_all(&write_root).map_err(|source| VfsError::Io {
            context: format!("create write root {}", write_root.display()),
            source,
        })?;
        fs::create_dir_all(parent).map_err(|source| VfsError::Io {
            context: format!("create parent {}", parent.display()),
            source,
        })?;

        let canonical_root = fs::canonicalize(&write_root).map_err(|source| VfsError::Io {
            context: format!("canonicalize {}", write_root.display()),
            source,
        })?;
        let canonical_parent = fs::canonicalize(parent).map_err(|source| VfsError::Io {
            context: format!("canonicalize {}", parent.display()),
            source,
        })?;
        if !canonical_parent.starts_with(&canonical_root) {
            return Err(VfsError::PathTraversal(original.to_string()));
        }
        if let Ok(meta) = fs::symlink_metadata(&target)
            && meta.file_type().is_symlink()
        {
            return Err(VfsError::PathTraversal(original.to_string()));
        }
        Ok(target)
    }
}

fn handle_index(handle: FileHandle) -> Result<usize, VfsError> {
    if handle.0 < 1 {
        return Err(VfsError::InvalidHandle(handle));
    }
    let Ok(idx) = usize::try_from(handle.0 - 1) else {
        return Err(VfsError::InvalidHandle(handle));
    };
    if idx >= MAX_FILE_HANDLES {
        return Err(VfsError::InvalidHandle(handle));
    }
    Ok(idx)
}

fn validate_gamedir(gamedir: &str) -> Result<(), VfsError> {
    if gamedir.contains('\0')
        || gamedir.contains(':')
        || files::invalid_game_dir(gamedir.as_bytes())
        || files::check_dir_traversal(gamedir.as_bytes())
    {
        return Err(VfsError::InvalidGameDir(gamedir.to_string()));
    }
    Ok(())
}

fn validate_qpath(qpath: &str) -> Result<String, VfsError> {
    if qpath.is_empty() {
        return Err(VfsError::InvalidPath(qpath.to_string()));
    }
    if files::check_dir_traversal(qpath.as_bytes()) || qpath.contains("..") {
        return Err(VfsError::PathTraversal(qpath.to_string()));
    }
    if qpath.contains('\0')
        || qpath.contains(':')
        || qpath.starts_with('/')
        || qpath.starts_with('\\')
    {
        return Err(VfsError::InvalidPath(qpath.to_string()));
    }

    let mut parts = Vec::new();
    for segment in qpath.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        parts.push(segment);
    }
    if parts.is_empty() {
        return Err(VfsError::InvalidPath(qpath.to_string()));
    }
    Ok(parts.join("/"))
}

fn normalize_list_dir(directory: &str) -> Result<String, VfsError> {
    if directory.is_empty() {
        return Ok(String::new());
    }
    if files::check_dir_traversal(directory.as_bytes()) || directory.contains("..") {
        return Err(VfsError::PathTraversal(directory.to_string()));
    }
    if directory.contains('\0') || directory.contains(':') {
        return Err(VfsError::InvalidPath(directory.to_string()));
    }
    let mut parts = Vec::new();
    for segment in directory.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        parts.push(segment.to_ascii_lowercase());
    }
    Ok(parts.join("/"))
}

fn normalize_lookup_key(path: &str) -> String {
    path.chars()
        .map(|ch| match ch {
            '\\' | ':' => '/',
            _ => ch.to_ascii_lowercase(),
        })
        .collect()
}

fn is_local_config_name(lower_qpath: &str) -> bool {
    lower_qpath == "autoexec.cfg" || lower_qpath == "q3config.cfg"
}

fn is_pure_exempt_loose_file(qpath: &str) -> bool {
    let bytes = qpath.as_bytes();
    let len = bytes.len();
    files::is_ext(bytes, b".cfg", len)
        || files::is_ext(bytes, b".menu", len)
        || files::is_ext(bytes, b".game", len)
        || files::is_ext(bytes, b".dat", len)
        || files::is_demo_ext(
            bytes,
            PROTOCOL_VERSION,
            LEGACY_PROTOCOL_VERSION,
            &DEMO_PROTOCOLS,
        )
}

fn mark_pak_referenced(descriptor: &mut PakDescriptor, lower_qpath: &str) {
    let bytes = lower_qpath.as_bytes();
    let len = bytes.len();

    if (descriptor.referenced_flags & FS_GENERAL_REF) == 0
        && !files::is_ext(bytes, b".shader", len)
        && !files::is_ext(bytes, b".txt", len)
        && !files::is_ext(bytes, b".cfg", len)
        && !files::is_ext(bytes, b".config", len)
        && !files::is_ext(bytes, b".bot", len)
        && !files::is_ext(bytes, b".arena", len)
        && !files::is_ext(bytes, b".menu", len)
        && lower_qpath != "vm/qagame.qvm"
        && !lower_qpath.contains("levelshots")
    {
        descriptor.referenced_flags |= FS_GENERAL_REF;
    }

    if lower_qpath.contains("cgame.qvm") {
        descriptor.referenced_flags |= FS_CGAME_REF;
    }
    if lower_qpath.contains("ui.qvm") {
        descriptor.referenced_flags |= FS_UI_REF;
    }

    descriptor.referenced = descriptor.referenced_flags != 0;
}

fn collect_pak_list_entries(
    entries: &HashMap<String, PakEntry>,
    prefix: &str,
    filter: ListFilter<'_>,
    names: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    let mut pak_matches: Vec<String> = entries
        .values()
        .filter_map(|pak_entry| match_pak_list_entry(&pak_entry.name, prefix, filter))
        .collect();
    sort_names_deterministically(&mut pak_matches);
    for name in pak_matches {
        push_unique_name(names, seen, &name);
    }
}

fn collect_dir_list_entries(
    scan_dir: &Path,
    filter: ListFilter<'_>,
    names: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    let Ok(read_dir) = fs::read_dir(scan_dir) else {
        return;
    };
    let mut dir_matches: Vec<String> = Vec::new();
    for dir_entry in read_dir.flatten() {
        let entry_path = dir_entry.path();
        let Ok(meta) = fs::metadata(&entry_path) else {
            continue;
        };
        let name = dir_entry.file_name().to_string_lossy().into_owned();
        match filter {
            ListFilter::Directories => {
                if meta.is_dir() {
                    dir_matches.push(name);
                }
            }
            ListFilter::Files(ext_bytes) => {
                if !meta.is_dir() && files::is_ext(name.as_bytes(), ext_bytes, name.len()) {
                    dir_matches.push(name);
                }
            }
        }
    }
    sort_names_deterministically(&mut dir_matches);
    for name in dir_matches {
        push_unique_name(names, seen, &name);
    }
}

fn sort_names_deterministically(names: &mut [String]) {
    names.sort_by(|a, b| {
        let cmp = files::path_cmp(a.as_bytes(), b.as_bytes());
        if cmp == 0 { a.cmp(b) } else { cmp.cmp(&0) }
    });
}

fn match_pak_list_entry(entry_name: &str, prefix: &str, filter: ListFilter<'_>) -> Option<String> {
    let entry_norm = normalize_lookup_key(entry_name);
    if !prefix.is_empty() && !entry_norm.starts_with(prefix) {
        return None;
    }
    let rel = entry_name.get(prefix.len()..)?;
    if rel.is_empty() {
        return None;
    }

    match filter {
        ListFilter::Directories => {
            let trimmed = rel.strip_suffix('/').unwrap_or(rel);
            if let Some(slash) = trimmed.find(['/', '\\', ':']) {
                let dir_name = &trimmed[..slash];
                return (!dir_name.is_empty()).then(|| dir_name.to_string());
            }
            rel.ends_with('/').then(|| trimmed.to_string())
        }
        ListFilter::Files(ext_bytes) => {
            if entry_norm.ends_with('/') || rel.contains(['/', '\\', ':']) {
                return None;
            }
            if !files::is_ext(rel.as_bytes(), ext_bytes, rel.len()) {
                return None;
            }
            Some(rel.to_string())
        }
    }
}

fn push_unique_name(names: &mut Vec<String>, seen: &mut HashSet<String>, name: &str) {
    let key = name.to_ascii_lowercase();
    if seen.insert(key) {
        names.push(name.to_string());
    }
}

fn read_full_or_eof<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    name: &str,
) -> Result<usize, VfsError> {
    let mut total = 0_usize;
    while total < buf.len() {
        match reader.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(source) => {
                return Err(VfsError::Io {
                    context: format!("read {name}"),
                    source,
                });
            }
        }
    }
    Ok(total)
}

fn u16_le(data: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice: [u8; 2] = data.get(offset..end)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

fn u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice: [u8; 4] = data.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

fn invalid_archive(path: &Path, detail: impl Into<String>) -> VfsError {
    VfsError::InvalidArchive {
        path: path.to_path_buf(),
        detail: detail.into(),
    }
}

fn strip_pk3_suffix(filename: &str) -> String {
    if filename.len() > 4 && files::is_ext(filename.as_bytes(), b".pk3", filename.len()) {
        filename[..filename.len() - 4].to_string()
    } else {
        filename.to_string()
    }
}

struct ZipEocd {
    entry_count: usize,
    cd_offset: u64,
    cd_size: usize,
}

fn read_zip_eocd(file: &mut File, path: &Path) -> Result<ZipEocd, VfsError> {
    let file_len = file.seek(SeekFrom::End(0)).map_err(|source| VfsError::Io {
        context: format!("seek end {}", path.display()),
        source,
    })?;
    if file_len < ZIP_EOCD_MIN_LEN {
        return Err(invalid_archive(path, "file smaller than ZIP EOCD"));
    }

    let tail_len = file_len.min(ZIP_EOCD_MAX_SEARCH);
    let tail_start = file_len - tail_len;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|source| VfsError::Io {
            context: format!("seek tail {}", path.display()),
            source,
        })?;
    let tail_len_usize = usize::try_from(tail_len)
        .map_err(|source| invalid_archive(path, format!("tail size overflow: {source}")))?;
    let mut tail = vec![0_u8; tail_len_usize];
    file.read_exact(&mut tail).map_err(|source| VfsError::Io {
        context: format!("read tail {}", path.display()),
        source,
    })?;

    let mut eocd_pos = None;
    for pos in (0..=tail.len() - 22).rev() {
        if tail.get(pos..pos + 4) == Some(&ZIP_EOCD_SIG)
            && let Some(comment_len) = u16_le(&tail, pos + 20)
            && pos + 22 + usize::from(comment_len) == tail.len()
        {
            eocd_pos = Some(pos);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| invalid_archive(path, "missing ZIP EOCD signature"))?;

    let entry_count = usize::from(
        u16_le(&tail, eocd + 10)
            .ok_or_else(|| invalid_archive(path, "truncated EOCD entry count"))?,
    );
    let cd_size_u32 = u32_le(&tail, eocd + 12)
        .ok_or_else(|| invalid_archive(path, "truncated EOCD central directory size"))?;
    let cd_offset_u32 = u32_le(&tail, eocd + 16)
        .ok_or_else(|| invalid_archive(path, "truncated EOCD central directory offset"))?;
    let cd_offset = u64::from(cd_offset_u32);
    let cd_end = cd_offset
        .checked_add(u64::from(cd_size_u32))
        .ok_or_else(|| invalid_archive(path, "central directory range overflow"))?;
    if cd_end > file_len {
        return Err(invalid_archive(
            path,
            "central directory extends past end of file",
        ));
    }

    let cd_size = usize::try_from(cd_size_u32).map_err(|source| {
        invalid_archive(path, format!("central directory size overflow: {source}"))
    })?;
    Ok(ZipEocd {
        entry_count,
        cd_offset,
        cd_size,
    })
}

fn parse_central_directory(
    cd: &[u8],
    entry_count: usize,
    path: &Path,
    checksum_feed: i32,
) -> Result<(Vec<u8>, HashMap<String, PakEntry>), VfsError> {
    // Header words for ioq3's Com_BlockChecksum calculation:
    // header_longs[0] = LittleLong(checksum_feed), followed by LittleLong(crc) for each
    // entry with uncompressed_size > 0.
    let mut header_bytes = Vec::with_capacity((entry_count + 1) * 4);
    header_bytes.extend_from_slice(&checksum_feed.to_le_bytes());

    let mut entries = HashMap::with_capacity(entry_count);
    let mut offset = 0_usize;
    for _ in 0..entry_count {
        if u32_le(cd, offset) != Some(ZIP_CENTRAL_DIR_SIG) {
            return Err(invalid_archive(path, "bad central directory signature"));
        }
        let method = u16_le(cd, offset + 10)
            .ok_or_else(|| invalid_archive(path, "truncated central directory method"))?;
        let crc32 = u32_le(cd, offset + 16)
            .ok_or_else(|| invalid_archive(path, "truncated central directory crc"))?;
        let compressed_size = u32_le(cd, offset + 20)
            .ok_or_else(|| invalid_archive(path, "truncated compressed size"))?;
        let uncompressed_size = u32_le(cd, offset + 24)
            .ok_or_else(|| invalid_archive(path, "truncated uncompressed size"))?;
        let name_len = usize::from(
            u16_le(cd, offset + 28)
                .ok_or_else(|| invalid_archive(path, "truncated entry name length"))?,
        );
        let extra_len = usize::from(
            u16_le(cd, offset + 30)
                .ok_or_else(|| invalid_archive(path, "truncated entry extra length"))?,
        );
        let comment_len = usize::from(
            u16_le(cd, offset + 32)
                .ok_or_else(|| invalid_archive(path, "truncated entry comment length"))?,
        );
        let local_header_offset = u64::from(
            u32_le(cd, offset + 42)
                .ok_or_else(|| invalid_archive(path, "truncated local header offset"))?,
        );

        let name_start = offset
            .checked_add(46)
            .ok_or_else(|| invalid_archive(path, "central directory header overflow"))?;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| invalid_archive(path, "entry name overflow"))?;
        let raw_name = cd
            .get(name_start..name_end)
            .ok_or_else(|| invalid_archive(path, "truncated central directory entry name"))?;
        let entry_name = String::from_utf8_lossy(raw_name).into_owned();

        if uncompressed_size > 0 {
            header_bytes.extend_from_slice(&crc32.to_le_bytes());
        }

        let key = normalize_lookup_key(&entry_name);
        entries.insert(
            key,
            PakEntry {
                name: entry_name,
                crc32,
                uncompressed_size,
                compressed_size,
                method,
                local_header_offset,
            },
        );

        offset = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| invalid_archive(path, "central directory advance overflow"))?;
    }

    Ok((header_bytes, entries))
}

fn load_pak_archive(
    path: &Path,
    pak_gamedir: &str,
    filename: &str,
    checksum_feed: i32,
) -> Result<(PakDescriptor, HashMap<String, PakEntry>), VfsError> {
    let mut file = File::open(path).map_err(|source| VfsError::Io {
        context: format!("open pk3 {}", path.display()),
        source,
    })?;
    let eocd = read_zip_eocd(&mut file, path)?;
    file.seek(SeekFrom::Start(eocd.cd_offset))
        .map_err(|source| VfsError::Io {
            context: format!("seek central directory {}", path.display()),
            source,
        })?;
    let mut cd = vec![0_u8; eocd.cd_size];
    file.read_exact(&mut cd).map_err(|source| VfsError::Io {
        context: format!("read central directory {}", path.display()),
        source,
    })?;

    let (header_bytes, entries) =
        parse_central_directory(&cd, eocd.entry_count, path, checksum_feed)?;

    let checksum_u32 = md4::block_checksum(&header_bytes[4..]);
    let pure_checksum_u32 = md4::block_checksum(&header_bytes);
    let checksum = i32::from_ne_bytes(checksum_u32.to_ne_bytes());
    let pure_checksum = i32::from_ne_bytes(pure_checksum_u32.to_ne_bytes());

    let pak_basename = strip_pk3_suffix(filename);
    let full_pak_name = format!("{pak_gamedir}/{pak_basename}");
    let is_id_pak = files::is_id_pak(
        full_pak_name.as_bytes(),
        BASEGAME.as_bytes(),
        files::NUM_ID_PAKS,
    ) || files::is_id_pak(full_pak_name.as_bytes(), BASETA.as_bytes(), NUM_TA_PAKS);

    let descriptor = PakDescriptor {
        path: path.to_path_buf(),
        pak_gamedir: pak_gamedir.to_string(),
        pak_basename,
        checksum,
        pure_checksum,
        num_files: eocd.entry_count,
        referenced: false,
        referenced_flags: 0,
        is_id_pak,
    };

    Ok((descriptor, entries))
}

fn read_pak_entry_bytes(archive_path: &Path, entry: &PakEntry) -> Result<Vec<u8>, VfsError> {
    let mut file = File::open(archive_path).map_err(|source| VfsError::Io {
        context: format!("open pk3 {}", archive_path.display()),
        source,
    })?;
    file.seek(SeekFrom::Start(entry.local_header_offset))
        .map_err(|source| VfsError::Io {
            context: format!("seek local header {}", archive_path.display()),
            source,
        })?;
    let mut header = [0_u8; 30];
    file.read_exact(&mut header)
        .map_err(|source| VfsError::Io {
            context: format!("read local header {}", archive_path.display()),
            source,
        })?;

    if u32_le(&header, 0) != Some(ZIP_LOCAL_HEADER_SIG) {
        return Err(invalid_archive(
            archive_path,
            format!("bad local header signature for {}", entry.name),
        ));
    }
    let name_len = u64::from(
        u16_le(&header, 26)
            .ok_or_else(|| invalid_archive(archive_path, "truncated local header name length"))?,
    );
    let extra_len = u64::from(
        u16_le(&header, 28)
            .ok_or_else(|| invalid_archive(archive_path, "truncated local header extra length"))?,
    );
    let data_offset = entry
        .local_header_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(name_len))
        .and_then(|v| v.checked_add(extra_len))
        .ok_or_else(|| invalid_archive(archive_path, "local header data offset overflow"))?;
    file.seek(SeekFrom::Start(data_offset))
        .map_err(|source| VfsError::Io {
            context: format!("seek entry {} in {}", entry.name, archive_path.display()),
            source,
        })?;

    let compressed_len = usize::try_from(entry.compressed_size).map_err(|source| {
        invalid_archive(archive_path, format!("compressed size overflow: {source}"))
    })?;
    let mut raw = vec![0_u8; compressed_len];
    file.read_exact(&mut raw).map_err(|source| VfsError::Io {
        context: format!("read entry {} in {}", entry.name, archive_path.display()),
        source,
    })?;

    match entry.method {
        ZIP_METHOD_STORED => Ok(raw),
        ZIP_METHOD_DEFLATE => {
            let uncompressed_len = usize::try_from(entry.uncompressed_size).map_err(|source| {
                invalid_archive(
                    archive_path,
                    format!("uncompressed size overflow: {source}"),
                )
            })?;
            let mut decoder = DeflateDecoder::new(raw.as_slice());
            let mut out = Vec::with_capacity(uncompressed_len);
            decoder
                .read_to_end(&mut out)
                .map_err(|source| VfsError::Io {
                    context: format!("inflate {} in {}", entry.name, archive_path.display()),
                    source,
                })?;
            Ok(out)
        }
        other => Err(invalid_archive(
            archive_path,
            format!(
                "unsupported ZIP compression method {other} for {}",
                entry.name
            ),
        )),
    }
}
