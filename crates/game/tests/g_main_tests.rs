//! Unit and real-asset integration tests for `ioq3_game::g_main`.

use std::path::Path;

use ioq3_game::bg_public::{TEAM_BLUE, TEAM_FREE, TEAM_RED, TEAM_SPECTATOR};
use ioq3_game::g_main::{
    ClientReadyState, ExitDecision, ExitReason, GameType, INTERMISSION_DELAY_TIME_MS,
    INTERMISSION_MIN_WAIT_MS, INTERMISSION_READY_TIMEOUT_MS, IntermissionClientStatus,
    IntermissionExitOutcome, IntermissionPose, IntermissionState, LevelFrameState,
    MAX_TIMELIMIT_MINUTES, MatchLimits, NextMapCommand, PlayerScoreRow, RANK_TIED_FLAG,
    SCORE_NOT_PRESENT, SPAWN_Z_OFFSET, VOTE_EXECUTE_DELAY_MS, VOTE_TIME_MS, VoteChoice, VoteError,
    VoteOutcome, VoteState, WarmupMode, WarmupPhase, WarmupState, WarmupStep, calculate_ranks,
    calculate_ranks_for_gametype, check_exit_rules, check_intermission_exit, exit_level_command,
    find_intermission_point, find_intermission_point_seeded, score_is_tied,
};
use ioq3_game::g_spawn::spawn_map_entities;
use ioq3_game::g_utils::{GEntity, find_by_targetname};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{
    angle_vectors, dot_product, vectoangles, vector_normalize2, vector_subtract,
};

fn human_player(client_num: i32, team: i32, score: i32, enter_time: i32) -> PlayerScoreRow {
    PlayerScoreRow {
        client_num,
        connected: true,
        team,
        score,
        ping: 25,
        enter_time,
        is_bot: false,
        rank: 0,
    }
}

fn bot_player(client_num: i32, team: i32, score: i32, enter_time: i32) -> PlayerScoreRow {
    PlayerScoreRow {
        is_bot: true,
        ping: 0,
        ..human_player(client_num, team, score, enter_time)
    }
}

fn disconnected_player(client_num: i32, score: i32) -> PlayerScoreRow {
    PlayerScoreRow {
        client_num,
        connected: false,
        team: TEAM_FREE,
        score,
        ping: 0,
        enter_time: 0,
        is_bot: false,
        rank: 99,
    }
}

#[test]
fn gametype_discriminants_and_predicates_match_c() {
    let expected = [
        (0, GameType::Ffa, false, false),
        (1, GameType::Tournament, false, false),
        (2, GameType::SinglePlayer, false, false),
        (3, GameType::Team, true, false),
        (4, GameType::Ctf, true, true),
    ];

    for (raw, gt, is_team, is_ctf) in expected {
        assert_eq!(gt.as_i32(), raw, "discriminant for {gt:?}");
        assert_eq!(i32::from(gt), raw, "From<GameType> for i32");
        assert_eq!(GameType::from_i32(raw), Some(gt), "from_i32({raw})");
        assert_eq!(GameType::try_from(raw), Ok(gt), "TryFrom({raw})");
        assert_eq!(gt.is_team_game(), is_team, "is_team_game for {gt:?}");
        assert_eq!(gt.is_ctf(), is_ctf, "is_ctf for {gt:?}");
    }

    assert!(
        GameType::try_from(-1).is_err(),
        "negative gametype rejected"
    );
    assert!(GameType::try_from(5).is_err(), "unknown gametype rejected");
}

#[test]
fn calculate_ranks_sorts_sets_tied_flag_excludes_spectators_and_tracks_follow_slots() {
    let mut players = [
        disconnected_player(0, 999),
        human_player(1, TEAM_SPECTATOR, 500, 100),
        human_player(2, TEAM_FREE, 15, 400),
        bot_player(3, TEAM_FREE, 25, 500),
        human_player(4, TEAM_FREE, 15, 200),
        human_player(5, TEAM_FREE, 5, 300),
        human_player(6, TEAM_SPECTATOR, 0, 50),
    ];

    let summary = calculate_ranks(&mut players);

    assert_eq!(summary.num_connected_clients, 6, "6 connected clients");
    assert_eq!(summary.num_non_spectator_clients, 4, "4 non-spectators");
    assert_eq!(summary.num_playing_clients, 4, "4 actively playing clients");
    assert_eq!(
        summary.num_voting_clients, 3,
        "bots excluded from num_voting_clients"
    );
    assert_eq!(
        summary.follow1,
        Some(2),
        "follow1 is first connected playing client in slot order"
    );
    assert_eq!(
        summary.follow2,
        Some(3),
        "follow2 is second connected playing client in slot order"
    );

    // Active players sorted by descending score -> ascending enter_time:
    // client 3 (25), client 4 (15, t=200), client 2 (15, t=400), client 5 (5),
    // then spectators sorted by enter_time: client 6 (t=50), client 1 (t=100).
    assert_eq!(
        summary.sorted_clients,
        vec![3, 4, 2, 5, 6, 1],
        "sorted client order matches score desc, enter_time asc, spectators last"
    );
    assert_eq!(summary.score_first, 25, "CS_SCORES1 = leader score");
    assert_eq!(summary.score_second, 15, "CS_SCORES2 = runner-up score");

    assert_eq!(players[0].rank, 0, "disconnected client rank cleared");
    assert_eq!(players[1].rank, 0, "spectator excluded from top ranks");
    assert_eq!(players[6].rank, 0, "spectator excluded from top ranks");
    assert_eq!(
        players[3].rank, 0,
        "sole 1st place has rank 0 without tie flag"
    );
    assert_eq!(
        players[4].rank,
        1 | RANK_TIED_FLAG,
        "tied 2nd place carries RANK_TIED_FLAG (0x4000)"
    );
    assert_eq!(
        players[2].rank,
        1 | RANK_TIED_FLAG,
        "other tied 2nd place carries RANK_TIED_FLAG (0x4000)"
    );
    assert_eq!(
        players[5].rank, 3,
        "4th player after 2-way tie gets competition rank 3 (0-based)"
    );
}

