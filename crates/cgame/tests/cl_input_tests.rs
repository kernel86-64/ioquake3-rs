use ioq3_cgame::cl_input::{
    BUTTON_ANY, BUTTON_ATTACK, BUTTON_GESTURE, BUTTON_TALK, BUTTON_USE_HOLDABLE, BUTTON_WALKING,
    CLC_CLIENTCOMMAND, CLC_EOF, CLC_MOVE, CLC_MOVENODELTA, CMD_BACKUP, CMD_MASK, ClInputState,
    InputSettings, KeyButton, MAX_PACKET_USERCMDS, MoveDeltaMode, PITCH, ROLL, YAW, angle_to_short,
    clamp_move_axis, short_to_angle,
};
use ioq3_qcommon::msg::{Msg, UserCmd, hash_key};

const EPSILON: f32 = 1e-4;

fn assert_approx(actual: f32, expected: f32, label: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= EPSILON,
        "{label}: expected {expected}, got {actual} (diff {diff})"
    );
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedMovePacket {
    server_id: i32,
    message_acknowledge: i32,
    reliable_acknowledge: i32,
    reliable_cmds: Vec<(i32, String)>,
    move_opcode: Option<i32>,
    cmds: Vec<UserCmd>,
    saw_eof: bool,
}

fn decode_move_packet(
    bytes: &[u8],
    checksum_feed: i32,
    last_server_command: &str,
) -> DecodedMovePacket {
    let mut msg = Msg::from_bytes(bytes);
    msg.begin_reading();

    let server_id = msg.read_long();
    let message_acknowledge = msg.read_long();
    let reliable_acknowledge = msg.read_long();

    let mut reliable_cmds = Vec::new();
    let mut opcode = msg.read_byte();
    while opcode == CLC_CLIENTCOMMAND {
        let seq = msg.read_long();
        let text = msg.read_string();
        reliable_cmds.push((seq, text));
        opcode = msg.read_byte();
    }

    let mut move_opcode = None;
    let mut cmds = Vec::new();
    if opcode == CLC_MOVE || opcode == CLC_MOVENODELTA {
        move_opcode = Some(opcode);
        let count = msg.read_byte();
        assert!(
            (1..=32).contains(&count),
            "decoded move cmd count should be in 1..=32, got {count}"
        );

        let key =
            checksum_feed ^ message_acknowledge ^ hash_key(last_server_command.as_bytes(), 32);
        let mut old_cmd = UserCmd::default();
        for _ in 0..count {
            let mut next_cmd = UserCmd::default();
            msg.read_delta_usercmd_key(key, &old_cmd, &mut next_cmd);
            cmds.push(next_cmd);
            old_cmd = next_cmd;
        }
        opcode = msg.read_byte();
    }

    let saw_eof = opcode == CLC_EOF;
    DecodedMovePacket {
        server_id,
        message_acknowledge,
        reliable_acknowledge,
        reliable_cmds,
        move_opcode,
        cmds,
        saw_eof,
    }
}

