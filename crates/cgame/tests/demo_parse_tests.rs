use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use ioq3_cgame::cg_public::{
    CgameGameState, CgameSnapshot, MAX_CONFIGSTRINGS, MAX_ENTITIES_IN_SNAPSHOT, MAX_GAMESTATE_CHARS,
};
use ioq3_cgame::cg_vm::{CgameVmHost, CgameVmRuntime, DemoPlaybackMode, VmCvarState};
use ioq3_cgame::cl_parse::{
    ClientMessageParser, MAX_RELIABLE_COMMANDS, PACKET_BACKUP, PACKET_MASK, ParseError,
    ParsedSnapshot, SVC_BAD, SVC_BASELINE, SVC_CONFIGSTRING, SVC_DOWNLOAD, SVC_EOF, SVC_GAMESTATE,
    SVC_NOP, SVC_SERVERCOMMAND, SVC_SNAPSHOT,
};
use ioq3_cgame::demo::{
    DEMO_EOF_MARKER, DemoError, DemoPacket, DemoReader, DemoWriter, MAX_DEMO_MSGLEN,
};
use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, GENTITYNUM_BITS};
use ioq3_qcommon::msg::{Msg, UserCmd};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_renderer::types::{GlConfig, QHandle, RefDef, RefEntity, StereoFrame};

fn finalize_msg(msg: &Msg) -> Vec<u8> {
    let len = usize::try_from(msg.cursize()).unwrap_or(0);
    msg.data()[..len].to_vec()
}