#[test]
fn calculate_ranks_handles_three_way_tie_and_empty_and_team_modes() {
    // 3-way tie for 1st place
    let mut three_way = [
        human_player(0, TEAM_FREE, 10, 300),
        human_player(1, TEAM_FREE, 10, 100),
        human_player(2, TEAM_FREE, 10, 200),
        human_player(3, TEAM_FREE, 4, 50),
    ];
    let summary = calculate_ranks(&mut three_way);
    assert_eq!(
        summary.sorted_clients,
        vec![1, 2, 0, 3],
        "equal scores ordered by enter_time ascending"
    );
    assert_eq!(three_way[0].rank, RANK_TIED_FLAG, "tied 1st");
    assert_eq!(three_way[1].rank, RANK_TIED_FLAG, "tied 1st");
    assert_eq!(three_way[2].rank, RANK_TIED_FLAG, "tied 1st");
    assert_eq!(
        three_way[3].rank, 3,
        "next player after 3-way tie gets rank 3"
    );

    // Empty server produces SCORE_NOT_PRESENT
    let mut empty: [PlayerScoreRow; 0] = [];
    let empty_summary = calculate_ranks(&mut empty);
    assert_eq!(empty_summary.num_connected_clients, 0, "0 connected");
    assert_eq!(empty_summary.follow1, None, "no follow1");
    assert_eq!(empty_summary.follow2, None, "no follow2");
    assert_eq!(
        empty_summary.score_first, SCORE_NOT_PRESENT,
        "empty CS_SCORES1"
    );
    assert_eq!(
        empty_summary.score_second, SCORE_NOT_PRESENT,
        "empty CS_SCORES2"
    );

    // SinglePlayer with 1 playing client sets RANK_TIED_FLAG (matching C)
    let mut sp = [human_player(0, TEAM_FREE, 7, 100)];
    let sp_summary = calculate_ranks_for_gametype(&mut sp, GameType::SinglePlayer, 0, 0);
    assert_eq!(sp[0].rank, RANK_TIED_FLAG, "SP sole client sets tie flag");
    assert_eq!(sp_summary.score_first, 7, "SP CS_SCORES1");
    assert_eq!(
        sp_summary.score_second, SCORE_NOT_PRESENT,
        "SP single client CS_SCORES2"
    );

    // Team mode sets rank 0 (red leads), 1 (blue leads), 2 (tied) and team voting counts
    let mut team_players = [
        human_player(0, TEAM_RED, 5, 100),
        bot_player(1, TEAM_RED, 8, 120),
        human_player(2, TEAM_BLUE, 6, 150),
    ];
    let red_lead = calculate_ranks_for_gametype(&mut team_players, GameType::Team, 12, 9);
    assert_eq!(team_players[0].rank, 0, "red leading sets rank 0");
    assert_eq!(team_players[2].rank, 0, "all clients get team rank 0");
    assert_eq!(
        red_lead.num_team_voting_clients,
        [1, 1],
        "1 red human, 1 blue human"
    );
    assert_eq!(red_lead.score_first, 12, "team CS_SCORES1 = red");
    assert_eq!(red_lead.score_second, 9, "team CS_SCORES2 = blue");

    let _ = calculate_ranks_for_gametype(&mut team_players, GameType::Ctf, 3, 5);
    assert_eq!(team_players[0].rank, 1, "blue leading sets rank 1");

    let _ = calculate_ranks_for_gametype(&mut team_players, GameType::Ctf, 4, 4);
    assert_eq!(team_players[0].rank, 2, "tied teams set rank 2");
}

