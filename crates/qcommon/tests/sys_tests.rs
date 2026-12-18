use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ioq3_qcommon::sys::{
    CaseMode, ConsoleLogConfig, ConsoleLogSink, DEFAULT_CONSOLE_LOG_NAME, DEFAULT_IDLE_SLEEP_MS,
    LEGACY_UNIX_HOME_DIR, ListKind, LogColorMode, LogFlushMode, SysClock, SysError,
    SysPlatformInfo, XDG_APP_DIR, default_base_path, default_home_path, ensure_dir_tree,
    filter_path_matches, list_filtered_files, normalize_command_line, resolve_base_path,
    resolve_home_path, sleep_duration_for_msec, strip_q3_color_codes, sys_milliseconds, sys_sleep,
    wildcard_matches, wrap_milliseconds,
};

static TEMP_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

fn must_ok<T, E: fmt::Display>(res: Result<T, E>, context: &str) -> T {
    match res {
        Ok(value) => value,
        Err(err) => panic!("{context}: {err}"),
    }
}

#[derive(Debug)]
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ioq3_sys_test_{label}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        must_ok(fs::create_dir_all(&dir), "create temp test directory");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn populate_sample_tree(root: &Path) {
    must_ok(
        ensure_dir_tree(&root.join("maps").join("tourney")),
        "create maps/tourney",
    );
    must_ok(ensure_dir_tree(&root.join("scripts")), "create scripts");
    must_ok(ensure_dir_tree(&root.join("demos")), "create demos");

    must_ok(fs::write(root.join("pak2.pk3"), b"pk3"), "write pak2.pk3");
    must_ok(fs::write(root.join("pak0.pk3"), b"pk3"), "write pak0.pk3");
    must_ok(fs::write(root.join("PAK1.PK3"), b"pk3"), "write PAK1.PK3");
    must_ok(
        fs::write(root.join("readme.txt"), b"txt"),
        "write readme.txt",
    );
    must_ok(
        fs::write(root.join("maps").join("q3dm17.bsp"), b"bsp"),
        "write q3dm17.bsp",
    );
    must_ok(
        fs::write(root.join("maps").join("q3dm1.bsp"), b"bsp"),
        "write q3dm1.bsp",
    );
    must_ok(
        fs::write(root.join("maps").join("Q3DM7.BSP"), b"bsp"),
        "write Q3DM7.BSP",
    );
    must_ok(
        fs::write(root.join("maps").join("notes.txt"), b"txt"),
        "write notes.txt",
    );
    must_ok(
        fs::write(
            root.join("maps").join("tourney").join("q3tourney2.bsp"),
            b"bsp",
        ),
        "write q3tourney2.bsp",
    );
    must_ok(
        fs::write(root.join("scripts").join("arena.shader"), b"shader"),
        "write arena.shader",
    );
}

#[test]
fn sys_milliseconds_is_non_negative_and_monotonic() {
    let t0 = sys_milliseconds();
    let t1 = sys_milliseconds();
    assert!(t0 >= 0, "sys_milliseconds must be non-negative, got {t0}");
    assert!(
        t1 >= t0,
        "sys_milliseconds must be monotonically non-decreasing: t0={t0}, t1={t1}"
    );

    sys_sleep(0);
    sys_sleep(5);
    let t2 = sys_milliseconds();
    assert!(
        t2 >= t1,
        "sys_milliseconds after short sleep must not regress: t1={t1}, t2={t2}"
    );
}

#[test]
fn wrap_milliseconds_stays_within_non_negative_i32() {
    assert_eq!(wrap_milliseconds(0), 0, "zero wraps to zero");
    assert_eq!(
        wrap_milliseconds(12_345),
        12_345,
        "small elapsed ms unchanged"
    );
    assert_eq!(
        wrap_milliseconds(0x7fff_ffff),
        i32::MAX,
        "max signed 32-bit value preserved"
    );
    assert_eq!(
        wrap_milliseconds(0x8000_0000),
        0,
        "i32::MAX + 1 wraps cleanly to 0"
    );
    assert_eq!(
        wrap_milliseconds(0x8000_002a),
        42,
        "overflow past i32::MAX wraps modulo 2^31"
    );
    assert_eq!(
        wrap_milliseconds(u128::MAX),
        i32::MAX,
        "u128::MAX masks cleanly to i32::MAX"
    );
}

