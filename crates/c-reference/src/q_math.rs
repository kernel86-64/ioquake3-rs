//! Safe wrappers around the C `q_math.c` reference functions.

use std::ffi::{c_int, c_uint};

// C `AngleVectors` keeps its sin/cos temporaries in function-static floats and
// is therefore not re-entrant. Differential tests run in parallel, so all C
// calls into AngleVectors/AnglesToAxis are serialized through this lock.
static ANGLE_VECTORS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

unsafe extern "C" {
    fn ref_q_rand(seed: *mut c_int) -> c_int;
    fn ref_q_random(seed: *mut c_int) -> f32;
    fn ref_q_crandom(seed: *mut c_int) -> f32;
    fn ref_clamp_char(i: c_int) -> c_int;
    fn ref_clamp_short(i: c_int) -> c_int;
    fn ref_dir_to_byte(dir: *const f32) -> c_int;
    fn ref_byte_to_dir(b: c_int, out: *mut f32);
    fn ref_color_bytes3(r: f32, g: f32, b: f32) -> c_uint;
    fn ref_color_bytes4(r: f32, g: f32, b: f32, a: f32) -> c_uint;
    fn ref_normalize_color(input: *const f32, out: *mut f32) -> f32;
    fn ref_plane_from_points(a: *const f32, b: *const f32, c: *const f32, plane: *mut f32)
    -> c_int;
    fn ref_rotate_point_around_vector(
        dir: *const f32,
        point: *const f32,
        degrees: f32,
        dst: *mut f32,
    );
    fn ref_rotate_around_direction(axis_in: *const f32, yaw: f32, axis_out: *mut f32);
    fn ref_vectoangles(v: *const f32, angles: *mut f32);
    fn ref_angles_to_axis(angles: *const f32, axis: *mut f32);
    fn ref_axis_clear(axis: *mut f32);
    fn ref_axis_copy(input: *const f32, out: *mut f32);
    fn ref_project_point_on_plane(p: *const f32, normal: *const f32, dst: *mut f32);
    fn ref_make_normal_vectors(forward: *const f32, right: *mut f32, up: *mut f32);
    fn ref_vector_rotate(input: *const f32, matrix: *const f32, out: *mut f32);
    fn ref_q_rsqrt(x: f32) -> f32;
    fn ref_q_fabs(x: f32) -> f32;
    fn ref_lerp_angle(from: f32, to: f32, frac: f32) -> f32;
    fn ref_angle_subtract(a1: f32, a2: f32) -> f32;
    fn ref_angles_subtract(v1: *const f32, v2: *const f32, v3: *mut f32);
    fn ref_angle_mod(a: f32) -> f32;
    fn ref_angle_normalize_360(a: f32) -> f32;
    fn ref_angle_normalize_180(a: f32) -> f32;
    fn ref_angle_delta(a1: f32, a2: f32) -> f32;
    fn ref_set_plane_signbits(normal: *const f32) -> c_int;
    fn ref_box_on_plane_side(
        emins: *const f32,
        emaxs: *const f32,
        normal: *const f32,
        dist: f32,
        plane_type: c_int,
        signbits: c_int,
    ) -> c_int;
    fn ref_radius_from_bounds(mins: *const f32, maxs: *const f32) -> f32;
    fn ref_clear_bounds(mins: *mut f32, maxs: *mut f32);
    fn ref_add_point_to_bounds(v: *const f32, mins: *mut f32, maxs: *mut f32);
    fn ref_bounds_intersect(
        mins: *const f32,
        maxs: *const f32,
        mins2: *const f32,
        maxs2: *const f32,
    ) -> c_int;
    fn ref_bounds_intersect_sphere(
        mins: *const f32,
        maxs: *const f32,
        origin: *const f32,
        radius: f32,
    ) -> c_int;
    fn ref_bounds_intersect_point(mins: *const f32, maxs: *const f32, origin: *const f32) -> c_int;
    fn ref_vector_normalize(v: *mut f32) -> f32;
    fn ref_vector_normalize2(v: *const f32, out: *mut f32) -> f32;
    fn ref_vector_ma(a: *const f32, scale: f32, b: *const f32, out: *mut f32);
    fn ref_dot_product(a: *const f32, b: *const f32) -> f32;
    fn ref_vector_subtract(a: *const f32, b: *const f32, out: *mut f32);
    fn ref_vector_add(a: *const f32, b: *const f32, out: *mut f32);
    fn ref_vector_copy(input: *const f32, out: *mut f32);
    fn ref_vector_scale(input: *const f32, scale: f32, out: *mut f32);
    fn ref_vector4_scale(input: *const f32, scale: f32, out: *mut f32);
    fn ref_q_log2(val: c_int) -> c_int;
    fn ref_matrix_multiply(in1: *const f32, in2: *const f32, out: *mut f32);
    fn ref_angle_vectors(angles: *const f32, forward: *mut f32, right: *mut f32, up: *mut f32);
    fn ref_perpendicular_vector(src: *const f32, dst: *mut f32);
    fn ref_q_isnan(x: f32) -> c_int;
    fn ref_q_acos(c: f32) -> f32;
    fn ref_cross_product(a: *const f32, b: *const f32, out: *mut f32);
    fn ref_vector_length(v: *const f32) -> f32;
    fn ref_vector_length_squared(v: *const f32) -> f32;
}

