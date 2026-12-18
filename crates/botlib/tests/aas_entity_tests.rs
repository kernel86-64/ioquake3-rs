use std::path::Path;

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_entity::{
    AasEntityManager, BotEntityState, BspEntData, ENTITYNUM_WORLD, ET_GENERAL, ET_ITEM, ET_MOVER,
    ET_PLAYER, EntityError, SOLID_BBOX, SOLID_BSP, SOLID_NOT, SOLID_TRIGGER,
    best_reachable_link_area,
};
use ioq3_botlib::aas_file::AAS_VERSION;
use ioq3_botlib::aas_world::{
    AREA_GROUNDED, AREA_LIQUID, AasWorld, AreaId, MapChecksumMode, PRESENCE_CROUCH, PRESENCE_NORMAL,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{vector_add, vector_subtract};

/// Build a synthetic 4-area AAS world:
/// - Node 1 (`z = 0`): `z > 0` -> Node 2, `z <= 0` -> solid leaf `0`
/// - Node 2 (`x = 0`): `x > 0` -> Node 3, `x <= 0` -> Node 4
/// - Node 3 (`y = 0`): `y > 0` -> Area 1 (`AREA_GROUNDED`), `y <= 0` -> Area 2 (air)
/// - Node 4 (`z = 20`): `z > 20` -> Area 3 (air), `z <= 20` -> Area 4 (`AREA_LIQUID`)
#[expect(
    clippy::too_many_lines,
    reason = "constructs a complete 4-area synthetic AasWorld covering grounded, liquid, and air areas"
)]
fn synthetic_four_area_world() -> AasWorld {
    let data = AasData {
        version: AAS_VERSION,
        bsp_checksum: 0,
        bboxes: vec![AasBBox::default()],
        vertices: vec![[0.0, 0.0, 0.0]],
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
            AasPlane {
                normal: [0.0, 0.0, 1.0],
                dist: 20.0,
                plane_type: 2,
            },
        ],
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
                mins: [0.0, 0.0, 0.0],
                maxs: [200.0, 200.0, 200.0],
                center: [100.0, 100.0, 50.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 0,
                first_face: 0,
                mins: [0.0, -200.0, 0.0],
                maxs: [200.0, 0.0, 200.0],
                center: [100.0, -100.0, 50.0],
            },
            AasArea {
                area_num: 3,
                num_faces: 0,
                first_face: 0,
                mins: [-200.0, -200.0, 20.0],
                maxs: [0.0, 200.0, 200.0],
                center: [-100.0, 0.0, 60.0],
            },
            AasArea {
                area_num: 4,
                num_faces: 0,
                first_face: 0,
                mins: [-200.0, -200.0, 0.0],
                maxs: [0.0, 200.0, 20.0],
                center: [-100.0, 0.0, 10.0],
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
                area_flags: 0,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 1,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
            AasAreaSettings {
                contents: 0,
                area_flags: 0,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 2,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_LIQUID,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 3,
                num_reachable_areas: 0,
                first_reachable_area: 0,
            },
        ],
        reachability: vec![AasReachability::default()],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: 0,
                children: [2, 0],
            },
            AasNode {
                plane_num: 1,
                children: [3, 4],
            },
            AasNode {
                plane_num: 2,
                children: [-1, -2],
            },
            AasNode {
                plane_num: 3,
                children: [-3, -4],
            },
        ],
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
        .unwrap_or_else(|err| panic!("synthetic 4-area world must validate: {err}"))
}

/// Assert the bidirectional link invariant between `entity_areas` and
/// `entities_in_area` with zero duplicates on either side.
fn assert_bidirectional_invariants(mgr: &AasEntityManager, num_areas: usize) {
    for ent_num in 0..mgr.max_entities() {
        let areas = mgr.entity_areas(ent_num);
        for (i, &area) in areas.iter().enumerate() {
            assert!(
                !areas[i + 1..].contains(&area),
                "duplicate area {area} in entity_areas({ent_num})"
            );
            let area_ents = mgr.entities_in_area(area);
            assert!(
                area_ents.contains(&ent_num),
                "entity {ent_num} lists area {area}, but entities_in_area({area}) is {area_ents:?}"
            );
        }
    }
    for area_idx in 1..num_areas {
        let Some(area) = AreaId::from_usize(area_idx) else {
            panic!("positive area index {area_idx} must construct AreaId");
        };
        let area_ents = mgr.entities_in_area(area);
        for (i, &ent_num) in area_ents.iter().enumerate() {
            assert!(
                !area_ents[i + 1..].contains(&ent_num),
                "duplicate entity {ent_num} in entities_in_area({area})"
            );
            let ent_areas = mgr.entity_areas(ent_num);
            assert!(
                ent_areas.contains(&area),
                "area {area} lists entity {ent_num}, but entity_areas({ent_num}) is {ent_areas:?}"
            );
        }
    }
}

