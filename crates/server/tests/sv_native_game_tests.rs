//! Integration, real-BSP, and live-UDP Protocol 68/71 cross-play tests for
//! `ioq3_server::sv_native_game` (100%-native Rust game backend, zero QVM).

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::path::Path;
use std::time::Duration;

use ioq3_game::bg_misc::{TR_LINEAR, TR_STATIONARY};
use ioq3_game::bg_pmove::BUTTON_ATTACK;
use ioq3_game::bg_public::{
    CONTENTS_SOLID, EF_NODRAW, EF_TELEPORT_BIT, ET_EVENTS, ET_MISSILE, ET_MOVER, ET_PLAYER,
    ET_PORTAL, ET_PUSH_TRIGGER, ET_TELEPORT_TRIGGER, EV_BULLET_HIT_FLESH, EV_BULLET_HIT_WALL,
    EV_JUMP_PAD, EV_MISSILE_HIT, EV_MISSILE_MISS, EV_PLAYER_TELEPORT_IN, EV_PLAYER_TELEPORT_OUT,
    EV_RAILTRAIL, EV_SHOTGUN, EVENT_VALID_MSEC, GT_CTF, GT_FFA, GT_TEAM, MAX_PS_EVENTS, PERS_HITS,
    PERS_SCORE, PM_DEAD, PM_INTERMISSION, PM_NOCLIP, PM_NORMAL, STAT_ARMOR, STAT_HEALTH,
    STAT_WEAPONS, WP_GAUNTLET, WP_MACHINEGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use ioq3_game::g_client::angle_to_short;
use ioq3_game::g_main::ExitReason;
use ioq3_game::g_mover::MoverState;
use ioq3_game::g_spawn::parse_entity_lump;
use ioq3_game::g_team::Team;
use ioq3_game::g_trigger::TELEPORT_PUSH_SPEED;
use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::msg::{Msg, UserCmd, hash_key};
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetChan, NetSrc};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{dir_to_byte, vectoangles, vector_length, vector_subtract};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_server::dedicated::socket_addr_to_net_adr;
use ioq3_server::sv_client::{
    CLC_CLIENTCOMMAND, CLC_EOF, CLC_MOVE, CLC_MOVENODELTA, ClientState, MAX_RELIABLE_COMMANDS,
    MoveDeltaMode, ProtocolCompat, SVC_BASELINE, SVC_CONFIGSTRING, SVC_EOF, SVC_GAMESTATE,
    SVC_SERVERCOMMAND, SVC_SNAPSHOT,
};
use ioq3_server::sv_game::{ClientType, ConnectTiming};
use ioq3_server::sv_init::{CS_INTERMISSION, CS_ITEMS, CS_PLAYERS, CS_SERVERINFO, CS_SYSTEMINFO};
use ioq3_server::sv_loopback::{CheatPolicy, LocalServerConfig};
use ioq3_server::sv_main::{
    OOB_HEADER, format_oob_connect_packet, format_oob_packet, is_oob_packet, sv_netchan_decode,
    sv_netchan_encode,
};
use ioq3_server::sv_native_game::{
    NativeDedicatedRunner, NativeGameBackend, NativeGameConfig, NativeGameEvent,
    PROTOCOL_LEGACY_68, PROTOCOL_MODERN_71, ServerGameBackend, spawn_native_local_server,
};
use ioq3_server::sv_snapshot::{
    ClientSnapshot, SVF_PORTAL, read_snapshot_from_msg, write_snapshot_to_msg,
};
use ioq3_server::sv_world::SOLID_BMODEL;

// ============================================================================
// Synthetic IBSP v46 Enclosed Arena Builder & Helpers
// ============================================================================

const BSP_IDENT: u32 = 0x5053_4249; // "IBSP"
const BSP_VERSION: i32 = 46;
const HEADER_LUMPS: usize = 17;
const HEADER_SIZE: usize = 8 + HEADER_LUMPS * 8;
const SHADER_SIZE: usize = 72;

const LUMP_ENTITIES: usize = 0;
const LUMP_SHADERS: usize = 1;
const LUMP_PLANES: usize = 2;
const LUMP_NODES: usize = 3;
const LUMP_LEAFS: usize = 4;
const LUMP_LEAFBRUSHES: usize = 6;
const LUMP_MODELS: usize = 7;
const LUMP_BRUSHES: usize = 8;
const LUMP_BRUSHSIDES: usize = 9;
const LUMP_VISIBILITY: usize = 16;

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

fn usize_to_i32(value: usize) -> i32 {
    must_ok(i32::try_from(value), "usize should fit in i32")
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_shader(
    lumps: &mut [Vec<u8>; HEADER_LUMPS],
    name: &str,
    surface_flags: i32,
    content_flags: i32,
) {
    let mut record = [0_u8; SHADER_SIZE];
    let bytes = name.as_bytes();
    let copy_len = bytes.len().min(63);
    record[..copy_len].copy_from_slice(&bytes[..copy_len]);
    record[64..68].copy_from_slice(&surface_flags.to_le_bytes());
    record[68..72].copy_from_slice(&content_flags.to_le_bytes());
    lumps[LUMP_SHADERS].extend_from_slice(&record);
}

fn push_plane(lumps: &mut [Vec<u8>; HEADER_LUMPS], normal: [f32; 3], dist: f32) -> i32 {
    let idx = usize_to_i32(lumps[LUMP_PLANES].len() / 16);
    for c in normal {
        put_f32(&mut lumps[LUMP_PLANES], c);
    }
    put_f32(&mut lumps[LUMP_PLANES], dist);
    idx
}

fn push_box_brush(lumps: &mut [Vec<u8>; HEADER_LUMPS], mins: [f32; 3], maxs: [f32; 3]) -> i32 {
    let brush_idx = usize_to_i32(lumps[LUMP_BRUSHES].len() / 12);
    let first_side = usize_to_i32(lumps[LUMP_BRUSHSIDES].len() / 8);

    let planes = [
        push_plane(lumps, [-1.0, 0.0, 0.0], -mins[0]),
        push_plane(lumps, [1.0, 0.0, 0.0], maxs[0]),
        push_plane(lumps, [0.0, -1.0, 0.0], -mins[1]),
        push_plane(lumps, [0.0, 1.0, 0.0], maxs[1]),
        push_plane(lumps, [0.0, 0.0, -1.0], -mins[2]),
        push_plane(lumps, [0.0, 0.0, 1.0], maxs[2]),
    ];

    for plane_num in planes {
        put_i32(&mut lumps[LUMP_BRUSHSIDES], plane_num);
        put_i32(&mut lumps[LUMP_BRUSHSIDES], 0);
    }

    put_i32(&mut lumps[LUMP_BRUSHES], first_side);
    put_i32(&mut lumps[LUMP_BRUSHES], 6);
    put_i32(&mut lumps[LUMP_BRUSHES], 0);
    brush_idx
}

fn push_model(
    lumps: &mut [Vec<u8>; HEADER_LUMPS],
    mins: [f32; 3],
    maxs: [f32; 3],
    first_brush: i32,
    num_brushes: i32,
) {
    for c in mins {
        put_f32(&mut lumps[LUMP_MODELS], c);
    }
    for c in maxs {
        put_f32(&mut lumps[LUMP_MODELS], c);
    }
    put_i32(&mut lumps[LUMP_MODELS], 0);
    put_i32(&mut lumps[LUMP_MODELS], 0);
    put_i32(&mut lumps[LUMP_MODELS], first_brush);
    put_i32(&mut lumps[LUMP_MODELS], num_brushes);
}

fn build_synthetic_arena_bsp(
    entity_string: &str,
    inline_models: &[([f32; 3], [f32; 3])],
) -> Vec<u8> {
    let mut lumps: [Vec<u8>; HEADER_LUMPS] = std::array::from_fn(|_| Vec::new());
    push_shader(&mut lumps, "textures/arena/solid", 0, CONTENTS_SOLID);

    let brushes = [
        push_box_brush(&mut lumps, [-576.0, -576.0, -64.0], [576.0, 576.0, 0.0]),
        push_box_brush(&mut lumps, [-576.0, -576.0, 384.0], [576.0, 576.0, 448.0]),
        push_box_brush(&mut lumps, [-576.0, -576.0, 0.0], [-512.0, 576.0, 384.0]),
        push_box_brush(&mut lumps, [512.0, -576.0, 0.0], [576.0, 576.0, 384.0]),
        push_box_brush(&mut lumps, [-512.0, -576.0, 0.0], [512.0, -512.0, 384.0]),
        push_box_brush(&mut lumps, [-512.0, 512.0, 0.0], [512.0, 576.0, 384.0]),
    ];

    let split_plane = push_plane(&mut lumps, [0.0, 0.0, 1.0], -1024.0);
    put_i32(&mut lumps[LUMP_NODES], split_plane);
    put_i32(&mut lumps[LUMP_NODES], -1);
    put_i32(&mut lumps[LUMP_NODES], -1);
    for c in [-576, -576, -64, 576, 576, 448] {
        put_i32(&mut lumps[LUMP_NODES], c);
    }

    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    for c in [-576, -576, -64, 576, 576, 448] {
        put_i32(&mut lumps[LUMP_LEAFS], c);
    }
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], 0);
    put_i32(&mut lumps[LUMP_LEAFS], usize_to_i32(brushes.len()));

    for b in brushes {
        put_i32(&mut lumps[LUMP_LEAFBRUSHES], b);
    }

    push_model(
        &mut lumps,
        [-576.0, -576.0, -64.0],
        [576.0, 576.0, 448.0],
        0,
        usize_to_i32(brushes.len()),
    );
    for &(mins, maxs) in inline_models {
        push_model(&mut lumps, mins, maxs, 0, 0);
    }

    lumps[LUMP_ENTITIES].extend_from_slice(entity_string.as_bytes());
    lumps[LUMP_ENTITIES].push(0);

    put_i32(&mut lumps[LUMP_VISIBILITY], 1);
    put_i32(&mut lumps[LUMP_VISIBILITY], 1);
    lumps[LUMP_VISIBILITY].push(0x01);

    let mut offsets = [0_usize; HEADER_LUMPS];
    let mut cursor = HEADER_SIZE;
    for (idx, lump) in lumps.iter().enumerate() {
        offsets[idx] = cursor;
        cursor += lump.len();
        cursor = (cursor + 3) & !3;
    }

    let mut out = Vec::with_capacity(cursor);
    out.extend_from_slice(&BSP_IDENT.to_le_bytes());
    put_i32(&mut out, BSP_VERSION);
    for (idx, lump) in lumps.iter().enumerate() {
        put_i32(&mut out, usize_to_i32(offsets[idx]));
        put_i32(&mut out, usize_to_i32(lump.len()));
    }
    for (idx, lump) in lumps.iter().enumerate() {
        while out.len() < offsets[idx] {
            out.push(0);
        }
        out.extend_from_slice(lump);
    }
    out
}

fn synthetic_ffa_bsp() -> Vec<u8> {
    let ents = concat!(
        "{\n\"classname\" \"worldspawn\"\n\"message\" \"Native Rust Arena\"\n}\n",
        "{\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"-160 0 24\"\n\"angle\" \"0\"\n\"spawnflags\" \"1\"\n}\n",
        "{\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"160 0 24\"\n\"angle\" \"180\"\n}\n",
        "{\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"0 192 24\"\n\"angle\" \"270\"\n}\n",
        "{\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"0 -192 24\"\n\"angle\" \"90\"\n}\n",
        "{\n\"classname\" \"item_armor_combat\"\n\"origin\" \"0 0 24\"\n}\n",
        "{\n\"classname\" \"weapon_rocketlauncher\"\n\"origin\" \"96 128 24\"\n}\n",
        "{\n\"classname\" \"item_health_large\"\n\"origin\" \"-96 -128 24\"\n}\n",
    );
    build_synthetic_arena_bsp(ents, &[])
}

fn load_real_bsp(map_name: &str) -> Option<Vec<u8>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return None;
    }
    let paks = PakSet::open(basedir).ok()?;
    paks.load_bsp(map_name).ok()
}

fn aim_cmd_toward(
    shooter_origin: [f32; 3],
    shooter_viewheight: i32,
    shooter_delta_angles: [i32; 3],
    target_origin: [f32; 3],
    weapon: usize,
    buttons: i32,
    server_time: i32,
) -> UserCmd {
    let eye = [
        shooter_origin[0],
        shooter_origin[1],
        shooter_origin[2] + f32::from(i16::try_from(shooter_viewheight).unwrap_or(26)),
    ];
    let dir = vector_subtract(&target_origin, &eye);
    let desired = vectoangles(&dir);
    let angles = [
        angle_to_short(desired[0]).wrapping_sub(shooter_delta_angles[0]),
        angle_to_short(desired[1]).wrapping_sub(shooter_delta_angles[1]),
        0_i32.wrapping_sub(shooter_delta_angles[2]),
    ];
    UserCmd {
        server_time,
        angles,
        buttons,
        weapon: u8::try_from(weapon).unwrap_or(2),
        forward_move: 0,
        right_move: 0,
        up_move: 0,
    }
}

fn info_key(bytes: &[u8], key: &[u8]) -> Option<String> {
    info_value_for_key(bytes, key)
        .ok()
        .map(|val| String::from_utf8_lossy(&val).into_owned())
}

