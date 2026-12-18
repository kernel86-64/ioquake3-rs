//! Integration tests for `ioq3_renderer::gl2_math`.

use std::f32::consts::FRAC_PI_2;

use ioq3_renderer::gl2_math::{
    DdsError, DdsFormat, MAT4_IDENTITY, calc_triangle_tangent_space, decode_bc4_block,
    decode_bc5_block, decode_dds_rgba, decode_dxt1_block, decode_dxt3_block, decode_dxt5_block,
    f32_to_half, half_to_f32, mat4_invert_affine, mat4_look_at, mat4_multiply, mat4_ortho,
    mat4_perspective, pack_color_u16, pack_normal_i16, pack_tangent_i16, pack_texcoord_i16,
    parse_dds_header, rgbm_decode, rgbm_encode, unpack_color_u16, unpack_normal_i16,
    unpack_tangent_i16, unpack_texcoord_i16, vec3_transform_dir, vec3_transform_point,
};

fn assert_approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected} +/- {tol}, got {actual}"
    );
}

fn assert_vec3_approx(actual: [f32; 3], expected: [f32; 3], tol: f32, label: &str) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= tol,
            "{label}[{i}]: expected {} +/- {tol}, got {}",
            expected[i],
            actual[i]
        );
    }
}

fn assert_mat4_approx(actual: &[f32; 16], expected: &[f32; 16], tol: f32, label: &str) {
    for i in 0..16 {
        assert!(
            (actual[i] - expected[i]).abs() <= tol,
            "{label}[{i}]: expected {} +/- {tol}, got {}",
            expected[i],
            actual[i]
        );
    }
}

/// Encode RGB565 from `(r5, g6, b5)` components.
const fn rgb565(r5: u16, g6: u16, b5: u16) -> u16 {
    ((r5 & 0x1f) << 11) | ((g6 & 0x3f) << 5) | (b5 & 0x1f)
}

/// Build a 128-byte legacy `FourCC` DDS header.
fn build_legacy_fourcc_header(
    width: u32,
    height: u32,
    fourcc: [u8; 4],
    mips: Option<u32>,
    caps2: u32,
) -> Vec<u8> {
    let mut buf = vec![0_u8; 128];
    buf[0..4].copy_from_slice(b"DDS ");
    buf[4..8].copy_from_slice(&124_u32.to_le_bytes());
    let mut flags = 0x0000_1007_u32;
    if let Some(mip_count) = mips {
        flags |= 0x0002_0000;
        buf[28..32].copy_from_slice(&mip_count.to_le_bytes());
    }
    buf[8..12].copy_from_slice(&flags.to_le_bytes());
    buf[12..16].copy_from_slice(&height.to_le_bytes());
    buf[16..20].copy_from_slice(&width.to_le_bytes());
    buf[76..80].copy_from_slice(&32_u32.to_le_bytes());
    buf[80..84].copy_from_slice(&0x0000_0004_u32.to_le_bytes()); // DDSPF_FOURCC
    buf[84..88].copy_from_slice(&fourcc);
    buf[108..112].copy_from_slice(&0x0000_1000_u32.to_le_bytes());
    buf[112..116].copy_from_slice(&caps2.to_le_bytes());
    buf
}

/// Build a 148-byte `DX10` extended DDS header.
fn build_dx10_header(
    width: u32,
    height: u32,
    dxgi_format: u32,
    mips: Option<u32>,
    misc_flag: u32,
) -> Vec<u8> {
    let mut buf = build_legacy_fourcc_header(width, height, *b"DX10", mips, 0);
    buf.extend_from_slice(&dxgi_format.to_le_bytes());
    buf.extend_from_slice(&3_u32.to_le_bytes()); // TEXTURE2D
    buf.extend_from_slice(&misc_flag.to_le_bytes());
    buf.extend_from_slice(&1_u32.to_le_bytes()); // arraySize
    buf.extend_from_slice(&0_u32.to_le_bytes()); // miscFlags2
    buf
}

/// Build a 128-byte uncompressed 32-bit RGBA/BGRA DDS header.
fn build_uncompressed_header(
    width: u32,
    height: u32,
    r_mask: u32,
    g_mask: u32,
    b_mask: u32,
    a_mask: u32,
) -> Vec<u8> {
    let mut buf = vec![0_u8; 128];
    buf[0..4].copy_from_slice(b"DDS ");
    buf[4..8].copy_from_slice(&124_u32.to_le_bytes());
    buf[8..12].copy_from_slice(&0x0000_1007_u32.to_le_bytes());
    buf[12..16].copy_from_slice(&height.to_le_bytes());
    buf[16..20].copy_from_slice(&width.to_le_bytes());
    buf[76..80].copy_from_slice(&32_u32.to_le_bytes());
    buf[80..84].copy_from_slice(&0x0000_0041_u32.to_le_bytes()); // DDSPF_RGB | DDSPF_ALPHAPIXELS
    buf[88..92].copy_from_slice(&32_u32.to_le_bytes());
    buf[92..96].copy_from_slice(&r_mask.to_le_bytes());
    buf[96..100].copy_from_slice(&g_mask.to_le_bytes());
    buf[100..104].copy_from_slice(&b_mask.to_le_bytes());
    buf[104..108].copy_from_slice(&a_mask.to_le_bytes());
    buf[108..112].copy_from_slice(&0x0000_1000_u32.to_le_bytes());
    buf
}

