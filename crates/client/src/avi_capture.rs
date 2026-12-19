//! Authentic Quake III Arena / ioquake3 AVI video and audio capture (`cl_avi.c`).
//!
//! Writes standard RIFF/AVI 1.0 containers (`videos/<name>.avi` or auto-named
//! `videos/video0000.avi`..`video9999.avi`) with:
//! - Video stream (`00dc`): either Motion JPEG (`MJPG`) or uncompressed 24-bit
//!   bottom-up BGR DIB (`BI_RGB`) with 4-byte scanline alignment.
//! - Optional PCM audio stream (`01wb`): 16-bit little-endian `WAVE_FORMAT_PCM`.
//! - Complete `idx1` (`AVIOLDINDEX`) chunk with 2-byte aligned chunk offsets
//!   and patched header fields (`RIFF` size, `avih.dwTotalFrames`, video/audio
//!   `strh.dwLength`, `dwSuggestedBufferSize`, and `LIST movi` size).

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;

/// Authentic default `cl_aviFrameRate` value (`25` fps in `cl_main.c`).
pub(crate) const DEFAULT_AVI_FRAME_RATE: u32 = 25;

/// Authentic default `r_aviMotionJpegQuality` value (`90` in `tr_init.c`).
pub(crate) const DEFAULT_MJPEG_QUALITY: u8 = 90;

/// Maximum numeric suffix probed for auto-named recordings (`video0000.avi`..`video9999.avi`).
pub(crate) const MAX_AUTO_VIDEO_INDEX: u32 = 9999;

/// `AVIF_HASINDEX` flag bit in `AVIMAINHEADER.dwFlags`.
const AVIF_HASINDEX: u32 = 0x0000_0010;
/// `AVIF_ISINTERLEAVED` flag bit in `AVIMAINHEADER.dwFlags`.
const AVIF_ISINTERLEAVED: u32 = 0x0000_0100;
/// `AVIIF_KEYFRAME` flag bit in `AVIOLDINDEX` entries for video frames.
const AVIIF_KEYFRAME: u32 = 0x0000_0010;
/// `WAVE_FORMAT_PCM` tag in `WAVEFORMATEX.wFormatTag`.
const WAVE_FORMAT_PCM: u16 = 1;
/// Uncompressed raw AVI DIB scanlines are padded to 4-byte boundaries (`AVI_LINE_PADDING`).
const AVI_LINE_PADDING: usize = 4;
/// Maximum AVI 1.0 RIFF file size (`INT_MAX` = 2 GiB - 1, matching `CL_CheckFileSize`).
const MAX_AVI_FILE_SIZE: u64 = 0x7FFF_FFFF;

/// Configuration for an [`AviRecorder`] capture session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AviCaptureConfig {
    /// Target video frame rate in frames per second (`cl_aviFrameRate`, >= 1).
    pub(crate) fps: u32,
    /// Video frame width in pixels.
    pub(crate) width: u32,
    /// Video frame height in pixels.
    pub(crate) height: u32,
    /// Audio PCM sample rate in Hz (`0` disables the audio stream).
    pub(crate) audio_sample_rate: u32,
    /// Audio channel count (typically `2` for stereo; `0` disables the audio stream).
    pub(crate) audio_channels: u16,
    /// Audio sample bit depth (must be `16` when audio is enabled; `0` disables audio).
    pub(crate) audio_bits: u16,
    /// Encode video frames as Motion JPEG (`MJPG`) when `true`, or raw 24-bit BGR (`BI_RGB`).
    pub(crate) motion_jpeg: bool,
}

impl AviCaptureConfig {
    /// Whether an interleaved PCM audio stream (`01wb`) is enabled.
    pub(crate) const fn has_audio(&self) -> bool {
        self.audio_sample_rate > 0 && self.audio_channels > 0 && self.audio_bits > 0
    }

    /// Bytes per audio sample frame (`nBlockAlign` = `channels * (bits / 8)`).
    pub(crate) const fn audio_block_align(&self) -> u16 {
        self.audio_channels.saturating_mul(self.audio_bits / 8)
    }

    fn validate(&self) -> Result<(), AviError> {
        if self.fps == 0 {
            return Err(AviError::InvalidConfig("fps must be >= 1"));
        }
        if self.width == 0 || self.height == 0 {
            return Err(AviError::InvalidConfig("width and height must be > 0"));
        }
        let width_usize = usize::try_from(self.width)
            .ok()
            .ok_or(AviError::InvalidConfig(
                "width exceeds platform pointer size",
            ))?;
        let height_usize = usize::try_from(self.height)
            .ok()
            .ok_or(AviError::InvalidConfig(
                "height exceeds platform pointer size",
            ))?;
        width_usize
            .checked_mul(height_usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(AviError::InvalidConfig(
                "video dimensions overflow RGBA buffer size",
            ))?;
        let stride = bgr24_stride(width_usize)
            .ok_or(AviError::InvalidConfig("video width overflows DIB stride"))?;
        let image_bytes = stride
            .checked_mul(height_usize)
            .ok_or(AviError::InvalidConfig(
                "video dimensions overflow DIB image size",
            ))?;
        u32::try_from(image_bytes)
            .ok()
            .ok_or(AviError::InvalidConfig("video DIB image size exceeds u32"))?;

        if self.has_audio() {
            if self.audio_bits != 16 {
                return Err(AviError::InvalidConfig(
                    "only 16-bit PCM audio is supported",
                ));
            }
            if self.audio_channels == 0 || self.audio_channels > 2 {
                return Err(AviError::InvalidConfig("audio channels must be 1 or 2"));
            }
            let block_align = u32::from(self.audio_block_align());
            if block_align == 0 || self.audio_sample_rate.checked_mul(block_align).is_none() {
                return Err(AviError::InvalidConfig("audio byte rate overflows u32"));
            }
        }
        Ok(())
    }
}

/// Summary returned when [`AviRecorder::finish`] finalizes and closes the AVI file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AviSummary {
    /// Final filesystem path of the written `.avi` file.
    pub(crate) path: PathBuf,
    /// Total number of `00dc` video frames written.
    pub(crate) video_frames: u32,
    /// Total number of `01wb` audio chunks written.
    pub(crate) audio_chunks: u32,
    /// Total number of PCM audio sample frames written (`dwLength` of audio `strh`).
    pub(crate) audio_sample_frames: u32,
    /// Final file size in bytes (including headers, `movi`, and `idx1`).
    pub(crate) file_size: u64,
}

