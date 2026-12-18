//! Unit and real-asset integration tests for `ioq3_game::g_session`
//! (`code/game/g_session.c`, `code/game/g_arenas.c`, `code/game/g_misc.c`).

use std::collections::HashMap;
use std::error::Error as _;
use std::f32::consts::PI;
use std::path::Path;

use ioq3_game::bg_misc::{TR_GRAVITY, TR_LINEAR};
use ioq3_game::bg_public::{
    EF_BOUNCE_HALF, ET_MISSILE, GT_CTF, GT_FFA, GT_SINGLE_PLAYER, GT_TEAM, GT_TOURNAMENT,
    RANK_TIED_FLAG, WP_GRENADE_LAUNCHER, WP_PLASMAGUN, WP_ROCKET_LAUNCHER,
};
use ioq3_game::g_session::{
    ClientKind, ClientSessionData, ConnectionMode, DEFAULT_PODIUM_DIST, DEFAULT_PODIUM_DROP,
    MAX_POSTGAME_COMMAND_LEN, MAX_SESSION_CLIENTS, MiscShooter, MiscShooterKind,
    PODIUM_OFFSET_FIRST, PODIUM_OFFSET_SECOND, PODIUM_OFFSET_THIRD, PORTAL_ROLL_SPEED_FAST,
    PORTAL_ROLL_SPEED_SLOW, PerfectAward, PodiumCompetitor, SESSION_GAMETYPE_CVAR, SessionError,
    SessionResetOutcome, SessionStore, SpectatorState, Team, TeamPreference, compute_podium_layout,
    compute_podium_layout_with_params, compute_podium_origin, format_postgame_command,
    init_client_session_data, parse_client_session, resolve_portal_surfaces,
    resolve_teleporter_dests, serialize_client_session, session_cvar_name, spawn_misc_shooter,
};
use ioq3_game::g_spawn::{SpawnVars, parse_entity_lump};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{dot_product, vector_length};

const Q3A_BASEQ3_PATH: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";

fn approx(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: expected {expected} +/- {eps}, got {actual}"
    );
}

fn approx_vec3(actual: [f32; 3], expected: [f32; 3], eps: f32, label: &str) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "{label}[{i}]: expected {} +/- {eps}, got {}",
            expected[i],
            actual[i]
        );
    }
}

fn make_vars(pairs: &[(&str, &str)]) -> SpawnVars {
    let mut vars = SpawnVars::new();
    for &(k, v) in pairs {
        vars.insert(k.to_owned(), v.to_owned());
    }
    vars
}

#[test]
fn session_cvar_names_and_roundtrip_serialization() {
    assert_eq!(session_cvar_name(0), "session0", "first client cvar name");
    assert_eq!(
        session_cvar_name(63),
        "session63",
        "last valid client cvar name"
    );

    let cases = [
        (
            ClientSessionData {
                session_team: Team::Free,
                spectator_num: 0,
                spectator_state: SpectatorState::Not,
                spectator_client: 0,
                wins: 5,
                losses: 2,
                team_leader: false,
            },
            "0 0 0 0 5 2 0",
        ),
        (
            ClientSessionData {
                session_team: Team::Red,
                spectator_num: 4,
                spectator_state: SpectatorState::Follow,
                spectator_client: 7,
                wins: 12,
                losses: 3,
                team_leader: true,
            },
            "1 4 2 7 12 3 1",
        ),
        (
            ClientSessionData {
                session_team: Team::Blue,
                spectator_num: -1,
                spectator_state: SpectatorState::Scoreboard,
                spectator_client: 15,
                wins: 0,
                losses: 9,
                team_leader: true,
            },
            "2 -1 3 15 0 9 1",
        ),
        (
            ClientSessionData {
                session_team: Team::Spectator,
                spectator_num: 3,
                spectator_state: SpectatorState::Free,
                spectator_client: -1,
                wins: 1,
                losses: 1,
                team_leader: false,
            },
            "3 3 1 -1 1 1 0",
        ),
    ];

    for (session, expected_wire) in cases {
        let encoded = serialize_client_session(&session);
        assert_eq!(encoded, expected_wire, "exact 7-int Q3A wire format");

        let Ok(decoded) = parse_client_session(&encoded) else {
            panic!("round-trip parse failed for {encoded:?}");
        };
        assert_eq!(decoded, session, "round-trip session equality");
    }

    // Extra whitespace and non-1 truthy teamLeader should parse cleanly like C sscanf.
    let Ok(with_ws) = parse_client_session("  1\t2  3   4 5 6 42  ") else {
        panic!("expected whitespace-padded session string to parse");
    };
    assert_eq!(with_ws.session_team, Team::Red, "parsed team with tabs");
    assert_eq!(
        with_ws.spectator_state,
        SpectatorState::Scoreboard,
        "parsed scoreboard spectator state"
    );
    assert!(with_ws.team_leader, "non-zero team_leader maps to true");
}

