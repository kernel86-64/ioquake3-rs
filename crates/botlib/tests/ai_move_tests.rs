use std::path::Path;

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_file::AAS_VERSION;
use ioq3_botlib::aas_route::{AasPredictRoute, AasRouting, RSE_NONE};
use ioq3_botlib::aas_world::{
    AREA_GROUNDED, AREA_LADDER, AREA_LIQUID, AREACONTENTS_JUMPPAD, AREACONTENTS_LAVA,
    AREACONTENTS_TELEPORTER, AREACONTENTS_WATER, AasWorld, AreaId, MapChecksumMode,
    PRESENCE_CROUCH, PRESENCE_NORMAL, TFL_BFGJUMP, TFL_DEFAULT, TFL_GRAPPLEHOOK, TFL_ROCKETJUMP,
    TRAVEL_BARRIERJUMP, TRAVEL_BFGJUMP, TRAVEL_CROUCH, TRAVEL_ELEVATOR, TRAVEL_FUNCBOB,
    TRAVEL_GRAPPLEHOOK, TRAVEL_JUMP, TRAVEL_JUMPPAD, TRAVEL_LADDER, TRAVEL_ROCKETJUMP, TRAVEL_SWIM,
    TRAVEL_TELEPORT, TRAVEL_WALK, TRAVEL_WALKOFFLEDGE, TRAVEL_WATERJUMP,
};
use ioq3_botlib::ai_move::{
    ACTION_ATTACK, ACTION_CROUCH, ACTION_DELAYEDJUMP, ACTION_JUMP, ACTION_MOVEFORWARD,
    ACTION_MOVEUP, ACTION_WALK, AVOID_ALWAYS, AVOID_CLEAR, AVOID_DONTBLOCK, BotAvoidSpot,
    BotInitMove, BotMoveAi, BspTrace, ClipMapMoveEnv, ENTITYNUM_NONE, ENTITYNUM_WORLD,
    MAX_AVOIDSPOTS, MAX_CLIENTS, MFL_ACTIVEGRAPPLE, MFL_BARRIERJUMP, MFL_GRAPPLEPULL,
    MFL_GRAPPLERESET, MFL_ONGROUND, MFL_TELEPORTED, MFL_WALK, MFL_WATERJUMP, MODELTYPE_FUNC_BOB,
    MODELTYPE_FUNC_DOOR, MODELTYPE_FUNC_PLAT, MODELTYPE_FUNC_STATIC, MOVE_CROUCH, MOVE_WALK,
    MOVERESULT_BLOCKEDBYAVOIDSPOT, MOVERESULT_MOVEMENTVIEW, MOVERESULT_MOVEMENTVIEWSET,
    MOVERESULT_MOVEMENTWEAPON, MOVERESULT_ONTOPOF_ELEVATOR, MOVERESULT_ONTOPOF_FUNCBOB,
    MOVERESULT_ONTOPOFOBSTACLE, MOVERESULT_SWIMVIEW, MOVERESULT_WAITING, MOVETYPE_WALK,
    MoveEnvironment, MoveError, MoveGoal, MoveStateHandle, RESULTTYPE_BADGRAPPLEPATH,
    RESULTTYPE_ELEVATORUP, RESULTTYPE_INSOLIDAREA, RESULTTYPE_WAITFORFUNCBOBBING, WEAPONINDEX_BFG,
    WEAPONINDEX_GRAPPLE, WEAPONINDEX_ROCKET_LAUNCHER, angle_diff, bot_air_control, bot_avoid_spots,
    distance_from_line_squared, intersection_2d, next_model_reachability,
};
use ioq3_botlib::libvar::LibVarSystem;
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{vector_length, vector_subtract};

const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";

fn assert_approx(actual: f32, expected: f32, tol: f32, context: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{context}: expected {expected} +/- {tol}, got {actual}"
    );
}

fn assert_unit_vec3(v: [f32; 3], context: &str) {
    assert!(
        v.iter().all(|c| c.is_finite()),
        "{context}: vector contains non-finite component: {v:?}"
    );
    let len = vector_length(&v);
    assert!(
        (len - 1.0).abs() <= 1e-3,
        "{context}: expected unit length, got {len} for {v:?}"
    );
}

fn plane_pair(planes: &mut Vec<AasPlane>, normal: [f32; 3], dist: f32, plane_type: i32) -> i32 {
    let idx = i32::try_from(planes.len()).unwrap_or_else(|err| panic!("plane count: {err}"));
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

fn make_area(area_num: i32, mins: [f32; 3], maxs: [f32; 3], center: [f32; 3]) -> AasArea {
    AasArea {
        area_num,
        num_faces: 0,
        first_face: 0,
        mins,
        maxs,
        center,
    }
}

fn make_settings(
    contents: i32,
    area_flags: i32,
    presence_type: i32,
    cluster_area_num: i32,
    num_reachable_areas: i32,
    first_reachable_area: i32,
) -> AasAreaSettings {
    AasAreaSettings {
        contents,
        area_flags,
        presence_type,
        cluster: 1,
        cluster_area_num,
        num_reachable_areas,
        first_reachable_area,
    }
}

fn make_reach(
    area_num: i32,
    start: [f32; 3],
    end: [f32; 3],
    travel_type: i32,
    travel_time: u16,
) -> AasReachability {
    AasReachability {
        area_num,
        face_num: 0,
        edge_num: 0,
        start,
        end,
        travel_type,
        travel_time,
    }
}

fn validate_world(data: AasData, label: &str) -> AasWorld {
    AasWorld::from_data(data).unwrap_or_else(|err| panic!("{label} must validate: {err}"))
}

fn base_aas_data(
    planes: Vec<AasPlane>,
    areas: Vec<AasArea>,
    area_settings: Vec<AasAreaSettings>,
    reachability: Vec<AasReachability>,
    nodes: Vec<AasNode>,
) -> AasData {
    let num_real_areas =
        i32::try_from(areas.len().saturating_sub(1)).unwrap_or_else(|err| panic!("areas: {err}"));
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
        areas,
        area_settings,
        reachability,
        nodes,
        portals: vec![AasPortal::default()],
        portal_index: Vec::new(),
        clusters: vec![
            AasCluster::default(),
            AasCluster {
                num_areas: num_real_areas,
                num_reachability_areas: num_real_areas,
                num_portals: 0,
                first_portal: 0,
            },
        ],
    }
}

/// Synthetic 2-area flat-floor world split at `x = 100.0` (solid for `z < 0.0`).
fn two_area_world(
    area1_contents: i32,
    area1_flags: i32,
    area2_contents: i32,
    area2_flags: i32,
    area2_presence: i32,
    reach_1_to_2: AasReachability,
) -> AasWorld {
    let mut planes = Vec::new();
    let p_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);
    let p_split_x = plane_pair(&mut planes, [1.0, 0.0, 0.0], 100.0, 0);

    let data = base_aas_data(
        planes,
        vec![
            AasArea::default(),
            make_area(
                1,
                [-500.0, -500.0, 0.0],
                [100.0, 500.0, 500.0],
                [0.0, 0.0, 24.0],
            ),
            make_area(
                2,
                [100.0, -500.0, 0.0],
                [600.0, 500.0, 500.0],
                [200.0, 0.0, 24.0],
            ),
        ],
        vec![
            AasAreaSettings::default(),
            make_settings(
                area1_contents,
                area1_flags,
                PRESENCE_NORMAL | PRESENCE_CROUCH,
                0,
                1,
                1,
            ),
            make_settings(area2_contents, area2_flags, area2_presence, 1, 1, 2),
        ],
        vec![
            AasReachability::default(),
            reach_1_to_2,
            make_reach(1, [120.0, 0.0, 1.0], [80.0, 0.0, 1.0], TRAVEL_WALK, 20),
        ],
        vec![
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
    );
    validate_world(data, "two_area_world")
}

