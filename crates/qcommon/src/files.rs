//! Filesystem helpers ported from `code/qcommon/files.c`.
//!
//! The pure path helpers mirror the C predicates; [`FileSystem`] provides a
//! safe VFS over loose directories and `.pk3` archives with Quake search-path
//! precedence.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use crate::pak::{AssetError, PakSet};

fn c_bytes(s: &[u8]) -> &[u8] {
    match s.iter().position(|&b| b == 0) {
        Some(nul) => &s[..nul],
        None => s,
    }
}

fn c_char_value(byte: u8) -> i32 {
    i32::from(i8::from_ne_bytes([byte]))
}

/// Fold ASCII lowercase and translate `\` / `:` to `/`.
fn compare_char(byte: u8) -> i32 {
    let mut c = c_char_value(byte);
    if byte.is_ascii_lowercase() {
        c -= i32::from(b'a' - b'A');
    }
    if byte == b'\\' || byte == b':' {
        i32::from(b'/')
    } else {
        c
    }
}

/// `FS_FilenameCompare`: returns `true` when paths differ ignoring case and
/// separator style, `false` when equal.
#[must_use]
pub fn filename_compare(s1: &[u8], s2: &[u8]) -> bool {
    let a = c_bytes(s1);
    let b = c_bytes(s2);
    let n = a.len().max(b.len());
    for i in 0..n {
        let c1 = compare_char(a.get(i).copied().unwrap_or(0));
        let c2 = compare_char(b.get(i).copied().unwrap_or(0));
        if c1 != c2 {
            return true;
        }
        if c1 == 0 {
            return false;
        }
    }
    false
}

/// `FS_PathCmp`: case/separator-insensitive ordering (`-1`, `0`, `1`).
#[must_use]
pub fn path_cmp(s1: &[u8], s2: &[u8]) -> i32 {
    let a = c_bytes(s1);
    let b = c_bytes(s2);
    let n = a.len().max(b.len());
    for i in 0..n {
        let c1 = compare_char(a.get(i).copied().unwrap_or(0));
        let c2 = compare_char(b.get(i).copied().unwrap_or(0));
        if c1 < c2 {
            return -1;
        }
        if c1 > c2 {
            return 1;
        }
        if c1 == 0 {
            return 0;
        }
    }
    0
}

/// `FS_IsExt`: checks whether the suffix of `filename` (up to `namelen`) is `ext`.
#[must_use]
pub fn is_ext(filename: &[u8], ext: &[u8], namelen: usize) -> bool {
    let filename = c_bytes(filename);
    let ext = c_bytes(ext);
    if ext.len() > namelen {
        return false;
    }
    let offset = namelen - ext.len();
    let suffix = filename.get(offset..).unwrap_or(&[]);
    suffix.len() == ext.len()
        && suffix
            .iter()
            .zip(ext.iter())
            .all(|(&a, &b)| a.eq_ignore_ascii_case(&b))
}

/// `FS_ConvertPath`: replaces `\` and `:` with `/` in place until NUL.
pub fn convert_path(s: &mut [u8]) {
    for byte in s.iter_mut() {
        if *byte == 0 {
            break;
        }
        if *byte == b'\\' || *byte == b':' {
            *byte = b'/';
        }
    }
}

/// `FS_CheckDirTraversal`: whether the path contains `../` or `..\`.
#[must_use]
pub fn check_dir_traversal(checkdir: &[u8]) -> bool {
    let s = c_bytes(checkdir);
    s.windows(3).any(|w| w == b"../" || w == b"..\\")
}

/// `FS_InvalidGameDir`: `.`, `..`, or any path separator.
#[must_use]
pub fn invalid_game_dir(gamedir: &[u8]) -> bool {
    let s = c_bytes(gamedir);
    s == b"." || s == b".." || s.contains(&b'/') || s.contains(&b'\\')
}

