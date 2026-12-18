//! Integration tests for `ioq3_server::sv_rotation` (CIDR banlist persistence,
//! `vstr` map rotation engine, and admin console table formatters).

use std::error::Error;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ioq3_qcommon::net::{NetAdr, NetAdrType};
use ioq3_server::sv_rotation::{
    BanAction, BanIpAddr, BanParseError, ClientRowState, MAX_SERVER_BANS, MapRotation,
    MapRotationEntry, ServerBanEntry, ServerBanList, StatusClientRow, format_info_table,
    format_status_table,
};

fn v4(a: u8, b: u8, c: u8, d: u8) -> BanIpAddr {
    BanIpAddr::V4([a, b, c, d])
}

fn v6(text: &str) -> BanIpAddr {
    match text.parse::<Ipv6Addr>() {
        Ok(parsed) => BanIpAddr::V6(parsed.octets()),
        Err(err) => panic!("invalid IPv6 literal {text:?} in test: {err}"),
    }
}

// ============================================================================
// Persistent CIDR Ban & Exception List (`serverbans.dat`)
// ============================================================================

#[test]
fn ipv4_cidr_prefixes_and_wildcards_match_expected_ranges() {
    let mut bans = ServerBanList::new();
    bans.add_cidr("192.168.1.0/24", BanAction::Ban)
        .expect("valid IPv4 /24 ban should succeed");
    bans.add_cidr("172.16.0.0/16", BanAction::Ban)
        .expect("valid IPv4 /16 ban should succeed");
    bans.add_cidr("10.0.0.42", BanAction::Ban)
        .expect("bare IPv4 host ban should default to /32");
    bans.add_cidr("203.0.113.0/25", BanAction::Ban)
        .expect("non-byte-aligned IPv4 /25 ban should succeed");
    bans.add_cidr("198.51.100.*", BanAction::Ban)
        .expect("trailing single wildcard should parse as /24");
    bans.add_cidr("198.18.*.*", BanAction::Ban)
        .expect("trailing double wildcard should parse as /16");
    bans.add_cidr("11.*.*.*", BanAction::Ban)
        .expect("trailing triple wildcard should parse as /8");

    assert_eq!(bans.len(), 7, "all seven IPv4 ban rules should be stored");
    assert_eq!(
        bans.entries()[2],
        ServerBanEntry {
            is_exception: BanAction::Ban,
            ip: v4(10, 0, 0, 42),
            subnet_bits: 32,
        },
        "bare IPv4 entry should record subnet_bits = 32"
    );
    assert_eq!(
        bans.entries()[4],
        ServerBanEntry {
            is_exception: BanAction::Ban,
            ip: v4(198, 51, 100, 0),
            subnet_bits: 24,
        },
        "198.51.100.* should normalize to 198.51.100.0/24"
    );
    assert_eq!(
        bans.entries()[5].subnet_bits,
        16,
        "198.18.*.* should normalize to /16"
    );
    assert_eq!(
        bans.entries()[6].subnet_bits,
        8,
        "11.*.*.* should normalize to /8"
    );

    // /24 checks
    assert!(
        bans.is_ip_banned(v4(192, 168, 1, 0)),
        "192.168.1.0 must match /24 ban"
    );
    assert!(
        bans.is_ip_banned(v4(192, 168, 1, 255)),
        "192.168.1.255 must match /24 ban"
    );
    assert!(
        !bans.is_ip_banned(v4(192, 168, 2, 1)),
        "192.168.2.1 must not match 192.168.1.0/24 ban"
    );

    // /16 checks
    assert!(
        bans.is_ip_banned(v4(172, 16, 254, 12)),
        "172.16.254.12 must match /16 ban"
    );
    assert!(
        !bans.is_ip_banned(v4(172, 17, 0, 1)),
        "172.17.0.1 must not match 172.16.0.0/16 ban"
    );

    // /32 checks
    assert!(
        bans.is_ip_banned(v4(10, 0, 0, 42)),
        "exact /32 host must be banned"
    );
    assert!(
        !bans.is_ip_banned(v4(10, 0, 0, 43)),
        "adjacent IP must not match /32 host ban"
    );

    // Non-octet /25 boundary checks (0..=127 banned, 128..=255 allowed)
    assert!(
        bans.is_ip_banned(v4(203, 0, 113, 127)),
        "203.0.113.127 must match /25 lower half"
    );
    assert!(
        !bans.is_ip_banned(v4(203, 0, 113, 128)),
        "203.0.113.128 must not match /25 lower half"
    );

    // Wildcard checks
    assert!(
        bans.is_ip_banned(v4(198, 51, 100, 77)),
        "198.51.100.77 must match 198.51.100.*"
    );
    assert!(
        bans.is_ip_banned(v4(198, 18, 99, 1)),
        "198.18.99.1 must match 198.18.*.*"
    );
    assert!(
        bans.is_ip_banned(v4(11, 22, 33, 44)),
        "11.22.33.44 must match 11.*.*.*"
    );
    assert!(
        !bans.is_ip_banned(v4(12, 0, 0, 1)),
        "12.0.0.1 must not match 11.*.*.*"
    );
}