#[test]
fn parse_client_session_rejects_malformed_inputs() {
    assert_eq!(
        parse_client_session(""),
        Err(SessionError::InvalidFieldCount { found: 0 }),
        "empty input rejected"
    );
    assert_eq!(
        parse_client_session("0 1 2 3 4 5"),
        Err(SessionError::InvalidFieldCount { found: 6 }),
        "too few fields rejected"
    );
    assert_eq!(
        parse_client_session("0 1 2 3 4 5 0 9"),
        Err(SessionError::InvalidFieldCount { found: 8 }),
        "too many fields rejected"
    );

    let bad_int = parse_client_session("0 abc 1 0 0 0 0");
    match bad_int {
        Err(
            ref err @ SessionError::InvalidInteger {
                field, ref value, ..
            },
        ) => {
            assert_eq!(field, "spectator_num", "reports offending field name");
            assert_eq!(value, "abc", "reports offending token");
            assert!(
                err.source().is_some(),
                "InvalidInteger preserves ParseIntError source"
            );
            assert!(
                err.to_string().contains("spectator_num"),
                "Display includes field name"
            );
        }
        other => panic!("expected InvalidInteger error, got {other:?}"),
    }

    assert_eq!(
        parse_client_session("4 0 0 0 0 0 0"),
        Err(SessionError::InvalidTeam(4)),
        "team discriminant > 3 rejected"
    );
    assert_eq!(
        parse_client_session("-1 0 0 0 0 0 0"),
        Err(SessionError::InvalidTeam(-1)),
        "negative team discriminant rejected"
    );
    assert_eq!(
        parse_client_session("0 0 4 0 0 0 0"),
        Err(SessionError::InvalidSpectatorState(4)),
        "spectator state discriminant > 3 rejected"
    );
    assert_eq!(
        parse_client_session("0 0 -2 0 0 0 0"),
        Err(SessionError::InvalidSpectatorState(-2)),
        "negative spectator state discriminant rejected"
    );
}

#[test]
fn init_client_session_data_ffa_and_singleplayer_rules() {
    let ffa_human = init_client_session_data(
        GT_FFA,
        ConnectionMode::FirstTime,
        TeamPreference::None,
        ClientKind::Human,
    );
    assert_eq!(
        ffa_human.session_team,
        Team::Free,
        "FFA human joins TEAM_FREE"
    );
    assert_eq!(
        ffa_human.spectator_state,
        SpectatorState::Free,
        "G_InitSessionData sets SPECTATOR_FREE in non-team modes"
    );

    let ffa_spec = init_client_session_data(
        GT_FFA,
        ConnectionMode::FirstTime,
        TeamPreference::Spectator,
        ClientKind::Human,
    );
    assert_eq!(
        ffa_spec.session_team,
        Team::Spectator,
        "willing spectator in FFA stays TEAM_SPECTATOR"
    );

    let sp_bot = init_client_session_data(
        GT_SINGLE_PLAYER,
        ConnectionMode::FirstTime,
        TeamPreference::None,
        ClientKind::Bot,
    );
    assert_eq!(
        sp_bot.session_team,
        Team::Free,
        "singleplayer bot joins TEAM_FREE"
    );

    assert_eq!(
        TeamPreference::from_userinfo_value("r"),
        TeamPreference::Red,
        "short red pref"
    );
    assert_eq!(
        TeamPreference::from_userinfo_value("BLUE"),
        TeamPreference::Blue,
        "uppercase blue pref"
    );
    assert_eq!(
        TeamPreference::from_userinfo_value("spectator"),
        TeamPreference::Spectator,
        "spectator pref"
    );
    assert_eq!(
        TeamPreference::from_userinfo_value("auto"),
        TeamPreference::Auto,
        "auto pref"
    );
    assert_eq!(
        TeamPreference::from_userinfo_value("  "),
        TeamPreference::None,
        "blank pref"
    );
}

#[test]
fn init_client_session_data_team_and_ctf_rules() {
    let tdm_human_none = init_client_session_data(
        GT_TEAM,
        ConnectionMode::FirstTime,
        TeamPreference::None,
        ClientKind::Human,
    );
    assert_eq!(
        tdm_human_none.session_team,
        Team::Spectator,
        "human without teampref spawns as spectator in team games"
    );
    assert_eq!(
        tdm_human_none.spectator_state,
        SpectatorState::Free,
        "spectator starts in free-fly mode"
    );

    let ctf_human_red = init_client_session_data(
        GT_CTF,
        ConnectionMode::FirstTime,
        TeamPreference::Red,
        ClientKind::Human,
    );
    assert_eq!(
        ctf_human_red.session_team,
        Team::Red,
        "human with red teampref joins TEAM_RED"
    );
    assert_eq!(
        ctf_human_red.spectator_state,
        SpectatorState::Not,
        "active team player is not spectating"
    );

    let ctf_human_blue = init_client_session_data(
        GT_CTF,
        ConnectionMode::FirstTime,
        TeamPreference::Blue,
        ClientKind::Human,
    );
    assert_eq!(
        ctf_human_blue.session_team,
        Team::Blue,
        "human with blue teampref joins TEAM_BLUE"
    );
    assert_eq!(
        ctf_human_blue.spectator_state,
        SpectatorState::Not,
        "active blue player is not spectating"
    );

    let tdm_bot_none = init_client_session_data(
        GT_TEAM,
        ConnectionMode::FirstTime,
        TeamPreference::None,
        ClientKind::Bot,
    );
    assert!(
        tdm_bot_none.session_team.is_playing_team(),
        "bot without explicit pref auto-joins a playing team in GT_TEAM"
    );
    assert_eq!(
        tdm_bot_none.spectator_state,
        SpectatorState::Not,
        "auto-joined bot is not spectating"
    );
}