/// `FS_SortFileList`: stable insertion sort using [`path_cmp`].
pub fn sort_file_list(filelist: &mut [Vec<u8>]) {
    let mut sorted: Vec<Vec<u8>> = Vec::with_capacity(filelist.len());
    for item in filelist.iter() {
        let mut pos = sorted.len();
        for (j, existing) in sorted.iter().enumerate() {
            if path_cmp(item, existing) < 0 {
                pos = j;
                break;
            }
        }
        sorted.insert(pos, item.clone());
    }
    for (slot, item) in filelist.iter_mut().zip(sorted) {
        *slot = item;
    }
}

/// `FS_IsDemoExt`; `demo_protocols` corresponds to the C `demo_protocols[]`
/// terminator list (67, 66 in ioq3 common.c) and `legacy_protocol` to
/// `com_legacyprotocol` (68 for standard ioq3).
#[must_use]
pub fn is_demo_ext(
    filename: &[u8],
    protocol: i32,
    legacy_protocol: i32,
    demo_protocols: &[i32],
) -> bool {
    let s = c_bytes(filename);
    let Some(dot) = s.iter().rposition(|&b| b == b'.') else {
        return false;
    };
    let after_dot = &s[dot + 1..];
    if after_dot.len() < 3
        || !after_dot[..3]
            .iter()
            .zip(b"dm_".iter())
            .all(|(&a, &b)| a.eq_ignore_ascii_case(&b))
    {
        return false;
    }
    let rest = &after_dot[3..];
    let parsed = c_atoi(rest);
    if parsed == protocol || parsed == legacy_protocol {
        return true;
    }
    for &candidate in demo_protocols {
        if candidate == 0 {
            break;
        }
        if candidate == parsed {
            return true;
        }
    }
    false
}

fn c_atoi(s: &[u8]) -> i32 {
    let mut i = 0_usize;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if let Some(&sign) = s.get(i)
        && (sign == b'-' || sign == b'+')
    {
        neg = sign == b'-';
        i += 1;
    }
    let mut value = 0_i32;
    while let Some(&digit) = s.get(i) {
        if !digit.is_ascii_digit() {
            break;
        }
        value = value
            .saturating_mul(10)
            .saturating_add(i32::from(digit - b'0'));
        i += 1;
    }
    if neg { value.saturating_neg() } else { value }
}

/// `NUM_ID_PAKS`.
pub const NUM_ID_PAKS: i32 = 9;

/// `FS_idPak`: whether `pak` names `base/pak0`..`base/pak8` below `num_paks`.
#[must_use]
pub fn is_id_pak(pak: &[u8], base: &[u8], num_paks: i32) -> bool {
    let base = c_bytes(base);
    for i in 0..NUM_ID_PAKS {
        let mut candidate = base.to_vec();
        candidate.extend_from_slice(b"/pak");
        candidate.extend_from_slice(i.to_string().as_bytes());
        if !filename_compare(pak, &candidate) {
            return i < num_paks;
        }
    }
    // C loop leaves i == NUM_ID_PAKS when nothing matched and still compares it.
    NUM_ID_PAKS < num_paks
}

/// `FS_FileInPathExists`: whether `testpath` can be opened for reading.
#[must_use]
pub fn file_in_path_exists(testpath: &std::path::Path) -> bool {
    std::fs::File::open(testpath).is_ok()
}

/// Normalize a qpath to a relative `/`-separated path.
///
/// Rejects NUL bytes, absolute paths, drive/colon paths, `..` traversal
/// (including the C `strstr("..")` check used by
/// `FS_CreatePath`/`FS_FOpenFileRead`), and redundant `.`/`/` pieces.
fn normalize_qpath(name: &str) -> Result<String, AssetError> {
    if name.contains('\0') || name.contains(':') || name.starts_with('/') || name.starts_with('\\')
    {
        return Err(AssetError::new(format!("invalid qpath: {name}")));
    }
    if name.contains("..") || check_dir_traversal(name.as_bytes()) {
        return Err(AssetError::new(format!("path traversal rejected: {name}")));
    }
    let mut parts = Vec::new();
    for part in name.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part);
    }
    Ok(parts.join("/"))
}

