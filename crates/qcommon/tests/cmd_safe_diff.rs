use ioq3_c_reference::cmd as c;
use ioq3_qcommon::cmd::CmdSystem;

#[test]
fn cmd_remove_command_safe_matches_c() {
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    let mut r = CmdSystem::new();
    c::reset();
    for name in [&b"completion1"[..], b"missing", b"Completion2"] {
        r.add_command(name, None);
        c::add_null(name);
        cases += 1;
        if r.find_command(name) != c::find(name) {
            diffs += 1;
            eprintln!("DIFF after add {name:?}");
        }
    }
    for name in [&b"COMPLETION1"[..], b"missing", b"completion2"] {
        let rr = r.remove_command_safe(name);
        c::remove_safe(name);
        cases += 1;
        if r.find_command(name) != c::find(name) {
            diffs += 1;
            eprintln!("DIFF after remove safe {name:?}: rust_removed={rr}");
        }
        cases += 1;
        // C removed name via case-insensitive FindCommand + case-sensitive RemoveCommand quirk:
        // handle Rust bool by comparing remaining camel name lookup too.
        let remaining = r.find_command(name);
        if remaining != c::find(name) {
            diffs += 1;
            eprintln!("DIFF remaining {name:?}");
        }
    }
    println!("cmd safe remove: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
