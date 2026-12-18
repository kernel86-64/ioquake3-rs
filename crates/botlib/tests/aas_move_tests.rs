use std::path::Path;

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_file::AAS_VERSION;
use ioq3_botlib::aas_move::{
    AasMoveSettings, AasTrace, GroundState, PredictMovementInput, SE_ENTERAREA, SE_ENTERLAVA,
    SE_ENTERSLIME, SE_ENTERWATER, SE_GAP, SE_HITBOUNDINGBOX, SE_HITGROUND, SE_HITGROUNDAREA,
    SE_HITGROUNDDAMAGE, SE_LEAVEGROUND, SE_NONE, SE_TOUCHCLUSTERPORTAL, SE_TOUCHJUMPPAD,
    SE_TOUCHTELEPORTER, aas_accelerate, aas_against_ladder, aas_apply_friction,
    aas_bfg_jump_z_velocity, aas_bfg_jump_z_velocity_with_clipmap, aas_client_movement_hit_bbox,
    aas_clip_to_bbox, aas_drop_to_floor, aas_drop_to_floor_with_clipmap,
    aas_horizontal_velocity_for_jump, aas_jump_reach_run_start, aas_on_ground, aas_point_contents,
    aas_predict_client_movement, aas_predict_client_movement_with_clipmap,
    aas_rocket_jump_z_velocity, aas_rocket_jump_z_velocity_with_clipmap, aas_set_movedir,
    aas_swimming, aas_swimming_with_clipmap, aas_test_movement_prediction, trace_client_bbox,
};
use ioq3_botlib::aas_world::{
    AREA_GROUNDED, AREA_LADDER, AREA_LIQUID, AREACONTENTS_CLUSTERPORTAL, AREACONTENTS_DONOTENTER,
    AREACONTENTS_JUMPPAD, AREACONTENTS_LAVA, AREACONTENTS_SLIME, AREACONTENTS_TELEPORTER,
    AREACONTENTS_WATER, AasAreaInfo, AasWorld, AreaId, FACE_GROUND, FACE_LADDER, MapChecksumMode,
    PRESENCE_CROUCH, PRESENCE_NORMAL, TRAVEL_JUMP, TRAVEL_WALK,
};
use ioq3_botlib::libvar::LibVarSystem;
use ioq3_qcommon::cm_load::{
    CONTENTS_LAVA, CONTENTS_SLIME, CONTENTS_SOLID, CONTENTS_WATER, ClipMap,
};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{vector_length, vector_subtract};

const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";
const BOT_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const BOT_MAXS: [f32; 3] = [15.0, 15.0, 32.0];

fn assert_approx(actual: f32, expected: f32, tol: f32, context: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{context}: expected {expected} +/- {tol}, got {actual}"
    );
}

fn plane_pair(planes: &mut Vec<AasPlane>, normal: [f32; 3], dist: f32, plane_type: i32) -> i32 {
    let idx = i32::try_from(planes.len()).unwrap_or_else(|err| panic!("plane index: {err}"));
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

fn validate_world(data: AasData, label: &str) -> AasWorld {
    AasWorld::from_data(data).unwrap_or_else(|err| panic!("{label} must validate: {err}"))
}

/// Open two-area flat floor world:
/// - `z < 0`: solid
/// - `z >= 0, x < 50`: Area 1 (normal + crouch)
/// - `z >= 0, x >= 50`: Area 2 (customizable contents and presence)
fn two_area_floor_world(area2_contents: i32, area2_presence: i32) -> AasWorld {
    let mut planes = Vec::new();
    let p_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);
    let p_split_x = plane_pair(&mut planes, [1.0, 0.0, 0.0], 50.0, 0);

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
                mins: [-500.0, -500.0, 0.0],
                maxs: [50.0, 500.0, 500.0],
                center: [0.0, 0.0, 24.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 0,
                first_face: 0,
                mins: [50.0, -500.0, 0.0],
                maxs: [500.0, 500.0, 500.0],
                center: [100.0, 0.0, 24.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
            AasAreaSettings {
                contents: area2_contents,
                area_flags: AREA_GROUNDED,
                presence_type: area2_presence,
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
                plane_num: p_floor,
                children: [2, 0],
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
                num_areas: 2,
                num_reachability_areas: 2,
                num_portals: 0,
                first_portal: 0,
            },
        ],
    };

    validate_world(data, "two_area_floor_world")
}

/// Step-up world:
/// - `x < 0`: floor at `z = 0` (`z >= 0` is Area 1)
/// - `x >= 0`: floor at `z = step_height` (`z >= step_height` is Area 2)
fn step_world(step_height: f32) -> AasWorld {
    let mut planes = Vec::new();
    let p_step_wall = plane_pair(&mut planes, [1.0, 0.0, 0.0], 0.0, 0);
    let p_low_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);
    let p_high_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], step_height, 2);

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
                mins: [-200.0, -200.0, 0.0],
                maxs: [0.0, 200.0, 200.0],
                center: [-50.0, 0.0, 24.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 0,
                first_face: 0,
                mins: [0.0, -200.0, step_height],
                maxs: [200.0, 200.0, 200.0],
                center: [50.0, 0.0, step_height + 24.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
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
                plane_num: p_step_wall,
                children: [2, 3],
            },
            AasNode {
                plane_num: p_high_floor,
                children: [-2, 0],
            },
            AasNode {
                plane_num: p_low_floor,
                children: [-1, 0],
            },
        ],
        portals: vec![AasPortal::default()],
        portal_index: Vec::new(),
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 2,
                num_reachability_areas: 2,
                num_portals: 0,
                first_portal: 0,
            },
        ],
    };

    validate_world(data, "step_world")
}

/// Ledge/gap world:
/// - `x < 0`: floor at `z = 0` (`z >= 0` is Area 1)
/// - `x >= 0`: deep pit with floor at `z = -120` (`z >= -120` is Area 2 with `pit_contents`)
fn gap_world(pit_contents: i32) -> AasWorld {
    let mut planes = Vec::new();
    let p_ledge_edge = plane_pair(&mut planes, [1.0, 0.0, 0.0], 0.0, 0);
    let p_ledge_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);
    let p_pit_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], -120.0, 2);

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
                mins: [-200.0, -200.0, 0.0],
                maxs: [0.0, 200.0, 200.0],
                center: [-50.0, 0.0, 24.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 0,
                first_face: 0,
                mins: [0.0, -200.0, -120.0],
                maxs: [200.0, 200.0, 200.0],
                center: [50.0, 0.0, -60.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
            AasAreaSettings {
                contents: pit_contents,
                area_flags: if pit_contents != 0 { AREA_LIQUID } else { 0 },
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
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
                plane_num: p_ledge_edge,
                children: [2, 3],
            },
            AasNode {
                plane_num: p_pit_floor,
                children: [-2, 0],
            },
            AasNode {
                plane_num: p_ledge_floor,
                children: [-1, 0],
            },
        ],
        portals: vec![AasPortal::default()],
        portal_index: Vec::new(),
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 2,
                num_reachability_areas: 2,
                num_portals: 0,
                first_portal: 0,
            },
        ],
    };

    validate_world(data, "gap_world")
}

