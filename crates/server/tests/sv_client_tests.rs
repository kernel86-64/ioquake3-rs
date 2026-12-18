//! Unit and wire-format integration tests for `ioq3_server::sv_client`.

use ioq3_qcommon::entity_state::{EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::msg::{Msg, UserCmd, hash_key};
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetAdrType};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_server::sv_client::{
    CLC_BAD, CLC_CLIENTCOMMAND, CLC_EOF, CLC_MOVE, CLC_MOVENODELTA, CLC_NOP, ChallengeConfig,
    ChallengeError, ChallengeTable, ClientParseError, ClientState, ConnectError, ConnectParams,
    DEFAULT_MAX_PACKETS, DEFAULT_RATE, DEFAULT_SNAPSHOT_MSEC, LAN_RATE, LanForceRate,
    MAX_CHALLENGES, MAX_MAX_PACKETS, MAX_NAME_LENGTH, MAX_PACKET_USERCMDS, MAX_RATE,
    MAX_RELIABLE_COMMAND_LEN, MAX_RELIABLE_COMMANDS, MIN_MAX_PACKETS, MIN_RATE, MoveDeltaMode,
    PACKET_BACKUP, PROTOCOL_VERSION, ProtocolCompat, RateLimitSpec, ReliableCommandError,
    SVC_BASELINE, SVC_CONFIGSTRING, SVC_EOF, SVC_GAMESTATE, SVC_SERVERCOMMAND, SvClient,
    UNNAMED_PLAYER, UserinfoConfig, parse_connect_request,
};
use ioq3_server::sv_snapshot::ClientSnapshot;

fn ipv4(a: u8, b: u8, c: u8, d: u8, port: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip,
        ip: [a, b, c, d],
        ip6: [0; 16],
        port: port.to_be(),
        scope_id: 0,
    }
}

fn loopback(port: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Loopback,
        ip: [0; 4],
        ip6: [0; 16],
        port: port.to_be(),
        scope_id: 0,
    }
}

fn bot_addr() -> NetAdr {
    NetAdr {
        kind: NetAdrType::Bot,
        ..NetAdr::default()
    }
}

fn finalize_msg(msg: &Msg) -> Vec<u8> {
    let len = usize::try_from(msg.cursize()).unwrap_or(0);
    msg.data()[..len].to_vec()
}

fn build_client_packet(
    server_id: i32,
    message_ack: i32,
    reliable_ack: i32,
    client_commands: &[(i32, &str)],
    move_spec: Option<(MoveDeltaMode, i32, &str, &[UserCmd])>,
) -> Vec<u8> {
    let mut msg = Msg::new(MAX_MSGLEN);
    msg.bitstream();
    msg.write_long(server_id);
    msg.write_long(message_ack);
    msg.write_long(reliable_ack);

    for &(seq, text) in client_commands {
        msg.write_byte(CLC_CLIENTCOMMAND);
        msg.write_long(seq);
        msg.write_string(text);
    }

    if let Some((mode, checksum_feed, ack_server_cmd, cmds)) = move_spec {
        let opcode = match mode {
            MoveDeltaMode::Delta => CLC_MOVE,
            MoveDeltaMode::NoDelta => CLC_MOVENODELTA,
        };
        msg.write_byte(opcode);
        msg.write_byte(i32::try_from(cmds.len()).unwrap_or(0));
        let key = checksum_feed ^ message_ack ^ hash_key(ack_server_cmd.as_bytes(), 32);
        let mut old_cmd = UserCmd::default();
        for cmd in cmds {
            msg.write_delta_usercmd_key(key, &old_cmd, cmd);
            old_cmd = *cmd;
        }
    }

    msg.write_byte(CLC_EOF);
    finalize_msg(&msg)
}

#[derive(Debug, PartialEq)]
struct DecodedGamestate {
    reliable_ack: i32,
    server_commands: Vec<(i32, String)>,
    server_command_sequence: i32,
    configstrings: Vec<(usize, String)>,
    baselines: Vec<EntityState>,
    client_num: i32,
    checksum_feed: i32,
}

/// Mirror of `crates/cgame/src/cl_parse.rs` (`CL_ParseServerMessage` + `CL_ParseGamestate`).
fn decode_gamestate_wire(payload: &[u8]) -> DecodedGamestate {
    let mut msg = Msg::from_bytes(payload);
    msg.begin_reading();

    let reliable_ack = msg.read_long();
    assert!(
        msg.readcount() <= msg.cursize(),
        "gamestate header reliable_ack should not overrun"
    );

    let mut server_commands = Vec::new();
    let mut saw_gamestate = false;
    let mut server_command_sequence = 0_i32;
    let mut configstrings = Vec::new();
    let mut baselines = Vec::new();
    let mut client_num = 0_i32;
    let mut checksum_feed = 0_i32;

    loop {
        let cmd = msg.read_byte();
        assert!(
            msg.readcount() <= msg.cursize(),
            "top-level svc opcode should not overrun"
        );
        if cmd == SVC_EOF {
            break;
        }
        if cmd == SVC_SERVERCOMMAND {
            let seq = msg.read_long();
            let text = msg.read_string();
            assert!(
                msg.readcount() <= msg.cursize(),
                "svc_serverCommand should not overrun"
            );
            server_commands.push((seq, text));
        } else if cmd == SVC_GAMESTATE {
            assert!(
                !saw_gamestate,
                "gamestate message should contain a single svc_gamestate"
            );
            saw_gamestate = true;
            server_command_sequence = msg.read_long();
            let null_state = EntityState::default();

            loop {
                let inner = msg.read_byte();
                assert!(
                    msg.readcount() <= msg.cursize(),
                    "inner gamestate opcode should not overrun"
                );
                if inner == SVC_EOF {
                    break;
                }
                if inner == SVC_CONFIGSTRING {
                    let raw_index = msg.read_short();
                    let Ok(index) = usize::try_from(raw_index) else {
                        panic!("configstring index {raw_index} should be non-negative");
                    };
                    let value = msg.read_big_string();
                    assert!(
                        msg.readcount() <= msg.cursize(),
                        "svc_configstring should not overrun"
                    );
                    configstrings.push((index, value));
                } else if inner == SVC_BASELINE {
                    let Ok(ent_num) = msg.read_bits(GENTITYNUM_BITS) else {
                        panic!("baseline entity number bits should decode");
                    };
                    assert!(
                        (0..MAX_GENTITIES).contains(&ent_num),
                        "baseline entity number {ent_num} should be in range"
                    );
                    let baseline = msg.read_delta_entity(&null_state, ent_num);
                    assert!(
                        msg.readcount() <= msg.cursize(),
                        "svc_baseline should not overrun"
                    );
                    baselines.push(baseline);
                } else {
                    panic!("unexpected gamestate opcode {inner}");
                }
            }

            client_num = msg.read_long();
            checksum_feed = msg.read_long();
            assert!(
                msg.readcount() <= msg.cursize(),
                "gamestate trailer client_num/checksum_feed should not overrun"
            );
        } else {
            panic!("unexpected top-level svc opcode {cmd}");
        }
    }

    assert!(saw_gamestate, "decoded message must include svc_gamestate");
    DecodedGamestate {
        reliable_ack,
        server_commands,
        server_command_sequence,
        configstrings,
        baselines,
        client_num,
        checksum_feed,
    }
}