/// Errors returned while opening, writing, or finalizing an AVI capture.
#[derive(Debug)]
pub(crate) enum AviError {
    /// Invalid [`AviCaptureConfig`] parameter.
    InvalidConfig(&'static str),
    /// Invalid or unsafe requested video name (for example path traversal).
    InvalidName(String),
    /// Every auto-generated filename `videos/video0000.avi`..`video9999.avi` already exists.
    NoFreeFilename,
    /// Input RGBA framebuffer slice did not match `width * height * 4`.
    FrameSizeMismatch { expected: usize, actual: usize },
    /// Input PCM sample slice length was not a multiple of `audio_channels`.
    MisalignedAudioSamples { channels: u16, samples: usize },
    /// Recording would exceed the AVI 1.0 2 GiB (`INT_MAX`) RIFF limit.
    FileSizeLimitReached,
    /// Motion JPEG encoding failed.
    JpegEncode(String),
    /// Filesystem I/O failure.
    Io(io::Error),
}

impl fmt::Display for AviError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid AVI configuration: {msg}"),
            Self::InvalidName(name) => write!(f, "invalid AVI filename {name:?}"),
            Self::NoFreeFilename => {
                write!(f, "no free filename in videos/video0000.avi..video9999.avi")
            }
            Self::FrameSizeMismatch { expected, actual } => {
                write!(
                    f,
                    "RGBA frame size mismatch: expected {expected} bytes, got {actual}"
                )
            }
            Self::MisalignedAudioSamples { channels, samples } => {
                write!(
                    f,
                    "PCM sample count {samples} is not a multiple of {channels} channel(s)"
                )
            }
            Self::FileSizeLimitReached => {
                write!(f, "AVI 1.0 2 GiB file size limit reached")
            }
            Self::JpegEncode(err) => write!(f, "MJPEG encode error: {err}"),
            Self::Io(err) => write!(f, "AVI I/O error: {err}"),
        }
    }
}