#[test]
fn constants_and_wire_helpers_match_q3() {
    assert_eq!(CMD_BACKUP, 64, "CMD_BACKUP must be 64");
    assert_eq!(CMD_MASK, 63, "CMD_MASK must be 63");
    assert_eq!(MAX_PACKET_USERCMDS, 32, "MAX_PACKET_USERCMDS must be 32");
    assert_eq!(CLC_MOVE, 2, "CLC_MOVE must be 2");
    assert_eq!(CLC_MOVENODELTA, 3, "CLC_MOVENODELTA must be 3");
    assert_eq!(CLC_CLIENTCOMMAND, 4, "CLC_CLIENTCOMMAND must be 4");
    assert_eq!(CLC_EOF, 5, "CLC_EOF must be 5");
    assert_eq!(BUTTON_ATTACK, 1, "BUTTON_ATTACK must be 1");
    assert_eq!(BUTTON_TALK, 2, "BUTTON_TALK must be 2");
    assert_eq!(BUTTON_USE_HOLDABLE, 4, "BUTTON_USE_HOLDABLE must be 4");
    assert_eq!(BUTTON_GESTURE, 8, "BUTTON_GESTURE must be 8");
    assert_eq!(BUTTON_WALKING, 16, "BUTTON_WALKING must be 16");
    assert_eq!(BUTTON_ANY, 2048, "BUTTON_ANY must be 2048");

    assert_eq!(angle_to_short(0.0), 0, "0 deg packs to 0");
    assert_eq!(angle_to_short(90.0), 16_384, "90 deg packs to 16384");
    assert_eq!(angle_to_short(180.0), 32_768, "180 deg packs to 32768");
    assert_eq!(angle_to_short(270.0), 49_152, "270 deg packs to 49152");
    assert_eq!(angle_to_short(-90.0), 49_152, "-90 deg wraps to 49152");
    assert_eq!(angle_to_short(360.0), 0, "360 deg wraps to 0");
    assert_approx(short_to_angle(16_384), 90.0, "16384 unpacks to 90 deg");

    assert_eq!(clamp_move_axis(250), 127, "clamp upper bound to 127");
    assert_eq!(clamp_move_axis(-128), -127, "clamp -128 to -127");
    assert_eq!(clamp_move_axis(-254), -127, "clamp -254 to -127");
    assert_eq!(clamp_move_axis(-64), -64, "preserve -64");
    assert_eq!(clamp_move_axis(64), 64, "preserve 64");

    let defaults = InputSettings::default();
    assert_approx(defaults.sensitivity, 5.0, "default sensitivity");
    assert_approx(defaults.m_yaw, 0.022, "default m_yaw");
    assert_approx(defaults.m_pitch, 0.022, "default m_pitch");
    assert!(!defaults.m_filter, "default m_filter is false");
    assert!(defaults.cl_run, "default cl_run is true");
    assert!(defaults.freelook, "default freelook is true");
    assert_eq!(defaults.cl_maxpackets, 30, "default cl_maxpackets is 30");
    assert_eq!(defaults.cl_packetdup, 1, "default cl_packetdup is 1");

    let low = InputSettings {
        cl_maxpackets: 5,
        cl_packetdup: -3,
        ..InputSettings::default()
    };
    assert_eq!(low.clamped_maxpackets(), 15, "min cl_maxpackets is 15");
    assert_eq!(low.clamped_packetdup(), 0, "min cl_packetdup is 0");

    let high = InputSettings {
        cl_maxpackets: 500,
        cl_packetdup: 12,
        ..InputSettings::default()
    };
    assert_eq!(high.clamped_maxpackets(), 125, "max cl_maxpackets is 125");
    assert_eq!(high.clamped_packetdup(), 5, "max cl_packetdup is 5");
}

#[test]
fn key_button_subframe_press_and_release() {
    let mut btn = KeyButton::new();
    let key_w = i32::from(b'w');

    // Frame [1000, 1016] (16 ms): pressed at 1004, released at 1012 => 8 ms / 16 ms = 0.5.
    btn.key_down(Some(key_w), 1004);
    assert!(btn.active, "button must be active after key_down");
    assert!(btn.was_pressed, "was_pressed must be latched on key_down");

    btn.key_up(Some(key_w), 1012, 16);
    assert!(!btn.active, "button must be inactive after key_up");
    assert!(
        btn.was_pressed,
        "was_pressed stays latched until consumed by CL_CmdButtons"
    );
    assert_eq!(btn.msec, 8, "accumulated msec should be 1012 - 1004 = 8");

    let frac1 = btn.key_state(1016, 16);
    assert_approx(frac1, 0.5, "mid-frame press+release fraction");
    assert_eq!(btn.msec, 0, "key_state must clear accumulated msec");

    let frac2 = btn.key_state(1032, 16);
    assert_approx(frac2, 0.0, "subsequent idle frame must return 0.0");
}

#[test]
fn key_button_held_across_multiple_frames_and_retapped() {
    let mut btn = KeyButton::new();
    let key_w = i32::from(b'w');

    // Frame 1 [1000, 1016]: pressed halfway at 1008 and held through frame end.
    btn.key_down(Some(key_w), 1008);
    assert_approx(btn.key_state(1016, 16), 0.5, "frame 1 half-held fraction");
    assert_eq!(
        btn.downtime, 1016,
        "downtime must advance to frame_time when still active"
    );

    // Frame 2 [1016, 1032]: held for the entire frame.
    assert_approx(btn.key_state(1032, 16), 1.0, "frame 2 full-held fraction");
    assert_eq!(btn.downtime, 1032, "downtime must advance to 1032");

    // Frame 3 [1032, 1048]: released at 1036 (+4ms), re-pressed at 1042 and held to 1048 (+6ms).
    btn.key_up(Some(key_w), 1036, 16);
    btn.key_down(Some(key_w), 1042);
    assert_approx(
        btn.key_state(1048, 16),
        10.0 / 16.0,
        "frame 3 combined release + re-press fraction",
    );

    // Frame 4 [1048, 1064]: released at 1052 (+4ms) and stays released.
    btn.key_up(Some(key_w), 1052, 16);
    assert_approx(btn.key_state(1064, 16), 0.25, "frame 4 quarter fraction");
    assert_approx(btn.key_state(1080, 16), 0.0, "frame 5 idle fraction");
}

