//! Adaptive Bezier patch subdivision (`code/renderergl1/tr_curve.c`).

use ioq3_qcommon::q_math::{
    add_point_to_bounds, clear_bounds, cross_product, dot_product, vector_add, vector_length,
    vector_length_squared, vector_normalize, vector_normalize2, vector_scale, vector_subtract,
};

/// Maximum dimensions of a patch mesh in a BSP file (`MAX_PATCH_SIZE`).
pub const MAX_PATCH_SIZE: usize = 32;

/// Maximum dimensions of a subdivided grid mesh in memory (`MAX_GRID_SIZE`).
pub const MAX_GRID_SIZE: usize = 65;

/// Default curve subdivision error threshold (`r_subdivisions` default).
pub const DEFAULT_SUBDIVISIONS: f32 = 4.0;

/// Default LOD curve error (`r_lodCurveError` default).
pub const DEFAULT_LOD_CURVE_ERROR: f32 = 250.0;

/// BSP/renderer patch vertex (`drawVert_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DrawVert {
    pub xyz: [f32; 3],
    pub st: [f32; 2],
    pub lightmap: [f32; 2],
    pub normal: [f32; 3],
    pub color: [u8; 4],
}

/// Subdivided Bezier grid mesh (`srfGridMesh_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurfaceGridMesh {
    pub width: usize,
    pub height: usize,
    pub verts: Vec<DrawVert>,
    pub width_lod_error: Vec<f32>,
    pub height_lod_error: Vec<f32>,
    pub lod_origin: [f32; 3],
    pub lod_radius: f32,
}

type CtrlGrid = [[DrawVert; MAX_GRID_SIZE]];
type ErrorTable = [[f32; MAX_GRID_SIZE]; 2];

fn lerp_draw_vert(a: &DrawVert, b: &DrawVert) -> DrawVert {
    let mut out = DrawVert::default();
    for i in 0..3 {
        out.xyz[i] = f32::midpoint(a.xyz[i], b.xyz[i]);
    }
    for i in 0..2 {
        out.st[i] = f32::midpoint(a.st[i], b.st[i]);
        out.lightmap[i] = f32::midpoint(a.lightmap[i], b.lightmap[i]);
    }
    for i in 0..4 {
        let sum = u16::midpoint(u16::from(a.color[i]), u16::from(b.color[i]));
        out.color[i] = u8::try_from(sum).unwrap_or(255);
    }
    out
}

fn transpose(width: usize, height: usize, ctrl: &mut CtrlGrid) {
    if width > height {
        for i in 0..height {
            for j in (i + 1)..width {
                if j < height {
                    let temp = ctrl[j][i];
                    ctrl[j][i] = ctrl[i][j];
                    ctrl[i][j] = temp;
                } else {
                    ctrl[j][i] = ctrl[i][j];
                }
            }
        }
    } else {
        for i in 0..width {
            for j in (i + 1)..height {
                if j < width {
                    let temp = ctrl[i][j];
                    ctrl[i][j] = ctrl[j][i];
                    ctrl[j][i] = temp;
                } else {
                    ctrl[i][j] = ctrl[j][i];
                }
            }
        }
    }
}

