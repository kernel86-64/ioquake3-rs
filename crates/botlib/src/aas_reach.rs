//! AAS runtime reachability, area predicate, and cluster/portal queries.
//!
//! Ports runtime query routines from `code/botlib/be_aas_reach.c`,
//! `code/botlib/be_aas_cluster.c`, `code/botlib/be_aas_route.c`, and
//! `code/botlib/be_aas_sample.c` onto immutable [`AasWorld`] references.

use std::cmp::Ordering;
use std::collections::{BTreeSet, VecDeque};
use std::fmt;

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::q_math::{
    VEC3_ORIGIN, cross_product, dot_product, vector_add, vector_length, vector_normalize,
    vector_scale, vector_subtract,
};
use ioq3_qcommon::q_shared::Parser;

use crate::aas_data::AasReachability;
use crate::aas_move::{
    AasMoveSettings, GroundState, HitBBox, PredictMovementInput, SE_HITBOUNDINGBOX,
    aas_client_movement_hit_bbox, aas_predict_client_movement_with_clipmap, trace_client_bbox,
};
use crate::aas_world::{
    AREACONTENTS_CLUSTERPORTAL, AasWorld, AreaId, FACE_GROUND, FACE_SOLID, PRESENCE_CROUCH,
    PRESENCE_NORMAL, TRAVEL_ELEVATOR, TRAVEL_FUNCBOB, TRAVELTYPE_MASK,
};

const CROUCH_FALLBACK_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const CROUCH_FALLBACK_MAXS: [f32; 3] = [15.0, 15.0, 8.0];
const JUMPPAD_MAX_FRAMES: i32 = 30;
const JUMPPAD_FRAME_TIME: f32 = 0.1;

/// Best reachable AAS area and resolved goal origin returned by
/// [`aas_best_reachable_area`] (`AAS_BestReachableArea`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReachableArea {
    /// Resolved AAS area identifier.
    pub area: AreaId,
    /// Resolved world-space goal origin (dropped to ground when possible).
    pub goal_origin: [f32; 3],
}

/// Geometry and target position for a `trigger_push` jump pad (`AAS_GetJumpPadInfo` input).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JumpPadTrigger {
    /// World-space minimum bounds of the `trigger_push` brush model.
    pub abs_mins: [f32; 3],
    /// World-space maximum bounds of the `trigger_push` brush model.
    pub abs_maxs: [f32; 3],
    /// World-space origin of the linked target entity.
    pub target_origin: [f32; 3],
}

/// Computed launch trajectory parameters for a jump pad (`AAS_GetJumpPadInfo`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JumpPadInfo {
    /// Starting point for jump-pad trajectory prediction (`areastart`).
    pub area_start: [f32; 3],
    /// World-space minimum bounds of the trigger brush.
    pub abs_mins: [f32; 3],
    /// World-space maximum bounds of the trigger brush.
    pub abs_maxs: [f32; 3],
    /// Initial launch velocity vector computed from trigger center and target height.
    pub velocity: [f32; 3],
}

/// Summary of the two clusters separated by an AAS cluster portal.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PortalClusters {
    /// Portal index (`1..portals.len()`).
    pub portal_num: usize,
    /// AAS area occupied by this portal.
    pub area: AreaId,
    /// Cluster index on the front side of the portal.
    pub front_cluster: i32,
    /// Cluster index on the back side of the portal.
    pub back_cluster: i32,
}

impl PortalClusters {
    /// Return `true` if `cluster` is either the front or back cluster of this portal.
    #[must_use]
    pub const fn connects(self, cluster: i32) -> bool {
        self.front_cluster == cluster || self.back_cluster == cluster
    }

    /// Return the cluster on the opposite side of this portal from `cluster`, if connected.
    #[must_use]
    pub const fn other_cluster(self, cluster: i32) -> Option<i32> {
        if self.front_cluster == cluster {
            Some(self.back_cluster)
        } else if self.back_cluster == cluster {
            Some(self.front_cluster)
        } else {
            None
        }
    }
}

/// Aggregate statistics produced by [`verify_cluster_portal_integrity`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClusterIntegritySummary {
    /// Number of non-dummy clusters (`clusters.len().saturating_sub(1)`).
    pub num_clusters: usize,
    /// Number of non-dummy portals (`portals.len().saturating_sub(1)`).
    pub num_portals: usize,
    /// Number of non-portal areas assigned to a positive cluster.
    pub num_clustered_areas: usize,
    /// Number of areas with `cluster == 0` (unreachable/unassigned).
    pub num_unclustered_areas: usize,
    /// Number of areas assigned to a negative portal reference.
    pub num_portal_areas: usize,
}

/// Structural integrity violation detected by [`verify_cluster_portal_integrity`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClusterIntegrityError {
    /// Portal references a missing or out-of-range front or back cluster (`AAS_TestPortals`).
    PortalInvalidCluster {
        portal_num: usize,
        front_cluster: i32,
        back_cluster: i32,
        num_clusters: usize,
    },
    /// Portal connects a cluster to itself instead of separating two distinct clusters.
    PortalSameCluster { portal_num: usize, cluster: i32 },
    /// Portal references an out-of-range area number.
    PortalInvalidArea { portal_num: usize, area_num: i32 },
    /// Portal's area does not have `area_settings.cluster == -(portal_num)`.
    PortalAreaClusterMismatch {
        portal_num: usize,
        area_num: i32,
        actual_cluster: i32,
    },
    /// Portal's area does not carry `AREACONTENTS_CLUSTERPORTAL`.
    PortalAreaMissingFlag { portal_num: usize, area_num: i32 },
    /// Portal is missing from its front or back cluster's `portal_index` list.
    ClusterMissingPortal {
        cluster_num: usize,
        portal_num: usize,
    },
    /// Cluster `portal_index` lists an invalid or non-adjacent portal.
    ClusterInvalidPortalRef { cluster_num: usize, portal_num: i32 },
    /// Cluster `portal_index` lists the same portal more than once.
    ClusterDuplicatePortal {
        cluster_num: usize,
        portal_num: usize,
    },
    /// Cluster's recorded `num_areas` does not match the actual count of member areas + portals.
    ClusterAreaCountMismatch {
        cluster_num: usize,
        declared: i32,
        actual: usize,
    },
    /// Cluster's recorded `num_reachability_areas` does not match the actual count.
    ClusterReachabilityAreaCountMismatch {
        cluster_num: usize,
        declared: i32,
        actual: usize,
    },
    /// Cluster-local area ordinal is out of range or duplicated inside the cluster.
    ClusterLocalOrdinalInvalid {
        cluster_num: usize,
        area_num: i32,
        ordinal: i32,
        num_areas: i32,
    },
    /// Area has a negative cluster reference that does not match the portal's `area_num`.
    AreaPortalBackrefMismatch {
        area_num: i32,
        cluster: i32,
        portal_area_num: Option<i32>,
    },
    /// Reachability directly links two different positive clusters without passing through a portal.
    CrossClusterReachability {
        from_area: i32,
        from_cluster: i32,
        to_area: i32,
        to_cluster: i32,
    },
}