fn new_bitstream_msg() -> Msg {
    let mut msg = Msg::new(MAX_DEMO_MSGLEN);
    msg.bitstream();
    msg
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

struct SnapshotEncodeSpec<'a> {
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

fn write_snapshot_command(msg: &mut Msg, spec: &SnapshotEncodeSpec<'_>) {
    msg.write_byte(SVC_SNAPSHOT);
    msg.write_long(spec.server_time);
    msg.write_byte(spec.delta_offset);
    msg.write_byte(spec.snap_flags);
    msg.write_byte(i32::try_from(spec.areamask.len()).unwrap_or(0));
    msg.write_data(spec.areamask);
    msg.write_delta_playerstate(spec.old_ps, spec.new_ps);
    write_entity_delta_list(msg, spec.old_entities, spec.new_entities, spec.baselines);
}

struct SyntheticDemoFixture {
    demo_bytes: Vec<u8>,
    baseline_12: EntityState,
    baseline_42: EntityState,
    ps1: PlayerState,
    ps2: PlayerState,
    ps3: PlayerState,
    snap1_entities: Vec<EntityState>,
    snap2_entities: Vec<EntityState>,
}

fn encode_synthetic_gamestate(baseline_12: &EntityState, baseline_42: &EntityState) -> Vec<u8> {
    let mut msg = new_bitstream_msg();
    msg.write_long(11);
    msg.write_byte(SVC_GAMESTATE);
    msg.write_long(7);
    msg.write_byte(SVC_CONFIGSTRING);
    msg.write_short(0);
    msg.write_big_string("\\mapname\\q3dm1\\sv_maxclients\\16");
    msg.write_byte(SVC_CONFIGSTRING);
    msg.write_short(1);
    msg.write_big_string("\\sv_serverid\\99");
    msg.write_byte(SVC_CONFIGSTRING);
    msg.write_short(20);
    msg.write_big_string("baseq3-1");

    let null_ent = EntityState::default();
    msg.write_byte(SVC_BASELINE);
    msg.write_delta_entity(&null_ent, Some(baseline_12), true);
    msg.write_byte(SVC_BASELINE);
    msg.write_delta_entity(&null_ent, Some(baseline_42), true);
    msg.write_byte(SVC_EOF);
    msg.write_long(3);
    msg.write_long(0x1234_5678);
    msg.write_byte(SVC_EOF);
    finalize_msg(&msg)
}

fn encode_packet_with_commands_and_snapshot(
    reliable_ack: i32,
    nop_count: usize,
    commands: &[(i32, &str)],
    snap: &SnapshotEncodeSpec<'_>,
) -> Vec<u8> {
    let mut msg = new_bitstream_msg();
    msg.write_long(reliable_ack);
    for _ in 0..nop_count {
        msg.write_byte(SVC_NOP);
    }
    for &(seq, text) in commands {
        msg.write_byte(SVC_SERVERCOMMAND);
        msg.write_long(seq);
        msg.write_string(text);
    }
    write_snapshot_command(&mut msg, snap);
    msg.write_byte(SVC_EOF);
    finalize_msg(&msg)
}

struct FixtureStates {
    baselines: Vec<EntityState>,
    baseline_12: EntityState,
    baseline_42: EntityState,
    ps1: PlayerState,
    ps2: PlayerState,
    ps3: PlayerState,
    snap1_entities: Vec<EntityState>,
    snap2_entities: Vec<EntityState>,
}

fn build_fixture_states() -> FixtureStates {
    let mut baselines = vec![EntityState::default(); 1024];
    let baseline_12 = EntityState {
        number: 12,
        e_type: 2,
        modelindex: 7,
        origin: [100.0, 200.0, 32.0],
        solid: 0x0010_0808,
        ..EntityState::default()
    };
    let baseline_42 = EntityState {
        number: 42,
        e_type: 1,
        weapon: 5,
        client_num: 1,
        ..EntityState::default()
    };
    baselines[12] = baseline_12;
    baselines[42] = baseline_42;

    let mut ps1 = PlayerState {
        command_time: 10_000,
        pm_type: 0,
        origin: [64.0, -128.0, 24.0],
        velocity: [320.0, 0.0, 12.5],
        viewangles: [10.0, 90.0, 0.0],
        client_num: 3,
        weapon: 3,
        gravity: 800,
        speed: 320,
        ..PlayerState::default()
    };
    ps1.stats[0] = 100;
    ps1.persistant[0] = 4;
    ps1.ammo[3] = 20;
    ps1.powerups[1] = 15_000;

    let snap1_entities = vec![
        EntityState {
            number: 5,
            e_type: 1,
            origin: [10.0, 20.0, 30.0],
            ..EntityState::default()
        },
        EntityState {
            number: 12,
            origin: [110.0, 200.0, 32.0],
            ..baseline_12
        },
        baseline_42,
        EntityState {
            number: 88,
            e_type: 3,
            event: 17,
            ..EntityState::default()
        },
    ];

    let mut ps2 = ps1;
    ps2.command_time = 10_050;
    ps2.origin = [80.0, -128.0, 24.0];
    ps2.ammo[3] = 19;

    let snap2_entities = vec![
        snap1_entities[0],
        EntityState {
            origin: [120.0, 205.0, 32.0],
            ..snap1_entities[1]
        },
        EntityState {
            number: 25,
            e_type: 4,
            modelindex: 9,
            ..EntityState::default()
        },
        snap1_entities[3],
    ];

    let mut ps3 = ps2;
    ps3.command_time = 10_250;
    ps3.stats[0] = 95;

    FixtureStates {
        baselines,
        baseline_12,
        baseline_42,
        ps1,
        ps2,
        ps3,
        snap1_entities,
        snap2_entities,
    }
}

fn build_synthetic_demo_fixture() -> SyntheticDemoFixture {
    let st = build_fixture_states();

    let pkt1 = encode_synthetic_gamestate(&st.baseline_12, &st.baseline_42);
    let pkt2 = encode_packet_with_commands_and_snapshot(
        12,
        1,
        &[(8, "print \"Match started\"")],
        &SnapshotEncodeSpec {
            server_time: 10_000,
            delta_offset: 0,
            snap_flags: 0x04,
            areamask: &[0xFF, 0x0F, 0x01, 0x80],
            old_ps: None,
            new_ps: &st.ps1,
            old_entities: &[],
            new_entities: &st.snap1_entities,
            baselines: &st.baselines,
        },
    );
    let pkt3 = encode_packet_with_commands_and_snapshot(
        13,
        0,
        &[
            (8, "print \"duplicate should be ignored\""),
            (9, "cp \"FIGHT!\""),
        ],
        &SnapshotEncodeSpec {
            server_time: 10_050,
            delta_offset: 1,
            snap_flags: 0x06,
            areamask: &[0xFF, 0x0F],
            old_ps: Some(&st.ps1),
            new_ps: &st.ps2,
            old_entities: &st.snap1_entities,
            new_entities: &st.snap2_entities,
            baselines: &st.baselines,
        },
    );
    let pkt4 = encode_packet_with_commands_and_snapshot(
        14,
        0,
        &[],
        &SnapshotEncodeSpec {
            server_time: 10_200,
            delta_offset: 1,
            snap_flags: 0,
            areamask: &[0x01],
            old_ps: Some(&st.ps2),
            new_ps: &st.ps2,
            old_entities: &st.snap2_entities,
            new_entities: &st.snap2_entities,
            baselines: &st.baselines,
        },
    );
    let pkt5 = encode_packet_with_commands_and_snapshot(
        15,
        0,
        &[],
        &SnapshotEncodeSpec {
            server_time: 10_250,
            delta_offset: 4,
            snap_flags: 0x02,
            areamask: &[0xAA],
            old_ps: Some(&st.ps2),
            new_ps: &st.ps3,
            old_entities: &st.snap2_entities,
            new_entities: &st.snap2_entities,
            baselines: &st.baselines,
        },
    );

    let mut writer = DemoWriter::new();
    let _ = writer.write_frame(100, &pkt1);
    let _ = writer.write_frame(101, &pkt2);
    let _ = writer.write_frame(102, &pkt3);
    let _ = writer.write_frame(105, &pkt4);
    let _ = writer.write_frame(106, &pkt5);

    SyntheticDemoFixture {
        demo_bytes: writer.finish(),
        baseline_12: st.baseline_12,
        baseline_42: st.baseline_42,
        ps1: st.ps1,
        ps2: st.ps2,
        ps3: st.ps3,
        snap1_entities: st.snap1_entities,
        snap2_entities: st.snap2_entities,
    }
}

#[test]
fn demo_writer_and_reader_round_trip_packets_and_eof() {
    let packets = vec![
        DemoPacket {
            sequence: 1,
            data: vec![0x10, 0x20, 0x30],
        },
        DemoPacket {
            sequence: 2,
            data: Vec::new(),
        },
        DemoPacket {
            sequence: -1,
            data: vec![0xAA],
        },
        DemoPacket {
            sequence: 99_999,
            data: vec![0x55; MAX_DEMO_MSGLEN],
        },
    ];

    let mut encoded = DemoWriter::encode_packets(&packets).expect("encode demo packets");
    // Append trailing bytes after the (-1, -1) EOF marker; reader must ignore them.
    encoded.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

    let mut reader = DemoReader::new(&encoded);
    assert!(!reader.is_eof(), "fresh reader should not be at EOF");
    assert_eq!(reader.position(), 0, "fresh reader starts at offset 0");

    let decoded = reader.read_all().expect("read all packets");
    assert_eq!(decoded, packets, "round-tripped packets must match");
    assert!(reader.is_eof(), "reader must report EOF after (-1, -1)");
    assert_eq!(
        reader.remaining(),
        4,
        "reader must stop right after the EOF marker and leave trailing bytes unread"
    );
    assert_eq!(
        reader.next_packet(),
        Ok(None),
        "subsequent next_packet calls after EOF stay at Ok(None)"
    );

    let iter_decoded: Vec<DemoPacket> = DemoReader::new(&encoded)
        .collect::<Result<Vec<_>, _>>()
        .expect("iterator yields all packets");
    assert_eq!(iter_decoded, packets, "iterator must match read_all");
}

#[test]
fn demo_reader_handles_empty_and_clean_eof_without_marker() {
    let mut empty_reader = DemoReader::new(&[]);
    assert_eq!(
        empty_reader.next_packet(),
        Ok(None),
        "empty input is clean EOF"
    );
    assert!(empty_reader.is_eof(), "empty input marks EOF");

    let mut writer = DemoWriter::new();
    writer.write_frame(7, &[1, 2, 3]).expect("write frame");
    let raw_without_eof = writer.into_bytes();

    let mut reader = DemoReader::new(&raw_without_eof);
    let first = reader
        .next_packet()
        .expect("read packet")
        .expect("one packet present");
    assert_eq!(first.sequence, 7, "sequence matches");
    assert_eq!(first.data, vec![1, 2, 3], "payload matches");
    assert_eq!(
        reader.next_packet(),
        Ok(None),
        "clean end of buffer returns Ok(None)"
    );
}

#[test]
fn demo_reader_and_writer_reject_invalid_and_truncated_inputs() {
    for len in 1..8 {
        let buf = vec![0_u8; len];
        let err = DemoReader::new(&buf).next_packet();
        assert_eq!(
            err,
            Err(DemoError::TruncatedHeader {
                available: len,
                expected: 8,
            }),
            "header of {len} bytes must fail with TruncatedHeader"
        );
    }

    let neg_cases = [
        (0_i32, -1_i32),
        (5_i32, -1_i32),
        (-1_i32, -2_i32),
        (10_i32, i32::MIN),
    ];
    for (seq, msg_len) in neg_cases {
        let mut raw = Vec::new();
        raw.extend_from_slice(&seq.to_le_bytes());
        raw.extend_from_slice(&msg_len.to_le_bytes());
        assert_eq!(
            DemoReader::new(&raw).next_packet(),
            Err(DemoError::InvalidMessageLength(msg_len)),
            "negative length ({seq}, {msg_len}) must be rejected"
        );
    }

    let huge_cases = [
        i32::try_from(MAX_DEMO_MSGLEN + 1).expect("fits i32"),
        i32::MAX,
    ];
    for huge in huge_cases {
        let mut raw = Vec::new();
        raw.extend_from_slice(&1_i32.to_le_bytes());
        raw.extend_from_slice(&huge.to_le_bytes());
        assert_eq!(
            DemoReader::new(&raw).next_packet(),
            Err(DemoError::MessageTooLarge {
                length: usize::try_from(huge).expect("positive"),
                max: MAX_DEMO_MSGLEN,
            }),
            "oversized length {huge} must fail without allocating"
        );
    }

    let mut trunc_payload = Vec::new();
    trunc_payload.extend_from_slice(&12_i32.to_le_bytes());
    trunc_payload.extend_from_slice(&32_i32.to_le_bytes());
    trunc_payload.extend_from_slice(&[0_u8; 10]);
    assert_eq!(
        DemoReader::new(&trunc_payload).next_packet(),
        Err(DemoError::TruncatedPayload {
            expected: 32,
            available: 10,
        }),
        "truncated payload must fail"
    );

    let iter_results: Vec<_> = DemoReader::new(&trunc_payload).collect();
    assert_eq!(
        iter_results.len(),
        1,
        "iterator must stop after yielding one error"
    );
    assert!(
        iter_results[0].is_err(),
        "iterator must yield the underlying DemoError"
    );

    let mut writer = DemoWriter::new();
    let oversized = vec![0_u8; MAX_DEMO_MSGLEN + 1];
    assert_eq!(
        writer.write_frame(1, &oversized),
        Err(DemoError::MessageTooLarge {
            length: MAX_DEMO_MSGLEN + 1,
            max: MAX_DEMO_MSGLEN,
        }),
        "DemoWriter must reject payloads exceeding MAX_DEMO_MSGLEN"
    );

    assert_eq!(DEMO_EOF_MARKER, -1, "EOF sentinel is -1");
    for err in [
        DemoError::TruncatedHeader {
            available: 3,
            expected: 8,
        },
        DemoError::InvalidMessageLength(-5),
        DemoError::MessageTooLarge {
            length: 20_000,
            max: MAX_DEMO_MSGLEN,
        },
        DemoError::TruncatedPayload {
            expected: 16,
            available: 4,
        },
    ] {
        assert!(!err.to_string().is_empty(), "Display must be non-empty");
        let _: &dyn std::error::Error = &err;
    }
}

#[test]
fn protocol_constants_match_qcommon_h() {
    assert_eq!(SVC_BAD, 0, "SVC_BAD");
    assert_eq!(SVC_NOP, 1, "SVC_NOP");
    assert_eq!(SVC_GAMESTATE, 2, "SVC_GAMESTATE");
    assert_eq!(SVC_CONFIGSTRING, 3, "SVC_CONFIGSTRING");
    assert_eq!(SVC_BASELINE, 4, "SVC_BASELINE");
    assert_eq!(SVC_SERVERCOMMAND, 5, "SVC_SERVERCOMMAND");
    assert_eq!(SVC_DOWNLOAD, 6, "SVC_DOWNLOAD");
    assert_eq!(SVC_SNAPSHOT, 7, "SVC_SNAPSHOT");
    assert_eq!(SVC_EOF, 8, "SVC_EOF");
    assert_eq!(PACKET_BACKUP, 32, "PACKET_BACKUP");
    assert_eq!(PACKET_MASK, 31, "PACKET_MASK");
    assert_eq!(MAX_RELIABLE_COMMANDS, 64, "MAX_RELIABLE_COMMANDS");
}

#[test]
fn synthetic_dm68_gamestate_and_full_snapshot_parse_correctly() {
    let fx = build_synthetic_demo_fixture();
    let packets = DemoReader::new(&fx.demo_bytes)
        .read_all()
        .expect("read synthetic demo");
    assert_eq!(packets.len(), 5, "five demo packets expected");

    let mut parser = ClientMessageParser::new();

    // Packet 1: gamestate
    let out1 = parser
        .parse_server_message(&packets[0].data, packets[0].sequence)
        .expect("parse gamestate");
    assert_eq!(out1.reliable_acknowledge, 11, "reliableAcknowledge");
    assert!(out1.received_gamestate, "gamestate flag set");
    assert!(out1.snapshot.is_none(), "no snapshot in gamestate packet");
    assert_eq!(parser.client_num, 3, "clientNum parsed");
    assert_eq!(parser.checksum_feed, 0x1234_5678, "checksumFeed parsed");
    assert_eq!(parser.server_command_sequence, 7, "initial cmd seq");
    assert_eq!(
        parser.game_state.configstring(0),
        Some("\\mapname\\q3dm1\\sv_maxclients\\16"),
        "CS_SERVERINFO matches"
    );
    assert_eq!(
        parser.game_state.configstring(1),
        Some("\\sv_serverid\\99"),
        "CS_SYSTEMINFO matches"
    );
    assert_eq!(
        parser.game_state.configstring(20),
        Some("baseq3-1"),
        "CS_GAME_VERSION matches"
    );
    assert_eq!(parser.entity_baselines[12], fx.baseline_12, "baseline 12");
    assert_eq!(parser.entity_baselines[42], fx.baseline_42, "baseline 42");

    // Packet 2: nop + serverCommand(8) + uncompressed snapshot 101
    let out2 = parser
        .parse_server_message(&packets[1].data, packets[1].sequence)
        .expect("parse uncompressed snapshot");
    assert_eq!(out2.nop_count, 1, "one SVC_NOP counted");
    assert_eq!(
        out2.server_commands,
        vec![(8, "print \"Match started\"".to_string())],
        "command 8 accepted"
    );
    let snap1 = out2.snapshot.expect("valid uncompressed snapshot");
    assert!(snap1.valid, "snapshot 101 is valid");
    assert_eq!(snap1.message_num, 101, "message_num");
    assert_eq!(snap1.delta_num, -1, "uncompressed delta_num is -1");
    assert_eq!(snap1.server_time, 10_000, "server_time");
    assert_eq!(snap1.snap_flags, 0x04, "snap_flags");
    assert_eq!(
        &snap1.areamask[..4],
        &[0xFF, 0x0F, 0x01, 0x80],
        "areamask bytes"
    );
    assert_eq!(snap1.ps, fx.ps1, "playerstate 1 matches exactly");
    assert_eq!(
        snap1.entities, fx.snap1_entities,
        "snapshot 1 entities match"
    );
}

#[test]
fn synthetic_dm68_delta_snapshots_and_missing_delta_recovery() {
    let fx = build_synthetic_demo_fixture();
    let packets = DemoReader::new(&fx.demo_bytes)
        .read_all()
        .expect("read synthetic demo");

    let mut parser = ClientMessageParser::new();
    parser
        .parse_server_message(&packets[0].data, packets[0].sequence)
        .expect("gamestate");
    parser
        .parse_server_message(&packets[1].data, packets[1].sequence)
        .expect("snapshot 101");

    // Packet 3: duplicate cmd(8) ignored, cmd(9) accepted, delta snapshot 102
    let out3 = parser
        .parse_server_message(&packets[2].data, packets[2].sequence)
        .expect("parse delta snapshot 102");
    assert_eq!(
        out3.server_commands,
        vec![(9, "cp \"FIGHT!\"".to_string())],
        "duplicate command 8 skipped and command 9 accepted"
    );
    assert_eq!(
        parser.server_command(8),
        Some("print \"Match started\""),
        "original command 8 preserved"
    );
    assert_eq!(
        parser.server_command(9),
        Some("cp \"FIGHT!\""),
        "command 9 retrievable"
    );
    let snap2 = out3.snapshot.expect("valid delta snapshot 102");
    assert!(snap2.valid, "snapshot 102 valid");
    assert_eq!(snap2.delta_num, 101, "delta_num is 101");
    assert_eq!(snap2.ps, fx.ps2, "delta playerstate 2 reconstructed");
    assert_eq!(
        snap2.entities, fx.snap2_entities,
        "delta entities reconstructed (unchanged, delta, added, removed, tail)"
    );

    // Packet 4: invalid delta from missing packet 104
    let out4 = parser
        .parse_server_message(&packets[3].data, packets[3].sequence)
        .expect("invalid delta frame parses cleanly and drops");
    assert!(out4.snapshot.is_none(), "invalid delta returns None");
    assert!(
        out4.dropped_invalid_snapshot,
        "dropped_invalid_snapshot flagged"
    );
    assert_eq!(
        parser.latest_snapshot().map(|s| s.message_num),
        Some(102),
        "latest snapshot unchanged after invalid delta"
    );

    // Packet 5: valid delta from 102 (offset 4)
    let out5 = parser
        .parse_server_message(&packets[4].data, packets[4].sequence)
        .expect("parse delta snapshot 106 from 102");
    let snap3 = out5.snapshot.expect("valid delta snapshot 106");
    assert_eq!(snap3.message_num, 106, "message_num 106");
    assert_eq!(snap3.delta_num, 102, "delta_num 102");
    assert_eq!(snap3.ps, fx.ps3, "playerstate 3 reconstructed");
    assert_eq!(
        snap3.entities, fx.snap2_entities,
        "entities carried forward"
    );
    assert!(
        parser.snapshot(103).is_none()
            && parser.snapshot(104).is_none()
            && parser.snapshot(105).is_none(),
        "skipped sequence slots invalidated"
    );

    // Convert ParsedSnapshot -> CgameSnapshot
    let cg_snap: CgameSnapshot = snap3.to_cgame_snapshot(parser.server_command_sequence);
    assert_eq!(cg_snap.snap_flags, snap3.snap_flags, "snap_flags forwarded");
    assert_eq!(
        cg_snap.server_time, snap3.server_time,
        "server_time forwarded"
    );
    assert_eq!(cg_snap.areamask, snap3.areamask, "areamask forwarded");
    assert_eq!(cg_snap.ps, snap3.ps, "ps forwarded");
    assert_eq!(cg_snap.entities, snap3.entities, "entities forwarded");
    assert_eq!(
        cg_snap.server_command_sequence, 9,
        "server_command_sequence forwarded"
    );
}

#[test]
fn second_gamestate_resets_prior_baselines_and_snapshots() {
    let fx = build_synthetic_demo_fixture();
    let packets = DemoReader::new(&fx.demo_bytes)
        .read_all()
        .expect("read synthetic demo");

    let mut parser = ClientMessageParser::default();
    parser
        .parse_server_message(&packets[0].data, packets[0].sequence)
        .expect("first gamestate");
    parser
        .parse_server_message(&packets[1].data, packets[1].sequence)
        .expect("first snapshot");
    assert!(parser.latest_snapshot().is_some(), "snapshot buffered");

    // Second gamestate with a different map and no baselines
    let mut gs2 = new_bitstream_msg();
    gs2.write_long(20);
    gs2.write_byte(SVC_GAMESTATE);
    gs2.write_long(50);
    gs2.write_byte(SVC_CONFIGSTRING);
    gs2.write_short(0);
    gs2.write_big_string("\\mapname\\q3dm17");
    gs2.write_byte(SVC_EOF);
    gs2.write_long(7);
    gs2.write_long(0x0000_BEEF);
    gs2.write_byte(SVC_EOF);

    let out = parser
        .parse_server_message(&finalize_msg(&gs2), 200)
        .expect("second gamestate");
    assert!(out.received_gamestate, "second gamestate flagged");
    assert_eq!(parser.client_num, 7, "new clientNum");
    assert_eq!(parser.checksum_feed, 0x0000_BEEF, "new checksumFeed");
    assert_eq!(
        parser.game_state.configstring(0),
        Some("\\mapname\\q3dm17"),
        "new mapname"
    );
    assert_eq!(
        parser.game_state.configstring(1),
        Some(""),
        "old configstring 1 cleared"
    );
    assert_eq!(
        parser.entity_baselines[12],
        EntityState::default(),
        "old baseline 12 cleared"
    );
    assert!(
        parser.latest_snapshot().is_none() && parser.snapshot(101).is_none(),
        "old snapshots cleared"
    );
}

#[test]
fn to_cgame_snapshot_truncates_entities_to_max_entities_in_snapshot() {
    let entities: Vec<EntityState> = (0..300)
        .map(|i| EntityState {
            number: i,
            ..EntityState::default()
        })
        .collect();
    let snap = ParsedSnapshot {
        valid: true,
        server_time: 5000,
        entities,
        ..ParsedSnapshot::default()
    };
    let cg_snap = snap.to_cgame_snapshot(42);
    assert_eq!(
        cg_snap.entities.len(),
        MAX_ENTITIES_IN_SNAPSHOT,
        "entities must truncate to MAX_ENTITIES_IN_SNAPSHOT (256)"
    );
    assert_eq!(cg_snap.entities[0].number, 0, "first entity preserved");
    assert_eq!(
        cg_snap.entities[MAX_ENTITIES_IN_SNAPSHOT - 1].number,
        255,
        "last kept entity is 255"
    );
    assert_eq!(
        cg_snap.server_command_sequence, 42,
        "server_command_sequence preserved"
    );
}

#[test]
fn snapshot_ring_buffer_wraps_after_packet_backup() {
    let mut parser = ClientMessageParser::new();
    let baselines = vec![EntityState::default(); 1024];

    for seq in 1..=33_i32 {
        let mut msg = new_bitstream_msg();
        msg.write_long(0);
        let ps = PlayerState {
            command_time: seq * 50,
            ..PlayerState::default()
        };
        write_snapshot_command(
            &mut msg,
            &SnapshotEncodeSpec {
                server_time: seq * 50,
                delta_offset: 0,
                snap_flags: 0,
                areamask: &[],
                old_ps: None,
                new_ps: &ps,
                old_entities: &[],
                new_entities: &[],
                baselines: &baselines,
            },
        );
        msg.write_byte(SVC_EOF);
        let out = parser
            .parse_server_message(&finalize_msg(&msg), seq)
            .expect("parse uncompressed snapshot");
        assert!(out.snapshot.is_some(), "snapshot {seq} valid");
    }

    assert!(
        parser.snapshot(1).is_none(),
        "snapshot 1 must be evicted once snapshot 33 occupies slot 1"
    );
    assert!(
        parser.snapshot(2).is_some(),
        "snapshot 2 must still be present in ring buffer"
    );
    assert!(
        parser.snapshot(33).is_some(),
        "snapshot 33 must be present in ring buffer"
    );

    let mut msg = new_bitstream_msg();
    msg.write_long(0);
    let default_ps = PlayerState::default();
    write_snapshot_command(
        &mut msg,
        &SnapshotEncodeSpec {
            server_time: 34 * 50,
            delta_offset: 33,
            snap_flags: 0,
            areamask: &[],
            old_ps: None,
            new_ps: &default_ps,
            old_entities: &[],
            new_entities: &[],
            baselines: &baselines,
        },
    );
    msg.write_byte(SVC_EOF);
    let out = parser
        .parse_server_message(&finalize_msg(&msg), 34)
        .expect("stale delta parses and drops cleanly");
    assert!(
        out.snapshot.is_none() && out.dropped_invalid_snapshot,
        "delta against wrapped-over snapshot 1 must be dropped"
    );
}

#[test]
fn parser_rejects_bad_opcodes_and_truncated_headers() {
    let mut parser = ClientMessageParser::new();

    assert_eq!(
        parser.parse_server_message(&[], 1),
        Err(ParseError::ReadPastEnd),
        "empty payload must fail with ReadPastEnd"
    );

    let mut msg = new_bitstream_msg();
    msg.write_long(0);
    assert_eq!(
        parser.parse_server_message(&finalize_msg(&msg), 1),
        Err(ParseError::ReadPastEnd),
        "missing SVC_EOF must fail with ReadPastEnd"
    );

    for bad_cmd in [SVC_BAD, 99, 255] {
        let mut bad = new_bitstream_msg();
        bad.write_long(0);
        bad.write_byte(bad_cmd);
        assert_eq!(
            parser.parse_server_message(&finalize_msg(&bad), 1),
            Err(ParseError::BadServerCommand(bad_cmd)),
            "bad command {bad_cmd} must fail with BadServerCommand"
        );
    }

    let mut dl = new_bitstream_msg();
    dl.write_long(0);
    dl.write_byte(SVC_DOWNLOAD);
    assert_eq!(
        parser.parse_server_message(&finalize_msg(&dl), 1),
        Err(ParseError::UnsupportedDownload),
        "SVC_DOWNLOAD must return UnsupportedDownload"
    );

    let mut trunc_cmd = new_bitstream_msg();
    trunc_cmd.write_long(0);
    trunc_cmd.write_byte(SVC_SERVERCOMMAND);
    trunc_cmd.write_long(1);
    assert_eq!(
        parser.parse_server_message(&finalize_msg(&trunc_cmd), 1),
        Err(ParseError::ReadPastEnd),
        "truncated server command must fail with ReadPastEnd"
    );

    for err in [
        ParseError::ReadPastEnd,
        ParseError::BadServerCommand(99),
        ParseError::BadGamestateCommand(7),
        ParseError::ConfigstringOutOfRange(1024),
        ParseError::GamestateCharsExceeded,
        ParseError::BaselineOutOfRange(1024),
        ParseError::InvalidAreaMaskLength(64),
        ParseError::UnsupportedDownload,
    ] {
        assert!(!err.to_string().is_empty(), "Display must be non-empty");
        let _: &dyn std::error::Error = &err;
    }
}

#[test]
fn parser_rejects_malformed_gamestates_and_snapshots() {
    let mut parser = ClientMessageParser::new();

    let mut bad_gamestate = new_bitstream_msg();
    bad_gamestate.write_long(0);
    bad_gamestate.write_byte(SVC_GAMESTATE);
    bad_gamestate.write_long(0);
    bad_gamestate.write_byte(SVC_SNAPSHOT);
    assert_eq!(
        parser.parse_server_message(&finalize_msg(&bad_gamestate), 1),
        Err(ParseError::BadGamestateCommand(SVC_SNAPSHOT)),
        "unexpected command inside gamestate must fail"
    );

    for bad_idx in [-1_i32, i32::try_from(MAX_CONFIGSTRINGS).expect("fits i32")] {
        let mut bad_cfg = new_bitstream_msg();
        bad_cfg.write_long(0);
        bad_cfg.write_byte(SVC_GAMESTATE);
        bad_cfg.write_long(0);
        bad_cfg.write_byte(SVC_CONFIGSTRING);
        bad_cfg.write_short(bad_idx);
        assert_eq!(
            parser.parse_server_message(&finalize_msg(&bad_cfg), 1),
            Err(ParseError::ConfigstringOutOfRange(bad_idx)),
            "configstring index {bad_idx} must fail"
        );
    }

    let mut big_gamestate = Msg::new(MAX_DEMO_MSGLEN * 2);
    big_gamestate.bitstream();
    big_gamestate.write_long(0);
    big_gamestate.write_byte(SVC_GAMESTATE);
    big_gamestate.write_long(0);
    let chunk = "A".repeat(4000);
    for idx in 0..5 {
        big_gamestate.write_byte(SVC_CONFIGSTRING);
        big_gamestate.write_short(idx);
        big_gamestate.write_big_string(&chunk);
    }
    big_gamestate.write_byte(SVC_EOF);
    big_gamestate.write_long(0);
    big_gamestate.write_long(0);
    big_gamestate.write_byte(SVC_EOF);
    assert_eq!(
        parser.parse_server_message(&finalize_msg(&big_gamestate), 1),
        Err(ParseError::GamestateCharsExceeded),
        "exceeding MAX_GAMESTATE_CHARS ({MAX_GAMESTATE_CHARS}) must fail"
    );

    let mut trunc_gamestate = new_bitstream_msg();
    trunc_gamestate.write_long(0);
    trunc_gamestate.write_byte(SVC_GAMESTATE);
    trunc_gamestate.write_long(0);
    trunc_gamestate.write_byte(SVC_EOF);
    trunc_gamestate.write_long(1);
    assert_eq!(
        parser.parse_server_message(&finalize_msg(&trunc_gamestate), 1),
        Err(ParseError::ReadPastEnd),
        "truncated gamestate must fail with ReadPastEnd"
    );

    for bad_area_len in [33_i32, 255_i32] {
        let mut bad_snap = new_bitstream_msg();
        bad_snap.write_long(0);
        bad_snap.write_byte(SVC_SNAPSHOT);
        bad_snap.write_long(1000);
        bad_snap.write_byte(0);
        bad_snap.write_byte(0);
        bad_snap.write_byte(bad_area_len);
        assert_eq!(
            parser.parse_server_message(&finalize_msg(&bad_snap), 1),
            Err(ParseError::InvalidAreaMaskLength(bad_area_len)),
            "areamask length {bad_area_len} must fail"
        );
    }

    let mut trunc_snap = new_bitstream_msg();
    trunc_snap.write_long(0);
    trunc_snap.write_byte(SVC_SNAPSHOT);
    trunc_snap.write_long(1000);
    trunc_snap.write_byte(0);
    trunc_snap.write_byte(0);
    trunc_snap.write_byte(2);
    trunc_snap.write_data(&[0x01, 0x02]);
    trunc_snap.write_delta_playerstate(None, &PlayerState::default());
    assert_eq!(
        parser.parse_server_message(&finalize_msg(&trunc_snap), 1),
        Err(ParseError::ReadPastEnd),
        "truncated snapshot must fail with ReadPastEnd"
    );
}

fn collect_baseq3_dm68_demos(basedir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut demo_sources = Vec::new();

    let loose_demos = basedir.join("demos");
    if loose_demos.is_dir()
        && let Ok(entries) = fs::read_dir(&loose_demos)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("dm_68")
                && let Ok(bytes) = fs::read(&path)
            {
                demo_sources.push((path.display().to_string(), bytes));
            }
        }
    }

    if let Ok(paks) = PakSet::open(basedir)
        && let Ok(Some(bytes)) = paks.read_file("demos/four.dm_68")
    {
        demo_sources.push(("pak:demos/four.dm_68".to_string(), bytes));
    }

    demo_sources
}