fn make_mesh_normals(width: usize, height: usize, ctrl: &mut CtrlGrid) {
    const NEIGHBORS: [[i32; 2]; 8] = [
        [0, 1],
        [1, 1],
        [1, 0],
        [1, -1],
        [0, -1],
        [-1, -1],
        [-1, 0],
        [-1, 1],
    ];

    if width == 0 || height == 0 {
        return;
    }

    let wrap_width = (0..height).all(|i| {
        let delta = vector_subtract(&ctrl[i][0].xyz, &ctrl[i][width - 1].xyz);
        vector_length_squared(&delta) <= 1.0
    });

    let wrap_height = (0..width).all(|i| {
        let delta = vector_subtract(&ctrl[0][i].xyz, &ctrl[height - 1][i].xyz);
        vector_length_squared(&delta) <= 1.0
    });

    let w_i32 = i32::try_from(width).unwrap_or(0);
    let h_i32 = i32::try_from(height).unwrap_or(0);

    for i in 0..width {
        for j in 0..height {
            let base = ctrl[j][i].xyz;
            let mut around = [[0.0_f32; 3]; 8];
            let mut good = [false; 8];

            let i_i32 = i32::try_from(i).unwrap_or(0);
            let j_i32 = i32::try_from(j).unwrap_or(0);

            for k in 0..8 {
                for dist in 1..=3_i32 {
                    let mut x = i_i32 + NEIGHBORS[k][0] * dist;
                    let mut y = j_i32 + NEIGHBORS[k][1] * dist;
                    if wrap_width {
                        if x < 0 {
                            x += w_i32 - 1;
                        } else if x >= w_i32 {
                            x += 1 - w_i32;
                        }
                    }
                    if wrap_height {
                        if y < 0 {
                            y += h_i32 - 1;
                        } else if y >= h_i32 {
                            y += 1 - h_i32;
                        }
                    }

                    if x < 0 || x >= w_i32 || y < 0 || y >= h_i32 {
                        break;
                    }
                    let (Ok(ux), Ok(uy)) = (usize::try_from(x), usize::try_from(y)) else {
                        break;
                    };

                    let mut temp = vector_subtract(&ctrl[uy][ux].xyz, &base);
                    if vector_normalize(&mut temp) >= 0.001 {
                        good[k] = true;
                        around[k] = temp;
                        break;
                    }
                }
            }

            let mut sum = [0.0_f32; 3];
            for k in 0..8 {
                let next_k = (k + 1) & 7;
                if !good[k] || !good[next_k] {
                    continue;
                }
                let mut normal = cross_product(&around[next_k], &around[k]);
                if vector_normalize(&mut normal) < 0.001 {
                    continue;
                }
                sum = vector_add(&normal, &sum);
            }
            let (_, normalized) = vector_normalize2(&sum);
            ctrl[j][i].normal = normalized;
        }
    }
}

fn invert_ctrl(width: usize, height: usize, ctrl: &mut CtrlGrid) {
    for row in ctrl.iter_mut().take(height) {
        for j in 0..(width / 2) {
            row.swap(j, width - 1 - j);
        }
    }
}

fn invert_error_table(error_table: &mut ErrorTable, width: usize, height: usize) {
    let copy = *error_table;
    error_table[1][..width].copy_from_slice(&copy[0][..width]);
    for i in 0..height {
        error_table[0][i] = copy[1][height - 1 - i];
    }
}

fn put_points_on_curve(ctrl: &mut CtrlGrid, width: usize, height: usize) {
    for i in 0..width {
        let mut j = 1;
        while j < height {
            if j + 1 < MAX_GRID_SIZE {
                let prev = lerp_draw_vert(&ctrl[j][i], &ctrl[j + 1][i]);
                let next = lerp_draw_vert(&ctrl[j][i], &ctrl[j - 1][i]);
                ctrl[j][i] = lerp_draw_vert(&prev, &next);
            }
            j += 2;
        }
    }

    for row in ctrl.iter_mut().take(height) {
        let mut i = 1;
        while i < width {
            if i + 1 < MAX_GRID_SIZE {
                let prev = lerp_draw_vert(&row[i], &row[i + 1]);
                let next = lerp_draw_vert(&row[i], &row[i - 1]);
                row[i] = lerp_draw_vert(&prev, &next);
            }
            i += 2;
        }
    }
}

fn create_surface_grid_mesh(
    width: usize,
    height: usize,
    ctrl: &CtrlGrid,
    error_table: &ErrorTable,
) -> SurfaceGridMesh {
    let mut verts = Vec::with_capacity(width * height);
    let (mut mins, mut maxs) = clear_bounds();

    for row in ctrl.iter().take(height) {
        for vert in row.iter().take(width) {
            verts.push(*vert);
            add_point_to_bounds(&vert.xyz, &mut mins, &mut maxs);
        }
    }

    let local_origin = vector_scale(&vector_add(&mins, &maxs), 0.5);
    let lod_radius = vector_length(&vector_subtract(&mins, &local_origin));

    SurfaceGridMesh {
        width,
        height,
        verts,
        width_lod_error: error_table[0][..width].to_vec(),
        height_lod_error: error_table[1][..height].to_vec(),
        lod_origin: local_origin,
        lod_radius,
    }
}

