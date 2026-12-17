//! Safe wrappers around C `net_ip.c` address comparison functions.
#![expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the C with_port selector in the test wrapper"
)]
use std::ffi::{c_char, c_int};

unsafe extern "C" {
    fn ref_ip_compare_base_mask(
        at: c_int,
        aip: *const u8,
        aip6: *const u8,
        aport: u16,
        bt: c_int,
        bip: *const u8,
        bip6: *const u8,
        bport: u16,
        netmask: c_int,
    ) -> c_int;
    fn ref_ip_compare_adr(
        at: c_int,
        aip: *const u8,
        aip6: *const u8,
        aport: u16,
        bt: c_int,
        bip: *const u8,
        bip6: *const u8,
        bport: u16,
    ) -> c_int;
    fn ref_ip_is_local(kind: c_int, ip: *const u8, ip6: *const u8, port: u16) -> c_int;
    fn ref_ip_is_lan(kind: c_int, ip: *const u8, ip6: *const u8, port: u16) -> c_int;
    fn ref_ip_string_to_adr(
        s: *const c_char,
        family: c_int,
        ip: *mut u8,
        ip6: *mut u8,
        out_type: *mut c_int,
    ) -> c_int;
    fn ref_ip_adr_to_string(
        kind: c_int,
        ip: *const u8,
        ip6: *const u8,
        port: u16,
        with_port: c_int,
        out: *mut c_char,
        cap: c_int,
    ) -> c_int;
}

/// Address fields passed to C `NET_Compare*` wrappers.
#[derive(Debug)]
pub struct RefAdrSlice<'a> {
    /// `netadrtype_t` numeric value.
    pub kind: i32,
    /// IPv4 bytes.
    pub ip: &'a [u8; 4],
    /// IPv6 bytes.
    pub ip6: &'a [u8; 16],
    /// Port (host layout; C only compares equality).
    pub port: u16,
}

/// Wrapper around C `NET_CompareBaseAdrMask`.
#[must_use]
pub fn compare_base_mask(a: &RefAdrSlice<'_>, b: &RefAdrSlice<'_>, netmask: i32) -> bool {
    // SAFETY: all pointers reference valid 4/16-byte arrays for the call.
    unsafe {
        ref_ip_compare_base_mask(
            a.kind,
            a.ip.as_ptr(),
            a.ip6.as_ptr(),
            a.port,
            b.kind,
            b.ip.as_ptr(),
            b.ip6.as_ptr(),
            b.port,
            netmask,
        ) != 0
    }
}

/// Wrapper around C `NET_CompareAdr`.
#[must_use]
pub fn compare_adr(a: &RefAdrSlice<'_>, b: &RefAdrSlice<'_>) -> bool {
    // SAFETY: all pointers reference valid 4/16-byte arrays for the call.
    unsafe {
        ref_ip_compare_adr(
            a.kind,
            a.ip.as_ptr(),
            a.ip6.as_ptr(),
            a.port,
            b.kind,
            b.ip.as_ptr(),
            b.ip6.as_ptr(),
            b.port,
        ) != 0
    }
}

/// Wrapper around C `NET_IsLocalAddress`.
#[must_use]
pub fn is_local(a: &RefAdrSlice<'_>) -> bool {
    // SAFETY: all pointers reference valid 4/16-byte arrays for the call.
    unsafe { ref_ip_is_local(a.kind, a.ip.as_ptr(), a.ip6.as_ptr(), a.port) != 0 }
}

/// Wrapper around C `NET_AdrToString` / `NET_AdrToStringwPort`.
#[must_use]
pub fn adr_to_string(a: &RefAdrSlice<'_>, with_port: bool) -> Vec<u8> {
    let mut out = [0_i8; 256];
    // SAFETY: all pointers reference valid arrays; out has 256 writable bytes.
    unsafe {
        ref_ip_adr_to_string(
            a.kind,
            a.ip.as_ptr(),
            a.ip6.as_ptr(),
            a.port,
            i32::from(with_port),
            out.as_mut_ptr(),
            256,
        );
    }
    // SAFETY: wrapper NUL-terminates out and returns its length.
    let bytes = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), out.len()) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].to_vec()
}

/// Wrapper around C `Sys_IsLANAddress`.
#[must_use]
pub fn is_lan(a: &RefAdrSlice<'_>) -> bool {
    // SAFETY: all pointers reference valid 4/16-byte arrays for the call.
    unsafe { ref_ip_is_lan(a.kind, a.ip.as_ptr(), a.ip6.as_ptr(), a.port) != 0 }
}

/// Wrapper around C `Sys_StringToAdr` (numeric addresses, explicit family).
#[must_use]
pub fn string_to_adr(s: &[u8], family: i32) -> Option<(i32, [u8; 4], [u8; 16])> {
    let cs = std::ffi::CString::new(s).unwrap_or_default();
    let mut ip = [0_u8; 4];
    let mut ip6 = [0_u8; 16];
    let mut kind = 0_i32;
    // SAFETY: pointers reference valid writable arrays; cs is NUL-terminated.
    let ok = unsafe {
        ref_ip_string_to_adr(
            cs.as_ptr(),
            family,
            ip.as_mut_ptr(),
            ip6.as_mut_ptr(),
            &raw mut kind,
        )
    };
    if ok == 0 { None } else { Some((kind, ip, ip6)) }
}
