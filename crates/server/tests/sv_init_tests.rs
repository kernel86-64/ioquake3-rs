//! Unit and integration tests for `ioq3_server::sv_init`.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ioq3_qcommon::cvar::CVAR_SERVERINFO;
use ioq3_qcommon::md4;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_qcommon::vm::{
    OP_ADD, OP_ARG, OP_CALL, OP_CONST, OP_ENTER, OP_EQ, OP_LEAVE, OP_LOAD4, OP_LOCAL, OP_POP,
    OP_STORE4, VM_MAGIC,
};
use ioq3_server::sv_game::{GameExport, GameImport, SHARED_ENTITY_SIZE};
use ioq3_server::sv_init::{
    BIG_CONFIGSTRING_CHUNK_SIZE, CS_GAME_VERSION, CS_ITEMS, CS_LEVEL_START_TIME, CS_MODELS,
    CS_PLAYERS, CS_SERVERINFO, CS_SOUNDS, CS_SYSTEMINFO, InfoStringKind, MAX_CONFIGSTRINGS,
    MAX_STRING_CHARS, SV_FRAMERATE_DEFAULT, SV_WARMUP_FRAME_MSEC, SV_WARMUP_FRAMES,
    ServerInitError, ServerLifecycleState, SpawnedServer, SvConfigStrings,
    format_configstring_commands, format_info_string,
};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

// ============================================================================
// Test helpers: synthetic PK3, minimal IBSP v46, and synthetic QVM assembler
// ============================================================================

fn temp_test_dir(tag: &str) -> std::io::Result<PathBuf> {
    let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("ioq3_sv_init_{tag}_{}_{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn make_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let data_len = u32::try_from(data.len()).unwrap_or(0);
        let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);
        let local_offset = u32::try_from(out.len()).unwrap_or(0);

        push_u32(&mut out, 0x0403_4b50);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, 0);
        push_u32(&mut out, data_len);
        push_u32(&mut out, data_len);
        push_u16(&mut out, name_len);
        push_u16(&mut out, 0);
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        push_u32(&mut central, 0x0201_4b50);
        push_u16(&mut central, 20);
        push_u16(&mut central, 20);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, 0);
        push_u32(&mut central, data_len);
        push_u32(&mut central, data_len);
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

fn make_minimal_ibsp() -> Vec<u8> {
    const HEADER_LUMPS: usize = 17;
    const HEADER_SIZE: usize = 8 + HEADER_LUMPS * 8;

    let entities = b"{\n\"classname\" \"worldspawn\"\n\"message\" \"Synthetic Arena\"\n}\n\0";

    let mut shader = vec![0_u8; 72];
    shader[..14].copy_from_slice(b"textures/stone");

    let mut plane = Vec::new();
    push_f32(&mut plane, 1.0);
    push_f32(&mut plane, 0.0);
    push_f32(&mut plane, 0.0);
    push_f32(&mut plane, 0.0);

    let mut node = Vec::new();
    push_i32(&mut node, 0); // planeNum
    push_i32(&mut node, -1); // child[0] -> leaf 0
    push_i32(&mut node, -2); // child[1] -> leaf 1
    for v in [-512_i32, -512, -512, 512, 512, 512] {
        push_i32(&mut node, v);
    }

    let mut leafs = Vec::new();
    for (min_x, max_x) in [(0_i32, 512_i32), (-512_i32, 0_i32)] {
        push_i32(&mut leafs, 0); // cluster
        push_i32(&mut leafs, 0); // area
        for v in [min_x, -512, -512, max_x, 512, 512] {
            push_i32(&mut leafs, v);
        }
        push_i32(&mut leafs, 0); // firstLeafSurface
        push_i32(&mut leafs, 0); // numLeafSurfaces
        push_i32(&mut leafs, 0); // firstLeafBrush
        push_i32(&mut leafs, 0); // numLeafBrushes
    }

    let mut model = Vec::new();
    for v in [-512.0_f32, -512.0, -512.0, 512.0, 512.0, 512.0] {
        push_f32(&mut model, v);
    }
    for _ in 0..4 {
        push_i32(&mut model, 0);
    }

    let mut vis = Vec::new();
    push_i32(&mut vis, 1); // numClusters
    push_i32(&mut vis, 1); // clusterBytes
    vis.push(0x01);

    let mut lump_payloads: [Vec<u8>; HEADER_LUMPS] = std::array::from_fn(|_| Vec::new());
    lump_payloads[0] = entities.to_vec(); // LUMP_ENTITIES
    lump_payloads[1] = shader; // LUMP_SHADERS
    lump_payloads[2] = plane; // LUMP_PLANES
    lump_payloads[3] = node; // LUMP_NODES
    lump_payloads[4] = leafs; // LUMP_LEAFS
    lump_payloads[7] = model; // LUMP_MODELS
    lump_payloads[16] = vis; // LUMP_VISIBILITY

    let mut out = Vec::new();
    push_u32(&mut out, 0x5053_4249); // "IBSP"
    push_i32(&mut out, 46); // BSP version

    let mut cursor = HEADER_SIZE;
    for payload in &lump_payloads {
        let len = payload.len();
        let offset = if len == 0 { 0 } else { cursor };
        push_i32(&mut out, i32::try_from(offset).unwrap_or(0));
        push_i32(&mut out, i32::try_from(len).unwrap_or(0));
        cursor += len;
    }
    for payload in &lump_payloads {
        out.extend_from_slice(payload);
    }
    out
}

