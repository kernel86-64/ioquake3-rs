//! AVI video/audio recorder and client screen/debug-graph routing
//! (`code/client/cl_avi.c`, `code/client/cl_scrn.c`).
//!
//! This module provides two pure safe-Rust client subsystems:
//! - [`AviRecorder`]: writes standard RIFF `AVI ` containers (`hdrl`/`avih`,
//!   video `strl`/`strh`/`strf` `BITMAPINFOHEADER`, optional PCM audio
//!   `strl`/`strh`/`strf` `WAVEFORMATEX`, `LIST movi` with `00dc`/`01wb` chunks
//!   and 2-byte RIFF padding, and a patched `idx1` index) into an in-memory
//!   `Vec<u8>` or any [`std::io::Write`] + [`std::io::Seek`] sink, with the
//!   2 GiB (`MAX_AVI_SIZE`) split guard from `cl_avi.c`.
//! - Client screen routing and 2D overlay helpers from `cl_scrn.c`:
//!   [`DebugGraph`] (1024-sample ring buffer and bar renderer),
//!   [`decide_screen_field`] (`SCR_DrawScreenField`), and virtual/native text
//!   drawing helpers ([`adjust_from_640`], [`draw_big_string`],
//!   [`draw_small_string_ext`]).

use std::fmt;
use std::io::{Cursor, Seek, SeekFrom, Write};

use ioq3_qcommon::q_shared::q_is_color_string;
use ioq3_renderer::types::{QHandle, RefExport};

use crate::cg_draw::{
    BIGCHAR_WIDTH, GLYPH_CELL_UV, Q3_COLORS, SCREEN_HEIGHT, SCREEN_WIDTH, SMALLCHAR_HEIGHT,
    SMALLCHAR_WIDTH, color_index,
};
use crate::cl_main::ConnState;

/// Default maximum AVI file size in bytes before triggering a split (`INT_MAX` in `cl_avi.c`).
pub const MAX_AVI_SIZE: u64 = 0x7fff_ffff;

/// Scanline alignment in bytes for uncompressed 24-bit BGR AVI frames (`AVI_LINE_PADDING`).
pub const AVI_LINE_PADDING: u32 = 4;

/// Uncompressed PCM format tag written into `WAVEFORMATEX::wFormatTag` (`WAV_FORMAT_PCM`).
pub const WAV_FORMAT_PCM: u16 = 1;

/// `avih` flag indicating an `idx1` chunk is present (`AVIF_HASINDEX`).
pub const AVIF_HASINDEX: u32 = 0x0000_0010;

/// `avih` flag indicating streams are interleaved (`AVIF_ISINTERLEAVED`).
pub const AVIF_ISINTERLEAVED: u32 = 0x0000_0100;

/// Combined `avih::dwFlags` value emitted by `cl_avi.c` (`AVIF_HASINDEX | AVIF_ISINTERLEAVED`).
pub const AVI_MAIN_HEADER_FLAGS: u32 = AVIF_HASINDEX | AVIF_ISINTERLEAVED;

/// `idx1` entry flag marking a video keyframe (`AVIIF_KEYFRAME`).
pub const AVIIF_KEYFRAME: u32 = 0x0000_0010;

/// `FourCC` chunk identifier for stream 0 compressed/uncompressed video frames (`00dc`).
pub const VIDEO_CHUNK_ID: [u8; 4] = *b"00dc";

/// `FourCC` chunk identifier for stream 1 PCM audio chunks (`01wb`).
pub const AUDIO_CHUNK_ID: [u8; 4] = *b"01wb";

/// Encoded size of a single `idx1` entry in bytes.
pub const AVI_INDEX_ENTRY_SIZE: usize = 16;

/// Number of samples held in the [`DebugGraph`] ring buffer (`values[1024]` in `cl_scrn.c`).
pub const DEBUG_GRAPH_SAMPLES: usize = 1024;

const AVIH_PAYLOAD_SIZE: u32 = 56;
const STRH_PAYLOAD_SIZE: u32 = 56;
const BITMAPINFOHEADER_SIZE: u32 = 40;
const WAVEFORMATEX_SIZE: u32 = 18;
const VIDEO_STRL_PAYLOAD_SIZE: u32 = 4 + (8 + STRH_PAYLOAD_SIZE) + (8 + BITMAPINFOHEADER_SIZE);
const AUDIO_STRL_PAYLOAD_SIZE: u32 = 4 + (8 + STRH_PAYLOAD_SIZE) + (8 + WAVEFORMATEX_SIZE);
const RIFF_CHUNK_HEADER_SIZE: u64 = 8;

/// Video stream codec written into the AVI headers (`cl_aviMotionJpeg` in `cl_avi.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum AviVideoCodec {
    /// Uncompressed 24-bit BGR (`BI_RGB`, `FourCC` `0`) with 4-byte scanline alignment.
    #[default]
    UncompressedBgr24,
    /// Motion-JPEG frames (`MJPG`).
    MotionJpeg,
}

/// Configuration for an [`AviRecorder`] session (`aviFileData_t` in `code/client/cl_avi.c`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AviConfig {
    /// Video frame width in pixels.
    pub width: u32,
    /// Video frame height in pixels.
    pub height: u32,
    /// Target video framerate in frames per second (`cl_aviFrameRate`).
    pub framerate: u32,
    /// Video stream encoding format.
    pub codec: AviVideoCodec,
    /// Audio sample rate in Hz (`0` disables audio stream creation).
    pub audio_rate: u32,
    /// Number of interleaved audio channels (`0` disables audio stream creation).
    pub audio_channels: u16,
    /// Bits per audio sample, e.g. `16` (`0` disables audio stream creation).
    pub audio_bits_per_sample: u16,
    /// Maximum allowed finalized AVI size in bytes (`MAX_AVI_SIZE` by default).
    pub max_file_size_bytes: u64,
}

impl Default for AviConfig {
    fn default() -> Self {
        Self {
            width: 640,
            height: 480,
            framerate: 30,
            codec: AviVideoCodec::UncompressedBgr24,
            audio_rate: 22_050,
            audio_channels: 2,
            audio_bits_per_sample: 16,
            max_file_size_bytes: MAX_AVI_SIZE,
        }
    }
}

impl AviConfig {
    /// Computes the PCM block alignment (`sampleSize = (bits / 8) * channels`) when audio
    /// capture is validly configured, or `None` when audio is disabled.
    #[must_use]
    pub fn audio_sample_size(&self) -> Option<u16> {
        if self.audio_rate == 0
            || self.audio_channels == 0
            || self.audio_bits_per_sample == 0
            || !self.audio_bits_per_sample.is_multiple_of(8)
        {
            return None;
        }
        let bytes_per_sample = self.audio_bits_per_sample / 8;
        let sample_size = bytes_per_sample.checked_mul(self.audio_channels)?;
        if sample_size == 0 {
            return None;
        }
        u32::from(sample_size).checked_mul(self.audio_rate)?;
        Some(sample_size)
    }

    /// Returns whether this configuration emits an interleaved PCM audio stream (`dwStreams == 2`).
    #[must_use]
    pub fn has_audio(&self) -> bool {
        self.audio_sample_size().is_some()
    }
}

/// Errors returned by [`AviRecorder`] construction, chunk writing, and finalization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AviError {
    /// Frame width or height is zero or exceeds RIFF/AVI representable bounds.
    InvalidDimensions,
    /// Target framerate is zero.
    InvalidFramerate,
    /// Input frame length does not match the configured dimensions or codec.
    InvalidFrameSize,
    /// Writing the requested chunk and its index entry would exceed `max_file_size_bytes`.
    SizeLimitExceeded,
    /// An operation was attempted after the recorder had already been closed.
    AlreadyClosed,
    /// Underlying I/O error from the backing writer or seeker.
    IoError(String),
}

