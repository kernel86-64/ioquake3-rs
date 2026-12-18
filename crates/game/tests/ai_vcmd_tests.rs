//! Integration tests for Quake III Arena's bot voice command interpreter
//! (`code/game/ai_vcmd.c`) and match rankings / accuracy / ELO tracker
//! (`code/game/g_rankings.c`).

use ioq3_game::ai_vcmd::{
    BotVoiceResponse, KillKind, MAX_RANKING_CLIENTS, MatchAward, MatchPhase, MatchRankings,
    NUM_TRACKED_WEAPONS, ParsedVoiceChat, PlayerMatchStats, VoiceChatId, VoiceChatMode,
    VoiceDelivery, VoiceGoalIntent, WeaponStats, compute_rating_deltas, handle_bot_voice_command,
    parse_voice_chat_command,
};
use ioq3_game::bg_public::{
    EF_AWARD_EXCELLENT, EF_AWARD_GAUNTLET, EF_AWARD_IMPRESSIVE, WP_BFG, WP_GAUNTLET,
    WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN, WP_RAILGUN,
    WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use ioq3_game::g_team::{
    CTF_CAPTURE_BONUS, CTF_FRAG_CARRIER_BONUS, CTF_RECOVERY_BONUS, CTF_RETURN_FLAG_ASSIST_BONUS,
};

fn assert_approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

fn require_player(rankings: &MatchRankings, client_num: usize) -> &PlayerMatchStats {
    let Some(stats) = rankings.player(client_num) else {
        panic!("expected player slot {client_num} to be registered");
    };
    stats
}

#[test]
fn voice_chat_id_round_trip_and_exact_q3a_tokens() {
    let expected_pairs = [
        (VoiceChatId::GetFlag, "getflag"),
        (VoiceChatId::Offense, "offense"),
        (VoiceChatId::Defend, "defend"),
        (VoiceChatId::DefendFlag, "defendflag"),
        (VoiceChatId::Patrol, "patrol"),
        (VoiceChatId::Camp, "camp"),
        (VoiceChatId::FollowMe, "followme"),
        (VoiceChatId::FollowFlagCarrier, "followflagcarrier"),
        (VoiceChatId::ReturnFlag, "returnflag"),
        (VoiceChatId::StartLeader, "startleader"),
        (VoiceChatId::StopLeader, "stopleader"),
        (VoiceChatId::WhoIsLeader, "whoisleader"),
        (VoiceChatId::WantOnDefense, "wantondefense"),
        (VoiceChatId::WantOnOffense, "wantonoffense"),
        (VoiceChatId::OnGetFlag, "ongetflag"),
        (VoiceChatId::OnDefense, "ondefense"),
        (VoiceChatId::OnPatrol, "onpatrol"),
        (VoiceChatId::OnCamp, "oncamp"),
        (VoiceChatId::OnFollow, "onfollow"),
        (VoiceChatId::OnReturnFlag, "onreturnflag"),
        (VoiceChatId::InPosition, "inposition"),
        (VoiceChatId::WantToKill, "wanttokill"),
        (VoiceChatId::KillInsult, "kill_insult"),
        (VoiceChatId::Taunt, "taunt"),
        (VoiceChatId::Praise, "praise"),
        (VoiceChatId::Yes, "yes"),
        (VoiceChatId::No, "no"),
    ];

    assert_eq!(
        VoiceChatId::ALL.len(),
        expected_pairs.len(),
        "VoiceChatId::ALL must cover every voice chat variant"
    );

    for (id, expected_token) in expected_pairs {
        assert_eq!(
            id.as_token(),
            expected_token,
            "canonical Q3A token mismatch for {id:?}"
        );
        assert_eq!(
            id.to_string(),
            expected_token,
            "Display output must match as_token for {id:?}"
        );
        assert_eq!(
            VoiceChatId::from_token(expected_token),
            Some(id),
            "round-trip from_token failed for {expected_token:?}"
        );
    }
}

#[test]
fn voice_chat_id_from_token_is_case_insensitive_and_rejects_unknown() {
    for id in VoiceChatId::ALL {
        let lower = id.as_token();
        let upper = lower.to_ascii_uppercase();
        let mixed: String = lower
            .chars()
            .enumerate()
            .map(|(idx, ch)| {
                if idx % 2 == 0 {
                    ch.to_ascii_uppercase()
                } else {
                    ch
                }
            })
            .collect();

        assert_eq!(
            VoiceChatId::from_token(&upper),
            Some(id),
            "uppercase token {upper:?} must parse as {id:?}"
        );
        assert_eq!(
            VoiceChatId::from_token(&mixed),
            Some(id),
            "mixed-case token {mixed:?} must parse as {id:?}"
        );
    }

    let invalid = [
        "",
        " ",
        "get_flag",
        "defend_flag",
        "killinsult",
        "oncamping",
        "getflag ",
        " getflag",
        "unknown_voice_cmd",
    ];
    for token in invalid {
        assert_eq!(
            VoiceChatId::from_token(token),
            None,
            "invalid token {token:?} must return None"
        );
    }
}

#[test]
fn handle_bot_voice_command_tactical_directives() {
    let sender = 3;
    let bot = 7;

    let cases = [
        (
            VoiceChatId::GetFlag,
            VoiceGoalIntent::GetFlag,
            Some(VoiceChatId::OnGetFlag),
        ),
        (
            VoiceChatId::Offense,
            VoiceGoalIntent::GetFlag,
            Some(VoiceChatId::OnGetFlag),
        ),
        (
            VoiceChatId::Defend,
            VoiceGoalIntent::DefendBase,
            Some(VoiceChatId::OnDefense),
        ),
        (
            VoiceChatId::DefendFlag,
            VoiceGoalIntent::DefendBase,
            Some(VoiceChatId::OnDefense),
        ),
        (
            VoiceChatId::Patrol,
            VoiceGoalIntent::Patrol,
            Some(VoiceChatId::OnPatrol),
        ),
        (
            VoiceChatId::Camp,
            VoiceGoalIntent::CampAt(sender),
            Some(VoiceChatId::OnCamp),
        ),
        (
            VoiceChatId::FollowMe,
            VoiceGoalIntent::Follow(sender),
            Some(VoiceChatId::OnFollow),
        ),
        (
            VoiceChatId::FollowFlagCarrier,
            VoiceGoalIntent::FollowCarrier,
            Some(VoiceChatId::OnFollow),
        ),
        (
            VoiceChatId::ReturnFlag,
            VoiceGoalIntent::ReturnFlag,
            Some(VoiceChatId::OnReturnFlag),
        ),
    ];

    for (cmd, expected_goal, expected_reply) in cases {
        let resp = handle_bot_voice_command(cmd, sender, bot, Some(sender));
        assert_eq!(
            resp.new_goal_tag, expected_goal,
            "goal intent mismatch for directive {cmd:?}"
        );
        assert_eq!(
            resp.reply_voice, expected_reply,
            "reply voice mismatch for directive {cmd:?}"
        );
        assert_eq!(
            resp.announce_leader, None,
            "tactical directive {cmd:?} must not announce a leader"
        );
    }

    let self_follow = handle_bot_voice_command(VoiceChatId::FollowMe, bot, bot, None);
    assert_eq!(
        self_follow,
        BotVoiceResponse::unchanged(),
        "bot must ignore a self-targeted FollowMe directive"
    );
}

#[test]
fn handle_bot_voice_command_leadership_protocol() {
    let sender = 2;
    let bot = 5;
    let other = 9;

    let start = handle_bot_voice_command(VoiceChatId::StartLeader, sender, bot, None);
    assert_eq!(
        start,
        BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::SetLeader(sender),
            reply_voice: None,
            announce_leader: None,
        },
        "StartLeader must assign sender as leader without reply"
    );

    let stop_by_leader =
        handle_bot_voice_command(VoiceChatId::StopLeader, sender, bot, Some(sender));
    assert_eq!(
        stop_by_leader,
        BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::ClearLeader,
            reply_voice: None,
            announce_leader: None,
        },
        "StopLeader from current leader must clear leader"
    );

    let stop_by_non_leader =
        handle_bot_voice_command(VoiceChatId::StopLeader, other, bot, Some(sender));
    assert_eq!(
        stop_by_non_leader,
        BotVoiceResponse::unchanged(),
        "StopLeader from non-leader must leave current leader unchanged"
    );

    let stop_without_leader = handle_bot_voice_command(VoiceChatId::StopLeader, sender, bot, None);
    assert_eq!(
        stop_without_leader,
        BotVoiceResponse::unchanged(),
        "StopLeader with no active leader must be a no-op"
    );

    let who_when_bot_leads =
        handle_bot_voice_command(VoiceChatId::WhoIsLeader, sender, bot, Some(bot));
    assert_eq!(
        who_when_bot_leads,
        BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::Unchanged,
            reply_voice: Some(VoiceChatId::StartLeader),
            announce_leader: Some(bot),
        },
        "WhoIsLeader when bot is leader must announce bot with StartLeader reply"
    );

    let who_when_other_leads =
        handle_bot_voice_command(VoiceChatId::WhoIsLeader, sender, bot, Some(other));
    assert_eq!(
        who_when_other_leads,
        BotVoiceResponse::unchanged(),
        "WhoIsLeader when another client leads must stay silent"
    );

    let who_when_none_leads = handle_bot_voice_command(VoiceChatId::WhoIsLeader, sender, bot, None);
    assert_eq!(
        who_when_none_leads,
        BotVoiceResponse::unchanged(),
        "WhoIsLeader with no leader must stay silent"
    );
}

