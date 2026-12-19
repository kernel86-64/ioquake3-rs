//! Quake III Arena `RoQ` cinematic video and audio decoder (`code/client/cl_cin.c`).
//!
//! Decodes id Tech 3 `.roq` streams containing:
//! - 8-byte `ROQ_IDENT` (`0x1084`) stream headers with frame rate metadata
//! - `ROQ_QUAD_INFO` (`0x1001`) frame geometry chunks
//! - `ROQ_QUAD_CODEBOOK` (`0x1002`) 2x2 and 4x4 (plus 2x-upscaled 8x8) YUV vector codebooks
//! - `ROQ_QUAD_VQ` (`0x1011`) 16x16 -> 8x8 -> 4x4 -> 2x2 quadtree video frames with
//!   `MOT` skip, `FCC` motion compensation, `SLD` single-cell fill, and `CCC` subdivision
//! - `ROQ_SOUND_MONO` (`0x1020`) and `ROQ_SOUND_STEREO` (`0x1021`) square-table DPCM audio
//! - `ROQ_PACKET` (`0x1030`) chunk containers, plus `ROQ_QUAD_JPEG` (`0x1012`) and
//!   `ROQ_QUAD_HANG` (`0x1013`) skip handling
//!
//! Also provides [`build_roq_chunk`] and [`RoqEncoder`] to construct valid synthetic `RoQ`
//! bitstreams for tests and renderer `videoMap` verification.

use std::fmt;

/// `RoQ` file magic identifier (`0x1084`).
pub const ROQ_IDENT: u16 = 0x1084;

/// Legacy quad root chunk identifier (`0x1000`).
pub const ROQ_QUAD: u16 = 0x1000;

/// Video stream geometry chunk (`0x1001`).
pub const ROQ_QUAD_INFO: u16 = 0x1001;

/// Vector-quantization codebook chunk (`0x1002`, `ROQ_CODEBOOK` in `cl_cin.c`).
pub const ROQ_QUAD_CODEBOOK: u16 = 0x1002;

/// Vector-quantized video frame chunk (`0x1011`).
pub const ROQ_QUAD_VQ: u16 = 0x1011;

/// Embedded JPEG video frame chunk (`0x1012`, skipped by ioq3).
pub const ROQ_QUAD_JPEG: u16 = 0x1012;

/// No-op hang marker chunk (`0x1013`).
pub const ROQ_QUAD_HANG: u16 = 0x1013;

/// Mono square-table DPCM audio chunk (`0x1020`, `ZA_SOUND_MONO` in `cl_cin.c`).
pub const ROQ_SOUND_MONO: u16 = 0x1020;

/// Stereo square-table DPCM audio chunk (`0x1021`, `ZA_SOUND_STEREO` in `cl_cin.c`).
pub const ROQ_SOUND_STEREO: u16 = 0x1021;

/// Container packet holding concatenated nested chunks (`0x1030`).
pub const ROQ_PACKET: u16 = 0x1030;

/// Default playback framerate when the file header specifies `0` FPS.
pub const ROQ_DEFAULT_FPS: u16 = 30;

/// Audio sample rate in Hz used by all `RoQ` cinematic audio chunks.
pub const ROQ_AUDIO_SAMPLE_RATE: u32 = 22_050;

/// Maximum permitted `RoQ` chunk payload size in bytes (matches `cin.file[65536]` in `cl_cin.c`).
pub const ROQ_MAX_CHUNK_SIZE: u32 = 65_536;

/// Maximum permitted frame width or height in pixels to prevent unbounded allocations.
pub const ROQ_MAX_DIMENSION: u16 = 4096;

/// Byte length of both the `RoQ` file header and each `RoQ` chunk header.
pub const ROQ_HEADER_SIZE: usize = 8;

/// Quadtree 2-bit flag: skip / hold pixels from the current ping-pong buffer.
pub const ROQ_ID_MOT: u8 = 0x00;

/// Quadtree 2-bit flag: motion-compensated copy from the previous frame buffer.
pub const ROQ_ID_FCC: u8 = 0x01;

/// Quadtree 2-bit flag: single-cell VQ fill (`vq8` at 8x8 level, `vq4` at 4x4 level).
pub const ROQ_ID_SLD: u8 = 0x02;

/// Quadtree 2-bit flag: subdivide (8x8 into four 4x4 blocks, or 4x4 into four 2x2 `vq2` cells).
pub const ROQ_ID_CCC: u8 = 0x03;

/// Cinematic playback status (`e_status` in `code/qcommon/q_shared.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CinStatus {
    /// Decoder is idle or holding the final frame (`FMV_IDLE`).
    #[default]
    Idle,
    /// Decoder is actively playing frames (`FMV_PLAY`).
    Play,
    /// End of stream reached or playback stopped (`FMV_EOF`).
    Eof,
    /// Stream wrapped back to the start on loop (`FMV_LOOPED`).
    Loop,
}

/// End-of-stream playback policy corresponding to `CIN_loop` and `CIN_hold` in `cl_cin.c`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum LoopMode {
    /// Stop at end of stream and transition to [`CinStatus::Eof`].
    #[default]
    Once,
    /// Rewind to the first chunk after the header and transition through [`CinStatus::Loop`].
    Loop,
    /// Keep the last decoded video frame available and transition to [`CinStatus::Idle`].
    HoldAtEnd,
}

/// Errors produced while validating, decoding, or encoding a `RoQ` bitstream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoqError {
    /// Input ended before the 8-byte `ROQ_IDENT` header could be read.
    TruncatedHeader {
        /// Number of bytes actually available.
        actual_len: usize,
    },
    /// Stream magic did not equal [`ROQ_IDENT`] (`0x1084`).
    InvalidMagic {
        /// 16-bit little-endian value found at bytes `0..2`.
        found: u16,
    },
    /// A chunk header or payload extended past the end of the stream or enclosing packet.
    TruncatedChunk {
        /// Chunk type identifier (`0` if the 8-byte header itself was truncated).
        chunk_id: u16,
        /// Minimum bytes required.
        expected: usize,
        /// Bytes actually available.
        available: usize,
    },
    /// A chunk payload exceeded [`ROQ_MAX_CHUNK_SIZE`].
    ChunkTooLarge {
        /// Chunk type identifier.
        chunk_id: u16,
        /// Declared or provided payload size in bytes.
        size: u32,
    },
    /// `ROQ_QUAD_INFO` dimensions were zero, not multiples of 16, or above [`ROQ_MAX_DIMENSION`].
    InvalidDimensions {
        /// Declared width in pixels.
        width: u16,
        /// Declared height in pixels.
        height: u16,
    },
    /// A `ROQ_QUAD_VQ` chunk was encountered before any `ROQ_QUAD_INFO` chunk.
    MissingQuadInfo,
    /// An `FCC` motion vector referenced pixels outside the previous frame bounds.
    MotionOutOfBounds {
        /// Computed source X coordinate in pixels.
        x: i32,
        /// Computed source Y coordinate in pixels.
        y: i32,
        /// Block width and height in pixels (`4` or `8`).
        block_size: usize,
        /// Frame width in pixels.
        width: usize,
        /// Frame height in pixels.
        height: usize,
    },
    /// A `ROQ_SOUND_STEREO` chunk had an odd byte length.
    OddStereoAudioLength {
        /// Odd payload length in bytes.
        length: usize,
    },
    /// Codebook entry counts could not be represented in a `ROQ_QUAD_CODEBOOK` header.
    InvalidCodebookCount {
        /// Requested number of 2x2 codebook entries.
        two_count: usize,
        /// Requested number of 4x4 codebook entries.
        four_count: usize,
    },
    /// Unrecognized `RoQ` chunk identifier.
    UnknownChunk {
        /// Unknown 16-bit chunk ID.
        chunk_id: u16,
    },
}

