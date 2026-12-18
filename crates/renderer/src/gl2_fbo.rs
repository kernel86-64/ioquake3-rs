//! OpenGL 2.x Framebuffer Objects, Direct State Access (DSA) state cache, and
//! HDR post-processing pipeline (`code/renderergl2/tr_fbo.c`, `tr_dsa.c`, `tr_postprocess.c`).
//!
//! This module provides pure, safe, deterministic models of the GL2 offscreen
//! rendering infrastructure without raw OpenGL pointer state:
//! - [`FboRegistry`] manages validated [`FboSpec`] descriptors and allocates the
//!   standard Quake III GL2 framebuffer set (HDR/MSAA render targets, cascaded
//!   sun shadows, projected entity shadows, SSAO, luminance scratch, and cubemap
//!   capture).
//! - [`DsaStateCache`] eliminates redundant OpenGL bindings across framebuffers,
//!   texture units, programs, and vertex/index buffers while recording
//!   [`DsaCacheStats`] telemetry.
//! - [`AutoExposureState`], [`compute_filmic_tonemap`],
//!   [`compute_luminance_log_average`], [`linear_to_srgb`], [`srgb_to_linear`],
//!   and [`plan_postprocess_frame`] implement the GL2 HDR tone-mapping, eye
//!   adaptation, SSAO, god-ray, and bokeh depth-of-field pipeline.

use std::fmt;

/// Maximum number of framebuffer objects in a registry (`MAX_FBOS` in `tr_local.h`).
pub const MAX_FBOS: usize = 64;

/// Maximum length of an FBO diagnostic name including NUL (`MAX_QPATH` in `tr_fbo.h`).
pub const MAX_FBO_NAME_LEN: usize = 64;

/// Default maximum renderbuffer dimension in pixels.
pub const MAX_RENDERBUFFER_SIZE: u32 = 16_384;

/// Default maximum supported MSAA sample count.
pub const MAX_MSAA_SAMPLES: u32 = 16;

/// Number of texture units tracked by [`DsaStateCache`].
pub const MAX_TEXTURE_UNITS: usize = 32;

/// Fixed resolution of the `textureScratch[0..2]` luminance/blur FBOs (`tr_image.c`).
pub const SCRATCH_FBO_SIZE: u32 = 256;

/// Default cascaded sun shadow map resolution (`r_shadowMapSize` in `tr_init.c`).
pub const DEFAULT_SHADOW_MAP_SIZE: u32 = 1_024;

/// Number of cascaded directional sun shadow maps (`tr_fbo.c`).
pub const NUM_SUN_SHADOW_CASCADES: usize = 4;

/// Projected entity shadow map resolution (`PSHADOW_MAP_SIZE` in `tr_local.h`).
pub const PSHADOW_MAP_SIZE: u32 = 512;

/// Default reflection cubemap capture resolution (`r_cubemapSize` in `tr_init.c`).
pub const DEFAULT_CUBEMAP_SIZE: u32 = 128;

/// OpenGL color buffer bit mask (`GL_COLOR_BUFFER_BIT`).
pub const FBO_MASK_COLOR: u32 = 0x4000;

/// OpenGL depth buffer bit mask (`GL_DEPTH_BUFFER_BIT`).
pub const FBO_MASK_DEPTH: u32 = 0x0100;

/// OpenGL stencil buffer bit mask (`GL_STENCIL_BUFFER_BIT`).
pub const FBO_MASK_STENCIL: u32 = 0x0400;

/// Combined valid framebuffer blit mask bits.
const FBO_MASK_ALL: u32 = FBO_MASK_COLOR | FBO_MASK_DEPTH | FBO_MASK_STENCIL;

/// Rec. 709 luminance weights used by `calclevels4x_fp.glsl` and `tonemap_fp.glsl`.
pub const LUMINANCE_WEIGHTS: [f32; 3] = [0.2125, 0.7154, 0.0721];

/// Minimum luminance floor matching `calclevels4x_fp.glsl` (`max(dot(...), 0.000001)`).
const MIN_LUMINANCE: f32 = 1.0e-6;

/// Log2 luminance clamp lower bound in `calclevels4x_fp.glsl`.
const LOG_LUMINANCE_MIN: f32 = -10.0;

/// Log2 luminance clamp upper bound in `calclevels4x_fp.glsl`.
const LOG_LUMINANCE_MAX: f32 = 10.0;

/// Default exponential adaptation rate (~0.03 blend factor per 60 Hz frame, matching `RB_ToneMap`).
const DEFAULT_ADAPTATION_RATE: f32 = 1.827_36;

/// Default `RB_ToneMap` per-frame blend weight when floating-point textures are active.
const DEFAULT_AUTO_EXPOSURE_BLEND: f32 = 0.03;

/// Sun rays radial blur alpha weight from `RB_SunRays` (`tr_postprocess.c`).
const SUN_RAYS_RADIAL_ALPHA: f32 = 1.125;

/// Sun rays radial blur stretch increment from `RB_SunRays` (`tr_postprocess.c`).
const SUN_RAYS_STRETCH_ADD: f32 = 2.0 / 3.0;

/// Color attachment pixel format for a GL2 framebuffer object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FboColorFormat {
    /// No color attachment (e.g., depth-only shadow map FBO).
    None,
    /// Standard 8-bit normalized RGBA (`GL_RGBA8`).
    Rgba8,
    /// 16-bit half-float HDR RGBA (`GL_RGBA16F`).
    Rgba16F,
    /// Single-channel 16-bit half-float (`GL_R16F`), used for linear depth or luminance.
    R16F,
    /// 10-bit RGB with 2-bit alpha (`GL_RGB10_A2`).
    Rgb10A2,
}

impl FboColorFormat {
    /// Returns the OpenGL internal format constant, or `None` when unattached.
    pub const fn gl_internal_format(self) -> Option<u32> {
        match self {
            Self::None => None,
            Self::Rgba8 => Some(0x8058),
            Self::Rgba16F => Some(0x881A),
            Self::R16F => Some(0x822D),
            Self::Rgb10A2 => Some(0x8059),
        }
    }

    /// Returns the uncompressed byte size per pixel for this format.
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::None => 0,
            Self::R16F => 2,
            Self::Rgba8 | Self::Rgb10A2 => 4,
            Self::Rgba16F => 8,
        }
    }
}

/// Depth/stencil attachment format for a GL2 framebuffer object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FboDepthFormat {
    /// No depth or stencil attachment.
    None,
    /// 24-bit fixed-point depth attachment (`GL_DEPTH_COMPONENT24`).
    Depth24,
    /// Packed 24-bit depth and 8-bit stencil attachment (`GL_DEPTH24_STENCIL8`).
    Depth24Stencil8,
    /// 32-bit floating-point depth attachment (`GL_DEPTH_COMPONENT32F`).
    Depth32F,
}

impl FboDepthFormat {
    /// Returns the OpenGL internal format constant, or `None` when unattached.
    pub const fn gl_internal_format(self) -> Option<u32> {
        match self {
            Self::None => None,
            Self::Depth24 => Some(0x81A6),
            Self::Depth24Stencil8 => Some(0x88F0),
            Self::Depth32F => Some(0x8CAC),
        }
    }

    /// Returns the uncompressed byte size per pixel for this attachment.
    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Depth24 => 3,
            Self::Depth24Stencil8 | Self::Depth32F => 4,
        }
    }
}

/// Specification describing a GL2 framebuffer object (`FBO_t` in `tr_fbo.h`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FboSpec {
    /// Diagnostic name (`MAX_QPATH` limit in C; must be non-empty and `< 64` bytes).
    pub name: String,
    /// Framebuffer width in pixels.
    pub width: u32,
    /// Framebuffer height in pixels.
    pub height: u32,
    /// Color attachment pixel format.
    pub color_format: FboColorFormat,
    /// Depth/stencil attachment pixel format.
    pub depth_format: FboDepthFormat,
    /// MSAA sample count (`0` or `1` disables multisampling; `>= 2` enables MSAA).
    pub msaa_samples: u32,
}

