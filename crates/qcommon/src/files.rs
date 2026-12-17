//! Pure helpers from `code/qcommon/files.c` (path/file name handling).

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
