use std::fmt::Write as _;

use ioq3_q3ui::extra_menus::{
    CinematicAccess, CinematicId, CinematicsMenuState, CinematicsMode, ConfigError,
    ConfigFileMenuState, DEFAULT_EFFECTS_COLOR, DEFAULT_HANDICAP, DEFAULT_PLAYER_NAME,
    DEFAULT_SERVER_PORT, GAME_CODE_TO_UI, HANDICAP_LABELS, MAX_CONFIGS, MAX_FAVORITESERVERS,
    MAX_NAMELENGTH, MAX_SAVE_CONFIG_LEN, MAX_SERVERINFO_VISIBLE_ROWS, MAX_SPECIFY_ADDRESS_LEN,
    MAX_TEAM_BOT_NAME_LEN, MAX_TEAM_ORDER_BOTS, NO_CONFIGS_LABEL, NetworkMenuState,
    NetworkRatePreset, PlayerSettingsMenuState, ServerHostingMode, ServerInfoMenuState,
    ServerInfoRow, SpecifyServerMenuState, StepDirection, TEAM_ORDERS_EVERYONE, TeamGameMode,
    TeamOrderKind, TeamOrdersMenuState, UI_TO_GAME_CODE, validate_config_name,
};

// =============================================================================
// 1. PlayerSettingsMenuState (`code/q3_ui/ui_playersettings.c`)
// =============================================================================

#[test]
fn player_settings_defaults_and_apply_commands() {
    let state = PlayerSettingsMenuState::default();
    assert_eq!(
        state.name(),
        DEFAULT_PLAYER_NAME,
        "default player name should match Q3A cvar default"
    );
    assert_eq!(
        state.handicap(),
        DEFAULT_HANDICAP,
        "default handicap should be 100"
    );
    assert_eq!(
        state.handicap_label(),
        "None",
        "handicap 100 should display as None"
    );
    assert_eq!(
        state.effects_color(),
        DEFAULT_EFFECTS_COLOR,
        "default color1 should be 4 (red)"
    );
    assert_eq!(
        state.effects_ui_index(),
        0,
        "default color1=4 should map to UI slot 0"
    );
    assert_eq!(
        state.apply_commands(),
        vec![
            "set name \"UnnamedPlayer\"".to_string(),
            "set handicap 100".to_string(),
            "set color1 4".to_string(),
        ],
        "apply_commands should emit exact name, handicap, and color1 commands"
    );
}

#[test]
fn player_settings_name_clamping_and_sanitization() {
    let mut state = PlayerSettingsMenuState::from_cvars("12345678901234567890EXTRA", 100, 4);
    assert_eq!(
        state.name(),
        "12345678901234567890",
        "player name should be clamped to MAX_NAMELENGTH"
    );
    assert_eq!(
        state.name().chars().count(),
        MAX_NAMELENGTH,
        "clamped name should have exactly 20 characters"
    );

    state.set_name("^1Sarge^7\n\r\t");
    assert_eq!(
        state.name(),
        "^1Sarge^7",
        "control characters should be stripped from player name"
    );
    assert_eq!(
        state.clean_name(),
        "Sarge",
        "clean_name should strip Q3 color escape codes"
    );

    state.set_name("Bob\"Inject");
    assert_eq!(
        state.apply_commands()[0],
        "set name \"BobInject\"",
        "double quotes should be stripped when emitting set name command"
    );
}

#[test]
fn player_settings_handicap_clamping_snapping_and_stepping() {
    let cases = [
        (-50, 5, 19, "5"),
        (0, 5, 19, "5"),
        (4, 5, 19, "5"),
        (5, 5, 19, "5"),
        (9, 5, 19, "5"),
        (10, 10, 18, "10"),
        (53, 50, 10, "50"),
        (95, 95, 1, "95"),
        (99, 95, 1, "95"),
        (100, 100, 0, "None"),
        (150, 100, 0, "None"),
    ];
    for (raw, expected_val, expected_idx, expected_label) in cases {
        let state = PlayerSettingsMenuState::from_cvars("Visor", raw, 4);
        assert_eq!(
            state.handicap(),
            expected_val,
            "raw handicap {raw} should normalize to {expected_val}"
        );
        assert_eq!(
            state.handicap_index(),
            expected_idx,
            "raw handicap {raw} should map to spin index {expected_idx}"
        );
        assert_eq!(
            state.handicap_label(),
            expected_label,
            "raw handicap {raw} should display label {expected_label}"
        );
    }

    let mut state = PlayerSettingsMenuState::default();
    for (idx, &label) in HANDICAP_LABELS.iter().enumerate() {
        assert_eq!(
            state.handicap_index(),
            idx,
            "stepped handicap index should match {idx}"
        );
        assert_eq!(
            state.handicap_label(),
            label,
            "stepped handicap label should match {label}"
        );
        state.step_handicap(StepDirection::Next);
    }
    assert_eq!(
        state.handicap(),
        100,
        "stepping through all 20 handicap values should wrap back to 100"
    );

    state.step_handicap(StepDirection::Previous);
    assert_eq!(
        state.handicap(),
        5,
        "stepping previous from 100 should wrap to 5"
    );
}

