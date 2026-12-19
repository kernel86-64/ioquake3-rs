//! Dynamic Ogg Vorbis (`.ogg`) audio decoding via system `libvorbisfile`
//! (`code/client/snd_codec_ogg.c`).
//!
//! Uses POSIX `dlopen`/`dlsym` on Unix/macOS and Win32 `kernel32` `LoadLibraryA`/
//! `GetProcAddress` on Windows so `ioq3-sound` requires zero external Cargo crates
//! and degrades cleanly with [`VorbisError::LibraryUnavailable`] if `libvorbisfile`
//! is not installed on the host machine.

use std::fmt;

use crate::wav::{SoundError, parse_wav};

/// Decoded interleaved signed 16-bit PCM audio buffer returned by WAV and Ogg Vorbis codecs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedPcm {
    /// Sample rate in Hz (for example `22050`, `44100`, or `48000`).
    pub sample_rate: u32,
    /// Number of interleaved audio channels (`1` for mono, `2` for stereo).
    pub channels: u16,
    /// Interleaved signed 16-bit PCM samples (`frames * channels`).
    pub samples: Vec<i16>,
}

/// Errors produced when decoding an Ogg Vorbis bitstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VorbisError {
    /// System `libvorbisfile` shared library could not be dynamically loaded.
    LibraryUnavailable,
    /// Input is empty or does not start with the `"OggS"` container capture pattern.
    InvalidOggData,
    /// `ov_open_callbacks` rejected the bitstream with the given status code.
    OpenFailed(i32),
    /// `ov_info` returned a null pointer or missing stream metadata.
    MissingStreamInfo,
    /// Stream declared an unsupported channel count (expected `1` or `2`).
    UnsupportedChannels(i32),
    /// Stream declared a non-positive or out-of-range sample rate.
    UnsupportedSampleRate(i64),
    /// `ov_read` returned a fatal decode error status code.
    DecodeFailed(i32),
    /// Stream exceeded the safety sample cap while decoding.
    StreamTooLarge,
    /// Stream decoded to zero PCM frames.
    EmptyStream,
}

impl fmt::Display for VorbisError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LibraryUnavailable => {
                write!(
                    f,
                    "Ogg Vorbis decoder unavailable (libvorbisfile not found)"
                )
            }
            Self::InvalidOggData => write!(f, "invalid Ogg Vorbis data (missing \"OggS\" header)"),
            Self::OpenFailed(code) => write!(f, "ov_open_callbacks failed with code {code}"),
            Self::MissingStreamInfo => write!(f, "missing Ogg Vorbis stream info"),
            Self::UnsupportedChannels(ch) => {
                write!(f, "unsupported Ogg Vorbis channel count: {ch}")
            }
            Self::UnsupportedSampleRate(rate) => {
                write!(f, "unsupported Ogg Vorbis sample rate: {rate}")
            }
            Self::DecodeFailed(code) => write!(f, "ov_read failed with code {code}"),
            Self::StreamTooLarge => write!(f, "Ogg Vorbis stream exceeds maximum PCM size"),
            Self::EmptyStream => write!(f, "Ogg Vorbis stream contained no PCM frames"),
        }
    }
}

impl std::error::Error for VorbisError {}

/// Unified error returned by [`decode_audio_bytes`] for WAV and Ogg Vorbis assets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioDecodeError {
    /// RIFF/WAVE decoding error.
    Wav(SoundError),
    /// Ogg Vorbis decoding error.
    Vorbis(VorbisError),
}

impl fmt::Display for AudioDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wav(err) => fmt::Display::fmt(err, f),
            Self::Vorbis(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl std::error::Error for AudioDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Wav(err) => Some(err),
            Self::Vorbis(err) => Some(err),
        }
    }
}

impl From<SoundError> for AudioDecodeError {
    fn from(err: SoundError) -> Self {
        Self::Wav(err)
    }
}

impl From<VorbisError> for AudioDecodeError {
    fn from(err: VorbisError) -> Self {
        Self::Vorbis(err)
    }
}