impl fmt::Display for AviError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions => f.write_str(
                "AVI video dimensions must be non-zero and fit within 16-bit frame bounds",
            ),
            Self::InvalidFramerate => f.write_str("AVI framerate must be >= 1"),
            Self::InvalidFrameSize => {
                f.write_str("AVI frame buffer length does not match configured dimensions or codec")
            }
            Self::SizeLimitExceeded => {
                f.write_str("AVI write would exceed configured maximum file size")
            }
            Self::AlreadyClosed => f.write_str("AVI recorder is already closed"),
            Self::IoError(msg) => write!(f, "AVI I/O error: {msg}"),
        }
    }
}

impl std::error::Error for AviError {}

impl From<std::io::Error> for AviError {
    fn from(err: std::io::Error) -> Self {
        Self::IoError(err.to_string())
    }
}

/// Single 16-byte record in the AVI `idx1` index chunk (`code/client/cl_avi.c`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AviIndexEntry {
    /// `FourCC` chunk identifier (`b"00dc"` for video, `b"01wb"` for audio).
    pub chunk_id: [u8; 4],
    /// Chunk flags (`AVIIF_KEYFRAME` for video frames, `0` for audio chunks).
    pub flags: u32,
    /// Byte offset of the chunk header relative to the `"movi"` `FourCC` inside `LIST movi`.
    pub offset: u32,
    /// Unpadded payload byte length of the indexed chunk.
    pub size: u32,
}

/// Computes the 4-byte-aligned row stride in bytes for an uncompressed 24-bit BGR frame
/// (`PAD(width * 3, AVI_LINE_PADDING)`).
#[must_use]
pub fn avi_padded_row_bytes(width: u32) -> Option<u32> {
    let raw_row = width.checked_mul(3)?;
    let rem = raw_row % AVI_LINE_PADDING;
    if rem == 0 {
        Some(raw_row)
    } else {
        raw_row.checked_add(AVI_LINE_PADDING - rem)
    }
}

/// Computes the total byte size of one uncompressed BGR24 video frame payload with 4-byte
/// scanline padding (`PAD(width * 3, AVI_LINE_PADDING) * height`).
#[must_use]
pub fn avi_bgr24_frame_size(width: u32, height: u32) -> Option<u32> {
    let stride = avi_padded_row_bytes(width)?;
    stride.checked_mul(height)
}