#[test]
fn protocol_and_capacity_constants_match_q3() {
    assert_eq!(MAX_CHALLENGES, 2048, "MAX_CHALLENGES should be 2048");
    assert_eq!(
        MAX_RELIABLE_COMMANDS, 64,
        "MAX_RELIABLE_COMMANDS should be 64"
    );
    assert_eq!(PACKET_BACKUP, 32, "PACKET_BACKUP should be 32");
    assert_eq!(MAX_PACKET_USERCMDS, 32, "MAX_PACKET_USERCMDS should be 32");
    assert_eq!(PROTOCOL_VERSION, 68, "PROTOCOL_VERSION should be 68");
    assert_eq!(CLC_BAD, 0, "CLC_BAD should be 0");
    assert_eq!(CLC_NOP, 1, "CLC_NOP should be 1");
    assert_eq!(CLC_MOVE, 2, "CLC_MOVE should be 2");
    assert_eq!(CLC_MOVENODELTA, 3, "CLC_MOVENODELTA should be 3");
    assert_eq!(CLC_CLIENTCOMMAND, 4, "CLC_CLIENTCOMMAND should be 4");
    assert_eq!(CLC_EOF, 5, "CLC_EOF should be 5");
}

#[test]
fn challenge_allocation_lookup_and_verification() {
    let mut table = ChallengeTable::with_seed(42);
    let client_addr = ipv4(203, 0, 113, 10, 27961);

    let issued = table
        .get_challenge(client_addr, 7777, 1000)
        .expect("challenge allocation should succeed");
    assert_ne!(issued.challenge, 0, "challenge token must be non-zero");
    assert_eq!(
        issued.client_challenge, 7777,
        "client challenge nonce should be recorded"
    );
    assert_eq!(issued.time, 1000, "challenge time should match now_ms");
    assert_eq!(
        issued.ping_time, 1000,
        "challenge ping_time should match now_ms"
    );
    assert_eq!(
        issued.first_time, 1000,
        "challenge first_time should match initial now_ms"
    );
    assert!(
        !issued.connected,
        "newly issued challenge must not be marked connected"
    );
    assert_eq!(
        table.active_count(),
        1,
        "table should contain one active challenge"
    );

    let found = table
        .find_by_addr(client_addr)
        .expect("find_by_addr should locate active challenge");
    assert_eq!(
        *found, issued,
        "lookup result should match issued challenge"
    );

    let response = ChallengeTable::format_challenge_response(&issued, PROTOCOL_VERSION);
    assert_eq!(
        response,
        format!("challengeResponse {} 7777 68", issued.challenge),
        "challengeResponse wire format should match SV_GetChallenge"
    );

    let verified = table
        .verify_challenge(client_addr, issued.challenge, 1045)
        .expect("valid challenge should verify");
    assert_eq!(
        verified.ping_ms, 45,
        "verified challenge ping should equal now_ms - ping_time"
    );
    assert!(
        verified.challenge.connected,
        "verified challenge should be marked connected"
    );

    // Replay of an already-connected challenge is rejected.
    let replay = table.verify_challenge(client_addr, issued.challenge, 1060);
    assert_eq!(
        replay,
        Err(ChallengeError::AlreadyConnected),
        "replaying a consumed challenge should fail with AlreadyConnected"
    );

    assert!(
        table.remove_addr(client_addr),
        "remove_addr should clear the client's challenge"
    );
    assert_eq!(
        table.active_count(),
        0,
        "active_count should return to zero after removal"
    );
}

#[test]
fn challenge_duplicate_addr_refresh_replaces_token_and_preserves_first_time() {
    let mut table = ChallengeTable::with_seed(99);
    let addr = ipv4(198, 51, 100, 4, 30000);

    let first = table
        .get_challenge(addr, 111, 5000)
        .expect("initial challenge");
    let refreshed = table
        .get_challenge(addr, 222, 5500)
        .expect("duplicate-addr challenge refresh");

    assert_eq!(
        table.active_count(),
        1,
        "duplicate address refresh should reuse the existing slot"
    );
    assert_ne!(
        refreshed.challenge, first.challenge,
        "refreshed challenge must issue a new token"
    );
    assert_eq!(
        refreshed.first_time, 5000,
        "first_time must be preserved across refreshes"
    );
    assert_eq!(refreshed.time, 5500, "time should advance on refresh");
    assert_eq!(
        refreshed.ping_time, 5500,
        "ping_time should advance on refresh"
    );
    assert_eq!(
        refreshed.client_challenge, 222,
        "client_challenge should update on refresh"
    );

    // Old token is invalidated; refreshed token verifies.
    assert_eq!(
        table.verify_challenge(addr, first.challenge, 5550),
        Err(ChallengeError::NotFound),
        "superseded challenge token must be rejected"
    );
    let verified = table
        .verify_challenge(addr, refreshed.challenge, 5560)
        .expect("refreshed challenge token should verify");
    assert_eq!(
        verified.ping_ms, 60,
        "ping should be measured from refreshed ping_time"
    );
}

