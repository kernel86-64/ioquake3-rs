//! GL2 packed vertex math, half-float conversion, tangent-space TBN,
//! matrix transforms, HDR RGBM encoding, and DDS / S3TC / BC4 / BC5 decoding
//! (`code/renderergl2/tr_extramath.c`, `tr_vbo.c`, `tr_main.c`, `tr_bsp.c`,
//! `tr_image_dds.c`).

use std::fmt;

use crate::image_proc::RgbaImageData;

/// Column-major 4x4 identity matrix (`Mat4Identity`).
pub const MAT4_IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// Four-byte magic prefix at the start of every DDS file (`"DDS "`).
const DDS_MAGIC: [u8; 4] = *b"DDS ";

/// Byte length of the leading DDS magic plus standard 124-byte `DDS_HEADER`.
const DDS_HEADER_TOTAL_LEN: usize = 4 + 124;

/// Byte length of the optional `DDS_HEADER_DXT10` extension.
const DDS_DX10_HEADER_LEN: usize = 20;

/// Total header byte length when a `DX10` extended header is present.
const DDS_DX10_TOTAL_LEN: usize = DDS_HEADER_TOTAL_LEN + DDS_DX10_HEADER_LEN;

/// Expected value of `DDS_HEADER.dwSize`.
const DDS_HEADER_SIZE: u32 = 124;

/// Expected value of `DDS_PIXELFORMAT.dwSize`.
const DDS_PIXELFORMAT_SIZE: u32 = 32;

/// `DDS_HEADER.dwFlags` bit indicating `dwMipMapCount` is valid.
const DDS_FLAG_MIPMAPCOUNT: u32 = 0x0002_0000;

/// `DDS_PIXELFORMAT.dwFlags` bit indicating alpha channel bitmask is valid.
const DDSPF_ALPHAPIXELS: u32 = 0x0000_0001;

/// `DDS_PIXELFORMAT.dwFlags` bit indicating `dwFourCC` is valid.
const DDSPF_FOURCC: u32 = 0x0000_0004;

/// `DDS_PIXELFORMAT.dwFlags` bit indicating uncompressed RGB data.
const DDSPF_RGB: u32 = 0x0000_0040;

/// `DDS_HEADER.dwCaps2` bit marking a cubemap texture (`DDSCAPS2_CUBEMAP`).
const DDSCAPS2_CUBEMAP_BIT: u32 = 0x0000_0200;

/// `DDS_HEADER_DXT10.miscFlag` bit marking a cubemap texture (`D3D10_RESOURCE_MISC_TEXTURECUBE`).
const DDS_DX10_MISC_TEXTURECUBE: u32 = 0x0000_0004;

/// Upper bound on decoded RGBA byte buffers matching `image_loaders.rs` (`0x7FFF_FFFF`).
const MAX_DECODED_RGBA_BYTES: usize = 0x7fff_ffff;

/// Signed 16-bit normalized scale factor matching `R_VaoPackNormal` / `R_VaoPackTangent`.
const SNORM16_SCALE: f32 = 32767.0;

/// Unsigned 16-bit normalized scale factor matching `R_VaoPackColor`.
const UNORM16_SCALE: f32 = 65535.0;

/// Epsilon below which a matrix determinant or triangle UV area is treated as degenerate.
const DEGENERATE_EPSILON: f32 = 1.0e-10;

/// Color interpolation mode for an 8-byte S3TC color block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ColorBlockMode {
    /// DXT1/BC1: `c0 <= c1` activates 3-color + transparent-black punchthrough mode.
    Dxt1PunchthroughAlpha,
    /// DXT3/BC2 and DXT5/BC3: always interpolates 4 opaque RGB colors.
    AlwaysFourColor,
}

/// Convert a clamped `f32` in `[-32767.0, 32767.0]` to `i16`.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "Rust std has no TryFrom<f32> for i16; input is clamped to [-32767.0, 32767.0]"
)]
fn f32_to_i16_clamped(value: f32) -> i16 {
    if value.is_nan() {
        return 0;
    }
    value.clamp(-SNORM16_SCALE, SNORM16_SCALE).round() as i16
}

/// Convert a clamped `f32` in `[0.0, 65535.0]` to `u16`.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Rust std has no TryFrom<f32> for u16; input is clamped to [0.0, 65535.0]"
)]
fn f32_to_u16_clamped(value: f32) -> u16 {
    if value.is_nan() {
        return 0;
    }
    value.clamp(0.0, UNORM16_SCALE).round() as u16
}

/// Convert a clamped `f32` in `[0.0, 255.0]` to `u8`.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Rust std has no TryFrom<f32> for u8; input is clamped to [0.0, 255.0]"
)]
fn f32_to_u8_clamped(value: f32) -> u8 {
    if value.is_nan() {
        return 0;
    }
    value.clamp(0.0, 255.0) as u8
}

// ============================================================================
// IEEE-754 binary16 (half-float) conversion
// ============================================================================