#[test]
fn check_exit_rules_ffa_fraglimit_and_tie_overtime() {
    let limits = MatchLimits {
        frag_limit: 20,
        time_limit_minutes: 15,
        capture_limit: 5,
        warmup_seconds: 20,
        gametype: GameType::Ffa,
    };

    // Below fraglimit and below timelimit (even if tied 0-0) => Continue
    let early_tied = [
        human_player(0, TEAM_FREE, 0, 100),
        human_player(1, TEAM_FREE, 0, 200),
    ];
    assert_eq!(
        check_exit_rules(&limits, 60_000, 0, &early_tied, 0, 0),
        ExitDecision::Continue,
        "tied score before any limit continues normally"
    );

    // Spectator with score >= fraglimit is ignored
    let spec_high = [
        human_player(0, TEAM_FREE, 10, 100),
        human_player(1, TEAM_SPECTATOR, 50, 200),
    ];
    assert_eq!(
        check_exit_rules(&limits, 60_000, 0, &spec_high, 0, 0),
        ExitDecision::Continue,
        "spectator score does not trigger fraglimit"
    );

    // Clean FFA fraglimit victory
    let ffa_win = [
        human_player(0, TEAM_FREE, 20, 100),
        human_player(1, TEAM_FREE, 18, 200),
    ];
    assert_eq!(
        check_exit_rules(&limits, 120_000, 0, &ffa_win, 0, 0),
        ExitDecision::ExitMatch {
            reason: ExitReason::FragLimit
        },
        "FFA leader hitting fraglimit exits"
    );
    assert_eq!(
        ExitReason::FragLimit.log_message(),
        "Fraglimit hit.",
        "FragLimit log string"
    );

    // Simultaneous 20-20 tie at fraglimit => sudden-death overtime
    let ffa_tied_at_limit = [
        human_player(0, TEAM_FREE, 20, 100),
        human_player(1, TEAM_FREE, 20, 200),
    ];
    assert_eq!(
        check_exit_rules(&limits, 120_000, 0, &ffa_tied_at_limit, 0, 0),
        ExitDecision::SuddenDeathOvertime,
        "tied top scores at fraglimit enter sudden-death overtime"
    );
}

#[test]
fn check_exit_rules_ctf_capturelimit_and_tdm_fraglimit() {
    let ctf_limits = MatchLimits {
        frag_limit: 5,
        time_limit_minutes: 0,
        capture_limit: 8,
        warmup_seconds: 0,
        gametype: GameType::Ctf,
    };
    let ctf_players = [
        human_player(0, TEAM_RED, 50, 100),
        human_player(1, TEAM_BLUE, 10, 200),
    ];

    // Individual frag scores do not trigger fraglimit in CTF
    assert_eq!(
        check_exit_rules(&ctf_limits, 100_000, 0, &ctf_players, 4, 3),
        ExitDecision::Continue,
        "fraglimit is ignored in CTF"
    );

    // Capturelimit hit cleanly by red
    assert_eq!(
        check_exit_rules(&ctf_limits, 100_000, 0, &ctf_players, 8, 5),
        ExitDecision::ExitMatch {
            reason: ExitReason::CaptureLimit
        },
        "CTF red hitting capturelimit exits"
    );
    assert_eq!(
        ExitReason::CaptureLimit.log_message(),
        "Capturelimit hit.",
        "CaptureLimit log string"
    );

    // Capturelimit hit while teams tied => sudden death
    assert_eq!(
        check_exit_rules(&ctf_limits, 100_000, 0, &ctf_players, 8, 8),
        ExitDecision::SuddenDeathOvertime,
        "CTF tied at capturelimit enters sudden death"
    );

    // TDM uses team scores against fraglimit
    let tdm_limits = MatchLimits {
        frag_limit: 30,
        time_limit_minutes: 0,
        capture_limit: 1,
        warmup_seconds: 0,
        gametype: GameType::Team,
    };
    assert_eq!(
        check_exit_rules(&tdm_limits, 100_000, 0, &ctf_players, 10, 30),
        ExitDecision::ExitMatch {
            reason: ExitReason::FragLimit
        },
        "TDM blue team hitting fraglimit exits"
    );
}

#[test]
fn check_exit_rules_timelimit_clean_vs_sudden_death_and_sanitization() {
    let limits = MatchLimits {
        frag_limit: 50,
        time_limit_minutes: 10,
        capture_limit: 0,
        warmup_seconds: 20,
        gametype: GameType::Ffa,
    };

    let untied = [
        human_player(0, TEAM_FREE, 14, 100),
        human_player(1, TEAM_FREE, 11, 200),
    ];
    // 1 ms before 10 minutes
    assert_eq!(
        check_exit_rules(&limits, 609_999, 10_000, &untied, 0, 0),
        ExitDecision::Continue,
        "1ms before timelimit continues"
    );
    // Exact timelimit elapsed with clear leader
    assert_eq!(
        check_exit_rules(&limits, 610_000, 10_000, &untied, 0, 0),
        ExitDecision::ExitMatch {
            reason: ExitReason::TimeLimit
        },
        "timelimit with leader exits cleanly"
    );
    assert_eq!(
        ExitReason::TimeLimit.log_message(),
        "Timelimit hit.",
        "TimeLimit log string"
    );

    // Exact timelimit elapsed while tied => SuddenDeathOvertime
    let tied = [
        human_player(0, TEAM_FREE, 14, 100),
        human_player(1, TEAM_FREE, 14, 200),
        human_player(2, TEAM_FREE, 7, 300),
    ];
    assert!(
        score_is_tied(GameType::Ffa, &tied, 0, 0),
        "top two scores tied"
    );
    assert_eq!(
        check_exit_rules(&limits, 610_000, 10_000, &tied, 0, 0),
        ExitDecision::SuddenDeathOvertime,
        "timelimit while tied triggers sudden-death overtime"
    );

    // Tie broken 5 seconds later => exits immediately on TimeLimit
    let tie_broken = [
        human_player(0, TEAM_FREE, 14, 100),
        human_player(1, TEAM_FREE, 15, 200),
        human_player(2, TEAM_FREE, 7, 300),
    ];
    assert_eq!(
        check_exit_rules(&limits, 615_000, 10_000, &tie_broken, 0, 0),
        ExitDecision::ExitMatch {
            reason: ExitReason::TimeLimit
        },
        "breaking tie in overtime finishes match on timelimit"
    );

    // 1-player server is never considered tied (matches C ScoreIsTied)
    let solo = [human_player(0, TEAM_FREE, 0, 100)];
    assert!(
        !score_is_tied(GameType::Ffa, &solo, 0, 0),
        "single playing client is never tied"
    );
    assert_eq!(
        check_exit_rules(&limits, 610_000, 10_000, &solo, 0, 0),
        ExitDecision::ExitMatch {
            reason: ExitReason::TimeLimit
        },
        "solo server rotates cleanly on timelimit"
    );

    // Negative and overflow limits sanitize to disabled (0)
    let bad_limits = MatchLimits {
        frag_limit: -5,
        time_limit_minutes: MAX_TIMELIMIT_MINUTES + 1,
        capture_limit: -1,
        warmup_seconds: 0,
        gametype: GameType::Ffa,
    };
    assert_eq!(
        bad_limits.sanitized_time_limit_minutes(),
        0,
        "overflow timelimit sanitized to 0"
    );
    assert_eq!(
        bad_limits.sanitized_frag_limit(),
        0,
        "negative fraglimit sanitized to 0"
    );
    assert_eq!(
        bad_limits.sanitized_capture_limit(),
        0,
        "negative capturelimit sanitized to 0"
    );
    assert_eq!(
        check_exit_rules(&bad_limits, 1_000_000, 0, &untied, 0, 0),
        ExitDecision::Continue,
        "sanitized zero limits do not exit"
    );
}