// ============================================================================
// Live Localhost UDP Quake III Client Harness (Protocol 68 & Protocol 71)
// ============================================================================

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
    must_ok(sock.set_nonblocking(true), "set nonblocking");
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
    must_ok(sock.set_nonblocking(false), "restore blocking");
    must_ok(
        sock.set_read_timeout(Some(Duration::from_millis(500))),
        "restore timeout",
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

#[derive(Debug)]
struct ReceivedSnapshot {
    message_num: i32,
    last_frame: i32,
    snapshot: ClientSnapshot,
}

#[derive(Debug)]
struct UdpTestClient {
    socket: UdpSocket,
    server_addr: SocketAddr,
    qport: i32,
    name: String,
    protocol: i32,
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
    fn new(server_addr: SocketAddr, qport: i32, name: &str, protocol: i32) -> Self {
        let socket = bind_ephemeral_udp();
        let compat = if protocol == PROTOCOL_LEGACY_68 {
            ProtocolCompat::Legacy
        } else {
            ProtocolCompat::Modern
        };
        Self {
            socket,
            server_addr,
            qport,
            name: name.to_owned(),
            protocol,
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
        assert_eq!(sent, payload.len(), "UDP send_to must transmit full packet");
    }

    fn query_oob(&self, runner: &mut NativeDedicatedRunner, cmd: &str, now_ms: i32) -> String {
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

    fn connect_handshake(&mut self, runner: &mut NativeDedicatedRunner, now_ms: i32, snaps: i32) {
        let chal_reply = self.query_oob(runner, "getchallenge 1337 Quake3Arena", now_ms);
        let parts: Vec<&str> = chal_reply.split_whitespace().collect();
        assert_eq!(
            parts.first().copied(),
            Some("challengeResponse"),
            "expected challengeResponse, got {chal_reply:?}"
        );
        self.challenge = must_ok(
            must_some(parts.get(1), "challenge token").parse::<i32>(),
            "challenge token should parse as i32",
        );

        let userinfo = format!(
            "\\protocol\\{}\\challenge\\{}\\qport\\{}\\name\\{}\\rate\\25000\\snaps\\{snaps}",
            self.protocol, self.challenge, self.qport, self.name
        );
        let connect_pkt = match self.compat {
            ProtocolCompat::Modern => format_oob_packet(&format!("connect \"{userinfo}\"")),
            ProtocolCompat::Legacy => format_oob_connect_packet(&userinfo),
        };
        self.send_raw_udp(&connect_pkt);
        let stats = must_ok(
            runner.poll_and_step(now_ms + 10, 0),
            "poll_and_step for connect should succeed",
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

        let (gs_first, gs_from) = recv_udp_blocking(&self.socket);
        assert_eq!(
            gs_from, self.server_addr,
            "gamestate must come from server socket"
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
            msg.write_byte(usize_to_i32(cmds.len()));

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
        let (first, from) = recv_udp_blocking(&self.socket);
        assert_eq!(
            from, self.server_addr,
            "connected UDP packet must come from server"
        );
        self.process_netchan_packet(&first);
        self.drain_udp();
    }

    fn drain_udp(&mut self) {
        while let Some((pkt, from)) = try_recv_udp_nonblocking(&self.socket) {
            assert_eq!(
                from, self.server_addr,
                "drained UDP packet must come from server"
            );
            if !is_oob_packet(&pkt) {
                self.process_netchan_packet(&pkt);
            }
        }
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
        let Some(slice) = msg.data().get(readcount..cursize) else {
            return;
        };
        let mut body = slice.to_vec();
        if self.compat == ProtocolCompat::Legacy {
            sv_netchan_encode(
                &mut body,
                self.challenge,
                seq,
                &self.last_sent_client_cmd_str,
            );
        }
        let mut reader = Msg::from_bytes(&body);
        reader.begin_reading();
        self.parse_server_message(&mut reader, seq);
    }

    fn parse_server_message(&mut self, msg: &mut Msg, server_seq: i32) {
        let _ack_client_cmd = msg.read_long();
        loop {
            let cmd = msg.read_byte();
            if cmd == SVC_EOF || cmd < 0 {
                break;
            }
            match cmd {
                SVC_GAMESTATE => self.parse_gamestate(msg),
                SVC_SERVERCOMMAND => {
                    let seq = msg.read_long();
                    let text = msg.read_string();
                    if seq > self.server_command_seq {
                        self.server_command_seq = seq;
                    }
                    let idx = usize::try_from(seq & 63).unwrap_or(0);
                    if let Some(slot) = self.reliable_commands.get_mut(idx) {
                        text.clone_into(slot);
                    }
                    self.server_commands.push((seq, text));
                }
                SVC_SNAPSHOT => self.parse_snapshot(msg, server_seq),
                other => panic!("unexpected server opcode {other}"),
            }
        }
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
                .find(|entry| entry.message_num == delta_seq)
                .map(|entry| &entry.snapshot)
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
            "read_snapshot_from_msg should round-trip snapshot",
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

    fn parse_gamestate(&mut self, msg: &mut Msg) {
        self.server_command_seq = msg.read_long();
        self.configstrings.clear();
        self.baselines.fill(EntityState::default());
        let null_ent = EntityState::default();
        loop {
            let cmd = msg.read_byte();
            if cmd == SVC_EOF {
                break;
            }
            match cmd {
                SVC_CONFIGSTRING => {
                    let idx = usize::try_from(msg.read_short().max(0)).unwrap_or(0);
                    let val = msg.read_big_string();
                    if idx == CS_SYSTEMINFO
                        && let Some(id_str) = info_key(val.as_bytes(), b"sv_serverid")
                        && let Ok(parsed) = id_str.parse::<i32>()
                    {
                        self.server_id = parsed;
                    }
                    self.configstrings.push((idx, val));
                }
                SVC_BASELINE => {
                    let ent_num = must_ok(msg.read_bits(GENTITYNUM_BITS), "baseline entity bits");
                    if (0..MAX_GENTITIES).contains(&ent_num) {
                        let ent = msg.read_delta_entity(&null_ent, ent_num);
                        if ent.number != ENTITYNUM_NONE
                            && let Ok(slot) = usize::try_from(ent_num)
                            && let Some(base) = self.baselines.get_mut(slot)
                        {
                            *base = ent;
                        }
                    }
                }
                other => panic!("unexpected gamestate subcommand {other}"),
            }
        }
        self.client_num = msg.read_long();
        self.checksum_feed = msg.read_long();
        self.gamestate_count += 1;
    }

    fn ack_server_cmd(&self, seq: i32) -> String {
        let idx = usize::try_from(seq & 63).unwrap_or(0);
        self.reliable_commands.get(idx).cloned().unwrap_or_default()
    }

    fn configstring(&self, index: usize) -> Option<&str> {
        self.configstrings
            .iter()
            .rev()
            .find(|(idx, _)| *idx == index)
            .map(|(_, val)| val.as_str())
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
// 1. NativeGameBackend Core Lifecycle & Real bg_pmove Movement
// ============================================================================

#[test]
fn synthetic_bsp_client_connect_begin_and_pmove_movement() {
    let bsp = synthetic_ffa_bsp();
    let cfg = NativeGameConfig {
        map_name: "synth_ffa".to_owned(),
        gametype: GT_FFA,
        frag_limit: 20,
        time_limit_minutes: 0,
        max_clients: 8,
        bot_count: 0,
        bot_skill: 3.0,
    };
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, cfg),
        "NativeGameBackend should load synthetic BSP",
    );
    assert_eq!(
        game.spawn_points().len(),
        4,
        "synthetic BSP should parse 4 deathmatch spawns"
    );
    assert_eq!(
        game.item_count(),
        3,
        "synthetic BSP should parse 3 map pickup items"
    );

    let connect_fx = must_ok(
        game.client_connect(
            0,
            "\\name\\Ranger\\model\\sarge",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "client_connect slot 0 should succeed",
    );
    assert!(
        connect_fx
            .changed_configstrings
            .iter()
            .any(|(idx, val)| *idx == CS_PLAYERS && val.contains("n\\Ranger")),
        "client_connect must emit CS_PLAYERS configstring for Ranger"
    );

    let begin_fx = game.client_begin(0);
    assert!(
        begin_fx
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.contains("entered the game")),
        "client_begin must announce player entry"
    );

    let ps0 = must_some(game.player_state(0), "slot 0 PlayerState");
    assert_eq!(ps0.stats[STAT_HEALTH], 100, "initial HP must be 100");
    assert_ne!(
        ps0.stats[STAT_WEAPONS] & (1 << WP_GAUNTLET),
        0,
        "player must spawn with Gauntlet"
    );
    assert_ne!(
        ps0.stats[STAT_WEAPONS] & (1 << WP_MACHINEGUN),
        0,
        "player must spawn with Machinegun"
    );
    assert_eq!(
        ps0.ammo[WP_MACHINEGUN], 100,
        "player must spawn with 100 machinegun ammo"
    );
    assert_eq!(
        ps0.ammo[WP_GAUNTLET], -1,
        "gauntlet must have unlimited ammo (-1)"
    );

    let start_origin = ps0.origin;
    let delta_yaw = ps0.delta_angles[1];
    // Step 10 frames moving forward (+X) via real `bg_pmove`.
    for tick in 1..=10 {
        let t = tick * 50;
        let cmd = UserCmd {
            server_time: t,
            angles: [0, 0_i32.wrapping_sub(delta_yaw), 0],
            forward_move: 127,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        };
        let _ = game.client_think(0, cmd);
        let _ = game.run_frame(t);
    }

    let ps_after = must_some(game.player_state(0), "slot 0 PlayerState after pmove");
    assert!(
        ps_after.origin[0] > start_origin[0] + 40.0,
        "bg_pmove forward UserCmd must advance player origin X ({} -> {})",
        start_origin[0],
        ps_after.origin[0]
    );
    assert!(
        (ps_after.origin[2] - 24.0).abs() < 2.0,
        "player must remain grounded on synthetic floor z=0 (origin Z = {})",
        ps_after.origin[2]
    );
}

// ============================================================================
// 2. Weapon Firing Consumes Ammo, Damages & Frags Opposing Player + Respawn
// ============================================================================

#[test]
fn weapon_fire_consumes_ammo_and_damages_and_frags_opponent() {
    let bsp = synthetic_ffa_bsp();
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, NativeGameConfig::default()),
        "backend load",
    );

    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Attacker",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect attacker",
    );
    let _ = game.client_begin(0);
    let _ = must_ok(
        game.client_connect(
            1,
            "\\name\\Target",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect target",
    );
    let _ = game.client_begin(1);

    // Position both players facing each other at close range on the floor.
    must_some(game.player_state_mut(0), "attacker ps").origin = [-64.0, 0.0, 24.0];
    must_some(game.player_state_mut(1), "target ps").origin = [32.0, 0.0, 24.0];

    let ammo_before = must_some(game.player_state(0), "attacker ps").ammo[WP_MACHINEGUN];
    let hp_before = must_some(game.player_state(1), "target ps").stats[STAT_HEALTH];
    assert_eq!(ammo_before, 100, "attacker starts with 100 MG rounds");
    assert_eq!(hp_before, 100, "target starts with 100 HP");

    // Fire machinegun bursts until Target is fragged.
    let mut fragged_at = None;
    for tick in 1..=60 {
        let t = tick * 50;
        let attacker_ps = *must_some(game.player_state(0), "attacker ps");
        let target_ps = *must_some(game.player_state(1), "target ps");
        let cmd = aim_cmd_toward(
            attacker_ps.origin,
            attacker_ps.viewheight,
            attacker_ps.delta_angles,
            [
                target_ps.origin[0],
                target_ps.origin[1],
                target_ps.origin[2] + 16.0,
            ],
            WP_MACHINEGUN,
            BUTTON_ATTACK,
            t,
        );
        let _ = game.client_think(0, cmd);
        let _ = game.run_frame(t);

        if game.client_frags(0) >= 1 {
            fragged_at = Some(t);
            break;
        }
    }

    let frag_time = must_some(
        fragged_at,
        "sustained machinegun fire must frag target within 60 ticks",
    );
    let ammo_after = must_some(game.player_state(0), "attacker ps").ammo[WP_MACHINEGUN];
    assert!(
        ammo_after < ammo_before,
        "firing BUTTON_ATTACK must consume machinegun ammo ({ammo_before} -> {ammo_after})"
    );
    assert_eq!(game.client_frags(0), 1, "attacker must score 1 frag");
    assert_eq!(
        must_some(game.player_state(0), "attacker ps").persistant[PERS_SCORE],
        1,
        "attacker PERS_SCORE must equal 1"
    );
    assert_eq!(game.client_deaths(1), 1, "target must record 1 death");
    assert_eq!(
        must_some(game.player_state(1), "target ps").pm_type,
        PM_DEAD,
        "fragged target must enter PM_DEAD"
    );
    assert!(
        game.events().iter().any(|ev| matches!(
            ev,
            NativeGameEvent::Frag {
                killer: 0,
                victim: 1,
                weapon: WP_MACHINEGUN
            }
        )),
        "events must include NativeGameEvent::Frag for killer 0 -> victim 1"
    );

    assert_authentic_human_respawn_after_frag(&mut game, 1, frag_time);
}

fn assert_authentic_human_respawn_after_frag(
    game: &mut NativeGameBackend,
    slot: usize,
    frag_time: i32,
) {
    // Before MIN_RESPAWN_DELAY_MS (1700 ms), human stays PM_DEAD even if clicking attack.
    let _ = game.run_frame(frag_time + 1_100);
    let _ = game.client_think(
        slot,
        UserCmd {
            server_time: frag_time + 1_100,
            buttons: BUTTON_ATTACK,
            ..UserCmd::default()
        },
    );
    assert_eq!(
        must_some(game.player_state(slot), "dead target ps before 1.7s").pm_type,
        PM_DEAD,
        "dead human must stay PM_DEAD during 1.7s minimum death delay"
    );

    // After 1700 ms without pressing attack (and before g_forcerespawn 20s), human still stays PM_DEAD.
    let _ = game.run_frame(frag_time + 1_800);
    assert_eq!(
        must_some(game.player_state(slot), "dead target ps at 1.8s").pm_type,
        PM_DEAD,
        "dead human must not auto-respawn before g_forcerespawn (20s)"
    );

    // Pressing BUTTON_ATTACK after 1.7s respawns the player immediately to PM_NORMAL with 100 HP.
    let _ = game.client_think(
        slot,
        UserCmd {
            server_time: frag_time + 1_800,
            buttons: BUTTON_ATTACK,
            ..UserCmd::default()
        },
    );
    let respawned = must_some(game.player_state(slot), "respawned target ps");
    assert_eq!(
        respawned.pm_type, PM_NORMAL,
        "dead player must respawn to PM_NORMAL when pressing attack after 1.7s"
    );
    assert_eq!(
        respawned.stats[STAT_HEALTH], 100,
        "respawned player must regain 100 HP"
    );
}

// ============================================================================
// 3. Rocket Launcher Projectile Flight, Snapshot Entity & Splash Frag
// ============================================================================

#[test]
fn projectile_rocket_flight_and_splash_frag() {
    let bsp = synthetic_ffa_bsp();
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, NativeGameConfig::default()),
        "backend load",
    );
    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Rocketeer",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect 0",
    );
    let _ = game.client_begin(0);
    let _ = must_ok(
        game.client_connect(
            1,
            "\\name\\Dummy",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect 1",
    );
    let _ = game.client_begin(1);

    // Grant Rocket Launcher via `give all` with cheats enabled.
    let _ = game.client_command(0, "give all", CheatPolicy::Enabled);
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0");
        ps0.origin = [-160.0, 0.0, 24.0];
        ps0.weapon = usize_to_i32(WP_ROCKET_LAUNCHER);
    }
    must_some(game.player_state_mut(1), "ps1").origin = [80.0, 0.0, 24.0];

    let ps0 = *must_some(game.player_state(0), "ps0");
    let fire_cmd = aim_cmd_toward(
        ps0.origin,
        ps0.viewheight,
        ps0.delta_angles,
        [80.0, 0.0, 32.0],
        WP_ROCKET_LAUNCHER,
        BUTTON_ATTACK,
        50,
    );
    let _ = game.client_think(0, fire_cmd);
    assert_eq!(
        game.active_missile_count(),
        1,
        "firing rocket launcher must spawn 1 active missile"
    );
    assert!(
        game.snapshot_entities()
            .iter()
            .any(|ent| ent.state.e_type == ET_MISSILE
                && ent.state.weapon == usize_to_i32(WP_ROCKET_LAUNCHER)),
        "snapshot_entities must expose in-flight ET_MISSILE rocket"
    );

    // Step frames until the 900 u/s rocket reaches Target (~240 units away => ~6 ticks).
    for tick in 2..=15 {
        let _ = game.run_frame(tick * 50);
    }

    assert_eq!(
        game.active_missile_count(),
        0,
        "rocket must detonate on impact"
    );
    assert_eq!(
        game.client_frags(0),
        1,
        "direct rocket impact (100 dmg) must frag 100 HP opponent"
    );
}

// ============================================================================
// 4. Client Commands: say, kill, team, god, noclip, give
// ============================================================================

fn assert_cheat_and_give_commands(game: &mut NativeGameBackend) {
    let god_denied = game.client_command(0, "god", CheatPolicy::Disabled);
    assert!(
        god_denied
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.contains("Cheats are not enabled")),
        "god must fail when sv_cheats is disabled"
    );
    let god_on = game.client_command(0, "god", CheatPolicy::Enabled);
    assert!(
        god_on
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.contains("godmode ON")),
        "god must enable godmode when sv_cheats is enabled"
    );
    assert!(
        must_some(game.client_cheat_flags(0), "cheat flags").is_godmode(),
        "FL_GODMODE must be set on client 0"
    );

    let noclip_on = game.client_command(0, "noclip", CheatPolicy::Enabled);
    assert!(
        noclip_on
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.contains("noclip ON")),
        "noclip must toggle ON"
    );
    assert_eq!(
        must_some(game.player_state(0), "ps0").pm_type,
        PM_NOCLIP,
        "noclip must switch pm_type to PM_NOCLIP"
    );
    let _ = game.client_command(0, "noclip", CheatPolicy::Enabled);
    assert_eq!(
        must_some(game.player_state(0), "ps0").pm_type,
        PM_NORMAL,
        "second noclip must restore PM_NORMAL"
    );

    let _ = game.client_command(0, "give all", CheatPolicy::Enabled);
    let ps_after_give = must_some(game.player_state(0), "ps0 after give");
    assert_eq!(
        ps_after_give.stats[STAT_ARMOR], 200,
        "give all must grant 200 armor"
    );
    assert_ne!(
        ps_after_give.stats[STAT_WEAPONS] & (1 << WP_ROCKET_LAUNCHER),
        0,
        "give all must grant Rocket Launcher"
    );
}

#[test]
fn client_commands_say_kill_team_god_noclip_give() {
    let bsp = synthetic_ffa_bsp();
    let cfg = NativeGameConfig {
        gametype: GT_TEAM,
        ..NativeGameConfig::default()
    };
    let mut game = must_ok(NativeGameBackend::from_bsp_bytes(&bsp, cfg), "backend load");

    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Alice",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect Alice",
    );
    let _ = game.client_begin(0);
    let _ = must_ok(
        game.client_connect(
            1,
            "\\name\\Bob",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect Bob",
    );
    let _ = game.client_begin(1);

    let say_fx = game.client_command(0, "say hello arena", CheatPolicy::Disabled);
    assert!(
        say_fx
            .server_commands
            .iter()
            .any(|(target, cmd)| *target == -1
                && cmd.contains("chat \"")
                && cmd.contains("hello arena")),
        "say must broadcast formatted chat command, got {:?}",
        say_fx.server_commands
    );

    assert_cheat_and_give_commands(&mut game);

    let initial_team = must_some(game.client_team(0), "initial team");
    let target_team_arg = if initial_team == Team::Red {
        "blue"
    } else {
        "red"
    };
    let expected_team = if initial_team == Team::Red {
        Team::Blue
    } else {
        Team::Red
    };
    let team_fx = game.client_command(0, &format!("team {target_team_arg}"), CheatPolicy::Disabled);
    assert_eq!(
        game.client_team(0),
        Some(expected_team),
        "team command must switch client 0 team"
    );
    assert!(
        team_fx
            .changed_configstrings
            .iter()
            .any(|(idx, _)| *idx == CS_PLAYERS),
        "team switch must update CS_PLAYERS configstring"
    );
    assert!(
        team_fx
            .server_commands
            .iter()
            .any(|(target, cmd)| *target == -1 && cmd.contains("joined the")),
        "team switch must broadcast center-print notification"
    );

    let _ = game.client_command(0, "god", CheatPolicy::Enabled);
    let _ = game.client_command(0, "kill", CheatPolicy::Disabled);
    assert_eq!(
        must_some(game.player_state(0), "ps0 after kill").pm_type,
        PM_DEAD,
        "kill must put player into PM_DEAD"
    );
    assert!(
        !must_some(game.client_cheat_flags(0), "flags after kill").is_godmode(),
        "kill must clear FL_GODMODE"
    );
    assert_eq!(game.client_deaths(0), 1, "kill must increment deaths");
    assert_eq!(game.client_frags(0), -1, "kill must decrement frags");
}

// ============================================================================
// 5. Fraglimit & Timelimit Intermission Transitions
// ============================================================================

#[test]
fn fraglimit_triggers_intermission() {
    let bsp = synthetic_ffa_bsp();
    let mut frag_game = must_ok(
        NativeGameBackend::from_bsp_bytes(
            &bsp,
            NativeGameConfig {
                frag_limit: 1,
                time_limit_minutes: 0,
                ..NativeGameConfig::default()
            },
        ),
        "fraglimit backend",
    );
    let _ = must_ok(
        frag_game.client_connect(
            0,
            "\\name\\Champ",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect 0",
    );
    let _ = frag_game.client_begin(0);
    let _ = must_ok(
        frag_game.client_connect(
            1,
            "\\name\\Foe",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect 1",
    );
    let _ = frag_game.client_begin(1);
    let _ = frag_game.client_command(0, "give all", CheatPolicy::Enabled);
    must_some(frag_game.player_state_mut(0), "ps0").origin = [-64.0, 0.0, 24.0];
    must_some(frag_game.player_state_mut(0), "ps0").weapon = usize_to_i32(WP_ROCKET_LAUNCHER);
    must_some(frag_game.player_state_mut(1), "ps1").origin = [32.0, 0.0, 24.0];

    let ps0 = *must_some(frag_game.player_state(0), "ps0");
    let _ = frag_game.client_think(
        0,
        aim_cmd_toward(
            ps0.origin,
            ps0.viewheight,
            ps0.delta_angles,
            [32.0, 0.0, 32.0],
            WP_ROCKET_LAUNCHER,
            BUTTON_ATTACK,
            50,
        ),
    );
    let mut intermission_cs = false;
    for tick in 2..=12 {
        let fx = frag_game.run_frame(tick * 50);
        if fx
            .changed_configstrings
            .iter()
            .any(|(idx, val)| *idx == CS_INTERMISSION && val == "1")
        {
            intermission_cs = true;
        }
    }
    assert_eq!(
        frag_game.ended(),
        Some(ExitReason::FragLimit),
        "reaching frag_limit=1 must end match with FragLimit"
    );
    assert!(
        intermission_cs,
        "match end must set CS_INTERMISSION = \"1\""
    );
    assert_eq!(
        must_some(frag_game.player_state(0), "ps0").pm_type,
        PM_INTERMISSION,
        "all players must transition to PM_INTERMISSION"
    );
}

#[test]
fn timelimit_triggers_intermission() {
    let bsp = synthetic_ffa_bsp();
    let mut time_game = must_ok(
        NativeGameBackend::from_bsp_bytes(
            &bsp,
            NativeGameConfig {
                frag_limit: 0,
                time_limit_minutes: 1,
                ..NativeGameConfig::default()
            },
        ),
        "timelimit backend",
    );
    let _ = must_ok(
        time_game.client_connect(
            0,
            "\\name\\Runner",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect 0",
    );
    let _ = time_game.client_begin(0);
    let _ = time_game.run_frame(30_000);
    assert_eq!(
        time_game.ended(),
        None,
        "match must still be running at 30 seconds"
    );
    let fx_end = time_game.run_frame(60_050);
    assert_eq!(
        time_game.ended(),
        Some(ExitReason::TimeLimit),
        "exceeding 1-minute timelimit must end match with TimeLimit"
    );
    assert!(
        fx_end
            .changed_configstrings
            .iter()
            .any(|(idx, val)| *idx == CS_INTERMISSION && val == "1"),
        "timelimit must set CS_INTERMISSION = \"1\""
    );
}

// ============================================================================
// 6. AI Bots Auto-Spawn, Navigate & Fight Inside NativeLocalServer
// ============================================================================

#[test]
fn ai_bots_autospawn_move_and_fight_in_native_server() {
    let bsp = synthetic_ffa_bsp();
    let srv_cfg = LocalServerConfig {
        max_clients: 8,
        hostname: "Native Bot Arena".to_owned(),
        ..LocalServerConfig::default()
    };
    let game_cfg = NativeGameConfig {
        map_name: "synth_ffa".to_owned(),
        gametype: GT_FFA,
        frag_limit: 10,
        time_limit_minutes: 0,
        max_clients: 8,
        bot_count: 2,
        bot_skill: 4.0,
    };

    let mut server = must_ok(
        spawn_native_local_server("synth_ffa", &bsp, srv_cfg, game_cfg),
        "spawn_native_local_server with bots should succeed",
    );
    assert_eq!(
        server.active_client_count(),
        2,
        "2 configured AI bots must be active immediately on startup"
    );
    assert!(server.game().is_bot(0), "slot 0 must be a bot");
    assert!(server.game().is_bot(1), "slot 1 must be a bot");
    assert!(
        must_some(server.configstrings().get(CS_PLAYERS), "bot 0 CS_PLAYERS").contains("Sarge"),
        "bot 0 CS_PLAYERS configstring must be populated"
    );

    let initial_pos_0 = must_some(server.game().player_state(0), "bot 0 ps").origin;
    let initial_pos_1 = must_some(server.game().player_state(1), "bot 1 ps").origin;

    for _ in 0..80 {
        let _ = server.run_frame(50);
    }

    let after_pos_0 = must_some(server.game().player_state(0), "bot 0 ps").origin;
    let after_pos_1 = must_some(server.game().player_state(1), "bot 1 ps").origin;
    let moved_0 = (after_pos_0[0] - initial_pos_0[0]).hypot(after_pos_0[1] - initial_pos_0[1]);
    let moved_1 = (after_pos_1[0] - initial_pos_1[0]).hypot(after_pos_1[1] - initial_pos_1[1]);
    assert!(
        moved_0 > 32.0 || moved_1 > 32.0,
        "AI bots must navigate via bg_pmove (moved: bot0={moved_0:.1}, bot1={moved_1:.1})"
    );
    assert!(
        server.game().total_shots() > 0,
        "AI bots facing each other in open arena must open fire"
    );
    let player_ents = server
        .game()
        .snapshot_entities()
        .into_iter()
        .filter(|e| e.state.e_type == ET_PLAYER)
        .count();
    assert_eq!(
        player_ents, 2,
        "snapshot_entities must export both active bots as ET_PLAYER"
    );
}

// ============================================================================
// 7. Synthetic BSP Item Pickup & Timed Respawn
// ============================================================================

#[test]
fn synthetic_bsp_item_pickup_and_respawn() {
    let bsp = synthetic_ffa_bsp();
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, NativeGameConfig::default()),
        "backend load",
    );
    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Looter",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect 0",
    );
    let _ = game.client_begin(0);

    // Move player directly onto the combat armor at (0, 0, 24).
    let armor_idx = must_some(
        game.items()
            .iter()
            .position(|it| it.classname == "item_armor_combat"),
        "synthetic BSP should contain item_armor_combat",
    );
    let armor_origin = game.items()[armor_idx].current_origin;
    must_some(game.player_state_mut(0), "ps0").origin = armor_origin;

    let cmd = UserCmd {
        server_time: 50,
        weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
        ..UserCmd::default()
    };
    let _ = game.client_think(0, cmd);
    let _ = game.run_frame(50);

    assert_eq!(
        must_some(game.player_state(0), "ps0").stats[STAT_ARMOR],
        50,
        "picking up item_armor_combat must grant 50 armor"
    );
    assert_ne!(
        game.items()[armor_idx].s.e_flags & EF_NODRAW,
        0,
        "picked-up armor must be hidden with EF_NODRAW until respawn"
    );
    assert!(
        game.events().iter().any(|ev| matches!(
            ev,
            NativeGameEvent::ItemPickup {
                client_num: 0,
                classname
            } if classname == "item_armor_combat"
        )),
        "ItemPickup event must be recorded for item_armor_combat"
    );

    // Advance past RESPAWN_ARMOR (25s) and verify the armor respawns.
    let _ = game.run_frame(26_000);
    assert_eq!(
        game.items()[armor_idx].s.e_flags & EF_NODRAW,
        0,
        "armor must respawn after 25 seconds"
    );
}

