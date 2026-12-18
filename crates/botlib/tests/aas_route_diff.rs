#![cfg(all(target_os = "linux", target_endian = "little"))]
#![expect(
    clippy::expect_used,
    reason = "integration test harness panics with context on setup or C probe failure"
)]

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_file::{AAS_HEADER_SIZE, AAS_IDENT, AAS_VERSION};
use ioq3_botlib::aas_route::{
    AasPredictRoute, AasRouting, RSE_ENTERAREA, RSE_ENTERCONTENTS, RSE_NONE, RSE_USETRAVELTYPE,
    RoutingAreaState,
};
use ioq3_botlib::aas_world::{
    AREA_BRIDGE, AREA_GROUNDED, AREA_LIQUID, AREACONTENTS_CLUSTERPORTAL, AREACONTENTS_DONOTENTER,
    AREACONTENTS_LAVA, AREACONTENTS_NOTTEAM1, AREACONTENTS_SLIME, AREACONTENTS_WATER, AasWorld,
    AreaId, BspChecksumCheck, FACE_GROUND, MapChecksumMode, PRESENCE_CROUCH, PRESENCE_NORMAL,
    TFL_DEFAULT, TFL_DONOTENTER, TFL_JUMP, TFL_WATER, TRAVEL_JUMP, TRAVEL_WALK,
    TRAVEL_WALKOFFLEDGE,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
            "crates/botlib/tests/aas_route_ref.c",
            "code/botlib/be_aas_sample.c",
            "code/botlib/be_aas_file.c",
            "code/botlib/be_aas_reach.c",
            "code/botlib/be_aas_route.c",
            "code/botlib/be_aas_main.c",
            "code/qcommon/q_math.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .output()
        .expect("compile C aas_route_ref probe");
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
        .expect("spawn C aas_route_ref");
    {
        let stdin = child.stdin.as_mut().expect("probe stdin");
        stdin
            .write_all(script.as_bytes())
            .expect("write probe script");
    }
    let output = child.wait_with_output().expect("wait C aas_route_ref");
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

/// Build a synthetic 2-cluster, 5-area AAS world with a portal, varied contents,
/// and multiple reachability types (walk, jump, walkoffledge).
#[expect(
    clippy::too_many_lines,
    reason = "self-contained synthetic 2-cluster AAS fixture data"
)]
fn build_multi_cluster_fixture() -> AasData {
    // Areas:
    // 0: dummy
    // 1: cluster 1 (cluster_area 0), walk -> 2
    // 2: cluster 1 (cluster_area 1), walk -> 3 (portal 1), walkoffledge -> 1
    // 3: portal 1 (cluster -1, front=1 ca=2, back=2 ca=0), jump -> 4
    // 4: cluster 2 (cluster_area 1), crouch-only, walk -> 5
    // 5: cluster 2 (cluster_area 2), water + bridge, walk -> 6
    // 6: cluster 2 (cluster_area 3), donotenter + slime
    AasData {
        version: AAS_VERSION,
        bsp_checksum: 0x1357_2468,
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
            AasFace {
                plane_num: 2,
                face_flags: FACE_GROUND,
                num_edges: 4,
                first_edge: 0,
                front_area: 1,
                back_area: 0,
            },
        ],
        face_index: vec![1],
        areas: vec![
            AasArea::default(),
            AasArea {
                area_num: 1,
                num_faces: 1,
                first_face: 0,
                mins: [0.0, 0.0, 0.0],
                maxs: [100.0, 100.0, 64.0],
                center: [50.0, 50.0, 16.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 0,
                first_face: 0,
                mins: [100.0, 0.0, 0.0],
                maxs: [200.0, 100.0, 64.0],
                center: [150.0, 50.0, 16.0],
            },
            AasArea {
                area_num: 3,
                num_faces: 0,
                first_face: 0,
                mins: [200.0, 0.0, 0.0],
                maxs: [250.0, 100.0, 64.0],
                center: [225.0, 50.0, 16.0],
            },
            AasArea {
                area_num: 4,
                num_faces: 0,
                first_face: 0,
                mins: [250.0, 0.0, 0.0],
                maxs: [350.0, 100.0, 64.0],
                center: [300.0, 50.0, 16.0],
            },
            AasArea {
                area_num: 5,
                num_faces: 0,
                first_face: 0,
                mins: [350.0, 0.0, 0.0],
                maxs: [450.0, 100.0, 64.0],
                center: [400.0, 50.0, 16.0],
            },
            AasArea {
                area_num: 6,
                num_faces: 0,
                first_face: 0,
                mins: [450.0, 0.0, 0.0],
                maxs: [550.0, 100.0, 64.0],
                center: [500.0, 50.0, 16.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 1,
                first_reachable_area: 1,
            },
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 1,
                cluster_area_num: 1,
                num_reachable_areas: 2,
                first_reachable_area: 2,
            },
            AasAreaSettings {
                contents: AREACONTENTS_CLUSTERPORTAL,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: -1,
                cluster_area_num: 0,
                num_reachable_areas: 2,
                first_reachable_area: 4,
            },
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_CROUCH,
                cluster: 2,
                cluster_area_num: 1,
                num_reachable_areas: 1,
                first_reachable_area: 6,
            },
            AasAreaSettings {
                contents: AREACONTENTS_WATER | AREACONTENTS_NOTTEAM1,
                area_flags: AREA_LIQUID | AREA_BRIDGE,
                presence_type: PRESENCE_NORMAL,
                cluster: 2,
                cluster_area_num: 2,
                num_reachable_areas: 1,
                first_reachable_area: 7,
            },
            AasAreaSettings {
                contents: AREACONTENTS_DONOTENTER | AREACONTENTS_SLIME | AREACONTENTS_LAVA,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL,
                cluster: 2,
                cluster_area_num: 3,
                num_reachable_areas: 1,
                first_reachable_area: 8,
            },
        ],
        reachability: vec![
            AasReachability::default(),
            // 1: area 1 -> area 2 (walk)
            AasReachability {
                area_num: 2,
                face_num: 0,
                edge_num: 0,
                start: [90.0, 50.0, 0.0],
                end: [110.0, 50.0, 0.0],
                travel_type: TRAVEL_WALK,
                travel_time: 10,
            },
            // 2: area 2 -> area 3 (walk)
            AasReachability {
                area_num: 3,
                face_num: 0,
                edge_num: 0,
                start: [190.0, 50.0, 0.0],
                end: [205.0, 50.0, 0.0],
                travel_type: TRAVEL_WALK,
                travel_time: 15,
            },
            // 3: area 2 -> area 1 (walkoffledge)
            AasReachability {
                area_num: 1,
                face_num: 0,
                edge_num: 0,
                start: [110.0, 50.0, 20.0],
                end: [90.0, 50.0, 0.0],
                travel_type: TRAVEL_WALKOFFLEDGE,
                travel_time: 12,
            },
            // 4: area 3 -> area 4 (jump)
            AasReachability {
                area_num: 4,
                face_num: 0,
                edge_num: 0,
                start: [245.0, 50.0, 0.0],
                end: [260.0, 50.0, 0.0],
                travel_type: TRAVEL_JUMP,
                travel_time: 25,
            },
            // 5: area 3 -> area 2 (walk)
            AasReachability {
                area_num: 2,
                face_num: 0,
                edge_num: 0,
                start: [205.0, 50.0, 0.0],
                end: [190.0, 50.0, 0.0],
                travel_type: TRAVEL_WALK,
                travel_time: 15,
            },
            // 6: area 4 -> area 5 (walk)
            AasReachability {
                area_num: 5,
                face_num: 0,
                edge_num: 0,
                start: [340.0, 50.0, 0.0],
                end: [360.0, 50.0, 0.0],
                travel_type: TRAVEL_WALK,
                travel_time: 20,
            },
            // 7: area 5 -> area 6 (walk)
            AasReachability {
                area_num: 6,
                face_num: 0,
                edge_num: 0,
                start: [440.0, 50.0, 0.0],
                end: [460.0, 50.0, 0.0],
                travel_type: TRAVEL_WALK,
                travel_time: 30,
            },
            // 8: area 6 -> area 5 (walk)
            AasReachability {
                area_num: 5,
                face_num: 0,
                edge_num: 0,
                start: [460.0, 50.0, 0.0],
                end: [440.0, 50.0, 0.0],
                travel_type: TRAVEL_WALK,
                travel_time: 30,
            },
        ],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: 1,
                children: [-2, -1],
            },
        ],
        portals: vec![
            AasPortal::default(),
            AasPortal {
                area_num: 3,
                front_cluster: 1,
                back_cluster: 2,
                cluster_area_num: [2, 0],
            },
        ],
        portal_index: vec![1, 1],
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 3,
                num_reachability_areas: 3,
                num_portals: 1,
                first_portal: 0,
            },
            AasCluster {
                num_areas: 4,
                num_reachability_areas: 4,
                num_portals: 1,
                first_portal: 1,
            },
        ],
    }
}