impl fmt::Display for RoqError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader { actual_len } => {
                write!(
                    f,
                    "truncated RoQ file header: expected {ROQ_HEADER_SIZE} bytes, got {actual_len}"
                )
            }
            Self::InvalidMagic { found } => {
                write!(
                    f,
                    "invalid RoQ magic: expected 0x{ROQ_IDENT:04x}, found 0x{found:04x}"
                )
            }
            Self::TruncatedChunk {
                chunk_id,
                expected,
                available,
            } => {
                write!(
                    f,
                    "truncated RoQ chunk 0x{chunk_id:04x}: expected {expected} bytes, available {available}"
                )
            }
            Self::ChunkTooLarge { chunk_id, size } => {
                write!(
                    f,
                    "RoQ chunk 0x{chunk_id:04x} payload size {size} exceeds maximum {ROQ_MAX_CHUNK_SIZE}"
                )
            }
            Self::InvalidDimensions { width, height } => {
                write!(
                    f,
                    "invalid RoQ frame dimensions {width}x{height} (must be positive multiples of 16 up to {ROQ_MAX_DIMENSION})"
                )
            }
            Self::MissingQuadInfo => {
                write!(f, "ROQ_QUAD_VQ encountered before ROQ_QUAD_INFO")
            }
            Self::MotionOutOfBounds {
                x,
                y,
                block_size,
                width,
                height,
            } => {
                write!(
                    f,
                    "RoQ motion vector ({x}, {y}) for {block_size}x{block_size} block out of {width}x{height} frame bounds"
                )
            }
            Self::OddStereoAudioLength { length } => {
                write!(f, "ROQ_SOUND_STEREO payload length {length} must be even")
            }
            Self::InvalidCodebookCount {
                two_count,
                four_count,
            } => {
                write!(
                    f,
                    "invalid RoQ codebook counts: two={two_count}, four={four_count}"
                )
            }
            Self::UnknownChunk { chunk_id } => {
                write!(f, "unknown RoQ chunk id 0x{chunk_id:04x}")
            }
        }
    }
}

impl std::error::Error for RoqError {}

/// 8-byte `RoQ` chunk header (`id`, `size`, `arg`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoqChunkHeader {
    /// 16-bit chunk type identifier (e.g. [`ROQ_QUAD_VQ`]).
    pub id: u16,
    /// Payload length in bytes following this 8-byte header.
    pub size: u32,
    /// 16-bit chunk-specific argument (`roq_flags` in `cl_cin.c`).
    pub arg: u16,
}

impl RoqChunkHeader {
    /// Parse an 8-byte little-endian `RoQ` chunk header from the start of `bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::TruncatedChunk`] if fewer than 8 bytes are available.
    pub fn parse(bytes: &[u8]) -> Result<Self, RoqError> {
        let Some(head) = bytes.get(..ROQ_HEADER_SIZE) else {
            return Err(RoqError::TruncatedChunk {
                chunk_id: 0,
                expected: ROQ_HEADER_SIZE,
                available: bytes.len(),
            });
        };
        let id = u16::from_le_bytes([head[0], head[1]]);
        let size = u32::from_le_bytes([head[2], head[3], head[4], head[5]]);
        let arg = u16::from_le_bytes([head[6], head[7]]);
        Ok(Self { id, size, arg })
    }

    /// Encode this chunk header into 8 little-endian bytes.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; ROQ_HEADER_SIZE] {
        let [id0, id1] = self.id.to_le_bytes();
        let [s0, s1, s2, s3] = self.size.to_le_bytes();
        let [a0, a1] = self.arg.to_le_bytes();
        [id0, id1, s0, s1, s2, s3, a0, a1]
    }
}

/// Decoded `ROQ_QUAD_INFO` (`0x1001`) video geometry metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoqQuadInfo {
    /// Video frame width in pixels.
    pub width: u16,
    /// Video frame height in pixels.
    pub height: u16,
    /// Maximum quadtree block dimension (typically `8`).
    pub max_quad_size: u16,
    /// Minimum quadtree block dimension (typically `4`).
    pub min_quad_size: u16,
}

impl RoqQuadInfo {
    /// Validate that width and height are non-zero multiples of 16 within [`ROQ_MAX_DIMENSION`].
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::InvalidDimensions`] when geometry constraints are violated.
    pub const fn validate(self) -> Result<(), RoqError> {
        if self.width == 0
            || self.height == 0
            || !self.width.is_multiple_of(16)
            || !self.height.is_multiple_of(16)
            || self.width > ROQ_MAX_DIMENSION
            || self.height > ROQ_MAX_DIMENSION
        {
            return Err(RoqError::InvalidDimensions {
                width: self.width,
                height: self.height,
            });
        }
        Ok(())
    }

    /// Parse an 8-byte `ROQ_QUAD_INFO` payload.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::TruncatedChunk`] if fewer than 8 bytes are provided or
    /// [`RoqError::InvalidDimensions`] if width/height are invalid.
    pub fn parse(payload: &[u8]) -> Result<Self, RoqError> {
        if payload.len() < 8 {
            return Err(RoqError::TruncatedChunk {
                chunk_id: ROQ_QUAD_INFO,
                expected: 8,
                available: payload.len(),
            });
        }
        let info = Self {
            width: u16::from_le_bytes([payload[0], payload[1]]),
            height: u16::from_le_bytes([payload[2], payload[3]]),
            max_quad_size: u16::from_le_bytes([payload[4], payload[5]]),
            min_quad_size: u16::from_le_bytes([payload[6], payload[7]]),
        };
        info.validate()?;
        Ok(info)
    }
}

/// Parsed `RoQ` chunk from a cinematic stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoqChunk {
    /// Video stream geometry (`ROQ_QUAD_INFO = 0x1001`).
    QuadInfo(RoqQuadInfo),
    /// Vector-quantization codebook update (`ROQ_QUAD_CODEBOOK = 0x1002`).
    QuadCodebook {
        /// Raw 16-bit chunk argument encoding 2x2 and 4x4 codebook counts.
        flags: u16,
        /// Raw codebook payload bytes.
        payload: Vec<u8>,
    },
    /// Vector-quantized video frame (`ROQ_QUAD_VQ = 0x1011`).
    QuadVq {
        /// Global horizontal motion offset (`roqF0`, high byte of `arg` as `i8`).
        mean_x: i8,
        /// Global vertical motion offset (`roqF1`, low byte of `arg` as `i8`).
        mean_y: i8,
        /// Interleaved quadtree codewords and index bytes.
        payload: Vec<u8>,
    },
    /// Embedded JPEG video chunk (`ROQ_QUAD_JPEG = 0x1012`).
    QuadJpeg(Vec<u8>),
    /// No-op hang marker (`ROQ_QUAD_HANG = 0x1013`).
    QuadHang,
    /// Mono DPCM audio chunk (`ROQ_SOUND_MONO = 0x1020`).
    SoundMono {
        /// Initial 16-bit predictor (`arg`).
        initial: u16,
        /// Encoded DPCM delta indices.
        payload: Vec<u8>,
    },
    /// Stereo DPCM audio chunk (`ROQ_SOUND_STEREO = 0x1021`).
    SoundStereo {
        /// Packed initial predictors (high byte = left, low byte = right).
        initial: u16,
        /// Interleaved `(left, right)` DPCM delta indices.
        payload: Vec<u8>,
    },
    /// Container packet holding `count` nested chunks (`ROQ_PACKET = 0x1030`).
    Packet {
        /// Declared number of nested chunks (`arg`).
        count: u16,
        /// Concatenated nested chunk bytes.
        payload: Vec<u8>,
    },
}

/// Parse one [`RoqChunk`] starting at `bytes[0]`, returning the chunk and total bytes consumed.
///
/// # Errors
///
/// Returns [`RoqError`] if the header or payload is truncated, exceeds [`ROQ_MAX_CHUNK_SIZE`],
/// has invalid geometry, or carries an unknown chunk ID.
pub fn parse_roq_chunk(bytes: &[u8]) -> Result<(RoqChunk, usize), RoqError> {
    let header = RoqChunkHeader::parse(bytes)?;
    if header.size > ROQ_MAX_CHUNK_SIZE {
        return Err(RoqError::ChunkTooLarge {
            chunk_id: header.id,
            size: header.size,
        });
    }
    let Ok(payload_len) = usize::try_from(header.size) else {
        return Err(RoqError::ChunkTooLarge {
            chunk_id: header.id,
            size: header.size,
        });
    };
    let total_len = ROQ_HEADER_SIZE.saturating_add(payload_len);
    let Some(payload) = bytes.get(ROQ_HEADER_SIZE..total_len) else {
        return Err(RoqError::TruncatedChunk {
            chunk_id: header.id,
            expected: payload_len,
            available: bytes.len().saturating_sub(ROQ_HEADER_SIZE),
        });
    };

    let chunk = match header.id {
        ROQ_QUAD_INFO => RoqChunk::QuadInfo(RoqQuadInfo::parse(payload)?),
        ROQ_QUAD_CODEBOOK => RoqChunk::QuadCodebook {
            flags: header.arg,
            payload: payload.to_vec(),
        },
        ROQ_QUAD_VQ => {
            let [lo, hi] = header.arg.to_le_bytes();
            RoqChunk::QuadVq {
                mean_x: i8::from_le_bytes([hi]),
                mean_y: i8::from_le_bytes([lo]),
                payload: payload.to_vec(),
            }
        }
        ROQ_QUAD_JPEG => RoqChunk::QuadJpeg(payload.to_vec()),
        ROQ_QUAD_HANG => RoqChunk::QuadHang,
        ROQ_SOUND_MONO => RoqChunk::SoundMono {
            initial: header.arg,
            payload: payload.to_vec(),
        },
        ROQ_SOUND_STEREO => {
            if !payload.len().is_multiple_of(2) {
                return Err(RoqError::OddStereoAudioLength {
                    length: payload.len(),
                });
            }
            RoqChunk::SoundStereo {
                initial: header.arg,
                payload: payload.to_vec(),
            }
        }
        ROQ_PACKET => RoqChunk::Packet {
            count: header.arg,
            payload: payload.to_vec(),
        },
        other => return Err(RoqError::UnknownChunk { chunk_id: other }),
    };

    Ok((chunk, total_len))
}

