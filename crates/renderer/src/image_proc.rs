//! CPU texture processing, color mappings, builtin procedural images, and
//! image loading (`code/renderergl1/tr_image.c`).

use std::fmt;

use ioq3_qcommon::files::FileSystem;
use ioq3_qcommon::pak::{AssetError, PakSet};

/// Width of the builtin `*default` and `*dlight` textures (`DEFAULT_SIZE` / `DLIGHT_SIZE`).
pub const BUILTIN_IMAGE_SIZE: u32 = 16;

/// Width of the builtin `*white` texture.
pub const WHITE_IMAGE_SIZE: u32 = 8;

/// Width of the builtin `*fog` texture (`FOG_S`).
pub const FOG_S: u32 = 256;

/// Height of the builtin `*fog` texture (`FOG_T`).
pub const FOG_T: u32 = 32;

/// Number of entries in the fog lookup table (`FOG_TABLE_SIZE`).
const FOG_TABLE_SIZE: usize = 256;

/// Supported Quake III image extensions in fallback order.
const Q3_IMAGE_EXTENSIONS: [&str; 4] = [".tga", ".jpg", ".png", ".jpeg"];

/// Raw 32-bit RGBA image buffer.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RgbaImageData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RgbaImageData {
    /// Construct a validated RGBA image buffer, returning `None` if the byte
    /// length does not equal `width * height * 4`.
    #[must_use]
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        if rgba.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            rgba,
        })
    }

    /// Return the RGBA pixel at `(x, y)`, or `None` if out of bounds.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = usize::try_from(y)
            .ok()?
            .checked_mul(usize::try_from(self.width).ok()?)?
            .checked_add(usize::try_from(x).ok()?)?
            .checked_mul(4)?;
        let slice = self.rgba.get(idx..idx + 4)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }
}

/// Error returned when loading or decoding an image from pak/filesystem.
#[derive(Debug)]
pub enum ImageLoadError {
    Asset(AssetError),
    Decode(image::ImageError),
}

impl fmt::Display for ImageLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asset(err) => write!(f, "asset error: {err}"),
            Self::Decode(err) => write!(f, "image decode error: {err}"),
        }
    }
}

impl std::error::Error for ImageLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Asset(err) => Some(err),
            Self::Decode(err) => Some(err),
        }
    }
}

impl From<AssetError> for ImageLoadError {
    fn from(err: AssetError) -> Self {
        Self::Asset(err)
    }
}

impl From<image::ImageError> for ImageLoadError {
    fn from(err: image::ImageError) -> Self {
        Self::Decode(err)
    }
}

