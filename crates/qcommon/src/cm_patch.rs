//! Bezier patch collision port of `code/qcommon/cm_patch.c`.
//!
//! This module builds the collision planes/facets for a quadratic Bezier patch
//! and provides the patch collision trace/position-test routines. The C
//! globals (`planes`, `facets`, `numPlanes`, `numFacets`) are encapsulated in a
//! builder that copies its results into an immutable [`PatchCollision`].
//!
//! The debug drawing surface (`CM_DrawDebugSurface`) and debug-only counters
//! are intentionally omitted. `MAX_FACETS`, `MAX_PATCH_PLANES`, and
//! `MAX_GRID_SIZE` are enforced by returning `None` from
//! [`generate_patch_collide`] where C calls `Com_Error`.

use crate::cm_bounds::{SURFACE_CLIP_EPSILON, bounds_intersect};
use crate::cm_polylib::{
    MAX_MAP_BOUNDS, base_winding_for_plane, chop_winding_in_place, winding_bounds,
};
use crate::cm_trace::{Sphere, TraceResult};
use crate::q_math::{cross_product, dot_product, plane_from_points, vector_length};

/// Maximum number of facets in a generated patch collision (`MAX_FACETS`).
pub const MAX_FACETS: usize = 1024;
/// Maximum number of planes in a generated patch collision (`MAX_PATCH_PLANES`).
pub const MAX_PATCH_PLANES: usize = 4096;
/// Maximum source grid dimension (`MAX_GRID_SIZE`).
pub const MAX_GRID_SIZE: usize = 129;
/// Maximum number of border planes per facet (`4 + 6 + 16`).
pub const MAX_FACET_BORDERS: usize = 4 + 6 + 16;

const SUBDIVIDE_DISTANCE: f32 = 16.0;
const PLANE_TRI_EPSILON: f32 = 0.1;
const WRAP_POINT_EPSILON: f32 = 0.1;
const POINT_EPSILON: f32 = 0.1;
const NORMAL_EPSILON: f32 = 0.0001;
const DIST_EPSILON: f32 = 0.02;
const CLEAR_BOUND: f32 = 99999.0;

const SIDE_FRONT: i32 = 0;
const SIDE_BACK: i32 = 1;
const SIDE_ON: i32 = 2;

const EN_TOP: usize = 0;
const EN_RIGHT: usize = 1;
const EN_BOTTOM: usize = 2;
const EN_LEFT: usize = 3;

/// Patch collision plane (`patchPlane_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PatchPlane {
    /// Plane normal in `[0..3]` and distance in `[3]`.
    pub plane: [f32; 4],
    /// Sign bits of the normal (`signx | signy << 1 | signz << 2`).
    pub signbits: i32,
}

/// Patch collision facet (`facet_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Facet {
    /// Index into [`PatchCollision::planes`].
    pub surface_plane: i32,
    /// Number of active border planes.
    pub num_borders: i32,
    /// Border plane indices.
    pub border_planes: [i32; MAX_FACET_BORDERS],
    /// Whether each border plane points inward (`qboolean` in C).
    pub border_inward: [i32; MAX_FACET_BORDERS],
    /// Whether each border plane avoids adjustment.
    pub border_no_adjust: [bool; MAX_FACET_BORDERS],
}

impl Default for Facet {
    fn default() -> Self {
        Self {
            surface_plane: 0,
            num_borders: 0,
            border_planes: [0; MAX_FACET_BORDERS],
            border_inward: [0; MAX_FACET_BORDERS],
            border_no_adjust: [false; MAX_FACET_BORDERS],
        }
    }
}

/// Generated patch collision data (`patchCollide_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PatchCollision {
    /// Expanded bounds (`[mins, maxs]`).
    pub bounds: [[f32; 3]; 2],
    /// Collision planes referenced by facets.
    pub planes: Vec<PatchPlane>,
    /// Collision facets.
    pub facets: Vec<Facet>,
}

/// Inputs needed by patch collision tests, mirroring the relevant
/// `traceWork_t` fields from `cm_local.h`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PatchTraceContext {
    /// Trace start, after symmetric mins/maxs adjustment.
    pub start: [f32; 3],
    /// Trace end, after symmetric mins/maxs adjustment.
    pub end: [f32; 3],
    /// Symmetric box extents (`size[0]` minimum, `size[1]` maximum).
    pub size: [[f32; 3]; 2],
    /// Box corner offsets indexed by plane signbits.
    pub offsets: [[f32; 3]; 8],
    /// Box extents used by the BSP tree.
    pub extents: [f32; 3],
    /// Sphere/capsule state.
    pub sphere: Sphere,
    /// Whether the trace is the point special case.
    pub is_point: bool,
    /// Patch contents applied on a closer hit.
    pub contents: i32,
    /// Patch surface flags applied on a closer hit.
    pub surface_flags: i32,
}

fn signbits_for_normal(normal: [f32; 3]) -> i32 {
    let mut bits = 0_i32;
    for (axis, &component) in normal.iter().enumerate() {
        if component < 0.0 {
            bits |= 1_i32 << axis;
        }
    }
    bits
}

fn plane_equal(p: &PatchPlane, plane: [f32; 4]) -> Option<bool> {
    if (p.plane[0] - plane[0]).abs() < NORMAL_EPSILON
        && (p.plane[1] - plane[1]).abs() < NORMAL_EPSILON
        && (p.plane[2] - plane[2]).abs() < NORMAL_EPSILON
        && (p.plane[3] - plane[3]).abs() < DIST_EPSILON
    {
        return Some(false);
    }
    let inverse = [-plane[0], -plane[1], -plane[2], -plane[3]];
    if (p.plane[0] - inverse[0]).abs() < NORMAL_EPSILON
        && (p.plane[1] - inverse[1]).abs() < NORMAL_EPSILON
        && (p.plane[2] - inverse[2]).abs() < NORMAL_EPSILON
        && (p.plane[3] - inverse[3]).abs() < DIST_EPSILON
    {
        return Some(true);
    }
    None
}

fn snap_vector(normal: &mut [f32; 3]) {
    for axis in 0..3 {
        if (normal[axis] - 1.0).abs() < NORMAL_EPSILON {
            *normal = [0.0; 3];
            normal[axis] = 1.0;
            break;
        }
        if (normal[axis] + 1.0).abs() < NORMAL_EPSILON {
            *normal = [0.0; 3];
            normal[axis] = -1.0;
            break;
        }
    }
}

fn negate_plane(plane: [f32; 4]) -> [f32; 4] {
    [-plane[0], -plane[1], -plane[2], -plane[3]]
}

struct Grid {
    width: usize,
    height: usize,
    wrap_width: bool,
    wrap_height: bool,
    points: Vec<[f32; 3]>,
}

impl Grid {
    fn from_source(width: usize, height: usize, points: &[[f32; 3]]) -> Self {
        let mut grid_points = vec![[0.0_f32; 3]; width * height];
        for i in 0..width {
            for j in 0..height {
                grid_points[i * height + j] = points[j * width + i];
            }
        }
        Self {
            width,
            height,
            wrap_width: false,
            wrap_height: false,
            points: grid_points,
        }
    }

    fn get(&self, i: usize, j: usize) -> [f32; 3] {
        self.points
            .get(i * self.height + j)
            .copied()
            .unwrap_or_default()
    }

