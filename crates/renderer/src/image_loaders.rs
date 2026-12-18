//! Native Quake III Arena image decoders (`TGA`, `BMP`, `PCX`) and OpenGL texture
//! resampling / mipmap pyramid generation (`code/renderercommon/tr_image_*.c`,
//! `code/renderergl1/tr_image.c`).
//!
//! This module implements dependency-free decoders for Quake III's three classic
//! uncompressed/RLE image formats along with the CPU-side upload preparation
//! pipeline from `Upload32`:
//!
//! - [`decode_tga`]: uncompressed and RLE true-color / grayscale Targa images
//!   (types `2`, `3`, `10`, `11`; `8`/`16`/`24`/`32`-bit pixel depths; ID field
//!   skip; top-down vs bottom-up origin handling).
//! - [`decode_bmp`]: Windows `BITMAPINFOHEADER` bitmaps (`8`-bit paletted,
//!   `16`-bit `RGB555`, `24`-bit `BGR`, `32`-bit `BGRA`; bottom-up positive and
//!   top-down negative heights; 4-byte row stride padding).
//! - [`decode_pcx`]: version-5 8-bit RLE PCX images with trailing 256-color VGA
//!   palettes (`0x0c` marker + 768 bytes).
//! - [`next_power_of_two`], [`compute_upload_dimensions`], [`resample_rgba`],
//!   [`mipmap_box_2x2`], [`mipmap_4x4`], [`blend_over_texture`], and
//!   [`build_mipmap_chain`]: power-of-two sizing, `r_picmip` / `max_tex_size`
//!   clamping, bilinear resampling, `2x2` box and alpha-aware `4x4` mipmap
//!   kernels, and `r_colorMipLevels` debug tinting.

use std::fmt;

use crate::image_proc::RgbaImageData;

/// Fixed byte length of a standard TGA file header (`TargaHeader` in `tr_image_tga.c`).
const TGA_HEADER_LEN: usize = 18;

/// TGA image type byte for uncompressed true-color (`RGB`/`RGBA`) images.
const TGA_TYPE_UNCOMPRESSED_RGB: u8 = 2;

/// TGA image type byte for uncompressed grayscale images.
const TGA_TYPE_UNCOMPRESSED_GRAY: u8 = 3;

/// TGA image type byte for run-length encoded true-color (`RGB`/`RGBA`) images.
const TGA_TYPE_RLE_RGB: u8 = 10;

/// TGA image type byte for run-length encoded grayscale images.
const TGA_TYPE_RLE_GRAY: u8 = 11;

/// TGA descriptor bit indicating right-to-left horizontal pixel order (`bit 4`).
const TGA_ORIGIN_RIGHT_MASK: u8 = 0x10;

/// TGA descriptor bit indicating top-to-bottom vertical pixel order (`bit 5`).
const TGA_ORIGIN_TOP_MASK: u8 = 0x20;

/// Minimum byte length of a Windows `BITMAPFILEHEADER` (14) + `BITMAPINFOHEADER` (40).
const BMP_MIN_HEADER_LEN: usize = 54;

/// Byte length of the leading Windows `BITMAPFILEHEADER`.
const BMP_FILE_HEADER_LEN: usize = 14;

/// Minimum byte length of a Windows `BITMAPINFOHEADER`.
const BMP_MIN_DIB_HEADER_LEN: u32 = 40;

/// Fixed byte length of a PCX header (`sizeof(pcx_t)` in `tr_image_pcx.c`).
const PCX_HEADER_LEN: usize = 128;

/// PCX manufacturer magic byte (`ZSoft`).
const PCX_MANUFACTURER_ZSOFT: u8 = 0x0a;

/// PCX format version required for 256-color VGA palettes.
const PCX_VERSION_VGA: u8 = 5;

/// PCX encoding byte indicating RLE compression.
const PCX_ENCODING_RLE: u8 = 1;

/// PCX RLE count prefix mask: bytes `>= 0xc0` encode a 6-bit repeat count.
const PCX_RLE_FLAG_MASK: u8 = 0xc0;

/// PCX trailing VGA palette marker byte (`0x0c` followed by 768 RGB bytes).
const PCX_PALETTE_MARKER: u8 = 0x0c;

/// Byte length of a 256-entry RGB VGA palette (`256 * 3`).
const PCX_PALETTE_BYTES: usize = 768;

/// Byte length of the PCX palette marker plus 768-byte RGB table.
const PCX_PALETTE_TRAILER_LEN: usize = 1 + PCX_PALETTE_BYTES;

/// Upper bound on decoded RGBA byte buffers matching Q3A's `0x7FFFFFFF` cap in
/// `R_LoadTGA` and `R_LoadBMP` so malformed headers cannot trigger unbounded allocations.
const MAX_DECODED_RGBA_BYTES: usize = 0x7fff_ffff;

/// Separable `4x4` mipmap filter weights (`[1, 2, 2, 1] x [1, 2, 2, 1]` from `R_MipMap2`).
const KERNEL_4X4_WEIGHTS: [[u32; 4]; 4] = [[1, 2, 2, 1], [2, 4, 4, 2], [2, 4, 4, 2], [1, 2, 2, 1]];

/// Sum of all 16 entries in [`KERNEL_4X4_WEIGHTS`] (`6 * 6 = 36`).
const KERNEL_4X4_WEIGHT_SUM: u32 = 36;

/// Debug tint palette applied to mip levels when `r_colorMipLevels` is enabled
/// (`mipBlendColors` in `code/renderergl1/tr_image.c`).
///
/// Level `0` is untinted; levels `1..=15` cycle through red, green, and blue
/// with blend alpha `128`.
pub const MIP_BLEND_COLORS: [[u8; 4]; 16] = [
    [0, 0, 0, 0],
    [255, 0, 0, 128],
    [0, 255, 0, 128],
    [0, 0, 255, 128],
    [255, 0, 0, 128],
    [0, 255, 0, 128],
    [0, 0, 255, 128],
    [255, 0, 0, 128],
    [0, 255, 0, 128],
    [0, 0, 255, 128],
    [255, 0, 0, 128],
    [0, 255, 0, 128],
    [0, 0, 255, 128],
    [255, 0, 0, 128],
    [0, 255, 0, 128],
    [0, 0, 255, 128],
];

/// Error returned by the native [`decode_tga`], [`decode_bmp`], and [`decode_pcx`]
/// image decoders.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ImageDecodeError {
    /// Input ended before the header, color table, or expected pixel data completed.
    Truncated,
    /// Magic signature, header length, pixel data offset, or palette marker is invalid.
    InvalidHeader,
    /// Image uses an unsupported color map, compression mode, type code, or bit depth.
    UnsupportedFormat,
    /// Image width or height is zero, inverted, or overflows the decoded RGBA buffer limit.
    InvalidDimensions,
    /// Run-length encoded stream attempted to emit pixels past the end of the image buffer.
    RleOverflow,
}

impl fmt::Display for ImageDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("image input is truncated"),
            Self::InvalidHeader => f.write_str("invalid image header"),
            Self::UnsupportedFormat => f.write_str("unsupported image format"),
            Self::InvalidDimensions => f.write_str("invalid image dimensions"),
            Self::RleOverflow => f.write_str("RLE stream overflowed image buffer"),
        }
    }
}

