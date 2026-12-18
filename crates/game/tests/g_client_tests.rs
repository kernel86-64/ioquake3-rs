//! Unit and real-asset integration tests for `g_client`.

use std::path::Path;

use ioq3_game::bg_public::{
    CS_PLAYERS, EF_DEAD, EF_TELEPORT_BIT, EF_VOTED, PERS_SCORE, PERS_SPAWN_COUNT, PERS_TEAM,
    PM_NORMAL, PM_SPECTATOR, PMF_RESPAWNED, PMF_TIME_KNOCKBACK, PW_QUAD, STAT_ARMOR, STAT_HEALTH,
    STAT_MAX_HEALTH, STAT_WEAPONS, WEAPON_READY, WP_GAUNTLET, WP_GRAPPLING_HOOK, WP_MACHINEGUN,
    WP_NONE,
};
use ioq3_game::g_client::{
    ClientUserInfo, DEFAULT_COLOR1, DEFAULT_COLOR2, DEFAULT_GRAVITY_INT, DEFAULT_HANDICAP,
    DEFAULT_MODEL, DEFAULT_PLAYER_NAME, DEFAULT_PLAYER_SPEED, DEFAULT_VIEWHEIGHT_INT, GT_CTF,
    GT_FFA, GT_TEAM, GT_TOURNAMENT, LEGS_IDLE, MACHINEGUN_AMMO_FFA, MACHINEGUN_AMMO_TEAM,
    PLAYER_MAXS, PLAYER_MINS, SPAWN_Z_OFFSET, SPAWNFLAG_INITIAL, SpawnPoint, TEAM_BLUE, TEAM_FREE,
    TEAM_RED, TEAM_SPECTATOR, TORSO_STAND, angle_to_short, build_player_configstring,
    clean_client_name, client_respawn, client_spawn, collect_spawn_points, is_valid_userinfo,
    parse_client_userinfo, pick_team, player_configstring_index, select_initial_spawn_point,
    select_nearest_deathmatch_spawn_point, select_random_furthest_spawn_point, select_spawn_point,
    select_spectator_spawn_point, set_client_view_angle, spot_would_telefrag,
};
use ioq3_game::g_spawn::spawn_map_entities;
use ioq3_game::g_utils::GEntity;
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::entity_state::ENTITYNUM_NONE;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{vector_length, vector_subtract};
use ioq3_qcommon::q_shared::info_value_for_key;

fn dm_spot(origin: [f32; 3], yaw: f32, spawnflags: i32) -> SpawnPoint {
    SpawnPoint {
        origin,
        angles: [0.0, yaw, 0.0],
        spawnflags,
        classname: "info_player_deathmatch".to_owned(),
    }
}

fn info_key(cs: &str, key: &str) -> String {
    let bytes = info_value_for_key(cs.as_bytes(), key.as_bytes())
        .unwrap_or_else(|e| panic!("valid info lookup for {key}: {e}"));
    String::from_utf8(bytes).unwrap_or_else(|e| panic!("utf-8 configstring value for {key}: {e}"))
}

#[test]
fn constants_match_quake3_values() {
    assert_eq!(PLAYER_MINS, [-15.0, -15.0, -24.0], "player mins");
    assert_eq!(PLAYER_MAXS, [15.0, 15.0, 32.0], "player maxs");
    assert_eq!(TEAM_FREE, 0, "TEAM_FREE");
    assert_eq!(TEAM_RED, 1, "TEAM_RED");
    assert_eq!(TEAM_BLUE, 2, "TEAM_BLUE");
    assert_eq!(TEAM_SPECTATOR, 3, "TEAM_SPECTATOR");
    assert_eq!(GT_FFA, 0, "GT_FFA");
    assert_eq!(GT_TOURNAMENT, 1, "GT_TOURNAMENT");
    assert_eq!(GT_TEAM, 3, "GT_TEAM");
    assert_eq!(GT_CTF, 4, "GT_CTF");
}

