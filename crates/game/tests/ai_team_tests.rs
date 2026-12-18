//! Integration tests for `ai_team`: CTF tactical role planning across all
//! flag states and team sizes, TDM buddy grouping, deterministic leader
//! election, team chat command parsing with Q3 color stripping, and state
//! mutation via `apply_team_chat_order`.

use std::collections::BTreeMap;

use ioq3_game::ai_team::{
    BotRoleAssignment, CTF_GET_FLAG_TIME_MS, CTF_ORDER_DELAY_MS, CTF_RETURN_FLAG_TIME_MS,
    CTF_RUSH_BASE_TIME_MS, CtfStrategy, LeaderPreference, ParsedTeamOrder, TDM_REORDER_INTERVAL_MS,
    TEAM_ACCOMPANY_TIME_MS, TEAM_CAMP_TIME_MS, TEAM_DEFEND_KEY_AREA_TIME_MS, TEAM_HELP_TIME_MS,
    TEAM_LEAD_TIME_MS, TEAM_PATROL_TIME_MS, TaskPreference, TeamChatOrder, TeamCoordinator,
    TeamGoalType, TeamMemberSnapshot, TeamOrderContext, apply_team_chat_order, assign_ctf_orders,
    assign_ctf_orders_with_strategy, assign_tdm_orders, parse_team_chat_order, strip_color_codes,
};
use ioq3_game::g_team::{FlagStatus, Team, TeamGameState};

const RED_BASE: [f32; 3] = [-1024.0, 0.0, 32.0];
const BLUE_BASE: [f32; 3] = [1024.0, 0.0, 32.0];
const DROPPED_RED_POS: [f32; 3] = [-200.0, 150.0, 32.0];
const DROPPED_BLUE_POS: [f32; 3] = [300.0, -120.0, 32.0];
const NOW_MS: i32 = 15_000;

fn ctf_state(red_status: FlagStatus, blue_status: FlagStatus) -> TeamGameState {
    let mut state = TeamGameState::new(RED_BASE, BLUE_BASE, 8);
    match red_status {
        FlagStatus::AtBase => {}
        FlagStatus::Taken => {
            let _ = state.set_flag_status(Team::Red, FlagStatus::Taken);
        }
        FlagStatus::Dropped => {
            let _ = state.drop_flag(Team::Red, DROPPED_RED_POS, NOW_MS - 1_000);
        }
    }
    match blue_status {
        FlagStatus::AtBase => {}
        FlagStatus::Taken => {
            let _ = state.set_flag_status(Team::Blue, FlagStatus::Taken);
        }
        FlagStatus::Dropped => {
            let _ = state.drop_flag(Team::Blue, DROPPED_BLUE_POS, NOW_MS - 1_000);
        }
    }
    state
}

fn make_bot(
    client_num: usize,
    name: &str,
    team: Team,
    dist_to_own_base: f32,
    dist_to_enemy_base: f32,
) -> TeamMemberSnapshot {
    let origin = match team {
        Team::Red => [RED_BASE[0] + dist_to_own_base, 0.0, 32.0],
        Team::Blue => [BLUE_BASE[0] - dist_to_own_base, 0.0, 32.0],
        Team::Free | Team::Spectator => [0.0, 0.0, 32.0],
    };
    TeamMemberSnapshot {
        client_num,
        name: name.to_owned(),
        team,
        origin,
        health: 100,
        armor: 50,
        carrying_flag: false,
        is_bot: true,
        is_alive: true,
        dist_to_own_base,
        dist_to_enemy_base,
    }
}

fn make_human(client_num: usize, name: &str, team: Team, origin: [f32; 3]) -> TeamMemberSnapshot {
    TeamMemberSnapshot {
        client_num,
        name: name.to_owned(),
        team,
        origin,
        health: 100,
        armor: 25,
        carrying_flag: false,
        is_bot: false,
        is_alive: true,
        dist_to_own_base: 400.0,
        dist_to_enemy_base: 600.0,
    }
}

/// Builds `count` Red bots spaced monotonically from own base toward enemy base
/// so client `0` is closest to own base and client `count - 1` is closest to enemy base.
fn make_spaced_team(team: Team, count: usize) -> Vec<TeamMemberSnapshot> {
    let names = [
        "Sarge",
        "Xaero",
        "Crash",
        "Anarki",
        "Bitterman",
        "Visor",
        "Major",
        "Klesk",
        "Ranger",
        "Doom",
    ];
    let mut members = Vec::with_capacity(count);
    for idx in 0..count {
        let name = names.get(idx).copied().unwrap_or("Bot");
        let step_u16 = u16::try_from(idx + 1).unwrap_or(u16::MAX);
        let dist_own = f32::from(step_u16) * 150.0;
        let dist_enemy = (2000.0 - dist_own).max(50.0);
        members.push(make_bot(idx, name, team, dist_own, dist_enemy));
    }
    members
}

fn assignment_for(orders: &[BotRoleAssignment], client_num: usize) -> BotRoleAssignment {
    let Some(found) = orders.iter().copied().find(|o| o.client_num == client_num) else {
        panic!("expected role assignment for client {client_num}, got {orders:?}");
    };
    found
}

fn count_role(orders: &[BotRoleAssignment], role: TeamGoalType) -> usize {
    orders.iter().filter(|o| o.role == role).count()
}

// ---------------------------------------------------------------------------
// 1. Role types, LTG codes, durations, and assignment expiration
// ---------------------------------------------------------------------------

#[test]
fn team_goal_type_ltg_codes_and_durations_match_q3a() {
    let all_variants = [
        (0, TeamGoalType::None, 0),
        (1, TeamGoalType::TeamHelp, TEAM_HELP_TIME_MS),
        (2, TeamGoalType::TeamAccompany, TEAM_ACCOMPANY_TIME_MS),
        (3, TeamGoalType::DefendKeyArea, TEAM_DEFEND_KEY_AREA_TIME_MS),
        (4, TeamGoalType::GetFlag, CTF_GET_FLAG_TIME_MS),
        (5, TeamGoalType::RushBase, CTF_RUSH_BASE_TIME_MS),
        (6, TeamGoalType::ReturnFlag, CTF_RETURN_FLAG_TIME_MS),
        (7, TeamGoalType::Camp, TEAM_CAMP_TIME_MS),
        (8, TeamGoalType::CampOrder, TEAM_CAMP_TIME_MS),
        (9, TeamGoalType::Patrol, TEAM_PATROL_TIME_MS),
        (10, TeamGoalType::GetItem, 60_000),
        (11, TeamGoalType::Kill, 180_000),
        (12, TeamGoalType::Harvest, 120_000),
    ];

    for (code, variant, expected_ms) in all_variants {
        assert_eq!(
            TeamGoalType::from_ltg_code(code),
            Some(variant),
            "LTG code {code} should decode to {variant:?}"
        );
        assert_eq!(
            variant.to_ltg_code(),
            code,
            "{variant:?} should encode back to {code}"
        );
        assert_eq!(
            i32::from(variant),
            code,
            "From<TeamGoalType> for i32 should match {code}"
        );
        assert_eq!(
            TeamGoalType::try_from(code),
            Ok(variant),
            "TryFrom<i32> should succeed for {code}"
        );
        assert_eq!(
            variant.default_duration_ms(),
            expected_ms,
            "{variant:?} default duration mismatch"
        );
    }

    assert_eq!(
        TeamGoalType::from_ltg_code(-1),
        None,
        "negative LTG code must fail"
    );
    assert_eq!(
        TeamGoalType::try_from(99),
        Err(99),
        "out-of-range LTG code must return Err(code)"
    );

    let active = BotRoleAssignment::new(1, TeamGoalType::GetFlag, None, BLUE_BASE, 10_000);
    assert!(
        active.is_active(10_000),
        "assignment should be active at start timestamp"
    );
    assert!(
        !active.is_expired(10_000 + CTF_GET_FLAG_TIME_MS - 1),
        "assignment should not expire 1ms early"
    );
    assert!(
        active.is_expired(10_000 + CTF_GET_FLAG_TIME_MS),
        "assignment should expire at expires_at_ms"
    );

    let idle = BotRoleAssignment::default();
    assert!(
        !idle.is_active(0) && !idle.is_expired(100_000),
        "TeamGoalType::None is neither active nor expired"
    );
}

