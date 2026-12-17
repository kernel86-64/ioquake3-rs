//! Port of the `code/qcommon/cm_polylib.c` winding helpers used by collision.

use crate::q_math::{
    Vec3, cross_product, dot_product, macro_vector_add, macro_vector_subtract, vector_normalize2,
    vector_scale,
};

/// `MAX_MAP_BOUNDS` from `cm_polylib.h`.
pub const MAX_MAP_BOUNDS: f32 = 65535.0;
/// `MAX_POINTS_ON_WINDING`.
pub const MAX_POINTS_ON_WINDING: usize = 64;

const SIDE_FRONT: u8 = 0;
const SIDE_BACK: u8 = 1;
const SIDE_ON: u8 = 2;

/// Variable-size convex polygon (`winding_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct Winding {
    pub points: Vec<Vec3>,
}

impl Winding {
    #[must_use]
    pub fn new(points: Vec<Vec3>) -> Self {
        Self { points }
    }
    #[must_use]
    pub fn num_points(&self) -> usize {
        self.points.len()
    }
}

/// `BaseWindingForPlane`: large axis-aligned square projected onto a plane.
#[must_use]
pub fn base_winding_for_plane(normal: &Vec3, dist: f32) -> Winding {
    let mut max = -MAX_MAP_BOUNDS;
    let mut x: i32 = -1;
    for (i, &component) in normal.iter().enumerate() {
        let v = component.abs();
        if v > max {
            x = match i {
                0 => 0,
                1 => 1,
                2 => 2,
                _ => x,
            };
            max = v;
        }
    }
    let mut vup = Vec3::default();
    match x {
        0 | 1 => vup[2] = 1.0,
        2 => vup[0] = 1.0,
        _ => {}
    }
    let v = dot_product(&vup, normal);
    let mut vup = macro_vector_add(&vup, &vector_scale(normal, -v));
    // VectorNormalize2(vup, vup)
    let (_, normalized) = vector_normalize2(&vup);
    vup = normalized;
    let org = vector_scale(normal, dist);
    let mut vright = cross_product(&vup, normal);
    let vup = vector_scale(&vup, MAX_MAP_BOUNDS);
    vright = vector_scale(&vright, MAX_MAP_BOUNDS);

    let p0 = macro_vector_add(&macro_vector_subtract(&org, &vright), &vup);
    let p1 = macro_vector_add(&macro_vector_add(&org, &vright), &vup);
    let p2 = macro_vector_subtract(&macro_vector_add(&org, &vright), &vup);
    let p3 = macro_vector_subtract(&macro_vector_subtract(&org, &vright), &vup);
    Winding::new(vec![p0, p1, p2, p3])
}

/// `ClipWindingEpsilon`: split a winding by a plane into optional front/back halves.
#[must_use]
#[expect(
    clippy::float_cmp,
    reason = "C ClipWindingEpsilon compares normal components exactly to +/-1"
)]
pub fn clip_winding_epsilon(
    input: &Winding,
    normal: &Vec3,
    dist: f32,
    epsilon: f32,
) -> (Option<Winding>, Option<Winding>) {
    let n = input.points.len();
    let mut dists = [0.0_f32; MAX_POINTS_ON_WINDING + 4];
    let mut sides = [0_u8; MAX_POINTS_ON_WINDING + 4];
    let mut counts = [0_i32; 3];
    for i in 0..n {
        let mut dot = dot_product(&input.points[i], normal);
        dot -= dist;
        dists[i] = dot;
        sides[i] = if dot > epsilon {
            SIDE_FRONT
        } else if dot < -epsilon {
            SIDE_BACK
        } else {
            SIDE_ON
        };
        counts[usize::from(sides[i])] += 1;
    }
    if n > 0 {
        sides[n] = sides[0];
        dists[n] = dists[0];
    }
    if counts[usize::from(SIDE_FRONT)] == 0 {
        return (None, Some(input.clone()));
    }
    if counts[usize::from(SIDE_BACK)] == 0 {
        return (Some(input.clone()), None);
    }
    let mut front = Vec::new();
    let mut back = Vec::new();
    for i in 0..n {
        let p1 = input.points[i];
        if sides[i] == SIDE_ON {
            front.push(p1);
            back.push(p1);
            continue;
        }
        if sides[i] == SIDE_FRONT {
            front.push(p1);
        }
        if sides[i] == SIDE_BACK {
            back.push(p1);
        }
        if sides[i + 1] == SIDE_ON || sides[i + 1] == sides[i] {
            continue;
        }
        let p2 = input.points[(i + 1) % n];
        let dot = dists[i] / (dists[i] - dists[i + 1]);
        let mut mid = Vec3::default();
        for j in 0..3 {
            if normal[j] == 1.0 {
                mid[j] = dist;
            } else if normal[j] == -1.0 {
                mid[j] = -dist;
            } else {
                mid[j] = p1[j] + dot * (p2[j] - p1[j]);
            }
        }
        front.push(mid);
        back.push(mid);
    }
    (Some(Winding::new(front)), Some(Winding::new(back)))
}