#[test]
fn player_settings_effects_color_mapping_and_out_of_range_fallback() {
    for (ui_idx, &game_code) in UI_TO_GAME_CODE.iter().enumerate() {
        let mut state = PlayerSettingsMenuState::default();
        state.set_effects_ui_index(ui_idx);
        assert_eq!(
            state.effects_color(),
            game_code,
            "UI slot {ui_idx} should map to uitogamecode value {game_code}"
        );
        assert_eq!(
            state.effects_ui_index(),
            ui_idx,
            "game code {game_code} should map back to UI slot {ui_idx}"
        );

        let from_cvar = PlayerSettingsMenuState::from_cvars("Ranger", 100, i32::from(game_code));
        assert_eq!(
            from_cvar.effects_color(),
            game_code,
            "color1={game_code} should round-trip through from_cvars"
        );
        assert_eq!(
            from_cvar.effects_ui_index(),
            GAME_CODE_TO_UI[usize::from(game_code - 1)],
            "color1={game_code} should match gamecodetoui table"
        );
    }

    for invalid in [-10, 0, 8, 99] {
        let state = PlayerSettingsMenuState::from_cvars("Ranger", 100, invalid);
        assert_eq!(
            state.effects_color(),
            7,
            "out-of-range color1={invalid} should default to 7 (white) like ui_playersettings.c"
        );
        assert_eq!(
            state.effects_ui_index(),
            6,
            "out-of-range color1={invalid} should select UI slot 6"
        );
    }

    let mut state = PlayerSettingsMenuState::default();
    state.set_effects_ui_index(99);
    assert_eq!(
        state.effects_color(),
        7,
        "out-of-range UI index should clamp to slot 6 (color1=7)"
    );

    state.set_effects_ui_index(0);
    let mut visited = Vec::new();
    for _ in 0..7 {
        visited.push(state.effects_color());
        state.step_effects(StepDirection::Next);
    }
    assert_eq!(
        visited,
        UI_TO_GAME_CODE.to_vec(),
        "stepping effects Next should visit every color in uitogamecode order"
    );
    assert_eq!(
        state.effects_color(),
        UI_TO_GAME_CODE[0],
        "stepping 7 times should wrap back to UI slot 0"
    );

    state.step_effects(StepDirection::Previous);
    assert_eq!(
        state.effects_color(),
        UI_TO_GAME_CODE[6],
        "stepping Previous from slot 0 should wrap to slot 6"
    );
}

// =============================================================================
// 2. NetworkMenuState (`code/q3_ui/ui_network.c`)
// =============================================================================

#[test]
fn network_rate_preset_from_cvar_boundaries_and_commands() {
    let cases = [
        (
            -500,
            NetworkRatePreset::Modem28k,
            2500,
            "<= 28.8K",
            "set rate 2500",
        ),
        (
            0,
            NetworkRatePreset::Modem28k,
            2500,
            "<= 28.8K",
            "set rate 2500",
        ),
        (
            2500,
            NetworkRatePreset::Modem28k,
            2500,
            "<= 28.8K",
            "set rate 2500",
        ),
        (
            2501,
            NetworkRatePreset::Modem33k,
            3000,
            "33.6K",
            "set rate 3000",
        ),
        (
            3000,
            NetworkRatePreset::Modem33k,
            3000,
            "33.6K",
            "set rate 3000",
        ),
        (
            3001,
            NetworkRatePreset::Modem56k,
            4000,
            "56K",
            "set rate 4000",
        ),
        (
            4000,
            NetworkRatePreset::Modem56k,
            4000,
            "56K",
            "set rate 4000",
        ),
        (4001, NetworkRatePreset::Isdn, 5000, "ISDN", "set rate 5000"),
        (5000, NetworkRatePreset::Isdn, 5000, "ISDN", "set rate 5000"),
        (
            5001,
            NetworkRatePreset::LanCable,
            25_000,
            "LAN/Cable/xDSL",
            "set rate 25000",
        ),
        (
            25_000,
            NetworkRatePreset::LanCable,
            25_000,
            "LAN/Cable/xDSL",
            "set rate 25000",
        ),
        (
            90_000,
            NetworkRatePreset::LanCable,
            25_000,
            "LAN/Cable/xDSL",
            "set rate 25000",
        ),
    ];

    for (cvar, expected_preset, expected_rate, expected_label, expected_cmd) in cases {
        let state = NetworkMenuState::from_rate_cvar(cvar);
        assert_eq!(
            state.preset(),
            expected_preset,
            "rate cvar {cvar} should map to {expected_preset:?}"
        );
        assert_eq!(
            state.preset().rate_bytes_per_sec(),
            expected_rate,
            "preset for cvar {cvar} should emit rate {expected_rate}"
        );
        assert_eq!(
            state.preset().label(),
            expected_label,
            "preset for cvar {cvar} should have label {expected_label}"
        );
        assert_eq!(
            state.to_cvar_command(),
            expected_cmd,
            "cvar command for rate {cvar} should match {expected_cmd}"
        );
    }
}

