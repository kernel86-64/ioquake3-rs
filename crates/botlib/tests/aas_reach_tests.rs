use std::path::Path;

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_file::AAS_VERSION;
use ioq3_botlib::aas_move::AasMoveSettings;
use ioq3_botlib::aas_reach::{
    ClusterIntegrityError, JumpPadTrigger, PortalClusters, aas_area_cluster,
    aas_area_cluster_portal, aas_area_contents, aas_area_crouch, aas_area_do_not_enter,
    aas_area_flags, aas_area_ground_face_area, aas_area_grounded, aas_area_jump_pad,
    aas_area_ladder, aas_area_lava, aas_area_liquid, aas_area_presence_type, aas_area_reachability,
    aas_area_slime, aas_area_swim, aas_area_teleporter, aas_area_volume, aas_best_reachable_area,
    aas_best_reachable_from_jumppad_area, aas_best_reachable_from_jumppad_triggers,
    aas_best_reachable_link_area, aas_connected_areas, aas_face_area, aas_face_center,
    aas_get_jump_pad_info, aas_next_model_reachability, aas_point_presence_type,
    aas_reachability_from_num, aas_travel_flag_for_type, are_clusters_connected,
    cluster_area_count, cluster_areas, cluster_portal_areas, cluster_portals,
    cluster_reachability_area_count, connected_clusters, extract_jump_pad_triggers,
    find_areas_with_contents, find_areas_with_flags, portal_clusters, portal_for_area,
    verify_cluster_portal_integrity,
};
use ioq3_botlib::aas_world::{
    AREA_BRIDGE, AREA_GROUNDED, AREA_LADDER, AREA_LIQUID, AREACONTENTS_CLUSTERPORTAL,
    AREACONTENTS_DONOTENTER, AREACONTENTS_JUMPPAD, AREACONTENTS_LAVA, AREACONTENTS_SLIME,
    AREACONTENTS_TELEPORTER, AREACONTENTS_WATER, AasWorld, AreaId, FACE_GROUND, FACE_LADDER,
    FACE_SOLID, MAX_TRAVELTYPES, MapChecksumMode, PRESENCE_CROUCH, PRESENCE_NONE, PRESENCE_NORMAL,
    TFL_BARRIERJUMP, TFL_BFGJUMP, TFL_CROUCH, TFL_DOUBLEJUMP, TFL_ELEVATOR, TFL_FUNCBOB,
    TFL_GRAPPLEHOOK, TFL_INVALID, TFL_JUMP, TFL_JUMPPAD, TFL_LADDER, TFL_NOTTEAM1, TFL_NOTTEAM2,
    TFL_RAMPJUMP, TFL_ROCKETJUMP, TFL_STRAFEJUMP, TFL_SWIM, TFL_TELEPORT, TFL_WALK,
    TFL_WALKOFFLEDGE, TFL_WATERJUMP, TRAVEL_BARRIERJUMP, TRAVEL_BFGJUMP, TRAVEL_CROUCH,
    TRAVEL_DOUBLEJUMP, TRAVEL_ELEVATOR, TRAVEL_FUNCBOB, TRAVEL_GRAPPLEHOOK, TRAVEL_INVALID,
    TRAVEL_JUMP, TRAVEL_JUMPPAD, TRAVEL_LADDER, TRAVEL_RAMPJUMP, TRAVEL_ROCKETJUMP,
    TRAVEL_STRAFEJUMP, TRAVEL_SWIM, TRAVEL_TELEPORT, TRAVEL_WALK, TRAVEL_WALKOFFLEDGE,
    TRAVEL_WATERJUMP, TRAVELFLAG_NOTTEAM1, TRAVELFLAG_NOTTEAM2,
};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_shared::Parser;

const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";
const ITEM_MINS: [f32; 3] = [-15.0, -15.0, -15.0];
const ITEM_MAXS: [f32; 3] = [15.0, 15.0, 15.0];
const PLAYER_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const PLAYER_MAXS: [f32; 3] = [15.0, 15.0, 32.0];

fn assert_approx(actual: f32, expected: f32, tol: f32, context: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{context}: expected {expected} +/- {tol}, got {actual}"
    );
}

fn plane_pair(planes: &mut Vec<AasPlane>, normal: [f32; 3], dist: f32, plane_type: i32) -> i32 {
    let idx =
        i32::try_from(planes.len()).unwrap_or_else(|err| panic!("plane index fits i32: {err}"));
    planes.push(AasPlane {
        normal,
        dist,
        plane_type,
    });
    planes.push(AasPlane {
        normal: [-normal[0], -normal[1], -normal[2]],
        dist: -dist,
        plane_type,
    });
    idx
}

fn build_world(data: AasData, label: &str) -> AasWorld {
    AasWorld::from_data(data).unwrap_or_else(|err| panic!("{label} must validate: {err}"))
}

struct GeometryBuilder {
    vertices: Vec<[f32; 3]>,
    planes: Vec<AasPlane>,
    edges: Vec<AasEdge>,
    edge_index: Vec<i32>,
    faces: Vec<AasFace>,
    face_index: Vec<i32>,
}

impl GeometryBuilder {
    fn new() -> Self {
        Self {
            vertices: vec![[0.0; 3]],
            planes: Vec::new(),
            edges: vec![AasEdge::default()],
            edge_index: vec![0],
            faces: vec![AasFace::default()],
            face_index: vec![0],
        }
    }

    fn add_box(&mut self, area_num: i32, mins: [f32; 3], maxs: [f32; 3]) -> (i32, i32) {
        let v_base = i32::try_from(self.vertices.len())
            .unwrap_or_else(|err| panic!("vertex base fits i32: {err}"));
        let corners = [
            [mins[0], mins[1], mins[2]],
            [maxs[0], mins[1], mins[2]],
            [maxs[0], maxs[1], mins[2]],
            [mins[0], maxs[1], mins[2]],
            [mins[0], mins[1], maxs[2]],
            [maxs[0], mins[1], maxs[2]],
            [maxs[0], maxs[1], maxs[2]],
            [mins[0], maxs[1], maxs[2]],
        ];
        self.vertices.extend_from_slice(&corners);

        let p_bottom = plane_pair(&mut self.planes, [0.0, 0.0, -1.0], -mins[2], 2);
        let p_top = plane_pair(&mut self.planes, [0.0, 0.0, 1.0], maxs[2], 2);
        let p_min_x = plane_pair(&mut self.planes, [-1.0, 0.0, 0.0], -mins[0], 0);
        let p_max_x = plane_pair(&mut self.planes, [1.0, 0.0, 0.0], maxs[0], 0);
        let p_min_y = plane_pair(&mut self.planes, [0.0, -1.0, 0.0], -mins[1], 1);
        let p_max_y = plane_pair(&mut self.planes, [0.0, 1.0, 0.0], maxs[1], 1);

        let quads: [([i32; 4], i32, i32); 6] = [
            ([0, 1, 2, 3], p_bottom, FACE_GROUND),
            ([4, 5, 6, 7], p_top, FACE_SOLID),
            ([0, 3, 7, 4], p_min_x, FACE_SOLID),
            ([1, 2, 6, 5], p_max_x, FACE_SOLID),
            ([0, 1, 5, 4], p_min_y, FACE_SOLID),
            ([3, 2, 6, 7], p_max_y, FACE_SOLID),
        ];

        let first_face = i32::try_from(self.face_index.len())
            .unwrap_or_else(|err| panic!("first_face fits i32: {err}"));
        for (quad, plane_num, face_flags) in quads {
            let first_edge = i32::try_from(self.edge_index.len())
                .unwrap_or_else(|err| panic!("first_edge fits i32: {err}"));
            for i in 0..4 {
                let edge_idx = i32::try_from(self.edges.len())
                    .unwrap_or_else(|err| panic!("edge_idx fits i32: {err}"));
                self.edges.push(AasEdge {
                    vertices: [v_base + quad[i], v_base + quad[(i + 1) % 4]],
                });
                self.edge_index.push(edge_idx);
            }
            let face_idx = i32::try_from(self.faces.len())
                .unwrap_or_else(|err| panic!("face_idx fits i32: {err}"));
            self.faces.push(AasFace {
                plane_num,
                face_flags,
                num_edges: 4,
                first_edge,
                front_area: 0,
                back_area: area_num,
            });
            self.face_index.push(face_idx);
        }

        (first_face, 6)
    }
}

