use std::error::Error;
use std::path::Path;

use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_renderer::image_loaders::{
    DecodedRgba, ImageDecodeError, MIP_BLEND_COLORS, MipColorMode, MipFilter, RoundMode,
    blend_over_texture, build_mipmap_chain, compute_upload_dimensions, decode_bmp, decode_pcx,
    decode_tga, mipmap_4x4, mipmap_box_2x2, next_power_of_two, resample_rgba,
};
use ioq3_renderer::image_proc::{RgbaImageData, decode_rgba_image, mip_map, resample_texture};

fn must_decode<T, E: std::fmt::Display>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{context}: {err}"),
    }
}

fn build_tga_header(
    id_len: u8,
    colormap_type: u8,
    image_type: u8,
    width: u16,
    height: u16,
    pixel_size: u8,
    descriptor: u8,
) -> [u8; 18] {
    let mut header = [0_u8; 18];
    header[0] = id_len;
    header[1] = colormap_type;
    header[2] = image_type;
    let [w_lo, w_hi] = width.to_le_bytes();
    let [h_lo, h_hi] = height.to_le_bytes();
    header[12] = w_lo;
    header[13] = w_hi;
    header[14] = h_lo;
    header[15] = h_hi;
    header[16] = pixel_size;
    header[17] = descriptor;
    header
}

fn build_bmp(
    width: i32,
    height: i32,
    bits_per_pixel: u16,
    palette: &[[u8; 4]],
    pixel_rows: &[u8],
) -> Vec<u8> {
    let palette_bytes = palette.len() * 4;
    let data_offset = 54 + palette_bytes;
    let file_size = data_offset + pixel_rows.len();
    let data_offset_u32 = u32::try_from(data_offset).unwrap_or(54);
    let file_size_u32 = u32::try_from(file_size).unwrap_or(54);
    let colors_used = if bits_per_pixel == 8 && palette.len() < 256 {
        u32::try_from(palette.len()).unwrap_or(0)
    } else {
        0
    };

    let mut out = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&data_offset_u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40_u32.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&bits_per_pixel.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&colors_used.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());

    for entry in palette {
        out.extend_from_slice(entry);
    }
    out.extend_from_slice(pixel_rows);
    out
}

fn build_pcx(
    xmin: u16,
    ymin: u16,
    xmax: u16,
    ymax: u16,
    bytes_per_line: u16,
    rle_payload: &[u8],
    palette_rgb: &[[u8; 3]; 256],
) -> Vec<u8> {
    let mut out = vec![0_u8; 128];
    out[0] = 0x0a; // ZSoft manufacturer
    out[1] = 5; // version 5
    out[2] = 1; // RLE encoding
    out[3] = 8; // 8 bits per pixel
    out[4..6].copy_from_slice(&xmin.to_le_bytes());
    out[6..8].copy_from_slice(&ymin.to_le_bytes());
    out[8..10].copy_from_slice(&xmax.to_le_bytes());
    out[10..12].copy_from_slice(&ymax.to_le_bytes());
    out[65] = 1; // single color plane
    out[66..68].copy_from_slice(&bytes_per_line.to_le_bytes());
    out.extend_from_slice(rle_payload);
    out.push(0x0c); // VGA palette marker
    for rgb in palette_rgb {
        out.extend_from_slice(rgb);
    }
    out
}

#[test]
fn tga_decode_8bit_grayscale_and_16bit_gray_alpha_with_id_field() {
    let id = b"Q3A-ID";
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&build_tga_header(
        u8::try_from(id.len()).unwrap_or(0),
        0,
        3, // uncompressed grayscale
        2,
        2,
        8,
        0x20, // top-origin
    ));
    bytes.extend_from_slice(id);
    bytes.extend_from_slice(&[10, 80, 160, 250]);

    let decoded = must_decode(decode_tga(&bytes), "decode 8-bit grayscale TGA");
    assert_eq!((decoded.width, decoded.height), (2, 2), "8-bit TGA dims");
    assert_eq!(
        decoded.pixel(0, 0),
        Some([10, 10, 10, 255]),
        "top-left gray pixel"
    );
    assert_eq!(
        decoded.pixel(1, 0),
        Some([80, 80, 80, 255]),
        "top-right gray pixel"
    );
    assert_eq!(
        decoded.pixel(0, 1),
        Some([160, 160, 160, 255]),
        "bottom-left gray pixel"
    );
    assert_eq!(
        decoded.pixel(1, 1),
        Some([250, 250, 250, 255]),
        "bottom-right gray pixel"
    );

    // 16-bit grayscale + alpha (type 3, 16bpp, bottom-origin)
    let mut ga_bytes = Vec::new();
    ga_bytes.extend_from_slice(&build_tga_header(0, 0, 3, 2, 1, 16, 0));
    ga_bytes.extend_from_slice(&[42, 128, 200, 15]);
    let ga = must_decode(decode_tga(&ga_bytes), "decode 16-bit gray+alpha TGA");
    assert_eq!(
        ga.pixel(0, 0),
        Some([42, 42, 42, 128]),
        "first 16-bit gray+alpha pixel"
    );
    assert_eq!(
        ga.pixel(1, 0),
        Some([200, 200, 200, 15]),
        "second 16-bit gray+alpha pixel"
    );
}

#[test]
fn tga_decode_16bit_rgb555_opaque_and_alpha1() {
    // 4x1 top-origin: Red (0x7C00), Green (0x03E0), Blue (0x001F), White (0x7FFF)
    let mut opaque = Vec::new();
    opaque.extend_from_slice(&build_tga_header(0, 0, 2, 4, 1, 16, 0x20));
    for word in [0x7c00_u16, 0x03e0_u16, 0x001f_u16, 0x7fff_u16] {
        opaque.extend_from_slice(&word.to_le_bytes());
    }
    let decoded = must_decode(decode_tga(&opaque), "decode 16-bit RGB555 TGA");
    assert_eq!(
        decoded.pixel(0, 0),
        Some([255, 0, 0, 255]),
        "RGB555 pure red"
    );
    assert_eq!(
        decoded.pixel(1, 0),
        Some([0, 255, 0, 255]),
        "RGB555 pure green"
    );
    assert_eq!(
        decoded.pixel(2, 0),
        Some([0, 0, 255, 255]),
        "RGB555 pure blue"
    );
    assert_eq!(
        decoded.pixel(3, 0),
        Some([255, 255, 255, 255]),
        "RGB555 pure white"
    );

    // 16-bit A1R5G5B5 with alpha_bits == 1
    let mut alpha1 = Vec::new();
    alpha1.extend_from_slice(&build_tga_header(0, 0, 2, 2, 1, 16, 0x21));
    alpha1.extend_from_slice(&0x7c00_u16.to_le_bytes()); // alpha bit 0
    alpha1.extend_from_slice(&0xfc00_u16.to_le_bytes()); // alpha bit 1
    let decoded_a1 = must_decode(decode_tga(&alpha1), "decode 16-bit A1R5G5B5 TGA");
    assert_eq!(
        decoded_a1.pixel(0, 0),
        Some([255, 0, 0, 0]),
        "A1R5G5B5 transparent red"
    );
    assert_eq!(
        decoded_a1.pixel(1, 0),
        Some([255, 0, 0, 255]),
        "A1R5G5B5 opaque red"
    );
}

