//! Unit and integration tests for `ioq3_server::sv_world` and `ioq3_server::sv_snapshot`.

use std::path::Path;

use ioq3_qcommon::cm_load::{
    CArea, CBrush, CBrushSide, CLeaf, CModel, CNode, CONTENTS_SOLID, CPlane, CShader, ClipMap,
    SURFACE_CLIP_EPSILON,
};
use ioq3_qcommon::cm_test::flood_area_connections;
use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState};
use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_server::sv_snapshot::{
    ClientSnapshot, SNAPFLAG_SERVERCOUNT, SVF_BROADCAST, SVF_NOCLIENT, SVF_NOTSINGLECLIENT,
    SVF_PORTAL, SVF_SINGLECLIENT, SnapshotEntityInput, build_client_snapshot,
    read_snapshot_from_msg, write_snapshot_to_msg,
};
use ioq3_server::sv_world::{
    AREA_DEPTH, CONTENTS_BODY, ENTITYNUM_WORLD, SOLID_BMODEL, ServerWorld, SvEntity,
};

fn build_two_cluster_clipmap() -> ClipMap {
    // Split along X = 0.0:
    //   leaf 0 (x >= 0): cluster 0, area 0
    //   leaf 1 (x < 0):  cluster 1, area 0
    // Cluster 0 can see cluster 0 only; cluster 1 can see cluster 1 only.
    let mut cm = ClipMap {
        name: "test_map".to_owned(),
        shaders: vec![CShader {
            name: "textures/base/wall".to_owned(),
            surface_flags: 0,
            content_flags: CONTENTS_SOLID,
        }],
        planes: vec![CPlane {
            normal: [1.0, 0.0, 0.0],
            dist: 0.0,
            signbits: 0,
        }],
        nodes: vec![CNode {
            plane_index: 0,
            children: [-1, -2],
        }],
        leafs: vec![
            CLeaf {
                cluster: 0,
                area: 0,
                mins: [0.0, -512.0, -512.0],
                maxs: [512.0, 512.0, 512.0],
                first_leaf_surface: 0,
                num_leaf_surfaces: 0,
                first_leaf_brush: 0,
                num_leaf_brushes: 0,
            },
            CLeaf {
                cluster: 1,
                area: 0,
                mins: [-512.0, -512.0, -512.0],
                maxs: [0.0, 512.0, 512.0],
                first_leaf_surface: 0,
                num_leaf_surfaces: 0,
                first_leaf_brush: 0,
                num_leaf_brushes: 0,
            },
        ],
        models: vec![CModel {
            mins: [-512.0, -512.0, -512.0],
            maxs: [512.0, 512.0, 512.0],
            ..CModel::default()
        }],
        num_clusters: 2,
        cluster_bytes: 1,
        vised: true,
        // Row 0 (cluster 0): bit 0 set (0x01)
        // Row 1 (cluster 1): bit 1 set (0x02)
        visibility: vec![0x01, 0x02],
        num_areas: 1,
        areas: vec![CArea {
            floodnum: 1,
            floodvalid: 1,
        }],
        area_portals: vec![0],
        floodvalid: 1,
        ..ClipMap::default()
    };
    flood_area_connections(&mut cm);
    cm
}

fn build_floor_clipmap() -> ClipMap {
    let mut cm = build_two_cluster_clipmap();
    // Add a solid floor brush at z in [-64, 0] in leaf 0 and leaf 1.
    let plane_base = cm.planes.len();
    cm.planes.extend_from_slice(&[
        CPlane {
            normal: [1.0, 0.0, 0.0],
            dist: 512.0,
            signbits: 0,
        },
        CPlane {
            normal: [-1.0, 0.0, 0.0],
            dist: 512.0,
            signbits: 1,
        },
        CPlane {
            normal: [0.0, 1.0, 0.0],
            dist: 512.0,
            signbits: 0,
        },
        CPlane {
            normal: [0.0, -1.0, 0.0],
            dist: 512.0,
            signbits: 2,
        },
        CPlane {
            normal: [0.0, 0.0, 1.0],
            dist: 0.0,
            signbits: 0,
        },
        CPlane {
            normal: [0.0, 0.0, -1.0],
            dist: 64.0,
            signbits: 4,
        },
    ]);
    let sides = (0..6)
        .map(|offset| CBrushSide {
            plane_index: plane_base + offset,
            surface_flags: 0,
            shader_num: 0,
        })
        .collect();
    cm.brushes.push(CBrush {
        shader_num: 0,
        contents: CONTENTS_SOLID,
        bounds_min: [-512.0, -512.0, -64.0],
        bounds_max: [512.0, 512.0, 0.0],
        sides,
        check_count: 0,
    });
    cm.leaf_brushes.push(0);
    cm.leafs[0].first_leaf_brush = 0;
    cm.leafs[0].num_leaf_brushes = 1;
    cm.leafs[1].first_leaf_brush = 0;
    cm.leafs[1].num_leaf_brushes = 1;
    cm
}