/// Channel layout for a decoded [`RoqAudioFrame`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RoqAudioChannels {
    /// Single-channel PCM (`ROQ_SOUND_MONO`).
    Mono,
    /// Interleaved `[L, R, L, R, ...]` stereo PCM (`ROQ_SOUND_STEREO`).
    Stereo,
}

impl RoqAudioChannels {
    /// Number of audio channels (`1` for mono, `2` for stereo).
    #[must_use]
    pub const fn count(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }
}

/// Decoded 16-bit signed PCM audio chunk produced from a `RoQ` stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoqAudioFrame {
    /// Sample rate in Hz (always [`ROQ_AUDIO_SAMPLE_RATE`] = `22_050`).
    pub sample_rate: u32,
    /// Mono or stereo channel layout.
    pub channels: RoqAudioChannels,
    /// Signed 16-bit PCM samples (interleaved `[L, R, ...]` when stereo).
    pub samples: Vec<i16>,
}

/// Decoded RGBA8888 video frame produced from a `ROQ_QUAD_VQ` chunk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoqVideoFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// 0-based video frame index within the current playback pass.
    pub frame_index: u64,
    /// Tightly packed row-major RGBA8888 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

impl RoqVideoFrame {
    /// Return the `[R, G, B, A]` pixel at `(x, y)`, or `None` if out of bounds.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let width = usize::try_from(self.width).ok()?;
        let x_idx = usize::try_from(x).ok()?;
        let y_idx = usize::try_from(y).ok()?;
        let off = y_idx
            .checked_mul(width)?
            .checked_add(x_idx)?
            .checked_mul(4)?;
        let slice = self.rgba.get(off..off + 4)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }
}

/// Result of advancing a [`RoqDecoder`] by one decoded media step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoqStep {
    /// A decoded RGBA8888 video frame (`ROQ_QUAD_VQ`).
    Video(RoqVideoFrame),
    /// A decoded 16-bit PCM audio frame (`ROQ_SOUND_MONO` or `ROQ_SOUND_STEREO`).
    Audio(RoqAudioFrame),
    /// Stream reached the end in [`LoopMode::Loop`] and rewound to frame 0.
    Looped,
}

/// Build ioquake3's 256-entry square DPCM lookup table (`RllSetupTable` in `cl_cin.c`).
///
/// Entries `0..128` store `z * z` and entries `128..256` store `-(z * z)`.
#[must_use]
pub const fn roq_sqr_table() -> [i16; 256] {
    let mut table = [0_i16; 256];
    let mut idx: usize = 0;
    let mut z: i16 = 0;
    while idx < 128 {
        let sq = z * z;
        table[idx] = sq;
        table[idx + 128] = -sq;
        idx += 1;
        z += 1;
    }
    table
}

/// Decode a mono `RoQ` DPCM payload into signed 16-bit PCM samples (`RllDecodeMonoToMono`).
///
/// Matches `cl_cin.c` with `signedOutput = 0`: `prev` begins at `initial` reinterpreted as
/// two's-complement `i16`, and each input byte adds `sqr_table[byte]` with 16-bit wrapping.
#[must_use]
pub fn decode_dpcm_mono(payload: &[u8], initial: u16) -> Vec<i16> {
    let sqr = roq_sqr_table();
    let mut prev = i16::from_le_bytes(initial.to_le_bytes());
    let mut out = Vec::with_capacity(payload.len());
    for &byte in payload {
        prev = prev.wrapping_add(sqr[usize::from(byte)]);
        out.push(prev);
    }
    out
}

/// Decode a mono `RoQ` DPCM payload duplicated into interleaved stereo samples
/// (`RllDecodeMonoToStereo` in `cl_cin.c`).
#[must_use]
pub fn decode_dpcm_mono_to_stereo(payload: &[u8], initial: u16) -> Vec<i16> {
    let sqr = roq_sqr_table();
    let mut prev = i16::from_le_bytes(initial.to_le_bytes());
    let mut out = Vec::with_capacity(payload.len().saturating_mul(2));
    for &byte in payload {
        prev = prev.wrapping_add(sqr[usize::from(byte)]);
        out.push(prev);
        out.push(prev);
    }
    out
}

/// Decode a stereo `RoQ` DPCM payload into interleaved `[L, R, ...]` signed 16-bit PCM samples
/// (`RllDecodeStereoToStereo` in `cl_cin.c` with `signedOutput = 0`).
///
/// `initial`'s high byte seeds the left channel (`initial & 0xff00`) and its low byte seeds
/// the right channel (`(initial & 0x00ff) << 8`).
///
/// # Errors
///
/// Returns [`RoqError::OddStereoAudioLength`] if `payload.len()` is odd.
pub fn decode_dpcm_stereo(payload: &[u8], initial: u16) -> Result<Vec<i16>, RoqError> {
    if !payload.len().is_multiple_of(2) {
        return Err(RoqError::OddStereoAudioLength {
            length: payload.len(),
        });
    }
    let sqr = roq_sqr_table();
    let [lo, hi] = initial.to_le_bytes();
    let mut prev_l = i16::from_le_bytes([0, hi]);
    let mut prev_r = i16::from_le_bytes([0, lo]);
    let mut out = Vec::with_capacity(payload.len());
    let (pairs, _) = payload.as_chunks::<2>();
    for &[left_delta, right_delta] in pairs {
        prev_l = prev_l.wrapping_add(sqr[usize::from(left_delta)]);
        prev_r = prev_r.wrapping_add(sqr[usize::from(right_delta)]);
        out.push(prev_l);
        out.push(prev_r);
    }
    Ok(out)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "exact C (long) truncation for ROQ_GenYUVTables; all table entries lie in [-15000, 15000]"
)]
fn trunc_f32_to_i32(value: f32) -> i32 {
    value as i32
}

/// Precomputed YUV -> RGB fixed-point lookup tables matching `ROQ_GenYUVTables` in `cl_cin.c`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoqYuvTables {
    yy: [i32; 256],
    ub: [i32; 256],
    ug: [i32; 256],
    vg: [i32; 256],
    vr: [i32; 256],
}

impl Default for RoqYuvTables {
    fn default() -> Self {
        Self::new()
    }
}

impl RoqYuvTables {
    /// Generate the exact `ROQ_YY_tab`, `ROQ_UB_tab`, `ROQ_UG_tab`, `ROQ_VG_tab`, and
    /// `ROQ_VR_tab` lookup tables from `ROQ_GenYUVTables` in `code/client/cl_cin.c`.
    #[must_use]
    pub fn new() -> Self {
        const COEFF_UB: f32 = (1.77200_f32 / 2.0_f32) * 64.0_f32 + 0.5_f32;
        const COEFF_VR: f32 = (1.40200_f32 / 2.0_f32) * 64.0_f32 + 0.5_f32;
        const COEFF_UG: f32 = (0.34414_f32 / 2.0_f32) * 64.0_f32 + 0.5_f32;
        const COEFF_VG: f32 = (0.71414_f32 / 2.0_f32) * 64.0_f32 + 0.5_f32;

        let mut yy = [0_i32; 256];
        let mut ub = [0_i32; 256];
        let mut ug = [0_i32; 256];
        let mut vg = [0_i32; 256];
        let mut vr = [0_i32; 256];

        for i in 0_u16..256 {
            let idx = usize::from(i);
            let x_int = 2_i16 * i16::try_from(i).unwrap_or(0) - 255_i16;
            let x = f32::from(x_int);
            let i_i32 = i32::from(i);

            ub[idx] = trunc_f32_to_i32((COEFF_UB * x) + 32.0_f32);
            vr[idx] = trunc_f32_to_i32((COEFF_VR * x) + 32.0_f32);
            ug[idx] = trunc_f32_to_i32(-COEFF_UG * x);
            vg[idx] = trunc_f32_to_i32((-COEFF_VG * x) + 32.0_f32);
            yy[idx] = (i_i32 << 6) | (i_i32 >> 2);
        }

        Self { yy, ub, ug, vg, vr }
    }

