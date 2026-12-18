//! Synthetic and real Quake III Arena asset tests for `ai_goal` (`be_ai_goal.c`).

use std::collections::HashMap;
use std::error::Error;
use std::path::Path;
use std::sync::Arc;

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_entity::{AasEntityManager, BotEntityState, SOLID_BBOX};
use ioq3_botlib::aas_file::AAS_VERSION;
use ioq3_botlib::aas_route::AasRouting;
use ioq3_botlib::aas_world::{
    AREA_GROUNDED, AREACONTENTS_JUMPPAD, AasWorld, MapChecksumMode, PRESENCE_CROUCH,
    PRESENCE_NORMAL, TFL_DEFAULT, TRAVEL_WALK,
};
use ioq3_botlib::ai_goal::{
    AVOID_DEFAULT_TIME, AVOID_DROPPED_TIME, AVOID_MINIMUM_TIME, BotGoal, BotGoalState,
    DEFAULT_DROPPED_WEIGHT, DROPPED_ITEM_TIMEOUT, ET_ITEM, GFL_DROPPED, GFL_ITEM, GFL_NONE,
    GFL_ROAM, GT_FFA, GT_SINGLE_PLAYER, GT_TEAM, GoalAi, GoalError, GoalStateHandle, IFL_NOTBOT,
    IFL_NOTFREE, IFL_NOTSINGLE, IFL_NOTTEAM, IFL_ROAM, ITEM_AMMO, ITEM_ARMOR, ITEM_FLAG,
    ITEM_HEALTH, ITEM_POWERUP, ITEM_ROAM, ITEM_WEAPON, ItemConfig, MAX_AVOIDGOALS, MAX_GOALSTACK,
    MAX_GOALSTACK_DEPTH, MAX_ITEMINFO, MAX_LEVELITEMS, add_avoid_goal_time, avoid_goal_time,
    choose_ltg_item, choose_nbg_item, empty_goal_stack, get_level_item_goal, get_map_location_goal,
    get_next_camp_spot_goal, get_second_goal, get_top_goal, init_level_items,
    item_goal_in_vis_but_not_visible, item_weight_index, load_item_config, parse_bsp_entities,
    pop_goal, push_goal, remove_from_avoid_goals, reset_avoid_goals, set_avoid_goal_time,
    touching_goal, update_entity_items,
};
use ioq3_botlib::ai_weight::{read_weight_config, read_weight_config_from_str};
use ioq3_botlib::precomp::Precompiler;
use ioq3_botlib::structs::MAX_STRINGFIELD;
use ioq3_qcommon::cm_load::{
    CBrush, CBrushSide, CLeaf, CModel, CNode, CONTENTS_SOLID, CPlane, ClipMap,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

fn assert_f32_near(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: expected {expected} +/- {eps}, got {actual}"
    );
}

fn assert_vec3_near(actual: [f32; 3], expected: [f32; 3], eps: f32, label: &str) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() <= eps,
            "{label}[{axis}]: expected {} +/- {eps}, got {}",
            expected[axis],
            actual[axis]
        );
    }
}

fn map_loader(files: &[(&str, &str)]) -> impl FnMut(&str) -> Option<Vec<u8>> + 'static {
    let map: HashMap<String, Vec<u8>> = files
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec()))
        .collect();
    move |path: &str| map.get(path).cloned()
}

