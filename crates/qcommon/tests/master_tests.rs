use std::fmt;

use ioq3_qcommon::master::{
    DEFAULT_PROTOCOL, GAMENAME_FOR_MASTER, HEARTBEAT_FOR_MASTER, LEGACY_FLATLINE_TOKEN,
    LEGACY_HEARTBEAT_FOR_MASTER, MASTER_PORT, MAX_PINGREQUESTS, MAX_SERVERSPERPACKET,
    MasterParseError, MasterProtocol, NUM_SERVER_PORTS, OOB_HEADER, ParsedPlayerStatus,
    SERVER_PORT, ServerPingQueue, ServerQueryFilter, build_getinfo_packet, build_getservers_packet,
    build_getservers_packet_for_game, build_getstatus_packet, build_lan_getinfo_packet,
    build_lan_scan_targets, build_master_flatline, build_master_heartbeat,
    encode_getservers_response, master_heartbeat_token, parse_getservers_response,
    parse_info_response, parse_status_response,
};
use ioq3_qcommon::net::{NetAdr, NetAdrType};

fn must_ok<T, E: fmt::Debug>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{context}: unexpected error {err:?}"),
    }
}

fn must_some<T>(option: Option<T>, context: &str) -> T {
    match option {
        Some(value) => value,
        None => panic!("{context}: expected Some, got None"),
    }
}

fn ipv4_adr(ip: [u8; 4], port_host: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip,
        ip,
        ip6: [0; 16],
        port: port_host.to_be(),
        scope_id: 0,
    }
}

fn ipv6_adr(ip6: [u8; 16], port_host: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip6,
        ip: [0; 4],
        ip6,
        port: port_host.to_be(),
        scope_id: 0,
    }
}

fn extract_getinfo_challenge(packet: &[u8]) -> String {
    let prefix = b"\xff\xff\xff\xffgetinfo ";
    assert!(
        packet.starts_with(prefix),
        "expected OOB getinfo prefix, got {packet:?}"
    );
    let challenge = String::from_utf8_lossy(&packet[prefix.len()..]).into_owned();
    assert!(
        !challenge.is_empty(),
        "getinfo probe challenge must be non-empty"
    );
    challenge
}

fn make_info_response(challenge: &str, hostname: &str, mapname: &str, clients: usize) -> Vec<u8> {
    let mut pkt = OOB_HEADER.to_vec();
    pkt.extend_from_slice(
        format!(
            "infoResponse\n\\challenge\\{challenge}\\gamename\\Quake3Arena\\protocol\\68\\hostname\\{hostname}\\mapname\\{mapname}\\clients\\{clients}\\sv_maxclients\\16\\gametype\\0"
        )
        .as_bytes(),
    );
    pkt
}

// ============================================================================
// 1. Constants & Master Server Query Builders
// ============================================================================

#[test]
fn protocol_constants_match_quake3_spec() {
    assert_eq!(MASTER_PORT, 27950, "PORT_MASTER must be 27950");
    assert_eq!(SERVER_PORT, 27960, "PORT_SERVER must be 27960");
    assert_eq!(NUM_SERVER_PORTS, 4, "NUM_SERVER_PORTS must be 4");
    assert_eq!(DEFAULT_PROTOCOL, 68, "DEFAULT_PROTOCOL must be 68");
    assert_eq!(MAX_PINGREQUESTS, 32, "MAX_PINGREQUESTS must be 32");
    assert_eq!(
        MAX_SERVERSPERPACKET, 256,
        "MAX_SERVERSPERPACKET must be 256"
    );
    assert_eq!(
        OOB_HEADER,
        [0xff, 0xff, 0xff, 0xff],
        "OOB header must be four 0xff bytes"
    );
}

#[test]
fn build_getservers_packet_exact_wire_bytes_all_modes_and_filters() {
    let cases: &[(i32, ServerQueryFilter, MasterProtocol, &[u8])] = &[
        (
            DEFAULT_PROTOCOL,
            ServerQueryFilter::All,
            MasterProtocol::LegacyIpv4,
            b"\xff\xff\xff\xffgetservers 68 empty full",
        ),
        (
            DEFAULT_PROTOCOL,
            ServerQueryFilter::NonEmpty,
            MasterProtocol::LegacyIpv4,
            b"\xff\xff\xff\xffgetservers 68 full",
        ),
        (
            DEFAULT_PROTOCOL,
            ServerQueryFilter::NotFull,
            MasterProtocol::LegacyIpv4,
            b"\xff\xff\xff\xffgetservers 68 empty",
        ),
        (
            DEFAULT_PROTOCOL,
            ServerQueryFilter::NonEmptyAndNotFull,
            MasterProtocol::LegacyIpv4,
            b"\xff\xff\xff\xffgetservers 68",
        ),
        (
            DEFAULT_PROTOCOL,
            ServerQueryFilter::All,
            MasterProtocol::ExtendedIpv4AndIpv6,
            b"\xff\xff\xff\xffgetserversExt Quake3Arena 68 dual empty full",
        ),
        (
            DEFAULT_PROTOCOL,
            ServerQueryFilter::NonEmpty,
            MasterProtocol::ExtendedIpv4AndIpv6,
            b"\xff\xff\xff\xffgetserversExt Quake3Arena 68 dual full",
        ),
        (
            DEFAULT_PROTOCOL,
            ServerQueryFilter::NotFull,
            MasterProtocol::ExtendedIpv4AndIpv6,
            b"\xff\xff\xff\xffgetserversExt Quake3Arena 68 dual empty",
        ),
        (
            71,
            ServerQueryFilter::NonEmptyAndNotFull,
            MasterProtocol::ExtendedIpv4AndIpv6,
            b"\xff\xff\xff\xffgetserversExt Quake3Arena 71 dual",
        ),
    ];

    for &(protocol, filter, mode, expected) in cases {
        let got = build_getservers_packet(protocol, filter, mode);
        assert_eq!(
            got.as_slice(),
            expected,
            "wire bytes mismatch for protocol={protocol}, filter={filter:?}, mode={mode:?}"
        );
    }
}

