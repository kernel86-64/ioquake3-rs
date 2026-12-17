use ioq3_c_reference::files as c;
use ioq3_qcommon::files::*;

#[test]
fn files_pure_helpers_match_c() {
    let strings: &[&[u8]] = &[
        b"",
        b".",
        b"..",
        b"...",
        b"abc",
        b"ABC",
        b"Abc/Def",
        b"abc\\def",
        b"c:def",
        b"a/b/../c",
        b"a\\..\\c",
        b"../x",
        b"..\\x",
        b"x/..",
        b"x\\..",
        b"file.txt",
        b"FILE.TXT",
        b"foo.bar.txt",
        b".txt",
        b"txt",
        b"pak0.pk3",
        b"PAK0.PK3",
        b"a:b\\c",
        b"baseq3/",
        b"baseq3\\",
        b"/abs/path",
        b"C:\\games\\q3",
        b"..",
        b"a..b",
        b"a/./b",
        b"name with space",
    ];
    let exts: &[&[u8]] = &[b"", b".txt", b"TXT", b".pk3", b"pk3", b"/"];
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for &a in strings {
        for &b in strings {
            cases += 1;
            if filename_compare(a, b) != c::filename_compare(a, b) {
                diffs += 1;
                eprintln!("DIFF filename_compare {a:?} {b:?}");
            }
            cases += 1;
            if path_cmp(a, b) != c::path_cmp(a, b) {
                diffs += 1;
                eprintln!("DIFF path_cmp {a:?} {b:?}");
            }
        }
        cases += 1;
        let mut converted = a.to_vec();
        convert_path(&mut converted);
        if converted != c::convert_path(a) {
            diffs += 1;
            eprintln!("DIFF convert_path {a:?}");
        }
        cases += 1;
        if check_dir_traversal(a) != c::check_dir_traversal(a) {
            diffs += 1;
            eprintln!("DIFF traversal {a:?}");
        }
        cases += 1;
        if invalid_game_dir(a) != c::invalid_game_dir(a) {
            diffs += 1;
            eprintln!("DIFF invalid_game_dir {a:?}");
        }
        for &ext in exts {
            for namelen in 0..=a.len() {
                cases += 1;
                if is_ext(a, ext, namelen) != c::is_ext(a, ext, namelen) {
                    diffs += 1;
                    eprintln!("DIFF is_ext {a:?} {ext:?} {namelen}");
                }
            }
        }
    }
    println!("files helpers: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