#[test]
fn vote_state_majority_pass_delayed_execution_and_duplicate_guard() {
    let mut vote = VoteState::new();
    assert_eq!(
        vote.check_vote(1_000, 4),
        VoteOutcome::Idle,
        "idle before vote starts"
    );
    assert_eq!(
        vote.cast_vote(0, VoteChoice::Yes),
        Err(VoteError::NoVoteInProgress),
        "casting without active vote fails"
    );
    assert_eq!(
        vote.start_vote(0, "   ", 1_000),
        Err(VoteError::EmptyCommand),
        "blank vote command rejected"
    );

    // Client 0 starts vote (auto-casts Yes #1)
    assert_eq!(
        vote.start_vote(0, "map q3dm17", 1_000),
        Ok(()),
        "start_vote succeeds"
    );
    assert!(vote.is_active(), "vote active");
    assert_eq!(vote.vote_yes(), 1, "caller auto-voted yes");
    assert_eq!(vote.vote_no(), 0, "zero no votes initially");
    assert!(vote.has_voted(0), "caller recorded as having voted");

    // Duplicate vote guard: caller and repeat voters rejected; second vote rejected
    assert_eq!(
        vote.start_vote(1, "map_restart", 1_100),
        Err(VoteError::VoteInProgress),
        "cannot start overlapping vote"
    );
    assert_eq!(
        vote.cast_vote(0, VoteChoice::Yes),
        Err(VoteError::AlreadyVoted),
        "caller cannot vote twice"
    );
    assert_eq!(
        vote.vote_yes(),
        1,
        "rejected duplicate did not increment yes"
    );

    // 4 voting clients: need > 2 yes votes (i.e. 3) to pass
    assert_eq!(
        vote.cast_vote(1, VoteChoice::Yes),
        Ok(()),
        "client 1 votes yes"
    );
    assert_eq!(
        vote.cast_vote(1, VoteChoice::No),
        Err(VoteError::AlreadyVoted),
        "client 1 cannot vote a second time"
    );
    assert_eq!(
        vote.check_vote(2_000, 4),
        VoteOutcome::InProgress,
        "2/4 yes is not yet > 4/2"
    );

    assert_eq!(
        vote.cast_vote(2, VoteChoice::Yes),
        Ok(()),
        "client 2 casts 3rd yes vote"
    );
    assert_eq!(
        vote.check_vote(2_500, 4),
        VoteOutcome::Passed {
            command: "map q3dm17".to_owned(),
            execute_at_ms: 2_500 + VOTE_EXECUTE_DELAY_MS,
        },
        "3/4 yes passes and schedules 3s delayed execution"
    );
    assert!(!vote.is_active(), "vote closes upon passing");

    // Execution triggers strictly when voteExecuteTime < level.time
    assert_eq!(
        vote.check_vote(5_500, 4),
        VoteOutcome::Idle,
        "not yet executed at exact execute_at_ms (strict <)"
    );
    assert_eq!(
        vote.check_vote(5_501, 4),
        VoteOutcome::Execute {
            command: "map q3dm17".to_owned(),
        },
        "executes command once level_time_ms > execute_at_ms"
    );
    assert_eq!(
        vote.check_vote(6_000, 4),
        VoteOutcome::Idle,
        "command executes only once"
    );
}

