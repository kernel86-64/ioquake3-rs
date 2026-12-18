//! Cross-record validation for decoded AAS data.

use std::fmt;
use std::ops::Range;

use crate::aas_data::AasData;

/// The first malformed AAS reference, span, or node cycle found by validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AasValidationError {
    /// A signed reference does not address an element in its target array.
    InvalidReference {
        table: &'static str,
        record: usize,
        field: &'static str,
        value: i32,
        target_count: usize,
    },
    /// A count-and-start pair exceeds the target array or uses negative values.
    InvalidSpan {
        table: &'static str,
        record: usize,
        field: &'static str,
        start: i32,
        count: i32,
        target_count: usize,
    },
    /// Negating a signed AAS reference would overflow.
    SignedReferenceOverflow {
        table: &'static str,
        record: usize,
        field: &'static str,
        value: i32,
    },
    /// A BSP node graph contains a cycle.
    NodeCycle { node: usize },
    /// The BSP root (node 1) is absent.
    MissingRootNode { node_count: usize },
}

impl fmt::Display for AasValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidReference {
                table,
                record,
                field,
                value,
                target_count,
            } => write!(
                formatter,
                "AAS {table}[{record}].{field} references {value}, outside 0..{target_count}"
            ),
            Self::InvalidSpan {
                table,
                record,
                field,
                start,
                count,
                target_count,
            } => write!(
                formatter,
                "AAS {table}[{record}].{field} span ({start}, {count}) exceeds {target_count} entries"
            ),
            Self::SignedReferenceOverflow {
                table,
                record,
                field,
                value,
            } => write!(
                formatter,
                "AAS {table}[{record}].{field} signed reference {value} cannot be negated"
            ),
            Self::NodeCycle { node } => {
                write!(
                    formatter,
                    "AAS node graph contains a cycle through node {node}"
                )
            }
            Self::MissingRootNode { node_count } => {
                write!(
                    formatter,
                    "AAS BSP root node 1 is missing (node count {node_count})"
                )
            }
        }
    }
}

impl std::error::Error for AasValidationError {}

impl AasData {
    /// Validate references, spans, and the BSP node graph in decoded AAS data.
    ///
    /// Checks every live record and every index entry, including data not
    /// reachable from BSP root node 1, because area and routing records are also
    /// addressed directly by their numeric IDs. Record zero is the dummy record
    /// for the index-based AAS tables. Node child zero is the solid leaf; a
    /// negative child identifies an area by its absolute value. `face_num` and
    /// `edge_num` in reachability records remain opaque because C uses them as
    /// travel-type-specific payloads for teleporters, elevators, and funcbob.
    ///
    /// Node cycles are detected iteratively, so malformed depth cannot exhaust
    /// the call stack. Validation is linear in the number of records and index
    /// entries.
    ///
    /// # Errors
    ///
    /// Returns the first invalid array reference, extent, signed-index overflow,
    /// missing root, or BSP cycle.
    pub fn validate(&self) -> Result<(), AasValidationError> {
        if self.nodes.len() <= 1 {
            return Err(AasValidationError::MissingRootNode {
                node_count: self.nodes.len(),
            });
        }
        if self.area_settings.len() < self.areas.len() {
            return Err(invalid_ref(
                "area_settings",
                self.area_settings.len(),
                "area_id",
                i32::try_from(self.area_settings.len()).unwrap_or(i32::MAX),
                self.area_settings.len(),
            ));
        }

        self.validate_edges()?;
        self.validate_faces()?;
        self.validate_areas()?;
        self.validate_area_settings()?;
        self.validate_reachability()?;
        self.validate_portals_and_clusters()?;
        self.validate_nodes()
    }

    fn validate_edges(&self) -> Result<(), AasValidationError> {
        for (index, edge) in self.edges.iter().enumerate().skip(1) {
            for vertex in edge.vertices {
                check_nonnegative_index("edges", index, "vertices", vertex, self.vertices.len())?;
            }
        }
        Ok(())
    }

