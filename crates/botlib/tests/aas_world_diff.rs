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
use ioq3_botlib::aas_world::{
    AREA_GROUNDED, AREA_LADDER, AREA_LIQUID, AREACONTENTS_CLUSTERPORTAL, AREACONTENTS_DONOTENTER,
    AREACONTENTS_JUMPPAD, AREACONTENTS_LAVA, AREACONTENTS_SLIME, AREACONTENTS_TELEPORTER, AasWorld,
    AreaId, BspChecksumCheck, FACE_GROUND, MapChecksumMode, PRESENCE_CROUCH, PRESENCE_NORMAL,
    TRAVEL_JUMP, TRAVEL_WALK, TRAVELFLAG_NOTTEAM1, TRAVELFLAG_NOTTEAM2,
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
            "crates/botlib/tests/aas_world_ref.c",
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
        .expect("compile C aas_world_ref probe");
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
        .expect("spawn C aas_world_ref");
    {
        let stdin = child.stdin.as_mut().expect("probe stdin");
        stdin
            .write_all(script.as_bytes())
            .expect("write probe script");
    }
    let output = child.wait_with_output().expect("wait C aas_world_ref");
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
        for v in [r.area_num, r.num_faces, r.first_face] {
            lumps[7].extend_from_slice(&v.to_le_bytes());
        }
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
        for v in [r.area_num, r.face_num, r.edge_num] {
            lumps[9].extend_from_slice(&v.to_le_bytes());
        }
        for v in r.start.into_iter().chain(r.end) {
            lumps[9].extend_from_slice(&v.to_bits().to_le_bytes());
        }
        lumps[9].extend_from_slice(&r.travel_type.to_le_bytes());
        lumps[9].extend_from_slice(&r.travel_time.to_le_bytes());
        lumps[9].extend_from_slice(&[0_u8; 2]);
    }
    for r in &data.nodes {
        lumps[10].extend_from_slice(&r.plane_num.to_le_bytes());
        for v in r.children {
            lumps[10].extend_from_slice(&v.to_le_bytes());
        }
    }
    for r in &data.portals {
        for v in [
            r.area_num,
            r.front_cluster,
            r.back_cluster,
            r.cluster_area_num[0],
            r.cluster_area_num[1],
        ] {
            lumps[11].extend_from_slice(&v.to_le_bytes());
        }
    }
    for v in &data.portal_index {
        lumps[12].extend_from_slice(&v.to_le_bytes());
    }
    for r in &data.clusters {
        for v in [
            r.num_areas,
            r.num_reachability_areas,
            r.num_portals,
            r.first_portal,
        ] {
            lumps[13].extend_from_slice(&v.to_le_bytes());
        }
    }

    let mut bytes = vec![0_u8; AAS_HEADER_SIZE];
    bytes[0..4].copy_from_slice(&AAS_IDENT.to_le_bytes());
    bytes[4..8].copy_from_slice(&AAS_VERSION.to_le_bytes());
    bytes[8..12].copy_from_slice(&data.bsp_checksum.to_le_bytes());
    let mut offset = AAS_HEADER_SIZE;
    for (index, lump) in lumps.iter().enumerate() {
        let desc = 12 + index * 8;
        let ofs = i32::try_from(offset).expect("offset fits i32");
        let len = i32::try_from(lump.len()).expect("len fits i32");
        bytes[desc..desc + 4].copy_from_slice(&ofs.to_le_bytes());
        bytes[desc + 4..desc + 8].copy_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(lump);
        offset += lump.len();
    }
    for (index, byte) in bytes[8..AAS_HEADER_SIZE].iter_mut().enumerate() {
        *byte ^= u8::try_from(index % 256)
            .expect("header index fits u8")
            .wrapping_mul(119);
    }
    bytes
}

