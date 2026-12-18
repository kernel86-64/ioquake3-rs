//! Unit and integration tests for `ioq3_server::sv_main`.

use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::net::{FRAGMENT_SIZE, MAX_MSGLEN, NetAdr, NetAdrType, NetChan, NetSrc};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_server::sv_main::{
    AddressRateLimiter, DEFAULT_MAX_FRAME_MSEC, DEFAULT_SV_FPS, DEFAULT_SV_TIMEOUT_SECS,
    DEFAULT_SV_ZOMBIETIME_SECS, HEARTBEAT_FOR_MASTER, LEGACY_HEARTBEAT_FOR_MASTER,
    MASTER_HEARTBEAT_MSEC, MAX_OOB_CHALLENGE_LEN, MAX_PING_MS, OOB_ADDR_RATE_BURST,
    OOB_ADDR_RATE_PERIOD_MS, OOB_HEADER, OobRequest, RateBucket, RateDecision, RateMsecParams,
    SV_DECODE_START, SV_ENCODE_START, SV_TIME_WRAP_THRESHOLD_MS, SV_TIMEOUT_GRACE_FRAMES,
    ServerFrameTimer, ServerInfo, StatusPlayer, SvNetchanQueue, TimeoutStatus,
    format_heartbeat_packet, format_info_response, format_oob_connect_packet, format_oob_packet,
    format_status_response, is_oob_packet, parse_oob_packet, sv_calc_ping, sv_expand_newlines,
    sv_netchan_decode, sv_netchan_decode_bytes, sv_netchan_encode, sv_netchan_encode_bytes,
    sv_rate_msec, svc_hash_for_address,
};

fn ipv4(octets: [u8; 4], port: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip,
        ip: octets,
        port,
        ..NetAdr::default()
    }
}

fn ipv6(octets: [u8; 16], port: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip6,
        ip6: octets,
        port,
        ..NetAdr::default()
    }
}

// ============================================================================
// Protocol-68 Netchan Scrambling Tests
// ============================================================================

#[test]
fn netchan_encode_matches_c_reference_vector() {
    // Hand-verified against `SV_Netchan_Encode` in `code/server/sv_net_chan.c`:
    // challenge = 0x1234_5678, outgoing_sequence = 5, cmd = "ab%"
    // initial key = 0x78 ^ 0x05 = 0x7d
    let mut payload = [
        0x10_u8, 0x20, 0x30, 0x40, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
    ];
    let original = payload;

    sv_netchan_encode(&mut payload, 0x1234_5678, 5, "ab%");
    assert_eq!(
        payload,
        [0x10, 0x20, 0x30, 0x40, 0x1d, 0xda, 0xf5, 0x30, 0x53, 0x0c],
        "SV_Netchan_Encode output must match C protocol-68 byte-for-byte"
    );

    // XOR scrambling is involutive (matches CL_Netchan_Decode on payload slice).
    sv_netchan_encode(&mut payload, 0x1234_5678, 5, "ab%");
    assert_eq!(
        payload, original,
        "re-applying sv_netchan_encode with identical state must restore original bytes"
    );
}

#[test]
fn netchan_decode_matches_c_reference_vector() {
    // Hand-verified against `SV_Netchan_Decode` in `code/server/sv_net_chan.c`:
    // challenge = 0x1122_3344, server_id = 0xaa, message_ack = 0x0f, cmd = "hié"
    // UTF-8 'é' = [0xc3, 0xa9], both > 127 -> both sanitized to '.' (0x2e)
    let mut payload = [
        0_u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4,
    ];
    let original = payload;

    sv_netchan_decode(&mut payload, 0x1122_3344, 0xaa, 0x0f, "hié");
    assert_eq!(
        &payload[..SV_DECODE_START],
        &original[..SV_DECODE_START],
        "first 12 header bytes must stay unscrambled"
    );
    assert_eq!(
        &payload[SV_DECODE_START..],
        &[0x29, 0xfa, 0xd7, 0x8a, 0xe5],
        "SV_Netchan_Decode output must match C protocol-68 byte-for-byte"
    );

    // Symmetric round-trip (matches CL_Netchan_Encode <-> SV_Netchan_Decode).
    sv_netchan_decode(&mut payload, 0x1122_3344, 0xaa, 0x0f, "hié");
    assert_eq!(
        payload, original,
        "re-applying sv_netchan_decode with identical state must restore original bytes"
    );
}

