//! End-to-end integration tests for `ioq3_server::sv_loopback`.

use std::path::Path;

use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::msg::{Msg, UserCmd, hash_key};
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetAdrType, NetChan, NetSrc};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_server::sv_client::{
    CLC_CLIENTCOMMAND, CLC_EOF, CLC_MOVE, CLC_MOVENODELTA, ClientState, MAX_RELIABLE_COMMANDS,
    MoveDeltaMode, PROTOCOL_VERSION, ProtocolCompat, SVC_BASELINE, SVC_CONFIGSTRING, SVC_EOF,
    SVC_GAMESTATE, SVC_SERVERCOMMAND, SVC_SNAPSHOT,
};
use ioq3_server::sv_init::{CS_PLAYERS, CS_SERVERINFO, CS_SYSTEMINFO, ServerLifecycleState};
use ioq3_server::sv_loopback::{
    CheatPolicy, LocalServer, LocalServerConfig, LocalServerError, OutboundDatagram,
};
use ioq3_server::sv_main::{
    OOB_HEADER, format_oob_connect_packet, format_oob_packet, is_oob_packet, sv_netchan_decode,
    sv_netchan_encode,
};
use ioq3_server::sv_snapshot::{
    ClientSnapshot, SNAPFLAG_SERVERCOUNT, read_snapshot_from_msg, write_snapshot_to_msg,
};