#[test]
fn challenge_rejects_invalid_wrong_addr_and_expired_tokens() {
    let config = ChallengeConfig {
        timeout_ms: 5_000,
        min_ping: 10,
        max_ping: 200,
        ..ChallengeConfig::default()
    };
    let mut table = ChallengeTable::with_config(config, 123);

    assert_eq!(
        table.get_challenge(NetAdr::default(), 1, 1000),
        Err(ChallengeError::InvalidAddress),
        "Bad address should be rejected"
    );

    let addr_a = ipv4(203, 0, 113, 1, 27960);
    let addr_a_other_port = ipv4(203, 0, 113, 1, 27961);
    let addr_b = ipv4(203, 0, 113, 2, 27960);

    let ch_a = table
        .get_challenge(addr_a, 10, 1000)
        .expect("challenge for addr_a");
    let ch_b = table
        .get_challenge(addr_b, 20, 1000)
        .expect("challenge for addr_b");

    assert_eq!(
        table.verify_challenge(addr_a, ch_a.challenge ^ 1, 1050),
        Err(ChallengeError::NotFound),
        "wrong challenge number should return NotFound"
    );
    assert_eq!(
        table.verify_challenge(addr_a_other_port, ch_a.challenge, 1050),
        Err(ChallengeError::NotFound),
        "mismatched port should return NotFound"
    );
    assert_eq!(
        table.verify_challenge(addr_b, ch_a.challenge, 1050),
        Err(ChallengeError::NotFound),
        "challenge belonging to another IP should return NotFound"
    );
    assert_eq!(
        table.verify_challenge(addr_a, 0, 1050),
        Err(ChallengeError::NotFound),
        "zero challenge token should return NotFound"
    );

    // Ping too low (< 10ms) refuses the challenge and marks was_refused.
    assert_eq!(
        table.verify_challenge(addr_a, ch_a.challenge, 1005),
        Err(ChallengeError::PingTooLow {
            ping_ms: 5,
            min_ping: 10,
        }),
        "ping below min_ping should fail with PingTooLow"
    );
    assert_eq!(
        table.verify_challenge(addr_a, ch_a.challenge, 1050),
        Err(ChallengeError::Refused),
        "subsequent connect attempts on a refused challenge should return Refused"
    );

    // Ping too high (> 200ms) refuses non-LAN client.
    assert_eq!(
        table.verify_challenge(addr_b, ch_b.challenge, 1300),
        Err(ChallengeError::PingTooHigh {
            ping_ms: 300,
            max_ping: 200,
        }),
        "ping above max_ping should fail with PingTooHigh"
    );

    // LAN client bypasses min/max ping restrictions.
    let lan_addr = ipv4(192, 168, 1, 50, 27960);
    let ch_lan = table
        .get_challenge(lan_addr, 30, 2000)
        .expect("LAN challenge");
    assert!(
        table
            .verify_challenge(lan_addr, ch_lan.challenge, 2001)
            .is_ok(),
        "LAN address should bypass min_ping check"
    );

    // Expired challenge rejected on verify and purged by purge_expired.
    let addr_c = ipv4(203, 0, 113, 3, 27960);
    let ch_c = table
        .get_challenge(addr_c, 40, 2000)
        .expect("challenge for expiry test");
    assert_eq!(
        table.verify_challenge(addr_c, ch_c.challenge, 7001),
        Err(ChallengeError::Expired),
        "challenge older than timeout_ms must be rejected as Expired"
    );

    let ch_d = table
        .get_challenge(ipv4(203, 0, 113, 4, 27960), 50, 8000)
        .expect("challenge for purge_expired");
    let purged = table.purge_expired(15_000);
    assert!(purged >= 1, "purge_expired should reclaim expired entries");
    assert_eq!(
        table.verify_challenge(ch_d.addr, ch_d.challenge, 15_000),
        Err(ChallengeError::NotFound),
        "purged challenge must no longer exist"
    );
}

#[test]
fn challenge_rate_limiting_and_oldest_slot_eviction() {
    let mut limited = ChallengeTable::with_seed(7);
    let flooder = ipv4(198, 51, 100, 99, 27960);

    for attempt in 0..10 {
        let res = limited.get_challenge(flooder, attempt, 1000);
        assert!(
            res.is_ok(),
            "first 10 requests within burst should succeed (attempt {attempt})"
        );
    }
    assert_eq!(
        limited.get_challenge(flooder, 10, 1000),
        Err(ChallengeError::RateLimited),
        "11th request from same address at t=1000 must be rate limited"
    );
    // After one period (1000ms), one token refills.
    assert!(
        limited.get_challenge(flooder, 11, 2000).is_ok(),
        "request after 1000ms period should succeed"
    );

    // Verify full 2048-slot table evicts the oldest entry cleanly.
    let unlimited_cfg = ChallengeConfig {
        timeout_ms: 1_000_000,
        per_addr_limit: RateLimitSpec::disabled(),
        outbound_limit: RateLimitSpec::disabled(),
        min_ping: 0,
        max_ping: 0,
    };
    let mut full = ChallengeTable::with_config(unlimited_cfg, 555);
    let mut oldest_addr = NetAdr::default();
    let mut oldest_token = 0_i32;

    for i in 0..MAX_CHALLENGES {
        let hi = u8::try_from((i >> 8) & 0xff).expect("hi octet");
        let lo = u8::try_from(i & 0xff).expect("lo octet");
        let addr = ipv4(10, 1, hi, lo, 27960);
        let time_ms = 10_000 + i32::try_from(i).expect("index fits i32");
        let ch = full
            .get_challenge(addr, time_ms, time_ms)
            .expect("table allocation within capacity");
        if i == 0 {
            oldest_addr = addr;
            oldest_token = ch.challenge;
        }
    }
    assert_eq!(
        full.active_count(),
        MAX_CHALLENGES,
        "table should reach full MAX_CHALLENGES capacity"
    );

    // 2049th distinct address evicts slot 0 (oldest time = 10_000).
    let newcomer = ipv4(10, 2, 0, 1, 27960);
    let newcomer_ch = full
        .get_challenge(newcomer, 999, 50_000)
        .expect("eviction should succeed when table is full");
    assert_eq!(
        full.active_count(),
        MAX_CHALLENGES,
        "active_count must remain bounded at MAX_CHALLENGES"
    );
    assert_eq!(
        full.verify_challenge(oldest_addr, oldest_token, 50_010),
        Err(ChallengeError::NotFound),
        "oldest challenge slot should have been evicted"
    );
    assert!(
        full.verify_challenge(newcomer, newcomer_ch.challenge, 50_010)
            .is_ok(),
        "newly inserted challenge should verify"
    );
}

