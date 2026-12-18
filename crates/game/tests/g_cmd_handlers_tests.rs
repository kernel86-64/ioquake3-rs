//! Integration tests for `g_cmd_handlers` (`code/game/g_cmds.c` port).

use ioq3_game::bg_public::{
    EF_DEAD, EF_TELEPORT_BIT, MAX_WEAPONS, MOD_SUICIDE, PERS_ASSIST_COUNT, PERS_DEFEND_COUNT,
    PERS_EXCELLENT_COUNT, PERS_GAUNTLET_FRAG_COUNT, PERS_IMPRESSIVE_COUNT, PERS_TEAM, PM_DEAD,
    PM_NOCLIP, PM_NORMAL, PMF_FOLLOW, PMF_TIME_KNOCKBACK, PW_QUAD, PW_REDFLAG, STAT_ARMOR,
    STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, STAT_WEAPONS, TEAM_SPECTATOR, WP_BFG,
    WP_GAUNTLET, WP_GRAPPLING_HOOK, WP_NONE, WP_RAILGUN, WP_ROCKET_LAUNCHER,
};
use ioq3_game::g_cmd_handlers::{
    ALL_WEAPONS_MASK, ALLOWED_VOTE_COMMANDS, AllowVotePolicy, CHEATS_NOT_ENABLED_MSG,
    CallVoteContext, CallVoteValidation, ChatScope, CheatPolicy, ClientLocality, ClientLookupMode,
    ClientSummary, FL_GODMODE, FL_NOTARGET, FollowDir, FollowOutcome, GC_ORDERS, GIVE_DEFAULT_AMMO,
    GIVE_DEFAULT_ARMOR, GiveTarget, KILL_ANTI_SPAM_MS, KILL_SUICIDE_DAMAGE, KILL_SUICIDE_HEALTH,
    KillOutcome, MAX_SAY_TEXT, MAX_VOTE_COUNT, MUST_BE_ALIVE_MSG, PlayerCheatFlags,
    PlayerLifeState, TEAM_SWITCH_COOLDOWN_MS, TeamBalancePolicy, TeamSwitchOutcome,
    TeamVoteContext, TeamVoteValidation, VoteActivity, VotedStatus, apply_give_command,
    apply_noclip_to_player_state, chat_recipients, check_cheats_ok, check_team_switch_cooldown,
    client_number_from_string, cmd_game_command, cmd_kill, cmd_levelshot, cmd_setviewpos,
    cmd_stats, cmd_team_query, cmd_tell, cmd_where, follow_cycle, format_broadcast_team_change,
    format_chat_command, parse_give_target, parse_vote_ballot, resolve_follow, resolve_team_switch,
    sanitize_chat_text, stop_following, string_is_integer, strip_color_codes, toggle_god,
    toggle_noclip, toggle_notarget, validate_call_team_vote, validate_callvote,
    validate_callvote_line, validate_callvote_with_clients, validate_team_vote_cast,
    validate_vote_cast,
};
use ioq3_game::g_main::{GameType, VoteChoice};
use ioq3_game::g_team::{SpectatorState, Team};
use ioq3_qcommon::player_state::PlayerState;

fn alive_player_state() -> PlayerState {
    let mut ps = PlayerState::default();
    ps.stats[STAT_HEALTH] = 100;
    ps.stats[STAT_MAX_HEALTH] = 100;
    ps
}

fn dead_player_state() -> PlayerState {
    let mut ps = PlayerState::default();
    ps.stats[STAT_HEALTH] = 0;
    ps.stats[STAT_MAX_HEALTH] = 100;
    ps
}

#[derive(Clone, Copy)]
enum ConnState {
    Connected,
    Disconnected,
}

fn make_client(client_num: usize, name: &str, team: Team, conn: ConnState) -> ClientSummary {
    ClientSummary {
        client_num,
        name: name.to_owned(),
        team,
        is_connected: matches!(conn, ConnState::Connected),
        is_spectator: matches!(team, Team::Spectator),
    }
}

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

// ---------------------------------------------------------------------------
// Section 1: Security & Chat Sanitization
// ---------------------------------------------------------------------------

#[test]
fn check_cheats_ok_enforces_exact_q3a_messages_and_order() {
    assert_eq!(
        check_cheats_ok(CheatPolicy::Disabled, PlayerLifeState::Alive),
        Err(CHEATS_NOT_ENABLED_MSG),
        "disabled cheats should return exact Q3A cheats-disabled message"
    );
    assert_eq!(
        check_cheats_ok(CheatPolicy::Disabled, PlayerLifeState::Dead),
        Err(CHEATS_NOT_ENABLED_MSG),
        "cheats check must run before alive check matching C CheatsOk"
    );
    assert_eq!(
        check_cheats_ok(CheatPolicy::Enabled, PlayerLifeState::Dead),
        Err(MUST_BE_ALIVE_MSG),
        "dead player with cheats enabled should receive must-be-alive message"
    );
    assert_eq!(
        check_cheats_ok(CheatPolicy::Enabled, PlayerLifeState::Alive),
        Ok(()),
        "alive player with cheats enabled should pass CheatsOk"
    );
    assert_eq!(
        PlayerLifeState::from_health(1),
        PlayerLifeState::Alive,
        "positive health maps to Alive"
    );
    assert_eq!(
        PlayerLifeState::from_health(0),
        PlayerLifeState::Dead,
        "zero health maps to Dead"
    );
    assert_eq!(
        PlayerLifeState::from_health(-25),
        PlayerLifeState::Dead,
        "negative health maps to Dead"
    );
}