#[test]
fn build_getservers_packet_for_game_handles_legacy_vs_standalone_gamenames() {
    let legacy_q3 = build_getservers_packet_for_game(
        "quake3arena",
        DEFAULT_PROTOCOL,
        ServerQueryFilter::All,
        MasterProtocol::LegacyIpv4,
    );
    assert_eq!(
        legacy_q3, b"\xff\xff\xff\xffgetservers 68 empty full",
        "Quake3Arena (case-insensitive) omits gamename in legacy getservers"
    );

    let legacy_mod = build_getservers_packet_for_game(
        "OpenArena",
        71,
        ServerQueryFilter::NotFull,
        MasterProtocol::LegacyIpv4,
    );
    assert_eq!(
        legacy_mod, b"\xff\xff\xff\xffgetservers OpenArena 71 empty",
        "standalone gamename must be included in legacy getservers"
    );

    let ext_mod = build_getservers_packet_for_game(
        "OpenArena",
        71,
        ServerQueryFilter::All,
        MasterProtocol::ExtendedIpv4AndIpv6,
    );
    assert_eq!(
        ext_mod, b"\xff\xff\xff\xffgetserversExt OpenArena 71 dual empty full",
        "extended getserversExt must include custom gamename and dual"
    );
}

#[test]
fn build_lan_getinfo_and_scan_targets_match_cl_localservers() {
    assert_eq!(
        build_lan_getinfo_packet(),
        b"\xff\xff\xff\xffgetinfo xxx",
        "LAN broadcast packet must match CL_LocalServers_f"
    );

    let targets = build_lan_scan_targets();
    assert_eq!(
        targets.len(),
        usize::from(NUM_SERVER_PORTS) * 2,
        "LAN scan must emit IPv4 broadcast + IPv6 multicast per server port"
    );
    for port_offset in 0..NUM_SERVER_PORTS {
        let expected_port = (SERVER_PORT + port_offset).to_be();
        let base = usize::from(port_offset) * 2;
        assert_eq!(
            targets[base].kind,
            NetAdrType::Broadcast,
            "first target for port offset {port_offset} must be IPv4 Broadcast"
        );
        assert_eq!(
            targets[base].port, expected_port,
            "broadcast port mismatch at offset {port_offset}"
        );
        assert_eq!(
            targets[base + 1].kind,
            NetAdrType::Multicast6,
            "second target for port offset {port_offset} must be IPv6 Multicast6"
        );
        assert_eq!(
            targets[base + 1].port,
            expected_port,
            "multicast6 port mismatch at offset {port_offset}"
        );
    }

    assert_eq!(
        build_getinfo_packet("abc123"),
        b"\xff\xff\xff\xffgetinfo abc123",
        "getinfo packet must carry challenge"
    );
    assert_eq!(
        build_getstatus_packet(None),
        b"\xff\xff\xff\xffgetstatus",
        "getstatus without challenge must omit trailing space"
    );
    assert_eq!(
        build_getstatus_packet(Some("chal99")),
        b"\xff\xff\xff\xffgetstatus chal99",
        "getstatus with challenge must append challenge"
    );
}

#[test]
fn build_master_heartbeat_and_flatline_exact_wire_bytes() {
    assert_eq!(
        build_master_heartbeat(LEGACY_HEARTBEAT_FOR_MASTER),
        b"\xff\xff\xff\xffheartbeat QuakeArena-1\n",
        "legacy heartbeat wire format"
    );
    assert_eq!(
        build_master_heartbeat(HEARTBEAT_FOR_MASTER),
        b"\xff\xff\xff\xffheartbeat DarkPlaces\n",
        "dpmaster heartbeat wire format"
    );
    assert_eq!(
        build_master_flatline(HEARTBEAT_FOR_MASTER),
        b"\xff\xff\xff\xffheartbeat DarkPlaces\n",
        "ioq3 shutdown flatline sends regular heartbeat so dpmaster re-probes and delists"
    );
    assert_eq!(
        build_master_flatline(LEGACY_FLATLINE_TOKEN),
        b"\xff\xff\xff\xffheartbeat flatline\n",
        "legacy 1.32b flatline token wire format"
    );
    assert_eq!(
        master_heartbeat_token(GAMENAME_FOR_MASTER),
        LEGACY_HEARTBEAT_FOR_MASTER,
        "Quake3Arena maps to QuakeArena-1"
    );
    assert_eq!(
        master_heartbeat_token("quake3arena"),
        LEGACY_HEARTBEAT_FOR_MASTER,
        "gamename comparison must be ASCII case-insensitive"
    );
    assert_eq!(
        master_heartbeat_token("CustomStandalone"),
        HEARTBEAT_FOR_MASTER,
        "non-Q3A gamenames map to DarkPlaces"
    );
}

// ============================================================================
// 2. Binary getserversResponse / getserversExtResponse Parser & Encoder
// ============================================================================

