//! Streaming audio codec interface, `ResampleSfx` / cubic Hermite resampling,
//! storage compression adapters, and sound memory cache eviction
//! (`code/client/snd_codec.c`, `code/client/snd_codec_wav.c`, `code/client/snd_mem.c`,
//! `code/client/snd_dma.c`).
//!
//! This module provides three composable audio subsystems built on top of
//! [`crate::wav`], [`crate::adpcm`], and [`crate::wavelet`]:
//!
//! - **Streaming codecs** ([`StreamInfo`], [`AudioStream`], [`WavStream`],
//!   [`MemoryPcmStream`]): incremental RIFF/WAVE header parsing and chunked PCM
//!   streaming without loading the full payload into RAM, plus rewindable
//!   in-memory streams for decoded IMA ADPCM and wavelet assets.
//! - **Sample-rate resampling & storage codecs** ([`ResampleQuality`],
//!   [`resample_mono_i16`], [`resample_stereo_i16`], [`SfxCompression`],
//!   [`EncodedSfx`], [`encode_storage_format`], [`decode_storage_format`]):
//!   ports ioquake3's `ResampleSfx` alongside linear and 4-point Catmull-Rom
//!   cubic Hermite interpolation, and bridges in-memory compression formats.
//! - **Budgeted sound memory cache** ([`DEFAULT_SOUND_CACHE_BYTES`],
//!   [`SfxCacheEntry`], [`SoundMemoryCache`]): enforces a configurable byte
//!   budget with deterministic LRU eviction (`S_FreeOldestSound`), pinned-entry
//!   protection, and hit/miss/eviction metrics.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

use crate::adpcm::{
    ADPCM_CHUNK_SAMPLES, AdpcmSound, AdpcmState, adpcm_decode_sound, adpcm_encode_sound,
};
pub use crate::wav::SoundError;
use crate::wav::WAV_FORMAT_PCM;
use crate::wavelet::{
    WAVELET_CHUNK_SAMPLES, WaveletSound, decode_wavelet_sound, encode_wavelet_sound,
};

/// Default sound memory cache budget in bytes (`8 MiB`, matching `DEF_COMSOUNDMEGS "8"` in
/// `code/client/snd_mem.c`).
pub const DEFAULT_SOUND_CACHE_BYTES: usize = 8 * 1024 * 1024;

/// Stack-allocated read buffer size in bytes for incremental [`WavStream`] reads.
///
/// `4096` is evenly divisible by all valid PCM frame sizes (`1`, `2`, and `4` bytes),
/// keeping every read aligned to complete sample frames without heap allocation.
const STREAM_IO_BUFFER_BYTES: usize = 4096;

/// Metadata describing an opened [`AudioStream`] (`snd_info_t` in `code/client/snd_codec.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StreamInfo {
    /// Sample rate in Hz (for example `11025`, `22050`, `44100`, or `48000`).
    pub sample_rate: u32,
    /// Bytes per channel sample in the underlying source (`1` for 8-bit, `2` for 16-bit).
    pub width_bytes: u16,
    /// Number of interleaved audio channels (`1` for mono, `2` for stereo).
    pub channels: u16,
    /// Total number of complete sample frames in the stream.
    pub total_samples: usize,
    /// Raw payload size in bytes declared by the stream source.
    pub data_size: usize,
}

impl StreamInfo {
    /// Return the raw byte size of one interleaved frame (`width_bytes * channels`).
    pub fn bytes_per_frame(&self) -> usize {
        usize::from(self.width_bytes).saturating_mul(usize::from(self.channels))
    }

    /// Return the total number of decoded interleaved `i16` samples (`total_samples * channels`).
    pub fn total_pcm_samples(&self) -> usize {
        self.total_samples
            .saturating_mul(usize::from(self.channels))
    }

    /// Return the stream duration in seconds, or `0.0` when `sample_rate == 0`.
    pub fn duration_seconds(&self) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        usize_to_f64_lossy(self.total_samples) / f64::from(self.sample_rate)
    }
}

/// Incremental, rewindable PCM audio stream interface (`snd_stream_t` in `code/client/snd_codec.h`).
pub trait AudioStream {
    /// Return stream format and length metadata.
    fn info(&self) -> StreamInfo;

    /// Decode the next chunk of interleaved 16-bit signed PCM samples into `out`.
    ///
    /// Always reads whole sample frames so stereo left/right pairs are never split across
    /// calls. Returns the number of `i16` sample elements written to `out` (an exact multiple
    /// of `info().channels`), or `0` when the stream has reached EOF or `out` cannot hold a
    /// complete frame.
    ///
    /// # Errors
    ///
    /// Returns a [`SoundError`] if the underlying reader encounters an I/O failure or
    /// truncated audio payload.
    fn read_pcm_i16(&mut self, out: &mut [i16]) -> Result<usize, SoundError>;

    /// Rewind the stream back to frame `0` so looping tracks can replay from the beginning.
    ///
    /// # Errors
    ///
    /// Returns a [`SoundError`] if seeking the underlying stream fails.
    fn rewind(&mut self) -> Result<(), SoundError>;

    /// Return the number of unread complete sample frames remaining before EOF.
    fn remaining_frames(&self) -> usize;

    /// Drain all remaining frames from this stream into a newly allocated `Vec<i16>`.
    ///
    /// # Errors
    ///
    /// Propagates any [`SoundError`] produced by [`read_pcm_i16`](Self::read_pcm_i16).
    fn read_all_pcm_i16(&mut self) -> Result<Vec<i16>, SoundError> {
        let channels = usize::from(self.info().channels);
        if channels == 0 {
            return Ok(Vec::new());
        }
        let expected_samples = self.remaining_frames().saturating_mul(channels);
        let mut collected = Vec::with_capacity(expected_samples);
        let mut buf = [0_i16; 1024];
        loop {
            let written = self.read_pcm_i16(&mut buf)?;
            if written == 0 {
                break;
            }
            collected.extend_from_slice(&buf[..written]);
        }
        Ok(collected)
    }
}