#[test]
fn sys_clock_manual_deterministic_stepping_and_wrap() {
    let mut clock = SysClock::manual(100);
    assert_eq!(clock.now_ms(), 100, "initial manual clock reading");

    assert_eq!(clock.advance(25), 125, "advance by 25 ms");
    assert_eq!(clock.now_ms(), 125, "reading reflects advance");

    assert_eq!(clock.advance(0), 125, "zero advance leaves time unchanged");
    assert_eq!(
        clock.advance(-50),
        125,
        "negative advance must not move clock backward"
    );

    clock.sleep(0);
    assert_eq!(
        clock.now_ms(),
        125,
        "sleep(0) does not advance manual clock"
    );

    clock.sleep(15);
    assert_eq!(clock.now_ms(), 140, "sleep(15) advances manual clock by 15");

    clock.sleep(-1);
    assert_eq!(
        clock.now_ms(),
        140 + DEFAULT_IDLE_SLEEP_MS,
        "sleep(-1) advances manual clock by DEFAULT_IDLE_SLEEP_MS"
    );

    clock.set_ms(i32::MAX - 5);
    assert_eq!(
        clock.now_ms(),
        i32::MAX - 5,
        "set_ms updates manual timestamp"
    );
    assert_eq!(
        clock.advance(10),
        4,
        "manual advance wraps cleanly past i32::MAX"
    );

    clock.set_ms(-100);
    assert_eq!(clock.now_ms(), 0, "negative set_ms clamps to 0");

    let neg_ctor = SysClock::manual(-42);
    assert_eq!(
        neg_ctor.now_ms(),
        0,
        "negative manual constructor clamps to 0"
    );

    let raw_neg = SysClock::Manual(-7);
    assert_eq!(raw_neg.now_ms(), 0, "negative Manual variant reads as 0");
}

#[test]
fn sys_clock_system_and_sleep_duration_mapping() {
    let mut sys_clock = SysClock::system();
    let before = sys_clock.now_ms();
    assert!(before >= 0, "SysClock::System must be non-negative");
    sys_clock.set_ms(999);
    let after = sys_clock.advance(0);
    assert!(
        after >= before,
        "SysClock::System must ignore set_ms and remain monotonic"
    );

    assert_eq!(
        sleep_duration_for_msec(0),
        None,
        "zero msec maps to no sleep"
    );
    assert_eq!(
        sleep_duration_for_msec(-1),
        Some(Duration::from_millis(10)),
        "negative msec maps to 10 ms idle sleep"
    );
    assert_eq!(
        sleep_duration_for_msec(33),
        Some(Duration::from_millis(33)),
        "positive msec maps directly to Duration::from_millis"
    );
}

