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
