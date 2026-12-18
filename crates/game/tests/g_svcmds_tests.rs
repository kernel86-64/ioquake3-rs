//! Comprehensive tests for `g_svcmds` (IP ban filter, server console command parser,
//! entity list formatting, and post-match arena/podium logic).

use ioq3_game::bg_public::{
    ET_BEAM, ET_GENERAL, ET_GRAPPLE, ET_INVISIBLE, ET_ITEM, ET_MISSILE, ET_MOVER, ET_PLAYER,
    ET_PORTAL, ET_PUSH_TRIGGER, ET_SPEAKER, ET_TELEPORT_TRIGGER, RANK_TIED_FLAG, TEAM_BLUE,
    TEAM_FREE, TEAM_RED, TEAM_SPECTATOR,
};
use ioq3_game::g_svcmds::{
    ArenaPlayerResult, DEFAULT_BOT_SKILL, DedicatedMode, FilterBanMode, GameSvCmd, IpFilter,
    IpFilterError, IpFilterList, MAX_BOT_SKILL, MAX_CVAR_VALUE_STRING, MAX_IPFILTERS,
    MIN_BOT_SKILL, OFFSET_FIRST, OFFSET_SECOND, OFFSET_THIRD, PODIUM_CELEBRATE_DELAY_MS,
    PODIUM_DIST, PODIUM_DROP, PODIUM_THINK_INTERVAL_MS, PodiumPlace, TIMER_GESTURE_MS,
    client_for_string, compute_podium_origin, compute_podium_placements,
    compute_podium_placements_with_params, format_dedicated_say, format_entity_list,
    format_entity_list_line, is_tier_completed, parse_game_svcmd, parse_ip_filter,
    sp_scores_cvar_name, update_single_player_progress, update_tournament_info_string,
};
use ioq3_game::g_utils::GEntity;
use ioq3_qcommon::msg::MAX_STRING_CHARS;
use ioq3_qcommon::q_math::{angle_vectors, vector_length, vector_subtract};

fn assert_vec3_near(actual: [f32; 3], expected: [f32; 3], eps: f32, context: &str) {
    for axis in 0..3 {
        let diff = (actual[axis] - expected[axis]).abs();
        assert!(
            diff <= eps,
            "{context}: axis {axis} expected {}, got {} (diff {diff} > {eps})",
            expected[axis],
            actual[axis]
        );
    }
}

fn assert_f32_near(actual: f32, expected: f32, eps: f32, context: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= eps,
        "{context}: expected {expected}, got {actual} (diff {diff} > {eps})"
    );
}

#[derive(Clone, Copy)]
enum PlayerKind {
    Human,
    Bot,
}

fn player_result(
    client_num: usize,
    name: &str,
    score: i32,
    kind: PlayerKind,
    team: i32,
) -> ArenaPlayerResult {
    ArenaPlayerResult {
        client_num,
        name: name.to_owned(),
        score,
        accuracy: 0,
        impressive: 0,
        excellent: 0,
        gauntlet: 0,
        perfect: false,
        is_bot: matches!(kind, PlayerKind::Bot),
        team,
    }
}

// ---------------------------------------------------------------------------
// Section 1: IP Ban Filter Tests
// ---------------------------------------------------------------------------

#[test]
fn parse_ip_filter_exact_wildcards_partial_ports_and_localhost() {
    let exact = parse_ip_filter("192.168.1.5");
    assert_eq!(
        exact,
        Some(IpFilter::from_octets(
            [192, 168, 1, 5],
            [255, 255, 255, 255]
        )),
        "exact IPv4 address should set all four mask octets"
    );

    let with_port = parse_ip_filter("192.168.1.5:27960");
    assert_eq!(
        with_port, exact,
        "port suffix should be stripped when parsing IP filter"
    );

    let slash24_zero = parse_ip_filter("192.168.1.0");
    let slash24_star = parse_ip_filter("192.168.1.*");
    assert_eq!(
        slash24_zero,
        Some(IpFilter::from_octets([192, 168, 1, 0], [255, 255, 255, 0])),
        "trailing zero octet should produce /24 wildcard mask"
    );
    assert_eq!(
        slash24_star, slash24_zero,
        "explicit '*' wildcard should match trailing-zero /24 mask"
    );

    let slash16_zero = parse_ip_filter("192.168.0.0");
    assert_eq!(
        slash16_zero,
        Some(IpFilter::from_octets([192, 168, 0, 0], [255, 255, 0, 0])),
        "two trailing zero octets should produce /16 wildcard mask"
    );

    let class_a_zero = parse_ip_filter("10.0.0.0");
    assert_eq!(
        class_a_zero,
        Some(IpFilter::from_octets([10, 0, 0, 0], [255, 0, 0, 0])),
        "10.0.0.0 should wildcard the last three octets"
    );

    let partial_subnet = parse_ip_filter("10.0");
    assert_eq!(
        partial_subnet, class_a_zero,
        "partial subnet 10.0 should produce matching 10.*.*.* filter"
    );

    let partial_two = parse_ip_filter("192.168");
    assert_eq!(
        partial_two, slash16_zero,
        "partial two-octet subnet 192.168 should produce /16 mask"
    );

    let interior_zero = parse_ip_filter("10.0.1.5");
    assert_eq!(
        interior_zero,
        Some(IpFilter::from_octets([10, 0, 1, 5], [255, 255, 255, 255])),
        "interior zero before a non-zero octet must remain exact"
    );

    let explicit_star_with_zero = parse_ip_filter("10.0.*.*");
    assert_eq!(
        explicit_star_with_zero,
        Some(IpFilter::from_octets([10, 0, 0, 0], [255, 255, 0, 0])),
        "explicit wildcard syntax should keep literal 0 octets exact"
    );

    assert_eq!(
        parse_ip_filter("localhost"),
        None,
        "localhost must be skipped by StringToFilter"
    );
    assert_eq!(
        parse_ip_filter("LOCALHOST:27960"),
        None,
        "case-insensitive localhost with port must be skipped"
    );
}