// ============================================================================
// 8. Real q3dm1.bsp Native Lifecycle, Movement & Item Pickup (Zero QVM!)
// ============================================================================

#[test]
fn real_q3dm1_native_lifecycle_movement_and_item_pickup() {
    let Some(bsp) = load_real_bsp("q3dm1") else {
        return; // Gracefully skipped when Q3A assets are absent.
    };

    let cfg = NativeGameConfig {
        map_name: "q3dm1".to_owned(),
        gametype: GT_FFA,
        frag_limit: 20,
        time_limit_minutes: 0,
        max_clients: 8,
        bot_count: 1,
        bot_skill: 3.0,
    };
    let mut server = must_ok(
        spawn_native_local_server("q3dm1", &bsp, LocalServerConfig::default(), cfg),
        "q3dm1 native server should spawn without qagame.qvm",
    );
    assert!(
        !server.game().spawn_points().is_empty(),
        "q3dm1 must have real info_player_deathmatch spawns"
    );
    assert!(
        server.game().item_count() >= 5,
        "q3dm1 must load real map pickups, got {}",
        server.game().item_count()
    );

    // Connect a human directly at slot 1 (slot 0 is the auto-spawned bot).
    let _ = must_ok(
        server.game_mut().client_connect(
            1,
            "\\name\\ArenaPlayer\\model\\visor",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "human connect on q3dm1",
    );
    let _ = server.game_mut().client_begin(1);
    let start_origin = must_some(server.game().player_state(1), "slot 1 ps").origin;
    let delta_yaw = must_some(server.game().player_state(1), "slot 1 ps").delta_angles[1];

    // Walk forward using real `bg_pmove` against real q3dm1 ClipMap geometry.
    for tick in 1..=12 {
        let t = tick * 50;
        let cmd = UserCmd {
            server_time: t,
            angles: [0, 0_i32.wrapping_sub(delta_yaw), 0],
            forward_move: 127,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        };
        let _ = server.game_mut().client_think(1, cmd);
        let _ = server.game_mut().run_frame(t);
    }
    let moved_origin = must_some(server.game().player_state(1), "slot 1 ps after walk").origin;
    let disp = (moved_origin[0] - start_origin[0]).hypot(moved_origin[1] - start_origin[1]);
    assert!(
        disp > 20.0,
        "real q3dm1 bg_pmove must displace player (disp={disp:.1})"
    );

    // Move onto a real q3dm1 pickup item (e.g. weapon or armor) and verify pickup fires.
    let target_item = must_some(
        server
            .game()
            .items()
            .iter()
            .find(|it| {
                it.inuse
                    && (it.s.e_flags & EF_NODRAW) == 0
                    && (it.classname.starts_with("weapon_")
                        || it.classname.starts_with("item_armor"))
            })
            .map(|it| (it.classname.clone(), it.current_origin)),
        "q3dm1 must contain at least one weapon or armor pickup",
    );
    must_some(server.game_mut().player_state_mut(1), "ps1").origin = target_item.1;
    let _ = server.game_mut().client_think(
        1,
        UserCmd {
            server_time: 700,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );
    assert!(
        server.game().events().iter().any(|ev| matches!(
            ev,
            NativeGameEvent::ItemPickup {
                client_num: 1,
                classname
            } if classname == &target_item.0
        )),
        "touching real q3dm1 item {} must emit ItemPickup",
        target_item.0
    );
}

// ============================================================================
// 9. Real q3dm17.bsp Jump Pad & Teleporter Execution (Zero QVM!)
// ============================================================================

#[test]
fn real_q3dm17_jump_pad_and_teleporter_triggers() {
    let Some(bsp) = load_real_bsp("q3dm17") else {
        return; // Gracefully skipped when Q3A assets are absent.
    };

    let cfg = NativeGameConfig {
        map_name: "q3dm17".to_owned(),
        gametype: GT_FFA,
        ..NativeGameConfig::default()
    };
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, cfg),
        "q3dm17 native backend should load without QVM",
    );
    assert!(
        game.jump_pad_count() > 0,
        "q3dm17 must parse real trigger_push jump pads"
    );
    assert!(
        game.teleporter_count() > 0,
        "q3dm17 must parse real trigger_teleport volumes"
    );

    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Jumper",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect jumper",
    );
    let _ = game.client_begin(0);

    // 1. Place player inside the first real q3dm17 jump pad volume.
    let (jp_min, jp_max, jp_vel) = must_some(game.jump_pad_info(0), "q3dm17 jump pad 0");
    assert!(
        jp_vel[2] > 100.0,
        "q3dm17 jump pad must have upward launch velocity, got {jp_vel:?}"
    );
    let pad_center = [
        f32::midpoint(jp_min[0], jp_max[0]),
        f32::midpoint(jp_min[1], jp_max[1]),
        f32::midpoint(jp_min[2], jp_max[2]),
    ];
    must_some(game.player_state_mut(0), "ps0").origin = pad_center;
    must_some(game.player_state_mut(0), "ps0").velocity = [0.0; 3];
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: 50,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );
    let after_jp_vel = must_some(game.player_state(0), "ps0 after jump pad").velocity;
    assert!(
        after_jp_vel[2] > 100.0,
        "real q3dm17 jump pad must launch player upward, got vel={after_jp_vel:?}"
    );
    assert!(
        game.events()
            .iter()
            .any(|ev| matches!(ev, NativeGameEvent::JumpPadLaunch { client_num: 0 })),
        "q3dm17 jump pad must emit NativeGameEvent::JumpPadLaunch"
    );

    // 2. Place player inside the first real q3dm17 teleporter volume.
    let (tp_min, tp_max) = must_some(game.teleporter_bounds(0), "q3dm17 teleporter 0");
    let portal_center = [
        f32::midpoint(tp_min[0], tp_max[0]),
        f32::midpoint(tp_min[1], tp_max[1]),
        f32::midpoint(tp_min[2], tp_max[2]),
    ];
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0");
        ps0.origin = portal_center;
        ps0.velocity = [0.0; 3];
    }
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: 100,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );
    let after_tp_origin = must_some(game.player_state(0), "ps0 after teleport").origin;
    let tp_delta = vector_subtract(&after_tp_origin, &portal_center);
    let tp_dist_3d =
        (tp_delta[0] * tp_delta[0] + tp_delta[1] * tp_delta[1] + tp_delta[2] * tp_delta[2]).sqrt();
    assert!(
        tp_dist_3d > 64.0,
        "real q3dm17 teleporter must relocate player in 3D to misc_teleporter_dest (dist_3d={tp_dist_3d:.1}, from={portal_center:?}, to={after_tp_origin:?})"
    );
    assert!(
        game.events()
            .iter()
            .any(|ev| matches!(ev, NativeGameEvent::Teleported { client_num: 0 })),
        "q3dm17 teleporter must emit NativeGameEvent::Teleported"
    );
}

// ============================================================================
// 10. Live Localhost UDP Cross-Play: Simultaneous Protocol 68 & Protocol 71!
// ============================================================================

fn run_crossplay_movement_and_chat(
    runner: &mut NativeDedicatedRunner,
    p68_client: &mut UdpTestClient,
    p71_client: &mut UdpTestClient,
    now_ms: &mut i32,
) {
    let p68_start = p68_client.snapshots[0].snapshot.ps.origin;
    let p71_start = p71_client.snapshots[0].snapshot.ps.origin;
    let p68_delta_yaw = p68_client.snapshots[0].snapshot.ps.delta_angles[1];
    let p71_delta_yaw = p71_client.snapshots[0].snapshot.ps.delta_angles[1];

    for step in 1..=5 {
        *now_ms += 50;
        let cmd_time = 50 + step * 50;
        let cmd68 = UserCmd {
            server_time: cmd_time,
            angles: [0, 0_i32.wrapping_sub(p68_delta_yaw), 0],
            forward_move: 127,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        };
        let cmd71 = UserCmd {
            server_time: cmd_time,
            angles: [0, 0_i32.wrapping_sub(p71_delta_yaw), 0],
            forward_move: 127,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        };
        let client_cmds_68: &[&str] = if step == 2 {
            &["say crossplay works"]
        } else {
            &[]
        };
        p68_client.send_client_packet(
            *now_ms,
            client_cmds_68,
            Some((MoveDeltaMode::Delta, &[cmd68])),
        );
        p71_client.send_client_packet(*now_ms, &[], Some((MoveDeltaMode::Delta, &[cmd71])));

        let tick_stats = must_ok(runner.poll_and_step(*now_ms, 50), "crossplay move tick");
        assert_eq!(tick_stats.frames_stepped, 1, "each 50 ms step runs 1 frame");
        p68_client.recv_at_least_one_and_drain();
        p71_client.recv_at_least_one_and_drain();
    }

    let p68_latest = must_some(p68_client.snapshots.last(), "p68 latest snap");
    let p71_latest = must_some(p71_client.snapshots.last(), "p71 latest snap");
    assert!(
        p68_latest.last_frame > 0 && p71_latest.last_frame > 0,
        "both Protocol 68 and Protocol 71 clients must receive delta-compressed snapshots"
    );
    let p68_disp = (p68_latest.snapshot.ps.origin[0] - p68_start[0])
        .hypot(p68_latest.snapshot.ps.origin[1] - p68_start[1]);
    let p71_disp = (p71_latest.snapshot.ps.origin[0] - p71_start[0])
        .hypot(p71_latest.snapshot.ps.origin[1] - p71_start[1]);
    assert!(
        p68_disp > 10.0 && p71_disp > 10.0,
        "both cross-play clients must visibly move via real bg_pmove (p68={p68_disp:.1}, p71={p71_disp:.1})"
    );
    assert!(
        p68_latest
            .snapshot
            .entities
            .iter()
            .any(|e| e.number == p71_client.client_num && e.e_type == ET_PLAYER),
        "Protocol 68 snapshot must see Protocol 71 player as ET_PLAYER"
    );
    assert!(
        p71_latest
            .snapshot
            .entities
            .iter()
            .any(|e| e.number == p68_client.client_num && e.e_type == ET_PLAYER),
        "Protocol 71 snapshot must see Protocol 68 player as ET_PLAYER"
    );
    assert!(
        p71_client
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.contains("crossplay works")),
        "Protocol 71 client must receive reliable `say` chat sent by Protocol 68 client"
    );
}

fn assert_crossplay_gamestate(client: &UdpTestClient, label: &str) {
    assert_eq!(
        client.gamestate_count, 1,
        "{label} client must receive real SVC_GAMESTATE"
    );
    assert!(
        client.configstring(CS_SERVERINFO).is_some()
            && client.configstring(CS_SYSTEMINFO).is_some()
            && client.configstring(CS_ITEMS).is_some(),
        "{label} gamestate must include CS_SERVERINFO, CS_SYSTEMINFO, and CS_ITEMS"
    );
}

#[test]
fn live_udp_crossplay_protocol_68_and_71_simultaneous() {
    let bsp = synthetic_ffa_bsp();
    let srv_cfg = LocalServerConfig {
        max_clients: 8,
        hostname: "Rust Native CrossPlay".to_owned(),
        ..LocalServerConfig::default()
    };
    let game_cfg = NativeGameConfig {
        map_name: "synth_ffa".to_owned(),
        gametype: GT_FFA,
        frag_limit: 20,
        time_limit_minutes: 0,
        max_clients: 8,
        bot_count: 1,
        bot_skill: 3.0,
    };

    let mut runner = must_ok(
        NativeDedicatedRunner::bind_native(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            "synth_ffa",
            &bsp,
            srv_cfg,
            game_cfg,
        ),
        "NativeDedicatedRunner bind_native should succeed",
    );
    let server_addr = must_ok(runner.local_addr(), "bound local_addr");

    let mut p68_client = UdpTestClient::new(server_addr, 6801, "Legacy68", PROTOCOL_LEGACY_68);
    let mut p71_client = UdpTestClient::new(server_addr, 7102, "Modern71", PROTOCOL_MODERN_71);

    let info_reply = p71_client.query_oob(&mut runner, "getinfo crossCheck", 100);
    let info_line = must_some(info_reply.lines().nth(1), "infoResponse line");
    assert_eq!(
        info_key(info_line.as_bytes(), b"hostname").as_deref(),
        Some("Rust Native CrossPlay"),
        "infoResponse must advertise native server hostname"
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"clients").as_deref(),
        Some("1"),
        "infoResponse must count the 1 active bot"
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"g_humanplayers").as_deref(),
        Some("0"),
        "infoResponse must report 0 human players before clients connect"
    );

    p68_client.connect_handshake(&mut runner, 200, 20);
    p71_client.connect_handshake(&mut runner, 250, 20);
    assert_crossplay_gamestate(&p68_client, "Protocol 68");
    assert_crossplay_gamestate(&p71_client, "Protocol 71");

    let mut now_ms = 300;
    let init_cmd = UserCmd {
        server_time: 50,
        weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
        ..UserCmd::default()
    };
    p68_client.send_client_packet(now_ms, &[], Some((MoveDeltaMode::NoDelta, &[init_cmd])));
    p71_client.send_client_packet(now_ms, &[], Some((MoveDeltaMode::NoDelta, &[init_cmd])));
    let stats = must_ok(runner.poll_and_step(now_ms, 50), "initial active tick");
    assert_eq!(
        stats.active_clients, 3,
        "1 bot + Protocol 68 human + Protocol 71 human = 3 active clients"
    );
    p68_client.recv_at_least_one_and_drain();
    p71_client.recv_at_least_one_and_drain();
    assert!(
        !p68_client.snapshots.is_empty() && !p71_client.snapshots.is_empty(),
        "both Protocol 68 and Protocol 71 clients must receive initial SVC_SNAPSHOT"
    );

    run_crossplay_movement_and_chat(&mut runner, &mut p68_client, &mut p71_client, &mut now_ms);

    p68_client.send_client_packet(now_ms + 50, &["disconnect"], None);
    p71_client.send_client_packet(now_ms + 50, &["disconnect"], None);
    let disc = must_ok(runner.poll_and_step(now_ms + 50, 50), "disconnect tick");
    assert_eq!(
        disc.active_clients, 1,
        "only the 1 AI bot should remain active after both humans disconnect"
    );
    assert_eq!(
        must_some(runner.server().client(1), "slot 1").state,
        ClientState::Zombie,
        "disconnected Protocol 68 slot must enter Zombie"
    );
    assert_eq!(
        must_some(runner.server().client(2), "slot 2").state,
        ClientState::Zombie,
        "disconnected Protocol 71 slot must enter Zombie"
    );
}

// ============================================================================
// 11. Live Localhost UDP Protocol 68 & 71 on Real q3dm1.bsp (Zero QVM!)
// ============================================================================

#[test]
fn live_udp_protocol_68_and_71_on_real_q3dm1() {
    let Some(bsp) = load_real_bsp("q3dm1") else {
        return; // Gracefully skipped when Q3A assets are absent.
    };

    let srv_cfg = LocalServerConfig {
        max_clients: 8,
        hostname: "Q3DM1 Native Live".to_owned(),
        ..LocalServerConfig::default()
    };
    let game_cfg = NativeGameConfig {
        map_name: "q3dm1".to_owned(),
        gametype: GT_FFA,
        frag_limit: 20,
        time_limit_minutes: 0,
        max_clients: 8,
        bot_count: 1,
        bot_skill: 3.0,
    };

    let mut runner = must_ok(
        NativeDedicatedRunner::bind_native(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            "q3dm1",
            &bsp,
            srv_cfg,
            game_cfg,
        ),
        "q3dm1 NativeDedicatedRunner should bind without QVM",
    );
    runner.set_rcon_password(Some("quake3".to_owned()));
    let server_addr = must_ok(runner.local_addr(), "q3dm1 local_addr");

    let mut client68 = UdpTestClient::new(server_addr, 6811, "Q3Classic", PROTOCOL_LEGACY_68);
    let mut client71 = UdpTestClient::new(server_addr, 7122, "IoQ3Modern", PROTOCOL_MODERN_71);

    client68.connect_handshake(&mut runner, 100, 20);
    client71.connect_handshake(&mut runner, 150, 20);

    let mut now_ms = 200;
    let first = UserCmd {
        server_time: 50,
        weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
        ..UserCmd::default()
    };
    client68.send_client_packet(now_ms, &[], Some((MoveDeltaMode::NoDelta, &[first])));
    client71.send_client_packet(now_ms, &[], Some((MoveDeltaMode::NoDelta, &[first])));
    let _ = must_ok(runner.poll_and_step(now_ms, 50), "q3dm1 first tick");
    client68.recv_at_least_one_and_drain();
    client71.recv_at_least_one_and_drain();

    let ammo_start = client68.snapshots[0].snapshot.ps.ammo[WP_MACHINEGUN];
    assert_eq!(ammo_start, 100, "initial snapshot must show 100 MG ammo");

    // Fire BUTTON_ATTACK + move forward over live UDP on real q3dm1!
    for step in 1..=4 {
        now_ms += 50;
        let cmd = UserCmd {
            server_time: 50 + step * 50,
            forward_move: 127,
            buttons: BUTTON_ATTACK,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        };
        client68.send_client_packet(now_ms, &[], Some((MoveDeltaMode::Delta, &[cmd])));
        client71.send_client_packet(now_ms, &[], Some((MoveDeltaMode::Delta, &[cmd])));
        let _ = must_ok(runner.poll_and_step(now_ms, 50), "q3dm1 combat tick");
        client68.recv_at_least_one_and_drain();
        client71.recv_at_least_one_and_drain();
    }

    let snap68 = must_some(client68.snapshots.last(), "client68 latest snap");
    let snap71 = must_some(client71.snapshots.last(), "client71 latest snap");
    assert!(
        snap68.snapshot.ps.ammo[WP_MACHINEGUN] < ammo_start,
        "live UDP BUTTON_ATTACK on q3dm1 must consume ammo in received SVC_SNAPSHOT ({} -> {})",
        ammo_start,
        snap68.snapshot.ps.ammo[WP_MACHINEGUN]
    );
    assert!(
        snap71.snapshot.ps.ammo[WP_MACHINEGUN] < ammo_start,
        "Protocol 71 client firing on q3dm1 must also consume ammo in SVC_SNAPSHOT"
    );

    // Verify remote rcon `status` works on live UDP native runner.
    let rcon_reply = client71.query_oob(&mut runner, "rcon quake3 status", now_ms + 50);
    assert!(
        rcon_reply.contains("map: q3dm1")
            && rcon_reply.contains("Q3Classic")
            && rcon_reply.contains("IoQ3Modern"),
        "rcon status must list q3dm1 and both cross-play clients, got {rcon_reply:?}"
    );
}

#[test]
fn native_runner_port_fallback_local_host_info_and_single_player_suppression() {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};

    use ioq3_server::dedicated::socket_addr_to_net_adr;
    use ioq3_server::sv_ccmds::GT_SINGLE_PLAYER;
    use ioq3_server::sv_main::StatusPlayer;

    let bsp = synthetic_ffa_bsp();
    let blocker = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
        .expect("bind occupied port");
    let occupied_port = blocker.local_addr().expect("blocker addr").port();

    let cfg = LocalServerConfig {
        hostname: "Listen Host".to_owned(),
        max_clients: 8,
        gametype: 0,
        ..LocalServerConfig::default()
    };
    let game_cfg = NativeGameConfig {
        map_name: "q3dm17".to_owned(),
        max_clients: 8,
        bot_count: 0,
        ..NativeGameConfig::default()
    };
    let mut runner = NativeDedicatedRunner::bind_native_with_port_fallback(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        occupied_port,
        10,
        "q3dm17",
        &bsp,
        cfg,
        game_cfg,
    )
    .expect("port fallback must skip occupied port");
    let server_addr = runner.local_addr().expect("bound addr");
    let bound_port = server_addr.port();
    assert!(
        bound_port > occupied_port && bound_port < occupied_port.saturating_add(10),
        "expected fallback port near {occupied_port}, got {bound_port}"
    );

    runner
        .server_mut()
        .set_local_host_player(Some(StatusPlayer {
            score: 12,
            ping: 0,
            name: "LocalHost".to_owned(),
        }));
    runner.server_mut().set_fs_game("baseq3");

    let querier = UdpTestClient::new(server_addr, 7777, "Querier", PROTOCOL_LEGACY_68);
    let info_reply = querier.query_oob(&mut runner, "getinfo lanChal", 100);
    let info_line = must_some(info_reply.lines().nth(1), "infoResponse body");
    assert_eq!(
        info_key(info_line.as_bytes(), b"protocol").as_deref(),
        Some("68"),
        "infoResponse must advertise protocol 68"
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"clients").as_deref(),
        Some("1")
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"g_humanplayers").as_deref(),
        Some("1")
    );
    assert_eq!(
        info_key(info_line.as_bytes(), b"game").as_deref(),
        Some("baseq3")
    );

    let status_reply = querier.query_oob(&mut runner, "getstatus stChal", 140);
    let status_line = must_some(status_reply.lines().nth(1), "statusResponse info");
    assert_eq!(
        info_key(status_line.as_bytes(), b"protocol").as_deref(),
        Some("68"),
        "statusResponse must include CVAR_SERVERINFO protocol 68"
    );
    assert!(
        status_reply.contains("12 0 \"LocalHost\""),
        "statusResponse must include local host player row, got {status_reply:?}"
    );

    // Switching to GT_SINGLE_PLAYER must suppress OOB getinfo/getstatus/getchallenge
    // (authentic `SVC_Info` / `SVC_Status` / `SV_GetChallenge` in sv_main.c/sv_client.c).
    let peer = socket_addr_to_net_adr(SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::LOCALHOST,
        45001,
    )));
    runner.server_mut().set_gametype(GT_SINGLE_PLAYER);
    let sp_info =
        runner
            .server_mut()
            .handle_packet(peer, &format_oob_packet("getinfo spCheck"), 200);
    assert!(
        sp_info.is_empty(),
        "GT_SINGLE_PLAYER must not reply to getinfo"
    );
    let sp_status =
        runner
            .server_mut()
            .handle_packet(peer, &format_oob_packet("getstatus spCheck"), 220);
    assert!(
        sp_status.is_empty(),
        "GT_SINGLE_PLAYER must not reply to getstatus"
    );
    drop(blocker);
}