#[test]
fn tga_decode_24bit_bgr_32bit_bgra_and_origin_flips() {
    // 2x2 bottom-origin 24-bit BGR:
    // File row 0 (image bottom): (10,20,30), (40,50,60) -> BGR [30,20,10], [60,50,40]
    // File row 1 (image top):    (70,80,90), (100,110,120) -> BGR [90,80,70], [120,110,100]
    let mut bgr_bottom = Vec::new();
    bgr_bottom.extend_from_slice(&build_tga_header(0, 0, 2, 2, 2, 24, 0x00));
    bgr_bottom.extend_from_slice(&[
        30, 20, 10, 60, 50, 40, // file row 0 -> dst y=1
        90, 80, 70, 120, 110, 100, // file row 1 -> dst y=0
    ]);
    let img_bottom = must_decode(decode_tga(&bgr_bottom), "decode 24-bit bottom-origin TGA");

    // Same visual image stored top-origin (descriptor & 0x20)
    let mut bgr_top = Vec::new();
    bgr_top.extend_from_slice(&build_tga_header(0, 0, 2, 2, 2, 24, 0x20));
    bgr_top.extend_from_slice(&[
        90, 80, 70, 120, 110, 100, // file row 0 -> dst y=0
        30, 20, 10, 60, 50, 40, // file row 1 -> dst y=1
    ]);
    let img_top = must_decode(decode_tga(&bgr_top), "decode 24-bit top-origin TGA");

    assert_eq!(
        img_bottom, img_top,
        "bottom-origin and top-origin TGAs produce identical top-down RGBA"
    );
    assert_eq!(
        img_bottom.pixel(0, 0),
        Some([70, 80, 90, 255]),
        "top-left RGB matches"
    );
    assert_eq!(
        img_bottom.pixel(1, 0),
        Some([100, 110, 120, 255]),
        "top-right RGB matches"
    );
    assert_eq!(
        img_bottom.pixel(0, 1),
        Some([10, 20, 30, 255]),
        "bottom-left RGB matches"
    );
    assert_eq!(
        img_bottom.pixel(1, 1),
        Some([40, 50, 60, 255]),
        "bottom-right RGB matches"
    );

    // Same visual image stored top-right origin (0x20 | 0x10)
    let mut bgr_top_right = Vec::new();
    bgr_top_right.extend_from_slice(&build_tga_header(0, 0, 2, 2, 2, 24, 0x30));
    bgr_top_right.extend_from_slice(&[
        120, 110, 100, 90, 80, 70, // reversed top row
        60, 50, 40, 30, 20, 10, // reversed bottom row
    ]);
    let img_top_right = must_decode(decode_tga(&bgr_top_right), "decode 24-bit top-right TGA");
    assert_eq!(
        img_top_right, img_top,
        "right-to-left TGA origin bit flips columns cleanly"
    );

    // 32-bit BGRA with explicit alpha channel (including attr == 0 like Q3A pjgrate1.tga)
    let mut bgra = Vec::new();
    bgra.extend_from_slice(&build_tga_header(0, 0, 2, 2, 1, 32, 0x00));
    bgra.extend_from_slice(&[
        11, 22, 33, 44, // pixel 0: RGBA [33, 22, 11, 44]
        55, 66, 77, 0, // pixel 1: RGBA [77, 66, 55, 0]
    ]);
    let img32 = must_decode(decode_tga(&bgra), "decode 32-bit BGRA TGA");
    assert_eq!(
        img32.pixel(0, 0),
        Some([33, 22, 11, 44]),
        "32-bit BGRA swaps B/R and keeps alpha"
    );
    assert_eq!(
        img32.pixel(1, 0),
        Some([77, 66, 55, 0]),
        "32-bit BGRA keeps zero alpha even with attr == 0"
    );
}

#[test]
fn tga_decode_rle_type10_and_type11_spanning_rows() {
    // 3x2 bottom-origin 32-bit RLE (type 10):
    // Run of 4 pixels spanning from row 0 across into row 1, then raw packet of 2 pixels.
    // File storage pixels:
    //   0,1,2 (bottom row y=1) = [200, 100, 50, 128]
    //   3 (top row y=0, x=0)   = [200, 100, 50, 128]
    //   4 (top row y=0, x=1)   = [10, 20, 30, 255]
    //   5 (top row y=0, x=2)   = [40, 50, 60, 0]
    let mut rle = Vec::new();
    rle.extend_from_slice(&build_tga_header(0, 0, 10, 3, 2, 32, 0x08));
    rle.push(0x80 | 3); // RLE run of 4
    rle.extend_from_slice(&[50, 100, 200, 128]); // BGRA
    rle.push(1); // Raw packet of 2
    rle.extend_from_slice(&[30, 20, 10, 255, 60, 50, 40, 0]);
    // Append a 26-byte TGA 2.0 footer to verify trailing metadata is ignored
    rle.extend_from_slice(&[0_u8; 8]);
    rle.extend_from_slice(b"TRUEVISION-XFILE.\0");

    let img = must_decode(decode_tga(&rle), "decode type 10 RLE 32-bit TGA");
    assert_eq!((img.width, img.height), (3, 2), "RLE TGA dims");
    assert_eq!(
        img.pixel(0, 1),
        Some([200, 100, 50, 128]),
        "bottom-left run pixel"
    );
    assert_eq!(
        img.pixel(2, 1),
        Some([200, 100, 50, 128]),
        "bottom-right run pixel"
    );
    assert_eq!(
        img.pixel(0, 0),
        Some([200, 100, 50, 128]),
        "run wrapped into top-left pixel"
    );
    assert_eq!(
        img.pixel(1, 0),
        Some([10, 20, 30, 255]),
        "first raw pixel after run"
    );
    assert_eq!(
        img.pixel(2, 0),
        Some([40, 50, 60, 0]),
        "second raw pixel after run"
    );

    // Type 11: 8-bit RLE grayscale, 4x1 top-origin
    let mut rle_gray = Vec::new();
    rle_gray.extend_from_slice(&build_tga_header(0, 0, 11, 4, 1, 8, 0x20));
    rle_gray.extend_from_slice(&[0x80 | 2, 77, 0x00, 222]); // 3x77 then 1x222
    let gray = must_decode(decode_tga(&rle_gray), "decode type 11 RLE grayscale TGA");
    assert_eq!(
        gray.pixel(0, 0),
        Some([77, 77, 77, 255]),
        "type 11 gray run pixel"
    );
    assert_eq!(
        gray.pixel(2, 0),
        Some([77, 77, 77, 255]),
        "type 11 gray run end pixel"
    );
    assert_eq!(
        gray.pixel(3, 0),
        Some([222, 222, 222, 255]),
        "type 11 gray raw pixel"
    );
}