#[test]
fn parse_ip_filter_rejects_malformed_inputs() {
    for bad in [
        "",
        "   ",
        "not.an.ip",
        "256.1.2.3",
        "192.168.1.999",
        "192.168.1.2.3",
        "192.168.1.",
        ".168.1.1",
        "192.168..1",
        "192.168.1.5:",
        "192.168.1.5:abc",
        "+192.168.1.5",
        "-1.2.3.4",
    ] {
        assert_eq!(
            parse_ip_filter(bad),
            None,
            "malformed filter '{bad}' should return None"
        );
    }
}

#[test]
fn ip_filter_list_exact_and_subnet_matching_with_ports() {
    let mut list = IpFilterList::new();
    assert!(list.is_empty(), "new filter list should start empty");

    assert_eq!(
        list.add_ip("192.168.1.5"),
        Ok(()),
        "adding exact IP should succeed"
    );
    assert_eq!(
        list.add_ip("192.168.2.0"),
        Ok(()),
        "adding /24 subnet mask should succeed"
    );
    assert_eq!(
        list.add_ip("172.16.0.0"),
        Ok(()),
        "adding /16 subnet mask should succeed"
    );
    assert_eq!(
        list.add_ip("10.0.0.0"),
        Ok(()),
        "adding 10.0.0.0 wildcard mask should succeed"
    );

    // Exact match with and without port
    assert!(
        list.is_banned("192.168.1.5", FilterBanMode::Enabled),
        "exact IP should be banned"
    );
    assert!(
        list.is_banned("192.168.1.5:27960", FilterBanMode::Enabled),
        "exact IP with port should be banned"
    );
    assert!(
        !list.is_banned("192.168.1.6:27960", FilterBanMode::Enabled),
        "different host on same subnet should not match exact IP ban"
    );

    // /24 wildcard mask (192.168.2.0)
    assert!(
        list.is_banned("192.168.2.1", FilterBanMode::Enabled),
        "host .1 should match 192.168.2.0 /24 ban"
    );
    assert!(
        list.is_banned("192.168.2.254:27961", FilterBanMode::Enabled),
        "host .254 with port should match 192.168.2.0 /24 ban"
    );
    assert!(
        !list.is_banned("192.168.3.1", FilterBanMode::Enabled),
        "192.168.3.1 should not match 192.168.2.0 /24 ban"
    );

    // /16 wildcard mask (172.16.0.0)
    assert!(
        list.is_banned("172.16.0.1", FilterBanMode::Enabled),
        "172.16.0.1 should match 172.16.0.0 /16 ban"
    );
    assert!(
        list.is_banned("172.16.99.42:27960", FilterBanMode::Enabled),
        "172.16.99.42 should match 172.16.0.0 /16 ban"
    );
    assert!(
        !list.is_banned("172.17.0.1", FilterBanMode::Enabled),
        "172.17.0.1 should not match 172.16.0.0 /16 ban"
    );

    // 10.0.0.0 wildcard mask
    assert!(
        list.is_banned("10.0.0.1", FilterBanMode::Enabled),
        "10.0.0.1 should match 10.0.0.0 ban"
    );
    assert!(
        list.is_banned("10.25.50.75:27960", FilterBanMode::Enabled),
        "10.25.50.75 should match 10.0.0.0 ban"
    );
    assert!(
        !list.is_banned("11.0.0.1", FilterBanMode::Enabled),
        "11.0.0.1 should not match 10.0.0.0 ban"
    );
}

