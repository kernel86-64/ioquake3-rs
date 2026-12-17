//! Safe wrappers around pure helpers in C `files.c`.
use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    fn ref_files_filename_compare(s1: *const c_char, s2: *const c_char) -> c_int;
    fn ref_files_path_cmp(s1: *const c_char, s2: *const c_char) -> c_int;
    fn ref_files_is_ext(filename: *const c_char, ext: *const c_char, namelen: c_int) -> c_int;
    fn ref_files_convert_path(s: *mut c_char);
    fn ref_files_check_dir_traversal(s: *const c_char) -> c_int;
    fn ref_files_invalid_game_dir(s: *const c_char) -> c_int;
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
