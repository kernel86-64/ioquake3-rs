use ioq3_cgame::cl_main::{
    CL_DECODE_START, CL_ENCODE_START, CONNECT_HUFF_OFFSET, ClientConnection, ClientError,
    ClientOobEvent, ConnState, MAX_RELIABLE_COMMANDS, NetAddr, OOB_HEADER, PROTOCOL_LEGACY_VERSION,
    PROTOCOL_VERSION, ProtocolMode, RETRANSMIT_TIMEOUT, ServerInfoEntry, build_oob_print,
    cl_netchan_decode, cl_netchan_encode,
};
use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::huffman::huff_decompress;
use ioq3_qcommon::msg::{MAX_STRING_CHARS, Msg};
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdrType, NetChan, NetSrc};
use ioq3_qcommon::q_shared::info_value_for_key;

fn sample_server_addr(last_octet: u8, port: u16) -> NetAddr {
    NetAddr {
        kind: NetAdrType::Ip,
        ip: [192, 168, 1, last_octet],
        ip6: [0; 16],
        port: port.to_be(),
        scope_id: 0,
    }
}

/// Reference mirror of `SV_Netchan_Decode` (`code/server/sv_net_chan.c`) starting at
/// `SV_DECODE_START = 12` to verify bit-exact client-to-server interoperability.
fn sv_netchan_decode_reference(
    payload: &mut [u8],
    challenge: i32,
    server_id: i32,
    message_acknowledge: i32,
    server_cmd: &str,
) {
    const SV_DECODE_START: usize = 12;
    let string = server_cmd.as_bytes();
    let end = string.iter().position(|&b| b == 0).unwrap_or(string.len());
    let string = &string[..end];
    let mut index = 0_usize;
    let mut key = (challenge ^ server_id ^ message_acknowledge).to_le_bytes()[0];
    for (i, slot) in payload.iter_mut().enumerate().skip(SV_DECODE_START) {
        if !string.is_empty() {
            if index >= string.len() {
                index = 0;
            }
            let ch = string[index];
            if ch > 127 || ch == b'%' {
                key ^= b'.' << (i & 1);
            } else {
                key ^= ch << (i & 1);
            }
            index += 1;
        }
        *slot ^= key;
    }
}

/// Reference mirror of `SV_Netchan_Encode` (`code/server/sv_net_chan.c`) starting at
/// `SV_ENCODE_START = 4` to verify bit-exact server-to-client interoperability.
fn sv_netchan_encode_reference(
    payload: &mut [u8],
    challenge: i32,
    outgoing_sequence: i32,
    client_cmd: &str,
) {
    const SV_ENCODE_START: usize = 4;
    if payload.len() < SV_ENCODE_START {
        return;
    }
    let string = client_cmd.as_bytes();
    let end = string.iter().position(|&b| b == 0).unwrap_or(string.len());
    let string = &string[..end];
    let mut index = 0_usize;
    let mut key = (challenge ^ outgoing_sequence).to_le_bytes()[0];
    for (i, slot) in payload.iter_mut().enumerate().skip(SV_ENCODE_START) {
        if !string.is_empty() {
            if index >= string.len() {
                index = 0;
            }
            let ch = string[index];
            if ch > 127 || ch == b'%' {
                key ^= b'.' << (i & 1);
            } else {
                key ^= ch << (i & 1);
            }
            index += 1;
        }
        *slot ^= key;
    }
}

fn decompress_connect_userinfo(packet: &[u8]) -> String {
    assert!(
        packet.len() >= CONNECT_HUFF_OFFSET,
        "connect packet must be at least CONNECT_HUFF_OFFSET bytes"
    );
    assert_eq!(
        &packet[..4],
        &OOB_HEADER,
        "connect packet must start with OOB header"
    );
    assert_eq!(
        &packet[4..12],
        b"connect ",
        "connect packet bytes 4..12 must be uncompressed 'connect '"
    );

    let mut buf = vec![0_u8; MAX_MSGLEN];
    buf[..packet.len()].copy_from_slice(packet);
    let decompressed_len = huff_decompress(&mut buf, MAX_MSGLEN, CONNECT_HUFF_OFFSET, packet.len());
    let mut msg = Msg::from_bytes(&buf[..decompressed_len]);
    msg.begin_reading_oob();
    assert_eq!(
        msg.read_long(),
        -1,
        "decompressed connect packet must begin with -1"
    );
    let line = msg.read_string_line();
    let mut cmd = CmdSystem::new();
    cmd.tokenize_string(Some(line.as_bytes()));
    assert_eq!(
        cmd.argv(0),
        b"connect",
        "decompressed connect command token must be 'connect'"
    );
    String::from_utf8_lossy(cmd.argv(1)).into_owned()
}