pub fn q_rand(seed: &mut i32) -> i32 {
    // SAFETY: seed is a valid mutable int for the call.
    unsafe { ref_q_rand(seed) }
}

pub fn q_random(seed: &mut i32) -> f32 {
    // SAFETY: seed is a valid mutable int for the call.
    unsafe { ref_q_random(seed) }
}

pub fn q_crandom(seed: &mut i32) -> f32 {
    // SAFETY: seed is a valid mutable int for the call.
    unsafe { ref_q_crandom(seed) }
}

pub fn clamp_char(i: i32) -> i32 {
    // SAFETY: pure scalar function.
    unsafe { ref_clamp_char(i) }
}

pub fn clamp_short(i: i32) -> i32 {
    // SAFETY: pure scalar function.
    unsafe { ref_clamp_short(i) }
}

pub fn dir_to_byte(dir: Option<&[f32; 3]>) -> i32 {
    match dir {
        // SAFETY: dir points to 3 valid floats for the call.
        Some(d) => unsafe { ref_dir_to_byte(d.as_ptr()) },
        // SAFETY: NULL is explicitly permitted by DirToByte.
        None => unsafe { ref_dir_to_byte(std::ptr::null()) },
    }
}

pub fn byte_to_dir(b: i32) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: out has 3 writable floats.
    unsafe { ref_byte_to_dir(b, out.as_mut_ptr()) };
    out
}

pub fn color_bytes3(r: f32, g: f32, b: f32) -> u32 {
    // SAFETY: pure scalar function.
    unsafe { ref_color_bytes3(r, g, b) }
}

pub fn color_bytes4(r: f32, g: f32, b: f32, a: f32) -> u32 {
    // SAFETY: pure scalar function.
    unsafe { ref_color_bytes4(r, g, b, a) }
}

pub fn normalize_color(input: &[f32; 3]) -> (f32, [f32; 3]) {
    let mut out = [0.0_f32; 3];
    // SAFETY: input and out each have 3 valid floats.
    let max = unsafe { ref_normalize_color(input.as_ptr(), out.as_mut_ptr()) };
    (max, out)
}

pub fn plane_from_points(a: &[f32; 3], b: &[f32; 3], c: &[f32; 3]) -> (bool, [f32; 4]) {
    let mut plane = [0.0_f32; 4];
    // SAFETY: all inputs/outputs have the required lengths.
    let ok =
        unsafe { ref_plane_from_points(a.as_ptr(), b.as_ptr(), c.as_ptr(), plane.as_mut_ptr()) };
    (ok != 0, plane)
}