#[test]
fn connect_request_parsing_validates_protocol_and_fields() {
    let valid = r"\protocol\68\challenge\987654\qport\4321\password\secret\name\Ranger";
    let parsed = parse_connect_request(valid, PROTOCOL_VERSION)
        .expect("protocol 68 connect request should parse");
    assert_eq!(parsed.protocol, 68, "protocol should equal 68");
    assert_eq!(parsed.challenge, 987_654, "challenge should parse");
    assert_eq!(parsed.qport, 4321, "qport should parse");
    assert_eq!(parsed.password, "secret", "password should parse");

    let wrong_proto = r"\protocol\71\challenge\123\qport\456";
    assert_eq!(
        parse_connect_request(wrong_proto, PROTOCOL_VERSION),
        Err(ConnectError::ProtocolMismatch {
            expected: 68,
            got: 71,
        }),
        "mismatched protocol version must be rejected"
    );

    let oversize = "a".repeat(1024);
    assert_eq!(
        parse_connect_request(&oversize, PROTOCOL_VERSION),
        Err(ConnectError::UserinfoTooLong),
        "oversize userinfo must be rejected"
    );
}

#[test]
fn userinfo_parsing_extracts_fields_and_normalizes_handicap_and_ip() {
    let mut client = SvClient::new();
    client.connect(ConnectParams {
        addr: ipv4(203, 0, 113, 7, 27960),
        qport: 1234,
        challenge: 55_555,
        userinfo: r"\name\^1Sarge\rate\25000\snaps\10\cl_maxpackets\60\handicap\250",
        time_ms: 1000,
        compat: ProtocolCompat::Legacy,
    });

    assert_eq!(
        client.state,
        ClientState::Connected,
        "connect should transition client to Connected"
    );
    assert_eq!(
        client.name, "^1Sarge",
        "printable color-coded name should be preserved"
    );
    assert_eq!(client.rate, 25_000, "in-range rate should be stored");
    assert_eq!(
        client.snapshot_msec, 100,
        "snaps=10 should produce 1000/10 = 100ms"
    );
    assert_eq!(
        client.max_packets, 60,
        "in-range cl_maxpackets should be stored"
    );
    assert_eq!(
        info_value_for_key(client.userinfo.as_bytes(), b"handicap").expect("handicap lookup"),
        b"100",
        "invalid handicap > 100 should be normalized to 100"
    );
    assert_eq!(
        info_value_for_key(client.userinfo.as_bytes(), b"ip").expect("ip lookup"),
        b"203.0.113.7",
        "remote IPv4 address should be maintained in userinfo"
    );

    // Custom sv_fps=40 and LAN force-rate on loopback address.
    client.addr = loopback(27960);
    client.update_userinfo_with_config(
        r"\name\LocalHero\rate\5000\snaps\40",
        UserinfoConfig {
            sv_fps: 40,
            lan_force_rate: LanForceRate::Enabled,
        },
    );
    assert_eq!(
        client.rate, LAN_RATE,
        "LAN address with LanForceRate::Enabled should force LAN_RATE (99999)"
    );
    assert_eq!(
        client.snapshot_msec, 25,
        "snaps=40 with sv_fps=40 should produce 25ms"
    );
    assert_eq!(
        info_value_for_key(client.userinfo.as_bytes(), b"ip").expect("localhost ip lookup"),
        b"localhost",
        "loopback client should record ip=localhost in userinfo"
    );
}

#[test]
fn userinfo_parsing_sanitizes_name_and_clamps_rate_snaps_maxpackets() {
    let mut client = SvClient::new();
    client.last_snapshot_time = 9999;

    // Lower-bound clamping and control/high-bit name sanitization.
    client.update_userinfo(
        "\\name\\  \x07Bad\n\u{00ff}Name  \\rate\\250\\snaps\\0\\cl_maxpackets\\5",
    );
    assert_eq!(
        client.name, "BadName",
        "leading/trailing spaces, control chars, and high-bit chars should be stripped"
    );
    assert_eq!(
        client.rate, MIN_RATE,
        "rate below 1000 should clamp to 1000"
    );
    assert_eq!(
        client.snapshot_msec, 1000,
        "snaps=0 should clamp to 1 -> 1000ms"
    );
    assert_eq!(
        client.last_snapshot_time, 0,
        "changing snapshot_msec must reset last_snapshot_time to 0"
    );
    assert_eq!(
        client.max_packets, MIN_MAX_PACKETS,
        "cl_maxpackets below 15 should clamp to 15"
    );

    // Upper-bound clamping and name truncation to MAX_NAME_LENGTH - 1 (31 bytes).
    let long_name = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    client.update_userinfo(&format!(
        r"\name\{long_name}\rate\500000\snaps\200\cl_maxpackets\500"
    ));
    assert_eq!(
        client.name.len(),
        MAX_NAME_LENGTH - 1,
        "overlong name must truncate to MAX_NAME_LENGTH - 1"
    );
    assert_eq!(
        client.name,
        &long_name[..MAX_NAME_LENGTH - 1],
        "truncated name prefix should match"
    );
    assert_eq!(
        client.rate, MAX_RATE,
        "rate above 90000 should clamp to 90000"
    );
    assert_eq!(
        client.snapshot_msec, 50,
        "snaps above default sv_fps=20 should clamp to 20 -> 50ms"
    );
    assert_eq!(
        client.max_packets, MAX_MAX_PACKETS,
        "cl_maxpackets above 125 should clamp to 125"
    );

    // Missing keys use defaults; empty / colorless name falls back to UnnamedPlayer.
    client.update_userinfo(r"\name\^1^2");
    assert_eq!(
        client.name, UNNAMED_PLAYER,
        "color-only name with no visible characters should fall back to UnnamedPlayer"
    );
    assert_eq!(
        client.rate, DEFAULT_RATE,
        "missing rate should default to 3000"
    );
    assert_eq!(
        client.snapshot_msec, DEFAULT_SNAPSHOT_MSEC,
        "missing snaps should default to 50ms"
    );
    assert_eq!(
        client.max_packets, DEFAULT_MAX_PACKETS,
        "missing cl_maxpackets should default to 30"
    );
}