/// Convert an IEEE-754 `f32` (binary32) value to its IEEE-754 binary16
/// half-precision bit pattern (`FloatToHalf`).
///
/// Handles signed zeros (`+0.0` / `-0.0`), subnormals, normals, overflow to
/// signed infinity, infinities, and quiet `NaN`s using round-to-nearest-even.
pub fn f32_to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = u16::try_from((bits >> 16) & 0x8000).unwrap_or(0);
    let exp = (bits >> 23) & 0xff;
    let frac = bits & 0x007f_ffff;

    // Infinity or NaN
    if exp == 0xff {
        if frac == 0 {
            return sign | 0x7c00;
        }
        // Quiet NaN: set bit 9 (0x0200) and keep upper payload bits so payload is never zero.
        let payload = u16::try_from((frac >> 13) | 0x0200).unwrap_or(0x0200);
        return sign | 0x7c00 | payload;
    }

    // Overflow beyond max finite binary16 exponent (unbiased 15 => biased 142)
    if exp > 142 {
        return sign | 0x7c00;
    }

    // Normal binary16 range (unbiased -14..=15 => biased 113..=142)
    if exp >= 113 {
        let half_exp = exp - 112;
        let half_frac = frac >> 13;
        let remainder = frac & 0x0000_1fff;
        let round_up = u32::from(
            remainder > 0x0000_1000 || (remainder == 0x0000_1000 && (half_frac & 1) == 1),
        );
        let combined = ((half_exp << 10) | half_frac) + round_up;
        let payload = u16::try_from(combined).unwrap_or(0x7c00);
        return sign | payload;
    }

    // Underflow strictly below half of the smallest binary16 subnormal (2^-25)
    if exp < 102 {
        return sign;
    }

    // Subnormal binary16 (unbiased -25..=-15 => biased 102..=112)
    let mant = frac | 0x0080_0000;
    let shift = 126 - exp; // in 14..=24
    let half_mant = mant >> shift;
    let mask = (1_u32 << shift) - 1;
    let halfway = 1_u32 << (shift - 1);
    let remainder = mant & mask;
    let round_up = u32::from(remainder > halfway || (remainder == halfway && (half_mant & 1) == 1));
    let payload = u16::try_from(half_mant + round_up).unwrap_or(0);
    sign | payload
}

/// Convert an IEEE-754 binary16 half-precision bit pattern to `f32`
/// (`HalfToFloat`).
///
/// Exact for all finite values (including `+0.0`, `-0.0`, subnormals, and
/// normals), signed infinities, and quiet `NaN`s.
pub fn half_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1f);
    let frac = u32::from(bits & 0x03ff);

    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        // Subnormal binary16: value = (-1)^sign * frac * 2^-24
        // Normalize highest 1-bit of 10-bit `frac` into f32's implicit bit 23.
        let shift = frac.leading_zeros() - 8; // in 14..=23
        let f32_exp = 126 - shift; // in 103..=112
        let f32_frac = (frac << shift) & 0x007f_ffff;
        return f32::from_bits(sign | (f32_exp << 23) | f32_frac);
    }

    if exp == 31 {
        if frac == 0 {
            return f32::from_bits(sign | 0x7f80_0000);
        }
        return f32::from_bits(sign | 0x7fc0_0000 | (frac << 13));
    }

    let f32_exp = exp + 112;
    f32::from_bits(sign | (f32_exp << 23) | (frac << 13))
}

// ============================================================================
// Packed vertex attribute encoding/decoding (`tr_vbo.c`)
// ============================================================================

/// Pack a single signed normalized component in `[-1.0, 1.0]` into `i16`.
fn pack_snorm_i16(value: f32) -> i16 {
    if value.is_nan() {
        return 0;
    }
    f32_to_i16_clamped(value.clamp(-1.0, 1.0) * SNORM16_SCALE)
}

/// Unpack a single signed normalized `i16` into `[-1.0, 1.0]`.
fn unpack_snorm_i16(packed: i16) -> f32 {
    (f32::from(packed) / SNORM16_SCALE).clamp(-1.0, 1.0)
}

/// Pack a 3D unit normal into 4 signed 16-bit normalized components with `w = 0`
/// (`R_VaoPackNormal`).
pub fn pack_normal_i16(normal: [f32; 3]) -> [i16; 4] {
    [
        pack_snorm_i16(normal[0]),
        pack_snorm_i16(normal[1]),
        pack_snorm_i16(normal[2]),
        0,
    ]
}

/// Unpack a 3D normal from 4 signed 16-bit normalized components
/// (`R_VaoUnpackNormal`).
pub fn unpack_normal_i16(packed: [i16; 4]) -> [f32; 3] {
    [
        unpack_snorm_i16(packed[0]),
        unpack_snorm_i16(packed[1]),
        unpack_snorm_i16(packed[2]),
    ]
}

/// Pack a 4D tangent vector (unit `xyz` + bitangent handedness `w = ±1`) into
/// signed 16-bit normalized components (`R_VaoPackTangent`).
pub fn pack_tangent_i16(tangent: [f32; 4]) -> [i16; 4] {
    [
        pack_snorm_i16(tangent[0]),
        pack_snorm_i16(tangent[1]),
        pack_snorm_i16(tangent[2]),
        pack_snorm_i16(tangent[3]),
    ]
}

/// Unpack a 4D tangent vector (`xyz` + handedness `w`) from signed 16-bit
/// normalized components (`R_VaoUnpackTangent`).
pub fn unpack_tangent_i16(packed: [i16; 4]) -> [f32; 4] {
    [
        unpack_snorm_i16(packed[0]),
        unpack_snorm_i16(packed[1]),
        unpack_snorm_i16(packed[2]),
        unpack_snorm_i16(packed[3]),
    ]
}

/// Pack a 2D normalized texture coordinate in `[-1.0, 1.0]` into signed 16-bit
/// normalized components.
pub fn pack_texcoord_i16(texcoord: [f32; 2]) -> [i16; 2] {
    [pack_snorm_i16(texcoord[0]), pack_snorm_i16(texcoord[1])]
}

/// Unpack a 2D normalized texture coordinate from signed 16-bit components.
pub fn unpack_texcoord_i16(packed: [i16; 2]) -> [f32; 2] {
    [unpack_snorm_i16(packed[0]), unpack_snorm_i16(packed[1])]
}

/// Pack an RGBA color in `[0.0, 1.0]` into unsigned 16-bit normalized
/// components (`R_VaoPackColor`).
pub fn pack_color_u16(color: [f32; 4]) -> [u16; 4] {
    let pack = |c: f32| {
        if c.is_nan() {
            0
        } else {
            f32_to_u16_clamped(c.clamp(0.0, 1.0) * UNORM16_SCALE)
        }
    };
    [
        pack(color[0]),
        pack(color[1]),
        pack(color[2]),
        pack(color[3]),
    ]
}