#[test]
fn ipv6_cidr_prefixes_and_family_isolation() {
    let mut bans = ServerBanList::new();
    bans.add_cidr("2001:db8::/32", BanAction::Ban)
        .expect("valid IPv6 /32 ban should succeed");
    bans.add_cidr("fe80::/64", BanAction::Ban)
        .expect("valid IPv6 /64 ban should succeed");
    bans.add_cidr("2606:2800:220:1:248:1893:25c8:1946", BanAction::Ban)
        .expect("bare IPv6 host ban should default to /128");
    bans.add_cidr("fc00:1000::/35", BanAction::Ban)
        .expect("non-byte-aligned IPv6 /35 ban should succeed");

    assert_eq!(
        bans.entries()[2].subnet_bits,
        128,
        "bare IPv6 address must default to /128"
    );

    // /32 checks
    assert!(
        bans.is_ip_banned(v6("2001:db8:abcd:1234::99")),
        "address within 2001:db8::/32 must be banned"
    );
    assert!(
        !bans.is_ip_banned(v6("2001:db9::1")),
        "address outside 2001:db8::/32 must not be banned"
    );

    // /64 checks
    assert!(
        bans.is_ip_banned(v6("fe80::dead:beef:cafe:1")),
        "address within fe80::/64 must be banned"
    );
    assert!(
        !bans.is_ip_banned(v6("fe80:0:0:1::1")),
        "address with different /64 subnet must not be banned"
    );

    // /128 checks
    assert!(
        bans.is_ip_banned(v6("2606:2800:220:1:248:1893:25c8:1946")),
        "exact /128 IPv6 host must be banned"
    );
    assert!(
        !bans.is_ip_banned(v6("2606:2800:220:1:248:1893:25c8:1947")),
        "adjacent IPv6 host must not match /128 ban"
    );

    // Non-octet /35 check (byte 4 high 3 bits: 0x10 has top 3 bits 000, matching 0x00..=0x1f)
    assert!(
        bans.is_ip_banned(v6("fc00:1000:1fff::1")),
        "fc00:1000:1fff::1 must match fc00:1000::/35"
    );
    assert!(
        !bans.is_ip_banned(v6("fc00:1000:2000::1")),
        "fc00:1000:2000::1 must not match fc00:1000::/35"
    );

    // Address family isolation: IPv6 bans never match IPv4 addresses
    assert!(
        !bans.is_ip_banned(v4(32, 1, 13, 184)),
        "IPv6 bans must never match IPv4 addresses even with identical leading bytes"
    );
}