/// Steep slope world: single plane `0.8 * x + 0.6 * z = 0` (`normal.z = 0.6 < 0.7`).
fn steep_slope_world() -> AasWorld {
    let mut planes = Vec::new();
    let p_slope = plane_pair(&mut planes, [0.8, 0.0, 0.6], 0.0, 3);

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
                mins: [-200.0, -200.0, -200.0],
                maxs: [200.0, 200.0, 200.0],
                center: [0.0, 0.0, 10.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            AasAreaSettings {
                contents: 0,
                area_flags: 0,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
        ],
        reachability: vec![AasReachability::default()],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: p_slope,
                children: [-1, 0],
            },
        ],
        portals: vec![AasPortal::default()],
        portal_index: Vec::new(),
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 1,
                num_reachability_areas: 1,
                num_portals: 0,
                first_portal: 0,
            },
        ],
    };

    validate_world(data, "steep_slope_world")
}

/// Ladder world: `x >= 0, z >= 0` is Area 1 (`AREA_LADDER`), with a `FACE_LADDER`
/// rectangle on `x = 0` spanning `y in [-20, 20], z in [0, 100]`.
fn ladder_world(area_presence: i32) -> AasWorld {
    let mut planes = Vec::new();
    let p_wall = plane_pair(&mut planes, [1.0, 0.0, 0.0], 0.0, 0);
    let p_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);

    let data = AasData {
        version: AAS_VERSION,
        bsp_checksum: 0,
        bboxes: vec![AasBBox::default()],
        vertices: vec![
            [0.0, 0.0, 0.0],
            [0.0, -20.0, 0.0],
            [0.0, -20.0, 100.0],
            [0.0, 20.0, 100.0],
            [0.0, 20.0, 0.0],
        ],
        planes,
        edges: vec![
            AasEdge::default(),
            AasEdge { vertices: [1, 2] },
            AasEdge { vertices: [2, 3] },
            AasEdge { vertices: [3, 4] },
            AasEdge { vertices: [4, 1] },
        ],
        edge_index: vec![0, 1, 2, 3, 4],
        faces: vec![
            AasFace::default(),
            AasFace {
                plane_num: p_wall,
                face_flags: FACE_LADDER,
                num_edges: 4,
                first_edge: 1,
                front_area: 1,
                back_area: 0,
            },
            AasFace {
                plane_num: p_floor,
                face_flags: FACE_GROUND,
                num_edges: 0,
                first_edge: 0,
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
                mins: [0.0, -100.0, 0.0],
                maxs: [100.0, 100.0, 120.0],
                center: [20.0, 0.0, 40.0],
            },
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED | AREA_LADDER,
                presence_type: area_presence,
                cluster: 1,
                cluster_area_num: 0,
                num_reachable_areas: 0,
                first_reachable_area: 0,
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
                children: [-1, 0],
            },
        ],
        portals: vec![AasPortal::default()],
        portal_index: Vec::new(),
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: 1,
                num_reachability_areas: 1,
                num_portals: 0,
                first_portal: 0,
            },
        ],
    };

    validate_world(data, "ladder_world")
}

struct LoadedQ3dm1 {
    paks: PakSet,
    world: AasWorld,
    walkable_areas: Vec<(AreaId, AasAreaInfo)>,
}

fn load_q3dm1_if_present() -> Option<LoadedQ3dm1> {
    let basedir = Path::new(Q3A_BASEQ3_DIR);
    if !basedir.exists() {
        eprintln!("skipping real q3dm1.aas movement test: {Q3A_BASEQ3_DIR} not found");
        return None;
    }

    let paks = PakSet::open(basedir).unwrap_or_else(|err| panic!("open baseq3 PK3s: {err}"));
    let world = AasWorld::load_map_from_pak(&paks, "q3dm1", MapChecksumMode::VerifyAgainstBsp)
        .unwrap_or_else(|err| panic!("load maps/q3dm1.aas: {err}"));

    let mut walkable_areas = Vec::new();
    for raw_id in 1..world.num_areas() {
        let raw_i32 = i32::try_from(raw_id).unwrap_or_else(|err| panic!("area id: {err}"));
        let Some(area_id) = world.area_id(raw_i32) else {
            continue;
        };
        let Some(info) = world.area_info(area_id) else {
            continue;
        };
        if (info.flags & AREA_GROUNDED) == 0
            || (info.flags & AREA_LIQUID) != 0
            || (info.presence_type & PRESENCE_NORMAL) == 0
            || (info.contents & AREACONTENTS_DONOTENTER) != 0
        {
            continue;
        }
        if world.point_area_num(info.center) == Some(area_id) {
            walkable_areas.push((area_id, info));
        }
    }
    assert!(
        walkable_areas.len() >= 20,
        "expected at least 20 real walkable areas in q3dm1.aas, found {}",
        walkable_areas.len()
    );
    Some(LoadedQ3dm1 {
        paks,
        world,
        walkable_areas,
    })
}