    /// Convert a `(y, u, v)` triple to RGBA8888 (`[R, G, B, 255]`), matching `yuv_to_rgb24`.
    #[must_use]
    pub fn yuv_to_rgba(&self, y: u8, u: u8, v: u8) -> [u8; 4] {
        let luma = self.yy[usize::from(y)];
        let u_idx = usize::from(u);
        let v_idx = usize::from(v);

        let red = (luma + self.vr[v_idx]) >> 6;
        let green = (luma + self.ug[u_idx] + self.vg[v_idx]) >> 6;
        let blue = (luma + self.ub[u_idx]) >> 6;

        let r_u8 = u8::try_from(red.clamp(0, 255)).unwrap_or(0);
        let g_u8 = u8::try_from(green.clamp(0, 255)).unwrap_or(0);
        let b_u8 = u8::try_from(blue.clamp(0, 255)).unwrap_or(0);
        [r_u8, g_u8, b_u8, 255]
    }

    /// Convert a `(y, u, v)` triple to packed RGB565, matching `yuv_to_rgb` in `cl_cin.c`.
    #[must_use]
    pub fn yuv_to_rgb565(&self, y: u8, u: u8, v: u8) -> u16 {
        let luma = self.yy[usize::from(y)];
        let u_idx = usize::from(u);
        let v_idx = usize::from(v);

        let red = ((luma + self.vr[v_idx]) >> 9).clamp(0, 31);
        let green = ((luma + self.ug[u_idx] + self.vg[v_idx]) >> 8).clamp(0, 63);
        let blue = ((luma + self.ub[u_idx]) >> 9).clamp(0, 31);

        let r_u16 = u16::try_from(red).unwrap_or(0);
        let g_u16 = u16::try_from(green).unwrap_or(0);
        let b_u16 = u16::try_from(blue).unwrap_or(0);
        (r_u16 << 11) | (g_u16 << 5) | b_u16
    }

    /// Access the `ROQ_YY_tab` luminance table.
    #[must_use]
    pub const fn yy_table(&self) -> &[i32; 256] {
        &self.yy
    }

    /// Access the `ROQ_UB_tab` blue chroma table.
    #[must_use]
    pub const fn ub_table(&self) -> &[i32; 256] {
        &self.ub
    }

    /// Access the `ROQ_UG_tab` U-to-green chroma table.
    #[must_use]
    pub const fn ug_table(&self) -> &[i32; 256] {
        &self.ug
    }

    /// Access the `ROQ_VG_tab` V-to-green chroma table.
    #[must_use]
    pub const fn vg_table(&self) -> &[i32; 256] {
        &self.vg
    }

    /// Access the `ROQ_VR_tab` red chroma table.
    #[must_use]
    pub const fn vr_table(&self) -> &[i32; 256] {
        &self.vr
    }
}

#[derive(Clone, Copy)]
enum QuadCode {
    Mot,
    Fcc,
    Sld,
    Ccc,
}

/// Stateful quadtree reader matching `blitVQQuad32fs` in `cl_cin.c`.
struct VqBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    celdata: u16,
    remaining_codes: u8,
}

impl<'a> VqBitReader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            celdata: 0,
            remaining_codes: 0,
        }
    }

    fn next_code(&mut self) -> Result<QuadCode, RoqError> {
        if self.remaining_codes == 0 {
            let Some(word) = self.data.get(self.pos..self.pos + 2) else {
                return Err(RoqError::TruncatedChunk {
                    chunk_id: ROQ_QUAD_VQ,
                    expected: self.pos + 2,
                    available: self.data.len(),
                });
            };
            self.celdata = u16::from_le_bytes([word[0], word[1]]);
            self.pos += 2;
            self.remaining_codes = 7;
        } else {
            self.remaining_codes -= 1;
        }
        let bits = (self.celdata >> 14) & 0x03;
        self.celdata <<= 2;
        Ok(match bits {
            0 => QuadCode::Mot,
            1 => QuadCode::Fcc,
            2 => QuadCode::Sld,
            _ => QuadCode::Ccc,
        })
    }

    fn next_byte(&mut self) -> Result<u8, RoqError> {
        let Some(&byte) = self.data.get(self.pos) else {
            return Err(RoqError::TruncatedChunk {
                chunk_id: ROQ_QUAD_VQ,
                expected: self.pos + 1,
                available: self.data.len(),
            });
        };
        self.pos += 1;
        Ok(byte)
    }
}

/// Streaming decoder for id Tech 3 `RoQ` cinematic files (`code/client/cl_cin.c`).
pub struct RoqDecoder {
    data: Vec<u8>,
    cursor: usize,
    packet_end: Option<usize>,
    fps: u16,
    status: CinStatus,
    loop_mode: LoopMode,
    quad_info: Option<RoqQuadInfo>,
    frames_decoded: u64,
    yuv: RoqYuvTables,
    vq2: Vec<[u8; 16]>,
    vq4: Vec<[u8; 64]>,
    vq8: Vec<[u8; 256]>,
    buffers: [Vec<u8>; 2],
    last_buffer_index: Option<usize>,
}

impl fmt::Debug for RoqDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoqDecoder")
            .field("data_len", &self.data.len())
            .field("cursor", &self.cursor)
            .field("fps", &self.fps)
            .field("status", &self.status)
            .field("loop_mode", &self.loop_mode)
            .field("quad_info", &self.quad_info)
            .field("frames_decoded", &self.frames_decoded)
            .finish_non_exhaustive()
    }
}