#[test]
fn exception_overrides_broader_subnet_ban_regardless_of_entry_order() {
    // Case 1: Ban added BEFORE exception (IPv4 and IPv6).
    let mut bans = ServerBanList::new();
    bans.add_cidr("192.168.1.0/24", BanAction::Ban)
        .expect("subnet ban should succeed");
    bans.add_cidr("192.168.1.42/32", BanAction::Exception)
        .expect("host exception should succeed");
    bans.add_cidr("2001:db8::/32", BanAction::Ban)
        .expect("IPv6 subnet ban should succeed");
    bans.add_cidr("2001:db8:1::/48", BanAction::Exception)
        .expect("IPv6 sub-prefix exception should succeed");

    assert!(
        !bans.is_ip_banned(v4(192, 168, 1, 42)),
        "excepted IPv4 host must override /24 ban"
    );
    assert!(
        bans.is_ip_banned(v4(192, 168, 1, 43)),
        "non-excepted neighbor in /24 must remain banned"
    );
    assert!(
        !bans.is_ip_banned(v6("2001:db8:1::99")),
        "excepted IPv6 /48 must override /32 ban"
    );
    assert!(
        bans.is_ip_banned(v6("2001:db8:2::99")),
        "non-excepted IPv6 host in /32 must remain banned"
    );

    // Removing the IPv4 exception (index 1) restores the underlying /24 ban.
    let removed = bans.remove_index(1);
    assert_eq!(
        removed,
        Some(ServerBanEntry {
            is_exception: BanAction::Exception,
            ip: v4(192, 168, 1, 42),
            subnet_bits: 32,
        }),
        "remove_index(1) must return the removed exception entry"
    );
    assert!(
        bans.is_ip_banned(v4(192, 168, 1, 42)),
        "host must become banned again after its exception is removed"
    );
    assert_eq!(
        bans.remove_index(99),
        None,
        "out-of-bounds remove_index must return None"
    );

    // Case 2: Exception added BEFORE ban still overrides.
    let mut reversed = ServerBanList::new();
    reversed
        .add_cidr("10.10.10.5", BanAction::Exception)
        .expect("leading exception should succeed");
    reversed
        .add_cidr("10.0.0.0/8", BanAction::Ban)
        .expect("broad /8 ban should succeed");

    assert!(
        !reversed.is_ip_banned(v4(10, 10, 10, 5)),
        "exception added before broad ban must still exempt the host"
    );
    assert!(
        reversed.is_ip_banned(v4(10, 10, 10, 6)),
        "other addresses in 10.0.0.0/8 must be banned"
    );
}

#[test]
fn serverbans_dat_parse_and_format_round_trip() {
    let dat_with_comments = "\
# Quake III Arena persistent banlist
// Leading blank lines and comments are ignored

0 192.168.1.0 24\r
1 192.168.1.10 32
0 2001:db8:: 32
1 2001:db8::1 128

// End of file
";

    let parsed = ServerBanList::parse_serverbans_dat(dat_with_comments)
        .expect("valid serverbans.dat should parse");
    assert_eq!(
        parsed.len(),
        4,
        "four non-comment entries should be parsed from serverbans.dat"
    );
    assert!(
        !parsed.is_ip_banned(v4(192, 168, 1, 10)),
        "parsed IPv4 exception must override parsed /24 ban"
    );
    assert!(
        parsed.is_ip_banned(v4(192, 168, 1, 11)),
        "parsed IPv4 /24 ban must match non-excepted hosts"
    );
    assert!(
        !parsed.is_ip_banned(v6("2001:db8::1")),
        "parsed IPv6 exception must override parsed /32 ban"
    );
    assert!(
        parsed.is_ip_banned(v6("2001:db8::2")),
        "parsed IPv6 /32 ban must match non-excepted hosts"
    );

    let serialized = parsed.format_serverbans_dat();
    let expected = "\
0 192.168.1.0 24
1 192.168.1.10 32
0 2001:db8:: 32
1 2001:db8::1 128
";
    assert_eq!(
        serialized, expected,
        "format_serverbans_dat must match ioq3 SV_WriteBans wire format"
    );

    let reparsed = ServerBanList::parse_serverbans_dat(&serialized)
        .expect("formatted serverbans.dat must re-parse cleanly");
    assert_eq!(
        reparsed, parsed,
        "serverbans.dat parse -> format -> parse must round-trip identically"
    );
    assert_eq!(
        reparsed.format_serverbans_dat(),
        serialized,
        "re-serialized serverbans.dat must be byte-for-byte identical"
    );

    let empty = ServerBanList::parse_serverbans_dat("  \n# only comment\n// another\n")
        .expect("comments-only serverbans.dat should produce empty list");
    assert!(
        empty.is_empty(),
        "comments-only input must yield empty list"
    );
    assert_eq!(
        empty.format_serverbans_dat(),
        "",
        "empty banlist must serialize to an empty string"
    );
}

