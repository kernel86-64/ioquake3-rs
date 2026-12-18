//! Integration and real-BSP tests for the Quake III Arena bot AI decision
//! engine and combat finite-state machine (`crates/game/src/ai_main.rs`).

use std::path::Path;

use ioq3_game::ai_main::{
    BotAiNode, BotBrain, BotCombatStyle, BotEnemyObservation, BotGoalTarget, BotSkillProfile,
    BotWorldPerception, bot_aim_at_enemy, bot_change_view_angles, bot_choose_best_weapon,
    bot_find_best_enemy, bot_wants_to_retreat,
};
use ioq3_game::bg_pmove::BUTTON_ATTACK;
use ioq3_game::bg_public::{
    CONTENTS_SOLID, DEFAULT_VIEWHEIGHT, WP_BFG, WP_GAUNTLET, WP_GRENADE_LAUNCHER, WP_LIGHTNING,
    WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use ioq3_game::g_spawn::spawn_map_entities;
use ioq3_game::g_utils::GEntity;
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{angle_vectors, vector_length, vector_ma, vector_subtract};

const fn weapon_mask_bit(weapon: usize) -> i32 {
    match weapon {
        WP_GAUNTLET => 1 << 1,
        WP_MACHINEGUN => 1 << 2,
        WP_SHOTGUN => 1 << 3,
        WP_GRENADE_LAUNCHER => 1 << 4,
        WP_ROCKET_LAUNCHER => 1 << 5,
        WP_LIGHTNING => 1 << 6,
        WP_RAILGUN => 1 << 7,
        WP_PLASMAGUN => 1 << 8,
        WP_BFG => 1 << 9,
        _ => 0,
    }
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
    ammo[WP_BFG] = 15;
    ammo
}

fn combat_perception(now_ms: i32) -> BotWorldPerception {
    let weapons_mask = weapon_mask_bit(WP_GAUNTLET)
        | weapon_mask_bit(WP_MACHINEGUN)
        | weapon_mask_bit(WP_SHOTGUN)
        | weapon_mask_bit(WP_ROCKET_LAUNCHER)
        | weapon_mask_bit(WP_RAILGUN);

    BotWorldPerception {
        origin: [0.0, 0.0, 0.0],
        velocity: [0.0; 3],
        viewangles: [0.0, 0.0, 0.0],
        health: 100,
        armor: 50,
        weapon: WP_MACHINEGUN,
        weapons_mask,
        ammo: full_ammo(),
        now_ms,
        enemies: Vec::new(),
        ltg_goal: Some(BotGoalTarget {
            origin: [600.0, 0.0, 0.0],
            item_importance: 50.0,
            is_nearby: false,
        }),
        nbg_goal: None,
        in_intermission: false,
    }
}

fn assert_approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

fn short_to_angle_180(short_val: i32) -> f32 {
    let raw = u16::try_from(short_val & 0xffff).unwrap_or(0);
    let signed = i16::from_ne_bytes(raw.to_ne_bytes());
    f32::from(signed) * (360.0_f32 / 65536.0_f32)
}

fn load_q3dm1_clipmap() -> Option<ClipMap> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return None;
    }
    let paks = PakSet::open(basedir).ok()?;
    let bytes = paks.load_bsp("q3dm1").ok()?;
    ClipMap::load(&bytes).ok()
}

fn find_occluded_spawn_pair<'a>(
    cm: &ClipMap,
    spawns: &[&'a GEntity],
) -> Option<(&'a GEntity, &'a GEntity)> {
    for (i, a) in spawns.iter().enumerate() {
        let eye = [a.origin[0], a.origin[1], a.origin[2] + DEFAULT_VIEWHEIGHT];
        for (j, b) in spawns.iter().enumerate() {
            if i == j {
                continue;
            }
            let torso = box_trace(
                cm,
                eye,
                b.origin,
                [0.0; 3],
                [0.0; 3],
                0,
                CONTENTS_SOLID,
                false,
            );
            let head = box_trace(
                cm,
                eye,
                [b.origin[0], b.origin[1], b.origin[2] + 16.0],
                [0.0; 3],
                [0.0; 3],
                0,
                CONTENTS_SOLID,
                false,
            );
            if torso.fraction < 1.0 && head.fraction < 1.0 {
                return Some((a, b));
            }
        }
    }
    None
}