#[test]
fn write_gamestate_message_matches_cl_parse_wire_format() {
    let mut client = SvClient::new();
    client.connect(ConnectParams {
        addr: ipv4(198, 51, 100, 12, 27960),
        qport: 9001,
        challenge: 111_222,
        userinfo: r"\name\Visor",
        time_ms: 2000,
        compat: ProtocolCompat::Modern,
    });
    client.last_client_command = 11;
    client.state = ClientState::Primed;
    let seq1 = client
        .add_server_command("print \"welcome\"")
        .expect("queue reliable server command before gamestate");
    assert_eq!(seq1, 1, "first server command sequence should be 1");

    let configstrings = [
        (0_usize, r"\mapname\q3dm1\sv_maxclients\16"),
        (1_usize, r"\sv_serverid\99"),
        (15_usize, ""), // empty configstring should be omitted
        (20_usize, "baseq3-1"),
    ];

    let baseline_zero = EntityState::default(); // number == 0 must be skipped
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
    let baselines = [baseline_zero, baseline_12, baseline_42];

    let payload = client
        .write_gamestate_message(&configstrings, &baselines, 3, 0x1234_5678)
        .expect("write_gamestate_message should succeed");

    assert_eq!(
        client.state,
        ClientState::Primed,
        "write_gamestate_message should leave client in Primed state"
    );
    assert_eq!(
        client.gamestate_message_num, client.netchan.outgoing_sequence,
        "gamestate_message_num should record netchan.outgoing_sequence"
    );
    assert_eq!(
        client.checksum_feed, 0x1234_5678,
        "checksum_feed should be stored on SvClient"
    );
    assert_eq!(
        client.reliable_sent, 1,
        "pending server commands should update reliable_sent"
    );

    let decoded = decode_gamestate_wire(&payload);
    assert_eq!(
        decoded.reliable_ack, 11,
        "leading long must acknowledge last_client_command"
    );
    assert_eq!(
        decoded.server_commands,
        vec![(1, "print \"welcome\"".to_owned())],
        "pending server commands must precede svc_gamestate"
    );
    assert_eq!(
        decoded.server_command_sequence, 1,
        "gamestate header must carry client.reliable_sequence"
    );
    assert_eq!(
        decoded.configstrings,
        vec![
            (0, r"\mapname\q3dm1\sv_maxclients\16".to_owned()),
            (1, r"\sv_serverid\99".to_owned()),
            (20, "baseq3-1".to_owned()),
        ],
        "non-empty configstrings must round-trip in order with empty ones skipped"
    );
    assert_eq!(
        decoded.baselines,
        vec![baseline_12, baseline_42],
        "non-zero entity baselines must round-trip identically"
    );
    assert_eq!(decoded.client_num, 3, "client_num trailer must match");
    assert_eq!(
        decoded.checksum_feed, 0x1234_5678,
        "checksum_feed trailer must match"
    );
}

fn primed_client_with_two_server_cmds() -> (SvClient, &'static str, &'static str) {
    let mut client = SvClient::new();
    client.connect(ConnectParams {
        addr: ipv4(203, 0, 113, 25, 27960),
        qport: 777,
        challenge: 9999,
        userinfo: r"\name\Anarki",
        time_ms: 1000,
        compat: ProtocolCompat::Modern,
    });
    let _ = client.write_gamestate_message(&[(0, r"\mapname\q3dm17")], &[], 0, 0x5a5a_1234);
    let srv_cmd_1 = "print \"match started\"";
    let srv_cmd_2 = "cs 5 \"rocket\"";
    let _ = client.add_server_command(srv_cmd_1);
    let _ = client.add_server_command(srv_cmd_2);
    (client, srv_cmd_1, srv_cmd_2)
}

#[test]
fn parse_client_message_round_trips_delta_usercmds_and_reliable_commands() {
    let (mut client, srv_cmd_1, _) = primed_client_with_two_server_cmds();
    let cmds = [
        UserCmd {
            server_time: 1000,
            angles: [100, 65336, 0],
            buttons: 1,
            weapon: 5,
            forward_move: 127,
            right_move: 0,
            up_move: 0,
        },
        UserCmd {
            server_time: 1016,
            angles: [100, 65356, 0],
            buttons: 3,
            weapon: 5,
            forward_move: 127,
            right_move: -64,
            up_move: 127,
        },
        UserCmd {
            server_time: 1032,
            angles: [120, 65356, 10],
            buttons: 0,
            weapon: 7,
            forward_move: 0,
            right_move: 127,
            up_move: -127,
        },
    ];

    let pkt = build_client_packet(
        99,
        15,
        1,
        &[(1, "say hello"), (2, "team free")],
        Some((MoveDeltaMode::Delta, 0x5a5a_1234, srv_cmd_1, &cmds)),
    );

    client.record_sent_frame(15, ClientSnapshot::default(), 1000, 128);
    let outcome = client
        .parse_client_message_at(&pkt, 1040)
        .expect("valid CLC_CLIENTCOMMAND + CLC_MOVE packet should parse");

    assert_eq!(outcome.server_id, 99, "server_id should match");
    assert_eq!(
        outcome.message_acknowledge, 15,
        "message_acknowledge should match"
    );
    assert_eq!(
        outcome.reliable_acknowledge, 1,
        "reliable_acknowledge should match"
    );
    assert_eq!(
        outcome.move_mode,
        Some(MoveDeltaMode::Delta),
        "CLC_MOVE should report MoveDeltaMode::Delta"
    );
    assert_eq!(
        outcome.client_commands,
        vec![(1, "say hello".to_owned()), (2, "team free".to_owned())],
        "both client commands should be accepted in order"
    );
    assert_eq!(
        outcome.usercmds, cmds,
        "all delta-encoded UserCmds must decode identically"
    );
    assert_eq!(
        outcome.new_usercmds, cmds,
        "all initial UserCmds should appear in new_usercmds"
    );
    assert_eq!(
        client.reliable_acknowledge, 1,
        "client reliable_acknowledge should update to 1"
    );
    assert_eq!(
        client.delta_message, 15,
        "CLC_MOVE should update delta_message to message_acknowledge"
    );
    assert_eq!(
        client.last_client_command, 2,
        "last_client_command should advance to 2"
    );
    assert_eq!(
        client.last_client_command_string, "team free",
        "last_client_command_string should hold latest command"
    );
    assert_eq!(
        client.last_usercmd, cmds[2],
        "last_usercmd should update to latest executed UserCmd"
    );
}