#[test]
fn initial_state_and_out_of_range_queries() {
    let world = synthetic_four_area_world();
    let mut mgr = AasEntityManager::new(16, world.num_areas());

    assert_eq!(mgr.max_entities(), 16, "max_entities matches constructor");
    assert_eq!(
        mgr.num_areas(),
        world.num_areas(),
        "num_areas matches constructor"
    );
    assert_eq!(
        mgr.next_entity(0),
        None,
        "no valid entities initially exist"
    );

    for i in 0..16 {
        let info = mgr.entity_info(i).expect("in-range entity has info");
        assert!(!info.valid, "entity {i} starts invalid");
        assert_eq!(info.number, i, "entity {i} starts with number == index");
        assert!(mgr.entity_areas(i).is_empty(), "entity {i} starts unlinked");
    }

    // Out-of-range queries must return None / 0 / empty slice without panicking.
    assert_eq!(mgr.entity_info(16), None, "oob entity_info is None");
    assert_eq!(mgr.entity_origin(16), None, "oob entity_origin is None");
    assert_eq!(mgr.entity_model_index(16), 0, "oob entity_model_index is 0");
    assert_eq!(mgr.entity_type(16), 0, "oob entity_type is 0");
    assert_eq!(mgr.entity_model_num(16), 0, "oob entity_model_num is 0");
    assert_eq!(mgr.entity_size(16), None, "oob entity_size is None");
    assert_eq!(mgr.entity_bsp_data(16), None, "oob entity_bsp_data is None");
    assert!(
        mgr.entity_areas(16).is_empty(),
        "oob entity_areas is empty slice"
    );
    let oob_area = AreaId::new(999).expect("valid positive AreaId");
    assert!(
        mgr.entities_in_area(oob_area).is_empty(),
        "oob area has empty entity slice"
    );

    let err = mgr
        .update_entity(&world, 16, &BotEntityState::default(), 1.0)
        .expect_err("out-of-range update must fail");
    assert_eq!(
        err,
        EntityError::InvalidEntityNumber {
            ent_num: 16,
            max_entities: 16
        },
        "error variant carries exact index and capacity"
    );
    assert!(
        err.to_string().contains("16"),
        "Display output mentions invalid entity index"
    );
    let err_ref: &dyn std::error::Error = &err;
    assert!(
        err_ref.source().is_none(),
        "InvalidEntityNumber has no inner source error"
    );

    assert!(
        mgr.link_entity_client_bbox(
            &world,
            16,
            [10.0, 10.0, 10.0],
            [20.0, 20.0, 20.0],
            PRESENCE_NORMAL
        )
        .is_empty(),
        "oob link_entity_client_bbox returns empty vec"
    );
    assert!(
        mgr.aas_link_entity(&world, 16, [10.0, 10.0, 10.0], [20.0, 20.0, 20.0])
            .is_empty(),
        "oob aas_link_entity returns empty vec"
    );
    mgr.unlink_entity(16);
}

fn full_player_state() -> BotEntityState {
    BotEntityState {
        entity_type: ET_PLAYER,
        flags: 0x1234,
        origin: [80.0, 80.0, 50.0],
        angles: [10.0, 20.0, 30.0],
        old_origin: [75.0, 80.0, 50.0],
        mins: [-15.0, -15.0, -24.0],
        maxs: [15.0, 15.0, 32.0],
        ground_ent: 1022,
        solid: SOLID_BBOX,
        model_index: 7,
        model_index2: 11,
        frame: 3,
        event: 5,
        event_parm: 9,
        powerups: 0x0F,
        weapon: 4,
        legs_anim: 12,
        torso_anim: 18,
    }
}

#[test]
fn update_entity_copies_all_fields_and_accessors_match() {
    let world = synthetic_four_area_world();
    let mut mgr = AasEntityManager::new(32, world.num_areas());

    let first_state = full_player_state();
    mgr.update_entity(&world, 5, &first_state, 2.5)
        .expect("first update succeeds");

    let info = mgr.entity_info(5).expect("entity 5 info");
    assert!(info.valid, "entity 5 becomes valid");
    assert_eq!(info.number, 5, "number set to ent_num");
    assert_eq!(info.entity_type, ET_PLAYER, "entity_type copied");
    assert_eq!(info.flags, 0x1234, "flags copied");
    assert!((info.ltime - 2.5).abs() < 1e-6, "ltime set to aas_time");
    assert!(
        (info.update_time - 2.5).abs() < 1e-6,
        "first update_time equals aas_time - 0"
    );
    assert_eq!(info.origin, [80.0, 80.0, 50.0], "origin updated");
    assert_eq!(info.angles, [10.0, 20.0, 30.0], "angles updated");
    assert_eq!(info.old_origin, [75.0, 80.0, 50.0], "old_origin copied");
    assert_eq!(
        info.last_vis_origin,
        [0.0, 0.0, 0.0],
        "last_vis_origin captures prior origin"
    );
    assert_eq!(info.mins, [-15.0, -15.0, -24.0], "mins copied");
    assert_eq!(info.maxs, [15.0, 15.0, 32.0], "maxs copied");
    assert_eq!(info.ground_ent, 1022, "ground_ent copied");
    assert_eq!(info.solid, SOLID_BBOX, "solid copied");
    assert_eq!(info.model_index, 7, "model_index copied");
    assert_eq!(info.model_index2, 11, "model_index2 copied");
    assert_eq!(info.frame, 3, "frame copied");
    assert_eq!(info.event, 5, "event copied");
    assert_eq!(info.event_parm, 9, "event_parm copied");
    assert_eq!(info.powerups, 0x0F, "powerups copied");
    assert_eq!(info.weapon, 4, "weapon copied");
    assert_eq!(info.legs_anim, 12, "legs_anim copied");
    assert_eq!(info.torso_anim, 18, "torso_anim copied");

    assert_eq!(
        mgr.entity_origin(5),
        Some([80.0, 80.0, 50.0]),
        "entity_origin matches"
    );
    assert_eq!(mgr.entity_model_index(5), 7, "entity_model_index matches");
    assert_eq!(mgr.entity_model_num(5), 7, "entity_model_num matches");
    assert_eq!(mgr.entity_type(5), ET_PLAYER, "entity_type matches");
    assert_eq!(
        mgr.entity_size(5),
        Some(([-15.0, -15.0, -24.0], [15.0, 15.0, 32.0])),
        "entity_size matches"
    );
    assert_eq!(
        mgr.entity_bsp_data(5),
        Some(BspEntData {
            origin: [80.0, 80.0, 50.0],
            angles: [10.0, 20.0, 30.0],
            abs_mins: [65.0, 65.0, 26.0],
            abs_maxs: [95.0, 95.0, 82.0],
            solid: SOLID_BBOX,
            model_num: 6,
        }),
        "entity_bsp_data computes abs bounds and model_index - 1"
    );
}