#[test]
fn key_button_two_simultaneous_keys_and_edge_cases() {
    let mut btn = KeyButton::new();
    let key_a = i32::from(b'w');
    let key_b = 132; // K_UPARROW
    let key_c = 133;

    // First key activates button at 1000.
    btn.key_down(Some(key_a), 1000);
    // Second key binds into down[1] without resetting downtime.
    btn.key_down(Some(key_b), 1004);
    assert_eq!(btn.down, [key_a, key_b], "both key slots occupied");
    assert_eq!(
        btn.downtime, 1000,
        "second key must not overwrite original downtime"
    );

    // Repeating key or third key must be ignored.
    btn.key_down(Some(key_a), 1005);
    btn.key_down(Some(key_c), 1006);
    assert_eq!(btn.down, [key_a, key_b], "third/repeat key ignored");

    // Releasing key_a leaves button active because key_b is still down.
    btn.key_up(Some(key_a), 1008, 16);
    assert_eq!(btn.down, [0, key_b], "key_a slot cleared, key_b retained");
    assert!(btn.active, "button must remain active while key_b is held");
    assert_eq!(btn.msec, 0, "no msec finalized while still held");

    // Releasing an unrelated key does nothing.
    btn.key_up(Some(key_c), 1010, 16);
    assert!(btn.active, "unrelated key_up must not deactivate button");

    // Releasing key_b deactivates and credits full [1000, 1012] = 12ms.
    btn.key_up(Some(key_b), 1012, 16);
    assert!(!btn.active, "button deactivates when last key released");
    assert_eq!(btn.down, [0, 0], "both slots cleared");
    assert_approx(
        btn.key_state(1016, 16),
        12.0 / 16.0,
        "two-key overlap holds for 12/16 of frame",
    );

    // Release without uptime timestamp credits frame_msec / 2.
    btn.key_down(Some(key_a), 2000);
    btn.key_up(Some(key_a), 0, 20);
    assert_approx(
        btn.key_state(2020, 20),
        0.5,
        "zero uptime credits half frame",
    );

    // Console press (None) and console unstick (None).
    btn.key_down(None, 0);
    assert_eq!(btn.down[0], -1, "console key_down stores -1");
    assert_approx(
        btn.key_state(2040, 20),
        1.0,
        "console press with 0 downtime clamps to 1.0",
    );
    btn.key_up(None, 0, 20);
    assert!(!btn.active, "console key_up unsticks button");
    assert_eq!(btn.down, [0, 0], "console key_up clears both slots");

    // Negative time delta clamps to 0.0; zero frame_msec never divides by zero.
    btn.key_down(Some(key_a), 5000);
    assert_approx(btn.key_state(4990, 16), 0.0, "negative delta clamps to 0.0");
    btn.clear();
    assert_approx(btn.key_state(100, 0), 0.0, "idle zero frame_msec is 0.0");
}

#[test]
fn create_cmd_movement_axes_and_walk_run_scaling() {
    let mut input = ClInputState::new();
    let run_settings = InputSettings::default(); // cl_run = true

    // Running forward + strafe right + jump.
    input.in_forward.key_down(Some(i32::from(b'w')), 0);
    input.in_moveright.key_down(Some(i32::from(b'd')), 0);
    input.in_up.key_down(Some(i32::from(b' ')), 0);

    let cmd1 = input.create_cmd(1016, 16, 5, &run_settings);
    assert_eq!(cmd1.server_time, 1016, "server_time copied to cmd");
    assert_eq!(cmd1.weapon, 5, "weapon copied to cmd");
    assert_eq!(cmd1.forward_move, 127, "running forward is 127");
    assert_eq!(cmd1.right_move, 127, "running right is 127");
    assert_eq!(cmd1.up_move, 127, "running up is 127");
    assert_eq!(
        cmd1.buttons & BUTTON_WALKING,
        0,
        "BUTTON_WALKING must be clear when running"
    );

    // Hold +speed with cl_run=true => walking (64) and BUTTON_WALKING set.
    input.in_speed.key_down(Some(138), 0);
    let cmd2 = input.create_cmd(1032, 16, 5, &run_settings);
    assert_ne!(
        cmd2.buttons & BUTTON_WALKING,
        0,
        "holding +speed with cl_run=true sets BUTTON_WALKING"
    );
    assert_eq!(cmd2.forward_move, 64, "walking forward is 64");
    assert_eq!(cmd2.right_move, 64, "walking right is 64");
    assert_eq!(cmd2.up_move, 64, "walking up is 64");

    // With cl_run = false and +speed released => walking (64).
    let walk_settings = InputSettings {
        cl_run: false,
        ..InputSettings::default()
    };
    input.in_speed.key_up(Some(138), 1040, 16);
    let cmd3 = input.create_cmd(1048, 16, 5, &walk_settings);
    assert_ne!(
        cmd3.buttons & BUTTON_WALKING,
        0,
        "cl_run=false without +speed sets BUTTON_WALKING"
    );
    assert_eq!(cmd3.forward_move, 64, "cl_run=false walks at 64");

    // With cl_run = false and +speed held => running (127).
    input.in_speed.key_down(Some(138), 0);
    let cmd4 = input.create_cmd(1064, 16, 5, &walk_settings);
    assert_eq!(
        cmd4.buttons & BUTTON_WALKING,
        0,
        "cl_run=false with +speed clears BUTTON_WALKING"
    );
    assert_eq!(
        cmd4.forward_move, 127,
        "cl_run=false with +speed runs at 127"
    );

    // Strafe clamping: +strafe + +left + +moveleft sums to -254, must clamp to -127 (not -128).
    input.clear_buttons();
    input.in_strafe.key_down(Some(139), 0);
    input.in_left.key_down(Some(134), 0);
    input.in_moveleft.key_down(Some(i32::from(b'a')), 0);
    input.in_back.key_down(Some(i32::from(b's')), 0);
    input.in_down.key_down(Some(i32::from(b'c')), 0);
    let cmd5 = input.create_cmd(1080, 16, 3, &run_settings);
    assert_eq!(cmd5.right_move, -127, "combined left strafe clamps to -127");
    assert_eq!(cmd5.forward_move, -127, "back movement is -127");
    assert_eq!(cmd5.up_move, -127, "crouch movement is -127");

    // Sub-frame movement scaling: +forward held for 8ms of a 16ms frame => 0.5 * 127 = 63.
    input.clear_buttons();
    input.in_forward.key_down(Some(i32::from(b'w')), 1088);
    let cmd6 = input.create_cmd(1096, 16, 3, &run_settings);
    assert_eq!(
        cmd6.forward_move, 63,
        "half-frame forward hold produces 63 (floor of 127 * 0.5)"
    );
}