#[test]
fn default_settings_match_ioq3_init_settings() {
    let settings = AasMoveSettings::default();
    assert_eq!(
        settings.phys_gravitydirection,
        [0.0, 0.0, -1.0],
        "default gravity direction"
    );
    let expected_fields = [
        (settings.phys_friction, 6.0, "phys_friction"),
        (settings.phys_stopspeed, 100.0, "phys_stopspeed"),
        (settings.phys_gravity, 800.0, "phys_gravity"),
        (settings.phys_waterfriction, 1.0, "phys_waterfriction"),
        (settings.phys_watergravity, 400.0, "phys_watergravity"),
        (settings.phys_maxvelocity, 320.0, "phys_maxvelocity"),
        (settings.phys_maxwalkvelocity, 320.0, "phys_maxwalkvelocity"),
        (
            settings.phys_maxcrouchvelocity,
            100.0,
            "phys_maxcrouchvelocity",
        ),
        (settings.phys_maxswimvelocity, 150.0, "phys_maxswimvelocity"),
        (settings.phys_walkaccelerate, 10.0, "phys_walkaccelerate"),
        (settings.phys_airaccelerate, 1.0, "phys_airaccelerate"),
        (settings.phys_swimaccelerate, 4.0, "phys_swimaccelerate"),
        (settings.phys_maxstep, 19.0, "phys_maxstep"),
        (settings.phys_maxsteepness, 0.7, "phys_maxsteepness"),
        (settings.phys_maxwaterjump, 18.0, "phys_maxwaterjump"),
        (settings.phys_maxbarrier, 33.0, "phys_maxbarrier"),
        (settings.phys_jumpvel, 270.0, "phys_jumpvel"),
        (settings.phys_falldelta5, 40.0, "phys_falldelta5"),
        (settings.phys_falldelta10, 60.0, "phys_falldelta10"),
        (settings.rs_waterjump, 400.0, "rs_waterjump"),
        (settings.rs_teleport, 50.0, "rs_teleport"),
        (settings.rs_barrierjump, 100.0, "rs_barrierjump"),
        (settings.rs_startcrouch, 300.0, "rs_startcrouch"),
        (settings.rs_startgrapple, 500.0, "rs_startgrapple"),
        (settings.rs_startwalkoffledge, 70.0, "rs_startwalkoffledge"),
        (settings.rs_startjump, 300.0, "rs_startjump"),
        (settings.rs_rocketjump, 500.0, "rs_rocketjump"),
        (settings.rs_bfgjump, 500.0, "rs_bfgjump"),
        (settings.rs_jumppad, 250.0, "rs_jumppad"),
        (
            settings.rs_aircontrolledjumppad,
            300.0,
            "rs_aircontrolledjumppad",
        ),
        (settings.rs_funcbob, 300.0, "rs_funcbob"),
        (settings.rs_startelevator, 50.0, "rs_startelevator"),
        (settings.rs_falldamage5, 300.0, "rs_falldamage5"),
        (settings.rs_falldamage10, 500.0, "rs_falldamage10"),
        (settings.rs_maxfallheight, 0.0, "rs_maxfallheight"),
        (settings.rs_maxjumpfallheight, 450.0, "rs_maxjumpfallheight"),
    ];
    for (actual, expected, name) in expected_fields {
        assert_approx(actual, expected, 1e-6, name);
    }

    let mut libvars = LibVarSystem::new();
    let from_defaults = AasMoveSettings::from_libvars(&mut libvars);
    assert_eq!(
        from_defaults, settings,
        "from_libvars with empty LibVarSystem must equal default settings"
    );

    libvars.set(b"phys_gravity", b"600");
    libvars.set(b"phys_jumpvel", b"300");
    let custom = AasMoveSettings::from_libvars(&mut libvars);
    assert_approx(custom.phys_gravity, 600.0, 1e-6, "overridden phys_gravity");
    assert_approx(custom.phys_jumpvel, 300.0, 1e-6, "overridden phys_jumpvel");
}

#[test]
fn horizontal_velocity_for_jump_matches_parabolic_kinematics() {
    let settings = AasMoveSettings::default();

    // Level jump: zvel = 270, g = 800 => t_total = 2 * 270 / 800 = 0.675
    let level = aas_horizontal_velocity_for_jump(
        &settings,
        settings.phys_jumpvel,
        [0.0, 0.0, 0.0],
        [100.0, 0.0, 0.0],
    )
    .expect("level 100u jump should be reachable");
    assert_approx(level, 100.0 / 0.675, 1e-4, "level jump horizontal speed");

    // Diagonal level jump (3-4-5 triangle, horizontal distance = 100)
    let diag = aas_horizontal_velocity_for_jump(
        &settings,
        settings.phys_jumpvel,
        [10.0, -20.0, 50.0],
        [70.0, 60.0, 50.0],
    )
    .expect("diagonal 100u jump should be reachable");
    assert_approx(diag, level, 1e-4, "diagonal jump matches level jump speed");

    // Elevated ledge (+32u, below apex 45.5625u)
    let apex_height = 0.5_f32 * 800.0 * (270.0_f32 / 800.0).powi(2);
    let t_fall = ((apex_height - 32.0) / 400.0).sqrt();
    let expected_up = 80.0 / (t_fall + 270.0 / 800.0);
    let up_ledge = aas_horizontal_velocity_for_jump(
        &settings,
        settings.phys_jumpvel,
        [0.0, 0.0, 0.0],
        [80.0, 0.0, 32.0],
    )
    .expect("32u elevated ledge should be reachable");
    assert_approx(up_ledge, expected_up, 1e-4, "elevated ledge jump speed");

    // Walk-off ledge (zvel = 0) dropping 100u: t_fall = sqrt(100 / 400) = 0.5s
    let walkoff =
        aas_horizontal_velocity_for_jump(&settings, 0.0, [0.0, 0.0, 100.0], [120.0, 0.0, 0.0])
            .expect("100u walk-off ledge should be reachable");
    assert_approx(walkoff, 240.0, 1e-4, "walk-off ledge horizontal speed");

    // Too high, too far, zero flight time, and zero gravity all fail cleanly
    assert_eq!(
        aas_horizontal_velocity_for_jump(
            &settings,
            settings.phys_jumpvel,
            [0.0, 0.0, 0.0],
            [50.0, 0.0, 60.0],
        ),
        None,
        "target above jump apex must return None"
    );
    assert_eq!(
        aas_horizontal_velocity_for_jump(
            &settings,
            settings.phys_jumpvel,
            [0.0, 0.0, 0.0],
            [250.0, 0.0, 0.0],
        ),
        None,
        "target beyond max horizontal velocity must return None"
    );
    assert_eq!(
        aas_horizontal_velocity_for_jump(&settings, 0.0, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]),
        None,
        "zero flight time must return None"
    );
    let zero_g = AasMoveSettings {
        phys_gravity: 0.0,
        ..settings
    };
    assert_eq!(
        aas_horizontal_velocity_for_jump(&zero_g, 270.0, [0.0; 3], [50.0, 0.0, 0.0]),
        None,
        "non-positive gravity must return None"
    );
}