impl std::error::Error for ImageDecodeError {}

/// Decoded 32-bit `RGBA8` image buffer in top-down row-major order.
///
/// Row `0` corresponds to the top edge of the image, matching OpenGL texture
/// uploads after `R_LoadTGA`/`R_LoadBMP`/`R_LoadPCX` and [`RgbaImageData`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DecodedRgba {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Packed `RGBA8` pixel bytes (`width * height * 4` bytes).
    pub data: Vec<u8>,
}

impl DecodedRgba {
    /// Construct a validated [`DecodedRgba`] buffer, returning `None` if
    /// `data.len()` does not equal `width * height * 4`.
    #[must_use]
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        if data.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            data,
        })
    }

    /// Return the `[R, G, B, A]` pixel at top-down coordinates `(x, y)`, or `None`
    /// if out of bounds.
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
        let slice = self.data.get(idx..idx.checked_add(4)?)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }

    /// Return the total number of pixels (`width * height`), saturating on overflow.
    #[must_use]
    pub fn pixel_count(&self) -> usize {
        usize::try_from(self.width)
            .unwrap_or(0)
            .saturating_mul(usize::try_from(self.height).unwrap_or(0))
    }
}

impl From<DecodedRgba> for RgbaImageData {
    fn from(decoded: DecodedRgba) -> Self {
        Self {
            width: decoded.width,
            height: decoded.height,
            rgba: decoded.data,
        }
    }
}

impl From<RgbaImageData> for DecodedRgba {
    fn from(image: RgbaImageData) -> Self {
        Self {
            width: image.width,
            height: image.height,
            data: image.rgba,
        }
    }
}

/// Mipmap downsampling kernel (`r_simpleMipMaps` in `code/renderergl1/tr_image.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MipFilter {
    /// Fast `2x2` box filter (`R_MipMap`, `r_simpleMipMaps = 1`).
    #[default]
    Box2x2,
    /// `4x4` weighted `[1, 2, 2, 1]` separable kernel with alpha-aware normalization
    /// (`R_MipMap2`, `r_simpleMipMaps = 0`).
    Kaiser4x4,
}

/// Color post-processing mode for generated mipmap levels (`r_colorMipLevels`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MipColorMode {
    /// Preserve natural filtered mipmap colors (`r_colorMipLevels = 0`).
    #[default]
    Normal,
    /// Blend Quake III's per-level debug tint over mip levels `>= 1` (`r_colorMipLevels = 1`).
    DebugTint,
}

/// Power-of-two rounding policy for non-power-of-two textures (`r_roundImagesDown`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum RoundMode {
    /// Round non-power-of-two dimensions up to the next power of two (`r_roundImagesDown = 0`).
    #[default]
    RoundUp,
    /// Round non-power-of-two dimensions down to the previous power of two (`r_roundImagesDown = 1`).
    RoundDown,
}

/// Internal vertical row order stored in a source file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VerticalOrigin {
    BottomUp,
    TopDown,
}

/// Internal horizontal column order stored in a source file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HorizontalOrigin {
    LeftToRight,
    RightToLeft,
}

/// Internal decoded TGA pixel encoding mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TgaPixelEncoding {
    Gray8,
    GrayAlpha16,
    Rgb555Opaque,
    Rgb555Alpha1,
    Bgr24,
    Bgra32,
}

impl TgaPixelEncoding {
    const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::GrayAlpha16 | Self::Rgb555Opaque | Self::Rgb555Alpha1 => 2,
            Self::Bgr24 => 3,
            Self::Bgra32 => 4,
        }
    }

    fn decode_pixel(self, src: &[u8]) -> [u8; 4] {
        match self {
            Self::Gray8 => {
                let luma = src[0];
                [luma, luma, luma, 255]
            }
            Self::GrayAlpha16 => {
                let luma = src[0];
                let alpha = src[1];
                [luma, luma, luma, alpha]
            }
            Self::Rgb555Opaque => decode_rgb555_le([src[0], src[1]], AlphaBitMode::Ignore),
            Self::Rgb555Alpha1 => decode_rgb555_le([src[0], src[1]], AlphaBitMode::OneBit),
            Self::Bgr24 => [src[2], src[1], src[0], 255],
            Self::Bgra32 => [src[2], src[1], src[0], src[3]],
        }
    }
}

/// Whether bit 15 of a 16-bit `RGB555` pixel carries 1-bit alpha.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AlphaBitMode {
    Ignore,
    OneBit,
}

/// Internal TGA compression mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TgaCompression {
    Uncompressed,
    Rle,
}

/// Validated TGA geometry, pixel format, and orientation metadata.
#[derive(Clone, Copy, Debug)]
struct TgaLayout {
    width: usize,
    height: usize,
    pixel_count: usize,
    rgba_len: usize,
    encoding: TgaPixelEncoding,
    vertical: VerticalOrigin,
    horizontal: HorizontalOrigin,
}

/// Validated BMP header metadata needed to locate palette and scanline pixels.
#[derive(Clone, Copy, Debug)]
struct BmpHeader {
    width: u32,
    height: u32,
    width_usize: usize,
    height_usize: usize,
    rgba_len: usize,
    depth: BmpBitDepth,
    origin: VerticalOrigin,
    header_end: usize,
    data_offset: usize,
    file_size: u32,
    colors_used: u32,
}

/// Internal BMP pixel depth mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BmpBitDepth {
    Paletted8,
    Rgb555,
    Bgr24,
    Bgra32,
}

impl BmpBitDepth {
    const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Paletted8 => 1,
            Self::Rgb555 => 2,
            Self::Bgr24 => 3,
            Self::Bgra32 => 4,
        }
    }
}

/// Expand a 5-bit color channel (`0..=31`) to 8 bits (`0..=255`) by top-bit replication.
const fn expand_5bit_to_8bit(channel5: u16) -> u8 {
    let masked = channel5 & 0x1f;
    let expanded = (masked << 3) | (masked >> 2);
    expanded.to_le_bytes()[0]
}

/// Decode a little-endian 16-bit `RGB555` / `A1R5G5B5` pixel into `[R, G, B, A]`.
const fn decode_rgb555_le(raw: [u8; 2], alpha_mode: AlphaBitMode) -> [u8; 4] {
    let packed = u16::from_le_bytes(raw);
    let red = expand_5bit_to_8bit(packed >> 10);
    let green = expand_5bit_to_8bit(packed >> 5);
    let blue = expand_5bit_to_8bit(packed);
    let alpha = match alpha_mode {
        AlphaBitMode::Ignore => 255,
        AlphaBitMode::OneBit => {
            if (packed & 0x8000) != 0 {
                255
            } else {
                0
            }
        }
    };
    [red, green, blue, alpha]
}

