//! Live-UDP integration tests for `ioq3_server::dedicated`.

use std::error::Error as _;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::path::PathBuf;
use std::time::Duration;

use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::msg::{Msg, UserCmd, hash_key};
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetAdrType, NetChan, NetSrc};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_server::dedicated::{
    DEFAULT_SERVER_PORT, DedicatedError, DedicatedLaunchArgs, DedicatedServerRunner,
    FLATLINE_TOKEN, HEARTBEAT_TOKEN, MASTER_HEARTBEAT_MSEC, net_adr_to_socket_addr,
    socket_addr_to_net_adr,
};
use ioq3_server::sv_client::{
    CLC_CLIENTCOMMAND, CLC_EOF, CLC_MOVE, CLC_MOVENODELTA, ClientState, MAX_RELIABLE_COMMANDS,
    MoveDeltaMode, PROTOCOL_VERSION, ProtocolCompat, SVC_BASELINE, SVC_CONFIGSTRING, SVC_EOF,
    SVC_GAMESTATE, SVC_SERVERCOMMAND, SVC_SNAPSHOT,
};
use ioq3_server::sv_init::{CS_SERVERINFO, CS_SYSTEMINFO, ServerLifecycleState};
use ioq3_server::sv_loopback::{CheatPolicy, LocalServer, LocalServerConfig, PureMode};
use ioq3_server::sv_main::{
    OOB_HEADER, format_heartbeat_packet, format_oob_connect_packet, format_oob_packet,
    is_oob_packet, sv_netchan_decode, sv_netchan_encode,
};
use ioq3_server::sv_snapshot::{ClientSnapshot, read_snapshot_from_msg, write_snapshot_to_msg};

// ============================================================================
// Synthetic IBSP v46 builder & assertion helpers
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
        "\"message\" \"Dedicated UDP Arena\"\n",
        "}\n",
        "{\n",
        "\"classname\" \"info_player_deathmatch\"\n",
        "\"origin\" \"64 0 24\"\n",
        "}\n",
        "{\n",
        "\"classname\" \"info_player_deathmatch\"\n",
        "\"origin\" \"-64 64 24\"\n",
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
    push_i32(&mut vis, 1);
    push_i32(&mut vis, 1);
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
    push_u32(&mut out, 0x5053_4249);
    push_i32(&mut out, 46);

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

fn info_key(bytes: &[u8], key: &[u8]) -> Option<String> {
    info_value_for_key(bytes, key)
        .ok()
        .map(|val| String::from_utf8_lossy(&val).into_owned())
}

fn bind_ephemeral_udp() -> UdpSocket {
    let sock = must_ok(
        UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0))),
        "ephemeral localhost UDP bind should succeed",
    );
    must_ok(
        sock.set_read_timeout(Some(Duration::from_millis(500))),
        "UDP read timeout should configure",
    );
    sock
}