#[test]
fn vote_state_majority_fail_and_30s_expiry() {
    // Majority fail: 4 voters, 1 yes (caller), 2 no => 2 >= 4/2 fails
    let mut vote = VoteState::new();
    assert_eq!(
        vote.start_vote(0, "fraglimit 50", 10_000),
        Ok(()),
        "start vote"
    );
    assert_eq!(vote.cast_vote(1, VoteChoice::No), Ok(()), "1st no vote");
    assert_eq!(
        vote.check_vote(11_000, 4),
        VoteOutcome::InProgress,
        "1 no out of 4 still in progress"
    );
    assert_eq!(vote.cast_vote(2, VoteChoice::No), Ok(()), "2nd no vote");
    assert_eq!(
        vote.check_vote(12_000, 4),
        VoteOutcome::Failed,
        "2 no >= 4/2 fails immediately"
    );
    assert!(!vote.is_active(), "vote cleared after failure");

    // 30-second timeout expiry
    assert_eq!(
        vote.start_vote(0, "timelimit 20", 50_000),
        Ok(()),
        "start fresh vote after previous failure"
    );
    assert_eq!(
        vote.check_vote(50_000 + VOTE_TIME_MS - 1, 4),
        VoteOutcome::InProgress,
        "still active 1ms before 30s timeout"
    );
    assert_eq!(
        vote.check_vote(50_000 + VOTE_TIME_MS, 4),
        VoteOutcome::TimedOut,
        "expires at exact 30s (VOTE_TIME_MS)"
    );
    assert!(!vote.is_active(), "vote cleared after timeout");
}

#[test]
fn warmup_state_countdown_resets_and_match_start() {
    let ffa_limits = MatchLimits {
        warmup_seconds: 10,
        gametype: GameType::Ffa,
        ..MatchLimits::default()
    };
    let mut warmup = WarmupState::for_match(GameType::Ffa, WarmupMode::Enabled);
    assert_eq!(
        warmup.phase(),
        WarmupPhase::WaitingForPlayers,
        "enabled warmup starts waiting"
    );
    assert_eq!(warmup.warmup_time_ms(), -1, "CS_WARMUP = -1 while waiting");

    // 1 player -> stays waiting
    let one_player = [human_player(0, TEAM_FREE, 0, 100)];
    assert_eq!(
        warmup.step_warmup(&ffa_limits, 1_000, &one_player),
        WarmupStep::WaitingForPlayers,
        "FFA needs at least 2 players"
    );

    // 2 players -> starts countdown with C's (warmup_seconds - 1) * 1000 fudge
    let two_players = [
        human_player(0, TEAM_FREE, 0, 100),
        human_player(1, TEAM_FREE, 0, 500),
    ];
    assert_eq!(
        warmup.step_warmup(&ffa_limits, 2_000, &two_players),
        WarmupStep::CountingDown {
            remaining_ms: 9_000,
            end_time_ms: 11_000,
        },
        "countdown starts at t + (10 - 1) * 1000"
    );
    assert_eq!(warmup.warmup_time_ms(), 11_000, "CS_WARMUP end timestamp");

    // 0 players during map_restart grace window preserves countdown state
    assert_eq!(
        warmup.step_warmup(&ffa_limits, 3_000, &[]),
        WarmupStep::CountingDown {
            remaining_ms: 8_000,
            end_time_ms: 11_000,
        },
        "zero playing clients preserves state"
    );

    // Dropping to 1 player resets back to WaitingForPlayers
    assert_eq!(
        warmup.step_warmup(&ffa_limits, 4_000, &one_player),
        WarmupStep::WaitingForPlayers,
        "dropping below 2 players resets warmup"
    );
    assert_eq!(warmup.warmup_time_ms(), -1, "reset CS_WARMUP to -1");

    // Rejoining starts fresh countdown and expires strictly past end_time_ms
    assert_eq!(
        warmup.step_warmup(&ffa_limits, 5_000, &two_players),
        WarmupStep::CountingDown {
            remaining_ms: 9_000,
            end_time_ms: 14_000,
        },
        "restarted countdown"
    );
    assert_eq!(
        warmup.step_warmup(&ffa_limits, 14_000, &two_players),
        WarmupStep::CountingDown {
            remaining_ms: 0,
            end_time_ms: 14_000,
        },
        "not expired at exact end_time_ms (strict >)"
    );
    assert_eq!(
        warmup.step_warmup(&ffa_limits, 14_100, &two_players),
        WarmupStep::StartMatch,
        "triggers StartMatch once level_time_ms > end_time_ms"
    );
    assert!(warmup.is_restarted(), "restarted flag set");

    warmup.mark_restart_complete();
    assert_eq!(
        warmup.step_warmup(&ffa_limits, 15_000, &two_players),
        WarmupStep::Live,
        "live after restart completes"
    );

    // Team game requires >= 1 player on each team
    let ctf_limits = MatchLimits {
        warmup_seconds: 5,
        gametype: GameType::Ctf,
        ..MatchLimits::default()
    };
    let mut team_warmup = WarmupState::waiting();
    let two_red = [
        human_player(0, TEAM_RED, 0, 100),
        human_player(1, TEAM_RED, 0, 200),
    ];
    assert_eq!(
        team_warmup.step_warmup(&ctf_limits, 1_000, &two_red),
        WarmupStep::WaitingForPlayers,
        "CTF with 2 red and 0 blue waits for blue"
    );
    let red_and_blue = [
        human_player(0, TEAM_RED, 0, 100),
        human_player(1, TEAM_BLUE, 0, 200),
    ];
    assert_eq!(
        team_warmup.step_warmup(&ctf_limits, 2_000, &red_and_blue),
        WarmupStep::CountingDown {
            remaining_ms: 4_000,
            end_time_ms: 6_000,
        },
        "CTF with red and blue starts countdown"
    );
}