#[test]
fn platform_paths_resolution_and_dir_tree() {
    assert_eq!(
        resolve_home_path(Some("/xdg/data"), Some("/home/alice")),
        Some(PathBuf::from("/xdg/data").join(XDG_APP_DIR)),
        "XDG_DATA_HOME takes precedence over HOME"
    );
    assert_eq!(
        resolve_home_path(Some(""), Some("/home/alice")),
        Some(PathBuf::from("/home/alice").join(LEGACY_UNIX_HOME_DIR)),
        "empty XDG_DATA_HOME falls back to HOME/.q3a"
    );
    assert_eq!(
        resolve_home_path(None, Some("/home/alice")),
        Some(PathBuf::from("/home/alice").join(LEGACY_UNIX_HOME_DIR)),
        "missing XDG_DATA_HOME falls back to HOME/.q3a"
    );
    assert_eq!(
        resolve_home_path(None, None),
        None,
        "both missing returns None"
    );
    assert_eq!(
        resolve_home_path(Some(""), Some("")),
        None,
        "both empty returns None"
    );

    let env_xdg = std::env::var("XDG_DATA_HOME").ok();
    let env_home = std::env::var("HOME").ok();
    assert_eq!(
        default_home_path(),
        resolve_home_path(env_xdg.as_deref(), env_home.as_deref()),
        "default_home_path matches environment variables"
    );

    assert_eq!(
        resolve_base_path(
            Some(Path::new("/opt/quake3/ioquake3")),
            Some(Path::new("/tmp/cwd"))
        ),
        PathBuf::from("/opt/quake3"),
        "executable parent directory is preferred"
    );
    assert_eq!(
        resolve_base_path(Some(Path::new("ioquake3")), Some(Path::new("/tmp/cwd"))),
        PathBuf::from("/tmp/cwd"),
        "bare executable falls back to cwd"
    );
    assert_eq!(
        resolve_base_path(None, None),
        PathBuf::from("."),
        "missing exe and cwd falls back to '.'"
    );

    let base = default_base_path();
    assert!(
        !base.as_os_str().is_empty(),
        "default_base_path must not be empty"
    );

    let tmp = TempDir::new("ensure_dir");
    let nested = tmp.path().join("baseq3").join("maps").join("tourney");
    must_ok(ensure_dir_tree(&nested), "ensure_dir_tree creates nested");
    assert!(nested.is_dir(), "ensure_dir_tree must create nested dirs");

    must_ok(ensure_dir_tree(&nested), "ensure_dir_tree idempotent");
    assert!(
        nested.is_dir(),
        "ensure_dir_tree must be idempotent on existing dirs"
    );

    let empty_err = ensure_dir_tree(Path::new(""));
    assert!(
        matches!(empty_err, Err(SysError::InvalidPath { .. })),
        "empty path must return InvalidPath"
    );

    let blocking_file = tmp.path().join("not_a_dir");
    must_ok(fs::write(&blocking_file, b"file"), "write blocking file");
    let file_err = ensure_dir_tree(&blocking_file);
    match file_err {
        Err(err @ SysError::Io { .. }) => {
            assert!(
                err.source().is_some(),
                "SysError::Io must expose underlying io::Error as source"
            );
            assert!(
                !err.to_string().is_empty(),
                "SysError Display must be non-empty"
            );
        }
        other => panic!("expected SysError::Io when path is an existing file, got {other:?}"),
    }
}

#[test]
fn wildcard_matches_empty_star_and_qmark_basics() {
    assert!(
        wildcard_matches("", "", CaseMode::Sensitive),
        "empty pattern matches empty text"
    );
    assert!(
        !wildcard_matches("", "a", CaseMode::Sensitive),
        "empty pattern must not match non-empty text"
    );
    assert!(
        wildcard_matches("*", "", CaseMode::Sensitive),
        "star matches empty text"
    );
    assert!(
        wildcard_matches("***", "", CaseMode::Sensitive),
        "multiple stars match empty text"
    );
    assert!(
        wildcard_matches("*", "maps/q3dm17.bsp", CaseMode::Sensitive),
        "star matches arbitrary text"
    );
    assert!(
        !wildcard_matches("?", "", CaseMode::Sensitive),
        "question mark requires one char"
    );
    assert!(
        wildcard_matches("?", "x", CaseMode::Sensitive),
        "question mark matches single char"
    );
    assert!(
        !wildcard_matches("?", "xy", CaseMode::Sensitive),
        "question mark does not match two chars"
    );
    assert!(
        !wildcard_matches("*?", "", CaseMode::Sensitive),
        "star plus question mark rejects empty text"
    );
    assert!(
        wildcard_matches("*?", "x", CaseMode::Sensitive),
        "star plus question mark matches single char"
    );
}