/// Validate `width x height` and compute `(width_usize, height_usize, pixel_count, rgba_len)`.
fn validate_rgba_dimensions(
    width: u32,
    height: u32,
) -> Result<(usize, usize, usize, usize), ImageDecodeError> {
    if width == 0 || height == 0 {
        return Err(ImageDecodeError::InvalidDimensions);
    }
    let Ok(width_usize) = usize::try_from(width) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };
    let Ok(height_usize) = usize::try_from(height) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };
    let Some(pixel_count) = width_usize.checked_mul(height_usize) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };
    let Some(rgba_len) = pixel_count.checked_mul(4) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };
    if rgba_len > MAX_DECODED_RGBA_BYTES {
        return Err(ImageDecodeError::InvalidDimensions);
    }
    Ok((width_usize, height_usize, pixel_count, rgba_len))
}

/// Decode a Quake III Arena Targa (`.tga`) image into a top-down [`DecodedRgba`] buffer
/// (`R_LoadTGA` in `code/renderercommon/tr_image_tga.c`).
///
/// Supports uncompressed true-color (type `2`), uncompressed grayscale (type `3`),
/// RLE true-color (type `10`), and RLE grayscale (type `11`) images at `8`, `16`,
/// `24`, and `32` bits per pixel. Skips any header ID comment field and respects
/// the image descriptor vertical (`0x20`) and horizontal (`0x10`) origin bits so
/// the returned buffer is always top-down and left-to-right.
///
/// # Errors
///
/// - [`ImageDecodeError::Truncated`] if the 18-byte header, ID field, or pixel
///   stream ends early.
/// - [`ImageDecodeError::UnsupportedFormat`] if the TGA contains a color map or
///   uses an unsupported image type or bit depth.
/// - [`ImageDecodeError::InvalidDimensions`] if width or height is zero or
///   exceeds the maximum RGBA allocation limit.
/// - [`ImageDecodeError::RleOverflow`] if an RLE packet attempts to write past
///   the final pixel of the image.
pub fn decode_tga(bytes: &[u8]) -> Result<DecodedRgba, ImageDecodeError> {
    if bytes.len() < TGA_HEADER_LEN {
        return Err(ImageDecodeError::Truncated);
    }

    let id_length = usize::from(bytes[0]);
    let colormap_type = bytes[1];
    let image_type = bytes[2];
    let width = u32::from(u16::from_le_bytes([bytes[12], bytes[13]]));
    let height = u32::from(u16::from_le_bytes([bytes[14], bytes[15]]));
    let pixel_size = bytes[16];
    let descriptor = bytes[17];

    if colormap_type != 0 {
        return Err(ImageDecodeError::UnsupportedFormat);
    }

    let alpha_bits = descriptor & 0x0f;
    let (compression, encoding) = classify_tga_format(image_type, pixel_size, alpha_bits)?;
    let (width_usize, height_usize, pixel_count, rgba_len) =
        validate_rgba_dimensions(width, height)?;

    let Some(data_start) = TGA_HEADER_LEN.checked_add(id_length) else {
        return Err(ImageDecodeError::Truncated);
    };
    let Some(payload) = bytes.get(data_start..) else {
        return Err(ImageDecodeError::Truncated);
    };

    let vertical = if (descriptor & TGA_ORIGIN_TOP_MASK) != 0 {
        VerticalOrigin::TopDown
    } else {
        VerticalOrigin::BottomUp
    };
    let horizontal = if (descriptor & TGA_ORIGIN_RIGHT_MASK) != 0 {
        HorizontalOrigin::RightToLeft
    } else {
        HorizontalOrigin::LeftToRight
    };

    let layout = TgaLayout {
        width: width_usize,
        height: height_usize,
        pixel_count,
        rgba_len,
        encoding,
        vertical,
        horizontal,
    };

    let data = match compression {
        TgaCompression::Uncompressed => decode_tga_uncompressed(payload, layout)?,
        TgaCompression::Rle => decode_tga_rle(payload, layout)?,
    };

    Ok(DecodedRgba {
        width,
        height,
        data,
    })
}

fn classify_tga_format(
    image_type: u8,
    pixel_size: u8,
    alpha_bits: u8,
) -> Result<(TgaCompression, TgaPixelEncoding), ImageDecodeError> {
    match (image_type, pixel_size) {
        (TGA_TYPE_UNCOMPRESSED_RGB, 16) if alpha_bits == 1 => {
            Ok((TgaCompression::Uncompressed, TgaPixelEncoding::Rgb555Alpha1))
        }
        (TGA_TYPE_UNCOMPRESSED_RGB, 16) => {
            Ok((TgaCompression::Uncompressed, TgaPixelEncoding::Rgb555Opaque))
        }
        (TGA_TYPE_UNCOMPRESSED_RGB, 24) => {
            Ok((TgaCompression::Uncompressed, TgaPixelEncoding::Bgr24))
        }
        (TGA_TYPE_UNCOMPRESSED_RGB, 32) => {
            Ok((TgaCompression::Uncompressed, TgaPixelEncoding::Bgra32))
        }
        (TGA_TYPE_UNCOMPRESSED_GRAY, 8) => {
            Ok((TgaCompression::Uncompressed, TgaPixelEncoding::Gray8))
        }
        (TGA_TYPE_UNCOMPRESSED_GRAY, 16) => {
            Ok((TgaCompression::Uncompressed, TgaPixelEncoding::GrayAlpha16))
        }
        (TGA_TYPE_RLE_RGB, 16) if alpha_bits == 1 => {
            Ok((TgaCompression::Rle, TgaPixelEncoding::Rgb555Alpha1))
        }
        (TGA_TYPE_RLE_RGB, 16) => Ok((TgaCompression::Rle, TgaPixelEncoding::Rgb555Opaque)),
        (TGA_TYPE_RLE_RGB, 24) => Ok((TgaCompression::Rle, TgaPixelEncoding::Bgr24)),
        (TGA_TYPE_RLE_RGB, 32) => Ok((TgaCompression::Rle, TgaPixelEncoding::Bgra32)),
        (TGA_TYPE_RLE_GRAY, 8) => Ok((TgaCompression::Rle, TgaPixelEncoding::Gray8)),
        (TGA_TYPE_RLE_GRAY, 16) => Ok((TgaCompression::Rle, TgaPixelEncoding::GrayAlpha16)),
        _ => Err(ImageDecodeError::UnsupportedFormat),
    }
}

fn decode_tga_uncompressed(payload: &[u8], layout: TgaLayout) -> Result<Vec<u8>, ImageDecodeError> {
    let bpp = layout.encoding.bytes_per_pixel();
    let Some(required_bytes) = layout.pixel_count.checked_mul(bpp) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };
    let Some(pixel_bytes) = payload.get(..required_bytes) else {
        return Err(ImageDecodeError::Truncated);
    };

    let mut rgba = vec![0_u8; layout.rgba_len];
    let src_row_bytes = layout.width * bpp;
    let dst_row_bytes = layout.width * 4;

    for src_row in 0..layout.height {
        let dst_row = match layout.vertical {
            VerticalOrigin::TopDown => src_row,
            VerticalOrigin::BottomUp => layout.height - 1 - src_row,
        };
        let src_slice = &pixel_bytes[src_row * src_row_bytes..(src_row + 1) * src_row_bytes];
        let dst_slice = &mut rgba[dst_row * dst_row_bytes..(dst_row + 1) * dst_row_bytes];

        for src_col in 0..layout.width {
            let dst_col = match layout.horizontal {
                HorizontalOrigin::LeftToRight => src_col,
                HorizontalOrigin::RightToLeft => layout.width - 1 - src_col,
            };
            let px = layout
                .encoding
                .decode_pixel(&src_slice[src_col * bpp..(src_col + 1) * bpp]);
            let dst_off = dst_col * 4;
            dst_slice[dst_off..dst_off + 4].copy_from_slice(&px);
        }
    }

    Ok(rgba)
}

