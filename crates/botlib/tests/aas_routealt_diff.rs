#![cfg(all(target_os = "linux", target_endian = "little"))]
#![expect(
    clippy::expect_used,
    reason = "integration test harness panics with context on setup or C probe failure"
)]

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_file::{AAS_HEADER_SIZE, AAS_IDENT, AAS_VERSION};
use ioq3_botlib::aas_route::{AasRouting, RoutingAreaState};
use ioq3_botlib::aas_routealt::{
    ALTROUTEGOAL_ALL, ALTROUTEGOAL_CLUSTERPORTALS, ALTROUTEGOAL_VIEWPORTALS, AasAltRouteGoal,
    AlternativeRouting,
};
use ioq3_botlib::aas_world::{
    AREA_GROUNDED, AREACONTENTS_CLUSTERPORTAL, AREACONTENTS_VIEWPORTAL, AasWorld, AreaId,
    BspChecksumCheck, FACE_GROUND, MapChecksumMode, PRESENCE_NORMAL, TFL_DEFAULT, TFL_DONOTENTER,
    TFL_JUMP, TRAVEL_JUMP, TRAVEL_WALK,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn compile_c_probe(name: &str) -> TempFileGuard {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../");
    let exe = std::env::temp_dir().join(format!("ioq3-{name}-{}", std::process::id()));
    let output = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
        .current_dir(&root)
        .args([
            "-O0",
            "-ffunction-sections",
            "-fdata-sections",
            "-Wl,--gc-sections",
            "-Icode",
            "-Icode/qcommon",
            "-Icode/botlib",
            "crates/botlib/tests/aas_routealt_ref.c",
            "code/botlib/be_aas_routealt.c",
            "code/botlib/be_aas_route.c",
            "code/botlib/be_aas_sample.c",
            "code/botlib/be_aas_file.c",
            "code/botlib/be_aas_reach.c",
            "code/botlib/be_aas_main.c",
            "code/qcommon/q_math.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .output()
        .expect("compile C aas_routealt_ref probe");
    assert!(
        output.status.success(),
        "C probe compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    TempFileGuard(exe)
}

fn run_c_probe(exe: &Path, aas_path: &Path, script: &str) -> Vec<Vec<String>> {
    let mut child = Command::new(exe)
        .arg(aas_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn C aas_routealt_ref");

    let mut stdin = child.stdin.take().expect("probe stdin");
    let output = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            stdin
                .write_all(script.as_bytes())
                .expect("write probe script");
            drop(stdin);
        });
        let output = child.wait_with_output().expect("wait C aas_routealt_ref");
        writer.join().expect("join stdin writer thread");
        output
    });

    assert!(
        output.status.success(),
        "C probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 probe output");
    stdout
        .lines()
        .map(|line| line.split_whitespace().map(str::to_string).collect())
        .collect()
}

fn hex_f32(v: f32) -> String {
    format!("{:08x}", v.to_bits())
}

fn parse_hex_f32(token: &str) -> f32 {
    f32::from_bits(u32::from_str_radix(token, 16).expect("hex float"))
}

fn parse_i32(token: &str) -> i32 {
    token.parse::<i32>().expect("i32 token")
}

fn parse_u16(token: &str) -> u16 {
    token.parse::<u16>().expect("u16 token")
}

fn parse_usize(token: &str) -> usize {
    token.parse::<usize>().expect("usize token")
}

#[expect(
    clippy::too_many_lines,
    reason = "serializes all 14 AAS lumps into a v5 test binary"
)]
fn encode_v5_aas(data: &AasData) -> Vec<u8> {
    let mut lumps: [Vec<u8>; 14] = std::array::from_fn(|_| Vec::new());

    for r in &data.bboxes {
        lumps[0].extend_from_slice(&r.presence_type.to_le_bytes());
        lumps[0].extend_from_slice(&r.flags.to_le_bytes());
        for v in r.mins.into_iter().chain(r.maxs) {
            lumps[0].extend_from_slice(&v.to_bits().to_le_bytes());
        }
    }
    for r in &data.vertices {
        for v in r {
            lumps[1].extend_from_slice(&v.to_bits().to_le_bytes());
        }
    }
    for r in &data.planes {
        for v in r.normal {
            lumps[2].extend_from_slice(&v.to_bits().to_le_bytes());
        }
        lumps[2].extend_from_slice(&r.dist.to_bits().to_le_bytes());
        lumps[2].extend_from_slice(&r.plane_type.to_le_bytes());
    }
    for r in &data.edges {
        for v in r.vertices {
            lumps[3].extend_from_slice(&v.to_le_bytes());
        }
    }
    for v in &data.edge_index {
        lumps[4].extend_from_slice(&v.to_le_bytes());
    }
    for r in &data.faces {
        for v in [
            r.plane_num,
            r.face_flags,
            r.num_edges,
            r.first_edge,
            r.front_area,
            r.back_area,
        ] {
            lumps[5].extend_from_slice(&v.to_le_bytes());
        }
    }
    for v in &data.face_index {
        lumps[6].extend_from_slice(&v.to_le_bytes());
    }
    for r in &data.areas {
        lumps[7].extend_from_slice(&r.area_num.to_le_bytes());
        lumps[7].extend_from_slice(&r.num_faces.to_le_bytes());
        lumps[7].extend_from_slice(&r.first_face.to_le_bytes());
        for v in r.mins.into_iter().chain(r.maxs).chain(r.center) {
            lumps[7].extend_from_slice(&v.to_bits().to_le_bytes());
        }
    }
    for r in &data.area_settings {
        for v in [
            r.contents,
            r.area_flags,
            r.presence_type,
            r.cluster,
            r.cluster_area_num,
            r.num_reachable_areas,
            r.first_reachable_area,
        ] {
            lumps[8].extend_from_slice(&v.to_le_bytes());
        }
    }
    for r in &data.reachability {
        lumps[9].extend_from_slice(&r.area_num.to_le_bytes());
        lumps[9].extend_from_slice(&r.face_num.to_le_bytes());
        lumps[9].extend_from_slice(&r.edge_num.to_le_bytes());
        for v in r.start.into_iter().chain(r.end) {
            lumps[9].extend_from_slice(&v.to_bits().to_le_bytes());
        }
        lumps[9].extend_from_slice(&r.travel_type.to_le_bytes());
        lumps[9].extend_from_slice(&r.travel_time.to_le_bytes());
        lumps[9].extend_from_slice(&0_u16.to_le_bytes());
    }
    for r in &data.nodes {
        lumps[10].extend_from_slice(&r.plane_num.to_le_bytes());
        lumps[10].extend_from_slice(&r.children[0].to_le_bytes());
        lumps[10].extend_from_slice(&r.children[1].to_le_bytes());
    }
    for r in &data.portals {
        lumps[11].extend_from_slice(&r.area_num.to_le_bytes());
        lumps[11].extend_from_slice(&r.front_cluster.to_le_bytes());
        lumps[11].extend_from_slice(&r.back_cluster.to_le_bytes());
        lumps[11].extend_from_slice(&r.cluster_area_num[0].to_le_bytes());
        lumps[11].extend_from_slice(&r.cluster_area_num[1].to_le_bytes());
    }
    for v in &data.portal_index {
        lumps[12].extend_from_slice(&v.to_le_bytes());
    }
    for r in &data.clusters {
        lumps[13].extend_from_slice(&r.num_areas.to_le_bytes());
        lumps[13].extend_from_slice(&r.num_reachability_areas.to_le_bytes());
        lumps[13].extend_from_slice(&r.num_portals.to_le_bytes());
        lumps[13].extend_from_slice(&r.first_portal.to_le_bytes());
    }

    let mut out = Vec::new();
    out.extend_from_slice(&AAS_IDENT.to_le_bytes());
    out.extend_from_slice(&AAS_VERSION.to_le_bytes());
    out.extend_from_slice(&data.bsp_checksum.to_le_bytes());
    let mut offset = AAS_HEADER_SIZE;
    for lump in &lumps {
        out.extend_from_slice(&i32::try_from(offset).expect("offset").to_le_bytes());
        out.extend_from_slice(&i32::try_from(lump.len()).expect("len").to_le_bytes());
        offset += lump.len();
    }
    for (index, byte) in out[8..AAS_HEADER_SIZE].iter_mut().enumerate() {
        *byte ^= u8::try_from(index % 256)
            .expect("header index fits u8")
            .wrapping_mul(119);
    }
    for lump in lumps {
        out.extend_from_slice(&lump);
    }
    out
}