fn recv_udp_blocking(sock: &UdpSocket) -> (Vec<u8>, SocketAddr) {
    let mut buf = vec![0_u8; MAX_MSGLEN];
    loop {
        match sock.recv_from(&mut buf) {
            Ok((len, from)) => {
                buf.truncate(len);
                return (buf, from);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => panic!("expected UDP datagram within timeout, got error: {err}"),
        }
    }
}

fn try_recv_udp_nonblocking(sock: &UdpSocket) -> Option<(Vec<u8>, SocketAddr)> {
    must_ok(
        sock.set_nonblocking(true),
        "switch socket to nonblocking for drain",
    );
    let mut buf = vec![0_u8; MAX_MSGLEN];
    let result = loop {
        match sock.recv_from(&mut buf) {
            Ok((len, from)) => {
                buf.truncate(len);
                break Some((buf, from));
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                break None;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => panic!("unexpected UDP recv error during drain: {err}"),
        }
    };
    must_ok(
        sock.set_nonblocking(false),
        "restore blocking mode with timeout",
    );
    must_ok(
        sock.set_read_timeout(Some(Duration::from_millis(500))),
        "restore UDP read timeout",
    );
    result
}

fn oob_body(packet: &[u8]) -> String {
    assert!(
        is_oob_packet(packet),
        "expected 0xffffffff OOB prefix, got {packet:?}"
    );
    String::from_utf8_lossy(&packet[OOB_HEADER.len()..]).into_owned()
}

fn spawn_live_runner(
    map_name: &str,
    cfg: LocalServerConfig,
) -> (DedicatedServerRunner, SocketAddr) {
    let bsp = make_synthetic_ibsp();
    let server = must_ok(
        LocalServer::spawn_from_bsp_bytes(map_name, &bsp, None, cfg),
        "synthetic BSP server spawn should succeed",
    );
    let bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let runner = must_ok(
        DedicatedServerRunner::bind_with_local_server(bind_addr, server),
        "dedicated UDP runner bind should succeed",
    );
    let local_addr = must_ok(runner.local_addr(), "local_addr should succeed");
    assert_ne!(
        local_addr.port(),
        0,
        "ephemeral bind must assign a non-zero UDP port"
    );
    (runner, local_addr)
}

// ============================================================================
// Live UDP Quake III Client Harness
// ============================================================================

#[derive(Debug)]
struct ReceivedSnapshot {
    message_num: i32,
    last_frame: i32,
    snapshot: ClientSnapshot,
}

#[derive(Debug)]
struct UdpTestClient {
    socket: UdpSocket,
    local_addr: SocketAddr,
    server_addr: SocketAddr,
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

impl UdpTestClient {
    fn new(server_addr: SocketAddr, qport: i32, name: &str, compat: ProtocolCompat) -> Self {
        let socket = bind_ephemeral_udp();
        let local_addr = must_ok(socket.local_addr(), "client local_addr should succeed");
        Self {
            socket,
            local_addr,
            server_addr,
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

    fn send_raw_udp(&self, payload: &[u8]) {
        let sent = must_ok(
            self.socket.send_to(payload, self.server_addr),
            "client UDP send_to should succeed",
        );
        assert_eq!(
            sent,
            payload.len(),
            "client UDP send_to should transmit full datagram"
        );
    }

    fn query_oob(&self, runner: &mut DedicatedServerRunner, cmd: &str, now_ms: i32) -> String {
        let req = format_oob_packet(cmd);
        self.send_raw_udp(&req);
        let stats = must_ok(
            runner.poll_and_step(now_ms, 0),
            "server poll_and_step for OOB query should succeed",
        );
        assert!(
            stats.packets_received >= 1 && stats.packets_sent >= 1,
            "server must receive OOB query and emit reply"
        );
        let (reply, from) = recv_udp_blocking(&self.socket);
        assert_eq!(
            from, self.server_addr,
            "OOB reply must originate from dedicated server socket"
        );
        oob_body(&reply)
    }

    fn connect_handshake(&mut self, runner: &mut DedicatedServerRunner, now_ms: i32, snaps: i32) {
        let chal_reply = self.query_oob(runner, "getchallenge 424242 Quake3Arena", now_ms);
        let parts: Vec<&str> = chal_reply.split_whitespace().collect();
        assert_eq!(
            parts.first().copied(),
            Some("challengeResponse"),
            "expected challengeResponse OOB reply, got {chal_reply:?}"
        );
        self.challenge = must_ok(
            must_some(parts.get(1), "challenge token missing").parse::<i32>(),
            "challenge token should parse as i32",
        );

        let userinfo = format!(
            "\\protocol\\{PROTOCOL_VERSION}\\challenge\\{}\\qport\\{}\\name\\{}\\rate\\25000\\snaps\\{snaps}",
            self.challenge, self.qport, self.name
        );
        let connect_pkt = match self.compat {
            ProtocolCompat::Modern => format_oob_packet(&format!("connect \"{userinfo}\"")),
            ProtocolCompat::Legacy => format_oob_connect_packet(&userinfo),
        };
        self.send_raw_udp(&connect_pkt);
        let stats = must_ok(
            runner.poll_and_step(now_ms + 10, 0),
            "server poll_and_step for connect should succeed",
        );
        assert!(
            stats.packets_received >= 1 && stats.packets_sent >= 2,
            "connect should emit connectResponse plus NetChan gamestate"
        );

        let (first_pkt, from) = recv_udp_blocking(&self.socket);
        assert_eq!(
            from, self.server_addr,
            "connectResponse must come from server socket"
        );
        let first_text = oob_body(&first_pkt);
        assert!(
            first_text.starts_with("connectResponse"),
            "expected connectResponse, got {first_text:?}"
        );

        self.netchan.setup(
            NetSrc::Client,
            socket_addr_to_net_adr(self.server_addr),
            self.qport,
            self.challenge,
            self.compat == ProtocolCompat::Legacy,
        );

        // Receive gamestate (possibly fragmented over multiple UDP datagrams).
        let (gs_first, gs_from) = recv_udp_blocking(&self.socket);
        assert_eq!(
            gs_from, self.server_addr,
            "gamestate packet must come from server socket"
        );
        self.process_netchan_packet(&gs_first);
        self.drain_udp();
    }

    fn send_client_packet(
        &mut self,
        now_ms: i32,
        client_cmds: &[&str],
        move_spec: Option<(MoveDeltaMode, &[UserCmd])>,
    ) {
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
            "client NetChan transmit should succeed",
        );
        while self.netchan.unsent_fragments {
            self.netchan.transmit_next_fragment(now_ms, &mut sink);
        }

        for pkt in wire_packets {
            self.send_raw_udp(&pkt);
        }
    }

    fn recv_at_least_one_and_drain(&mut self) {
        let (pkt, from) = recv_udp_blocking(&self.socket);
        assert_eq!(
            from, self.server_addr,
            "server NetChan datagram must come from server socket"
        );
        if !is_oob_packet(&pkt) {
            self.process_netchan_packet(&pkt);
        }
        self.drain_udp();
    }

    fn drain_udp(&mut self) {
        while let Some((pkt, from)) = try_recv_udp_nonblocking(&self.socket) {
            assert_eq!(
                from, self.server_addr,
                "drained datagram must come from server socket"
            );
            if !is_oob_packet(&pkt) {
                self.process_netchan_packet(&pkt);
            }
        }
    }

    fn ack_server_cmd(&self, reliable_ack: i32) -> String {
        let slot = usize::try_from(reliable_ack & 63).unwrap_or(0);
        self.reliable_commands
            .get(slot)
            .cloned()
            .unwrap_or_default()
    }

    fn process_netchan_packet(&mut self, payload: &[u8]) {
        let mut msg = Msg::from_packet(payload, MAX_MSGLEN);
        if !self.netchan.process(&mut msg) {
            return;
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
                SVC_SNAPSHOT => self.parse_snapshot(&mut msg, server_seq),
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
                    "configstring index should be non-negative",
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
                    "baseline entity number {ent_num} out of range"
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

    fn parse_snapshot(&mut self, msg: &mut Msg, server_seq: i32) {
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
            "decoded UDP snapshot must round-trip cleanly"
        );

        self.snapshots.push(ReceivedSnapshot {
            message_num: server_seq,
            last_frame,
            snapshot,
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
            "entity number bits should decode",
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

// ============================================================================
// 1. DedicatedLaunchArgs CLI Parsing Tests
// ============================================================================

#[test]
fn launch_args_parses_quake3_cmdline_and_argv() {
    let cmdline = r#"+set sv_hostname "Rust Arena" +set sv_maxclients 16 +map q3dm17 --port 27960"#;
    let from_line = must_ok(
        DedicatedLaunchArgs::parse_command_line(cmdline),
        "command line should parse",
    );
    let from_argv = must_ok(
        DedicatedLaunchArgs::parse_args([
            "+set",
            "sv_hostname",
            "Rust Arena",
            "+set",
            "sv_maxclients",
            "16",
            "+map",
            "q3dm17",
            "--port",
            "27960",
        ]),
        "argv slice should parse",
    );

    assert_eq!(
        from_line, from_argv,
        "parse_command_line and parse_args must produce identical results"
    );
    assert_eq!(
        from_line.hostname, "Rust Arena",
        "sv_hostname should match quoted value"
    );
    assert_eq!(
        from_line.max_clients, 16,
        "sv_maxclients should update max_clients"
    );
    assert_eq!(
        from_line.map.as_deref(),
        Some("q3dm17"),
        "+map should set initial map name"
    );
    assert_eq!(
        from_line.port, DEFAULT_SERVER_PORT,
        "--port 27960 should set default Quake III port"
    );
    assert_eq!(
        from_line.bind_addr(),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 27960),
        "default bind address should be 0.0.0.0:27960"
    );
    assert_eq!(
        from_line.cvar("SV_HOSTNAME"),
        Some("Rust Arena"),
        "cvar lookup should be case-insensitive"
    );
    assert_eq!(
        from_line.cvar("sv_maxclients"),
        Some("16"),
        "cvar table should record sv_maxclients"
    );

    let cfg = from_line.to_local_server_config();
    assert_eq!(
        cfg.hostname, "Rust Arena",
        "LocalServerConfig should inherit hostname"
    );
    assert_eq!(
        cfg.max_clients, 16,
        "LocalServerConfig should inherit max_clients"
    );
    assert_eq!(
        cfg.map_name, "q3dm17",
        "LocalServerConfig should inherit map_name"
    );
}

#[test]
fn launch_args_parses_all_flags_and_quake_directives() {
    let cmdline = concat!(
        r#"--bind 127.0.0.1 --port=27961 --maxclients 12 --hostname "Frag Factory" "#,
        r#"--sv-fps 30 --basedir /opt/quake3 --rcon-password s3cr3t --master 127.0.0.1:27950 "#,
        r#"+exec server.cfg +exec rotation.cfg +set g_gametype 4 +set sv_pure 1 "#,
        r#"+set g_password arena +set fraglimit 30 +devmap q3dm17 +vstr d1"#
    );
    let args = must_ok(
        DedicatedLaunchArgs::parse_command_line(cmdline),
        "full flag set should parse cleanly",
    );

    assert_eq!(
        args.bind_addr(),
        SocketAddr::from(([127, 0, 0, 1], 27961)),
        "bind_addr should reflect --bind and --port="
    );
    assert_eq!(args.max_clients, 12, "--maxclients should set 12");
    assert_eq!(
        args.hostname, "Frag Factory",
        "--hostname should set quoted hostname"
    );
    assert_eq!(args.sv_fps, 30, "--sv-fps should set 30");
    assert_eq!(
        args.basedir,
        Some(PathBuf::from("/opt/quake3")),
        "--basedir should set PathBuf"
    );
    assert_eq!(
        args.rcon_password.as_deref(),
        Some("s3cr3t"),
        "--rcon-password should set rcon password"
    );
    assert_eq!(
        args.master_servers,
        vec!["127.0.0.1:27950".to_owned()],
        "--master should record master address"
    );
    assert_eq!(
        args.exec_configs,
        vec!["server.cfg".to_owned(), "rotation.cfg".to_owned()],
        "+exec configs should preserve order"
    );
    assert_eq!(args.gametype, 4, "+set g_gametype should parse CTF (4)");
    assert_eq!(
        args.pure_mode,
        PureMode::Enabled,
        "+set sv_pure 1 should enable pure mode"
    );
    assert_eq!(
        args.cheats,
        CheatPolicy::Enabled,
        "+devmap should enable cheats"
    );
    assert_eq!(
        args.password.as_deref(),
        Some("arena"),
        "+set g_password should store password"
    );
    assert_eq!(
        args.cvar("fraglimit"),
        Some("30"),
        "custom cvars should be preserved in cvars list"
    );
    assert_eq!(
        args.startup_commands,
        vec!["vstr d1".to_owned()],
        "unknown +commands should be queued in startup_commands"
    );
}

#[test]
fn launch_args_rejects_malformed_inputs() {
    let invalid_cases = [
        "--port",
        "--port 70000",
        "--bind not-an-ip",
        "--maxclients 0",
        "--maxclients 65",
        "--sv-fps 0",
        "--sv-fps 2000",
        "--unknown-flag 1",
        "+set",
        "+set sv_hostname",
        "+set sv_hostname +map q3dm17",
        "+map",
        "+map ../escape",
        "+exec",
        r#"+set sv_hostname "unterminated"#,
        "bare_positional",
    ];

    for case in invalid_cases {
        let err = DedicatedLaunchArgs::parse_command_line(case);
        assert!(
            matches!(err, Err(DedicatedError::InvalidArgs(_))),
            "expected InvalidArgs for {case:?}, got {err:?}"
        );
    }
}

// ============================================================================
// 2. SocketAddr <-> NetAdr Round-Trip Tests (IPv4 & IPv6)
// ============================================================================

#[test]
fn socket_addr_net_adr_round_trips_ipv4_and_ipv6() {
    let v4 = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 27960));
    let net_v4 = socket_addr_to_net_adr(v4);
    assert_eq!(net_v4.kind, NetAdrType::Ip, "IPv4 kind must be Ip");
    assert_eq!(net_v4.ip, [127, 0, 0, 1], "IPv4 octets must match");
    assert_eq!(
        net_v4.port,
        27960_u16.to_be(),
        "NetAdr port must be stored in network byte order"
    );
    assert_eq!(
        net_v4.adr_to_string_with_port(),
        "127.0.0.1:27960",
        "NetAdr formatting must print host-order port"
    );
    assert_eq!(
        net_adr_to_socket_addr(net_v4),
        Some(v4),
        "IPv4 localhost SocketAddr must round-trip losslessly"
    );

    let v4_lan = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 10, 42), 27965));
    let net_v4_lan = socket_addr_to_net_adr(v4_lan);
    assert_eq!(
        net_adr_to_socket_addr(net_v4_lan),
        Some(v4_lan),
        "IPv4 LAN SocketAddr must round-trip losslessly"
    );

    let v6_loopback = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 27961, 0, 0));
    let net_v6_lo = socket_addr_to_net_adr(v6_loopback);
    assert_eq!(net_v6_lo.kind, NetAdrType::Ip6, "IPv6 kind must be Ip6");
    assert_eq!(
        net_v6_lo.adr_to_string_with_port(),
        "[::1]:27961",
        "IPv6 NetAdr formatting must print bracketed address and port"
    );
    assert_eq!(
        net_adr_to_socket_addr(net_v6_lo),
        Some(v6_loopback),
        "IPv6 loopback must round-trip losslessly"
    );

    let v6_scoped = SocketAddr::V6(SocketAddrV6::new(
        Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1),
        30001,
        0,
        7,
    ));
    let net_v6_scoped = socket_addr_to_net_adr(v6_scoped);
    assert_eq!(net_v6_scoped.scope_id, 7, "IPv6 scope_id must be preserved");
    assert_eq!(
        net_adr_to_socket_addr(net_v6_scoped),
        Some(v6_scoped),
        "scoped IPv6 SocketAddr must round-trip losslessly"
    );

    for non_udp in [
        NetAdrType::Bad,
        NetAdrType::Bot,
        NetAdrType::Loopback,
        NetAdrType::Unspec,
    ] {
        let adr = NetAdr {
            kind: non_udp,
            ..NetAdr::default()
        };
        assert_eq!(
            net_adr_to_socket_addr(adr),
            None,
            "{non_udp:?} should not convert to a UDP SocketAddr"
        );
    }
}

