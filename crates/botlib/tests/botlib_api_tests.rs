//! Comprehensive unit and real-Q3A end-to-end tests for `botlib_api`
//! (`code/botlib/be_interface.c`, `code/botlib/be_ea.c`, `BotInputToUserCommand`).

use std::error::Error;
use std::path::Path;

use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_entity::{BotEntityState, ET_ITEM, SOLID_BBOX};
use ioq3_botlib::aas_file::AAS_VERSION;
use ioq3_botlib::aas_route::RoutingAreaState;
use ioq3_botlib::aas_world::{
    AREA_GROUNDED, AasWorld, AreaId, PRESENCE_CROUCH, PRESENCE_NORMAL, TFL_DEFAULT, TRAVEL_WALK,
};
use ioq3_botlib::ai_chat::{
    CHARACTERISTIC_CHAT_FILE, CHARACTERISTIC_CHAT_NAME, CHARACTERISTIC_ITEMWEIGHTS,
    CHARACTERISTIC_NAME, CHARACTERISTIC_WEAPONWEIGHTS,
};
use ioq3_botlib::ai_chat_engine::{
    CHAT_ALL, CHAT_GENDERMALE, CHAT_TEAM, CHAT_TELL, ChatCommand, ChatStateHandle,
};
use ioq3_botlib::ai_goal::{GoalError, GoalStateHandle, ItemConfig, parse_bsp_entities};
use ioq3_botlib::ai_move::{BotInitMove, MFL_ONGROUND, MoveActions, MoveError, MoveStateHandle};
use ioq3_botlib::ai_weap::{WeaponStateHandle, WeaponWeightEvaluator};
use ioq3_botlib::ai_weight::read_weight_config_from_str;
use ioq3_botlib::botlib_api::{
    ACTION_AFFIRMATIVE, ACTION_ATTACK, ACTION_CROUCH, ACTION_DELAYEDJUMP, ACTION_FOLLOWME,
    ACTION_GESTURE, ACTION_GETFLAG, ACTION_GUARDBASE, ACTION_JUMP, ACTION_JUMPEDLASTFRAME,
    ACTION_MOVEBACK, ACTION_MOVEDOWN, ACTION_MOVEFORWARD, ACTION_MOVELEFT, ACTION_MOVERIGHT,
    ACTION_MOVEUP, ACTION_NEGATIVE, ACTION_PATROL, ACTION_RESPAWN, ACTION_TALK, ACTION_USE,
    ACTION_WALK, BLERR_CANNOTLOADITEMCONFIG, BLERR_INVALIDENTITYNUMBER, BLERR_LIBRARYNOTSETUP,
    BLERR_NOAASFILE, BOTLIB_API_VERSION, BUTTON_AFFIRMATIVE, BUTTON_ATTACK, BUTTON_FOLLOWME,
    BUTTON_GESTURE, BUTTON_GETFLAG, BUTTON_GUARDBASE, BUTTON_NEGATIVE, BUTTON_PATROL, BUTTON_TALK,
    BUTTON_USE_HOLDABLE, BUTTON_WALKING, BotDecisionInput, BotInput, BotLib, BotLibError,
    DEFAULT_MAX_ENTITIES, EaClientCommand, ElementaryActions, FuzzyWeaponWeights, MAX_BOT_CLIENTS,
    MAX_USERMOVE, angle_to_short, bot_input_to_usercmd,
};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{angle_vectors, dot_product, vector_length};

const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";

fn assert_f32_near(actual: f32, expected: f32, tol: f32, context: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{context}: expected {expected} +/- {tol}, got {actual}"
    );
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

fn make_area_settings(
    cluster_area_num: i32,
    num_reachable_areas: i32,
    first_reachable_area: i32,
) -> AasAreaSettings {
    AasAreaSettings {
        contents: 0,
        area_flags: AREA_GROUNDED,
        presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
        cluster: 1,
        cluster_area_num,
        num_reachable_areas,
        first_reachable_area,
    }
}

fn make_walk_reach(area_num: i32, start: [f32; 3], end: [f32; 3]) -> AasReachability {
    AasReachability {
        area_num,
        face_num: 0,
        edge_num: 0,
        start,
        end,
        travel_type: TRAVEL_WALK,
        travel_time: 40,
    }
}