#[test]
fn netchan_scramble_symmetry_and_edge_cases() {
    let cases = [
        ("", 0_i32, 0_i32, 0_i32),
        ("a", -1_i32, 1_i32, -42_i32),
        ("score", 0x7fff_ffff_i32, 42_i32, 999_i32),
        (
            "say \"hello %s!\"",
            i32::MIN,
            0x0102_0304_i32,
            0x0a0b_0c0d_i32,
        ),
        ("cmd\0ignored_tail", 12345_i32, 77_i32, 88_i32),
    ];

    for (cmd, challenge, server_id, ack) in cases {
        let original: Vec<u8> = (0_u8..64_u8).collect();

        let mut enc = original.clone();
        sv_netchan_encode(&mut enc, challenge, ack, cmd);
        assert_eq!(
            &enc[..SV_ENCODE_START],
            &original[..SV_ENCODE_START],
            "encode must preserve first 4 bytes for cmd={cmd:?}"
        );
        if (challenge ^ ack).to_le_bytes()[0] != 0 || !cmd.is_empty() {
            assert_ne!(
                &enc[SV_ENCODE_START..],
                &original[SV_ENCODE_START..],
                "encode should scramble payload for non-zero key/cmd={cmd:?}"
            );
        }
        sv_netchan_encode(&mut enc, challenge, ack, cmd);
        assert_eq!(enc, original, "encode round-trip failed for cmd={cmd:?}");

        let mut dec = original.clone();
        sv_netchan_decode(&mut dec, challenge, server_id, ack, cmd);
        assert_eq!(
            &dec[..SV_DECODE_START],
            &original[..SV_DECODE_START],
            "decode must preserve first 12 bytes for cmd={cmd:?}"
        );
        sv_netchan_decode(&mut dec, challenge, server_id, ack, cmd);
        assert_eq!(dec, original, "decode round-trip failed for cmd={cmd:?}");
    }

    // Embedded NUL stops command scanning, matching C NUL-terminated strings.
    let mut with_nul = vec![0x55_u8; 24];
    let mut without_nul = with_nul.clone();
    sv_netchan_encode(&mut with_nul, 99, 7, "abc\0xyz");
    sv_netchan_encode(&mut without_nul, 99, 7, "abc");
    assert_eq!(
        with_nul, without_nul,
        "command bytes after NUL must not affect XOR key"
    );

    // Non-UTF-8 raw bytes > 127 sanitize identically to '.'.
    let mut raw_high = vec![0x33_u8; 20];
    let mut dots = raw_high.clone();
    sv_netchan_encode_bytes(&mut raw_high, 50, 3, &[0x80, 0xff, b'%']);
    sv_netchan_encode_bytes(&mut dots, 50, 3, b"...");
    assert_eq!(
        raw_high, dots,
        "high bytes and '%' must both sanitize to '.'"
    );

    let mut dec_high = vec![0x44_u8; 24];
    let mut dec_dots = dec_high.clone();
    sv_netchan_decode_bytes(&mut dec_high, 50, 10, 3, &[0x81, b'%']);
    sv_netchan_decode_bytes(&mut dec_dots, 50, 10, 3, b"..");
    assert_eq!(
        dec_high, dec_dots,
        "decode_bytes high bytes and '%' must sanitize to '.'"
    );
}

#[test]
fn netchan_short_packets_are_safe_noops() {
    for len in 0..=SV_ENCODE_START {
        let original: Vec<u8> = (0..len)
            .map(|i| u8::try_from(i + 1).expect("small length"))
            .collect();
        let mut buf = original.clone();
        sv_netchan_encode(&mut buf, 1234, 56, "status");
        assert_eq!(
            buf, original,
            "sv_netchan_encode must not modify payloads of length {len}"
        );
    }

    for len in 0..=SV_DECODE_START {
        let original: Vec<u8> = (0..len)
            .map(|i| u8::try_from(i + 1).expect("small length"))
            .collect();
        let mut buf = original.clone();
        sv_netchan_decode(&mut buf, 1234, 56, 78, "print \"hi\"");
        assert_eq!(
            buf, original,
            "sv_netchan_decode must not modify payloads of length {len}"
        );
    }
}

#[test]
fn sv_netchan_queue_buffers_behind_fragments_in_order() {
    let remote = ipv4([127, 0, 0, 1], 27961);
    let mut server_chan = NetChan::new();
    server_chan.setup(NetSrc::Server, remote, 4321, 0x55aa, true);

    let mut queue = SvNetchanQueue::new();
    let mut sent_datagrams: Vec<Vec<u8>> = Vec::new();

    // Build an oversized message (> FRAGMENT_SIZE) so NetChan fragments it.
    let mut large = Msg::new_oob(MAX_MSGLEN);
    large.write_long(1); // reliableAcknowledge
    let body = vec![0xab_u8; FRAGMENT_SIZE + 200];
    large.write_data(&body);

    queue
        .transmit(&mut server_chan, &large, "cmd1", 100, &mut |_, data, _| {
            sent_datagrams.push(data.to_vec());
        })
        .expect("large transmit");
    assert!(
        server_chan.unsent_fragments,
        "large message must enter fragmented send state"
    );
    assert_eq!(sent_datagrams.len(), 1, "first fragment sent immediately");

    // Queue a second small message while the first is still fragmenting (bug #462).
    let mut second = Msg::new_oob(256);
    second.write_long(2);
    second.write_data(b"queued_snapshot");
    queue
        .transmit(&mut server_chan, &second, "cmd2", 110, &mut |_, data, _| {
            sent_datagrams.push(data.to_vec());
        })
        .expect("queued transmit");
    assert_eq!(queue.len(), 1, "second message must wait in queue");
    assert_eq!(
        sent_datagrams.len(),
        1,
        "queued message must not transmit before remaining fragments"
    );

    // Flush remaining fragment of first message, then pop and transmit queued message.
    let sent_frag = queue
        .transmit_next_fragment(&mut server_chan, 120, &mut |_, data, _| {
            sent_datagrams.push(data.to_vec());
        })
        .expect("second fragment");
    assert!(sent_frag, "second fragment should transmit");
    assert!(
        !server_chan.unsent_fragments,
        "first message fragments completed"
    );
    assert_eq!(queue.len(), 1, "queued message still pending next slot");

    let sent_queued = queue
        .transmit_next_fragment(&mut server_chan, 130, &mut |_, data, _| {
            sent_datagrams.push(data.to_vec());
        })
        .expect("queued pop");
    assert!(sent_queued, "queued message should transmit");
    assert!(queue.is_empty(), "queue must now be empty");
    assert_eq!(
        sent_datagrams.len(),
        3,
        "two fragments + one queued datagram"
    );

    let idle = queue
        .transmit_next_fragment(&mut server_chan, 140, &mut |_, data, _| {
            sent_datagrams.push(data.to_vec());
        })
        .expect("idle poll");
    assert!(!idle, "idle poll must report nothing sent");
}