/// Unpack an RGBA color from unsigned 16-bit normalized components into
/// `[0.0, 1.0]`.
pub fn unpack_color_u16(packed: [u16; 4]) -> [f32; 4] {
    [
        f32::from(packed[0]) / UNORM16_SCALE,
        f32::from(packed[1]) / UNORM16_SCALE,
        f32::from(packed[2]) / UNORM16_SCALE,
        f32::from(packed[3]) / UNORM16_SCALE,
    ]
}

// ============================================================================
// Vector & tangent-space TBN math (`tr_main.c`)
// ============================================================================

/// Dot product of two 3D vectors.
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Cross product `a x b` of two 3D vectors.
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Normalize a 3D vector, returning `None` if its length is near zero.
fn normalize3(v: [f32; 3]) -> Option<[f32; 3]> {
    let len_sq = dot3(v, v);
    if !len_sq.is_finite() || len_sq <= DEGENERATE_EPSILON * DEGENERATE_EPSILON {
        return None;
    }
    let inv_len = 1.0 / len_sq.sqrt();
    Some([v[0] * inv_len, v[1] * inv_len, v[2] * inv_len])
}

/// Pick a deterministic unit vector orthogonal to a unit normal `n`.
fn fallback_orthogonal(n: [f32; 3]) -> [f32; 3] {
    let ref_axis = if n[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    normalize3(cross3(ref_axis, n)).unwrap_or([1.0, 0.0, 0.0])
}

/// Compute a Gram-Schmidt orthogonalized tangent vector and bitangent
/// handedness sign (`w = ±1.0`) for a triangle (`R_CalcTexDirs` /
/// `R_CalcTangentSpace` / `R_CalcTangentVectors`).
///
/// The returned tangent `xyz` is unit length and orthogonal to `normal`, and
/// the bitangent can be reconstructed as `w * cross(normal, tangent.xyz)`.
/// Degenerate UVs or normals fall back to a deterministic orthogonal unit
/// tangent with handedness `+1.0`.
pub fn calc_triangle_tangent_space(
    p0: [f32; 3],
    p1: [f32; 3],
    p2: [f32; 3],
    uv0: [f32; 2],
    uv1: [f32; 2],
    uv2: [f32; 2],
    normal: [f32; 3],
) -> [f32; 4] {
    let Some(unit_normal) = normalize3(normal) else {
        return [1.0, 0.0, 0.0, 1.0];
    };

    let edge1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
    let edge2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];

    let s1 = uv1[0] - uv0[0];
    let t1 = uv1[1] - uv0[1];
    let s2 = uv2[0] - uv0[0];
    let t2 = uv2[1] - uv0[1];

    let det = s1 * t2 - s2 * t1;
    if !det.is_finite() || det.abs() < DEGENERATE_EPSILON {
        let fallback = fallback_orthogonal(unit_normal);
        return [fallback[0], fallback[1], fallback[2], 1.0];
    }

    let inv_det = 1.0 / det;
    let sdir = [
        (t2 * edge1[0] - t1 * edge2[0]) * inv_det,
        (t2 * edge1[1] - t1 * edge2[1]) * inv_det,
        (t2 * edge1[2] - t1 * edge2[2]) * inv_det,
    ];
    let tdir = [
        (s1 * edge2[0] - s2 * edge1[0]) * inv_det,
        (s1 * edge2[1] - s2 * edge1[1]) * inv_det,
        (s1 * edge2[2] - s2 * edge1[2]) * inv_det,
    ];

    // Gram-Schmidt orthogonalize `sdir` against `unit_normal`.
    let n_dot_s = dot3(unit_normal, sdir);
    let ortho = [
        sdir[0] - unit_normal[0] * n_dot_s,
        sdir[1] - unit_normal[1] * n_dot_s,
        sdir[2] - unit_normal[2] * n_dot_s,
    ];
    let tangent = normalize3(ortho).unwrap_or_else(|| fallback_orthogonal(unit_normal));

    let n_cross_t = cross3(unit_normal, tangent);
    let handedness = if dot3(n_cross_t, tdir) < 0.0 {
        -1.0
    } else {
        1.0
    };

    [tangent[0], tangent[1], tangent[2], handedness]
}

// ============================================================================
// Column-major 4x4 matrix and 3D point/direction transforms (`tr_extramath.c`)
// ============================================================================

/// Build a column-major orthographic projection matrix matching `Mat4Ortho` in
/// `tr_extramath.c`.
///
/// Maps `[left, right]`, `[bottom, top]`, and `[z_near, z_far]` linearly to
/// normalized device coordinates `[-1, 1]`.
pub fn mat4_ortho(
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    z_near: f32,
    z_far: f32,
) -> [f32; 16] {
    let inv_rl = 1.0 / (right - left);
    let inv_tb = 1.0 / (top - bottom);
    let inv_fn = 1.0 / (z_far - z_near);

    [
        2.0 * inv_rl,
        0.0,
        0.0,
        0.0,
        0.0,
        2.0 * inv_tb,
        0.0,
        0.0,
        0.0,
        0.0,
        2.0 * inv_fn,
        0.0,
        -(right + left) * inv_rl,
        -(top + bottom) * inv_tb,
        -(z_far + z_near) * inv_fn,
        1.0,
    ]
}

/// Build a column-major right-handed `OpenGL` perspective projection matrix
/// (`R_SetupProjectionZ`), mapping eye-space `z` in `[-z_near, -z_far]` to
/// NDC `[-1, 1]`.
///
/// `fov_y_radians` is the vertical field of view in radians, and `aspect` is
/// `width / height`.
pub fn mat4_perspective(fov_y_radians: f32, aspect: f32, z_near: f32, z_far: f32) -> [f32; 16] {
    let focal = 1.0 / (fov_y_radians * 0.5).tan();
    let inv_depth = 1.0 / (z_far - z_near);

    [
        focal / aspect,
        0.0,
        0.0,
        0.0,
        0.0,
        focal,
        0.0,
        0.0,
        0.0,
        0.0,
        -(z_far + z_near) * inv_depth,
        -1.0,
        0.0,
        0.0,
        -(2.0 * z_far * z_near) * inv_depth,
        0.0,
    ]
}