/// Subdivide a Bezier patch control grid into a `SurfaceGridMesh` using `DEFAULT_SUBDIVISIONS` (`R_SubdividePatchToGrid`).
#[must_use]
pub fn subdivide_patch_to_grid(
    width: usize,
    height: usize,
    points: &[DrawVert],
) -> SurfaceGridMesh {
    subdivide_patch_to_grid_with_subdivisions(width, height, points, DEFAULT_SUBDIVISIONS)
}

/// Subdivide a Bezier patch control grid into a `SurfaceGridMesh` with an explicit `r_subdivisions` threshold.
#[must_use]
pub fn subdivide_patch_to_grid_with_subdivisions(
    mut width: usize,
    mut height: usize,
    points: &[DrawVert],
    subdivisions: f32,
) -> SurfaceGridMesh {
    if width == 0
        || height == 0
        || width > MAX_PATCH_SIZE
        || height > MAX_PATCH_SIZE
        || points.len() < width * height
    {
        return SurfaceGridMesh::default();
    }

    let mut ctrl = vec![[DrawVert::default(); MAX_GRID_SIZE]; MAX_GRID_SIZE];
    let mut error_table: ErrorTable = [[0.0; MAX_GRID_SIZE]; 2];

    for i in 0..width {
        for j in 0..height {
            ctrl[j][i] = points[j * width + i];
        }
    }

    for error_row in &mut error_table {
        error_row.fill(0.0);

        let mut j = 0_usize;
        while j + 2 < width {
            let mut max_len = 0.0_f32;
            for row in ctrl.iter().take(height) {
                let mut midxyz = [0.0_f32; 3];
                for l in 0..3 {
                    midxyz[l] =
                        (row[j].xyz[l] + row[j + 1].xyz[l] * 2.0 + row[j + 2].xyz[l]) * 0.25;
                }

                let midxyz = vector_subtract(&midxyz, &row[j].xyz);
                let mut dir_vector = vector_subtract(&row[j + 2].xyz, &row[j].xyz);
                let _ = vector_normalize(&mut dir_vector);

                let d = dot_product(&midxyz, &dir_vector);
                let projected = vector_scale(&dir_vector, d);
                let midxyz2 = vector_subtract(&midxyz, &projected);
                let len = vector_length_squared(&midxyz2);
                if len > max_len {
                    max_len = len;
                }
            }

            max_len = max_len.sqrt();

            if max_len < 0.1 {
                error_row[j + 1] = 999.0;
                j += 2;
                continue;
            }

            if width + 2 > MAX_GRID_SIZE || max_len <= subdivisions {
                error_row[j + 1] = 1.0 / max_len;
                j += 2;
                continue;
            }

            error_row[j + 2] = 1.0 / max_len;

            width += 2;
            for row in ctrl.iter_mut().take(height) {
                let prev = lerp_draw_vert(&row[j], &row[j + 1]);
                let next = lerp_draw_vert(&row[j + 1], &row[j + 2]);
                let mid = lerp_draw_vert(&prev, &next);

                for k in ((j + 4)..width).rev() {
                    row[k] = row[k - 2];
                }
                row[j + 1] = prev;
                row[j + 2] = mid;
                row[j + 3] = next;
            }
        }

        transpose(width, height, &mut ctrl);
        std::mem::swap(&mut width, &mut height);
    }

    put_points_on_curve(&mut ctrl, width, height);

    // Cull out any colinear columns or rows (matching C index progression).
    let mut i = 1;
    while i < width.saturating_sub(1) {
        if (error_table[0][i] - 999.0).abs() < f32::EPSILON {
            for j in (i + 1)..width {
                for row in ctrl.iter_mut().take(height) {
                    row[j - 1] = row[j];
                }
                error_table[0][j - 1] = error_table[0][j];
            }
            width -= 1;
        }
        i += 1;
    }

    let mut i = 1;
    while i < height.saturating_sub(1) {
        if (error_table[1][i] - 999.0).abs() < f32::EPSILON {
            for j in (i + 1)..height {
                for k in 0..width {
                    ctrl[j - 1][k] = ctrl[j][k];
                }
                error_table[1][j - 1] = error_table[1][j];
            }
            height -= 1;
        }
        i += 1;
    }

    // Flip for longest tristrips as an optimization.
    if height > width {
        transpose(width, height, &mut ctrl);
        invert_error_table(&mut error_table, width, height);
        std::mem::swap(&mut width, &mut height);
        invert_ctrl(width, height, &mut ctrl);
    }

    make_mesh_normals(width, height, &mut ctrl);
    create_surface_grid_mesh(width, height, &ctrl, &error_table)
}