#[test]
fn spot_would_telefrag_checks_player_aabb_overlap() {
    let spot = [100.0, 200.0, 24.0];

    assert!(
        !spot_would_telefrag(spot, &[]),
        "empty occupied list cannot telefrag"
    );
    assert!(
        spot_would_telefrag(spot, &[spot]),
        "identical origin telefrags"
    );
    // Player half-width is 15 -> combined X/Y extent is 30 units.
    assert!(
        spot_would_telefrag(spot, &[[129.0, 200.0, 24.0]]),
        "29 units on X overlaps player AABB"
    );
    assert!(
        spot_would_telefrag(spot, &[[130.0, 200.0, 24.0]]),
        "exact touching boundary (30 units on X) counts as intersection"
    );
    assert!(
        !spot_would_telefrag(spot, &[[131.0, 200.0, 24.0]]),
        "31 units on X is clear"
    );
    assert!(
        !spot_would_telefrag(spot, &[[100.0, 231.0, 24.0]]),
        "31 units on Y is clear"
    );
    // Player Z span is [-24, 32] (height 56) -> combined Z threshold is 56 units.
    assert!(
        spot_would_telefrag(spot, &[[100.0, 200.0, 24.0 + 55.0]]),
        "55 units vertically still overlaps"
    );
    assert!(
        !spot_would_telefrag(spot, &[[100.0, 200.0, 24.0 + 57.0]]),
        "57 units vertically is clear"
    );
    assert!(
        spot_would_telefrag(spot, &[[500.0, 500.0, 0.0], [110.0, 205.0, 33.0]]),
        "second player overlapping triggers telefrag"
    );
}

#[test]
fn collect_spawn_points_extracts_active_spawns_and_aims_intermission() {
    let mut entities = vec![
        GEntity {
            inuse: true,
            classname: "worldspawn".to_owned(),
            ..GEntity::default()
        },
        GEntity {
            inuse: false,
            classname: "info_player_deathmatch".to_owned(),
            origin: [999.0, 999.0, 0.0],
            ..GEntity::default()
        },
        GEntity {
            inuse: true,
            classname: "info_player_deathmatch".to_owned(),
            origin: [64.0, 128.0, 24.0],
            angles: [0.0, 90.0, 0.0],
            spawnflags: SPAWNFLAG_INITIAL,
            ..GEntity::default()
        },
        GEntity {
            inuse: true,
            classname: "info_player_intermission".to_owned(),
            origin: [0.0, 0.0, 64.0],
            target: "cam_target".to_owned(),
            ..GEntity::default()
        },
        GEntity {
            inuse: true,
            classname: "target_position".to_owned(),
            targetname: "cam_target".to_owned(),
            origin: [0.0, 100.0, 64.0],
            ..GEntity::default()
        },
    ];

    let spots = collect_spawn_points(&entities);
    assert_eq!(spots.len(), 2, "collects only active spawn entities");
    assert!(spots[0].is_deathmatch(), "first spot is deathmatch");
    assert!(spots[0].is_initial(), "preserves initial spawnflag");
    assert_eq!(spots[0].origin, [64.0, 128.0, 24.0], "preserves dm origin");
    assert_eq!(spots[0].angles, [0.0, 90.0, 0.0], "preserves dm angles");

    assert!(spots[1].is_intermission(), "second spot is intermission");
    assert!(
        (spots[1].angles[1] - 90.0).abs() < 1e-3,
        "intermission aims +Y (yaw 90), got {}",
        spots[1].angles[1]
    );

    // Verify spectator selector uses intermission without +9 Z offset.
    let mut seed = 1;
    let spec = select_spectator_spawn_point(&spots, &mut seed).expect("intermission found");
    assert_eq!(
        spec.origin,
        [0.0, 0.0, 64.0],
        "spectator spawn does not shift +9 Z"
    );

    // Without an intermission entity, spectator falls back to a deathmatch spawn.
    entities.remove(3);
    let dm_only = collect_spawn_points(&entities);
    let spec_fallback =
        select_spectator_spawn_point(&dm_only, &mut seed).expect("fallback to dm spawn");
    assert_eq!(
        spec_fallback.origin,
        [64.0, 128.0, 24.0 + SPAWN_Z_OFFSET],
        "fallback applies +9 Z shift"
    );
}

