//! Integration tests for `aas_compiler` (`code/botlib/be_ea.c`, `be_interface.c`,
//! and `BotInputToUserCommand` in `code/game/ai_main.c`).

use std::path::Path;

use ioq3_botlib::aas_compiler::{
    ACTION_AFFIRMATIVE, ACTION_ATTACK, ACTION_CROUCH, ACTION_DELAYEDJUMP, ACTION_FOLLOWME,
    ACTION_GESTURE, ACTION_GETFLAG, ACTION_GUARDBASE, ACTION_JUMP, ACTION_JUMPEDLASTFRAME,
    ACTION_MOVEBACK, ACTION_MOVEDOWN, ACTION_MOVEFORWARD, ACTION_MOVELEFT, ACTION_MOVERIGHT,
    ACTION_MOVEUP, ACTION_NEGATIVE, ACTION_PATROL, ACTION_RESPAWN, ACTION_TALK, ACTION_USE,
    ACTION_WALK, BLERR_CANNOTOPENAASFILE, BLERR_INVALIDENTITYNUMBER, BLERR_LIBRARYNOTSETUP,
    BLERR_NOAASFILE, BLERR_NOERROR, BLERR_WRONGAASFILEID, BLERR_WRONGAASFILEVERSION,
    BOTLIB_API_VERSION, BUTTON_AFFIRMATIVE, BUTTON_ATTACK, BUTTON_FOLLOWME, BUTTON_GESTURE,
    BUTTON_GETFLAG, BUTTON_GUARDBASE, BUTTON_NEGATIVE, BUTTON_PATROL, BUTTON_TALK,
    BUTTON_USE_HOLDABLE, BUTTON_WALKING, BotInput, BotLibInterface, BotLibLifecycleState,
    EaClientCommand, ElementaryActions, MAX_CLIENTS, MAX_USERMOVE, angle_to_short,
    bot_input_to_usercmd,
};
use ioq3_botlib::aas_data::{
    AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode, AasPlane,
    AasPortal, AasReachability,
};
use ioq3_botlib::aas_entity::{BotEntityState, ET_PLAYER, SOLID_BBOX};
use ioq3_botlib::aas_file::{AAS_HEADER_SIZE, AAS_IDENT, AAS_VERSION_OLD};
use ioq3_botlib::aas_world::{AREA_GROUNDED, PRESENCE_CROUCH, PRESENCE_NORMAL, TRAVEL_WALK};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{vectoangles, vector_normalize, vector_subtract};

const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";
const Q3A_PAK0_PATH: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3/pak0.pk3";