#[test]
fn half_float_special_values_and_boundaries() {
    // +0.0 and -0.0 preserve sign bit
    assert_eq!(f32_to_half(0.0), 0x0000, "+0.0 must encode to 0x0000");
    assert_eq!(f32_to_half(-0.0), 0x8000, "-0.0 must encode to 0x8000");
    assert_eq!(
        half_to_f32(0x0000).to_bits(),
        0.0_f32.to_bits(),
        "0x0000 must decode to +0.0"
    );
    assert_eq!(
        half_to_f32(0x8000).to_bits(),
        (-0.0_f32).to_bits(),
        "0x8000 must decode to -0.0"
    );

    // Powers of 2 and max finite (65504.0)
    assert_eq!(f32_to_half(1.0), 0x3c00, "1.0 must encode to 0x3c00");
    assert_eq!(f32_to_half(-2.0), 0xc000, "-2.0 must encode to 0xc000");
    assert_eq!(f32_to_half(0.5), 0x3800, "0.5 must encode to 0x3800");
    assert_eq!(
        f32_to_half(65504.0),
        0x7bff,
        "65504.0 must encode to max normal 0x7bff"
    );
    assert_approx(half_to_f32(0x7bff), 65504.0, 0.0, "0x7bff -> 65504.0");

    // Subnormals: smallest 2^-24 (0x0001) and largest subnormal (0x03ff)
    let smallest_sub = 2.0_f32.powi(-24);
    assert_eq!(
        f32_to_half(smallest_sub),
        0x0001,
        "2^-24 must encode to smallest subnormal 0x0001"
    );
    assert_eq!(
        half_to_f32(0x0001).to_bits(),
        smallest_sub.to_bits(),
        "0x0001 must decode to exact 2^-24"
    );
    let largest_sub = 1023.0_f32 * smallest_sub;
    assert_eq!(
        f32_to_half(largest_sub),
        0x03ff,
        "1023 * 2^-24 must encode to largest subnormal 0x03ff"
    );
    assert_eq!(
        half_to_f32(0x03ff).to_bits(),
        largest_sub.to_bits(),
        "0x03ff must decode to exact largest subnormal"
    );

    // Overflow, infinity, and NaN
    assert_eq!(
        f32_to_half(65536.0),
        0x7c00,
        "65536.0 must overflow to +inf"
    );
    assert_eq!(
        f32_to_half(-100_000.0),
        0xfc00,
        "-100000.0 must overflow to -inf"
    );
    assert_eq!(f32_to_half(f32::INFINITY), 0x7c00, "+inf -> 0x7c00");
    assert_eq!(f32_to_half(f32::NEG_INFINITY), 0xfc00, "-inf -> 0xfc00");
    assert!(
        half_to_f32(0x7c00).is_infinite() && half_to_f32(0x7c00).is_sign_positive(),
        "0x7c00 must decode to +inf"
    );
    assert!(
        half_to_f32(0xfc00).is_infinite() && half_to_f32(0xfc00).is_sign_negative(),
        "0xfc00 must decode to -inf"
    );

    let nan_half = f32_to_half(f32::NAN);
    assert_eq!(nan_half & 0x7c00, 0x7c00, "NaN must have all-1 exponent");
    assert_ne!(nan_half & 0x03ff, 0, "NaN must have non-zero mantissa");
    assert!(
        half_to_f32(nan_half).is_nan(),
        "NaN half must decode back to NaN"
    );
}

#[test]
fn half_float_exhaustive_all_u16_roundtrip() {
    for bits in 0_u16..=u16::MAX {
        let f = half_to_f32(bits);
        let is_half_nan = (bits & 0x7c00) == 0x7c00 && (bits & 0x03ff) != 0;
        if is_half_nan {
            assert!(f.is_nan(), "binary16 NaN 0x{bits:04x} must decode to NaN");
            let reencoded = f32_to_half(f);
            assert!(
                (reencoded & 0x7c00) == 0x7c00 && (reencoded & 0x03ff) != 0,
                "reencoded NaN 0x{reencoded:04x} must remain NaN"
            );
        } else {
            let reencoded = f32_to_half(f);
            assert_eq!(
                reencoded, bits,
                "binary16 0x{bits:04x} ({f}) must round-trip losslessly"
            );
        }
    }
}

#[test]
fn pack_and_unpack_normal_i16() {
    let normal = [0.0_f32, -0.6, 0.8];
    let packed = pack_normal_i16(normal);
    assert_eq!(packed[3], 0, "packed normal w component must be 0");

    let unpacked = unpack_normal_i16(packed);
    assert_vec3_approx(unpacked, normal, 1.0 / 32767.0, "unpacked normal");

    // Clamping and axis extremes
    assert_eq!(
        pack_normal_i16([1.5, -1.5, 0.0]),
        [32767, -32767, 0, 0],
        "normal components outside [-1, 1] must clamp to +/-32767"
    );
    assert_eq!(
        pack_normal_i16([f32::NAN, 1.0, -1.0]),
        [0, 32767, -32767, 0],
        "NaN component must sanitize to 0"
    );
}