fn decode_tga_rle(payload: &[u8], layout: TgaLayout) -> Result<Vec<u8>, ImageDecodeError> {
    let bpp = layout.encoding.bytes_per_pixel();
    let mut rgba = vec![0_u8; layout.rgba_len];
    let mut src_pos: usize = 0;
    let mut decoded: usize = 0;

    while decoded < layout.pixel_count {
        let Some(&packet_header) = payload.get(src_pos) else {
            return Err(ImageDecodeError::Truncated);
        };
        src_pos += 1;

        let packet_len = 1 + usize::from(packet_header & 0x7f);
        let Some(next_decoded) = decoded.checked_add(packet_len) else {
            return Err(ImageDecodeError::RleOverflow);
        };
        if next_decoded > layout.pixel_count {
            return Err(ImageDecodeError::RleOverflow);
        }

        if (packet_header & 0x80) != 0 {
            let Some(next_src) = src_pos.checked_add(bpp) else {
                return Err(ImageDecodeError::Truncated);
            };
            let Some(raw_px) = payload.get(src_pos..next_src) else {
                return Err(ImageDecodeError::Truncated);
            };
            src_pos = next_src;
            let px = layout.encoding.decode_pixel(raw_px);

            for storage_idx in decoded..next_decoded {
                write_tga_pixel(&mut rgba, storage_idx, layout, px);
            }
        } else {
            let Some(raw_bytes) = packet_len.checked_mul(bpp) else {
                return Err(ImageDecodeError::Truncated);
            };
            let Some(next_src) = src_pos.checked_add(raw_bytes) else {
                return Err(ImageDecodeError::Truncated);
            };
            let Some(chunk) = payload.get(src_pos..next_src) else {
                return Err(ImageDecodeError::Truncated);
            };
            src_pos = next_src;

            for (offset, storage_idx) in (decoded..next_decoded).enumerate() {
                let px = layout
                    .encoding
                    .decode_pixel(&chunk[offset * bpp..(offset + 1) * bpp]);
                write_tga_pixel(&mut rgba, storage_idx, layout, px);
            }
        }

        decoded = next_decoded;
    }

    Ok(rgba)
}

fn write_tga_pixel(rgba: &mut [u8], storage_idx: usize, layout: TgaLayout, pixel: [u8; 4]) {
    let storage_row = storage_idx / layout.width;
    let storage_col = storage_idx % layout.width;
    let dst_row = match layout.vertical {
        VerticalOrigin::TopDown => storage_row,
        VerticalOrigin::BottomUp => layout.height - 1 - storage_row,
    };
    let dst_col = match layout.horizontal {
        HorizontalOrigin::LeftToRight => storage_col,
        HorizontalOrigin::RightToLeft => layout.width - 1 - storage_col,
    };
    let dst_off = (dst_row * layout.width + dst_col) * 4;
    rgba[dst_off..dst_off + 4].copy_from_slice(&pixel);
}

/// Decode a Windows bitmap (`.bmp`) image into a top-down [`DecodedRgba`] buffer
/// (`R_LoadBMP` in `code/renderercommon/tr_image_bmp.c`).
///
/// Supports uncompressed (`BI_RGB`) `8`-bit paletted, `16`-bit `RGB555`, `24`-bit
/// `BGR`, and `32`-bit `BGRA` bitmaps with both positive (bottom-up) and negative
/// (top-down) heights and 4-byte aligned scanline stride padding.
///
/// # Errors
///
/// - [`ImageDecodeError::Truncated`] if the header, palette, or padded scanline
///   payload is shorter than required.
/// - [`ImageDecodeError::InvalidHeader`] if the `"BM"` signature, DIB header
///   size, plane count, palette count, or pixel data offset is invalid.
/// - [`ImageDecodeError::UnsupportedFormat`] if compression is non-zero or the
///   bit depth is not `8`, `16`, `24`, or `32`.
/// - [`ImageDecodeError::InvalidDimensions`] if width is non-positive, height is
///   zero, or the decoded RGBA size overflows limits.
pub fn decode_bmp(bytes: &[u8]) -> Result<DecodedRgba, ImageDecodeError> {
    let header = parse_bmp_header(bytes)?;
    let (palette, min_data_offset) = read_bmp_palette(bytes, header)?;

    if header.data_offset < min_data_offset {
        return Err(ImageDecodeError::InvalidHeader);
    }
    if header.file_size > 0
        && usize::try_from(header.file_size).is_ok_and(|declared| header.data_offset > declared)
    {
        return Err(ImageDecodeError::InvalidHeader);
    }

    let bpp = header.depth.bytes_per_pixel();
    let Some(raw_row_bytes) = header.width_usize.checked_mul(bpp) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };
    let Some(padded_sum) = raw_row_bytes.checked_add(3) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };
    let row_stride = padded_sum & !3;
    let Some(total_src_bytes) = row_stride.checked_mul(header.height_usize) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };
    let Some(data_end) = header.data_offset.checked_add(total_src_bytes) else {
        return Err(ImageDecodeError::Truncated);
    };
    let Some(payload) = bytes.get(header.data_offset..data_end) else {
        return Err(ImageDecodeError::Truncated);
    };

    let mut data = vec![0_u8; header.rgba_len];
    let dst_row_bytes = header.width_usize * 4;

    for src_row in 0..header.height_usize {
        let dst_row = match header.origin {
            VerticalOrigin::BottomUp => header.height_usize - 1 - src_row,
            VerticalOrigin::TopDown => src_row,
        };
        let row_start = src_row * row_stride;
        let src_slice = &payload[row_start..row_start + raw_row_bytes];
        let dst_slice = &mut data[dst_row * dst_row_bytes..(dst_row + 1) * dst_row_bytes];
        decode_bmp_row(header.depth, &palette, src_slice, dst_slice);
    }

    Ok(DecodedRgba {
        width: header.width,
        height: header.height,
        data,
    })
}