#[test]
fn sv_netchan_process_incoming_decodes_compat_client_packet() {
    let remote = ipv4([127, 0, 0, 1], 27961);
    let mut server_chan = NetChan::new();
    server_chan.setup(NetSrc::Server, remote, 4321, 0x55aa, true);

    let mut client_chan = NetChan::new();
    client_chan.setup(NetSrc::Client, remote, 4321, 0x55aa, true);
    let mut client_msg = Msg::new(MAX_MSGLEN);
    let server_id = 777;
    let message_ack = 12;
    let reliable_ack = 3;
    client_msg.write_long(server_id);
    client_msg.write_long(message_ack);
    client_msg.write_long(reliable_ack);
    client_msg.write_string("hello compat server payload");
    let cl_len = usize::try_from(client_msg.cursize()).expect("nonneg cursize");
    let mut cl_payload = client_msg.data()[..cl_len].to_vec();
    let reliable_cmd = "cs 0 \"\\mapname\\q3dm1\"";
    // Client scrambles using CL_Netchan_Encode (exact inverse of SV_Netchan_Decode).
    sv_netchan_decode(
        &mut cl_payload,
        0x55aa,
        server_id,
        message_ack,
        reliable_cmd,
    );

    let mut wire = Vec::new();
    client_chan
        .transmit(cl_payload.len(), &cl_payload, 200, &mut |_, d, _| {
            wire = d.to_vec();
        })
        .expect("client transmit");

    let mut incoming = Msg::from_packet(&wire, MAX_MSGLEN);
    let ok = SvNetchanQueue::process_incoming(&mut server_chan, &mut incoming, |ack| {
        assert_eq!(ack, reliable_ack, "decoded reliableAcknowledge must match");
        reliable_cmd.to_owned()
    });
    assert!(ok, "server must accept in-sequence compat packet");

    incoming.bitstream();
    assert_eq!(incoming.read_long(), server_id, "server_id round-trip");
    assert_eq!(incoming.read_long(), message_ack, "message_ack round-trip");
    assert_eq!(
        incoming.read_long(),
        reliable_ack,
        "reliable_ack round-trip"
    );
    assert_eq!(
        incoming.read_string(),
        "hello compat server payload",
        "scrambled payload must decode cleanly back to plaintext"
    );
}

// ============================================================================
// Out-of-Band Parsing & Response Formatting Tests
// ============================================================================

#[test]
fn parse_oob_packet_rejects_non_oob_and_short_packets() {
    let invalid: &[&[u8]] = &[
        b"",
        b"\xff",
        b"\xff\xff\xff",
        b"\x01\x00\x00\x00getstatus",
        b"\xff\xff\xff\xfegetinfo",
    ];
    for packet in invalid {
        assert_eq!(
            parse_oob_packet(packet),
            None,
            "non-OOB packet {packet:?} must return None"
        );
        assert!(
            !is_oob_packet(packet),
            "is_oob_packet must be false for {packet:?}"
        );
    }
}

#[test]
fn parse_oob_packet_handles_all_commands() {
    let cases: &[(&[u8], OobRequest)] = &[
        (
            b"\xff\xff\xff\xffgetstatus abc123",
            OobRequest::GetStatus("abc123".to_owned()),
        ),
        (
            b"\xff\xff\xff\xffGeTsTaTuS\n",
            OobRequest::GetStatus(String::new()),
        ),
        (
            b"\xff\xff\xff\xffgetinfo xyz789\n",
            OobRequest::GetInfo("xyz789".to_owned()),
        ),
        (
            b"\xff\xff\xff\xffgetchallenge 424242 Quake3Arena",
            OobRequest::GetChallenge("424242 Quake3Arena".to_owned()),
        ),
        (
            b"\xff\xff\xff\xffgetchallenge",
            OobRequest::GetChallenge(String::new()),
        ),
        (
            b"\xff\xff\xff\xffconnect \"\\protocol\\68\\name\\Cool Player\\qport\\1234\"",
            OobRequest::Connect("\\protocol\\68\\name\\Cool Player\\qport\\1234".to_owned()),
        ),
        (
            b"\xff\xff\xff\xffconnect \\protocol\\68\\name\\Ranger",
            OobRequest::Connect("\\protocol\\68\\name\\Ranger".to_owned()),
        ),
        (
            b"\xff\xff\xff\xffrcon secret123 say \"hello world\"\n",
            OobRequest::Rcon {
                password: "secret123".to_owned(),
                command: "say \"hello world\"".to_owned(),
            },
        ),
        (
            b"\xff\xff\xff\xffRCON   pass   map q3dm17",
            OobRequest::Rcon {
                password: "pass".to_owned(),
                command: "map q3dm17".to_owned(),
            },
        ),
        (
            b"\xff\xff\xff\xffrcon onlypass",
            OobRequest::Rcon {
                password: "onlypass".to_owned(),
                command: String::new(),
            },
        ),
        (
            b"\xff\xff\xff\xffipAuthorize 12345 192.168.1.5 accept",
            OobRequest::IpAuthorize,
        ),
        (b"\xff\xff\xff\xffIPAUTHORIZE", OobRequest::IpAuthorize),
        (
            b"\xff\xff\xff\xffdisconnect",
            OobRequest::Unknown("disconnect".to_owned()),
        ),
        (b"\xff\xff\xff\xff", OobRequest::Unknown(String::new())),
    ];

    for (raw, expected) in cases {
        assert!(
            is_oob_packet(raw),
            "OOB prefix should be recognized for {raw:?}"
        );
        assert_eq!(
            parse_oob_packet(raw),
            Some(expected.clone()),
            "OOB parse mismatch for {raw:?}"
        );
    }
}

