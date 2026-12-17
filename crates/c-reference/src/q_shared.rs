//! Safe wrappers around the C `q_shared.c` reference functions.
#![expect(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block,
    clippy::fn_params_excessive_bools,
    clippy::needless_pass_by_value,
    reason = "test-only C reference FFI wrappers; every pointer comes from a borrowed Rust slice or CString and the C contract lives in q_shared_ref.c"
)]

use std::ffi::{CString, c_char, c_int};
use std::ptr;

unsafe extern "C" {
    fn ref_shared_is_color_string(p: *const c_char) -> c_int;
    fn ref_shared_clamp(min: f32, max: f32, value: f32) -> f32;
    fn ref_shared_skip_path(path: *const c_char, out: *mut c_char, cap: c_int) -> c_int;
    fn ref_shared_get_extension(name: *const c_char, out: *mut c_char, cap: c_int) -> c_int;
    fn ref_shared_strip_extension(input: *const c_char, out: *mut c_char, destsize: c_int);
    fn ref_shared_compare_extension(input: *const c_char, ext: *const c_char) -> c_int;
    fn ref_shared_default_extension(path: *mut c_char, maxsize: c_int, ext: *const c_char);
    fn ref_shared_copy_short_swap(dest: *mut u8, src: *const u8);
    fn ref_shared_copy_long_swap(dest: *mut u8, src: *const u8);
    fn ref_shared_short_swap(l: c_int) -> c_int;
    fn ref_shared_short_no_swap(l: c_int) -> c_int;
    fn ref_shared_long_swap(l: c_int) -> c_int;
    fn ref_shared_long_no_swap(l: c_int) -> c_int;
    fn ref_shared_long64_swap(input: *const u8, out: *mut u8);
    fn ref_shared_long64_no_swap(input: *const u8, out: *mut u8);
    fn ref_shared_float_swap(f: f32) -> f32;
    fn ref_shared_float_no_swap(f: f32) -> f32;
    fn ref_shared_isprint(c: c_int) -> c_int;
    fn ref_shared_islower(c: c_int) -> c_int;
    fn ref_shared_isupper(c: c_int) -> c_int;
    fn ref_shared_isalpha(c: c_int) -> c_int;
    fn ref_shared_isanumber(s: *const c_char) -> c_int;
    fn ref_shared_isintegral(f: f32) -> c_int;
    fn ref_shared_stricmpn(s1: *const c_char, s2: *const c_char, n: c_int) -> c_int;
    fn ref_shared_strncmp(s1: *const c_char, s2: *const c_char, n: c_int) -> c_int;
    fn ref_shared_stricmp(s1: *const c_char, s2: *const c_char) -> c_int;
    fn ref_shared_strlwr(s: *mut c_char);
    fn ref_shared_strupr(s: *mut c_char);
    fn ref_shared_stristr(s: *const c_char, find: *const c_char) -> c_int;
    fn ref_shared_strncpyz(dest: *mut c_char, destsize: c_int, src: *const c_char);
    fn ref_shared_strcat(dest: *mut c_char, size: c_int, src: *const c_char);
    fn ref_shared_print_strlen(s: *const c_char) -> c_int;
    fn ref_shared_clean_str(s: *mut c_char);
    fn ref_shared_count_char(s: *const c_char, c: c_int) -> c_int;
    fn ref_shared_truncate_long_string(buf: *mut c_char, s: *const c_char);
    fn ref_shared_hex_str_to_int(s: *const c_char) -> c_int;
    fn ref_shared_compress(data: *mut c_char) -> c_int;
    fn ref_shared_parse_begin(name: *const c_char);
    fn ref_shared_parse_line() -> c_int;
    fn ref_cursor_new(s: *const c_char) -> *mut u8;
    fn ref_cursor_free(c: *mut u8);
    fn ref_cursor_parse(c: *mut u8, allow: c_int, out: *mut u8, cap: c_int) -> c_int;
    fn ref_cursor_skip_braced(c: *mut u8, depth: c_int) -> c_int;
    fn ref_cursor_skip_rest(c: *mut u8);
    fn ref_cursor_parse_1d(c: *mut u8, x: c_int, out: *mut f32) -> c_int;
    fn ref_cursor_parse_2d(c: *mut u8, y: c_int, x: c_int, out: *mut f32) -> c_int;
    fn ref_cursor_parse_3d(c: *mut u8, z: c_int, y: c_int, x: c_int, out: *mut f32) -> c_int;
    fn ref_shared_info_value(
        s: *const c_char,
        key: *const c_char,
        out: *mut c_char,
        cap: c_int,
    ) -> c_int;
    fn ref_shared_info_remove(s: *mut c_char, key: *const c_char);
    fn ref_shared_info_remove_big(s: *mut c_char, key: *const c_char);
    fn ref_shared_info_validate(s: *const c_char) -> c_int;
    fn ref_shared_info_set(s: *mut c_char, key: *const c_char, value: *const c_char);
    fn ref_shared_info_set_big(s: *mut c_char, key: *const c_char, value: *const c_char);
    fn ref_com_skip_charset(s: *const c_char, sep: *const c_char) -> i64;
    fn ref_com_skip_tokens(s: *const c_char, num_tokens: c_int, sep: *const c_char) -> i64;
}