impl RoqDecoder {
    /// Open and validate a `RoQ` bitstream from a borrowed byte slice.
    ///
    /// Validates the 8-byte file header magic (`ROQ_IDENT = 0x1084`) and extracts the
    /// stream framerate (defaulting to [`ROQ_DEFAULT_FPS`] = `30` when header FPS is `0`).
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::TruncatedHeader`] if `bytes.len() < 8` or
    /// [`RoqError::InvalidMagic`] if bytes `0..2` do not equal `0x1084`.
    pub fn open(bytes: &[u8]) -> Result<Self, RoqError> {
        Self::from_vec(bytes.to_vec())
    }

    /// Open and validate a `RoQ` bitstream from an owned `Vec<u8>`.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::TruncatedHeader`] if `data.len() < 8` or
    /// [`RoqError::InvalidMagic`] if bytes `0..2` do not equal `0x1084`.
    pub fn from_vec(data: Vec<u8>) -> Result<Self, RoqError> {
        if data.len() < ROQ_HEADER_SIZE {
            return Err(RoqError::TruncatedHeader {
                actual_len: data.len(),
            });
        }
        let magic = u16::from_le_bytes([data[0], data[1]]);
        if magic != ROQ_IDENT {
            return Err(RoqError::InvalidMagic { found: magic });
        }
        let raw_fps = u16::from_le_bytes([data[6], data[7]]);
        let fps = if raw_fps == 0 {
            ROQ_DEFAULT_FPS
        } else {
            raw_fps
        };

        Ok(Self {
            data,
            cursor: ROQ_HEADER_SIZE,
            packet_end: None,
            fps,
            status: CinStatus::Play,
            loop_mode: LoopMode::Once,
            quad_info: None,
            frames_decoded: 0,
            yuv: RoqYuvTables::new(),
            vq2: vec![[0_u8; 16]; 256],
            vq4: vec![[0_u8; 64]; 256],
            vq8: vec![[0_u8; 256]; 256],
            buffers: [Vec::new(), Vec::new()],
            last_buffer_index: None,
        })
    }

    /// Return the stream framerate in frames per second.
    #[must_use]
    pub const fn fps(&self) -> u16 {
        self.fps
    }

    /// Return the current playback status.
    #[must_use]
    pub const fn status(&self) -> CinStatus {
        self.status
    }

    /// Return the configured end-of-stream loop policy.
    #[must_use]
    pub const fn loop_mode(&self) -> LoopMode {
        self.loop_mode
    }

    /// Configure the end-of-stream playback policy (`Once`, `Loop`, or `HoldAtEnd`).
    pub const fn set_loop_mode(&mut self, mode: LoopMode) {
        self.loop_mode = mode;
    }

    /// Return the decoded `ROQ_QUAD_INFO` metadata once seen in the stream.
    #[must_use]
    pub const fn quad_info(&self) -> Option<RoqQuadInfo> {
        self.quad_info
    }

    /// Return the video dimensions `(width, height)` in pixels once `ROQ_QUAD_INFO` has been read.
    #[must_use]
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.quad_info
            .map(|info| (u32::from(info.width), u32::from(info.height)))
    }

    /// Return the number of video frames decoded in the current playback pass.
    #[must_use]
    pub const fn frames_decoded(&self) -> u64 {
        self.frames_decoded
    }

    /// Return the precomputed YUV -> RGBA lookup tables used by this decoder.
    #[must_use]
    pub const fn yuv_tables(&self) -> &RoqYuvTables {
        &self.yuv
    }

    /// Borrow the RGBA8888 pixel buffer of the most recently decoded video frame, if any.
    #[must_use]
    pub fn current_frame_rgba(&self) -> Option<&[u8]> {
        let idx = self.last_buffer_index?;
        self.buffers.get(idx).map(Vec::as_slice)
    }

    /// Stop playback and set status to [`CinStatus::Eof`].
    pub const fn stop(&mut self) {
        self.status = CinStatus::Eof;
    }

    /// Rewind the stream back to the first chunk after the file header and reset decoder state.
    pub fn reset(&mut self) {
        self.cursor = ROQ_HEADER_SIZE;
        self.packet_end = None;
        self.frames_decoded = 0;
        self.last_buffer_index = None;
        self.status = CinStatus::Play;
        for entry in &mut self.vq2 {
            entry.fill(0);
        }
        for entry in &mut self.vq4 {
            entry.fill(0);
        }
        for entry in &mut self.vq8 {
            entry.fill(0);
        }
        self.buffers[0].fill(0);
        self.buffers[1].fill(0);
    }

    /// Advance the stream until the next video frame, audio frame, loop wrap, or end of stream.
    ///
    /// Metadata chunks (`ROQ_QUAD_INFO`, `ROQ_QUAD_CODEBOOK`, `ROQ_PACKET`, `ROQ_QUAD_JPEG`,
    /// `ROQ_QUAD_HANG`) are applied transparently while advancing to the next media payload.
    ///
    /// Returns:
    /// - `Ok(Some(RoqStep::Video(frame)))` on `ROQ_QUAD_VQ`
    /// - `Ok(Some(RoqStep::Audio(audio)))` on `ROQ_SOUND_MONO` or `ROQ_SOUND_STEREO`
    /// - `Ok(Some(RoqStep::Looped))` when wrapping at end-of-stream under [`LoopMode::Loop`]
    ///   (with [`Self::status`] set to [`CinStatus::Loop`]; the subsequent call resumes in
    ///   [`CinStatus::Play`])
    /// - `Ok(None)` when at end-of-stream under [`LoopMode::Once`] ([`CinStatus::Eof`]) or
    ///   [`LoopMode::HoldAtEnd`] ([`CinStatus::Idle`])
    ///
    /// # Errors
    ///
    /// Returns [`RoqError`] if the bitstream is truncated, malformed, references out-of-bounds
    /// motion coordinates, or contains an unrecognized chunk ID.
    pub fn decode_next_frame(&mut self) -> Result<Option<RoqStep>, RoqError> {
        match self.status {
            CinStatus::Eof | CinStatus::Idle => return Ok(None),
            CinStatus::Loop => {
                self.status = CinStatus::Play;
            }
            CinStatus::Play => {}
        }

        loop {
            if let Some(end) = self.packet_end
                && self.cursor >= end
            {
                self.packet_end = None;
            }

            let active_end = self.packet_end.unwrap_or(self.data.len());
            if self.cursor >= active_end {
                return Ok(self.handle_eof());
            }

            let header = RoqChunkHeader::parse(&self.data[self.cursor..active_end])?;
            if header.id == ROQ_IDENT {
                // ioq3 treats a mid-stream ROQ_IDENT sentinel (0x1084) as EOF/loop.
                return Ok(self.handle_eof());
            }
            if header.size > ROQ_MAX_CHUNK_SIZE {
                return Err(RoqError::ChunkTooLarge {
                    chunk_id: header.id,
                    size: header.size,
                });
            }
            let Ok(payload_len) = usize::try_from(header.size) else {
                return Err(RoqError::ChunkTooLarge {
                    chunk_id: header.id,
                    size: header.size,
                });
            };
            let payload_start = self.cursor + ROQ_HEADER_SIZE;
            let payload_end = payload_start.saturating_add(payload_len);
            if payload_end > active_end {
                return Err(RoqError::TruncatedChunk {
                    chunk_id: header.id,
                    expected: payload_len,
                    available: active_end.saturating_sub(payload_start),
                });
            }

            if header.id == ROQ_PACKET {
                self.cursor = payload_start;
                if payload_len > 0 {
                    self.packet_end = Some(payload_end);
                }
                continue;
            }

            self.cursor = payload_end;

            match header.id {
                ROQ_QUAD_INFO => {
                    let info = RoqQuadInfo::parse(&self.data[payload_start..payload_end])?;
                    self.apply_quad_info(info);
                }
                ROQ_QUAD_CODEBOOK => {
                    self.decode_codebook(payload_start, payload_end, header.arg)?;
                }
                ROQ_QUAD_VQ => {
                    let [lo, hi] = header.arg.to_le_bytes();
                    let mean_x = i8::from_le_bytes([hi]);
                    let mean_y = i8::from_le_bytes([lo]);
                    let frame = self.decode_quad_vq(payload_start, payload_end, mean_x, mean_y)?;
                    return Ok(Some(RoqStep::Video(frame)));
                }
                ROQ_SOUND_MONO => {
                    let samples =
                        decode_dpcm_mono(&self.data[payload_start..payload_end], header.arg);
                    return Ok(Some(RoqStep::Audio(RoqAudioFrame {
                        sample_rate: ROQ_AUDIO_SAMPLE_RATE,
                        channels: RoqAudioChannels::Mono,
                        samples,
                    })));
                }
                ROQ_SOUND_STEREO => {
                    let samples =
                        decode_dpcm_stereo(&self.data[payload_start..payload_end], header.arg)?;
                    return Ok(Some(RoqStep::Audio(RoqAudioFrame {
                        sample_rate: ROQ_AUDIO_SAMPLE_RATE,
                        channels: RoqAudioChannels::Stereo,
                        samples,
                    })));
                }
                ROQ_QUAD_JPEG | ROQ_QUAD_HANG => {
                    // Ignored/no-op chunks in cl_cin.c.
                }
                other => {
                    self.status = CinStatus::Eof;
                    return Err(RoqError::UnknownChunk { chunk_id: other });
                }
            }
        }
    }

    fn handle_eof(&mut self) -> Option<RoqStep> {
        match self.loop_mode {
            LoopMode::Once => {
                self.status = CinStatus::Eof;
                None
            }
            LoopMode::HoldAtEnd => {
                self.status = CinStatus::Idle;
                None
            }
            LoopMode::Loop => {
                self.reset();
                self.status = CinStatus::Loop;
                Some(RoqStep::Looped)
            }
        }
    }

    fn apply_quad_info(&mut self, info: RoqQuadInfo) {
        let dims_changed = self
            .quad_info
            .is_none_or(|prev| prev.width != info.width || prev.height != info.height);
        self.quad_info = Some(info);
        if dims_changed {
            let byte_len = usize::from(info.width) * usize::from(info.height) * 4;
            self.buffers[0] = vec![0_u8; byte_len];
            self.buffers[1] = vec![0_u8; byte_len];
            self.last_buffer_index = None;
        }
    }

    fn decode_codebook(&mut self, start: usize, end: usize, flags: u16) -> Result<(), RoqError> {
        let payload = &self.data[start..end];
        let (two_count, four_count) = codebook_counts(flags, payload.len());
        let expected_bytes = two_count * 6 + four_count * 4;
        if payload.len() < expected_bytes {
            return Err(RoqError::TruncatedChunk {
                chunk_id: ROQ_QUAD_CODEBOOK,
                expected: expected_bytes,
                available: payload.len(),
            });
        }

        let mut pos = 0;
        for cell in self.vq2.iter_mut().take(two_count) {
            let y0 = payload[pos];
            let y1 = payload[pos + 1];
            let y2 = payload[pos + 2];
            let y3 = payload[pos + 3];
            let u = payload[pos + 4];
            let v = payload[pos + 5];
            pos += 6;

            cell[0..4].copy_from_slice(&self.yuv.yuv_to_rgba(y0, u, v));
            cell[4..8].copy_from_slice(&self.yuv.yuv_to_rgba(y1, u, v));
            cell[8..12].copy_from_slice(&self.yuv.yuv_to_rgba(y2, u, v));
            cell[12..16].copy_from_slice(&self.yuv.yuv_to_rgba(y3, u, v));
        }

        for k in 0..four_count {
            let tl = usize::from(payload[pos]);
            let tr = usize::from(payload[pos + 1]);
            let bl = usize::from(payload[pos + 2]);
            let br = usize::from(payload[pos + 3]);
            pos += 4;

            let vq4_entry = &mut self.vq4[k];
            let top_left = &self.vq2[tl];
            let top_right = &self.vq2[tr];
            let bot_left = &self.vq2[bl];
            let bot_right = &self.vq2[br];

            // 4x4 row-major layout: top two rows from (tl, tr), bottom two rows from (bl, br).
            vq4_entry[0..8].copy_from_slice(&top_left[0..8]);
            vq4_entry[8..16].copy_from_slice(&top_right[0..8]);
            vq4_entry[16..24].copy_from_slice(&top_left[8..16]);
            vq4_entry[24..32].copy_from_slice(&top_right[8..16]);
            vq4_entry[32..40].copy_from_slice(&bot_left[0..8]);
            vq4_entry[40..48].copy_from_slice(&bot_right[0..8]);
            vq4_entry[48..56].copy_from_slice(&bot_left[8..16]);
            vq4_entry[56..64].copy_from_slice(&bot_right[8..16]);

            // 8x8 cell is the 4x4 cell doubled horizontally and vertically (VQ2TO4 in cl_cin.c).
            let vq8_entry = &mut self.vq8[k];
            for row in 0..4 {
                let src_row = &vq4_entry[row * 16..(row + 1) * 16];
                let mut doubled = [0_u8; 32];
                for col in 0..4 {
                    let px = &src_row[col * 4..(col + 1) * 4];
                    doubled[col * 8..col * 8 + 4].copy_from_slice(px);
                    doubled[col * 8 + 4..col * 8 + 8].copy_from_slice(px);
                }
                let dst_row_a = (row * 2) * 32;
                let dst_row_b = (row * 2 + 1) * 32;
                vq8_entry[dst_row_a..dst_row_a + 32].copy_from_slice(&doubled);
                vq8_entry[dst_row_b..dst_row_b + 32].copy_from_slice(&doubled);
            }
        }

        Ok(())
    }

    fn decode_quad_vq(
        &mut self,
        start: usize,
        end: usize,
        mean_x: i8,
        mean_y: i8,
    ) -> Result<RoqVideoFrame, RoqError> {
        let Some(info) = self.quad_info else {
            return Err(RoqError::MissingQuadInfo);
        };
        let width = usize::from(info.width);
        let height = usize::from(info.height);
        let stride = width * 4;
        let dst_idx = usize::from(!self.frames_decoded.is_multiple_of(2));

        let (buf0, buf1) = self.buffers.split_at_mut(1);
        let (dst, prev): (&mut [u8], &[u8]) = if dst_idx == 0 {
            (&mut buf0[0], &buf1[0])
        } else {
            (&mut buf1[0], &buf0[0])
        };

        let mut reader = VqBitReader::new(&self.data[start..end]);

        for mb_y in (0..height).step_by(16) {
            for mb_x in (0..width).step_by(16) {
                let blocks_8x8 = [
                    (mb_x, mb_y),
                    (mb_x + 8, mb_y),
                    (mb_x, mb_y + 8),
                    (mb_x + 8, mb_y + 8),
                ];

                for (x8, y8) in blocks_8x8 {
                    match reader.next_code()? {
                        QuadCode::Mot => {}
                        QuadCode::Fcc => {
                            let mv = reader.next_byte()?;
                            copy_motion_block(
                                prev,
                                dst,
                                MotionCopyParams {
                                    width,
                                    height,
                                    stride,
                                    dst_x: x8,
                                    dst_y: y8,
                                    block_size: 8,
                                    motion_byte: mv,
                                    mean_x,
                                    mean_y,
                                },
                            )?;
                        }
                        QuadCode::Sld => {
                            let idx = usize::from(reader.next_byte()?);
                            blit_block(dst, stride, x8, y8, &self.vq8[idx], 8);
                        }
                        QuadCode::Ccc => {
                            decode_subdivided_8x8(
                                &mut reader,
                                &self.vq2,
                                &self.vq4,
                                prev,
                                dst,
                                FrameBlockContext {
                                    width,
                                    height,
                                    stride,
                                    origin_x: x8,
                                    origin_y: y8,
                                    mean_x,
                                    mean_y,
                                },
                            )?;
                        }
                    }
                }
            }
        }

        // Mirror cl_cin.c line 1142: after frame 0 finishes, duplicate buffer 0 into buffer 1
        // so frame 1 MOT skips retain frame 0 pixels.
        if self.frames_decoded == 0 {
            let (first, second) = self.buffers.split_at_mut(1);
            second[0].copy_from_slice(&first[0]);
        }

        let frame_index = self.frames_decoded;
        self.frames_decoded += 1;
        self.last_buffer_index = Some(dst_idx);

        Ok(RoqVideoFrame {
            width: u32::from(info.width),
            height: u32::from(info.height),
            frame_index,
            rgba: self.buffers[dst_idx].clone(),
        })
    }
}

