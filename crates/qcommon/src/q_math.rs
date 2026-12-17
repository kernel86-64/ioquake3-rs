//! Port of `code/qcommon/q_math.c`.

use std::f32::consts::PI;
use std::f64::consts::PI as PI64;

use crate::q_math_tables::BYTEDIRS;

/// Quake 3 3-component vector (`vec3_t`).
pub type Vec3 = [f32; 3];
/// Quake 3 4-component vector (`vec4_t`).
pub type Vec4 = [f32; 4];
/// Quake 3 3x3 matrix.
pub type Mat3 = [[f32; 3]; 3];

/// Number of encoded vertex normals (`NUMVERTEXNORMALS`).
pub const NUMVERTEXNORMALS: i32 = 162;

pub const VEC3_ORIGIN: Vec3 = [0.0, 0.0, 0.0];
pub const AXIS_DEFAULT: [Vec3; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub const COLOR_BLACK: Vec4 = [0.0, 0.0, 0.0, 1.0];
pub const COLOR_RED: Vec4 = [1.0, 0.0, 0.0, 1.0];
pub const COLOR_GREEN: Vec4 = [0.0, 1.0, 0.0, 1.0];
pub const COLOR_BLUE: Vec4 = [0.0, 0.0, 1.0, 1.0];
pub const COLOR_YELLOW: Vec4 = [1.0, 1.0, 0.0, 1.0];
pub const COLOR_MAGENTA: Vec4 = [1.0, 0.0, 1.0, 1.0];
pub const COLOR_CYAN: Vec4 = [0.0, 1.0, 1.0, 1.0];
pub const COLOR_WHITE: Vec4 = [1.0, 1.0, 1.0, 1.0];
pub const COLOR_LT_GREY: Vec4 = [0.75, 0.75, 0.75, 1.0];
pub const COLOR_MD_GREY: Vec4 = [0.5, 0.5, 0.5, 1.0];
pub const COLOR_DK_GREY: Vec4 = [0.25, 0.25, 0.25, 1.0];

pub const G_COLOR_TABLE: [Vec4; 8] = [
    [0.0, 0.0, 0.0, 1.0],
    [1.0, 0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0, 1.0],
    [1.0, 1.0, 0.0, 1.0],
    [0.0, 0.0, 1.0, 1.0],
    [0.0, 1.0, 1.0, 1.0],
    [1.0, 0.0, 1.0, 1.0],
    [1.0, 1.0, 1.0, 1.0],
];

/// `cplane_t` — a collision plane.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CPlane {
    pub normal: Vec3,
    pub dist: f32,
    pub plane_type: u8,
    pub signbits: u8,
    pub pad: [u8; 2],
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C calls double-precision libm functions with float arguments and rounds back to float"
)]
fn sin_c(x: f32) -> f32 {
    f64::from(x).sin() as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C calls double-precision libm functions with float arguments and rounds back to float"
)]
fn cos_c(x: f32) -> f32 {
    f64::from(x).cos() as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C calls double-precision sqrt with a float argument and rounds back to float"
)]
fn sqrt_c(x: f32) -> f32 {
    f64::from(x).sqrt() as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C calls double-precision acos with a float argument and rounds back to float"
)]
fn acos_c(x: f32) -> f32 {
    f64::from(x).acos() as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C computes DEG2RAD in double (M_PI from math.h) and stores to float"
)]
fn deg_to_rad_c(degrees: f32) -> f32 {
    (f64::from(degrees) * PI64 / 180.0) as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C computes AngleVectors angle in double (M_PI from math.h) and stores to float"
)]
fn angle_scale_c(degrees: f32) -> f32 {
    (f64::from(degrees) * (PI64 * 2.0 / 360.0)) as f32
}

/// `DotProduct` macro.
#[must_use]
pub fn dot_product(v1: &Vec3, v2: &Vec3) -> f32 {
    v1[0] * v2[0] + v1[1] * v2[1] + v1[2] * v2[2]
}