#[expect(
    clippy::too_many_lines,
    reason = "builds a multi-area synthetic AAS world for C parity checks"
)]
fn synthetic_data() -> AasData {
    AasData {
        version: AAS_VERSION,
        bsp_checksum: 4242,
        bboxes: vec![AasBBox::default()],
        vertices: vec![
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 20.0, 0.0],
            [0.0, 20.0, 0.0],
        ],
        planes: vec![
            AasPlane {
                normal: [0.0, 0.0, 1.0],
                dist: 0.0,
                plane_type: 2,
            },
            AasPlane {
                normal: [1.0, 0.0, 0.0],
                dist: 0.0,
                plane_type: 0,
            },
            AasPlane {
                normal: [0.0, 1.0, 0.0],
                dist: 0.0,
                plane_type: 1,
            },
        ],
        edges: vec![
            AasEdge::default(),
            AasEdge { vertices: [1, 2] },
            AasEdge { vertices: [2, 3] },
            AasEdge { vertices: [3, 4] },
            AasEdge { vertices: [4, 1] },
        ],
        edge_index: vec![0, -4, -3, -2, -1],
        faces: vec![
            AasFace::default(),
            AasFace {
                plane_num: 0,
                face_flags: FACE_GROUND,
                num_edges: 4,
                first_edge: 1,
                front_area: 1,
                back_area: 0,
            },
        ],
        face_index: vec![0, 1],
        areas: vec![
            AasArea::default(),
            AasArea {
                area_num: 1,
                num_faces: 1,
                first_face: 1,
                mins: [0.0, -50.0, 0.0],
                maxs: [100.0, 50.0, 64.0],
                center: [50.0, 0.0, 32.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 0,
                first_face: 0,
                mins: [-100.0, 0.0, 0.0],
                maxs: [0.0, 100.0, 64.0],
                center: [-50.0, 50.0, 32.0],
            },
            AasArea {
                area_num: 3,
                num_faces: 0,
                first_face: 0,
                mins: [-100.0, -100.0, 0.0],
                maxs: [0.0, 0.0, 64.0],
                center: [-50.0, -50.0, 32.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            AasAreaSettings {
                contents: AREACONTENTS_TELEPORTER,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 1,
                first_reachable_area: 1,
            },
            AasAreaSettings {
                contents: AREACONTENTS_LAVA | AREACONTENTS_DONOTENTER,
                area_flags: AREA_LIQUID | AREA_LADDER,
                presence_type: PRESENCE_CROUCH,
                cluster: -1,
                cluster_area_num: 0,
                num_reachable_areas: 1,
                first_reachable_area: 2,
            },
            AasAreaSettings {
                contents: AREACONTENTS_SLIME | AREACONTENTS_JUMPPAD | AREACONTENTS_CLUSTERPORTAL,
                area_flags: 0,
                presence_type: PRESENCE_NORMAL,
                cluster: 2,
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
                start: [5.0, 5.0, 1.0],
                end: [-5.0, 5.0, 1.0],
                travel_type: TRAVEL_WALK,
                travel_time: 50,
            },
            AasReachability {
                area_num: 3,
                face_num: 0,
                edge_num: 0,
                start: [-5.0, 5.0, 1.0],
                end: [-5.0, -5.0, 1.0],
                travel_type: TRAVEL_JUMP | TRAVELFLAG_NOTTEAM1,
                travel_time: 120,
            },
        ],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: 0,
                children: [2, 0],
            },
            AasNode {
                plane_num: 1,
                children: [-1, 3],
            },
            AasNode {
                plane_num: 2,
                children: [-2, -3],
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
        portal_index: vec![1],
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
                first_portal: 0,
            },
        ],
    }
}