#[test]
fn ip_filter_list_localhost_bypass_and_filter_ban_disabled() {
    let mut list = IpFilterList::new();
    assert_eq!(
        list.add_ip("localhost"),
        Err(IpFilterError::InvalidAddress("localhost".to_owned())),
        "adding localhost must fail with InvalidAddress"
    );
    assert_eq!(
        list.add_ip("192.168.1.5"),
        Ok(()),
        "adding remote IP should succeed"
    );

    // FilterBanMode::Disabled bypasses ban on listed IP and inverts to allow-list for unlisted IPs.
    assert!(
        list.is_banned("192.168.1.5", FilterBanMode::Enabled),
        "listed IP is banned when FilterBanMode::Enabled"
    );
    assert!(
        !list.is_banned("192.168.1.5", FilterBanMode::Disabled),
        "listed IP bypasses ban when FilterBanMode::Disabled"
    );
    assert!(
        !list.is_banned("8.8.8.8", FilterBanMode::Enabled),
        "unlisted IP is allowed when FilterBanMode::Enabled"
    );
    assert!(
        list.is_banned("8.8.8.8", FilterBanMode::Disabled),
        "unlisted remote IP is filtered in g_filterBan 0 allow-list mode"
    );

    // Localhost always bypasses both modes, even with a catch-all 0.0.0.0 filter.
    assert_eq!(
        list.add_ip("0.0.0.0"),
        Ok(()),
        "catch-all wildcard filter should be accepted"
    );
    assert!(
        !list.is_banned("localhost", FilterBanMode::Enabled),
        "localhost must bypass even catch-all ban in Enabled mode"
    );
    assert!(
        !list.is_banned("LOCALHOST:27960", FilterBanMode::Disabled),
        "localhost must bypass filtering in Disabled mode"
    );
}

#[test]
fn ip_filter_list_remove_ip_requires_exact_mask_match() {
    let mut list = IpFilterList::new();
    assert_eq!(
        list.add_ip("192.168.1.0"),
        Ok(()),
        "adding subnet ban should succeed"
    );
    assert_eq!(
        list.add_ip("10.20.30.40:27960"),
        Ok(()),
        "adding host ban with port should succeed"
    );

    assert!(
        !list.remove_ip("192.168.1.5"),
        "removing a single host must not remove a /24 subnet filter"
    );
    assert!(
        !list.remove_ip("localhost"),
        "removing invalid address should return false"
    );
    assert!(
        list.remove_ip("192.168.1.*"),
        "removing equivalent wildcard notation should remove the /24 filter"
    );
    assert!(
        !list.is_banned("192.168.1.5", FilterBanMode::Enabled),
        "removed subnet should no longer ban hosts"
    );
    assert!(
        list.remove_ip("10.20.30.40"),
        "removing host without port should match host added with port"
    );
    assert!(
        list.is_empty(),
        "list should be empty after removing all filters"
    );
}

#[test]
fn ip_filter_list_g_ban_ips_round_trip_and_cvar_cap() {
    let mut original = IpFilterList::new();
    for entry in [
        "192.168.1.5",
        "192.168.10.0",
        "172.16.0.0",
        "10.0.0.0",
        "10.0.1.5",
    ] {
        assert_eq!(
            original.add_ip(entry),
            Ok(()),
            "adding {entry} should succeed"
        );
    }

    assert_eq!(
        original.list_ips(),
        vec![
            "192.168.1.5",
            "192.168.10.*",
            "172.16.*.*",
            "10.*.*.*",
            "10.0.1.5",
        ],
        "list_ips should format wildcards with '*'"
    );

    let cvar = original.format_ban_cvar();
    assert_eq!(
        cvar, "192.168.1.5 192.168.10.* 172.16.*.* 10.*.*.* 10.0.1.5 ",
        "format_ban_cvar should emit space-terminated UpdateIPBans format"
    );

    let mut restored = IpFilterList::new();
    restored.process_ip_bans(&cvar);
    assert_eq!(
        restored, original,
        "process_ip_bans should losslessly round-trip format_ban_cvar output"
    );

    // Verify MAX_CVAR_VALUE_STRING cap (256 bytes including NUL => max 255 bytes)
    let mut many = IpFilterList::new();
    for host in 1_u8..=40_u8 {
        assert_eq!(
            many.add_ip(&format!("203.0.113.{host}")),
            Ok(()),
            "adding 40 filters should succeed"
        );
    }
    let capped = many.format_ban_cvar();
    assert!(
        capped.len() < MAX_CVAR_VALUE_STRING,
        "g_banIPs string length {} must remain strictly below MAX_CVAR_VALUE_STRING ({MAX_CVAR_VALUE_STRING})",
        capped.len()
    );
    assert_eq!(
        many.list_ips().len(),
        40,
        "list_ips should return all entries without cvar truncation"
    );
}