#[test]
fn legacy_ipv4_getservers_response_exact_wire_and_round_trip() {
    let servers = [
        ipv4_adr([192, 168, 1, 10], 27960),
        ipv4_adr([198, 51, 100, 42], 27961),
        ipv4_adr([203, 0, 113, 7], 65535),
    ];

    let encoded = encode_getservers_response(&servers, MasterProtocol::LegacyIpv4);

    // Hand-constructed expected wire bytes (ports in big-endian: 27960=0x6d38, 27961=0x6d39, 65535=0xffff).
    let mut expected = Vec::new();
    expected.extend_from_slice(b"\xff\xff\xff\xffgetserversResponse");
    expected.extend_from_slice(&[b'\\', 192, 168, 1, 10, 0x6d, 0x38]);
    expected.extend_from_slice(&[b'\\', 198, 51, 100, 42, 0x6d, 0x39]);
    expected.extend_from_slice(&[b'\\', 203, 0, 113, 7, 0xff, 0xff]);
    expected.extend_from_slice(b"\\EOT\0\0\0");

    assert_eq!(
        encoded, expected,
        "encoded legacy getserversResponse must match exact binary wire layout"
    );

    let parsed = must_ok(
        parse_getservers_response(&encoded),
        "parse legacy getserversResponse",
    );
    assert!(parsed.reached_eot, "EOT marker must set reached_eot = true");
    assert_eq!(
        parsed.addresses, servers,
        "parsed IPv4 server list must round-trip identically"
    );
    assert_eq!(
        parsed.addresses[0].adr_to_string_with_port(),
        "192.168.1.10:27960",
        "parsed NetAdr port byte order must format correctly with adr_to_string_with_port"
    );
    assert_eq!(
        parsed.addresses[2].adr_to_string_with_port(),
        "203.0.113.7:65535",
        "high port 65535 must round-trip without truncation"
    );
}

#[test]
fn extended_mixed_ipv4_and_ipv6_getservers_ext_response_round_trip() {
    let v4_a = ipv4_adr([10, 20, 30, 40], 27960);
    let v6_a = ipv6_adr(
        [
            0x20, 0x01, 0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01,
        ],
        27960,
    );
    let v4_b = ipv4_adr([198, 51, 100, 99], 27962);
    let v6_b = ipv6_adr(
        [
            0xfe, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xde, 0xad, 0xbe, 0xef, 0xca, 0xfe,
            0x00, 0x42,
        ],
        28000,
    );
    let servers = [v4_a, v6_a, v4_b, v6_b];

    let encoded = encode_getservers_response(&servers, MasterProtocol::ExtendedIpv4AndIpv6);

    let mut expected = Vec::new();
    expected.extend_from_slice(b"\xff\xff\xff\xffgetserversExtResponse");
    expected.extend_from_slice(&[b'\\', 10, 20, 30, 40, 0x6d, 0x38]);
    expected.push(b'/');
    expected.extend_from_slice(&v6_a.ip6);
    expected.extend_from_slice(&27960_u16.to_be_bytes());
    expected.extend_from_slice(&[b'\\', 198, 51, 100, 99, 0x6d, 0x3a]);
    expected.push(b'/');
    expected.extend_from_slice(&v6_b.ip6);
    expected.extend_from_slice(&28000_u16.to_be_bytes());
    expected.extend_from_slice(b"\\EOT\0\0\0");

    assert_eq!(
        encoded, expected,
        "encoded getserversExtResponse must interleave '\\' IPv4 and '/' IPv6 entries"
    );

    let parsed = must_ok(
        parse_getservers_response(&encoded),
        "parse extended getserversExtResponse",
    );
    assert!(
        parsed.reached_eot,
        "extended response must detect EOT marker"
    );
    assert_eq!(
        parsed.addresses, servers,
        "mixed IPv4/IPv6 list must round-trip identically"
    );
    assert_eq!(
        parsed.addresses[1].adr_to_string_with_port(),
        "[2001:db8::1]:27960",
        "IPv6 NetAdr formatting must match host port"
    );
    assert_eq!(
        parsed.addresses[3].adr_to_string_with_port(),
        "[fe80::dead:beef:cafe:42]:28000",
        "second IPv6 NetAdr formatting must match host port"
    );

    // Encoding the same mixed list in LegacyIpv4 mode must drop IPv6 entries cleanly.
    let legacy_only = encode_getservers_response(&servers, MasterProtocol::LegacyIpv4);
    let parsed_legacy = must_ok(
        parse_getservers_response(&legacy_only),
        "parse legacy-filtered list",
    );
    assert_eq!(
        parsed_legacy.addresses,
        vec![v4_a, v4_b],
        "LegacyIpv4 encoder must skip IPv6 entries"
    );
}

#[test]
fn parse_getservers_response_handles_eof_trailing_backslash_zero_ports_and_eot_ip_collision() {
    // Leading newline + EOF marker + zero-port sentinels + valid IP starting with ASCII "EOT" (69.79.84.1).
    let mut packet = Vec::new();
    packet.extend_from_slice(b"\xff\xff\xff\xffgetserversResponse\n");
    // Valid IPv4 whose first 3 bytes are ASCII "EOT" with non-zero port 27960.
    packet.extend_from_slice(&[b'\\', b'E', b'O', b'T', 1, 0x6d, 0x38]);
    // Zero-port sentinel entry (must be ignored).
    packet.extend_from_slice(&[b'\\', 0, 0, 0, 0, 0, 0]);
    // Normal server.
    packet.extend_from_slice(&[b'\\', 192, 0, 2, 5, 0x6d, 0x39]);
    // EOF termination marker.
    packet.extend_from_slice(b"\\EOF");

    let parsed = must_ok(
        parse_getservers_response(&packet),
        "parse response with EOF and zero-port sentinel",
    );
    assert!(parsed.reached_eot, "EOF marker must set reached_eot = true");
    assert_eq!(
        parsed.addresses,
        vec![
            ipv4_adr([69, 79, 84, 1], 27960),
            ipv4_adr([192, 0, 2, 5], 27961),
        ],
        "zero-port sentinel must be skipped while preserving 69.79.84.1 and neighbor"
    );

    // Bare trailing backslash without EOT.
    let mut no_eot = Vec::new();
    no_eot.extend_from_slice(b"\xff\xff\xff\xffgetserversResponse");
    no_eot.extend_from_slice(&[b'\\', 127, 0, 0, 1, 0x6d, 0x38]);
    no_eot.push(b'\\');
    let parsed_no_eot = must_ok(
        parse_getservers_response(&no_eot),
        "parse response with trailing backslash",
    );
    assert!(
        !parsed_no_eot.reached_eot,
        "packet ending in trailing backslash without EOT must set reached_eot = false"
    );
    assert_eq!(
        parsed_no_eot.addresses,
        vec![ipv4_adr([127, 0, 0, 1], 27960)],
        "trailing backslash must not corrupt last valid server"
    );

    // Empty server list terminated by EOT.
    let empty_eot = b"\xff\xff\xff\xffgetserversResponse\\EOT\0\0\0";
    let parsed_empty = must_ok(parse_getservers_response(empty_eot), "parse empty EOT list");
    assert!(
        parsed_empty.addresses.is_empty(),
        "empty EOT packet must yield zero addresses"
    );
    assert!(
        parsed_empty.reached_eot,
        "empty EOT packet must set reached_eot = true"
    );
}

