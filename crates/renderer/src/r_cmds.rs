//! Render command ring buffer, gamma/overbright LUTs, and TGA screenshot encoder/decoder
//! (`code/renderergl1/tr_cmds.c`, `tr_image.c`, `tr_backend.c`, `tr_init.c`).
//!
//! This module ports three backend plumbing subsystems from Quake III Arena:
//! - [`RenderCommandQueue`]: bounded deferred command queue matching `tr_cmds.c` /
//!   `RB_ExecuteRenderCommands`, with 2D replay onto any [`RefExport`] implementation.
//! - [`GammaTables`] and [`GammaConfig`]: gamma, overbright-bit, and intensity lookup tables
//!   matching `R_SetColorMappings`, `R_LightScaleTexture`, and `GLimp_SetGamma`.
//! - [`encode_tga_rgb`], [`encode_tga_rgb_with_gamma`], [`decode_tga_rgb`], and
//!   [`next_screenshot_filename`]: 24-bit uncompressed TGA screenshot serialization and naming
//!   matching `RB_TakeScreenshot` and `R_ScreenshotFilename`.

use std::fmt;

use crate::types::{QHandle, RefExport};

/// Default maximum number of buffered commands in a [`RenderCommandQueue`].
///
/// Mirrors Quake III's bounded `MAX_RENDER_COMMANDS` backend buffer so runaway
/// producers drop excess commands rather than growing memory without bound.
pub const DEFAULT_MAX_COMMANDS: usize = 4096;

/// Minimum allowed display gamma exponent (`r_gamma` lower clamp in `R_SetColorMappings`).
pub const MIN_GAMMA: f32 = 0.5;

/// Maximum allowed display gamma exponent (`r_gamma` upper clamp in `R_SetColorMappings`).
pub const MAX_GAMMA: f32 = 3.0;

/// Minimum allowed texture intensity multiplier (`r_intensity` lower clamp in `R_SetColorMappings`).
pub const MIN_INTENSITY: f32 = 1.0;

/// Maximum allowed texture intensity multiplier (`r_intensity` upper clamp).
pub const MAX_INTENSITY: f32 = 2.0;

/// Maximum supported overbright shift bits (`r_overBrightBits` cap for 24-bit color in Q3A).
pub const MAX_OVERBRIGHT_BITS: u32 = 2;

/// Fixed byte length of a standard TGA file header (`RB_TakeScreenshot` in `tr_init.c`).
pub const TGA_HEADER_LEN: usize = 18;

/// TGA image type byte for uncompressed true-color RGB/RGBA images.
const TGA_IMAGE_TYPE_UNCOMPRESSED_RGB: u8 = 2;

/// TGA descriptor bit indicating top-left pixel origin instead of bottom-left.
const TGA_DESCRIPTOR_TOP_ORIGIN: u8 = 0x20;

/// Number of automatic screenshot slots (`shot0000` through `shot9999`).
const MAX_SCREENSHOT_SLOTS: usize = 10_000;

/// Target color buffer for [`RenderCommand::DrawBuffer`] (`GL_FRONT` / `GL_BACK` in `tr_cmds.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DrawBufferTarget {
    /// Render directly to the front buffer (`GL_FRONT`).
    Front,
    /// Render to the back buffer (`GL_BACK`), the Quake III default.
    #[default]
    Back,
}

impl DrawBufferTarget {
    /// Parse a Quake III `r_drawBuffer` cvar value (`"GL_FRONT"` maps to [`Self::Front`];
    /// all other values default to [`Self::Back`], matching `RE_BeginFrame` in `tr_cmds.c`).
    pub fn from_cvar_name(name: &str) -> Self {
        if name.eq_ignore_ascii_case("GL_FRONT") {
            Self::Front
        } else {
            Self::Back
        }
    }
}