#[test]
fn wildcard_matches_multiple_wildcards_backtracking_and_case() {
    assert!(
        wildcard_matches("*.bsp", "q3dm17.bsp", CaseMode::Sensitive),
        "suffix glob matches exact extension"
    );
    assert!(
        !wildcard_matches("*.bsp", "q3dm17.bsp.bak", CaseMode::Sensitive),
        "suffix glob must require full-string match"
    );
    assert!(
        wildcard_matches("q3dm??.bsp", "q3dm17.bsp", CaseMode::Sensitive),
        "double question mark matches two digits"
    );
    assert!(
        !wildcard_matches("q3dm??.bsp", "q3dm7.bsp", CaseMode::Sensitive),
        "double question mark rejects one digit"
    );
    assert!(
        wildcard_matches("a*b*c", "axxxbyyyc", CaseMode::Sensitive),
        "multiple stars match separated segments"
    );
    assert!(
        wildcard_matches("a*b*c", "abc", CaseMode::Sensitive),
        "multiple stars match zero-length gaps"
    );
    assert!(
        wildcard_matches("*a?c", "a1x_a2c", CaseMode::Sensitive),
        "star must backtrack across failed partial match"
    );
    assert!(
        wildcard_matches("*b", "*ab", CaseMode::Sensitive),
        "star in pattern still acts as wildcard when text contains literal star"
    );
    assert!(
        !wildcard_matches(
            "*a*a*a*a*a*a*b",
            "aaaaaaaaaaaaaaaaaaaaaaaaaa",
            CaseMode::Sensitive
        ),
        "many-star non-match terminates quickly and returns false"
    );

    assert!(
        !wildcard_matches("*.BSP", "q3dm17.bsp", CaseMode::Sensitive),
        "sensitive mode distinguishes case"
    );
    assert!(
        wildcard_matches("*.BSP", "q3dm17.bsp", CaseMode::Insensitive),
        "insensitive mode ignores ASCII case"
    );
    assert!(
        wildcard_matches(
            "MAPS/*/Q3DM??.BSP",
            "maps/tourney/q3dm17.bsp",
            CaseMode::Insensitive
        ),
        "insensitive mode with nested glob and question marks"
    );
    assert!(
        !wildcard_matches("café*", "CAFÉ_map", CaseMode::Sensitive),
        "non-ASCII sensitive mismatch"
    );
    assert!(
        wildcard_matches("café*", "CAFÉ_map", CaseMode::Insensitive),
        "non-ASCII insensitive match"
    );

    assert!(
        filter_path_matches("maps\\*.bsp", "maps/q3dm17.bsp", CaseMode::Insensitive),
        "filter_path_matches normalizes backslash to forward slash"
    );
    assert!(
        filter_path_matches("maps:q3dm*.bsp", "maps\\q3dm17.bsp", CaseMode::Insensitive),
        "filter_path_matches normalizes colon to forward slash"
    );
}

#[test]
fn list_filtered_files_extensions_and_kinds() {
    let tmp = TempDir::new("list_ext");
    let root = tmp.path();
    populate_sample_tree(root);

    let pk3s = must_ok(
        list_filtered_files(root, Some(".pk3"), None, ListKind::FilesOnly),
        "list .pk3 files",
    );
    assert_eq!(
        pk3s,
        vec![
            "pak0.pk3".to_owned(),
            "PAK1.PK3".to_owned(),
            "pak2.pk3".to_owned(),
        ],
        ".pk3 listing must be case-insensitive and sorted deterministically"
    );

    let dirs_only = must_ok(
        list_filtered_files(root, None, None, ListKind::DirectoriesOnly),
        "list directories",
    );
    assert_eq!(
        dirs_only,
        vec!["demos".to_owned(), "maps".to_owned(), "scripts".to_owned()],
        "DirectoriesOnly lists direct subdirectories sorted"
    );

    let all_direct = must_ok(
        list_filtered_files(root, None, None, ListKind::FilesAndDirs),
        "list files and dirs",
    );
    assert_eq!(
        all_direct,
        vec![
            "demos".to_owned(),
            "maps".to_owned(),
            "pak0.pk3".to_owned(),
            "PAK1.PK3".to_owned(),
            "pak2.pk3".to_owned(),
            "readme.txt".to_owned(),
            "scripts".to_owned(),
        ],
        "FilesAndDirs lists both direct files and directories sorted"
    );

    let direct_bsps = must_ok(
        list_filtered_files(&root.join("maps"), Some(".bsp"), None, ListKind::FilesOnly),
        "list direct .bsp files",
    );
    assert_eq!(
        direct_bsps,
        vec![
            "q3dm1.bsp".to_owned(),
            "q3dm17.bsp".to_owned(),
            "Q3DM7.BSP".to_owned(),
        ],
        "non-recursive .bsp listing excludes tourney/ subdirectory"
    );
}