#[test]
fn network_menu_default_and_wrap_around_stepping() {
    let mut state = NetworkMenuState::default();
    assert_eq!(
        state.preset(),
        NetworkRatePreset::LanCable,
        "default network preset should be LanCable (25000)"
    );
    assert_eq!(
        state.to_cvar_command(),
        "set rate 25000",
        "default network menu should emit set rate 25000"
    );

    state.step_rate(StepDirection::Next);
    assert_eq!(
        state.preset(),
        NetworkRatePreset::Modem28k,
        "stepping Next from LanCable should wrap to Modem28k"
    );

    state.step_rate(StepDirection::Previous);
    assert_eq!(
        state.preset(),
        NetworkRatePreset::LanCable,
        "stepping Previous from Modem28k should wrap to LanCable"
    );

    state.set_preset(NetworkRatePreset::Isdn);
    assert_eq!(
        state.preset().menu_index(),
        3,
        "ISDN preset should have menu index 3"
    );
    assert_eq!(
        state.to_cvar_command(),
        "set rate 5000",
        "ISDN preset should emit set rate 5000"
    );
}

// =============================================================================
// 3. SpecifyServerMenuState (`code/q3_ui/ui_specifyserver.c`)
// =============================================================================

#[test]
fn specify_server_default_port_and_connect_command_sanitization() {
    let state = SpecifyServerMenuState::default();
    assert_eq!(
        state.port, DEFAULT_SERVER_PORT,
        "default specify server port should be 27960"
    );
    assert_eq!(
        state.connect_command(),
        None,
        "empty address should produce None"
    );

    for blank in ["", " ", "   \t\n  "] {
        let blank_state = SpecifyServerMenuState::with_default_port(blank);
        assert_eq!(
            blank_state.connect_command(),
            None,
            "whitespace-only address {blank:?} should produce None"
        );
    }

    let trimmed = SpecifyServerMenuState::with_default_port("  quake.example.org \t ");
    assert_eq!(
        trimmed.connect_command(),
        Some("connect quake.example.org:27960\n".to_string()),
        "outer whitespace should be trimmed before formatting connect command"
    );

    let custom_port = SpecifyServerMenuState::new("192.168.1.50", 27_965);
    assert_eq!(
        custom_port.connect_command(),
        Some("connect 192.168.1.50:27965\n".to_string()),
        "custom port should appear after colon in connect command"
    );

    let ipv6 = SpecifyServerMenuState::new("[::1]", 27_960);
    assert_eq!(
        ipv6.connect_command(),
        Some("connect [::1]:27960\n".to_string()),
        "bracketed IPv6 literal should be accepted"
    );

    for malicious in [
        "127.0.0.1; quit",
        "127.0.0.1\nquit",
        "bad host.org",
        "127.0.0.1\"extra",
        "127.0.0.1\0foo",
    ] {
        let bad = SpecifyServerMenuState::with_default_port(malicious);
        assert_eq!(
            bad.connect_command(),
            None,
            "malformed/injection address {malicious:?} must be rejected"
        );
    }
}

#[test]
fn specify_server_address_clamping_and_port_parsing() {
    let mut state = SpecifyServerMenuState::default();
    let long_addr = "a".repeat(MAX_SPECIFY_ADDRESS_LEN + 25);
    state.set_address(&long_addr);
    assert_eq!(
        state.address.len(),
        MAX_SPECIFY_ADDRESS_LEN,
        "set_address should clamp to MAX_SPECIFY_ADDRESS_LEN (80)"
    );

    assert!(
        state.set_port_from_str("27961"),
        "valid port string should parse"
    );
    assert_eq!(state.port, 27_961, "port should update to 27961");

    assert!(
        state.set_port_from_str("   "),
        "blank port string should reset to default port"
    );
    assert_eq!(
        state.port, DEFAULT_SERVER_PORT,
        "blank port string should restore 27960"
    );

    assert!(
        !state.set_port_from_str("70000"),
        "overflowing port string should be rejected"
    );
    assert!(
        !state.set_port_from_str("abc"),
        "non-numeric port string should be rejected"
    );
    assert_eq!(
        state.port, DEFAULT_SERVER_PORT,
        "invalid port parse should leave previous port unchanged"
    );
}

// =============================================================================
// 4. ServerInfoMenuState (`code/q3_ui/ui_serverinfo.c`)
// =============================================================================