/// Two grounded areas split along `x = 100`, solid for `z <= 0`.
fn synthetic_corridor_world() -> AasWorld {
    let data = AasData {
        version: AAS_VERSION,
        bsp_checksum: 0,
        bboxes: vec![AasBBox::default()],
        vertices: vec![[0.0; 3]],
        planes: vec![
            AasPlane {
                normal: [0.0, 0.0, 1.0],
                dist: 0.0,
                plane_type: 2,
            },
            AasPlane {
                normal: [0.0, 0.0, -1.0],
                dist: 0.0,
                plane_type: 2,
            },
            AasPlane {
                normal: [1.0, 0.0, 0.0],
                dist: 100.0,
                plane_type: 0,
            },
            AasPlane {
                normal: [-1.0, 0.0, 0.0],
                dist: -100.0,
                plane_type: 0,
            },
        ],
        edges: vec![AasEdge::default()],
        edge_index: vec![0],
        faces: vec![AasFace::default()],
        face_index: vec![0],
        areas: vec![
            AasArea::default(),
            make_area(
                1,
                [-200.0, -200.0, 0.0],
                [100.0, 200.0, 200.0],
                [0.0, 0.0, 24.0],
            ),
            make_area(
                2,
                [100.0, -200.0, 0.0],
                [400.0, 200.0, 200.0],
                [250.0, 0.0, 24.0],
            ),
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            make_area_settings(0, 1, 1),
            make_area_settings(1, 1, 2),
        ],
        reachability: vec![
            AasReachability::default(),
            make_walk_reach(2, [96.0, 0.0, 24.0], [104.0, 0.0, 24.0]),
            make_walk_reach(1, [104.0, 0.0, 24.0], [96.0, 0.0, 24.0]),
        ],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: 0,
                children: [2, 0],
            },
            AasNode {
                plane_num: 2,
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
    AasWorld::from_data(data)
        .unwrap_or_else(|err| panic!("synthetic corridor world must validate: {err}"))
}

fn setup_synthetic_botlib_with_item() -> BotLib {
    let mut botlib = BotLib::new();
    botlib
        .setup()
        .unwrap_or_else(|err| panic!("setup BotLib: {err}"));

    let item_cfg = ItemConfig::load_from_str(
        "synthetic_items.c",
        r#"
iteminfo "item_health_large"
{
    name "50 Health"
    model "models/powerups/health/large_cross.md3"
    modelindex 12
    type 3
    index 2
    respawntime 35
    mins {-15, -15, -15}
    maxs {15, 15, 15}
}
"#,
    )
    .unwrap_or_else(|err| panic!("parse synthetic item config: {err}"));
    botlib.goal_ai_mut().set_config(item_cfg);

    let world = synthetic_corridor_world();
    botlib
        .load_world(world, None)
        .unwrap_or_else(|err| panic!("load synthetic world: {err}"));

    let entity_lump = r#"
{
"classname" "item_health_large"
"origin" "250 0 24"
}
"#;
    if let Some(world_copy) = botlib.aas_world().cloned() {
        botlib
            .goal_ai_mut()
            .init_level_items(entity_lump, &world_copy, None);
    }
    botlib
}

// =========================================================================
// ElementaryActions tests (`be_ea.c`)
// =========================================================================

#[test]
fn ea_constants_match_botlib_header() {
    assert_eq!(BOTLIB_API_VERSION, 2, "BOTLIB_API_VERSION must be 2");
    assert_eq!(MAX_BOT_CLIENTS, 64, "MAX_BOT_CLIENTS must be 64");
    assert_eq!(
        DEFAULT_MAX_ENTITIES, 1024,
        "DEFAULT_MAX_ENTITIES must be 1024"
    );
    assert_f32_near(MAX_USERMOVE, 400.0, 1e-6, "MAX_USERMOVE");

    assert_eq!(ACTION_ATTACK, 0x0000_0001, "ACTION_ATTACK");
    assert_eq!(ACTION_USE, 0x0000_0002, "ACTION_USE");
    assert_eq!(ACTION_RESPAWN, 0x0000_0008, "ACTION_RESPAWN");
    assert_eq!(ACTION_JUMP, 0x0000_0010, "ACTION_JUMP");
    assert_eq!(ACTION_MOVEUP, 0x0000_0020, "ACTION_MOVEUP");
    assert_eq!(ACTION_CROUCH, 0x0000_0080, "ACTION_CROUCH");
    assert_eq!(ACTION_MOVEDOWN, 0x0000_0100, "ACTION_MOVEDOWN");
    assert_eq!(ACTION_MOVEFORWARD, 0x0000_0200, "ACTION_MOVEFORWARD");
    assert_eq!(ACTION_MOVEBACK, 0x0000_0800, "ACTION_MOVEBACK");
    assert_eq!(ACTION_MOVELEFT, 0x0000_1000, "ACTION_MOVELEFT");
    assert_eq!(ACTION_MOVERIGHT, 0x0000_2000, "ACTION_MOVERIGHT");
    assert_eq!(ACTION_DELAYEDJUMP, 0x0000_8000, "ACTION_DELAYEDJUMP");
    assert_eq!(ACTION_TALK, 0x0001_0000, "ACTION_TALK");
    assert_eq!(ACTION_GESTURE, 0x0002_0000, "ACTION_GESTURE");
    assert_eq!(ACTION_WALK, 0x0008_0000, "ACTION_WALK");
    assert_eq!(ACTION_AFFIRMATIVE, 0x0010_0000, "ACTION_AFFIRMATIVE");
    assert_eq!(ACTION_NEGATIVE, 0x0020_0000, "ACTION_NEGATIVE");
    assert_eq!(ACTION_GETFLAG, 0x0080_0000, "ACTION_GETFLAG");
    assert_eq!(ACTION_GUARDBASE, 0x0100_0000, "ACTION_GUARDBASE");
    assert_eq!(ACTION_PATROL, 0x0200_0000, "ACTION_PATROL");
    assert_eq!(ACTION_FOLLOWME, 0x0800_0000, "ACTION_FOLLOWME");
    assert_eq!(
        ACTION_JUMPEDLASTFRAME, 0x1000_0000,
        "ACTION_JUMPEDLASTFRAME"
    );
}

#[test]
fn ea_all_action_flags_and_per_client_isolation() {
    let mut ea = ElementaryActions::new();
    assert_eq!(
        ea.max_clients(),
        MAX_BOT_CLIENTS,
        "default ElementaryActions allocates MAX_BOT_CLIENTS"
    );

    ea.ea_attack(0);
    ea.ea_use(0);
    ea.ea_respawn(0);
    ea.ea_jump(0);
    ea.ea_move_up(0);
    ea.ea_crouch(0);
    ea.ea_move_down(0);
    ea.ea_move_forward(0);
    ea.ea_move_back(0);
    ea.ea_move_left(0);
    ea.ea_move_right(0);
    ea.ea_delayed_jump(0);
    ea.ea_talk(0);
    ea.ea_gesture(0);
    ea.ea_walk(0);
    ea.ea_action(
        0,
        ACTION_AFFIRMATIVE
            | ACTION_NEGATIVE
            | ACTION_GETFLAG
            | ACTION_GUARDBASE
            | ACTION_PATROL
            | ACTION_FOLLOWME,
    );
    ea.ea_select_weapon(0, 5);
    ea.ea_view(0, [10.0, 90.0, 0.0]);
    ea.ea_end_regular(0, 0.05);

    let expected_flags = ACTION_ATTACK
        | ACTION_USE
        | ACTION_RESPAWN
        | ACTION_JUMP
        | ACTION_MOVEUP
        | ACTION_CROUCH
        | ACTION_MOVEDOWN
        | ACTION_MOVEFORWARD
        | ACTION_MOVEBACK
        | ACTION_MOVELEFT
        | ACTION_MOVERIGHT
        | ACTION_DELAYEDJUMP
        | ACTION_TALK
        | ACTION_GESTURE
        | ACTION_WALK
        | ACTION_AFFIRMATIVE
        | ACTION_NEGATIVE
        | ACTION_GETFLAG
        | ACTION_GUARDBASE
        | ACTION_PATROL
        | ACTION_FOLLOWME;

    let input0 = ea.ea_get_input(0, 0.05);
    assert_eq!(
        input0.actionflags, expected_flags,
        "all elementary action flags should accumulate on client 0"
    );
    assert_eq!(input0.weapon, 5, "weapon index stored for client 0");
    assert_eq!(
        input0.viewangles,
        [10.0, 90.0, 0.0],
        "viewangles stored for client 0"
    );
    assert_f32_near(input0.think_time, 0.05, 1e-6, "think_time stamped");

    let input1 = ea.ea_get_input(1, 0.1);
    assert_eq!(
        input1.actionflags, 0,
        "client 1 flags unaffected by client 0"
    );
    assert_eq!(input1.weapon, 0, "client 1 weapon unaffected by client 0");

    // Out-of-bounds client operations must safely no-op without panicking.
    ea.ea_attack(999);
    ea.ea_move(999, [1.0, 0.0, 0.0], 300.0);
    ea.ea_say(999, "ignored");
    assert_eq!(
        ea.ea_get_input(999, 0.1),
        BotInput::default(),
        "out-of-range client returns default BotInput"
    );
    assert!(
        ea.drain_commands(999).is_empty(),
        "out-of-range client has no commands"
    );
}

#[test]
fn ea_jump_and_delayed_jump_toggle_across_frames() {
    let mut ea = ElementaryActions::new();
    ea.ea_view(2, [5.0, 120.0, 0.0]);
    ea.ea_select_weapon(2, 7);

    // Frame 1: jump raises ACTION_JUMP.
    ea.ea_jump(2);
    let f1 = ea.ea_get_input(2, 0.05);
    assert_ne!(
        f1.actionflags & ACTION_JUMP,
        0,
        "frame 1 jump sets ACTION_JUMP"
    );
    assert_eq!(
        f1.actionflags & ACTION_JUMPEDLASTFRAME,
        0,
        "frame 1 does not have ACTION_JUMPEDLASTFRAME"
    );

    // Reset after frame 1 preserves viewangles & weapon and latches JUMPEDLASTFRAME.
    ea.ea_reset_input(2);
    let after_reset1 = *ea.peek_input(2).expect("client 2 exists");
    assert_eq!(
        after_reset1.actionflags, ACTION_JUMPEDLASTFRAME,
        "reset latches ACTION_JUMPEDLASTFRAME after jump"
    );
    assert_eq!(
        after_reset1.viewangles,
        [5.0, 120.0, 0.0],
        "reset preserves viewangles"
    );
    assert_eq!(after_reset1.weapon, 7, "reset preserves weapon");
    assert_eq!(after_reset1.dir, [0.0; 3], "reset clears dir");
    assert_f32_near(after_reset1.speed, 0.0, 1e-6, "reset clears speed");

    // Frame 2: both ea_jump and ea_delayed_jump are suppressed while latched.
    ea.ea_jump(2);
    ea.ea_delayed_jump(2);
    let f2 = ea.ea_get_input(2, 0.05);
    assert_eq!(
        f2.actionflags & ACTION_JUMP,
        0,
        "frame 2 jump suppressed by ACTION_JUMPEDLASTFRAME"
    );
    assert_eq!(
        f2.actionflags & ACTION_DELAYEDJUMP,
        0,
        "frame 2 delayed jump suppressed by ACTION_JUMPEDLASTFRAME"
    );

    // Reset after non-jump frame clears ACTION_JUMPEDLASTFRAME.
    ea.ea_reset_input(2);
    assert_eq!(
        ea.peek_input(2).expect("client 2 exists").actionflags,
        0,
        "reset clears ACTION_JUMPEDLASTFRAME after non-jump frame"
    );

    // Frame 3: delayed jump succeeds again and converts to up_move = 127 in UserCmd.
    ea.ea_delayed_jump(2);
    let f3 = ea.ea_get_input(2, 0.05);
    assert_ne!(
        f3.actionflags & ACTION_DELAYEDJUMP,
        0,
        "frame 3 delayed jump sets ACTION_DELAYEDJUMP"
    );
    let ucmd = bot_input_to_usercmd(&f3, 300, [0.0; 3]);
    assert_eq!(
        ucmd.up_move, 127,
        "ACTION_DELAYEDJUMP encodes up_move = 127 in UserCmd"
    );
}

#[test]
fn ea_move_direction_speed_clamping_and_clear_all() {
    let mut ea = ElementaryActions::new();

    ea.ea_move(0, [1.0, 0.0, 0.0], 999.0);
    assert_f32_near(
        ea.ea_get_input(0, 0.05).speed,
        MAX_USERMOVE,
        1e-6,
        "speed > MAX_USERMOVE clamps to +400",
    );

    ea.ea_move(0, [0.0, -1.0, 0.0], -750.0);
    let neg = ea.ea_get_input(0, 0.05);
    assert_eq!(neg.dir, [0.0, -1.0, 0.0], "move dir updated");
    assert_f32_near(
        neg.speed,
        -MAX_USERMOVE,
        1e-6,
        "speed < -MAX_USERMOVE clamps to -400",
    );

    ea.ea_move(0, [1.0, 0.0, 0.0], f32::NAN);
    assert_f32_near(
        ea.ea_get_input(0, 0.05).speed,
        0.0,
        1e-6,
        "NaN speed sanitizes to 0.0",
    );

    ea.ea_move(0, [1.0, 0.0, 0.0], 300.0);
    ea.ea_say(0, "queued");
    ea.clear_all();
    assert_eq!(
        ea.ea_get_input(0, 0.0),
        BotInput::default(),
        "clear_all zeroes all client inputs"
    );
    assert!(
        ea.drain_commands(0).is_empty(),
        "clear_all empties all command queues"
    );
}

#[test]
fn ea_command_draining() {
    let mut ea = ElementaryActions::new();

    ea.ea_say(0, "Lock and load!");
    ea.ea_say_team(0, "Defending base");
    ea.ea_command(0, "grappleon");
    ea.ea_say(1, "On my way");

    assert_eq!(
        ea.pending_commands(0).len(),
        3,
        "client 0 has 3 queued commands"
    );
    let drained0 = ea.drain_commands(0);
    assert_eq!(
        drained0,
        vec![
            EaClientCommand::Say("Lock and load!".to_string()),
            EaClientCommand::SayTeam("Defending base".to_string()),
            EaClientCommand::Command("grappleon".to_string()),
        ],
        "client 0 commands drained in FIFO order"
    );
    assert_eq!(
        drained0[0].to_command_string(),
        "say Lock and load!",
        "Say formats with say prefix"
    );
    assert_eq!(
        drained0[1].to_command_string(),
        "say_team Defending base",
        "SayTeam formats with say_team prefix"
    );
    assert_eq!(
        drained0[2].to_command_string(),
        "grappleon",
        "Command preserves raw command text"
    );
    assert!(
        ea.drain_commands(0).is_empty(),
        "second drain on client 0 is empty"
    );
    assert_eq!(
        ea.drain_commands(1),
        vec![EaClientCommand::Say("On my way".to_string())],
        "draining client 0 does not affect client 1"
    );
}

#[test]
fn ea_subsystem_move_and_chat_bridges() {
    let mut ea = ElementaryActions::new();
    let mut actions = MoveActions::new(3);
    actions.ea_move([0.0, 1.0, 0.0], 320.0);
    actions.ea_jump();
    actions.ea_attack();
    actions.ea_view([0.0, 90.0, 0.0]);
    actions.ea_select_weapon(5);
    actions.ea_command("grappleoff");
    ea.apply_move_actions(3, &actions);

    let in3 = ea.ea_get_input(3, 0.05);
    assert_eq!(in3.dir, [0.0, 1.0, 0.0], "MoveActions dir applied");
    assert_f32_near(in3.speed, 320.0, 1e-6, "MoveActions speed applied");
    assert_eq!(in3.weapon, 5, "MoveActions weapon applied");
    assert_ne!(
        in3.actionflags & (ACTION_JUMP | ACTION_ATTACK),
        0,
        "MoveActions flags applied"
    );

    ea.apply_chat_command(
        3,
        &ChatCommand {
            client: 3,
            client_to: 0,
            send_to: CHAT_ALL,
            message: "GG".to_string(),
            command: "say GG".to_string(),
        },
    );
    ea.apply_chat_command(
        3,
        &ChatCommand {
            client: 3,
            client_to: 0,
            send_to: CHAT_TEAM,
            message: "Incoming".to_string(),
            command: "say_team Incoming".to_string(),
        },
    );
    ea.apply_chat_command(
        3,
        &ChatCommand {
            client: 3,
            client_to: 1,
            send_to: CHAT_TELL,
            message: "Nice shot".to_string(),
            command: "tell 1 Nice shot".to_string(),
        },
    );
    assert_eq!(
        ea.drain_commands(3),
        vec![
            EaClientCommand::Command("grappleoff".to_string()),
            EaClientCommand::Say("GG".to_string()),
            EaClientCommand::SayTeam("Incoming".to_string()),
            EaClientCommand::Command("tell 1 Nice shot".to_string()),
        ],
        "MoveActions + ChatCommand variants queued cleanly"
    );
}

#[test]
fn bot_input_to_usercmd_buttons_weapon_and_angles() {
    let all_buttons_input = BotInput {
        think_time: 0.05,
        dir: [0.0; 3],
        speed: 0.0,
        viewangles: [0.0, 90.0, 0.0],
        actionflags: ACTION_ATTACK
            | ACTION_TALK
            | ACTION_GESTURE
            | ACTION_USE
            | ACTION_WALK
            | ACTION_AFFIRMATIVE
            | ACTION_NEGATIVE
            | ACTION_GETFLAG
            | ACTION_GUARDBASE
            | ACTION_PATROL
            | ACTION_FOLLOWME,
        weapon: 7,
    };
    let cmd = bot_input_to_usercmd(&all_buttons_input, 12_345, [0.0; 3]);
    assert_eq!(cmd.server_time, 12_345, "server_time preserved");
    assert_eq!(cmd.weapon, 7, "weapon encoded");
    let expected_buttons = BUTTON_ATTACK
        | BUTTON_TALK
        | BUTTON_GESTURE
        | BUTTON_USE_HOLDABLE
        | BUTTON_WALKING
        | BUTTON_AFFIRMATIVE
        | BUTTON_NEGATIVE
        | BUTTON_GETFLAG
        | BUTTON_GUARDBASE
        | BUTTON_PATROL
        | BUTTON_FOLLOWME;
    assert_eq!(
        cmd.buttons, expected_buttons,
        "all ACTION_* flags map to matching BUTTON_* bits"
    );
    assert_eq!(
        cmd.angles[1], 16_384,
        "90 degrees yaw encodes to 16384 short angle"
    );

    let respawn_cmd = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_RESPAWN,
            weapon: -5,
            ..BotInput::default()
        },
        100,
        [0.0; 3],
    );
    assert_eq!(
        respawn_cmd.buttons, BUTTON_ATTACK,
        "ACTION_RESPAWN sets BUTTON_ATTACK"
    );
    assert_eq!(respawn_cmd.weapon, 0, "negative weapon clamps to 0");

    // Relative angle delta wraparound across 0/360 degrees.
    let wrap_cmd = bot_input_to_usercmd(
        &BotInput {
            viewangles: [0.0, 10.0, 0.0],
            ..BotInput::default()
        },
        400,
        [0.0, 350.0, 0.0],
    );
    let expected_delta = i32::from(
        u16::try_from(angle_to_short(10.0))
            .expect("valid u16")
            .cast_signed()
            .wrapping_sub(
                u16::try_from(angle_to_short(350.0))
                    .expect("valid u16")
                    .cast_signed(),
            ),
    );
    assert_eq!(
        wrap_cmd.angles[1], expected_delta,
        "yaw delta wraps cleanly across 350 -> 10 deg (+20 deg)"
    );
    assert!(
        (wrap_cmd.angles[1] - angle_to_short(20.0)).abs() <= 2,
        "10 - 350 deg delta should approximate +20 deg short angle, got {}",
        wrap_cmd.angles[1]
    );
    assert_eq!(
        angle_to_short(f32::NAN),
        0,
        "non-finite angle safely encodes to 0"
    );
}