/// Output image format for [`RenderCommand::Screenshot`] (`screenshot` / `screenshotJPEG`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ScreenshotFormat {
    /// Uncompressed 24-bit BGR TGA (`RB_TakeScreenshot`).
    #[default]
    Tga,
    /// JPEG (`RB_TakeScreenshotJPEG`).
    Jpeg,
}

impl ScreenshotFormat {
    /// Return the default lowercase filename extension without a leading dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Tga => "tga",
            Self::Jpeg => "jpg",
        }
    }
}

/// Deferred backend render command (`renderCommand_t` in `code/renderergl1/tr_local.h`).
#[derive(Clone, Debug, PartialEq)]
pub enum RenderCommand {
    /// Set the active 2D modulation RGBA color (`RC_SET_COLOR` / `RE_SetColor`).
    SetColor {
        /// Normalized RGBA color components.
        color: [f32; 4],
    },
    /// Draw a 2D textured quad (`RC_STRETCH_PIC` / `RE_StretchPic`).
    StretchPic {
        /// Top-left X coordinate in screen pixels.
        x: f32,
        /// Top-left Y coordinate in screen pixels.
        y: f32,
        /// Quad width in screen pixels.
        w: f32,
        /// Quad height in screen pixels.
        h: f32,
        /// Left texture coordinate.
        s1: f32,
        /// Top texture coordinate.
        t1: f32,
        /// Right texture coordinate.
        s2: f32,
        /// Bottom texture coordinate.
        t2: f32,
        /// Shader handle used to draw the quad.
        shader: QHandle,
    },
    /// Select the active color draw buffer (`RC_DRAW_BUFFER` / `RB_DrawBuffer`).
    DrawBuffer {
        /// Target framebuffer.
        buffer: DrawBufferTarget,
    },
    /// Finish the frame and swap buffers (`RC_SWAP_BUFFERS` / `RB_SwapBuffers`).
    SwapBuffers,
    /// Configure RGBA color channel write enables (`RC_COLORMASK` / `RB_ColorMask`).
    ColorMask {
        /// Per-channel write enables `[red, green, blue, alpha]`.
        rgba: [bool; 4],
    },
    /// Clear the depth buffer (`RC_CLEARDEPTH` / `RB_ClearDepth`).
    ClearDepth,
    /// Capture a framebuffer region to a screenshot file (`RC_SCREENSHOT` / `RB_TakeScreenshotCmd`).
    Screenshot {
        /// Capture viewport X origin.
        x: i32,
        /// Capture viewport Y origin.
        y: i32,
        /// Capture width in pixels.
        width: i32,
        /// Capture height in pixels.
        height: i32,
        /// Destination virtual or filesystem path.
        filename: String,
        /// Output image format.
        format: ScreenshotFormat,
    },
    /// Capture a frame for AVI video recording (`RC_VIDEOFRAME` / `RB_TakeVideoFrameCmd`).
    VideoFrame {
        /// Frame width in pixels.
        width: i32,
        /// Frame height in pixels.
        height: i32,
    },
}

impl RenderCommand {
    /// Construct a [`RenderCommand::SetColor`] command, defaulting `None` to opaque white
    /// `[1.0, 1.0, 1.0, 1.0]` matching `RE_SetColor(NULL)` in `tr_cmds.c`.
    pub const fn set_color(rgba: Option<[f32; 4]>) -> Self {
        let color = match rgba {
            Some(color) => color,
            None => [1.0, 1.0, 1.0, 1.0],
        };
        Self::SetColor { color }
    }
}

/// Error returned when enqueueing onto a [`RenderCommandQueue`] fails.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CommandQueueError {
    /// The queue has reached its configured maximum command capacity and dropped the command.
    CapacityExceeded,
}

impl fmt::Display for CommandQueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CapacityExceeded => write!(f, "render command queue capacity exceeded"),
        }
    }
}

impl std::error::Error for CommandQueueError {}