#[test]
fn pack_and_unpack_tangent_texcoord_and_color() {
    let tangent_pos = [0.6_f32, 0.8, 0.0, 1.0];
    let packed_pos = pack_tangent_i16(tangent_pos);
    assert_eq!(packed_pos[3], 32767, "+1 handedness must pack to 32767");
    let unpacked_pos = unpack_tangent_i16(packed_pos);
    assert_approx(unpacked_pos[3], 1.0, 1.0e-6, "unpacked +1 handedness");

    let tangent_neg = [0.0_f32, -1.0, 0.0, -1.0];
    let packed_neg = pack_tangent_i16(tangent_neg);
    assert_eq!(packed_neg[3], -32767, "-1 handedness must pack to -32767");
    let unpacked_neg = unpack_tangent_i16(packed_neg);
    assert_approx(unpacked_neg[3], -1.0, 1.0e-6, "unpacked -1 handedness");

    let tc = [-0.5_f32, 0.75];
    let tc_packed = pack_texcoord_i16(tc);
    let tc_unpacked = unpack_texcoord_i16(tc_packed);
    assert_approx(tc_unpacked[0], tc[0], 1.0 / 32767.0, "texcoord u");
    assert_approx(tc_unpacked[1], tc[1], 1.0 / 32767.0, "texcoord v");

    let color = [0.0_f32, 0.25, 0.5, 1.0];
    let color_packed = pack_color_u16(color);
    assert_eq!(color_packed[0], 0, "0.0 color -> 0");
    assert_eq!(color_packed[3], 65535, "1.0 color -> 65535");
    let color_unpacked = unpack_color_u16(color_packed);
    for i in 0..4 {
        assert_approx(color_unpacked[i], color[i], 1.0 / 65535.0, "color channel");
    }
}

#[test]
fn calc_triangle_tangent_space_orthogonality_and_handedness() {
    // Right-handed triangle on XY plane
    let p0 = [0.0_f32, 0.0, 0.0];
    let p1 = [2.0, 0.0, 0.0];
    let p2 = [0.0, 3.0, 0.0];
    let n = [0.0, 0.0, 1.0];

    let right_handed =
        calc_triangle_tangent_space(p0, p1, p2, [0.0, 0.0], [1.0, 0.0], [0.0, 1.0], n);
    assert_vec3_approx(
        [right_handed[0], right_handed[1], right_handed[2]],
        [1.0, 0.0, 0.0],
        1.0e-5,
        "RH tangent",
    );
    assert_approx(right_handed[3], 1.0, 1.0e-6, "RH handedness");

    // Mirrored (left-handed) UVs flip handedness to -1
    let mirrored = calc_triangle_tangent_space(p0, p1, p2, [0.0, 0.0], [1.0, 0.0], [0.0, -1.0], n);
    assert_vec3_approx(
        [mirrored[0], mirrored[1], mirrored[2]],
        [1.0, 0.0, 0.0],
        1.0e-5,
        "LH tangent",
    );
    assert_approx(mirrored[3], -1.0, 1.0e-6, "LH handedness");

    // Tilted vertex normal: Gram-Schmidt must still produce unit vector orthogonal to normal
    let tilted = [0.2_f32, 0.3, 0.932_737_9];
    let t_tilted =
        calc_triangle_tangent_space(p0, p1, p2, [0.1, 0.2], [0.9, 0.5], [0.2, 1.1], tilted);
    let t_len =
        (t_tilted[0] * t_tilted[0] + t_tilted[1] * t_tilted[1] + t_tilted[2] * t_tilted[2]).sqrt();
    let n_dot_t = t_tilted[0] * tilted[0] + t_tilted[1] * tilted[1] + t_tilted[2] * tilted[2];
    assert_approx(t_len, 1.0, 1.0e-5, "tilted tangent unit length");
    assert_approx(n_dot_t, 0.0, 1.0e-5, "tilted tangent orthogonal to normal");
    assert_approx(t_tilted[3].abs(), 1.0, 1.0e-6, "handedness magnitude is 1");

    // Degenerate UVs still yield finite unit vector orthogonal to normal
    let t_deg = calc_triangle_tangent_space(p0, p1, p2, [0.5, 0.5], [0.5, 0.5], [0.5, 0.5], tilted);
    let deg_len = (t_deg[0] * t_deg[0] + t_deg[1] * t_deg[1] + t_deg[2] * t_deg[2]).sqrt();
    let deg_dot = t_deg[0] * tilted[0] + t_deg[1] * tilted[1] + t_deg[2] * tilted[2];
    assert_approx(deg_len, 1.0, 1.0e-5, "degenerate fallback unit length");
    assert_approx(deg_dot, 0.0, 1.0e-5, "degenerate fallback orthogonal");
}