#[test]
fn handle_bot_voice_command_preferences_and_non_directives() {
    for pref_cmd in [VoiceChatId::WantOnDefense, VoiceChatId::WantOnOffense] {
        let resp = handle_bot_voice_command(pref_cmd, 1, 4, None);
        assert_eq!(
            resp,
            BotVoiceResponse {
                new_goal_tag: VoiceGoalIntent::Unchanged,
                reply_voice: Some(VoiceChatId::Yes),
                announce_leader: None,
            },
            "preference command {pref_cmd:?} must acknowledge with Yes without changing LTG"
        );
    }

    let passive = [
        VoiceChatId::OnGetFlag,
        VoiceChatId::OnDefense,
        VoiceChatId::OnPatrol,
        VoiceChatId::OnCamp,
        VoiceChatId::OnFollow,
        VoiceChatId::OnReturnFlag,
        VoiceChatId::InPosition,
        VoiceChatId::WantToKill,
        VoiceChatId::KillInsult,
        VoiceChatId::Taunt,
        VoiceChatId::Praise,
        VoiceChatId::Yes,
        VoiceChatId::No,
    ];
    for cmd in passive {
        let resp = handle_bot_voice_command(cmd, 1, 4, Some(4));
        assert_eq!(
            resp,
            BotVoiceResponse::unchanged(),
            "non-directive voice chat {cmd:?} must return unchanged response"
        );
    }
}

