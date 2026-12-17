use ioq3_c_reference::files as c;
use ioq3_qcommon::files::*;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "differential matrix over path strings, extensions, sort lists and predicates"
)]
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
    for &proto in &[71_i32, 68, 67, 66, 0, 1, -1] {
        for name in strings {
            cases += 1;
            let r = is_demo_ext(name, proto, 68, &[67, 66]);
            let cv = c::is_demo_ext(name, name.len(), proto, 68);
            if r != cv {
                diffs += 1;
                eprintln!("DIFF is_demo_ext {name:?} proto {proto}: rust={r} c={cv}");
            }
            for namelen in [0_usize, name.len(), name.len() + 3] {
                cases += 1;
                if is_demo_ext(name, proto, 68, &[67, 66])
                    != c::is_demo_ext(name, namelen, proto, 68)
                {
                    diffs += 1;
                    eprintln!("DIFF is_demo_ext namelen {name:?} {namelen} proto {proto}");
                }
            }
        }
    }
    let demo_names: &[&[u8]] = &[
        b"a.dm_68",
        b"a.dm_67",
        b"a.dm_66",
        b"a.dm_65",
        b"a.DM_68",
        b"a.dm_",
        b"a.dm_x",
        b"a.dm_+68",
        b"a.dm_ 68",
        b"a.dm_068",
        b"a.dm_68.txt",
        b"a.dm_999999999999",
        b"a.dm_-1",
        b".dm_68",
        b"nodot",
        b"a.dm_68\x00junk",
    ];
    for &name in demo_names {
        for &proto in &[71_i32, 68, 67, 66, 0, -1] {
            for &legacy in &[68_i32, 67, 0, -1] {
                cases += 1;
                let r = is_demo_ext(name, proto, legacy, &[67, 66]);
                let cv = c::is_demo_ext(name, name.len(), proto, legacy);
                if r != cv {
                    diffs += 1;
                    eprintln!(
                        "DIFF is_demo_ext2 {name:?} proto {proto} legacy {legacy}: rust={r} c={cv}"
                    );
                }
            }
        }
    }
    let pak_names: &[&[u8]] = &[
        b"baseq3/pak0",
        b"baseq3/pak1",
        b"baseq3/pak8",
        b"baseq3/pak9",
        b"baseq3/pak10",
        b"baseq3\\pak0",
        b"baseq3:pak0",
        b"BASEQ3/PAK0",
        b"baseq3/pak",
        b"x/pak0",
        b"",
        b"baseq3/pak0.pk3",
    ];
    for &pak in pak_names {
        for &base in &[&b"baseq3"[..], b"BASEQ3", b"baseq3/", b"", b"x"] {
            for num_paks in [-1_i32, 0, 1, 9, 10] {
                cases += 1;
                let r = is_id_pak(pak, base, num_paks);
                let cv = c::id_pak(pak, base, num_paks);
                if r != cv {
                    diffs += 1;
                    eprintln!("DIFF is_id_pak {pak:?} {base:?} {num_paks}: rust={r} c={cv}");
                }
            }
        }
    }
    let sort_cases: &[Vec<Vec<u8>>] = &[
        vec![
            b"b.txt".to_vec(),
            b"A.txt".to_vec(),
            b"c\\d".to_vec(),
            b"c:d".to_vec(),
            b"a/b".to_vec(),
        ],
        vec![
            b"z".to_vec(),
            b"Z".to_vec(),
            b"a".to_vec(),
            b"..".to_vec(),
            b".".to_vec(),
            b"".to_vec(),
        ],
        vec![
            b"pak2.pk3".to_vec(),
            b"pak10.pk3".to_vec(),
            b"pak1.pk3".to_vec(),
        ],
        vec![],
        vec![b"only".to_vec()],
    ];
    for list in sort_cases {
        cases += 1;
        let mut r = list.clone();
        sort_file_list(&mut r);
        let cv = c::sort_file_list(list);
        if r != cv {
            diffs += 1;
            eprintln!("DIFF sort list {list:?}: rust={r:?} c={cv:?}");
        }
    }
    let tmp = std::env::temp_dir().join(format!("ioq3_files_exists_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let existing = tmp.join("exists.txt");
    std::fs::write(&existing, b"x").expect("write temp file");
    let missing = tmp.join("missing.txt");
    let subdir = tmp.join("subdir");
    let _ = std::fs::create_dir_all(&subdir);
    for path in [&existing, &missing, &subdir, &tmp] {
        let bytes = path.to_string_lossy().into_owned().into_bytes();
        cases += 1;
        if file_in_path_exists(path) != c::file_in_path_exists(&bytes) {
            diffs += 1;
            eprintln!("DIFF file_in_path_exists {path:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    println!("files helpers: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