fn parse_bmp_header(bytes: &[u8]) -> Result<BmpHeader, ImageDecodeError> {
    if bytes.len() < BMP_MIN_HEADER_LEN {
        return Err(ImageDecodeError::Truncated);
    }
    if bytes[0] != b'B' || bytes[1] != b'M' {
        return Err(ImageDecodeError::InvalidHeader);
    }

    let file_size = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
    let data_offset_u32 = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]);
    let dib_header_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    let raw_width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let raw_height = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let planes = u16::from_le_bytes([bytes[26], bytes[27]]);
    let bits_per_pixel = u16::from_le_bytes([bytes[28], bytes[29]]);
    let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);
    let colors_used = u32::from_le_bytes([bytes[46], bytes[47], bytes[48], bytes[49]]);

    if dib_header_size < BMP_MIN_DIB_HEADER_LEN || planes != 1 {
        return Err(ImageDecodeError::InvalidHeader);
    }
    if compression != 0 {
        return Err(ImageDecodeError::UnsupportedFormat);
    }

    let depth = match bits_per_pixel {
        8 => BmpBitDepth::Paletted8,
        16 => BmpBitDepth::Rgb555,
        24 => BmpBitDepth::Bgr24,
        32 => BmpBitDepth::Bgra32,
        _ => return Err(ImageDecodeError::UnsupportedFormat),
    };

    if raw_width <= 0 || raw_height == 0 {
        return Err(ImageDecodeError::InvalidDimensions);
    }
    let width = raw_width.unsigned_abs();
    let height = raw_height.unsigned_abs();
    let origin = if raw_height < 0 {
        VerticalOrigin::TopDown
    } else {
        VerticalOrigin::BottomUp
    };

    let (width_usize, height_usize, _pixel_count, rgba_len) =
        validate_rgba_dimensions(width, height)?;

    let Ok(dib_usize) = usize::try_from(dib_header_size) else {
        return Err(ImageDecodeError::InvalidHeader);
    };
    let Some(header_end) = BMP_FILE_HEADER_LEN.checked_add(dib_usize) else {
        return Err(ImageDecodeError::InvalidHeader);
    };
    if header_end > bytes.len() {
        return Err(ImageDecodeError::Truncated);
    }
    let Ok(data_offset) = usize::try_from(data_offset_u32) else {
        return Err(ImageDecodeError::InvalidHeader);
    };

    Ok(BmpHeader {
        width,
        height,
        width_usize,
        height_usize,
        rgba_len,
        depth,
        origin,
        header_end,
        data_offset,
        file_size,
        colors_used,
    })
}

fn read_bmp_palette(
    bytes: &[u8],
    header: BmpHeader,
) -> Result<([[u8; 4]; 256], usize), ImageDecodeError> {
    let mut palette = [[0_u8; 4]; 256];
    if !matches!(header.depth, BmpBitDepth::Paletted8) {
        return Ok((palette, header.header_end));
    }

    let entry_count = if header.colors_used == 0 {
        256_usize
    } else {
        let Ok(count) = usize::try_from(header.colors_used) else {
            return Err(ImageDecodeError::InvalidHeader);
        };
        if count > 256 {
            return Err(ImageDecodeError::InvalidHeader);
        }
        count
    };

    let palette_bytes = entry_count * 4;
    let Some(palette_end) = header.header_end.checked_add(palette_bytes) else {
        return Err(ImageDecodeError::InvalidHeader);
    };
    let Some(pal_slice) = bytes.get(header.header_end..palette_end) else {
        return Err(ImageDecodeError::Truncated);
    };
    for (dst, src) in palette
        .iter_mut()
        .take(entry_count)
        .zip(pal_slice.as_chunks::<4>().0.iter())
    {
        *dst = *src;
    }

    Ok((palette, palette_end))
}

fn decode_bmp_row(
    depth: BmpBitDepth,
    palette: &[[u8; 4]; 256],
    src_slice: &[u8],
    dst_slice: &mut [u8],
) {
    let dst_pixels = dst_slice.as_chunks_mut::<4>().0;
    match depth {
        BmpBitDepth::Paletted8 => {
            for (&pal_idx, dst_px) in src_slice.iter().zip(dst_pixels.iter_mut()) {
                let entry = palette[usize::from(pal_idx)];
                *dst_px = [entry[2], entry[1], entry[0], 255];
            }
        }
        BmpBitDepth::Rgb555 => {
            for (&raw, dst_px) in src_slice
                .as_chunks::<2>()
                .0
                .iter()
                .zip(dst_pixels.iter_mut())
            {
                *dst_px = decode_rgb555_le(raw, AlphaBitMode::Ignore);
            }
        }
        BmpBitDepth::Bgr24 => {
            for (&[b, g, r], dst_px) in src_slice
                .as_chunks::<3>()
                .0
                .iter()
                .zip(dst_pixels.iter_mut())
            {
                *dst_px = [r, g, b, 255];
            }
        }
        BmpBitDepth::Bgra32 => {
            for (&[b, g, r, a], dst_px) in src_slice
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_pixels.iter_mut())
            {
                *dst_px = [r, g, b, a];
            }
        }
    }
}