#[test]
fn ip_filter_list_overflows_at_max_ipfilters() {
    let mut list = IpFilterList::new();
    for idx in 0..MAX_IPFILTERS {
        let octet2 = (idx / 256) % 256;
        let octet3 = idx % 256;
        let addr = format!("10.1.{octet2}.{octet3}");
        assert_eq!(
            list.add_ip(&addr),
            Ok(()),
            "entry {idx} ({addr}) should fit within MAX_IPFILTERS"
        );
    }
    assert_eq!(
        list.len(),
        MAX_IPFILTERS,
        "list length should reach MAX_IPFILTERS"
    );

    assert_eq!(
        list.add_ip("192.168.99.99"),
        Err(IpFilterError::ListFull),
        "entry beyond MAX_IPFILTERS must fail with ListFull"
    );
    assert_eq!(
        IpFilterError::ListFull.to_string(),
        "IP filter list is full",
        "ListFull Display should match C message"
    );

    assert!(
        list.remove_ip("10.1.0.1"),
        "removing an existing entry from a full table should succeed"
    );
    assert_eq!(
        list.add_ip("192.168.99.99"),
        Ok(()),
        "freed slot should accept a new entry"
    );
}

// ---------------------------------------------------------------------------
// Section 2: Server Console Command Parser & Entity List Tests
// ---------------------------------------------------------------------------

#[test]
fn parse_game_svcmd_handles_core_game_commands_case_insensitively() {
    assert_eq!(
        parse_game_svcmd("entitylist"),
        GameSvCmd::EntityList,
        "entitylist should parse"
    );
    assert_eq!(
        parse_game_svcmd("EnTiTyLiSt"),
        GameSvCmd::EntityList,
        "entitylist should be case-insensitive"
    );

    assert_eq!(
        parse_game_svcmd("forceteam 0 blue"),
        GameSvCmd::ForceTeam {
            player: "0".to_owned(),
            team: "blue".to_owned(),
        },
        "forceteam should parse slot and team"
    );
    assert_eq!(
        parse_game_svcmd("FORCETEAM \"Player One\" red"),
        GameSvCmd::ForceTeam {
            player: "Player One".to_owned(),
            team: "red".to_owned(),
        },
        "forceteam should preserve quoted player names"
    );

    assert_eq!(
        parse_game_svcmd("game_memory"),
        GameSvCmd::GameMemory,
        "game_memory should parse"
    );
    assert_eq!(
        parse_game_svcmd("GAME_MEMORY"),
        GameSvCmd::GameMemory,
        "game_memory should be case-insensitive"
    );

    assert_eq!(
        parse_game_svcmd("addbot sarge 4 red 500"),
        GameSvCmd::AddBot {
            name: "sarge".to_owned(),
            skill: 4.0,
            team: Some("red".to_owned()),
            delay_ms: 500,
            alt_name: None,
        },
        "addbot with 4 args should parse accurately"
    );

    assert_eq!(
        parse_game_svcmd("botlist"),
        GameSvCmd::BotList,
        "botlist should parse"
    );
    assert_eq!(
        parse_game_svcmd("BOTLIST"),
        GameSvCmd::BotList,
        "botlist should be case-insensitive"
    );

    assert_eq!(
        parse_game_svcmd("abort_podium"),
        GameSvCmd::AbortPodium,
        "abort_podium should parse"
    );
    assert_eq!(
        parse_game_svcmd("ABORT_PODIUM"),
        GameSvCmd::AbortPodium,
        "abort_podium should be case-insensitive"
    );
}

#[test]
fn parse_game_svcmd_handles_ip_and_say_commands_case_insensitively() {
    assert_eq!(
        parse_game_svcmd("addip 192.168.1.5"),
        GameSvCmd::AddIp("192.168.1.5".to_owned()),
        "addip should capture IP mask argument"
    );
    assert_eq!(
        parse_game_svcmd("ADDIP 10.0.0.0"),
        GameSvCmd::AddIp("10.0.0.0".to_owned()),
        "addip should be case-insensitive"
    );

    assert_eq!(
        parse_game_svcmd("removeip 192.168.1.0"),
        GameSvCmd::RemoveIp("192.168.1.0".to_owned()),
        "removeip should capture IP mask argument"
    );
    assert_eq!(
        parse_game_svcmd("RemoveIP 10.0.*.*"),
        GameSvCmd::RemoveIp("10.0.*.*".to_owned()),
        "removeip should be case-insensitive"
    );

    assert_eq!(
        parse_game_svcmd("listip"),
        GameSvCmd::ListIp,
        "listip should parse"
    );
    assert_eq!(
        parse_game_svcmd("LISTIP"),
        GameSvCmd::ListIp,
        "listip should be case-insensitive"
    );

    assert_eq!(
        parse_game_svcmd("say hello world"),
        GameSvCmd::Say("hello world".to_owned()),
        "say should concatenate all trailing arguments"
    );
    assert_eq!(
        parse_game_svcmd("SAY   welcome   to   q3a  "),
        GameSvCmd::Say("welcome to q3a".to_owned()),
        "say should normalize inter-token spacing like ConcatArgs(1)"
    );
    assert_eq!(
        parse_game_svcmd("say"),
        GameSvCmd::Say(String::new()),
        "bare say should yield empty message"
    );
}