fn normalize_relative_path(name: &str) -> Result<String, AssetError> {
    if name.is_empty() {
        return Err(AssetError::new("empty qpath"));
    }
    let normalized = normalize_qpath(name)?;
    if normalized.is_empty() {
        return Err(AssetError::new(format!("invalid qpath: {name}")));
    }
    Ok(normalized)
}

fn normalize_list_dir(name: &str) -> Result<String, AssetError> {
    if name.is_empty() {
        return Ok(String::new());
    }
    normalize_qpath(name)
}

/// Match a filename suffix extension case-insensitively; empty matches all.
fn extension_matches(name: &str, ext: &str) -> bool {
    let name = name.as_bytes();
    let ext = ext.as_bytes();
    let Some(start) = name.len().checked_sub(ext.len()) else {
        return false;
    };
    name.get(start..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(ext))
}

fn push_unique(names: &mut Vec<String>, seen: &mut HashSet<String>, name: &str) {
    let key = name.to_ascii_lowercase();
    if seen.insert(key) {
        names.push(name.to_string());
    }
}

#[derive(Debug)]
struct SearchPath {
    dir: PathBuf,
    pak_archives: Range<usize>,
}

/// Safe VFS over search-path directories and their `.pk3` archives.
///
/// Search paths are kept highest priority first. Mirrors ioq3
/// `FS_AddGameDirectory`/`FS_FOpenFileRead`: within one search path loose files
/// in the directory override its `.pk3` archives, later-named `.pk3` files
/// override earlier ones, and higher-priority search paths override lower ones.
/// [`FileSystem::add_search_path`] prepends a new highest-priority path.
#[derive(Debug)]
pub struct FileSystem {
    search_paths: Vec<SearchPath>,
    write_path: PathBuf,
    paks: PakSet,
}