#[test]
fn select_nearest_furthest_and_spawn_point_maximize_distance() {
    let spots = vec![
        dm_spot([0.0, 0.0, 24.0], 0.0, 0),
        dm_spot([100.0, 0.0, 24.0], 45.0, 0),
        dm_spot([400.0, 0.0, 24.0], 90.0, 0),
        dm_spot([900.0, 0.0, 24.0], 180.0, 0),
        dm_spot([1200.0, 0.0, 24.0], 270.0, 0),
    ];

    let nearest =
        select_nearest_deathmatch_spawn_point(&spots, [95.0, 0.0, 24.0]).expect("nearest spot");
    assert_eq!(nearest.origin, [100.0, 0.0, 24.0], "nearest spot is x=100");

    // Occupied player at x=0 telefrags spot[0]; remaining 4 spots have distances
    // [1200, 900, 400, 100]. Top 50% (2 spots) are x=1200 and x=900 only!
    let occupied = [[0.0, 0.0, 24.0]];
    let mut saw_900 = false;
    let mut saw_1200 = false;
    for initial_seed in 1..40 {
        let mut seed = initial_seed * 997;
        let chosen = select_random_furthest_spawn_point(&spots, &occupied, &mut seed)
            .expect("furthest spot selected");
        assert!(
            (chosen.origin[2] - (24.0 + SPAWN_Z_OFFSET)).abs() < 1e-5,
            "spawn point shifted +9 Z"
        );
        assert!(
            (chosen.origin[0] - 900.0).abs() < 1e-5 || (chosen.origin[0] - 1200.0).abs() < 1e-5,
            "must select from top 50% furthest spots (900 or 1200), got {}",
            chosen.origin[0]
        );
        if (chosen.origin[0] - 900.0).abs() < 1e-5 {
            saw_900 = true;
        }
        if (chosen.origin[0] - 1200.0).abs() < 1e-5 {
            saw_1200 = true;
        }
    }
    assert!(
        saw_900 && saw_1200,
        "deterministic seed sweeps both top-50% candidates"
    );

    // Same seed produces identical deterministic choice.
    let mut s1 = 42;
    let mut s2 = 42;
    assert_eq!(
        select_random_furthest_spawn_point(&spots, &occupied, &mut s1),
        select_random_furthest_spawn_point(&spots, &occupied, &mut s2),
        "identical seed yields identical spawn point"
    );

    // With two occupied players at x=0 and x=1200, the middle spot (x=400) has
    // closest-player distance 400, beating x=900 (dist 300) and x=100 (dist 100).
    // With 3 non-telefragging spots, numSpots / 2 == 1 -> always picks #1 (x=400).
    let two_players = [[0.0, 0.0, 24.0], [1200.0, 0.0, 24.0]];
    let mut seed = 7;
    let mid = select_random_furthest_spawn_point(&spots, &two_players, &mut seed)
        .expect("maximally separated spot");
    assert_eq!(
        mid.origin,
        [400.0, 0.0, 24.0 + SPAWN_Z_OFFSET],
        "picks spot maximally far from closest occupied player"
    );

    // select_spawn_point avoids avoid_point when no other players are occupied.
    let mut seed = 13;
    let avoid_far_right = select_spawn_point(&spots, [1200.0, 0.0, 24.0], &[], &mut seed)
        .expect("avoids far-right death point");
    assert!(
        avoid_far_right.origin[0] <= 100.0,
        "avoids avoid_point=1200 by picking from top-50% furthest (0 or 100), got {}",
        avoid_far_right.origin[0]
    );

    // When all spots would telefrag, gracefully falls back to the first dm spot.
    let all_occupied: Vec<[f32; 3]> = spots.iter().map(|s| s.origin).collect();
    let fallback = select_spawn_point(&spots, [0.0, 0.0, 0.0], &all_occupied, &mut seed)
        .expect("falls back when all spots telefrag");
    assert_eq!(
        fallback.origin,
        [0.0, 0.0, 24.0 + SPAWN_Z_OFFSET],
        "fallback uses first dm spot with +9 Z"
    );

    // Empty spawn list drops cleanly to None.
    assert_eq!(
        select_spawn_point(&[], [0.0, 0.0, 0.0], &[], &mut seed),
        None,
        "no spawn points returns None"
    );
}