/// Build a column-major right-handed `OpenGL` look-at view matrix (`Mat4View`),
/// placing `eye` at the origin and orienting `target - eye` along `-Z`.
pub fn mat4_look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> [f32; 16] {
    let forward = normalize3([target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]])
        .unwrap_or([0.0, 0.0, -1.0]);
    let side = normalize3(cross3(forward, up)).unwrap_or_else(|| fallback_orthogonal(forward));
    let true_up = cross3(side, forward);

    [
        side[0],
        true_up[0],
        -forward[0],
        0.0,
        side[1],
        true_up[1],
        -forward[1],
        0.0,
        side[2],
        true_up[2],
        -forward[2],
        0.0,
        -dot3(side, eye),
        -dot3(true_up, eye),
        dot3(forward, eye),
        1.0,
    ]
}

/// Multiply two column-major 4x4 matrices (`Mat4Multiply`), returning `a * b`.
pub fn mat4_multiply(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0_f32; 16];
    for col in 0..4 {
        let base = col * 4;
        for row in 0..4 {
            out[base + row] = a[row] * b[base]
                + a[4 + row] * b[base + 1]
                + a[8 + row] * b[base + 2]
                + a[12 + row] * b[base + 3];
        }
    }
    out
}

/// Invert a column-major affine 4x4 matrix (general invertible 3x3 linear part
/// plus translation; generalization of `Mat4SimpleInverse`).
///
/// Returns `None` if the upper-left 3x3 submatrix is singular.
pub fn mat4_invert_affine(matrix: &[f32; 16]) -> Option<[f32; 16]> {
    let col0 = [matrix[0], matrix[1], matrix[2]];
    let col1 = [matrix[4], matrix[5], matrix[6]];
    let col2 = [matrix[8], matrix[9], matrix[10]];
    let trans = [matrix[12], matrix[13], matrix[14]];

    let c1_x_c2 = cross3(col1, col2);
    let det = dot3(col0, c1_x_c2);
    if !det.is_finite() || det.abs() < DEGENERATE_EPSILON {
        return None;
    }

    let inv_det = 1.0 / det;
    let c2_x_c0 = cross3(col2, col0);
    let c0_x_c1 = cross3(col0, col1);

    let row0 = [
        c1_x_c2[0] * inv_det,
        c1_x_c2[1] * inv_det,
        c1_x_c2[2] * inv_det,
    ];
    let row1 = [
        c2_x_c0[0] * inv_det,
        c2_x_c0[1] * inv_det,
        c2_x_c0[2] * inv_det,
    ];
    let row2 = [
        c0_x_c1[0] * inv_det,
        c0_x_c1[1] * inv_det,
        c0_x_c1[2] * inv_det,
    ];

    Some([
        row0[0],
        row1[0],
        row2[0],
        0.0,
        row0[1],
        row1[1],
        row2[1],
        0.0,
        row0[2],
        row1[2],
        row2[2],
        0.0,
        -dot3(row0, trans),
        -dot3(row1, trans),
        -dot3(row2, trans),
        1.0,
    ])
}

/// Transform a 3D point (`w = 1.0`, including translation) by a column-major
/// affine 4x4 matrix.
pub fn vec3_transform_point(matrix: &[f32; 16], point: [f32; 3]) -> [f32; 3] {
    [
        matrix[0] * point[0] + matrix[4] * point[1] + matrix[8] * point[2] + matrix[12],
        matrix[1] * point[0] + matrix[5] * point[1] + matrix[9] * point[2] + matrix[13],
        matrix[2] * point[0] + matrix[6] * point[1] + matrix[10] * point[2] + matrix[14],
    ]
}

/// Transform a 3D direction vector (`w = 0.0`, ignoring translation) by the
/// upper-left 3x3 submatrix of a column-major 4x4 matrix.
pub fn vec3_transform_dir(matrix: &[f32; 16], dir: [f32; 3]) -> [f32; 3] {
    [
        matrix[0] * dir[0] + matrix[4] * dir[1] + matrix[8] * dir[2],
        matrix[1] * dir[0] + matrix[5] * dir[1] + matrix[9] * dir[2],
        matrix[2] * dir[0] + matrix[6] * dir[1] + matrix[10] * dir[2],
    ]
}

// ============================================================================
// HDR RGBM lightmap encoding/decoding (`ColorToRGBM` in `tr_bsp.c`)
// ============================================================================

/// Encode a linear HDR RGB color into 8-bit-per-channel RGBM with a shared
/// multiplier scaled by `max_range` (`ColorToRGBM`).
///
/// Negative or `NaN` channels are clamped to `0.0`, and components exceeding
/// `max_range` saturate cleanly at `255`.
pub fn rgbm_encode(rgb: [f32; 3], max_range: f32) -> [u8; 4] {
    if !max_range.is_finite() || max_range <= 0.0 {
        return [0, 0, 0, 0];
    }

    let sanitize = |c: f32| {
        if c.is_nan() || c <= 0.0 {
            0.0
        } else {
            c / max_range
        }
    };
    let scaled = [sanitize(rgb[0]), sanitize(rgb[1]), sanitize(rgb[2])];
    let max_comp = scaled[0]
        .max(scaled[1])
        .max(scaled[2])
        .clamp(1.0 / 255.0, 1.0);

    let m_byte = f32_to_u8_clamped((max_comp * 255.0).ceil());
    if m_byte == 0 {
        return [0, 0, 0, 0];
    }
    let m_norm = f32::from(m_byte) / 255.0;

    let encode_channel = |v: f32| f32_to_u8_clamped(((v / m_norm).clamp(0.0, 1.0) * 255.0).round());
    [
        encode_channel(scaled[0]),
        encode_channel(scaled[1]),
        encode_channel(scaled[2]),
        m_byte,
    ]
}

