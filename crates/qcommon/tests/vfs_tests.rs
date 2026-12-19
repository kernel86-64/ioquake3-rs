use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::DeflateEncoder;
use ioq3_qcommon::files;
use ioq3_qcommon::md4;
use ioq3_qcommon::vfs::{
    FS_CGAME_REF, FS_GENERAL_REF, FS_UI_REF, FileHandle, FsMode, FsOrigin, MAX_FILE_HANDLES,
    PureMode, SearchEntry, VfsError, VirtualFs,
};

const REAL_Q3A_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a";

/// Official Quake III Arena 1.32 `pak_checksums[0..9]` from `code/qcommon/files.c`.
const OFFICIAL_PAK_CHECKSUMS: [u32; 9] = [
    1_566_731_103,
    298_122_907,
    412_165_236,
    2_991_495_316,
    1_197_932_710,
    4_087_071_573,
    3_709_064_859,
    908_855_077,
    977_125_798,
];

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Result<Self, std::io::Error> {
        let dir =
            std::env::temp_dir().join(format!("ioq3_vfs_test_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[derive(Clone, Copy)]
enum ZipMethod {
    Stored,
    Deflate,
}

fn build_zip(entries: &[(&str, &[u8], ZipMethod)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for &(name, data, method) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let (method_code, payload): (u16, Vec<u8>) = match method {
            ZipMethod::Stored => (0, data.to_vec()),
            ZipMethod::Deflate => {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                let write_res = encoder.write_all(data);
                assert!(write_res.is_ok(), "deflate write must succeed");
                let compressed = encoder.finish().unwrap_or_default();
                (8, compressed)
            }
        };
        let comp_len = u32::try_from(payload.len()).unwrap_or(0);
        let uncomp_len = u32::try_from(data.len()).unwrap_or(0);
        let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);
        let local_offset = u32::try_from(out.len()).unwrap_or(0);

        push_u32(&mut out, 0x0403_4b50);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0);
        push_u16(&mut out, method_code);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, crc);
        push_u32(&mut out, comp_len);
        push_u32(&mut out, uncomp_len);
        push_u16(&mut out, name_len);
        push_u16(&mut out, 0);
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&payload);

        push_u32(&mut central, 0x0201_4b50);
        push_u16(&mut central, 20);
        push_u16(&mut central, 20);
        push_u16(&mut central, 0);
        push_u16(&mut central, method_code);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, crc);
        push_u32(&mut central, comp_len);
        push_u32(&mut central, uncomp_len);
        push_u16(&mut central, name_len);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, 0);
        push_u32(&mut central, local_offset);
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(out.len()).unwrap_or(0);
    let cd_size = u32::try_from(central.len()).unwrap_or(0);
    let count = u16::try_from(entries.len()).unwrap_or(0);
    out.extend_from_slice(&central);

    push_u32(&mut out, 0x0605_4b50);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, count);
    push_u16(&mut out, count);
    push_u32(&mut out, cd_size);
    push_u32(&mut out, cd_offset);
    push_u16(&mut out, 0);
    out
}

fn make_stored_pak(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let items: Vec<(&str, &[u8], ZipMethod)> = entries
        .iter()
        .map(|&(name, data)| (name, data, ZipMethod::Stored))
        .collect();
    build_zip(&items)
}

