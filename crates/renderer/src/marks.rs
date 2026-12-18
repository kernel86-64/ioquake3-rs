//! Decal polygon projection (`tr_marks.c`).

use ioq3_qcommon::q_math::{
    CPlane, add_point_to_bounds, box_on_plane_side, clear_bounds, cross_product, dot_product,
    set_plane_signbits, vector_add, vector_ma, vector_normalize, vector_normalize2,
    vector_subtract,
};

use crate::types::MarkFragment;

/// Maximum number of vertices on a clipped decal polygon (`MAX_VERTS_ON_POLY`).
pub const MAX_VERTS_ON_POLY: usize = 64;

/// Default clipping epsilon used by `R_AddMarkFragments`.
const MARK_CLIP_EPSILON: f32 = 0.5;

/// Vertex position and normal for decal projection surfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MarkVert {
    pub xyz: [f32; 3],
    pub normal: [f32; 3],
}

/// Surface geometry eligible to receive projected decal fragments (`R_MarkFragments`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MarkSurface<'a> {
    /// Planar BSP face (`SF_FACE`).
    Face {
        plane_normal: [f32; 3],
        plane_dist: f32,
        verts: &'a [[f32; 3]],
        indices: &'a [u32],
    },
    /// Bezier patch grid (`SF_GRID`).
    Grid {
        width: usize,
        height: usize,
        verts: &'a [MarkVert],
    },
    /// Arbitrary triangle soup (`SF_TRIANGLES`).
    Triangles {
        verts: &'a [MarkVert],
        indices: &'a [u32],
    },
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PlaneSide {
    Front,
    Back,
    On,
}

/// Clip a convex polygon against the front side of a plane (`R_ChopPolyBehindPlane`).
///
/// Points with signed distance `> epsilon` are on the front side, `< -epsilon`
/// are on the back side, and within `[-epsilon, epsilon]` are considered on the
/// plane. Returns an empty `Vec` if the polygon is completely behind/on the
/// plane or exceeds `MAX_VERTS_ON_POLY - 2` input vertices.
pub fn clip_poly_epsilon(
    in_points: &[[f32; 3]],
    normal: [f32; 3],
    dist: f32,
    epsilon: f32,
) -> Vec<[f32; 3]> {
    let num_in = in_points.len();
    if num_in == 0 || num_in >= MAX_VERTS_ON_POLY - 2 {
        return Vec::new();
    }

    let mut dists = [0.0_f32; MAX_VERTS_ON_POLY + 4];
    let mut sides = [PlaneSide::On; MAX_VERTS_ON_POLY + 4];
    let mut front_count = 0_usize;
    let mut back_count = 0_usize;

    for (i, point) in in_points.iter().enumerate() {
        let dot = dot_product(point, &normal) - dist;
        dists[i] = dot;
        if dot > epsilon {
            sides[i] = PlaneSide::Front;
            front_count += 1;
        } else if dot < -epsilon {
            sides[i] = PlaneSide::Back;
            back_count += 1;
        } else {
            sides[i] = PlaneSide::On;
        }
    }
    sides[num_in] = sides[0];
    dists[num_in] = dists[0];

    if front_count == 0 {
        return Vec::new();
    }
    if back_count == 0 {
        return in_points.to_vec();
    }

    let mut out_points = Vec::with_capacity(num_in + 2);
    for (i, &p1) in in_points.iter().enumerate() {
        match sides[i] {
            PlaneSide::On => {
                out_points.push(p1);
                continue;
            }
            PlaneSide::Front => {
                out_points.push(p1);
            }
            PlaneSide::Back => {}
        }

        if sides[i + 1] == PlaneSide::On || sides[i + 1] == sides[i] {
            continue;
        }

        let p2 = in_points[(i + 1) % num_in];
        let denom = dists[i] - dists[i + 1];
        let frac = if denom == 0.0 { 0.0 } else { dists[i] / denom };
        let split = [
            p1[0] + frac * (p2[0] - p1[0]),
            p1[1] + frac * (p2[1] - p1[1]),
            p1[2] + frac * (p2[2] - p1[2]),
        ];
        out_points.push(split);
    }

    out_points
}