fn find_same_room_visible_point(cm: &ClipMap, eye: [f32; 3], fwd: [f32; 3]) -> ([f32; 3], f32) {
    let wall_tr = box_trace(
        cm,
        eye,
        vector_ma(&eye, 256.0, &fwd),
        [0.0; 3],
        [0.0; 3],
        0,
        CONTENTS_SOLID,
        false,
    );
    let safe_dist = (wall_tr.fraction * 256.0 * 0.5).max(48.0);
    let visible_pos = vector_ma(&eye, safe_dist, &fwd);
    let verify = box_trace(
        cm,
        eye,
        visible_pos,
        [0.0; 3],
        [0.0; 3],
        0,
        CONTENTS_SOLID,
        false,
    );
    assert!(
        verify.fraction >= 1.0 && !verify.startsolid,
        "same-room test target must have clear BSP LOS in q3dm1.bsp"
    );
    (visible_pos, safe_dist)
}

fn verify_battle_fight_burst(brain: &mut BotBrain, perception: &mut BotWorldPerception) {
    let (mut fired, mut strafed, mut jumped) = (false, false, false);
    for tick in 0..16 {
        perception.now_ms = 1100 + tick * 50;
        let out = brain.think(perception, None);
        assert_eq!(
            out.next_node,
            BotAiNode::BattleFight,
            "healthy bot stays in BattleFight (tick {tick})"
        );
        assert_eq!(
            out.selected_weapon, WP_ROCKET_LAUNCHER,
            "mid-range selects Rocket Launcher"
        );
        assert_eq!(
            usize::from(out.usercmd.weapon),
            WP_ROCKET_LAUNCHER,
            "UserCmd weapon matches selected weapon"
        );
        assert!(
            out.ideal_viewangles[1] > 2.0,
            "BattleFight leads +Y moving enemy"
        );
        strafed |= out.move_dir[1].abs() > 0.2 && out.usercmd.right_move != 0;
        jumped |= out.jump && out.usercmd.up_move == 127;
        if out.fire {
            assert_ne!(
                out.usercmd.buttons & BUTTON_ATTACK,
                0,
                "fire=true sets BUTTON_ATTACK"
            );
            fired = true;
        }
        perception.viewangles = [
            short_to_angle_180(out.usercmd.angles[0]),
            short_to_angle_180(out.usercmd.angles[1]),
            0.0,
        ];
    }
    assert!(strafed, "bot must circle-strafe in BattleFight");
    assert!(fired, "bot must fire after reaction delay inside aim cone");
    assert!(jumped, "skill 4 bot must jump during combat movement");
}

#[test]
fn bot_skill_profile_scales_monotonically_and_clamps() {
    let low = BotSkillProfile::for_skill(0.0);
    let mid = BotSkillProfile::for_skill(3.0);
    let high = BotSkillProfile::for_skill(9.0);
    let nan = BotSkillProfile::for_skill(f32::NAN);

    assert_approx(low.skill, 1.0, 1e-5, "below-min skill clamps to 1.0");
    assert_approx(high.skill, 5.0, 1e-5, "above-max skill clamps to 5.0");
    assert!(
        (1.0..=5.0).contains(&nan.skill),
        "NaN skill falls back into 1..=5, got {}",
        nan.skill
    );

    assert!(
        low.aim_skill < mid.aim_skill && mid.aim_skill < high.aim_skill,
        "aim_skill rises monotonically with skill"
    );
    assert!(
        low.aim_accuracy < mid.aim_accuracy && mid.aim_accuracy < high.aim_accuracy,
        "aim_accuracy rises monotonically with skill"
    );
    assert!(
        low.reaction_time_ms > mid.reaction_time_ms && mid.reaction_time_ms > high.reaction_time_ms,
        "reaction_time_ms decreases monotonically with skill"
    );
    assert_eq!(
        high.reaction_time_ms, 0,
        "Nightmare skill 5 has zero reaction delay"
    );
    assert!(
        low.fire_throttle < mid.fire_throttle && mid.fire_throttle < high.fire_throttle,
        "fire_throttle rises monotonically with skill"
    );
    assert!(
        low.strafe_tendency < mid.strafe_tendency && mid.strafe_tendency < high.strafe_tendency,
        "strafe_tendency rises monotonically with skill"
    );
    assert!(
        low.jumper < mid.jumper && mid.jumper < high.jumper,
        "jumper tendency rises monotonically with skill"
    );

    let aggressive = BotSkillProfile::for_skill_and_style(3.0, BotCombatStyle::Aggressive);
    let defensive = BotSkillProfile::for_skill_and_style(3.0, BotCombatStyle::Defensive);
    assert!(
        aggressive.aggression > mid.aggression && mid.aggression > defensive.aggression,
        "combat style shifts aggression monotonically"
    );
}