/// Decode either an Ogg Vorbis (`"OggS"`) or RIFF/WAVE (`"RIFF"`) audio buffer into
/// interleaved signed 16-bit PCM.
///
/// # Errors
///
/// Returns [`AudioDecodeError::Vorbis`] when `bytes` begins with `"OggS"` and Ogg Vorbis
/// decoding fails (or `libvorbisfile` is unavailable), or [`AudioDecodeError::Wav`] when
/// WAV parsing fails.
pub fn decode_audio_bytes(bytes: &[u8]) -> Result<DecodedPcm, AudioDecodeError> {
    if bytes.starts_with(b"OggS") {
        return Ok(decode_ogg_vorbis(bytes)?);
    }
    let (info, samples) = parse_wav(bytes)?;
    Ok(DecodedPcm {
        sample_rate: info.rate,
        channels: info.channels,
        samples,
    })
}

/// Return `true` if system `libvorbisfile` is available for runtime Ogg Vorbis decoding.
pub fn is_vorbis_decoder_available() -> bool {
    imp::is_available()
}

/// Decode an in-memory Ogg Vorbis file into interleaved signed 16-bit PCM samples.
///
/// Mirrors `S_OGG_CodecLoad` in `code/client/snd_codec_ogg.c` by opening an in-memory
/// seekable cursor via `ov_open_callbacks` and draining all 16-bit signed PCM frames.
///
/// # Errors
///
/// Returns [`VorbisError`] if `libvorbisfile` is unavailable, `bytes` is not valid Ogg
/// Vorbis data, the stream has unsupported channel count or sample rate, or decoding fails.
pub fn decode_ogg_vorbis(bytes: &[u8]) -> Result<DecodedPcm, VorbisError> {
    if bytes.len() < 4 || !bytes.starts_with(b"OggS") {
        return Err(VorbisError::InvalidOggData);
    }
    imp::decode(bytes)
}

#[cfg(any(unix, target_os = "windows"))]
mod imp {
    use std::ffi::{c_char, c_int, c_long, c_void};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::OnceLock;

    use super::{DecodedPcm, VorbisError};

    #[cfg(unix)]
    mod platform_dl {
        use std::ffi::{CStr, c_char, c_int, c_void};

        /// `RTLD_NOW` flag for POSIX `dlopen` (matches glibc Linux and macOS `<dlfcn.h>`).
        const RTLD_NOW: c_int = 2;

        #[cfg_attr(target_os = "linux", link(name = "dl"))]
        unsafe extern "C" {
            fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        }

        #[cfg(target_os = "macos")]
        pub(super) const VORBIS_LIB_NAMES: &[&CStr] =
            &[c"libvorbisfile.3.dylib", c"libvorbisfile.dylib"];

        #[cfg(not(target_os = "macos"))]
        pub(super) const VORBIS_LIB_NAMES: &[&CStr] = &[c"libvorbisfile.so.3", c"libvorbisfile.so"];

        pub(super) fn open_library(name: &CStr) -> *mut c_void {
            // SAFETY: `name` is a valid NUL-terminated C string and `RTLD_NOW` is a valid
            // `dlopen` mode flag. Returned handle is intentionally kept open for process lifetime
            // so resolved function pointers remain valid across calls.
            unsafe { dlopen(name.as_ptr(), RTLD_NOW) }
        }

        pub(super) fn resolve_symbol(handle: *mut c_void, name: &CStr) -> Option<*mut c_void> {
            // SAFETY: `handle` is a live non-null shared-library handle returned by `dlopen`,
            // and `name` is a valid NUL-terminated C string.
            let sym = unsafe { dlsym(handle, name.as_ptr()) };
            if sym.is_null() { None } else { Some(sym) }
        }
    }

    #[cfg(target_os = "windows")]
    mod platform_dl {
        use std::ffi::{CStr, c_char, c_void};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryA(lp_lib_file_name: *const c_char) -> *mut c_void;
            fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
        }

        pub(super) const VORBIS_LIB_NAMES: &[&CStr] = &[
            c"libvorbisfile-3.dll",
            c"vorbisfile.dll",
            c"libvorbisfile.dll",
        ];

        pub(super) fn open_library(name: &CStr) -> *mut c_void {
            // SAFETY: `name` is a valid NUL-terminated ASCII DLL name. The returned module
            // handle is intentionally kept loaded for process lifetime so resolved function
            // pointers remain valid across calls.
            unsafe { LoadLibraryA(name.as_ptr()) }
        }