#[test]
fn select_initial_spawn_point_respects_initial_flag_and_telefrag_fallback() {
    let spots = vec![
        dm_spot([0.0, 0.0, 24.0], 0.0, 0),
        dm_spot([300.0, 0.0, 24.0], 135.0, SPAWNFLAG_INITIAL),
        dm_spot([1000.0, 0.0, 24.0], 270.0, 0),
    ];

    let mut seed = 5;
    let initial = select_initial_spawn_point(&spots, &[], &mut seed).expect("initial spot chosen");
    assert_eq!(
        initial.origin,
        [300.0, 0.0, 24.0 + SPAWN_Z_OFFSET],
        "prefers initial spawnflags & 1 with +9 Z"
    );
    assert_eq!(initial.angles, [0.0, 135.0, 0.0], "preserves initial yaw");

    // If the initial spot is occupied, fall back to furthest non-telefragging spot.
    let occupied = [[300.0, 0.0, 24.0 + SPAWN_Z_OFFSET]];
    let fallback =
        select_initial_spawn_point(&spots, &occupied, &mut seed).expect("fallback from occupied");
    assert_eq!(
        fallback.origin,
        [1000.0, 0.0, 24.0 + SPAWN_Z_OFFSET],
        "falls back to furthest unoccupied spot (1000 beats 0)"
    );
}

#[test]
fn parse_client_userinfo_defaults_handicap_clamping_and_name_cleaning() {
    // Empty userinfo gets full Q3 defaults.
    let empty = parse_client_userinfo("", GT_FFA);
    assert_eq!(
        empty,
        ClientUserInfo {
            name: DEFAULT_PLAYER_NAME.to_owned(),
            model: DEFAULT_MODEL.to_owned(),
            head_model: DEFAULT_MODEL.to_owned(),
            handicap: DEFAULT_HANDICAP,
            color1: DEFAULT_COLOR1.to_owned(),
            color2: DEFAULT_COLOR2.to_owned(),
            team_task: 0,
            team_leader: false,
            is_bot: false,
        },
        "empty userinfo falls back to Q3 defaults"
    );

    // Rich FFA userinfo parsing.
    let ffa = parse_client_userinfo(
        "\\name\\  ^1Visor^0Shadow   \\model\\visor/red\\headmodel\\keel\\handicap\\75\\color1\\2\\color2\\6\\teamtask\\1\\tl\\1",
        GT_FFA,
    );
    assert_eq!(
        ffa.name, "^1VisorShadow   ",
        "leading spaces stripped, ^0 black code removed, <= 3 spaces kept"
    );
    assert_eq!(ffa.model, "visor/red", "model parsed");
    assert_eq!(ffa.head_model, "keel", "headmodel parsed");
    assert_eq!(ffa.handicap, 75, "valid handicap preserved");
    assert_eq!(ffa.color1, "2", "color1 parsed");
    assert_eq!(ffa.color2, "6", "color2 parsed");
    assert_eq!(ffa.team_task, 1, "teamtask parsed");
    assert!(ffa.team_leader, "team_leader parsed");
    assert!(!ffa.is_bot, "human client is_bot is false");

    // Team gametype prefers team_model / team_headmodel.
    let team_info = parse_client_userinfo(
        "\\name\\Ranger\\model\\sarge\\team_model\\james/blue\\team_headmodel\\*james\\skill\\4.00",
        GT_TEAM,
    );
    assert_eq!(team_info.model, "james/blue", "GT_TEAM uses team_model");
    assert_eq!(
        team_info.head_model, "*james",
        "GT_TEAM uses team_headmodel"
    );
    assert!(team_info.is_bot, "skill key marks client as bot");

    // Handicap clamping/validation: 1..=100 preserved, out-of-range defaults to 100.
    assert_eq!(
        parse_client_userinfo("\\handicap\\1", GT_FFA).handicap,
        1,
        "handicap lower bound 1 allowed"
    );
    assert_eq!(
        parse_client_userinfo("\\handicap\\100", GT_FFA).handicap,
        100,
        "handicap upper bound 100 allowed"
    );
    assert_eq!(
        parse_client_userinfo("\\handicap\\0", GT_FFA).handicap,
        100,
        "handicap 0 defaults to 100"
    );
    assert_eq!(
        parse_client_userinfo("\\handicap\\-50", GT_FFA).handicap,
        100,
        "negative handicap defaults to 100"
    );
    assert_eq!(
        parse_client_userinfo("\\handicap\\250", GT_FFA).handicap,
        100,
        "handicap > 100 defaults to 100"
    );

    // Name cleaning edge cases.
    assert_eq!(
        clean_client_name("^1^2"),
        DEFAULT_PLAYER_NAME,
        "color-only name falls back to UnnamedPlayer"
    );
    assert_eq!(
        clean_client_name("a     b"),
        "a   b",
        "collapses > 3 consecutive spaces to 3"
    );
    assert_eq!(
        clean_client_name("0123456789012345678901234567890123456789").len(),
        35,
        "truncates netname to MAX_NETNAME - 1 (35)"
    );

    // Malformed userinfo (semicolon or quote) fails validation and yields badinfo.
    assert!(
        !is_valid_userinfo("\\name\\evil;quit"),
        "semicolon invalidates userinfo"
    );
    let bad = parse_client_userinfo("\\name\\evil;quit\\handicap\\50", GT_FFA);
    assert_eq!(
        bad.name, "badinfo",
        "invalid userinfo falls back to badinfo"
    );
    assert_eq!(bad.handicap, 100, "invalid userinfo resets handicap");
}