fn push_i32(buf: &mut Vec<u8>, value: i32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_u16(buf: &mut Vec<u8>, value: u16) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_f32(buf: &mut Vec<u8>, value: f32) {
    buf.extend_from_slice(&value.to_bits().to_le_bytes());
}

fn push_vec3(buf: &mut Vec<u8>, v: [f32; 3]) {
    push_f32(buf, v[0]);
    push_f32(buf, v[1]);
    push_f32(buf, v[2]);
}

/// Serialize an [`AasData`] into a valid AAS v4 byte image for `load_map_bytes` tests.
fn encode_aas_v4(data: &AasData) -> Vec<u8> {
    let mut lumps: [Vec<u8>; 14] = std::array::from_fn(|_| Vec::new());

    for bbox in &data.bboxes {
        push_i32(&mut lumps[0], bbox.presence_type);
        push_i32(&mut lumps[0], bbox.flags);
        push_vec3(&mut lumps[0], bbox.mins);
        push_vec3(&mut lumps[0], bbox.maxs);
    }
    for &vertex in &data.vertices {
        push_vec3(&mut lumps[1], vertex);
    }
    for plane in &data.planes {
        push_vec3(&mut lumps[2], plane.normal);
        push_f32(&mut lumps[2], plane.dist);
        push_i32(&mut lumps[2], plane.plane_type);
    }
    for edge in &data.edges {
        push_i32(&mut lumps[3], edge.vertices[0]);
        push_i32(&mut lumps[3], edge.vertices[1]);
    }
    for &edge_idx in &data.edge_index {
        push_i32(&mut lumps[4], edge_idx);
    }
    for face in &data.faces {
        push_i32(&mut lumps[5], face.plane_num);
        push_i32(&mut lumps[5], face.face_flags);
        push_i32(&mut lumps[5], face.num_edges);
        push_i32(&mut lumps[5], face.first_edge);
        push_i32(&mut lumps[5], face.front_area);
        push_i32(&mut lumps[5], face.back_area);
    }
    for &face_idx in &data.face_index {
        push_i32(&mut lumps[6], face_idx);
    }
    for area in &data.areas {
        push_i32(&mut lumps[7], area.area_num);
        push_i32(&mut lumps[7], area.num_faces);
        push_i32(&mut lumps[7], area.first_face);
        push_vec3(&mut lumps[7], area.mins);
        push_vec3(&mut lumps[7], area.maxs);
        push_vec3(&mut lumps[7], area.center);
    }
    for settings in &data.area_settings {
        push_i32(&mut lumps[8], settings.contents);
        push_i32(&mut lumps[8], settings.area_flags);
        push_i32(&mut lumps[8], settings.presence_type);
        push_i32(&mut lumps[8], settings.cluster);
        push_i32(&mut lumps[8], settings.cluster_area_num);
        push_i32(&mut lumps[8], settings.num_reachable_areas);
        push_i32(&mut lumps[8], settings.first_reachable_area);
    }
    for reach in &data.reachability {
        push_i32(&mut lumps[9], reach.area_num);
        push_i32(&mut lumps[9], reach.face_num);
        push_i32(&mut lumps[9], reach.edge_num);
        push_vec3(&mut lumps[9], reach.start);
        push_vec3(&mut lumps[9], reach.end);
        push_i32(&mut lumps[9], reach.travel_type);
        push_u16(&mut lumps[9], reach.travel_time);
        push_u16(&mut lumps[9], 0);
    }
    for node in &data.nodes {
        push_i32(&mut lumps[10], node.plane_num);
        push_i32(&mut lumps[10], node.children[0]);
        push_i32(&mut lumps[10], node.children[1]);
    }
    for portal in &data.portals {
        push_i32(&mut lumps[11], portal.area_num);
        push_i32(&mut lumps[11], portal.front_cluster);
        push_i32(&mut lumps[11], portal.back_cluster);
        push_i32(&mut lumps[11], portal.cluster_area_num[0]);
        push_i32(&mut lumps[11], portal.cluster_area_num[1]);
    }
    for &portal_idx in &data.portal_index {
        push_i32(&mut lumps[12], portal_idx);
    }
    for cluster in &data.clusters {
        push_i32(&mut lumps[13], cluster.num_areas);
        push_i32(&mut lumps[13], cluster.num_reachability_areas);
        push_i32(&mut lumps[13], cluster.num_portals);
        push_i32(&mut lumps[13], cluster.first_portal);
    }

    let total_payload: usize = lumps.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(AAS_HEADER_SIZE + total_payload);
    out.extend_from_slice(&AAS_IDENT.to_le_bytes());
    out.extend_from_slice(&AAS_VERSION_OLD.to_le_bytes());
    push_i32(&mut out, data.bsp_checksum);

    let mut offset = AAS_HEADER_SIZE;
    for lump in &lumps {
        let off_i32 = i32::try_from(offset).unwrap_or(0);
        let len_i32 = i32::try_from(lump.len()).unwrap_or(0);
        push_i32(&mut out, off_i32);
        push_i32(&mut out, len_i32);
        offset += lump.len();
    }
    for lump in &lumps {
        out.extend_from_slice(lump);
    }
    out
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
    cluster: i32,
    cluster_area_num: i32,
    num_reachable_areas: i32,
    first_reachable_area: i32,
) -> AasAreaSettings {
    AasAreaSettings {
        contents: 0,
        area_flags: AREA_GROUNDED,
        presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
        cluster,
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
        travel_time: 35,
    }
}

/// Synthetic 2-area bidirectional corridor AAS v4 byte image.
fn synthetic_corridor_aas_bytes() -> Vec<u8> {
    let data = AasData {
        version: AAS_VERSION_OLD,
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
            make_settings(1, 0, 1, 1),
            make_settings(1, 1, 1, 2),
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
    encode_aas_v4(&data)
}

/// Synthetic 5-area AAS v4 byte image with two disconnected 2-area islands plus 1 isolated area.
fn synthetic_multi_island_aas_bytes() -> Vec<u8> {
    let data = AasData {
        version: AAS_VERSION_OLD,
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
        ],
        edges: vec![AasEdge::default()],
        edge_index: vec![0],
        faces: vec![AasFace::default()],
        face_index: vec![0],
        areas: vec![
            AasArea::default(),
            make_area(
                1,
                [0.0, 0.0, 0.0],
                [100.0, 100.0, 128.0],
                [50.0, 50.0, 24.0],
            ),
            make_area(
                2,
                [100.0, 0.0, 0.0],
                [200.0, 100.0, 128.0],
                [150.0, 50.0, 24.0],
            ),
            make_area(
                3,
                [400.0, 0.0, 0.0],
                [500.0, 100.0, 128.0],
                [450.0, 50.0, 24.0],
            ),
            make_area(
                4,
                [500.0, 0.0, 0.0],
                [600.0, 100.0, 128.0],
                [550.0, 50.0, 24.0],
            ),
            make_area(
                5,
                [900.0, 0.0, 0.0],
                [1000.0, 100.0, 128.0],
                [950.0, 50.0, 24.0],
            ),
        ],
        area_settings: vec![
            AasAreaSettings::default(),
            make_settings(1, 0, 1, 1),
            make_settings(1, 1, 1, 2),
            make_settings(1, 2, 1, 3),
            make_settings(1, 3, 1, 4),
            make_settings(0, 0, 0, 0),
        ],
        reachability: vec![
            AasReachability::default(),
            make_walk_reach(2, [95.0, 50.0, 24.0], [105.0, 50.0, 24.0]),
            make_walk_reach(1, [105.0, 50.0, 24.0], [95.0, 50.0, 24.0]),
            make_walk_reach(4, [495.0, 50.0, 24.0], [505.0, 50.0, 24.0]),
            make_walk_reach(3, [505.0, 50.0, 24.0], [495.0, 50.0, 24.0]),
        ],
        nodes: vec![
            AasNode::default(),
            AasNode {
                plane_num: 0,
                children: [-1, 0],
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
    encode_aas_v4(&data)
}

#[test]
fn action_flag_and_blerr_constants_match_q3a_botlib_header() {
    assert_eq!(BOTLIB_API_VERSION, 2, "BOTLIB_API_VERSION");
    assert_eq!(MAX_CLIENTS, 64, "MAX_CLIENTS");
    assert!(
        (MAX_USERMOVE - 400.0).abs() < f32::EPSILON,
        "MAX_USERMOVE must be 400.0"
    );

    assert_eq!(BLERR_NOERROR, 0, "BLERR_NOERROR");
    assert_eq!(BLERR_LIBRARYNOTSETUP, 1, "BLERR_LIBRARYNOTSETUP");
    assert_eq!(BLERR_INVALIDENTITYNUMBER, 2, "BLERR_INVALIDENTITYNUMBER");
    assert_eq!(BLERR_NOAASFILE, 3, "BLERR_NOAASFILE");
    assert_eq!(BLERR_CANNOTOPENAASFILE, 4, "BLERR_CANNOTOPENAASFILE");
    assert_eq!(BLERR_WRONGAASFILEID, 5, "BLERR_WRONGAASFILEID");
    assert_eq!(BLERR_WRONGAASFILEVERSION, 6, "BLERR_WRONGAASFILEVERSION");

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
fn ea_action_flags_and_weapon_view_move() {
    let mut ea = ElementaryActions::new();
    assert_eq!(ea.max_clients(), MAX_CLIENTS, "default slot capacity");

    ea.ea_attack(3);
    ea.ea_use(3);
    ea.ea_respawn(3);
    ea.ea_gesture(3);
    ea.ea_talk(3);
    ea.ea_walk(3);
    ea.ea_crouch(3);
    ea.ea_move_up(3);
    ea.ea_move_down(3);
    ea.ea_move_forward(3);
    ea.ea_move_back(3);
    ea.ea_move_left(3);
    ea.ea_move_right(3);
    ea.ea_action(3, ACTION_AFFIRMATIVE | ACTION_GETFLAG | ACTION_FOLLOWME);
    ea.ea_select_weapon(3, 5);
    ea.ea_view(3, [-12.5, 135.0, 0.0]);
    ea.ea_move(3, [0.0, 1.0, 0.0], 999.0);
    ea.ea_end_regular(3, 0.05);

    let Some(input) = ea.ea_get_input(3, 0.05) else {
        panic!("valid client 3 must return Some(BotInput)");
    };
    let expected_flags = ACTION_ATTACK
        | ACTION_USE
        | ACTION_RESPAWN
        | ACTION_GESTURE
        | ACTION_TALK
        | ACTION_WALK
        | ACTION_CROUCH
        | ACTION_MOVEUP
        | ACTION_MOVEDOWN
        | ACTION_MOVEFORWARD
        | ACTION_MOVEBACK
        | ACTION_MOVELEFT
        | ACTION_MOVERIGHT
        | ACTION_AFFIRMATIVE
        | ACTION_GETFLAG
        | ACTION_FOLLOWME;
    assert_eq!(input.actionflags, expected_flags, "accumulated EA flags");
    assert_eq!(input.weapon, 5, "selected weapon");
    assert_eq!(input.viewangles, [-12.5, 135.0, 0.0], "viewangles");
    assert_eq!(input.dir, [0.0, 1.0, 0.0], "move dir");
    assert!(
        (input.speed - MAX_USERMOVE).abs() < f32::EPSILON,
        "positive speed must clamp to MAX_USERMOVE"
    );
    assert!(
        (input.thinktime - 0.05).abs() < f32::EPSILON,
        "thinktime stamped by ea_get_input"
    );

    ea.ea_move(3, [1.0, 0.0, 0.0], -750.0);
    let Some(clamped_neg) = ea.ea_get_input(3, 0.1) else {
        panic!("client 3 must exist");
    };
    assert!(
        (clamped_neg.speed + MAX_USERMOVE).abs() < f32::EPSILON,
        "negative speed must clamp to -MAX_USERMOVE"
    );

    ea.ea_move(3, [1.0, 0.0, 0.0], f32::NAN);
    let Some(clamped_nan) = ea.ea_get_input(3, 0.1) else {
        panic!("client 3 must exist");
    };
    assert!(
        clamped_nan.speed.abs() < f32::EPSILON,
        "NaN speed must sanitize to 0.0"
    );
}

#[test]
fn ea_jump_and_delayed_jump_respect_jumped_last_frame_latch() {
    let mut ea = ElementaryActions::new();
    ea.ea_view(1, [5.0, 90.0, 0.0]);
    ea.ea_select_weapon(1, 7);
    ea.ea_move(1, [1.0, 0.0, 0.0], 300.0);
    ea.ea_jump(1);

    let Some(frame1) = ea.ea_get_input(1, 0.05) else {
        panic!("client 1 must exist");
    };
    assert_ne!(frame1.actionflags & ACTION_JUMP, 0, "frame 1 sets JUMP");
    assert_eq!(
        frame1.actionflags & ACTION_JUMPEDLASTFRAME,
        0,
        "frame 1 does not yet have JUMPEDLASTFRAME"
    );

    ea.ea_reset_input(1);
    let Some(after_reset1) = ea.ea_get_input(1, 0.0) else {
        panic!("client 1 must exist after reset");
    };
    assert_eq!(
        after_reset1.actionflags, ACTION_JUMPEDLASTFRAME,
        "reset after jump latches ACTION_JUMPEDLASTFRAME"
    );
    assert_eq!(after_reset1.dir, [0.0; 3], "reset clears dir");
    assert!(
        after_reset1.speed.abs() < f32::EPSILON,
        "reset clears speed"
    );
    assert_eq!(
        after_reset1.viewangles,
        [5.0, 90.0, 0.0],
        "reset preserves viewangles"
    );
    assert_eq!(after_reset1.weapon, 7, "reset preserves weapon");

    ea.ea_jump(1);
    ea.ea_delayed_jump(1);
    let Some(frame2) = ea.ea_get_input(1, 0.05) else {
        panic!("client 1 must exist on frame 2");
    };
    assert_eq!(
        frame2.actionflags & ACTION_JUMP,
        0,
        "ea_jump suppressed when ACTION_JUMPEDLASTFRAME is latched"
    );
    assert_eq!(
        frame2.actionflags & ACTION_DELAYEDJUMP,
        0,
        "ea_delayed_jump suppressed when ACTION_JUMPEDLASTFRAME is latched"
    );

    ea.ea_reset_input(1);
    ea.ea_delayed_jump(1);
    let Some(frame3) = ea.ea_get_input(1, 0.05) else {
        panic!("client 1 must exist on frame 3");
    };
    assert_eq!(
        frame3.actionflags & ACTION_JUMPEDLASTFRAME,
        0,
        "reset after non-jump frame clears latch"
    );
    assert_ne!(
        frame3.actionflags & ACTION_DELAYEDJUMP,
        0,
        "ea_delayed_jump succeeds once latch is cleared"
    );
}

#[test]
fn ea_chat_and_command_queue_fifo_and_drain() {
    let mut ea = ElementaryActions::new();
    ea.ea_say(0, "Good luck!");
    ea.ea_say_team(0, "Guard the base");
    ea.ea_command(0, "kill");

    assert_eq!(
        ea.pending_commands(0).len(),
        3,
        "three commands should be pending before drain"
    );

    let drained = ea.drain_commands(0);
    assert_eq!(
        drained,
        vec![
            EaClientCommand::Say("Good luck!".to_string()),
            EaClientCommand::SayTeam("Guard the base".to_string()),
            EaClientCommand::Command("kill".to_string()),
        ],
        "commands must drain in FIFO order"
    );
    assert_eq!(
        drained[0].to_command_string(),
        "say Good luck!",
        "Say formats with say prefix"
    );
    assert_eq!(
        drained[1].to_command_string(),
        "say_team Guard the base",
        "SayTeam formats with say_team prefix"
    );
    assert_eq!(
        drained[2].to_command_string(),
        "kill",
        "Command passes raw string"
    );
    assert!(
        ea.drain_commands(0).is_empty(),
        "second drain must be empty"
    );
}

#[test]
fn ea_out_of_range_client_guards_do_not_panic() {
    let mut ea = ElementaryActions::with_max_clients(4);
    assert_eq!(ea.max_clients(), 4, "custom max_clients respected");

    let oob = 4;
    ea.ea_say(oob, "ignored");
    ea.ea_say_team(oob, "ignored");
    ea.ea_command(oob, "ignored");
    ea.ea_action(oob, ACTION_ATTACK);
    ea.ea_attack(oob);
    ea.ea_use(oob);
    ea.ea_respawn(oob);
    ea.ea_gesture(oob);
    ea.ea_talk(oob);
    ea.ea_crouch(oob);
    ea.ea_jump(oob);
    ea.ea_delayed_jump(oob);
    ea.ea_move_up(oob);
    ea.ea_move_down(oob);
    ea.ea_move_forward(oob);
    ea.ea_move_back(oob);
    ea.ea_move_left(oob);
    ea.ea_move_right(oob);
    ea.ea_select_weapon(oob, 9);
    ea.ea_view(oob, [1.0, 2.0, 3.0]);
    ea.ea_move(oob, [1.0, 0.0, 0.0], 400.0);
    ea.ea_end_regular(oob, 0.1);
    ea.ea_reset_input(oob);

    assert!(
        ea.ea_get_input(oob, 0.05).is_none(),
        "out-of-range client must return None from ea_get_input"
    );
    assert!(
        ea.ea_get_input(MAX_CLIENTS + 10, 0.05).is_none(),
        "far out-of-range client must return None"
    );
    assert!(
        ea.drain_commands(oob).is_empty(),
        "out-of-range drain_commands must return empty Vec"
    );
}

#[test]
fn bot_input_to_usercmd_projects_world_dir_onto_yaw_basis() {
    // Facing +X (yaw = 0): world +X is forward, world -Y is right.
    let forward_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [1.0, 0.0, 0.0],
            speed: 400.0,
            viewangles: [0.0, 0.0, 0.0],
            ..BotInput::default()
        },
        1000,
        [0, 0, 0],
    );
    assert_eq!(forward_cmd.server_time, 1000, "server_time preserved");
    assert_eq!(forward_cmd.forward_move, 127, "+X at yaw 0 -> forward 127");
    assert_eq!(forward_cmd.right_move, 0, "+X at yaw 0 -> right 0");
    assert_eq!(forward_cmd.up_move, 0, "+X at yaw 0 -> up 0");

    // Facing +Y (yaw = 90): world +X is right (+127), world -Y is backward (-127).
    let strafe_right_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [1.0, 0.0, 0.0],
            speed: 400.0,
            viewangles: [0.0, 90.0, 0.0],
            ..BotInput::default()
        },
        1050,
        [0, 0, 0],
    );
    assert_eq!(
        strafe_right_cmd.forward_move, 0,
        "+X at yaw 90 -> forward 0"
    );
    assert_eq!(
        strafe_right_cmd.right_move, 127,
        "+X at yaw 90 -> right +127"
    );

    // Facing -X (yaw = 180): world +X is directly behind (-127).
    let back_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [1.0, 0.0, 0.0],
            speed: 200.0,
            viewangles: [0.0, 180.0, 0.0],
            ..BotInput::default()
        },
        1100,
        [0, 0, 0],
    );
    assert_eq!(
        back_cmd.forward_move, -63,
        "+X at yaw 180 with speed 200 -> forward -63"
    );
    assert_eq!(back_cmd.right_move, 0, "+X at yaw 180 -> right 0");

    // Diagonal movement at yaw = 45 moving along +X: f == r -> max-axis norm sets both to +127.
    let diag_cmd = bot_input_to_usercmd(
        &BotInput {
            dir: [1.0, 0.0, 0.0],
            speed: 400.0,
            viewangles: [0.0, 45.0, 0.0],
            ..BotInput::default()
        },
        1150,
        [0, 0, 0],
    );
    assert_eq!(
        diag_cmd.forward_move, 127,
        "diagonal projection normalizes max axis to +127"
    );
    assert_eq!(
        diag_cmd.right_move, 127,
        "diagonal projection sets equal orthogonal axis to +127"
    );
}

