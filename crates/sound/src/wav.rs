//! WAV file parsing and sample-rate resampling (`code/client/snd_codec_wav.c`, `code/client/snd_mem.c`).

use std::fmt;

/// PCM format tag in RIFF WAVE headers (`WAVE_FORMAT_PCM`).
pub const WAV_FORMAT_PCM: u16 = 1;

/// Extensible WAVE format tag (`WAVE_FORMAT_EXTENSIBLE`).
const WAV_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// `KSDATAFORMAT_SUBTYPE_PCM` GUID for `WAVE_FORMAT_EXTENSIBLE` PCM streams.
const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// Metadata extracted from a RIFF WAVE file header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    /// Audio format tag (1 for uncompressed PCM).
    pub format: u16,
    /// Sample rate in Hz.
    pub rate: u32,
    /// Bytes per sample (1 for 8-bit, 2 for 16-bit).
    pub width: u16,
    /// Number of audio channels (1 for mono, 2 for stereo).
    pub channels: u16,
    /// Number of sample frames.
    pub samples: usize,
    /// Byte offset of the PCM payload from the start of the file.
    pub data_offset: usize,
    /// Byte length of the `"data"` chunk payload.
    pub data_size: usize,
}

/// Errors produced when parsing or decoding a WAV buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundError {
    /// Missing or invalid `RIFF` / `WAVE` header.
    InvalidRiffHeader,
    /// No `"fmt "` chunk was found.
    MissingFmtChunk,
    /// `"fmt "` chunk is shorter than 16 bytes or extends past EOF.
    InvalidFmtChunk,
    /// Audio format tag is not PCM (`1`).
    UnsupportedFormat(u16),
    /// Channel count is not 1 (mono) or 2 (stereo).
    UnsupportedChannels(u16),
    /// Bit depth is not 8 or 16 bits per sample.
    UnsupportedBitDepth(u16),
    /// Sample rate is zero.
    UnsupportedSampleRate(u32),
    /// No `"data"` chunk was found.
    MissingDataChunk,
    /// Chunk length is negative or overflows buffer bounds.
    InvalidChunkLength,
    /// Declared chunk payload extends past the end of the input slice.
    TruncatedData,
}

impl fmt::Display for SoundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRiffHeader => write!(f, "invalid RIFF/WAVE header"),
            Self::MissingFmtChunk => write!(f, "missing \"fmt \" chunk"),
            Self::InvalidFmtChunk => write!(f, "invalid \"fmt \" chunk"),
            Self::UnsupportedFormat(fmt_tag) => {
                write!(f, "unsupported WAV format tag: {fmt_tag}")
            }
            Self::UnsupportedChannels(ch) => {
                write!(f, "unsupported channel count: {ch}")
            }
            Self::UnsupportedBitDepth(bits) => {
                write!(f, "unsupported bit depth: {bits}")
            }
            Self::UnsupportedSampleRate(rate) => {
                write!(f, "unsupported sample rate: {rate}")
            }
            Self::MissingDataChunk => write!(f, "missing \"data\" chunk"),
            Self::InvalidChunkLength => write!(f, "invalid RIFF chunk length"),
            Self::TruncatedData => write!(f, "truncated WAV data chunk"),
        }
    }
}