// ---------------------------------------------------------------------------
// 2. CTF Orders: BothFlagsAtBase (AtBase / AtBase) for 1, 2, 3, 4, and 10 bots
// ---------------------------------------------------------------------------

#[test]
fn ctf_both_flags_at_base_for_1_2_3_and_4_bots() {
    let state = ctf_state(FlagStatus::AtBase, FlagStatus::AtBase);

    // 1 bot: attacks enemy flag
    let m1 = make_spaced_team(Team::Red, 1);
    let o1 = assign_ctf_orders(Team::Red, &m1, &state, NOW_MS);
    assert_eq!(o1.len(), 1, "1-bot team produces 1 assignment");
    assert_eq!(
        o1[0].role,
        TeamGoalType::GetFlag,
        "solo bot should attack when both flags at base"
    );
    assert_eq!(
        o1[0].target_origin, BLUE_BASE,
        "solo attacker should target enemy flag origin"
    );

    // 2 bots: closest defends, furthest attacks
    let m2 = make_spaced_team(Team::Red, 2);
    let o2 = assign_ctf_orders(Team::Red, &m2, &state, NOW_MS);
    assert_eq!(o2.len(), 2, "2-bot team produces 2 assignments");
    assert_eq!(
        assignment_for(&o2, 0).role,
        TeamGoalType::DefendKeyArea,
        "closest bot defends base"
    );
    assert_eq!(
        assignment_for(&o2, 0).target_origin,
        RED_BASE,
        "defender targets own base"
    );
    assert_eq!(
        assignment_for(&o2, 1).role,
        TeamGoalType::GetFlag,
        "second bot attacks enemy flag"
    );

    // 3 bots (passive): 2 closest defend, 1 furthest attacks
    let m3 = make_spaced_team(Team::Red, 3);
    let o3 = assign_ctf_orders(Team::Red, &m3, &state, NOW_MS);
    assert_eq!(
        count_role(&o3, TeamGoalType::DefendKeyArea),
        2,
        "3-bot passive should have 2 defenders"
    );
    assert_eq!(
        count_role(&o3, TeamGoalType::GetFlag),
        1,
        "3-bot passive should have 1 attacker"
    );
    assert_eq!(
        assignment_for(&o3, 2).role,
        TeamGoalType::GetFlag,
        "closest to enemy base attacks"
    );

    // 4 bots (passive): 2 closest defend, 2 furthest attack
    let m4 = make_spaced_team(Team::Red, 4);
    let o4 = assign_ctf_orders(Team::Red, &m4, &state, NOW_MS);
    assert_eq!(
        count_role(&o4, TeamGoalType::DefendKeyArea),
        2,
        "4-bot passive should have 2 defenders"
    );
    assert_eq!(
        count_role(&o4, TeamGoalType::GetFlag),
        2,
        "4-bot passive should have 2 attackers"
    );
    assert_eq!(
        assignment_for(&o4, 0).role,
        TeamGoalType::DefendKeyArea,
        "bot 0 guards base"
    );
    assert_eq!(
        assignment_for(&o4, 1).role,
        TeamGoalType::DefendKeyArea,
        "bot 1 guards base"
    );
    assert_eq!(
        assignment_for(&o4, 2).role,
        TeamGoalType::GetFlag,
        "bot 2 attacks"
    );
    assert_eq!(
        assignment_for(&o4, 3).role,
        TeamGoalType::GetFlag,
        "bot 3 attacks"
    );
}

#[test]
fn ctf_both_flags_at_base_caps_10_bot_split_with_patrol_roamer() {
    let state = ctf_state(FlagStatus::AtBase, FlagStatus::AtBase);
    let m10 = make_spaced_team(Team::Red, 10);
    let o10 = assign_ctf_orders(Team::Red, &m10, &state, NOW_MS);
    assert_eq!(
        count_role(&o10, TeamGoalType::DefendKeyArea),
        5,
        "10-bot passive caps defenders at 5"
    );
    assert_eq!(
        count_role(&o10, TeamGoalType::GetFlag),
        4,
        "10-bot passive caps attackers at 4"
    );
    assert_eq!(
        count_role(&o10, TeamGoalType::Patrol),
        1,
        "10-bot passive assigns surplus middle bot to Patrol"
    );
    assert_eq!(
        assignment_for(&o10, 5).role,
        TeamGoalType::Patrol,
        "middle bot should be the surplus roamer"
    );
}

// ---------------------------------------------------------------------------
// 3. CTF Orders: EnemyFlagNotAtBase (AtBase / Taken) for 1, 2, 3, and 4 bots
// ---------------------------------------------------------------------------

