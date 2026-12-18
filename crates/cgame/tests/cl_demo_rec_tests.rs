use std::cmp::Ordering;
use std::error::Error;
use std::fmt;
use std::path::Path;

use ioq3_cgame::cg_public::{MAX_CONFIGSTRINGS, MAX_GAMESTATE_CHARS};
use ioq3_cgame::cl_demo_rec::{
    DEFAULT_DEMO_PROTOCOL, DEMO_EXTENSION, DEMO_FALLBACK_PROTOCOLS, DemoPlaybackDriver,
    DemoPlaybackError, DemoRecordError, DemoRecorder, DemoWriteGate, MAX_AUTO_DEMO_INDEX,
    MAX_DEMO_NAME_LEN, PlaybackMode, PlaybackState, PlaybackStep, TimedemoStats, demo_filename,
    frame_duration_stddev_ms, percentile_ms, resolve_demo_candidates,
};
use ioq3_cgame::cl_parse::{
    ClientMessageParser, ParseError, SVC_EOF, SVC_NOP, SVC_SERVERCOMMAND, SVC_SNAPSHOT,
};
use ioq3_cgame::demo::{DEMO_EOF_MARKER, DemoError, DemoReader, MAX_DEMO_MSGLEN};
use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::msg::{BIG_INFO_STRING, Msg};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;

fn must_ok<T, E: fmt::Display>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{context}: {err}"),
    }
}

fn must_some<T>(option: Option<T>, context: &str) -> T {
    match option {
        Some(value) => value,
        None => panic!("{context}: expected Some, got None"),
    }
}

fn new_bitstream_msg() -> Msg {
    let mut msg = Msg::new(MAX_DEMO_MSGLEN);
    msg.bitstream();
    msg
}

fn finalize_msg(msg: &Msg) -> Vec<u8> {
    let len = usize::try_from(msg.cursize()).unwrap_or(0);
    msg.data()[..len].to_vec()
}

fn write_entity_delta_list(
    msg: &mut Msg,
    old_entities: &[EntityState],
    new_entities: &[EntityState],
    baselines: &[EntityState],
) {
    let mut old_idx = 0_usize;
    let mut new_idx = 0_usize;

    while new_idx < new_entities.len() || old_idx < old_entities.len() {
        let new_num = new_entities.get(new_idx).map_or(99_999, |e| e.number);
        let old_num = old_entities.get(old_idx).map_or(99_999, |e| e.number);

        match new_num.cmp(&old_num) {
            Ordering::Equal => {
                msg.write_delta_entity(&old_entities[old_idx], Some(&new_entities[new_idx]), false);
                old_idx += 1;
                new_idx += 1;
            }
            Ordering::Less => {
                let base = usize::try_from(new_num)
                    .ok()
                    .and_then(|idx| baselines.get(idx))
                    .copied()
                    .unwrap_or_default();
                msg.write_delta_entity(&base, Some(&new_entities[new_idx]), true);
                new_idx += 1;
            }
            Ordering::Greater => {
                msg.write_delta_entity(&old_entities[old_idx], None, true);
                old_idx += 1;
            }
        }
    }

    let _ = msg.write_bits(ENTITYNUM_NONE, GENTITYNUM_BITS);
}

struct SnapshotSpec<'a> {
    reliable_ack: i32,
    nop_count: usize,
    commands: &'a [(i32, &'a str)],
    server_time: i32,
    delta_offset: i32,
    snap_flags: i32,
    areamask: &'a [u8],
    old_ps: Option<&'a PlayerState>,
    new_ps: &'a PlayerState,
    old_entities: &'a [EntityState],
    new_entities: &'a [EntityState],
    baselines: &'a [EntityState],
}

fn encode_snapshot_packet(spec: &SnapshotSpec<'_>) -> Vec<u8> {
    let mut msg = new_bitstream_msg();
    msg.write_long(spec.reliable_ack);
    for _ in 0..spec.nop_count {
        msg.write_byte(SVC_NOP);
    }
    for &(seq, text) in spec.commands {
        msg.write_byte(SVC_SERVERCOMMAND);
        msg.write_long(seq);
        msg.write_string(text);
    }
    msg.write_byte(SVC_SNAPSHOT);
    msg.write_long(spec.server_time);
    msg.write_byte(spec.delta_offset);
    msg.write_byte(spec.snap_flags);
    msg.write_byte(i32::try_from(spec.areamask.len()).unwrap_or(0));
    msg.write_data(spec.areamask);
    msg.write_delta_playerstate(spec.old_ps, spec.new_ps);
    write_entity_delta_list(
        &mut msg,
        spec.old_entities,
        spec.new_entities,
        spec.baselines,
    );
    msg.write_byte(SVC_EOF);
    finalize_msg(&msg)
}

fn encode_command_only_packet(reliable_ack: i32, commands: &[(i32, &str)]) -> Vec<u8> {
    let mut msg = new_bitstream_msg();
    msg.write_long(reliable_ack);
    for &(seq, text) in commands {
        msg.write_byte(SVC_SERVERCOMMAND);
        msg.write_long(seq);
        msg.write_string(text);
    }
    msg.write_byte(SVC_EOF);
    finalize_msg(&msg)
}

fn sample_baselines() -> (Vec<EntityState>, EntityState, EntityState) {
    let mut baselines = vec![EntityState::default(); 1024];
    let b12 = EntityState {
        number: 12,
        e_type: 2,
        modelindex: 7,
        origin: [100.0, 200.0, 32.0],
        solid: 0x0010_0808,
        ..EntityState::default()
    };
    let b42 = EntityState {
        number: 42,
        e_type: 1,
        weapon: 5,
        client_num: 1,
        ..EntityState::default()
    };
    baselines[12] = b12;
    baselines[42] = b42;
    (baselines, b12, b42)
}

fn sample_player_state(command_time: i32, x: f32, health: i32) -> PlayerState {
    let mut ps = PlayerState {
        command_time,
        origin: [x, -128.0, 24.0],
        velocity: [320.0, 0.0, 12.5],
        viewangles: [10.0, 90.0, 0.0],
        client_num: 3,
        weapon: 3,
        gravity: 800,
        speed: 320,
        ..PlayerState::default()
    };
    ps.stats[0] = health;
    ps.ammo[3] = 20;
    ps
}

struct SyntheticDemoBundle {
    bytes: Vec<u8>,
    pre_finish_bytes: usize,
    b12: EntityState,
    b42: EntityState,
    ps1: PlayerState,
    ps2: PlayerState,
    snap1_entities: Vec<EntityState>,
    snap2_entities: Vec<EntityState>,
}