// ============================================================================
// 3. Real Live-UDP End-to-End Multiplayer Match Lifecycle Test
// ============================================================================

fn assert_initial_udp_queries(
    runner: &mut DedicatedServerRunner,
    alice: &UdpTestClient,
    bob: &UdpTestClient,
) {
    let status_reply = alice.query_oob(runner, "getstatus statChal1", 100);
    assert!(
        status_reply.starts_with("statusResponse\n"),
        "expected statusResponse header, got {status_reply:?}"
    );
    let status_info_line = must_some(
        status_reply.lines().nth(1),
        "statusResponse should contain info line",
    );
    assert_eq!(
        info_key(status_info_line.as_bytes(), b"challenge").as_deref(),
        Some("statChal1"),
        "statusResponse must echo challenge"
    );
    assert_eq!(
        info_key(status_info_line.as_bytes(), b"sv_hostname").as_deref(),
        Some("Rust UDP Arena"),
        "statusResponse must report configured hostname"
    );
    assert_eq!(
        info_key(status_info_line.as_bytes(), b"mapname").as_deref(),
        Some("q3dm17"),
        "statusResponse must report mapname"
    );

    let info_reply = bob.query_oob(runner, "getinfo infoChal2", 120);
    assert!(
        info_reply.starts_with("infoResponse\n"),
        "expected infoResponse header, got {info_reply:?}"
    );
    let info_line = must_some(
        info_reply.lines().nth(1),
        "infoResponse should contain info string",
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"challenge").as_deref(),
        Some("infoChal2"),
        "infoResponse must echo challenge"
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"hostname").as_deref(),
        Some("Rust UDP Arena"),
        "infoResponse must report hostname"
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"clients").as_deref(),
        Some("0"),
        "infoResponse must report 0 connected clients initially"
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"sv_maxclients").as_deref(),
        Some("8"),
        "infoResponse must report sv_maxclients"
    );
}