/// Build a 3-area linear corridor world (plus an optional 4th jump-pad area):
/// - `z <= 0`: solid leaf 0
/// - Area 1: `x in [0, 100]`, `y in [-50, 50]`, `z in [0, 100]`
/// - Area 2: `x in [100, 200]`, `y in [-50, 50]`, `z in [0, 100]`
/// - Area 3: `x in [200, 300]`, `y in [-50, 50]`, `z in [0, 100]`
/// - Area 4: `x < 0` (jump pad area, `AREACONTENTS_JUMPPAD`)
///
/// Bidirectional walk reachabilities connect Area 1 <-> Area 2 <-> Area 3
/// (travel times: 1<->2 = 50, 2<->3 = 100).
#[expect(
    clippy::too_many_lines,
    reason = "constructs a complete 4-area synthetic AAS world with reachabilities and BSP tree"
)]
fn corridor_aas_world() -> AasWorld {
    // BSP tree:
    // Node 1: z > 0 -> Node 2, else solid leaf 0
    // Node 2: x > 0 -> Node 3, else Area 4 (jumppad, x <= 0)
    // Node 3: x > 100 -> Node 4, else Area 1 (0 < x <= 100)
    // Node 4: x > 200 -> Area 3 (x > 200), else Area 2 (100 < x <= 200)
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
                normal: [1.0, 0.0, 0.0],
                dist: 100.0,
                plane_type: 0,
            },
            AasPlane {
                normal: [1.0, 0.0, 0.0],
                dist: 200.0,
                plane_type: 0,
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
                mins: [0.0, -50.0, 0.0],
                maxs: [100.0, 50.0, 100.0],
                center: [50.0, 0.0, 24.0],
            },
            AasArea {
                area_num: 2,
                num_faces: 0,
                first_face: 0,
                mins: [100.0, -50.0, 0.0],
                maxs: [200.0, 50.0, 100.0],
                center: [150.0, 0.0, 24.0],
            },
            AasArea {
                area_num: 3,
                num_faces: 0,
                first_face: 0,
                mins: [200.0, -50.0, 0.0],
                maxs: [300.0, 50.0, 100.0],
                center: [250.0, 0.0, 24.0],
            },
            AasArea {
                area_num: 4,
                num_faces: 0,
                first_face: 0,
                mins: [-100.0, -50.0, 0.0],
                maxs: [0.0, 50.0, 100.0],
                center: [-50.0, 0.0, 24.0],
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
                num_reachable_areas: 1,
                first_reachable_area: 1,
            },
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 1,
                num_reachable_areas: 2,
                first_reachable_area: 2,
            },
            AasAreaSettings {
                contents: 0,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 2,
                num_reachable_areas: 1,
                first_reachable_area: 4,
            },
            AasAreaSettings {
                contents: AREACONTENTS_JUMPPAD,
                area_flags: AREA_GROUNDED,
                presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                cluster: 1,
                cluster_area_num: 3,
                num_reachable_areas: 1,
                first_reachable_area: 5,
            },
        ],
        reachability: vec![
            AasReachability::default(),
            // 1: Area 1 -> Area 2
            AasReachability {
                area_num: 2,
                face_num: 0,
                edge_num: 0,
                start: [95.0, 0.0, 24.0],
                end: [105.0, 0.0, 24.0],
                travel_type: TRAVEL_WALK,
                travel_time: 50,
            },
            // 2: Area 2 -> Area 1
            AasReachability {
                area_num: 1,
                face_num: 0,
                edge_num: 0,
                start: [105.0, 0.0, 24.0],
                end: [95.0, 0.0, 24.0],
                travel_type: TRAVEL_WALK,
                travel_time: 50,
            },
            // 3: Area 2 -> Area 3
            AasReachability {
                area_num: 3,
                face_num: 0,
                edge_num: 0,
                start: [195.0, 0.0, 24.0],
                end: [205.0, 0.0, 24.0],
                travel_type: TRAVEL_WALK,
                travel_time: 100,
            },
            // 4: Area 3 -> Area 2
            AasReachability {
                area_num: 2,
                face_num: 0,
                edge_num: 0,
                start: [205.0, 0.0, 24.0],
                end: [195.0, 0.0, 24.0],
                travel_type: TRAVEL_WALK,
                travel_time: 100,
            },
            // 5: Area 4 -> Area 1
            AasReachability {
                area_num: 1,
                face_num: 0,
                edge_num: 0,
                start: [-5.0, 0.0, 24.0],
                end: [5.0, 0.0, 24.0],
                travel_type: TRAVEL_WALK,
                travel_time: 40,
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
                children: [3, -4],
            },
            AasNode {
                plane_num: 2,
                children: [4, -1],
            },
            AasNode {
                plane_num: 3,
                children: [-3, -2],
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
        .unwrap_or_else(|err| panic!("synthetic corridor AAS world is valid: {err}"))
}

fn synthetic_item_config() -> ItemConfig {
    let source = r#"
#define MODELINDEX_HEALTH 5
#define MODELINDEX_ARMOR 6
#define MODELINDEX_ROCKET 10
#define MODELINDEX_QUAD 20
#define INV_HEALTH 1
#define INV_ARMOR 2
#define INV_ROCKET 3

iteminfo "item_health"
{
    name        "25 Health"
    model       "models/powerups/health/medium_cross.md3"
    modelindex  MODELINDEX_HEALTH
    type        3
    index       INV_HEALTH
    respawntime 30
    mins        {-15, -15, -15}
    maxs        {15, 15, 15}
}

iteminfo "item_armor_body"
{
    name        "Heavy Armor"
    model       "models/powerups/armor/armor_red.md3"
    modelindex  MODELINDEX_ARMOR
    type        4
    index       INV_ARMOR
    respawntime 25
    mins        {-15, -15, -15}
    maxs        {15, 15, 15}
}

iteminfo "weapon_rocketlauncher"
{
    name        "Rocket Launcher"
    model       "models/weapons2/rocketl/rocketl.md3"
    modelindex  MODELINDEX_ROCKET
    type        2
    index       INV_ROCKET
    respawntime 5
    mins        {-15, -15, -15}
    maxs        {15, 15, 15}
}

iteminfo "item_quad"
{
    name        "Quad Damage"
    model       "models/powerups/instant/quad.md3"
    modelindex  MODELINDEX_QUAD
    type        5
    index       4
    respawntime 0
    mins        {-15, -15, -15}
    maxs        {15, 15, 15}
}

iteminfo "item_botroam"
{
    name        "Bot Roam Goal"
    model       ""
    modelindex  0
    type        8
    index       0
    mins        {-15, -15, -15}
    maxs        {15, 15, 15}
}
"#;
    ItemConfig::load_from_str("synthetic_items.c", source)
        .unwrap_or_else(|err| panic!("parse synthetic item config: {err}"))
}

fn synthetic_weight_config() -> ioq3_botlib::ai_weight::WeightConfig {
    let source = r#"
weight "item_health"
{
    switch(1)
    {
        case 50: return 200;
        case 100: return 40;
        default: return 0;
    }
}

weight "item_armor_body"
{
    switch(2)
    {
        case 100: return 150;
        default: return 10;
    }
}

weight "weapon_rocketlauncher"
{
    switch(3)
    {
        case 1: return 300;
        default: return 20;
    }
}

weight "item_quad"
{
    return balance(400, 350, 450);
}

weight "item_botroam"
{
    return 1;
}
"#;
    read_weight_config_from_str("synthetic_weights.c", source)
        .unwrap_or_else(|err| panic!("parse synthetic weights: {err}"))
}

/// Update an entity twice at the same position so `origin == last_vis_origin`
/// (stationary, matching what `BotUpdateEntityItems` requires).
fn spawn_stationary_item_entity(
    mgr: &mut AasEntityManager,
    world: &AasWorld,
    ent_num: usize,
    model_index: i32,
    origin: [f32; 3],
    aas_time: f32,
) {
    let state = BotEntityState {
        entity_type: ET_ITEM,
        solid: SOLID_BBOX,
        origin,
        mins: [-15.0, -15.0, -15.0],
        maxs: [15.0, 15.0, 15.0],
        model_index,
        ..BotEntityState::default()
    };
    if let Err(err) = mgr.update_entity(world, ent_num, &state, aas_time) {
        panic!("initial entity update failed: {err}");
    }
    if let Err(err) = mgr.update_entity(world, ent_num, &state, aas_time) {
        panic!("second stationary entity update failed: {err}");
    }
}

fn make_wall_clipmap(wall_mins: [f32; 3], wall_maxs: [f32; 3]) -> ClipMap {
    let make_plane = |normal: [f32; 3], dist: f32| -> CPlane {
        let mut signbits = 0_u8;
        for (axis, &c) in normal.iter().enumerate() {
            if c < 0.0 {
                signbits |= 1_u8 << axis;
            }
        }
        CPlane {
            normal,
            dist,
            signbits,
        }
    };
    let planes = vec![
        make_plane([-1.0, 0.0, 0.0], -wall_mins[0]),
        make_plane([1.0, 0.0, 0.0], wall_maxs[0]),
        make_plane([0.0, -1.0, 0.0], -wall_mins[1]),
        make_plane([0.0, 1.0, 0.0], wall_maxs[1]),
        make_plane([0.0, 0.0, -1.0], -wall_mins[2]),
        make_plane([0.0, 0.0, 1.0], wall_maxs[2]),
    ];
    let sides = (0..6)
        .map(|plane_index| CBrushSide {
            plane_index,
            surface_flags: 0,
            shader_num: 0,
        })
        .collect();
    let wall = CBrush {
        shader_num: 0,
        contents: CONTENTS_SOLID,
        bounds_min: wall_mins,
        bounds_max: wall_maxs,
        sides,
        check_count: 0,
    };
    ClipMap {
        name: "synthetic_wall".to_string(),
        planes,
        nodes: vec![CNode {
            plane_index: 0,
            children: [-1, -1],
        }],
        leafs: vec![CLeaf {
            cluster: 0,
            area: 0,
            mins: [-1000.0; 3],
            maxs: [1000.0; 3],
            first_leaf_surface: 0,
            num_leaf_surfaces: 0,
            first_leaf_brush: 0,
            num_leaf_brushes: 1,
        }],
        leaf_brushes: vec![0],
        brushes: vec![wall],
        models: vec![CModel::default()],
        num_clusters: 1,
        cluster_bytes: 1,
        visibility: vec![0xff],
        num_areas: 1,
        area_portals: vec![0],
        ..ClipMap::default()
    }
}

#[test]
fn constants_match_c_be_ai_goal() {
    assert_eq!(MAX_AVOIDGOALS, 256, "MAX_AVOIDGOALS");
    assert_eq!(MAX_GOALSTACK, 8, "MAX_GOALSTACK");
    assert_eq!(MAX_GOALSTACK_DEPTH, 7, "MAX_GOALSTACK - 1 active slots");
    assert_eq!(MAX_LEVELITEMS, 256, "MAX_LEVELITEMS");
    assert_eq!(MAX_ITEMINFO, 256, "MAX_ITEMINFO");
    assert_eq!(GFL_NONE, 0, "GFL_NONE");
    assert_eq!(GFL_ITEM, 1, "GFL_ITEM");
    assert_eq!(GFL_ROAM, 2, "GFL_ROAM");
    assert_eq!(GFL_DROPPED, 4, "GFL_DROPPED");
    assert_eq!(IFL_NOTFREE, 1, "IFL_NOTFREE");
    assert_eq!(IFL_NOTTEAM, 2, "IFL_NOTTEAM");
    assert_eq!(IFL_NOTSINGLE, 4, "IFL_NOTSINGLE");
    assert_eq!(IFL_NOTBOT, 8, "IFL_NOTBOT");
    assert_eq!(IFL_ROAM, 16, "IFL_ROAM");
    assert_f32_near(AVOID_DROPPED_TIME, 10.0, 1e-6, "AVOID_DROPPED_TIME");
    assert_f32_near(AVOID_MINIMUM_TIME, 10.0, 1e-6, "AVOID_MINIMUM_TIME");
    assert_f32_near(AVOID_DEFAULT_TIME, 30.0, 1e-6, "AVOID_DEFAULT_TIME");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers full iteminfo field parsing, includes, truncation, and all error paths"
)]
fn synthetic_item_config_parsing_with_includes_macros_and_errors() {
    let files = [
        (
            "botfiles/defs.h",
            "#define MOD_SHARD 3\n#define INV_ARMOR 1\n#define ITEM_ARMOR 4\n",
        ),
        (
            "botfiles/custom_items.c",
            r#"
#include "defs.h"
iteminfo "item_armor_shard"
{
    name        "Armor Shard"
    model       "models/powerups/armor/shard.md3"
    modelindex  MOD_SHARD
    type        ITEM_ARMOR
    index       INV_ARMOR
    respawntime $evalfloat(10.0 + 10.5)
    mins        {-15, -15, -15.5}
    maxs        {15, 15, 15.5}
}
iteminfo "item_long_classname_exceeding_thirty_two_bytes_limit"
{
    name        "Partial Bounds"
    model       ""
    modelindex  $evalint(1 + 2 * 3)
    type        0
    index       0
    mins        {-8, 4}
    maxs        {}
}
"#,
        ),
    ];

    let config = load_item_config("custom_items.c", map_loader(&files))
        .expect("load synthetic item config with #include");
    assert_eq!(config.num_items(), 2, "two iteminfo blocks parsed");

    let shard = config.get(0).expect("first item");
    assert_eq!(shard.classname, "item_armor_shard", "shard classname");
    assert_eq!(shard.name, "Armor Shard", "shard name");
    assert_eq!(
        shard.model, "models/powerups/armor/shard.md3",
        "shard model"
    );
    assert_eq!(shard.modelindex, 3, "shard modelindex");
    assert_eq!(shard.item_type, ITEM_ARMOR, "shard type");
    assert_eq!(shard.index, 1, "shard inventory index");
    assert_f32_near(shard.respawntime, 20.5, 1e-5, "shard respawntime");
    assert_vec3_near(shard.mins, [-15.0, -15.0, -15.5], 1e-5, "shard mins");
    assert_vec3_near(shard.maxs, [15.0, 15.0, 15.5], 1e-5, "shard maxs");
    assert_eq!(shard.number, 0, "first item number is 0");

    let second = config.get(1).expect("second item");
    assert_eq!(
        second.classname.len(),
        31,
        "classname truncated to C char[32] (31 bytes + NUL)"
    );
    assert_eq!(second.modelindex, 7, "$evalint evaluated");
    assert_vec3_near(second.mins, [-8.0, 4.0, 0.0], 1e-5, "partial vec3 mins");
    assert_vec3_near(second.maxs, [0.0, 0.0, 0.0], 1e-5, "empty vec3 maxs");
    assert_eq!(second.number, 1, "second item number is 1");

    assert_eq!(
        config.item_by_name("armor shard").map(|(i, _)| i),
        Some(0),
        "case-insensitive lookup by name"
    );
    assert_eq!(
        config.item_by_modelindex(3).map(|(i, _)| i),
        Some(0),
        "lookup by modelindex"
    );
    assert_eq!(
        config.item_by_modelindex(0),
        None,
        "modelindex 0 never matches"
    );

    // Precompiler direct reuse + MAX_STRINGFIELD truncation.
    let long_name = "X".repeat(120);
    let long_src = format!("iteminfo \"a\" {{ name \"{long_name}\" }}");
    let long_cfg = ItemConfig::load_from_str("long.c", &long_src).expect("parse long name");
    assert_eq!(
        long_cfg.items[0].name.len(),
        MAX_STRINGFIELD - 1,
        "name truncated to MAX_STRINGFIELD - 1"
    );

    let mut pc = Precompiler::new();
    pc.add_include_path("botfiles");
    pc.set_loader(map_loader(&files));
    let via_pc = ItemConfig::load_with_precompiler(&mut pc, "botfiles/custom_items.c")
        .expect("load via Precompiler");
    assert_eq!(
        via_pc, config,
        "Precompiler reuse produces identical config"
    );

    // Error paths.
    let missing = load_item_config("does_not_exist.c", map_loader(&[]));
    assert!(
        matches!(missing, Err(GoalError::FileNotFound { .. })),
        "missing file returns FileNotFound: {missing:?}"
    );
    assert!(
        missing.as_ref().err().is_some_and(|e| e.source().is_none()),
        "FileNotFound has no chained source"
    );

    let unknown_def = ItemConfig::load_from_str("bad.c", "bogus \"x\" {}");
    assert!(
        matches!(unknown_def, Err(GoalError::Parse { .. })),
        "unknown top-level definition returns Parse: {unknown_def:?}"
    );

    let unknown_field = ItemConfig::load_from_str("bad_field.c", "iteminfo \"x\" { bogus 1 }");
    assert!(
        matches!(unknown_field, Err(GoalError::Parse { .. })),
        "unknown field returns Parse: {unknown_field:?}"
    );

    let bad_float_in_int =
        ItemConfig::load_from_str("bad_int.c", "iteminfo \"x\" { modelindex 3.5 }");
    assert!(
        matches!(bad_float_in_int, Err(GoalError::Parse { .. })),
        "float in int field returns Parse: {bad_float_in_int:?}"
    );

    let too_many = ItemConfig::load_with_max_items("custom_items.c", 1, map_loader(&files));
    assert!(
        matches!(
            too_many,
            Err(GoalError::TooManyItems {
                max_iteminfo: 1,
                ..
            })
        ),
        "exceeding max_iteminfo returns TooManyItems: {too_many:?}"
    );
}

