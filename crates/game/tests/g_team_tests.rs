//! Unit and integration tests for `g_team` (CTF flags, scoring, frag bonuses,
//! team balancing, `target_location` callouts, and client session persistence).

use std::path::Path;

use ioq3_game::bg_public::{
    EF_AWARD_DEFEND, GT_CTF, GT_FFA, GT_TEAM, GT_TOURNAMENT, GTS_BLUETEAM_SCORED,
    GTS_BLUETEAM_TOOK_LEAD, GTS_REDTEAM_SCORED, GTS_REDTEAM_TOOK_LEAD, GTS_TEAMS_ARE_TIED,
    PW_BLUEFLAG, PW_REDFLAG, TEAM_BLUE, TEAM_FREE, TEAM_RED, TEAM_SPECTATOR,
};
use ioq3_game::g_spawn::parse_entity_lump;
use ioq3_game::g_team::{
    CTF_ATTACKER_PROTECT_RADIUS, CTF_CAPTURE_BONUS, CTF_CARRIER_DANGER_PROTECT_BONUS,
    CTF_CARRIER_DANGER_PROTECT_TIMEOUT, CTF_CARRIER_PROTECT_BONUS, CTF_CARRIER_PROTECT_TIMEOUT,
    CTF_FLAG_BONUS, CTF_FLAG_DEFENSE_BONUS, CTF_FLAG_DEFENSE_TIMEOUT, CTF_FLAG_RETURN_TIME,
    CTF_FRAG_CARRIER_ASSIST_BONUS, CTF_FRAG_CARRIER_ASSIST_TIMEOUT, CTF_FRAG_CARRIER_BONUS,
    CTF_RECOVERY_BONUS, CTF_RETURN_FLAG_ASSIST_BONUS, CTF_RETURN_FLAG_ASSIST_TIMEOUT,
    CTF_SPAWN_Z_OFFSET, CTF_TARGET_PROTECT_RADIUS, CTF_TEAM_BONUS, CaptureAssistFlags,
    ClearHurtCarrier, ClientSession, CtfSpawnKind, CtfTouchOutcome, FlagCarryState, FlagStatus,
    FragBonusContext, FragBonusKind, InitSessionParams, SessionDecodeError, SpectatorState, Team,
    TeamAutoJoin, TeamGameState, TeamOverlayEntry, TeamTargetLocation, capture_teammate_assist,
    decode_session_cvar, encode_session_cvar, extract_ctf_map_entities,
    format_teamplay_info_message, in_pvs, init_session_data, on_same_team, pick_team,
    select_ctf_spawn_point, session_cvar_name, should_clear_world_session, team_check_hurt_carrier,
    team_frag_bonuses, team_get_location, team_get_location_in_pvs, team_get_location_msg,
    touch_flag,
};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

#[test]
fn ctf_constants_match_standard_q3a_values() {
    assert_eq!(CTF_CAPTURE_BONUS, 5, "capture bonus");
    assert_eq!(CTF_TEAM_BONUS, 0, "standard Q3A team capture bonus");
    assert_eq!(CTF_RECOVERY_BONUS, 1, "flag recovery bonus");
    assert_eq!(CTF_FLAG_BONUS, 0, "standard Q3A enemy flag pickup bonus");
    assert_eq!(CTF_FRAG_CARRIER_BONUS, 2, "frag carrier bonus");
    assert_eq!(CTF_FLAG_RETURN_TIME, 40_000, "auto-return timeout");
    assert_eq!(
        CTF_CARRIER_DANGER_PROTECT_TIMEOUT, 8_000,
        "danger protect window"
    );
    assert_eq!(
        CTF_CARRIER_PROTECT_TIMEOUT, 10_000,
        "carrier protect window"
    );
    assert_eq!(CTF_FLAG_DEFENSE_TIMEOUT, 10_000, "flag defense window");
    assert_eq!(
        CTF_RETURN_FLAG_ASSIST_TIMEOUT, 10_000,
        "return assist window"
    );
    assert_eq!(
        CTF_FRAG_CARRIER_ASSIST_TIMEOUT, 10_000,
        "frag carrier assist window"
    );
    assert!(
        (CTF_TARGET_PROTECT_RADIUS - 1000.0).abs() < f32::EPSILON,
        "target protect radius"
    );
    assert!(
        (CTF_ATTACKER_PROTECT_RADIUS - 1000.0).abs() < f32::EPSILON,
        "attacker protect radius"
    );
    assert_eq!(CTF_CARRIER_DANGER_PROTECT_BONUS, 2, "danger protect bonus");
    assert_eq!(CTF_CARRIER_PROTECT_BONUS, 1, "carrier protect bonus");
    assert_eq!(CTF_FLAG_DEFENSE_BONUS, 1, "flag defense bonus");
    assert_eq!(CTF_RETURN_FLAG_ASSIST_BONUS, 1, "return assist bonus");
    assert_eq!(
        CTF_FRAG_CARRIER_ASSIST_BONUS, 2,
        "frag carrier assist bonus"
    );
}