    fn remove_column(&mut self, column: usize) {
        if column >= self.width {
            return;
        }
        let mut points = Vec::with_capacity((self.width - 1) * self.height);
        for i in 0..self.width {
            if i == column {
                continue;
            }
            for j in 0..self.height {
                points.push(self.get(i, j));
            }
        }
        self.width -= 1;
        self.points = points;
    }

    fn transpose(&mut self) {
        let old_width = self.width;
        let old_height = self.height;
        let mut points = vec![[0.0_f32; 3]; old_width * old_height];
        let new_width = old_height;
        let new_height = old_width;
        for new_i in 0..new_width {
            for new_j in 0..new_height {
                points[new_i * new_height + new_j] = self.get(new_j, new_i);
            }
        }
        self.width = new_width;
        self.height = new_height;
        self.points = points;
        std::mem::swap(&mut self.wrap_width, &mut self.wrap_height);
    }

    fn set_grid_wrap_width(&mut self) {
        if self.width == 0 || self.height == 0 {
            self.wrap_width = false;
            return;
        }
        let mut wraps = true;
        'rows: for j in 0..self.height {
            let left = self.get(0, j);
            let right = self.get(self.width - 1, j);
            for axis in 0..3 {
                let d = left[axis] - right[axis];
                if !(-WRAP_POINT_EPSILON..=WRAP_POINT_EPSILON).contains(&d) {
                    wraps = false;
                    break 'rows;
                }
            }
        }
        self.wrap_width = wraps;
    }

    fn subdivide_grid_columns(&mut self) {
        let mut i = 0_usize;
        while i + 2 < self.width {
            let mut needs = false;
            for j in 0..self.height {
                if needs_subdivision(self.get(i, j), self.get(i + 1, j), self.get(i + 2, j)) {
                    needs = true;
                    break;
                }
            }
            if !needs {
                self.remove_column(i + 1);
                i += 1;
                continue;
            }

            let old_width = self.width;
            let height = self.height;
            let mut points = vec![[0.0_f32; 3]; (old_width + 2) * height];
            for column in 0..=i {
                for row in 0..height {
                    points[column * height + row] = self.get(column, row);
                }
            }
            for row in 0..height {
                let a = self.get(i, row);
                let b = self.get(i + 1, row);
                let c = self.get(i + 2, row);
                let (out1, out2, out3) = subdivide(a, b, c);
                points[(i + 1) * height + row] = out1;
                points[(i + 2) * height + row] = out2;
                points[(i + 3) * height + row] = out3;
            }
            for column in (i + 2)..old_width {
                for row in 0..height {
                    points[(column + 2) * height + row] = self.get(column, row);
                }
            }
            self.width = old_width + 2;
            self.points = points;
        }
    }

    fn remove_degenerate_columns(&mut self) {
        let mut i = 0_usize;
        while i + 1 < self.width {
            let mut identical = true;
            for j in 0..self.height {
                if !compare_points(self.get(i, j), self.get(i + 1, j)) {
                    identical = false;
                    break;
                }
            }
            if identical {
                self.remove_column(i + 1);
                // C decrements then the for-loop increments, leaving i unchanged.
            } else {
                i += 1;
            }
        }
    }

    fn point_count(&self) -> usize {
        self.width.saturating_mul(self.height)
    }
}

#[expect(
    clippy::manual_midpoint,
    reason = "C computes 0.5 * (a + c) with explicit float rounding"
)]
fn needs_subdivision(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> bool {
    let mut lmid = [0.0_f32; 3];
    let mut cmid = [0.0_f32; 3];
    for axis in 0..3 {
        lmid[axis] = 0.5 * (a[axis] + c[axis]);
        cmid[axis] = 0.5 * (0.5 * (a[axis] + b[axis]) + 0.5 * (b[axis] + c[axis]));
    }
    let delta = [cmid[0] - lmid[0], cmid[1] - lmid[1], cmid[2] - lmid[2]];
    vector_length(&delta) >= SUBDIVIDE_DISTANCE
}

#[expect(
    clippy::manual_midpoint,
    reason = "C computes 0.5 * (a + b) with explicit float rounding"
)]
fn subdivide(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let mut out1 = [0.0_f32; 3];
    let mut out2 = [0.0_f32; 3];
    let mut out3 = [0.0_f32; 3];
    for axis in 0..3 {
        out1[axis] = 0.5 * (a[axis] + b[axis]);
        out3[axis] = 0.5 * (b[axis] + c[axis]);
        out2[axis] = 0.5 * (out1[axis] + out3[axis]);
    }
    (out1, out2, out3)
}

fn compare_points(a: [f32; 3], b: [f32; 3]) -> bool {
    for axis in 0..3 {
        let d = a[axis] - b[axis];
        if d < -POINT_EPSILON || d > POINT_EPSILON {
            return false;
        }
    }
    true
}

struct PatchBuilder {
    planes: Vec<PatchPlane>,
    facets: Vec<Facet>,
}

impl PatchBuilder {
    fn new() -> Self {
        Self {
            planes: Vec::new(),
            facets: Vec::new(),
        }
    }

    fn find_plane2(&mut self, plane: [f32; 4]) -> Option<(usize, bool)> {
        for (index, existing) in self.planes.iter().enumerate() {
            if let Some(flipped) = plane_equal(existing, plane) {
                return Some((index, flipped));
            }
        }
        if self.planes.len() >= MAX_PATCH_PLANES {
            return None;
        }
        let signbits = signbits_for_normal([plane[0], plane[1], plane[2]]);
        self.planes.push(PatchPlane { plane, signbits });
        Some((self.planes.len() - 1, false))
    }

    fn find_plane(&mut self, p1: [f32; 3], p2: [f32; 3], p3: [f32; 3]) -> Option<i32> {
        let Some(plane) = plane_from_points(&p1, &p2, &p3) else {
            return Some(-1);
        };
        for (index, existing) in self.planes.iter().enumerate() {
            let dot_planes = existing.plane[0] * plane[0]
                + existing.plane[1] * plane[1]
                + existing.plane[2] * plane[2]
                + existing.plane[3] * plane[3];
            if dot_planes < 0.0 {
                continue;
            }
            let d1 = dot_product(
                &p1,
                &[existing.plane[0], existing.plane[1], existing.plane[2]],
            ) - existing.plane[3];
            if !(-PLANE_TRI_EPSILON..=PLANE_TRI_EPSILON).contains(&d1) {
                continue;
            }
            let d2 = dot_product(
                &p2,
                &[existing.plane[0], existing.plane[1], existing.plane[2]],
            ) - existing.plane[3];
            if !(-PLANE_TRI_EPSILON..=PLANE_TRI_EPSILON).contains(&d2) {
                continue;
            }
            let d3 = dot_product(
                &p3,
                &[existing.plane[0], existing.plane[1], existing.plane[2]],
            ) - existing.plane[3];
            if !(-PLANE_TRI_EPSILON..=PLANE_TRI_EPSILON).contains(&d3) {
                continue;
            }
            return i32::try_from(index).ok();
        }
        if self.planes.len() >= MAX_PATCH_PLANES {
            return None;
        }
        let signbits = signbits_for_normal([plane[0], plane[1], plane[2]]);
        self.planes.push(PatchPlane { plane, signbits });
        let index = i32::try_from(self.planes.len() - 1).ok()?;
        Some(index)
    }