#[test]
fn parse_voice_chat_command_wire_format_and_say_all_filter() {
    assert_eq!(
        parse_voice_chat_command(VoiceChatMode::Team, "0 3 5 getflag"),
        Some(ParsedVoiceChat {
            delivery: VoiceDelivery::AudioAndText,
            sender_client: 3,
            color: 5,
            command: VoiceChatId::GetFlag,
        }),
        "valid team voice chat payload must parse"
    );

    assert_eq!(
        parse_voice_chat_command(VoiceChatMode::Tell, "1 12 6 FOLLOWME"),
        Some(ParsedVoiceChat {
            delivery: VoiceDelivery::VoiceOnly,
            sender_client: 12,
            color: 6,
            command: VoiceChatId::FollowMe,
        }),
        "voice-only private tell payload must parse case-insensitively"
    );

    assert_eq!(
        parse_voice_chat_command(VoiceChatMode::All, "0 3 2 getflag"),
        None,
        "SAY_ALL voice chats must be ignored matching BotVoiceChatCommand"
    );

    for malformed in [
        "",
        "0 3 5",
        "bad 3 5 getflag",
        "0 -1 5 getflag",
        "0 3 5 nope",
    ] {
        assert_eq!(
            parse_voice_chat_command(VoiceChatMode::Team, malformed),
            None,
            "malformed wire payload {malformed:?} must return None"
        );
    }
}

#[test]
fn weapon_stats_accuracy_handles_zero_shots_and_caps_at_100() {
    let empty = WeaponStats::default();
    assert_eq!(
        empty.accuracy_percent(),
        0,
        "zero shots must yield 0% accuracy without dividing by zero"
    );

    let zero_shots_with_hits = WeaponStats {
        shots: 0,
        hits: 5,
        kills: 0,
        deaths: 0,
    };
    assert_eq!(
        zero_shots_with_hits.accuracy_percent(),
        0,
        "hits with zero shots must safely return 0%"
    );

    let quarter = WeaponStats {
        shots: 40,
        hits: 10,
        kills: 2,
        deaths: 1,
    };
    assert_eq!(quarter.accuracy_percent(), 25, "10/40 hits must be 25%");

    let one_third = WeaponStats {
        shots: 3,
        hits: 1,
        kills: 0,
        deaths: 0,
    };
    assert_eq!(
        one_third.accuracy_percent(),
        33,
        "integer accuracy must truncate 1/3 to 33%"
    );

    let splash_overhit = WeaponStats {
        shots: 10,
        hits: 15,
        kills: 5,
        deaths: 0,
    };
    assert_eq!(
        splash_overhit.accuracy_percent(),
        100,
        "multi-target splash hits above shot count must clamp to 100%"
    );

    let large_counts = WeaponStats {
        shots: u32::MAX,
        hits: u32::MAX / 2,
        kills: 0,
        deaths: 0,
    };
    assert_eq!(
        large_counts.accuracy_percent(),
        49,
        "large shot/hit totals must not overflow u32 intermediate multiplication"
    );
}