impl FileSystem {
    /// Create a filesystem rooted at `base_dir`.
    ///
    /// The directory becomes the only (highest-priority) search path and the
    /// default write path. Direct `*.pk3` files in it are loaded in sorted
    /// filename order; a missing directory or invalid archive is ignored here
    /// (loose files still work and archives can be added with
    /// [`FileSystem::add_search_path`]).
    #[must_use]
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        let base = base_dir.into();
        let mut fs = Self {
            search_paths: Vec::new(),
            write_path: base.clone(),
            paks: PakSet::empty(),
        };
        fs.add_search_path(base);
        fs
    }

    /// Override the directory used by [`FileSystem::write_file`] and
    /// [`FileSystem::append_file`].
    #[must_use]
    pub fn with_write_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.write_path = path.into();
        self
    }

    /// Add `path` as a new highest-priority search path.
    ///
    /// Mirrors `FS_AddGameDirectory` prepending to `fs_searchpaths`, so a
    /// later-added path overrides earlier ones. Direct `*.pk3` files in `path`
    /// are loaded in sorted filename order (later names override earlier).
    pub fn add_search_path(&mut self, path: impl Into<PathBuf>) {
        let dir = path.into();
        let start = self.paks.archive_count();
        let pak_archives = match self.paks.append_directory(&dir) {
            Ok(range) => range,
            Err(_) => start..start,
        };
        self.search_paths
            .insert(0, SearchPath { dir, pak_archives });
    }

    /// Remove all search paths and loaded archives (the write path is kept).
    pub fn clear_search_paths(&mut self) {
        self.search_paths.clear();
        self.paks = PakSet::empty();
    }

    /// Combined view of all `.pk3` archives loaded from search paths.
    #[must_use]
    pub fn paks(&self) -> &PakSet {
        &self.paks
    }

    /// Whether `name` exists as a loose file or in a `.pk3` archive.
    ///
    /// Invalid qpaths (empty, absolute, colon/drive, or traversal) return
    /// `false`, mirroring `FS_FOpenFileRead` returning not found.
    #[must_use]
    pub fn file_exists(&self, name: &str) -> bool {
        let Ok(rel) = normalize_relative_path(name) else {
            return false;
        };
        for path in &self.search_paths {
            if path.dir.join(&rel).is_file() {
                return true;
            }
            if self
                .paks
                .contains_file_in_range(path.pak_archives.clone(), &rel)
            {
                return true;
            }
        }
        false
    }

    /// Read `name` from the highest-priority search path.
    ///
    /// Within a search path loose directory files are checked before `.pk3`
    /// archives (newest archive first), matching ioq3 `FS_AddGameDirectory`.
    /// Invalid qpaths and missing files return `Ok(None)`.
    ///
    /// # Errors
    ///
    /// Returns an error on loose-file I/O errors or archive decompression
    /// errors.
    pub fn read_file(&self, name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        let Ok(rel) = normalize_relative_path(name) else {
            return Ok(None);
        };
        for path in &self.search_paths {
            let loose = path.dir.join(&rel);
            if loose.is_file() {
                let bytes = fs::read(&loose)
                    .map_err(|e| AssetError::new(format!("read {}: {e}", loose.display())))?;
                return Ok(Some(bytes));
            }
            if let Some(bytes) = self
                .paks
                .read_file_in_range(path.pak_archives.clone(), &rel)?
            {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    fn prepare_write_target(&self, name: &str) -> Result<PathBuf, AssetError> {
        let rel = normalize_relative_path(name)?;
        let rel_path = Path::new(&rel);
        if rel_path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(AssetError::new(format!("invalid qpath: {name}")));
        }
        let base = if self.write_path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            self.write_path.as_path()
        };
        let target = base.join(rel_path);
        let parent = target
            .parent()
            .ok_or_else(|| AssetError::new(format!("invalid qpath: {name}")))?;
        fs::create_dir_all(parent)
            .map_err(|e| AssetError::new(format!("create path {}: {e}", parent.display())))?;
        let canonical_base = fs::canonicalize(base)
            .map_err(|e| AssetError::new(format!("canonicalize {}: {e}", base.display())))?;
        let canonical_parent = fs::canonicalize(parent)
            .map_err(|e| AssetError::new(format!("canonicalize {}: {e}", parent.display())))?;
        if !canonical_parent.starts_with(&canonical_base) {
            return Err(AssetError::new(format!("path escapes write path: {name}")));
        }
        if let Ok(meta) = fs::symlink_metadata(&target)
            && meta.file_type().is_symlink()
        {
            return Err(AssetError::new(format!(
                "refusing to write through symlink: {name}"
            )));
        }
        Ok(target)
    }

    /// Write `data` to `name` under the write path, creating parent directories
    /// and truncating any existing file.
    ///
    /// # Errors
    ///
    /// Returns an error when the path is invalid or escapes the write path, or
    /// on directory-creation or write I/O errors.
    pub fn write_file(&self, name: &str, data: &[u8]) -> Result<(), AssetError> {
        let target = self.prepare_write_target(name)?;
        fs::write(&target, data)
            .map_err(|e| AssetError::new(format!("write {}: {e}", target.display())))
    }

    /// Append `data` to `name` under the write path, creating parent
    /// directories and the file if needed.
    ///
    /// # Errors
    ///
    /// Returns an error when the path is invalid or escapes the write path, or
    /// on directory-creation or write I/O errors.
    pub fn append_file(&self, name: &str, data: &[u8]) -> Result<(), AssetError> {
        let target = self.prepare_write_target(name)?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&target)
            .map_err(|e| AssetError::new(format!("open {}: {e}", target.display())))?;
        file.write_all(data)
            .map_err(|e| AssetError::new(format!("append {}: {e}", target.display())))
    }

    /// List files in directory `dir` matching `ext`, mirroring
    /// `FS_GetFileList`.
    ///
    /// Entries from loose directories and `.pk3` archives across all search
    /// paths are unioned, deduplicated case-insensitively keeping the
    /// highest-priority occurrence, and sorted with [`sort_file_list`]. Returned
    /// names are basenames relative to `dir`; empty `dir` lists root entries and
    /// empty `ext` matches every extension.
    #[must_use]
    pub fn get_file_list(&self, dir: &str, ext: &str) -> Vec<Vec<u8>> {
        let Ok(dir_norm) = normalize_list_dir(dir) else {
            return Vec::new();
        };
        let mut seen: HashSet<String> = HashSet::new();
        let mut names: Vec<String> = Vec::new();
        for path in &self.search_paths {
            let scan_dir = if dir_norm.is_empty() {
                path.dir.clone()
            } else {
                path.dir.join(&dir_norm)
            };
            if let Ok(entries) = fs::read_dir(&scan_dir) {
                for entry in entries.flatten() {
                    let entry_path = entry.path();
                    let Ok(meta) = fs::metadata(&entry_path) else {
                        continue;
                    };
                    if meta.is_dir() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if extension_matches(&name, ext) {
                        push_unique(&mut names, &mut seen, &name);
                    }
                }
            }
            for name in self
                .paks
                .file_list_in_range(path.pak_archives.clone(), &dir_norm, ext)
            {
                push_unique(&mut names, &mut seen, &name);
            }
        }
        let mut list: Vec<Vec<u8>> = names.into_iter().map(String::into_bytes).collect();
        sort_file_list(&mut list);
        list
    }
}