    fn edge_plane_num(
        &mut self,
        grid: &Grid,
        grid_planes: &[[i32; 2]],
        i: usize,
        j: usize,
        k: usize,
    ) -> Option<i32> {
        let (p1, p2, grid_plane_index, reversed) = match k {
            0 => (
                grid.get(i, j),
                grid.get(i + 1, j),
                grid_plane_for(grid_planes, grid, i, j, 0),
                false,
            ),
            2 => (
                grid.get(i, j + 1),
                grid.get(i + 1, j + 1),
                grid_plane_for(grid_planes, grid, i, j, 1),
                true,
            ),
            3 => (
                grid.get(i, j),
                grid.get(i, j + 1),
                grid_plane_for(grid_planes, grid, i, j, 1),
                true,
            ),
            1 => (
                grid.get(i + 1, j),
                grid.get(i + 1, j + 1),
                grid_plane_for(grid_planes, grid, i, j, 0),
                false,
            ),
            4 => (
                grid.get(i + 1, j + 1),
                grid.get(i, j),
                grid_plane_for(grid_planes, grid, i, j, 0),
                false,
            ),
            5 => (
                grid.get(i, j),
                grid.get(i + 1, j + 1),
                grid_plane_for(grid_planes, grid, i, j, 1),
                false,
            ),
            _ => return Some(-1),
        };
        if grid_plane_index == -1 {
            return Some(-1);
        }
        let index = usize::try_from(grid_plane_index).ok()?;
        let plane = self.planes.get(index)?.plane;
        let up = [
            p1[0] + 4.0 * plane[0],
            p1[1] + 4.0 * plane[1],
            p1[2] + 4.0 * plane[2],
        ];
        if reversed {
            self.find_plane(p2, p1, up)
        } else {
            self.find_plane(p1, p2, up)
        }
    }

    fn set_border_inward(
        planes: &[PatchPlane],
        facet: &mut Facet,
        grid: &Grid,
        i: usize,
        j: usize,
        which: i32,
    ) {
        let mut points = [[0.0_f32; 3]; 4];
        let num_points = match which {
            -1 => {
                points[0] = grid.get(i, j);
                points[1] = grid.get(i + 1, j);
                points[2] = grid.get(i + 1, j + 1);
                points[3] = grid.get(i, j + 1);
                4
            }
            0 => {
                points[0] = grid.get(i, j);
                points[1] = grid.get(i + 1, j);
                points[2] = grid.get(i + 1, j + 1);
                3
            }
            1 => {
                points[0] = grid.get(i + 1, j + 1);
                points[1] = grid.get(i, j + 1);
                points[2] = grid.get(i, j);
                3
            }
            _ => 0,
        };

        let num_borders = usize::try_from(facet.num_borders).unwrap_or(0);
        for k in 0..num_borders.min(MAX_FACET_BORDERS) {
            let mut front = 0_i32;
            let mut back = 0_i32;
            for point in points.iter().take(num_points) {
                let side = point_on_plane_side(*point, facet.border_planes[k], planes);
                if side == SIDE_FRONT {
                    front += 1;
                }
                if side == SIDE_BACK {
                    back += 1;
                }
            }
            if front > 0 && back == 0 {
                facet.border_inward[k] = 1;
            } else if back > 0 && front == 0 {
                facet.border_inward[k] = 0;
            } else if front == 0 && back == 0 {
                facet.border_planes[k] = -1;
            } else {
                facet.border_inward[k] = 0;
            }
        }
    }

    fn validate_facet(&self, facet: &Facet) -> bool {
        let Ok(surface_index) = usize::try_from(facet.surface_plane) else {
            return false;
        };
        let Some(surface) = self.planes.get(surface_index) else {
            return false;
        };
        let surface_plane = surface.plane;
        let surface_normal = [surface_plane[0], surface_plane[1], surface_plane[2]];
        let mut winding = Some(base_winding_for_plane(&surface_normal, surface_plane[3]));
        let num_borders = usize::try_from(facet.num_borders).unwrap_or(0);
        for j in 0..num_borders.min(MAX_FACET_BORDERS) {
            let Some(w) = winding.take() else {
                break;
            };
            if facet.border_planes[j] == -1 {
                return false;
            }
            let Ok(border_index) = usize::try_from(facet.border_planes[j]) else {
                return false;
            };
            let Some(border) = self.planes.get(border_index) else {
                return false;
            };
            let mut plane = border.plane;
            if facet.border_inward[j] == 0 {
                plane = negate_plane(plane);
            }
            let normal = [plane[0], plane[1], plane[2]];
            winding = chop_winding_in_place(&w, &normal, plane[3], 0.1);
        }
        let Some(w) = winding else {
            return false;
        };
        let (mins, maxs) = winding_bounds(&w);
        for axis in 0..3 {
            if maxs[axis] - mins[axis] > MAX_MAP_BOUNDS {
                return false;
            }
            if mins[axis] >= MAX_MAP_BOUNDS {
                return false;
            }
            if maxs[axis] <= -MAX_MAP_BOUNDS {
                return false;
            }
        }
        true
    }