#[test]
fn session_store_tournament_two_player_cap_and_reconnect_preservation() {
    let mut store = SessionStore::new(GT_TOURNAMENT);

    let Ok(p0) = store.connect_client(
        0,
        ConnectionMode::FirstTime,
        TeamPreference::None,
        ClientKind::Human,
    ) else {
        panic!("connect slot 0 failed");
    };
    let Ok(p1) = store.connect_client(
        1,
        ConnectionMode::FirstTime,
        TeamPreference::None,
        ClientKind::Bot,
    ) else {
        panic!("connect slot 1 failed");
    };
    let Ok(p2) = store.connect_client(
        2,
        ConnectionMode::FirstTime,
        TeamPreference::None,
        ClientKind::Human,
    ) else {
        panic!("connect slot 2 failed");
    };
    let Ok(p3) = store.connect_client(
        3,
        ConnectionMode::FirstTime,
        TeamPreference::None,
        ClientKind::Human,
    ) else {
        panic!("connect slot 3 failed");
    };

    assert_eq!(p0.session_team, Team::Free, "first tournament player plays");
    assert_eq!(
        p1.session_team,
        Team::Free,
        "second tournament player plays"
    );
    assert_eq!(
        p2.session_team,
        Team::Spectator,
        "third tournament player waits as spectator"
    );
    assert_eq!(
        p3.session_team,
        Team::Spectator,
        "fourth tournament player waits as spectator"
    );
    assert_eq!(p2.spectator_num, 1, "first queued spectator gets queue #1");
    assert_eq!(p3.spectator_num, 2, "second queued spectator gets queue #2");
    assert_eq!(store.non_spectator_count(), 2, "exactly 2 active duelists");

    // Record tournament wins and verify Reconnect preserves them.
    if let Some(slot0) = store.get_mut(0) {
        slot0.wins = 3;
        slot0.losses = 1;
    } else {
        panic!("slot 0 should exist");
    }

    let Ok(reconnected) = store.connect_client(
        0,
        ConnectionMode::Reconnect,
        TeamPreference::Spectator,
        ClientKind::Human,
    ) else {
        panic!("reconnect slot 0 failed");
    };
    assert_eq!(
        reconnected.session_team,
        Team::Free,
        "reconnect keeps TEAM_FREE"
    );
    assert_eq!(reconnected.wins, 3, "reconnect preserves tournament wins");
    assert_eq!(
        reconnected.losses, 1,
        "reconnect preserves tournament losses"
    );
}

#[test]
fn session_store_team_balancing_and_max_game_clients() {
    let mut ctf = SessionStore::new(GT_CTF);
    for slot in 0..4 {
        let Ok(_) = ctf.connect_client(
            slot,
            ConnectionMode::FirstTime,
            TeamPreference::Auto,
            ClientKind::Bot,
        ) else {
            panic!("connect CTF bot {slot} failed");
        };
    }
    assert_eq!(ctf.team_count(Team::Red), 2, "balanced 2 red bots");
    assert_eq!(ctf.team_count(Team::Blue), 2, "balanced 2 blue bots");

    let mut capped_ffa = SessionStore::with_max_game_clients(GT_FFA, 2);
    for slot in 0..3 {
        let Ok(_) = capped_ffa.connect_client(
            slot,
            ConnectionMode::FirstTime,
            TeamPreference::None,
            ClientKind::Human,
        ) else {
            panic!("connect FFA slot {slot} failed");
        };
    }
    assert_eq!(
        capped_ffa.get(0).map(|s| s.session_team),
        Some(Team::Free),
        "slot 0 within max_game_clients"
    );
    assert_eq!(
        capped_ffa.get(1).map(|s| s.session_team),
        Some(Team::Free),
        "slot 1 within max_game_clients"
    );
    assert_eq!(
        capped_ffa.get(2).map(|s| s.session_team),
        Some(Team::Spectator),
        "slot 2 overflows max_game_clients into spectator"
    );
}