impl FboSpec {
    /// Returns an estimate of VRAM bytes consumed by this framebuffer's attachments.
    pub fn estimated_bytes(&self) -> u64 {
        let pixels = u64::from(self.width) * u64::from(self.height);
        let bpp =
            u64::from(self.color_format.bytes_per_pixel() + self.depth_format.bytes_per_pixel());
        let samples = u64::from(self.msaa_samples.max(1));
        pixels * bpp * samples
    }

    /// Returns `true` when this framebuffer uses multisampling (`msaa_samples >= 2`).
    pub const fn is_multisampled(&self) -> bool {
        self.msaa_samples >= 2
    }
}

/// Opaque handle to a framebuffer object allocated inside an [`FboRegistry`].
///
/// Handle `0` is reserved for the default screen framebuffer; allocated FBOs
/// receive non-zero handles starting at `1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FboHandle(pub u32);

impl FboHandle {
    /// Handle representing the default window/screen framebuffer (`GL_FRAMEBUFFER` ID `0`).
    pub const DEFAULT: Self = Self(0);
}

/// Errors returned by [`FboRegistry`] creation, allocation, lookup, and blit validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FboError {
    /// Framebuffer name is empty or exceeds `MAX_FBO_NAME_LEN - 1` bytes.
    InvalidName {
        /// Length of the offending name in bytes.
        len: usize,
    },
    /// Width or height is zero or exceeds the registry's maximum renderbuffer size.
    InvalidDimensions {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
        /// Maximum supported dimension in pixels.
        max_size: u32,
    },
    /// Requested MSAA sample count is unsupported (must be `0`, `1`, or a power of two `<= max_samples`).
    InvalidMsaaSamples {
        /// Requested sample count.
        samples: u32,
        /// Maximum allowed sample count.
        max_samples: u32,
    },
    /// Framebuffer specifies neither a color nor a depth attachment (`GL_FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT`).
    MissingAttachment,
    /// Registry has reached its maximum capacity (`MAX_FBOS`).
    RegistryFull {
        /// Registry capacity.
        capacity: usize,
    },
    /// Referenced [`FboHandle`] does not exist in this registry.
    UnknownHandle(FboHandle),
    /// Framebuffer blit parameters violate OpenGL blit rules.
    InvalidBlit {
        /// Human-readable reason the blit operation was rejected.
        reason: &'static str,
    },
}

impl fmt::Display for FboError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName { len } => write!(
                f,
                "invalid FBO name length {len} (must be 1..{MAX_FBO_NAME_LEN})"
            ),
            Self::InvalidDimensions {
                width,
                height,
                max_size,
            } => write!(
                f,
                "invalid FBO dimensions {width}x{height} (must be 1..={max_size})"
            ),
            Self::InvalidMsaaSamples {
                samples,
                max_samples,
            } => write!(
                f,
                "invalid MSAA sample count {samples} (must be 0, 1, or power of two <= {max_samples})"
            ),
            Self::MissingAttachment => {
                write!(f, "FBO must have at least one color or depth attachment")
            }
            Self::RegistryFull { capacity } => {
                write!(f, "FBO registry is full (capacity {capacity})")
            }
            Self::UnknownHandle(handle) => write!(f, "unknown FBO handle {}", handle.0),
            Self::InvalidBlit { reason } => write!(f, "invalid FBO blit: {reason}"),
        }
    }
}

impl std::error::Error for FboError {}

/// Framebuffer blit operation descriptor (matches `FBO_FastBlit` in `tr_fbo.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FboBlitOp {
    /// Source framebuffer handle (`None` for the default screen framebuffer).
    pub src: Option<FboHandle>,
    /// Destination framebuffer handle (`None` for the default screen framebuffer).
    pub dst: Option<FboHandle>,
    /// Source rectangle `[x0, y0, x1, y1]`.
    pub src_rect: [i32; 4],
    /// Destination rectangle `[x0, y0, x1, y1]`.
    pub dst_rect: [i32; 4],
    /// Bitmask of buffers to copy (`FBO_MASK_COLOR`, `FBO_MASK_DEPTH`, `FBO_MASK_STENCIL`).
    pub mask_bits: u32,
    /// Whether to filter with `GL_LINEAR` (`true`) or `GL_NEAREST` (`false`).
    pub linear_filter: bool,
}

impl FboBlitOp {
    /// Converts `[x, y, w, h]` source and destination boxes into an `[x0, y0, x1, y1]` blit op,
    /// matching `FBO_FastBlit` in `tr_fbo.c`.
    pub const fn from_boxes(
        src: Option<FboHandle>,
        src_box: [i32; 4],
        dst: Option<FboHandle>,
        dst_box: [i32; 4],
        mask_bits: u32,
        filter: BlitFilter,
    ) -> Self {
        Self {
            src,
            dst,
            src_rect: [
                src_box[0],
                src_box[1],
                src_box[0].saturating_add(src_box[2]),
                src_box[1].saturating_add(src_box[3]),
            ],
            dst_rect: [
                dst_box[0],
                dst_box[1],
                dst_box[0].saturating_add(dst_box[2]),
                dst_box[1].saturating_add(dst_box[3]),
            ],
            mask_bits,
            linear_filter: matches!(filter, BlitFilter::Linear),
        }
    }

    /// Computes a non-negative `[x, y, width, height]` scissor rectangle for `dst_rect`,
    /// handling flipped vertical coordinates as in `FBO_FastBlit` (`tr_fbo.c:661-673`).
    pub const fn dst_scissor_box(&self) -> [i32; 4] {
        let mut x = self.dst_rect[0];
        let mut y = self.dst_rect[1];
        let mut w = self.dst_rect[2].saturating_sub(self.dst_rect[0]);
        let mut h = self.dst_rect[3].saturating_sub(self.dst_rect[1]);
        if w < 0 {
            x = x.saturating_add(w);
            w = w.saturating_neg();
        }
        if h < 0 {
            y = y.saturating_add(h);
            h = h.saturating_neg();
        }
        [x, y, w, h]
    }
}

/// Filtering mode for framebuffer blits (replaces boolean parameters).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlitFilter {
    /// Point sampling (`GL_NEAREST`), required for depth/stencil and MSAA resolve blits.
    Nearest,
    /// Bilinear filtering (`GL_LINEAR`), valid for color-only single-sampled blits.
    Linear,
}

/// Handles for the standard Quake III GL2 framebuffer set created by [`FboRegistry::init_standard_fbos`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandardFbos {
    /// Main scene render target (`_render`), allocated when HDR or MSAA is active.
    pub render: Option<FboHandle>,
    /// Single-sampled MSAA resolve target (`_msaaResolve`), allocated when `msaa >= 2`.
    pub msaa_resolve: Option<FboHandle>,
    /// Full-resolution depth/linear-depth target (`_renderDepth`).
    pub render_depth: FboHandle,
    /// Full-resolution directional sun shadow mask (`_screenShadow`).
    pub screen_shadow: FboHandle,
    /// Half-resolution SSAO accumulation target (`_screenSsao`).
    pub screen_ssao: FboHandle,
    /// Full-resolution intermediate scratch target (`_screenScratch`) used by tone-mapping.
    pub screen_scratch: FboHandle,
    /// Full-resolution sun rays occlusion/mask target (`_sunRays`).
    pub sun_rays: FboHandle,
    /// Fixed `256x256` scratch ping-pong pair (`_textureScratch0`, `_textureScratch1`).
    pub texture_scratch: [FboHandle; 2],
    /// `1x1` smoothed eye-adapted log luminance target (`_calcLevels`).
    pub calc_levels: FboHandle,
    /// `1x1` instantaneous downsampled scene log luminance target (`_targetLevels`).
    pub target_levels: FboHandle,
    /// Half-width, half-height (`1/4` area) ping-pong buffers (`_quarter0`, `_quarter1`).
    pub quarter: [FboHandle; 2],
    /// Cascaded directional sun shadow map targets (`_sunShadow0..3`).
    pub sun_shadow: [FboHandle; NUM_SUN_SHADOW_CASCADES],
    /// Projected entity shadow map target (`_pshadow`).
    pub pshadow: FboHandle,
    /// Reflection probe cubemap capture target (`_renderCube`).
    pub render_cube: FboHandle,
}