pub fn rotate_point_around_vector(dir: &[f32; 3], point: &[f32; 3], degrees: f32) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: dir, point, out have 3 floats each.
    unsafe {
        ref_rotate_point_around_vector(dir.as_ptr(), point.as_ptr(), degrees, out.as_mut_ptr());
    };
    out
}

pub fn rotate_around_direction(axis: &[[f32; 3]; 3], yaw: f32) -> [[f32; 3]; 3] {
    let flat: Vec<f32> = axis.iter().flatten().copied().collect();
    let mut out = vec![0.0_f32; 9];
    // SAFETY: flat has 9 inputs and out has 9 writable floats.
    unsafe { ref_rotate_around_direction(flat.as_ptr(), yaw, out.as_mut_ptr()) };
    let mut result = [[0.0_f32; 3]; 3];
    for (i, row) in result.iter_mut().enumerate() {
        row.copy_from_slice(&out[i * 3..i * 3 + 3]);
    }
    result
}

pub fn vectoangles(v: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: v and out have 3 floats each.
    unsafe { ref_vectoangles(v.as_ptr(), out.as_mut_ptr()) };
    out
}

pub fn angles_to_axis(angles: &[f32; 3]) -> [[f32; 3]; 3] {
    let _guard = ANGLE_VECTORS_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut out = [0.0_f32; 9];
    // SAFETY: angles and out are valid for the call.
    unsafe { ref_angles_to_axis(angles.as_ptr(), out.as_mut_ptr()) };
    let mut result = [[0.0_f32; 3]; 3];
    for (i, row) in result.iter_mut().enumerate() {
        row.copy_from_slice(&out[i * 3..i * 3 + 3]);
    }
    result
}

pub fn axis_clear() -> [[f32; 3]; 3] {
    let mut out = [0.0_f32; 9];
    // SAFETY: out has 9 writable floats.
    unsafe { ref_axis_clear(out.as_mut_ptr()) };
    let mut result = [[0.0_f32; 3]; 3];
    for (i, row) in result.iter_mut().enumerate() {
        row.copy_from_slice(&out[i * 3..i * 3 + 3]);
    }
    result
}

pub fn axis_copy(axis: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let flat: Vec<f32> = axis.iter().flatten().copied().collect();
    let mut out = [0.0_f32; 9];
    // SAFETY: flat has 9 inputs and out has 9 writable floats.
    unsafe { ref_axis_copy(flat.as_ptr(), out.as_mut_ptr()) };
    let mut result = [[0.0_f32; 3]; 3];
    for (i, row) in result.iter_mut().enumerate() {
        row.copy_from_slice(&out[i * 3..i * 3 + 3]);
    }
    result
}

pub fn project_point_on_plane(p: &[f32; 3], normal: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: all arrays have 3 floats.
    unsafe { ref_project_point_on_plane(p.as_ptr(), normal.as_ptr(), out.as_mut_ptr()) };
    out
}

pub fn make_normal_vectors(forward: &[f32; 3]) -> ([f32; 3], [f32; 3]) {
    let mut right = [0.0_f32; 3];
    let mut up = [0.0_f32; 3];
    // SAFETY: forward/right/up have 3 floats each.
    unsafe { ref_make_normal_vectors(forward.as_ptr(), right.as_mut_ptr(), up.as_mut_ptr()) };
    (right, up)
}

pub fn vector_rotate(input: &[f32; 3], matrix: &[[f32; 3]; 3]) -> [f32; 3] {
    let flat: Vec<f32> = matrix.iter().flatten().copied().collect();
    let mut out = [0.0_f32; 3];
    // SAFETY: input/out have 3 floats, flat has 9 floats.
    unsafe { ref_vector_rotate(input.as_ptr(), flat.as_ptr(), out.as_mut_ptr()) };
    out
}