impl std::error::Error for SoundError {}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, SoundError> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or(SoundError::TruncatedData)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, SoundError> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or(SoundError::TruncatedData)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Result<i32, SoundError> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or(SoundError::TruncatedData)?;
    Ok(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Scan RIFF chunks starting at `start` for `tag`, returning `(payload_offset, payload_len)`.
fn find_riff_chunk(
    bytes: &[u8],
    start: usize,
    tag: [u8; 4],
) -> Result<Option<(usize, usize)>, SoundError> {
    let mut pos = start;
    while let Some(header) = pos.checked_add(8).and_then(|end| bytes.get(pos..end)) {
        let chunk_tag = &header[0..4];
        let raw_len = read_i32_le(bytes, pos + 4)?;
        if raw_len < 0 {
            return Err(SoundError::InvalidChunkLength);
        }
        let len = usize::try_from(raw_len)
            .ok()
            .ok_or(SoundError::InvalidChunkLength)?;
        let payload_start = pos + 8;

        if chunk_tag == tag.as_slice() {
            return Ok(Some((payload_start, len)));
        }

        // RIFF chunks are word-aligned (padded to an even byte boundary).
        let padded_len = len
            .checked_add(1)
            .map(|v| v & !1)
            .ok_or(SoundError::InvalidChunkLength)?;
        pos = payload_start
            .checked_add(padded_len)
            .ok_or(SoundError::InvalidChunkLength)?;
    }

    Ok(None)
}

/// Parse a RIFF/WAVE buffer and decode 8-bit unsigned or 16-bit signed little-endian PCM samples.
///
/// Mirrors `S_ReadRIFFHeader` and `S_WAV_CodecLoad` from `code/client/snd_codec_wav.c`
/// without panicking on malformed input.
///
/// # Errors
///
/// Returns a [`SoundError`] if the RIFF header is invalid, required chunks are missing or
/// truncated, or the audio format is not 8-bit/16-bit mono/stereo PCM.
pub fn parse_wav(bytes: &[u8]) -> Result<(WavInfo, Vec<i16>), SoundError> {
    if bytes.len() < 12 || bytes.get(0..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err(SoundError::InvalidRiffHeader);
    }

    let Some((fmt_offset, fmt_len)) = find_riff_chunk(bytes, 12, *b"fmt ")? else {
        return Err(SoundError::MissingFmtChunk);
    };

    if fmt_len < 16 {
        return Err(SoundError::InvalidFmtChunk);
    }
    if fmt_offset
        .checked_add(fmt_len)
        .is_none_or(|end| end > bytes.len())
    {
        return Err(SoundError::InvalidFmtChunk);
    }

    let raw_format = read_u16_le(bytes, fmt_offset)?;
    let is_extensible_pcm = raw_format == WAV_FORMAT_EXTENSIBLE
        && fmt_len >= 40
        && bytes.get(fmt_offset + 24..fmt_offset + 40) == Some(KSDATAFORMAT_SUBTYPE_PCM.as_slice());
    if raw_format != WAV_FORMAT_PCM && !is_extensible_pcm {
        return Err(SoundError::UnsupportedFormat(raw_format));
    }
    let format = WAV_FORMAT_PCM;

    let channels = read_u16_le(bytes, fmt_offset + 2)?;
    if channels != 1 && channels != 2 {
        return Err(SoundError::UnsupportedChannels(channels));
    }

    let rate = read_u32_le(bytes, fmt_offset + 4)?;
    if rate == 0 {
        return Err(SoundError::UnsupportedSampleRate(rate));
    }

    let bits = read_u16_le(bytes, fmt_offset + 14)?;
    if bits != 8 && bits != 16 {
        return Err(SoundError::UnsupportedBitDepth(bits));
    }
    let width = bits / 8;

    let Some((data_offset, data_size)) = find_riff_chunk(bytes, 12, *b"data")? else {
        return Err(SoundError::MissingDataChunk);
    };

    let data_end = data_offset
        .checked_add(data_size)
        .ok_or(SoundError::TruncatedData)?;
    if data_end > bytes.len() {
        return Err(SoundError::TruncatedData);
    }

    let width_usize = usize::from(width);
    let channels_usize = usize::from(channels);
    let samples = (data_size / width_usize) / channels_usize;
    let decoded_bytes = samples * channels_usize * width_usize;
    let payload = &bytes[data_offset..data_offset + decoded_bytes];

    let pcm = if width == 1 {
        payload.iter().map(|&b| (i16::from(b) - 128) << 8).collect()
    } else {
        payload
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[lo, hi]| i16::from_le_bytes([lo, hi]))
            .collect()
    };

    let info = WavInfo {
        format,
        rate,
        width,
        channels,
        samples,
        data_offset,
        data_size,
    };

    Ok((info, pcm))
}

/// Resample interleaved `i16` PCM samples from `in_rate` to `out_rate`.
///
/// Mirrors `ResampleSfx` / `ResampleSfxRaw` from `code/client/snd_mem.c` using
/// fixed-point 8-bit fractional stepping.
pub fn resample_sfx(samples: &[i16], in_rate: u32, channels: u16, out_rate: u32) -> Vec<i16> {
    if samples.is_empty() || in_rate == 0 || out_rate == 0 || channels == 0 {
        return Vec::new();
    }
    if in_rate == out_rate {
        return samples.to_vec();
    }

    let ch = usize::from(channels);
    let in_frames = samples.len() / ch;
    if in_frames == 0 {
        return Vec::new();
    }

    let in_frames_u64 = u64::try_from(in_frames).unwrap_or(u64::MAX);
    let out_frames_u64 = (in_frames_u64 * u64::from(out_rate)) / u64::from(in_rate);
    let out_frames = usize::try_from(out_frames_u64).unwrap_or(0);
    if out_frames == 0 {
        return Vec::new();
    }

    let fracstep = (u64::from(in_rate) * 256) / u64::from(out_rate);
    let mut out = Vec::with_capacity(out_frames * ch);
    let mut src_frame: usize = 0;
    let mut sample_frac: u64 = 0;

    for _ in 0..out_frames {
        let step = usize::try_from(sample_frac >> 8).unwrap_or(0);
        src_frame = src_frame.saturating_add(step);
        sample_frac &= 255;
        sample_frac += fracstep;

        let base = src_frame.saturating_mul(ch);
        for j in 0..ch {
            let val = samples.get(base + j).copied().unwrap_or(0);
            out.push(val);
        }
    }

    out
}