    #[expect(
        clippy::too_many_lines,
        reason = "mirrors CM_AddFacetBevels in one pass"
    )]
    #[expect(
        clippy::float_cmp,
        reason = "C compares snapped normal components and plane values exactly"
    )]
    fn add_facet_bevels(&mut self, facet: &mut Facet) -> Option<()> {
        let surface_index = usize::try_from(facet.surface_plane).ok()?;
        let surface = self.planes.get(surface_index)?;
        let surface_plane = surface.plane;
        let surface_normal = [surface_plane[0], surface_plane[1], surface_plane[2]];
        let mut winding = Some(base_winding_for_plane(&surface_normal, surface_plane[3]));
        let num_borders = usize::try_from(facet.num_borders).unwrap_or(0);
        for j in 0..num_borders.min(MAX_FACET_BORDERS) {
            let Some(w) = winding.take() else {
                break;
            };
            if facet.border_planes[j] == facet.surface_plane {
                winding = Some(w);
                continue;
            }
            let Ok(border_index) = usize::try_from(facet.border_planes[j]) else {
                winding = None;
                break;
            };
            let Some(border) = self.planes.get(border_index) else {
                winding = None;
                break;
            };
            let mut plane = border.plane;
            if facet.border_inward[j] == 0 {
                plane = negate_plane(plane);
            }
            let normal = [plane[0], plane[1], plane[2]];
            winding = chop_winding_in_place(&w, &normal, plane[3], 0.1);
        }
        let Some(w) = winding else {
            return Some(());
        };
        let (mins, maxs) = winding_bounds(&w);

        for axis in 0..3 {
            for dir in [-1_i32, 1_i32] {
                let mut plane = [0.0_f32; 4];
                let dir_float = if dir == 1 { 1.0_f32 } else { -1.0_f32 };
                plane[axis] = dir_float;
                plane[3] = if dir == 1 { maxs[axis] } else { -mins[axis] };

                let surface_for_check = self.planes.get(surface_index)?;
                if plane_equal(surface_for_check, plane).is_some() {
                    continue;
                }
                let borders = usize::try_from(facet.num_borders).unwrap_or(0);
                let mut found = false;
                for border in facet
                    .border_planes
                    .iter()
                    .take(borders.min(MAX_FACET_BORDERS))
                {
                    let Ok(border_index) = usize::try_from(*border) else {
                        continue;
                    };
                    if self
                        .planes
                        .get(border_index)
                        .is_some_and(|existing| plane_equal(existing, plane).is_some())
                    {
                        found = true;
                        break;
                    }
                }
                if found {
                    continue;
                }
                let borders = usize::try_from(facet.num_borders).unwrap_or(0);
                if borders >= MAX_FACET_BORDERS {
                    continue;
                }
                let (plane_index, flipped) = self.find_plane2(plane)?;
                facet.border_planes[borders] = i32::try_from(plane_index).ok()?;
                facet.border_no_adjust[borders] = false;
                facet.border_inward[borders] = i32::from(flipped);
                facet.num_borders += 1;
            }
        }

        let num_points = w.num_points();
        for j in 0..num_points {
            let k = (j + 1) % num_points;
            let mut edge = [
                w.points[j][0] - w.points[k][0],
                w.points[j][1] - w.points[k][1],
                w.points[j][2] - w.points[k][2],
            ];
            if crate::q_math::vector_normalize(&mut edge) < 0.5 {
                continue;
            }
            snap_vector(&mut edge);
            let mut axial = false;
            for component in edge {
                if component == -1.0 || component == 1.0 {
                    axial = true;
                    break;
                }
            }
            if axial {
                continue;
            }

            for axis in 0..3 {
                for dir in [-1_i32, 1_i32] {
                    let mut vec2 = [0.0_f32; 3];
                    vec2[axis] = if dir == 1 { 1.0_f32 } else { -1.0_f32 };
                    let mut normal = cross_product(&edge, &vec2);
                    if crate::q_math::vector_normalize(&mut normal) < 0.5 {
                        continue;
                    }
                    let dist = dot_product(&w.points[j], &normal);
                    let mut point_in_front = false;
                    for point in &w.points {
                        let d = dot_product(point, &normal) - dist;
                        if d > 0.1 {
                            point_in_front = true;
                            break;
                        }
                    }
                    if point_in_front {
                        continue;
                    }
                    let plane = [normal[0], normal[1], normal[2], dist];
                    let surface_for_check = self.planes.get(surface_index)?;
                    if plane_equal(surface_for_check, plane).is_some() {
                        continue;
                    }
                    let borders = usize::try_from(facet.num_borders).unwrap_or(0);
                    let mut found = false;
                    for border in facet
                        .border_planes
                        .iter()
                        .take(borders.min(MAX_FACET_BORDERS))
                    {
                        let Ok(border_index) = usize::try_from(*border) else {
                            continue;
                        };
                        if self
                            .planes
                            .get(border_index)
                            .is_some_and(|existing| plane_equal(existing, plane).is_some())
                        {
                            found = true;
                            break;
                        }
                    }
                    if found {
                        continue;
                    }
                    let borders = usize::try_from(facet.num_borders).unwrap_or(0);
                    if borders >= MAX_FACET_BORDERS {
                        continue;
                    }
                    let (plane_index, flipped) = self.find_plane2(plane)?;
                    facet.border_planes[borders] = i32::try_from(plane_index).ok()?;
                    facet.border_no_adjust[borders] = false;
                    facet.border_inward[borders] = i32::from(flipped);
                    let new_plane_raw = self.planes.get(plane_index)?.plane;
                    let new_plane = if flipped {
                        new_plane_raw
                    } else {
                        negate_plane(new_plane_raw)
                    };
                    let new_normal = [new_plane[0], new_plane[1], new_plane[2]];
                    if chop_winding_in_place(&w, &new_normal, new_plane[3], 0.1).is_none() {
                        continue;
                    }
                    facet.num_borders += 1;
                }
            }
        }

        let borders = usize::try_from(facet.num_borders).unwrap_or(0);
        if borders >= MAX_FACET_BORDERS {
            return Some(());
        }
        facet.border_planes[borders] = facet.surface_plane;
        facet.border_no_adjust[borders] = false;
        facet.border_inward[borders] = 1;
        facet.num_borders += 1;
        Some(())
    }

    fn finalize_facet(
        &mut self,
        facet: &mut Facet,
        grid: &Grid,
        i: usize,
        j: usize,
        which: i32,
    ) -> Option<()> {
        Self::set_border_inward(&self.planes, facet, grid, i, j, which);
        if self.validate_facet(facet) {
            self.add_facet_bevels(facet)?;
            if self.facets.len() >= MAX_FACETS {
                return None;
            }
            self.facets.push(std::mem::take(facet));
        }
        Some(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "mirrors CM_PatchCollideFromGrid in one pass"
    )]
    fn collide_from_grid(grid: &Grid) -> Option<Self> {
        let mut builder = Self::new();
        if grid.width < 2 || grid.height < 2 {
            return None;
        }
        let mut grid_planes = vec![[-1_i32; 2]; grid.point_count()];

        for i in 0..grid.width - 1 {
            for j in 0..grid.height - 1 {
                let p1 = grid.get(i, j);
                let p2 = grid.get(i + 1, j);
                let p3 = grid.get(i + 1, j + 1);
                grid_planes[i * grid.height + j][0] = builder.find_plane(p1, p2, p3)?;

                let p1 = grid.get(i + 1, j + 1);
                let p2 = grid.get(i, j + 1);
                let p3 = grid.get(i, j);
                grid_planes[i * grid.height + j][1] = builder.find_plane(p1, p2, p3)?;
            }
        }

        for i in 0..grid.width - 1 {
            for j in 0..grid.height - 1 {
                let cell = grid_planes[i * grid.height + j];
                let mut borders = [-1_i32; 4];
                let mut no_adjust = [false; 4];

                borders[EN_TOP] = if j > 0 {
                    grid_planes[i * grid.height + (j - 1)][1]
                } else if grid.wrap_height {
                    grid_planes[i * grid.height + (grid.height - 2)][1]
                } else {
                    -1
                };
                no_adjust[EN_TOP] = borders[EN_TOP] == cell[0];
                if borders[EN_TOP] == -1 || no_adjust[EN_TOP] {
                    borders[EN_TOP] = builder.edge_plane_num(grid, &grid_planes, i, j, 0)?;
                }

                borders[EN_BOTTOM] = if j < grid.height - 2 {
                    grid_planes[i * grid.height + (j + 1)][0]
                } else if grid.wrap_height {
                    grid_planes[i * grid.height][0]
                } else {
                    -1
                };
                no_adjust[EN_BOTTOM] = borders[EN_BOTTOM] == cell[1];
                if borders[EN_BOTTOM] == -1 || no_adjust[EN_BOTTOM] {
                    borders[EN_BOTTOM] = builder.edge_plane_num(grid, &grid_planes, i, j, 2)?;
                }

                borders[EN_LEFT] = if i > 0 {
                    grid_planes[(i - 1) * grid.height + j][0]
                } else if grid.wrap_width {
                    grid_planes[(grid.width - 2) * grid.height + j][0]
                } else {
                    -1
                };
                no_adjust[EN_LEFT] = borders[EN_LEFT] == cell[1];
                if borders[EN_LEFT] == -1 || no_adjust[EN_LEFT] {
                    borders[EN_LEFT] = builder.edge_plane_num(grid, &grid_planes, i, j, 3)?;
                }

                borders[EN_RIGHT] = if i < grid.width - 2 {
                    grid_planes[(i + 1) * grid.height + j][1]
                } else if grid.wrap_width {
                    grid_planes[j][1]
                } else {
                    -1
                };
                no_adjust[EN_RIGHT] = borders[EN_RIGHT] == cell[0];
                if borders[EN_RIGHT] == -1 || no_adjust[EN_RIGHT] {
                    borders[EN_RIGHT] = builder.edge_plane_num(grid, &grid_planes, i, j, 1)?;
                }

                if builder.facets.len() >= MAX_FACETS {
                    return None;
                }

                if cell[0] == cell[1] {
                    if cell[0] == -1 {
                        continue;
                    }
                    let mut facet = Facet {
                        surface_plane: cell[0],
                        num_borders: 4,
                        ..Facet::default()
                    };
                    facet.border_planes[0] = borders[EN_TOP];
                    facet.border_no_adjust[0] = no_adjust[EN_TOP];
                    facet.border_planes[1] = borders[EN_RIGHT];
                    facet.border_no_adjust[1] = no_adjust[EN_RIGHT];
                    facet.border_planes[2] = borders[EN_BOTTOM];
                    facet.border_no_adjust[2] = no_adjust[EN_BOTTOM];
                    facet.border_planes[3] = borders[EN_LEFT];
                    facet.border_no_adjust[3] = no_adjust[EN_LEFT];
                    builder.finalize_facet(&mut facet, grid, i, j, -1)?;
                } else {
                    let mut facet = Facet {
                        surface_plane: cell[0],
                        num_borders: 3,
                        ..Facet::default()
                    };
                    facet.border_planes[0] = borders[EN_TOP];
                    facet.border_no_adjust[0] = no_adjust[EN_TOP];
                    facet.border_planes[1] = borders[EN_RIGHT];
                    facet.border_no_adjust[1] = no_adjust[EN_RIGHT];
                    facet.border_planes[2] = cell[1];
                    if facet.border_planes[2] == -1 {
                        facet.border_planes[2] = borders[EN_BOTTOM];
                        if facet.border_planes[2] == -1 {
                            facet.border_planes[2] =
                                builder.edge_plane_num(grid, &grid_planes, i, j, 4)?;
                        }
                    }
                    builder.finalize_facet(&mut facet, grid, i, j, 0)?;

                    if builder.facets.len() >= MAX_FACETS {
                        return None;
                    }
                    let mut facet = Facet {
                        surface_plane: cell[1],
                        num_borders: 3,
                        ..Facet::default()
                    };
                    facet.border_planes[0] = borders[EN_BOTTOM];
                    facet.border_no_adjust[0] = no_adjust[EN_BOTTOM];
                    facet.border_planes[1] = borders[EN_LEFT];
                    facet.border_no_adjust[1] = no_adjust[EN_LEFT];
                    facet.border_planes[2] = cell[0];
                    if facet.border_planes[2] == -1 {
                        facet.border_planes[2] = borders[EN_TOP];
                        if facet.border_planes[2] == -1 {
                            facet.border_planes[2] =
                                builder.edge_plane_num(grid, &grid_planes, i, j, 5)?;
                        }
                    }
                    builder.finalize_facet(&mut facet, grid, i, j, 1)?;
                }
            }
        }
        Some(builder)
    }
}

