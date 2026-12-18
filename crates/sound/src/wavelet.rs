//! Daubechies D4 wavelet compression, mu-law codec, and unified sound codec dispatcher
//! (`code/client/snd_wavelet.c`, `code/client/snd_codec.c`).
//!
//! Provides:
//! - Safe, 0-based Rust ports of ioquake3's Daubechies D4 (`daub4`) and multi-scale
//!   1-D wavelet transform (`wt1`), preserving C's double-precision intermediate sums.
//! - Bit-exact mu-law sample encoding/decoding (`encode_mulaw_sample`,
//!   `decode_mulaw_sample`), the 256-entry [`MuLawTable`] lookup table (`mulawToShort`),
//!   and error-diffused mu-law stream encoding (`encodeMuLaw`).
//! - Chunked wavelet + mu-law audio compression ([`WaveletChunk`], [`WaveletSound`],
//!   [`encode_wavelet_sound`], [`decode_wavelet_sound`]).
//! - Unified sound format detection and byte-buffer loading ([`SoundFormat`],
//!   [`DecodedAudio`], [`CodecError`], [`detect_sound_format`], [`load_sound_bytes`]).

use std::fmt;
use std::sync::LazyLock;

use crate::adpcm::{AdpcmSound, adpcm_encode_sound};
use crate::wav::{SoundError, parse_wav, resample_sfx};

/// Daubechies D4 wavelet filter coefficient `C0 = (1 + sqrt(3)) / (4 * sqrt(2))`.
pub const C0: f64 = 0.482_962_913_144_534_1;

/// Daubechies D4 wavelet filter coefficient `C1 = (3 + sqrt(3)) / (4 * sqrt(2))`.
pub const C1: f64 = 0.836_516_303_737_807_9;

/// Daubechies D4 wavelet filter coefficient `C2 = (3 - sqrt(3)) / (4 * sqrt(2))`.
pub const C2: f64 = 0.224_143_868_042_013_4;

/// Daubechies D4 wavelet filter coefficient `C3 = (1 - sqrt(3)) / (4 * sqrt(2))`.
pub const C3: f64 = -0.129_409_522_551_260_4;

/// Maximum number of PCM samples encoded in a single [`WaveletChunk`].
pub const WAVELET_CHUNK_SAMPLES: usize = 4096;

/// Number of significant bits required to represent each `0..=255` value
/// (`numBits` in `code/client/snd_wavelet.c`).
#[rustfmt::skip]
const NUM_BITS: [u8; 256] = [
    0, 1, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4,
    5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5,
    6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6,
    6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
    8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
    8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
    8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
    8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
    8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
    8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
    8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
];

/// Shared precomputed mu-law decode table (replaces C's `madeTable` / `mulawToShort`).
static MULAW_TABLE: LazyLock<MuLawTable> = LazyLock::new(MuLawTable::new);

/// Direction for Daubechies D4 wavelet transforms ([`daub4`] and [`wt1`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WaveletDirection {
    /// Forward analysis transform (`isign >= 0` in `code/client/snd_wavelet.c`).
    Forward,
    /// Inverse synthesis transform (`isign < 0` in `code/client/snd_wavelet.c`).
    Inverse,
}

/// Apply one level of the Daubechies D4 orthogonal wavelet transform in-place
/// to `data[..n]` (`daub4` in `code/client/snd_wavelet.c`).
///
/// The transform requires an even length `n >= 4` with `n <= data.len()`; calls
/// outside that domain return without modifying `data`.
pub fn daub4(data: &mut [f32], n: usize, direction: WaveletDirection) {
    if n < 4 || n > data.len() || !n.is_multiple_of(2) {
        return;
    }
    let mut scratch = vec![0.0_f32; n];
    daub4_with_scratch(data, n, direction, &mut scratch);
}