#[test]
fn create_cmd_buttons_talk_and_any() {
    let mut input = ClInputState::new();
    let settings = InputSettings::default();

    input.in_buttons[0].key_down(Some(178), 100); // +attack pressed...
    input.in_buttons[0].key_up(Some(178), 104, 16); // ...and released within same frame
    input.in_buttons[2].key_down(Some(i32::from(b'e')), 0); // BUTTON_USE_HOLDABLE
    input.in_buttons[3].key_down(Some(i32::from(b'g')), 0); // BUTTON_GESTURE
    input.in_buttons[15].key_down(Some(200), 0); // bit 15 is ignored by CL_CmdButtons (i < 15)
    input.any_key_down = true;

    let cmd1 = input.create_cmd(1016, 16, 1, &settings);
    assert_ne!(
        cmd1.buttons & BUTTON_ATTACK,
        0,
        "quick press+release must still set BUTTON_ATTACK via was_pressed"
    );
    assert_ne!(
        cmd1.buttons & BUTTON_USE_HOLDABLE,
        0,
        "in_buttons[2] sets BUTTON_USE_HOLDABLE"
    );
    assert_ne!(
        cmd1.buttons & BUTTON_GESTURE,
        0,
        "in_buttons[3] sets BUTTON_GESTURE"
    );
    assert_ne!(
        cmd1.buttons & BUTTON_ANY,
        0,
        "any_key_down with key_catcher == 0 sets BUTTON_ANY"
    );
    assert_eq!(
        cmd1.buttons & (1 << 15),
        0,
        "in_buttons[15] is not emitted into cmd.buttons"
    );

    // Next frame: BUTTON_ATTACK was_pressed latch is cleared; key_catcher sets BUTTON_TALK.
    input.key_catcher = 1;
    let cmd2 = input.create_cmd(1032, 16, 1, &settings);
    assert_eq!(
        cmd2.buttons & BUTTON_ATTACK,
        0,
        "BUTTON_ATTACK must clear on frame after release"
    );
    assert_ne!(
        cmd2.buttons & BUTTON_TALK,
        0,
        "non-zero key_catcher sets BUTTON_TALK"
    );
    assert_eq!(
        cmd2.buttons & BUTTON_ANY,
        0,
        "non-zero key_catcher suppresses BUTTON_ANY"
    );
}