fn grid_plane_for(grid_planes: &[[i32; 2]], grid: &Grid, i: usize, j: usize, tri: usize) -> i32 {
    let Some(entry) = grid_planes.get(i * grid.height + j) else {
        return -1;
    };
    let p = entry[tri];
    if p != -1 {
        return p;
    }
    let p = entry[1 - tri];
    if p != -1 {
        return p;
    }
    -1
}

fn point_on_plane_side(point: [f32; 3], plane_num: i32, planes: &[PatchPlane]) -> i32 {
    if plane_num == -1 {
        return SIDE_ON;
    }
    let Ok(index) = usize::try_from(plane_num) else {
        return SIDE_ON;
    };
    let Some(patch_plane) = planes.get(index) else {
        return SIDE_ON;
    };
    let plane = patch_plane.plane;
    let normal = [plane[0], plane[1], plane[2]];
    let d = dot_product(&point, &normal) - plane[3];
    if d > PLANE_TRI_EPSILON {
        return SIDE_FRONT;
    }
    if d < -PLANE_TRI_EPSILON {
        return SIDE_BACK;
    }
    SIDE_ON
}

/// Build the collision representation for a quadratic Bezier patch.
///
/// `points` is packed as concatenated rows of `width` points (`height` rows),
/// matching `CM_GeneratePatchCollide`. Returns `None` for invalid dimensions,
/// even sizes, too few points, degenerate grids, or collision data exceeding
/// the hard C limits.
#[must_use]
pub fn generate_patch_collide(
    width: usize,
    height: usize,
    points: &[[f32; 3]],
) -> Option<PatchCollision> {
    if width <= 2 || height <= 2 || width > MAX_GRID_SIZE || height > MAX_GRID_SIZE {
        return None;
    }
    if width.is_multiple_of(2) || height.is_multiple_of(2) {
        return None;
    }
    let needed = width.checked_mul(height)?;
    if points.len() < needed {
        return None;
    }

    let mut grid = Grid::from_source(width, height, points);
    grid.set_grid_wrap_width();
    grid.subdivide_grid_columns();
    grid.remove_degenerate_columns();

    grid.transpose();
    grid.set_grid_wrap_width();
    grid.subdivide_grid_columns();
    grid.remove_degenerate_columns();

    if grid.width < 2
        || grid.height < 2
        || grid.width > MAX_GRID_SIZE
        || grid.height > MAX_GRID_SIZE
    {
        return None;
    }

    let mut mins = [CLEAR_BOUND; 3];
    let mut maxs = [-CLEAR_BOUND; 3];
    for point in &grid.points {
        for axis in 0..3 {
            if point[axis] < mins[axis] {
                mins[axis] = point[axis];
            }
            if point[axis] > maxs[axis] {
                maxs[axis] = point[axis];
            }
        }
    }
    for axis in 0..3 {
        mins[axis] -= 1.0;
        maxs[axis] += 1.0;
    }

    let builder = PatchBuilder::collide_from_grid(&grid)?;
    if builder.facets.is_empty() {
        return None;
    }

    Some(PatchCollision {
        bounds: [mins, maxs],
        planes: builder.planes,
        facets: builder.facets,
    })
}

fn patch_bounds_for_context(ctx: &PatchTraceContext) -> [[f32; 3]; 2] {
    let mut bounds = [[0.0_f32; 3]; 2];
    if ctx.sphere.use_capsule {
        for axis in 0..3 {
            let extent = ctx.sphere.offset[axis].abs() + ctx.sphere.radius;
            if ctx.start[axis] < ctx.end[axis] {
                bounds[0][axis] = ctx.start[axis] - extent;
                bounds[1][axis] = ctx.end[axis] + extent;
            } else {
                bounds[0][axis] = ctx.end[axis] - extent;
                bounds[1][axis] = ctx.start[axis] + extent;
            }
        }
    } else {
        for axis in 0..3 {
            if ctx.start[axis] < ctx.end[axis] {
                bounds[0][axis] = ctx.start[axis] + ctx.size[0][axis];
                bounds[1][axis] = ctx.end[axis] + ctx.size[1][axis];
            } else {
                bounds[0][axis] = ctx.end[axis] + ctx.size[0][axis];
                bounds[1][axis] = ctx.start[axis] + ctx.size[1][axis];
            }
        }
    }
    bounds
}

fn context_offset(ctx: &PatchTraceContext, signbits: i32) -> [f32; 3] {
    usize::try_from(signbits)
        .ok()
        .and_then(|index| ctx.offsets.get(index).copied())
        .unwrap_or_default()
}