/// Converts a tightly packed RGBA8888 frame buffer (`width * height * 4` bytes) into
/// 4-byte-scanline-padded BGR24 bytes matching `RB_TakeVideoFrameCmd` (`tr_init.c`).
///
/// # Errors
///
/// Returns [`AviError::InvalidDimensions`] when `width` or `height` is zero or overflows,
/// and [`AviError::InvalidFrameSize`] when `rgba.len() != width * height * 4`.
pub fn convert_rgba_to_bgr24_padded(
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<u8>, AviError> {
    validate_dimensions(width, height)?;
    let mut out = Vec::new();
    encode_rgba_to_bgr24_into(rgba, width, height, &mut out)?;
    Ok(out)
}

/// Pure safe-Rust RIFF/AVI video and PCM audio stream writer (`code/client/cl_avi.c`).
///
/// By default records into an in-memory `Cursor<Vec<u8>>` via [`AviRecorder::new`] and
/// [`AviRecorder::finish`], or into any [`Write`] + [`Seek`] sink via
/// [`AviRecorder::with_writer`] and [`AviRecorder::finish_into_writer`].
#[derive(Debug)]
pub struct AviRecorder<W = Cursor<Vec<u8>>> {
    writer: W,
    config: AviConfig,
    audio_sample_size: Option<u16>,
    movi_offset: u32,
    movi_size: u32,
    file_size: u64,
    video_frame_count: u32,
    audio_chunk_count: u32,
    audio_bytes_written: u64,
    max_record_size: u32,
    indices: Vec<AviIndexEntry>,
    encode_buf: Vec<u8>,
    closed: bool,
}

impl AviRecorder<Cursor<Vec<u8>>> {
    /// Creates a new in-memory [`AviRecorder`] backed by a `Vec<u8>` buffer.
    ///
    /// # Errors
    ///
    /// Returns [`AviError::InvalidDimensions`] when `config.width` or `config.height` is zero
    /// or out of bounds, [`AviError::InvalidFramerate`] when `config.framerate == 0`, or
    /// [`AviError::IoError`] if writing the initial header fails.
    pub fn new(config: AviConfig) -> Result<Self, AviError> {
        Self::with_writer(Cursor::new(Vec::new()), config)
    }

    /// Appends the `idx1` index chunk, patches the RIFF/`hdrl`/`movi` headers in place, and
    /// returns the completed AVI byte stream.
    ///
    /// # Errors
    ///
    /// Returns [`AviError::AlreadyClosed`] if [`Self::close`] was already called, or
    /// [`AviError::IoError`] / [`AviError::SizeLimitExceeded`] if finalizing fails.
    pub fn finish(mut self) -> Result<Vec<u8>, AviError> {
        self.close()?;
        Ok(self.writer.into_inner())
    }
}

impl<W: Write + Seek> AviRecorder<W> {
    /// Creates a new [`AviRecorder`] targeting any [`Write`] + [`Seek`] output stream.
    ///
    /// Reserves the exact RIFF `AVI `, `LIST hdrl`, and `LIST movi` header prefix at offset `0`
    /// so [`Self::close`] can seek back and patch final counts and chunk sizes cleanly.
    ///
    /// # Errors
    ///
    /// Returns [`AviError::InvalidDimensions`] when `config.width` or `config.height` is zero
    /// or overflows AVI bounds, [`AviError::InvalidFramerate`] when `config.framerate == 0`,
    /// or [`AviError::IoError`] if the underlying writer fails.
    pub fn with_writer(mut writer: W, config: AviConfig) -> Result<Self, AviError> {
        validate_dimensions(config.width, config.height)?;
        if config.framerate == 0 {
            return Err(AviError::InvalidFramerate);
        }

        let audio_sample_size = config.audio_sample_size();
        let (header, movi_offset) = build_avi_header(&HeaderPatch {
            config,
            audio_sample_size,
            riff_size: 0,
            movi_size: 0,
            video_frame_count: 0,
            audio_bytes_written: 0,
            max_record_size: 0,
        })?;

        writer.write_all(&header)?;
        let file_size = u64::try_from(header.len())
            .ok()
            .ok_or(AviError::SizeLimitExceeded)?;

        Ok(Self {
            writer,
            config,
            audio_sample_size,
            movi_offset,
            movi_size: 4, // Accounts for the 4-byte "movi" FourCC tag (`cl_avi.c:422`).
            file_size,
            video_frame_count: 0,
            audio_chunk_count: 0,
            audio_bytes_written: 0,
            max_record_size: 0,
            indices: Vec::new(),
            encode_buf: Vec::new(),
            closed: false,
        })
    }

    /// Converts an RGBA8888 frame (`width * height * 4` bytes) to 4-byte-aligned BGR24 and
    /// appends a `00dc` video chunk with 2-byte RIFF padding (`CL_WriteAVIVideoFrame`).
    ///
    /// # Errors
    ///
    /// Returns [`AviError::AlreadyClosed`] if the recorder is closed,
    /// [`AviError::InvalidFrameSize`] if the configured codec is not
    /// [`AviVideoCodec::UncompressedBgr24`] or `rgba.len() != width * height * 4`,
    /// [`AviError::SizeLimitExceeded`] if adding the frame would exceed
    /// `config.max_file_size_bytes`, or [`AviError::IoError`] on sink write failure.
    pub fn write_video_frame_rgba(&mut self, rgba: &[u8]) -> Result<(), AviError> {
        if self.closed {
            return Err(AviError::AlreadyClosed);
        }
        if self.config.codec != AviVideoCodec::UncompressedBgr24 {
            return Err(AviError::InvalidFrameSize);
        }

        encode_rgba_to_bgr24_into(
            rgba,
            self.config.width,
            self.config.height,
            &mut self.encode_buf,
        )?;
        let payload_len = self.encode_buf.len();
        if self.would_exceed_limit(payload_len) {
            return Err(AviError::SizeLimitExceeded);
        }

        let payload = std::mem::take(&mut self.encode_buf);
        let result = self.write_video_payload(&payload);
        self.encode_buf = payload;
        result
    }

    /// Appends a pre-encoded Motion-JPEG frame as a `00dc` video chunk with 2-byte RIFF
    /// padding (`CL_WriteAVIVideoFrame` with `cl_aviMotionJpeg = 1`).
    ///
    /// # Errors
    ///
    /// Returns [`AviError::AlreadyClosed`] if the recorder is closed,
    /// [`AviError::InvalidFrameSize`] if the configured codec is not
    /// [`AviVideoCodec::MotionJpeg`] or `jpeg_bytes` is empty,
    /// [`AviError::SizeLimitExceeded`] if adding the frame would exceed
    /// `config.max_file_size_bytes`, or [`AviError::IoError`] on sink write failure.
    pub fn write_video_frame_mjpeg(&mut self, jpeg_bytes: &[u8]) -> Result<(), AviError> {
        if self.closed {
            return Err(AviError::AlreadyClosed);
        }
        if self.config.codec != AviVideoCodec::MotionJpeg || jpeg_bytes.is_empty() {
            return Err(AviError::InvalidFrameSize);
        }
        if self.would_exceed_limit(jpeg_bytes.len()) {
            return Err(AviError::SizeLimitExceeded);
        }

        self.write_video_payload(jpeg_bytes)
    }

    /// Appends a PCM audio chunk (`01wb`) with 2-byte RIFF padding (`CL_WriteAVIAudioFrame`).
    ///
    /// When the recorder was configured without audio (`!config.has_audio()`) or `pcm_bytes`
    /// is empty, this is a no-op returning `Ok(())`.
    ///
    /// # Errors
    ///
    /// Returns [`AviError::AlreadyClosed`] if the recorder is closed,
    /// [`AviError::SizeLimitExceeded`] if adding the chunk would exceed
    /// `config.max_file_size_bytes`, or [`AviError::IoError`] on sink write failure.
    pub fn write_audio_pcm(&mut self, pcm_bytes: &[u8]) -> Result<(), AviError> {
        if self.closed {
            return Err(AviError::AlreadyClosed);
        }
        if self.audio_sample_size.is_none() || pcm_bytes.is_empty() {
            return Ok(());
        }
        if self.would_exceed_limit(pcm_bytes.len()) {
            return Err(AviError::SizeLimitExceeded);
        }

        let payload_len_u32 = u32::try_from(pcm_bytes.len())
            .ok()
            .ok_or(AviError::SizeLimitExceeded)?;
        self.write_movi_chunk(AUDIO_CHUNK_ID, 0, pcm_bytes)?;
        self.audio_chunk_count = self.audio_chunk_count.saturating_add(1);
        self.audio_bytes_written = self
            .audio_bytes_written
            .saturating_add(u64::from(payload_len_u32));
        Ok(())
    }

    /// Finalizes the AVI stream in place: writes the `idx1` index chunk, seeks back to byte `0`,
    /// patches all RIFF/`hdrl`/`movi` sizes and frame/sample counters, flushes the writer, and
    /// marks the recorder closed (`CL_CloseAVI`).
    ///
    /// # Errors
    ///
    /// Returns [`AviError::AlreadyClosed`] if the recorder was already closed,
    /// [`AviError::SizeLimitExceeded`] if the final RIFF/index sizes exceed 32-bit RIFF limits,
    /// or [`AviError::IoError`] if writing, seeking, or flushing fails.
    pub fn close(&mut self) -> Result<(), AviError> {
        if self.closed {
            return Err(AviError::AlreadyClosed);
        }

        let idx_payload_bytes = self
            .indices
            .len()
            .checked_mul(AVI_INDEX_ENTRY_SIZE)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(AviError::SizeLimitExceeded)?;

        self.writer.write_all(b"idx1")?;
        self.writer.write_all(&idx_payload_bytes.to_le_bytes())?;
        for entry in &self.indices {
            self.writer.write_all(&entry.chunk_id)?;
            self.writer.write_all(&entry.flags.to_le_bytes())?;
            self.writer.write_all(&entry.offset.to_le_bytes())?;
            self.writer.write_all(&entry.size.to_le_bytes())?;
        }

        self.file_size = self
            .file_size
            .checked_add(RIFF_CHUNK_HEADER_SIZE)
            .and_then(|n| n.checked_add(u64::from(idx_payload_bytes)))
            .ok_or(AviError::SizeLimitExceeded)?;

        let riff_size = self
            .file_size
            .checked_sub(RIFF_CHUNK_HEADER_SIZE)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(AviError::SizeLimitExceeded)?;

        let (patched_header, _) = build_avi_header(&HeaderPatch {
            config: self.config,
            audio_sample_size: self.audio_sample_size,
            riff_size,
            movi_size: self.movi_size,
            video_frame_count: self.video_frame_count,
            audio_bytes_written: self.audio_bytes_written,
            max_record_size: self.max_record_size,
        })?;

        self.writer.seek(SeekFrom::Start(0))?;
        self.writer.write_all(&patched_header)?;
        self.writer.flush()?;
        self.closed = true;
        Ok(())
    }

    /// Finalizes the AVI stream via [`Self::close`] and returns the underlying writer.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by [`Self::close`].
    pub fn finish_into_writer(mut self) -> Result<W, AviError> {
        self.close()?;
        Ok(self.writer)
    }

    fn write_video_payload(&mut self, payload: &[u8]) -> Result<(), AviError> {
        let payload_len_u32 = u32::try_from(payload.len())
            .ok()
            .ok_or(AviError::SizeLimitExceeded)?;
        self.write_movi_chunk(VIDEO_CHUNK_ID, AVIIF_KEYFRAME, payload)?;
        self.video_frame_count = self.video_frame_count.saturating_add(1);
        if payload_len_u32 > self.max_record_size {
            self.max_record_size = payload_len_u32;
        }
        Ok(())
    }

    fn write_movi_chunk(
        &mut self,
        chunk_id: [u8; 4],
        flags: u32,
        payload: &[u8],
    ) -> Result<(), AviError> {
        let payload_len = u32::try_from(payload.len())
            .ok()
            .ok_or(AviError::SizeLimitExceeded)?;
        let pad_len = u32::from((payload.len() & 1) == 1);

        // Offset relative to the "movi" FourCC (`cl_avi.c:466`: `fileSize - moviOffset - 8`).
        let movi_data_origin = u64::from(self.movi_offset) + RIFF_CHUNK_HEADER_SIZE;
        let chunk_offset = self
            .file_size
            .checked_sub(movi_data_origin)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(AviError::SizeLimitExceeded)?;

        let total_written = 8_u32
            .checked_add(payload_len)
            .and_then(|n| n.checked_add(pad_len))
            .ok_or(AviError::SizeLimitExceeded)?;

        self.writer.write_all(&chunk_id)?;
        self.writer.write_all(&payload_len.to_le_bytes())?;
        self.writer.write_all(payload)?;
        if pad_len == 1 {
            self.writer.write_all(&[0_u8])?;
        }

        self.file_size = self
            .file_size
            .checked_add(u64::from(total_written))
            .ok_or(AviError::SizeLimitExceeded)?;
        self.movi_size = self
            .movi_size
            .checked_add(total_written)
            .ok_or(AviError::SizeLimitExceeded)?;

        self.indices.push(AviIndexEntry {
            chunk_id,
            flags,
            offset: chunk_offset,
            size: payload_len,
        });
        Ok(())
    }
}

impl<W> AviRecorder<W> {
    /// Returns the number of video frames written so far (`afd.numVideoFrames`).
    #[must_use]
    pub const fn video_frame_count(&self) -> u32 {
        self.video_frame_count
    }

    /// Returns the number of audio chunks written so far (`afd.numAudioFrames`).
    #[must_use]
    pub const fn audio_chunk_count(&self) -> u32 {
        self.audio_chunk_count
    }

    /// Returns the total unpadded PCM audio bytes written so far (`afd.a.totalBytes`).
    #[must_use]
    pub const fn audio_bytes_written(&self) -> u64 {
        self.audio_bytes_written
    }

    /// Returns `true` if appending a `movi` chunk of `next_chunk_len` payload bytes (including
    /// its 8-byte header, 2-byte RIFF padding, and finalized `idx1` chunk) would exceed
    /// `config.max_file_size_bytes` or the 32-bit RIFF size ceiling (`CL_CheckFileSize`).
    #[must_use]
    pub fn would_exceed_limit(&self, next_chunk_len: usize) -> bool {
        let Ok(payload_u64) = u64::try_from(next_chunk_len) else {
            return true;
        };
        let pad = payload_u64 & 1;
        let chunk_total = RIFF_CHUNK_HEADER_SIZE
            .saturating_add(payload_u64)
            .saturating_add(pad);

        let Ok(next_index_count) = u64::try_from(self.indices.len().saturating_add(1)) else {
            return true;
        };
        let idx1_total = RIFF_CHUNK_HEADER_SIZE.saturating_add(
            next_index_count.saturating_mul(u64::try_from(AVI_INDEX_ENTRY_SIZE).unwrap_or(16)),
        );

        let projected = self
            .file_size
            .saturating_add(chunk_total)
            .saturating_add(idx1_total);
        let effective_limit = self.config.max_file_size_bytes.min(u64::from(u32::MAX));
        projected > effective_limit
    }

    /// Returns the recorded `idx1` entries in emission order.
    #[must_use]
    pub fn index_entries(&self) -> &[AviIndexEntry] {
        &self.indices
    }

    /// Returns the immutable configuration used to create this recorder.
    #[must_use]
    pub const fn config(&self) -> &AviConfig {
        &self.config
    }

    /// Returns whether [`AviRecorder::close`] has finalized this stream.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Returns the current byte length written to the underlying sink.
    #[must_use]
    pub const fn file_size(&self) -> u64 {
        self.file_size
    }

    /// Returns the byte offset of the `LIST movi` chunk header from the start of the file.
    #[must_use]
    pub const fn movi_offset(&self) -> u32 {
        self.movi_offset
    }

    /// Borrows the underlying writer.
    #[must_use]
    pub const fn writer(&self) -> &W {
        &self.writer
    }

    /// Consumes the recorder and returns the underlying writer without finalizing it.
    #[must_use]
    pub fn into_inner(self) -> W {
        self.writer
    }
}

struct HeaderPatch {
    config: AviConfig,
    audio_sample_size: Option<u16>,
    riff_size: u32,
    movi_size: u32,
    video_frame_count: u32,
    audio_bytes_written: u64,
    max_record_size: u32,
}

fn validate_dimensions(width: u32, height: u32) -> Result<(), AviError> {
    if width == 0 || height == 0 {
        return Err(AviError::InvalidDimensions);
    }
    if width > u32::from(u16::MAX) || height > u32::from(u16::MAX) {
        return Err(AviError::InvalidDimensions);
    }
    let bgr_size = avi_bgr24_frame_size(width, height).ok_or(AviError::InvalidDimensions)?;
    let _bgr_usize = usize::try_from(bgr_size)
        .ok()
        .ok_or(AviError::InvalidDimensions)?;
    let rgba_size = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(AviError::InvalidDimensions)?;
    let _rgba_usize = usize::try_from(rgba_size)
        .ok()
        .ok_or(AviError::InvalidDimensions)?;
    Ok(())
}

fn encode_rgba_to_bgr24_into(
    rgba: &[u8],
    width: u32,
    height: u32,
    out: &mut Vec<u8>,
) -> Result<(), AviError> {
    let width_usize = usize::try_from(width)
        .ok()
        .ok_or(AviError::InvalidDimensions)?;
    let height_usize = usize::try_from(height)
        .ok()
        .ok_or(AviError::InvalidDimensions)?;
    let expected_rgba = width_usize
        .checked_mul(height_usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(AviError::InvalidDimensions)?;
    if rgba.len() != expected_rgba {
        return Err(AviError::InvalidFrameSize);
    }

    let stride = avi_padded_row_bytes(width)
        .and_then(|s| usize::try_from(s).ok())
        .ok_or(AviError::InvalidDimensions)?;
    let raw_row = width_usize
        .checked_mul(3)
        .ok_or(AviError::InvalidDimensions)?;
    let row_pad = stride.saturating_sub(raw_row);
    let total_bgr = stride
        .checked_mul(height_usize)
        .ok_or(AviError::InvalidDimensions)?;

    out.clear();
    out.reserve(total_bgr);

    let rgba_row_len = width_usize * 4;
    for row in rgba.chunks_exact(rgba_row_len) {
        let (pixels, _) = row.as_chunks::<4>();
        for &[r, g, b, _a] in pixels {
            out.push(b);
            out.push(g);
            out.push(r);
        }
        for _ in 0..row_pad {
            out.push(0);
        }
    }
    Ok(())
}

fn build_avi_header(patch: &HeaderPatch) -> Result<(Vec<u8>, u32), AviError> {
    let hdrl_size = 4_u32
        + (8 + AVIH_PAYLOAD_SIZE)
        + (8 + VIDEO_STRL_PAYLOAD_SIZE)
        + if patch.audio_sample_size.is_some() {
            8 + AUDIO_STRL_PAYLOAD_SIZE
        } else {
            0
        };

    let mut buf = Vec::with_capacity(340);

    // Outer RIFF 'AVI ' header.
    buf.extend_from_slice(b"RIFF");
    push_u32_le(&mut buf, patch.riff_size);
    buf.extend_from_slice(b"AVI ");

    // LIST 'hdrl'
    buf.extend_from_slice(b"LIST");
    push_u32_le(&mut buf, hdrl_size);
    buf.extend_from_slice(b"hdrl");

    write_avih_chunk(&mut buf, patch);
    write_video_strl_chunk(&mut buf, patch)?;
    if let Some(sample_size_u16) = patch.audio_sample_size {
        write_audio_strl_chunk(&mut buf, patch, sample_size_u16);
    }

    let movi_offset = u32::try_from(buf.len())
        .ok()
        .ok_or(AviError::SizeLimitExceeded)?;

    // LIST 'movi' opening header (12 bytes)
    buf.extend_from_slice(b"LIST");
    push_u32_le(&mut buf, patch.movi_size);
    buf.extend_from_slice(b"movi");

    Ok((buf, movi_offset))
}

fn write_avih_chunk(buf: &mut Vec<u8>, patch: &HeaderPatch) {
    let cfg = patch.config;
    let frame_period = 1_000_000_u32 / cfg.framerate;
    let max_bytes_per_sec = patch.max_record_size.saturating_mul(cfg.framerate);
    let stream_count = if patch.audio_sample_size.is_some() {
        2_u32
    } else {
        1_u32
    };

    buf.extend_from_slice(b"avih");
    push_u32_le(buf, AVIH_PAYLOAD_SIZE);
    push_u32_le(buf, frame_period); // dwMicroSecPerFrame
    push_u32_le(buf, max_bytes_per_sec); // dwMaxBytesPerSec
    push_u32_le(buf, 0); // dwPaddingGranularity / dwReserved1
    push_u32_le(buf, AVI_MAIN_HEADER_FLAGS); // dwFlags (HAS_INDEX | IS_INTERLEAVED)
    push_u32_le(buf, patch.video_frame_count); // dwTotalFrames
    push_u32_le(buf, 0); // dwInitialFrames
    push_u32_le(buf, stream_count); // dwStreams
    push_u32_le(buf, patch.max_record_size); // dwSuggestedBufferSize
    push_u32_le(buf, cfg.width); // dwWidth
    push_u32_le(buf, cfg.height); // dwHeight
    push_u32_le(buf, 0); // dwReserved[0]
    push_u32_le(buf, 0); // dwReserved[1]
    push_u32_le(buf, 0); // dwReserved[2]
    push_u32_le(buf, 0); // dwReserved[3]
}

fn write_video_strl_chunk(buf: &mut Vec<u8>, patch: &HeaderPatch) -> Result<(), AviError> {
    let cfg = patch.config;
    let width_u16 = u16::try_from(cfg.width)
        .ok()
        .ok_or(AviError::InvalidDimensions)?;
    let height_u16 = u16::try_from(cfg.height)
        .ok()
        .ok_or(AviError::InvalidDimensions)?;

    buf.extend_from_slice(b"LIST");
    push_u32_le(buf, VIDEO_STRL_PAYLOAD_SIZE);
    buf.extend_from_slice(b"strl");

    // Video 'strh' (56 bytes)
    buf.extend_from_slice(b"strh");
    push_u32_le(buf, STRH_PAYLOAD_SIZE);
    buf.extend_from_slice(b"vids");
    match cfg.codec {
        AviVideoCodec::MotionJpeg => buf.extend_from_slice(b"MJPG"),
        AviVideoCodec::UncompressedBgr24 => push_u32_le(buf, 0), // BI_RGB
    }
    push_u32_le(buf, 0); // dwFlags
    push_u32_le(buf, 0); // wPriority / wLanguage
    push_u32_le(buf, 0); // dwInitialFrames
    push_u32_le(buf, 1); // dwScale
    push_u32_le(buf, cfg.framerate); // dwRate
    push_u32_le(buf, 0); // dwStart
    push_u32_le(buf, patch.video_frame_count); // dwLength
    push_u32_le(buf, patch.max_record_size); // dwSuggestedBufferSize
    push_u32_le(buf, u32::MAX); // dwQuality (-1)
    push_u32_le(buf, 0); // dwSampleSize
    push_u16_le(buf, 0); // rcFrame.left
    push_u16_le(buf, 0); // rcFrame.top
    push_u16_le(buf, width_u16); // rcFrame.right
    push_u16_le(buf, height_u16); // rcFrame.bottom

    // Video 'strf' (BITMAPINFOHEADER, 40 bytes)
    buf.extend_from_slice(b"strf");
    push_u32_le(buf, BITMAPINFOHEADER_SIZE);
    push_u32_le(buf, BITMAPINFOHEADER_SIZE); // biSize
    push_u32_le(buf, cfg.width); // biWidth
    push_u32_le(buf, cfg.height); // biHeight
    push_u16_le(buf, 1); // biPlanes
    push_u16_le(buf, 24); // biBitCount
    match cfg.codec {
        AviVideoCodec::MotionJpeg => {
            buf.extend_from_slice(b"MJPG"); // biCompression
            push_u32_le(buf, cfg.width.saturating_mul(cfg.height)); // biSizeImage (`cl_avi.c:245`)
        }
        AviVideoCodec::UncompressedBgr24 => {
            push_u32_le(buf, 0); // BI_RGB
            let image_size =
                avi_bgr24_frame_size(cfg.width, cfg.height).ok_or(AviError::InvalidDimensions)?;
            push_u32_le(buf, image_size); // biSizeImage
        }
    }
    push_u32_le(buf, 0); // biXPelsPerMeter
    push_u32_le(buf, 0); // biYPelsPerMeter
    push_u32_le(buf, 0); // biClrUsed
    push_u32_le(buf, 0); // biClrImportant
    Ok(())
}

fn write_audio_strl_chunk(buf: &mut Vec<u8>, patch: &HeaderPatch, sample_size_u16: u16) {
    let cfg = patch.config;
    let sample_size = u32::from(sample_size_u16);
    let bytes_per_sec = sample_size.saturating_mul(cfg.audio_rate);
    let audio_sample_frames =
        u32::try_from(patch.audio_bytes_written / u64::from(sample_size)).unwrap_or(u32::MAX);

    buf.extend_from_slice(b"LIST");
    push_u32_le(buf, AUDIO_STRL_PAYLOAD_SIZE);
    buf.extend_from_slice(b"strl");

    // Audio 'strh' (56 bytes)
    buf.extend_from_slice(b"strh");
    push_u32_le(buf, STRH_PAYLOAD_SIZE);
    buf.extend_from_slice(b"auds");
    push_u32_le(buf, 0); // fccHandler
    push_u32_le(buf, 0); // dwFlags
    push_u32_le(buf, 0); // wPriority / wLanguage
    push_u32_le(buf, 0); // dwInitialFrames
    push_u32_le(buf, sample_size); // dwScale
    push_u32_le(buf, bytes_per_sec); // dwRate
    push_u32_le(buf, 0); // dwStart
    push_u32_le(buf, audio_sample_frames); // dwLength
    push_u32_le(buf, 0); // dwSuggestedBufferSize
    push_u32_le(buf, u32::MAX); // dwQuality (-1)
    push_u32_le(buf, sample_size); // dwSampleSize
    push_u16_le(buf, 0); // rcFrame.left
    push_u16_le(buf, 0); // rcFrame.top
    push_u16_le(buf, 0); // rcFrame.right
    push_u16_le(buf, 0); // rcFrame.bottom

    // Audio 'strf' (WAVEFORMATEX, 18 bytes)
    buf.extend_from_slice(b"strf");
    push_u32_le(buf, WAVEFORMATEX_SIZE);
    push_u16_le(buf, WAV_FORMAT_PCM); // wFormatTag
    push_u16_le(buf, cfg.audio_channels); // nChannels
    push_u32_le(buf, cfg.audio_rate); // nSamplesPerSec
    push_u32_le(buf, bytes_per_sec); // nAvgBytesPerSec
    push_u16_le(buf, sample_size_u16); // nBlockAlign
    push_u16_le(buf, cfg.audio_bits_per_sample); // wBitsPerSample
    push_u16_le(buf, 0); // cbSize
}

fn push_u32_le(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_u16_le(buf: &mut Vec<u8>, value: u16) {
    buf.extend_from_slice(&value.to_le_bytes());
}

// =============================================================================
// Client Screen Update & Debug Graph (`code/client/cl_scrn.c`)
// =============================================================================

/// Single ring-buffer sample for the client debug/time graph (`SCR_DebugGraph`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DebugGraphSample {
    /// Raw sample value recorded for one frame or input delta.
    pub value: f32,
    /// Optional color tag associated with this sample (`0` = default).
    pub color: i32,
}

/// Viewport and cvar parameters for [`DebugGraph::draw`] (`cl_graphheight`, `cl_graphscale`,
/// `cl_graphshift` in `code/client/cl_scrn.c`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DebugGraphConfig {
    /// Physical framebuffer width in pixels (`cls.glconfig.vidWidth`).
    pub vid_width: i32,
    /// Physical framebuffer height in pixels (`cls.glconfig.vidHeight`).
    pub vid_height: i32,
    /// Strip height in pixels (`cl_graphheight`, default `32`).
    pub graph_height: i32,
    /// Sample multiplier (`cl_graphscale`, default `1`).
    pub graph_scale: i32,
    /// Sample vertical offset (`cl_graphshift`, default `0`).
    pub graph_shift: i32,
    /// Solid white shader handle (`cls.whiteShader`).
    pub white_shader: QHandle,
}

impl Default for DebugGraphConfig {
    fn default() -> Self {
        Self {
            vid_width: 640,
            vid_height: 480,
            graph_height: 32,
            graph_scale: 1,
            graph_shift: 0,
            white_shader: QHandle::INVALID,
        }
    }
}

/// 1024-sample ring buffer porting `SCR_DebugGraph` and `SCR_DrawDebugGraph` (`cl_scrn.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct DebugGraph {
    samples: Box<[DebugGraphSample; DEBUG_GRAPH_SAMPLES]>,
    current: usize,
    total_pushed: u64,
}