fn write_file_at(path: &Path, data: &[u8]) {
    if let Some(parent) = path.parent() {
        let mk = fs::create_dir_all(parent);
        assert!(mk.is_ok(), "create parent dirs for {}", path.display());
    }
    let wr = fs::write(path, data);
    assert!(wr.is_ok(), "write test file {}", path.display());
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "verifies complete 4-tier search path precedence and pak override hierarchy"
)]
fn search_path_precedence_and_overrides() {
    let tmp = TempDir::new("precedence").expect("create temp dir");
    let base = tmp.path().join("base");
    let home = tmp.path().join("home");

    // basepath/baseq3: pak0 < pak8 < loose
    write_file_at(
        &base.join("baseq3/pak0.pk3"),
        &make_stored_pak(&[
            ("shared.bin", b"base-baseq3-pak0"),
            ("pak_only.bin", b"pak0-v"),
            ("base_only.bin", b"from-pak0"),
            ("scripts/", b""),
            ("scripts/a.arena", b"a0"),
            ("q3config.cfg", b"cfg-in-pak-ignored"),
        ]),
    );
    write_file_at(
        &base.join("baseq3/pak8.pk3"),
        &make_stored_pak(&[
            ("shared.bin", b"base-baseq3-pak8"),
            ("pak_only.bin", b"pak8-v"),
            ("scripts/B.arena", b"b8"),
        ]),
    );
    write_file_at(&base.join("baseq3/shared.bin"), b"base-baseq3-loose");
    write_file_at(&base.join("baseq3/base_loose.bin"), b"base-baseq3-loose");

    // homepath/baseq3 overrides basepath/baseq3
    write_file_at(
        &home.join("baseq3/pak0.pk3"),
        &make_stored_pak(&[("home_base_tier.bin", b"home-baseq3-pak0")]),
    );
    write_file_at(&home.join("baseq3/shared.bin"), b"home-baseq3-loose");

    // basepath/cpma overrides homepath/baseq3
    write_file_at(
        &base.join("cpma/pak0.pk3"),
        &make_stored_pak(&[
            ("shared.bin", b"base-mod-pak0"),
            ("mod_tier.bin", b"base-mod-pak0"),
        ]),
    );
    write_file_at(
        &base.join("cpma/pak2.pk3"),
        &make_stored_pak(&[("mod_tier.bin", b"base-mod-pak2")]),
    );

    // homepath/cpma overrides everything
    write_file_at(
        &home.join("cpma/pak0.pk3"),
        &make_stored_pak(&[("shared.bin", b"home-mod-pak0")]),
    );
    write_file_at(&home.join("cpma/shared.bin"), b"home-mod-loose");

    // Corrupt non-zip .pk3 should be gracefully ignored like FS_AddGameDirectory.
    write_file_at(&base.join("baseq3/zz_corrupt.pk3"), b"not a zip");

    let mut vfs = VirtualFs::startup(&base, Some(&home), "cpma").expect("startup cpma");
    assert_eq!(vfs.current_gamedir(), "cpma", "active gamedir");

    // Verify exact precedence: home mod > base mod > home baseq3 > base baseq3.
    assert_eq!(
        vfs.read_file("shared.bin").expect("read shared"),
        Some(b"home-mod-loose".to_vec()),
        "homepath mod loose beats everything"
    );
    assert_eq!(
        vfs.read_file("mod_tier.bin").expect("read mod_tier"),
        Some(b"base-mod-pak2".to_vec()),
        "mod pak2 beats mod pak0"
    );
    assert_eq!(
        vfs.read_file("home_base_tier.bin")
            .expect("read home_base_tier"),
        Some(b"home-baseq3-pak0".to_vec()),
        "homepath baseq3 pak readable"
    );
    assert_eq!(
        vfs.read_file("pak_only.bin").expect("read pak_only"),
        Some(b"pak8-v".to_vec()),
        "pak8 beats pak0 in basepath/baseq3"
    );
    assert_eq!(
        vfs.read_file("PAK_ONLY.BIN")
            .expect("read case-insensitive"),
        Some(b"pak8-v".to_vec()),
        "pk3 lookup is case-insensitive"
    );
    assert_eq!(
        vfs.read_file("base_loose.bin").expect("read base_loose"),
        Some(b"base-baseq3-loose".to_vec()),
        "basepath baseq3 loose fallback"
    );
    assert_eq!(
        vfs.read_file("base_only.bin").expect("read base_only"),
        Some(b"from-pak0".to_vec()),
        "basepath baseq3 pak0 fallback"
    );

    // Local configs (q3config.cfg / autoexec.cfg) must NOT load from .pk3.
    assert_eq!(
        vfs.read_file("q3config.cfg").expect("read q3config"),
        None,
        "q3config.cfg inside pak must be skipped"
    );
    write_file_at(&home.join("cpma/q3config.cfg"), b"seta r_mode 4\n");
    assert_eq!(
        vfs.read_file("q3config.cfg").expect("read loose q3config"),
        Some(b"seta r_mode 4\n".to_vec()),
        "loose q3config.cfg loads normally"
    );

    // Search path ordering check: first Directory is home/cpma, last Pak is base/baseq3/pak0.
    let dir_order: Vec<(&Path, &str)> = vfs
        .search_paths()
        .iter()
        .filter_map(|entry| match entry {
            SearchEntry::Directory { root, gamedir } => Some((root.as_path(), gamedir.as_str())),
            SearchEntry::Pak { .. } => None,
        })
        .collect();
    assert_eq!(
        dir_order,
        vec![
            (home.as_path(), "cpma"),
            (base.as_path(), "cpma"),
            (home.as_path(), "baseq3"),
            (base.as_path(), "baseq3"),
        ],
        "directory search order matches ioq3"
    );

    // Case-insensitive directory & extension listing sorted by files::sort_file_list.
    assert_eq!(
        vfs.list_files("SCRIPTS\\", ".ARENA"),
        vec!["a.arena".to_string(), "B.arena".to_string()],
        "list_files merges, deduplicates, and sorts with path_cmp"
    );

    // homepath == basepath must not duplicate search paths or paks.
    let dedup = VirtualFs::startup(&base, Some(&base), "baseq3").expect("startup same home/base");
    assert_eq!(
        dedup.paks().len(),
        2,
        "identical basepath and homepath do not duplicate paks"
    );

    // Invalid gamedirs are rejected.
    for bad_dir in [".", "..", "a/b", "a\\b", "../evil"] {
        let res = VirtualFs::startup(&base, None, bad_dir);
        assert!(
            matches!(res, Err(VfsError::InvalidGameDir(_))),
            "startup must reject invalid gamedir {bad_dir:?}"
        );
    }
}