#[test]
fn parse_getservers_response_caps_at_max_servers_per_packet_and_still_detects_eot() {
    let mut addrs = Vec::with_capacity(MAX_SERVERSPERPACKET + 20);
    for idx in 0..(MAX_SERVERSPERPACKET + 20) {
        let hi = u8::try_from(idx / 256).unwrap_or(0);
        let lo = u8::try_from(idx % 256).unwrap_or(0);
        addrs.push(ipv4_adr([10, 1, hi, lo], 27960));
    }

    let wire = encode_getservers_response(&addrs, MasterProtocol::LegacyIpv4);
    let parsed = must_ok(parse_getservers_response(&wire), "parse oversized list");
    assert_eq!(
        parsed.addresses.len(),
        MAX_SERVERSPERPACKET,
        "decoded addresses must be capped at MAX_SERVERSPERPACKET"
    );
    assert_eq!(
        parsed.addresses.as_slice(),
        &addrs[..MAX_SERVERSPERPACKET],
        "first MAX_SERVERSPERPACKET entries must be preserved in order"
    );
    assert!(
        parsed.reached_eot,
        "EOT after MAX_SERVERSPERPACKET entries must still be detected"
    );
}

#[test]
fn parse_getservers_response_rejects_malformed_headers_delimiters_and_truncations() {
    // Invalid headers.
    let invalid_headers: &[&[u8]] = &[
        b"",
        b"\xff\xff\xff",
        b"getserversResponse\\EOT\0\0\0",
        b"\x00\x00\x00\x00getserversResponse\\EOT\0\0\0",
        b"\xff\xff\xff\xffstatusResponse\n\\hostname\\foo",
        b"\xff\xff\xff\xffgetserversResponse2\\EOT\0\0\0",
    ];
    for &bad in invalid_headers {
        assert_eq!(
            parse_getservers_response(bad),
            Err(MasterParseError::InvalidHeader),
            "expected InvalidHeader for {bad:?}"
        );
    }

    // Truncated IPv4 entries (1..=5 bytes after '\').
    for truncated_len in 1..=5 {
        let mut pkt = b"\xff\xff\xff\xffgetserversResponse\\".to_vec();
        pkt.extend_from_slice(&[192, 168, 1, 10, 0x6d][..truncated_len]);
        assert_eq!(
            parse_getservers_response(&pkt),
            Err(MasterParseError::TruncatedEntry),
            "expected TruncatedEntry for IPv4 entry of length {truncated_len}"
        );
    }

    // Truncated IPv6 entry in extended mode (1..=17 bytes after '/').
    for truncated_len in [1_usize, 8, 15, 16, 17] {
        let mut pkt = b"\xff\xff\xff\xffgetserversExtResponse/".to_vec();
        pkt.extend(std::iter::repeat_n(0x20_u8, truncated_len));
        assert_eq!(
            parse_getservers_response(&pkt),
            Err(MasterParseError::TruncatedEntry),
            "expected TruncatedEntry for IPv6 entry of length {truncated_len}"
        );
    }

    // Truncated EOT (only 5 bytes instead of 6).
    let truncated_eot = b"\xff\xff\xff\xffgetserversResponse\\EOT\0\0";
    assert_eq!(
        parse_getservers_response(truncated_eot),
        Err(MasterParseError::TruncatedEntry),
        "5-byte truncated EOT must fail with TruncatedEntry"
    );

    // IPv6 '/' delimiter inside a LegacyIpv4 response must be rejected with UnknownDelimiter(b'/').
    let mut ipv6_in_legacy = b"\xff\xff\xff\xffgetserversResponse/".to_vec();
    ipv6_in_legacy.extend_from_slice(&[0_u8; 16]);
    ipv6_in_legacy.extend_from_slice(&27960_u16.to_be_bytes());
    ipv6_in_legacy.extend_from_slice(b"\\EOT\0\0\0");
    assert_eq!(
        parse_getservers_response(&ipv6_in_legacy),
        Err(MasterParseError::UnknownDelimiter(b'/')),
        "IPv6 delimiter '/' must be rejected in legacy getserversResponse"
    );

    // Arbitrary unknown delimiter after a valid server entry.
    let mut bad_delim = b"\xff\xff\xff\xffgetserversExtResponse".to_vec();
    bad_delim.extend_from_slice(&[b'\\', 192, 0, 2, 1, 0x6d, 0x38]);
    bad_delim.push(b'?');
    bad_delim.extend_from_slice(&[192, 0, 2, 2, 0x6d, 0x39]);
    assert_eq!(
        parse_getservers_response(&bad_delim),
        Err(MasterParseError::UnknownDelimiter(b'?')),
        "unexpected '?' delimiter must report UnknownDelimiter(b'?')"
    );

    // Verify Display output is non-empty for every error variant.
    for err in [
        MasterParseError::InvalidHeader,
        MasterParseError::TruncatedEntry,
        MasterParseError::UnknownDelimiter(b'!'),
    ] {
        assert!(
            !err.to_string().is_empty(),
            "Display output must be non-empty for {err:?}"
        );
    }
}