/// Registry of GL2 framebuffer object descriptors (`tr.fbos` in `tr_fbo.c`).
#[derive(Debug, Clone)]
pub struct FboRegistry {
    fbos: Vec<(FboHandle, FboSpec)>,
    next_id: u32,
    max_renderbuffer_size: u32,
    max_msaa_samples: u32,
    viewport_width: u32,
    viewport_height: u32,
    standard: Option<StandardFbos>,
}

impl Default for FboRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl FboRegistry {
    /// Creates an empty FBO registry with default OpenGL limits.
    pub fn new() -> Self {
        Self {
            fbos: Vec::new(),
            next_id: 1,
            max_renderbuffer_size: MAX_RENDERBUFFER_SIZE,
            max_msaa_samples: MAX_MSAA_SAMPLES,
            viewport_width: 0,
            viewport_height: 0,
            standard: None,
        }
    }

    /// Creates an empty FBO registry with explicit hardware limits.
    pub fn with_limits(max_renderbuffer_size: u32, max_msaa_samples: u32) -> Self {
        Self {
            fbos: Vec::new(),
            next_id: 1,
            max_renderbuffer_size,
            max_msaa_samples,
            viewport_width: 0,
            viewport_height: 0,
            standard: None,
        }
    }

    /// Allocates the standard Quake III GL2 framebuffer set (`FBO_Init` in `tr_fbo.c`).
    ///
    /// Matches Q3 GL2 conventions:
    /// - `render` is allocated when `hdr_mode == HdrMode::Hdr16F` or `msaa >= 2`;
    ///   in LDR non-MSAA mode, `render` is `None` (renders directly to the screen).
    /// - `msaa_resolve` is allocated only when `msaa >= 2`.
    /// - `quarter[0..2]` and `screen_ssao` are sized to `(width / 2).max(1) x (height / 2).max(1)`.
    /// - `texture_scratch[0..2]` are `256x256`; `calc_levels` and `target_levels` are `1x1`.
    /// - `sun_shadow[0..4]` are `1024x1024` depth-only; `pshadow` is `512x512` depth-only;
    ///   `render_cube` is `128x128` color+depth.
    ///
    /// # Errors
    ///
    /// Returns [`FboError::InvalidDimensions`] when `width` or `height` is `0` or exceeds
    /// [`MAX_RENDERBUFFER_SIZE`], or [`FboError::InvalidMsaaSamples`] if `msaa` is unsupported.
    pub fn init_standard_fbos(
        width: u32,
        height: u32,
        msaa: u32,
        hdr_mode: HdrMode,
    ) -> Result<Self, FboError> {
        let mut reg = Self::new();
        reg.validate_dimensions(width, height)?;
        reg.validate_msaa(msaa)?;

        let effective_msaa = if msaa >= 2 { msaa } else { 0 };
        let hdr_color = match hdr_mode {
            HdrMode::Ldr8Bit => FboColorFormat::Rgba8,
            HdrMode::Hdr16F => FboColorFormat::Rgba16F,
        };

        let (render, msaa_resolve) =
            reg.create_render_targets(width, height, effective_msaa, hdr_mode, hdr_color)?;

        let half_width = (width / 2).max(1);
        let half_height = (height / 2).max(1);

        let render_depth =
            reg.create_color_depth_fbo("_renderDepth", width, height, FboColorFormat::R16F)?;
        let screen_shadow =
            reg.create_color_fbo("_screenShadow", width, height, FboColorFormat::Rgba8)?;
        let screen_ssao = reg.create_color_fbo(
            "_screenSsao",
            half_width,
            half_height,
            FboColorFormat::Rgba8,
        )?;
        let screen_scratch =
            reg.create_color_depth_fbo("_screenScratch", width, height, hdr_color)?;
        let sun_rays =
            reg.create_color_depth_fbo("_sunRays", width, height, FboColorFormat::Rgba8)?;

        let texture_scratch = [
            reg.create_color_fbo(
                "_textureScratch0",
                SCRATCH_FBO_SIZE,
                SCRATCH_FBO_SIZE,
                FboColorFormat::Rgba8,
            )?,
            reg.create_color_fbo(
                "_textureScratch1",
                SCRATCH_FBO_SIZE,
                SCRATCH_FBO_SIZE,
                FboColorFormat::Rgba8,
            )?,
        ];
        let calc_levels = reg.create_color_fbo("_calcLevels", 1, 1, hdr_color)?;
        let target_levels = reg.create_color_fbo("_targetLevels", 1, 1, hdr_color)?;
        let quarter = [
            reg.create_color_fbo("_quarter0", half_width, half_height, FboColorFormat::Rgba8)?,
            reg.create_color_fbo("_quarter1", half_width, half_height, FboColorFormat::Rgba8)?,
        ];
        let sun_shadow = [
            reg.create_sun_shadow_cascade(0)?,
            reg.create_sun_shadow_cascade(1)?,
            reg.create_sun_shadow_cascade(2)?,
            reg.create_sun_shadow_cascade(3)?,
        ];
        let pshadow = reg.create_fbo(FboSpec {
            name: String::from("_pshadow"),
            width: PSHADOW_MAP_SIZE,
            height: PSHADOW_MAP_SIZE,
            color_format: FboColorFormat::None,
            depth_format: FboDepthFormat::Depth24,
            msaa_samples: 0,
        })?;
        let render_cube = reg.create_color_depth_fbo(
            "_renderCube",
            DEFAULT_CUBEMAP_SIZE,
            DEFAULT_CUBEMAP_SIZE,
            hdr_color,
        )?;

        reg.viewport_width = width;
        reg.viewport_height = height;
        reg.standard = Some(StandardFbos {
            render,
            msaa_resolve,
            render_depth,
            screen_shadow,
            screen_ssao,
            screen_scratch,
            sun_rays,
            texture_scratch,
            calc_levels,
            target_levels,
            quarter,
            sun_shadow,
            pshadow,
            render_cube,
        });

        Ok(reg)
    }

    fn create_render_targets(
        &mut self,
        width: u32,
        height: u32,
        effective_msaa: u32,
        hdr_mode: HdrMode,
        hdr_color: FboColorFormat,
    ) -> Result<(Option<FboHandle>, Option<FboHandle>), FboError> {
        if effective_msaa >= 2 {
            let render_handle = self.create_fbo(FboSpec {
                name: String::from("_render"),
                width,
                height,
                color_format: hdr_color,
                depth_format: FboDepthFormat::Depth24,
                msaa_samples: effective_msaa,
            })?;
            let resolve_handle = self.create_fbo(FboSpec {
                name: String::from("_msaaResolve"),
                width,
                height,
                color_format: hdr_color,
                depth_format: FboDepthFormat::Depth24,
                msaa_samples: 0,
            })?;
            Ok((Some(render_handle), Some(resolve_handle)))
        } else if hdr_mode == HdrMode::Hdr16F {
            let render_handle = self.create_fbo(FboSpec {
                name: String::from("_render"),
                width,
                height,
                color_format: hdr_color,
                depth_format: FboDepthFormat::Depth24,
                msaa_samples: 0,
            })?;
            Ok((Some(render_handle), None))
        } else {
            Ok((None, None))
        }
    }

    fn create_color_fbo(
        &mut self,
        name: &str,
        width: u32,
        height: u32,
        color_format: FboColorFormat,
    ) -> Result<FboHandle, FboError> {
        self.create_fbo(FboSpec {
            name: String::from(name),
            width,
            height,
            color_format,
            depth_format: FboDepthFormat::None,
            msaa_samples: 0,
        })
    }