#[test]
fn bot_input_to_usercmd_3d_swim_projection_uses_pitch() {
    // Looking up 45 degrees (pitch = -45 in Q3A) and swimming straight up [0, 0, 1].
    let swim_up = bot_input_to_usercmd(
        &BotInput {
            dir: [0.0, 0.0, 1.0],
            speed: 400.0,
            viewangles: [-45.0, 0.0, 0.0],
            ..BotInput::default()
        },
        2000,
        [0, 0, 0],
    );
    assert_eq!(
        swim_up.forward_move, 127,
        "looking up 45 deg and moving +Z projects forward"
    );
    assert_eq!(
        swim_up.up_move, 127,
        "looking up 45 deg and moving +Z projects positive up_move"
    );
    assert_eq!(swim_up.right_move, 0, "no lateral component");
}

#[test]
fn bot_input_to_usercmd_action_overrides_jump_crouch_and_movement() {
    let jump_cmd = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_DELAYEDJUMP | ACTION_MOVEFORWARD | ACTION_MOVELEFT,
            ..BotInput::default()
        },
        3000,
        [0, 0, 0],
    );
    assert_eq!(jump_cmd.forward_move, 127, "ACTION_MOVEFORWARD -> 127");
    assert_eq!(jump_cmd.right_move, -127, "ACTION_MOVELEFT -> -127");
    assert_eq!(
        jump_cmd.up_move, 127,
        "ACTION_DELAYEDJUMP expands to ACTION_JUMP -> up_move 127"
    );

    let crouch_cmd = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_CROUCH | ACTION_MOVEBACK | ACTION_MOVERIGHT,
            ..BotInput::default()
        },
        3050,
        [0, 0, 0],
    );
    assert_eq!(crouch_cmd.forward_move, -127, "ACTION_MOVEBACK -> -127");
    assert_eq!(crouch_cmd.right_move, 127, "ACTION_MOVERIGHT -> 127");
    assert_eq!(crouch_cmd.up_move, -127, "ACTION_CROUCH -> up_move -127");

    let move_up_cmd = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_MOVEUP,
            ..BotInput::default()
        },
        3100,
        [0, 0, 0],
    );
    assert_eq!(move_up_cmd.up_move, 127, "ACTION_MOVEUP -> up_move 127");

    let move_down_cmd = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_MOVEDOWN,
            ..BotInput::default()
        },
        3150,
        [0, 0, 0],
    );
    assert_eq!(
        move_down_cmd.up_move, -127,
        "ACTION_MOVEDOWN -> up_move -127"
    );
}