#[test]
fn player_match_stats_metrics_zero_safe_and_accurate() {
    let fresh = PlayerMatchStats::new(0, "Ranger");
    assert_eq!(
        fresh.overall_accuracy_percent(),
        0,
        "fresh player overall accuracy must be 0%"
    );
    assert_approx(fresh.kd_ratio(), 0.0, 1e-6, "fresh player K/D");
    assert_eq!(
        fresh.efficiency_percent(),
        0,
        "fresh player efficiency must be 0%"
    );
    assert_eq!(
        fresh.favorite_weapon(),
        None,
        "fresh player must have no favorite weapon"
    );

    let mut undefeated = PlayerMatchStats::new(1, "Visor");
    undefeated.frags = 12;
    undefeated.deaths = 0;
    assert_approx(
        undefeated.kd_ratio(),
        12.0,
        1e-6,
        "undefeated player K/D must equal frag count",
    );
    assert_eq!(
        undefeated.efficiency_percent(),
        100,
        "undefeated player with frags must have 100% efficiency"
    );

    let mut veteran = PlayerMatchStats::new(2, "Sarge");
    veteran.frags = 15;
    veteran.deaths = 5;
    veteran.weapons[WP_RAILGUN] = WeaponStats {
        shots: 20,
        hits: 10,
        kills: 8,
        deaths: 1,
    };
    veteran.weapons[WP_MACHINEGUN] = WeaponStats {
        shots: 80,
        hits: 20,
        kills: 7,
        deaths: 4,
    };
    assert_approx(veteran.kd_ratio(), 3.0, 1e-6, "15/5 K/D must be 3.0");
    assert_eq!(
        veteran.efficiency_percent(),
        75,
        "15 / (15 + 5) efficiency must be 75%"
    );
    assert_eq!(
        veteran.overall_accuracy_percent(),
        30,
        "(10 + 20) / (20 + 80) overall accuracy must be 30%"
    );
    assert_eq!(
        veteran.favorite_weapon(),
        Some(WP_RAILGUN),
        "Railgun has the highest kills and must be favorite weapon"
    );
}

#[test]
fn favorite_weapon_tie_breaking_and_wp_none_ignored() {
    let mut stats = PlayerMatchStats::new(0, "Crash");
    stats.weapons[WP_NONE] = WeaponStats {
        shots: 999,
        hits: 999,
        kills: 999,
        deaths: 0,
    };
    assert_eq!(
        stats.favorite_weapon(),
        None,
        "WP_NONE must never be selected as favorite weapon"
    );

    // Activity-only (no kills yet): weapon with more hits wins.
    stats.weapons[WP_SHOTGUN] = WeaponStats {
        shots: 10,
        hits: 4,
        kills: 0,
        deaths: 0,
    };
    stats.weapons[WP_PLASMAGUN] = WeaponStats {
        shots: 30,
        hits: 9,
        kills: 0,
        deaths: 0,
    };
    assert_eq!(
        stats.favorite_weapon(),
        Some(WP_PLASMAGUN),
        "without kills, weapon with more hits must win"
    );

    // Equal kills break ties by hits, then shots.
    stats.weapons[WP_ROCKET_LAUNCHER] = WeaponStats {
        shots: 12,
        hits: 8,
        kills: 4,
        deaths: 0,
    };
    stats.weapons[WP_RAILGUN] = WeaponStats {
        shots: 15,
        hits: 8,
        kills: 4,
        deaths: 0,
    };
    assert_eq!(
        stats.favorite_weapon(),
        Some(WP_RAILGUN),
        "equal kills and hits must break tie by higher shots"
    );

    // Higher kills always beats higher volume.
    stats.weapons[WP_LIGHTNING] = WeaponStats {
        shots: 5,
        hits: 5,
        kills: 5,
        deaths: 0,
    };
    assert_eq!(
        stats.favorite_weapon(),
        Some(WP_LIGHTNING),
        "strictly higher kills must win regardless of shots"
    );
}

fn build_ctf_match_simulation() -> MatchRankings {
    let mut rankings = MatchRankings::new();
    assert_eq!(
        NUM_TRACKED_WEAPONS, 10,
        "NUM_TRACKED_WEAPONS must cover WP_NONE..WP_BFG (10 slots)"
    );

    for (slot, name) in [(0, "Sarge"), (1, "Visor"), (2, "Ranger"), (3, "Crash")] {
        assert!(
            rankings.register_player(slot, name).is_some(),
            "registering client {slot} must succeed"
        );
    }

    // Sarge (0): Railgun sharpshooter + CTF flag capture + flag carrier kill.
    for _ in 0..10 {
        rankings.record_shot(0, WP_RAILGUN);
    }
    for _ in 0..7 {
        rankings.record_hit(0, WP_RAILGUN);
    }
    rankings.record_damage(Some(0), 1, 200);
    rankings.record_damage(Some(0), 2, 100);
    rankings.record_kill(0, 1, WP_RAILGUN, KillKind::Normal);
    rankings.record_kill(0, 2, WP_RAILGUN, KillKind::FlagCarrier);
    rankings.record_flag_capture(0);
    rankings.record_award(0, MatchAward::Impressive);
    rankings.record_award(0, MatchAward::Impressive);

    // Visor (1): Rocket + Gauntlet + flag return + flag assist + 1 suicide.
    for _ in 0..4 {
        rankings.record_shot(1, WP_ROCKET_LAUNCHER);
    }
    for _ in 0..2 {
        rankings.record_hit(1, WP_ROCKET_LAUNCHER);
    }
    // Gauntlet swings do not count as shots; only hits count (matching g_rankings.c).
    rankings.record_shot(1, WP_GAUNTLET);
    rankings.record_shot(1, WP_GAUNTLET);
    rankings.record_hit(1, WP_GAUNTLET);
    rankings.record_damage(Some(1), 3, 150);
    rankings.record_damage(Some(1), 1, 50);
    rankings.record_damage(None, 1, 25);
    rankings.record_kill(1, 3, WP_ROCKET_LAUNCHER, KillKind::Normal);
    rankings.record_kill(1, 2, WP_GAUNTLET, KillKind::Normal);
    rankings.record_flag_return(1);
    rankings.record_flag_assist(1);
    rankings.record_suicide(1, WP_ROCKET_LAUNCHER);
    rankings.record_award(1, MatchAward::Excellent);

    // Ranger (2): 1 BFG kill, 1 team kill, 1 self-kill via record_kill(2, 2, ...).
    rankings.record_shot(2, WP_BFG);
    rankings.record_hit(2, WP_BFG);
    rankings.record_kill(2, 3, WP_BFG, KillKind::Normal);
    rankings.record_kill(2, 0, WP_GRENADE_LAUNCHER, KillKind::TeamKill);
    rankings.record_kill(2, 2, WP_GRENADE_LAUNCHER, KillKind::Normal);

    // Crash (3): 1 machinegun kill, 2 deaths (from Visor & Ranger).
    for _ in 0..5 {
        rankings.record_shot(3, WP_MACHINEGUN);
    }
    rankings.record_hit(3, WP_MACHINEGUN);
    rankings.record_kill(3, 1, WP_MACHINEGUN, KillKind::Normal);

    rankings
}