#[test]
fn tga_decode_error_cases() {
    assert_eq!(
        decode_tga(&[0_u8; 17]),
        Err(ImageDecodeError::Truncated),
        "short TGA header fails with Truncated"
    );

    // Truncated ID field
    let trunc_id = build_tga_header(10, 0, 2, 1, 1, 24, 0);
    assert_eq!(
        decode_tga(&trunc_id),
        Err(ImageDecodeError::Truncated),
        "truncated TGA ID field fails with Truncated"
    );

    // Truncated uncompressed pixel payload
    let mut trunc_pix = build_tga_header(0, 0, 2, 2, 2, 24, 0).to_vec();
    trunc_pix.extend_from_slice(&[0_u8; 11]); // need 12
    assert_eq!(
        decode_tga(&trunc_pix),
        Err(ImageDecodeError::Truncated),
        "truncated uncompressed TGA payload fails with Truncated"
    );

    // Truncated RLE stream
    let mut trunc_rle = build_tga_header(0, 0, 10, 2, 1, 24, 0).to_vec();
    trunc_rle.extend_from_slice(&[0x80, 1, 2]); // missing 3rd byte of BGR
    assert_eq!(
        decode_tga(&trunc_rle),
        Err(ImageDecodeError::Truncated),
        "truncated RLE TGA packet fails with Truncated"
    );

    // RLE run overflow
    let mut overflow_rle = build_tga_header(0, 0, 10, 2, 1, 24, 0).to_vec();
    overflow_rle.extend_from_slice(&[0x80 | 4, 1, 2, 3]); // 5 pixels into 2-pixel image
    assert_eq!(
        decode_tga(&overflow_rle),
        Err(ImageDecodeError::RleOverflow),
        "oversized RLE TGA run fails with RleOverflow"
    );

    // Unsupported colormap / image type / bpp
    assert_eq!(
        decode_tga(&build_tga_header(0, 1, 1, 2, 2, 8, 0)),
        Err(ImageDecodeError::UnsupportedFormat),
        "colormapped TGA rejected as UnsupportedFormat"
    );
    assert_eq!(
        decode_tga(&build_tga_header(0, 0, 2, 2, 2, 8, 0)),
        Err(ImageDecodeError::UnsupportedFormat),
        "8-bit type-2 TGA rejected as UnsupportedFormat"
    );

    // Zero dimensions
    assert_eq!(
        decode_tga(&build_tga_header(0, 0, 2, 0, 4, 24, 0)),
        Err(ImageDecodeError::InvalidDimensions),
        "zero-width TGA rejected as InvalidDimensions"
    );

    // Verify Display and Error trait on all variants
    let variants = [
        ImageDecodeError::Truncated,
        ImageDecodeError::InvalidHeader,
        ImageDecodeError::UnsupportedFormat,
        ImageDecodeError::InvalidDimensions,
        ImageDecodeError::RleOverflow,
    ];
    for err in variants {
        let msg = err.to_string();
        assert!(!msg.is_empty(), "Display output is non-empty for {err:?}");
        assert!(
            err.source().is_none(),
            "leaf decode error has no inner source for {err:?}"
        );
    }
}