/// Build the ordered list of candidate asset paths checked by `S_CodecGetSound`
/// (`code/client/snd_codec.c`).
///
/// If `filename` has an extension matching one of `extensions` (ASCII case-insensitive),
/// `filename` is probed first, followed by `<stem>.<ext>` for every other extension in
/// `extensions`. When `filename` has no matching extension, all `<filename>.<ext>` paths
/// are probed in order.
///
/// # Examples
///
/// ```
/// use ioq3_sound::codec_stream::resolve_codec_candidates;
///
/// let candidates = resolve_codec_candidates("sound/items/health.ogg", &["wav", "ogg", "opus"]);
/// assert_eq!(
///     candidates,
///     vec![
///         "sound/items/health.ogg".to_owned(),
///         "sound/items/health.wav".to_owned(),
///         "sound/items/health.opus".to_owned(),
///     ]
/// );
/// ```
pub fn resolve_codec_candidates(filename: &str, extensions: &[&str]) -> Vec<String> {
    if filename.is_empty() || extensions.is_empty() {
        return Vec::new();
    }

    let mut candidates = Vec::with_capacity(extensions.len() + 1);
    let base_start = filename.rfind(['/', '\\']).map_or(0, |idx| idx + 1);
    let base = &filename[base_start..];
    let matched_ext = base.rsplit_once('.').and_then(|(stem_part, ext)| {
        if ext.is_empty() {
            return None;
        }
        let matched = extensions
            .iter()
            .copied()
            .find(|candidate| candidate.eq_ignore_ascii_case(ext))?;
        let stem_end = base_start + stem_part.len();
        Some((&filename[..stem_end], matched))
    });

    if let Some((stem, matched)) = matched_ext {
        candidates.push(filename.to_owned());
        for &ext in extensions {
            if !ext.eq_ignore_ascii_case(matched) {
                candidates.push(format!("{stem}.{ext}"));
            }
        }
    } else {
        for &ext in extensions {
            candidates.push(format!("{filename}.{ext}"));
        }
    }

    candidates
}

/// Streaming RIFF/WAVE decoder (`S_WAV_CodecOpenStream` / `S_WAV_CodecReadStream` in
/// `code/client/snd_codec_wav.c`).
///
/// Parses only the RIFF/WAVE header chunks when opened, leaving the PCM payload on the
/// underlying [`Read`] + [`Seek`] source until [`AudioStream::read_pcm_i16`] streams it
/// incrementally. Supports 8-bit unsigned and 16-bit signed little-endian mono/stereo PCM,
/// plus [`AudioStream::rewind`] for seamless looping playback.
#[derive(Debug)]
pub struct WavStream<R> {
    reader: R,
    info: StreamInfo,
    data_offset: u64,
    frames_read: usize,
}

impl<R: Read + Seek> WavStream<R> {
    /// Open a RIFF/WAVE stream from `reader`, validating its header without loading the
    /// audio payload into memory.
    ///
    /// Callers may pass either an owned reader (such as `std::io::Cursor<Vec<u8>>` or
    /// `std::fs::File`) or a mutable borrow `&mut R`.
    ///
    /// # Errors
    ///
    /// Returns [`SoundError`] if the RIFF/WAVE magic is invalid, `"fmt "` or `"data"` chunks
    /// are missing or malformed, the audio format is not 8-bit/16-bit mono/stereo PCM, or
    /// the declared `"data"` payload extends past the end of `reader`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    /// use ioq3_sound::codec_stream::{AudioStream, WavStream};
    ///
    /// # fn build_mono_wav(samples: &[i16], rate: u32) -> Vec<u8> {
    /// #     let data_len = (samples.len() * 2) as u32;
    /// #     let mut body = Vec::new();
    /// #     body.extend_from_slice(b"WAVEfmt ");
    /// #     body.extend_from_slice(&16_u32.to_le_bytes());
    /// #     body.extend_from_slice(&1_u16.to_le_bytes());
    /// #     body.extend_from_slice(&1_u16.to_le_bytes());
    /// #     body.extend_from_slice(&rate.to_le_bytes());
    /// #     body.extend_from_slice(&(rate * 2).to_le_bytes());
    /// #     body.extend_from_slice(&2_u16.to_le_bytes());
    /// #     body.extend_from_slice(&16_u16.to_le_bytes());
    /// #     body.extend_from_slice(b"data");
    /// #     body.extend_from_slice(&data_len.to_le_bytes());
    /// #     for s in samples { body.extend_from_slice(&s.to_le_bytes()); }
    /// #     let mut out = Vec::from(*b"RIFF");
    /// #     out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    /// #     out.extend_from_slice(&body);
    /// #     out
    /// # }
    /// let wav_bytes = build_mono_wav(&[100, -200, 300], 22_050);
    /// let mut stream = WavStream::open(Cursor::new(wav_bytes))?;
    /// let mut out = [0_i16; 3];
    /// let read = stream.read_pcm_i16(&mut out)?;
    /// assert_eq!(read, 3);
    /// assert_eq!(out, [100, -200, 300]);
    /// # Ok::<(), ioq3_sound::wav::SoundError>(())
    /// ```
    pub fn open(mut reader: R) -> Result<Self, SoundError> {
        let start_pos = reader.stream_position().map_err(|err| map_io_error(&err))?;
        let stream_end = reader
            .seek(SeekFrom::End(0))
            .map_err(|err| map_io_error(&err))?;
        reader
            .seek(SeekFrom::Start(start_pos))
            .map_err(|err| map_io_error(&err))?;

        let mut riff_header = [0_u8; 12];
        if !read_exact_or_eof(&mut reader, &mut riff_header)?
            || &riff_header[0..4] != b"RIFF"
            || &riff_header[8..12] != b"WAVE"
        {
            return Err(SoundError::InvalidRiffHeader);
        }

        let Some(fmt_len) = find_riff_chunk(&mut reader, *b"fmt ")? else {
            return Err(SoundError::MissingFmtChunk);
        };
        if fmt_len < 16 {
            return Err(SoundError::InvalidFmtChunk);
        }

        let fmt_payload_pos = reader.stream_position().map_err(|err| map_io_error(&err))?;
        let fmt_len_u64 = u64::try_from(fmt_len).map_err(|_err| SoundError::InvalidChunkLength)?;
        if fmt_payload_pos
            .checked_add(fmt_len_u64)
            .is_none_or(|end| end > stream_end)
        {
            return Err(SoundError::InvalidFmtChunk);
        }

        let mut fmt_body = [0_u8; 16];
        if !read_exact_or_eof(&mut reader, &mut fmt_body)? {
            return Err(SoundError::InvalidFmtChunk);
        }

        let format = u16::from_le_bytes([fmt_body[0], fmt_body[1]]);
        if format != WAV_FORMAT_PCM {
            return Err(SoundError::UnsupportedFormat(format));
        }

        let channels = u16::from_le_bytes([fmt_body[2], fmt_body[3]]);
        if channels != 1 && channels != 2 {
            return Err(SoundError::UnsupportedChannels(channels));
        }

        let sample_rate = u32::from_le_bytes([fmt_body[4], fmt_body[5], fmt_body[6], fmt_body[7]]);
        if sample_rate == 0 {
            return Err(SoundError::UnsupportedSampleRate(sample_rate));
        }

        let bits = u16::from_le_bytes([fmt_body[14], fmt_body[15]]);
        if bits != 8 && bits != 16 {
            return Err(SoundError::UnsupportedBitDepth(bits));
        }
        let width_bytes = bits / 8;

        // RIFF chunks are padded to an even byte boundary.
        let padded_fmt_len = fmt_len_u64
            .checked_add(1)
            .map(|v| v & !1)
            .ok_or(SoundError::InvalidChunkLength)?;
        let after_fmt = fmt_payload_pos
            .checked_add(padded_fmt_len)
            .ok_or(SoundError::InvalidChunkLength)?;
        reader
            .seek(SeekFrom::Start(after_fmt))
            .map_err(|err| map_io_error(&err))?;

        let Some(data_size) = find_riff_chunk(&mut reader, *b"data")? else {
            return Err(SoundError::MissingDataChunk);
        };
        let data_offset = reader.stream_position().map_err(|err| map_io_error(&err))?;
        let data_size_u64 =
            u64::try_from(data_size).map_err(|_err| SoundError::InvalidChunkLength)?;
        if data_offset
            .checked_add(data_size_u64)
            .is_none_or(|end| end > stream_end)
        {
            return Err(SoundError::TruncatedData);
        }

        let total_samples = (data_size / usize::from(width_bytes)) / usize::from(channels);
        let info = StreamInfo {
            sample_rate,
            width_bytes,
            channels,
            total_samples,
            data_size,
        };

        Ok(Self {
            reader,
            info,
            data_offset,
            frames_read: 0,
        })
    }