/// Build a two-cluster, one-portal valid synthetic AAS world.
#[expect(
    clippy::too_many_lines,
    reason = "constructs a complete multi-area, two-cluster synthetic AAS dataset"
)]
fn two_cluster_world_data() -> AasData {
    let mut planes = Vec::new();
    let p_z = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);
    let p_x = plane_pair(&mut planes, [1.0, 0.0, 0.0], 0.0, 0);
    let p_y = plane_pair(&mut planes, [0.0, 1.0, 0.0], 0.0, 1);

    let vertices = vec![
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],   // 1
        [10.0, 0.0, 0.0],  // 2
        [10.0, 10.0, 0.0], // 3
        [0.0, 10.0, 0.0],  // 4
        [20.0, 0.0, 0.0],  // 5
        [26.0, 0.0, 0.0],  // 6
        [20.0, 8.0, 0.0],  // 7
    ];

    let edges = vec![
        AasEdge::default(),
        AasEdge { vertices: [1, 2] },
        AasEdge { vertices: [2, 3] },
        AasEdge { vertices: [3, 4] },
        AasEdge { vertices: [4, 1] },
        AasEdge { vertices: [5, 6] },
        AasEdge { vertices: [6, 7] },
        AasEdge { vertices: [7, 5] },
    ];
    let edge_index = vec![0, -4, -3, -2, -1, 5, 6, 7];

    let faces = vec![
        AasFace::default(),
        AasFace {
            plane_num: p_z,
            face_flags: FACE_GROUND,
            num_edges: 4,
            first_edge: 1,
            front_area: 1,
            back_area: 2,
        },
        AasFace {
            plane_num: p_z,
            face_flags: FACE_GROUND,
            num_edges: 3,
            first_edge: 5,
            front_area: 1,
            back_area: 0,
        },
        AasFace {
            plane_num: p_z,
            face_flags: FACE_LADDER,
            num_edges: 4,
            first_edge: 1,
            front_area: 1,
            back_area: 0,
        },
        AasFace {
            plane_num: p_x,
            face_flags: 0,
            num_edges: 3,
            first_edge: 5,
            front_area: 2,
            back_area: 3,
        },
        AasFace {
            plane_num: p_y,
            face_flags: FACE_SOLID,
            num_edges: 3,
            first_edge: 5,
            front_area: 3,
            back_area: 4,
        },
    ];
    let face_index = vec![0, 1, 2, 3, -1, 4, -4, 5, -5];

    AasData {
        version: AAS_VERSION,
        bsp_checksum: 42,
        bboxes: vec![AasBBox::default()],
        vertices,
        planes,
        edges,
        edge_index,
        faces,
        face_index,
        areas: vec![
            AasArea::default(),
            AasArea {
                area_num: 1,
                num_faces: 3,
                first_face: 1,
                mins: [0.0, 0.0, 0.0],
                maxs: [100.0, 100.0, 64.0],
                center: [50.0, 50.0, 32.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 2,
                first_face: 4,
                mins: [0.0, -100.0, 0.0],
                maxs: [100.0, 0.0, 64.0],
                center: [50.0, -50.0, 32.0],
            },
            AasArea {
                area_num: 3,
                num_faces: 2,
                first_face: 6,
                mins: [-100.0, 0.0, 0.0],
                maxs: [0.0, 100.0, 64.0],
                center: [-50.0, 50.0, 32.0],
            },
            AasArea {
                area_num: 4,
                num_faces: 1,
                first_face: 8,
                mins: [-100.0, -100.0, 0.0],
                maxs: [0.0, 0.0, 64.0],
                center: [-50.0, -50.0, 32.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            AasAreaSettings {
                contents: AREACONTENTS_TELEPORTER,
                area_flags: AREA_GROUNDED | AREA_BRIDGE,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 2,
                first_reachable_area: 1,
            },
            AasAreaSettings {
                contents: AREACONTENTS_CLUSTERPORTAL
                    | AREACONTENTS_LAVA
                    | AREACONTENTS_DONOTENTER
                    | AREACONTENTS_WATER,
                area_flags: AREA_LIQUID | AREA_LADDER,
                presence_type: PRESENCE_CROUCH,
                cluster: -1,
                cluster_area_num: 0,
                num_reachable_areas: 2,
                first_reachable_area: 3,
            },
            AasAreaSettings {
                contents: AREACONTENTS_SLIME | AREACONTENTS_JUMPPAD,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 2,
                cluster_area_num: 0,
                num_reachable_areas: 1,
                first_reachable_area: 5,
            },
            AasAreaSettings {
                contents: AREACONTENTS_WATER,
                area_flags: AREA_LIQUID,
                presence_type: PRESENCE_NONE,
                cluster: 0,
                cluster_area_num: 0,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
        ],
        reachability: vec![
            AasReachability::default(),
            AasReachability {
                area_num: 2,
                face_num: 1,
                edge_num: 1,
                start: [50.0, 10.0, 1.0],
                end: [50.0, -10.0, 1.0],
                travel_type: TRAVEL_WALK,
                travel_time: 20,
            },
            AasReachability {
                area_num: 2,
                face_num: 7,
                edge_num: 0,
                start: [40.0, 10.0, 1.0],
                end: [40.0, -10.0, 1.0],
                travel_type: TRAVEL_ELEVATOR | TRAVELFLAG_NOTTEAM1,
                travel_time: 50,
            },
            AasReachability {
                area_num: 3,
                face_num: (0x0042 << 16) | 7,
                edge_num: 0,
                start: [10.0, -10.0, 1.0],
                end: [-10.0, 10.0, 1.0],
                travel_type: TRAVEL_FUNCBOB,
                travel_time: 60,
            },
            AasReachability {
                area_num: 1,
                face_num: (0x0011 << 16) | 9,
                edge_num: 0,
                start: [10.0, -10.0, 1.0],
                end: [10.0, 10.0, 1.0],
                travel_type: TRAVEL_FUNCBOB | TRAVELFLAG_NOTTEAM2,
                travel_time: 65,
            },
            AasReachability {
                area_num: 2,
                face_num: 7,
                edge_num: 0,
                start: [-10.0, 10.0, 1.0],
                end: [10.0, -10.0, 1.0],
                travel_type: TRAVEL_ELEVATOR,
                travel_time: 55,
            },
        ],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: p_z,
                children: [2, 0],
            },
            AasNode {
                plane_num: p_x,
                children: [3, 4],
            },
            AasNode {
                plane_num: p_y,
                children: [-1, -2],
            },
            AasNode {
                plane_num: p_y,
                children: [-3, -4],
            },
        ],
        portals: vec![
            AasPortal::default(),
            AasPortal {
                area_num: 2,
                front_cluster: 1,
                back_cluster: 2,
                cluster_area_num: [1, 1],
            },
        ],
        portal_index: vec![1, 1],
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 2,
                num_reachability_areas: 2,
                num_portals: 1,
                first_portal: 0,
            },
            AasCluster {
                num_areas: 2,
                num_reachability_areas: 2,
                num_portals: 1,
                first_portal: 1,
            },
        ],
    }
}