/// Decode an 8-bit RGBM texel back to linear HDR RGB using `max_range`.
pub fn rgbm_decode(rgbm: [u8; 4], max_range: f32) -> [f32; 3] {
    if !max_range.is_finite() || max_range <= 0.0 {
        return [0.0; 3];
    }
    let scale = (f32::from(rgbm[3]) / 255.0) * (max_range / 255.0);
    [
        f32::from(rgbm[0]) * scale,
        f32::from(rgbm[1]) * scale,
        f32::from(rgbm[2]) * scale,
    ]
}

// ============================================================================
// DDS / S3TC / BC4 / BC5 header parser and texture decoder (`tr_image_dds.c`)
// ============================================================================

/// Supported DDS pixel and block-compression formats.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DdsFormat {
    /// S3TC DXT1 / BC1 (8 bytes per 4x4 block; opaque or 1-bit punchthrough alpha).
    Dxt1,
    /// S3TC DXT3 / BC2 (16 bytes per 4x4 block; explicit 4-bit alpha).
    Dxt3,
    /// S3TC DXT5 / BC3 (16 bytes per 4x4 block; interpolated 8-bit alpha).
    Dxt5,
    /// RGTC1 / ATI1 / BC4 unsigned single-channel compression (8 bytes per 4x4 block).
    Bc4,
    /// RGTC2 / ATI2 / BC5 unsigned two-channel compression (16 bytes per 4x4 block).
    Bc5,
    /// Uncompressed 32-bit `R8G8B8A8` pixels.
    Rgba8,
    /// Uncompressed 32-bit `B8G8R8A8` pixels.
    Bgra8,
}

/// Parsed metadata from a DDS file header (`ddsHeader_t` + optional `DX10` extension).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DdsHeader {
    /// Texture width in pixels (`> 0`).
    pub width: u32,
    /// Texture height in pixels (`> 0`).
    pub height: u32,
    /// Number of mipmap levels (`>= 1`).
    pub mipmap_count: u32,
    /// Decoded pixel or block-compression format.
    pub format: DdsFormat,
    /// Whether the texture is flagged as a cubemap (`DDSCAPS2_CUBEMAP` or `DX10` `TEXTURECUBE`).
    pub is_cubemap: bool,
}

/// Error returned while parsing or decoding a DDS image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DdsError {
    /// Buffer is shorter than the required DDS header (128 bytes, or 148 bytes for `DX10`).
    TooShort,
    /// Leading 4 bytes are not `"DDS "`.
    InvalidMagic,
    /// Header `dwSize != 124` or `DDS_PIXELFORMAT.dwSize != 32`.
    InvalidHeaderSize,
    /// Unrecognized `FourCC`, unsupported `DXGI_FORMAT`, or unsupported pixel bitmasks.
    UnsupportedFormat,
    /// Payload after the header is shorter than required for mip level 0.
    TruncatedData,
    /// Width or height is zero, or total buffer size overflows.
    InvalidDimensions,
}

impl fmt::Display for DdsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(formatter, "DDS buffer is too short to hold the header"),
            Self::InvalidMagic => write!(formatter, "DDS buffer does not start with 'DDS '"),
            Self::InvalidHeaderSize => write!(formatter, "invalid DDS header or pixelformat size"),
            Self::UnsupportedFormat => write!(formatter, "unsupported DDS pixel or DXGI format"),
            Self::TruncatedData => write!(formatter, "DDS pixel payload is truncated"),
            Self::InvalidDimensions => write!(formatter, "DDS dimensions are zero or overflow"),
        }
    }
}

impl std::error::Error for DdsError {}

/// Read a little-endian `u32` at `offset` from a validated slice.
fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, DdsError> {
    let slice = bytes.get(offset..offset + 4).ok_or(DdsError::TooShort)?;
    let Ok(arr) = <[u8; 4]>::try_from(slice) else {
        return Err(DdsError::TooShort);
    };
    Ok(u32::from_le_bytes(arr))
}

/// Map a `DXGI_FORMAT` discriminant from a `DX10` header to [`DdsFormat`].
fn map_dxgi_format(dxgi_format: u32) -> Result<DdsFormat, DdsError> {
    match dxgi_format {
        70..=72 => Ok(DdsFormat::Dxt1),
        73..=75 => Ok(DdsFormat::Dxt3),
        76..=78 => Ok(DdsFormat::Dxt5),
        79 | 80 => Ok(DdsFormat::Bc4),
        82 | 83 => Ok(DdsFormat::Bc5),
        27..=29 => Ok(DdsFormat::Rgba8),
        87 | 90 | 91 => Ok(DdsFormat::Bgra8),
        _ => Err(DdsError::UnsupportedFormat),
    }
}