#[test]
fn adjust_angles_keyboard_turning_and_speed_key() {
    let mut input = ClInputState::new();
    let settings = InputSettings::default(); // yawspeed = 140, pitchspeed = 140, anglespeedkey = 1.5

    // Turn left for 100 ms => +14.0 deg yaw; look up for 100 ms => -14.0 deg pitch.
    input.in_left.key_down(Some(134), 0);
    input.in_lookup.key_down(Some(140), 0);
    input.adjust_angles(100, &settings);
    assert_approx(input.viewangles[YAW], 14.0, "left turn 100ms yaw");
    assert_approx(input.viewangles[PITCH], -14.0, "lookup 100ms pitch");

    // Hold +speed => 1.5x angular speed => another +21.0 yaw, -21.0 pitch.
    input.in_speed.key_down(Some(138), 0);
    input.adjust_angles(100, &settings);
    assert_approx(input.viewangles[YAW], 35.0, "left turn with +speed yaw");
    assert_approx(input.viewangles[PITCH], -35.0, "lookup with +speed pitch");

    // Holding +strafe prevents +left/+right from altering yaw, while pitch still turns.
    input.in_strafe.key_down(Some(139), 0);
    input.adjust_angles(100, &settings);
    assert_approx(
        input.viewangles[YAW],
        35.0,
        "yaw unchanged when +strafe active",
    );
    assert_approx(
        input.viewangles[PITCH],
        -56.0,
        "pitch still adjusts when +strafe active",
    );
}

#[test]
fn mouse_sensitivity_m_filter_and_modes() {
    // 1. Unfiltered sensitivity + FOV scaling.
    let mut input = ClInputState::new();
    let settings = InputSettings {
        sensitivity: 4.0,
        m_yaw: 0.022,
        m_pitch: 0.022,
        m_filter: false,
        ..InputSettings::default()
    };
    input.mouse_move(10, -5, 16, 0.5, &settings);
    // mx = 10 * 4 * 0.5 = 20 => yaw -= 0.022 * 20 = -0.44
    // my = -5 * 4 * 0.5 = -10 => pitch += 0.022 * -10 = -0.22
    assert_approx(input.viewangles[YAW], -0.44, "unfiltered mouse yaw");
    assert_approx(input.viewangles[PITCH], -0.22, "unfiltered mouse pitch");

    // 2. 2-frame m_filter smoothing across 3 frames.
    let mut filtered = ClInputState::new();
    let filter_settings = InputSettings {
        sensitivity: 2.0,
        m_yaw: 0.05,
        m_pitch: 0.05,
        m_filter: true,
        ..InputSettings::default()
    };
    // Frame 1: dx=10, dy=4 => avg (5, 2) => scaled (10, 4) => yaw -0.5, pitch +0.2
    filtered.mouse_move(10, 4, 16, 1.0, &filter_settings);
    assert_approx(filtered.viewangles[YAW], -0.5, "m_filter frame 1 yaw");
    assert_approx(filtered.viewangles[PITCH], 0.2, "m_filter frame 1 pitch");

    // Frame 2: dx=20, dy=8 => avg ((10+20)/2=15, (4+8)/2=6) => scaled (30, 12) => delta (-1.5, +0.6)
    filtered.mouse_move(20, 8, 16, 1.0, &filter_settings);
    assert_approx(filtered.viewangles[YAW], -2.0, "m_filter frame 2 yaw");
    assert_approx(filtered.viewangles[PITCH], 0.8, "m_filter frame 2 pitch");

    // Frame 3: dx=0, dy=0 => avg ((0+20)/2=10, (0+8)/2=4) => scaled (20, 8) => delta (-1.0, +0.4)
    filtered.mouse_move(0, 0, 16, 1.0, &filter_settings);
    assert_approx(filtered.viewangles[YAW], -3.0, "m_filter frame 3 yaw");
    assert_approx(filtered.viewangles[PITCH], 1.2, "m_filter frame 3 pitch");

    // Total over 3 frames matches exact unfiltered sum of dx=30 (-3.0 deg) and dy=12 (+1.2 deg).
    let cmd = filtered.create_cmd(100, 16, 1, &filter_settings);
    assert_eq!(
        cmd.angles[YAW],
        angle_to_short(-3.0),
        "create_cmd must not double-apply mouse_move"
    );
    assert_eq!(
        cmd.angles[PITCH],
        angle_to_short(1.2),
        "create_cmd packs exact pitch after mouse_move"
    );

    // 3. Mouse strafe mode and non-freelook mode.
    let mut strafe_input = ClInputState::new();
    strafe_input.in_strafe.key_down(Some(139), 0);
    let strafe_settings = InputSettings {
        sensitivity: 2.0,
        m_side: 0.5,
        m_forward: 0.5,
        freelook: false,
        ..InputSettings::default()
    };
    strafe_input.mouse_move(20, -10, 16, 1.0, &strafe_settings);
    let strafe_cmd = strafe_input.create_cmd(200, 16, 1, &strafe_settings);
    assert_approx(
        strafe_input.viewangles[YAW],
        0.0,
        "strafe mouse move does not change yaw",
    );
    assert_approx(
        strafe_input.viewangles[PITCH],
        0.0,
        "strafe mouse move does not change pitch",
    );
    assert_eq!(
        strafe_cmd.right_move, 20,
        "strafe mouse dx routes to right_move"
    );
    assert_eq!(
        strafe_cmd.forward_move, 10,
        "strafe mouse -dy routes to +forward_move"
    );

    // 4. mlook_down / mlook_up centering when freelook is disabled.
    strafe_input.clear_buttons();
    strafe_input.mlook_down();
    strafe_input.mouse_move(0, 100, 16, 1.0, &strafe_settings);
    assert!(
        strafe_input.viewangles[PITCH] > 0.0,
        "mlook_down enables pitch movement"
    );
    strafe_input.mlook_up(angle_to_short(22.5), &strafe_settings);
    assert_approx(
        strafe_input.viewangles[PITCH],
        -22.5,
        "mlook_up with freelook=false re-centers pitch to -delta_pitch",
    );
}

