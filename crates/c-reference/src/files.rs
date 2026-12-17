//! Safe wrappers around pure helpers in C `files.c`.
use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    fn ref_files_filename_compare(s1: *const c_char, s2: *const c_char) -> c_int;
    fn ref_files_path_cmp(s1: *const c_char, s2: *const c_char) -> c_int;
    fn ref_files_is_ext(filename: *const c_char, ext: *const c_char, namelen: c_int) -> c_int;
    fn ref_files_convert_path(s: *mut c_char);
    fn ref_files_check_dir_traversal(s: *const c_char) -> c_int;
    fn ref_files_invalid_game_dir(s: *const c_char) -> c_int;
    fn ref_files_set_protocols(p: c_int, legacy: c_int);
    fn ref_files_file_in_path_exists(testpath: *const c_char) -> c_int;
    fn ref_files_id_pak(pak: *const c_char, base: *const c_char, num_paks: c_int) -> c_int;
    fn ref_files_is_demo_ext(filename: *const c_char, namelen: c_int) -> c_int;
    fn ref_files_sort_list(
        items: *const *const c_char,
        count: c_int,
        out: *mut c_char,
        outcap: c_int,
        lengths: *mut c_int,
    );
}

fn cs(b: &[u8]) -> CString {
    let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
    CString::new(&b[..end]).unwrap_or_default()
}

/// Wrapper around C `FS_FilenameCompare`.
#[must_use]
pub fn filename_compare(s1: &[u8], s2: &[u8]) -> bool {
    let a = cs(s1);
    let b = cs(s2);
    // SAFETY: both pointers are valid NUL-terminated strings.
    unsafe { ref_files_filename_compare(a.as_ptr(), b.as_ptr()) != 0 }
}

/// Wrapper around C `FS_PathCmp`.
#[must_use]
pub fn path_cmp(s1: &[u8], s2: &[u8]) -> i32 {
    let a = cs(s1);
    let b = cs(s2);
    // SAFETY: both pointers are valid NUL-terminated strings.
    unsafe { ref_files_path_cmp(a.as_ptr(), b.as_ptr()) }
}

/// Wrapper around C `FS_IsExt`.
#[must_use]
pub fn is_ext(filename: &[u8], ext: &[u8], namelen: usize) -> bool {
    let f = cs(filename);
    let e = cs(ext);
    // SAFETY: both pointers are valid NUL-terminated strings; namelen is an int.
    unsafe {
        ref_files_is_ext(
            f.as_ptr(),
            e.as_ptr(),
            c_int::try_from(namelen).unwrap_or(c_int::MAX),
        ) != 0
    }
}

/// Wrapper around C `FS_ConvertPath`.
#[must_use]
pub fn convert_path(s: &[u8]) -> Vec<u8> {
    let mut buf = s.to_vec();
    buf.push(0);
    // SAFETY: buf is NUL-terminated and writable for its full length.
    unsafe { ref_files_convert_path(buf.as_mut_ptr().cast::<c_char>()) };
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf.truncate(end);
    buf
}

/// Wrapper around C `FS_CheckDirTraversal`.
#[must_use]
pub fn check_dir_traversal(s: &[u8]) -> bool {
    let a = cs(s);
    // SAFETY: a is a valid NUL-terminated string.
    unsafe { ref_files_check_dir_traversal(a.as_ptr()) != 0 }
}

/// Wrapper around C `FS_InvalidGameDir`.
#[must_use]
pub fn invalid_game_dir(s: &[u8]) -> bool {
    let a = cs(s);
    // SAFETY: a is a valid NUL-terminated string.
    unsafe { ref_files_invalid_game_dir(a.as_ptr()) != 0 }
}

/// Wrapper around C `FS_SortFileList`.
#[must_use]
pub fn sort_file_list(items: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let strings: Vec<CString> = items.iter().map(|item| cs(item)).collect();
    let ptrs: Vec<*const c_char> = strings.iter().map(|s| s.as_ptr()).collect();
    let mut out = [0_u8; 8192];
    let mut lengths = vec![0_i32; strings.len()];
    // SAFETY: all pointers reference valid arrays for the call; strings stay alive.
    unsafe {
        ref_files_sort_list(
            ptrs.as_ptr(),
            c_int::try_from(strings.len()).unwrap_or(0),
            out.as_mut_ptr().cast::<c_char>(),
            8192,
            lengths.as_mut_ptr(),
        );
    }
    let mut result = Vec::with_capacity(items.len());
    let mut pos = 0_usize;
    for len in lengths {
        let n = usize::try_from(len).unwrap_or(0);
        result.push(out[pos..pos + n].to_vec());
        pos += n;
    }
    result
}

/// Wrapper around C `FS_IsDemoExt`; sets C `com_protocol` first.
#[must_use]
pub fn is_demo_ext(filename: &[u8], namelen: usize, protocol: i32, legacy_protocol: i32) -> bool {
    let f = cs(filename);
    // SAFETY: protocol setters only write two static cvar integer fields.
    unsafe { ref_files_set_protocols(protocol, legacy_protocol) };
    // SAFETY: f is a valid NUL-terminated string for the duration of the call.
    unsafe {
        ref_files_is_demo_ext(f.as_ptr(), c_int::try_from(namelen).unwrap_or(c_int::MAX)) != 0
    }
}

/// Wrapper around C `FS_idPak`.
#[must_use]
pub fn id_pak(pak: &[u8], base: &[u8], num_paks: i32) -> bool {
    let p = cs(pak);
    let b = cs(base);
    // SAFETY: both pointers are valid NUL-terminated strings for the call.
    unsafe { ref_files_id_pak(p.as_ptr(), b.as_ptr(), num_paks) != 0 }
}

/// Wrapper around C `FS_FileInPathExists`.
#[must_use]
pub fn file_in_path_exists(path: &[u8]) -> bool {
    let p = cs(path);
    // SAFETY: p is a valid NUL-terminated string for the call.
    unsafe { ref_files_file_in_path_exists(p.as_ptr()) != 0 }
}