fn info_field(info: &str, key: &str) -> String {
    match info_value_for_key(info.as_bytes(), key.as_bytes()) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(err) => panic!("invalid info string for key {key}: {err}"),
    }
}

#[test]
fn cl_netchan_encode_matches_hand_computed_protocol_68_vector() {
    let challenge = 0x1234_5678_i32;
    let server_id = 0x0000_0005_i32;
    let server_message_sequence = 0x0000_000a_i32;
    let server_cmd = "cs 0 \"%hi\"";

    let original: Vec<u8> = vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0xaa, 0xbb, 0xcc, 0xdd];
    let mut encoded = original.clone();
    cl_netchan_encode(
        &mut encoded,
        challenge,
        server_id,
        server_message_sequence,
        server_cmd,
    );

    assert_eq!(
        &encoded[..CL_ENCODE_START],
        &original[..CL_ENCODE_START],
        "first 12 header bytes must not be scrambled by CL_Netchan_Encode"
    );
    assert_eq!(
        &encoded[CL_ENCODE_START..],
        &[0xbe, 0x49, 0x1e, 0x6f],
        "bytes from offset 12 must match hand-computed protocol-68 XOR stream"
    );

    // Server-side SV_Netchan_Decode must recover the original bytes identically.
    sv_netchan_decode_reference(
        &mut encoded,
        challenge,
        server_id,
        server_message_sequence,
        server_cmd,
    );
    assert_eq!(
        encoded, original,
        "SV_Netchan_Decode must exactly invert cl_netchan_encode"
    );
}

#[test]
fn cl_netchan_decode_matches_hand_computed_protocol_68_vector() {
    let challenge = 0x1234_5678_i32;
    let server_id = 0x0bad_f00d_i32;
    let server_message_sequence = 0x0000_000a_i32;
    let reliable_cmd = "say hi";

    let original: Vec<u8> = vec![0x01, 0x00, 0x00, 0x00, 0x11, 0x22, 0x33, 0x44];
    let mut wire = original.clone();
    sv_netchan_encode_reference(&mut wire, challenge, server_message_sequence, reliable_cmd);

    assert_eq!(
        &wire[..CL_DECODE_START],
        &original[..CL_DECODE_START],
        "first 4 header bytes must not be scrambled by SV_Netchan_Encode"
    );
    assert_eq!(
        &wire[CL_DECODE_START..],
        &[0x10, 0xe1, 0x89, 0xbe],
        "bytes from offset 4 must match hand-computed SV_Netchan_Encode stream"
    );

    cl_netchan_decode(
        &mut wire,
        challenge,
        server_id,
        server_message_sequence,
        reliable_cmd,
    );
    assert_eq!(
        wire, original,
        "cl_netchan_decode must exactly invert SV_Netchan_Encode"
    );
}

