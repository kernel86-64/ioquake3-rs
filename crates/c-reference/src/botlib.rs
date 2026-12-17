//! Safe wrappers around the C botlib leaf reference (`l_crc.c`, `l_libvar.c`).
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "test-only C reference FFI wrappers; pointers come from valid Rust buffers"
)]

use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    fn ref_crc_init(c: *mut u16);
    fn ref_crc_process_byte(c: *mut u16, d: u8);
    fn ref_crc_value(c: u16) -> u16;
    fn ref_crc_process_string(d: *const u8, len: i32) -> u16;
    fn ref_crc_continue(c: *mut u16, d: *const c_char, len: i32);
    fn ref_libvar_clear();
    fn ref_libvar_string_value(s: *const c_char) -> f32;
    fn ref_libvar(name: *const c_char, value: *const c_char);
    fn ref_libvar_set(name: *const c_char, value: *const c_char);
    fn ref_libvar_get_string(name: *const c_char, out: *mut c_char, cap: i32);
    fn ref_libvar_get_value(name: *const c_char) -> f32;
    fn ref_libvar_value(name: *const c_char, value: *const c_char) -> f32;
    fn ref_libvar_exists(name: *const c_char) -> i32;
    fn ref_libvar_changed(name: *const c_char) -> i32;
    fn ref_libvar_set_not_modified(name: *const c_char);
    fn ref_genetic_selection(numranks: c_int, rankings: *const f32) -> c_int;
    fn ref_genetic_parents_and_child(
        numranks: c_int,
        ranks: *const f32,
        p1: *mut c_int,
        p2: *mut c_int,
        child: *mut c_int,
    ) -> c_int;
}
fn cs(v: &[u8]) -> CString {
    CString::new(v).unwrap_or_default()
}
pub fn crc_init() -> u16 {
    let mut c = 0_u16;
    unsafe { ref_crc_init(&raw mut c) };
    c
}
pub fn crc_process_byte(c: u16, d: u8) -> u16 {
    let mut v = c;
    unsafe { ref_crc_process_byte(&raw mut v, d) };
    v
}
pub fn crc_value(c: u16) -> u16 {
    unsafe { ref_crc_value(c) }
}
pub fn crc_process_string(d: &[u8]) -> u16 {
    let len = i32::try_from(d.len()).unwrap_or(i32::MAX);
    unsafe { ref_crc_process_string(d.as_ptr(), len) }
}
pub fn crc_continue(c: u16, d: &[u8]) -> u16 {
    let mut v = c;
    let cstr = cs(d);
    unsafe {
        ref_crc_continue(
            &raw mut v,
            cstr.as_ptr(),
            i32::try_from(d.len()).unwrap_or(i32::MAX),
        );
    };
    v
}
pub fn libvar_clear() {
    unsafe { ref_libvar_clear() };
}
pub fn libvar_string_value(s: &[u8]) -> f32 {
    let c = cs(s);
    unsafe { ref_libvar_string_value(c.as_ptr()) }
}
pub fn libvar(name: &[u8], value: &[u8]) {
    let n = cs(name);
    let v = cs(value);
    unsafe { ref_libvar(n.as_ptr(), v.as_ptr()) };
}
pub fn libvar_set(name: &[u8], value: &[u8]) {
    let n = cs(name);
    let v = cs(value);
    unsafe { ref_libvar_set(n.as_ptr(), v.as_ptr()) };
}
pub fn libvar_get_string(name: &[u8]) -> Vec<u8> {
    let n = cs(name);
    let mut out = vec![0_i8; 8192];
    unsafe { ref_libvar_get_string(n.as_ptr(), out.as_mut_ptr(), 8192) };
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}
pub fn libvar_get_value(name: &[u8]) -> f32 {
    let n = cs(name);
    unsafe { ref_libvar_get_value(n.as_ptr()) }
}
pub fn libvar_value(name: &[u8], value: &[u8]) -> f32 {
    let n = cs(name);
    let v = cs(value);
    unsafe { ref_libvar_value(n.as_ptr(), v.as_ptr()) }
}
pub fn libvar_exists(name: &[u8]) -> bool {
    let n = cs(name);
    unsafe { ref_libvar_exists(n.as_ptr()) != 0 }
}
pub fn libvar_changed(name: &[u8]) -> bool {
    let n = cs(name);
    unsafe { ref_libvar_changed(n.as_ptr()) != 0 }
}
pub fn libvar_set_not_modified(name: &[u8]) {
    let n = cs(name);
    unsafe { ref_libvar_set_not_modified(n.as_ptr()) };
}

/// Wrapper around C `GeneticSelection` (deterministic sum > 0 paths).
#[must_use]
pub fn genetic_selection(rankings: &[f32]) -> i32 {
    // SAFETY: rankings has numranks readable floats; C copies them to a local array.
    unsafe {
        ref_genetic_selection(
            i32::try_from(rankings.len()).unwrap_or(0),
            rankings.as_ptr(),
        )
    }
}

/// Wrapper around C `GeneticParentsAndChildSelection` returning indices.
#[must_use]
pub fn genetic_parents_and_child(ranks: &[f32]) -> Option<(usize, usize, usize)> {
    let mut p1 = 0_i32;
    let mut p2 = 0_i32;
    let mut child = 0_i32;
    // SAFETY: all pointers are valid for the call; C copies input ranks.
    let ok = unsafe {
        ref_genetic_parents_and_child(
            i32::try_from(ranks.len()).unwrap_or(0),
            ranks.as_ptr(),
            &raw mut p1,
            &raw mut p2,
            &raw mut child,
        )
    };
    if ok == 1 {
        Some((
            usize::try_from(p1).unwrap_or(0),
            usize::try_from(p2).unwrap_or(0),
            usize::try_from(child).unwrap_or(0),
        ))
    } else {
        None
    }
}