#[test]
fn team_helpers_and_on_same_team_match_c() {
    assert_eq!(Team::Red.other_team(), Team::Blue, "red -> blue");
    assert_eq!(Team::Blue.other_team(), Team::Red, "blue -> red");
    assert_eq!(Team::Free.other_team(), Team::Free, "free -> free");
    assert_eq!(
        Team::Spectator.other_team(),
        Team::Spectator,
        "spectator -> spectator"
    );

    assert_eq!(Team::Red.team_name(), "RED", "red name");
    assert_eq!(Team::Blue.team_name(), "BLUE", "blue name");
    assert_eq!(Team::Spectator.team_name(), "SPECTATOR", "spectator name");
    assert_eq!(Team::Free.team_name(), "FREE", "free name");

    assert_eq!(Team::Red.color_string(), "^1", "red color");
    assert_eq!(Team::Blue.color_string(), "^4", "blue color");
    assert_eq!(Team::Spectator.color_string(), "^3", "spectator color");
    assert_eq!(Team::Free.color_string(), "^7", "free color");

    assert_eq!(Team::from_i32(TEAM_FREE), Some(Team::Free), "from 0");
    assert_eq!(Team::from_i32(TEAM_RED), Some(Team::Red), "from 1");
    assert_eq!(Team::from_i32(TEAM_BLUE), Some(Team::Blue), "from 2");
    assert_eq!(
        Team::from_i32(TEAM_SPECTATOR),
        Some(Team::Spectator),
        "from 3"
    );
    assert_eq!(Team::from_i32(-1), None, "negative invalid team");
    assert_eq!(Team::from_i32(4), None, "out-of-range invalid team");
    assert_eq!(Team::try_from(TEAM_RED), Ok(Team::Red), "TryFrom red");
    assert_eq!(Team::try_from(99), Err(99), "TryFrom invalid");
    assert_eq!(i32::from(Team::Blue), TEAM_BLUE, "Into i32 blue");

    assert_eq!(Team::Red.flag_powerup(), Some(PW_REDFLAG), "red powerup");
    assert_eq!(Team::Blue.flag_powerup(), Some(PW_BLUEFLAG), "blue powerup");
    assert_eq!(Team::Free.flag_powerup(), None, "free has no flag powerup");
    assert_eq!(
        Team::from_flag_classname("team_CTF_redflag"),
        Some(Team::Red),
        "red flag classname"
    );
    assert_eq!(
        Team::from_flag_classname("team_CTF_blueflag"),
        Some(Team::Blue),
        "blue flag classname"
    );
    assert_eq!(
        Team::from_flag_classname("item_quad"),
        None,
        "non-flag classname"
    );

    assert!(
        !on_same_team(GT_FFA, Team::Free, Team::Free),
        "FFA players are never on same team"
    );
    assert!(on_same_team(GT_TEAM, Team::Red, Team::Red), "TDM same team");
    assert!(
        !on_same_team(GT_CTF, Team::Red, Team::Blue),
        "CTF opposite teams"
    );
}

#[test]
fn touch_flag_rejects_noop_and_invalid_touches() {
    let mut state = TeamGameState::new([100.0, -500.0, 64.0], [100.0, 500.0, 64.0], 3);
    assert_eq!(
        state.flag_status_configstring(),
        "00",
        "initial CS_FLAGSTATUS"
    );
    assert_eq!(
        state.capture_limit_reached(),
        None,
        "capture limit not reached"
    );

    // Touching own flag at base without carrying enemy flag does nothing.
    assert_eq!(
        touch_flag(
            &mut state,
            Team::Red,
            Team::Red,
            FlagCarryState::NotCarrying,
            1_000,
        ),
        CtfTouchOutcome::NoAction,
        "own flag empty-handed"
    );
    // Spectator cannot interact with flags.
    assert_eq!(
        touch_flag(
            &mut state,
            Team::Spectator,
            Team::Blue,
            FlagCarryState::NotCarrying,
            1_100,
        ),
        CtfTouchOutcome::NoAction,
        "spectator touch ignored"
    );
    // Already-taken enemy flag cannot be picked up again.
    let _ = touch_flag(
        &mut state,
        Team::Red,
        Team::Blue,
        FlagCarryState::NotCarrying,
        2_000,
    );
    assert_eq!(
        touch_flag(
            &mut state,
            Team::Red,
            Team::Blue,
            FlagCarryState::NotCarrying,
            2_100,
        ),
        CtfTouchOutcome::NoAction,
        "already taken flag cannot be picked up"
    );
}