    fn validate_faces(&self) -> Result<(), AasValidationError> {
        for (index, face) in self.faces.iter().enumerate().skip(1) {
            check_nonnegative_index(
                "faces",
                index,
                "plane_num",
                face.plane_num,
                self.planes.len(),
            )?;
            checked_span(
                "faces",
                index,
                "edge_index",
                face.first_edge,
                face.num_edges,
                self.edge_index.len(),
            )?;
            for area in [face.front_area, face.back_area] {
                if area != 0 {
                    check_nonnegative_index("faces", index, "area", area, self.areas.len())?;
                }
            }
        }
        for (index, edge_ref) in self.edge_index.iter().copied().enumerate() {
            let edge = signed_index("edge_index", index, "edge", edge_ref)?;
            if edge >= self.edges.len() {
                return Err(invalid_ref(
                    "edge_index",
                    index,
                    "edge",
                    edge_ref,
                    self.edges.len(),
                ));
            }
        }
        Ok(())
    }

    fn validate_areas(&self) -> Result<(), AasValidationError> {
        for (index, area) in self.areas.iter().enumerate().skip(1) {
            checked_span(
                "areas",
                index,
                "face_index",
                area.first_face,
                area.num_faces,
                self.face_index.len(),
            )?;
        }
        for (index, face_ref) in self.face_index.iter().copied().enumerate() {
            let face = signed_index("face_index", index, "face", face_ref)?;
            if face >= self.faces.len() {
                return Err(invalid_ref(
                    "face_index",
                    index,
                    "face",
                    face_ref,
                    self.faces.len(),
                ));
            }
        }
        Ok(())
    }