#[test]
fn list_filtered_files_globs_sorting_and_errors() {
    let tmp = TempDir::new("list_glob");
    let root = tmp.path();
    populate_sample_tree(root);

    let recursive_bsps = must_ok(
        list_filtered_files(root, None, Some("*.bsp"), ListKind::FilesOnly),
        "recursive *.bsp listing",
    );
    assert_eq!(
        recursive_bsps,
        vec![
            "maps/q3dm1.bsp".to_owned(),
            "maps/q3dm17.bsp".to_owned(),
            "maps/Q3DM7.BSP".to_owned(),
            "maps/tourney/q3tourney2.bsp".to_owned(),
        ],
        "glob filter walks nested subdirectories recursively"
    );

    let single_digit_dm = must_ok(
        list_filtered_files(
            root,
            Some(".bsp"),
            Some("maps\\q3dm?.bsp"),
            ListKind::FilesOnly,
        ),
        "combined extension + backslash glob listing",
    );
    assert_eq!(
        single_digit_dm,
        vec!["maps/q3dm1.bsp".to_owned(), "maps/Q3DM7.BSP".to_owned()],
        "combined extension + backslash glob filter matches single-digit dm maps"
    );

    let recursive_dirs = must_ok(
        list_filtered_files(root, None, Some("maps*"), ListKind::DirectoriesOnly),
        "recursive directory filter",
    );
    assert_eq!(
        recursive_dirs,
        vec!["maps".to_owned(), "maps/tourney".to_owned()],
        "DirectoriesOnly with filter finds nested directories"
    );

    let empty_err = list_filtered_files(Path::new(""), None, None, ListKind::FilesOnly);
    assert!(
        matches!(empty_err, Err(SysError::InvalidPath { .. })),
        "empty dir returns SysError::InvalidPath"
    );

    let missing_err = list_filtered_files(
        &root.join("does_not_exist"),
        None,
        None,
        ListKind::FilesOnly,
    );
    assert!(
        matches!(missing_err, Err(SysError::Io { .. })),
        "missing dir returns SysError::Io"
    );
}

#[test]
fn console_log_sink_color_stripping_and_buffering() {
    assert_eq!(
        strip_q3_color_codes("^0b^1r^2g^3y^4b^5c^6m^7w"),
        "brgybcmw",
        "all ^0..^7 Q3 color codes are stripped"
    );
    assert_eq!(
        strip_q3_color_codes("^8keep ^9keep ^akeep ^^1hat trailing^"),
        "^8keep ^9keep ^akeep ^hat trailing^",
        "non-0..7 escapes and trailing caret are preserved"
    );

    let tmp = TempDir::new("console_log_strip");
    let log_path = tmp.path().join("logs").join(DEFAULT_CONSOLE_LOG_NAME);

    let mut sink = must_ok(
        ConsoleLogSink::new(&log_path, LogColorMode::StripColors),
        "open console log sink",
    );
    assert_eq!(
        sink.color_mode(),
        LogColorMode::StripColors,
        "color mode getter"
    );
    assert_eq!(
        sink.flush_mode(),
        LogFlushMode::Buffered,
        "default flush mode is Buffered"
    );
    assert_eq!(sink.path(), log_path.as_path(), "log path getter");

    let n1 = must_ok(
        sink.append_line("^1ERROR: ^7map ^3q3dm17 ^2missing"),
        "append line 1",
    );
    let n2 = must_ok(sink.append_line("^4Info: ^7retrying\n"), "append line 2");
    assert_eq!(
        n1,
        "ERROR: map q3dm17 missing\n".len(),
        "stripped line 1 len"
    );
    assert_eq!(
        n2,
        "Info: retrying\n".len(),
        "stripped line 2 len (no double newline)"
    );
    assert_eq!(
        sink.buffered_bytes(),
        n1 + n2,
        "lines stay buffered before flush"
    );
    assert_eq!(
        sink.total_bytes_written(),
        0,
        "no bytes written to disk before flush"
    );
    assert_eq!(
        must_ok(fs::read_to_string(&log_path), "read empty pre-flush log"),
        "",
        "disk file remains empty before flush"
    );

    let flushed = must_ok(sink.flush(), "flush buffered log");
    assert_eq!(flushed, n1 + n2, "flush returns bytes written");
    assert_eq!(sink.buffered_bytes(), 0, "buffer empty after flush");
    assert_eq!(
        sink.total_bytes_written(),
        must_ok(u64::try_from(n1 + n2), "convert byte count"),
        "total_bytes_written updated after flush"
    );
    assert_eq!(
        must_ok(fs::read_to_string(&log_path), "read flushed log"),
        "ERROR: map q3dm17 missing\nInfo: retrying\n",
        "disk contents match color-stripped lines"
    );

    let preserve_path = tmp.path().join("preserve.log");
    let mut preserve = must_ok(
        ConsoleLogSink::open(
            ConsoleLogConfig::new(&preserve_path, LogColorMode::PreserveColors)
                .with_flush_mode(LogFlushMode::Immediate),
        ),
        "open immediate preserve sink",
    );
    must_ok(preserve.append_line("^1Red ^7White"), "append colored line");
    must_ok(preserve.append_text("^2ok"), "append raw text fragment");
    assert_eq!(
        preserve.buffered_bytes(),
        0,
        "Immediate mode leaves no buffered bytes"
    );
    assert_eq!(
        must_ok(fs::read_to_string(&preserve_path), "read preserve log"),
        "^1Red ^7White\n^2ok",
        "PreserveColors keeps color codes intact and flushes immediately"
    );
}