#[test]
fn sanitize_chat_text_strips_controls_quotes_and_truncates_utf8_cleanly() {
    let malicious = "hello\x00\x07\n\r\t\x19\x1b\"world\"! ^1red";
    let cleaned = sanitize_chat_text(malicious);
    assert_eq!(
        cleaned, "helloworld! ^1red",
        "control bytes < 32 and double quotes must be stripped while keeping printable ASCII"
    );

    let long_ascii = "a".repeat(250);
    let truncated_ascii = sanitize_chat_text(&long_ascii);
    assert_eq!(
        truncated_ascii.len(),
        MAX_SAY_TEXT,
        "long ASCII text must truncate cleanly to MAX_SAY_TEXT (150)"
    );

    // 40 four-byte emoji = 160 bytes -> cleanly fits 37 emoji = 148 bytes without splitting UTF-8.
    let emoji_flood = "\u{1F680}".repeat(40);
    let truncated_utf8 = sanitize_chat_text(&emoji_flood);
    assert!(
        truncated_utf8.len() <= MAX_SAY_TEXT,
        "UTF-8 truncation must not exceed MAX_SAY_TEXT bytes"
    );
    assert_eq!(
        truncated_utf8.chars().count(),
        MAX_SAY_TEXT / 4,
        "UTF-8 truncation must preserve whole multi-byte characters"
    );
}

#[test]
fn string_helpers_validate_integers_and_strip_color_codes() {
    assert!(string_is_integer("0"), "single digit is an integer");
    assert!(string_is_integer("42"), "multi-digit decimal is an integer");
    assert!(!string_is_integer(""), "empty string is not an integer");
    assert!(
        !string_is_integer("-1"),
        "negative sign fails C StringIsInteger"
    );
    assert!(
        !string_is_integer("12a"),
        "trailing alpha fails C StringIsInteger"
    );

    assert_eq!(
        strip_color_codes("^1Sar^7ge"),
        "Sarge",
        "Q3 color escapes should be stripped from player names"
    );
}

// ---------------------------------------------------------------------------
// Section 2: Cheat, Movement & Utility Commands
// ---------------------------------------------------------------------------

#[test]
fn apply_give_all_grants_weapons_200_ammo_health_and_armor() {
    let mut ps = alive_player_state();
    ps.stats[STAT_HEALTH] = 35;
    ps.stats[STAT_ARMOR] = 0;

    let result = apply_give_command(&GiveTarget::All, &mut ps, CheatPolicy::Enabled);
    assert!(
        result.is_ok(),
        "give all should succeed for alive player when cheats enabled"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 100,
        "give all should restore health to STAT_MAX_HEALTH"
    );
    assert_eq!(
        ps.stats[STAT_ARMOR], GIVE_DEFAULT_ARMOR,
        "give all should grant 200 armor"
    );
    assert_eq!(
        ps.stats[STAT_WEAPONS], ALL_WEAPONS_MASK,
        "give all should set exact Q3A standard weapons bitmask"
    );
    assert_eq!(
        ps.stats[STAT_WEAPONS] & (1 << WP_NONE),
        0,
        "give all must exclude WP_NONE"
    );
    assert_eq!(
        ps.stats[STAT_WEAPONS] & (1 << WP_GRAPPLING_HOOK),
        0,
        "give all must exclude WP_GRAPPLING_HOOK"
    );
    for weapon in [WP_GAUNTLET, WP_ROCKET_LAUNCHER, WP_RAILGUN, WP_BFG] {
        assert_ne!(
            ps.stats[STAT_WEAPONS] & (1 << weapon),
            0,
            "give all must include weapon bit {weapon}"
        );
    }
    for (slot, &ammo) in ps.ammo.iter().enumerate().take(MAX_WEAPONS) {
        assert_eq!(
            ammo, GIVE_DEFAULT_AMMO,
            "give all must grant 200 ammo in slot {slot}"
        );
    }
}

#[test]
fn apply_give_health_armor_weapons_and_ammo_variants() {
    let mut ps = alive_player_state();

    assert!(
        apply_give_command(
            &GiveTarget::Health(Some(150)),
            &mut ps,
            CheatPolicy::Enabled
        )
        .is_ok(),
        "give health 150 should succeed"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 150,
        "give health 150 should set health to 150"
    );

    assert!(
        apply_give_command(&GiveTarget::Armor(Some(200)), &mut ps, CheatPolicy::Enabled).is_ok(),
        "give armor 200 should succeed"
    );
    assert_eq!(
        ps.stats[STAT_ARMOR], 200,
        "give armor 200 should set armor to 200"
    );

    assert!(
        apply_give_command(&GiveTarget::Ammo(Some(500)), &mut ps, CheatPolicy::Enabled).is_ok(),
        "give ammo 500 should succeed"
    );
    assert_eq!(
        ps.ammo[WP_RAILGUN], 500,
        "explicit give ammo 500 should set ammo to 500"
    );

    assert!(
        apply_give_command(&GiveTarget::Weapons, &mut ps, CheatPolicy::Enabled).is_ok(),
        "give weapons should succeed"
    );
    assert_eq!(
        ps.stats[STAT_WEAPONS], ALL_WEAPONS_MASK,
        "give weapons should set ALL_WEAPONS_MASK"
    );
}

#[test]
fn apply_give_named_items_from_bg_itemlist() {
    let mut ps = alive_player_state();
    ps.command_time = 5_400;

    assert!(
        apply_give_command(
            &GiveTarget::ItemByName("quad damage".to_owned()),
            &mut ps,
            CheatPolicy::Enabled
        )
        .is_ok(),
        "give quad damage should grant PW_QUAD from bg_itemlist"
    );
    assert_eq!(
        ps.powerups[PW_QUAD], 35_000,
        "quad damage should round command_time down to 5000ms and add 30000ms"
    );

    assert!(
        apply_give_command(
            &GiveTarget::ItemByName("railgun".to_owned()),
            &mut ps,
            CheatPolicy::Enabled
        )
        .is_ok(),
        "give railgun should grant WP_RAILGUN and starting slugs"
    );
    assert_ne!(
        ps.stats[STAT_WEAPONS] & (1 << WP_RAILGUN),
        0,
        "give railgun should set WP_RAILGUN bit"
    );
    assert_eq!(
        ps.ammo[WP_RAILGUN], 10,
        "give railgun should grant 10 slugs"
    );

    assert!(
        apply_give_command(
            &GiveTarget::ItemByName("medkit".to_owned()),
            &mut ps,
            CheatPolicy::Enabled
        )
        .is_ok(),
        "give medkit should populate STAT_HOLDABLE_ITEM"
    );
    assert_ne!(
        ps.stats[STAT_HOLDABLE_ITEM], 0,
        "give medkit should store item index in STAT_HOLDABLE_ITEM"
    );

    assert!(
        apply_give_command(
            &GiveTarget::ItemByName("Red Flag".to_owned()),
            &mut ps,
            CheatPolicy::Enabled
        )
        .is_ok(),
        "give Red Flag should grant PW_REDFLAG"
    );
    assert_eq!(
        ps.powerups[PW_REDFLAG],
        i32::MAX,
        "team flag pickup should mark flag powerup active"
    );

    assert_eq!(
        apply_give_command(
            &GiveTarget::ItemByName("nonexistent_banana".to_owned()),
            &mut ps,
            CheatPolicy::Enabled
        ),
        Err("Unknown item.\n"),
        "unknown item name should return Unknown item error"
    );
}

