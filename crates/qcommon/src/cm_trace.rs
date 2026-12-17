//! Brush/leaf/BSP box and capsule trace port of `code/qcommon/cm_trace.c`.
//!
//! This slice covers collision tracing against BSP brush collision data:
//! box/point sweeps, capsule/sphere brush sweeps, position tests, and
//! transformed (offset/rotated) sweeps. `ClipMap` is treated as immutable;
//! duplicate-brush avoidance uses a per-trace visited table instead of the C
//! global `checkcount`.
//!
//! Patch collision (`CM_TraceThroughPatch`/`CM_PositionTestInPatchCollide`)
//! uses the facet collision generated from BSP patch surfaces in
//! [`ClipMap::patches`]. Special capsule/box model handles
//! (`CAPSULE_MODEL_HANDLE`/`BOX_MODEL_HANDLE` sphere/cylinder primitives) are
//! still out of scope; only world and inline submodel leaf traces are handled.

use crate::cm_bounds::{SURFACE_CLIP_EPSILON, bounds_intersect};
use crate::cm_load::{CBrush, CLeaf, CPlane, ClipMap};
use crate::cm_patch::{PatchTraceContext, position_test_patch_collide, trace_patch_collide};
use crate::q_math::angle_vectors;

/// Sphere/capsule parameters (`sphere_t` in `cm_local.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sphere {
    /// Whether the shape is treated as a capsule/sphere path.
    pub use_capsule: bool,
    /// Offset from the trace start/end to the sphere/capsule axis endpoint.
    pub offset: [f32; 3],
    /// Sphere/capsule radius.
    pub radius: f32,
    /// Capsule half-height.
    pub halfheight: f32,
}

/// Collision trace result (`trace_t` fields used by the collision code).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TraceResult {
    /// True when the entire sweep is inside solid.
    pub allsolid: bool,
    /// True when the initial point is inside solid.
    pub startsolid: bool,
    /// Fraction of the sweep completed before impact (`1.0` = no hit).
    pub fraction: f32,
    /// Final position in the caller's original coordinate space.
    pub endpos: [f32; 3],
    /// Surface plane at impact.
    pub plane: CPlane,
    /// Surface flags of the hit brush side.
    pub surface_flags: i32,
    /// Contents of the hit brush.
    pub contents: i32,
}

impl Default for TraceResult {
    fn default() -> Self {
        Self {
            allsolid: false,
            startsolid: false,
            fraction: 1.0,
            endpos: [0.0; 3],
            plane: CPlane::default(),
            surface_flags: 0,
            contents: 0,
        }
    }
}

const MAX_POSITION_LEAFS: usize = 1024;
const BOX_MODEL_HANDLE: usize = 255;

#[derive(Clone, Copy, Debug)]
enum TraceShape {
    Box,
    Capsule,
    Explicit(Sphere),
}

struct TraceWork {
    trace: TraceResult,
    start: [f32; 3],
    end: [f32; 3],
    size: [[f32; 3]; 2],
    offsets: [[f32; 3]; 8],
    extents: [f32; 3],
    bounds: [[f32; 3]; 2],
    contents: i32,
    is_point: bool,
    sphere: Sphere,
}

fn vec_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn vec_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn rotate_point(point: &mut [f32; 3], matrix: &[[f32; 3]; 3]) {
    let tvec = *point;
    point[0] = dot(matrix[0], tvec);
    point[1] = dot(matrix[1], tvec);
    point[2] = dot(matrix[2], tvec);
}

fn transpose_matrix(matrix: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut transpose = [[0.0_f32; 3]; 3];
    for (i, row) in transpose.iter_mut().enumerate() {
        for (j, value) in row.iter_mut().enumerate() {
            *value = matrix[j][i];
        }
    }
    transpose
}

fn create_rotation_matrix(angles: [f32; 3]) -> [[f32; 3]; 3] {
    let (forward, right, up) = angle_vectors(&angles);
    let inverse_right = [-right[0], -right[1], -right[2]];
    [forward, inverse_right, up]
}

#[expect(
    clippy::float_cmp,
    reason = "C PlaneTypeForNormal compares normal components exactly to 1.0"
)]
fn plane_type(plane: &CPlane) -> u8 {
    if plane.normal[0] == 1.0 {
        0
    } else if plane.normal[1] == 1.0 {
        1
    } else if plane.normal[2] == 1.0 {
        2
    } else {
        3
    }
}

fn box_on_plane_side(mins: [f32; 3], maxs: [f32; 3], plane: &CPlane) -> i32 {
    let plane_kind = plane_type(plane);
    if plane_kind < 3 {
        let axis = usize::from(plane_kind);
        if plane.dist <= mins[axis] {
            return 1;
        }
        if plane.dist >= maxs[axis] {
            return 2;
        }
        return 3;
    }

    let mut dist = [0.0_f32; 2];
    if plane.signbits < 8 {
        for i in 0..3 {
            let bit = usize::from((plane.signbits >> i) & 1);
            dist[bit] += plane.normal[i] * maxs[i];
            dist[1 - bit] += plane.normal[i] * mins[i];
        }
    }
    let mut sides = 0;
    if dist[0] >= plane.dist {
        sides = 1;
    }
    if dist[1] < plane.dist {
        sides |= 2;
    }
    sides
}