#[test]
fn console_log_sink_rotation_and_config_errors() {
    let tmp = TempDir::new("console_log_rotate");
    let log_path = tmp.path().join("qconsole.log");

    let mut sink = must_ok(
        must_ok(
            ConsoleLogSink::new(&log_path, LogColorMode::StripColors),
            "open rotating log sink",
        )
        .with_max_file_bytes(32),
        "set max_file_bytes",
    );
    let backup_path = sink.rotated_path();
    assert_eq!(
        backup_path,
        tmp.path().join("qconsole.log.1"),
        "rotated path appends .1"
    );

    // Three 20-byte lines buffered before one flush:
    // Line 1 (20B) -> active (20B)
    // Line 2 (20B) -> 20+20=40 > 32 -> rotates Line 1 to .1, writes Line 2 (20B)
    // Line 3 (20B) -> 20+20=40 > 32 -> rotates Line 2 to .1, writes Line 3 (20B)
    let line1 = "^10123456789012345678"; // stripped: 19 chars + '\n' = 20 bytes
    let line2 = "^2abcdefghij012345678"; // stripped: 19 chars + '\n' = 20 bytes
    let line3 = "^3ABCDEFGHIJ012345678"; // stripped: 19 chars + '\n' = 20 bytes

    must_ok(sink.append_line(line1), "append line1");
    must_ok(sink.append_line(line2), "append line2");
    must_ok(sink.append_line(line3), "append line3");
    let written = must_ok(sink.flush(), "flush rotating log");

    assert_eq!(written, 60, "flush wrote all 60 bytes across rotations");
    assert_eq!(
        sink.total_bytes_written(),
        60,
        "total_bytes_written counts bytes across all rotations"
    );
    assert_eq!(
        sink.current_file_bytes(),
        20,
        "active file holds only the latest post-rotation line"
    );
    assert_eq!(
        sink.rotation_count(),
        2,
        "expected two rotations for three 20-byte lines with 32-byte cap"
    );
    assert_eq!(
        must_ok(fs::read_to_string(&backup_path), "read rotated .1 backup"),
        "abcdefghij012345678\n",
        "rotated .1 backup holds the immediately preceding active log"
    );
    assert_eq!(
        must_ok(fs::read_to_string(&log_path), "read active rotated log"),
        "ABCDEFGHIJ012345678\n",
        "active log holds the post-rotation entry"
    );

    let empty_err = ConsoleLogSink::new("", LogColorMode::StripColors);
    assert!(
        matches!(empty_err, Err(SysError::InvalidPath { .. })),
        "empty console log path must fail with InvalidPath"
    );

    let zero_cfg = ConsoleLogConfig::new(tmp.path().join("bad.log"), LogColorMode::StripColors)
        .with_max_file_bytes(Some(0));
    assert!(
        matches!(
            ConsoleLogSink::open(zero_cfg),
            Err(SysError::InvalidConfig { .. })
        ),
        "zero max_file_bytes in config must fail with InvalidConfig"
    );

    let zero_builder = must_ok(
        ConsoleLogSink::new(tmp.path().join("bad2.log"), LogColorMode::StripColors),
        "open bad2 sink",
    )
    .with_max_file_bytes(0);
    assert!(
        matches!(zero_builder, Err(SysError::InvalidConfig { .. })),
        "zero max_file_bytes in builder must fail with InvalidConfig"
    );
}