#[test]
fn invalid_cidr_and_serverbans_dat_inputs_are_rejected() {
    let mut bans = ServerBanList::new();

    // InvalidFormat cases
    for bad in [
        "",
        "   ",
        "192.168.1.0/24/8",
        "192.168.1.0 24",
        "10.0.0.1 /24",
    ] {
        assert_eq!(
            bans.add_cidr(bad, BanAction::Ban),
            Err(BanParseError::InvalidFormat),
            "malformed CIDR '{bad}' must return InvalidFormat"
        );
    }

    // InvalidIp cases
    for bad in [
        "999.1.2.3/24",
        "not-an-ip",
        "192.168.1",
        "192.*.1.1",
        "192.168.*",
        "192.168.1.2.*",
        "192.168.01.*",
        "192.168.1.*/24",
        "2001:db8:::1/64",
        "[::1]/128",
    ] {
        assert_eq!(
            bans.add_cidr(bad, BanAction::Ban),
            Err(BanParseError::InvalidIp),
            "invalid IP/wildcard '{bad}' must return InvalidIp"
        );
    }

    // InvalidSubnet cases
    for bad in [
        "192.168.1.0/0",
        "192.168.1.0/33",
        "192.168.1.0/-1",
        "192.168.1.0/+24",
        "192.168.1.0/abc",
        "192.168.1.0/",
        "2001:db8::/0",
        "2001:db8::/129",
        "*.*.*.*",
    ] {
        assert_eq!(
            bans.add_cidr(bad, BanAction::Ban),
            Err(BanParseError::InvalidSubnet),
            "invalid subnet '{bad}' must return InvalidSubnet"
        );
    }

    assert!(
        bans.is_empty(),
        "rejected entries must leave the banlist completely unmodified"
    );

    // Invalid serverbans.dat lines
    assert_eq!(
        ServerBanList::parse_serverbans_dat("2 192.168.1.0 24\n"),
        Err(BanParseError::InvalidFormat),
        "flag other than 0/1 in serverbans.dat must return InvalidFormat"
    );
    assert_eq!(
        ServerBanList::parse_serverbans_dat("0 192.168.1.0\n"),
        Err(BanParseError::InvalidFormat),
        "missing subnet column in serverbans.dat must return InvalidFormat"
    );
    assert_eq!(
        ServerBanList::parse_serverbans_dat("0 192.168.1.0 24 extra\n"),
        Err(BanParseError::InvalidFormat),
        "extra trailing column in serverbans.dat must return InvalidFormat"
    );
    assert_eq!(
        ServerBanList::parse_serverbans_dat("0 300.1.2.3 24\n"),
        Err(BanParseError::InvalidIp),
        "invalid IP in serverbans.dat must return InvalidIp"
    );
    assert_eq!(
        ServerBanList::parse_serverbans_dat("0 192.168.1.0 33\n"),
        Err(BanParseError::InvalidSubnet),
        "IPv4 subnet > 32 in serverbans.dat must return InvalidSubnet"
    );
    assert_eq!(
        ServerBanList::parse_serverbans_dat("1 2001:db8:: 0\n"),
        Err(BanParseError::InvalidSubnet),
        "IPv6 subnet 0 in serverbans.dat must return InvalidSubnet"
    );

    // Verify Display + std::error::Error implementation on every variant
    for err in [
        BanParseError::InvalidFormat,
        BanParseError::InvalidIp,
        BanParseError::InvalidSubnet,
        BanParseError::ListFull,
    ] {
        let std_err: &dyn Error = &err;
        assert!(
            !std_err.to_string().is_empty(),
            "Display message for {err:?} must not be empty"
        );
    }
}