fn compute_offsets(size: [[f32; 3]; 2]) -> [[f32; 3]; 8] {
    let mut offsets = [[0.0_f32; 3]; 8];
    for (signbits, offset) in offsets.iter_mut().enumerate() {
        for axis in 0..3 {
            let bit = 1_usize << axis;
            offset[axis] = if signbits & bit == 0 {
                size[0][axis]
            } else {
                size[1][axis]
            };
        }
    }
    offsets
}

fn compute_bounds(
    start: [f32; 3],
    end: [f32; 3],
    size: [[f32; 3]; 2],
    sphere: Sphere,
) -> [[f32; 3]; 2] {
    let mut bounds = [[0.0_f32; 3]; 2];
    for axis in 0..3 {
        if sphere.use_capsule {
            if start[axis] < end[axis] {
                bounds[0][axis] = start[axis] - sphere.offset[axis].abs() - sphere.radius;
                bounds[1][axis] = end[axis] + sphere.offset[axis].abs() + sphere.radius;
            } else {
                bounds[0][axis] = end[axis] - sphere.offset[axis].abs() - sphere.radius;
                bounds[1][axis] = start[axis] + sphere.offset[axis].abs() + sphere.radius;
            }
        } else if start[axis] < end[axis] {
            bounds[0][axis] = start[axis] + size[0][axis];
            bounds[1][axis] = end[axis] + size[1][axis];
        } else {
            bounds[0][axis] = end[axis] + size[0][axis];
            bounds[1][axis] = start[axis] + size[1][axis];
        }
    }
    bounds
}

#[expect(
    clippy::manual_midpoint,
    reason = "C computes (mins + maxs) * 0.5 preserving float rounding"
)]
fn make_trace_work(
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
    brushmask: i32,
    shape: TraceShape,
) -> TraceWork {
    let mut offset = [0.0_f32; 3];
    let mut size = [[0.0_f32; 3]; 2];
    let mut work_start = [0.0_f32; 3];
    let mut work_end = [0.0_f32; 3];
    for axis in 0..3 {
        offset[axis] = (mins[axis] + maxs[axis]) * 0.5;
        size[0][axis] = mins[axis] - offset[axis];
        size[1][axis] = maxs[axis] - offset[axis];
        work_start[axis] = start[axis] + offset[axis];
        work_end[axis] = end[axis] + offset[axis];
    }

    let sphere = match shape {
        TraceShape::Explicit(sphere) => sphere,
        TraceShape::Box | TraceShape::Capsule => {
            let use_capsule = matches!(shape, TraceShape::Capsule);
            let radius = if size[1][0] > size[1][2] {
                size[1][2]
            } else {
                size[1][0]
            };
            let halfheight = size[1][2];
            Sphere {
                use_capsule,
                offset: [0.0, 0.0, size[1][2] - radius],
                radius,
                halfheight,
            }
        }
    };

    let offsets = compute_offsets(size);
    let bounds = compute_bounds(work_start, work_end, size, sphere);
    TraceWork {
        trace: TraceResult::default(),
        start: work_start,
        end: work_end,
        size,
        offsets,
        extents: [0.0; 3],
        bounds,
        contents: brushmask,
        is_point: false,
        sphere,
    }
}

fn test_box_in_brush(work: &mut TraceWork, brush: &CBrush, map: &ClipMap) {
    if brush.sides.is_empty() {
        return;
    }

    if work.bounds[0][0] > brush.bounds_max[0]
        || work.bounds[0][1] > brush.bounds_max[1]
        || work.bounds[0][2] > brush.bounds_max[2]
        || work.bounds[1][0] < brush.bounds_min[0]
        || work.bounds[1][1] < brush.bounds_min[1]
        || work.bounds[1][2] < brush.bounds_min[2]
    {
        return;
    }

    if work.sphere.use_capsule {
        for side in brush.sides.iter().skip(6) {
            let Some(plane) = map.planes.get(side.plane_index) else {
                return;
            };
            let dist = plane.dist + work.sphere.radius;
            let t = dot(plane.normal, work.sphere.offset);
            let startp = if t > 0.0 {
                vec_sub(work.start, work.sphere.offset)
            } else {
                vec_add(work.start, work.sphere.offset)
            };
            let d1 = dot(startp, plane.normal) - dist;
            if d1 > 0.0 {
                return;
            }
        }
    } else {
        for side in brush.sides.iter().skip(6) {
            let Some(plane) = map.planes.get(side.plane_index) else {
                return;
            };
            let corner = work
                .offsets
                .get(usize::from(plane.signbits))
                .copied()
                .unwrap_or_default();
            let dist = plane.dist - dot(corner, plane.normal);
            let d1 = dot(work.start, plane.normal) - dist;
            if d1 > 0.0 {
                return;
            }
        }
    }

    work.trace.startsolid = true;
    work.trace.allsolid = true;
    work.trace.fraction = 0.0;
    work.trace.contents = brush.contents;
}