#[test]
fn apply_give_awards_and_parse_give_target_handles_multiword_items() {
    assert_eq!(
        parse_give_target("all"),
        GiveTarget::All,
        "parse_give_target should parse 'all'"
    );
    assert_eq!(
        parse_give_target("health 150"),
        GiveTarget::Health(Some(150)),
        "parse_give_target should parse explicit health amount"
    );
    assert_eq!(
        parse_give_target("armor 200"),
        GiveTarget::Armor(Some(200)),
        "parse_give_target should parse explicit armor amount"
    );
    assert_eq!(
        parse_give_target("armor shard"),
        GiveTarget::ItemByName("armor shard".to_owned()),
        "multi-word item 'armor shard' must not collide with 'armor [N]'"
    );
    assert_eq!(
        parse_give_target("quad damage"),
        GiveTarget::ItemByName("quad damage".to_owned()),
        "multi-word item 'quad damage' should map to ItemByName"
    );

    let mut ps = alive_player_state();
    for (award, slot) in [
        ("excellent", PERS_EXCELLENT_COUNT),
        ("impressive", PERS_IMPRESSIVE_COUNT),
        ("gauntletaward", PERS_GAUNTLET_FRAG_COUNT),
        ("defend", PERS_DEFEND_COUNT),
        ("assist", PERS_ASSIST_COUNT),
    ] {
        assert!(
            apply_give_command(
                &GiveTarget::ItemByName(award.to_owned()),
                &mut ps,
                CheatPolicy::Enabled
            )
            .is_ok(),
            "give {award} should succeed"
        );
        assert_eq!(
            ps.persistant[slot], 1,
            "give {award} should increment persistant slot {slot}"
        );
    }
}

#[test]
fn apply_give_rejected_when_cheats_disabled_or_dead() {
    let mut ps = alive_player_state();
    assert_eq!(
        apply_give_command(&GiveTarget::All, &mut ps, CheatPolicy::Disabled),
        Err(CHEATS_NOT_ENABLED_MSG),
        "give must fail when cheats are disabled"
    );
    assert_eq!(
        ps.stats[STAT_WEAPONS], 0,
        "failed give must not mutate player state"
    );

    let mut dead_ps = dead_player_state();
    assert_eq!(
        apply_give_command(&GiveTarget::All, &mut dead_ps, CheatPolicy::Enabled),
        Err(MUST_BE_ALIVE_MSG),
        "give must fail when player is dead"
    );
    assert_eq!(
        dead_ps.stats[STAT_WEAPONS], 0,
        "dead player give must not grant weapons"
    );
}

#[test]
fn toggle_god_notarget_and_noclip_behave_like_q3a() {
    let mut flags = PlayerCheatFlags::default();

    assert_eq!(
        toggle_god(&mut flags, CheatPolicy::Disabled, PlayerLifeState::Alive),
        Err(CHEATS_NOT_ENABLED_MSG),
        "god should fail when cheats disabled"
    );
    assert_eq!(
        toggle_god(&mut flags, CheatPolicy::Enabled, PlayerLifeState::Dead),
        Err(MUST_BE_ALIVE_MSG),
        "god should fail when player is dead"
    );
    assert!(
        !flags.is_godmode(),
        "failed god toggle must not set FL_GODMODE"
    );

    assert_eq!(
        toggle_god(&mut flags, CheatPolicy::Enabled, PlayerLifeState::Alive),
        Ok("godmode ON\n"),
        "first god toggle should turn godmode ON"
    );
    assert_eq!(
        flags.entity_flags & FL_GODMODE,
        FL_GODMODE,
        "FL_GODMODE bit must be set"
    );

    assert_eq!(
        toggle_notarget(&mut flags, CheatPolicy::Enabled, PlayerLifeState::Alive),
        Ok("notarget ON\n"),
        "notarget toggle should turn notarget ON without clearing FL_GODMODE"
    );
    assert!(
        flags.is_godmode() && flags.is_notarget(),
        "FL_GODMODE and FL_NOTARGET should coexist independently"
    );
    assert_eq!(
        flags.entity_flags & (FL_GODMODE | FL_NOTARGET),
        FL_GODMODE | FL_NOTARGET,
        "both entity flag bits should be set"
    );

    assert_eq!(
        toggle_noclip(&mut flags, CheatPolicy::Enabled, PlayerLifeState::Alive),
        Ok("noclip ON\n"),
        "first noclip toggle should turn noclip ON"
    );
    assert!(flags.is_noclip(), "noclip flag must be true");

    let mut ps = alive_player_state();
    apply_noclip_to_player_state(&flags, &mut ps);
    assert_eq!(
        ps.pm_type, PM_NOCLIP,
        "active noclip should set pm_type to PM_NOCLIP"
    );

    assert_eq!(
        toggle_god(&mut flags, CheatPolicy::Enabled, PlayerLifeState::Alive),
        Ok("godmode OFF\n"),
        "second god toggle should turn godmode OFF"
    );
    assert_eq!(
        toggle_notarget(&mut flags, CheatPolicy::Enabled, PlayerLifeState::Alive),
        Ok("notarget OFF\n"),
        "second notarget toggle should turn notarget OFF"
    );
    assert_eq!(
        toggle_noclip(&mut flags, CheatPolicy::Enabled, PlayerLifeState::Alive),
        Ok("noclip OFF\n"),
        "second noclip toggle should turn noclip OFF"
    );
    apply_noclip_to_player_state(&flags, &mut ps);
    assert_eq!(
        ps.pm_type, PM_NORMAL,
        "disabling noclip on a living player should restore PM_NORMAL"
    );
}