const SAMPLE_CONFIGSTRINGS: &[(usize, &str)] = &[
    (0, "\\mapname\\q3dm17\\sv_maxclients\\16"),
    (1, "\\sv_serverid\\4242"),
    (20, "baseq3-1"),
    (32, "\\n\\Ranger\\t\\0\\model\\sarge"),
];

fn record_synthetic_demo() -> SyntheticDemoBundle {
    let (baselines, b12, b42) = sample_baselines();
    let ps1 = sample_player_state(10_000, 64.0, 100);
    let ps2 = sample_player_state(10_050, 80.0, 95);
    let snap1_entities = vec![
        EntityState {
            number: 12,
            origin: [110.0, 200.0, 32.0],
            ..b12
        },
        b42,
    ];
    let snap2_entities = vec![
        EntityState {
            number: 12,
            origin: [120.0, 205.0, 32.0],
            ..b12
        },
        b42,
    ];

    let mut recorder = must_ok(DemoRecorder::start("match_q3dm17"), "start demo recorder");
    must_ok(
        recorder.set_server_command_sequence(7),
        "configure serverCommandSequence",
    );
    must_ok(
        recorder.write_gamestate(100, 11, SAMPLE_CONFIGSTRINGS, &baselines, 3, 0x1234_5678),
        "write initial synthetic gamestate",
    );

    let pkt1 = encode_snapshot_packet(&SnapshotSpec {
        reliable_ack: 12,
        nop_count: 1,
        commands: &[(8, "print \"Fight!\n\"")],
        server_time: 10_000,
        delta_offset: 0,
        snap_flags: 0,
        areamask: &[0xff, 0x0f],
        old_ps: None,
        new_ps: &ps1,
        old_entities: &[],
        new_entities: &snap1_entities,
        baselines: &baselines,
    });
    let pkt2 = encode_snapshot_packet(&SnapshotSpec {
        reliable_ack: 13,
        nop_count: 0,
        commands: &[],
        server_time: 10_050,
        delta_offset: 1,
        snap_flags: 0,
        areamask: &[0xff, 0x0f],
        old_ps: Some(&ps1),
        new_ps: &ps2,
        old_entities: &snap1_entities,
        new_entities: &snap2_entities,
        baselines: &baselines,
    });
    must_ok(recorder.write_raw_message(100, &pkt1), "write snap 1");
    must_ok(recorder.write_raw_message(101, &pkt2), "write snap 2");

    assert_eq!(
        recorder.messages_written(),
        3,
        "gamestate + 2 snapshots written"
    );
    let pre_finish_bytes = recorder.bytes_written();
    let bytes = recorder.finish();

    SyntheticDemoBundle {
        bytes,
        pre_finish_bytes,
        b12,
        b42,
        ps1,
        ps2,
        snap1_entities,
        snap2_entities,
    }
}

fn build_four_snapshot_realtime_demo() -> Vec<u8> {
    let (baselines, b12, _) = sample_baselines();
    let states = [
        sample_player_state(10_000, 10.0, 100),
        sample_player_state(10_050, 20.0, 98),
        sample_player_state(10_100, 30.0, 96),
        sample_player_state(10_150, 40.0, 94),
    ];
    let entities = vec![b12];

    let mut recorder = must_ok(DemoRecorder::start("realtime_pace"), "start recorder");
    must_ok(
        recorder.write_gamestate(200, 1, &[(0, "\\mapname\\q3dm17")], &baselines, 2, 0x99),
        "write gamestate",
    );

    for (idx, ps) in states.iter().enumerate() {
        let idx_i32 = i32::try_from(idx).unwrap_or(0);
        let old_ps = idx.checked_sub(1).and_then(|prev| states.get(prev));
        let old_ents: &[EntityState] = if idx == 0 { &[] } else { &entities };
        let pkt = encode_snapshot_packet(&SnapshotSpec {
            reliable_ack: 2 + idx_i32,
            nop_count: 0,
            commands: &[],
            server_time: 10_000 + idx_i32 * 50,
            delta_offset: i32::from(idx > 0),
            snap_flags: 0,
            areamask: &[],
            old_ps,
            new_ps: ps,
            old_entities: old_ents,
            new_entities: &entities,
            baselines: &baselines,
        });
        must_ok(
            recorder.write_raw_message(200 + idx_i32, &pkt),
            "write realtime snapshot",
        );
    }

    recorder.finish()
}

fn load_baseq3_four_dm68() -> Option<Vec<u8>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    let pak0_path = basedir.join("pak0.pk3");
    if !pak0_path.is_file() {
        eprintln!(
            "skipping baseq3 four.dm_68 test: {} missing",
            pak0_path.display()
        );
        return None;
    }
    let Ok(pak_set) = PakSet::open(basedir) else {
        eprintln!(
            "skipping baseq3 four.dm_68 test: failed to open PakSet at {}",
            basedir.display()
        );
        return None;
    };
    let Ok(Some(demo_bytes)) = pak_set.read_file("demos/four.dm_68") else {
        eprintln!("skipping baseq3 four.dm_68 test: demos/four.dm_68 missing");
        return None;
    };
    Some(demo_bytes)
}

#[test]
fn recorder_round_trips_synthetic_gamestate_and_eof_trailer() {
    let bundle = record_synthetic_demo();

    // Verify exact Q3A EOF trailer [-1_i32 LE, -1_i32 LE] (8 bytes of 0xff).
    assert_eq!(
        bundle.bytes.len(),
        bundle.pre_finish_bytes + 8,
        "finish() must append exactly 8-byte (-1, -1) EOF trailer"
    );
    let eof_tail = &bundle.bytes[bundle.bytes.len() - 8..];
    let eof_seq = i32::from_le_bytes([eof_tail[0], eof_tail[1], eof_tail[2], eof_tail[3]]);
    let eof_len = i32::from_le_bytes([eof_tail[4], eof_tail[5], eof_tail[6], eof_tail[7]]);
    assert_eq!(eof_seq, DEMO_EOF_MARKER, "EOF sequence marker must be -1");
    assert_eq!(eof_len, DEMO_EOF_MARKER, "EOF length marker must be -1");
    assert_eq!(
        eof_tail, &[0xff; 8],
        "EOF trailer raw bytes must be 0xff x 8"
    );

    let mut reader = DemoReader::new(&bundle.bytes);
    let packets = must_ok(reader.read_all(), "DemoReader must read recorded stream");
    assert!(
        reader.is_eof(),
        "DemoReader must reach EOF cleanly on (-1, -1)"
    );
    assert_eq!(
        packets.len(),
        3,
        "recorded demo must contain gamestate + 2 snapshots"
    );
    assert_eq!(
        packets[0].sequence, 99,
        "CL_Record_f gamestate sequence must be server_message_sequence - 1"
    );

    let mut parser = ClientMessageParser::new();
    let gs_outcome = must_ok(
        parser.parse_server_message(&packets[0].data, packets[0].sequence),
        "parse recorded gamestate",
    );
    assert!(
        gs_outcome.received_gamestate,
        "packet 0 must decode as SVC_GAMESTATE"
    );
    assert_eq!(
        gs_outcome.reliable_acknowledge, 11,
        "reliable_acknowledge must round-trip"
    );
    assert_eq!(
        parser.server_command_sequence, 7,
        "server_command_sequence must round-trip"
    );
    assert_eq!(parser.client_num, 3, "client_num must round-trip");
    assert_eq!(
        parser.checksum_feed, 0x1234_5678,
        "checksum_feed must round-trip"
    );
    for &(idx, expected) in SAMPLE_CONFIGSTRINGS {
        assert_eq!(
            parser.game_state.configstring(idx),
            Some(expected),
            "configstring {idx} must round-trip identically"
        );
    }
    assert_eq!(
        parser.entity_baselines[12], bundle.b12,
        "baseline 12 must round-trip identically"
    );
    assert_eq!(
        parser.entity_baselines[42], bundle.b42,
        "baseline 42 must round-trip identically"
    );
}