fn check_facet_plane(
    plane: [f32; 4],
    start: [f32; 3],
    end: [f32; 3],
    enter_frac: &mut f32,
    leave_frac: &mut f32,
    hit: &mut bool,
) -> bool {
    *hit = false;
    let normal = [plane[0], plane[1], plane[2]];
    let d1 = dot_product(&start, &normal) - plane[3];
    let d2 = dot_product(&end, &normal) - plane[3];

    if d1 > 0.0 && (d2 >= SURFACE_CLIP_EPSILON || d2 >= d1) {
        return false;
    }
    if d1 <= 0.0 && d2 <= 0.0 {
        return true;
    }

    if d1 > d2 {
        let mut f = (d1 - SURFACE_CLIP_EPSILON) / (d1 - d2);
        if f < 0.0 {
            f = 0.0;
        }
        if f > *enter_frac {
            *enter_frac = f;
            *hit = true;
        }
    } else {
        let mut f = (d1 + SURFACE_CLIP_EPSILON) / (d1 - d2);
        if f > 1.0 {
            f = 1.0;
        }
        if f < *leave_frac {
            *leave_frac = f;
        }
    }
    true
}

#[expect(
    clippy::float_cmp,
    reason = "C compares d1 and d2 exactly when testing parallel point rays"
)]
fn trace_point_through_patch_collide(
    trace: &mut TraceResult,
    ctx: &PatchTraceContext,
    pc: &PatchCollision,
) {
    if !ctx.is_point {
        return;
    }
    let num_planes = pc.planes.len();
    let mut front_facing = vec![false; num_planes];
    let mut intersection = vec![0.0_f32; num_planes];
    for (index, patch_plane) in pc.planes.iter().enumerate() {
        let normal = [
            patch_plane.plane[0],
            patch_plane.plane[1],
            patch_plane.plane[2],
        ];
        let offset = dot_product(&context_offset(ctx, patch_plane.signbits), &normal);
        let d1 = dot_product(&ctx.start, &normal) - patch_plane.plane[3] + offset;
        let d2 = dot_product(&ctx.end, &normal) - patch_plane.plane[3] + offset;
        front_facing[index] = d1 > 0.0;
        if d1 == d2 {
            intersection[index] = 99999.0;
        } else {
            let value = d1 / (d1 - d2);
            intersection[index] = if value <= 0.0 { 99999.0 } else { value };
        }
    }

    for facet in &pc.facets {
        let Ok(surface_index) = usize::try_from(facet.surface_plane) else {
            continue;
        };
        let Some(surface_plane) = pc.planes.get(surface_index) else {
            continue;
        };
        if !front_facing[surface_index] {
            continue;
        }
        let intersect = intersection[surface_index];
        if intersect < 0.0 || intersect > trace.fraction {
            continue;
        }
        let num_borders = usize::try_from(facet.num_borders).unwrap_or(0);
        let mut passed = true;
        for j in 0..num_borders.min(MAX_FACET_BORDERS) {
            let Ok(border_index) = usize::try_from(facet.border_planes[j]) else {
                passed = false;
                break;
            };
            if border_index >= num_planes {
                passed = false;
                break;
            }
            if front_facing[border_index] ^ (facet.border_inward[j] != 0) {
                if intersection[border_index] > intersect {
                    passed = false;
                    break;
                }
            } else if intersection[border_index] < intersect {
                passed = false;
                break;
            }
        }
        if !passed {
            continue;
        }

        let normal = [
            surface_plane.plane[0],
            surface_plane.plane[1],
            surface_plane.plane[2],
        ];
        let offset = dot_product(&context_offset(ctx, surface_plane.signbits), &normal);
        let d1 = dot_product(&ctx.start, &normal) - surface_plane.plane[3] + offset;
        let d2 = dot_product(&ctx.end, &normal) - surface_plane.plane[3] + offset;
        let mut fraction = (d1 - SURFACE_CLIP_EPSILON) / (d1 - d2);
        if fraction < 0.0 {
            fraction = 0.0;
        }
        trace.fraction = fraction;
        trace.plane.normal = normal;
        trace.plane.dist = surface_plane.plane[3];
        trace.plane.signbits = u8::try_from(signbits_for_normal(normal)).unwrap_or(0);
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "mirrors CM_TraceThroughPatchCollide in one pass"
)]
fn trace_through_patch_collide(
    trace: &mut TraceResult,
    ctx: &PatchTraceContext,
    pc: &PatchCollision,
) {
    let trace_bounds = patch_bounds_for_context(ctx);
    if !bounds_intersect(trace_bounds[0], trace_bounds[1], pc.bounds[0], pc.bounds[1]) {
        return;
    }
    if ctx.is_point {
        trace_point_through_patch_collide(trace, ctx, pc);
        return;
    }

    for facet in &pc.facets {
        let Ok(surface_index) = usize::try_from(facet.surface_plane) else {
            continue;
        };
        let Some(surface_plane_data) = pc.planes.get(surface_index) else {
            continue;
        };
        let mut enter_frac = -1.0_f32;
        let mut leave_frac = 1.0_f32;
        let mut hitnum = -1_i32;

        let mut plane = surface_plane_data.plane;
        let mut startp;
        let mut endp;
        if ctx.sphere.use_capsule {
            plane[3] += ctx.sphere.radius;
            let normal = [plane[0], plane[1], plane[2]];
            let t = dot_product(&normal, &ctx.sphere.offset);
            if t > 0.0 {
                startp = [
                    ctx.start[0] - ctx.sphere.offset[0],
                    ctx.start[1] - ctx.sphere.offset[1],
                    ctx.start[2] - ctx.sphere.offset[2],
                ];
                endp = [
                    ctx.end[0] - ctx.sphere.offset[0],
                    ctx.end[1] - ctx.sphere.offset[1],
                    ctx.end[2] - ctx.sphere.offset[2],
                ];
            } else {
                startp = [
                    ctx.start[0] + ctx.sphere.offset[0],
                    ctx.start[1] + ctx.sphere.offset[1],
                    ctx.start[2] + ctx.sphere.offset[2],
                ];
                endp = [
                    ctx.end[0] + ctx.sphere.offset[0],
                    ctx.end[1] + ctx.sphere.offset[1],
                    ctx.end[2] + ctx.sphere.offset[2],
                ];
            }
        } else {
            let normal = [plane[0], plane[1], plane[2]];
            let offset = dot_product(&context_offset(ctx, surface_plane_data.signbits), &normal);
            plane[3] -= offset;
            startp = ctx.start;
            endp = ctx.end;
        }

        let mut hit = false;
        if !check_facet_plane(
            plane,
            startp,
            endp,
            &mut enter_frac,
            &mut leave_frac,
            &mut hit,
        ) {
            continue;
        }
        let mut bestplane = if hit { plane } else { [0.0_f32; 4] };

        let num_borders = usize::try_from(facet.num_borders)
            .unwrap_or(0)
            .min(MAX_FACET_BORDERS);
        let mut border_failed = false;
        for j in 0..num_borders {
            let Ok(border_index) = usize::try_from(facet.border_planes[j]) else {
                border_failed = true;
                break;
            };
            let Some(border_plane_data) = pc.planes.get(border_index) else {
                border_failed = true;
                break;
            };
            if facet.border_inward[j] != 0 {
                plane = negate_plane(border_plane_data.plane);
            } else {
                plane = border_plane_data.plane;
            }
            if ctx.sphere.use_capsule {
                plane[3] += ctx.sphere.radius;
                let normal = [plane[0], plane[1], plane[2]];
                let t = dot_product(&normal, &ctx.sphere.offset);
                if t > 0.0 {
                    startp = [
                        ctx.start[0] - ctx.sphere.offset[0],
                        ctx.start[1] - ctx.sphere.offset[1],
                        ctx.start[2] - ctx.sphere.offset[2],
                    ];
                    endp = [
                        ctx.end[0] - ctx.sphere.offset[0],
                        ctx.end[1] - ctx.sphere.offset[1],
                        ctx.end[2] - ctx.sphere.offset[2],
                    ];
                } else {
                    startp = [
                        ctx.start[0] + ctx.sphere.offset[0],
                        ctx.start[1] + ctx.sphere.offset[1],
                        ctx.start[2] + ctx.sphere.offset[2],
                    ];
                    endp = [
                        ctx.end[0] + ctx.sphere.offset[0],
                        ctx.end[1] + ctx.sphere.offset[1],
                        ctx.end[2] + ctx.sphere.offset[2],
                    ];
                }
            } else {
                let normal = [plane[0], plane[1], plane[2]];
                let offset = dot_product(&context_offset(ctx, border_plane_data.signbits), &normal);
                plane[3] += offset.abs();
                startp = ctx.start;
                endp = ctx.end;
            }
            if !check_facet_plane(
                plane,
                startp,
                endp,
                &mut enter_frac,
                &mut leave_frac,
                &mut hit,
            ) {
                border_failed = true;
                break;
            }
            if hit {
                hitnum = i32::try_from(j).unwrap_or(i32::MAX);
                bestplane = plane;
            }
        }
        if border_failed {
            continue;
        }
        if hitnum == facet.num_borders - 1 {
            continue;
        }
        if enter_frac < leave_frac && enter_frac >= 0.0 && enter_frac < trace.fraction {
            trace.fraction = enter_frac;
            trace.plane.normal = [bestplane[0], bestplane[1], bestplane[2]];
            trace.plane.dist = bestplane[3];
            trace.plane.signbits =
                u8::try_from(signbits_for_normal(trace.plane.normal)).unwrap_or(0);
        }
    }
}