#[test]
fn parse_game_svcmd_addbot_defaults_clamping_and_unknown_fallback() {
    assert_eq!(
        parse_game_svcmd("addbot visor"),
        GameSvCmd::AddBot {
            name: "visor".to_owned(),
            skill: DEFAULT_BOT_SKILL,
            team: None,
            delay_ms: 0,
            alt_name: None,
        },
        "addbot with only name should default skill to 4.0 and delay to 0"
    );

    assert_eq!(
        parse_game_svcmd("ADDBOT xaero 99 blue 1500 \"Boss Xaero\""),
        GameSvCmd::AddBot {
            name: "xaero".to_owned(),
            skill: MAX_BOT_SKILL,
            team: Some("blue".to_owned()),
            delay_ms: 1500,
            alt_name: Some("Boss Xaero".to_owned()),
        },
        "addbot should clamp skill above 5.0 and parse quoted alt_name"
    );

    assert_eq!(
        parse_game_svcmd("addbot crash 0 \"\" 250 Rookie"),
        GameSvCmd::AddBot {
            name: "crash".to_owned(),
            skill: MIN_BOT_SKILL,
            team: None,
            delay_ms: 250,
            alt_name: Some("Rookie".to_owned()),
        },
        "addbot should clamp skill below 1.0 and map empty quoted team to None"
    );

    assert_eq!(
        parse_game_svcmd("addbot anarki 3.5"),
        GameSvCmd::AddBot {
            name: "anarki".to_owned(),
            skill: 3.5,
            team: None,
            delay_ms: 0,
            alt_name: None,
        },
        "addbot should parse fractional skill levels"
    );

    assert_eq!(
        parse_game_svcmd("map_restart 0"),
        GameSvCmd::Unknown("map_restart 0".to_owned()),
        "unknown command should preserve full command text"
    );
    assert_eq!(
        parse_game_svcmd("   "),
        GameSvCmd::Unknown(String::new()),
        "blank console line should yield Unknown empty string"
    );

    let say_cmd = parse_game_svcmd("say match starts soon");
    assert_eq!(
        format_dedicated_say(&say_cmd, DedicatedMode::Dedicated),
        Some("print \"server: match starts soon\n\"".to_owned()),
        "dedicated mode should wrap say command in server print"
    );
    assert_eq!(
        format_dedicated_say(&say_cmd, DedicatedMode::Listen),
        None,
        "listen mode should not emit dedicated server chat print"
    );
    let unknown_cmd = parse_game_svcmd("hello everyone");
    assert_eq!(
        format_dedicated_say(&unknown_cmd, DedicatedMode::Dedicated),
        Some("print \"server: hello everyone\n\"".to_owned()),
        "dedicated mode should echo unknown lines as server chat"
    );
}

#[test]
fn format_entity_list_line_matches_c_svcmd_entitylist_columns() {
    assert_eq!(
        format_entity_list_line(0, ET_GENERAL, "worldspawn"),
        "  0:ET_GENERAL          worldspawn\n",
        "worldspawn formatting should match Svcmd_EntityList_f"
    );

    let all_known = [
        (ET_GENERAL, "ET_GENERAL          "),
        (ET_PLAYER, "ET_PLAYER           "),
        (ET_ITEM, "ET_ITEM             "),
        (ET_MISSILE, "ET_MISSILE          "),
        (ET_MOVER, "ET_MOVER            "),
        (ET_BEAM, "ET_BEAM             "),
        (ET_PORTAL, "ET_PORTAL           "),
        (ET_SPEAKER, "ET_SPEAKER          "),
        (ET_PUSH_TRIGGER, "ET_PUSH_TRIGGER     "),
        (ET_TELEPORT_TRIGGER, "ET_TELEPORT_TRIGGER "),
        (ET_INVISIBLE, "ET_INVISIBLE        "),
        (ET_GRAPPLE, "ET_GRAPPLE          "),
    ];
    for (idx, (e_type, expected_col)) in all_known.iter().enumerate() {
        assert_eq!(
            expected_col.len(),
            20,
            "every C entity type column must be 20 characters wide"
        );
        assert_eq!(
            format_entity_list_line(idx, *e_type, "ent"),
            format!("{idx:3}:{expected_col}ent\n"),
            "entity type {e_type} formatting should match C"
        );
    }

    assert_eq!(
        format_entity_list_line(123, 42, "custom_ent"),
        "123: 42                 custom_ent\n",
        "unknown entity type should format as 3-wide int + 17 spaces"
    );

    let mut world = GEntity {
        inuse: true,
        classname: "worldspawn".to_owned(),
        ..GEntity::default()
    };
    world.s.e_type = ET_GENERAL;

    let unused = GEntity {
        inuse: false,
        classname: "should_skip".to_owned(),
        ..GEntity::default()
    };

    let mut player = GEntity {
        inuse: true,
        classname: "player".to_owned(),
        ..GEntity::default()
    };
    player.s.e_type = ET_PLAYER;

    assert_eq!(
        format_entity_list(&[world, unused, player]),
        "  0:ET_GENERAL          worldspawn\n  2:ET_PLAYER           player\n",
        "format_entity_list should skip inactive slots and preserve indices"
    );
}