/// `CrossProduct` macro.
#[must_use]
pub fn cross_product(v1: &Vec3, v2: &Vec3) -> Vec3 {
    [
        v1[1] * v2[2] - v1[2] * v2[1],
        v1[2] * v2[0] - v1[0] * v2[2],
        v1[0] * v2[1] - v1[1] * v2[0],
    ]
}

/// `VectorSubtract` macro.
#[must_use]
pub fn vector_subtract(a: &Vec3, b: &Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `VectorAdd` macro.
#[must_use]
pub fn vector_add(a: &Vec3, b: &Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// `VectorScale` macro.
#[must_use]
pub fn vector_scale(v: &Vec3, scale: f32) -> Vec3 {
    [v[0] * scale, v[1] * scale, v[2] * scale]
}

/// `VectorMA` macro.
#[must_use]
pub fn vector_ma(v: &Vec3, scale: f32, b: &Vec3) -> Vec3 {
    [
        v[0] + b[0] * scale,
        v[1] + b[1] * scale,
        v[2] + b[2] * scale,
    ]
}

/// `_DotProduct` function form.
#[must_use]
pub fn macro_dot_product(v1: &Vec3, v2: &Vec3) -> f32 {
    dot_product(v1, v2)
}

/// `_VectorSubtract` function form.
#[must_use]
pub fn macro_vector_subtract(a: &Vec3, b: &Vec3) -> Vec3 {
    vector_subtract(a, b)
}

/// `_VectorAdd` function form.
#[must_use]
pub fn macro_vector_add(a: &Vec3, b: &Vec3) -> Vec3 {
    vector_add(a, b)
}

/// `_VectorCopy` function form.
#[must_use]
pub fn macro_vector_copy(v: &Vec3) -> Vec3 {
    *v
}

/// `_VectorScale` function form.
#[must_use]
pub fn macro_vector_scale(v: &Vec3, scale: f32) -> Vec3 {
    vector_scale(v, scale)
}

/// `_VectorMA` function form.
#[must_use]
pub fn macro_vector_ma(v: &Vec3, scale: f32, b: &Vec3) -> Vec3 {
    vector_ma(v, scale, b)
}

/// `VectorLength` inline.
#[must_use]
pub fn vector_length(v: &Vec3) -> f32 {
    sqrt_c(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
}

/// `VectorLengthSquared` inline.
#[must_use]
pub fn vector_length_squared(v: &Vec3) -> f32 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

/// `Q_rand`.
pub fn q_rand(seed: &mut i32) -> i32 {
    *seed = seed.wrapping_mul(69069).wrapping_add(1);
    *seed
}

/// `Q_random`.
#[must_use]
pub fn q_random(seed: &mut i32) -> f32 {
    let masked = q_rand(seed) & 0xffff;
    let value = u16::try_from(masked & 0xffff).unwrap_or(0);
    f32::from(value) / 65536.0_f32
}

/// `Q_crandom`.
#[must_use]
pub fn q_crandom(seed: &mut i32) -> f32 {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "2.0 * (Q_random - 0.5) is evaluated in double in C then returned as float"
    )]
    {
        (2.0_f64 * (f64::from(q_random(seed)) - 0.5)) as f32
    }
}

/// `ClampChar`.
#[must_use]
pub fn clamp_char(i: i32) -> i8 {
    if i < -128 {
        return -128;
    }
    if i > 127 {
        return 127;
    }
    i8::try_from(i).unwrap_or(0)
}

/// `ClampShort`.
#[must_use]
pub fn clamp_short(i: i32) -> i16 {
    if i < -32768 {
        return -32768;
    }
    if i > 0x7fff {
        return 0x7fff;
    }
    i16::try_from(i).unwrap_or(0)
}

/// `DirToByte`.
#[must_use]
pub fn dir_to_byte(dir: Option<&Vec3>) -> i32 {
    let Some(dir) = dir else {
        return 0;
    };
    let mut bestd = 0.0_f32;
    let mut best = 0_i32;
    for (i, normal) in BYTEDIRS.iter().enumerate() {
        let d = dot_product(dir, normal);
        if d > bestd {
            bestd = d;
            best = i32::try_from(i).unwrap_or(0);
        }
    }
    best
}

/// `ByteToDir`.
#[must_use]
pub fn byte_to_dir(b: i32) -> Vec3 {
    match usize::try_from(b) {
        Ok(index) if index < BYTEDIRS.len() => BYTEDIRS[index],
        _ => VEC3_ORIGIN,
    }
}

/// `ColorBytes3`. The high byte is zeroed (C leaves it uninitialized).
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "C stores float*255 directly into bytes (truncating conversion)"
)]
pub fn color_bytes3(r: f32, g: f32, b: f32) -> u32 {
    let bytes = [
        (r * 255.0_f32) as u8,
        (g * 255.0_f32) as u8,
        (b * 255.0_f32) as u8,
        0,
    ];
    u32::from_le_bytes(bytes)
}