fn assert_no_overlapping_native_items(backend: &NativeGameBackend, label: &str) {
    let items = backend.items();
    assert!(!items.is_empty(), "q3dm6 {label} must spawn items");
    for (i, a) in items.iter().enumerate() {
        for b in items.iter().skip(i + 1) {
            let dist = ((a.origin[0] - b.origin[0]).powi(2)
                + (a.origin[1] - b.origin[1]).powi(2)
                + (a.origin[2] - b.origin[2]).powi(2))
            .sqrt();
            assert!(
                dist > 8.0,
                "q3dm6 {label}: overlapping items {} at {:?} and {} at {:?} (dist={dist:.2})",
                a.classname,
                a.origin,
                b.classname,
                b.origin
            );
        }
    }
}

#[test]
fn asset_q3dm6_native_game_server_filters_items_by_gametype_and_map_restart() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };
    let Ok(bsp) = paks.load_bsp("q3dm6") else {
        return;
    };

    let ffa_backend = NativeGameBackend::from_bsp_bytes(
        &bsp,
        NativeGameConfig {
            map_name: "q3dm6".to_owned(),
            gametype: GT_FFA,
            ..NativeGameConfig::default()
        },
    )
    .expect("load q3dm6 FFA backend");

    let tdm_backend = NativeGameBackend::from_bsp_bytes(
        &bsp,
        NativeGameConfig {
            map_name: "q3dm6".to_owned(),
            gametype: GT_TEAM,
            ..NativeGameConfig::default()
        },
    )
    .expect("load q3dm6 TDM backend");

    let has_at_xy = |backend: &NativeGameBackend, classname: &str, x: f32, y: f32| -> bool {
        backend.items().iter().any(|ent| {
            ent.classname == classname
                && (ent.origin[0] - x).abs() <= 4.0
                && (ent.origin[1] - y).abs() <= 4.0
        })
    };

    assert!(has_at_xy(
        &ffa_backend,
        "holdable_teleporter",
        -1600.0,
        -192.0
    ));
    assert!(!has_at_xy(&ffa_backend, "ammo_bullets", -1600.0, -192.0));
    assert!(has_at_xy(&ffa_backend, "item_armor_combat", 256.0, -1344.0));
    assert!(!has_at_xy(&ffa_backend, "item_armor_body", 256.0, -1344.0));

    assert!(has_at_xy(&tdm_backend, "ammo_bullets", -1600.0, -192.0));
    assert!(!has_at_xy(
        &tdm_backend,
        "holdable_teleporter",
        -1600.0,
        -192.0
    ));
    assert!(has_at_xy(&tdm_backend, "item_armor_body", 256.0, -1344.0));
    assert!(!has_at_xy(
        &tdm_backend,
        "item_armor_combat",
        256.0,
        -1344.0
    ));

    // Zero overlapping items (within 8 units) in FFA and TDM on NativeGameBackend.
    assert_no_overlapping_native_items(&ffa_backend, "FFA");
    assert_no_overlapping_native_items(&tdm_backend, "TDM");

    // Live NativeLocalServer gametype switch + `map_restart 0` must re-filter items cleanly.
    let mut server = spawn_native_local_server(
        "q3dm6",
        &bsp,
        LocalServerConfig::default(),
        NativeGameConfig {
            map_name: "q3dm6".to_owned(),
            gametype: GT_FFA,
            ..NativeGameConfig::default()
        },
    )
    .expect("spawn q3dm6 NativeLocalServer");
    assert!(has_at_xy(
        server.game(),
        "holdable_teleporter",
        -1600.0,
        -192.0
    ));

    server.set_gametype(GT_TEAM);
    let _ = server
        .execute_console_command("map_restart 0", 100)
        .expect("map_restart 0");
    assert!(
        !has_at_xy(server.game(), "holdable_teleporter", -1600.0, -192.0),
        "map_restart 0 after set_gametype(GT_TEAM) must remove notteam holdable_teleporter"
    );
    assert!(
        has_at_xy(server.game(), "ammo_bullets", -1600.0, -192.0),
        "map_restart 0 after set_gametype(GT_TEAM) must spawn notfree ammo_bullets"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end live UDP parity test verifying spawn physics, clock-reset safety, mutual visibility, and 14-field scores"
)]
fn live_udp_vanilla_q3a_protocol68_spawn_physics_visibility_and_14_field_scores() {
    use std::net::{Ipv4Addr, SocketAddrV4};

    use ioq3_game::bg_misc::TR_INTERPOLATE;
    use ioq3_game::bg_public::{ET_PLAYER, PMF_TIME_KNOCKBACK};
    use ioq3_server::sv_init::{CS_ITEMS, CS_PLAYERS, CS_SYSTEMINFO};
    use ioq3_server::sv_native_game::ProtocolPolicy;

    let bsp = synthetic_ffa_bsp();
    let local_cfg = LocalServerConfig {
        max_clients: 8,
        sv_fps: 20,
        hostname: "Vanilla Parity".to_owned(),
        map_name: "parity_arena".to_owned(),
        protocol: PROTOCOL_LEGACY_68,
        protocol_compat: ProtocolCompat::Legacy,
        ..LocalServerConfig::default()
    };
    let game_cfg = NativeGameConfig {
        map_name: "parity_arena".to_owned(),
        gametype: 0,
        frag_limit: 20,
        max_clients: 8,
        bot_count: 0,
        ..NativeGameConfig::default()
    };
    let mut runner = must_ok(
        NativeDedicatedRunner::bind_native(
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            "parity_arena",
            &bsp,
            local_cfg,
            game_cfg,
        ),
        "bind native parity runner",
    );
    runner
        .server_mut()
        .set_protocol_policy(ProtocolPolicy::CrossPlay68And71);
    let server_addr = must_ok(runner.local_addr(), "runner local_addr");

    // Advance server clock to 2000ms before clients join to verify late-join command_time sync.
    for step in 0..40 {
        let _ = must_ok(runner.poll_and_step(step * 50, 50), "warmup server");
    }

    let mut host = UdpTestClient::new(server_addr, 31001, "HostA", PROTOCOL_MODERN_71);
    let mut vanilla = UdpTestClient::new(server_addr, 31002, "VanillaB", PROTOCOL_LEGACY_68);

    host.connect_handshake(&mut runner, 2100, 20);
    vanilla.connect_handshake(&mut runner, 2150, 20);
    assert_eq!(host.client_num, 0);
    assert_eq!(vanilla.client_num, 1);

    // Verify CS_SYSTEMINFO includes authentic pmove_fixed, pmove_msec, sv_pure, timescale,
    // and CS_ITEMS is populated.
    let sysinfo = must_some(vanilla.configstring(CS_SYSTEMINFO), "CS_SYSTEMINFO");
    assert_eq!(
        info_key(sysinfo.as_bytes(), b"pmove_fixed").as_deref(),
        Some("0")
    );
    assert_eq!(
        info_key(sysinfo.as_bytes(), b"pmove_msec").as_deref(),
        Some("8")
    );
    assert_eq!(
        info_key(sysinfo.as_bytes(), b"timescale").as_deref(),
        Some("1")
    );
    assert!(
        vanilla
            .configstring(CS_ITEMS)
            .is_some_and(|s| s.contains('1')),
        "CS_ITEMS must mark present weapons/items"
    );

    // Simulate a vanilla Q3A client sending an out-of-sync CA_PRIMED UserCmd (stale future clock
    // 500_000ms) on its very first packet to prove the server sanitizes it and never freezes/slides!
    let base_sv_time = runner.server().server_time();
    host.send_client_packet(
        2200,
        &[],
        Some((
            MoveDeltaMode::NoDelta,
            &[UserCmd {
                server_time: base_sv_time,
                ..UserCmd::default()
            }],
        )),
    );
    vanilla.send_client_packet(
        2200,
        &[],
        Some((
            MoveDeltaMode::NoDelta,
            &[UserCmd {
                server_time: 500_000,
                ..UserCmd::default()
            }],
        )),
    );
    let _ = must_ok(runner.poll_and_step(2200, 50), "enter world");
    host.recv_at_least_one_and_drain();
    vanilla.recv_at_least_one_and_drain();

    let first_snap = &must_some(vanilla.snapshots.last(), "vanilla first snapshot").snapshot;
    assert_eq!(first_snap.ps.gravity, 800, "spawn gravity must be 800");
    assert_eq!(first_snap.ps.speed, 320, "spawn speed must be 320");
    assert_eq!(
        first_snap.ps.pm_flags & PMF_TIME_KNOCKBACK,
        0,
        "PMF_TIME_KNOCKBACK must be clear on spawn so ground friction works immediately"
    );
    assert_eq!(first_snap.ps.pm_time, 0);
    assert!(
        (first_snap.server_time - first_snap.ps.command_time).abs() <= 100,
        "ps.command_time ({}) must lock onto snap.server_time ({}) on snapshot #1",
        first_snap.ps.command_time,
        first_snap.server_time
    );

    // Now vanilla Q3A locks onto snap.server_time (like CL_FirstSnapshot) and walks forward,
    // then stops. Verify immediate forward movement + full friction stop!
    let mut sv_t = first_snap.server_time;
    let start_origin = first_snap.ps.origin;
    for step in 1..=8 {
        sv_t += 50;
        let now = 2200 + step * 50;
        let cmd_move = UserCmd {
            server_time: sv_t,
            forward_move: 127,
            ..UserCmd::default()
        };
        host.send_client_packet(now, &[], Some((MoveDeltaMode::Delta, &[cmd_move])));
        vanilla.send_client_packet(now, &[], Some((MoveDeltaMode::Delta, &[cmd_move])));
        let _ = must_ok(runner.poll_and_step(now, 50), "walk tick");
        host.drain_udp();
        vanilla.drain_udp();
    }
    for step in 9..=20 {
        sv_t += 50;
        let now = 2200 + step * 50;
        let stop_cmd = UserCmd {
            server_time: sv_t,
            ..UserCmd::default()
        };
        host.send_client_packet(now, &[], Some((MoveDeltaMode::Delta, &[stop_cmd])));
        vanilla.send_client_packet(now, &[], Some((MoveDeltaMode::Delta, &[stop_cmd])));
        let _ = must_ok(runner.poll_and_step(now, 50), "stop tick");
        host.drain_udp();
        vanilla.drain_udp();
    }

    let moved_snap = &must_some(vanilla.snapshots.last(), "vanilla moved snapshot").snapshot;
    let moved_dist = (moved_snap.ps.origin[0] - start_origin[0])
        .hypot(moved_snap.ps.origin[1] - start_origin[1]);
    assert!(
        moved_dist > 30.0 && moved_dist < 400.0,
        "vanilla Q3A must move cleanly right after clock lock (dist={moved_dist:.1})"
    );
    let rest_speed = moved_snap.ps.velocity[0].hypot(moved_snap.ps.velocity[1]);
    assert!(
        rest_speed < 5.0,
        "ground friction must stop player completely without ice sliding (speed={rest_speed:.1})"
    );

    // Verify mutual CS_PLAYERS and ET_PLAYER visibility with TR_INTERPOLATE & non-zero solid!
    assert!(
        host.configstring(CS_PLAYERS)
            .is_some_and(|s| s.contains("n\\HostA\\t\\0\\model\\")),
        "HostA must have CS_PLAYERS+0"
    );
    let expected_cs_prefix = format!("cs {} ", CS_PLAYERS + 1);
    assert!(
        host.server_commands
            .iter()
            .any(|(_, cmd)| cmd.starts_with(&expected_cs_prefix)
                && cmd.contains("n\\VanillaB\\t\\0\\model\\")),
        "HostA must receive CS_PLAYERS+1 via reliable cs broadcast, got {:?}",
        host.server_commands
    );
    assert!(
        vanilla
            .configstring(CS_PLAYERS)
            .is_some_and(|s| s.contains("n\\HostA\\t\\0\\model\\")),
        "VanillaB must have CS_PLAYERS+0 from gamestate"
    );
    assert!(
        vanilla
            .configstring(CS_PLAYERS + 1)
            .is_some_and(|s| s.contains("n\\VanillaB\\t\\0\\model\\")),
        "VanillaB must have CS_PLAYERS+1 from gamestate"
    );

    let host_last = &must_some(host.snapshots.last(), "host last snap").snapshot;
    let b_in_host = must_some(
        host_last
            .entities
            .iter()
            .find(|e| e.number == 1 && e.e_type == ET_PLAYER),
        "HostA must see VanillaB ET_PLAYER entity",
    );
    assert_eq!(b_in_host.pos.tr_type, TR_INTERPOLATE);
    assert_eq!(b_in_host.apos.tr_type, TR_INTERPOLATE);
    assert_ne!(b_in_host.solid, 0);

    let a_in_vanilla = must_some(
        moved_snap
            .entities
            .iter()
            .find(|e| e.number == 0 && e.e_type == ET_PLAYER),
        "VanillaB must see HostA ET_PLAYER entity",
    );
    assert_eq!(a_in_vanilla.pos.tr_type, TR_INTERPOLATE);
    assert_eq!(a_in_vanilla.apos.tr_type, TR_INTERPOLATE);
    assert_ne!(a_in_vanilla.solid, 0);

    // Send reliable "score" from BOTH clients and verify exact 14-field Q3A 1.32 format!
    sv_t += 50;
    let score_cmd = UserCmd {
        server_time: sv_t,
        ..UserCmd::default()
    };
    host.send_client_packet(3300, &["score"], Some((MoveDeltaMode::Delta, &[score_cmd])));
    vanilla.send_client_packet(3300, &["score"], Some((MoveDeltaMode::Delta, &[score_cmd])));
    for extra in 1..=4 {
        let _ = must_ok(runner.poll_and_step(3300 + extra * 50, 50), "score tick");
        host.drain_udp();
        vanilla.drain_udp();
    }

    for (label, client) in [("HostA", &host), ("VanillaB", &vanilla)] {
        let (_, score_text) = must_some(
            client
                .server_commands
                .iter()
                .rev()
                .find(|(_, cmd)| cmd.starts_with("scores ")),
            &format!("{label} must receive `scores` command"),
        );
        let tokens: Vec<&str> = score_text.split_whitespace().collect();
        // `scores` + numScores + teamRed + teamBlue + 2 clients * 14 fields = 32 tokens.
        assert_eq!(
            tokens.len(),
            4 + 2 * 14,
            "{label} `scores` command must contain exact 14 integer fields per client, got {score_text:?}"
        );
        assert_eq!(tokens[1], "2", "{label} must list 2 players on scoreboard");
        let c0 = tokens[4];
        let c1 = tokens[4 + 14];
        assert!(
            (c0 == "0" && c1 == "1") || (c0 == "1" && c1 == "0"),
            "{label} scoreboard must contain both client 0 and client 1, got {c0} & {c1}"
        );
    }
}

// ============================================================================
// 13. Real BSP Jump Pad (`info_notnull` + `target_position`) & Teleporter Audit
// ============================================================================

fn open_stock_paks_for_server() -> Option<PakSet> {
    for candidate in [DEFAULT_BASEDIR, "baseq3", "../../baseq3"] {
        let path = Path::new(candidate);
        if path.is_dir()
            && let Ok(paks) = PakSet::open(path)
        {
            return Some(paks);
        }
    }
    None
}

const STOCK_PAK0_MAPS: [&str; 30] = [
    "q3dm0",
    "q3dm1",
    "q3dm2",
    "q3dm3",
    "q3dm4",
    "q3dm5",
    "q3dm6",
    "q3dm7",
    "q3dm8",
    "q3dm9",
    "q3dm10",
    "q3dm11",
    "q3dm12",
    "q3dm13",
    "q3dm14",
    "q3dm15",
    "q3dm16",
    "q3dm17",
    "q3dm18",
    "q3dm19",
    "q3tourney1",
    "q3tourney2",
    "q3tourney3",
    "q3tourney4",
    "q3tourney5",
    "q3tourney6",
    "q3ctf1",
    "q3ctf2",
    "q3ctf3",
    "q3ctf4",
];

fn latest_ps_event(ps: &ioq3_qcommon::player_state::PlayerState) -> i32 {
    let idx =
        usize::try_from((ps.event_sequence.wrapping_sub(1)) & (MAX_PS_EVENTS - 1)).unwrap_or(0);
    ps.events[idx]
}

fn step_player_onto_jump_pad(
    game: &mut NativeGameBackend,
    pad_idx: usize,
    cmd_time: &mut i32,
    min_vz: f32,
    map_label: &str,
) {
    let (jp_min, jp_max, jp_vel) = must_some(game.jump_pad_info(pad_idx), "jump_pad_info");
    assert!(
        jp_vel.iter().all(|v| v.is_finite()) && jp_vel[2] > min_vz,
        "{map_label} jump pad {pad_idx} must have upward launch velocity > {min_vz}, got {jp_vel:?}"
    );
    let events_before = game.events().len();
    let seq_before = must_some(game.player_state(0), "ps0 before pad").event_sequence;
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0 mut");
        ps0.origin = [
            f32::midpoint(jp_min[0], jp_max[0]),
            f32::midpoint(jp_min[1], jp_max[1]),
            f32::midpoint(jp_min[2], jp_max[2]),
        ];
        ps0.velocity = [0.0; 3];
        ps0.ground_entity_num = 1022;
    }
    *cmd_time += 50;
    let _ = game.run_frame(*cmd_time);
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: *cmd_time,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );
    let ps_after = *must_some(game.player_state(0), "ps0 after pad");
    assert_eq!(
        ps_after.velocity, jp_vel,
        "{map_label} jump pad {pad_idx} must apply exact ballistic velocity"
    );
    assert_eq!(
        ps_after.ground_entity_num, ENTITYNUM_NONE,
        "{map_label} jump pad {pad_idx} must clear ground_entity_num to ENTITYNUM_NONE"
    );
    assert!(
        ps_after.event_sequence > seq_before,
        "{map_label} jump pad {pad_idx} must advance event_sequence"
    );
    assert_eq!(
        latest_ps_event(&ps_after),
        EV_JUMP_PAD,
        "{map_label} jump pad {pad_idx} must emit EV_JUMP_PAD"
    );
    assert!(
        game.events()[events_before..]
            .iter()
            .any(|ev| matches!(ev, NativeGameEvent::JumpPadLaunch { client_num: 0 })),
        "{map_label} jump pad {pad_idx} must emit NativeGameEvent::JumpPadLaunch"
    );
}