#[test]
fn recorder_round_trips_recorded_snapshots_through_client_parser() {
    let bundle = record_synthetic_demo();
    let packets = must_ok(DemoReader::new(&bundle.bytes).read_all(), "read demo");
    let mut parser = ClientMessageParser::new();
    let _ = must_ok(
        parser.parse_server_message(&packets[0].data, packets[0].sequence),
        "parse gamestate",
    );

    let out1 = must_ok(
        parser.parse_server_message(&packets[1].data, packets[1].sequence),
        "parse recorded snapshot 1",
    );
    let snap1 = must_some(out1.snapshot, "packet 1 must yield valid snapshot");
    assert_eq!(snap1.server_time, 10_000, "snap 1 server_time");
    assert_eq!(snap1.delta_num, -1, "snap 1 must be non-delta");
    assert_eq!(snap1.ps, bundle.ps1, "snap 1 player state must match");
    assert_eq!(
        snap1.entities, bundle.snap1_entities,
        "snap 1 entities must match"
    );
    assert_eq!(out1.nop_count, 1, "snap 1 nop count must match");
    assert_eq!(
        out1.server_commands,
        vec![(8, "print \"Fight!\n\"".to_string())],
        "snap 1 server command must match"
    );

    let out2 = must_ok(
        parser.parse_server_message(&packets[2].data, packets[2].sequence),
        "parse recorded snapshot 2",
    );
    let snap2 = must_some(out2.snapshot, "packet 2 must yield valid delta snapshot");
    assert_eq!(snap2.server_time, 10_050, "snap 2 server_time");
    assert_eq!(snap2.delta_num, 100, "snap 2 must delta from seq 100");
    assert_eq!(snap2.ps, bundle.ps2, "snap 2 player state must match");
    assert_eq!(
        snap2.entities, bundle.snap2_entities,
        "snap 2 entities must match"
    );
}

#[test]
fn demo_waiting_gate_drops_delta_and_command_packets_until_non_delta_snapshot() {
    let (baselines, b12, _) = sample_baselines();
    let ps1 = sample_player_state(5_000, 10.0, 100);
    let ps2 = sample_player_state(5_050, 20.0, 90);
    let entities = vec![b12];

    let mut recorder = must_ok(DemoRecorder::start("gate_test"), "start recorder");
    must_ok(
        recorder.write_gamestate(50, 1, &[(0, "\\mapname\\q3dm1")], &baselines, 0, 0x777),
        "write gamestate",
    );
    let bytes_after_gs = recorder.bytes_written();
    assert_eq!(
        recorder.write_gate(),
        Some(DemoWriteGate::WaitingForNonDelta),
        "gate stays WaitingForNonDelta after gamestate"
    );

    let cmd_only = encode_command_only_packet(2, &[(1, "cp \"waiting\"")]);
    let delta_pkt = encode_snapshot_packet(&SnapshotSpec {
        reliable_ack: 3,
        nop_count: 0,
        commands: &[],
        server_time: 4_950,
        delta_offset: 1,
        snap_flags: 0,
        areamask: &[],
        old_ps: Some(&ps1),
        new_ps: &ps2,
        old_entities: &entities,
        new_entities: &entities,
        baselines: &baselines,
    });
    let full_pkt = encode_snapshot_packet(&SnapshotSpec {
        reliable_ack: 4,
        nop_count: 2,
        commands: &[(2, "print \"Unlocked\n\"")],
        server_time: 5_000,
        delta_offset: 0,
        snap_flags: 0,
        areamask: &[0x01],
        old_ps: None,
        new_ps: &ps1,
        old_entities: &[],
        new_entities: &entities,
        baselines: &baselines,
    });

    // Command-only and delta packets stay gated while waiting for first full snapshot.
    must_ok(recorder.write_raw_message(50, &cmd_only), "gated cmd");
    must_ok(recorder.write_raw_message(51, &delta_pkt), "gated delta");
    assert_eq!(recorder.messages_written(), 1, "still only gamestate");
    assert_eq!(
        recorder.bytes_written(),
        bytes_after_gs,
        "bytes_written unchanged while gated"
    );

    // First non-delta snapshot unlocks gate and is written; subsequent packets are written too.
    must_ok(recorder.write_raw_message(52, &full_pkt), "unlocking full");
    assert_eq!(
        recorder.write_gate(),
        Some(DemoWriteGate::Active),
        "non-delta snapshot transitions gate to Active"
    );
    must_ok(
        recorder.write_raw_message(53, &delta_pkt),
        "post-unlock delta",
    );
    must_ok(recorder.write_raw_message(54, &cmd_only), "post-unlock cmd");

    let bytes = recorder.finish();
    let packets = must_ok(DemoReader::new(&bytes).read_all(), "read gated demo");
    let seqs: Vec<i32> = packets.iter().map(|p| p.sequence).collect();
    assert_eq!(
        seqs,
        vec![49, 52, 53, 54],
        "expected gamestate(49), full(52), delta(53), cmd(54)"
    );
}

