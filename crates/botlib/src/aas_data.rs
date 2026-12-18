//! Owned typed AAS records decoded from the validated little-endian lump table.
//!
//! Record layouts correspond to the structures in `code/botlib/aasfile.h` and
//! the field swapping in `code/botlib/be_aas_file.c`. This module only decodes;
//! cross-record/index validation belongs to `aas_validate`.

use crate::aas_file::{AasFile, LumpKind};

/// AAS bounding box record.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasBBox {
    pub presence_type: i32,
    pub flags: i32,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
}

/// AAS plane record.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasPlane {
    pub normal: [f32; 3],
    pub dist: f32,
    pub plane_type: i32,
}

/// AAS edge record.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AasEdge {
    pub vertices: [i32; 2],
}

/// AAS face record.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AasFace {
    pub plane_num: i32,
    pub face_flags: i32,
    pub num_edges: i32,
    pub first_edge: i32,
    pub front_area: i32,
    pub back_area: i32,
}

/// AAS convex area record.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasArea {
    pub area_num: i32,
    pub num_faces: i32,
    pub first_face: i32,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub center: [f32; 3],
}

/// AAS per-area flags and outgoing reachability range.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AasAreaSettings {
    pub contents: i32,
    pub area_flags: i32,
    pub presence_type: i32,
    pub cluster: i32,
    pub cluster_area_num: i32,
    pub num_reachable_areas: i32,
    pub first_reachable_area: i32,
}

/// AAS transition between two areas.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasReachability {
    pub area_num: i32,
    pub face_num: i32,
    pub edge_num: i32,
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub travel_type: i32,
    pub travel_time: u16,
}

/// AAS BSP node.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AasNode {
    pub plane_num: i32,
    pub children: [i32; 2],
}

/// AAS cluster portal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AasPortal {
    pub area_num: i32,
    pub front_cluster: i32,
    pub back_cluster: i32,
    pub cluster_area_num: [i32; 2],
}

/// AAS cluster summary.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AasCluster {
    pub num_areas: i32,
    pub num_reachability_areas: i32,
    pub num_portals: i32,
    pub first_portal: i32,
}

/// Owned decoded AAS data. Indices and cross-record references are not validated.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AasData {
    pub version: u32,
    pub bsp_checksum: i32,
    pub bboxes: Vec<AasBBox>,
    pub vertices: Vec<[f32; 3]>,
    pub planes: Vec<AasPlane>,
    pub edges: Vec<AasEdge>,
    pub edge_index: Vec<i32>,
    pub faces: Vec<AasFace>,
    pub face_index: Vec<i32>,
    pub areas: Vec<AasArea>,
    pub area_settings: Vec<AasAreaSettings>,
    pub reachability: Vec<AasReachability>,
    pub nodes: Vec<AasNode>,
    pub portals: Vec<AasPortal>,
    pub portal_index: Vec<i32>,
    pub clusters: Vec<AasCluster>,
}

impl AasData {
    /// Decode all validated AAS lumps into owned typed vectors.
    #[must_use]
    pub fn decode(file: &AasFile<'_>) -> Self {
        Self {
            version: file.version(),
            bsp_checksum: file.bsp_checksum(),
            bboxes: decode_lump(file, LumpKind::Bboxes, decode_bbox),
            vertices: decode_lump(file, LumpKind::Vertexes, read_vec3),
            planes: decode_lump(file, LumpKind::Planes, decode_plane),
            edges: decode_lump(file, LumpKind::Edges, decode_edge),
            edge_index: decode_lump(file, LumpKind::EdgeIndex, read_i32),
            faces: decode_lump(file, LumpKind::Faces, decode_face),
            face_index: decode_lump(file, LumpKind::FaceIndex, read_i32),
            areas: decode_lump(file, LumpKind::Areas, decode_area),
            area_settings: decode_lump(file, LumpKind::AreaSettings, decode_area_settings),
            reachability: decode_lump(file, LumpKind::Reachability, decode_reachability),
            nodes: decode_lump(file, LumpKind::Nodes, decode_node),
            portals: decode_lump(file, LumpKind::Portals, decode_portal),
            portal_index: decode_lump(file, LumpKind::PortalIndex, read_i32),
            clusters: decode_lump(file, LumpKind::Clusters, decode_cluster),
        }
    }
}

fn decode_lump<T>(file: &AasFile<'_>, kind: LumpKind, decode: fn(&[u8]) -> T) -> Vec<T> {
    file.lump(kind)
        .chunks_exact(kind.record_size())
        .map(decode)
        .collect()
}