/// Insert a column into an existing grid mesh for LOD crack stitching (`R_GridInsertColumn`).
#[must_use]
pub fn grid_insert_column(
    grid: &SurfaceGridMesh,
    column: usize,
    row: usize,
    point: [f32; 3],
    lod_error: f32,
) -> Option<SurfaceGridMesh> {
    let width = grid.width + 1;
    if width > MAX_GRID_SIZE || column == 0 || column >= width || grid.height > MAX_GRID_SIZE {
        return None;
    }
    let height = grid.height;
    let mut ctrl = vec![[DrawVert::default(); MAX_GRID_SIZE]; MAX_GRID_SIZE];
    let mut error_table: ErrorTable = [[0.0; MAX_GRID_SIZE]; 2];
    let mut old_width = 0;

    for i in 0..width {
        if i == column {
            for (j, ctrl_row) in ctrl.iter_mut().take(height).enumerate() {
                ctrl_row[i] = lerp_draw_vert(
                    &grid.verts[j * grid.width + i - 1],
                    &grid.verts[j * grid.width + i],
                );
                if j == row {
                    ctrl_row[i].xyz = point;
                }
            }
            error_table[0][i] = lod_error;
            continue;
        }
        error_table[0][i] = grid.width_lod_error[old_width];
        for (j, ctrl_row) in ctrl.iter_mut().take(height).enumerate() {
            ctrl_row[i] = grid.verts[j * grid.width + old_width];
        }
        old_width += 1;
    }
    error_table[1][..height].copy_from_slice(&grid.height_lod_error[..height]);

    make_mesh_normals(width, height, &mut ctrl);
    let mut out = create_surface_grid_mesh(width, height, &ctrl, &error_table);
    out.lod_origin = grid.lod_origin;
    out.lod_radius = grid.lod_radius;
    Some(out)
}

/// Insert a row into an existing grid mesh for LOD crack stitching (`R_GridInsertRow`).
#[must_use]
pub fn grid_insert_row(
    grid: &SurfaceGridMesh,
    row: usize,
    column: usize,
    point: [f32; 3],
    lod_error: f32,
) -> Option<SurfaceGridMesh> {
    let height = grid.height + 1;
    if height > MAX_GRID_SIZE || row == 0 || row >= height || grid.width > MAX_GRID_SIZE {
        return None;
    }
    let width = grid.width;
    let mut ctrl = vec![[DrawVert::default(); MAX_GRID_SIZE]; MAX_GRID_SIZE];
    let mut error_table: ErrorTable = [[0.0; MAX_GRID_SIZE]; 2];
    let mut old_height = 0;

    for (i, ctrl_row) in ctrl.iter_mut().take(height).enumerate() {
        if i == row {
            for (j, cell) in ctrl_row.iter_mut().take(width).enumerate() {
                *cell = lerp_draw_vert(
                    &grid.verts[(i - 1) * grid.width + j],
                    &grid.verts[i * grid.width + j],
                );
                if j == column {
                    cell.xyz = point;
                }
            }
            error_table[1][i] = lod_error;
            continue;
        }
        error_table[1][i] = grid.height_lod_error[old_height];
        ctrl_row[..width]
            .copy_from_slice(&grid.verts[(old_height * width)..(old_height * width + width)]);
        old_height += 1;
    }
    error_table[0][..width].copy_from_slice(&grid.width_lod_error[..width]);

    make_mesh_normals(width, height, &mut ctrl);
    let mut out = create_surface_grid_mesh(width, height, &ctrl, &error_table);
    out.lod_origin = grid.lod_origin;
    out.lod_radius = grid.lod_radius;
    Some(out)
}