fn daub4_with_scratch(
    data: &mut [f32],
    n: usize,
    direction: WaveletDirection,
    scratch: &mut [f32],
) {
    if n < 4 || n > data.len() || n > scratch.len() || !n.is_multiple_of(2) {
        return;
    }

    let half = n >> 1;
    let src = &data[..n];
    let dst = &mut scratch[..n];

    match direction {
        WaveletDirection::Forward => {
            for idx in 0..(half - 1) {
                let pair = idx * 2;
                let s0 = f64::from(src[pair]);
                let s1 = f64::from(src[pair + 1]);
                let s2 = f64::from(src[pair + 2]);
                let s3 = f64::from(src[pair + 3]);
                dst[idx] = f64_to_f32(C0 * s0 + C1 * s1 + C2 * s2 + C3 * s3);
                dst[idx + half] = f64_to_f32(C3 * s0 - C2 * s1 + C1 * s2 - C0 * s3);
            }
            let s0 = f64::from(src[n - 2]);
            let s1 = f64::from(src[n - 1]);
            let s2 = f64::from(src[0]);
            let s3 = f64::from(src[1]);
            dst[half - 1] = f64_to_f32(C0 * s0 + C1 * s1 + C2 * s2 + C3 * s3);
            dst[n - 1] = f64_to_f32(C3 * s0 - C2 * s1 + C1 * s2 - C0 * s3);
        }
        WaveletDirection::Inverse => {
            let low_last = f64::from(src[half - 1]);
            let high_last = f64::from(src[n - 1]);
            let low_first = f64::from(src[0]);
            let high_first = f64::from(src[half]);
            dst[0] = f64_to_f32(C2 * low_last + C1 * high_last + C0 * low_first + C3 * high_first);
            dst[1] = f64_to_f32(C3 * low_last - C0 * high_last + C1 * low_first - C2 * high_first);

            for idx in 0..(half - 1) {
                let low0 = f64::from(src[idx]);
                let high0 = f64::from(src[idx + half]);
                let low1 = f64::from(src[idx + 1]);
                let high1 = f64::from(src[idx + half + 1]);
                let out_pair = (idx + 1) * 2;
                dst[out_pair] = f64_to_f32(C2 * low0 + C1 * high0 + C0 * low1 + C3 * high1);
                dst[out_pair + 1] = f64_to_f32(C3 * low0 - C0 * high0 + C1 * low1 - C2 * high1);
            }
        }
    }

    data[..n].copy_from_slice(dst);
}

/// Apply ioquake3's 3-level 1-D Daubechies D4 wavelet transform in-place to
/// `data[..n]` (`wt1` in `code/client/snd_wavelet.c`).
///
/// Mirrors ioquake3's `inverseStartLength = n / 4` schedule: forward passes run
/// at lengths `n`, `n / 2`, `n / 4` and inverse passes run in reverse order.
/// Returns without modifying `data` when `n < 4` or `n > data.len()`.
pub fn wt1(data: &mut [f32], n: usize, direction: WaveletDirection) {
    if n < 4 || n > data.len() {
        return;
    }

    let inverse_start_length = n / 4;
    let mut scratch = vec![0.0_f32; n];

    match direction {
        WaveletDirection::Forward => {
            let mut nn = n;
            while nn >= inverse_start_length {
                daub4_with_scratch(data, nn, WaveletDirection::Forward, &mut scratch);
                nn >>= 1;
            }
        }
        WaveletDirection::Inverse => {
            let mut nn = inverse_start_length;
            while nn <= n {
                daub4_with_scratch(data, nn, WaveletDirection::Inverse, &mut scratch);
                let Some(next) = nn.checked_shl(1) else {
                    break;
                };
                nn = next;
            }
        }
    }
}