/// Execution summary returned by [`RenderCommandQueue::execute_2d_commands`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CommandExecStats {
    /// Total number of commands drained from the queue.
    pub commands_processed: usize,
    /// Number of [`RenderCommand::SetColor`] commands applied.
    pub set_color_count: usize,
    /// Number of [`RenderCommand::StretchPic`] commands replayed.
    pub stretch_pic_count: usize,
    /// Number of non-2D commands skipped during 2D replay.
    pub skipped_count: usize,
}

/// Bounded FIFO queue of deferred [`RenderCommand`] items (`renderCommandList_t` in `tr_cmds.c`).
///
/// When full, [`RenderCommandQueue::push`] drops the incoming command, increments
/// [`RenderCommandQueue::dropped_count`], and returns [`CommandQueueError::CapacityExceeded`].
///
/// # Examples
///
/// ```
/// use ioq3_renderer::r_cmds::{RenderCommand, RenderCommandQueue};
///
/// let mut queue = RenderCommandQueue::with_capacity(2);
/// queue.push(RenderCommand::set_color(None))?;
/// queue.push(RenderCommand::SwapBuffers)?;
/// assert_eq!(queue.len(), 2);
/// # Ok::<(), ioq3_renderer::r_cmds::CommandQueueError>(())
/// ```
#[derive(Clone, Debug)]
pub struct RenderCommandQueue {
    commands: Vec<RenderCommand>,
    max_commands: usize,
    dropped_count: usize,
}

impl Default for RenderCommandQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderCommandQueue {
    /// Create an empty command queue bounded to [`DEFAULT_MAX_COMMANDS`] entries.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_COMMANDS)
    }

    /// Create an empty command queue bounded to `max_commands` pending entries.
    pub fn with_capacity(max_commands: usize) -> Self {
        Self {
            commands: Vec::with_capacity(max_commands.min(DEFAULT_MAX_COMMANDS)),
            max_commands,
            dropped_count: 0,
        }
    }

    /// Return the maximum number of pending commands this queue accepts before dropping.
    pub const fn capacity(&self) -> usize {
        self.max_commands
    }

    /// Enqueue a command at the tail of the queue.
    ///
    /// # Errors
    ///
    /// Returns [`CommandQueueError::CapacityExceeded`] and increments
    /// [`Self::dropped_count`] if `self.len() >= self.capacity()`.
    pub fn push(&mut self, command: RenderCommand) -> Result<(), CommandQueueError> {
        if self.commands.len() >= self.max_commands {
            self.dropped_count = self.dropped_count.saturating_add(1);
            return Err(CommandQueueError::CapacityExceeded);
        }
        self.commands.push(command);
        Ok(())
    }

    /// Drain all currently queued commands in FIFO order while retaining internal storage.
    pub fn drain(&mut self) -> std::vec::Drain<'_, RenderCommand> {
        self.commands.drain(..)
    }

    /// Return the number of pending commands in the queue.
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Return whether the queue currently holds no pending commands.
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Discard all pending commands without resetting [`Self::dropped_count`].
    pub fn clear(&mut self) {
        self.commands.clear();
    }

    /// Return the cumulative number of commands dropped due to capacity overflow.
    pub const fn dropped_count(&self) -> usize {
        self.dropped_count
    }

    /// Reset the cumulative dropped-command counter to zero.
    pub const fn reset_dropped_count(&mut self) {
        self.dropped_count = 0;
    }

    /// Borrow the currently pending commands in FIFO order.
    pub fn as_slice(&self) -> &[RenderCommand] {
        &self.commands
    }

    /// Drain the queue and replay all 2D [`RenderCommand::SetColor`] and
    /// [`RenderCommand::StretchPic`] commands onto `renderer` in FIFO order.
    ///
    /// Non-2D commands are consumed and counted in [`CommandExecStats::skipped_count`].
    pub fn execute_2d_commands(&mut self, renderer: &mut impl RefExport) -> CommandExecStats {
        let mut stats = CommandExecStats::default();
        for cmd in self.drain() {
            stats.commands_processed = stats.commands_processed.saturating_add(1);
            match cmd {
                RenderCommand::SetColor { color } => {
                    renderer.set_color(Some(color));
                    stats.set_color_count = stats.set_color_count.saturating_add(1);
                }
                RenderCommand::StretchPic {
                    x,
                    y,
                    w,
                    h,
                    s1,
                    t1,
                    s2,
                    t2,
                    shader,
                } => {
                    renderer.draw_stretch_pic(x, y, w, h, s1, t1, s2, t2, shader);
                    stats.stretch_pic_count = stats.stretch_pic_count.saturating_add(1);
                }
                RenderCommand::DrawBuffer { .. }
                | RenderCommand::SwapBuffers
                | RenderCommand::ColorMask { .. }
                | RenderCommand::ClearDepth
                | RenderCommand::Screenshot { .. }
                | RenderCommand::VideoFrame { .. } => {
                    stats.skipped_count = stats.skipped_count.saturating_add(1);
                }
            }
        }
        stats
    }
}