#[test]
fn session_store_gametype_change_resets_all_64_slots() {
    let mut store = SessionStore::new(GT_CTF);
    for slot in 0..MAX_SESSION_CLIENTS {
        let data = ClientSessionData {
            session_team: if slot % 2 == 0 { Team::Red } else { Team::Blue },
            spectator_num: 0,
            spectator_state: SpectatorState::Not,
            spectator_client: 0,
            wins: i32::try_from(slot).unwrap_or(0),
            losses: 1,
            team_leader: slot == 0,
        };
        let Ok(()) = store.set(slot, data) else {
            panic!("setting slot {slot} should succeed");
        };
    }
    assert_eq!(
        store.active_count(),
        MAX_SESSION_CLIENTS,
        "all 64 slots populated"
    );
    assert_eq!(
        store.set(MAX_SESSION_CLIENTS, ClientSessionData::default()),
        Err(SessionError::ClientSlotOutOfRange {
            client_num: MAX_SESSION_CLIENTS,
            max_clients: MAX_SESSION_CLIENTS,
        }),
        "slot 64 out of range"
    );

    // Persist to cvar map and reload under the SAME gametype.
    let cvar_map: HashMap<String, String> = store.write_all_cvars().into_iter().collect();
    assert_eq!(
        cvar_map.len(),
        MAX_SESSION_CLIENTS + 1,
        "session cvar + 64 client cvars written"
    );
    assert_eq!(
        cvar_map.get(SESSION_GAMETYPE_CVAR).map(String::as_str),
        Some("4"),
        "session gametype cvar stores GT_CTF=4"
    );

    let mut reloaded = SessionStore::new(GT_CTF);
    let Ok(same_outcome) = reloaded.load_from_cvars(|k| cvar_map.get(k).cloned(), GT_CTF) else {
        panic!("reload under matching gametype should succeed");
    };
    assert_eq!(
        same_outcome,
        SessionResetOutcome::Preserved,
        "matching gametype preserves sessions"
    );
    assert!(
        !reloaded.is_new_session(),
        "new_session stays false on matching gametype"
    );
    assert_eq!(
        reloaded.active_count(),
        MAX_SESSION_CLIENTS,
        "all 64 slots restored"
    );
    assert_eq!(
        reloaded.get(63).map(|s| s.wins),
        Some(63),
        "slot 63 wins preserved"
    );

    // Reload under a DIFFERENT gametype -> must clear all 64 slots.
    let Ok(changed_outcome) = reloaded.load_from_cvars(|k| cvar_map.get(k).cloned(), GT_FFA) else {
        panic!("reload under changed gametype should succeed");
    };
    assert_eq!(
        changed_outcome,
        SessionResetOutcome::Cleared,
        "gametype mismatch clears all sessions"
    );
    assert!(
        reloaded.is_new_session(),
        "new_session set true after gametype change"
    );
    assert_eq!(
        reloaded.gametype(),
        GT_FFA,
        "store gametype updated to GT_FFA"
    );
    assert_eq!(reloaded.active_count(), 0, "all 64 slots cleared");
    for slot in 0..MAX_SESSION_CLIENTS {
        assert!(reloaded.get(slot).is_none(), "slot {slot} must be empty");
    }

    // Direct apply_gametype check as well.
    let Ok(()) = store.set(0, ClientSessionData::default()) else {
        panic!("set slot 0");
    };
    assert_eq!(
        store.apply_gametype(GT_CTF),
        SessionResetOutcome::Preserved,
        "same gametype preserved"
    );
    assert_eq!(
        store.apply_gametype(GT_TEAM),
        SessionResetOutcome::Cleared,
        "changed gametype clears store"
    );
    assert_eq!(store.active_count(), 0, "store cleared after GT_TEAM");
}

#[test]
fn podium_layout_default_coordinates_and_facing_angles() {
    let top_three = [
        PodiumCompetitor {
            client_num: 0,
            name: "Player".to_owned(),
            model: "sarge".to_owned(),
            score: 20,
            rank: 0,
        },
        PodiumCompetitor {
            client_num: 1,
            name: "Crash".to_owned(),
            model: "crash".to_owned(),
            score: 15,
            rank: 1,
        },
        PodiumCompetitor {
            client_num: 2,
            name: "Visor".to_owned(),
            model: "visor".to_owned(),
            score: 11,
            rank: 2,
        },
        PodiumCompetitor {
            client_num: 3,
            name: "Bones".to_owned(),
            model: "bones".to_owned(),
            score: 5,
            rank: 3,
        },
    ];

    // Camera at (0, 0, 100) looking along +X (angles = [0, 0, 0]).
    // Podium base = (80, 0, 30), facing angles = [0, 180, 0] => f=(-1,0,0), r=(0,1,0), u=(0,0,1).
    let layout = compute_podium_layout([0.0, 0.0, 100.0], [0.0, 0.0, 0.0], &top_three);
    assert_eq!(layout.len(), 3, "podium places at most top 3 competitors");

    assert_eq!(layout[0].rank, 1, "first place rank");
    assert_eq!(layout[0].client_num, 0, "first place client");
    assert_eq!(layout[0].name, "Player", "first place name");
    assert_eq!(layout[0].model, "sarge", "first place model");
    assert_eq!(layout[0].score, 20, "first place score");
    approx_vec3(layout[0].origin, [80.0, 0.0, 104.0], 1e-4, "1st origin");
    approx_vec3(layout[0].angles, [0.0, 180.0, 0.0], 1e-4, "1st angles");

    assert_eq!(layout[1].rank, 2, "second place rank");
    approx_vec3(layout[1].origin, [90.0, 60.0, 84.0], 1e-4, "2nd origin");
    approx_vec3(layout[1].angles, [0.0, 180.0, 0.0], 1e-4, "2nd angles");

    assert_eq!(layout[2].rank, 3, "third place rank");
    approx_vec3(layout[2].origin, [99.0, -60.0, 75.0], 1e-4, "3rd origin");
    approx_vec3(layout[2].angles, [0.0, 180.0, 0.0], 1e-4, "3rd angles");

    // Rotated camera looking along +Y with pitch -15: podium models still stay level
    // (pitch = 0, roll = 0) and face back along -Y (yaw = 270).
    let rotated = compute_podium_layout([100.0, 200.0, 300.0], [-15.0, 90.0, 0.0], &top_three);
    assert_eq!(rotated.len(), 3, "rotated podium has 3 entries");
    for placement in &rotated {
        approx(placement.angles[0], 0.0, 1e-5, "podium pitch is zeroed");
        approx(placement.angles[1], 270.0, 1e-3, "podium yaw faces -Y");
        approx(placement.angles[2], 0.0, 1e-5, "podium roll is zeroed");
    }
    approx(
        rotated[0].origin[2] - rotated[1].origin[2],
        PODIUM_OFFSET_FIRST[2] - PODIUM_OFFSET_SECOND[2],
        1e-4,
        "1st-to-2nd height delta is 20u",
    );
    approx(
        rotated[1].origin[2] - rotated[2].origin[2],
        PODIUM_OFFSET_SECOND[2] - PODIUM_OFFSET_THIRD[2],
        1e-4,
        "2nd-to-3rd height delta is 9u",
    );
}