#[test]
fn baseq3_dm68_demo_parses_completely_if_present() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!(
            "skipping baseq3 .dm_68 asset test: {} missing",
            basedir.display()
        );
        return;
    }

    let demo_sources = collect_baseq3_dm68_demos(basedir);
    if demo_sources.is_empty() {
        eprintln!(
            "skipping baseq3 .dm_68 asset test: no *.dm_68 files found in {}",
            basedir.display()
        );
        return;
    }

    for (name, raw_bytes) in demo_sources {
        let packets = DemoReader::new(&raw_bytes)
            .read_all()
            .unwrap_or_else(|e| panic!("failed reading {name}: {e}"));
        assert!(
            !packets.is_empty(),
            "{name}: expected at least one demo packet"
        );

        let reencoded = DemoWriter::encode_packets(&packets).expect("re-encode demo packets");
        assert_eq!(
            reencoded, raw_bytes,
            "{name}: DemoWriter output must round-trip byte-for-byte with original .dm_68"
        );

        let mut parser = ClientMessageParser::new();
        let mut gamestate_count = 0_usize;
        let mut valid_snapshots = 0_usize;
        let mut max_entities = 0_usize;
        let mut last_server_time = i32::MIN;
        let mut first_valid_cg_snap: Option<CgameSnapshot> = None;

        for (idx, packet) in packets.iter().enumerate() {
            let outcome = parser
                .parse_server_message(&packet.data, packet.sequence)
                .unwrap_or_else(|e| {
                    panic!(
                        "{name}: packet #{idx} (seq={}, len={}) failed to parse: {e}",
                        packet.sequence,
                        packet.data.len()
                    )
                });

            if outcome.received_gamestate {
                gamestate_count += 1;
                last_server_time = i32::MIN;
            }
            if let Some(snap) = outcome.snapshot {
                assert!(snap.valid, "{name}: returned snapshot must be valid");
                assert!(
                    snap.server_time >= last_server_time,
                    "{name}: server_time moved backwards ({} < {}) at packet #{idx}",
                    snap.server_time,
                    last_server_time
                );
                last_server_time = snap.server_time;
                max_entities = max_entities.max(snap.entities.len());
                valid_snapshots += 1;

                if first_valid_cg_snap.is_none() {
                    first_valid_cg_snap =
                        Some(snap.to_cgame_snapshot(parser.server_command_sequence));
                }
            }
        }

        assert!(
            gamestate_count >= 1,
            "{name}: expected at least one SVC_GAMESTATE"
        );
        assert!(
            valid_snapshots > 10,
            "{name}: expected multiple valid snapshots, got {valid_snapshots}"
        );
        assert!(max_entities > 0, "{name}: expected snapshots with entities");

        let gs: &CgameGameState = &parser.game_state;
        let server_info = gs.configstring(0).unwrap_or("");
        assert!(
            server_info.contains("\\mapname\\"),
            "{name}: CS_SERVERINFO should include mapname, got {server_info:?}"
        );
        let system_info = gs.configstring(1).unwrap_or("");
        assert!(
            system_info.contains("\\sv_serverid\\"),
            "{name}: CS_SYSTEMINFO should include sv_serverid, got {system_info:?}"
        );

        let cg_snap = first_valid_cg_snap.expect("converted first snapshot");
        assert!(
            cg_snap.server_time > 0,
            "{name}: converted CgameSnapshot should have positive server_time"
        );
    }
}