#[test]
fn start_auto_name_sequential_gap_filling_normalization_and_saturation() {
    assert_eq!(DEMO_EXTENSION, "dm_", "DEMO_EXTENSION matches Q3 DEMOEXT");
    assert_eq!(DEFAULT_DEMO_PROTOCOL, 68, "DEFAULT_DEMO_PROTOCOL is 68");
    assert_eq!(demo_filename(0), "demo0000", "zero-padded 4 digits");
    assert_eq!(demo_filename(42), "demo0042", "formats 42");
    assert_eq!(
        demo_filename(12_345),
        "demo9999",
        "saturates above 9999 like CL_DemoFilename"
    );

    assert_eq!(
        DemoRecorder::start_auto_name(&[], 68),
        "demo0000.dm_68",
        "empty list starts at demo0000.dm_68"
    );
    assert_eq!(
        DemoRecorder::start_auto_name(&["demo0000.dm_68"], 68),
        "demo0001.dm_68",
        "advances sequentially to demo0001.dm_68"
    );
    assert_eq!(
        DemoRecorder::start_auto_name(&["demo0000.dm_68", "demo0002.dm_68", "demo0003.dm_68"], 68),
        "demo0001.dm_68",
        "fills gap at demo0001.dm_68"
    );
    assert_eq!(
        DemoRecorder::start_auto_name(&["demo0001.dm_68", "demo0002.dm_68"], 68),
        "demo0000.dm_68",
        "fills gap at demo0000.dm_68"
    );
    assert_eq!(
        DemoRecorder::start_auto_name(
            &[
                "demos/demo0000.dm_68",
                "DEMO0001.DM_68",
                "demos\\demo0002.dm_68",
                "demo0003.dm_66",
            ],
            68,
        ),
        "demo0003.dm_68",
        "normalizes prefixes/case and ignores unrelated protocols"
    );
    assert_eq!(
        DemoRecorder::start_auto_name(&["demo0000.dm_71"], 71),
        "demo0001.dm_71",
        "honors protocol 71"
    );

    let all_names: Vec<String> = (0..=MAX_AUTO_DEMO_INDEX)
        .map(|i| format!("demo{i:04}.dm_68"))
        .collect();
    let all_refs: Vec<&str> = all_names.iter().map(String::as_str).collect();
    assert_eq!(
        DemoRecorder::start_auto_name(&all_refs, 68),
        "demo9999.dm_68",
        "full occupancy saturates at demo9999.dm_68"
    );

    let auto_name = DemoRecorder::start_auto_name(&["demo0000.dm_68"], 68);
    let rec = must_ok(
        DemoRecorder::start(&auto_name),
        "auto-generated name valid for DemoRecorder::start",
    );
    assert_eq!(
        rec.demo_name(),
        Some("demo0001.dm_68"),
        "stores auto-generated name"
    );
}

#[test]
fn recorder_idle_and_already_recording_state_errors() {
    let mut recorder = DemoRecorder::new();
    assert!(!recorder.is_recording(), "new() starts idle");
    assert_eq!(recorder.demo_name(), None, "idle has no demo name");
    assert_eq!(recorder.write_gate(), None, "idle has no write gate");
    assert_eq!(recorder.messages_written(), 0, "idle messages_written is 0");
    assert_eq!(recorder.bytes_written(), 0, "idle bytes_written is 0");
    assert_eq!(
        recorder.write_gamestate(1, 0, &[], &[], 0, 0),
        Err(DemoRecordError::NotRecording),
        "write_gamestate while idle -> NotRecording"
    );
    assert_eq!(
        recorder.write_raw_message(1, &[0]),
        Err(DemoRecordError::NotRecording),
        "write_raw_message while idle -> NotRecording"
    );
    assert_eq!(
        recorder.stop_recording(),
        Err(DemoRecordError::NotRecording),
        "stop_recording while idle -> NotRecording"
    );
    assert_eq!(
        recorder.set_write_gate(DemoWriteGate::Active),
        Err(DemoRecordError::NotRecording),
        "set_write_gate while idle -> NotRecording"
    );
    assert_eq!(
        recorder.set_server_command_sequence(5),
        Err(DemoRecordError::NotRecording),
        "set_server_command_sequence while idle -> NotRecording"
    );

    must_ok(recorder.begin_recording("session_one"), "begin session");
    assert_eq!(
        recorder.begin_recording("session_two"),
        Err(DemoRecordError::AlreadyRecording),
        "second begin_recording -> AlreadyRecording"
    );
    assert!(
        DemoRecorder::new().finish().is_empty(),
        "idle finish() produces empty Vec"
    );
}

#[test]
fn recorder_rejects_invalid_demo_names() {
    let too_long = "a".repeat(MAX_DEMO_NAME_LEN + 1);
    let bad_names = [
        "",
        " ",
        " leading",
        "trailing ",
        ".",
        "..",
        "../escape",
        "foo..bar",
        "demos/foo",
        "demos\\foo",
        "bad:name",
        "bad*name",
        "bad?name",
        "bad\"name",
        "bad<name",
        "bad>name",
        "bad|name",
        "bad\0name",
        "bad\nname",
        too_long.as_str(),
    ];
    for bad in bad_names {
        let res = DemoRecorder::start(bad);
        assert!(
            matches!(res, Err(DemoRecordError::InvalidDemoName(_))),
            "name {bad:?} must fail with InvalidDemoName"
        );
    }
}

#[test]
fn recorder_rejects_oversized_messages_and_invalid_gamestate_fields() {
    let mut rec = must_ok(DemoRecorder::start("error_checks"), "start recorder");

    let oversized = vec![0_u8; MAX_DEMO_MSGLEN + 1];
    assert_eq!(
        rec.write_raw_message(10, &oversized),
        Err(DemoRecordError::MessageTooLarge {
            length: MAX_DEMO_MSGLEN + 1,
            max: MAX_DEMO_MSGLEN,
        }),
        "oversized payload -> MessageTooLarge"
    );

    assert!(
        matches!(
            rec.write_gamestate(10, 0, &[(MAX_CONFIGSTRINGS, "bad")], &[], 0, 0),
            Err(DemoRecordError::EncodeError(_))
        ),
        "configstring index >= MAX_CONFIGSTRINGS -> EncodeError"
    );

    let huge_cs = "x".repeat(BIG_INFO_STRING);
    assert!(
        matches!(
            rec.write_gamestate(10, 0, &[(0, huge_cs.as_str())], &[], 0, 0),
            Err(DemoRecordError::EncodeError(_))
        ),
        "configstring >= BIG_INFO_STRING -> EncodeError"
    );

    let chunk = "k".repeat(4000);
    let too_many_chars = [
        (0, chunk.as_str()),
        (1, chunk.as_str()),
        (2, chunk.as_str()),
        (3, chunk.as_str()),
        (4, chunk.as_str()),
    ];
    assert!(
        too_many_chars.len() * 4000 > MAX_GAMESTATE_CHARS,
        "fixture exceeds MAX_GAMESTATE_CHARS"
    );
    assert!(
        matches!(
            rec.write_gamestate(10, 0, &too_many_chars, &[], 0, 0),
            Err(DemoRecordError::EncodeError(_))
        ),
        "total configstrings > MAX_GAMESTATE_CHARS -> EncodeError"
    );

    for bad_num in [-1, MAX_GENTITIES] {
        let bad_ent = EntityState {
            number: bad_num,
            ..EntityState::default()
        };
        assert!(
            matches!(
                rec.write_gamestate(10, 0, &[], &[bad_ent], 0, 0),
                Err(DemoRecordError::EncodeError(_))
            ),
            "baseline entity number {bad_num} -> EncodeError"
        );
    }
}