impl std::error::Error for AviError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for AviError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Resolve and validate the target `.avi` output path under `<base_dir>/videos/`.
///
/// When `requested_name` is `None` (or whitespace-only), scans
/// `videos/video0000.avi`..`videos/video9999.avi` for the first unused slot.
/// Rejects path traversal (`..`, `/`, `\`, `:`, NUL, or `.`).
pub(crate) fn resolve_avi_output_path(
    base_dir: &Path,
    requested_name: Option<&str>,
) -> Result<PathBuf, AviError> {
    let videos_dir = base_dir.join("videos");
    if let Some(raw) = requested_name {
        let trimmed = raw.trim().trim_matches('"').trim();
        if !trimmed.is_empty() {
            let stem = validate_video_stem(trimmed)?;
            return Ok(videos_dir.join(format!("{stem}.avi")));
        }
    }

    for index in 0..=MAX_AUTO_VIDEO_INDEX {
        let candidate = videos_dir.join(format!("video{index:04}.avi"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(AviError::NoFreeFilename)
}

fn validate_video_stem(raw: &str) -> Result<&str, AviError> {
    if raw.contains("..")
        || raw.contains('/')
        || raw.contains('\\')
        || raw.contains('\0')
        || raw.contains(':')
    {
        return Err(AviError::InvalidName(raw.to_owned()));
    }
    let stem = strip_avi_extension(raw);
    if stem.is_empty() || stem == "." || stem == ".." {
        return Err(AviError::InvalidName(raw.to_owned()));
    }
    Ok(stem)
}

fn strip_avi_extension(name: &str) -> &str {
    if name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(".avi") {
        &name[..name.len() - 4]
    } else {
        name
    }
}

/// 4-byte aligned DIB scanline stride for 24-bit BGR (`PAD(width * 3, 4)`).
const fn bgr24_stride(width: usize) -> Option<usize> {
    let Some(row_bytes) = width.checked_mul(3) else {
        return None;
    };
    let Some(rounded) = row_bytes.checked_add(AVI_LINE_PADDING - 1) else {
        return None;
    };
    Some(rounded & !(AVI_LINE_PADDING - 1))
}

#[derive(Clone, Copy, Debug)]
enum MoviPayloadSource {
    Video,
    Audio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Idx1Entry {
    chunk_id: [u8; 4],
    flags: u32,
    offset: u32,
    size: u32,
}

#[derive(Default)]
struct RiffBuffer {
    bytes: Vec<u8>,
    chunk_stack: Vec<usize>,
}

impl RiffBuffer {
    fn write_fourcc(&mut self, tag: [u8; 4]) {
        self.bytes.extend_from_slice(&tag);
    }

    fn write_u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn start_chunk(&mut self, tag: [u8; 4]) {
        self.chunk_stack.push(self.bytes.len());
        self.write_fourcc(tag);
        self.write_u32(0);
    }

    fn end_chunk(&mut self) {
        let Some(start) = self.chunk_stack.pop() else {
            return;
        };
        let end = self.bytes.len();
        let payload_len = u32::try_from(end.saturating_sub(start + 8)).unwrap_or(u32::MAX);
        self.bytes[start + 4..start + 8].copy_from_slice(&payload_len.to_le_bytes());
        if !self.bytes.len().is_multiple_of(2) {
            self.bytes.push(0);
        }
    }

    fn patch_u32(&mut self, offset: usize, value: u32) {
        if offset + 4 <= self.bytes.len() {
            self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct HeaderPatchValues {
    riff_size: u32,
    movi_size: u32,
    num_video_frames: u32,
    max_record_size: u32,
    audio_sample_frames: u32,
}

struct BuiltAviHeader {
    bytes: Vec<u8>,
    movi_offset: usize,
}

fn build_avi_header(config: AviCaptureConfig, patch: HeaderPatchValues) -> BuiltAviHeader {
    let mut buf = RiffBuffer::default();
    let frame_period = 1_000_000_u32 / config.fps;
    let stream_count = if config.has_audio() { 2_u32 } else { 1_u32 };

    buf.start_chunk(*b"RIFF");
    buf.write_fourcc(*b"AVI ");

    buf.start_chunk(*b"LIST");
    buf.write_fourcc(*b"hdrl");

    write_avih_chunk(&mut buf, config, frame_period, stream_count, patch);
    write_video_strl(&mut buf, config, patch);
    if config.has_audio() {
        write_audio_strl(&mut buf, config, patch.audio_sample_frames);
    }
    buf.end_chunk(); // LIST hdrl

    let movi_offset = buf.bytes.len();
    buf.start_chunk(*b"LIST");
    buf.write_fourcc(*b"movi");

    // Patch top-level RIFF size and LIST movi size directly (both remain open during streaming).
    buf.patch_u32(4, patch.riff_size);
    buf.patch_u32(movi_offset + 4, patch.movi_size);

    BuiltAviHeader {
        bytes: buf.bytes,
        movi_offset,
    }
}

fn write_avih_chunk(
    buf: &mut RiffBuffer,
    config: AviCaptureConfig,
    frame_period: u32,
    stream_count: u32,
    patch: HeaderPatchValues,
) {
    buf.write_fourcc(*b"avih");
    buf.write_u32(56);
    buf.write_u32(frame_period);
    buf.write_u32(patch.max_record_size.saturating_mul(config.fps));
    buf.write_u32(0); // dwPaddingGranularity / dwReserved1
    buf.write_u32(AVIF_HASINDEX | AVIF_ISINTERLEAVED);
    buf.write_u32(patch.num_video_frames);
    buf.write_u32(0); // dwInitialFrames
    buf.write_u32(stream_count);
    buf.write_u32(patch.max_record_size);
    buf.write_u32(config.width);
    buf.write_u32(config.height);
    for _ in 0..4 {
        buf.write_u32(0); // dwReserved[4]
    }
}

fn write_video_strl(buf: &mut RiffBuffer, config: AviCaptureConfig, patch: HeaderPatchValues) {
    buf.start_chunk(*b"LIST");
    buf.write_fourcc(*b"strl");

    buf.write_fourcc(*b"strh");
    buf.write_u32(56);
    buf.write_fourcc(*b"vids");
    if config.motion_jpeg {
        buf.write_fourcc(*b"MJPG");
    } else {
        buf.write_u32(0); // BI_RGB
    }
    buf.write_u32(0); // dwFlags
    buf.write_u32(0); // wPriority + wLanguage
    buf.write_u32(0); // dwInitialFrames
    buf.write_u32(1); // dwScale
    buf.write_u32(config.fps); // dwRate
    buf.write_u32(0); // dwStart
    buf.write_u32(patch.num_video_frames); // dwLength
    buf.write_u32(patch.max_record_size); // dwSuggestedBufferSize
    buf.write_u32(u32::MAX); // dwQuality (-1)
    buf.write_u32(0); // dwSampleSize
    buf.write_u16(0); // rcFrame.left
    buf.write_u16(0); // rcFrame.top
    buf.write_u16(u16::try_from(config.width).unwrap_or(u16::MAX)); // rcFrame.right
    buf.write_u16(u16::try_from(config.height).unwrap_or(u16::MAX)); // rcFrame.bottom

    buf.write_fourcc(*b"strf");
    buf.write_u32(40);
    buf.write_u32(40); // biSize
    buf.write_u32(config.width); // biWidth
    buf.write_u32(config.height); // biHeight (positive = bottom-up DIB)
    buf.write_u16(1); // biPlanes
    buf.write_u16(24); // biBitCount
    if config.motion_jpeg {
        buf.write_fourcc(*b"MJPG");
        buf.write_u32(config.width.saturating_mul(config.height));
    } else {
        buf.write_u32(0); // BI_RGB
        let stride = usize::try_from(config.width)
            .ok()
            .and_then(bgr24_stride)
            .and_then(|s| u32::try_from(s).ok())
            .unwrap_or_else(|| config.width.saturating_mul(3));
        buf.write_u32(stride.saturating_mul(config.height));
    }
    buf.write_u32(0); // biXPelsPerMeter
    buf.write_u32(0); // biYPelsPerMeter
    buf.write_u32(0); // biClrUsed
    buf.write_u32(0); // biClrImportant

    buf.end_chunk(); // LIST strl (video)
}

fn write_audio_strl(buf: &mut RiffBuffer, config: AviCaptureConfig, audio_sample_frames: u32) {
    let block_align = config.audio_block_align();
    let block_align_u32 = u32::from(block_align);
    let avg_bytes_per_sec = config.audio_sample_rate.saturating_mul(block_align_u32);

    buf.start_chunk(*b"LIST");
    buf.write_fourcc(*b"strl");

    buf.write_fourcc(*b"strh");
    buf.write_u32(56);
    buf.write_fourcc(*b"auds");
    buf.write_u32(0); // fccHandler
    buf.write_u32(0); // dwFlags
    buf.write_u32(0); // wPriority + wLanguage
    buf.write_u32(0); // dwInitialFrames
    buf.write_u32(block_align_u32); // dwScale
    buf.write_u32(avg_bytes_per_sec); // dwRate
    buf.write_u32(0); // dwStart
    buf.write_u32(audio_sample_frames); // dwLength (in audio sample frames)
    buf.write_u32(0); // dwSuggestedBufferSize
    buf.write_u32(u32::MAX); // dwQuality (-1)
    buf.write_u32(block_align_u32); // dwSampleSize
    for _ in 0..4 {
        buf.write_u16(0); // rcFrame
    }

    buf.write_fourcc(*b"strf");
    buf.write_u32(18);
    buf.write_u16(WAVE_FORMAT_PCM); // wFormatTag
    buf.write_u16(config.audio_channels); // nChannels
    buf.write_u32(config.audio_sample_rate); // nSamplesPerSec
    buf.write_u32(avg_bytes_per_sec); // nAvgBytesPerSec
    buf.write_u16(block_align); // nBlockAlign
    buf.write_u16(config.audio_bits); // wBitsPerSample
    buf.write_u16(0); // cbSize

    buf.end_chunk(); // LIST strl (audio)
}

/// Streaming RIFF/AVI video + PCM audio recorder (`CL_OpenAVIForWriting`..`CL_CloseAVI`).
///
/// Automatically writes `idx1` and patches the RIFF/AVI headers on [`Drop`] if
/// [`AviRecorder::finish`] has not already been called.
#[derive(Debug)]
pub(crate) struct AviRecorder {
    path: PathBuf,
    config: AviCaptureConfig,
    jpeg_quality: u8,
    writer: BufWriter<File>,
    header_len: u64,
    movi_offset: u64,
    movi_size: u64,
    file_size: u64,
    num_video_frames: u32,
    num_audio_chunks: u32,
    total_audio_bytes: u64,
    max_record_size: u32,
    indices: Vec<Idx1Entry>,
    encode_buf: Vec<u8>,
    rgb_scratch: Vec<u8>,
    pcm_scratch: Vec<u8>,
    frame_accum_secs: f64,
    finished: bool,
}

impl AviRecorder {
    /// Open a new AVI file under `<base_dir>/videos/` using default MJPEG quality (`90`).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "convenience constructor kept alongside open_with_quality for unit tests and callers"
        )
    )]
    pub(crate) fn open(
        base_dir: &Path,
        requested_name: Option<&str>,
        config: AviCaptureConfig,
    ) -> Result<Self, AviError> {
        Self::open_with_quality(base_dir, requested_name, config, DEFAULT_MJPEG_QUALITY)
    }

    /// Open a new AVI file under `<base_dir>/videos/` with an explicit MJPEG quality (`1..=100`).
    pub(crate) fn open_with_quality(
        base_dir: &Path,
        requested_name: Option<&str>,
        config: AviCaptureConfig,
        jpeg_quality: u8,
    ) -> Result<Self, AviError> {
        config.validate()?;
        let path = resolve_avi_output_path(base_dir, requested_name)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)?;
        let mut writer = BufWriter::new(file);

        let initial_header = build_avi_header(
            config,
            HeaderPatchValues {
                riff_size: 0,
                movi_size: 4,
                num_video_frames: 0,
                max_record_size: 0,
                audio_sample_frames: 0,
            },
        );
        writer.write_all(&initial_header.bytes)?;

        let header_len = u64::try_from(initial_header.bytes.len()).unwrap_or(0);
        let movi_offset = u64::try_from(initial_header.movi_offset).unwrap_or(0);

        Ok(Self {
            path,
            config,
            jpeg_quality: jpeg_quality.clamp(1, 100),
            writer,
            header_len,
            movi_offset,
            movi_size: 4, // "movi" FourCC
            file_size: header_len,
            num_video_frames: 0,
            num_audio_chunks: 0,
            total_audio_bytes: 0,
            max_record_size: 0,
            indices: Vec::new(),
            encode_buf: Vec::new(),
            rgb_scratch: Vec::new(),
            pcm_scratch: Vec::new(),
            frame_accum_secs: 0.0,
            finished: false,
        })
    }

    /// Destination path of this AVI recording.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Active capture configuration.
    pub(crate) const fn config(&self) -> AviCaptureConfig {
        self.config
    }

    /// Advance the target `cl_aviFrameRate` cadence accumulator by `dt_secs` and return
    /// whether a video frame should be captured on this rendered frame.
    ///
    /// Captures the very first frame immediately (`video_frames == 0`), then paces
    /// subsequent captures to `1.0 / fps` seconds.
    pub(crate) fn should_capture_frame(&mut self, dt_secs: f64) -> bool {
        if self.num_video_frames == 0 {
            self.frame_accum_secs = 0.0;
            return true;
        }
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return false;
        }
        let period = 1.0_f64 / f64::from(self.config.fps);
        self.frame_accum_secs += dt_secs;
        if self.frame_accum_secs >= period {
            self.frame_accum_secs = (self.frame_accum_secs - period).min(period);
            true
        } else {
            false
        }
    }

    /// Encode and append one OpenGL bottom-up RGBA8888 framebuffer readback as a `00dc` chunk.
    ///
    /// - In `BI_RGB` mode (`motion_jpeg == false`), converts bottom-up RGBA8888 into a
    ///   bottom-up 24-bit BGR DIB with 4-byte scanline padding.
    /// - In `MJPG` mode (`motion_jpeg == true`), flips vertically to top-down RGB888 and
    ///   encodes a standard Baseline JPEG frame.
    pub(crate) fn write_video_frame_rgba(&mut self, rgba: &[u8]) -> Result<(), AviError> {
        let width = usize::try_from(self.config.width).unwrap_or(0);
        let height = usize::try_from(self.config.height).unwrap_or(0);
        let expected = width.saturating_mul(height).saturating_mul(4);
        if rgba.len() != expected {
            return Err(AviError::FrameSizeMismatch {
                expected,
                actual: rgba.len(),
            });
        }

        if self.config.motion_jpeg {
            encode_rgba_bottom_up_to_mjpeg(
                rgba,
                self.config.width,
                self.config.height,
                self.jpeg_quality,
                &mut self.rgb_scratch,
                &mut self.encode_buf,
            )?;
        } else {
            convert_rgba_bottom_up_to_bgr24_dib(rgba, width, height, &mut self.encode_buf)?;
        }

        let payload_len = self.encode_buf.len();
        self.ensure_capacity_for_chunk(payload_len)?;
        let payload_u32 = u32::try_from(payload_len)
            .ok()
            .ok_or(AviError::FileSizeLimitReached)?;
        let chunk_offset = self.current_movi_chunk_offset()?;

        self.write_movi_chunk(*b"00dc", payload_u32, MoviPayloadSource::Video)?;
        self.num_video_frames = self.num_video_frames.saturating_add(1);
        self.max_record_size = self.max_record_size.max(payload_u32);
        self.indices.push(Idx1Entry {
            chunk_id: *b"00dc",
            flags: AVIIF_KEYFRAME,
            offset: chunk_offset,
            size: payload_u32,
        });
        Ok(())
    }

    /// Append interleaved 16-bit signed PCM audio samples as a `01wb` chunk.
    ///
    /// No-ops cleanly if audio was disabled in [`AviCaptureConfig`] or `samples_i16` is empty.
    pub(crate) fn write_audio_pcm(&mut self, samples_i16: &[i16]) -> Result<(), AviError> {
        if !self.config.has_audio() || samples_i16.is_empty() {
            return Ok(());
        }
        let channels = usize::from(self.config.audio_channels);
        if channels == 0 || !samples_i16.len().is_multiple_of(channels) {
            return Err(AviError::MisalignedAudioSamples {
                channels: self.config.audio_channels,
                samples: samples_i16.len(),
            });
        }

        let byte_len = samples_i16
            .len()
            .checked_mul(2)
            .ok_or(AviError::FileSizeLimitReached)?;
        self.ensure_capacity_for_chunk(byte_len)?;
        let payload_u32 = u32::try_from(byte_len)
            .ok()
            .ok_or(AviError::FileSizeLimitReached)?;
        let chunk_offset = self.current_movi_chunk_offset()?;

        self.pcm_scratch.clear();
        self.pcm_scratch.reserve(byte_len);
        for &sample in samples_i16 {
            self.pcm_scratch.extend_from_slice(&sample.to_le_bytes());
        }

        self.write_movi_chunk(*b"01wb", payload_u32, MoviPayloadSource::Audio)?;
        self.num_audio_chunks = self.num_audio_chunks.saturating_add(1);
        self.total_audio_bytes = self
            .total_audio_bytes
            .saturating_add(u64::from(payload_u32));
        self.indices.push(Idx1Entry {
            chunk_id: *b"01wb",
            flags: 0,
            offset: chunk_offset,
            size: payload_u32,
        });
        Ok(())
    }

    /// Write the `idx1` index chunk, seek back to patch RIFF/AVI headers, and flush cleanly.
    pub(crate) fn finish(mut self) -> Result<AviSummary, AviError> {
        self.finish_internal()
    }

    fn current_movi_chunk_offset(&self) -> Result<u32, AviError> {
        let rel = self.file_size.saturating_sub(self.movi_offset + 8);
        u32::try_from(rel)
            .ok()
            .ok_or(AviError::FileSizeLimitReached)
    }

    fn ensure_capacity_for_chunk(&self, payload_len: usize) -> Result<(), AviError> {
        let payload_u64 = u64::try_from(payload_len)
            .ok()
            .ok_or(AviError::FileSizeLimitReached)?;
        let pad_u64 = payload_u64 & 1;
        let next_indices = u64::try_from(self.indices.len().saturating_add(1))
            .ok()
            .ok_or(AviError::FileSizeLimitReached)?;
        let idx1_total = 8_u64.saturating_add(next_indices.saturating_mul(16));
        let projected = self
            .file_size
            .saturating_add(8)
            .saturating_add(payload_u64)
            .saturating_add(pad_u64)
            .saturating_add(idx1_total);
        if projected > MAX_AVI_FILE_SIZE {
            return Err(AviError::FileSizeLimitReached);
        }
        Ok(())
    }

    fn write_movi_chunk(
        &mut self,
        tag: [u8; 4],
        payload_u32: u32,
        source: MoviPayloadSource,
    ) -> Result<(), AviError> {
        let payload = match source {
            MoviPayloadSource::Video => &self.encode_buf,
            MoviPayloadSource::Audio => &self.pcm_scratch,
        };
        let pad_len = usize::from(!payload.len().is_multiple_of(2));
        self.writer.write_all(&tag)?;
        self.writer.write_all(&payload_u32.to_le_bytes())?;
        self.writer.write_all(payload)?;
        if pad_len == 1 {
            self.writer.write_all(&[0_u8])?;
        }
        let written = 8_u64
            .saturating_add(u64::from(payload_u32))
            .saturating_add(u64::try_from(pad_len).unwrap_or(0));
        self.file_size = self.file_size.saturating_add(written);
        self.movi_size = self.movi_size.saturating_add(written);
        Ok(())
    }

    fn audio_sample_frames(&self) -> u32 {
        let block_align = u64::from(self.config.audio_block_align());
        if block_align == 0 {
            return 0;
        }
        u32::try_from(self.total_audio_bytes / block_align).unwrap_or(u32::MAX)
    }

    fn finish_internal(&mut self) -> Result<AviSummary, AviError> {
        if self.finished {
            return Ok(self.current_summary());
        }
        self.finished = true;

        let idx1_payload_bytes = u32::try_from(self.indices.len().saturating_mul(16))
            .ok()
            .ok_or(AviError::FileSizeLimitReached)?;
        self.writer.write_all(b"idx1")?;
        self.writer.write_all(&idx1_payload_bytes.to_le_bytes())?;
        for entry in &self.indices {
            self.writer.write_all(&entry.chunk_id)?;
            self.writer.write_all(&entry.flags.to_le_bytes())?;
            self.writer.write_all(&entry.offset.to_le_bytes())?;
            self.writer.write_all(&entry.size.to_le_bytes())?;
        }
        self.file_size = self
            .file_size
            .saturating_add(8)
            .saturating_add(u64::from(idx1_payload_bytes));

        let riff_size = u32::try_from(self.file_size.saturating_sub(8))
            .ok()
            .ok_or(AviError::FileSizeLimitReached)?;
        let movi_size = u32::try_from(self.movi_size)
            .ok()
            .ok_or(AviError::FileSizeLimitReached)?;
        let audio_sample_frames = self.audio_sample_frames();

        let final_header = build_avi_header(
            self.config,
            HeaderPatchValues {
                riff_size,
                movi_size,
                num_video_frames: self.num_video_frames,
                max_record_size: self.max_record_size,
                audio_sample_frames,
            },
        );
        debug_assert_eq!(
            u64::try_from(final_header.bytes.len()).unwrap_or(0),
            self.header_len,
            "final AVI header length must match initial reserved header length"
        );

        self.writer.seek(SeekFrom::Start(0))?;
        self.writer.write_all(&final_header.bytes)?;
        self.writer.flush()?;

        Ok(self.current_summary())
    }

    fn current_summary(&self) -> AviSummary {
        AviSummary {
            path: self.path.clone(),
            video_frames: self.num_video_frames,
            audio_chunks: self.num_audio_chunks,
            audio_sample_frames: self.audio_sample_frames(),
            file_size: self.file_size,
        }
    }
}

impl Drop for AviRecorder {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish_internal();
        }
    }
}

