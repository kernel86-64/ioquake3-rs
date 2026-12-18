use std::collections::HashSet;
use std::error::Error;
use std::path::Path;

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_debug::{
    AasBspEntities, AasClock, AasFrameError, AasHostState, AasWorldSummary, BspEntityParseError,
    BspEntityRecord, BspEpair, RouteStep, SWIMMING_PROBE_Z_OFFSET, aas_keep_face,
    aas_project_point_onto_vector, aas_swimming, bsp_model_mins_maxs_origin,
    inspect_aas_optimization, parse_inline_model_num, reachability_uses_encoded_face_edge,
    route_path_total_time, summarize_aas_world, trace_route_path,
};
use ioq3_botlib::aas_file::AAS_VERSION;
use ioq3_botlib::aas_reach::aas_best_reachable_area;
use ioq3_botlib::aas_route::AasRouting;
use ioq3_botlib::aas_world::{
    AREA_GROUNDED, AREA_LADDER, AREA_LIQUID, AREACONTENTS_JUMPPAD, AREACONTENTS_LAVA,
    AREACONTENTS_SLIME, AREACONTENTS_TELEPORTER, AREACONTENTS_WATER, AasWorld, FACE_GROUND,
    FACE_LADDER, FACE_SOLID, MapChecksumMode, PRESENCE_NORMAL, TFL_DEFAULT, TFL_LAVA, TFL_SLIME,
    TFL_WALK, TRAVEL_ELEVATOR, TRAVEL_FUNCBOB, TRAVEL_JUMPPAD, TRAVEL_WALK,
};
use ioq3_qcommon::cm_load::{CModel, ClipMap};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::radius_from_bounds;

const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";
const PLAYER_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const PLAYER_MAXS: [f32; 3] = [15.0, 15.0, 32.0];

const SAMPLE_ENTITY_LUMP: &str = r#"
// Worldspawn entity
{
"classname" "worldspawn"
"message" "Test Arena With Spaces"
"music" "music\track01.wav"
"empty_val" ""
"gravity" "800.5"
"spawnflags" "-12"
"origin" "  12.5   -48.25  100  "
"dupKey" "first"
"dupKey" "second"
}
/* Spawn point */
{
"classname" "info_player_deathmatch"
"origin" "-128 256 24"
"angle" "90"
}
{
"classname" "trigger_push"
"model" "*3"
"target" "pad_target_1"
"wait" "0.25"
}
{
"classname" "INFO_PLAYER_DEATHMATCH"
"origin" "512 -256 64"
}
"#;

fn assert_approx(actual: f32, expected: f32, tol: f32, context: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{context}: expected {expected} +/- {tol}, got {actual}"
    );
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

/// Build a valid synthetic 4-area world arranged along the X axis (`[0..64]`, `[64..128]`,
/// `[128..192]`, `[192..256]`) with a linear reachability chain `1 -> 2 -> 3 -> 4`,
/// one ladder face, and varied area flags/contents for diagnostics and swimming tests.
#[expect(
    clippy::too_many_lines,
    reason = "constructs a complete validated synthetic AAS dataset"
)]
fn synthetic_corridor_world() -> AasWorld {
    let mut planes = Vec::new();
    let p_x64 = plane_pair(&mut planes, [1.0, 0.0, 0.0], 64.0, 0);
    let p_x128 = plane_pair(&mut planes, [1.0, 0.0, 0.0], 128.0, 0);
    let p_x192 = plane_pair(&mut planes, [1.0, 0.0, 0.0], 192.0, 0);
    let p_z0 = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);

    let vertices = vec![
        [0.0, 0.0, 0.0],
        [64.0, 0.0, 0.0],
        [64.0, 64.0, 0.0],
        [0.0, 64.0, 0.0],
        [128.0, 0.0, 0.0],
        [128.0, 64.0, 0.0],
    ];

    let edges = vec![
        AasEdge::default(),
        AasEdge { vertices: [0, 1] },
        AasEdge { vertices: [1, 2] },
        AasEdge { vertices: [2, 3] },
        AasEdge { vertices: [3, 0] },
        AasEdge { vertices: [1, 4] },
        AasEdge { vertices: [4, 5] },
        AasEdge { vertices: [5, 2] },
    ];
    let edge_index = vec![0, 1, 2, 3, 4, 5, 6, 7, -2];

    let faces = vec![
        AasFace::default(),
        AasFace {
            plane_num: p_z0,
            face_flags: FACE_GROUND,
            num_edges: 4,
            first_edge: 1,
            front_area: 1,
            back_area: 0,
        },
        AasFace {
            plane_num: p_x64,
            face_flags: FACE_LADDER,
            num_edges: 4,
            first_edge: 5,
            front_area: 2,
            back_area: 1,
        },
        AasFace {
            plane_num: p_x128,
            face_flags: FACE_SOLID,
            num_edges: 4,
            first_edge: 1,
            front_area: 3,
            back_area: 2,
        },
    ];
    let face_index = vec![0, 1, 2, 3];

    let nodes = vec![
        AasNode::default(),
        AasNode {
            plane_num: p_x128,
            children: [3, 2],
        },
        AasNode {
            plane_num: p_x64,
            children: [-2, -1],
        },
        AasNode {
            plane_num: p_x192,
            children: [-4, -3],
        },
    ];

    let areas = vec![
        AasArea::default(),
        AasArea {
            area_num: 1,
            num_faces: 1,
            first_face: 1,
            mins: [0.0, 0.0, -64.0],
            maxs: [64.0, 64.0, 64.0],
            center: [32.0, 32.0, 0.0],
        },
        AasArea {
            area_num: 2,
            num_faces: 1,
            first_face: 2,
            mins: [64.0, 0.0, -64.0],
            maxs: [128.0, 64.0, 64.0],
            center: [96.0, 32.0, 0.0],
        },
        AasArea {
            area_num: 3,
            num_faces: 1,
            first_face: 3,
            mins: [128.0, 0.0, -64.0],
            maxs: [192.0, 64.0, 64.0],
            center: [160.0, 32.0, 0.0],
        },
        AasArea {
            area_num: 4,
            num_faces: 0,
            first_face: 0,
            mins: [192.0, 0.0, -64.0],
            maxs: [256.0, 64.0, 64.0],
            center: [224.0, 32.0, 0.0],
        },
    ];

    let reachability = vec![
        AasReachability::default(),
        AasReachability {
            area_num: 2,
            face_num: 1,
            edge_num: 1,
            start: [60.0, 32.0, 0.0],
            end: [68.0, 32.0, 0.0],
            travel_type: TRAVEL_WALK,
            travel_time: 20,
        },
        AasReachability {
            area_num: 3,
            face_num: 300,
            edge_num: 150,
            start: [124.0, 32.0, 0.0],
            end: [132.0, 32.0, 0.0],
            travel_type: TRAVEL_JUMPPAD,
            travel_time: 35,
        },
        AasReachability {
            area_num: 4,
            face_num: 2,
            edge_num: 0,
            start: [188.0, 32.0, 0.0],
            end: [196.0, 32.0, 0.0],
            travel_type: TRAVEL_ELEVATOR,
            travel_time: 45,
        },
        AasReachability {
            area_num: 3,
            face_num: 3,
            edge_num: 0,
            start: [196.0, 32.0, 0.0],
            end: [188.0, 32.0, 0.0],
            travel_type: TRAVEL_FUNCBOB,
            travel_time: 50,
        },
    ];

    let area_settings = vec![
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
            contents: AREACONTENTS_WATER,
            area_flags: AREA_LIQUID | AREA_LADDER,
            presence_type: PRESENCE_NORMAL,
            cluster: 1,
            cluster_area_num: 1,
            num_reachable_areas: 1,
            first_reachable_area: 2,
        },
        AasAreaSettings {
            contents: AREACONTENTS_JUMPPAD | AREACONTENTS_SLIME,
            area_flags: AREA_GROUNDED,
            presence_type: PRESENCE_NORMAL,
            cluster: 1,
            cluster_area_num: 2,
            num_reachable_areas: 1,
            first_reachable_area: 3,
        },
        AasAreaSettings {
            contents: AREACONTENTS_TELEPORTER | AREACONTENTS_LAVA,
            area_flags: AREA_GROUNDED | AREA_LIQUID,
            presence_type: PRESENCE_NORMAL,
            cluster: 1,
            cluster_area_num: 3,
            num_reachable_areas: 1,
            first_reachable_area: 4,
        },
    ];

    let data = AasData {
        version: AAS_VERSION,
        bsp_checksum: 0,
        bboxes: vec![AasBBox {
            presence_type: PRESENCE_NORMAL,
            flags: 0,
            mins: PLAYER_MINS,
            maxs: PLAYER_MAXS,
        }],
        vertices,
        planes,
        edges,
        edge_index,
        faces,
        face_index,
        areas,
        area_settings,
        reachability,
        nodes,
        portals: vec![AasPortal::default()],
        portal_index: Vec::new(),
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 4,
                num_reachability_areas: 4,
                num_portals: 0,
                first_portal: 0,
            },
        ],
    };
    AasWorld::from_data(data)
        .unwrap_or_else(|err| panic!("synthetic corridor world must validate: {err}"))
}