#[test]
fn clear_world_builds_uniform_sector_tree() {
    let mut world = ServerWorld::new();
    world.clear_world([-1024.0, -512.0, -256.0], [1024.0, 512.0, 256.0]);

    let expected_nodes = (1_usize << (AREA_DEPTH + 1)) - 1;
    assert_eq!(
        world.num_world_sectors, expected_nodes,
        "uniform depth-{AREA_DEPTH} binary tree should allocate {expected_nodes} nodes"
    );
    assert_eq!(
        world.world_sectors[0].axis, 0,
        "wider X span (2048 vs 1024) should split root on X axis"
    );
    assert!(
        world.world_sectors[0].dist.abs() < f32::EPSILON,
        "symmetric bounds should split root at 0.0"
    );
}

#[test]
fn link_unlink_and_area_entities_query() {
    let cm = build_two_cluster_clipmap();
    let mut world = ServerWorld::new();
    world.clear_world([-512.0, -512.0, -512.0], [512.0, 512.0, 512.0]);

    world.entities[1] = SvEntity {
        origin: [128.0, 64.0, 32.0],
        mins: [-15.0, -15.0, -24.0],
        maxs: [15.0, 15.0, 32.0],
        contents: CONTENTS_BODY,
        solid: true,
        ..SvEntity::default()
    };
    world.link_entity(&cm, 1);

    assert!(world.entities[1].linked, "entity 1 should be linked");
    assert!(
        world.entities[1].world_sector.is_some(),
        "entity 1 should have a world sector"
    );
    assert_eq!(
        world.entities[1].clusternums[0], 0,
        "entity at x=128 should be in cluster 0"
    );
    assert_ne!(
        world.entities[1].encoded_solid, 0,
        "solid box entity should encode non-zero solid"
    );
    assert_ne!(
        world.entities[1].encoded_solid, SOLID_BMODEL,
        "non-bmodel entity should not encode SOLID_BMODEL"
    );

    let hit = world.area_entities([120.0, 50.0, 20.0], [140.0, 80.0, 40.0], 16);
    assert_eq!(
        hit,
        vec![1],
        "area query overlapping entity 1 should return [1]"
    );

    let miss = world.area_entities([-200.0, -200.0, 0.0], [-100.0, -100.0, 50.0], 16);
    assert!(miss.is_empty(), "disjoint area query should return empty");

    world.unlink_entity(1);
    assert!(!world.entities[1].linked, "entity 1 should be unlinked");
    assert!(
        world.entities[1].world_sector.is_none(),
        "unlinked entity should have no world sector"
    );
    let after_unlink = world.area_entities([120.0, 50.0, 20.0], [140.0, 80.0, 40.0], 16);
    assert!(
        after_unlink.is_empty(),
        "area query after unlink should return empty"
    );
}