/// Parse a DDS header (both legacy `DDS_PIXELFORMAT` `FourCC` and `DX10`
/// extended headers) from `bytes`.
///
/// Returns `(header, data_offset)` where `data_offset` is `128` for legacy DDS
/// headers and `148` for `DX10` headers.
///
/// # Errors
///
/// Returns [`DdsError::TooShort`], [`DdsError::InvalidMagic`],
/// [`DdsError::InvalidHeaderSize`], [`DdsError::InvalidDimensions`], or
/// [`DdsError::UnsupportedFormat`] if the header is malformed or unsupported.
pub fn parse_dds_header(bytes: &[u8]) -> Result<(DdsHeader, usize), DdsError> {
    if bytes.len() < DDS_HEADER_TOTAL_LEN {
        return Err(DdsError::TooShort);
    }
    if bytes.get(0..4) != Some(DDS_MAGIC.as_slice()) {
        return Err(DdsError::InvalidMagic);
    }

    let header_size = read_u32_le(bytes, 4)?;
    let pf_size = read_u32_le(bytes, 76)?;
    if header_size != DDS_HEADER_SIZE || pf_size != DDS_PIXELFORMAT_SIZE {
        return Err(DdsError::InvalidHeaderSize);
    }

    let flags = read_u32_le(bytes, 8)?;
    let height = read_u32_le(bytes, 12)?;
    let width = read_u32_le(bytes, 16)?;
    if width == 0 || height == 0 {
        return Err(DdsError::InvalidDimensions);
    }

    let raw_mips = read_u32_le(bytes, 28)?;
    let mipmap_count = if (flags & DDS_FLAG_MIPMAPCOUNT) != 0 && raw_mips > 0 {
        raw_mips
    } else {
        1
    };

    let pf_flags = read_u32_le(bytes, 80)?;
    let fourcc = bytes.get(84..88).ok_or(DdsError::TooShort)?;
    let caps2 = read_u32_le(bytes, 112)?;
    let mut is_cubemap = (caps2 & DDSCAPS2_CUBEMAP_BIT) != 0;

    let (format, data_offset) = if (pf_flags & DDSPF_FOURCC) != 0 {
        if fourcc == b"DX10" {
            if bytes.len() < DDS_DX10_TOTAL_LEN {
                return Err(DdsError::TooShort);
            }
            let dxgi_format = read_u32_le(bytes, 128)?;
            let misc_flag = read_u32_le(bytes, 136)?;
            if (misc_flag & DDS_DX10_MISC_TEXTURECUBE) != 0 {
                is_cubemap = true;
            }
            (map_dxgi_format(dxgi_format)?, DDS_DX10_TOTAL_LEN)
        } else {
            let legacy_format = match fourcc {
                b"DXT1" => DdsFormat::Dxt1,
                b"DXT2" | b"DXT3" => DdsFormat::Dxt3,
                b"DXT4" | b"DXT5" => DdsFormat::Dxt5,
                b"ATI1" | b"BC4U" => DdsFormat::Bc4,
                b"ATI2" | b"BC5U" => DdsFormat::Bc5,
                _ => return Err(DdsError::UnsupportedFormat),
            };
            (legacy_format, DDS_HEADER_TOTAL_LEN)
        }
    } else if (pf_flags & (DDSPF_RGB | DDSPF_ALPHAPIXELS)) == (DDSPF_RGB | DDSPF_ALPHAPIXELS) {
        let rgb_bits = read_u32_le(bytes, 88)?;
        let r_mask = read_u32_le(bytes, 92)?;
        let g_mask = read_u32_le(bytes, 96)?;
        let b_mask = read_u32_le(bytes, 100)?;
        let a_mask = read_u32_le(bytes, 104)?;

        if rgb_bits != 32 || a_mask != 0xff00_0000 || g_mask != 0x0000_ff00 {
            return Err(DdsError::UnsupportedFormat);
        }
        let uncompressed = match (r_mask, b_mask) {
            (0x0000_00ff, 0x00ff_0000) => DdsFormat::Rgba8,
            (0x00ff_0000, 0x0000_00ff) => DdsFormat::Bgra8,
            _ => return Err(DdsError::UnsupportedFormat),
        };
        (uncompressed, DDS_HEADER_TOTAL_LEN)
    } else {
        return Err(DdsError::UnsupportedFormat);
    };

    Ok((
        DdsHeader {
            width,
            height,
            mipmap_count,
            format,
            is_cubemap,
        },
        data_offset,
    ))
}

/// Expand a 16-bit RGB565 value to 8-bit RGB using bit replication.
fn expand_rgb565(color: u16) -> [u8; 3] {
    let r5 = u8::try_from((color >> 11) & 0x1f).unwrap_or(0);
    let g6 = u8::try_from((color >> 5) & 0x3f).unwrap_or(0);
    let b5 = u8::try_from(color & 0x1f).unwrap_or(0);
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ]
}

/// Rounded `(2 * a + b) / 3` channel interpolation for S3TC palettes.
fn lerp_two_thirds(a: u8, b: u8) -> u8 {
    let num = 2 * u16::from(a) + u16::from(b) + 1;
    u8::try_from(num / 3).unwrap_or(255)
}

/// Average `(a + b) / 2` channel interpolation for DXT1 3-color palettes.
fn lerp_half(a: u8, b: u8) -> u8 {
    let num = u16::from(a) + u16::from(b);
    u8::try_from(num / 2).unwrap_or(255)
}

/// Decode an 8-byte S3TC color block into 16 RGBA pixels in row-major order.
fn decode_dxt_color_block(block: [u8; 8], mode: ColorBlockMode) -> [[u8; 4]; 16] {
    let c0_raw = u16::from_le_bytes([block[0], block[1]]);
    let c1_raw = u16::from_le_bytes([block[2], block[3]]);
    let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);

    let c0 = expand_rgb565(c0_raw);
    let c1 = expand_rgb565(c1_raw);

    let palette: [[u8; 4]; 4] = if mode == ColorBlockMode::AlwaysFourColor || c0_raw > c1_raw {
        [
            [c0[0], c0[1], c0[2], 255],
            [c1[0], c1[1], c1[2], 255],
            [
                lerp_two_thirds(c0[0], c1[0]),
                lerp_two_thirds(c0[1], c1[1]),
                lerp_two_thirds(c0[2], c1[2]),
                255,
            ],
            [
                lerp_two_thirds(c1[0], c0[0]),
                lerp_two_thirds(c1[1], c0[1]),
                lerp_two_thirds(c1[2], c0[2]),
                255,
            ],
        ]
    } else {
        [
            [c0[0], c0[1], c0[2], 255],
            [c1[0], c1[1], c1[2], 255],
            [
                lerp_half(c0[0], c1[0]),
                lerp_half(c0[1], c1[1]),
                lerp_half(c0[2], c1[2]),
                255,
            ],
            [0, 0, 0, 0],
        ]
    };

    let mut out = [[0_u8; 4]; 16];
    for (i, pixel) in out.iter_mut().enumerate() {
        let shift = u32::try_from(i * 2).unwrap_or(0);
        let idx = usize::try_from((indices >> shift) & 0x3).unwrap_or(0);
        *pixel = palette[idx];
    }
    out
}

/// Decode a single 8-byte DXT1 / BC1 block into 16 RGBA pixels (row-major 4x4).
///
/// Supports both 4-color opaque mode (`c0 > c1`) and 3-color plus 1-bit
/// transparent-black mode (`c0 <= c1`).
pub fn decode_dxt1_block(block: &[u8; 8]) -> [[u8; 4]; 16] {
    decode_dxt_color_block(*block, ColorBlockMode::Dxt1PunchthroughAlpha)
}