#[derive(Debug)]
enum Query {
    Ctfl(AreaId),
    TravelTime(AreaId, [f32; 3], [f32; 3]),
    Route(AreaId, Option<[f32; 3]>, AreaId, i32),
    TravelTimeGoal(AreaId, [f32; 3], AreaId, i32),
    NextReach(AreaId, i32),
    Enable(AreaId, RoutingAreaState),
    Predict {
        area: AreaId,
        origin: [f32; 3],
        goal: AreaId,
        tfl: i32,
        max_areas: i32,
        max_time: i32,
        stop_event: i32,
        stop_contents: i32,
        stop_tfl: i32,
        stop_area_num: i32,
    },
}

fn append_query_script(script: &mut String, q: &Query) {
    match q {
        Query::Ctfl(a) => {
            let _ = writeln!(script, "CTFL {}", a.as_i32());
        }
        Query::TravelTime(a, s, e) => {
            let _ = writeln!(
                script,
                "TT {} {} {} {} {} {} {}",
                a.as_i32(),
                hex_f32(s[0]),
                hex_f32(s[1]),
                hex_f32(s[2]),
                hex_f32(e[0]),
                hex_f32(e[1]),
                hex_f32(e[2]),
            );
        }
        Query::Route(a, orig, g, tfl) => {
            let (has, o) = match orig {
                Some(v) => (1, *v),
                None => (0, [0.0; 3]),
            };
            let _ = writeln!(
                script,
                "ROUTE {} {} {} {} {} {} {}",
                a.as_i32(),
                has,
                hex_f32(o[0]),
                hex_f32(o[1]),
                hex_f32(o[2]),
                g.as_i32(),
                tfl
            );
        }
        Query::TravelTimeGoal(a, o, g, tfl) => {
            let _ = writeln!(
                script,
                "TTGOAL {} {} {} {} {} {}",
                a.as_i32(),
                hex_f32(o[0]),
                hex_f32(o[1]),
                hex_f32(o[2]),
                g.as_i32(),
                tfl
            );
        }
        Query::NextReach(a, r) => {
            let _ = writeln!(script, "NEXTREACH {} {}", a.as_i32(), r);
        }
        Query::Enable(a, state) => {
            let v = match state {
                RoutingAreaState::Enabled => 1,
                RoutingAreaState::Disabled => 0,
            };
            let _ = writeln!(script, "ENABLE {} {}", a.as_i32(), v);
        }
        Query::Predict {
            area,
            origin,
            goal,
            tfl,
            max_areas,
            max_time,
            stop_event,
            stop_contents,
            stop_tfl,
            stop_area_num,
        } => {
            let _ = writeln!(
                script,
                "PREDICT {} {} {} {} {} {} {} {} {} {} {} {}",
                area.as_i32(),
                hex_f32(origin[0]),
                hex_f32(origin[1]),
                hex_f32(origin[2]),
                goal.as_i32(),
                tfl,
                max_areas,
                max_time,
                stop_event,
                stop_contents,
                stop_tfl,
                stop_area_num,
            );
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "dispatches all 7 differential query types against C reference output"
)]
fn verify_queries(world: &AasWorld, exe: &Path, aas_path: &Path, queries: &[Query]) -> usize {
    let mut script = String::new();
    for q in queries {
        append_query_script(&mut script, q);
    }
    let rows = run_c_probe(exe, aas_path, &script);
    assert_eq!(rows.len(), queries.len(), "row count mismatch");

    let mut routing = AasRouting::new(world);
    for (idx, (q, row)) in queries.iter().zip(rows.iter()).enumerate() {
        match q {
            Query::Ctfl(a) => {
                assert_eq!(row[0], "CTFL", "expected CTFL tag at query {idx}");
                let c_val = parse_i32(&row[1]);
                let r_val = routing.area_contents_travel_flags(*a);
                assert_eq!(r_val, c_val, "CTFL mismatch at query {idx} (area {a})");
            }
            Query::TravelTime(a, s, e) => {
                assert_eq!(row[0], "TT", "expected TT tag at query {idx}");
                let c_val = parse_u16(&row[1]);
                let r_val = routing.area_travel_time(*a, *s, *e);
                assert_eq!(r_val, c_val, "TT mismatch at query {idx} (area {a})");
            }
            Query::Route(a, orig, g, tfl) => {
                assert_eq!(row[0], "ROUTE", "expected ROUTE tag at query {idx}");
                let c_ok = parse_i32(&row[1]) != 0;
                let c_tt = parse_i32(&row[2]);
                let c_reach = parse_i32(&row[3]);
                let r_res = routing.area_route_to_goal_area(*a, *orig, *g, *tfl);
                if c_ok {
                    let (r_tt, r_reach) = r_res.unwrap_or_else(|| {
                        panic!("ROUTE query {idx} ({a}->{g} tfl={tfl:#x}): C succeeded ({c_tt}, {c_reach}), Rust returned None")
                    });
                    assert_eq!(
                        (r_tt, r_reach),
                        (c_tt, c_reach),
                        "ROUTE mismatch at query {idx} ({a}->{g} tfl={tfl:#x})"
                    );
                } else {
                    assert!(
                        r_res.is_none(),
                        "ROUTE query {idx} ({a}->{g} tfl={tfl:#x}): C failed, Rust returned {r_res:?}"
                    );
                }
            }
            Query::TravelTimeGoal(a, orig, g, tfl) => {
                assert_eq!(row[0], "TTGOAL", "expected TTGOAL tag at query {idx}");
                let c_tt = parse_i32(&row[1]);
                let r_tt = routing.area_travel_time_to_goal_area(*a, *orig, *g, *tfl);
                assert_eq!(
                    r_tt, c_tt,
                    "TTGOAL mismatch at query {idx} ({a}->{g} tfl={tfl:#x})"
                );
            }
            Query::NextReach(a, r) => {
                assert_eq!(row[0], "NEXTREACH", "expected NEXTREACH tag at query {idx}");
                let c_next = parse_i32(&row[1]);
                let r_next = routing.next_area_reachability(*a, *r);
                assert_eq!(
                    r_next, c_next,
                    "NEXTREACH mismatch at query {idx} (area {a}, reach {r})"
                );
            }
            Query::Enable(a, state) => {
                assert_eq!(row[0], "ENABLE", "expected ENABLE tag at query {idx}");
                let c_prev = if parse_i32(&row[1]) != 0 {
                    RoutingAreaState::Enabled
                } else {
                    RoutingAreaState::Disabled
                };
                let r_prev = routing.enable_routing_area(*a, *state);
                assert_eq!(r_prev, c_prev, "ENABLE mismatch at query {idx} (area {a})");
            }
            Query::Predict {
                area,
                origin,
                goal,
                tfl,
                max_areas,
                max_time,
                stop_event,
                stop_contents,
                stop_tfl,
                stop_area_num,
            } => {
                assert_eq!(row[0], "PREDICT", "expected PREDICT tag at query {idx}");
                let c_ok = parse_i32(&row[1]) != 0;
                let c_endpos = [
                    parse_hex_f32(&row[2]),
                    parse_hex_f32(&row[3]),
                    parse_hex_f32(&row[4]),
                ];
                let c_endarea = parse_i32(&row[5]);
                let c_stopevent = parse_i32(&row[6]);
                let c_endcontents = parse_i32(&row[7]);
                let c_endtravelflags = parse_i32(&row[8]);
                let c_numareas = parse_i32(&row[9]);
                let c_time = parse_i32(&row[10]);

                let mut r_route = AasPredictRoute::default();
                let r_ok = routing.predict_route(
                    &mut r_route,
                    *area,
                    *origin,
                    *goal,
                    *tfl,
                    *max_areas,
                    *max_time,
                    *stop_event,
                    *stop_contents,
                    *stop_tfl,
                    *stop_area_num,
                );
                assert_eq!(r_ok, c_ok, "PREDICT ok mismatch at query {idx}");
                assert_eq!(
                    (
                        r_route.endpos[0].to_bits(),
                        r_route.endpos[1].to_bits(),
                        r_route.endpos[2].to_bits(),
                        r_route.endarea,
                        r_route.stopevent,
                        r_route.endcontents,
                        r_route.endtravelflags,
                        r_route.numareas,
                        r_route.time,
                    ),
                    (
                        c_endpos[0].to_bits(),
                        c_endpos[1].to_bits(),
                        c_endpos[2].to_bits(),
                        c_endarea,
                        c_stopevent,
                        c_endcontents,
                        c_endtravelflags,
                        c_numareas,
                        c_time,
                    ),
                    "PREDICT struct mismatch at query {idx} ({area}->{goal})"
                );
            }
        }
    }
    queries.len()
}

#[expect(
    clippy::too_many_lines,
    reason = "builds and verifies comprehensive multi-cluster query matrix"
)]
#[test]
fn synthetic_multi_cluster_routing_matches_c_reference() {
    let data = build_multi_cluster_fixture();
    let bytes = encode_v5_aas(&data);
    let world = AasWorld::from_bytes(&bytes, BspChecksumCheck::Ignore).expect("load synthetic AAS");

    let exe = compile_c_probe("aas-route-ref-synth");
    let aas_path = TempFileGuard(
        std::env::temp_dir().join(format!("ioq3-aas-route-synth-{}.aas", std::process::id())),
    );
    std::fs::write(&aas_path.0, &bytes).expect("write temp synthetic AAS");

    let a1 = AreaId::new(1).expect("area 1");
    let a2 = AreaId::new(2).expect("area 2");
    let a3 = AreaId::new(3).expect("area 3");
    let a4 = AreaId::new(4).expect("area 4");
    let a5 = AreaId::new(5).expect("area 5");
    let a6 = AreaId::new(6).expect("area 6");

    let mut queries = Vec::new();
    for a in [a1, a2, a3, a4, a5, a6] {
        queries.push(Query::Ctfl(a));
        queries.push(Query::NextReach(a, 0));
        queries.push(Query::NextReach(a, 1));
        queries.push(Query::NextReach(a, 2));
    }

    // Travel times across walk, crouch, swim areas.
    queries.push(Query::TravelTime(a1, [10.0, 50.0, 0.0], [90.0, 50.0, 0.0]));
    queries.push(Query::TravelTime(
        a4,
        [260.0, 50.0, 0.0],
        [340.0, 50.0, 0.0],
    ));
    queries.push(Query::TravelTime(
        a5,
        [360.0, 50.0, 0.0],
        [440.0, 50.0, 0.0],
    ));
    queries.push(Query::TravelTime(a1, [50.0, 50.0, 0.0], [50.0, 50.0, 0.0]));

    // Intra-cluster, portal, and cross-cluster routes.
    for start in [a1, a2, a3, a4, a5, a6] {
        for goal in [a1, a2, a3, a4, a5, a6] {
            let center = world.area(start).expect("area").center;
            queries.push(Query::Route(start, Some(center), goal, TFL_DEFAULT));
            queries.push(Query::Route(start, None, goal, TFL_DEFAULT));
            queries.push(Query::TravelTimeGoal(start, center, goal, TFL_DEFAULT));
        }
    }

    // Route prediction variants.
    queries.push(Query::Predict {
        area: a1,
        origin: [50.0, 50.0, 16.0],
        goal: a6,
        tfl: TFL_DEFAULT,
        max_areas: 0,
        max_time: 0,
        stop_event: RSE_NONE,
        stop_contents: 0,
        stop_tfl: 0,
        stop_area_num: 0,
    });
    queries.push(Query::Predict {
        area: a1,
        origin: [50.0, 50.0, 16.0],
        goal: a6,
        tfl: TFL_DEFAULT,
        max_areas: 0,
        max_time: 0,
        stop_event: RSE_USETRAVELTYPE,
        stop_contents: 0,
        stop_tfl: TFL_JUMP,
        stop_area_num: 0,
    });
    queries.push(Query::Predict {
        area: a1,
        origin: [50.0, 50.0, 16.0],
        goal: a6,
        tfl: TFL_DEFAULT,
        max_areas: 0,
        max_time: 0,
        stop_event: RSE_ENTERCONTENTS,
        stop_contents: AREACONTENTS_WATER,
        stop_tfl: 0,
        stop_area_num: 0,
    });
    queries.push(Query::Predict {
        area: a1,
        origin: [50.0, 50.0, 16.0],
        goal: a6,
        tfl: TFL_DEFAULT,
        max_areas: 0,
        max_time: 0,
        stop_event: RSE_ENTERAREA,
        stop_contents: 0,
        stop_tfl: 0,
        stop_area_num: 4,
    });
    queries.push(Query::Predict {
        area: a1,
        origin: [50.0, 50.0, 16.0],
        goal: a6,
        tfl: TFL_DEFAULT,
        max_areas: 2,
        max_time: 0,
        stop_event: RSE_NONE,
        stop_contents: 0,
        stop_tfl: 0,
        stop_area_num: 0,
    });
    queries.push(Query::Predict {
        area: a1,
        origin: [50.0, 50.0, 16.0],
        goal: a6,
        tfl: TFL_DEFAULT & !TFL_WATER,
        max_areas: 0,
        max_time: 0,
        stop_event: RSE_NONE,
        stop_contents: 0,
        stop_tfl: 0,
        stop_area_num: 0,
    });

    // Disable area 4, check route fails, re-enable area 4, check route succeeds again.
    queries.push(Query::Enable(a4, RoutingAreaState::Disabled));
    queries.push(Query::Route(a1, Some([50.0, 50.0, 16.0]), a6, TFL_DEFAULT));
    queries.push(Query::Enable(a4, RoutingAreaState::Enabled));
    queries.push(Query::Route(
        a1,
        Some([50.0, 50.0, 16.0]),
        a6,
        TFL_DEFAULT | TFL_DONOTENTER,
    ));

    let compared = verify_queries(&world, &exe.0, &aas_path.0, &queries);
    eprintln!("synthetic routing differential queries compared with 0 diffs: {compared}");
    assert!(
        compared > 130,
        "expected >130 synthetic queries, got {compared}"
    );
}