#[test]
fn bot_choose_best_weapon_avoids_close_splash_prefers_long_hitscan_and_handles_ammo_fallback() {
    let profile = BotSkillProfile::for_skill(4.0);
    let ammo = full_ammo();

    // Close range (80u): avoids Rocket/Grenade/BFG self-splash in favor of Shotgun.
    let close_shotgun_mask = weapon_mask_bit(WP_GAUNTLET)
        | weapon_mask_bit(WP_SHOTGUN)
        | weapon_mask_bit(WP_ROCKET_LAUNCHER)
        | weapon_mask_bit(WP_GRENADE_LAUNCHER)
        | weapon_mask_bit(WP_BFG);
    assert_eq!(
        bot_choose_best_weapon(close_shotgun_mask, &ammo, 80.0, &profile),
        WP_SHOTGUN,
        "close range should avoid self-splash explosives and pick Shotgun"
    );

    // Close range (80u) with Lightning Gun available: avoids Rocket/BFG and picks LG.
    let close_lightning_mask = weapon_mask_bit(WP_GAUNTLET)
        | weapon_mask_bit(WP_ROCKET_LAUNCHER)
        | weapon_mask_bit(WP_LIGHTNING)
        | weapon_mask_bit(WP_BFG);
    assert_eq!(
        bot_choose_best_weapon(close_lightning_mask, &ammo, 80.0, &profile),
        WP_LIGHTNING,
        "close range should avoid self-splash explosives and pick Lightning Gun"
    );

    // Mid range (350u): Rocket Launcher dominates standard Q3 combat.
    let mid_mask = weapon_mask_bit(WP_GAUNTLET)
        | weapon_mask_bit(WP_MACHINEGUN)
        | weapon_mask_bit(WP_SHOTGUN)
        | weapon_mask_bit(WP_ROCKET_LAUNCHER)
        | weapon_mask_bit(WP_LIGHTNING);
    assert_eq!(
        bot_choose_best_weapon(mid_mask, &ammo, 350.0, &profile),
        WP_ROCKET_LAUNCHER,
        "mid range should select Rocket Launcher"
    );

    // Long range (1200u): Railgun beats LG (out of 768u range), Shotgun, and slow Rocket.
    let long_rail_mask = mid_mask | weapon_mask_bit(WP_RAILGUN) | weapon_mask_bit(WP_PLASMAGUN);
    assert_eq!(
        bot_choose_best_weapon(long_rail_mask, &ammo, 1200.0, &profile),
        WP_RAILGUN,
        "long range should prefer Railgun"
    );

    // Long range (1200u) without Railgun: Machinegun beats out-of-range LG, SG, and slow RL.
    assert_eq!(
        bot_choose_best_weapon(mid_mask, &ammo, 1200.0, &profile),
        WP_MACHINEGUN,
        "long range without Railgun should prefer hitscan Machinegun"
    );

    // Out of rockets: falls back to next owned weapon with ammo (Machinegun).
    let mut partial_ammo = [0_i32; 16];
    partial_ammo[WP_GAUNTLET] = -1;
    partial_ammo[WP_MACHINEGUN] = 40;
    assert_eq!(
        bot_choose_best_weapon(mid_mask, &partial_ammo, 350.0, &profile),
        WP_MACHINEGUN,
        "out-of-ammo Rocket Launcher should fall back to owned Machinegun"
    );

    // All ammo depleted: falls back to Gauntlet.
    let empty_ammo = [0_i32; 16];
    assert_eq!(
        bot_choose_best_weapon(mid_mask, &empty_ammo, 350.0, &profile),
        WP_GAUNTLET,
        "completely empty ammo should fall back to Gauntlet"
    );

    // No owned weapons at all returns WP_NONE.
    assert_eq!(
        bot_choose_best_weapon(0, &ammo, 350.0, &profile),
        WP_NONE,
        "empty weapon mask returns WP_NONE"
    );

    // Custom character weapon weights (Xaero-style Railgun specialist) override mid-range RL.
    let mut xaero = BotSkillProfile::for_skill(5.0);
    xaero.weapon_weights[WP_RAILGUN] = 270.0;
    assert_eq!(
        bot_choose_best_weapon(long_rail_mask, &ammo, 350.0, &xaero),
        WP_RAILGUN,
        "character weapon weights should bias selection toward favorite weapon"
    );
}