#[test]
fn bot_input_to_usercmd_movement_projection_and_overrides() {
    // Facing yaw=90 (+Y), moving +Y => forward_move = 127.
    let fwd_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [0.0, 1.0, 0.0],
            speed: 400.0,
            viewangles: [0.0, 90.0, 0.0],
            ..BotInput::default()
        },
        200,
        [0.0; 3],
    );
    assert_eq!(fwd_cmd.forward_move, 127, "moving along view yaw = +127");
    assert_eq!(fwd_cmd.right_move, 0, "no strafe when aligned with yaw");
    assert_eq!(fwd_cmd.up_move, 0, "no vertical move on flat plane");

    // Facing yaw=90 (+Y), moving +X => right_move = 127.
    let right_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [1.0, 0.0, 0.0],
            speed: 400.0,
            viewangles: [0.0, 90.0, 0.0],
            ..BotInput::default()
        },
        200,
        [0.0; 3],
    );
    assert_eq!(right_cmd.forward_move, 0, "perpendicular right: 0 forward");
    assert_eq!(right_cmd.right_move, 127, "strafing right gives +127");

    // Diagonal 45 deg movement fills both axes to 127.
    let diag = std::f32::consts::FRAC_1_SQRT_2;
    let diag_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [diag, -diag, 0.0],
            speed: 400.0,
            viewangles: [0.0; 3],
            ..BotInput::default()
        },
        200,
        [0.0; 3],
    );
    assert_eq!(diag_cmd.forward_move, 127, "diagonal forward_move = 127");
    assert_eq!(diag_cmd.right_move, 127, "diagonal right_move = 127");

    // Half speed (200) scales forward_move to trunc(200 * 127 / 400) = 63.
    let half_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [1.0, 0.0, 0.0],
            speed: 200.0,
            viewangles: [0.0; 3],
            ..BotInput::default()
        },
        200,
        [0.0; 3],
    );
    assert_eq!(half_cmd.forward_move, 63, "speed 200 scales to 63");

    // 3D swimming upward while pitched up (-45 deg in Quake looks up => forward[2] > 0).
    let swim_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [0.0, 0.0, 1.0],
            speed: 400.0,
            viewangles: [-45.0, 0.0, 0.0],
            ..BotInput::default()
        },
        200,
        [0.0; 3],
    );
    assert_eq!(swim_cmd.up_move, 127, "swimming upward sets up_move = 127");

    // Explicit ACTION_MOVE* / JUMP / CROUCH overrides.
    let override_fwd = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_MOVEFORWARD | ACTION_MOVERIGHT | ACTION_MOVEUP,
            ..BotInput::default()
        },
        300,
        [0.0; 3],
    );
    assert_eq!(
        override_fwd.forward_move, 127,
        "ACTION_MOVEFORWARD sets +127"
    );
    assert_eq!(override_fwd.right_move, 127, "ACTION_MOVERIGHT sets +127");
    assert_eq!(override_fwd.up_move, 127, "ACTION_MOVEUP sets +127");

    let override_back = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_MOVEBACK | ACTION_MOVELEFT | ACTION_CROUCH,
            ..BotInput::default()
        },
        300,
        [0.0; 3],
    );
    assert_eq!(
        override_back.forward_move, -127,
        "ACTION_MOVEBACK sets -127"
    );
    assert_eq!(override_back.right_move, -127, "ACTION_MOVELEFT sets -127");
    assert_eq!(override_back.up_move, -127, "ACTION_CROUCH sets -127");

    let override_down = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_MOVEDOWN,
            ..BotInput::default()
        },
        300,
        [0.0; 3],
    );
    assert_eq!(override_down.up_move, -127, "ACTION_MOVEDOWN sets -127");
}