/// Texture light-scaling policy for [`GammaTables::light_scale_rgba`] (`R_LightScaleTexture`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MipmapMode {
    /// Apply only `gammatable` (`only_gamma = qtrue` in `R_LightScaleTexture`).
    OnlyGamma,
    /// Apply `intensity_table` followed by `gammatable` (`only_gamma = qfalse`).
    GammaAndIntensity,
}

/// Input parameters for [`GammaTables::compute`] (`r_gamma`, `r_overBrightBits`, `r_intensity`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GammaConfig {
    /// Display gamma exponent, clamped to `0.5..=3.0` (NaN defaults to `1.0`).
    pub gamma: f32,
    /// Overbright bit-shift count, clamped to `0..=2`.
    pub overbright_bits: u32,
    /// Texture intensity scale factor, clamped to `1.0..=2.0` (NaN defaults to `1.0`).
    pub intensity: f32,
}

impl Default for GammaConfig {
    fn default() -> Self {
        Self {
            gamma: 1.0,
            overbright_bits: 0,
            intensity: 1.0,
        }
    }
}

/// Precomputed gamma, intensity, and hardware-ramp lookup tables (`R_SetColorMappings` and
/// `GLimp_SetGamma`).
///
/// # Examples
///
/// ```
/// use ioq3_renderer::r_cmds::{GammaConfig, GammaTables};
///
/// let tables = GammaTables::compute(GammaConfig {
///     gamma: 1.5,
///     overbright_bits: 0,
///     intensity: 1.5,
/// });
/// assert_eq!(tables.gammatable[0], 0);
/// assert_eq!(tables.gammatable[255], 255);
/// assert!(tables.gammatable[128] > 128);
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GammaTables {
    /// 8-bit gamma + overbright lookup table (`s_gammatable[256]`).
    pub gammatable: [u8; 256],
    /// 8-bit texture intensity lookup table (`s_intensitytable[256]`).
    pub intensity_table: [u8; 256],
    /// 16-bit monotonic display gamma ramp (`GLimp_SetGamma` in `sdl_gamma.c`).
    pub hardware_ramp: [u16; 256],
    /// Effective clamped overbright shift (`tr.overbrightBits` in `0..=2`).
    pub shift: u32,
}

impl Default for GammaTables {
    fn default() -> Self {
        Self::compute(GammaConfig::default())
    }
}

