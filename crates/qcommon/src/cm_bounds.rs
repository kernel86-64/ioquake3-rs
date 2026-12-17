//! Bounds and vector helpers ported from `cm_test.c`/`cm_trace.c`.

pub const SURFACE_CLIP_EPSILON: f32 = 0.125;

pub fn bounds_intersect(mins: [f32; 3], maxs: [f32; 3], mins2: [f32; 3], maxs2: [f32; 3]) -> bool {
    !(maxs[0] < mins2[0] - SURFACE_CLIP_EPSILON
        || maxs[1] < mins2[1] - SURFACE_CLIP_EPSILON
        || maxs[2] < mins2[2] - SURFACE_CLIP_EPSILON
        || mins[0] > maxs2[0] + SURFACE_CLIP_EPSILON
        || mins[1] > maxs2[1] + SURFACE_CLIP_EPSILON
        || mins[2] > maxs2[2] + SURFACE_CLIP_EPSILON)
}

pub fn bounds_intersect_point(mins: [f32; 3], maxs: [f32; 3], point: [f32; 3]) -> bool {
    !(maxs[0] < point[0] - SURFACE_CLIP_EPSILON
        || maxs[1] < point[1] - SURFACE_CLIP_EPSILON
        || maxs[2] < point[2] - SURFACE_CLIP_EPSILON
        || mins[0] > point[0] + SURFACE_CLIP_EPSILON
        || mins[1] > point[1] + SURFACE_CLIP_EPSILON
        || mins[2] > point[2] + SURFACE_CLIP_EPSILON)
}

pub fn project_point_onto_vector(point: [f32; 3], v_start: [f32; 3], v_dir: [f32; 3]) -> [f32; 3] {
    let p = [
        point[0] - v_start[0],
        point[1] - v_start[1],
        point[2] - v_start[2],
    ];
    let dot = p[0] * v_dir[0] + p[1] * v_dir[1] + p[2] * v_dir[2];
    [
        v_start[0] + dot * v_dir[0],
        v_start[1] + dot * v_dir[1],
        v_start[2] + dot * v_dir[2],
    ]
}

pub fn distance_from_line_squared(p: [f32; 3], lp1: [f32; 3], lp2: [f32; 3], dir: [f32; 3]) -> f32 {
    let proj = project_point_onto_vector(p, lp1, dir);
    for j in 0..3 {
        if (proj[j] > lp1[j] && proj[j] > lp2[j]) || (proj[j] < lp1[j] && proj[j] < lp2[j]) {
            let nearest = if (proj[j] - lp1[j]).abs() < (proj[j] - lp2[j]).abs() {
                lp1
            } else {
                lp2
            };
            let d = [p[0] - nearest[0], p[1] - nearest[1], p[2] - nearest[2]];
            return d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        }
    }
    let d = [p[0] - proj[0], p[1] - proj[1], p[2] - proj[2]];
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

pub fn vector_distance_squared(p1: [f32; 3], p2: [f32; 3]) -> f32 {
    let d = [p2[0] - p1[0], p2[1] - p1[1], p2[2] - p1[2]];
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

/// Quake III `SquareRootFloat` fast inverse-sqrt square root bit trick.
pub fn square_root_float(number: f32) -> f32 {
    let bits = i32::try_from(number.to_bits()).unwrap_or(i32::MAX);
    let inv_bits = 0x5f37_59df_i32.wrapping_sub(bits >> 1);
    let mut y = f32::from_bits(u32::try_from(inv_bits).unwrap_or(0));
    let x = number * 0.5_f32;
    y = y * (1.5_f32 - (x * y * y));
    y = y * (1.5_f32 - (x * y * y));
    number * y
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "{a} != {b}");
    }

    #[test]
    fn bounds_checks_include_clip_epsilon() {
        assert!(bounds_intersect([0.0; 3], [1.0; 3], [1.0; 3], [2.0; 3]));
        assert!(!bounds_intersect([0.0; 3], [1.0; 3], [1.2; 3], [2.0; 3]));
        assert!(bounds_intersect_point([0.0; 3], [1.0; 3], [1.1, 0.5, 0.5]));
        assert!(!bounds_intersect_point([0.0; 3], [1.0; 3], [1.2, 0.5, 0.5]));
    }

    #[test]
    fn projection_and_distance_helpers() {
        let proj = project_point_onto_vector([2.0, 3.0, 0.0], [0.0; 3], [1.0, 0.0, 0.0]);
        assert_eq!(proj, [2.0, 0.0, 0.0]);
        approx(
            distance_from_line_squared([2.0, 3.0, 0.0], [0.0; 3], [4.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            9.0,
        );
        approx(
            distance_from_line_squared([5.0, 0.0, 0.0], [0.0; 3], [4.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            1.0,
        );
        approx(
            vector_distance_squared([1.0, 2.0, 3.0], [1.0, 2.0, 5.0]),
            4.0,
        );
    }

    #[test]
    fn fast_square_root_approximates_sqrt() {
        approx(square_root_float(4.0), 2.0);
        approx(square_root_float(9.0), 3.0);
        approx(square_root_float(16.0), 4.0);
    }
}