#[test]
fn match_rankings_ctf_simulation_scores_and_standings() {
    let rankings = build_ctf_match_simulation();
    assert_eq!(
        rankings.active_player_count(),
        4,
        "four players must be active"
    );

    let sarge = require_player(&rankings, 0);
    assert_eq!(
        sarge.score,
        1 + (1 + CTF_FRAG_CARRIER_BONUS) + CTF_CAPTURE_BONUS,
        "Sarge score must reflect frag + carrier bonus + capture bonus"
    );
    assert_eq!(sarge.frags, 2, "Sarge must have 2 frags");
    assert_eq!(sarge.deaths, 1, "Sarge must have 1 death from Ranger TK");
    assert_eq!(sarge.flag_captures, 1, "Sarge must have 1 flag capture");
    assert_eq!(
        sarge.flag_carrier_kills, 1,
        "Sarge must have 1 flag carrier kill"
    );
    assert_eq!(sarge.impressive, 2, "Sarge must have 2 Impressive awards");
    assert_eq!(
        sarge.favorite_weapon(),
        Some(WP_RAILGUN),
        "Sarge favorite weapon must be Railgun"
    );

    let visor = require_player(&rankings, 1);
    assert_eq!(
        visor.score,
        1 + 1 + CTF_RECOVERY_BONUS + CTF_RETURN_FLAG_ASSIST_BONUS - 1,
        "Visor score must be +2 frags +1 return +1 assist -1 suicide = 3"
    );
    assert_eq!(visor.frags, 2, "Visor must have 2 frags");
    assert_eq!(visor.deaths, 3, "Visor must have 3 deaths");
    assert_eq!(visor.suicides, 1, "Visor must have 1 suicide");
    assert_eq!(visor.flag_returns, 1, "Visor must have 1 flag return");
    assert_eq!(visor.flag_assists, 1, "Visor must have 1 flag assist");
    assert_eq!(
        visor.gauntlet_kills, 1,
        "Visor gauntlet kill must increment gauntlet_kills"
    );
    assert_eq!(visor.excellent, 1, "Visor must have 1 Excellent award");

    let ranger = require_player(&rankings, 2);
    assert_eq!(ranger.score, -1, "Ranger score must be +1 - 1 - 1 = -1");
    assert_eq!(ranger.frags, 1, "Ranger must have 1 frag");
    assert_eq!(ranger.team_kills, 1, "Ranger must have 1 team kill");
    assert_eq!(
        ranger.suicides, 1,
        "Self-targeted record_kill must register as suicide"
    );
    assert_eq!(ranger.deaths, 3, "Ranger must have 3 deaths");

    let crash = require_player(&rankings, 3);
    assert_eq!(crash.score, 1, "Crash must have score 1");

    // Standings order: Sarge (9) > Visor (3) > Crash (1) > Ranger (-1).
    let order: Vec<usize> = rankings
        .sorted_standings()
        .iter()
        .map(|p| p.client_num)
        .collect();
    assert_eq!(
        order,
        vec![0, 1, 3, 2],
        "standings must sort descending by score"
    );
}