#[test]
fn build_player_configstring_matches_cs_players_format() {
    assert_eq!(
        player_configstring_index(3),
        CS_PLAYERS + 3,
        "configstring slot is CS_PLAYERS + client_num"
    );

    let human = parse_client_userinfo(
        "\\name\\Anarki\\model\\anarki\\headmodel\\anarki/red\\handicap\\90\\color1\\1\\color2\\3\\teamtask\\2",
        GT_FFA,
    );
    let cs = build_player_configstring(&human, TEAM_RED, 5, 2);
    assert!(
        cs.starts_with("n\\Anarki\\t\\1\\model\\anarki\\hmodel\\anarki/red\\"),
        "configstring matches Q3 n\\..\\t\\..\\model\\.. layout: {cs}"
    );
    assert_eq!(info_key(&cs, "n"), "Anarki", "name key");
    assert_eq!(info_key(&cs, "t"), "1", "team key");
    assert_eq!(info_key(&cs, "model"), "anarki", "model key");
    assert_eq!(info_key(&cs, "hmodel"), "anarki/red", "hmodel key");
    assert_eq!(info_key(&cs, "c1"), "1", "c1 key");
    assert_eq!(info_key(&cs, "c2"), "3", "c2 key");
    assert_eq!(info_key(&cs, "hc"), "90", "hc key");
    assert_eq!(info_key(&cs, "w"), "5", "wins key");
    assert_eq!(info_key(&cs, "l"), "2", "losses key");
    assert_eq!(info_key(&cs, "tt"), "2", "team task key");
    assert_eq!(info_key(&cs, "tl"), "0", "team leader key");
    assert_eq!(info_key(&cs, "skill"), "", "human omits bot skill");

    let mut bot = human;
    bot.is_bot = true;
    bot.team_leader = true;
    let bot_cs = build_player_configstring(&bot, TEAM_BLUE, 1, 0);
    assert_eq!(info_key(&bot_cs, "skill"), "1", "bot emits skill key");
    assert_eq!(info_key(&bot_cs, "tl"), "1", "team leader flag set");
}

