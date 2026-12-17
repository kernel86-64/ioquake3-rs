//! Test-only reference wrappers around the unmodified ioq3 C sources.
//!
//! The C modules are compiled by `build.rs` and exposed through safe wrappers
//! so differential tests can compare the Rust port against the source
//! implementation.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};

pub mod botlib;
pub mod cmd;
pub mod common;
pub mod cvar;
pub mod files;
pub mod net;
pub mod net_ip;
pub mod poly;
pub mod q_math;
pub mod q_shared;
pub mod vm;

/// Mirror of the C `usercmd_t` layout from `q_shared.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CUserCmd {
    /// Server time in milliseconds.
    pub server_time: c_int,
    /// View angles.
    pub angles: [c_int; 3],
    /// Button bitmask.
    pub buttons: c_int,
    /// Selected weapon.
    pub weapon: u8,
    /// Forward movement.
    pub forward_move: i8,
    /// Right movement.
    pub right_move: i8,
    /// Up movement.
    pub up_move: i8,
}

#[repr(C)]
struct RawRefMsg {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn ref_com_block_checksum(buffer: *const c_void, length: c_int) -> c_uint;
    fn ref_md4(data: *const u8, len: c_int, out: *mut u8);
    fn ref_md5(data: *const u8, len: c_uint, out: *mut u8);
    fn ref_md5_file(
        path: *const c_char,
        length: c_int,
        prefix: *const c_char,
        prefix_len: c_int,
        out: *mut c_char,
        cap: c_int,
    );
    fn ref_huff_compress(buf: *mut u8, maxsize: c_int, offset: c_int, cursize: *mut c_int);
    fn ref_huff_compress_trace(payload: *const u8, size: c_int, blocs: *mut c_int);
    fn ref_huff_decompress(buf: *mut u8, maxsize: c_int, offset: c_int, cursize: *mut c_int);