/// `ChopWindingInPlace`: keep only the front fragment (returns `None` if the
/// whole winding is behind the plane, `Some(input.clone())` if untouched).
#[must_use]
#[expect(
    clippy::float_cmp,
    reason = "C ChopWindingInPlace compares normal components exactly to +/-1"
)]
pub fn chop_winding_in_place(
    input: &Winding,
    normal: &Vec3,
    dist: f32,
    epsilon: f32,
) -> Option<Winding> {
    let n = input.points.len();
    let mut dists = [0.0_f32; MAX_POINTS_ON_WINDING + 4];
    let mut sides = [0_u8; MAX_POINTS_ON_WINDING + 4];
    let mut counts = [0_i32; 3];
    for i in 0..n {
        let mut dot = dot_product(&input.points[i], normal);
        dot -= dist;
        dists[i] = dot;
        sides[i] = if dot > epsilon {
            SIDE_FRONT
        } else if dot < -epsilon {
            SIDE_BACK
        } else {
            SIDE_ON
        };
        counts[usize::from(sides[i])] += 1;
    }
    if n > 0 {
        sides[n] = sides[0];
        dists[n] = dists[0];
    }
    if counts[usize::from(SIDE_FRONT)] == 0 {
        return None;
    }
    if counts[usize::from(SIDE_BACK)] == 0 {
        return Some(input.clone());
    }
    let mut front = Vec::new();
    for i in 0..n {
        let p1 = input.points[i];
        if sides[i] == SIDE_ON {
            front.push(p1);
            continue;
        }
        if sides[i] == SIDE_FRONT {
            front.push(p1);
        }
        if sides[i + 1] == SIDE_ON || sides[i + 1] == sides[i] {
            continue;
        }
        let p2 = input.points[(i + 1) % n];
        let dot = dists[i] / (dists[i] - dists[i + 1]);
        let mut mid = Vec3::default();
        for j in 0..3 {
            if normal[j] == 1.0 {
                mid[j] = dist;
            } else if normal[j] == -1.0 {
                mid[j] = -dist;
            } else {
                mid[j] = p1[j] + dot * (p2[j] - p1[j]);
            }
        }
        front.push(mid);
    }
    Some(Winding::new(front))
}

/// `ChopWinding`: front fragment with `ON_EPSILON` (0.1).
#[must_use]
pub fn chop_winding(input: &Winding, normal: &Vec3, dist: f32) -> Option<Winding> {
    chop_winding_in_place(input, normal, dist, 0.1)
}

/// `WindingPlane`: plane normal (normalized) and distance of the winding.
#[must_use]
pub fn winding_plane(w: &Winding) -> Option<(Vec3, f32)> {
    if w.points.len() < 3 {
        return None;
    }
    let v1 = macro_vector_subtract(&w.points[1], &w.points[0]);
    let v2 = macro_vector_subtract(&w.points[2], &w.points[0]);
    let normal_cross = cross_product(&v2, &v1);
    let (_, normal) = vector_normalize2(&normal_cross);
    let dist = dot_product(&w.points[0], &normal);
    Some((normal, dist))
}

/// `WindingArea`: triangulated area around point 0.
#[must_use]
pub fn winding_area(w: &Winding) -> f32 {
    let mut total = 0.0_f32;
    for i in 2..w.points.len() {
        let d1 = macro_vector_subtract(&w.points[i - 1], &w.points[0]);
        let d2 = macro_vector_subtract(&w.points[i], &w.points[0]);
        let cross = cross_product(&d1, &d2);
        total += 0.5 * (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
    }
    total
}

/// `WindingBounds`.
#[must_use]
pub fn winding_bounds(w: &Winding) -> (Vec3, Vec3) {
    let mut mins = [MAX_MAP_BOUNDS; 3];
    let mut maxs = [-MAX_MAP_BOUNDS; 3];
    for p in &w.points {
        for j in 0..3 {
            if p[j] < mins[j] {
                mins[j] = p[j];
            }
            if p[j] > maxs[j] {
                maxs[j] = p[j];
            }
        }
    }
    (mins, maxs)
}

/// `WindingCenter`; returns `None` for an empty winding (C divides by zero).
#[must_use]
pub fn winding_center(w: &Winding) -> Option<Vec3> {
    if w.points.is_empty() {
        return None;
    }
    let mut center = Vec3::default();
    for p in &w.points {
        for j in 0..3 {
            center[j] += p[j];
        }
    }
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "point count fits exactly in f32 for <=64 winding points"
    )]
    let scale = 1.0_f32 / w.points.len() as f32;
    Some(vector_scale(&center, scale))
}

