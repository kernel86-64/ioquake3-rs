//! Projection and stencil shadow geometry (`tr_shadows.c`).

use ioq3_qcommon::q_math::{cross_product, dot_product, vector_ma, vector_subtract};

/// Directed mesh edge with light-facing flags for its adjacent triangles.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ShadowEdge {
    pub i0: usize,
    pub i1: usize,
    pub facing: [bool; 2],
}

/// Projects entity-local vertices onto the shadow plane along `light_dir`
/// (`RB_ProjectionShadowDeform`).
pub fn projection_shadow_deform(
    xyz: &mut [[f32; 3]],
    light_dir: [f32; 3],
    entity_axis: [[f32; 3]; 3],
    entity_origin: [f32; 3],
    shadow_plane: f32,
) {
    let ground = [entity_axis[0][2], entity_axis[1][2], entity_axis[2][2]];
    let ground_dist = entity_origin[2] - shadow_plane;

    let mut dir = light_dir;
    let mut d = dot_product(&dir, &ground);
    // Don't let the shadows get too long or go negative.
    if d < 0.5 {
        dir = vector_ma(&dir, 0.5 - d, &ground);
        d = dot_product(&dir, &ground);
    }

    let inv_d = if d.abs() > f32::EPSILON { 1.0 / d } else { 0.0 };
    let light = [dir[0] * inv_d, dir[1] * inv_d, dir[2] * inv_d];

    for v in xyz.iter_mut() {
        let h = dot_product(v, &ground) + ground_dist;
        v[0] -= light[0] * h;
        v[1] -= light[1] * h;
        v[2] -= light[2] * h;
    }
}

/// Builds silhouette edges for stencil shadow volume extrusion (`RB_ShadowTessEnd` +
/// `R_RenderShadowEdges`).
///
/// An edge `(i0, i1)` is a silhouette edge if it belongs to a light-facing triangle
/// and has no reverse edge `(i1, i0)` belonging to another light-facing triangle.
pub fn build_shadow_volume_edges(
    verts: &[[f32; 3]],
    indices: &[usize],
    light_dir_local: [f32; 3],
) -> Vec<(usize, usize)> {
    let mut adj: Vec<Vec<(usize, bool)>> = vec![Vec::new(); verts.len()];

    for &[i1, i2, i3] in indices.as_chunks::<3>().0 {
        let (Some(&v1), Some(&v2), Some(&v3)) = (verts.get(i1), verts.get(i2), verts.get(i3))
        else {
            continue;
        };

        let d1 = vector_subtract(&v2, &v1);
        let d2 = vector_subtract(&v3, &v1);
        let normal = cross_product(&d1, &d2);
        let facing = dot_product(&normal, &light_dir_local) > 0.0;

        adj[i1].push((i2, facing));
        adj[i2].push((i3, facing));
        adj[i3].push((i1, facing));
    }

    let mut sil_edges = Vec::new();
    for (i, edges) in adj.iter().enumerate() {
        for &(i2, facing) in edges {
            if !facing {
                continue;
            }
            let has_reverse_facing = adj[i2]
                .iter()
                .any(|&(rev_i, rev_facing)| rev_i == i && rev_facing);
            if !has_reverse_facing {
                sil_edges.push((i, i2));
            }
        }
    }

    sil_edges
}
