//! Safe wrappers around C `Com_Filter`/`Com_FilterPath`/`Com_StringContains`.
#![expect(
    clippy::fn_params_excessive_bools,
    reason = "test wrappers mirror the C casesensitive flag"
)]

use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    fn ref_common_filter(filter: *const c_char, name: *const c_char, casesensitive: c_int)
    -> c_int;
    fn ref_common_filter_path(
        filter: *const c_char,
        name: *const c_char,
        casesensitive: c_int,
    ) -> c_int;
    fn ref_common_string_contains(
        str1: *const c_char,
        str2: *const c_char,
        casesensitive: c_int,
    ) -> c_int;
}

fn cs(b: &[u8]) -> CString {
    let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
    CString::new(&b[..end]).unwrap_or_default()
}

/// Wrapper around C `Com_Filter`.
#[must_use]
pub fn filter(filter: &[u8], name: &[u8], casesensitive: bool) -> bool {
    let f = cs(filter);
    let n = cs(name);
    // SAFETY: both pointers are valid NUL-terminated strings.
    unsafe { ref_common_filter(f.as_ptr(), n.as_ptr(), c_int::from(casesensitive)) != 0 }
}

/// Wrapper around C `Com_FilterPath`.
#[must_use]
pub fn filter_path(filter: &[u8], name: &[u8], casesensitive: bool) -> bool {
    let f = cs(filter);
    let n = cs(name);
    // SAFETY: both pointers are valid NUL-terminated strings.
    unsafe { ref_common_filter_path(f.as_ptr(), n.as_ptr(), c_int::from(casesensitive)) != 0 }
}

/// Wrapper around C `Com_StringContains` returning matched byte offset or None.
#[must_use]
pub fn string_contains(str1: &[u8], str2: &[u8], casesensitive: bool) -> Option<usize> {
    let a = cs(str1);
    let b = cs(str2);
    // SAFETY: both pointers are valid NUL-terminated strings.
    let off =
        unsafe { ref_common_string_contains(a.as_ptr(), b.as_ptr(), c_int::from(casesensitive)) };
    usize::try_from(off).ok()
}