#[test]
fn full_ctf_flag_lifecycle_and_cs_flagstatus_encoding() {
    let red_base = [100.0, -500.0, 64.0];
    let blue_base = [100.0, 500.0, 64.0];
    let mut state = TeamGameState::new(red_base, blue_base, 3);
    let empty = FlagCarryState::NotCarrying;
    let carrying = FlagCarryState::CarryingEnemyFlag;
    let picked = CtfTouchOutcome::PickedUp {
        bonus: CTF_FLAG_BONUS,
    };

    // Blue grabs Red flag -> "10".
    assert_eq!(
        touch_flag(&mut state, Team::Blue, Team::Red, empty, 2_000),
        picked,
        "blue takes red"
    );
    assert_eq!(
        state.flag_status_configstring(),
        "10",
        "red taken, blue base"
    );
    assert_eq!(state.red_taken_time, 2_000, "red_taken_time recorded");

    // Red grabs Blue flag simultaneously -> "11".
    assert_eq!(
        touch_flag(&mut state, Team::Red, Team::Blue, empty, 2_500),
        picked,
        "red takes blue"
    );
    assert_eq!(state.flag_status_configstring(), "11", "both flags taken");

    // Blue carrier is fragged -> Red flag drops -> "21".
    let red_drop_pos = [120.0, 0.0, 64.0];
    assert!(
        state.drop_flag(Team::Red, red_drop_pos, 5_000),
        "drop red flag"
    );
    state.record_carrier_frag(Team::Red, 5_000);
    assert_eq!(
        state.flag_status_configstring(),
        "21",
        "red dropped, blue taken"
    );
    assert_eq!(
        state.flag_origin(Team::Red),
        Some(red_drop_pos),
        "dropped origin"
    );

    // Red returns own dropped flag -> "01".
    let returned = CtfTouchOutcome::Returned {
        bonus: CTF_RECOVERY_BONUS,
    };
    assert_eq!(
        touch_flag(&mut state, Team::Red, Team::Red, empty, 6_000),
        returned,
        "red returns"
    );
    assert_eq!(
        state.flag_status_configstring(),
        "01",
        "red base, blue taken"
    );
    assert_eq!(
        state.flag_origin(Team::Red),
        Some(red_base),
        "snapped to base"
    );
    assert_eq!(
        state.red_last_returned_time,
        Some(6_000),
        "return time stamped"
    );

    // Red carrier reaches Red base at t=9_000 -> Capture with both assists active!
    let both = CaptureAssistFlags::RETURN_FLAG | CaptureAssistFlags::FRAG_CARRIER;
    let captured = CtfTouchOutcome::Captured {
        scorer_bonus: CTF_CAPTURE_BONUS,
        team_score: 1,
        assist_flags: both,
    };
    assert_eq!(
        touch_flag(&mut state, Team::Red, Team::Red, carrying, 9_000),
        captured,
        "capture"
    );
    assert_eq!((state.red_score, state.blue_score), (1, 0), "score 1-0");
    assert_eq!(
        (state.last_capture_team, state.last_flag_capture_time),
        (Some(Team::Red), Some(9_000)),
        "capture metadata recorded"
    );
    assert_eq!(
        (
            state.flag_status_configstring(),
            state.flag_origin(Team::Blue)
        ),
        ("00".to_owned(), Some(blue_base)),
        "flags reset to base on capture"
    );
    assert_eq!(
        both.total_assist_bonus(),
        CTF_RETURN_FLAG_ASSIST_BONUS + CTF_FRAG_CARRIER_ASSIST_BONUS,
        "combined assist bonus is 3"
    );
}

#[test]
fn all_nine_cs_flagstatus_combinations_and_drop_timeout() {
    let cases = [
        (FlagStatus::AtBase, FlagStatus::AtBase, "00"),
        (FlagStatus::AtBase, FlagStatus::Taken, "01"),
        (FlagStatus::AtBase, FlagStatus::Dropped, "02"),
        (FlagStatus::Taken, FlagStatus::AtBase, "10"),
        (FlagStatus::Taken, FlagStatus::Taken, "11"),
        (FlagStatus::Taken, FlagStatus::Dropped, "12"),
        (FlagStatus::Dropped, FlagStatus::AtBase, "20"),
        (FlagStatus::Dropped, FlagStatus::Taken, "21"),
        (FlagStatus::Dropped, FlagStatus::Dropped, "22"),
    ];

    let mut state = TeamGameState::new([0.0; 3], [1000.0, 0.0, 0.0], 0);
    for (red, blue, expected) in cases {
        let _ = state.set_flag_status(Team::Red, red);
        let _ = state.set_flag_status(Team::Blue, blue);
        assert_eq!(
            state.flag_status_configstring(),
            expected,
            "CS_FLAGSTATUS for ({red:?}, {blue:?})"
        );
        let mut chars = expected.chars();
        assert_eq!(
            FlagStatus::from_ctf_char(chars.next().unwrap()),
            Some(red),
            "parse red status char"
        );
        assert_eq!(
            FlagStatus::from_ctf_char(chars.next().unwrap()),
            Some(blue),
            "parse blue status char"
        );
    }

    // Verify C flagStatus_t discriminant round-trip (FLAG_DROPPED == 4).
    assert_eq!(FlagStatus::AtBase.to_c_flag_status(), 0, "FLAG_ATBASE");
    assert_eq!(FlagStatus::Taken.to_c_flag_status(), 1, "FLAG_TAKEN");
    assert_eq!(FlagStatus::Dropped.to_c_flag_status(), 4, "FLAG_DROPPED");
    assert_eq!(
        FlagStatus::from_c_flag_status(4),
        Some(FlagStatus::Dropped),
        "from FLAG_DROPPED"
    );

    // Dropped flag auto-return timeout at 40_000ms.
    let mut timeout_state = TeamGameState::new([10.0, 20.0, 30.0], [500.0, 600.0, 700.0], 0);
    timeout_state.drop_flag(Team::Blue, [250.0, 250.0, 50.0], 10_000);
    assert_eq!(
        timeout_state.check_dropped_flag_timeouts(49_999),
        Vec::<Team>::new(),
        "not expired at 39_999ms"
    );
    assert_eq!(
        timeout_state.blue_status,
        FlagStatus::Dropped,
        "still dropped before 40s"
    );
    assert_eq!(
        timeout_state.check_dropped_flag_timeouts(50_000),
        vec![Team::Blue],
        "auto-returned at exactly 40_000ms"
    );
    assert_eq!(
        timeout_state.blue_status,
        FlagStatus::AtBase,
        "blue flag returned to base"
    );
    assert_eq!(
        timeout_state.blue_flag_origin,
        [500.0, 600.0, 700.0],
        "blue flag origin restored to base"
    );
}

