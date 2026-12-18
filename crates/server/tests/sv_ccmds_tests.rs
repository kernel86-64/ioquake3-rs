//! Integration tests for `ioq3_server::sv_ccmds` (console commands and bot client bridge).

use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::net::{NetAdr, NetAdrType};
use ioq3_server::sv_ccmds::{
    BanKind, BotError, ClientSlotState, ClientSlotSummary, DEFAULT_BOT_RATE,
    DEFAULT_MAP_RESTART_DELAY, GT_SINGLE_PLAYER, MAX_BOT_RELIABLE_COMMANDS, MAX_DEBUGPOLY_POINTS,
    MAX_DEBUGPOLYS, MAX_QPATH, MapCommandMode, SINGLE_PLAYER_MAX_CLIENTS, ServerAdminAction,
    ServerCmdError, SvBotManager, dispatch_server_command, find_player_by_name_or_slot,
    find_player_by_num, format_console_say, format_console_tell, format_dump_user,
    format_status_table, parse_cidr_notation, parse_map_command, strip_color_codes,
    visible_str_len,
};

fn ipv4_adr(octets: [u8; 4], port_host_order: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip,
        ip: octets,
        ip6: [0; 16],
        port: port_host_order.to_be(),
        scope_id: 0,
    }
}

fn ipv6_adr(bytes: [u8; 16], port_host_order: u16) -> NetAdr {
    NetAdr {
        kind: NetAdrType::Ip6,
        ip: [0; 4],
        ip6: bytes,
        port: port_host_order.to_be(),
        scope_id: 0,
    }
}

fn loopback_adr() -> NetAdr {
    NetAdr {
        kind: NetAdrType::Loopback,
        ..NetAdr::default()
    }
}

fn bot_adr() -> NetAdr {
    NetAdr {
        kind: NetAdrType::Bot,
        ..NetAdr::default()
    }
}