fn verify_q3dm17_teleporter(game: &mut NativeGameBackend, tp_idx: usize, cmd_time: &mut i32) {
    let (tp_min, tp_max) = must_some(game.teleporter_bounds(tp_idx), "q3dm17 teleporter");
    let portal_center = [
        f32::midpoint(tp_min[0], tp_max[0]),
        f32::midpoint(tp_min[1], tp_max[1]),
        f32::midpoint(tp_min[2], tp_max[2]),
    ];
    let flags_before = must_some(game.player_state(0), "ps0 before tp").e_flags;
    let cmd_angles = [0, angle_to_short(45.0), 0];
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0 mut");
        ps0.origin = portal_center;
        ps0.velocity = [0.0; 3];
        ps0.ground_entity_num = 1022;
    }
    *cmd_time += 50;
    let _ = game.run_frame(*cmd_time);
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: *cmd_time,
            angles: cmd_angles,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );
    let ps = *must_some(game.player_state(0), "ps0 after q3dm17 tp");
    let delta = vector_subtract(&ps.origin, &portal_center);
    let dist = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    assert!(
        dist > 64.0,
        "q3dm17 teleporter {tp_idx} must relocate player to misc_teleporter_dest (dist={dist:.1})"
    );
    assert_ne!(
        (ps.e_flags ^ flags_before) & EF_TELEPORT_BIT,
        0,
        "q3dm17 teleporter {tp_idx} must toggle EF_TELEPORT_BIT"
    );
    assert_eq!(
        ps.ground_entity_num, ENTITYNUM_NONE,
        "q3dm17 teleporter {tp_idx} must clear ground_entity_num"
    );
    assert!(
        (ps.viewangles[1] - 180.0).abs() < 1e-2,
        "q3dm17 teleporter {tp_idx} dest yaw is 180 deg, got {:?}",
        ps.viewangles
    );
    let expected_delta_yaw = angle_to_short(180.0).wrapping_sub(cmd_angles[1]);
    assert_eq!(
        ps.delta_angles[1], expected_delta_yaw,
        "q3dm17 teleporter {tp_idx} must update ps.delta_angles relative to cmd.angles"
    );
    let speed = (ps.velocity[0] * ps.velocity[0]
        + ps.velocity[1] * ps.velocity[1]
        + ps.velocity[2] * ps.velocity[2])
        .sqrt();
    assert!(
        (speed - TELEPORT_PUSH_SPEED).abs() < 1e-1,
        "q3dm17 teleporter {tp_idx} must apply 400 u/s push, got {speed:.2}"
    );

    let snaps = game.snapshot_entities();
    assert!(
        snaps
            .iter()
            .any(|e| e.state.e_type == ET_EVENTS + EV_PLAYER_TELEPORT_OUT),
        "q3dm17 teleporter {tp_idx} must emit EV_PLAYER_TELEPORT_OUT temp entity"
    );
    assert!(
        snaps
            .iter()
            .any(|e| e.state.e_type == ET_EVENTS + EV_PLAYER_TELEPORT_IN),
        "q3dm17 teleporter {tp_idx} must emit EV_PLAYER_TELEPORT_IN temp entity"
    );

    *cmd_time += EVENT_VALID_MSEC;
    let _ = game.run_frame(*cmd_time);
    assert!(
        !game.snapshot_entities().iter().any(|e| {
            e.state.e_type == ET_EVENTS + EV_PLAYER_TELEPORT_OUT
                || e.state.e_type == ET_EVENTS + EV_PLAYER_TELEPORT_IN
        }),
        "teleport temp entities must expire after EVENT_VALID_MSEC"
    );
}

#[test]
fn real_q3dm6_all_three_jumppads_launch_emit_ev_jump_pad_and_export_push_triggers() {
    let Some(paks) = open_stock_paks_for_server() else {
        return;
    };
    let Ok(bsp) = paks.load_bsp("q3dm6") else {
        return;
    };

    let cfg = NativeGameConfig {
        map_name: "q3dm6".to_owned(),
        gametype: GT_FFA,
        ..NativeGameConfig::default()
    };
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, cfg.clone()),
        "load q3dm6 NativeGameBackend",
    );
    assert_eq!(
        game.jump_pad_count(),
        3,
        "maps/q3dm6.bsp must resolve all 3 info_notnull trigger_push jump pads"
    );

    let push_snaps: Vec<_> = game
        .snapshot_entities()
        .into_iter()
        .filter(|e| e.state.e_type == ET_PUSH_TRIGGER)
        .collect();
    assert_eq!(push_snaps.len(), 3, "all 3 q3dm6 ET_PUSH_TRIGGER exported");
    for (i, snap) in push_snaps.iter().enumerate() {
        let (_, _, jp_vel) = must_some(game.jump_pad_info(i), "q3dm6 jump_pad_info");
        assert_eq!(snap.state.solid, SOLID_BMODEL);
        assert!(snap.state.modelindex > 0);
        assert_eq!(snap.state.origin2, jp_vel);
    }

    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\CampGroundsJumper",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect jumper",
    );
    let _ = game.client_begin(0);
    let safe_spawn_origin = must_some(game.player_state(0), "initial ps0").origin;
    let mut cmd_time = 0_i32;

    for pad_idx in 0..3 {
        step_player_onto_jump_pad(&mut game, pad_idx, &mut cmd_time, 500.0, "q3dm6");
    }

    // Leave all jump pads for one tick so jumppad_ent resets, then re-enter pad 0.
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0 mut");
        ps0.origin = safe_spawn_origin;
        ps0.velocity = [0.0; 3];
    }
    cmd_time += 50;
    let _ = game.run_frame(cmd_time);
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: cmd_time,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );
    assert_eq!(
        must_some(game.player_state(0), "ps0 off pad").jumppad_ent,
        0,
        "leaving jump pad must reset ps.jumppad_ent to 0"
    );
    step_player_onto_jump_pad(&mut game, 0, &mut cmd_time, 500.0, "q3dm6 reuse");

    // Verify NativeLocalServer preserves SOLID_BMODEL when syncing ET_PUSH_TRIGGER.
    let local_server = must_ok(
        spawn_native_local_server("q3dm6", &bsp, LocalServerConfig::default(), cfg),
        "spawn q3dm6 NativeLocalServer",
    );
    let server_push_count = local_server
        .game()
        .snapshot_entities()
        .into_iter()
        .filter(|e| e.state.e_type == ET_PUSH_TRIGGER && e.state.solid == SOLID_BMODEL)
        .count();
    assert_eq!(server_push_count, 3);
}

#[test]
fn real_q3dm17_all_13_jumppads_and_all_3_teleporters_execute_cleanly() {
    let Some(paks) = open_stock_paks_for_server() else {
        return;
    };
    let Ok(bsp) = paks.load_bsp("q3dm17") else {
        return;
    };

    let cfg = NativeGameConfig {
        map_name: "q3dm17".to_owned(),
        gametype: GT_FFA,
        ..NativeGameConfig::default()
    };
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, cfg),
        "load q3dm17 NativeGameBackend",
    );
    assert_eq!(game.jump_pad_count(), 13);
    assert_eq!(game.teleporter_count(), 3);

    let exported_push = game
        .snapshot_entities()
        .into_iter()
        .filter(|e| e.state.e_type == ET_PUSH_TRIGGER && e.state.solid == SOLID_BMODEL)
        .count();
    let exported_tp = game
        .snapshot_entities()
        .into_iter()
        .filter(|e| e.state.e_type == ET_TELEPORT_TRIGGER && e.state.solid == SOLID_BMODEL)
        .count();
    assert_eq!(exported_push, 13, "all 13 q3dm17 ET_PUSH_TRIGGER exported");
    assert_eq!(exported_tp, 3, "all 3 q3dm17 ET_TELEPORT_TRIGGER exported");

    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\LongestYardTester",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect tester",
    );
    let _ = game.client_begin(0);

    let mut cmd_time = 0_i32;
    for pad_idx in 0..13 {
        step_player_onto_jump_pad(&mut game, pad_idx, &mut cmd_time, 200.0, "q3dm17");
    }
    for tp_idx in 0..3 {
        verify_q3dm17_teleporter(&mut game, tp_idx, &mut cmd_time);
    }
}

#[test]
fn real_pak0_all_stock_maps_native_backend_resolves_all_valid_triggers() {
    let Some(paks) = open_stock_paks_for_server() else {
        return;
    };

    let mut total_jump_pads = 0usize;
    let mut total_teleporters = 0usize;
    for map_name in STOCK_PAK0_MAPS {
        let Ok(bsp) = paks.load_bsp(map_name) else {
            continue;
        };
        let gametype = if map_name.starts_with("q3ctf") {
            GT_CTF
        } else {
            GT_FFA
        };
        let game = must_ok(
            NativeGameBackend::from_bsp_bytes(
                &bsp,
                NativeGameConfig {
                    map_name: map_name.to_owned(),
                    gametype,
                    ..NativeGameConfig::default()
                },
            ),
            &format!("load {map_name} NativeGameBackend"),
        );

        let raw_vars = parse_entity_lump(&game.clip_map().entity_string);
        let raw_targetnames: Vec<String> = raw_vars
            .iter()
            .filter_map(|v| v.get("targetname").map(str::to_ascii_lowercase))
            .collect();
        let expected_jp = raw_vars
            .iter()
            .filter(|v| {
                v.get("classname")
                    .is_some_and(|c| c.eq_ignore_ascii_case("trigger_push"))
                    && v.get("target").is_some_and(|t| {
                        raw_targetnames.iter().any(|tn| tn.eq_ignore_ascii_case(t))
                    })
            })
            .count();

        assert_eq!(
            game.jump_pad_count(),
            expected_jp,
            "{map_name}: NativeGameBackend must resolve every valid trigger_push (expected {expected_jp})"
        );
        for jp_idx in 0..game.jump_pad_count() {
            let (_, _, vel) = must_some(game.jump_pad_info(jp_idx), "jump_pad_info");
            assert!(
                vel.iter().all(|v| v.is_finite()) && vel[2] > 0.0,
                "{map_name}: jump pad {jp_idx} has invalid launch velocity {vel:?}"
            );
        }
        total_jump_pads += game.jump_pad_count();
        total_teleporters += game.teleporter_count();
    }

    assert_eq!(
        total_jump_pads, 148,
        "all 148 valid stock jump pads across 30 pak0 maps must be active in NativeGameBackend"
    );
    assert!(
        total_teleporters >= 17,
        "all stock teleporters across 30 pak0 maps must load in NativeGameBackend"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end UDP test verifying duplicate-timestamp guard and immediate SV_UserMove execution"
)]
fn duplicate_usercmd_timestamp_never_jumps_command_time_and_moves_execute_immediately() {
    use std::net::{Ipv4Addr, SocketAddrV4};

    let bsp = synthetic_ffa_bsp();
    let local_cfg = LocalServerConfig {
        max_clients: 4,
        sv_fps: 20,
        hostname: "Bhop Server Guard".to_owned(),
        map_name: "bhop_guard".to_owned(),
        protocol: PROTOCOL_LEGACY_68,
        protocol_compat: ProtocolCompat::Legacy,
        ..LocalServerConfig::default()
    };
    let game_cfg = NativeGameConfig {
        map_name: "bhop_guard".to_owned(),
        gametype: 0,
        frag_limit: 20,
        max_clients: 4,
        bot_count: 0,
        ..NativeGameConfig::default()
    };
    let mut runner = must_ok(
        NativeDedicatedRunner::bind_native(
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            "bhop_guard",
            &bsp,
            local_cfg,
            game_cfg,
        ),
        "bind bhop guard runner",
    );
    let server_addr = must_ok(runner.local_addr(), "local addr");
    for step in 0..10 {
        let _ = must_ok(runner.poll_and_step(step * 50, 50), "warmup");
    }

    let mut client = UdpTestClient::new(server_addr, 31099, "BhopGuard", PROTOCOL_LEGACY_68);
    client.connect_handshake(&mut runner, 600, 20);
    let sv_t0 = runner.server().server_time();
    client.send_client_packet(
        600,
        &[],
        Some((
            MoveDeltaMode::NoDelta,
            &[UserCmd {
                server_time: sv_t0,
                ..UserCmd::default()
            }],
        )),
    );
    let _ = must_ok(runner.poll_and_step(600, 50), "enter world");
    client.recv_at_least_one_and_drain();

    // Advance server level_time by +50ms while client stays ~50ms behind (normal snapshot buffer).
    let _ = must_ok(runner.poll_and_step(650, 50), "advance level_time +50ms");
    let ps_before = *must_some(
        runner.server().game().player_state(0),
        "slot 0 player state",
    );
    let level_time = runner.server().game().level_time_ms();
    assert!(
        level_time > ps_before.command_time,
        "level_time ({level_time}) must be ahead of client command_time ({})",
        ps_before.command_time
    );

    // Give player high horizontal speed (600 u/s) on the ground, then feed a duplicate
    // `cmd.server_time == ps.command_time` directly to `client_think`: authentic `g_active.c`
    // must ignore `msec < 1` with ZERO friction loss and ZERO jump to `level_time_ms`!
    if let Some(ps) = runner.server_mut().game_mut().player_state_mut(0) {
        ps.velocity = [600.0, 0.0, 0.0];
    }
    let dup_cmd = UserCmd {
        server_time: ps_before.command_time,
        forward_move: 127,
        ..UserCmd::default()
    };
    let _ = runner.server_mut().game_mut().client_think(0, dup_cmd);
    let ps_after_dup = *must_some(
        runner.server().game().player_state(0),
        "slot 0 after dup cmd",
    );
    assert_eq!(
        ps_after_dup.command_time, ps_before.command_time,
        "duplicate server_time must NEVER jump ps.command_time to level_time_ms"
    );
    assert!(
        (ps_after_dup.velocity[0] - 600.0).abs() < 0.01,
        "duplicate server_time must NOT apply a 50ms ground-friction step (vx={})",
        ps_after_dup.velocity[0]
    );

    // Send a fresh +8ms UserCmd over UDP and call `poll_and_step(..., dt_ms = 0)`:
    // authentic `SV_UserMove` executes it IMMEDIATELY without waiting up to 50ms for `step.ticks > 0`.
    let next_time = ps_before.command_time + 8;
    client.send_client_packet(
        658,
        &[],
        Some((
            MoveDeltaMode::Delta,
            &[UserCmd {
                server_time: next_time,
                forward_move: 127,
                up_move: 127,
                ..UserCmd::default()
            }],
        )),
    );
    let _ = must_ok(runner.poll_and_step(658, 0), "immediate SV_UserMove poll");
    let ps_after_move = *must_some(
        runner.server().game().player_state(0),
        "slot 0 after immediate move",
    );
    assert_eq!(
        ps_after_move.command_time, next_time,
        "CLC_MOVE must execute immediately in SV_UserMove even when dt_ms == 0"
    );
    assert!(
        ps_after_move.velocity[2] > 200.0,
        "immediate jump cmd must launch vertically without 50ms tick delay (vz={})",
        ps_after_move.velocity[2]
    );
}

// ============================================================================
// 14. Transient Event Entities (`G_TempEntity` / `ET_EVENTS + EV_*`)
// ============================================================================

fn setup_two_player_temp_event_game(bsp: &[u8]) -> NativeGameBackend {
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(bsp, NativeGameConfig::default()),
        "backend load",
    );
    for (slot, name) in [(0, "\\name\\Gunner"), (1, "\\name\\Target")] {
        let _ = must_ok(
            game.client_connect(slot, name, ConnectTiming::FirstTime, ClientType::Human),
            "client_connect",
        );
        let _ = game.client_begin(slot);
    }
    let _ = game.client_command(0, "give all", CheatPolicy::Enabled);
    game
}

fn step_until_missile_detonates(game: &mut NativeGameBackend, start_ms: i32) -> i32 {
    for step in 1..=15 {
        let now_ms = start_ms + step * 50;
        let _ = game.run_frame(now_ms);
        if game.active_missile_count() == 0 {
            return now_ms;
        }
    }
    panic!("missile did not detonate within 15 ticks after {start_ms}ms");
}

#[test]
fn temp_events_machinegun_wall_and_flesh_impacts_and_expiry() {
    let bsp = synthetic_ffa_bsp();
    let mut game = setup_two_player_temp_event_game(&bsp);
    must_some(game.player_state_mut(0), "ps0").origin = [-100.0, 0.0, 24.0];
    must_some(game.player_state_mut(1), "ps1").origin = [0.0, 256.0, 24.0];

    let _ = game.run_frame(100);
    let ps0 = *must_some(game.player_state(0), "ps0");
    let wall_cmd = aim_cmd_toward(
        ps0.origin,
        ps0.viewheight,
        ps0.delta_angles,
        [512.0, 0.0, 50.0],
        WP_MACHINEGUN,
        BUTTON_ATTACK,
        150,
    );
    let _ = game.client_think(0, wall_cmd);

    let snap_wall = game.snapshot_entities();
    let wall_ev = must_some(
        snap_wall
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_BULLET_HIT_WALL),
        "machinegun hitting wall must emit ET_EVENTS + EV_BULLET_HIT_WALL",
    );
    assert!(
        (768..960).contains(&wall_ev.number),
        "temp event slot must be in 768..960, got {}",
        wall_ev.number
    );
    assert_eq!(wall_ev.state.number, usize_to_i32(wall_ev.number), "number");
    assert_eq!(wall_ev.state.event, EV_BULLET_HIT_WALL, "event");
    assert_eq!(wall_ev.state.pos.tr_type, TR_STATIONARY, "tr_type");
    assert_eq!(wall_ev.state.pos.tr_base, wall_ev.state.origin, "tr_base");
    assert_eq!(wall_ev.state.other_entity_num, 0, "attacker slot 0");
    assert_eq!(
        wall_ev.state.event_parm,
        dir_to_byte(Some(&[-1.0, 0.0, 0.0])),
        "wall normal byte"
    );
    assert!(
        wall_ev.state.origin[0] > 400.0,
        "wall impact must lie near +X wall, got {:?}",
        wall_ev.state.origin
    );
    let wall_slot = wall_ev.number;

    // Move player 1 directly in front of player 0 at point-blank range and fire again.
    let _ = game.run_frame(200);
    must_some(game.player_state_mut(1), "ps1").origin = [-30.0, 0.0, 24.0];
    let ps0 = *must_some(game.player_state(0), "ps0");
    let flesh_cmd = aim_cmd_toward(
        ps0.origin,
        ps0.viewheight,
        ps0.delta_angles,
        [-30.0, 0.0, 40.0],
        WP_MACHINEGUN,
        BUTTON_ATTACK,
        300,
    );
    let _ = game.client_think(0, flesh_cmd);

    let snap_flesh = game.snapshot_entities();
    let flesh_ev = must_some(
        snap_flesh
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_BULLET_HIT_FLESH),
        "machinegun hitting player must emit ET_EVENTS + EV_BULLET_HIT_FLESH",
    );
    assert_ne!(flesh_ev.number, wall_slot, "distinct rotating entity slots");
    assert_eq!(flesh_ev.state.event, EV_BULLET_HIT_FLESH, "event");
    assert_eq!(flesh_ev.state.event_parm, 1, "victim slot 1");
    assert_eq!(flesh_ev.state.other_entity_num, 0, "attacker slot 0");
    assert_eq!(flesh_ev.state.pos.tr_base, flesh_ev.state.origin, "tr_base");

    // Wall event created at t=100ms expires at t=400ms (EVENT_VALID_MSEC = 300ms).
    let _ = game.run_frame(100 + EVENT_VALID_MSEC - 50);
    assert!(
        game.snapshot_entities()
            .iter()
            .any(|e| e.number == wall_slot),
        "temp event must survive before EVENT_VALID_MSEC"
    );
    let _ = game.run_frame(100 + EVENT_VALID_MSEC);
    assert!(
        !game
            .snapshot_entities()
            .iter()
            .any(|e| e.number == wall_slot),
        "wall event must expire at EVENT_VALID_MSEC"
    );
    let _ = game.run_frame(200 + EVENT_VALID_MSEC);
    assert!(
        !game
            .snapshot_entities()
            .iter()
            .any(|e| e.state.e_type >= ET_EVENTS),
        "all temp events must expire after EVENT_VALID_MSEC"
    );
}

#[test]
fn temp_events_shotgun_and_railgun_fields_and_expiry() {
    let bsp = synthetic_ffa_bsp();
    let mut game = setup_two_player_temp_event_game(&bsp);
    must_some(game.player_state_mut(1), "ps1").origin = [0.0, 256.0, 24.0];
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0");
        ps0.origin = [-128.0, 0.0, 24.0];
        ps0.weapon = usize_to_i32(WP_SHOTGUN);
    }

    let _ = game.run_frame(100);
    let ps0 = *must_some(game.player_state(0), "ps0");
    let sg_cmd = aim_cmd_toward(
        ps0.origin,
        ps0.viewheight,
        ps0.delta_angles,
        [512.0, 0.0, 50.0],
        WP_SHOTGUN,
        BUTTON_ATTACK,
        150,
    );
    let _ = game.client_think(0, sg_cmd);

    let snap_sg = game.snapshot_entities();
    let sg_ev = must_some(
        snap_sg
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_SHOTGUN),
        "firing shotgun must emit ET_EVENTS + EV_SHOTGUN",
    );
    assert_eq!(sg_ev.state.event, EV_SHOTGUN, "event");
    assert_eq!(sg_ev.state.pos.tr_base, sg_ev.state.origin, "tr_base");
    assert_eq!(sg_ev.state.other_entity_num, 0, "attacker slot 0");
    assert!(
        (0..=255).contains(&sg_ev.state.event_parm),
        "shotgun seed must be in 0..=255, got {}",
        sg_ev.state.event_parm
    );
    for (axis, &c) in sg_ev.state.origin2.iter().enumerate() {
        assert!(
            (c - c.trunc()).abs() < 1.0e-5,
            "EV_SHOTGUN origin2[{axis}] must be integer-snapped, got {c}"
        );
    }
    let dir_len = vector_length(&sg_ev.state.origin2);
    assert!(
        (dir_len - 4096.0).abs() < 4.0,
        "EV_SHOTGUN origin2 must encode forward*4096, got {dir_len:.1}"
    );
    let sg_slot = sg_ev.number;

    // Fire Railgun at the +X wall and verify EV_RAILTRAIL.
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0");
        ps0.weapon = usize_to_i32(WP_RAILGUN);
        ps0.weapon_time = 0;
    }
    let _ = game.run_frame(200);
    let ps0 = *must_some(game.player_state(0), "ps0");
    let rail_cmd = aim_cmd_toward(
        ps0.origin,
        ps0.viewheight,
        ps0.delta_angles,
        [512.0, 0.0, 50.0],
        WP_RAILGUN,
        BUTTON_ATTACK,
        250,
    );
    let _ = game.client_think(0, rail_cmd);

    let snap_rail = game.snapshot_entities();
    let rail_ev = must_some(
        snap_rail
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_RAILTRAIL),
        "firing railgun must emit ET_EVENTS + EV_RAILTRAIL",
    );
    assert_ne!(rail_ev.number, sg_slot, "distinct entity slots");
    assert_eq!(rail_ev.state.event, EV_RAILTRAIL, "event");
    assert_eq!(rail_ev.state.client_num, 0, "shooter client_num 0");
    assert_eq!(rail_ev.state.weapon, usize_to_i32(WP_RAILGUN), "weapon");
    assert_eq!(rail_ev.state.pos.tr_base, rail_ev.state.origin, "tr_base");
    assert_eq!(
        rail_ev.state.event_parm,
        dir_to_byte(Some(&[-1.0, 0.0, 0.0])),
        "rail wall normal byte"
    );
    assert!(
        rail_ev.state.origin[0] > 400.0 && rail_ev.state.origin2[0] < -100.0,
        "EV_RAILTRAIL must span muzzle {:?} -> wall {:?}",
        rail_ev.state.origin2,
        rail_ev.state.origin
    );

    let _ = game.run_frame(200 + EVENT_VALID_MSEC);
    assert!(
        !game
            .snapshot_entities()
            .iter()
            .any(|e| e.state.e_type >= ET_EVENTS),
        "shotgun and railgun temp events must expire after EVENT_VALID_MSEC"
    );
}