/// Compute the allowable curve LOD error from distance, bounding radius, and `r_lodCurveError` (`LodErrorForVolume`).
#[must_use]
pub fn lod_error_for_distance(distance: f32, radius: f32, lod_curve_error: f32) -> f32 {
    if lod_curve_error < 0.0 {
        return 0.0;
    }
    let d = (distance.abs() - radius).max(1.0);
    lod_curve_error / d
}

/// Compute allowable curve LOD error for a grid volume relative to the viewer (`LodErrorForVolume`).
#[must_use]
pub fn lod_error_for_volume(
    lod_origin: [f32; 3],
    lod_radius: f32,
    view_origin: [f32; 3],
    view_forward: [f32; 3],
    lod_curve_error: f32,
) -> f32 {
    let delta = vector_subtract(&lod_origin, &view_origin);
    let distance = dot_product(&delta, &view_forward);
    lod_error_for_distance(distance, lod_radius, lod_curve_error)
}

/// Tessellate a `SurfaceGridMesh` into vertices and triangle indices at the given `lod_error` (`RB_SurfaceGrid`).
#[must_use]
pub fn tessellate_grid_at_lod(grid: &SurfaceGridMesh, lod_error: f32) -> (Vec<DrawVert>, Vec<u32>) {
    if grid.width < 2
        || grid.height < 2
        || grid.verts.len() < grid.width * grid.height
        || grid.width_lod_error.len() < grid.width
        || grid.height_lod_error.len() < grid.height
    {
        return (Vec::new(), Vec::new());
    }

    let mut width_table = Vec::with_capacity(grid.width);
    width_table.push(0);
    for (i, &err) in grid.width_lod_error[..grid.width - 1]
        .iter()
        .enumerate()
        .skip(1)
    {
        if err <= lod_error {
            width_table.push(i);
        }
    }
    width_table.push(grid.width - 1);

    let mut height_table = Vec::with_capacity(grid.height);
    height_table.push(0);
    for (i, &err) in grid.height_lod_error[..grid.height - 1]
        .iter()
        .enumerate()
        .skip(1)
    {
        if err <= lod_error {
            height_table.push(i);
        }
    }
    height_table.push(grid.height - 1);

    let lod_width = width_table.len();
    let lod_height = height_table.len();

    let mut verts = Vec::with_capacity(lod_width * lod_height);
    for &row_idx in &height_table {
        for &col_idx in &width_table {
            verts.push(grid.verts[row_idx * grid.width + col_idx]);
        }
    }

    let mut indices = Vec::with_capacity((lod_width - 1) * (lod_height - 1) * 6);
    for i in 0..(lod_height - 1) {
        for j in 0..(lod_width - 1) {
            let v1 = i * lod_width + j + 1;
            let v2 = v1 - 1;
            let v3 = v2 + lod_width;
            let v4 = v3 + 1;
            if let (Ok(u1), Ok(u2), Ok(u3), Ok(u4)) = (
                u32::try_from(v1),
                u32::try_from(v2),
                u32::try_from(v3),
                u32::try_from(v4),
            ) {
                indices.extend_from_slice(&[u2, u3, u1, u1, u3, u4]);
            }
        }
    }

    (verts, indices)
}