#[test]
fn update_entity_tracks_update_time_and_last_vis_origin_across_frames() {
    let world = synthetic_four_area_world();
    let mut mgr = AasEntityManager::new(32, world.num_areas());

    let first_state = full_player_state();
    mgr.update_entity(&world, 5, &first_state, 2.5)
        .expect("first update succeeds");

    let second_state = BotEntityState {
        origin: [90.0, 85.0, 50.0],
        old_origin: [80.0, 80.0, 50.0],
        weapon: 6,
        frame: 4,
        ..first_state
    };
    mgr.update_entity(&world, 5, &second_state, 2.75)
        .expect("second update succeeds");

    let info2 = mgr.entity_info(5).expect("entity 5 info after move");
    assert!(
        (info2.ltime - 2.75).abs() < 1e-6,
        "ltime advances to new timestamp"
    );
    assert!(
        (info2.update_time - 0.25).abs() < 1e-6,
        "update_time equals delta since previous update"
    );
    assert_eq!(
        info2.last_vis_origin,
        [80.0, 80.0, 50.0],
        "last_vis_origin records previous frame origin"
    );
    assert_eq!(info2.origin, [90.0, 85.0, 50.0], "origin moves");
    assert_eq!(info2.weapon, 6, "weapon updated");
    assert_eq!(info2.frame, 4, "frame updated");
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn update_entity_solid_bbox_relinks_on_move_and_resize() {
    let world = synthetic_four_area_world();
    let a1 = world.area_id(1).expect("area 1");
    let a2 = world.area_id(2).expect("area 2");
    let mut mgr = AasEntityManager::new(16, world.num_areas());

    let mut bbox_state = BotEntityState {
        entity_type: ET_PLAYER,
        solid: SOLID_BBOX,
        origin: [100.0, 100.0, 60.0],
        mins: [-10.0, -10.0, -10.0],
        maxs: [10.0, 10.0, 10.0],
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 1, &bbox_state, 1.0)
        .expect("bbox initial update");
    assert_eq!(
        mgr.entity_areas(1),
        &[a1],
        "entity 1 links solely into Area 1"
    );
    assert_eq!(mgr.entities_in_area(a1), &[1], "Area 1 contains entity 1");

    // Move across y=0 into Area 2.
    bbox_state.origin = [100.0, -100.0, 60.0];
    mgr.update_entity(&world, 1, &bbox_state, 2.0)
        .expect("bbox moved update");
    assert_eq!(
        mgr.entity_areas(1),
        &[a2],
        "entity 1 relinks into Area 2 after moving"
    );
    assert!(
        mgr.entities_in_area(a1).is_empty(),
        "entity 1 unlinked from Area 1 after moving"
    );
    assert_eq!(mgr.entities_in_area(a2), &[1], "Area 2 contains entity 1");

    // Resize mins/maxs while stationary so the box reaches across y=0 into Area 1 too.
    bbox_state.maxs = [10.0, 120.0, 10.0];
    mgr.update_entity(&world, 1, &bbox_state, 3.0)
        .expect("bbox resized update");
    assert_eq!(
        mgr.entity_areas(1).len(),
        2,
        "resizing SOLID_BBOX triggers relink into both areas"
    );
    assert!(
        mgr.entity_areas(1).contains(&a1) && mgr.entity_areas(1).contains(&a2),
        "resized entity 1 spans Area 1 and Area 2"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn update_entity_solid_bsp_and_non_bbox_solids() {
    let world = synthetic_four_area_world();
    let a1 = world.area_id(1).expect("area 1");
    let a2 = world.area_id(2).expect("area 2");
    let mut mgr = AasEntityManager::new(16, world.num_areas());

    // SOLID_BSP: rotation triggers relink and queries custom BSP model bounds.
    let mut bsp_state = BotEntityState {
        entity_type: ET_MOVER,
        solid: SOLID_BSP,
        model_index: 3,
        origin: [100.0, 40.0, 60.0],
        angles: [0.0, 0.0, 0.0],
        mins: [-10.0, -10.0, -10.0],
        maxs: [10.0, 10.0, 10.0],
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 2, &bsp_state, 1.0)
        .expect("bsp initial update");
    assert_eq!(
        mgr.entity_areas(2),
        &[a1],
        "unrotated SOLID_BSP entity starts solely in Area 1"
    );

    bsp_state.angles = [0.0, 45.0, 0.0];
    mgr.update_entity_with_bsp_bounds(&world, 2, &bsp_state, 2.0, |model, angles| {
        assert_eq!(model, 3, "callback receives entity model_index");
        assert_eq!(angles, [0.0, 45.0, 0.0], "callback receives updated angles");
        ([-50.0, -50.0, -50.0], [50.0, 50.0, 50.0])
    })
    .expect("bsp rotated update");
    assert!(
        mgr.entity_areas(2).contains(&a1) && mgr.entity_areas(2).contains(&a2),
        "rotated SOLID_BSP relinks into both Area 1 and Area 2"
    );
    assert_eq!(
        mgr.entity_size(2),
        Some(([-50.0, -50.0, -50.0], [50.0, 50.0, 50.0])),
        "SOLID_BSP stores bounds returned by bsp_model_bounds"
    );

    // SOLID_TRIGGER and SOLID_NOT preserve C behavior: mins/maxs/angles unchanged,
    // initial link and origin moves still relink.
    let trigger_state = BotEntityState {
        entity_type: ET_GENERAL,
        solid: SOLID_TRIGGER,
        origin: [100.0, 100.0, 60.0],
        angles: [1.0, 2.0, 3.0],
        mins: [-32.0, -32.0, -32.0],
        maxs: [32.0, 32.0, 32.0],
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 3, &trigger_state, 1.0)
        .expect("SOLID_TRIGGER update");
    assert_eq!(
        mgr.entity_size(3),
        Some(([0.0, 0.0, 0.0], [0.0, 0.0, 0.0])),
        "SOLID_TRIGGER leaves mins/maxs unchanged like C AAS_UpdateEntity"
    );
    assert_eq!(
        mgr.entity_areas(3),
        &[a1],
        "SOLID_TRIGGER still links using origin + client bbox"
    );

    let not_state = BotEntityState {
        solid: SOLID_NOT,
        origin: [100.0, -100.0, 60.0],
        ..trigger_state
    };
    mgr.update_entity(&world, 3, &not_state, 2.0)
        .expect("SOLID_NOT moved update");
    assert_eq!(
        mgr.entity_areas(3),
        &[a2],
        "SOLID_NOT relinks when origin moves"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn entitynum_world_updates_info_without_linking_into_areas() {
    let world = synthetic_four_area_world();
    let a1 = world.area_id(1).expect("area 1");
    let mut mgr = AasEntityManager::new(1024, world.num_areas());

    let world_state = BotEntityState {
        entity_type: ET_GENERAL,
        solid: SOLID_BSP,
        origin: [100.0, 100.0, 60.0],
        mins: [-10.0, -10.0, -10.0],
        maxs: [10.0, 10.0, 10.0],
        model_index: 1,
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, ENTITYNUM_WORLD, &world_state, 1.0)
        .expect("updating ENTITYNUM_WORLD succeeds");

    let info = mgr
        .entity_info(ENTITYNUM_WORLD)
        .expect("ENTITYNUM_WORLD has info");
    assert!(info.valid, "ENTITYNUM_WORLD becomes valid");
    assert_eq!(
        info.origin,
        [100.0, 100.0, 60.0],
        "ENTITYNUM_WORLD origin is stored"
    );
    assert!(
        mgr.entity_areas(ENTITYNUM_WORLD).is_empty(),
        "ENTITYNUM_WORLD must never be linked into AAS areas"
    );
    assert!(
        mgr.entities_in_area(a1).is_empty(),
        "Area 1 must not list ENTITYNUM_WORLD"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn presence_bbox_expansion_and_area_ordering() {
    let world = synthetic_four_area_world();
    let a3 = world.area_id(3).expect("area 3");
    let a4 = world.area_id(4).expect("area 4");

    // Start with num_areas = 0 to also verify safe dynamic growth of area buckets.
    let mut mgr = AasEntityManager::new(8, 0);

    // Point box at (-100, 0, 40) sits inside Area 3 (z > 20), 20 units above Area 4 (z <= 20):
    // - Unexpanded aas_link_entity: [40, 40] -> only Area 3.
    // - PRESENCE_CROUCH (mins.z=-24, maxs.z=8): z expanded to [40 - 8, 40 + 24] = [32, 64] -> only Area 3.
    // - PRESENCE_NORMAL (mins.z=-24, maxs.z=32): z expanded to [40 - 32, 40 + 24] = [8, 64] -> Area 3 & Area 4!
    let pt = [-100.0, 0.0, 40.0];

    let unexpanded = mgr.aas_link_entity(&world, 1, pt, pt);
    assert_eq!(unexpanded, vec![a3], "unexpanded box lies only in Area 3");

    let crouch = mgr.link_entity_client_bbox(&world, 2, pt, pt, PRESENCE_CROUCH);
    assert_eq!(
        crouch,
        vec![a3],
        "PRESENCE_CROUCH expansion (-8 bottom) stays above z=20"
    );

    let normal = mgr.link_entity_client_bbox(&world, 3, pt, pt, PRESENCE_NORMAL);
    let (n_mins, n_maxs) =
        AasWorld::presence_type_bounding_box(PRESENCE_NORMAL).expect("normal bbox");
    let expected = world.bbox_areas(
        vector_subtract(&pt, &n_maxs),
        vector_subtract(&pt, &n_mins),
        usize::MAX,
    );
    assert_eq!(
        normal, expected,
        "link_entity_client_bbox matches AasWorld::bbox_areas exact order"
    );
    assert_eq!(
        normal.len(),
        2,
        "PRESENCE_NORMAL expansion (-32 bottom) crosses z=20 into Area 4"
    );
    assert!(
        normal.contains(&a3) && normal.contains(&a4),
        "PRESENCE_NORMAL covers both Area 3 and Area 4"
    );

    // Re-linking entity 3 in solid space (z < -100) clears its old links.
    let solid = mgr.link_entity_client_bbox(
        &world,
        3,
        [-100.0, 0.0, -200.0],
        [-100.0, 0.0, -150.0],
        PRESENCE_NORMAL,
    );
    assert!(solid.is_empty(), "solid space yields empty area list");
    assert!(
        mgr.entity_areas(3).is_empty(),
        "entity 3 areas cleared after linking into solid"
    );
    assert!(
        mgr.entities_in_area(a4).is_empty(),
        "Area 4 no longer lists entity 3"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn multi_entity_shared_areas_and_unlink_idempotence() {
    let world = synthetic_four_area_world();
    let a1 = world.area_id(1).expect("area 1");
    let mut mgr = AasEntityManager::new(16, world.num_areas());

    let state = BotEntityState {
        solid: SOLID_BBOX,
        origin: [100.0, 100.0, 60.0],
        mins: [-10.0, -10.0, -10.0],
        maxs: [10.0, 10.0, 10.0],
        ..BotEntityState::default()
    };
    for ent_num in [1, 2, 3] {
        mgr.update_entity(&world, ent_num, &state, 1.0)
            .expect("update shared-area entity");
    }
    assert_eq!(
        mgr.entities_in_area(a1),
        &[1, 2, 3],
        "all three entities share Area 1"
    );

    mgr.unlink_entity(2);
    mgr.unlink_entity(2); // idempotent second call
    assert!(mgr.entity_areas(2).is_empty(), "entity 2 is unlinked");
    assert_eq!(
        mgr.entities_in_area(a1),
        &[1, 3],
        "unlinking entity 2 leaves entities 1 and 3 intact"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn frame_lifecycle_invalidate_unlink_invalid_and_relink() {
    let world = synthetic_four_area_world();
    let a1 = world.area_id(1).expect("area 1");
    let a2 = world.area_id(2).expect("area 2");
    let mut mgr = AasEntityManager::new(16, world.num_areas());

    let s1 = BotEntityState {
        solid: SOLID_BBOX,
        origin: [100.0, 100.0, 60.0],
        mins: [-8.0, -8.0, -8.0],
        maxs: [8.0, 8.0, 8.0],
        ..BotEntityState::default()
    };
    let s2 = BotEntityState {
        origin: [100.0, -100.0, 60.0],
        ..s1
    };
    let s3 = BotEntityState {
        origin: [120.0, 120.0, 60.0],
        ..s1
    };

    // Frame 1: all three entities updated.
    mgr.update_entity(&world, 1, &s1, 1.0).expect("f1 e1");
    mgr.update_entity(&world, 2, &s2, 1.0).expect("f1 e2");
    mgr.update_entity(&world, 3, &s3, 1.0).expect("f1 e3");

    // Frame 2: invalidate all, update only 1 and 3, then unlink invalid (removes 2).
    mgr.invalidate_entities();
    assert_eq!(
        mgr.next_entity(0),
        None,
        "all entities invalid immediately after invalidate_entities"
    );
    // Links remain intact until unlink_invalid_entities is called (matching C).
    assert_eq!(
        mgr.entity_areas(2),
        &[a2],
        "invalidate_entities alone does not unlink areas"
    );

    mgr.update_entity(&world, 1, &s1, 2.0).expect("f2 e1");
    mgr.update_entity(&world, 3, &s3, 2.0).expect("f2 e3");
    mgr.unlink_invalid_entities();

    assert!(
        mgr.entity_areas(2).is_empty(),
        "stale entity 2 unlinked by unlink_invalid_entities"
    );
    assert!(
        mgr.entities_in_area(a2).is_empty(),
        "Area 2 cleared after entity 2 unlinked"
    );
    assert_eq!(
        mgr.entities_in_area(a1),
        &[1, 3],
        "valid entities 1 and 3 remain linked in Area 1"
    );
    assert_eq!(mgr.next_entity(0), Some(1), "first valid entity is 1");
    assert_eq!(mgr.next_entity(1), Some(3), "second valid entity is 3");
    assert_eq!(mgr.next_entity(3), None, "no valid entity after 3");

    // Frame 3: entity 2 reappears at the EXACT SAME origin/mins/maxs; must relink!
    mgr.update_entity(&world, 2, &s2, 3.0).expect("f3 e2");
    assert_eq!(
        mgr.entity_areas(2),
        &[a2],
        "reappearing entity 2 relinks even at identical origin"
    );
    assert_eq!(
        mgr.entities_in_area(a2),
        &[2],
        "Area 2 lists re-linked entity 2"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn reset_entity_links_clears_both_directions_and_allows_relink() {
    let world = synthetic_four_area_world();
    let a1 = world.area_id(1).expect("area 1");
    let mut mgr = AasEntityManager::new(16, world.num_areas());

    let state = BotEntityState {
        solid: SOLID_BBOX,
        origin: [100.0, 100.0, 60.0],
        mins: [-8.0, -8.0, -8.0],
        maxs: [8.0, 8.0, 8.0],
        model_index: 42,
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 1, &state, 1.0).expect("link e1");
    mgr.update_entity(&world, 2, &state, 1.0).expect("link e2");

    mgr.reset_entity_links();
    assert!(mgr.entity_areas(1).is_empty(), "e1 areas cleared on reset");
    assert!(mgr.entity_areas(2).is_empty(), "e2 areas cleared on reset");
    assert!(
        mgr.entities_in_area(a1).is_empty(),
        "Area 1 bucket cleared on reset"
    );
    assert_eq!(
        mgr.entity_model_index(1),
        42,
        "reset_entity_links preserves entity info fields"
    );

    // Updating entity 1 at the exact same coordinates after reset must relink it.
    mgr.update_entity(&world, 1, &state, 2.0)
        .expect("relink e1 after reset");
    assert_eq!(
        mgr.entity_areas(1),
        &[a1],
        "e1 relinks into Area 1 after reset"
    );
    assert_eq!(
        mgr.entities_in_area(a1),
        &[1],
        "Area 1 lists e1 after reset and update"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn next_entity_traverses_valid_entities_and_handles_boundaries() {
    let world = synthetic_four_area_world();
    let mut mgr = AasEntityManager::new(10, world.num_areas());
    let state = BotEntityState::default();

    // Update entities 0, 1, 4, 9 (entity 0 is skipped by next_entity(0), matching C).
    for ent_num in [0, 1, 4, 9] {
        mgr.update_entity(&world, ent_num, &state, 1.0)
            .expect("update valid entity");
    }

    let mut visited = Vec::new();
    let mut cur = 0_usize;
    while let Some(next) = mgr.next_entity(cur) {
        visited.push(next);
        cur = next;
    }
    assert_eq!(
        visited,
        vec![1, 4, 9],
        "next_entity(0) traverses all valid entities with index > 0 in order"
    );
    assert_eq!(
        mgr.next_entity(9),
        None,
        "next_entity at last slot returns None"
    );
    assert_eq!(
        mgr.next_entity(100),
        None,
        "next_entity past end returns None"
    );
    assert_eq!(
        mgr.next_entity(usize::MAX),
        None,
        "next_entity at usize::MAX returns None without overflow"
    );
}

#[test]
fn mover_origin_and_nearest_entity_queries() {
    let world = synthetic_four_area_world();
    let mut mgr = AasEntityManager::new(16, world.num_areas());

    // Non-mover with model_index 5 should be ignored by origin_of_mover_with_model_num.
    let item_state = BotEntityState {
        entity_type: ET_ITEM,
        solid: SOLID_BBOX,
        model_index: 5,
        origin: [10.0, 10.0, 50.0],
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 1, &item_state, 1.0)
        .expect("update item");
    assert_eq!(
        mgr.origin_of_mover_with_model_num(5),
        None,
        "non-mover entity with matching model_index is ignored"
    );

    let mover_state = BotEntityState {
        entity_type: ET_MOVER,
        solid: SOLID_BSP,
        model_index: 5,
        origin: [120.0, 45.0, 64.0],
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 4, &mover_state, 1.0)
        .expect("update mover");
    let second_mover = BotEntityState {
        origin: [300.0, 300.0, 64.0],
        ..mover_state
    };
    mgr.update_entity(&world, 8, &second_mover, 1.0)
        .expect("update second mover");

    assert_eq!(
        mgr.origin_of_mover_with_model_num(5),
        Some([120.0, 45.0, 64.0]),
        "returns origin of first ET_MOVER matching model_num"
    );
    assert_eq!(
        mgr.origin_of_mover_with_model_num(99),
        None,
        "missing mover model_num returns None"
    );

    // Nearest entity checks model_index, |dx| < 40, |dy| < 40, and smallest 3D distance.
    let near_a = BotEntityState {
        entity_type: ET_ITEM,
        model_index: 9,
        origin: [100.0, 100.0, 50.0],
        ..BotEntityState::default()
    };
    let near_b = BotEntityState {
        origin: [105.0, 100.0, 50.0],
        ..near_a
    };
    let far_x = BotEntityState {
        origin: [145.0, 100.0, 50.0], // |dx| = 45 >= 40
        ..near_a
    };
    mgr.update_entity(&world, 2, &near_a, 1.0)
        .expect("update near_a");
    mgr.update_entity(&world, 3, &near_b, 1.0)
        .expect("update near_b");
    mgr.update_entity(&world, 6, &far_x, 1.0)
        .expect("update far_x");

    assert_eq!(
        mgr.nearest_entity([104.0, 100.0, 50.0], 9),
        Some(3),
        "selects closest entity within XY window"
    );
    assert_eq!(
        mgr.nearest_entity([144.0, 100.0, 50.0], 9),
        Some(6),
        "entity 6 is within 40 units of [144, 100, 50]"
    );
    assert_eq!(
        mgr.nearest_entity([500.0, 500.0, 50.0], 9),
        None,
        "entities outside 40-unit XY window are excluded"
    );
}

#[test]
fn best_reachable_link_area_and_best_reachable_entity_area_priority() {
    let world = synthetic_four_area_world();
    let grounded = world.area_id(1).expect("area 1 grounded");
    let air_a = world.area_id(2).expect("area 2 air");
    let air_b = world.area_id(3).expect("area 3 air");
    let swim = world.area_id(4).expect("area 4 liquid/swim");

    let cases: &[(&[AreaId], Option<AreaId>, &str)] = &[
        (&[], None, "empty slice returns None"),
        (
            &[air_a, grounded],
            Some(grounded),
            "prefers grounded area over air area",
        ),
        (
            &[air_b, swim],
            Some(swim),
            "prefers swim area over air area",
        ),
        (
            &[air_a, swim, grounded],
            Some(swim),
            "returns first grounded-or-swim area in slice order (swim first)",
        ),
        (
            &[air_a, grounded, swim],
            Some(grounded),
            "returns first grounded-or-swim area in slice order (grounded first)",
        ),
        (
            &[air_a, air_b],
            Some(air_a),
            "falls back to first non-zero area when none are grounded or swim",
        ),
    ];

    for &(input, expected, desc) in cases {
        assert_eq!(
            AasEntityManager::best_reachable_link_area(&world, input),
            expected,
            "associated fn: {desc} (input: {input:?})"
        );
        assert_eq!(
            best_reachable_link_area(&world, input),
            expected,
            "free fn: {desc} (input: {input:?})"
        );
    }

    // Verify best_reachable_entity_area on a linked entity straddling air (Area 3) and swim (Area 4).
    let mut mgr = AasEntityManager::new(8, world.num_areas());
    let linked = mgr.link_entity_client_bbox(
        &world,
        1,
        [-100.0, 0.0, 40.0],
        [-100.0, 0.0, 40.0],
        PRESENCE_NORMAL,
    );
    assert!(
        linked.contains(&air_b) && linked.contains(&swim),
        "entity 1 spans both air Area 3 and liquid Area 4"
    );
    assert_eq!(
        mgr.best_reachable_entity_area(&world, 1),
        Some(swim),
        "best_reachable_entity_area picks liquid/swim Area 4 over air Area 3"
    );
    assert_eq!(
        mgr.best_reachable_entity_area(&world, 2),
        None,
        "unlinked entity has no best reachable area"
    );
}

struct Q3Dm1Fixture {
    world: AasWorld,
    grounded_areas: Vec<(AreaId, [f32; 3])>,
}

fn load_q3dm1_if_available() -> Option<Q3Dm1Fixture> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        eprintln!("skipping q3dm1 test: {DEFAULT_BASEDIR} missing");
        return None;
    }
    let paks = PakSet::open(basedir)
        .unwrap_or_else(|err| panic!("open baseq3 pak archives failed: {err}"));
    let world = AasWorld::load_map_from_pak(&paks, "q3dm1", MapChecksumMode::VerifyAgainstBsp)
        .unwrap_or_else(|err| panic!("load maps/q3dm1.aas failed: {err}"));

    let mut grounded_areas = Vec::new();
    for raw in 1..world.num_areas() {
        let Some(area) = AreaId::from_usize(raw) else {
            continue;
        };
        if !world.area_grounded(area) {
            continue;
        }
        let Some(info) = world.area_info(area) else {
            continue;
        };
        if world.point_area_num(info.center) == Some(area) {
            grounded_areas.push((area, info.center));
            if grounded_areas.len() >= 6 {
                break;
            }
        }
    }
    assert!(
        grounded_areas.len() >= 6,
        "expected at least 6 self-containing grounded areas in q3dm1.aas"
    );
    Some(Q3Dm1Fixture {
        world,
        grounded_areas,
    })
}

#[test]
fn q3dm1_real_map_linking_and_best_reachable_area() {
    let Some(Q3Dm1Fixture {
        world,
        grounded_areas,
    }) = load_q3dm1_if_available()
    else {
        return;
    };

    let (normal_mins, normal_maxs) =
        AasWorld::presence_type_bounding_box(PRESENCE_NORMAL).expect("PRESENCE_NORMAL bbox");
    let mut mgr = AasEntityManager::new(1024, world.num_areas());
    let player_mins = [-15.0_f32, -15.0, -24.0];
    let player_maxs = [15.0_f32, 15.0, 32.0];

    for (slot, &(area, center)) in grounded_areas[..3].iter().enumerate() {
        let ent_num = slot + 1;
        let state = BotEntityState {
            entity_type: ET_PLAYER,
            solid: SOLID_BBOX,
            origin: center,
            mins: player_mins,
            maxs: player_maxs,
            weapon: 2,
            ..BotEntityState::default()
        };
        mgr.update_entity(&world, ent_num, &state, 1.0)
            .expect("update q3dm1 player");

        let abs_mins = vector_add(&player_mins, &center);
        let abs_maxs = vector_add(&player_maxs, &center);
        let expected_areas = world.bbox_areas(
            vector_subtract(&abs_mins, &normal_maxs),
            vector_subtract(&abs_maxs, &normal_mins),
            usize::MAX,
        );
        assert_eq!(
            mgr.entity_areas(ent_num),
            expected_areas.as_slice(),
            "q3dm1 player {ent_num} linked areas must match expanded bbox_areas exactly"
        );
        assert!(
            mgr.entity_areas(ent_num).contains(&area),
            "q3dm1 player {ent_num} must be linked into its own center area {area}"
        );
        let best = mgr
            .best_reachable_entity_area(&world, ent_num)
            .expect("q3dm1 player has a best reachable area");
        assert!(
            world.area_grounded(best) || world.area_swim(best),
            "q3dm1 player {ent_num} best reachable area {best} must be grounded or swim"
        );
    }

    let mover_origin = grounded_areas[3].1;
    let mover_state = BotEntityState {
        entity_type: ET_MOVER,
        solid: SOLID_BSP,
        model_index: 2,
        origin: mover_origin,
        mins: [-32.0, -32.0, -8.0],
        maxs: [32.0, 32.0, 8.0],
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 40, &mover_state, 1.0)
        .expect("update q3dm1 mover");
    assert_eq!(
        mgr.origin_of_mover_with_model_num(2),
        Some(mover_origin),
        "mover lookup finds q3dm1 mover origin"
    );

    let world_state = BotEntityState {
        entity_type: ET_GENERAL,
        solid: SOLID_BSP,
        origin: grounded_areas[0].1,
        mins: [-16.0, -16.0, -16.0],
        maxs: [16.0, 16.0, 16.0],
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, ENTITYNUM_WORLD, &world_state, 1.0)
        .expect("update q3dm1 ENTITYNUM_WORLD");
    assert!(
        mgr.entity_areas(ENTITYNUM_WORLD).is_empty(),
        "ENTITYNUM_WORLD must stay unlinked in q3dm1"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn q3dm1_real_map_move_invalidate_unlink_and_reset() {
    let Some(Q3Dm1Fixture {
        world,
        grounded_areas,
    }) = load_q3dm1_if_available()
    else {
        return;
    };

    let mut mgr = AasEntityManager::new(1024, world.num_areas());
    let player_mins = [-15.0_f32, -15.0, -24.0];
    let player_maxs = [15.0_f32, 15.0, 32.0];

    for (slot, &(_, center)) in grounded_areas[..3].iter().enumerate() {
        let state = BotEntityState {
            entity_type: ET_PLAYER,
            solid: SOLID_BBOX,
            origin: center,
            mins: player_mins,
            maxs: player_maxs,
            ..BotEntityState::default()
        };
        mgr.update_entity(&world, slot + 1, &state, 1.0)
            .expect("frame 1 q3dm1 player");
    }

    // Frame 2: invalidate, move player 1, keep player 2, drop player 3, unlink invalid.
    mgr.invalidate_entities();

    let (new_area, new_origin) = grounded_areas[4];
    let old_p1_origin = grounded_areas[0].1;
    let moved_p1 = BotEntityState {
        entity_type: ET_PLAYER,
        solid: SOLID_BBOX,
        origin: new_origin,
        old_origin: old_p1_origin,
        mins: player_mins,
        maxs: player_maxs,
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 1, &moved_p1, 1.25)
        .expect("move q3dm1 player 1");
    let p1_info = mgr.entity_info(1).expect("player 1 info");
    assert_eq!(
        p1_info.last_vis_origin, old_p1_origin,
        "player 1 last_vis_origin preserves previous q3dm1 position"
    );
    assert!(
        (p1_info.update_time - 0.25).abs() < 1e-6,
        "player 1 update_time reflects 0.25s step"
    );
    assert!(
        mgr.entity_areas(1).contains(&new_area),
        "player 1 relinked into destination area {new_area}"
    );

    let stay_p2 = BotEntityState {
        entity_type: ET_PLAYER,
        solid: SOLID_BBOX,
        origin: grounded_areas[1].1,
        mins: player_mins,
        maxs: player_maxs,
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 2, &stay_p2, 1.25)
        .expect("refresh q3dm1 player 2");

    mgr.unlink_invalid_entities();

    assert!(
        mgr.entity_areas(3).is_empty(),
        "un-refreshed player 3 unlinked in q3dm1"
    );
    assert_eq!(
        mgr.next_entity(0),
        Some(1),
        "next_entity starts with valid player 1"
    );
    assert_eq!(
        mgr.next_entity(1),
        Some(2),
        "next_entity advances to valid player 2"
    );
    assert_eq!(
        mgr.next_entity(2),
        None,
        "next_entity stops after last valid entity"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());

    mgr.reset_entity_links();
    for ent_num in [1, 2, 3] {
        assert!(
            mgr.entity_areas(ent_num).is_empty(),
            "entity {ent_num} cleared after reset_entity_links"
        );
    }
    assert_bidirectional_invariants(&mgr, world.num_areas());
}

#[test]
fn q3dm1_real_map_presence_normal_vs_crouch_linking() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        eprintln!("skipping q3dm1 presence linking test: {DEFAULT_BASEDIR} missing");
        return;
    }

    let paks = PakSet::open(basedir).expect("open baseq3 pak archives");
    let world = AasWorld::load_map_from_pak(&paks, "q3dm1", MapChecksumMode::VerifyAgainstBsp)
        .expect("load maps/q3dm1.aas");

    let (normal_mins, normal_maxs) =
        AasWorld::presence_type_bounding_box(PRESENCE_NORMAL).expect("normal bbox");
    let (crouch_mins, crouch_maxs) =
        AasWorld::presence_type_bounding_box(PRESENCE_CROUCH).expect("crouch bbox");

    let mut mgr = AasEntityManager::new(16, world.num_areas());
    let mut tested_areas = 0_usize;
    let mut presence_differed = 0_usize;

    for raw in 1..world.num_areas() {
        let Some(area) = AreaId::from_usize(raw) else {
            continue;
        };
        let Some(info) = world.area_info(area) else {
            continue;
        };
        let pt = info.center;
        let normal_linked = mgr.link_entity_client_bbox(&world, 1, pt, pt, PRESENCE_NORMAL);
        let crouch_linked = mgr.link_entity_client_bbox(&world, 2, pt, pt, PRESENCE_CROUCH);

        let expected_normal = world.bbox_areas(
            vector_subtract(&pt, &normal_maxs),
            vector_subtract(&pt, &normal_mins),
            usize::MAX,
        );
        let expected_crouch = world.bbox_areas(
            vector_subtract(&pt, &crouch_maxs),
            vector_subtract(&pt, &crouch_mins),
            usize::MAX,
        );
        assert_eq!(
            normal_linked, expected_normal,
            "q3dm1 area {area} PRESENCE_NORMAL link matches bbox_areas"
        );
        assert_eq!(
            crouch_linked, expected_crouch,
            "q3dm1 area {area} PRESENCE_CROUCH link matches bbox_areas"
        );
        if normal_linked != crouch_linked {
            presence_differed += 1;
        }
        tested_areas += 1;
        if tested_areas >= 64 {
            break;
        }
    }

    assert!(
        tested_areas >= 32,
        "expected to test at least 32 areas in q3dm1.aas"
    );
    assert!(
        presence_differed > 0,
        "expected PRESENCE_NORMAL and PRESENCE_CROUCH to produce distinct area links in q3dm1"
    );
    assert_bidirectional_invariants(&mgr, world.num_areas());
}
