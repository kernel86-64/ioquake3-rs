use ioq3_botlib::crc::*;
use ioq3_botlib::libvar::*;
use ioq3_c_reference::botlib as c;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single differential scenario covering botlib leaf modules"
)]
fn botlib_leaf_matches_c() {
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    let mut check = |name: &str, a: String, b: String| {
        cases += 1;
        if a != b {
            diffs += 1;
            eprintln!("DIFF {name}: rust={a} c={b}");
        }
    };
    check(
        "crc_init",
        crc_init().to_string(),
        c::crc_init().to_string(),
    );
    let data: Vec<u8> = (0..300)
        .map(|i| u8::try_from(i * 7 % 256).unwrap_or(0))
        .collect();
    for len in [0_usize, 1, 2, 15, 16, 255, 256, 300] {
        check(
            &format!("crc string {len}"),
            crc_process_string(&data, len).to_string(),
            c::crc_process_string(&data[..len]).to_string(),
        );
    }
    let mut rc = crc_init();
    let mut cc = c::crc_init();
    for &byte in data.iter().take(100) {
        rc = crc_process_byte(rc, byte);
        cc = c::crc_process_byte(cc, byte);
    }
    check(
        "crc process byte",
        crc_value(rc).to_string(),
        c::crc_value(cc).to_string(),
    );
    let ascii = b"hello crc 12345";
    let ccont = c::crc_continue(cc, ascii);
    crc_continue_process_string(&mut rc, ascii, ascii.len());
    check(
        "crc continue",
        crc_value(rc).to_string(),
        c::crc_value(ccont).to_string(),
    );

    c::libvar_clear();
    let mut r = LibVarSystem::new();
    for s in [
        &b""[..],
        b"0",
        b"123",
        b"12.34",
        b"12.34.56",
        b"-5",
        b"abc",
        b"1a",
        b".5",
        b"0050.250",
    ] {
        check(
            &format!("string value {:?}", String::from_utf8_lossy(s)),
            format!("{:08x}", lib_var_string_value(s).to_bits()),
            format!("{:08x}", c::libvar_string_value(s).to_bits()),
        );
    }
    for (name, value) in [
        (&b"bot_autodifficulty_threshold"[..], &b"0.5"[..]),
        (b"Bot_MaxHealth", b"200"),
        (b"x", b"3.25"),
    ] {
        let rv = r.lib_var_value(name, value);
        let cv = c::libvar_value(name, value);
        check(
            &format!("libvar create {name:?}"),
            format!("{:08x}", rv.to_bits()),
            format!("{:08x}", cv.to_bits()),
        );
        check(
            &format!("libvar get string {name:?}"),
            String::from_utf8_lossy(&r.get_string(name)).into_owned(),
            String::from_utf8_lossy(&c::libvar_get_string(name)).into_owned(),
        );
        check(
            &format!("libvar get value {name:?}"),
            format!("{:08x}", r.get_value(name).to_bits()),
            format!("{:08x}", c::libvar_get_value(name).to_bits()),
        );
        check(
            &format!("libvar exists {name:?}"),
            r.var_exists(name).to_string(),
            c::libvar_exists(name).to_string(),
        );
        check(
            &format!("libvar changed {name:?}"),
            r.changed(name).to_string(),
            c::libvar_changed(name).to_string(),
        );
    }
    r.set(b"BOT_MAXHEALTH", b"150.5");
    c::libvar_set(b"BOT_MAXHEALTH", b"150.5");
    check(
        "libvar set case",
        String::from_utf8_lossy(&r.get_string(b"bot_maxhealth")).into_owned(),
        String::from_utf8_lossy(&c::libvar_get_string(b"bot_maxhealth")).into_owned(),
    );
    check(
        "libvar set value",
        format!("{:08x}", r.get_value(b"bot_maxhealth").to_bits()),
        format!("{:08x}", c::libvar_get_value(b"bot_maxhealth").to_bits()),
    );
    r.set_not_modified(b"bot_maxhealth");
    c::libvar_set_not_modified(b"bot_maxhealth");
    check(
        "libvar not modified",
        r.changed(b"bot_maxhealth").to_string(),
        c::libvar_changed(b"bot_maxhealth").to_string(),
    );
    r.set(b"newvar", b"7");
    c::libvar_set(b"newvar", b"7");
    check(
        "libvar new set",
        String::from_utf8_lossy(&r.get_string(b"newvar")).into_owned(),
        String::from_utf8_lossy(&c::libvar_get_string(b"newvar")).into_owned(),
    );
    r.clear();
    c::libvar_clear();
    check(
        "libvar clear",
        format!("{} {}", r.var_exists(b"x"), r.var_exists(b"newvar")),
        format!("{} {}", c::libvar_exists(b"x"), c::libvar_exists(b"newvar")),
    );
    println!("botlib leaf: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0, "diffs={diffs} cases={cases}");
}