#[test]
fn bot_aim_at_enemy_leads_rocket_plasma_bfg_vs_hitscan_railgun() {
    let nightmare = BotSkillProfile::for_skill(5.0);
    let eye = [0.0_f32, 0.0, 26.0];
    // Elevated slightly above eye+16 to isolate pure lateral intercept from feet-splash bias.
    let enemy_origin = [900.0_f32, 0.0, 60.0];
    let enemy_vel = [0.0_f32, 300.0, 0.0];
    let mut seed = 12345;

    let rail_angles = bot_aim_at_enemy(
        eye,
        enemy_origin,
        enemy_vel,
        WP_RAILGUN,
        &nightmare,
        &mut seed,
    );
    let rocket_angles = bot_aim_at_enemy(
        eye,
        enemy_origin,
        enemy_vel,
        WP_ROCKET_LAUNCHER,
        &nightmare,
        &mut seed,
    );
    let plasma_angles = bot_aim_at_enemy(
        eye,
        enemy_origin,
        enemy_vel,
        WP_PLASMAGUN,
        &nightmare,
        &mut seed,
    );
    let bfg_angles = bot_aim_at_enemy(eye, enemy_origin, enemy_vel, WP_BFG, &nightmare, &mut seed);

    assert_approx(
        rail_angles[1],
        0.0,
        1e-3,
        "hitscan Railgun should have zero lead yaw",
    );
    assert!(
        rocket_angles[1] > plasma_angles[1] && plasma_angles[1] > 1.0,
        "lead yaw ordering failed: rocket={}, plasma={}, rail={}",
        rocket_angles[1],
        plasma_angles[1],
        rail_angles[1]
    );
    assert_approx(
        plasma_angles[1],
        bfg_angles[1],
        1e-3,
        "Plasma and BFG share 2000 u/s projectile lead",
    );

    for (label, angles, speed) in [
        ("rocket 900 u/s intercept", rocket_angles, 900.0_f32),
        ("plasma 2000 u/s intercept", plasma_angles, 2000.0_f32),
    ] {
        let (fwd, _, _) = angle_vectors(&angles);
        let t = (enemy_origin[0] - eye[0]) / (fwd[0] * speed);
        let proj_pos = vector_ma(&eye, speed * t, &fwd);
        let enemy_pos = vector_ma(&enemy_origin, t, &enemy_vel);
        let miss = vector_length(&vector_subtract(&proj_pos, &enemy_pos));
        assert!(
            miss < 1.0,
            "{label}: expected intercept miss < 1.0u, got {miss}u (t={t}s)"
        );
    }
}

#[test]
fn bot_aim_at_enemy_grenade_gravity_arc_rocket_feet_splash_and_skill_spread() {
    let nightmare = BotSkillProfile::for_skill(5.0);
    let eye = [0.0_f32, 0.0, 26.0];
    let mut seed = 54321;

    // Grenade Launcher (700 u/s, gravity 800) aims upward (negative pitch) to counter drop.
    let grenade_angles = bot_aim_at_enemy(
        eye,
        [450.0, 0.0, 26.0],
        [0.0; 3],
        WP_GRENADE_LAUNCHER,
        &nightmare,
        &mut seed,
    );
    assert!(
        grenade_angles[0] < -5.0,
        "Grenade Launcher should arc upward to counter gravity, got {}",
        grenade_angles[0]
    );

    // Skilled Rocket Launcher aims lower (more positive pitch) at enemy feet on level ground.
    let level_target = [350.0_f32, 0.0, 26.0];
    let rail_level = bot_aim_at_enemy(
        eye,
        level_target,
        [0.0; 3],
        WP_RAILGUN,
        &nightmare,
        &mut seed,
    );
    let rocket_level = bot_aim_at_enemy(
        eye,
        level_target,
        [0.0; 3],
        WP_ROCKET_LAUNCHER,
        &nightmare,
        &mut seed,
    );
    assert!(
        rocket_level[0] > rail_level[0] + 2.0,
        "skilled Rocket Launcher should aim downward at enemy feet: rocket={}, rail={}",
        rocket_level[0],
        rail_level[0]
    );

    // Low aim_skill (<= 0.4) does not lead moving targets even with perfect accuracy.
    let mut no_lead = BotSkillProfile::for_skill(1.0);
    no_lead.aim_accuracy = 1.0;
    let unled_rocket = bot_aim_at_enemy(
        eye,
        [900.0, 0.0, 60.0],
        [0.0, 300.0, 0.0],
        WP_ROCKET_LAUNCHER,
        &no_lead,
        &mut seed,
    );
    assert_approx(
        unled_rocket[1],
        0.0,
        1e-3,
        "low aim_skill <= 0.4 should not lead moving projectiles",
    );

    // Higher skill produces strictly tighter aim spread across 64 deterministic trials.
    let measure_spread = |prof: &BotSkillProfile| -> f32 {
        let mut s = 987_654;
        let mut sum_sq = 0.0_f32;
        for _ in 0..64 {
            let a = bot_aim_at_enemy(eye, [400.0, 0.0, 26.0], [0.0; 3], WP_RAILGUN, prof, &mut s);
            sum_sq += a[0] * a[0] + a[1] * a[1];
        }
        (sum_sq / 64.0).sqrt()
    };

    let spread_1 = measure_spread(&BotSkillProfile::for_skill(1.0));
    let spread_3 = measure_spread(&BotSkillProfile::for_skill(3.0));
    let spread_5 = measure_spread(&BotSkillProfile::for_skill(5.0));
    assert!(
        spread_5 < 1e-3,
        "skill 5 should have zero aim jitter, got RMS {spread_5}"
    );
    assert!(
        spread_1 > spread_3 && spread_3 > spread_5,
        "higher skill must tighten aim spread: s1={spread_1}, s3={spread_3}, s5={spread_5}"
    );
}