// =========================================================================
// BotLib lifecycle, error checks, and synthetic simulation tests
// =========================================================================

#[test]
fn botlib_uninitialized_error_checks_and_error_formatting() {
    let mut botlib = BotLib::new();
    assert!(!botlib.is_initialized(), "new BotLib starts uninitialized");
    assert!(
        !botlib.is_map_loaded(),
        "new BotLib starts with no map loaded"
    );

    let err_shutdown = botlib
        .shutdown()
        .expect_err("shutdown before setup must fail");
    assert!(
        matches!(err_shutdown, BotLibError::NotInitialized),
        "expected NotInitialized, got {err_shutdown:?}"
    );
    assert_eq!(
        err_shutdown.blerr_code(),
        BLERR_LIBRARYNOTSETUP,
        "NotInitialized maps to BLERR_LIBRARYNOTSETUP"
    );
    assert!(
        err_shutdown.to_string().contains("setup"),
        "Display explains missing setup: {err_shutdown}"
    );
    assert!(
        err_shutdown.source().is_none(),
        "NotInitialized has no nested source error"
    );

    assert!(
        matches!(botlib.start_frame(1.0), Err(BotLibError::NotInitialized)),
        "start_frame before setup must fail"
    );
    assert!(
        matches!(
            botlib.update_entity(0, &BotEntityState::default()),
            Err(BotLibError::NotInitialized)
        ),
        "update_entity before setup must fail"
    );
    assert!(
        matches!(
            botlib.update_entity_items(),
            Err(BotLibError::NotInitialized)
        ),
        "update_entity_items before setup must fail"
    );
    let area1 = AreaId::new(1).expect("area 1 valid");
    assert!(
        matches!(
            botlib.enable_routing_area(area1, RoutingAreaState::Disabled),
            Err(BotLibError::NotInitialized)
        ),
        "enable_routing_area before setup must fail"
    );

    // Check nested error Display + source() chaining.
    let goal_err = BotLibError::from(GoalError::ConfigNotLoaded);
    assert_eq!(
        goal_err.blerr_code(),
        BLERR_CANNOTLOADITEMCONFIG,
        "GoalError maps to BLERR_CANNOTLOADITEMCONFIG"
    );
    assert!(
        goal_err.source().is_some(),
        "wrapped GoalError preserves Error::source()"
    );
    let move_err = BotLibError::from(MoveError::InvalidMoveState { handle: 99 });
    assert!(
        move_err.to_string().contains("move AI error"),
        "MoveError Display describes subsystem: {move_err}"
    );
    assert!(
        move_err.source().is_some(),
        "wrapped MoveError preserves Error::source()"
    );
}