#[test]
fn movedir_friction_acceleration_and_bbox_clip_behave_faithfully() {
    assert_eq!(
        aas_set_movedir([0.0, -1.0, 0.0]),
        [0.0, 0.0, 1.0],
        "VEC_UP maps to +Z"
    );
    assert_eq!(
        aas_set_movedir([0.0, -2.0, 0.0]),
        [0.0, 0.0, -1.0],
        "VEC_DOWN maps to -Z"
    );
    let north = aas_set_movedir([0.0, 90.0, 0.0]);
    assert_approx(north[0], 0.0, 1e-5, "yaw 90 x");
    assert_approx(north[1], 1.0, 1e-5, "yaw 90 y");
    assert_approx(north[2], 0.0, 1e-5, "yaw 90 z");

    let mut vel = [200.0, 0.0, -50.0];
    aas_apply_friction(&mut vel, 6.0, 100.0, 0.1);
    assert_approx(vel[0], 80.0, 1e-4, "friction reduces 200 by 60% in 0.1s");
    assert_approx(vel[2], -50.0, 1e-5, "friction does not touch Z velocity");

    let mut slow = [50.0, 0.0, 12.0];
    aas_apply_friction(&mut slow, 6.0, 100.0, 0.1);
    assert_approx(slow[0], 0.0, 1e-6, "slow horizontal speed stops cleanly");
    assert_approx(slow[2], 12.0, 1e-6, "vertical speed remains intact");

    let mut accel_vel = [0.0, 0.0, 0.0];
    aas_accelerate(&mut accel_vel, 0.1, [1.0, 0.0, 0.0], 320.0, 1.0);
    assert_approx(accel_vel[0], 32.0, 1e-4, "air accel adds 32 u/s in 0.1s");
    aas_accelerate(&mut accel_vel, 0.1, [1.0, 0.0, 0.0], 320.0, 10.0);
    assert_approx(
        accel_vel[0],
        320.0,
        1e-4,
        "walk accel caps cleanly at wishspeed",
    );

    let mut trace = AasTrace::default();
    let hit = aas_clip_to_bbox(
        &mut trace,
        [0.0, 0.0, 0.0],
        [100.0, 0.0, 0.0],
        PRESENCE_NORMAL,
        [100.0, -10.0, 0.0],
        [120.0, 10.0, 20.0],
    );
    assert!(hit, "sweep toward expanded bbox must hit");
    assert_approx(trace.fraction, 0.85, 1e-5, "hit at x = 85 out of 100");
    assert_approx(trace.endpos[0], 85.0, 1e-4, "hit endpos x");

    let mut miss_trace = AasTrace::default();
    let miss = aas_clip_to_bbox(
        &mut miss_trace,
        [0.0, 100.0, 0.0],
        [100.0, 100.0, 0.0],
        PRESENCE_NORMAL,
        [100.0, -10.0, 0.0],
        [120.0, 10.0, 20.0],
    );
    assert!(!miss, "disjoint sweep must miss bbox");
    assert_approx(miss_trace.fraction, 1.0, 1e-6, "miss leaves fraction at 1");
}

#[test]
fn trace_drop_and_ground_checks_on_synthetic_worlds() {
    let world = two_area_floor_world(0, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let settings = AasMoveSettings::default();

    let clear = trace_client_bbox(
        &world,
        [0.0, 0.0, 20.0],
        [80.0, 0.0, 20.0],
        PRESENCE_NORMAL,
        -1,
    );
    assert!(!clear.startsolid, "clear trace should not startsolid");
    assert_approx(clear.fraction, 1.0, 1e-6, "clear trace completes fully");
    assert_eq!(clear.lastarea, 2, "clear trace ends in area 2");

    let down = trace_client_bbox(
        &world,
        [0.0, 0.0, 10.0],
        [0.0, 0.0, -10.0],
        PRESENCE_NORMAL,
        -1,
    );
    assert!(
        !down.startsolid,
        "downward trace from air is not startsolid"
    );
    assert!(down.fraction < 1.0, "downward trace hits floor");
    assert_approx(down.endpos[2], 0.25, 0.05, "floor hit backs off slightly");
    assert_eq!(down.planenum, 0, "floor hit plane faces +Z");

    let solid = trace_client_bbox(
        &world,
        [0.0, 0.0, -5.0],
        [0.0, 0.0, -15.0],
        PRESENCE_NORMAL,
        -1,
    );
    assert!(solid.startsolid, "point below floor starts in solid");

    // Area 2 crouch-only blocks PRESENCE_NORMAL traces but allows PRESENCE_CROUCH.
    let low_tunnel = two_area_floor_world(0, PRESENCE_CROUCH);
    let blocked_standing = trace_client_bbox(
        &low_tunnel,
        [0.0, 0.0, 10.0],
        [80.0, 0.0, 10.0],
        PRESENCE_NORMAL,
        -1,
    );
    assert!(
        blocked_standing.fraction < 1.0,
        "standing trace must be blocked by crouch-only area 2"
    );
    assert_eq!(blocked_standing.area, 2, "blocking area should be area 2");
    let crouch_pass = trace_client_bbox(
        &low_tunnel,
        [0.0, 0.0, 10.0],
        [80.0, 0.0, 10.0],
        PRESENCE_CROUCH,
        -1,
    );
    assert_approx(
        crouch_pass.fraction,
        1.0,
        1e-6,
        "crouch trace passes cleanly into crouch-only area 2",
    );

    let dropped = aas_drop_to_floor(&world, [0.0, 0.0, 40.0], BOT_MINS, BOT_MAXS)
        .expect("drop to floor from z=40 succeeds");
    assert_approx(dropped[2], 0.25, 0.05, "dropped origin rests on z=0 floor");
    assert_eq!(
        aas_drop_to_floor(&world, [0.0, 0.0, -5.0], BOT_MINS, BOT_MAXS),
        None,
        "drop to floor in solid returns None"
    );

    assert!(
        aas_on_ground(&world, &settings, dropped, PRESENCE_NORMAL, -1),
        "dropped position is on ground"
    );
    assert!(
        !aas_on_ground(&world, &settings, [0.0, 0.0, 30.0], PRESENCE_NORMAL, -1),
        "point 30 units above floor is not on ground"
    );
    assert!(
        !aas_on_ground(&world, &settings, [0.0, 0.0, -5.0], PRESENCE_NORMAL, -1),
        "point inside solid is not on ground"
    );

    let steep = steep_slope_world();
    assert!(
        !aas_on_ground(&steep, &settings, [0.0, 0.0, 2.0], PRESENCE_NORMAL, -1),
        "slope steeper than phys_maxsteepness must not count as ground"
    );
}

#[test]
fn prediction_gravity_fall_damage_and_frame_defaults() {
    let world = two_area_floor_world(0, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let settings = AasMoveSettings::default();

    // Free-fall under gravity until SE_HITGROUND (also exercises frame_time <= 0 defaulting to 0.1)
    let fall = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [0.0, 0.0, 80.0],
            ground: GroundState::Airborne,
            max_frames: 20,
            frame_time: 0.0,
            stop_event: SE_HITGROUND,
            ..PredictMovementInput::default()
        },
    )
    .expect("gravity fall prediction should complete");
    assert_eq!(
        fall.stopevent, SE_HITGROUND,
        "falling client should stop on SE_HITGROUND"
    );
    assert!(
        fall.endpos[2] >= 0.0 && fall.endpos[2] < 10.0,
        "landed z={} should be on the z=0 floor",
        fall.endpos[2]
    );
    assert!(fall.frames > 0, "fall from z=80 takes multiple frames");

    // Zero max_frames exits cleanly with SE_NONE
    let zero_frames = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [10.0, 0.0, 20.0],
            max_frames: 0,
            frame_time: 0.1,
            ..PredictMovementInput::default()
        },
    )
    .expect("zero-frame prediction should complete");
    assert_eq!(zero_frames.stopevent, SE_NONE, "zero frames yields SE_NONE");
    assert_eq!(zero_frames.frames, 0, "zero frames reports frames = 0");
    assert_approx(zero_frames.time, 0.0, 1e-6, "zero frames reports time = 0");

    // High-speed fall triggers SE_HITGROUNDDAMAGE
    let hard_fall = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [0.0, 0.0, 40.0],
            ground: GroundState::Airborne,
            velocity: [0.0, 0.0, -800.0],
            max_frames: 10,
            frame_time: 0.1,
            stop_event: SE_HITGROUNDDAMAGE,
            ..PredictMovementInput::default()
        },
    )
    .expect("hard fall prediction should complete");
    assert_eq!(
        hard_fall.stopevent, SE_HITGROUNDDAMAGE,
        "high downward impact speed must trigger SE_HITGROUNDDAMAGE"
    );

    // Falling into water does not trigger SE_HITGROUNDDAMAGE while swimming
    let water_world = two_area_floor_world(AREACONTENTS_WATER, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let soft_water_fall = aas_predict_client_movement(
        &water_world,
        &settings,
        &PredictMovementInput {
            origin: [100.0, 0.0, 40.0],
            ground: GroundState::Airborne,
            velocity: [0.0, 0.0, -800.0],
            max_frames: 5,
            frame_time: 0.1,
            stop_event: SE_HITGROUNDDAMAGE,
            ..PredictMovementInput::default()
        },
    )
    .expect("water fall prediction should complete");
    assert_eq!(
        soft_water_fall.stopevent, SE_NONE,
        "swimming suppresses SE_HITGROUNDDAMAGE"
    );
}

