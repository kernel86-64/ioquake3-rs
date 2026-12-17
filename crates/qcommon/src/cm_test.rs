//! Leaf/brush listing, transformed contents, PVS and area-portal queries
//! ported from `code/qcommon/cm_test.c`.

use crate::cm_load::{ClipMap, CmError};
use crate::q_math::{CPlane as MathPlane, angle_vectors, box_on_plane_side, dot_product};

/// Result of [`box_leafnums`], mirroring `leafList_t` for leaf storage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeafList {
    /// Collected leaf indexes in traversal order.
    pub leafs: Vec<usize>,
    /// Last non-opaque leaf visited, even if the output was full.
    pub last_leaf: Option<usize>,
    /// Whether more leaves were encountered than the requested capacity.
    pub overflowed: bool,
}

/// Result of [`box_brushes`], mirroring `leafList_t` for brush storage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrushList {
    /// Collected brush indexes in traversal order.
    pub brushes: Vec<usize>,
    /// Whether more brushes were encountered than the requested capacity.
    pub overflowed: bool,
}

#[expect(
    clippy::float_cmp,
    reason = "mirrors C PlaneTypeForNormal exact 1.0 axis test"
)]
fn plane_on_side(mins: [f32; 3], maxs: [f32; 3], normal: [f32; 3], dist: f32, signbits: u8) -> i32 {
    let plane_type = if normal[0] == 1.0 {
        0
    } else if normal[1] == 1.0 {
        1
    } else if normal[2] == 1.0 {
        2
    } else {
        3
    };
    let plane = MathPlane {
        normal,
        dist,
        plane_type,
        signbits,
        pad: [0; 2],
    };
    box_on_plane_side(&mins, &maxs, &plane)
}

fn store_leaf(map: &ClipMap, list: &mut LeafList, maxcount: usize, node: i32) {
    let Some(leaf_num) = leaf_index(node) else {
        return;
    };
    if map
        .leafs
        .get(leaf_num)
        .is_some_and(|leaf| leaf.cluster != -1)
    {
        list.last_leaf = Some(leaf_num);
    }
    if list.leafs.len() >= maxcount {
        list.overflowed = true;
        return;
    }
    list.leafs.push(leaf_num);
}

fn store_brushes(
    map: &ClipMap,
    list: &mut BrushList,
    maxcount: usize,
    mins: [f32; 3],
    maxs: [f32; 3],
    visited: &mut [bool],
    node: i32,
) {
    let Some(leaf_num) = leaf_index(node) else {
        return;
    };
    let Some(leaf) = map.leafs.get(leaf_num) else {
        return;
    };
    let Some(end) = leaf.first_leaf_brush.checked_add(leaf.num_leaf_brushes) else {
        return;
    };
    let Some(entries) = map.leaf_brushes.get(leaf.first_leaf_brush..end) else {
        return;
    };
    for &brush_index in entries {
        let Some(seen) = visited.get_mut(brush_index) else {
            continue;
        };
        if *seen {
            continue;
        }
        *seen = true;
        let Some(brush) = map.brushes.get(brush_index) else {
            continue;
        };
        let separated = (0..3).any(|axis| {
            brush.bounds_min[axis] >= maxs[axis] || brush.bounds_max[axis] <= mins[axis]
        });
        if separated {
            continue;
        }
        if list.brushes.len() >= maxcount {
            list.overflowed = true;
            return;
        }
        list.brushes.push(brush_index);
    }
}

fn leaf_index(node: i32) -> Option<usize> {
    if node >= 0 {
        return None;
    }
    usize::try_from(-1_i64 - i64::from(node)).ok()
}

fn walk_leaves(
    map: &ClipMap,
    leafs: &mut LeafList,
    maxcount: usize,
    mins: [f32; 3],
    maxs: [f32; 3],
) {
    let mut stack = vec![0_i32];
    let guard = map.nodes.len().saturating_add(2);
    let mut steps = 0_usize;
    while let Some(mut num) = stack.pop() {
        loop {
            steps = steps.saturating_add(1);
            if steps > guard {
                return;
            }
            if num < 0 {
                store_leaf(map, leafs, maxcount, num);
                break;
            }
            let Ok(node_index) = usize::try_from(num) else {
                break;
            };
            let Some(node) = map.nodes.get(node_index) else {
                break;
            };
            let Some(plane) = map.planes.get(node.plane_index) else {
                break;
            };
            let side = plane_on_side(mins, maxs, plane.normal, plane.dist, plane.signbits);
            if side == 1 {
                num = node.children[0];
            } else if side == 2 {
                num = node.children[1];
            } else {
                stack.push(node.children[1]);
                num = node.children[0];
            }
        }
    }
}