struct QvmAsm {
    code: Vec<u8>,
    instructions: i32,
}

impl QvmAsm {
    fn new() -> Self {
        Self {
            code: Vec::new(),
            instructions: 0,
        }
    }

    fn emit0(&mut self, op: i32) {
        self.code.push(u8::try_from(op).unwrap_or(0));
        self.instructions += 1;
    }

    fn emit1(&mut self, op: i32, arg: u8) {
        self.code.push(u8::try_from(op).unwrap_or(0));
        self.code.push(arg);
        self.instructions += 1;
    }

    fn emit4(&mut self, op: i32, arg: i32) {
        self.code.push(u8::try_from(op).unwrap_or(0));
        self.code.extend_from_slice(&arg.to_le_bytes());
        self.instructions += 1;
    }

    fn syscall(&mut self, import: GameImport, args: &[i32]) {
        for (idx, &val) in args.iter().enumerate() {
            self.emit4(OP_CONST, val);
            let stack_off = u8::try_from(8 + idx * 4).unwrap_or(0);
            self.emit1(OP_ARG, stack_off);
        }
        self.emit4(OP_CONST, -1 - import.to_i32());
        self.emit0(OP_CALL);
    }

    fn finish(self, data_bytes: &[u8], bss_size: i32) -> Vec<u8> {
        let header_len = 32_i32;
        let code_len = i32::try_from(self.code.len()).unwrap_or(0);
        let padded_data_len = (data_bytes.len() + 3) & !3;
        let mut padded_data = vec![0_u8; padded_data_len];
        padded_data[..data_bytes.len()].copy_from_slice(data_bytes);
        let data_len = i32::try_from(padded_data.len()).unwrap_or(0);

        let mut out = Vec::new();
        out.extend_from_slice(&VM_MAGIC.to_le_bytes());
        out.extend_from_slice(&self.instructions.to_le_bytes());
        out.extend_from_slice(&header_len.to_le_bytes());
        out.extend_from_slice(&code_len.to_le_bytes());
        out.extend_from_slice(&(header_len + code_len).to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&0_i32.to_le_bytes());
        out.extend_from_slice(&bss_size.to_le_bytes());
        out.extend_from_slice(&self.code);
        out.extend_from_slice(&padded_data);
        out
    }
}

fn put_cstr(buf: &mut [u8], offset: usize, text: &str) {
    let bytes = text.as_bytes();
    buf[offset..offset + bytes.len()].copy_from_slice(bytes);
    buf[offset + bytes.len()] = 0;
}