#[test]
fn parse_client_message_handles_nodelta_duplicates_and_eof() {
    let (mut client, srv_cmd_1, srv_cmd_2) = primed_client_with_two_server_cmds();
    let cmd_prev = UserCmd {
        server_time: 1032,
        angles: [120, 65356, 10],
        buttons: 0,
        weapon: 7,
        forward_move: 0,
        right_move: 127,
        up_move: -127,
    };
    let pkt1 = build_client_packet(
        99,
        15,
        1,
        &[(1, "say hello"), (2, "team free")],
        Some((MoveDeltaMode::Delta, 0x5a5a_1234, srv_cmd_1, &[cmd_prev])),
    );
    let _ = client
        .parse_client_message(&pkt1)
        .expect("initial packet should parse");

    let cmd_next = UserCmd {
        server_time: 1048,
        angles: [125, 65366, 10],
        buttons: 1,
        weapon: 7,
        forward_move: 64,
        right_move: 0,
        up_move: 0,
    };
    let pkt2 = build_client_packet(
        99,
        16,
        2,
        &[(2, "team free"), (3, "kill")],
        Some((
            MoveDeltaMode::NoDelta,
            0x5a5a_1234,
            srv_cmd_2,
            &[cmd_prev, cmd_next],
        )),
    );
    let outcome2 = client
        .parse_client_message(&pkt2)
        .expect("CLC_MOVENODELTA packet with duplicate cmd should parse");

    assert_eq!(
        outcome2.move_mode,
        Some(MoveDeltaMode::NoDelta),
        "CLC_MOVENODELTA should report MoveDeltaMode::NoDelta"
    );
    assert_eq!(
        client.delta_message, -1,
        "CLC_MOVENODELTA must reset delta_message to -1"
    );
    assert_eq!(
        client.reliable_acknowledge, 2,
        "reliable_acknowledge should advance to 2"
    );
    assert_eq!(
        outcome2.client_commands,
        vec![(3, "kill".to_owned())],
        "duplicate seq 2 command should be ignored and seq 3 accepted"
    );
    assert_eq!(
        outcome2.usercmds,
        vec![cmd_prev, cmd_next],
        "usercmds should contain all decoded commands"
    );
    assert_eq!(
        outcome2.new_usercmds,
        vec![cmd_next],
        "new_usercmds should filter out duplicate server_time <= last_usercmd.server_time"
    );
    assert_eq!(
        client.last_usercmd, cmd_next,
        "last_usercmd should advance to cmd_next"
    );

    // CLC_EOF-only packet (with CLC_NOP) succeeds cleanly.
    let mut eof_msg = Msg::new(MAX_MSGLEN);
    eof_msg.bitstream();
    eof_msg.write_long(99);
    eof_msg.write_long(17);
    eof_msg.write_long(2);
    eof_msg.write_byte(CLC_NOP);
    eof_msg.write_byte(CLC_EOF);
    let eof_outcome = client
        .parse_client_message(&finalize_msg(&eof_msg))
        .expect("CLC_NOP + CLC_EOF packet should parse");
    assert_eq!(eof_outcome.nop_count, 1, "CLC_NOP count should be 1");
    assert!(
        eof_outcome.usercmds.is_empty(),
        "EOF-only packet should contain no usercmds"
    );
    assert_eq!(
        eof_outcome.move_mode, None,
        "EOF-only packet should have move_mode None"
    );
}

#[test]
fn parse_client_message_rejects_bad_headers_and_lost_commands() {
    let mut client = SvClient::new();
    client.state = ClientState::Active;
    client.reliable_sequence = 5;
    client.reliable_acknowledge = 2;
    client.message_acknowledge = 10;
    client.delta_message = 10;
    client.last_client_command = 3;

    assert_eq!(
        client.parse_client_message(&[]),
        Err(ClientParseError::ReadPastEnd),
        "empty payload must return ReadPastEnd"
    );

    let mut neg_ack = Msg::new(128);
    neg_ack.bitstream();
    neg_ack.write_long(1);
    neg_ack.write_long(-5);
    neg_ack.write_long(2);
    neg_ack.write_byte(CLC_EOF);
    assert_eq!(
        client.parse_client_message(&finalize_msg(&neg_ack)),
        Err(ClientParseError::InvalidMessageAcknowledge(-5)),
        "negative message_acknowledge must be rejected"
    );

    let future_ack = build_client_packet(1, 11, 6, &[], None);
    assert_eq!(
        client.parse_client_message(&future_ack),
        Err(ClientParseError::InvalidReliableAcknowledge {
            reliable_acknowledge: 6,
            reliable_sequence: 5,
        }),
        "reliable_acknowledge > reliable_sequence must be rejected"
    );

    client.reliable_sequence = 100;
    let stale_ack = build_client_packet(1, 11, 36, &[], None);
    assert_eq!(
        client.parse_client_message(&stale_ack),
        Err(ClientParseError::InvalidReliableAcknowledge {
            reliable_acknowledge: 36,
            reliable_sequence: 100,
        }),
        "reliable_sequence - reliable_acknowledge >= 64 must be rejected"
    );
    client.reliable_sequence = 5;

    let skipped_cmd = build_client_packet(1, 11, 2, &[(5, "say skipped")], None);
    assert_eq!(
        client.parse_client_message(&skipped_cmd),
        Err(ClientParseError::LostClientCommands {
            expected: 4,
            got: 5,
        }),
        "skipped reliable client command sequence must return LostClientCommands"
    );

    assert_eq!(
        client.message_acknowledge, 10,
        "message_acknowledge must stay unchanged after header/command errors"
    );
    assert_eq!(
        client.reliable_acknowledge, 2,
        "reliable_acknowledge must stay unchanged after header/command errors"
    );
}