#[test]
fn bot_wants_to_retreat_reflects_health_armor_distance_and_combat_style() {
    let balanced = BotSkillProfile::for_skill(3.0);
    let aggressive = BotSkillProfile::for_skill_and_style(4.0, BotCombatStyle::Aggressive);
    let defensive = BotSkillProfile::for_skill_and_style(3.0, BotCombatStyle::Defensive);

    assert!(
        !bot_wants_to_retreat(100, 50, 300.0, &balanced),
        "healthy armored bot should not retreat"
    );
    assert!(
        bot_wants_to_retreat(20, 100, 500.0, &aggressive),
        "critically wounded bot should retreat even with armor and aggressive style"
    );
    assert!(
        bot_wants_to_retreat(55, 0, 300.0, &balanced),
        "low health without armor should retreat"
    );
    assert!(
        !bot_wants_to_retreat(55, 60, 300.0, &balanced),
        "adequate armor should allow moderate-health bot to stay in combat"
    );
    assert!(
        bot_wants_to_retreat(65, 0, 300.0, &defensive),
        "defensive bot retreats earlier when unarmored"
    );
    assert!(
        !bot_wants_to_retreat(55, 0, 300.0, &aggressive),
        "aggressive bot stays in fight at health where defensive bot retreats"
    );
    assert!(
        bot_wants_to_retreat(68, 0, 150.0, &balanced),
        "close threat raises retreat urgency when unarmored"
    );
    assert!(
        !bot_wants_to_retreat(68, 0, 1100.0, &balanced),
        "distant threat allows unarmored bot to hold ground at borderline health"
    );
}

#[test]
fn bot_change_view_angles_interpolates_smoothly_across_180_wrap() {
    let step1 = bot_change_view_angles([0.0, 170.0, 0.0], [0.0, -170.0, 0.0], 15.0);
    assert_approx(step1[1], -175.0, 1e-4, "wrap +170 toward -170 by 15 deg");

    let step2 = bot_change_view_angles(step1, [0.0, -170.0, 0.0], 15.0);
    assert_approx(step2[1], -170.0, 1e-4, "second step completes turn to -170");

    let rev = bot_change_view_angles([0.0, -175.0, 0.0], [0.0, 175.0, 0.0], 20.0);
    assert_approx(rev[1], 175.0, 1e-4, "reverse wrap -175 to +175");

    let pitch = bot_change_view_angles([10.0, 0.0, 0.0], [-40.0, 0.0, 0.0], 12.0);
    assert_approx(pitch[0], -2.0, 1e-4, "pitch steps smoothly toward -40");
    let pitch_clamp = bot_change_view_angles([85.0, 0.0, 0.0], [120.0, 0.0, 0.0], 50.0);
    assert!(
        (-90.0..=90.0).contains(&pitch_clamp[0]),
        "pitch remains within [-90, 90], got {}",
        pitch_clamp[0]
    );
}

#[test]
fn bot_find_best_enemy_applies_fov_distance_and_current_enemy_hysteresis() {
    let eye = [0.0_f32, 0.0, 26.0];
    let forward = [1.0_f32, 0.0, 0.0];

    let front_enemy = BotEnemyObservation {
        entity_num: 1,
        origin: [300.0, 0.0, 26.0],
        visible: true,
        health_estimate: 100,
        distance: 300.0,
        last_seen_ms: 1000,
        ..BotEnemyObservation::default()
    };
    let behind_enemy = BotEnemyObservation {
        entity_num: 2,
        origin: [-300.0, 0.0, 26.0],
        visible: true,
        health_estimate: 100,
        distance: 300.0,
        last_seen_ms: 1000,
        ..BotEnemyObservation::default()
    };
    let hidden_close = BotEnemyObservation {
        entity_num: 3,
        origin: [50.0, 0.0, 26.0],
        visible: false,
        health_estimate: 100,
        distance: 50.0,
        last_seen_ms: 900,
        ..BotEnemyObservation::default()
    };
    let dead_close = BotEnemyObservation {
        entity_num: 4,
        origin: [50.0, 0.0, 26.0],
        visible: true,
        health_estimate: 0,
        distance: 50.0,
        last_seen_ms: 1000,
        ..BotEnemyObservation::default()
    };

    let candidates = [hidden_close, dead_close, behind_enemy, front_enemy];
    assert_eq!(
        bot_find_best_enemy(eye, forward, &candidates, None, None),
        Some(3),
        "should ignore invisible/dead enemies and prefer in-front enemy over behind enemy"
    );

    let current = BotEnemyObservation {
        entity_num: 10,
        origin: [400.0, 0.0, 26.0],
        visible: true,
        health_estimate: 100,
        distance: 400.0,
        ..BotEnemyObservation::default()
    };
    let slightly_closer = BotEnemyObservation {
        entity_num: 11,
        origin: [340.0, 0.0, 26.0],
        visible: true,
        health_estimate: 100,
        distance: 340.0,
        ..BotEnemyObservation::default()
    };
    assert_eq!(
        bot_find_best_enemy(eye, forward, &[current, slightly_closer], Some(10), None),
        Some(0),
        "hysteresis should retain current enemy over slightly closer challenger"
    );

    let point_blank = BotEnemyObservation {
        entity_num: 12,
        origin: [100.0, 0.0, 26.0],
        visible: true,
        health_estimate: 100,
        distance: 100.0,
        ..BotEnemyObservation::default()
    };
    assert_eq!(
        bot_find_best_enemy(eye, forward, &[current, point_blank], Some(10), None),
        Some(1),
        "much closer enemy should override current-enemy hysteresis"
    );
}