    fn create_color_depth_fbo(
        &mut self,
        name: &str,
        width: u32,
        height: u32,
        color_format: FboColorFormat,
    ) -> Result<FboHandle, FboError> {
        self.create_fbo(FboSpec {
            name: String::from(name),
            width,
            height,
            color_format,
            depth_format: FboDepthFormat::Depth24,
            msaa_samples: 0,
        })
    }

    fn create_sun_shadow_cascade(&mut self, index: usize) -> Result<FboHandle, FboError> {
        self.create_fbo(FboSpec {
            name: format!("_sunShadow{index}"),
            width: DEFAULT_SHADOW_MAP_SIZE,
            height: DEFAULT_SHADOW_MAP_SIZE,
            color_format: FboColorFormat::None,
            depth_format: FboDepthFormat::Depth24,
            msaa_samples: 0,
        })
    }

    fn validate_dimensions(&self, width: u32, height: u32) -> Result<(), FboError> {
        if width == 0
            || height == 0
            || width > self.max_renderbuffer_size
            || height > self.max_renderbuffer_size
        {
            return Err(FboError::InvalidDimensions {
                width,
                height,
                max_size: self.max_renderbuffer_size,
            });
        }
        Ok(())
    }

    fn validate_msaa(&self, samples: u32) -> Result<(), FboError> {
        if samples > self.max_msaa_samples || (samples > 1 && !samples.is_power_of_two()) {
            return Err(FboError::InvalidMsaaSamples {
                samples,
                max_samples: self.max_msaa_samples,
            });
        }
        Ok(())
    }

    /// Validates and registers a custom framebuffer object, returning its [`FboHandle`].
    ///
    /// # Errors
    ///
    /// Returns an [`FboError`] if the name, dimensions, MSAA count, attachments, or
    /// registry capacity checks fail.
    pub fn create_fbo(&mut self, spec: FboSpec) -> Result<FboHandle, FboError> {
        if spec.name.is_empty() || spec.name.len() >= MAX_FBO_NAME_LEN {
            return Err(FboError::InvalidName {
                len: spec.name.len(),
            });
        }
        self.validate_dimensions(spec.width, spec.height)?;
        self.validate_msaa(spec.msaa_samples)?;

        if spec.color_format == FboColorFormat::None && spec.depth_format == FboDepthFormat::None {
            return Err(FboError::MissingAttachment);
        }

        if self.fbos.len() >= MAX_FBOS {
            return Err(FboError::RegistryFull { capacity: MAX_FBOS });
        }

        let handle = FboHandle(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.fbos.push((handle, spec));
        Ok(handle)
    }

    /// Looks up an FBO specification by its handle.
    pub fn get(&self, handle: FboHandle) -> Option<&FboSpec> {
        self.fbos
            .iter()
            .find(|(h, _)| *h == handle)
            .map(|(_, spec)| spec)
    }

    /// Looks up the first FBO handle matching `name`.
    pub fn find_by_name(&self, name: &str) -> Option<FboHandle> {
        self.fbos
            .iter()
            .find(|(_, spec)| spec.name == name)
            .map(|(h, _)| *h)
    }

    /// Returns the handles for the standard Q3 GL2 framebuffer set, if initialized.
    pub const fn standard(&self) -> Option<&StandardFbos> {
        self.standard.as_ref()
    }

    /// Returns the base viewport dimensions `(width, height)` passed to [`Self::init_standard_fbos`].
    pub const fn viewport_size(&self) -> (u32, u32) {
        (self.viewport_width, self.viewport_height)
    }

    /// Returns the number of allocated framebuffer objects in this registry.
    pub fn len(&self) -> usize {
        self.fbos.len()
    }

    /// Returns `true` if no framebuffer objects are allocated.
    pub fn is_empty(&self) -> bool {
        self.fbos.is_empty()
    }

    /// Iterates over all `(FboHandle, &FboSpec)` entries in allocation order.
    pub fn iter(&self) -> impl Iterator<Item = (FboHandle, &FboSpec)> {
        self.fbos.iter().map(|(h, spec)| (*h, spec))
    }

    /// Returns the total estimated VRAM usage in bytes across all registered FBOs.
    pub fn total_estimated_bytes(&self) -> u64 {
        self.fbos
            .iter()
            .map(|(_, spec)| spec.estimated_bytes())
            .sum()
    }

    /// Validates an [`FboBlitOp`] against registered FBO handles and OpenGL blit rules.
    ///
    /// # Errors
    ///
    /// Returns [`FboError::UnknownHandle`] if a referenced FBO handle does not exist, or
    /// [`FboError::InvalidBlit`] if the mask, filter, or MSAA resolve dimensions are invalid.
    pub fn validate_blit(&self, op: &FboBlitOp) -> Result<(), FboError> {
        if op.mask_bits == 0 || (op.mask_bits & !FBO_MASK_ALL) != 0 {
            return Err(FboError::InvalidBlit {
                reason: "mask_bits must be a non-empty subset of COLOR|DEPTH|STENCIL",
            });
        }

        let has_depth_or_stencil = (op.mask_bits & (FBO_MASK_DEPTH | FBO_MASK_STENCIL)) != 0;
        if op.linear_filter && has_depth_or_stencil {
            return Err(FboError::InvalidBlit {
                reason: "GL_LINEAR filtering is forbidden for depth or stencil blits",
            });
        }

        let src_spec = match op.src {
            Some(handle) => Some(self.get(handle).ok_or(FboError::UnknownHandle(handle))?),
            None => None,
        };
        let dst_spec = match op.dst {
            Some(handle) => Some(self.get(handle).ok_or(FboError::UnknownHandle(handle))?),
            None => None,
        };

        if let Some(src) = src_spec
            && src.is_multisampled()
        {
            if op.linear_filter {
                return Err(FboError::InvalidBlit {
                    reason: "MSAA resolve blit requires nearest filtering",
                });
            }
            let src_w = op.src_rect[2].saturating_sub(op.src_rect[0]).abs();
            let src_h = op.src_rect[3].saturating_sub(op.src_rect[1]).abs();
            let dst_w = op.dst_rect[2].saturating_sub(op.dst_rect[0]).abs();
            let dst_h = op.dst_rect[3].saturating_sub(op.dst_rect[1]).abs();
            if src_w != dst_w || src_h != dst_h {
                return Err(FboError::InvalidBlit {
                    reason: "MSAA resolve blit requires identical source and destination sizes",
                });
            }
        }

        if let Some(dst) = dst_spec
            && dst.is_multisampled()
            && src_spec.is_some_and(|s| s.msaa_samples != dst.msaa_samples)
        {
            return Err(FboError::InvalidBlit {
                reason: "destination FBO is multisampled with mismatched sample count",
            });
        }

        Ok(())
    }
}

// ============================================================================
// DSA GL State Cache (`code/renderergl2/tr_dsa.c`)
// ============================================================================

/// Outcome of a cached DSA bind call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindOutcome {
    /// Requested object was already bound; redundant GL call was skipped (cache hit).
    Redundant,
    /// Cached state changed; caller must issue the underlying GL bind call (cache miss).
    Rebound,
}

/// Target binding point for framebuffer operations (`GL_BindFramebuffer` in `tr_dsa.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FramebufferTarget {
    /// Both read and draw framebuffer (`GL_FRAMEBUFFER`).
    Both,
    /// Draw framebuffer target (`GL_DRAW_FRAMEBUFFER`).
    Draw,
    /// Read framebuffer target (`GL_READ_FRAMEBUFFER`).
    Read,
}

/// Hit/miss telemetry counters for [`DsaStateCache`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DsaCacheStats {
    /// Total redundant binds eliminated across all object categories.
    pub hits: u64,
    /// Total state changes requiring a GL bind call across all categories.
    pub misses: u64,
    /// Redundant framebuffer or renderbuffer binds eliminated.
    pub fbo_hits: u64,
    /// Actual framebuffer or renderbuffer binds issued.
    pub fbo_misses: u64,
    /// Redundant texture or texture-unit binds eliminated.
    pub texture_hits: u64,
    /// Actual texture or texture-unit binds issued.
    pub texture_misses: u64,
    /// Redundant shader program binds eliminated.
    pub program_hits: u64,
    /// Actual shader program binds issued.
    pub program_misses: u64,
    /// Redundant VAO/VBO/IBO binds eliminated.
    pub buffer_hits: u64,
    /// Actual VAO/VBO/IBO binds issued.
    pub buffer_misses: u64,
}