#[test]
fn server_info_parses_key_value_pairs_and_caps_visible_rows() {
    let raw = r"\sv_hostname\^1Longest Yard FFA\mapname\q3dm17\g_gametype\0\fraglimit\20\empty\\";
    let state = ServerInfoMenuState::from_info_string(raw);
    assert_eq!(
        state.rows(),
        &[
            ServerInfoRow {
                key: "sv_hostname".to_string(),
                value: "^1Longest Yard FFA".to_string(),
            },
            ServerInfoRow {
                key: "mapname".to_string(),
                value: "q3dm17".to_string(),
            },
            ServerInfoRow {
                key: "g_gametype".to_string(),
                value: "0".to_string(),
            },
            ServerInfoRow {
                key: "fraglimit".to_string(),
                value: "20".to_string(),
            },
            ServerInfoRow {
                key: "empty".to_string(),
                value: String::new(),
            },
        ],
        "from_info_string should parse all key/value pairs in order"
    );
    assert_eq!(
        state.value_for_key("MAPNAME"),
        Some("q3dm17"),
        "value_for_key should match case-insensitively"
    );
    assert_eq!(
        state.rows()[0].formatted_key(),
        "sv_hostname:",
        "formatted_key should append colon matching ServerInfo_MenuDraw"
    );

    // Without leading backslash and with a trailing unpaired key.
    let no_lead = r"mapname\q3tourney2\fraglimit\15\dangling";
    let parsed = ServerInfoMenuState::from_info_string(no_lead);
    assert_eq!(
        parsed.rows().len(),
        2,
        "unpaired trailing key should terminate parsing cleanly"
    );
    assert_eq!(
        parsed.value_for_key("mapname"),
        Some("q3tourney2"),
        "info string without leading backslash should parse first key"
    );

    // Empty and malformed inputs must never panic or loop infinitely.
    assert!(
        ServerInfoMenuState::from_info_string("").rows().is_empty(),
        "empty info string should yield zero rows"
    );
    assert!(
        ServerInfoMenuState::from_info_string(r"\\orphan")
            .rows()
            .is_empty(),
        "empty leading key should stop parsing like C Info_NextPair"
    );

    // More than 16 pairs: all stored, 16 visible.
    let mut big = String::new();
    for i in 0..22 {
        let _ = write!(big, "\\k{i}\\v{i}");
    }
    let big_state = ServerInfoMenuState::from_info_string(&big);
    assert_eq!(
        big_state.rows().len(),
        22,
        "all 22 parsed rows should be preserved"
    );
    assert_eq!(
        big_state.visible_rows().len(),
        MAX_SERVERINFO_VISIBLE_ROWS,
        "visible_rows should cap at 16 matching ui_serverinfo.c"
    );
}

#[test]
fn server_info_favorite_command_slots_dedup_and_hosting_mode() {
    let remote = ServerInfoMenuState::from_info_string(r"\mapname\q3dm17");
    assert!(
        remote.can_add_favorite(),
        "remote server info should enable ADD TO FAVORITES"
    );
    assert_eq!(
        remote.favorite_command("192.168.1.10:27960"),
        "set server1 \"192.168.1.10:27960\"",
        "empty favorites should assign slot server1"
    );
    assert_eq!(
        remote.favorite_command("   "),
        "",
        "blank server address should produce empty favorite command"
    );
    assert_eq!(
        remote.try_favorite_command("  10.0.0.5:27960\"bad\n "),
        Some("set server1 \"10.0.0.5:27960bad\"".to_string()),
        "quotes and control chars should be sanitized from favorite address"
    );

    let local = remote
        .clone()
        .with_hosting_mode(ServerHostingMode::LocalServer);
    assert!(
        !local.can_add_favorite(),
        "local server (sv_running) should gray out ADD TO FAVORITES"
    );

    let with_gap = remote
        .clone()
        .with_favorites(["10.0.0.1:27960", "", "10.0.0.3:27960"]);
    assert_eq!(
        with_gap.favorite_command("quake.example.org:27960"),
        "set server2 \"quake.example.org:27960\"",
        "favorite_command should pick the first empty slot (server2)"
    );
    assert_eq!(
        with_gap.try_favorite_command("10.0.0.3:27960"),
        None,
        "existing favorite should not be duplicated"
    );

    let with_host = remote.clone().with_favorites(["Quake.Example.Org:27960"]);
    assert_eq!(
        with_host.try_favorite_command("quake.example.org:27960"),
        None,
        "favorite duplicate check should be case-insensitive"
    );

    let full_slots: Vec<String> = (1..=MAX_FAVORITESERVERS)
        .map(|i| format!("10.0.0.{i}:27960"))
        .collect();
    let full = remote.with_favorites(full_slots);
    assert_eq!(
        full.try_favorite_command("192.168.99.99:27960"),
        None,
        "full 16-slot favorites list should return None"
    );
    assert_eq!(
        full.favorite_command("192.168.99.99:27960"),
        "",
        "full 16-slot favorites list should return empty command string"
    );
}

// =============================================================================
// 5. TeamOrdersMenuState (`code/q3_ui/ui_teamorders.c`)
// =============================================================================