/// Build a vertically split world (`z > 0` = dry air area 1, `z <= 0` = liquid area 2)
/// to test `aas_swimming`'s exact `-24.0` Z probe offset.
fn vertical_liquid_world(liquid_contents: i32) -> AasWorld {
    let mut planes = Vec::new();
    let p_z0 = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);

    let data = AasData {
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
                num_faces: 0,
                first_face: 0,
                mins: [-100.0, -100.0, 0.0],
                maxs: [100.0, 100.0, 200.0],
                center: [0.0, 0.0, 100.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 0,
                first_face: 0,
                mins: [-100.0, -100.0, -200.0],
                maxs: [100.0, 100.0, 0.0],
                center: [0.0, 0.0, -100.0],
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
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
            AasAreaSettings {
                contents: liquid_contents,
                area_flags: AREA_LIQUID,
                presence_type: PRESENCE_NORMAL,
                cluster: 1,
                cluster_area_num: 1,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
        ],
        reachability: vec![AasReachability::default()],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: p_z0,
                children: [-1, -2],
            },
        ],
        portals: vec![AasPortal::default()],
        portal_index: Vec::new(),
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 2,
                num_reachability_areas: 0,
                num_portals: 0,
                first_portal: 0,
            },
        ],
    };
    AasWorld::from_data(data)
        .unwrap_or_else(|err| panic!("vertical liquid world must validate: {err}"))
}

fn verify_inline_model_bounds(clip_map: &ClipMap, map_name: &str, model_num: usize) {
    let (mins, maxs, origin) = bsp_model_mins_maxs_origin(clip_map, model_num, [0.0, 0.0, 0.0])
        .unwrap_or_else(|| panic!("{map_name} model *{model_num} must resolve"));
    assert_eq!(origin, [0.0, 0.0, 0.0], "{map_name} *{model_num} origin");
    for axis in 0..3 {
        assert!(
            mins[axis] <= maxs[axis],
            "{map_name} *{model_num} mins <= maxs on axis {axis}"
        );
    }

    let (rmins, rmaxs, rorigin) = bsp_model_mins_maxs_origin(clip_map, model_num, [0.0, 45.0, 0.0])
        .unwrap_or_else(|| panic!("{map_name} rotated *{model_num} must resolve"));
    assert_eq!(rorigin, [0.0, 0.0, 0.0], "{map_name} rotated origin");
    let expected_radius = radius_from_bounds(&mins, &maxs);
    for axis in 0..3 {
        assert_approx(
            rmins[axis],
            -expected_radius,
            1e-4,
            "rotated mins matches -radius",
        );
        assert_approx(
            rmaxs[axis],
            expected_radius,
            1e-4,
            "rotated maxs matches +radius",
        );
        assert!(
            rmins[axis] <= mins[axis] && rmaxs[axis] >= maxs[axis],
            "{map_name} *{model_num} rotated bounds must enclose unrotated bounds"
        );
    }
}