    /// Consume the stream and return the underlying reader.
    pub fn into_inner(self) -> R {
        self.reader
    }

    /// Return the byte offset of the `"data"` chunk payload within the underlying reader.
    pub fn data_offset(&self) -> u64 {
        self.data_offset
    }

    /// Return the number of sample frames read since opening or the last [`rewind`](AudioStream::rewind).
    pub fn frames_read(&self) -> usize {
        self.frames_read
    }

    /// Seek directly to sample frame `frame` (`0..=info().total_samples`).
    ///
    /// # Errors
    ///
    /// Returns [`SoundError::TruncatedData`] if `frame > self.info().total_samples` or if the
    /// underlying seek fails, or [`SoundError::InvalidChunkLength`] if the computed byte
    /// offset overflows `u64`.
    pub fn seek_frame(&mut self, frame: usize) -> Result<(), SoundError> {
        if frame > self.info.total_samples {
            return Err(SoundError::TruncatedData);
        }
        let byte_offset = u64::try_from(frame)
            .ok()
            .and_then(|f| f.checked_mul(u64::from(self.info.width_bytes)))
            .and_then(|b| b.checked_mul(u64::from(self.info.channels)))
            .and_then(|b| self.data_offset.checked_add(b))
            .ok_or(SoundError::InvalidChunkLength)?;
        self.reader
            .seek(SeekFrom::Start(byte_offset))
            .map_err(|err| map_io_error(&err))?;
        self.frames_read = frame;
        Ok(())
    }
}

impl<R: Read + Seek> AudioStream for WavStream<R> {
    fn info(&self) -> StreamInfo {
        self.info
    }

    fn read_pcm_i16(&mut self, out: &mut [i16]) -> Result<usize, SoundError> {
        let channels = usize::from(self.info.channels);
        let width = usize::from(self.info.width_bytes);
        let bytes_per_frame = channels.saturating_mul(width);
        if bytes_per_frame == 0 {
            return Ok(0);
        }

        let remaining = self.remaining_frames();
        let max_frames = (out.len() / channels).min(remaining);
        if max_frames == 0 {
            return Ok(0);
        }

        let mut io_buf = [0_u8; STREAM_IO_BUFFER_BYTES];
        let buf_max_frames = io_buf.len() / bytes_per_frame;
        let mut frames_done = 0_usize;

        while frames_done < max_frames {
            let batch_frames = (max_frames - frames_done).min(buf_max_frames);
            let batch_bytes = batch_frames * bytes_per_frame;
            let raw = &mut io_buf[..batch_bytes];
            if !read_exact_or_eof(&mut self.reader, raw)? {
                return Err(SoundError::TruncatedData);
            }

            let out_start = frames_done * channels;
            let out_count = batch_frames * channels;
            let dst_slice = &mut out[out_start..out_start + out_count];

            if width == 1 {
                for (dst, &byte) in dst_slice.iter_mut().zip(raw.iter()) {
                    *dst = (i16::from(byte) - 128) << 8;
                }
            } else {
                for (dst, &[lo, hi]) in dst_slice.iter_mut().zip(raw.as_chunks::<2>().0.iter()) {
                    *dst = i16::from_le_bytes([lo, hi]);
                }
            }

            frames_done += batch_frames;
            self.frames_read += batch_frames;
        }

        Ok(frames_done * channels)
    }

    fn rewind(&mut self) -> Result<(), SoundError> {
        self.reader
            .seek(SeekFrom::Start(self.data_offset))
            .map_err(|err| map_io_error(&err))?;
        self.frames_read = 0;
        Ok(())
    }

    fn remaining_frames(&self) -> usize {
        self.info.total_samples.saturating_sub(self.frames_read)
    }
}

/// In-memory rewindable [`AudioStream`] backed by decoded 16-bit PCM samples.
///
/// Useful for streaming decoded [`AdpcmSound`], [`WaveletSound`], or [`EncodedSfx`]
/// buffers through the same [`AudioStream`] pipeline as [`WavStream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryPcmStream {
    info: StreamInfo,
    samples: Vec<i16>,
    frames_read: usize,
}

impl MemoryPcmStream {
    /// Construct a [`MemoryPcmStream`] from interleaved 16-bit PCM samples.
    ///
    /// Trailing incomplete stereo samples (if `samples.len()` is odd when `channels == 2`)
    /// are truncated so `samples` always contains an exact number of frames.
    ///
    /// # Errors
    ///
    /// Returns [`SoundError::UnsupportedSampleRate`] when `sample_rate == 0`, or
    /// [`SoundError::UnsupportedChannels`] when `channels` is not `1` or `2`.
    pub fn new(sample_rate: u32, channels: u16, mut samples: Vec<i16>) -> Result<Self, SoundError> {
        if sample_rate == 0 {
            return Err(SoundError::UnsupportedSampleRate(sample_rate));
        }
        if channels != 1 && channels != 2 {
            return Err(SoundError::UnsupportedChannels(channels));
        }

        let ch = usize::from(channels);
        let total_samples = samples.len() / ch;
        let aligned_len = total_samples * ch;
        samples.truncate(aligned_len);
        let data_size = aligned_len.saturating_mul(std::mem::size_of::<i16>());

        let info = StreamInfo {
            sample_rate,
            width_bytes: 2,
            channels,
            total_samples,
            data_size,
        };

        Ok(Self {
            info,
            samples,
            frames_read: 0,
        })
    }

    /// Decode a mono [`AdpcmSound`] and wrap the resulting PCM samples as a
    /// [`MemoryPcmStream`].
    ///
    /// # Errors
    ///
    /// Returns [`SoundError::UnsupportedSampleRate`] if `sample_rate == 0`.
    pub fn from_adpcm(sound: &AdpcmSound, sample_rate: u32) -> Result<Self, SoundError> {
        Self::new(sample_rate, 1, sound.decode())
    }