// ============================================================================
// 3. Server Status & Info Response Parsers
// ============================================================================

#[test]
fn parse_status_response_extracts_info_and_quoted_players_with_spaces_and_colors() {
    let raw = concat!(
        "statusResponse\n",
        "\\challenge\\chal42\\sv_hostname\\^2ioq3 ^7Arena\\mapname\\q3dm17",
        "\\g_gametype\\4\\sv_maxclients\\16\\fraglimit\\30\\version\\ioq3 1.36\n",
        "12 45 \"^1Sarge The Boss\"\n",
        "-3 120 \"^4Visor   ^7(Bot)\"\n",
        "0 0 \"\"\n",
    );

    // Test both bare payload and full OOB-prefixed datagram.
    let mut with_oob = OOB_HEADER.to_vec();
    with_oob.extend_from_slice(raw.as_bytes());

    for (label, packet) in [("bare", raw.as_bytes()), ("oob", with_oob.as_slice())] {
        let parsed = must_some(
            parse_status_response(packet),
            &format!("parse_status_response ({label})"),
        );
        assert_eq!(
            parsed.hostname, "^2ioq3 ^7Arena",
            "hostname fallback from sv_hostname ({label})"
        );
        assert_eq!(parsed.mapname, "q3dm17", "mapname ({label})");
        assert_eq!(
            parsed.gametype, 4,
            "gametype fallback from g_gametype ({label})"
        );
        assert_eq!(
            parsed.clients, 3,
            "clients must equal parsed player count ({label})"
        );
        assert_eq!(parsed.max_clients, 16, "max_clients ({label})");
        assert_eq!(
            parsed.info_value("CHALLENGE"),
            Some("chal42"),
            "case-insensitive info_value lookup ({label})"
        );
        assert_eq!(
            parsed.info_value("fraglimit"),
            Some("30"),
            "extra cvar preserved in info vector ({label})"
        );
        assert_eq!(
            parsed.players,
            vec![
                ParsedPlayerStatus {
                    score: 12,
                    ping: 45,
                    name: "^1Sarge The Boss".to_owned(),
                },
                ParsedPlayerStatus {
                    score: -3,
                    ping: 120,
                    name: "^4Visor   ^7(Bot)".to_owned(),
                },
                ParsedPlayerStatus {
                    score: 0,
                    ping: 0,
                    name: String::new(),
                },
            ],
            "parsed player list mismatch ({label})"
        );
    }
}

#[test]
fn parse_status_response_handles_empty_players_crlf_and_trailing_nul() {
    let mut pkt = OOB_HEADER.to_vec();
    pkt.extend_from_slice(
        b"STATUSRESPONSE\r\n\\hostname\\Empty Duel\\mapname\\q3tourney2\\gametype\\1\\sv_maxclients\\2\r\n\0ignored garbage",
    );

    let parsed = must_some(parse_status_response(&pkt), "parse empty-player status");
    assert_eq!(parsed.hostname, "Empty Duel", "hostname from status");
    assert_eq!(parsed.mapname, "q3tourney2", "mapname from status");
    assert_eq!(parsed.gametype, 1, "gametype from status");
    assert_eq!(parsed.clients, 0, "empty server must report 0 clients");
    assert_eq!(parsed.max_clients, 2, "max_clients must be 2");
    assert!(
        parsed.players.is_empty(),
        "empty server must have no players"
    );
}

#[test]
fn parse_info_response_extracts_all_standard_fields() {
    let pkt = make_info_response("xyz789", "^3Longest Yard", "q3dm17", 6);
    let parsed = must_some(parse_info_response(&pkt), "parse OOB infoResponse");

    assert_eq!(parsed.hostname, "^3Longest Yard", "infoResponse hostname");
    assert_eq!(parsed.mapname, "q3dm17", "infoResponse mapname");
    assert_eq!(parsed.gametype, 0, "infoResponse gametype");
    assert_eq!(parsed.clients, 6, "infoResponse clients");
    assert_eq!(parsed.max_clients, 16, "infoResponse max_clients");
    assert!(
        parsed.players.is_empty(),
        "infoResponse does not contain player rows"
    );
    assert_eq!(
        parsed.info_value("challenge"),
        Some("xyz789"),
        "infoResponse challenge must be retrievable"
    );
    assert_eq!(
        parsed.info_value("protocol"),
        Some("68"),
        "infoResponse protocol must be retrievable"
    );

    // Bare (OOB-stripped) infoResponse also parses cleanly.
    let bare = b"infoResponse\n\\hostname\\LAN Box\\mapname\\q3ctf1\\gametype\\4\\clients\\2\\sv_maxclients\\8\n";
    let parsed_bare = must_some(parse_info_response(bare), "parse bare infoResponse");
    assert_eq!(parsed_bare.hostname, "LAN Box", "bare hostname");
    assert_eq!(parsed_bare.mapname, "q3ctf1", "bare mapname");
    assert_eq!(parsed_bare.gametype, 4, "bare gametype");
    assert_eq!(parsed_bare.clients, 2, "bare clients");
    assert_eq!(parsed_bare.max_clients, 8, "bare max_clients");
}