fn assert_live_status_and_delta_snapshots(
    runner: &mut DedicatedServerRunner,
    server_addr: SocketAddr,
    alice: &mut UdpTestClient,
    bob: &mut UdpTestClient,
    now_ms: &mut i32,
) {
    let status_lines = must_ok(
        runner.execute_command("status", *now_ms),
        "console status command should succeed",
    );
    let status_joined = status_lines.join("\n");
    assert!(
        status_joined.contains("Alice") && status_joined.contains(&alice.local_addr.to_string()),
        "status table must list Alice with her real UDP socket address: {status_joined}"
    );
    assert!(
        status_joined.contains("Bob") && status_joined.contains(&bob.local_addr.to_string()),
        "status table must list Bob with his real UDP socket address: {status_joined}"
    );

    let observer = UdpTestClient::new(server_addr, 3003, "Observer", ProtocolCompat::Modern);
    let live_info = observer.query_oob(runner, "getinfo liveCheck", *now_ms + 10);
    let live_info_line = must_some(live_info.lines().nth(1), "live infoResponse line");
    assert_eq!(
        info_key(live_info_line.as_bytes(), b"clients").as_deref(),
        Some("2"),
        "getinfo must report 2 connected clients"
    );
    assert_eq!(
        info_key(live_info_line.as_bytes(), b"g_humanplayers").as_deref(),
        Some("2"),
        "getinfo must report 2 human players"
    );

    let initial_alice_x = alice.snapshots[0].snapshot.ps.origin[0];
    for step_idx in 1..=3 {
        *now_ms += 50;
        let cmd_time = 100 + step_idx * 50;
        let a_cmd = UserCmd {
            server_time: cmd_time,
            forward_move: 127,
            ..UserCmd::default()
        };
        let b_cmd = UserCmd {
            server_time: cmd_time,
            right_move: -127,
            ..UserCmd::default()
        };
        alice.send_client_packet(*now_ms, &[], Some((MoveDeltaMode::Delta, &[a_cmd])));
        bob.send_client_packet(*now_ms, &[], Some((MoveDeltaMode::Delta, &[b_cmd])));

        let stats = must_ok(
            runner.poll_and_step(*now_ms, 50),
            "subsequent UDP frame step should succeed",
        );
        assert_eq!(stats.frames_stepped, 1, "each 50 ms step runs 1 frame");
        assert_eq!(stats.active_clients, 2, "both clients stay Active");

        alice.recv_at_least_one_and_drain();
        bob.recv_at_least_one_and_drain();
    }

    let alice_latest = must_some(alice.snapshots.last(), "Alice should have delta snapshots");
    let bob_latest = must_some(bob.snapshots.last(), "Bob should have delta snapshots");
    assert!(
        alice_latest.last_frame > 0,
        "subsequent snapshots for Alice must be delta-compressed (last_frame > 0), got {}",
        alice_latest.last_frame
    );
    assert!(
        bob_latest.last_frame > 0,
        "subsequent snapshots for Bob must be delta-compressed (last_frame > 0), got {}",
        bob_latest.last_frame
    );
    assert!(
        alice_latest.snapshot.ps.origin[0] > initial_alice_x,
        "Alice forward CLC_MOVE over UDP must advance player origin X ({} -> {})",
        initial_alice_x,
        alice_latest.snapshot.ps.origin[0]
    );
    assert!(
        alice_latest
            .snapshot
            .entities
            .iter()
            .any(|ent| ent.number == bob.client_num),
        "Alice's UDP snapshot must include Bob's linked player entity"
    );
}

