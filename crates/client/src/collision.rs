//! Thin-client triangle-mesh collision for the window walk slice.
//!
//! The full `qcommon/cm_*` BSP brush collision port will replace this later;
//! this keeps the first playable walking camera moving against map geometry.

use crate::bsp::BspMap;

/// Triangle mesh collider built from the parsed/renderable BSP geometry.
#[derive(Debug)]
pub(crate) struct Collider {
    triangles: Vec<[[f32; 3]; 3]>,
}

impl Collider {
    pub(crate) fn from_map(map: &BspMap) -> Self {
        let vertex_count = map.positions.len() / 3;
        let mut triangles = Vec::new();
        let (triples, _remainder) = map.indices.as_chunks::<3>();
        for tri in triples {
            let Ok(i0) = usize::try_from(tri[0]) else {
                continue;
            };
            let Ok(i1) = usize::try_from(tri[1]) else {
                continue;
            };
            let Ok(i2) = usize::try_from(tri[2]) else {
                continue;
            };
            if i0 >= vertex_count || i1 >= vertex_count || i2 >= vertex_count {
                continue;
            }
            let Some(p0) = vertex_at(&map.positions, i0) else {
                continue;
            };
            let Some(p1) = vertex_at(&map.positions, i1) else {
                continue;
            };
            let Some(p2) = vertex_at(&map.positions, i2) else {
                continue;
            };
            triangles.push([p0, p1, p2]);
        }
        Self { triangles }
    }

    pub(crate) fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    /// Cast a ray; returns the nearest hit distance in `[0, max_dist]`.
    pub(crate) fn ray_cast(&self, origin: &[f32; 3], dir: &[f32; 3], max_dist: f32) -> Option<f32> {
        let mut best = max_dist;
        let mut hit = false;
        for tri in &self.triangles {
            if let Some(t) = ray_triangle(origin, dir, &tri[0], &tri[1], &tri[2])
                && t >= 0.0_f32
                && t < best
            {
                best = t;
                hit = true;
            }
        }
        hit.then_some(best)
    }

    /// Highest floor at or below `start_z` under `(x, y)`.
    pub(crate) fn floor_height(&self, x: f32, y: f32, start_z: f32, max_drop: f32) -> Option<f32> {
        let origin = [x, y, start_z];
        let dir = [0.0_f32, 0.0_f32, -1.0_f32];
        self.ray_cast(&origin, &dir, max_drop).map(|t| start_z - t)
    }
}

fn vertex_at(positions: &[f32], index: usize) -> Option<[f32; 3]> {
    let slice = positions.get(index * 3..index * 3 + 3)?;
    Some([slice[0], slice[1], slice[2]])
}

#[expect(
    clippy::many_single_char_names,
    reason = "Moller-Trumbore ray/triangle math notation (u, v, t, e1, e2, a, b, c)"
)]
fn ray_triangle(
    origin: &[f32; 3],
    dir: &[f32; 3],
    a: &[f32; 3],
    b: &[f32; 3],
    c: &[f32; 3],
) -> Option<f32> {
    let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let pvec = [
        dir[1] * e2[2] - dir[2] * e2[1],
        dir[2] * e2[0] - dir[0] * e2[2],
        dir[0] * e2[1] - dir[1] * e2[0],
    ];
    let det = e1[0] * pvec[0] + e1[1] * pvec[1] + e1[2] * pvec[2];
    if det.abs() < 1.0e-8_f32 {
        return None;
    }
    let inv_det = 1.0_f32 / det;
    let tvec = [origin[0] - a[0], origin[1] - a[1], origin[2] - a[2]];
    let u = (tvec[0] * pvec[0] + tvec[1] * pvec[1] + tvec[2] * pvec[2]) * inv_det;
    if !(0.0_f32..=1.0_f32).contains(&u) {
        return None;
    }
    let qvec = [
        tvec[1] * e1[2] - tvec[2] * e1[1],
        tvec[2] * e1[0] - tvec[0] * e1[2],
        tvec[0] * e1[1] - tvec[1] * e1[0],
    ];
    let v = (dir[0] * qvec[0] + dir[1] * qvec[1] + dir[2] * qvec[2]) * inv_det;
    if v < 0.0_f32 || u + v > 1.0_f32 {
        return None;
    }
    let t = (e2[0] * qvec[0] + e2[1] * qvec[1] + e2[2] * qvec[2]) * inv_det;
    (t >= 0.0_f32).then_some(t)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

    use super::Collider;
    use crate::bsp;

    #[test]
    fn q3dm1_spawns_have_floor_and_remapped_indices() {
        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping q3dm1 collision test: assets directory missing");
            return;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open pak set");
        let bytes = paks.load_bsp("q3dm1").expect("load q3dm1");
        let map = bsp::parse(&bytes).expect("parse q3dm1");
        let collider = Collider::from_map(&map);

        let vertex_count = map.positions.len() / 3;
        assert!(
            map.indices
                .iter()
                .all(|&index| { usize::try_from(index).is_ok_and(|index| index < vertex_count) }),
            "every draw index must address a parsed vertex"
        );
        assert!(
            collider.triangle_count() > 8000,
            "q3dm1 should produce more than 8000 collision triangles, got {}",
            collider.triangle_count()
        );

        let mut spawns: Vec<[f32; 3]> = map
            .entities
            .iter()
            .filter(|entity| entity.classname == "info_player_deathmatch")
            .map(|entity| entity.origin)
            .collect();
        assert!(
            !spawns.is_empty(),
            "q3dm1 should contain info_player_deathmatch entities"
        );
        if let Some(spawn) = map.spawn {
            spawns.push(spawn.origin);
        }

        for origin in spawns {
            let feet = origin[2] - 24.0;
            let Some(floor) = collider.floor_height(origin[0], origin[1], feet + 18.0, 6000.0)
            else {
                panic!(
                    "no floor under q3dm1 spawn at ({:.1}, {:.1}, {:.1})",
                    origin[0], origin[1], origin[2]
                );
            };
            assert!(
                (floor - feet).abs() <= 0.5,
                "q3dm1 spawn at {origin:?} has floor {floor:.3}, expected {feet:.3}"
            );
        }
    }
}
