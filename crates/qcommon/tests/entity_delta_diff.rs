use ioq3_c_reference as c;
use ioq3_qcommon::entity_state::{EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::msg::Msg;

#[expect(
    clippy::field_reassign_with_default,
    reason = "builds a fully populated test entity field by field"
)]
fn base_state() -> EntityState {
    let mut s = EntityState::default();
    s.number = 17;
    s.e_type = 3;
    s.e_flags = 0x1234;
    s.pos.tr_type = 2;
    s.pos.tr_time = 111;
    s.pos.tr_duration = 222;
    s.pos.tr_base = [1.5, -2.25, 333.0];
    s.pos.tr_delta = [0.0, 7.0, -8.5];
    s.apos.tr_type = 4;
    s.apos.tr_time = 444;
    s.apos.tr_duration = 555;
    s.apos.tr_base = [9.0, 10.5, 11.0];
    s.apos.tr_delta = [12.0, -13.0, 14.25];
    s.time = 666;
    s.time2 = 777;
    s.origin = [100.0, 200.0, 300.0];
    s.origin2 = [1.0, 2.0, 3.0];
    s.angles = [15.0, 30.0, 45.0];
    s.angles2 = [0.5, 0.25, -0.125];
    s.other_entity_num = 2;
    s.other_entity_num2 = 3;
    s.ground_entity_num = 4;
    s.constant_light = 0x1122_3344;
    s.loop_sound = 5;
    s.modelindex = 6;
    s.modelindex2 = 7;
    s.client_num = 8;
    s.frame = 9;
    s.solid = 10;
    s.event = 11;
    s.event_parm = 12;
    s.powerups = 0x5555;
    s.weapon = 13;
    s.legs_anim = 14;
    s.torso_anim = 15;
    s.generic1 = 16;
    s
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "mirrors the C force flag in this differential helper"
)]
fn encode_decode(
    from: &EntityState,
    to: Option<&EntityState>,
    force: bool,
    cases: &mut usize,
    diffs: &mut usize,
) {
    let fw = from.to_words();
    let tw = to.map(EntityState::to_words);
    let mut rm = Msg::new(8192);
    let mut cm = c::RefMsg::new(8192, false);
    rm.write_delta_entity(from, to, force);
    cm.write_delta_entity(&fw, tw.as_ref(), force);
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
        eprintln!(
            "DIFF bytes from={:?} to={:?} force={force}",
            from.number,
            to.map(|x| x.number)
        );
        return;
    }
    let number = if let Some(t) = to {
        rm.begin_reading();
        cm.begin_reading();
        let rn = rm.read_bits(GENTITYNUM_BITS).unwrap_or(0);
        let cn = cm.read_bits(GENTITYNUM_BITS);
        *cases += 1;
        if rn != cn {
            *diffs += 1;
            eprintln!("DIFF read number {rn} {cn}");
        }
        t.number
    } else {
        rm.begin_reading();
        cm.begin_reading();
        from.number
    };
    let rto = rm.read_delta_entity(from, number);
    let cto = cm.read_delta_entity(&fw, number);
    *cases += 1;
    if rto.to_words() != cto {
        *diffs += 1;
        eprintln!(
            "DIFF decode to={:?} force={force}:\nrust={:?}\nc={:?}",
            to.map(|x| x.number),
            rto.to_words(),
            cto
        );
    }
}

#[test]
fn entity_delta_matches_c() {
    let base = base_state();
    let mut targets: Vec<Option<EntityState>> = vec![None, Some(base)];
    let mut t = base;
    t.origin[0] = 0.0;
    targets.push(Some(t));
    let mut t = base;
    t.e_flags = 0;
    t.constant_light = 0;
    t.frame = 0;
    targets.push(Some(t));
    let mut t = base;
    t.origin = [42.0, -7.0, 4095.0];
    t.angles = [1.25, -123.5, 100_000.0];
    targets.push(Some(t));
    let mut t = base;
    t.e_type = 200;
    t.time = -999;
    t.time2 = 0;
    t.generic1 = 0;
    targets.push(Some(t));
    let mut t = base;
    t.pos.tr_type = 0;
    t.pos.tr_time = 0;
    t.apos.tr_base = [0.0, 0.0, 0.0];
    targets.push(Some(t));
    let mut t = base;
    t.powerups = 0;
    t.solid = 0x00ff_ffff;
    t.event = 500;
    t.event_parm = 0;
    t.modelindex = 0;
    targets.push(Some(t));
    let mut t = base;
    t.number = MAX_GENTITIES - 2;
    t.weapon = 0;
    t.client_num = 0;
    t.origin2 = [0.0, 1.0, 0.0];
    targets.push(Some(t));
    let mut t = base;
    t.number = 0;
    t.angles2 = [7.0, 8.0, 9.0];
    targets.push(Some(t));

    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for to in &targets {
        for force in [false, true] {
            encode_decode(&base, to.as_ref(), force, &mut cases, &mut diffs);
            let from2 = base_state();
            encode_decode(&from2, to.as_ref(), force, &mut cases, &mut diffs);
        }
    }
    // Non-zero from with changed and remove encodings.
    let from = targets[4].as_ref().unwrap_or(&base);
    for to in &targets {
        encode_decode(from, to.as_ref(), true, &mut cases, &mut diffs);
    }
    // Every field changed from all-zero baseline.
    let mut full = base_state();
    full.number = 100;
    full.origin = [5.0, 6.0, 7.0];
    full.angles = [-1.0, -2.0, -3.0];
    encode_decode(
        &EntityState::default(),
        Some(&full),
        false,
        &mut cases,
        &mut diffs,
    );
    println!("entity delta: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