#[test]
fn match_rankings_ctf_simulation_accuracy_damage_and_awards() {
    let rankings = build_ctf_match_simulation();

    let sarge = require_player(&rankings, 0);
    assert_eq!(sarge.damage_given, 300, "Sarge must have 300 damage given");
    assert_eq!(
        sarge.weapons[WP_RAILGUN].accuracy_percent(),
        70,
        "Sarge railgun accuracy must be 70%"
    );
    assert_eq!(
        sarge.overall_accuracy_percent(),
        70,
        "Sarge overall accuracy must be 70%"
    );

    let visor = require_player(&rankings, 1);
    assert_eq!(
        visor.weapons[WP_GAUNTLET].shots, 1,
        "Gauntlet shots must only count on hit (g_rankings.c parity)"
    );
    assert_eq!(
        visor.weapons[WP_GAUNTLET].accuracy_percent(),
        100,
        "Gauntlet hit must yield 100% weapon accuracy"
    );
    assert_eq!(
        visor.overall_accuracy_percent(),
        60,
        "Visor overall accuracy: (2 + 1) / (4 + 1) = 60%"
    );
    assert_eq!(
        visor.damage_given, 150,
        "Visor self-damage must not count toward damage_given"
    );
    assert_eq!(
        visor.damage_taken, 275,
        "Visor damage_taken must include enemy (200) + self (50) + world (25)"
    );

    let crash = require_player(&rankings, 3);
    assert_eq!(crash.overall_accuracy_percent(), 20, "Crash 1/5 = 20%");

    // EF_AWARD_* conversion parity.
    assert_eq!(
        MatchAward::from_ef_flag(EF_AWARD_IMPRESSIVE),
        Some(MatchAward::Impressive),
        "EF_AWARD_IMPRESSIVE must map to MatchAward::Impressive"
    );
    assert_eq!(
        MatchAward::from_ef_flag(EF_AWARD_EXCELLENT),
        Some(MatchAward::Excellent),
        "EF_AWARD_EXCELLENT must map to MatchAward::Excellent"
    );
    assert_eq!(
        MatchAward::from_ef_flag(EF_AWARD_GAUNTLET),
        Some(MatchAward::Gauntlet),
        "EF_AWARD_GAUNTLET must map to MatchAward::Gauntlet"
    );
    assert_eq!(
        MatchAward::from_ef_flag(0),
        None,
        "zero flag must not map to an award"
    );
}

#[test]
fn match_rankings_slot_bounds_warmup_and_lifecycle() {
    let mut rankings = MatchRankings::new();
    for client in 0..MAX_RANKING_CLIENTS {
        assert!(
            rankings
                .register_player(client, format!("Bot{client}"))
                .is_some(),
            "slot {client} must be within 64-client capacity"
        );
    }
    assert_eq!(
        rankings.active_player_count(),
        MAX_RANKING_CLIENTS,
        "all 64 slots must be active"
    );
    assert!(
        rankings
            .register_player(MAX_RANKING_CLIENTS, "Overflow")
            .is_none(),
        "slot 64 must be rejected"
    );
    assert!(
        rankings.player(MAX_RANKING_CLIENTS).is_none(),
        "reading out-of-range slot must return None"
    );

    // Warmup phase suppresses all telemetry (matches level.warmupTime != 0 in g_rankings.c).
    rankings.set_phase(MatchPhase::Warmup);
    assert_eq!(
        rankings.phase(),
        MatchPhase::Warmup,
        "phase must report Warmup"
    );
    rankings.record_shot(0, WP_RAILGUN);
    rankings.record_hit(0, WP_RAILGUN);
    rankings.record_kill(0, 1, WP_RAILGUN, KillKind::Normal);
    rankings.record_suicide(0, WP_ROCKET_LAUNCHER);
    rankings.record_damage(Some(0), 1, 100);
    rankings.record_flag_capture(0);
    rankings.record_flag_return(0);
    rankings.record_flag_assist(0);
    rankings.record_award(0, MatchAward::Gauntlet);

    let p0 = require_player(&rankings, 0);
    assert_eq!(p0.score, 0, "warmup must not alter score");
    assert_eq!(p0.frags, 0, "warmup must not alter frags");
    assert_eq!(p0.damage_given, 0, "warmup must not alter damage");
    assert_eq!(
        p0.weapons[WP_RAILGUN].shots, 0,
        "warmup must not record shots"
    );

    // Active phase resumes recording and ignores invalid weapon / unregistered client indices.
    rankings.set_phase(MatchPhase::Active);
    let removed = rankings.unregister_player(0);
    assert!(removed.is_some(), "unregistering slot 0 must return stats");
    assert_eq!(
        rankings.active_player_count(),
        MAX_RANKING_CLIENTS - 1,
        "active count must decrement after unregister"
    );

    rankings.record_shot(0, WP_RAILGUN);
    rankings.record_shot(1, WP_NONE);
    rankings.record_shot(1, NUM_TRACKED_WEAPONS);
    rankings.record_hit(1, 999);
    rankings.record_kill(999, 1, 999, KillKind::Normal);

    let p1 = require_player(&rankings, 1);
    assert_eq!(
        p1.deaths, 1,
        "kill by out-of-range attacker still safely records victim death without panicking"
    );
    assert_eq!(
        p1.weapons[WP_NONE].shots, 0,
        "WP_NONE must never accumulate shots"
    );

    rankings.reset();
    assert_eq!(
        rankings.active_player_count(),
        0,
        "reset must clear all 64 slots"
    );
    assert!(
        rankings.sorted_standings().is_empty(),
        "standings must be empty after reset"
    );
}