#[test]
fn mat4_multiply_ortho_perspective_and_look_at() {
    // Identity multiply
    let ortho = mat4_ortho(0.0, 640.0, 480.0, 0.0, 0.0, 1.0);
    assert_mat4_approx(
        &mat4_multiply(&ortho, &MAT4_IDENTITY),
        &ortho,
        1.0e-6,
        "M * I == M",
    );
    assert_mat4_approx(
        &mat4_multiply(&MAT4_IDENTITY, &ortho),
        &ortho,
        1.0e-6,
        "I * M == M",
    );

    // Ortho maps screen corners cleanly to NDC [-1, 1]
    assert_vec3_approx(
        vec3_transform_point(&ortho, [0.0, 480.0, 0.0]),
        [-1.0, -1.0, -1.0],
        1.0e-5,
        "ortho bottom-left-near",
    );
    assert_vec3_approx(
        vec3_transform_point(&ortho, [640.0, 0.0, 1.0]),
        [1.0, 1.0, 1.0],
        1.0e-5,
        "ortho top-right-far",
    );

    // Perspective projection checks on near and far planes
    let z_near = 1.0_f32;
    let z_far = 100.0_f32;
    let proj = mat4_perspective(FRAC_PI_2, 2.0, z_near, z_far);
    assert_approx(proj[0], 0.5, 1.0e-5, "proj m00 = f / aspect");
    assert_approx(proj[5], 1.0, 1.0e-5, "proj m11 = f (90 deg)");
    assert_approx(proj[11], -1.0, 1.0e-6, "proj w = -z");

    let project_z = |z: f32| {
        let clip_z = proj[10] * z + proj[14];
        let clip_w = proj[11] * z;
        clip_z / clip_w
    };
    assert_approx(project_z(-z_near), -1.0, 1.0e-5, "near plane -> NDC -1");
    assert_approx(project_z(-z_far), 1.0, 1.0e-5, "far plane -> NDC +1");

    // Look-at places eye at origin and target on -Z
    let view = mat4_look_at([10.0, 5.0, 20.0], [10.0, 5.0, 0.0], [0.0, 1.0, 0.0]);
    assert_vec3_approx(
        vec3_transform_point(&view, [10.0, 5.0, 20.0]),
        [0.0, 0.0, 0.0],
        1.0e-5,
        "look_at eye -> origin",
    );
    assert_vec3_approx(
        vec3_transform_point(&view, [10.0, 5.0, 15.0]),
        [0.0, 0.0, -5.0],
        1.0e-5,
        "look_at forward -> -Z",
    );
    assert_vec3_approx(
        vec3_transform_dir(&view, [1.0, 0.0, 0.0]),
        [1.0, 0.0, 0.0],
        1.0e-5,
        "look_at right -> +X",
    );
}

#[test]
fn mat4_invert_affine_and_vec3_transforms() {
    // Non-trivial affine: rotation + non-uniform scale + shear + translation
    let affine: [f32; 16] = [
        2.0, 0.5, 0.0, 0.0, //
        -0.25, 3.0, 1.0, 0.0, //
        0.0, -0.5, 1.5, 0.0, //
        12.0, -7.5, 4.25, 1.0,
    ];
    let Some(inv) = mat4_invert_affine(&affine) else {
        panic!("invertible affine matrix must return Some");
    };

    assert_mat4_approx(
        &mat4_multiply(&affine, &inv),
        &MAT4_IDENTITY,
        1.0e-5,
        "A * A^-1 == I",
    );
    assert_mat4_approx(
        &mat4_multiply(&inv, &affine),
        &MAT4_IDENTITY,
        1.0e-5,
        "A^-1 * A == I",
    );

    // Point vs direction transforms
    let point = [3.0_f32, -2.0, 5.0];
    let transformed = vec3_transform_point(&affine, point);
    let roundtrip = vec3_transform_point(&inv, transformed);
    assert_vec3_approx(roundtrip, point, 1.0e-4, "point round-trip");

    let dir = [1.0_f32, 2.0, -3.0];
    let dir_xform = vec3_transform_dir(&affine, dir);
    let origin_xform = vec3_transform_point(&affine, [0.0, 0.0, 0.0]);
    let dir_plus_origin = vec3_transform_point(&affine, dir);
    assert_vec3_approx(
        dir_xform,
        [
            dir_plus_origin[0] - origin_xform[0],
            dir_plus_origin[1] - origin_xform[1],
            dir_plus_origin[2] - origin_xform[2],
        ],
        1.0e-5,
        "dir transform must ignore translation",
    );

    // Singular matrix must return None
    let singular = [0.0_f32; 16];
    assert_eq!(
        mat4_invert_affine(&singular),
        None,
        "singular matrix must return None"
    );
}

#[test]
fn rgbm_encode_decode_hdr_accuracy() {
    let max_range = 6.0_f32;
    let samples = [
        [0.0_f32, 0.0, 0.0],
        [0.05, 0.02, 0.01],
        [0.8, 0.4, 0.2],
        [3.0, 1.5, 0.75],
        [6.0, 4.5, 2.25],
    ];
    for rgb in samples {
        let encoded = rgbm_encode(rgb, max_range);
        let decoded = rgbm_decode(encoded, max_range);
        // Quantization error in RGBM is bounded by ~(max_channel / 255)
        let peak = rgb[0].max(rgb[1]).max(rgb[2]).max(max_range / 255.0);
        let tol = (peak / 127.0).max(0.015);
        assert_vec3_approx(decoded, rgb, tol, "RGBM HDR round-trip");
    }

    // Negative / out-of-range inputs clamp cleanly without panicking
    let clamped = rgbm_encode([-2.0, 12.0, f32::NAN], 6.0);
    assert_eq!(clamped[0], 0, "negative channel clamps to 0");
    assert_eq!(clamped[1], 255, "over-range channel saturates to 255");
    assert_eq!(clamped[2], 0, "NaN channel clamps to 0");
    assert_eq!(clamped[3], 255, "over-range multiplier saturates to 255");
}