#[test]
fn max_server_bans_capacity_limit_is_enforced() {
    assert_eq!(
        MAX_SERVER_BANS, 1024,
        "MAX_SERVER_BANS must match SERVER_MAXBANS (1024)"
    );

    let mut bans = ServerBanList::new();
    for idx in 0..MAX_SERVER_BANS {
        let hi = u8::try_from(idx / 256).expect("idx / 256 fits in u8");
        let lo = u8::try_from(idx % 256).expect("idx % 256 fits in u8");
        let cidr = format!("10.0.{hi}.{lo}/32");
        bans.add_cidr(&cidr, BanAction::Ban)
            .expect("adding within MAX_SERVER_BANS must succeed");
    }

    assert_eq!(
        bans.len(),
        MAX_SERVER_BANS,
        "banlist should reach exact capacity MAX_SERVER_BANS"
    );
    assert_eq!(
        bans.add_cidr("10.1.0.1/32", BanAction::Ban),
        Err(BanParseError::ListFull),
        "adding entry #1025 must fail with ListFull"
    );

    // Round-trip at full capacity + trailing comment must succeed
    let mut full_dat = bans.format_serverbans_dat();
    full_dat.push_str("# trailing comment at max capacity\n\n");
    let reparsed = ServerBanList::parse_serverbans_dat(&full_dat)
        .expect("serverbans.dat with exactly MAX_SERVER_BANS entries should parse");
    assert_eq!(
        reparsed.len(),
        MAX_SERVER_BANS,
        "reparsed full banlist should contain MAX_SERVER_BANS entries"
    );

    // One extra line beyond MAX_SERVER_BANS must fail with ListFull
    full_dat.push_str("0 10.1.0.1 32\n");
    assert_eq!(
        ServerBanList::parse_serverbans_dat(&full_dat),
        Err(BanParseError::ListFull),
        "serverbans.dat exceeding MAX_SERVER_BANS must return ListFull"
    );

    // Removing one entry frees a slot; clearing empties the list
    assert!(
        bans.remove_index(0).is_some(),
        "removing index 0 from full list must succeed"
    );
    bans.add_cidr("10.1.0.1/32", BanAction::Exception)
        .expect("adding after removing one entry must succeed");
    assert_eq!(
        bans.len(),
        MAX_SERVER_BANS,
        "list should again be at capacity after refill"
    );

    bans.clear();
    assert!(bans.is_empty(), "clear must remove all stored entries");
}

#[test]
fn ban_ip_addr_conversions_and_formatting() {
    let ip4 = BanIpAddr::from(Ipv4Addr::new(192, 0, 2, 10));
    assert_eq!(
        ip4.to_string(),
        "192.0.2.10",
        "IPv4 Display must format dotted quad"
    );
    assert_eq!(
        "192.0.2.10".parse::<BanIpAddr>(),
        Ok(ip4),
        "FromStr must parse IPv4"
    );

    let ip6 = BanIpAddr::from(IpAddr::V6(Ipv6Addr::LOCALHOST));
    assert_eq!(
        ip6.to_string(),
        "::1",
        "IPv6 Display must compress loopback"
    );
    assert_eq!(
        "::1".parse::<BanIpAddr>(),
        Ok(ip6),
        "FromStr must parse IPv6"
    );

    let net_v4 = NetAdr {
        kind: NetAdrType::Ip,
        ip: [192, 0, 2, 10],
        ..NetAdr::default()
    };
    assert_eq!(
        BanIpAddr::try_from(net_v4),
        Ok(ip4),
        "TryFrom<NetAdr> must convert NA_IP"
    );

    let net_v6 = NetAdr {
        kind: NetAdrType::Ip6,
        ip6: Ipv6Addr::LOCALHOST.octets(),
        ..NetAdr::default()
    };
    assert_eq!(
        BanIpAddr::try_from(net_v6),
        Ok(ip6),
        "TryFrom<NetAdr> must convert NA_IP6"
    );

    let loopback = NetAdr {
        kind: NetAdrType::Loopback,
        ..NetAdr::default()
    };
    assert_eq!(
        BanIpAddr::try_from(loopback),
        Err(BanParseError::InvalidIp),
        "TryFrom<NetAdr> must reject non-IP loopback address"
    );
}