    /// Decode a mono [`WaveletSound`] and wrap the resulting PCM samples as a
    /// [`MemoryPcmStream`].
    ///
    /// # Errors
    ///
    /// Returns [`SoundError::UnsupportedSampleRate`] if `sample_rate == 0`.
    pub fn from_wavelet(sound: &WaveletSound, sample_rate: u32) -> Result<Self, SoundError> {
        Self::new(sample_rate, 1, sound.decode())
    }

    /// Decode an [`EncodedSfx`] payload and wrap it as a [`MemoryPcmStream`].
    ///
    /// # Errors
    ///
    /// Returns [`SoundError::UnsupportedSampleRate`] if `sample_rate == 0` or
    /// [`SoundError::UnsupportedChannels`] if `channels` is not `1` or `2`.
    pub fn from_encoded(
        encoded: &EncodedSfx,
        sample_rate: u32,
        channels: u16,
    ) -> Result<Self, SoundError> {
        Self::new(sample_rate, channels, decode_storage_format(encoded))
    }

    /// Borrow the underlying decoded interleaved PCM sample buffer.
    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    /// Return the number of sample frames read since construction or the last rewind.
    pub fn frames_read(&self) -> usize {
        self.frames_read
    }
}

impl AudioStream for MemoryPcmStream {
    fn info(&self) -> StreamInfo {
        self.info
    }

    fn read_pcm_i16(&mut self, out: &mut [i16]) -> Result<usize, SoundError> {
        let ch = usize::from(self.info.channels);
        if ch == 0 {
            return Ok(0);
        }
        let frames_to_copy = (out.len() / ch).min(self.remaining_frames());
        if frames_to_copy == 0 {
            return Ok(0);
        }

        let start = self.frames_read * ch;
        let sample_count = frames_to_copy * ch;
        out[..sample_count].copy_from_slice(&self.samples[start..start + sample_count]);
        self.frames_read += frames_to_copy;
        Ok(sample_count)
    }

    fn rewind(&mut self) -> Result<(), SoundError> {
        self.frames_read = 0;
        Ok(())
    }

    fn remaining_frames(&self) -> usize {
        self.info.total_samples.saturating_sub(self.frames_read)
    }
}

// ============================================================================
// 2. ResampleSfx & Cubic Hermite Resampler + Storage Compression Bridges
// ============================================================================

/// Interpolation quality used by [`resample_mono_i16`] and [`resample_stereo_i16`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ResampleQuality {
    /// Authentic Quake III `ResampleSfx` 8-bit fixed-point nearest-neighbor stepping
    /// (`code/client/snd_mem.c`).
    NearestQ3,
    /// First-order linear interpolation between adjacent source frames.
    #[default]
    Linear,
    /// Four-point Catmull-Rom cubic Hermite interpolation for smooth resampling.
    CubicHermite,
}

/// Resample a mono 16-bit PCM slice from `src_rate` Hz to `dst_rate` Hz.
///
/// Ports `ResampleSfx` / `ResampleSfxRaw` (`code/client/snd_mem.c`) under
/// [`ResampleQuality::NearestQ3`] and provides smooth [`ResampleQuality::Linear`] and
/// [`ResampleQuality::CubicHermite`] resampling without integer overflow across standard
/// rates (`11025`, `22050`, `44100`, `48000` Hz) and arbitrary positive ratios.
///
/// Returns an empty `Vec` when `samples` is empty or either rate is `0`.
///
/// # Examples
///
/// ```
/// use ioq3_sound::codec_stream::{ResampleQuality, resample_mono_i16};
///
/// let input = [0_i16, 1000, 2000, 3000];
/// let up = resample_mono_i16(&input, 11_025, 22_050, ResampleQuality::Linear);
/// assert_eq!(up.len(), 8);
/// assert_eq!(up[0], 0);
/// assert_eq!(up[1], 500);
/// ```
pub fn resample_mono_i16(
    samples: &[i16],
    src_rate: u32,
    dst_rate: u32,
    quality: ResampleQuality,
) -> Vec<i16> {
    if samples.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return samples.to_vec();
    }

    let in_frames = samples.len();
    let out_frames = compute_output_frames(in_frames, src_rate, dst_rate);
    if out_frames == 0 {
        return Vec::new();
    }

    let last_frame = in_frames - 1;
    let mut out = Vec::with_capacity(out_frames);

    match quality {
        ResampleQuality::NearestQ3 => {
            let fracstep = (u64::from(src_rate) * 256) / u64::from(dst_rate);
            let mut src_frame = 0_usize;
            let mut sample_frac = 0_u64;

            for _ in 0..out_frames {
                let step = usize::try_from(sample_frac >> 8).unwrap_or(0);
                src_frame = src_frame.saturating_add(step).min(last_frame);
                sample_frac &= 255;
                sample_frac = sample_frac.saturating_add(fracstep);
                out.push(samples[src_frame]);
            }
        }
        ResampleQuality::Linear => {
            let src_u128 = u128::from(src_rate);
            let dst_u128 = u128::from(dst_rate);
            let dst_f64 = f64::from(dst_rate);

            for out_idx in 0..out_frames {
                let (base, frac) = rational_source_pos(out_idx, src_u128, dst_u128, dst_f64);
                let i0 = base.min(last_frame);
                let i1 = base.saturating_add(1).min(last_frame);
                let s0 = f64::from(samples[i0]);
                let s1 = f64::from(samples[i1]);
                out.push(round_clamp_f64_to_i16(s0 + (s1 - s0) * frac));
            }
        }
        ResampleQuality::CubicHermite => {
            let src_u128 = u128::from(src_rate);
            let dst_u128 = u128::from(dst_rate);
            let dst_f64 = f64::from(dst_rate);

            for out_idx in 0..out_frames {
                let (base, frac) = rational_source_pos(out_idx, src_u128, dst_u128, dst_f64);
                let y0 = f64::from(samples[base.saturating_sub(1).min(last_frame)]);
                let y1 = f64::from(samples[base.min(last_frame)]);
                let y2 = f64::from(samples[base.saturating_add(1).min(last_frame)]);
                let y3 = f64::from(samples[base.saturating_add(2).min(last_frame)]);
                out.push(round_clamp_f64_to_i16(eval_cubic_hermite(
                    y0, y1, y2, y3, frac,
                )));
            }
        }
    }

    out
}

