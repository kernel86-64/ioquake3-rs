use ioq3_c_reference as c;
use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::player_state::PlayerState;

#[expect(
    clippy::field_reassign_with_default,
    reason = "builds a fully populated test player state field by field"
)]
fn base_state() -> PlayerState {
    let mut s = PlayerState::default();
    s.command_time = 1000;
    s.pm_type = 3;
    s.bob_cycle = 222;
    s.pm_flags = 0x1234;
    s.pm_time = 333;
    s.origin = [1.5, -2.25, 333.0];
    s.velocity = [0.0, 7.0, -8.5];
    s.weapon_time = 444;
    s.gravity = 800;
    s.speed = 320;
    s.delta_angles = [1, 2, 3];
    s.ground_entity_num = 4;
    s.legs_timer = 555;
    s.legs_anim = 6;
    s.torso_timer = 666;
    s.torso_anim = 7;
    s.movement_dir = 2;
    s.grapple_point = [9.0, 10.5, 11.0];
    s.e_flags = 0x4321;
    s.event_sequence = 12;
    s.events = [13, 14];
    s.event_parms = [15, 16];
    s.external_event = 17;
    s.external_event_parm = 18;
    s.external_event_time = 19;
    s.client_num = 20;
    s.weapon = 21;
    s.weaponstate = 5;
    s.viewangles = [15.0, 30.0, 45.0];
    s.viewheight = 40;
    s.damage_event = 41;
    s.damage_yaw = 42;
    s.damage_pitch = 43;
    s.damage_count = 44;
    for (i, slot) in s.stats.iter_mut().enumerate() {
        *slot = i32::try_from(i).unwrap_or(0) + 100;
    }
    for (i, slot) in s.persistant.iter_mut().enumerate() {
        *slot = i32::try_from(i).unwrap_or(0) - 50;
    }
    for (i, slot) in s.powerups.iter_mut().enumerate() {
        *slot = 50_000 + i32::try_from(i).unwrap_or(0);
    }
    for (i, slot) in s.ammo.iter_mut().enumerate() {
        *slot = i32::try_from(i).unwrap_or(0) * 3;
    }
    s.generic1 = 22;
    s.loop_sound = 23;
    s.jumppad_ent = 24;
    s.ping = 25;
    s.pmove_framecount = 26;
    s.jumppad_frame = 27;
    s.entity_event_sequence = 28;
    s
}

fn encode_decode(
    from: Option<&PlayerState>,
    to: &PlayerState,
    cases: &mut usize,
    diffs: &mut usize,
) {
    let fw = from.map(PlayerState::to_words);
    let tw = to.to_words();
    let mut rm = Msg::new(8192);
    let mut cm = c::RefMsg::new(8192, false);
    rm.write_delta_playerstate(from, to);
    cm.write_delta_playerstate(fw.as_ref(), &tw);
    *cases += 1;
    let rc = usize::try_from(rm.cursize()).unwrap_or(0);
    let cc = cm.cursize();
    if rc != cc || rm.readcount() != cm.readcount() || rm.bit() != cm.bit() {
        *diffs += 1;
        eprintln!("DIFF header rc={rc} cc={cc}");
        return;
    }
    if rm.data()[..rc] != cm.data()[..cc] {
        *diffs += 1;
        eprintln!("DIFF bytes");
        return;
    }
    rm.begin_reading();
    cm.begin_reading();
    let rto = rm.read_delta_playerstate(from);
    let cto = cm.read_delta_playerstate(fw.as_ref());
    *cases += 1;
    if rto.to_words() != cto {
        *diffs += 1;
        eprintln!("DIFF decode:\nrust={:?}\nc={:?}", rto.to_words(), cto);
    }
}

#[test]
fn playerstate_delta_matches_c() {
    let base = base_state();
    let mut targets = vec![base];
    let mut t = base;
    t.origin[0] = 0.0;
    targets.push(t);
    let mut t = base;
    t.origin = [42.0, -7.0, 4095.0];
    t.viewangles = [1.25, -123.5, 100_000.0];
    t.grapple_point = [0.0, 2.0, -3.0];
    targets.push(t);
    let mut t = base;
    t.command_time = 0;
    t.e_flags = 0;
    t.weapon = 0;
    t.pm_type = 200;
    targets.push(t);
    let mut t = base;
    t.stats[0] = 7;
    t.stats[15] = -1;
    targets.push(t);
    let mut t = base;
    t.persistant[3] = 0;
    t.persistant[14] = 99;
    targets.push(t);
    let mut t = base;
    t.ammo[1] = 500;
    t.ammo[15] = -3;
    targets.push(t);
    let mut t = base;
    t.powerups[0] = -1;
    t.powerups[15] = 0x1234_5678;
    targets.push(t);
    let mut t = base;
    t.stats.fill(0);
    t.persistant.fill(0);
    t.ammo.fill(0);
    t.powerups.fill(0);
    targets.push(t);
    let mut t = base;
    t.events = [0, 0];
    t.event_parms = [0, 0];
    t.external_event = 0;
    t.generic1 = 0;
    t.loop_sound = 0;
    t.jumppad_ent = 0;
    targets.push(t);
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for target in &targets {
        encode_decode(None, target, &mut cases, &mut diffs);
        encode_decode(Some(&base), target, &mut cases, &mut diffs);
    }
    let changed = &targets[2];
    encode_decode(Some(changed), &base, &mut cases, &mut diffs);
    encode_decode(Some(changed), changed, &mut cases, &mut diffs);
    println!("playerstate delta: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
