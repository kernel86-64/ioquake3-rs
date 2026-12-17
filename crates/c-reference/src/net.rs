//! Safe wrappers around the C `net_chan.c` reference.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "test-only C reference FFI wrappers; pointers come from valid Rust buffers"
)]
#![expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors C compat/fragment flags in this test wrapper"
)]

use std::ffi::c_void;

unsafe extern "C" {
    fn ref_net_init(port: i32);
    fn ref_net_set_time(t: i32);
    fn ref_net_clear_capture();
    fn ref_net_capture_count() -> i32;
    fn ref_net_capture_len(i: i32) -> i32;
    fn ref_net_capture_copy(i: i32, out: *mut c_void, cap: i32);
    fn ref_chan_new() -> *mut u8;
    fn ref_chan_free(c: *mut u8);
    fn ref_chan_setup(c: *mut u8, sock: i32, qport: i32, challenge: i32, compat: i32);
    fn ref_chan_transmit(c: *mut u8, data: *const c_void, len: i32);
    fn ref_chan_transmit_next(c: *mut u8);
    fn ref_chan_process(
        c: *mut u8,
        data: *const c_void,
        len: i32,
        out_data: *mut c_void,
        cap: i32,
        out_len: *mut i32,
        out_cursize: *mut i32,
        out_readcount: *mut i32,
        out_bit: *mut i32,
        out_oob: *mut i32,
    ) -> i32;
    fn ref_chan_dropped(c: *mut u8) -> i32;
    fn ref_chan_incoming(c: *mut u8) -> i32;
    fn ref_chan_outgoing(c: *mut u8) -> i32;
    fn ref_chan_fragment_sequence(c: *mut u8) -> i32;
    fn ref_chan_fragment_length(c: *mut u8) -> i32;
    fn ref_chan_unsent_fragments(c: *mut u8) -> i32;
    fn ref_chan_unsent_fragment_start(c: *mut u8) -> i32;
    fn ref_chan_unsent_length(c: *mut u8) -> i32;
    fn ref_chan_last_sent_time(c: *mut u8) -> i32;
    fn ref_chan_last_sent_size(c: *mut u8) -> i32;
    fn ref_chan_challenge(c: *mut u8) -> i32;
    fn ref_chan_qport(c: *mut u8) -> i32;
    fn ref_chan_sock(c: *mut u8) -> i32;
    fn ref_chan_compat(c: *mut u8) -> i32;
}

pub fn init(port: i32) {
    unsafe { ref_net_init(port) };
}
pub fn set_time(t: i32) {
    unsafe { ref_net_set_time(t) };
}
pub fn clear_capture() {
    unsafe { ref_net_clear_capture() };
}
pub fn capture() -> Vec<Vec<u8>> {
    let count = usize::try_from(unsafe { ref_net_capture_count() }).unwrap_or(0);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let len = usize::try_from(unsafe { ref_net_capture_len(i32::try_from(i).unwrap_or(0)) })
            .unwrap_or(0);
        let mut buf = vec![0_u8; len];
        unsafe {
            ref_net_capture_copy(
                i32::try_from(i).unwrap_or(0),
                buf.as_mut_ptr().cast(),
                i32::try_from(len).unwrap_or(0),
            );
        };
        out.push(buf);
    }
    out
}

#[derive(Debug)]
pub struct Chan {
    ptr: *mut u8,
}
impl Chan {
    /// Create a C netchan handle.
    ///
    /// # Panics
    ///
    /// Panics if the C allocation fails.
    pub fn new() -> Self {
        let ptr = unsafe { ref_chan_new() };
        assert!(!ptr.is_null(), "ref_chan_new null");
        Self { ptr }
    }
    pub fn setup(&mut self, sock: i32, qport: i32, challenge: i32, compat: bool) {
        unsafe { ref_chan_setup(self.ptr, sock, qport, challenge, i32::from(compat)) };
    }
    pub fn transmit(&mut self, data: &[u8]) {
        unsafe {
            ref_chan_transmit(
                self.ptr,
                data.as_ptr().cast(),
                i32::try_from(data.len()).unwrap_or(i32::MAX),
            );
        };
    }
    pub fn transmit_next(&mut self) {
        unsafe { ref_chan_transmit_next(self.ptr) };
    }
    pub fn process(&mut self, data: &[u8]) -> (bool, Vec<u8>, i32, i32, i32, bool) {
        let mut out = vec![0_u8; 32_768];
        let mut out_len = 0_i32;
        let mut cursize = 0_i32;
        let mut readcount = 0_i32;
        let mut bit = 0_i32;
        let mut oob = 0_i32;
        let ok = unsafe {
            ref_chan_process(
                self.ptr,
                data.as_ptr().cast(),
                i32::try_from(data.len()).unwrap_or(0),
                out.as_mut_ptr().cast(),
                32_768,
                &raw mut out_len,
                &raw mut cursize,
                &raw mut readcount,
                &raw mut bit,
                &raw mut oob,
            )
        };
        out.truncate(usize::try_from(out_len).unwrap_or(0));
        (ok != 0, out, cursize, readcount, bit, oob != 0)
    }
    pub fn dropped(&self) -> i32 {
        unsafe { ref_chan_dropped(self.ptr) }
    }
    pub fn incoming(&self) -> i32 {
        unsafe { ref_chan_incoming(self.ptr) }
    }
    pub fn outgoing(&self) -> i32 {
        unsafe { ref_chan_outgoing(self.ptr) }
    }
    pub fn fragment_sequence(&self) -> i32 {
        unsafe { ref_chan_fragment_sequence(self.ptr) }
    }
    pub fn fragment_length(&self) -> i32 {
        unsafe { ref_chan_fragment_length(self.ptr) }
    }
    pub fn unsent_fragments(&self) -> bool {
        unsafe { ref_chan_unsent_fragments(self.ptr) != 0 }
    }
    pub fn unsent_fragment_start(&self) -> i32 {
        unsafe { ref_chan_unsent_fragment_start(self.ptr) }
    }
    pub fn unsent_length(&self) -> i32 {
        unsafe { ref_chan_unsent_length(self.ptr) }
    }
    pub fn last_sent_time(&self) -> i32 {
        unsafe { ref_chan_last_sent_time(self.ptr) }
    }
    pub fn last_sent_size(&self) -> i32 {
        unsafe { ref_chan_last_sent_size(self.ptr) }
    }
    pub fn challenge(&self) -> i32 {
        unsafe { ref_chan_challenge(self.ptr) }
    }
    pub fn qport(&self) -> i32 {
        unsafe { ref_chan_qport(self.ptr) }
    }
    pub fn sock(&self) -> i32 {
        unsafe { ref_chan_sock(self.ptr) }
    }
    pub fn compat(&self) -> bool {
        unsafe { ref_chan_compat(self.ptr) != 0 }
    }
}
impl Default for Chan {
    fn default() -> Self {
        Self::new()
    }
}
impl Drop for Chan {
    fn drop(&mut self) {
        unsafe { ref_chan_free(self.ptr) };
    }
}