/// Resample an interleaved stereo 16-bit PCM slice (`[L0, R0, L1, R1, ...]`) from
/// `src_rate` Hz to `dst_rate` Hz.
///
/// Left and right channels are resampled independently at identical fractional frame
/// positions so channel separation is strictly preserved. Trailing unpaired samples when
/// `samples.len()` is odd are ignored. Returns an empty `Vec` if fewer than one complete
/// stereo frame is provided or either rate is `0`.
pub fn resample_stereo_i16(
    samples: &[i16],
    src_rate: u32,
    dst_rate: u32,
    quality: ResampleQuality,
) -> Vec<i16> {
    let in_frames = samples.len() / 2;
    if in_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return samples[..in_frames * 2].to_vec();
    }

    let out_frames = compute_output_frames(in_frames, src_rate, dst_rate);
    if out_frames == 0 {
        return Vec::new();
    }

    let last_frame = in_frames - 1;
    let mut out = Vec::with_capacity(out_frames * 2);

    match quality {
        ResampleQuality::NearestQ3 => {
            let fracstep = (u64::from(src_rate) * 256) / u64::from(dst_rate);
            let mut src_frame = 0_usize;
            let mut sample_frac = 0_u64;

            for _ in 0..out_frames {
                let step = usize::try_from(sample_frac >> 8).unwrap_or(0);
                src_frame = src_frame.saturating_add(step).min(last_frame);
                sample_frac &= 255;
                sample_frac = sample_frac.saturating_add(fracstep);
                let base = src_frame * 2;
                out.push(samples[base]);
                out.push(samples[base + 1]);
            }
        }
        ResampleQuality::Linear => {
            let src_u128 = u128::from(src_rate);
            let dst_u128 = u128::from(dst_rate);
            let dst_f64 = f64::from(dst_rate);

            for out_idx in 0..out_frames {
                let (base, frac) = rational_source_pos(out_idx, src_u128, dst_u128, dst_f64);
                let i0 = base.min(last_frame) * 2;
                let i1 = base.saturating_add(1).min(last_frame) * 2;

                let l0 = f64::from(samples[i0]);
                let l1 = f64::from(samples[i1]);
                let r0 = f64::from(samples[i0 + 1]);
                let r1 = f64::from(samples[i1 + 1]);

                out.push(round_clamp_f64_to_i16(l0 + (l1 - l0) * frac));
                out.push(round_clamp_f64_to_i16(r0 + (r1 - r0) * frac));
            }
        }
        ResampleQuality::CubicHermite => {
            let src_u128 = u128::from(src_rate);
            let dst_u128 = u128::from(dst_rate);
            let dst_f64 = f64::from(dst_rate);

            for out_idx in 0..out_frames {
                let (base, frac) = rational_source_pos(out_idx, src_u128, dst_u128, dst_f64);
                let i0 = base.saturating_sub(1).min(last_frame) * 2;
                let i1 = base.min(last_frame) * 2;
                let i2 = base.saturating_add(1).min(last_frame) * 2;
                let i3 = base.saturating_add(2).min(last_frame) * 2;

                let left = eval_cubic_hermite(
                    f64::from(samples[i0]),
                    f64::from(samples[i1]),
                    f64::from(samples[i2]),
                    f64::from(samples[i3]),
                    frac,
                );
                let right = eval_cubic_hermite(
                    f64::from(samples[i0 + 1]),
                    f64::from(samples[i1 + 1]),
                    f64::from(samples[i2 + 1]),
                    f64::from(samples[i3 + 1]),
                    frac,
                );

                out.push(round_clamp_f64_to_i16(left));
                out.push(round_clamp_f64_to_i16(right));
            }
        }
    }

    out
}

/// In-memory storage compression method for sound effects (`soundCompressionMethod` in
/// `code/client/snd_mem.c`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SfxCompression {
    /// Uncompressed 16-bit signed PCM (`soundCompressionMethod = 0`).
    #[default]
    Pcm16,
    /// Chunked 4-bit IMA ADPCM (`soundCompressionMethod = 1`, [`crate::adpcm`]).
    ImaAdpcm,
    /// Chunked Daubechies D4 wavelet + mu-law (`soundCompressionMethod = 2`, [`crate::wavelet`]).
    Wavelet,
}

/// Encoded sound sample payload produced by [`encode_storage_format`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodedSfx {
    /// Uncompressed 16-bit signed PCM samples.
    Pcm16(Vec<i16>),
    /// Chunked 4-bit IMA ADPCM representation from [`crate::adpcm`].
    ImaAdpcm(AdpcmSound),
    /// Chunked Daubechies D4 wavelet + mu-law representation from [`crate::wavelet`].
    Wavelet(WaveletSound),
}

impl EncodedSfx {
    /// Return the [`SfxCompression`] format of this encoded payload.
    pub fn compression(&self) -> SfxCompression {
        match self {
            Self::Pcm16(_) => SfxCompression::Pcm16,
            Self::ImaAdpcm(_) => SfxCompression::ImaAdpcm,
            Self::Wavelet(_) => SfxCompression::Wavelet,
        }
    }

    /// Return the number of PCM samples represented by this encoded payload.
    pub fn sample_count(&self) -> usize {
        match self {
            Self::Pcm16(samples) => samples.len(),
            Self::ImaAdpcm(sound) => sound.total_samples,
            Self::Wavelet(sound) => sound.total_samples,
        }
    }

    /// Return `true` when this payload represents zero samples.
    pub fn is_empty(&self) -> bool {
        self.sample_count() == 0
    }

    /// Return the memory footprint in bytes of the encoded payload (including per-chunk
    /// ADPCM predictor headers).
    pub fn byte_footprint(&self) -> usize {
        match self {
            Self::Pcm16(samples) => samples.len().saturating_mul(std::mem::size_of::<i16>()),
            Self::ImaAdpcm(sound) => {
                let header_bytes = sound
                    .chunks
                    .len()
                    .saturating_mul(std::mem::size_of::<AdpcmState>());
                sound.encoded_bytes().saturating_add(header_bytes)
            }
            Self::Wavelet(sound) => sound.encoded_bytes(),
        }
    }
}

/// Encode 16-bit signed PCM samples into the selected [`SfxCompression`] storage format,
/// bridging [`crate::adpcm`] and [`crate::wavelet`].
pub fn encode_storage_format(samples: &[i16], compression: SfxCompression) -> EncodedSfx {
    match compression {
        SfxCompression::Pcm16 => EncodedSfx::Pcm16(samples.to_vec()),
        SfxCompression::ImaAdpcm => EncodedSfx::ImaAdpcm(adpcm_encode_sound(samples)),
        SfxCompression::Wavelet => EncodedSfx::Wavelet(encode_wavelet_sound(samples)),
    }
}

/// Decode an [`EncodedSfx`] payload back into 16-bit signed PCM samples.
pub fn decode_storage_format(encoded: &EncodedSfx) -> Vec<i16> {
    match encoded {
        EncodedSfx::Pcm16(samples) => samples.clone(),
        EncodedSfx::ImaAdpcm(sound) => adpcm_decode_sound(sound),
        EncodedSfx::Wavelet(sound) => decode_wavelet_sound(sound),
    }
}