fn walk_brushes(
    map: &ClipMap,
    list: &mut BrushList,
    maxcount: usize,
    mins: [f32; 3],
    maxs: [f32; 3],
    visited: &mut [bool],
) {
    let mut stack = vec![0_i32];
    let guard = map.nodes.len().saturating_add(2);
    let mut steps = 0_usize;
    while let Some(mut num) = stack.pop() {
        loop {
            steps = steps.saturating_add(1);
            if steps > guard {
                return;
            }
            if num < 0 {
                store_brushes(map, list, maxcount, mins, maxs, visited, num);
                break;
            }
            let Ok(node_index) = usize::try_from(num) else {
                break;
            };
            let Some(node) = map.nodes.get(node_index) else {
                break;
            };
            let Some(plane) = map.planes.get(node.plane_index) else {
                break;
            };
            let side = plane_on_side(mins, maxs, plane.normal, plane.dist, plane.signbits);
            if side == 1 {
                num = node.children[0];
            } else if side == 2 {
                num = node.children[1];
            } else {
                stack.push(node.children[1]);
                num = node.children[0];
            }
        }
    }
}

/// Fill a list of all leafs touched by the box (`CM_BoxLeafnums`).
#[must_use]
pub fn box_leafnums(map: &ClipMap, mins: [f32; 3], maxs: [f32; 3], maxcount: usize) -> LeafList {
    let mut list = LeafList::default();
    if map.nodes.is_empty() {
        return list;
    }
    walk_leaves(map, &mut list, maxcount, mins, maxs);
    list
}

/// Fill a list of all brushes touched by the box (`CM_BoxBrushes`).
#[must_use]
pub fn box_brushes(map: &ClipMap, mins: [f32; 3], maxs: [f32; 3], maxcount: usize) -> BrushList {
    let mut list = BrushList::default();
    if map.nodes.is_empty() {
        return list;
    }
    let mut visited = vec![false; map.brushes.len()];
    walk_brushes(map, &mut list, maxcount, mins, maxs, &mut visited);
    list
}

/// `CM_TransformedPointContents`: transform `point` into model space and query
/// contents.
#[must_use]
pub fn transformed_point_contents(
    map: &ClipMap,
    point: [f32; 3],
    model: usize,
    origin: [f32; 3],
    angles: [f32; 3],
) -> i32 {
    let mut local = [
        point[0] - origin[0],
        point[1] - origin[1],
        point[2] - origin[2],
    ];
    if angles.iter().any(|angle| *angle != 0.0) {
        let (forward, right, up) = angle_vectors(&angles);
        let temp = local;
        local = [
            dot_product(&temp, &forward),
            -dot_product(&temp, &right),
            dot_product(&temp, &up),
        ];
    }
    map.point_contents(local, model)
}

/// `CM_ClusterPVS`: returns the PVS row for `cluster`, or the map visibility
/// base when the cluster is invalid or the map has no visibility data.
#[must_use]
pub fn cluster_pvs(map: &ClipMap, cluster: i32) -> &[u8] {
    if cluster < 0 || !map.vised {
        return &map.visibility;
    }
    usize::try_from(cluster)
        .ok()
        .and_then(|index| map.cluster_pvs(index))
        .unwrap_or(&map.visibility)
}

fn flood_area_recursive(map: &mut ClipMap, area_num: usize, floodnum: i32) -> Result<(), CmError> {
    let area = map
        .areas
        .get(area_num)
        .copied()
        .ok_or_else(|| CmError(format!("FloodArea_r: bad area {area_num}")))?;
    if area.floodvalid == map.floodvalid {
        if area.floodnum == floodnum {
            return Ok(());
        }
        return Err(CmError("FloodArea_r: reflooded".to_owned()));
    }
    if let Some(slot) = map.areas.get_mut(area_num) {
        slot.floodnum = floodnum;
        slot.floodvalid = map.floodvalid;
    }
    let areas = usize::try_from(map.num_areas)
        .map_err(|_e| CmError("FloodArea_r: invalid area count".to_owned()))?;
    let row_start = area_num
        .checked_mul(areas)
        .ok_or_else(|| CmError("FloodArea_r: portal row overflow".to_owned()))?;
    let connections: Vec<usize> = (0..areas)
        .filter(|&other| {
            map.area_portals
                .get(row_start + other)
                .is_some_and(|&value| value > 0)
        })
        .collect();
    for other in connections {
        flood_area_recursive(map, other, floodnum)?;
    }
    Ok(())
}