    fn ref_msg_new(maxsize: c_int, oob: c_int) -> *mut RawRefMsg;
    fn ref_msg_free(r: *mut RawRefMsg);
    fn ref_msg_data(r: *mut RawRefMsg) -> *mut u8;
    fn ref_msg_maxsize(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_cursize(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_readcount(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_bit(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_overflowed(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_oob(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_clear(r: *mut RawRefMsg);
    fn ref_msg_copy(dst: *mut RawRefMsg, src: *mut RawRefMsg);
    fn ref_msg_bitstream(r: *mut RawRefMsg);
    fn ref_msg_begin_reading(r: *mut RawRefMsg);
    fn ref_msg_begin_reading_oob(r: *mut RawRefMsg);
    fn ref_msg_write_bits(r: *mut RawRefMsg, value: c_int, bits: c_int);
    fn ref_msg_read_bits(r: *mut RawRefMsg, bits: c_int) -> c_int;
    fn ref_msg_write_char(r: *mut RawRefMsg, c: c_int);
    fn ref_msg_write_byte(r: *mut RawRefMsg, c: c_int);
    fn ref_msg_write_short(r: *mut RawRefMsg, c: c_int);
    fn ref_msg_write_long(r: *mut RawRefMsg, c: c_int);
    fn ref_msg_write_float(r: *mut RawRefMsg, f: f32);
    fn ref_msg_write_string(r: *mut RawRefMsg, s: *const c_char);
    fn ref_msg_write_bigstring(r: *mut RawRefMsg, s: *const c_char);
    fn ref_msg_write_angle16(r: *mut RawRefMsg, f: f32);
    fn ref_msg_write_data(r: *mut RawRefMsg, data: *const c_void, length: c_int);
    fn ref_msg_read_char(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_read_byte(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_read_short(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_read_long(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_read_float(r: *mut RawRefMsg) -> f32;
    fn ref_msg_read_string(r: *mut RawRefMsg) -> *const c_char;
    fn ref_msg_read_bigstring(r: *mut RawRefMsg) -> *const c_char;
    fn ref_msg_read_string_line(r: *mut RawRefMsg) -> *const c_char;
    fn ref_msg_read_angle16(r: *mut RawRefMsg) -> f32;
    fn ref_msg_read_data(r: *mut RawRefMsg, data: *mut c_void, len: c_int);
    fn ref_msg_lookahead_byte(r: *mut RawRefMsg) -> c_int;
    fn ref_msg_hash_key(string: *const c_char, maxlen: c_int) -> c_int;
    fn ref_msg_write_delta_key(
        r: *mut RawRefMsg,
        key: c_int,
        old_v: c_int,
        new_v: c_int,
        bits: c_int,
    );
    fn ref_msg_read_delta_key(r: *mut RawRefMsg, key: c_int, old_v: c_int, bits: c_int) -> c_int;
    fn ref_msg_write_delta_key_float(r: *mut RawRefMsg, key: c_int, old_v: f32, new_v: f32);
    fn ref_msg_read_delta_key_float(r: *mut RawRefMsg, key: c_int, old_v: f32) -> f32;
    fn ref_msg_write_angle(r: *mut RawRefMsg, f: f32);
    fn ref_msg_write_delta_entity(
        r: *mut RawRefMsg,
        from_words: *const c_int,
        to_words: *const c_int,
        force: c_int,
    );
    fn ref_msg_read_delta_entity(
        r: *mut RawRefMsg,
        from_words: *const c_int,
        to_words: *mut c_int,
        number: c_int,
    );
    fn ref_msg_write_delta_playerstate(
        r: *mut RawRefMsg,
        from_words: *const c_int,
        to_words: *const c_int,
        has_from: c_int,
    );
    fn ref_msg_read_delta_playerstate(
        r: *mut RawRefMsg,
        from_words: *const c_int,
        to_words: *mut c_int,
        has_from: c_int,
    );
    fn ref_msg_write_delta_usercmd_key(
        r: *mut RawRefMsg,
        key: c_int,
        from: *const CUserCmd,
        to: *const CUserCmd,
    );
    fn ref_msg_read_delta_usercmd_key(
        r: *mut RawRefMsg,
        key: c_int,
        from: *const CUserCmd,
        to: *mut CUserCmd,
    );
}

fn to_c_int(value: usize) -> c_int {
    c_int::try_from(value).unwrap_or(c_int::MAX)
}

fn to_c_int_i32(value: i32) -> c_int {
    value
}

/// Safe wrapper around the C `Com_BlockChecksum`.
#[must_use]
pub fn block_checksum(buffer: &[u8]) -> u32 {
    let len = c_int::try_from(buffer.len()).unwrap_or(c_int::MAX);
    // SAFETY: `buffer` is a valid slice for `buffer.len()` bytes and `len` is
    // its length clamped to c_int::MAX.
    unsafe { ref_com_block_checksum(buffer.as_ptr().cast::<c_void>(), len) }
}

/// Safe wrapper around C `mdfour`.
#[must_use]
pub fn md4_digest(data: &[u8]) -> [u8; 16] {
    let mut out = [0_u8; 16];
    let len = c_int::try_from(data.len()).unwrap_or(c_int::MAX);
    // SAFETY: data is valid for len bytes (clamped) and out has 16 writable bytes.
    unsafe { ref_md4(data.as_ptr(), len, out.as_mut_ptr()) };
    out
}

/// Safe wrapper around the C `MD5Init`/`MD5Update`/`MD5Final` sequence.
#[must_use]
pub fn md5(data: &[u8]) -> [u8; 16] {
    let mut out = [0_u8; 16];
    let len = c_uint::try_from(data.len()).unwrap_or(c_uint::MAX);
    // SAFETY: `data` is valid for `len` bytes (clamped) and `out` has 16
    // writable bytes as required by the C wrapper.
    unsafe { ref_md5(data.as_ptr(), len, out.as_mut_ptr()) };
    out
}

/// Safe wrapper around C `Com_MD5File` (returns empty on missing/empty file).
#[must_use]
pub fn md5_file(path: &[u8], length: i32, prefix: &[u8]) -> Vec<u8> {
    let p = CString::new(path).unwrap_or_default();
    let mut pref = prefix.to_vec();
    pref.push(0);
    let mut out = vec![0_i8; 64];
    let plen = c_int::try_from(prefix.len()).unwrap_or(c_int::MAX);
    // SAFETY: all pointers are valid, out has 64 writable bytes.
    unsafe {
        ref_md5_file(
            p.as_ptr(),
            length,
            pref.as_ptr().cast(),
            plen,
            out.as_mut_ptr(),
            64,
        );
    };
    // SAFETY: out is NUL-terminated and initialized.
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}

/// Safe wrapper around C `Huff_Compress`.
pub fn huff_compress(buf: &mut [u8], offset: usize, cursize: &mut usize) {
    let maxsize = c_int::try_from(buf.len()).unwrap_or(c_int::MAX);
    let offset = to_c_int(offset);
    let mut size = to_c_int(*cursize);
    // SAFETY: `buf` is valid for `maxsize` writable bytes and `size` is an
    // in/out c_int pointing only to the local stack variable.
    unsafe { ref_huff_compress(buf.as_mut_ptr(), maxsize, offset, &raw mut size) };
    *cursize = usize::try_from(size).unwrap_or(0);
}

/// Trace bit offset after each symbol during C `Huff_Compress`.
#[must_use]
pub fn huff_compress_trace(payload: &[u8]) -> Vec<i32> {
    let mut blocs = vec![0_i32; payload.len()];
    let size = c_int::try_from(payload.len()).unwrap_or(c_int::MAX);
    // SAFETY: payload is valid for size bytes and blocs has payload.len() entries.
    unsafe { ref_huff_compress_trace(payload.as_ptr(), size, blocs.as_mut_ptr()) };
    blocs
}

/// Safe wrapper around C `Huff_Decompress`.
pub fn huff_decompress(buf: &mut [u8], offset: usize, cursize: &mut usize) {
    let maxsize = c_int::try_from(buf.len()).unwrap_or(c_int::MAX);
    let offset = to_c_int(offset);
    let mut size = to_c_int(*cursize);
    // SAFETY: `buf` is valid for `maxsize` writable bytes and `size` is an
    // in/out c_int pointing only to the local stack variable.
    unsafe { ref_huff_decompress(buf.as_mut_ptr(), maxsize, offset, &raw mut size) };
    *cursize = usize::try_from(size).unwrap_or(0);
}

/// Safe wrapper around a C `msg_t` with its backing buffer.
#[derive(Debug)]
pub struct RefMsg {
    ptr: *mut RawRefMsg,
}

impl RefMsg {
    /// Create a C message buffer of `maxsize` bytes.
    ///
    /// # Panics
    ///
    /// Panics if the C allocator returns a null pointer.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C MSG_Init/MSG_InitOOB flag in this test wrapper"
    )]
    pub fn new(maxsize: usize, oob: bool) -> Self {
        let size = to_c_int(maxsize);
        // SAFETY: the C constructor accepts an int size and oob flag and
        // returns an owned allocation or null.
        let ptr = unsafe { ref_msg_new(size, c_int::from(oob)) };
        assert!(!ptr.is_null(), "ref_msg_new returned null");
        Self { ptr }
    }

    /// Current capacity.
    #[must_use]
    pub fn maxsize(&self) -> usize {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        let v = unsafe { ref_msg_maxsize(self.ptr) };
        usize::try_from(v).unwrap_or(0)
    }

    /// Current used size.
    #[must_use]
    pub fn cursize(&self) -> usize {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        let v = unsafe { ref_msg_cursize(self.ptr) };
        usize::try_from(v).unwrap_or(0)
    }

    /// Current read count.
    #[must_use]
    pub fn readcount(&self) -> i32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_readcount(self.ptr) }
    }

    /// Current bit offset.
    #[must_use]
    pub fn bit(&self) -> i32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_bit(self.ptr) }
    }

    /// Overflow flag.
    #[must_use]
    pub fn overflowed(&self) -> bool {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_overflowed(self.ptr) != 0 }
    }

    /// Out-of-band flag.
    #[must_use]
    pub fn oob(&self) -> bool {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_oob(self.ptr) != 0 }
    }

    /// View of the full backing buffer.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        let len = self.maxsize();
        // SAFETY: self.ptr is a live allocation from ref_msg_new.
        let ptr = unsafe { ref_msg_data(self.ptr) };
        // SAFETY: ref_msg_data returns the buffer allocated with maxsize
        // bytes, owned by self until Drop.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }

    /// Copy `src` into this preallocated message (`MSG_Copy`).
    pub fn copy_from_msg(&mut self, src: &Self) {
        // SAFETY: both pointers are live allocations from ref_msg_new; dst
        // capacity is checked by C against src cursize.
        unsafe { ref_msg_copy(self.ptr, src.ptr) };
    }

    /// Clear the message for writing.
    pub fn clear(&mut self) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_clear(self.ptr) };
    }