#[test]
fn botlib_setup_start_frame_and_shutdown_lifecycle() {
    let mut botlib = BotLib::new();

    botlib.var_set("maxclients", "16");
    botlib.var_set("maxentities", "512");
    botlib.var_set("sv_gravity", "750");
    assert_eq!(botlib.var_get("maxclients"), "16", "var_get roundtrips");
    assert_f32_near(
        botlib.var_get_value("sv_gravity"),
        750.0,
        1e-6,
        "var_get_value parses float",
    );

    botlib.setup().expect("setup succeeds");
    assert!(botlib.is_initialized(), "BotLib is initialized after setup");
    assert_eq!(botlib.max_clients(), 16, "max_clients read from libvar");
    assert_eq!(botlib.max_entities(), 512, "max_entities read from libvar");
    assert_f32_near(
        botlib.move_ai().config().sv_gravity,
        750.0,
        1e-6,
        "BotMoveAi reads sv_gravity libvar on setup",
    );

    botlib
        .start_frame(2.5)
        .expect("start_frame works after setup");
    assert_f32_near(botlib.bot_time(), 2.5, 1e-6, "bot_time updated");
    assert_f32_near(
        botlib.move_ai().time(),
        2.5,
        1e-6,
        "move_ai time synchronized with start_frame",
    );

    botlib.shutdown().expect("shutdown succeeds");
    assert!(
        !botlib.is_initialized(),
        "BotLib is uninitialized after shutdown"
    );
    assert!(!botlib.is_map_loaded(), "map unloaded after shutdown");
    assert_eq!(
        botlib.var_get("maxclients"),
        "",
        "libvars cleared on shutdown"
    );
    assert!(
        matches!(botlib.shutdown(), Err(BotLibError::NotInitialized)),
        "double shutdown returns NotInitialized"
    );
}

#[test]
fn botlib_bounds_and_unloaded_map_validation() {
    let mut botlib = BotLib::new();
    botlib.var_set("maxclients", "16");
    botlib.var_set("maxentities", "512");
    botlib.setup().expect("setup succeeds");

    let err_no_map = botlib
        .update_entity(0, &BotEntityState::default())
        .expect_err("update_entity without map must fail");
    assert!(
        matches!(err_no_map, BotLibError::MapNotLoaded),
        "expected MapNotLoaded, got {err_no_map:?}"
    );
    assert_eq!(
        err_no_map.blerr_code(),
        BLERR_NOAASFILE,
        "MapNotLoaded maps to BLERR_NOAASFILE"
    );

    let err_bad_ent = botlib
        .update_entity(512, &BotEntityState::default())
        .expect_err("out-of-range entity must fail");
    assert!(
        matches!(
            err_bad_ent,
            BotLibError::InvalidEntityNumber {
                ent_num: 512,
                max_entities: 512
            }
        ),
        "expected InvalidEntityNumber, got {err_bad_ent:?}"
    );
    assert_eq!(
        err_bad_ent.blerr_code(),
        BLERR_INVALIDENTITYNUMBER,
        "InvalidEntityNumber maps to BLERR_INVALIDENTITYNUMBER"
    );

    let goal_h = botlib
        .goal_ai_mut()
        .alloc_goal_state(0)
        .expect("alloc goal state");
    let move_h = botlib
        .move_ai_mut()
        .alloc_move_state()
        .expect("alloc move state");
    let bad_client_req = BotDecisionInput {
        client: 99,
        goal_state: goal_h,
        move_state: move_h,
        weapon_state: None,
        init_move: BotInitMove::default(),
        inventory: &[],
        travel_flags: TFL_DEFAULT,
        server_time: 2500,
        prev_angles: [0.0; 3],
    };
    assert!(
        matches!(
            botlib.step_bot_decision(&bad_client_req),
            Err(BotLibError::InvalidClientNumber {
                client: 99,
                max_clients: 16
            })
        ),
        "step_bot_decision rejects invalid client number"
    );

    let no_map_req = BotDecisionInput {
        client: 0,
        ..bad_client_req
    };
    assert!(
        matches!(
            botlib.step_bot_decision(&no_map_req),
            Err(BotLibError::MapNotLoaded)
        ),
        "step_bot_decision rejects calls when no map is loaded"
    );
}