fn best_reachable_test_world() -> AasWorld {
    let mut planes = Vec::new();
    let p_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);
    let p_wall = plane_pair(&mut planes, [1.0, 0.0, 0.0], 0.0, 0);
    let p_split_x = plane_pair(&mut planes, [1.0, 0.0, 0.0], 100.0, 0);
    let p_split_y = plane_pair(&mut planes, [0.0, 1.0, 0.0], 0.0, 1);

    build_world(
        AasData {
            version: AAS_VERSION,
            bsp_checksum: 0,
            bboxes: vec![AasBBox::default()],
            vertices: vec![[0.0; 3]],
            planes,
            edges: vec![AasEdge::default()],
            edge_index: vec![0],
            faces: vec![AasFace::default()],
            face_index: vec![0],
            areas: vec![
                AasArea::default(),
                AasArea {
                    area_num: 1,
                    mins: [0.0, 0.0, 0.0],
                    maxs: [100.0, 200.0, 200.0],
                    center: [50.0, 100.0, 32.0],
                    ..AasArea::default()
                },
                AasArea {
                    area_num: 2,
                    mins: [100.0, -200.0, 0.0],
                    maxs: [300.0, 200.0, 200.0],
                    center: [200.0, 0.0, 32.0],
                    ..AasArea::default()
                },
                AasArea {
                    area_num: 3,
                    mins: [0.0, -200.0, 0.0],
                    maxs: [100.0, 0.0, 200.0],
                    center: [50.0, -100.0, 32.0],
                    ..AasArea::default()
                },
            ],
            area_settings: vec![
                AasAreaSettings::default(),
                AasAreaSettings {
                    area_flags: AREA_GROUNDED,
                    presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                    cluster: 1,
                    cluster_area_num: 0,
                    ..AasAreaSettings::default()
                },
                AasAreaSettings {
                    area_flags: AREA_GROUNDED,
                    presence_type: PRESENCE_NORMAL,
                    cluster: 1,
                    cluster_area_num: 1,
                    ..AasAreaSettings::default()
                },
                AasAreaSettings {
                    area_flags: 0,
                    presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                    cluster: 1,
                    cluster_area_num: 2,
                    ..AasAreaSettings::default()
                },
            ],
            reachability: vec![AasReachability::default()],
            nodes: vec![
                AasNode::default(),
                AasNode {
                    plane_num: p_floor,
                    children: [2, 0],
                },
                AasNode {
                    plane_num: p_wall,
                    children: [3, 0],
                },
                AasNode {
                    plane_num: p_split_x,
                    children: [-2, 4],
                },
                AasNode {
                    plane_num: p_split_y,
                    children: [-1, -3],
                },
            ],
            portals: vec![AasPortal::default()],
            portal_index: Vec::new(),
            clusters: vec![
                AasCluster::default(),
                AasCluster {
                    num_areas: 3,
                    num_reachability_areas: 0,
                    num_portals: 0,
                    first_portal: 0,
                },
            ],
        },
        "best_reachable_world",
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "constructs synthetic two-pad + open-air world for jump pad simulation"
)]
fn jump_pad_test_world() -> AasWorld {
    let mut geo = GeometryBuilder::new();
    let p_floor = plane_pair(&mut geo.planes, [0.0, 0.0, 1.0], 0.0, 2);
    let p_mid_z = plane_pair(&mut geo.planes, [0.0, 0.0, 1.0], 64.0, 2);
    let p_split_x = plane_pair(&mut geo.planes, [1.0, 0.0, 0.0], 0.0, 0);

    let (a1_first, a1_count) = geo.add_box(1, [-20.0, -32.0, 0.0], [0.0, 32.0, 64.0]);
    let (a2_first, a2_count) = geo.add_box(2, [0.0, -32.0, 0.0], [60.0, 32.0, 64.0]);

    build_world(
        AasData {
            version: AAS_VERSION,
            bsp_checksum: 0,
            bboxes: vec![AasBBox::default()],
            vertices: geo.vertices,
            planes: geo.planes,
            edges: geo.edges,
            edge_index: geo.edge_index,
            faces: geo.faces,
            face_index: geo.face_index,
            areas: vec![
                AasArea::default(),
                AasArea {
                    area_num: 1,
                    num_faces: a1_count,
                    first_face: a1_first,
                    mins: [-20.0, -32.0, 0.0],
                    maxs: [0.0, 32.0, 64.0],
                    center: [-10.0, 0.0, 32.0],
                },
                AasArea {
                    area_num: 2,
                    num_faces: a2_count,
                    first_face: a2_first,
                    mins: [0.0, -32.0, 0.0],
                    maxs: [60.0, 32.0, 64.0],
                    center: [30.0, 0.0, 32.0],
                },
                AasArea {
                    area_num: 3,
                    num_faces: 0,
                    first_face: 0,
                    mins: [-500.0, -500.0, 64.0],
                    maxs: [1000.0, 500.0, 1000.0],
                    center: [200.0, 0.0, 300.0],
                },
            ],
            area_settings: vec![
                AasAreaSettings::default(),
                AasAreaSettings {
                    contents: AREACONTENTS_JUMPPAD,
                    area_flags: AREA_GROUNDED,
                    presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                    cluster: 1,
                    cluster_area_num: 0,
                    ..AasAreaSettings::default()
                },
                AasAreaSettings {
                    contents: AREACONTENTS_JUMPPAD,
                    area_flags: AREA_GROUNDED,
                    presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                    cluster: 1,
                    cluster_area_num: 1,
                    ..AasAreaSettings::default()
                },
                AasAreaSettings {
                    contents: 0,
                    area_flags: 0,
                    presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                    cluster: 1,
                    cluster_area_num: 2,
                    ..AasAreaSettings::default()
                },
            ],
            reachability: vec![AasReachability::default()],
            nodes: vec![
                AasNode::default(),
                AasNode {
                    plane_num: p_floor,
                    children: [2, 0],
                },
                AasNode {
                    plane_num: p_mid_z,
                    children: [-3, 3],
                },
                AasNode {
                    plane_num: p_split_x,
                    children: [-2, -1],
                },
            ],
            portals: vec![AasPortal::default()],
            portal_index: Vec::new(),
            clusters: vec![
                AasCluster::default(),
                AasCluster {
                    num_areas: 3,
                    num_reachability_areas: 0,
                    num_portals: 0,
                    first_portal: 0,
                },
            ],
        },
        "jumppad_world",
    )
}