fn put_i32(buf: &mut [u8], offset: usize, value: i32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_f32(buf: &mut [u8], offset: usize, value: f32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn get_i32(buf: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

/// Build a synthetic `qagame` QVM that implements `GAME_INIT`, `GAME_RUN_FRAME`,
/// and `GAME_SHUTDOWN`:
/// - `GAME_INIT`: registers `gamename = "synthq3"` (`CVAR_SERVERINFO`), sets
///   `CS_ITEMS` to `"0110"`, locates a 4-entity table at `0x1000` (stride 516),
///   and links entity 2 (`eType = 2`, `modelindex = 5`, `origin = [16, 0, 0]`).
/// - `GAME_RUN_FRAME`: increments a frame counter at `0x0400` and stores the
///   latest `levelTime` at `0x0404`.
/// - `GAME_SHUTDOWN`: prints `"==== ShutdownGame ====\n"`.
fn make_synthetic_game_qvm() -> Vec<u8> {
    let ent_base = 0x1000_usize;
    let ent2 = ent_base + 2 * SHARED_ENTITY_SIZE;
    let mut data = vec![0_u8; ent_base + 4 * SHARED_ENTITY_SIZE];

    put_cstr(&mut data, 0x0100, "gamename");
    put_cstr(&mut data, 0x0120, "synthq3");
    put_cstr(&mut data, 0x0140, "0110");
    put_cstr(&mut data, 0x0160, "==== ShutdownGame ====\n");

    // Pre-populate sharedEntity_t[2] before G_LINK_ENTITY:
    //   offset 0: s.number = 2
    //   offset 4: s.eType = 2 (ET_ITEM)
    //   offset 160: s.modelindex = 5
    //   offset 436: r.mins = [-15, -15, -15]
    //   offset 448: r.maxs = [15, 15, 15]
    //   offset 460: r.contents = 1 (CONTENTS_SOLID)
    //   offset 488: r.currentOrigin = [16, 0, 0]
    put_i32(&mut data, ent2, 2);
    put_i32(&mut data, ent2 + 4, 2);
    put_i32(&mut data, ent2 + 160, 5);
    put_f32(&mut data, ent2 + 436, -15.0);
    put_f32(&mut data, ent2 + 440, -15.0);
    put_f32(&mut data, ent2 + 444, -15.0);
    put_f32(&mut data, ent2 + 448, 15.0);
    put_f32(&mut data, ent2 + 452, 15.0);
    put_f32(&mut data, ent2 + 456, 15.0);
    put_i32(&mut data, ent2 + 460, 1);
    put_f32(&mut data, ent2 + 488, 16.0);

    // First compute instruction offsets by assembling the three handlers cleanly.
    // We patch branch target instruction indices in a two-pass assembly.
    let assemble = |lbl_run_frame: i32, lbl_shutdown: i32, lbl_done: i32| {
        let mut asm = QvmAsm::new();
        asm.emit4(OP_ENTER, 64);

        // if (cmd == GAME_RUN_FRAME) goto lbl_run_frame
        asm.emit4(OP_LOCAL, 64 + 8);
        asm.emit0(OP_LOAD4);
        asm.emit4(OP_CONST, GameExport::GameRunFrame.to_i32());
        asm.emit4(OP_EQ, lbl_run_frame);

        // if (cmd == GAME_SHUTDOWN) goto lbl_shutdown
        asm.emit4(OP_LOCAL, 64 + 8);
        asm.emit0(OP_LOAD4);
        asm.emit4(OP_CONST, GameExport::GameShutdown.to_i32());
        asm.emit4(OP_EQ, lbl_shutdown);

        // GAME_INIT path:
        asm.syscall(
            GameImport::GCvarRegister,
            &[0x0200, 0x0100, 0x0120, CVAR_SERVERINFO],
        );
        asm.emit0(OP_POP);
        asm.syscall(
            GameImport::GSetConfigstring,
            &[i32::try_from(CS_ITEMS).unwrap_or(27), 0x0140],
        );
        asm.emit0(OP_POP);
        asm.syscall(
            GameImport::GLocateGameData,
            &[
                i32::try_from(ent_base).unwrap_or(0),
                4,
                i32::try_from(SHARED_ENTITY_SIZE).unwrap_or(516),
                0x0800,
                512,
            ],
        );
        asm.emit0(OP_POP);
        asm.syscall(GameImport::GLinkEntity, &[i32::try_from(ent2).unwrap_or(0)]);
        asm.emit0(OP_POP);
        asm.emit4(OP_CONST, 0);
        asm.emit4(OP_LEAVE, 64);

        // lbl_run_frame:
        let run_frame_ip = asm.instructions;
        asm.emit4(OP_CONST, 0x0400);
        asm.emit4(OP_CONST, 0x0400);
        asm.emit0(OP_LOAD4);
        asm.emit4(OP_CONST, 1);
        asm.emit0(OP_ADD);
        asm.emit0(OP_STORE4);

        asm.emit4(OP_CONST, 0x0404);
        asm.emit4(OP_LOCAL, 64 + 12);
        asm.emit0(OP_LOAD4);
        asm.emit0(OP_STORE4);

        asm.emit4(OP_CONST, 0);
        asm.emit4(OP_LEAVE, 64);

        // lbl_shutdown:
        let shutdown_ip = asm.instructions;
        asm.syscall(GameImport::GPrint, &[0x0160]);
        asm.emit0(OP_POP);
        asm.emit4(OP_CONST, 0);
        asm.emit4(OP_LEAVE, 64);

        // lbl_done:
        let done_ip = asm.instructions;
        let _ = lbl_done;
        asm.emit4(OP_CONST, 0);
        asm.emit4(OP_LEAVE, 64);

        (asm, run_frame_ip, shutdown_ip, done_ip)
    };

    let (_, run_ip, shut_ip, done_ip) = assemble(0, 0, 0);
    let (asm, _, _, _) = assemble(run_ip, shut_ip, done_ip);
    asm.finish(&data, 0x4000)
}

fn make_error_game_qvm() -> Vec<u8> {
    let mut data = vec![0_u8; 0x200];
    put_cstr(&mut data, 0x0100, "fatal init failure");
    let mut asm = QvmAsm::new();
    asm.emit4(OP_ENTER, 32);
    asm.syscall(GameImport::GError, &[0x0100]);
    asm.emit0(OP_POP);
    asm.emit4(OP_CONST, 0);
    asm.emit4(OP_LEAVE, 32);
    asm.finish(&data, 0x2000)
}

fn info_get(info: &str, key: &str) -> String {
    match info_value_for_key(info.as_bytes(), key.as_bytes()) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    }
}

fn extract_quoted_payload(cmd: &str) -> &str {
    let Some(first) = cmd.find('"') else {
        return "";
    };
    let Some(last) = cmd.rfind('"') else {
        return "";
    };
    if last <= first {
        return "";
    }
    &cmd[first + 1..last]
}

fn assert_baselines_consistent(server: &SpawnedServer) {
    assert_eq!(
        server.baselines.len(),
        1024,
        "baselines table has 1024 slots"
    );
    let baseline_count = server.populated_baseline_count();
    assert!(
        baseline_count > 0,
        "real q3dm1 + qagame.qvm must populate non-zero entity baselines, got {baseline_count}"
    );
    for (idx, baseline) in server.baselines.iter().enumerate() {
        if baseline.number != 0 {
            assert_eq!(
                usize::try_from(baseline.number).ok(),
                Some(idx),
                "populated baseline[{idx}].number must equal slot index"
            );
            assert_eq!(
                &server.world.entities[idx].baseline, baseline,
                "world.entities[{idx}].baseline must match baselines[{idx}]"
            );
        }
    }
}

// ============================================================================
// 1. Constants, SvConfigStrings CRUD, change detection, and bcs chunking
// ============================================================================

#[test]
fn constants_and_lifecycle_defaults_match_ioq3() {
    assert_eq!(MAX_CONFIGSTRINGS, 1024, "MAX_CONFIGSTRINGS");
    assert_eq!(MAX_STRING_CHARS, 1024, "MAX_STRING_CHARS");
    assert_eq!(
        BIG_CONFIGSTRING_CHUNK_SIZE, 1000,
        "BIG_CONFIGSTRING_CHUNK_SIZE = MAX_STRING_CHARS - 24"
    );
    assert_eq!(CS_SERVERINFO, 0, "CS_SERVERINFO");
    assert_eq!(CS_SYSTEMINFO, 1, "CS_SYSTEMINFO");
    assert_eq!(CS_ITEMS, 27, "CS_ITEMS");
    assert_eq!(CS_MODELS, 32, "CS_MODELS");
    assert_eq!(CS_SOUNDS, 288, "CS_SOUNDS");
    assert_eq!(CS_PLAYERS, 544, "CS_PLAYERS");
    assert_eq!(SV_FRAMERATE_DEFAULT, 20, "SV_FRAMERATE_DEFAULT");
    assert_eq!(SV_WARMUP_FRAMES, 3, "SV_WARMUP_FRAMES");
    assert_eq!(SV_WARMUP_FRAME_MSEC, 100, "SV_WARMUP_FRAME_MSEC");
    assert_eq!(
        ServerLifecycleState::default(),
        ServerLifecycleState::Dead,
        "default lifecycle state must be Dead"
    );
}

#[test]
fn configstrings_crud_change_detection_and_clear() {
    let mut cs = SvConfigStrings::new();
    assert_eq!(
        cs.as_slice().len(),
        MAX_CONFIGSTRINGS,
        "table always holds MAX_CONFIGSTRINGS slots"
    );
    assert_eq!(cs.populated_count(), 0, "fresh table has 0 non-empty slots");
    assert!(
        cs.non_empty_entries().is_empty(),
        "fresh table yields no non-empty entries"
    );
    assert_eq!(cs.get(CS_SERVERINFO), Some(""), "slot 0 starts empty");
    assert_eq!(
        cs.get(MAX_CONFIGSTRINGS),
        None,
        "out-of-range get returns None"
    );

    // Setting an empty slot to "" is not a change.
    assert!(
        !cs.set(CS_SERVERINFO, "").expect("valid index 0"),
        "setting empty to empty must report unchanged"
    );

    // First write reports changed; identical write reports unchanged.
    assert!(
        cs.set(CS_SERVERINFO, "\\mapname\\q3dm1")
            .expect("set serverinfo"),
        "initial set must report changed"
    );
    assert!(
        !cs.set(CS_SERVERINFO, "\\mapname\\q3dm1")
            .expect("repeat serverinfo"),
        "identical set must report unchanged"
    );
    assert!(
        cs.set(CS_ITEMS, "01101").expect("set items"),
        "setting CS_ITEMS reports changed"
    );
    assert!(
        cs.set(CS_MODELS, "models/weapons2/rocketl/rocketl.md3")
            .expect("set model"),
        "setting CS_MODELS reports changed"
    );

    assert_eq!(cs.populated_count(), 3, "three slots populated");
    assert_eq!(
        cs.non_empty_entries(),
        vec![
            (CS_SERVERINFO, "\\mapname\\q3dm1"),
            (CS_ITEMS, "01101"),
            (CS_MODELS, "models/weapons2/rocketl/rocketl.md3"),
        ],
        "non_empty_entries must be sorted by slot index"
    );

    // Out-of-bounds set must fail with InvalidConfigStringIndex.
    let err = cs
        .set(MAX_CONFIGSTRINGS, "overflow")
        .expect_err("index 1024 must fail");
    assert!(
        matches!(
            err,
            ServerInitError::InvalidConfigStringIndex {
                index: MAX_CONFIGSTRINGS
            }
        ),
        "expected InvalidConfigStringIndex, got {err:?}"
    );
    assert!(
        err.to_string().contains("1024"),
        "Display should include bad index"
    );

    cs.clear();
    assert_eq!(cs.populated_count(), 0, "clear resets all slots");
    assert_eq!(cs.get(CS_ITEMS), Some(""), "cleared slot reads as empty");
}

#[test]
fn big_configstring_chunking_matches_sv_send_configstring() {
    let mut cs = SvConfigStrings::new();

    // Short string (< 1000 bytes) emits a single `cs` command.
    let short_999 = "a".repeat(999);
    let _ = cs.set(CS_MODELS, &short_999).expect("set 999-byte value");
    let cmds_short = cs.big_configstring(CS_MODELS);
    assert_eq!(cmds_short.len(), 1, "999 bytes fits in single cs command");
    assert!(
        cmds_short[0].starts_with("cs 32 \""),
        "short command must start with `cs 32`"
    );
    assert!(
        cmds_short[0].ends_with("\"\n"),
        "command must end with quote + newline"
    );
    assert_eq!(
        extract_quoted_payload(&cmds_short[0]),
        short_999,
        "short cs payload round-trips"
    );

    // Exact 1000 bytes triggers bcs0 (999) + bcs2 (1).
    let exact_1000 = "b".repeat(1000);
    let _ = cs.set(CS_SYSTEMINFO, &exact_1000).expect("set 1000 bytes");
    let cmds_1000 = cs.big_configstring(CS_SYSTEMINFO);
    assert_eq!(cmds_1000.len(), 2, "1000 bytes splits into bcs0 + bcs2");
    assert!(cmds_1000[0].starts_with("bcs0 1 \""), "first chunk is bcs0");
    assert!(cmds_1000[1].starts_with("bcs2 1 \""), "final chunk is bcs2");
    assert_eq!(
        extract_quoted_payload(&cmds_1000[0]).len(),
        999,
        "bcs0 carries maxChunkSize - 1 = 999 bytes"
    );
    assert_eq!(
        extract_quoted_payload(&cmds_1000[1]).len(),
        1,
        "bcs2 carries remaining 1 byte"
    );

    // 1998 bytes triggers bcs0 (999) + bcs2 (999); 1999 bytes adds a bcs1 middle chunk.
    let len_1998 = "c".repeat(1998);
    let cmds_1998 = format_configstring_commands(CS_PLAYERS, &len_1998);
    assert_eq!(cmds_1998.len(), 2, "1998 bytes splits into bcs0 + bcs2");
    assert!(cmds_1998[0].starts_with("bcs0 544 \""), "chunk 0 is bcs0");
    assert!(cmds_1998[1].starts_with("bcs2 544 \""), "chunk 1 is bcs2");

    let len_1999 = "d".repeat(1999);
    let cmds_1999 = format_configstring_commands(CS_PLAYERS, &len_1999);
    assert_eq!(
        cmds_1999.len(),
        3,
        "1999 bytes splits into bcs0 + bcs1 + bcs2"
    );
    assert!(cmds_1999[0].starts_with("bcs0 544 \""), "chunk 0 is bcs0");
    assert!(cmds_1999[1].starts_with("bcs1 544 \""), "chunk 1 is bcs1");
    assert!(cmds_1999[2].starts_with("bcs2 544 \""), "chunk 2 is bcs2");
    assert_eq!(
        extract_quoted_payload(&cmds_1999[2]).len(),
        1,
        "final chunk carries trailing 1 byte"
    );

    // 2500 bytes triggers bcs0 (999) + bcs1 (999) + bcs2 (502).
    let large: String = (0..2500)
        .map(|i| char::from(b'a' + u8::try_from(i % 26).unwrap_or(0)))
        .collect();
    let _ = cs.set(CS_SYSTEMINFO, &large).expect("set 2500 bytes");
    let cmds_large = cs.big_configstring(CS_SYSTEMINFO);
    assert_eq!(
        cmds_large.len(),
        3,
        "2500 bytes splits into bcs0 + bcs1 + bcs2"
    );
    assert!(
        cmds_large[0].starts_with("bcs0 1 \""),
        "first chunk uses bcs0"
    );
    assert!(
        cmds_large[1].starts_with("bcs1 1 \""),
        "middle chunk uses bcs1"
    );
    assert!(
        cmds_large[2].starts_with("bcs2 1 \""),
        "final chunk uses bcs2"
    );

    let reassembled: String = cmds_large
        .iter()
        .map(|cmd| extract_quoted_payload(cmd))
        .collect();
    assert_eq!(
        reassembled, large,
        "reassembled bcs0/bcs1/bcs2 chunks must equal original string"
    );

    // Multi-byte UTF-8 > 1000 bytes must never panic and must reassemble losslessly.
    let utf8_large = "é".repeat(700); // 1400 bytes
    let cmds_utf8 = format_configstring_commands(CS_SOUNDS, &utf8_large);
    assert_eq!(cmds_utf8.len(), 2, "1400-byte UTF-8 splits into 2 chunks");
    let utf8_reassembled: String = cmds_utf8
        .iter()
        .map(|cmd| extract_quoted_payload(cmd))
        .collect();
    assert_eq!(
        utf8_reassembled, utf8_large,
        "UTF-8 chunks reassemble losslessly"
    );

    // Out-of-bounds slot returns empty Vec.
    assert!(
        cs.big_configstring(MAX_CONFIGSTRINGS).is_empty(),
        "out-of-range big_configstring returns empty vec"
    );
}

#[test]
fn info_string_formatting_handles_standard_and_big() {
    let serverinfo = format_info_string(
        &[
            ("mapname", "q3dm1"),
            ("g_gametype", "0"),
            ("sv_keywords", ""),
            ("sv_maxclients", "8"),
        ],
        InfoStringKind::Standard,
    );
    assert_eq!(info_get(&serverinfo, "mapname"), "q3dm1", "mapname key");
    assert_eq!(info_get(&serverinfo, "g_gametype"), "0", "g_gametype key");
    assert_eq!(
        info_get(&serverinfo, "sv_maxclients"),
        "8",
        "sv_maxclients key"
    );
    assert!(
        !serverinfo.contains("sv_keywords"),
        "standard info strings omit empty values matching Info_SetValueForKey"
    );

    let long_paks = "1234567890 ".repeat(120);
    let systeminfo = format_info_string(
        &[
            ("sv_serverid", "42"),
            ("sv_pure", "1"),
            ("sv_paks", &long_paks),
        ],
        InfoStringKind::Big,
    );
    assert!(
        systeminfo.len() > 1024,
        "Big info string must allow payloads > 1024 bytes"
    );
    assert_eq!(info_get(&systeminfo, "sv_serverid"), "42", "sv_serverid");
    assert_eq!(info_get(&systeminfo, "sv_pure"), "1", "sv_pure");
    assert_eq!(
        info_get(&systeminfo, "sv_paks"),
        long_paks,
        "sv_paks preserved"
    );
}

// ============================================================================
// 2. Deterministic synthetic SpawnedServer lifecycle & error-path tests
// ============================================================================

#[test]
fn synthetic_spawn_server_warmup_baselines_and_info() {
    let dir = temp_test_dir("synthetic").expect("create temp dir");
    let bsp = make_minimal_ibsp();
    let qvm = make_synthetic_game_qvm();
    let expected_checksum = i32::from_ne_bytes(md4::block_checksum(&bsp).to_ne_bytes());

    let pk3 = make_stored_zip(&[("maps/synth.bsp", &bsp), ("vm/qagame.qvm", &qvm)]);
    fs::write(dir.join("pak0.pk3"), pk3).expect("write synthetic pk3");
    let paks = PakSet::open(&dir).expect("open synthetic pakset");

    let mut server =
        SpawnedServer::spawn_server("synth", &paks, 77).expect("spawn synthetic server");

    assert_eq!(
        server.state,
        ServerLifecycleState::Game,
        "spawned server must transition to Game state"
    );
    assert_eq!(server.map_name, "synth", "map_name recorded");
    assert_eq!(server.server_id, 77, "server_id recorded");
    assert_eq!(
        server.checksum, expected_checksum,
        "BSP MD4 checksum must match md4::block_checksum"
    );
    assert_eq!(
        server.time_ms, 300,
        "3 warmup frames * 100 ms must leave time_ms == 300"
    );
    assert!(
        server.world.num_world_sectors > 0,
        "world sector tree initialized"
    );
    assert_eq!(
        server.populated_baseline_count(),
        1,
        "linked entity 2 captured in baselines"
    );
    assert_eq!(server.baselines[2].number, 2, "baseline[2].number == 2");
    assert_eq!(server.baselines[2].e_type, 2, "baseline[2].e_type == 2");
    assert_eq!(
        server.baselines[2].modelindex, 5,
        "baseline[2].modelindex == 5"
    );
    assert_eq!(
        server.world.entities[2].baseline, server.baselines[2],
        "world entity baseline mirrors SpawnedServer::baselines"
    );

    let serverinfo = server
        .get_configstring(CS_SERVERINFO)
        .expect("CS_SERVERINFO present");
    assert_eq!(info_get(serverinfo, "mapname"), "synth", "serverinfo map");
    assert_eq!(
        info_get(serverinfo, "g_gametype"),
        "0",
        "serverinfo gametype"
    );
    assert_eq!(
        info_get(serverinfo, "gamename"),
        "synthq3",
        "QVM-registered CVAR_SERVERINFO included in CS_SERVERINFO"
    );

    let systeminfo = server
        .get_configstring(CS_SYSTEMINFO)
        .expect("CS_SYSTEMINFO present");
    assert_eq!(
        info_get(systeminfo, "sv_serverid"),
        "77",
        "systeminfo serverid"
    );
    assert_eq!(info_get(systeminfo, "sv_pure"), "1", "systeminfo sv_pure");
    assert_eq!(
        server.get_configstring(CS_ITEMS),
        Some("0110"),
        "QVM-populated CS_ITEMS preserved"
    );

    // Updating a serverinfo cvar reflects in build_serverinfo().
    server.set_cvar("sv_hostname", "Rust Arena");
    assert_eq!(
        info_get(&server.build_serverinfo(), "sv_hostname"),
        "Rust Arena",
        "build_serverinfo reflects updated cvars"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn synthetic_spawn_server_step_frame_and_shutdown() {
    let dir = temp_test_dir("step_shutdown").expect("create temp dir");
    let bsp = make_minimal_ibsp();
    let qvm = make_synthetic_game_qvm();
    let pk3 = make_stored_zip(&[("maps/synth.bsp", &bsp), ("vm/qagame.qvm", &qvm)]);
    fs::write(dir.join("pak0.pk3"), pk3).expect("write synthetic pk3");
    let paks = PakSet::open(&dir).expect("open synthetic pakset");

    let mut server =
        SpawnedServer::spawn_server("synth", &paks, 99).expect("spawn synthetic server");

    {
        let vm = server.game_vm.as_ref().expect("game_vm active");
        assert_eq!(
            get_i32(&vm.vm().data_base, 0x0400),
            3,
            "exactly 3 warmup frames executed"
        );
        assert_eq!(
            get_i32(&vm.vm().data_base, 0x0404),
            200,
            "third warmup frame ran at level_time == 200"
        );
    }

    server.step_frame(50).expect("step frame 1");
    server.step_frame(50).expect("step frame 2");
    assert_eq!(server.time_ms, 400, "time_ms advanced to 400");
    {
        let vm = server.game_vm.as_ref().expect("game_vm still active");
        assert_eq!(get_i32(&vm.vm().data_base, 0x0400), 5, "5 total frames");
        assert_eq!(
            get_i32(&vm.vm().data_base, 0x0404),
            400,
            "last frame ran at level_time == 400"
        );
    }

    let neg_err = server
        .step_frame(-5)
        .expect_err("negative msec must be rejected");
    assert!(
        matches!(neg_err, ServerInitError::InvalidFrameTime { msec: -5 }),
        "expected InvalidFrameTime, got {neg_err:?}"
    );

    server.shutdown().expect("shutdown succeeds");
    assert_eq!(
        server.state,
        ServerLifecycleState::Dead,
        "shutdown transitions to Dead"
    );
    assert!(server.game_vm.is_none(), "game_vm unloaded on shutdown");
    assert_eq!(
        server.configstrings.populated_count(),
        0,
        "configstrings cleared on shutdown"
    );
    assert!(
        server
            .console_log()
            .iter()
            .any(|line| line.contains("ShutdownGame")),
        "GAME_SHUTDOWN print captured in console_log"
    );

    let dead_err = server
        .step_frame(50)
        .expect_err("step_frame after shutdown must fail");
    assert!(
        matches!(
            dead_err,
            ServerInitError::NotRunning {
                state: ServerLifecycleState::Dead
            }
        ),
        "expected NotRunning(Dead), got {dead_err:?}"
    );
    server.shutdown().expect("second shutdown is a no-op");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn spawn_server_reports_missing_corrupt_and_game_error_cleanly() {
    let dir = temp_test_dir("errors").expect("create temp dir");
    let bsp = make_minimal_ibsp();

    let pk3 = make_stored_zip(&[
        ("maps/onlymap.bsp", &bsp),
        ("maps/corrupt.bsp", b"NOT_A_BSP"),
    ]);
    fs::write(dir.join("pak0.pk3"), pk3).expect("write error test pk3");
    let paks = PakSet::open(&dir).expect("open error test pakset");

    let empty_err = SpawnedServer::spawn_server("   ", &paks, 1).expect_err("empty map fails");
    assert!(
        matches!(empty_err, ServerInitError::InvalidMapName),
        "empty map -> InvalidMapName, got {empty_err:?}"
    );
    assert!(
        empty_err.source().is_none(),
        "InvalidMapName has no nested source error"
    );

    let missing_map =
        SpawnedServer::spawn_server("does_not_exist", &paks, 1).expect_err("missing map fails");
    assert!(
        matches!(missing_map, ServerInitError::Asset(_)),
        "missing map -> Asset, got {missing_map:?}"
    );
    assert!(
        missing_map.source().is_some(),
        "Asset error preserves underlying source"
    );

    let corrupt_bsp =
        SpawnedServer::spawn_server("corrupt", &paks, 1).expect_err("corrupt BSP fails");
    assert!(
        matches!(corrupt_bsp, ServerInitError::ClipMap(_)),
        "corrupt BSP -> ClipMap, got {corrupt_bsp:?}"
    );
    assert!(
        corrupt_bsp.source().is_some(),
        "ClipMap error preserves underlying source"
    );

    let missing_vm =
        SpawnedServer::spawn_server("onlymap", &paks, 1).expect_err("missing QVM fails");
    assert!(
        matches!(missing_vm, ServerInitError::MissingGameVm),
        "missing QVM -> MissingGameVm, got {missing_vm:?}"
    );

    let pk3_bad_vm = make_stored_zip(&[("vm/qagame.qvm", b"BAD_QVM")]);
    fs::write(dir.join("pak1.pk3"), pk3_bad_vm).expect("write bad vm pk3");
    let paks_bad_vm = PakSet::open(&dir).expect("reopen pakset");
    let bad_vm =
        SpawnedServer::spawn_server("onlymap", &paks_bad_vm, 1).expect_err("corrupt QVM fails");
    assert!(
        matches!(bad_vm, ServerInitError::Vm(_)),
        "corrupt QVM -> Vm, got {bad_vm:?}"
    );
    assert!(
        bad_vm.source().is_some(),
        "Vm error preserves underlying source"
    );

    let pk3_err_vm = make_stored_zip(&[("vm/qagame.qvm", &make_error_game_qvm())]);
    fs::write(dir.join("pak2.pk3"), pk3_err_vm).expect("write G_ERROR vm pk3");
    let paks_err_vm = PakSet::open(&dir).expect("reopen pakset with G_ERROR vm");
    let game_err =
        SpawnedServer::spawn_server("onlymap", &paks_err_vm, 1).expect_err("G_ERROR fails spawn");
    assert!(
        matches!(game_err, ServerInitError::GameError(ref msg) if msg == "fatal init failure"),
        "expected GameError(\"fatal init failure\"), got {game_err:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

// ============================================================================
// 3. Real Q3A asset integration test (`maps/q3dm1.bsp` + `vm/qagame.qvm`)
// ============================================================================

fn assert_q3dm1_configstrings(server: &SpawnedServer) {
    let serverinfo = server.get_configstring(CS_SERVERINFO).unwrap_or("");
    assert_eq!(
        info_get(serverinfo, "mapname"),
        "q3dm1",
        "CS_SERVERINFO mapname == q3dm1"
    );
    assert_eq!(
        info_get(serverinfo, "g_gametype"),
        "0",
        "CS_SERVERINFO g_gametype == 0"
    );

    let systeminfo = server.get_configstring(CS_SYSTEMINFO).unwrap_or("");
    assert_eq!(
        info_get(systeminfo, "sv_serverid"),
        "42",
        "CS_SYSTEMINFO sv_serverid == 42"
    );
    assert_eq!(
        info_get(systeminfo, "sv_pure"),
        "1",
        "CS_SYSTEMINFO sv_pure == 1"
    );

    let items = server.get_configstring(CS_ITEMS).unwrap_or("");
    assert!(
        !items.is_empty() && items.contains('1'),
        "CS_ITEMS must contain registered items from real qagame.qvm, got {items:?}"
    );
    assert!(
        !server
            .get_configstring(CS_GAME_VERSION)
            .unwrap_or("")
            .is_empty(),
        "CS_GAME_VERSION populated by qagame.qvm"
    );
    assert_eq!(
        server.get_configstring(CS_LEVEL_START_TIME),
        Some("0"),
        "CS_LEVEL_START_TIME matches GAME_INIT(0, ...)"
    );
}

#[test]
fn baseq3_spawn_q3dm1_step_frames_and_shutdown() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!(
            "skipping baseq3 SpawnedServer test: {} missing",
            basedir.display()
        );
        return;
    }

    let paks = PakSet::open(basedir).expect("open baseq3 PakSet");
    let raw_bsp = paks.load_bsp("q3dm1").expect("read maps/q3dm1.bsp");
    let expected_checksum = i32::from_ne_bytes(md4::block_checksum(&raw_bsp).to_ne_bytes());

    let mut server =
        SpawnedServer::spawn_server("q3dm1", &paks, 42).expect("spawn q3dm1 with real qagame.qvm");

    assert_eq!(
        server.state,
        ServerLifecycleState::Game,
        "q3dm1 server must enter ServerLifecycleState::Game"
    );
    assert_eq!(server.map_name, "q3dm1", "map_name == q3dm1");
    assert_eq!(server.server_id, 42, "server_id == 42");
    assert_eq!(
        server.checksum, expected_checksum,
        "checksum must match MD4 block checksum of maps/q3dm1.bsp"
    );
    assert_eq!(server.time_ms, 300, "3 warmup frames advance time to 300");
    assert!(
        server.world.num_world_sectors > 0,
        "world sector tree must be populated"
    );
    assert_q3dm1_configstrings(&server);
    assert_baselines_consistent(&server);

    for step in 1..=5 {
        server
            .step_frame(50)
            .expect("step_frame must succeed on real qagame.qvm");
        assert_eq!(
            server.time_ms,
            300 + step * 50,
            "time_ms advances by 50 ms on step {step}"
        );
    }

    server.shutdown().expect("shutdown must succeed cleanly");
    assert_eq!(
        server.state,
        ServerLifecycleState::Dead,
        "server state must be Dead after shutdown"
    );
    assert!(
        server.game_vm.is_none(),
        "game_vm must be dropped after shutdown"
    );
    assert!(
        server
            .console_log()
            .iter()
            .any(|line| line.contains("ShutdownGame")),
        "expected ShutdownGame output in console_log"
    );
}
