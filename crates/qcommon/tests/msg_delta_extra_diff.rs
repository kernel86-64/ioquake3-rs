use ioq3_c_reference as c;
use ioq3_qcommon::msg::Msg;

fn cmp_msgs(rm: &Msg, cm: &c::RefMsg, label: &str, cases: &mut usize, diffs: &mut usize) {
    *cases += 1;
    let rc = usize::try_from(rm.cursize()).unwrap_or(0);
    let cc = cm.cursize();
    if rc != cc || rm.data()[..rc] != cm.data()[..cc] {
        *diffs += 1;
        eprintln!("DIFF {label}: rc={rc} cc={cc}");
    }
}

#[test]
fn msg_delta_key_and_angle_match_c() {
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for key in [0_i32, 1, 0x1234, -1, 0x5a5a_5a5a] {
        for old in [0_i32, 1, -1, 100, 0x1234] {
            for new in [0_i32, 1, -2, 101, 0x1234, -5000] {
                for bits in [4_i32, 8, 10, 16, 24, 31] {
                    let mut rm = Msg::new(128);
                    let mut cm = c::RefMsg::new(128, false);
                    rm.write_delta_key(key, old, new, bits);
                    cm.write_delta_key(key, old, new, bits);
                    cmp_msgs(
                        &rm,
                        &cm,
                        &format!("write key {key} {old} {new} {bits}"),
                        &mut cases,
                        &mut diffs,
                    );
                    rm.begin_reading();
                    cm.begin_reading();
                    cases += 1;
                    let rb = rm.read_delta_key(key, old, bits);
                    let cb = cm.read_delta_key(key, old, bits);
                    if rb != cb {
                        diffs += 1;
                        eprintln!("DIFF read key {key} {old} {bits}: {rb} {cb}");
                    }
                }
            }
        }
        for old in [0.0_f32, -0.0, 1.5, -123.25, 1e20] {
            for new in [0.0_f32, 1.5, -123.25, 3.0e-9, f32::INFINITY] {
                let mut rm = Msg::new(64);
                let mut cm = c::RefMsg::new(64, false);
                rm.write_delta_key_float(key, old, new);
                cm.write_delta_key_float(key, old, new);
                cmp_msgs(
                    &rm,
                    &cm,
                    &format!("write keyf {key} {old} {new}"),
                    &mut cases,
                    &mut diffs,
                );
                rm.begin_reading();
                cm.begin_reading();
                cases += 1;
                let rb = rm.read_delta_key_float(key, old).to_bits();
                let cb = cm.read_delta_key_float(key, old).to_bits();
                if rb != cb {
                    diffs += 1;
                    eprintln!("DIFF read keyf {key} {old}: {rb:x} {cb:x}");
                }
            }
        }
    }
    for angle in [
        -720.0_f32, -360.0, -1.0, 0.0, 45.0, 89.9, 180.0, 360.0, 720.5,
    ] {
        let mut rm = Msg::new(16);
        let mut cm = c::RefMsg::new(16, false);
        rm.write_angle(angle);
        cm.write_angle(angle);
        cmp_msgs(
            &rm,
            &cm,
            &format!("write angle {angle}"),
            &mut cases,
            &mut diffs,
        );
    }
    println!("msg delta extras: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