fn sample_clients() -> Vec<ClientSlotSummary> {
    vec![
        ClientSlotSummary {
            slot: 0,
            state: ClientSlotState::Active,
            name: "^7HostPlayer".to_owned(),
            score: 15,
            ping: 0,
            last_msg_ms: 10,
            address: loopback_adr(),
            qport: 1000,
            rate: 25000,
            userinfo: "\\name\\^7HostPlayer\\rate\\25000".to_owned(),
        },
        ClientSlotSummary {
            slot: 1,
            state: ClientSlotState::Active,
            name: "^1Sa^3rg^7e".to_owned(),
            score: 12,
            ping: 42,
            last_msg_ms: 50,
            address: ipv4_adr([192, 168, 1, 10], 27960),
            qport: 12345,
            rate: 25000,
            userinfo: "\\name\\^1Sa^3rg^7e\\snaps\\20".to_owned(),
        },
        ClientSlotSummary {
            slot: 2,
            state: ClientSlotState::Active,
            name: "^2VisorBot".to_owned(),
            score: 7,
            ping: 0,
            last_msg_ms: 0,
            address: bot_adr(),
            qport: 0,
            rate: DEFAULT_BOT_RATE,
            userinfo: "\\name\\^2VisorBot\\skill\\4".to_owned(),
        },
        ClientSlotSummary {
            slot: 3,
            state: ClientSlotState::Free,
            name: "GhostSlot".to_owned(),
            ..ClientSlotSummary::default()
        },
        ClientSlotSummary {
            slot: 4,
            state: ClientSlotState::Active,
            name: "^4Xaero".to_owned(),
            score: 20,
            ping: 0,
            last_msg_ms: 5,
            address: bot_adr(),
            qport: 0,
            rate: DEFAULT_BOT_RATE,
            userinfo: "\\name\\^4Xaero\\skill\\5".to_owned(),
        },
        ClientSlotSummary {
            slot: 5,
            state: ClientSlotState::Connected,
            name: "^5Newcomer".to_owned(),
            score: 0,
            ping: 999,
            last_msg_ms: 120,
            address: ipv6_adr(
                [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
                27961,
            ),
            qport: 54321,
            rate: 10000,
            userinfo: "\\name\\^5Newcomer".to_owned(),
        },
    ]
}

// ============================================================================
// Map / DevMap / SpMap / SpDevMap parsing
// ============================================================================

#[test]
fn parse_map_command_modes_set_expected_flags() {
    let map = parse_map_command(&["q3dm17"], MapCommandMode::Map)
        .expect("standard map command should parse");
    assert_eq!(map.mode, MapCommandMode::Map, "mode should be Map");
    assert_eq!(map.map_name, "q3dm17", "bare map name should be preserved");
    assert_eq!(
        map.bsp_path, "maps/q3dm17.bsp",
        "BSP path should expand to maps/<name>.bsp"
    );
    assert!(!map.cheats, "map must disable cheats");
    assert!(!map.single_player, "map must not set singleplayer");
    assert!(!map.kill_bots, "map must preserve existing bots");
    assert_eq!(
        map.latched_max_clients, None,
        "map must not override latched sv_maxclients"
    );
    assert_eq!(
        map.forced_gametype, None,
        "map must not force singleplayer gametype"
    );

    let devmap = parse_map_command(&["q3dm17"], MapCommandMode::DevMap)
        .expect("devmap command should parse");
    assert!(devmap.cheats, "devmap must enable cheats");
    assert!(!devmap.single_player, "devmap must not set singleplayer");
    assert!(devmap.kill_bots, "devmap must set kill_bots");
    assert_eq!(
        devmap.latched_max_clients, None,
        "devmap must not force sv_maxclients"
    );

    let spmap =
        parse_map_command(&["q3dm0"], MapCommandMode::SpMap).expect("spmap command should parse");
    assert!(!spmap.cheats, "spmap must disable cheats");
    assert!(spmap.single_player, "spmap must set singleplayer");
    assert!(spmap.kill_bots, "spmap must set kill_bots");
    assert_eq!(
        spmap.latched_max_clients,
        Some(SINGLE_PLAYER_MAX_CLIENTS),
        "spmap must latch sv_maxclients to 8"
    );
    assert_eq!(
        spmap.forced_gametype,
        Some(GT_SINGLE_PLAYER),
        "spmap must force GT_SINGLE_PLAYER"
    );

    let spdevmap = parse_map_command(&["test/q3tourney2"], MapCommandMode::SpDevMap)
        .expect("spdevmap with relative subdir should parse");
    assert!(spdevmap.cheats, "spdevmap must enable cheats");
    assert!(spdevmap.single_player, "spdevmap must set singleplayer");
    assert!(spdevmap.kill_bots, "spdevmap must set kill_bots");
    assert_eq!(
        spdevmap.bsp_path, "maps/test/q3tourney2.bsp",
        "relative subdirectory map path should expand cleanly"
    );
    assert_eq!(
        spdevmap.latched_max_clients,
        Some(SINGLE_PLAYER_MAX_CLIENTS),
        "spdevmap must latch sv_maxclients to 8"
    );
    assert_eq!(
        spdevmap.forced_gametype,
        Some(GT_SINGLE_PLAYER),
        "spdevmap must force GT_SINGLE_PLAYER"
    );
}

#[test]
fn parse_map_command_rejects_missing_and_invalid_names() {
    let missing = parse_map_command(&[], MapCommandMode::Map);
    assert!(
        matches!(missing, Err(ServerCmdError::MissingArgument { .. })),
        "empty args should return MissingArgument, got {missing:?}"
    );

    let invalid_names = [
        "",
        ".",
        "./q3dm17",
        "../secret",
        "foo/../bar",
        "/q3dm17",
        "q3dm17/",
        "a//b",
        "maps\\q3dm17",
        "q3dm17;quit",
        "q3dm17 extra",
        "q3dm17\"bad",
    ];
    for bad in invalid_names {
        let res = parse_map_command(&[bad], MapCommandMode::DevMap);
        assert_eq!(
            res,
            Err(ServerCmdError::InvalidMapName(bad.to_owned())),
            "invalid map name {bad:?} should be rejected"
        );
    }

    // Boundary against MAX_QPATH (64): "maps/" (5) + name + ".bsp" (4) must be < 64 => max 54.
    let max_ok_len = MAX_QPATH - 1 - "maps/".len() - ".bsp".len();
    let ok_name = "a".repeat(max_ok_len);
    assert!(
        parse_map_command(&[&ok_name], MapCommandMode::Map).is_ok(),
        "map name of length {max_ok_len} should fit in MAX_QPATH"
    );
    let too_long_name = "a".repeat(max_ok_len + 1);
    assert_eq!(
        parse_map_command(&[&too_long_name], MapCommandMode::Map),
        Err(ServerCmdError::InvalidMapName(too_long_name)),
        "map name overflowing MAX_QPATH should fail"
    );
}

#[test]
fn map_command_mode_parses_case_insensitively() {
    let cases = [
        ("map", Some(MapCommandMode::Map)),
        ("MAP", Some(MapCommandMode::Map)),
        ("DevMap", Some(MapCommandMode::DevMap)),
        ("spmap", Some(MapCommandMode::SpMap)),
        ("SPDEVMAP", Some(MapCommandMode::SpDevMap)),
        ("restart", None),
    ];
    for (input, expected) in cases {
        assert_eq!(
            MapCommandMode::from_command_name(input),
            expected,
            "MapCommandMode::from_command_name({input:?})"
        );
    }
}

// ============================================================================
// Color-stripped player matching (`SV_GetPlayerByHandle` / `SV_GetPlayerByNum`)
// ============================================================================

#[test]
fn strip_color_codes_and_visible_len_handle_q3_escapes() {
    assert_eq!(
        strip_color_codes("^0^1S^2a^3r^4g^5e^6!^7"),
        "Sarge!",
        "all ^0..^7 escapes should be stripped"
    );
    assert_eq!(
        visible_str_len("^1Sa^3rg^7e"),
        5,
        "visible width should exclude color escape pairs"
    );
    assert_eq!(
        strip_color_codes("^^1test^"),
        "^test^",
        "escaped caret before color code and trailing lone caret should match Q_CleanStr"
    );
}

#[test]
fn find_player_supports_slot_exact_and_color_stripped_case_insensitive_match() {
    let mut clients = sample_clients();
    clients.push(ClientSlotSummary {
        slot: 6,
        state: ClientSlotState::Active,
        name: "^399".to_owned(),
        address: ipv4_adr([10, 0, 0, 99], 27960),
        ..ClientSlotSummary::default()
    });

    // Numeric slot match
    let by_slot = find_player_by_name_or_slot(&clients, "1");
    assert_eq!(
        by_slot.map(|c| c.slot),
        Some(1),
        "numeric handle '1' should match slot 1"
    );

    // Numeric handle not occupying a slot falls through to color-stripped player named "^399"
    let by_numeric_name = find_player_by_name_or_slot(&clients, "99");
    assert_eq!(
        by_numeric_name.map(|c| c.slot),
        Some(6),
        "unoccupied numeric handle should fall through to name match"
    );

    // Exact colored match (case-insensitive)
    let exact_colored = find_player_by_name_or_slot(&clients, "^1sa^3RG^7E");
    assert_eq!(
        exact_colored.map(|c| c.slot),
        Some(1),
        "exact color-coded name should match case-insensitively"
    );

    // Color-stripped match (case-insensitive)
    let stripped = find_player_by_name_or_slot(&clients, "SARGE");
    assert_eq!(
        stripped.map(|c| c.slot),
        Some(1),
        "color-stripped name should match case-insensitively"
    );

    // Wrong color code does not match (parity with C SV_GetPlayerByHandle)
    assert_eq!(
        find_player_by_name_or_slot(&clients, "^2Sarge"),
        None,
        "mismatched color escape in query must not match"
    );

    // Free slot is never returned by slot or by name
    assert_eq!(
        find_player_by_name_or_slot(&clients, "3"),
        None,
        "free slot 3 must not match by slot"
    );
    assert_eq!(
        find_player_by_name_or_slot(&clients, "GhostSlot"),
        None,
        "free slot 3 must not match by name"
    );
    assert_eq!(
        find_player_by_name_or_slot(&clients, ""),
        None,
        "empty handle must return None"
    );
}

#[test]
fn find_player_by_num_enforces_strict_digits_and_active_slot() {
    let clients = sample_clients();

    let found = find_player_by_num(&clients, "2").expect("active slot 2 should be found");
    assert_eq!(found.name, "^2VisorBot", "slot 2 should be VisorBot");

    assert_eq!(
        find_player_by_num(&clients, "Sarge"),
        Err(ServerCmdError::InvalidSlotNumber("Sarge".to_owned())),
        "non-numeric handle must fail with InvalidSlotNumber"
    );
    assert_eq!(
        find_player_by_num(&clients, "-1"),
        Err(ServerCmdError::InvalidSlotNumber("-1".to_owned())),
        "negative slot string must fail with InvalidSlotNumber"
    );
    assert_eq!(
        find_player_by_num(&clients, "3"),
        Err(ServerCmdError::PlayerNotFound("3".to_owned())),
        "free slot 3 must fail with PlayerNotFound"
    );
    assert_eq!(
        find_player_by_num(&clients, "99"),
        Err(ServerCmdError::PlayerNotFound("99".to_owned())),
        "out-of-range slot must fail with PlayerNotFound"
    );
}

// ============================================================================
// `SV_Status_f` table formatting
// ============================================================================

#[test]
fn format_status_table_renders_header_and_aligned_client_rows() {
    let clients = vec![
        ClientSlotSummary {
            slot: 0,
            state: ClientSlotState::Active,
            name: "^1Sarge".to_owned(),
            score: 12,
            ping: 35,
            last_msg_ms: 50,
            address: ipv4_adr([192, 168, 1, 5], 27960),
            qport: 12345,
            rate: 25000,
            userinfo: String::new(),
        },
        ClientSlotSummary {
            slot: 1,
            state: ClientSlotState::Connected,
            name: "Connecting".to_owned(),
            score: 0,
            ping: 0,
            last_msg_ms: 200,
            address: loopback_adr(),
            qport: 777,
            rate: 16000,
            userinfo: String::new(),
        },
        ClientSlotSummary {
            slot: 2,
            state: ClientSlotState::Zombie,
            name: "Dropped".to_owned(),
            score: -2,
            ping: 500,
            last_msg_ms: 4200,
            address: bot_adr(),
            qport: 0,
            rate: DEFAULT_BOT_RATE,
            userinfo: String::new(),
        },
        ClientSlotSummary {
            slot: 3,
            state: ClientSlotState::Free,
            name: "HiddenFree".to_owned(),
            ..ClientSlotSummary::default()
        },
        ClientSlotSummary {
            slot: 4,
            state: ClientSlotState::Active,
            name: "VeryLongPlayerNameExceeding15".to_owned(),
            score: 3,
            ping: 15000,
            last_msg_ms: 99,
            address: ipv4_adr([10, 0, 0, 4], 0),
            qport: 4444,
            rate: 20000,
            userinfo: String::new(),
        },
    ];

    let table = format_status_table("q3dm17", &clients);
    let lines: Vec<&str> = table.lines().collect();

    assert_eq!(lines[0], "map: q3dm17", "first line must be map header");
    assert_eq!(
        lines[1], "num score ping name            lastmsg address               qport rate",
        "second line must be column header"
    );
    assert_eq!(
        lines[2], "--- ----- ---- --------------- ------- --------------------- ----- -----",
        "third line must be column underline"
    );
    assert_eq!(
        lines[3], "  0    12   35 ^1Sarge                50 ^7192.168.1.5:27960     12345 25000",
        "active colored player row should pad by visible width and include ^7 reset"
    );
    assert_eq!(
        lines[4], "  1     0 CNCT Connecting          200 ^7loopback                777 16000",
        "CS_CONNECTED client must print CNCT"
    );
    assert_eq!(
        lines[5], "  2    -2 ZMBI Dropped            4200 ^7bot                       0 16384",
        "CS_ZOMBIE client must print ZMBI"
    );
    assert!(
        lines[6].starts_with("  4     3 9999 VeryLongPlayerNameExceeding15      99 ^710.0.0.4"),
        "ping > 9999 must clamp to 9999 and long name must keep separating space; got: {}",
        lines[6]
    );
    assert!(
        !table.contains("HiddenFree"),
        "free client slot must not appear in status table"
    );
    assert!(
        table.ends_with("\n\n"),
        "status output should end with trailing blank line matching SV_Status_f"
    );
}

// ============================================================================
// Command dispatch (`dispatch_server_command`)
// ============================================================================

#[test]
fn dispatch_kick_variants_respect_host_protection_and_bot_filtering() {
    let clients = sample_clients();

    // Kick by color-stripped name
    let kick_sarge = dispatch_server_command("kick sarge", &clients)
        .expect("kick by stripped name should succeed");
    assert_eq!(
        kick_sarge,
        ServerAdminAction::KickClient {
            slot: 1,
            name: "^1Sa^3rg^7e".to_owned(),
            reason: "was kicked".to_owned(),
        },
        "kick sarge should target slot 1"
    );

    // Kick host loopback player fails
    assert_eq!(
        dispatch_server_command("kick 0", &clients),
        Err(ServerCmdError::CannotKickHost { slot: 0 }),
        "kick targeting loopback host must fail with CannotKickHost"
    );

    // kicknum / clientkick strict numeric
    let kick_num = dispatch_server_command("clientkick 2", &clients)
        .expect("clientkick 2 should target VisorBot");
    assert_eq!(
        kick_num,
        ServerAdminAction::KickClient {
            slot: 2,
            name: "^2VisorBot".to_owned(),
            reason: "was kicked".to_owned(),
        },
        "clientkick 2 should target slot 2"
    );
    assert_eq!(
        dispatch_server_command("kicknum sarge", &clients),
        Err(ServerCmdError::InvalidSlotNumber("sarge".to_owned())),
        "kicknum must reject non-numeric name"
    );

    // kick all / kickall skips loopback host (slot 0) and free slot (slot 3)
    let kick_all = dispatch_server_command("kick all", &clients).expect("kick all should succeed");
    assert_eq!(
        kick_all,
        ServerAdminAction::KickAll {
            slots: vec![1, 2, 4, 5],
            reason: "was kicked".to_owned(),
        },
        "kick all must include all non-host occupied slots"
    );
    assert_eq!(
        dispatch_server_command("KICKALL", &clients),
        Ok(kick_all),
        "kickall must match kick all case-insensitively"
    );

    // kick allbots / kickbots selects only NA_BOT slots (2 and 4)
    let kick_bots = dispatch_server_command("kickbots", &clients).expect("kickbots should succeed");
    assert_eq!(
        kick_bots,
        ServerAdminAction::KickBots {
            slots: vec![2, 4],
            reason: "was kicked".to_owned(),
        },
        "kickbots must target only bot slots"
    );
    assert_eq!(
        dispatch_server_command("kick allbots", &clients),
        Ok(kick_bots),
        "kick allbots must match kickbots"
    );

    // Player literally named "all" takes precedence over `kick all` (matches SV_Kick_f)
    let mut with_named_all = clients;
    with_named_all.push(ClientSlotSummary {
        slot: 6,
        state: ClientSlotState::Active,
        name: "^7All".to_owned(),
        address: ipv4_adr([10, 0, 0, 6], 27960),
        ..ClientSlotSummary::default()
    });
    assert_eq!(
        dispatch_server_command("kick all", &with_named_all),
        Ok(ServerAdminAction::KickClient {
            slot: 6,
            name: "^7All".to_owned(),
            reason: "was kicked".to_owned(),
        }),
        "player literally named 'All' must be matched before the 'all' wildcard"
    );
}

#[test]
fn dispatch_say_tell_sayto_and_chat_formatters() {
    let clients = sample_clients();

    assert_eq!(
        dispatch_server_command("say hello everyone!", &clients),
        Ok(ServerAdminAction::Say {
            message: "hello everyone!".to_owned(),
        }),
        "unquoted say should preserve full argument text"
    );
    assert_eq!(
        dispatch_server_command("SAY \"quoted   message\"", &clients),
        Ok(ServerAdminAction::Say {
            message: "quoted   message".to_owned(),
        }),
        "quoted say should strip outer quotes while keeping inner spaces"
    );
    assert!(
        matches!(
            dispatch_server_command("say", &clients),
            Err(ServerCmdError::MissingArgument { .. })
        ),
        "bare say with no message must return MissingArgument"
    );

    assert_eq!(
        dispatch_server_command("tell 1 watch the railgun", &clients),
        Ok(ServerAdminAction::Tell {
            slot: 1,
            target_name: "^1Sa^3rg^7e".to_owned(),
            message: "watch the railgun".to_owned(),
        }),
        "tell must resolve numeric slot and capture trailing message"
    );
    assert_eq!(
        dispatch_server_command("sayto sarge \"nice shot\"", &clients),
        Ok(ServerAdminAction::Tell {
            slot: 1,
            target_name: "^1Sa^3rg^7e".to_owned(),
            message: "nice shot".to_owned(),
        }),
        "sayto must match color-stripped name"
    );
    assert!(
        matches!(
            dispatch_server_command("tell 1", &clients),
            Err(ServerCmdError::MissingArgument { .. })
        ),
        "tell without message text must return MissingArgument"
    );

    assert_eq!(
        format_console_say("gl hf"),
        "console: gl hf",
        "format_console_say should prepend console: prefix"
    );
    assert_eq!(
        format_console_tell("private"),
        "console_tell: private",
        "format_console_tell should prepend console_tell: prefix"
    );
}

#[test]
fn dispatch_ban_and_cidr_commands() {
    let clients = sample_clients();

    let (v4, mask4) = parse_cidr_notation("192.168.10.0/24").expect("valid IPv4 CIDR");
    assert_eq!(v4.kind, NetAdrType::Ip, "should parse as IPv4");
    assert_eq!(v4.ip, [192, 168, 10, 0], "IPv4 octets should match");
    assert_eq!(mask4, 24, "IPv4 subnet mask should be 24");

    let (_, clamped_v4) = parse_cidr_notation("10.0.0.1/0").expect("out-of-range mask clamps");
    assert_eq!(clamped_v4, 32, "IPv4 mask < 1 should clamp to 32");

    let (v6, mask6) = parse_cidr_notation("2001:db8::/48").expect("valid IPv6 CIDR");
    assert_eq!(v6.kind, NetAdrType::Ip6, "should parse as IPv6");
    assert_eq!(mask6, 48, "IPv6 subnet mask should be 48");
    assert!(
        matches!(
            parse_cidr_notation("192.168.1.1/bad"),
            Err(ServerCmdError::InvalidAddress(_))
        ),
        "non-numeric CIDR suffix should fail"
    );

    assert_eq!(
        dispatch_server_command("banaddr 192.168.1.0/24", &clients),
        Ok(ServerAdminAction::BanAddress {
            address: ipv4_adr([192, 168, 1, 0], 0),
            subnet: 24,
            kind: BanKind::Ban,
        }),
        "banaddr with IPv4 CIDR should produce BanAddress(Ban)"
    );
    assert_eq!(
        dispatch_server_command("exceptaddr 1 24", &clients),
        Ok(ServerAdminAction::BanAddress {
            address: ipv4_adr([192, 168, 1, 10], 27960),
            subnet: 24,
            kind: BanKind::Exception,
        }),
        "exceptaddr by client slot + subnet should produce BanAddress(Exception)"
    );
    assert_eq!(
        dispatch_server_command("banaddr 2", &clients),
        Err(ServerCmdError::NonInternetAddress { slot: 2 }),
        "banning a bot slot must fail with NonInternetAddress"
    );
    assert_eq!(
        dispatch_server_command("banUser 0", &clients),
        Err(ServerCmdError::CannotKickHost { slot: 0 }),
        "banUser targeting loopback host must fail with CannotKickHost"
    );
    assert_eq!(
        dispatch_server_command("banClient 5", &clients),
        Ok(ServerAdminAction::BanAddress {
            address: ipv6_adr(
                [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
                27961,
            ),
            subnet: 128,
            kind: BanKind::Ban,
        }),
        "banClient on IPv6 player should default to /128"
    );
}

#[test]
fn dispatch_restart_lifecycle_info_and_error_commands() {
    let clients = sample_clients();

    assert_eq!(
        dispatch_server_command("map_restart", &clients),
        Ok(ServerAdminAction::MapRestart {
            delay_seconds: DEFAULT_MAP_RESTART_DELAY,
        }),
        "map_restart without arg should default to 5s"
    );
    assert_eq!(
        dispatch_server_command("map_restart 0", &clients),
        Ok(ServerAdminAction::MapRestart { delay_seconds: 0 }),
        "map_restart 0 should request immediate restart"
    );
    assert!(
        matches!(
            dispatch_server_command("map_restart -3", &clients),
            Err(ServerCmdError::InvalidNumber { .. })
        ),
        "negative map_restart delay must fail"
    );

    assert_eq!(
        dispatch_server_command("killserver", &clients),
        Ok(ServerAdminAction::KillServer),
        "killserver should map to KillServer"
    );
    assert_eq!(
        dispatch_server_command("heartbeat", &clients),
        Ok(ServerAdminAction::Heartbeat),
        "heartbeat should map to Heartbeat"
    );
    assert_eq!(
        dispatch_server_command("serverinfo", &clients),
        Ok(ServerAdminAction::ServerInfo),
        "serverinfo should map to ServerInfo"
    );
    assert_eq!(
        dispatch_server_command("systeminfo", &clients),
        Ok(ServerAdminAction::SystemInfo),
        "systeminfo should map to SystemInfo"
    );
    assert_eq!(
        dispatch_server_command("status", &clients),
        Ok(ServerAdminAction::Status),
        "status should map to Status"
    );
    assert_eq!(
        dispatch_server_command("dumpuser sarge", &clients),
        Ok(ServerAdminAction::DumpUser {
            slot: 1,
            name: "^1Sa^3rg^7e".to_owned(),
            userinfo: "\\name\\^1Sa^3rg^7e\\snaps\\20".to_owned(),
        }),
        "dumpuser should resolve color-stripped handle and return userinfo"
    );
    let dumped = format_dump_user("\\name\\Sarge\\snaps\\20");
    assert!(
        dumped.starts_with("userinfo\n--------\n") && dumped.contains("snaps"),
        "format_dump_user should include header and key/value lines"
    );

    let load_action = dispatch_server_command("devmap q3dm17", &clients)
        .expect("devmap via dispatcher should succeed");
    assert!(
        matches!(
            load_action,
            ServerAdminAction::LoadMap(ref plan)
                if plan.mode == MapCommandMode::DevMap && plan.cheats && plan.map_name == "q3dm17"
        ),
        "devmap dispatch should yield LoadMap with cheats enabled"
    );

    assert_eq!(
        dispatch_server_command("   // server comment only", &clients),
        Err(ServerCmdError::EmptyCommand),
        "comment-only line should return EmptyCommand"
    );
    assert_eq!(
        dispatch_server_command("boguscmd 123", &clients),
        Err(ServerCmdError::UnknownCommand("boguscmd".to_owned())),
        "unrecognized command should return UnknownCommand"
    );
    assert!(
        matches!(
            dispatch_server_command("kick one two", &clients),
            Err(ServerCmdError::TooManyArguments { .. })
        ),
        "kick with extra arguments should return TooManyArguments"
    );
}

// ============================================================================
// `SvBotManager` (`code/server/sv_bot.c`)
// ============================================================================

#[test]
fn bot_manager_allocation_exhaustion_and_slot_reuse() {
    let mut bots = SvBotManager::new(3);
    bots.set_server_time(1250);

    let s0 = bots.allocate_client();
    let s1 = bots.allocate_client();
    let s2 = bots.allocate_client();
    let exhausted = bots.allocate_client();

    assert_eq!(s0, Some(0), "first bot should get slot 0");
    assert_eq!(s1, Some(1), "second bot should get slot 1");
    assert_eq!(s2, Some(2), "third bot should get slot 2");
    assert_eq!(exhausted, None, "4th allocation in 3-slot pool must fail");
    assert_eq!(bots.active_bot_count(), 3, "active bot count should be 3");

    let slot1 = bots.slot(1).expect("slot 1 should exist");
    assert!(slot1.active, "allocated bot slot must be active");
    assert_eq!(
        slot1.netchan_type,
        NetAdrType::Bot,
        "allocated bot netchan_type must be Bot"
    );
    assert_eq!(
        slot1.rate, DEFAULT_BOT_RATE,
        "allocated bot rate must default to 16384"
    );
    assert_eq!(
        slot1.last_think_time, 1250,
        "allocated bot last_think_time should match server_time"
    );

    bots.set_userinfo(1, "\\name\\Crash\\skill\\3")
        .expect("set_userinfo on active bot should succeed");
    bots.record_think_time(1, 1500)
        .expect("record_think_time on active bot should succeed");
    assert_eq!(
        bots.slot(1).expect("slot 1").userinfo,
        "\\name\\Crash\\skill\\3",
        "userinfo should be updated"
    );
    assert_eq!(
        bots.slot(1).expect("slot 1").last_think_time,
        1500,
        "think time should be updated"
    );

    // Free slot 1 and verify full reset and immediate lowest-slot reuse
    bots.free_client(1)
        .expect("freeing active slot 1 should succeed");
    assert_eq!(bots.active_bot_count(), 2, "active bot count should drop");
    let freed = bots.slot(1).expect("slot 1 should still exist");
    assert!(!freed.active, "freed slot must be inactive");
    assert!(freed.userinfo.is_empty(), "freed slot must clear userinfo");
    assert_eq!(
        freed.netchan_type,
        NetAdrType::Bad,
        "freed slot must reset netchan_type"
    );

    // Out-of-range free fails; freeing an already-free slot is idempotent
    bots.free_client(1)
        .expect("idempotent free on already-free slot should succeed");
    assert_eq!(
        bots.free_client(3),
        Err(BotError::InvalidClientNum {
            client_num: 3,
            max_clients: 3,
        }),
        "out-of-range free_client must return InvalidClientNum"
    );

    bots.set_server_time(2000);
    let reused = bots.allocate_client();
    assert_eq!(reused, Some(1), "next allocation should reuse freed slot 1");
    assert_eq!(
        bots.slot(1).expect("slot 1").last_think_time,
        2000,
        "reused slot should record new server_time"
    );
}

#[test]
fn bot_manager_console_message_fifo_queue_and_overflow() {
    let mut bots = SvBotManager::new(4);
    let slot = bots.allocate_client().expect("slot 0 should allocate");

    // Inactive slot rejects pushes and returns None on pop
    assert_eq!(
        bots.push_console_message(1, "should fail"),
        Err(BotError::InactiveClient { client_num: 1 }),
        "pushing console message to inactive bot must fail"
    );
    assert_eq!(
        bots.get_console_message(1),
        None,
        "polling inactive bot console queue must return None"
    );

    bots.push_console_message(slot, "print \"first\"")
        .expect("push 1");
    bots.push_console_message(slot, "chat \"second\"")
        .expect("push 2");
    bots.push_console_message(slot, "cs 0 \"third\"")
        .expect("push 3");

    bots.set_server_time(3456);
    assert_eq!(
        bots.get_console_message(slot),
        Some("print \"first\"".to_owned()),
        "first pop should return oldest message"
    );
    assert_eq!(
        bots.slot(slot).expect("slot 0").last_think_time,
        3456,
        "get_console_message should refresh last_think_time to server_time"
    );
    assert_eq!(
        bots.get_console_message(slot),
        Some("chat \"second\"".to_owned()),
        "second pop should return second message"
    );
    assert_eq!(
        bots.get_console_message(slot),
        Some("cs 0 \"third\"".to_owned()),
        "third pop should return third message"
    );
    assert_eq!(
        bots.get_console_message(slot),
        None,
        "empty queue should return None"
    );

    // Overflow ring semantics: pushing MAX + 5 messages retains newest MAX in FIFO order
    for idx in 0..(MAX_BOT_RELIABLE_COMMANDS + 5) {
        bots.push_console_message(slot, format!("msg-{idx}"))
            .expect("bounded push should succeed");
    }
    assert_eq!(
        bots.get_console_message(slot),
        Some("msg-5".to_owned()),
        "oldest 5 messages should have been evicted on overflow"
    );
}

#[test]
fn bot_manager_snapshot_entity_retrieval() {
    let mut bots = SvBotManager::new(2);
    let slot = bots.allocate_client().expect("slot 0 should allocate");

    let e0 = EntityState {
        number: 10,
        origin: [100.0, 200.0, 32.0],
        weapon: 5,
        ..EntityState::default()
    };
    let e1 = EntityState {
        number: 42,
        origin: [-50.0, 12.5, 0.0],
        weapon: 7,
        ..EntityState::default()
    };

    bots.set_snapshot_entities(slot, vec![e0, e1])
        .expect("set_snapshot_entities should succeed");

    assert_eq!(
        bots.get_snapshot_entity(slot, 0),
        Some(&e0),
        "sequence 0 should return first EntityState"
    );
    assert_eq!(
        bots.get_snapshot_entity(slot, 1),
        Some(&e1),
        "sequence 1 should return second EntityState"
    );
    assert_eq!(
        bots.get_snapshot_entity(slot, 2),
        None,
        "out-of-bounds sequence must return None"
    );
    assert_eq!(
        bots.get_snapshot_entity_number(slot, 1),
        42,
        "C-compatible entity number lookup should return 42"
    );
    assert_eq!(
        bots.get_snapshot_entity_number(slot, 2),
        -1,
        "C-compatible entity number lookup past end should return -1"
    );

    // Inactive slot rejected
    assert_eq!(
        bots.set_snapshot_entities(1, vec![e0]),
        Err(BotError::InactiveClient { client_num: 1 }),
        "setting snapshot entities on inactive bot must fail"
    );
    assert_eq!(
        bots.get_snapshot_entity(1, 0),
        None,
        "getting snapshot entity from inactive bot must return None"
    );
}

#[test]
fn debug_polygon_pool_capacity_exhaustion_show_and_reuse() {
    let mut bots = SvBotManager::new(4);
    assert_eq!(
        bots.debug_polygons().capacity(),
        MAX_DEBUGPOLYS,
        "default debug polygon capacity must be MAX_DEBUGPOLYS (4096)"
    );

    let tri = [[0.0, 0.0, 0.0], [16.0, 0.0, 0.0], [0.0, 16.0, 0.0]];
    let quad = [
        [0.0, 0.0, 0.0],
        [32.0, 0.0, 0.0],
        [32.0, 32.0, 0.0],
        [0.0, 32.0, 0.0],
    ];

    let first_id = bots
        .debug_polygon_create(2, &tri)
        .expect("first polygon should allocate");
    assert_eq!(first_id, 1, "debug polygon handles must be 1-based");
    assert!(
        bots.debug_polygons().get(0).is_none(),
        "handle 0 is reserved invalid sentinel"
    );

    for expected_id in 2..=MAX_DEBUGPOLYS {
        let id = bots
            .debug_polygon_create(1, &tri)
            .expect("polygon slot within MAX_DEBUGPOLYS should allocate");
        assert_eq!(id, expected_id, "sequential allocation should yield 1..=N");
    }
    assert_eq!(
        bots.debug_polygons().active_count(),
        MAX_DEBUGPOLYS,
        "pool should have all 4096 slots active"
    );
    assert_eq!(
        bots.debug_polygon_create(1, &tri),
        Err(BotError::DebugPolygonPoolExhausted {
            capacity: MAX_DEBUGPOLYS,
        }),
        "creating 4097th polygon must fail with DebugPolygonPoolExhausted"
    );

    bots.debug_polygon_show(first_id, 7, &quad)
        .expect("show on valid id should update polygon");
    let updated = bots
        .debug_polygons()
        .get(first_id)
        .expect("polygon 1 should exist");
    assert_eq!(updated.color, 7, "color should be updated by show");
    assert_eq!(
        updated.points.as_slice(),
        &quad,
        "points should be updated by show"
    );

    assert!(
        bots.debug_polygon_delete(42),
        "deleting active handle 42 should return true"
    );
    assert!(
        !bots.debug_polygon_delete(42),
        "deleting already-free handle 42 should return false"
    );
    assert!(
        !bots.debug_polygon_delete(0),
        "deleting handle 0 should return false"
    );
    assert_eq!(
        bots.debug_polygon_create(3, &quad),
        Ok(42),
        "next create should reuse freed handle 42"
    );
}

#[test]
fn debug_polygon_pool_validation_and_debug_lines() {
    let mut bots = SvBotManager::new(4);
    let tri = [[0.0, 0.0, 0.0], [16.0, 0.0, 0.0], [0.0, 16.0, 0.0]];

    assert_eq!(
        bots.debug_polygon_show(0, 1, &tri),
        Err(BotError::InvalidDebugPolygonId {
            id: 0,
            capacity: MAX_DEBUGPOLYS,
        }),
        "show(0, ...) must fail with InvalidDebugPolygonId"
    );
    assert_eq!(
        bots.debug_polygon_show(MAX_DEBUGPOLYS + 1, 1, &tri),
        Err(BotError::InvalidDebugPolygonId {
            id: MAX_DEBUGPOLYS + 1,
            capacity: MAX_DEBUGPOLYS,
        }),
        "show(MAX+1, ...) must fail with InvalidDebugPolygonId"
    );
    let oversized_points = vec![[0.0, 0.0, 0.0]; MAX_DEBUGPOLY_POINTS + 1];
    assert_eq!(
        bots.debug_polygon_create(1, &oversized_points),
        Err(BotError::TooManyPolygonPoints {
            count: MAX_DEBUGPOLY_POINTS + 1,
            max: MAX_DEBUGPOLY_POINTS,
        }),
        "more than 128 polygon vertices must fail with TooManyPolygonPoints"
    );

    let line_id = bots
        .debug_polygons_mut()
        .create_line()
        .expect("create_line should succeed");
    bots.debug_polygons_mut()
        .show_line(line_id, [0.0, 0.0, 0.0], [100.0, 0.0, 0.0], 4)
        .expect("horizontal show_line should build 4-vertex quad");
    let line_poly = bots
        .debug_polygons()
        .get(line_id)
        .expect("line polygon should exist");
    assert_eq!(line_poly.color, 4, "line color should match");
    assert_eq!(
        line_poly.points.len(),
        4,
        "debug line must expand into a 4-vertex ribbon quad"
    );

    // Vertical line exercises the dot > 0.99 branch in BotImport_DebugLineShow
    bots.debug_polygons_mut()
        .show_line(line_id, [0.0, 0.0, 0.0], [0.0, 0.0, 64.0], 5)
        .expect("vertical show_line should build 4-vertex quad");
    let vline = bots
        .debug_polygons()
        .get(line_id)
        .expect("vertical line polygon should exist");
    assert_eq!(vline.points.len(), 4, "vertical debug line has 4 points");
    assert!(
        (vline.points[0][0] - 2.0).abs() < 1e-4 && (vline.points[1][0] + 2.0).abs() < 1e-4,
        "vertical line should extrude +/-2 along X axis"
    );

    assert!(
        bots.debug_polygons_mut().delete_line(line_id),
        "delete_line should free the line polygon"
    );
    assert_eq!(
        bots.debug_polygons().active_polygons().count(),
        0,
        "active_polygons iterator should be empty after delete_line"
    );

    let _ = bots.debug_polygon_create(1, &tri).expect("allocate one");
    bots.debug_polygons_mut().clear();
    assert_eq!(
        bots.debug_polygons().active_count(),
        0,
        "clear should empty the polygon pool"
    );
}