#[test]
fn add_team_score_sounds_capture_limit_and_assist_boundaries() {
    let mut state = TeamGameState::new([0.0; 3], [0.0; 3], 2);
    // 0-0 -> Red scores 1 -> Red took lead.
    assert_eq!(
        state.add_team_score(Team::Red, 1),
        Some(GTS_REDTEAM_TOOK_LEAD),
        "red takes lead 1-0"
    );
    // 1-0 -> Blue scores 1 -> Teams are tied.
    assert_eq!(
        state.add_team_score(Team::Blue, 1),
        Some(GTS_TEAMS_ARE_TIED),
        "blue ties 1-1"
    );
    // 1-1 -> Blue scores 1 -> Blue took lead (reaches capturelimit 2).
    assert_eq!(
        state.add_team_score(Team::Blue, 1),
        Some(GTS_BLUETEAM_TOOK_LEAD),
        "blue takes lead 1-2"
    );
    assert_eq!(
        state.capture_limit_reached(),
        Some(Team::Blue),
        "blue reached capturelimit 2"
    );
    // 1-2 -> Blue scores 1 -> Blue scored (already leading).
    assert_eq!(
        state.add_team_score(Team::Blue, 1),
        Some(GTS_BLUETEAM_SCORED),
        "blue extends lead 1-3"
    );
    // 1-3 -> Red scores 1 -> Red scored (still trailing).
    assert_eq!(
        state.add_team_score(Team::Red, 1),
        Some(GTS_REDTEAM_SCORED),
        "red scores while trailing 2-3"
    );

    // Assist timeout boundaries (strict `>` in C: t + 10_000 > now).
    assert_eq!(
        capture_teammate_assist(Some(1_000), Some(2_000), 10_999),
        (
            CaptureAssistFlags::RETURN_FLAG | CaptureAssistFlags::FRAG_CARRIER,
            3
        ),
        "both assists active at 9_999ms"
    );
    assert_eq!(
        capture_teammate_assist(Some(1_000), Some(2_000), 11_000),
        (CaptureAssistFlags::FRAG_CARRIER, 2),
        "return assist expires at exactly 10_000ms"
    );
    assert_eq!(
        capture_teammate_assist(Some(1_000), Some(2_000), 12_000),
        (CaptureAssistFlags::NONE, 0),
        "both assists expired"
    );
}

fn base_frag_ctx() -> FragBonusContext {
    FragBonusContext {
        attacker_id: 1,
        attacker_team: Team::Red,
        attacker_origin: [5000.0, 0.0, 0.0],
        attacker_carrying_enemy_flag: FlagCarryState::NotCarrying,
        target_id: 2,
        target_team: Team::Blue,
        target_origin: [5100.0, 0.0, 0.0],
        target_carrying_enemy_flag: FlagCarryState::NotCarrying,
        target_last_hurt_carrier_ms: None,
        own_flag_origin: Some([0.0, 0.0, 0.0]),
        friendly_carrier_origin: None,
        now_ms: 20_000,
    }
}