impl fmt::Display for ClusterIntegrityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PortalInvalidCluster {
                portal_num,
                front_cluster,
                back_cluster,
                num_clusters,
            } => write!(
                f,
                "portal {portal_num} has invalid clusters ({front_cluster}, {back_cluster}) with {num_clusters} clusters"
            ),
            Self::PortalSameCluster {
                portal_num,
                cluster,
            } => write!(
                f,
                "portal {portal_num} connects cluster {cluster} to itself"
            ),
            Self::PortalInvalidArea {
                portal_num,
                area_num,
            } => write!(f, "portal {portal_num} references invalid area {area_num}"),
            Self::PortalAreaClusterMismatch {
                portal_num,
                area_num,
                actual_cluster,
            } => write!(
                f,
                "portal {portal_num} area {area_num} has cluster {actual_cluster}, expected -{portal_num}"
            ),
            Self::PortalAreaMissingFlag {
                portal_num,
                area_num,
            } => write!(
                f,
                "portal {portal_num} area {area_num} is missing AREACONTENTS_CLUSTERPORTAL"
            ),
            Self::ClusterMissingPortal { .. }
            | Self::ClusterInvalidPortalRef { .. }
            | Self::ClusterDuplicatePortal { .. }
            | Self::ClusterAreaCountMismatch { .. }
            | Self::ClusterReachabilityAreaCountMismatch { .. }
            | Self::ClusterLocalOrdinalInvalid { .. }
            | Self::AreaPortalBackrefMismatch { .. }
            | Self::CrossClusterReachability { .. } => self.fmt_cluster_error(f),
        }
    }
}

impl ClusterIntegrityError {
    fn fmt_cluster_error(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClusterMissingPortal {
                cluster_num,
                portal_num,
            } => write!(
                f,
                "cluster {cluster_num} portal_index does not include portal {portal_num}"
            ),
            Self::ClusterInvalidPortalRef {
                cluster_num,
                portal_num,
            } => write!(
                f,
                "cluster {cluster_num} references invalid or unrelated portal {portal_num}"
            ),
            Self::ClusterDuplicatePortal {
                cluster_num,
                portal_num,
            } => write!(
                f,
                "cluster {cluster_num} lists portal {portal_num} more than once"
            ),
            Self::ClusterAreaCountMismatch {
                cluster_num,
                declared,
                actual,
            } => write!(
                f,
                "cluster {cluster_num} declares num_areas={declared}, found {actual}"
            ),
            Self::ClusterReachabilityAreaCountMismatch {
                cluster_num,
                declared,
                actual,
            } => write!(
                f,
                "cluster {cluster_num} declares num_reachability_areas={declared}, found {actual}"
            ),
            Self::ClusterLocalOrdinalInvalid {
                cluster_num,
                area_num,
                ordinal,
                num_areas,
            } => write!(
                f,
                "cluster {cluster_num} area {area_num} has invalid/duplicate cluster_area_num {ordinal} (num_areas={num_areas})"
            ),
            Self::AreaPortalBackrefMismatch {
                area_num,
                cluster,
                portal_area_num,
            } => write!(
                f,
                "area {area_num} references cluster {cluster}, but portal area is {portal_area_num:?}"
            ),
            Self::CrossClusterReachability {
                from_area,
                from_cluster,
                to_area,
                to_cluster,
            } => write!(
                f,
                "reachability from area {from_area} (cluster {from_cluster}) crosses directly into area {to_area} (cluster {to_cluster})"
            ),
            Self::PortalInvalidCluster { .. }
            | Self::PortalSameCluster { .. }
            | Self::PortalInvalidArea { .. }
            | Self::PortalAreaClusterMismatch { .. }
            | Self::PortalAreaMissingFlag { .. } => Ok(()),
        }
    }
}

impl std::error::Error for ClusterIntegrityError {}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C promotes float arithmetic to double for sqrt and rounds the result back to float"
)]
fn f64_to_f32_c(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "matches C AAS_FaceCenter division by face->numedges"
)]
fn usize_to_f32_c(value: usize) -> f32 {
    value as f32
}

// ============================================================================
// Area predicate & metadata queries (`be_aas_reach.c`, `be_aas_sample.c`)
// ============================================================================

/// Return the number of outgoing reachability links from `area` (`AAS_AreaReachability`).
#[must_use]
pub fn aas_area_reachability(world: &AasWorld, area: AreaId) -> usize {
    world.area_reachability_count(area)
}

/// Return `true` if a player can swim in `area` (`AAS_AreaSwim`).
#[must_use]
pub fn aas_area_swim(world: &AasWorld, area: AreaId) -> bool {
    world.area_swim(area)
}

/// Return `true` if `area` is filled with liquid (`AAS_AreaLiquid`).
#[must_use]
pub fn aas_area_liquid(world: &AasWorld, area: AreaId) -> bool {
    world.area_liquid(area)
}

/// Return `true` if `area` contains lava (`AAS_AreaLava`).
#[must_use]
pub fn aas_area_lava(world: &AasWorld, area: AreaId) -> bool {
    world.area_lava(area)
}

/// Return `true` if `area` contains slime (`AAS_AreaSlime`).
#[must_use]
pub fn aas_area_slime(world: &AasWorld, area: AreaId) -> bool {
    world.area_slime(area)
}

/// Return `true` if `area` has one or more ground faces (`AAS_AreaGrounded`).
#[must_use]
pub fn aas_area_grounded(world: &AasWorld, area: AreaId) -> bool {
    world.area_grounded(area)
}

/// Return `true` if a player can only crouch in `area` (`AAS_AreaCrouch`).
#[must_use]
pub fn aas_area_crouch(world: &AasWorld, area: AreaId) -> bool {
    world.area_crouch(area)
}

/// Return `true` if `area` contains ladder faces (`AAS_AreaLadder`).
#[must_use]
pub fn aas_area_ladder(world: &AasWorld, area: AreaId) -> bool {
    world.area_ladder(area)
}

/// Return `true` if `area` is a jump pad (`AAS_AreaJumpPad`).
#[must_use]
pub fn aas_area_jump_pad(world: &AasWorld, area: AreaId) -> bool {
    world.area_jump_pad(area)
}

/// Return `true` if `area` is a teleporter (`AAS_AreaTeleporter`).
#[must_use]
pub fn aas_area_teleporter(world: &AasWorld, area: AreaId) -> bool {
    world.area_teleporter(area)
}

/// Return `true` if `area` is a cluster portal (`AAS_AreaClusterPortal`).
#[must_use]
pub fn aas_area_cluster_portal(world: &AasWorld, area: AreaId) -> bool {
    world.area_cluster_portal(area)
}

/// Return `true` if `area` is marked `AREACONTENTS_DONOTENTER` (`AAS_AreaDoNotEnter`).
#[must_use]
pub fn aas_area_do_not_enter(world: &AasWorld, area: AreaId) -> bool {
    world.area_do_not_enter(area)
}

