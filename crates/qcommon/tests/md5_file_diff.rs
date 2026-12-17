use ioq3_c_reference as c;
use ioq3_qcommon::md5::md5_file;

#[test]
fn md5_file_matches_c() {
    let dir = std::env::temp_dir().join(format!("ioq3_md5_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for (idx, len) in [0_usize, 1, 5, 100, 2048, 2049, 5000].iter().enumerate() {
        let data: Vec<u8> = (0..*len)
            .map(|i| u8::try_from(i % 251).unwrap_or(0))
            .collect();
        let path = dir.join(format!("f{idx}"));
        std::fs::write(&path, &data).expect("write temp file");
        let cpath = path.to_string_lossy().into_owned().into_bytes();
        for length in [0_i32, 1, 10, 3000, 10000] {
            for prefix in [&b""[..], b"abc", b"\x00ignored", b"longprefix"] {
                cases += 1;
                let r = md5_file(&path, usize::try_from(length).unwrap_or(0), prefix)
                    .expect("rust md5_file");
                let cv = c::md5_file(&cpath, length, prefix);
                if r.as_bytes() != cv.as_slice() {
                    diffs += 1;
                    eprintln!(
                        "DIFF len{} filelen{} prefix{:?}: rust={r} c={:?}",
                        length,
                        len,
                        prefix,
                        String::from_utf8_lossy(&cv)
                    );
                }
            }
        }
    }
    // Missing file C returns empty; Rust returns Err (documented divergence).
    let missing = dir.join("missing-none");
    assert!(
        md5_file(&missing, 0, b"").is_err(),
        "missing file should error"
    );
    let cm = c::md5_file(missing.to_string_lossy().as_bytes(), 0, b"");
    if !cm.is_empty() {
        diffs += 1;
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("md5_file: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0, "differences={diffs} cases={cases}");
}