pub fn q_rsqrt(x: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_q_rsqrt(x) }
}
pub fn q_fabs(x: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_q_fabs(x) }
}
pub fn lerp_angle(from: f32, to: f32, frac: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_lerp_angle(from, to, frac) }
}
pub fn angle_subtract(a1: f32, a2: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_angle_subtract(a1, a2) }
}
pub fn angles_subtract(v1: &[f32; 3], v2: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: v1/v2/out have 3 floats each.
    unsafe { ref_angles_subtract(v1.as_ptr(), v2.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn angle_mod(a: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_angle_mod(a) }
}
pub fn angle_normalize_360(a: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_angle_normalize_360(a) }
}
pub fn angle_normalize_180(a: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_angle_normalize_180(a) }
}
pub fn angle_delta(a1: f32, a2: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_angle_delta(a1, a2) }
}
pub fn set_plane_signbits(normal: &[f32; 3]) -> i32 {
    // SAFETY: normal has 3 valid floats.
    unsafe { ref_set_plane_signbits(normal.as_ptr()) }
}
pub fn box_on_plane_side(
    emins: &[f32; 3],
    emaxs: &[f32; 3],
    normal: &[f32; 3],
    dist: f32,
    plane_type: i32,
    signbits: i32,
) -> i32 {
    // SAFETY: all pointer arguments point to 3 floats.
    unsafe {
        ref_box_on_plane_side(
            emins.as_ptr(),
            emaxs.as_ptr(),
            normal.as_ptr(),
            dist,
            plane_type,
            signbits,
        )
    }
}
pub fn radius_from_bounds(mins: &[f32; 3], maxs: &[f32; 3]) -> f32 {
    // SAFETY: mins/maxs have 3 floats each.
    unsafe { ref_radius_from_bounds(mins.as_ptr(), maxs.as_ptr()) }
}
pub fn clear_bounds() -> ([f32; 3], [f32; 3]) {
    let mut mins = [0.0_f32; 3];
    let mut maxs = [0.0_f32; 3];
    // SAFETY: mins/maxs have 3 writable floats each.
    unsafe { ref_clear_bounds(mins.as_mut_ptr(), maxs.as_mut_ptr()) };
    (mins, maxs)
}
pub fn add_point_to_bounds(v: &[f32; 3], mins: &mut [f32; 3], maxs: &mut [f32; 3]) {
    // SAFETY: v/mins/maxs have 3 floats each.
    unsafe { ref_add_point_to_bounds(v.as_ptr(), mins.as_mut_ptr(), maxs.as_mut_ptr()) };
}
pub fn bounds_intersect(
    mins: &[f32; 3],
    maxs: &[f32; 3],
    mins2: &[f32; 3],
    maxs2: &[f32; 3],
) -> bool {
    // SAFETY: all arrays have 3 floats.
    unsafe {
        ref_bounds_intersect(mins.as_ptr(), maxs.as_ptr(), mins2.as_ptr(), maxs2.as_ptr()) != 0
    }
}
pub fn bounds_intersect_sphere(
    mins: &[f32; 3],
    maxs: &[f32; 3],
    origin: &[f32; 3],
    radius: f32,
) -> bool {
    // SAFETY: all arrays have 3 floats.
    unsafe {
        ref_bounds_intersect_sphere(mins.as_ptr(), maxs.as_ptr(), origin.as_ptr(), radius) != 0
    }
}
pub fn bounds_intersect_point(mins: &[f32; 3], maxs: &[f32; 3], origin: &[f32; 3]) -> bool {
    // SAFETY: all arrays have 3 floats.
    unsafe { ref_bounds_intersect_point(mins.as_ptr(), maxs.as_ptr(), origin.as_ptr()) != 0 }
}
pub fn vector_normalize(v: &mut [f32; 3]) -> f32 {
    // SAFETY: v has 3 mutable floats.
    unsafe { ref_vector_normalize(v.as_mut_ptr()) }
}
pub fn vector_normalize2(v: &[f32; 3]) -> (f32, [f32; 3]) {
    let mut out = [0.0_f32; 3];
    // SAFETY: v/out have 3 floats each.
    let r = unsafe { ref_vector_normalize2(v.as_ptr(), out.as_mut_ptr()) };
    (r, out)
}
pub fn vector_ma(a: &[f32; 3], scale: f32, b: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: a/b/out have 3 floats each.
    unsafe { ref_vector_ma(a.as_ptr(), scale, b.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn dot_product(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    // SAFETY: a/b have 3 floats each.
    unsafe { ref_dot_product(a.as_ptr(), b.as_ptr()) }
}
pub fn vector_subtract(a: &[f32; 3], b: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: a/b/out have 3 floats each.
    unsafe { ref_vector_subtract(a.as_ptr(), b.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn vector_add(a: &[f32; 3], b: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: a/b/out have 3 floats each.
    unsafe { ref_vector_add(a.as_ptr(), b.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn vector_copy(input: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: input/out have 3 floats each.
    unsafe { ref_vector_copy(input.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn vector_scale(input: &[f32; 3], scale: f32) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: input/out have 3 floats each.
    unsafe { ref_vector_scale(input.as_ptr(), scale, out.as_mut_ptr()) };
    out
}
pub fn vector4_scale(input: &[f32; 4], scale: f32) -> [f32; 4] {
    let mut out = [0.0_f32; 4];
    // SAFETY: input/out have 4 floats each.
    unsafe { ref_vector4_scale(input.as_ptr(), scale, out.as_mut_ptr()) };
    out
}
pub fn q_log2(val: i32) -> i32 {
    // SAFETY: pure scalar function.
    unsafe { ref_q_log2(val) }
}
pub fn matrix_multiply(in1: &[[f32; 3]; 3], in2: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let a: Vec<f32> = in1.iter().flatten().copied().collect();
    let b: Vec<f32> = in2.iter().flatten().copied().collect();
    let mut out = [0.0_f32; 9];
    // SAFETY: a/b/out have 9 floats each.
    unsafe { ref_matrix_multiply(a.as_ptr(), b.as_ptr(), out.as_mut_ptr()) };
    let mut result = [[0.0_f32; 3]; 3];
    for (i, row) in result.iter_mut().enumerate() {
        row.copy_from_slice(&out[i * 3..i * 3 + 3]);
    }
    result
}
pub fn angle_vectors(angles: &[f32; 3]) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let _guard = ANGLE_VECTORS_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut forward = [0.0_f32; 3];
    let mut right = [0.0_f32; 3];
    let mut up = [0.0_f32; 3];
    // SAFETY: angles/forward/right/up have 3 floats each.
    unsafe {
        ref_angle_vectors(
            angles.as_ptr(),
            forward.as_mut_ptr(),
            right.as_mut_ptr(),
            up.as_mut_ptr(),
        );
    }
    (forward, right, up)
}
pub fn perpendicular_vector(src: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: src/out have 3 floats each.
    unsafe { ref_perpendicular_vector(src.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn q_isnan(x: f32) -> i32 {
    // SAFETY: pure scalar function.
    unsafe { ref_q_isnan(x) }
}
pub fn q_acos(c: f32) -> f32 {
    // SAFETY: pure scalar function.
    unsafe { ref_q_acos(c) }
}

pub fn cross_product(a: &[f32; 3], b: &[f32; 3]) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    // SAFETY: a/b/out have 3 floats each.
    unsafe { ref_cross_product(a.as_ptr(), b.as_ptr(), out.as_mut_ptr()) };
    out
}
pub fn vector_length(v: &[f32; 3]) -> f32 {
    // SAFETY: v has 3 valid floats.
    unsafe { ref_vector_length(v.as_ptr()) }
}
pub fn vector_length_squared(v: &[f32; 3]) -> f32 {
    // SAFETY: v has 3 valid floats.
    unsafe { ref_vector_length_squared(v.as_ptr()) }
}