#[test]
fn dds_parse_legacy_fourcc_and_cubemap_headers() {
    let cases = [
        (*b"DXT1", DdsFormat::Dxt1),
        (*b"DXT3", DdsFormat::Dxt3),
        (*b"DXT5", DdsFormat::Dxt5),
        (*b"ATI1", DdsFormat::Bc4),
        (*b"ATI2", DdsFormat::Bc5),
    ];

    for (fourcc, expected_fmt) in cases {
        let raw = build_legacy_fourcc_header(64, 32, fourcc, Some(6), 0xFE00);
        let Ok((hdr, offset)) = parse_dds_header(&raw) else {
            panic!("valid legacy FourCC {fourcc:?} header must parse");
        };
        assert_eq!(offset, 128, "legacy header payload offset must be 128");
        assert_eq!(hdr.width, 64, "width mismatch");
        assert_eq!(hdr.height, 32, "height mismatch");
        assert_eq!(hdr.mipmap_count, 6, "mipmap_count mismatch");
        assert_eq!(hdr.format, expected_fmt, "format mismatch");
        assert!(hdr.is_cubemap, "DDSCAPS2_CUBEMAP must set is_cubemap");
    }

    // Without MIPMAPCOUNT flag, mipmap_count defaults to 1 and non-cubemap is false
    let single = build_legacy_fourcc_header(16, 16, *b"DXT1", None, 0);
    let Ok((hdr, offset)) = parse_dds_header(&single) else {
        panic!("valid single-mip DXT1 header must parse");
    };
    assert_eq!(offset, 128, "legacy offset must be 128");
    assert_eq!(hdr.mipmap_count, 1, "missing mip flag defaults to 1");
    assert!(!hdr.is_cubemap, "caps2=0 must not be cubemap");
}

#[test]
fn dds_parse_dx10_extended_headers() {
    let cases = [
        (71_u32, DdsFormat::Dxt1),
        (74_u32, DdsFormat::Dxt3),
        (77_u32, DdsFormat::Dxt5),
        (80_u32, DdsFormat::Bc4),
        (83_u32, DdsFormat::Bc5),
        (28_u32, DdsFormat::Rgba8),
        (87_u32, DdsFormat::Bgra8),
    ];

    for (dxgi, expected_fmt) in cases {
        let raw = build_dx10_header(128, 64, dxgi, Some(8), 0x4);
        let Ok((hdr, offset)) = parse_dds_header(&raw) else {
            panic!("valid DX10 header for DXGI {dxgi} must parse");
        };
        assert_eq!(offset, 148, "DX10 payload offset must be 148");
        assert_eq!(hdr.width, 128, "DX10 width mismatch");
        assert_eq!(hdr.height, 64, "DX10 height mismatch");
        assert_eq!(hdr.mipmap_count, 8, "DX10 mipmap_count mismatch");
        assert_eq!(hdr.format, expected_fmt, "DX10 format mismatch");
        assert!(
            hdr.is_cubemap,
            "DX10 TEXTURECUBE misc flag must set is_cubemap"
        );
    }
}

#[test]
fn dds_rejects_malformed_headers_and_truncated_data() {
    assert_eq!(
        parse_dds_header(&[0_u8; 64]),
        Err(DdsError::TooShort),
        "buffer < 128 bytes must return TooShort"
    );

    let mut bad_magic = build_legacy_fourcc_header(4, 4, *b"DXT1", None, 0);
    bad_magic[0..4].copy_from_slice(b"NOPE");
    assert_eq!(
        parse_dds_header(&bad_magic),
        Err(DdsError::InvalidMagic),
        "bad magic must return InvalidMagic"
    );

    let mut bad_hdr_size = build_legacy_fourcc_header(4, 4, *b"DXT1", None, 0);
    bad_hdr_size[4..8].copy_from_slice(&120_u32.to_le_bytes());
    assert_eq!(
        parse_dds_header(&bad_hdr_size),
        Err(DdsError::InvalidHeaderSize),
        "dwSize != 124 must return InvalidHeaderSize"
    );

    let mut bad_pf_size = build_legacy_fourcc_header(4, 4, *b"DXT1", None, 0);
    bad_pf_size[76..80].copy_from_slice(&28_u32.to_le_bytes());
    assert_eq!(
        parse_dds_header(&bad_pf_size),
        Err(DdsError::InvalidHeaderSize),
        "ddspf.dwSize != 32 must return InvalidHeaderSize"
    );

    let zero_dim = build_legacy_fourcc_header(0, 4, *b"DXT1", None, 0);
    assert_eq!(
        parse_dds_header(&zero_dim),
        Err(DdsError::InvalidDimensions),
        "zero width must return InvalidDimensions"
    );

    let bad_fourcc = build_legacy_fourcc_header(4, 4, *b"XXXX", None, 0);
    assert_eq!(
        parse_dds_header(&bad_fourcc),
        Err(DdsError::UnsupportedFormat),
        "unknown FourCC must return UnsupportedFormat"
    );

    // DX10 marker without the 20-byte DX10 extension
    let truncated_dx10 = build_legacy_fourcc_header(4, 4, *b"DX10", None, 0);
    assert_eq!(
        parse_dds_header(&truncated_dx10),
        Err(DdsError::TooShort),
        "DX10 header shorter than 148 bytes must return TooShort"
    );

    // Valid header with truncated pixel payload (needs 8 bytes for 4x4 DXT1, given 4)
    let mut short_payload = build_legacy_fourcc_header(4, 4, *b"DXT1", None, 0);
    short_payload.extend_from_slice(&[0_u8; 4]);
    assert_eq!(
        decode_dds_rgba(&short_payload),
        Err(DdsError::TruncatedData),
        "truncated DXT1 payload must return TruncatedData"
    );
}