#[test]
fn podium_layout_fewer_than_three_and_custom_params() {
    let empty = compute_podium_layout([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], &[]);
    assert!(
        empty.is_empty(),
        "empty competitor slice gives empty layout"
    );

    let one = [PodiumCompetitor {
        client_num: 2,
        name: "Xaero".to_owned(),
        model: "xaero".to_owned(),
        score: 10,
        rank: 0,
    }];
    let custom = compute_podium_layout_with_params(
        [0.0, 0.0, 100.0],
        [0.0, 0.0, 0.0],
        DEFAULT_PODIUM_DIST + 20.0,
        DEFAULT_PODIUM_DROP - 10.0,
        &one,
    );
    assert_eq!(custom.len(), 1, "single competitor placed");
    let base = compute_podium_origin([0.0, 0.0, 100.0], [0.0, 0.0, 0.0], 100.0, 60.0);
    approx_vec3(base, [100.0, 0.0, 40.0], 1e-4, "custom podium base");
    approx_vec3(
        custom[0].origin,
        [100.0, 0.0, 40.0 + PODIUM_OFFSET_FIRST[2]],
        1e-4,
        "custom 1st origin",
    );
}

#[test]
fn format_postgame_command_matches_q3a_wire_format() {
    let scores = [
        PodiumCompetitor {
            client_num: 0,
            name: "Player".to_owned(),
            model: "sarge".to_owned(),
            score: 15,
            rank: 0,
        },
        PodiumCompetitor {
            client_num: 2,
            name: "Crash".to_owned(),
            model: "crash".to_owned(),
            score: 12,
            rank: 1 | RANK_TIED_FLAG,
        },
        PodiumCompetitor {
            client_num: 3,
            name: "Phobos".to_owned(),
            model: "phobos".to_owned(),
            score: 12,
            rank: 1 | RANK_TIED_FLAG,
        },
    ];

    let cmd = format_postgame_command(
        GT_SINGLE_PLAYER,
        "q3dm1",
        0,
        &scores,
        64,
        2,
        3,
        1,
        PerfectAward::Earned,
    );
    assert_eq!(
        cmd, "postgame 3 0 64 2 3 1 15 1 0 0 15 2 16385 12 3 16385 12",
        "exact UpdateTournamentInfo postgame command with Perfect award"
    );

    let no_perfect = format_postgame_command(
        GT_SINGLE_PLAYER,
        "q3dm1",
        2,
        &scores,
        42,
        0,
        1,
        0,
        PerfectAward::None,
    );
    assert_eq!(
        no_perfect, "postgame 3 2 42 0 1 0 12 0 0 0 15 2 16385 12 3 16385 12",
        "postgame command for runner-up without Perfect award"
    );

    // Spectator client (not present in non-spectator `scores`) emits 6 zeros before triplets.
    let spec_cmd = format_postgame_command(
        GT_SINGLE_PLAYER,
        "q3dm1",
        5,
        &scores,
        99,
        5,
        5,
        5,
        PerfectAward::Earned,
    );
    assert_eq!(
        spec_cmd, "postgame 3 5 0 0 0 0 0 0 0 0 15 2 16385 12 3 16385 12",
        "spectator postgame command zeroes awards"
    );

    // Very large scoreboard list must stay strictly below MAX_STRING_CHARS (1024).
    let huge_scores: Vec<PodiumCompetitor> = (0..120)
        .map(|i| PodiumCompetitor {
            client_num: i,
            name: format!("bot{i}"),
            model: "sarge".to_owned(),
            score: 1000 - i32::try_from(i).unwrap_or(0),
            rank: i32::try_from(i).unwrap_or(0),
        })
        .collect();
    let capped = format_postgame_command(
        GT_TOURNAMENT,
        "q3tourney2",
        0,
        &huge_scores,
        50,
        1,
        1,
        0,
        PerfectAward::None,
    );
    assert!(
        capped.len() < MAX_POSTGAME_COMMAND_LEN,
        "postgame command capped under MAX_STRING_CHARS, len={}",
        capped.len()
    );
}

#[test]
fn misc_shooter_spawn_and_fire_rocket() {
    let not_shooter = make_vars(&[("classname", "info_null")]);
    assert!(
        spawn_misc_shooter(&not_shooter).is_none(),
        "non-shooter classname returns None"
    );

    let rocket_vars = make_vars(&[
        ("classname", "shooter_rocket"),
        ("origin", "100 200 300"),
        ("angle", "90"),
    ]);
    let Some(mut rocket_shooter) = spawn_misc_shooter(&rocket_vars) else {
        panic!("expected shooter_rocket to spawn");
    };
    assert_eq!(rocket_shooter.kind, MiscShooterKind::Rocket, "rocket kind");
    assert_eq!(
        rocket_shooter.kind.classname(),
        "shooter_rocket",
        "rocket classname"
    );
    assert_eq!(
        rocket_shooter.kind.weapon_id(),
        WP_ROCKET_LAUNCHER,
        "rocket weapon id"
    );
    approx_vec3(
        rocket_shooter.origin,
        [100.0, 200.0, 300.0],
        1e-4,
        "rocket origin",
    );
    approx_vec3(
        rocket_shooter.aim_dir,
        [0.0, 1.0, 0.0],
        1e-4,
        "angle 90 -> +Y",
    );
    approx(
        rocket_shooter.random_spread,
        (PI / 180.0).sin(),
        1e-5,
        "default random=1.0 deg -> sin(pi/180)",
    );

    let mut seed = 12345;
    let Some(rocket) = rocket_shooter.fire_misc_shooter(1000, &mut seed) else {
        panic!("rocket shooter should fire at t=1000");
    };
    assert_eq!(rocket.classname, "rocket", "rocket missile classname");
    assert_eq!(rocket.s.e_type, ET_MISSILE, "rocket eType");
    assert_eq!(rocket.s.pos.tr_type, TR_LINEAR, "rocket linear trajectory");
    approx(
        vector_length(&rocket.s.pos.tr_delta),
        900.0,
        2.0,
        "rocket speed ~ 900",
    );
}