/// Return the cluster index (positive cluster, negative portal index, or `0`) for `area`
/// (`AAS_AreaCluster`), or `None` if `area` is out of bounds.
#[must_use]
pub fn aas_area_cluster(world: &AasWorld, area: AreaId) -> Option<i32> {
    world.area_cluster(area)
}

/// Return the presence-type bitmask for `area` (`AAS_AreaPresenceType`), or `0` if out of bounds.
#[must_use]
pub fn aas_area_presence_type(world: &AasWorld, area: AreaId) -> i32 {
    world.area_presence_type(area).unwrap_or(0)
}

/// Return the presence-type bitmask at world-space `point` (`AAS_PointPresenceType`).
#[must_use]
pub fn aas_point_presence_type(world: &AasWorld, point: [f32; 3]) -> i32 {
    world.point_presence_type(point)
}

/// Return the `AREACONTENTS_*` bitmask for `area`, or `0` if out of bounds.
#[must_use]
pub fn aas_area_contents(world: &AasWorld, area: AreaId) -> i32 {
    world.area_settings(area).map_or(0, |s| s.contents)
}

/// Return the `AREA_*` flags bitmask for `area`, or `0` if out of bounds.
#[must_use]
pub fn aas_area_flags(world: &AasWorld, area: AreaId) -> i32 {
    world.area_settings(area).map_or(0, |s| s.area_flags)
}

// ============================================================================
// Face & area geometry queries (`be_aas_reach.c`)
// ============================================================================

/// Compute the polygon surface area of `face_num` using cross-product fan triangulation
/// (`AAS_FaceArea`).
///
/// Returns `0.0` for dummy face `0`, out-of-range indices, or faces with fewer than 3 edges.
#[must_use]
pub fn aas_face_area(world: &AasWorld, face_num: usize) -> f32 {
    if face_num == 0 {
        return 0.0;
    }
    let data = world.data();
    let Some(face) = data.faces.get(face_num) else {
        return 0.0;
    };
    let Ok(first) = usize::try_from(face.first_edge) else {
        return 0.0;
    };
    let Ok(count) = usize::try_from(face.num_edges) else {
        return 0.0;
    };
    if count < 3 {
        return 0.0;
    }
    let Some(end) = first.checked_add(count) else {
        return 0.0;
    };
    let Some(edge_refs) = data.edge_index.get(first..end) else {
        return 0.0;
    };

    let first_edge_ref = edge_refs[0];
    let Ok(first_edge_idx) = usize::try_from(first_edge_ref.unsigned_abs()) else {
        return 0.0;
    };
    let Some(first_edge) = data.edges.get(first_edge_idx) else {
        return 0.0;
    };
    let side0 = usize::from(first_edge_ref < 0);
    let Ok(base_idx) = usize::try_from(first_edge.vertices[side0]) else {
        return 0.0;
    };
    let Some(&base_vertex) = data.vertices.get(base_idx) else {
        return 0.0;
    };

    let mut total = 0.0_f32;
    for &edge_ref in &edge_refs[1..count - 1] {
        let Ok(seg_idx) = usize::try_from(edge_ref.unsigned_abs()) else {
            continue;
        };
        let Some(edge) = data.edges.get(seg_idx) else {
            continue;
        };
        let side = usize::from(edge_ref < 0);
        let Ok(v0_idx) = usize::try_from(edge.vertices[side]) else {
            continue;
        };
        let Ok(v1_idx) = usize::try_from(edge.vertices[1 - side]) else {
            continue;
        };
        let (Some(&v0), Some(&v1)) = (data.vertices.get(v0_idx), data.vertices.get(v1_idx)) else {
            continue;
        };
        let d1 = vector_subtract(&v0, &base_vertex);
        let d2 = vector_subtract(&v1, &base_vertex);
        let cross = cross_product(&d1, &d2);
        total += 0.5_f32 * vector_length(&cross);
    }
    total
}

/// Compute the vertex-average center of `face_num` (`AAS_FaceCenter`).
///
/// Returns `None` for dummy face `0`, out-of-range indices, or faces with no edges.
#[must_use]
pub fn aas_face_center(world: &AasWorld, face_num: usize) -> Option<[f32; 3]> {
    if face_num == 0 {
        return None;
    }
    let data = world.data();
    let face = data.faces.get(face_num)?;
    let first = usize::try_from(face.first_edge).ok()?;
    let count = usize::try_from(face.num_edges).ok()?;
    if count == 0 {
        return None;
    }
    let end = first.checked_add(count)?;
    let edge_refs = data.edge_index.get(first..end)?;

    let mut sum = VEC3_ORIGIN;
    for &edge_ref in edge_refs {
        let edge_idx = usize::try_from(edge_ref.unsigned_abs()).ok()?;
        let edge = data.edges.get(edge_idx)?;
        let v0 = data.vertices.get(usize::try_from(edge.vertices[0]).ok()?)?;
        let v1 = data.vertices.get(usize::try_from(edge.vertices[1]).ok()?)?;
        sum = vector_add(&sum, v0);
        sum = vector_add(&sum, v1);
    }
    let scale = 0.5_f32 / usize_to_f32_c(count);
    Some(vector_scale(&sum, scale))
}

/// Compute the total surface area of all `FACE_GROUND` faces in `area`
/// (`AAS_AreaGroundFaceArea`).
#[must_use]
pub fn aas_area_ground_face_area(world: &AasWorld, area: AreaId) -> f32 {
    let Some(area_rec) = world.area(area) else {
        return 0.0;
    };
    let Ok(first) = usize::try_from(area_rec.first_face) else {
        return 0.0;
    };
    let Ok(count) = usize::try_from(area_rec.num_faces) else {
        return 0.0;
    };
    let Some(end) = first.checked_add(count) else {
        return 0.0;
    };
    let data = world.data();
    let Some(face_refs) = data.face_index.get(first..end) else {
        return 0.0;
    };

    let mut total = 0.0_f32;
    for &face_ref in face_refs {
        let Ok(face_idx) = usize::try_from(face_ref.unsigned_abs()) else {
            continue;
        };
        let Some(face) = data.faces.get(face_idx) else {
            continue;
        };
        if (face.face_flags & FACE_GROUND) != 0 {
            total += aas_face_area(world, face_idx);
        }
    }
    total
}