impl Default for DebugGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl DebugGraph {
    /// Creates an empty 1024-sample debug graph initialized to zero samples.
    #[must_use]
    pub fn new() -> Self {
        Self {
            samples: Box::new([DebugGraphSample::default(); DEBUG_GRAPH_SAMPLES]),
            current: 0,
            total_pushed: 0,
        }
    }

    /// Appends a sample to the ring buffer, advancing and wrapping the write cursor modulo 1024
    /// (`SCR_DebugGraph`).
    pub fn push(&mut self, value: f32, color: i32) {
        self.samples[self.current] = DebugGraphSample { value, color };
        self.current = (self.current + 1) % DEBUG_GRAPH_SAMPLES;
        self.total_pushed = self.total_pushed.saturating_add(1);
    }

    /// Appends a [`DebugGraphSample`] to the ring buffer.
    pub fn push_sample(&mut self, sample: DebugGraphSample) {
        self.push(sample.value, sample.color);
    }

    /// Resets all 1024 samples and the write cursor back to zero.
    pub fn clear(&mut self) {
        self.samples.fill(DebugGraphSample::default());
        self.current = 0;
        self.total_pushed = 0;
    }

    /// Returns the next write slot index (`0..1024`).
    #[must_use]
    pub const fn current_index(&self) -> usize {
        self.current
    }