/// Decode a single 16-byte DXT3 / BC2 block into 16 RGBA pixels (row-major 4x4).
///
/// The leading 8 bytes provide explicit 4-bit alpha values (bit-replicated to
/// 8 bits), and the trailing 8 bytes encode a 4-color RGB565 block.
pub fn decode_dxt3_block(block: &[u8; 16]) -> [[u8; 4]; 16] {
    let alpha_bits = u64::from_le_bytes([
        block[0], block[1], block[2], block[3], block[4], block[5], block[6], block[7],
    ]);
    let color_block = [
        block[8], block[9], block[10], block[11], block[12], block[13], block[14], block[15],
    ];
    let mut pixels = decode_dxt_color_block(color_block, ColorBlockMode::AlwaysFourColor);

    for (i, pixel) in pixels.iter_mut().enumerate() {
        let shift = u32::try_from(i * 4).unwrap_or(0);
        let a4 = u8::try_from((alpha_bits >> shift) & 0x0f).unwrap_or(0);
        pixel[3] = (a4 << 4) | a4;
    }
    pixels
}

/// Decode a single 8-byte unsigned BC4 / RGTC1 / ATI1 block (also used as the
/// DXT5 alpha block) into 16 single-channel `u8` samples (row-major 4x4).
pub fn decode_bc4_block(block: &[u8; 8]) -> [u8; 16] {
    let e0 = block[0];
    let e1 = block[1];
    let e0_u16 = u16::from(e0);
    let e1_u16 = u16::from(e1);

    let mut palette = [0_u8; 8];
    palette[0] = e0;
    palette[1] = e1;
    if e0 > e1 {
        palette[2] = u8::try_from((6 * e0_u16 + e1_u16 + 3) / 7).unwrap_or(255);
        palette[3] = u8::try_from((5 * e0_u16 + 2 * e1_u16 + 3) / 7).unwrap_or(255);
        palette[4] = u8::try_from((4 * e0_u16 + 3 * e1_u16 + 3) / 7).unwrap_or(255);
        palette[5] = u8::try_from((3 * e0_u16 + 4 * e1_u16 + 3) / 7).unwrap_or(255);
        palette[6] = u8::try_from((2 * e0_u16 + 5 * e1_u16 + 3) / 7).unwrap_or(255);
        palette[7] = u8::try_from((e0_u16 + 6 * e1_u16 + 3) / 7).unwrap_or(255);
    } else {
        palette[2] = u8::try_from((4 * e0_u16 + e1_u16 + 2) / 5).unwrap_or(255);
        palette[3] = u8::try_from((3 * e0_u16 + 2 * e1_u16 + 2) / 5).unwrap_or(255);
        palette[4] = u8::try_from((2 * e0_u16 + 3 * e1_u16 + 2) / 5).unwrap_or(255);
        palette[5] = u8::try_from((e0_u16 + 4 * e1_u16 + 2) / 5).unwrap_or(255);
        palette[6] = 0;
        palette[7] = 255;
    }

    let index_bits = u64::from_le_bytes([
        block[2], block[3], block[4], block[5], block[6], block[7], 0, 0,
    ]);

    let mut out = [0_u8; 16];
    for (i, sample) in out.iter_mut().enumerate() {
        let shift = u32::try_from(i * 3).unwrap_or(0);
        let idx = usize::try_from((index_bits >> shift) & 0x7).unwrap_or(0);
        *sample = palette[idx];
    }
    out
}

/// Decode a single 16-byte DXT5 / BC3 block into 16 RGBA pixels (row-major 4x4).
///
/// The leading 8 bytes encode an interpolated BC4 alpha block and the trailing
/// 8 bytes encode a 4-color RGB565 block.
pub fn decode_dxt5_block(block: &[u8; 16]) -> [[u8; 4]; 16] {
    let alpha_block = [
        block[0], block[1], block[2], block[3], block[4], block[5], block[6], block[7],
    ];
    let color_block = [
        block[8], block[9], block[10], block[11], block[12], block[13], block[14], block[15],
    ];
    let alphas = decode_bc4_block(&alpha_block);
    let mut pixels = decode_dxt_color_block(color_block, ColorBlockMode::AlwaysFourColor);
    for (pixel, alpha) in pixels.iter_mut().zip(alphas) {
        pixel[3] = alpha;
    }
    pixels
}

/// Decode a single 16-byte unsigned BC5 / RGTC2 / ATI2 block into 16 `[R, G]`
/// channel pairs (row-major 4x4).
pub fn decode_bc5_block(block: &[u8; 16]) -> [[u8; 2]; 16] {
    let red_block = [
        block[0], block[1], block[2], block[3], block[4], block[5], block[6], block[7],
    ];
    let green_block = [
        block[8], block[9], block[10], block[11], block[12], block[13], block[14], block[15],
    ];
    let reds = decode_bc4_block(&red_block);
    let greens = decode_bc4_block(&green_block);
    std::array::from_fn(|i| [reds[i], greens[i]])
}

/// Copy a decoded 4x4 block of RGBA pixels into the destination buffer,
/// clipping cleanly against non-multiple-of-4 image dimensions.
fn blit_block_rgba(
    dst: &mut [u8],
    width: usize,
    height: usize,
    block_x: usize,
    block_y: usize,
    pixels: &[[u8; 4]; 16],
) {
    for py in 0..4 {
        let y = block_y * 4 + py;
        if y >= height {
            break;
        }
        for px in 0..4 {
            let x = block_x * 4 + px;
            if x >= width {
                break;
            }
            let dst_offset = (y * width + x) * 4;
            if let Some(dst_px) = dst.get_mut(dst_offset..dst_offset + 4) {
                dst_px.copy_from_slice(&pixels[py * 4 + px]);
            }
        }
    }
}