/// `ColorBytes4`.
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "C stores float*255 directly into bytes (truncating conversion)"
)]
pub fn color_bytes4(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let bytes = [
        (r * 255.0_f32) as u8,
        (g * 255.0_f32) as u8,
        (b * 255.0_f32) as u8,
        (a * 255.0_f32) as u8,
    ];
    u32::from_le_bytes(bytes)
}

/// `NormalizeColor`; returns the maximum component and the normalized color.
#[must_use]
pub fn normalize_color(input: &Vec3) -> (f32, Vec3) {
    let mut max = input[0];
    if input[1] > max {
        max = input[1];
    }
    if input[2] > max {
        max = input[2];
    }
    if max == 0.0 {
        (max, VEC3_ORIGIN)
    } else {
        (max, [input[0] / max, input[1] / max, input[2] / max])
    }
}

/// `PlaneFromPoints`. Returns `None` when the triangle is degenerate.
#[must_use]
pub fn plane_from_points(a: &Vec3, b: &Vec3, c: &Vec3) -> Option<Vec4> {
    let d1 = vector_subtract(b, a);
    let d2 = vector_subtract(c, a);
    let mut plane = cross_product(&d2, &d1);
    if vector_normalize(&mut plane) == 0.0 {
        return None;
    }
    let dist = dot_product(a, &plane);
    Some([plane[0], plane[1], plane[2], dist])
}

/// `RotatePointAroundVector`.
#[must_use]
pub fn rotate_point_around_vector(dir: &Vec3, point: &Vec3, degrees: f32) -> Vec3 {
    let vf = *dir;
    let vr = perpendicular_vector(dir);
    let vup = cross_product(&vr, &vf);

    let m: Mat3 = [
        [vr[0], vup[0], vf[0]],
        [vr[1], vup[1], vf[1]],
        [vr[2], vup[2], vf[2]],
    ];
    let im: Mat3 = [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ];

    let rad = deg_to_rad_c(degrees);
    let zrot: Mat3 = [
        [cos_c(rad), sin_c(rad), 0.0],
        [-sin_c(rad), cos_c(rad), 0.0],
        [0.0, 0.0, 1.0],
    ];
    let tmpmat = matrix_multiply(&m, &zrot);
    let rot = matrix_multiply(&tmpmat, &im);
    [
        rot[0][0] * point[0] + rot[0][1] * point[1] + rot[0][2] * point[2],
        rot[1][0] * point[0] + rot[1][1] * point[1] + rot[1][2] * point[2],
        rot[2][0] * point[0] + rot[2][1] * point[1] + rot[2][2] * point[2],
    ]
}

/// `RotateAroundDirection`.
pub fn rotate_around_direction(axis: &mut [Vec3; 3], yaw: f32) {
    axis[1] = perpendicular_vector(&axis[0]);
    if yaw != 0.0 {
        let temp = axis[1];
        axis[1] = rotate_point_around_vector(&axis[0], &temp, yaw);
    }
    axis[2] = cross_product(&axis[0], &axis[1]);
}