#[test]
fn decode_dxt1_block_opaque_and_punchthrough_alpha() {
    // Mode 1: c0 > c1 -> 4-color opaque interpolation
    // c0 = pure red (255, 0, 0), c1 = pure blue (0, 0, 255)
    let c0 = rgb565(31, 0, 0); // 0xF800
    let c1 = rgb565(0, 0, 31); // 0x001F
    assert!(
        c0 > c1,
        "red RGB565 must exceed blue RGB565 for opaque mode"
    );
    // Row 0: indices 0, 1, 2, 3 -> byte 0b11_10_01_00 = 0xE4
    let mut block = [0_u8; 8];
    block[0..2].copy_from_slice(&c0.to_le_bytes());
    block[2..4].copy_from_slice(&c1.to_le_bytes());
    block[4] = 0xE4;
    let pixels = decode_dxt1_block(&block);
    assert_eq!(pixels[0], [255, 0, 0, 255], "idx 0 -> c0 red");
    assert_eq!(pixels[1], [0, 0, 255, 255], "idx 1 -> c1 blue");
    assert_eq!(pixels[2], [170, 0, 85, 255], "idx 2 -> 2/3 c0 + 1/3 c1");
    assert_eq!(pixels[3], [85, 0, 170, 255], "idx 3 -> 1/3 c0 + 2/3 c1");

    // Mode 2: c0 <= c1 -> 3-color + transparent black at index 3
    let mut alpha_block = [0_u8; 8];
    alpha_block[0..2].copy_from_slice(&c1.to_le_bytes());
    alpha_block[2..4].copy_from_slice(&c0.to_le_bytes());
    alpha_block[4] = 0xE4;
    let alpha_pixels = decode_dxt1_block(&alpha_block);
    assert_eq!(alpha_pixels[0], [0, 0, 255, 255], "idx 0 -> c0 blue");
    assert_eq!(alpha_pixels[1], [255, 0, 0, 255], "idx 1 -> c1 red");
    assert_eq!(alpha_pixels[2], [127, 0, 127, 255], "idx 2 -> midpoint");
    assert_eq!(
        alpha_pixels[3],
        [0, 0, 0, 0],
        "idx 3 in c0 <= c1 mode must be transparent black"
    );
}

#[test]
fn decode_dxt3_block_explicit_alpha_and_four_color_rgb() {
    // Explicit 4-bit alphas: pixel 0..15 have alpha = i (0..=15) -> bit-replicated i * 17
    let mut alpha_bits = 0_u64;
    for i in 0_u64..16 {
        alpha_bits |= i << (i * 4);
    }

    // Use c0 < c1 deliberately to verify DXT3 still uses 4-color mode (no punchthrough!)
    let c0 = rgb565(0, 0, 31); // blue
    let c1 = rgb565(31, 0, 0); // red
    let mut block = [0_u8; 16];
    block[0..8].copy_from_slice(&alpha_bits.to_le_bytes());
    block[8..10].copy_from_slice(&c0.to_le_bytes());
    block[10..12].copy_from_slice(&c1.to_le_bytes());
    block[12] = 0xE4; // pixels 0..4 use indices 0, 1, 2, 3

    let pixels = decode_dxt3_block(&block);
    for (i, px) in pixels.iter().enumerate() {
        let expected_a = u8::try_from(i * 17).unwrap_or(255);
        assert_eq!(px[3], expected_a, "DXT3 explicit alpha at pixel {i}");
    }
    assert_eq!(pixels[0][0..3], [0, 0, 255], "DXT3 idx 0 -> blue");
    assert_eq!(pixels[1][0..3], [255, 0, 0], "DXT3 idx 1 -> red");
    assert_eq!(
        pixels[2][0..3],
        [85, 0, 170],
        "DXT3 idx 2 -> 2/3 blue + 1/3 red"
    );
    assert_eq!(
        pixels[3][0..3],
        [170, 0, 85],
        "DXT3 idx 3 -> 1/3 blue + 2/3 red"
    );
}

#[test]
fn decode_dxt5_block_both_alpha_modes() {
    // Mode A: a0 > a1 (8-level interpolation: a0 = 210, a1 = 70 -> step 20)
    let mut idx_bits = 0_u64;
    for i in 0_u64..8 {
        idx_bits |= i << (i * 3);
    }
    let idx_bytes = idx_bits.to_le_bytes();
    let c0 = rgb565(0, 63, 0); // pure green (0, 255, 0)
    let c1 = rgb565(0, 63, 0);
    let mut block = [0_u8; 16];
    block[0] = 210;
    block[1] = 70;
    block[2..8].copy_from_slice(&idx_bytes[0..6]);
    block[8..10].copy_from_slice(&c0.to_le_bytes());
    block[10..12].copy_from_slice(&c1.to_le_bytes());

    let pixels = decode_dxt5_block(&block);
    let expected_a_8 = [210_u8, 70, 190, 170, 150, 130, 110, 90];
    for i in 0..8 {
        assert_eq!(
            pixels[i],
            [0, 255, 0, expected_a_8[i]],
            "DXT5 8-value alpha mode pixel {i}"
        );
    }

    // Mode B: a0 <= a1 (6-level interpolation + 0 and 255: a0 = 50, a1 = 150 -> step 20)
    block[0] = 50;
    block[1] = 150;
    let pixels_6 = decode_dxt5_block(&block);
    let expected_a_6 = [50_u8, 150, 70, 90, 110, 130, 0, 255];
    for i in 0..8 {
        assert_eq!(
            pixels_6[i],
            [0, 255, 0, expected_a_6[i]],
            "DXT5 6-value alpha mode pixel {i}"
        );
    }
}

