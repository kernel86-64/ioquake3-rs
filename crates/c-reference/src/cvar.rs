//! Safe wrappers around the C `cvar.c` reference.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "test-only C reference FFI wrappers; pointers come from valid Rust buffers"
)]

use std::ffi::{CString, c_char};

unsafe extern "C" {
    fn ref_cvar_reset_all();
    fn ref_cvar_get(name: *const c_char, value: *const c_char, flags: i32);
    fn ref_cvar_set(name: *const c_char, value: *const c_char);
    fn ref_cvar_set2(name: *const c_char, value: *const c_char, force: i32) -> i32;
    fn ref_cvar_set_latched(name: *const c_char, value: *const c_char);
    fn ref_cvar_set_value(name: *const c_char, value: f32);
    fn ref_cvar_set_value_safe(name: *const c_char, value: f32);
    fn ref_cvar_reset(name: *const c_char);
    fn ref_cvar_force_reset(name: *const c_char);
    fn ref_cvar_set_cheat_state();
    fn ref_cvar_restart(unset_vm: i32);
    fn ref_cvar_flags(name: *const c_char) -> i32;
    fn ref_cvar_value(name: *const c_char) -> f32;
    fn ref_cvar_integer(name: *const c_char) -> i32;
    fn ref_cvar_string(name: *const c_char, out: *mut c_char, cap: i32);
    fn ref_cvar_find(name: *const c_char) -> i32;
    fn ref_cvar_reset_string(name: *const c_char, out: *mut c_char, cap: i32);
    fn ref_cvar_latched_string(name: *const c_char, out: *mut c_char, cap: i32);
    fn ref_cvar_mod_count(name: *const c_char) -> i32;
    fn ref_cvar_unset(name: *const c_char);
    fn ref_cvar_modified_flags() -> i32;
    fn ref_cvar_count() -> i32;
    fn ref_cvar_set_description(name: *const c_char, desc: *const c_char);
    fn ref_cvar_check_range(name: *const c_char, min: f32, max: f32, integral: i32);
    fn ref_cvar_description(name: *const c_char, out: *mut c_char, cap: i32);
    fn ref_cvar_info_string(bit: i32, out: *mut c_char, cap: i32);
    fn ref_cvar_info_string_big(bit: i32, out: *mut c_char, cap: i32);
    fn ref_cvar_list_names(out: *mut c_char, cap: i32);
}

fn cs(b: &[u8]) -> CString {
    CString::new(b).unwrap_or_default()
}
fn get_out(f: unsafe extern "C" fn(*const c_char, *mut c_char, i32), name: &[u8]) -> Vec<u8> {
    let c = cs(name);
    let mut out = vec![0_i8; 131_072];
    unsafe { f(c.as_ptr(), out.as_mut_ptr(), 131_072) };
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}
fn get_out_int(f: unsafe extern "C" fn(i32, *mut c_char, i32), bit: i32) -> Vec<u8> {
    let mut out = vec![0_i8; 131_072];
    unsafe { f(bit, out.as_mut_ptr(), 131_072) };
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}
pub fn reset_all() {
    unsafe { ref_cvar_reset_all() };
}
pub fn get(name: &[u8], value: &[u8], flags: i32) {
    let n = cs(name);
    let v = cs(value);
    unsafe { ref_cvar_get(n.as_ptr(), v.as_ptr(), flags) };
}
pub fn set(name: &[u8], value: &[u8]) {
    let n = cs(name);
    let v = cs(value);
    unsafe { ref_cvar_set(n.as_ptr(), v.as_ptr()) };
}
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the C force flag in this test wrapper"
)]
pub fn set2(name: &[u8], value: &[u8], force: bool) -> bool {
    let n = cs(name);
    let v = cs(value);
    unsafe { ref_cvar_set2(n.as_ptr(), v.as_ptr(), i32::from(force)) != 0 }
}
pub fn set_latched(name: &[u8], value: &[u8]) {
    let n = cs(name);
    let v = cs(value);
    unsafe { ref_cvar_set_latched(n.as_ptr(), v.as_ptr()) };
}
pub fn set_value(name: &[u8], value: f32) {
    let n = cs(name);
    unsafe { ref_cvar_set_value(n.as_ptr(), value) };
}
pub fn set_value_safe(name: &[u8], value: f32) {
    let n = cs(name);
    unsafe { ref_cvar_set_value_safe(n.as_ptr(), value) };
}
pub fn reset(name: &[u8]) {
    let n = cs(name);
    unsafe { ref_cvar_reset(n.as_ptr()) };
}
pub fn force_reset(name: &[u8]) {
    let n = cs(name);
    unsafe { ref_cvar_force_reset(n.as_ptr()) };
}
pub fn set_cheat_state() {
    unsafe { ref_cvar_set_cheat_state() };
}
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the C unsetVM flag in this test wrapper"
)]
pub fn restart(unset_vm: bool) {
    unsafe { ref_cvar_restart(i32::from(unset_vm)) };
}
pub fn flags(name: &[u8]) -> i32 {
    let n = cs(name);
    unsafe { ref_cvar_flags(n.as_ptr()) }
}
pub fn value(name: &[u8]) -> f32 {
    let n = cs(name);
    unsafe { ref_cvar_value(n.as_ptr()) }
}
pub fn integer(name: &[u8]) -> i32 {
    let n = cs(name);
    unsafe { ref_cvar_integer(n.as_ptr()) }
}
pub fn string(name: &[u8]) -> Vec<u8> {
    get_out(ref_cvar_string, name)
}
pub fn find(name: &[u8]) -> bool {
    let n = cs(name);
    unsafe { ref_cvar_find(n.as_ptr()) != 0 }
}
pub fn reset_string(name: &[u8]) -> Vec<u8> {
    get_out(ref_cvar_reset_string, name)
}
pub fn latched_string(name: &[u8]) -> Vec<u8> {
    get_out(ref_cvar_latched_string, name)
}
pub fn mod_count(name: &[u8]) -> i32 {
    let n = cs(name);
    unsafe { ref_cvar_mod_count(n.as_ptr()) }
}
pub fn unset(name: &[u8]) {
    let n = cs(name);
    unsafe { ref_cvar_unset(n.as_ptr()) };
}
pub fn modified_flags() -> i32 {
    unsafe { ref_cvar_modified_flags() }
}
pub fn count() -> i32 {
    unsafe { ref_cvar_count() }
}
pub fn set_description(name: &[u8], desc: &[u8]) {
    let n = cs(name);
    let d = cs(desc);
    unsafe { ref_cvar_set_description(n.as_ptr(), d.as_ptr()) };
}
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the C integral flag in this test wrapper"
)]
pub fn check_range(name: &[u8], min: f32, max: f32, integral: bool) {
    let n = cs(name);
    unsafe { ref_cvar_check_range(n.as_ptr(), min, max, i32::from(integral)) };
}
pub fn description(name: &[u8]) -> Vec<u8> {
    get_out(ref_cvar_description, name)
}
pub fn info_string(bit: i32) -> Vec<u8> {
    get_out_int(ref_cvar_info_string, bit)
}
pub fn info_string_big(bit: i32) -> Vec<u8> {
    get_out_int(ref_cvar_info_string_big, bit)
}
pub fn ordered_names() -> Vec<Vec<u8>> {
    let mut out = vec![0_i8; 131_072];
    unsafe { ref_cvar_list_names(out.as_mut_ptr(), 131_072) };
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end]
        .split(|&b| b == b'\n')
        .filter(|s| !s.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}