#[test]
fn goal_stack_operations_and_overflow_bounds() {
    let mut gs = BotGoalState::new(3);
    assert_eq!(gs.client, 3, "client stored");
    assert_eq!(get_top_goal(&gs), None, "empty stack has no top goal");
    assert_eq!(get_second_goal(&gs), None, "empty stack has no second goal");
    assert_eq!(pop_goal(&mut gs), None, "popping empty stack returns None");

    let make_goal = |num: i32| BotGoal {
        origin: [f32::from(i16::try_from(num).unwrap_or(0)) * 10.0, 0.0, 0.0],
        areanum: num,
        number: num,
        flags: GFL_ITEM,
        ..BotGoal::default()
    };

    push_goal(&mut gs, make_goal(1)).expect("push first goal");
    assert_eq!(
        get_top_goal(&gs).map(|g| g.number),
        Some(1),
        "top goal is 1"
    );
    assert_eq!(
        get_second_goal(&gs),
        None,
        "single goal stack has no second goal"
    );

    push_goal(&mut gs, make_goal(2)).expect("push second goal");
    assert_eq!(
        get_top_goal(&gs).map(|g| g.number),
        Some(2),
        "top goal is 2"
    );
    assert_eq!(
        get_second_goal(&gs).map(|g| g.number),
        Some(1),
        "second goal is 1"
    );

    for num in 3..=i32::try_from(MAX_GOALSTACK_DEPTH).expect("fits i32") {
        push_goal(&mut gs, make_goal(num)).expect("push within capacity");
    }
    assert_eq!(
        gs.goalstack.len(),
        MAX_GOALSTACK_DEPTH,
        "stack full at MAX_GOALSTACK - 1"
    );

    let overflow = push_goal(&mut gs, make_goal(99));
    assert_eq!(
        overflow,
        Err(GoalError::GoalStackOverflow),
        "8th push overflows"
    );
    assert_eq!(
        get_top_goal(&gs).map(|g| g.number),
        Some(7),
        "overflow leaves top intact"
    );

    let popped = pop_goal(&mut gs);
    assert_eq!(popped.map(|g| g.number), Some(7), "pop removes top");
    assert_eq!(get_top_goal(&gs).map(|g| g.number), Some(6), "new top is 6");
    assert_eq!(
        get_second_goal(&gs).map(|g| g.number),
        Some(5),
        "new second is 5"
    );

    empty_goal_stack(&mut gs);
    assert!(gs.goalstack.is_empty(), "empty_goal_stack clears all");
    assert_eq!(get_top_goal(&gs), None, "top is None after empty");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies avoid-goal expiry, refresh, removal, capacity recycling, and respawn lookup"
)]
fn avoid_goal_expiry_refresh_removal_capacity_and_respawn_resolution() {
    let world = corridor_aas_world();
    let config = synthetic_item_config();
    let mut ai = GoalAi::with_config(config);
    let entities = r#"
{ "classname" "item_health" "origin" "50 0 24" }
{ "classname" "weapon_rocketlauncher" "origin" "150 0 24" }
{ "classname" "item_quad" "origin" "250 0 24" }
"#;
    init_level_items(&mut ai, entities, &world, None);
    assert_eq!(ai.level_items().len(), 3, "three static level items");

    let health_num = get_level_item_goal(&ai, -1, "25 Health")
        .expect("health goal")
        .number;
    let rl_num = get_level_item_goal(&ai, -1, "Rocket Launcher")
        .expect("rocket launcher goal")
        .number;
    let quad_num = get_level_item_goal(&ai, -1, "Quad Damage")
        .expect("quad goal")
        .number;

    let mut gs = BotGoalState::new(0);
    add_avoid_goal_time(&mut gs, 42, 15.0, 100.0);
    assert_f32_near(
        avoid_goal_time(&gs, 42, 100.0),
        15.0,
        1e-5,
        "full remaining time at t=100",
    );
    assert_f32_near(
        avoid_goal_time(&gs, 42, 110.0),
        5.0,
        1e-5,
        "5s remaining at t=110",
    );
    assert_f32_near(
        avoid_goal_time(&gs, 42, 115.0),
        0.0,
        1e-5,
        "0s remaining at exact expiry t=115",
    );
    assert_f32_near(
        avoid_goal_time(&gs, 42, 115.1),
        0.0,
        1e-5,
        "0s after expiry",
    );

    // Refreshing existing goal updates in place rather than duplicating.
    add_avoid_goal_time(&mut gs, 42, 20.0, 105.0);
    assert_eq!(
        gs.avoidgoals.len(),
        1,
        "existing avoid goal refreshed in place"
    );
    assert_f32_near(
        avoid_goal_time(&gs, 42, 105.0),
        20.0,
        1e-5,
        "refreshed duration",
    );

    // Explicit removal clears active entry.
    remove_from_avoid_goals(&mut gs, 42, 106.0);
    assert_f32_near(
        avoid_goal_time(&gs, 42, 106.0),
        0.0,
        1e-5,
        "removed avoid goal returns 0",
    );

    // set_avoid_goal_time with negative avoidtime uses item respawn rules:
    // health (respawn=30) -> 30, rl (respawn=5 < 10) -> 10 (AVOID_MINIMUM_TIME),
    // quad (respawn=0) -> 30 (AVOID_DEFAULT_TIME).
    set_avoid_goal_time(&ai, &mut gs, health_num, -1.0, 200.0);
    set_avoid_goal_time(&ai, &mut gs, rl_num, -1.0, 200.0);
    set_avoid_goal_time(&ai, &mut gs, quad_num, -1.0, 200.0);
    set_avoid_goal_time(&ai, &mut gs, 9999, -1.0, 200.0); // unknown ignored

    assert_f32_near(
        avoid_goal_time(&gs, health_num, 200.0),
        30.0,
        1e-5,
        "health respawn time 30s",
    );
    assert_f32_near(
        avoid_goal_time(&gs, rl_num, 200.0),
        AVOID_MINIMUM_TIME,
        1e-5,
        "short respawn clamped to AVOID_MINIMUM_TIME (10s)",
    );
    assert_f32_near(
        avoid_goal_time(&gs, quad_num, 200.0),
        AVOID_DEFAULT_TIME,
        1e-5,
        "zero respawn falls back to AVOID_DEFAULT_TIME (30s)",
    );
    assert_f32_near(
        avoid_goal_time(&gs, 9999, 200.0),
        0.0,
        1e-5,
        "unknown level item number not added",
    );

    // Positive avoidtime sets directly.
    set_avoid_goal_time(&ai, &mut gs, 77, 12.5, 200.0);
    assert_f32_near(
        avoid_goal_time(&gs, 77, 200.0),
        12.5,
        1e-5,
        "positive set_avoid_goal_time",
    );

    reset_avoid_goals(&mut gs);
    assert!(gs.avoidgoals.is_empty(), "reset_avoid_goals clears table");

    // Fill to MAX_AVOIDGOALS; verify expired slots are recycled.
    for id in 0..i32::try_from(MAX_AVOIDGOALS).expect("fits i32") {
        add_avoid_goal_time(&mut gs, id, 10.0, 1.0);
    }
    assert_eq!(gs.avoidgoals.len(), MAX_AVOIDGOALS, "table at capacity");
    // While all active, extra goal cannot fit.
    add_avoid_goal_time(&mut gs, 9999, 10.0, 2.0);
    assert_f32_near(
        avoid_goal_time(&gs, 9999, 2.0),
        0.0,
        1e-5,
        "full active table ignores new entry",
    );
    // After expiry (t=20 > 11), slot is recycled cleanly.
    add_avoid_goal_time(&mut gs, 9999, 10.0, 20.0);
    assert_f32_near(
        avoid_goal_time(&gs, 9999, 20.0),
        10.0,
        1e-5,
        "expired slot recycled for new entry",
    );
}