#[test]
fn prediction_enter_area_ground_area_and_hit_bbox() {
    let world = two_area_floor_world(0, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let settings = AasMoveSettings::default();

    let enter_area = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [20.0, 0.0, 0.25],
            ground: GroundState::OnGround,
            cmd_move: [320.0, 0.0, 0.0],
            cmd_frames: 10,
            max_frames: 10,
            frame_time: 0.1,
            stop_event: SE_ENTERAREA,
            stop_area_num: 2,
            ..PredictMovementInput::default()
        },
    )
    .expect("enter-area prediction should complete");
    assert_eq!(
        enter_area.stopevent, SE_ENTERAREA,
        "walking into area 2 must trigger SE_ENTERAREA"
    );
    assert_eq!(enter_area.endarea, 2, "entered area must be 2");
    assert_approx(
        enter_area.endpos[0],
        50.0,
        0.5,
        "SE_ENTERAREA entry point lies on x=50 plane",
    );

    let ground_area = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [100.0, 0.0, 20.0],
            ground: GroundState::Airborne,
            velocity: [0.0, 0.0, -100.0],
            max_frames: 10,
            frame_time: 0.1,
            stop_event: SE_HITGROUNDAREA,
            stop_area_num: 2,
            ..PredictMovementInput::default()
        },
    )
    .expect("hit-ground-area prediction should complete");
    assert_eq!(
        ground_area.stopevent, SE_HITGROUNDAREA,
        "landing in area 2 must trigger SE_HITGROUNDAREA"
    );
    assert_eq!(ground_area.endarea, 2, "hit-ground area must be 2");

    let hit_bbox = aas_client_movement_hit_bbox(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [0.0, 0.0, 60.0],
            ground: GroundState::Airborne,
            velocity: [300.0, 0.0, 120.0],
            cmd_move: [0.0; 3],
            cmd_frames: 0,
            max_frames: 15,
            frame_time: 0.1,
            ..PredictMovementInput::default()
        },
        [80.0, -20.0, 20.0],
        [100.0, 20.0, 120.0],
    )
    .expect("hit-bbox prediction should complete");
    assert_eq!(
        hit_bbox.stopevent, SE_HITBOUNDINGBOX,
        "airborne trajectory into target bbox must trigger SE_HITBOUNDINGBOX"
    );
    assert_approx(
        hit_bbox.endpos[0],
        65.0,
        0.5,
        "bbox hit stops 15 units before mins.x=80",
    );
}

#[test]
fn prediction_crouch_recovery_and_test_movement_probe() {
    let world = two_area_floor_world(0, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let settings = AasMoveSettings::default();

    let crouched = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [0.0, 0.0, 0.25],
            ground: GroundState::OnGround,
            cmd_move: [200.0, 0.0, -400.0],
            cmd_frames: 2,
            max_frames: 2,
            frame_time: 0.1,
            ..PredictMovementInput::default()
        },
    )
    .expect("crouch prediction should complete");
    assert_eq!(
        crouched.presencetype, PRESENCE_CROUCH,
        "cmd_move.z < -300 must switch presence to PRESENCE_CROUCH"
    );

    let uncrouched = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [0.0, 0.0, 0.25],
            presence_type: PRESENCE_CROUCH,
            ground: GroundState::OnGround,
            cmd_move: [100.0, 0.0, 0.0],
            cmd_frames: 1,
            max_frames: 2,
            frame_time: 0.1,
            ..PredictMovementInput::default()
        },
    )
    .expect("uncrouch prediction should complete");
    assert_eq!(
        uncrouched.presencetype, PRESENCE_NORMAL,
        "releasing crouch in a normal-capable area must restore PRESENCE_NORMAL"
    );

    let probe =
        aas_test_movement_prediction(&world, &settings, -1, [0.0, 0.0, 0.25], [1.0, 0.0, 0.0])
            .expect("test movement prediction should complete");
    assert_eq!(
        probe.stopevent, SE_HITGROUND,
        "jump probe on flat ground should land with SE_HITGROUND"
    );
    assert!(
        probe.endpos[0] > 50.0,
        "jump probe should advance forward along +X (got x={})",
        probe.endpos[0]
    );
}