#[test]
fn normalize_command_line_handles_commands_quotes_and_flags() {
    assert_eq!(
        normalize_command_line(&[]),
        "",
        "empty args yields empty string"
    );

    assert_eq!(
        normalize_command_line(&["+set", "dedicated", "2", "+map", "q3dm17"]),
        "set dedicated 2\nmap q3dm17\n",
        "standard +set and +map commands normalize to newline-delimited statements"
    );

    assert_eq!(
        normalize_command_line(&[
            "+set",
            "sv_hostname",
            "Quake III Arena Server",
            "+set",
            "g_motd",
            "\"Already Quoted\"",
            "+set",
            "r_mode",
            "-1",
            "+map",
            "q3tourney2",
        ]),
        "set sv_hostname \"Quake III Arena Server\"\nset g_motd \"Already Quoted\"\nset r_mode -1\nmap q3tourney2\n",
        "spaces are quoted, existing quotes are preserved, negative values stay unquoted"
    );

    assert_eq!(
        normalize_command_line(&[
            "+set",
            "semicolon_val",
            "a;b",
            "+set",
            "plus_val",
            "frag+win",
            "+set",
            "empty_val",
            "",
            "+set",
            "comment_val",
            "http://example.com",
        ]),
        "set semicolon_val \"a;b\"\nset plus_val \"frag+win\"\nset empty_val \"\"\nset comment_val \"http://example.com\"\n",
        "special Q3 delimiters and empty arguments are safely quoted"
    );

    assert_eq!(
        normalize_command_line(&["--version"]),
        "",
        "standalone --version flag produces no console commands"
    );

    assert_eq!(
        normalize_command_line(&[
            "--help",
            "ignored_stray",
            "--",
            "+set",
            "dedicated",
            "2",
            "--config",
            "launcher.cfg",
            "+map",
            "q3dm17",
        ]),
        "set dedicated 2\nmap q3dm17\n",
        "leading and interleaved -- flags and their values do not leak into +cmd statements"
    );

    assert_eq!(
        normalize_command_line(&[
            "+set",
            "dedicated",
            "2",
            "--uri",
            "quake3://connect/example.com:27960",
            "+exec",
            "untrusted.cfg",
        ]),
        "set dedicated 2\n",
        "--uri halts command processing matching sys_main.c security behavior"
    );

    assert_eq!(
        normalize_command_line(&["+vid_restart", "+", "+   ", "+quit"]),
        "vid_restart\nquit\n",
        "empty + tokens are skipped and argless commands are preserved"
    );
}

#[test]
fn platform_info_detect_reports_valid_host_telemetry() {
    let info = SysPlatformInfo::detect();
    assert_eq!(
        info.os,
        std::env::consts::OS,
        "detected OS matches std::env::consts::OS"
    );
    assert_eq!(
        info.arch,
        std::env::consts::ARCH,
        "detected arch matches std::env::consts::ARCH"
    );
    assert!(
        info.cpu_parallelism >= 1,
        "cpu_parallelism must be at least 1, got {}",
        info.cpu_parallelism
    );
    assert_eq!(
        info.pointer_width_bits,
        usize::BITS,
        "pointer_width_bits matches usize::BITS"
    );
    assert!(
        matches!(info.pointer_width_bits, 32 | 64),
        "pointer_width_bits should be 32 or 64 on supported targets"
    );
    assert_eq!(
        info.arch_cvar_string(),
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        "arch_cvar_string formats '<os> <arch>'"
    );
}