#[derive(Clone, Copy)]
struct FrameBlockContext {
    width: usize,
    height: usize,
    stride: usize,
    origin_x: usize,
    origin_y: usize,
    mean_x: i8,
    mean_y: i8,
}

fn decode_subdivided_8x8(
    reader: &mut VqBitReader<'_>,
    vq2: &[[u8; 16]],
    vq4: &[[u8; 64]],
    prev: &[u8],
    dst: &mut [u8],
    ctx: FrameBlockContext,
) -> Result<(), RoqError> {
    let blocks_4x4 = [
        (ctx.origin_x, ctx.origin_y),
        (ctx.origin_x + 4, ctx.origin_y),
        (ctx.origin_x, ctx.origin_y + 4),
        (ctx.origin_x + 4, ctx.origin_y + 4),
    ];

    for (x4, y4) in blocks_4x4 {
        match reader.next_code()? {
            QuadCode::Mot => {}
            QuadCode::Fcc => {
                let mv = reader.next_byte()?;
                copy_motion_block(
                    prev,
                    dst,
                    MotionCopyParams {
                        width: ctx.width,
                        height: ctx.height,
                        stride: ctx.stride,
                        dst_x: x4,
                        dst_y: y4,
                        block_size: 4,
                        motion_byte: mv,
                        mean_x: ctx.mean_x,
                        mean_y: ctx.mean_y,
                    },
                )?;
            }
            QuadCode::Sld => {
                let idx = usize::from(reader.next_byte()?);
                blit_block(dst, ctx.stride, x4, y4, &vq4[idx], 4);
            }
            QuadCode::Ccc => {
                let i0 = usize::from(reader.next_byte()?);
                let i1 = usize::from(reader.next_byte()?);
                let i2 = usize::from(reader.next_byte()?);
                let i3 = usize::from(reader.next_byte()?);
                blit_block(dst, ctx.stride, x4, y4, &vq2[i0], 2);
                blit_block(dst, ctx.stride, x4 + 2, y4, &vq2[i1], 2);
                blit_block(dst, ctx.stride, x4, y4 + 2, &vq2[i2], 2);
                blit_block(dst, ctx.stride, x4 + 2, y4 + 2, &vq2[i3], 2);
            }
        }
    }
    Ok(())
}

fn codebook_counts(flags: u16, payload_len: usize) -> (usize, usize) {
    if flags == 0 {
        return (256, 256);
    }
    let hi = usize::from(flags >> 8);
    let lo = usize::from(flags & 0xff);
    let two = if hi == 0 { 256 } else { hi };
    let four = if lo == 0 && payload_len == two * 6 + 256 * 4 {
        256
    } else {
        lo
    };
    (two, four)
}

fn blit_block(
    dst: &mut [u8],
    stride: usize,
    dst_x: usize,
    dst_y: usize,
    src: &[u8],
    block_size: usize,
) {
    let row_bytes = block_size * 4;
    for row in 0..block_size {
        let dst_off = (dst_y + row) * stride + dst_x * 4;
        let src_off = row * row_bytes;
        dst[dst_off..dst_off + row_bytes].copy_from_slice(&src[src_off..src_off + row_bytes]);
    }
}