#[test]
fn botlib_synthetic_world_routing_toggle_and_entity_expiry() {
    let mut botlib = setup_synthetic_botlib_with_item();
    assert!(botlib.is_map_loaded(), "map marked loaded");
    assert_eq!(
        botlib.goal_ai().level_items().len(),
        1,
        "1 level item discovered in synthetic world"
    );

    let area1 = AreaId::new(1).expect("area 1");
    let area2 = AreaId::new(2).expect("area 2");
    let tt_enabled = botlib
        .area_travel_time_to_goal_area(area1, [0.0, 0.0, 24.0], area2, TFL_DEFAULT)
        .expect("routing query succeeds");
    assert!(tt_enabled > 0, "Area 1 -> Area 2 is reachable");

    let prev = botlib
        .enable_routing_area(area2, RoutingAreaState::Disabled)
        .expect("disable area 2");
    assert_eq!(
        prev,
        RoutingAreaState::Enabled,
        "previous state was Enabled"
    );
    assert_eq!(
        botlib.routing_area_state(area2),
        Some(RoutingAreaState::Disabled),
        "area 2 state persisted as Disabled"
    );
    assert_eq!(
        botlib
            .area_travel_time_to_goal_area(area1, [0.0, 0.0, 24.0], area2, TFL_DEFAULT)
            .expect("routing query succeeds"),
        0,
        "disabling area 2 blocks route from area 1 to area 2"
    );
    let _ = botlib
        .enable_routing_area(area2, RoutingAreaState::Enabled)
        .expect("re-enable area 2");

    // Verify start_frame unlinks entities that are not updated on the subsequent frame.
    let item_ent = BotEntityState {
        entity_type: ET_ITEM,
        origin: [250.0, 0.0, 24.0],
        old_origin: [250.0, 0.0, 24.0],
        mins: [-15.0, -15.0, -15.0],
        maxs: [15.0, 15.0, 15.0],
        solid: SOLID_BBOX,
        model_index: 12,
        ..BotEntityState::default()
    };
    botlib.start_frame(1.0).expect("frame 1");
    botlib.update_entity(20, &item_ent).expect("update ent 20");
    assert!(
        !botlib.entity_manager().entity_areas(20).is_empty(),
        "entity 20 linked into AAS areas after update_entity"
    );
    botlib.start_frame(2.0).expect("frame 2 invalidates ent 20");
    botlib
        .start_frame(3.0)
        .expect("frame 3 unlinks unrefreshed ent 20");
    assert!(
        botlib.entity_manager().entity_areas(20).is_empty(),
        "stale entity 20 unlinked after missing frame refresh"
    );
}

fn make_bot_init_move(origin: [f32; 3], view_angles: [f32; 3], velocity: [f32; 3]) -> BotInitMove {
    BotInitMove {
        origin,
        velocity,
        view_offset: [0.0, 0.0, 26.0],
        entity_num: 0,
        client: 0,
        think_time: 0.05,
        presence_type: PRESENCE_NORMAL,
        view_angles,
        or_move_flags: MFL_ONGROUND,
    }
}

#[test]
fn botlib_synthetic_world_decision_and_batch_pipeline() {
    let mut botlib = setup_synthetic_botlib_with_item();
    spawn_all_level_items_into_botlib(&mut botlib);

    let weights = read_weight_config_from_str(
        "synthetic_i.c",
        r#"
weight "item_health_large"
{
    return 100;
}
"#,
    )
    .expect("parse synthetic weights");
    let goal_h = botlib
        .goal_ai_mut()
        .alloc_goal_state(0)
        .expect("alloc goal state");
    botlib
        .goal_ai_mut()
        .set_item_weights(goal_h, weights)
        .expect("set item weights");
    let move_h = botlib
        .move_ai_mut()
        .alloc_move_state()
        .expect("alloc move state");

    let inv = vec![0_i32; 32];
    let decision = botlib
        .step_bot_decision(&BotDecisionInput {
            client: 0,
            goal_state: goal_h,
            move_state: move_h,
            weapon_state: None,
            init_move: make_bot_init_move([0.0, 0.0, 24.0], [0.0; 3], [0.0; 3]),
            inventory: &inv,
            travel_flags: TFL_DEFAULT,
            server_time: 2000,
            prev_angles: [0.0; 3],
        })
        .expect("step_bot_decision succeeds");

    let goal = decision.goal.expect("bot chose synthetic health goal");
    assert_eq!(goal.areanum, 2, "goal is in area 2");
    assert!(
        !decision.move_result.failure,
        "movement toward synthetic goal succeeded"
    );
    assert!(
        decision.move_result.move_dir[0] > 0.9,
        "bot moves in +X direction toward area 2, got {:?}",
        decision.move_result.move_dir
    );
    assert!(
        decision.user_cmd.forward_move > 0,
        "UserCmd has positive forward_move toward goal, got {:?}",
        decision.user_cmd
    );
    assert_eq!(
        decision.user_cmd.server_time, 2000,
        "UserCmd server_time matches input"
    );

    let batch = botlib
        .step_bot_decisions(&[BotDecisionInput {
            client: 0,
            goal_state: goal_h,
            move_state: move_h,
            weapon_state: None,
            init_move: make_bot_init_move([32.0, 0.0, 24.0], [0.0; 3], [0.0; 3]),
            inventory: &inv,
            travel_flags: TFL_DEFAULT,
            server_time: 2050,
            prev_angles: [0.0; 3],
        }])
        .expect("step_bot_decisions batch succeeds");
    assert_eq!(batch.len(), 1, "batch returns 1 result");
    assert!(
        batch[0].user_cmd.forward_move > 0,
        "batch UserCmd moves forward toward goal"
    );
}

#[test]
fn fuzzy_weapon_weights_adapter_evaluates_correctly() {
    let wcfg = read_weight_config_from_str(
        "test_weap.c",
        r#"
weight "Rocket Launcher"
{
    switch(1)
    {
        case 1: return 0;
        default: return 80;
    }
}
"#,
    )
    .expect("parse weapon weight config");
    let adapter = FuzzyWeaponWeights::new(wcfg);
    let idx = adapter
        .find_weight("Rocket Launcher")
        .expect("finds Rocket Launcher weight");
    assert_f32_near(
        adapter.evaluate_weight(&[0, 0], idx),
        0.0,
        1e-6,
        "zero ammo yields 0 weight",
    );
    assert_f32_near(
        adapter.evaluate_weight(&[0, 5], idx),
        80.0,
        1e-6,
        "positive ammo yields 80 weight",
    );
    assert_eq!(
        adapter.config().weights.len(),
        1,
        "adapter exposes underlying WeightConfig"
    );
}

// =========================================================================
// Full real Q3A end-to-end bot simulation test on q3dm1
// =========================================================================

struct ItemSpawnSpec {
    ent_num: usize,
    model_index: i32,
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
}

struct SargeHandles {
    goal: GoalStateHandle,
    movement: MoveStateHandle,
    weapon: WeaponStateHandle,
    chat: ChatStateHandle,
}