#[test]
fn misc_shooter_spawn_and_fire_plasma_and_grenade() {
    let mut seed = 54321;

    // Plasma shooter aiming straight up (angle -1 sentinel).
    let plasma_vars = make_vars(&[
        ("classname", "shooter_plasma"),
        ("origin", "10 20 30"),
        ("angle", "-1"),
    ]);
    let Some(mut plasma_shooter) = spawn_misc_shooter(&plasma_vars) else {
        panic!("expected shooter_plasma to spawn");
    };
    assert_eq!(
        plasma_shooter.kind.weapon_id(),
        WP_PLASMAGUN,
        "plasma weapon id"
    );
    approx_vec3(
        plasma_shooter.aim_dir,
        [0.0, 0.0, 1.0],
        1e-5,
        "angle -1 -> +Z",
    );
    let Some(plasma) = plasma_shooter.fire_misc_shooter(2000, &mut seed) else {
        panic!("plasma shooter should fire");
    };
    assert_eq!(plasma.classname, "plasma", "plasma missile classname");
    assert_eq!(plasma.s.pos.tr_type, TR_LINEAR, "plasma linear trajectory");
    approx(
        vector_length(&plasma.s.pos.tr_delta),
        2000.0,
        2.0,
        "plasma speed ~ 2000",
    );

    // Grenade shooter aiming straight down (angle -2 sentinel).
    let grenade_vars = make_vars(&[
        ("classname", "shooter_grenade"),
        ("origin", "-50 0 128"),
        ("angle", "-2"),
    ]);
    let Some(mut grenade_shooter) = spawn_misc_shooter(&grenade_vars) else {
        panic!("expected shooter_grenade to spawn");
    };
    assert_eq!(
        grenade_shooter.kind.weapon_id(),
        WP_GRENADE_LAUNCHER,
        "grenade weapon id"
    );
    approx_vec3(
        grenade_shooter.aim_dir,
        [0.0, 0.0, -1.0],
        1e-5,
        "angle -2 -> -Z",
    );
    let Some(grenade) = grenade_shooter.fire_misc_shooter(3000, &mut seed) else {
        panic!("grenade shooter should fire");
    };
    assert_eq!(grenade.classname, "grenade", "grenade missile classname");
    assert_eq!(
        grenade.s.pos.tr_type, TR_GRAVITY,
        "grenade gravity trajectory"
    );
    assert_ne!(
        grenade.s.e_flags & EF_BOUNCE_HALF,
        0,
        "grenade has EF_BOUNCE_HALF"
    );
    approx(
        vector_length(&grenade.s.pos.tr_delta),
        700.0,
        2.0,
        "grenade speed ~ 700",
    );
}

#[test]
fn misc_shooter_spread_and_cooldown() {
    let vars = make_vars(&[
        ("classname", "shooter_rocket"),
        ("origin", "0 0 64"),
        ("angle", "0"),
        ("random", "15"),
        ("wait", "1.5"),
    ]);
    let Some(mut shooter) = spawn_misc_shooter(&vars) else {
        panic!("expected shooter to spawn");
    };
    assert_eq!(shooter.wait_ms, 1500, "wait=1.5s -> 1500ms cooldown");
    assert_eq!(shooter.next_fire_ms, 0, "ready immediately on spawn");
    approx(
        shooter.random_spread,
        (15.0 * PI / 180.0).sin(),
        1e-5,
        "15 degree sine spread",
    );

    // Cooldown gating: fire at 1000, blocked until 2500.
    let mut seed_a = 42;
    let first = shooter.fire_misc_shooter(1000, &mut seed_a);
    assert!(first.is_some(), "fires at t=1000");
    assert_eq!(shooter.next_fire_ms, 2500, "next_fire_ms updated to 2500");
    assert!(
        shooter.fire_misc_shooter(1000, &mut seed_a).is_none(),
        "blocked immediately after firing"
    );
    assert!(
        shooter.fire_misc_shooter(2499, &mut seed_a).is_none(),
        "blocked 1ms before cooldown ends"
    );
    let second = shooter.fire_misc_shooter(2500, &mut seed_a);
    assert!(second.is_some(), "fires again at t=2500");
    assert_eq!(shooter.next_fire_ms, 4000, "next_fire_ms updated to 4000");

    // Zero-spread shooter launches along exact aim_dir.
    let mut exact = MiscShooter {
        kind: MiscShooterKind::Rocket,
        origin: [0.0, 0.0, 0.0],
        aim_dir: [1.0, 0.0, 0.0],
        random_spread: 0.0,
        next_fire_ms: 0,
        wait_ms: 0,
    };
    let mut seed_b = 999;
    let Some(exact_rocket) = exact.fire_misc_shooter(500, &mut seed_b) else {
        panic!("exact shooter should fire");
    };
    approx_vec3(
        exact_rocket.s.pos.tr_delta,
        [900.0, 0.0, 0.0],
        1e-3,
        "zero spread fires along +X at 900 u/s",
    );

    // Wide spread deviates from +X across multiple deterministic shots.
    let mut saw_deviation = false;
    let mut seed_c = 777;
    for step in 0..8 {
        let Some(bolt) = shooter.fire_misc_shooter(4000 + step * 2000, &mut seed_c) else {
            panic!("shot {step} should fire");
        };
        let speed = vector_length(&bolt.s.pos.tr_delta);
        let unit = [
            bolt.s.pos.tr_delta[0] / speed,
            bolt.s.pos.tr_delta[1] / speed,
            bolt.s.pos.tr_delta[2] / speed,
        ];
        let alignment = dot_product(&unit, &[1.0, 0.0, 0.0]);
        assert!(
            alignment > 0.85,
            "15-degree spread stays within reasonable cone, dot={alignment}"
        );
        if alignment < 0.9999 {
            saw_deviation = true;
        }
    }
    assert!(saw_deviation, "random spread must perturb launch direction");
}