/// Compute the byte footprint of `sample_count` PCM samples stored under `compression`.
///
/// Matches [`EncodedSfx::byte_footprint`] in `O(1)` without running the encoder.
pub fn estimate_byte_footprint(sample_count: usize, compression: SfxCompression) -> usize {
    if sample_count == 0 {
        return 0;
    }
    match compression {
        SfxCompression::Pcm16 => sample_count.saturating_mul(std::mem::size_of::<i16>()),
        SfxCompression::ImaAdpcm => {
            let chunks = sample_count.div_ceil(ADPCM_CHUNK_SAMPLES);
            let payload = sample_count.div_ceil(2);
            let headers = chunks.saturating_mul(std::mem::size_of::<AdpcmState>());
            payload.saturating_add(headers)
        }
        SfxCompression::Wavelet => {
            let full_chunks = sample_count / WAVELET_CHUNK_SAMPLES;
            let rem = sample_count % WAVELET_CHUNK_SAMPLES;
            let tail = if rem == 0 {
                0
            } else if rem <= 4 {
                4
            } else {
                rem.next_multiple_of(8)
            };
            full_chunks
                .saturating_mul(WAVELET_CHUNK_SAMPLES)
                .saturating_add(tail)
        }
    }
}

// ============================================================================
// 3. Sound Memory Budget & LRU Cache (SND_malloc / S_FreeOldestSound)
// ============================================================================

/// Pinning policy applied when inserting an entry into [`SoundMemoryCache`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CachePinPolicy {
    /// Entry may be evicted by LRU reclamation when cache memory pressure occurs.
    #[default]
    Evictable,
    /// Entry is protected from automatic LRU eviction until explicitly unpinned.
    Pinned,
}

/// Cached sound effect record stored in [`SoundMemoryCache`] (`sfx_t` memory residency in
/// `code/client/snd_mem.c` and `code/client/snd_dma.c`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfxCacheEntry {
    /// Logical asset name (for example `"sound/weapons/rocket/rocklf1a.wav"`).
    pub name: String,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Storage compression scheme used for memory accounting.
    pub compression: SfxCompression,
    /// Decoded 16-bit PCM samples.
    pub samples: Vec<i16>,
    /// Memory footprint in bytes charged against [`SoundMemoryCache`]'s byte budget.
    pub byte_footprint: usize,
    /// Frame timestamp recorded when this sound was last inserted, looked up, or touched.
    pub last_used_frame: u64,
    /// Whether this entry is pinned against LRU eviction.
    pub pinned: bool,
}

impl SfxCacheEntry {
    /// Construct a new [`SfxCacheEntry`] whose `byte_footprint` is derived from
    /// `samples.len()` and `compression` via [`estimate_byte_footprint`].
    pub fn new(
        name: impl Into<String>,
        sample_rate: u32,
        compression: SfxCompression,
        samples: Vec<i16>,
        last_used_frame: u64,
        pin_policy: CachePinPolicy,
    ) -> Self {
        let byte_footprint = estimate_byte_footprint(samples.len(), compression);
        Self {
            name: name.into(),
            sample_rate,
            compression,
            samples,
            byte_footprint,
            last_used_frame,
            pinned: matches!(pin_policy, CachePinPolicy::Pinned),
        }
    }
}

/// Snapshot of [`SoundMemoryCache`] memory accounting and hit/miss/eviction metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheStats {
    /// Configured byte budget upper bound.
    pub budget_bytes: usize,
    /// Current live byte usage across all cached entries.
    pub used_bytes: usize,
    /// High-water mark of live byte usage observed since cache creation.
    pub peak_bytes: usize,
    /// Number of currently cached entries.
    pub entry_count: usize,
    /// Number of currently cached entries marked as pinned.
    pub pinned_count: usize,
    /// Total successful cache lookups via [`SoundMemoryCache::get`].
    pub hits: u64,
    /// Total unsuccessful cache lookups via [`SoundMemoryCache::get`].
    pub misses: u64,
    /// Total entries evicted via LRU reclamation (`S_FreeOldestSound`).
    pub evictions: u64,
}

/// Errors returned by [`SoundMemoryCache`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheError {
    /// The incoming entry cannot fit within the cache byte budget even if every unpinned
    /// entry were evicted.
    BudgetExceeded {
        /// Byte footprint required by the incoming sound entry.
        requested_bytes: usize,
        /// Maximum bytes available within the budget after accounting for pinned entries.
        reclaimable_bytes: usize,
        /// Total configured cache byte budget.
        budget_bytes: usize,
    },
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BudgetExceeded {
                requested_bytes,
                reclaimable_bytes,
                budget_bytes,
            } => write!(
                f,
                "sound cache entry requires {requested_bytes} bytes, exceeding {reclaimable_bytes} reclaimable bytes (budget {budget_bytes} bytes)"
            ),
        }
    }
}

impl std::error::Error for CacheError {}

#[derive(Debug, Clone)]
struct CacheSlot {
    entry: SfxCacheEntry,
    access_seq: u64,
}

/// Budgeted LRU cache for sound effects (`SND_malloc` / `S_FreeOldestSound` in
/// `code/client/snd_mem.c` and `code/client/snd_dma.c`).
///
/// Tracks live byte usage, peak high-water usage, hits, misses, and evictions. When
/// inserting an entry would exceed the configured byte budget, unpinned entries with the
/// oldest `(last_used_frame, access_order)` are evicted first. Pinned entries are never
/// evicted automatically; if pinned entries or an oversized asset make insertion
/// impossible, insertion fails atomically with [`CacheError::BudgetExceeded`] without
/// disturbing existing cached entries.
#[derive(Debug, Clone)]
pub struct SoundMemoryCache {
    budget_bytes: usize,
    used_bytes: usize,
    peak_bytes: usize,
    current_frame: u64,
    next_access_seq: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    entries: HashMap<String, CacheSlot>,
}

impl Default for SoundMemoryCache {
    fn default() -> Self {
        Self::with_default_budget()
    }
}