#[test]
fn recorder_write_net_message_stop_recording_and_error_display() {
    let mut rec = must_ok(DemoRecorder::start("net_msg_test"), "start recorder");
    let mut net_msg = Msg::new(64);
    net_msg.overwrite_packet(&[0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33]);
    net_msg.set_cursize(7);

    must_ok(rec.notify_non_delta_snapshot(), "unlock gate explicitly");
    must_ok(
        rec.write_net_message(77, &net_msg, 4),
        "write_net_message strips 4-byte netchan header",
    );
    assert!(
        matches!(
            rec.write_net_message(78, &net_msg, 8),
            Err(DemoRecordError::EncodeError(_))
        ),
        "header_bytes > cursize -> EncodeError"
    );

    let stopped = must_ok(rec.stop_recording(), "stop_recording finalizes stream");
    assert!(!rec.is_recording(), "returns to idle after stop_recording");
    let packets = must_ok(DemoReader::new(&stopped).read_all(), "read stopped demo");
    assert_eq!(packets.len(), 1, "stopped demo contains 1 net message");
    assert_eq!(packets[0].sequence, 77, "sequence matches");
    assert_eq!(
        packets[0].data,
        vec![0x11, 0x22, 0x33],
        "netchan header stripped cleanly"
    );

    let errors = [
        DemoRecordError::NotRecording,
        DemoRecordError::AlreadyRecording,
        DemoRecordError::InvalidDemoName("bad/name".to_string()),
        DemoRecordError::MessageTooLarge {
            length: 20_000,
            max: MAX_DEMO_MSGLEN,
        },
        DemoRecordError::EncodeError("boom".to_string()),
    ];
    for err in &errors {
        assert!(
            !err.to_string().is_empty(),
            "DemoRecordError Display must be non-empty for {err:?}"
        );
        let dyn_err: &dyn Error = err;
        assert!(
            dyn_err.source().is_none(),
            "DemoRecordError leaf has no source"
        );
    }
}

#[test]
fn timedemo_stats_report_formatting_and_empty_inputs() {
    let stats = TimedemoStats {
        frames: 1262,
        elapsed_ms: 12_300.0,
        average_fps: 1262.0 * 1000.0 / 12_300.0,
        min_frame_ms: 4.5,
        max_frame_ms: 19.2,
        p99_frame_ms: 15.8,
    };
    assert_eq!(
        stats.format_q3_report(),
        "1262 frames, 12.3 seconds: 102.6 fps\n",
        "format_q3_report must match exact Quake III format"
    );

    let empty = TimedemoStats::from_frame_durations(&[]);
    assert_eq!(empty.frames, 0, "empty frames == 0");
    assert!(
        empty.elapsed_ms.abs() < f64::EPSILON
            && empty.average_fps.abs() < f64::EPSILON
            && empty.min_frame_ms.abs() < f64::EPSILON
            && empty.max_frame_ms.abs() < f64::EPSILON
            && empty.p99_frame_ms.abs() < f64::EPSILON,
        "empty TimedemoStats fields must all be 0.0"
    );
    assert!(
        percentile_ms(&[], 99).abs() < f64::EPSILON,
        "percentile on empty slice is 0.0"
    );
    assert!(
        frame_duration_stddev_ms(&[]).abs() < f64::EPSILON,
        "stddev on empty slice is 0.0"
    );
}

#[test]
fn timedemo_stats_percentile_stddev_and_sanitization() {
    let mut durations: Vec<f64> = (1_u32..=100).rev().map(f64::from).collect();
    let stats = TimedemoStats::from_frame_durations(&durations);
    assert_eq!(stats.frames, 100, "100 samples => 100 frames");
    assert!(
        (stats.elapsed_ms - 5050.0).abs() < 1e-9,
        "sum(1..=100) must equal 5050.0 ms, got {}",
        stats.elapsed_ms
    );
    assert!(
        (stats.average_fps - (100_000.0 / 5050.0)).abs() < 1e-9,
        "average_fps must equal frames * 1000 / elapsed_ms"
    );
    assert!(
        (stats.min_frame_ms - 1.0).abs() < 1e-9 && (stats.max_frame_ms - 100.0).abs() < 1e-9,
        "min/max must be 1.0 and 100.0"
    );
    assert!(
        (stats.p99_frame_ms - 99.0).abs() < 1e-9,
        "p99 of 1..=100 must be 99.0, got {}",
        stats.p99_frame_ms
    );
    assert!(
        (percentile_ms(&durations, 50) - 50.0).abs() < 1e-9
            && (percentile_ms(&durations, 95) - 95.0).abs() < 1e-9
            && (percentile_ms(&durations, 100) - 100.0).abs() < 1e-9,
        "p50/p95/p100 of 1..=100 must be 50/95/100"
    );

    durations.clear();
    durations.extend(std::iter::repeat_n(8.0, 197));
    durations.extend([12.0, 45.0, 90.0]);
    let spike = TimedemoStats::from_frame_durations(&durations);
    assert_eq!(spike.frames, 200, "200 frames");
    assert!(
        (spike.p99_frame_ms - 12.0).abs() < 1e-9,
        "p99 of 200 samples (rank 198) must be 12.0, got {}",
        spike.p99_frame_ms
    );

    let stddev = frame_duration_stddev_ms(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]);
    assert!(
        (stddev - 2.0).abs() < 1e-9,
        "population stddev must be 2.0, got {stddev}"
    );

    let dirty = TimedemoStats::from_frame_durations(&[f64::NAN, -5.0, f64::INFINITY, 10.0]);
    assert_eq!(dirty.frames, 4, "all 4 entries counted");
    assert!(
        dirty.min_frame_ms.abs() < 1e-9
            && (dirty.max_frame_ms - 10.0).abs() < 1e-9
            && (dirty.elapsed_ms - 10.0).abs() < 1e-9,
        "non-finite and negative durations sanitized to 0.0"
    );
}