#[test]
fn team_orders_all_eight_commands_for_everyone_and_specific_bot() {
    let mut state =
        TeamOrdersMenuState::from_roster(TeamGameMode::CaptureTheFlag, ["^1Sarge", "^4Bitterman"]);
    assert_eq!(
        state.selected_bot, None,
        "initial selected_bot should be None (Everyone)"
    );
    assert_eq!(
        state.selected_target_name(),
        TEAM_ORDERS_EVERYONE,
        "None selection should resolve to Everyone"
    );
    assert_eq!(
        TeamOrderKind::ALL.len(),
        8,
        "there should be all 8 Q3A team order variants"
    );

    let everyone_cases = [
        (TeamOrderKind::Leader, "say_team \"i am the leader\"\n"),
        (
            TeamOrderKind::DefendBase,
            "say_team \"Everyone defend the base\"\n",
        ),
        (TeamOrderKind::FollowMe, "say_team \"Everyone follow me\"\n"),
        (
            TeamOrderKind::GetFlag,
            "say_team \"Everyone get enemy flag\"\n",
        ),
        (TeamOrderKind::CampHere, "say_team \"Everyone camp here\"\n"),
        (TeamOrderKind::Report, "say_team \"Everyone report\"\n"),
        (
            TeamOrderKind::RelinquishCommand,
            "say_team \"i stop being the leader\"\n",
        ),
        (TeamOrderKind::Patrol, "say_team \"Everyone roam\"\n"),
    ];
    for (order, expected) in everyone_cases {
        state.selected_order = order;
        assert_eq!(
            state.build_say_team_command(),
            expected,
            "Everyone command for {order:?} should match UI_TeamOrdersMenu_ListEvent"
        );
    }

    state.select_bot(Some(0));
    assert_eq!(
        state.selected_target_name(),
        "Sarge",
        "selected_bot=Some(0) should target cleaned bot name Sarge"
    );
    let bot_cases = [
        (TeamOrderKind::Leader, "say_team \"i am the leader\"\n"),
        (
            TeamOrderKind::DefendBase,
            "say_team \"Sarge defend the base\"\n",
        ),
        (TeamOrderKind::FollowMe, "say_team \"Sarge follow me\"\n"),
        (
            TeamOrderKind::GetFlag,
            "say_team \"Sarge get enemy flag\"\n",
        ),
        (TeamOrderKind::CampHere, "say_team \"Sarge camp here\"\n"),
        (TeamOrderKind::Report, "say_team \"Sarge report\"\n"),
        (
            TeamOrderKind::RelinquishCommand,
            "say_team \"i stop being the leader\"\n",
        ),
        (TeamOrderKind::Patrol, "say_team \"Sarge roam\"\n"),
    ];
    for (order, expected) in bot_cases {
        assert_eq!(
            state.build_say_team_command_for(order),
            expected,
            "bot-targeted command for {order:?} should match UI_TeamOrdersMenu_ListEvent"
        );
    }

    // Out-of-bounds bot selection safely falls back to Everyone.
    state.selected_bot = Some(42);
    state.selected_order = TeamOrderKind::FollowMe;
    assert_eq!(
        state.build_say_team_command(),
        "say_team \"Everyone follow me\"\n",
        "out-of-bounds selected_bot should fall back to Everyone"
    );
}

#[test]
fn team_orders_mode_lists_roster_limits_and_player_info_filtering() {
    let ctf = TeamOrdersMenuState::from_roster(TeamGameMode::CaptureTheFlag, ["Sarge"]);
    assert_eq!(
        ctf.available_orders(),
        &TeamOrderKind::CTF_ORDERS,
        "CTF mode should offer the 7 ctfOrders entries"
    );
    assert_eq!(
        ctf.available_orders().len(),
        7,
        "CTF should expose 7 team orders"
    );

    let tdm = TeamOrdersMenuState::from_roster(TeamGameMode::TeamDeathmatch, ["Sarge"]);
    assert_eq!(
        tdm.available_orders(),
        &TeamOrderKind::TEAM_ORDERS,
        "TDM mode should offer the 6 teamOrders entries"
    );
    assert_eq!(
        tdm.available_orders().len(),
        6,
        "TDM should expose 6 team orders"
    );
    assert_eq!(
        TeamOrderKind::Patrol.label(),
        "Roam",
        "Patrol order should carry Q3A label Roam"
    );

    let many_bots: Vec<String> = (0..12)
        .map(|i| format!("^2VeryLongBotNameNumber{i:02}"))
        .collect();
    let capped = TeamOrdersMenuState::from_roster(TeamGameMode::TeamDeathmatch, many_bots);
    assert_eq!(
        capped.bot_roster.len(),
        MAX_TEAM_ORDER_BOTS,
        "roster should be capped at 8 bots (9 total including Everyone)"
    );
    assert_eq!(
        capped.bot_roster[0].len(),
        MAX_TEAM_BOT_NAME_LEN,
        "bot names should be clamped to 15 chars matching botNames[9][16]"
    );

    let players = [
        (0_usize, r"\n\LocalHuman\t\1\skill\0"),
        (1_usize, r"\n\^1Sarge\t\1\skill\3"),
        (2_usize, r"\n\HumanMate\t\1\skill\0"),
        (3_usize, r"\n\EnemyBot\t\2\skill\4"),
        (4_usize, r"\n\^3Grunt\t\1\skill\2"),
    ];
    assert_eq!(
        TeamOrdersMenuState::from_player_infos(0, 0, "1", &players),
        None,
        "FFA gametype (< GT_TEAM) must not open team orders"
    );
    assert_eq!(
        TeamOrdersMenuState::from_player_infos(4, 0, "3", &players),
        None,
        "spectators (team 3) must not open team orders"
    );
    let built = TeamOrdersMenuState::from_player_infos(4, 0, "1", &players);
    assert_eq!(
        built.as_ref().map(|s| s.bot_roster.as_slice()),
        Some(&["Sarge".to_string(), "Grunt".to_string()][..]),
        "from_player_infos should include only same-team bots excluding local client"
    );
}