#[test]
fn bmp_decode_8bit_paletted_24bit_padded_32bit_and_top_down() {
    // 1) 8-bit paletted BMP with odd width (5x2 -> 4-byte padded row stride = 8)
    let palette = [
        [0, 0, 255, 0],     // idx 0: Red (BGR0)
        [0, 255, 0, 0],     // idx 1: Green
        [255, 0, 0, 0],     // idx 2: Blue
        [200, 150, 100, 0], // idx 3: RGB(100, 150, 200)
    ];
    let pal_rows = [
        0, 1, 2, 3, 0, 0xaa, 0xbb, 0xcc, // bottom row (y=1) + 3 padding bytes
        3, 2, 1, 0, 3, 0x11, 0x22, 0x33, // top row (y=0) + 3 padding bytes
    ];
    let bmp8 = build_bmp(5, 2, 8, &palette, &pal_rows);
    let img8 = must_decode(decode_bmp(&bmp8), "decode 8-bit paletted BMP");
    assert_eq!((img8.width, img8.height), (5, 2), "8-bit BMP dims");
    assert_eq!(
        img8.pixel(0, 0),
        Some([100, 150, 200, 255]),
        "8-bit BMP top-left palette lookup"
    );
    assert_eq!(
        img8.pixel(3, 0),
        Some([255, 0, 0, 255]),
        "8-bit BMP top row idx 0"
    );
    assert_eq!(
        img8.pixel(0, 1),
        Some([255, 0, 0, 255]),
        "8-bit BMP bottom-left idx 0"
    );
    assert_eq!(
        img8.pixel(2, 1),
        Some([0, 0, 255, 255]),
        "8-bit BMP bottom row idx 2"
    );

    // 2) 24-bit BGR BMP with odd width (3x2 -> raw 9 bytes + 3 pad bytes = 12 stride)
    let bgr_bottom_rows = [
        // file row 0 -> y=1 (bottom)
        1, 2, 3, 4, 5, 6, 7, 8, 9, 0xde, 0xad, 0xbe, // file row 1 -> y=0 (top)
        10, 20, 30, 40, 50, 60, 70, 80, 90, 0xfe, 0xed, 0xfa,
    ];
    let bmp24_bottom = build_bmp(3, 2, 24, &[], &bgr_bottom_rows);
    let img24_bottom = must_decode(decode_bmp(&bmp24_bottom), "decode 24-bit bottom-up BMP");

    // Same visual image with negative height (-2 = top-down)
    let bgr_top_rows = [
        10, 20, 30, 40, 50, 60, 70, 80, 90, 0, 0, 0, // y=0
        1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 0, 0, // y=1
    ];
    let bmp24_top = build_bmp(3, -2, 24, &[], &bgr_top_rows);
    let img24_top = must_decode(decode_bmp(&bmp24_top), "decode 24-bit top-down BMP");

    assert_eq!(
        img24_bottom, img24_top,
        "positive (bottom-up) and negative (top-down) BMP heights match"
    );
    assert_eq!(
        img24_bottom.pixel(0, 0),
        Some([30, 20, 10, 255]),
        "24-bit BMP top-left BGR->RGBA"
    );
    assert_eq!(
        img24_bottom.pixel(2, 1),
        Some([9, 8, 7, 255]),
        "24-bit BMP bottom-right skips row padding"
    );

    // 3) 32-bit BGRA BMP preserving alpha
    let bgra_rows = [
        15, 25, 35, 45, 55, 65, 75, 85, // y=0 (negative height)
        95, 105, 115, 0, 125, 135, 145, 255, // y=1
    ];
    let bmp32 = build_bmp(2, -2, 32, &[], &bgra_rows);
    let img32 = must_decode(decode_bmp(&bmp32), "decode 32-bit BGRA BMP");
    assert_eq!(
        img32.pixel(0, 0),
        Some([35, 25, 15, 45]),
        "32-bit BMP pixel (0,0)"
    );
    assert_eq!(
        img32.pixel(0, 1),
        Some([115, 105, 95, 0]),
        "32-bit BMP pixel (0,1) keeps alpha 0"
    );
    assert_eq!(
        img32.pixel(1, 1),
        Some([145, 135, 125, 255]),
        "32-bit BMP pixel (1,1)"
    );

    // 4) 16-bit RGB555 BMP with odd width (1x1 -> 2 bytes + 2 pad bytes = 4 stride)
    let mut rgb555_rows = Vec::new();
    rgb555_rows.extend_from_slice(&0x03e0_u16.to_le_bytes()); // pure green
    rgb555_rows.extend_from_slice(&[0, 0]); // padding
    let bmp16 = build_bmp(1, 1, 16, &[], &rgb555_rows);
    let img16 = must_decode(decode_bmp(&bmp16), "decode 16-bit RGB555 BMP");
    assert_eq!(
        img16.pixel(0, 0),
        Some([0, 255, 0, 255]),
        "16-bit RGB555 BMP pure green"
    );
}

#[test]
fn bmp_decode_error_cases() {
    assert_eq!(
        decode_bmp(&[0_u8; 53]),
        Err(ImageDecodeError::Truncated),
        "short BMP header fails with Truncated"
    );

    let mut bad_magic = build_bmp(1, 1, 24, &[], &[0, 0, 0, 0]);
    bad_magic[0] = b'X';
    assert_eq!(
        decode_bmp(&bad_magic),
        Err(ImageDecodeError::InvalidHeader),
        "bad BMP magic fails with InvalidHeader"
    );

    let mut compressed = build_bmp(1, 1, 24, &[], &[0, 0, 0, 0]);
    compressed[30] = 1; // BI_RLE8
    assert_eq!(
        decode_bmp(&compressed),
        Err(ImageDecodeError::UnsupportedFormat),
        "compressed BMP fails with UnsupportedFormat"
    );

    let bmp4 = build_bmp(2, 2, 4, &[], &[0; 8]);
    assert_eq!(
        decode_bmp(&bmp4),
        Err(ImageDecodeError::UnsupportedFormat),
        "4-bit BMP fails with UnsupportedFormat"
    );

    let zero_w = build_bmp(0, 2, 24, &[], &[]);
    assert_eq!(
        decode_bmp(&zero_w),
        Err(ImageDecodeError::InvalidDimensions),
        "zero-width BMP fails with InvalidDimensions"
    );

    let valid = build_bmp(3, 2, 24, &[], &[0; 24]);
    assert_eq!(
        decode_bmp(&valid[..valid.len() - 1]),
        Err(ImageDecodeError::Truncated),
        "truncated BMP scanlines fail with Truncated"
    );
}

#[test]
fn pcx_decode_rle_with_vga_palette_and_scanline_padding() {
    let mut palette = [[0_u8; 3]; 256];
    palette[1] = [255, 10, 20];
    palette[2] = [30, 255, 40];
    palette[200] = [50, 60, 255]; // >= 0xc0 requires RLE escape [0xc1, 200]
    palette[255] = [250, 240, 230];

    // 5x2 image using non-zero window (xmin=10, xmax=14, ymin=4, ymax=5),
    // even bytes_per_line=6 (1 padding byte per row):
    // Row 0: [1, 1, 1, 200, 2, pad=0] -> RLE: 0xc3, 1, 0xc1, 200, 2, 0
    // Row 1: [255, 255, 2, 2, 1, pad=0] -> RLE: 0xc2, 255, 0xc2, 2, 1, 0
    let rle = [
        0xc3, 1, 0xc1, 200, 2, 0, // row 0 (6 bytes)
        0xc2, 255, 0xc2, 2, 1, 0, // row 1 (6 bytes)
    ];
    let pcx = build_pcx(10, 4, 14, 5, 6, &rle, &palette);
    let img = must_decode(decode_pcx(&pcx), "decode synthetic RLE PCX");

    assert_eq!((img.width, img.height), (5, 2), "PCX window dimensions");
    assert_eq!(
        img.pixel(0, 0),
        Some([255, 10, 20, 255]),
        "PCX row 0 RLE run start"
    );
    assert_eq!(
        img.pixel(2, 0),
        Some([255, 10, 20, 255]),
        "PCX row 0 RLE run end"
    );
    assert_eq!(
        img.pixel(3, 0),
        Some([50, 60, 255, 255]),
        "PCX index >= 0xc0 decoded via [0xc1, 200]"
    );
    assert_eq!(
        img.pixel(4, 0),
        Some([30, 255, 40, 255]),
        "PCX row 0 literal pixel"
    );
    assert_eq!(
        img.pixel(0, 1),
        Some([250, 240, 230, 255]),
        "PCX row 1 starts after scanline padding byte"
    );
    assert_eq!(
        img.pixel(4, 1),
        Some([255, 10, 20, 255]),
        "PCX row 1 final pixel"
    );
}