fn resolve_distinct_spawn_areas(
    world: &AasWorld,
    entities: &AasBspEntities,
) -> Vec<(usize, [f32; 3])> {
    let mut spawn_areas: Vec<(usize, [f32; 3])> = Vec::new();
    for ent in entities.find_by_classname("info_player_deathmatch") {
        let Some(origin) = entities.vector_for_bsp_epair_key(ent, "origin") else {
            continue;
        };
        let Some(resolved) = aas_best_reachable_area(world, origin, PLAYER_MINS, PLAYER_MAXS)
        else {
            continue;
        };
        let area_idx = resolved.area.index();
        if !spawn_areas
            .iter()
            .any(|&(existing, _)| existing == area_idx)
        {
            spawn_areas.push((area_idx, resolved.goal_origin));
        }
    }
    spawn_areas
}

fn assert_cycle_free_valid_steps(
    world: &AasWorld,
    map_name: &str,
    start_area: usize,
    goal_area: usize,
    steps: &[RouteStep],
) {
    let mut seen = HashSet::new();
    assert!(
        seen.insert(start_area),
        "start_area inserted into cycle checker"
    );
    for step in steps {
        assert!(
            seen.insert(step.area_num),
            "{map_name} route {start_area}->{goal_area} revisited area {}",
            step.area_num
        );
        let reach = world
            .reachability(step.reachability_num)
            .unwrap_or_else(|| {
                panic!(
                    "{map_name} step reachability {} must exist",
                    step.reachability_num
                )
            });
        assert_eq!(
            usize::try_from(reach.area_num).ok(),
            Some(step.area_num),
            "RouteStep area_num must match AasReachability::area_num"
        );
        assert_eq!(
            reach.travel_type, step.travel_type,
            "RouteStep travel_type must match AasReachability"
        );
        assert_eq!(
            reach.travel_time, step.travel_time,
            "RouteStep travel_time must match AasReachability"
        );
        assert!(
            step.start.iter().all(|c| c.is_finite()) && step.end.iter().all(|c| c.is_finite()),
            "RouteStep coordinates must be finite"
        );
    }
}

// ============================================================================
// Unit Tests: AasBspEntities & bsp_model_mins_maxs_origin
// ============================================================================

#[test]
fn bsp_entities_parse_and_one_based_iteration() {
    let store = AasBspEntities::parse(SAMPLE_ENTITY_LUMP)
        .unwrap_or_else(|err| panic!("valid entity lump must parse: {err}"));
    assert_eq!(store.len(), 4, "expected 4 parsed entities");
    assert!(!store.is_empty(), "store must not be empty");

    let mut visited = Vec::new();
    let mut cursor = 0_usize;
    while let Some(ent) = store.next_bsp_entity(cursor) {
        visited.push(ent);
        cursor = ent;
    }
    assert_eq!(
        visited,
        vec![1, 2, 3, 4],
        "next_bsp_entity must iterate 1..=len"
    );

    let iter_handles: Vec<usize> = store.iter().map(|(handle, _)| handle).collect();
    assert_eq!(
        iter_handles, visited,
        "iter() must yield identical 1-based handles"
    );
    assert_eq!(
        store.next_bsp_entity(usize::MAX),
        None,
        "overflowing cursor must return None"
    );
    assert!(
        store.entity(0).is_none(),
        "entity 0 is a sentinel and must return None"
    );
    assert!(
        store.entity(5).is_none(),
        "out-of-range entity handle must return None"
    );
}

#[test]
fn bsp_entities_string_queries_case_insensitive_and_quotes() {
    let store = AasBspEntities::parse(SAMPLE_ENTITY_LUMP)
        .unwrap_or_else(|err| panic!("valid entity lump must parse: {err}"));

    assert_eq!(
        store.value_for_bsp_epair_key(1, "CLASSNAME"),
        Some("worldspawn"),
        "classname lookup must be case-insensitive"
    );
    assert_eq!(
        store.value_for_bsp_epair_key(1, "message"),
        Some("Test Arena With Spaces"),
        "quoted value with spaces must stay intact"
    );
    assert_eq!(
        store.value_for_bsp_epair_key(1, "music"),
        Some(r"music\track01.wav"),
        "backslashes must be preserved under SCFL_NOSTRINGESCAPECHARS"
    );
    assert_eq!(
        store.value_for_bsp_epair_key(1, "empty_val"),
        Some(""),
        "empty quoted string must parse as empty string"
    );
    assert_eq!(
        store.value_for_bsp_epair_key(1, "dupkey"),
        Some("second"),
        "duplicate key should return last parsed value matching C prepended epair list"
    );
    assert_eq!(
        store.value_for_bsp_epair_key(0, "classname"),
        None,
        "entity 0 must return None for key queries"
    );
    assert_eq!(
        store.value_for_bsp_epair_key(1, "nonexistent"),
        None,
        "missing key must return None"
    );
}

#[test]
fn bsp_entities_numeric_and_classname_queries() {
    let store = AasBspEntities::parse(SAMPLE_ENTITY_LUMP)
        .unwrap_or_else(|err| panic!("valid entity lump must parse: {err}"));

    let world_origin = store
        .vector_for_bsp_epair_key(1, "ORIGIN")
        .unwrap_or_else(|| panic!("world origin vector must parse"));
    assert_approx(world_origin[0], 12.5, 1e-6, "origin x");
    assert_approx(world_origin[1], -48.25, 1e-6, "origin y");
    assert_approx(world_origin[2], 100.0, 1e-6, "origin z");

    let gravity = store
        .float_for_bsp_epair_key(1, "Gravity")
        .unwrap_or_else(|| panic!("gravity float must parse"));
    assert_approx(gravity, 800.5, 1e-6, "gravity float");

    let wait = store
        .float_for_bsp_epair_key(3, "wait")
        .unwrap_or_else(|| panic!("wait float must parse"));
    assert_approx(wait, 0.25, 1e-6, "wait float");

    assert_eq!(
        store.int_for_bsp_epair_key(1, "spawnflags"),
        Some(-12),
        "negative integer must parse"
    );
    assert_eq!(
        store.int_for_bsp_epair_key(2, "angle"),
        Some(90),
        "positive integer must parse"
    );
    assert_eq!(
        store.int_for_bsp_epair_key(1, "gravity"),
        None,
        "decimal float must not parse as i32"
    );
    assert_eq!(
        store.float_for_bsp_epair_key(1, "message"),
        None,
        "non-numeric text must not parse as f32"
    );
    assert_eq!(
        store.vector_for_bsp_epair_key(2, "angle"),
        None,
        "single scalar must not parse as 3D vector"
    );

    assert_eq!(
        store.find_by_classname("info_player_deathmatch"),
        vec![2, 4],
        "find_by_classname must match case-insensitively in 1-based order"
    );
    assert_eq!(
        store.find_by_classname("trigger_push"),
        vec![3],
        "trigger_push must be found at handle 3"
    );
    assert!(
        store.find_by_classname("does_not_exist").is_empty(),
        "unknown classname must yield empty Vec"
    );
    assert_eq!(
        store.inline_model_num(3),
        Some(3),
        "trigger_push model '*3' must parse to Some(3)"
    );
    assert_eq!(
        parse_inline_model_num(" *42 "),
        Some(42),
        "parse_inline_model_num must trim whitespace"
    );
    assert_eq!(
        parse_inline_model_num("models/mapobjects/lamp.md3"),
        None,
        "non-inline model path must return None"
    );
}