#[test]
fn cmd_kill_respects_spectators_dead_state_godmode_and_antispam() {
    let mut ps = alive_player_state();
    let mut flags = PlayerCheatFlags {
        entity_flags: FL_GODMODE,
        noclip: false,
    };

    assert_eq!(
        cmd_kill(Team::Spectator, &mut ps, &mut flags, None, 5_000),
        KillOutcome::IgnoredSpectator,
        "spectators must not be affected by kill"
    );
    assert!(
        flags.is_godmode() && ps.stats[STAT_HEALTH] == 100,
        "ignored spectator kill must not clear godmode or health"
    );

    assert_eq!(
        cmd_kill(Team::Free, &mut ps, &mut flags, Some(4_500), 5_000),
        KillOutcome::RateLimited {
            retry_after_ms: 500
        },
        "kill within 1000ms anti-spam window must be rate-limited"
    );

    assert_eq!(
        cmd_kill(
            Team::Free,
            &mut ps,
            &mut flags,
            Some(4_000),
            4_000 + KILL_ANTI_SPAM_MS
        ),
        KillOutcome::Killed {
            damage: KILL_SUICIDE_DAMAGE,
            means_of_death: MOD_SUICIDE,
            timestamp_ms: 5_000,
        },
        "kill at >= 1000ms after previous kill should succeed"
    );
    assert!(!flags.is_godmode(), "kill must strip FL_GODMODE");
    assert_eq!(
        ps.stats[STAT_HEALTH], KILL_SUICIDE_HEALTH,
        "kill must set health to -999"
    );
    assert_eq!(
        ps.pm_type, PM_DEAD,
        "kill must transition pm_type to PM_DEAD"
    );
    assert_ne!(ps.e_flags & EF_DEAD, 0, "kill must set EF_DEAD");

    assert_eq!(
        cmd_kill(Team::Free, &mut ps, &mut flags, None, 10_000),
        KillOutcome::IgnoredAlreadyDead,
        "kill on already-dead player must be ignored"
    );
}

#[test]
fn cmd_where_setviewpos_levelshot_and_stats() {
    assert_eq!(
        cmd_where([128.9, -64.7, 32.1]),
        "(128 -64 32)\n",
        "cmd_where should format truncated coordinates matching vtos"
    );

    let mut ps = alive_player_state();
    assert_eq!(
        cmd_setviewpos(&["100", "200", "50", "90"], &mut ps, CheatPolicy::Disabled),
        Err(CHEATS_NOT_ENABLED_MSG),
        "setviewpos must fail when cheats are disabled"
    );
    assert_eq!(
        cmd_setviewpos(&["100", "200"], &mut ps, CheatPolicy::Enabled),
        Err("usage: setviewpos x y z yaw\n"),
        "setviewpos with wrong arg count must return usage string"
    );
    assert_eq!(
        cmd_setviewpos(&["100", "NaN", "50", "90"], &mut ps, CheatPolicy::Enabled),
        Err("usage: setviewpos x y z yaw\n"),
        "setviewpos must reject non-finite coordinates"
    );

    let landed = match cmd_setviewpos(
        &["setviewpos", "100", "-200", "50", "90"],
        &mut ps,
        CheatPolicy::Enabled,
    ) {
        Ok(origin) => origin,
        Err(err) => panic!("setviewpos with valid args should succeed, got {err}"),
    };
    assert_vec3_near(
        landed,
        [100.0, -200.0, 51.0],
        1e-4,
        "setviewpos should teleport player to [x, y, z + 1.0]",
    );
    assert_vec3_near(
        ps.viewangles,
        [0.0, 90.0, 0.0],
        1e-4,
        "setviewpos should orient player yaw",
    );
    assert_ne!(
        ps.e_flags & EF_TELEPORT_BIT,
        0,
        "setviewpos should toggle EF_TELEPORT_BIT"
    );
    assert_ne!(
        ps.pm_flags & PMF_TIME_KNOCKBACK,
        0,
        "setviewpos should apply teleport knockback hold flag"
    );

    assert_eq!(
        cmd_levelshot(
            ClientLocality::Remote,
            CheatPolicy::Enabled,
            PlayerLifeState::Alive,
            GameType::Ffa
        ),
        Err("The levelshot command must be executed by a local client\n"),
        "remote client must be blocked from levelshot"
    );
    assert_eq!(
        cmd_levelshot(
            ClientLocality::Local,
            CheatPolicy::Enabled,
            PlayerLifeState::Alive,
            GameType::SinglePlayer
        ),
        Err("Must not be in singleplayer mode for levelshot\n"),
        "singleplayer must be blocked from levelshot"
    );
    assert_eq!(
        cmd_levelshot(
            ClientLocality::Local,
            CheatPolicy::Enabled,
            PlayerLifeState::Alive,
            GameType::Ffa
        ),
        Ok("clientLevelShot"),
        "local client in multiplayer with cheats enabled should trigger clientLevelShot"
    );

    assert_eq!(cmd_stats(5, 0), None, "zero total areas must return None");
    assert_eq!(
        cmd_stats(25, 100),
        Some("25% level coverage\n".to_owned()),
        "cmd_stats should format integer coverage percentage"
    );
}

// ---------------------------------------------------------------------------
// Section 3: Spectator Follow & Team Switching
// ---------------------------------------------------------------------------