#[test]
fn playback_driver_realtime_server_time_pacing_and_eof() {
    let demo_bytes = build_four_snapshot_realtime_demo();
    let mut driver = DemoPlaybackDriver::new(&demo_bytes, PlaybackMode::Realtime);
    assert_eq!(driver.mode(), PlaybackMode::Realtime, "mode is Realtime");
    assert_eq!(
        driver.state(),
        PlaybackState::WaitingForGamestate,
        "starts waiting for gamestate"
    );

    let step1 = must_ok(driver.step(0.0), "step gamestate");
    assert!(
        matches!(
            step1,
            PlaybackStep::Packet { ref outcome, .. } if outcome.received_gamestate
        ),
        "first step parses gamestate"
    );
    assert_eq!(
        driver.state(),
        PlaybackState::Primed,
        "Primed after gamestate"
    );

    let step2 = must_ok(driver.step(0.0), "step first snapshot");
    assert!(
        matches!(
            step2,
            PlaybackStep::Packet {
                server_time: 10_000,
                ..
            }
        ),
        "second step anchors server_time at 10_000"
    );
    assert_eq!(
        driver.state(),
        PlaybackState::Active,
        "Active after first snap"
    );

    let step3 = must_ok(driver.step(16.0), "step +16ms fetches snap 2");
    assert!(
        matches!(
            step3,
            PlaybackStep::Packet {
                sequence: 201,
                server_time: 10_016,
                ..
            }
        ),
        "crossing 10_000 reads snapshot 2 (seq 201)"
    );
    assert_eq!(
        must_ok(driver.step(16.0), "step to 10_032"),
        PlaybackStep::Waiting {
            server_time: 10_032,
            next_snapshot_time: 10_050,
        },
        "10_032 < 10_050 must wait"
    );
    assert_eq!(
        must_ok(driver.step(16.0), "step to 10_048"),
        PlaybackStep::Waiting {
            server_time: 10_048,
            next_snapshot_time: 10_050,
        },
        "10_048 < 10_050 must wait"
    );

    let step6 = must_ok(driver.step(16.0), "step to 10_064 fetches snap 3");
    assert!(
        matches!(
            step6,
            PlaybackStep::Packet {
                sequence: 202,
                server_time: 10_064,
                ..
            }
        ),
        "crossing 10_050 reads snapshot 3 (seq 202)"
    );
    let cg_snap = must_some(driver.current_cgame_snapshot(), "cgame snapshot available");
    assert_eq!(cg_snap.server_time, 10_100, "cgame snapshot matches snap 3");

    let _ = must_ok(driver.step(50.0), "fetch snap 4 (10_150)");
    let eof = must_ok(driver.step(100.0), "advance past final snapshot to EOF");
    assert!(
        matches!(eof, PlaybackStep::EndOfDemo(_)),
        "stepping past last snapshot yields EndOfDemo"
    );
    assert!(driver.is_finished(), "driver marks finished on EOF");
    assert!(
        matches!(
            must_ok(driver.step(16.0), "repeated step after EOF"),
            PlaybackStep::EndOfDemo(_)
        ),
        "repeated steps after EOF remain EndOfDemo"
    );
}

#[test]
fn playback_driver_advance_realtime_priming_and_hitch_catchup() {
    let demo_bytes = build_four_snapshot_realtime_demo();
    let mut driver = DemoPlaybackDriver::new(&demo_bytes, PlaybackMode::Realtime);

    let gs_steps = must_ok(driver.advance_realtime(0.0), "prime gamestate");
    assert_eq!(gs_steps.len(), 1, "gamestate priming reads 1 packet");

    let first_pair = must_ok(driver.advance_realtime(0.0), "prime first snapshot pair");
    assert_eq!(
        first_pair.len(),
        2,
        "priming into Active reads snap1 (10_000) and snap2 (10_050) for interpolation"
    );
    assert_eq!(
        driver.latest_snapshot_time(),
        Some(10_050),
        "latest snapshot after priming is 10_050"
    );

    let wait_step = must_ok(driver.advance_realtime(10.0), "10ms advance waits");
    assert_eq!(
        wait_step,
        vec![PlaybackStep::Waiting {
            server_time: 10_010,
            next_snapshot_time: 10_050,
        }],
        "10_010 < 10_050 returns single Waiting step"
    );

    let burst = must_ok(
        driver.advance_realtime(115.0),
        "115ms hitch catches up snap 3 and snap 4",
    );
    assert_eq!(
        burst.len(),
        2,
        "advancing from 10_010 to 10_125 consumes snaps at 10_100 and 10_150"
    );
    assert_eq!(
        driver.latest_snapshot_time(),
        Some(10_150),
        "caught up to 10_150"
    );
}

fn build_two_map_demo() -> Vec<u8> {
    let (baselines, b12, _) = sample_baselines();
    let ps_m1_a = sample_player_state(1_000, 1.0, 100);
    let ps_m1_b = sample_player_state(1_050, 2.0, 100);
    let ps_m2_a = sample_player_state(500, 5.0, 100);
    let entities = vec![b12];

    let mut rec = must_ok(DemoRecorder::start("level_change"), "start recorder");
    must_ok(
        rec.write_gamestate(10, 1, &[(0, "\\mapname\\q3dm1")], &baselines, 0, 111),
        "write map 1 gamestate",
    );
    let s1 = encode_snapshot_packet(&SnapshotSpec {
        reliable_ack: 2,
        nop_count: 0,
        commands: &[],
        server_time: 1_000,
        delta_offset: 0,
        snap_flags: 0,
        areamask: &[],
        old_ps: None,
        new_ps: &ps_m1_a,
        old_entities: &[],
        new_entities: &entities,
        baselines: &baselines,
    });
    let s2 = encode_snapshot_packet(&SnapshotSpec {
        reliable_ack: 3,
        nop_count: 0,
        commands: &[],
        server_time: 1_050,
        delta_offset: 1,
        snap_flags: 0,
        areamask: &[],
        old_ps: Some(&ps_m1_a),
        new_ps: &ps_m1_b,
        old_entities: &entities,
        new_entities: &entities,
        baselines: &baselines,
    });
    let s3 = encode_snapshot_packet(&SnapshotSpec {
        reliable_ack: 5,
        nop_count: 0,
        commands: &[],
        server_time: 500,
        delta_offset: 0,
        snap_flags: 0,
        areamask: &[],
        old_ps: None,
        new_ps: &ps_m2_a,
        old_entities: &[],
        new_entities: &entities,
        baselines: &baselines,
    });
    must_ok(rec.write_raw_message(10, &s1), "map 1 snap 1");
    must_ok(rec.write_raw_message(11, &s2), "map 1 snap 2");
    must_ok(
        rec.write_gamestate(20, 4, &[(0, "\\mapname\\q3dm2")], &baselines, 1, 222),
        "map 2 gamestate",
    );
    must_ok(rec.write_raw_message(20, &s3), "map 2 snap 1");
    rec.finish()
}