impl GammaTables {
    /// Compute gamma, intensity, and 16-bit hardware ramp tables matching `R_SetColorMappings`
    /// in `code/renderergl1/tr_image.c` and `GLimp_SetGamma` in `code/sdl/sdl_gamma.c`.
    ///
    /// Parameters are clamped to Quake III's supported ranges: `gamma` in `0.5..=3.0`,
    /// `intensity` in `1.0..=2.0`, and `overbright_bits` in `0..=2`.
    pub fn compute(config: GammaConfig) -> Self {
        let gamma = if config.gamma.is_nan() {
            1.0
        } else {
            config.gamma.clamp(MIN_GAMMA, MAX_GAMMA)
        };
        let intensity = if config.intensity.is_nan() {
            1.0
        } else {
            config.intensity.clamp(MIN_INTENSITY, MAX_INTENSITY)
        };
        let shift = config.overbright_bits.min(MAX_OVERBRIGHT_BITS);

        let mut gammatable = [0_u8; 256];
        let mut intensity_table = [0_u8; 256];
        let mut hardware_ramp = [0_u16; 256];

        let inv_gamma = f64::from(1.0_f32 / gamma);
        let is_unit_gamma = (gamma - 1.0).abs() < f32::EPSILON;

        for idx in 0_u16..256 {
            let i_usize = usize::from(idx);
            let base = if is_unit_gamma {
                i32::from(idx)
            } else {
                let normalized = f64::from(f32::from(idx) / 255.0_f32);
                f64_to_i32_trunc(255.0 * normalized.powf(inv_gamma) + 0.5)
            };
            let shifted = (base << shift).clamp(0, 255);
            let mapped = u8::try_from(shifted).unwrap_or(255);
            gammatable[i_usize] = mapped;

            let scaled = f32_to_i32_trunc(f32::from(idx) * intensity).clamp(0, 255);
            intensity_table[i_usize] = u8::try_from(scaled).unwrap_or(255);

            let ramp_val = (u16::from(mapped) << 8) | u16::from(mapped);
            hardware_ramp[i_usize] = ramp_val;
        }

        // Enforce monotonic non-decreasing hardware ramp (`sdl_gamma.c`).
        for idx in 1..256 {
            if hardware_ramp[idx] < hardware_ramp[idx - 1] {
                hardware_ramp[idx] = hardware_ramp[idx - 1];
            }
        }

        Self {
            gammatable,
            intensity_table,
            hardware_ramp,
            shift,
        }
    }

    /// Return the inverse overbright scale factor (`tr.identityLight = 1.0 / (1 << shift)`).
    pub fn identity_light(&self) -> f32 {
        match self.shift {
            0 => 1.0,
            1 => 0.5,
            2 => 0.25,
            s => 1.0 / 2.0_f32.powi(i32::try_from(s).unwrap_or(i32::MAX)),
        }
    }

    /// Return the byte-scaled identity light value (`tr.identityLightByte = 255 >> shift`).
    pub const fn identity_light_byte(&self) -> u8 {
        match 255_u8.checked_shr(self.shift) {
            Some(val) => val,
            None => 0,
        }
    }

    /// Scale RGB channels of an interleaved RGBA8 pixel buffer using `mipmap_mode`, leaving
    /// alpha bytes unchanged (`R_LightScaleTexture` in `tr_image.c`).
    ///
    /// Any trailing bytes beyond the last complete 4-byte pixel are left untouched.
    pub fn light_scale_rgba(&self, rgba: &mut [u8], mipmap_mode: MipmapMode) {
        match mipmap_mode {
            MipmapMode::OnlyGamma => self.apply_gamma_rgba(rgba),
            MipmapMode::GammaAndIntensity => {
                for pixel in rgba.as_chunks_mut::<4>().0 {
                    pixel[0] =
                        self.gammatable[usize::from(self.intensity_table[usize::from(pixel[0])])];
                    pixel[1] =
                        self.gammatable[usize::from(self.intensity_table[usize::from(pixel[1])])];
                    pixel[2] =
                        self.gammatable[usize::from(self.intensity_table[usize::from(pixel[2])])];
                }
            }
        }
    }

    /// Apply `gammatable` to the RGB channels of an interleaved RGBA8 buffer, leaving alpha
    /// unchanged.
    ///
    /// Any trailing bytes beyond the last complete 4-byte pixel are left untouched.
    pub fn apply_gamma_rgba(&self, rgba: &mut [u8]) {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[0] = self.gammatable[usize::from(pixel[0])];
            pixel[1] = self.gammatable[usize::from(pixel[1])];
            pixel[2] = self.gammatable[usize::from(pixel[2])];
        }
    }

    /// Apply `gammatable` to every byte of a packed RGB or BGR buffer (`R_GammaCorrect`).
    pub fn apply_gamma_rgb(&self, rgb: &mut [u8]) {
        for byte in rgb {
            *byte = self.gammatable[usize::from(*byte)];
        }
    }
}