#[test]
fn follow_cycle_wraps_forward_and_backward_skipping_self_disconnected_and_spectators() {
    let clients = vec![
        make_client(0, "Watcher", Team::Spectator, ConnState::Connected),
        make_client(1, "Alice", Team::Red, ConnState::Connected),
        make_client(2, "Ghost", Team::Blue, ConnState::Disconnected),
        make_client(3, "Spec2", Team::Spectator, ConnState::Connected),
        make_client(4, "Bob", Team::Blue, ConnState::Connected),
        make_client(5, "Carol", Team::Red, ConnState::Connected),
    ];

    // Forward from None starts at first valid player (slot 1).
    assert_eq!(
        follow_cycle(&clients, 0, None, FollowDir::Next),
        Some(1),
        "Next from None should pick first eligible player"
    );
    // Forward from 1 skips 2 (disconnected) and 3 (spectator) -> 4.
    assert_eq!(
        follow_cycle(&clients, 0, Some(1), FollowDir::Next),
        Some(4),
        "Next from 1 should skip disconnected and spectator slots"
    );
    // Forward from 4 -> 5.
    assert_eq!(
        follow_cycle(&clients, 0, Some(4), FollowDir::Next),
        Some(5),
        "Next from 4 should advance to 5"
    );
    // Forward from 5 wraps around past 0 (self/spec) -> 1.
    assert_eq!(
        follow_cycle(&clients, 0, Some(5), FollowDir::Next),
        Some(1),
        "Next from last eligible slot must wrap around to slot 1"
    );

    // Backward from None starts at last valid player (slot 5).
    assert_eq!(
        follow_cycle(&clients, 0, None, FollowDir::Prev),
        Some(5),
        "Prev from None should pick last eligible player"
    );
    // Backward from 1 wraps around past 0 -> 5.
    assert_eq!(
        follow_cycle(&clients, 0, Some(1), FollowDir::Prev),
        Some(5),
        "Prev from slot 1 must wrap around backwards to slot 5"
    );
    // Backward from 4 skips 3 (spec) and 2 (disconnected) -> 1.
    assert_eq!(
        follow_cycle(&clients, 0, Some(4), FollowDir::Prev),
        Some(1),
        "Prev from 4 should skip spectator and disconnected slots"
    );

    // Active player (slot 1) cycling must also skip self.
    assert_eq!(
        follow_cycle(&clients, 1, Some(5), FollowDir::Next),
        Some(4),
        "follow_cycle must skip self_num even when self is a non-spectator slot"
    );

    // Roster with only spectators/disconnected returns None.
    let no_targets = vec![
        make_client(0, "Watcher", Team::Spectator, ConnState::Connected),
        make_client(1, "Offline", Team::Red, ConnState::Disconnected),
    ];
    assert_eq!(
        follow_cycle(&no_targets, 0, None, FollowDir::Next),
        None,
        "follow_cycle must return None when no followable players exist"
    );
}

#[test]
fn resolve_follow_stop_following_and_client_lookup() {
    let clients = vec![
        make_client(0, "^2Sarge", Team::Red, ConnState::Connected),
        make_client(1, "Visor", Team::Spectator, ConnState::Connected),
        make_client(2, "^1Xaero", Team::Blue, ConnState::Connected),
    ];

    assert_eq!(
        client_number_from_string(&clients, "2", ClientLookupMode::NumAndName),
        Ok(2),
        "slot number lookup should resolve connected client"
    );
    assert_eq!(
        client_number_from_string(&clients, "xaero", ClientLookupMode::NameOnly),
        Ok(2),
        "cleaned case-insensitive name lookup should match ^1Xaero"
    );
    assert_eq!(
        resolve_follow(&clients, 1, Some("sarge"), SpectatorState::Free),
        FollowOutcome::Following(0),
        "follow by cleaned name should target slot 0"
    );
    assert_eq!(
        resolve_follow(&clients, 1, Some("1"), SpectatorState::Free),
        FollowOutcome::Unchanged,
        "cannot follow self"
    );
    assert_eq!(
        resolve_follow(&clients, 0, Some("visor"), SpectatorState::Not),
        FollowOutcome::Unchanged,
        "cannot follow a spectator"
    );
    assert_eq!(
        resolve_follow(&clients, 1, None, SpectatorState::Follow),
        FollowOutcome::StoppedFollowing,
        "bare follow while following stops following"
    );

    let mut ps = dead_player_state();
    ps.pm_flags = PMF_FOLLOW;
    ps.client_num = 2;
    stop_following(&mut ps, 1);
    assert_eq!(
        ps.persistant[PERS_TEAM], TEAM_SPECTATOR,
        "stop_following should set PERS_TEAM to TEAM_SPECTATOR"
    );
    assert_eq!(
        ps.pm_flags & PMF_FOLLOW,
        0,
        "stop_following should clear PMF_FOLLOW"
    );
    assert_eq!(
        ps.client_num, 1,
        "stop_following should restore client's own slot number"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 1,
        "stop_following should bump non-positive health to 1"
    );
}

#[test]
fn resolve_team_switch_ffa_and_query_helpers() {
    assert_eq!(
        resolve_team_switch(
            "free",
            Team::Spectator,
            GameType::Ffa,
            0,
            0,
            TeamBalancePolicy::Enforced
        ),
        TeamSwitchOutcome::Switched(Team::Free),
        "spectator joining FFA should switch to Team::Free"
    );
    assert_eq!(
        resolve_team_switch(
            "red",
            Team::Free,
            GameType::Ffa,
            0,
            0,
            TeamBalancePolicy::Unrestricted
        ),
        TeamSwitchOutcome::AlreadyOnTeam,
        "in FFA any non-spectator team arg maps to Free"
    );
    assert_eq!(
        resolve_team_switch(
            "s",
            Team::Free,
            GameType::Ffa,
            0,
            0,
            TeamBalancePolicy::Unrestricted
        ),
        TeamSwitchOutcome::Switched(Team::Spectator),
        "'s' should switch to Team::Spectator"
    );
    assert_eq!(
        cmd_team_query(Team::Red),
        "Red team\n",
        "Red team query text"
    );
    assert_eq!(
        check_team_switch_cooldown(10_000, 9_999),
        Err("May not switch teams more than once per 5 seconds.\n"),
        "switching before switchTeamTime expires must be denied"
    );
    assert_eq!(
        check_team_switch_cooldown(5_000 + TEAM_SWITCH_COOLDOWN_MS, 10_000),
        Ok(()),
        "switching once cooldown reaches now_ms must succeed"
    );
    assert_eq!(
        format_broadcast_team_change("^1Sarge", Team::Red, Team::Spectator),
        Some("cp \"^1Sarge^7 joined the red team.\n\"".to_owned()),
        "BroadcastTeamChange should format exact center-print command"
    );
    assert_eq!(
        format_broadcast_team_change("Visor", Team::Spectator, Team::Spectator),
        None,
        "spectator remaining spectator produces no broadcast"
    );
}