/// Resample an RGBA texture using Quake III's 2x2 bilinear box filter
/// (`ResampleTexture` in `tr_image.c`).
#[must_use]
pub fn resample_texture(
    img: &RgbaImageData,
    in_width: u32,
    in_height: u32,
    out_width: u32,
    out_height: u32,
) -> RgbaImageData {
    if in_width == 0 || in_height == 0 || out_width == 0 || out_height == 0 {
        return RgbaImageData {
            width: out_width,
            height: out_height,
            rgba: Vec::new(),
        };
    }

    let in_w = usize::try_from(in_width).unwrap_or(0);
    let in_h = usize::try_from(in_height).unwrap_or(0);
    let out_w = usize::try_from(out_width).unwrap_or(0);
    let out_h = usize::try_from(out_height).unwrap_or(0);
    let required_bytes = in_w.saturating_mul(in_h).saturating_mul(4);
    if img.rgba.len() < required_bytes {
        return RgbaImageData {
            width: out_width,
            height: out_height,
            rgba: vec![0; out_w.saturating_mul(out_h).saturating_mul(4)],
        };
    }

    let frac_step = (u64::from(in_width) * 0x10000) / u64::from(out_width);

    let mut p1 = Vec::with_capacity(out_w);
    let mut frac = frac_step >> 2;
    for _ in 0..out_w {
        let col = usize::try_from(frac >> 16).unwrap_or(0).min(in_w - 1);
        p1.push(col * 4);
        frac = frac.saturating_add(frac_step);
    }

    let mut p2 = Vec::with_capacity(out_w);
    frac = 3 * (frac_step >> 2);
    for _ in 0..out_w {
        let col = usize::try_from(frac >> 16).unwrap_or(0).min(in_w - 1);
        p2.push(col * 4);
        frac = frac.saturating_add(frac_step);
    }

    let mut out = vec![0_u8; out_w.saturating_mul(out_h).saturating_mul(4)];
    let in_h_u64 = u64::from(in_height);
    let denom = 4 * u64::from(out_height);

    for i in 0..out_h {
        let i_u64 = u64::try_from(i).unwrap_or(0);
        let y1 = usize::try_from(((i_u64 * 4 + 1) * in_h_u64) / denom)
            .unwrap_or(0)
            .min(in_h - 1);
        let y2 = usize::try_from(((i_u64 * 4 + 3) * in_h_u64) / denom)
            .unwrap_or(0)
            .min(in_h - 1);

        let row1_off = y1 * in_w * 4;
        let row2_off = y2 * in_w * 4;
        let out_row_off = i * out_w * 4;

        for j in 0..out_w {
            let x1 = p1[j];
            let x2 = p2[j];
            let dst = out_row_off + j * 4;
            for c in 0..4 {
                let sum = u16::from(img.rgba[row1_off + x1 + c])
                    + u16::from(img.rgba[row1_off + x2 + c])
                    + u16::from(img.rgba[row2_off + x1 + c])
                    + u16::from(img.rgba[row2_off + x2 + c]);
                out[dst + c] = u8::try_from(sum >> 2).unwrap_or(255);
            }
        }
    }

    RgbaImageData {
        width: out_width,
        height: out_height,
        rgba: out,
    }
}

/// Downsample an RGBA image by half in each dimension using a 2x2 box filter
/// (`R_MipMap` in `tr_image.c`).
#[must_use]
pub fn mip_map(img: &RgbaImageData) -> RgbaImageData {
    if img.width == 0 || img.height == 0 {
        return img.clone();
    }
    if img.width == 1 && img.height == 1 {
        return img.clone();
    }

    let in_w = usize::try_from(img.width).unwrap_or(0);
    let in_h = usize::try_from(img.height).unwrap_or(0);
    if img.rgba.len() < in_w.saturating_mul(in_h).saturating_mul(4) {
        return img.clone();
    }

    let half_w = img.width >> 1;
    let half_h = img.height >> 1;

    if half_w == 0 || half_h == 0 {
        let out_w = half_w.max(1);
        let out_h = half_h.max(1);
        let count = usize::try_from(half_w + half_h).unwrap_or(0);
        let mut out = vec![0_u8; count * 4];
        for i in 0..count {
            let src = i * 8;
            let dst = i * 4;
            for c in 0..4 {
                let sum = u16::from(img.rgba[src + c]) + u16::from(img.rgba[src + 4 + c]);
                out[dst + c] = u8::try_from(sum >> 1).unwrap_or(255);
            }
        }
        return RgbaImageData {
            width: out_w,
            height: out_h,
            rgba: out,
        };
    }

    let out_w = usize::try_from(half_w).unwrap_or(0);
    let out_h = usize::try_from(half_h).unwrap_or(0);
    let row_bytes = in_w * 4;
    let mut out = vec![0_u8; out_w * out_h * 4];

    for y in 0..out_h {
        let row0 = (y * 2) * row_bytes;
        let row1 = row0 + row_bytes;
        let dst_row = y * out_w * 4;
        for x in 0..out_w {
            let col0 = x * 8;
            let col1 = col0 + 4;
            let dst = dst_row + x * 4;
            for c in 0..4 {
                let sum = u16::from(img.rgba[row0 + col0 + c])
                    + u16::from(img.rgba[row0 + col1 + c])
                    + u16::from(img.rgba[row1 + col0 + c])
                    + u16::from(img.rgba[row1 + col1 + c]);
                out[dst + c] = u8::try_from(sum >> 2).unwrap_or(255);
            }
        }
    }

    RgbaImageData {
        width: half_w,
        height: half_h,
        rgba: out,
    }
}