// =============================================================================
// 6. ConfigFileMenuState (`ui_loadconfig.c`, `ui_saveconfig.c`)
// =============================================================================

#[test]
fn config_name_validation_auto_appends_and_rejects_traversal_and_invalid_chars() {
    let valid_cases = [
        ("autoexec", "autoexec.cfg"),
        ("autoexec.cfg", "autoexec.cfg"),
        ("AUTOEXEC.CFG", "AUTOEXEC.cfg"),
        ("  my_cfg-01  ", "my_cfg-01.cfg"),
        ("pro.v2", "pro.v2.cfg"),
        ("pro.v2.cfg", "pro.v2.cfg"),
    ];
    for (input, expected) in valid_cases {
        assert_eq!(
            validate_config_name(input),
            Ok(expected.to_string()),
            "valid config name {input:?} should normalize to {expected:?}"
        );
        assert_eq!(
            ConfigFileMenuState::load_command(input),
            Ok(format!("exec {expected}\n")),
            "load_command for {input:?} should emit exec"
        );
        assert_eq!(
            ConfigFileMenuState::save_command(input),
            Ok(format!("writeconfig {expected}\n")),
            "save_command for {input:?} should emit writeconfig"
        );
    }

    let empty_cases = ["", "   ", "\t\n", ".cfg", ".CFG"];
    for input in empty_cases {
        assert_eq!(
            validate_config_name(input),
            Err(ConfigError::EmptyName),
            "empty config name {input:?} should return ConfigError::EmptyName"
        );
    }

    let traversal_cases = [
        "..",
        ".",
        "../q3config",
        "..\\q3config",
        "sub/autoexec",
        "sub\\autoexec",
        "/etc/passwd",
        "a..b",
        "..cfg",
        "foo/../bar.cfg",
    ];
    for input in traversal_cases {
        assert_eq!(
            validate_config_name(input),
            Err(ConfigError::PathTraversal),
            "path traversal input {input:?} should return ConfigError::PathTraversal"
        );
        assert_eq!(
            ConfigFileMenuState::load_command(input),
            Err(ConfigError::PathTraversal),
            "load_command must reject traversal input {input:?}"
        );
        assert_eq!(
            ConfigFileMenuState::save_command(input),
            Err(ConfigError::PathTraversal),
            "save_command must reject traversal input {input:?}"
        );
    }

    let invalid_char_cases = [
        "my config",
        "bad;quit",
        "bad\"quote",
        "bad\nline",
        "bad:colon",
        "bad*glob",
        "bad$var",
        ".hidden",
        "trailing.",
    ];
    for input in invalid_char_cases {
        assert_eq!(
            validate_config_name(input),
            Err(ConfigError::InvalidChars),
            "invalid char input {input:?} should return ConfigError::InvalidChars"
        );
    }
}

#[test]
fn config_file_menu_scanning_dedup_cap_and_stateful_commands() {
    let scanned = ConfigFileMenuState::scan_configs(&[
        "q3config.cfg",
        "autoexec.cfg",
        "AUTOEXEC.CFG",
        "readme.txt",
        "../evil.cfg",
        "sub/nested.cfg",
        "bad name.cfg",
        ".cfg",
        "pro_dm.CFG",
    ]);
    assert_eq!(
        scanned,
        vec![
            "autoexec".to_string(),
            "pro_dm".to_string(),
            "q3config".to_string(),
        ],
        "scan_configs should keep valid .cfg files, strip extension, deduplicate, and sort"
    );

    // Cap at MAX_CONFIGS (128).
    let owned_many: Vec<String> = (0..150).map(|i| format!("cfg_{i:03}.cfg")).collect();
    let refs: Vec<&str> = owned_many.iter().map(String::as_str).collect();
    let capped = ConfigFileMenuState::scan_configs(&refs);
    assert_eq!(
        capped.len(),
        MAX_CONFIGS,
        "scan_configs should cap results at MAX_CONFIGS (128)"
    );

    // Empty config directory behavior.
    let empty_menu = ConfigFileMenuState::from_files(&["notes.txt"]);
    assert!(
        !empty_menu.has_configs(),
        "menu with no .cfg files should report has_configs == false"
    );
    assert_eq!(
        empty_menu.display_entries(),
        vec![NO_CONFIGS_LABEL.to_string()],
        "empty config menu should display No Files Found."
    );
    assert_eq!(
        empty_menu.load_selected_command(),
        None,
        "empty config menu should not emit a load command"
    );

    // Stateful load & save menu behavior.
    let mut menu = ConfigFileMenuState::from_files(&["q3config.cfg", "autoexec.cfg"]);
    assert_eq!(
        menu.display_entries(),
        vec!["AUTOEXEC".to_string(), "Q3CONFIG".to_string()],
        "display_entries should uppercase config names matching ui_loadconfig.c"
    );
    assert_eq!(
        menu.load_selected_command(),
        Some("exec autoexec.cfg\n".to_string()),
        "initial selection should load first sorted config"
    );
    menu.step_selection(StepDirection::Next);
    assert_eq!(
        menu.load_selected_command(),
        Some("exec q3config.cfg\n".to_string()),
        "stepping Next should select second config"
    );
    menu.step_selection(StepDirection::Next);
    assert_eq!(
        menu.selected_index(),
        Some(0),
        "stepping Next past end should wrap to index 0"
    );

    menu.set_save_name("abcdefghijklmnopqrstuvwxyz");
    assert_eq!(
        menu.save_name().len(),
        MAX_SAVE_CONFIG_LEN,
        "save name input should clamp to MAX_SAVE_CONFIG_LEN (20)"
    );
    assert_eq!(
        menu.save_current_command(),
        Ok("writeconfig abcdefghijklmnopqrst.cfg\n".to_string()),
        "save_current_command should emit writeconfig with clamped name + .cfg"
    );
}