/// Encode a 16-bit signed PCM sample into an 8-bit mu-law code
/// (`MuLawEncode` in `code/client/snd_wavelet.c`).
///
/// Uses `sample.unsigned_abs()` so `i16::MIN` (`-32768`) maps cleanly to the
/// maximum negative magnitude code (`0x80`) without signed negation overflow.
pub fn encode_mulaw_sample(sample: i16) -> u8 {
    let sign: u8 = if sample < 0 { 0 } else { 0x80 };
    let magnitude = u32::from(sample.unsigned_abs());
    let adjusted = (magnitude + 128 + 4).min(32_767);
    let bit_idx = usize::try_from((adjusted >> 7) & 0xff).unwrap_or(0);
    let exponent = NUM_BITS[bit_idx].saturating_sub(1);
    let mantissa_u32 = (adjusted >> u32::from(exponent + 3)) & 0xf;
    let mantissa = u8::try_from(mantissa_u32).unwrap_or(0);
    !(sign | (exponent << 4) | mantissa)
}

/// Decode an 8-bit mu-law code into a 16-bit signed PCM sample
/// (`MuLawDecode` in `code/client/snd_wavelet.c`).
///
/// Preserves ioquake3's exact formula `(mantissa << (exponent + 3)) - 128 - 4`
/// (including the `±4` offset at the zero-magnitude bins `0x7f -> -4` and
/// `0xff -> +4`).
pub fn decode_mulaw_sample(ulaw: u8) -> i16 {
    let inverted = !ulaw;
    let exponent = (inverted >> 4) & 0x7;
    let mantissa = (inverted & 0xf) + 16;
    // Maximum value is (31 << 10) - 132 = 31612, strictly within i16 bounds.
    let adjusted = (i16::from(mantissa) << u32::from(exponent + 3)) - 128 - 4;
    if (inverted & 0x80) != 0 {
        adjusted
    } else {
        -adjusted
    }
}

/// Build the 256-entry mu-law decode lookup table (`mulawToShort` in
/// `code/client/snd_wavelet.c`).
pub fn build_mulaw_decode_table() -> [i16; 256] {
    std::array::from_fn(|index| {
        let code = u8::try_from(index).unwrap_or(0);
        decode_mulaw_sample(code)
    })
}

/// Precomputed 256-entry mu-law decode lookup table (`mulawToShort` in
/// `code/client/snd_wavelet.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MuLawTable {
    decode_table: [i16; 256],
}

impl Default for MuLawTable {
    fn default() -> Self {
        Self::new()
    }
}

impl MuLawTable {
    /// Build a new [`MuLawTable`] populated by [`build_mulaw_decode_table`].
    pub fn new() -> Self {
        Self {
            decode_table: build_mulaw_decode_table(),
        }
    }

    /// Borrow the underlying 256-entry `mulawToShort` decode table.
    pub fn entries(&self) -> &[i16; 256] {
        &self.decode_table
    }

    /// Decode a single 8-bit mu-law code via the lookup table.
    pub fn decode(&self, ulaw: u8) -> i16 {
        self.decode_table[usize::from(ulaw)]
    }

    /// Encode a PCM slice into 8-bit mu-law codes with first-order quantization
    /// error feedback (`encodeMuLaw` in `code/client/snd_wavelet.c`).
    pub fn encode_stream(&self, samples: &[i16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples.len());
        let mut grade: i32 = 0;

        for &sample in samples {
            let shaped =
                (i32::from(sample) + grade).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
            let code = encode_mulaw_sample(clamp_i32_to_i16(shaped));
            grade = shaped - i32::from(self.decode(code));
            out.push(code);
        }

        out
    }

    /// Decode a mu-law byte stream back into 16-bit PCM samples
    /// (`decodeMuLaw` in `code/client/snd_wavelet.c`).
    pub fn decode_stream(&self, encoded: &[u8]) -> Vec<i16> {
        encoded.iter().map(|&code| self.decode(code)).collect()
    }
}