    /// Switch to a non-OOB bitstream.
    pub fn bitstream(&mut self) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_bitstream(self.ptr) };
    }

    /// Begin reading.
    pub fn begin_reading(&mut self) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_begin_reading(self.ptr) };
    }

    /// Begin OOB reading.
    pub fn begin_reading_oob(&mut self) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_begin_reading_oob(self.ptr) };
    }

    /// Write bits through C `MSG_WriteBits`.
    pub fn write_bits(&mut self, value: i32, bits: i32) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_write_bits(self.ptr, to_c_int_i32(value), to_c_int_i32(bits)) };
    }

    /// Read bits through C `MSG_ReadBits`.
    pub fn read_bits(&mut self, bits: i32) -> i32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_read_bits(self.ptr, to_c_int_i32(bits)) }
    }

    /// Write a char.
    pub fn write_char(&mut self, c: i32) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_write_char(self.ptr, c) };
    }

    /// Write a byte.
    pub fn write_byte(&mut self, c: i32) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_write_byte(self.ptr, c) };
    }

    /// Write a short.
    pub fn write_short(&mut self, c: i32) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_write_short(self.ptr, c) };
    }

    /// Write a long.
    pub fn write_long(&mut self, c: i32) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_write_long(self.ptr, c) };
    }

    /// Write a float.
    pub fn write_float(&mut self, f: f32) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_write_float(self.ptr, f) };
    }

    /// Write a NUL-terminated string.
    pub fn write_string(&mut self, s: &[u8]) {
        let c = CString::new(s).unwrap_or_default();
        // SAFETY: `self.ptr` is live and `c` is NUL-terminated for the call.
        unsafe { ref_msg_write_string(self.ptr, c.as_ptr()) };
    }

    /// Write a big string.
    pub fn write_bigstring(&mut self, s: &[u8]) {
        let c = CString::new(s).unwrap_or_default();
        // SAFETY: `self.ptr` is live and `c` is NUL-terminated for the call.
        unsafe { ref_msg_write_bigstring(self.ptr, c.as_ptr()) };
    }

    /// Write an angle16 value.
    pub fn write_angle16(&mut self, f: f32) {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_write_angle16(self.ptr, f) };
    }

    /// Write raw data bytes.
    pub fn write_data(&mut self, data: &[u8]) {
        let len = c_int::try_from(data.len()).unwrap_or(c_int::MAX);
        // SAFETY: `data` is valid for len bytes and self.ptr is live.
        unsafe { ref_msg_write_data(self.ptr, data.as_ptr().cast::<c_void>(), to_c_int_i32(len)) };
    }

    /// Read a char.
    pub fn read_char(&mut self) -> i32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_read_char(self.ptr) }
    }

    /// Read a byte.
    pub fn read_byte(&mut self) -> i32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_read_byte(self.ptr) }
    }

    /// Read a short.
    pub fn read_short(&mut self) -> i32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_read_short(self.ptr) }
    }

    /// Read a long.
    pub fn read_long(&mut self) -> i32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_read_long(self.ptr) }
    }

    /// Read a float.
    pub fn read_float(&mut self) -> f32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_read_float(self.ptr) }
    }

    /// Read a string as bytes.
    pub fn read_string(&mut self) -> Vec<u8> {
        // SAFETY: `self.ptr` is live and C MSG_ReadString returns a
        // NUL-terminated static buffer valid until the next call.
        let p = unsafe { ref_msg_read_string(self.ptr) };
        if p.is_null() {
            return Vec::new();
        }
        // SAFETY: p is a valid NUL-terminated C string from the C function.
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }

    /// Read a big string as bytes.
    pub fn read_bigstring(&mut self) -> Vec<u8> {
        // SAFETY: `self.ptr` is live and C MSG_ReadBigString returns a
        // NUL-terminated static buffer.
        let p = unsafe { ref_msg_read_bigstring(self.ptr) };
        if p.is_null() {
            return Vec::new();
        }
        // SAFETY: p is a valid NUL-terminated C string from the C function.
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }

    /// Read a string line as bytes.
    pub fn read_string_line(&mut self) -> Vec<u8> {
        // SAFETY: `self.ptr` is live and C MSG_ReadStringLine returns a
        // NUL-terminated static buffer.
        let p = unsafe { ref_msg_read_string_line(self.ptr) };
        if p.is_null() {
            return Vec::new();
        }
        // SAFETY: p is a valid NUL-terminated C string from the C function.
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }

    /// Read an angle16 value.
    pub fn read_angle16(&mut self) -> f32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_read_angle16(self.ptr) }
    }

    /// Read raw data bytes into `out`.
    pub fn read_data(&mut self, out: &mut [u8]) {
        let len = c_int::try_from(out.len()).unwrap_or(c_int::MAX);
        // SAFETY: out is valid for len bytes and self.ptr is live.
        unsafe {
            ref_msg_read_data(
                self.ptr,
                out.as_mut_ptr().cast::<c_void>(),
                to_c_int_i32(len),
            );
        }
    }

    /// Lookahead byte.
    pub fn lookahead_byte(&mut self) -> i32 {
        // SAFETY: `self.ptr` is a live allocation from ref_msg_new.
        unsafe { ref_msg_lookahead_byte(self.ptr) }
    }

    /// `MSG_WriteDeltaKey`.
    pub fn write_delta_key(&mut self, key: i32, old_v: i32, new_v: i32, bits: i32) {
        // SAFETY: self.ptr is live and all scalar arguments are plain values.
        unsafe { ref_msg_write_delta_key(self.ptr, key, old_v, new_v, bits) };
    }

    /// `MSG_ReadDeltaKey`.
    #[must_use]
    pub fn read_delta_key(&mut self, key: i32, old_v: i32, bits: i32) -> i32 {
        // SAFETY: self.ptr is live and all scalar arguments are plain values.
        unsafe { ref_msg_read_delta_key(self.ptr, key, old_v, bits) }
    }

    /// `MSG_WriteDeltaKeyFloat`.
    pub fn write_delta_key_float(&mut self, key: i32, old_v: f32, new_v: f32) {
        // SAFETY: self.ptr is live and all scalar arguments are plain values.
        unsafe { ref_msg_write_delta_key_float(self.ptr, key, old_v, new_v) };
    }

    /// `MSG_ReadDeltaKeyFloat`.
    #[must_use]
    pub fn read_delta_key_float(&mut self, key: i32, old_v: f32) -> f32 {
        // SAFETY: self.ptr is live and all scalar arguments are plain values.
        unsafe { ref_msg_read_delta_key_float(self.ptr, key, old_v) }
    }

    /// `MSG_WriteAngle`.
    pub fn write_angle(&mut self, f: f32) {
        // SAFETY: self.ptr is live and f is a plain scalar.
        unsafe { ref_msg_write_angle(self.ptr, f) };
    }

    /// Write an `entityState_t` delta from raw 52-word C-layout images.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C force flag in this test wrapper"
    )]
    pub fn write_delta_entity(&mut self, from: &[i32; 52], to: Option<&[i32; 52]>, force: bool) {
        let to_ptr = to.map_or(std::ptr::null(), |t| t.as_ptr().cast::<c_int>());
        // SAFETY: self.ptr is live; from/to arrays are 52 ints; to_ptr is null or valid.
        unsafe {
            ref_msg_write_delta_entity(
                self.ptr,
                from.as_ptr().cast::<c_int>(),
                to_ptr,
                c_int::from(force),
            );
        }
    }

    /// Read an `entityState_t` delta into a raw 52-word C-layout image.
    #[must_use]
    pub fn read_delta_entity(&mut self, from: &[i32; 52], number: i32) -> [i32; 52] {
        let mut out = [0_i32; 52];
        // SAFETY: self.ptr is live; arrays are 52 ints; out is writable.
        unsafe {
            ref_msg_read_delta_entity(
                self.ptr,
                from.as_ptr().cast::<c_int>(),
                out.as_mut_ptr().cast::<c_int>(),
                number,
            );
        }
        out
    }

    /// Write a `playerState_t` delta from raw 117-word C-layout images.
    pub fn write_delta_playerstate(&mut self, from: Option<&[i32; 117]>, to: &[i32; 117]) {
        let (ptr, has) = from.map_or((std::ptr::null(), 0), |f| (f.as_ptr().cast::<c_int>(), 1));
        // SAFETY: self.ptr is live; to is 117 ints; ptr is null or valid 117 ints.
        unsafe {
            ref_msg_write_delta_playerstate(self.ptr, ptr, to.as_ptr().cast::<c_int>(), has);
        }
    }

    /// Read a `playerState_t` delta into a raw 117-word C-layout image.
    #[must_use]
    pub fn read_delta_playerstate(&mut self, from: Option<&[i32; 117]>) -> [i32; 117] {
        let (ptr, has) = from.map_or((std::ptr::null(), 0), |f| (f.as_ptr().cast::<c_int>(), 1));
        let mut out = [0_i32; 117];
        // SAFETY: self.ptr is live; ptr is null or valid; out is writable.
        unsafe {
            ref_msg_read_delta_playerstate(self.ptr, ptr, out.as_mut_ptr().cast::<c_int>(), has);
        }
        out
    }

    /// Write a delta usercmd key.
    pub fn write_delta_usercmd_key(&mut self, key: i32, from: &CUserCmd, to: &CUserCmd) {
        // SAFETY: self.ptr is live and the CUserCmd pointers are valid for the call.
        unsafe { ref_msg_write_delta_usercmd_key(self.ptr, key, from, to) };
    }

    /// Read a delta usercmd key.
    pub fn read_delta_usercmd_key(&mut self, key: i32, from: &CUserCmd, to: &mut CUserCmd) {
        // SAFETY: self.ptr is live and the CUserCmd pointers are valid for the call.
        unsafe { ref_msg_read_delta_usercmd_key(self.ptr, key, from, to) };
    }
}

impl Drop for RefMsg {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` was allocated by ref_msg_new and is freed once here.
        unsafe { ref_msg_free(self.ptr) };
    }
}

/// Safe wrapper around C `MSG_HashKey`.
#[must_use]
pub fn hash_key(s: &[u8], maxlen: i32) -> i32 {
    let c = CString::new(s).unwrap_or_default();
    // SAFETY: c is NUL-terminated and valid for the duration of the call.
    unsafe { ref_msg_hash_key(c.as_ptr(), maxlen) }
}