#[test]
fn trace_and_point_contents_respect_ownership_and_masks() {
    let cm = build_floor_clipmap();
    let mut world = ServerWorld::new();
    world.clear_world([-512.0, -512.0, -512.0], [512.0, 512.0, 512.0]);

    // Entity 2: solid target box at (200, 0, 32)
    world.entities[2] = SvEntity {
        origin: [200.0, 0.0, 32.0],
        mins: [-16.0, -16.0, -16.0],
        maxs: [16.0, 16.0, 16.0],
        contents: CONTENTS_BODY,
        solid: true,
        owner_num: 10,
        ..SvEntity::default()
    };
    world.link_entity(&cm, 2);

    // Point contents inside entity 2
    let contents_hit = world.point_contents(&cm, [200.0, 0.0, 32.0], ENTITYNUM_NONE);
    assert_ne!(
        contents_hit & CONTENTS_BODY,
        0,
        "point inside entity 2 should report CONTENTS_BODY"
    );
    let contents_passed = world.point_contents(&cm, [200.0, 0.0, 32.0], 2);
    assert_eq!(
        contents_passed & CONTENTS_BODY,
        0,
        "point_contents with pass_entity_num=2 should skip entity 2"
    );

    // Trace hitting entity 2
    let (tr, hit_ent) = world.trace(
        &cm,
        [100.0, 0.0, 32.0],
        [0.0; 3],
        [0.0; 3],
        [300.0, 0.0, 32.0],
        ENTITYNUM_NONE,
        CONTENTS_SOLID | CONTENTS_BODY,
    );
    assert_eq!(hit_ent, 2, "trace should hit entity 2");
    assert!(tr.fraction < 1.0, "trace fraction should be < 1.0 on hit");
    assert!(
        (tr.endpos[0] - (184.0 - SURFACE_CLIP_EPSILON)).abs() < 0.01,
        "trace should stop SURFACE_CLIP_EPSILON before entity 2 min X (184.0), got {}",
        tr.endpos[0]
    );

    // Trace passing entity 2 directly or via owner_num=10
    let (tr_pass, ent_pass) = world.trace(
        &cm,
        [100.0, 0.0, 32.0],
        [0.0; 3],
        [0.0; 3],
        [300.0, 0.0, 32.0],
        10,
        CONTENTS_SOLID | CONTENTS_BODY,
    );
    assert_eq!(
        ent_pass, ENTITYNUM_NONE,
        "trace with pass_entity_num=10 should ignore entity 2 owned by 10"
    );
    assert!(
        (tr_pass.fraction - 1.0).abs() < f32::EPSILON,
        "passed trace should complete with fraction 1.0"
    );

    // Trace into world floor
    let (tr_world, ent_world) = world.trace(
        &cm,
        [50.0, 0.0, 32.0],
        [0.0; 3],
        [0.0; 3],
        [50.0, 0.0, -32.0],
        ENTITYNUM_NONE,
        CONTENTS_SOLID,
    );
    assert_eq!(
        ent_world, ENTITYNUM_WORLD,
        "floor trace should hit ENTITYNUM_WORLD"
    );
    assert!(tr_world.fraction < 1.0, "floor trace should hit before end");
}

fn build_test_entity_states(world: &ServerWorld) -> Vec<EntityState> {
    world
        .entities
        .iter()
        .enumerate()
        .take(8)
        .map(|(num, ent)| {
            let mut state = EntityState {
                number: i32::try_from(num).unwrap_or(0),
                origin: ent.origin,
                ..EntityState::default()
            };
            if num == 7 {
                state.origin2 = [-200.0, 0.0, 0.0];
            }
            state
        })
        .collect()
}

#[test]
fn build_client_snapshot_filters_pvs_flags_and_merges_portals() {
    let cm = build_two_cluster_clipmap();
    let mut world = ServerWorld::new();
    world.clear_world([-512.0, -512.0, -512.0], [512.0, 512.0, 512.0]);

    let ps = PlayerState {
        client_num: 0,
        origin: [100.0, 0.0, 0.0],
        viewheight: 26,
        ..PlayerState::default()
    };

    let origins = [
        [100.0, 0.0, 0.0],  // 0: client's own entity
        [200.0, 0.0, 0.0],  // 1: visible in cluster 0
        [-200.0, 0.0, 0.0], // 2: cluster 1
        [-250.0, 0.0, 0.0], // 3: cluster 1, SVF_BROADCAST
        [150.0, 0.0, 0.0],  // 4: cluster 0, SVF_NOCLIENT
        [160.0, 0.0, 0.0],  // 5: cluster 0, SVF_SINGLECLIENT(1)
        [170.0, 0.0, 0.0],  // 6: cluster 0, SVF_NOTSINGLECLIENT(0)
        [180.0, 0.0, 0.0],  // 7: cluster 0, SVF_PORTAL -> (-200, 0, 0)
    ];
    for (num, origin) in origins.into_iter().enumerate() {
        world.entities[num].origin = origin;
        world.link_entity(&cm, num);
    }

    let states = build_test_entity_states(&world);
    let flags = [
        (0, 0, 0),
        (1, 0, 0),
        (2, 0, 0),
        (3, 0, SVF_BROADCAST),
        (4, 0, SVF_NOCLIENT),
        (5, 1, SVF_SINGLECLIENT),
        (6, 0, SVF_NOTSINGLECLIENT),
    ];
    let inputs_no_portal: Vec<SnapshotEntityInput<'_>> = flags
        .into_iter()
        .map(|(num, single_client, sv_flags)| SnapshotEntityInput {
            number: num,
            state: &states[num],
            sv_ent: &world.entities[num],
            single_client,
            sv_flags,
        })
        .collect();

    let snap_no_portal = build_client_snapshot(&cm, ps, &inputs_no_portal, 1000, 0);
    let nums_no_portal: Vec<i32> = snap_no_portal.entities.iter().map(|e| e.number).collect();
    assert_eq!(
        nums_no_portal,
        vec![1, 3],
        "without portal, only cluster-0 entity 1 and broadcast entity 3 should appear"
    );
    assert_eq!(
        snap_no_portal.areamask[0] & 1,
        0,
        "inverted areamask should have bit 0 cleared for visible area 0"
    );

    let mut inputs_with_portal = inputs_no_portal.clone();
    // Put portal at the front to also verify sorting by entity number.
    inputs_with_portal.insert(
        0,
        SnapshotEntityInput {
            number: 7,
            state: &states[7],
            sv_ent: &world.entities[7],
            single_client: 0,
            sv_flags: SVF_PORTAL,
        },
    );
    let snap_portal =
        build_client_snapshot(&cm, ps, &inputs_with_portal, 1050, SNAPFLAG_SERVERCOUNT);
    let nums_portal: Vec<i32> = snap_portal.entities.iter().map(|e| e.number).collect();
    assert_eq!(
        nums_portal,
        vec![1, 2, 3, 7],
        "portal entity 7 should pull in cluster-1 entity 2 and sort by entity number"
    );
}