#[test]
fn bot_brain_combat_lifecycle_seek_fight_chase_retreat_respawn_intermission() {
    let mut brain = BotBrain::with_seed(BotSkillProfile::for_skill(4.0), 4242);
    let mut perception = combat_perception(1000);

    // 1. SeekLtG toward LTG goal.
    let seek = brain.think(&perception, None);
    assert_eq!(seek.next_node, BotAiNode::SeekLtG, "starts in SeekLtG");
    assert!(
        seek.move_dir[0] > 0.9 && seek.usercmd.forward_move > 0,
        "SeekLtG moves toward +X goal"
    );
    assert!(!seek.fire, "SeekLtG holds fire with no enemies");

    // 2. Spots enemy -> BattleFight (selects weapon, leads, strafes, jumps, fires).
    perception.enemies.push(BotEnemyObservation {
        entity_num: 7,
        origin: [350.0, 0.0, 26.0],
        velocity: [0.0, 200.0, 0.0],
        visible: true,
        health_estimate: 100,
        distance: 350.0,
        last_seen_ms: 1100,
    });

    verify_battle_fight_burst(&mut brain, &mut perception);

    // 3. Enemy breaks LOS -> BattleChase.
    perception.now_ms = 2000;
    perception.enemies[0].visible = false;
    let chase = brain.think(&perception, None);
    assert_eq!(
        chase.next_node,
        BotAiNode::BattleChase,
        "lost LOS enters BattleChase"
    );
    assert!(
        chase.move_dir[0] > 0.9 && !chase.fire,
        "BattleChase pursues last enemy origin without firing"
    );

    // 4. Low health -> BattleRetreat.
    perception.now_ms = 2050;
    perception.health = 20;
    perception.armor = 0;
    perception.ltg_goal = Some(BotGoalTarget {
        origin: [-400.0, 0.0, 0.0],
        item_importance: 90.0,
        is_nearby: false,
    });
    let retreat = brain.think(&perception, None);
    assert_eq!(
        retreat.next_node,
        BotAiNode::BattleRetreat,
        "low health enters BattleRetreat"
    );
    assert!(
        retreat.move_dir[0] < -0.9,
        "BattleRetreat steers toward -X supply goal"
    );

    // 5. Health <= 0 -> Respawn, pulses BUTTON_ATTACK after delay, revives to SeekLtG.
    perception.now_ms = 2100;
    perception.health = 0;
    let dead = brain.think(&perception, None);
    assert_eq!(
        dead.next_node,
        BotAiNode::Respawn,
        "health <= 0 enters Respawn"
    );
    assert_approx(dead.move_speed, 0.0, 1e-5, "dead bot stands still");

    perception.now_ms = 3200;
    let respawn_pulse = brain.think(&perception, None);
    assert_ne!(
        respawn_pulse.usercmd.buttons & BUTTON_ATTACK,
        0,
        "Respawn pulses BUTTON_ATTACK after respawn delay"
    );

    // 6. Intermission.
    perception.now_ms = 3300;
    perception.health = 100;
    perception.in_intermission = true;
    let intermission = brain.think(&perception, None);
    assert_eq!(
        intermission.next_node,
        BotAiNode::Intermission,
        "in_intermission=true enters Intermission"
    );
    assert_eq!(
        intermission.usercmd.buttons, 0,
        "Intermission clears buttons"
    );
}