/// `ReverseWinding`.
#[must_use]
pub fn reverse_winding(w: &Winding) -> Winding {
    Winding::new(w.points.iter().rev().copied().collect())
}

/// `WindingOnPlaneSide`: returns 0 front, 1 back, 2 on, 3 cross.
#[must_use]
pub fn winding_on_plane_side(w: &Winding, normal: &Vec3, dist: f32) -> i32 {
    let mut front = false;
    let mut back = false;
    for p in &w.points {
        let d = dot_product(p, normal) - dist;
        if d < -0.1_f32 {
            if front {
                return 3;
            }
            back = true;
            continue;
        }
        if d > 0.1_f32 {
            if back {
                return 3;
            }
            front = true;
        }
    }
    if back {
        1
    } else if front {
        0
    } else {
        2
    }
}

/// `AddWindingToConvexHull`: both windings lie on the same plane; appends
/// `w`'s outside points to the optional hull winding.
pub fn add_winding_to_convex_hull(hull: &mut Option<Winding>, w: &Winding, normal: &Vec3) {
    let Some(existing) = hull.as_ref() else {
        *hull = Some(w.clone());
        return;
    };
    let mut hull_points = existing.points.clone();
    let mut new_hull_points: Vec<Vec3> = Vec::with_capacity(128);
    let mut hull_dirs = [Vec3::default(); 128];
    let mut hull_side = [false; 128];
    let mut num_hull_points = hull_points.len();
    for p in &w.points {
        for j in 0..num_hull_points {
            let k = (j + 1) % num_hull_points;
            let dir = macro_vector_subtract(&hull_points[k], &hull_points[j]);
            let (_, dir) = vector_normalize2(&dir);
            hull_dirs[j] = cross_product(normal, &dir);
        }
        let mut outside = false;
        for j in 0..num_hull_points {
            let dir = macro_vector_subtract(p, &hull_points[j]);
            let d = dot_product(&dir, &hull_dirs[j]);
            if d >= 0.1_f32 {
                outside = true;
            }
            hull_side[j] = d >= -0.1_f32;
        }
        if !outside {
            continue;
        }
        let mut j = 0;
        while j < num_hull_points {
            if !hull_side[j % num_hull_points] && hull_side[(j + 1) % num_hull_points] {
                break;
            }
            j += 1;
        }
        if j == num_hull_points {
            continue;
        }
        new_hull_points.clear();
        new_hull_points.push(*p);
        let start = (j + 1) % num_hull_points;
        for k in 0..num_hull_points {
            if hull_side[(start + k) % num_hull_points]
                && hull_side[(start + k + 1) % num_hull_points]
            {
                continue;
            }
            new_hull_points.push(hull_points[(start + k + 1) % num_hull_points]);
        }
        num_hull_points = new_hull_points.len();
        hull_points = new_hull_points[..num_hull_points].to_vec();
    }
    *hull = Some(Winding::new(hull_points));
}

/// `RemoveColinearPoints`: drop vertices whose normalized edge directions
/// agree (dot >= 0.999) with the previous edge.
pub fn remove_colinear_points(w: &mut Winding) {
    let n = w.points.len();
    if n == 0 {
        return;
    }
    let mut kept = Vec::new();
    for i in 0..n {
        let j = (i + 1) % n;
        let k = (i + n - 1) % n;
        let v1 = macro_vector_subtract(&w.points[j], &w.points[i]);
        let v2 = macro_vector_subtract(&w.points[i], &w.points[k]);
        let (_, v1) = vector_normalize2(&v1);
        let (_, v2) = vector_normalize2(&v2);
        if dot_product(&v1, &v2) < 0.999 {
            kept.push(w.points[i]);
        }
    }
    if kept.len() != n {
        w.points = kept;
    }
}