/// Project a decal polygon along `projection` onto `surfaces` (`R_MarkFragments`).
///
/// Returns `(points_buffer, fragments)` bounded by `max_points` and `max_fragments`.
pub fn mark_fragments(
    points: &[[f32; 3]],
    projection: [f32; 3],
    surfaces: &[MarkSurface<'_>],
    max_points: usize,
    max_fragments: usize,
) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
    if points.is_empty() || max_points == 0 || max_fragments == 0 {
        return (Vec::new(), Vec::new());
    }

    let (_, projection_dir) = vector_normalize2(&projection);
    let (mins, maxs) = compute_projection_bounds(points, projection, projection_dir);
    let planes = build_mark_planes(points, projection, projection_dir);

    let mut point_buffer = Vec::new();
    let mut fragment_buffer = Vec::new();

    for surface in surfaces {
        match *surface {
            MarkSurface::Face {
                plane_normal,
                plane_dist,
                verts,
                indices,
            } => project_face(
                plane_normal,
                plane_dist,
                verts,
                indices,
                &mins,
                &maxs,
                projection_dir,
                &planes,
                max_points,
                max_fragments,
                &mut point_buffer,
                &mut fragment_buffer,
            ),
            MarkSurface::Grid {
                width,
                height,
                verts,
            } => project_grid(
                width,
                height,
                verts,
                projection_dir,
                &planes,
                max_points,
                max_fragments,
                &mut point_buffer,
                &mut fragment_buffer,
            ),
            MarkSurface::Triangles { verts, indices } => project_triangles(
                verts,
                indices,
                &planes,
                max_points,
                max_fragments,
                &mut point_buffer,
                &mut fragment_buffer,
            ),
        }
        if fragment_buffer.len() >= max_fragments {
            break;
        }
    }

    (point_buffer, fragment_buffer)
}

fn compute_projection_bounds(
    points: &[[f32; 3]],
    projection: [f32; 3],
    projection_dir: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    let (mut mins, mut maxs) = clear_bounds();
    for point in points {
        add_point_to_bounds(point, &mut mins, &mut maxs);
        let projected = vector_add(point, &projection);
        add_point_to_bounds(&projected, &mut mins, &mut maxs);
        let behind = vector_ma(point, -20.0, &projection_dir);
        add_point_to_bounds(&behind, &mut mins, &mut maxs);
    }
    (mins, maxs)
}