/// A single Daubechies D4 wavelet + mu-law compressed sound chunk.
///
/// Mirrors one `sndBuffer` node produced by `encodeWavelet` in
/// `code/client/snd_wavelet.c`, storing up to [`WAVELET_CHUNK_SAMPLES`] (4096)
/// PCM samples. Trailing chunks are zero-padded to an invertible `wt1` length
/// (`4` for `1..=4` samples, or the next multiple of `8`) while
/// [`sample_count`](Self::sample_count) preserves the exact unpadded sample
/// count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveletChunk {
    /// Number of valid output PCM samples represented by this chunk.
    pub sample_count: usize,
    /// Mu-law encoded forward-wavelet coefficients (`data.len() >= sample_count`).
    pub data: Vec<u8>,
}

impl WaveletChunk {
    /// Decode this chunk back into `sample_count` 16-bit PCM samples
    /// (`decodeWavelet` in `code/client/snd_wavelet.c`).
    pub fn decode(&self) -> Vec<i16> {
        decode_wavelet_chunk(self)
    }
}

/// Chunked Daubechies D4 wavelet + mu-law representation of a mono PCM sound.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WaveletSound {
    /// Total number of mono PCM samples across all chunks.
    pub total_samples: usize,
    /// Sequence of independently decodable [`WaveletChunk`] blocks.
    pub chunks: Vec<WaveletChunk>,
}

impl WaveletSound {
    /// Encode a mono 16-bit PCM slice into chunked wavelet blocks.
    pub fn encode(samples: &[i16]) -> Self {
        encode_wavelet_sound(samples)
    }

    /// Decode all chunks back into a flat mono `Vec<i16>`.
    pub fn decode(&self) -> Vec<i16> {
        decode_wavelet_sound(self)
    }

    /// Total number of encoded coefficient bytes across all chunks.
    pub fn encoded_bytes(&self) -> usize {
        self.chunks.iter().map(|chunk| chunk.data.len()).sum()
    }

    /// Return `true` if this sound contains zero samples.
    pub fn is_empty(&self) -> bool {
        self.total_samples == 0
    }
}

fn transform_len_for_chunk(sample_count: usize) -> usize {
    if sample_count == 0 {
        0
    } else if sample_count <= 4 {
        4
    } else {
        sample_count.next_multiple_of(8)
    }
}

/// Encode a mono 16-bit PCM buffer into [`WAVELET_CHUNK_SAMPLES`]-sized
/// Daubechies D4 + mu-law chunks (`encodeWavelet` in `code/client/snd_wavelet.c`).
pub fn encode_wavelet_sound(samples: &[i16]) -> WaveletSound {
    if samples.is_empty() {
        return WaveletSound::default();
    }

    let mut chunks = Vec::with_capacity(samples.len().div_ceil(WAVELET_CHUNK_SAMPLES));
    let mut wksp = Vec::new();

    for slice in samples.chunks(WAVELET_CHUNK_SAMPLES) {
        let transform_len = transform_len_for_chunk(slice.len());
        wksp.clear();
        wksp.resize(transform_len, 0.0_f32);
        for (dst, &sample) in wksp.iter_mut().zip(slice.iter()) {
            *dst = f32::from(sample);
        }

        wt1(&mut wksp, transform_len, WaveletDirection::Forward);

        let data: Vec<u8> = wksp
            .iter()
            .map(|&coeff| encode_mulaw_sample(clamp_f32_to_i16(coeff)))
            .collect();

        chunks.push(WaveletChunk {
            sample_count: slice.len(),
            data,
        });
    }

    WaveletSound {
        total_samples: samples.len(),
        chunks,
    }
}

/// Decode a single [`WaveletChunk`] back into `chunk.sample_count` 16-bit PCM
/// samples (`decodeWavelet` in `code/client/snd_wavelet.c`).
pub fn decode_wavelet_chunk(chunk: &WaveletChunk) -> Vec<i16> {
    if chunk.sample_count == 0 || chunk.data.is_empty() {
        return Vec::new();
    }

    let table = &*MULAW_TABLE;
    let transform_len = chunk.data.len();
    let mut wksp: Vec<f32> = chunk
        .data
        .iter()
        .map(|&code| f32::from(table.decode(code)))
        .collect();

    wt1(&mut wksp, transform_len, WaveletDirection::Inverse);

    let valid = chunk.sample_count.min(wksp.len());
    wksp[..valid]
        .iter()
        .map(|&sample| clamp_f32_to_i16(sample))
        .collect()
}