fn spawn_all_level_items_into_botlib(botlib: &mut BotLib) {
    let spawns: Vec<ItemSpawnSpec> = {
        let Some(cfg) = botlib.goal_ai().config() else {
            panic!("items.c must be loaded before spawning level items");
        };
        botlib
            .goal_ai()
            .level_items()
            .iter()
            .enumerate()
            .map(|(idx, li)| {
                let info = &cfg.items[li.iteminfo];
                ItemSpawnSpec {
                    ent_num: 100 + idx,
                    model_index: info.modelindex,
                    origin: li.origin,
                    mins: info.mins,
                    maxs: info.maxs,
                }
            })
            .collect()
    };

    for frame_time in [1.0_f32, 2.0_f32] {
        botlib
            .start_frame(frame_time)
            .unwrap_or_else(|err| panic!("start_frame({frame_time}): {err}"));
        for spec in &spawns {
            let state = BotEntityState {
                entity_type: ET_ITEM,
                origin: spec.origin,
                old_origin: spec.origin,
                mins: spec.mins,
                maxs: spec.maxs,
                solid: SOLID_BBOX,
                model_index: spec.model_index,
                ..BotEntityState::default()
            };
            botlib
                .update_entity(spec.ent_num, &state)
                .unwrap_or_else(|err| panic!("update_entity({}): {err}", spec.ent_num));
        }
    }
    botlib
        .update_entity_items()
        .unwrap_or_else(|err| panic!("update_entity_items: {err}"));
}

fn load_sarge_bot_profile(botlib: &mut BotLib, paks: &PakSet) -> SargeHandles {
    let sarge_char = botlib
        .load_character_from_pak("bots/sarge_c.c", 4.0, paks)
        .unwrap_or_else(|err| panic!("load real Sarge character profile: {err}"));
    assert_eq!(
        sarge_char.characteristic_string(CHARACTERISTIC_NAME),
        Some("Sarge"),
        "character display name is Sarge"
    );
    let item_weights_file = sarge_char
        .characteristic_string(CHARACTERISTIC_ITEMWEIGHTS)
        .unwrap_or_else(|| panic!("Sarge missing CHARACTERISTIC_ITEMWEIGHTS"))
        .to_string();
    let weapon_weights_file = sarge_char
        .characteristic_string(CHARACTERISTIC_WEAPONWEIGHTS)
        .unwrap_or_else(|| panic!("Sarge missing CHARACTERISTIC_WEAPONWEIGHTS"))
        .to_string();
    let chat_file = sarge_char
        .characteristic_string(CHARACTERISTIC_CHAT_FILE)
        .unwrap_or_else(|| panic!("Sarge missing CHARACTERISTIC_CHAT_FILE"))
        .to_string();
    let chat_name = sarge_char
        .characteristic_string(CHARACTERISTIC_CHAT_NAME)
        .unwrap_or_else(|| panic!("Sarge missing CHARACTERISTIC_CHAT_NAME"))
        .to_string();

    let Some(goal) = botlib.goal_ai_mut().alloc_goal_state(0) else {
        panic!("alloc Sarge goal state failed");
    };
    let Some(movement) = botlib.move_ai_mut().alloc_move_state() else {
        panic!("alloc Sarge move state failed");
    };
    let Some(weapon) = botlib.weapon_ai_mut().alloc_weapon_state() else {
        panic!("alloc Sarge weapon state failed");
    };
    let Some(chat) = botlib.chat_ai_mut().alloc_chat_state() else {
        panic!("alloc Sarge chat state failed");
    };

    botlib
        .load_item_weights_from_pak(goal, &item_weights_file, paks)
        .unwrap_or_else(|err| panic!("load Sarge item weights: {err}"));
    botlib
        .load_weapon_weights_from_pak(weapon, &weapon_weights_file, paks)
        .unwrap_or_else(|err| panic!("load Sarge weapon weights: {err}"));
    botlib
        .load_chat_file_from_pak(chat, &chat_file, &chat_name, paks)
        .unwrap_or_else(|err| panic!("load Sarge chat file: {err}"));

    SargeHandles {
        goal,
        movement,
        weapon,
        chat,
    }
}

fn verify_sarge_game_enter_chat(botlib: &mut BotLib, client: usize, chat_h: ChatStateHandle) {
    let chat_state = botlib
        .chat_ai_mut()
        .state_mut(chat_h)
        .unwrap_or_else(|err| panic!("Sarge chat state: {err}"));
    chat_state.set_chat_name("Sarge", 0);
    chat_state.set_chat_gender(CHAT_GENDERMALE);

    let said_enter = botlib
        .chat_ai_mut()
        .initial_chat(
            chat_h,
            "game_enter",
            1,
            &[Some("Sarge"), Some("Arena")],
            1.0,
        )
        .unwrap_or_else(|err| panic!("Sarge initial_chat: {err}"));
    assert!(said_enter, "Sarge has real game_enter chat lines");

    let Some(enter_cmd) = botlib
        .chat_ai_mut()
        .state_mut(chat_h)
        .unwrap_or_else(|err| panic!("Sarge chat state: {err}"))
        .enter_chat(0, CHAT_ALL)
    else {
        panic!("Sarge should produce a game_enter ChatCommand");
    };
    assert!(
        !enter_cmd.message.is_empty(),
        "Sarge game_enter chat message is non-empty"
    );
    botlib.ea_mut().apply_chat_command(client, &enter_cmd);
    assert_eq!(
        botlib.ea_mut().drain_commands(client),
        vec![EaClientCommand::Say(enter_cmd.message)],
        "Sarge game_enter chat routed through ElementaryActions"
    );
}

fn assert_q3dm1_loaded_subsystems(botlib: &BotLib) {
    assert!(botlib.is_map_loaded(), "q3dm1 map loaded");
    let num_areas = botlib.aas_world().map_or(0, AasWorld::num_areas);
    assert!(num_areas > 50, "q3dm1.aas has >50 areas, got {num_areas}");
    assert!(
        botlib.clip_map().is_some(),
        "q3dm1.bsp ClipMap loaded alongside AAS"
    );
    assert_eq!(
        botlib.goal_ai().level_items().len(),
        18,
        "q3dm1 initializes all 18 static level items"
    );
    let num_weapons = botlib
        .weapon_ai()
        .config()
        .map_or(0, ioq3_botlib::ai_weap::WeaponConfig::num_weapons);
    assert!(num_weapons >= 10, "real Q3A weapons.c loaded");
    assert!(
        !botlib.chat_ai().engine.synonyms.is_empty()
            && !botlib.chat_ai().engine.random_strings.is_empty()
            && !botlib.chat_ai().engine.match_templates.is_empty()
            && !botlib.chat_ai().engine.reply_chats.is_empty(),
        "real Q3A ChatEngine tables loaded"
    );
}