#[test]
fn pcx_decode_error_cases() {
    let palette = [[128_u8; 3]; 256];

    assert_eq!(
        decode_pcx(&[0_u8; 127]),
        Err(ImageDecodeError::Truncated),
        "short PCX header fails with Truncated"
    );

    let mut bad_mfg = build_pcx(0, 0, 1, 1, 2, &[0xc4, 0], &palette);
    bad_mfg[0] = 0x0b;
    assert_eq!(
        decode_pcx(&bad_mfg),
        Err(ImageDecodeError::InvalidHeader),
        "wrong PCX manufacturer fails with InvalidHeader"
    );

    let mut bad_ver = build_pcx(0, 0, 1, 1, 2, &[0xc4, 0], &palette);
    bad_ver[1] = 2;
    assert_eq!(
        decode_pcx(&bad_ver),
        Err(ImageDecodeError::UnsupportedFormat),
        "non-v5 PCX fails with UnsupportedFormat"
    );

    let inverted = build_pcx(5, 0, 2, 1, 2, &[], &palette);
    assert_eq!(
        decode_pcx(&inverted),
        Err(ImageDecodeError::InvalidDimensions),
        "xmax < xmin PCX fails with InvalidDimensions"
    );

    // RLE run writes 10 bytes into 2x2 (4-byte) buffer
    let overflow = build_pcx(0, 0, 1, 1, 2, &[0xc0 | 0x0a, 1], &palette);
    assert_eq!(
        decode_pcx(&overflow),
        Err(ImageDecodeError::RleOverflow),
        "PCX RLE run past image end fails with RleOverflow"
    );

    // Missing/corrupt 0x0c palette marker
    let mut bad_marker = build_pcx(0, 0, 1, 1, 2, &[0xc4, 0], &palette);
    let marker_pos = bad_marker.len() - 769;
    bad_marker[marker_pos] = 0x00;
    assert_eq!(
        decode_pcx(&bad_marker),
        Err(ImageDecodeError::InvalidHeader),
        "missing 0x0c PCX palette marker fails with InvalidHeader"
    );

    // Truncated palette trailer
    let valid = build_pcx(0, 0, 1, 1, 2, &[0xc4, 0], &palette);
    assert_eq!(
        decode_pcx(&valid[..valid.len() - 50]),
        Err(ImageDecodeError::Truncated),
        "truncated PCX VGA palette fails with Truncated"
    );
}

#[test]
fn real_pak0_tga_textures_match_image_proc_decoder_pixel_for_pixel() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    let pak0_path = basedir.join("pak0.pk3");
    if !pak0_path.is_file() {
        return;
    }

    let paks = must_decode(PakSet::open(basedir), "open baseq3 pak archives");
    let test_textures = [
        "gfx/2d/bigchars.tga",
        "gfx/2d/numbers/zero_32b.tga",
        "gfx/2d/crosshaira.tga",
        "icons/iconh_red.tga",
        "textures/base_floor/pjgrate1.tga",
        "textures/base_floor/pjgrate2.tga",
        "textures/ctf/test2_r.tga",
        "textures/base_door/quake3sign.tga",
        "textures/base_door/shinymetaldoor.tga",
        "textures/base_floor/clangspot2.tga",
        "models/players/anarki/anarki.tga",
        "menu/art/slider2.tga",
    ];

    let mut verified_count = 0_usize;
    for path in test_textures {
        let Some(raw_bytes) = must_decode(paks.read_file(path), path) else {
            panic!("expected {path} to exist in baseq3 paks");
        };
        let native = must_decode(decode_tga(&raw_bytes), path);
        let reference = must_decode(decode_rgba_image(&raw_bytes), path);

        assert_eq!(native.width, reference.width, "width parity for {path}");
        assert_eq!(native.height, reference.height, "height parity for {path}");
        assert_eq!(
            native.data, reference.rgba,
            "pixel-for-pixel RGBA parity for {path}"
        );
        verified_count += 1;
    }
    assert!(
        verified_count >= 12,
        "verified at least 12 real Q3A TGA textures from pak0.pk3"
    );

    // Exercise mipmap pyramid build on a real decoded Q3A texture
    let Some(bigchars_bytes) = must_decode(
        paks.read_file("gfx/2d/bigchars.tga"),
        "read gfx/2d/bigchars.tga",
    ) else {
        panic!("expected gfx/2d/bigchars.tga in baseq3 paks");
    };
    let bigchars = must_decode(decode_tga(&bigchars_bytes), "decode bigchars.tga");
    let chain = build_mipmap_chain(
        &bigchars,
        MipFilter::Kaiser4x4,
        1,
        1024,
        MipColorMode::Normal,
    );
    assert!(
        !chain.is_empty(),
        "real bigchars mipmap chain must be non-empty"
    );
    assert_eq!(
        (chain[0].width, chain[0].height),
        (bigchars.width >> 1, bigchars.height >> 1),
        "picmip=1 halves level-0 dimensions of bigchars"
    );
    let Some(last) = chain.last() else {
        panic!("non-empty mipmap chain must have a final level");
    };
    assert_eq!(
        (last.width, last.height),
        (1, 1),
        "mipmap chain terminates at 1x1"
    );
}