/// Block-compressed subset of [`DdsFormat`] for exhaustive decoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BlockFormat {
    Dxt1,
    Dxt3,
    Dxt5,
    Bc4,
    Bc5,
}

impl BlockFormat {
    /// Byte length of a single 4x4 compressed block.
    const fn block_stride(self) -> usize {
        match self {
            Self::Dxt1 | Self::Bc4 => 8,
            Self::Dxt3 | Self::Dxt5 | Self::Bc5 => 16,
        }
    }

    /// Decode one compressed block slice into 16 RGBA pixels.
    fn decode_block(self, block_slice: &[u8]) -> Result<[[u8; 4]; 16], DdsError> {
        match self {
            Self::Dxt1 => {
                let Ok(arr) = <[u8; 8]>::try_from(block_slice) else {
                    return Err(DdsError::TruncatedData);
                };
                Ok(decode_dxt1_block(&arr))
            }
            Self::Dxt3 => {
                let Ok(arr) = <[u8; 16]>::try_from(block_slice) else {
                    return Err(DdsError::TruncatedData);
                };
                Ok(decode_dxt3_block(&arr))
            }
            Self::Dxt5 => {
                let Ok(arr) = <[u8; 16]>::try_from(block_slice) else {
                    return Err(DdsError::TruncatedData);
                };
                Ok(decode_dxt5_block(&arr))
            }
            Self::Bc4 => {
                let Ok(arr) = <[u8; 8]>::try_from(block_slice) else {
                    return Err(DdsError::TruncatedData);
                };
                let reds = decode_bc4_block(&arr);
                Ok(std::array::from_fn(|i| [reds[i], 0, 0, 255]))
            }
            Self::Bc5 => {
                let Ok(arr) = <[u8; 16]>::try_from(block_slice) else {
                    return Err(DdsError::TruncatedData);
                };
                let rg = decode_bc5_block(&arr);
                Ok(std::array::from_fn(|i| [rg[i][0], rg[i][1], 0, 255]))
            }
        }
    }
}

/// Decode mip level 0 of a block-compressed DDS image into RGBA bytes.
fn decode_block_compressed_rgba(
    payload: &[u8],
    width: usize,
    height: usize,
    rgba_len: usize,
    format: BlockFormat,
) -> Result<Vec<u8>, DdsError> {
    let blocks_x = width.div_ceil(4);
    let blocks_y = height.div_ceil(4);
    let block_stride = format.block_stride();
    let required_bytes = blocks_x
        .checked_mul(blocks_y)
        .and_then(|blocks| blocks.checked_mul(block_stride))
        .ok_or(DdsError::InvalidDimensions)?;
    let src = payload
        .get(..required_bytes)
        .ok_or(DdsError::TruncatedData)?;

    let mut rgba = vec![0_u8; rgba_len];
    for by in 0..blocks_y {
        for bx in 0..blocks_x {
            let offset = (by * blocks_x + bx) * block_stride;
            let block_slice = src
                .get(offset..offset + block_stride)
                .ok_or(DdsError::TruncatedData)?;
            let pixels = format.decode_block(block_slice)?;
            blit_block_rgba(&mut rgba, width, height, bx, by, &pixels);
        }
    }
    Ok(rgba)
}

/// Decode mip level 0 of a DDS image into an [`RgbaImageData`] buffer.
///
/// Supports `DXT1`, `DXT3`, `DXT5`, `BC4` (expanded to `[R, 0, 0, 255]`),
/// `BC5` (expanded to `[R, G, 0, 255]`), `RGBA8`, and `BGRA8`, including
/// textures whose width or height is not a multiple of 4.
///
/// # Errors
///
/// Returns any header error from [`parse_dds_header`], [`DdsError::InvalidDimensions`]
/// if the decoded buffer size exceeds `0x7FFF_FFFF` bytes or overflows,
/// or [`DdsError::TruncatedData`] if the payload is shorter than mip level 0.
pub fn decode_dds_rgba(bytes: &[u8]) -> Result<RgbaImageData, DdsError> {
    let (header, data_offset) = parse_dds_header(bytes)?;
    let Ok(width) = usize::try_from(header.width) else {
        return Err(DdsError::InvalidDimensions);
    };
    let Ok(height) = usize::try_from(header.height) else {
        return Err(DdsError::InvalidDimensions);
    };
    let rgba_len = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(DdsError::InvalidDimensions)?;
    if rgba_len > MAX_DECODED_RGBA_BYTES {
        return Err(DdsError::InvalidDimensions);
    }

    let payload = bytes.get(data_offset..).ok_or(DdsError::TruncatedData)?;

    let rgba = match header.format {
        DdsFormat::Rgba8 => payload
            .get(..rgba_len)
            .ok_or(DdsError::TruncatedData)?
            .to_vec(),
        DdsFormat::Bgra8 => {
            let src = payload.get(..rgba_len).ok_or(DdsError::TruncatedData)?;
            let mut out = Vec::with_capacity(rgba_len);
            for chunk in src.as_chunks::<4>().0 {
                out.extend_from_slice(&[chunk[2], chunk[1], chunk[0], chunk[3]]);
            }
            out
        }
        DdsFormat::Dxt1 => {
            decode_block_compressed_rgba(payload, width, height, rgba_len, BlockFormat::Dxt1)?
        }
        DdsFormat::Dxt3 => {
            decode_block_compressed_rgba(payload, width, height, rgba_len, BlockFormat::Dxt3)?
        }
        DdsFormat::Dxt5 => {
            decode_block_compressed_rgba(payload, width, height, rgba_len, BlockFormat::Dxt5)?
        }
        DdsFormat::Bc4 => {
            decode_block_compressed_rgba(payload, width, height, rgba_len, BlockFormat::Bc4)?
        }
        DdsFormat::Bc5 => {
            decode_block_compressed_rgba(payload, width, height, rgba_len, BlockFormat::Bc5)?
        }
    };

    RgbaImageData::new(header.width, header.height, rgba).ok_or(DdsError::InvalidDimensions)
}