fn assert_clean_udp_disconnect(
    runner: &mut DedicatedServerRunner,
    alice: &mut UdpTestClient,
    bob: &mut UdpTestClient,
    now_ms: i32,
) {
    alice.send_client_packet(now_ms, &["disconnect"], None);
    bob.send_client_packet(now_ms, &["disconnect"], None);

    let disc_stats = must_ok(
        runner.poll_and_step(now_ms, 50),
        "poll_and_step for disconnect should succeed",
    );
    assert_eq!(
        disc_stats.active_clients, 0,
        "no clients should remain Active after clean disconnect"
    );
    assert_eq!(
        must_some(runner.server().client(0), "slot 0").state,
        ClientState::Zombie,
        "Alice should enter Zombie state immediately after disconnect"
    );
    assert_eq!(
        must_some(runner.server().client(1), "slot 1").state,
        ClientState::Zombie,
        "Bob should enter Zombie state immediately after disconnect"
    );

    alice.recv_at_least_one_and_drain();
    bob.recv_at_least_one_and_drain();
    assert!(
        alice
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.contains("disconnect")),
        "Alice should receive final reliable disconnect command over UDP"
    );
    assert!(
        bob.server_commands
            .iter()
            .any(|(_, cmd)| cmd.contains("disconnect")),
        "Bob should receive final reliable disconnect command over UDP"
    );

    let expire_stats = must_ok(
        runner.poll_and_step(now_ms + 2_500, 2_500),
        "zombie expiry poll_and_step should succeed",
    );
    assert_eq!(expire_stats.active_clients, 0, "still 0 active clients");
    assert_eq!(
        must_some(runner.server().client(0), "slot 0").state,
        ClientState::Free,
        "Alice slot should become Free after sv_zombietime"
    );
    assert_eq!(
        must_some(runner.server().client(1), "slot 1").state,
        ClientState::Free,
        "Bob slot should become Free after sv_zombietime"
    );
    assert!(
        runner.total_packets_in() >= 10 && runner.total_packets_out() >= 10,
        "cumulative UDP packet counters must track live traffic (in={}, out={})",
        runner.total_packets_in(),
        runner.total_packets_out()
    );
}