fn cs(b: &[u8]) -> CString {
    let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
    CString::new(&b[..end]).unwrap_or_default()
}

fn from_out(buf: &[u8]) -> Vec<u8> {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf[..end].to_vec()
}

fn call_string_out(
    f: unsafe extern "C" fn(*const c_char, *mut c_char, c_int) -> c_int,
    input: &[u8],
) -> Vec<u8> {
    let c = cs(input);
    let mut out = vec![0_i8; 256];
    // SAFETY: out is valid for 256 writable bytes.
    unsafe { f(c.as_ptr(), out.as_mut_ptr(), 256) };
    // SAFETY: bytes copied from initialized buffer.
    from_out(unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) })
}

pub fn is_color_string(p: Option<&[u8]>) -> bool {
    match p {
        Some(p) => {
            let c = cs(p);
            // SAFETY: c is NUL-terminated.
            unsafe { ref_shared_is_color_string(c.as_ptr()) != 0 }
        }
        None => {
            // SAFETY: NULL explicitly accepted.
            unsafe { ref_shared_is_color_string(ptr::null()) != 0 }
        }
    }
}
pub fn clamp(min: f32, max: f32, value: f32) -> f32 {
    // SAFETY: pure scalar call.
    unsafe { ref_shared_clamp(min, max, value) }
}
pub fn skip_path(p: &[u8]) -> Vec<u8> {
    call_string_out(ref_shared_skip_path, p)
}
pub fn get_extension(p: &[u8]) -> Vec<u8> {
    call_string_out(ref_shared_get_extension, p)
}
pub fn strip_extension(input: &[u8], out: &mut [u8]) {
    let c = cs(input);
    // SAFETY: out is writable for out.len() bytes.
    unsafe {
        ref_shared_strip_extension(
            c.as_ptr(),
            out.as_mut_ptr().cast::<c_char>(),
            i32::try_from(out.len()).unwrap_or(0),
        );
    };
}
pub fn compare_extension(input: &[u8], ext: &[u8]) -> bool {
    let a = cs(input);
    let b = cs(ext);
    // SAFETY: both CStrings valid for call.
    unsafe { ref_shared_compare_extension(a.as_ptr(), b.as_ptr()) != 0 }
}
pub fn default_extension(path: &mut [u8], ext: &[u8]) {
    let e = cs(ext);
    // SAFETY: path is NUL-terminated writable buffer.
    unsafe {
        ref_shared_default_extension(
            path.as_mut_ptr().cast::<c_char>(),
            i32::try_from(path.len()).unwrap_or(0),
            e.as_ptr(),
        );
    };
}
pub fn copy_short_swap(dest: &mut [u8], src: &[u8]) {
    // SAFETY: caller gives at least 2 bytes (tests use 2).
    unsafe { ref_shared_copy_short_swap(dest.as_mut_ptr(), src.as_ptr()) };
}
pub fn copy_long_swap(dest: &mut [u8], src: &[u8]) {
    // SAFETY: caller gives at least 4 bytes.
    unsafe { ref_shared_copy_long_swap(dest.as_mut_ptr(), src.as_ptr()) };
}
pub fn short_swap(l: i16) -> i16 {
    i16::try_from(unsafe { ref_shared_short_swap(i32::from(l)) }).unwrap_or(0)
}
pub fn short_no_swap(l: i16) -> i16 {
    i16::try_from(unsafe { ref_shared_short_no_swap(i32::from(l)) }).unwrap_or(0)
}
pub fn long_swap(l: i32) -> i32 {
    unsafe { ref_shared_long_swap(l) }
}
pub fn long_no_swap(l: i32) -> i32 {
    unsafe { ref_shared_long_no_swap(l) }
}
pub fn long64_swap(input: [u8; 8]) -> [u8; 8] {
    let mut out = [0_u8; 8];
    // SAFETY: input/out are 8 bytes.
    unsafe { ref_shared_long64_swap(input.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn long64_no_swap(input: [u8; 8]) -> [u8; 8] {
    let mut out = [0_u8; 8];
    // SAFETY: input/out are 8 bytes.
    unsafe { ref_shared_long64_no_swap(input.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn float_swap(f: f32) -> f32 {
    unsafe { ref_shared_float_swap(f) }
}
pub fn float_no_swap(f: f32) -> f32 {
    unsafe { ref_shared_float_no_swap(f) }
}
pub fn isprint(c: i32) -> bool {
    unsafe { ref_shared_isprint(c) != 0 }
}
pub fn islower(c: i32) -> bool {
    unsafe { ref_shared_islower(c) != 0 }
}
pub fn isupper(c: i32) -> bool {
    unsafe { ref_shared_isupper(c) != 0 }
}
pub fn isalpha(c: i32) -> bool {
    unsafe { ref_shared_isalpha(c) != 0 }
}
pub fn isanumber(s: &[u8]) -> bool {
    let c = cs(s);
    unsafe { ref_shared_isanumber(c.as_ptr()) != 0 }
}
pub fn isintegral(f: f32) -> bool {
    unsafe { ref_shared_isintegral(f) != 0 }
}
pub fn stricmpn(a: &[u8], b: &[u8], n: i32) -> i32 {
    let ca = cs(a);
    let cb = cs(b);
    unsafe { ref_shared_stricmpn(ca.as_ptr(), cb.as_ptr(), n) }
}
pub fn strncmp(a: &[u8], b: &[u8], n: i32) -> i32 {
    let ca = cs(a);
    let cb = cs(b);
    unsafe { ref_shared_strncmp(ca.as_ptr(), cb.as_ptr(), n) }
}
pub fn stricmp(a: &[u8], b: &[u8]) -> i32 {
    let ca = cs(a);
    let cb = cs(b);
    unsafe { ref_shared_stricmp(ca.as_ptr(), cb.as_ptr()) }
}
pub fn strlwr(s: &mut [u8]) {
    // SAFETY: s has a NUL terminator.
    unsafe { ref_shared_strlwr(s.as_mut_ptr().cast::<c_char>()) };
}
pub fn strupr(s: &mut [u8]) {
    // SAFETY: s has a NUL terminator.
    unsafe { ref_shared_strupr(s.as_mut_ptr().cast::<c_char>()) };
}
pub fn stristr(s: &[u8], find: &[u8]) -> i32 {
    let a = cs(s);
    let b = cs(find);
    unsafe { ref_shared_stristr(a.as_ptr(), b.as_ptr()) }
}
pub fn strncpyz(dest: &mut [u8], src: &[u8]) {
    let s = cs(src);
    // SAFETY: dest writable; src valid.
    unsafe {
        ref_shared_strncpyz(
            dest.as_mut_ptr().cast::<c_char>(),
            i32::try_from(dest.len()).unwrap_or(0),
            s.as_ptr(),
        );
    };
}
pub fn strcat(dest: &mut [u8], src: &[u8]) {
    let s = cs(src);
    // SAFETY: dest NUL-terminated writable.
    unsafe {
        ref_shared_strcat(
            dest.as_mut_ptr().cast::<c_char>(),
            i32::try_from(dest.len()).unwrap_or(0),
            s.as_ptr(),
        );
    };
}
pub fn print_strlen(s: Option<&[u8]>) -> i32 {
    match s {
        Some(s) => {
            let c = cs(s);
            unsafe { ref_shared_print_strlen(c.as_ptr()) }
        }
        None => unsafe { ref_shared_print_strlen(ptr::null()) },
    }
}
pub fn clean_str(s: &mut [u8]) {
    // SAFETY: s has NUL terminator.
    unsafe { ref_shared_clean_str(s.as_mut_ptr().cast::<c_char>()) };
}
pub fn count_char(s: &[u8], c: u8) -> i32 {
    let cs = cs(s);
    unsafe { ref_shared_count_char(cs.as_ptr(), i32::from(c)) }
}
pub fn truncate_long_string(buf: &mut [u8], s: &[u8]) {
    let c = cs(s);
    // SAFETY: buf is at least 64 bytes per C contract.
    unsafe { ref_shared_truncate_long_string(buf.as_mut_ptr().cast::<c_char>(), c.as_ptr()) };
}
pub fn hex_str_to_int(s: &[u8]) -> i32 {
    let c = cs(s);
    unsafe { ref_shared_hex_str_to_int(c.as_ptr()) }
}
pub fn compress(data: &mut [u8]) -> usize {
    let n = unsafe { ref_shared_compress(data.as_mut_ptr().cast::<c_char>()) };
    // C returns ptr difference excluding NUL.
    usize::try_from(n).unwrap_or(0)
}
pub fn parse_begin(name: &[u8]) {
    let c = cs(name);
    // SAFETY: c valid; resets global parse state.
    unsafe { ref_shared_parse_begin(c.as_ptr()) };
}
pub fn parse_line() -> i32 {
    // SAFETY: reads parser global line.
    unsafe { ref_shared_parse_line() }
}
#[derive(Debug)]
pub struct Cursor {
    ptr: *mut u8,
}
impl Cursor {
    /// Create a cursor over a copy of `input`.
    ///
    /// # Panics
    ///
    /// Panics if the C cursor allocation fails.
    pub fn new(input: &[u8]) -> Self {
        let c = cs(input);
        // SAFETY: constructor duplicates input.
        let ptr = unsafe { ref_cursor_new(c.as_ptr()) };
        assert!(!ptr.is_null(), "ref_cursor_new null");
        Self { ptr }
    }
    pub fn parse(&mut self, allow: bool) -> Vec<u8> {
        let mut out = vec![0_u8; 1024];
        // SAFETY: ptr live; out writable.
        let n = unsafe { ref_cursor_parse(self.ptr, c_int::from(allow), out.as_mut_ptr(), 1024) };
        let len = usize::try_from(n).unwrap_or(0);
        out[..len].to_vec()
    }
    pub fn skip_braced(&mut self, depth: i32) -> bool {
        // SAFETY: ptr live.
        unsafe { ref_cursor_skip_braced(self.ptr, depth) != 0 }
    }
    pub fn skip_rest(&mut self) {
        // SAFETY: ptr live.
        unsafe { ref_cursor_skip_rest(self.ptr) };
    }
    pub fn parse_1d(&mut self, x: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; x];
        // SAFETY: ptr live; out has x floats.
        unsafe { ref_cursor_parse_1d(self.ptr, i32::try_from(x).unwrap_or(0), out.as_mut_ptr()) };
        out
    }
    pub fn parse_2d(&mut self, y: usize, x: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; x * y];
        // SAFETY: ptr live; out has x*y floats.
        unsafe {
            ref_cursor_parse_2d(
                self.ptr,
                i32::try_from(y).unwrap_or(0),
                i32::try_from(x).unwrap_or(0),
                out.as_mut_ptr(),
            )
        };
        out
    }
    pub fn parse_3d(&mut self, z: usize, y: usize, x: usize) -> Vec<f32> {
        let mut out = vec![0.0_f32; x * y * z];
        // SAFETY: ptr live; out has x*y*z floats.
        unsafe {
            ref_cursor_parse_3d(
                self.ptr,
                i32::try_from(z).unwrap_or(0),
                i32::try_from(y).unwrap_or(0),
                i32::try_from(x).unwrap_or(0),
                out.as_mut_ptr(),
            )
        };
        out
    }
}
impl Drop for Cursor {
    fn drop(&mut self) {
        // SAFETY: ptr allocated by ref_cursor_new.
        unsafe { ref_cursor_free(self.ptr) };
    }
}
pub fn info_value(s: &[u8], key: &[u8]) -> Vec<u8> {
    let cs_in = cs(s);
    let cs_key = cs(key);
    let mut out = vec![0_i8; 8192];
    // SAFETY: args valid; out writable.
    unsafe { ref_shared_info_value(cs_in.as_ptr(), cs_key.as_ptr(), out.as_mut_ptr(), 8192) };
    // SAFETY: initialized output buffer.
    from_out(unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) })
}
pub fn info_remove(s: Vec<u8>, key: &[u8], big: bool) -> Vec<u8> {
    let k = cs(key);
    let mut buf = s;
    buf.push(0);
    // SAFETY: buf NUL-terminated; key valid.
    unsafe {
        if big {
            ref_shared_info_remove_big(buf.as_mut_ptr().cast::<c_char>(), k.as_ptr());
        } else {
            ref_shared_info_remove(buf.as_mut_ptr().cast::<c_char>(), k.as_ptr());
        }
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf[..end].to_vec()
}
pub fn info_validate(s: &[u8]) -> bool {
    let c = cs(s);
    unsafe { ref_shared_info_validate(c.as_ptr()) != 0 }
}
pub fn info_set(s: Vec<u8>, key: &[u8], value: &[u8], big: bool) -> Vec<u8> {
    let k = cs(key);
    let v = cs(value);
    let mut buf = vec![0_u8; 8192];
    let n = s.len().min(8191);
    buf[..n].copy_from_slice(&s[..n]);
    // SAFETY: buf large enough and NUL-terminated; k/v valid.
    unsafe {
        if big {
            ref_shared_info_set_big(buf.as_mut_ptr().cast::<c_char>(), k.as_ptr(), v.as_ptr());
        } else {
            ref_shared_info_set(buf.as_mut_ptr().cast::<c_char>(), k.as_ptr(), v.as_ptr());
        }
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf[..end].to_vec()
}

/// Safe wrapper around C `Com_SkipCharset` returning the pointer offset.
#[must_use]
pub fn skip_charset(s: &[u8], sep: &[u8]) -> usize {
    let s = cs(s);
    let sep = cs(sep);
    // SAFETY: both pointers are valid NUL-terminated strings.
    let off = unsafe { ref_com_skip_charset(s.as_ptr(), sep.as_ptr()) };
    usize::try_from(off).unwrap_or(0)
}

/// Safe wrapper around C `Com_SkipTokens` returning the pointer offset.
#[must_use]
pub fn skip_tokens(s: &[u8], num_tokens: i32, sep: &[u8]) -> usize {
    let s = cs(s);
    let sep = cs(sep);
    // SAFETY: both pointers are valid NUL-terminated strings.
    let off = unsafe { ref_com_skip_tokens(s.as_ptr(), num_tokens, sep.as_ptr()) };
    usize::try_from(off).unwrap_or(0)
}