#[test]
fn bsp_entities_empty_and_edge_cases() {
    let empty = AasBspEntities::parse("   // only comment\n")
        .unwrap_or_else(|err| panic!("empty lump must parse: {err}"));
    assert!(empty.is_empty(), "empty lump must have 0 entities");
    assert_eq!(
        empty.next_bsp_entity(0),
        None,
        "next_bsp_entity(0) on empty store must return None"
    );

    let with_empty_block = AasBspEntities::parse("{}")
        .unwrap_or_else(|err| panic!("empty entity block parses: {err}"));
    assert_eq!(
        with_empty_block.len(),
        1,
        "single empty block must produce 1 record"
    );
    assert_eq!(
        with_empty_block.next_bsp_entity(0),
        Some(1),
        "empty block is still entity 1"
    );
    assert_eq!(
        with_empty_block.next_bsp_entity(1),
        None,
        "only one entity exists"
    );

    let malformed_vals = AasBspEntities::from_records(vec![BspEntityRecord {
        epairs: vec![
            BspEpair {
                key: "nan_float".to_owned(),
                value: "NaN".to_owned(),
            },
            BspEpair {
                key: "inf_float".to_owned(),
                value: "inf".to_owned(),
            },
            BspEpair {
                key: "four_vec".to_owned(),
                value: "1 2 3 4".to_owned(),
            },
            BspEpair {
                key: "two_vec".to_owned(),
                value: "1 2".to_owned(),
            },
            BspEpair {
                key: "nan_vec".to_owned(),
                value: "1 NaN 3".to_owned(),
            },
        ],
    }]);
    assert_eq!(
        malformed_vals.float_for_bsp_epair_key(1, "nan_float"),
        None,
        "NaN float must be rejected"
    );
    assert_eq!(
        malformed_vals.float_for_bsp_epair_key(1, "inf_float"),
        None,
        "infinite float must be rejected"
    );
    assert_eq!(
        malformed_vals.vector_for_bsp_epair_key(1, "four_vec"),
        None,
        "4-component vector must be rejected"
    );
    assert_eq!(
        malformed_vals.vector_for_bsp_epair_key(1, "two_vec"),
        None,
        "2-component vector must be rejected"
    );
    assert_eq!(
        malformed_vals.vector_for_bsp_epair_key(1, "nan_vec"),
        None,
        "vector containing NaN must be rejected"
    );
}

#[test]
fn bsp_entities_parse_rejects_malformed_lumps() {
    let err_unexpected = AasBspEntities::parse("\"classname\" \"worldspawn\"")
        .err()
        .unwrap_or_else(|| panic!("missing opening brace must fail"));
    assert!(
        matches!(err_unexpected, BspEntityParseError::UnexpectedToken { .. }),
        "expected UnexpectedToken, got {err_unexpected:?}"
    );
    assert!(
        !err_unexpected.to_string().is_empty() && err_unexpected.source().is_none(),
        "UnexpectedToken must format non-empty message with no inner source"
    );

    let err_unquoted_key = AasBspEntities::parse("{ classname \"worldspawn\" }")
        .err()
        .unwrap_or_else(|| panic!("unquoted key must fail"));
    assert!(
        matches!(
            err_unquoted_key,
            BspEntityParseError::ExpectedQuotedKey { .. }
        ),
        "expected ExpectedQuotedKey, got {err_unquoted_key:?}"
    );
    assert!(
        !err_unquoted_key.to_string().is_empty(),
        "ExpectedQuotedKey Display must be non-empty"
    );

    let err_unclosed = AasBspEntities::parse("{ \"classname\" \"worldspawn\"")
        .err()
        .unwrap_or_else(|| panic!("missing closing brace must fail"));
    assert!(
        matches!(err_unclosed, BspEntityParseError::UnclosedEntity { .. }),
        "expected UnclosedEntity, got {err_unclosed:?}"
    );
    assert!(
        !err_unclosed.to_string().is_empty(),
        "UnclosedEntity Display must be non-empty"
    );

    let err_missing_val = AasBspEntities::parse("{ \"classname\" }")
        .err()
        .unwrap_or_else(|| panic!("missing epair value must fail"));
    assert!(
        matches!(err_missing_val, BspEntityParseError::Script(_)),
        "expected Script error for missing value string, got {err_missing_val:?}"
    );
    assert!(
        err_missing_val.source().is_some(),
        "Script variant must expose underlying ScriptError via Error::source"
    );
}