// ============================================================================
// Map Rotation Engine (`vstr` cycle)
// ============================================================================

#[test]
fn map_rotation_cycles_wraps_resets_and_jumps() {
    let mut rotation = MapRotation::new(vec![
        MapRotationEntry::new("q3dm1"),
        MapRotationEntry::new("q3dm7"),
        MapRotationEntry::new("q3dm17"),
    ]);

    assert_eq!(rotation.len(), 3, "rotation should contain three maps");
    assert!(!rotation.is_empty(), "rotation should not be empty");
    assert_eq!(
        rotation.current().map(|e| e.map_name.as_str()),
        Some("q3dm1"),
        "initial map must be q3dm1"
    );

    assert_eq!(
        rotation.advance().map(|e| e.map_name.as_str()),
        Some("q3dm7"),
        "first advance should move to q3dm7"
    );
    assert_eq!(
        rotation.advance().map(|e| e.map_name.as_str()),
        Some("q3dm17"),
        "second advance should move to q3dm17"
    );
    assert_eq!(
        rotation.advance().map(|e| e.map_name.as_str()),
        Some("q3dm1"),
        "third advance must wrap cyclically back to q3dm1"
    );

    // Case-insensitive jump_to_map
    assert!(
        rotation.jump_to_map("Q3DM17"),
        "jump_to_map should match map names case-insensitively"
    );
    assert_eq!(
        rotation.current_index(),
        2,
        "cursor should now be at index 2"
    );
    assert_eq!(
        rotation.current().map(|e| e.map_name.as_str()),
        Some("q3dm17"),
        "current map must be q3dm17 after jump"
    );

    // Nonexistent map leaves cursor unchanged
    assert!(
        !rotation.jump_to_map("q3tourney4"),
        "unknown map should return false from jump_to_map"
    );
    assert_eq!(
        rotation.current_index(),
        2,
        "failed jump_to_map must preserve existing cursor"
    );

    // Reset returns to first entry
    rotation.reset();
    assert_eq!(
        rotation.current_index(),
        0,
        "reset must restore cursor to index 0"
    );
    assert_eq!(
        rotation.current().map(|e| e.map_name.as_str()),
        Some("q3dm1"),
        "current map must be q3dm1 after reset"
    );
}

#[test]
fn map_rotation_empty_and_single_entry_edge_cases() {
    let mut empty = MapRotation::new(Vec::new());
    assert!(empty.is_empty(), "empty rotation must report is_empty()");
    assert_eq!(
        empty.current(),
        None,
        "empty rotation current() must be None"
    );
    assert_eq!(
        empty.advance(),
        None,
        "empty rotation advance() must be None"
    );
    assert!(
        !empty.jump_to_map("q3dm1"),
        "empty rotation jump_to_map() must return false"
    );
    assert_eq!(
        empty.export_vstr_cfg(),
        "",
        "empty rotation must export empty vstr config"
    );

    let mut single = MapRotation::new(vec![MapRotationEntry::new("q3dm17")]);
    assert_eq!(
        single.advance().map(|e| e.map_name.as_str()),
        Some("q3dm17"),
        "single-map rotation advance must wrap onto itself"
    );
    assert_eq!(
        single.export_vstr_cfg(),
        "set d1 \"map q3dm17 ; set nextmap vstr d1\"\nvstr d1\n",
        "single-map rotation vstr cfg must loop d1 -> d1"
    );
}