/// `vectoangles`.
#[must_use]
pub fn vectoangles(value1: &Vec3) -> Vec3 {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "C uses double atan2/sqrt then assigns the result to float"
    )]
    fn atan2_deg(y: f32, x: f32) -> f32 {
        (f64::from(y).atan2(f64::from(x)) * 180.0 / PI64) as f32
    }

    let mut yaw;
    let pitch;
    if value1[1] == 0.0 && value1[0] == 0.0 {
        yaw = 0.0;
        if value1[2] > 0.0 {
            pitch = 90.0;
        } else {
            pitch = 270.0;
        }
    } else {
        if value1[0] != 0.0 {
            yaw = atan2_deg(value1[1], value1[0]);
        } else if value1[1] > 0.0 {
            yaw = 90.0;
        } else {
            yaw = 270.0;
        }
        if yaw < 0.0 {
            yaw += 360.0;
        }
        let forward = sqrt_c(value1[0] * value1[0] + value1[1] * value1[1]);
        let mut pitch_val = atan2_deg(value1[2], forward);
        if pitch_val < 0.0 {
            pitch_val += 360.0;
        }
        pitch = pitch_val;
    }
    [-pitch, yaw, 0.0]
}

/// `AnglesToAxis`.
#[must_use]
pub fn angles_to_axis(angles: &Vec3) -> [Vec3; 3] {
    let (forward, right, up) = angle_vectors(angles);
    [forward, vector_subtract(&VEC3_ORIGIN, &right), up]
}

/// `AxisClear`.
#[must_use]
pub fn axis_clear() -> [Vec3; 3] {
    AXIS_DEFAULT
}

/// `AxisCopy`.
#[must_use]
pub fn axis_copy(axis: &[Vec3; 3]) -> [Vec3; 3] {
    *axis
}

/// `ProjectPointOnPlane`.
#[must_use]
pub fn project_point_on_plane(p: &Vec3, normal: &Vec3) -> Vec3 {
    let inv_denom = 1.0_f32 / dot_product(normal, normal);
    let d = dot_product(normal, p) * inv_denom;
    let n = [
        normal[0] * inv_denom,
        normal[1] * inv_denom,
        normal[2] * inv_denom,
    ];
    [p[0] - d * n[0], p[1] - d * n[1], p[2] - d * n[2]]
}

/// `MakeNormalVectors`; returns `(right, up)`.
#[must_use]
pub fn make_normal_vectors(forward: &Vec3) -> (Vec3, Vec3) {
    let mut right = [forward[2], -forward[0], forward[1]];
    let d = dot_product(&right, forward);
    right = vector_ma(&right, -d, forward);
    let _ = vector_normalize(&mut right);
    let up = cross_product(&right, forward);
    (right, up)
}

/// `VectorRotate`.
#[must_use]
pub fn vector_rotate(input: &Vec3, matrix: &[Vec3; 3]) -> Vec3 {
    [
        dot_product(input, &matrix[0]),
        dot_product(input, &matrix[1]),
        dot_product(input, &matrix[2]),
    ]
}

/// `Q_rsqrt`.
#[must_use]
pub fn q_rsqrt(number: f32) -> f32 {
    let x2 = number * 0.5_f32;
    let bits = number.to_bits().cast_signed();
    let bits = 0x5f37_59df_i32.wrapping_sub(bits >> 1);
    let y = f32::from_bits(bits.cast_unsigned());
    let threehalfs = 1.5_f32;
    y * (threehalfs - (x2 * y * y))
}

/// `Q_fabs`.
#[must_use]
pub fn q_fabs(f: f32) -> f32 {
    f32::from_bits(f.to_bits() & 0x7fff_ffff)
}

/// `LerpAngle`.
#[must_use]
pub fn lerp_angle(from: f32, mut to: f32, frac: f32) -> f32 {
    if to - from > 180.0 {
        to -= 360.0;
    }
    if to - from < -180.0 {
        to += 360.0;
    }
    from + frac * (to - from)
}

/// `AngleSubtract`.
#[must_use]
pub fn angle_subtract(a1: f32, a2: f32) -> f32 {
    let mut a = a1 - a2;
    while a > 180.0 {
        a -= 360.0;
    }
    while a < -180.0 {
        a += 360.0;
    }
    a
}

/// `AnglesSubtract`.
#[must_use]
pub fn angles_subtract(v1: &Vec3, v2: &Vec3) -> Vec3 {
    [
        angle_subtract(v1[0], v2[0]),
        angle_subtract(v1[1], v2[1]),
        angle_subtract(v1[2], v2[2]),
    ]
}