#[test]
fn bot_input_to_usercmd_maps_all_buttons_and_weapon_byte() {
    let all_flags = ACTION_ATTACK
        | ACTION_TALK
        | ACTION_USE
        | ACTION_GESTURE
        | ACTION_WALK
        | ACTION_AFFIRMATIVE
        | ACTION_NEGATIVE
        | ACTION_GETFLAG
        | ACTION_GUARDBASE
        | ACTION_PATROL
        | ACTION_FOLLOWME;

    let cmd = bot_input_to_usercmd(
        &BotInput {
            actionflags: all_flags,
            weapon: 6,
            ..BotInput::default()
        },
        4000,
        [0, 0, 0],
    );
    let expected_buttons = BUTTON_ATTACK
        | BUTTON_TALK
        | BUTTON_USE_HOLDABLE
        | BUTTON_GESTURE
        | BUTTON_WALKING
        | BUTTON_AFFIRMATIVE
        | BUTTON_NEGATIVE
        | BUTTON_GETFLAG
        | BUTTON_GUARDBASE
        | BUTTON_PATROL
        | BUTTON_FOLLOWME;
    assert_eq!(
        cmd.buttons, expected_buttons,
        "all ACTION_* flags must map to corresponding BUTTON_* bits"
    );
    assert_eq!(cmd.weapon, 6, "weapon byte matches weapon index");

    let respawn_cmd = bot_input_to_usercmd(
        &BotInput {
            actionflags: ACTION_RESPAWN,
            weapon: -5,
            ..BotInput::default()
        },
        4050,
        [0, 0, 0],
    );
    assert_eq!(
        respawn_cmd.buttons, BUTTON_ATTACK,
        "ACTION_RESPAWN sets BUTTON_ATTACK"
    );
    assert_eq!(respawn_cmd.weapon, 0, "negative weapon clamps to 0");

    let clamped_high = bot_input_to_usercmd(
        &BotInput {
            weapon: 999,
            ..BotInput::default()
        },
        4100,
        [0, 0, 0],
    );
    assert_eq!(clamped_high.weapon, 255, "weapon > 255 clamps to u8::MAX");
}