#[test]
fn map_rotation_export_vstr_cfg_classic_and_cvar_overrides() {
    let classic = MapRotation::new(vec![
        MapRotationEntry::new("q3dm1"),
        MapRotationEntry::new("q3dm7"),
        MapRotationEntry::new("q3dm17"),
    ]);
    let expected_classic = "\
set d1 \"map q3dm1 ; set nextmap vstr d2\"
set d2 \"map q3dm7 ; set nextmap vstr d3\"
set d3 \"map q3dm17 ; set nextmap vstr d1\"
vstr d1
";
    assert_eq!(
        classic.export_vstr_cfg(),
        expected_classic,
        "classic vstr config must emit exact d1..dN cycle ending with vstr d1"
    );

    let mixed = MapRotation::new(vec![
        MapRotationEntry {
            map_name: "q3ctf1".to_owned(),
            gametype: Some(4),
            frag_limit: Some(8),
            time_limit: Some(20),
        },
        MapRotationEntry {
            map_name: "q3dm6".to_owned(),
            gametype: Some(0),
            frag_limit: Some(30),
            time_limit: None,
        },
        MapRotationEntry {
            map_name: "q3tourney2".to_owned(),
            gametype: None,
            frag_limit: None,
            time_limit: Some(15),
        },
    ]);
    let expected_mixed = "\
set d1 \"set g_gametype 4 ; set fraglimit 8 ; set timelimit 20 ; map q3ctf1 ; set nextmap vstr d2\"
set d2 \"set g_gametype 0 ; set fraglimit 30 ; map q3dm6 ; set nextmap vstr d3\"
set d3 \"set timelimit 15 ; map q3tourney2 ; set nextmap vstr d1\"
vstr d1
";
    assert_eq!(
        mixed.export_vstr_cfg(),
        expected_mixed,
        "vstr export must emit optional g_gametype, fraglimit, and timelimit overrides before map"
    );
}

// ============================================================================
// Admin Table Formatters (`SV_Status_f`, `SV_DumpUser_f`, `SV_Serverinfo_f`)
// ============================================================================

#[test]
fn format_status_table_renders_aligned_rows_color_padding_and_states() {
    let clients = vec![
        StatusClientRow {
            slot: 0,
            score: 12,
            ping: 35,
            name: "^1Sarge".to_owned(),
            address: "192.168.1.5:27960".to_owned(),
            qport: 12345,
            rate: 25000,
            is_zombie: ClientRowState::Active,
        },
        StatusClientRow {
            slot: 1,
            score: 0,
            ping: 0,
            name: "Connecting".to_owned(),
            address: "loopback".to_owned(),
            qport: 777,
            rate: 16000,
            is_zombie: ClientRowState::Connected,
        },
        StatusClientRow {
            slot: 2,
            score: -2,
            ping: 999,
            name: "Dropped".to_owned(),
            address: "bot".to_owned(),
            qport: 0,
            rate: 16384,
            is_zombie: ClientRowState::Zombie,
        },
        StatusClientRow {
            slot: 4,
            score: 3,
            ping: 15000,
            name: "VeryLongPlayerNameExceeding15".to_owned(),
            address: "[2001:db8:85a3::8a2e:370:7334]:27960".to_owned(),
            qport: 4444,
            rate: 20000,
            is_zombie: ClientRowState::Active,
        },
    ];

    let table = format_status_table("q3dm17", &clients);
    let lines: Vec<&str> = table.lines().collect();

    assert_eq!(
        lines.len(),
        8,
        "table must emit 3 header lines, 4 rows, and 1 blank line"
    );
    assert_eq!(lines[0], "map: q3dm17", "first line must be map header");
    assert_eq!(
        lines[1], "num score ping name            address               qport rate",
        "second line must be status column header"
    );
    assert_eq!(
        lines[2], "--- ----- ---- --------------- --------------------- ----- -----",
        "third line must be dashed column underline"
    );
    assert_eq!(
        lines[3], "  0    12   35 ^1Sarge           ^7192.168.1.5:27960     12345 25000",
        "colored name must be padded by visible width with ^7 color reset before address"
    );
    assert_eq!(
        lines[4], "  1     0 CNCT Connecting      ^7loopback                777 16000",
        "Connected client must display CNCT in ping column"
    );
    assert_eq!(
        lines[5], "  2    -2 ZMBI Dropped         ^7bot                       0 16384",
        "Zombie client must display ZMBI in ping column"
    );
    assert_eq!(
        lines[6],
        "  4     3 9999 VeryLongPlayerNameExceeding15 ^7[2001:db8:85a3::8a2e:370:7334]:27960  4444 20000",
        "ping must clamp to 9999 and overflowing name/address must keep at least one separating space"
    );
    assert_eq!(
        lines[7], "",
        "status table must conclude with a trailing blank line"
    );

    let empty_table = format_status_table("q3dm1", &[]);
    assert_eq!(
        empty_table,
        "map: q3dm1\nnum score ping name            address               qport rate\n--- ----- ---- --------------- --------------------- ----- -----\n\n",
        "empty client list must still render map and column headers"
    );
}