#[test]
fn bot_brain_nbg_detours_stand_and_observer_nodes() {
    let mut brain = BotBrain::with_seed(BotSkillProfile::for_skill(4.0), 99);
    let mut perception = combat_perception(1000);

    // SeekLtG -> SeekNbG -> SeekLtG.
    perception.nbg_goal = Some(BotGoalTarget {
        origin: [0.0, 120.0, 0.0],
        item_importance: 80.0,
        is_nearby: true,
    });
    let seek_nbg = brain.think(&perception, None);
    assert_eq!(
        seek_nbg.next_node,
        BotAiNode::SeekNbG,
        "nearby item enters SeekNbG"
    );
    assert!(seek_nbg.move_dir[1] > 0.9, "SeekNbG moves toward +Y item");

    perception.now_ms = 1050;
    perception.nbg_goal = None;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::SeekLtG,
        "cleared NBG returns to SeekLtG"
    );

    // Low-health bot spotting enemy with nearby supply item enters BattleNbG via BattleRetreat.
    perception.now_ms = 1100;
    perception.health = 25;
    perception.armor = 0;
    perception.enemies.push(BotEnemyObservation {
        entity_num: 4,
        origin: [350.0, 0.0, 26.0],
        visible: true,
        health_estimate: 100,
        distance: 350.0,
        last_seen_ms: 1100,
        ..BotEnemyObservation::default()
    });
    perception.nbg_goal = Some(BotGoalTarget {
        origin: [0.0, -100.0, 0.0],
        item_importance: 100.0,
        is_nearby: true,
    });
    let battle_nbg = brain.think(&perception, None);
    assert_eq!(
        battle_nbg.next_node,
        BotAiNode::BattleNbG,
        "retreating bot with nearby item enters BattleNbG"
    );
    assert!(
        battle_nbg.move_dir[1] < -0.9,
        "BattleNbG moves toward nearby health at -Y"
    );

    // Intermission -> Stand -> SeekLtG.
    perception.now_ms = 1200;
    perception.enemies.clear();
    perception.nbg_goal = None;
    perception.health = 100;
    perception.in_intermission = true;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::Intermission,
        "enters Intermission"
    );

    perception.now_ms = 1300;
    perception.in_intermission = false;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::Stand,
        "leaving Intermission transitions to Stand"
    );

    perception.now_ms = 1900;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::SeekLtG,
        "Stand transitions to SeekLtG after timeout"
    );

    // Observer enter / leave cycle.
    brain.enter_observer();
    perception.now_ms = 2000;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::Observer,
        "Observer stays idle"
    );
    brain.leave_observer();
    perception.now_ms = 2100;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::SeekLtG,
        "leaving Observer resumes active SeekLtG"
    );
}

#[test]
fn bot_brain_holds_fire_while_turning_and_fires_once_aimed_in_cone() {
    let mut brain = BotBrain::with_seed(BotSkillProfile::for_skill(5.0), 77);
    let mut perception = BotWorldPerception {
        origin: [0.0, 0.0, 0.0],
        viewangles: [0.0, 180.0, 0.0],
        health: 100,
        armor: 50,
        weapon: WP_RAILGUN,
        weapons_mask: weapon_mask_bit(WP_GAUNTLET) | weapon_mask_bit(WP_RAILGUN),
        ammo: full_ammo(),
        now_ms: 1000,
        enemies: vec![BotEnemyObservation {
            entity_num: 3,
            origin: [400.0, 0.0, 26.0],
            visible: true,
            health_estimate: 100,
            distance: 400.0,
            last_seen_ms: 1000,
            ..BotEnemyObservation::default()
        }],
        ..BotWorldPerception::default()
    };

    let first = brain.think(&perception, None);
    assert_eq!(
        first.next_node,
        BotAiNode::BattleFight,
        "enters BattleFight"
    );
    assert!(
        !first.fire,
        "bot facing away from target must hold fire until crosshair enters cone"
    );

    let mut prev = first;
    let mut eventually_fired = false;
    for tick in 1..12 {
        perception.viewangles = [
            short_to_angle_180(prev.usercmd.angles[0]),
            short_to_angle_180(prev.usercmd.angles[1]),
            0.0,
        ];
        perception.now_ms = 1000 + tick * 50;
        let out = brain.think(&perception, None);
        prev = out;
        if out.fire {
            eventually_fired = true;
            break;
        }
    }
    assert!(
        eventually_fired,
        "bot should open fire once smooth view interpolation enters weapon cone"
    );
}