impl DsaCacheStats {
    /// Returns the total number of bind queries recorded (`hits + misses`).
    pub const fn total_binds(&self) -> u64 {
        self.hits.saturating_add(self.misses)
    }

    /// Returns the fraction of bind calls eliminated as redundant in `[0.0, 1.0]`.
    pub fn hit_rate(&self) -> f64 {
        let total = self.total_binds();
        if total == 0 {
            return 0.0;
        }
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "telemetry ratio only needs approximate floating-point precision"
        )]
        {
            (self.hits as f64) / (total as f64)
        }
    }
}

/// Direct State Access OpenGL bind cache (`glDsaState` in `tr_dsa.c`).
///
/// Tracks bound read/draw framebuffers, renderbuffer, active texture unit
/// (`0..32`), bound texture IDs per unit, active shader program, and bound
/// VAO/VBO/IBO handles, eliminating redundant state transitions and collecting
/// [`DsaCacheStats`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DsaStateCache {
    read_fbo: u32,
    draw_fbo: u32,
    renderbuffer: u32,
    active_texture_unit: u8,
    bound_textures: [u32; MAX_TEXTURE_UNITS],
    bound_program: u32,
    bound_vao: u32,
    bound_vbo: u32,
    bound_ibo: u32,
    stats: DsaCacheStats,
}

impl Default for DsaStateCache {
    fn default() -> Self {
        Self::new()
    }
}

impl DsaStateCache {
    /// Creates a fresh DSA state cache initialized to default OpenGL zero bindings.
    pub const fn new() -> Self {
        Self {
            read_fbo: 0,
            draw_fbo: 0,
            renderbuffer: 0,
            active_texture_unit: 0,
            bound_textures: [0; MAX_TEXTURE_UNITS],
            bound_program: 0,
            bound_vao: 0,
            bound_vbo: 0,
            bound_ibo: 0,
            stats: DsaCacheStats {
                hits: 0,
                misses: 0,
                fbo_hits: 0,
                fbo_misses: 0,
                texture_hits: 0,
                texture_misses: 0,
                program_hits: 0,
                program_misses: 0,
                buffer_hits: 0,
                buffer_misses: 0,
            },
        }
    }

    /// Binds a framebuffer ID to `target`, matching `GL_BindFramebuffer` in `tr_dsa.c`.
    pub fn bind_framebuffer(&mut self, target: FramebufferTarget, fbo_id: u32) -> BindOutcome {
        let changed = match target {
            FramebufferTarget::Both => {
                if self.draw_fbo == fbo_id && self.read_fbo == fbo_id {
                    false
                } else {
                    self.draw_fbo = fbo_id;
                    self.read_fbo = fbo_id;
                    true
                }
            }
            FramebufferTarget::Draw => {
                if self.draw_fbo == fbo_id {
                    false
                } else {
                    self.draw_fbo = fbo_id;
                    true
                }
            }
            FramebufferTarget::Read => {
                if self.read_fbo == fbo_id {
                    false
                } else {
                    self.read_fbo = fbo_id;
                    true
                }
            }
        };

        if changed {
            self.stats.misses = self.stats.misses.saturating_add(1);
            self.stats.fbo_misses = self.stats.fbo_misses.saturating_add(1);
            BindOutcome::Rebound
        } else {
            self.stats.hits = self.stats.hits.saturating_add(1);
            self.stats.fbo_hits = self.stats.fbo_hits.saturating_add(1);
            BindOutcome::Redundant
        }
    }

    /// Convenience wrapper around [`Self::bind_framebuffer`] accepting `Option<FboHandle>`.
    pub fn bind_fbo_handle(
        &mut self,
        target: FramebufferTarget,
        handle: Option<FboHandle>,
    ) -> BindOutcome {
        let id = handle.map_or(0, |h| h.0);
        self.bind_framebuffer(target, id)
    }

    /// Binds a renderbuffer ID (`GL_BindRenderbuffer` in `tr_dsa.c`).
    pub fn bind_renderbuffer(&mut self, renderbuffer_id: u32) -> BindOutcome {
        if self.renderbuffer == renderbuffer_id {
            self.stats.hits = self.stats.hits.saturating_add(1);
            self.stats.fbo_hits = self.stats.fbo_hits.saturating_add(1);
            BindOutcome::Redundant
        } else {
            self.renderbuffer = renderbuffer_id;
            self.stats.misses = self.stats.misses.saturating_add(1);
            self.stats.fbo_misses = self.stats.fbo_misses.saturating_add(1);
            BindOutcome::Rebound
        }
    }

    /// Selects the active texture unit (`0..32`), returning `None` if `unit >= 32`.
    pub fn set_active_texture_unit(&mut self, unit: u8) -> Option<BindOutcome> {
        if usize::from(unit) >= MAX_TEXTURE_UNITS {
            return None;
        }
        if self.active_texture_unit == unit {
            self.stats.hits = self.stats.hits.saturating_add(1);
            self.stats.texture_hits = self.stats.texture_hits.saturating_add(1);
            Some(BindOutcome::Redundant)
        } else {
            self.active_texture_unit = unit;
            self.stats.misses = self.stats.misses.saturating_add(1);
            self.stats.texture_misses = self.stats.texture_misses.saturating_add(1);
            Some(BindOutcome::Rebound)
        }
    }

    /// Binds `texture_id` on texture unit `unit` (`0..32`), matching `GL_BindMultiTexture` in `tr_dsa.c`.
    ///
    /// Returns `None` if `unit >= 32`.
    pub fn bind_texture(&mut self, unit: u8, texture_id: u32) -> Option<BindOutcome> {
        let idx = usize::from(unit);
        let slot = self.bound_textures.get_mut(idx)?;
        if *slot == texture_id {
            self.stats.hits = self.stats.hits.saturating_add(1);
            self.stats.texture_hits = self.stats.texture_hits.saturating_add(1);
            Some(BindOutcome::Redundant)
        } else {
            *slot = texture_id;
            self.active_texture_unit = unit;
            self.stats.misses = self.stats.misses.saturating_add(1);
            self.stats.texture_misses = self.stats.texture_misses.saturating_add(1);
            Some(BindOutcome::Rebound)
        }
    }

    /// Binds a shader program ID (`GL_UseProgram` in `tr_dsa.c`).
    pub fn bind_program(&mut self, program_id: u32) -> BindOutcome {
        if self.bound_program == program_id {
            self.stats.hits = self.stats.hits.saturating_add(1);
            self.stats.program_hits = self.stats.program_hits.saturating_add(1);
            BindOutcome::Redundant
        } else {
            self.bound_program = program_id;
            self.stats.misses = self.stats.misses.saturating_add(1);
            self.stats.program_misses = self.stats.program_misses.saturating_add(1);
            BindOutcome::Rebound
        }
    }

    /// Binds a Vertex Array Object (VAO) ID.
    pub fn bind_vao(&mut self, vao_id: u32) -> BindOutcome {
        if self.bound_vao == vao_id {
            self.stats.hits = self.stats.hits.saturating_add(1);
            self.stats.buffer_hits = self.stats.buffer_hits.saturating_add(1);
            BindOutcome::Redundant
        } else {
            self.bound_vao = vao_id;
            self.stats.misses = self.stats.misses.saturating_add(1);
            self.stats.buffer_misses = self.stats.buffer_misses.saturating_add(1);
            BindOutcome::Rebound
        }
    }