#[test]
fn area_flag_and_content_predicates_match_settings() {
    let world = build_world(two_cluster_world_data(), "two_cluster_world");
    let a1 = world.area_id(1).expect("area 1 exists");
    let a2 = world.area_id(2).expect("area 2 exists");
    let a3 = world.area_id(3).expect("area 3 exists");
    let a4 = world.area_id(4).expect("area 4 exists");

    assert_eq!(aas_area_reachability(&world, a1), 2, "area 1 reach count");
    assert!(aas_area_grounded(&world, a1), "area 1 is grounded");
    assert!(aas_area_teleporter(&world, a1), "area 1 is teleporter");
    assert!(!aas_area_swim(&world, a1), "area 1 is not swim");
    assert!(!aas_area_liquid(&world, a1), "area 1 is not liquid");
    assert!(!aas_area_crouch(&world, a1), "area 1 allows standing");
    assert!(!aas_area_ladder(&world, a1), "area 1 has no ladder");
    assert!(!aas_area_jump_pad(&world, a1), "area 1 is not jump pad");
    assert!(
        !aas_area_do_not_enter(&world, a1),
        "area 1 is not donotenter"
    );
    assert!(
        !aas_area_cluster_portal(&world, a1),
        "area 1 is not cluster portal"
    );
    assert_eq!(aas_area_cluster(&world, a1), Some(1), "area 1 cluster");
    assert_eq!(
        aas_area_presence_type(&world, a1),
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        "area 1 presence"
    );
    assert_eq!(
        aas_area_contents(&world, a1),
        AREACONTENTS_TELEPORTER,
        "area 1 contents"
    );
    assert_eq!(
        aas_area_flags(&world, a1),
        AREA_GROUNDED | AREA_BRIDGE,
        "area 1 flags"
    );

    assert_eq!(aas_area_reachability(&world, a2), 2, "area 2 reach count");
    assert!(aas_area_swim(&world, a2), "area 2 is swim");
    assert!(aas_area_liquid(&world, a2), "area 2 is liquid");
    assert!(aas_area_lava(&world, a2), "area 2 has lava");
    assert!(!aas_area_slime(&world, a2), "area 2 has no slime");
    assert!(aas_area_crouch(&world, a2), "area 2 is crouch-only");
    assert!(aas_area_ladder(&world, a2), "area 2 has ladder");
    assert!(aas_area_do_not_enter(&world, a2), "area 2 is donotenter");
    assert!(
        aas_area_cluster_portal(&world, a2),
        "area 2 is cluster portal"
    );
    assert_eq!(aas_area_cluster(&world, a2), Some(-1), "area 2 is portal 1");

    assert_eq!(aas_area_reachability(&world, a3), 1, "area 3 reach count");
    assert!(aas_area_slime(&world, a3), "area 3 has slime");
    assert!(aas_area_jump_pad(&world, a3), "area 3 is jump pad");
    assert!(aas_area_grounded(&world, a3), "area 3 is grounded");
    assert!(
        !aas_area_crouch(&world, a3),
        "area 3 allows normal presence"
    );
    assert_eq!(aas_area_cluster(&world, a3), Some(2), "area 3 cluster");

    assert_eq!(aas_area_reachability(&world, a4), 0, "area 4 reach count");
    assert_eq!(aas_area_cluster(&world, a4), Some(0), "area 4 unclustered");
}

#[test]
fn area_predicates_oob_point_presence_and_searches() {
    let world = build_world(two_cluster_world_data(), "two_cluster_world");
    let a1 = world.area_id(1).expect("area 1");
    let a2 = world.area_id(2).expect("area 2");
    let a3 = world.area_id(3).expect("area 3");
    let a4 = world.area_id(4).expect("area 4");
    let oob = AreaId::new(999).expect("valid positive AreaId");

    assert_eq!(
        aas_point_presence_type(&world, [10.0, 10.0, 10.0]),
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        "point inside area 1"
    );
    assert_eq!(
        aas_point_presence_type(&world, [10.0, -10.0, 10.0]),
        PRESENCE_CROUCH,
        "point inside crouch-only area 2"
    );
    assert_eq!(
        aas_point_presence_type(&world, [10.0, 10.0, -5.0]),
        PRESENCE_NONE,
        "point in solid returns PRESENCE_NONE"
    );

    assert_eq!(aas_area_reachability(&world, oob), 0, "oob reach count");
    assert!(!aas_area_grounded(&world, oob), "oob grounded false");
    assert!(!aas_area_swim(&world, oob), "oob swim false");
    assert!(!aas_area_crouch(&world, oob), "oob crouch false");
    assert!(!aas_area_ladder(&world, oob), "oob ladder false");
    assert!(!aas_area_jump_pad(&world, oob), "oob jump pad false");
    assert!(!aas_area_do_not_enter(&world, oob), "oob donotenter false");
    assert_eq!(aas_area_cluster(&world, oob), None, "oob cluster None");
    assert_eq!(aas_area_presence_type(&world, oob), 0, "oob presence 0");
    assert_eq!(aas_area_contents(&world, oob), 0, "oob contents 0");
    assert_eq!(aas_area_flags(&world, oob), 0, "oob flags 0");

    assert_eq!(
        find_areas_with_contents(&world, 0),
        Vec::new(),
        "zero contents mask returns empty"
    );
    assert_eq!(
        find_areas_with_contents(&world, AREACONTENTS_WATER),
        vec![a2, a4],
        "water areas"
    );
    assert_eq!(
        find_areas_with_contents(&world, AREACONTENTS_JUMPPAD),
        vec![a3],
        "jump pad areas"
    );
    assert_eq!(
        find_areas_with_flags(&world, 0),
        Vec::new(),
        "zero flags mask returns empty"
    );
    assert_eq!(
        find_areas_with_flags(&world, AREA_GROUNDED),
        vec![a1, a3],
        "grounded areas"
    );
}

#[test]
fn face_area_and_ground_face_area_compute_exact_polygon_areas() {
    let world = build_world(two_cluster_world_data(), "geometry_world");
    let a1 = world.area_id(1).expect("area 1");
    let a2 = world.area_id(2).expect("area 2");
    let a3 = world.area_id(3).expect("area 3");

    assert_approx(aas_face_area(&world, 1), 100.0, 1e-4, "10x10 square face");
    assert_approx(aas_face_area(&world, 2), 24.0, 1e-4, "6x8 triangle face");
    assert_approx(aas_face_area(&world, 3), 100.0, 1e-4, "10x10 ladder face");
    assert_approx(aas_face_area(&world, 0), 0.0, 1e-6, "dummy face 0");
    assert_approx(aas_face_area(&world, 999), 0.0, 1e-6, "oob face");

    let sq_center = aas_face_center(&world, 1).expect("square center exists");
    assert_approx(sq_center[0], 5.0, 1e-4, "square center x");
    assert_approx(sq_center[1], 5.0, 1e-4, "square center y");
    assert_approx(sq_center[2], 0.0, 1e-4, "square center z");
    let tri_center = aas_face_center(&world, 2).expect("triangle center exists");
    assert_approx(tri_center[0], 22.0, 1e-4, "triangle centroid x");
    assert_approx(tri_center[1], 8.0 / 3.0, 1e-4, "triangle centroid y");
    assert_eq!(
        aas_face_center(&world, 0),
        None,
        "dummy face 0 has no center"
    );

    assert_approx(
        aas_area_ground_face_area(&world, a1),
        124.0,
        1e-4,
        "area 1 sums square + triangle ground faces only",
    );
    assert_approx(
        aas_area_ground_face_area(&world, a2),
        100.0,
        1e-4,
        "area 2 ground face area",
    );
    assert_approx(
        aas_area_ground_face_area(&world, a3),
        0.0,
        1e-6,
        "area 3 has no ground faces",
    );
}

#[test]
fn area_volume_computes_exact_box_volume() {
    let mut geo = GeometryBuilder::new();
    let (first_face, num_faces) = geo.add_box(1, [10.0, 20.0, 30.0], [20.0, 40.0, 60.0]);
    let box_world = build_world(
        AasData {
            version: AAS_VERSION,
            bsp_checksum: 0,
            bboxes: vec![AasBBox::default()],
            vertices: geo.vertices,
            planes: geo.planes,
            edges: geo.edges,
            edge_index: geo.edge_index,
            faces: geo.faces,
            face_index: geo.face_index,
            areas: vec![
                AasArea::default(),
                AasArea {
                    area_num: 1,
                    num_faces,
                    first_face,
                    mins: [10.0, 20.0, 30.0],
                    maxs: [20.0, 40.0, 60.0],
                    center: [15.0, 30.0, 45.0],
                },
            ],
            area_settings: vec![AasAreaSettings::default(), AasAreaSettings::default()],
            reachability: vec![AasReachability::default()],
            nodes: vec![
                AasNode::default(),
                AasNode {
                    plane_num: 0,
                    children: [-1, 0],
                },
            ],
            portals: vec![AasPortal::default()],
            portal_index: Vec::new(),
            clusters: vec![AasCluster::default()],
        },
        "box_volume_world",
    );
    let box_area = box_world.area_id(1).expect("box area 1");
    assert_approx(
        aas_area_volume(&box_world, box_area),
        6000.0,
        1e-2,
        "10x20x30 box volume",
    );
    assert_approx(
        aas_area_ground_face_area(&box_world, box_area),
        200.0,
        1e-4,
        "10x20 bottom ground face area",
    );
}