/// `CM_FloodAreaConnections`: recompute connected components of the area
/// portal graph.
pub fn flood_area_connections(map: &mut ClipMap) {
    map.floodvalid = map.floodvalid.wrapping_add(1);
    let Some(areas) = usize::try_from(map.num_areas).ok() else {
        return;
    };
    let mut floodnum = 0_i32;
    for index in 0..areas {
        let already = map
            .areas
            .get(index)
            .is_some_and(|area| area.floodvalid == map.floodvalid);
        if already {
            continue;
        }
        floodnum = floodnum.wrapping_add(1);
        let _ = flood_area_recursive(map, index, floodnum);
    }
}

/// `CM_AdjustAreaPortalState`: increment/decrement the two-way portal count
/// and re-flood the area graph.
///
/// # Errors
///
/// Returns an error for area numbers outside the map or when decrementing a
/// zero portal reference count.
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the C CM_AdjustAreaPortalState open flag"
)]
pub fn adjust_area_portal_state(
    map: &mut ClipMap,
    area1: i32,
    area2: i32,
    open: bool,
) -> Result<(), CmError> {
    if area1 < 0 || area2 < 0 {
        return Ok(());
    }
    let num = usize::try_from(map.num_areas)
        .map_err(|_e| CmError("CM_ChangeAreaPortalState: invalid area count".to_owned()))?;
    let area_count = map.num_areas;
    if area1 >= area_count || area2 >= area_count {
        return Err(CmError(
            "CM_ChangeAreaPortalState: bad area number".to_owned(),
        ));
    }
    let a1 = usize::try_from(area1)
        .map_err(|_e| CmError("CM_ChangeAreaPortalState: bad area 1".to_owned()))?;
    let a2 = usize::try_from(area2)
        .map_err(|_e| CmError("CM_ChangeAreaPortalState: bad area 2".to_owned()))?;
    let idx12 = a1
        .checked_mul(num)
        .and_then(|base| base.checked_add(a2))
        .ok_or_else(|| CmError("CM_ChangeAreaPortalState: portal index overflow".to_owned()))?;
    let idx21 = a2
        .checked_mul(num)
        .and_then(|base| base.checked_add(a1))
        .ok_or_else(|| CmError("CM_ChangeAreaPortalState: portal index overflow".to_owned()))?;
    let delta = if open { 1_i32 } else { -1_i32 };
    for index in [idx12, idx21] {
        let slot = map
            .area_portals
            .get_mut(index)
            .ok_or_else(|| CmError("CM_ChangeAreaPortalState: portal out of range".to_owned()))?;
        *slot += delta;
    }
    if map.area_portals.get(idx21).is_some_and(|&value| value < 0) {
        return Err(CmError(
            "CM_AdjustAreaPortalState: negative reference count".to_owned(),
        ));
    }
    flood_area_connections(map);
    Ok(())
}

/// `CM_AreasConnected`: whether two areas were flooded into the same
/// connected component.
#[must_use]
pub fn areas_connected(map: &ClipMap, area1: i32, area2: i32) -> bool {
    if area1 < 0 || area2 < 0 {
        return false;
    }
    let Ok(a1) = usize::try_from(area1) else {
        return false;
    };
    let Ok(a2) = usize::try_from(area2) else {
        return false;
    };
    let Some(first) = map.areas.get(a1) else {
        return false;
    };
    let Some(second) = map.areas.get(a2) else {
        return false;
    };
    first.floodnum == second.floodnum
}