    fn validate_area_settings(&self) -> Result<(), AasValidationError> {
        for (index, settings) in self.area_settings.iter().enumerate().skip(1) {
            checked_span(
                "area_settings",
                index,
                "reachability",
                settings.first_reachable_area,
                settings.num_reachable_areas,
                self.reachability.len(),
            )?;
            if settings.cluster > 0 {
                let cluster_index = check_nonnegative_index(
                    "area_settings",
                    index,
                    "cluster",
                    settings.cluster,
                    self.clusters.len(),
                )?;
                let cluster = &self.clusters[cluster_index];
                check_ordinal(
                    "area_settings",
                    index,
                    "cluster_area_num",
                    settings.cluster_area_num,
                    cluster.num_areas,
                )?;
            } else if settings.cluster < 0 {
                let portal = signed_index("area_settings", index, "cluster", settings.cluster)?;
                if portal == 0 || portal >= self.portals.len() {
                    return Err(invalid_ref(
                        "area_settings",
                        index,
                        "cluster",
                        settings.cluster,
                        self.portals.len(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_reachability(&self) -> Result<(), AasValidationError> {
        for (index, reach) in self.reachability.iter().enumerate().skip(1) {
            check_nonzero_index(
                "reachability",
                index,
                "area_num",
                reach.area_num,
                self.areas.len(),
            )?;
            // face_num and edge_num intentionally remain opaque: C stores
            // travel-type-specific data there for some travel types.
        }
        Ok(())
    }

    fn validate_portals_and_clusters(&self) -> Result<(), AasValidationError> {
        for (index, portal) in self.portals.iter().enumerate().skip(1) {
            check_nonzero_index(
                "portals",
                index,
                "area_num",
                portal.area_num,
                self.areas.len(),
            )?;
            for (field, cluster) in [
                ("front_cluster", portal.front_cluster),
                ("back_cluster", portal.back_cluster),
            ] {
                let cluster_index =
                    check_nonzero_index("portals", index, field, cluster, self.clusters.len())?;
                let ordinal = if field == "front_cluster" {
                    portal.cluster_area_num[0]
                } else {
                    portal.cluster_area_num[1]
                };
                check_ordinal(
                    "portals",
                    index,
                    "cluster_area_num",
                    ordinal,
                    self.clusters[cluster_index].num_areas,
                )?;
            }
        }

        for (index, cluster) in self.clusters.iter().enumerate().skip(1) {
            if cluster.num_reachability_areas < 0
                || cluster.num_areas < 0
                || cluster.num_portals < 0
                || cluster.num_reachability_areas > cluster.num_areas
            {
                return Err(AasValidationError::InvalidSpan {
                    table: "clusters",
                    record: index,
                    field: "counts",
                    start: cluster.first_portal,
                    count: cluster.num_portals,
                    target_count: self.portal_index.len(),
                });
            }
            checked_span(
                "clusters",
                index,
                "portal_index",
                cluster.first_portal,
                cluster.num_portals,
                self.portal_index.len(),
            )?;
        }

        // The C route code indexes portals directly with each portalindex value;
        // unlike faceindex and edgeindex these entries have no signed encoding.
        for (index, portal_ref) in self.portal_index.iter().copied().enumerate() {
            check_nonzero_index(
                "portal_index",
                index,
                "portal",
                portal_ref,
                self.portals.len(),
            )?;
        }
        Ok(())
    }

    fn validate_nodes(&self) -> Result<(), AasValidationError> {
        // 0 = unseen, 1 = on the active path, 2 = fully visited.
        let mut state = vec![0_u8; self.nodes.len()];
        for (index, node) in self.nodes.iter().enumerate().skip(1) {
            check_nonnegative_index(
                "nodes",
                index,
                "plane_num",
                node.plane_num,
                self.planes.len(),
            )?;
        }
        for root in 1..self.nodes.len() {
            if state[root] == 2 {
                continue;
            }
            state[root] = 1;
            let mut stack = vec![(root, 0_usize)];
            while let Some((node_index, next_child)) = stack.last_mut() {
                if *next_child == 2 {
                    state[*node_index] = 2;
                    stack.pop();
                    continue;
                }
                let child = self.nodes[*node_index].children[*next_child];
                *next_child += 1;
                if child == 0 {
                    continue;
                }
                if child > 0 {
                    let child_index = usize::try_from(child).map_err(|_conversion_error| {
                        invalid_ref("nodes", *node_index, "children", child, self.nodes.len())
                    })?;
                    if child_index >= self.nodes.len() {
                        return Err(invalid_ref(
                            "nodes",
                            *node_index,
                            "children",
                            child,
                            self.nodes.len(),
                        ));
                    }
                    if state[child_index] == 1 {
                        return Err(AasValidationError::NodeCycle { node: child_index });
                    }
                    if state[child_index] == 0 {
                        state[child_index] = 1;
                        stack.push((child_index, 0));
                    }
                } else {
                    let area_index = signed_index("nodes", *node_index, "children", child)?;
                    if area_index == 0 || area_index >= self.areas.len() {
                        return Err(invalid_ref(
                            "nodes",
                            *node_index,
                            "children",
                            child,
                            self.areas.len(),
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

fn invalid_ref(
    table: &'static str,
    record: usize,
    field: &'static str,
    value: i32,
    target_count: usize,
) -> AasValidationError {
    AasValidationError::InvalidReference {
        table,
        record,
        field,
        value,
        target_count,
    }
}

fn check_nonnegative_index(
    table: &'static str,
    record: usize,
    field: &'static str,
    value: i32,
    target_count: usize,
) -> Result<usize, AasValidationError> {
    let index = usize::try_from(value)
        .map_err(|_conversion_error| invalid_ref(table, record, field, value, target_count))?;
    if index < target_count {
        Ok(index)
    } else {
        Err(invalid_ref(table, record, field, value, target_count))
    }
}

fn check_nonzero_index(
    table: &'static str,
    record: usize,
    field: &'static str,
    value: i32,
    target_count: usize,
) -> Result<usize, AasValidationError> {
    let index = check_nonnegative_index(table, record, field, value, target_count)?;
    if index == 0 {
        Err(invalid_ref(table, record, field, value, target_count))
    } else {
        Ok(index)
    }
}

fn signed_index(
    table: &'static str,
    record: usize,
    field: &'static str,
    value: i32,
) -> Result<usize, AasValidationError> {
    let absolute = value
        .checked_abs()
        .ok_or(AasValidationError::SignedReferenceOverflow {
            table,
            record,
            field,
            value,
        })?;
    usize::try_from(absolute)
        .map_err(|_conversion_error| invalid_ref(table, record, field, value, 0))
}

fn checked_span(
    table: &'static str,
    record: usize,
    field: &'static str,
    start: i32,
    count: i32,
    target_count: usize,
) -> Result<Range<usize>, AasValidationError> {
    let invalid = || AasValidationError::InvalidSpan {
        table,
        record,
        field,
        start,
        count,
        target_count,
    };
    let start = usize::try_from(start).map_err(|_conversion_error| invalid())?;
    let count = usize::try_from(count).map_err(|_conversion_error| invalid())?;
    let end = start.checked_add(count).ok_or_else(invalid)?;
    if end > target_count {
        return Err(invalid());
    }
    Ok(start..end)
}

fn check_ordinal(
    table: &'static str,
    record: usize,
    field: &'static str,
    ordinal: i32,
    count: i32,
) -> Result<(), AasValidationError> {
    if ordinal < 0 || ordinal >= count {
        return Err(invalid_ref(
            table,
            record,
            field,
            ordinal,
            usize::try_from(count).unwrap_or(0),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

    use crate::{
        aas_data::{AasArea, AasAreaSettings, AasCluster, AasData, AasNode, AasPlane},
        aas_file::AasFile,
    };

    use super::AasValidationError;

    fn minimal_valid() -> AasData {
        AasData {
            planes: vec![AasPlane::default()],
            areas: vec![AasArea::default(), AasArea::default()],
            area_settings: vec![AasAreaSettings::default(), AasAreaSettings::default()],
            nodes: vec![AasNode::default(), AasNode::default()],
            ..Default::default()
        }
    }

    #[test]
    fn minimal_bsp_with_solid_leaf_is_valid() {
        assert_eq!(minimal_valid().validate(), Ok(()));
    }

    #[test]
    fn rejects_signed_min_edge_index() {
        let mut data = minimal_valid();
        data.edges.push(crate::aas_data::AasEdge::default());
        data.edge_index.push(i32::MIN);
        assert!(matches!(
            data.validate(),
            Err(AasValidationError::SignedReferenceOverflow {
                table: "edge_index",
                value: i32::MIN,
                ..
            })
        ));
    }

    #[test]
    fn rejects_signed_min_face_index() {
        let mut data = minimal_valid();
        data.faces.push(crate::aas_data::AasFace::default());
        data.face_index.push(i32::MIN);
        assert!(matches!(
            data.validate(),
            Err(AasValidationError::SignedReferenceOverflow {
                table: "face_index",
                value: i32::MIN,
                ..
            })
        ));
    }

    #[test]
    fn rejects_out_of_range_span() {
        let mut data = minimal_valid();
        data.areas[1].first_face = i32::MAX;
        data.areas[1].num_faces = 1;
        assert!(matches!(
            data.validate(),
            Err(AasValidationError::InvalidSpan { table: "areas", .. })
        ));
    }

    #[test]
    fn rejects_node_cycle_without_recursion() {
        let mut data = minimal_valid();
        data.nodes[1].children = [1, 0];
        assert!(matches!(
            data.validate(),
            Err(AasValidationError::NodeCycle { node: 1 })
        ));
    }

    #[test]
    fn rejects_negative_direct_portal_index() {
        let mut data = minimal_valid();
        data.portals.push(crate::aas_data::AasPortal::default());
        data.portal_index.push(-1);
        assert!(matches!(
            data.validate(),
            Err(AasValidationError::InvalidReference {
                table: "portal_index",
                ..
            })
        ));
    }

    #[test]
    fn checks_area_settings_cardinality_and_portal_cluster_ordinals() {
        let mut data = minimal_valid();
        data.area_settings.pop();
        assert!(matches!(
            data.validate(),
            Err(AasValidationError::InvalidReference {
                table: "area_settings",
                field: "area_id",
                ..
            })
        ));

        data.area_settings.push(AasAreaSettings::default());
        data.clusters = vec![AasCluster::default(), AasCluster::default()];
        data.clusters[1].num_areas = 1;
        data.portals = vec![
            crate::aas_data::AasPortal::default(),
            crate::aas_data::AasPortal {
                area_num: 1,
                front_cluster: 1,
                back_cluster: 1,
                cluster_area_num: [1, 0],
            },
        ];
        assert!(matches!(
            data.validate(),
            Err(AasValidationError::InvalidReference {
                table: "portals",
                field: "cluster_area_num",
                value: 1,
                ..
            })
        ));
    }

    #[test]
    fn validates_available_pk3_aas_corpus() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.exists() {
            eprintln!("skipping AAS corpus validation: {DEFAULT_BASEDIR} missing");
            return;
        }
        let Ok(paks) = PakSet::open(basedir) else {
            panic!("failed to open local baseq3 PK3 archives");
        };
        let map_files = paks.file_list("maps", ".aas");
        assert!(
            !map_files.is_empty(),
            "no AAS files found in local PK3 archives"
        );
        eprintln!(
            "validating {} AAS maps from local PK3 archives",
            map_files.len()
        );
        for map in map_files {
            let path = format!("maps/{map}");
            let Ok(Some(bytes)) = paks.read_file(&path) else {
                panic!("failed to read {path} from local PK3 archives");
            };
            let file = match AasFile::parse(&bytes) {
                Ok(file) => file,
                Err(error) => panic!("{path} parse failed: {error}"),
            };
            let data = AasData::decode(&file);
            if let Err(error) = data.validate() {
                panic!("{path} validation failed: {error}");
            }
        }
    }
}