#[test]
fn team_frag_bonuses_carrier_frag_and_danger_protect() {
    // Baseline far from flag and no carrier -> No bonus.
    let baseline = team_frag_bonuses(&base_frag_ctx(), None);
    assert_eq!(baseline.kind, FragBonusKind::None, "no bonus far from flag");
    assert_eq!(baseline.score_bonus, 0, "zero bonus");
    assert!(!baseline.awards_defend_medal(), "no defend medal");

    // Self-frag and teamkill produce no bonus even if target carries flag.
    let mut self_frag = base_frag_ctx();
    self_frag.target_id = self_frag.attacker_id;
    self_frag.target_carrying_enemy_flag = FlagCarryState::CarryingEnemyFlag;
    assert_eq!(
        team_frag_bonuses(&self_frag, None).kind,
        FragBonusKind::None,
        "no bonus on self-frag"
    );

    let mut teamkill = base_frag_ctx();
    teamkill.target_team = Team::Red;
    teamkill.target_origin = [10.0, 0.0, 0.0];
    assert_eq!(
        team_frag_bonuses(&teamkill, None).kind,
        FragBonusKind::None,
        "no bonus on teamkill"
    );

    // Priority 1: fragging enemy flag carrier beats everything else (+2, no defend medal).
    let mut frag_carrier = base_frag_ctx();
    frag_carrier.target_carrying_enemy_flag = FlagCarryState::CarryingEnemyFlag;
    frag_carrier.target_last_hurt_carrier_ms = Some(19_000);
    frag_carrier.target_origin = [100.0, 0.0, 0.0];
    let outcome = team_frag_bonuses(&frag_carrier, None);
    assert_eq!(
        outcome.kind,
        FragBonusKind::FragCarrier,
        "carrier frag wins priority"
    );
    assert_eq!(outcome.score_bonus, CTF_FRAG_CARRIER_BONUS, "+2 bonus");
    assert_eq!(outcome.award_eflag, 0, "no defend sprite on carrier frag");
    assert_eq!(
        outcome.clear_hurt_carrier,
        ClearHurtCarrier::AttackerTeam,
        "clears attacker team lasthurtcarrier"
    );

    // Priority 2: carrier danger protect within 8000ms (beats FlagDefense).
    assert_eq!(
        team_check_hurt_carrier(
            Team::Blue,
            Team::Red,
            FlagCarryState::CarryingEnemyFlag,
            15_000
        ),
        Some(15_000),
        "Team_CheckHurtCarrier stamps timestamp"
    );
    assert_eq!(
        team_check_hurt_carrier(
            Team::Red,
            Team::Red,
            FlagCarryState::CarryingEnemyFlag,
            15_000
        ),
        None,
        "friendly fire does not stamp lasthurtcarrier"
    );

    let mut danger = base_frag_ctx();
    danger.target_last_hurt_carrier_ms = Some(12_001); // 7_999ms ago (< 8_000)
    danger.target_origin = [50.0, 0.0, 0.0];
    let danger_out = team_frag_bonuses(&danger, None);
    assert_eq!(
        danger_out.kind,
        FragBonusKind::CarrierDangerProtect,
        "danger protect beats base flag defense"
    );
    assert_eq!(
        danger_out.score_bonus, CTF_CARRIER_DANGER_PROTECT_BONUS,
        "+2 danger protect"
    );
    assert_eq!(danger_out.award_eflag, EF_AWARD_DEFEND, "defend sprite");
    assert!(danger_out.awards_defend_medal(), "defend medal");
    assert_eq!(
        danger_out.clear_hurt_carrier,
        ClearHurtCarrier::TargetOnly,
        "clears target"
    );

    // Danger protect does NOT apply if attacker IS the carrier, nor at exactly 8000ms.
    let mut danger_by_carrier = danger;
    danger_by_carrier.attacker_carrying_enemy_flag = FlagCarryState::CarryingEnemyFlag;
    danger_by_carrier.target_origin = [5000.0, 0.0, 0.0];
    assert_eq!(
        team_frag_bonuses(&danger_by_carrier, None).kind,
        FragBonusKind::None,
        "carrier cannot earn danger protect for self"
    );

    let mut danger_expired = base_frag_ctx();
    danger_expired.target_last_hurt_carrier_ms = Some(12_000);
    assert_eq!(
        team_frag_bonuses(&danger_expired, None).kind,
        FragBonusKind::None,
        "danger protect expires at 8000ms"
    );
}

#[test]
fn team_frag_bonuses_flag_defense_and_carrier_protect_radius() {
    // Priority 3: base flag defense within 1000u (beats carrier protect).
    let mut flag_def_target = base_frag_ctx();
    flag_def_target.target_origin = [999.0, 0.0, 0.0];
    flag_def_target.friendly_carrier_origin = Some([5050.0, 0.0, 0.0]);
    let def_out = team_frag_bonuses(&flag_def_target, None);
    assert_eq!(
        def_out.kind,
        FragBonusKind::FlagDefense,
        "flag defense beats carrier protect"
    );
    assert_eq!(
        def_out.score_bonus, CTF_FLAG_DEFENSE_BONUS,
        "+1 flag defense"
    );
    assert!(def_out.awards_defend_medal(), "flag defense medal");

    let mut flag_def_attacker = base_frag_ctx();
    flag_def_attacker.attacker_origin = [0.0, -999.0, 0.0];
    assert_eq!(
        team_frag_bonuses(&flag_def_attacker, None).kind,
        FragBonusKind::FlagDefense,
        "attacker within 1000u of own flag"
    );

    // Exact 1000.0u boundary is outside (`< 1000.0` in C).
    let mut flag_def_edge = base_frag_ctx();
    flag_def_edge.target_origin = [1000.0, 0.0, 0.0];
    flag_def_edge.attacker_origin = [1000.0, 0.0, 0.0];
    assert_eq!(
        team_frag_bonuses(&flag_def_edge, None).kind,
        FragBonusKind::None,
        "exact 1000.0u is outside protect radius"
    );

    // Priority 4: carrier area protect within 1000u of friendly carrier.
    let mut carrier_prot = base_frag_ctx();
    carrier_prot.friendly_carrier_origin = Some([5500.0, 0.0, 0.0]);
    let prot_out = team_frag_bonuses(&carrier_prot, None);
    assert_eq!(
        prot_out.kind,
        FragBonusKind::CarrierProtect,
        "carrier area protect"
    );
    assert_eq!(
        prot_out.score_bonus, CTF_CARRIER_PROTECT_BONUS,
        "+1 carrier protect"
    );
    assert!(prot_out.awards_defend_medal(), "carrier protect medal");

    // Carrier cannot earn carrier area protect for themselves.
    let mut self_prot = carrier_prot;
    self_prot.attacker_carrying_enemy_flag = FlagCarryState::CarryingEnemyFlag;
    assert_eq!(
        team_frag_bonuses(&self_prot, None).kind,
        FragBonusKind::None,
        "carrier cannot earn carrier area protect"
    );
}