/// Generate a complete mipmap chain starting at `img` down to `1x1`.
#[must_use]
pub fn build_mip_chain(img: &RgbaImageData) -> Vec<RgbaImageData> {
    if img.width == 0 || img.height == 0 {
        return Vec::new();
    }
    let mut chain = vec![img.clone()];
    while let Some(last) = chain.last() {
        if last.width <= 1 && last.height <= 1 {
            break;
        }
        let next = mip_map(last);
        if next.width == last.width && next.height == last.height {
            break;
        }
        chain.push(next);
    }
    chain
}

/// Mode for [`ColorMapping::light_scale_with_mode`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LightScaleMode {
    GammaOnly,
    IntensityOnly,
    IntensityAndGamma,
}

/// Gamma and overbright lookup tables (`R_SetColorMappings`, `R_LightScaleTexture`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ColorMapping {
    pub gamma_table: [u8; 256],
    pub overbright_bits: u8,
}

impl Default for ColorMapping {
    fn default() -> Self {
        Self::new(1.0, 0)
    }
}

impl ColorMapping {
    /// Build a gamma/overbright lookup table (`R_SetColorMappings`).
    ///
    /// `gamma` is clamped to `[0.5, 3.0]` and `overbright_bits` is clamped to `0..=2`.
    #[must_use]
    pub fn new(gamma: f32, overbright_bits: u8) -> Self {
        let g = gamma.clamp(0.5, 3.0);
        let shift = overbright_bits.min(2);
        let mut gamma_table = [0_u8; 256];

        for (i, slot) in gamma_table.iter_mut().enumerate() {
            let i_u16 = u16::try_from(i).unwrap_or(255);
            let base = if (g - 1.0).abs() < f32::EPSILON {
                i32::from(i_u16)
            } else {
                let normalized = f32::from(i_u16) / 255.0;
                let val = 255.0 * normalized.powf(1.0 / g) + 0.5;
                f32_to_i32_trunc(val)
            };
            let shifted = (base << shift).clamp(0, 255);
            *slot = u8::try_from(shifted).unwrap_or(255);
        }

        Self {
            gamma_table,
            overbright_bits: shift,
        }
    }

    /// Apply `gamma_table` to the RGB channels of `img`, leaving alpha unchanged
    /// (`R_LightScaleTexture` with `only_gamma = qtrue`).
    pub fn light_scale_texture(&self, img: &mut RgbaImageData) {
        for pixel in img.rgba.as_chunks_mut::<4>().0 {
            pixel[0] = self.gamma_table[usize::from(pixel[0])];
            pixel[1] = self.gamma_table[usize::from(pixel[1])];
            pixel[2] = self.gamma_table[usize::from(pixel[2])];
        }
    }

    /// Apply gamma and/or intensity scaling to the RGB channels of `img`.
    pub fn light_scale_with_mode(
        &self,
        img: &mut RgbaImageData,
        intensity_table: &[u8; 256],
        mode: LightScaleMode,
    ) {
        match mode {
            LightScaleMode::GammaOnly => self.light_scale_texture(img),
            LightScaleMode::IntensityOnly => {
                for pixel in img.rgba.as_chunks_mut::<4>().0 {
                    pixel[0] = intensity_table[usize::from(pixel[0])];
                    pixel[1] = intensity_table[usize::from(pixel[1])];
                    pixel[2] = intensity_table[usize::from(pixel[2])];
                }
            }
            LightScaleMode::IntensityAndGamma => {
                for pixel in img.rgba.as_chunks_mut::<4>().0 {
                    pixel[0] =
                        self.gamma_table[usize::from(intensity_table[usize::from(pixel[0])])];
                    pixel[1] =
                        self.gamma_table[usize::from(intensity_table[usize::from(pixel[1])])];
                    pixel[2] =
                        self.gamma_table[usize::from(intensity_table[usize::from(pixel[2])])];
                }
            }
        }
    }
}