#[test]
fn ctf_enemy_flag_taken_gives_carrier_rush_base_and_splits_support_for_1_2_3_4_bots() {
    let state = ctf_state(FlagStatus::AtBase, FlagStatus::Taken);

    // 1 bot carrying -> RushBase
    let mut m1 = make_spaced_team(Team::Red, 1);
    m1[0].carrying_flag = true;
    let o1 = assign_ctf_orders(Team::Red, &m1, &state, NOW_MS);
    assert_eq!(
        o1[0].role,
        TeamGoalType::RushBase,
        "solo carrier must rush home base"
    );
    assert_eq!(
        o1[0].target_origin, RED_BASE,
        "carrier target must be own home base"
    );

    // 2 bots (bot 1 carries) -> carrier RushBase, teammate TeamAccompany(carrier)
    let mut m2 = make_spaced_team(Team::Red, 2);
    m2[1].carrying_flag = true;
    let o2 = assign_ctf_orders(Team::Red, &m2, &state, NOW_MS);
    assert_eq!(
        assignment_for(&o2, 1).role,
        TeamGoalType::RushBase,
        "carrier must get RushBase"
    );
    let escort2 = assignment_for(&o2, 0);
    assert_eq!(
        escort2.role,
        TeamGoalType::TeamAccompany,
        "2-bot teammate accompanies carrier when own flag is safe at base"
    );
    assert_eq!(
        escort2.target_client,
        Some(1),
        "escort must target the flag carrier client slot"
    );
    assert_eq!(
        escort2.target_origin, m2[1].origin,
        "escort must target the carrier's current origin"
    );

    // 3 bots (bot 2 carries) -> carrier RushBase, closest non-carrier defends, other accompanies
    let mut m3 = make_spaced_team(Team::Red, 3);
    m3[2].carrying_flag = true;
    let o3 = assign_ctf_orders(Team::Red, &m3, &state, NOW_MS);
    assert_eq!(
        assignment_for(&o3, 2).role,
        TeamGoalType::RushBase,
        "3-bot carrier gets RushBase"
    );
    assert_eq!(
        assignment_for(&o3, 0).role,
        TeamGoalType::DefendKeyArea,
        "closest non-carrier guards home base"
    );
    let escort3 = assignment_for(&o3, 1);
    assert_eq!(
        escort3.role,
        TeamGoalType::TeamAccompany,
        "non-carrier closer to enemy base accompanies carrier"
    );
    assert_eq!(escort3.target_client, Some(2), "escort targets carrier 2");

    // 4 bots (bot 0 carries — verifying carrier rule holds even for closest-to-base bot!)
    let mut m4 = make_spaced_team(Team::Red, 4);
    m4[0].carrying_flag = true;
    let o4 = assign_ctf_orders(Team::Red, &m4, &state, NOW_MS);
    assert_eq!(
        assignment_for(&o4, 0).role,
        TeamGoalType::RushBase,
        "carrier ALWAYS gets RushBase even when closest to own base"
    );
    assert_eq!(
        assignment_for(&o4, 1).role,
        TeamGoalType::DefendKeyArea,
        "closest non-carrier (bot 1) defends base"
    );
    assert_eq!(
        assignment_for(&o4, 2).role,
        TeamGoalType::DefendKeyArea,
        "second closest non-carrier (bot 2) defends base"
    );
    let escort4 = assignment_for(&o4, 3);
    assert_eq!(
        escort4.role,
        TeamGoalType::TeamAccompany,
        "bot closest to enemy base (bot 3) escorts carrier"
    );
    assert_eq!(escort4.target_client, Some(0), "escort targets carrier 0");
}

// ---------------------------------------------------------------------------
// 4. CTF Orders: FlagNotAtBase (Taken / AtBase) for 1, 2, 3, and 4 bots
// ---------------------------------------------------------------------------

#[test]
fn ctf_own_flag_taken_splits_return_and_counterattack_for_1_2_3_4_bots() {
    let state = ctf_state(FlagStatus::Taken, FlagStatus::AtBase);
    let mut enemy_carrier = make_bot(10, "BlueRunner", Team::Blue, 500.0, 500.0);
    enemy_carrier.carrying_flag = true;
    enemy_carrier.origin = [120.0, -40.0, 32.0];

    // 1 bot -> ReturnFlag pursuing enemy carrier
    let mut m1 = make_spaced_team(Team::Red, 1);
    m1.push(enemy_carrier.clone());
    let o1 = assign_ctf_orders(Team::Red, &m1, &state, NOW_MS);
    assert_eq!(o1.len(), 1, "only Red bots receive Red orders");
    assert_eq!(
        o1[0].role,
        TeamGoalType::ReturnFlag,
        "solo bot returns own stolen flag"
    );
    assert_eq!(
        o1[0].target_client,
        Some(10),
        "return order locks onto known enemy carrier"
    );
    assert_eq!(
        o1[0].target_origin, enemy_carrier.origin,
        "return order targets enemy carrier position"
    );

    // 2 bots -> closest returns flag, other attacks enemy flag
    let mut m2 = make_spaced_team(Team::Red, 2);
    m2.push(enemy_carrier.clone());
    let o2 = assign_ctf_orders(Team::Red, &m2, &state, NOW_MS);
    assert_eq!(
        assignment_for(&o2, 0).role,
        TeamGoalType::ReturnFlag,
        "closest bot chases stolen flag"
    );
    assert_eq!(
        assignment_for(&o2, 1).role,
        TeamGoalType::GetFlag,
        "second bot attacks enemy flag"
    );

    // 3 bots -> 1 closest returns flag, 2 closest to enemy attack
    let mut m3 = make_spaced_team(Team::Red, 3);
    m3.push(enemy_carrier);
    let o3 = assign_ctf_orders(Team::Red, &m3, &state, NOW_MS);
    assert_eq!(
        count_role(&o3, TeamGoalType::ReturnFlag),
        1,
        "3-bot FlagNotAtBase assigns 1 returner"
    );
    assert_eq!(
        count_role(&o3, TeamGoalType::GetFlag),
        2,
        "3-bot FlagNotAtBase assigns 2 attackers"
    );
    assert_eq!(
        assignment_for(&o3, 0).role,
        TeamGoalType::ReturnFlag,
        "bot closest to own base returns flag"
    );

    // 4 bots (without visible enemy carrier -> fallback target is enemy base)
    let m4 = make_spaced_team(Team::Red, 4);
    let o4 = assign_ctf_orders(Team::Red, &m4, &state, NOW_MS);
    assert_eq!(
        count_role(&o4, TeamGoalType::ReturnFlag),
        2,
        "4-bot FlagNotAtBase assigns 2 returners"
    );
    assert_eq!(
        count_role(&o4, TeamGoalType::GetFlag),
        2,
        "4-bot FlagNotAtBase assigns 2 attackers"
    );
    let ret0 = assignment_for(&o4, 0);
    assert_eq!(
        ret0.role,
        TeamGoalType::ReturnFlag,
        "bot 0 returns stolen flag"
    );
    assert_eq!(
        ret0.target_client, None,
        "unseen enemy carrier yields None target_client"
    );
    assert_eq!(
        ret0.target_origin, BLUE_BASE,
        "unseen enemy carrier falls back to enemy base origin"
    );
    assert_eq!(
        assignment_for(&o4, 1).role,
        TeamGoalType::ReturnFlag,
        "bot 1 returns stolen flag"
    );
    assert_eq!(
        assignment_for(&o4, 2).role,
        TeamGoalType::GetFlag,
        "bot 2 attacks enemy flag"
    );
    assert_eq!(
        assignment_for(&o4, 3).role,
        TeamGoalType::GetFlag,
        "bot 3 attacks enemy flag"
    );
}

// ---------------------------------------------------------------------------
// 5. CTF Orders: BothFlagsNotAtBase (Taken / Taken) for 1, 2, 3, and 4 bots
// ---------------------------------------------------------------------------