#[test]
fn find_intermission_point_aims_at_target_and_falls_back_to_spawn() {
    // 1. Intermission with target
    let mut cam = GEntity {
        inuse: true,
        classname: "info_player_intermission".to_owned(),
        origin: [100.0, 200.0, 50.0],
        angles: [0.0, 45.0, 0.0],
        target: "look_here".to_owned(),
        ..GEntity::default()
    };
    cam.s.origin = cam.origin;
    cam.s.angles = cam.angles;

    let mut target = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "look_here".to_owned(),
        origin: [100.0, 300.0, 50.0],
        ..GEntity::default()
    };
    target.s.origin = target.origin;

    let pose = find_intermission_point(&[cam.clone(), target]);
    assert_eq!(pose.origin, [100.0, 200.0, 50.0], "intermission origin");
    assert!(
        (pose.angles[1] - 90.0).abs() < 1e-4,
        "aims due +Y (yaw 90), got {:?}",
        pose.angles
    );
    assert!(
        pose.angles[0].abs() < 1e-4,
        "level pitch ~0, got {:?}",
        pose.angles
    );

    // 2. Intermission without target keeps its own angles
    cam.target.clear();
    let untargeted = find_intermission_point(&[cam]);
    assert_eq!(
        untargeted.angles,
        [0.0, 45.0, 0.0],
        "untargeted intermission preserves entity angles"
    );

    // 3. Fallback to spawn point when no info_player_intermission exists
    let mut near_spawn = GEntity {
        inuse: true,
        classname: "info_player_deathmatch".to_owned(),
        origin: [32.0, 0.0, 24.0],
        angles: [0.0, 180.0, 0.0],
        ..GEntity::default()
    };
    near_spawn.s.origin = near_spawn.origin;
    near_spawn.s.angles = near_spawn.angles;

    let mut far_spawn = GEntity {
        inuse: true,
        classname: "info_player_deathmatch".to_owned(),
        origin: [512.0, 0.0, 24.0],
        angles: [0.0, 270.0, 0.0],
        ..GEntity::default()
    };
    far_spawn.s.origin = far_spawn.origin;
    far_spawn.s.angles = far_spawn.angles;

    let fallback = find_intermission_point(&[near_spawn, far_spawn]);
    assert_eq!(
        fallback.origin,
        [512.0, 0.0, 24.0 + SPAWN_Z_OFFSET],
        "fallback selects furthest spawn with +9 Z offset"
    );
    assert_eq!(
        fallback.angles,
        [0.0, 270.0, 0.0],
        "fallback copies spawn angles"
    );

    // 4. Empty slice returns default pose without panicking
    assert_eq!(
        find_intermission_point(&[]),
        IntermissionPose::default(),
        "empty entity list yields default pose"
    );
}

#[test]
fn warmup_tournament_singleplayer_and_short_duration_edges() {
    // Tournament requires exactly 2 players; warmup_seconds <= 1 starts immediately
    let tourney_short = MatchLimits {
        warmup_seconds: 1,
        gametype: GameType::Tournament,
        ..MatchLimits::default()
    };
    let mut warmup = WarmupState::waiting();
    let one = [human_player(0, TEAM_FREE, 0, 100)];
    let two = [
        human_player(0, TEAM_FREE, 0, 100),
        human_player(1, TEAM_FREE, 0, 200),
    ];
    let three = [
        human_player(0, TEAM_FREE, 0, 100),
        human_player(1, TEAM_FREE, 0, 200),
        human_player(2, TEAM_FREE, 0, 300),
    ];
    assert_eq!(
        warmup.step_warmup(&tourney_short, 1_000, &one),
        WarmupStep::WaitingForPlayers,
        "tournament with 1 player waits"
    );
    assert_eq!(
        warmup.step_warmup(&tourney_short, 1_500, &three),
        WarmupStep::WaitingForPlayers,
        "tournament with 3 players waits (must equal 2)"
    );
    assert_eq!(
        warmup.step_warmup(&tourney_short, 2_000, &two),
        WarmupStep::Live,
        "warmup_seconds <= 1 goes straight to Live"
    );

    // reset_countdown mimics live g_warmup cvar modification
    let tourney_long = MatchLimits {
        warmup_seconds: 10,
        gametype: GameType::Tournament,
        ..MatchLimits::default()
    };
    let mut resettable = WarmupState::waiting();
    let _ = resettable.step_warmup(&tourney_long, 1_000, &two);
    assert!(
        matches!(resettable.phase(), WarmupPhase::Countdown { .. }),
        "countdown active before reset"
    );
    resettable.reset_countdown();
    assert_eq!(
        resettable.phase(),
        WarmupPhase::WaitingForPlayers,
        "reset_countdown returns to WaitingForPlayers"
    );

    // SinglePlayer is always live
    let sp_limits = MatchLimits {
        warmup_seconds: 20,
        gametype: GameType::SinglePlayer,
        ..MatchLimits::default()
    };
    let mut sp_warmup = WarmupState::for_match(GameType::SinglePlayer, WarmupMode::Enabled);
    assert_eq!(
        sp_warmup.step_warmup(&sp_limits, 1_000, &one),
        WarmupStep::Live,
        "SinglePlayer skips warmup"
    );
}