#[test]
fn best_reachable_area_probes_direct_fudge_startsolid_and_bbox_fallback() {
    let world = best_reachable_test_world();
    let a1 = world.area_id(1).expect("area 1");
    let a2 = world.area_id(2).expect("area 2");
    let a3 = world.area_id(3).expect("area 3");

    // 1. Direct hit 30 units above floor -> drops onto floor near z = 0
    let direct = aas_best_reachable_area(&world, [50.0, 50.0, 30.0], ITEM_MINS, ITEM_MAXS)
        .expect("direct probe should succeed");
    assert_eq!(direct.area, a1, "direct probe lands in area 1");
    assert!(
        direct.goal_origin[2] < 1.0 && direct.goal_origin[2] >= 0.0,
        "ground drop should settle near z=0, got {:?}",
        direct.goal_origin
    );

    // 2. Slightly inside wall at x = -10 (within +/-16 fudge window) -> nudged into area 1
    let nudged = aas_best_reachable_area(&world, [-10.0, 50.0, 20.0], ITEM_MINS, ITEM_MAXS)
        .expect("fudge probe should recover area 1");
    assert_eq!(nudged.area, a1, "nudged probe recovers area 1");
    assert!(
        nudged.goal_origin[0] > 0.0 && nudged.goal_origin[2] < 1.0,
        "nudged point should enter open space and drop to floor, got {:?}",
        nudged.goal_origin
    );

    // 3. Slightly below floor at z = -10 (within +16 upward Z fudge window) -> recovered
    let below_floor = aas_best_reachable_area(&world, [50.0, 50.0, -10.0], ITEM_MINS, ITEM_MAXS)
        .expect("upward Z fudge probe should recover area 1");
    assert_eq!(below_floor.area, a1, "upward fudge finds area 1");

    // 4. Inside Area 2 (lacks PRESENCE_CROUCH -> trace_client_bbox startsolid)
    let start_solid = aas_best_reachable_area(&world, [150.0, 10.0, 25.0], ITEM_MINS, ITEM_MAXS)
        .expect("startsolid branch should return found area");
    assert_eq!(start_solid.area, a2, "startsolid returns area 2");
    assert_approx(
        start_solid.goal_origin[2],
        25.25,
        1e-4,
        "startsolid keeps start[2] + 0.25",
    );

    // 5. Deep in solid wall at x = -25 (outside fudge), bbox fallback prefers grounded a1 over air a3
    let origin_wall = [-25.0, -5.0, 20.0];
    let fallback = aas_best_reachable_area(
        &world,
        origin_wall,
        [-15.0, -20.0, -15.0],
        [30.0, 20.0, 15.0],
    )
    .expect("bbox fallback should find overlapping grounded area");
    assert_eq!(
        fallback.area, a1,
        "bbox fallback prefers grounded a1 over air a3"
    );
    assert_eq!(
        fallback.goal_origin, origin_wall,
        "bbox fallback preserves origin"
    );

    // 6. Far inside solid -> None
    assert_eq!(
        aas_best_reachable_area(&world, [-500.0, 0.0, -500.0], ITEM_MINS, ITEM_MAXS),
        None,
        "point completely buried in solid returns None"
    );

    // Link area priority checks
    assert_eq!(
        aas_best_reachable_link_area(&world, &[a3, a1]),
        Some(a1),
        "link area prefers grounded a1 over air a3"
    );
    assert_eq!(
        aas_best_reachable_link_area(&world, &[a3]),
        Some(a3),
        "link area falls back to first non-grounded area"
    );
    assert_eq!(
        aas_best_reachable_link_area(&world, &[]),
        None,
        "empty link list returns None"
    );
}

#[test]
fn jump_pad_info_and_triggers_select_largest_jump_pad_area() {
    let world = jump_pad_test_world();
    let settings = AasMoveSettings::default();
    let a1 = world.area_id(1).expect("area 1");
    let a2 = world.area_id(2).expect("area 2");
    assert!(
        aas_area_volume(&world, a2) > aas_area_volume(&world, a1),
        "area 2 must have strictly larger volume than area 1"
    );

    let invalid_trigger = JumpPadTrigger {
        abs_mins: [-16.0, -16.0, 0.0],
        abs_maxs: [32.0, 16.0, 16.0],
        target_origin: [200.0, 0.0, 4.0],
    };
    assert_eq!(
        aas_get_jump_pad_info(&world, &settings, &invalid_trigger),
        None,
        "target below trigger center should fail"
    );

    let trigger = JumpPadTrigger {
        abs_mins: [-16.0, -16.0, 0.0],
        abs_maxs: [32.0, 16.0, 16.0],
        target_origin: [208.0, 0.0, 208.0],
    };
    let info = aas_get_jump_pad_info(&world, &settings, &trigger).expect("valid jump pad info");
    let expected_time = (200.0_f32 / 400.0_f32).sqrt();
    assert_approx(
        info.velocity[2],
        expected_time * 800.0_f32,
        0.5,
        "launch vertical velocity",
    );
    assert!(
        info.velocity[0] > 200.0,
        "launch horizontal velocity should point along +X, got {:?}",
        info.velocity
    );

    // Floating item placed along the discrete 10 Hz flight arc (passes near z ~= 165 at x = 150)
    let chosen = aas_best_reachable_from_jumppad_triggers(
        &world,
        &settings,
        &[trigger],
        [150.0, 0.0, 165.0],
        ITEM_MINS,
        ITEM_MAXS,
    );
    assert_eq!(
        chosen,
        Some(a2),
        "reachable floating target should pick larger-volume jump pad area 2"
    );

    let missed = aas_best_reachable_from_jumppad_triggers(
        &world,
        &settings,
        &[trigger],
        [-400.0, 400.0, 200.0],
        ITEM_MINS,
        ITEM_MAXS,
    );
    assert_eq!(missed, None, "unreachable target behind pad returns None");
}