/// Errors produced when encoding or decoding TGA screenshot data.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TgaError {
    /// Width or height is zero, or the resulting byte size overflows.
    InvalidDimensions,
    /// Input RGBA buffer is shorter than `width * height * 4` bytes.
    BufferTooSmall,
    /// TGA header specifies an unsupported colormap, image type, or pixel depth.
    UnsupportedHeader,
    /// Input TGA byte stream ended before the header or pixel payload finished.
    TruncatedData,
}

impl fmt::Display for TgaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions => write!(f, "invalid TGA image dimensions"),
            Self::BufferTooSmall => write!(f, "input pixel buffer smaller than image dimensions"),
            Self::UnsupportedHeader => write!(f, "unsupported TGA header format"),
            Self::TruncatedData => write!(f, "truncated TGA image data"),
        }
    }
}

impl std::error::Error for TgaError {}

/// Encode a bottom-up RGBA8 framebuffer into an uncompressed 24-bit BGR TGA image
/// (`RB_TakeScreenshot` in `code/renderergl1/tr_init.c`).
///
/// Writes the exact 18-byte Quake III TGA header (image type 2, little-endian width/height,
/// 24 bpp, bottom-left origin) followed by BGR pixel triplets.
///
/// # Examples
///
/// ```
/// use ioq3_renderer::r_cmds::{decode_tga_rgb, encode_tga_rgb};
///
/// let rgba = [255, 10, 20, 255, 30, 40, 50, 255];
/// let tga = encode_tga_rgb(2, 1, &rgba)?;
/// let (w, h, decoded) = decode_tga_rgb(&tga)?;
/// assert_eq!((w, h), (2, 1));
/// assert_eq!(decoded, rgba);
/// # Ok::<(), ioq3_renderer::r_cmds::TgaError>(())
/// ```
///
/// # Errors
///
/// - [`TgaError::InvalidDimensions`] if `width == 0` or `height == 0` (or byte size overflows).
/// - [`TgaError::BufferTooSmall`] if `rgba_bottom_up.len() < width * height * 4`.
pub fn encode_tga_rgb(width: u16, height: u16, rgba_bottom_up: &[u8]) -> Result<Vec<u8>, TgaError> {
    encode_tga_rgb_with_gamma(width, height, rgba_bottom_up, None)
}

/// Encode a bottom-up RGBA8 framebuffer into an uncompressed 24-bit BGR TGA image, optionally
/// applying a [`GammaTables`] lookup (`R_GammaCorrect`) to the RGB channels.
///
/// # Errors
///
/// - [`TgaError::InvalidDimensions`] if `width == 0` or `height == 0` (or byte size overflows).
/// - [`TgaError::BufferTooSmall`] if `rgba_bottom_up.len() < width * height * 4`.
pub fn encode_tga_rgb_with_gamma(
    width: u16,
    height: u16,
    rgba_bottom_up: &[u8],
    gamma: Option<&GammaTables>,
) -> Result<Vec<u8>, TgaError> {
    if width == 0 || height == 0 {
        return Err(TgaError::InvalidDimensions);
    }

    let pixel_count = usize::from(width)
        .checked_mul(usize::from(height))
        .ok_or(TgaError::InvalidDimensions)?;
    let required_rgba = pixel_count
        .checked_mul(4)
        .ok_or(TgaError::InvalidDimensions)?;
    if rgba_bottom_up.len() < required_rgba {
        return Err(TgaError::BufferTooSmall);
    }

    let rgb_len = pixel_count
        .checked_mul(3)
        .ok_or(TgaError::InvalidDimensions)?;
    let total_len = TGA_HEADER_LEN
        .checked_add(rgb_len)
        .ok_or(TgaError::InvalidDimensions)?;

    let mut out = Vec::with_capacity(total_len);
    let mut header = [0_u8; TGA_HEADER_LEN];
    header[2] = TGA_IMAGE_TYPE_UNCOMPRESSED_RGB;
    let [w_lo, w_hi] = width.to_le_bytes();
    let [h_lo, h_hi] = height.to_le_bytes();
    header[12] = w_lo;
    header[13] = w_hi;
    header[14] = h_lo;
    header[15] = h_hi;
    header[16] = 24;
    out.extend_from_slice(&header);

    let pixels = rgba_bottom_up
        .get(..required_rgba)
        .ok_or(TgaError::BufferTooSmall)?;
    if let Some(tables) = gamma {
        for &[r, g, b, _a] in pixels.as_chunks::<4>().0 {
            out.push(tables.gammatable[usize::from(b)]);
            out.push(tables.gammatable[usize::from(g)]);
            out.push(tables.gammatable[usize::from(r)]);
        }
    } else {
        for &[r, g, b, _a] in pixels.as_chunks::<4>().0 {
            out.push(b);
            out.push(g);
            out.push(r);
        }
    }

    Ok(out)
}