fn fire_aimed_shot(
    game: &mut NativeGameBackend,
    slot: usize,
    target: [f32; 3],
    weapon: usize,
    server_time: i32,
) {
    let ps = *must_some(game.player_state(slot), "shooter ps");
    let cmd = aim_cmd_toward(
        ps.origin,
        ps.viewheight,
        ps.delta_angles,
        target,
        weapon,
        BUTTON_ATTACK,
        server_time,
    );
    let _ = game.client_think(slot, cmd);
}

#[test]
fn temp_events_rocket_hit_and_miss_and_expiry() {
    let bsp = synthetic_ffa_bsp();
    let mut game = setup_two_player_temp_event_game(&bsp);
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0");
        ps0.origin = [-160.0, 0.0, 24.0];
        ps0.weapon = usize_to_i32(WP_ROCKET_LAUNCHER);
    }
    must_some(game.player_state_mut(1), "ps1").origin = [80.0, 0.0, 24.0];

    let _ = game.run_frame(50);
    fire_aimed_shot(&mut game, 0, [80.0, 0.0, 32.0], WP_ROCKET_LAUNCHER, 100);

    let rocket_ent = must_some(
        game.snapshot_entities()
            .into_iter()
            .find(|e| e.state.e_type == ET_MISSILE),
        "in-flight rocket must appear in snapshot_entities",
    );
    assert_eq!(
        rocket_ent.state.weapon,
        usize_to_i32(WP_ROCKET_LAUNCHER),
        "weapon"
    );
    assert_eq!(rocket_ent.state.pos.tr_type, TR_LINEAR, "TR_LINEAR");
    assert!(
        (vector_length(&rocket_ent.state.pos.tr_delta) - 900.0).abs() < 4.0,
        "rocket speed must be ~900 u/s"
    );

    let hit_time_ms = step_until_missile_detonates(&mut game, 50);
    let hit_snap = game.snapshot_entities();
    let hit_ev = must_some(
        hit_snap
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_MISSILE_HIT),
        "rocket hitting player must emit ET_EVENTS + EV_MISSILE_HIT",
    );
    assert_eq!(hit_ev.state.event, EV_MISSILE_HIT, "event");
    assert_eq!(
        hit_ev.state.weapon,
        usize_to_i32(WP_ROCKET_LAUNCHER),
        "weapon"
    );
    assert_eq!(hit_ev.state.other_entity_num, 1, "victim slot 1");
    assert_eq!(hit_ev.state.pos.tr_base, hit_ev.state.origin, "tr_base");

    let after_hit_expiry = hit_time_ms + EVENT_VALID_MSEC;
    let _ = game.run_frame(after_hit_expiry);
    assert!(
        !game
            .snapshot_entities()
            .iter()
            .any(|e| e.state.e_type == ET_EVENTS + EV_MISSILE_HIT),
        "EV_MISSILE_HIT must expire after EVENT_VALID_MSEC"
    );

    // Fire a second rocket straight into the +X wall -> EV_MISSILE_MISS.
    {
        let ps0 = must_some(game.player_state_mut(0), "ps0");
        ps0.origin = [260.0, 0.0, 24.0];
        ps0.weapon_time = 0;
    }
    fire_aimed_shot(
        &mut game,
        0,
        [512.0, 0.0, 50.0],
        WP_ROCKET_LAUNCHER,
        after_hit_expiry + 50,
    );

    let miss_time_ms = step_until_missile_detonates(&mut game, after_hit_expiry);
    let miss_snap = game.snapshot_entities();
    let miss_ev = must_some(
        miss_snap
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_MISSILE_MISS),
        "rocket hitting world wall must emit ET_EVENTS + EV_MISSILE_MISS",
    );
    assert_eq!(miss_ev.state.event, EV_MISSILE_MISS, "event");
    assert_eq!(
        miss_ev.state.weapon,
        usize_to_i32(WP_ROCKET_LAUNCHER),
        "weapon"
    );
    assert_eq!(
        miss_ev.state.event_parm,
        dir_to_byte(Some(&[-1.0, 0.0, 0.0])),
        "wall normal byte"
    );

    let _ = game.run_frame(miss_time_ms + EVENT_VALID_MSEC);
    assert!(
        !game
            .snapshot_entities()
            .iter()
            .any(|e| e.state.e_type >= ET_EVENTS),
        "EV_MISSILE_MISS must expire after EVENT_VALID_MSEC"
    );
}

#[test]
fn temp_events_teleporter_out_and_in_flashes() {
    let ents = concat!(
        "{\n\"classname\" \"worldspawn\"\n\"message\" \"Teleport Arena\"\n}\n",
        "{\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"-160 0 24\"\n\"angle\" \"0\"\n\"spawnflags\" \"1\"\n}\n",
        "{\n\"classname\" \"trigger_teleport\"\n\"model\" \"*1\"\n\"target\" \"tp_dest\"\n}\n",
        "{\n\"classname\" \"misc_teleporter_dest\"\n\"targetname\" \"tp_dest\"\n\"origin\" \"-240 240 32\"\n\"angle\" \"90\"\n}\n",
    );
    let bsp = build_synthetic_arena_bsp(ents, &[([120.0, 180.0, 0.0], [184.0, 244.0, 96.0])]);
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp, NativeGameConfig::default()),
        "backend load",
    );
    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Jumper",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect 0",
    );
    let _ = game.client_begin(0);

    let _ = game.run_frame(100);
    let tp_src = [152.0, 212.0, 24.0];
    must_some(game.player_state_mut(0), "ps0").origin = tp_src;
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: 150,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );

    let tp_snap = game.snapshot_entities();
    let tp_out = must_some(
        tp_snap
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_PLAYER_TELEPORT_OUT),
        "teleporter must emit ET_EVENTS + EV_PLAYER_TELEPORT_OUT",
    );
    let tp_in = must_some(
        tp_snap
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_PLAYER_TELEPORT_IN),
        "teleporter must emit ET_EVENTS + EV_PLAYER_TELEPORT_IN",
    );
    assert_ne!(tp_out.number, tp_in.number, "distinct entity slots");
    assert_eq!(tp_out.state.client_num, 0, "teleport out client_num");
    assert_eq!(tp_in.state.client_num, 0, "teleport in client_num");
    assert!(
        (tp_out.state.origin[0] - tp_src[0]).abs() < 32.0
            && (tp_out.state.origin[1] - tp_src[1]).abs() < 32.0,
        "EV_PLAYER_TELEPORT_OUT must occur near source {tp_src:?}, got {:?}",
        tp_out.state.origin
    );
    assert!(
        (tp_in.state.origin[0] - (-240.0)).abs() < 4.0
            && (tp_in.state.origin[1] - 240.0).abs() < 4.0,
        "EV_PLAYER_TELEPORT_IN must occur at destination, got {:?}",
        tp_in.state.origin
    );

    let _ = game.run_frame(100 + EVENT_VALID_MSEC);
    assert!(
        !game
            .snapshot_entities()
            .iter()
            .any(|e| e.state.e_type >= ET_EVENTS),
        "teleport temp events must expire after EVENT_VALID_MSEC"
    );
}

fn vec3_approx_eq(a: [f32; 3], b: [f32; 3]) -> bool {
    (a[0] - b[0]).abs() < 1.0e-3 && (a[1] - b[1]).abs() < 1.0e-3 && (a[2] - b[2]).abs() < 1.0e-3
}

fn synthetic_mover_portal_bsp() -> Vec<u8> {
    let ents = concat!(
        "{\n\"classname\" \"worldspawn\"\n\"message\" \"Mover & Portal Arena\"\n}\n",
        "{\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"0 0 24\"\n\"angle\" \"0\"\n\"spawnflags\" \"1\"\n}\n",
        "{\n\"classname\" \"info_player_deathmatch\"\n\"origin\" \"160 0 24\"\n\"angle\" \"180\"\n}\n",
        "{\n\"classname\" \"func_door\"\n\"model\" \"*1\"\n\"angle\" \"90\"\n\"speed\" \"200\"\n\"wait\" \"1\"\n\"lip\" \"8\"\n}\n",
        "{\n\"classname\" \"func_plat\"\n\"model\" \"*2\"\n\"height\" \"64\"\n\"speed\" \"200\"\n}\n",
        "{\n\"classname\" \"func_bobbing\"\n\"model\" \"*3\"\n\"origin\" \"200 100 64\"\n\"height\" \"32\"\n\"speed\" \"4\"\n}\n",
        "{\n\"classname\" \"func_rotating\"\n\"model\" \"*4\"\n\"origin\" \"-200 100 64\"\n\"speed\" \"90\"\n}\n",
        "{\n\"classname\" \"misc_portal_surface\"\n\"origin\" \"-120 -120 48\"\n}\n",
        "{\n\"classname\" \"misc_portal_surface\"\n\"origin\" \"120 -120 48\"\n\"target\" \"cam1\"\n}\n",
        "{\n\"classname\" \"misc_portal_camera\"\n\"targetname\" \"cam1\"\n\"origin\" \"0 200 96\"\n\"target\" \"cam1_aim\"\n\"roll\" \"180\"\n\"spawnflags\" \"1\"\n}\n",
        "{\n\"classname\" \"target_position\"\n\"targetname\" \"cam1_aim\"\n\"origin\" \"0 0 64\"\n}\n",
    );
    let inline_models = [
        ([-32.0, -32.0, 0.0], [32.0, 32.0, 96.0]),
        ([240.0, -32.0, 0.0], [304.0, 32.0, 64.0]),
        ([-16.0, -16.0, -16.0], [16.0, 16.0, 16.0]),
        ([-24.0, -24.0, -24.0], [24.0, 24.0, 24.0]),
    ];
    build_synthetic_arena_bsp(ents, &inline_models)
}

#[test]
fn synthetic_bsp_exports_movers_and_portals() {
    let bsp = synthetic_mover_portal_bsp();
    let cfg = NativeGameConfig {
        map_name: "mover_portal_test".to_owned(),
        max_clients: 4,
        ..NativeGameConfig::default()
    };
    let game = must_ok(NativeGameBackend::from_bsp_bytes(&bsp, cfg.clone()), "load");

    assert_eq!(game.mover_count(), 4, "must load all 4 func_* movers");
    assert_eq!(game.portal_count(), 2, "must load mirror + remote portal");

    let snap = game.snapshot_entities();
    let movers: Vec<_> = snap.iter().filter(|e| e.state.e_type == ET_MOVER).collect();
    assert_eq!(
        movers.len(),
        4,
        "snapshot_entities must export all 4 ET_MOVERs"
    );
    for (idx, m) in movers.iter().enumerate() {
        assert_eq!(
            m.state.solid, SOLID_BMODEL,
            "mover {idx} must set solid = SOLID_BMODEL"
        );
        let expected_model = i32::try_from(idx + 1).unwrap_or(1);
        assert_eq!(
            m.state.modelindex, expected_model,
            "mover {idx} must set inline modelindex *{expected_model}"
        );
    }

    let portals: Vec<_> = snap
        .iter()
        .filter(|e| e.state.e_type == ET_PORTAL)
        .collect();
    assert_eq!(
        portals.len(),
        2,
        "snapshot_entities must export both ET_PORTALs"
    );
    for p in &portals {
        assert_ne!(
            p.sv_flags & SVF_PORTAL,
            0,
            "ET_PORTAL must carry SVF_PORTAL flag"
        );
        assert!(
            vec3_approx_eq(p.state.pos.tr_base, p.state.origin),
            "ET_PORTAL must mirror origin into pos.tr_base for CG_Portal lerpOrigin"
        );
    }
    let mirror = must_some(
        portals
            .iter()
            .find(|p| vec3_approx_eq(p.state.origin, p.state.origin2)),
        "mirror portal must have origin2 == origin",
    );
    assert!(
        vec3_approx_eq(mirror.state.origin, [-120.0, -120.0, 48.0]),
        "mirror portal origin mismatch"
    );
    let remote = must_some(
        portals
            .iter()
            .find(|p| !vec3_approx_eq(p.state.origin, p.state.origin2)),
        "remote portal must link to misc_portal_camera",
    );
    assert!(
        vec3_approx_eq(remote.state.origin, [120.0, -120.0, 48.0]),
        "remote portal origin mismatch"
    );
    assert!(
        vec3_approx_eq(remote.state.origin2, [0.0, 200.0, 96.0]),
        "remote portal camera origin mismatch"
    );
    assert_eq!(remote.state.client_num, 128, "roll=180 encodes as 128");
    assert_eq!(remote.state.frame, 25, "spawnflags=1 slowrotate -> 25");
    assert_eq!(remote.state.powerups, 1, "sway enabled -> powerups=1");

    let mut server = must_ok(
        spawn_native_local_server("mover_portal_test", &bsp, LocalServerConfig::default(), cfg),
        "spawn server",
    );
    let _ = server.run_frame(50);
    assert_eq!(
        server
            .baselines()
            .iter()
            .filter(|e| e.e_type == ET_MOVER && e.solid == SOLID_BMODEL && e.modelindex > 0)
            .count(),
        4,
        "NativeLocalServer baselines must preserve SOLID_BMODEL for all 4 movers"
    );
}