#[test]
fn q3dm1_routing_matches_c_reference() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        eprintln!("skipping q3dm1 differential AasRouting test: {DEFAULT_BASEDIR} missing");
        return;
    }
    let paks = PakSet::open(basedir).expect("open local baseq3");
    let world = AasWorld::load_map_from_pak(&paks, "q3dm1", MapChecksumMode::VerifyAgainstBsp)
        .expect("load q3dm1 with verified BSP checksum");
    let aas_bytes = paks
        .read_file("maps/q3dm1.aas")
        .expect("read q3dm1.aas")
        .expect("q3dm1.aas exists");

    let exe = compile_c_probe("aas-route-ref-dm1");
    let aas_path = TempFileGuard(
        std::env::temp_dir().join(format!("ioq3-aas-route-dm1-{}.aas", std::process::id())),
    );
    std::fs::write(&aas_path.0, &aas_bytes).expect("write temp q3dm1.aas");

    let total_areas = world.num_areas();
    let mut queries = Vec::new();

    // All areas: area_contents_travel_flags.
    for raw in 1..total_areas {
        if let Some(area) = AreaId::from_usize(raw) {
            queries.push(Query::Ctfl(area));
        }
    }

    // Sampled areas with reachabilities.
    let reachable_areas: Vec<AreaId> = (1..total_areas)
        .filter_map(AreaId::from_usize)
        .filter(|&a| world.area_reachability_count(a) > 0)
        .collect();
    let step = (reachable_areas.len() / 24).max(1);
    let sampled: Vec<AreaId> = reachable_areas
        .iter()
        .copied()
        .step_by(step)
        .take(24)
        .collect();

    for &area in &sampled {
        let center = world.area(area).expect("area").center;
        queries.push(Query::NextReach(area, 0));
        if let Some(first_reach) = world.area_reachabilities(area).first() {
            queries.push(Query::TravelTime(area, center, first_reach.start));
            queries.push(Query::TravelTime(area, first_reach.start, first_reach.end));
        }
    }

    // Cross-product of sampled reachable areas for route, travel time, and predict_route.
    for (si, &start) in sampled.iter().enumerate() {
        let origin = world.area(start).expect("start area").center;
        for (gi, &goal) in sampled.iter().enumerate() {
            if (si + gi) % 3 != 0 {
                continue;
            }
            queries.push(Query::Route(start, Some(origin), goal, TFL_DEFAULT));
            queries.push(Query::TravelTimeGoal(start, origin, goal, TFL_DEFAULT));
            queries.push(Query::Predict {
                area: start,
                origin,
                goal,
                tfl: TFL_DEFAULT,
                max_areas: 32,
                max_time: 1000,
                stop_event: RSE_USETRAVELTYPE | RSE_ENTERCONTENTS,
                stop_contents: AREACONTENTS_WATER | AREACONTENTS_LAVA,
                stop_tfl: TFL_JUMP,
                stop_area_num: 0,
            });
        }
    }

    // Disable a sampled middle area, re-query a few routes, then re-enable it.
    if let Some(&mid) = sampled.get(sampled.len() / 2) {
        queries.push(Query::Enable(mid, RoutingAreaState::Disabled));
        if let (Some(&s), Some(&g)) = (sampled.first(), sampled.last()) {
            let origin = world.area(s).expect("start").center;
            queries.push(Query::Route(s, Some(origin), g, TFL_DEFAULT));
            queries.push(Query::TravelTimeGoal(s, origin, g, TFL_DEFAULT));
        }
        queries.push(Query::Enable(mid, RoutingAreaState::Enabled));
        if let (Some(&s), Some(&g)) = (sampled.first(), sampled.last()) {
            let origin = world.area(s).expect("start").center;
            queries.push(Query::Route(s, Some(origin), g, TFL_DEFAULT));
        }
    }

    let compared = verify_queries(&world, &exe.0, &aas_path.0, &queries);
    eprintln!("synthetic routing differential queries compared with 0 diffs: {compared}");
    eprintln!("q3dm1 routing differential queries compared with 0 diffs: {compared}");
    assert!(
        compared > 1000,
        "expected >1000 q3dm1 queries, got {compared}"
    );
}