/// Decode an uncompressed type-2 24-bit BGR or 32-bit BGRA TGA image into bottom-up RGBA8 pixels.
///
/// Pairs losslessly with [`encode_tga_rgb`] for opaque RGB images (alpha = `255`). If the
/// header descriptor sets the top-left origin bit (`0x20`), rows are flipped vertically so the
/// returned pixel buffer is consistently bottom-up.
///
/// # Errors
///
/// - [`TgaError::TruncatedData`] if `bytes` is shorter than the 18-byte header, declared ID
///   field, or pixel payload.
/// - [`TgaError::UnsupportedHeader`] if the TGA uses a colormap, an image type other than `2`,
///   or a bit depth other than `24` or `32`.
/// - [`TgaError::InvalidDimensions`] if width or height is zero or the decoded size overflows.
pub fn decode_tga_rgb(bytes: &[u8]) -> Result<(u16, u16, Vec<u8>), TgaError> {
    if bytes.len() < TGA_HEADER_LEN {
        return Err(TgaError::TruncatedData);
    }

    let id_length = usize::from(bytes[0]);
    let colormap_type = bytes[1];
    let image_type = bytes[2];
    let width = u16::from_le_bytes([bytes[12], bytes[13]]);
    let height = u16::from_le_bytes([bytes[14], bytes[15]]);
    let pixel_size = bytes[16];
    let descriptor = bytes[17];

    if colormap_type != 0
        || image_type != TGA_IMAGE_TYPE_UNCOMPRESSED_RGB
        || (pixel_size != 24 && pixel_size != 32)
    {
        return Err(TgaError::UnsupportedHeader);
    }

    if width == 0 || height == 0 {
        return Err(TgaError::InvalidDimensions);
    }

    let w_usize = usize::from(width);
    let h_usize = usize::from(height);
    let pixel_count = w_usize
        .checked_mul(h_usize)
        .ok_or(TgaError::InvalidDimensions)?;
    let bytes_per_pixel = usize::from(pixel_size / 8);
    let payload_len = pixel_count
        .checked_mul(bytes_per_pixel)
        .ok_or(TgaError::InvalidDimensions)?;
    let data_start = TGA_HEADER_LEN
        .checked_add(id_length)
        .ok_or(TgaError::TruncatedData)?;
    let data_end = data_start
        .checked_add(payload_len)
        .ok_or(TgaError::TruncatedData)?;
    let payload = bytes
        .get(data_start..data_end)
        .ok_or(TgaError::TruncatedData)?;

    let rgba_len = pixel_count
        .checked_mul(4)
        .ok_or(TgaError::InvalidDimensions)?;
    let mut rgba = vec![0_u8; rgba_len];
    let src_row_bytes = w_usize
        .checked_mul(bytes_per_pixel)
        .ok_or(TgaError::InvalidDimensions)?;
    let dst_row_bytes = w_usize.checked_mul(4).ok_or(TgaError::InvalidDimensions)?;
    let is_top_origin = (descriptor & TGA_DESCRIPTOR_TOP_ORIGIN) != 0;

    for row in 0..h_usize {
        let dst_row = if is_top_origin {
            h_usize - 1 - row
        } else {
            row
        };
        let src_slice = &payload[row * src_row_bytes..(row + 1) * src_row_bytes];
        let dst_slice = &mut rgba[dst_row * dst_row_bytes..(dst_row + 1) * dst_row_bytes];

        if pixel_size == 24 {
            for (&[b, g, r], dst_px) in src_slice
                .as_chunks::<3>()
                .0
                .iter()
                .zip(dst_slice.as_chunks_mut::<4>().0.iter_mut())
            {
                *dst_px = [r, g, b, 255];
            }
        } else {
            for (&[b, g, r, a], dst_px) in src_slice
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_slice.as_chunks_mut::<4>().0.iter_mut())
            {
                *dst_px = [r, g, b, a];
            }
        }
    }

    Ok((width, height, rgba))
}