#[test]
fn synthetic_bsp_door_motion_and_pers_hits() {
    let bsp = synthetic_mover_portal_bsp();
    let cfg = NativeGameConfig {
        map_name: "mover_portal_test".to_owned(),
        max_clients: 4,
        ..NativeGameConfig::default()
    };
    let mut game = must_ok(NativeGameBackend::from_bsp_bytes(&bsp, cfg), "load");

    let _ = must_ok(
        game.client_connect(
            0,
            r"\name\DoorTester\model\sarge",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect p0",
    );
    let _ = game.client_begin(0);
    let _ = game.run_frame(50);
    assert_eq!(
        game.movers()[0].mover_state,
        MoverState::OneToTwo,
        "player inside door trigger must open func_door (Pos1 -> OneToTwo)"
    );
    let _ = game.run_frame(400);
    assert_eq!(
        game.movers()[0].mover_state,
        MoverState::Pos2,
        "func_door must reach Pos2 after travel duration"
    );
    assert!(
        game.movers()[0].current_origin[1] > 10.0,
        "opened door must move along +Y (angle 90), got {:?}",
        game.movers()[0].current_origin
    );

    let _ = must_ok(
        game.client_connect(
            1,
            r"\name\TargetDummy\model\visor",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect p1",
    );
    let _ = game.client_begin(1);
    let p0 = *must_some(game.player_state(0), "p0 ps");
    let p1 = *must_some(game.player_state(1), "p1 ps");
    let before_hits = p0.persistant[PERS_HITS];
    for step in 1..=6 {
        let t = 400 + step * 50;
        let cmd = aim_cmd_toward(
            p0.origin,
            p0.viewheight,
            p0.delta_angles,
            [p1.origin[0], p1.origin[1], p1.origin[2] + 16.0],
            WP_MACHINEGUN,
            BUTTON_ATTACK,
            t,
        );
        let _ = game.client_think(0, cmd);
        let _ = game.run_frame(t);
    }
    let after_hits = must_some(game.player_state(0), "p0 ps after hit").persistant[PERS_HITS];
    assert!(
        after_hits > before_hits,
        "dealing weapon damage must increment attacker PERS_HITS ({before_hits} -> {after_hits})"
    );
}

#[test]
fn real_bsp_q3dm0_exports_movers_and_portals() {
    let Some(bsp_dm0) = load_real_bsp("q3dm0") else {
        return;
    };
    let cfg = NativeGameConfig {
        map_name: "q3dm0".to_owned(),
        max_clients: 8,
        ..NativeGameConfig::default()
    };
    let game = must_ok(
        NativeGameBackend::from_bsp_bytes(&bsp_dm0, cfg.clone()),
        "load q3dm0",
    );
    let max_model = i32::try_from(game.clip_map().models.len()).unwrap_or(1);
    let snap = game.snapshot_entities();

    let movers: Vec<_> = snap.iter().filter(|e| e.state.e_type == ET_MOVER).collect();
    assert!(
        movers.len() >= 4,
        "q3dm0 must export at least 4 inline brush movers (2 func_door + 2 func_rotating), got {}",
        movers.len()
    );
    for m in &movers {
        assert_eq!(
            m.state.solid, SOLID_BMODEL,
            "q3dm0 ET_MOVER {} must have SOLID_BMODEL",
            m.number
        );
        assert!(
            m.state.modelindex > 0 && m.state.modelindex < max_model,
            "q3dm0 ET_MOVER {} must have valid inline modelindex in 1..{max_model}, got {}",
            m.number,
            m.state.modelindex
        );
    }

    let portals: Vec<_> = snap
        .iter()
        .filter(|e| e.state.e_type == ET_PORTAL)
        .collect();
    assert_eq!(
        portals.len(),
        2,
        "q3dm0 must export both mirror and remote camera ET_PORTAL entities"
    );
    assert!(
        portals
            .iter()
            .any(|p| vec3_approx_eq(p.state.origin, p.state.origin2)),
        "q3dm0 must include its mirror ET_PORTAL"
    );
    assert!(
        portals
            .iter()
            .any(|p| !vec3_approx_eq(p.state.origin, p.state.origin2) && p.state.client_num == 128),
        "q3dm0 must include its remote camera ET_PORTAL with roll=180 (client_num=128)"
    );

    let mut server = must_ok(
        spawn_native_local_server("q3dm0", &bsp_dm0, LocalServerConfig::default(), cfg),
        "spawn q3dm0 server",
    );
    let _ = server.run_frame(50);
    let bmodel_count = server
        .baselines()
        .iter()
        .filter(|e| e.e_type == ET_MOVER && e.solid == SOLID_BMODEL && e.modelindex > 0)
        .count();
    assert_eq!(
        bmodel_count,
        movers.len(),
        "NativeLocalServer baselines must preserve SOLID_BMODEL for every q3dm0 mover"
    );
    let baseline_portals = server
        .baselines()
        .iter()
        .filter(|e| e.e_type == ET_PORTAL)
        .count();
    assert_eq!(
        baseline_portals, 2,
        "NativeLocalServer baselines must include both q3dm0 ET_PORTAL entities"
    );
}

#[test]
fn real_bsp_q3dm7_and_q3dm6_mover_and_portal_export() {
    if let Some(bsp_dm7) = load_real_bsp("q3dm7") {
        let cfg = NativeGameConfig {
            map_name: "q3dm7".to_owned(),
            max_clients: 8,
            ..NativeGameConfig::default()
        };
        let game = must_ok(
            NativeGameBackend::from_bsp_bytes(&bsp_dm7, cfg),
            "load q3dm7",
        );
        let max_model = i32::try_from(game.clip_map().models.len()).unwrap_or(1);
        let snap = game.snapshot_entities();

        let movers: Vec<_> = snap.iter().filter(|e| e.state.e_type == ET_MOVER).collect();
        assert!(
            movers.len() >= 3,
            "q3dm7 must export its func_door and func_button ET_MOVERs, got {}",
            movers.len()
        );
        for m in &movers {
            assert_eq!(m.state.solid, SOLID_BMODEL, "q3dm7 mover SOLID_BMODEL");
            assert!(
                m.state.modelindex > 0 && m.state.modelindex < max_model,
                "q3dm7 mover modelindex in 1..{max_model}, got {}",
                m.state.modelindex
            );
        }

        let portals: Vec<_> = snap
            .iter()
            .filter(|e| e.state.e_type == ET_PORTAL)
            .collect();
        assert_eq!(
            portals.len(),
            1,
            "q3dm7 must export its remote camera ET_PORTAL"
        );
        assert!(
            !vec3_approx_eq(portals[0].state.origin, portals[0].state.origin2),
            "q3dm7 portal must point to its remote misc_portal_camera"
        );
    }

    if let Some(bsp_dm6) = load_real_bsp("q3dm6") {
        let cfg = NativeGameConfig {
            map_name: "q3dm6".to_owned(),
            max_clients: 8,
            ..NativeGameConfig::default()
        };
        let game = must_ok(
            NativeGameBackend::from_bsp_bytes(&bsp_dm6, cfg),
            "load q3dm6",
        );
        assert_eq!(
            game.jump_pad_count(),
            3,
            "q3dm6 must retain its 3 trigger_push jump pads"
        );
        let dm6_movers = game
            .snapshot_entities()
            .into_iter()
            .filter(|e| e.state.e_type == ET_MOVER)
            .count();
        assert_eq!(
            dm6_movers, 0,
            "q3dm6 has no func_* movers (only trigger_push), so ET_MOVER count must be 0"
        );
    }
}

#[test]
fn overkill_damage_below_gib_health_emits_ev_gib_player_and_hides_corpse() {
    use ioq3_game::bg_public::{ET_INVISIBLE, EV_GIB_PLAYER, GIB_HEALTH, PW_QUAD};

    let mut game = NativeGameBackend::from_clip_map(
        ioq3_qcommon::cm_load::ClipMap::default(),
        NativeGameConfig::default(),
    );
    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Shooter\\team\\free",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect shooter",
    );
    let _ = game.client_begin(0);
    let _ = must_ok(
        game.client_connect(
            1,
            "\\name\\Target\\team\\free",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect target",
    );
    let _ = game.client_begin(1);
    let _ = game.client_command(0, "give all", CheatPolicy::Enabled);

    // Place Shooter at origin looking +X directly at Target (Quad railgun = 300 dmg -> <= -40 HP).
    let _ = game.client_command(0, "setviewpos 0 0 24 0", CheatPolicy::Enabled);
    let _ = game.client_command(1, "setviewpos 160 0 24 180", CheatPolicy::Enabled);
    if let Some(ps0) = game.player_state_mut(0) {
        ps0.weapon = usize_to_i32(WP_RAILGUN);
        ps0.powerups[PW_QUAD] = 30_000;
    }
    let _ = game.run_frame(100);

    let fire_cmd = UserCmd {
        server_time: 150,
        buttons: BUTTON_ATTACK,
        weapon: u8::try_from(WP_RAILGUN).unwrap_or(0),
        ..UserCmd::default()
    };
    let _ = game.client_think(0, fire_cmd);
    let _ = game.run_frame(150);

    let victim_ps = must_some(game.player_state(1), "victim ps");
    assert!(
        victim_ps.stats[STAT_HEALTH] <= GIB_HEALTH,
        "Quad railgun hit must reduce victim health <= GIB_HEALTH ({GIB_HEALTH}), got {}",
        victim_ps.stats[STAT_HEALTH]
    );

    let snap = game.snapshot_entities();
    let gib_events: Vec<_> = snap
        .iter()
        .filter(|e| e.state.e_type == ET_EVENTS + EV_GIB_PLAYER)
        .collect();
    assert_eq!(
        gib_events.len(),
        1,
        "overkill <= GIB_HEALTH must emit exactly one ET_EVENTS + EV_GIB_PLAYER temp event"
    );
    assert_eq!(gib_events[0].state.client_num, 1);

    let victim_ent = must_some(
        snap.iter().find(|e| e.number == 1),
        "victim entity in snapshot",
    );
    assert_eq!(
        victim_ent.state.e_type, ET_INVISIBLE,
        "gibbed player entity must become ET_INVISIBLE until respawn"
    );
    assert_eq!(victim_ent.contents, 0, "gibbed player has 0 contents");

    // After authentic respawn delay + attack press, victim respawns intact as ET_PLAYER.
    let _ = game.run_frame(2_000);
    let _ = game.client_think(
        1,
        UserCmd {
            server_time: 2_050,
            buttons: BUTTON_ATTACK,
            ..UserCmd::default()
        },
    );
    let _ = game.run_frame(2_050);
    let respawned = must_some(
        game.snapshot_entities().into_iter().find(|e| e.number == 1),
        "respawned victim",
    );
    assert_eq!(
        respawned.state.e_type, ET_PLAYER,
        "respawned player must return to ET_PLAYER"
    );
}

#[test]
fn overstacked_health_and_armor_decay_one_per_second_to_max_health_and_regen_ticks_up() {
    use ioq3_game::bg_public::PW_REGEN;

    let mut game = NativeGameBackend::from_clip_map(
        ioq3_qcommon::cm_load::ClipMap::default(),
        NativeGameConfig::default(),
    );
    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Stacker\\team\\free",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect stacker",
    );
    let _ = game.client_begin(0);
    if let Some(ps) = game.player_state_mut(0) {
        ps.stats[STAT_HEALTH] = 190;
        ps.stats[STAT_ARMOR] = 200;
    }

    // Step 10 seconds at 20 Hz (50ms ticks): both health and armor decay by 1/sec.
    let mut t = 0_i32;
    for _ in 0..200 {
        t += 50;
        let _ = game.run_frame(t);
    }
    let ps_10s = must_some(game.player_state(0), "ps at 10s");
    assert_eq!(
        ps_10s.stats[STAT_HEALTH], 180,
        "190 HP must decay by 1/sec to 180 HP after 10s"
    );
    assert_eq!(
        ps_10s.stats[STAT_ARMOR], 190,
        "200 armor must decay by 1/sec to 190 armor after 10s"
    );

    // Step another 100 seconds: both clamp cleanly at STAT_MAX_HEALTH (100) and never go below.
    for _ in 0..2000 {
        t += 50;
        let _ = game.run_frame(t);
    }
    let ps_floor = must_some(game.player_state(0), "ps at 110s");
    assert_eq!(
        ps_floor.stats[STAT_HEALTH], 100,
        "health decay stops at 100"
    );
    assert_eq!(ps_floor.stats[STAT_ARMOR], 100, "armor decay stops at 100");

    // With PW_REGEN active, health ticks UP (+15 below 100, +5 above 100) while armor > 100 still decays.
    if let Some(ps) = game.player_state_mut(0) {
        ps.stats[STAT_HEALTH] = 80;
        ps.stats[STAT_ARMOR] = 120;
        ps.powerups[PW_REGEN] = t + 30_000;
    }
    for _ in 0..40 {
        t += 50;
        let _ = game.run_frame(t);
    }
    let ps_regen = must_some(game.player_state(0), "ps after 2s regen");
    assert_eq!(
        ps_regen.stats[STAT_HEALTH], 110,
        "PW_REGEN must heal 80 -> 95 -> 110 (capped at 1.1 * max_health) over 2s"
    );
    assert_eq!(
        ps_regen.stats[STAT_ARMOR], 118,
        "armor above 100 still decays by 1/sec even while PW_REGEN is active"
    );
}

#[test]
fn quad_pickup_emits_broadcast_ev_global_item_pickup() {
    use ioq3_game::bg_public::EV_GLOBAL_ITEM_PICKUP;
    use ioq3_server::sv_snapshot::SVF_BROADCAST;

    // 1. Picking up `item_quad` must emit a broadcast `EV_GLOBAL_ITEM_PICKUP` temp entity
    //    so all clients hear `sound/items/quaddamage.wav` globally.
    let quad_clip = ioq3_qcommon::cm_load::ClipMap {
        entity_string: concat!(
            "{ \"classname\" \"worldspawn\" }\n",
            "{ \"classname\" \"info_player_deathmatch\" \"origin\" \"0 0 24\" }\n",
            "{ \"classname\" \"item_quad\" \"origin\" \"0 0 24\" }\n",
        )
        .to_owned(),
        ..ioq3_qcommon::cm_load::ClipMap::default()
    };
    let mut quad_game = NativeGameBackend::from_clip_map(quad_clip, NativeGameConfig::default());
    let _ = must_ok(
        quad_game.client_connect(
            0,
            "\\name\\QuadPicker\\team\\free",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect quad picker",
    );
    let _ = quad_game.client_begin(0);
    // Powerups authentically delay initial spawn by 45..60s (`FinishSpawningItem`).
    let _ = quad_game.run_frame(65_000);
    let _ = quad_game.client_think(
        0,
        UserCmd {
            server_time: 65_050,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );
    let _ = quad_game.run_frame(65_050);

    let quad_snap = quad_game.snapshot_entities();
    let global_pickups: Vec<_> = quad_snap
        .iter()
        .filter(|e| e.state.e_type == ET_EVENTS + EV_GLOBAL_ITEM_PICKUP)
        .collect();
    assert_eq!(
        global_pickups.len(),
        1,
        "picking up item_quad must emit exactly one EV_GLOBAL_ITEM_PICKUP temp entity"
    );
    assert_eq!(
        global_pickups[0].sv_flags & SVF_BROADCAST,
        SVF_BROADCAST,
        "item_quad EV_GLOBAL_ITEM_PICKUP must be SVF_BROADCAST"
    );
    assert_eq!(
        global_pickups[0].state.event_parm, 28,
        "item_quad EV_GLOBAL_ITEM_PICKUP event_parm must be bg_itemlist index 28"
    );
    assert_eq!(global_pickups[0].state.client_num, 0);
}

#[test]
fn mg_kill_animates_death_and_quad_shotgun_gibs_across_pellets() {
    use ioq3_game::bg_public::{
        ANIM_TOGGLEBIT, ET_INVISIBLE, EV_DEATH1, EV_DEATH2, EV_DEATH3, EV_GIB_PLAYER, GIB_HEALTH,
        PM_DEAD, PW_QUAD, STAT_WEAPONS, WP_SHOTGUN,
    };

    // Non-gib kill must set authentic BOTH_DEATH1/2/3 animation + EV_DEATH1/2/3 (never
    // freezing in standing pose), and a point-blank Quad Shotgun blast must gib the target
    // across its pellets even after health crosses 0.
    let mut combat = NativeGameBackend::from_clip_map(
        ioq3_qcommon::cm_load::ClipMap::default(),
        NativeGameConfig::default(),
    );
    for (slot, name) in [(0, "Attacker"), (1, "MgVictim"), (2, "QuadVictim")] {
        let _ = must_ok(
            combat.client_connect(
                slot,
                &format!("\\name\\{name}\\team\\free"),
                ConnectTiming::FirstTime,
                ClientType::Human,
            ),
            "connect combatant",
        );
        let _ = combat.client_begin(slot);
    }
    if let Some(ps) = combat.player_state_mut(0) {
        ps.origin = [0.0, 0.0, 24.0];
        ps.viewangles = [0.0, 0.0, 0.0];
        ps.weapon = i32::try_from(WP_MACHINEGUN).unwrap_or(2);
        ps.ammo[WP_MACHINEGUN] = 100;
        ps.ammo[WP_SHOTGUN] = 20;
        ps.stats[STAT_WEAPONS] |= 1_i32 << WP_SHOTGUN;
    }
    if let Some(ps) = combat.player_state_mut(1) {
        ps.origin = [80.0, 0.0, 24.0];
        ps.stats[STAT_HEALTH] = 5;
        ps.stats[STAT_ARMOR] = 0;
    }
    if let Some(ps) = combat.player_state_mut(2) {
        ps.origin = [-400.0, 0.0, 24.0];
        ps.stats[STAT_HEALTH] = 100;
        ps.stats[STAT_ARMOR] = 0;
    }

    let _ = combat.run_frame(50);
    let _ = combat.client_think(
        0,
        UserCmd {
            server_time: 100,
            buttons: BUTTON_ATTACK,
            weapon: u8::try_from(WP_MACHINEGUN).unwrap_or(2),
            ..UserCmd::default()
        },
    );
    let _ = combat.run_frame(100);

    let mg_victim = must_some(combat.player_state(1), "mg victim ps");
    assert_eq!(mg_victim.pm_type, PM_DEAD);
    let death_anim = mg_victim.legs_anim & !ANIM_TOGGLEBIT;
    assert!(matches!(death_anim, 0 | 2 | 4));
    assert_eq!(mg_victim.torso_anim & !ANIM_TOGGLEBIT, death_anim);
    assert!(
        mg_victim
            .events
            .iter()
            .any(|&ev| matches!(ev & !0x300, EV_DEATH1 | EV_DEATH2 | EV_DEATH3))
    );

    // Now arm attacker with Quad Damage + Shotgun facing slot 2 (100 HP) at point blank (+X).
    if let Some(ps) = combat.player_state_mut(0) {
        ps.origin = [0.0, 0.0, 24.0];
        ps.velocity = [0.0; 3];
        ps.viewangles = [0.0, 0.0, 0.0];
        ps.weapon = i32::try_from(WP_SHOTGUN).unwrap_or(3);
        ps.weaponstate = 0; // WEAPON_READY
        ps.weapon_time = 0;
        ps.powerups[PW_QUAD] = 30_000;
    }
    if let Some(ps) = combat.player_state_mut(2) {
        ps.origin = [64.0, 0.0, 24.0];
        ps.velocity = [0.0; 3];
    }
    let _ = combat.client_think(
        0,
        UserCmd {
            server_time: 200,
            buttons: BUTTON_ATTACK,
            weapon: u8::try_from(WP_SHOTGUN).unwrap_or(3),
            ..UserCmd::default()
        },
    );
    let _ = combat.run_frame(200);

    let quad_victim = must_some(combat.player_state(2), "quad victim ps");
    assert!(
        quad_victim.stats[STAT_HEALTH] <= GIB_HEALTH,
        "Quad Shotgun must apply pellets past 0 HP to <= -40, got {}",
        quad_victim.stats[STAT_HEALTH]
    );
    let snap = combat.snapshot_entities();
    assert!(
        snap.iter()
            .any(|e| e.state.e_type == ET_EVENTS + EV_GIB_PLAYER && e.state.client_num == 2)
    );
    let gibbed_ent = must_some(snap.iter().find(|e| e.number == 2), "victim 2 entity");
    assert_eq!(gibbed_ent.state.e_type, ET_INVISIBLE);
}

#[test]
fn native_server_initializes_sv_voip_and_advertises_opus_protocol() {
    use ioq3_server::sv_main::format_oob_packet;
    use ioq3_server::sv_voip::{ServerVoip, VoipMode};

    let bsp = synthetic_ffa_bsp();
    let mut server = must_ok(
        spawn_native_local_server(
            "voip_arena",
            &bsp,
            LocalServerConfig::default(),
            NativeGameConfig::default(),
        ),
        "spawn native server with default sv_voip enabled",
    );

    assert!(
        server.voip().is_some_and(ServerVoip::is_enabled),
        "NativeLocalServer must initialize ServerVoip when sv_voip != 0"
    );

    let sysinfo = must_some(server.configstrings().get(CS_SYSTEMINFO), "CS_SYSTEMINFO");
    assert!(
        sysinfo.contains("\\sv_voipProtocol\\opus"),
        "CS_SYSTEMINFO must advertise sv_voipProtocol opus, got: {sysinfo}"
    );

    let client_addr = NetAdr::loopback();
    let reply = server.handle_packet(client_addr, &format_oob_packet("getinfo voip_chk"), 100);
    assert_eq!(reply.len(), 1, "getinfo must return 1 infoResponse");
    let body = String::from_utf8_lossy(&reply[0].payload[4..]);
    assert!(
        body.contains("\\voip\\opus"),
        "infoResponse must advertise \\voip\\opus when sv_voip != 0, got: {body}"
    );

    // Disabling sv_voip clears ServerVoip and removes \\voip\\opus from infoResponse.
    server.set_voip_mode(VoipMode::Disabled);
    assert!(
        server.voip().is_none(),
        "set_voip_mode(Disabled) must tear down ServerVoip"
    );
    let reply2 = server.handle_packet(client_addr, &format_oob_packet("getinfo voip_off"), 200);
    assert_eq!(reply2.len(), 1, "getinfo must return 1 infoResponse");
    let body2 = String::from_utf8_lossy(&reply2[0].payload[4..]);
    assert!(
        !body2.contains("\\voip\\opus"),
        "infoResponse must omit \\voip\\opus when sv_voip == 0, got: {body2}"
    );
}

// ============================================================================
// 20. EV_OBITUARY Broadcasts, Same-Tick PERS_RANK, and Authentic ServerBotChat
// ============================================================================

fn open_real_pakset_arc() -> Option<std::sync::Arc<PakSet>> {
    if let Ok(dir) = ioq3_qcommon::pak::discover_game_basedir(None)
        && let Ok(paks) = PakSet::open(&dir)
    {
        return Some(std::sync::Arc::new(paks));
    }
    open_stock_paks_for_server().map(std::sync::Arc::new)
}

#[test]
fn ev_obituary_emitted_with_broadcast_and_same_tick_rank_on_weapon_kill() {
    use ioq3_game::bg_public::{EV_OBITUARY, MOD_RAILGUN, PERS_RANK, RANK_TIED_FLAG};
    use ioq3_server::sv_snapshot::SVF_BROADCAST;

    let bsp = synthetic_ffa_bsp();
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(
            &bsp,
            NativeGameConfig {
                map_name: "obit_arena".to_owned(),
                gametype: GT_FFA,
                frag_limit: 10,
                ..NativeGameConfig::default()
            },
        ),
        "load synthetic arena for obituary test",
    );

    for (slot, name) in [(0_usize, "Ranger"), (1_usize, "Orbb")] {
        let info = format!("\\name\\{name}\\model\\sarge");
        let _ = must_ok(
            game.client_connect(slot, &info, ConnectTiming::FirstTime, ClientType::Human),
            "connect player",
        );
        let _ = game.client_begin(slot);
    }

    let p0_init = must_some(game.player_state(0), "p0 initial ps");
    assert_eq!(
        p0_init.persistant[PERS_RANK], RANK_TIED_FLAG,
        "both players at 0 frags must start tied for 1st"
    );

    if let Some(ps) = game.player_state_mut(0) {
        ps.origin = [-128.0, 0.0, 24.0];
        ps.velocity = [0.0; 3];
        ps.viewangles = [0.0, 0.0, 0.0];
        ps.stats[STAT_WEAPONS] |= 1 << WP_RAILGUN;
        ps.weapon = usize_to_i32(WP_RAILGUN);
        ps.ammo[WP_RAILGUN] = 10;
        ps.weaponstate = 0;
        ps.weapon_time = 0;
    }
    if let Some(ps) = game.player_state_mut(1) {
        ps.origin = [64.0, 0.0, 24.0];
        ps.velocity = [0.0; 3];
        ps.stats[STAT_HEALTH] = 80;
        ps.stats[STAT_ARMOR] = 0;
    }
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: 100,
            buttons: BUTTON_ATTACK,
            weapon: u8::try_from(WP_RAILGUN).unwrap_or(7),
            ..UserCmd::default()
        },
    );

    let p0_after = must_some(game.player_state(0), "p0 post-frag ps");
    let p1_after = must_some(game.player_state(1), "p1 post-frag ps");
    assert_eq!(p0_after.persistant[PERS_SCORE], 1, "killer score must be 1");
    assert_eq!(
        p0_after.persistant[PERS_RANK], 0,
        "killer rank must immediately become untied 1st (0) in the same tick"
    );
    assert_eq!(
        p1_after.persistant[PERS_RANK], 1,
        "victim rank must immediately become 2nd (1) in the same tick"
    );

    let snap_ents = game.snapshot_entities();
    let rail_obit = must_some(
        snap_ents
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_OBITUARY),
        "railgun kill must emit ET_EVENTS + EV_OBITUARY entity",
    );
    assert_eq!(
        rail_obit.sv_flags, SVF_BROADCAST,
        "EV_OBITUARY must carry SVF_BROADCAST"
    );
    assert_eq!(rail_obit.state.other_entity_num, 1, "victim must be slot 1");
    assert_eq!(
        rail_obit.state.other_entity_num2, 0,
        "killer must be slot 0"
    );
    assert_eq!(
        rail_obit.state.event_parm, MOD_RAILGUN,
        "railgun kill must report MOD_RAILGUN"
    );
}