#[test]
fn client_for_string_resolves_slots_and_case_insensitive_names() {
    let clients = [Some("Sarge"), None, Some("Visor"), Some("1337Player")];

    assert_eq!(
        client_for_string(&clients, "0"),
        Some(0),
        "numeric slot 0 should resolve to Sarge"
    );
    assert_eq!(
        client_for_string(&clients, "1"),
        None,
        "disconnected numeric slot 1 should return None"
    );
    assert_eq!(
        client_for_string(&clients, "99"),
        None,
        "out-of-range numeric slot should return None"
    );
    assert_eq!(
        client_for_string(&clients, "visor"),
        Some(2),
        "case-insensitive netname lookup should resolve slot 2"
    );
    assert_eq!(
        client_for_string(&clients, "1337Player"),
        None,
        "digit-leading query must only parse as slot index matching C ClientForString"
    );
}

// ---------------------------------------------------------------------------
// Section 3: Post-Match Arena Results & Podium Tests
// ---------------------------------------------------------------------------

#[test]
fn podium_constants_match_quake3_arenas() {
    assert_eq!(
        OFFSET_FIRST,
        [0.0, 0.0, 74.0],
        "OFFSET_FIRST must match offsetFirst"
    );
    assert_eq!(
        OFFSET_SECOND,
        [-10.0, 60.0, 54.0],
        "OFFSET_SECOND must match offsetSecond"
    );
    assert_eq!(
        OFFSET_THIRD,
        [-19.0, -60.0, 45.0],
        "OFFSET_THIRD must match offsetThird"
    );
    assert_f32_near(PODIUM_DIST, 110.0, 1e-6, "PODIUM_DIST");
    assert_f32_near(PODIUM_DROP, 70.0, 1e-6, "PODIUM_DROP");
    assert_eq!(
        PODIUM_CELEBRATE_DELAY_MS, 2000,
        "first place celebrate delay"
    );
    assert_eq!(TIMER_GESTURE_MS, 2294, "TIMER_GESTURE = 34*66+50");
    assert_eq!(
        PODIUM_THINK_INTERVAL_MS, 100,
        "PodiumPlacementThink interval"
    );
    assert_eq!(PodiumPlace::First.rank_index(), 0, "First rank index");
    assert_eq!(PodiumPlace::Second.rank_index(), 1, "Second rank index");
    assert_eq!(PodiumPlace::Third.rank_index(), 2, "Third rank index");
}

#[test]
fn compute_podium_placements_for_zero_one_two_and_three_winners() {
    let cam_origin = [0.0, 0.0, 100.0];
    let cam_angles = [0.0, 0.0, 0.0]; // looking along +X

    assert!(
        compute_podium_placements(cam_origin, cam_angles, &[]).is_empty(),
        "empty winner list should yield no placements"
    );

    // Podium base is at [110, 0, 30]; facing camera gives angles [0, 180, 0]:
    // forward = [-1, 0, 0], right = [0, 1, 0], up = [0, 0, 1]
    let one = compute_podium_placements(cam_origin, cam_angles, &[7]);
    assert_eq!(one.len(), 1, "1 winner should yield 1 placement");
    assert_eq!(one[0].place, PodiumPlace::First, "single winner is First");
    assert_eq!(one[0].client_num, 7, "client_num preserved");
    assert_vec3_near(one[0].origin, [110.0, 0.0, 104.0], 1e-4, "1st origin (+X)");
    assert_vec3_near(one[0].angles, [0.0, 180.0, 0.0], 1e-4, "1st angles (+X)");

    let two = compute_podium_placements(cam_origin, cam_angles, &[7, 3]);
    assert_eq!(two.len(), 2, "2 winners should yield 2 placements");
    assert_eq!(two[1].place, PodiumPlace::Second, "second winner is Second");
    assert_eq!(two[1].client_num, 3, "second client_num preserved");
    assert_vec3_near(two[1].origin, [120.0, 60.0, 84.0], 1e-4, "2nd origin (+X)");
    assert_vec3_near(two[1].angles, [0.0, 180.0, 0.0], 1e-4, "2nd angles (+X)");

    // Passing 4 winners caps at 3 podium places
    let three = compute_podium_placements(cam_origin, cam_angles, &[7, 3, 5, 9]);
    assert_eq!(three.len(), 3, "podium placements cap at 3 winners");
    assert_eq!(three[2].place, PodiumPlace::Third, "third winner is Third");
    assert_eq!(three[2].client_num, 5, "third client_num preserved");
    assert_vec3_near(
        three[2].origin,
        [129.0, -60.0, 75.0],
        1e-4,
        "3rd origin (+X)",
    );
    assert_vec3_near(three[2].angles, [0.0, 180.0, 0.0], 1e-4, "3rd angles (+X)");
}