#[test]
fn mouse_accel_and_event_queue_m_filter_drain() {
    // Style 0 legacy linear acceleration: dx=30, dy=40, frame_msec=10 => rate = 50 / 10 = 5.0
    // accelSensitivity = 2.0 + 5.0 * 0.4 = 4.0 => mx = 120, my = 160
    let mut accel0 = ClInputState::new();
    let style0 = InputSettings {
        sensitivity: 2.0,
        m_yaw: 0.05,
        m_pitch: 0.05,
        cl_mouse_accel: 0.4,
        cl_mouse_accel_style: 0,
        ..InputSettings::default()
    };
    accel0.mouse_move(30, 40, 10, 1.0, &style0);
    assert_approx(accel0.viewangles[YAW], -6.0, "style 0 mouse accel yaw");
    assert_approx(accel0.viewangles[PITCH], 8.0, "style 0 mouse accel pitch");

    // Style 1 power curve acceleration: dx=-10, dy=0, frame_msec=10, offset=5, accel=2
    // rate_x = 1.0, power_x = (1/5)^2 = 0.04, mx = 2 * (-10 - 0.04 * 5) = -20.4
    let mut accel1 = ClInputState::new();
    let style1 = InputSettings {
        sensitivity: 2.0,
        m_yaw: 0.1,
        m_pitch: 0.1,
        cl_mouse_accel: 2.0,
        cl_mouse_accel_style: 1,
        cl_mouse_accel_offset: 5.0,
        ..InputSettings::default()
    };
    accel1.mouse_move(-10, 0, 10, 1.0, &style1);
    assert_approx(accel1.viewangles[YAW], 2.04, "style 1 mouse accel yaw");

    // mouse_event + create_cmd with m_filter=true drains both halves across two frames.
    let mut queued = ClInputState::new();
    let filter_settings = InputSettings {
        sensitivity: 2.0,
        m_yaw: 0.05,
        m_filter: true,
        ..InputSettings::default()
    };
    queued.mouse_event(10, 0);
    let _ = queued.create_cmd(100, 16, 1, &filter_settings);
    assert_approx(queued.viewangles[YAW], -0.5, "queued m_filter frame 1 yaw");
    let _ = queued.create_cmd(116, 16, 1, &filter_settings);
    assert_approx(queued.viewangles[YAW], -1.0, "queued m_filter frame 2 tail");
    let _ = queued.create_cmd(132, 16, 1, &filter_settings);
    assert_approx(
        queued.viewangles[YAW],
        -1.0,
        "queued m_filter frame 3 settles cleanly",
    );
}

#[test]
fn pitch_clamping_prevents_single_frame_wrap() {
    let settings = InputSettings::default();

    // Huge positive mouse dy clamps pitch delta to +90 deg.
    let mut input = ClInputState::new();
    input.viewangles[PITCH] = 12.5;
    input.mouse_move(0, 10_000, 16, 1.0, &settings);
    assert_approx(
        input.viewangles[PITCH],
        102.5,
        "positive pitch delta must clamp to +90 deg",
    );

    // Huge negative mouse dy clamps pitch delta to -90 deg.
    input.mouse_move(0, -10_000, 16, 1.0, &settings);
    assert_approx(
        input.viewangles[PITCH],
        12.5,
        "negative pitch delta must clamp to -90 deg",
    );

    // Huge keyboard pitch speed inside create_cmd also clamps to +/-90 deg.
    let fast_pitch = InputSettings {
        cl_pitchspeed: 5_000.0,
        ..InputSettings::default()
    };
    input.viewangles[PITCH] = -10.0;
    input.in_lookdown.key_down(Some(141), 0);
    let cmd = input.create_cmd(100, 200, 2, &fast_pitch);
    assert_approx(
        input.viewangles[PITCH],
        80.0,
        "keyboard lookdown pitch delta clamps to +90 deg",
    );
    assert_eq!(
        cmd.angles[PITCH],
        angle_to_short(80.0),
        "packed UserCmd pitch matches clamped viewangles"
    );
    assert_eq!(cmd.angles[ROLL], 0, "roll remains 0");
}