fn read_i32(bytes: &[u8]) -> i32 {
    i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn read_f32(bytes: &[u8]) -> f32 {
    f32::from_bits(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_vec3(bytes: &[u8]) -> [f32; 3] {
    [
        read_f32(&bytes[0..4]),
        read_f32(&bytes[4..8]),
        read_f32(&bytes[8..12]),
    ]
}

fn decode_bbox(bytes: &[u8]) -> AasBBox {
    AasBBox {
        presence_type: read_i32(&bytes[0..4]),
        flags: read_i32(&bytes[4..8]),
        mins: read_vec3(&bytes[8..20]),
        maxs: read_vec3(&bytes[20..32]),
    }
}

fn decode_plane(bytes: &[u8]) -> AasPlane {
    AasPlane {
        normal: read_vec3(&bytes[0..12]),
        dist: read_f32(&bytes[12..16]),
        plane_type: read_i32(&bytes[16..20]),
    }
}

fn decode_edge(bytes: &[u8]) -> AasEdge {
    AasEdge {
        vertices: [read_i32(&bytes[0..4]), read_i32(&bytes[4..8])],
    }
}

fn decode_face(bytes: &[u8]) -> AasFace {
    AasFace {
        plane_num: read_i32(&bytes[0..4]),
        face_flags: read_i32(&bytes[4..8]),
        num_edges: read_i32(&bytes[8..12]),
        first_edge: read_i32(&bytes[12..16]),
        front_area: read_i32(&bytes[16..20]),
        back_area: read_i32(&bytes[20..24]),
    }
}

fn decode_area(bytes: &[u8]) -> AasArea {
    AasArea {
        area_num: read_i32(&bytes[0..4]),
        num_faces: read_i32(&bytes[4..8]),
        first_face: read_i32(&bytes[8..12]),
        mins: read_vec3(&bytes[12..24]),
        maxs: read_vec3(&bytes[24..36]),
        center: read_vec3(&bytes[36..48]),
    }
}

fn decode_area_settings(bytes: &[u8]) -> AasAreaSettings {
    AasAreaSettings {
        contents: read_i32(&bytes[0..4]),
        area_flags: read_i32(&bytes[4..8]),
        presence_type: read_i32(&bytes[8..12]),
        cluster: read_i32(&bytes[12..16]),
        cluster_area_num: read_i32(&bytes[16..20]),
        num_reachable_areas: read_i32(&bytes[20..24]),
        first_reachable_area: read_i32(&bytes[24..28]),
    }
}

fn decode_reachability(bytes: &[u8]) -> AasReachability {
    AasReachability {
        area_num: read_i32(&bytes[0..4]),
        face_num: read_i32(&bytes[4..8]),
        edge_num: read_i32(&bytes[8..12]),
        start: read_vec3(&bytes[12..24]),
        end: read_vec3(&bytes[24..36]),
        travel_type: read_i32(&bytes[36..40]),
        travel_time: read_u16(&bytes[40..42]),
    }
}

fn decode_node(bytes: &[u8]) -> AasNode {
    AasNode {
        plane_num: read_i32(&bytes[0..4]),
        children: [read_i32(&bytes[4..8]), read_i32(&bytes[8..12])],
    }
}

fn decode_portal(bytes: &[u8]) -> AasPortal {
    AasPortal {
        area_num: read_i32(&bytes[0..4]),
        front_cluster: read_i32(&bytes[4..8]),
        back_cluster: read_i32(&bytes[8..12]),
        cluster_area_num: [read_i32(&bytes[12..16]), read_i32(&bytes[16..20])],
    }
}

fn decode_cluster(bytes: &[u8]) -> AasCluster {
    AasCluster {
        num_areas: read_i32(&bytes[0..4]),
        num_reachability_areas: read_i32(&bytes[4..8]),
        num_portals: read_i32(&bytes[8..12]),
        first_portal: read_i32(&bytes[12..16]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aas_file::{AAS_HEADER_SIZE, AAS_IDENT, AAS_VERSION};

    fn write_i32(bytes: &mut [u8], offset: usize, value: i32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn fixture() -> Vec<u8> {
        let sizes = [32, 12, 20, 8, 4, 24, 4, 48, 28, 44, 12, 20, 4, 16];
        let mut bytes = vec![0_u8; AAS_HEADER_SIZE + sizes.iter().sum::<usize>()];
        write_u32(&mut bytes, 0, AAS_IDENT);
        write_u32(&mut bytes, 4, AAS_VERSION);
        write_i32(&mut bytes, 8, 77);
        let mut offset = AAS_HEADER_SIZE;
        for (index, size) in sizes.into_iter().enumerate() {
            let header_offset = 12 + index * 8;
            write_i32(
                &mut bytes,
                header_offset,
                i32::try_from(offset).unwrap_or(0),
            );
            write_i32(
                &mut bytes,
                header_offset + 4,
                i32::try_from(size).unwrap_or(0),
            );
            offset += size;
        }
        // Encode headers as v5: XOR begins at header byte 8 with a local index 0.
        for (index, byte) in bytes[8..AAS_HEADER_SIZE].iter_mut().enumerate() {
            *byte ^= u8::try_from(index % 256).unwrap_or(0).wrapping_mul(119);
        }
        bytes
    }

    #[test]
    fn decodes_fields_for_all_fourteen_lumps() {
        let mut bytes = fixture();
        let mut offset = AAS_HEADER_SIZE;
        // BBox
        write_i32(&mut bytes, offset, 2);
        write_i32(&mut bytes, offset + 4, 9);
        write_u32(&mut bytes, offset + 8, 0x8000_0000);
        // Vertex and plane floats exercise bit-preserving conversion.
        offset += 32;
        write_u32(&mut bytes, offset, 0x7fc1_2345);
        write_u32(&mut bytes, offset + 4, 0x8000_0000);
        offset += 12;
        write_u32(&mut bytes, offset, 0x3f80_0000);
        write_u32(&mut bytes, offset + 12, 0x7fc5_4321);
        write_i32(&mut bytes, offset + 16, 5);
        offset += 20;
        write_i32(&mut bytes, offset, -3);
        write_i32(&mut bytes, offset + 4, 8);
        offset += 8;
        write_i32(&mut bytes, offset, 4);
        offset += 4;
        for field in 0..6 {
            write_i32(
                &mut bytes,
                offset + field * 4,
                i32::try_from(field + 10).unwrap_or(0),
            );
        }
        offset += 24;
        write_i32(&mut bytes, offset, -12);
        offset += 4;
        write_i32(&mut bytes, offset, 1);
        write_i32(&mut bytes, offset + 4, 7);
        write_u32(&mut bytes, offset + 12, 0x4000_0000);
        offset += 48;
        write_i32(&mut bytes, offset, 6);
        write_i32(&mut bytes, offset + 24, 11);
        offset += 28;
        write_i32(&mut bytes, offset, 1);
        write_u32(&mut bytes, offset + 40, 0x1234);
        bytes[offset + 42] = 0xaa;
        bytes[offset + 43] = 0xbb;
        offset += 44;
        write_i32(&mut bytes, offset, -9);
        write_i32(&mut bytes, offset + 8, 2);
        offset += 12;
        write_i32(&mut bytes, offset, 3);
        write_i32(&mut bytes, offset + 16, 12);
        offset += 20;
        write_i32(&mut bytes, offset, -14);
        offset += 4;
        write_i32(&mut bytes, offset, 13);
        write_i32(&mut bytes, offset + 12, 15);

        let file = AasFile::parse(&bytes).unwrap_or_else(|error| panic!("fixture parses: {error}"));
        let data = AasData::decode(&file);
        assert_eq!(data.version, AAS_VERSION);
        assert_eq!(data.bsp_checksum, 77);
        assert_eq!(data.bboxes[0].presence_type, 2);
        assert_eq!(data.bboxes[0].flags, 9);
        assert_eq!(data.vertices[0][0].to_bits(), 0x7fc1_2345);
        assert_eq!(data.vertices[0][1].to_bits(), 0x8000_0000);
        assert_eq!(data.planes[0].dist.to_bits(), 0x7fc5_4321);
        assert_eq!(data.planes[0].plane_type, 5);
        assert_eq!(data.edges[0].vertices, [-3, 8]);
        assert_eq!(data.edge_index, [4]);
        assert_eq!(data.faces[0].back_area, 15);
        assert_eq!(data.face_index, [-12]);
        assert_eq!(data.areas[0].num_faces, 7);
        assert_eq!(data.areas[0].mins[0].to_bits(), 0x4000_0000);
        assert_eq!(data.area_settings[0].contents, 6);
        assert_eq!(data.area_settings[0].first_reachable_area, 11);
        assert_eq!(data.reachability[0].travel_time, 0x1234);
        assert_eq!(data.nodes[0].plane_num, -9);
        assert_eq!(data.portals[0].cluster_area_num[1], 12);
        assert_eq!(data.portal_index, [-14]);
        assert_eq!(data.clusters[0].first_portal, 15);
    }

    #[test]
    fn reachability_padding_does_not_change_travel_time() {
        let mut bytes = fixture();
        let reachability_offset = AAS_HEADER_SIZE + 32 + 12 + 20 + 8 + 4 + 24 + 4 + 48 + 28;
        bytes[reachability_offset + 40..reachability_offset + 44]
            .copy_from_slice(&[0x78, 0x56, 0xde, 0xad]);
        let file = AasFile::parse(&bytes).unwrap_or_else(|error| panic!("fixture parses: {error}"));
        let data = AasData::decode(&file);
        assert_eq!(data.reachability[0].travel_time, 0x5678);
    }
}