// =============================================================================
// 7. CinematicsMenuState (`code/q3_ui/ui_cinematics.c`)
// =============================================================================

#[test]
fn cinematics_standard_entries_tier_filtering_and_play_commands() {
    let tier0 = CinematicsMenuState::new(0);
    assert_eq!(
        tier0.entries().len(),
        10,
        "cinematics menu should expose all 10 standard Q3A entries"
    );
    let all_names: Vec<&str> = tier0.entries().iter().map(|e| e.name).collect();
    assert_eq!(
        all_names,
        vec![
            "idlogo", "intro", "tier1", "tier2", "tier3", "tier4", "tier5", "tier6", "tier7",
            "end",
        ],
        "standard cinematic stems should match cinematics[] in ui_cinematics.c"
    );
    let unlocked_ids: Vec<CinematicId> =
        tier0.unlocked_entries().into_iter().map(|e| e.id).collect();
    assert_eq!(
        unlocked_ids,
        vec![CinematicId::IdLogo, CinematicId::Intro],
        "tier 0 should unlock only idlogo and intro"
    );
    assert_eq!(
        tier0.play_command(),
        "nextmap \"\"; cinematic idlogo.RoQ\n",
        "default selection should play idlogo.RoQ"
    );

    let mut tier3 = CinematicsMenuState::new(3);
    assert_eq!(
        tier3.unlocked_entries().len(),
        5,
        "tier 3 should unlock idlogo, intro, tier1, tier2, tier3"
    );
    assert!(
        tier3.select(CinematicId::Tier3),
        "tier3 should be selectable when unlocked"
    );
    assert_eq!(
        tier3.play_command(),
        "nextmap \"\"; cinematic tier3.RoQ\n",
        "play_command for tier3 should emit exact nextmap + cinematic command"
    );
    assert!(
        !tier3.select(CinematicId::Tier4),
        "locked tier4 must not be selectable"
    );
    assert_eq!(
        tier3.selected(),
        CinematicId::Tier3,
        "failed select on locked entry must preserve previous selection"
    );
    assert_eq!(
        tier3.play_command_for(CinematicId::End),
        None,
        "play_command_for on locked cinematic should return None"
    );

    // Step wrap-around stays strictly within unlocked cinematics.
    tier3.step_selection(StepDirection::Next);
    assert_eq!(
        tier3.selected(),
        CinematicId::IdLogo,
        "stepping Next from last unlocked entry (tier3) should wrap to idlogo"
    );
    tier3.step_selection(StepDirection::Previous);
    assert_eq!(
        tier3.selected(),
        CinematicId::Tier3,
        "stepping Previous from idlogo should wrap to last unlocked entry (tier3)"
    );

    let mut all_unlocked = CinematicsMenuState::new(8);
    assert_eq!(
        all_unlocked.unlocked_entries().len(),
        10,
        "tier 8 should unlock all 10 cinematics including end"
    );
    assert!(
        all_unlocked.select(CinematicId::End),
        "end cinematic should be unlocked at tier 8"
    );
    assert_eq!(
        all_unlocked.play_command(),
        "nextmap \"\"; cinematic end.RoQ\n",
        "play_command for end should emit end.RoQ"
    );
}

#[test]
fn cinematics_sp_videos_cvar_and_demo_mode_filtering() {
    let retail = CinematicsMenuState::from_sp_videos_cvar(
        r"\tier1\1\tier4\1\tier7\0\tier8\1",
        CinematicsMode::Retail,
    );
    let retail_unlocked: Vec<CinematicId> = retail
        .unlocked_entries()
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(
        retail_unlocked,
        vec![
            CinematicId::IdLogo,
            CinematicId::Intro,
            CinematicId::Tier1,
            CinematicId::Tier4,
            CinematicId::End,
        ],
        "g_spVideos cvar should unlock non-contiguous tiers where value != 0"
    );
    assert_eq!(
        retail.entries()[CinematicId::Tier7.menu_index()].access,
        CinematicAccess::Locked,
        "tier7=0 in g_spVideos should remain locked"
    );

    let demo =
        CinematicsMenuState::from_sp_videos_cvar(r"\tier1\1\tier2\1\tier8\1", CinematicsMode::Demo);
    assert_eq!(
        demo.mode(),
        CinematicsMode::Demo,
        "demo mode should be stored on state"
    );
    let demo_unlocked: Vec<CinematicId> =
        demo.unlocked_entries().into_iter().map(|e| e.id).collect();
    assert_eq!(
        demo_unlocked,
        vec![CinematicId::IdLogo, CinematicId::End],
        "demo mode should lock intro and tier1..=7 while keeping idlogo and unlocked end"
    );
}