/// Compute the convex polyhedral volume of `area` (`AAS_AreaVolume`).
///
/// Forms tetrahedra from a reference vertex on the first face to every face of the area.
/// Returns `0.0` if the area has no faces or invalid geometry references.
#[must_use]
pub fn aas_area_volume(world: &AasWorld, area: AreaId) -> f32 {
    let Some(area_rec) = world.area(area) else {
        return 0.0;
    };
    let Ok(first_face) = usize::try_from(area_rec.first_face) else {
        return 0.0;
    };
    let Ok(num_faces) = usize::try_from(area_rec.num_faces) else {
        return 0.0;
    };
    if num_faces == 0 {
        return 0.0;
    }
    let Some(end_face) = first_face.checked_add(num_faces) else {
        return 0.0;
    };
    let data = world.data();
    let Some(face_refs) = data.face_index.get(first_face..end_face) else {
        return 0.0;
    };

    let Ok(first_face_idx) = usize::try_from(face_refs[0].unsigned_abs()) else {
        return 0.0;
    };
    let Some(face0) = data.faces.get(first_face_idx) else {
        return 0.0;
    };
    let Ok(first_edge_idx) = usize::try_from(face0.first_edge) else {
        return 0.0;
    };
    let Some(&edge0_ref) = data.edge_index.get(first_edge_idx) else {
        return 0.0;
    };
    let Ok(edge0_idx) = usize::try_from(edge0_ref.unsigned_abs()) else {
        return 0.0;
    };
    let Some(edge0) = data.edges.get(edge0_idx) else {
        return 0.0;
    };
    let Ok(corner_idx) = usize::try_from(edge0.vertices[0]) else {
        return 0.0;
    };
    let Some(&corner) = data.vertices.get(corner_idx) else {
        return 0.0;
    };

    let area_num = area.as_i32();
    let mut volume = 0.0_f32;
    for &face_ref in face_refs {
        let Ok(face_idx) = usize::try_from(face_ref.unsigned_abs()) else {
            continue;
        };
        let Some(face) = data.faces.get(face_idx) else {
            continue;
        };
        let side = i32::from(face.back_area != area_num);
        let plane = usize::try_from(face.plane_num ^ side)
            .ok()
            .and_then(|idx| world.plane(idx))
            .or_else(|| {
                usize::try_from(face.plane_num)
                    .ok()
                    .and_then(|idx| world.plane(idx))
            });
        let Some(plane) = plane else {
            continue;
        };
        let d = -(dot_product(&corner, &plane.normal) - plane.dist);
        let face_area = aas_face_area(world, face_idx);
        volume += d * face_area;
    }
    volume / 3.0_f32
}

// ============================================================================
// Best reachable area & jump-pad area queries (`be_aas_reach.c`)
// ============================================================================

/// Choose the best reachable area from a slice of linked areas (`AAS_BestReachableLinkArea`).
///
/// Prefers the first grounded (`AREA_GROUNDED`) or liquid/swim (`AREA_LIQUID`) area,
/// falling back to the first area in `areas` if none match.
#[must_use]
pub fn aas_best_reachable_link_area(world: &AasWorld, areas: &[AreaId]) -> Option<AreaId> {
    if let Some(&preferred) = areas
        .iter()
        .find(|&&area| aas_area_grounded(world, area) || aas_area_swim(world, area))
    {
        return Some(preferred);
    }
    areas.first().copied()
}

fn link_client_bbox_areas(
    world: &AasWorld,
    abs_mins: [f32; 3],
    abs_maxs: [f32; 3],
    presence_type: i32,
) -> Vec<AreaId> {
    let (bb_mins, bb_maxs) = AasWorld::presence_type_bounding_box(presence_type)
        .unwrap_or((CROUCH_FALLBACK_MINS, CROUCH_FALLBACK_MAXS));
    let expanded_mins = vector_subtract(&abs_mins, &bb_maxs);
    let expanded_maxs = vector_subtract(&abs_maxs, &bb_mins);
    world.bbox_areas(expanded_mins, expanded_maxs, usize::MAX)
}

fn find_nearby_point_area(world: &AasWorld, origin: [f32; 3]) -> Option<(AreaId, [f32; 3])> {
    if let Some(area) = world.point_area_num(origin) {
        return Some((area, origin));
    }
    for i in 0_i16..5 {
        let dz = f32::from(i * 4);
        for j in 0_i16..5 {
            let radius = j * 4;
            for k in -1_i16..=1 {
                let dx = f32::from(radius * k);
                for l in -1_i16..=1 {
                    let candidate = [
                        origin[0] + dx,
                        origin[1] + f32::from(radius * l),
                        origin[2] + dz,
                    ];
                    if let Some(area) = world.point_area_num(candidate) {
                        return Some((area, candidate));
                    }
                }
            }
        }
    }
    None
}