#[test]
fn playback_driver_fractional_clock_and_mid_demo_level_change() {
    let demo_bytes = build_two_map_demo();
    let mut driver = DemoPlaybackDriver::new(&demo_bytes, PlaybackMode::Realtime);
    let _ = must_ok(driver.step(0.0), "map 1 gamestate");
    let _ = must_ok(driver.step(0.0), "map 1 snap 1 (1000ms)");

    let third_50 = 50.0 / 3.0;
    let _ = must_ok(driver.step(third_50), "fetch map 1 snap 2 (1050ms)");
    assert_eq!(driver.server_time(), 1_016, "first 16.666ms -> 1016");
    assert!(
        matches!(
            must_ok(driver.step(third_50), "wait at 1033"),
            PlaybackStep::Waiting {
                server_time: 1_033,
                ..
            }
        ),
        "second 16.666ms accumulates to 1033"
    );

    let map2_gs = must_ok(
        driver.step(third_50),
        "third 16.666ms reaches 1050 -> map 2 gamestate",
    );
    assert!(
        matches!(
            map2_gs,
            PlaybackStep::Packet { ref outcome, .. } if outcome.received_gamestate
        ),
        "exact 50ms sum crosses 1050ms and reads second gamestate"
    );
    assert_eq!(
        driver.state(),
        PlaybackState::Primed,
        "second gamestate returns playback to Primed"
    );
    let map2_snap = must_ok(driver.step(0.0), "map 2 first snapshot re-anchors clock");
    assert!(
        matches!(
            map2_snap,
            PlaybackStep::Packet {
                server_time: 500,
                ..
            }
        ),
        "map 2 first snapshot re-anchors server_time to 500"
    );
    assert_eq!(driver.gamestates_received(), 2, "two gamestates parsed");
    assert_eq!(
        driver.parser().game_state.configstring(0),
        Some("\\mapname\\q3dm2"),
        "active map updated to q3dm2"
    );
}

#[test]
fn playback_driver_reports_demo_and_parse_errors() {
    let truncated = [0x01_u8, 0x02, 0x03];
    let mut driver = DemoPlaybackDriver::new(&truncated, PlaybackMode::Timedemo);
    let err = match driver.step(1.0) {
        Ok(step) => panic!("expected error on truncated stream, got {step:?}"),
        Err(err) => err,
    };
    assert!(
        matches!(
            err,
            DemoPlaybackError::Demo(DemoError::TruncatedHeader { .. })
        ),
        "expected TruncatedHeader demo error, got {err:?}"
    );
    assert!(!err.to_string().is_empty(), "Display must be non-empty");
    assert!(
        err.source().is_some(),
        "DemoPlaybackError::Demo exposes source()"
    );

    let mut bad_msg = new_bitstream_msg();
    bad_msg.write_long(0);
    bad_msg.write_byte(99);
    bad_msg.write_byte(SVC_EOF);
    let bad_payload = finalize_msg(&bad_msg);

    let mut rec = must_ok(DemoRecorder::start("bad_opcode"), "start recorder");
    must_ok(rec.notify_non_delta_snapshot(), "unlock gate");
    must_ok(rec.write_raw_message(1, &bad_payload), "write bad packet");
    let bad_demo = rec.finish();

    let mut parse_driver = DemoPlaybackDriver::new(&bad_demo, PlaybackMode::Timedemo);
    let parse_err = match parse_driver.step(1.0) {
        Ok(step) => panic!("expected ParseError, got {step:?}"),
        Err(err) => err,
    };
    assert_eq!(
        parse_err,
        DemoPlaybackError::Parse(ParseError::BadServerCommand(99)),
        "illegal svc opcode surfaces as ParseError::BadServerCommand(99)"
    );
    assert!(
        parse_err.source().is_some(),
        "DemoPlaybackError::Parse exposes source()"
    );
}

#[test]
fn resolve_demo_candidates_mirrors_cl_playdemo_and_walk_ext() {
    assert_eq!(
        DEMO_FALLBACK_PROTOCOLS,
        &[68, 71, 67, 66],
        "fallback protocol table matches Q3A/ioq3 protocols"
    );

    let bare = must_ok(resolve_demo_candidates("four", 68), "bare demo name");
    assert_eq!(
        bare,
        vec![
            "demos/four.dm_68".to_string(),
            "demos/four.dm_71".to_string(),
            "demos/four.dm_67".to_string(),
            "demos/four.dm_66".to_string(),
        ],
        "bare name walks preferred protocol then fallbacks"
    );

    let explicit = must_ok(
        resolve_demo_candidates("four.dm_68", 68),
        "explicit supported extension",
    );
    assert_eq!(
        explicit,
        vec!["demos/four.dm_68".to_string()],
        "explicit supported .dm_68 resolves directly"
    );

    let unsupported = must_ok(
        resolve_demo_candidates("four.dm_48", 68),
        "unsupported protocol retries stem",
    );
    assert_eq!(
        unsupported,
        vec![
            "demos/four.dm_68".to_string(),
            "demos/four.dm_71".to_string(),
            "demos/four.dm_67".to_string(),
            "demos/four.dm_66".to_string(),
        ],
        "unsupported .dm_48 strips extension and walks supported protocols"
    );

    assert!(
        matches!(
            resolve_demo_candidates("../four", 68),
            Err(DemoRecordError::InvalidDemoName(_))
        ),
        "path traversal rejected by resolve_demo_candidates"
    );
}