#[test]
fn live_udp_two_clients_query_handshake_move_delta_snapshots_and_disconnect() {
    let cfg = LocalServerConfig {
        max_clients: 8,
        sv_fps: 20,
        hostname: "Rust UDP Arena".to_owned(),
        ..LocalServerConfig::default()
    };
    let (mut runner, server_addr) = spawn_live_runner("q3dm17", cfg);
    let mut alice = UdpTestClient::new(server_addr, 1001, "Alice", ProtocolCompat::Modern);
    let mut bob = UdpTestClient::new(server_addr, 2002, "Bob", ProtocolCompat::Modern);

    // 1. Query `getstatus` and `getinfo` over real UDP sockets.
    assert_initial_udp_queries(&mut runner, &alice, &bob);

    // 2. Complete full UDP getchallenge -> connect -> connectResponse -> gamestate.
    alice.connect_handshake(&mut runner, 200, 20);
    bob.connect_handshake(&mut runner, 250, 20);
    assert_eq!(
        alice.gamestate_count, 1,
        "Alice must receive gamestate over UDP"
    );
    assert_eq!(
        bob.gamestate_count, 1,
        "Bob must receive gamestate over UDP"
    );
    assert_eq!(alice.client_num, 0, "Alice should occupy slot 0");
    assert_eq!(bob.client_num, 1, "Bob should occupy slot 1");
    assert_eq!(
        alice.server_id,
        runner.server().server_id(),
        "Alice must parse server_id from gamestate CS_SYSTEMINFO"
    );
    assert_eq!(
        bob.checksum_feed,
        runner.server().checksum_feed(),
        "Bob must receive matching checksum_feed"
    );
    assert!(
        alice.configstring(CS_SERVERINFO).is_some(),
        "Alice gamestate must include CS_SERVERINFO"
    );

    // 3. Send initial CLC_MOVE over UDP so both clients become Active and receive snapshots.
    let mut now_ms = 300;
    let alice_cmd = UserCmd {
        server_time: 100,
        forward_move: 127,
        ..UserCmd::default()
    };
    let bob_cmd = UserCmd {
        server_time: 100,
        right_move: 127,
        ..UserCmd::default()
    };
    alice.send_client_packet(now_ms, &[], Some((MoveDeltaMode::Delta, &[alice_cmd])));
    bob.send_client_packet(now_ms, &[], Some((MoveDeltaMode::Delta, &[bob_cmd])));

    let step1 = must_ok(
        runner.poll_and_step(now_ms, 50),
        "poll_and_step after initial CLC_MOVE should succeed",
    );
    assert_eq!(
        step1.packets_received, 2,
        "server must drain both clients' CLC_MOVE UDP datagrams"
    );
    assert_eq!(
        step1.frames_stepped, 1,
        "50 ms at 20 Hz should step exactly 1 server tick"
    );
    assert_eq!(
        step1.active_clients, 2,
        "both UDP clients must become Active after CLC_MOVE"
    );
    assert_eq!(
        must_some(runner.server().client(0), "slot 0").state,
        ClientState::Active,
        "Alice slot must be Active"
    );
    assert_eq!(
        must_some(runner.server().client(1), "slot 1").state,
        ClientState::Active,
        "Bob slot must be Active"
    );

    alice.recv_at_least_one_and_drain();
    bob.recv_at_least_one_and_drain();
    assert_eq!(
        alice.snapshots.len(),
        1,
        "Alice should receive initial snapshot over UDP"
    );
    assert_eq!(
        bob.snapshots.len(),
        1,
        "Bob should receive initial snapshot over UDP"
    );
    assert_eq!(
        alice.snapshots[0].last_frame, 0,
        "first snapshot must be uncompressed (last_frame == 0)"
    );

    // 4. Verify status/getinfo and delta-compressed snapshots over UDP.
    assert_live_status_and_delta_snapshots(
        &mut runner,
        server_addr,
        &mut alice,
        &mut bob,
        &mut now_ms,
    );

    // 5. Cleanly disconnect both clients over UDP and verify slot reclamation.
    assert_clean_udp_disconnect(&mut runner, &mut alice, &mut bob, now_ms + 50);
}

#[test]
fn live_udp_legacy_protocol68_handshake_and_snapshot() {
    let cfg = LocalServerConfig {
        protocol_compat: ProtocolCompat::Legacy,
        hostname: "Legacy Q3 1.32 Server".to_owned(),
        ..LocalServerConfig::default()
    };
    let (mut runner, server_addr) = spawn_live_runner("q3dm17", cfg);
    let mut legacy = UdpTestClient::new(server_addr, 7777, "Sarge", ProtocolCompat::Legacy);

    legacy.connect_handshake(&mut runner, 500, 20);
    assert_eq!(
        legacy.gamestate_count, 1,
        "legacy protocol-68 client must decode scrambled gamestate over UDP"
    );

    let cmd = UserCmd {
        server_time: 100,
        forward_move: 64,
        ..UserCmd::default()
    };
    legacy.send_client_packet(550, &[], Some((MoveDeltaMode::Delta, &[cmd])));
    let stats = must_ok(
        runner.poll_and_step(550, 50),
        "legacy protocol-68 step should succeed",
    );
    assert_eq!(
        stats.active_clients, 1,
        "legacy protocol-68 client must become Active"
    );

    legacy.recv_at_least_one_and_drain();
    assert_eq!(
        legacy.snapshots.len(),
        1,
        "legacy protocol-68 client must decode scrambled snapshot over UDP"
    );
}