/// Trace the given context through a patch collision, updating
/// `fraction`/`plane` like `CM_TraceThroughPatchCollide` and applying the
/// patch's `contents`/`surface_flags` when a closer hit is found (mirroring
/// `CM_TraceThroughPatch`). `startsolid`/`allsolid` are left unchanged because
/// patch collision traces in C do not set them.
pub fn trace_patch_collide(trace: &mut TraceResult, ctx: &PatchTraceContext, pc: &PatchCollision) {
    let old_fraction = trace.fraction;
    trace_through_patch_collide(trace, ctx, pc);
    if trace.fraction < old_fraction {
        trace.surface_flags = ctx.surface_flags;
        trace.contents = ctx.contents;
    }
}

/// Test whether a box/capsule context is inside a patch facet
/// (`CM_PositionTestInPatchCollide`). Point contexts always return `false`.
#[must_use]
pub fn position_test_patch_collide(ctx: &PatchTraceContext, pc: &PatchCollision) -> bool {
    if ctx.is_point {
        return false;
    }
    for facet in &pc.facets {
        let Ok(surface_index) = usize::try_from(facet.surface_plane) else {
            continue;
        };
        let Some(surface_plane_data) = pc.planes.get(surface_index) else {
            continue;
        };
        let mut plane = surface_plane_data.plane;
        let mut startp;
        if ctx.sphere.use_capsule {
            plane[3] += ctx.sphere.radius;
            let normal = [plane[0], plane[1], plane[2]];
            let t = dot_product(&normal, &ctx.sphere.offset);
            if t > 0.0 {
                startp = [
                    ctx.start[0] - ctx.sphere.offset[0],
                    ctx.start[1] - ctx.sphere.offset[1],
                    ctx.start[2] - ctx.sphere.offset[2],
                ];
            } else {
                startp = [
                    ctx.start[0] + ctx.sphere.offset[0],
                    ctx.start[1] + ctx.sphere.offset[1],
                    ctx.start[2] + ctx.sphere.offset[2],
                ];
            }
        } else {
            let normal = [plane[0], plane[1], plane[2]];
            let offset = dot_product(&context_offset(ctx, surface_plane_data.signbits), &normal);
            plane[3] -= offset;
            startp = ctx.start;
        }
        let normal = [plane[0], plane[1], plane[2]];
        if dot_product(&normal, &startp) - plane[3] > 0.0 {
            continue;
        }

        let num_borders = usize::try_from(facet.num_borders)
            .unwrap_or(0)
            .min(MAX_FACET_BORDERS);
        let mut inside = true;
        for j in 0..num_borders {
            let Ok(border_index) = usize::try_from(facet.border_planes[j]) else {
                inside = false;
                break;
            };
            let Some(border_plane_data) = pc.planes.get(border_index) else {
                inside = false;
                break;
            };
            if facet.border_inward[j] != 0 {
                plane = negate_plane(border_plane_data.plane);
            } else {
                plane = border_plane_data.plane;
            }
            if ctx.sphere.use_capsule {
                plane[3] += ctx.sphere.radius;
                let normal = [plane[0], plane[1], plane[2]];
                let t = dot_product(&normal, &ctx.sphere.offset);
                if t > 0.0 {
                    startp = [
                        ctx.start[0] - ctx.sphere.offset[0],
                        ctx.start[1] - ctx.sphere.offset[1],
                        ctx.start[2] - ctx.sphere.offset[2],
                    ];
                } else {
                    startp = [
                        ctx.start[0] + ctx.sphere.offset[0],
                        ctx.start[1] + ctx.sphere.offset[1],
                        ctx.start[2] + ctx.sphere.offset[2],
                    ];
                }
            } else {
                let normal = [plane[0], plane[1], plane[2]];
                let offset = dot_product(&context_offset(ctx, border_plane_data.signbits), &normal);
                plane[3] += offset.abs();
                startp = ctx.start;
            }
            let normal = [plane[0], plane[1], plane[2]];
            if dot_product(&normal, &startp) - plane[3] > 0.0 {
                inside = false;
                break;
            }
        }
        if inside {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cm_load::CONTENTS_SOLID;

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1.0e-3, "{a} != {b}");
    }

    fn flat_patch_points() -> Vec<[f32; 3]> {
        let mut points = Vec::new();
        for row in [-16.0_f32, 0.0, 16.0] {
            for col in [-16.0_f32, 0.0, 16.0] {
                points.push([col, row, 0.0]);
            }
        }
        points
    }

    fn dome_patch_points() -> Vec<[f32; 3]> {
        let mut points = Vec::new();
        for row in [-32.0_f32, 0.0, 32.0] {
            for col in [-32.0_f32, 0.0, 32.0] {
                let height = if col == 0.0 && row == 0.0 {
                    80.0
                } else if col == 0.0 || row == 0.0 {
                    24.0
                } else {
                    0.0
                };
                points.push([col, row, height]);
            }
        }
        points
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "test helper mirrors the trace work point flag"
    )]
    fn test_context(start: [f32; 3], end: [f32; 3], is_point: bool) -> PatchTraceContext {
        PatchTraceContext {
            start,
            end,
            size: [[0.0; 3]; 2],
            offsets: [[0.0; 3]; 8],
            extents: [0.0; 3],
            sphere: Sphere::default(),
            is_point,
            contents: CONTENTS_SOLID,
            surface_flags: 0x55,
        }
    }

    fn box_offsets(extent: f32) -> [[f32; 3]; 8] {
        let mut offsets = [[0.0_f32; 3]; 8];
        for (signbits, offset) in offsets.iter_mut().enumerate() {
            for (axis, component) in offset.iter_mut().enumerate() {
                let bit = 1_usize << axis;
                *component = if signbits & bit == 0 { -extent } else { extent };
            }
        }
        offsets
    }

    #[test]
    fn flat_patch_generates_collision() {
        let points = flat_patch_points();
        let patch = generate_patch_collide(3, 3, &points).expect("flat patch collide");
        assert!(!patch.facets.is_empty(), "flat patch should have facets");
        assert!(!patch.planes.is_empty(), "flat patch should have planes");
        assert_eq!(patch.bounds[0][0], -17.0, "flat bounds min x");
        assert_eq!(patch.bounds[1][0], 17.0, "flat bounds max x");
        assert_eq!(patch.bounds[0][1], -17.0, "flat bounds min y");
        assert_eq!(patch.bounds[1][1], 17.0, "flat bounds max y");
        assert_eq!(patch.bounds[0][2], -1.0, "flat bounds min z");
        assert_eq!(patch.bounds[1][2], 1.0, "flat bounds max z");
        for plane in &patch.planes {
            assert!(
                plane.plane.iter().all(|value| value.is_finite()),
                "plane values finite"
            );
            let len_sq = plane.plane[0] * plane.plane[0]
                + plane.plane[1] * plane.plane[1]
                + plane.plane[2] * plane.plane[2];
            assert!(
                (len_sq - 1.0).abs() < 0.05,
                "plane normal unit length {len_sq}"
            );
        }
        for facet in &patch.facets {
            assert!(facet.num_borders >= 3, "facet has borders");
            assert!(
                usize::try_from(facet.surface_plane).is_ok_and(|index| index < patch.planes.len()),
                "surface plane index valid"
            );
        }
    }

    #[test]
    fn invalid_and_degenerate_patches_return_none() {
        let points = flat_patch_points();
        assert!(
            generate_patch_collide(2, 3, &points).is_none(),
            "width too small"
        );
        assert!(
            generate_patch_collide(3, 2, &points).is_none(),
            "height too small"
        );
        assert!(
            generate_patch_collide(4, 3, &points).is_none(),
            "even width"
        );
        assert!(
            generate_patch_collide(MAX_GRID_SIZE + 1, 3, &points).is_none(),
            "width over max grid"
        );
        assert!(
            generate_patch_collide(3, 3, &points[..8]).is_none(),
            "too few points"
        );
        let degenerate = vec![[5.0_f32, 6.0, 7.0]; 9];
        assert!(
            generate_patch_collide(3, 3, &degenerate).is_none(),
            "degenerate patch"
        );
    }

    #[test]
    fn curved_patch_generates_bounds_and_traces() {
        let points = dome_patch_points();
        let patch = generate_patch_collide(3, 3, &points).expect("dome patch collide");
        assert!(!patch.facets.is_empty(), "dome facets");
        assert!(!patch.planes.is_empty(), "dome planes");
        assert!(
            patch.facets.len() > 1,
            "dome subdivides into multiple facets"
        );
        for axis in 0..3 {
            assert!(
                patch.bounds[0][axis] <= patch.bounds[1][axis],
                "dome bounds ordered axis {axis}"
            );
            assert!(
                patch.bounds[0][axis].is_finite() && patch.bounds[1][axis].is_finite(),
                "dome bounds finite"
            );
        }
        // The corner control points are on the surface; bounds are expanded by 1.
        assert!(
            patch.bounds[0][0] <= -33.0 && patch.bounds[1][0] >= 33.0,
            "dome x bounds"
        );
        assert!(
            patch.bounds[0][1] <= -33.0 && patch.bounds[1][1] >= 33.0,
            "dome y bounds"
        );
        assert!(patch.bounds[0][2] <= -1.0, "dome lower z bound");
        assert!(patch.bounds[1][2] > 1.0, "dome upper z bound");

        let ctx = test_context([8.0, 8.0, 100.0], [8.0, 8.0, -100.0], true);
        let mut trace = TraceResult::default();
        trace_patch_collide(&mut trace, &ctx, &patch);
        assert!(trace.fraction < 1.0, "point trace should hit dome");
        assert!(trace.fraction >= 0.0, "point trace fraction non-negative");
        assert!(
            trace.plane.normal[2] > 0.5,
            "dome hit normal z {}",
            trace.plane.normal[2]
        );
        assert_eq!(trace.contents, CONTENTS_SOLID, "dome contents");
        assert_eq!(trace.surface_flags, 0x55, "dome surface flags");
        let normal_len = trace.plane.normal[0] * trace.plane.normal[0]
            + trace.plane.normal[1] * trace.plane.normal[1]
            + trace.plane.normal[2] * trace.plane.normal[2];
        assert!(
            (normal_len - 1.0).abs() < 0.05,
            "dome hit normal unit length {normal_len}"
        );

        let mut box_ctx = test_context([8.0, 8.0, 100.0], [8.0, 8.0, -100.0], false);
        box_ctx.size = [[-2.0, -2.0, -2.0], [2.0, 2.0, 2.0]];
        box_ctx.extents = [2.0, 2.0, 2.0];
        box_ctx.offsets = box_offsets(2.0);
        let mut box_trace = TraceResult::default();
        trace_patch_collide(&mut box_trace, &box_ctx, &patch);
        assert!(
            box_trace.fraction >= 0.0 && box_trace.fraction <= 1.0,
            "box trace fraction {}",
            box_trace.fraction
        );
        assert!(box_trace.fraction < 1.0, "box trace should hit dome");
        assert!(
            box_trace.plane.normal[2] > 0.25,
            "box hit normal z {}",
            box_trace.plane.normal[2]
        );
    }

    #[test]
    fn flat_patch_position_test_and_miss() {
        let points = flat_patch_points();
        let patch = generate_patch_collide(3, 3, &points).expect("flat patch collide");
        assert!(
            !position_test_patch_collide(&test_context([0.0; 3], [0.0; 3], true), &patch),
            "point position test always false"
        );

        let mut touching = test_context([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], false);
        touching.size = [[-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]];
        touching.extents = [1.0; 3];
        touching.offsets = box_offsets(1.0);
        assert!(
            position_test_patch_collide(&touching, &patch),
            "box touching flat patch intersects facet"
        );

        let mut below = touching;
        below.start = [0.0, 0.0, -10.0];
        below.end = [0.0, 0.0, -10.0];
        assert!(
            !position_test_patch_collide(&below, &patch),
            "box below flat patch is outside facet"
        );

        let mut above = touching;
        above.start = [0.0, 0.0, 10.0];
        above.end = [0.0, 0.0, 10.0];
        assert!(
            !position_test_patch_collide(&above, &patch),
            "box above flat patch is outside facet"
        );

        let mut miss = TraceResult::default();
        let miss_ctx = test_context([100.0, 100.0, 10.0], [100.0, 100.0, -10.0], true);
        trace_patch_collide(&mut miss, &miss_ctx, &patch);
        approx(miss.fraction, 1.0);
    }
}