#[test]
fn sorted_standings_deterministic_tie_breakers() {
    let mut rankings = MatchRankings::new();
    for (id, name) in [(4, "D"), (3, "C"), (2, "B"), (1, "A"), (0, "Z")] {
        assert!(
            rankings.register_player(id, name).is_some(),
            "registering tie-break player {id} must succeed"
        );
    }

    // All 5 players have score = 10; break ties by frags, deaths, damage_given, client_num.
    if let Some(p) = rankings.player_mut(4) {
        p.score = 10;
        p.frags = 12;
        p.deaths = 5;
        p.damage_given = 500;
    }
    if let Some(p) = rankings.player_mut(3) {
        p.score = 10;
        p.frags = 10;
        p.deaths = 2;
        p.damage_given = 400;
    }
    if let Some(p) = rankings.player_mut(2) {
        p.score = 10;
        p.frags = 10;
        p.deaths = 4;
        p.damage_given = 900;
    }
    if let Some(p) = rankings.player_mut(1) {
        p.score = 10;
        p.frags = 10;
        p.deaths = 4;
        p.damage_given = 600;
    }
    if let Some(p) = rankings.player_mut(0) {
        p.score = 10;
        p.frags = 10;
        p.deaths = 4;
        p.damage_given = 600;
    }

    let order: Vec<usize> = rankings
        .sorted_standings()
        .iter()
        .map(|p| p.client_num)
        .collect();
    assert_eq!(
        order,
        vec![4, 3, 2, 0, 1],
        "tie-breakers must order by higher frags, fewer deaths, higher damage, lower client_num"
    );
}

#[test]
fn elo_rating_deltas_duel_exact_values_and_upset_asymmetry() {
    let k = 32.0_f32;

    // Equal 1500 vs 1500 win: +16 / -16.
    let equal_win = compute_rating_deltas(&[(0, 1500.0), (1, 1500.0)], &[(0, 15), (1, 8)], k);
    assert_eq!(equal_win.len(), 2, "must emit one delta per rated player");
    assert_approx(equal_win[0].1, 16.0, 1e-4, "equal duel winner delta");
    assert_approx(equal_win[1].1, -16.0, 1e-4, "equal duel loser delta");

    // Equal 1500 vs 1500 tie: 0 / 0.
    let equal_tie = compute_rating_deltas(&[(0, 1500.0), (1, 1500.0)], &[(0, 10), (1, 10)], k);
    assert_approx(equal_tie[0].1, 0.0, 1e-5, "equal duel tie player 0");
    assert_approx(equal_tie[1].1, 0.0, 1e-5, "equal duel tie player 1");

    // Upset: 1200 beats 1600 -> expected = 1/11, delta = 32 * (1 - 1/11) = 320/11.
    let expected_upset = 320.0_f32 / 11.0_f32;
    let upset = compute_rating_deltas(&[(0, 1200.0), (1, 1600.0)], &[(0, 20), (1, 19)], k);
    assert_approx(upset[0].1, expected_upset, 1e-3, "upset underdog gain");
    assert_approx(upset[1].1, -expected_upset, 1e-3, "upset favorite loss");

    // Expected result: 1600 beats 1200 -> delta = 32 * (1 - 10/11) = 32/11.
    let expected_fav = 32.0_f32 / 11.0_f32;
    let fav_win = compute_rating_deltas(&[(0, 1200.0), (1, 1600.0)], &[(0, 5), (1, 20)], k);
    assert_approx(fav_win[0].1, -expected_fav, 1e-3, "expected underdog loss");
    assert_approx(fav_win[1].1, expected_fav, 1e-3, "expected favorite gain");

    assert!(
        upset[0].1 > fav_win[1].1 * 5.0,
        "beating a much stronger player must yield a far larger rating gain than an expected win"
    );

    // Draw between 1200 and 1600: underdog gains 32 * (0.5 - 1/11), favorite loses the same.
    let expected_draw = 32.0_f32 * (0.5_f32 - 1.0_f32 / 11.0_f32);
    let draw = compute_rating_deltas(&[(0, 1200.0), (1, 1600.0)], &[(0, 12), (1, 12)], k);
    assert_approx(draw[0].1, expected_draw, 1e-3, "unequal draw underdog gain");
    assert_approx(
        draw[1].1,
        -expected_draw,
        1e-3,
        "unequal draw favorite loss",
    );
}