#[test]
fn client_spawn_initializes_q3_player_state() {
    let default_info = ClientUserInfo::default();
    let spot = dm_spot([128.0, -64.0, 33.0], 90.0, 0);

    // FFA spawn: 125 health, Gauntlet + Machinegun, 100 MG ammo.
    let ps_ffa = client_spawn(2, &default_info, TEAM_FREE, GT_FFA, &spot, 5000);
    assert_eq!(ps_ffa.client_num, 2, "client_num set");
    assert_eq!(ps_ffa.command_time, 5000, "command_time set");
    assert_eq!(ps_ffa.pm_type, PM_NORMAL, "active player uses PM_NORMAL");
    assert_eq!(
        ps_ffa.pm_flags,
        PMF_RESPAWNED | PMF_TIME_KNOCKBACK,
        "respawn pm_flags set"
    );
    assert_eq!(ps_ffa.pm_time, 100, "respawn knockback timer = 100ms");
    assert_eq!(ps_ffa.origin, spot.origin, "origin copied from spot");
    assert_eq!(ps_ffa.gravity, DEFAULT_GRAVITY_INT, "gravity = 800");
    assert_eq!(ps_ffa.speed, DEFAULT_PLAYER_SPEED, "speed = 320");
    assert_eq!(ps_ffa.viewheight, DEFAULT_VIEWHEIGHT_INT, "viewheight = 26");
    assert_eq!(
        ps_ffa.ground_entity_num, ENTITYNUM_NONE,
        "starts ungrounded"
    );
    assert_eq!(ps_ffa.torso_anim, TORSO_STAND, "torso anim = TORSO_STAND");
    assert_eq!(ps_ffa.legs_anim, LEGS_IDLE, "legs anim = LEGS_IDLE");
    assert_eq!(ps_ffa.stats[STAT_MAX_HEALTH], 100, "max health = 100");
    assert_eq!(ps_ffa.stats[STAT_HEALTH], 125, "spawn health = 125");
    assert_eq!(
        ps_ffa.stats[STAT_WEAPONS],
        (1 << WP_GAUNTLET) | (1 << WP_MACHINEGUN),
        "grants gauntlet + machinegun"
    );
    assert_eq!(
        ps_ffa.ammo[WP_MACHINEGUN], MACHINEGUN_AMMO_FFA,
        "FFA starting MG ammo = 100"
    );
    assert_eq!(ps_ffa.ammo[WP_GAUNTLET], -1, "gauntlet infinite ammo");
    assert_eq!(ps_ffa.ammo[WP_GRAPPLING_HOOK], -1, "grapple infinite ammo");
    assert_eq!(
        ps_ffa.weapon,
        i32::try_from(WP_MACHINEGUN).expect("weapon fits i32"),
        "machinegun selected"
    );
    assert_eq!(ps_ffa.weaponstate, WEAPON_READY, "weapon ready");
    assert_eq!(ps_ffa.viewangles, [0.0, 90.0, 0.0], "viewangles from spot");
    assert_eq!(
        ps_ffa.delta_angles,
        [0, angle_to_short(90.0), 0],
        "delta_angles encoded with ANGLE2SHORT"
    );
    assert_eq!(ps_ffa.delta_angles[1], 16384, "90 degrees = 16384 short");
    assert_eq!(
        ps_ffa.e_flags, EF_TELEPORT_BIT,
        "EF_TELEPORT_BIT toggled on"
    );
    assert_eq!(ps_ffa.persistant[PERS_SPAWN_COUNT], 1, "spawn count = 1");
    assert_eq!(ps_ffa.persistant[PERS_TEAM], TEAM_FREE, "persistant team");

    // Team DM spawn: 50 starting MG ammo + custom handicap (60 -> 85 health).
    let team_info = ClientUserInfo {
        handicap: 60,
        ..ClientUserInfo::default()
    };
    let ps_team = client_spawn(3, &team_info, TEAM_RED, GT_TEAM, &spot, 6000);
    assert_eq!(
        ps_team.ammo[WP_MACHINEGUN], MACHINEGUN_AMMO_TEAM,
        "Team DM starting MG ammo = 50"
    );
    assert_eq!(ps_team.stats[STAT_MAX_HEALTH], 60, "custom max health");
    assert_eq!(
        ps_team.stats[STAT_HEALTH], 85,
        "custom spawn health = handicap + 25"
    );
    assert_eq!(ps_team.persistant[PERS_TEAM], TEAM_RED, "red team stored");

    // Spectator spawn: PM_SPECTATOR and WP_NONE.
    let ps_spec = client_spawn(4, &default_info, TEAM_SPECTATOR, GT_FFA, &spot, 7000);
    assert_eq!(ps_spec.pm_type, PM_SPECTATOR, "spectator pm_type");
    assert_eq!(
        ps_spec.weapon,
        i32::try_from(WP_NONE).expect("WP_NONE fits"),
        "spectator has no active weapon"
    );
}