#[test]
fn cl_netchan_scramble_edge_cases_sanitization_wraparound_and_short_buffers() {
    // 1. Short buffers (<= CL_ENCODE_START / <= CL_DECODE_START) stay untouched.
    let short_encode = vec![1_u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    let mut buf = short_encode.clone();
    cl_netchan_encode(&mut buf, 999, 12, 34, "cs 0 \"test\"");
    assert_eq!(
        buf, short_encode,
        "payload with length == CL_ENCODE_START (12) must remain unchanged"
    );

    let short_decode = vec![9_u8, 8, 7, 6];
    let mut dbuf = short_decode.clone();
    cl_netchan_decode(&mut dbuf, 999, 12, 34, "say hello");
    assert_eq!(
        dbuf, short_decode,
        "payload with length == CL_DECODE_START (4) must remain unchanged"
    );

    // 2. '%' and bytes > 127 are sanitized to '.' identically to C.
    // "é" is 2 UTF-8 bytes (0xc3, 0xa9), both > 127, so "%é" (3 bytes) maps to "...".
    let mut with_special = vec![0x5a_u8; 40];
    let mut with_dots = with_special.clone();
    cl_netchan_encode(&mut with_special, -42, -7, 13, "%\u{00e9}");
    cl_netchan_encode(&mut with_dots, -42, -7, 13, "...");
    assert_eq!(
        with_special, with_dots,
        "'%' and non-ASCII bytes > 127 must map to '.' during key scheduling"
    );

    // 3. Embedded NUL truncates the key string like a C string.
    let mut with_nul = vec![0x33_u8; 32];
    let mut truncated = with_nul.clone();
    cl_netchan_decode(&mut with_nul, -100, 0, 55, "abc\0ignored");
    cl_netchan_decode(&mut truncated, -100, 0, 55, "abc");
    assert_eq!(
        with_nul, truncated,
        "embedded NUL byte must terminate the key command string"
    );

    // 4. Empty command string XORs every byte past start with constant initial key.
    let mut empty_enc = vec![0x00_u8; 20];
    cl_netchan_encode(&mut empty_enc, 0x0000_0055, 0x0000_000f, 0x0000_0003, "");
    let expected_key = 0x55_u8 ^ 0x0f ^ 0x03;
    assert_eq!(
        &empty_enc[..CL_ENCODE_START],
        &[0_u8; CL_ENCODE_START],
        "header bytes must remain zero with empty server_cmd"
    );
    assert_eq!(
        &empty_enc[CL_ENCODE_START..],
        &[expected_key; 8],
        "empty server_cmd must apply constant initial key across payload"
    );
    // Double application round-trips back to zeros.
    cl_netchan_encode(&mut empty_enc, 0x0000_0055, 0x0000_000f, 0x0000_0003, "");
    assert_eq!(
        empty_enc,
        vec![0_u8; 20],
        "cl_netchan_encode must be its own inverse"
    );

    // 5. Long payload wraparound round-trip for decode with negative challenge.
    let original_long: Vec<u8> = (0_u8..96).collect();
    let mut long_buf = original_long.clone();
    cl_netchan_decode(&mut long_buf, -987_654, 123, 456_789, "ab");
    assert_ne!(
        &long_buf[CL_DECODE_START..],
        &original_long[CL_DECODE_START..],
        "cl_netchan_decode must modify bytes starting at CL_DECODE_START"
    );
    cl_netchan_decode(&mut long_buf, -987_654, 123, 456_789, "ab");
    assert_eq!(
        long_buf, original_long,
        "cl_netchan_decode must round-trip cleanly across command wraparound"
    );
}

fn assert_legacy_connect_userinfo(connect_pkt: &[u8], expected_challenge: i32, qport: u16) {
    let userinfo = decompress_connect_userinfo(connect_pkt);
    assert_eq!(
        info_field(&userinfo, "name"),
        "Visor",
        "connect userinfo must preserve caller name"
    );
    assert_eq!(
        info_field(&userinfo, "rate"),
        "25000",
        "connect userinfo must preserve caller rate"
    );
    assert_eq!(
        info_field(&userinfo, "protocol"),
        PROTOCOL_LEGACY_VERSION.to_string(),
        "legacy handshake must send protocol 68"
    );
    assert_eq!(
        info_field(&userinfo, "qport"),
        qport.to_string(),
        "connect userinfo must include qport"
    );
    assert_eq!(
        info_field(&userinfo, "challenge"),
        expected_challenge.to_string(),
        "connect userinfo must include server challenge"
    );
}

fn assert_live_legacy_netchan(conn: &mut ClientConnection, server: NetAddr, challenge: i32) {
    let Some(client_chan) = conn.netchan.as_mut() else {
        panic!("Netchan must be initialized on Connected");
    };
    assert!(
        client_chan.compat,
        "legacy protocol-68 Netchan must enable compat mode"
    );
    assert_eq!(
        client_chan.challenge, challenge,
        "Netchan challenge must match handshake challenge"
    );
    assert_eq!(
        client_chan.qport, 41234,
        "Netchan qport must match qport sent in connect"
    );
    assert_eq!(
        client_chan.remote_address, server,
        "Netchan remote_address must equal server address"
    );

    let mut sent_datagrams: Vec<Vec<u8>> = Vec::new();
    let transmit_res = client_chan.transmit(6, b"hello!", 7350, &mut |_src, data, _to| {
        sent_datagrams.push(data.to_vec());
    });
    assert!(transmit_res.is_ok(), "Netchan transmit must succeed");
    assert_eq!(
        sent_datagrams.len(),
        1,
        "small Netchan payload must transmit in a single datagram"
    );

    let mut server_chan = NetChan::new();
    server_chan.setup(
        NetSrc::Server,
        sample_server_addr(20, 27961),
        41234,
        challenge,
        true,
    );
    let mut incoming = Msg::from_packet(&sent_datagrams[0], MAX_MSGLEN);
    assert!(
        server_chan.process(&mut incoming),
        "server NetChan must accept datagram transmitted by client Netchan"
    );
}

fn assert_getchallenge_and_resend(conn: &mut ClientConnection, server: NetAddr) {
    let getchallenge_pkt = conn.begin_connect(server, 1000);
    assert_eq!(
        conn.state,
        ConnState::Challenging,
        "begin_connect must transition to Challenging"
    );
    assert_eq!(
        conn.server_addr,
        Some(server),
        "begin_connect must record server address"
    );
    assert_eq!(
        conn.connect_packet_count, 1,
        "begin_connect must count initial getchallenge packet"
    );
    assert_eq!(
        &getchallenge_pkt[..4],
        &OOB_HEADER,
        "getchallenge must carry 0xffffffff OOB prefix"
    );
    let gc_text = String::from_utf8_lossy(&getchallenge_pkt[4..]);
    assert!(
        gc_text.starts_with("getchallenge "),
        "initial packet must be getchallenge, got: {gc_text}"
    );
    assert!(
        conn.check_for_resend(1000 + RETRANSMIT_TIMEOUT - 1, "\\name\\Visor", 41234)
            .is_none(),
        "must not retransmit getchallenge before RETRANSMIT_TIMEOUT"
    );
    let resent_gc = conn.check_for_resend(1000 + RETRANSMIT_TIMEOUT, "\\name\\Visor", 41234);
    assert_eq!(
        resent_gc.as_deref(),
        Some(getchallenge_pkt.as_slice()),
        "retransmitted getchallenge at RETRANSMIT_TIMEOUT must match initial packet"
    );
    assert_eq!(
        conn.connect_packet_count, 2,
        "retransmit must increment connect_packet_count"
    );
}

#[test]
fn full_legacy_protocol_68_connection_handshake_netchan_and_disconnect() {
    let server = sample_server_addr(10, 27960);
    let mut conn = ClientConnection::new();
    assert_eq!(
        conn.state,
        ConnState::Disconnected,
        "fresh connection must start Disconnected"
    );

    // 1-2. begin_connect -> Challenging + getchallenge resend timing.
    assert_getchallenge_and_resend(&mut conn, server);

    // 3. challengeResponse (legacy 1-arg protocol-68 format) -> Connecting.
    let challenge_pkt = build_oob_print("challengeResponse 424242");
    assert_eq!(
        conn.handle_oob_packet(&challenge_pkt, server, 4200),
        Some(ClientOobEvent::ChallengeResponse(424_242)),
        "challengeResponse must yield ChallengeResponse(424_242)"
    );
    assert_eq!(
        conn.state,
        ConnState::Connecting,
        "challengeResponse must advance state to Connecting"
    );
    assert_eq!(
        conn.challenge, 424_242,
        "challengeResponse must store server challenge"
    );
    assert_eq!(
        conn.protocol_mode(),
        ProtocolMode::Legacy68,
        "1-arg challengeResponse must select Legacy68 compat mode"
    );

    // 4. First check_for_resend in Connecting fires immediately with Huffman-compressed connect.
    let connect_pkt = conn
        .check_for_resend(4200, "\\name\\Visor\\rate\\25000", 41234)
        .expect("first connect packet must fire immediately after challengeResponse");
    assert_eq!(
        conn.connect_packet_count, 1,
        "first connect attempt must set connect_packet_count to 1"
    );
    assert_legacy_connect_userinfo(&connect_pkt, 424_242, 41234);

    assert!(
        conn.check_for_resend(4200 + RETRANSMIT_TIMEOUT - 1, "\\name\\Visor", 41234)
            .is_none(),
        "must not retransmit connect before RETRANSMIT_TIMEOUT"
    );
    assert!(
        conn.check_for_resend(4200 + RETRANSMIT_TIMEOUT, "\\name\\Visor", 41234)
            .is_some(),
        "must retransmit connect at RETRANSMIT_TIMEOUT"
    );

    // 5. connectResponse -> Connected with live Netchan.
    let connect_resp = build_oob_print("connectResponse");
    assert_eq!(
        conn.handle_oob_packet(&connect_resp, server, 7300),
        Some(ClientOobEvent::ConnectResponse),
        "connectResponse must yield ConnectResponse event"
    );
    assert_eq!(
        conn.state,
        ConnState::Connected,
        "connectResponse must advance state to Connected"
    );
    assert!(
        conn.check_for_resend(15000, "\\name\\Visor", 41234)
            .is_none(),
        "check_for_resend must be idle once Connected"
    );
    assert_live_legacy_netchan(&mut conn, server, 424_242);

    // 6. disconnect -> emits "disconnect" reliable command and resets to Disconnected.
    assert_eq!(
        conn.disconnect().as_deref(),
        Some("disconnect"),
        "disconnect while Connected must emit 'disconnect' command"
    );
    assert_eq!(
        conn.state,
        ConnState::Disconnected,
        "disconnect must reset state to Disconnected"
    );
    assert!(
        conn.netchan.is_none(),
        "disconnect must drop active Netchan"
    );
    assert!(
        conn.server_addr.is_none(),
        "disconnect must clear server_addr"
    );
    assert_eq!(conn.challenge, 0, "disconnect must zero challenge");
    assert_eq!(
        conn.disconnect(),
        None,
        "second disconnect while Disconnected must emit None"
    );
}

#[test]
fn ioq3_protocol_71_handshake_validates_challenges_and_source_addresses() {
    let server = sample_server_addr(50, 27960);
    let rogue = sample_server_addr(99, 27960);
    let mut conn = ClientConnection::new();

    let gc_pkt = conn.begin_connect(server, 500);
    let client_challenge = conn.challenge;
    let gc_str = String::from_utf8_lossy(&gc_pkt[4..]);
    assert!(
        gc_str.contains(&client_challenge.to_string()),
        "getchallenge packet must contain client challenge"
    );

    // Spoofed challengeResponse with wrong client challenge must be rejected in ioq3 protocol 71.
    let bad_echo = build_oob_print(&format!(
        "challengeResponse 111111 {} {PROTOCOL_VERSION}",
        client_challenge.wrapping_add(1)
    ));
    assert_eq!(
        conn.handle_oob_packet(&bad_echo, server, 550),
        None,
        "challengeResponse with mismatched client challenge must be ignored"
    );
    assert_eq!(
        conn.state,
        ConnState::Challenging,
        "rejected challengeResponse must leave state in Challenging"
    );

    // Valid ioq3 protocol-71 challengeResponse advances to Connecting with ProtocolMode::Ioq3.
    let good_cr = build_oob_print(&format!(
        "challengeResponse -77777 {client_challenge} {PROTOCOL_VERSION}"
    ));
    assert_eq!(
        conn.handle_oob_packet(&good_cr, server, 600),
        Some(ClientOobEvent::ChallengeResponse(-77777)),
        "valid ioq3 challengeResponse must accept negative server challenge"
    );
    assert_eq!(
        conn.protocol_mode(),
        ProtocolMode::Ioq3,
        "matching PROTOCOL_VERSION must select ProtocolMode::Ioq3"
    );

    let connect_pkt = conn
        .check_for_resend(600, "\\name\\Sarge", 30001)
        .expect("connect packet must be emitted in Connecting state");
    let userinfo = decompress_connect_userinfo(&connect_pkt);
    assert_eq!(
        info_field(&userinfo, "protocol"),
        PROTOCOL_VERSION.to_string(),
        "ioq3 handshake must advertise PROTOCOL_VERSION (71)"
    );
    assert_eq!(
        info_field(&userinfo, "challenge"),
        "-77777",
        "connect packet must carry negative server challenge"
    );

    // connectResponse from rogue address, missing challenge, or wrong challenge must be ignored.
    let rogue_resp = build_oob_print("connectResponse -77777");
    assert_eq!(
        conn.handle_oob_packet(&rogue_resp, rogue, 650),
        None,
        "connectResponse from wrong address must be ignored"
    );
    let missing_challenge = build_oob_print("connectResponse");
    assert_eq!(
        conn.handle_oob_packet(&missing_challenge, server, 660),
        None,
        "ioq3 protocol-71 connectResponse without challenge must be ignored"
    );
    let wrong_challenge = build_oob_print("connectResponse 12345");
    assert_eq!(
        conn.handle_oob_packet(&wrong_challenge, server, 670),
        None,
        "ioq3 protocol-71 connectResponse with wrong challenge must be ignored"
    );
    assert_eq!(
        conn.state,
        ConnState::Connecting,
        "rejected connectResponse must keep state in Connecting"
    );

    // Valid connectResponse completes handshake and sets compat = false on Netchan.
    let valid_resp = build_oob_print("connectResponse -77777");
    assert_eq!(
        conn.handle_oob_packet(&valid_resp, server, 700),
        Some(ClientOobEvent::ConnectResponse),
        "valid ioq3 connectResponse must succeed"
    );
    assert_eq!(
        conn.state,
        ConnState::Connected,
        "valid connectResponse must transition to Connected"
    );
    let chan = conn
        .netchan
        .as_ref()
        .expect("Netchan must be present when Connected");
    assert!(
        !chan.compat,
        "ioq3 protocol-71 Netchan must have compat == false"
    );

    // Duplicate connectResponse once Connected must be ignored.
    assert_eq!(
        conn.handle_oob_packet(&valid_resp, server, 750),
        None,
        "duplicate connectResponse must be ignored"
    );
}

#[test]
fn oob_edge_cases_disconnect_print_unknown_and_demo_playback_guard() {
    let server = sample_server_addr(12, 27960);
    let stranger = sample_server_addr(88, 27960);
    let mut conn = ClientConnection::new();

    // Non-OOB packets (missing 0xffffffff header) return None.
    assert_eq!(
        conn.handle_oob_packet(&[0x01, 0x00, 0x00, 0x00, b'p'], server, 100),
        None,
        "sequenced packet without OOB header must return None"
    );
    assert_eq!(
        conn.handle_oob_packet(&[0xff, 0xff], server, 100),
        None,
        "runt packet shorter than 4 bytes must return None"
    );

    let _ = conn.begin_connect(server, 100);

    // Demo playback disables resend even in Challenging state.
    conn.demo_playing = true;
    assert!(
        conn.check_for_resend(5000, "\\name\\Demo", 1234).is_none(),
        "check_for_resend must suppress packets during demo playback"
    );
    conn.demo_playing = false;

    // Print packet from server updates server_message and returns Print event.
    let print_pkt = build_oob_print("print\nServer is full.\n");
    assert_eq!(
        conn.handle_oob_packet(&print_pkt, server, 200),
        Some(ClientOobEvent::Print(String::from("Server is full.\n"))),
        "print OOB must parse message body after newline"
    );
    assert_eq!(
        conn.server_message(),
        "Server is full.\n",
        "print OOB from current server must update server_message"
    );

    // Unknown OOB command yields Unknown(header_line).
    let unknown_pkt = build_oob_print("mysteryCmd foo bar");
    assert_eq!(
        conn.handle_oob_packet(&unknown_pkt, server, 210),
        Some(ClientOobEvent::Unknown(String::from("mysteryCmd foo bar"))),
        "unrecognized OOB command must yield Unknown"
    );

    // Spoofed disconnect from stranger is ignored while talking to server.
    let disconnect_pkt = build_oob_print("disconnect \"Server shutting down\"");
    assert_eq!(
        conn.handle_oob_packet(&disconnect_pkt, stranger, 220),
        None,
        "disconnect OOB from unexpected address must be ignored"
    );
    assert_eq!(
        conn.state,
        ConnState::Challenging,
        "spoofed disconnect must not alter state"
    );

    // Genuine disconnect OOB from current server resets connection to Disconnected.
    assert_eq!(
        conn.handle_oob_packet(&disconnect_pkt, server, 230),
        Some(ClientOobEvent::Disconnect(String::from(
            "Server shutting down"
        ))),
        "disconnect OOB from server must return Disconnect event with reason"
    );
    assert_eq!(
        conn.state,
        ConnState::Disconnected,
        "server disconnect OOB must reset state to Disconnected"
    );
}

#[test]
fn challenge_response_proxy_handoff_and_cinematic_disconnect() {
    let initial = sample_server_addr(10, 27960);
    let proxy = sample_server_addr(11, 27961);
    let mut conn = ClientConnection::new();
    let _ = conn.begin_connect(initial, 100);
    let client_challenge = conn.challenge;

    // Legacy challengeResponse from another address without matching client challenge is rejected.
    let spoofed = build_oob_print("challengeResponse 5555");
    assert_eq!(
        conn.handle_oob_packet(&spoofed, proxy, 150),
        None,
        "unverified challengeResponse from different address must be rejected"
    );

    // Proxy handoff carrying the matching client challenge succeeds and updates server_addr.
    let handoff = build_oob_print(&format!(
        "challengeResponse 5555 {client_challenge} {PROTOCOL_LEGACY_VERSION}"
    ));
    assert_eq!(
        conn.handle_oob_packet(&handoff, proxy, 160),
        Some(ClientOobEvent::ChallengeResponse(5555)),
        "proxy handoff with matching client challenge must succeed"
    );
    assert_eq!(
        conn.server_addr,
        Some(proxy),
        "proxy handoff must update server_addr to responding host"
    );

    // Cinematic state is not connected to a server and does not emit reliable disconnect.
    conn.state = ConnState::Cinematic;
    assert_eq!(
        conn.disconnect(),
        None,
        "disconnect from Cinematic must not emit reliable server disconnect"
    );
    assert_eq!(
        conn.state,
        ConnState::Disconnected,
        "disconnect from Cinematic must reset to Disconnected"
    );
}

#[test]
fn reliable_command_ring_buffer_overflow_protection_and_ack_advancement() {
    let mut conn = ClientConnection::new();
    assert!(
        conn.unacknowledged_reliable_commands().is_empty(),
        "fresh connection must have zero unacknowledged commands"
    );

    for i in 1..=MAX_RELIABLE_COMMANDS {
        let seq = conn
            .add_reliable_command(&format!("say msg-{i}"))
            .expect("adding within 64-slot window must succeed");
        assert_eq!(
            seq,
            i32::try_from(i).expect("slot index fits in i32"),
            "reliable sequence must increment sequentially"
        );
    }

    assert_eq!(
        conn.add_reliable_command("say overflow"),
        Err(ClientError::ReliableCommandOverflow),
        "65th unacknowledged command must trigger ReliableCommandOverflow"
    );
    assert_eq!(
        conn.reliable_sequence, 64,
        "overflow must not advance reliable_sequence"
    );
    let pending = conn.unacknowledged_reliable_commands();
    assert_eq!(
        pending.first().copied(),
        Some((1, "say msg-1")),
        "overflow must not overwrite unacknowledged command #1"
    );
    assert_eq!(
        pending.last().copied(),
        Some((64, "say msg-64")),
        "overflow must keep command #64 intact"
    );

    conn.acknowledge_reliable(10);
    conn.acknowledge_reliable(4);
    assert_eq!(
        conn.reliable_acknowledge, 10,
        "acknowledge_reliable must advance monotonically and ignore stale acks"
    );

    for i in 65..=74_i32 {
        let seq = conn
            .add_reliable_command(&format!("wrap-{i}"))
            .expect("freed slots must accept new commands after ack");
        assert_eq!(seq, i, "wrapped sequence number must equal {i}");
    }
    assert_eq!(
        conn.add_reliable_command("wrap-overflow"),
        Err(ClientError::ReliableCommandOverflow),
        "ring must again reject once 64 commands are unacknowledged"
    );

    let wrapped = conn.unacknowledged_reliable_commands();
    assert_eq!(
        wrapped.len(),
        MAX_RELIABLE_COMMANDS,
        "wrapped window must report 64 unacknowledged commands"
    );
    assert_eq!(
        wrapped.first().copied(),
        Some((11, "say msg-11")),
        "first entry in wrapped window must be #11"
    );
    assert_eq!(
        wrapped.last().copied(),
        Some((74, "wrap-74")),
        "last entry in wrapped window must be #74"
    );

    conn.acknowledge_reliable(999);
    assert_eq!(
        conn.reliable_acknowledge, 74,
        "ack past reliable_sequence must clamp to reliable_sequence"
    );
    assert!(
        conn.unacknowledged_reliable_commands().is_empty(),
        "no commands should remain unacknowledged after full ack"
    );
}

#[test]
fn reliable_command_truncates_oversized_strings_safely() {
    let mut conn = ClientConnection::new();
    let huge_cmd = "x".repeat(MAX_STRING_CHARS + 200);
    let seq = conn
        .add_reliable_command(&huge_cmd)
        .expect("oversized command should be truncated rather than fail");
    let (_, stored) = conn.unacknowledged_reliable_commands()[0];
    assert_eq!(seq, 1, "first reliable command sequence must be 1");
    assert_eq!(
        stored.len(),
        MAX_STRING_CHARS - 1,
        "reliable command must truncate to MAX_STRING_CHARS - 1 like Q_strncpyz"
    );
}

#[test]
fn info_response_and_status_response_server_browser_parsing() {
    let mut conn = ClientConnection::new();
    let lan_server = sample_server_addr(42, 27960);

    // 1. infoResponse with full fields.
    let info_payload = build_oob_print(
        "infoResponse\n\\challenge\\xyz\\gamename\\Quake3Arena\\protocol\\68\\hostname\\^1Rocket Arena LAN\\mapname\\q3dm17\\clients\\6\\sv_maxclients\\16\\gametype\\3\\pure\\1\\punkbuster\\1\\ping\\24",
    );
    let event = conn.handle_oob_packet(&info_payload, lan_server, 1200);
    assert_eq!(
        event,
        Some(ClientOobEvent::InfoResponse(ServerInfoEntry {
            addr: lan_server,
            hostname: String::from("^1Rocket Arena LAN"),
            map_name: String::from("q3dm17"),
            clients: 6,
            max_clients: 16,
            game_type: 3,
            ping: 24,
            pure: true,
            punkbuster: true,
        })),
        "infoResponse must parse all server browser fields accurately"
    );

    // 2. infoResponse with minimal fields defaults ping to -1 and booleans to false.
    let minimal_info = build_oob_print(
        "infoResponse\n\\hostname\\Bare Q3\\mapname\\q3tourney2\\clients\\0\\sv_maxclients\\2",
    );
    let minimal_event = conn.handle_oob_packet(&minimal_info, lan_server, 1250);
    assert_eq!(
        minimal_event,
        Some(ClientOobEvent::InfoResponse(ServerInfoEntry {
            addr: lan_server,
            hostname: String::from("Bare Q3"),
            map_name: String::from("q3tourney2"),
            clients: 0,
            max_clients: 2,
            game_type: 0,
            ping: -1,
            pure: false,
            punkbuster: false,
        })),
        "minimal infoResponse must default ping to -1 and omitted flags to false"
    );

    // 3. statusResponse with serverinfo line and multiple player lines.
    let status_info = "\\sv_hostname\\DM17 24/7\\mapname\\q3dm17\\sv_maxclients\\12\\g_gametype\\0\\sv_pure\\1\\sv_punkbuster\\0";
    let status_payload = build_oob_print(&format!(
        "statusResponse\n{status_info}\n15 42 \"^2Sarge\"\n-2 110 \"Major Doom\"\n0 0 \"Anarki\"\n"
    ));
    let status_event = conn.handle_oob_packet(&status_payload, lan_server, 1300);
    let expected_players = vec![
        (15, 42, String::from("^2Sarge")),
        (-2, 110, String::from("Major Doom")),
        (0, 0, String::from("Anarki")),
    ];
    assert_eq!(
        status_event,
        Some(ClientOobEvent::StatusResponse {
            info: String::from(status_info),
            players: expected_players.clone(),
        }),
        "statusResponse must parse serverinfo line and all (score, ping, name) player lines"
    );

    // ServerInfoEntry::from_status_response derives browser entry including player count.
    let browser_entry =
        ServerInfoEntry::from_status_response(lan_server, status_info, &expected_players, 35);
    assert_eq!(
        browser_entry,
        ServerInfoEntry {
            addr: lan_server,
            hostname: String::from("DM17 24/7"),
            map_name: String::from("q3dm17"),
            clients: 3,
            max_clients: 12,
            game_type: 0,
            ping: 35,
            pure: true,
            punkbuster: false,
        },
        "ServerInfoEntry::from_status_response must map sv_* keys and derive client count"
    );
}

#[test]
fn conn_state_discriminants_and_ordering() {
    let all_states = [
        (0, ConnState::Uninitialized),
        (1, ConnState::Disconnected),
        (2, ConnState::Authorizing),
        (3, ConnState::Connecting),
        (4, ConnState::Challenging),
        (5, ConnState::Connected),
        (6, ConnState::Loading),
        (7, ConnState::Primed),
        (8, ConnState::Active),
        (9, ConnState::Cinematic),
    ];
    for (raw, expected) in all_states {
        assert_eq!(
            ConnState::try_from(raw),
            Ok(expected),
            "ConnState::try_from({raw}) must match C connstate_t discriminant"
        );
    }
    assert_eq!(
        ConnState::try_from(-1),
        Err(-1),
        "negative ConnState discriminant must return Err"
    );
    assert_eq!(
        ConnState::try_from(10),
        Err(10),
        "out-of-range ConnState discriminant must return Err"
    );
    assert!(
        ConnState::Connected > ConnState::Challenging
            && ConnState::Connected > ConnState::Connecting
            && ConnState::Active > ConnState::Connected,
        "ConnState ordering must preserve C CA_CONNECTED threshold semantics"
    );
}