#[test]
fn status_and_info_parsers_reject_mismatched_and_malformed_packets() {
    let status_pkt = b"\xff\xff\xff\xffstatusResponse\n\\hostname\\Test\n1 20 \"Sarge\"\n";
    let info_pkt = b"\xff\xff\xff\xffinfoResponse\n\\hostname\\Test\\clients\\1";

    assert!(
        parse_info_response(status_pkt).is_none(),
        "parse_info_response must reject statusResponse packets"
    );
    assert!(
        parse_status_response(info_pkt).is_none(),
        "parse_status_response must reject infoResponse packets"
    );

    let bad_packets: &[&[u8]] = &[
        b"",
        b"\xff\xff\xff\xffinfoResponse",
        b"\xff\xff\xff\xffinfoResponse\n",
        b"\xff\xff\xff\xffinfoResponse\nnot_an_infostring",
        b"\x01\x02\x03\x04infoResponse\n\\hostname\\BadHeader",
        b"\xff\xff\xff\xffstatusResponse",
        b"\xff\xff\xff\xffstatusResponse\n",
        b"\xff\xff\xff\xffstatusResponse\nnot_an_infostring\n",
        b"\x01\x02\x03\x04statusResponse\n\\hostname\\BadHeader\n",
    ];
    for &bad in bad_packets {
        assert!(
            parse_info_response(bad).is_none(),
            "parse_info_response must reject malformed packet {bad:?}"
        );
        assert!(
            parse_status_response(bad).is_none(),
            "parse_status_response must reject malformed packet {bad:?}"
        );
    }
}

// ============================================================================
// 4. Bounded Ping Queue (ServerPingQueue)
// ============================================================================

#[test]
fn ping_queue_computes_rtt_and_records_info_for_ipv4_and_ipv6() {
    let mut queue = ServerPingQueue::new();
    let srv_v4 = ipv4_adr([198, 51, 100, 10], 27960);
    let srv_v6 = ipv6_adr(
        [
            0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x0a,
        ],
        27961,
    );

    let probe_v4 = must_some(queue.enqueue_ping(srv_v4, 1_000), "enqueue IPv4 ping");
    let probe_v6 = must_some(queue.enqueue_ping(srv_v6, 1_010), "enqueue IPv6 ping");
    let chal_v4 = extract_getinfo_challenge(&probe_v4);
    let chal_v6 = extract_getinfo_challenge(&probe_v6);
    assert_ne!(
        chal_v4, chal_v6,
        "distinct probes must emit distinct challenge tokens"
    );
    assert_eq!(queue.len(), 2, "two slots occupied");
    assert_eq!(queue.pending_count(), 2, "both slots pending");
    assert_eq!(queue.completed_count(), 0, "none completed yet");

    // Responses arrive out of order (IPv6 faster than IPv4).
    let resp_v6 = make_info_response(&chal_v6, "IPv6 Arena", "q3dm6", 4);
    let rtt_v6 = must_some(
        queue.handle_info_response(srv_v6, &resp_v6, 1_035),
        "IPv6 response must match",
    );
    assert_eq!(rtt_v6, 25, "IPv6 RTT must be 1035 - 1010 = 25 ms");

    let resp_v4 = make_info_response(&chal_v4, "IPv4 Arena", "q3dm17", 8);
    let rtt_v4 = must_some(
        queue.handle_info_response(srv_v4, &resp_v4, 1_068),
        "IPv4 response must match",
    );
    assert_eq!(rtt_v4, 68, "IPv4 RTT must be 1068 - 1000 = 68 ms");

    assert_eq!(queue.pending_count(), 0, "no pings left pending");
    assert_eq!(queue.completed_count(), 2, "both pings completed");

    let results = queue.results();
    assert_eq!(results.len(), 2, "results slice has both entries");
    assert_eq!(results[0].addr, srv_v4, "slot 0 addr");
    assert_eq!(results[0].completed_ping_ms, Some(68), "slot 0 RTT");
    assert_eq!(
        results[0].info.as_ref().map(|i| i.hostname.as_str()),
        Some("IPv4 Arena"),
        "slot 0 parsed hostname"
    );
    assert_eq!(results[1].addr, srv_v6, "slot 1 addr");
    assert_eq!(results[1].completed_ping_ms, Some(25), "slot 1 RTT");
    assert_eq!(
        results[1].info.as_ref().map(|i| i.mapname.as_str()),
        Some("q3dm6"),
        "slot 1 parsed mapname"
    );

    // Duplicate response for an already-completed entry must be ignored.
    assert!(
        queue
            .handle_info_response(srv_v4, &resp_v4, 1_500)
            .is_none(),
        "duplicate infoResponse must not overwrite completed RTT"
    );
    assert_eq!(
        queue.results()[0].completed_ping_ms,
        Some(68),
        "completed RTT must remain 68 ms"
    );
}