#[derive(Clone, Copy)]
struct MotionCopyParams {
    width: usize,
    height: usize,
    stride: usize,
    dst_x: usize,
    dst_y: usize,
    block_size: usize,
    motion_byte: u8,
    mean_x: i8,
    mean_y: i8,
}

fn copy_motion_block(
    prev: &[u8],
    dst: &mut [u8],
    params: MotionCopyParams,
) -> Result<(), RoqError> {
    // Matches RoQPrepMcomp in cl_cin.c:
    //   mx = -(x_nibble + mean_x - 8) = 8 - (motion_byte >> 4) - mean_x
    //   my = -(y_nibble + mean_y - 8) = 8 - (motion_byte & 0x0f) - mean_y
    let delta_col = 8_i32 - i32::from(params.motion_byte >> 4) - i32::from(params.mean_x);
    let delta_row = 8_i32 - i32::from(params.motion_byte & 0x0f) - i32::from(params.mean_y);

    let Ok(dst_col) = i32::try_from(params.dst_x) else {
        return Err(RoqError::MotionOutOfBounds {
            x: i32::MAX,
            y: 0,
            block_size: params.block_size,
            width: params.width,
            height: params.height,
        });
    };
    let Ok(dst_row) = i32::try_from(params.dst_y) else {
        return Err(RoqError::MotionOutOfBounds {
            x: 0,
            y: i32::MAX,
            block_size: params.block_size,
            width: params.width,
            height: params.height,
        });
    };
    let Ok(width_i32) = i32::try_from(params.width) else {
        return Err(RoqError::MotionOutOfBounds {
            x: dst_col,
            y: dst_row,
            block_size: params.block_size,
            width: params.width,
            height: params.height,
        });
    };
    let Ok(height_i32) = i32::try_from(params.height) else {
        return Err(RoqError::MotionOutOfBounds {
            x: dst_col,
            y: dst_row,
            block_size: params.block_size,
            width: params.width,
            height: params.height,
        });
    };
    let Ok(block_i32) = i32::try_from(params.block_size) else {
        return Err(RoqError::MotionOutOfBounds {
            x: dst_col,
            y: dst_row,
            block_size: params.block_size,
            width: params.width,
            height: params.height,
        });
    };

    let src_col = dst_col + delta_col;
    let src_row = dst_row + delta_row;
    if src_col < 0
        || src_row < 0
        || src_col + block_i32 > width_i32
        || src_row + block_i32 > height_i32
    {
        return Err(RoqError::MotionOutOfBounds {
            x: src_col,
            y: src_row,
            block_size: params.block_size,
            width: params.width,
            height: params.height,
        });
    }

    let Ok(src_x) = usize::try_from(src_col) else {
        return Err(RoqError::MotionOutOfBounds {
            x: src_col,
            y: src_row,
            block_size: params.block_size,
            width: params.width,
            height: params.height,
        });
    };
    let Ok(src_y) = usize::try_from(src_row) else {
        return Err(RoqError::MotionOutOfBounds {
            x: src_col,
            y: src_row,
            block_size: params.block_size,
            width: params.width,
            height: params.height,
        });
    };

    let row_bytes = params.block_size * 4;
    for row in 0..params.block_size {
        let src_off = (src_y + row) * params.stride + src_x * 4;
        let dst_off = (params.dst_y + row) * params.stride + params.dst_x * 4;
        dst[dst_off..dst_off + row_bytes].copy_from_slice(&prev[src_off..src_off + row_bytes]);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Synthetic RoQ Bitstream Builder / Encoder Helpers
// ---------------------------------------------------------------------------

/// Build a raw `RoQ` chunk (8-byte header followed by `payload`).
///
/// # Errors
///
/// Returns [`RoqError::ChunkTooLarge`] if `payload.len()` exceeds [`ROQ_MAX_CHUNK_SIZE`].
pub fn build_roq_chunk(id: u16, arg: u16, payload: &[u8]) -> Result<Vec<u8>, RoqError> {
    let Ok(size) = u32::try_from(payload.len()) else {
        return Err(RoqError::ChunkTooLarge {
            chunk_id: id,
            size: u32::MAX,
        });
    };
    if size > ROQ_MAX_CHUNK_SIZE {
        return Err(RoqError::ChunkTooLarge { chunk_id: id, size });
    }
    let header = RoqChunkHeader { id, size, arg };
    let mut out = Vec::with_capacity(ROQ_HEADER_SIZE + payload.len());
    out.extend_from_slice(&header.to_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Encode a desired previous-frame offset `(dx, dy)` and global mean `(mean_x, mean_y)` into
/// a `RoQ` `FCC` motion byte `(x_nibble << 4) | y_nibble`.
///
/// Returns `None` if the required nibble falls outside `0..=15`.
#[must_use]
pub fn encode_motion_byte(dx: i8, dy: i8, mean_x: i8, mean_y: i8) -> Option<u8> {
    let x = 8_i16 - i16::from(mean_x) - i16::from(dx);
    let y = 8_i16 - i16::from(mean_y) - i16::from(dy);
    if !(0..=15).contains(&x) || !(0..=15).contains(&y) {
        return None;
    }
    let x_u8 = u8::try_from(x).ok()?;
    let y_u8 = u8::try_from(y).ok()?;
    Some((x_u8 << 4) | y_u8)
}

/// A 2x2 YUV codebook entry (`y0, y1, y2, y3, u, v`) for [`RoqEncoder::push_codebook`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RoqCodebook2x2 {
    /// Four 8-bit luminance samples in row-major 2x2 order (`[tl, tr, bl, br]`).
    pub y: [u8; 4],
    /// Blue chroma component (`U` / `Cb`).
    pub u: u8,
    /// Red chroma component (`V` / `Cr`).
    pub v: u8,
}

impl RoqCodebook2x2 {
    /// Create a uniform-color 2x2 codebook entry with identical luminance on all four pixels.
    #[must_use]
    pub const fn solid(y: u8, u: u8, v: u8) -> Self {
        Self {
            y: [y, y, y, y],
            u,
            v,
        }
    }
}

/// A 4x4 codebook entry indexing four 2x2 cells in Z-order (`[tl, tr, bl, br]`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RoqCodebook4x4 {
    /// Indices into `vq2` in Z-order: `[top_left, top_right, bottom_left, bottom_right]`.
    pub indices: [u8; 4],
}

impl RoqCodebook4x4 {
    /// Create a 4x4 codebook entry repeating a single 2x2 cell in all four quadrants.
    #[must_use]
    pub const fn uniform(vq2_index: u8) -> Self {
        Self {
            indices: [vq2_index, vq2_index, vq2_index, vq2_index],
        }
    }
}

/// Quadtree operation for a 4x4 sub-block inside a subdivided 8x8 block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Quad4Op {
    /// `ROQ_ID_MOT`: leave existing pixels in the current ping-pong buffer untouched.
    Mot,
    /// `ROQ_ID_FCC`: motion-compensated 4x4 copy from the previous frame.
    Fcc(u8),
    /// `ROQ_ID_SLD`: fill 4x4 block from `vq4[index]`.
    Sld(u8),
    /// `ROQ_ID_CCC`: fill four 2x2 sub-blocks in Z-order from `vq2[indices[0..4]]`.
    Ccc([u8; 4]),
}

/// Quadtree operation for an 8x8 block (four per 16x16 macroblock in Z-order).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Quad8Op {
    /// `ROQ_ID_MOT`: leave existing pixels in the current ping-pong buffer untouched.
    Mot,
    /// `ROQ_ID_FCC`: motion-compensated 8x8 copy from the previous frame.
    Fcc(u8),
    /// `ROQ_ID_SLD`: fill 8x8 block from `vq8[index]`.
    Sld(u8),
    /// `ROQ_ID_CCC`: subdivide into four 4x4 sub-blocks in Z-order.
    Ccc([Quad4Op; 4]),
}

/// Builder for constructing valid synthetic `RoQ` bitstreams for tests and `videoMap` fixtures.
#[derive(Clone, Debug)]
pub struct RoqEncoder {
    bytes: Vec<u8>,
}

impl RoqEncoder {
    /// Create a new `RoQ` stream starting with the 8-byte `ROQ_IDENT` header and `fps`.
    #[must_use]
    pub fn new(fps: u16) -> Self {
        let header = RoqChunkHeader {
            id: ROQ_IDENT,
            size: u32::MAX,
            arg: fps,
        };
        Self {
            bytes: header.to_bytes().to_vec(),
        }
    }