#[cfg(test)]
mod vfs_tests {
    use super::*;
    use crate::pak::test_zip::make_stored_zip;

    fn test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ioq3_vfs_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn list_strings(list: Vec<Vec<u8>>) -> Vec<String> {
        list.into_iter()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .collect()
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "single temp-dir test covers write/read/append/list and path rejection"
    )]
    fn vfs_write_read_append_and_list() {
        let dir = test_dir("write_read");
        let fsys = FileSystem::new(&dir);
        fsys.write_file("nested/dir/file.txt", b"hello")
            .expect("write nested");
        assert_eq!(
            fsys.read_file("nested/dir/file.txt").expect("read nested"),
            Some(b"hello".to_vec()),
            "roundtrip"
        );
        assert!(
            fsys.file_exists("nested/dir/file.txt"),
            "exists after write"
        );
        fsys.write_file("nested\\win.txt", b"win")
            .expect("write backslash path");
        assert_eq!(
            fsys.read_file("nested/win.txt").expect("read win"),
            Some(b"win".to_vec()),
            "backslash normalized"
        );
        fsys.append_file("nested/dir/file.txt", b" world")
            .expect("append nested");
        assert_eq!(
            fsys.read_file("nested/dir/file.txt")
                .expect("read appended"),
            Some(b"hello world".to_vec()),
            "append"
        );
        fsys.write_file("nested/dir/file.txt", b"x")
            .expect("truncate nested");
        assert_eq!(
            fsys.read_file("nested/dir/file.txt")
                .expect("read truncated"),
            Some(b"x".to_vec()),
            "write truncates"
        );

        fsys.write_file("scripts/loose.arena", b"a")
            .expect("write arena");
        fsys.write_file("scripts/ignored.txt", b"t")
            .expect("write txt");
        assert_eq!(
            list_strings(fsys.get_file_list("scripts", ".arena")),
            vec!["loose.arena".to_string()],
            "loose arena list"
        );
        assert_eq!(
            list_strings(fsys.get_file_list("scripts", ".ARENA")),
            vec!["loose.arena".to_string()],
            "extension case-insensitive"
        );
        assert_eq!(
            list_strings(fsys.get_file_list("scripts", "")),
            vec!["ignored.txt".to_string(), "loose.arena".to_string()],
            "empty ext lists all, sorted"
        );
        assert!(
            fsys.get_file_list("", ".arena").is_empty(),
            "root list is non-recursive"
        );
        fsys.write_file("scripts/new.arena", b"n")
            .expect("write new arena");
        assert_eq!(
            list_strings(fsys.get_file_list("scripts", ".arena")),
            vec!["loose.arena".to_string(), "new.arena".to_string()],
            "sorted arena list"
        );

        let escape_name = format!("ioq3_vfs_escape_{}.txt", std::process::id());
        let escape_rel = format!("../{escape_name}");
        let escape_win = format!("..\\{escape_name}");
        let escape_nested = format!("scripts/../{escape_name}");
        for bad in [
            escape_rel.as_str(),
            escape_win.as_str(),
            escape_nested.as_str(),
            "/etc/passwd",
            "C:\\evil.txt",
            "C:/evil.txt",
            "a:b",
            "",
            ".",
        ] {
            assert!(
                fsys.write_file(bad, b"x").is_err(),
                "write must reject {bad:?}"
            );
            assert!(
                fsys.append_file(bad, b"x").is_err(),
                "append must reject {bad:?}"
            );
            assert!(!fsys.file_exists(bad), "exists must reject {bad:?}");
            assert_eq!(
                fsys.read_file(bad).expect("read invalid is not an error"),
                None,
                "read must reject {bad:?}"
            );
        }
        if let Some(parent) = dir.parent() {
            assert!(
                !parent.join(&escape_name).exists(),
                "traversal must not create files outside write path"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vfs_search_path_precedence_write_path_and_clear() {
        let root = test_dir("precedence");
        let base = root.join("base");
        let mid = root.join("mid");
        fs::create_dir_all(&base).expect("create base");
        fs::create_dir_all(&mid).expect("create mid");
        fs::write(base.join("shared.txt"), b"base").expect("write base shared");
        fs::write(mid.join("shared.txt"), b"mid").expect("write mid shared");
        fs::write(base.join("only_base.txt"), b"b").expect("write only base");

        let mut fsys = FileSystem::new(&base);
        assert_eq!(
            fsys.read_file("shared.txt").expect("read base"),
            Some(b"base".to_vec()),
            "base content first"
        );
        fsys.add_search_path(&mid);
        assert_eq!(
            fsys.read_file("shared.txt").expect("read mid"),
            Some(b"mid".to_vec()),
            "added search path has higher priority"
        );
        assert!(
            fsys.file_exists("only_base.txt"),
            "lower priority path kept"
        );
        assert_eq!(
            list_strings(fsys.get_file_list("", ".txt")),
            vec!["only_base.txt".to_string(), "shared.txt".to_string()],
            "union dedup across search paths"
        );

        let other = root.join("write");
        let fsys = fsys.with_write_path(&other);
        fsys.write_file("out/file.bin", b"data")
            .expect("write under override path");
        assert!(other.join("out/file.bin").is_file(), "written to override");
        assert!(
            !base.join("out/file.bin").exists(),
            "not written under base"
        );

        let mut cleared = FileSystem::new(&base);
        cleared.add_search_path(&mid);
        assert!(cleared.file_exists("shared.txt"), "exists before clear");
        cleared.clear_search_paths();
        assert!(!cleared.file_exists("shared.txt"), "cleared search paths");
        assert_eq!(
            cleared.read_file("shared.txt").expect("read cleared"),
            None,
            "read after clear"
        );
        assert_eq!(cleared.paks().archive_count(), 0, "paks cleared");
        assert!(
            cleared.get_file_list("", "").is_empty(),
            "list after clear empty"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn vfs_pak_precedence_and_loose_override() {
        let root = test_dir("pk3");
        let base = root.join("base");
        fs::create_dir_all(&base).expect("create base");
        let pak0 = make_stored_zip(&[("scripts/arena.arena", b"pak0"), ("shared.txt", b"pak0")]);
        let pak1 = make_stored_zip(&[
            ("scripts/arena.arena", b"pak1"),
            ("scripts/sub/nested.arena", b"nested"),
            ("scripts/", b""),
        ]);
        fs::write(base.join("pak0.pk3"), pak0).expect("write pak0");
        fs::write(base.join("pak1.pk3"), pak1).expect("write pak1");

        let fsys = FileSystem::new(&base);
        assert_eq!(fsys.paks().archive_count(), 2, "two paks loaded");
        assert_eq!(
            fsys.paks().archive_names(),
            vec!["pak0.pk3".to_string(), "pak1.pk3".to_string()],
            "pak names"
        );
        assert_eq!(
            fsys.read_file("scripts/arena.arena")
                .expect("read pak arena"),
            Some(b"pak1".to_vec()),
            "latest pak wins"
        );
        assert!(
            fsys.file_exists("SCRIPTS/ARENA.ARENA"),
            "pak lookup case-insensitive"
        );
        assert_eq!(
            list_strings(fsys.get_file_list("scripts", ".arena")),
            vec!["arena.arena".to_string()],
            "pak list basename excludes nested"
        );
        assert_eq!(
            fsys.read_file("missing.txt").expect("read missing"),
            None,
            "missing returns none"
        );

        fs::create_dir_all(base.join("scripts")).expect("create loose scripts");
        fs::write(base.join("scripts/arena.arena"), b"loose").expect("write loose");
        assert_eq!(
            fsys.read_file("scripts/arena.arena").expect("read loose"),
            Some(b"loose".to_vec()),
            "loose file overrides pak within search path"
        );
        assert_eq!(
            list_strings(fsys.get_file_list("scripts", ".arena")),
            vec!["arena.arena".to_string()],
            "list dedups loose and pak"
        );
        assert_eq!(
            fsys.paks()
                .read_file("scripts/arena.arena")
                .expect("read pak"),
            Some(b"pak1".to_vec()),
            "PakSet itself still reads archive"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn asset_filesystem_reads_and_lists() {
        let base = Path::new(crate::pak::DEFAULT_BASEDIR);
        if !base.is_dir() {
            return;
        }
        let fsys = FileSystem::new(base);
        assert!(fsys.paks().archive_count() >= 10, "asset paks loaded");
        let arenas_txt = fsys
            .read_file("scripts/arenas.txt")
            .expect("read asset arenas.txt");
        assert!(
            arenas_txt.is_some_and(|bytes| !bytes.is_empty()),
            "asset arenas.txt nonempty"
        );
        assert!(
            fsys.file_exists("SCRIPTS/ARENAS.TXT"),
            "asset case-insensitive"
        );
        assert!(
            fsys.paks().contains_file("scripts/arenas.txt"),
            "PakSet contains asset"
        );
        let arenas = list_strings(fsys.get_file_list("scripts", ".arena"));
        assert!(
            arenas.contains(&"q3tourney6_ctf.arena".to_string()),
            "expected q3tourney6_ctf.arena in {arenas:?}"
        );
        assert!(
            arenas.contains(&"promaps.arena".to_string()),
            "expected promaps.arena in {arenas:?}"
        );
        assert!(
            arenas.iter().all(|name| !name.contains('/')),
            "arena list basenames"
        );
        let shaders = list_strings(fsys.get_file_list("scripts", ".shader"));
        assert!(
            shaders.contains(&"gfx.shader".to_string()),
            "expected gfx.shader in list"
        );
        let shaders_upper = list_strings(fsys.get_file_list("SCRIPTS/", ".SHADER"));
        assert_eq!(shaders_upper, shaders, "asset dir/ext case-insensitive");
        let mut sorted = shaders.clone();
        sorted.sort_by(|a, b| path_cmp(a.as_bytes(), b.as_bytes()).cmp(&0));
        assert_eq!(shaders, sorted, "asset list sorted");
    }
}