/// Select the lowest unused automatic screenshot filename in `screenshots/shot0000.<ext>`..
/// `screenshots/shot9999.<ext>` (`R_ScreenshotFilename` / `R_ScreenShot_f` in `tr_init.c`).
///
/// Matching against `existing` is ASCII case-insensitive and treats `\` equivalently to `/`.
/// A leading `.` on `ext` is stripped; returns `None` if `ext` is empty or all 10,000 slots
/// are occupied.
///
/// # Examples
///
/// ```
/// use ioq3_renderer::r_cmds::next_screenshot_filename;
///
/// let existing = ["screenshots/shot0000.tga", "screenshots/shot0002.tga"];
/// assert_eq!(
///     next_screenshot_filename(&existing, "tga").as_deref(),
///     Some("screenshots/shot0001.tga")
/// );
/// ```
pub fn next_screenshot_filename(existing: &[&str], ext: &str) -> Option<String> {
    let clean_ext = ext.trim_start_matches('.');
    if clean_ext.is_empty() {
        return None;
    }

    let ext_bytes = clean_ext.as_bytes();
    let expected_len = 16_usize.checked_add(4 + 1)?.checked_add(ext_bytes.len())?;
    let mut used = vec![false; MAX_SCREENSHOT_SLOTS];

    for &entry in existing {
        let raw = entry.as_bytes();
        if raw.len() != expected_len {
            continue;
        }
        if !raw[0..11].eq_ignore_ascii_case(b"screenshots")
            || (raw[11] != b'/' && raw[11] != b'\\')
            || !raw[12..16].eq_ignore_ascii_case(b"shot")
            || raw[20] != b'.'
            || !raw[21..].eq_ignore_ascii_case(ext_bytes)
        {
            continue;
        }
        if let Some(slot) = parse_four_ascii_digits(&raw[16..20]) {
            used[slot] = true;
        }
    }

    used.iter()
        .position(|&occupied| !occupied)
        .map(|slot| format!("screenshots/shot{slot:04}.{clean_ext}"))
}

fn parse_four_ascii_digits(digits: &[u8]) -> Option<usize> {
    if digits.len() != 4 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let a = usize::from(digits[0] - b'0');
    let b = usize::from(digits[1] - b'0');
    let c = usize::from(digits[2] - b'0');
    let d = usize::from(digits[3] - b'0');
    Some(a * 1000 + b * 100 + c * 10 + d)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C (int)double truncation in R_SetColorMappings for bounded [0.5, 255.5] LUT values"
)]
fn f64_to_i32_trunc(value: f64) -> i32 {
    value as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C (int)float truncation in R_SetColorMappings for bounded [0.0, 510.0] intensity values"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    value as i32
}