#[test]
fn pick_team_balances_count_then_score_then_blue_tiebreak() {
    let cases = [
        // Fewer players wins regardless of score.
        (2, 3, 10, 0, Team::Red),
        (3, 2, 0, 10, Team::Blue),
        (0, 1, 5, 0, Team::Red),
        (1, 0, 0, 5, Team::Blue),
        // Equal counts -> lower score wins.
        (3, 3, 2, 5, Team::Red),
        (3, 3, 5, 2, Team::Blue),
        (4, 4, -2, 0, Team::Red),
        (4, 4, 0, -2, Team::Blue),
        // Equal counts and equal scores -> Blue (exact C PickTeam behavior).
        (0, 0, 0, 0, Team::Blue),
        (4, 4, 3, 3, Team::Blue),
    ];

    for (red_count, blue_count, red_score, blue_score, expected) in cases {
        assert_eq!(
            pick_team(red_count, blue_count, red_score, blue_score),
            expected,
            "pick_team({red_count}, {blue_count}, {red_score}, {blue_score})"
        );
    }
}

#[test]
fn client_session_encode_decode_roundtrip_and_errors() {
    let samples = [
        (
            ClientSession {
                session_team: Team::Red,
                spectator_num: 0,
                spectator_state: SpectatorState::Not,
                spectator_client: -1,
                wins: 5,
                losses: 2,
                team_leader: true,
            },
            "1 0 0 -1 5 2 1",
        ),
        (
            ClientSession {
                session_team: Team::Spectator,
                spectator_num: 3,
                spectator_state: SpectatorState::Follow,
                spectator_client: 7,
                wins: 0,
                losses: 1,
                team_leader: false,
            },
            "3 3 2 7 0 1 0",
        ),
        (
            ClientSession {
                session_team: Team::Blue,
                spectator_num: 12,
                spectator_state: SpectatorState::Scoreboard,
                spectator_client: 0,
                wins: 10,
                losses: 10,
                team_leader: true,
            },
            "2 12 3 0 10 10 1",
        ),
        (
            ClientSession {
                session_team: Team::Free,
                spectator_num: 1,
                spectator_state: SpectatorState::Free,
                spectator_client: 2,
                wins: 3,
                losses: 4,
                team_leader: false,
            },
            "0 1 1 2 3 4 0",
        ),
    ];

    for (session, expected_wire) in samples {
        let encoded = encode_session_cvar(&session);
        assert_eq!(encoded, expected_wire, "encoded cvar string");
        assert_eq!(session.encode_cvar(), expected_wire, "method encode_cvar");
        let decoded = decode_session_cvar(&encoded).expect("valid session decodes");
        assert_eq!(decoded, session, "round-trip session matches");
        assert_eq!(
            ClientSession::decode_cvar(&encoded).expect("method decode_cvar"),
            session,
            "method decode round-trip"
        );
    }

    // Non-zero teamLeader values decode as true (matching C qboolean cast).
    let decoded_truthy = decode_session_cvar("1 0 0 0 0 0 42").expect("truthy leader");
    assert!(decoded_truthy.team_leader, "non-zero leader is true");
}

#[test]
fn client_session_decode_errors_and_init_session_data() {
    assert_eq!(
        decode_session_cvar("1 0 0"),
        Err(SessionDecodeError::FieldCount { found: 3 }),
        "too few fields"
    );
    assert_eq!(
        decode_session_cvar("1 0 0 0 0 0 0 9"),
        Err(SessionDecodeError::FieldCount { found: 8 }),
        "too many fields"
    );
    assert!(
        matches!(
            decode_session_cvar("1 nope 0 0 0 0 0"),
            Err(SessionDecodeError::InvalidInteger {
                field: "spectator_num",
                ..
            })
        ),
        "malformed integer rejected"
    );
    assert_eq!(
        decode_session_cvar("9 0 0 0 0 0 0"),
        Err(SessionDecodeError::InvalidTeam(9)),
        "out-of-range team rejected"
    );
    assert_eq!(
        decode_session_cvar("1 0 7 0 0 0 0"),
        Err(SessionDecodeError::InvalidSpectatorState(7)),
        "out-of-range spectator state rejected"
    );

    assert_eq!(session_cvar_name(0), "session0", "session0 cvar");
    assert_eq!(session_cvar_name(15), "session15", "session15 cvar");
    assert!(
        !should_clear_world_session("4", GT_CTF),
        "same gametype keeps session"
    );
    assert!(
        should_clear_world_session("0", GT_CTF),
        "different gametype clears session"
    );

    let ctf_auto = init_session_data(&InitSessionParams {
        gametype: GT_CTF,
        team_pref: "",
        auto_join: TeamAutoJoin::Enabled,
        red_count: 3,
        blue_count: 2,
        ..InitSessionParams::default()
    });
    assert_eq!(
        ctf_auto.session_team,
        Team::Blue,
        "auto-join balances to blue"
    );
    assert_eq!(
        ctf_auto.spectator_state,
        SpectatorState::Not,
        "not spectating"
    );

    let ctf_spec = init_session_data(&InitSessionParams {
        gametype: GT_CTF,
        team_pref: "",
        auto_join: TeamAutoJoin::Disabled,
        ..InitSessionParams::default()
    });
    assert_eq!(ctf_spec.session_team, Team::Spectator, "starts spectator");

    let tourney_full = init_session_data(&InitSessionParams {
        gametype: GT_TOURNAMENT,
        num_non_spectator_clients: 2,
        ..InitSessionParams::default()
    });
    assert_eq!(
        tourney_full.session_team,
        Team::Spectator,
        "full tournament queues"
    );
}