#[test]
fn compute_podium_placements_rotated_and_pitched_intermission_camera() {
    // Camera at [200, 300, 150] looking along +Y (yaw = 90)
    let cam_origin = [200.0, 300.0, 150.0];
    let cam_angles = [0.0, 90.0, 0.0];
    let placements = compute_podium_placements(cam_origin, cam_angles, &[0, 1, 2]);
    assert_eq!(placements.len(), 3, "expected 3 placements for +Y camera");

    // Podium base: [200, 410, 80]; facing back along -Y => yaw = 270
    // forward = [0, -1, 0], right = [-1, 0, 0], up = [0, 0, 1]
    assert_vec3_near(
        placements[0].origin,
        [200.0, 410.0, 154.0],
        1e-3,
        "1st origin (+Y)",
    );
    assert_vec3_near(
        placements[1].origin,
        [140.0, 420.0, 134.0],
        1e-3,
        "2nd origin (+Y)",
    );
    assert_vec3_near(
        placements[2].origin,
        [260.0, 429.0, 125.0],
        1e-3,
        "3rd origin (+Y)",
    );
    for p in &placements {
        assert_vec3_near(p.angles, [0.0, 270.0, 0.0], 1e-3, "yaw facing +Y camera");
    }

    // Pitched diagonal camera: verify pitch/roll zeroed and forward points horizontally toward camera
    let diag_origin = [50.0, -40.0, 200.0];
    let diag_angles = [15.0, 45.0, 0.0];
    let (podium_origin, podium_yaw) =
        compute_podium_origin(diag_origin, diag_angles, 80.0, PODIUM_DROP);
    let custom =
        compute_podium_placements_with_params(diag_origin, diag_angles, 80.0, PODIUM_DROP, &[4, 2]);
    assert_eq!(custom.len(), 2, "custom params should return 2 placements");
    assert_f32_near(custom[0].angles[0], 0.0, 1e-6, "podium model pitch is 0");
    assert_f32_near(
        custom[0].angles[1],
        podium_yaw,
        1e-4,
        "podium model yaw matches SpawnPodium vectoyaw",
    );
    assert_f32_near(custom[0].angles[2], 0.0, 1e-6, "podium model roll is 0");

    let (model_fwd, _, _) = angle_vectors(&custom[0].angles);
    let to_cam = vector_subtract(&diag_origin, &podium_origin);
    let horiz_len = (to_cam[0] * to_cam[0] + to_cam[1] * to_cam[1]).sqrt();
    assert_f32_near(
        model_fwd[0],
        to_cam[0] / horiz_len,
        1e-4,
        "model forward X points toward intermission camera",
    );
    assert_f32_near(
        model_fwd[1],
        to_cam[1] / horiz_len,
        1e-4,
        "model forward Y points toward intermission camera",
    );
    assert_f32_near(
        vector_length(&vector_subtract(&custom[0].origin, &podium_origin)),
        74.0,
        1e-4,
        "first place model sits exactly 74 units above podium base",
    );
}