#[test]
fn portal_surface_resolution_links_cameras_mirrors_and_flags() {
    let entities = [
        // 1. Untargeted mirror
        make_vars(&[("classname", "misc_portal_surface"), ("origin", "10 20 30")]),
        // 2. Targeted portal with slowrotate + camera target + roll
        make_vars(&[
            ("classname", "misc_portal_surface"),
            ("origin", "100 0 50"),
            ("target", "cam_slow"),
        ]),
        make_vars(&[
            ("classname", "misc_portal_camera"),
            ("targetname", "cam_slow"),
            ("origin", "500 0 100"),
            ("target", "cam_look"),
            ("spawnflags", "1"),
            ("roll", "45"),
        ]),
        make_vars(&[
            ("classname", "target_position"),
            ("targetname", "cam_look"),
            ("origin", "500 200 100"),
        ]),
        // 3. Targeted portal with fastrotate + noswing + camera angle (no target)
        make_vars(&[
            ("classname", "misc_portal_surface"),
            ("origin", "-100 50 0"),
            ("target", "cam_fast"),
        ]),
        make_vars(&[
            ("classname", "misc_portal_camera"),
            ("targetname", "cam_fast"),
            ("origin", "-500 50 120"),
            ("angle", "180"),
            ("spawnflags", "6"), // fastrotate (2) | noswing (4)
        ]),
        // 4. Broken portal targeting missing camera (omitted like C G_FreeEntity)
        make_vars(&[
            ("classname", "misc_portal_surface"),
            ("origin", "0 0 0"),
            ("target", "nonexistent_camera"),
        ]),
    ];

    let portals = resolve_portal_surfaces(&entities);
    assert_eq!(
        portals.len(),
        3,
        "mirror + 2 valid portals resolved, broken portal dropped"
    );

    // Mirror
    assert!(portals[0].is_mirror(), "untargeted surface is a mirror");
    approx_vec3(portals[0].origin, [10.0, 20.0, 30.0], 1e-4, "mirror origin");
    approx_vec3(
        portals[0].camera_origin,
        [10.0, 20.0, 30.0],
        1e-4,
        "mirror camera_origin == origin",
    );
    approx(portals[0].roll_speed, 0.0, 1e-5, "mirror roll_speed 0");
    assert!(!portals[0].sway_enabled, "mirror sway disabled");

    // Slow-rotating targeted camera looking along +Y with roll=45
    assert!(!portals[1].is_mirror(), "remote portal is not a mirror");
    approx_vec3(
        portals[1].origin,
        [100.0, 0.0, 50.0],
        1e-4,
        "portal1 origin",
    );
    approx_vec3(
        portals[1].camera_origin,
        [500.0, 0.0, 100.0],
        1e-4,
        "portal1 camera_origin",
    );
    approx_vec3(
        portals[1].camera_angles,
        [0.0, 90.0, 45.0],
        1e-3,
        "portal1 looks +Y with roll=45",
    );
    approx(
        portals[1].roll_speed,
        PORTAL_ROLL_SPEED_SLOW,
        1e-5,
        "slowrotate = 25",
    );
    assert!(portals[1].sway_enabled, "sway enabled when noswing unset");

    // Fast-rotating noswing camera using angle=180
    approx_vec3(
        portals[2].camera_origin,
        [-500.0, 50.0, 120.0],
        1e-4,
        "portal2 camera_origin",
    );
    approx_vec3(
        portals[2].camera_angles,
        [0.0, 180.0, 0.0],
        1e-3,
        "portal2 camera angle 180",
    );
    approx(
        portals[2].roll_speed,
        PORTAL_ROLL_SPEED_FAST,
        1e-5,
        "fastrotate = 75",
    );
    assert!(!portals[2].sway_enabled, "noswing flag disables sway");
}