#[test]
fn touching_goal_aabb_minkowski_bounds() {
    // PRESENCE_NORMAL = [-15, -15, -24] .. [15, 15, 32]
    // Goal at (100, 200, 50) with [-15, -15, -15] .. [15, 15, 15]:
    // absmins = (70, 170, 3), absmaxs = (130, 230, 89)
    let goal = BotGoal {
        origin: [100.0, 200.0, 50.0],
        mins: [-15.0, -15.0, -15.0],
        maxs: [15.0, 15.0, 15.0],
        flags: GFL_ITEM,
        ..BotGoal::default()
    };

    assert!(
        touching_goal([100.0, 200.0, 50.0], &goal),
        "center point touches goal"
    );
    assert!(
        touching_goal([70.0, 170.0, 3.0], &goal),
        "exact min corner touches goal"
    );
    assert!(
        touching_goal([130.0, 230.0, 89.0], &goal),
        "exact max corner touches goal"
    );

    let outside_points = [
        [69.99, 200.0, 50.0],
        [130.01, 200.0, 50.0],
        [100.0, 169.99, 50.0],
        [100.0, 230.01, 50.0],
        [100.0, 200.0, 2.99],
        [100.0, 200.0, 89.01],
        [f32::NAN, 200.0, 50.0],
    ];
    for pt in outside_points {
        assert!(
            !touching_goal(pt, &goal),
            "point {pt:?} must not touch goal"
        );
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "tests visibility and entity staleness across AAS-only and ClipMap paths"
)]
fn item_goal_in_vis_but_not_visible_checks_los_and_entity_staleness() {
    let world = corridor_aas_world();
    let mut entities = AasEntityManager::new(64, world.num_areas());

    // Spawn item entity #10 at [250, 0, 24] updated at t = 10.0.
    spawn_stationary_item_entity(&mut entities, &world, 10, 5, [250.0, 0.0, 24.0], 10.0);

    let goal = BotGoal {
        origin: [250.0, 0.0, 24.0],
        areanum: 3,
        mins: [-15.0, -15.0, -15.0],
        maxs: [15.0, 15.0, 15.0],
        entitynum: 10,
        number: 1,
        flags: GFL_ITEM,
        iteminfo: 0,
    };

    // Non-item goal always returns false.
    let mut non_item = goal;
    non_item.flags = GFL_NONE;
    assert!(
        !item_goal_in_vis_but_not_visible(
            0,
            [50.0, 0.0, 40.0],
            [0.0; 3],
            &non_item,
            &world,
            None,
            &entities,
            20.0,
        ),
        "non-item goal returns false"
    );

    // Goal with entitynum <= 0 returns false.
    let mut no_ent = goal;
    no_ent.entitynum = 0;
    assert!(
        !item_goal_in_vis_but_not_visible(
            0,
            [50.0, 0.0, 40.0],
            [0.0; 3],
            &no_ent,
            &world,
            None,
            &entities,
            20.0,
        ),
        "goal without entitynum returns false"
    );

    // Clear LOS (AAS-only) + fresh entity (ltime=10.0 >= 10.2 - 0.5 = 9.7) -> false.
    assert!(
        !item_goal_in_vis_but_not_visible(
            0,
            [50.0, 0.0, 40.0],
            [0.0; 3],
            &goal,
            &world,
            None,
            &entities,
            10.2,
        ),
        "visible fresh entity returns false"
    );

    // Clear LOS (AAS-only) + stale entity (ltime=10.0 < 11.0 - 0.5 = 10.5) -> true.
    assert!(
        item_goal_in_vis_but_not_visible(
            0,
            [50.0, 0.0, 40.0],
            [0.0; 3],
            &goal,
            &world,
            None,
            &entities,
            11.0,
        ),
        "visible stale entity returns true"
    );

    // Obstructed by AAS solid leaf (eye below floor z = -10) -> false even when stale.
    assert!(
        !item_goal_in_vis_but_not_visible(
            0,
            [50.0, 0.0, -10.0],
            [0.0; 3],
            &goal,
            &world,
            None,
            &entities,
            11.0,
        ),
        "AAS solid obstruction returns false"
    );

    // Obstructed by ClipMap brush wall between x=140..160 -> false.
    let blocking_cm = make_wall_clipmap([140.0, -50.0, 0.0], [160.0, 50.0, 100.0]);
    assert!(
        !item_goal_in_vis_but_not_visible(
            0,
            [50.0, 0.0, 40.0],
            [0.0; 3],
            &goal,
            &world,
            Some(&blocking_cm),
            &entities,
            11.0,
        ),
        "ClipMap wall blocks LOS so returns false"
    );

    // Wall far off to the side (y=200..250) leaves LOS clear -> true for stale entity.
    let clear_cm = make_wall_clipmap([140.0, 200.0, 0.0], [160.0, 250.0, 100.0]);
    assert!(
        item_goal_in_vis_but_not_visible(
            0,
            [50.0, 0.0, 40.0],
            [0.0; 3],
            &goal,
            &world,
            Some(&clear_cm),
            &entities,
            11.0,
        ),
        "unobstructed ClipMap trace detects stale item"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end test for BSP info entities, level item pagination, and dynamic item tracking"
)]
fn bsp_info_entities_level_item_lookup_and_dynamic_entity_updates() {
    let world = corridor_aas_world();
    let config = synthetic_item_config();
    let mut ai = GoalAi::with_config(config);

    let entity_str = r#"
{
"classname" "worldspawn"
"music" "music\sonic5.wav"
}
{
"classname" "target_location"
"origin" "50 0 24"
"message" "Alpha Base"
}
{
"classname" "target_location"
"origin" "250 0 24"
"message" "Omega Room"
}
{
"classname" "info_camp"
"origin" "150 0 24"
"message" "Mid Sniper"
"range" "200"
"weight" "15"
"wait" "5"
"random" "2"
}
{
"classname" "info_camp"
"origin" "150 0 -50"
"message" "Solid Camp Spot Ignored"
}
{
"classname" "item_health"
"origin" "50 0 24"
}
{
"classname" "item_health"
"origin" "150 0 24"
"notteam" "1"
}
{
"classname" "item_armor_body"
"origin" "250 0 24"
"notbot" "1"
}
"#;

    let parsed = parse_bsp_entities(entity_str);
    assert_eq!(parsed.len(), 8, "parsed all 8 BSP entities");
    assert_eq!(
        parsed[0].value("music"),
        Some(r"music\sonic5.wav"),
        "backslashes preserved verbatim in BSP epairs"
    );

    init_level_items(&mut ai, entity_str, &world, None);
    assert_eq!(ai.map_locations().len(), 2, "two map locations");
    assert_eq!(
        ai.camp_spots().len(),
        1,
        "camp spot in solid skipped, leaving 1 valid camp spot"
    );
    assert_eq!(ai.num_level_items(), 3, "3 static level items initialized");

    // Map location goal lookup (case-insensitive).
    let alpha = get_map_location_goal(&ai, "alpha base").expect("find Alpha Base");
    assert_eq!(alpha.areanum, 1, "Alpha Base in area 1");
    assert_vec3_near(alpha.origin, [50.0, 0.0, 24.0], 1e-4, "Alpha Base origin");
    assert_vec3_near(alpha.mins, [-8.0; 3], 1e-4, "location mins");
    assert_vec3_near(alpha.maxs, [8.0; 3], 1e-4, "location maxs");
    assert_eq!(
        get_map_location_goal(&ai, "Nonexistent"),
        None,
        "unknown location returns None"
    );

    // Camp spot iteration.
    let (next_idx, camp) = get_next_camp_spot_goal(&ai, -5).expect("first camp spot");
    assert_eq!(next_idx, 1, "next camp spot cursor is 1");
    assert_eq!(camp.areanum, 2, "camp spot in area 2");
    assert_eq!(
        get_next_camp_spot_goal(&ai, next_idx),
        None,
        "exhausted camp spots return None"
    );

    // Level item pagination: two "25 Health" items in FFA, only one in GT_TEAM;
    // "Heavy Armor" has notbot=1 so it is excluded.
    let first_h = get_level_item_goal(&ai, -1, "25 health").expect("first health");
    let second_h = get_level_item_goal(&ai, first_h.number, "25 HEALTH").expect("second health");
    assert_ne!(
        first_h.number, second_h.number,
        "cursor advances to second distinct health item"
    );
    assert_eq!(
        get_level_item_goal(&ai, second_h.number, "25 Health"),
        None,
        "no third health item"
    );
    assert_eq!(
        get_level_item_goal(&ai, -1, "Heavy Armor"),
        None,
        "IFL_NOTBOT item excluded"
    );

    ai.set_gametype(GT_TEAM);
    let team_h = get_level_item_goal(&ai, -1, "25 Health").expect("one team health");
    assert_eq!(
        get_level_item_goal(&ai, team_h.number, "25 Health"),
        None,
        "notteam health skipped in GT_TEAM"
    );
    ai.set_gametype(GT_FFA);

    // Dynamic entity updates via AasEntityManager.
    let mut mgr = AasEntityManager::new(64, world.num_areas());

    // Entity 10: moving health item near [50, 0, 24] -> must be ignored while moving.
    let moving_state = BotEntityState {
        entity_type: ET_ITEM,
        solid: SOLID_BBOX,
        origin: [52.0, 0.0, 24.0],
        model_index: 5,
        ..BotEntityState::default()
    };
    mgr.update_entity(&world, 10, &moving_state, 10.0)
        .expect("single update leaves origin != last_vis_origin");
    update_entity_items(&mut ai, &world, &mgr, 10.0);
    assert_eq!(
        ai.level_items()
            .iter()
            .filter(|li| li.entitynum != 0)
            .count(),
        0,
        "moving entity is not linked"
    );

    // Second update at same origin -> now stationary -> links to static health item!
    mgr.update_entity(&world, 10, &moving_state, 10.1)
        .expect("second update makes entity stationary");
    update_entity_items(&mut ai, &world, &mgr, 10.1);
    let linked = ai
        .level_items()
        .iter()
        .find(|li| li.entitynum == 10)
        .expect("entity 10 linked to static health");
    assert_eq!(linked.timeout, 0.0, "linked static item has no timeout");
    assert_eq!(linked.goalareanum, 1, "linked health in area 1");

    // Entity 11: dynamically dropped Rocket Launcher (modelindex=10) at [240, 0, 24].
    spawn_stationary_item_entity(&mut mgr, &world, 11, 10, [240.0, 0.0, 24.0], 10.1);
    // Entity 12: dropped Rocket Launcher in jump-pad Area 4 ([-50, 0, 24]) -> MUST be skipped!
    spawn_stationary_item_entity(&mut mgr, &world, 12, 10, [-50.0, 0.0, 24.0], 10.1);

    update_entity_items(&mut ai, &world, &mgr, 10.1);
    let dropped_rl = get_level_item_goal(&ai, -1, "Rocket Launcher")
        .expect("dropped Rocket Launcher registered");
    assert_eq!(
        dropped_rl.flags,
        GFL_ITEM | GFL_DROPPED,
        "dropped item carries GFL_DROPPED"
    );
    assert_eq!(dropped_rl.entitynum, 11, "dropped entitynum is 11");
    assert_eq!(
        dropped_rl.number,
        ai.num_level_items() + 11,
        "dropped item number = numlevelitems + ent"
    );
    assert!(
        ai.level_items().iter().all(|li| li.entitynum != 12),
        "item dropped into jump pad area is ignored"
    );

    // Reuse entity 11 for a Quad Damage (modelindex=20) -> replaces old Rocket Launcher!
    spawn_stationary_item_entity(&mut mgr, &world, 11, 20, [240.0, 0.0, 24.0], 15.0);
    update_entity_items(&mut ai, &world, &mgr, 15.0);
    assert_eq!(
        get_level_item_goal(&ai, -1, "Rocket Launcher"),
        None,
        "reused entity removes old Rocket Launcher"
    );
    let dropped_quad =
        get_level_item_goal(&ai, -1, "Quad Damage").expect("reused entity now Quad Damage");
    assert_eq!(dropped_quad.entitynum, 11, "reused entity is now Quad");

    // Advance time past timeout (15.0 + 30.0 = 45.0) after invalidating entity 11.
    mgr.invalidate_entities();
    update_entity_items(&mut ai, &world, &mgr, 15.0 + DROPPED_ITEM_TIMEOUT + 1.0);
    assert_eq!(
        get_level_item_goal(&ai, -1, "Quad Damage"),
        None,
        "dropped Quad Damage expired after timeout"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end test for LTG/NBG selection, avoid rotation, roam, dropped bonus, and detour"
)]
fn choose_ltg_and_nbg_items_with_fuzzy_weights_travel_time_avoid_roam_and_detour() {
    let world = corridor_aas_world();
    let config = synthetic_item_config();
    let weights = synthetic_weight_config();

    let mut ai = GoalAi::with_config(config);
    let entity_str = r#"
{ "classname" "item_health" "origin" "60 0 24" }
{ "classname" "item_armor_body" "origin" "150 0 24" }
{ "classname" "weapon_rocketlauncher" "origin" "250 0 24" }
{ "classname" "item_botroam" "origin" "260 0 24" "weight" "5" }
{ "classname" "item_quad" "origin" "160 0 24" "notfree" "1" }
"#;
    init_level_items(&mut ai, entity_str, &world, None);

    let mut mgr = AasEntityManager::new(64, world.num_areas());
    // Link health (ent 1, model 5), armor (ent 2, model 6), rocket launcher (ent 3, model 10).
    // Note: item_botroam has no entity (entitynum = 0), and Quad is notfree=1.
    spawn_stationary_item_entity(&mut mgr, &world, 1, 5, [60.0, 0.0, 24.0], 10.0);
    spawn_stationary_item_entity(&mut mgr, &world, 2, 6, [150.0, 0.0, 24.0], 10.0);
    spawn_stationary_item_entity(&mut mgr, &world, 3, 10, [250.0, 0.0, 24.0], 10.0);
    update_entity_items(&mut ai, &world, &mgr, 10.0);

    let mut routing = AasRouting::new(&world);
    let mut gs = BotGoalState::new(0);
    gs.set_item_weights(ai.config().expect("config"), weights);

    // Inventory: low health (20 -> weight 200), 0 armor (weight 150), no RL (weight 300).
    // Bot starts in Area 1 at [50, 0, 24] -> same area as health (t = 1!),
    // while armor is in Area 2 (t > 50) and RL is in Area 3 (t > 150).
    // health score = 200 / 0.01 = 20000 >> armor / RL!
    let mut inv = vec![0_i32; 16];
    inv[1] = 20; // low health

    let picked1 = choose_ltg_item(
        &ai,
        &mut gs,
        &world,
        &mut routing,
        [50.0, 0.0, 24.0],
        &inv,
        TFL_DEFAULT,
        10.0,
    );
    assert!(picked1, "first LTG selection succeeds");
    let g1 = get_top_goal(&gs).expect("top goal after first LTG");
    assert_eq!(
        ai.goal_name(g1.number),
        Some("25 Health"),
        "picks close high-weight health"
    );
    assert_eq!(g1.flags, GFL_ITEM, "static item goal flags");
    assert_f32_near(
        avoid_goal_time(&gs, g1.number, 10.0),
        30.0,
        1e-5,
        "health added to avoid goals for its 30s respawn time",
    );

    // Second LTG selection immediately at t=10.0: health is avoided, so bot picks armor or RL!
    // Armor (Area 2, w=150, t~65 -> score ~230) vs RL (Area 3, w=300, t~165 -> score ~181): armor wins!
    let picked2 = choose_ltg_item(
        &ai,
        &mut gs,
        &world,
        &mut routing,
        [50.0, 0.0, 24.0],
        &inv,
        TFL_DEFAULT,
        10.0,
    );
    assert!(picked2, "second LTG selection succeeds");
    let g2 = get_top_goal(&gs).expect("top goal after second LTG");
    assert_eq!(
        ai.goal_name(g2.number),
        Some("Heavy Armor"),
        "skips avoided health and picks Heavy Armor next"
    );
    assert_eq!(
        get_second_goal(&gs).map(|g| g.number),
        Some(g1.number),
        "previous goal remains second on stack"
    );

    // Third LTG selection: both health and armor avoided -> picks Rocket Launcher!
    let picked3 = choose_ltg_item(
        &ai,
        &mut gs,
        &world,
        &mut routing,
        [50.0, 0.0, 24.0],
        &inv,
        TFL_DEFAULT,
        10.0,
    );
    assert!(picked3, "third LTG selection succeeds");
    let g3 = get_top_goal(&gs).expect("top goal after third LTG");
    assert_eq!(
        ai.goal_name(g3.number),
        Some("Rocket Launcher"),
        "picks Rocket Launcher third"
    );
    assert_f32_near(
        avoid_goal_time(&gs, g3.number, 10.0),
        AVOID_MINIMUM_TIME,
        1e-5,
        "RL respawn 5s clamped to AVOID_MINIMUM_TIME",
    );

    // Fourth LTG selection: all 3 linked items avoided -> picks item_botroam (entitynum == 0)!
    let picked4 = choose_ltg_item(
        &ai,
        &mut gs,
        &world,
        &mut routing,
        [50.0, 0.0, 24.0],
        &inv,
        TFL_DEFAULT,
        10.0,
    );
    assert!(picked4, "fourth LTG selection picks item_botroam");
    let g4 = get_top_goal(&gs).expect("top goal after fourth LTG");
    assert_eq!(
        ai.goal_name(g4.number),
        Some("Bot Roam Goal"),
        "item_botroam selected even with entitynum == 0"
    );
    assert_eq!(
        g4.flags,
        GFL_ITEM | GFL_ROAM,
        "roam goal carries GFL_ITEM | GFL_ROAM"
    );

    // Test NBG detour check!
    // Reset stack & avoid goals; bot is in Area 1 ([50, 0, 24]) heading to LTG in Area 3 (RL).
    // Armor is in Area 2 (on the way: t(A1->A2) ~ 65, t(A2->A3) ~ 115 <= t(A1->A3) ~ 165).
    // Health is in Area 1 (t(A1->A1) = 1, t(A1->A3) ~ 165 <= ltg_time ~ 165).
    // Now test bot in Area 2 ([150, 0, 24]) heading to LTG in Area 3 (RL, ltg_time ~ 115):
    // - Health in Area 1 is BACKWARDS: t(A1->A3) ~ 165 > ltg_time ~ 115 -> MUST BE REJECTED!
    // - Armor in Area 2 is right here: t(A2->A2) = 1 < maxtime=80 and t(A2->A3) <= ltg_time -> PICKED!
    gs.reset();
    let rl_goal = get_level_item_goal(&ai, -1, "Rocket Launcher").expect("RL goal");

    // Make health weight huge (200) and armor weight 0 (inv[2] = 200 -> default 10, so let's avoid armor)
    // to prove health in Area 1 is rejected purely because of the backwards detour!
    let armor_goal = get_level_item_goal(&ai, -1, "Heavy Armor").expect("armor goal");
    add_avoid_goal_time(&mut gs, armor_goal.number, 30.0, 10.0);
    add_avoid_goal_time(&mut gs, rl_goal.number, 30.0, 10.0);

    let nbg_backwards = choose_nbg_item(
        &ai,
        &mut gs,
        &world,
        &mut routing,
        [150.0, 0.0, 24.0],
        &inv,
        TFL_DEFAULT,
        Some(&rl_goal),
        80.0, // health in Area 1 is ~65 (< 80), so travel time fits maxtime, only detour rejects it!
        10.0,
    );
    assert!(
        !nbg_backwards,
        "NBG rejects backwards health in Area 1 because t(A1->A3) > t(A2->A3)"
    );

    // Remove armor from avoid goals -> bot at [120, 0, 24] heading to RL in Area 3 passes
    // Heavy Armor at [150, 0, ...] on the way (detour_time < ltg_time) and within maxtime!
    remove_from_avoid_goals(&mut gs, armor_goal.number, 10.0);
    let nbg_on_way = choose_nbg_item(
        &ai,
        &mut gs,
        &world,
        &mut routing,
        [120.0, 0.0, 24.0],
        &inv,
        TFL_DEFAULT,
        Some(&rl_goal),
        80.0,
        10.0,
    );
    assert!(nbg_on_way, "NBG picks on-the-way Heavy Armor in Area 2");
    assert_eq!(
        get_top_goal(&gs).and_then(|g| ai.goal_name(g.number)),
        Some("Heavy Armor"),
        "NBG top goal is Heavy Armor"
    );

    // Spawn a dropped Quad in Area 1 ([40, 0, 24]): dropped items bypass the detour check
    // AND get +DEFAULT_DROPPED_WEIGHT bonus AND AVOID_DROPPED_TIME!
    spawn_stationary_item_entity(&mut mgr, &world, 20, 20, [40.0, 0.0, 24.0], 10.0);
    update_entity_items(&mut ai, &world, &mgr, 10.0);
    assert_f32_near(
        ai.dropped_weight(),
        DEFAULT_DROPPED_WEIGHT,
        1e-5,
        "default dropped weight",
    );

    let nbg_dropped = choose_nbg_item(
        &ai,
        &mut gs,
        &world,
        &mut routing,
        [150.0, 0.0, 24.0],
        &inv,
        TFL_DEFAULT,
        Some(&rl_goal),
        200.0,
        10.0,
    );
    assert!(
        nbg_dropped,
        "dropped Quad in Area 1 bypasses detour check in NBG"
    );
    let dropped_goal = get_top_goal(&gs).expect("dropped Quad top goal");
    assert_eq!(
        dropped_goal.flags,
        GFL_ITEM | GFL_DROPPED,
        "dropped Quad carries GFL_DROPPED"
    );
    assert_f32_near(
        avoid_goal_time(&gs, dropped_goal.number, 10.0),
        AVOID_DROPPED_TIME,
        1e-5,
        "dropped goal uses AVOID_DROPPED_TIME",
    );

    // Verify lastreachabilityarea fallback when origin temporarily moves into solid (z = -50).
    let last_area = gs.lastreachabilityarea;
    assert_eq!(last_area, 2, "remembered last reachability area 2");
    reset_avoid_goals(&mut gs);
    let picked_from_solid = choose_ltg_item(
        &ai,
        &mut gs,
        &world,
        &mut routing,
        [150.0, 0.0, -50.0],
        &inv,
        TFL_DEFAULT,
        10.0,
    );
    assert!(
        picked_from_solid,
        "falls back to lastreachabilityarea when origin is in solid"
    );
}