#[test]
fn travel_flag_conversions_and_reachability_lookups_match_c() {
    let cases = [
        (TRAVEL_INVALID, TFL_INVALID),
        (TRAVEL_WALK, TFL_WALK),
        (TRAVEL_CROUCH, TFL_CROUCH),
        (TRAVEL_BARRIERJUMP, TFL_BARRIERJUMP),
        (TRAVEL_JUMP, TFL_JUMP),
        (TRAVEL_LADDER, TFL_LADDER),
        (TRAVEL_WALKOFFLEDGE, TFL_WALKOFFLEDGE),
        (TRAVEL_SWIM, TFL_SWIM),
        (TRAVEL_WATERJUMP, TFL_WATERJUMP),
        (TRAVEL_TELEPORT, TFL_TELEPORT),
        (TRAVEL_ELEVATOR, TFL_ELEVATOR),
        (TRAVEL_ROCKETJUMP, TFL_ROCKETJUMP),
        (TRAVEL_BFGJUMP, TFL_BFGJUMP),
        (TRAVEL_GRAPPLEHOOK, TFL_GRAPPLEHOOK),
        (TRAVEL_DOUBLEJUMP, TFL_DOUBLEJUMP),
        (TRAVEL_RAMPJUMP, TFL_RAMPJUMP),
        (TRAVEL_STRAFEJUMP, TFL_STRAFEJUMP),
        (TRAVEL_JUMPPAD, TFL_JUMPPAD),
        (TRAVEL_FUNCBOB, TFL_FUNCBOB),
        (TRAVEL_WALK | TRAVELFLAG_NOTTEAM1, TFL_WALK | TFL_NOTTEAM1),
        (
            TRAVEL_JUMPPAD | TRAVELFLAG_NOTTEAM2,
            TFL_JUMPPAD | TFL_NOTTEAM2,
        ),
        (
            TRAVEL_TELEPORT | TRAVELFLAG_NOTTEAM1 | TRAVELFLAG_NOTTEAM2,
            TFL_TELEPORT | TFL_NOTTEAM1 | TFL_NOTTEAM2,
        ),
        (0, TFL_INVALID),
        (20, TFL_INVALID),
        (MAX_TRAVELTYPES, TFL_INVALID),
        (MAX_TRAVELTYPES | TRAVELFLAG_NOTTEAM1, TFL_INVALID),
        (-1, TFL_INVALID),
    ];
    for (travel_type, expected) in cases {
        assert_eq!(
            aas_travel_flag_for_type(travel_type),
            expected,
            "travel_type={travel_type:#x}"
        );
    }

    let world = build_world(two_cluster_world_data(), "reach_lookup_world");
    assert_eq!(
        aas_reachability_from_num(&world, 0),
        None,
        "dummy reachability 0 returns None"
    );
    assert_eq!(
        aas_reachability_from_num(&world, 999),
        None,
        "oob reachability returns None"
    );
    let r1 = aas_reachability_from_num(&world, 1).expect("reachability 1 exists");
    assert_eq!(r1.area_num, 2, "reachability 1 leads to area 2");
    assert_eq!(r1.travel_type, TRAVEL_WALK, "reachability 1 is TRAVEL_WALK");

    let mut found_model_7 = Vec::new();
    let mut cursor = 0_usize;
    while let Some(next) = aas_next_model_reachability(&world, cursor, 7) {
        found_model_7.push(next);
        cursor = next;
    }
    assert_eq!(
        found_model_7,
        vec![2, 3, 5],
        "model 7 reachabilities should include elevator and masked funcbob entries"
    );
    assert_eq!(
        aas_next_model_reachability(&world, 0, 9),
        Some(4),
        "model 9 funcbob at index 4"
    );
    assert_eq!(
        aas_next_model_reachability(&world, 4, 9),
        None,
        "no more model 9 entries"
    );
    assert_eq!(
        aas_next_model_reachability(&world, 0, 99),
        None,
        "missing model returns None"
    );
    assert_eq!(
        aas_next_model_reachability(&world, usize::MAX, 7),
        None,
        "overflowing cursor returns None"
    );
}

#[test]
fn cluster_portal_queries_and_connectivity_work() {
    let world = build_world(two_cluster_world_data(), "valid_clusters");
    let a1 = world.area_id(1).expect("area 1");
    let a2 = world.area_id(2).expect("area 2");
    let a3 = world.area_id(3).expect("area 3");
    let a4 = world.area_id(4).expect("area 4");

    let summary = verify_cluster_portal_integrity(&world)
        .unwrap_or_else(|errs| panic!("valid world should pass integrity: {errs:?}"));
    assert_eq!(summary.num_clusters, 2, "2 clusters");
    assert_eq!(summary.num_portals, 1, "1 portal");
    assert_eq!(summary.num_clustered_areas, 2, "2 clustered areas");
    assert_eq!(summary.num_portal_areas, 1, "1 portal area");
    assert_eq!(summary.num_unclustered_areas, 1, "1 unclustered area");

    assert_eq!(cluster_portals(&world, 0), None, "cluster 0 is dummy");
    assert_eq!(
        cluster_portals(&world, 1),
        Some(&[1][..]),
        "cluster 1 portals"
    );
    assert_eq!(
        cluster_portals(&world, 2),
        Some(&[1][..]),
        "cluster 2 portals"
    );
    assert_eq!(
        cluster_portal_areas(&world, 1),
        vec![a2],
        "cluster 1 portal area"
    );
    assert_eq!(cluster_area_count(&world, 1), Some(2), "cluster 1 count");
    assert_eq!(
        cluster_reachability_area_count(&world, 1),
        Some(2),
        "cluster 1 reach count"
    );
    assert_eq!(cluster_area_count(&world, 0), None, "cluster 0 count None");
    assert_eq!(cluster_areas(&world, 1), vec![a1], "cluster 1 members");
    assert_eq!(cluster_areas(&world, 2), vec![a3], "cluster 2 members");

    let pc = portal_clusters(&world, 1).expect("portal 1 exists");
    assert_eq!(
        pc,
        PortalClusters {
            portal_num: 1,
            area: a2,
            front_cluster: 1,
            back_cluster: 2,
        },
        "portal 1 summary"
    );
    assert!(pc.connects(1), "portal connects cluster 1");
    assert!(pc.connects(2), "portal connects cluster 2");
    assert!(!pc.connects(3), "portal does not connect cluster 3");
    assert_eq!(pc.other_cluster(1), Some(2), "opposite of 1 is 2");
    assert_eq!(pc.other_cluster(2), Some(1), "opposite of 2 is 1");
    assert_eq!(pc.other_cluster(3), None, "unrelated cluster returns None");
    assert_eq!(portal_clusters(&world, 0), None, "portal 0 is dummy");
    assert_eq!(portal_for_area(&world, a2), Some(pc), "portal by area");
    assert_eq!(portal_for_area(&world, a1), None, "non-portal returns None");

    assert_eq!(connected_clusters(&world, 1), vec![2], "c1 -> [2]");
    assert_eq!(connected_clusters(&world, 2), vec![1], "c2 -> [1]");
    assert!(are_clusters_connected(&world, 1, 2), "c1 reaches c2");
    assert!(are_clusters_connected(&world, 1, 1), "c1 reaches itself");
    assert!(
        !are_clusters_connected(&world, 0, 1),
        "dummy c0 disconnected"
    );

    assert!(
        !aas_connected_areas(&world, &[]),
        "empty slice disconnected"
    );
    assert!(aas_connected_areas(&world, &[a1]), "single area connected");
    assert!(
        aas_connected_areas(&world, &[a1, a2, a3]),
        "areas 1-2-3 share non-solid faces"
    );
    assert!(
        !aas_connected_areas(&world, &[a3, a4]),
        "face 5 between area 3 and 4 is FACE_SOLID"
    );
}