// ============================================================================
// Synthetic IBSP v46 builder (always runs without external assets)
// ============================================================================

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn make_synthetic_ibsp() -> Vec<u8> {
    const HEADER_LUMPS: usize = 17;
    const HEADER_SIZE: usize = 8 + HEADER_LUMPS * 8;

    let entities = concat!(
        "{\n",
        "\"classname\" \"worldspawn\"\n",
        "\"message\" \"Synthetic Loopback Arena\"\n",
        "}\n",
        "{\n",
        "\"classname\" \"info_player_deathmatch\"\n",
        "\"origin\" \"64 0 24\"\n",
        "}\n",
        "{\n",
        "\"classname\" \"info_player_deathmatch\"\n",
        "\"origin\" \"-64 64 24\"\n",
        "}\n",
        "{\n",
        "\"classname\" \"info_player_deathmatch\"\n",
        "\"origin\" \"0 -96 24\"\n",
        "}\n\0"
    )
    .as_bytes();

    let mut shader = vec![0_u8; 72];
    shader[..14].copy_from_slice(b"textures/stone");

    let mut plane = Vec::new();
    for v in [1.0_f32, 0.0, 0.0, 0.0] {
        push_f32(&mut plane, v);
    }

    let mut node = Vec::new();
    for v in [0_i32, -1, -2, -512, -512, -512, 512, 512, 512] {
        push_i32(&mut node, v);
    }

    let mut leafs = Vec::new();
    for (min_x, max_x) in [(0_i32, 512_i32), (-512_i32, 0_i32)] {
        for v in [0, 0, min_x, -512, -512, max_x, 512, 512, 0, 0, 0, 0] {
            push_i32(&mut leafs, v);
        }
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
    lump_payloads[0] = entities.to_vec();
    lump_payloads[1] = shader;
    lump_payloads[2] = plane;
    lump_payloads[3] = node;
    lump_payloads[4] = leafs;
    lump_payloads[7] = model;
    lump_payloads[16] = vis;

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

fn ipv4(a: u8, b: u8, c: u8, d: u8, port: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip,
        ip: [a, b, c, d],
        ip6: [0; 16],
        port: port.to_be(),
        scope_id: 0,
    }
}

fn oob_text(datagram: &OutboundDatagram) -> String {
    assert!(
        is_oob_packet(&datagram.payload),
        "expected 0xffffffff OOB header"
    );
    String::from_utf8_lossy(&datagram.payload[OOB_HEADER.len()..]).into_owned()
}

fn info_key(bytes: &[u8], key: &[u8]) -> Option<String> {
    info_value_for_key(bytes, key)
        .ok()
        .map(|val| String::from_utf8_lossy(&val).into_owned())
}

fn must_ok<T, E: std::fmt::Debug>(res: Result<T, E>, context: &str) -> T {
    match res {
        Ok(val) => val,
        Err(err) => panic!("{context}: {err:?}"),
    }
}

fn must_some<T>(opt: Option<T>, context: &str) -> T {
    match opt {
        Some(val) => val,
        None => panic!("{context}: expected Some, got None"),
    }
}

fn client_state(server: &LocalServer, slot: usize) -> ClientState {
    must_some(server.client(slot), "client slot should exist").state
}

// ============================================================================
// In-process TestClient speaking real NetChan + Q3 bitstream protocol
// ============================================================================

#[derive(Debug)]
struct ReceivedSnapshot {
    message_num: i32,
    last_frame: i32,
    snapshot: ClientSnapshot,
    wire_bytes: usize,
}

#[derive(Debug)]
struct TestClient {
    addr: NetAdr,
    qport: i32,
    name: String,
    compat: ProtocolCompat,
    challenge: i32,
    server_id: i32,
    client_num: i32,
    checksum_feed: i32,
    netchan: NetChan,
    configstrings: Vec<(usize, String)>,
    baselines: Vec<EntityState>,
    server_commands: Vec<(i32, String)>,
    server_command_seq: i32,
    reliable_commands: Vec<String>,
    last_sent_client_cmd_seq: i32,
    last_sent_client_cmd_str: String,
    gamestate_count: usize,
    snapshots: Vec<ReceivedSnapshot>,
}

impl TestClient {
    fn new(addr: NetAdr, qport: i32, name: &str, compat: ProtocolCompat) -> Self {
        Self {
            addr,
            qport,
            name: name.to_owned(),
            compat,
            challenge: 0,
            server_id: 0,
            client_num: -1,
            checksum_feed: 0,
            netchan: NetChan::new(),
            configstrings: Vec::new(),
            baselines: vec![EntityState::default(); 1024],
            server_commands: Vec::new(),
            server_command_seq: 0,
            reliable_commands: vec![String::new(); MAX_RELIABLE_COMMANDS],
            last_sent_client_cmd_seq: 0,
            last_sent_client_cmd_str: String::new(),
            gamestate_count: 0,
            snapshots: Vec::new(),
        }
    }

    fn connect_handshake(
        &mut self,
        server: &mut LocalServer,
        now_ms: i32,
        snaps: i32,
        password: Option<&str>,
    ) -> Result<(), String> {
        let getchallenge = format_oob_packet("getchallenge 98765 Quake3Arena");
        let chal_out = server.handle_packet(self.addr, &getchallenge, now_ms);
        let Some(chal_dgram) = chal_out.first() else {
            return Err("no challengeResponse returned".to_owned());
        };
        let chal_text = oob_text(chal_dgram);
        let parts: Vec<&str> = chal_text.split_whitespace().collect();
        if parts.first().copied() != Some("challengeResponse") {
            return Err(format!("unexpected challenge reply: {chal_text:?}"));
        }
        let srv_challenge: i32 = parts
            .get(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("bad challenge token in {chal_text:?}"))?;
        self.challenge = srv_challenge;

        let mut userinfo = format!(
            "\\protocol\\{PROTOCOL_VERSION}\\challenge\\{srv_challenge}\\qport\\{}\\name\\{}\\rate\\25000\\snaps\\{snaps}",
            self.qport, self.name
        );
        if let Some(pw) = password {
            userinfo.push_str("\\password\\");
            userinfo.push_str(pw);
        }

        let connect_pkt = match self.compat {
            ProtocolCompat::Modern => format_oob_packet(&format!("connect \"{userinfo}\"")),
            ProtocolCompat::Legacy => format_oob_connect_packet(&userinfo),
        };
        let conn_out = server.handle_packet(self.addr, &connect_pkt, now_ms + 10);
        let Some(first) = conn_out.first() else {
            return Err("no connectResponse returned".to_owned());
        };
        let first_text = oob_text(first);
        if !first_text.starts_with("connectResponse") {
            return Err(first_text);
        }

        self.netchan.setup(
            NetSrc::Client,
            self.addr,
            self.qport,
            self.challenge,
            self.compat == ProtocolCompat::Legacy,
        );

        self.process_server_datagrams(&conn_out[1..]);
        Ok(())
    }

    fn send_packet(
        &mut self,
        server: &mut LocalServer,
        now_ms: i32,
        client_cmds: &[&str],
        move_spec: Option<(MoveDeltaMode, &[UserCmd])>,
    ) -> Vec<OutboundDatagram> {
        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();

        let message_ack = self.netchan.incoming_sequence;
        let reliable_ack = self.server_command_seq;

        msg.write_long(self.server_id);
        msg.write_long(message_ack);
        msg.write_long(reliable_ack);

        for &cmd_text in client_cmds {
            self.last_sent_client_cmd_seq += 1;
            cmd_text.clone_into(&mut self.last_sent_client_cmd_str);
            msg.write_byte(CLC_CLIENTCOMMAND);
            msg.write_long(self.last_sent_client_cmd_seq);
            msg.write_string(cmd_text);
        }

        if let Some((mode, cmds)) = move_spec {
            let opcode = match mode {
                MoveDeltaMode::Delta => CLC_MOVE,
                MoveDeltaMode::NoDelta => CLC_MOVENODELTA,
            };
            msg.write_byte(opcode);
            msg.write_byte(i32::try_from(cmds.len()).unwrap_or(0));

            let ack_cmd = self.ack_server_cmd(reliable_ack);
            let key = self.checksum_feed ^ message_ack ^ hash_key(ack_cmd.as_bytes(), 32);
            let mut old_cmd = UserCmd::default();
            for cmd in cmds {
                msg.write_delta_usercmd_key(key, &old_cmd, cmd);
                old_cmd = *cmd;
            }
        }

        msg.write_byte(CLC_EOF);
        let len = usize::try_from(msg.cursize().max(0)).unwrap_or(0);
        let mut payload = msg.data()[..len].to_vec();

        if self.compat == ProtocolCompat::Legacy {
            let ack_cmd = self.ack_server_cmd(reliable_ack);
            sv_netchan_decode(
                &mut payload,
                self.challenge,
                self.server_id,
                message_ack,
                &ack_cmd,
            );
        }

        let mut wire_packets = Vec::new();
        let mut sink = |_sock: NetSrc, data: &[u8], _to: NetAdr| {
            wire_packets.push(data.to_vec());
        };
        must_ok(
            self.netchan
                .transmit(payload.len(), &payload, now_ms, &mut sink),
            "client netchan transmit should succeed",
        );
        while self.netchan.unsent_fragments {
            self.netchan.transmit_next_fragment(now_ms, &mut sink);
        }

        let mut responses = Vec::new();
        for pkt in wire_packets {
            responses.extend(server.handle_packet(self.addr, &pkt, now_ms));
        }
        responses
    }

    fn ack_server_cmd(&self, reliable_ack: i32) -> String {
        let slot = usize::try_from(reliable_ack & 63).unwrap_or(0);
        self.reliable_commands
            .get(slot)
            .cloned()
            .unwrap_or_default()
    }

    fn process_server_datagrams(&mut self, datagrams: &[OutboundDatagram]) {
        for dgram in datagrams {
            if !NetAdr::compare_adr(dgram.to, self.addr) || is_oob_packet(&dgram.payload) {
                continue;
            }
            let mut msg = Msg::from_packet(&dgram.payload, MAX_MSGLEN);
            if !self.netchan.process(&mut msg) {
                continue;
            }
            let seq = self.netchan.incoming_sequence;
            let readcount = usize::try_from(msg.readcount().max(0)).unwrap_or(0);
            let cursize = usize::try_from(msg.cursize().max(0))
                .unwrap_or(0)
                .min(msg.data().len());
            let mut body = msg.data()[readcount..cursize].to_vec();

            if self.compat == ProtocolCompat::Legacy {
                sv_netchan_encode(
                    &mut body,
                    self.challenge,
                    seq,
                    &self.last_sent_client_cmd_str,
                );
            }
            self.parse_server_message(&body, seq);
        }
    }

    fn parse_server_message(&mut self, payload: &[u8], server_seq: i32) {
        let mut msg = Msg::from_bytes(payload);
        msg.begin_reading();
        let _reliable_ack = msg.read_long();

        loop {
            assert!(
                msg.readcount() <= msg.cursize(),
                "server message overrun while reading opcode"
            );
            let cmd = msg.read_byte();
            if cmd == SVC_EOF {
                break;
            }
            match cmd {
                SVC_SERVERCOMMAND => self.parse_server_command(&mut msg),
                SVC_GAMESTATE => self.parse_gamestate(&mut msg),
                SVC_SNAPSHOT => self.parse_snapshot(&mut msg, server_seq, payload.len()),
                other => panic!("unexpected svc opcode {other} in server message"),
            }
        }
    }

    fn parse_server_command(&mut self, msg: &mut Msg) {
        let seq = msg.read_long();
        let text = msg.read_string();
        if seq > self.server_command_seq {
            self.server_command_seq = seq;
            let slot = usize::try_from(seq & 63).unwrap_or(0);
            if let Some(entry) = self.reliable_commands.get_mut(slot) {
                entry.clone_from(&text);
            }
            self.server_commands.push((seq, text));
        }
    }

    fn parse_gamestate(&mut self, msg: &mut Msg) {
        self.gamestate_count += 1;
        self.server_command_seq = msg.read_long();
        self.configstrings.clear();
        self.baselines.fill(EntityState::default());
        let null_ent = EntityState::default();

        loop {
            let inner = msg.read_byte();
            if inner == SVC_EOF {
                break;
            }
            if inner == SVC_CONFIGSTRING {
                let idx = must_ok(
                    usize::try_from(msg.read_short()),
                    "configstring index non-negative",
                );
                let val = msg.read_big_string();
                if idx == CS_SYSTEMINFO
                    && let Some(sv_id_str) = info_key(val.as_bytes(), b"sv_serverid")
                    && let Ok(parsed) = sv_id_str.parse::<i32>()
                {
                    self.server_id = parsed;
                }
                self.configstrings.push((idx, val));
            } else if inner == SVC_BASELINE {
                let ent_num = must_ok(msg.read_bits(GENTITYNUM_BITS), "baseline entity bits");
                assert!(
                    (0..MAX_GENTITIES).contains(&ent_num),
                    "baseline entity num {ent_num} out of range"
                );
                let base = msg.read_delta_entity(&null_ent, ent_num);
                let idx = must_ok(usize::try_from(ent_num), "valid baseline index");
                self.baselines[idx] = base;
            } else {
                panic!("unexpected inner gamestate opcode {inner}");
            }
        }

        self.client_num = msg.read_long();
        self.checksum_feed = msg.read_long();
    }

    fn parse_snapshot(&mut self, msg: &mut Msg, server_seq: i32, wire_bytes: usize) {
        let server_time = msg.read_long();
        let last_frame = msg.read_byte();
        let snap_flags = msg.read_byte();
        let area_bytes = must_ok(usize::try_from(msg.read_byte()), "valid area_bytes");
        let mut areamask = [0_u8; 32];
        msg.read_data(&mut areamask[..area_bytes]);

        let delta_base = if last_frame == 0 {
            None
        } else {
            let delta_seq = server_seq.wrapping_sub(last_frame);
            self.snapshots
                .iter()
                .rev()
                .find(|s| s.message_num == delta_seq)
                .map(|s| &s.snapshot)
        };

        let ps = msg.read_delta_playerstate(delta_base.map(|s| &s.ps));
        let entities = decode_packet_entities(msg, delta_base, &self.baselines);
        let snapshot = ClientSnapshot {
            server_time,
            snap_flags,
            areamask,
            ps,
            entities,
        };

        // Cross-check wire round-trip against sv_snapshot::read_snapshot_from_msg.
        let mut verify_msg = Msg::new(MAX_MSGLEN);
        verify_msg.bitstream();
        write_snapshot_to_msg(
            &mut verify_msg,
            delta_base,
            &snapshot,
            last_frame,
            &self.baselines,
        );
        let vlen = must_ok(usize::try_from(verify_msg.cursize()), "verify len");
        let mut reader = Msg::from_bytes(&verify_msg.data()[..vlen]);
        reader.begin_reading();
        let verified = must_some(
            read_snapshot_from_msg(&mut reader, delta_base, &self.baselines),
            "read_snapshot_from_msg should decode snapshot",
        );
        assert_eq!(
            verified, snapshot,
            "reconstructed snapshot must match read_snapshot_from_msg"
        );

        self.snapshots.push(ReceivedSnapshot {
            message_num: server_seq,
            last_frame,
            snapshot,
            wire_bytes,
        });
    }

    fn configstring(&self, index: usize) -> Option<&str> {
        self.configstrings
            .iter()
            .rev()
            .find_map(|(idx, val)| (*idx == index).then_some(val.as_str()))
    }
}

fn decode_packet_entities(
    msg: &mut Msg,
    from: Option<&ClientSnapshot>,
    baselines: &[EntityState],
) -> Vec<EntityState> {
    const SENTINEL: i32 = 9999;
    let from_ents = from.map_or(&[][..], |snap| snap.entities.as_slice());
    let default_base = EntityState::default();
    let mut out = Vec::new();
    let mut old_idx = 0_usize;
    let mut old_num = from_ents.get(old_idx).map_or(SENTINEL, |e| e.number);

    loop {
        let new_num = must_ok(
            msg.read_bits(GENTITYNUM_BITS),
            "entity num bits should decode",
        );
        if new_num == MAX_GENTITIES - 1 {
            break;
        }
        while old_num < new_num {
            if let Some(old_ent) = from_ents.get(old_idx) {
                out.push(*old_ent);
            }
            old_idx += 1;
            old_num = from_ents.get(old_idx).map_or(SENTINEL, |e| e.number);
        }
        if old_num == new_num {
            if let Some(old_ent) = from_ents.get(old_idx) {
                let ent = msg.read_delta_entity(old_ent, new_num);
                if ent.number != ENTITYNUM_NONE {
                    out.push(ent);
                }
            }
            old_idx += 1;
            old_num = from_ents.get(old_idx).map_or(SENTINEL, |e| e.number);
        } else {
            let base = usize::try_from(new_num)
                .ok()
                .and_then(|idx| baselines.get(idx))
                .unwrap_or(&default_base);
            let ent = msg.read_delta_entity(base, new_num);
            if ent.number != ENTITYNUM_NONE {
                out.push(ent);
            }
        }
    }

    while old_num != SENTINEL {
        if let Some(old_ent) = from_ents.get(old_idx) {
            out.push(*old_ent);
        }
        old_idx += 1;
        old_num = from_ents.get(old_idx).map_or(SENTINEL, |e| e.number);
    }

    out
}

fn spawn_synthetic_server(map_name: &str, cfg: LocalServerConfig) -> LocalServer {
    let bsp = make_synthetic_ibsp();
    must_ok(
        LocalServer::spawn_from_bsp_bytes(map_name, &bsp, None, cfg),
        "synthetic BSP server spawn should succeed",
    )
}

fn activate_client(client: &mut TestClient, server: &mut LocalServer, now_ms: i32, cmd_time: i32) {
    let cmd = UserCmd {
        server_time: cmd_time,
        forward_move: 127,
        ..UserCmd::default()
    };
    let _ = client.send_packet(server, now_ms, &[], Some((MoveDeltaMode::Delta, &[cmd])));
}

// ============================================================================
// 1. Full Handshake & Delta Snapshot Tests (Synthetic BSP + Real pak0.pk3)
// ============================================================================

fn assert_synthetic_delta_progression(client: &mut TestClient, server: &mut LocalServer) {
    let snap1 = server.run_frame(50);
    assert_eq!(snap1.len(), 1, "frame 1 emits 1 snapshot datagram");
    assert_eq!(server.pending_usercmd_count(0), 0, "UserCmd drained");
    client.process_server_datagrams(&snap1);
    assert_eq!(client.snapshots.len(), 1, "decoded snapshot #1");
    assert_eq!(client.snapshots[0].last_frame, 0, "snapshot #1 is full");
    assert_eq!(client.snapshots[0].snapshot.server_time, 50, "time = 50ms");
    assert!(
        client.snapshots[0]
            .snapshot
            .entities
            .iter()
            .any(|e| e.number == 80 && e.modelindex == 7),
        "snapshot #1 must include linked world entity #80"
    );
    assert!(
        client.snapshots[0].snapshot.ps.origin[0] > 64.0,
        "forward_move=127 must advance player X origin past spawn 64.0"
    );

    activate_client(client, server, 1070, 100);
    let snap2 = server.run_frame(50);
    client.process_server_datagrams(&snap2);
    assert_eq!(client.snapshots.len(), 2, "decoded snapshot #2");
    assert_eq!(
        client.snapshots[1].last_frame, 1,
        "snapshot #2 must delta-compress against snapshot #1"
    );
    assert!(
        client.snapshots[1].snapshot.server_time > client.snapshots[0].snapshot.server_time
            && client.snapshots[1].snapshot.ps.origin[0]
                > client.snapshots[0].snapshot.ps.origin[0],
        "snapshot time and player X origin must advance monotonically"
    );

    let cmd3 = UserCmd {
        server_time: 150,
        ..UserCmd::default()
    };
    let _ = client.send_packet(server, 1120, &[], Some((MoveDeltaMode::NoDelta, &[cmd3])));
    let snap3 = server.run_frame(50);
    client.process_server_datagrams(&snap3);
    assert_eq!(client.snapshots.len(), 3, "decoded snapshot #3");
    assert_eq!(
        client.snapshots[2].last_frame, 0,
        "CLC_MOVENODELTA must force last_frame = 0"
    );
}

#[test]
fn synthetic_bsp_full_handshake_and_delta_snapshots() {
    let cfg = LocalServerConfig {
        hostname: "Synth Arena".to_owned(),
        max_clients: 8,
        sv_fps: 20,
        server_id: 4242,
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("synthdm1", cfg);
    assert_eq!(
        server.lifecycle_state(),
        ServerLifecycleState::Game,
        "server should enter Game state immediately"
    );
    assert!(!server.has_game_vm(), "headless BSP has no QVM");
    assert_eq!(server.server_id(), 4242, "server_id should match config");

    let mut item_ent = EntityState {
        e_type: 2,
        modelindex: 7,
        origin: [32.0, 0.0, 24.0],
        ..EntityState::default()
    };
    item_ent.pos.tr_base = [32.0, 0.0, 24.0];
    server.set_headless_entity(80, item_ent, [-15.0; 3], [15.0; 3]);

    let mut client = TestClient::new(
        ipv4(192, 168, 1, 10, 27961),
        1337,
        "Ranger",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 20, None),
        "handshake should succeed",
    );
    assert_eq!(client.client_num, 0, "first client must get slot 0");
    assert_eq!(client.server_id, 4242, "gamestate must carry server_id");
    assert_eq!(
        client.checksum_feed,
        server.checksum_feed(),
        "gamestate checksum_feed must match server"
    );
    assert!(
        client
            .configstring(CS_SERVERINFO)
            .is_some_and(|s| s.contains("Synth Arena") && s.contains("synthdm1")),
        "CS_SERVERINFO must contain hostname and mapname"
    );
    assert_eq!(client_state(&server, 0), ClientState::Primed, "Primed");
    assert_eq!(server.active_client_count(), 0, "not Active until CLC_MOVE");

    activate_client(&mut client, &mut server, 1020, 50);
    assert_eq!(client_state(&server, 0), ClientState::Active, "Active");
    assert_eq!(server.pending_usercmd_count(0), 1, "UserCmd buffered");
    assert_synthetic_delta_progression(&mut client, &mut server);
}

#[test]
fn legacy_protocol_68_compat_xor_and_huffman_connect_roundtrip() {
    let cfg = LocalServerConfig {
        hostname: "Legacy 68 Server".to_owned(),
        protocol_compat: ProtocolCompat::Legacy,
        server_id: 99,
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("synthdm1", cfg);

    let mut client = TestClient::new(
        ipv4(10, 0, 0, 5, 27962),
        2048,
        "Sarge",
        ProtocolCompat::Legacy,
    );
    must_ok(
        client.connect_handshake(&mut server, 500, 20, None),
        "legacy Huffman connect + XOR gamestate handshake should succeed",
    );
    assert_eq!(
        client.server_id, 99,
        "legacy XOR-descrambled gamestate must expose server_id"
    );

    activate_client(&mut client, &mut server, 520, 50);
    assert_eq!(
        server.active_client_count(),
        1,
        "legacy client should transition to Active"
    );

    let dgrams = server.run_frame(50);
    client.process_server_datagrams(&dgrams);
    assert_eq!(
        client.snapshots.len(),
        1,
        "legacy client should decode XOR-scrambled snapshot"
    );
}

#[test]
fn real_pak0_q3dm1_qagame_full_handshake_and_delta_snapshot() {
    let base_dir = Path::new(DEFAULT_BASEDIR);
    if !base_dir.join("pak0.pk3").exists() {
        return;
    }

    let paks = must_ok(PakSet::open(base_dir), "opening baseq3 PakSet");
    let cfg = LocalServerConfig {
        hostname: "Real Q3DM1 Server".to_owned(),
        max_clients: 8,
        sv_fps: 20,
        server_id: 7777,
        allow_cheats: CheatPolicy::Disabled,
        ..LocalServerConfig::default()
    };
    let mut server = must_ok(
        LocalServer::spawn_from_pak_set("q3dm1", &paks, cfg),
        "spawning q3dm1 with real vm/qagame.qvm",
    );
    assert!(server.has_game_vm(), "real pak0 spawn must run qagame.qvm");
    assert!(
        server.spawned_server().is_some(),
        "spawn_from_pak_set must wrap SpawnedServer"
    );
    assert!(
        server.baselines().iter().any(|e| e.number != 0),
        "real q3dm1 must populate entity baselines"
    );

    let mut client = TestClient::new(
        ipv4(127, 0, 0, 1, 27961),
        5555,
        "Visor",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 20, None),
        "full handshake against real q3dm1 + qagame.qvm",
    );
    assert_eq!(client.client_num, 0, "assigned slot 0 on q3dm1");
    assert_eq!(client.server_id, 7777, "CS_SYSTEMINFO carries sv_serverid");
    assert!(
        client.configstrings.len() >= 10 && client.baselines.iter().any(|b| b.number != 0),
        "q3dm1 gamestate must carry configstrings and baselines"
    );
    assert!(
        client
            .configstring(CS_PLAYERS)
            .is_some_and(|s| s.contains("Visor")),
        "qagame.qvm ClientConnect must populate CS_PLAYERS + 0"
    );

    let base_time = server.server_time();
    activate_client(&mut client, &mut server, 1050, base_time + 50);
    assert_eq!(
        client_state(&server, 0),
        ClientState::Active,
        "client should become Active on real q3dm1"
    );

    let dgrams1 = server.run_frame(50);
    client.process_server_datagrams(&dgrams1);
    assert_eq!(client.snapshots.len(), 1, "decoded q3dm1 snapshot #1");
    assert_eq!(client.snapshots[0].last_frame, 0, "snapshot #1 is full");
    assert_eq!(
        client.snapshots[0].snapshot.ps.client_num, 0,
        "PlayerState client_num must be 0"
    );
    assert!(
        client.snapshots[0].snapshot.ps.stats[0] >= 100,
        "spawned Q3 player should have >= 100 health"
    );
    assert!(
        client.snapshots[0].snapshot.ps.weapon > 0
            && !client.snapshots[0].snapshot.entities.is_empty(),
        "q3dm1 snapshot #1 must include weapon and visible map entities"
    );

    activate_client(&mut client, &mut server, 1100, base_time + 100);
    let dgrams2 = server.run_frame(50);
    client.process_server_datagrams(&dgrams2);
    assert_eq!(client.snapshots.len(), 2, "decoded q3dm1 delta snapshot #2");
    assert_eq!(client.snapshots[1].last_frame, 1, "delta from snapshot #1");
    assert!(
        client.snapshots[1].snapshot.server_time > client.snapshots[0].snapshot.server_time,
        "q3dm1 snapshot timestamps must be strictly monotonic"
    );
    assert!(
        client.snapshots[1].wire_bytes < client.snapshots[0].wire_bytes,
        "delta snapshot #2 ({} B) should be smaller than full snapshot #1 ({} B)",
        client.snapshots[1].wire_bytes,
        client.snapshots[0].wire_bytes
    );
}

#[test]
fn real_pak0_q3dm1_direct_bsp_and_qvm_bytes_spawn() {
    let base_dir = Path::new(DEFAULT_BASEDIR);
    if !base_dir.join("pak0.pk3").exists() {
        return;
    }
    let paks = must_ok(PakSet::open(base_dir), "opening baseq3 PakSet");
    let bsp_bytes = must_ok(paks.load_bsp("q3dm1"), "load q3dm1.bsp");
    let qvm_bytes = must_some(
        must_ok(paks.read_file("vm/qagame.qvm"), "read qagame.qvm"),
        "qagame.qvm exists",
    );
    let direct = must_ok(
        LocalServer::spawn_from_bsp_bytes(
            "q3dm1",
            &bsp_bytes,
            Some(&qvm_bytes),
            LocalServerConfig::default(),
        ),
        "spawn_from_bsp_bytes with real qagame.qvm",
    );
    assert!(
        direct.has_game_vm() && direct.baselines().iter().any(|e| e.number != 0),
        "direct QVM server must run qagame.qvm and capture baselines"
    );
}

#[test]
fn real_pak0_q3dm1_multi_client_qagame_interaction() {
    let base_dir = Path::new(DEFAULT_BASEDIR);
    if !base_dir.join("pak0.pk3").exists() {
        return;
    }

    let paks = must_ok(PakSet::open(base_dir), "opening baseq3 PakSet");
    let mut server = must_ok(
        LocalServer::spawn_from_pak_set("q3dm1", &paks, LocalServerConfig::default()),
        "spawning q3dm1",
    );

    let mut c0 = TestClient::new(
        ipv4(127, 0, 0, 1, 27971),
        6001,
        "Major",
        ProtocolCompat::Modern,
    );
    let mut c1 = TestClient::new(
        ipv4(127, 0, 0, 2, 27972),
        6002,
        "Bones",
        ProtocolCompat::Modern,
    );
    must_ok(c0.connect_handshake(&mut server, 1000, 20, None), "c0 join");
    must_ok(c1.connect_handshake(&mut server, 1050, 20, None), "c1 join");

    let mut t = server.server_time();
    for step in 1..=3_i32 {
        t += 50;
        let cmd = UserCmd {
            server_time: t,
            forward_move: 127,
            ..UserCmd::default()
        };
        let extra = if step == 2 { &["say gg"][..] } else { &[][..] };
        let _ = c0.send_packet(
            &mut server,
            1100 + step * 50,
            extra,
            Some((MoveDeltaMode::Delta, &[cmd])),
        );
        let _ = c1.send_packet(
            &mut server,
            1100 + step * 50,
            &[],
            Some((MoveDeltaMode::Delta, &[cmd])),
        );
        let out = server.run_frame(50);
        c0.process_server_datagrams(&out);
        c1.process_server_datagrams(&out);
    }

    assert_eq!(server.active_client_count(), 2, "both q3dm1 clients active");
    assert_eq!(c0.snapshots.len(), 3, "c0 received 3 snapshots");
    assert_eq!(c1.snapshots.len(), 3, "c1 received 3 snapshots");
    assert!(
        c1.server_commands
            .iter()
            .any(|(_, s)| s.contains("Major") && s.contains("gg")),
        "qagame.qvm must relay Major's say command to Bones"
    );

    let _ = c0.send_packet(&mut server, 1500, &["disconnect"], None);
    assert_eq!(
        client_state(&server, 0),
        ClientState::Zombie,
        "c0 transitions to Zombie on qagame disconnect"
    );
    let _ = server.run_frame(2500);
    assert_eq!(
        client_state(&server, 0),
        ClientState::Free,
        "c0 expires to Free after zombie window"
    );
}

// ============================================================================
// 2. OOB getstatus and getinfo Query Responses
// ============================================================================

fn assert_info_pairs(info_kv: &[u8], expected: &[(&[u8], &str)]) {
    for &(key, val) in expected {
        let key_name = String::from_utf8_lossy(key);
        assert_eq!(
            info_key(info_kv, key).as_deref(),
            Some(val),
            "info string key '{key_name}' should equal '{val}'"
        );
    }
}

#[test]
fn oob_getstatus_and_getinfo_reflect_map_hostname_and_player_count() {
    let cfg = LocalServerConfig {
        hostname: "Frag Factory".to_owned(),
        max_clients: 12,
        gametype: 3,
        password: Some("hunter2".to_owned()),
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("q3dm17", cfg);
    let querier = ipv4(198, 51, 100, 42, 40000);

    let info_out = server.handle_packet(querier, &format_oob_packet("getinfo chal_abc"), 1000);
    assert_eq!(info_out.len(), 1, "getinfo must return 1 datagram");
    let info_text = oob_text(&info_out[0]);
    assert!(
        info_text.starts_with("infoResponse\n"),
        "getinfo response must start with infoResponse"
    );
    assert_info_pairs(
        info_text.trim_start_matches("infoResponse\n").as_bytes(),
        &[
            (b"challenge", "chal_abc"),
            (b"hostname", "Frag Factory"),
            (b"mapname", "q3dm17"),
            (b"clients", "0"),
            (b"sv_maxclients", "12"),
            (b"gametype", "3"),
            (b"g_needpass", "1"),
        ],
    );

    let mut c1 = TestClient::new(
        ipv4(10, 0, 1, 1, 27961),
        101,
        "Anarki",
        ProtocolCompat::Modern,
    );
    let mut c2 = TestClient::new(
        ipv4(10, 0, 1, 2, 27962),
        102,
        "Slash",
        ProtocolCompat::Modern,
    );
    must_ok(
        c1.connect_handshake(&mut server, 1100, 20, Some("hunter2")),
        "c1 connect",
    );
    must_ok(
        c2.connect_handshake(&mut server, 1120, 20, Some("hunter2")),
        "c2 connect",
    );

    let info_out2 = server.handle_packet(querier, &format_oob_packet("getinfo chal_2"), 1200);
    let info_text2 = oob_text(&info_out2[0]);
    assert_info_pairs(
        info_text2.trim_start_matches("infoResponse\n").as_bytes(),
        &[(b"clients", "2"), (b"g_humanplayers", "2")],
    );

    let status_out = server.handle_packet(querier, &format_oob_packet("getstatus st_99"), 1210);
    assert_eq!(status_out.len(), 1, "getstatus returns 1 datagram");
    let status_text = oob_text(&status_out[0]);
    let mut lines = status_text.lines();
    assert_eq!(
        lines.next(),
        Some("statusResponse"),
        "statusResponse header"
    );
    let si = must_some(lines.next(), "statusResponse serverinfo").as_bytes();
    assert_info_pairs(
        si,
        &[
            (b"challenge", "st_99"),
            (b"mapname", "q3dm17"),
            (b"sv_hostname", "Frag Factory"),
        ],
    );
    let player_lines: Vec<&str> = lines.collect();
    assert_eq!(player_lines.len(), 2, "2 connected player lines");
    assert!(
        player_lines[0].contains("\"Anarki\"") && player_lines[1].contains("\"Slash\""),
        "statusResponse must list Anarki and Slash (got {player_lines:?})"
    );
}

// ============================================================================
// 3. Rate Limiting, Password Rejection & Full-Server Rejection
// ============================================================================

#[test]
fn oob_rate_limiting_and_full_server_rejection() {
    let cfg = LocalServerConfig {
        max_clients: 2,
        oob_rate_burst: 4,
        oob_rate_period_ms: 1_000,
        password: Some("secret".to_owned()),
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("duelmap", cfg);

    let flooder = ipv4(203, 0, 113, 99, 30000);
    let query = format_oob_packet("getinfo burst_test");
    for attempt in 0..4 {
        let resp = server.handle_packet(flooder, &query, 1000);
        assert_eq!(resp.len(), 1, "request {attempt} within burst=4 allowed");
    }
    assert!(
        server.handle_packet(flooder, &query, 1000).is_empty(),
        "5th OOB request within same millisecond must be rate-limited"
    );
    assert_eq!(
        server.handle_packet(flooder, &query, 2000).len(),
        1,
        "request after 1000ms refill period must be allowed"
    );

    let mut bad_pw = TestClient::new(
        ipv4(198, 51, 100, 10, 27961),
        301,
        "Intruder",
        ProtocolCompat::Modern,
    );
    let bad_pw_res = bad_pw.connect_handshake(&mut server, 3000, 20, Some("wrong"));
    assert!(
        bad_pw_res
            .as_ref()
            .is_err_and(|msg| msg.contains("Invalid password")),
        "bad password must be rejected (got {bad_pw_res:?})"
    );

    let mut p1 = TestClient::new(
        ipv4(198, 51, 100, 1, 27961),
        401,
        "P1",
        ProtocolCompat::Modern,
    );
    let mut p2 = TestClient::new(
        ipv4(198, 51, 100, 2, 27962),
        402,
        "P2",
        ProtocolCompat::Modern,
    );
    must_ok(
        p1.connect_handshake(&mut server, 3100, 20, Some("secret")),
        "p1",
    );
    must_ok(
        p2.connect_handshake(&mut server, 3200, 20, Some("secret")),
        "p2",
    );
    assert_eq!(server.connected_client_count(), 2, "2 slots occupied");

    let mut p3 = TestClient::new(
        ipv4(198, 51, 100, 3, 27963),
        403,
        "P3",
        ProtocolCompat::Modern,
    );
    let full_res = p3.connect_handshake(&mut server, 3300, 20, Some("secret"));
    assert!(
        full_res
            .as_ref()
            .is_err_and(|msg| msg.contains("Server is full.")),
        "3rd client must receive 'Server is full.' (got {full_res:?})"
    );
    assert_eq!(
        server.connected_client_count(),
        2,
        "count remains capped at 2"
    );
}

// ============================================================================
// 4. Client Disconnect Lifecycle: Active -> Zombie -> Free (and Timeouts)
// ============================================================================

#[test]
fn client_disconnect_transitions_cleanly_to_zombie_then_free() {
    let cfg = LocalServerConfig {
        max_clients: 4,
        zombie_time_secs: 2,
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("zombiemap", cfg);

    let mut client = TestClient::new(
        ipv4(10, 10, 0, 1, 27961),
        701,
        "Bitterman",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 20, None),
        "join",
    );
    activate_client(&mut client, &mut server, 1020, 50);
    let _ = server.run_frame(50);
    assert_eq!(
        client_state(&server, 0),
        ClientState::Active,
        "Active first"
    );

    let disc_dgrams = client.send_packet(&mut server, 1100, &["disconnect"], None);
    assert_eq!(
        client_state(&server, 0),
        ClientState::Zombie,
        "disconnect transitions client to Zombie"
    );
    assert_eq!(server.connected_client_count(), 0, "Zombie not connected");
    assert_eq!(server.active_client_count(), 0, "Zombie not active");
    client.process_server_datagrams(&disc_dgrams);
    assert!(
        client
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.starts_with("disconnect ")),
        "server should emit reliable disconnect command"
    );

    let _ = server.run_frame(1500);
    assert_eq!(
        client_state(&server, 0),
        ClientState::Zombie,
        "slot stays Zombie before zombie_time_secs elapses"
    );

    let _ = server.run_frame(600);
    assert_eq!(
        client_state(&server, 0),
        ClientState::Free,
        "slot transitions Zombie -> Free after zombie_time_secs"
    );

    let mut replacement = TestClient::new(
        ipv4(10, 10, 0, 2, 27962),
        702,
        "Keel",
        ProtocolCompat::Modern,
    );
    must_ok(
        replacement.connect_handshake(&mut server, 4000, 20, None),
        "replacement reuses slot 0",
    );
    assert_eq!(replacement.client_num, 0, "reused freed slot 0");
}

#[test]
fn silent_client_times_out_after_grace_window() {
    let cfg = LocalServerConfig {
        timeout_secs: 1,
        zombie_time_secs: 1,
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("timeoutmap", cfg);

    let mut client = TestClient::new(
        ipv4(10, 20, 0, 1, 27961),
        801,
        "Sleeper",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 20, None),
        "join",
    );
    activate_client(&mut client, &mut server, 1010, 50);
    assert_eq!(server.active_client_count(), 1, "client active initially");

    let _ = server.run_frame(1100);
    for _ in 0..6 {
        let _ = server.run_frame(50);
    }
    assert_eq!(
        client_state(&server, 0),
        ClientState::Zombie,
        "silent client dropped to Zombie after timeout + grace frames"
    );

    let _ = server.run_frame(1100);
    assert_eq!(
        client_state(&server, 0),
        ClientState::Free,
        "timed-out Zombie client expires to Free"
    );
}

// ============================================================================
// 5. Multiple Simultaneous Clients, Throttling & Stale server_id
// ============================================================================

fn assert_multi_client_snapshots(clients: &[TestClient; 3]) {
    for (idx, cl) in clients.iter().enumerate() {
        assert_eq!(cl.snapshots.len(), 5, "client {idx} received 5 snapshots");
        assert_eq!(cl.snapshots[0].last_frame, 0, "frame 1 uncompressed");
        for f in 1..5 {
            assert_eq!(
                cl.snapshots[f].last_frame,
                1,
                "frame {} delta-compressed",
                f + 1
            );
            assert!(
                cl.snapshots[f].snapshot.server_time > cl.snapshots[f - 1].snapshot.server_time,
                "client {idx} timestamps strictly monotonic"
            );
        }
        let latest = &cl.snapshots[4].snapshot;
        for other in (0..3_i32).filter(|&n| usize::try_from(n).ok() != Some(idx)) {
            assert!(
                latest.entities.iter().any(|e| e.number == other),
                "client {idx} must see peer entity {other}"
            );
        }
        assert!(
            cl.server_commands
                .iter()
                .any(|(_, s)| s.contains("Alpha") && s.contains("glhf everyone")),
            "client {idx} received broadcast say"
        );
    }
}

#[test]
fn multiple_simultaneous_clients_exchange_moves_and_receive_monotonic_delta_snapshots() {
    let cfg = LocalServerConfig {
        hostname: "Multi Client Arena".to_owned(),
        max_clients: 8,
        sv_fps: 20,
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("multidm", cfg);

    let mut clients = [
        TestClient::new(
            ipv4(192, 168, 10, 1, 27961),
            1001,
            "Alpha",
            ProtocolCompat::Modern,
        ),
        TestClient::new(
            ipv4(192, 168, 10, 2, 27962),
            1002,
            "Bravo",
            ProtocolCompat::Modern,
        ),
        TestClient::new(
            ipv4(192, 168, 10, 2, 27963),
            1003,
            "Charlie",
            ProtocolCompat::Modern,
        ),
    ];

    for (idx, cl) in clients.iter_mut().enumerate() {
        let now = 1000 + i32::try_from(idx).unwrap_or(0) * 50;
        must_ok(cl.connect_handshake(&mut server, now, 20, None), "join");
        assert_eq!(
            cl.client_num,
            i32::try_from(idx).unwrap_or(-1),
            "sequential slot index"
        );
    }

    for frame in 1..=5_i32 {
        let sim_time = frame * 50;
        for (idx, cl) in clients.iter_mut().enumerate() {
            let cmd = UserCmd {
                server_time: sim_time,
                forward_move: if idx == 0 {
                    127
                } else if idx == 1 {
                    -100
                } else {
                    0
                },
                right_move: if idx == 2 { 127 } else { 0 },
                ..UserCmd::default()
            };
            let cmds: &[&str] = match (frame, idx) {
                (2, 0) => &["say glhf everyone"],
                (3, 1) => &["userinfo \"\\name\\BravoRenamed\\rate\\25000\\snaps\\20\""],
                _ => &[],
            };
            let _ = cl.send_packet(
                &mut server,
                2000 + sim_time,
                cmds,
                Some((MoveDeltaMode::Delta, &[cmd])),
            );
        }
        assert_eq!(server.active_client_count(), 3, "3 active on frame {frame}");

        let outbound = server.run_frame(50);
        assert_eq!(outbound.len(), 3, "3 snapshots emitted on frame {frame}");
        for cl in &mut clients {
            cl.process_server_datagrams(&outbound);
        }
    }

    assert_eq!(
        must_some(server.client(1), "slot 1").name,
        "BravoRenamed",
        "CLC_CLIENTCOMMAND userinfo updates name"
    );
    assert_multi_client_snapshots(&clients);
}

#[test]
fn snapshot_msec_throttles_lower_snaps_clients() {
    let mut server = spawn_synthetic_server("snapsmap", LocalServerConfig::default());
    let mut client = TestClient::new(
        ipv4(10, 30, 0, 1, 27961),
        901,
        "LowSnaps",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 10, None),
        "join",
    );
    assert_eq!(
        must_some(server.client(0), "slot 0").snapshot_msec,
        100,
        "snaps=10 sets snapshot_msec=100"
    );

    activate_client(&mut client, &mut server, 1010, 50);
    assert_eq!(server.run_frame(50).len(), 1, "tick 1 sends snapshot #1");
    assert!(
        server.run_frame(50).is_empty(),
        "tick 2 throttled when elapsed (50ms) < snapshot_msec (100ms)"
    );
    assert_eq!(server.run_frame(50).len(), 1, "tick 3 sends snapshot #2");
}

#[test]
fn stale_server_id_triggers_gamestate_retransmission() {
    let cfg = LocalServerConfig {
        server_id: 500,
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("stalemap", cfg);
    let mut client = TestClient::new(
        ipv4(10, 40, 0, 1, 27961),
        950,
        "Rejoiner",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 20, None),
        "join",
    );
    assert_eq!(client.gamestate_count, 1, "initial gamestate received");

    // Client sends a packet referencing an outdated server_id.
    client.server_id = 499;
    let resend = client.send_packet(&mut server, 1050, &[], None);
    assert!(
        !resend.is_empty(),
        "stale server_id must trigger gamestate retransmission"
    );
    client.process_server_datagrams(&resend);
    assert_eq!(
        client.gamestate_count, 2,
        "client received resent gamestate"
    );
    assert_eq!(client.server_id, 500, "client refreshed server_id to 500");
}

// ============================================================================
// 6. Operator Console Commands (`sv_ccmds`) & Error Handling
// ============================================================================

#[test]
fn console_commands_bridge_status_info_say_devmap_and_killserver() {
    let cfg = LocalServerConfig {
        hostname: "Admin Test Server".to_owned(),
        ..LocalServerConfig::default()
    };
    let mut server = spawn_synthetic_server("adminmap", cfg);

    let mut client = TestClient::new(
        ipv4(198, 51, 100, 77, 27961),
        1111,
        "Target",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 20, None),
        "join",
    );
    activate_client(&mut client, &mut server, 1020, 50);

    let status = must_ok(server.execute_console_command("status", 1050), "status").join("\n");
    assert!(
        status.contains("map: adminmap") && status.contains("Target"),
        "status table must show map and player"
    );
    let si = must_ok(
        server.execute_console_command("serverinfo", 1060),
        "serverinfo",
    )
    .join("\n");
    assert!(
        si.contains("Admin Test Server"),
        "serverinfo shows hostname"
    );
    let sysi = must_ok(
        server.execute_console_command("systeminfo", 1060),
        "systeminfo",
    )
    .join("\n");
    assert!(sysi.contains("sv_serverid"), "systeminfo shows sv_serverid");
    let dump = must_ok(
        server.execute_console_command("dumpuser Target", 1060),
        "dumpuser",
    )
    .join("\n");
    assert!(dump.contains("Target"), "dumpuser shows player info");

    let say_out = must_ok(
        server.execute_console_command("say maintenance soon", 1070),
        "say",
    );
    assert_eq!(say_out, vec!["console: maintenance soon"], "say output");
    let snap = server.run_frame(50);
    client.process_server_datagrams(&snap);
    assert!(
        client
            .server_commands
            .iter()
            .any(|(_, s)| s.contains("console: maintenance soon")),
        "active client received console say"
    );

    let _ = must_ok(
        server.execute_console_command("devmap q3dm17", 4300),
        "devmap",
    );
    assert_eq!(
        server.pending_map_load().map(|p| p.map_name.as_str()),
        Some("q3dm17"),
        "devmap records map load plan"
    );

    let _ = must_ok(
        server.execute_console_command("killserver", 4400),
        "killserver",
    );
    assert_eq!(
        server.lifecycle_state(),
        ServerLifecycleState::Dead,
        "killserver transitions server to Dead"
    );
    assert!(
        matches!(
            server.execute_console_command("status", 4500),
            Err(LocalServerError::ServerNotRunning(
                ServerLifecycleState::Dead
            ))
        ),
        "commands after killserver return ServerNotRunning"
    );
}

#[test]
fn console_commands_kick_banaddr_and_exceptaddr() {
    let mut server = spawn_synthetic_server("banmap", LocalServerConfig::default());
    let mut client = TestClient::new(
        ipv4(198, 51, 100, 77, 27961),
        1111,
        "Target",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 20, None),
        "join",
    );
    activate_client(&mut client, &mut server, 1020, 50);

    let _ = must_ok(
        server.execute_console_command("banaddr 198.51.100.77/32", 1080),
        "banaddr",
    );
    assert_eq!(server.bans().len(), 1, "ban list should record 1 rule");
    let kick = must_ok(server.execute_console_command("kick Target", 1090), "kick");
    assert!(
        kick[0].contains("Target") && kick[0].contains("was kicked"),
        "kick confirmation message"
    );
    assert_eq!(
        client_state(&server, 0),
        ClientState::Zombie,
        "kicked -> Zombie"
    );

    let _ = server.run_frame(2500);
    let mut banned = TestClient::new(
        ipv4(198, 51, 100, 77, 27969),
        1112,
        "Target",
        ProtocolCompat::Modern,
    );
    assert!(
        banned
            .connect_handshake(&mut server, 4000, 20, None)
            .is_err_and(|msg| msg.contains("You are banned")),
        "banned IP must be rejected"
    );

    let _ = must_ok(
        server.execute_console_command("exceptaddr 198.51.100.77/32", 4100),
        "exceptaddr",
    );
    let mut excepted = TestClient::new(
        ipv4(198, 51, 100, 77, 27970),
        1113,
        "Target",
        ProtocolCompat::Modern,
    );
    must_ok(
        excepted.connect_handshake(&mut server, 4200, 20, None),
        "excepted IP allowed",
    );
}