#[test]
fn decode_bc4_and_bc5_blocks_pixel_exact() {
    // BC4 8-value mode: 140 down to 0 -> step 20
    let mut idx_bits = 0_u64;
    for i in 0_u64..8 {
        idx_bits |= i << (i * 3);
    }
    let idx_bytes = idx_bits.to_le_bytes();

    let mut bc4_a = [0_u8; 8];
    bc4_a[0] = 140;
    bc4_a[1] = 0;
    bc4_a[2..8].copy_from_slice(&idx_bytes[0..6]);
    let out_a = decode_bc4_block(&bc4_a);
    assert_eq!(
        &out_a[0..8],
        &[140, 0, 120, 100, 80, 60, 40, 20],
        "BC4 8-value palette mismatch"
    );

    // BC4 6-value mode: 100 up to 200 -> step 20, plus 0 and 255
    let mut bc4_b = [0_u8; 8];
    bc4_b[0] = 100;
    bc4_b[1] = 200;
    bc4_b[2..8].copy_from_slice(&idx_bytes[0..6]);
    let out_b = decode_bc4_block(&bc4_b);
    assert_eq!(
        &out_b[0..8],
        &[100, 200, 120, 140, 160, 180, 0, 255],
        "BC4 6-value palette mismatch"
    );

    // BC5 combines bc4_a (R) and bc4_b (G) independently
    let mut bc5 = [0_u8; 16];
    bc5[0..8].copy_from_slice(&bc4_a);
    bc5[8..16].copy_from_slice(&bc4_b);
    let rg = decode_bc5_block(&bc5);
    for i in 0..8 {
        assert_eq!(rg[i], [out_a[i], out_b[i]], "BC5 pixel {i} RG mismatch");
    }
}

#[test]
fn decode_dds_rgba_uncompressed_and_dx10_bc4_bc5() {
    // Uncompressed RGBA8 (2x2)
    let mut rgba_dds =
        build_uncompressed_header(2, 2, 0x0000_00ff, 0x0000_ff00, 0x00ff_0000, 0xff00_0000);
    rgba_dds.extend_from_slice(&[
        10, 20, 30, 255, //
        40, 50, 60, 128, //
        70, 80, 90, 64, //
        100, 110, 120, 0,
    ]);
    let Ok(img_rgba) = decode_dds_rgba(&rgba_dds) else {
        panic!("RGBA8 DDS must decode");
    };
    assert_eq!(img_rgba.pixel(0, 0), Some([10, 20, 30, 255]), "RGBA8 (0,0)");
    assert_eq!(
        img_rgba.pixel(1, 1),
        Some([100, 110, 120, 0]),
        "RGBA8 (1,1)"
    );

    // Uncompressed BGRA8 (2x1) swizzles B and R
    let mut bgra_dds =
        build_uncompressed_header(2, 1, 0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000);
    bgra_dds.extend_from_slice(&[30, 20, 10, 255, 60, 50, 40, 200]);
    let Ok(img_bgra) = decode_dds_rgba(&bgra_dds) else {
        panic!("BGRA8 DDS must decode");
    };
    assert_eq!(
        img_bgra.pixel(0, 0),
        Some([10, 20, 30, 255]),
        "BGRA8 must swizzle to RGBA"
    );
    assert_eq!(
        img_bgra.pixel(1, 0),
        Some([40, 50, 60, 200]),
        "BGRA8 pixel (1,0)"
    );

    // DX10 BC4 (4x4 constant 200) -> [200, 0, 0, 255]
    let mut bc4_dds = build_dx10_header(4, 4, 80, None, 0);
    bc4_dds.extend_from_slice(&[200, 200, 0, 0, 0, 0, 0, 0]);
    let Ok(img_bc4) = decode_dds_rgba(&bc4_dds) else {
        panic!("DX10 BC4 DDS must decode");
    };
    assert_eq!(
        img_bc4.pixel(3, 3),
        Some([200, 0, 0, 255]),
        "BC4 expands to [R, 0, 0, 255]"
    );

    // DX10 BC5 (4x4 constant R=120, G=240) -> [120, 240, 0, 255]
    let mut bc5_dds = build_dx10_header(4, 4, 83, None, 0);
    bc5_dds.extend_from_slice(&[
        120, 120, 0, 0, 0, 0, 0, 0, //
        240, 240, 0, 0, 0, 0, 0, 0,
    ]);
    let Ok(img_bc5) = decode_dds_rgba(&bc5_dds) else {
        panic!("DX10 BC5 DDS must decode");
    };
    assert_eq!(
        img_bc5.pixel(2, 1),
        Some([120, 240, 0, 255]),
        "BC5 expands to [R, G, 0, 255]"
    );
}