    /// Returns the total number of samples pushed since creation or the last [`Self::clear`].
    #[must_use]
    pub const fn total_pushed(&self) -> u64 {
        self.total_pushed
    }

    /// Returns the sample stored at raw ring slot `index`, or `None` if `index >= 1024`.
    #[must_use]
    pub fn sample_at(&self, index: usize) -> Option<DebugGraphSample> {
        self.samples.get(index).copied()
    }

    /// Returns the sample from `age` slots ago (`age == 0` is the most recently pushed sample),
    /// matching `(1024 + current - 1 - (age % 1024)) % 1024` in `SCR_DrawDebugGraph`.
    #[must_use]
    pub fn recent(&self, age: usize) -> DebugGraphSample {
        let idx = (DEBUG_GRAPH_SAMPLES + self.current - 1 - (age % DEBUG_GRAPH_SAMPLES))
            % DEBUG_GRAPH_SAMPLES;
        self.samples[idx]
    }

    /// Renders the black graph backdrop and one 1-pixel-wide vertical bar per horizontal pixel
    /// from right to left via `renderer` (`SCR_DrawDebugGraph` in `code/client/cl_scrn.c`).
    ///
    /// Returns the total number of [`RefExport::draw_stretch_pic`] calls emitted (`0` when
    /// `vid_width <= 0` or `graph_height <= 0`, otherwise `1 + vid_width`).
    pub fn draw(&self, renderer: &mut impl RefExport, config: &DebugGraphConfig) -> usize {
        if config.vid_width <= 0 || config.graph_height <= 0 {
            return 0;
        }
        let Ok(w_usize) = usize::try_from(config.vid_width) else {
            return 0;
        };

        let w = i32_to_f32(config.vid_width);
        let y = i32_to_f32(config.vid_height);
        let gh_f = i32_to_f32(config.graph_height);
        let scale_f = i32_to_f32(config.graph_scale);
        let shift_f = i32_to_f32(config.graph_shift);

        renderer.set_color(Some(Q3_COLORS[0]));
        renderer.draw_stretch_pic(
            0.0,
            i32_to_f32(config.vid_height - config.graph_height),
            w,
            gh_f,
            0.0,
            0.0,
            0.0,
            0.0,
            config.white_shader,
        );
        renderer.set_color(None);

        for a in 0..w_usize {
            let sample = self.recent(a);
            let mut v = sample.value.mul_add(scale_f, shift_f);
            if !v.is_finite() {
                v = 0.0;
            }
            if v < 0.0 {
                let wraps = 1_i32.saturating_add(f32_to_i32_trunc(-v / gh_f));
                v += gh_f * i32_to_f32(wraps);
            }
            let h = f32_to_i32_trunc(v).rem_euclid(config.graph_height);
            let a_i32 = i32::try_from(a).unwrap_or(i32::MAX);
            let bar_x = i32_to_f32(config.vid_width - 1 - a_i32);
            let bar_h = i32_to_f32(h);

            renderer.draw_stretch_pic(
                bar_x,
                y - bar_h,
                1.0,
                bar_h,
                0.0,
                0.0,
                0.0,
                0.0,
                config.white_shader,
            );
        }

        1 + w_usize
    }
}