/// Build an intensity lookup table (`s_intensitytable` in `R_SetColorMappings`).
///
/// Values of `intensity` below `1.0` are clamped to `1.0`.
#[must_use]
pub fn build_intensity_table(intensity: f32) -> [u8; 256] {
    let clamped = intensity.max(1.0);
    let mut table = [0_u8; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let i_u16 = u16::try_from(i).unwrap_or(255);
        let scaled = f32_to_i32_trunc(f32::from(i_u16) * clamped).clamp(0, 255);
        *slot = u8::try_from(scaled).unwrap_or(255);
    }
    table
}

/// Create the builtin `*white` 8x8 solid white image (`R_CreateBuiltinImages`).
#[must_use]
pub fn create_white_image() -> RgbaImageData {
    let byte_count = usize::try_from(WHITE_IMAGE_SIZE * WHITE_IMAGE_SIZE * 4).unwrap_or(0);
    RgbaImageData {
        width: WHITE_IMAGE_SIZE,
        height: WHITE_IMAGE_SIZE,
        rgba: vec![255; byte_count],
    }
}

/// Create the builtin `*default` 16x16 dark gray box with white border
/// (`R_CreateDefaultImage`).
#[must_use]
pub fn create_default_image() -> RgbaImageData {
    let size = usize::try_from(BUILTIN_IMAGE_SIZE).unwrap_or(16);
    let mut rgba = vec![32_u8; size * size * 4];

    for x in 0..size {
        let top = x * 4;
        let bottom = ((size - 1) * size + x) * 4;
        let left = (x * size) * 4;
        let right = (x * size + (size - 1)) * 4;
        for offset in [top, bottom, left, right] {
            rgba[offset] = 255;
            rgba[offset + 1] = 255;
            rgba[offset + 2] = 255;
            rgba[offset + 3] = 255;
        }
    }

    RgbaImageData {
        width: BUILTIN_IMAGE_SIZE,
        height: BUILTIN_IMAGE_SIZE,
        rgba,
    }
}