#[test]
fn ping_queue_rejects_mismatched_challenge_wrong_sender_and_missing_challenge() {
    let mut queue = ServerPingQueue::new();
    let server = ipv4_adr([203, 0, 113, 50], 27960);
    let wrong_ip = ipv4_adr([203, 0, 113, 51], 27960);
    let wrong_port = ipv4_adr([203, 0, 113, 50], 27961);

    let probe = must_some(queue.enqueue_ping(server, 2_000), "enqueue ping");
    let expected_chal = extract_getinfo_challenge(&probe);

    // Spoofed challenge from right address -> rejected, slot stays pending.
    let bad_chal_pkt = make_info_response("spoofed_challenge", "Fake", "q3dm1", 0);
    assert!(
        queue
            .handle_info_response(server, &bad_chal_pkt, 2_020)
            .is_none(),
        "challenge mismatch must be rejected"
    );

    // Response missing challenge key entirely -> rejected.
    let missing_chal_pkt = b"\xff\xff\xff\xffinfoResponse\n\\hostname\\NoChal\\clients\\1";
    assert!(
        queue
            .handle_info_response(server, missing_chal_pkt, 2_025)
            .is_none(),
        "infoResponse without challenge key must be rejected"
    );

    // Right challenge from wrong IP or wrong port -> rejected.
    let real_pkt = make_info_response(&expected_chal, "Legit Server", "q3dm17", 3);
    assert!(
        queue
            .handle_info_response(wrong_ip, &real_pkt, 2_030)
            .is_none(),
        "response from mismatched IP must be rejected"
    );
    assert!(
        queue
            .handle_info_response(wrong_port, &real_pkt, 2_035)
            .is_none(),
        "response from mismatched port must be rejected"
    );
    assert_eq!(
        queue.pending_count(),
        1,
        "rejected spoofed responses must not consume the pending slot"
    );

    // Legitimate response from matching server + challenge succeeds!
    let rtt = must_some(
        queue.handle_info_response(server, &real_pkt, 2_047),
        "legitimate response must still succeed after spoofed rejections",
    );
    assert_eq!(rtt, 47, "RTT must reflect legitimate reply timestamp");
}

#[test]
fn ping_queue_expires_timed_out_entries_without_dropping_fresh_or_completed() {
    let mut queue = ServerPingQueue::new();
    let old_pending = ipv4_adr([192, 0, 2, 1], 27960);
    let completed_srv = ipv4_adr([192, 0, 2, 2], 27960);
    let fresh_pending = ipv4_adr([192, 0, 2, 3], 27960);

    let old_probe = must_some(queue.enqueue_ping(old_pending, 1_000), "enqueue old");
    let old_chal = extract_getinfo_challenge(&old_probe);

    let comp_probe = must_some(
        queue.enqueue_ping(completed_srv, 1_000),
        "enqueue completed",
    );
    let comp_chal = extract_getinfo_challenge(&comp_probe);
    let comp_resp = make_info_response(&comp_chal, "Fast Server", "q3dm17", 2);
    assert_eq!(
        queue.handle_info_response(completed_srv, &comp_resp, 1_015),
        Some(15),
        "completed server RTT"
    );

    let _fresh_probe = must_some(queue.enqueue_ping(fresh_pending, 1_400), "enqueue fresh");

    // At t=1499 with timeout=500, old_pending elapsed=499 < 500 -> nothing expires yet.
    assert_eq!(
        queue.expire_timeouts(1_499, 500),
        0,
        "entry at elapsed == timeout - 1 must not expire"
    );
    assert_eq!(queue.len(), 3, "all three entries remain before timeout");

    // At t=1500 with timeout=500, old_pending elapsed=500 >= 500 -> expires;
    // completed_srv stays (completed), fresh_pending stays (elapsed=100 < 500).
    assert_eq!(
        queue.expire_timeouts(1_500, 500),
        1,
        "exactly old_pending must expire at elapsed == timeout"
    );
    assert_eq!(queue.len(), 2, "completed + fresh remain after expiry");
    assert_eq!(queue.completed_count(), 1, "completed slot preserved");
    assert_eq!(queue.pending_count(), 1, "fresh pending slot preserved");

    // A late reply for the expired server is now rejected.
    let late_resp = make_info_response(&old_chal, "Late Server", "q3dm17", 1);
    assert!(
        queue
            .handle_info_response(old_pending, &late_resp, 1_600)
            .is_none(),
        "late reply after timeout expiry must be ignored"
    );

    // Backwards clock step clamps RTT to 0 rather than returning negative.
    let mut clock_queue = ServerPingQueue::new();
    let probe = must_some(clock_queue.enqueue_ping(old_pending, 5_000), "enqueue");
    let chal = extract_getinfo_challenge(&probe);
    let resp = make_info_response(&chal, "Clock Skew", "q3dm17", 0);
    assert_eq!(
        clock_queue.handle_info_response(old_pending, &resp, 4_900),
        Some(0),
        "backward timestamp must clamp RTT to 0 ms"
    );
}