#[test]
fn teleporter_dest_resolution_extracts_origin_and_angles() {
    let lump = r#"
    {
        "classname" "worldspawn"
    }
    {
        "classname" "misc_teleporter_dest"
        "targetname" "tele_a"
        "origin" "128 -256 64"
        "angle" "90"
    }
    {
        "classname" "misc_teleporter_dest"
        "targetname" "tele_b"
        "origin" "0 512 128"
        "angles" "10 270 0"
    }
    {
        "classname" "info_player_deathmatch"
        "origin" "0 0 24"
    }
    "#;

    let entities = parse_entity_lump(lump);
    let dests = resolve_teleporter_dests(&entities);
    assert_eq!(
        dests.len(),
        2,
        "only misc_teleporter_dest entities extracted"
    );

    assert_eq!(dests[0].targetname, "tele_a", "first dest targetname");
    approx_vec3(
        dests[0].origin,
        [128.0, -256.0, 64.0],
        1e-4,
        "first dest origin",
    );
    approx_vec3(dests[0].angles, [0.0, 90.0, 0.0], 1e-4, "angle -> yaw");

    assert_eq!(dests[1].targetname, "tele_b", "second dest targetname");
    approx_vec3(
        dests[1].origin,
        [0.0, 512.0, 128.0],
        1e-4,
        "second dest origin",
    );
    approx_vec3(dests[1].angles, [10.0, 270.0, 0.0], 1e-4, "explicit angles");
}

fn load_q3a_map_entities(paks: &PakSet, map_name: &str) -> Vec<SpawnVars> {
    let Ok(bytes) = paks.load_bsp(map_name) else {
        panic!("failed to load {map_name}.bsp from {Q3A_BASEQ3_PATH}");
    };
    let Ok(cm) = ClipMap::load(&bytes) else {
        panic!("failed to parse {map_name}.bsp");
    };
    let entities = parse_entity_lump(&cm.entity_string);
    assert!(
        !entities.is_empty(),
        "{map_name} should contain parsed entities"
    );
    entities
}

#[test]
fn real_q3a_maps_resolve_teleporter_dests() {
    let basedir = Path::new(Q3A_BASEQ3_PATH);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    let mut total_dests = 0usize;
    for map_name in ["q3dm1", "q3dm7", "q3dm17", "q3tourney2"] {
        let entities = load_q3a_map_entities(&paks, map_name);
        let dests = resolve_teleporter_dests(&entities);
        for dest in &dests {
            assert!(
                !dest.targetname.is_empty(),
                "{map_name} teleporter dest should have a targetname"
            );
            assert!(
                dest.origin.iter().all(|v| v.is_finite()),
                "{map_name} teleporter dest origin must be finite"
            );
            assert!(
                dest.angles.iter().all(|v| v.is_finite()),
                "{map_name} teleporter dest angles must be finite"
            );
        }
        total_dests += dests.len();

        if map_name == "q3dm17" {
            let Some(t33) = dests.iter().find(|d| d.targetname == "t33") else {
                panic!("q3dm17 should contain misc_teleporter_dest targetname t33");
            };
            approx_vec3(
                t33.origin,
                [816.0, 64.0, 348.0],
                1e-3,
                "q3dm17 teleporter dest t33 origin",
            );
            approx_vec3(
                t33.angles,
                [0.0, 180.0, 0.0],
                1e-3,
                "q3dm17 teleporter dest t33 angles",
            );
        }
    }

    assert!(
        total_dests > 0,
        "stock Q3A maps should contain resolved misc_teleporter_dest entities"
    );
}

#[test]
fn real_q3a_maps_resolve_portal_surfaces() {
    let basedir = Path::new(Q3A_BASEQ3_PATH);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    let mut total_portals = 0usize;
    for map_name in ["q3dm1", "q3dm7", "q3dm17", "q3tourney2"] {
        let entities = load_q3a_map_entities(&paks, map_name);
        let portals = resolve_portal_surfaces(&entities);
        for portal in &portals {
            assert!(
                portal.origin.iter().all(|v| v.is_finite()),
                "{map_name} portal origin must be finite"
            );
            assert!(
                portal.camera_origin.iter().all(|v| v.is_finite()),
                "{map_name} portal camera_origin must be finite"
            );
            assert!(
                portal.camera_angles.iter().all(|v| v.is_finite()),
                "{map_name} portal camera_angles must be finite"
            );
            assert!(
                portal.roll_speed.is_finite(),
                "{map_name} portal roll_speed must be finite"
            );
        }
        total_portals += portals.len();

        if map_name == "q3dm7" {
            assert_eq!(
                portals.len(),
                1,
                "q3dm7 should resolve its remote misc_portal_surface camera pair"
            );
            assert!(
                !portals[0].is_mirror(),
                "q3dm7 portal surface links to a remote camera"
            );
            assert!(
                portals[0].sway_enabled,
                "q3dm7 portal camera has sway enabled"
            );
            approx_vec3(
                portals[0].origin,
                [1078.0, -832.0, -384.0],
                1e-3,
                "q3dm7 portal surface origin",
            );
            approx_vec3(
                portals[0].camera_origin,
                [1088.0, -2232.0, 104.0],
                1e-3,
                "q3dm7 portal camera origin",
            );
            approx(
                portals[0].camera_angles[2],
                180.0,
                1e-2,
                "q3dm7 portal camera roll 180",
            );
        }
    }

    assert!(
        total_portals > 0,
        "stock Q3A maps should contain resolved misc_portal_surface entities"
    );
}