/// Decode a version-5 8-bit RLE `ZSoft` `.pcx` image into a top-down [`DecodedRgba`]
/// buffer (`R_LoadPCX` in `code/renderercommon/tr_image_pcx.c`).
///
/// Decodes RLE packets where bytes `>= 0xc0` specify a 6-bit repeat count for the
/// following byte, honors `bytes_per_line` scanline stride padding when non-zero,
/// and maps decoded 8-bit indices through the trailing 256-color VGA palette
/// preceded by the `0x0c` marker byte.
///
/// # Errors
///
/// - [`ImageDecodeError::Truncated`] if the 128-byte header, RLE data stream, or
///   trailing 769-byte VGA palette is incomplete.
/// - [`ImageDecodeError::InvalidHeader`] if the manufacturer byte is not `0x0a`,
///   `bytes_per_line` is narrower than the image width, or the trailing palette
///   marker byte is not `0x0c`.
/// - [`ImageDecodeError::UnsupportedFormat`] if the file is not version `5`, RLE
///   encoded (`1`), single-plane (`1`), and `8` bits per pixel.
/// - [`ImageDecodeError::InvalidDimensions`] if `xmax < xmin`, `ymax < ymin`, or
///   the decoded RGBA buffer size overflows limits.
/// - [`ImageDecodeError::RleOverflow`] if an RLE run writes past the end of the
///   scanline buffer.
pub fn decode_pcx(bytes: &[u8]) -> Result<DecodedRgba, ImageDecodeError> {
    if bytes.len() < PCX_HEADER_LEN {
        return Err(ImageDecodeError::Truncated);
    }

    let manufacturer = bytes[0];
    let version = bytes[1];
    let encoding = bytes[2];
    let bits_per_pixel = bytes[3];
    let xmin = u16::from_le_bytes([bytes[4], bytes[5]]);
    let ymin = u16::from_le_bytes([bytes[6], bytes[7]]);
    let xmax = u16::from_le_bytes([bytes[8], bytes[9]]);
    let ymax = u16::from_le_bytes([bytes[10], bytes[11]]);
    let color_planes = bytes[65];
    let bytes_per_line = u16::from_le_bytes([bytes[66], bytes[67]]);

    if manufacturer != PCX_MANUFACTURER_ZSOFT {
        return Err(ImageDecodeError::InvalidHeader);
    }
    if version != PCX_VERSION_VGA
        || encoding != PCX_ENCODING_RLE
        || bits_per_pixel != 8
        || color_planes != 1
    {
        return Err(ImageDecodeError::UnsupportedFormat);
    }
    if xmax < xmin || ymax < ymin {
        return Err(ImageDecodeError::InvalidDimensions);
    }

    let width = u32::from(xmax - xmin) + 1;
    let height = u32::from(ymax - ymin) + 1;
    let (width_usize, height_usize, _pixel_count, rgba_len) =
        validate_rgba_dimensions(width, height)?;

    let stride = if bytes_per_line == 0 {
        width_usize
    } else {
        if u32::from(bytes_per_line) < width {
            return Err(ImageDecodeError::InvalidHeader);
        }
        usize::from(bytes_per_line)
    };

    let Some(total_plane_bytes) = stride.checked_mul(height_usize) else {
        return Err(ImageDecodeError::InvalidDimensions);
    };

    let mut pic8 = vec![0_u8; total_plane_bytes];
    let mut src_pos = PCX_HEADER_LEN;
    let mut out_pos: usize = 0;

    while out_pos < total_plane_bytes {
        let Some(&lead) = bytes.get(src_pos) else {
            return Err(ImageDecodeError::Truncated);
        };
        src_pos += 1;

        if (lead & PCX_RLE_FLAG_MASK) == PCX_RLE_FLAG_MASK {
            let run_len = usize::from(lead & 0x3f);
            let Some(&value) = bytes.get(src_pos) else {
                return Err(ImageDecodeError::Truncated);
            };
            src_pos += 1;

            let Some(next_out) = out_pos.checked_add(run_len) else {
                return Err(ImageDecodeError::RleOverflow);
            };
            if next_out > total_plane_bytes {
                return Err(ImageDecodeError::RleOverflow);
            }
            pic8[out_pos..next_out].fill(value);
            out_pos = next_out;
        } else {
            pic8[out_pos] = lead;
            out_pos += 1;
        }
    }

    let remaining = bytes.len().saturating_sub(src_pos);
    if remaining < PCX_PALETTE_TRAILER_LEN {
        return Err(ImageDecodeError::Truncated);
    }
    let palette_marker_idx = bytes.len() - PCX_PALETTE_TRAILER_LEN;
    if bytes[palette_marker_idx] != PCX_PALETTE_MARKER {
        return Err(ImageDecodeError::InvalidHeader);
    }
    let palette = &bytes[palette_marker_idx + 1..];

    let mut data = vec![0_u8; rgba_len];
    let dst_row_bytes = width_usize * 4;
    for y in 0..height_usize {
        let src_row = &pic8[y * stride..y * stride + width_usize];
        let dst_row = &mut data[y * dst_row_bytes..(y + 1) * dst_row_bytes];
        for (&pal_idx, dst_px) in src_row
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            let off = usize::from(pal_idx) * 3;
            *dst_px = [palette[off], palette[off + 1], palette[off + 2], 255];
        }
    }

    Ok(DecodedRgba {
        width,
        height,
        data,
    })
}

/// Return the smallest power of two greater than or equal to `v` (`NextPowerOfTwo` /
/// `Upload32` in `code/renderergl1/tr_image.c`).
///
/// Returns `1` for `v == 0` and saturates at `1 << 31` for values exceeding `2^31`.
///
/// # Examples
///
/// ```
/// use ioq3_renderer::image_loaders::next_power_of_two;
///
/// assert_eq!(next_power_of_two(0), 1);
/// assert_eq!(next_power_of_two(1), 1);
/// assert_eq!(next_power_of_two(300), 512);
/// assert_eq!(next_power_of_two(256), 256);
/// ```
#[must_use]
pub const fn next_power_of_two(v: u32) -> u32 {
    if v <= 1 {
        1
    } else if let Some(pow2) = v.checked_next_power_of_two() {
        pow2
    } else {
        1_u32 << 31
    }
}

/// Compute OpenGL upload texture dimensions after power-of-two rounding,
/// `r_picmip` shifting, and `glConfig.maxTextureSize` proportional clamping
/// (`Upload32` in `code/renderergl1/tr_image.c`).
///
/// Returns `(0, 0)` if `width == 0` or `height == 0`. Otherwise both axes are
/// clamped to at least `1` after `picmip` and `max_tex_size` downscaling.
///
/// # Examples
///
/// ```
/// use ioq3_renderer::image_loaders::{RoundMode, compute_upload_dimensions};
///
/// assert_eq!(
///     compute_upload_dimensions(300, 200, 0, 1024, RoundMode::RoundUp),
///     (512, 256)
/// );
/// assert_eq!(
///     compute_upload_dimensions(300, 200, 0, 1024, RoundMode::RoundDown),
///     (256, 128)
/// );
/// assert_eq!(
///     compute_upload_dimensions(256, 128, 2, 1024, RoundMode::RoundUp),
///     (64, 32)
/// );
/// ```
#[must_use]
pub const fn compute_upload_dimensions(
    width: u32,
    height: u32,
    picmip: u32,
    max_tex_size: u32,
    round_down: RoundMode,
) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }

    let mut scaled_width = next_power_of_two(width);
    let mut scaled_height = next_power_of_two(height);

    if matches!(round_down, RoundMode::RoundDown) {
        if scaled_width > width {
            scaled_width >>= 1;
        }
        if scaled_height > height {
            scaled_height >>= 1;
        }
    }

    scaled_width = match scaled_width.checked_shr(picmip) {
        Some(v) => v,
        None => 0,
    };
    scaled_height = match scaled_height.checked_shr(picmip) {
        Some(v) => v,
        None => 0,
    };

    if scaled_width < 1 {
        scaled_width = 1;
    }
    if scaled_height < 1 {
        scaled_height = 1;
    }

    let max_limit = if max_tex_size < 1 { 1 } else { max_tex_size };
    while scaled_width > max_limit || scaled_height > max_limit {
        scaled_width >>= 1;
        scaled_height >>= 1;
    }

    if scaled_width < 1 {
        scaled_width = 1;
    }
    if scaled_height < 1 {
        scaled_height = 1;
    }

    (scaled_width, scaled_height)
}