#[test]
fn cmd_backup_ring_buffer_retains_latest_64_commands() {
    let mut input = ClInputState::new();
    let settings = InputSettings::default();

    assert!(
        input.get_user_cmd(0).is_none(),
        "empty ring buffer returns None for 0"
    );
    assert!(
        input.get_user_cmd(1).is_none(),
        "empty ring buffer returns None for 1"
    );

    let mut generated = Vec::new();
    for i in 1..=100_i32 {
        input.viewangles[YAW] = f32::from(i16::try_from(i).unwrap_or(0)) * 3.0;
        let weapon = u8::try_from(i % 10).unwrap_or(0);
        let cmd = input.create_cmd(i * 16, 16, weapon, &settings);
        generated.push(cmd);
    }

    assert_eq!(input.cmd_number, 100, "cmd_number must reach 100");
    assert!(
        input.get_user_cmd(-5).is_none(),
        "negative cmd_number returns None"
    );
    assert!(input.get_user_cmd(0).is_none(), "cmd_number 0 returns None");
    assert!(
        input.get_user_cmd(101).is_none(),
        "future cmd_number 101 returns None"
    );

    // Commands 1..=36 have been overwritten by commands 65..=100.
    for old_num in 1..=36_i32 {
        assert!(
            input.get_user_cmd(old_num).is_none(),
            "overwritten cmd {old_num} must return None"
        );
    }

    // Commands 37..=100 are the exact 64 surviving ring-buffer entries.
    for valid_num in 37..=100_i32 {
        let idx = usize::try_from(valid_num - 1).unwrap_or(0);
        let expected = generated[idx];
        let actual = input.get_user_cmd(valid_num);
        assert_eq!(
            actual,
            Some(expected),
            "ring buffer entry for cmd {valid_num} must match exactly"
        );
    }
}

#[test]
fn write_move_packet_round_trip_delta_and_reliable_cmds() {
    let mut input = ClInputState::new();
    let settings = InputSettings::default();
    input.checksum_feed = 0x1357_2468;
    input.last_server_command = String::from("print \"Welcome 100% arena\"\n");

    let mut expected_cmds = Vec::new();

    // Cmd 1: moving forward + attack + yaw turn.
    input.execute_button_command("+forward", Some(i32::from(b'w')), 0, 16);
    input.execute_button_command("+attack", Some(178), 0, 16);
    input.mouse_move(15, -6, 16, 1.0, &settings);
    expected_cmds.push(input.create_cmd(1000, 16, 2, &settings));

    // Cmd 2: identical state 16ms later (exercises 1-bit unchanged usercmd delta path).
    expected_cmds.push(input.create_cmd(1016, 16, 2, &settings));

    // Cmd 3: switch weapon, strafe left, crouch, release attack.
    input.execute_button_command("-attack", Some(178), 1024, 16);
    input.execute_button_command("+moveleft", Some(i32::from(b'a')), 0, 16);
    input.execute_button_command("+movedown", Some(i32::from(b'c')), 0, 16);
    input.mouse_move(-30, 12, 16, 1.0, &settings);
    expected_cmds.push(input.create_cmd(1032, 16, 7, &settings));

    // Cmd 4: large server_time gap (>255ms, exercises 32-bit server_time wire encoding).
    input.execute_button_command("-forward", Some(i32::from(b'w')), 1300, 16);
    input.execute_button_command("+back", Some(i32::from(b's')), 0, 16);
    input.execute_button_command("+speed", Some(138), 0, 16);
    expected_cmds.push(input.create_cmd(1400, 16, 7, &settings));

    // Cmd 5: gesture + holdable + jump.
    input.execute_button_command("+button2", Some(i32::from(b'e')), 0, 16);
    input.execute_button_command("+button3", Some(i32::from(b'g')), 0, 16);
    input.execute_button_command("-movedown", Some(i32::from(b'c')), 1408, 16);
    input.execute_button_command("+moveup", Some(i32::from(b' ')), 0, 16);
    expected_cmds.push(input.create_cmd(1416, 16, 9, &settings));

    let server_id = 42;
    let message_acknowledge = 1234;
    let reliable_acknowledge = 77;
    let reliable_cmds = [(10, "say hello world"), (11, "team blue")];

    let packet = input
        .write_move_packet(
            server_id,
            message_acknowledge,
            reliable_acknowledge,
            &reliable_cmds,
            expected_cmds.len(),
            MoveDeltaMode::Delta,
        )
        .expect("write_move_packet should succeed");

    let decoded = decode_move_packet(&packet, input.checksum_feed, &input.last_server_command);

    assert_eq!(decoded.server_id, server_id, "server_id round-trip");
    assert_eq!(
        decoded.message_acknowledge, message_acknowledge,
        "message_acknowledge round-trip"
    );
    assert_eq!(
        decoded.reliable_acknowledge, reliable_acknowledge,
        "reliable_acknowledge round-trip"
    );
    assert_eq!(
        decoded.reliable_cmds,
        vec![
            (10, String::from("say hello world")),
            (11, String::from("team blue")),
        ],
        "CLC_CLIENTCOMMAND entries round-trip"
    );
    assert_eq!(
        decoded.move_opcode,
        Some(CLC_MOVE),
        "Delta mode must emit CLC_MOVE"
    );
    assert_eq!(
        decoded.cmds, expected_cmds,
        "every delta-compressed UserCmd field must round-trip bit-for-bit"
    );
    assert!(decoded.saw_eof, "packet must terminate with CLC_EOF");
}