fn compare_area_and_flags(
    world: &AasWorld,
    c_area_row: &[String],
    c_flags_row: &[String],
    raw_area: i32,
    compared: &mut usize,
) {
    assert_eq!(c_area_row[0], "AREA", "expected AREA row");
    let area = world.area_id(raw_area).expect("valid area id");
    let info = world.area_info(area).expect("area info");
    assert_eq!(
        parse_i32(&c_area_row[1]),
        52,
        "sizeof(aas_areainfo_t) for area {raw_area}"
    );
    assert_eq!(
        parse_i32(&c_area_row[2]),
        world.area_cluster(area).expect("cluster"),
        "cluster for area {raw_area}"
    );
    assert_eq!(
        parse_i32(&c_area_row[3]),
        world.area_presence_type(area).expect("presence"),
        "presence_type for area {raw_area}"
    );
    assert_eq!(
        usize::try_from(parse_i32(&c_area_row[4])).expect("nonneg reach"),
        world.area_reachability_count(area),
        "reachability count for area {raw_area}"
    );
    assert_eq!(
        parse_i32(&c_area_row[5]),
        info.contents,
        "contents for area {raw_area}"
    );
    assert_eq!(
        parse_i32(&c_area_row[6]),
        info.flags,
        "flags for area {raw_area}"
    );
    assert_eq!(
        parse_i32(&c_area_row[7]),
        info.presence_type,
        "info presence for area {raw_area}"
    );
    for (idx, val) in info
        .mins
        .into_iter()
        .chain(info.maxs)
        .chain(info.center)
        .enumerate()
    {
        assert_eq!(
            parse_hex_f32(&c_area_row[8 + idx]).to_bits(),
            val.to_bits(),
            "area {raw_area} geom field {idx}"
        );
    }
    *compared += 15;

    assert_eq!(c_flags_row[0], "FLAGS", "expected FLAGS row");
    let rust_flags = [
        world.area_crouch(area),
        world.area_swim(area),
        world.area_liquid(area),
        world.area_lava(area),
        world.area_slime(area),
        world.area_grounded(area),
        world.area_ladder(area),
        world.area_jump_pad(area),
        world.area_teleporter(area),
        world.area_cluster_portal(area),
        world.area_do_not_enter(area),
    ];
    for (idx, expected) in rust_flags.into_iter().enumerate() {
        assert_eq!(
            parse_i32(&c_flags_row[1 + idx]) != 0,
            expected,
            "area {raw_area} flag {idx}"
        );
    }
    *compared += 11;
}