#[test]
fn parse_oob_packet_decompresses_huffman_connect() {
    let userinfo = "\\protocol\\68\\qport\\27960\\challenge\\987654\\name\\Sarge\\rate\\25000";
    let wire = format_oob_connect_packet(userinfo);
    assert!(is_oob_packet(&wire), "connect packet needs OOB header");
    assert!(
        wire.len() > 14 && wire[12] < 0x20,
        "connect payload must be Huffman-compressed at offset 12"
    );

    let parsed = parse_oob_packet(&wire);
    assert_eq!(
        parsed,
        Some(OobRequest::Connect(userinfo.to_owned())),
        "Huffman-compressed connect packet must round-trip cleanly"
    );
}

#[test]
fn format_status_response_builds_valid_q3_packet_and_roundtrips_infostring() {
    let server_info =
        "\\sv_hostname\\Arena Rust\\mapname\\q3dm17\\sv_maxclients\\16\\g_gametype\\0";
    let players = [
        StatusPlayer {
            score: 14,
            ping: 28,
            name: "Ranger".to_owned(),
        },
        StatusPlayer {
            score: -1,
            ping: 0,
            name: "Anarki".to_owned(),
        },
    ];

    let packet = format_status_response(server_info, "chal_99", &players)
        .expect("valid challenge must produce statusResponse");
    assert_eq!(
        &packet[..4],
        &OOB_HEADER,
        "statusResponse must start with 0xffffffff"
    );

    let body = std::str::from_utf8(&packet[4..]).expect("ASCII statusResponse body");
    let lines: Vec<&str> = body.split('\n').collect();
    assert_eq!(
        lines.first().copied(),
        Some("statusResponse"),
        "first line must be statusResponse"
    );

    let info_line = lines.get(1).expect("info string line").as_bytes();
    assert_eq!(
        info_value_for_key(info_line, b"challenge").expect("challenge key"),
        b"chal_99",
        "challenge must be echoed into info string"
    );
    assert_eq!(
        info_value_for_key(info_line, b"sv_hostname").expect("hostname key"),
        b"Arena Rust",
        "sv_hostname must round-trip"
    );
    assert_eq!(
        info_value_for_key(info_line, b"mapname").expect("mapname key"),
        b"q3dm17",
        "mapname must round-trip"
    );
    assert_eq!(
        info_value_for_key(info_line, b"sv_maxclients").expect("maxclients key"),
        b"16",
        "sv_maxclients must round-trip"
    );

    assert_eq!(
        lines.get(2).copied(),
        Some("14 28 \"Ranger\""),
        "first player line format"
    );
    assert_eq!(
        lines.get(3).copied(),
        Some("-1 0 \"Anarki\""),
        "second player line format"
    );
    assert_eq!(
        lines.get(4).copied(),
        Some(""),
        "trailing newline after last player line"
    );

    // Oversized challenge (> 128 bytes) must be dropped; exact 128 bytes succeeds.
    let exact_limit = "x".repeat(MAX_OOB_CHALLENGE_LEN);
    assert!(
        format_status_response(server_info, &exact_limit, &[]).is_some(),
        "128-byte challenge must be accepted"
    );
    let too_long = "x".repeat(MAX_OOB_CHALLENGE_LEN + 1);
    assert!(
        format_status_response(server_info, &too_long, &[]).is_none(),
        "129-byte challenge must be rejected to prevent infostring overflow"
    );
}