#[test]
fn snapshot_delta_round_trips_through_msg() {
    let baselines = vec![EntityState::default(); 16];
    let snap1 = ClientSnapshot {
        server_time: 1000,
        snap_flags: SNAPFLAG_SERVERCOUNT,
        areamask: [0xfe; 32],
        ps: PlayerState {
            client_num: 0,
            origin: [10.0, 20.0, 30.0],
            command_time: 950,
            ..PlayerState::default()
        },
        entities: vec![
            EntityState {
                number: 1,
                origin: [100.0, 0.0, 0.0],
                e_type: 1,
                ..EntityState::default()
            },
            EntityState {
                number: 2,
                origin: [200.0, 0.0, 0.0],
                e_type: 2,
                ..EntityState::default()
            },
        ],
    };

    // Full snapshot (from = None)
    let mut msg1 = Msg::new(16384);
    write_snapshot_to_msg(&mut msg1, None, &snap1, 0, &baselines);
    msg1.begin_reading();
    let Some(decoded1) = read_snapshot_from_msg(&mut msg1, None, &baselines) else {
        panic!("failed to decode full snapshot from Msg");
    };
    assert_eq!(
        decoded1, snap1,
        "full snapshot should round-trip identically"
    );

    // Delta snapshot: entity 1 moved, entity 2 removed, entity 4 added
    let snap2 = ClientSnapshot {
        server_time: 1050,
        snap_flags: SNAPFLAG_SERVERCOUNT,
        areamask: [0xfe; 32],
        ps: PlayerState {
            client_num: 0,
            origin: [15.0, 20.0, 30.0],
            command_time: 1000,
            ..PlayerState::default()
        },
        entities: vec![
            EntityState {
                number: 1,
                origin: [110.0, 0.0, 0.0],
                e_type: 1,
                ..EntityState::default()
            },
            EntityState {
                number: 4,
                origin: [400.0, 50.0, 0.0],
                e_type: 3,
                ..EntityState::default()
            },
        ],
    };

    let mut msg2 = Msg::new(16384);
    write_snapshot_to_msg(&mut msg2, Some(&snap1), &snap2, 1, &baselines);
    msg2.begin_reading();
    let Some(decoded2) = read_snapshot_from_msg(&mut msg2, Some(&snap1), &baselines) else {
        panic!("failed to decode delta snapshot from Msg");
    };
    assert_eq!(
        decoded2, snap2,
        "delta snapshot should round-trip identically"
    );
}

fn load_q3dm1_clipmap() -> Option<ClipMap> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!(
            "skipping asset_q3dm1_world_queries_and_snapshot_roundtrip: {DEFAULT_BASEDIR} missing"
        );
        return None;
    }

    let Ok(paks) = PakSet::open(basedir) else {
        panic!("failed to open pak set at {DEFAULT_BASEDIR}");
    };
    let Ok(bytes) = paks.load_bsp("q3dm1") else {
        panic!("failed to load maps/q3dm1.bsp");
    };
    let Ok(mut cm) = ClipMap::load(&bytes) else {
        panic!("failed to parse q3dm1 ClipMap");
    };
    flood_area_connections(&mut cm);
    Some(cm)
}