/// Whether the UI VM currently covers the entire screen (`UI_IS_FULLSCREEN`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum UiFullscreenFlag {
    /// UI does not cover the entire screen (`!uiFullscreen`).
    #[default]
    NotFullscreen,
    /// UI covers the entire screen (`uiFullscreen`).
    Fullscreen,
}

/// Whether the UI VM / in-game menu overlay is currently active (`KEYCATCH_UI && uivm`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum UiPresence {
    /// No UI menu overlay is active.
    #[default]
    Inactive,
    /// UI menu overlay is active.
    Active,
}

/// Whether a fullscreen cinematic is currently playing (`CL_handle >= 0`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CinematicPresence {
    /// No cinematic is active.
    #[default]
    Inactive,
    /// A cinematic is currently active.
    Active,
}

/// Rendering path chosen by [`decide_screen_field`] (`SCR_DrawScreenField` in `cl_scrn.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ScreenFieldAction {
    /// Render the active cinematic (`CA_CINEMATIC` -> `SCR_DrawCinematic`).
    DrawCinematic,
    /// Render or force up the main menu (`UI_IS_FULLSCREEN` or `CA_DISCONNECTED`).
    DrawMainMenu,
    /// Render the connection / loading progress screen (`CA_CONNECTING`..`CA_PRIMED`).
    DrawLoadingScreen,
    /// Render the live 3D world and HUD without an in-game menu overlay (`CA_ACTIVE`).
    DrawActiveWorld,
    /// Render the live 3D world with the in-game UI menu overlaid (`CA_ACTIVE` + `KEYCATCH_UI`).
    DrawActiveWithInGameMenu,
}

/// Selects the screen-field rendering path matching `SCR_DrawScreenField`
/// (`code/client/cl_scrn.c:487-535`).
///
/// - Whenever `ui_fullscreen == UiFullscreenFlag::Fullscreen`, returns
///   [`ScreenFieldAction::DrawMainMenu`] because the menu covers the whole screen.
/// - Whenever `conn_state == ConnState::Disconnected` and `ui_fullscreen` is
///   [`UiFullscreenFlag::NotFullscreen`], forces [`ScreenFieldAction::DrawMainMenu`]
///   (mirroring `UI_SET_ACTIVE_MENU(UIMENU_MAIN)`).
/// - In [`ConnState::Cinematic`], returns [`ScreenFieldAction::DrawCinematic`].
/// - In [`ConnState::Authorizing`], [`ConnState::Connecting`], [`ConnState::Challenging`],
///   [`ConnState::Connected`], [`ConnState::Loading`], or [`ConnState::Primed`], returns
///   [`ScreenFieldAction::DrawLoadingScreen`].
/// - In [`ConnState::Active`], returns [`ScreenFieldAction::DrawActiveWithInGameMenu`] when
///   `ui_active == UiPresence::Active` and [`ScreenFieldAction::DrawActiveWorld`] otherwise.
/// - In [`ConnState::Uninitialized`], returns [`ScreenFieldAction::DrawCinematic`] if
///   `cinematic_active == CinematicPresence::Active`, otherwise [`ScreenFieldAction::DrawMainMenu`].
#[must_use]
pub const fn decide_screen_field(
    conn_state: ConnState,
    ui_fullscreen: UiFullscreenFlag,
    ui_active: UiPresence,
    cinematic_active: CinematicPresence,
) -> ScreenFieldAction {
    if matches!(ui_fullscreen, UiFullscreenFlag::Fullscreen) {
        return ScreenFieldAction::DrawMainMenu;
    }

    match conn_state {
        ConnState::Cinematic => ScreenFieldAction::DrawCinematic,
        ConnState::Disconnected => ScreenFieldAction::DrawMainMenu,
        ConnState::Uninitialized => match cinematic_active {
            CinematicPresence::Active => ScreenFieldAction::DrawCinematic,
            CinematicPresence::Inactive => ScreenFieldAction::DrawMainMenu,
        },
        ConnState::Authorizing
        | ConnState::Connecting
        | ConnState::Challenging
        | ConnState::Connected
        | ConnState::Loading
        | ConnState::Primed => ScreenFieldAction::DrawLoadingScreen,
        ConnState::Active => match ui_active {
            UiPresence::Active => ScreenFieldAction::DrawActiveWithInGameMenu,
            UiPresence::Inactive => ScreenFieldAction::DrawActiveWorld,
        },
    }
}