#[test]
fn power_of_two_and_upload_dimensions_match_upload32() {
    assert_eq!(next_power_of_two(0), 1, "POT(0) == 1");
    assert_eq!(next_power_of_two(1), 1, "POT(1) == 1");
    assert_eq!(next_power_of_two(2), 2, "POT(2) == 2");
    assert_eq!(next_power_of_two(3), 4, "POT(3) == 4");
    assert_eq!(next_power_of_two(128), 128, "POT(128) == 128");
    assert_eq!(next_power_of_two(129), 256, "POT(129) == 256");
    assert_eq!(
        next_power_of_two(u32::MAX),
        1_u32 << 31,
        "POT(u32::MAX) saturates at 2^31"
    );

    assert_eq!(
        compute_upload_dimensions(300, 200, 0, 1024, RoundMode::RoundUp),
        (512, 256),
        "NPOT rounds up under RoundUp"
    );
    assert_eq!(
        compute_upload_dimensions(300, 200, 0, 1024, RoundMode::RoundDown),
        (256, 128),
        "NPOT rounds down under RoundDown"
    );
    assert_eq!(
        compute_upload_dimensions(256, 128, 0, 1024, RoundMode::RoundDown),
        (256, 128),
        "exact POT is unchanged by RoundDown"
    );
    assert_eq!(
        compute_upload_dimensions(256, 128, 2, 1024, RoundMode::RoundUp),
        (64, 32),
        "picmip=2 shifts both dimensions right by 2"
    );
    assert_eq!(
        compute_upload_dimensions(256, 128, 40, 1024, RoundMode::RoundUp),
        (1, 1),
        "huge picmip clamps cleanly to 1x1 without shift overflow"
    );
    assert_eq!(
        compute_upload_dimensions(1024, 512, 0, 256, RoundMode::RoundUp),
        (256, 128),
        "max_tex_size halves both axes equally to preserve aspect ratio"
    );
    assert_eq!(
        compute_upload_dimensions(1024, 2, 0, 256, RoundMode::RoundUp),
        (256, 1),
        "narrow strip clamps minor axis to 1 instead of 0 under max_tex_size"
    );
    assert_eq!(
        compute_upload_dimensions(0, 64, 0, 1024, RoundMode::RoundUp),
        (0, 0),
        "zero dimension yields (0, 0)"
    );
}

#[test]
fn resample_rgba_and_mipmap_box_2x2_match_tr_image() {
    let src = DecodedRgba {
        width: 2,
        height: 2,
        data: vec![
            10, 20, 30, 255, // (0,0)
            50, 60, 70, 255, // (1,0)
            90, 100, 110, 255, // (0,1)
            130, 140, 150, 255, // (1,1)
        ],
    };

    let up = resample_rgba(&src, 4, 4);
    let ref_up = resample_texture(&RgbaImageData::from(src.clone()), 2, 2, 4, 4);
    assert_eq!(
        up,
        DecodedRgba::from(ref_up),
        "resample_rgba matches image_proc::resample_texture"
    );

    let down = resample_rgba(&up, 2, 2);
    assert_eq!(down, src, "4x4 -> 2x2 resample round-trips cleanly");

    let empty = resample_rgba(&src, 0, 4);
    assert_eq!(
        empty,
        DecodedRgba::default(),
        "zero target dimension returns empty DecodedRgba"
    );

    // 4x4 -> 2x2 box mipmap
    let mut grad = Vec::with_capacity(4 * 4 * 4);
    for y in 0..4_u8 {
        for x in 0..4_u8 {
            let v = y * 16 + x * 4;
            grad.extend_from_slice(&[v, v + 1, v + 2, 255]);
        }
    }
    let img4 = DecodedRgba {
        width: 4,
        height: 4,
        data: grad,
    };
    let mip2 = mipmap_box_2x2(&img4);
    let ref_mip2 = mip_map(&RgbaImageData::from(img4));
    assert_eq!(
        mip2,
        DecodedRgba::from(ref_mip2),
        "mipmap_box_2x2 matches image_proc::mip_map"
    );
    assert_eq!(
        mip2.pixel(0, 0),
        Some([10, 11, 12, 255]),
        "top-left 2x2 block exact average"
    );

    // 1x4 vertical strip -> 1x2
    let vstrip = DecodedRgba {
        width: 1,
        height: 4,
        data: vec![
            10, 20, 30, 40, // (0,0)
            30, 40, 50, 60, // (0,1)
            100, 120, 140, 160, // (0,2)
            200, 220, 240, 250, // (0,3)
        ],
    };
    let vhalf = mipmap_box_2x2(&vstrip);
    assert_eq!((vhalf.width, vhalf.height), (1, 2), "1x4 strip mips to 1x2");
    assert_eq!(
        vhalf.pixel(0, 0),
        Some([20, 30, 40, 50]),
        "1x4 strip top pair avg"
    );
    assert_eq!(
        vhalf.pixel(0, 1),
        Some([150, 170, 190, 205]),
        "1x4 strip bottom pair avg"
    );

    // 4x1 horizontal strip -> 2x1 -> 1x1 -> 1x1 idempotent
    let hstrip = DecodedRgba {
        width: 4,
        height: 1,
        data: vec![
            0, 10, 20, 255, // (0,0)
            100, 110, 120, 255, // (1,0)
            200, 210, 220, 255, // (2,0)
            250, 250, 250, 255, // (3,0)
        ],
    };
    let hhalf = mipmap_box_2x2(&hstrip);
    assert_eq!((hhalf.width, hhalf.height), (2, 1), "4x1 strip mips to 2x1");
    assert_eq!(
        hhalf.pixel(0, 0),
        Some([50, 60, 70, 255]),
        "4x1 strip left pair avg"
    );
    assert_eq!(
        hhalf.pixel(1, 0),
        Some([225, 230, 235, 255]),
        "4x1 strip right pair avg"
    );
    let one = mipmap_box_2x2(&hhalf);
    assert_eq!((one.width, one.height), (1, 1), "2x1 strip mips to 1x1");
    assert_eq!(
        mipmap_box_2x2(&one),
        one,
        "1x1 mipmap_box_2x2 is idempotent"
    );
}

#[test]
fn mipmap_4x4_exact_kernel_weights_and_strips() {
    // Impulse test on opaque 4x4 image: single bright pixel [180, 72, 36, 255] at (0,0),
    // rest [0, 0, 0, 255].
    // For output (0,0), source (0,0) sits at kernel position (ky=1, kx=1) with weight 4/36 = 1/9.
    // For output (1,0), taps sx=[1,2,3,0], sy=[3,0,1,2], so (0,0) sits at (ky=1, kx=3) weight 2/36.
    // For output (0,1), (0,0) sits at (ky=3, kx=1) weight 2/36.
    // For output (1,1), (0,0) sits at (ky=3, kx=3) weight 1/36.
    let mut impulse_data = vec![0_u8; 4 * 4 * 4];
    for px in impulse_data.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    impulse_data[0] = 180;
    impulse_data[1] = 72;
    impulse_data[2] = 36;
    let impulse = DecodedRgba {
        width: 4,
        height: 4,
        data: impulse_data,
    };

    let impulse_mip = mipmap_4x4(&impulse);
    assert_eq!(
        (impulse_mip.width, impulse_mip.height),
        (2, 2),
        "4x4 -> 2x2 dimensions"
    );
    assert_eq!(
        impulse_mip.pixel(0, 0),
        Some([20, 8, 4, 255]),
        "weight 4/36 impulse response at (0,0)"
    );
    assert_eq!(
        impulse_mip.pixel(1, 0),
        Some([10, 4, 2, 255]),
        "weight 2/36 impulse response at (1,0)"
    );
    assert_eq!(
        impulse_mip.pixel(0, 1),
        Some([10, 4, 2, 255]),
        "weight 2/36 impulse response at (0,1)"
    );
    assert_eq!(
        impulse_mip.pixel(1, 1),
        Some([5, 2, 1, 255]),
        "weight 1/36 impulse response at (1,1)"
    );

    // Strip handling (4x1 -> 2x1 -> 1x1) and 1x1 idempotence
    let strip = DecodedRgba {
        width: 4,
        height: 1,
        data: [100, 150, 200, 255].repeat(4),
    };
    let s2 = mipmap_4x4(&strip);
    assert_eq!((s2.width, s2.height), (2, 1), "4x1 strip mips to 2x1");
    assert_eq!(
        s2.pixel(0, 0),
        Some([100, 150, 200, 255]),
        "uniform strip preserves exact color"
    );
    let s1 = mipmap_4x4(&s2);
    assert_eq!((s1.width, s1.height), (1, 1), "2x1 strip mips to 1x1");
    assert_eq!(mipmap_4x4(&s1), s1, "1x1 mipmap_4x4 is idempotent");
}