#[test]
fn target_location_lookup_formatting_and_teamplay_overlay() {
    assert_eq!(
        team_get_location([0.0; 3], &[]),
        None,
        "empty location list returns None"
    );

    let locs = [
        TeamTargetLocation {
            origin: [0.0, 0.0, 0.0],
            message: "Red Base".to_owned(),
            count: 1,
        },
        TeamTargetLocation {
            origin: [500.0, 0.0, 0.0],
            message: "Courtyard".to_owned(),
            count: 0,
        },
        TeamTargetLocation {
            origin: [1000.0, 0.0, 0.0],
            message: "Blue Base".to_owned(),
            count: 99, // clamps to 7
        },
        TeamTargetLocation {
            origin: [1500.0, 0.0, 0.0],
            message: "Secret".to_owned(),
            count: -3, // clamps to 0 when non-zero
        },
    ];

    assert_eq!(
        team_get_location([50.0, 10.0, 0.0], &locs).map(|l| l.message.as_str()),
        Some("Red Base"),
        "nearest is Red Base"
    );
    assert_eq!(
        team_get_location_msg([50.0, 10.0, 0.0], &locs).as_deref(),
        Some("^1Red Base^7"),
        "color 1 prefix + white reset"
    );
    assert_eq!(
        team_get_location_msg([510.0, 0.0, 0.0], &locs).as_deref(),
        Some("Courtyard"),
        "count 0 is uncolored"
    );
    assert_eq!(
        team_get_location_msg([1020.0, 0.0, 0.0], &locs).as_deref(),
        Some("^7Blue Base^7"),
        "count > 7 clamps to 7"
    );
    assert_eq!(
        team_get_location_msg([1490.0, 0.0, 0.0], &locs).as_deref(),
        Some("^0Secret^7"),
        "negative non-zero count clamps to 0"
    );
    assert_eq!(
        team_get_location([50_000.0, 50_000.0, 50_000.0], &locs),
        None,
        "beyond 3 * 8192^2 max distance returns None"
    );

    let msg = format_teamplay_info_message(&[
        TeamOverlayEntry {
            client_num: 0,
            location: 2,
            health: 100,
            armor: 50,
            weapon: 5,
            powerups: 0,
        },
        TeamOverlayEntry {
            client_num: 3,
            location: 4,
            health: -15,
            armor: -5,
            weapon: 7,
            powerups: 128,
        },
    ]);
    assert_eq!(
        msg, "tinfo 2  0 2 100 50 5 0 3 4 0 0 7 128",
        "tinfo format matches C TeamplayInfoMessage"
    );
}

fn load_q3ctf1_bytes() -> Option<Vec<u8>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return None;
    }
    let paks = PakSet::open(basedir).ok()?;
    paks.load_bsp("q3ctf1").ok()
}

#[test]
fn asset_q3ctf1_real_bsp_flags_spawns_and_target_locations() {
    let Some(bytes) = load_q3ctf1_bytes() else {
        return;
    };
    let cm = ClipMap::load(&bytes).expect("parse maps/q3ctf1.bsp");
    let ctf = extract_ctf_map_entities(&parse_entity_lump(&cm.entity_string));

    let red_flag = ctf.red_flag_origin.expect("q3ctf1 has team_CTF_redflag");
    let blue_flag = ctf.blue_flag_origin.expect("q3ctf1 has team_CTF_blueflag");
    assert_eq!(red_flag, [736.0, -2528.0, 184.0], "q3ctf1 red flag origin");
    assert_eq!(blue_flag, [736.0, 1240.0, 184.0], "q3ctf1 blue flag origin");
    assert!(!ctf.red_spawns.is_empty(), "q3ctf1 has team_CTF_redspawn");
    assert!(!ctf.blue_spawns.is_empty(), "q3ctf1 has team_CTF_bluespawn");
    assert!(!ctf.red_players.is_empty(), "q3ctf1 has team_CTF_redplayer");
    assert!(
        !ctf.blue_players.is_empty(),
        "q3ctf1 has team_CTF_blueplayer"
    );
    assert!(
        !ctf.locations.is_empty(),
        "q3ctf1 has target_location entities"
    );

    assert_eq!(
        team_get_location(red_flag, &ctf.locations).map(|l| l.message.as_str()),
        Some("Red Base"),
        "red flag resolves to Red Base"
    );
    assert_eq!(
        team_get_location(blue_flag, &ctf.locations).map(|l| l.message.as_str()),
        Some("Blue Base"),
        "blue flag resolves to Blue Base"
    );
    let midpoint = [
        f32::midpoint(red_flag[0], blue_flag[0]),
        f32::midpoint(red_flag[1], blue_flag[1]),
        172.0,
    ];
    assert_eq!(
        team_get_location(midpoint, &ctf.locations).map(|l| l.message.as_str()),
        Some("Courtyard"),
        "midpoint between bases resolves to Courtyard"
    );

    assert_eq!(
        team_get_location_in_pvs(red_flag, &ctf.locations, &cm).map(|l| l.message.as_str()),
        Some("Red Base"),
        "PVS lookup at red flag resolves to Red Base"
    );
    assert_eq!(
        team_get_location_in_pvs(blue_flag, &ctf.locations, &cm).map(|l| l.message.as_str()),
        Some("Blue Base"),
        "PVS lookup at blue flag resolves to Blue Base"
    );

    for spot in &ctf.red_players {
        let loc = team_get_location(spot.origin, &ctf.locations).expect("red player loc");
        assert_eq!(loc.message, "Red Base", "red initial spawn in Red Base");
    }
    for spot in &ctf.blue_players {
        let loc = team_get_location(spot.origin, &ctf.locations).expect("blue player loc");
        assert_eq!(loc.message, "Blue Base", "blue initial spawn in Blue Base");
    }

    let red_callouts: Vec<&str> = ctf
        .red_spawns
        .iter()
        .map(|s| {
            team_get_location(s.origin, &ctf.locations)
                .expect("red respawn loc")
                .message
                .as_str()
        })
        .collect();
    assert!(
        red_callouts
            .iter()
            .all(|c| matches!(*c, "Red Base" | "Red Front" | "Red Hallway" | "Courtyard")),
        "authentic red respawn callouts: {red_callouts:?}"
    );
    assert!(
        red_callouts.contains(&"Red Front") && red_callouts.contains(&"Red Hallway"),
        "red spawns cover Red Front and Red Hallway: {red_callouts:?}"
    );

    let blue_callouts: Vec<&str> = ctf
        .blue_spawns
        .iter()
        .map(|s| {
            team_get_location(s.origin, &ctf.locations)
                .expect("blue respawn loc")
                .message
                .as_str()
        })
        .collect();
    assert!(
        blue_callouts.iter().all(|c| matches!(
            *c,
            "Blue Base" | "Blue Front" | "Blue Hallway" | "Courtyard"
        )),
        "authentic blue respawn callouts: {blue_callouts:?}"
    );
    assert!(
        blue_callouts.contains(&"Blue Front") && blue_callouts.contains(&"Blue Hallway"),
        "blue spawns cover Blue Front and Blue Hallway: {blue_callouts:?}"
    );
}