fn trace_through_brush(work: &mut TraceWork, brush: &CBrush, map: &ClipMap) {
    if brush.sides.is_empty() {
        return;
    }

    let mut enter_frac = -1.0_f32;
    let mut leave_frac = 1.0_f32;
    let mut clip_plane: Option<CPlane> = None;
    let mut lead_flags: Option<i32> = None;
    let mut getout = false;
    let mut startout = false;

    for side in &brush.sides {
        let Some(plane) = map.planes.get(side.plane_index) else {
            continue;
        };

        let (d1, d2) = if work.sphere.use_capsule {
            let dist = plane.dist + work.sphere.radius;
            let t = dot(plane.normal, work.sphere.offset);
            let (startp, endp) = if t > 0.0 {
                (
                    vec_sub(work.start, work.sphere.offset),
                    vec_sub(work.end, work.sphere.offset),
                )
            } else {
                (
                    vec_add(work.start, work.sphere.offset),
                    vec_add(work.end, work.sphere.offset),
                )
            };
            (
                dot(startp, plane.normal) - dist,
                dot(endp, plane.normal) - dist,
            )
        } else {
            let corner = work
                .offsets
                .get(usize::from(plane.signbits))
                .copied()
                .unwrap_or_default();
            let dist = plane.dist - dot(corner, plane.normal);
            (
                dot(work.start, plane.normal) - dist,
                dot(work.end, plane.normal) - dist,
            )
        };

        if d2 > 0.0 {
            getout = true;
        }
        if d1 > 0.0 {
            startout = true;
        }

        if d1 > 0.0 && (d2 >= SURFACE_CLIP_EPSILON || d2 >= d1) {
            return;
        }
        if d1 <= 0.0 && d2 <= 0.0 {
            continue;
        }

        if d1 > d2 {
            let mut f = (d1 - SURFACE_CLIP_EPSILON) / (d1 - d2);
            if f < 0.0 {
                f = 0.0;
            }
            if f > enter_frac {
                enter_frac = f;
                clip_plane = Some(*plane);
                lead_flags = Some(side.surface_flags);
            }
        } else {
            let mut f = (d1 + SURFACE_CLIP_EPSILON) / (d1 - d2);
            if f > 1.0 {
                f = 1.0;
            }
            if f < leave_frac {
                leave_frac = f;
            }
        }
    }

    if !startout {
        work.trace.startsolid = true;
        if !getout {
            work.trace.allsolid = true;
            work.trace.fraction = 0.0;
            work.trace.contents = brush.contents;
        }
        return;
    }

    if enter_frac < leave_frac && enter_frac > -1.0 && enter_frac < work.trace.fraction {
        let enter = if enter_frac < 0.0 { 0.0 } else { enter_frac };
        work.trace.fraction = enter;
        if let Some(plane) = clip_plane {
            work.trace.plane = plane;
        }
        if let Some(flags) = lead_flags {
            work.trace.surface_flags = flags;
        }
        work.trace.contents = brush.contents;
    }
}

fn patch_context(work: &TraceWork, contents: i32, surface_flags: i32) -> PatchTraceContext {
    PatchTraceContext {
        start: work.start,
        end: work.end,
        size: work.size,
        offsets: work.offsets,
        extents: work.extents,
        sphere: work.sphere,
        is_point: work.is_point,
        contents,
        surface_flags,
    }
}

struct Tracer<'a> {
    map: &'a ClipMap,
    visited: Vec<bool>,
    visited_patches: Vec<bool>,
}

impl<'a> Tracer<'a> {
    fn new(map: &'a ClipMap) -> Self {
        Self {
            map,
            visited: vec![false; map.brushes.len()],
            visited_patches: vec![false; map.patches.len()],
        }
    }

    fn test_in_leaf(&mut self, work: &mut TraceWork, leaf: &CLeaf) {
        let map = self.map;
        let Some(end) = leaf.first_leaf_brush.checked_add(leaf.num_leaf_brushes) else {
            return;
        };
        let Some(brush_indices) = map.leaf_brushes.get(leaf.first_leaf_brush..end) else {
            return;
        };
        for &brush_index in brush_indices {
            {
                let Some(seen) = self.visited.get_mut(brush_index) else {
                    continue;
                };
                if *seen {
                    continue;
                }
                *seen = true;
            }
            let Some(brush) = map.brushes.get(brush_index) else {
                continue;
            };
            if brush.contents & work.contents == 0 {
                continue;
            }
            test_box_in_brush(work, brush, map);
            if work.trace.allsolid {
                return;
            }
        }
        let Some(surface_end) = leaf.first_leaf_surface.checked_add(leaf.num_leaf_surfaces) else {
            return;
        };
        let Some(surface_indices) = map.leaf_surfaces.get(leaf.first_leaf_surface..surface_end)
        else {
            return;
        };
        for &raw_surface in surface_indices {
            let Some(patch) = map.patches.get(raw_surface).and_then(Option::as_ref) else {
                continue;
            };
            let Some(seen) = self.visited_patches.get_mut(raw_surface) else {
                continue;
            };
            if *seen {
                continue;
            }
            *seen = true;
            if patch.contents & work.contents == 0 {
                continue;
            }
            let Some(pc) = patch.collision.as_ref() else {
                continue;
            };
            let ctx = patch_context(work, patch.contents, patch.surface_flags);
            if position_test_patch_collide(&ctx, pc) {
                work.trace.startsolid = true;
                work.trace.allsolid = true;
                work.trace.fraction = 0.0;
                work.trace.contents = patch.contents;
                return;
            }
        }
    }