    /// Binds a Vertex Buffer Object (VBO) ID.
    pub fn bind_vbo(&mut self, vbo_id: u32) -> BindOutcome {
        if self.bound_vbo == vbo_id {
            self.stats.hits = self.stats.hits.saturating_add(1);
            self.stats.buffer_hits = self.stats.buffer_hits.saturating_add(1);
            BindOutcome::Redundant
        } else {
            self.bound_vbo = vbo_id;
            self.stats.misses = self.stats.misses.saturating_add(1);
            self.stats.buffer_misses = self.stats.buffer_misses.saturating_add(1);
            BindOutcome::Rebound
        }
    }

    /// Binds an Index Buffer Object (IBO / EBO) ID.
    pub fn bind_ibo(&mut self, ibo_id: u32) -> BindOutcome {
        if self.bound_ibo == ibo_id {
            self.stats.hits = self.stats.hits.saturating_add(1);
            self.stats.buffer_hits = self.stats.buffer_hits.saturating_add(1);
            BindOutcome::Redundant
        } else {
            self.bound_ibo = ibo_id;
            self.stats.misses = self.stats.misses.saturating_add(1);
            self.stats.buffer_misses = self.stats.buffer_misses.saturating_add(1);
            BindOutcome::Rebound
        }
    }

    /// Unbinds all texture units and resets active texture unit to `0` (`GL_BindNullTextures`).
    pub fn bind_null_textures(&mut self) {
        self.bound_textures = [0; MAX_TEXTURE_UNITS];
        self.active_texture_unit = 0;
    }

    /// Unbinds the current shader program (`GL_BindNullProgram`).
    pub const fn bind_null_program(&mut self) {
        self.bound_program = 0;
    }

    /// Unbinds read/draw framebuffers and renderbuffer (`GL_BindNullFramebuffers`).
    pub const fn bind_null_framebuffers(&mut self) {
        self.read_fbo = 0;
        self.draw_fbo = 0;
        self.renderbuffer = 0;
    }

    /// Resets all cached bindings back to `0` without clearing telemetry counters.
    pub fn reset_bindings(&mut self) {
        self.bind_null_framebuffers();
        self.bind_null_textures();
        self.bind_null_program();
        self.bound_vao = 0;
        self.bound_vbo = 0;
        self.bound_ibo = 0;
    }

    /// Clears hit/miss telemetry counters back to zero.
    pub const fn reset_stats(&mut self) {
        self.stats = DsaCacheStats {
            hits: 0,
            misses: 0,
            fbo_hits: 0,
            fbo_misses: 0,
            texture_hits: 0,
            texture_misses: 0,
            program_hits: 0,
            program_misses: 0,
            buffer_hits: 0,
            buffer_misses: 0,
        };
    }

    /// Returns the currently bound read framebuffer ID.
    pub const fn read_fbo(&self) -> u32 {
        self.read_fbo
    }

    /// Returns the currently bound draw framebuffer ID.
    pub const fn draw_fbo(&self) -> u32 {
        self.draw_fbo
    }

    /// Returns the currently bound renderbuffer ID.
    pub const fn renderbuffer(&self) -> u32 {
        self.renderbuffer
    }

    /// Returns the currently active texture unit (`0..32`).
    pub const fn active_texture_unit(&self) -> u8 {
        self.active_texture_unit
    }

    /// Returns the texture ID currently bound to `unit`, or `None` if `unit >= 32`.
    pub fn bound_texture(&self, unit: u8) -> Option<u32> {
        self.bound_textures.get(usize::from(unit)).copied()
    }

    /// Returns the currently bound shader program ID.
    pub const fn bound_program(&self) -> u32 {
        self.bound_program
    }

    /// Returns the currently bound VAO ID.
    pub const fn bound_vao(&self) -> u32 {
        self.bound_vao
    }

    /// Returns the currently bound VBO ID.
    pub const fn bound_vbo(&self) -> u32 {
        self.bound_vbo
    }

    /// Returns the currently bound IBO ID.
    pub const fn bound_ibo(&self) -> u32 {
        self.bound_ibo
    }

    /// Returns a snapshot of the cache hit/miss telemetry counters.
    pub const fn stats(&self) -> DsaCacheStats {
        self.stats
    }
}

// ============================================================================
// HDR & Post-Processing Pipeline (`code/renderergl2/tr_postprocess.c`)
// ============================================================================

/// Dynamic range mode for the GL2 renderer (`r_hdr`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HdrMode {
    /// Standard 8-bit normalized color buffers (`GL_RGBA8`).
    Ldr8Bit,
    /// 16-bit half-float high-dynamic-range color buffers (`GL_RGBA16F`).
    Hdr16F,
}

/// Screen-space ambient occlusion enable mode (`r_ssao`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SsaoMode {
    /// SSAO disabled.
    Disabled,
    /// SSAO enabled (depth-aware occlusion + separable horizontal/vertical depth blur).
    Enabled,
}

/// Volumetric sun rays (god rays) enable mode (`r_drawSunRays`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SunRaysMode {
    /// Sun rays disabled.
    Disabled,
    /// Sun rays enabled when the sun is in front of the camera.
    Enabled,
}

/// Depth-of-field bokeh blur enable mode (`RB_BokehBlur`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BokehMode {
    /// Bokeh blur disabled.
    Disabled,
    /// Bokeh depth-of-field blur enabled.
    Enabled,
}

/// Post-processing pipeline configuration matching Q3 GL2 `tr_postprocess.c` & `tr_init.c`.
#[derive(Debug, Clone, PartialEq)]
pub struct PostProcessConfig {
    /// Dynamic range rendering mode (`r_hdr`).
    pub hdr: HdrMode,
    /// Screen-space ambient occlusion mode (`r_ssao`).
    pub ssao: SsaoMode,
    /// Volumetric sun rays mode (`r_drawSunRays`).
    pub sun_rays: SunRaysMode,
    /// Depth-of-field bokeh blur mode.
    pub bokeh: BokehMode,
    /// Minimum log2 exposure EV clamp (`r_forceAutoExposureMin`, default `-2.0`).
    pub auto_exposure_min: f32,
    /// Maximum log2 exposure EV clamp (`r_forceAutoExposureMax`, default `2.0`).
    pub auto_exposure_max: f32,
    /// Linear tone-mapping curve parameters `[black_level, mid_gray_key, white_point]`
    /// (`u_ToneMinAvgMaxLinear`, defaults `[2^-8, 2^-2, 2^0]`).
    pub tone_min_avg_max_linear: [f32; 3],
    /// Depth-of-field focal distance in world units.
    pub dof_focus_dist: f32,
    /// Depth-of-field blur scale factor (`refdef.blurFactor`).
    pub dof_scale: f32,
}

impl Default for PostProcessConfig {
    fn default() -> Self {
        Self {
            hdr: HdrMode::Hdr16F,
            ssao: SsaoMode::Disabled,
            sun_rays: SunRaysMode::Disabled,
            bokeh: BokehMode::Disabled,
            auto_exposure_min: -2.0,
            auto_exposure_max: 2.0,
            tone_min_avg_max_linear: [1.0 / 256.0, 0.25, 1.0],
            dof_focus_dist: 256.0,
            dof_scale: 0.5,
        }
    }
}

/// Eye-adaptation state for HDR automatic exposure (`RB_ToneMap` in `tr_postprocess.c`).
///
/// Tracks smoothed scene log2 luminance and computes the clamped linear exposure
/// multiplier `key * 2^(-adapted_log_lum)` matching `tonemap_fp.glsl`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoExposureState {
    adapted_log_lum: f32,
    current_exposure: f32,
    adaptation_rate: f32,
}

impl Default for AutoExposureState {
    fn default() -> Self {
        Self {
            adapted_log_lum: 0.0,
            current_exposure: 0.25,
            adaptation_rate: DEFAULT_ADAPTATION_RATE,
        }
    }
}