#[test]
fn ctf_both_flags_taken_coordinates_carrier_returners_and_escorts_for_1_2_3_4_bots() {
    let state = ctf_state(FlagStatus::Taken, FlagStatus::Taken);

    // 1 bot carrying -> RushBase
    let mut m1 = make_spaced_team(Team::Red, 1);
    m1[0].carrying_flag = true;
    let o1 = assign_ctf_orders(Team::Red, &m1, &state, NOW_MS);
    assert_eq!(
        o1[0].role,
        TeamGoalType::RushBase,
        "solo carrier still rushes base when both flags are out"
    );

    // 2 bots (bot 1 carries) -> carrier RushBase, teammate ReturnFlag
    let mut m2 = make_spaced_team(Team::Red, 2);
    m2[1].carrying_flag = true;
    let o2 = assign_ctf_orders(Team::Red, &m2, &state, NOW_MS);
    assert_eq!(
        assignment_for(&o2, 1).role,
        TeamGoalType::RushBase,
        "2-bot carrier gets RushBase"
    );
    assert_eq!(
        assignment_for(&o2, 0).role,
        TeamGoalType::ReturnFlag,
        "2-bot teammate must return own flag so carrier can capture"
    );

    // 3 bots (bot 2 carries) -> carrier RushBase, closest ReturnFlag, other TeamAccompany
    let mut m3 = make_spaced_team(Team::Red, 3);
    m3[2].carrying_flag = true;
    let o3 = assign_ctf_orders(Team::Red, &m3, &state, NOW_MS);
    assert_eq!(
        assignment_for(&o3, 2).role,
        TeamGoalType::RushBase,
        "3-bot carrier gets RushBase"
    );
    assert_eq!(
        assignment_for(&o3, 0).role,
        TeamGoalType::ReturnFlag,
        "closest non-carrier recovers own flag"
    );
    let escort3 = assignment_for(&o3, 1);
    assert_eq!(
        escort3.role,
        TeamGoalType::TeamAccompany,
        "non-carrier closest to enemy base accompanies carrier"
    );
    assert_eq!(
        escort3.target_client,
        Some(2),
        "escort accompanies carrier 2"
    );

    // 4 bots (bot 3 carries) -> carrier RushBase, 2 closest ReturnFlag, 1 TeamAccompany
    let mut m4 = make_spaced_team(Team::Red, 4);
    m4[3].carrying_flag = true;
    let o4 = assign_ctf_orders(Team::Red, &m4, &state, NOW_MS);
    assert_eq!(
        assignment_for(&o4, 3).role,
        TeamGoalType::RushBase,
        "4-bot carrier gets RushBase"
    );
    assert_eq!(
        assignment_for(&o4, 0).role,
        TeamGoalType::ReturnFlag,
        "bot 0 returns own flag"
    );
    assert_eq!(
        assignment_for(&o4, 1).role,
        TeamGoalType::ReturnFlag,
        "bot 1 returns own flag"
    );
    let escort4 = assignment_for(&o4, 2);
    assert_eq!(
        escort4.role,
        TeamGoalType::TeamAccompany,
        "bot 2 escorts carrier"
    );
    assert_eq!(
        escort4.target_client,
        Some(3),
        "escort accompanies carrier 3"
    );
}

// ---------------------------------------------------------------------------
// 6. Dropped flags, Blue team symmetry, human carrier, strategies & preferences
// ---------------------------------------------------------------------------

#[test]
fn ctf_dropped_flags_route_return_flag_and_get_flag_to_dropped_origins() {
    // Own flag dropped, enemy at base -> solo and team bots target exact dropped origin
    let own_dropped = ctf_state(FlagStatus::Dropped, FlagStatus::AtBase);
    let m1 = make_spaced_team(Team::Red, 1);
    let o1 = assign_ctf_orders(Team::Red, &m1, &own_dropped, NOW_MS);
    assert_eq!(
        o1[0].role,
        TeamGoalType::ReturnFlag,
        "solo bot returns dropped own flag"
    );
    assert_eq!(
        o1[0].target_client, None,
        "dropped flag has no enemy carrier client"
    );
    assert_eq!(
        o1[0].target_origin, DROPPED_RED_POS,
        "return order targets exact dropped flag coordinates"
    );

    // Own flag at base, enemy flag dropped -> closest guards base, attacker targets dropped enemy flag
    let enemy_dropped = ctf_state(FlagStatus::AtBase, FlagStatus::Dropped);
    let m2 = make_spaced_team(Team::Red, 2);
    let o2 = assign_ctf_orders(Team::Red, &m2, &enemy_dropped, NOW_MS);
    assert_eq!(
        assignment_for(&o2, 0).role,
        TeamGoalType::DefendKeyArea,
        "closest bot still defends own base while enemy flag is dropped"
    );
    let attacker = assignment_for(&o2, 1);
    assert_eq!(
        attacker.role,
        TeamGoalType::GetFlag,
        "attacker goes to pick up dropped enemy flag"
    );
    assert_eq!(
        attacker.target_origin, DROPPED_BLUE_POS,
        "attacker targets dropped enemy flag coordinates"
    );

    // Both flags dropped -> 2 bots split 1 ReturnFlag (own dropped) + 1 GetFlag (enemy dropped)
    let both_dropped = ctf_state(FlagStatus::Dropped, FlagStatus::Dropped);
    let o_both = assign_ctf_orders(Team::Red, &m2, &both_dropped, NOW_MS);
    assert_eq!(
        assignment_for(&o_both, 0).role,
        TeamGoalType::ReturnFlag,
        "closest bot returns dropped own flag"
    );
    assert_eq!(
        assignment_for(&o_both, 0).target_origin,
        DROPPED_RED_POS,
        "returner heads to dropped own flag"
    );
    assert_eq!(
        assignment_for(&o_both, 1).role,
        TeamGoalType::GetFlag,
        "second bot recovers dropped enemy flag"
    );
    assert_eq!(
        assignment_for(&o_both, 1).target_origin,
        DROPPED_BLUE_POS,
        "attacker heads to dropped enemy flag"
    );
}

#[test]
fn ctf_blue_team_symmetry_human_carrier_and_edge_cases() {
    // Blue team symmetry when Blue flag is at base and Red flag is carried by a Blue human
    let state = ctf_state(FlagStatus::Taken, FlagStatus::AtBase);
    let mut human = make_human(0, "HumanHero", Team::Blue, [420.0, 64.0, 32.0]);
    human.carrying_flag = true;
    let b1 = make_bot(1, "BlueDef", Team::Blue, 100.0, 1500.0);
    let b2 = make_bot(2, "BlueEscort", Team::Blue, 900.0, 600.0);
    let mut dead_bot = make_bot(3, "DeadBot", Team::Blue, 50.0, 1800.0);
    dead_bot.is_alive = false;
    let members = [human.clone(), b1, b2, dead_bot];

    let orders = assign_ctf_orders(Team::Blue, &members, &state, NOW_MS);
    assert_eq!(
        orders.len(),
        2,
        "only alive Blue bots receive assignments (human and dead bot excluded)"
    );
    // 2 alive Blue bots with a human carrier: both accompany or escort human carrier
    for order in &orders {
        assert_eq!(
            order.role,
            TeamGoalType::TeamAccompany,
            "bots escort human flag carrier"
        );
        assert_eq!(
            order.target_client,
            Some(0),
            "escort targets human carrier slot 0"
        );
        assert_eq!(
            order.target_origin, human.origin,
            "escort targets human carrier origin"
        );
    }

    // Non-playing teams always produce empty assignments
    assert!(
        assign_ctf_orders(Team::Free, &members, &state, NOW_MS).is_empty(),
        "Team::Free yields no CTF orders"
    );
    assert!(
        assign_ctf_orders(Team::Spectator, &members, &state, NOW_MS).is_empty(),
        "Team::Spectator yields no CTF orders"
    );

    // Non-finite distances never panic and fall back deterministically
    let mut nan_bots = make_spaced_team(Team::Red, 2);
    nan_bots[0].dist_to_own_base = f32::NAN;
    nan_bots[1].dist_to_own_base = 200.0;
    let base_state = ctf_state(FlagStatus::AtBase, FlagStatus::AtBase);
    let nan_orders = assign_ctf_orders(Team::Red, &nan_bots, &base_state, NOW_MS);
    assert_eq!(
        assignment_for(&nan_orders, 1).role,
        TeamGoalType::DefendKeyArea,
        "finite closer distance beats NaN for defender role"
    );
    assert_eq!(
        assignment_for(&nan_orders, 0).role,
        TeamGoalType::GetFlag,
        "NaN distance bot assigned remaining attacker role"
    );
}

