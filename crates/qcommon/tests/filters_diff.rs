use ioq3_c_reference::common as c;
use ioq3_qcommon::filters::{com_filter, com_filter_path, string_contains};

#[test]
fn string_filters_match_c() {
    let needles: &[&[u8]] = &[
        b"", b"a", b"A", b"abc", b"ABC", b"bc", b"xyz", b"a.c", b"*", b"?",
    ];
    let haystacks: &[&[u8]] = &[
        b"", b"a", b"A", b"abc", b"AbC", b"xxabcyy", b"ABCabc", b"a*c", b"a?c", b"xyzxyz",
    ];
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for &h in haystacks {
        for &n in needles {
            for cs in [false, true] {
                cases += 1;
                if string_contains(h, n, cs) != c::string_contains(h, n, cs) {
                    diffs += 1;
                    eprintln!("DIFF contains {h:?} {n:?} {cs}");
                }
            }
        }
    }
    let filters: &[&[u8]] = &[
        b"",
        b"*",
        b"abc",
        b"a*c",
        b"a?c",
        b"*bc",
        b"abc*",
        b"a*b*c",
        b"[abc]bc",
        b"[a-z]bc",
        b"[A-Z]bc",
        b"[!a]bc",
        b"[[*",
        b"a[bc]d",
        b"*.tga",
        b"models/*/a?.md3",
        b"a[0-9][0-9]",
        b"a\\b",
        b"a:b",
        b"a/b",
        b"no*match",
        b"a**c",
        b"[a-c]*z",
    ];
    let names: &[&[u8]] = &[
        b"",
        b"a",
        b"b",
        b"abc",
        b"AbC",
        b"abbc",
        b"a1b",
        b"a12",
        b"aXc",
        b"foo.tga",
        b"models/skull/a1.md3",
        b"a/b",
        b"a\\b",
        b"a:b",
        b"aaaaaz",
        b"z",
        b"abcde",
    ];
    let mut skipped = 0_usize;
    for &f in filters {
        for &n in names {
            // C Com_Filter may read past NUL for '?'/'[' after the name ends;
            // skip inputs whose non-'*' pattern bytes exceed the name length.
            if f.iter().filter(|&&ch| ch != b'*').count() > n.len() {
                skipped += 1;
                continue;
            }
            for cs in [false, true] {
                cases += 1;
                let r = com_filter(f, n, cs);
                let cv = c::filter(f, n, cs);
                if r != cv {
                    diffs += 1;
                    eprintln!("DIFF filter {f:?} {n:?} {cs}: rust={r} c={cv}");
                }
                cases += 1;
                let r = com_filter_path(f, n, cs);
                let cv = c::filter_path(f, n, cs);
                if r != cv {
                    diffs += 1;
                    eprintln!("DIFF filter_path {f:?} {n:?} {cs}: rust={r} c={cv}");
                }
            }
        }
    }
    println!("filters: {cases} comparisons, {diffs} differences ({skipped} C-UB inputs skipped)");
    assert_eq!(diffs, 0);
}