/// Resample an `RGBA8` image to `new_width x new_height` using Quake III's
/// 2x2 sub-pixel bilinear box filter (`ResampleTexture` in `code/renderergl1/tr_image.c`).
///
/// Returns an empty [`DecodedRgba`] if either source or target dimension is zero
/// or if `src.data` is smaller than `src.width * src.height * 4`.
#[must_use]
pub fn resample_rgba(src: &DecodedRgba, new_width: u32, new_height: u32) -> DecodedRgba {
    if src.width == 0 || src.height == 0 || new_width == 0 || new_height == 0 {
        return DecodedRgba::default();
    }

    let Ok(in_w) = usize::try_from(src.width) else {
        return DecodedRgba::default();
    };
    let Ok(in_h) = usize::try_from(src.height) else {
        return DecodedRgba::default();
    };
    let Ok(out_w) = usize::try_from(new_width) else {
        return DecodedRgba::default();
    };
    let Ok(out_h) = usize::try_from(new_height) else {
        return DecodedRgba::default();
    };

    let Some(required_src) = in_w.checked_mul(in_h).and_then(|px| px.checked_mul(4)) else {
        return DecodedRgba::default();
    };
    if src.data.len() < required_src {
        return DecodedRgba::default();
    }
    let Some(out_len) = out_w.checked_mul(out_h).and_then(|px| px.checked_mul(4)) else {
        return DecodedRgba::default();
    };

    let frac_step = (u64::from(src.width) * 0x1_0000) / u64::from(new_width);

    let mut x_left = Vec::with_capacity(out_w);
    let mut frac = frac_step >> 2;
    for _ in 0..out_w {
        let col = usize::try_from(frac >> 16).unwrap_or(0).min(in_w - 1);
        x_left.push(col * 4);
        frac = frac.saturating_add(frac_step);
    }

    let mut x_right = Vec::with_capacity(out_w);
    frac = 3 * (frac_step >> 2);
    for _ in 0..out_w {
        let col = usize::try_from(frac >> 16).unwrap_or(0).min(in_w - 1);
        x_right.push(col * 4);
        frac = frac.saturating_add(frac_step);
    }

    let mut out = vec![0_u8; out_len];
    let in_h_u64 = u64::from(src.height);
    let denom = 4 * u64::from(new_height);
    let in_row_bytes = in_w * 4;
    let out_row_bytes = out_w * 4;

    for row in 0..out_h {
        let row_u64 = u64::try_from(row).unwrap_or(0);
        let y_top = usize::try_from(((row_u64 * 4 + 1) * in_h_u64) / denom)
            .unwrap_or(0)
            .min(in_h - 1);
        let y_bot = usize::try_from(((row_u64 * 4 + 3) * in_h_u64) / denom)
            .unwrap_or(0)
            .min(in_h - 1);

        let top_off = y_top * in_row_bytes;
        let bot_off = y_bot * in_row_bytes;
        let dst_row_off = row * out_row_bytes;

        for col in 0..out_w {
            let x1 = x_left[col];
            let x2 = x_right[col];
            let dst = dst_row_off + col * 4;
            for ch in 0..4 {
                let sum = u16::from(src.data[top_off + x1 + ch])
                    + u16::from(src.data[top_off + x2 + ch])
                    + u16::from(src.data[bot_off + x1 + ch])
                    + u16::from(src.data[bot_off + x2 + ch]);
                out[dst + ch] = u8::try_from(sum >> 2).unwrap_or(255);
            }
        }
    }

    DecodedRgba {
        width: new_width,
        height: new_height,
        data: out,
    }
}

/// Downsample an `RGBA8` image by half in each dimension using Quake III's `2x2`
/// box average filter (`R_MipMap` in `code/renderergl1/tr_image.c`).
///
/// Handles `1xN` and `Nx1` strips by averaging adjacent pairs along the remaining
/// axis, and returns `src` unchanged when already `1x1`.
#[must_use]
pub fn mipmap_box_2x2(src: &DecodedRgba) -> DecodedRgba {
    if src.width == 0 || src.height == 0 {
        return DecodedRgba::default();
    }
    if src.width == 1 && src.height == 1 {
        return src.clone();
    }

    let Ok(in_w) = usize::try_from(src.width) else {
        return DecodedRgba::default();
    };
    let Ok(in_h) = usize::try_from(src.height) else {
        return DecodedRgba::default();
    };
    let Some(required_src) = in_w.checked_mul(in_h).and_then(|px| px.checked_mul(4)) else {
        return DecodedRgba::default();
    };
    if src.data.len() < required_src {
        return DecodedRgba::default();
    }

    let half_w = src.width >> 1;
    let half_h = src.height >> 1;

    if half_w == 0 || half_h == 0 {
        let out_w = half_w.max(1);
        let out_h = half_h.max(1);
        let count = usize::try_from(half_w + half_h).unwrap_or(0);
        let mut out = vec![0_u8; count * 4];

        for i in 0..count {
            let src_off = i * 8;
            let dst_off = i * 4;
            for ch in 0..4 {
                let sum = u16::from(src.data[src_off + ch]) + u16::from(src.data[src_off + 4 + ch]);
                out[dst_off + ch] = u8::try_from(sum >> 1).unwrap_or(255);
            }
        }

        return DecodedRgba {
            width: out_w,
            height: out_h,
            data: out,
        };
    }

    let out_w = usize::try_from(half_w).unwrap_or(0);
    let out_h = usize::try_from(half_h).unwrap_or(0);
    let in_row_bytes = in_w * 4;
    let out_row_bytes = out_w * 4;
    let mut out = vec![0_u8; out_w * out_h * 4];

    for y in 0..out_h {
        let row0 = (y * 2) * in_row_bytes;
        let row1 = row0 + in_row_bytes;
        let dst_row = y * out_row_bytes;
        for x in 0..out_w {
            let col0 = x * 8;
            let col1 = col0 + 4;
            let dst = dst_row + x * 4;
            for ch in 0..4 {
                let sum = u16::from(src.data[row0 + col0 + ch])
                    + u16::from(src.data[row0 + col1 + ch])
                    + u16::from(src.data[row1 + col0 + ch])
                    + u16::from(src.data[row1 + col1 + ch]);
                out[dst + ch] = u8::try_from(sum >> 2).unwrap_or(255);
            }
        }
    }

    DecodedRgba {
        width: half_w,
        height: half_h,
        data: out,
    }
}

/// Compute the 4 wrapped source coordinates `[2*coord - 1, 2*coord, 2*coord + 1, 2*coord + 2]`
/// modulo `len` (`len >= 1`).
const fn wrapped_4_taps(coord: usize, len: usize) -> [usize; 4] {
    let base = (coord * 2) % len;
    let prev = if base == 0 { len - 1 } else { base - 1 };
    let next1 = (base + 1) % len;
    let next2 = (base + 2) % len;
    [prev, base, next1, next2]
}