    fn collect_leafs_r(
        &self,
        bounds_min: [f32; 3],
        bounds_max: [f32; 3],
        leafs: &mut Vec<usize>,
        nodenum: i32,
    ) {
        let map = self.map;
        let mut num = nodenum;
        loop {
            if num < 0 {
                let leaf_number = -1_i64 - i64::from(num);
                if let Ok(leaf_index) = usize::try_from(leaf_number)
                    && leaf_index < map.leafs.len()
                    && leafs.len() < MAX_POSITION_LEAFS
                {
                    leafs.push(leaf_index);
                }
                return;
            }
            let Ok(node_index) = usize::try_from(num) else {
                return;
            };
            let Some(node) = map.nodes.get(node_index) else {
                return;
            };
            let Some(plane) = map.planes.get(node.plane_index) else {
                return;
            };
            let side = box_on_plane_side(bounds_min, bounds_max, plane);
            if side == 1 {
                num = node.children[0];
            } else if side == 2 {
                num = node.children[1];
            } else {
                self.collect_leafs_r(bounds_min, bounds_max, leafs, node.children[0]);
                num = node.children[1];
            }
        }
    }

    fn position_test(&mut self, work: &mut TraceWork) {
        let map = self.map;
        let mut bounds_min = vec_add(work.start, work.size[0]);
        let mut bounds_max = vec_add(work.start, work.size[1]);
        for axis in 0..3 {
            bounds_min[axis] -= 1.0;
            bounds_max[axis] += 1.0;
        }
        let mut leafs = Vec::new();
        self.collect_leafs_r(bounds_min, bounds_max, &mut leafs, 0);
        for leaf_index in leafs {
            let Some(leaf) = map.leafs.get(leaf_index) else {
                continue;
            };
            self.test_in_leaf(work, leaf);
            if work.trace.allsolid {
                break;
            }
        }
    }

    fn trace_through_leaf(&mut self, work: &mut TraceWork, leaf: &CLeaf) {
        let map = self.map;
        let Some(end) = leaf.first_leaf_brush.checked_add(leaf.num_leaf_brushes) else {
            return;
        };
        let Some(brush_indices) = map.leaf_brushes.get(leaf.first_leaf_brush..end) else {
            return;
        };
        for &brush_index in brush_indices {
            {
                let Some(seen) = self.visited.get_mut(brush_index) else {
                    continue;
                };
                if *seen {
                    continue;
                }
                *seen = true;
            }
            let Some(brush) = map.brushes.get(brush_index) else {
                continue;
            };
            if brush.contents & work.contents == 0 {
                continue;
            }
            if !bounds_intersect(
                work.bounds[0],
                work.bounds[1],
                brush.bounds_min,
                brush.bounds_max,
            ) {
                continue;
            }
            trace_through_brush(work, brush, map);
            if work.trace.fraction <= 0.0 {
                return;
            }
        }
        let Some(surface_end) = leaf.first_leaf_surface.checked_add(leaf.num_leaf_surfaces) else {
            return;
        };
        let Some(surface_indices) = map.leaf_surfaces.get(leaf.first_leaf_surface..surface_end)
        else {
            return;
        };
        for &raw_surface in surface_indices {
            let Some(patch) = map.patches.get(raw_surface).and_then(Option::as_ref) else {
                continue;
            };
            let Some(seen) = self.visited_patches.get_mut(raw_surface) else {
                continue;
            };
            if *seen {
                continue;
            }
            *seen = true;
            if patch.contents & work.contents == 0 {
                continue;
            }
            let Some(pc) = patch.collision.as_ref() else {
                continue;
            };
            let ctx = patch_context(work, patch.contents, patch.surface_flags);
            trace_patch_collide(&mut work.trace, &ctx, pc);
            if work.trace.fraction <= 0.0 {
                return;
            }
        }
    }

    fn trace_through_tree(
        &mut self,
        work: &mut TraceWork,
        num: i32,
        p1f: f32,
        p2f: f32,
        p1: [f32; 3],
        p2: [f32; 3],
    ) {
        if work.trace.fraction <= p1f {
            return;
        }
        if num < 0 {
            let leaf_number = -1_i64 - i64::from(num);
            if let Ok(leaf_index) = usize::try_from(leaf_number)
                && let Some(leaf) = self.map.leafs.get(leaf_index)
            {
                self.trace_through_leaf(work, leaf);
            }
            return;
        }

        let map = self.map;
        let Ok(node_index) = usize::try_from(num) else {
            return;
        };
        let Some(node) = map.nodes.get(node_index) else {
            return;
        };
        let Some(plane) = map.planes.get(node.plane_index) else {
            return;
        };

        let plane_kind = plane_type(plane);
        let (t1, t2, offset) = if plane_kind < 3 {
            let axis = usize::from(plane_kind);
            (
                p1[axis] - plane.dist,
                p2[axis] - plane.dist,
                work.extents[axis],
            )
        } else {
            let t1 = dot(plane.normal, p1) - plane.dist;
            let t2 = dot(plane.normal, p2) - plane.dist;
            let offset = if work.is_point { 0.0 } else { 2048.0 };
            (t1, t2, offset)
        };

        if t1 >= offset + 1.0 && t2 >= offset + 1.0 {
            self.trace_through_tree(work, node.children[0], p1f, p2f, p1, p2);
            return;
        }
        if t1 < -offset - 1.0 && t2 < -offset - 1.0 {
            self.trace_through_tree(work, node.children[1], p1f, p2f, p1, p2);
            return;
        }

        let (side, frac, frac2) = if t1 < t2 {
            let idist = 1.0 / (t1 - t2);
            (
                1_usize,
                (t1 - offset + SURFACE_CLIP_EPSILON) * idist,
                (t1 + offset + SURFACE_CLIP_EPSILON) * idist,
            )
        } else if t1 > t2 {
            let idist = 1.0 / (t1 - t2);
            (
                0_usize,
                (t1 + offset + SURFACE_CLIP_EPSILON) * idist,
                (t1 - offset - SURFACE_CLIP_EPSILON) * idist,
            )
        } else {
            (0_usize, 1.0, 0.0)
        };

        let frac = frac.clamp(0.0, 1.0);
        let midf = p1f + (p2f - p1f) * frac;
        let mid = [
            p1[0] + frac * (p2[0] - p1[0]),
            p1[1] + frac * (p2[1] - p1[1]),
            p1[2] + frac * (p2[2] - p1[2]),
        ];
        self.trace_through_tree(work, node.children[side], p1f, midf, p1, mid);

        let frac2 = frac2.clamp(0.0, 1.0);
        let midf = p1f + (p2f - p1f) * frac2;
        let mid = [
            p1[0] + frac2 * (p2[0] - p1[0]),
            p1[1] + frac2 * (p2[1] - p1[1]),
            p1[2] + frac2 * (p2[2] - p1[2]),
        ];
        self.trace_through_tree(work, node.children[side ^ 1], midf, p2f, mid, p2);
    }
}