#[test]
fn prediction_climbs_walkable_step_and_stops_at_tall_barrier() {
    let settings = AasMoveSettings::default();

    let walkable_step = step_world(14.0);
    let climbed = aas_predict_client_movement(
        &walkable_step,
        &settings,
        &PredictMovementInput {
            origin: [-20.0, 0.0, 0.25],
            ground: GroundState::OnGround,
            cmd_move: [320.0, 0.0, 0.0],
            cmd_frames: 6,
            max_frames: 6,
            frame_time: 0.1,
            stop_event: SE_NONE,
            ..PredictMovementInput::default()
        },
    )
    .expect("step-up prediction should complete");
    assert!(
        climbed.endpos[0] > 10.0,
        "client should walk past x=0 onto the step (got x={})",
        climbed.endpos[0]
    );
    assert!(
        climbed.endpos[2] >= 14.0,
        "client should rise onto the 14u step (got z={})",
        climbed.endpos[2]
    );
    assert_eq!(climbed.endarea, 2, "climbed client should be in area 2");

    let tall_barrier = step_world(28.0);
    let blocked = aas_predict_client_movement(
        &tall_barrier,
        &settings,
        &PredictMovementInput {
            origin: [-20.0, 0.0, 0.25],
            ground: GroundState::OnGround,
            cmd_move: [320.0, 0.0, 0.0],
            cmd_frames: 6,
            max_frames: 6,
            frame_time: 0.1,
            stop_event: SE_NONE,
            ..PredictMovementInput::default()
        },
    )
    .expect("tall-barrier prediction should complete");
    assert!(
        blocked.endpos[0] <= 0.1,
        "28u wall should block walking past x=0 (got x={})",
        blocked.endpos[0]
    );
    assert!(
        blocked.endpos[2] < 5.0,
        "blocked client should remain on lower floor (got z={})",
        blocked.endpos[2]
    );
}

#[test]
fn prediction_detects_gap_and_leaveground() {
    let settings = AasMoveSettings::default();
    let world = gap_world(0);

    let gap = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [-15.0, 0.0, 0.25],
            ground: GroundState::OnGround,
            cmd_move: [320.0, 0.0, 0.0],
            cmd_frames: 10,
            max_frames: 10,
            frame_time: 0.1,
            stop_event: SE_GAP,
            ..PredictMovementInput::default()
        },
    )
    .expect("gap prediction should complete");
    assert_eq!(
        gap.stopevent, SE_GAP,
        "walking over deep drop must trigger SE_GAP"
    );
    assert!(
        gap.endpos[0] < 0.0,
        "SE_GAP must rewind endpos to lastorg on the ledge (got x={})",
        gap.endpos[0]
    );
    assert_eq!(gap.endarea, 1, "SE_GAP endarea must be ledge area 1");

    // Water-filled pit suppresses SE_GAP while gap_end lies inside the water volume
    let water_pit = gap_world(AREACONTENTS_WATER);
    let into_water_pit = aas_predict_client_movement(
        &water_pit,
        &settings,
        &PredictMovementInput {
            origin: [-15.0, 0.0, 0.25],
            ground: GroundState::OnGround,
            cmd_move: [320.0, 0.0, 0.0],
            cmd_frames: 2,
            max_frames: 2,
            frame_time: 0.1,
            stop_event: SE_GAP,
            ..PredictMovementInput::default()
        },
    )
    .expect("water-pit prediction should complete");
    assert_eq!(
        into_water_pit.stopevent, SE_NONE,
        "water at gap_end must suppress SE_GAP"
    );
    assert!(
        into_water_pit.endpos[0] > 0.0,
        "bot should actually step past x=0 over the water pit (got x={})",
        into_water_pit.endpos[0]
    );

    let leave = aas_predict_client_movement(
        &world,
        &settings,
        &PredictMovementInput {
            origin: [-15.0, 0.0, 0.25],
            ground: GroundState::OnGround,
            cmd_move: [320.0, 0.0, 0.0],
            cmd_frames: 10,
            max_frames: 10,
            frame_time: 0.1,
            stop_event: SE_LEAVEGROUND,
            ..PredictMovementInput::default()
        },
    )
    .expect("leave-ground prediction should complete");
    assert_eq!(
        leave.stopevent, SE_LEAVEGROUND,
        "walking off ledge must trigger SE_LEAVEGROUND"
    );
    assert!(
        leave.endpos[0] > 0.0,
        "SE_LEAVEGROUND reports airborne position past ledge (got x={})",
        leave.endpos[0]
    );
}