impl SoundMemoryCache {
    /// Create a new [`SoundMemoryCache`] enforcing `budget_bytes`.
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            budget_bytes,
            used_bytes: 0,
            peak_bytes: 0,
            current_frame: 1,
            next_access_seq: 1,
            hits: 0,
            misses: 0,
            evictions: 0,
            entries: HashMap::new(),
        }
    }

    /// Create a new [`SoundMemoryCache`] using [`DEFAULT_SOUND_CACHE_BYTES`] (`8 MiB`).
    pub fn with_default_budget() -> Self {
        Self::new(DEFAULT_SOUND_CACHE_BYTES)
    }

    /// Return the configured byte budget.
    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    /// Return the current live memory usage in bytes.
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    /// Return the peak live memory usage in bytes recorded over the cache's lifetime.
    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }

    /// Return the remaining free bytes before eviction would be triggered.
    pub fn available_bytes(&self) -> usize {
        self.budget_bytes.saturating_sub(self.used_bytes)
    }

    /// Return the number of entries currently stored in the cache.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` if no entries are currently cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Return `true` if an entry with `name` is currently cached, without updating metrics
    /// or LRU recency.
    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// Return the cache's current logical frame counter.
    pub fn current_frame(&self) -> u64 {
        self.current_frame
    }

    /// Increment the logical frame counter by `1` and return the new frame value.
    pub fn advance_frame(&mut self) -> u64 {
        self.current_frame = self.current_frame.saturating_add(1);
        self.current_frame
    }

    /// Set the logical frame counter to `frame`.
    pub fn set_frame(&mut self, frame: u64) {
        self.current_frame = frame;
    }

    /// Return the cumulative count of cache hits recorded by [`get`](Self::get).
    pub fn hits(&self) -> u64 {
        self.hits
    }

    /// Return the cumulative count of cache misses recorded by [`get`](Self::get).
    pub fn misses(&self) -> u64 {
        self.misses
    }

    /// Return the cumulative count of entries evicted by LRU reclamation.
    pub fn evictions_count(&self) -> u64 {
        self.evictions
    }

    /// Return the lookup hit ratio (`hits / (hits + misses)`), or `0.0` if no lookups have
    /// occurred.
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits.saturating_add(self.misses);
        if total == 0 {
            return 0.0;
        }
        u64_to_f64_lossy(self.hits) / u64_to_f64_lossy(total)
    }

    /// Return a consolidated [`CacheStats`] snapshot.
    pub fn stats(&self) -> CacheStats {
        let pinned_count = self
            .entries
            .values()
            .filter(|slot| slot.entry.pinned)
            .count();
        CacheStats {
            budget_bytes: self.budget_bytes,
            used_bytes: self.used_bytes,
            peak_bytes: self.peak_bytes,
            entry_count: self.entries.len(),
            pinned_count,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }

    /// Insert an unpinned sound entry, computing its byte footprint from `samples.len()` and
    /// `compression`, evicting LRU unpinned entries if required.
    ///
    /// Returns the names of any evicted entries in eviction order.
    ///
    /// # Errors
    ///
    /// Returns [`CacheError::BudgetExceeded`] if the entry cannot fit within the budget even
    /// after evicting all unpinned entries.
    pub fn insert(
        &mut self,
        name: impl Into<String>,
        sample_rate: u32,
        compression: SfxCompression,
        samples: Vec<i16>,
    ) -> Result<Vec<String>, CacheError> {
        self.insert_with_policy(
            name,
            sample_rate,
            compression,
            samples,
            CachePinPolicy::Evictable,
        )
    }

    /// Insert a sound entry with an explicit [`CachePinPolicy`], evicting LRU unpinned
    /// entries if required.
    ///
    /// Returns the names of any evicted entries in eviction order.
    ///
    /// # Errors
    ///
    /// Returns [`CacheError::BudgetExceeded`] if the entry cannot fit within the budget even
    /// after evicting all unpinned entries.
    pub fn insert_with_policy(
        &mut self,
        name: impl Into<String>,
        sample_rate: u32,
        compression: SfxCompression,
        samples: Vec<i16>,
        pin_policy: CachePinPolicy,
    ) -> Result<Vec<String>, CacheError> {
        let entry = SfxCacheEntry::new(
            name,
            sample_rate,
            compression,
            samples,
            self.current_frame,
            pin_policy,
        );
        self.insert_entry(entry)
    }

    /// Insert a pre-constructed [`SfxCacheEntry`], enforcing the byte budget by evicting
    /// least-recently-used unpinned entries (`S_FreeOldestSound`).
    ///
    /// Returns the names of evicted entries in eviction order. If an entry with the same
    /// `entry.name` already exists, it is replaced cleanly.
    ///
    /// # Errors
    ///
    /// Returns [`CacheError::BudgetExceeded`] without evicting any entries if the incoming
    /// entry cannot fit alongside the cache's pinned entries within [`budget_bytes`](Self::budget_bytes).
    pub fn insert_entry(&mut self, entry: SfxCacheEntry) -> Result<Vec<String>, CacheError> {
        let pinned_other_bytes: usize = self
            .entries
            .values()
            .filter(|slot| slot.entry.pinned && slot.entry.name != entry.name)
            .map(|slot| slot.entry.byte_footprint)
            .sum();

        if pinned_other_bytes.saturating_add(entry.byte_footprint) > self.budget_bytes {
            return Err(CacheError::BudgetExceeded {
                requested_bytes: entry.byte_footprint,
                reclaimable_bytes: self.budget_bytes.saturating_sub(pinned_other_bytes),
                budget_bytes: self.budget_bytes,
            });
        }

        if let Some(previous) = self.entries.remove(&entry.name) {
            self.used_bytes = self
                .used_bytes
                .saturating_sub(previous.entry.byte_footprint);
        }

        let mut evicted_names = Vec::new();
        while self.used_bytes.saturating_add(entry.byte_footprint) > self.budget_bytes {
            let Some(evicted) = self.free_oldest_sound() else {
                break;
            };
            evicted_names.push(evicted.name);
        }

        let footprint = entry.byte_footprint;
        let access_seq = self.take_access_seq();
        let key = entry.name.clone();
        self.entries.insert(key, CacheSlot { entry, access_seq });
        self.used_bytes = self.used_bytes.saturating_add(footprint);
        self.peak_bytes = self.peak_bytes.max(self.used_bytes);

        Ok(evicted_names)
    }

    /// Look up `name`, recording a hit or miss and refreshing its LRU timestamp on hit.
    pub fn get(&mut self, name: &str) -> Option<&SfxCacheEntry> {
        if !self.entries.contains_key(name) {
            self.misses = self.misses.saturating_add(1);
            return None;
        }

        self.hits = self.hits.saturating_add(1);
        let frame = self.current_frame;
        let access_seq = self.take_access_seq();
        let slot = self.entries.get_mut(name)?;
        slot.entry.last_used_frame = frame;
        slot.access_seq = access_seq;
        Some(&slot.entry)
    }

    /// Inspect `name` without modifying hit/miss counters or LRU recency.
    pub fn peek(&self, name: &str) -> Option<&SfxCacheEntry> {
        self.entries.get(name).map(|slot| &slot.entry)
    }

    /// Mark `name` as freshly used at [`current_frame`](Self::current_frame).
    ///
    /// Returns `true` if the entry exists in the cache.
    pub fn touch(&mut self, name: &str) -> bool {
        let frame = self.current_frame;
        self.touch_at(name, frame)
    }

    /// Mark `name` as freshly used at an explicit logical `frame`.
    ///
    /// Returns `true` if the entry exists in the cache.
    pub fn touch_at(&mut self, name: &str, frame: u64) -> bool {
        if !self.entries.contains_key(name) {
            return false;
        }
        let access_seq = self.take_access_seq();
        if let Some(slot) = self.entries.get_mut(name) {
            slot.entry.last_used_frame = frame;
            slot.access_seq = access_seq;
            true
        } else {
            false
        }
    }

    /// Pin `name` so automatic LRU eviction will skip it.
    ///
    /// Returns `true` if the entry exists in the cache.
    pub fn pin(&mut self, name: &str) -> bool {
        if let Some(slot) = self.entries.get_mut(name) {
            slot.entry.pinned = true;
            true
        } else {
            false
        }
    }

    /// Unpin `name` so it becomes eligible for automatic LRU eviction again.
    ///
    /// Returns `true` if the entry exists in the cache.
    pub fn unpin(&mut self, name: &str) -> bool {
        if let Some(slot) = self.entries.get_mut(name) {
            slot.entry.pinned = false;
            true
        } else {
            false
        }
    }

    /// Evict the single least-recently-used unpinned entry (`S_FreeOldestSound` in
    /// `code/client/snd_dma.c`).
    ///
    /// Ties on `last_used_frame` are broken deterministically in oldest-access-first order.
    /// Returns `None` if all cached entries are pinned or the cache is empty.
    pub fn free_oldest_sound(&mut self) -> Option<SfxCacheEntry> {
        let victim_key = self
            .entries
            .iter()
            .filter(|(_, slot)| !slot.entry.pinned)
            .min_by_key(|(_, slot)| (slot.entry.last_used_frame, slot.access_seq))
            .map(|(name, _)| name.clone())?;

        let removed = self.entries.remove(&victim_key)?;
        self.used_bytes = self.used_bytes.saturating_sub(removed.entry.byte_footprint);
        self.evictions = self.evictions.saturating_add(1);
        Some(removed.entry)
    }

    /// Explicitly remove `name` from the cache (even if pinned) without incrementing
    /// [`evictions_count`](Self::evictions_count).
    pub fn remove(&mut self, name: &str) -> Option<SfxCacheEntry> {
        let removed = self.entries.remove(name)?;
        self.used_bytes = self.used_bytes.saturating_sub(removed.entry.byte_footprint);
        Some(removed.entry)
    }

    /// Update the byte budget and immediately evict LRU unpinned entries until live usage
    /// fits within `new_budget` (or no unpinned entries remain).
    ///
    /// Returns the names of any evicted entries in eviction order.
    pub fn set_budget_bytes(&mut self, new_budget: usize) -> Vec<String> {
        self.budget_bytes = new_budget;
        let mut evicted_names = Vec::new();
        while self.used_bytes > self.budget_bytes {
            let Some(evicted) = self.free_oldest_sound() else {
                break;
            };
            evicted_names.push(evicted.name);
        }
        evicted_names
    }

    /// Remove all entries from the cache and reset live usage to `0`.
    ///
    /// Lifetime metrics (`peak_bytes`, `hits`, `misses`, `evictions_count`) are preserved.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.used_bytes = 0;
    }

    fn take_access_seq(&mut self) -> u64 {
        let seq = self.next_access_seq;
        self.next_access_seq = self.next_access_seq.saturating_add(1);
        seq
    }
}