#[test]
fn resolve_team_switch_tdm_ctf_enforced_vs_unrestricted_balance() {
    assert_eq!(
        resolve_team_switch(
            "red",
            Team::Spectator,
            GameType::Team,
            2,
            1,
            TeamBalancePolicy::Enforced
        ),
        TeamSwitchOutcome::Switched(Team::Red),
        "spread of two (2v1 -> 3v1) is allowed by Q3A force balance"
    );
    assert_eq!(
        resolve_team_switch(
            "red",
            Team::Spectator,
            GameType::Team,
            3,
            1,
            TeamBalancePolicy::Enforced
        ),
        TeamSwitchOutcome::Denied("Red team has too many players.\n"),
        "joining Red on 3v1 must be denied under Enforced balance"
    );
    assert_eq!(
        resolve_team_switch(
            "blue",
            Team::Spectator,
            GameType::Ctf,
            1,
            3,
            TeamBalancePolicy::Enforced
        ),
        TeamSwitchOutcome::Denied("Blue team has too many players.\n"),
        "joining Blue on 1v3 must be denied under Enforced balance"
    );
    assert_eq!(
        resolve_team_switch(
            "red",
            Team::Blue,
            GameType::Ctf,
            2,
            1,
            TeamBalancePolicy::Enforced
        ),
        TeamSwitchOutcome::Denied("Red team has too many players.\n"),
        "sole Blue player switching to Red on 2v1 would create 3v0 spread and must be denied"
    );
    assert_eq!(
        resolve_team_switch(
            "blue",
            Team::Red,
            GameType::Ctf,
            3,
            1,
            TeamBalancePolicy::Enforced
        ),
        TeamSwitchOutcome::Switched(Team::Blue),
        "switching from larger Red team to smaller Blue team is always allowed"
    );
    assert_eq!(
        resolve_team_switch(
            "red",
            Team::Spectator,
            GameType::Ctf,
            5,
            0,
            TeamBalancePolicy::Unrestricted
        ),
        TeamSwitchOutcome::Switched(Team::Red),
        "Unrestricted balance policy must allow joining overpopulated team"
    );
    assert_eq!(
        resolve_team_switch(
            "auto",
            Team::Spectator,
            GameType::Team,
            4,
            2,
            TeamBalancePolicy::Enforced
        ),
        TeamSwitchOutcome::Switched(Team::Blue),
        "auto-pick should assign player to the smaller team"
    );
    assert_eq!(
        resolve_team_switch(
            "r",
            Team::Red,
            GameType::Team,
            4,
            1,
            TeamBalancePolicy::Enforced
        ),
        TeamSwitchOutcome::AlreadyOnTeam,
        "requesting current team returns AlreadyOnTeam"
    );
}

// ---------------------------------------------------------------------------
// Section 4: Voting, Chat Formatting & Game Commands
// ---------------------------------------------------------------------------

#[test]
fn validate_callvote_rejects_command_injection_and_unknown_commands() {
    assert_eq!(
        validate_callvote(
            "map",
            "q3dm17; quit",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Free
        ),
        CallVoteValidation::Rejected("Invalid vote string.\n"),
        "semicolon injection in vote argument must be rejected"
    );
    assert_eq!(
        validate_callvote_line(
            "map q3dm17; quit",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Free
        ),
        CallVoteValidation::Rejected("Invalid vote string.\n"),
        "semicolon injection in raw vote line must be rejected"
    );
    assert_eq!(
        validate_callvote(
            "fraglimit",
            "20\nquit",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Free
        ),
        CallVoteValidation::Rejected("Invalid vote string.\n"),
        "newline injection in vote argument must be rejected"
    );
    assert_eq!(
        validate_callvote(
            "map",
            "q3dm17\rquit",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Free
        ),
        CallVoteValidation::Rejected("Invalid vote string.\n"),
        "carriage-return injection must be rejected"
    );

    for unknown in ["quit", "exec", "rcon", "sv_cheats", ""] {
        assert_eq!(
            validate_callvote(
                unknown,
                "1",
                AllowVotePolicy::Enabled,
                VoteActivity::Idle,
                0,
                Team::Free
            ),
            CallVoteValidation::Rejected("Invalid vote string.\n"),
            "unknown vote command {unknown:?} must be rejected"
        );
    }
}

#[test]
fn validate_callvote_rejects_quota_policy_spectator_and_bad_gametype() {
    assert_eq!(
        validate_callvote(
            "map",
            "q3dm17",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            MAX_VOTE_COUNT,
            Team::Free
        ),
        CallVoteValidation::Rejected("You have called the maximum number of votes.\n"),
        "player at MAX_VOTE_COUNT (3) must be blocked from calling another vote"
    );
    assert_eq!(
        validate_callvote(
            "map",
            "q3dm17",
            AllowVotePolicy::Disabled,
            VoteActivity::Idle,
            0,
            Team::Free
        ),
        CallVoteValidation::Rejected("Voting not allowed here.\n"),
        "AllowVotePolicy::Disabled must reject callvote"
    );
    assert_eq!(
        validate_callvote(
            "map",
            "q3dm17",
            AllowVotePolicy::Enabled,
            VoteActivity::InProgress,
            0,
            Team::Free
        ),
        CallVoteValidation::Rejected("A vote is already in progress.\n"),
        "concurrent callvote must be rejected"
    );
    assert_eq!(
        validate_callvote(
            "map",
            "q3dm17",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Spectator
        ),
        CallVoteValidation::Rejected("Not allowed to call a vote as spectator.\n"),
        "spectators must be barred from calling votes"
    );
    assert_eq!(
        validate_callvote(
            "g_gametype",
            "2",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Free
        ),
        CallVoteValidation::Rejected("Invalid gametype.\n"),
        "GT_SINGLE_PLAYER (2) must be rejected for g_gametype votes"
    );
}