#[test]
fn player_settings_mutators_update_apply_commands() {
    let mut state = PlayerSettingsMenuState::default();
    state.set_name("^2Anarki");
    state.set_handicap(73);
    state.set_effects_color(2);
    assert_eq!(
        state.apply_commands(),
        vec![
            "set name \"^2Anarki\"".to_string(),
            "set handicap 70".to_string(),
            "set color1 2".to_string(),
        ],
        "apply_commands should reflect updated name, snapped handicap, and effects color"
    );

    state.set_effects_color(-3);
    assert_eq!(
        state.apply_commands()[2],
        "set color1 7",
        "invalid effects color mutation should normalize to color1 7"
    );
}

#[test]
fn team_orders_select_bot_bounds_and_quote_sanitization() {
    let mut state = TeamOrdersMenuState {
        game_mode: TeamGameMode::CaptureTheFlag,
        bot_roster: vec!["Visor\"Bot\n".to_string()],
        selected_bot: None,
        selected_order: TeamOrderKind::CampHere,
    };

    state.select_bot(Some(5));
    assert_eq!(
        state.selected_bot, None,
        "select_bot with out-of-bounds index should revert to None"
    );

    state.select_bot(Some(0));
    assert_eq!(
        state.selected_bot,
        Some(0),
        "select_bot with in-bounds index should select that bot"
    );
    assert_eq!(
        state.build_say_team_command(),
        "say_team \"VisorBot camp here\"\n",
        "quotes and newlines in direct bot_roster entries must be sanitized"
    );
}

#[test]
fn config_menu_select_previous_wrap_and_error_display() {
    let mut menu = ConfigFileMenuState::from_files(&["alpha.cfg", "beta.cfg", "gamma.cfg"]);
    assert!(menu.select(2), "selecting valid index 2 should return true");
    assert_eq!(
        menu.selected_config(),
        Some("gamma"),
        "selected_config should return gamma"
    );
    assert!(
        !menu.select(10),
        "selecting out-of-bounds index should return false"
    );
    assert_eq!(
        menu.selected_config(),
        Some("gamma"),
        "failed select should keep prior selection"
    );

    menu.step_selection(StepDirection::Previous);
    assert_eq!(
        menu.selected_config(),
        Some("beta"),
        "stepping Previous from index 2 should move to index 1"
    );

    assert!(
        !ConfigError::EmptyName.to_string().is_empty(),
        "ConfigError::EmptyName Display should be non-empty"
    );
    assert!(
        !ConfigError::PathTraversal.to_string().is_empty(),
        "ConfigError::PathTraversal Display should be non-empty"
    );
    assert!(
        !ConfigError::InvalidChars.to_string().is_empty(),
        "ConfigError::InvalidChars Display should be non-empty"
    );
}

#[test]
fn cinematics_metadata_and_demo_mode_unlock_boundaries() {
    let expected = [
        (CinematicId::IdLogo, "ID LOGO", "idlogo.RoQ", None),
        (CinematicId::Intro, "INTRO", "intro.RoQ", None),
        (CinematicId::Tier1, "Tier 1", "tier1.RoQ", Some(1)),
        (CinematicId::Tier2, "Tier 2", "tier2.RoQ", Some(2)),
        (CinematicId::Tier3, "Tier 3", "tier3.RoQ", Some(3)),
        (CinematicId::Tier4, "Tier 4", "tier4.RoQ", Some(4)),
        (CinematicId::Tier5, "Tier 5", "tier5.RoQ", Some(5)),
        (CinematicId::Tier6, "Tier 6", "tier6.RoQ", Some(6)),
        (CinematicId::Tier7, "Tier 7", "tier7.RoQ", Some(7)),
        (CinematicId::End, "END", "end.RoQ", Some(8)),
    ];

    for (idx, (id, label, roq, tier)) in expected.into_iter().enumerate() {
        assert_eq!(
            id.menu_index(),
            idx,
            "menu index for {id:?} should be {idx}"
        );
        assert_eq!(id.label(), label, "label for {id:?} should be {label}");
        assert_eq!(
            id.roq_filename(),
            roq,
            "RoQ filename for {id:?} should be {roq}"
        );
        assert_eq!(
            id.required_tier(),
            tier,
            "required tier for {id:?} should be {tier:?}"
        );
    }

    let demo_tier0 = CinematicsMenuState::with_mode(0, CinematicsMode::Demo);
    assert_eq!(
        demo_tier0
            .unlocked_entries()
            .into_iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        vec![CinematicId::IdLogo],
        "demo mode at tier 0 should unlock only idlogo"
    );

    let demo_tier8 = CinematicsMenuState::with_mode(8, CinematicsMode::Demo);
    assert_eq!(
        demo_tier8
            .unlocked_entries()
            .into_iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        vec![CinematicId::IdLogo, CinematicId::End],
        "demo mode at tier 8 should unlock idlogo and end"
    );
}