#[test]
fn update_tournament_info_string_formats_postgame_scores_ties_and_spectators() {
    let mut human = player_result(0, "Ranger", 20, PlayerKind::Human, TEAM_FREE);
    human.accuracy = 68;
    human.impressive = 3;
    human.excellent = 2;
    human.gauntlet = 1;
    human.perfect = true;

    let bot1 = player_result(2, "Sarge", 15, PlayerKind::Bot, TEAM_FREE);
    let bot2 = player_result(1, "Crash", 10, PlayerKind::Bot, TEAM_FREE);
    let results = [bot2.clone(), human.clone(), bot1.clone()];

    assert_eq!(
        update_tournament_info_string(&results, 185, None),
        "postgame 3 0 68 3 2 1 20 1 0 0 20 2 1 15 1 2 10",
        "standard postgame output should sort non-spectators and include human awards"
    );

    // Explicit perfect_winner overrides ArenaPlayerResult::perfect
    assert_eq!(
        update_tournament_info_string(&results, 185, Some(2)),
        "postgame 3 0 68 3 2 1 20 0 0 0 20 2 1 15 1 2 10",
        "perfect_winner pointing at another client should clear human perfect flag"
    );

    let mut non_perfect_human = human;
    non_perfect_human.perfect = false;
    assert_eq!(
        update_tournament_info_string(&[non_perfect_human, bot1.clone()], 90, Some(0)),
        "postgame 2 0 68 3 2 1 20 1 0 0 20 2 1 15",
        "perfect_winner pointing at human should set perfect flag to 1"
    );

    // Tied scores set RANK_TIED_FLAG (0x4000 = 16384)
    let tied_a = player_result(0, "Ranger", 15, PlayerKind::Human, TEAM_FREE);
    let tied_b = player_result(1, "Sarge", 15, PlayerKind::Bot, TEAM_FREE);
    let third = player_result(2, "Visor", 9, PlayerKind::Bot, TEAM_FREE);
    let tied_rank = RANK_TIED_FLAG;
    assert_eq!(
        update_tournament_info_string(&[tied_a, tied_b, third], 120, None),
        format!("postgame 3 0 0 0 0 0 15 0 0 {tied_rank} 15 1 {tied_rank} 15 2 2 9"),
        "tied players must receive RANK_TIED_FLAG and next player rank 2"
    );

    // Human player on TEAM_SPECTATOR zeros all 6 award/score fields and omits spectator triple
    let spec_human = player_result(3, "Observer", 99, PlayerKind::Human, TEAM_SPECTATOR);
    let red_bot = player_result(0, "Sarge", 12, PlayerKind::Bot, TEAM_RED);
    let blue_bot = player_result(1, "Visor", 8, PlayerKind::Bot, TEAM_BLUE);
    assert_eq!(
        update_tournament_info_string(&[spec_human, blue_bot, red_bot], 60, Some(3)),
        "postgame 2 3 0 0 0 0 0 0 0 0 12 1 1 8",
        "spectator human should emit zeroed awards and exclude spectator from triples"
    );

    // All bots or empty slice produces empty string (matching C early return)
    assert_eq!(
        update_tournament_info_string(&[], 0, None),
        "",
        "empty results should return empty string"
    );
    assert_eq!(
        update_tournament_info_string(&[bot1, bot2], 45, None),
        "",
        "bot-only results should return empty string"
    );
}

#[test]
fn update_tournament_info_string_respects_max_string_chars_cap() {
    let mut results = Vec::with_capacity(140);
    results.push(player_result(0, "Human", 500, PlayerKind::Human, TEAM_FREE));
    for slot in 1..140 {
        let score = i32::try_from(500 - slot).unwrap_or(0);
        results.push(player_result(
            slot,
            "Bot",
            score,
            PlayerKind::Bot,
            TEAM_FREE,
        ));
    }

    let msg = update_tournament_info_string(&results, 300, None);
    assert!(
        msg.len() < MAX_STRING_CHARS,
        "postgame message length {} must stay strictly below MAX_STRING_CHARS ({MAX_STRING_CHARS})",
        msg.len()
    );
    assert!(
        msg.starts_with("postgame 140 0 "),
        "header should report total non-spectator count"
    );
}

#[test]
fn single_player_tier_progression_helpers_match_ui_gameinfo() {
    assert_eq!(
        sp_scores_cvar_name(1),
        Some("g_spScores1".to_owned()),
        "skill 1 maps to g_spScores1"
    );
    assert_eq!(
        sp_scores_cvar_name(5),
        Some("g_spScores5".to_owned()),
        "skill 5 maps to g_spScores5"
    );
    assert_eq!(sp_scores_cvar_name(0), None, "skill 0 is out of range");
    assert_eq!(sp_scores_cvar_name(6), None, "skill 6 is out of range");

    let mut scores = String::new();
    scores = update_single_player_progress(&scores, 0, 3);
    assert_eq!(scores, "\\l0\\3", "first finish should record rank 3");

    // Worse or equal rank should not overwrite better record
    scores = update_single_player_progress(&scores, 0, 4);
    assert_eq!(
        scores, "\\l0\\3",
        "worse rank must not overwrite best score"
    );

    // Better rank overwrites
    scores = update_single_player_progress(&scores, 0, 1);
    assert_eq!(scores, "\\l0\\1", "better rank should overwrite old score");

    // Invalid ranks ignored
    assert_eq!(
        update_single_player_progress(&scores, 1, 0),
        scores,
        "rank 0 should be ignored"
    );
    assert_eq!(
        update_single_player_progress(&scores, 1, 9),
        scores,
        "rank 9 should be ignored"
    );

    assert!(
        !is_tier_completed(&scores, 0),
        "tier 0 incomplete with only map 0 won"
    );
    for arena in 1..4 {
        scores = update_single_player_progress(&scores, arena, 1);
    }
    assert!(
        is_tier_completed(&scores, 0),
        "tier 0 should be complete once arenas 0..4 all have rank 1"
    );
    assert!(
        !is_tier_completed(&scores, 1),
        "tier 1 should remain incomplete"
    );
}