#[test]
fn parse_client_message_rejects_bad_opcodes_counts_and_truncated_moves() {
    let mut client = SvClient::new();
    client.state = ClientState::Active;
    client.reliable_sequence = 5;
    client.reliable_acknowledge = 2;
    client.message_acknowledge = 10;
    client.delta_message = 10;
    client.last_client_command = 3;

    let mut zero_cmds = Msg::new(128);
    zero_cmds.bitstream();
    zero_cmds.write_long(1);
    zero_cmds.write_long(11);
    zero_cmds.write_long(2);
    zero_cmds.write_byte(CLC_MOVE);
    zero_cmds.write_byte(0);
    assert_eq!(
        client.parse_client_message(&finalize_msg(&zero_cmds)),
        Err(ClientParseError::InvalidCommandCount(0)),
        "cmdCount == 0 must return InvalidCommandCount(0)"
    );

    let mut too_many_cmds = Msg::new(128);
    too_many_cmds.bitstream();
    too_many_cmds.write_long(1);
    too_many_cmds.write_long(11);
    too_many_cmds.write_long(2);
    too_many_cmds.write_byte(CLC_MOVE);
    too_many_cmds.write_byte(i32::try_from(MAX_PACKET_USERCMDS + 1).expect("33 fits i32"));
    assert_eq!(
        client.parse_client_message(&finalize_msg(&too_many_cmds)),
        Err(ClientParseError::InvalidCommandCount(33)),
        "cmdCount > MAX_PACKET_USERCMDS must return InvalidCommandCount(33)"
    );

    let mut bad_op = Msg::new(128);
    bad_op.bitstream();
    bad_op.write_long(1);
    bad_op.write_long(11);
    bad_op.write_long(2);
    bad_op.write_byte(CLC_BAD);
    assert_eq!(
        client.parse_client_message(&finalize_msg(&bad_op)),
        Err(ClientParseError::BadClientCommand(CLC_BAD)),
        "CLC_BAD opcode must return BadClientCommand"
    );

    let mut unknown_op = Msg::new(128);
    unknown_op.bitstream();
    unknown_op.write_long(1);
    unknown_op.write_long(11);
    unknown_op.write_long(2);
    unknown_op.write_byte(99);
    assert_eq!(
        client.parse_client_message(&finalize_msg(&unknown_op)),
        Err(ClientParseError::BadClientCommand(99)),
        "unknown opcode 99 must return BadClientCommand(99)"
    );

    let mut truncated_move = Msg::new(128);
    truncated_move.bitstream();
    truncated_move.write_long(1);
    truncated_move.write_long(11);
    truncated_move.write_long(2);
    truncated_move.write_byte(CLC_MOVE);
    truncated_move.write_byte(4);
    assert_eq!(
        client.parse_client_message(&finalize_msg(&truncated_move)),
        Err(ClientParseError::ReadPastEnd),
        "truncated CLC_MOVE without usercmd bits must return ReadPastEnd"
    );

    assert_eq!(
        client.delta_message, 10,
        "delta_message must stay unchanged after move/opcode errors"
    );
    assert_eq!(
        client.last_client_command, 3,
        "last_client_command must stay unchanged after move/opcode errors"
    );
}

#[test]
fn add_server_command_checks_state_and_length_guards() {
    let mut client = SvClient::new();
    assert_eq!(
        client.add_server_command("print \"too early\""),
        Err(ReliableCommandError::ClientNotReady(ClientState::Free)),
        "Free client should reject add_server_command"
    );

    client.connect(ConnectParams {
        addr: ipv4(203, 0, 113, 88, 27960),
        qport: 333,
        challenge: 4444,
        userinfo: r"\name\Xaero",
        time_ms: 5000,
        compat: ProtocolCompat::Modern,
    });
    assert_eq!(
        client.add_server_command("print \"still connected\""),
        Err(ReliableCommandError::ClientNotReady(ClientState::Connected)),
        "Connected client before gamestate should reject add_server_command"
    );

    let _ = client
        .write_gamestate_message(&[], &[], 0, 1)
        .expect("prime client");
    client.enter_world(None);
    assert_eq!(
        client.state,
        ClientState::Active,
        "enter_world should transition Primed -> Active"
    );

    let huge = "x".repeat(MAX_RELIABLE_COMMAND_LEN + 1);
    assert_eq!(
        client.add_server_command(&huge),
        Err(ReliableCommandError::CommandTooLong {
            len: MAX_RELIABLE_COMMAND_LEN + 1,
            max: MAX_RELIABLE_COMMAND_LEN,
        }),
        "command longer than 1022 bytes should be rejected"
    );
    assert_eq!(
        client.reliable_sequence, 0,
        "rejected oversize command must not bump reliable_sequence"
    );
}