#[test]
fn goal_ai_handle_lifecycle_gametype_flags_and_fuzzy_evolution() {
    let world = corridor_aas_world();
    let config = synthetic_item_config();
    let weights = synthetic_weight_config();

    let mut ai = GoalAi::with_config(config);
    let entity_str = r#"
{ "classname" "item_health" "origin" "50 0 24" "notsingle" "1" }
{ "classname" "item_quad" "origin" "150 0 24" "notfree" "1" }
"#;
    init_level_items(&mut ai, entity_str, &world, None);

    // Check handle allocation & bounds.
    assert_eq!(GoalStateHandle::from_raw(0), None, "0 is invalid handle");
    assert_eq!(GoalStateHandle::from_raw(-1), None, "-1 is invalid handle");
    assert_eq!(GoalStateHandle::from_raw(65), None, "65 is invalid handle");

    let h1 = ai.alloc_goal_state(0).expect("alloc h1");
    let h2 = ai.alloc_goal_state(1).expect("alloc h2");
    let h3 = ai.alloc_goal_state(2).expect("alloc h3");
    assert_eq!(ai.active_goal_state_count(), 3, "3 active goal states");

    ai.set_item_weights(h1, weights.clone())
        .expect("set weights h1");
    ai.set_item_weights(h2, weights.clone())
        .expect("set weights h2");
    ai.set_item_weights(h3, weights).expect("set weights h3");

    let mut prng = 12345_i32;
    ai.interbreed_goal_fuzzy_logic(h1, h2, h3, &mut prng)
        .expect("interbreed goal fuzzy logic");
    ai.mutate_goal_fuzzy_logic(h3, 0.5, &mut prng)
        .expect("mutate goal fuzzy logic");

    // Verify GT_SINGLE_PLAYER filters IFL_NOTSINGLE and allows notfree items.
    ai.set_gametype(GT_SINGLE_PLAYER);
    assert_eq!(
        ai.get_level_item_goal(-1, "25 Health"),
        None,
        "notsingle filtered in GT_SINGLE_PLAYER"
    );
    let quad_sp = ai
        .get_level_item_goal(-1, "Quad Damage")
        .expect("notfree Quad allowed in GT_SINGLE_PLAYER");
    assert_eq!(quad_sp.areanum, 2, "Quad in area 2");

    // Link Quad via entity manager and select with undecided fuzzy mode.
    let mut mgr = AasEntityManager::new(64, world.num_areas());
    spawn_stationary_item_entity(&mut mgr, &world, 5, 20, [150.0, 0.0, 24.0], 1.0);
    ai.update_entity_items(&world, &mgr, 1.0);

    let mut routing = AasRouting::new(&world);
    let picked = ai.choose_ltg_item_undecided(
        h3,
        &world,
        &mut routing,
        [50.0, 0.0, 24.0],
        &[0; 16],
        TFL_DEFAULT,
        1.0,
        &mut prng,
    );
    assert!(picked, "undecided LTG selects Quad in single player");

    let stack_dump = ai.dump_goal_stack(h3);
    assert_eq!(
        stack_dump,
        vec![(1, "Quad Damage".to_string())],
        "dump_goal_stack reports active goal"
    );
    let avoid_dump = ai.dump_avoid_goals(h3, 1.0);
    assert_eq!(avoid_dump.len(), 1, "dump_avoid_goals reports 1 avoid goal");
    assert_eq!(avoid_dump[0].0, "Quad Damage", "avoid dump item name");

    // Reset preserves item weights while clearing stack and avoid goals.
    ai.reset_goal_state(h3).expect("reset h3");
    assert_eq!(ai.get_top_goal(h3), None, "stack cleared by reset");
    assert!(
        ai.dump_avoid_goals(h3, 1.0).is_empty(),
        "avoid goals cleared by reset"
    );
    assert!(
        ai.goal_state(h3)
            .expect("h3 allocated")
            .itemweightconfig
            .is_some(),
        "reset preserves item weights"
    );

    ai.free_item_weights(h3).expect("free weights h3");
    assert!(
        ai.goal_state(h3)
            .expect("h3 allocated")
            .itemweightconfig
            .is_none(),
        "free_item_weights clears weights"
    );

    ai.free_goal_state(h1).expect("free h1");
    assert!(
        matches!(
            ai.free_goal_state(h1),
            Err(GoalError::InvalidGoalState { .. })
        ),
        "double free returns InvalidGoalState"
    );

    ai.shutdown();
    assert_eq!(ai.active_goal_state_count(), 0, "shutdown frees all states");
    assert!(ai.config().is_none(), "shutdown clears item config");
    assert!(ai.level_items().is_empty(), "shutdown clears level items");
}