// ============================================================================
// 4. Master-Server Heartbeat & Shutdown Flatline Tests
// ============================================================================

fn assert_recv_master_packet(
    mock_master: &UdpSocket,
    expected_from: SocketAddr,
    expected_payload: &[u8],
    context: &str,
) {
    let (pkt, from) = recv_udp_blocking(mock_master);
    assert_eq!(from, expected_from, "{context}: unexpected sender address");
    assert_eq!(pkt, expected_payload, "{context}: unexpected OOB payload");
}

fn assert_shutdown_flatline_and_suppression(
    runner: &mut DedicatedServerRunner,
    mock_master: &UdpSocket,
    server_addr: SocketAddr,
    expected_flatline: &[u8],
    after_ms: i32,
) {
    let flatlines = must_ok(
        runner.send_shutdown_heartbeats(),
        "send_shutdown_heartbeats should succeed",
    );
    assert_eq!(flatlines, 1, "shutdown must emit 1 flatline per master");
    assert!(
        runner.is_shutdown_requested(),
        "send_shutdown_heartbeats must mark shutdown_requested"
    );
    assert_recv_master_packet(
        mock_master,
        server_addr,
        expected_flatline,
        "shutdown flatline heartbeat",
    );

    let post_shutdown = must_ok(
        runner.poll_and_step(after_ms + MASTER_HEARTBEAT_MSEC, 50),
        "post-shutdown tick should succeed without sending heartbeats",
    );
    assert_eq!(
        post_shutdown.heartbeats_sent, 0,
        "periodic heartbeats must be suppressed after shutdown"
    );
    assert!(
        try_recv_udp_nonblocking(mock_master).is_none(),
        "mock master must not receive heartbeats after shutdown"
    );
}

#[test]
fn live_udp_master_server_heartbeats_and_shutdown_flatline() {
    let (mut runner, server_addr) = spawn_live_runner("q3dm17", LocalServerConfig::default());
    let mock_master = bind_ephemeral_udp();
    let master_addr = must_ok(
        mock_master.local_addr(),
        "mock master local_addr should succeed",
    );

    runner.add_master_server(master_addr);
    runner.add_master_server(master_addr);
    assert_eq!(
        runner.master_servers(),
        &[master_addr],
        "duplicate master server addresses should be deduplicated"
    );

    let expected_heartbeat = format_heartbeat_packet(HEARTBEAT_TOKEN);
    let expected_flatline = format_heartbeat_packet(FLATLINE_TOKEN);
    assert_eq!(
        oob_body(&expected_heartbeat),
        "heartbeat QuakeArena-1\n",
        "periodic heartbeat payload must match QuakeArena-1 wire format"
    );
    assert_eq!(
        oob_body(&expected_flatline),
        "heartbeat flatline\n",
        "shutdown flatline payload must match flatline wire format"
    );

    // 1. Initial tick emits the startup heartbeat immediately.
    let s1 = must_ok(
        runner.poll_and_step(1_000, 50),
        "initial heartbeat tick should succeed",
    );
    assert_eq!(s1.heartbeats_sent, 1, "initial tick must emit 1 heartbeat");
    assert_recv_master_packet(
        &mock_master,
        server_addr,
        &expected_heartbeat,
        "initial startup heartbeat",
    );

    // 2. Mid-interval tick before MASTER_HEARTBEAT_MSEC (300_000 ms) sends nothing.
    let s2 = must_ok(
        runner.poll_and_step(150_000, 50),
        "mid-interval tick should succeed",
    );
    assert_eq!(
        s2.heartbeats_sent, 0,
        "no heartbeat should fire before MASTER_HEARTBEAT_MSEC elapses"
    );
    assert!(
        try_recv_udp_nonblocking(&mock_master).is_none(),
        "mock master must not receive premature heartbeat"
    );

    // 3. Advancing to MASTER_HEARTBEAT_MSEC triggers the next periodic heartbeat.
    let s3 = must_ok(
        runner.poll_and_step(1_000 + MASTER_HEARTBEAT_MSEC, 50),
        "interval-elapsed tick should succeed",
    );
    assert_eq!(
        s3.heartbeats_sent, 1,
        "periodic heartbeat must fire once MASTER_HEARTBEAT_MSEC has elapsed"
    );
    assert_recv_master_packet(
        &mock_master,
        server_addr,
        &expected_heartbeat,
        "periodic interval heartbeat",
    );

    // 4. Console `heartbeat` command forces an immediate heartbeat on next poll.
    let cmd_out = must_ok(
        runner.execute_command("heartbeat", 302_000),
        "heartbeat console command should succeed",
    );
    assert!(
        !cmd_out.is_empty(),
        "heartbeat command should return confirmation text"
    );
    let s4 = must_ok(
        runner.poll_and_step(302_050, 50),
        "forced heartbeat tick should succeed",
    );
    assert_eq!(s4.heartbeats_sent, 1, "forced heartbeat must emit");
    assert_recv_master_packet(
        &mock_master,
        server_addr,
        &expected_heartbeat,
        "console-forced heartbeat",
    );

    // 5. Clean shutdown sends `"heartbeat flatline\n"` and suppresses further heartbeats.
    assert_shutdown_flatline_and_suppression(
        &mut runner,
        &mock_master,
        server_addr,
        &expected_flatline,
        302_050,
    );
}