/// Decode all chunks in a [`WaveletSound`] back into a flat `Vec<i16>`.
pub fn decode_wavelet_sound(sound: &WaveletSound) -> Vec<i16> {
    let mut out = Vec::with_capacity(sound.total_samples);
    for chunk in &sound.chunks {
        out.extend(decode_wavelet_chunk(chunk));
    }
    out
}

/// Audio encoding/container format recognized by the unified codec dispatcher
/// (`code/client/snd_codec.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundFormat {
    /// Standard uncompressed RIFF/WAVE PCM (`.wav`).
    Wav,
    /// Chunked 4-bit IMA ADPCM encoding (`.adpcm` / `.ima`).
    Adpcm,
    /// Chunked Daubechies D4 wavelet + mu-law encoding (`.wavelet` / `.d4w`).
    Wavelet,
}

/// Decoded interleaved 16-bit PCM audio produced by [`load_sound_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedAudio {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Number of interleaved channels (`1` for mono, `2` for stereo).
    pub channels: u16,
    /// Interleaved 16-bit signed PCM sample buffer.
    pub samples: Vec<i16>,
}

impl DecodedAudio {
    /// Number of complete sample frames (`samples.len() / channels`).
    pub fn frame_count(&self) -> usize {
        self.samples
            .len()
            .checked_div(usize::from(self.channels))
            .unwrap_or(0)
    }

    /// Resample this audio buffer to `target_rate` Hz using [`resample_sfx`].
    #[must_use]
    pub fn resample(&self, target_rate: u32) -> Self {
        let samples = resample_sfx(&self.samples, self.sample_rate, self.channels, target_rate);
        Self {
            sample_rate: target_rate,
            channels: self.channels,
            samples,
        }
    }

    /// Compress mono audio into a [`WaveletSound`], returning `None` if
    /// `channels != 1`.
    pub fn to_wavelet(&self) -> Option<WaveletSound> {
        if self.channels == 1 {
            Some(encode_wavelet_sound(&self.samples))
        } else {
            None
        }
    }

    /// Compress mono audio into an [`AdpcmSound`], returning `None` if
    /// `channels != 1`.
    pub fn to_adpcm(&self) -> Option<AdpcmSound> {
        if self.channels == 1 {
            Some(adpcm_encode_sound(&self.samples))
        } else {
            None
        }
    }
}

/// Errors produced by the unified sound codec dispatcher (`code/client/snd_codec.c`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// Input byte slice was empty.
    EmptyInput,
    /// Neither magic bytes nor file extension identified a known format.
    UnknownFormat {
        /// Original filename supplied to the loader.
        filename: String,
    },
    /// Format was identified, but has no standalone raw-byte container decoder.
    UnsupportedFormat(SoundFormat),
    /// Caller requested resampling to a zero sample rate.
    InvalidTargetRate(u32),
    /// RIFF/WAVE parsing or PCM decoding failed.
    Wav(SoundError),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "empty sound input buffer"),
            Self::UnknownFormat { filename } => {
                write!(f, "unrecognized sound format for \"{filename}\"")
            }
            Self::UnsupportedFormat(format) => {
                write!(
                    f,
                    "sound format {format:?} does not support raw container loading"
                )
            }
            Self::InvalidTargetRate(rate) => {
                write!(f, "invalid target resample rate: {rate}")
            }
            Self::Wav(err) => write!(f, "WAV decode error: {err}"),
        }
    }
}

impl std::error::Error for CodecError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Wav(err) => Some(err),
            Self::EmptyInput
            | Self::UnknownFormat { .. }
            | Self::UnsupportedFormat(_)
            | Self::InvalidTargetRate(_) => None,
        }
    }
}