        pub(super) fn resolve_symbol(handle: *mut c_void, name: &CStr) -> Option<*mut c_void> {
            // SAFETY: `handle` is a live non-null module handle returned by `LoadLibraryA`,
            // and `name` is a valid NUL-terminated ASCII export name.
            let sym = unsafe { GetProcAddress(handle, name.as_ptr()) };
            if sym.is_null() { None } else { Some(sym) }
        }
    }

    #[cfg(all(unix, target_pointer_width = "64"))]
    const fn c_long_to_i64(value: c_long) -> i64 {
        value
    }

    #[cfg(not(all(unix, target_pointer_width = "64")))]
    fn c_long_to_i64(value: c_long) -> i64 {
        i64::from(value)
    }

    #[cfg(all(unix, target_pointer_width = "64"))]
    fn c_long_to_i32_or_min(value: c_long) -> i32 {
        i32::try_from(value).unwrap_or(i32::MIN)
    }

    #[cfg(not(all(unix, target_pointer_width = "64")))]
    const fn c_long_to_i32_or_min(value: c_long) -> i32 {
        value
    }

    /// `SEEK_SET` / `SEEK_CUR` / `SEEK_END` constants for `ov_callbacks::seek_func`.
    const SEEK_SET: c_int = 0;
    const SEEK_CUR: c_int = 1;
    const SEEK_END: c_int = 2;

    /// `OV_HOLE` status code from `vorbis/codec.h` indicating a non-fatal gap in Ogg pages.
    const OV_HOLE: c_long = -3;

    /// Upper bound on decoded `i16` samples (~128 MiB PCM, ~11 minutes of 48 kHz stereo)
    /// to prevent malformed streams from causing unbounded memory allocation.
    const MAX_DECODED_SAMPLES: usize = 64 * 1024 * 1024;

    /// Upper bound for pre-allocating `Vec<i16>` from `ov_pcm_total` metadata.
    const MAX_PREALLOC_SAMPLES: usize = 8 * 1024 * 1024;

    /// Chunk buffer size in bytes for each `ov_read` call (`4096` `i16` samples).
    const READ_CHUNK_BYTES: usize = 8192;

    /// Opaque storage large enough and over-aligned for `OggVorbis_File` (`944` bytes,
    /// `8`-byte aligned on 64-bit Linux; `<= 944` bytes on Windows and macOS).
    #[repr(C, align(16))]
    struct OggVorbisFileBuf {
        bytes: [u8; 2048],
    }

    impl OggVorbisFileBuf {
        const fn zeroed() -> Self {
            Self { bytes: [0; 2048] }
        }
    }

    /// C ABI layout of `vorbis_info` (`<vorbis/codec.h>`).
    #[repr(C)]
    struct VorbisInfo {
        version: c_int,
        channels: c_int,
        rate: c_long,
        bitrate_upper: c_long,
        bitrate_nominal: c_long,
        bitrate_lower: c_long,
        bitrate_window: c_long,
        codec_setup: *mut c_void,
    }

    /// C ABI layout of `ov_callbacks` (`<vorbis/vorbisfile.h>`).
    #[repr(C)]
    struct OvCallbacks {
        read: Option<unsafe extern "C" fn(*mut c_void, usize, usize, *mut c_void) -> usize>,
        seek: Option<unsafe extern "C" fn(*mut c_void, i64, c_int) -> c_int>,
        close: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
        tell: Option<unsafe extern "C" fn(*mut c_void) -> c_long>,
    }

    type OvOpenCallbacksFn = unsafe extern "C" fn(
        *mut c_void,
        *mut OggVorbisFileBuf,
        *const c_char,
        c_long,
        OvCallbacks,
    ) -> c_int;
    type OvInfoFn = unsafe extern "C" fn(*mut OggVorbisFileBuf, c_int) -> *const VorbisInfo;
    type OvPcmTotalFn = unsafe extern "C" fn(*mut OggVorbisFileBuf, c_int) -> i64;
    type OvReadFn = unsafe extern "C" fn(
        *mut OggVorbisFileBuf,
        *mut c_char,
        c_int,
        c_int,
        c_int,
        c_int,
        *mut c_int,
    ) -> c_long;
    type OvClearFn = unsafe extern "C" fn(*mut OggVorbisFileBuf) -> c_int;

    /// Function table resolved once from `libvorbisfile` for the lifetime of the process.
    #[derive(Clone, Copy)]
    struct VorbisLib {
        open_callbacks: OvOpenCallbacksFn,
        info: OvInfoFn,
        pcm_total: OvPcmTotalFn,
        read: OvReadFn,
        clear: OvClearFn,
    }

    static VORBIS_LIB: OnceLock<Option<VorbisLib>> = OnceLock::new();

    fn load_vorbis_lib() -> Option<VorbisLib> {
        let mut handle = std::ptr::null_mut();
        for &lib_name in platform_dl::VORBIS_LIB_NAMES {
            let candidate = platform_dl::open_library(lib_name);
            if !candidate.is_null() {
                handle = candidate;
                break;
            }
        }
        if handle.is_null() {
            return None;
        }

        let open_ptr = platform_dl::resolve_symbol(handle, c"ov_open_callbacks")?;
        let info_ptr = platform_dl::resolve_symbol(handle, c"ov_info")?;
        let total_ptr = platform_dl::resolve_symbol(handle, c"ov_pcm_total")?;
        let read_ptr = platform_dl::resolve_symbol(handle, c"ov_read")?;
        let clear_ptr = platform_dl::resolve_symbol(handle, c"ov_clear")?;

        // SAFETY: `open_ptr` was dynamically resolved for `ov_open_callbacks` from `libvorbisfile`,
        // whose C ABI signature matches `OvOpenCallbacksFn`.
        let ov_open_callbacks: OvOpenCallbacksFn = unsafe { std::mem::transmute(open_ptr) };
        // SAFETY: `info_ptr` was dynamically resolved for `ov_info` from `libvorbisfile`,
        // whose C ABI signature matches `OvInfoFn`.
        let ov_info: OvInfoFn = unsafe { std::mem::transmute(info_ptr) };
        // SAFETY: `total_ptr` was dynamically resolved for `ov_pcm_total` from `libvorbisfile`,
        // whose C ABI signature matches `OvPcmTotalFn`.
        let ov_pcm_total: OvPcmTotalFn = unsafe { std::mem::transmute(total_ptr) };
        // SAFETY: `read_ptr` was dynamically resolved for `ov_read` from `libvorbisfile`,
        // whose C ABI signature matches `OvReadFn`.
        let ov_read: OvReadFn = unsafe { std::mem::transmute(read_ptr) };
        // SAFETY: `clear_ptr` was dynamically resolved for `ov_clear` from `libvorbisfile`,
        // whose C ABI signature matches `OvClearFn`.
        let ov_clear: OvClearFn = unsafe { std::mem::transmute(clear_ptr) };

        Some(VorbisLib {
            open_callbacks: ov_open_callbacks,
            info: ov_info,
            pcm_total: ov_pcm_total,
            read: ov_read,
            clear: ov_clear,
        })
    }

    fn vorbis_lib() -> Option<VorbisLib> {
        *VORBIS_LIB.get_or_init(load_vorbis_lib)
    }

    pub(super) fn is_available() -> bool {
        vorbis_lib().is_some()
    }

    struct MemCursor<'a> {
        data: &'a [u8],
        pos: usize,
    }

    /// `fread`-compatible callback reading from an in-memory [`MemCursor`].
    unsafe extern "C" fn cb_read(
        ptr: *mut c_void,
        size: usize,
        nmemb: usize,
        datasource: *mut c_void,
    ) -> usize {
        if ptr.is_null() || datasource.is_null() || size == 0 || nmemb == 0 {
            return 0;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: `datasource` points to a live, exclusively accessed `MemCursor` owned
            // by `VorbisFileGuard` on the calling thread for the duration of this `ov_*` call.
            let cursor = unsafe { &mut *datasource.cast::<MemCursor<'_>>() };
            let remaining = cursor.data.len().saturating_sub(cursor.pos);
            let requested = size.saturating_mul(nmemb);
            let avail_bytes = remaining.min(requested);
            let elements = avail_bytes / size;
            let to_copy = elements * size;
            if to_copy == 0 {
                return 0;
            }
            let src = cursor.data[cursor.pos..].as_ptr();
            let dst = ptr.cast::<u8>();
            // SAFETY: `src` is valid for `to_copy` readable bytes within `cursor.data`,
            // `dst` is caller-owned writable buffer of at least `size * nmemb >= to_copy` bytes,
            // and the two allocations do not overlap.
            unsafe { std::ptr::copy_nonoverlapping(src, dst, to_copy) };
            cursor.pos += to_copy;
            elements
        }));
        result.unwrap_or(0)
    }

    /// `fseek`-compatible callback seeking within an in-memory [`MemCursor`].
    unsafe extern "C" fn cb_seek(datasource: *mut c_void, offset: i64, whence: c_int) -> c_int {
        if datasource.is_null() {
            return -1;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: `datasource` points to a live, exclusively accessed `MemCursor` owned
            // by `VorbisFileGuard` on the calling thread for the duration of this `ov_*` call.
            let cursor = unsafe { &mut *datasource.cast::<MemCursor<'_>>() };
            let Ok(len_i128) = i128::try_from(cursor.data.len()) else {
                return -1;
            };
            let Ok(pos_i128) = i128::try_from(cursor.pos) else {
                return -1;
            };
            let base = match whence {
                SEEK_SET => 0_i128,
                SEEK_CUR => pos_i128,
                SEEK_END => len_i128,
                _ => return -1,
            };
            let target = base + i128::from(offset);
            if target < 0 || target > len_i128 {
                return -1;
            }
            let Ok(next_pos) = usize::try_from(target) else {
                return -1;
            };
            cursor.pos = next_pos;
            0
        }));
        result.unwrap_or(-1)
    }

    /// `fclose`-compatible callback (no-op because Rust owns the underlying slice).
    unsafe extern "C" fn cb_close(_datasource: *mut c_void) -> c_int {
        0
    }

    /// `ftell`-compatible callback returning the current byte offset of [`MemCursor`].
    unsafe extern "C" fn cb_tell(datasource: *mut c_void) -> c_long {
        if datasource.is_null() {
            return -1;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: `datasource` points to a live `MemCursor` owned by `VorbisFileGuard`
            // on the calling thread for the duration of this `ov_*` call.
            let cursor = unsafe { &*datasource.cast::<MemCursor<'_>>() };
            c_long::try_from(cursor.pos).unwrap_or(-1)
        }));
        result.unwrap_or(-1)
    }

    /// RAII guard owning both the heap-allocated `OggVorbis_File` and its `MemCursor`,
    /// guaranteeing `ov_clear` runs before `MemCursor` is dropped.
    struct VorbisFileGuard<'a> {
        lib: VorbisLib,
        vf: Box<OggVorbisFileBuf>,
        _cursor: Box<MemCursor<'a>>,
        opened: bool,
    }

    impl<'a> VorbisFileGuard<'a> {
        fn open(lib: VorbisLib, bytes: &'a [u8]) -> Result<Self, VorbisError> {
            let mut vf = Box::new(OggVorbisFileBuf::zeroed());
            let mut cursor = Box::new(MemCursor {
                data: bytes,
                pos: 0,
            });
            let callbacks = OvCallbacks {
                read: Some(cb_read),
                seek: Some(cb_seek),
                close: Some(cb_close),
                tell: Some(cb_tell),
            };
            let ds_ptr = std::ptr::from_mut(cursor.as_mut()).cast::<c_void>();
            let vf_ptr = std::ptr::from_mut(vf.as_mut());

            // SAFETY: `ds_ptr` points to a heap-allocated `MemCursor` kept alive inside
            // `VorbisFileGuard` until after `ov_clear`; `vf_ptr` points to a zeroed,
            // 16-byte-aligned 2048-byte buffer (`sizeof(OggVorbis_File) == 944`);
            // `callbacks` are valid C ABI functions that never unwind.
            let rc =
                unsafe { (lib.open_callbacks)(ds_ptr, vf_ptr, std::ptr::null(), 0, callbacks) };
            if rc != 0 {
                return Err(VorbisError::OpenFailed(rc));
            }
            Ok(Self {
                lib,
                vf,
                _cursor: cursor,
                opened: true,
            })
        }

        fn stream_metadata(&mut self) -> Result<(u32, u16, usize), VorbisError> {
            let vf_ptr = std::ptr::from_mut(self.vf.as_mut());
            // SAFETY: `vf_ptr` is an opened `OggVorbis_File` owned exclusively by `self`.
            let info_ptr = unsafe { (self.lib.info)(vf_ptr, -1) };
            if info_ptr.is_null() {
                return Err(VorbisError::MissingStreamInfo);
            }
            // SAFETY: `info_ptr` is non-null and points to `libvorbisfile`-owned `vorbis_info`
            // valid until the next `ov_clear` or bitstream change.
            let info = unsafe { &*info_ptr };

            let channels: u16 = match info.channels {
                1 => 1,
                2 => 2,
                other => return Err(VorbisError::UnsupportedChannels(other)),
            };
            let rate_i64 = c_long_to_i64(info.rate);
            let sample_rate = u32::try_from(rate_i64)
                .ok()
                .filter(|&rate| rate > 0)
                .ok_or(VorbisError::UnsupportedSampleRate(rate_i64))?;

            // SAFETY: `vf_ptr` is an opened `OggVorbis_File` owned exclusively by `self`.
            let total_frames = unsafe { (self.lib.pcm_total)(vf_ptr, -1) };
            let prealloc = usize::try_from(total_frames)
                .ok()
                .map_or(0, |frames| frames.saturating_mul(usize::from(channels)))
                .min(MAX_PREALLOC_SAMPLES);

            Ok((sample_rate, channels, prealloc))
        }

        fn read_chunk(&mut self, buf: &mut [u8], bitstream: &mut c_int) -> c_long {
            let vf_ptr = std::ptr::from_mut(self.vf.as_mut());
            let buf_ptr = buf.as_mut_ptr().cast::<c_char>();
            let buf_len = c_int::try_from(buf.len()).unwrap_or(c_int::MAX);
            let big_endian = c_int::from(cfg!(target_endian = "big"));
            let bs_ptr = std::ptr::from_mut(bitstream);
            // SAFETY: `vf_ptr` is an opened `OggVorbis_File`, `buf_ptr` points to `buf_len`
            // writable bytes, and `bs_ptr` points to a valid `c_int`.
            unsafe { (self.lib.read)(vf_ptr, buf_ptr, buf_len, big_endian, 2, 1, bs_ptr) }
        }
    }

    impl Drop for VorbisFileGuard<'_> {
        fn drop(&mut self) {
            if self.opened {
                let vf_ptr = std::ptr::from_mut(self.vf.as_mut());
                // SAFETY: `vf_ptr` was initialized by a successful `ov_open_callbacks` call
                // and is cleared exactly once here while `self._cursor` is still alive.
                let _ = unsafe { (self.lib.clear)(vf_ptr) };
                self.opened = false;
            }
        }
    }

    pub(super) fn decode(bytes: &[u8]) -> Result<DecodedPcm, VorbisError> {
        let lib = vorbis_lib().ok_or(VorbisError::LibraryUnavailable)?;
        let mut guard = VorbisFileGuard::open(lib, bytes)?;
        let (sample_rate, channels, prealloc) = guard.stream_metadata()?;

        let mut samples = Vec::with_capacity(prealloc);
        let mut chunk = [0_u8; READ_CHUNK_BYTES];
        let mut bitstream: c_int = 0;

        loop {
            let n = guard.read_chunk(&mut chunk, &mut bitstream);
            if n == 0 {
                break;
            }
            if n == OV_HOLE {
                continue;
            }
            if n < 0 {
                let code = c_long_to_i32_or_min(n);
                return Err(VorbisError::DecodeFailed(code));
            }
            let Ok(byte_len) = usize::try_from(n) else {
                return Err(VorbisError::DecodeFailed(-1));
            };
            if byte_len > chunk.len() || !byte_len.is_multiple_of(2) {
                return Err(VorbisError::DecodeFailed(-1));
            }
            let sample_count = byte_len / 2;
            if samples.len().saturating_add(sample_count) > MAX_DECODED_SAMPLES {
                return Err(VorbisError::StreamTooLarge);
            }
            for pair in chunk[..byte_len].as_chunks::<2>().0 {
                samples.push(i16::from_ne_bytes(*pair));
            }
        }

        if samples.is_empty() {
            return Err(VorbisError::EmptyStream);
        }

        Ok(DecodedPcm {
            sample_rate,
            channels,
            samples,
        })
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
mod imp {
    use super::{DecodedPcm, VorbisError};

    pub(super) fn is_available() -> bool {
        false
    }

    pub(super) fn decode(_bytes: &[u8]) -> Result<DecodedPcm, VorbisError> {
        Err(VorbisError::LibraryUnavailable)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn rejects_empty_and_malformed_ogg_inputs_safely() {
        assert_eq!(decode_ogg_vorbis(b""), Err(VorbisError::InvalidOggData));
        assert_eq!(decode_ogg_vorbis(b"RIFF"), Err(VorbisError::InvalidOggData));

        let err = decode_ogg_vorbis(b"OggSfake_corrupt_stream")
            .expect_err("corrupt Ogg payload must fail cleanly");
        assert!(
            matches!(
                err,
                VorbisError::OpenFailed(_) | VorbisError::LibraryUnavailable
            ),
            "unexpected error for corrupt Ogg payload: {err:?}"
        );
    }

    #[test]
    fn decode_audio_bytes_dispatches_wav_and_rejects_corrupt_ogg() {
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVEfmt ");
        body.extend_from_slice(&16_u32.to_le_bytes());
        body.extend_from_slice(&1_u16.to_le_bytes());
        body.extend_from_slice(&2_u16.to_le_bytes());
        body.extend_from_slice(&22_050_u32.to_le_bytes());
        body.extend_from_slice(&(22_050_u32 * 4).to_le_bytes());
        body.extend_from_slice(&4_u16.to_le_bytes());
        body.extend_from_slice(&16_u16.to_le_bytes());
        body.extend_from_slice(b"data");
        body.extend_from_slice(&8_u32.to_le_bytes());
        for s in [1_000_i16, -1_000, 2_000, -2_000] {
            body.extend_from_slice(&s.to_le_bytes());
        }
        let mut wav = Vec::from(*b"RIFF");
        wav.extend_from_slice(
            &u32::try_from(body.len())
                .expect("wav body fits in u32")
                .to_le_bytes(),
        );
        wav.extend_from_slice(&body);

        let decoded = decode_audio_bytes(&wav).expect("valid WAV must decode");
        assert_eq!(decoded.sample_rate, 22_050);
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.samples, vec![1_000, -1_000, 2_000, -2_000]);

        let err = decode_audio_bytes(b"OggSbroken").expect_err("broken Ogg must return error");
        assert!(
            matches!(err, AudioDecodeError::Vorbis(_)),
            "OggS prefix must route to Vorbis error: {err:?}"
        );
    }

    #[test]
    fn decodes_audible_440hz_ogg_vorbis_fixture_to_nonzero_stereo_pcm() {
        if !is_vorbis_decoder_available() {
            eprintln!("skipping Ogg Vorbis fixture decode test: libvorbisfile not available");
            return;
        }
        let ogg_bytes = include_bytes!("../tests/fixtures/tone_440hz.ogg");
        let decoded = decode_ogg_vorbis(ogg_bytes).expect("tone_440hz.ogg fixture must decode");
        assert_eq!(decoded.sample_rate, 22_050);
        assert_eq!(decoded.channels, 2);
        assert!(decoded.samples.len() >= 4_000);
        let peak = decoded
            .samples
            .iter()
            .map(|s| s.unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(
            peak > 10_000,
            "decoded 440 Hz Ogg Vorbis fixture must have loud PCM amplitude, got peak={peak}"
        );
    }

    #[test]
    fn decodes_real_jukebox_end_ogg_from_baseq3_pk3_if_present() {
        let basedir = Path::new(ioq3_qcommon::pak::DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            return;
        }
        let Ok(paks) = ioq3_qcommon::pak::PakSet::open(basedir) else {
            return;
        };
        let Ok(Some(ogg_bytes)) = paks.read_file("music/jukebox/end.ogg") else {
            return;
        };
        if !is_vorbis_decoder_available() {
            eprintln!("skipping real Ogg Vorbis decode test: libvorbisfile not available");
            return;
        }

        let decoded = decode_ogg_vorbis(&ogg_bytes)
            .expect("music/jukebox/end.ogg from ~a51~+ui~002.pk3 must decode cleanly");
        assert!(
            decoded.sample_rate >= 8_000,
            "unexpected sample rate {}",
            decoded.sample_rate
        );
        assert!(
            decoded.channels == 1 || decoded.channels == 2,
            "unexpected channels {}",
            decoded.channels
        );
        assert!(
            !decoded.samples.is_empty(),
            "decoded Ogg Vorbis stream must contain PCM frames"
        );
        let via_dispatch = decode_audio_bytes(&ogg_bytes).expect("decode_audio_bytes Ogg dispatch");
        assert_eq!(via_dispatch, decoded);
    }
}