/// `AngleMod`.
#[must_use]
pub fn angle_mod(a: f32) -> f32 {
    angle_normalize_360(a)
}

/// `AngleNormalize360`.
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C casts double angle scaling to int then masks with 65535"
)]
pub fn angle_normalize_360(angle: f32) -> f32 {
    let scaled = f64::from(angle) * (65536.0_f64 / 360.0_f64);
    let masked = (scaled as i32) & 0xffff;
    let out = (360.0_f64 / 65536.0_f64) * f64::from(u32::try_from(masked).unwrap_or(0));
    out as f32
}

/// `AngleNormalize180`.
#[must_use]
pub fn angle_normalize_180(mut angle: f32) -> f32 {
    angle = angle_normalize_360(angle);
    if angle > 180.0 {
        angle -= 360.0;
    }
    angle
}

/// `AngleDelta`.
#[must_use]
pub fn angle_delta(angle1: f32, angle2: f32) -> f32 {
    angle_normalize_180(angle1 - angle2)
}

/// `SetPlaneSignbits`.
pub fn set_plane_signbits(out: &mut CPlane) {
    let mut bits = 0_u8;
    for (j, &component) in out.normal.iter().enumerate() {
        if component < 0.0 {
            bits |= 1_u8 << j;
        }
    }
    out.signbits = bits;
}

/// `BoxOnPlaneSide`.
#[must_use]
pub fn box_on_plane_side(emins: &Vec3, emaxs: &Vec3, p: &CPlane) -> i32 {
    if p.plane_type < 3 {
        let axis = usize::from(p.plane_type);
        if p.dist <= emins[axis] {
            return 1;
        }
        if p.dist >= emaxs[axis] {
            return 2;
        }
        return 3;
    }

    let mut dist = [0.0_f32; 2];
    if p.signbits < 8 {
        for i in 0..3 {
            let b = (p.signbits >> i) & 1;
            let b_index = usize::from(b);
            let other = 1 - b_index;
            dist[b_index] += p.normal[i] * emaxs[i];
            dist[other] += p.normal[i] * emins[i];
        }
    }
    let mut sides = 0;
    if dist[0] >= p.dist {
        sides = 1;
    }
    if dist[1] < p.dist {
        sides |= 2;
    }
    sides
}

/// `RadiusFromBounds`.
#[must_use]
pub fn radius_from_bounds(mins: &Vec3, maxs: &Vec3) -> f32 {
    let mut corner = [0.0_f32; 3];
    for i in 0..3 {
        let a = mins[i].abs();
        let b = maxs[i].abs();
        corner[i] = if a > b { a } else { b };
    }
    vector_length(&corner)
}

/// `ClearBounds`.
#[must_use]
pub fn clear_bounds() -> (Vec3, Vec3) {
    ([99999.0_f32; 3], [-99999.0_f32; 3])
}

/// `AddPointToBounds`.
pub fn add_point_to_bounds(v: &Vec3, mins: &mut Vec3, maxs: &mut Vec3) {
    for i in 0..3 {
        if v[i] < mins[i] {
            mins[i] = v[i];
        }
        if v[i] > maxs[i] {
            maxs[i] = v[i];
        }
    }
}

/// `BoundsIntersect`.
#[must_use]
pub fn bounds_intersect(mins: &Vec3, maxs: &Vec3, mins2: &Vec3, maxs2: &Vec3) -> bool {
    !(maxs[0] < mins2[0]
        || maxs[1] < mins2[1]
        || maxs[2] < mins2[2]
        || mins[0] > maxs2[0]
        || mins[1] > maxs2[1]
        || mins[2] > maxs2[2])
}

/// `BoundsIntersectSphere`.
#[must_use]
pub fn bounds_intersect_sphere(mins: &Vec3, maxs: &Vec3, origin: &Vec3, radius: f32) -> bool {
    !(origin[0] - radius > maxs[0]
        || origin[0] + radius < mins[0]
        || origin[1] - radius > maxs[1]
        || origin[1] + radius < mins[1]
        || origin[2] - radius > maxs[2]
        || origin[2] + radius < mins[2])
}