fn build_mark_planes(
    points: &[[f32; 3]],
    projection: [f32; 3],
    projection_dir: [f32; 3],
) -> Vec<([f32; 3], f32)> {
    let num_points = points.len().min(MAX_VERTS_ON_POLY);
    let mut planes = Vec::with_capacity(num_points + 2);

    for i in 0..num_points {
        let p0 = points[i];
        let p1 = points[(i + 1) % num_points];
        let v1 = vector_subtract(&p1, &p0);
        let p_proj = vector_add(&p0, &projection);
        let v2 = vector_subtract(&p0, &p_proj);
        let mut normal = cross_product(&v1, &v2);
        vector_normalize(&mut normal);
        let dist = dot_product(&normal, &p0);
        planes.push((normal, dist));
    }

    // Near and far clipping planes for projection.
    let near_dist = dot_product(&projection_dir, &points[0]) - 32.0;
    planes.push((projection_dir, near_dist));

    let inv_dir = [-projection_dir[0], -projection_dir[1], -projection_dir[2]];
    let far_dist = dot_product(&inv_dir, &points[0]) - 20.0;
    planes.push((inv_dir, far_dist));

    planes
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper threading projection state and output buffers"
)]
fn project_face(
    plane_normal: [f32; 3],
    plane_dist: f32,
    verts: &[[f32; 3]],
    indices: &[u32],
    mins: &[f32; 3],
    maxs: &[f32; 3],
    projection_dir: [f32; 3],
    planes: &[([f32; 3], f32)],
    max_points: usize,
    max_fragments: usize,
    point_buffer: &mut Vec<[f32; 3]>,
    fragment_buffer: &mut Vec<MarkFragment>,
) {
    let mut plane = CPlane {
        normal: plane_normal,
        dist: plane_dist,
        plane_type: 0,
        signbits: 0,
        pad: [0; 2],
    };
    set_plane_signbits(&mut plane);
    let side = box_on_plane_side(mins, maxs, &plane);
    if side == 1 || side == 2 {
        return;
    }
    if dot_product(&plane_normal, &projection_dir) > -0.5 {
        return;
    }
    for &tri_idx in indices.as_chunks::<3>().0 {
        let Some(tri) = gather_face_tri(verts, &tri_idx) else {
            continue;
        };
        add_mark_fragments(&tri, planes, max_points, point_buffer, fragment_buffer);
        if fragment_buffer.len() >= max_fragments {
            return;
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper threading projection state and output buffers"
)]
fn project_grid(
    width: usize,
    height: usize,
    verts: &[MarkVert],
    projection_dir: [f32; 3],
    planes: &[([f32; 3], f32)],
    max_points: usize,
    max_fragments: usize,
    point_buffer: &mut Vec<[f32; 3]>,
    fragment_buffer: &mut Vec<MarkFragment>,
) {
    for m in 0..height.saturating_sub(1) {
        for n in 0..width.saturating_sub(1) {
            let base = m * width + n;
            let (Some(v00), Some(v10), Some(v01), Some(v11)) = (
                verts.get(base),
                verts.get(base + width),
                verts.get(base + 1),
                verts.get(base + width + 1),
            ) else {
                continue;
            };

            let tri_a = [v00.xyz, v10.xyz, v01.xyz];
            if tri_normal_dot(&tri_a, &projection_dir) < -0.1 {
                add_mark_fragments(&tri_a, planes, max_points, point_buffer, fragment_buffer);
                if fragment_buffer.len() >= max_fragments {
                    return;
                }
            }

            let tri_b = [v01.xyz, v10.xyz, v11.xyz];
            if tri_normal_dot(&tri_b, &projection_dir) < -0.05 {
                add_mark_fragments(&tri_b, planes, max_points, point_buffer, fragment_buffer);
                if fragment_buffer.len() >= max_fragments {
                    return;
                }
            }
        }
    }
}

fn project_triangles(
    verts: &[MarkVert],
    indices: &[u32],
    planes: &[([f32; 3], f32)],
    max_points: usize,
    max_fragments: usize,
    point_buffer: &mut Vec<[f32; 3]>,
    fragment_buffer: &mut Vec<MarkFragment>,
) {
    for &tri_idx in indices.as_chunks::<3>().0 {
        let Some(tri) = gather_vert_tri(verts, &tri_idx) else {
            continue;
        };
        add_mark_fragments(&tri, planes, max_points, point_buffer, fragment_buffer);
        if fragment_buffer.len() >= max_fragments {
            return;
        }
    }
}

fn gather_face_tri(verts: &[[f32; 3]], tri_idx: &[u32]) -> Option<[[f32; 3]; 3]> {
    let i0 = usize::try_from(*tri_idx.first()?).ok()?;
    let i1 = usize::try_from(*tri_idx.get(1)?).ok()?;
    let i2 = usize::try_from(*tri_idx.get(2)?).ok()?;
    Some([*verts.get(i0)?, *verts.get(i1)?, *verts.get(i2)?])
}

fn gather_vert_tri(verts: &[MarkVert], tri_idx: &[u32]) -> Option<[[f32; 3]; 3]> {
    let i0 = usize::try_from(*tri_idx.first()?).ok()?;
    let i1 = usize::try_from(*tri_idx.get(1)?).ok()?;
    let i2 = usize::try_from(*tri_idx.get(2)?).ok()?;
    Some([verts.get(i0)?.xyz, verts.get(i1)?.xyz, verts.get(i2)?.xyz])
}

fn tri_normal_dot(tri: &[[f32; 3]; 3], projection_dir: &[f32; 3]) -> f32 {
    let v1 = vector_subtract(&tri[0], &tri[1]);
    let v2 = vector_subtract(&tri[2], &tri[1]);
    let mut normal = cross_product(&v1, &v2);
    vector_normalize(&mut normal);
    dot_product(&normal, projection_dir)
}

fn add_mark_fragments(
    tri: &[[f32; 3]; 3],
    planes: &[([f32; 3], f32)],
    max_points: usize,
    point_buffer: &mut Vec<[f32; 3]>,
    fragment_buffer: &mut Vec<MarkFragment>,
) {
    let mut poly = tri.to_vec();
    for &(normal, dist) in planes {
        poly = clip_poly_epsilon(&poly, normal, dist, MARK_CLIP_EPSILON);
        if poly.is_empty() {
            return;
        }
    }

    if point_buffer.len() + poly.len() > max_points {
        return;
    }

    fragment_buffer.push(MarkFragment {
        first_point: point_buffer.len(),
        num_points: poly.len(),
    });
    point_buffer.extend(poly);
}