#[expect(
    clippy::too_many_lines,
    reason = "single differential test exercises all AasWorld query families against C"
)]
#[test]
fn synthetic_aas_world_matches_c_reference() {
    let exe = compile_c_probe("aas-world-ref-synth");
    let bytes = encode_v5_aas(&synthetic_data());
    let world = AasWorld::from_bytes(&bytes, BspChecksumCheck::Require(4242))
        .expect("valid synthetic AasWorld");
    let aas_path = TempFileGuard(
        std::env::temp_dir().join(format!("ioq3-aas-synth-{}.aas", std::process::id())),
    );
    std::fs::write(&aas_path.0, &bytes).expect("write temp synthetic aas");

    let points: Vec<[f32; 3]> = vec![
        [5.0, 5.0, 5.0],
        [100.0, -50.0, 1.0],
        [0.1, 0.1, 0.1],
        [-5.0, 5.0, 5.0],
        [-0.1, 0.1, 0.1],
        [-5.0, -5.0, 5.0],
        [-0.1, -0.1, 0.1],
        [0.0, 0.0, 1.0],
        [0.0, 1.0, 1.0],
        [0.0, -1.0, 1.0],
        [1.0, 0.0, 1.0],
        [-1.0, 0.0, 1.0],
        [5.0, 5.0, 0.0],
        [5.0, 5.0, -0.1],
        [-5.0, -5.0, -10.0],
        [123.5, -45.25, 67.75],
    ];
    let bboxes: Vec<([f32; 3], [f32; 3], usize)> = vec![
        ([1.0, 1.0, 1.0], [2.0, 2.0, 2.0], 16),
        ([-10.0, -10.0, 1.0], [10.0, 10.0, 10.0], 16),
        ([-10.0, -10.0, 1.0], [10.0, 10.0, 10.0], 1),
        ([-10.0, -10.0, 1.0], [10.0, 10.0, 10.0], 2),
        ([-10.0, -10.0, -10.0], [10.0, 10.0, -1.0], 16),
        ([-5.0, 1.0, 0.0], [5.0, 5.0, 5.0], 16),
    ];
    let traces: Vec<([f32; 3], [f32; 3], usize)> = vec![
        ([5.0, 5.0, 5.0], [10.0, 10.0, 10.0], 16),
        ([5.0, 5.0, 5.0], [-5.0, 5.0, 5.0], 16),
        ([5.0, 5.0, 5.0], [-5.0, -1.0, 5.0], 16),
        ([5.0, 5.0, 5.0], [-5.0, -1.0, 5.0], 1),
        ([-5.0, -1.0, 5.0], [5.0, 5.0, 5.0], 16),
        ([5.0, 5.0, 5.0], [5.0, 5.0, -5.0], 16),
        ([5.0, 5.0, 5.0], [5.0, 5.0, 5.0], 16),
    ];
    let inside_cases: Vec<(usize, [f32; 3], f32)> = vec![
        (1, [5.0, 10.0, 0.0], 0.01),
        (1, [0.0, 0.0, 0.0], 0.01),
        (1, [10.0, 20.0, 0.0], 0.01),
        (1, [10.05, 10.0, 0.0], 0.01),
        (1, [10.05, 10.0, 0.0], 1.0),
        (1, [-1.0, 10.0, 0.0], 0.01),
    ];
    let ground_cases: Vec<(i32, [f32; 3])> = vec![
        (1, [5.0, 10.0, 0.0]),
        (1, [25.0, 10.0, 0.0]),
        (2, [-5.0, 5.0, 0.0]),
        (3, [-5.0, -5.0, 0.0]),
    ];
    let mut tfl_cases: Vec<i32> = (-2..=35).collect();
    tfl_cases.extend([
        TRAVEL_WALK | TRAVELFLAG_NOTTEAM1,
        TRAVEL_JUMP | TRAVELFLAG_NOTTEAM2,
        TRAVEL_WALK | TRAVELFLAG_NOTTEAM1 | TRAVELFLAG_NOTTEAM2,
        -1 | TRAVELFLAG_NOTTEAM1,
    ]);
    let proj_cases: Vec<([f32; 3], [f32; 3], [f32; 3])> = vec![
        ([3.0, 4.0, 5.0], [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]),
        ([1.0, 2.0, 3.0], [-5.0, 2.0, 1.0], [5.0, 6.0, 9.0]),
        ([7.5, -2.25, 4.5], [1.0, 1.0, 1.0], [1.0, 1.0, 1.0]),
    ];

    let mut script = String::new();
    for p in &points {
        let _ = writeln!(
            script,
            "POINT {} {} {}",
            hex_f32(p[0]),
            hex_f32(p[1]),
            hex_f32(p[2])
        );
    }
    for area in 1..=3 {
        let _ = writeln!(script, "AREA {area}\nFLAGS {area}\nGAREA {area}");
    }
    for (mins, maxs, max) in &bboxes {
        let _ = writeln!(
            script,
            "BBOX {} {} {} {} {} {} {max}",
            hex_f32(mins[0]),
            hex_f32(mins[1]),
            hex_f32(mins[2]),
            hex_f32(maxs[0]),
            hex_f32(maxs[1]),
            hex_f32(maxs[2])
        );
    }
    for (s, e, max) in &traces {
        let _ = writeln!(
            script,
            "TRACE {} {} {} {} {} {} {max}",
            hex_f32(s[0]),
            hex_f32(s[1]),
            hex_f32(s[2]),
            hex_f32(e[0]),
            hex_f32(e[1]),
            hex_f32(e[2])
        );
    }
    for (face, pt, eps) in &inside_cases {
        let _ = writeln!(
            script,
            "INSIDE {face} {} {} {} {}",
            hex_f32(pt[0]),
            hex_f32(pt[1]),
            hex_f32(pt[2]),
            hex_f32(*eps)
        );
    }
    for (area, pt) in &ground_cases {
        let _ = writeln!(
            script,
            "GROUND {area} {} {} {}",
            hex_f32(pt[0]),
            hex_f32(pt[1]),
            hex_f32(pt[2])
        );
    }
    for raw in &tfl_cases {
        let _ = writeln!(script, "TFL {raw}");
    }
    for (p, s, e) in &proj_cases {
        let _ = writeln!(
            script,
            "PROJ {} {} {} {} {} {} {} {} {}",
            hex_f32(p[0]),
            hex_f32(p[1]),
            hex_f32(p[2]),
            hex_f32(s[0]),
            hex_f32(s[1]),
            hex_f32(s[2]),
            hex_f32(e[0]),
            hex_f32(e[1]),
            hex_f32(e[2])
        );
    }

    let rows = run_c_probe(&exe.0, &aas_path.0, &script);
    let mut row_idx = 0_usize;
    let mut compared = 0_usize;

    for pt in &points {
        let row = &rows[row_idx];
        row_idx += 1;
        assert_eq!(row[0], "POINT");
        let rust_area = world.point_area_num(*pt).map_or(0, AreaId::as_i32);
        let rust_pres = world.point_presence_type(*pt);
        assert_eq!(parse_i32(&row[1]), rust_area, "POINT area for {pt:?}");
        assert_eq!(parse_i32(&row[2]), rust_pres, "POINT presence for {pt:?}");
        compared += 2;
    }

    for area_num in 1..=3 {
        let area_row = &rows[row_idx];
        let flags_row = &rows[row_idx + 1];
        let garea_row = &rows[row_idx + 2];
        row_idx += 3;
        compare_area_and_flags(&world, area_row, flags_row, area_num, &mut compared);
        let area = world.area_id(area_num).expect("area id");
        assert_eq!(garea_row[0], "GAREA");
        assert_eq!(
            parse_hex_f32(&garea_row[1]).to_bits(),
            world.area_ground_face_area(area).to_bits()
        );
        compared += 1;
    }

    for (mins, maxs, max) in &bboxes {
        let row = &rows[row_idx];
        row_idx += 1;
        assert_eq!(row[0], "BBOX");
        let rust_areas: Vec<i32> = world
            .bbox_areas(*mins, *maxs, *max)
            .into_iter()
            .map(AreaId::as_i32)
            .collect();
        let c_count = usize::try_from(parse_i32(&row[1])).expect("bbox count");
        let c_areas: Vec<i32> = row[2..2 + c_count].iter().map(|s| parse_i32(s)).collect();
        assert_eq!(c_areas, rust_areas, "BBOX for {mins:?}..{maxs:?}");
        compared += 1 + c_count;
    }

    for (s, e, max) in &traces {
        let row = &rows[row_idx];
        row_idx += 1;
        assert_eq!(row[0], "TRACE");
        let rust_trace = world.trace_areas(*s, *e, *max);
        let c_count = usize::try_from(parse_i32(&row[1])).expect("trace count");
        assert_eq!(c_count, rust_trace.len(), "TRACE count for {s:?}->{e:?}");
        for (i, (area, pt)) in rust_trace.into_iter().enumerate() {
            let base = 2 + i * 4;
            assert_eq!(parse_i32(&row[base]), area.as_i32());
            assert_eq!(parse_hex_f32(&row[base + 1]).to_bits(), pt[0].to_bits());
            assert_eq!(parse_hex_f32(&row[base + 2]).to_bits(), pt[1].to_bits());
            assert_eq!(parse_hex_f32(&row[base + 3]).to_bits(), pt[2].to_bits());
            compared += 4;
        }
        compared += 1;
    }

    for (face, pt, eps) in &inside_cases {
        let row = &rows[row_idx];
        row_idx += 1;
        assert_eq!(row[0], "INSIDE");
        assert_eq!(
            parse_i32(&row[1]) != 0,
            world.point_inside_face(*face, *pt, *eps)
        );
        compared += 1;
    }

    for (area_num, pt) in &ground_cases {
        let row = &rows[row_idx];
        row_idx += 1;
        assert_eq!(row[0], "GROUND");
        let area = world.area_id(*area_num).expect("area id");
        let expected = world
            .area_ground_face(area, *pt)
            .map_or(0, |f| i32::try_from(f).expect("face idx fits i32"));
        assert_eq!(parse_i32(&row[1]), expected);
        compared += 1;
    }

    for raw in &tfl_cases {
        let row = &rows[row_idx];
        row_idx += 1;
        assert_eq!(row[0], "TFL");
        assert_eq!(parse_i32(&row[1]), AasWorld::travel_flag_for_type(*raw));
        compared += 1;
    }

    for (p, s, e) in &proj_cases {
        let row = &rows[row_idx];
        row_idx += 1;
        assert_eq!(row[0], "PROJ");
        let rust = AasWorld::project_point_onto_vector(*p, *s, *e);
        for (idx, val) in rust.into_iter().enumerate() {
            let c_val = parse_hex_f32(&row[1 + idx]);
            assert!((c_val - val).abs() <= 1e-5, "PROJ[{idx}] {c_val} vs {val}");
        }
        compared += 3;
    }

    assert_eq!(row_idx, rows.len());
    eprintln!("synthetic AasWorld differential comparisons: {compared} (0 differences)");
    assert!(compared >= 180);
}