/// Find the best reachable AAS area and resolved goal origin for an entity bounding box
/// at `origin` (`AAS_BestReachableArea`).
///
/// Mirrors ioquake3 `AAS_BestReachableArea`:
/// 1. Probes `origin` directly, then nudges across the 8 surrounding XY directions
///    (plus center) up to +/-16 units horizontally and +16 units vertically.
/// 2. When a point area is found, drops a `PRESENCE_CROUCH` trace 50 units straight down
///    from `start + (0, 0, 0.25)` to settle onto the floor.
/// 3. Falls back to linking `[origin + mins, origin + maxs]` expanded by the crouch
///    bounding box against the AAS BSP tree and selecting via [`aas_best_reachable_link_area`].
#[must_use]
pub fn aas_best_reachable_area(
    world: &AasWorld,
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<ReachableArea> {
    if let Some((area, mut start)) = find_nearby_point_area(world, origin) {
        let end = [start[0], start[1], start[2] - 50.0];
        start[2] += 0.25;
        let trace = trace_client_bbox(world, start, end, PRESENCE_CROUCH, -1);
        if trace.startsolid {
            return Some(ReachableArea {
                area,
                goal_origin: start,
            });
        }
        if let Some(dropped_area) = world.point_area_num(trace.endpos) {
            return Some(ReachableArea {
                area: dropped_area,
                goal_origin: trace.endpos,
            });
        }
    }

    let abs_mins = vector_add(&origin, &mins);
    let abs_maxs = vector_add(&origin, &maxs);
    let areas = link_client_bbox_areas(world, abs_mins, abs_maxs, PRESENCE_CROUCH);
    let area = aas_best_reachable_link_area(world, &areas)?;
    Some(ReachableArea {
        area,
        goal_origin: origin,
    })
}

/// Compute launch start position and velocity for a `trigger_push` jump pad
/// (`AAS_GetJumpPadInfo`).
///
/// Returns `None` if `gravity <= 0.0`, the target is not above the trigger center,
/// or the resulting flight time is zero/non-finite.
#[must_use]
pub fn aas_get_jump_pad_info(
    world: &AasWorld,
    settings: &AasMoveSettings,
    trigger: &JumpPadTrigger,
) -> Option<JumpPadInfo> {
    let center = vector_scale(&vector_add(&trigger.abs_mins, &trigger.abs_maxs), 0.5);
    let test_start = [center[0], center[1], center[2] + 64.0];
    let trace = trace_client_bbox(world, test_start, center, PRESENCE_CROUCH, -1);
    let mut area_start = if trace.startsolid {
        center
    } else {
        trace.endpos
    };
    area_start[2] += 0.125;

    let height = trigger.target_origin[2] - center[2];
    let gravity = settings.phys_gravity;
    if height <= 0.0 || gravity <= 0.0 {
        return None;
    }
    let time = f64_to_f32_c((f64::from(height) / (0.5_f64 * f64::from(gravity))).sqrt());
    if !time.is_finite() || time <= 0.0 {
        return None;
    }

    let mut velocity = vector_subtract(&trigger.target_origin, &center);
    let dist = vector_normalize(&mut velocity);
    let forward = (dist / time) * 1.1_f32;
    velocity = vector_scale(&velocity, forward);
    velocity[2] = time * gravity;

    Some(JumpPadInfo {
        area_start,
        abs_mins: trigger.abs_mins,
        abs_maxs: trigger.abs_maxs,
        velocity,
    })
}

/// Extract all `trigger_push` jump-pad definitions with resolved inline brush bounds and
/// target origins from a loaded [`ClipMap`].
#[must_use]
pub fn extract_jump_pad_triggers(clip_map: &ClipMap) -> Vec<JumpPadTrigger> {
    let entities = parse_bsp_entity_pairs(&clip_map.entity_string);
    let mut triggers = Vec::new();

    for entity in &entities {
        if entity_value(entity, "classname") != Some("trigger_push") {
            continue;
        }
        let Some(target) = entity_value(entity, "target") else {
            continue;
        };
        let model_num = entity_value(entity, "model")
            .and_then(parse_bsp_model_num)
            .unwrap_or(0);
        let Some((abs_mins, abs_maxs)) = clip_map.model_bounds(model_num) else {
            continue;
        };
        let Some(target_origin) = entities
            .iter()
            .find(|candidate| entity_value(candidate, "targetname") == Some(target))
            .and_then(|dest| entity_value(dest, "origin"))
            .and_then(parse_vec3)
        else {
            continue;
        };
        triggers.push(JumpPadTrigger {
            abs_mins,
            abs_maxs,
            target_origin,
        });
    }
    triggers
}

/// Find the best `AREACONTENTS_JUMPPAD` area from which `[origin + mins, origin + maxs]`
/// can be reached, evaluating an explicit slice of [`JumpPadTrigger`] entries
/// (`AAS_BestReachableFromJumpPadArea`).
#[must_use]
pub fn aas_best_reachable_from_jumppad_triggers(
    world: &AasWorld,
    settings: &AasMoveSettings,
    triggers: &[JumpPadTrigger],
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<AreaId> {
    best_reachable_from_jumppad_inner(world, None, settings, triggers, origin, mins, maxs)
}

/// Find the best `AREACONTENTS_JUMPPAD` area from which `[origin + mins, origin + maxs]`
/// can be reached by simulating every `trigger_push` entity in `clip_map`
/// (`AAS_BestReachableFromJumpPadArea`).
#[must_use]
pub fn aas_best_reachable_from_jumppad_area(
    world: &AasWorld,
    clip_map: &ClipMap,
    settings: &AasMoveSettings,
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<AreaId> {
    let triggers = extract_jump_pad_triggers(clip_map);
    best_reachable_from_jumppad_inner(
        world,
        Some(clip_map),
        settings,
        &triggers,
        origin,
        mins,
        maxs,
    )
}

fn best_reachable_from_jumppad_inner(
    world: &AasWorld,
    clip_map: Option<&ClipMap>,
    settings: &AasMoveSettings,
    triggers: &[JumpPadTrigger],
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<AreaId> {
    let bbox_mins = vector_add(&origin, &mins);
    let bbox_maxs = vector_add(&origin, &maxs);

    for trigger in triggers {
        let Some(info) = aas_get_jump_pad_info(world, settings, trigger) else {
            continue;
        };
        let areas = link_client_bbox_areas(world, info.abs_mins, info.abs_maxs, PRESENCE_CROUCH);
        if !areas.iter().any(|&area| aas_area_jump_pad(world, area)) {
            continue;
        }

        let input = PredictMovementInput {
            ent_num: -1,
            origin: info.area_start,
            presence_type: PRESENCE_NORMAL,
            ground: GroundState::Airborne,
            velocity: info.velocity,
            cmd_move: VEC3_ORIGIN,
            cmd_frames: 0,
            max_frames: JUMPPAD_MAX_FRAMES,
            frame_time: JUMPPAD_FRAME_TIME,
            stop_event: SE_HITBOUNDINGBOX,
            stop_area_num: 0,
            hit_bbox: Some(HitBBox {
                mins: bbox_mins,
                maxs: bbox_maxs,
            }),
        };

        let client_move = match clip_map {
            Some(cm) => aas_predict_client_movement_with_clipmap(world, cm, settings, &input),
            None => aas_client_movement_hit_bbox(world, settings, &input, bbox_mins, bbox_maxs),
        };
        let Some(mv) = client_move else {
            continue;
        };
        if mv.frames < JUMPPAD_MAX_FRAMES && (mv.stopevent & SE_HITBOUNDINGBOX) != 0 {
            let mut best_area = None;
            let mut best_volume = 0.0_f32;
            for area in areas {
                if !aas_area_jump_pad(world, area) {
                    continue;
                }
                let volume = aas_area_volume(world, area);
                if best_area.is_none() || volume >= best_volume {
                    best_area = Some(area);
                    best_volume = volume;
                }
            }
            if best_area.is_some() {
                return best_area;
            }
        }
    }
    None
}

// ============================================================================
// Travel flags & reachability record lookups (`be_aas_route.c`)
// ============================================================================

/// Map a reachability `travel_type` (with optional team restriction bits) to `TFL_*` flags
/// (`AAS_TravelFlagForType_inline`).
#[must_use]
pub const fn aas_travel_flag_for_type(travel_type: i32) -> i32 {
    AasWorld::travel_flag_for_type(travel_type)
}

/// Return the [`AasReachability`] record at `num`, or `None` for dummy `0` or out-of-range
/// indices (`AAS_ReachabilityFromNum`).
#[must_use]
pub fn aas_reachability_from_num(world: &AasWorld, num: usize) -> Option<&AasReachability> {
    world.reachability(num)
}

/// Find the next reachability index after `num` that uses BSP inline model `model_num`
/// via `TRAVEL_ELEVATOR` or `TRAVEL_FUNCBOB` (`AAS_NextModelReachability`).
///
/// Pass `num = 0` to begin searching from index `1`. Returns `None` when no further
/// matching reachability exists.
#[must_use]
pub fn aas_next_model_reachability(world: &AasWorld, num: usize, model_num: i32) -> Option<usize> {
    let reachabilities = &world.data().reachability;
    let start = if num == 0 { 1 } else { num.checked_add(1)? };
    if start >= reachabilities.len() {
        return None;
    }
    for (idx, reach) in reachabilities.iter().enumerate().skip(start) {
        let travel_type = reach.travel_type & TRAVELTYPE_MASK;
        if travel_type == TRAVEL_ELEVATOR {
            if reach.face_num == model_num {
                return Some(idx);
            }
        } else if travel_type == TRAVEL_FUNCBOB && (reach.face_num & 0x0000_FFFF) == model_num {
            return Some(idx);
        }
    }
    None
}

// ============================================================================
// Cluster & portal inspection utilities (`be_aas_cluster.c`)
// ============================================================================

/// Return the borrowed slice of portal indices attached to `cluster_num` (`1..clusters.len()`).
///
/// Returns `None` for dummy cluster `0` or out-of-range indices.
#[must_use]
pub fn cluster_portals(world: &AasWorld, cluster_num: usize) -> Option<&[i32]> {
    world.cluster_portals(cluster_num)
}

/// Return the [`AreaId`] of every portal attached to `cluster_num`.
#[must_use]
pub fn cluster_portal_areas(world: &AasWorld, cluster_num: usize) -> Vec<AreaId> {
    let Some(portal_ids) = cluster_portals(world, cluster_num) else {
        return Vec::new();
    };
    let portals = &world.data().portals;
    portal_ids
        .iter()
        .filter_map(|&portal_raw| {
            let idx = usize::try_from(portal_raw).ok()?;
            let portal = portals.get(idx)?;
            world.area_id(portal.area_num)
        })
        .collect()
}

/// Return the [`PortalClusters`] summary for `portal_num` (`1..portals.len()`).
///
/// Returns `None` for dummy portal `0`, out-of-range portal indices, or invalid portal areas.
#[must_use]
pub fn portal_clusters(world: &AasWorld, portal_num: usize) -> Option<PortalClusters> {
    if portal_num == 0 {
        return None;
    }
    let portal = world.data().portals.get(portal_num)?;
    let area = world.area_id(portal.area_num)?;
    Some(PortalClusters {
        portal_num,
        area,
        front_cluster: portal.front_cluster,
        back_cluster: portal.back_cluster,
    })
}

/// Return the [`PortalClusters`] for `area` when `area` is a cluster portal (`cluster < 0`).
#[must_use]
pub fn portal_for_area(world: &AasWorld, area: AreaId) -> Option<PortalClusters> {
    let cluster = world.area_cluster(area)?;
    if cluster >= 0 {
        return None;
    }
    let portal_num = usize::try_from(cluster.unsigned_abs()).ok()?;
    portal_clusters(world, portal_num)
}

/// Return the declared total number of areas (member areas + portals) in `cluster_num`.
///
/// Returns `None` for dummy cluster `0` or out-of-range cluster indices.
#[must_use]
pub fn cluster_area_count(world: &AasWorld, cluster_num: usize) -> Option<usize> {
    if cluster_num == 0 {
        return None;
    }
    let cluster = world.data().clusters.get(cluster_num)?;
    usize::try_from(cluster.num_areas).ok()
}

/// Return the declared number of areas with reachabilities in `cluster_num`.
///
/// Returns `None` for dummy cluster `0` or out-of-range cluster indices.
#[must_use]
pub fn cluster_reachability_area_count(world: &AasWorld, cluster_num: usize) -> Option<usize> {
    if cluster_num == 0 {
        return None;
    }
    let cluster = world.data().clusters.get(cluster_num)?;
    usize::try_from(cluster.num_reachability_areas).ok()
}

/// Return all non-portal areas whose `area_settings.cluster` equals `cluster_num`.
#[must_use]
pub fn cluster_areas(world: &AasWorld, cluster_num: usize) -> Vec<AreaId> {
    if cluster_num == 0 || cluster_num >= world.data().clusters.len() {
        return Vec::new();
    }
    let Ok(target) = i32::try_from(cluster_num) else {
        return Vec::new();
    };
    world
        .data()
        .area_settings
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(idx, settings)| {
            if settings.cluster == target {
                AreaId::from_usize(idx)
            } else {
                None
            }
        })
        .collect()
}

/// Return the sorted, deduplicated list of neighbor cluster indices directly connected
/// to `cluster_num` through one of its portals.
#[must_use]
pub fn connected_clusters(world: &AasWorld, cluster_num: usize) -> Vec<usize> {
    let Ok(cluster_i32) = i32::try_from(cluster_num) else {
        return Vec::new();
    };
    let Some(portal_slice) = cluster_portals(world, cluster_num) else {
        return Vec::new();
    };
    let mut neighbors = BTreeSet::new();
    for &portal_raw in portal_slice {
        let Ok(portal_idx) = usize::try_from(portal_raw) else {
            continue;
        };
        if let Some(pc) = portal_clusters(world, portal_idx)
            && let Some(other) = pc.other_cluster(cluster_i32)
            && let Ok(other_idx) = usize::try_from(other)
            && other_idx != 0
        {
            neighbors.insert(other_idx);
        }
    }
    neighbors.into_iter().collect()
}

/// Return `true` if `goal_cluster` is reachable from `start_cluster` across the
/// cluster-portal adjacency graph.
#[must_use]
pub fn are_clusters_connected(world: &AasWorld, start_cluster: usize, goal_cluster: usize) -> bool {
    let num_clusters = world.data().clusters.len();
    if start_cluster == 0
        || goal_cluster == 0
        || start_cluster >= num_clusters
        || goal_cluster >= num_clusters
    {
        return false;
    }
    if start_cluster == goal_cluster {
        return true;
    }

    let mut visited = vec![false; num_clusters];
    let mut queue = VecDeque::new();
    visited[start_cluster] = true;
    queue.push_back(start_cluster);

    while let Some(current) = queue.pop_front() {
        for next in connected_clusters(world, current) {
            if next == goal_cluster {
                return true;
            }
            if let Some(slot) = visited.get_mut(next)
                && !*slot
            {
                *slot = true;
                queue.push_back(next);
            }
        }
    }
    false
}

/// Return `true` if all areas in `areas` form a single connected component across shared
/// non-solid (`!FACE_SOLID`) faces (`AAS_ConnectedAreas`).
///
/// Returns `false` when `areas` is empty, `true` when `areas.len() == 1`.
#[must_use]
pub fn aas_connected_areas(world: &AasWorld, areas: &[AreaId]) -> bool {
    if areas.is_empty() {
        return false;
    }
    if areas.len() == 1 {
        return true;
    }

    let data = world.data();
    let mut connected = vec![false; areas.len()];
    let mut stack = vec![0_usize];
    connected[0] = true;

    while let Some(cur_pos) = stack.pop() {
        let cur_area = areas[cur_pos];
        let cur_num = cur_area.as_i32();
        let Some(area_rec) = world.area(cur_area) else {
            continue;
        };
        let Ok(first) = usize::try_from(area_rec.first_face) else {
            continue;
        };
        let Ok(count) = usize::try_from(area_rec.num_faces) else {
            continue;
        };
        let Some(end) = first.checked_add(count) else {
            continue;
        };
        let Some(face_refs) = data.face_index.get(first..end) else {
            continue;
        };

        for &face_ref in face_refs {
            let Ok(face_idx) = usize::try_from(face_ref.unsigned_abs()) else {
                continue;
            };
            let Some(face) = data.faces.get(face_idx) else {
                continue;
            };
            if (face.face_flags & FACE_SOLID) != 0 {
                continue;
            }
            let other_num = if face.front_area == cur_num {
                face.back_area
            } else {
                face.front_area
            };
            for (pos, &candidate) in areas.iter().enumerate() {
                if !connected[pos] && candidate.as_i32() == other_num {
                    connected[pos] = true;
                    stack.push(pos);
                }
            }
        }
    }

    connected.into_iter().all(|reached| reached)
}

/// Find all valid AAS areas whose `area_settings.contents` shares at least one bit with
/// `contents_mask`.
#[must_use]
pub fn find_areas_with_contents(world: &AasWorld, contents_mask: i32) -> Vec<AreaId> {
    if contents_mask == 0 {
        return Vec::new();
    }
    world
        .data()
        .area_settings
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(idx, settings)| {
            if (settings.contents & contents_mask) != 0 {
                AreaId::from_usize(idx)
            } else {
                None
            }
        })
        .collect()
}

/// Find all valid AAS areas whose `area_settings.area_flags` shares at least one bit with
/// `flags_mask`.
#[must_use]
pub fn find_areas_with_flags(world: &AasWorld, flags_mask: i32) -> Vec<AreaId> {
    if flags_mask == 0 {
        return Vec::new();
    }
    world
        .data()
        .area_settings
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(idx, settings)| {
            if (settings.area_flags & flags_mask) != 0 {
                AreaId::from_usize(idx)
            } else {
                None
            }
        })
        .collect()
}

/// Verify all cluster-portal invariants across `world` (`AAS_TestPortals`,
/// `AAS_UpdatePortal`, `AAS_NumberClusterAreas`, and `AAS_FloodClusterAreas_r`).
///
/// Checks:
/// - Every portal separates two distinct, valid clusters (`1..clusters.len()`).
/// - Every portal's area carries `AREACONTENTS_CLUSTERPORTAL` and `cluster == -portal_num`.
/// - Cluster `portal_index` slices and portal `(front_cluster, back_cluster)` references
///   agree symmetrically with no duplicates.
/// - Every cluster's `num_areas`, `num_reachability_areas`, and cluster-local
///   `cluster_area_num` ordinals match its member areas and attached portals.
/// - Every area with `cluster < 0` points to a portal whose `area_num` is that area.
/// - No reachability link jumps directly between two different positive clusters.
///
/// # Errors
///
/// Returns every [`ClusterIntegrityError`] detected across the world.
pub fn verify_cluster_portal_integrity(
    world: &AasWorld,
) -> Result<ClusterIntegritySummary, Vec<ClusterIntegrityError>> {
    let data = world.data();
    let num_clusters = data.clusters.len().saturating_sub(1);
    let num_portals = data.portals.len().saturating_sub(1);
    let mut errors = Vec::new();

    verify_portals(world, &mut errors);
    let summary =
        verify_area_cluster_refs_and_reachability(world, num_clusters, num_portals, &mut errors);
    verify_clusters_and_ordinals(world, &mut errors);

    if errors.is_empty() {
        Ok(summary)
    } else {
        Err(errors)
    }
}

fn verify_portals(world: &AasWorld, errors: &mut Vec<ClusterIntegrityError>) {
    let data = world.data();
    let num_clusters = data.clusters.len().saturating_sub(1);

    for (portal_num, portal) in data.portals.iter().enumerate().skip(1) {
        let front_ok =
            usize::try_from(portal.front_cluster).is_ok_and(|c| c >= 1 && c < data.clusters.len());
        let back_ok =
            usize::try_from(portal.back_cluster).is_ok_and(|c| c >= 1 && c < data.clusters.len());
        if !front_ok || !back_ok {
            errors.push(ClusterIntegrityError::PortalInvalidCluster {
                portal_num,
                front_cluster: portal.front_cluster,
                back_cluster: portal.back_cluster,
                num_clusters,
            });
        } else if portal.front_cluster == portal.back_cluster {
            errors.push(ClusterIntegrityError::PortalSameCluster {
                portal_num,
                cluster: portal.front_cluster,
            });
        }

        let Some(area_id) = world.area_id(portal.area_num) else {
            errors.push(ClusterIntegrityError::PortalInvalidArea {
                portal_num,
                area_num: portal.area_num,
            });
            continue;
        };
        if let Some(settings) = world.area_settings(area_id) {
            let expected_cluster = i32::try_from(portal_num).map(i32::wrapping_neg).ok();
            if expected_cluster != Some(settings.cluster) {
                errors.push(ClusterIntegrityError::PortalAreaClusterMismatch {
                    portal_num,
                    area_num: portal.area_num,
                    actual_cluster: settings.cluster,
                });
            }
            if (settings.contents & AREACONTENTS_CLUSTERPORTAL) == 0 {
                errors.push(ClusterIntegrityError::PortalAreaMissingFlag {
                    portal_num,
                    area_num: portal.area_num,
                });
            }
        }

        for side_cluster in [portal.front_cluster, portal.back_cluster] {
            let Ok(cluster_idx) = usize::try_from(side_cluster) else {
                continue;
            };
            if cluster_idx == 0 || cluster_idx >= data.clusters.len() {
                continue;
            }
            let listed = cluster_portals(world, cluster_idx).is_some_and(|slice| {
                slice
                    .iter()
                    .any(|&p| usize::try_from(p).ok() == Some(portal_num))
            });
            if !listed {
                errors.push(ClusterIntegrityError::ClusterMissingPortal {
                    cluster_num: cluster_idx,
                    portal_num,
                });
            }
        }
    }
}

fn verify_area_cluster_refs_and_reachability(
    world: &AasWorld,
    num_clusters: usize,
    num_portals: usize,
    errors: &mut Vec<ClusterIntegrityError>,
) -> ClusterIntegritySummary {
    let data = world.data();
    let mut num_clustered_areas = 0_usize;
    let mut num_unclustered_areas = 0_usize;
    let mut num_portal_areas = 0_usize;

    for (area_idx, settings) in data.area_settings.iter().enumerate().skip(1) {
        let area_num = i32::try_from(area_idx).unwrap_or(0);
        match settings.cluster.cmp(&0) {
            Ordering::Greater => {
                num_clustered_areas += 1;
                if let Some(area_id) = AreaId::from_usize(area_idx) {
                    for reach in world.area_reachabilities(area_id) {
                        if let Some(dest_id) = world.area_id(reach.area_num)
                            && let Some(dest_settings) = world.area_settings(dest_id)
                            && dest_settings.cluster > 0
                            && dest_settings.cluster != settings.cluster
                        {
                            errors.push(ClusterIntegrityError::CrossClusterReachability {
                                from_area: area_num,
                                from_cluster: settings.cluster,
                                to_area: reach.area_num,
                                to_cluster: dest_settings.cluster,
                            });
                        }
                    }
                }
            }
            Ordering::Equal => {
                num_unclustered_areas += 1;
            }
            Ordering::Less => {
                num_portal_areas += 1;
                let portal_area = usize::try_from(settings.cluster.unsigned_abs())
                    .ok()
                    .and_then(|idx| data.portals.get(idx))
                    .map(|portal| portal.area_num);
                if portal_area != Some(area_num) {
                    errors.push(ClusterIntegrityError::AreaPortalBackrefMismatch {
                        area_num,
                        cluster: settings.cluster,
                        portal_area_num: portal_area,
                    });
                }
            }
        }
    }

    ClusterIntegritySummary {
        num_clusters,
        num_portals,
        num_clustered_areas,
        num_unclustered_areas,
        num_portal_areas,
    }
}

struct ClusterCounters {
    member_counts: Vec<usize>,
    reach_counts: Vec<usize>,
    seen_ordinals: Vec<Vec<bool>>,
}

fn tally_cluster_member_areas(
    world: &AasWorld,
    errors: &mut Vec<ClusterIntegrityError>,
) -> ClusterCounters {
    let data = world.data();
    let total_clusters = data.clusters.len();
    let mut member_counts = vec![0_usize; total_clusters];
    let mut reach_counts = vec![0_usize; total_clusters];
    let mut seen_ordinals: Vec<Vec<bool>> = data
        .clusters
        .iter()
        .map(|c| vec![false; usize::try_from(c.num_areas).unwrap_or(0)])
        .collect();

    for (area_idx, settings) in data.area_settings.iter().enumerate().skip(1) {
        if settings.cluster <= 0 {
            continue;
        }
        let Ok(cluster_idx) = usize::try_from(settings.cluster) else {
            continue;
        };
        if cluster_idx >= total_clusters {
            continue;
        }
        member_counts[cluster_idx] += 1;
        if settings.num_reachable_areas > 0 {
            reach_counts[cluster_idx] += 1;
        }
        let area_num = i32::try_from(area_idx).unwrap_or(0);
        record_cluster_ordinal(
            cluster_idx,
            area_num,
            settings.cluster_area_num,
            data.clusters[cluster_idx].num_areas,
            &mut seen_ordinals[cluster_idx],
            errors,
        );
    }

    ClusterCounters {
        member_counts,
        reach_counts,
        seen_ordinals,
    }
}

fn verify_clusters_and_ordinals(world: &AasWorld, errors: &mut Vec<ClusterIntegrityError>) {
    let data = world.data();
    let mut counters = tally_cluster_member_areas(world, errors);

    for (cluster_idx, cluster) in data.clusters.iter().enumerate().skip(1) {
        let cluster_i32 = i32::try_from(cluster_idx).unwrap_or(0);
        let portal_slice = cluster_portals(world, cluster_idx).unwrap_or(&[]);
        let mut seen_portals = BTreeSet::new();

        for &portal_raw in portal_slice {
            let Ok(portal_idx) = usize::try_from(portal_raw) else {
                errors.push(ClusterIntegrityError::ClusterInvalidPortalRef {
                    cluster_num: cluster_idx,
                    portal_num: portal_raw,
                });
                continue;
            };
            let Some(portal) = data.portals.get(portal_idx) else {
                errors.push(ClusterIntegrityError::ClusterInvalidPortalRef {
                    cluster_num: cluster_idx,
                    portal_num: portal_raw,
                });
                continue;
            };
            if portal_idx == 0
                || (portal.front_cluster != cluster_i32 && portal.back_cluster != cluster_i32)
            {
                errors.push(ClusterIntegrityError::ClusterInvalidPortalRef {
                    cluster_num: cluster_idx,
                    portal_num: portal_raw,
                });
                continue;
            }
            if !seen_portals.insert(portal_idx) {
                errors.push(ClusterIntegrityError::ClusterDuplicatePortal {
                    cluster_num: cluster_idx,
                    portal_num: portal_idx,
                });
                continue;
            }

            counters.member_counts[cluster_idx] += 1;
            if let Some(area_id) = world.area_id(portal.area_num)
                && aas_area_reachability(world, area_id) > 0
            {
                counters.reach_counts[cluster_idx] += 1;
            }

            let side = usize::from(portal.front_cluster != cluster_i32);
            record_cluster_ordinal(
                cluster_idx,
                portal.area_num,
                portal.cluster_area_num[side],
                cluster.num_areas,
                &mut counters.seen_ordinals[cluster_idx],
                errors,
            );
        }

        if usize::try_from(cluster.num_areas).ok() != Some(counters.member_counts[cluster_idx]) {
            errors.push(ClusterIntegrityError::ClusterAreaCountMismatch {
                cluster_num: cluster_idx,
                declared: cluster.num_areas,
                actual: counters.member_counts[cluster_idx],
            });
        }
        if usize::try_from(cluster.num_reachability_areas).ok()
            != Some(counters.reach_counts[cluster_idx])
        {
            errors.push(
                ClusterIntegrityError::ClusterReachabilityAreaCountMismatch {
                    cluster_num: cluster_idx,
                    declared: cluster.num_reachability_areas,
                    actual: counters.reach_counts[cluster_idx],
                },
            );
        }
    }
}

fn record_cluster_ordinal(
    cluster_num: usize,
    area_num: i32,
    ordinal: i32,
    num_areas: i32,
    seen: &mut [bool],
    errors: &mut Vec<ClusterIntegrityError>,
) {
    let valid_slot = usize::try_from(ordinal)
        .ok()
        .and_then(|idx| seen.get_mut(idx));
    match valid_slot {
        Some(slot) if !*slot => *slot = true,
        _ => errors.push(ClusterIntegrityError::ClusterLocalOrdinalInvalid {
            cluster_num,
            area_num,
            ordinal,
            num_areas,
        }),
    }
}

// ============================================================================
// Internal BSP entity lump parsing for `extract_jump_pad_triggers`
// ============================================================================

fn parse_bsp_entity_pairs(entity_string: &str) -> Vec<Vec<(String, String)>> {
    let mut parser = Parser::new();
    parser.begin_parse_session(b"entdata");
    let mut cursor = Some(entity_string.as_bytes());
    let mut entities = Vec::new();

    loop {
        let token = parser.parse(&mut cursor);
        if token.is_empty() {
            break;
        }
        if token != b"{" {
            continue;
        }
        let mut pairs = Vec::new();
        loop {
            let key = parser.parse(&mut cursor);
            if key.is_empty() || key == b"}" {
                break;
            }
            let value = parser.parse(&mut cursor);
            if value.is_empty() {
                break;
            }
            pairs.push((
                String::from_utf8_lossy(&key).into_owned(),
                String::from_utf8_lossy(&value).into_owned(),
            ));
        }
        entities.push(pairs);
    }
    entities
}

fn entity_value<'a>(entity: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entity
        .iter()
        .find_map(|(k, v)| if k == key { Some(v.as_str()) } else { None })
}

fn parse_bsp_model_num(model: &str) -> Option<usize> {
    let trimmed = model.trim();
    let mut chars = trimmed.chars();
    let _prefix = chars.next()?;
    chars.as_str().parse::<usize>().ok()
}

fn parse_vec3(raw: &str) -> Option<[f32; 3]> {
    let mut iter = raw.split_whitespace();
    let x = iter.next()?.parse::<f32>().ok()?;
    let y = iter.next()?.parse::<f32>().ok()?;
    let z = iter.next()?.parse::<f32>().ok()?;
    Some([x, y, z])
}