#[test]
fn asset_q3ctf1_spawn_selection_and_pvs_flag_defense() {
    let Some(bytes) = load_q3ctf1_bytes() else {
        return;
    };
    let cm = ClipMap::load(&bytes).expect("parse maps/q3ctf1.bsp");
    let ctf = extract_ctf_map_entities(&parse_entity_lump(&cm.entity_string));
    let red_flag = ctf.red_flag_origin.expect("q3ctf1 red flag");
    let blue_flag = ctf.blue_flag_origin.expect("q3ctf1 blue flag");
    let midpoint = [
        f32::midpoint(red_flag[0], blue_flag[0]),
        f32::midpoint(red_flag[1], blue_flag[1]),
        172.0,
    ];

    let mut seed = 42;
    let (picked_origin, _picked_angles) =
        select_ctf_spawn_point(&ctf.red_spawns, Team::Red, CtfSpawnKind::Respawn, &mut seed)
            .expect("select red respawn");
    assert!(
        ctf.red_spawns.iter().any(|s| {
            (s.origin[0] - picked_origin[0]).abs() < 1e-4
                && (s.origin[1] - picked_origin[1]).abs() < 1e-4
                && ((s.origin[2] + CTF_SPAWN_Z_OFFSET) - picked_origin[2]).abs() < 1e-4
        }),
        "selected spawn matches a real red respawn lifted by +9z"
    );

    let defender_origin = ctf.red_players[0].origin;
    assert!(
        in_pvs(&cm, red_flag, defender_origin),
        "red player spawn is in PVS of red flag"
    );
    let defense_outcome = team_frag_bonuses(
        &FragBonusContext {
            attacker_id: 0,
            attacker_team: Team::Red,
            attacker_origin: defender_origin,
            attacker_carrying_enemy_flag: FlagCarryState::NotCarrying,
            target_id: 1,
            target_team: Team::Blue,
            target_origin: red_flag,
            target_carrying_enemy_flag: FlagCarryState::NotCarrying,
            target_last_hurt_carrier_ms: None,
            own_flag_origin: Some(red_flag),
            friendly_carrier_origin: None,
            now_ms: 15_000,
        },
        Some(&cm),
    );
    assert_eq!(
        defense_outcome.kind,
        FragBonusKind::FlagDefense,
        "frag on q3ctf1 red flag awards FlagDefense"
    );

    let courtyard_outcome = team_frag_bonuses(
        &FragBonusContext {
            attacker_id: 0,
            attacker_team: Team::Red,
            attacker_origin: midpoint,
            attacker_carrying_enemy_flag: FlagCarryState::NotCarrying,
            target_id: 1,
            target_team: Team::Blue,
            target_origin: [midpoint[0] + 64.0, midpoint[1], midpoint[2]],
            target_carrying_enemy_flag: FlagCarryState::NotCarrying,
            target_last_hurt_carrier_ms: None,
            own_flag_origin: Some(red_flag),
            friendly_carrier_origin: None,
            now_ms: 15_000,
        },
        Some(&cm),
    );
    assert_eq!(
        courtyard_outcome.kind,
        FragBonusKind::None,
        "courtyard fight outside 1000u of red flag earns no defense bonus"
    );
}