/// Convert bottom-up OpenGL RGBA8888 pixels into a bottom-up 24-bit BGR DIB
/// with 4-byte scanline alignment (`AVI_LINE_PADDING = 4`).
fn convert_rgba_bottom_up_to_bgr24_dib(
    rgba: &[u8],
    width: usize,
    height: usize,
    out: &mut Vec<u8>,
) -> Result<(), AviError> {
    let stride =
        bgr24_stride(width).ok_or(AviError::InvalidConfig("video width overflows DIB stride"))?;
    let total_bytes = stride.checked_mul(height).ok_or(AviError::InvalidConfig(
        "video dimensions overflow DIB buffer",
    ))?;
    let pad_bytes = stride.saturating_sub(width.saturating_mul(3));
    let src_row_bytes = width.saturating_mul(4);

    out.clear();
    out.reserve(total_bytes);
    for row in 0..height {
        let row_slice = &rgba[row * src_row_bytes..(row + 1) * src_row_bytes];
        for px in row_slice.as_chunks::<4>().0 {
            out.push(px[2]); // B
            out.push(px[1]); // G
            out.push(px[0]); // R
        }
        for _ in 0..pad_bytes {
            out.push(0);
        }
    }
    Ok(())
}

/// Flip bottom-up OpenGL RGBA8888 vertically to top-down RGB888 and encode Baseline JPEG.
fn encode_rgba_bottom_up_to_mjpeg(
    rgba: &[u8],
    width: u32,
    height: u32,
    quality: u8,
    rgb_scratch: &mut Vec<u8>,
    out: &mut Vec<u8>,
) -> Result<(), AviError> {
    let w = usize::try_from(width).unwrap_or(0);
    let h = usize::try_from(height).unwrap_or(0);
    let src_row_bytes = w.saturating_mul(4);

    rgb_scratch.clear();
    rgb_scratch.reserve(w.saturating_mul(h).saturating_mul(3));
    for dst_row in 0..h {
        let src_row = h - 1 - dst_row;
        let row_slice = &rgba[src_row * src_row_bytes..(src_row + 1) * src_row_bytes];
        for px in row_slice.as_chunks::<4>().0 {
            rgb_scratch.push(px[0]);
            rgb_scratch.push(px[1]);
            rgb_scratch.push(px[2]);
        }
    }

    out.clear();
    let mut encoder = JpegEncoder::new_with_quality(out, quality);
    encoder
        .encode(rgb_scratch, width, height, ExtendedColorType::Rgb8)
        .map_err(|err| AviError::JpegEncode(err.to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use image::ImageFormat;

    use super::*;

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

    fn temp_test_dir(tag: &str) -> PathBuf {
        let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ioq3_avi_capture_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
        let slice: [u8; 2] = bytes[offset..offset + 2]
            .try_into()
            .expect("slice for u16 LE");
        u16::from_le_bytes(slice)
    }

    fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
        let slice: [u8; 4] = bytes[offset..offset + 4]
            .try_into()
            .expect("slice for u32 LE");
        u32::from_le_bytes(slice)
    }

    fn make_rgba_frame(width: usize, height: usize, r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut buf = Vec::with_capacity(width * height * 4);
        for _ in 0..(width * height) {
            buf.extend_from_slice(&[r, g, b, 255]);
        }
        buf
    }

    #[test]
    fn auto_naming_increments_and_skips_existing_files() {
        let dir = temp_test_dir("autoname");
        let cfg = AviCaptureConfig {
            fps: 25,
            width: 4,
            height: 4,
            audio_sample_rate: 0,
            audio_channels: 0,
            audio_bits: 0,
            motion_jpeg: false,
        };

        let rec0 = AviRecorder::open(&dir, None, cfg).expect("open video0000");
        assert_eq!(
            rec0.path(),
            dir.join("videos").join("video0000.avi"),
            "first auto-named AVI must be videos/video0000.avi"
        );
        let sum0 = rec0.finish().expect("finish video0000");
        assert!(sum0.path.is_file(), "video0000.avi must exist on disk");

        let rec1 = AviRecorder::open(&dir, None, cfg).expect("open video0001");
        assert_eq!(
            rec1.path(),
            dir.join("videos").join("video0001.avi"),
            "second auto-named AVI must skip existing and use videos/video0001.avi"
        );
        let _ = rec1.finish().expect("finish video0001");

        let named = AviRecorder::open(&dir, Some("fragclip"), cfg).expect("open named");
        assert_eq!(
            named.path(),
            dir.join("videos").join("fragclip.avi"),
            "explicit name must resolve to videos/<name>.avi"
        );
        let _ = named.finish().expect("finish named");

        let with_ext =
            AviRecorder::open(&dir, Some("fragclip.AVI"), cfg).expect("open named with ext");
        assert_eq!(
            with_ext.path(),
            dir.join("videos").join("fragclip.avi"),
            "explicit .avi suffix must not be doubled"
        );
        let _ = with_ext.finish().expect("finish named with ext");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_path_traversal_and_invalid_names() {
        let dir = temp_test_dir("traversal");
        let invalid_names = [
            "../escape",
            "..\\escape",
            "sub/dir",
            "sub\\dir",
            "/absolute",
            "C:drive",
            "..",
            ".",
            ".avi",
            "bad\0name",
        ];
        for bad in invalid_names {
            let err = resolve_avi_output_path(&dir, Some(bad))
                .expect_err("path traversal or invalid name must be rejected");
            assert!(
                matches!(err, AviError::InvalidName(_)),
                "expected InvalidName for {bad:?}, got {err:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    fn assert_bgr24_and_audio_headers(bytes: &[u8]) -> usize {
        assert_eq!(&bytes[0..4], b"RIFF", "must begin with RIFF");
        assert_eq!(
            usize::try_from(read_u32_le(bytes, 4)).expect("riff_size"),
            bytes.len() - 8,
            "RIFF size must equal total file size - 8"
        );
        assert_eq!(&bytes[8..12], b"AVI ", "RIFF form type must be AVI ");
        assert_eq!(&bytes[12..16], b"LIST", "first chunk must be LIST");
        let hdrl_size = usize::try_from(read_u32_le(bytes, 16)).expect("hdrl_size");
        assert_eq!(&bytes[20..24], b"hdrl", "first LIST must be hdrl");

        assert_eq!(&bytes[24..28], b"avih", "avih chunk must follow hdrl");
        assert_eq!(read_u32_le(bytes, 28), 56, "avih chunk size must be 56");
        let avih = 32;
        assert_eq!(read_u32_le(bytes, avih), 40_000, "dwMicroSecPerFrame 25fps");
        assert_eq!(
            read_u32_le(bytes, avih + 12),
            AVIF_HASINDEX | AVIF_ISINTERLEAVED,
            "dwFlags HAS_INDEX | IS_INTERLEAVED"
        );
        assert_eq!(read_u32_le(bytes, avih + 16), 3, "avih.dwTotalFrames == 3");
        assert_eq!(read_u32_le(bytes, avih + 24), 2, "avih.dwStreams == 2");
        assert_eq!(read_u32_le(bytes, avih + 28), 48, "suggested buf == 48");
        assert_eq!(read_u32_le(bytes, avih + 32), 5, "avih.dwWidth == 5");
        assert_eq!(read_u32_le(bytes, avih + 36), 3, "avih.dwHeight == 3");

        let video_list = 88;
        assert_eq!(&bytes[video_list..video_list + 4], b"LIST", "video LIST");
        let video_list_size =
            usize::try_from(read_u32_le(bytes, video_list + 4)).expect("video_list_size");
        assert_eq!(&bytes[video_list + 8..video_list + 12], b"strl", "v strl");
        let video_hdr = video_list + 12;
        assert_eq!(&bytes[video_hdr..video_hdr + 4], b"strh", "video strh");
        assert_eq!(&bytes[video_hdr + 8..video_hdr + 12], b"vids", "vids");
        assert_eq!(read_u32_le(bytes, video_hdr + 12), 0, "BI_RGB fccHandler");
        assert_eq!(read_u32_le(bytes, video_hdr + 28), 1, "video dwScale == 1");
        assert_eq!(read_u32_le(bytes, video_hdr + 32), 25, "video dwRate == 25");
        assert_eq!(read_u32_le(bytes, video_hdr + 40), 3, "video dwLength == 3");

        let video_fmt = video_hdr + 8 + 56;
        assert_eq!(&bytes[video_fmt..video_fmt + 4], b"strf", "video strf");
        assert_eq!(read_u32_le(bytes, video_fmt + 4), 40, "BITMAPINFOHEADER");
        assert_eq!(read_u32_le(bytes, video_fmt + 12), 5, "biWidth == 5");
        assert_eq!(read_u32_le(bytes, video_fmt + 16), 3, "biHeight == 3");
        assert_eq!(read_u16_le(bytes, video_fmt + 22), 24, "biBitCount == 24");
        assert_eq!(read_u32_le(bytes, video_fmt + 24), 0, "biCompression 0");
        assert_eq!(read_u32_le(bytes, video_fmt + 28), 48, "biSizeImage == 48");

        let audio_list = video_list + 8 + video_list_size;
        assert_eq!(&bytes[audio_list..audio_list + 4], b"LIST", "audio LIST");
        assert_eq!(&bytes[audio_list + 8..audio_list + 12], b"strl", "a strl");
        let audio_hdr = audio_list + 12;
        assert_eq!(&bytes[audio_hdr..audio_hdr + 4], b"strh", "audio strh");
        assert_eq!(&bytes[audio_hdr + 8..audio_hdr + 12], b"auds", "auds");
        assert_eq!(read_u32_le(bytes, audio_hdr + 28), 4, "audio dwScale == 4");
        assert_eq!(read_u32_le(bytes, audio_hdr + 32), 88_200, "audio dwRate");
        assert_eq!(read_u32_le(bytes, audio_hdr + 40), 7, "audio dwLength == 7");

        let audio_fmt = audio_hdr + 8 + 56;
        assert_eq!(&bytes[audio_fmt..audio_fmt + 4], b"strf", "audio strf");
        assert_eq!(read_u32_le(bytes, audio_fmt + 4), 18, "WAVEFORMATEX size");
        assert_eq!(read_u16_le(bytes, audio_fmt + 8), WAVE_FORMAT_PCM, "PCM");
        assert_eq!(read_u16_le(bytes, audio_fmt + 10), 2, "stereo channels");
        assert_eq!(read_u32_le(bytes, audio_fmt + 12), 22_050, "sample rate");
        assert_eq!(read_u16_le(bytes, audio_fmt + 20), 4, "nBlockAlign == 4");
        assert_eq!(read_u16_le(bytes, audio_fmt + 22), 16, "16-bit PCM");

        20 + hdrl_size
    }

    fn assert_bgr24_movi_and_idx1(bytes: &[u8], movi_list: usize) {
        assert_eq!(&bytes[movi_list..movi_list + 4], b"LIST", "movi LIST");
        let movi_size = usize::try_from(read_u32_le(bytes, movi_list + 4)).expect("movi_size");
        let movi_fourcc = movi_list + 8;
        assert_eq!(&bytes[movi_fourcc..movi_fourcc + 4], b"movi", "movi tag");

        let idx1_pos = movi_list + 8 + movi_size;
        assert_eq!(&bytes[idx1_pos..idx1_pos + 4], b"idx1", "idx1 chunk");
        let idx1_size = usize::try_from(read_u32_le(bytes, idx1_pos + 4)).expect("idx1_size");
        assert_eq!(idx1_size, 5 * 16, "5 interleaved chunks -> 80 bytes idx1");
        assert_eq!(idx1_pos + 8 + idx1_size, bytes.len(), "idx1 ends at EOF");

        let expected_entries: [(&[u8; 4], u32, u32); 5] = [
            (b"00dc", AVIIF_KEYFRAME, 48),
            (b"01wb", 0, 16),
            (b"00dc", AVIIF_KEYFRAME, 48),
            (b"01wb", 0, 12),
            (b"00dc", AVIIF_KEYFRAME, 48),
        ];
        for (i, &(exp_id, exp_flags, exp_len)) in expected_entries.iter().enumerate() {
            let entry = idx1_pos + 8 + i * 16;
            let rel_offset = usize::try_from(read_u32_le(bytes, entry + 8)).expect("rel_offset");
            assert_eq!(&bytes[entry..entry + 4], exp_id, "idx1 entry {i} FourCC");
            assert_eq!(read_u32_le(bytes, entry + 4), exp_flags, "idx1 {i} flags");
            assert_eq!(read_u32_le(bytes, entry + 12), exp_len, "idx1 {i} len");
            assert_eq!(rel_offset % 2, 0, "idx1 {i} offset 2-byte aligned");

            let abs_pos = movi_fourcc + rel_offset;
            assert_eq!(&bytes[abs_pos..abs_pos + 4], exp_id, "movi chunk {i} tag");
            assert_eq!(read_u32_le(bytes, abs_pos + 4), exp_len, "movi {i} len");

            if i == 0 {
                let payload = &bytes[abs_pos + 8..abs_pos + 8 + 48];
                assert_eq!(&payload[0..3], &[0x33, 0x22, 0x11], "RGBA -> BGR24");
                assert_eq!(payload[15], 0, "row 0 DIB pad byte == 0");
                assert_eq!(payload[31], 0, "row 1 DIB pad byte == 0");
                assert_eq!(payload[47], 0, "row 2 DIB pad byte == 0");
            }
            if i == 1 {
                let payload = &bytes[abs_pos + 8..abs_pos + 8 + 16];
                assert_eq!(
                    &payload[0..4],
                    &[100_i16.to_le_bytes(), (-100_i16).to_le_bytes()].concat(),
                    "first stereo PCM frame matches little-endian i16 bytes"
                );
            }
        }
    }

    #[test]
    fn uncompressed_bgr24_with_audio_full_riff_layout_and_idx1_alignment() {
        let dir = temp_test_dir("bgr24_audio");
        // Width 5 forces 4-byte DIB row padding: 5 * 3 = 15 -> stride 16 bytes/row.
        let cfg = AviCaptureConfig {
            fps: 25,
            width: 5,
            height: 3,
            audio_sample_rate: 22_050,
            audio_channels: 2,
            audio_bits: 16,
            motion_jpeg: false,
        };

        let mut rec = AviRecorder::open(&dir, Some("layout_test"), cfg).expect("open recorder");
        let frame0 = make_rgba_frame(5, 3, 0x11, 0x22, 0x33);
        let frame1 = make_rgba_frame(5, 3, 0x44, 0x55, 0x66);
        let frame2 = make_rgba_frame(5, 3, 0x77, 0x88, 0x99);
        let pcm0: Vec<i16> = vec![100, -100, 200, -200, 300, -300, 400, -400]; // 4 stereo frames
        let pcm1: Vec<i16> = vec![1000, -1000, 2000, -2000, 3000, -3000]; // 3 stereo frames

        rec.write_video_frame_rgba(&frame0).expect("write frame 0");
        rec.write_audio_pcm(&pcm0).expect("write audio 0");
        rec.write_video_frame_rgba(&frame1).expect("write frame 1");
        rec.write_audio_pcm(&pcm1).expect("write audio 1");
        rec.write_video_frame_rgba(&frame2).expect("write frame 2");

        let summary = rec.finish().expect("finish AVI");
        assert_eq!(summary.video_frames, 3, "3 video frames written");
        assert_eq!(summary.audio_chunks, 2, "2 audio chunks written");
        assert_eq!(summary.audio_sample_frames, 7, "4 + 3 = 7 stereo frames");

        let bytes = fs::read(&summary.path).expect("read finished AVI");
        assert_eq!(
            u64::try_from(bytes.len()).expect("len u64"),
            summary.file_size,
            "summary file_size must match exact file length on disk"
        );
        let movi_list = assert_bgr24_and_audio_headers(&bytes);
        assert_bgr24_movi_and_idx1(&bytes, movi_list);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn motion_jpeg_encodes_upright_decodable_jpegs_with_aligned_idx1() {
        let dir = temp_test_dir("mjpeg");
        let cfg = AviCaptureConfig {
            fps: 30,
            width: 16,
            height: 16,
            audio_sample_rate: 0,
            audio_channels: 0,
            audio_bits: 0,
            motion_jpeg: true,
        };

        // Construct OpenGL bottom-up RGBA frame: bottom half pure blue, top half pure red.
        let mut rgba = vec![0_u8; 16 * 16 * 4];
        for row in 0..16 {
            let color = if row < 8 {
                [0, 0, 255, 255] // OpenGL bottom half = blue
            } else {
                [255, 0, 0, 255] // OpenGL top half = red
            };
            for col in 0..16 {
                let idx = (row * 16 + col) * 4;
                rgba[idx..idx + 4].copy_from_slice(&color);
            }
        }

        let mut rec = AviRecorder::open_with_quality(&dir, Some("mjpeg_test"), cfg, 95)
            .expect("open MJPEG recorder");
        rec.write_video_frame_rgba(&rgba).expect("write mjpeg 0");
        rec.write_video_frame_rgba(&rgba).expect("write mjpeg 1");
        let summary = rec.finish().expect("finish MJPEG");
        assert_eq!(summary.video_frames, 2, "2 MJPEG frames written");

        let bytes = fs::read(&summary.path).expect("read MJPEG AVI");
        assert_eq!(
            usize::try_from(read_u32_le(&bytes, 4)).expect("riff size"),
            bytes.len() - 8,
            "RIFF size matches file len - 8"
        );
        // Video-only -> dwStreams == 1
        assert_eq!(read_u32_le(&bytes, 32 + 24), 1, "video-only dwStreams == 1");
        // strh fccHandler == MJPG, strf biCompression == MJPG
        assert_eq!(&bytes[88 + 12 + 12..88 + 12 + 16], b"MJPG", "strh MJPG");
        assert_eq!(
            &bytes[88 + 12 + 64 + 24..88 + 12 + 64 + 28],
            b"MJPG",
            "strf MJPG"
        );

        let hdrl_size = usize::try_from(read_u32_le(&bytes, 16)).expect("hdrl_size");
        let movi_list = 20 + hdrl_size;
        let movi_size = usize::try_from(read_u32_le(&bytes, movi_list + 4)).expect("movi_size");
        let movi_fourcc = movi_list + 8;
        let idx1_pos = movi_list + 8 + movi_size;
        assert_eq!(&bytes[idx1_pos..idx1_pos + 4], b"idx1", "idx1 present");
        assert_eq!(read_u32_le(&bytes, idx1_pos + 4), 32, "2 idx1 entries");

        for i in 0..2 {
            let entry = idx1_pos + 8 + i * 16;
            let rel_off = usize::try_from(read_u32_le(&bytes, entry + 8)).expect("rel_off");
            let len = usize::try_from(read_u32_le(&bytes, entry + 12)).expect("len");
            assert_eq!(rel_off % 2, 0, "MJPEG chunk offset must be 2-byte aligned");
            let abs = movi_fourcc + rel_off;
            assert_eq!(&bytes[abs..abs + 4], b"00dc", "00dc tag at idx1 offset");
            let jpeg_bytes = &bytes[abs + 8..abs + 8 + len];
            assert_eq!(
                &jpeg_bytes[0..2],
                &[0xFF, 0xD8],
                "MJPEG payload must begin with JPEG SOI marker"
            );
            let decoded = image::load_from_memory_with_format(jpeg_bytes, ImageFormat::Jpeg)
                .expect("decode MJPEG frame")
                .to_rgb8();
            assert_eq!(decoded.dimensions(), (16, 16), "decoded JPEG dimensions");
            let top_px = decoded.get_pixel(8, 2);
            let bot_px = decoded.get_pixel(8, 13);
            assert!(
                top_px[0] > 200 && top_px[2] < 40,
                "top of upright JPEG must be red, got {top_px:?}"
            );
            assert!(
                bot_px[2] > 200 && bot_px[0] < 40,
                "bottom of upright JPEG must be blue, got {bot_px:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_auto_finalizes_valid_avi_header_and_index() {
        let dir = temp_test_dir("drop_close");
        let cfg = AviCaptureConfig {
            fps: 25,
            width: 4,
            height: 2,
            audio_sample_rate: 22_050,
            audio_channels: 2,
            audio_bits: 16,
            motion_jpeg: false,
        };
        let path = {
            let mut rec = AviRecorder::open(&dir, Some("autoclose"), cfg).expect("open");
            let frame = make_rgba_frame(4, 2, 10, 20, 30);
            rec.write_video_frame_rgba(&frame).expect("frame 0");
            rec.write_video_frame_rgba(&frame).expect("frame 1");
            rec.write_audio_pcm(&[1, 2, 3, 4]).expect("audio 0");
            rec.path().to_path_buf()
            // Dropped without explicit finish()!
        };

        let bytes = fs::read(&path).expect("read auto-closed AVI");
        assert_eq!(&bytes[0..4], b"RIFF", "auto-closed RIFF tag");
        assert_eq!(
            usize::try_from(read_u32_le(&bytes, 4)).expect("riff_size"),
            bytes.len() - 8,
            "auto-closed RIFF size must be patched cleanly on Drop"
        );
        assert_eq!(
            read_u32_le(&bytes, 32 + 16),
            2,
            "auto-closed avih.dwTotalFrames must be 2"
        );
        let hdrl_size = usize::try_from(read_u32_le(&bytes, 16)).expect("hdrl_size");
        let movi_list = 20 + hdrl_size;
        let movi_size = usize::try_from(read_u32_le(&bytes, movi_list + 4)).expect("movi_size");
        let idx1_pos = movi_list + 8 + movi_size;
        assert_eq!(
            &bytes[idx1_pos..idx1_pos + 4],
            b"idx1",
            "idx1 written on Drop"
        );
        assert_eq!(read_u32_le(&bytes, idx1_pos + 4), 48, "3 entries in idx1");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_cadence_matches_target_fps() {
        let dir = temp_test_dir("cadence");
        let cfg = AviCaptureConfig {
            fps: 25,
            width: 4,
            height: 4,
            audio_sample_rate: 0,
            audio_channels: 0,
            audio_bits: 0,
            motion_jpeg: false,
        };
        let mut rec = AviRecorder::open(&dir, Some("cadence"), cfg).expect("open");
        let frame = make_rgba_frame(4, 4, 0, 0, 0);
        let mut captured = 0_u32;
        // Simulate 60 rendered frames over 1.0 second at 60 FPS -> expect 25 captures.
        for _ in 0..60 {
            if rec.should_capture_frame(1.0 / 60.0) {
                rec.write_video_frame_rgba(&frame).expect("write frame");
                captured += 1;
            }
        }
        assert_eq!(
            captured, 25,
            "60 frames at 60 FPS targeting 25 FPS must capture 25 AVI frames"
        );
        let summary = rec.finish().expect("finish");
        assert_eq!(summary.video_frames, 25, "summary reports 25 frames");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_config_frame_size_and_audio_alignment() {
        let dir = temp_test_dir("errors");
        let bad_fps = AviCaptureConfig {
            fps: 0,
            width: 4,
            height: 4,
            audio_sample_rate: 0,
            audio_channels: 0,
            audio_bits: 0,
            motion_jpeg: false,
        };
        assert!(
            matches!(
                AviRecorder::open(&dir, None, bad_fps),
                Err(AviError::InvalidConfig(_))
            ),
            "fps == 0 must be rejected"
        );

        let cfg = AviCaptureConfig {
            fps: 25,
            width: 4,
            height: 4,
            audio_sample_rate: 22_050,
            audio_channels: 2,
            audio_bits: 16,
            motion_jpeg: false,
        };
        let mut rec = AviRecorder::open(&dir, Some("errtest"), cfg).expect("open");
        assert!(
            matches!(
                rec.write_video_frame_rgba(&[0_u8; 10]),
                Err(AviError::FrameSizeMismatch {
                    expected: 64,
                    actual: 10
                })
            ),
            "wrong RGBA length must fail with FrameSizeMismatch"
        );
        assert!(
            matches!(
                rec.write_audio_pcm(&[1_i16, 2, 3]),
                Err(AviError::MisalignedAudioSamples {
                    channels: 2,
                    samples: 3
                })
            ),
            "odd stereo PCM slice must fail with MisalignedAudioSamples"
        );
        let _ = rec.finish().expect("finish");
        let _ = fs::remove_dir_all(&dir);
    }
}