// ============================================================================
// Private Helpers
// ============================================================================

fn map_io_error(err: &io::Error) -> SoundError {
    match err.kind() {
        io::ErrorKind::InvalidData => SoundError::InvalidRiffHeader,
        io::ErrorKind::InvalidInput => SoundError::InvalidChunkLength,
        _ => SoundError::TruncatedData,
    }
}

/// Fill `buf` completely, returning `Ok(false)` if EOF is encountered before `buf` is full.
fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, SoundError> {
    let mut offset = 0_usize;
    while offset < buf.len() {
        match reader.read(&mut buf[offset..]) {
            Ok(0) => return Ok(false),
            Ok(n) => offset += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(map_io_error(&err)),
        }
    }
    Ok(true)
}

/// Scan RIFF chunks from the current reader position until `tag` is found, returning its
/// declared payload length with the reader positioned at the start of that payload.
fn find_riff_chunk<R: Read + Seek>(
    reader: &mut R,
    tag: [u8; 4],
) -> Result<Option<usize>, SoundError> {
    let mut header = [0_u8; 8];
    while read_exact_or_eof(reader, &mut header)? {
        let raw_len = i32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if raw_len < 0 {
            return Err(SoundError::InvalidChunkLength);
        }
        let len = usize::try_from(raw_len).map_err(|_err| SoundError::InvalidChunkLength)?;

        if header[0..4] == tag {
            return Ok(Some(len));
        }

        let len_u64 = u64::try_from(raw_len).map_err(|_err| SoundError::InvalidChunkLength)?;
        let padded_u64 = len_u64
            .checked_add(1)
            .map(|v| v & !1)
            .ok_or(SoundError::InvalidChunkLength)?;
        let skip_i64 = i64::try_from(padded_u64).map_err(|_err| SoundError::InvalidChunkLength)?;
        reader
            .seek(SeekFrom::Current(skip_i64))
            .map_err(|err| map_io_error(&err))?;
    }
    Ok(None)
}

fn compute_output_frames(in_frames: usize, src_rate: u32, dst_rate: u32) -> usize {
    if in_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return 0;
    }
    let Ok(in_frames_u128) = u128::try_from(in_frames) else {
        return 0;
    };
    let out_u128 = (in_frames_u128 * u128::from(dst_rate)) / u128::from(src_rate);
    usize::try_from(out_u128).unwrap_or(0)
}

/// Compute exact integer frame index and fractional offset `[0.0, 1.0)` for
/// `out_idx * src_rate / dst_rate` without floating-point accumulation drift.
fn rational_source_pos(
    out_idx: usize,
    src_rate: u128,
    dst_rate: u128,
    dst_f64: f64,
) -> (usize, f64) {
    let num = u128::try_from(out_idx)
        .unwrap_or(0)
        .saturating_mul(src_rate);
    let base = usize::try_from(num / dst_rate).unwrap_or(usize::MAX);
    // `num % dst_rate < dst_rate <= u32::MAX`, so conversion to `u32` is exact.
    let rem = u32::try_from(num % dst_rate).unwrap_or(0);
    let frac = f64::from(rem) / dst_f64;
    (base, frac)
}

/// Evaluate 4-point Catmull-Rom cubic Hermite interpolation at `t` in `[0.0, 1.0]`.
fn eval_cubic_hermite(y0: f64, y1: f64, y2: f64, y3: f64, t: f64) -> f64 {
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + c0
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "value is checked for finiteness, rounded, and clamped to i16::MIN..=i16::MAX before casting"
)]
fn round_clamp_f64_to_i16(value: f64) -> i16 {
    if !value.is_finite() {
        return if value.is_nan() {
            0
        } else if value.is_sign_negative() {
            i16::MIN
        } else {
            i16::MAX
        };
    }
    value
        .round()
        .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "diagnostic metric/duration conversion to f64 tolerates precision loss above 2^53"
)]
fn u64_to_f64_lossy(value: u64) -> f64 {
    value as f64
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "diagnostic duration conversion to f64 tolerates precision loss above 2^53"
)]
fn usize_to_f64_lossy(value: usize) -> f64 {
    value as f64
}