#[test]
fn pak_checksum_pure_checksum_and_id_pak_flags() {
    let tmp = TempDir::new("checksum").expect("create temp dir");
    let base = tmp.path().join("base");

    let file_a = b"alpha-contents";
    let file_b = b"beta-contents-12345";
    write_file_at(
        &base.join("baseq3/pak0.pk3"),
        &make_stored_pak(&[("empty_dir/", b""), ("a.bin", file_a), ("b.bin", file_b)]),
    );
    write_file_at(
        &base.join("baseq3/custom.pk3"),
        &make_stored_pak(&[("c.bin", b"custom")]),
    );

    let feed = 0x1234_5678_i32;
    let mut vfs = VirtualFs::startup_with_feed(&base, None, "baseq3", feed).expect("startup");
    let loaded_paks = vfs.paks();
    assert_eq!(loaded_paks.len(), 2, "two paks loaded");

    let pak0 = loaded_paks
        .iter()
        .find(|p| p.pak_basename == "pak0")
        .expect("pak0 present");
    let custom = loaded_paks
        .iter()
        .find(|p| p.pak_basename == "custom")
        .expect("custom present");

    assert!(pak0.is_id_pak, "baseq3/pak0 is an id pak");
    assert!(!custom.is_id_pak, "baseq3/custom is not an id pak");
    assert_eq!(pak0.num_files, 3, "num_files counts all zip entries");

    // Recompute expected ioq3 MD4 block checksum over non-empty entry CRCs.
    let mut header = Vec::new();
    header.extend_from_slice(&feed.to_le_bytes());
    header.extend_from_slice(&crc32_ieee(file_a).to_le_bytes());
    header.extend_from_slice(&crc32_ieee(file_b).to_le_bytes());
    let expected_ck = i32::from_ne_bytes(md4::block_checksum(&header[4..]).to_ne_bytes());
    let expected_pure = i32::from_ne_bytes(md4::block_checksum(&header).to_ne_bytes());

    assert_eq!(pak0.checksum, expected_ck, "regular checksum matches ioq3");
    assert_eq!(
        pak0.pure_checksum, expected_pure,
        "pure_checksum matches ioq3 with feed"
    );

    // Restart with a different feed keeps checksum identical but updates pure_checksum.
    let new_feed = -987_654_321_i32;
    vfs.restart(new_feed).expect("restart with new feed");
    assert_eq!(vfs.checksum_feed(), new_feed, "feed updated");
    let pak0_after = vfs
        .paks()
        .into_iter()
        .find(|p| p.pak_basename == "pak0")
        .expect("pak0 after restart");
    assert_eq!(
        pak0_after.checksum, expected_ck,
        "regular checksum invariant across feed change"
    );
    assert_ne!(
        pak0_after.pure_checksum, expected_pure,
        "pure_checksum changes with new feed"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end pure-server validation: loose rejection, pak whitelisting, reordering, and references"
)]
fn pure_server_enforcement_and_reference_tracking() {
    let tmp = TempDir::new("pure").expect("create temp dir");
    let base = tmp.path().join("base");

    write_file_at(
        &base.join("baseq3/pak0.pk3"),
        &make_stored_pak(&[
            ("maps/q3dm1.bsp", b"pak0-bsp"),
            ("vm/ui.qvm", b"pak0-ui"),
            ("scripts/gfx.shader", b"shader-text"),
        ]),
    );
    write_file_at(
        &base.join("baseq3/pak8.pk3"),
        &make_stored_pak(&[("vm/ui.qvm", b"pak8-ui"), ("vm/cgame.qvm", b"pak8-cgame")]),
    );
    write_file_at(
        &base.join("baseq3/z_unlisted.pk3"),
        &make_stored_pak(&[
            ("maps/cheat.bsp", b"unlisted-cheat"),
            ("vm/ui.qvm", b"cheat-ui"),
        ]),
    );
    // Loose files: one overrides a map, one is loose-only, one is a pure-exempt .cfg.
    write_file_at(&base.join("baseq3/maps/q3dm1.bsp"), b"loose-bsp-override");
    write_file_at(&base.join("baseq3/maps/loose_only.bsp"), b"loose-only");
    write_file_at(&base.join("baseq3/q3config.cfg"), b"seta cg_fov 100\n");

    let mut vfs = VirtualFs::startup_with_feed(&base, None, "baseq3", 0x002a).expect("startup");
    assert_eq!(vfs.pure_mode(), PureMode::Unpure, "starts unpure");
    assert_eq!(
        vfs.loaded_pak_names(),
        "z_unlisted pak8 pak0",
        "loaded pak names in descending order"
    );

    // In unpure mode, loose override and unlisted pak are readable.
    assert_eq!(
        vfs.read_file("maps/q3dm1.bsp").expect("unpure read loose"),
        Some(b"loose-bsp-override".to_vec()),
        "loose overrides pak when unpure"
    );
    assert_eq!(
        vfs.read_file("maps/cheat.bsp")
            .expect("unpure read unlisted"),
        Some(b"unlisted-cheat".to_vec()),
        "unlisted pak readable when unpure"
    );

    let pak0_ck = vfs
        .paks()
        .into_iter()
        .find(|p| p.pak_basename == "pak0")
        .expect("pak0")
        .checksum;
    let pak8_ck = vfs
        .paks()
        .into_iter()
        .find(|p| p.pak_basename == "pak8")
        .expect("pak8")
        .checksum;

    vfs.clear_pak_references(0);
    assert_eq!(
        vfs.referenced_pak_names(),
        "",
        "references cleared before pure check"
    );

    // Enable pure mode whitelisting only pak8 and pak0 (in that order).
    vfs.set_pure_server_paks(
        &[pak8_ck, pak0_ck],
        &["baseq3/pak8".to_string(), "baseq3/pak0".to_string()],
    );
    assert_eq!(vfs.pure_mode(), PureMode::Pure, "pure mode enabled");

    // Loose-only non-config file is rejected.
    assert_eq!(
        vfs.read_file("maps/loose_only.bsp")
            .expect("pure read loose_only"),
        None,
        "loose file hidden in pure mode"
    );
    assert!(
        matches!(
            vfs.fopen_read("maps/loose_only.bsp"),
            Err(VfsError::PureModeViolation(_))
        ),
        "fopen_read reports PureModeViolation for loose file"
    );

    // Unlisted pak is rejected.
    assert_eq!(
        vfs.read_file("maps/cheat.bsp").expect("pure read unlisted"),
        None,
        "unlisted pak hidden in pure mode"
    );
    assert!(
        matches!(
            vfs.fopen_read("maps/cheat.bsp"),
            Err(VfsError::PureModeViolation(_))
        ),
        "fopen_read reports PureModeViolation for unlisted pak"
    );

    // Loose .cfg remains accessible in pure mode (ioq3 exemption).
    assert_eq!(
        vfs.read_file("q3config.cfg").expect("pure read q3config"),
        Some(b"seta cg_fov 100\n".to_vec()),
        "q3config.cfg remains readable in pure mode"
    );

    // list_files in pure mode excludes loose files and unlisted paks.
    assert_eq!(
        vfs.list_files("maps", ".bsp"),
        vec!["q3dm1.bsp".to_string()],
        "pure list_files only includes whitelisted paks"
    );

    // Reading .shader does NOT mark pak0 referenced (matches ioq3 files.c).
    assert_eq!(
        vfs.read_file("scripts/gfx.shader")
            .expect("pure read shader"),
        Some(b"shader-text".to_vec()),
        "shader readable from whitelisted pak0"
    );
    assert_eq!(
        vfs.referenced_pak_names(),
        "",
        "shader read alone does not mark pak referenced"
    );

    // Loose override for maps/q3dm1.bsp is bypassed; whitelisted pak0 serves it and is marked referenced.
    assert_eq!(
        vfs.read_file("maps/q3dm1.bsp").expect("pure read q3dm1"),
        Some(b"pak0-bsp".to_vec()),
        "pure mode serves whitelisted pak0 instead of loose override"
    );
    // Unlisted z_unlisted.pk3 override for vm/ui.qvm is bypassed; whitelisted pak8 serves it.
    assert_eq!(
        vfs.read_file("vm/ui.qvm").expect("pure read ui.qvm"),
        Some(b"pak8-ui".to_vec()),
        "pure mode serves whitelisted pak8 over unlisted pak and pak0"
    );
    assert_eq!(
        vfs.read_file("vm/cgame.qvm").expect("pure read cgame.qvm"),
        Some(b"pak8-cgame".to_vec()),
        "pure mode serves cgame.qvm from pak8"
    );

    // Check referenced pak tracking and pure verification string.
    assert_eq!(
        vfs.referenced_pak_names(),
        "baseq3/pak8 baseq3/pak0",
        "referenced pak names in pure order"
    );
    assert_eq!(
        vfs.referenced_pak_checksums(),
        format!("{pak8_ck} {pak0_ck}"),
        "referenced pak checksums match"
    );
    let pak8_desc = vfs
        .paks()
        .into_iter()
        .find(|p| p.pak_basename == "pak8")
        .expect("pak8 desc");
    assert!(pak8_desc.referenced, "pak8 marked referenced");
    assert_eq!(
        pak8_desc.referenced_flags,
        FS_GENERAL_REF | FS_UI_REF | FS_CGAME_REF,
        "pak8 has general, ui, and cgame reference flags"
    );
    let pak0_desc = vfs
        .paks()
        .into_iter()
        .find(|p| p.pak_basename == "pak0")
        .expect("pak0 desc");
    let expected_xor = 0x002a_i32 ^ pak8_desc.pure_checksum ^ pak0_desc.pure_checksum ^ 0x0002_i32;
    assert_eq!(
        vfs.referenced_pak_pure_checksums(),
        format!(
            "{} {} @ {} {} {expected_xor}",
            pak8_desc.pure_checksum,
            pak8_desc.pure_checksum,
            pak8_desc.pure_checksum,
            pak0_desc.pure_checksum
        ),
        "referenced_pak_pure_checksums matches ioq3 cgame ui @ refs xor protocol"
    );

    // Reordering: server specifying [pak0, pak8] makes pak0 beat pak8!
    vfs.set_pure_server_paks(
        &[pak0_ck, pak8_ck],
        &["baseq3/pak0".to_string(), "baseq3/pak8".to_string()],
    );
    assert_eq!(
        vfs.read_file("vm/ui.qvm").expect("reordered pure ui.qvm"),
        Some(b"pak0-ui".to_vec()),
        "server pure order puts pak0 ahead of pak8"
    );

    // Returning to unpure restores original order (loose / z_unlisted / pak8 / pak0).
    vfs.set_pure_server_paks(&[], &[]);
    assert_eq!(vfs.pure_mode(), PureMode::Unpure, "returned to unpure");
    assert_eq!(
        vfs.loaded_pak_names(),
        "z_unlisted pak8 pak0",
        "original pak search order restored"
    );
    assert_eq!(
        vfs.read_file("maps/q3dm1.bsp")
            .expect("restored loose read"),
        Some(b"loose-bsp-override".to_vec()),
        "loose override active again after leaving pure mode"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers handle pool 1..=64, write/append/read/seek/ftell/length, pak streams, and traversal rejection"
)]
fn file_handle_pool_streaming_io_and_traversal_rejection() {
    let tmp = TempDir::new("handles").expect("create temp dir");
    let base = tmp.path().join("base");
    let home = tmp.path().join("home");
    fs::create_dir_all(base.join("baseq3")).expect("create baseq3");

    let deflate_payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-deflated-stream!";
    write_file_at(
        &base.join("baseq3/pak0.pk3"),
        &build_zip(&[("stream/compressed.bin", deflate_payload, ZipMethod::Deflate)]),
    );

    let mut vfs = VirtualFs::startup(&base, Some(&home), "mymod").expect("startup mymod");

    // 1. fopen_write -> write -> fclose -> fopen_read -> seek (Set/Cur/End) -> read -> fclose.
    let wh = vfs
        .fopen_write("saves/hello.dat")
        .expect("fopen_write saves/hello.dat");
    assert_eq!(wh, FileHandle(1), "first allocated handle is 1");
    assert_eq!(vfs.open_handle_count(), 1, "one handle open");
    assert_eq!(
        vfs.write(wh, b"Hello, Quake3!").expect("write"),
        14,
        "wrote 14 bytes"
    );
    assert_eq!(vfs.ftell(wh).expect("ftell write"), 14, "cursor at 14");
    assert_eq!(
        vfs.file_length(wh).expect("len write"),
        14,
        "file length is 14"
    );
    assert!(
        matches!(vfs.read(wh, &mut [0; 4]), Err(VfsError::NotReadable(_))),
        "cannot read write-only handle"
    );
    vfs.fclose(wh).expect("fclose write handle");
    assert_eq!(vfs.open_handle_count(), 0, "handle closed");

    // Verify file was confined under homepath/mymod and NOT basepath.
    assert!(
        home.join("mymod/saves/hello.dat").is_file(),
        "written under homepath/gamedir"
    );
    assert!(
        !base.join("mymod/saves/hello.dat").exists(),
        "not written under basepath"
    );

    // Append via FsMode::Append and FsMode::AppendSync.
    let ah = vfs
        .fopen_by_mode("saves/hello.dat", FsMode::Append)
        .expect("fopen append");
    assert_eq!(
        vfs.write(ah, b" [appended]").expect("append"),
        11,
        "appended"
    );
    vfs.fclose(ah).expect("fclose append");

    let ash = vfs
        .fopen_by_mode("saves/hello.dat", FsMode::AppendSync)
        .expect("fopen append sync");
    assert_eq!(vfs.write(ash, b"!").expect("append sync"), 1, "append sync");
    vfs.fclose(ash).expect("fclose append sync");

    // Open for reading and exercise Set, Cur, End seeking and ftell.
    let rh = vfs
        .fopen_read("saves/hello.dat")
        .expect("fopen_read saves/hello.dat");
    assert_eq!(
        vfs.file_length(rh).expect("read file_length"),
        26,
        "total length 26"
    );
    assert!(
        matches!(vfs.write(rh, b"nope"), Err(VfsError::NotWritable(_))),
        "cannot write read-only handle"
    );

    assert_eq!(
        vfs.seek(rh, 7, FsOrigin::Set).expect("seek Set 7"),
        7,
        "seek Set to 7"
    );
    assert_eq!(vfs.ftell(rh).expect("ftell 7"), 7, "ftell matches 7");
    let mut chunk = [0_u8; 6];
    assert_eq!(vfs.read(rh, &mut chunk).expect("read 6"), 6, "read 6 bytes");
    assert_eq!(&chunk, b"Quake3", "read slice matches");

    assert_eq!(
        vfs.seek(rh, -6, FsOrigin::Cur).expect("seek Cur -6"),
        7,
        "seek Cur backward"
    );
    assert_eq!(
        vfs.seek(rh, 2, FsOrigin::Cur).expect("seek Cur +2"),
        9,
        "seek Cur forward"
    );
    let mut cur_buf = [0_u8; 4];
    assert_eq!(
        vfs.read(rh, &mut cur_buf).expect("read after Cur"),
        4,
        "read 4 bytes"
    );
    assert_eq!(&cur_buf, b"ake3", "slice after Cur seek");

    assert_eq!(
        vfs.seek(rh, -11, FsOrigin::End).expect("seek End -11"),
        15,
        "seek End -11"
    );
    let mut tail = vec![0_u8; 32];
    let n = vfs.read(rh, &mut tail).expect("read to EOF");
    assert_eq!(&tail[..n], b"[appended]!", "tail bytes match");
    assert_eq!(vfs.read(rh, &mut tail).expect("read at EOF"), 0, "EOF is 0");
    assert!(
        matches!(
            vfs.seek(rh, -1, FsOrigin::Set),
            Err(VfsError::InvalidSeek { .. })
        ),
        "negative FsOrigin::Set rejected"
    );
    vfs.fclose(rh).expect("fclose read handle");

    // 2. Streaming read & seek on a Deflate-compressed .pk3 entry.
    let zh = vfs
        .fopen_read("stream/compressed.bin")
        .expect("fopen_read from deflate pk3");
    assert_eq!(
        vfs.file_length(zh).expect("pak entry len"),
        u64::try_from(deflate_payload.len()).expect("len u64"),
        "pak entry length matches uncompressed size"
    );
    assert_eq!(
        vfs.seek(zh, 10, FsOrigin::Set).expect("pak seek Set"),
        10,
        "pak seek Set 10"
    );
    let mut pak_chunk = [0_u8; 6];
    assert_eq!(
        vfs.read(zh, &mut pak_chunk).expect("pak read"),
        6,
        "pak read 6 bytes"
    );
    assert_eq!(&pak_chunk, b"ABCDEF", "pak read matches");
    assert_eq!(
        vfs.seek(zh, -7, FsOrigin::End).expect("pak seek End"),
        u64::try_from(deflate_payload.len() - 7).expect("end pos"),
        "pak seek End -7"
    );
    let mut pak_tail = [0_u8; 7];
    assert_eq!(
        vfs.read(zh, &mut pak_tail).expect("pak tail read"),
        7,
        "pak tail read 7"
    );
    assert_eq!(&pak_tail, b"stream!", "pak tail matches");
    vfs.fclose(zh).expect("fclose pak handle");

    // 3. Exhaust entire handle pool (1..=MAX_FILE_HANDLES = 1..=64) and verify reuse.
    let mut handles = Vec::with_capacity(MAX_FILE_HANDLES);
    let mut raw_ids = HashSet::new();
    for _ in 0..MAX_FILE_HANDLES {
        let h = vfs
            .fopen_read("saves/hello.dat")
            .expect("open within 64-handle limit");
        assert!(h.is_in_range(), "handle {} in 1..=64", h.raw());
        assert!(raw_ids.insert(h.raw()), "handle IDs are unique");
        handles.push(h);
    }
    assert_eq!(
        vfs.open_handle_count(),
        MAX_FILE_HANDLES,
        "all 64 slots occupied"
    );
    assert!(
        matches!(
            vfs.fopen_read("saves/hello.dat"),
            Err(VfsError::TooManyOpenFiles)
        ),
        "65th open fails with TooManyOpenFiles"
    );

    let freed = handles.remove(17);
    vfs.fclose(freed).expect("close handle 18");
    let reused = vfs
        .fopen_read("saves/hello.dat")
        .expect("reallocate freed slot");
    assert_eq!(reused, freed, "reuses lowest free handle slot");
    handles.push(reused);
    for h in handles {
        vfs.fclose(h).expect("cleanup open handle");
    }
    assert_eq!(vfs.open_handle_count(), 0, "all handles closed");

    // Invalid handles rejected.
    for bad in [FileHandle(0), FileHandle(-1), FileHandle(65), FileHandle(1)] {
        assert!(
            matches!(vfs.fclose(bad), Err(VfsError::InvalidHandle(_))),
            "fclose rejects invalid/closed handle {bad:?}"
        );
    }

    // 4. Directory traversal & unsafe path rejection on read and write.
    let escape_name = format!("ioq3_vfs_escape_{}.txt", std::process::id());
    let bad_paths = [
        format!("../{escape_name}"),
        format!("..\\{escape_name}"),
        format!("nested/../../{escape_name}"),
        "..".to_string(),
        "/etc/passwd".to_string(),
        "C:/evil.txt".to_string(),
        "a:b".to_string(),
        String::new(),
        ".".to_string(),
    ];
    for bad in &bad_paths {
        assert!(
            vfs.fopen_write(bad).is_err(),
            "fopen_write must reject {bad:?}"
        );
        assert!(
            vfs.fopen_append(bad).is_err(),
            "fopen_append must reject {bad:?}"
        );
        assert!(
            vfs.fopen_read(bad).is_err(),
            "fopen_read must reject {bad:?}"
        );
        assert!(vfs.read_file(bad).is_err(), "read_file must reject {bad:?}");
    }
    assert!(
        !home.join(&escape_name).exists(),
        "traversal must never create files outside gamedir"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "single real-asset test verifies pak0..pak8 order, pure override, reference tracking, and map list"
)]
fn real_q3a_assets_startup_precedence_pure_and_map_listing() {
    let base = Path::new(REAL_Q3A_DIR);
    if !base.join("baseq3/pak0.pk3").is_file() {
        return;
    }

    let mut vfs = VirtualFs::startup(base, None, "baseq3").expect("startup on real Q3A install");
    let paks = vfs.paks();
    assert!(
        paks.len() >= 9,
        "expected at least 9 id paks, got {}",
        paks.len()
    );

    // Verify pak0..pak8 are all loaded, marked is_id_pak, have non-zero checksums
    // (with official 1.32 point-release pak1..pak8 matching ioq3 pak_checksums[1..9]),
    // and appear in reverse precedence order (pak8 before pak7 ... before pak0).
    let mut prev_pos: Option<usize> = None;
    for idx in (0..9_usize).rev() {
        let expected_name = format!("pak{idx}");
        let pos = paks
            .iter()
            .position(|p| p.pak_basename == expected_name)
            .expect("id pak loaded");
        let desc = paks[pos];
        assert!(desc.is_id_pak, "{expected_name} marked is_id_pak");
        assert_ne!(desc.checksum, 0, "{expected_name} checksum is non-zero");
        if idx >= 1 {
            let expected_ck = i32::from_ne_bytes(OFFICIAL_PAK_CHECKSUMS[idx].to_ne_bytes());
            assert_eq!(
                desc.checksum, expected_ck,
                "{expected_name} checksum matches official ioq3 pak_checksums[{idx}]"
            );
        }
        if let Some(prev) = prev_pos {
            assert!(
                prev < pos,
                "pak{} (index {prev}) must precede {expected_name} (index {pos})",
                idx + 1
            );
        }
        prev_pos = Some(pos);
    }

    // Verify pak8.pk3 overrides pak0.pk3 for vm/ui.qvm and marks pak8.pk3 as referenced
    // in pure mode (bypassing any loose baseq3/vm/ui.qvm or custom server paks on disk).
    let official_paks: Vec<_> = paks
        .iter()
        .filter(|p| {
            p.pak_basename.len() == 4
                && p.pak_basename.starts_with("pak")
                && p.pak_basename
                    .as_bytes()
                    .get(3)
                    .is_some_and(u8::is_ascii_digit)
        })
        .collect();
    let pak_checksums: Vec<i32> = official_paks.iter().map(|p| p.checksum).collect();
    let pak_names: Vec<String> = official_paks
        .iter()
        .map(|p| format!("{}/{}", p.pak_gamedir, p.pak_basename))
        .collect();
    let pak8_ck = paks
        .iter()
        .find(|p| p.pak_basename == "pak8")
        .expect("pak8 present")
        .checksum;

    vfs.set_pure_server_paks(&pak_checksums, &pak_names);
    let ui_qvm = vfs
        .read_file("vm/ui.qvm")
        .expect("read vm/ui.qvm in pure mode")
        .expect("vm/ui.qvm found in pak8.pk3");
    assert_eq!(
        ui_qvm.len(),
        278_308,
        "vm/ui.qvm served from pak8.pk3 (278308 bytes), overriding pak0.pk3 (259960 bytes)"
    );
    assert_eq!(
        vfs.referenced_pak_names(),
        "baseq3/pak8",
        "reading vm/ui.qvm marks baseq3/pak8 as referenced"
    );
    assert_eq!(
        vfs.referenced_pak_checksums(),
        pak8_ck.to_string(),
        "referenced_pak_checksums reports pak8 checksum"
    );

    // Return to unpure mode and verify list_files("maps", ".bsp") returns all real Q3A maps.
    vfs.set_pure_server_paks(&[], &[]);
    let maps = vfs.list_files("maps", ".bsp");
    assert!(
        maps.len() >= 35,
        "expected all real Q3A maps (>= 35), got {}",
        maps.len()
    );
    for expected_map in [
        "q3dm0.bsp",
        "q3dm1.bsp",
        "q3dm17.bsp",
        "q3tourney4.bsp",
        "q3ctf1.bsp",
        "pro-q3dm6.bsp",
    ] {
        assert!(
            maps.iter().any(|m| m == expected_map),
            "expected {expected_map} in real Q3A map list"
        );
    }

    // Verify list is deduplicated and sorted matching files::sort_file_list.
    let mut seen = HashSet::new();
    assert!(
        maps.iter().all(|m| seen.insert(m.to_ascii_lowercase())),
        "map list contains no duplicates"
    );
    let mut expected_sorted: Vec<Vec<u8>> = maps.iter().cloned().map(String::into_bytes).collect();
    files::sort_file_list(&mut expected_sorted);
    let expected_sorted: Vec<String> = expected_sorted
        .into_iter()
        .map(|b| String::from_utf8(b).expect("utf8"))
        .collect();
    assert_eq!(
        maps, expected_sorted,
        "map list matches files::sort_file_list"
    );
}