#[test]
fn ctf_strategy_and_task_preferences_override_default_split() {
    let state = ctf_state(FlagStatus::AtBase, FlagStatus::AtBase);
    let m3 = make_spaced_team(Team::Red, 3);
    let empty_prefs = BTreeMap::new();

    // Aggressive 3-bot BothFlagsAtBase: 1 defender + 2 attackers (vs passive 2 + 1)
    let agg = assign_ctf_orders_with_strategy(
        Team::Red,
        &m3,
        &state,
        CtfStrategy::Aggressive,
        &empty_prefs,
        NOW_MS,
    );
    assert_eq!(
        count_role(&agg, TeamGoalType::DefendKeyArea),
        1,
        "aggressive 3-bot split assigns 1 defender"
    );
    assert_eq!(
        count_role(&agg, TeamGoalType::GetFlag),
        2,
        "aggressive 3-bot split assigns 2 attackers"
    );

    // TaskPreference::Defender forces bot 2 (furthest from base) onto defense,
    // and TaskPreference::Attacker pushes bot 0 (closest to base) onto offense.
    let mut prefs = BTreeMap::new();
    prefs.insert(2, TaskPreference::Defender);
    prefs.insert(0, TaskPreference::Attacker);
    let m2 = make_spaced_team(Team::Red, 3);
    let pref_orders = assign_ctf_orders_with_strategy(
        Team::Red,
        &m2,
        &state,
        CtfStrategy::Aggressive,
        &prefs,
        NOW_MS,
    );
    assert_eq!(
        assignment_for(&pref_orders, 2).role,
        TeamGoalType::DefendKeyArea,
        "explicit Defender preference overrides distance"
    );
    assert_eq!(
        assignment_for(&pref_orders, 0).role,
        TeamGoalType::GetFlag,
        "explicit Attacker preference overrides distance"
    );
}

// ---------------------------------------------------------------------------
// 7. TDM Buddy Pairing & TeamCoordinator Leader Election
// ---------------------------------------------------------------------------

#[test]
fn assign_tdm_orders_pairs_buddies_for_1_to_4_bots() {
    // 1 bot -> Patrol roamer
    let m1 = make_spaced_team(Team::Red, 1);
    let t1 = assign_tdm_orders(Team::Red, &m1, NOW_MS);
    assert_eq!(t1.len(), 1, "1-bot TDM produces 1 assignment");
    assert_eq!(t1[0].role, TeamGoalType::Patrol, "solo TDM bot patrols");

    // 2 bots -> 1 buddy pair
    let m2 = make_spaced_team(Team::Red, 2);
    let t2 = assign_tdm_orders(Team::Red, &m2, NOW_MS);
    assert_eq!(
        assignment_for(&t2, 0).role,
        TeamGoalType::Patrol,
        "pair leader patrols"
    );
    assert_eq!(
        assignment_for(&t2, 1).role,
        TeamGoalType::TeamAccompany,
        "buddy accompanies pair leader"
    );
    assert_eq!(
        assignment_for(&t2, 1).target_client,
        Some(0),
        "buddy targets client 0"
    );

    // 3 bots -> 1 pair (0, 1) + 1 free roamer (2)
    let m3 = make_spaced_team(Team::Red, 3);
    let t3 = assign_tdm_orders(Team::Red, &m3, NOW_MS);
    assert_eq!(
        assignment_for(&t3, 0).role,
        TeamGoalType::Patrol,
        "3-bot group 1 leader patrols"
    );
    assert_eq!(
        assignment_for(&t3, 1).target_client,
        Some(0),
        "3-bot buddy targets 0"
    );
    assert_eq!(
        assignment_for(&t3, 2).role,
        TeamGoalType::Patrol,
        "3-bot third player roams freely"
    );

    // 4 bots -> 2 buddy pairs (0-1, 2-3)
    let m4 = make_spaced_team(Team::Red, 4);
    let t4 = assign_tdm_orders(Team::Red, &m4, NOW_MS);
    assert_eq!(
        assignment_for(&t4, 0).role,
        TeamGoalType::Patrol,
        "pair 1 leader patrols"
    );
    assert_eq!(
        assignment_for(&t4, 1).target_client,
        Some(0),
        "pair 1 buddy follows 0"
    );
    assert_eq!(
        assignment_for(&t4, 2).role,
        TeamGoalType::Patrol,
        "pair 2 leader patrols"
    );
    assert_eq!(
        assignment_for(&t4, 3).target_client,
        Some(2),
        "pair 2 buddy follows 2"
    );
}

#[test]
fn assign_tdm_orders_handles_5_bot_fireteam_mixed_human_and_non_playing_teams() {
    // 5 bots -> 1 pair (0-1) + 1 fireteam of 3 (2 leads 3 & 4)
    let m5 = make_spaced_team(Team::Red, 5);
    let t5 = assign_tdm_orders(Team::Red, &m5, NOW_MS);
    assert_eq!(
        assignment_for(&t5, 1).target_client,
        Some(0),
        "5-bot group 1 buddy follows 0"
    );
    assert_eq!(
        assignment_for(&t5, 2).role,
        TeamGoalType::Patrol,
        "5-bot group 2 leader patrols"
    );
    assert_eq!(
        assignment_for(&t5, 3).target_client,
        Some(2),
        "5-bot fireteam member 3 follows 2"
    );
    assert_eq!(
        assignment_for(&t5, 4).target_client,
        Some(2),
        "5-bot fireteam member 4 follows 2"
    );

    // Human + bot pair: bot accompanies human, human is not emitted as a BotRoleAssignment
    let mixed = [
        make_human(0, "Player", Team::Blue, [100.0, 200.0, 32.0]),
        make_bot(3, "Crash", Team::Blue, 150.0, 900.0),
    ];
    let t_mixed = assign_tdm_orders(Team::Blue, &mixed, NOW_MS);
    assert_eq!(
        t_mixed.len(),
        1,
        "only bots are emitted in TDM role assignments"
    );
    assert_eq!(
        t_mixed[0].role,
        TeamGoalType::TeamAccompany,
        "bot accompanies human squadmate"
    );
    assert_eq!(
        t_mixed[0].target_client,
        Some(0),
        "bot targets human client slot 0"
    );

    assert!(
        assign_tdm_orders(Team::Free, &m5, NOW_MS).is_empty(),
        "Team::Free yields no TDM orders"
    );
}