#[expect(
    clippy::too_many_lines,
    reason = "single asset-backed differential test over sampled q3dm1 areas"
)]
#[test]
fn q3dm1_aas_world_matches_c_reference() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        eprintln!("skipping q3dm1 differential AasWorld test: {DEFAULT_BASEDIR} missing");
        return;
    }
    let paks = PakSet::open(basedir).expect("open local baseq3");
    let world = AasWorld::load_map_from_pak(&paks, "q3dm1", MapChecksumMode::VerifyAgainstBsp)
        .expect("load q3dm1 with verified BSP checksum");
    let aas_bytes = paks
        .read_file("maps/q3dm1.aas")
        .expect("read q3dm1.aas")
        .expect("q3dm1.aas exists");

    let exe = compile_c_probe("aas-world-ref-dm1");
    let aas_path = TempFileGuard(
        std::env::temp_dir().join(format!("ioq3-aas-dm1-{}.aas", std::process::id())),
    );
    std::fs::write(&aas_path.0, &aas_bytes).expect("write temp q3dm1.aas");

    let total_areas = world.num_areas();
    let step = (total_areas / 30).max(1);
    let sampled_areas: Vec<i32> = (1..total_areas)
        .step_by(step)
        .take(30)
        .map(|i| i32::try_from(i).expect("area index fits i32"))
        .collect();

    let mut script = String::new();
    let mut point_queries = Vec::new();
    let mut bbox_queries = Vec::new();
    let mut trace_queries = Vec::new();

    for &area_num in &sampled_areas {
        let area = world.area_id(area_num).expect("sampled area exists");
        let info = world.area_info(area).expect("sampled area info");
        let p0 = info.center;
        let p1 = [p0[0] + 10.0, p0[1] - 5.0, p0[2] + 4.0];
        point_queries.push(p0);
        point_queries.push(p1);
        let _ = writeln!(
            script,
            "POINT {} {} {}\nPOINT {} {} {}\nAREA {area_num}\nFLAGS {area_num}\nGROUND {area_num} {} {} {}\nGAREA {area_num}",
            hex_f32(p0[0]),
            hex_f32(p0[1]),
            hex_f32(p0[2]),
            hex_f32(p1[0]),
            hex_f32(p1[1]),
            hex_f32(p1[2]),
            hex_f32(p0[0]),
            hex_f32(p0[1]),
            hex_f32(p0[2]),
        );
        bbox_queries.push((info.mins, info.maxs, 32_usize));
        let _ = writeln!(
            script,
            "BBOX {} {} {} {} {} {} 32",
            hex_f32(info.mins[0]),
            hex_f32(info.mins[1]),
            hex_f32(info.mins[2]),
            hex_f32(info.maxs[0]),
            hex_f32(info.maxs[1]),
            hex_f32(info.maxs[2]),
        );
    }

    for pair in point_queries.windows(2).step_by(2) {
        trace_queries.push((pair[0], pair[1], 32_usize));
        let _ = writeln!(
            script,
            "TRACE {} {} {} {} {} {} 32",
            hex_f32(pair[0][0]),
            hex_f32(pair[0][1]),
            hex_f32(pair[0][2]),
            hex_f32(pair[1][0]),
            hex_f32(pair[1][1]),
            hex_f32(pair[1][2]),
        );
    }

    let rows = run_c_probe(&exe.0, &aas_path.0, &script);
    let mut row_idx = 0_usize;
    let mut compared = 0_usize;

    for (idx, &area_num) in sampled_areas.iter().enumerate() {
        for p in [point_queries[idx * 2], point_queries[idx * 2 + 1]] {
            let row = &rows[row_idx];
            row_idx += 1;
            assert_eq!(row[0], "POINT");
            assert_eq!(
                parse_i32(&row[1]),
                world.point_area_num(p).map_or(0, AreaId::as_i32)
            );
            assert_eq!(parse_i32(&row[2]), world.point_presence_type(p));
            compared += 2;
        }
        let area_row = &rows[row_idx];
        let flags_row = &rows[row_idx + 1];
        let ground_row = &rows[row_idx + 2];
        let garea_row = &rows[row_idx + 3];
        let bbox_row = &rows[row_idx + 4];
        row_idx += 5;

        compare_area_and_flags(&world, area_row, flags_row, area_num, &mut compared);

        let area = world.area_id(area_num).expect("area id");
        let p0 = point_queries[idx * 2];
        assert_eq!(ground_row[0], "GROUND");
        assert_eq!(
            parse_i32(&ground_row[1]),
            world
                .area_ground_face(area, p0)
                .map_or(0, |f| i32::try_from(f).expect("face idx fits i32"))
        );
        compared += 1;

        assert_eq!(garea_row[0], "GAREA");
        let c_garea = parse_hex_f32(&garea_row[1]);
        let rust_garea = world.area_ground_face_area(area);
        assert!(
            (c_garea - rust_garea).abs() <= 1e-2,
            "area {area_num} GAREA {c_garea} vs {rust_garea}"
        );
        compared += 1;

        assert_eq!(bbox_row[0], "BBOX");
        let (mins, maxs, max) = bbox_queries[idx];
        let rust_bbox: Vec<i32> = world
            .bbox_areas(mins, maxs, max)
            .into_iter()
            .map(AreaId::as_i32)
            .collect();
        let c_count = usize::try_from(parse_i32(&bbox_row[1])).expect("bbox count");
        let c_bbox: Vec<i32> = bbox_row[2..2 + c_count]
            .iter()
            .map(|s| parse_i32(s))
            .collect();
        assert_eq!(c_bbox, rust_bbox, "q3dm1 BBOX area {area_num}");
        compared += 1 + c_count;
    }

    for (s, e, max) in &trace_queries {
        let row = &rows[row_idx];
        row_idx += 1;
        assert_eq!(row[0], "TRACE");
        let rust_trace = world.trace_areas(*s, *e, *max);
        let c_count = usize::try_from(parse_i32(&row[1])).expect("trace count");
        assert_eq!(c_count, rust_trace.len(), "q3dm1 TRACE count");
        for (i, (area, pt)) in rust_trace.into_iter().enumerate() {
            let base = 2 + i * 4;
            assert_eq!(parse_i32(&row[base]), area.as_i32());
            for (c_idx, val) in pt.into_iter().enumerate() {
                let c_val = parse_hex_f32(&row[base + 1 + c_idx]);
                assert!(
                    (c_val - val).abs() <= 1e-4,
                    "q3dm1 TRACE pt {c_val} vs {val}"
                );
            }
            compared += 4;
        }
        compared += 1;
    }

    assert_eq!(row_idx, rows.len());
    eprintln!("q3dm1 AasWorld differential comparisons: {compared} (0 differences)");
    assert!(compared >= 900);
}