#[test]
fn bsp_model_mins_maxs_origin_unrotated_and_rotated_expansion() {
    let mut clip = ClipMap::default();
    clip.models.push(CModel {
        mins: [-512.0, -512.0, -128.0],
        maxs: [512.0, 512.0, 256.0],
        ..CModel::default()
    });
    clip.models.push(CModel {
        mins: [-16.0, -32.0, -8.0],
        maxs: [48.0, 16.0, 24.0],
        ..CModel::default()
    });

    let (mins, maxs, origin) = bsp_model_mins_maxs_origin(&clip, 1, [0.0, 0.0, 0.0])
        .unwrap_or_else(|| panic!("model 1 must exist"));
    assert_eq!(
        mins,
        [-16.0, -32.0, -8.0],
        "unrotated mins must match model bounds"
    );
    assert_eq!(
        maxs,
        [48.0, 16.0, 24.0],
        "unrotated maxs must match model bounds"
    );
    assert_eq!(origin, [0.0, 0.0, 0.0], "origin must always be zero");

    let expected_radius = radius_from_bounds(&[-16.0, -32.0, -8.0], &[48.0, 16.0, 24.0]);
    for angles in [
        [45.0, 0.0, 0.0],
        [0.0, 90.0, 0.0],
        [0.0, 0.0, -30.0],
        [15.0, 45.0, 60.0],
    ] {
        let (rmins, rmaxs, rorigin) = AasBspEntities::bsp_model_mins_maxs_origin(&clip, 1, angles)
            .unwrap_or_else(|| panic!("rotated model 1 must exist for angles {angles:?}"));
        for axis in 0..3 {
            assert_approx(
                rmins[axis],
                -expected_radius,
                1e-5,
                "rotated mins must equal -radius",
            );
            assert_approx(
                rmaxs[axis],
                expected_radius,
                1e-5,
                "rotated maxs must equal +radius",
            );
            assert!(
                rmins[axis] <= mins[axis] && rmaxs[axis] >= maxs[axis],
                "rotated cube must enclose unrotated bounds on axis {axis}"
            );
        }
        assert_eq!(
            rorigin,
            [0.0, 0.0, 0.0],
            "rotated model origin must be zero"
        );
    }

    assert_eq!(
        bsp_model_mins_maxs_origin(&clip, 2, [0.0, 0.0, 0.0]),
        None,
        "out-of-range model_num must return None"
    );
}

// ============================================================================
// Unit Tests: AasClock & aas_swimming
// ============================================================================

#[test]
fn aas_clock_monotonic_frame_progression_and_deltas() {
    let mut clock = AasClock::new();
    assert_approx(clock.aas_time(), 0.0, 1e-6, "initial time");
    assert_eq!(clock.num_frames(), 0, "initial frame count");
    assert!(!clock.is_loaded(), "initial clock must be unloaded");
    assert!(
        !clock.is_initialized(),
        "initial clock must not be initialized"
    );
    assert_eq!(
        clock.state(),
        AasHostState::Unloaded,
        "initial host state must be Unloaded"
    );

    let dt0 = clock
        .start_frame(0.0)
        .unwrap_or_else(|err| panic!("frame at 0.0 must succeed: {err}"));
    assert_approx(dt0, 0.0, 1e-6, "first frame delta at 0.0");
    assert_eq!(clock.num_frames(), 1, "frame count after first frame");
    assert!(
        !clock.is_initialized(),
        "unloaded clock must not become initialized on start_frame"
    );

    let dt1 = clock
        .start_frame(0.05)
        .unwrap_or_else(|err| panic!("frame at 0.05 must succeed: {err}"));
    assert_approx(dt1, 0.05, 1e-6, "second frame delta");
    assert_approx(clock.aas_time(), 0.05, 1e-6, "time after 0.05");
    assert_approx(clock.last_delta(), 0.05, 1e-6, "last_delta after 0.05");

    let dt_pause = clock
        .start_frame(0.05)
        .unwrap_or_else(|err| panic!("paused frame at 0.05 must succeed: {err}"));
    assert_approx(dt_pause, 0.0, 1e-6, "paused frame delta");
    assert_eq!(clock.num_frames(), 3, "frame count includes paused frame");
}

#[test]
fn aas_clock_lifecycle_and_invalid_timestamps() {
    let mut clock = AasClock::new();
    clock.mark_loaded();
    assert!(clock.is_loaded(), "clock must report loaded");
    assert!(
        !clock.is_initialized(),
        "loaded clock waits for start_frame/set_initialized"
    );

    let dt = clock
        .start_frame(0.15)
        .unwrap_or_else(|err| panic!("frame at 0.15 must succeed: {err}"));
    assert_approx(dt, 0.15, 1e-6, "delta from 0.0 to 0.15");
    assert!(
        clock.is_initialized(),
        "start_frame must complete initialization for a loaded host"
    );
    assert_eq!(
        clock.state(),
        AasHostState::Initialized,
        "state must be Initialized"
    );

    let prev_frames = clock.num_frames();
    let back_err = clock
        .start_frame(0.10)
        .err()
        .unwrap_or_else(|| panic!("backward time must fail"));
    assert_eq!(
        back_err,
        AasFrameError::NonMonotonicTime {
            previous: 0.15,
            current: 0.10,
        },
        "backward time must fail with NonMonotonicTime"
    );
    assert!(
        !back_err.to_string().is_empty(),
        "NonMonotonicTime Display must be non-empty"
    );

    let neg_err = clock
        .start_frame(-1.0)
        .err()
        .unwrap_or_else(|| panic!("negative time must fail"));
    assert_eq!(
        neg_err,
        AasFrameError::NegativeTime { time: -1.0 },
        "negative time must fail with NegativeTime"
    );
    assert!(
        !neg_err.to_string().is_empty(),
        "NegativeTime Display must be non-empty"
    );

    assert!(
        matches!(
            clock.start_frame(f32::NAN),
            Err(AasFrameError::NonFiniteTime { .. })
        ),
        "NaN time must fail with NonFiniteTime"
    );
    let inf_err = clock
        .start_frame(f32::INFINITY)
        .err()
        .unwrap_or_else(|| panic!("infinite time must fail"));
    assert_eq!(
        inf_err,
        AasFrameError::NonFiniteTime {
            time: f32::INFINITY
        },
        "infinite time must fail with NonFiniteTime"
    );
    assert!(
        !inf_err.to_string().is_empty(),
        "NonFiniteTime Display must be non-empty"
    );
    assert_approx(
        clock.aas_time(),
        0.15,
        1e-6,
        "rejected frames must not alter clock time",
    );
    assert_eq!(
        clock.num_frames(),
        prev_frames,
        "rejected frames must not increment frame count"
    );

    clock.shutdown();
    assert_approx(clock.aas_time(), 0.0, 1e-6, "time after shutdown");
    assert_eq!(clock.num_frames(), 0, "frames after shutdown");
    assert!(!clock.is_loaded(), "unloaded after shutdown");
    assert!(!clock.is_initialized(), "uninitialized after shutdown");

    clock.set_initialized();
    assert!(
        clock.is_loaded() && clock.is_initialized(),
        "set_initialized sets both loaded and initialized"
    );
}

