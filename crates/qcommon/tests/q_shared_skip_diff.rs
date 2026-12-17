use ioq3_c_reference::q_shared as c;
use ioq3_qcommon::q_shared::{com_skip_charset, com_skip_tokens};

/// C `Com_SkipTokens` post-increments before the NUL check, so looping when
/// already at the terminator reads one byte past the string (UB). Skip those
/// inputs for the C reference comparison.
fn c_reads_past_nul(s: &[u8], num_tokens: i32, sep: &[u8]) -> bool {
    let s = match s.iter().position(|&b| b == 0) {
        Some(nul) => &s[..nul],
        None => s,
    };
    let sep = match sep.iter().position(|&b| b == 0) {
        Some(nul) => &sep[..nul],
        None => sep,
    };
    let mut sep_count = 0_i32;
    let mut p = 0_usize;
    while sep_count < num_tokens {
        let Some(&ch) = s.get(p) else {
            return true;
        };
        p += 1;
        if sep.contains(&ch) {
            sep_count = sep_count.saturating_add(1);
            while let Some(&next) = s.get(p) {
                if sep.contains(&next) {
                    p += 1;
                } else {
                    break;
                }
            }
        } else if p >= s.len() {
            break;
        }
    }
    false
}

#[test]
fn skip_charset_tokens_match_c() {
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    let mut skipped = 0_usize;
    let inputs: &[&[u8]] = &[
        b"",
        b"abc",
        b"   abc",
        b"..//abc",
        b"a b  c",
        b"  ",
        b"a",
        b"abc\\def",
        b"x,y,,z",
        b"leading\0ignored",
    ];
    let seps: &[&[u8]] = &[b"", b" ", b" ./", b",", b"abc", b"\\", b"\0x"];
    for input in inputs {
        for sep in seps {
            cases += 1;
            let r = com_skip_charset(input, sep);
            let cv = c::skip_charset(input, sep);
            if r != cv {
                diffs += 1;
                eprintln!("DIFF charset {input:?} sep {sep:?}: rust={r} c={cv}");
            }
            for n in -1_i32..=4 {
                if c_reads_past_nul(input, n, sep) {
                    skipped += 1;
                    continue;
                }
                cases += 1;
                let r = com_skip_tokens(input, n, sep);
                let cv = c::skip_tokens(input, n, sep);
                if r != cv {
                    diffs += 1;
                    eprintln!("DIFF tokens {input:?} n={n} sep {sep:?}: rust={r} c={cv}");
                }
            }
        }
    }
    println!(
        "skip charset/tokens: {cases} comparisons, {diffs} differences ({skipped} C-UB skipped)"
    );
    assert_eq!(diffs, 0);
}