/// Create the builtin `*dlight` 16x16 inverse-square falloff image
/// (`R_CreateDlightImage`).
#[must_use]
pub fn create_dlight_image() -> RgbaImageData {
    let size = usize::try_from(BUILTIN_IMAGE_SIZE).unwrap_or(16);
    let mut rgba = vec![0_u8; size * size * 4];
    let half = 7.5_f32;

    for y in 0..size {
        let dy = half - f32::from(u16::try_from(y).unwrap_or(0));
        for x in 0..size {
            let dx = half - f32::from(u16::try_from(x).unwrap_or(0));
            let dist_sq = dx * dx + dy * dy;
            let raw = f32_to_i32_trunc(4000.0 / dist_sq);
            let b = if raw > 255 {
                255_u8
            } else if raw < 75 {
                0_u8
            } else {
                u8::try_from(raw).unwrap_or(0)
            };
            let idx = (y * size + x) * 4;
            rgba[idx] = b;
            rgba[idx + 1] = b;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    RgbaImageData {
        width: BUILTIN_IMAGE_SIZE,
        height: BUILTIN_IMAGE_SIZE,
        rgba,
    }
}

/// Compute the Quake III fog lookup table (`R_InitFogTable`).
fn build_fog_table() -> [f32; FOG_TABLE_SIZE] {
    let mut table = [0.0_f32; FOG_TABLE_SIZE];
    let denom = f32::from(u16::try_from(FOG_TABLE_SIZE - 1).unwrap_or(255));
    for (i, slot) in table.iter_mut().enumerate() {
        let frac = f32::from(u16::try_from(i).unwrap_or(0)) / denom;
        *slot = frac.powf(0.5);
    }
    table
}

/// Compute the fog density factor at normalized `(s, t)` (`R_FogFactor`).
fn fog_factor(fog_table: &[f32; FOG_TABLE_SIZE], mut s: f32, t: f32) -> f32 {
    s -= 1.0 / 512.0;
    if s < 0.0 || t < 1.0 / 32.0 {
        return 0.0;
    }
    if t < 31.0 / 32.0 {
        s *= (t - 1.0 / 32.0) / (30.0 / 32.0);
    }
    s *= 8.0;
    if s > 1.0 {
        s = 1.0;
    }
    let idx = usize::try_from(f32_to_i32_trunc(s * 255.0).clamp(0, 255)).unwrap_or(0);
    fog_table[idx]
}

/// Create the builtin `*fog` 256x32 image (`R_CreateFogImage`).
#[must_use]
pub fn create_fog_image() -> RgbaImageData {
    let fog_table = build_fog_table();
    let width = usize::try_from(FOG_S).unwrap_or(256);
    let height = usize::try_from(FOG_T).unwrap_or(32);
    let mut rgba = vec![0_u8; width * height * 4];

    for y in 0..height {
        let t = (f32::from(u16::try_from(y).unwrap_or(0)) + 0.5) / 32.0;
        for x in 0..width {
            let s = (f32::from(u16::try_from(x).unwrap_or(0)) + 0.5) / 256.0;
            let d = fog_factor(&fog_table, s, t);
            let alpha = u8::try_from(f32_to_i32_trunc(255.0 * d).clamp(0, 255)).unwrap_or(0);
            let idx = (y * width + x) * 4;
            rgba[idx] = 255;
            rgba[idx + 1] = 255;
            rgba[idx + 2] = 255;
            rgba[idx + 3] = alpha;
        }
    }

    RgbaImageData {
        width: FOG_S,
        height: FOG_T,
        rgba,
    }
}

/// Load and decode an image from a [`PakSet`] using Quake III's extension
/// fallback (`.tga`, `.jpg`, `.png`, `.jpeg`).
///
/// # Errors
///
/// Returns [`ImageLoadError::Asset`] on archive read/decompression errors or
/// [`ImageLoadError::Decode`] if the image bytes cannot be decoded.
pub fn load_image_from_pak(
    paks: &PakSet,
    name: &str,
) -> Result<Option<RgbaImageData>, ImageLoadError> {
    let Some(bytes) = paks.load_texture(name)? else {
        return Ok(None);
    };
    decode_rgba_image(&bytes).map(Some)
}

/// Load and decode an image from a [`FileSystem`] using Quake III's extension
/// fallback (`.tga`, `.jpg`, `.png`, `.jpeg`).
///
/// # Errors
///
/// Returns [`ImageLoadError::Asset`] on filesystem read/decompression errors or
/// [`ImageLoadError::Decode`] if the image bytes cannot be decoded.
pub fn load_image_from_fs(
    fs: &FileSystem,
    name: &str,
) -> Result<Option<RgbaImageData>, ImageLoadError> {
    let lower = name.to_ascii_lowercase();
    let has_ext = Q3_IMAGE_EXTENSIONS.iter().any(|ext| lower.ends_with(ext));

    let mut base = name;
    if has_ext {
        if let Some(bytes) = fs.read_file(name)? {
            return decode_rgba_image(&bytes).map(Some);
        }
        if let Some(dot) = name.rfind('.') {
            base = &name[..dot];
        }
    }

    for ext in Q3_IMAGE_EXTENSIONS {
        let candidate = format!("{base}{ext}");
        if let Some(bytes) = fs.read_file(&candidate)? {
            return decode_rgba_image(&bytes).map(Some);
        }
    }

    Ok(None)
}

/// Decode raw `.tga`, `.jpg`, `.jpeg`, or `.png` image bytes into [`RgbaImageData`].
///
/// # Errors
///
/// Returns [`ImageLoadError::Decode`] if the bytes cannot be decoded.
pub fn decode_rgba_image(bytes: &[u8]) -> Result<RgbaImageData, ImageLoadError> {
    let format = image::guess_format(bytes).unwrap_or(image::ImageFormat::Tga);
    let dynamic = image::load_from_memory_with_format(bytes, format)?;
    let rgba8 = dynamic.to_rgba8();
    let (width, height) = rgba8.dimensions();
    Ok(RgbaImageData {
        width,
        height,
        rgba: rgba8.into_raw(),
    })
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C (int)float truncation for finite non-negative pixel/LUT values"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    value as i32
}