/// Build a synthetic 3-cluster, 11-area AAS world with three parallel routes
/// between area 1 (cluster 1) and area 7 (cluster 2):
/// - Upper branch: areas 2, 3 (viewportals) + 4 (portal 1), face-connected as a 3-area cluster
/// - Lower branch: area 5 (portal 2) + area 6 (viewportal), face-connected as a 2-area cluster
/// - Detour branch: area 8 (portal 3) -> area 9 (jump, cluster 3, viewportal) -> area 11 (portal 4)
/// - Isolated area 10 with zero reachabilities
#[expect(
    clippy::too_many_lines,
    reason = "self-contained synthetic 3-cluster multi-branch AAS fixture"
)]
fn build_multi_cluster_alt_fixture() -> AasData {
    AasData {
        version: AAS_VERSION,
        bsp_checksum: 0x2468_1357,
        bboxes: vec![AasBBox {
            presence_type: PRESENCE_NORMAL,
            flags: 0,
            mins: [-15.0, -15.0, -24.0],
            maxs: [15.0, 15.0, 32.0],
        }],
        vertices: vec![
            [0.0, 0.0, 0.0],
            [100.0, 0.0, 0.0],
            [100.0, 100.0, 0.0],
            [0.0, 100.0, 0.0],
        ],
        planes: vec![
            AasPlane::default(),
            AasPlane {
                normal: [1.0, 0.0, 0.0],
                dist: 200.0,
                plane_type: 0,
            },
            AasPlane {
                normal: [0.0, 0.0, 1.0],
                dist: 0.0,
                plane_type: 2,
            },
        ],
        edges: vec![
            AasEdge::default(),
            AasEdge { vertices: [0, 1] },
            AasEdge { vertices: [1, 2] },
            AasEdge { vertices: [2, 3] },
            AasEdge { vertices: [3, 0] },
        ],
        edge_index: vec![1, 2, 3, 4],
        faces: vec![
            AasFace::default(),
            // 1: ground face of area 1 (solid back)
            AasFace {
                plane_num: 2,
                face_flags: FACE_GROUND,
                num_edges: 4,
                first_edge: 0,
                front_area: 1,
                back_area: 0,
            },
            // 2: solid wall on area 2 (back_area = 0)
            AasFace {
                plane_num: 2,
                face_flags: 0,
                num_edges: 4,
                first_edge: 0,
                front_area: 2,
                back_area: 0,
            },
            // 3: area 2 <-> area 1 (non-midrange neighbor)
            AasFace {
                plane_num: 1,
                face_flags: 0,
                num_edges: 4,
                first_edge: 0,
                front_area: 2,
                back_area: 1,
            },
            // 4: area 2 <-> area 3
            AasFace {
                plane_num: 1,
                face_flags: 0,
                num_edges: 4,
                first_edge: 0,
                front_area: 2,
                back_area: 3,
            },
            // 5: area 3 <-> area 4
            AasFace {
                plane_num: 1,
                face_flags: 0,
                num_edges: 4,
                first_edge: 0,
                front_area: 3,
                back_area: 4,
            },
            // 6: area 5 <-> area 6
            AasFace {
                plane_num: 1,
                face_flags: 0,
                num_edges: 4,
                first_edge: 0,
                front_area: 5,
                back_area: 6,
            },
            // 7: area 6 <-> area 7
            AasFace {
                plane_num: 1,
                face_flags: 0,
                num_edges: 4,
                first_edge: 0,
                front_area: 6,
                back_area: 7,
            },
            // 8: area 8 <-> area 9
            AasFace {
                plane_num: 1,
                face_flags: 0,
                num_edges: 4,
                first_edge: 0,
                front_area: 8,
                back_area: 9,
            },
            // 9: area 9 <-> area 11
            AasFace {
                plane_num: 1,
                face_flags: 0,
                num_edges: 4,
                first_edge: 0,
                front_area: 9,
                back_area: 11,
            },
        ],
        face_index: vec![1, 2, 3, 4, -4, 5, -5, 6, -6, 7, -7, 8, -8, 9, -9],
        areas: vec![
            AasArea::default(),
            AasArea {
                area_num: 1,
                num_faces: 1,
                first_face: 0,
                mins: [-40.0, -40.0, 0.0],
                maxs: [40.0, 40.0, 64.0],
                center: [0.0, 0.0, 16.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 3,
                first_face: 1,
                mins: [70.0, 70.0, 0.0],
                maxs: [130.0, 130.0, 64.0],
                center: [100.0, 100.0, 16.0],
            },
            AasArea {
                area_num: 3,
                num_faces: 2,
                first_face: 4,
                mins: [120.0, 85.0, 0.0],
                maxs: [165.0, 140.0, 64.0],
                center: [140.0, 115.0, 16.0],
            },
            AasArea {
                area_num: 4,
                num_faces: 1,
                first_face: 6,
                mins: [170.0, 70.0, 0.0],
                maxs: [255.0, 130.0, 64.0],
                center: [200.0, 100.0, 16.0],
            },
            AasArea {
                area_num: 5,
                num_faces: 1,
                first_face: 7,
                mins: [70.0, -130.0, 0.0],
                maxs: [140.0, -70.0, 64.0],
                center: [100.0, -100.0, 16.0],
            },
            AasArea {
                area_num: 6,
                num_faces: 2,
                first_face: 8,
                mins: [175.0, -140.0, 0.0],
                maxs: [265.0, -75.0, 64.0],
                center: [220.0, -110.0, 16.0],
            },
            AasArea {
                area_num: 7,
                num_faces: 1,
                first_face: 10,
                mins: [345.0, -65.0, 0.0],
                maxs: [440.0, 65.0, 64.0],
                center: [400.0, 0.0, 16.0],
            },
            AasArea {
                area_num: 8,
                num_faces: 1,
                first_face: 11,
                mins: [75.0, -270.0, 0.0],
                maxs: [140.0, -205.0, 64.0],
                center: [100.0, -240.0, 16.0],
            },
            AasArea {
                area_num: 9,
                num_faces: 2,
                first_face: 12,
                mins: [195.0, -275.0, 0.0],
                maxs: [280.0, -205.0, 64.0],
                center: [240.0, -240.0, 16.0],
            },
            AasArea {
                area_num: 10,
                num_faces: 0,
                first_face: 0,
                mins: [270.0, 170.0, 0.0],
                maxs: [330.0, 230.0, 64.0],
                center: [300.0, 200.0, 16.0],
            },
            AasArea {
                area_num: 11,
                num_faces: 1,
                first_face: 14,
                mins: [295.0, -180.0, 0.0],
                maxs: [350.0, -120.0, 64.0],
                center: [320.0, -150.0, 16.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            // 1: start (cluster 1, ca=0)
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 3,
                first_reachable_area: 1,
            },
            // 2: upper mid A (cluster 1, ca=1, viewportal)
            AasAreaSettings {
                contents: AREACONTENTS_VIEWPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 1,
                cluster_area_num: 1,
                num_reachable_areas: 2,
                first_reachable_area: 4,
            },
            // 3: upper mid B (cluster 1, ca=2, viewportal)
            AasAreaSettings {
                contents: AREACONTENTS_VIEWPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 1,
                cluster_area_num: 2,
                num_reachable_areas: 2,
                first_reachable_area: 6,
            },
            // 4: upper portal (portal 1: cluster -1)
            AasAreaSettings {
                contents: AREACONTENTS_CLUSTERPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: -1,
                cluster_area_num: 0,
                num_reachable_areas: 2,
                first_reachable_area: 8,
            },
            // 5: lower portal (portal 2: cluster -2)
            AasAreaSettings {
                contents: AREACONTENTS_CLUSTERPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: -2,
                cluster_area_num: 0,
                num_reachable_areas: 2,
                first_reachable_area: 10,
            },
            // 6: lower mid (cluster 2, ca=1, viewportal)
            AasAreaSettings {
                contents: AREACONTENTS_VIEWPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 2,
                cluster_area_num: 1,
                num_reachable_areas: 2,
                first_reachable_area: 12,
            },
            // 7: goal (cluster 2, ca=2)
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 2,
                cluster_area_num: 2,
                num_reachable_areas: 3,
                first_reachable_area: 14,
            },
            // 8: detour portal 3 (cluster -3)
            AasAreaSettings {
                contents: AREACONTENTS_CLUSTERPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: -3,
                cluster_area_num: 0,
                num_reachable_areas: 2,
                first_reachable_area: 17,
            },
            // 9: detour mid (cluster 3, ca=1, viewportal)
            AasAreaSettings {
                contents: AREACONTENTS_VIEWPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 3,
                cluster_area_num: 1,
                num_reachable_areas: 2,
                first_reachable_area: 19,
            },
            // 10: isolated area with 0 reachabilities (cluster 2, ca=5)
            AasAreaSettings {
                contents: AREACONTENTS_CLUSTERPORTAL | AREACONTENTS_VIEWPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 2,
                cluster_area_num: 5,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
            // 11: detour portal 4 (cluster -4)
            AasAreaSettings {
                contents: AREACONTENTS_CLUSTERPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: -4,
                cluster_area_num: 0,
                num_reachable_areas: 2,
                first_reachable_area: 21,
            },
        ],
        reachability: vec![
            AasReachability::default(),
            // 1: area 1 -> 2
            AasReachability {
                area_num: 2,
                face_num: 0,
                edge_num: 0,
                start: [40.0, 40.0, 16.0],
                end: [70.0, 70.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 20,
            },
            // 2: area 1 -> 5
            AasReachability {
                area_num: 5,
                face_num: 0,
                edge_num: 0,
                start: [40.0, -40.0, 16.0],
                end: [70.0, -70.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 25,
            },
            // 3: area 1 -> 8
            AasReachability {
                area_num: 8,
                face_num: 0,
                edge_num: 0,
                start: [30.0, -80.0, 16.0],
                end: [80.0, -210.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 35,
            },
            // 4: area 2 -> 3
            AasReachability {
                area_num: 3,
                face_num: 0,
                edge_num: 0,
                start: [115.0, 105.0, 16.0],
                end: [125.0, 110.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 15,
            },
            // 5: area 2 -> 1
            AasReachability {
                area_num: 1,
                face_num: 0,
                edge_num: 0,
                start: [70.0, 70.0, 16.0],
                end: [40.0, 40.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 20,
            },
            // 6: area 3 -> 4
            AasReachability {
                area_num: 4,
                face_num: 0,
                edge_num: 0,
                start: [160.0, 110.0, 16.0],
                end: [175.0, 100.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 15,
            },
            // 7: area 3 -> 2
            AasReachability {
                area_num: 2,
                face_num: 0,
                edge_num: 0,
                start: [125.0, 110.0, 16.0],
                end: [115.0, 105.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 15,
            },
            // 8: area 4 -> 7
            AasReachability {
                area_num: 7,
                face_num: 0,
                edge_num: 0,
                start: [250.0, 90.0, 16.0],
                end: [350.0, 30.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 35,
            },
            // 9: area 4 -> 3
            AasReachability {
                area_num: 3,
                face_num: 0,
                edge_num: 0,
                start: [175.0, 100.0, 16.0],
                end: [160.0, 110.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 15,
            },
            // 10: area 5 -> 6
            AasReachability {
                area_num: 6,
                face_num: 0,
                edge_num: 0,
                start: [130.0, -105.0, 16.0],
                end: [180.0, -110.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 20,
            },
            // 11: area 5 -> 1
            AasReachability {
                area_num: 1,
                face_num: 0,
                edge_num: 0,
                start: [70.0, -70.0, 16.0],
                end: [40.0, -40.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 25,
            },
            // 12: area 6 -> 7
            AasReachability {
                area_num: 7,
                face_num: 0,
                edge_num: 0,
                start: [260.0, -80.0, 16.0],
                end: [360.0, -20.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 35,
            },
            // 13: area 6 -> 5
            AasReachability {
                area_num: 5,
                face_num: 0,
                edge_num: 0,
                start: [180.0, -110.0, 16.0],
                end: [130.0, -105.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 20,
            },
            // 14: area 7 -> 4
            AasReachability {
                area_num: 4,
                face_num: 0,
                edge_num: 0,
                start: [350.0, 30.0, 16.0],
                end: [250.0, 90.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 35,
            },
            // 15: area 7 -> 6
            AasReachability {
                area_num: 6,
                face_num: 0,
                edge_num: 0,
                start: [360.0, -20.0, 16.0],
                end: [260.0, -80.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 35,
            },
            // 16: area 7 -> 11
            AasReachability {
                area_num: 11,
                face_num: 0,
                edge_num: 0,
                start: [370.0, -60.0, 16.0],
                end: [335.0, -130.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 30,
            },
            // 17: area 8 -> 9 (jump-gated detour)
            AasReachability {
                area_num: 9,
                face_num: 0,
                edge_num: 0,
                start: [130.0, -240.0, 16.0],
                end: [200.0, -240.0, 16.0],
                travel_type: TRAVEL_JUMP,
                travel_time: 25,
            },
            // 18: area 8 -> 1
            AasReachability {
                area_num: 1,
                face_num: 0,
                edge_num: 0,
                start: [80.0, -210.0, 16.0],
                end: [30.0, -80.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 35,
            },
            // 19: area 9 -> 11
            AasReachability {
                area_num: 11,
                face_num: 0,
                edge_num: 0,
                start: [270.0, -210.0, 16.0],
                end: [305.0, -165.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 20,
            },
            // 20: area 9 -> 8
            AasReachability {
                area_num: 8,
                face_num: 0,
                edge_num: 0,
                start: [200.0, -240.0, 16.0],
                end: [130.0, -240.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 25,
            },
            // 21: area 11 -> 7
            AasReachability {
                area_num: 7,
                face_num: 0,
                edge_num: 0,
                start: [335.0, -130.0, 16.0],
                end: [370.0, -60.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 30,
            },
            // 22: area 11 -> 9
            AasReachability {
                area_num: 9,
                face_num: 0,
                edge_num: 0,
                start: [305.0, -165.0, 16.0],
                end: [270.0, -210.0, 16.0],
                travel_type: TRAVEL_WALK,
                travel_time: 20,
            },
        ],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: 1,
                children: [-7, -1],
            },
        ],
        portals: vec![
            AasPortal::default(),
            AasPortal {
                area_num: 4,
                front_cluster: 1,
                back_cluster: 2,
                cluster_area_num: [3, 0],
            },
            AasPortal {
                area_num: 5,
                front_cluster: 1,
                back_cluster: 2,
                cluster_area_num: [4, 3],
            },
            AasPortal {
                area_num: 8,
                front_cluster: 1,
                back_cluster: 3,
                cluster_area_num: [5, 0],
            },
            AasPortal {
                area_num: 11,
                front_cluster: 3,
                back_cluster: 2,
                cluster_area_num: [2, 4],
            },
        ],
        portal_index: vec![1, 2, 3, 1, 2, 4, 3, 4],
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 6,
                num_reachability_areas: 6,
                num_portals: 3,
                first_portal: 0,
            },
            AasCluster {
                num_areas: 6,
                num_reachability_areas: 5,
                num_portals: 3,
                first_portal: 3,
            },
            AasCluster {
                num_areas: 3,
                num_reachability_areas: 3,
                num_portals: 2,
                first_portal: 6,
            },
        ],
    }
}

#[derive(Debug)]
enum Query {
    Alt {
        start: [f32; 3],
        start_area: AreaId,
        goal_area: AreaId,
        travel_flags: i32,
        max_goals: usize,
        goal_type: i32,
    },
    Enable(AreaId, RoutingAreaState),
}

struct DiffStats {
    queries_compared: usize,
    alt_queries_compared: usize,
    non_empty_alt_queries: usize,
    total_goals_compared: usize,
    max_goals_in_single_query: usize,
}

fn append_query_script(script: &mut String, q: &Query) {
    match q {
        Query::Alt {
            start,
            start_area,
            goal_area,
            travel_flags,
            max_goals,
            goal_type,
        } => {
            let _ = writeln!(
                script,
                "ALT {} {} {} {} {} {} {} {}",
                start_area.as_i32(),
                hex_f32(start[0]),
                hex_f32(start[1]),
                hex_f32(start[2]),
                goal_area.as_i32(),
                travel_flags,
                max_goals,
                goal_type,
            );
        }
        Query::Enable(area, state) => {
            let enable = match state {
                RoutingAreaState::Enabled => 1,
                RoutingAreaState::Disabled => 0,
            };
            let _ = writeln!(script, "ENABLE {} {}", area.as_i32(), enable);
        }
    }
}

fn parse_c_alt_goals(row: &[String], query_idx: usize) -> Vec<AasAltRouteGoal> {
    assert_eq!(row[0], "ALT", "expected ALT tag at query {query_idx}");
    let count = parse_usize(&row[1]);
    assert_eq!(
        row.len(),
        2 + count * 7,
        "unexpected ALT token count at query {query_idx}: {row:?}"
    );
    let mut goals = Vec::with_capacity(count);
    for i in 0..count {
        let base = 2 + i * 7;
        goals.push(AasAltRouteGoal {
            origin: [
                parse_hex_f32(&row[base]),
                parse_hex_f32(&row[base + 1]),
                parse_hex_f32(&row[base + 2]),
            ],
            area_num: parse_i32(&row[base + 3]),
            start_travel_time: parse_u16(&row[base + 4]),
            goal_travel_time: parse_u16(&row[base + 5]),
            extra_travel_time: parse_u16(&row[base + 6]),
        });
    }
    goals
}

fn assert_goals_bit_equal(
    rust_goals: &[AasAltRouteGoal],
    c_goals: &[AasAltRouteGoal],
    query_idx: usize,
    context: &str,
) {
    assert_eq!(
        rust_goals.len(),
        c_goals.len(),
        "ALT goal count mismatch at query {query_idx} ({context}): rust={rust_goals:?} c={c_goals:?}"
    );
    for (gi, (r, c)) in rust_goals.iter().zip(c_goals.iter()).enumerate() {
        assert_eq!(
            (
                r.origin[0].to_bits(),
                r.origin[1].to_bits(),
                r.origin[2].to_bits(),
                r.area_num,
                r.start_travel_time,
                r.goal_travel_time,
                r.extra_travel_time,
            ),
            (
                c.origin[0].to_bits(),
                c.origin[1].to_bits(),
                c.origin[2].to_bits(),
                c.area_num,
                c.start_travel_time,
                c.goal_travel_time,
                c.extra_travel_time,
            ),
            "ALT goal[{gi}] mismatch at query {query_idx} ({context})"
        );
    }
}

fn verify_queries(world: &AasWorld, exe: &Path, aas_path: &Path, queries: &[Query]) -> DiffStats {
    let mut script = String::new();
    for q in queries {
        append_query_script(&mut script, q);
    }
    let rows = run_c_probe(exe, aas_path, &script);
    assert_eq!(rows.len(), queries.len(), "row count mismatch");

    let mut routing = AasRouting::new(world);
    let mut alt_routing = AlternativeRouting::new(world);
    let mut stats = DiffStats {
        queries_compared: queries.len(),
        alt_queries_compared: 0,
        non_empty_alt_queries: 0,
        total_goals_compared: 0,
        max_goals_in_single_query: 0,
    };

    for (idx, (q, row)) in queries.iter().zip(rows.iter()).enumerate() {
        match q {
            Query::Alt {
                start,
                start_area,
                goal_area,
                travel_flags,
                max_goals,
                goal_type,
            } => {
                let c_goals = parse_c_alt_goals(row, idx);
                let rust_goals = alt_routing.alternative_route_goals(
                    world,
                    &mut routing,
                    *start,
                    *start_area,
                    *goal_area,
                    *travel_flags,
                    *max_goals,
                    *goal_type,
                );
                let context = format!(
                    "{start_area}->{goal_area} tfl={travel_flags:#x} max={max_goals} type={goal_type}"
                );
                assert_goals_bit_equal(&rust_goals, &c_goals, idx, &context);
                stats.alt_queries_compared += 1;
                if !rust_goals.is_empty() {
                    stats.non_empty_alt_queries += 1;
                }
                stats.total_goals_compared += rust_goals.len();
                stats.max_goals_in_single_query =
                    stats.max_goals_in_single_query.max(rust_goals.len());
            }
            Query::Enable(area, area_state) => {
                assert_eq!(row[0], "ENABLE", "expected ENABLE tag at query {idx}");
                let c_prev = if parse_i32(&row[1]) != 0 {
                    RoutingAreaState::Enabled
                } else {
                    RoutingAreaState::Disabled
                };
                let r_prev = routing.enable_routing_area(*area, *area_state);
                assert_eq!(
                    r_prev, c_prev,
                    "ENABLE mismatch at query {idx} (area {area})"
                );
            }
        }
    }

    stats
}

fn build_synthetic_queries(world: &AasWorld) -> Vec<Query> {
    let a1 = AreaId::new(1).expect("area 1");
    let a2 = AreaId::new(2).expect("area 2");
    let a4 = AreaId::new(4).expect("area 4");
    let a5 = AreaId::new(5).expect("area 5");
    let a6 = AreaId::new(6).expect("area 6");
    let a7 = AreaId::new(7).expect("area 7");
    let a9 = AreaId::new(9).expect("area 9");
    let a10 = AreaId::new(10).expect("area 10");

    let goal_types = [
        0,
        ALTROUTEGOAL_ALL,
        ALTROUTEGOAL_CLUSTERPORTALS,
        ALTROUTEGOAL_VIEWPORTALS,
        ALTROUTEGOAL_CLUSTERPORTALS | ALTROUTEGOAL_VIEWPORTALS,
    ];
    let travel_flag_sets = [TFL_DEFAULT, TFL_DEFAULT & !TFL_JUMP];
    let pairs = [
        (a1, a7),
        (a7, a1),
        (a2, a7),
        (a1, a6),
        (a4, a9),
        (a1, a1),
        (a1, a10),
        (a10, a7),
    ];

    let mut queries = Vec::new();
    for &(start_area, goal_area) in &pairs {
        let start = world.area(start_area).expect("start area").center;
        for &travel_flags in &travel_flag_sets {
            for &goal_type in &goal_types {
                for max_goals in [1_usize, 2, 32] {
                    queries.push(Query::Alt {
                        start,
                        start_area,
                        goal_area,
                        travel_flags,
                        max_goals,
                        goal_type,
                    });
                }
            }
        }
    }

    // Offset start origin away from area center to verify start-origin travel time impact.
    queries.push(Query::Alt {
        start: [35.0, 35.0, 16.0],
        start_area: a1,
        goal_area: a7,
        travel_flags: TFL_DEFAULT,
        max_goals: 32,
        goal_type: ALTROUTEGOAL_ALL,
    });

    // Disable portal 2 (area 5), verify alt routes update, then re-enable it.
    queries.push(Query::Enable(a5, RoutingAreaState::Disabled));
    for &goal_type in &goal_types {
        queries.push(Query::Alt {
            start: [0.0, 0.0, 16.0],
            start_area: a1,
            goal_area: a7,
            travel_flags: TFL_DEFAULT,
            max_goals: 32,
            goal_type,
        });
    }
    queries.push(Query::Enable(a5, RoutingAreaState::Enabled));
    queries.push(Query::Alt {
        start: [0.0, 0.0, 16.0],
        start_area: a1,
        goal_area: a7,
        travel_flags: TFL_DEFAULT,
        max_goals: 32,
        goal_type: ALTROUTEGOAL_ALL,
    });

    queries
}

#[test]
fn synthetic_multi_cluster_alt_routing_matches_c_reference() {
    let data = build_multi_cluster_alt_fixture();
    let bytes = encode_v5_aas(&data);
    let world = AasWorld::from_bytes(&bytes, BspChecksumCheck::Ignore).expect("load synthetic AAS");

    let exe = compile_c_probe("aas-routealt-ref-synth");
    let aas_path = TempFileGuard(std::env::temp_dir().join(format!(
        "ioq3-aas-routealt-synth-{}.aas",
        std::process::id()
    )));
    std::fs::write(&aas_path.0, &bytes).expect("write temp synthetic AAS");

    let queries = build_synthetic_queries(&world);
    let stats = verify_queries(&world, &exe.0, &aas_path.0, &queries);
    eprintln!(
        "synthetic alt-routing differential: {} queries ({} ALT, {} non-empty), {} goals compared, max {} goals/query, 0 diffs",
        stats.queries_compared,
        stats.alt_queries_compared,
        stats.non_empty_alt_queries,
        stats.total_goals_compared,
        stats.max_goals_in_single_query,
    );
    assert!(
        stats.alt_queries_compared >= 240,
        "expected >=240 synthetic ALT queries, got {}",
        stats.alt_queries_compared
    );
    assert!(
        stats.non_empty_alt_queries >= 30,
        "expected >=30 non-empty synthetic ALT queries, got {}",
        stats.non_empty_alt_queries
    );
    assert!(
        stats.max_goals_in_single_query >= 2,
        "expected multi-cluster alt route goals (>=2), got {}",
        stats.max_goals_in_single_query
    );

    // Rust-only safety checks: max_alt_route_goals == 0 and shutdown()/reuse lifecycle.
    let a1 = AreaId::new(1).expect("area 1");
    let a7 = AreaId::new(7).expect("area 7");
    let mut routing = AasRouting::new(&world);
    let mut alt = AlternativeRouting::new(&world);
    let empty = alt.alternative_route_goals(
        &world,
        &mut routing,
        [0.0, 0.0, 16.0],
        a1,
        a7,
        TFL_DEFAULT,
        0,
        ALTROUTEGOAL_ALL,
    );
    assert!(
        empty.is_empty(),
        "max_alt_route_goals == 0 must return empty Vec"
    );
    let before = alt.alternative_route_goals(
        &world,
        &mut routing,
        [0.0, 0.0, 16.0],
        a1,
        a7,
        TFL_DEFAULT,
        32,
        ALTROUTEGOAL_ALL,
    );
    alt.shutdown();
    let after = alt.alternative_route_goals(
        &world,
        &mut routing,
        [0.0, 0.0, 16.0],
        a1,
        a7,
        TFL_DEFAULT,
        32,
        ALTROUTEGOAL_ALL,
    );
    assert_eq!(
        before, after,
        "AlternativeRouting must produce identical results after shutdown() and reuse"
    );
    // Verify the 3-area upper cluster {2, 3, 4} produces a goal at its centroid-nearest area (3).
    assert!(
        before.iter().any(|g| g.area_num == 3),
        "expected 3-area flooded cluster {{2, 3, 4}} to select centroid-nearest area 3, got {before:?}"
    );
}

fn build_q3dm1_queries(world: &AasWorld) -> Vec<Query> {
    let total_areas = world.num_areas();
    let reachable_areas: Vec<AreaId> = (1..total_areas)
        .filter_map(AreaId::from_usize)
        .filter(|&a| world.area_reachability_count(a) > 0)
        .collect();
    let step = (reachable_areas.len() / 16).max(1);
    let sampled: Vec<AreaId> = reachable_areas
        .iter()
        .copied()
        .step_by(step)
        .take(16)
        .collect();

    let goal_types = [
        ALTROUTEGOAL_ALL,
        ALTROUTEGOAL_CLUSTERPORTALS,
        ALTROUTEGOAL_VIEWPORTALS,
        ALTROUTEGOAL_CLUSTERPORTALS | ALTROUTEGOAL_VIEWPORTALS,
    ];

    let mut queries = Vec::new();
    for (si, &start_area) in sampled.iter().enumerate() {
        let start = world.area(start_area).expect("start area").center;
        for (gi, &goal_area) in sampled.iter().enumerate() {
            if (si + gi) % 4 != 0 {
                continue;
            }
            for &goal_type in &goal_types {
                queries.push(Query::Alt {
                    start,
                    start_area,
                    goal_area,
                    travel_flags: TFL_DEFAULT,
                    max_goals: 32,
                    goal_type,
                });
            }
            if si != gi && (si + gi) % 8 == 0 {
                queries.push(Query::Alt {
                    start,
                    start_area,
                    goal_area,
                    travel_flags: TFL_DEFAULT,
                    max_goals: 1,
                    goal_type: ALTROUTEGOAL_ALL,
                });
                queries.push(Query::Alt {
                    start,
                    start_area,
                    goal_area,
                    travel_flags: TFL_DEFAULT & !TFL_JUMP,
                    max_goals: 32,
                    goal_type: ALTROUTEGOAL_CLUSTERPORTALS | ALTROUTEGOAL_VIEWPORTALS,
                });
                queries.push(Query::Alt {
                    start,
                    start_area,
                    goal_area,
                    travel_flags: TFL_DEFAULT | TFL_DONOTENTER,
                    max_goals: 32,
                    goal_type: ALTROUTEGOAL_ALL,
                });
            }
        }
    }

    // Also test empty goal_type filter (0) and disabling/re-enabling a reachable area.
    if let (Some(&s), Some(&g)) = (sampled.first(), sampled.last()) {
        let start = world.area(s).expect("start area").center;
        queries.push(Query::Alt {
            start,
            start_area: s,
            goal_area: g,
            travel_flags: TFL_DEFAULT,
            max_goals: 32,
            goal_type: 0,
        });
        let toggle_area = reachable_areas
            .iter()
            .copied()
            .find(|&a| world.area_cluster_portal(a))
            .or_else(|| sampled.get(sampled.len() / 2).copied());
        if let Some(toggle_area) = toggle_area {
            queries.push(Query::Enable(toggle_area, RoutingAreaState::Disabled));
            queries.push(Query::Alt {
                start,
                start_area: s,
                goal_area: g,
                travel_flags: TFL_DEFAULT,
                max_goals: 32,
                goal_type: ALTROUTEGOAL_ALL,
            });
            queries.push(Query::Enable(toggle_area, RoutingAreaState::Enabled));
            queries.push(Query::Alt {
                start,
                start_area: s,
                goal_area: g,
                travel_flags: TFL_DEFAULT,
                max_goals: 32,
                goal_type: ALTROUTEGOAL_ALL,
            });
        }
    }

    queries
}

#[test]
fn q3dm1_alt_routing_matches_c_reference() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        eprintln!("skipping q3dm1 differential AlternativeRouting test: {DEFAULT_BASEDIR} missing");
        return;
    }
    let paks = PakSet::open(basedir).expect("open local baseq3");
    let world = AasWorld::load_map_from_pak(&paks, "q3dm1", MapChecksumMode::VerifyAgainstBsp)
        .expect("load q3dm1 with verified BSP checksum");
    let aas_bytes = paks
        .read_file("maps/q3dm1.aas")
        .expect("read q3dm1.aas")
        .expect("q3dm1.aas exists");

    let exe = compile_c_probe("aas-routealt-ref-dm1");
    let aas_path = TempFileGuard(
        std::env::temp_dir().join(format!("ioq3-aas-routealt-dm1-{}.aas", std::process::id())),
    );
    std::fs::write(&aas_path.0, &aas_bytes).expect("write temp q3dm1.aas");

    let queries = build_q3dm1_queries(&world);
    let stats = verify_queries(&world, &exe.0, &aas_path.0, &queries);
    eprintln!(
        "q3dm1 alt-routing differential: {} queries ({} ALT, {} non-empty), {} goals compared, max {} goals/query, 0 diffs",
        stats.queries_compared,
        stats.alt_queries_compared,
        stats.non_empty_alt_queries,
        stats.total_goals_compared,
        stats.max_goals_in_single_query,
    );
    assert!(
        stats.alt_queries_compared >= 250,
        "expected >=250 q3dm1 ALT queries, got {}",
        stats.alt_queries_compared
    );
    assert!(
        stats.non_empty_alt_queries >= 50,
        "expected >=50 non-empty q3dm1 ALT queries, got {}",
        stats.non_empty_alt_queries
    );
    assert!(
        stats.total_goals_compared >= 200,
        "expected >=200 q3dm1 ALT goals compared, got {}",
        stats.total_goals_compared
    );
}
