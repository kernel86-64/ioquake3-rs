//! Differential tests: Rust `cvar` core vs unmodified C `cvar.c`.

use ioq3_c_reference::cvar as c;
use ioq3_qcommon::cvar::*;

struct Report {
    cases: usize,
    diffs: usize,
}
impl Report {
    const fn new() -> Self {
        Self { cases: 0, diffs: 0 }
    }
    #[expect(clippy::needless_pass_by_value, reason = "test helper compares values")]
    fn eq<T: PartialEq + core::fmt::Debug>(&mut self, what: &str, a: T, b: T) {
        self.cases += 1;
        if a != b {
            self.diffs += 1;
            if self.diffs <= 30 {
                eprintln!("DIFF {what}: rust={a:?} c={b:?}");
            }
        }
    }
    fn state(&mut self, label: &str, r: &CvarSystem, name: &[u8]) {
        self.eq(&format!("{label} exists"), r.exists(name), c::find(name));
        self.eq(&format!("{label} flags"), r.flags(name), c::flags(name));
        self.eq(
            &format!("{label} string"),
            r.variable_string(name),
            c::string(name),
        );
        self.eq(
            &format!("{label} reset"),
            r.reset_string(name).unwrap_or_default(),
            c::reset_string(name),
        );
        self.eq(
            &format!("{label} latched"),
            r.latched_string(name).unwrap_or_default(),
            c::latched_string(name),
        );
        self.eq(
            &format!("{label} modcount"),
            r.modification_count(name),
            c::mod_count(name),
        );
        self.eq(
            &format!("{label} value bits"),
            r.variable_value(name).to_bits(),
            c::value(name).to_bits(),
        );
        self.eq(
            &format!("{label} integer"),
            r.variable_integer_value(name),
            c::integer(name),
        );
    }
    fn global(&mut self, label: &str, r: &CvarSystem) {
        self.eq(
            &format!("{label} modified_flags"),
            r.modified_flags(),
            c::modified_flags(),
        );
        self.eq(
            &format!("{label} count"),
            r.count(),
            usize::try_from(c::count()).unwrap_or(0),
        );
        self.eq(
            &format!("{label} names"),
            r.ordered_names(),
            c::ordered_names(),
        );
    }
    fn finish(self, name: &str) {
        println!(
            "{name}: {} comparisons, {} differences",
            self.cases, self.diffs
        );
        assert_eq!(
            self.diffs, 0,
            "{name}: differences={} cases={}",
            self.diffs, self.cases
        );
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single differential scenario covering cvar core behavior"
)]
fn cvar_core_matches_c() {
    let mut rep = Report::new();
    c::reset_all();
    let mut r = CvarSystem::new();
    r.init();
    rep.state("sv_cheats init", &r, b"sv_cheats");
    rep.global("init", &r);

    // Get new cvars with flags and values.
    for (name, val, flags) in [
        (&b"a"[..], &b"1"[..], CVAR_ARCHIVE),
        (b"b", b"", 0),
        (b"c", b"hello", CVAR_USERINFO),
        (b"d", b"-12.5", CVAR_ARCHIVE | CVAR_SERVERINFO),
        (b"e", b"0x10", CVAR_SYSTEMINFO),
        (b"bad\\name", b"x", 0),
        (b"bad\"name", b"x", 0),
        (b"bad;name", b"x", 0),
    ] {
        let _ = r.get(Some(name), Some(val), flags);
        c::get(name, val, flags);
        let actual_name = if name.contains(&b'\\') || name.contains(&b'"') || name.contains(&b';') {
            &b"BADNAME"[..]
        } else {
            name
        };
        rep.state(
            &format!("get {}", String::from_utf8_lossy(name)),
            &r,
            actual_name,
        );
    }
    rep.global("after gets", &r);

    // Get existing: flags OR, reset string behavior.
    let _ = r.get(Some(b"a"), Some(b"22"), CVAR_SERVERINFO);
    c::get(b"a", b"22", CVAR_SERVERINFO);
    rep.state("get existing a", &r, b"a");
    // Set and reset/force reset.
    r.set(b"a", b"33");
    c::set(b"a", b"33");
    rep.state("set a 33", &r, b"a");
    r.reset(b"a");
    c::reset(b"a");
    rep.state("reset a", &r, b"a");
    r.set(b"a", b"44");
    c::set(b"a", b"44");
    r.force_reset(b"a");
    c::force_reset(b"a");
    rep.state("force_reset a", &r, b"a");

    // Non-force / ROM / INIT / CHEAT behavior.
    let _ = r.get(Some(b"romv"), Some(b"init"), CVAR_ROM);
    c::get(b"romv", b"init", CVAR_ROM);
    r.set_latched(b"romv", b"new");
    c::set_latched(b"romv", b"new");
    rep.state("romv nonforce", &r, b"romv");
    r.set(b"romv", b"forced");
    c::set(b"romv", b"forced");
    rep.state("romv force", &r, b"romv");
    let _ = r.get(Some(b"initv"), Some(b"i0"), CVAR_INIT);
    c::get(b"initv", b"i0", CVAR_INIT);
    r.set_latched(b"initv", b"i1");
    c::set_latched(b"initv", b"i1");
    rep.state("initv nonforce", &r, b"initv");
    let _ = r.get(Some(b"cheatv"), Some(b"5"), CVAR_CHEAT);
    c::get(b"cheatv", b"5", CVAR_CHEAT);
    r.set(b"sv_cheats", b"0");
    c::set(b"sv_cheats", b"0");
    r.set_latched(b"cheatv", b"9");
    c::set_latched(b"cheatv", b"9");
    rep.state("cheatv blocked", &r, b"cheatv");
    r.set(b"sv_cheats", b"1");
    c::set(b"sv_cheats", b"1");
    r.set_latched(b"cheatv", b"9");
    c::set_latched(b"cheatv", b"9");
    rep.state("cheatv allowed", &r, b"cheatv");
    r.set_cheat_state();
    c::set_cheat_state();
    rep.state("cheatv reset", &r, b"cheatv");

    // Latch semantics.
    let _ = r.get(Some(b"latched"), Some(b"a"), CVAR_LATCH);
    c::get(b"latched", b"a", CVAR_LATCH);
    r.set_latched(b"latched", b"b");
    c::set_latched(b"latched", b"b");
    rep.state("latched b", &r, b"latched");
    r.set_latched(b"latched", b"a");
    c::set_latched(b"latched", b"a");
    rep.state("latched back a", &r, b"latched");
    r.set_latched(b"latched", b"b");
    c::set_latched(b"latched", b"b");
    r.set(b"latched", b"c");
    c::set(b"latched", b"c");
    rep.state("latched force c", &r, b"latched");

    // Validation / range / numeric formatting.
    let _ = r.get(Some(b"ranged"), Some(b"5"), 0);
    c::get(b"ranged", b"5", 0);
    r.check_range(b"ranged", 0.0, 10.0, true);
    c::check_range(b"ranged", 0.0, 10.0, true);
    rep.state("ranged initial", &r, b"ranged");
    for v in [&b"20"[..], b"-3", b"7", b"7.8", b"abc", b""] {
        r.set(b"ranged", v);
        c::set(b"ranged", v);
        rep.state(
            &format!("ranged set {:?}", String::from_utf8_lossy(v)),
            &r,
            b"ranged",
        );
    }
    let _ = r.get(Some(b"floatv"), Some(b"1.25"), 0);
    c::get(b"floatv", b"1.25", 0);
    r.check_range(b"floatv", 0.0, 2.5, false);
    c::check_range(b"floatv", 0.0, 2.5, false);
    for v in [&b"9.1"[..], b"1.234567", b"2.5"] {
        r.set(b"floatv", v);
        c::set(b"floatv", v);
        rep.state(
            &format!("floatv {:?}", String::from_utf8_lossy(v)),
            &r,
            b"floatv",
        );
    }
    for val in [1.0_f32, 2.5, -3.25, 0.0] {
        r.set_value(b"a", val);
        c::set_value(b"a", val);
        rep.state("set_value a", &r, b"a");
    }
    rep.eq(
        "set_value_safe ok",
        r.set_value_safe(b"a", 4.5).is_ok(),
        true,
    );
    c::set_value_safe(b"a", 4.5);
    rep.state("set_value_safe a", &r, b"a");

    // User created -> engine Get with ROM.
    r.set(b"user", b"5");
    c::set(b"user", b"5");
    rep.state("user created", &r, b"user");
    let _ = r.get(Some(b"user"), Some(b"10"), CVAR_ROM | CVAR_USERINFO);
    c::get(b"user", b"10", CVAR_ROM | CVAR_USERINFO);
    rep.state("user promoted", &r, b"user");
    rep.global("after user", &r);

    // VM / server created flags.
    let _ = r.get(Some(b"vmv"), Some(b"v1"), CVAR_VM_CREATED);
    c::get(b"vmv", b"v1", CVAR_VM_CREATED);
    let _ = r.get(Some(b"vmv"), Some(b"v2"), 0);
    c::get(b"vmv", b"v2", 0);
    rep.state("vmv clear", &r, b"vmv");
    let _ = r.get(Some(b"srvv"), Some(b"s1"), CVAR_SERVER_CREATED);
    c::get(b"srvv", b"s1", CVAR_SERVER_CREATED);
    let _ = r.get(Some(b"srvv"), Some(b"s2"), 0);
    c::get(b"srvv", b"s2", 0);
    rep.state("srvv clear", &r, b"srvv");

    // Info strings + descriptions + unset.
    let _ = r.get(
        Some(b"inf1"),
        Some(b"one"),
        CVAR_SERVERINFO | CVAR_SYSTEMINFO,
    );
    c::get(b"inf1", b"one", CVAR_SERVERINFO | CVAR_SYSTEMINFO);
    let _ = r.get(Some(b"inf2"), Some(b"two"), CVAR_USERINFO | CVAR_SYSTEMINFO);
    c::get(b"inf2", b"two", CVAR_USERINFO | CVAR_SYSTEMINFO);
    rep.eq(
        "info server",
        r.info_string(CVAR_SERVERINFO),
        c::info_string(CVAR_SERVERINFO),
    );
    rep.eq(
        "info system",
        r.info_string(CVAR_SYSTEMINFO),
        c::info_string(CVAR_SYSTEMINFO),
    );
    rep.eq(
        "info user",
        r.info_string(CVAR_USERINFO),
        c::info_string(CVAR_USERINFO),
    );
    rep.eq(
        "info big",
        r.info_string_big(CVAR_SYSTEMINFO),
        c::info_string_big(CVAR_SYSTEMINFO),
    );
    r.set_description(b"inf1", b"description one");
    c::set_description(b"inf1", b"description one");
    rep.eq(
        "description",
        r.description(b"inf1").unwrap_or_default(),
        c::description(b"inf1"),
    );
    rep.state("unset existing", &r, b"b");
    rep.eq("unset b", r.unset(b"b"), {
        c::unset(b"b");
        true
    });
    rep.state("b after unset", &r, b"b");
    rep.global("after unset", &r);

    // Restart (removes user-created, resets normal, keeps ROM/INIT).
    r.set(b"user2", b"u");
    c::set(b"user2", b"u");
    r.set(b"a", b"99");
    c::set(b"a", b"99");
    r.set_latched(b"latched", b"z");
    c::set_latched(b"latched", b"z");
    r.restart(false);
    c::restart(false);
    rep.global("after restart false", &r);
    rep.state("user2 gone", &r, b"user2");
    rep.state("a reset", &r, b"a");
    rep.state("latched restart", &r, b"latched");
    r.restart(true);
    c::restart(true);
    rep.global("after restart true", &r);
    rep.state("vmv gone", &r, b"vmv");
    rep.state("srvv gone", &r, b"srvv");

    rep.finish("cvar core");
}