#[test]
fn matches_prefix_edge_cases_and_action_flags() {
    assert_eq!(
        BanAction::Ban.as_dat_flag(),
        0,
        "Ban must serialize as flag 0"
    );
    assert_eq!(
        BanAction::Exception.as_dat_flag(),
        1,
        "Exception must serialize as flag 1"
    );
    assert_eq!(
        BanAction::from_dat_flag("0"),
        Ok(BanAction::Ban),
        "flag '0' must parse as Ban"
    );
    assert_eq!(
        BanAction::from_dat_flag("1"),
        Ok(BanAction::Exception),
        "flag '1' must parse as Exception"
    );
    assert_eq!(
        BanAction::from_dat_flag("yes"),
        Err(BanParseError::InvalidFormat),
        "non-binary flag must return InvalidFormat"
    );

    // /1 IPv4 prefix (0.0.0.0..=127.255.255.255 vs 128.0.0.0..=255.255.255.255)
    assert!(
        v4(0, 0, 0, 0).matches_prefix(v4(127, 255, 255, 255), 1),
        "0.0.0.0/1 must match 127.255.255.255"
    );
    assert!(
        !v4(0, 0, 0, 0).matches_prefix(v4(128, 0, 0, 0), 1),
        "0.0.0.0/1 must not match 128.0.0.0"
    );

    // Manually constructed entry with out-of-range subnet_bits > 32 clamps safely to /32
    let clamped = ServerBanEntry {
        is_exception: BanAction::Ban,
        ip: v4(192, 168, 0, 1),
        subnet_bits: 99,
    };
    assert!(
        clamped.matches(v4(192, 168, 0, 1)),
        "clamped /99 entry must match exact IPv4 host"
    );
    assert!(
        !clamped.matches(v4(192, 168, 0, 2)),
        "clamped /99 entry must not match different IPv4 host"
    );
}

#[test]
fn format_info_table_matches_info_print_for_dumpuser_and_serverinfo() {
    let dumpuser = format_info_table("userinfo", "\\name\\^1Sarge\\rate\\25000\\snaps\\20");
    let expected_dumpuser = "\
userinfo
--------
name                 ^1Sarge
rate                 25000
snaps                20
";
    assert_eq!(
        dumpuser, expected_dumpuser,
        "dumpuser table must align keys to 20 chars plus one separator space"
    );

    let serverinfo = format_info_table(
        "Server info settings:",
        "\\sv_hostname\\ArenaServer\\mapname\\q3dm17\\very_long_serverinfo_key_name\\enabled",
    );
    let expected_serverinfo = "\
Server info settings:
---------------------
sv_hostname          ArenaServer
mapname              q3dm17
very_long_serverinfo_key_name enabled
";
    assert_eq!(
        serverinfo, expected_serverinfo,
        "serverinfo table must match title underline and preserve keys >= 20 chars"
    );

    let dangling = format_info_table("", "\\mapname\\q3dm17\\orphan_key");
    let expected_dangling = "\
mapname              q3dm17
orphan_key           MISSING VALUE
";
    assert_eq!(
        dangling, expected_dangling,
        "empty title should omit header and odd trailing key must print MISSING VALUE"
    );
}