#[test]
fn team_coordinator_elects_leader_deterministically_with_decline_and_fallback() {
    let mut coord = TeamCoordinator::new(Team::Red);
    assert_eq!(coord.team(), Team::Red, "coordinator stores its team");
    assert_eq!(coord.leader(), None, "no leader before election");
    assert_eq!(
        coord.last_order_time_ms(),
        None,
        "no orders issued initially"
    );

    let mut dead_bot = make_bot(0, "DeadSarge", Team::Red, 100.0, 900.0);
    dead_bot.is_alive = false;
    let human_5 = make_human(5, "HumanFive", Team::Red, [0.0, 0.0, 32.0]);
    let human_2 = make_human(2, "HumanTwo", Team::Red, [10.0, 0.0, 32.0]);
    let bot_4 = make_bot(4, "Xaero", Team::Red, 200.0, 800.0);
    let bot_1 = make_bot(1, "Crash", Team::Red, 300.0, 700.0);
    let blue_bot = make_bot(0, "BlueEnemy", Team::Blue, 100.0, 900.0);
    let members = [dead_bot, human_5, human_2, bot_4, bot_1, blue_bot];

    // BotsOnly picks lowest alive Red bot (slot 1, skipping dead slot 0 and Blue slot 0)
    assert_eq!(
        coord.elect_leader(&members, LeaderPreference::BotsOnly),
        Some(1),
        "BotsOnly elects lowest client_num alive bot on team"
    );
    assert!(
        coord.has_valid_leader(&members),
        "elected bot leader is valid"
    );

    // PreferHuman picks lowest alive Red human (slot 2 over slot 5)
    assert_eq!(
        coord.elect_leader(&members, LeaderPreference::PreferHuman),
        Some(2),
        "PreferHuman elects lowest client_num alive human on team"
    );

    // Declining leadership clears current leader and promotes next eligible human (slot 5)
    coord.decline_leadership(2);
    assert_eq!(
        coord.leader(),
        None,
        "declining leadership clears active leader"
    );
    assert_eq!(
        coord.elect_leader(&members, LeaderPreference::PreferHuman),
        Some(5),
        "next eligible human takes leadership"
    );

    // Declining both humans falls back to lowest alive bot (slot 1)
    coord.decline_leadership(5);
    assert_eq!(
        coord.elect_leader(&members, LeaderPreference::PreferHuman),
        Some(1),
        "falls back to lowest alive bot when all humans declined"
    );

    // Re-allowing human 2 restores human priority
    coord.allow_leadership(2);
    assert_eq!(
        coord.elect_leader(&members, LeaderPreference::PreferHuman),
        Some(2),
        "allow_leadership restores eligibility"
    );
}

#[test]
fn team_coordinator_tracks_orders_reissue_windows_strategy_and_expiration() {
    let members = [
        make_bot(1, "Crash", Team::Red, 300.0, 700.0),
        make_bot(4, "Xaero", Team::Red, 200.0, 800.0),
    ];
    let mut coord = TeamCoordinator::new(Team::Red);
    let state = ctf_state(FlagStatus::AtBase, FlagStatus::AtBase);

    assert!(
        coord.should_reissue_ctf_orders(&members, &state, NOW_MS),
        "initial CTF check requests orders"
    );
    let assigned = coord.update_ctf_orders(&members, &state, NOW_MS);
    assert_eq!(assigned.len(), 2, "two alive Red bots received CTF orders");
    assert_eq!(
        coord.last_order_time_ms(),
        Some(NOW_MS),
        "last_order_time_ms recorded"
    );
    assert!(
        coord.assignment(1).is_some() && coord.assignment(4).is_some(),
        "coordinator stores per-bot assignments"
    );
    assert!(
        !coord.should_reissue_ctf_orders(&members, &state, NOW_MS + 1_000),
        "no immediate reissue when nothing changed"
    );

    let flag_taken = ctf_state(FlagStatus::Taken, FlagStatus::AtBase);
    assert!(
        !coord.should_reissue_ctf_orders(&members, &flag_taken, NOW_MS + CTF_ORDER_DELAY_MS - 1),
        "flag change respects CTF_ORDER_DELAY_MS"
    );
    assert!(
        coord.should_reissue_ctf_orders(&members, &flag_taken, NOW_MS + CTF_ORDER_DELAY_MS),
        "flag change triggers reissue once delay elapses"
    );

    assert_eq!(
        coord.toggle_strategy(),
        CtfStrategy::Aggressive,
        "toggle switches Passive -> Aggressive"
    );
    assert_eq!(
        coord.toggle_strategy(),
        CtfStrategy::Passive,
        "second toggle switches Aggressive -> Passive"
    );

    // TDM reorder timing
    let mut tdm_coord = TeamCoordinator::new(Team::Red);
    let _ = tdm_coord.update_tdm_orders(&members, NOW_MS);
    assert!(
        !tdm_coord.should_reissue_tdm_orders(&members, NOW_MS + TDM_REORDER_INTERVAL_MS - 1),
        "TDM does not reorder early"
    );
    assert!(
        tdm_coord.should_reissue_tdm_orders(&members, NOW_MS + TDM_REORDER_INTERVAL_MS),
        "TDM reorders after TDM_REORDER_INTERVAL_MS"
    );

    // Prune expired assignments
    let pruned = coord.prune_expired_assignments(NOW_MS + CTF_GET_FLAG_TIME_MS + 1);
    assert_eq!(pruned, 2, "both timed-out roles should be pruned");
    assert_eq!(
        coord.assignment(1).map(|a| a.role),
        Some(TeamGoalType::None),
        "pruned bot role resets to None"
    );
}

// ---------------------------------------------------------------------------
// 8. Team Chat Command Parser (`parse_team_chat_order` + `strip_color_codes`)
// ---------------------------------------------------------------------------

#[test]
fn strip_color_codes_handles_q3_escapes_and_edge_cases() {
    let cases = [
        ("^1Sarge ^7follow me", "Sarge follow me"),
        ("^0^1^2^3^4^5^6^7defend base", "defend base"),
        ("^4Crash^7: ^2get ^3the ^1flag!", "Crash: get the flag!"),
        ("\x19(Sarge\x19)\x19: patrol", "(Sarge): patrol"),
        ("trailing caret ^", "trailing caret ^"),
        ("plain text", "plain text"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            strip_color_codes(input),
            expected,
            "strip_color_codes failed for input {input:?}"
        );
    }
}