#[test]
fn format_info_response_roundtrips_all_q3_keys() {
    let info = ServerInfo {
        gamename: "Quake3Arena".to_owned(),
        protocol: 68,
        hostname: "ioq3 Rust Server".to_owned(),
        mapname: "q3dm1".to_owned(),
        clients: 5,
        human_players: 3,
        max_clients: 12,
        gametype: 4,
        pure: 1,
        need_pass: 1,
        voip: Some("opus".to_owned()),
        min_ping: 10,
        max_ping: 250,
        game: Some("cpma".to_owned()),
    };

    let packet = format_info_response(&info, "info_chal_42")
        .expect("valid challenge must produce infoResponse");
    assert_eq!(
        &packet[..4],
        &OOB_HEADER,
        "infoResponse must start with 0xffffffff"
    );

    let body = std::str::from_utf8(&packet[4..]).expect("ASCII infoResponse");
    let (header, info_str) = body
        .split_once('\n')
        .expect("infoResponse must have header newline");
    assert_eq!(header, "infoResponse", "OOB response header");

    let expected_pairs: &[(&[u8], &[u8])] = &[
        (b"challenge", b"info_chal_42"),
        (b"gamename", b"Quake3Arena"),
        (b"protocol", b"68"),
        (b"hostname", b"ioq3 Rust Server"),
        (b"mapname", b"q3dm1"),
        (b"clients", b"5"),
        (b"g_humanplayers", b"3"),
        (b"sv_maxclients", b"12"),
        (b"gametype", b"4"),
        (b"pure", b"1"),
        (b"g_needpass", b"1"),
        (b"voip", b"opus"),
        (b"minPing", b"10"),
        (b"maxPing", b"250"),
        (b"game", b"cpma"),
    ];
    for &(key, expected) in expected_pairs {
        let actual = info_value_for_key(info_str.as_bytes(), key).expect("valid infostring");
        assert_eq!(
            actual,
            expected,
            "infoResponse key {:?} mismatch",
            String::from_utf8_lossy(key)
        );
    }

    // Optional fields omitted when zero/None.
    let minimal = ServerInfo::default();
    let min_packet = format_info_response(&minimal, "").expect("empty challenge allowed");
    let min_body = std::str::from_utf8(&min_packet[4..]).expect("utf8");
    let (_, min_info) = min_body.split_once('\n').expect("newline");
    for omitted in [
        b"challenge".as_slice(),
        b"voip",
        b"minPing",
        b"maxPing",
        b"game",
    ] {
        assert!(
            info_value_for_key(min_info.as_bytes(), omitted)
                .expect("info lookup")
                .is_empty(),
            "optional key {:?} should be omitted when unset",
            String::from_utf8_lossy(omitted)
        );
    }

    // Challenge > 128 rejected.
    let too_long = "z".repeat(MAX_OOB_CHALLENGE_LEN + 1);
    assert!(
        format_info_response(&info, &too_long).is_none(),
        "infoResponse must reject challenges longer than 128 bytes"
    );

    // Heartbeat and generic OOB packet helpers.
    assert_eq!(
        format_heartbeat_packet(HEARTBEAT_FOR_MASTER),
        b"\xff\xff\xff\xffheartbeat DarkPlaces\n",
        "modern heartbeat format"
    );
    assert_eq!(
        format_heartbeat_packet(LEGACY_HEARTBEAT_FOR_MASTER),
        b"\xff\xff\xff\xffheartbeat QuakeArena-1\n",
        "legacy heartbeat format"
    );
    assert_eq!(
        format_oob_packet("print\nhello\n"),
        b"\xff\xff\xff\xffprint\nhello\n",
        "generic OOB packet format"
    );
}

// ============================================================================
// Leaky Bucket Rate Limiter Tests
// ============================================================================

#[test]
fn rate_bucket_allows_burst_rejects_excess_and_recovers_with_remainder() {
    let mut bucket = RateBucket::new(3, 1_000);

    // Burst of 3 at t = 1000 allowed.
    for i in 1..=3 {
        assert_eq!(
            bucket.check(1_000),
            RateDecision::Allowed,
            "burst request {i} of 3 should be allowed"
        );
    }
    assert_eq!(bucket.burst(), 3, "bucket should be full after burst");

    // 4th request at same timestamp rejected.
    assert_eq!(
        bucket.check(1_000),
        RateDecision::Limited,
        "4th immediate request must be rate-limited"
    );
    assert!(
        bucket.is_limited(1_500),
        "request at +500ms (< 1000ms period) must still be limited"
    );

    // At t = 2000 (+1000ms), 1 token leaked -> 1 allowed, then limited again.
    assert!(
        bucket.allow(2_000),
        "one token should recover after one period"
    );
    assert!(
        bucket.is_limited(2_000),
        "immediate second request after 1-token refill must be limited"
    );

    // Remainder preservation: at t = 3300 (+1300ms), 1 token leaks with 300ms remainder,
    // so last_time_ms becomes 3000 and the next token becomes available at t = 4000.
    assert_eq!(
        bucket.check(3_300),
        RateDecision::Allowed,
        "1300ms elapsed should leak 1 token"
    );
    assert_eq!(
        bucket.last_time_ms(),
        3_000,
        "expiredRemainder (300ms) must be preserved like SVC_RateLimit"
    );
    assert!(
        bucket.is_limited(3_999),
        "token must not unlock before 4000ms"
    );
    assert!(
        bucket.allow(4_000),
        "token must unlock at 4000ms thanks to preserved 300ms remainder"
    );

    // Full idle recovery after > burst * period (e.g. +10_000ms): all 3 burst slots recover.
    for i in 1..=3 {
        assert_eq!(
            bucket.check(14_000),
            RateDecision::Allowed,
            "full burst slot {i} should recover after idle window"
        );
    }
    assert_eq!(
        bucket.check(14_000),
        RateDecision::Limited,
        "4th request after full recovery should be limited"
    );

    // Clock moving backwards resets bucket safely (matches `interval < 0` in C).
    assert_eq!(
        bucket.check(1_000),
        RateDecision::Allowed,
        "backwards timestamp must reset bucket safely"
    );
    assert_eq!(bucket.burst(), 1, "burst should reset to 1 after underflow");

    // Degenerate limits always deny without division by zero.
    let mut zero_period = RateBucket::new(5, 0);
    assert_eq!(
        zero_period.check(100),
        RateDecision::Limited,
        "zero period must safely limit without panicking"
    );
    let mut zero_burst = RateBucket::new(0, 100);
    assert_eq!(
        zero_burst.check(100),
        RateDecision::Limited,
        "zero burst must limit"
    );
}