/// Synthetic 4-area diamond world (Area 1 splits to upper Area 2 and slower lower Area 3 -> Area 4).
fn diamond_world() -> AasWorld {
    let mut planes = Vec::new();
    let p_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);
    let plane_entry = plane_pair(&mut planes, [1.0, 0.0, 0.0], 0.0, 0);
    let plane_exit = plane_pair(&mut planes, [1.0, 0.0, 0.0], 200.0, 0);
    let plane_branch = plane_pair(&mut planes, [0.0, 1.0, 0.0], 0.0, 1);
    let both = PRESENCE_NORMAL | PRESENCE_CROUCH;

    let data = base_aas_data(
        planes,
        vec![
            AasArea::default(),
            make_area(
                1,
                [-200.0, -200.0, 0.0],
                [0.0, 200.0, 200.0],
                [-100.0, 0.0, 24.0],
            ),
            make_area(
                2,
                [0.0, 0.0, 0.0],
                [200.0, 200.0, 200.0],
                [100.0, 100.0, 24.0],
            ),
            make_area(
                3,
                [0.0, -200.0, 0.0],
                [200.0, 0.0, 200.0],
                [100.0, -100.0, 24.0],
            ),
            make_area(
                4,
                [200.0, -200.0, 0.0],
                [400.0, 200.0, 200.0],
                [300.0, 0.0, 24.0],
            ),
        ],
        vec![
            AasAreaSettings::default(),
            make_settings(0, AREA_GROUNDED, both, 0, 2, 1),
            make_settings(0, AREA_GROUNDED, both, 1, 1, 3),
            make_settings(0, AREA_GROUNDED, both, 2, 1, 4),
            make_settings(0, AREA_GROUNDED, both, 3, 1, 5),
        ],
        vec![
            AasReachability::default(),
            make_reach(2, [-10.0, 60.0, 1.0], [40.0, 100.0, 1.0], TRAVEL_WALK, 20),
            make_reach(3, [-10.0, -60.0, 1.0], [40.0, -100.0, 1.0], TRAVEL_WALK, 60),
            make_reach(4, [180.0, 100.0, 1.0], [240.0, 20.0, 1.0], TRAVEL_WALK, 20),
            make_reach(
                4,
                [180.0, -100.0, 1.0],
                [240.0, -20.0, 1.0],
                TRAVEL_WALK,
                20,
            ),
            make_reach(2, [210.0, 20.0, 1.0], [180.0, 100.0, 1.0], TRAVEL_WALK, 20),
        ],
        vec![
            AasNode::default(),
            AasNode {
                plane_num: p_floor,
                children: [2, 0],
            },
            AasNode {
                plane_num: plane_entry,
                children: [3, -1],
            },
            AasNode {
                plane_num: plane_exit,
                children: [-4, 4],
            },
            AasNode {
                plane_num: plane_branch,
                children: [-2, -3],
            },
        ],
    );
    validate_world(data, "diamond_world")
}

/// World with a solid wall at `x >= 100` (Area 1 is `x < 100, z >= 0`).
fn walled_world() -> AasWorld {
    let mut planes = Vec::new();
    let p_floor = plane_pair(&mut planes, [0.0, 0.0, 1.0], 0.0, 2);
    let p_wall = plane_pair(&mut planes, [1.0, 0.0, 0.0], 100.0, 0);

    let data = base_aas_data(
        planes,
        vec![
            AasArea::default(),
            make_area(
                1,
                [-500.0, -500.0, 0.0],
                [100.0, 500.0, 500.0],
                [0.0, 0.0, 24.0],
            ),
        ],
        vec![
            AasAreaSettings::default(),
            make_settings(0, AREA_GROUNDED, PRESENCE_NORMAL | PRESENCE_CROUCH, 0, 0, 0),
        ],
        vec![AasReachability::default()],
        vec![
            AasNode::default(),
            AasNode {
                plane_num: p_floor,
                children: [2, 0],
            },
            AasNode {
                plane_num: p_wall,
                children: [0, -1],
            },
        ],
    );
    validate_world(data, "walled_world")
}

fn default_init(origin: [f32; 3], move_flags: i32) -> BotInitMove {
    BotInitMove {
        origin,
        velocity: [0.0, 0.0, 0.0],
        view_offset: [0.0, 0.0, 26.0],
        entity_num: 1,
        client: 0,
        think_time: 0.1,
        presence_type: PRESENCE_NORMAL,
        view_angles: [0.0, 0.0, 0.0],
        or_move_flags: move_flags,
    }
}

#[derive(Debug, Default)]
struct MockMoverEnv {
    stand_ent: Option<i32>,
    mover_model_num: i32,
    mover_bounds: ([f32; 3], [f32; 3]),
    mover_origin: Option<[f32; 3]>,
    block_grapple_ray: Option<[f32; 3]>,
    grapple_missile_active: bool,
    entity_hit_ent: Option<i32>,
}

impl MoveEnvironment for MockMoverEnv {
    fn bsp_trace(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        _maxs: [f32; 3],
        _pass_ent: i32,
        _content_mask: i32,
    ) -> Option<BspTrace> {
        let is_point = mins == [0.0, 0.0, 0.0];
        if is_point {
            if let Some(hit_pos) = self.block_grapple_ray {
                return Some(BspTrace {
                    all_solid: false,
                    start_solid: false,
                    fraction: 0.25,
                    end_pos: hit_pos,
                    ent: ENTITYNUM_WORLD,
                });
            }
            return Some(BspTrace {
                fraction: 1.0,
                end_pos: end,
                ent: ENTITYNUM_NONE,
                ..BspTrace::default()
            });
        }

        let is_down_trace = end[2] < start[2];
        if is_down_trace && let Some(ent) = self.stand_ent {
            return Some(BspTrace {
                fraction: 0.5,
                end_pos: end,
                ent,
                ..BspTrace::default()
            });
        }
        if !is_down_trace && let Some(ent) = self.entity_hit_ent {
            return Some(BspTrace {
                fraction: 0.5,
                end_pos: end,
                ent,
                ..BspTrace::default()
            });
        }
        Some(BspTrace {
            fraction: 1.0,
            end_pos: end,
            ent: ENTITYNUM_NONE,
            ..BspTrace::default()
        })
    }

    fn entity_model_index(&self, ent: i32) -> i32 {
        if self.stand_ent == Some(ent) {
            self.mover_model_num
        } else {
            0
        }
    }

    fn bsp_model_bounds(&self, model_num: i32) -> Option<([f32; 3], [f32; 3])> {
        (model_num == self.mover_model_num).then_some(self.mover_bounds)
    }

    fn origin_of_mover(&self, model_num: i32) -> Option<[f32; 3]> {
        (model_num == self.mover_model_num)
            .then_some(self.mover_origin)
            .flatten()
    }

    fn has_active_grapple_missile(
        &self,
        _entity_type_missile: i32,
        _weapon_index_grapple: i32,
    ) -> bool {
        self.grapple_missile_active
    }
}