#[test]
fn bot_input_to_usercmd_subtracts_delta_angles_with_16bit_wrap() {
    assert_eq!(angle_to_short(90.0), 16_384, "ANGLE2SHORT(90) == 16384");
    assert_eq!(angle_to_short(180.0), 32_768, "ANGLE2SHORT(180) == 32768");
    assert_eq!(angle_to_short(270.0), 49_152, "ANGLE2SHORT(270) == 49152");

    // 90 deg (16384) - 4096 = 12288; 0 deg - 16384 = -16384; 270 deg (-16384) - (-16384) = 0.
    let cmd = bot_input_to_usercmd(
        &BotInput {
            viewangles: [0.0, 90.0, 270.0],
            ..BotInput::default()
        },
        5000,
        [16_384, 4_096, -16_384],
    );
    assert_eq!(cmd.angles[0], -16_384, "pitch 0 - 16384 wraps to -16384");
    assert_eq!(cmd.angles[1], 12_288, "yaw 16384 - 4096 == 12288");
    assert_eq!(cmd.angles[2], 0, "roll -16384 - (-16384) == 0");

    // Wrap across 16-bit signed boundary: 180 deg (-32768) - 1 == +32767.
    let wrap_cmd = bot_input_to_usercmd(
        &BotInput {
            viewangles: [180.0, 0.0, 0.0],
            ..BotInput::default()
        },
        5050,
        [1, 0, 0],
    );
    assert_eq!(
        wrap_cmd.angles[0], 32_767,
        "16-bit signed wrap: -32768 - 1 == 32767"
    );
}