#[test]
fn address_rate_limiter_isolates_ips_ignores_ports_and_reclaims_expired() {
    // Hand-checked `SVC_HashForAddress(192.168.1.10)` = 278.
    let client_a_port1 = ipv4([192, 168, 1, 10], 27960);
    let client_a_port2 = ipv4([192, 168, 1, 10], 55555);
    let client_b = ipv4([192, 168, 1, 11], 27960);
    let client_v6 = ipv6(
        [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        1234,
    );

    assert_eq!(
        svc_hash_for_address(client_a_port1),
        278,
        "SVC_HashForAddress must match C hash for 192.168.1.10"
    );
    assert_eq!(
        svc_hash_for_address(client_a_port1),
        svc_hash_for_address(client_a_port2),
        "address hash must ignore UDP port"
    );

    let mut limiter =
        AddressRateLimiter::with_max_buckets(OOB_ADDR_RATE_BURST, OOB_ADDR_RATE_PERIOD_MS, 2);

    // Client A exhausts its 10-packet burst across different UDP source ports.
    for i in 0..5 {
        assert_eq!(
            limiter.check_address(client_a_port1, 5_000),
            RateDecision::Allowed,
            "client A port1 packet {i} allowed"
        );
        assert_eq!(
            limiter.check_address(client_a_port2, 5_000),
            RateDecision::Allowed,
            "client A port2 packet {i} allowed"
        );
    }
    assert!(
        limiter.is_address_limited(client_a_port1, 5_000),
        "client A must be limited on 11th packet regardless of port"
    );

    // Client B is completely unaffected by Client A's flood.
    assert_eq!(
        limiter.check_address(client_b, 5_000),
        RateDecision::Allowed,
        "client B gets its own bucket"
    );
    assert_eq!(limiter.active_buckets(), 2, "two distinct IPs tracked");

    // Table is at max_buckets = 2; a 3rd IP at t = 5_000 is denied while buckets are fresh.
    assert_eq!(
        limiter.check_address(client_v6, 5_000),
        RateDecision::Limited,
        "full table with active buckets must deny new spoofed IPs"
    );

    // After burst * period = 10_000ms expires (t = 16_000), stale buckets are reclaimed
    // and the IPv6 address is admitted.
    assert_eq!(
        limiter.check_address(client_v6, 16_000),
        RateDecision::Allowed,
        "expired buckets must be reclaimed to admit new IPv6 client"
    );
    assert_eq!(
        limiter.active_buckets(),
        1,
        "expired IPv4 buckets reclaimed, leaving only IPv6 bucket"
    );

    // Bad addresses are rejected cleanly.
    assert_eq!(
        limiter.check_address(NetAdr::default(), 16_000),
        RateDecision::Limited,
        "NA_BAD must be rejected"
    );
}

// ============================================================================
// ServerFrameTimer Tests
// ============================================================================

#[test]
fn server_frame_timer_20hz_fixed_steps_and_integer_residual() {
    let mut timer = ServerFrameTimer::new();
    assert_eq!(timer.sv_fps(), DEFAULT_SV_FPS, "default sv_fps is 20");
    assert_eq!(timer.frame_msec(), 50, "20Hz = 50ms per tick");
    assert_eq!(
        timer.timeout_secs(),
        DEFAULT_SV_TIMEOUT_SECS,
        "default sv_timeout is 200s"
    );
    assert_eq!(
        timer.zombie_time_secs(),
        DEFAULT_SV_ZOMBIETIME_SECS,
        "default sv_zombietime is 2s"
    );

    // Accumulate 16 + 17 + 17 = 50ms -> fires exactly 1 tick on the 3rd step.
    let s1 = timer.advance(16);
    assert_eq!(s1.ticks, 0, "16ms < 50ms -> 0 ticks");
    assert_eq!(s1.time_residual, 16, "residual should be 16ms");
    assert_eq!(timer.msec_until_next_frame(), 34, "34ms until next frame");
    assert!(s1.heartbeat_due, "initial heartbeat fires on first frame");

    let s2 = timer.advance(17);
    assert_eq!(s2.ticks, 0, "33ms < 50ms -> 0 ticks");
    assert_eq!(s2.time_residual, 33, "residual should be 33ms");
    assert!(!s2.heartbeat_due, "heartbeat suppressed after initial send");

    let s3 = timer.advance(17);
    assert_eq!(s3.ticks, 1, "50ms reached -> 1 tick");
    assert_eq!(s3.sv_time, 50, "sv.time advances by 50ms");
    assert_eq!(s3.svs_time, 50, "svs.time advances by 50ms");
    assert_eq!(s3.time_residual, 0, "residual consumed exactly");

    // 125ms produces 2 ticks (100ms) with 25ms residual.
    let s4 = timer.advance(125);
    assert_eq!(s4.ticks, 2, "125ms = 2 ticks of 50ms");
    assert_eq!(s4.sv_time, 150, "sv.time = 50 + 100");
    assert_eq!(s4.svs_time, 150, "svs.time = 50 + 100");
    assert_eq!(s4.time_residual, 25, "25ms residual carried forward");

    // Map reset clears sv_time & residual while keeping svs_time monotonic.
    timer.reset_map_time();
    assert_eq!(timer.sv_time(), 0, "sv.time resets on map change");
    assert_eq!(timer.time_residual(), 0, "residual resets on map change");
    assert_eq!(
        timer.svs_time(),
        150,
        "svs.time remains monotonic across map changes"
    );
}

#[test]
fn server_frame_timer_fractional_accumulator_has_no_drift() {
    let mut timer = ServerFrameTimer::new();

    // 60 host frames at 60Hz (16.6666... ms each) = 1000ms -> exactly 20 server ticks at 20Hz.
    let mut total_ticks = 0_u32;
    for _ in 0..60 {
        let step = timer.advance_fractional(1000.0 / 60.0);
        total_ticks += step.ticks;
    }
    assert_eq!(
        total_ticks, 20,
        "60 frames of 16.6667ms must yield exactly 20 ticks at 20Hz"
    );
    assert_eq!(timer.sv_time(), 1_000, "sv.time must reach exactly 1000ms");
    assert_eq!(timer.time_residual(), 0, "no leftover integer residual");

    // Sub-millisecond accumulation: 200 steps of 0.25ms = 50ms = 1 exact tick.
    let mut sub_ticks = 0_u32;
    for _ in 0..200 {
        sub_ticks += timer.advance_fractional(0.25).ticks;
    }
    assert_eq!(sub_ticks, 1, "200 * 0.25ms must yield 1 tick of 50ms");
    assert_eq!(timer.sv_time(), 1_050, "sv.time must be 1050ms");
}

#[test]
fn server_frame_timer_clamps_negative_huge_and_invalid_deltas() {
    let mut timer = ServerFrameTimer::new();

    let neg = timer.advance(-500);
    assert_eq!(neg.clamped_msec, 0, "negative msec must clamp to 0");
    assert_eq!(neg.ticks, 0, "negative msec must not run ticks");

    let min_neg = timer.advance(i32::MIN);
    assert_eq!(min_neg.clamped_msec, 0, "i32::MIN must clamp to 0");

    let huge = timer.advance(999_999);
    assert_eq!(
        huge.clamped_msec, DEFAULT_MAX_FRAME_MSEC,
        "huge msec must clamp to max_frame_msec (5000ms)"
    );
    assert_eq!(huge.ticks, 100, "5000ms / 50ms = 100 ticks");

    let nan_step = timer.advance_fractional(f64::NAN);
    assert_eq!(nan_step.clamped_msec, 0, "NaN delta must clamp to 0");

    let neg_inf = timer.advance_fractional(f64::NEG_INFINITY);
    assert_eq!(neg_inf.clamped_msec, 0, "-inf delta must clamp to 0");

    let pos_inf = timer.advance_fractional(f64::INFINITY);
    assert_eq!(
        pos_inf.clamped_msec, DEFAULT_MAX_FRAME_MSEC,
        "+inf delta must clamp to max_frame_msec"
    );

    // sv_fps < 1 falls back to 10 (100ms frame step), and tiny timescale floors at 1ms.
    timer.set_fps(0);
    assert_eq!(timer.sv_fps(), 10, "sv_fps < 1 must clamp to 10");
    assert_eq!(timer.frame_msec(), 100, "10Hz = 100ms");

    timer.set_timescale(0.001);
    assert_eq!(
        timer.frame_msec(),
        1,
        "frame_msec must never scale below 1ms"
    );
}

#[test]
fn server_frame_timer_timeouts_zombies_and_heartbeats() {
    let mut timer = ServerFrameTimer::new();
    timer.set_timeout_secs(10); // 10_000ms
    timer.set_zombie_time_secs(2); // 2_000ms

    // Initial heartbeat fires on first frame at svs_time = 0 -> next at 300_000.
    let first = timer.advance(0);
    assert!(first.heartbeat_due, "initial heartbeat must trigger");
    assert_eq!(
        timer.next_heartbeat_time(),
        MASTER_HEARTBEAT_MSEC,
        "next heartbeat scheduled 300s later"
    );

    // Advance to 15_000ms (3 x 5_000ms).
    for _ in 0..3 {
        let step = timer.advance(5_000);
        assert!(
            !step.heartbeat_due,
            "no heartbeat before MASTER_HEARTBEAT_MSEC"
        );
    }
    assert_eq!(timer.svs_time(), 15_000, "svs.time reached 15s");
    assert_eq!(timer.drop_point(), 5_000, "droppoint = 15s - 10s = 5s");
    assert_eq!(timer.zombie_point(), 13_000, "zombiepoint = 15s - 2s = 13s");

    // Zombie expiration checks (`lastPacketTime < zombiepoint`).
    assert!(
        !timer.is_zombie_expired(13_000),
        "zombie at exact boundary is not yet expired"
    );
    assert!(
        timer.is_zombie_expired(12_999),
        "zombie older than sv_zombietime must expire"
    );

    // Client timeout with 5-frame debugger grace window (`++timeoutCount > 5`).
    let mut last_packet = 4_999;
    let mut timeout_count = 0;
    for expected in 1..=SV_TIMEOUT_GRACE_FRAMES {
        assert_eq!(
            timer.check_client_timeout(&mut last_packet, &mut timeout_count),
            TimeoutStatus::Warning(expected),
            "frame {expected} overdue should warn inside grace window"
        );
    }
    assert_eq!(
        timer.check_client_timeout(&mut last_packet, &mut timeout_count),
        TimeoutStatus::TimedOut,
        "6th overdue frame must drop client"
    );

    // Receiving a fresh packet resets timeout_count, and future timestamp clamps to svs_time.
    let mut future_packet = 99_999;
    assert_eq!(
        timer.check_client_timeout(&mut future_packet, &mut timeout_count),
        TimeoutStatus::Active,
        "fresh client must be Active"
    );
    assert_eq!(
        future_packet, 15_000,
        "future lastPacketTime must clamp to svs.time"
    );
    assert_eq!(timeout_count, 0, "active client resets timeoutCount");

    // Advance right up to 299_950ms -> still no heartbeat; next 50ms crosses 300_000ms -> fires!
    while timer.svs_time() < MASTER_HEARTBEAT_MSEC - 50 {
        let step = timer.advance(5_000.min(MASTER_HEARTBEAT_MSEC - 50 - timer.svs_time()));
        assert!(
            !step.heartbeat_due,
            "heartbeat must not fire early at svs_time={}",
            step.svs_time
        );
    }
    assert_eq!(timer.svs_time(), 299_950, "just before 300s mark");
    let hb_step = timer.advance(50);
    assert_eq!(hb_step.svs_time, MASTER_HEARTBEAT_MSEC, "hit 300s mark");
    assert!(
        hb_step.heartbeat_due,
        "periodic heartbeat must fire at MASTER_HEARTBEAT_MSEC"
    );
    assert_eq!(
        timer.next_heartbeat_time(),
        2 * MASTER_HEARTBEAT_MSEC,
        "subsequent heartbeat scheduled at 600s"
    );

    // Forced heartbeat (`SV_Heartbeat_f` / `SV_MasterShutdown`) fires immediately.
    timer.force_heartbeat();
    assert!(
        timer.is_heartbeat_due(),
        "force_heartbeat marks heartbeat due"
    );
    let forced = timer.advance(0);
    assert!(forced.heartbeat_due, "forced heartbeat fires on next frame");

    // Time wraparound restart threshold (`svs.time > 0x70000000`).
    let mut wrap_timer = ServerFrameTimer::with_start_svs_time(SV_TIME_WRAP_THRESHOLD_MS);
    let crossed = wrap_timer.advance(50);
    assert!(
        crossed.time_wrap_restart,
        "crossing SV_TIME_WRAP_THRESHOLD_MS must signal restart"
    );
    let halted = wrap_timer.advance(50);
    assert_eq!(
        halted.ticks, 0,
        "already-wrapped timer must not execute further game ticks"
    );
    assert!(
        halted.time_wrap_restart,
        "already-wrapped timer continues signalling restart"
    );
}

#[test]
fn utility_helpers_match_sv_main_c() {
    assert_eq!(
        sv_expand_newlines("print \"a\nb\n\""),
        "print \"a\\nb\\n\"",
        "newlines expanded to literal \\n"
    );

    assert_eq!(
        sv_calc_ping(&[]),
        MAX_PING_MS,
        "empty frames report MAX_PING_MS"
    );
    assert_eq!(
        sv_calc_ping(&[(100, 0), (200, -1)]),
        MAX_PING_MS,
        "unacked frames ignored -> MAX_PING_MS"
    );
    assert_eq!(
        sv_calc_ping(&[(100, 120), (200, 240), (300, 0)]),
        30,
        "average of 20ms and 40ms is 30ms"
    );
    assert_eq!(
        sv_calc_ping(&[(0, 5000)]),
        MAX_PING_MS,
        "ping capped at 999ms"
    );

    // SV_RateMsec: 972 + 28 (IPv4) = 1000 bytes at 10_000 B/s => 100ms total; elapsed 40ms => 60ms wait.
    let v4_wait = sv_rate_msec(&RateMsecParams {
        last_sent_size: 972,
        last_sent_time: 1_000,
        now_ms: 1_040,
        client_rate: 10_000,
        min_rate: 0,
        max_rate: 0,
        timescale: 1.0,
        adr_type: NetAdrType::Ip,
    });
    assert_eq!(v4_wait, 60, "IPv4 rate wait should be 60ms");

    // IPv6 adds 48 bytes instead of 28 (+20 bytes = +2ms at 10_000 B/s).
    let v6_wait = sv_rate_msec(&RateMsecParams {
        last_sent_size: 972,
        last_sent_time: 1_000,
        now_ms: 1_040,
        client_rate: 10_000,
        min_rate: 0,
        max_rate: 0,
        timescale: 1.0,
        adr_type: NetAdrType::Ip6,
    });
    assert_eq!(v6_wait, 62, "IPv6 rate wait should include 48-byte header");

    // max_rate caps high client_rate.
    let capped = sv_rate_msec(&RateMsecParams {
        last_sent_size: 972,
        last_sent_time: 1_000,
        now_ms: 1_000,
        client_rate: 99_999,
        min_rate: 0,
        max_rate: 5_000,
        timescale: 1.0,
        adr_type: NetAdrType::Ip,
    });
    assert_eq!(capped, 200, "max_rate=5000 -> 1000 bytes takes 200ms");
}