/// Returns whether widescreen side-clearing should fill the screen black prior to drawing the
/// screen field (`cl_scrn.c:484-490`).
#[must_use]
pub fn should_clear_widescreen_sides(
    conn_state: ConnState,
    ui_fullscreen: UiFullscreenFlag,
    vid_width: i32,
    vid_height: i32,
) -> bool {
    let needs_clear_state = matches!(ui_fullscreen, UiFullscreenFlag::Fullscreen)
        || matches!(
            conn_state,
            ConnState::Uninitialized
                | ConnState::Disconnected
                | ConnState::Authorizing
                | ConnState::Connecting
                | ConnState::Challenging
                | ConnState::Connected
        );
    if !needs_clear_state || vid_width <= 0 || vid_height <= 0 {
        return false;
    }
    i64::from(vid_width) * 480 > i64::from(vid_height) * 640
}

/// Framebuffer dimensions and shared 2D shaders used by `cl_scrn.c` draw helpers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScreenContext {
    /// Physical framebuffer width in pixels (`cls.glconfig.vidWidth`).
    pub vid_width: i32,
    /// Physical framebuffer height in pixels (`cls.glconfig.vidHeight`).
    pub vid_height: i32,
    /// 16x16 ASCII glyph atlas shader (`cls.charSetShader`).
    pub charset_shader: QHandle,
    /// Solid white fill shader (`cls.whiteShader`).
    pub white_shader: QHandle,
    /// Native pixel width of small console characters (`g_smallchar_width`).
    pub small_char_width: i32,
    /// Native pixel height of small console characters (`g_smallchar_height`).
    pub small_char_height: i32,
}

impl Default for ScreenContext {
    fn default() -> Self {
        Self {
            vid_width: 640,
            vid_height: 480,
            charset_shader: QHandle::INVALID,
            white_shader: QHandle::INVALID,
            small_char_width: SMALLCHAR_WIDTH,
            small_char_height: SMALLCHAR_HEIGHT,
        }
    }
}

impl ScreenContext {
    /// Creates a [`ScreenContext`] with standard small-character dimensions (`8x16`).
    #[must_use]
    pub const fn new(
        vid_width: i32,
        vid_height: i32,
        charset_shader: QHandle,
        white_shader: QHandle,
    ) -> Self {
        Self {
            vid_width,
            vid_height,
            charset_shader,
            white_shader,
            small_char_width: SMALLCHAR_WIDTH,
            small_char_height: SMALLCHAR_HEIGHT,
        }
    }

    /// Scales a virtual 640x480 rectangle `(x, y, w, h)` to physical framebuffer coordinates
    /// using this context's viewport dimensions.
    #[must_use]
    pub fn adjust_from_640(&self, x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        adjust_from_640(
            i32_to_f32(self.vid_width),
            i32_to_f32(self.vid_height),
            x,
            y,
            w,
            h,
        )
    }
}

/// Controls whether embedded `^0`..`^7` escapes override the caller's color (`forceColor`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ColorForceMode {
    /// Allow `^<c>` sequences to switch foreground RGB color (`forceColor = qfalse`).
    #[default]
    AllowColorChange,
    /// Keep the caller-provided RGBA color even when `^<c>` escapes appear (`forceColor = qtrue`).
    ForceColor,
}

/// Controls whether `^<c>` escape bytes are stripped or drawn literally (`noColorEscape`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ColorEscapeMode {
    /// Skip `^<c>` escape bytes rather than drawing them (`noColorEscape = qfalse`).
    #[default]
    StripEscapes,
    /// Render `^<c>` escape characters literally on screen (`noColorEscape = qtrue`).
    DrawEscapes,
}

/// Escape and color-forcing flags for [`draw_small_string_ext`] and [`draw_string_ext`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ScreenStringOptions {
    /// Whether `^<c>` escapes may change the active color.
    pub force_color: ColorForceMode,
    /// Whether `^<c>` escape bytes are stripped or drawn literally.
    pub escape_mode: ColorEscapeMode,
}

impl ScreenStringOptions {
    /// Constructs a [`ScreenStringOptions`] pair.
    #[must_use]
    pub const fn new(force_color: ColorForceMode, escape_mode: ColorEscapeMode) -> Self {
        Self {
            force_color,
            escape_mode,
        }
    }
}

/// Styling parameters for [`draw_string_ext`] (`SCR_DrawStringExt` in `cl_scrn.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenTextStyle {
    /// Glyph width and height in virtual 640x480 pixels (`size`).
    pub size: f32,
    /// Foreground RGBA color (its alpha is also applied to drop shadow and color escapes).
    pub color: [f32; 4],
    /// Escape handling and color-forcing flags.
    pub options: ScreenStringOptions,
}

impl Default for ScreenTextStyle {
    fn default() -> Self {
        Self {
            size: i32_to_f32(BIGCHAR_WIDTH),
            color: [1.0, 1.0, 1.0, 1.0],
            options: ScreenStringOptions::default(),
        }
    }
}