#[test]
fn console_map_restart_resets_time_and_toggles_servercount_flag() {
    let mut server = spawn_synthetic_server("restartmap", LocalServerConfig::default());
    let mut client = TestClient::new(
        ipv4(10, 50, 0, 1, 27961),
        1200,
        "Runner",
        ProtocolCompat::Modern,
    );
    must_ok(
        client.connect_handshake(&mut server, 1000, 20, None),
        "join",
    );
    activate_client(&mut client, &mut server, 1020, 50);

    let s1 = server.run_frame(50);
    client.process_server_datagrams(&s1);
    let _ = server.run_frame(200);
    assert_eq!(server.server_time(), 250, "server_time advanced to 250ms");
    assert_eq!(
        client.snapshots[0].snapshot.snap_flags & SNAPFLAG_SERVERCOUNT,
        0,
        "initial SNAPFLAG_SERVERCOUNT bit is 0"
    );

    let _ = must_ok(
        server.execute_console_command("map_restart 0", 1300),
        "map_restart 0",
    );
    assert_eq!(
        server.server_time(),
        0,
        "map_restart 0 resets server_time to 0"
    );

    let s_after = server.run_frame(50);
    client.process_server_datagrams(&s_after);
    let latest = must_some(client.snapshots.last(), "snapshot after restart");
    assert_eq!(
        latest.last_frame, 0,
        "post-restart snapshot is uncompressed"
    );
    assert_ne!(
        latest.snapshot.snap_flags & SNAPFLAG_SERVERCOUNT,
        0,
        "map_restart must toggle SNAPFLAG_SERVERCOUNT"
    );
}

#[test]
fn spawn_rejects_empty_map_name_and_corrupt_bsp() {
    let bsp = make_synthetic_ibsp();
    let empty_err =
        LocalServer::spawn_from_bsp_bytes("   ", &bsp, None, LocalServerConfig::default());
    assert!(
        matches!(empty_err, Err(LocalServerError::InvalidMapName)),
        "blank map name must return InvalidMapName"
    );

    let bad_bsp = LocalServer::spawn_from_bsp_bytes(
        "corrupt",
        b"NOT_A_VALID_BSP",
        None,
        LocalServerConfig::default(),
    );
    assert!(
        matches!(bad_bsp, Err(LocalServerError::ClipMap(_))),
        "corrupt BSP bytes must return ClipMap error"
    );
}