#[test]
fn bot_brain_chase_timeout_and_retreat_recovery_transitions() {
    let mut brain = BotBrain::with_seed(BotSkillProfile::for_skill(4.0), 101);
    let mut perception = combat_perception(1000);
    perception.enemies.push(BotEnemyObservation {
        entity_num: 9,
        origin: [350.0, 0.0, 26.0],
        visible: true,
        health_estimate: 100,
        distance: 350.0,
        last_seen_ms: 1000,
        ..BotEnemyObservation::default()
    });
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::BattleFight,
        "engages visible enemy"
    );

    // Lose sight -> BattleChase, then exceed 10s chase timeout -> returns to SeekLtG.
    perception.now_ms = 1100;
    perception.enemies[0].visible = false;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::BattleChase,
        "enters BattleChase"
    );
    perception.now_ms = 11_200;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::SeekLtG,
        "chase timeout returns bot to SeekLtG"
    );

    // Re-acquire with low health -> BattleRetreat, then heal -> re-engages BattleFight.
    perception.now_ms = 12_000;
    perception.health = 25;
    perception.armor = 0;
    perception.enemies[0].visible = true;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::BattleRetreat,
        "wounded bot retreats on sighting enemy"
    );
    perception.now_ms = 12_100;
    perception.health = 100;
    perception.armor = 75;
    assert_eq!(
        brain.think(&perception, None).next_node,
        BotAiNode::BattleFight,
        "recovered bot transitions BattleRetreat -> BattleFight"
    );
}

#[test]
fn asset_q3dm1_bsp_los_rejects_occluded_enemies_and_locks_visible_room_enemy() {
    let Some(cm) = load_q3dm1_clipmap() else {
        return;
    };

    let entities = spawn_map_entities(&cm.entity_string);
    let spawns: Vec<_> = entities
        .iter()
        .filter(|e| e.classname == "info_player_deathmatch")
        .collect();
    if spawns.len() < 2 {
        return;
    }

    let Some((viewer_spawn, occluded_spawn)) = find_occluded_spawn_pair(&cm, &spawns) else {
        panic!("expected at least one wall-occluded spawn pair in maps/q3dm1.bsp");
    };

    let eye = [
        viewer_spawn.origin[0],
        viewer_spawn.origin[1],
        viewer_spawn.origin[2] + DEFAULT_VIEWHEIGHT,
    ];
    let (fwd, _, _) = angle_vectors(&viewer_spawn.angles);
    let (visible_pos, safe_dist) = find_same_room_visible_point(&cm, eye, fwd);

    let occluded_enemy = BotEnemyObservation {
        entity_num: 10,
        origin: occluded_spawn.origin,
        visible: true,
        health_estimate: 100,
        distance: vector_length(&vector_subtract(&occluded_spawn.origin, &eye)),
        last_seen_ms: 1000,
        ..BotEnemyObservation::default()
    };
    let visible_enemy = BotEnemyObservation {
        entity_num: 20,
        origin: visible_pos,
        visible: true,
        health_estimate: 100,
        distance: safe_dist,
        last_seen_ms: 1000,
        ..BotEnemyObservation::default()
    };

    assert_eq!(
        bot_find_best_enemy(eye, fwd, &[occluded_enemy], None, Some(&cm)),
        None,
        "bot_find_best_enemy must reject enemy occluded behind solid q3dm1.bsp walls"
    );
    assert_eq!(
        bot_find_best_enemy(
            eye,
            fwd,
            &[occluded_enemy, visible_enemy],
            Some(10),
            Some(&cm),
        ),
        Some(1),
        "bot_find_best_enemy must skip occluded current_enemy and lock onto visible room enemy"
    );

    let mut brain = BotBrain::with_seed(BotSkillProfile::for_skill(5.0), 31415);
    let mut perception = BotWorldPerception {
        origin: viewer_spawn.origin,
        velocity: [0.0; 3],
        viewangles: viewer_spawn.angles,
        health: 100,
        armor: 50,
        weapon: WP_SHOTGUN,
        weapons_mask: weapon_mask_bit(WP_GAUNTLET)
            | weapon_mask_bit(WP_SHOTGUN)
            | weapon_mask_bit(WP_ROCKET_LAUNCHER),
        ammo: full_ammo(),
        now_ms: 1000,
        enemies: vec![occluded_enemy],
        ltg_goal: Some(BotGoalTarget {
            origin: visible_pos,
            item_importance: 40.0,
            is_nearby: false,
        }),
        nbg_goal: None,
        in_intermission: false,
    };

    let occluded_decision = brain.think(&perception, Some(&cm));
    assert_eq!(
        occluded_decision.next_node,
        BotAiNode::SeekLtG,
        "BotBrain must remain in SeekLtG when only enemy is behind a solid BSP wall"
    );
    assert!(
        !occluded_decision.fire,
        "BotBrain must not fire at wall-occluded enemy"
    );

    perception.now_ms = 1050;
    perception.enemies.push(visible_enemy);
    let visible_decision = brain.think(&perception, Some(&cm));
    assert_eq!(
        visible_decision.next_node,
        BotAiNode::BattleFight,
        "BotBrain must enter BattleFight upon spotting visible same-room enemy in q3dm1.bsp"
    );
    assert_eq!(
        brain.current_enemy(),
        Some(20),
        "BotBrain must lock onto visible enemy entity 20"
    );
}