#[test]
fn reliable_command_ring_buffer_wraparound_and_overflow_drop() {
    let mut client = SvClient::new();
    client.connect(ConnectParams {
        addr: ipv4(203, 0, 113, 88, 27960),
        qport: 333,
        challenge: 4444,
        userinfo: r"\name\Xaero",
        time_ms: 5000,
        compat: ProtocolCompat::Modern,
    });
    let _ = client
        .write_gamestate_message(&[], &[], 0, 1)
        .expect("prime client");
    client.enter_world(None);

    // Fill all 64 slots cleanly (seq 1..=64).
    for i in 1..=MAX_RELIABLE_COMMANDS {
        let seq = client
            .add_server_command(&format!("cmd_{i}"))
            .expect("command within 64-slot window should succeed");
        assert_eq!(
            seq,
            i32::try_from(i).expect("i fits i32"),
            "sequence should increment sequentially"
        );
    }
    assert_eq!(
        client.pending_server_commands().len(),
        MAX_RELIABLE_COMMANDS,
        "all 64 commands should be pending"
    );

    // Acknowledge the first 32 commands, then push 32 more (65..=96) to wrap the ring buffer.
    client.reliable_acknowledge = 32;
    for i in 65..=96_i32 {
        let seq = client
            .add_server_command(&format!("cmd_{i}"))
            .expect("wrapped command after ack should succeed");
        assert_eq!(seq, i, "wrapped sequence should match");
    }

    let pending = client.pending_server_commands();
    assert_eq!(
        pending.len(),
        MAX_RELIABLE_COMMANDS,
        "wrapped window should still hold 64 unacknowledged commands (33..=96)"
    );
    assert_eq!(
        pending.first().copied(),
        Some((33, "cmd_33")),
        "oldest unacknowledged command should be cmd_33"
    );
    assert_eq!(
        pending.last().copied(),
        Some((96, "cmd_96")),
        "newest command should be cmd_96"
    );

    let mut out = Msg::new(MAX_MSGLEN);
    out.bitstream();
    client.write_server_commands_to_msg(&mut out);
    assert_eq!(
        client.reliable_sent, 96,
        "write_server_commands_to_msg should update reliable_sent to 96"
    );

    // 65th unacknowledged command triggers overflow protection -> drops client to Zombie.
    assert_eq!(
        client.add_server_command("cmd_97_overflow"),
        Err(ReliableCommandError::Overflow),
        "65th unacknowledged command must trigger ReliableCommandError::Overflow"
    );
    assert_eq!(
        client.state,
        ClientState::Zombie,
        "overflow must drop client to Zombie state"
    );
    assert_eq!(
        client.pending_server_commands(),
        vec![(33, "disconnect \"Server command overflow\"")],
        "overflow drop must reset window to reliable_acknowledge and queue disconnect command"
    );
    assert!(
        client.userinfo.is_empty(),
        "drop_client must clear userinfo"
    );
    assert_eq!(
        client.gamestate_message_num, -1,
        "drop_client must reset gamestate_message_num to -1"
    );
}

#[test]
fn drop_client_zombie_expiry_bot_free_and_ping_calculation() {
    let mut client = SvClient::new();
    client.connect(ConnectParams {
        addr: ipv4(203, 0, 113, 55, 27960),
        qport: 101,
        challenge: 202,
        userinfo: r"\name\Keel",
        time_ms: 1000,
        compat: ProtocolCompat::Modern,
    });
    let _ = client
        .write_gamestate_message(&[], &[], 1, 7)
        .expect("write gamestate");
    client.enter_world(None);

    // Record 3 frames and ack them with 20ms, 40ms, 60ms RTT -> average ping 40ms.
    client.record_sent_frame(1, ClientSnapshot::default(), 1000, 100);
    client.acknowledge_frame(1, 1020);
    client.record_sent_frame(2, ClientSnapshot::default(), 1050, 100);
    client.acknowledge_frame(2, 1090);
    client.record_sent_frame(3, ClientSnapshot::default(), 1100, 100);
    client.acknowledge_frame(3, 1160);
    assert_eq!(
        client.calculate_ping(),
        40,
        "average RTT of 20, 40, 60ms should calculate ping = 40"
    );

    // Explicit drop_client transitions to Zombie and queues disconnect command.
    client.reliable_acknowledge = 10;
    client.reliable_sequence = 15;
    client.drop_client("kicked by admin", 2000);
    assert_eq!(
        client.state,
        ClientState::Zombie,
        "drop_client should transition human client to Zombie"
    );
    assert_eq!(
        client.last_packet_time, 2000,
        "drop_client should stamp last_packet_time with time_ms"
    );
    assert_eq!(
        client.pending_server_commands(),
        vec![(11, "disconnect \"kicked by admin\"")],
        "drop_client should reset reliable_sequence to reliable_acknowledge + 1 and queue disconnect"
    );

    // Calling drop_client a second time on a Zombie client is a no-op.
    client.drop_client("duplicate drop", 2500);
    assert_eq!(
        client.pending_server_commands(),
        vec![(11, "disconnect \"kicked by admin\"")],
        "repeated drop_client on Zombie must be a no-op"
    );
    assert_eq!(
        client.calculate_ping(),
        999,
        "non-Active client ping should report 999"
    );

    // Zombie expiry transitions Zombie -> Free once timeout elapses.
    assert!(
        !client.check_zombie_expiry(3500, 2000),
        "zombie should stay Zombie before zombie_timeout_ms elapses"
    );
    assert_eq!(
        client.state,
        ClientState::Zombie,
        "state should remain Zombie before expiry"
    );
    assert!(
        client.check_zombie_expiry(4001, 2000),
        "zombie should expire after zombie_timeout_ms elapses"
    );
    assert_eq!(
        client.state,
        ClientState::Free,
        "expired zombie must transition to Free"
    );

    // Bot clients report ping 0 while Active and transition straight to Free on drop.
    let mut bot = SvClient::new();
    bot.connect(ConnectParams {
        addr: bot_addr(),
        qport: 0,
        challenge: 0,
        userinfo: r"\name\Crash",
        time_ms: 1000,
        compat: ProtocolCompat::Modern,
    });
    bot.enter_world(None);
    assert_eq!(bot.calculate_ping(), 0, "active bot ping should be 0");
    bot.drop_client("bot removed", 1500);
    assert_eq!(
        bot.state,
        ClientState::Free,
        "dropping a bot should transition directly to Free rather than Zombie"
    );
}