#[test]
fn write_move_packet_nodelta_cap_at_32_and_empty_packets() {
    let mut input = ClInputState::new();
    let settings = InputSettings::default();
    input.checksum_feed = -987_654_321;
    input.last_server_command = String::from("cs 0 \"\\mapname\\q3dm17\"");

    // Packet with no cmds generated yet omits CLC_MOVE and ends cleanly with CLC_EOF.
    let empty_packet = input
        .write_move_packet(
            9,
            100,
            5,
            &[(1, "userinfo \\name\\Ranger")],
            4,
            MoveDeltaMode::NoDelta,
        )
        .expect("empty move packet should serialize");
    let decoded_empty = decode_move_packet(
        &empty_packet,
        input.checksum_feed,
        &input.last_server_command,
    );
    assert_eq!(decoded_empty.server_id, 9, "empty packet server_id");
    assert_eq!(
        decoded_empty.reliable_cmds,
        vec![(1, String::from("userinfo \\name\\Ranger"))],
        "empty packet preserves reliable commands"
    );
    assert_eq!(
        decoded_empty.move_opcode, None,
        "no CLC_MOVE emitted when cmd count is 0"
    );
    assert!(decoded_empty.cmds.is_empty(), "zero cmds decoded");
    assert!(decoded_empty.saw_eof, "empty packet ends with CLC_EOF");

    // Generate 80 commands (wrapping the 64-slot ring buffer) and request 50 (> MAX_PACKET_USERCMDS).
    let mut all_cmds = Vec::new();
    for i in 1..=80_i32 {
        input.viewangles[PITCH] = f32::from(i16::try_from((i % 20) - 10).unwrap_or(0));
        input.viewangles[YAW] = f32::from(i16::try_from(i * 4).unwrap_or(0));
        if i % 2 == 0 {
            input.in_forward.key_down(Some(i32::from(b'w')), 0);
        } else {
            input.in_forward.key_up(Some(i32::from(b'w')), 0, 16);
        }
        let weapon = u8::try_from((i % 9) + 1).unwrap_or(1);
        all_cmds.push(input.create_cmd(5000 + i * 16, 16, weapon, &settings));
    }

    assert_eq!(
        input.pending_cmd_count(),
        MAX_PACKET_USERCMDS,
        "pending_cmd_count caps at MAX_PACKET_USERCMDS (32)"
    );

    let packet = input
        .write_move_packet(9, 250, 12, &[], 50, MoveDeltaMode::NoDelta)
        .expect("NoDelta packet should serialize");
    let decoded = decode_move_packet(&packet, input.checksum_feed, &input.last_server_command);

    assert_eq!(
        decoded.move_opcode,
        Some(CLC_MOVENODELTA),
        "NoDelta mode must emit CLC_MOVENODELTA"
    );
    assert_eq!(
        decoded.cmds.len(),
        MAX_PACKET_USERCMDS,
        "packet_count > 32 must clamp to MAX_PACKET_USERCMDS"
    );
    assert_eq!(
        decoded.cmds.as_slice(),
        &all_cmds[80 - MAX_PACKET_USERCMDS..],
        "decoded 32 commands must match commands 49..=80 in chronological order"
    );
    assert!(decoded.saw_eof, "NoDelta packet must end with CLC_EOF");

    // Marking packet sent updates old_packet_cmd_num and resets pending_cmd_count.
    input.mark_packet_sent();
    assert_eq!(
        input.old_packet_cmd_num, 80,
        "mark_packet_sent stores current cmd_number"
    );
    assert_eq!(
        input.pending_cmd_count(),
        0,
        "pending_cmd_count is 0 right after mark_packet_sent"
    );

    let _ = input.create_cmd(7000, 16, 1, &settings);
    assert_eq!(
        input.pending_cmd_count(),
        1,
        "pending_cmd_count increments as new cmds are generated"
    );
}