#[test]
fn cluster_portal_integrity_detects_corruption() {
    // 1. Portal connects cluster to itself
    let mut bad_same = two_cluster_world_data();
    bad_same.portals[1].back_cluster = 1;
    bad_same.clusters[2].num_portals = 0;
    bad_same.clusters[2].num_areas = 1;
    bad_same.clusters[2].num_reachability_areas = 1;
    let errs = verify_cluster_portal_integrity(&build_world(bad_same, "bad_same"))
        .expect_err("self-loop portal must fail integrity");
    assert!(
        errs.iter().any(|e| matches!(
            e,
            ClusterIntegrityError::PortalSameCluster {
                portal_num: 1,
                cluster: 1
            }
        )),
        "expected PortalSameCluster, got {errs:?}"
    );

    // 2. Portal area missing AREACONTENTS_CLUSTERPORTAL
    let mut bad_flag = two_cluster_world_data();
    bad_flag.area_settings[2].contents &= !AREACONTENTS_CLUSTERPORTAL;
    let errs = verify_cluster_portal_integrity(&build_world(bad_flag, "bad_flag"))
        .expect_err("missing portal flag must fail integrity");
    assert!(
        errs.iter().any(|e| matches!(
            e,
            ClusterIntegrityError::PortalAreaMissingFlag {
                portal_num: 1,
                area_num: 2
            }
        )),
        "expected PortalAreaMissingFlag, got {errs:?}"
    );

    // 3. Direct reachability crossing from cluster 1 to cluster 2
    let mut bad_cross = two_cluster_world_data();
    bad_cross.reachability[1].area_num = 3;
    let errs = verify_cluster_portal_integrity(&build_world(bad_cross, "bad_cross"))
        .expect_err("cross-cluster reachability must fail integrity");
    assert!(
        errs.iter().any(|e| matches!(
            e,
            ClusterIntegrityError::CrossClusterReachability {
                from_area: 1,
                from_cluster: 1,
                to_area: 3,
                to_cluster: 2
            }
        )),
        "expected CrossClusterReachability, got {errs:?}"
    );

    // 4. Cluster missing portal in portal_index
    let mut bad_missing = two_cluster_world_data();
    bad_missing.clusters[2].num_portals = 0;
    let errs = verify_cluster_portal_integrity(&build_world(bad_missing, "bad_missing"))
        .expect_err("missing cluster portal entry must fail integrity");
    assert!(
        errs.iter().any(|e| matches!(
            e,
            ClusterIntegrityError::ClusterMissingPortal {
                cluster_num: 2,
                portal_num: 1
            }
        )),
        "expected ClusterMissingPortal, got {errs:?}"
    );
    assert!(
        errs.iter().any(|e| matches!(
            e,
            ClusterIntegrityError::ClusterAreaCountMismatch { cluster_num: 2, .. }
        )),
        "expected ClusterAreaCountMismatch, got {errs:?}"
    );

    // 5. Duplicate cluster-local ordinal inside cluster 1
    let mut bad_ord = two_cluster_world_data();
    bad_ord.portals[1].cluster_area_num[0] = 0;
    let errs = verify_cluster_portal_integrity(&build_world(bad_ord, "bad_ord"))
        .expect_err("duplicate cluster_area_num must fail integrity");
    assert!(
        errs.iter().any(|e| matches!(
            e,
            ClusterIntegrityError::ClusterLocalOrdinalInvalid {
                cluster_num: 1,
                ordinal: 0,
                ..
            }
        )),
        "expected ClusterLocalOrdinalInvalid, got {errs:?}"
    );
}

// ============================================================================
// Real Quake III Arena asset tests (`q3dm1` and `q3dm17`)
// ============================================================================

struct ParsedEntity {
    classname: String,
    origin: Option<[f32; 3]>,
    spawnflags: i32,
}

fn parse_entities(entity_string: &str) -> Vec<ParsedEntity> {
    let mut parser = Parser::new();
    parser.begin_parse_session(b"entdata");
    let mut cursor = Some(entity_string.as_bytes());
    let mut out = Vec::new();

    loop {
        let token = parser.parse(&mut cursor);
        if token.is_empty() {
            break;
        }
        if token != b"{" {
            continue;
        }
        let mut classname = String::new();
        let mut origin = None;
        let mut spawnflags = 0_i32;
        loop {
            let key = parser.parse(&mut cursor);
            if key.is_empty() || key == b"}" {
                break;
            }
            let val = parser.parse(&mut cursor);
            if val.is_empty() {
                break;
            }
            let key_str = String::from_utf8_lossy(&key);
            let val_str = String::from_utf8_lossy(&val);
            match key_str.as_ref() {
                "classname" => classname = val_str.into_owned(),
                "origin" => {
                    let mut parts = val_str.split_whitespace();
                    if let (Some(x), Some(y), Some(z)) = (parts.next(), parts.next(), parts.next())
                        && let (Ok(fx), Ok(fy), Ok(fz)) =
                            (x.parse::<f32>(), y.parse::<f32>(), z.parse::<f32>())
                    {
                        origin = Some([fx, fy, fz]);
                    }
                }
                "spawnflags" => {
                    spawnflags = val_str.trim().parse::<i32>().unwrap_or(0);
                }
                _ => {}
            }
        }
        if !classname.is_empty() {
            out.push(ParsedEntity {
                classname,
                origin,
                spawnflags,
            });
        }
    }
    out
}

fn is_spawn_classname(classname: &str) -> bool {
    classname == "info_player_deathmatch" || classname == "info_player_start"
}

fn is_item_classname(classname: &str) -> bool {
    classname.starts_with("item_")
        || classname.starts_with("weapon_")
        || classname.starts_with("ammo_")
        || classname.starts_with("holdable_")
}

fn load_real_map(map_name: &str) -> Option<(AasWorld, ClipMap)> {
    let basedir = Path::new(Q3A_BASEQ3_DIR);
    if !basedir.exists() {
        eprintln!("skipping real Q3A test for {map_name}: {Q3A_BASEQ3_DIR} absent");
        return None;
    }
    let paks =
        PakSet::open(basedir).unwrap_or_else(|err| panic!("open Q3A baseq3 pak archives: {err}"));
    let world = AasWorld::load_map_from_pak(&paks, map_name, MapChecksumMode::VerifyAgainstBsp)
        .unwrap_or_else(|err| panic!("failed to load {map_name}.aas: {err}"));
    let bsp_path = format!("maps/{map_name}.bsp");
    let bsp_bytes = paks
        .read_file(&bsp_path)
        .unwrap_or_else(|err| panic!("read BSP from pak: {err}"))
        .unwrap_or_else(|| panic!("missing {bsp_path}"));
    let clip_map =
        ClipMap::load(&bsp_bytes).unwrap_or_else(|err| panic!("failed to load {bsp_path}: {err}"));
    Some((world, clip_map))
}

#[test]
fn real_q3dm1_best_reachable_area_for_all_spawns_and_items() {
    let Some((world, clip_map)) = load_real_map("q3dm1") else {
        return;
    };

    let entities = parse_entities(&clip_map.entity_string);
    let mut spawn_count = 0_usize;
    let mut item_count = 0_usize;

    for ent in &entities {
        let Some(origin) = ent.origin else {
            continue;
        };
        let (mins, maxs, is_spawn) = if is_spawn_classname(&ent.classname) {
            (PLAYER_MINS, PLAYER_MAXS, true)
        } else if is_item_classname(&ent.classname) {
            (ITEM_MINS, ITEM_MAXS, false)
        } else {
            continue;
        };
        let resolved = aas_best_reachable_area(&world, origin, mins, maxs).unwrap_or_else(|| {
            panic!(
                "q3dm1 entity {} at {origin:?} must resolve to a reachable AAS area",
                ent.classname
            )
        });
        assert!(
            aas_area_reachability(&world, resolved.area) > 0,
            "q3dm1 entity {} area {} should have outgoing reachabilities",
            ent.classname,
            resolved.area
        );
        assert!(
            resolved.goal_origin.iter().all(|c| c.is_finite()),
            "q3dm1 entity {} goal_origin must be finite",
            ent.classname
        );
        if is_spawn {
            spawn_count += 1;
        } else {
            item_count += 1;
        }
    }

    assert!(spawn_count >= 4, "q3dm1 should have multiple spawn points");
    assert!(item_count >= 10, "q3dm1 should have multiple item pickups");

    // Verify ground face area parity and travel flags on every reachability
    let grounded = find_areas_with_flags(&world, AREA_GROUNDED);
    assert!(!grounded.is_empty(), "q3dm1 must have grounded areas");
    for &area in &grounded {
        let garea = aas_area_ground_face_area(&world, area);
        assert!(
            garea.is_finite() && garea >= 0.0,
            "q3dm1 area {area} ground face area must be finite and non-negative"
        );
        assert_eq!(
            garea.to_bits(),
            world.area_ground_face_area(area).to_bits(),
            "q3dm1 area {area} ground face area must match AasWorld"
        );
    }

    for idx in 1..world.data().reachability.len() {
        let reach = aas_reachability_from_num(&world, idx)
            .unwrap_or_else(|| panic!("reachability {idx} must exist"));
        assert_ne!(
            aas_travel_flag_for_type(reach.travel_type),
            TFL_INVALID,
            "q3dm1 reachability {idx} travel_type {} should map to a valid TFL",
            reach.travel_type
        );
    }
    eprintln!(
        "q3dm1 verified: spawns={spawn_count}, items={item_count}, grounded={}, reachabilities={}",
        grounded.len(),
        world.data().reachability.len().saturating_sub(1),
    );
}