#[test]
fn aas_swimming_probes_24_units_below_origin_for_all_liquids() {
    assert_approx(
        SWIMMING_PROBE_Z_OFFSET,
        24.0,
        1e-6,
        "swimming probe offset must be 24 units",
    );

    for (label, contents) in [
        ("water", AREACONTENTS_WATER),
        ("slime", AREACONTENTS_SLIME),
        ("lava", AREACONTENTS_LAVA),
    ] {
        let world = vertical_liquid_world(contents);
        assert!(
            aas_swimming(&world, [0.0, 0.0, 20.0]),
            "{label}: origin at z=20 probes z=-4 inside liquid"
        );
        assert!(
            aas_swimming(&world, [0.0, 0.0, 24.0]),
            "{label}: origin at z=24 probes z=0 on liquid boundary"
        );
        assert!(
            !aas_swimming(&world, [0.0, 0.0, 30.0]),
            "{label}: origin at z=30 probes z=6 in dry air"
        );
    }

    let dry_jumppad = vertical_liquid_world(AREACONTENTS_JUMPPAD);
    assert!(
        !aas_swimming(&dry_jumppad, [0.0, 0.0, 10.0]),
        "jump pad without liquid contents must not report swimming"
    );

    let proj = aas_project_point_onto_vector([5.0, 10.0, 0.0], [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
    assert_approx(proj[0], 5.0, 1e-5, "projected x");
    assert_approx(proj[1], 0.0, 1e-5, "projected y");
    assert_approx(proj[2], 0.0, 1e-5, "projected z");
}

// ============================================================================
// Unit Tests: Summaries, Optimization Inspection & Synthetic Route Tracing
// ============================================================================

#[test]
fn synthetic_world_summary_and_optimization_report() {
    let world = synthetic_corridor_world();
    let entities = AasBspEntities::parse(
        r#"{ "classname" "worldspawn" } { "classname" "info_player_deathmatch" }"#,
    )
    .unwrap_or_else(|err| panic!("synthetic entities must parse: {err}"));

    let summary = summarize_aas_world(&world, Some(&entities));
    assert_eq!(
        summary,
        AasWorldSummary {
            area_count: 4,
            face_count: 3,
            reachability_count: 4,
            cluster_count: 1,
            portal_count: 0,
            grounded_areas: 3,
            swim_areas: 2,
            jumppad_areas: 1,
            teleporter_areas: 1,
            bsp_entity_count: 2,
        },
        "summary counts must match synthetic corridor world"
    );
    assert_eq!(
        summarize_aas_world(&world, None).bsp_entity_count,
        0,
        "summary without BSP entities must report bsp_entity_count == 0"
    );

    let opt = inspect_aas_optimization(&world);
    assert_eq!(opt.total_faces, 3, "synthetic world has 3 non-dummy faces");
    assert_eq!(opt.retained_faces, 1, "only the 1 FACE_LADDER face is kept");
    assert_eq!(opt.droppable_faces, 2, "ground + solid faces are droppable");
    assert_eq!(opt.total_edges, 7, "7 non-dummy edges");
    assert_eq!(
        opt.retained_edges, 4,
        "ladder face references 4 distinct edges (5, 6, 7, 2)"
    );
    assert_eq!(opt.total_vertices, 6, "6 vertices total");
    assert_eq!(
        opt.retained_vertices, 4,
        "retained edges reference vertices 1, 2, 4, 5"
    );
    assert_eq!(
        opt.special_encoded_reachabilities, 3,
        "JUMPPAD, ELEVATOR, and FUNCBOB use encoded face/edge payloads"
    );
    assert!(
        !opt.is_optimized,
        "world with droppable non-ladder faces is not yet optimized"
    );
    assert!(
        aas_keep_face(&world.data().faces[2]),
        "ladder face must pass aas_keep_face"
    );
    assert!(
        !aas_keep_face(&world.data().faces[1]),
        "ground face must not pass aas_keep_face"
    );
    assert!(
        reachability_uses_encoded_face_edge(TRAVEL_JUMPPAD),
        "TRAVEL_JUMPPAD uses encoded face/edge"
    );
    assert!(
        !reachability_uses_encoded_face_edge(TRAVEL_WALK),
        "TRAVEL_WALK does not use encoded face/edge"
    );
}

#[test]
fn synthetic_trace_route_path_multi_hop_and_edge_cases() {
    let world = synthetic_corridor_world();
    let mut routing = AasRouting::new(&world);
    let all_flags = TFL_DEFAULT | TFL_SLIME | TFL_LAVA;

    let steps = trace_route_path(&world, &mut routing, 1, [32.0, 32.0, 0.0], 4, all_flags, 16);
    assert_eq!(
        steps,
        vec![
            RouteStep {
                area_num: 2,
                reachability_num: 1,
                travel_type: TRAVEL_WALK,
                start: [60.0, 32.0, 0.0],
                end: [68.0, 32.0, 0.0],
                travel_time: 20,
            },
            RouteStep {
                area_num: 3,
                reachability_num: 2,
                travel_type: TRAVEL_JUMPPAD,
                start: [124.0, 32.0, 0.0],
                end: [132.0, 32.0, 0.0],
                travel_time: 35,
            },
            RouteStep {
                area_num: 4,
                reachability_num: 3,
                travel_type: TRAVEL_ELEVATOR,
                start: [188.0, 32.0, 0.0],
                end: [196.0, 32.0, 0.0],
                travel_time: 45,
            },
        ],
        "trace_route_path must walk 1 -> 2 -> 3 -> 4"
    );
    assert_eq!(
        route_path_total_time(&steps),
        100,
        "total reachability travel time must equal 20 + 35 + 45"
    );

    let truncated = trace_route_path(&world, &mut routing, 1, [32.0, 32.0, 0.0], 4, all_flags, 2);
    assert_eq!(
        truncated.len(),
        2,
        "max_steps=2 must cap the path at 2 hops"
    );
    assert_eq!(
        truncated[1].area_num, 3,
        "second hop must terminate in area 3"
    );

    assert!(
        trace_route_path(&world, &mut routing, 1, [32.0, 32.0, 0.0], 1, all_flags, 10).is_empty(),
        "start == goal must return empty path"
    );
    assert!(
        trace_route_path(&world, &mut routing, 1, [32.0, 32.0, 0.0], 4, all_flags, 0).is_empty(),
        "max_steps == 0 must return empty path"
    );
    assert!(
        trace_route_path(&world, &mut routing, 0, [32.0, 32.0, 0.0], 4, all_flags, 10).is_empty(),
        "dummy start_area 0 must return empty path"
    );
    assert!(
        trace_route_path(
            &world,
            &mut routing,
            1,
            [32.0, 32.0, 0.0],
            99,
            all_flags,
            10
        )
        .is_empty(),
        "out-of-range goal_area must return empty path"
    );
    assert!(
        trace_route_path(&world, &mut routing, 1, [32.0, 32.0, 0.0], 4, TFL_WALK, 10).is_empty(),
        "walk-only flags cannot traverse water/jumppad/elevator chain"
    );
}

// ============================================================================
// Real Q3A Asset Tests (`q3dm1` & `q3dm17`, gracefully skipped if absent)
// ============================================================================

#[test]
fn real_q3dm1_and_q3dm17_bsp_entities_and_inline_models() {
    for map_name in ["q3dm1", "q3dm17"] {
        let Some((world, clip_map)) = load_real_map(map_name) else {
            return;
        };

        let entities = AasBspEntities::from_clip_map(&clip_map)
            .unwrap_or_else(|err| panic!("{map_name} BSP entity lump must parse: {err}"));
        assert!(
            entities.len() >= 20,
            "{map_name} must contain at least 20 BSP entities, got {}",
            entities.len()
        );

        let mut count = 0_usize;
        let mut cursor = 0_usize;
        while let Some(ent) = entities.next_bsp_entity(cursor) {
            assert_eq!(
                ent,
                count + 1,
                "{map_name} handles must be contiguous 1..=len"
            );
            count += 1;
            cursor = ent;
        }
        assert_eq!(
            count,
            entities.len(),
            "{map_name} next_bsp_entity count must match len()"
        );
        assert_eq!(
            entities.value_for_bsp_epair_key(1, "classname"),
            Some("worldspawn"),
            "{map_name} entity 1 must be worldspawn"
        );

        let spawns = entities.find_by_classname("info_player_deathmatch");
        assert!(
            spawns.len() >= 4,
            "{map_name} must have at least 4 info_player_deathmatch spawns, got {}",
            spawns.len()
        );
        for &ent in &spawns {
            let origin = entities
                .vector_for_bsp_epair_key(ent, "origin")
                .unwrap_or_else(|| panic!("{map_name} spawn entity {ent} must have origin vector"));
            assert!(
                origin.iter().all(|c| c.is_finite()),
                "{map_name} spawn entity {ent} origin must be finite"
            );
            assert!(
                !aas_swimming(&world, origin),
                "{map_name} spawn entity {ent} at {origin:?} should not be swimming"
            );
        }

        let pushers = entities.find_by_classname("trigger_push");
        if map_name == "q3dm17" {
            assert!(
                !pushers.is_empty(),
                "q3dm17 must have trigger_push jump pads"
            );
        }
        let inline_count = clip_map.inline_model_count();
        for &ent in &pushers {
            let model_num = entities
                .inline_model_num(ent)
                .unwrap_or_else(|| panic!("{map_name} trigger_push {ent} must reference *N model"));
            assert!(
                model_num >= 1 && model_num < inline_count,
                "{map_name} trigger_push {ent} model *{model_num} must be in 1..{inline_count}"
            );
        }

        assert!(
            inline_count >= 1,
            "{map_name} must at least contain world model 0"
        );
        if map_name == "q3dm17" {
            assert!(
                inline_count > 1,
                "q3dm17 must have inline brush submodels *1..*N"
            );
        }
        for model_num in 0..inline_count {
            verify_inline_model_bounds(&clip_map, map_name, model_num);
        }
        assert_eq!(
            bsp_model_mins_maxs_origin(&clip_map, inline_count, [0.0, 0.0, 0.0]),
            None,
            "{map_name} past-the-end model index must return None"
        );

        eprintln!(
            "{map_name} BSP entities OK: total={}, spawns={}, trigger_push={}, inline_models={}",
            entities.len(),
            spawns.len(),
            pushers.len(),
            inline_count - 1,
        );
    }
}

#[test]
fn real_q3dm1_and_q3dm17_world_summary_and_optimization_report() {
    let mut total_jumppad_areas = 0_usize;
    let mut total_teleporter_areas = 0_usize;

    for map_name in ["q3dm1", "q3dm17"] {
        let Some((world, clip_map)) = load_real_map(map_name) else {
            return;
        };
        let entities = AasBspEntities::from_clip_map(&clip_map)
            .unwrap_or_else(|err| panic!("{map_name} entities parse: {err}"));

        let summary = summarize_aas_world(&world, Some(&entities));
        assert!(summary.area_count > 100, "{map_name} area_count > 100");
        assert!(
            summary.reachability_count > 100,
            "{map_name} reachability_count > 100"
        );
        assert!(summary.cluster_count >= 1, "{map_name} cluster_count >= 1");
        assert!(
            summary.grounded_areas > 50,
            "{map_name} must have > 50 grounded areas, got {}",
            summary.grounded_areas
        );
        assert_eq!(
            summary.bsp_entity_count,
            entities.len(),
            "{map_name} bsp_entity_count matches parsed entities"
        );
        if map_name == "q3dm17" {
            assert!(
                summary.jumppad_areas > 0,
                "q3dm17 must have non-zero jumppad_areas"
            );
            assert!(
                summary.teleporter_areas > 0,
                "q3dm17 must have non-zero teleporter_areas"
            );
        }
        total_jumppad_areas += summary.jumppad_areas;
        total_teleporter_areas += summary.teleporter_areas;

        let opt = inspect_aas_optimization(&world);
        assert_eq!(
            opt.retained_faces + opt.droppable_faces,
            opt.total_faces,
            "{map_name} retained + droppable faces must equal total_faces"
        );
        assert!(
            opt.retained_edges <= opt.total_edges,
            "{map_name} retained_edges <= total_edges"
        );
        assert!(
            opt.retained_vertices <= opt.total_vertices,
            "{map_name} retained_vertices <= total_vertices"
        );
        if map_name == "q3dm17" {
            assert!(
                opt.special_encoded_reachabilities > 0,
                "q3dm17 should have special encoded jump-pad reachabilities"
            );
        }

        eprintln!(
            "{map_name} summary: areas={}, faces={}, reach={}, clusters={}, portals={}, grounded={}, swim={}, jumppad={}, teleporter={}, entities={}, opt_droppable_faces={}, opt_special_reach={}",
            summary.area_count,
            summary.face_count,
            summary.reachability_count,
            summary.cluster_count,
            summary.portal_count,
            summary.grounded_areas,
            summary.swim_areas,
            summary.jumppad_areas,
            summary.teleporter_areas,
            summary.bsp_entity_count,
            opt.droppable_faces,
            opt.special_encoded_reachabilities,
        );
    }

    assert!(
        total_jumppad_areas > 0 && total_teleporter_areas > 0,
        "Q3A maps must report non-zero jumppad and teleporter counts"
    );
}

#[test]
fn real_q3dm1_trace_route_path_between_distinct_spawns() {
    let Some((world, clip_map)) = load_real_map("q3dm1") else {
        return;
    };
    let entities = AasBspEntities::from_clip_map(&clip_map)
        .unwrap_or_else(|err| panic!("q3dm1 entities must parse: {err}"));
    let spawn_areas = resolve_distinct_spawn_areas(&world, &entities);
    assert!(
        spawn_areas.len() >= 4,
        "q3dm1 should resolve at least 4 distinct spawn AAS areas, got {}",
        spawn_areas.len()
    );

    let mut routing = AasRouting::new(&world);
    let mut verified_pairs = 0_usize;
    let mut multi_hop_pairs = 0_usize;

    for (i, &(start_area, start_origin)) in spawn_areas.iter().enumerate() {
        for (j, &(goal_area, _)) in spawn_areas.iter().enumerate() {
            if i == j {
                continue;
            }
            let steps = trace_route_path(
                &world,
                &mut routing,
                start_area,
                start_origin,
                goal_area,
                TFL_DEFAULT,
                256,
            );
            assert!(
                !steps.is_empty(),
                "q3dm1 route from spawn area {start_area} to {goal_area} must be non-empty"
            );
            assert_eq!(
                steps.last().map(|s| s.area_num),
                Some(goal_area),
                "q3dm1 route from {start_area} must reach goal area {goal_area}"
            );
            assert_cycle_free_valid_steps(&world, "q3dm1", start_area, goal_area, &steps);
            assert!(
                route_path_total_time(&steps) > 0,
                "q3dm1 route {start_area}->{goal_area} must have positive travel time"
            );
            if steps.len() > 1 {
                multi_hop_pairs += 1;
            }
            verified_pairs += 1;
        }
    }

    assert!(
        verified_pairs >= 12,
        "expected at least 12 verified spawn-to-spawn pairs on q3dm1, got {verified_pairs}"
    );
    assert!(
        multi_hop_pairs >= 6,
        "expected multiple multi-hop routes on q3dm1, got {multi_hop_pairs}"
    );
    eprintln!(
        "q3dm1 trace_route_path OK: distinct_spawns={}, verified_pairs={}, multi_hop_pairs={}",
        spawn_areas.len(),
        verified_pairs,
        multi_hop_pairs,
    );
}

#[test]
fn real_q3dm17_trace_route_path_across_jumppads_and_teleporters() {
    let Some((world, clip_map)) = load_real_map("q3dm17") else {
        return;
    };
    let entities = AasBspEntities::from_clip_map(&clip_map)
        .unwrap_or_else(|err| panic!("q3dm17 entities must parse: {err}"));
    let spawn_areas = resolve_distinct_spawn_areas(&world, &entities);
    assert!(
        spawn_areas.len() >= 4,
        "q3dm17 should resolve at least 4 distinct spawn AAS areas, got {}",
        spawn_areas.len()
    );

    let mut routing = AasRouting::new(&world);
    let mut reached_pairs = 0_usize;
    let mut special_hop_count = 0_usize;

    for (i, &(start_area, start_origin)) in spawn_areas.iter().enumerate() {
        for (j, &(goal_area, _)) in spawn_areas.iter().enumerate() {
            if i == j {
                continue;
            }
            let steps = trace_route_path(
                &world,
                &mut routing,
                start_area,
                start_origin,
                goal_area,
                TFL_DEFAULT,
                256,
            );
            if steps.is_empty() {
                continue;
            }
            assert_cycle_free_valid_steps(&world, "q3dm17", start_area, goal_area, &steps);
            special_hop_count += steps
                .iter()
                .filter(|step| reachability_uses_encoded_face_edge(step.travel_type))
                .count();
            if steps.last().map(|s| s.area_num) == Some(goal_area) {
                reached_pairs += 1;
            }
        }
    }

    assert!(
        reached_pairs >= 12,
        "expected at least 12 completed spawn routes on q3dm17, got {reached_pairs}"
    );
    assert!(
        special_hop_count > 0,
        "expected q3dm17 spawn routes to traverse at least one jump pad"
    );
    eprintln!(
        "q3dm17 trace_route_path OK: distinct_spawns={}, reached_pairs={}, special_hops={}",
        spawn_areas.len(),
        reached_pairs,
        special_hop_count,
    );
}
