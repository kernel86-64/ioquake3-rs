//! Safe wrappers around the C `cmd.c` reference.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "test-only C reference FFI wrappers; all pointers are valid borrowed buffers"
)]

use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    fn ref_cmd_reset();
    fn ref_cmd_register_test(name: *const c_char);
    fn ref_cmd_remove(name: *const c_char);
    fn ref_cmd_add_null(name: *const c_char);
    fn ref_cmd_remove_safe(name: *const c_char);
    fn ref_cmd_find(name: *const c_char) -> c_int;
    fn ref_cmd_add_text(text: *const c_char);
    fn ref_cmd_insert_text(text: *const c_char);
    fn ref_cmd_execute();
    fn ref_cmd_execute_string(text: *const c_char);
    fn ref_cmd_buffer_size() -> c_int;
    fn ref_cmd_buffer_copy(out: *mut c_char, cap: c_int);
    fn ref_cmd_set_cursize(n: c_int);
    fn ref_cmd_wait_get() -> c_int;
    fn ref_cmd_wait_set(v: c_int);
    fn ref_cmd_tokenize(text: *const c_char, ignore_quotes: c_int);
    fn ref_cmd_argc() -> c_int;
    fn ref_cmd_argv(arg: c_int, out: *mut c_char, cap: c_int);
    fn ref_cmd_args(out: *mut c_char, cap: c_int);
    fn ref_cmd_args_from(arg: c_int, out: *mut c_char, cap: c_int);
    fn ref_cmd_argv_buffer(arg: c_int, out: *mut c_char, cap: c_int);
    fn ref_cmd_args_buffer(out: *mut c_char, cap: c_int);
    fn ref_cmd_cmd(out: *mut c_char, cap: c_int);
    fn ref_cmd_args_sanitize();
    fn ref_cmd_log(out: *mut c_char, cap: c_int);
    fn ref_cmd_log_clear();
    fn ref_cmd_wait_f();
}

fn cs(b: &[u8]) -> CString {
    CString::new(b).unwrap_or_default()
}

fn out_string(f: unsafe extern "C" fn(*mut c_char, c_int)) -> Vec<u8> {
    let mut out = vec![0_i8; 131_072];
    unsafe { f(out.as_mut_ptr(), 131_072) };
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}

pub fn reset() {
    unsafe { ref_cmd_reset() };
}
pub fn register_test(name: &[u8]) {
    let c = cs(name);
    unsafe { ref_cmd_register_test(c.as_ptr()) };
}
pub fn remove(name: &[u8]) {
    let c = cs(name);
    unsafe { ref_cmd_remove(c.as_ptr()) };
}
pub fn find(name: &[u8]) -> bool {
    let c = cs(name);
    unsafe { ref_cmd_find(c.as_ptr()) != 0 }
}
pub fn add_text(text: &[u8]) {
    let c = cs(text);
    unsafe { ref_cmd_add_text(c.as_ptr()) };
}
pub fn insert_text(text: &[u8]) {
    let c = cs(text);
    unsafe { ref_cmd_insert_text(c.as_ptr()) };
}
pub fn execute() {
    unsafe { ref_cmd_execute() };
}
pub fn execute_string(text: &[u8]) {
    let c = cs(text);
    unsafe { ref_cmd_execute_string(c.as_ptr()) };
}
pub fn buffer_size() -> usize {
    usize::try_from(unsafe { ref_cmd_buffer_size() }).unwrap_or(0)
}
pub fn buffer() -> Vec<u8> {
    let mut out = vec![0_i8; 131_072];
    unsafe { ref_cmd_buffer_copy(out.as_mut_ptr(), 131_072) };
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}
pub fn set_cursize(n: usize) {
    unsafe { ref_cmd_set_cursize(c_int::try_from(n).unwrap_or(0)) };
}
pub fn wait() -> i32 {
    unsafe { ref_cmd_wait_get() }
}
pub fn set_wait(v: i32) {
    unsafe { ref_cmd_wait_set(v) };
}
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the C ignoreQuotes flag in this test wrapper"
)]
pub fn tokenize(text: &[u8], ignore_quotes: bool) {
    let c = cs(text);
    unsafe { ref_cmd_tokenize(c.as_ptr(), c_int::from(ignore_quotes)) };
}
pub fn argc() -> i32 {
    unsafe { ref_cmd_argc() }
}
pub fn argv(arg: i32) -> Vec<u8> {
    let mut out = vec![0_i8; 8192];
    unsafe { ref_cmd_argv(arg, out.as_mut_ptr(), 8192) };
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}
pub fn args() -> Vec<u8> {
    out_string(ref_cmd_args)
}
pub fn args_from(arg: i32) -> Vec<u8> {
    let mut out = vec![0_i8; 131_072];
    unsafe { ref_cmd_args_from(arg, out.as_mut_ptr(), 131_072) };
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}
pub fn cmd_cmd() -> Vec<u8> {
    out_string(ref_cmd_cmd)
}
pub fn args_sanitize() {
    unsafe { ref_cmd_args_sanitize() };
}
pub fn log() -> Vec<u8> {
    out_string(ref_cmd_log)
}
pub fn log_clear() {
    unsafe { ref_cmd_log_clear() };
}
pub fn wait_f() {
    unsafe { ref_cmd_wait_f() };
}

/// Wrapper around C `Cmd_ArgvBuffer`.
pub fn argv_buffer(arg: i32, dest: &mut [u8]) {
    let cap = c_int::try_from(dest.len()).unwrap_or(0);
    // SAFETY: dest is writable for cap bytes and C NUL-terminates it.
    unsafe { ref_cmd_argv_buffer(arg, dest.as_mut_ptr().cast::<c_char>(), cap) };
}

/// Wrapper around C `Cmd_ArgsBuffer`.
pub fn args_buffer(dest: &mut [u8]) {
    let cap = c_int::try_from(dest.len()).unwrap_or(0);
    // SAFETY: dest is writable for cap bytes and C NUL-terminates it.
    unsafe { ref_cmd_args_buffer(dest.as_mut_ptr().cast::<c_char>(), cap) };
}

/// Wrapper around C `Cmd_AddCommand(name, NULL)`.
pub fn add_null(name: &[u8]) {
    let c = cs(name);
    // SAFETY: c is a valid NUL-terminated string.
    unsafe { ref_cmd_add_null(c.as_ptr()) };
}

/// Wrapper around C `Cmd_RemoveCommandSafe` (only call for NULL-handler commands).
pub fn remove_safe(name: &[u8]) {
    let c = cs(name);
    // SAFETY: c is a valid NUL-terminated string.
    unsafe { ref_cmd_remove_safe(c.as_ptr()) };
}