#[test]
fn botlib_interface_guards_before_setup_and_after_shutdown() {
    let mut iface = BotLibInterface::new();
    assert_eq!(
        iface.lifecycle_state(),
        &BotLibLifecycleState::Uninitialized,
        "starts uninitialized"
    );
    assert!(!iface.is_setup(), "is_setup is false initially");

    assert_eq!(
        iface.shutdown(),
        BLERR_LIBRARYNOTSETUP,
        "shutdown before setup returns BLERR_LIBRARYNOTSETUP"
    );
    assert_eq!(
        iface.start_frame(1.0),
        BLERR_LIBRARYNOTSETUP,
        "start_frame before setup returns BLERR_LIBRARYNOTSETUP"
    );
    assert_eq!(
        iface.load_map_bytes("q3dm1", &[1, 2, 3]),
        BLERR_LIBRARYNOTSETUP,
        "load_map_bytes before setup returns BLERR_LIBRARYNOTSETUP"
    );
    assert_eq!(
        iface.update_entity(0, &BotEntityState::default()),
        BLERR_LIBRARYNOTSETUP,
        "update_entity before setup returns BLERR_LIBRARYNOTSETUP"
    );

    // LibVars may be configured before setup just like in be_interface.c.
    assert_eq!(
        iface.var_set("maxclients", "16"),
        BLERR_NOERROR,
        "var_set works before setup"
    );
    assert_eq!(iface.var_get("maxclients"), "16", "var_get reflects set");

    assert_eq!(iface.setup(), BLERR_NOERROR, "setup succeeds");
    assert_eq!(
        iface.ea().max_clients(),
        16,
        "setup honors maxclients libvar"
    );
    assert_eq!(iface.shutdown(), BLERR_NOERROR, "shutdown succeeds");
    assert_eq!(
        iface.lifecycle_state(),
        &BotLibLifecycleState::Uninitialized,
        "returns to Uninitialized after shutdown"
    );
    assert_eq!(
        iface.start_frame(2.0),
        BLERR_LIBRARYNOTSETUP,
        "start_frame after shutdown returns BLERR_LIBRARYNOTSETUP"
    );
    assert_eq!(iface.var_get("maxclients"), "", "shutdown clears libvars");
}

#[test]
fn botlib_interface_full_lifecycle_var_frame_map_entity_ea_shutdown() {
    let mut iface = BotLibInterface::new();
    assert_eq!(
        iface.var_set("maxentities", "64"),
        BLERR_NOERROR,
        "configure maxentities"
    );
    assert_eq!(iface.setup(), BLERR_NOERROR, "setup");
    assert_eq!(
        iface.lifecycle_state(),
        &BotLibLifecycleState::Ready,
        "state transitions to Ready after setup"
    );

    assert_eq!(
        iface.var_set("sv_gravity", "800"),
        BLERR_NOERROR,
        "var_set after setup"
    );
    assert_eq!(iface.var_get("sv_gravity"), "800", "var_get string");
    assert!(
        (iface.var_get_value("sv_gravity") - 800.0).abs() < f32::EPSILON,
        "var_get_value parses float"
    );

    assert_eq!(
        iface.start_frame(1.5),
        BLERR_NOERROR,
        "start_frame before map"
    );
    assert_eq!(
        iface.update_entity(1, &BotEntityState::default()),
        BLERR_NOAASFILE,
        "update_entity before map returns BLERR_NOAASFILE"
    );

    let aas_bytes = synthetic_corridor_aas_bytes();
    assert_eq!(
        iface.load_map_bytes("corridor", &aas_bytes),
        BLERR_NOERROR,
        "load_map_bytes succeeds on synthetic AAS"
    );
    assert_eq!(
        iface.lifecycle_state(),
        &BotLibLifecycleState::MapLoaded {
            map_name: "corridor".to_string(),
            frame_time: 1.5,
        },
        "state transitions to MapLoaded with current frame_time"
    );

    assert_eq!(
        iface.start_frame(2.25),
        BLERR_NOERROR,
        "start_frame updates MapLoaded time"
    );
    assert_eq!(
        iface.lifecycle_state(),
        &BotLibLifecycleState::MapLoaded {
            map_name: "corridor".to_string(),
            frame_time: 2.25,
        },
        "MapLoaded tracks latest frame_time"
    );

    let player_state = BotEntityState {
        entity_type: ET_PLAYER,
        origin: [0.0, 0.0, 24.0],
        old_origin: [0.0, 0.0, 24.0],
        mins: [-15.0, -15.0, -24.0],
        maxs: [15.0, 15.0, 32.0],
        solid: SOLID_BBOX,
        ..BotEntityState::default()
    };
    assert_eq!(
        iface.update_entity(1, &player_state),
        BLERR_NOERROR,
        "valid entity update succeeds"
    );
    assert_eq!(
        iface.update_entity(128, &player_state),
        BLERR_INVALIDENTITYNUMBER,
        "out-of-range entity returns BLERR_INVALIDENTITYNUMBER"
    );

    assert!(
        iface.export().aas_world().is_some(),
        "export exposes loaded AasWorld"
    );
    assert_eq!(
        iface.export_mut().max_entities(),
        64,
        "export_mut mirrors configured maxentities"
    );

    iface.ea_mut().ea_move(1, [1.0, 0.0, 0.0], 350.0);
    iface.ea_mut().ea_attack(1);
    let Some(bot_input) = iface.ea_mut().ea_get_input(1, 0.05) else {
        panic!("client 1 input must be present");
    };
    let ucmd = bot_input_to_usercmd(&bot_input, 2250, [0, 0, 0]);
    assert_ne!(ucmd.buttons & BUTTON_ATTACK, 0, "attack button emitted");
    assert!(ucmd.forward_move > 100, "forward move emitted");

    assert_eq!(iface.shutdown(), BLERR_NOERROR, "shutdown succeeds");
    assert!(
        iface.export().aas_world().is_none(),
        "shutdown unloads AasWorld"
    );
}