#[test]
fn baseq3_four_dm68_timedemo_all_1262_packets_if_present() {
    let Some(demo_bytes) = load_baseq3_four_dm68() else {
        return;
    };

    let mut driver = DemoPlaybackDriver::new(&demo_bytes, PlaybackMode::Timedemo);
    let mut last_server_time = i32::MIN;
    let mut step_packets = 0_u32;
    let mut end_stats = None;

    for idx in 0_u32..5_000 {
        let frame_ms = 5.0 + f64::from(idx % 10);
        match must_ok(driver.step(frame_ms), "step four.dm_68 packet") {
            PlaybackStep::Packet { outcome, .. } => {
                step_packets += 1;
                if outcome.received_gamestate {
                    last_server_time = i32::MIN;
                }
                assert!(
                    !outcome.dropped_invalid_snapshot,
                    "four.dm_68 packet #{step_packets} must not drop any snapshot"
                );
                if let Some(snap) = outcome.snapshot {
                    assert!(snap.valid, "every parsed four.dm_68 snapshot must be valid");
                    assert!(
                        snap.server_time >= last_server_time,
                        "four.dm_68 server_time must be monotonic ({} < {})",
                        snap.server_time,
                        last_server_time
                    );
                    last_server_time = snap.server_time;
                }
            }
            PlaybackStep::Waiting { .. } => {
                panic!("Timedemo mode must never return PlaybackStep::Waiting");
            }
            PlaybackStep::EndOfDemo(stats) => {
                end_stats = Some(stats);
                break;
            }
        }
    }

    let stats = must_some(end_stats, "four.dm_68 timedemo must reach EndOfDemo");
    assert_eq!(step_packets, 1262, "four.dm_68 has exactly 1,262 packets");
    assert_eq!(driver.packets_read(), 1262, "packets_read == 1,262");
    assert_eq!(stats.frames, 1262, "stats.frames == 1,262 (1 per packet)");
    assert_eq!(driver.gamestates_received(), 1, "1 gamestate packet");
    assert_eq!(driver.snapshots_parsed(), 1261, "1,261 valid snapshots");
    assert_eq!(driver.dropped_invalid_snapshots(), 0, "0 dropped snapshots");
    assert!(
        (stats.min_frame_ms - 5.0).abs() < 1e-9
            && (stats.max_frame_ms - 14.0).abs() < 1e-9
            && (stats.p99_frame_ms - 14.0).abs() < 1e-9,
        "deterministic min/max/p99 frame times match 5.0 / 14.0 / 14.0 ms"
    );
    let report = stats.format_q3_report();
    assert!(
        report.starts_with("1262 frames, ") && report.ends_with(" fps\n"),
        "Q3 report format matches specification, got {report:?}"
    );
    assert!(
        driver
            .parser()
            .game_state
            .configstring(0)
            .is_some_and(|cs| cs.contains("\\mapname\\")),
        "parsed four.dm_68 gamestate contains mapname in CS_SERVERINFO"
    );

    let mut wall_driver = DemoPlaybackDriver::new(&demo_bytes, PlaybackMode::Timedemo);
    let wall_stats = must_ok(wall_driver.run_timedemo(), "wall-clock run_timedemo");
    assert_eq!(wall_stats.frames, 1262, "wall-clock timedemo: 1,262 frames");
    assert!(
        wall_stats.elapsed_ms >= 0.0
            && wall_stats.min_frame_ms <= wall_stats.p99_frame_ms
            && wall_stats.p99_frame_ms <= wall_stats.max_frame_ms,
        "wall-clock timing invariants min <= p99 <= max hold"
    );
}

#[test]
fn baseq3_four_dm68_rerecord_raw_and_synthesized_slices_if_present() {
    let Some(demo_bytes) = load_baseq3_four_dm68() else {
        return;
    };

    let orig_packets = must_ok(
        DemoReader::new(&demo_bytes).read_all(),
        "read original four.dm_68 packets",
    );
    assert_eq!(orig_packets.len(), 1262, "four.dm_68 has 1,262 packets");
    let slice = &orig_packets[..32];

    // 1. Raw slice re-recording round-trips identically through DemoReader.
    let mut raw_rec = must_ok(DemoRecorder::start("four_slice_raw"), "start raw recorder");
    must_ok(
        raw_rec.set_write_gate(DemoWriteGate::Active),
        "enable active gate for raw slice re-recording",
    );
    for pkt in slice {
        must_ok(
            raw_rec.write_raw_message(pkt.sequence, &pkt.data),
            "re-record raw packet",
        );
    }
    let rerecorded_raw = raw_rec.finish();
    let roundtripped_raw = must_ok(
        DemoReader::new(&rerecorded_raw).read_all(),
        "DemoReader parses re-recorded four.dm_68 slice",
    );
    assert_eq!(
        roundtripped_raw, slice,
        "re-recorded four.dm_68 raw slice must round-trip identically through DemoReader"
    );

    // 2. Full CL_Record_f re-record: synthesize gamestate from parsed four.dm_68 state,
    //    then feed packets 1..32 through the demo_waiting gate (packet 1 is non-delta).
    let mut synth_parser = ClientMessageParser::new();
    let gs0 = must_ok(
        synth_parser.parse_server_message(&orig_packets[0].data, orig_packets[0].sequence),
        "parse four.dm_68 packet 0",
    );
    assert!(gs0.received_gamestate, "packet 0 is gamestate");

    let mut cl_rec = must_ok(
        DemoRecorder::start("four_slice_synth"),
        "start CL_Record_f recorder",
    );
    must_ok(
        cl_rec.set_server_command_sequence(synth_parser.server_command_sequence),
        "preserve serverCommandSequence",
    );
    must_ok(
        cl_rec.write_gamestate_from_cgame(
            orig_packets[0].sequence.wrapping_add(1),
            gs0.reliable_acknowledge,
            &synth_parser.game_state,
            &synth_parser.entity_baselines,
            synth_parser.client_num,
            synth_parser.checksum_feed,
        ),
        "write synthesized gamestate from four.dm_68",
    );
    for pkt in &orig_packets[1..32] {
        must_ok(
            cl_rec.write_raw_message(pkt.sequence, &pkt.data),
            "write four.dm_68 snapshot packet through demo_waiting gate",
        );
    }
    assert_eq!(
        cl_rec.write_gate(),
        Some(DemoWriteGate::Active),
        "four.dm_68 packet 1 non-delta snapshot automatically unlocks demo_waiting"
    );
    assert_eq!(
        cl_rec.messages_written(),
        32,
        "synthesized gamestate + 31 snapshots written"
    );

    let synth_demo = cl_rec.finish();
    let mut replay = DemoPlaybackDriver::new(&synth_demo, PlaybackMode::Timedemo);
    let replay_stats = must_ok(replay.run_timedemo(), "replay synthesized four.dm_68 slice");
    assert_eq!(replay_stats.frames, 32, "32 replayed packets");
    assert_eq!(replay.snapshots_parsed(), 31, "all 31 snapshots valid");
    assert_eq!(replay.dropped_invalid_snapshots(), 0, "0 dropped snapshots");
    assert_eq!(
        replay.parser().client_num,
        synth_parser.client_num,
        "client_num matches four.dm_68"
    );
    assert_eq!(
        replay.parser().checksum_feed,
        synth_parser.checksum_feed,
        "checksum_feed matches four.dm_68"
    );
    assert_eq!(
        replay.parser().game_state.configstring(0),
        synth_parser.game_state.configstring(0),
        "CS_SERVERINFO matches four.dm_68"
    );
    assert_eq!(
        replay.parser().game_state.configstring(1),
        synth_parser.game_state.configstring(1),
        "CS_SYSTEMINFO matches four.dm_68"
    );
}