#[test]
fn find_intermission_point_seeded_and_no_humans_spawn_filter() {
    let mut cam = GEntity {
        inuse: true,
        classname: "info_player_intermission".to_owned(),
        origin: [0.0, 0.0, 0.0],
        target: "multi".to_owned(),
        ..GEntity::default()
    };
    cam.s.origin = cam.origin;
    let t1 = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "multi".to_owned(),
        origin: [100.0, 0.0, 0.0],
        ..GEntity::default()
    };
    let t2 = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "multi".to_owned(),
        origin: [0.0, 100.0, 0.0],
        ..GEntity::default()
    };
    let mut seed = 42;
    let pose = find_intermission_point_seeded(&[cam, t1, t2], &mut seed);
    assert!(
        pose.angles[1].abs() < 1e-4 || (pose.angles[1] - 90.0).abs() < 1e-4,
        "seeded intermission aims at one of the matching targets, got {:?}",
        pose.angles
    );

    // Fallback prefers human-eligible spawn over FL_NO_HUMANS spawn
    let bot_only_far = GEntity {
        inuse: true,
        classname: "info_player_deathmatch".to_owned(),
        flags: 0x0000_4000, // FL_NO_HUMANS
        origin: [2000.0, 0.0, 0.0],
        ..GEntity::default()
    };
    let human_near = GEntity {
        inuse: true,
        classname: "info_player_deathmatch".to_owned(),
        origin: [100.0, 0.0, 24.0],
        ..GEntity::default()
    };
    let pose_human = find_intermission_point(&[bot_only_far, human_near]);
    assert_eq!(
        pose_human.origin,
        [100.0, 0.0, 24.0 + SPAWN_Z_OFFSET],
        "fallback skips FL_NO_HUMANS spot when human spot exists"
    );
}

#[test]
fn level_frame_loop_queues_intermission_and_suppresses_timelimit_in_warmup() {
    let limits = MatchLimits {
        frag_limit: 5,
        time_limit_minutes: 1,
        capture_limit: 0,
        warmup_seconds: 10,
        gametype: GameType::Ffa,
    };
    let mut entities = vec![
        GEntity {
            inuse: true,
            classname: "info_player_intermission".to_owned(),
            origin: [0.0, 0.0, 128.0],
            target: "cam_t".to_owned(),
            ..GEntity::default()
        },
        GEntity {
            inuse: true,
            classname: "target_position".to_owned(),
            targetname: "cam_t".to_owned(),
            origin: [100.0, 0.0, 128.0],
            ..GEntity::default()
        },
    ];

    // While warmup is active, elapsed time past timelimit does not end the match.
    let mut warmup_level = LevelFrameState::new(0, limits, WarmupMode::Enabled);
    let mut low_players = [
        human_player(0, TEAM_FREE, 2, 100),
        human_player(1, TEAM_FREE, 1, 200),
    ];
    let warmup_report = warmup_level.run_frame(90_000, &mut entities, &mut low_players);
    assert_eq!(
        warmup_report.exit_decision,
        Some(ExitDecision::Continue),
        "timelimit suppressed while warmup is active"
    );

    // Live match: fraglimit hit -> intermission queued -> BeginIntermission after delay.
    let mut level = LevelFrameState::new(1_000, limits, WarmupMode::Disabled);
    let mut players = [
        human_player(0, TEAM_FREE, 5, 100),
        human_player(1, TEAM_FREE, 2, 200),
    ];

    let report1 = level.run_frame(2_000, &mut entities, &mut players);
    assert_eq!(
        report1.exit_decision,
        Some(ExitDecision::ExitMatch {
            reason: ExitReason::FragLimit
        }),
        "fraglimit triggers match exit"
    );
    assert!(
        matches!(level.intermission, IntermissionState::Queued { .. }),
        "intermission queued for delay"
    );

    let report2 = level.run_frame(2_500, &mut entities, &mut players);
    assert_eq!(
        report2.began_intermission, None,
        "intermission waits INTERMISSION_DELAY_TIME_MS"
    );

    let report3 = level.run_frame(
        2_000 + INTERMISSION_DELAY_TIME_MS,
        &mut entities,
        &mut players,
    );
    let pose = report3
        .began_intermission
        .expect("intermission begins after delay");
    assert_eq!(
        pose.origin,
        [0.0, 0.0, 128.0],
        "camera at intermission spot"
    );
    assert!(pose.angles[1].abs() < 1e-4, "camera aimed along +X (yaw 0)");

    // Restarted level skips frames cleanly.
    level.restarted = true;
    let skipped = level.run_frame(4_000, &mut entities, &mut players);
    assert!(
        skipped.skipped_due_to_restart,
        "G_RunFrame returns early when level.restarted is set"
    );
}