#[test]
fn handle_pool_alloc_free_reuse_and_shutdown() {
    assert_eq!(MoveStateHandle::from_raw(0), None, "handle 0 rejected");
    assert_eq!(MoveStateHandle::from_raw(65), None, "handle 65 rejected");
    assert_eq!(
        MoveStateHandle::from_raw(1).map(MoveStateHandle::as_raw),
        Some(1),
        "handle 1 accepted"
    );
    assert_eq!(
        MoveStateHandle::from_raw(64).map(MoveStateHandle::as_raw),
        Some(64),
        "handle 64 accepted"
    );

    let mut ai = BotMoveAi::new();
    let mut handles = Vec::new();
    for expected in 1..=MAX_CLIENTS {
        let h = ai.alloc_move_state().expect("slot in 1..=64 allocates");
        assert_eq!(
            usize::try_from(h.as_raw()).expect("positive handle"),
            expected,
            "handles allocate sequentially starting at 1"
        );
        handles.push(h);
    }
    assert_eq!(ai.allocated_count(), MAX_CLIENTS, "all 64 slots allocated");
    assert_eq!(ai.alloc_move_state(), None, "65th allocation returns None");

    let freed = handles[5];
    assert_eq!(ai.free_move_state(freed), Ok(()), "first free succeeds");
    assert_eq!(
        ai.free_move_state(freed),
        Err(MoveError::InvalidMoveState {
            handle: freed.as_raw()
        }),
        "double-free returns InvalidMoveState"
    );
    assert_eq!(ai.alloc_move_state(), Some(freed), "freed slot reused");

    ai.shutdown();
    assert_eq!(ai.allocated_count(), 0, "shutdown releases all move states");
}

#[test]
fn init_reset_and_avoid_reach_management() {
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc handle");

    let mut init = default_init([10.0, 20.0, 30.0], MFL_ONGROUND | MFL_WALK);
    init.client = 7;
    ai.init_move_state(h, &init).expect("initial init");
    {
        let ms = ai.move_state_mut(h).expect("state present");
        ms.move_flags |= MFL_BARRIERJUMP;
        ms.avoid_reach[0] = 42;
        ms.avoid_reach_times[0] = 10.0;
        ms.avoid_reach_tries[0] = 3;
    }

    // Re-init updates external flags while preserving internal flags like MFL_BARRIERJUMP.
    let init2 = default_init([15.0, 25.0, 35.0], MFL_TELEPORTED);
    ai.init_move_state(h, &init2).expect("second init");
    let ms = ai.move_state(h).expect("state present");
    assert_eq!(ms.origin, [15.0, 25.0, 35.0], "origin updated");
    assert_ne!(
        ms.move_flags & MFL_BARRIERJUMP,
        0,
        "internal MFL_BARRIERJUMP preserved"
    );
    assert_ne!(
        ms.move_flags & MFL_TELEPORTED,
        0,
        "external MFL_TELEPORTED set"
    );
    assert_eq!(
        ms.move_flags & MFL_ONGROUND,
        0,
        "external MFL_ONGROUND cleared when omitted"
    );

    ai.reset_last_avoid_reach(h)
        .expect("reset_last_avoid_reach");
    let ms = ai.move_state(h).expect("state present");
    assert_approx(ms.avoid_reach_times[0], 0.0, 1e-6, "avoid time zeroed");
    assert_eq!(ms.avoid_reach_tries[0], 2, "avoid tries decremented");

    ai.reset_avoid_reach(h).expect("reset_avoid_reach");
    let ms = ai.move_state(h).expect("state present");
    assert_eq!(ms.avoid_reach[0], 0, "avoid reach cleared");
    assert_eq!(ms.avoid_reach_tries[0], 0, "avoid tries cleared");

    ai.reset_move_state(h).expect("reset_move_state");
    let ms = ai.move_state(h).expect("state present");
    assert_eq!(ms.origin, [0.0, 0.0, 0.0], "origin cleared by reset");
    assert_eq!(ms.move_flags, 0, "move_flags cleared by reset");
}

#[test]
fn config_from_libvars_and_brush_model_classification() {
    let mut libvars = LibVarSystem::new();
    libvars.set(b"sv_step", b"22");
    libvars.set(b"sv_maxbarrier", b"40");
    libvars.set(b"sv_gravity", b"750");
    libvars.set(b"offhandgrapple", b"1");
    libvars.set(b"cmd_grappleon", b"+button5");
    libvars.set(b"cmd_grappleoff", b"-button5");

    let mut ai = BotMoveAi::from_libvars(&mut libvars);
    assert_approx(ai.config().sv_maxstep, 22.0, 1e-6, "sv_step");
    assert_approx(ai.config().sv_maxbarrier, 40.0, 1e-6, "sv_maxbarrier");
    assert_approx(ai.config().sv_gravity, 750.0, 1e-6, "sv_gravity");
    assert!(ai.config().offhand_grapple, "offhand grapple enabled");
    assert_eq!(ai.config().cmd_grappleon, "+button5", "cmd_grappleon");
    assert_eq!(ai.config().cmd_grappleoff, "-button5", "cmd_grappleoff");

    let entities = r#"
    { "classname" "worldspawn" }
    { "classname" "func_plat" "model" "*3" }
    { "classname" "func_bobbing" "model" "*4" }
    { "classname" "func_door" "model" "*5" }
    { "classname" "func_static" "model" "*6" }
    "#;
    ai.set_brush_model_types_from_entity_string(entities);
    assert_eq!(ai.model_type(3), MODELTYPE_FUNC_PLAT, "model 3 func_plat");
    assert_eq!(ai.model_type(4), MODELTYPE_FUNC_BOB, "model 4 func_bobbing");
    assert_eq!(ai.model_type(5), MODELTYPE_FUNC_DOOR, "model 5 func_door");
    assert_eq!(
        ai.model_type(6),
        MODELTYPE_FUNC_STATIC,
        "model 6 func_static"
    );
    assert_eq!(ai.model_type(99), 0, "unlisted model has type 0");
}

#[test]
fn avoid_spots_capacity_blocking_rerouting_and_clearing() {
    let world = diamond_world();
    let mut routing = AasRouting::new(&world);
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc handle");

    for i in 0..(MAX_AVOIDSPOTS + 5) {
        let x = f32::from(u8::try_from(i).expect("small index")) * 10.0;
        ai.add_avoid_spot(h, [x, 0.0, 0.0], 20.0, AVOID_DONTBLOCK)
            .expect("add_avoid_spot");
    }
    assert_eq!(
        ai.move_state(h).expect("state").num_avoid_spots,
        MAX_AVOIDSPOTS,
        "avoid spots capped at MAX_AVOIDSPOTS"
    );
    ai.add_avoid_spot(h, [0.0; 3], 0.0, AVOID_CLEAR)
        .expect("AVOID_CLEAR");
    assert_eq!(
        ai.move_state(h).expect("state").num_avoid_spots,
        0,
        "AVOID_CLEAR removes all spots"
    );

    let goal = MoveGoal {
        origin: [300.0, 0.0, 1.0],
        area_num: 4,
        ..MoveGoal::default()
    };
    let init = default_init([-100.0, 0.0, 1.0], MFL_ONGROUND);

    ai.init_move_state(h, &init).expect("init");
    let unblocked = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(!unblocked.failure, "unblocked route succeeds");
    assert!(
        unblocked.move_dir[1] > 0.0,
        "faster upper branch taken without avoid spot: {:?}",
        unblocked.move_dir
    );

    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &init).expect("init");
    ai.add_avoid_spot(h, [10.0, 80.0, 1.0], 80.0, AVOID_ALWAYS)
        .expect("block upper branch");
    let rerouted = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(!rerouted.failure, "reroutes via lower branch");
    assert!(
        rerouted.move_dir[1] < 0.0,
        "rerouted dir heads to lower branch (y < 0): {:?}",
        rerouted.move_dir
    );
    assert_ne!(
        rerouted.flags & MOVERESULT_BLOCKEDBYAVOIDSPOT,
        0,
        "MOVERESULT_BLOCKEDBYAVOIDSPOT raised on rejected candidate"
    );

    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &init).expect("init");
    ai.add_avoid_spot(h, [10.0, 80.0, 1.0], 80.0, AVOID_ALWAYS)
        .expect("block upper");
    ai.add_avoid_spot(h, [10.0, -80.0, 1.0], 80.0, AVOID_ALWAYS)
        .expect("block lower");
    let blocked = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(blocked.failure, "blocking all routes fails");
    assert_ne!(
        blocked.flags & MOVERESULT_BLOCKEDBYAVOIDSPOT,
        0,
        "failure reports MOVERESULT_BLOCKEDBYAVOIDSPOT"
    );

    // Jump reachability avoids hazard at reach.end (verifies C bug fix).
    let jump_reach = make_reach(2, [0.0, 0.0, 1.0], [160.0, 0.0, 1.0], TRAVEL_JUMP, 80);
    let end_hazard = [BotAvoidSpot {
        origin: [160.0, 0.0, 1.0],
        radius: 40.0,
        avoid_type: AVOID_ALWAYS,
    }];
    assert_eq!(
        bot_avoid_spots([-50.0, 0.0, 1.0], &jump_reach, &end_hazard),
        AVOID_ALWAYS,
        "jump landing inside avoid spot rejected"
    );
}