#[test]
fn client_respawn_toggles_teleport_preserves_persistant_and_balances_teams() {
    let default_info = ClientUserInfo::default();
    let spot = dm_spot([128.0, -64.0, 33.0], 90.0, 0);
    let mut dead_ps = client_spawn(2, &default_info, TEAM_FREE, GT_FFA, &spot, 5000);
    dead_ps.e_flags |= EF_DEAD | EF_VOTED;
    dead_ps.persistant[PERS_SCORE] = 17;
    dead_ps.stats[STAT_HEALTH] = -10;
    dead_ps.stats[STAT_ARMOR] = 50;
    dead_ps.powerups[PW_QUAD] = 9000;
    dead_ps.ping = 42;
    dead_ps.event_sequence = 9;

    let respawn_spot = dm_spot([-256.0, 512.0, 41.0], 180.0, 0);
    let ps_respawn = client_respawn(
        &dead_ps,
        2,
        &default_info,
        TEAM_FREE,
        GT_FFA,
        &respawn_spot,
        9000,
    );
    assert_eq!(
        ps_respawn.e_flags & EF_TELEPORT_BIT,
        0,
        "EF_TELEPORT_BIT toggled back to 0 on respawn"
    );
    assert_ne!(
        ps_respawn.e_flags & EF_VOTED,
        0,
        "EF_VOTED preserved across respawn"
    );
    assert_eq!(
        ps_respawn.e_flags & EF_DEAD,
        0,
        "EF_DEAD cleared on respawn"
    );
    assert_eq!(ps_respawn.persistant[PERS_SCORE], 17, "score preserved");
    assert_eq!(
        ps_respawn.persistant[PERS_SPAWN_COUNT], 2,
        "spawn count incremented to 2"
    );
    assert_eq!(ps_respawn.ping, 42, "ping preserved");
    assert_eq!(ps_respawn.event_sequence, 9, "event_sequence preserved");
    assert_eq!(ps_respawn.stats[STAT_HEALTH], 125, "health restored to 125");
    assert_eq!(ps_respawn.stats[STAT_ARMOR], 0, "armor reset");
    assert_eq!(ps_respawn.powerups[PW_QUAD], 0, "powerups cleared");
    assert_eq!(ps_respawn.delta_angles[1], 32768, "180 deg = 32768 short");

    // SetClientViewAngle with non-zero usercmd angles.
    let mut ps_view = ps_respawn;
    set_client_view_angle(&mut ps_view, [100, 1000, 0], [0.0, 90.0, 0.0]);
    assert_eq!(
        ps_view.delta_angles,
        [-100, 16384 - 1000, 0],
        "delta_angles subtracts cmd.angles"
    );
    assert_eq!(ps_view.viewangles, [0.0, 90.0, 0.0], "viewangles updated");

    // PickTeam balances player count first, then score, then blue.
    assert_eq!(pick_team(1, 2, 10, 0), TEAM_RED, "fewer red picks red");
    assert_eq!(pick_team(3, 1, 0, 10), TEAM_BLUE, "fewer blue picks blue");
    assert_eq!(
        pick_team(2, 2, 3, 5),
        TEAM_RED,
        "equal counts, lower red score picks red"
    );
    assert_eq!(
        pick_team(2, 2, 5, 5),
        TEAM_BLUE,
        "equal counts and scores defaults to blue"
    );
}