#[test]
fn intermission_exit_readiness_timeout_and_nextmap_commands() {
    let t_start = 3_000;
    let mut state = IntermissionState::Active {
        started_at_ms: t_start,
        pose: IntermissionPose::default(),
        ready_exit_started_ms: None,
    };
    let one_ready = [
        IntermissionClientStatus {
            client_num: 0,
            connected: true,
            is_bot: false,
            ready: ClientReadyState::Ready,
        },
        IntermissionClientStatus {
            client_num: 1,
            connected: true,
            is_bot: false,
            ready: ClientReadyState::Waiting,
        },
    ];
    let all_ready = [
        one_ready[0],
        IntermissionClientStatus {
            ready: ClientReadyState::Ready,
            ..one_ready[1]
        },
    ];

    // SinglePlayer never exits automatically.
    assert_eq!(
        check_intermission_exit(
            &mut state,
            GameType::SinglePlayer,
            t_start + 60_000,
            &all_ready
        ),
        IntermissionExitOutcome::Stay { ready_mask: 0 },
        "SinglePlayer stays in intermission"
    );

    // 5s floor holds even if players are ready.
    assert_eq!(
        check_intermission_exit(
            &mut state,
            GameType::Ffa,
            t_start + INTERMISSION_MIN_WAIT_MS - 1,
            &all_ready
        ),
        IntermissionExitOutcome::Stay { ready_mask: 0b11 },
        "holds during 5s minimum wait"
    );

    // Partial ready starts 10s exit timeout, then exits once 10s elapses.
    assert_eq!(
        check_intermission_exit(
            &mut state,
            GameType::Ffa,
            t_start + INTERMISSION_MIN_WAIT_MS,
            &one_ready
        ),
        IntermissionExitOutcome::Stay { ready_mask: 0b01 },
        "first ready starts 10s exit timeout"
    );
    assert_eq!(
        check_intermission_exit(
            &mut state,
            GameType::Ffa,
            t_start + INTERMISSION_MIN_WAIT_MS + INTERMISSION_READY_TIMEOUT_MS,
            &one_ready
        ),
        IntermissionExitOutcome::ExitLevel { ready_mask: 0b01 },
        "exits once 10s timeout elapses"
    );

    // All ready after 5s exits immediately.
    let mut fast_state = IntermissionState::Active {
        started_at_ms: t_start,
        pose: IntermissionPose::default(),
        ready_exit_started_ms: None,
    };
    assert_eq!(
        check_intermission_exit(
            &mut fast_state,
            GameType::Ffa,
            t_start + INTERMISSION_MIN_WAIT_MS,
            &all_ready
        ),
        IntermissionExitOutcome::ExitLevel { ready_mask: 0b11 },
        "all human players ready exits immediately after 5s"
    );
}

#[test]
fn exit_level_command_selection_matches_c() {
    assert_eq!(
        exit_level_command(GameType::Tournament, "vstr d2", "map q3dm1"),
        (NextMapCommand::MapRestart, None),
        "tournament always restarts"
    );
    assert_eq!(
        exit_level_command(GameType::Ffa, "map_restart 0", "map q3dm1"),
        (NextMapCommand::VstrD1, Some("vstr d2")),
        "d1 map rotation branch"
    );
    assert_eq!(
        exit_level_command(GameType::Ffa, "vstr d2", ""),
        (NextMapCommand::VstrNextmap, None),
        "standard nextmap branch"
    );
    assert_eq!(
        NextMapCommand::MapRestart.as_command(),
        "map_restart 0\n",
        "MapRestart command text"
    );
    assert_eq!(
        NextMapCommand::VstrD1.as_command(),
        "vstr d1\n",
        "VstrD1 command text"
    );
    assert_eq!(
        NextMapCommand::VstrNextmap.as_command(),
        "vstr nextmap\n",
        "VstrNextmap command text"
    );
}

#[test]
fn asset_real_bsp_intermission_camera_q3dm1_and_q3dm17() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    let expected_maps = [
        ("q3dm1", [668.0_f32, 2304.0, 128.0], "t26"),
        ("q3dm17", [2112.0_f32, 64.0, 616.0], "t95"),
    ];

    for (map_name, expected_origin, expected_target) in expected_maps {
        let Ok(bytes) = paks.load_bsp(map_name) else {
            return;
        };
        let cm = ClipMap::load(&bytes).unwrap_or_else(|e| panic!("parse {map_name}.bsp: {e}"));
        let entities = spawn_map_entities(&cm.entity_string);

        let intermission = entities
            .iter()
            .find(|ent| ent.inuse && ent.classname == "info_player_intermission")
            .unwrap_or_else(|| panic!("{map_name} should contain info_player_intermission"));

        assert_eq!(
            intermission.target, expected_target,
            "{map_name} info_player_intermission target name"
        );
        let target_idx = find_by_targetname(&entities, &intermission.target, 0)
            .unwrap_or_else(|| panic!("{map_name} target '{}' not found", intermission.target));
        let target = &entities[target_idx];

        let pose = find_intermission_point(&entities);
        assert_eq!(
            pose.origin, expected_origin,
            "{map_name} intermission origin matches real map entity"
        );

        let dir = vector_subtract(&target.origin, &intermission.origin);
        let expected_angles = vectoangles(&dir);
        assert_eq!(
            pose.angles, expected_angles,
            "{map_name} intermission angles match vectoangles(target - origin)"
        );

        // Verify camera forward vector points directly at the target entity.
        let (forward, _, _) = angle_vectors(&pose.angles);
        let (dist, expected_dir) = vector_normalize2(&dir);
        assert!(dist > 1.0, "{map_name} target is separated from camera");
        let alignment = dot_product(&forward, &expected_dir);
        assert!(
            alignment > 0.9999,
            "{map_name} camera forward vector should aim at target (dot={alignment})"
        );
    }
}