#[test]
fn parse_team_chat_order_covers_all_directives_addressees_and_color_codes() {
    let cases: &[(&str, Option<&str>, TeamChatOrder)] = &[
        // Broadcast commands
        ("help me", None, TeamChatOrder::HelpMe),
        ("I need help!", None, TeamChatOrder::HelpMe),
        ("follow me", None, TeamChatOrder::AccompanyMe),
        ("accompany me", None, TeamChatOrder::AccompanyMe),
        ("defend base", None, TeamChatOrder::DefendBase),
        ("defend the base", None, TeamChatOrder::DefendBase),
        ("get the flag", None, TeamChatOrder::GetFlag),
        ("GO GET THE FLAG", None, TeamChatOrder::GetFlag),
        ("return the flag", None, TeamChatOrder::ReturnFlag),
        ("get our flag back", None, TeamChatOrder::ReturnFlag),
        ("camp here", None, TeamChatOrder::CampHere),
        ("patrol", None, TeamChatOrder::Patrol),
        ("lead the way", None, TeamChatOrder::LeadTheWay),
        ("who is the team leader", None, TeamChatOrder::WhoIsLeader),
        ("Who's the team leader?", None, TeamChatOrder::WhoIsLeader),
        ("dismissed", None, TeamChatOrder::Dismiss),
        ("you are dismissed", None, TeamChatOrder::Dismiss),
        // Broadcast keywords / filler words yield addressee = None
        ("everyone defend the base", None, TeamChatOrder::DefendBase),
        ("all get the flag", None, TeamChatOrder::GetFlag),
        ("please help me", None, TeamChatOrder::HelpMe),
        ("team, patrol", None, TeamChatOrder::Patrol),
        // Addressed commands with punctuation, casing, and Q3 color codes
        (
            "sarge defend the base",
            Some("sarge"),
            TeamChatOrder::DefendBase,
        ),
        ("sarge get the flag", Some("sarge"), TeamChatOrder::GetFlag),
        (
            "^1Sarge ^7follow me",
            Some("sarge"),
            TeamChatOrder::AccompanyMe,
        ),
        (
            "^2SARGE^7: ^4return ^7the ^1flag!",
            Some("sarge"),
            TeamChatOrder::ReturnFlag,
        ),
        (
            "Xaero, please camp here",
            Some("xaero"),
            TeamChatOrder::CampHere,
        ),
        ("hey visor, patrol", Some("visor"), TeamChatOrder::Patrol),
        (
            "Tank Jr, lead the way",
            Some("tank jr"),
            TeamChatOrder::LeadTheWay,
        ),
        ("crash, help me", Some("crash"), TeamChatOrder::HelpMe),
        (
            "anarki: who is the team leader?",
            Some("anarki"),
            TeamChatOrder::WhoIsLeader,
        ),
        ("klesk, dismissed", Some("klesk"), TeamChatOrder::Dismiss),
        // Unknown / non-command / word-boundary negative cases
        ("", None, TeamChatOrder::Unknown),
        ("gg wp", None, TeamChatOrder::Unknown),
        ("that was unhelpful", None, TeamChatOrder::Unknown),
        ("meet at the campground", None, TeamChatOrder::Unknown),
        ("i am the team leader", None, TeamChatOrder::Unknown),
    ];

    for &(message, expected_addressee, expected_order) in cases {
        let parsed = parse_team_chat_order(7, message);
        assert_eq!(
            parsed,
            ParsedTeamOrder {
                addressee: expected_addressee.map(str::to_owned),
                order: expected_order,
                sender_client: 7,
            },
            "parse_team_chat_order mismatch for message {message:?}"
        );
    }

    // Color-stripped equality check
    assert_eq!(
        parse_team_chat_order(0, "^1Sarge ^7follow me"),
        parse_team_chat_order(0, "sarge follow me"),
        "color-coded and plain messages should parse identically"
    );
}

// ---------------------------------------------------------------------------
// 9. Applying Team Chat Orders (`apply_team_chat_order` & `handle_team_chat`)
// ---------------------------------------------------------------------------

struct ChatOrderExpectation<'a> {
    message: &'a str,
    reply: &'a str,
    role: TeamGoalType,
    target_client: Option<usize>,
    target_origin: [f32; 3],
    duration_ms: i32,
}