#[test]
fn ev_obituary_emitted_on_suicide_command_and_rocket_splash() {
    use ioq3_game::bg_public::{
        EV_OBITUARY, MOD_ROCKET_SPLASH, MOD_SUICIDE, PERS_RANK, RANK_TIED_FLAG,
    };
    use ioq3_server::sv_snapshot::SVF_BROADCAST;

    let bsp = synthetic_ffa_bsp();
    let mut game = must_ok(
        NativeGameBackend::from_bsp_bytes(
            &bsp,
            NativeGameConfig {
                map_name: "obit_suicide".to_owned(),
                gametype: GT_FFA,
                frag_limit: 10,
                ..NativeGameConfig::default()
            },
        ),
        "load synthetic arena for suicide obituary test",
    );
    for (slot, name) in [(0_usize, "Ranger"), (1_usize, "Orbb")] {
        let info = format!("\\name\\{name}\\model\\sarge");
        let _ = must_ok(
            game.client_connect(slot, &info, ConnectTiming::FirstTime, ClientType::Human),
            "connect player",
        );
        let _ = game.client_begin(slot);
    }

    let _ = game.client_command(0, "kill", CheatPolicy::Disabled);
    let p0_suic = must_some(game.player_state(0), "p0 post-kill ps");
    let p1_suic = must_some(game.player_state(1), "p1 post-kill ps");
    assert_eq!(
        p0_suic.persistant[PERS_SCORE], -1,
        "/kill must decrement score to -1"
    );
    assert_eq!(
        p0_suic.persistant[PERS_RANK] & !RANK_TIED_FLAG,
        1,
        "/kill must demote victim to 2nd place in the same tick"
    );
    assert_eq!(
        p1_suic.persistant[PERS_RANK], 0,
        "surviving player must immediately advance to untied 1st place"
    );

    let snap_suic = game.snapshot_entities();
    let suic_obit = must_some(
        snap_suic
            .iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_OBITUARY),
        "/kill must emit EV_OBITUARY",
    );
    assert_eq!(suic_obit.sv_flags, SVF_BROADCAST, "suicide SVF_BROADCAST");
    assert_eq!(suic_obit.state.event_parm, MOD_SUICIDE, "MOD_SUICIDE");
    assert_eq!(suic_obit.state.other_entity_num, 0, "suicide victim slot 0");
    assert_eq!(
        suic_obit.state.other_entity_num2, 0,
        "Cmd_Kill_f passes self as attacker (otherEntityNum2 == victim)"
    );

    // Rocket splash self-kill reports MOD_ROCKET_SPLASH.
    let _ = game.reset_for_restart(1_000);
    if let Some(ps) = game.player_state_mut(0) {
        ps.origin = [0.0, 0.0, 24.0];
        ps.delta_angles = [0; 3];
        ps.viewangles = [89.0, 0.0, 0.0];
        ps.stats[STAT_HEALTH] = 15;
        ps.stats[STAT_ARMOR] = 0;
        ps.stats[STAT_WEAPONS] |= 1 << WP_ROCKET_LAUNCHER;
        ps.weapon = usize_to_i32(WP_ROCKET_LAUNCHER);
        ps.ammo[WP_ROCKET_LAUNCHER] = 5;
        ps.weaponstate = 0;
        ps.weapon_time = 0;
    }
    let pitch_down = angle_to_short(89.0);
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: 1_050,
            angles: [pitch_down, 0, 0],
            buttons: BUTTON_ATTACK,
            weapon: u8::try_from(WP_ROCKET_LAUNCHER).unwrap_or(5),
            ..UserCmd::default()
        },
    );
    let _ = game.run_frame(1_100);
    let _ = game.run_frame(1_150);
    let splash_obit = must_some(
        game.snapshot_entities()
            .into_iter()
            .find(|e| e.state.e_type == ET_EVENTS + EV_OBITUARY),
        "rocket splash death must emit EV_OBITUARY",
    );
    assert_eq!(
        splash_obit.state.event_parm, MOD_ROCKET_SPLASH,
        "floor rocket self-frag must carry MOD_ROCKET_SPLASH"
    );
}

#[test]
fn ev_obituary_transmits_over_live_udp_snapshot_with_updated_rank() {
    use ioq3_game::bg_public::{EV_OBITUARY, MOD_RAILGUN, PERS_RANK};

    let bsp = synthetic_ffa_bsp();
    let mut runner = must_ok(
        NativeDedicatedRunner::bind_native(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            "udp_obit",
            &bsp,
            LocalServerConfig::default(),
            NativeGameConfig {
                map_name: "udp_obit".to_owned(),
                gametype: GT_FFA,
                ..NativeGameConfig::default()
            },
        ),
        "bind UDP server for obituary wire test",
    );
    let addr = must_ok(runner.local_addr(), "bound local_addr");

    let mut killer = UdpTestClient::new(addr, 4101, "Killer", PROTOCOL_MODERN_71);
    let mut victim = UdpTestClient::new(addr, 4102, "Victim", PROTOCOL_MODERN_71);
    killer.connect_handshake(&mut runner, 100, 20);
    victim.connect_handshake(&mut runner, 150, 20);

    let idle0 = UserCmd {
        server_time: 200,
        ..UserCmd::default()
    };
    killer.send_client_packet(200, &[], Some((MoveDeltaMode::NoDelta, &[idle0])));
    victim.send_client_packet(200, &[], Some((MoveDeltaMode::NoDelta, &[idle0])));
    let _ = must_ok(runner.poll_and_step(250, 50), "enter world tick");
    killer.drain_udp();
    victim.drain_udp();

    if let Some(ps) = runner.server_mut().game_mut().player_state_mut(0) {
        ps.origin = [-100.0, 0.0, 24.0];
        ps.velocity = [0.0; 3];
        ps.viewangles = [0.0, 0.0, 0.0];
        ps.stats[STAT_WEAPONS] |= 1 << WP_RAILGUN;
        ps.weapon = usize_to_i32(WP_RAILGUN);
        ps.ammo[WP_RAILGUN] = 5;
        ps.weaponstate = 0;
        ps.weapon_time = 0;
    }
    if let Some(ps) = runner.server_mut().game_mut().player_state_mut(1) {
        ps.origin = [80.0, 0.0, 24.0];
        ps.velocity = [0.0; 3];
        ps.stats[STAT_HEALTH] = 50;
        ps.stats[STAT_ARMOR] = 0;
    }

    let fire_cmd = UserCmd {
        server_time: 300,
        buttons: BUTTON_ATTACK,
        weapon: u8::try_from(WP_RAILGUN).unwrap_or(7),
        ..UserCmd::default()
    };
    killer.send_client_packet(300, &[], Some((MoveDeltaMode::Delta, &[fire_cmd])));
    let _ = must_ok(runner.poll_and_step(300, 50), "railgun kill tick");
    killer.drain_udp();

    let latest = must_some(killer.snapshots.last(), "killer snapshot after frag");
    assert_eq!(
        latest.snapshot.ps.persistant[PERS_SCORE], 1,
        "wire snapshot must carry updated PERS_SCORE == 1"
    );
    assert_eq!(
        latest.snapshot.ps.persistant[PERS_RANK], 0,
        "wire snapshot must carry updated PERS_RANK == 0 (1st place)"
    );
    let wire_obit = must_some(
        latest
            .snapshot
            .entities
            .iter()
            .find(|e| e.e_type == ET_EVENTS + EV_OBITUARY),
        "wire snapshot must deliver EV_OBITUARY entity",
    );
    assert_eq!(wire_obit.other_entity_num, 1, "wire victim slot 1");
    assert_eq!(wire_obit.other_entity_num2, 0, "wire killer slot 0");
    assert_eq!(wire_obit.event_parm, MOD_RAILGUN, "wire MOD_RAILGUN");
}

fn drain_bot_chat_lines(
    server: &mut ioq3_server::sv_native_game::NativeLocalServer,
    now_ms: &mut i32,
    ticks: usize,
    exclude_prefix: Option<&str>,
) -> Vec<String> {
    let mut found = Vec::new();
    for _ in 0..ticks {
        *now_ms += 50;
        let effects = server.game_mut().run_frame(*now_ms);
        for (_, cmd) in effects.server_commands {
            let excluded = exclude_prefix.is_some_and(|prefix| cmd.starts_with(prefix));
            if cmd.starts_with("chat \"") && !excluded {
                found.push(cmd);
            }
        }
    }
    found
}

#[test]
fn bot_chat_real_pakset_emits_enter_game_and_rchat_reply_commands() {
    use ioq3_server::sv_bot_chat::{BotChatPace, BotChatPolicy};

    let Some(paks) = open_real_pakset_arc() else {
        return;
    };
    let bsp = synthetic_ffa_bsp();
    let mut server = must_ok(
        spawn_native_local_server(
            "q3dm1",
            &bsp,
            LocalServerConfig::default(),
            NativeGameConfig {
                map_name: "q3dm1".to_owned(),
                gametype: GT_FFA,
                bot_count: 2,
                ..NativeGameConfig::default()
            },
        ),
        "spawn server with 2 pre-spawned bots",
    );
    server.configure_bot_chat(BotChatPolicy::Enabled, BotChatPace::Fast);
    assert!(
        server.enable_bot_chat_from_paks(std::sync::Arc::clone(&paks)),
        "enable_bot_chat_from_paks must initialize ChatEngine from real baseq3 paks"
    );

    let _ = must_ok(
        server.game_mut().client_connect(
            2,
            "\\name\\Kernel64\\model\\sarge",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect human slot 2",
    );
    let _ = server.game_mut().client_begin(2);

    let mut now_ms = 0_i32;
    let enter_chats = drain_bot_chat_lines(&mut server, &mut now_ms, 100, None);
    assert!(
        !enter_chats.is_empty(),
        "pre-spawned bots must emit real `chat \"...\"` lines on entering game"
    );

    now_ms += 4_000;
    let say_effects = server.game_mut().client_command(
        2,
        "say \"you look strange today\"",
        CheatPolicy::Disabled,
    );
    assert!(
        say_effects
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.starts_with("chat \"Kernel64")),
        "human `say` must echo Kernel64's chat command"
    );

    let reply_chats = drain_bot_chat_lines(&mut server, &mut now_ms, 100, Some("chat \"Kernel64"));
    assert!(
        !reply_chats.is_empty(),
        "a bot must reply via rchat.c to `say \"you look strange today\"`"
    );
}

fn stage_railgun_frag(
    server: &mut ioq3_server::sv_native_game::NativeLocalServer,
    shooter_slot: usize,
    victim_slot: usize,
    now_ms: i32,
) {
    for (slot, orig, hp) in [
        (shooter_slot, [-100.0, 0.0, 24.0], 100),
        (victim_slot, [80.0, 0.0, 24.0], 40),
    ] {
        if let Some(ps) = server.game_mut().player_state_mut(slot) {
            ps.origin = orig;
            ps.velocity = [0.0; 3];
            ps.delta_angles = [0; 3];
            ps.viewangles = [0.0, 0.0, 0.0];
            ps.stats[STAT_HEALTH] = hp;
            ps.stats[STAT_ARMOR] = 0;
            ps.stats[STAT_WEAPONS] |= 1 << WP_RAILGUN;
            ps.weapon = usize_to_i32(WP_RAILGUN);
            ps.ammo[WP_RAILGUN] = 10;
            ps.weaponstate = 0;
            ps.weapon_time = 0;
        }
    }
    let _ = server.game_mut().client_think(
        shooter_slot,
        UserCmd {
            server_time: now_ms + 50,
            buttons: BUTTON_ATTACK,
            weapon: u8::try_from(WP_RAILGUN).unwrap_or(7),
            ..UserCmd::default()
        },
    );
}

#[test]
fn bot_chat_real_pakset_emits_kill_and_death_chat_commands() {
    use ioq3_server::sv_bot_chat::{BotChatPace, BotChatPolicy};

    let Some(paks) = open_real_pakset_arc() else {
        return;
    };
    let bsp = synthetic_ffa_bsp();
    let mut server = must_ok(
        spawn_native_local_server(
            "q3dm1",
            &bsp,
            LocalServerConfig::default(),
            NativeGameConfig {
                map_name: "q3dm1".to_owned(),
                gametype: GT_FFA,
                bot_count: 1,
                ..NativeGameConfig::default()
            },
        ),
        "spawn server with 1 bot",
    );
    server.configure_bot_chat(BotChatPolicy::Enabled, BotChatPace::Fast);
    assert!(
        server.enable_bot_chat_from_paks(paks),
        "enable_bot_chat_from_paks must initialize ChatEngine"
    );

    let _ = must_ok(
        server.game_mut().client_connect(
            1,
            "\\name\\Kernel64\\model\\sarge",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect human slot 1",
    );
    let _ = server.game_mut().client_begin(1);

    // Clear initial enter_game greeting via map_restart.
    let mut now_ms = 5_000_i32;
    let _ = server.game_mut().reset_for_restart(now_ms);

    // 1. Bot 0 rails human 1 -> BotChat_Kill taunt.
    stage_railgun_frag(&mut server, 0, 1, now_ms);
    let kill_chats = drain_bot_chat_lines(&mut server, &mut now_ms, 100, None);
    assert!(
        kill_chats.iter().any(|c| c.starts_with("chat \"Sarge")),
        "bot fragging human must emit an authentic BotChat_Kill command, got {kill_chats:?}"
    );

    // 2. Human 1 rails bot 0 -> BotChat_Death reaction.
    now_ms += 4_000;
    let _ = server.game_mut().reset_for_restart(now_ms);
    stage_railgun_frag(&mut server, 1, 0, now_ms);
    let death_chats = drain_bot_chat_lines(&mut server, &mut now_ms, 100, None);
    assert!(
        death_chats.iter().any(|c| c.starts_with("chat \"Sarge")),
        "fragged bot must emit an authentic BotChat_Death command, got {death_chats:?}"
    );
}

#[test]
fn bot_chat_respects_muted_policy_and_bot_nochat_cvar_sync() {
    use ioq3_server::sv_bot_chat::{BotChatPace, BotChatPolicy};

    let Some(paks) = open_real_pakset_arc() else {
        return;
    };
    let bsp = synthetic_ffa_bsp();
    let mut server = must_ok(
        spawn_native_local_server(
            "q3dm1",
            &bsp,
            LocalServerConfig::default(),
            NativeGameConfig {
                map_name: "q3dm1".to_owned(),
                gametype: GT_FFA,
                bot_count: 1,
                ..NativeGameConfig::default()
            },
        ),
        "spawn server for muted bot chat test",
    );

    assert_eq!(server.cvar("bot_nochat"), Some("0"), "default bot_nochat");
    assert_eq!(
        server.cvar("bot_fastchat"),
        Some("0"),
        "default bot_fastchat"
    );

    server.configure_bot_chat(BotChatPolicy::Muted, BotChatPace::Fast);
    assert_eq!(
        server.cvar("bot_nochat"),
        Some("1"),
        "configure_bot_chat(Muted) must sync bot_nochat cvar to 1"
    );
    assert_eq!(
        server.cvar("bot_fastchat"),
        Some("1"),
        "configure_bot_chat(Fast) must sync bot_fastchat cvar to 1"
    );
    assert!(
        server.enable_bot_chat_from_paks(paks),
        "enable_bot_chat_from_paks must succeed"
    );

    let _ = must_ok(
        server.game_mut().client_connect(
            1,
            "\\name\\Human\\model\\sarge",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect human slot 1",
    );
    let _ = server.game_mut().client_begin(1);
    let _ = server.game_mut().client_command(
        1,
        "say \"you look strange today\"",
        CheatPolicy::Disabled,
    );

    let mut now_ms = 0_i32;
    for _ in 0..120 {
        now_ms += 50;
        let _ = server.run_frame(50);
        let effects = server.game_mut().run_frame(now_ms);
        let any_bot_chat = effects
            .server_commands
            .iter()
            .any(|(_, cmd)| cmd.starts_with("chat \""));
        assert!(
            !any_bot_chat,
            "BotChatPolicy::Muted must suppress all bot chat lines"
        );
    }

    // Re-enabling via console `set bot_nochat 0` unmutes bot replies.
    let _ = must_ok(
        server.execute_console_command("set bot_nochat 0", now_ms),
        "set bot_nochat 0",
    );
    assert_eq!(
        server.game().bot_chat().policy(),
        BotChatPolicy::Enabled,
        "set bot_nochat 0 must immediately unmute ServerBotChat"
    );
}

#[test]
fn player_snapshot_entity_packs_authentic_solid_for_standing_and_crouching() {
    use ioq3_game::bg_public::{CONTENTS_BODY, CROUCH_HEIGHT, ET_PLAYER, PMF_DUCKED};

    const EXPECTED_STANDING_SOLID: i32 = (64 << 16) | (24 << 8) | 15;
    const EXPECTED_CROUCHING_SOLID: i32 = (48 << 16) | (24 << 8) | 15;

    let mut game = NativeGameBackend::from_clip_map(
        ioq3_qcommon::cm_load::ClipMap::default(),
        NativeGameConfig::default(),
    );
    let _ = must_ok(
        game.client_connect(
            0,
            "\\name\\Target\\team\\free",
            ConnectTiming::FirstTime,
            ClientType::Human,
        ),
        "connect player",
    );
    let _ = game.client_begin(0);
    if let Some(ps0) = game.player_state_mut(0) {
        ps0.origin = [160.0, 0.0, 24.0];
    }

    let standing = must_some(
        game.snapshot_entities().into_iter().find(|e| e.number == 0),
        "standing player snapshot entity",
    );
    assert_eq!(standing.state.e_type, ET_PLAYER, "standing e_type");
    assert_eq!(
        standing.state.solid, EXPECTED_STANDING_SOLID,
        "standing living player must pack (64<<16)|(24<<8)|15"
    );
    assert_eq!(standing.contents, CONTENTS_BODY, "standing contents");
    assert_eq!(standing.maxs, [15.0, 15.0, 32.0], "standing maxs");

    if let Some(ps0) = game.player_state_mut(0) {
        ps0.pm_flags |= PMF_DUCKED;
    }
    let crouched = must_some(
        game.snapshot_entities().into_iter().find(|e| e.number == 0),
        "crouching player snapshot entity",
    );
    assert_eq!(
        crouched.state.solid, EXPECTED_CROUCHING_SOLID,
        "crouching living player must pack (48<<16)|(24<<8)|15"
    );
    assert_eq!(
        crouched.maxs,
        [15.0, 15.0, CROUCH_HEIGHT],
        "crouching maxs must use CROUCH_HEIGHT (16)"
    );
}

#[test]
fn player_snapshot_entity_clears_solid_for_dead_and_gibbed_players() {
    use ioq3_game::bg_public::{
        CONTENTS_CORPSE, EF_DEAD, ET_INVISIBLE, ET_PLAYER, PW_QUAD, WP_RAILGUN,
    };

    let mut game = NativeGameBackend::from_clip_map(
        ioq3_qcommon::cm_load::ClipMap::default(),
        NativeGameConfig::default(),
    );
    for (slot, name) in [(0_usize, "Shooter"), (1_usize, "Target")] {
        let _ = must_ok(
            game.client_connect(
                slot,
                &format!("\\name\\{name}\\team\\free"),
                ConnectTiming::FirstTime,
                ClientType::Human,
            ),
            "connect player",
        );
        let _ = game.client_begin(slot);
    }

    // 1. Intact corpse: unboosted Railgun (100 dmg) against 100 HP -> 0 HP (> GIB_HEALTH).
    let _ = game.client_command(0, "give all", CheatPolicy::Enabled);
    let _ = game.client_command(0, "setviewpos 0 0 24 0", CheatPolicy::Enabled);
    let _ = game.client_command(1, "setviewpos 160 0 24 180", CheatPolicy::Enabled);
    if let Some(ps0) = game.player_state_mut(0) {
        ps0.weapon = usize_to_i32(WP_RAILGUN);
    }
    if let Some(ps1) = game.player_state_mut(1) {
        ps1.stats[STAT_HEALTH] = 100;
    }
    let _ = game.run_frame(100);
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: 150,
            buttons: BUTTON_ATTACK,
            weapon: u8::try_from(WP_RAILGUN).unwrap_or(0),
            ..UserCmd::default()
        },
    );
    let _ = game.run_frame(150);
    let dead_intact = must_some(
        game.snapshot_entities().into_iter().find(|e| e.number == 1),
        "dead intact player snapshot entity",
    );
    assert_eq!(dead_intact.state.e_type, ET_PLAYER, "dead corpse e_type");
    assert_ne!(
        dead_intact.state.e_flags & EF_DEAD,
        0,
        "dead corpse must carry EF_DEAD"
    );
    assert_eq!(
        dead_intact.state.solid, 0,
        "dead intact corpse must pack solid == 0"
    );
    assert_eq!(
        dead_intact.contents, CONTENTS_CORPSE,
        "dead intact corpse must report CONTENTS_CORPSE"
    );

    // 2. Gibbed player: Quad Railgun (300 dmg) -> <= GIB_HEALTH (-40).
    let _ = game.reset_for_restart(200);
    let _ = game.client_command(0, "give all", CheatPolicy::Enabled);
    let _ = game.client_command(0, "setviewpos 0 0 24 0", CheatPolicy::Enabled);
    let _ = game.client_command(1, "setviewpos 160 0 24 180", CheatPolicy::Enabled);
    if let Some(ps0) = game.player_state_mut(0) {
        ps0.weapon = usize_to_i32(WP_RAILGUN);
        ps0.powerups[PW_QUAD] = 30_000;
    }
    let _ = game.run_frame(250);
    let _ = game.client_think(
        0,
        UserCmd {
            server_time: 300,
            buttons: BUTTON_ATTACK,
            weapon: u8::try_from(WP_RAILGUN).unwrap_or(0),
            ..UserCmd::default()
        },
    );
    let _ = game.run_frame(300);
    let gibbed = must_some(
        game.snapshot_entities().into_iter().find(|e| e.number == 1),
        "gibbed player snapshot entity",
    );
    assert_eq!(gibbed.state.e_type, ET_INVISIBLE, "gibbed e_type");
    assert_eq!(gibbed.state.solid, 0, "gibbed player must pack solid == 0");
    assert_eq!(
        gibbed.contents, 0,
        "gibbed player must report contents == 0"
    );
}