#[test]
fn decode_dds_rgba_non_multiple_of_4_dimensions() {
    // 5x5 DXT1 image requires 2x2 = 4 blocks (32 bytes), cropped cleanly to 5x5
    let mut dds = build_legacy_fourcc_header(5, 5, *b"DXT1", None, 0);
    let block_colors = [
        rgb565(31, 0, 0),  // block (0, 0): red
        rgb565(0, 63, 0),  // block (1, 0): green
        rgb565(0, 0, 31),  // block (0, 1): blue
        rgb565(31, 63, 0), // block (1, 1): yellow
    ];
    for c in block_colors {
        let mut blk = [0_u8; 8];
        blk[0..2].copy_from_slice(&c.to_le_bytes());
        blk[2..4].copy_from_slice(&0_u16.to_le_bytes());
        // All 16 pixels select index 0 -> color `c`
        dds.extend_from_slice(&blk);
    }

    let Ok(img) = decode_dds_rgba(&dds) else {
        panic!("5x5 DXT1 DDS must decode cleanly");
    };
    assert_eq!(img.width, 5, "decoded width must be 5");
    assert_eq!(img.height, 5, "decoded height must be 5");
    assert_eq!(img.rgba.len(), 5 * 5 * 4, "buffer length must be 5*5*4");
    assert_eq!(img.pixel(0, 0), Some([255, 0, 0, 255]), "block (0,0) red");
    assert_eq!(
        img.pixel(3, 3),
        Some([255, 0, 0, 255]),
        "block (0,0) corner"
    );
    assert_eq!(img.pixel(4, 0), Some([0, 255, 0, 255]), "block (1,0) green");
    assert_eq!(img.pixel(0, 4), Some([0, 0, 255, 255]), "block (0,1) blue");
    assert_eq!(
        img.pixel(4, 4),
        Some([255, 255, 0, 255]),
        "block (1,1) yellow"
    );

    // 3x2 DXT5 image (1 single block of 16 bytes, cropped to 3x2)
    let mut dxt5_dds = build_legacy_fourcc_header(3, 2, *b"DXT5", None, 0);
    let mut blk5 = [0_u8; 16];
    blk5[0] = 180;
    blk5[1] = 180;
    let cyan = rgb565(0, 63, 31);
    blk5[8..10].copy_from_slice(&cyan.to_le_bytes());
    blk5[10..12].copy_from_slice(&cyan.to_le_bytes());
    dxt5_dds.extend_from_slice(&blk5);

    let Ok(img5) = decode_dds_rgba(&dxt5_dds) else {
        panic!("3x2 DXT5 DDS must decode cleanly");
    };
    assert_eq!(img5.width, 3, "3x2 DXT5 width");
    assert_eq!(img5.height, 2, "3x2 DXT5 height");
    assert_eq!(
        img5.pixel(2, 1),
        Some([0, 255, 255, 180]),
        "3x2 DXT5 pixel (2,1)"
    );
}

#[test]
fn half_float_subnormal_rounding_and_underflow() {
    // Exactly half of smallest subnormal (2^-25) rounds to even -> 0x0000 / 0x8000
    let half_min_sub = 2.0_f32.powi(-25);
    assert_eq!(
        f32_to_half(half_min_sub),
        0x0000,
        "2^-25 must round-to-nearest-even down to +0"
    );
    assert_eq!(
        f32_to_half(-half_min_sub),
        0x8000,
        "-2^-25 must round-to-nearest-even down to -0"
    );

    // Slightly above 2^-25 rounds up to smallest subnormal 0x0001
    let above_half = f32::from_bits(half_min_sub.to_bits() + 1);
    assert_eq!(
        f32_to_half(above_half),
        0x0001,
        "value strictly above 2^-25 must round up to 0x0001"
    );

    // Tiny positive/negative values preserve zero sign bit on underflow
    assert_eq!(
        f32_to_half(1.0e-30),
        0x0000,
        "tiny positive underflows to +0"
    );
    assert_eq!(
        f32_to_half(-1.0e-30),
        0x8000,
        "tiny negative underflows to -0"
    );
}

#[test]
fn decode_dds_rgba_dxt3_and_dxt5_with_trailing_mips() {
    // 4x4 DXT3 with extra trailing mip bytes (mip 0 decode ignores trailing mips)
    let mut dxt3_dds = build_legacy_fourcc_header(4, 4, *b"DXT3", Some(3), 0);
    let mut blk3 = [0_u8; 16];
    blk3[0..8].copy_from_slice(&0xffff_ffff_ffff_ffff_u64.to_le_bytes());
    let magenta = rgb565(31, 0, 31);
    blk3[8..10].copy_from_slice(&magenta.to_le_bytes());
    blk3[10..12].copy_from_slice(&magenta.to_le_bytes());
    dxt3_dds.extend_from_slice(&blk3);
    dxt3_dds.extend_from_slice(&[0xaa_u8; 32]); // extra mip data

    let Ok(img3) = decode_dds_rgba(&dxt3_dds) else {
        panic!("DXT3 DDS with trailing mips must decode");
    };
    assert_eq!(
        img3.pixel(0, 0),
        Some([255, 0, 255, 255]),
        "DXT3 pixel (0,0) magenta opaque"
    );
    assert_eq!(
        img3.pixel(3, 3),
        Some([255, 0, 255, 255]),
        "DXT3 pixel (3,3) magenta opaque"
    );

    // 1x1 BC5 via legacy ATI2 FourCC
    let mut bc5_dds = build_legacy_fourcc_header(1, 1, *b"ATI2", None, 0);
    bc5_dds.extend_from_slice(&[
        42, 42, 0, 0, 0, 0, 0, 0, //
        99, 99, 0, 0, 0, 0, 0, 0,
    ]);
    let Ok(img_bc5) = decode_dds_rgba(&bc5_dds) else {
        panic!("1x1 ATI2/BC5 DDS must decode");
    };
    assert_eq!(img_bc5.width, 1, "1x1 BC5 width");
    assert_eq!(img_bc5.height, 1, "1x1 BC5 height");
    assert_eq!(
        img_bc5.pixel(0, 0),
        Some([42, 99, 0, 255]),
        "1x1 BC5 pixel (0,0)"
    );
}

#[test]
fn dds_error_variants_implement_display_and_error() {
    let variants = [
        DdsError::TooShort,
        DdsError::InvalidMagic,
        DdsError::InvalidHeaderSize,
        DdsError::UnsupportedFormat,
        DdsError::TruncatedData,
        DdsError::InvalidDimensions,
    ];
    for err in variants {
        let msg = err.to_string();
        assert!(!msg.is_empty(), "Display for {err:?} must be non-empty");
        let as_err: &dyn std::error::Error = &err;
        assert!(
            as_err.source().is_none(),
            "DdsError leaf variants have no underlying source"
        );
    }
}