#[test]
fn botlib_interface_load_map_bytes_error_codes() {
    let mut iface = BotLibInterface::new();
    assert_eq!(iface.setup(), BLERR_NOERROR, "setup");

    assert_eq!(
        iface.load_map_bytes("empty", &[]),
        BLERR_NOAASFILE,
        "empty slice returns BLERR_NOAASFILE"
    );
    assert_eq!(
        iface.load_map_bytes("short", &[0x45, 0x41, 0x41, 0x53]),
        BLERR_CANNOTOPENAASFILE,
        "truncated header returns BLERR_CANNOTOPENAASFILE"
    );

    let mut bad_ident = vec![0_u8; AAS_HEADER_SIZE];
    bad_ident[0..4].copy_from_slice(b"NOPE");
    assert_eq!(
        iface.load_map_bytes("bad_ident", &bad_ident),
        BLERR_WRONGAASFILEID,
        "wrong magic returns BLERR_WRONGAASFILEID"
    );

    let mut bad_version = vec![0_u8; AAS_HEADER_SIZE];
    bad_version[0..4].copy_from_slice(&AAS_IDENT.to_le_bytes());
    bad_version[4..8].copy_from_slice(&99_u32.to_le_bytes());
    assert_eq!(
        iface.load_map_bytes("bad_version", &bad_version),
        BLERR_WRONGAASFILEVERSION,
        "unsupported version returns BLERR_WRONGAASFILEVERSION"
    );
    assert_eq!(
        iface.lifecycle_state(),
        &BotLibLifecycleState::Ready,
        "failed map loads keep lifecycle in Ready"
    );
}

#[test]
fn connectivity_report_detects_single_and_multiple_components_and_isolated() {
    let mut iface = BotLibInterface::new();
    let unloaded = iface.verify_map_reachability_connectivity();
    assert!(!unloaded.map_loaded, "unloaded report has map_loaded=false");
    assert!(!unloaded.is_healthy(), "unloaded report is not healthy");

    assert_eq!(iface.setup(), BLERR_NOERROR, "setup");
    assert_eq!(
        iface.load_map_bytes("corridor", &synthetic_corridor_aas_bytes()),
        BLERR_NOERROR,
        "load corridor"
    );
    let corridor = iface.verify_map_reachability_connectivity();
    assert!(corridor.is_healthy(), "corridor must be healthy");
    assert_eq!(corridor.total_areas, 2, "corridor has 2 areas");
    assert_eq!(
        corridor.areas_with_reachability, 2,
        "both corridor areas have reachability"
    );
    assert_eq!(corridor.total_reachabilities, 2, "2 bidirectional links");
    assert_eq!(corridor.connected_components, 1, "1 connected component");
    assert_eq!(
        corridor.largest_component_areas, 2,
        "largest component has 2 areas"
    );
    assert_eq!(corridor.isolated_areas, 0, "0 isolated areas");
    assert_eq!(corridor.dangling_reachabilities, 0, "0 dangling links");
    assert_eq!(
        corridor.directed_reachable_from_seed, 2,
        "directed BFS reaches both areas"
    );
    assert!(
        (corridor.largest_component_ratio - 1.0).abs() < 1e-5,
        "100% of participating areas in largest component"
    );

    assert_eq!(
        iface.load_map_bytes("islands", &synthetic_multi_island_aas_bytes()),
        BLERR_NOERROR,
        "load multi-island world"
    );
    let islands = iface.verify_map_reachability_connectivity();
    assert!(islands.map_loaded, "islands map loaded");
    assert_eq!(islands.total_areas, 5, "5 non-dummy areas");
    assert_eq!(
        islands.areas_with_reachability, 4,
        "4 areas have outgoing reachability"
    );
    assert_eq!(islands.total_reachabilities, 4, "4 total links");
    assert_eq!(islands.connected_components, 2, "2 disconnected islands");
    assert_eq!(
        islands.largest_component_areas, 2,
        "each island has 2 areas"
    );
    assert_eq!(islands.isolated_areas, 1, "area 5 is isolated");
    assert_eq!(islands.dangling_reachabilities, 0, "0 dangling links");
    assert_eq!(
        islands.directed_reachable_from_seed, 2,
        "directed BFS from island seed visits 2 areas"
    );
    assert!(
        (islands.largest_component_ratio - 0.5).abs() < 1e-5,
        "largest island covers 2 of 4 participating areas"
    );
}