#[test]
fn move_in_direction_walk_crouch_swim_lava_and_wall() {
    let walk_world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [90.0, 0.0, 1.0], [110.0, 0.0, 1.0], TRAVEL_WALK, 20),
    );
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc handle");
    ai.init_move_state(h, &default_init([0.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init");

    let walked = ai
        .move_in_direction(h, &walk_world, [1.0, 0.0, 0.0], 300.0, MOVETYPE_WALK)
        .expect("flat walk succeeds");
    assert_unit_vec3(walked.move_dir, "walk move_dir");
    assert_approx(walked.move_dir[0], 1.0, 1e-4, "walk +X");
    assert_approx(walked.speed, 300.0, 1e-4, "walk speed");

    let crouched = ai
        .move_in_direction(h, &walk_world, [0.0, 1.0, 0.0], 200.0, MOVE_CROUCH)
        .expect("crouch walk succeeds");
    assert!(
        crouched.has_action(ACTION_CROUCH),
        "MOVE_CROUCH emits ACTION_CROUCH"
    );

    let wall = walled_world();
    ai.init_move_state(h, &default_init([99.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init near wall");
    assert_eq!(
        ai.move_in_direction(h, &wall, [1.0, 0.0, 0.0], 400.0, MOVE_WALK),
        None,
        "walking directly into solid wall must fail"
    );

    let lava_world = two_area_world(
        0,
        AREA_GROUNDED,
        AREACONTENTS_LAVA,
        AREA_GROUNDED | AREA_LIQUID,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [95.0, 0.0, 1.0], [110.0, 0.0, 1.0], TRAVEL_WALK, 20),
    );
    ai.init_move_state(h, &default_init([90.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init near lava");
    assert_eq!(
        ai.move_in_direction(h, &lava_world, [1.0, 0.0, 0.0], 400.0, MOVE_WALK),
        None,
        "walking into lava must be rejected"
    );

    let water_world = two_area_world(
        AREACONTENTS_WATER,
        AREA_LIQUID,
        AREACONTENTS_WATER,
        AREA_LIQUID,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [90.0, 0.0, 40.0], [120.0, 0.0, 60.0], TRAVEL_SWIM, 30),
    );
    ai.init_move_state(h, &default_init([0.0, 0.0, 30.0], 0))
        .expect("init in water");
    let swam = ai
        .move_in_direction(h, &water_world, [3.0, 0.0, 4.0], 250.0, MOVE_WALK)
        .expect("swimming succeeds");
    assert_unit_vec3(swam.move_dir, "swim move_dir");
    assert_approx(swam.move_dir[0], 0.6, 1e-4, "swim dir X");
    assert_approx(swam.move_dir[2], 0.8, 1e-4, "swim dir Z");
}

#[test]
fn move_to_goal_walk_crouch_solid_and_goal_area() {
    let world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_CROUCH,
        make_reach(2, [90.0, 0.0, 1.0], [110.0, 0.0, 1.0], TRAVEL_WALK, 20),
    );
    let mut routing = AasRouting::new(&world);
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc handle");
    let goal = MoveGoal {
        origin: [200.0, 0.0, 1.0],
        area_num: 2,
        ..MoveGoal::default()
    };

    ai.init_move_state(h, &default_init([0.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init");
    assert!(
        ai.move_to_goal(h, &world, &mut routing, None, TFL_DEFAULT)
            .failure,
        "None goal must fail"
    );

    ai.init_move_state(h, &default_init([0.0, 0.0, -50.0], MFL_ONGROUND))
        .expect("init in solid");
    let in_solid = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(
        in_solid.failure && in_solid.blocked,
        "solid origin fails and blocks"
    );
    assert_eq!(
        in_solid.move_type, RESULTTYPE_INSOLIDAREA,
        "solid origin sets RESULTTYPE_INSOLIDAREA"
    );

    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &default_init([0.0, 0.0, 1.0], MFL_ONGROUND | MFL_WALK))
        .expect("init slow walk");
    let slow_walk = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(!slow_walk.failure, "walk reach succeeds");
    assert_eq!(slow_walk.travel_type, TRAVEL_WALK, "travel type walk");
    assert_unit_vec3(slow_walk.move_dir, "walk move_dir");
    assert!(
        slow_walk.actions.has_action(ACTION_WALK),
        "MFL_WALK emits ACTION_WALK"
    );
    assert!(
        slow_walk.actions.speed <= 200.0,
        "MFL_WALK speed <= 200, got {}",
        slow_walk.actions.speed
    );

    ai.init_move_state(h, &default_init([95.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init near crouch area");
    let crouch_entry = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(
        crouch_entry.actions.has_action(ACTION_CROUCH),
        "entering crouch-only area emits ACTION_CROUCH"
    );

    ai.init_move_state(h, &default_init([150.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init inside goal area");
    let in_goal = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(!in_goal.failure, "in-goal-area move succeeds");
    assert_approx(in_goal.move_dir[0], 1.0, 1e-4, "toward goal +X");
    assert_approx(in_goal.actions.speed, 200.0, 1e-3, "50 units * 4 = 200");
}

#[test]
fn move_to_goal_crouch_and_barrier_jump() {
    let goal = MoveGoal {
        origin: [200.0, 0.0, 1.0],
        area_num: 2,
        ..MoveGoal::default()
    };
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc");

    let crouch_world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [90.0, 0.0, 1.0], [120.0, 0.0, 1.0], TRAVEL_CROUCH, 40),
    );
    let mut crouch_routing = AasRouting::new(&crouch_world);
    ai.init_move_state(h, &default_init([10.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init");
    let crouch_res = ai.move_to_goal(
        h,
        &crouch_world,
        &mut crouch_routing,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert!(!crouch_res.failure, "crouch travel succeeds");
    assert_eq!(crouch_res.travel_type, TRAVEL_CROUCH, "travel type crouch");
    assert!(
        crouch_res.actions.has_action(ACTION_CROUCH),
        "crouch emits ACTION_CROUCH"
    );
    assert_unit_vec3(crouch_res.move_dir, "crouch move_dir");

    let barrier_world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(
            2,
            [90.0, 0.0, 1.0],
            [120.0, 0.0, 30.0],
            TRAVEL_BARRIERJUMP,
            50,
        ),
    );
    let mut barrier_routing = AasRouting::new(&barrier_world);
    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &default_init([40.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init far");
    let approach = ai.move_to_goal(
        h,
        &barrier_world,
        &mut barrier_routing,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert!(
        !approach.actions.has_action(ACTION_JUMP),
        "far from barrier approaches before jumping"
    );
    assert_unit_vec3(approach.move_dir, "barrier approach move_dir");

    ai.init_move_state(h, &default_init([85.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init close");
    let jump = ai.move_to_goal(
        h,
        &barrier_world,
        &mut barrier_routing,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert!(
        jump.actions.has_action(ACTION_JUMP),
        "within 9 units of barrier emits ACTION_JUMP"
    );

    let mut air_init = default_init([95.0, 0.0, 28.0], 0);
    air_init.velocity = [0.0, 0.0, 100.0];
    ai.init_move_state(h, &air_init).expect("init air");
    let finish = ai.move_to_goal(
        h,
        &barrier_world,
        &mut barrier_routing,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert_unit_vec3(finish.move_dir, "barrier finish move_dir");
    assert_approx(finish.move_dir[0], 1.0, 1e-4, "barrier finish steers +X");
}

#[test]
fn move_to_goal_jump_and_walk_off_ledge() {
    let goal = MoveGoal {
        origin: [200.0, 0.0, 1.0],
        area_num: 2,
        ..MoveGoal::default()
    };
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc");

    let jump_world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [80.0, 0.0, 1.0], [180.0, 0.0, 1.0], TRAVEL_JUMP, 80),
    );
    let mut jump_routing = AasRouting::new(&jump_world);
    ai.init_move_state(h, &default_init([65.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init jump");
    let jump_res = ai.move_to_goal(h, &jump_world, &mut jump_routing, Some(&goal), TFL_DEFAULT);
    assert!(!jump_res.failure, "jump succeeds");
    assert_eq!(jump_res.travel_type, TRAVEL_JUMP, "travel type jump");
    assert!(
        jump_res.actions.has_action(ACTION_JUMP) || jump_res.actions.has_action(ACTION_DELAYEDJUMP),
        "lined-up jump emits jump or delayed jump"
    );
    assert_unit_vec3(jump_res.move_dir, "jump move_dir");

    let mut air_jump = default_init([120.0, 0.0, 40.0], 0);
    air_jump.velocity = [200.0, 0.0, 100.0];
    ai.init_move_state(h, &air_jump).expect("init air jump");
    let jump_finish = ai.move_to_goal(h, &jump_world, &mut jump_routing, Some(&goal), TFL_DEFAULT);
    assert_unit_vec3(jump_finish.move_dir, "jump finish move_dir");
    assert_approx(jump_finish.move_dir[0], 1.0, 1e-4, "jump finish steers +X");

    let ledge_world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(
            2,
            [90.0, 0.0, 60.0],
            [140.0, 0.0, 1.0],
            TRAVEL_WALKOFFLEDGE,
            50,
        ),
    );
    let mut ledge_routing = AasRouting::new(&ledge_world);
    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &default_init([60.0, 0.0, 60.0], MFL_ONGROUND))
        .expect("init ledge");
    let ledge_res = ai.move_to_goal(
        h,
        &ledge_world,
        &mut ledge_routing,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert!(!ledge_res.failure, "walk-off-ledge succeeds");
    assert_eq!(
        ledge_res.travel_type, TRAVEL_WALKOFFLEDGE,
        "travel type walk-off-ledge"
    );
    assert_unit_vec3(ledge_res.move_dir, "ledge move_dir");

    let mut fall_init = default_init([100.0, 0.0, 50.0], 0);
    fall_init.velocity = [100.0, 0.0, -50.0];
    ai.init_move_state(h, &fall_init).expect("init falling");
    let ledge_finish = ai.move_to_goal(
        h,
        &ledge_world,
        &mut ledge_routing,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert_unit_vec3(ledge_finish.move_dir, "ledge finish move_dir");
}

#[test]
fn move_to_goal_swim_waterjump_and_ladder() {
    let goal = MoveGoal {
        origin: [200.0, 0.0, 20.0],
        area_num: 2,
        ..MoveGoal::default()
    };
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc");

    let swim_world = two_area_world(
        AREACONTENTS_WATER,
        AREA_LIQUID,
        AREACONTENTS_WATER,
        AREA_LIQUID,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [90.0, 0.0, 40.0], [140.0, 0.0, 60.0], TRAVEL_SWIM, 30),
    );
    let mut swim_routing = AasRouting::new(&swim_world);
    ai.init_move_state(h, &default_init([10.0, 0.0, 20.0], 0))
        .expect("init swim");
    let swim_res = ai.move_to_goal(h, &swim_world, &mut swim_routing, Some(&goal), TFL_DEFAULT);
    assert_eq!(swim_res.travel_type, TRAVEL_SWIM, "travel type swim");
    assert_ne!(
        swim_res.flags & MOVERESULT_SWIMVIEW,
        0,
        "swim sets MOVERESULT_SWIMVIEW"
    );
    assert_unit_vec3(swim_res.move_dir, "swim move_dir");
    assert_unit_vec3(swim_res.view_dir, "swim view_dir");

    let wj_world = two_area_world(
        AREACONTENTS_WATER,
        AREA_LIQUID,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(
            2,
            [95.0, 0.0, 20.0],
            [110.0, 0.0, 40.0],
            TRAVEL_WATERJUMP,
            50,
        ),
    );
    let mut wj_routing = AasRouting::new(&wj_world);
    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &default_init([85.0, 0.0, 20.0], 0))
        .expect("init waterjump");
    let wj_res = ai.move_to_goal(h, &wj_world, &mut wj_routing, Some(&goal), TFL_DEFAULT);
    assert_eq!(
        wj_res.travel_type, TRAVEL_WATERJUMP,
        "travel type waterjump"
    );
    assert_ne!(
        wj_res.flags & MOVERESULT_MOVEMENTVIEW,
        0,
        "waterjump sets MOVERESULT_MOVEMENTVIEW"
    );
    assert!(
        wj_res.actions.has_action(ACTION_MOVEFORWARD) && wj_res.actions.has_action(ACTION_MOVEUP),
        "close waterjump emits forward and up"
    );
    assert_unit_vec3(wj_res.move_dir, "waterjump move_dir");

    ai.init_move_state(h, &default_init([105.0, 0.0, 45.0], MFL_WATERJUMP))
        .expect("init mid-waterjump");
    let wj_air = ai.move_to_goal(h, &wj_world, &mut wj_routing, Some(&goal), TFL_DEFAULT);
    assert_eq!(
        wj_air.actions.action_flags, 0,
        "MFL_WATERJUMP emits no actions"
    );

    let ladder_world = two_area_world(
        0,
        AREA_GROUNDED | AREA_LADDER,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [90.0, 0.0, 1.0], [110.0, 0.0, 120.0], TRAVEL_LADDER, 60),
    );
    let mut ladder_routing = AasRouting::new(&ladder_world);
    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &default_init([80.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init ladder");
    let ladder_res = ai.move_to_goal(
        h,
        &ladder_world,
        &mut ladder_routing,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert_eq!(ladder_res.travel_type, TRAVEL_LADDER, "travel type ladder");
    assert_ne!(
        ladder_res.flags & MOVERESULT_MOVEMENTVIEW,
        0,
        "ladder sets MOVERESULT_MOVEMENTVIEW"
    );
    assert!(
        ladder_res.actions.has_action(ACTION_MOVEFORWARD),
        "ladder emits ACTION_MOVEFORWARD"
    );
    assert_unit_vec3(ladder_res.move_dir, "ladder move_dir");
    assert_unit_vec3(ladder_res.view_dir, "ladder view_dir");
}

#[test]
fn move_to_goal_jumppad_and_teleport() {
    let goal = MoveGoal {
        origin: [200.0, 0.0, 20.0],
        area_num: 2,
        ..MoveGoal::default()
    };
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc");

    let jp_world = two_area_world(
        AREACONTENTS_JUMPPAD,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [60.0, 0.0, 1.0], [200.0, 0.0, 120.0], TRAVEL_JUMPPAD, 70),
    );
    let mut jp_routing = AasRouting::new(&jp_world);
    ai.init_move_state(h, &default_init([10.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init jumppad");
    let jp_res = ai.move_to_goal(h, &jp_world, &mut jp_routing, Some(&goal), TFL_DEFAULT);
    assert_eq!(jp_res.travel_type, TRAVEL_JUMPPAD, "travel type jumppad");
    assert_unit_vec3(jp_res.move_dir, "jumppad move_dir");
    assert_approx(jp_res.actions.speed, 400.0, 1e-4, "jumppad speed 400");

    // Airborne unannounced jumppad detection recovers TRAVEL_JUMPPAD from velocity trace.
    ai.reset_move_state(h).expect("reset");
    let mut launched = default_init([60.0, 0.0, 80.0], 0);
    launched.velocity = [100.0, 0.0, 300.0];
    ai.init_move_state(h, &launched).expect("init airborne");
    let jp_air = ai.move_to_goal(h, &jp_world, &mut jp_routing, Some(&goal), TFL_DEFAULT);
    assert_eq!(
        jp_air.travel_type, TRAVEL_JUMPPAD,
        "airborne trace back into jumppad recovers TRAVEL_JUMPPAD"
    );
    assert_unit_vec3(jp_air.move_dir, "jumppad airborne finish move_dir");

    let tp_world = two_area_world(
        AREACONTENTS_TELEPORTER,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(2, [70.0, 0.0, 1.0], [200.0, 0.0, 1.0], TRAVEL_TELEPORT, 10),
    );
    let mut tp_routing = AasRouting::new(&tp_world);
    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &default_init([10.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init far teleporter");
    let tp_far = ai.move_to_goal(h, &tp_world, &mut tp_routing, Some(&goal), TFL_DEFAULT);
    assert_eq!(tp_far.travel_type, TRAVEL_TELEPORT, "travel type teleport");
    assert_unit_vec3(tp_far.move_dir, "teleport far move_dir");
    assert_approx(tp_far.actions.speed, 400.0, 1e-4, "far teleport speed 400");

    ai.init_move_state(h, &default_init([55.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init near teleporter");
    let tp_near = ai.move_to_goal(h, &tp_world, &mut tp_routing, Some(&goal), TFL_DEFAULT);
    assert_approx(
        tp_near.actions.speed,
        200.0,
        1e-4,
        "near teleport speed 200",
    );

    ai.init_move_state(
        h,
        &default_init([70.0, 0.0, 1.0], MFL_ONGROUND | MFL_TELEPORTED),
    )
    .expect("init teleported");
    let tp_active = ai.move_to_goal(h, &tp_world, &mut tp_routing, Some(&goal), TFL_DEFAULT);
    assert_approx(
        tp_active.actions.speed,
        0.0,
        1e-4,
        "MFL_TELEPORTED stops move",
    );
}

#[test]
fn move_to_goal_elevator() {
    let goal = MoveGoal {
        origin: [200.0, 0.0, 100.0],
        area_num: 2,
        ..MoveGoal::default()
    };
    let mut ai = BotMoveAi::new();
    ai.set_model_type(7, MODELTYPE_FUNC_PLAT);
    let h = ai.alloc_move_state().expect("alloc");

    let mut elev_reach = make_reach(
        2,
        [60.0, 0.0, 10.0],
        [140.0, 0.0, 100.0],
        TRAVEL_ELEVATOR,
        100,
    );
    elev_reach.face_num = 7;
    let elev_world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        elev_reach,
    );
    assert_eq!(
        next_model_reachability(&elev_world, 0, 7),
        1,
        "next_model_reachability finds elevator reachability 1"
    );
    let mut elev_routing = AasRouting::new(&elev_world);
    let env_up = MockMoverEnv {
        mover_model_num: 7,
        mover_bounds: ([-32.0, -32.0, 0.0], [32.0, 32.0, 16.0]),
        mover_origin: Some([60.0, 0.0, 90.0]),
        ..MockMoverEnv::default()
    };
    ai.init_move_state(h, &default_init([10.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init");
    let waiting = ai.move_to_goal_with_env(
        h,
        &elev_world,
        &mut elev_routing,
        &env_up,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert_eq!(
        waiting.move_type, RESULTTYPE_ELEVATORUP,
        "elevator up wait type"
    );
    assert_ne!(
        waiting.flags & MOVERESULT_WAITING,
        0,
        "sets MOVERESULT_WAITING"
    );

    let env_on_plat = MockMoverEnv {
        stand_ent: Some(50),
        ..env_up
    };
    assert_eq!(
        ai.reachability_area_with_env(&elev_world, &env_on_plat, [60.0, 0.0, 100.0], 0)
            .map(AreaId::as_i32),
        Some(2),
        "reachability_area on func_plat returns mover target area"
    );
    ai.init_move_state(h, &default_init([60.0, 0.0, 100.0], MFL_ONGROUND))
        .expect("init on plat");
    let on_plat = ai.move_to_goal_with_env(
        h,
        &elev_world,
        &mut elev_routing,
        &env_on_plat,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert_ne!(
        on_plat.flags & MOVERESULT_ONTOPOF_ELEVATOR,
        0,
        "standing on func_plat sets MOVERESULT_ONTOPOF_ELEVATOR"
    );
    assert_unit_vec3(on_plat.move_dir, "step off elevator move_dir");
}

#[test]
fn move_to_goal_funcbob_and_obstacle() {
    let goal = MoveGoal {
        origin: [200.0, 0.0, 100.0],
        area_num: 2,
        ..MoveGoal::default()
    };
    let mut ai = BotMoveAi::new();
    ai.set_model_type(8, MODELTYPE_FUNC_BOB);
    let h = ai.alloc_move_state().expect("alloc");

    let mut bob_reach = make_reach(
        2,
        [60.0, 0.0, 10.0],
        [140.0, 0.0, 100.0],
        TRAVEL_FUNCBOB,
        100,
    );
    bob_reach.face_num = 8;
    bob_reach.edge_num = 100;
    let bob_world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        bob_reach,
    );
    let mut bob_routing = AasRouting::new(&bob_world);
    let env_bob_away = MockMoverEnv {
        mover_model_num: 8,
        mover_bounds: ([-32.0, -32.0, -8.0], [32.0, 32.0, 8.0]),
        mover_origin: Some([60.0, 0.0, 80.0]),
        ..MockMoverEnv::default()
    };
    ai.init_move_state(h, &default_init([10.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init bob");
    let bob_wait = ai.move_to_goal_with_env(
        h,
        &bob_world,
        &mut bob_routing,
        &env_bob_away,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert_eq!(
        bob_wait.move_type, RESULTTYPE_WAITFORFUNCBOBBING,
        "bobbing wait type"
    );
    assert_ne!(
        bob_wait.flags & MOVERESULT_WAITING,
        0,
        "bobbing waiting flag"
    );

    let env_on_bob = MockMoverEnv {
        stand_ent: Some(51),
        mover_origin: Some([60.0, 0.0, 100.0]),
        ..env_bob_away
    };
    ai.init_move_state(h, &default_init([60.0, 0.0, 100.0], MFL_ONGROUND))
        .expect("init on bob");
    let on_bob = ai.move_to_goal_with_env(
        h,
        &bob_world,
        &mut bob_routing,
        &env_on_bob,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert_ne!(
        on_bob.flags & MOVERESULT_ONTOPOF_FUNCBOB,
        0,
        "standing on func_bobbing sets MOVERESULT_ONTOPOF_FUNCBOB"
    );

    let env_obstacle = MockMoverEnv {
        stand_ent: Some(77),
        mover_model_num: 99,
        ..MockMoverEnv::default()
    };
    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &default_init([10.0, 0.0, 1.0], MFL_ONGROUND))
        .expect("init obstacle");
    let on_obs = ai.move_to_goal_with_env(
        h,
        &bob_world,
        &mut bob_routing,
        &env_obstacle,
        Some(&goal),
        TFL_DEFAULT,
    );
    assert!(on_obs.blocked, "unknown entity blocks");
    assert_eq!(on_obs.block_entity, 77, "block_entity matches entity");
    assert_ne!(
        on_obs.flags & MOVERESULT_ONTOPOFOBSTACLE,
        0,
        "sets MOVERESULT_ONTOPOFOBSTACLE"
    );
}

#[test]
fn move_to_goal_grapple() {
    let goal = MoveGoal {
        origin: [200.0, 0.0, 100.0],
        area_num: 2,
        ..MoveGoal::default()
    };
    let mut ai = BotMoveAi::new();
    ai.set_time(10.0);
    let h = ai.alloc_move_state().expect("alloc");

    let grapple_world = two_area_world(
        0,
        AREA_GROUNDED,
        0,
        AREA_GROUNDED,
        PRESENCE_NORMAL | PRESENCE_CROUCH,
        make_reach(
            2,
            [50.0, 0.0, 1.0],
            [200.0, 0.0, 27.0],
            TRAVEL_GRAPPLEHOOK,
            80,
        ),
    );
    let mut grapple_routing = AasRouting::new(&grapple_world);
    let flags_grapple = TFL_DEFAULT | TFL_GRAPPLEHOOK;
    let clear_env = MockMoverEnv::default();
    let aligned_init = default_init([50.0, 0.0, 1.0], MFL_ONGROUND);
    ai.init_move_state(h, &aligned_init).expect("init grapple");

    let fire = ai.move_to_goal_with_env(
        h,
        &grapple_world,
        &mut grapple_routing,
        &clear_env,
        Some(&goal),
        flags_grapple,
    );
    assert!(!fire.failure, "clear grapple shot succeeds");
    assert_eq!(fire.weapon, WEAPONINDEX_GRAPPLE, "grapple weapon index");
    assert_ne!(
        fire.flags & (MOVERESULT_MOVEMENTVIEW | MOVERESULT_MOVEMENTWEAPON),
        0,
        "grapple sets view and weapon flags"
    );
    assert!(
        fire.actions.has_action(ACTION_ATTACK),
        "grapple fires attack"
    );
    assert_ne!(
        ai.move_state(h).expect("state").move_flags & MFL_ACTIVEGRAPPLE,
        0,
        "MFL_ACTIVEGRAPPLE set"
    );

    let mut pull_init = aligned_init;
    pull_init.origin = [180.0, 0.0, 20.0];
    pull_init.or_move_flags = MFL_GRAPPLEPULL;
    ai.init_move_state(h, &pull_init).expect("init pull");
    for _ in 0..2 {
        ai.advance_time(0.1);
        let _ = ai.move_to_goal_with_env(
            h,
            &grapple_world,
            &mut grapple_routing,
            &clear_env,
            Some(&goal),
            flags_grapple,
        );
    }
    assert_ne!(
        ai.move_state(h).expect("state").move_flags & MFL_GRAPPLERESET,
        0,
        "stalled grapple within 48 units sets MFL_GRAPPLERESET"
    );

    ai.reset_move_state(h).expect("reset");
    ai.init_move_state(h, &aligned_init).expect("init");
    let blocked_ray_env = MockMoverEnv {
        block_grapple_ray: Some([100.0, 0.0, 27.0]),
        ..MockMoverEnv::default()
    };
    let bad_path = ai.move_to_goal_with_env(
        h,
        &grapple_world,
        &mut grapple_routing,
        &blocked_ray_env,
        Some(&goal),
        flags_grapple,
    );
    assert!(bad_path.failure, "obstructed grapple path fails");
    assert_eq!(
        bad_path.move_type, RESULTTYPE_BADGRAPPLEPATH,
        "obstructed grapple sets RESULTTYPE_BADGRAPPLEPATH"
    );
}

#[test]
fn move_to_goal_weapon_jumps() {
    let goal = MoveGoal {
        origin: [200.0, 0.0, 100.0],
        area_num: 2,
        ..MoveGoal::default()
    };
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc");

    for (travel_type, travel_flag, expected_weapon) in [
        (
            TRAVEL_ROCKETJUMP,
            TFL_ROCKETJUMP,
            WEAPONINDEX_ROCKET_LAUNCHER,
        ),
        (TRAVEL_BFGJUMP, TFL_BFGJUMP, WEAPONINDEX_BFG),
    ] {
        let wj_world = two_area_world(
            0,
            AREA_GROUNDED,
            0,
            AREA_GROUNDED,
            PRESENCE_NORMAL | PRESENCE_CROUCH,
            make_reach(2, [50.0, 0.0, 1.0], [160.0, 0.0, 120.0], travel_type, 80),
        );
        let mut wj_routing = AasRouting::new(&wj_world);
        ai.reset_move_state(h).expect("reset");
        let mut rj_init = default_init([50.0, 0.0, 1.0], MFL_ONGROUND);
        rj_init.view_angles = [90.0, 0.0, 0.0];
        ai.init_move_state(h, &rj_init).expect("init weapon jump");
        let rj = ai.move_to_goal(
            h,
            &wj_world,
            &mut wj_routing,
            Some(&goal),
            TFL_DEFAULT | travel_flag,
        );
        assert!(!rj.failure, "weapon jump succeeds");
        assert_eq!(rj.weapon, expected_weapon, "selects expected weapon");
        assert_eq!(rj.actions.weapon, Some(expected_weapon), "EA_SelectWeapon");
        assert_ne!(
            rj.flags & MOVERESULT_MOVEMENTVIEWSET,
            0,
            "sets MOVERESULT_MOVEMENTVIEWSET"
        );
        assert_ne!(
            rj.flags & MOVERESULT_MOVEMENTWEAPON,
            0,
            "sets MOVERESULT_MOVEMENTWEAPON"
        );
        assert_approx(rj.ideal_viewangles[0], 90.0, 1e-4, "looks straight down");
        assert!(
            rj.actions.has_action(ACTION_JUMP) && rj.actions.has_action(ACTION_ATTACK),
            "weapon jump emits jump and attack"
        );
    }
}

#[test]
fn movement_view_target_predict_visible_and_math_helpers() {
    assert_approx(angle_diff(10.0, 350.0), 20.0, 1e-4, "wrap positive");
    assert_approx(angle_diff(350.0, 10.0), -20.0, 1e-4, "wrap negative");
    assert_approx(
        distance_from_line_squared([5.0, 3.0, 0.0], [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]),
        9.0,
        1e-4,
        "point distance to segment",
    );
    assert_eq!(
        intersection_2d([0.0, 0.0], [10.0, 10.0], [0.0, 10.0], [10.0, 0.0]),
        Some([5.0, 5.0]),
        "crossing diagonals intersect at (5, 5)"
    );
    assert_eq!(
        intersection_2d([0.0, 0.0], [10.0, 0.0], [0.0, 5.0], [10.0, 5.0]),
        None,
        "parallel lines return None"
    );
    let (air_dir, air_speed) = bot_air_control(
        [0.0, 0.0, 100.0],
        [100.0, 0.0, 0.0],
        [100.0, 20.0, 0.0],
        800.0,
    )
    .expect("falling trajectory crosses z=0");
    assert_unit_vec3(air_dir, "bot_air_control dir");
    assert!(air_speed > 0.0, "bot_air_control speed positive");

    let world = diamond_world();
    let mut routing = AasRouting::new(&world);
    let mut ai = BotMoveAi::new();
    let h = ai.alloc_move_state().expect("alloc");
    let goal = MoveGoal {
        origin: [300.0, 0.0, 1.0],
        area_num: 4,
        ..MoveGoal::default()
    };
    let origin = [-100.0, 0.0, 1.0];
    ai.init_move_state(h, &default_init(origin, MFL_ONGROUND))
        .expect("init");
    let res = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(!res.failure, "move_to_goal initializes last_reach_num");

    let target = ai
        .movement_view_target(h, &world, &mut routing, &goal, TFL_DEFAULT, 250.0)
        .expect("movement_view_target produces lookahead point");
    assert!(
        target.iter().all(|c| c.is_finite()) && target[0] > origin[0],
        "view target finite and ahead along +X: {target:?}"
    );

    let visible = ai
        .predict_visible_position(&world, &mut routing, origin, 1, &goal, TFL_DEFAULT)
        .expect("predict_visible_position finds visible waypoint");
    assert!(
        visible.iter().all(|c| c.is_finite()),
        "predicted visible position finite: {visible:?}"
    );
}

struct Q3dm1RouteEndpoints {
    start_id: AreaId,
    start_origin: [f32; 3],
    goal_id: AreaId,
    goal_origin: [f32; 3],
    dist: f32,
}

fn find_q3dm1_start_and_distant_goal(
    world: &AasWorld,
    routing: &mut AasRouting<'_>,
) -> Option<Q3dm1RouteEndpoints> {
    let mut start_area = None;
    for raw in 1..world.num_areas() {
        let Ok(raw_i32) = i32::try_from(raw) else {
            continue;
        };
        let Some(area_id) = world.area_id(raw_i32) else {
            continue;
        };
        if !world.area_grounded(area_id) || world.area_reachability_count(area_id) == 0 {
            continue;
        }
        let Some(info) = world.area_info(area_id) else {
            continue;
        };
        if world.point_area_num(info.center) == Some(area_id) {
            start_area = Some((area_id, info.center));
            break;
        }
    }
    let (start_id, start_origin) = start_area?;

    let mut best_goal = None;
    let mut best_dist = 0.0_f32;
    let mut route_probe = AasPredictRoute::default();
    for raw in 1..world.num_areas() {
        let Ok(raw_i32) = i32::try_from(raw) else {
            continue;
        };
        let Some(candidate_id) = world.area_id(raw_i32) else {
            continue;
        };
        if candidate_id == start_id
            || !world.area_grounded(candidate_id)
            || world.area_reachability_count(candidate_id) == 0
        {
            continue;
        }
        let travel_time = routing.area_travel_time_to_goal_area(
            start_id,
            start_origin,
            candidate_id,
            TFL_DEFAULT,
        );
        if travel_time == 0
            || !routing.predict_route(
                &mut route_probe,
                start_id,
                start_origin,
                candidate_id,
                TFL_DEFAULT,
                18,
                0,
                RSE_NONE,
                0,
                0,
                0,
            )
        {
            continue;
        }
        let Some(info) = world.area_info(candidate_id) else {
            continue;
        };
        let delta = vector_subtract(&info.center, &start_origin);
        let dist = vector_length(&delta);
        if dist > best_dist {
            best_dist = dist;
            best_goal = Some((candidate_id, info.center));
        }
    }
    let (goal_id, goal_origin) = best_goal?;
    Some(Q3dm1RouteEndpoints {
        start_id,
        start_origin,
        goal_id,
        goal_origin,
        dist: best_dist,
    })
}

#[test]
fn q3dm1_real_asset_move_to_goal_view_target_and_predict_visible() {
    let basedir = Path::new(Q3A_BASEQ3_DIR);
    if !basedir.exists() {
        eprintln!("skipping q3dm1 real-asset ai_move test: {Q3A_BASEQ3_DIR} missing");
        return;
    }

    let paks = PakSet::open(basedir).expect("open baseq3 PK3 archives");
    let world = AasWorld::load_map_from_pak(&paks, "q3dm1", MapChecksumMode::VerifyAgainstBsp)
        .expect("load maps/q3dm1.aas verified against maps/q3dm1.bsp");
    let mut routing = AasRouting::new(&world);

    let Q3dm1RouteEndpoints {
        start_id,
        start_origin,
        goal_id,
        goal_origin,
        dist,
    } = find_q3dm1_start_and_distant_goal(&world, &mut routing)
        .expect("q3dm1 must have a grounded start and distant reachable goal within 18 hops");
    assert!(
        dist > 200.0,
        "selected distant q3dm1 goal should be > 200 units away (dist={dist})"
    );

    let mut ai = BotMoveAi::new();
    ai.set_time(1.0);
    let h = ai.alloc_move_state().expect("allocate move state");
    ai.init_move_state(h, &default_init(start_origin, MFL_ONGROUND))
        .expect("init_move_state on q3dm1");

    let resolved_area = ai
        .reachability_area(&world, start_origin, 0)
        .expect("reachability_area resolves start_origin");
    assert!(
        world.area_reachability_count(resolved_area) > 0,
        "resolved q3dm1 area must have reachabilities"
    );

    let goal = MoveGoal {
        origin: goal_origin,
        area_num: goal_id.as_i32(),
        mins: [-15.0, -15.0, -24.0],
        maxs: [15.0, 15.0, 32.0],
        entity_num: 0,
        flags: 0,
    };

    let result = ai.move_to_goal(h, &world, &mut routing, Some(&goal), TFL_DEFAULT);
    assert!(
        !result.failure && result.travel_type != 0,
        "move_to_goal on q3dm1 succeeds with non-zero travel_type"
    );
    assert_unit_vec3(result.move_dir, "q3dm1 move_to_goal move_dir");
    assert!(
        !result.actions.events.is_empty(),
        "move_to_goal emits elementary action"
    );

    let (visible_pos, view_target) = (
        ai.predict_visible_position(
            &world,
            &mut routing,
            start_origin,
            start_id.as_i32(),
            &goal,
            TFL_DEFAULT,
        )
        .expect("predict_visible_position returns waypoint on q3dm1"),
        ai.movement_view_target(h, &world, &mut routing, &goal, TFL_DEFAULT, 200.0)
            .expect("movement_view_target finds lookahead target on q3dm1"),
    );
    assert!(
        view_target.iter().all(|c| c.is_finite()) && visible_pos.iter().all(|c| c.is_finite()),
        "q3dm1 view_target ({view_target:?}) and visible_pos ({visible_pos:?}) must be finite"
    );

    if let Ok(Some(bsp_bytes)) = paks.read_file("maps/q3dm1.bsp") {
        let clip_map = ClipMap::load(&bsp_bytes).expect("parse maps/q3dm1.bsp");
        ai.set_brush_model_types_from_entity_string(&clip_map.entity_string);
        let env = ClipMapMoveEnv::new(&clip_map);
        let result_bsp =
            ai.move_to_goal_with_env(h, &world, &mut routing, &env, Some(&goal), TFL_DEFAULT);
        assert!(!result_bsp.failure, "q3dm1 ClipMap move_to_goal succeeds");
        assert_unit_vec3(result_bsp.move_dir, "q3dm1 ClipMap move_dir");

        let vis_bsp = ai
            .predict_visible_position_with_env(
                &world,
                &mut routing,
                &env,
                start_origin,
                start_id.as_i32(),
                &goal,
                TFL_DEFAULT,
            )
            .expect("q3dm1 ClipMap predict_visible_position returns waypoint");
        assert!(
            vis_bsp.iter().all(|c| c.is_finite()),
            "q3dm1 ClipMap visible_pos must be finite: {vis_bsp:?}"
        );
    }

    if let Some(dir_actions) = ai.move_in_direction(h, &world, result.move_dir, 300.0, MOVE_WALK) {
        assert!(
            dir_actions.move_dir.iter().all(|c| c.is_finite()),
            "move_in_direction move_dir must be finite"
        );
    }
}