impl From<SoundError> for CodecError {
    fn from(err: SoundError) -> Self {
        Self::Wav(err)
    }
}

fn has_riff_wave_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && bytes.get(0..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WAVE")
}

fn filename_extension(filename: &str) -> Option<&str> {
    let base = filename.rsplit(['/', '\\']).next()?;
    let (_, ext) = base.rsplit_once('.')?;
    if ext.is_empty() { None } else { Some(ext) }
}

/// Detect the [`SoundFormat`] from leading magic bytes (`RIFF`..`WAVE`) with a
/// case-insensitive filename extension fallback (`S_CodecGetSound` in
/// `code/client/snd_codec.c`).
pub fn detect_sound_format(filename: &str, bytes: &[u8]) -> Option<SoundFormat> {
    if has_riff_wave_magic(bytes) {
        return Some(SoundFormat::Wav);
    }

    let ext = filename_extension(filename)?;
    if ext.eq_ignore_ascii_case("wav") || ext.eq_ignore_ascii_case("wave") {
        Some(SoundFormat::Wav)
    } else if ext.eq_ignore_ascii_case("adpcm") || ext.eq_ignore_ascii_case("ima") {
        Some(SoundFormat::Adpcm)
    } else if ext.eq_ignore_ascii_case("wavelet") || ext.eq_ignore_ascii_case("d4w") {
        Some(SoundFormat::Wavelet)
    } else {
        None
    }
}

/// Decode a sound asset from raw bytes by dispatching to the detected codec
/// (`S_CodecLoad` in `code/client/snd_codec.c`).
///
/// # Errors
///
/// Returns [`CodecError::EmptyInput`] if `bytes` is empty,
/// [`CodecError::UnknownFormat`] if neither magic bytes nor extension match a
/// known codec, [`CodecError::UnsupportedFormat`] for formats without a
/// standalone byte-container decoder, or [`CodecError::Wav`] if RIFF/WAVE
/// parsing fails.
pub fn load_sound_bytes(filename: &str, bytes: &[u8]) -> Result<DecodedAudio, CodecError> {
    if bytes.is_empty() {
        return Err(CodecError::EmptyInput);
    }

    match detect_sound_format(filename, bytes) {
        Some(SoundFormat::Wav) => {
            let (info, samples) = parse_wav(bytes)?;
            Ok(DecodedAudio {
                sample_rate: info.rate,
                channels: info.channels,
                samples,
            })
        }
        Some(format @ (SoundFormat::Adpcm | SoundFormat::Wavelet)) => {
            Err(CodecError::UnsupportedFormat(format))
        }
        None => Err(CodecError::UnknownFormat {
            filename: filename.to_owned(),
        }),
    }
}

/// Decode a sound asset from raw bytes and resample it to `target_rate` Hz.
///
/// # Errors
///
/// Returns [`CodecError::InvalidTargetRate`] if `target_rate == 0`, or any
/// [`CodecError`] reported by [`load_sound_bytes`].
pub fn load_sound_bytes_resampled(
    filename: &str,
    bytes: &[u8],
    target_rate: u32,
) -> Result<DecodedAudio, CodecError> {
    if target_rate == 0 {
        return Err(CodecError::InvalidTargetRate(target_rate));
    }

    let decoded = load_sound_bytes(filename, bytes)?;
    if decoded.sample_rate == target_rate {
        Ok(decoded)
    } else {
        Ok(decoded.resample(target_rate))
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C daub4 evaluating double-precision D4 sums and rounding to float"
)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "value is explicitly checked for finiteness and clamped to i16::MIN..=i16::MAX before truncating"
)]
fn clamp_f32_to_i16(value: f32) -> i16 {
    if !value.is_finite() {
        return if value.is_nan() {
            0
        } else if value.is_sign_negative() {
            i16::MIN
        } else {
            i16::MAX
        };
    }
    value.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

fn clamp_i32_to_i16(value: i32) -> i16 {
    let clamped = value.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    i16::try_from(clamped).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
}
