//! Integration tests for Quake III Arena deathmatch bot tactical AI,
//! DM node state machine, chat triggers, and team command parser
//! (`crates/game/src/ai_dmq3.rs`).

use ioq3_game::ai_dmq3::{
    BotChatEvent, BotChatGate, BotCombatContext, BotItemTimer, BotWeaponPrefs,
    DEFAULT_CHASE_TIMEOUT_MS, DEFAULT_RETREAT_LOST_SIGHT_MS, DmAiNode, DmEnemySnapshot, DmGoalItem,
    DmNetState, DmPerception, KillStyle, MEGA_HEALTH_RESPAWN_MS, MatchPlayState, ParsedBotOrder,
    QUAD_DAMAGE_RESPAWN_MS, RED_ARMOR_RESPAWN_MS, RocketJumpContext, choose_best_weapon,
    compute_lead_aim_angles, parse_team_chat_command, should_rocket_jump,
};
use ioq3_game::bg_public::{
    DEFAULT_GRAVITY, MOD_BFG, MOD_FALLING, MOD_GAUNTLET, MOD_LAVA, MOD_RAILGUN, MOD_SLIME,
    MOD_SUICIDE, MOD_TELEFRAG, MOD_WATER, WP_BFG, WP_GAUNTLET, WP_GRENADE_LAUNCHER, WP_LIGHTNING,
    WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use ioq3_game::g_missile::MissileSpec;
use ioq3_qcommon::q_math::{angle_vectors, vector_length, vector_ma, vector_subtract};

const fn weapon_bit(weapon: usize) -> i32 {
    1 << weapon
}

fn full_arsenal_mask() -> i32 {
    weapon_bit(WP_GAUNTLET)
        | weapon_bit(WP_MACHINEGUN)
        | weapon_bit(WP_SHOTGUN)
        | weapon_bit(WP_GRENADE_LAUNCHER)
        | weapon_bit(WP_ROCKET_LAUNCHER)
        | weapon_bit(WP_LIGHTNING)
        | weapon_bit(WP_RAILGUN)
        | weapon_bit(WP_PLASMAGUN)
        | weapon_bit(WP_BFG)
}

fn full_ammo() -> [i32; 16] {
    let mut ammo = [0_i32; 16];
    ammo[WP_GAUNTLET] = -1;
    ammo[WP_MACHINEGUN] = 100;
    ammo[WP_SHOTGUN] = 20;
    ammo[WP_GRENADE_LAUNCHER] = 15;
    ammo[WP_ROCKET_LAUNCHER] = 20;
    ammo[WP_LIGHTNING] = 100;
    ammo[WP_RAILGUN] = 15;
    ammo[WP_PLASMAGUN] = 80;
    ammo[WP_BFG] = 10;
    ammo
}

fn assert_approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

#[test]
fn weapon_selection_across_range_bands() {
    let prefs = BotWeaponPrefs::default();
    let base_ctx = BotCombatContext {
        owned_weapons_mask: full_arsenal_mask(),
        ammo: full_ammo(),
        ..BotCombatContext::default()
    };

    // Melee range -> Gauntlet.
    let melee_ctx = BotCombatContext {
        enemy_dist: 40.0,
        ..base_ctx
    };
    assert_eq!(
        choose_best_weapon(&melee_ctx, &prefs),
        WP_GAUNTLET,
        "bot should choose Gauntlet at melee distance"
    );

    // Close range -> Shotgun.
    let close_ctx = BotCombatContext {
        enemy_dist: 150.0,
        ..base_ctx
    };
    assert_eq!(
        choose_best_weapon(&close_ctx, &prefs),
        WP_SHOTGUN,
        "bot should choose Shotgun at close range"
    );

    // Mid range -> Rocket Launcher (and Plasma when Rocket & BFG are absent).
    let mid_ctx = BotCombatContext {
        enemy_dist: 420.0,
        ..base_ctx
    };
    assert_eq!(
        choose_best_weapon(&mid_ctx, &prefs),
        WP_ROCKET_LAUNCHER,
        "bot should choose Rocket Launcher at mid range"
    );

    let mid_no_rl_ctx = BotCombatContext {
        owned_weapons_mask: full_arsenal_mask()
            & !weapon_bit(WP_ROCKET_LAUNCHER)
            & !weapon_bit(WP_BFG),
        ..mid_ctx
    };
    assert_eq!(
        choose_best_weapon(&mid_no_rl_ctx, &prefs),
        WP_PLASMAGUN,
        "bot should choose Plasmagun at mid range when Rocket Launcher and BFG are absent"
    );

    // Long range -> Railgun (and Machinegun when Railgun & BFG are absent).
    let long_ctx = BotCombatContext {
        enemy_dist: 1_000.0,
        ..base_ctx
    };
    assert_eq!(
        choose_best_weapon(&long_ctx, &prefs),
        WP_RAILGUN,
        "bot should choose Railgun at long range"
    );

    let long_no_rail_ctx = BotCombatContext {
        owned_weapons_mask: full_arsenal_mask() & !weapon_bit(WP_RAILGUN) & !weapon_bit(WP_BFG),
        ..long_ctx
    };
    assert_eq!(
        choose_best_weapon(&long_no_rail_ctx, &prefs),
        WP_MACHINEGUN,
        "bot should choose Machinegun at long range when Railgun and BFG are absent"
    );
}

#[test]
fn weapon_selection_underwater_lightning_safety() {
    let prefs = BotWeaponPrefs::default();
    let lg_and_mg = BotCombatContext {
        enemy_dist: 240.0,
        owned_weapons_mask: weapon_bit(WP_GAUNTLET)
            | weapon_bit(WP_MACHINEGUN)
            | weapon_bit(WP_LIGHTNING),
        ammo: full_ammo(),
        underwater: false,
        ..BotCombatContext::default()
    };

    assert_eq!(
        choose_best_weapon(&lg_and_mg, &prefs),
        WP_LIGHTNING,
        "Lightning Gun should win on dry land at 240u over Machinegun"
    );

    let underwater_ctx = BotCombatContext {
        underwater: true,
        ..lg_and_mg
    };
    assert_eq!(
        choose_best_weapon(&underwater_ctx, &prefs),
        WP_MACHINEGUN,
        "Lightning Gun must be disqualified underwater in favor of Machinegun"
    );

    let lg_only_underwater = BotCombatContext {
        owned_weapons_mask: weapon_bit(WP_GAUNTLET) | weapon_bit(WP_LIGHTNING),
        underwater: true,
        ..lg_and_mg
    };
    assert_eq!(
        choose_best_weapon(&lg_only_underwater, &prefs),
        WP_GAUNTLET,
        "underwater bot with only LG and Gauntlet must fall back to Gauntlet"
    );
}

#[test]
fn weapon_selection_point_blank_rocket_and_quad_safety() {
    let prefs = BotWeaponPrefs::default();
    let point_blank = BotCombatContext {
        enemy_dist: 80.0,
        owned_weapons_mask: weapon_bit(WP_GAUNTLET)
            | weapon_bit(WP_MACHINEGUN)
            | weapon_bit(WP_ROCKET_LAUNCHER)
            | weapon_bit(WP_GRENADE_LAUNCHER),
        ammo: full_ammo(),
        ..BotCombatContext::default()
    };

    assert_eq!(
        choose_best_weapon(&point_blank, &prefs),
        WP_MACHINEGUN,
        "bot must avoid point-blank Rocket/Grenade self-splash when Machinegun is available"
    );

    // At 180u without Quad, Rocket beats Machinegun; with Quad active, tripled
    // self-splash makes Machinegun safer than Rocket at 180u.
    let close_quad = BotCombatContext {
        enemy_dist: 180.0,
        owned_weapons_mask: weapon_bit(WP_MACHINEGUN) | weapon_bit(WP_ROCKET_LAUNCHER),
        ammo: full_ammo(),
        has_quad: true,
        ..BotCombatContext::default()
    };
    assert_eq!(
        choose_best_weapon(&close_quad, &prefs),
        WP_MACHINEGUN,
        "Quad Damage should penalize close-range Rocket self-splash below 220u"
    );
}

#[test]
fn weapon_selection_empty_ammo_and_custom_prefs() {
    let default_prefs = BotWeaponPrefs::default();

    let empty_ammo_ctx = BotCombatContext {
        enemy_dist: 350.0,
        owned_weapons_mask: weapon_bit(WP_GAUNTLET)
            | weapon_bit(WP_ROCKET_LAUNCHER)
            | weapon_bit(WP_RAILGUN),
        ammo: [0_i32; 16],
        ..BotCombatContext::default()
    };
    assert_eq!(
        choose_best_weapon(&empty_ammo_ctx, &default_prefs),
        WP_GAUNTLET,
        "empty ammo on ranged weapons must fall back to Gauntlet"
    );

    let no_weapons_ctx = BotCombatContext {
        owned_weapons_mask: 0,
        ..empty_ammo_ctx
    };
    assert_eq!(
        choose_best_weapon(&no_weapons_ctx, &default_prefs),
        WP_NONE,
        "empty weapon bitmask must return WP_NONE"
    );

    let plasma_fan_prefs = BotWeaponPrefs::default().with_weight(WP_PLASMAGUN, 250.0);
    let mid_ctx = BotCombatContext {
        enemy_dist: 400.0,
        owned_weapons_mask: full_arsenal_mask(),
        ammo: full_ammo(),
        ..BotCombatContext::default()
    };
    assert_eq!(
        choose_best_weapon(&mid_ctx, &plasma_fan_prefs),
        WP_PLASMAGUN,
        "custom BotWeaponPrefs must allow favoring Plasmagun over Rocket Launcher"
    );
}

#[test]
fn lead_aim_hitscan_and_stationary_targets() {
    let eye = [0.0, 0.0, 64.0];
    let target = [500.0, 0.0, 64.0];
    let fast_lateral_vel = [0.0, 320.0, 0.0];

    // Hitscan weapons ignore target velocity even at skill 5.
    for weapon in [WP_RAILGUN, WP_MACHINEGUN, WP_SHOTGUN, WP_LIGHTNING] {
        let angles = compute_lead_aim_angles(eye, target, fast_lateral_vel, weapon, 5.0);
        assert_approx(angles[0], 0.0, 0.05, "hitscan pitch");
        assert_approx(angles[1], 0.0, 0.05, "hitscan yaw");
        assert_approx(angles[2], 0.0, 0.01, "hitscan roll");
    }

    // Stationary projectile targets produce direct line-of-sight angles.
    for weapon in [WP_ROCKET_LAUNCHER, WP_PLASMAGUN, WP_BFG] {
        let angles = compute_lead_aim_angles(eye, target, [0.0; 3], weapon, 5.0);
        assert_approx(angles[0], 0.0, 0.05, "stationary projectile pitch");
        assert_approx(angles[1], 0.0, 0.05, "stationary projectile yaw");
    }
}

#[test]
fn lead_aim_moving_target_rocket_vs_plasma_and_skill_scaling() {
    let eye = [0.0, 0.0, 64.0];
    let target = [900.0, 0.0, 64.0];
    let vel = [0.0, 300.0, 0.0];

    let rocket_s1 = compute_lead_aim_angles(eye, target, vel, WP_ROCKET_LAUNCHER, 1.0);
    let rocket_s3 = compute_lead_aim_angles(eye, target, vel, WP_ROCKET_LAUNCHER, 3.0);
    let rocket_s5 = compute_lead_aim_angles(eye, target, vel, WP_ROCKET_LAUNCHER, 5.0);
    let plasma_s5 = compute_lead_aim_angles(eye, target, vel, WP_PLASMAGUN, 5.0);

    assert_approx(
        rocket_s1[1],
        0.0,
        0.05,
        "skill 1.0 should apply zero velocity lead",
    );
    assert!(
        rocket_s3[1] > 5.0 && rocket_s3[1] < rocket_s5[1],
        "skill 3.0 yaw ({}) must lie strictly between skill 1.0 and skill 5.0 ({})",
        rocket_s3[1],
        rocket_s5[1]
    );
    assert!(
        rocket_s5[1] > plasma_s5[1] && plasma_s5[1] > 5.0,
        "slower Rocket (900 u/s, yaw {}) must lead further ahead than faster Plasma (2000 u/s, yaw {})",
        rocket_s5[1],
        plasma_s5[1]
    );

    // Analytically verify that a 900 u/s rocket fired at skill-5 angles intercepts
    // the moving target: |target + vel * t - eye| == 900 * t.
    let (forward, _, _) = angle_vectors(&rocket_s5);
    let speed = MissileSpec::ROCKET.speed;
    // Since eye=(0,0,64), target=(900,0,64), vel=(0,300,0), intercept occurs at x=900:
    let t_hit = 900.0 / (forward[0] * speed);
    let rocket_pos = vector_ma(&eye, speed * t_hit, &forward);
    let target_future = vector_ma(&target, t_hit, &vel);
    let miss_dist = vector_length(&vector_subtract(&rocket_pos, &target_future));
    assert!(
        miss_dist < 1.0,
        "skill 5 Rocket lead should achieve exact intercept (miss_dist = {miss_dist})"
    );
}

#[test]
fn lead_aim_grenade_gravity_pitch_arc() {
    let eye = [0.0, 0.0, 64.0];
    let target = [350.0, 0.0, 64.0];

    // Stationary target at 350u on same elevation requires upward (negative) pitch.
    let angles = compute_lead_aim_angles(eye, target, [0.0; 3], WP_GRENADE_LAUNCHER, 5.0);
    assert!(
        angles[0] < -10.0 && angles[0] > -30.0,
        "Grenade Launcher must pitch upward (negative Q3A pitch), got {}",
        angles[0]
    );
    assert_approx(angles[1], 0.0, 0.05, "stationary grenade yaw");

    // Simulate ballistic flight under DEFAULT_GRAVITY to confirm landing height.
    let (forward, _, _) = angle_vectors(&angles);
    let speed = MissileSpec::GRENADE.speed;
    let vx = forward[0] * speed;
    let vz = forward[2] * speed;
    let t_flight = 350.0 / vx;
    let z_at_target = eye[2] + vz * t_flight - 0.5 * DEFAULT_GRAVITY * t_flight * t_flight;
    assert_approx(
        z_at_target,
        target[2],
        1.0,
        "grenade parabolic arc landing Z",
    );

    // Moving lateral target at skill 5 also leads in yaw compared to skill 1.
    let moving_s1 =
        compute_lead_aim_angles(eye, target, [0.0, 240.0, 0.0], WP_GRENADE_LAUNCHER, 1.0);
    let moving_s5 =
        compute_lead_aim_angles(eye, target, [0.0, 240.0, 0.0], WP_GRENADE_LAUNCHER, 5.0);
    assert!(
        moving_s5[1] > moving_s1[1] + 10.0,
        "skill 5 grenade aim (yaw {}) must lead moving target more than skill 1 (yaw {})",
        moving_s5[1],
        moving_s1[1]
    );
}

#[test]
fn dm_node_seek_to_battle_fight_to_retreat_and_recovery() {
    let mut state = DmNetState::new();
    let ltg = DmGoalItem {
        name: "Railgun".to_owned(),
        origin: [800.0, 0.0, 0.0],
        priority: 60.0,
    };
    let mut perception = DmPerception {
        origin: [0.0, 0.0, 0.0],
        health: 100,
        armor: 50,
        owned_weapons_mask: full_arsenal_mask(),
        ammo: full_ammo(),
        ltg_goal: Some(ltg),
        ..DmPerception::default()
    };

    // No enemy -> stays in SeekLtg moving toward LTG.
    let action1 = state.step_dm_node(&perception, 1_000);
    assert_eq!(
        action1.node,
        DmAiNode::SeekLtg,
        "idle bot should remain in SeekLtg"
    );
    assert!(
        !action1.should_fire,
        "bot should not fire with no visible enemy"
    );

    // Visible enemy sighted -> enters BattleFight.
    perception.enemy = Some(DmEnemySnapshot {
        entity_num: 2,
        origin: [400.0, 0.0, 0.0],
        velocity: [0.0; 3],
        visible: true,
        alive: true,
    });
    let action2 = state.step_dm_node(&perception, 1_100);
    assert_eq!(
        action2.node,
        DmAiNode::BattleFight,
        "healthy bot sighting an enemy must transition to BattleFight"
    );
    assert!(
        action2.should_fire,
        "bot in BattleFight with visible enemy should fire"
    );

    // Low HP -> transitions to BattleRetreat toward LTG while still returning fire.
    perception.health = 25;
    perception.armor = 0;
    let action3 = state.step_dm_node(&perception, 1_200);
    assert_eq!(
        action3.node,
        DmAiNode::BattleRetreat,
        "low-health bot must transition from BattleFight to BattleRetreat"
    );
    assert_eq!(
        action3.goal_origin,
        Some([800.0, 0.0, 0.0]),
        "retreating bot should move toward its supply LTG"
    );
    assert!(
        action3.should_fire,
        "retreating bot should still fire back while enemy is visible"
    );

    // Health/armor recovered -> returns to BattleFight.
    perception.health = 100;
    perception.armor = 50;
    let action4 = state.step_dm_node(&perception, 1_300);
    assert_eq!(
        action4.node,
        DmAiNode::BattleFight,
        "recovered bot with visible enemy should resume BattleFight"
    );
}

#[test]
fn dm_node_battle_chase_lost_sight_timeout_and_reacquire() {
    let mut state = DmNetState::new();
    let mut perception = DmPerception {
        origin: [0.0, 0.0, 0.0],
        health: 100,
        owned_weapons_mask: full_arsenal_mask(),
        ammo: full_ammo(),
        enemy: Some(DmEnemySnapshot {
            entity_num: 3,
            origin: [350.0, 0.0, 0.0],
            velocity: [0.0; 3],
            visible: true,
            alive: true,
        }),
        ..DmPerception::default()
    };

    // Enter BattleFight.
    let fight = state.step_dm_node(&perception, 2_000);
    assert_eq!(
        fight.node,
        DmAiNode::BattleFight,
        "must start in BattleFight when enemy is visible"
    );

    // Enemy breaks LOS -> enter BattleChase toward last seen origin.
    if let Some(enemy) = perception.enemy.as_mut() {
        enemy.visible = false;
    }
    let chase = state.step_dm_node(&perception, 2_500);
    assert_eq!(
        chase.node,
        DmAiNode::BattleChase,
        "healthy bot losing enemy LOS must enter BattleChase"
    );
    assert_eq!(
        chase.goal_origin,
        Some([350.0, 0.0, 0.0]),
        "chase goal must be enemy's last known position"
    );
    assert!(
        !chase.should_fire,
        "bot should not fire while chasing an unseen enemy"
    );

    // Still chasing before timeout expires.
    let still_chasing = state.step_dm_node(&perception, 2_500 + DEFAULT_CHASE_TIMEOUT_MS - 1_000);
    assert_eq!(
        still_chasing.node,
        DmAiNode::BattleChase,
        "bot must remain in BattleChase before chase_timeout_ms elapses"
    );

    // Re-acquiring LOS returns immediately to BattleFight.
    if let Some(enemy) = perception.enemy.as_mut() {
        enemy.visible = true;
    }
    let reacquired = state.step_dm_node(&perception, 3_000);
    assert_eq!(
        reacquired.node,
        DmAiNode::BattleFight,
        "re-acquiring LOS during chase must return to BattleFight"
    );

    // Lose LOS again and let full chase timeout elapse -> SeekLtg.
    if let Some(enemy) = perception.enemy.as_mut() {
        enemy.visible = false;
    }
    let chase_again = state.step_dm_node(&perception, 4_000);
    assert_eq!(
        chase_again.node,
        DmAiNode::BattleChase,
        "losing LOS again must re-enter BattleChase"
    );
    let timed_out = state.step_dm_node(&perception, 4_000 + DEFAULT_CHASE_TIMEOUT_MS);
    assert_eq!(
        timed_out.node,
        DmAiNode::SeekLtg,
        "chase must time out to SeekLtg after DEFAULT_CHASE_TIMEOUT_MS"
    );
}

#[test]
fn dm_node_battle_retreat_lost_sight_expiry() {
    let mut state = DmNetState::new();
    let mut perception = DmPerception {
        origin: [0.0, 0.0, 0.0],
        health: 20,
        armor: 0,
        owned_weapons_mask: full_arsenal_mask(),
        ammo: full_ammo(),
        enemy: Some(DmEnemySnapshot {
            entity_num: 4,
            origin: [300.0, 0.0, 0.0],
            velocity: [0.0; 3],
            visible: true,
            alive: true,
        }),
        ..DmPerception::default()
    };

    let retreat = state.step_dm_node(&perception, 5_000);
    assert_eq!(
        retreat.node,
        DmAiNode::BattleRetreat,
        "low-health bot spotting enemy must enter BattleRetreat"
    );

    if let Some(enemy) = perception.enemy.as_mut() {
        enemy.visible = false;
    }
    let mid_retreat = state.step_dm_node(&perception, 5_000 + DEFAULT_RETREAT_LOST_SIGHT_MS - 500);
    assert_eq!(
        mid_retreat.node,
        DmAiNode::BattleRetreat,
        "retreating bot must keep retreating before 4s lost-sight memory expires"
    );

    let cleared = state.step_dm_node(&perception, 5_000 + DEFAULT_RETREAT_LOST_SIGHT_MS);
    assert_eq!(
        cleared.node,
        DmAiNode::SeekLtg,
        "retreating bot should drop to SeekLtg once enemy is unseen for 4s"
    );
}

#[test]
fn dm_node_nbg_detours_in_seek_and_battle() {
    let mut state = DmNetState::new();
    let nbg = DmGoalItem {
        name: "Health 25".to_owned(),
        origin: [100.0, 0.0, 0.0],
        priority: 40.0,
    };
    let mut perception = DmPerception {
        origin: [0.0, 0.0, 0.0],
        health: 80,
        nbg_goal: Some(nbg),
        ..DmPerception::default()
    };

    // Out-of-combat NBG detour.
    let seek_nbg = state.step_dm_node(&perception, 1_000);
    assert_eq!(
        seek_nbg.node,
        DmAiNode::SeekNbg,
        "nearby item within 150u should trigger SeekNbg from SeekLtg"
    );
    assert_eq!(
        seek_nbg.goal_label.as_deref(),
        Some("Health 25"),
        "SeekNbg should target the nearby item"
    );

    // Reaching the NBG returns to SeekLtg.
    perception.origin = [90.0, 0.0, 0.0];
    let back_to_ltg = state.step_dm_node(&perception, 1_500);
    assert_eq!(
        back_to_ltg.node,
        DmAiNode::SeekLtg,
        "reaching NBG within 32u must return to SeekLtg"
    );

    // In-combat NBG detour during retreat.
    perception.origin = [0.0, 0.0, 0.0];
    perception.health = 25;
    perception.enemy = Some(DmEnemySnapshot {
        entity_num: 5,
        origin: [400.0, 0.0, 0.0],
        velocity: [0.0; 3],
        visible: true,
        alive: true,
    });
    let enter_retreat = state.step_dm_node(&perception, 2_000);
    assert_eq!(
        enter_retreat.node,
        DmAiNode::BattleRetreat,
        "low-HP bot enters BattleRetreat first"
    );
    let battle_nbg = state.step_dm_node(&perception, 2_100);
    assert_eq!(
        battle_nbg.node,
        DmAiNode::BattleNbg,
        "retreating bot with nearby health item should detour into BattleNbg"
    );
    assert!(
        battle_nbg.should_fire,
        "bot in BattleNbg should continue firing at visible enemy"
    );
}

#[test]
fn dm_node_observer_and_intermission_overrides() {
    let mut state = DmNetState::new();
    let mut perception = DmPerception {
        play_state: MatchPlayState::Observer,
        ..DmPerception::default()
    };

    let obs = state.step_dm_node(&perception, 1_000);
    assert_eq!(
        obs.node,
        DmAiNode::Observer,
        "observer state must force DmAiNode::Observer"
    );

    perception.play_state = MatchPlayState::Intermission;
    let interm = state.step_dm_node(&perception, 2_000);
    assert_eq!(
        interm.node,
        DmAiNode::Intermission,
        "intermission state must force DmAiNode::Intermission"
    );

    perception.play_state = MatchPlayState::Active;
    let active = state.step_dm_node(&perception, 3_000);
    assert_eq!(
        active.node,
        DmAiNode::SeekLtg,
        "leaving intermission must resume DmAiNode::SeekLtg"
    );
}

#[test]
fn dm_node_item_timer_contesting_mega_red_quad() {
    assert_eq!(
        MEGA_HEALTH_RESPAWN_MS, 35_000,
        "Mega Health respawn must be 35s"
    );
    assert_eq!(
        RED_ARMOR_RESPAWN_MS, 25_000,
        "Red Armor respawn must be 25s"
    );
    assert_eq!(
        QUAD_DAMAGE_RESPAWN_MS, 120_000,
        "Quad Damage respawn must be 120s"
    );
    assert_eq!(
        BotItemTimer::standard_respawn_ms("Mega Health"),
        Some(35_000),
        "standard lookup for Mega Health must be 35s"
    );
    assert_eq!(
        BotItemTimer::standard_respawn_ms("Red Armor"),
        Some(25_000),
        "standard lookup for Red Armor must be 25s"
    );
    assert_eq!(
        BotItemTimer::standard_respawn_ms("Quad Damage"),
        Some(120_000),
        "standard lookup for Quad Damage must be 120s"
    );

    let mut state = DmNetState::new();
    state.register_item_timer(BotItemTimer::red_armor([100.0, 0.0, 0.0], 0));
    state.register_item_timer(BotItemTimer::mega_health([200.0, 0.0, 0.0], 0));
    state.register_item_timer(BotItemTimer::quad_damage([300.0, 0.0, 0.0], 0));

    let perception = DmPerception {
        ltg_goal: Some(DmGoalItem {
            name: "Shotgun".to_owned(),
            origin: [50.0, 50.0, 0.0],
            priority: 40.0,
        }),
        ..DmPerception::default()
    };

    // At t = 10s, no major item is within the 5s contest window -> normal LTG.
    let early = state.step_dm_node(&perception, 10_000);
    assert_eq!(
        early.goal_label.as_deref(),
        Some("Shotgun"),
        "before any timed item window, bot should seek normal LTG"
    );

    // At t = 21s, Red Armor (25s) enters the 5s contest window.
    let red_contest = state.step_dm_node(&perception, 21_000);
    assert_eq!(
        red_contest.goal_label.as_deref(),
        Some("Red Armor"),
        "bot should contest Red Armor 4s before its 25s respawn"
    );

    // At t = 31s, Mega Health (35s, priority 90) outranks Red Armor (priority 85).
    let mega_contest = state.step_dm_node(&perception, 31_000);
    assert_eq!(
        mega_contest.goal_label.as_deref(),
        Some("Mega Health"),
        "Mega Health (priority 90) should outrank Red Armor when both are ready"
    );

    // At t = 116s, Quad Damage (120s, priority 100) outranks both Mega and Red Armor.
    let quad_contest = state.step_dm_node(&perception, 116_000);
    assert_eq!(
        quad_contest.goal_label.as_deref(),
        Some("Quad Damage"),
        "Quad Damage (priority 100) must take top priority within 5s of 120s respawn"
    );
    assert_eq!(
        quad_contest.goal_origin,
        Some([300.0, 0.0, 0.0]),
        "bot goal origin must point to Quad Damage spawn"
    );
}

#[test]
fn rocket_jump_eligibility_rules() {
    let eligible = RocketJumpContext {
        my_origin: [0.0, 0.0, 0.0],
        target_origin: [120.0, 0.0, 140.0],
        health: 85,
        owned_weapons_mask: weapon_bit(WP_ROCKET_LAUNCHER),
        rocket_ammo: 5,
        has_quad: false,
        underwater: false,
    };
    assert!(
        should_rocket_jump(&eligible),
        "healthy bot with RL, rockets, and elevated ledge should be eligible to rocket jump"
    );

    // Health boundary: 60 fails, 61 passes.
    assert!(
        !should_rocket_jump(&RocketJumpContext {
            health: 60,
            ..eligible
        }),
        "health == 60 must NOT allow rocket jumping"
    );
    assert!(
        should_rocket_jump(&RocketJumpContext {
            health: 61,
            ..eligible
        }),
        "health == 61 should allow rocket jumping"
    );

    // Missing RL or zero ammo fails; infinite ammo (-1) passes.
    assert!(
        !should_rocket_jump(&RocketJumpContext {
            owned_weapons_mask: weapon_bit(WP_RAILGUN),
            ..eligible
        }),
        "bot without Rocket Launcher cannot rocket jump"
    );
    assert!(
        !should_rocket_jump(&RocketJumpContext {
            rocket_ammo: 0,
            ..eligible
        }),
        "bot with 0 rockets cannot rocket jump"
    );
    assert!(
        should_rocket_jump(&RocketJumpContext {
            rocket_ammo: -1,
            ..eligible
        }),
        "infinite rocket ammo (-1) should allow rocket jump"
    );

    // Quad Damage or underwater disables rocket jumping.
    assert!(
        !should_rocket_jump(&RocketJumpContext {
            has_quad: true,
            ..eligible
        }),
        "Quad Damage must disable rocket jumping to avoid suicide"
    );
    assert!(
        !should_rocket_jump(&RocketJumpContext {
            underwater: true,
            ..eligible
        }),
        "underwater bot should swim rather than rocket jump"
    );

    // Flat target or excessively high/far target fails.
    assert!(
        !should_rocket_jump(&RocketJumpContext {
            target_origin: [120.0, 0.0, 24.0],
            ..eligible
        }),
        "low step (24u) does not warrant a rocket jump"
    );
    assert!(
        !should_rocket_jump(&RocketJumpContext {
            target_origin: [120.0, 0.0, 400.0],
            ..eligible
        }),
        "unreachable height (400u) should not trigger a rocket jump"
    );

    // Integration inside DmNetState::step_dm_node sets should_rocket_jump = true.
    let mut state = DmNetState::new();
    let perception = DmPerception {
        origin: [0.0, 0.0, 0.0],
        health: 100,
        owned_weapons_mask: weapon_bit(WP_ROCKET_LAUNCHER),
        ammo: full_ammo(),
        ltg_goal: Some(DmGoalItem {
            name: "Mega Health".to_owned(),
            origin: [100.0, 0.0, 150.0],
            priority: 90.0,
        }),
        ..DmPerception::default()
    };
    let action = state.step_dm_node(&perception, 1_000);
    assert!(
        action.should_rocket_jump,
        "step_dm_node should flag rocket-jump opportunity toward elevated LTG"
    );
}

#[test]
fn chat_gate_rate_limiting_and_frequency_bounds() {
    let mut gate = BotChatGate::new(1.0, 25_000, 42);

    let first = gate.evaluate_chat_trigger(BotChatEvent::StartLevel, 1_000, KillStyle::Standard);
    assert_eq!(
        first,
        Some("level_start"),
        "first eligible chat at frequency 1.0 must fire immediately"
    );
    assert_eq!(
        gate.last_chat_ms, 1_000,
        "last_chat_ms must update when a chat triggers"
    );

    // Within cooldown window -> rate-limited.
    let blocked = gate.evaluate_chat_trigger(BotChatEvent::Kill, 25_999, KillStyle::Rail);
    assert_eq!(
        blocked, None,
        "chat before min_interval_ms cooldown expires must be suppressed"
    );

    // Exactly at cooldown boundary -> allowed.
    let allowed = gate.evaluate_chat_trigger(BotChatEvent::Kill, 26_000, KillStyle::Rail);
    assert_eq!(
        allowed,
        Some("kill_rail"),
        "chat once min_interval_ms elapses must be permitted"
    );

    // Zero frequency -> never chats even when cooldown elapsed.
    let mut silent = BotChatGate::new(0.0, 0, 99);
    assert_eq!(
        silent.evaluate_chat_trigger(BotChatEvent::Kill, 50_000, KillStyle::Gauntlet),
        None,
        "chat_frequency 0.0 must suppress all chats"
    );

    // Fractional frequency deterministically fires on some trials and skips others.
    let mut partial = BotChatGate::new(0.5, 0, 12_345);
    let mut fired = 0_u32;
    for step in 0..40_i32 {
        if partial
            .evaluate_chat_trigger(BotChatEvent::Random, step * 1_000, KillStyle::Standard)
            .is_some()
        {
            fired += 1;
        }
    }
    assert!(
        fired > 5 && fired < 35,
        "fractional frequency 0.5 should trigger a subset of 40 trials, got {fired}"
    );
}

#[test]
fn chat_gate_authentic_q3a_event_to_key_mapping() {
    let mut gate = BotChatGate::new(1.0, 0, 777);

    let cases = [
        (BotChatEvent::EnterGame, KillStyle::Standard, "game_enter"),
        (BotChatEvent::ExitGame, KillStyle::Standard, "game_exit"),
        (BotChatEvent::StartLevel, KillStyle::Standard, "level_start"),
        (BotChatEvent::EndLevel, KillStyle::Victory, "level_end_win"),
        (BotChatEvent::EndLevel, KillStyle::Defeat, "level_end_lose"),
        (BotChatEvent::EndLevel, KillStyle::Standard, "level_end"),
        (BotChatEvent::Kill, KillStyle::Rail, "kill_rail"),
        (BotChatEvent::Kill, KillStyle::Gauntlet, "kill_gauntlet"),
        (BotChatEvent::Kill, KillStyle::Telefrag, "kill_telefrag"),
        (BotChatEvent::Kill, KillStyle::EnemySuicide, "enemy_suicide"),
        (BotChatEvent::Death, KillStyle::Lava, "death_lava"),
        (BotChatEvent::Death, KillStyle::Slime, "death_slime"),
        (BotChatEvent::Death, KillStyle::Drown, "death_drown"),
        (BotChatEvent::Death, KillStyle::Falling, "death_cratered"),
        (BotChatEvent::Death, KillStyle::Suicide, "death_suicide"),
        (BotChatEvent::Death, KillStyle::Telefrag, "death_telefrag"),
        (BotChatEvent::Death, KillStyle::Rail, "death_rail"),
        (BotChatEvent::Death, KillStyle::Gauntlet, "death_gauntlet"),
        (BotChatEvent::Death, KillStyle::Bfg, "death_bfg"),
        (
            BotChatEvent::HitNoDeath,
            KillStyle::HitTalking,
            "hit_talking",
        ),
        (BotChatEvent::HitNoDeath, KillStyle::Standard, "hit_nodeath"),
        (BotChatEvent::HitNoKill, KillStyle::Standard, "hit_nokill"),
        (BotChatEvent::Praise, KillStyle::Standard, "kill_praise"),
        (BotChatEvent::Insult, KillStyle::Standard, "kill_insult"),
    ];

    for (idx, (event, style, expected_key)) in cases.into_iter().enumerate() {
        let now_ms = i32::try_from(idx).unwrap_or(0) * 1_000;
        assert_eq!(
            gate.evaluate_chat_trigger(event, now_ms, style),
            Some(expected_key),
            "unexpected Q3A chat key for ({event:?}, {style:?})"
        );
    }

    // Verify MOD_* -> KillStyle mapping.
    assert_eq!(
        KillStyle::from_mod(MOD_RAILGUN),
        KillStyle::Rail,
        "MOD_RAILGUN"
    );
    assert_eq!(
        KillStyle::from_mod(MOD_GAUNTLET),
        KillStyle::Gauntlet,
        "MOD_GAUNTLET"
    );
    assert_eq!(
        KillStyle::from_mod(MOD_TELEFRAG),
        KillStyle::Telefrag,
        "MOD_TELEFRAG"
    );
    assert_eq!(KillStyle::from_mod(MOD_LAVA), KillStyle::Lava, "MOD_LAVA");
    assert_eq!(
        KillStyle::from_mod(MOD_SLIME),
        KillStyle::Slime,
        "MOD_SLIME"
    );
    assert_eq!(
        KillStyle::from_mod(MOD_WATER),
        KillStyle::Drown,
        "MOD_WATER"
    );
    assert_eq!(
        KillStyle::from_mod(MOD_FALLING),
        KillStyle::Falling,
        "MOD_FALLING"
    );
    assert_eq!(
        KillStyle::from_mod(MOD_SUICIDE),
        KillStyle::Suicide,
        "MOD_SUICIDE"
    );
    assert_eq!(KillStyle::from_mod(MOD_BFG), KillStyle::Bfg, "MOD_BFG");
}

#[test]
fn team_chat_command_addressed_bots_and_broadcasts() {
    assert_eq!(
        parse_team_chat_command("Player", "sarge get the flag", "Sarge"),
        Some(ParsedBotOrder::GetFlag),
        "addressed 'sarge get the flag' must parse as GetFlag"
    );
    assert_eq!(
        parse_team_chat_command("Player", "everyone defend base", "Sarge"),
        Some(ParsedBotOrder::DefendBase),
        "broadcast 'everyone defend base' must parse as DefendBase"
    );
    assert_eq!(
        parse_team_chat_command("Player", "all defend base", "Visor"),
        Some(ParsedBotOrder::DefendBase),
        "broadcast 'all defend base' must parse as DefendBase"
    );
    assert_eq!(
        parse_team_chat_command("Player", "visor follow me", "Visor"),
        Some(ParsedBotOrder::FollowMe),
        "addressed 'visor follow me' must parse as FollowMe"
    );
    assert_eq!(
        parse_team_chat_command("Player", "anarki camp here", "Anarki"),
        Some(ParsedBotOrder::CampHere),
        "addressed 'anarki camp here' must parse as CampHere"
    );
    assert_eq!(
        parse_team_chat_command("Player", "crash return flag", "Crash"),
        Some(ParsedBotOrder::ReturnFlag),
        "addressed 'crash return flag' must parse as ReturnFlag"
    );
    assert_eq!(
        parse_team_chat_command("Player", "who is team leader", "Sarge"),
        Some(ParsedBotOrder::WhoIsTeamLeader),
        "unaddressed 'who is team leader' must parse as WhoIsTeamLeader"
    );
    assert_eq!(
        parse_team_chat_command("Player", "checkpoint alpha", "Sarge"),
        Some(ParsedBotOrder::Checkpoint("alpha".to_owned())),
        "'checkpoint alpha' must parse as Checkpoint(\"alpha\")"
    );
    assert_eq!(
        parse_team_chat_command("Player", "sarge patrol the area", "Sarge"),
        Some(ParsedBotOrder::Patrol),
        "addressed patrol order must parse as Patrol"
    );
    assert_eq!(
        parse_team_chat_command("Player", "sarge report status", "Sarge"),
        Some(ParsedBotOrder::ReportStatus),
        "addressed status query must parse as ReportStatus"
    );
    assert_eq!(
        parse_team_chat_command("Player", "sarge what are you doing?", "Sarge"),
        Some(ParsedBotOrder::ReportStatus),
        "Q3A 'what are you doing?' must parse as ReportStatus"
    );
    assert_eq!(
        parse_team_chat_command("Player", "sarge you are dismissed", "Sarge"),
        Some(ParsedBotOrder::Dismiss),
        "addressed dismiss order must parse as Dismiss"
    );
    assert_eq!(
        parse_team_chat_command("Player", "sarge and visor defend base", "Visor"),
        Some(ParsedBotOrder::DefendBase),
        "multi-addressee order should match second listed bot"
    );
}

#[test]
fn team_chat_command_color_codes_self_and_ignored_messages() {
    // Quake III Arena color codes stripped from sender, message, and bot_name.
    assert_eq!(
        parse_team_chat_command("^2Leader", "^1Sarge^7, get the flag!", "^3Sarge"),
        Some(ParsedBotOrder::GetFlag),
        "color-coded addressed command must match after stripping ^0..^7 escapes"
    );

    // Addressed to another bot -> ignored.
    assert_eq!(
        parse_team_chat_command("Player", "visor follow me", "Sarge"),
        None,
        "command addressed to Visor must be ignored by Sarge"
    );

    // Bot ignores its own team chat messages.
    assert_eq!(
        parse_team_chat_command("^1Sarge", "everyone defend base", "^7Sarge"),
        None,
        "bot must ignore commands sent by itself"
    );

    // Unrecognized banter -> ignored.
    assert_eq!(
        parse_team_chat_command("Player", "nice rail shot!", "Sarge"),
        None,
        "non-command chatter must return None"
    );

    // Bare checkpoint without a name -> ignored.
    assert_eq!(
        parse_team_chat_command("Player", "checkpoint", "Sarge"),
        None,
        "checkpoint command without a name must return None"
    );
}