fn verify_real_map_spawns(map_name: &str, bytes: &[u8]) {
    let cm = ClipMap::load(bytes).unwrap_or_else(|e| panic!("parse {map_name}.bsp: {e}"));
    let entities = spawn_map_entities(&cm.entity_string);
    let spots = collect_spawn_points(&entities);

    let dm_count = spots.iter().filter(|s| s.is_deathmatch()).count();
    assert!(
        dm_count >= 4,
        "{map_name} should have at least 4 deathmatch spawns, found {dm_count}"
    );

    let mut seed = 1337;
    let spec_spot = select_spectator_spawn_point(&spots, &mut seed)
        .unwrap_or_else(|| panic!("{map_name} should yield a spectator spawn"));
    assert!(
        spec_spot.origin.iter().all(|v| v.is_finite())
            && spec_spot.angles.iter().all(|v| v.is_finite()),
        "{map_name} spectator spawn has finite origin and angles"
    );

    // Spawn one client per deathmatch spawn point and verify zero telefrags.
    let mut occupied_origins: Vec<[f32; 3]> = Vec::with_capacity(dm_count);
    let mut spawned_states = Vec::with_capacity(dm_count);
    for idx in 0..dm_count {
        let client_num = i32::try_from(idx).unwrap_or_else(|e| panic!("client index fits: {e}"));
        let userinfo = parse_client_userinfo(
            &format!("\\name\\Player{client_num}\\model\\sarge\\handicap\\100"),
            GT_FFA,
        );
        let spot = if idx == 0 {
            select_initial_spawn_point(&spots, &occupied_origins, &mut seed)
        } else {
            select_random_furthest_spawn_point(&spots, &occupied_origins, &mut seed)
        }
        .unwrap_or_else(|| panic!("{map_name} spawn for client {client_num}"));

        assert!(
            !spot_would_telefrag(spot.origin, &occupied_origins),
            "{map_name} client {client_num} must not telefrag any existing client"
        );

        let ps = client_spawn(client_num, &userinfo, TEAM_FREE, GT_FFA, &spot, 1000);
        assert_eq!(ps.stats[STAT_HEALTH], 125, "{map_name} spawn health 125");
        assert_eq!(
            ps.ammo[WP_MACHINEGUN], MACHINEGUN_AMMO_FFA,
            "{map_name} FFA ammo 100"
        );
        assert_eq!(
            ps.e_flags & EF_TELEPORT_BIT,
            EF_TELEPORT_BIT,
            "{map_name} teleport bit set on initial spawn"
        );
        assert!(
            ps.origin.iter().all(|v| v.is_finite()) && ps.viewangles.iter().all(|v| v.is_finite()),
            "{map_name} client {client_num} finite spawn state"
        );

        occupied_origins.push(ps.origin);
        spawned_states.push((userinfo, ps));
    }

    for i in 0..occupied_origins.len() {
        for j in (i + 1)..occupied_origins.len() {
            assert!(
                !spot_would_telefrag(occupied_origins[i], &[occupied_origins[j]]),
                "{map_name} clients {i} and {j} must not overlap"
            );
        }
    }

    let overflow = select_spawn_point(&spots, occupied_origins[0], &occupied_origins, &mut seed)
        .unwrap_or_else(|| panic!("{map_name} overflow spawn should fall back cleanly"));
    assert!(
        overflow.origin.iter().all(|v| v.is_finite()),
        "{map_name} overflow spawn finite"
    );

    let death_origin = occupied_origins.remove(0);
    let (ref userinfo0, ref prev_ps0) = spawned_states[0];
    let respawn_spot = select_spawn_point(&spots, death_origin, &[], &mut seed)
        .unwrap_or_else(|| panic!("{map_name} respawn spot"));
    let respawn_dist = vector_length(&vector_subtract(&respawn_spot.origin, &death_origin));
    assert!(
        respawn_dist > 1.0,
        "{map_name} respawn avoids exact death spot (dist={respawn_dist})"
    );
    let ps0_next = client_respawn(
        prev_ps0,
        0,
        userinfo0,
        TEAM_FREE,
        GT_FFA,
        &respawn_spot,
        2000,
    );
    assert_eq!(
        ps0_next.persistant[PERS_SPAWN_COUNT], 2,
        "{map_name} respawn increments spawn count"
    );
    assert_eq!(
        ps0_next.e_flags & EF_TELEPORT_BIT,
        0,
        "{map_name} respawn toggles teleport bit off"
    );
}

#[test]
fn asset_real_q3_maps_spawn_multiple_clients_across_all_deathmatch_spots() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    for map_name in ["q3dm1", "q3dm17"] {
        let Ok(bytes) = paks.load_bsp(map_name) else {
            continue;
        };
        verify_real_map_spawns(map_name, &bytes);
    }
}