// ============================================================================
// Real Quake III Arena asset tests (`/mnt/TOSHIBA2TB/Games/q3a/baseq3`)
// ============================================================================

fn open_q3_paks() -> Option<Arc<PakSet>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!("skipping real Q3A ai_goal asset test: {DEFAULT_BASEDIR} missing");
        return None;
    }
    Some(Arc::new(PakSet::open(basedir).unwrap_or_else(|err| {
        panic!("open local baseq3 PK3 archives: {err}")
    })))
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies every Q3A item category parsed from real botfiles/items.c"
)]
fn real_q3a_items_c_parses_all_item_categories() {
    let Some(paks) = open_q3_paks() else {
        return;
    };

    let config = ItemConfig::load_from_pak(&paks, "items.c")
        .expect("parse real botfiles/items.c with #include \"inv.h\"");
    let config_full_path = ItemConfig::load_from_pak(&paks, "botfiles/items.c")
        .expect("parse real botfiles/items.c via explicit path");
    assert_eq!(
        config, config_full_path,
        "items.c and botfiles/items.c must parse identically"
    );

    assert!(
        config.num_items() >= 40,
        "expected >= 40 Q3A items in botfiles/items.c, got {}",
        config.num_items()
    );

    // Verify sequential item numbering and non-empty classnames.
    for (idx, item) in config.items.iter().enumerate() {
        assert_eq!(
            usize::try_from(item.number),
            Ok(idx),
            "item {} sequential number",
            item.classname
        );
        assert!(
            !item.classname.is_empty(),
            "item #{idx} has non-empty classname"
        );
        assert!(
            !item.name.is_empty(),
            "item {} has non-empty name",
            item.classname
        );
    }

    // Verify representative items from every Q3A category:
    // armor, health, weapon, ammo, powerup/holdable, flag, and botroam.
    let expected: &[(&str, &str, i32, f32)] = &[
        ("item_armor_shard", "Armor Shard", ITEM_ARMOR, 20.0),
        ("item_armor_combat", "Armor", ITEM_ARMOR, 20.0),
        ("item_armor_body", "Heavy Armor", ITEM_ARMOR, 20.0),
        ("item_health_small", "5 Health", ITEM_HEALTH, 30.0),
        ("item_health", "25 Health", ITEM_HEALTH, 30.0),
        ("item_health_large", "50 Health", ITEM_HEALTH, 30.0),
        ("item_health_mega", "Mega Health", ITEM_HEALTH, 30.0),
        ("weapon_gauntlet", "Gauntlet", ITEM_WEAPON, 30.0),
        ("weapon_shotgun", "Shotgun", ITEM_WEAPON, 30.0),
        ("weapon_machinegun", "Machinegun", ITEM_WEAPON, 30.0),
        (
            "weapon_grenadelauncher",
            "Grenade Launcher",
            ITEM_WEAPON,
            30.0,
        ),
        (
            "weapon_rocketlauncher",
            "Rocket Launcher",
            ITEM_WEAPON,
            30.0,
        ),
        ("weapon_lightning", "Lightning Gun", ITEM_WEAPON, 30.0),
        ("weapon_railgun", "Railgun", ITEM_WEAPON, 30.0),
        ("weapon_plasmagun", "Plasma Gun", ITEM_WEAPON, 30.0),
        ("weapon_bfg", "BFG10K", ITEM_WEAPON, 30.0),
        ("ammo_shells", "Shells", ITEM_AMMO, 30.0),
        ("ammo_bullets", "Bullets", ITEM_AMMO, 30.0),
        ("ammo_grenades", "Grenades", ITEM_AMMO, 30.0),
        ("ammo_cells", "Cells", ITEM_AMMO, 30.0),
        ("ammo_lightning", "Lightning", ITEM_AMMO, 30.0),
        ("ammo_rockets", "Rockets", ITEM_AMMO, 30.0),
        ("ammo_slugs", "Slugs", ITEM_AMMO, 30.0),
        ("ammo_bfg", "Bfg ammo", ITEM_AMMO, 30.0),
        (
            "holdable_teleporter",
            "Personal Teleporter",
            ITEM_POWERUP,
            60.0,
        ),
        ("holdable_medkit", "Medkit", ITEM_HEALTH, 30.0),
        ("item_quad", "Quad Damage", ITEM_POWERUP, 60.0),
        ("item_enviro", "Battle Suit", ITEM_POWERUP, 60.0),
        ("item_haste", "Speed", ITEM_POWERUP, 60.0),
        ("item_invisibility", "Invisibility", ITEM_POWERUP, 60.0),
        ("item_regen", "Regeneration", ITEM_POWERUP, 60.0),
        ("item_flight", "Flight", ITEM_POWERUP, 60.0),
        ("team_CTF_redflag", "Red Flag", ITEM_FLAG, 0.0),
        ("team_CTF_blueflag", "Blue Flag", ITEM_FLAG, 0.0),
        ("item_botroam", "Bot Roam Goal", ITEM_ROAM, 0.0),
    ];

    for &(classname, expected_name, expected_type, expected_respawn) in expected {
        let (_, item) = config
            .item_by_classname(classname)
            .unwrap_or_else(|| panic!("expected item '{classname}' in real botfiles/items.c"));
        assert_eq!(
            item.name, expected_name,
            "{classname}: unexpected display name"
        );
        assert_eq!(
            item.item_type, expected_type,
            "{classname}: unexpected item_type"
        );
        assert_f32_near(
            item.respawntime,
            expected_respawn,
            1e-4,
            &format!("{classname}: respawntime"),
        );
        assert_vec3_near(
            item.mins,
            [-15.0, -15.0, -15.0],
            1e-4,
            &format!("{classname}: mins"),
        );
        assert_vec3_near(
            item.maxs,
            [15.0, 15.0, 15.0],
            1e-4,
            &format!("{classname}: maxs"),
        );
        if classname != "item_botroam" {
            assert!(
                item.modelindex > 0,
                "{classname}: expected resolved non-zero MODELINDEX from inv.h, got {}",
                item.modelindex
            );
            assert!(
                item.index > 0,
                "{classname}: expected resolved non-zero INVENTORY index from inv.h, got {}",
                item.index
            );
        }
    }

    // Cross-check item_weight_index against real Sarge weights.
    let paks_for_weights = Arc::clone(&paks);
    let sarge_weights = read_weight_config("bots/sarge_i.c", move |path| {
        paks_for_weights.read_file(path).ok().flatten()
    })
    .expect("parse real botfiles/bots/sarge_i.c");
    let weight_idx = item_weight_index(&sarge_weights, &config);
    assert_eq!(
        weight_idx.len(),
        config.num_items(),
        "item_weight_index matches item count"
    );
    let (rl_idx, _) = config
        .item_by_classname("weapon_rocketlauncher")
        .expect("weapon_rocketlauncher in items.c");
    assert!(
        weight_idx[rl_idx].is_some(),
        "Sarge has a fuzzy weight for weapon_rocketlauncher"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "full end-to-end q3dm1 + Sarge pipeline from BSP/AAS/items/weights to LTG/NBG/LOS"
)]
fn real_q3a_q3dm1_sarge_init_level_items_and_choose_ltg_nbg() {
    let Some(paks) = open_q3_paks() else {
        return;
    };

    // Load real q3dm1 BSP + AAS (with BSP checksum verification) + items.c + sarge_i.c.
    let bsp_bytes = paks.load_bsp("q3dm1").expect("load maps/q3dm1.bsp");
    let clip_map = ClipMap::load(&bsp_bytes).expect("parse maps/q3dm1.bsp ClipMap");
    let world = AasWorld::load_map_from_pak(&paks, "q3dm1", MapChecksumMode::VerifyAgainstBsp)
        .expect("load & verify maps/q3dm1.aas");
    let mut routing = AasRouting::new(&world);

    let mut ai = GoalAi::new();
    ai.setup_from_pak(&paks, "items.c")
        .expect("load real botfiles/items.c");

    // Initialize level items and info entities from q3dm1.bsp.
    ai.init_level_items(&clip_map.entity_string, &world, Some(&clip_map));

    assert_eq!(
        ai.map_locations().len(),
        12,
        "q3dm1 has 12 target_location entities"
    );
    for loc_name in ["Courtyard", "Antechamber", "Hallway", "Mouth"] {
        let loc_goal = ai
            .get_map_location_goal(loc_name)
            .unwrap_or_else(|| panic!("expected target_location '{loc_name}' on q3dm1"));
        assert!(
            loc_goal.areanum > 0,
            "q3dm1 location '{loc_name}' should map to a valid AAS area, got {}",
            loc_goal.areanum
        );
    }

    // q3dm1 has 18 pickup items (6 shards, 1 red armor, 4 25h, 1 50h, 3 weapons, 3 ammo).
    assert_eq!(
        ai.num_level_items(),
        18,
        "q3dm1 should initialize 18 static level items"
    );
    let reachable_count = ai
        .level_items()
        .iter()
        .filter(|li| li.goalareanum > 0)
        .count();
    assert_eq!(
        reachable_count, 18,
        "all 18 q3dm1 level items should resolve to reachable AAS areas"
    );

    // Verify specific q3dm1 items can be queried via get_level_item_goal.
    let rl = ai
        .get_level_item_goal(-1, "Rocket Launcher")
        .expect("q3dm1 has Rocket Launcher");
    assert!(rl.areanum > 0, "q3dm1 RL has valid area");
    let plasma = ai
        .get_level_item_goal(-1, "Plasma Gun")
        .expect("q3dm1 has Plasma Gun");
    assert!(plasma.areanum > 0, "q3dm1 Plasma Gun has valid area");
    let armor = ai
        .get_level_item_goal(-1, "Heavy Armor")
        .expect("q3dm1 has Heavy Armor");
    assert!(armor.areanum > 0, "q3dm1 Heavy Armor has valid area");

    // Count all 6 Armor Shards via cursor iteration.
    let mut shard_count = 0_usize;
    let mut cursor = -1_i32;
    while let Some(shard_goal) = ai.get_level_item_goal(cursor, "Armor Shard") {
        shard_count += 1;
        cursor = shard_goal.number;
    }
    assert_eq!(shard_count, 6, "q3dm1 has 6 Armor Shards");

    // Simulate server spawning the 18 map items into AasEntityManager and linking them.
    let mut entities = AasEntityManager::new(1024, world.num_areas());
    let cfg = ai.config().expect("item config loaded");
    let item_spawns: Vec<(usize, i32, [f32; 3])> = ai
        .level_items()
        .iter()
        .enumerate()
        .map(|(idx, li)| {
            let model_index = cfg.items[li.iteminfo].modelindex;
            (100 + idx, model_index, li.origin)
        })
        .collect();
    let aas_time = 10.0_f32;
    for (ent_num, model_index, origin) in item_spawns {
        spawn_stationary_item_entity(
            &mut entities,
            &world,
            ent_num,
            model_index,
            origin,
            aas_time,
        );
    }
    ai.update_entity_items(&world, &entities, aas_time);

    assert!(
        ai.level_items().iter().all(|li| li.entitynum >= 100),
        "all 18 static q3dm1 items should link to spawned ET_ITEM entities"
    );

    // Allocate Sarge's goal state and load real botfiles/bots/sarge_i.c weights.
    let sarge = ai.alloc_goal_state(0).expect("alloc Sarge goal state");
    let paks_for_sarge = Arc::clone(&paks);
    ai.load_item_weights(sarge, "bots/sarge_i.c", move |path| {
        paks_for_sarge.read_file(path).ok().flatten()
    })
    .expect("load real botfiles/bots/sarge_i.c");

    // Pick a real info_player_deathmatch spawn from q3dm1.bsp.
    let bsp_ents = parse_bsp_entities(&clip_map.entity_string);
    let spawn_origin = bsp_ents
        .iter()
        .find(|e| e.classname() == Some("info_player_deathmatch"))
        .and_then(|e| e.vec3_value("origin"))
        .expect("q3dm1 has info_player_deathmatch spawn");

    // Sarge fresh-spawn inventory (matching botfiles/inv.h: INVENTORY_HEALTH=2,
    // INVENTORY_MACHINEGUN=6, INVENTORY_BULLETS=19).
    let mut inv = vec![0_i32; 64];
    inv[2] = 100; // INVENTORY_HEALTH
    inv[6] = 1; // INVENTORY_MACHINEGUN
    inv[19] = 50; // INVENTORY_BULLETS

    let chose_ltg = ai.choose_ltg_item(
        sarge,
        &world,
        &mut routing,
        spawn_origin,
        &inv,
        TFL_DEFAULT,
        aas_time,
    );
    assert!(chose_ltg, "Sarge must choose a valid LTG item on q3dm1");

    let spawn_area_raw = ai
        .goal_state(sarge)
        .expect("Sarge goal state allocated")
        .lastreachabilityarea;
    let spawn_area = world
        .area_id(spawn_area_raw)
        .expect("Sarge spawn resolved to a valid reachable AAS area");

    let ltg = ai.get_top_goal(sarge).expect("Sarge LTG pushed onto stack");
    assert!(
        ltg.areanum > 0,
        "Sarge LTG has valid AAS area: {}",
        ltg.areanum
    );
    assert_eq!(ltg.flags, GFL_ITEM, "Sarge LTG is a static item goal");
    assert!(ltg.entitynum >= 100, "Sarge LTG linked to an entity");
    assert!(
        ltg.origin.iter().all(|v| v.is_finite()),
        "Sarge LTG origin is finite"
    );
    let ltg_name = ai
        .goal_name(ltg.number)
        .expect("Sarge LTG has display name");
    assert!(!ltg_name.is_empty(), "Sarge LTG name is non-empty");

    let ltg_area = world
        .area_id(ltg.areanum)
        .expect("Sarge LTG area exists in q3dm1.aas");
    let travel_time =
        routing.area_travel_time_to_goal_area(spawn_area, spawn_origin, ltg_area, TFL_DEFAULT);
    assert!(
        travel_time > 0,
        "Sarge LTG '{ltg_name}' (area {}) must be reachable from spawn area {} (t={travel_time})",
        ltg.areanum,
        spawn_area
    );
    assert!(
        ai.avoid_goal_time(sarge, ltg.number, aas_time) >= AVOID_MINIMUM_TIME,
        "chosen LTG added to Sarge's avoid goals"
    );
    assert!(
        touching_goal(ltg.origin, &ltg),
        "bot standing at LTG origin touches the goal"
    );

    // Choosing a second LTG immediately must pick a distinct item because the first is avoided.
    let chose_ltg2 = ai.choose_ltg_item(
        sarge,
        &world,
        &mut routing,
        spawn_origin,
        &inv,
        TFL_DEFAULT,
        aas_time,
    );
    assert!(chose_ltg2, "Sarge selects a second distinct LTG on q3dm1");
    let ltg2 = ai.get_top_goal(sarge).expect("second LTG on top");
    assert_ne!(
        ltg2.number, ltg.number,
        "avoid-goal tracking prevents selecting the same LTG twice in a row"
    );
    assert_eq!(
        ai.get_second_goal(sarge).map(|g| g.number),
        Some(ltg.number),
        "first LTG is now second on stack"
    );

    // Run choose_nbg_item toward ltg with generous maxtime; if an on-the-way item exists,
    // verify it is also valid and reachable.
    if ai.choose_nbg_item(
        sarge,
        &world,
        &mut routing,
        spawn_origin,
        &inv,
        TFL_DEFAULT,
        Some(&ltg),
        500.0,
        aas_time,
    ) {
        let nbg = ai.get_top_goal(sarge).expect("NBG on top of stack");
        assert!(nbg.areanum > 0, "NBG has valid AAS area");
        assert_ne!(nbg.number, ltg.number, "NBG differs from avoided LTG");
    }

    // Verify visibility/staleness check on real q3dm1 ClipMap geometry:
    // Eye right above the LTG has clear LOS; fresh entity -> false, stale -> true.
    let close_eye = [ltg.origin[0], ltg.origin[1], ltg.origin[2] + 24.0];
    assert!(
        !item_goal_in_vis_but_not_visible(
            0,
            close_eye,
            [0.0; 3],
            &ltg,
            &world,
            Some(&clip_map),
            &entities,
            aas_time,
        ),
        "fresh q3dm1 item in clear LOS is visible"
    );
    assert!(
        item_goal_in_vis_but_not_visible(
            0,
            close_eye,
            [0.0; 3],
            &ltg,
            &world,
            Some(&clip_map),
            &entities,
            aas_time + 2.0,
        ),
        "stale q3dm1 item in clear LOS flagged as in-vis-but-not-visible"
    );
}