#[test]
fn validate_callvote_accepts_all_standard_q3a_vote_commands() {
    assert_eq!(
        ALLOWED_VOTE_COMMANDS.len(),
        10,
        "allowlist should contain all 10 supported Q3A vote commands"
    );

    assert_eq!(
        validate_callvote(
            "map",
            "q3dm17",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Free
        ),
        CallVoteValidation::Accepted {
            command: "map".to_owned(),
            vote_string: "map q3dm17".to_owned(),
            display_string: "map q3dm17".to_owned(),
        },
        "map q3dm17 should be accepted"
    );
    assert_eq!(
        validate_callvote(
            "fraglimit",
            "20",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            1,
            Team::Free
        ),
        CallVoteValidation::Accepted {
            command: "fraglimit".to_owned(),
            vote_string: "fraglimit \"20\"".to_owned(),
            display_string: "fraglimit 20".to_owned(),
        },
        "fraglimit 20 should be accepted"
    );
    assert_eq!(
        validate_callvote(
            "kick",
            "Sarge",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            2,
            Team::Red
        ),
        CallVoteValidation::Accepted {
            command: "kick".to_owned(),
            vote_string: "kick \"Sarge\"".to_owned(),
            display_string: "kick Sarge".to_owned(),
        },
        "kick Sarge should be accepted up to vote count 2"
    );
    assert_eq!(
        validate_callvote(
            "g_gametype",
            "4",
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Free
        ),
        CallVoteValidation::Accepted {
            command: "g_gametype".to_owned(),
            vote_string: "g_gametype 4".to_owned(),
            display_string: "g_gametype Capture the Flag".to_owned(),
        },
        "g_gametype 4 should format display string using GAME_TYPE_NAMES"
    );

    for (cmd, arg) in [
        ("map_restart", ""),
        ("nextmap", ""),
        ("clientkick", "2"),
        ("g_doWarmup", "1"),
        ("timelimit", "15"),
        ("capturelimit", "8"),
    ] {
        let outcome = validate_callvote(
            cmd,
            arg,
            AllowVotePolicy::Enabled,
            VoteActivity::Idle,
            0,
            Team::Free,
        );
        assert!(
            matches!(outcome, CallVoteValidation::Accepted { .. }),
            "standard vote command '{cmd} {arg}' should be accepted, got {outcome:?}"
        );
    }
}

#[test]
fn validate_callvote_with_clients_protects_host_and_preserves_nextmap() {
    let clients = vec![
        make_client(0, "Host", Team::Red, ConnState::Connected),
        make_client(1, "^3Sarge", Team::Blue, ConnState::Connected),
    ];
    let ctx = CallVoteContext {
        allow_vote: AllowVotePolicy::Enabled,
        activity: VoteActivity::Idle,
        caller_vote_count: 0,
        caller_team: Team::Red,
        clients: &clients,
        local_host_client: Some(0),
        nextmap_cvar: Some("vstr d2"),
    };
    assert_eq!(
        validate_callvote_with_clients("kick", "Host", &ctx),
        CallVoteValidation::Rejected("Cannot kick host player.\n"),
        "kicking the local host player must be rejected"
    );
    assert_eq!(
        validate_callvote_with_clients("kick", "Sarge", &ctx),
        CallVoteValidation::Accepted {
            command: "kick".to_owned(),
            vote_string: "clientkick 1".to_owned(),
            display_string: "kick ^3Sarge".to_owned(),
        },
        "client-aware kick resolves target to clientkick <slot>"
    );
    assert_eq!(
        validate_callvote_with_clients("map", "q3dm17", &ctx),
        CallVoteValidation::Accepted {
            command: "map".to_owned(),
            vote_string: "map q3dm17; set nextmap \"vstr d2\"".to_owned(),
            display_string: "map q3dm17; set nextmap \"vstr d2\"".to_owned(),
        },
        "map vote should preserve nextmap rotation when nextmap cvar is set"
    );
}