// ============================================================================
// 5. Live UDP RCON, CLI Bootstrap, and Error Coverage Tests
// ============================================================================

#[test]
fn live_udp_rcon_authentication_and_commands() {
    let (mut runner, server_addr) = spawn_live_runner("q3dm17", LocalServerConfig::default());
    let admin = UdpTestClient::new(server_addr, 9001, "Admin", ProtocolCompat::Modern);

    // Without rcon password configured.
    let reply_unset = admin.query_oob(&mut runner, "rcon secret status", 100);
    assert!(
        reply_unset.contains("No rconpassword set on the server."),
        "unset rcon password should reject with Q3 message, got {reply_unset:?}"
    );

    // Configure rcon password and test bad then valid credentials.
    runner.set_rcon_password(Some("hunter2".to_owned()));
    assert_eq!(
        runner.rcon_password(),
        Some("hunter2"),
        "rcon_password accessor should reflect configured password"
    );

    let reply_bad = admin.query_oob(&mut runner, "rcon wrongpass status", 200);
    assert!(
        reply_bad.contains("Bad rconpassword."),
        "wrong rcon password must be rejected, got {reply_bad:?}"
    );

    let reply_ok = admin.query_oob(&mut runner, "rcon hunter2 status", 300);
    assert!(
        reply_ok.starts_with("print\n") && reply_ok.contains("map: q3dm17"),
        "valid rcon status must return server status table, got {reply_ok:?}"
    );

    // `killserver` via console command marks runner shutdown and server Dead.
    let kill_out = must_ok(
        runner.execute_command("killserver", 400),
        "killserver should succeed",
    );
    assert!(
        kill_out.iter().any(|line| line.contains("Server killed")),
        "killserver should report confirmation"
    );
    assert_eq!(
        runner.server().lifecycle_state(),
        ServerLifecycleState::Dead,
        "server should transition to Dead after killserver"
    );
    assert!(
        runner.is_shutdown_requested(),
        "killserver must mark dedicated runner shutdown_requested"
    );
}

#[test]
fn cli_bootstrap_binds_live_socket_and_reports_errors() {
    let bsp = make_synthetic_ibsp();
    let args = must_ok(
        DedicatedLaunchArgs::parse_command_line(
            r#"--bind 127.0.0.1 --port 0 +set sv_hostname "CLI UDP Host" +set sv_maxclients 12 +map q3dm17 --rcon-password adminpass"#,
        ),
        "CLI args should parse",
    );

    let mut runner = must_ok(
        DedicatedServerRunner::bind_from_args_with_bsp(&args, &bsp, None),
        "CLI bootstrap should spawn server and bind ephemeral socket",
    );
    let server_addr = must_ok(runner.local_addr(), "bound local_addr should succeed");
    assert_eq!(
        runner.rcon_password(),
        Some("adminpass"),
        "CLI bootstrap should propagate rcon_password"
    );

    let querier = UdpTestClient::new(server_addr, 4040, "Querier", ProtocolCompat::Modern);
    let info = querier.query_oob(&mut runner, "getinfo cliTest", 50);
    let line = must_some(info.lines().nth(1), "infoResponse line");
    assert_eq!(
        info_key(line.as_bytes(), b"hostname").as_deref(),
        Some("CLI UDP Host"),
        "live UDP infoResponse must match CLI +set sv_hostname"
    );
    assert_eq!(
        info_key(line.as_bytes(), b"sv_maxclients").as_deref(),
        Some("12"),
        "live UDP infoResponse must match CLI +set sv_maxclients"
    );
    assert_eq!(
        info_key(line.as_bytes(), b"mapname").as_deref(),
        Some("q3dm17"),
        "live UDP infoResponse must match CLI +map"
    );

    // Missing +map yields DedicatedError::InvalidArgs.
    let no_map_args = DedicatedLaunchArgs::default();
    let missing_map_err = DedicatedServerRunner::bind_from_args_with_bsp(&no_map_args, &bsp, None);
    match missing_map_err {
        Err(err @ DedicatedError::InvalidArgs(_)) => {
            assert!(
                err.to_string().contains("+map"),
                "InvalidArgs Display should explain missing +map: {err}"
            );
            assert!(
                err.source().is_none(),
                "InvalidArgs should have no inner error source"
            );
        }
        other => panic!("expected InvalidArgs for missing +map, got {other:?}"),
    }

    // Binding an already-occupied address yields DedicatedError::BindFailed with io::Error source.
    let dup_server = must_ok(
        LocalServer::spawn_from_bsp_bytes("q3dm17", &bsp, None, LocalServerConfig::default()),
        "second server spawn should succeed",
    );
    let dup_err = DedicatedServerRunner::bind_with_local_server(server_addr, dup_server);
    match dup_err {
        Err(err @ DedicatedError::BindFailed { addr, .. }) => {
            assert_eq!(
                addr, server_addr,
                "BindFailed must report the failing bind address"
            );
            assert!(
                err.source().is_some(),
                "BindFailed must expose underlying io::Error as Error::source"
            );
            assert!(
                !err.to_string().is_empty(),
                "BindFailed Display must be non-empty"
            );
        }
        other => panic!("expected BindFailed on duplicate bind, got {other:?}"),
    }
}