fn verify_sarge_usercmd_on_seed(
    iface: &mut BotLibInterface,
    seed_area: ioq3_botlib::aas_world::AreaId,
) {
    let Some(world) = iface.export().aas_world() else {
        panic!("q3dm1 AasWorld must be loaded");
    };
    let Some(area_info) = world.area_info(seed_area) else {
        panic!("seed area must have AasAreaInfo");
    };
    let Some(first_reach) = world.area_reachabilities(seed_area).first() else {
        panic!("seed area must have at least one outgoing reachability");
    };
    let start_pos = area_info.center;
    let mut move_dir = vector_subtract(&first_reach.end, &first_reach.start);
    if vector_normalize(&mut move_dir) < 1e-4 {
        move_dir = [1.0, 0.0, 0.0];
    }
    let ideal_angles = vectoangles(&move_dir);

    let sarge_client = 0_usize;
    let sarge_entity = BotEntityState {
        entity_type: ET_PLAYER,
        origin: start_pos,
        old_origin: start_pos,
        angles: ideal_angles,
        mins: [-15.0, -15.0, -24.0],
        maxs: [15.0, 15.0, 32.0],
        solid: SOLID_BBOX,
        weapon: 2,
        ..BotEntityState::default()
    };
    assert_eq!(
        iface.update_entity(sarge_client, &sarge_entity),
        BLERR_NOERROR,
        "update Sarge entity in q3dm1"
    );

    iface.ea_mut().ea_view(sarge_client, ideal_angles);
    iface.ea_mut().ea_move(sarge_client, move_dir, 400.0);
    iface.ea_mut().ea_select_weapon(sarge_client, 2);
    iface.ea_mut().ea_attack(sarge_client);
    iface
        .ea_mut()
        .ea_say(sarge_client, "Sarge locking onto q3dm1");

    let Some(sarge_input) = iface.ea_mut().ea_get_input(sarge_client, 0.05) else {
        panic!("Sarge BotInput must be available");
    };
    let sarge_cmd = bot_input_to_usercmd(&sarge_input, 100, [0, 0, 0]);
    assert_eq!(sarge_cmd.server_time, 100, "Sarge UserCmd server_time");
    assert_eq!(sarge_cmd.weapon, 2, "Sarge selects machinegun");
    assert_ne!(
        sarge_cmd.buttons & BUTTON_ATTACK,
        0,
        "Sarge firing BUTTON_ATTACK"
    );
    assert!(
        sarge_cmd.forward_move > 90,
        "Sarge moving toward real q3dm1 reachability must have strong forward_move, got {}",
        sarge_cmd.forward_move
    );

    let cmds = iface.ea_mut().drain_commands(sarge_client);
    assert_eq!(
        cmds,
        vec![EaClientCommand::Say("Sarge locking onto q3dm1".to_string())],
        "Sarge chat command drained"
    );
    iface.ea_mut().ea_reset_input(sarge_client);
}

#[test]
fn real_q3dm1_aas_botlib_interface_connectivity_and_sarge_usercmd() {
    if !Path::new(Q3A_PAK0_PATH).exists() {
        return;
    }

    let paks = PakSet::open(Path::new(Q3A_BASEQ3_DIR))
        .unwrap_or_else(|err| panic!("failed to open Q3A baseq3 pak dir: {err}"));
    let Some(aas_bytes) = paks
        .read_file("maps/q3dm1.aas")
        .unwrap_or_else(|err| panic!("failed to read maps/q3dm1.aas: {err}"))
    else {
        panic!("maps/q3dm1.aas missing from pak0.pk3");
    };

    let mut iface = BotLibInterface::new();
    assert_eq!(
        iface.var_set("bot_developer", "0"),
        BLERR_NOERROR,
        "var_set before setup"
    );
    assert_eq!(iface.setup(), BLERR_NOERROR, "BotLibInterface setup");
    assert_eq!(iface.start_frame(0.1), BLERR_NOERROR, "start_frame");
    assert_eq!(
        iface.load_map_bytes("q3dm1", &aas_bytes),
        BLERR_NOERROR,
        "load real maps/q3dm1.aas"
    );
    assert_eq!(
        iface.lifecycle_state(),
        &BotLibLifecycleState::MapLoaded {
            map_name: "q3dm1".to_string(),
            frame_time: 0.1,
        },
        "q3dm1 lifecycle state"
    );

    let report = iface.verify_map_reachability_connectivity();
    assert!(
        report.is_healthy(),
        "q3dm1 AAS connectivity must be healthy"
    );
    assert!(
        report.total_areas > 100,
        "q3dm1 must have >100 AAS areas, got {}",
        report.total_areas
    );
    assert!(
        report.total_reachabilities > 100,
        "q3dm1 must have >100 reachability links, got {}",
        report.total_reachabilities
    );
    assert_eq!(
        report.dangling_reachabilities, 0,
        "q3dm1 must have zero dangling reachabilities"
    );
    assert!(
        report.largest_component_areas > 100,
        "q3dm1 main connected component must exceed 100 areas, got {}",
        report.largest_component_areas
    );
    assert!(
        report.directed_reachable_from_seed > 100,
        "directed BFS from seed on q3dm1 must reach >100 areas, got {}",
        report.directed_reachable_from_seed
    );

    let Some(seed_area) = report.seed_area else {
        panic!("q3dm1 connectivity report must identify a seed area");
    };
    verify_sarge_usercmd_on_seed(&mut iface, seed_area);
    assert_eq!(iface.shutdown(), BLERR_NOERROR, "BotLibInterface shutdown");
}