#[test]
fn ping_queue_enforces_32_slot_capacity_bound_and_rejects_invalid_or_duplicate_addrs() {
    let mut queue = ServerPingQueue::new();

    // Invalid addresses rejected.
    assert!(
        queue.enqueue_ping(NetAdr::default(), 100).is_none(),
        "NA_BAD must be rejected"
    );
    assert!(
        queue
            .enqueue_ping(
                NetAdr {
                    kind: NetAdrType::Bot,
                    ..NetAdr::default()
                },
                100
            )
            .is_none(),
        "NA_BOT must be rejected"
    );
    assert!(
        queue
            .enqueue_ping(ipv4_adr([192, 0, 2, 1], 0), 100)
            .is_none(),
        "IPv4 with port 0 must be rejected"
    );

    // Fill all MAX_PINGREQUESTS (32) slots.
    let mut first_chal = String::new();
    for i in 0..MAX_PINGREQUESTS {
        let octet = u8::try_from(i + 1).unwrap_or(1);
        let addr = ipv4_adr([10, 0, 0, octet], 27960);
        let start_ms = 1_000 + i32::try_from(i).unwrap_or(0) * 10;
        let pkt = must_some(
            queue.enqueue_ping(addr, start_ms),
            &format!("slot {i} within MAX_PINGREQUESTS must succeed"),
        );
        if i == 0 {
            first_chal = extract_getinfo_challenge(&pkt);
            // Duplicate in-flight ping to same address must be rejected.
            assert!(
                queue.enqueue_ping(addr, start_ms + 1).is_none(),
                "duplicate in-flight ping to same address must be rejected"
            );
        }
    }
    assert_eq!(
        queue.len(),
        MAX_PINGREQUESTS,
        "queue must hold exactly MAX_PINGREQUESTS (32) entries"
    );

    // 33rd distinct server must be rejected while queue is full.
    let overflow_addr = ipv4_adr([10, 0, 1, 1], 27960);
    assert!(
        queue.enqueue_ping(overflow_addr, 2_000).is_none(),
        "33rd ping must be rejected at 32-slot capacity bound"
    );

    // Completing slot 0 still holds its slot until drained; draining frees it.
    let first_addr = ipv4_adr([10, 0, 0, 1], 27960);
    let first_resp = make_info_response(&first_chal, "Server 1", "q3dm17", 1);
    assert_eq!(
        queue.handle_info_response(first_addr, &first_resp, 1_050),
        Some(50),
        "slot 0 completes"
    );
    assert!(
        queue.enqueue_ping(overflow_addr, 2_001).is_none(),
        "unconsumed completed slot still counts toward 32-slot capacity"
    );

    let drained = queue.drain_completed();
    assert_eq!(drained.len(), 1, "drain_completed returns slot 0");
    assert_eq!(
        queue.len(),
        MAX_PINGREQUESTS - 1,
        "draining completed slot frees capacity"
    );

    // Now the 33rd server fits into the freed slot.
    assert!(
        queue.enqueue_ping(overflow_addr, 2_002).is_some(),
        "freed slot must accept new ping"
    );
    assert_eq!(queue.len(), MAX_PINGREQUESTS, "queue is back to 32 slots");

    // Expiring oldest slots frees space again; clear empties everything.
    let expired = queue.expire_timeouts(2_000, 900);
    assert!(
        expired > 0,
        "older pending slots must expire once elapsed >= timeout_ms"
    );
    assert!(
        queue.len() < MAX_PINGREQUESTS,
        "expired slots must reduce queue length"
    );

    queue.clear();
    assert!(queue.is_empty(), "clear must empty the ping queue");
}

#[test]
fn parse_status_response_handles_non_utf8_bytes_and_skips_malformed_player_rows() {
    let mut pkt = OOB_HEADER.to_vec();
    pkt.extend_from_slice(b"statusResponse\n\\hostname\\Q3\xffArena\\mapname\\q3dm17\n");
    pkt.extend_from_slice(b"15 30 \"^1Sarge \xfeThe Boss\"\n");
    pkt.extend_from_slice(b"not_a_score not_a_ping \"Broken\"\n");
    pkt.extend_from_slice(b"7 55 \"^2Orbb\"\n");

    let parsed = must_some(
        parse_status_response(&pkt),
        "non-UTF-8 statusResponse must parse lossily without panicking",
    );
    assert!(
        parsed.hostname.starts_with("Q3") && parsed.hostname.ends_with("Arena"),
        "non-UTF-8 byte in hostname must be replaced lossily"
    );
    assert_eq!(
        parsed.players.len(),
        2,
        "malformed player line must be skipped while keeping valid rows"
    );
    assert_eq!(parsed.players[0].score, 15, "first player score");
    assert_eq!(parsed.players[0].ping, 30, "first player ping");
    assert_eq!(
        parsed.players[1],
        ParsedPlayerStatus {
            score: 7,
            ping: 55,
            name: "^2Orbb".to_owned(),
        },
        "second valid player must still be parsed after malformed line"
    );
    assert_eq!(
        parsed.clients, 2,
        "clients count matches parsed valid player rows"
    );
}

#[test]
fn parse_getservers_ext_skips_ipv6_zero_port_sentinel_and_ping_queue_supports_loopback() {
    let valid_v6 = ipv6_adr(
        [
            0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x77,
        ],
        27960,
    );
    let zero_v6 = ipv6_adr(
        [
            0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x99,
        ],
        0,
    );
    let wire =
        encode_getservers_response(&[zero_v6, valid_v6], MasterProtocol::ExtendedIpv4AndIpv6);
    let parsed = must_ok(
        parse_getservers_response(&wire),
        "parse extended response with IPv6 zero-port sentinel",
    );
    assert!(parsed.reached_eot, "EOT marker detected");
    assert_eq!(
        parsed.addresses,
        vec![valid_v6],
        "IPv6 zero-port sentinel must be ignored"
    );

    // Loopback server ping + completed_results() filtering.
    let mut queue = ServerPingQueue::new();
    let loop_adr = NetAdr::loopback();
    let pending_adr = ipv4_adr([198, 51, 100, 77], 27960);

    let loop_probe = must_some(queue.enqueue_ping(loop_adr, 500), "enqueue loopback ping");
    let _pending_probe = must_some(queue.enqueue_ping(pending_adr, 500), "enqueue pending ping");
    let loop_chal = extract_getinfo_challenge(&loop_probe);
    let loop_resp = make_info_response(&loop_chal, "Local Listen", "q3dm1", 1);

    assert_eq!(
        queue.handle_info_response(loop_adr, &loop_resp, 502),
        Some(2),
        "loopback ping RTT must be 2 ms"
    );

    let completed: Vec<NetAdr> = queue.completed_results().map(|e| e.addr).collect();
    assert_eq!(
        completed,
        vec![loop_adr],
        "completed_results() must yield only completed entries"
    );
    assert!(
        queue.results()[0].is_completed(),
        "loopback slot must report is_completed() == true"
    );
    assert!(
        !queue.results()[1].is_completed(),
        "pending slot must report is_completed() == false"
    );
}