#[expect(clippy::too_many_arguments, reason = "mirrors CM_Trace parameter list")]
#[expect(
    clippy::float_cmp,
    reason = "C compares trace coordinates and fraction exactly against 0 and 1"
)]
fn trace_map(
    map: &ClipMap,
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
    model: usize,
    brushmask: i32,
    shape: TraceShape,
) -> TraceResult {
    if model != 0 && map.models.get(model).is_none() {
        return TraceResult::default();
    }

    let mut work = make_trace_work(start, end, mins, maxs, brushmask, shape);
    if map.nodes.is_empty() {
        return work.trace;
    }

    if start[0] == end[0] && start[1] == end[1] && start[2] == end[2] {
        let mut tracer = Tracer::new(map);
        if model != 0 {
            if let Some(cmod) = map.models.get(model) {
                tracer.test_in_leaf(&mut work, &cmod.leaf);
            }
        } else {
            tracer.position_test(&mut work);
        }
    } else {
        if work.size[0][0] == 0.0 && work.size[0][1] == 0.0 && work.size[0][2] == 0.0 {
            work.is_point = true;
            work.extents = [0.0; 3];
        } else {
            work.is_point = false;
            work.extents = [work.size[1][0], work.size[1][1], work.size[1][2]];
        }
        let mut tracer = Tracer::new(map);
        if model != 0 {
            if let Some(cmod) = map.models.get(model) {
                tracer.trace_through_leaf(&mut work, &cmod.leaf);
            }
        } else {
            let tree_start = work.start;
            let tree_end = work.end;
            tracer.trace_through_tree(&mut work, 0, 0.0, 1.0, tree_start, tree_end);
        }
    }

    if work.trace.fraction == 1.0 {
        work.trace.endpos = end;
    } else {
        for axis in 0..3 {
            work.trace.endpos[axis] = start[axis] + work.trace.fraction * (end[axis] - start[axis]);
        }
    }
    work.trace
}

/// Sweep a box/point (or capsule when `capsule` is true) through `model`.
///
/// `model == 0` traces the world BSP tree; other indexes trace the matching
/// inline submodel leaf. Invalid model handles return a default no-hit trace.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "public API mirrors ioq3 CM_BoxTrace"
)]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "public API keeps ioq3 capsule boolean flag"
)]
pub fn box_trace(
    map: &ClipMap,
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
    model: usize,
    brushmask: i32,
    capsule: bool,
) -> TraceResult {
    let shape = if capsule {
        TraceShape::Capsule
    } else {
        TraceShape::Box
    };
    trace_map(map, start, end, mins, maxs, model, brushmask, shape)
}