#[test]
fn vote_cast_and_team_vote_validation() {
    assert_eq!(parse_vote_ballot("yes"), VoteChoice::Yes, "'yes' votes Yes");
    assert_eq!(parse_vote_ballot("Y"), VoteChoice::Yes, "'Y' votes Yes");
    assert_eq!(parse_vote_ballot("1"), VoteChoice::Yes, "'1' votes Yes");
    assert_eq!(parse_vote_ballot("no"), VoteChoice::No, "'no' votes No");
    assert_eq!(parse_vote_ballot("0"), VoteChoice::No, "'0' votes No");

    assert_eq!(
        validate_vote_cast(VoteActivity::Idle, VotedStatus::NotVoted, Team::Free, "yes"),
        Err("No vote in progress.\n"),
        "voting with no active ballot must fail"
    );
    assert_eq!(
        validate_vote_cast(
            VoteActivity::InProgress,
            VotedStatus::AlreadyVoted,
            Team::Free,
            "yes"
        ),
        Err("Vote already cast.\n"),
        "double voting must fail"
    );
    assert_eq!(
        validate_vote_cast(
            VoteActivity::InProgress,
            VotedStatus::NotVoted,
            Team::Spectator,
            "yes"
        ),
        Err("Not allowed to vote as spectator.\n"),
        "spectators cannot cast ballots"
    );
    assert_eq!(
        validate_vote_cast(
            VoteActivity::InProgress,
            VotedStatus::NotVoted,
            Team::Red,
            "yes"
        ),
        Ok(VoteChoice::Yes),
        "eligible active player voting 'yes' should succeed"
    );

    let clients = vec![
        make_client(0, "RedOne", Team::Red, ConnState::Connected),
        make_client(1, "^1RedTwo", Team::Red, ConnState::Connected),
        make_client(2, "BlueOne", Team::Blue, ConnState::Connected),
    ];
    let team_ctx = TeamVoteContext {
        caller_client_num: 0,
        caller_team: Team::Red,
        caller_team_vote_count: 0,
        allow_vote: AllowVotePolicy::Enabled,
        team_vote_activity: VoteActivity::Idle,
        clients: &clients,
    };

    assert_eq!(
        validate_call_team_vote("leader", "redtwo", &team_ctx),
        TeamVoteValidation::Accepted {
            team: Team::Red,
            cs_offset: 0,
            target_client_num: 1,
            vote_string: "leader 1".to_owned(),
        },
        "callteamvote leader by teammate name should resolve teammate slot"
    );
    assert_eq!(
        validate_call_team_vote("leader", "", &team_ctx),
        TeamVoteValidation::Accepted {
            team: Team::Red,
            cs_offset: 0,
            target_client_num: 0,
            vote_string: "leader 0".to_owned(),
        },
        "empty callteamvote leader argument should nominate caller"
    );
    assert!(
        matches!(
            validate_call_team_vote("leader", "BlueOne", &team_ctx),
            TeamVoteValidation::Rejected(_)
        ),
        "cannot nominate opposing team player as team leader"
    );
    assert_eq!(
        validate_team_vote_cast(
            VoteActivity::InProgress,
            VotedStatus::NotVoted,
            Team::Blue,
            "no"
        ),
        Ok(VoteChoice::No),
        "Blue team player should be able to cast team vote"
    );
}

#[test]
fn format_chat_command_handles_all_team_downgrade_and_sanitization() {
    let all_chat = format_chat_command(
        ChatScope::All,
        "^1Sarge\"",
        "gg\n\"nice\" shot!",
        GameType::Ffa,
        None,
    );
    assert_eq!(all_chat.scope, ChatScope::All, "global scope preserved");
    assert_eq!(
        all_chat.sender_name, "^1Sarge",
        "quote stripped from sender name"
    );
    assert_eq!(
        all_chat.text, "ggnice shot!",
        "newline and quotes stripped from chat text"
    );
    assert_eq!(
        all_chat.wire_command, "chat \"^1Sarge^7\x19: ^2ggnice shot!\"",
        "SAY_ALL wire format should use chat command and green ^2 color"
    );

    let team_chat = format_chat_command(
        ChatScope::Team,
        "Ranger",
        "incoming low",
        GameType::Ctf,
        Some("Red Base"),
    );
    assert_eq!(team_chat.scope, ChatScope::Team, "team scope kept in CTF");
    assert_eq!(
        team_chat.wire_command, "tchat \"\x19(Ranger^7\x19) (Red Base)\x19: ^5incoming low\"",
        "SAY_TEAM wire format should use tchat, location, and cyan ^5 color"
    );

    let downgraded = format_chat_command(
        ChatScope::Team,
        "Ranger",
        "hello",
        GameType::Ffa,
        Some("Ignored"),
    );
    assert_eq!(
        downgraded.scope,
        ChatScope::All,
        "SAY_TEAM in FFA must downgrade to SAY_ALL"
    );
    assert!(
        downgraded.wire_command.starts_with("chat "),
        "downgraded FFA team chat must use 'chat' wire verb"
    );
}

#[test]
fn chat_recipients_tell_and_game_commands() {
    let clients = vec![
        make_client(0, "DuelistA", Team::Free, ConnState::Connected),
        make_client(1, "DuelistB", Team::Free, ConnState::Connected),
        make_client(2, "SpecA", Team::Spectator, ConnState::Connected),
        make_client(3, "Offline", Team::Free, ConnState::Disconnected),
    ];
    assert_eq!(
        chat_recipients(
            2,
            Team::Spectator,
            ChatScope::All,
            GameType::Tournament,
            &clients
        ),
        vec![2],
        "in Tournament mode, spectators cannot send chat to active duelists"
    );
    assert_eq!(
        chat_recipients(0, Team::Free, ChatScope::Tell(1), GameType::Ffa, &clients),
        vec![1, 0],
        "tell delivers to target and echoes to sender"
    );

    let tell_chat = match cmd_tell(
        &["tell", "1", "watch", "rail"],
        &clients,
        "DuelistA",
        GameType::Ffa,
        None,
    ) {
        Ok(chat) => chat,
        Err(err) => panic!("cmd_tell should succeed, got {err}"),
    };
    assert_eq!(
        tell_chat.scope,
        ChatScope::Tell(1),
        "tell should resolve target slot 1"
    );
    assert_eq!(
        tell_chat.wire_command, "chat \"\x19[DuelistA^7\x19]\x19: ^6watch rail\"",
        "SAY_TELL wire format should use brackets and magenta ^6 color"
    );
    assert_eq!(
        cmd_tell(&["tell", "1"], &clients, "DuelistA", GameType::Ffa, None),
        Err("Usage: tell <player id> <message>\n".to_owned()),
        "tell with missing message must return usage error"
    );

    let gc_chat = match cmd_game_command(
        &["gc", "DuelistB", "3"],
        &clients,
        "DuelistA",
        GameType::Team,
    ) {
        Ok(chat) => chat,
        Err(err) => panic!("valid gc order 3 should succeed, got {err}"),
    };
    assert_eq!(
        gc_chat.text, GC_ORDERS[3],
        "gc order 3 must expand to 'cover me'"
    );
    assert_eq!(
        cmd_game_command(
            &["gc", "DuelistB", "9"],
            &clients,
            "DuelistA",
            GameType::Team
        ),
        Err("Bad order: 9\n".to_owned()),
        "out-of-range gc order must fail with Bad order message"
    );
}