/// Scales virtual 640x480 coordinates `(x, y, w, h)` to physical screen coordinates
/// (`SCR_AdjustFrom640` in `code/client/cl_scrn.c`).
#[must_use]
pub fn adjust_from_640(
    vid_width: f32,
    vid_height: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> (f32, f32, f32, f32) {
    let x_scale = vid_width / SCREEN_WIDTH;
    let y_scale = vid_height / SCREEN_HEIGHT;
    (x * x_scale, y * y_scale, w * x_scale, h * y_scale)
}

/// Draws a solid colored rectangle in virtual 640x480 coordinates (`SCR_FillRect`).
pub fn fill_rect(
    renderer: &mut impl RefExport,
    ctx: &ScreenContext,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    color: [f32; 4],
) {
    renderer.set_color(Some(color));
    let (ax, ay, aw, ah) = ctx.adjust_from_640(x, y, width, height);
    renderer.draw_stretch_pic(ax, ay, aw, ah, 0.0, 0.0, 0.0, 0.0, ctx.white_shader);
    renderer.set_color(None);
}

/// Draws a textured picture in virtual 640x480 coordinates (`SCR_DrawPic`).
pub fn draw_pic(
    renderer: &mut impl RefExport,
    ctx: &ScreenContext,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    shader: QHandle,
) {
    let (ax, ay, aw, ah) = ctx.adjust_from_640(x, y, width, height);
    renderer.draw_stretch_pic(ax, ay, aw, ah, 0.0, 0.0, 1.0, 1.0, shader);
}

/// Draws a single character glyph at native screen resolution (`SCR_DrawSmallChar`).
///
/// Spaces (`b' '`) and glyphs scrolled completely above the screen (`y < -small_char_height`)
/// emit no draw call and return `0`; otherwise emits one quad and returns `1`.
pub fn draw_small_char(
    renderer: &mut impl RefExport,
    ctx: &ScreenContext,
    x: i32,
    y: i32,
    ch: u8,
) -> usize {
    if ch == b' ' || y < -ctx.small_char_height {
        return 0;
    }

    let row = ch >> 4;
    let col = ch & 0x0f;
    let frow = f32::from(row) * GLYPH_CELL_UV;
    let fcol = f32::from(col) * GLYPH_CELL_UV;

    renderer.draw_stretch_pic(
        i32_to_f32(x),
        i32_to_f32(y),
        i32_to_f32(ctx.small_char_width),
        i32_to_f32(ctx.small_char_height),
        fcol,
        frow,
        fcol + GLYPH_CELL_UV,
        frow + GLYPH_CELL_UV,
        ctx.charset_shader,
    );
    1
}

/// Draws a shadowed, optionally color-escaped string in virtual 640x480 coordinates
/// (`SCR_DrawStringExt` in `code/client/cl_scrn.c`).
///
/// Returns the total number of glyph quads emitted across both the drop-shadow pass and the
/// foreground pass.
pub fn draw_string_ext(
    renderer: &mut impl RefExport,
    ctx: &ScreenContext,
    x: i32,
    y: i32,
    text: &str,
    style: &ScreenTextStyle,
) -> usize {
    let bytes = text.as_bytes();
    let y_f = i32_to_f32(y);
    let mut emitted = 0_usize;

    // Pass 1: drop shadow offset by (+2, +2) virtual pixels.
    let shadow_color = [0.0, 0.0, 0.0, style.color[3]];
    renderer.set_color(Some(shadow_color));
    let mut i = 0_usize;
    let mut xx = i32_to_f32(x);
    while i < bytes.len() {
        if style.options.escape_mode == ColorEscapeMode::StripEscapes
            && q_is_color_string(Some(&bytes[i..]))
        {
            i += 2;
            continue;
        }
        emitted += draw_char_virtual(renderer, ctx, xx + 2.0, y_f + 2.0, style.size, bytes[i]);
        xx += style.size;
        i += 1;
    }

    // Pass 2: foreground colored glyphs.
    renderer.set_color(Some(style.color));
    let mut i = 0_usize;
    let mut xx = i32_to_f32(x);
    while i < bytes.len() {
        if q_is_color_string(Some(&bytes[i..])) {
            if style.options.force_color == ColorForceMode::AllowColorChange {
                let mut color = Q3_COLORS[color_index(bytes[i + 1])];
                color[3] = style.color[3];
                renderer.set_color(Some(color));
            }
            if style.options.escape_mode == ColorEscapeMode::StripEscapes {
                i += 2;
                continue;
            }
        }
        emitted += draw_char_virtual(renderer, ctx, xx, y_f, style.size, bytes[i]);
        xx += style.size;
        i += 1;
    }
    renderer.set_color(None);

    emitted
}

/// Draws a white shadowed big string (`BIGCHAR_WIDTH` virtual size) with alpha modulation and
/// embedded color-escape support (`SCR_DrawBigString` in `code/client/cl_scrn.c`).
///
/// Returns the total number of glyph quads emitted (shadow + foreground).
pub fn draw_big_string(
    renderer: &mut impl RefExport,
    ctx: &ScreenContext,
    x: i32,
    y: i32,
    text: &str,
    alpha: f32,
    escape_mode: ColorEscapeMode,
) -> usize {
    let style = ScreenTextStyle {
        size: i32_to_f32(BIGCHAR_WIDTH),
        color: [1.0, 1.0, 1.0, alpha],
        options: ScreenStringOptions {
            force_color: ColorForceMode::AllowColorChange,
            escape_mode,
        },
    };
    draw_string_ext(renderer, ctx, x, y, text, &style)
}

/// Draws a shadowed big string forced to `color` (`SCR_DrawBigStringColor` in `cl_scrn.c`).
///
/// Returns the total number of glyph quads emitted (shadow + foreground).
pub fn draw_big_string_color(
    renderer: &mut impl RefExport,
    ctx: &ScreenContext,
    x: i32,
    y: i32,
    text: &str,
    color: [f32; 4],
    escape_mode: ColorEscapeMode,
) -> usize {
    let style = ScreenTextStyle {
        size: i32_to_f32(BIGCHAR_WIDTH),
        color,
        options: ScreenStringOptions {
            force_color: ColorForceMode::ForceColor,
            escape_mode,
        },
    };
    draw_string_ext(renderer, ctx, x, y, text, &style)
}

/// Draws a multi-colored small string at native screen coordinates (`SCR_DrawSmallStringExt`
/// in `code/client/cl_scrn.c`).
///
/// Returns the total number of glyph quads emitted.
pub fn draw_small_string_ext(
    renderer: &mut impl RefExport,
    ctx: &ScreenContext,
    x: i32,
    y: i32,
    text: &str,
    set_color: [f32; 4],
    options: ScreenStringOptions,
) -> usize {
    let bytes = text.as_bytes();
    let mut emitted = 0_usize;

    renderer.set_color(Some(set_color));
    let mut i = 0_usize;
    let mut xx = x;
    while i < bytes.len() {
        if q_is_color_string(Some(&bytes[i..])) {
            if options.force_color == ColorForceMode::AllowColorChange {
                let mut color = Q3_COLORS[color_index(bytes[i + 1])];
                color[3] = set_color[3];
                renderer.set_color(Some(color));
            }
            if options.escape_mode == ColorEscapeMode::StripEscapes {
                i += 2;
                continue;
            }
        }
        emitted += draw_small_char(renderer, ctx, xx, y, bytes[i]);
        xx = xx.saturating_add(ctx.small_char_width);
        i += 1;
    }
    renderer.set_color(None);

    emitted
}

/// Counts visible characters in `text`, skipping valid Quake III `^<alnum>` color escapes
/// (`SCR_Strlen` in `code/client/cl_scrn.c`).
#[must_use]
pub fn scr_strlen(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0_usize;
    let mut count = 0_usize;
    while i < bytes.len() {
        if q_is_color_string(Some(&bytes[i..])) {
            i += 2;
        } else {
            count += 1;
            i += 1;
        }
    }
    count
}

/// Returns the virtual 640x480 pixel width of `text` when rendered as big characters
/// (`SCR_GetBigStringWidth` in `code/client/cl_scrn.c`).
#[must_use]
pub fn get_big_string_width(text: &str) -> usize {
    let big_w = usize::try_from(BIGCHAR_WIDTH).unwrap_or(16);
    scr_strlen(text).saturating_mul(big_w)
}

fn draw_char_virtual(
    renderer: &mut impl RefExport,
    ctx: &ScreenContext,
    x: f32,
    y: f32,
    size: f32,
    ch: u8,
) -> usize {
    if ch == b' ' || y < -size {
        return 0;
    }

    let (ax, ay, aw, ah) = ctx.adjust_from_640(x, y, size, size);
    let row = ch >> 4;
    let col = ch & 0x0f;
    let frow = f32::from(row) * GLYPH_CELL_UV;
    let fcol = f32::from(col) * GLYPH_CELL_UV;

    renderer.draw_stretch_pic(
        ax,
        ay,
        aw,
        ah,
        fcol,
        frow,
        fcol + GLYPH_CELL_UV,
        frow + GLYPH_CELL_UV,
        ctx.charset_shader,
    );
    1
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "screen coordinates and debug graph cvars convert i32 to f32 matching cl_scrn.c"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "SCR_DrawDebugGraph truncates scaled float sample values to int bar heights"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(i32_to_f32(i32::MIN), i32_to_f32(i32::MAX)) as i32
}