impl AutoExposureState {
    /// Creates an auto-exposure state initialized to a specific scene luminance and adaptation speed.
    pub fn with_initial_luminance(initial_lum: f32, adaptation_rate: f32) -> Self {
        let safe_lum = if initial_lum.is_finite() {
            initial_lum.max(MIN_LUMINANCE)
        } else {
            1.0
        };
        let log_lum = safe_lum.log2().clamp(LOG_LUMINANCE_MIN, LOG_LUMINANCE_MAX);
        let rate = if adaptation_rate.is_finite() && adaptation_rate > 0.0 {
            adaptation_rate
        } else {
            DEFAULT_ADAPTATION_RATE
        };
        Self {
            adapted_log_lum: log_lum,
            current_exposure: 0.25 * (-log_lum).exp2(),
            adaptation_rate: rate,
        }
    }

    /// Advances smooth exponential eye adaptation toward `scene_avg_lum` over `dt_seconds`,
    /// clamping exposure to `[cfg.auto_exposure_min, cfg.auto_exposure_max]` EV stops and
    /// returning the updated linear exposure multiplier.
    pub fn update_exposure(
        &mut self,
        scene_avg_lum: f32,
        dt_seconds: f32,
        cfg: &PostProcessConfig,
    ) -> f32 {
        let min_ev = cfg.auto_exposure_min.min(cfg.auto_exposure_max);
        let max_ev = cfg.auto_exposure_min.max(cfg.auto_exposure_max);
        let key = if cfg.tone_min_avg_max_linear[1].is_finite() {
            cfg.tone_min_avg_max_linear[1].max(0.0)
        } else {
            0.25
        };

        let safe_lum = if scene_avg_lum.is_finite() {
            scene_avg_lum.max(MIN_LUMINANCE)
        } else {
            MIN_LUMINANCE
        };
        let target_log_lum = safe_lum
            .log2()
            .clamp(LOG_LUMINANCE_MIN, LOG_LUMINANCE_MAX)
            .clamp(-max_ev, -min_ev);

        let dt = if dt_seconds.is_finite() && dt_seconds > 0.0 {
            dt_seconds
        } else {
            0.0
        };
        let alpha = 1.0 - (-dt * self.adaptation_rate).exp();
        self.adapted_log_lum += (target_log_lum - self.adapted_log_lum) * alpha;
        self.adapted_log_lum = self.adapted_log_lum.clamp(-max_ev, -min_ev);

        let ev = (-self.adapted_log_lum).clamp(min_ev, max_ev);
        self.current_exposure = key * ev.exp2();
        self.current_exposure
    }

    /// Returns the current eye-adapted log2 luminance.
    pub const fn adapted_log_luminance(&self) -> f32 {
        self.adapted_log_lum
    }

    /// Returns the most recently computed linear exposure multiplier.
    pub const fn current_exposure(&self) -> f32 {
        self.current_exposure
    }

    /// Returns the exponential adaptation rate in `1 / seconds`.
    pub const fn adaptation_rate(&self) -> f32 {
        self.adaptation_rate
    }
}

/// Evaluates the raw Uncharted 2 / Q3 GL2 filmic tone-mapping curve (`FilmicTonemap` in `tonemap_fp.glsl`).
pub fn filmic_curve_scalar(x: f32) -> f32 {
    const SS: f32 = 0.22; // Shoulder strength
    const LS: f32 = 0.30; // Linear strength
    const LA: f32 = 0.10; // Linear angle
    const TS: f32 = 0.20; // Toe strength
    const TAN: f32 = 0.01; // Toe angle numerator
    const TAD: f32 = 0.30; // Toe angle denominator

    let v = if x.is_finite() && x > 0.0 { x } else { 0.0 };
    let num = v * (SS * v + LA * LS) + TS * TAN;
    let den = v * (SS * v + LS) + TS * TAD;
    (num / den) - (TAN / TAD)
}

/// Applies the Q3 GL2 / Uncharted 2 filmic tone-mapping curve to a linear HDR RGB triplet.
///
/// Matches `tonemap_vp.glsl` and `tonemap_fp.glsl`: scales each channel by `exposure`,
/// evaluates the shoulder/linear/toe rational curve, normalizes by `1 / FilmicTonemap(white_point)`,
/// and clamps the output to `[0.0, 1.0]`.
pub fn compute_filmic_tonemap(hdr_rgb: [f32; 3], exposure: f32, white_point: f32) -> [f32; 3] {
    let safe_exposure = if exposure.is_finite() && exposure > 0.0 {
        exposure
    } else {
        0.0
    };
    let safe_white = if white_point.is_finite() && white_point > 1.0e-4 {
        white_point
    } else {
        1.0e-4
    };
    let white_mapped = filmic_curve_scalar(safe_white);
    let inv_white = if white_mapped > 0.0 {
        1.0 / white_mapped
    } else {
        1.0
    };

    let map_channel = |c: f32| -> f32 {
        let scaled = if c.is_finite() && c > 0.0 {
            c * safe_exposure
        } else {
            0.0
        };
        (filmic_curve_scalar(scaled) * inv_white).clamp(0.0, 1.0)
    };

    [
        map_channel(hdr_rgb[0]),
        map_channel(hdr_rgb[1]),
        map_channel(hdr_rgb[2]),
    ]
}

/// Converts a single linear-light color channel in `[0.0, 1.0]` to sRGB (IEC 61966-2-1).
pub fn linear_to_srgb(linear: f32) -> f32 {
    if !linear.is_finite() || linear <= 0.0 {
        return 0.0;
    }
    if linear >= 1.0 {
        return 1.0;
    }
    if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

/// Converts a single sRGB color channel in `[0.0, 1.0]` to linear light (IEC 61966-2-1).
pub fn srgb_to_linear(srgb: f32) -> f32 {
    if !srgb.is_finite() || srgb <= 0.0 {
        return 0.0;
    }
    if srgb >= 1.0 {
        return 1.0;
    }
    if srgb <= 0.040_45 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

/// Computes the log-average linear luminance of an HDR RGB buffer, matching `calclevels4x_fp.glsl`.
///
/// Each pixel's luminance `dot(LUMINANCE_WEIGHTS, rgb)` is floored at `1e-6`, transformed
/// to `log2(lum)` clamped to `[-10.0, 10.0]`, averaged across all pixels, and converted
/// back to linear luminance via `exp2(mean_log_lum)`. Returns `0.0` for an empty slice.
pub fn compute_luminance_log_average(rgba_hdr: &[[f32; 3]]) -> f32 {
    if rgba_hdr.is_empty() {
        return 0.0;
    }

    let mut accum_log2 = 0.0_f64;
    let mut count = 0.0_f64;

    for pixel in rgba_hdr {
        let r = if pixel[0].is_finite() && pixel[0] > 0.0 {
            pixel[0]
        } else {
            0.0
        };
        let g = if pixel[1].is_finite() && pixel[1] > 0.0 {
            pixel[1]
        } else {
            0.0
        };
        let b = if pixel[2].is_finite() && pixel[2] > 0.0 {
            pixel[2]
        } else {
            0.0
        };
        let lum = (LUMINANCE_WEIGHTS[0] * r + LUMINANCE_WEIGHTS[1] * g + LUMINANCE_WEIGHTS[2] * b)
            .max(MIN_LUMINANCE);
        let log_lum = lum.log2().clamp(LOG_LUMINANCE_MIN, LOG_LUMINANCE_MAX);
        accum_log2 += f64::from(log_lum);
        count += 1.0_f64;
    }

    let mean_log = accum_log2 / count;
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "mean_log is clamped to [-10, 10], so exp2(mean_log) is in [2^-10, 2^10] and fits in f32"
    )]
    {
        mean_log.exp2() as f32
    }
}

/// Kind of pass in the deterministic GL2 post-processing graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PostProcessPassKind {
    /// Half-resolution screen-space ambient occlusion from scene depth (`ssao_fp.glsl`).
    Ssao,
    /// Horizontal depth-aware bilateral blur of the SSAO buffer (`depthblur_fp.glsl`).
    DepthBlurH,
    /// Vertical depth-aware bilateral blur of the SSAO buffer (`depthblur_fp.glsl`).
    DepthBlurV,
    /// Initial HDR log-luminance extraction and 4x downsample (`calclevels4x_fp.glsl`).
    CalcLevels4x,
    /// Exponential temporal blend from `targetLevels` into `calcLevels` (`RB_ToneMap`).
    AutoExposureUpdate,
    /// Volumetric radial sun rays pass (`RB_SunRays`).
    GodRays,
    /// Depth-of-field bokeh blur pass (`RB_BokehBlur` / `bokeh_fp.glsl`).
    BokehDof,
    /// Filmic HDR-to-LDR tone-mapping pass (`tonemap_fp.glsl`).
    ToneMap,
    /// Final blit from the active offscreen scene FBO to the default screen framebuffer.
    FinalBlit,
}