#[test]
fn asset_q3dm1_world_queries_and_snapshot_roundtrip() {
    let Some(cm) = load_q3dm1_clipmap() else {
        return;
    };

    let Some((world_mins, world_maxs)) = cm.model_bounds(0) else {
        panic!("q3dm1 should have world model 0 bounds");
    };

    let mut world = ServerWorld::new();
    world.clear_world(world_mins, world_maxs);

    // Find a real info_player_deathmatch spawn origin from q3dm1's entity lump.
    let spawn_origin = first_spawn_origin(&cm.entity_string)
        .unwrap_or_else(|| panic!("q3dm1 should have an info_player_deathmatch origin"));
    let ent_origin = [spawn_origin[0], spawn_origin[1], spawn_origin[2] + 64.0];

    world.entities[1] = SvEntity {
        origin: ent_origin,
        mins: [-16.0, -16.0, -16.0],
        maxs: [16.0, 16.0, 16.0],
        contents: CONTENTS_BODY,
        solid: true,
        ..SvEntity::default()
    };
    world.link_entity(&cm, 1);
    assert!(
        world.entities[1].linked,
        "entity 1 in q3dm1 arena should be linked"
    );

    let found = world.area_entities(
        [
            ent_origin[0] - 20.0,
            ent_origin[1] - 20.0,
            ent_origin[2] - 20.0,
        ],
        [
            ent_origin[0] + 20.0,
            ent_origin[1] + 20.0,
            ent_origin[2] + 20.0,
        ],
        32,
    );
    assert!(
        found.contains(&1),
        "area_entities around {ent_origin:?} should include entity 1"
    );

    let (trace_res, hit_ent) = world.trace(
        &cm,
        [spawn_origin[0], spawn_origin[1], spawn_origin[2] + 16.0],
        [0.0; 3],
        [0.0; 3],
        [spawn_origin[0], spawn_origin[1], spawn_origin[2] + 96.0],
        0,
        CONTENTS_SOLID | CONTENTS_BODY,
    );
    assert_eq!(hit_ent, 1, "trace in q3dm1 should hit linked entity 1");
    assert!(
        trace_res.fraction < 1.0,
        "trace hitting entity 1 should have fraction < 1.0"
    );

    // Build a PVS-filtered snapshot from the same spawn viewpoint
    let ps = PlayerState {
        client_num: 0,
        origin: spawn_origin,
        viewheight: 26,
        ..PlayerState::default()
    };
    let ent1_state = EntityState {
        number: 1,
        origin: world.entities[1].origin,
        solid: world.entities[1].encoded_solid,
        ..EntityState::default()
    };
    let inputs = [SnapshotEntityInput {
        number: 1,
        state: &ent1_state,
        sv_ent: &world.entities[1],
        single_client: 0,
        sv_flags: 0,
    }];

    let snap = build_client_snapshot(&cm, ps, &inputs, 2000, SNAPFLAG_SERVERCOUNT);
    assert_eq!(
        snap.entities.len(),
        1,
        "entity 1 in same q3dm1 area/PVS should be included in snapshot"
    );

    let baselines = vec![EntityState::default(); 8];
    let mut msg = Msg::new(16384);
    write_snapshot_to_msg(&mut msg, None, &snap, 0, &baselines);
    msg.begin_reading();
    let Some(round_tripped) = read_snapshot_from_msg(&mut msg, None, &baselines) else {
        panic!("failed to decode q3dm1 snapshot from Msg");
    };
    assert_eq!(
        round_tripped, snap,
        "q3dm1 PVS-filtered snapshot should round-trip through Msg"
    );
}

fn first_spawn_origin(entity_string: &str) -> Option<[f32; 3]> {
    for block in entity_string.split('{').skip(1) {
        let Some(body) = block.split('}').next() else {
            continue;
        };
        if !body.contains("info_player_deathmatch") {
            continue;
        }
        for line in body.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("\"origin\"") {
                let coords: Vec<f32> = rest
                    .trim()
                    .trim_matches('"')
                    .split_whitespace()
                    .filter_map(|part| part.parse::<f32>().ok())
                    .collect();
                if coords.len() == 3 {
                    return Some([coords[0], coords[1], coords[2]]);
                }
            }
        }
    }
    None
}