fn assert_usercmd_aligns_with_move_dir(
    bot_input: &BotInput,
    move_dir: [f32; 3],
    forward_move: i8,
    right_move: i8,
) {
    let (fwd, right, _) = angle_vectors(&[0.0, bot_input.viewangles[1], 0.0]);
    let cmd_world_dir = [
        fwd[0] * f32::from(forward_move) + right[0] * f32::from(right_move),
        fwd[1] * f32::from(forward_move) + right[1] * f32::from(right_move),
        0.0,
    ];
    let alignment = dot_product(&cmd_world_dir, &move_dir);
    assert!(
        alignment > 0.0,
        "UserCmd world direction {cmd_world_dir:?} aligns with move_dir {move_dir:?} (dot={alignment})"
    );
}

fn sarge_fresh_spawn_inventory() -> Vec<i32> {
    // Sarge fresh-spawn inventory (botfiles/inv.h): HEALTH=2, MACHINEGUN=6, BULLETS=19.
    let mut inventory = vec![0_i32; 64];
    inventory[2] = 100;
    inventory[6] = 1;
    inventory[19] = 50;
    inventory
}

fn find_deathmatch_spawn(botlib: &BotLib) -> [f32; 3] {
    let Some(cm) = botlib.clip_map() else {
        panic!("ClipMap must be loaded before searching spawns");
    };
    let bsp_ents = parse_bsp_entities(&cm.entity_string);
    let Some(origin) = bsp_ents
        .iter()
        .find(|ent| ent.classname() == Some("info_player_deathmatch"))
        .and_then(|ent| ent.vec3_value("origin"))
    else {
        panic!("q3dm1.bsp must contain info_player_deathmatch");
    };
    origin
}

fn assert_sarge_primary_decision(
    botlib: &BotLib,
    step: &ioq3_botlib::botlib_api::BotDecisionResult,
    expected_server_time: i32,
) {
    let Some(ltg) = step.goal else {
        panic!("Sarge must select a real LTG item on q3dm1");
    };
    assert!(ltg.areanum > 0, "Sarge LTG has a valid AAS area");
    let Some(ltg_name) = botlib.goal_ai().goal_name(ltg.number) else {
        panic!("Sarge LTG {} must resolve to an item name", ltg.number);
    };
    assert!(!ltg_name.is_empty(), "Sarge LTG name is non-empty");
    assert!(
        !step.move_result.failure && step.move_result.travel_type != 0,
        "Sarge move_to_goal toward '{ltg_name}' succeeds with valid travel type"
    );
    assert_f32_near(
        vector_length(&step.move_result.move_dir),
        1.0,
        1e-2,
        "Sarge move_dir unit length",
    );
    assert_eq!(
        step.selected_weapon,
        Some(2),
        "Sarge selects Machinegun (weapon 2) with fresh-spawn inventory"
    );
    assert_eq!(step.user_cmd.weapon, 2, "UserCmd encodes Machinegun");
    assert_eq!(
        step.user_cmd.server_time, expected_server_time,
        "UserCmd server_time matches"
    );
    assert!(step.bot_input.speed > 0.0, "BotInput speed is positive");
    assert!(
        step.user_cmd.forward_move != 0 || step.user_cmd.right_move != 0,
        "UserCmd has non-zero horizontal movement: {:?}",
        step.user_cmd
    );
    assert_usercmd_aligns_with_move_dir(
        &step.bot_input,
        step.move_result.move_dir,
        step.user_cmd.forward_move,
        step.user_cmd.right_move,
    );
}

#[test]
fn q3dm1_real_asset_sarge_end_to_end_simulation() {
    let basedir = Path::new(Q3A_BASEQ3_DIR);
    if !basedir.exists() {
        eprintln!("skipping q3dm1 real-asset BotLib simulation test: {Q3A_BASEQ3_DIR} missing");
        return;
    }

    let paks = PakSet::open(basedir).expect("open real Q3A baseq3 PK3 archives");
    let mut botlib = BotLib::new();
    assert!(
        matches!(
            botlib.load_map_from_pak("q3dm1", &paks),
            Err(BotLibError::NotInitialized)
        ),
        "load_map_from_pak fails before setup()"
    );

    botlib.setup().expect("BotLib::setup succeeds");
    assert!(
        botlib
            .load_map_from_pak("nonexistent_q3_map", &paks)
            .is_err(),
        "loading a nonexistent map returns Err"
    );

    botlib
        .load_map_from_pak("q3dm1", &paks)
        .expect("BotLib::load_map_from_pak boots q3dm1.aas + q3dm1.bsp + botfiles");
    assert_q3dm1_loaded_subsystems(&botlib);

    let sarge_client = 0_usize;
    let sarge = load_sarge_bot_profile(&mut botlib, &paks);
    verify_sarge_game_enter_chat(&mut botlib, sarge_client, sarge.chat);
    spawn_all_level_items_into_botlib(&mut botlib);
    assert!(
        botlib
            .goal_ai()
            .level_items()
            .iter()
            .all(|li| li.entitynum >= 100),
        "all 18 q3dm1 static items linked to spawned entities"
    );

    let spawn_origin = find_deathmatch_spawn(&botlib);
    let inventory = sarge_fresh_spawn_inventory();

    botlib.start_frame(2.05).expect("bot think frame 1");
    let step1 = botlib
        .step_bot_decision(&BotDecisionInput {
            client: sarge_client,
            goal_state: sarge.goal,
            move_state: sarge.movement,
            weapon_state: Some(sarge.weapon),
            init_move: make_bot_init_move(spawn_origin, [0.0; 3], [0.0; 3]),
            inventory: &inventory,
            travel_flags: TFL_DEFAULT,
            server_time: 2050,
            prev_angles: [0.0; 3],
        })
        .expect("Sarge step_bot_decision succeeds on q3dm1");
    assert_sarge_primary_decision(&botlib, &step1, 2050);

    let next_origin = [
        spawn_origin[0] + step1.move_result.move_dir[0] * 16.0,
        spawn_origin[1] + step1.move_result.move_dir[1] * 16.0,
        spawn_origin[2],
    ];
    let vel = [
        step1.move_result.move_dir[0] * 320.0,
        step1.move_result.move_dir[1] * 320.0,
        0.0,
    ];
    botlib.start_frame(2.10).expect("bot think frame 2");
    let step2 = botlib
        .step_bot_decision(&BotDecisionInput {
            client: sarge_client,
            goal_state: sarge.goal,
            move_state: sarge.movement,
            weapon_state: Some(sarge.weapon),
            init_move: make_bot_init_move(next_origin, step1.bot_input.viewangles, vel),
            inventory: &inventory,
            travel_flags: TFL_DEFAULT,
            server_time: 2100,
            prev_angles: [0.0; 3],
        })
        .expect("second Sarge step_bot_decision succeeds");
    assert!(
        step2.goal.is_some() && !step2.move_result.failure,
        "Sarge stays on track across consecutive frames"
    );
    assert!(
        step2.user_cmd.forward_move != 0 || step2.user_cmd.right_move != 0,
        "second frame UserCmd keeps moving Sarge"
    );

    botlib
        .shutdown()
        .expect("clean BotLib shutdown after q3dm1");
    assert!(
        !botlib.is_initialized(),
        "BotLib uninitialized after shutdown"
    );
}