/// `CM_WriteAreaBits`: OR the bits of all areas connected to `area` into
/// `buffer`, returning the number of bytes required for all areas. Bytes past
/// the end of `buffer` are skipped.
#[must_use]
pub fn write_area_bits(map: &ClipMap, buffer: &mut [u8], area: i32) -> usize {
    let Ok(num_areas) = usize::try_from(map.num_areas) else {
        return 0;
    };
    let bytes = num_areas.saturating_add(7) / 8;
    if area == -1 {
        if let Some(slice) = buffer.get_mut(..bytes) {
            slice.fill(0xff);
        }
        return bytes;
    }
    let Some(area_index) = usize::try_from(area).ok() else {
        return bytes;
    };
    let Some(source) = map.areas.get(area_index) else {
        return bytes;
    };
    let floodnum = source.floodnum;
    for index in 0..num_areas {
        let connected = map
            .areas
            .get(index)
            .is_some_and(|entry| entry.floodnum == floodnum);
        if connected {
            let byte = index >> 3;
            let bit = index & 7;
            if let Some(slot) = buffer.get_mut(byte) {
                *slot |= 1_u8 << bit;
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::cm_load::ClipMap;
    use crate::pak::{DEFAULT_BASEDIR, PakSet};

    fn q3dm1() -> Option<ClipMap> {
        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping asset test: {DEFAULT_BASEDIR} missing");
            return None;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open baseq3");
        let bytes = paks.load_bsp("q3dm1").expect("read q3dm1");
        Some(ClipMap::load(&bytes).expect("load collision map"))
    }

    #[test]
    fn q3dm1_leaf_and_brush_listing() {
        let Some(map) = q3dm1() else {
            return;
        };
        let spawn = [936.0_f32, 824.0, -16.0];
        let mins = [spawn[0] - 16.0, spawn[1] - 16.0, spawn[2] - 16.0];
        let maxs = [spawn[0] + 16.0, spawn[1] + 16.0, spawn[2] + 16.0];
        let leafs = box_leafnums(&map, mins, maxs, 64);
        assert!(
            !leafs.leafs.is_empty(),
            "spawn box touches at least one leaf"
        );
        assert!(!leafs.overflowed, "64 leaf capacity is enough at spawn");
        assert!(leafs.last_leaf.is_some(), "spawn leaf has a cluster");
        let brushes = box_brushes(&map, [-4096.0; 3], [4096.0; 3], map.brushes.len());
        assert!(!brushes.brushes.is_empty(), "world box touches brushes");
        assert!(
            !brushes.overflowed,
            "full brush capacity is enough for world box"
        );

        let overflow = box_leafnums(&map, [-4096.0; 3], [4096.0; 3], 1);
        assert_eq!(overflow.leafs.len(), 1, "capacity is respected");
        assert!(overflow.overflowed, "world box overflows capacity 1");
    }

    #[test]
    fn q3dm1_transformed_contents_and_pvs() {
        let Some(map) = q3dm1() else {
            return;
        };
        let spawn = [936.0_f32, 824.0, -16.0];
        let direct = map.point_contents(spawn, 0);
        let transformed = transformed_point_contents(&map, spawn, 0, [0.0; 3], [0.0; 3]);
        assert_eq!(
            transformed, direct,
            "identity transform matches point_contents"
        );
        let shifted = transformed_point_contents(
            &map,
            [spawn[0] + 10.0, spawn[1], spawn[2]],
            0,
            [10.0, 0.0, 0.0],
            [0.0; 3],
        );
        assert_eq!(shifted, direct, "origin subtraction shifts back to spawn");

        let pvs = cluster_pvs(&map, 0);
        let expected = usize::try_from(map.cluster_bytes).expect("cluster bytes");
        assert_eq!(pvs.len(), expected.max(1), "cluster 0 PVS row width");
        assert_eq!(
            cluster_pvs(&map, -1),
            map.visibility.as_slice(),
            "invalid cluster returns base visibility"
        );
    }

    #[test]
    fn q3dm1_area_flood_and_bits() {
        let Some(mut map) = q3dm1() else {
            return;
        };
        assert_eq!(map.num_areas, 2, "q3dm1 has two areas");
        assert!(areas_connected(&map, 0, 0), "an area connects to itself");
        assert!(
            !areas_connected(&map, 0, 1),
            "closed portal disconnects areas"
        );

        let mut bits = [0_u8; 1];
        let bytes = write_area_bits(&map, &mut bits, 0);
        assert_eq!(bytes, 1, "two areas fit one byte");
        assert_eq!(bits[0] & 1, 1, "area 0 bit set");
        assert_eq!(bits[0] & 2, 0, "area 1 bit clear while disconnected");

        adjust_area_portal_state(&mut map, 0, 1, true).expect("open portal");
        assert!(areas_connected(&map, 0, 1), "open portal connects areas");
        let mut open_bits = [0_u8; 1];
        let _ = write_area_bits(&map, &mut open_bits, 0);
        assert_eq!(open_bits[0] & 3, 3, "both connected area bits set");

        adjust_area_portal_state(&mut map, 0, 1, false).expect("close portal");
        assert!(
            !areas_connected(&map, 0, 1),
            "closing restores disconnection"
        );
        assert!(
            adjust_area_portal_state(&mut map, 0, 1, false).is_err(),
            "negative refcount rejected"
        );
        assert!(
            adjust_area_portal_state(&mut map, 0, 99, true).is_err(),
            "bad area rejected"
        );
        assert!(
            adjust_area_portal_state(&mut map, -1, 0, true).is_ok(),
            "negative area ignored"
        );

        let mut all = [0_u8; 1];
        let _ = write_area_bits(&map, &mut all, -1);
        assert_eq!(all[0], 0xff, "area -1 sends all bits");
    }
}