#[test]
fn mipmap_4x4_alpha_aware_normalization_prevents_fringe_bleed() {
    // Left half opaque red [255, 0, 0, 255], right half fully transparent black [0, 0, 0, 0].
    // Every output pixel must keep R=255 (no dark fringe bleed from transparent black),
    // while alpha is filtered cleanly by the 4x4 kernel.
    let mut cutout_data = Vec::with_capacity(4 * 4 * 4);
    for _y in 0..4 {
        for x in 0..4 {
            if x < 2 {
                cutout_data.extend_from_slice(&[255, 0, 0, 255]);
            } else {
                cutout_data.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    let cutout = DecodedRgba {
        width: 4,
        height: 4,
        data: cutout_data,
    };
    let filtered = mipmap_4x4(&cutout);
    assert_eq!(
        (filtered.width, filtered.height),
        (2, 2),
        "cutout 4x4 -> 2x2"
    );
    for y in 0..2 {
        for x in 0..2 {
            let Some([red, green, blue, alpha]) = filtered.pixel(x, y) else {
                panic!("pixel ({x},{y}) must exist");
            };
            assert_eq!(
                (red, green, blue),
                (255, 0, 0),
                "alpha-aware normalization preserves pure red with zero dark fringe at ({x},{y})"
            );
            assert!(
                alpha > 0 && alpha < 255,
                "filtered alpha is intermediate on cutout boundary at ({x},{y}), got {alpha}"
            );
        }
    }

    // All-zero alpha fallback does not divide by zero
    let invisible = DecodedRgba {
        width: 4,
        height: 4,
        data: [72, 108, 144, 0].repeat(16),
    };
    let invisible_mip = mipmap_4x4(&invisible);
    assert_eq!(
        invisible_mip.pixel(0, 0),
        Some([72, 108, 144, 0]),
        "all-zero alpha falls back cleanly to unweighted 4x4 average"
    );
}

#[test]
fn build_mipmap_chain_debug_tint_cycles_rgb_and_preserves_alpha() {
    let white16x8 = DecodedRgba {
        width: 16,
        height: 8,
        data: [255, 255, 255, 200].repeat(16 * 8),
    };
    let tinted = build_mipmap_chain(
        &white16x8,
        MipFilter::Box2x2,
        0,
        1024,
        MipColorMode::DebugTint,
    );
    let dims: Vec<(u32, u32)> = tinted.iter().map(|m| (m.width, m.height)).collect();
    assert_eq!(
        dims,
        vec![(16, 8), (8, 4), (4, 2), (2, 1), (1, 1)],
        "full mip chain dimensions down to 1x1"
    );

    // Level 0 is untouched
    assert_eq!(
        tinted[0].pixel(0, 0),
        Some([255, 255, 255, 200]),
        "level 0 is untinted"
    );
    // Level 1 matches exact R_BlendOverTexture with MIP_BLEND_COLORS[1] (red)
    let mut manual_lvl1 = DecodedRgba {
        width: 1,
        height: 1,
        data: vec![255, 255, 255, 200],
    };
    blend_over_texture(&mut manual_lvl1, MIP_BLEND_COLORS[1]);
    assert_eq!(
        tinted[1].pixel(0, 0),
        manual_lvl1.pixel(0, 0),
        "level 1 matches exact R_BlendOverTexture red tint"
    );
    assert_eq!(
        tinted[1].pixel(0, 0),
        Some([127, 63, 63, 200]),
        "level 1 red tint preserves alpha and matches >> 9 fixed point"
    );

    // Level 2 is green-dominant, level 3 blue-dominant, level 4 red-dominant
    let Some([r2, g2, b2, a2]) = tinted[2].pixel(0, 0) else {
        panic!("level 2 pixel missing");
    };
    assert!(
        g2 > r2 && g2 > b2 && a2 == 200,
        "level 2 has green debug tint and preserved alpha: [{r2},{g2},{b2},{a2}]"
    );
    let Some([r3, g3, b3, a3]) = tinted[3].pixel(0, 0) else {
        panic!("level 3 pixel missing");
    };
    assert!(
        b3 > r3 && b3 > g3 && a3 == 200,
        "level 3 has blue debug tint and preserved alpha: [{r3},{g3},{b3},{a3}]"
    );
    let Some([r4, g4, b4, a4]) = tinted[4].pixel(0, 0) else {
        panic!("level 4 pixel missing");
    };
    assert!(
        r4 > g4 && r4 > b4 && a4 == 200,
        "level 4 cycles back to red debug tint and preserves alpha: [{r4},{g4},{b4},{a4}]"
    );
}

#[test]
fn build_mipmap_chain_handles_picmip_max_size_npot_and_empty() {
    let white16x8 = DecodedRgba {
        width: 16,
        height: 8,
        data: [255, 255, 255, 200].repeat(16 * 8),
    };
    // picmip=1 + Kaiser4x4 + Normal mode
    let picmipped = build_mipmap_chain(
        &white16x8,
        MipFilter::Kaiser4x4,
        1,
        1024,
        MipColorMode::Normal,
    );
    let pm_dims: Vec<(u32, u32)> = picmipped.iter().map(|m| (m.width, m.height)).collect();
    assert_eq!(
        pm_dims,
        vec![(8, 4), (4, 2), (2, 1), (1, 1)],
        "picmip=1 starts chain at 8x4 down to 1x1"
    );
    for (level, mip) in picmipped.iter().enumerate() {
        assert_eq!(
            mip.pixel(0, 0),
            Some([255, 255, 255, 200]),
            "Normal mode preserves uniform color at mip level {level}"
        );
    }

    // NPOT 6x3 resamples to 8x4, then capped by max_tex_size=4 to 4x2 -> 2x1 -> 1x1
    let npot = DecodedRgba {
        width: 6,
        height: 3,
        data: [64, 128, 192, 255].repeat(6 * 3),
    };
    let capped = build_mipmap_chain(&npot, MipFilter::Box2x2, 0, 4, MipColorMode::Normal);
    let capped_dims: Vec<(u32, u32)> = capped.iter().map(|m| (m.width, m.height)).collect();
    assert_eq!(
        capped_dims,
        vec![(4, 2), (2, 1), (1, 1)],
        "NPOT 6x3 resampled to 8x4 and capped by max_tex_size=4 starts at 4x2"
    );

    // Empty / invalid input guard
    let empty_chain = build_mipmap_chain(
        &DecodedRgba::default(),
        MipFilter::Box2x2,
        0,
        1024,
        MipColorMode::Normal,
    );
    assert!(
        empty_chain.is_empty(),
        "empty source image produces empty mipmap chain"
    );
}

#[test]
fn decoded_rgba_helpers_and_extra_decoder_edge_cases() {
    let valid = DecodedRgba::new(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    let Some(img) = valid else {
        panic!("valid 2x1 RGBA buffer should construct");
    };
    assert_eq!(img.pixel_count(), 2, "2x1 pixel_count == 2");
    assert_eq!(img.pixel(1, 0), Some([5, 6, 7, 8]), "in-bounds pixel");
    assert_eq!(img.pixel(2, 0), None, "out-of-bounds x returns None");
    assert_eq!(img.pixel(0, 1), None, "out-of-bounds y returns None");
    assert!(
        DecodedRgba::new(2, 2, vec![0; 8]).is_none(),
        "mismatched buffer length rejected by DecodedRgba::new"
    );
    let converted = RgbaImageData::from(img.clone());
    assert_eq!(
        DecodedRgba::from(converted),
        img,
        "DecodedRgba <-> RgbaImageData round-trip"
    );

    // TGA raw-packet overflow + 16-bit RLE
    let mut raw_overflow = build_tga_header(0, 0, 10, 2, 1, 16, 0x20).to_vec();
    raw_overflow.push(2); // raw packet of 3 pixels into 2-pixel image
    raw_overflow.extend_from_slice(&[0; 6]);
    assert_eq!(
        decode_tga(&raw_overflow),
        Err(ImageDecodeError::RleOverflow),
        "TGA raw packet exceeding image size returns RleOverflow"
    );

    let mut rle16 = build_tga_header(0, 0, 10, 2, 1, 16, 0x20).to_vec();
    rle16.push(0x80 | 1); // run of 2
    rle16.extend_from_slice(&0x001f_u16.to_le_bytes()); // pure blue
    let blue16 = must_decode(decode_tga(&rle16), "decode 16-bit RLE TGA");
    assert_eq!(
        blue16.pixel(0, 0),
        Some([0, 0, 255, 255]),
        "16-bit RLE TGA pixel 0"
    );
    assert_eq!(
        blue16.pixel(1, 0),
        Some([0, 0, 255, 255]),
        "16-bit RLE TGA pixel 1"
    );

    // BMP full 256-entry palette (colors_used == 0) + invalid DIB size / planes / truncated palette
    let mut full_pal = [[0_u8; 4]; 256];
    full_pal[255] = [10, 20, 30, 0]; // BGR0 -> RGB(30, 20, 10)
    let bmp_full = build_bmp(1, 1, 8, &full_pal, &[255, 0, 0, 0]);
    let decoded_full = must_decode(decode_bmp(&bmp_full), "decode 256-entry 8-bit BMP");
    assert_eq!(
        decoded_full.pixel(0, 0),
        Some([30, 20, 10, 255]),
        "256-entry BMP palette index 255"
    );
    assert_eq!(
        decode_bmp(&bmp_full[..54 + 500]),
        Err(ImageDecodeError::Truncated),
        "truncated 256-entry BMP palette returns Truncated"
    );

    let mut bad_planes = build_bmp(1, 1, 24, &[], &[0, 0, 0, 0]);
    bad_planes[26] = 2;
    assert_eq!(
        decode_bmp(&bad_planes),
        Err(ImageDecodeError::InvalidHeader),
        "BMP with planes != 1 fails with InvalidHeader"
    );

    // PCX bytes_per_line == 0 fallback + zero-length RLE run + narrow bytes_per_line rejection
    let mut pcx_pal = [[0_u8; 3]; 256];
    pcx_pal[7] = [11, 22, 33];
    // 2x1 image with bytes_per_line=0, containing a no-op 0xc0 run followed by two index-7 pixels
    let pcx_bpl0 = build_pcx(0, 0, 1, 0, 0, &[0xc0, 99, 7, 7], &pcx_pal);
    let img_bpl0 = must_decode(decode_pcx(&pcx_bpl0), "decode PCX with bytes_per_line=0");
    assert_eq!(
        img_bpl0.pixel(1, 0),
        Some([11, 22, 33, 255]),
        "PCX bytes_per_line=0 fallback and 0xc0 no-op run"
    );

    let pcx_narrow = build_pcx(0, 0, 3, 0, 2, &[0, 0], &pcx_pal);
    assert_eq!(
        decode_pcx(&pcx_narrow),
        Err(ImageDecodeError::InvalidHeader),
        "PCX bytes_per_line < width fails with InvalidHeader"
    );

    // PCX truncated mid-RLE right after count byte
    let mut pcx_trunc_rle = vec![0_u8; 128];
    pcx_trunc_rle[0] = 0x0a;
    pcx_trunc_rle[1] = 5;
    pcx_trunc_rle[2] = 1;
    pcx_trunc_rle[3] = 8;
    pcx_trunc_rle[8] = 3; // width = 4
    pcx_trunc_rle[65] = 1;
    pcx_trunc_rle.push(0xc4); // missing run value byte
    assert_eq!(
        decode_pcx(&pcx_trunc_rle),
        Err(ImageDecodeError::Truncated),
        "PCX truncated right after RLE count byte returns Truncated"
    );
}