struct DemoPlaybackHost {
    paks: PakSet,
    game_state: CgameGameState,
    snapshots: HashMap<i32, CgameSnapshot>,
    latest_snap_num: i32,
    latest_snap_time: i32,
    cvars: HashMap<String, VmCvarState>,
    cvar_handles: HashMap<i32, String>,
    next_cvar_handle: i32,
    next_handle: i32,
    files: HashMap<i32, (Vec<u8>, usize)>,
    next_file_handle: i32,
    ref_defs: Vec<RefDef>,
    ref_entities: Vec<RefEntity>,
    world_maps: Vec<String>,
    errors: Vec<String>,
}

impl DemoPlaybackHost {
    fn new(paks: PakSet, game_state: CgameGameState) -> Self {
        Self {
            paks,
            game_state,
            snapshots: HashMap::new(),
            latest_snap_num: 0,
            latest_snap_time: 0,
            cvars: HashMap::new(),
            cvar_handles: HashMap::new(),
            next_cvar_handle: 1,
            next_handle: 1,
            files: HashMap::new(),
            next_file_handle: 1,
            ref_defs: Vec::new(),
            ref_entities: Vec::new(),
            world_maps: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn alloc_handle(&mut self) -> QHandle {
        let h = self.next_handle;
        self.next_handle += 1;
        QHandle::new(h)
    }
}

impl CgameVmHost for DemoPlaybackHost {
    fn print(&mut self, _text: &str) {}

    fn error(&mut self, text: &str) {
        self.errors.push(text.to_string());
    }

    fn milliseconds(&self) -> i32 {
        self.latest_snap_time
    }

    fn cvar_register(&mut self, name: &str, default_value: &str, _flags: i32) -> VmCvarState {
        if let Some(existing) = self.cvars.get(name) {
            return existing.clone();
        }
        let handle = self.next_cvar_handle;
        self.next_cvar_handle += 1;
        let state = VmCvarState {
            handle,
            modification_count: 1,
            value: default_value.parse::<f32>().unwrap_or(0.0),
            integer: default_value.parse::<i32>().unwrap_or(0),
            string: default_value.to_string(),
        };
        self.cvar_handles.insert(handle, name.to_string());
        self.cvars.insert(name.to_string(), state.clone());
        state
    }

    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState> {
        let name = self.cvar_handles.get(&handle)?;
        self.cvars.get(name).cloned()
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        let handle = if let Some(existing) = self.cvars.get(name) {
            existing.handle
        } else {
            let h = self.next_cvar_handle;
            self.next_cvar_handle += 1;
            self.cvar_handles.insert(h, name.to_string());
            h
        };
        self.cvars.insert(
            name.to_string(),
            VmCvarState {
                handle,
                modification_count: 2,
                value: value.parse::<f32>().unwrap_or(0.0),
                integer: value.parse::<i32>().unwrap_or(0),
                string: value.to_string(),
            },
        );
    }

    fn cvar_variable_string(&self, name: &str) -> String {
        self.cvars
            .get(name)
            .map_or_else(String::new, |c| c.string.clone())
    }

    fn argc(&self) -> i32 {
        0
    }

    fn argv(&self, _index: i32) -> String {
        String::new()
    }

    fn send_console_command(&mut self, _text: &str) {}
    fn add_command(&mut self, _cmd_name: &str) {}
    fn send_client_command(&mut self, _text: &str) {}

    fn fs_fopen_file(&mut self, path: &str, _mode: i32) -> (i32, i32) {
        let Ok(Some(data)) = self.paks.read_file(path) else {
            return (0, 0);
        };
        let len = i32::try_from(data.len()).unwrap_or(i32::MAX);
        let handle = self.next_file_handle;
        self.next_file_handle += 1;
        self.files.insert(handle, (data, 0));
        (len, handle)
    }

    fn fs_read(&mut self, handle: i32, len: usize) -> Vec<u8> {
        let Some((data, pos)) = self.files.get_mut(&handle) else {
            return Vec::new();
        };
        let avail = data.len().saturating_sub(*pos);
        let take = len.min(avail);
        let slice = data[*pos..*pos + take].to_vec();
        *pos += take;
        slice
    }

    fn fs_fclose_file(&mut self, handle: i32) {
        self.files.remove(&handle);
    }

    fn r_load_world_map(&mut self, mapname: &str) {
        self.world_maps.push(mapname.to_string());
    }

    fn r_register_model(&mut self, _name: &str) -> QHandle {
        self.alloc_handle()
    }

    fn r_register_skin(&mut self, _name: &str) -> QHandle {
        self.alloc_handle()
    }

    fn r_register_shader(&mut self, _name: &str) -> QHandle {
        self.alloc_handle()
    }

    fn r_register_shader_no_mip(&mut self, _name: &str) -> QHandle {
        self.alloc_handle()
    }

    fn r_add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
        self.ref_entities.push(*entity);
    }

    fn r_render_scene(&mut self, refdef: &RefDef) {
        self.ref_defs.push(refdef.clone());
    }

    fn get_glconfig(&self) -> GlConfig {
        GlConfig {
            vid_width: 640,
            vid_height: 480,
            window_aspect: 4.0 / 3.0,
            ..GlConfig::default()
        }
    }

    fn get_game_state(&self) -> CgameGameState {
        self.game_state.clone()
    }

    fn get_current_snapshot_number(&self) -> (i32, i32) {
        (self.latest_snap_num, self.latest_snap_time)
    }

    fn get_snapshot(&self, snapshot_number: i32) -> Option<CgameSnapshot> {
        self.snapshots.get(&snapshot_number).cloned()
    }

    fn get_server_command(&mut self, _server_command_number: i32) -> bool {
        false
    }

    fn get_current_cmd_number(&self) -> i32 {
        0
    }

    fn get_user_cmd(&self, _cmd_number: i32) -> Option<UserCmd> {
        None
    }

    fn set_user_cmd_value(&mut self, _user_cmd_value: i32, _sensitivity_scale: f32) {}
}

#[test]
fn baseq3_four_dm68_feeds_directly_into_cgame_vm_runtime_if_present() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!(
            "skipping baseq3 demo->cgame QVM test: {} missing",
            basedir.display()
        );
        return;
    }

    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };
    let Ok(Some(demo_bytes)) = paks.read_file("demos/four.dm_68") else {
        return;
    };
    let Ok(Some(qvm_bytes)) = paks.read_file("vm/cgame.qvm") else {
        return;
    };

    let packets = DemoReader::new(&demo_bytes)
        .read_all()
        .expect("read four.dm_68");
    let mut parser = ClientMessageParser::new();

    // Parse gamestate + first 5 snapshots from demos/four.dm_68.
    let mut snapshots = HashMap::new();
    let mut first_snap_num = 0_i32;
    let mut latest_snap_num = 0_i32;
    let mut latest_snap_time = 0_i32;
    let mut render_time = 0_i32;

    for packet in packets.iter().take(6) {
        let outcome = parser
            .parse_server_message(&packet.data, packet.sequence)
            .expect("parse four.dm_68 packet");
        if let Some(snap) = outcome.snapshot {
            let cg_snap = snap.to_cgame_snapshot(parser.server_command_sequence);
            if first_snap_num == 0 {
                first_snap_num = snap.message_num;
                render_time = snap.server_time;
            }
            latest_snap_num = snap.message_num;
            latest_snap_time = snap.server_time;
            snapshots.insert(snap.message_num, cg_snap);
        }
    }

    assert!(
        snapshots.len() >= 2,
        "expected at least 2 valid snapshots from four.dm_68"
    );

    let mut host = DemoPlaybackHost::new(paks, parser.game_state.clone());
    host.snapshots = snapshots;
    host.latest_snap_num = latest_snap_num;
    host.latest_snap_time = latest_snap_time;

    let mut runtime = CgameVmRuntime::from_qvm_bytes(&qvm_bytes).expect("load cgame.qvm");
    runtime
        .init(
            &mut host,
            first_snap_num,
            parser.server_command_sequence,
            parser.client_num,
        )
        .expect("CG_INIT succeeds with four.dm_68 gamestate");
    assert!(
        !host.world_maps.is_empty(),
        "cgame must load world map from parsed four.dm_68 gamestate"
    );

    runtime
        .draw_active_frame(
            &mut host,
            render_time,
            StereoFrame::Center,
            DemoPlaybackMode::DemoPlayback,
        )
        .expect("CG_DRAW_ACTIVE_FRAME succeeds on parsed four.dm_68 snapshot");

    assert!(
        host.errors.is_empty(),
        "cgame QVM must report zero errors: {:?}",
        host.errors
    );
    assert!(
        !host.ref_defs.is_empty(),
        "cgame QVM must call R_RenderScene when rendering parsed demo frame"
    );
    assert!(
        !host.ref_entities.is_empty(),
        "cgame QVM must submit entities from parsed four.dm_68 snapshot"
    );

    runtime.shutdown(&mut host).expect("CG_SHUTDOWN succeeds");
}