/// Sweep a box/point (or capsule) through a model transformed by `origin` and
/// `angles`, mirroring `CM_TransformedBoxTrace`.
///
/// Invalid model handles return a default no-hit trace. The returned `endpos`
/// is recomputed in the caller's original coordinate space, and hit planes are
/// rotated back by the inverse model rotation.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "public API mirrors ioq3 CM_TransformedBoxTrace"
)]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "public API keeps ioq3 capsule boolean flag"
)]
#[expect(
    clippy::float_cmp,
    reason = "C compares angles exactly against zero and trace fraction against 1"
)]
#[expect(
    clippy::manual_midpoint,
    reason = "C computes (mins + maxs) * 0.5 preserving float rounding"
)]
pub fn transformed_box_trace(
    map: &ClipMap,
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
    model: usize,
    brushmask: i32,
    origin: [f32; 3],
    angles: [f32; 3],
    capsule: bool,
) -> TraceResult {
    if model != 0 && map.models.get(model).is_none() {
        return TraceResult::default();
    }

    let mut offset = [0.0_f32; 3];
    let mut symmetric_size = [[0.0_f32; 3]; 2];
    let mut start_local = [0.0_f32; 3];
    let mut end_local = [0.0_f32; 3];
    for axis in 0..3 {
        offset[axis] = (mins[axis] + maxs[axis]) * 0.5;
        symmetric_size[0][axis] = mins[axis] - offset[axis];
        symmetric_size[1][axis] = maxs[axis] - offset[axis];
        start_local[axis] = start[axis] + offset[axis];
        end_local[axis] = end[axis] + offset[axis];
    }
    for axis in 0..3 {
        start_local[axis] -= origin[axis];
        end_local[axis] -= origin[axis];
    }

    let rotated =
        model != BOX_MODEL_HANDLE && (angles[0] != 0.0 || angles[1] != 0.0 || angles[2] != 0.0);
    let halfwidth = symmetric_size[1][0];
    let halfheight = symmetric_size[1][2];
    let radius = if halfwidth > halfheight {
        halfheight
    } else {
        halfwidth
    };
    let t = halfheight - radius;
    let mut sphere = Sphere {
        use_capsule: capsule,
        offset: [0.0, 0.0, t],
        radius,
        halfheight,
    };
    let mut matrix = [[0.0_f32; 3]; 3];
    if rotated {
        matrix = create_rotation_matrix(angles);
        rotate_point(&mut start_local, &matrix);
        rotate_point(&mut end_local, &matrix);
        sphere.offset = [matrix[0][2] * t, -matrix[1][2] * t, matrix[2][2] * t];
    }

    let mut trace = trace_map(
        map,
        start_local,
        end_local,
        symmetric_size[0],
        symmetric_size[1],
        model,
        brushmask,
        TraceShape::Explicit(sphere),
    );

    if rotated && trace.fraction != 1.0 {
        let transpose = transpose_matrix(&matrix);
        rotate_point(&mut trace.plane.normal, &transpose);
    }

    for axis in 0..3 {
        trace.endpos[axis] = start[axis] + trace.fraction * (end[axis] - start[axis]);
    }
    trace
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::cm_load::{CBrushSide, CModel, CNode, CONTENTS_SOLID};
    use crate::pak::{DEFAULT_BASEDIR, PakSet};

    const TOP_FLAGS: i32 = 0x2a;

    fn make_plane(normal: [f32; 3], dist: f32) -> CPlane {
        let mut signbits = 0_u8;
        for (axis, &component) in normal.iter().enumerate() {
            if component < 0.0 {
                signbits |= 1_u8 << axis;
            }
        }
        CPlane {
            normal,
            dist,
            signbits,
        }
    }

    fn push_box_planes(planes: &mut Vec<CPlane>, mins: [f32; 3], maxs: [f32; 3]) -> usize {
        let first = planes.len();
        planes.push(make_plane([-1.0, 0.0, 0.0], -mins[0]));
        planes.push(make_plane([1.0, 0.0, 0.0], maxs[0]));
        planes.push(make_plane([0.0, -1.0, 0.0], -mins[1]));
        planes.push(make_plane([0.0, 1.0, 0.0], maxs[1]));
        planes.push(make_plane([0.0, 0.0, -1.0], -mins[2]));
        planes.push(make_plane([0.0, 0.0, 1.0], maxs[2]));
        first
    }

    fn make_box_brush(
        first_plane: usize,
        mins: [f32; 3],
        maxs: [f32; 3],
        contents: i32,
        top_flags: i32,
    ) -> CBrush {
        let sides = (0..6)
            .map(|side| CBrushSide {
                plane_index: first_plane + side,
                surface_flags: if side == 5 { top_flags } else { 0 },
                shader_num: 0,
            })
            .collect();
        CBrush {
            shader_num: 0,
            contents,
            bounds_min: mins,
            bounds_max: maxs,
            sides,
            check_count: 0,
        }
    }

    fn synthetic_map() -> ClipMap {
        let mut planes = Vec::new();
        let floor_first =
            push_box_planes(&mut planes, [-100.0, -100.0, -10.0], [100.0, 100.0, 0.0]);
        let wall_first = push_box_planes(&mut planes, [200.0, -20.0, -10.0], [300.0, -5.0, 10.0]);
        let floor = make_box_brush(
            floor_first,
            [-100.0, -100.0, -10.0],
            [100.0, 100.0, 0.0],
            CONTENTS_SOLID,
            TOP_FLAGS,
        );
        let wall = make_box_brush(
            wall_first,
            [200.0, -20.0, -10.0],
            [300.0, -5.0, 10.0],
            CONTENTS_SOLID,
            0,
        );
        ClipMap {
            name: String::new(),
            shaders: Vec::new(),
            planes,
            nodes: vec![CNode {
                plane_index: 0,
                children: [-1, -1],
            }],
            leafs: vec![CLeaf {
                cluster: 0,
                area: 0,
                mins: [-100.0; 3],
                maxs: [100.0; 3],
                first_leaf_surface: 0,
                num_leaf_surfaces: 0,
                first_leaf_brush: 0,
                num_leaf_brushes: 2,
            }],
            leaf_brushes: vec![0, 1],
            leaf_surfaces: Vec::new(),
            brushes: vec![floor, wall],
            models: vec![CModel::default()],
            entity_string: String::new(),
            num_clusters: 1,
            cluster_bytes: 1,
            visibility: vec![0xff],
            vised: false,
            num_areas: 1,
            area_portals: vec![0],
            ..ClipMap::default()
        }
    }

    fn approx(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1.0e-3, "{actual} != {expected}");
    }

    fn approx_vec(actual: [f32; 3], expected: [f32; 3]) {
        for axis in 0..3 {
            approx(actual[axis], expected[axis]);
        }
    }

    #[test]
    fn point_and_box_downward_hit_floor() {
        let map = synthetic_map();
        let start = [0.0, 0.0, 50.0];
        let end = [0.0, 0.0, -50.0];

        let point = box_trace(
            &map,
            start,
            end,
            [0.0; 3],
            [0.0; 3],
            0,
            CONTENTS_SOLID,
            false,
        );
        approx(point.fraction, (50.0 - SURFACE_CLIP_EPSILON) / 100.0);
        approx_vec(point.endpos, [0.0, 0.0, SURFACE_CLIP_EPSILON]);
        approx_vec(point.plane.normal, [0.0, 0.0, 1.0]);
        assert_eq!(point.surface_flags, TOP_FLAGS, "floor top flags");
        assert_eq!(point.contents, CONTENTS_SOLID, "floor contents");
        assert!(!point.startsolid, "point did not start solid");
        assert!(!point.allsolid, "point was not all solid");

        let boxed = box_trace(
            &map,
            start,
            end,
            [-15.0, -15.0, -24.0],
            [15.0, 15.0, 32.0],
            0,
            CONTENTS_SOLID,
            false,
        );
        approx(boxed.fraction, (26.0 - SURFACE_CLIP_EPSILON) / 100.0);
        approx_vec(boxed.endpos, [0.0, 0.0, 24.125]);
        approx_vec(boxed.plane.normal, [0.0, 0.0, 1.0]);
        assert_eq!(boxed.contents, CONTENTS_SOLID, "box floor contents");
        assert!(!boxed.startsolid, "box did not start solid");
    }

    #[test]
    fn startsolid_allsolid_and_position_test() {
        let map = synthetic_map();
        let point = [0.0; 3];

        let leaving = box_trace(
            &map,
            [0.0, 0.0, -5.0],
            [0.0, 0.0, 50.0],
            point,
            point,
            0,
            CONTENTS_SOLID,
            false,
        );
        assert!(leaving.startsolid, "leaving trace should start solid");
        assert!(!leaving.allsolid, "leaving trace should not be all solid");

        let all_solid = box_trace(
            &map,
            [0.0, 0.0, -5.0],
            [0.0, 0.0, -3.0],
            point,
            point,
            0,
            CONTENTS_SOLID,
            false,
        );
        assert!(all_solid.startsolid, "inside sweep starts solid");
        assert!(all_solid.allsolid, "inside sweep is all solid");
        approx(all_solid.fraction, 0.0);
        assert_eq!(all_solid.contents, CONTENTS_SOLID, "allsolid contents");

        let position = box_trace(
            &map,
            [0.0, 0.0, -5.0],
            [0.0, 0.0, -5.0],
            point,
            point,
            0,
            CONTENTS_SOLID,
            false,
        );
        assert!(position.startsolid, "position test starts solid");
        assert!(position.allsolid, "position test all solid");
        approx(position.fraction, 0.0);
        assert_eq!(position.contents, CONTENTS_SOLID, "position contents");

        let free = box_trace(
            &map,
            [0.0, 0.0, 50.0],
            [0.0, 0.0, 50.0],
            point,
            point,
            0,
            CONTENTS_SOLID,
            false,
        );
        assert!(!free.startsolid, "position above floor is free");
        approx(free.fraction, 1.0);
    }

    #[test]
    fn capsule_downward_hits_floor() {
        let map = synthetic_map();
        let result = box_trace(
            &map,
            [0.0, 0.0, 50.0],
            [0.0, 0.0, -50.0],
            [-15.0, -15.0, -24.0],
            [15.0, 15.0, 32.0],
            0,
            CONTENTS_SOLID,
            true,
        );
        approx(result.fraction, (26.0 - SURFACE_CLIP_EPSILON) / 100.0);
        approx_vec(result.endpos, [0.0, 0.0, 24.125]);
        approx_vec(result.plane.normal, [0.0, 0.0, 1.0]);
        assert_eq!(result.contents, CONTENTS_SOLID, "capsule floor contents");
        assert!(!result.startsolid, "capsule does not start solid");
        assert!(!result.allsolid, "capsule not all solid");
    }

    #[test]
    fn transformed_origin_and_yaw() {
        let map = synthetic_map();
        let point = [0.0; 3];
        let floor = transformed_box_trace(
            &map,
            [0.0, 0.0, 50.0],
            [0.0, 0.0, -50.0],
            point,
            point,
            0,
            CONTENTS_SOLID,
            [0.0, 0.0, 20.0],
            [0.0, 90.0, 0.0],
            false,
        );
        approx(floor.fraction, (30.0 - SURFACE_CLIP_EPSILON) / 100.0);
        approx_vec(floor.endpos, [0.0, 0.0, 20.125]);
        approx_vec(floor.plane.normal, [0.0, 0.0, 1.0]);
        assert_eq!(floor.contents, CONTENTS_SOLID, "transformed floor contents");

        let wall = transformed_box_trace(
            &map,
            [-10.0, 250.0, 5.0],
            [10.0, 250.0, 5.0],
            point,
            point,
            0,
            CONTENTS_SOLID,
            [0.0; 3],
            [0.0, 90.0, 0.0],
            false,
        );
        approx(wall.fraction, (15.0 - SURFACE_CLIP_EPSILON) / 20.0);
        approx_vec(wall.endpos, [4.875, 250.0, 5.0]);
        approx_vec(wall.plane.normal, [-1.0, 0.0, 0.0]);
        assert_eq!(wall.contents, CONTENTS_SOLID, "transformed wall contents");
    }

    #[test]
    fn no_hit_trace_returns_end() {
        let map = synthetic_map();
        let start = [0.0, 0.0, 50.0];
        let end = [0.0, 20.0, 50.0];
        let result = box_trace(
            &map,
            start,
            end,
            [0.0; 3],
            [0.0; 3],
            0,
            CONTENTS_SOLID,
            false,
        );
        approx(result.fraction, 1.0);
        approx_vec(result.endpos, end);
        approx_vec(result.plane.normal, [0.0; 3]);
        approx(result.plane.dist, 0.0);
        assert_eq!(result.surface_flags, 0, "no hit surface flags");
        assert_eq!(result.contents, 0, "no hit contents");
        assert!(!result.startsolid, "no hit not startsolid");
        assert!(!result.allsolid, "no hit not allsolid");
    }

    #[test]
    fn invalid_model_returns_default_no_hit() {
        let map = synthetic_map();
        let result = box_trace(
            &map,
            [0.0; 3],
            [1.0, 0.0, 0.0],
            [0.0; 3],
            [0.0; 3],
            99,
            CONTENTS_SOLID,
            false,
        );
        assert_eq!(result, TraceResult::default(), "invalid model default");
        let transformed = transformed_box_trace(
            &map,
            [0.0; 3],
            [1.0, 0.0, 0.0],
            [0.0; 3],
            [0.0; 3],
            99,
            CONTENTS_SOLID,
            [0.0; 3],
            [0.0; 3],
            false,
        );
        assert_eq!(
            transformed,
            TraceResult::default(),
            "invalid transformed model default"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers downward, raised box, upward, and horizontal q3dm1 traces"
    )]
    fn asset_q3dm1_traces() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping asset_q3dm1_traces: {DEFAULT_BASEDIR} missing");
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 paks");
        let bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
        let map = ClipMap::load(&bytes).expect("parse q3dm1 collision map");
        assert!(
            map.entity_string.contains("936 824 -16"),
            "q3dm1 spawn origin in entities"
        );

        let spawn = [936.0, 824.0, -16.0];
        let point = [0.0; 3];
        let player_mins = [-15.0, -15.0, -24.0];
        let player_maxs = [15.0, 15.0, 32.0];

        let down = box_trace(
            &map,
            spawn,
            [spawn[0], spawn[1], spawn[2] - 100.0],
            point,
            point,
            0,
            CONTENTS_SOLID,
            false,
        );
        assert!(
            down.fraction < 1.0 && down.fraction >= 0.0,
            "downward hit fraction {}",
            down.fraction
        );
        assert!(
            down.plane.normal[2] > 0.5,
            "floor hit normal z {}",
            down.plane.normal[2]
        );
        assert!(
            down.contents & CONTENTS_SOLID != 0,
            "downward hit contents {}",
            down.contents
        );
        assert!(
            down.endpos[2] > -40.0 && down.endpos[2] < spawn[2],
            "endpos above floor: {}",
            down.endpos[2]
        );

        // q3dm1's entity spawn origin rests exactly on the floor for the
        // player box, so lift it slightly before sweeping the player box.
        let boxed_down = box_trace(
            &map,
            [spawn[0], spawn[1], spawn[2] + 2.0],
            [spawn[0], spawn[1], spawn[2] - 100.0],
            player_mins,
            player_maxs,
            0,
            CONTENTS_SOLID,
            false,
        );
        assert!(
            boxed_down.fraction < 1.0 && boxed_down.fraction >= 0.0,
            "box downward hit fraction {}",
            boxed_down.fraction
        );
        assert!(
            boxed_down.plane.normal[2] > 0.5,
            "box floor hit normal z {}",
            boxed_down.plane.normal[2]
        );
        assert!(
            boxed_down.contents & CONTENTS_SOLID != 0,
            "box downward hit contents {}",
            boxed_down.contents
        );

        let up = box_trace(
            &map,
            spawn,
            [spawn[0], spawn[1], spawn[2] + 200.0],
            point,
            point,
            0,
            CONTENTS_SOLID,
            false,
        );
        assert!(!up.startsolid, "upward trace starts solid");
        assert!(!up.allsolid, "upward trace all solid");
        assert!(
            (0.0..=1.0).contains(&up.fraction),
            "upward fraction {}",
            up.fraction
        );

        let horizontal = box_trace(
            &map,
            spawn,
            [spawn[0] + 400.0, spawn[1] + 100.0, spawn[2]],
            point,
            point,
            0,
            CONTENTS_SOLID,
            true,
        );
        assert!(
            (0.0..=1.0).contains(&horizontal.fraction),
            "horizontal fraction {}",
            horizontal.fraction
        );
        assert!(
            horizontal.endpos.iter().all(|value| value.is_finite()),
            "horizontal endpos finite"
        );
    }
}