/// Downsample an `RGBA8` image by half in each dimension using Quake III's `4x4`
/// weighted `[1, 2, 2, 1]` separable kernel (`R_MipMap2` in `code/renderergl1/tr_image.c`)
/// enhanced with alpha-aware RGB normalization.
///
/// Alpha is filtered directly by the `4x4` kernel (`sum(w * a) / 36`). RGB
/// channels are weighted by `w * a` and normalized by `sum(w * a)` when non-zero
/// so fully transparent texels do not bleed dark fringes into opaque silhouettes,
/// while reducing to exact `R_MipMap2` (`sum(w * c) / 36`) whenever all contributing
/// texels share a uniform alpha (including opaque `a == 255` and all-zero `a == 0`).
/// Handles `1xN` and `Nx1` strips via periodic wrapping and returns `src` unchanged
/// at `1x1`.
#[must_use]
pub fn mipmap_4x4(src: &DecodedRgba) -> DecodedRgba {
    if src.width == 0 || src.height == 0 {
        return DecodedRgba::default();
    }
    if src.width == 1 && src.height == 1 {
        return src.clone();
    }

    let Ok(in_w) = usize::try_from(src.width) else {
        return DecodedRgba::default();
    };
    let Ok(in_h) = usize::try_from(src.height) else {
        return DecodedRgba::default();
    };
    let Some(required_src) = in_w.checked_mul(in_h).and_then(|px| px.checked_mul(4)) else {
        return DecodedRgba::default();
    };
    if src.data.len() < required_src {
        return DecodedRgba::default();
    }

    let dst_width = (src.width >> 1).max(1);
    let dst_height = (src.height >> 1).max(1);
    let out_w = usize::try_from(dst_width).unwrap_or(1);
    let out_h = usize::try_from(dst_height).unwrap_or(1);
    let mut out = vec![0_u8; out_w * out_h * 4];

    for y in 0..out_h {
        let sy = wrapped_4_taps(y, in_h);
        for x in 0..out_w {
            let sx = wrapped_4_taps(x, in_w);
            let mut alpha_sum: u32 = 0;
            let mut weighted_r: u32 = 0;
            let mut weighted_g: u32 = 0;
            let mut weighted_b: u32 = 0;
            let mut unweighted_r: u32 = 0;
            let mut unweighted_g: u32 = 0;
            let mut unweighted_b: u32 = 0;

            for ky in 0..4 {
                let row_base = sy[ky] * in_w;
                for kx in 0..4 {
                    let weight = KERNEL_4X4_WEIGHTS[ky][kx];
                    let off = (row_base + sx[kx]) * 4;
                    let r = u32::from(src.data[off]);
                    let g = u32::from(src.data[off + 1]);
                    let b = u32::from(src.data[off + 2]);
                    let a = u32::from(src.data[off + 3]);

                    let wa = weight * a;
                    alpha_sum += wa;
                    weighted_r += wa * r;
                    weighted_g += wa * g;
                    weighted_b += wa * b;
                    unweighted_r += weight * r;
                    unweighted_g += weight * g;
                    unweighted_b += weight * b;
                }
            }

            let out_a = alpha_sum / KERNEL_4X4_WEIGHT_SUM;
            let out_r = weighted_r
                .checked_div(alpha_sum)
                .unwrap_or(unweighted_r / KERNEL_4X4_WEIGHT_SUM);
            let out_g = weighted_g
                .checked_div(alpha_sum)
                .unwrap_or(unweighted_g / KERNEL_4X4_WEIGHT_SUM);
            let out_b = weighted_b
                .checked_div(alpha_sum)
                .unwrap_or(unweighted_b / KERNEL_4X4_WEIGHT_SUM);

            let dst = (y * out_w + x) * 4;
            out[dst] = u8::try_from(out_r).unwrap_or(255);
            out[dst + 1] = u8::try_from(out_g).unwrap_or(255);
            out[dst + 2] = u8::try_from(out_b).unwrap_or(255);
            out[dst + 3] = u8::try_from(out_a).unwrap_or(255);
        }
    }

    DecodedRgba {
        width: dst_width,
        height: dst_height,
        data: out,
    }
}

/// Blend a debug tint color over the RGB channels of `img`, preserving alpha
/// (`R_BlendOverTexture` in `code/renderergl1/tr_image.c`).
///
/// Matches Quake III's exact fixed-point formula:
/// `c' = (c * (255 - blend[3]) + blend[i] * blend[3]) >> 9`.
pub fn blend_over_texture(img: &mut DecodedRgba, blend: [u8; 4]) {
    let inverse_alpha = 255 - u32::from(blend[3]);
    let premult_r = u32::from(blend[0]) * u32::from(blend[3]);
    let premult_g = u32::from(blend[1]) * u32::from(blend[3]);
    let premult_b = u32::from(blend[2]) * u32::from(blend[3]);

    for pixel in img.data.as_chunks_mut::<4>().0 {
        pixel[0] =
            u8::try_from((u32::from(pixel[0]) * inverse_alpha + premult_r) >> 9).unwrap_or(255);
        pixel[1] =
            u8::try_from((u32::from(pixel[1]) * inverse_alpha + premult_g) >> 9).unwrap_or(255);
        pixel[2] =
            u8::try_from((u32::from(pixel[2]) * inverse_alpha + premult_b) >> 9).unwrap_or(255);
    }
}

/// Apply one mipmap downsampling step using the selected [`MipFilter`].
fn mipmap_step(src: &DecodedRgba, filter: MipFilter) -> DecodedRgba {
    match filter {
        MipFilter::Box2x2 => mipmap_box_2x2(src),
        MipFilter::Kaiser4x4 => mipmap_4x4(src),
    }
}

/// Return the [`MIP_BLEND_COLORS`] entry for a given mip level (`>= 1` cycles R/G/B).
const fn mip_debug_color(mip_level: usize) -> [u8; 4] {
    if mip_level == 0 {
        MIP_BLEND_COLORS[0]
    } else {
        MIP_BLEND_COLORS[1 + (mip_level - 1) % 3]
    }
}

/// Build a complete power-of-two mipmap pyramid down to `1x1` matching Quake III's
/// `Upload32` pipeline (`code/renderergl1/tr_image.c`).
///
/// Non-power-of-two inputs are first resampled up to `next_power_of_two` via
/// [`resample_rgba`], then downsampled to the upload base dimensions dictated by
/// `picmip` and `max_tex_size` using `filter`. Each subsequent mip level halves
/// remaining dimensions until reaching `1x1`. When `color_mode` is
/// [`MipColorMode::DebugTint`], levels `>= 1` are tinted with [`blend_over_texture`]
/// using [`MIP_BLEND_COLORS`] (matching `r_colorMipLevels 1`).
///
/// Returns an empty vector if `src` has zero dimensions or a truncated pixel buffer.
#[must_use]
pub fn build_mipmap_chain(
    src: &DecodedRgba,
    filter: MipFilter,
    picmip: u32,
    max_tex_size: u32,
    color_mode: MipColorMode,
) -> Vec<DecodedRgba> {
    if src.width == 0 || src.height == 0 {
        return Vec::new();
    }
    let Ok(in_w) = usize::try_from(src.width) else {
        return Vec::new();
    };
    let Ok(in_h) = usize::try_from(src.height) else {
        return Vec::new();
    };
    let Some(required_src) = in_w.checked_mul(in_h).and_then(|px| px.checked_mul(4)) else {
        return Vec::new();
    };
    if src.data.len() < required_src {
        return Vec::new();
    }

    let pot_w = next_power_of_two(src.width);
    let pot_h = next_power_of_two(src.height);

    let mut base = if pot_w != src.width || pot_h != src.height {
        resample_rgba(src, pot_w, pot_h)
    } else {
        src.clone()
    };

    let (target_w, target_h) =
        compute_upload_dimensions(pot_w, pot_h, picmip, max_tex_size, RoundMode::RoundUp);

    while base.width > target_w || base.height > target_h {
        let next = mipmap_step(&base, filter);
        if next.width == base.width && next.height == base.height {
            break;
        }
        base = next;
    }

    let mut chain = vec![base];
    let mut mip_level: usize = 0;

    while let Some(prev) = chain.last() {
        if prev.width <= 1 && prev.height <= 1 {
            break;
        }
        let mut next = mipmap_step(prev, filter);
        if next.width == prev.width && next.height == prev.height {
            break;
        }
        mip_level += 1;
        if matches!(color_mode, MipColorMode::DebugTint) {
            blend_over_texture(&mut next, mip_debug_color(mip_level));
        }
        chain.push(next);
    }

    chain
}