fn assert_chat_order_cases(cases: &[ChatOrderExpectation<'_>], ctx: &TeamOrderContext<'_>) {
    let mut role = BotRoleAssignment::default();
    for case in cases {
        let parsed = parse_team_chat_order(0, case.message);
        let reply = apply_team_chat_order(&mut role, &parsed, ctx);
        assert_eq!(
            reply.as_deref(),
            Some(case.reply),
            "reply mismatch for {:?}",
            case.message
        );
        assert_eq!(role.role, case.role, "role mismatch for {:?}", case.message);
        assert_eq!(
            role.target_client, case.target_client,
            "target_client mismatch for {:?}",
            case.message
        );
        assert_eq!(
            role.target_origin, case.target_origin,
            "target_origin mismatch for {:?}",
            case.message
        );
        assert_eq!(
            role.expires_at_ms,
            NOW_MS + case.duration_ms,
            "expiration mismatch for {:?}",
            case.message
        );
    }
}

#[test]
fn apply_team_chat_order_updates_ctf_roles() {
    let human_origin = [256.0, -128.0, 32.0];
    let sarge = make_bot(1, "^1Sarge", Team::Red, 300.0, 700.0);
    let members = [
        make_human(0, "^3Commander", Team::Red, human_origin),
        sarge.clone(),
        make_bot(2, "Xaero", Team::Red, 800.0, 200.0),
    ];
    let state_dropped = ctf_state(FlagStatus::Dropped, FlagStatus::AtBase);
    let ctx = TeamOrderContext {
        bot: &sarge,
        members: &members,
        game_state: &state_dropped,
        team_leader: Some(1),
        now_ms: NOW_MS,
    };

    let cases = [
        ChatOrderExpectation {
            message: "^1Sarge ^7defend the base",
            reply: "Affirmative, defending base.",
            role: TeamGoalType::DefendKeyArea,
            target_client: None,
            target_origin: RED_BASE,
            duration_ms: TEAM_DEFEND_KEY_AREA_TIME_MS,
        },
        ChatOrderExpectation {
            message: "sarge get the flag",
            reply: "On my way to get the flag.",
            role: TeamGoalType::GetFlag,
            target_client: None,
            target_origin: BLUE_BASE,
            duration_ms: CTF_GET_FLAG_TIME_MS,
        },
        ChatOrderExpectation {
            message: "return the flag",
            reply: "On my way to return the flag.",
            role: TeamGoalType::ReturnFlag,
            target_client: None,
            target_origin: DROPPED_RED_POS,
            duration_ms: CTF_RETURN_FLAG_TIME_MS,
        },
    ];
    assert_chat_order_cases(&cases, &ctx);
}

#[test]
fn apply_team_chat_order_updates_support_and_movement_roles() {
    let human_origin = [256.0, -128.0, 32.0];
    let sarge = make_bot(1, "^1Sarge", Team::Red, 300.0, 700.0);
    let members = [
        make_human(0, "^3Commander", Team::Red, human_origin),
        sarge.clone(),
    ];
    let state = ctf_state(FlagStatus::AtBase, FlagStatus::AtBase);
    let ctx = TeamOrderContext {
        bot: &sarge,
        members: &members,
        game_state: &state,
        team_leader: Some(1),
        now_ms: NOW_MS,
    };

    let cases = [
        ChatOrderExpectation {
            message: "^1Sarge ^7follow me",
            reply: "Affirmative, following you.",
            role: TeamGoalType::TeamAccompany,
            target_client: Some(0),
            target_origin: human_origin,
            duration_ms: TEAM_ACCOMPANY_TIME_MS,
        },
        ChatOrderExpectation {
            message: "help me",
            reply: "On my way to help you.",
            role: TeamGoalType::TeamHelp,
            target_client: Some(0),
            target_origin: human_origin,
            duration_ms: TEAM_HELP_TIME_MS,
        },
        ChatOrderExpectation {
            message: "sarge camp here",
            reply: "Affirmative, camping here.",
            role: TeamGoalType::CampOrder,
            target_client: Some(0),
            target_origin: human_origin,
            duration_ms: TEAM_CAMP_TIME_MS,
        },
        ChatOrderExpectation {
            message: "sarge patrol",
            reply: "Affirmative, patrolling the area.",
            role: TeamGoalType::Patrol,
            target_client: None,
            target_origin: sarge.origin,
            duration_ms: TEAM_PATROL_TIME_MS,
        },
        ChatOrderExpectation {
            message: "sarge lead the way",
            reply: "Follow me, I will lead the way.",
            role: TeamGoalType::Patrol,
            target_client: Some(0),
            target_origin: human_origin,
            duration_ms: TEAM_LEAD_TIME_MS,
        },
    ];
    assert_chat_order_cases(&cases, &ctx);
}

#[test]
fn apply_team_chat_order_handles_leader_query_dismiss_and_rejections() {
    let sarge = make_bot(1, "^1Sarge", Team::Red, 300.0, 700.0);
    let members = [
        make_human(0, "^3Commander", Team::Red, [256.0, -128.0, 32.0]),
        sarge.clone(),
        make_bot(2, "Xaero", Team::Red, 800.0, 200.0),
        make_bot(3, "BlueEnemy", Team::Blue, 400.0, 600.0),
    ];
    let state = ctf_state(FlagStatus::AtBase, FlagStatus::AtBase);
    let ctx = TeamOrderContext {
        bot: &sarge,
        members: &members,
        game_state: &state,
        team_leader: Some(1),
        now_ms: NOW_MS,
    };

    let saved = BotRoleAssignment::new(1, TeamGoalType::DefendKeyArea, None, RED_BASE, NOW_MS);
    let mut role = saved;

    // WhoIsLeader announces leader without mutating active assignment
    let who = parse_team_chat_order(0, "who is the team leader");
    assert_eq!(
        apply_team_chat_order(&mut role, &who, &ctx).as_deref(),
        Some("I'm the team leader."),
        "leader bot announces itself"
    );
    assert_eq!(role, saved, "WhoIsLeader must not mutate active role");

    // Dismiss clears active role
    let dismiss = parse_team_chat_order(0, "sarge dismissed");
    assert_eq!(
        apply_team_chat_order(&mut role, &dismiss, &ctx).as_deref(),
        Some("Acknowledged, returning to free roam."),
        "Dismiss returns authentic confirmation"
    );
    assert_eq!(
        role.role,
        TeamGoalType::None,
        "Dismiss clears role to TeamGoalType::None"
    );
    assert_eq!(role.target_client, None, "Dismiss clears target_client");

    // Non-matching addressee, enemy sender, self-follow, and Unknown do NOT mutate role
    let mut untouched = saved;
    let rejections = [
        (0, "xaero get the flag", "wrong addressee"),
        (3, "sarge get the flag", "enemy sender"),
        (1, "follow me", "self-follow"),
        (0, "nice shot", "unknown text"),
    ];
    for (sender, msg, label) in rejections {
        let parsed = parse_team_chat_order(sender, msg);
        assert_eq!(
            apply_team_chat_order(&mut untouched, &parsed, &ctx),
            None,
            "{label} should return None"
        );
        assert_eq!(untouched, saved, "{label} must not mutate assignment");
    }
}

#[test]
fn team_coordinator_handle_team_chat_routes_addressed_broadcast_and_leader_queries() {
    let human = make_human(0, "Player", Team::Red, [0.0, 0.0, 32.0]);
    let sarge = make_bot(1, "^1Sarge", Team::Red, 200.0, 800.0);
    let xaero = make_bot(2, "^4Xaero", Team::Red, 700.0, 300.0);
    let enemy = make_bot(3, "EnemyBot", Team::Blue, 200.0, 800.0);
    let members = [human, sarge, xaero, enemy];
    let state = ctf_state(FlagStatus::AtBase, FlagStatus::AtBase);

    let mut coord = TeamCoordinator::new(Team::Red);
    let leader = coord.elect_leader(&members, LeaderPreference::BotsOnly);
    assert_eq!(leader, Some(1), "Sarge elected team leader");

    // Addressed command only updates Sarge
    let replies = coord.handle_team_chat(0, "^1Sarge ^7defend base", &members, &state, NOW_MS);
    assert_eq!(replies.len(), 1, "only Sarge replies to addressed order");
    assert_eq!(replies[0].0, 1, "reply comes from client 1 (Sarge)");
    assert_eq!(
        coord.assignment(1).map(|a| a.role),
        Some(TeamGoalType::DefendKeyArea),
        "Sarge assigned DefendKeyArea"
    );
    assert_eq!(
        coord.assignment(2).map(|a| a.role),
        Some(TeamGoalType::None),
        "Xaero remains unassigned"
    );

    // Broadcast WhoIsLeader: only leader (Sarge) replies
    let leader_replies =
        coord.handle_team_chat(0, "who is the team leader?", &members, &state, NOW_MS + 100);
    assert_eq!(
        leader_replies,
        vec![(1, "I'm the team leader.".to_owned())],
        "only the elected team leader replies to broadcast WhoIsLeader"
    );

    // Directly asking Xaero who the leader is names Sarge (color-stripped)
    let ask_xaero = coord.handle_team_chat(
        0,
        "xaero, who is the team leader?",
        &members,
        &state,
        NOW_MS + 200,
    );
    assert_eq!(
        ask_xaero,
        vec![(2, "Sarge is the team leader.".to_owned())],
        "addressed non-leader names the current leader without color codes"
    );

    // Broadcast GetFlag updates both Red bots
    let all_replies = coord.handle_team_chat(0, "get the flag", &members, &state, NOW_MS + 300);
    assert_eq!(all_replies.len(), 2, "both Red bots accept broadcast order");
    assert_eq!(
        coord.assignment(1).map(|a| a.role),
        Some(TeamGoalType::GetFlag),
        "Sarge switched to GetFlag"
    );
    assert_eq!(
        coord.assignment(2).map(|a| a.role),
        Some(TeamGoalType::GetFlag),
        "Xaero switched to GetFlag"
    );

    // Enemy chat is ignored by Red team
    let enemy_replies = coord.handle_team_chat(3, "dismissed", &members, &state, NOW_MS + 400);
    assert!(
        enemy_replies.is_empty(),
        "enemy team messages produce no replies"
    );
    assert_eq!(
        coord.assignment(1).map(|a| a.role),
        Some(TeamGoalType::GetFlag),
        "enemy chat cannot dismiss Red bots"
    );
}