/// `BoundsIntersectPoint`.
#[must_use]
pub fn bounds_intersect_point(mins: &Vec3, maxs: &Vec3, origin: &Vec3) -> bool {
    !(origin[0] > maxs[0]
        || origin[0] < mins[0]
        || origin[1] > maxs[1]
        || origin[1] < mins[1]
        || origin[2] > maxs[2]
        || origin[2] < mins[2])
}

/// `VectorNormalize`.
pub fn vector_normalize(v: &mut Vec3) -> f32 {
    let mut length = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if length != 0.0 {
        let inv_len = 1.0_f32 / sqrt_c(length);
        length *= inv_len;
        v[0] *= inv_len;
        v[1] *= inv_len;
        v[2] *= inv_len;
    }
    length
}

/// `VectorNormalize2`; returns `(length, normalized)`.
#[must_use]
pub fn vector_normalize2(v: &Vec3) -> (f32, Vec3) {
    let mut length = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if length == 0.0 {
        (length, VEC3_ORIGIN)
    } else {
        let inv_len = 1.0_f32 / sqrt_c(length);
        length *= inv_len;
        (length, [v[0] * inv_len, v[1] * inv_len, v[2] * inv_len])
    }
}

/// `Vector4Scale`.
#[must_use]
pub fn vector4_scale(v: &Vec4, scale: f32) -> Vec4 {
    [v[0] * scale, v[1] * scale, v[2] * scale, v[3] * scale]
}

/// `Q_log2`.
#[must_use]
pub fn q_log2(val: i32) -> i32 {
    let mut val = val;
    let mut answer = 0;
    while {
        val >>= 1;
        val != 0
    } {
        answer += 1;
    }
    answer
}

/// `MatrixMultiply`.
#[must_use]
pub fn matrix_multiply(in1: &Mat3, in2: &Mat3) -> Mat3 {
    let mut out = [[0.0_f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = in1[i][0] * in2[0][j] + in1[i][1] * in2[1][j] + in1[i][2] * in2[2][j];
        }
    }
    out
}

/// `AngleVectors`; returns `(forward, right, up)`.
#[must_use]
pub fn angle_vectors(angles: &Vec3) -> (Vec3, Vec3, Vec3) {
    let angle = angle_scale_c(angles[1]);
    let sy = sin_c(angle);
    let cy = cos_c(angle);
    let angle = angle_scale_c(angles[0]);
    let sp = sin_c(angle);
    let cp = cos_c(angle);
    let angle = angle_scale_c(angles[2]);
    let sr = sin_c(angle);
    let cr = cos_c(angle);

    let forward = [cp * cy, cp * sy, -sp];
    let right = [
        -(sr * sp * cy) + cr * sy,
        -(sr * sp * sy) - cr * cy,
        -(sr * cp),
    ];
    let up = [cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp];
    (forward, right, up)
}

/// `PerpendicularVector`.
#[must_use]
pub fn perpendicular_vector(src: &Vec3) -> Vec3 {
    let mut pos = 0_usize;
    let mut minelem = 1.0_f32;
    for (i, &value) in src.iter().enumerate() {
        if value.abs() < minelem {
            pos = i;
            minelem = value.abs();
        }
    }
    let mut tempvec = [0.0_f32; 3];
    tempvec[pos] = 1.0_f32;
    let mut dst = project_point_on_plane(&tempvec, src);
    let _ = vector_normalize(&mut dst);
    dst
}

/// `Q_isnan`.
#[must_use]
pub fn q_isnan(x: f32) -> i32 {
    let mut ui = x.to_bits() & 0x7fff_ffff;
    ui = 0x7f80_0000_u32.wrapping_sub(ui);
    i32::try_from(ui >> 31).unwrap_or(0)
}

/// `Q_acos`.
#[must_use]
pub fn q_acos(c: f32) -> f32 {
    let angle = acos_c(c);
    if f64::from(angle) > PI64 {
        return PI;
    }
    if f64::from(angle) < -PI64 {
        return PI;
    }
    angle
}