#[test]
fn jump_reach_run_start_steps_back_or_avoids_hazards() {
    let settings = AasMoveSettings::default();
    let world = gap_world(0);

    let safe_reach = AasReachability {
        area_num: 2,
        face_num: 0,
        edge_num: 0,
        start: [-10.0, 0.0, 0.25],
        end: [80.0, 0.0, 0.25],
        travel_type: TRAVEL_JUMP,
        travel_time: 100,
    };
    let run_start = aas_jump_reach_run_start(&world, &settings, &safe_reach);
    assert!(
        run_start[0] < safe_reach.start[0],
        "run-up point should step away from jump target (got x={}, start x={})",
        run_start[0],
        safe_reach.start[0]
    );

    let lava_behind = two_area_floor_world(AREACONTENTS_LAVA, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let lava_reach = AasReachability {
        area_num: 1,
        face_num: 0,
        edge_num: 0,
        start: [45.0, 0.0, 0.25],
        end: [-40.0, 0.0, 0.25],
        travel_type: TRAVEL_JUMP,
        travel_time: 100,
    };
    let safe_fallback = aas_jump_reach_run_start(&lava_behind, &settings, &lava_reach);
    assert_approx(
        safe_fallback[0],
        lava_reach.start[0],
        1e-4,
        "lava behind jump must fall back to start.x",
    );
    assert_approx(
        safe_fallback[2],
        lava_reach.start[2] + 1.0,
        1e-4,
        "lava fallback preserves start.z + 1",
    );
}

#[test]
fn liquid_swimming_and_entry_stop_events() {
    let settings = AasMoveSettings::default();

    for (area_flag, expected_se, expected_contents, label) in [
        (AREACONTENTS_WATER, SE_ENTERWATER, CONTENTS_WATER, "water"),
        (AREACONTENTS_SLIME, SE_ENTERSLIME, CONTENTS_SLIME, "slime"),
        (AREACONTENTS_LAVA, SE_ENTERLAVA, CONTENTS_LAVA, "lava"),
    ] {
        let world = two_area_floor_world(area_flag, PRESENCE_NORMAL | PRESENCE_CROUCH);
        assert!(
            !aas_swimming(&world, [0.0, 0.0, 10.0]),
            "dry area 1 must not be swimming ({label})"
        );
        assert!(
            aas_swimming(&world, [100.0, 0.0, 10.0]),
            "liquid area 2 must be swimming ({label})"
        );
        assert_eq!(
            aas_point_contents(&world, [100.0, 0.0, 10.0]),
            expected_contents,
            "point contents must reflect {label}"
        );
        assert_eq!(
            aas_point_contents(&world, [0.0, 0.0, -5.0]),
            CONTENTS_SOLID,
            "solid leaf maps to CONTENTS_SOLID"
        );

        let moved = aas_predict_client_movement(
            &world,
            &settings,
            &PredictMovementInput {
                origin: [35.0, 0.0, 0.25],
                ground: GroundState::OnGround,
                cmd_move: [320.0, 0.0, 0.0],
                cmd_frames: 6,
                max_frames: 6,
                frame_time: 0.1,
                stop_event: expected_se,
                ..PredictMovementInput::default()
            },
        )
        .expect("liquid entry prediction should complete");
        assert_eq!(
            moved.stopevent, expected_se,
            "walking into {label} must trigger stop event"
        );
        assert_eq!(moved.endarea, 2, "entered {label} area must be 2");
    }

    let water = two_area_floor_world(AREACONTENTS_WATER, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let swim_up = aas_predict_client_movement(
        &water,
        &settings,
        &PredictMovementInput {
            origin: [100.0, 0.0, 40.0],
            ground: GroundState::Airborne,
            cmd_move: [0.0, 0.0, 200.0],
            cmd_frames: 5,
            max_frames: 5,
            frame_time: 0.1,
            ..PredictMovementInput::default()
        },
    )
    .expect("swimming prediction should complete");
    assert!(
        swim_up.endpos[2] > 45.0,
        "swimming upward cmd_move should gain altitude (got z={})",
        swim_up.endpos[2]
    );
}

#[test]
fn trigger_area_stop_events_fire_correctly() {
    let settings = AasMoveSettings::default();

    for (area_flag, expected_se, label) in [
        (AREACONTENTS_JUMPPAD, SE_TOUCHJUMPPAD, "jumppad"),
        (AREACONTENTS_TELEPORTER, SE_TOUCHTELEPORTER, "teleporter"),
        (
            AREACONTENTS_CLUSTERPORTAL,
            SE_TOUCHCLUSTERPORTAL,
            "clusterportal",
        ),
    ] {
        let world = two_area_floor_world(area_flag, PRESENCE_NORMAL | PRESENCE_CROUCH);
        let touched = aas_predict_client_movement(
            &world,
            &settings,
            &PredictMovementInput {
                origin: [10.0, 0.0, 0.25],
                ground: GroundState::OnGround,
                cmd_move: [320.0, 0.0, 0.0],
                cmd_frames: 10,
                max_frames: 10,
                frame_time: 0.1,
                stop_event: expected_se,
                ..PredictMovementInput::default()
            },
        )
        .expect("trigger area prediction should complete");
        assert_eq!(
            touched.stopevent, expected_se,
            "walking into {label} must trigger stop event"
        );
        assert_eq!(touched.endarea, 2, "touched {label} area must be 2");
    }

    let jumppad_world =
        two_area_floor_world(AREACONTENTS_JUMPPAD, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let frame0_only = aas_predict_client_movement(
        &jumppad_world,
        &settings,
        &PredictMovementInput {
            origin: [100.0, 0.0, 10.0],
            ground: GroundState::Airborne,
            max_frames: 1,
            frame_time: 0.1,
            stop_event: SE_TOUCHJUMPPAD,
            ..PredictMovementInput::default()
        },
    )
    .expect("frame-0 jumppad prediction should complete");
    assert_eq!(
        frame0_only.stopevent, SE_NONE,
        "SE_TOUCHJUMPPAD must not fire on frame 0"
    );
}

#[test]
fn ladder_and_weapon_jump_queries() {
    let settings = AasMoveSettings::default();

    let ladder = ladder_world(PRESENCE_NORMAL);
    assert!(
        aas_against_ladder(&ladder, [1.5, 0.0, 50.0]),
        "point 1.5u from ladder face inside bounds must be against ladder"
    );
    assert!(
        aas_against_ladder(&ladder, [-0.5, 0.0, 50.0]),
        "point slightly inside solid wall nudges into ladder area and detects ladder"
    );
    assert!(
        !aas_against_ladder(&ladder, [5.0, 0.0, 50.0]),
        "point 5u away (> 3u threshold) is not against ladder"
    );
    assert!(
        !aas_against_ladder(&ladder, [1.5, 40.0, 50.0]),
        "point outside ladder face Y bounds is not against ladder"
    );

    let crouch_ladder = ladder_world(PRESENCE_CROUCH);
    assert!(
        !aas_against_ladder(&crouch_ladder, [1.5, 0.0, 50.0]),
        "crouch-only ladder area is excluded by PRESENCE_NORMAL check"
    );

    let flat = two_area_floor_world(0, PRESENCE_NORMAL | PRESENCE_CROUCH);
    let rj_near = aas_rocket_jump_z_velocity(&flat, &settings, [0.0, 0.0, 24.0]);
    let bfg_near = aas_bfg_jump_z_velocity(&flat, &settings, [0.0, 0.0, 24.0]);
    assert!(
        rj_near > settings.phys_jumpvel,
        "rocket jump near floor must exceed normal jump velocity (got {rj_near})"
    );
    assert_approx(
        bfg_near,
        rj_near,
        1e-5,
        "BFG jump matches C 120-damage rocket jump velocity",
    );

    let rj_high = aas_rocket_jump_z_velocity(&flat, &settings, [0.0, 0.0, 400.0]);
    assert_approx(
        rj_high,
        settings.phys_jumpvel,
        1e-4,
        "rocket jump far above floor gets zero blast knockback",
    );
}

#[test]
fn real_q3dm1_aas_drop_ground_swimming_and_falls() {
    let Some(map) = load_q3dm1_if_present() else {
        return;
    };
    let world = &map.world;
    let settings = AasMoveSettings::default();
    let mut grounded_count = 0_usize;
    let mut airborne_drop_count = 0_usize;

    for &(area_id, info) in map.walkable_areas.iter().take(40) {
        let floor_pos = aas_drop_to_floor(world, info.center, BOT_MINS, BOT_MAXS)
            .unwrap_or_else(|| panic!("drop_to_floor failed from center of area {area_id}"));
        assert!(
            floor_pos[2] <= info.center[2] + 0.25,
            "area {area_id}: dropped z={} exceeds center z={}",
            floor_pos[2],
            info.center[2]
        );
        assert!(
            info.center[2] - floor_pos[2] <= 100.25,
            "area {area_id}: drop distance should not exceed 100 units"
        );
        assert!(
            !aas_swimming(world, floor_pos),
            "dry walkable area {area_id} should not report swimming"
        );

        if !aas_on_ground(world, &settings, floor_pos, PRESENCE_NORMAL, -1) {
            continue;
        }
        grounded_count += 1;

        let stay = aas_predict_client_movement(
            world,
            &settings,
            &PredictMovementInput {
                origin: floor_pos,
                ground: GroundState::OnGround,
                max_frames: 5,
                frame_time: 0.1,
                stop_event: SE_HITGROUND,
                ..PredictMovementInput::default()
            },
        )
        .unwrap_or_else(|| panic!("standing prediction aborted in area {area_id}"));
        assert_eq!(
            stay.stopevent, SE_HITGROUND,
            "area {area_id}: standing on floor should stop with SE_HITGROUND"
        );
        assert!(
            stay.endpos.iter().all(|v| v.is_finite()),
            "area {area_id}: predicted endpos must be finite"
        );

        let elevated = [floor_pos[0], floor_pos[1], floor_pos[2] + 24.0];
        if !trace_client_bbox(world, floor_pos, elevated, PRESENCE_NORMAL, -1).startsolid
            && world
                .point_area_num(elevated)
                .and_then(|id| world.area_presence_type(id))
                .is_some_and(|p| (p & PRESENCE_NORMAL) != 0)
        {
            assert!(
                !aas_on_ground(world, &settings, elevated, PRESENCE_NORMAL, -1),
                "area {area_id}: point 24u above floor must not be on ground"
            );
            let landed = aas_predict_client_movement(
                world,
                &settings,
                &PredictMovementInput {
                    origin: elevated,
                    ground: GroundState::Airborne,
                    max_frames: 15,
                    frame_time: 0.1,
                    stop_event: SE_HITGROUND,
                    ..PredictMovementInput::default()
                },
            )
            .unwrap_or_else(|| panic!("airborne fall prediction aborted in area {area_id}"));
            assert_eq!(
                landed.stopevent, SE_HITGROUND,
                "area {area_id}: airborne drop from +24u must hit ground"
            );
            assert!(
                landed.endpos[2] < elevated[2] - 10.0,
                "area {area_id}: landed z={} should descend below elevated z={}",
                landed.endpos[2],
                elevated[2]
            );
            airborne_drop_count += 1;
        }
    }

    assert!(
        grounded_count >= 15,
        "expected at least 15 walkable q3dm1 areas grounded after drop, got {grounded_count}"
    );
    assert!(
        airborne_drop_count >= 10,
        "expected at least 10 walkable q3dm1 airborne fall tests, got {airborne_drop_count}"
    );
}

#[test]
fn real_q3dm1_aas_walk_prediction() {
    let Some(map) = load_q3dm1_if_present() else {
        return;
    };
    let world = &map.world;
    let settings = AasMoveSettings::default();

    let mut walk_tested = 0_usize;
    let mut walk_entered_target = 0_usize;
    for &(area_id, info) in &map.walkable_areas {
        let Some(start_floor) = aas_drop_to_floor(world, info.center, BOT_MINS, BOT_MAXS) else {
            continue;
        };
        if !aas_on_ground(world, &settings, start_floor, PRESENCE_NORMAL, -1) {
            continue;
        }
        for reach in world.area_reachabilities(area_id) {
            if (reach.travel_type & 0x00FF_FFFF) != TRAVEL_WALK {
                continue;
            }
            let delta = vector_subtract(&reach.end, &start_floor);
            let horiz_len = (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
            if !(8.0..=240.0).contains(&horiz_len) {
                continue;
            }
            let cmd_move = [
                delta[0] / horiz_len * 320.0,
                delta[1] / horiz_len * 320.0,
                0.0,
            ];
            let Some(moved) = aas_predict_client_movement(
                world,
                &settings,
                &PredictMovementInput {
                    origin: start_floor,
                    ground: GroundState::OnGround,
                    cmd_move,
                    cmd_frames: 15,
                    max_frames: 15,
                    frame_time: 0.1,
                    stop_event: SE_ENTERAREA,
                    stop_area_num: reach.area_num,
                    ..PredictMovementInput::default()
                },
            ) else {
                continue;
            };
            assert!(
                moved.endpos.iter().all(|v| v.is_finite()),
                "walk prediction endpos must be finite"
            );
            let moved_dist = vector_length(&vector_subtract(&moved.endpos, &start_floor));
            assert!(
                moved_dist > 1.0,
                "walk prediction from area {area_id} toward reach.end should move (dist={moved_dist})"
            );
            if moved.stopevent == SE_ENTERAREA && moved.endarea == reach.area_num {
                walk_entered_target += 1;
            }
            walk_tested += 1;
            if walk_tested >= 25 {
                break;
            }
        }
        if walk_tested >= 25 {
            break;
        }
    }
    assert!(
        walk_tested >= 10,
        "expected at least 10 TRAVEL_WALK reachabilities in q3dm1.aas, got {walk_tested}"
    );
    assert!(
        walk_entered_target >= 5,
        "expected at least 5 walk reachabilities to trigger SE_ENTERAREA, got {walk_entered_target}"
    );
}

#[test]
fn real_q3dm1_bsp_clipmap_integration() {
    let Some(map) = load_q3dm1_if_present() else {
        return;
    };
    let settings = AasMoveSettings::default();
    let Ok(Some(bsp_bytes)) = map.paks.read_file("maps/q3dm1.bsp") else {
        eprintln!("skipping q3dm1.bsp ClipMap checks: maps/q3dm1.bsp absent");
        return;
    };
    let clip_map = ClipMap::load(&bsp_bytes).expect("parse maps/q3dm1.bsp ClipMap");

    let mut bsp_checked = 0_usize;
    for &(area_id, info) in map.walkable_areas.iter().take(15) {
        let Some(bsp_floor) =
            aas_drop_to_floor_with_clipmap(&clip_map, info.center, BOT_MINS, BOT_MAXS)
        else {
            continue;
        };
        assert!(
            bsp_floor[2] <= info.center[2] + 0.25,
            "area {area_id}: ClipMap drop z={} exceeds center z={}",
            bsp_floor[2],
            info.center[2]
        );
        assert!(
            !aas_swimming_with_clipmap(&clip_map, bsp_floor),
            "area {area_id}: dry q3dm1 area should not be swimming in BSP"
        );
        let rj_z = aas_rocket_jump_z_velocity_with_clipmap(&clip_map, &settings, bsp_floor);
        let bfg_z = aas_bfg_jump_z_velocity_with_clipmap(&clip_map, &settings, bsp_floor);
        assert!(
            rj_z > settings.phys_jumpvel,
            "area {area_id}: BSP rocket jump on floor must exceed phys_jumpvel (got {rj_z})"
        );
        assert_approx(bfg_z, rj_z, 1e-5, "BSP BFG jump matches rocket jump");

        let pred = aas_predict_client_movement_with_clipmap(
            &map.world,
            &clip_map,
            &settings,
            &PredictMovementInput {
                origin: bsp_floor,
                ground: GroundState::OnGround,
                max_frames: 3,
                frame_time: 0.1,
                stop_event: SE_HITGROUND,
                ..PredictMovementInput::default()
            },
        )
        .unwrap_or_else(|| panic!("ClipMap prediction aborted in area {area_id}"));
        assert!(
            pred.endpos.iter().all(|v| v.is_finite()),
            "area {area_id}: ClipMap prediction endpos must be finite"
        );
        bsp_checked += 1;
    }
    assert!(
        bsp_checked >= 5,
        "expected at least 5 q3dm1 ClipMap floor/prediction checks, got {bsp_checked}"
    );
}