#[test]
fn elo_rating_deltas_multiplayer_zero_sum_and_monotonicity() {
    let k = 32.0_f32;

    // 4-player equal-rated lobby: strict monotonicity + zero-sum.
    let equal_ratings = [(0, 1500.0), (1, 1500.0), (2, 1500.0), (3, 1500.0)];
    let standings = [(0, 30), (1, 20), (2, 20), (3, 5)];
    let deltas = MatchRankings::compute_rating_deltas(&equal_ratings, &standings, k);

    let sum: f32 = deltas.iter().map(|&(_, d)| d).sum();
    assert_approx(
        sum,
        0.0,
        1e-4,
        "4-player equal-rated deltas must be zero-sum",
    );
    assert!(
        deltas[0].1 > deltas[1].1,
        "1st place must gain more than tied 2nd"
    );
    assert_approx(
        deltas[1].1,
        deltas[2].1,
        1e-5,
        "tied equal-rated players must receive identical deltas",
    );
    assert!(
        deltas[2].1 > deltas[3].1,
        "tied 2nd place must outgain last place"
    );
    assert!(deltas[0].1 > 0.0, "1st place must have positive delta");
    assert!(deltas[3].1 < 0.0, "last place must have negative delta");

    // 8-player varied-skill lobby (with negative scores and ties): exact zero-sum & bounded.
    let varied_ratings = [
        (0, 1100.0),
        (1, 1350.0),
        (2, 1480.0),
        (3, 1520.0),
        (4, 1650.0),
        (5, 1790.0),
        (6, 1950.0),
        (7, 2100.0),
    ];
    let varied_standings = [
        (0, 18),
        (1, 25),
        (2, 18),
        (3, 12),
        (4, 31),
        (5, 9),
        (6, 25),
        (7, -2),
    ];
    let varied_deltas = compute_rating_deltas(&varied_ratings, &varied_standings, k);
    let varied_sum: f32 = varied_deltas.iter().map(|&(_, d)| d).sum();
    assert_approx(
        varied_sum,
        0.0,
        1e-4,
        "8-player varied-skill rating deltas must satisfy zero-sum invariant",
    );
    for &(client, delta) in &varied_deltas {
        assert!(
            delta.is_finite() && delta.abs() <= k + 1e-4,
            "client {client} delta {delta} must stay finite and bounded by K={k}"
        );
    }

    // MatchRankings::rating_deltas_for_match end-to-end integration.
    let mut rankings = MatchRankings::new();
    let _ = rankings.register_player(0, "Alpha");
    let _ = rankings.register_player(1, "Beta");
    let _ = rankings.register_player(2, "Gamma");
    rankings.record_kill(0, 1, WP_RAILGUN, KillKind::Normal);
    rankings.record_kill(0, 2, WP_RAILGUN, KillKind::Normal);
    rankings.record_kill(1, 2, WP_ROCKET_LAUNCHER, KillKind::Normal);

    let match_deltas =
        rankings.rating_deltas_for_match(&[(0, 1500.0), (1, 1500.0), (2, 1500.0)], 32.0);
    let match_sum: f32 = match_deltas.iter().map(|&(_, d)| d).sum();
    assert_approx(match_sum, 0.0, 1e-4, "match deltas must be zero-sum");
    assert_approx(match_deltas[0].1, 16.0, 1e-4, "1st of 3 equal gains +16");
    assert_approx(match_deltas[1].1, 0.0, 1e-4, "2nd of 3 equal breaks even");
    assert_approx(match_deltas[2].1, -16.0, 1e-4, "3rd of 3 equal loses -16");
}

#[test]
fn elo_rating_deltas_edge_cases_and_unmatched_clients() {
    let k = 32.0_f32;

    // Unmatched player in ratings gets 0.0 without breaking zero-sum among participants.
    let with_spectator = compute_rating_deltas(
        &[(0, 1400.0), (1, 1600.0), (9, 1500.0)],
        &[(0, 15), (1, 10)],
        k,
    );
    assert_eq!(with_spectator[2].0, 9, "spectator client ID preserved");
    assert_approx(
        with_spectator[2].1,
        0.0,
        1e-6,
        "unmatched client delta is 0",
    );
    assert_approx(
        with_spectator[0].1 + with_spectator[1].1,
        0.0,
        1e-4,
        "active participants remain zero-sum",
    );

    assert!(
        compute_rating_deltas(&[], &[], k).is_empty(),
        "empty input must return empty deltas"
    );
    let solo = compute_rating_deltas(&[(0, 1500.0)], &[(0, 10)], k);
    assert_eq!(solo.len(), 1, "single player input returns 1 entry");
    assert_approx(solo[0].1, 0.0, 1e-6, "single player delta must be 0");

    for bad_k in [0.0_f32, -16.0_f32, f32::NAN, f32::INFINITY] {
        let out = compute_rating_deltas(&[(0, 1500.0), (1, 1500.0)], &[(0, 20), (1, 5)], bad_k);
        assert_approx(out[0].1, 0.0, 1e-6, "invalid k_factor must yield 0 delta");
        assert_approx(out[1].1, 0.0, 1e-6, "invalid k_factor must yield 0 delta");
    }
}