#[test]
fn real_q3dm1_and_q3dm17_cluster_portal_integrity() {
    for map_name in ["q3dm1", "q3dm17"] {
        let Some((world, _)) = load_real_map(map_name) else {
            return;
        };

        let summary = verify_cluster_portal_integrity(&world)
            .unwrap_or_else(|errs| panic!("{map_name} cluster-portal integrity failed: {errs:?}"));
        assert!(
            summary.num_clusters >= 1,
            "{map_name} must have at least 1 cluster"
        );

        for cluster_idx in 1..world.data().clusters.len() {
            let declared = cluster_area_count(&world, cluster_idx)
                .unwrap_or_else(|| panic!("{map_name} cluster {cluster_idx} missing area count"));
            let members = cluster_areas(&world, cluster_idx);
            let portals = cluster_portals(&world, cluster_idx)
                .unwrap_or_else(|| panic!("{map_name} cluster {cluster_idx} missing portals"));
            assert_eq!(
                declared,
                members.len() + portals.len(),
                "{map_name} cluster {cluster_idx} count matches members + portals"
            );
        }

        for portal_idx in 1..world.data().portals.len() {
            let pc = portal_clusters(&world, portal_idx)
                .unwrap_or_else(|| panic!("{map_name} portal {portal_idx} must resolve"));
            assert!(
                aas_area_cluster_portal(&world, pc.area),
                "{map_name} portal {portal_idx} area {} missing AREACONTENTS_CLUSTERPORTAL",
                pc.area
            );
            assert_ne!(
                pc.front_cluster, pc.back_cluster,
                "{map_name} portal {portal_idx} must separate two distinct clusters"
            );
        }

        eprintln!(
            "{map_name} cluster integrity OK: clusters={}, portals={}, clustered={}, unclustered={}",
            summary.num_clusters,
            summary.num_portals,
            summary.num_clustered_areas,
            summary.num_unclustered_areas,
        );
    }
}

#[test]
fn real_q3dm17_jumppad_areas_and_best_reachable_from_jumppad() {
    let Some((world, clip_map)) = load_real_map("q3dm17") else {
        return;
    };

    let jump_pad_areas = find_areas_with_contents(&world, AREACONTENTS_JUMPPAD);
    assert!(
        !jump_pad_areas.is_empty(),
        "q3dm17 (The Longest Yard) must contain jump pad areas"
    );
    for &area in &jump_pad_areas {
        assert!(
            aas_area_jump_pad(&world, area),
            "area {area} returned by find_areas_with_contents must satisfy aas_area_jump_pad"
        );
        let vol = aas_area_volume(&world, area);
        assert!(
            vol.is_finite() && vol >= 0.0,
            "q3dm17 jump pad area {area} volume must be finite and non-negative, got {vol}"
        );
    }

    let settings = AasMoveSettings::default();
    let triggers = extract_jump_pad_triggers(&clip_map);
    assert!(
        !triggers.is_empty(),
        "q3dm17 BSP must contain trigger_push jump pads"
    );

    let entities = parse_entities(&clip_map.entity_string);
    let mut floating_hits = 0_usize;
    for ent in &entities {
        if is_item_classname(&ent.classname)
            && (ent.spawnflags & 1) != 0
            && let Some(origin) = ent.origin
            && let Some(pad_area) = aas_best_reachable_from_jumppad_area(
                &world, &clip_map, &settings, origin, ITEM_MINS, ITEM_MAXS,
            )
        {
            assert!(
                aas_area_jump_pad(&world, pad_area),
                "q3dm17 floating item {} resolved to area {pad_area} which must be a jump pad",
                ent.classname
            );
            floating_hits += 1;
        }
    }

    let mut target_hits = 0_usize;
    for trigger in &triggers {
        if let Some(pad_area) = aas_best_reachable_from_jumppad_area(
            &world,
            &clip_map,
            &settings,
            trigger.target_origin,
            PLAYER_MINS,
            PLAYER_MAXS,
        ) {
            assert!(
                aas_area_jump_pad(&world, pad_area),
                "q3dm17 trigger target area {pad_area} must satisfy aas_area_jump_pad"
            );
            target_hits += 1;
        }
    }

    eprintln!(
        "q3dm17 jump pads verified: areas={}, triggers={}, floating_hits={}, target_hits={}",
        jump_pad_areas.len(),
        triggers.len(),
        floating_hits,
        target_hits,
    );
    assert!(
        target_hits > 0,
        "at least one q3dm17 trigger_push target must resolve via aas_best_reachable_from_jumppad_area"
    );
    assert!(
        floating_hits > 0,
        "at least one q3dm17 floating item (e.g. Quad Damage) must resolve from a jump pad"
    );
}

#[test]
fn real_q3a_multi_portal_maps_pass_cluster_portal_integrity() {
    let basedir = Path::new(Q3A_BASEQ3_DIR);
    if !basedir.exists() {
        eprintln!("skipping real Q3A multi-portal corpus test: {Q3A_BASEQ3_DIR} absent");
        return;
    }
    let paks = PakSet::open(basedir).expect("open Q3A baseq3 pak archives");
    let maps = paks.file_list("maps", ".aas");
    assert!(!maps.is_empty(), "expected local AAS maps in baseq3");

    let mut total_maps = 0_usize;
    let mut maps_with_portals = 0_usize;
    let mut total_portals = 0_usize;

    for aas_name in maps {
        let world = AasWorld::load_map_from_pak(&paks, &aas_name, MapChecksumMode::Ignore)
            .unwrap_or_else(|err| panic!("failed to load {aas_name}: {err}"));
        let summary = verify_cluster_portal_integrity(&world)
            .unwrap_or_else(|errs| panic!("{aas_name} failed cluster-portal integrity: {errs:?}"));
        total_maps += 1;
        if summary.num_portals > 0 {
            maps_with_portals += 1;
            total_portals += summary.num_portals;
            for portal_idx in 1..world.data().portals.len() {
                let pc = portal_clusters(&world, portal_idx)
                    .unwrap_or_else(|| panic!("{aas_name} portal {portal_idx} must resolve"));
                let front = usize::try_from(pc.front_cluster).expect("positive front cluster");
                let back = usize::try_from(pc.back_cluster).expect("positive back cluster");
                assert!(
                    connected_clusters(&world, front).contains(&back),
                    "{aas_name} front cluster {front} must list back cluster {back} as connected"
                );
                assert!(
                    are_clusters_connected(&world, front, back),
                    "{aas_name} front cluster {front} and back cluster {back} must be connected"
                );
            }
        }
    }

    eprintln!(
        "Q3A corpus cluster-portal integrity OK: maps={total_maps}, maps_with_portals={maps_with_portals}, total_portals={total_portals}"
    );
    assert!(
        maps_with_portals > 0,
        "expected at least one multi-portal Q3A map in corpus"
    );
}