/// Single ordered pass in the GL2 post-processing execution graph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PostProcessPass {
    /// Post-processing shader/blit stage to run.
    pub kind: PostProcessPassKind,
    /// Primary input framebuffer (`None` for default framebuffer).
    pub src_fbo: Option<FboHandle>,
    /// Output framebuffer (`None` for default screen framebuffer).
    pub dst_fbo: Option<FboHandle>,
    /// Output viewport `[x, y, width, height]`.
    pub viewport: [i32; 4],
    /// Pass-specific uniform vector (`vec4`).
    pub uniforms: [f32; 4],
}

fn inv_dimension(size: u32) -> f32 {
    if size == 0 {
        return 0.0;
    }
    u16::try_from(size).map_or(0.0, |v| 1.0_f32 / f32::from(v))
}

fn dimension_to_i32(size: u32) -> i32 {
    i32::try_from(size).unwrap_or(i32::MAX)
}

fn push_ssao_passes(
    passes: &mut Vec<PostProcessPass>,
    std_fbos: &StandardFbos,
    width: u32,
    height: u32,
) {
    let half_width = (width / 2).max(1);
    let half_height = (height / 2).max(1);
    let half_vp = [
        0,
        0,
        dimension_to_i32(half_width),
        dimension_to_i32(half_height),
    ];
    let inv_half_w = inv_dimension(half_width);
    let inv_half_h = inv_dimension(half_height);

    passes.push(PostProcessPass {
        kind: PostProcessPassKind::Ssao,
        src_fbo: Some(std_fbos.render_depth),
        dst_fbo: Some(std_fbos.screen_ssao),
        viewport: half_vp,
        uniforms: [inv_half_w, inv_half_h, 0.0, 0.0],
    });
    passes.push(PostProcessPass {
        kind: PostProcessPassKind::DepthBlurH,
        src_fbo: Some(std_fbos.screen_ssao),
        dst_fbo: Some(std_fbos.quarter[0]),
        viewport: half_vp,
        uniforms: [inv_half_w, 0.0, 0.0, 0.0],
    });
    passes.push(PostProcessPass {
        kind: PostProcessPassKind::DepthBlurV,
        src_fbo: Some(std_fbos.quarter[0]),
        dst_fbo: Some(std_fbos.screen_ssao),
        viewport: half_vp,
        uniforms: [0.0, inv_half_h, 0.0, 0.0],
    });
}

fn push_hdr_tonemap_passes(
    passes: &mut Vec<PostProcessPass>,
    std_fbos: &StandardFbos,
    active_fbo: Option<FboHandle>,
    cfg: &PostProcessConfig,
    exposure: f32,
    full_vp: [i32; 4],
    inv_full: [f32; 2],
) -> FboHandle {
    let scratch_dim = dimension_to_i32(SCRATCH_FBO_SIZE);
    let scratch_vp = [0, 0, scratch_dim, scratch_dim];

    passes.push(PostProcessPass {
        kind: PostProcessPassKind::CalcLevels4x,
        src_fbo: active_fbo,
        dst_fbo: Some(std_fbos.texture_scratch[0]),
        viewport: scratch_vp,
        uniforms: [
            inv_full[0],
            inv_full[1],
            cfg.auto_exposure_min,
            cfg.auto_exposure_max,
        ],
    });
    passes.push(PostProcessPass {
        kind: PostProcessPassKind::AutoExposureUpdate,
        src_fbo: Some(std_fbos.target_levels),
        dst_fbo: Some(std_fbos.calc_levels),
        viewport: [0, 0, 1, 1],
        uniforms: [
            exposure,
            cfg.auto_exposure_min,
            cfg.auto_exposure_max,
            DEFAULT_AUTO_EXPOSURE_BLEND,
        ],
    });
    passes.push(PostProcessPass {
        kind: PostProcessPassKind::ToneMap,
        src_fbo: active_fbo,
        dst_fbo: Some(std_fbos.screen_scratch),
        viewport: full_vp,
        uniforms: [
            exposure,
            cfg.tone_min_avg_max_linear[0],
            cfg.tone_min_avg_max_linear[1],
            cfg.tone_min_avg_max_linear[2],
        ],
    });

    std_fbos.screen_scratch
}

/// Plans the deterministic ordered GL2 post-processing pass graph for a frame
/// (`RB_PostProcess` in `tr_backend.c` and `tr_postprocess.c`).
///
/// Execution order when all features are enabled:
/// 1. `Ssao` -> `DepthBlurH` -> `DepthBlurV` (when [`SsaoMode::Enabled`])
/// 2. `CalcLevels4x` -> `AutoExposureUpdate` -> `ToneMap` (when [`HdrMode::Hdr16F`])
/// 3. `GodRays` (when [`SunRaysMode::Enabled`] and `sun_screen_pos` is `Some` with finite UV coords)
/// 4. `BokehDof` (when [`BokehMode::Enabled`] and `cfg.dof_scale > 0.0`)
/// 5. `FinalBlit` to default framebuffer `None` (whenever scene rendering used an offscreen FBO)
pub fn plan_postprocess_frame(
    registry: &FboRegistry,
    cfg: &PostProcessConfig,
    exposure: f32,
    sun_screen_pos: Option<[f32; 2]>,
) -> Vec<PostProcessPass> {
    let Some(std_fbos) = registry.standard() else {
        return Vec::new();
    };
    let (width, height) = registry.viewport_size();
    if width == 0 || height == 0 {
        return Vec::new();
    }

    let full_vp = [0, 0, dimension_to_i32(width), dimension_to_i32(height)];
    let inv_full = [inv_dimension(width), inv_dimension(height)];

    let mut passes = Vec::with_capacity(9);
    let mut active_fbo = std_fbos.msaa_resolve.or(std_fbos.render);

    if cfg.ssao == SsaoMode::Enabled {
        push_ssao_passes(&mut passes, std_fbos, width, height);
    }

    if cfg.hdr == HdrMode::Hdr16F {
        active_fbo = Some(push_hdr_tonemap_passes(
            &mut passes,
            std_fbos,
            active_fbo,
            cfg,
            exposure,
            full_vp,
            inv_full,
        ));
    }

    if cfg.sun_rays == SunRaysMode::Enabled
        && let Some([sun_u, sun_v]) = sun_screen_pos
        && sun_u.is_finite()
        && sun_v.is_finite()
    {
        passes.push(PostProcessPass {
            kind: PostProcessPassKind::GodRays,
            src_fbo: Some(std_fbos.sun_rays),
            dst_fbo: active_fbo,
            viewport: full_vp,
            uniforms: [sun_u, sun_v, SUN_RAYS_RADIAL_ALPHA, SUN_RAYS_STRETCH_ADD],
        });
    }

    if cfg.bokeh == BokehMode::Enabled && cfg.dof_scale.is_finite() && cfg.dof_scale > 0.0 {
        passes.push(PostProcessPass {
            kind: PostProcessPassKind::BokehDof,
            src_fbo: active_fbo,
            dst_fbo: active_fbo,
            viewport: full_vp,
            uniforms: [cfg.dof_focus_dist, cfg.dof_scale, inv_full[0], inv_full[1]],
        });
    }

    if let Some(src) = active_fbo {
        passes.push(PostProcessPass {
            kind: PostProcessPassKind::FinalBlit,
            src_fbo: Some(src),
            dst_fbo: None,
            viewport: full_vp,
            uniforms: [1.0, 1.0, 1.0, 1.0],
        });
    }

    passes
}