    /// Append a raw `RoQ` chunk.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::ChunkTooLarge`] if `payload.len()` exceeds [`ROQ_MAX_CHUNK_SIZE`].
    pub fn push_raw_chunk(
        &mut self,
        id: u16,
        arg: u16,
        payload: &[u8],
    ) -> Result<&mut Self, RoqError> {
        let chunk = build_roq_chunk(id, arg, payload)?;
        self.bytes.extend_from_slice(&chunk);
        Ok(self)
    }

    /// Append a `ROQ_QUAD_INFO` (`0x1001`) chunk with `max_quad_size = 8` and `min_quad_size = 4`.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::InvalidDimensions`] if `width` or `height` are not valid multiples of 16.
    pub fn push_quad_info(&mut self, width: u16, height: u16) -> Result<&mut Self, RoqError> {
        let info = RoqQuadInfo {
            width,
            height,
            max_quad_size: 8,
            min_quad_size: 4,
        };
        info.validate()?;
        let [w0, w1] = width.to_le_bytes();
        let [h0, h1] = height.to_le_bytes();
        let payload = [w0, w1, h0, h1, 8, 0, 4, 0];
        self.push_raw_chunk(ROQ_QUAD_INFO, 0, &payload)
    }

    /// Append a `ROQ_QUAD_CODEBOOK` (`0x1002`) chunk updating `two` (2x2) and `four` (4x4/8x8)
    /// codebook entries.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::InvalidCodebookCount`] if `two.len()` is `0` or `> 256`,
    /// `four.len() > 256`, or `(two.len() == 256 && four.is_empty())` (which is unrepresentable
    /// because `flags == 0` encodes `(256, 256)` in `RoQ`).
    pub fn push_codebook(
        &mut self,
        two: &[RoqCodebook2x2],
        four: &[RoqCodebook4x4],
    ) -> Result<&mut Self, RoqError> {
        let two_len = two.len();
        let four_len = four.len();
        if two_len == 0 || two_len > 256 || four_len > 256 || (two_len == 256 && four_len == 0) {
            return Err(RoqError::InvalidCodebookCount {
                two_count: two_len,
                four_count: four_len,
            });
        }

        let hi = if two_len == 256 {
            0_u8
        } else {
            u8::try_from(two_len).unwrap_or(0)
        };
        let lo = if four_len == 256 {
            0_u8
        } else {
            u8::try_from(four_len).unwrap_or(0)
        };
        let flags = u16::from_le_bytes([lo, hi]);

        let mut payload = Vec::with_capacity(two_len * 6 + four_len * 4);
        for entry in two {
            payload.extend_from_slice(&entry.y);
            payload.push(entry.u);
            payload.push(entry.v);
        }
        for entry in four {
            payload.extend_from_slice(&entry.indices);
        }
        self.push_raw_chunk(ROQ_QUAD_CODEBOOK, flags, &payload)
    }

    /// Append a `ROQ_QUAD_VQ` (`0x1011`) video frame chunk from an ordered slice of 8x8 quadtree
    /// operations (4 per 16x16 macroblock in Z-order, raster-ordered across macroblocks).
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::ChunkTooLarge`] if the encoded VQ payload exceeds [`ROQ_MAX_CHUNK_SIZE`].
    pub fn push_quad_vq(
        &mut self,
        mean_x: i8,
        mean_y: i8,
        ops: &[Quad8Op],
    ) -> Result<&mut Self, RoqError> {
        let mut payload = Vec::new();
        let mut writer = VqBitWriter::new(&mut payload);

        for &op8 in ops {
            match op8 {
                Quad8Op::Mot => {
                    writer.write_code(ROQ_ID_MOT);
                }
                Quad8Op::Fcc(mv) => {
                    writer.write_code(ROQ_ID_FCC);
                    writer.write_byte(mv);
                }
                Quad8Op::Sld(idx) => {
                    writer.write_code(ROQ_ID_SLD);
                    writer.write_byte(idx);
                }
                Quad8Op::Ccc(sub_ops) => {
                    writer.write_code(ROQ_ID_CCC);
                    for sub in sub_ops {
                        match sub {
                            Quad4Op::Mot => {
                                writer.write_code(ROQ_ID_MOT);
                            }
                            Quad4Op::Fcc(mv) => {
                                writer.write_code(ROQ_ID_FCC);
                                writer.write_byte(mv);
                            }
                            Quad4Op::Sld(idx) => {
                                writer.write_code(ROQ_ID_SLD);
                                writer.write_byte(idx);
                            }
                            Quad4Op::Ccc(indices) => {
                                writer.write_code(ROQ_ID_CCC);
                                for idx in indices {
                                    writer.write_byte(idx);
                                }
                            }
                        }
                    }
                }
            }
        }

        let arg = u16::from_le_bytes([mean_y.to_le_bytes()[0], mean_x.to_le_bytes()[0]]);
        self.push_raw_chunk(ROQ_QUAD_VQ, arg, &payload)
    }

    /// Append a `ROQ_SOUND_MONO` (`0x1020`) DPCM audio chunk.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::ChunkTooLarge`] if `dpcm_bytes.len()` exceeds [`ROQ_MAX_CHUNK_SIZE`].
    pub fn push_sound_mono(
        &mut self,
        initial: u16,
        dpcm_bytes: &[u8],
    ) -> Result<&mut Self, RoqError> {
        self.push_raw_chunk(ROQ_SOUND_MONO, initial, dpcm_bytes)
    }

    /// Append a `ROQ_SOUND_STEREO` (`0x1021`) DPCM audio chunk.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::OddStereoAudioLength`] if `dpcm_bytes.len()` is odd or
    /// [`RoqError::ChunkTooLarge`] if it exceeds [`ROQ_MAX_CHUNK_SIZE`].
    pub fn push_sound_stereo(
        &mut self,
        initial: u16,
        dpcm_bytes: &[u8],
    ) -> Result<&mut Self, RoqError> {
        if !dpcm_bytes.len().is_multiple_of(2) {
            return Err(RoqError::OddStereoAudioLength {
                length: dpcm_bytes.len(),
            });
        }
        self.push_raw_chunk(ROQ_SOUND_STEREO, initial, dpcm_bytes)
    }

    /// Append a `ROQ_PACKET` (`0x1030`) container wrapping pre-built raw chunks.
    ///
    /// # Errors
    ///
    /// Returns [`RoqError::ChunkTooLarge`] if the combined payload exceeds [`ROQ_MAX_CHUNK_SIZE`]
    /// or the chunk count exceeds `u16::MAX`.
    pub fn push_packet(&mut self, sub_chunks: &[Vec<u8>]) -> Result<&mut Self, RoqError> {
        let Ok(count) = u16::try_from(sub_chunks.len()) else {
            return Err(RoqError::ChunkTooLarge {
                chunk_id: ROQ_PACKET,
                size: u32::MAX,
            });
        };
        let total_len: usize = sub_chunks.iter().map(Vec::len).sum();
        let mut payload = Vec::with_capacity(total_len);
        for chunk in sub_chunks {
            payload.extend_from_slice(chunk);
        }
        self.push_raw_chunk(ROQ_PACKET, count, &payload)
    }

    /// Borrow the encoded `RoQ` stream bytes accumulated so far.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consume the builder and return the encoded `RoQ` bitstream.
    #[must_use]
    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

struct VqBitWriter<'a> {
    out: &'a mut Vec<u8>,
    word_offset: Option<usize>,
    current_word: u16,
    codes_in_word: u8,
}

impl<'a> VqBitWriter<'a> {
    const fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            word_offset: None,
            current_word: 0,
            codes_in_word: 8,
        }
    }

    fn write_code(&mut self, code: u8) {
        if self.codes_in_word == 8 {
            self.word_offset = Some(self.out.len());
            self.out.extend_from_slice(&[0, 0]);
            self.current_word = 0;
            self.codes_in_word = 0;
        }
        let shift = 14_u32 - u32::from(self.codes_in_word) * 2;
        self.current_word |= u16::from(code & 0x03) << shift;
        self.codes_in_word += 1;
        if let Some(off) = self.word_offset {
            let [lo, hi] = self.current_word.to_le_bytes();
            self.out[off] = lo;
            self.out[off + 1] = hi;
        }
    }

    fn write_byte(&mut self, byte: u8) {
        self.out.push(byte);
    }
}
