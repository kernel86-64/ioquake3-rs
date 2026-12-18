//! Integration tests for Quake III: Team Arena (`MISSIONPACK`) runes, game modes,
//! weapons, and holdables in [`ioq3_game::missionpack`].

use ioq3_game::bg_public::{
    MOD_ROCKET, PW_INVULNERABILITY, PW_NONE, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH,
    WP_MACHINEGUN, WP_ROCKET_LAUNCHER,
};
use ioq3_game::g_team::{CTF_CAPTURE_BONUS, Team};
use ioq3_game::missionpack::{
    AMMOREGEN_FIRE_RATE_SCALE, AmmoRegenPolicy, AmmoRegenTimers, ArmorPickupPolicy,
    CHAINGUN_DAMAGE, CHAINGUN_FIRE_INTERVAL_MS, CombatantLife, CombatantSnapshot,
    DOUBLER_DAMAGE_SCALE, FireAim, FlagPickupSource, GT_1FCTF, GT_HARVESTER, GT_OBELISK,
    GUARD_MAX_ARMOR, GUARD_MAX_HEALTH, HARVESTER_SPAWN_Z_OFFSET, HI_INVULNERABILITY, HI_KAMIKAZE,
    HI_PORTAL, HarvesterEvent, HarvesterMatch, INVUL_RADIUS, INVULN_DURATION_MS, InvulnShield,
    KAMIKAZE_INNER_DAMAGE, KAMIKAZE_OUTER_DAMAGE, KAMIKAZE_SELF_DAMAGE, KamikazeZone, MAX_SKULLS,
    MOD_CHAINGUN, MOD_JUICED, MOD_KAMIKAZE, MOD_NAIL, MOD_PROXIMITY_MINE, NAILGUN_BASE_SPEED,
    NAILGUN_DAMAGE, NAILGUN_SPEED_VARIANCE, NUM_NAILSHOTS, OBELISK_DEFAULT_HEALTH,
    OBELISK_REGEN_COOLDOWN_MS, OBELISK_REGEN_RATE, OBELISK_RESPAWN_DELAY_MS,
    ONE_FLAG_RETURN_TIME_MS, OneFlagEvent, OneFlagMatch, OneFlagState, OverloadDamageOutcome,
    OverloadMatch, OverloadTickEvent, PROX_MINE_ARM_TIME_MS, PROX_MINE_MAX_LIFETIME_MS,
    PROX_MINE_SPLASH_DAMAGE, PROX_MINE_TRIGGER_FUSE_MS, PW_AMMOREGEN, PW_DOUBLER, PW_GUARD,
    PW_SCOUT, PassiveHealthRegen, ProxDetonationReason, ProxMine, ProxMineEvent, ProxMineState,
    SCOUT_FIRE_RATE_SCALE, SCOUT_SPEED_SCALE, ShieldDamageOutcome, ShieldMobility, TeamRune,
    WP_CHAINGUN, WP_MISSIONPACK_NUM_WEAPONS, WP_NAILGUN, WP_PROX_LAUNCHER, apply_rune_modifiers,
    apply_rune_pickup, fire_chaingun, fire_nailgun, step_guard_health_regen, step_prox_mines,
    trigger_kamikaze,
};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{dot_product, vector_length};

fn alive_at_x(id: i32, team: Team, x: f32) -> CombatantSnapshot {
    CombatantSnapshot {
        id,
        team,
        origin: [x, 0.0, 0.0],
        life: CombatantLife::Alive,
    }
}

fn forward_aim() -> FireAim {
    FireAim::new(
        [0.0, 0.0, 26.0],
        [1.0, 0.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
    )
}

#[test]
fn missionpack_constants_match_team_arena_values() {
    assert_eq!(WP_NAILGUN, 11, "WP_NAILGUN must equal 11");
    assert_eq!(WP_PROX_LAUNCHER, 12, "WP_PROX_LAUNCHER must equal 12");
    assert_eq!(WP_CHAINGUN, 13, "WP_CHAINGUN must equal 13");
    assert_eq!(PW_SCOUT, 10, "PW_SCOUT must equal 10");
    assert_eq!(PW_GUARD, 11, "PW_GUARD must equal 11");
    assert_eq!(PW_DOUBLER, 12, "PW_DOUBLER must equal 12");
    assert_eq!(PW_AMMOREGEN, 13, "PW_AMMOREGEN must equal 13");
    assert_eq!(HI_KAMIKAZE, 3, "HI_KAMIKAZE must equal 3");
    assert_eq!(HI_PORTAL, 4, "HI_PORTAL must equal 4");
    assert_eq!(HI_INVULNERABILITY, 5, "HI_INVULNERABILITY must equal 5");
    assert_eq!(GT_1FCTF, 5, "GT_1FCTF must equal 5");
    assert_eq!(GT_OBELISK, 6, "GT_OBELISK must equal 6");
    assert_eq!(GT_HARVESTER, 7, "GT_HARVESTER must equal 7");
    assert_eq!(MAX_SKULLS, 10, "MAX_SKULLS must equal 10");

    let rune_pairs = [
        (TeamRune::None, PW_NONE),
        (TeamRune::Scout, PW_SCOUT),
        (TeamRune::Guard, PW_GUARD),
        (TeamRune::Doubler, PW_DOUBLER),
        (TeamRune::AmmoRegen, PW_AMMOREGEN),
    ];
    for (rune, tag) in rune_pairs {
        assert_eq!(
            rune.powerup_tag(),
            tag,
            "powerup_tag must match PW_* constant for {rune:?}"
        );
        assert_eq!(
            TeamRune::from_powerup_tag(tag),
            rune,
            "from_powerup_tag must round-trip {rune:?}"
        );
    }
}

#[test]
fn scout_rune_scales_speed_and_fire_rate_and_disables_armor() {
    let mods = apply_rune_modifiers(TeamRune::Scout, 100);
    assert!(
        (mods.speed_scale - SCOUT_SPEED_SCALE).abs() < f32::EPSILON,
        "Scout speed_scale must be 1.5"
    );
    assert!(
        (mods.fire_rate_scale - SCOUT_FIRE_RATE_SCALE).abs() < f32::EPSILON,
        "Scout fire_rate_scale must be 1.5"
    );
    assert!(
        (mods.scaled_speed(320.0) - 480.0).abs() < 1e-4,
        "Scout must scale 320 u/s base speed to 480 u/s"
    );
    assert_eq!(
        mods.scaled_fire_interval_ms(900),
        600,
        "Scout must shorten a 900 ms weapon interval to 600 ms"
    );
    assert_eq!(
        mods.armor_pickup,
        ArmorPickupPolicy::Disabled,
        "Scout must disable armor pickups"
    );
    assert!(
        !mods.can_pickup_armor(0),
        "Scout must reject armor pickup even at 0 armor"
    );

    let mut ps = PlayerState::default();
    ps.stats[STAT_ARMOR] = 100;
    let _ = apply_rune_pickup(&mut ps, TeamRune::Scout, 100);
    assert_eq!(
        ps.stats[STAT_ARMOR], 0,
        "picking up Scout must strip existing armor"
    );
}

#[test]
fn guard_rune_caps_health_and_armor_at_200_and_regens_passively() {
    let mods = apply_rune_modifiers(TeamRune::Guard, 100);
    assert_eq!(
        mods.max_health, GUARD_MAX_HEALTH,
        "Guard must raise max health to 200"
    );
    assert_eq!(
        mods.max_armor, GUARD_MAX_ARMOR,
        "Guard must cap armor at 200"
    );
    assert!(
        matches!(mods.passive_health_regen, PassiveHealthRegen::Guard { .. }),
        "Guard must enable passive health regeneration"
    );
    assert!(
        mods.can_pickup_armor(150),
        "Guard must permit armor pickup below 200"
    );
    assert!(
        !mods.can_pickup_armor(200),
        "Guard must stop armor pickup at 200"
    );

    let mut ps = PlayerState::default();
    ps.stats[STAT_HEALTH] = 50;
    ps.stats[STAT_ARMOR] = 25;
    let _ = apply_rune_pickup(&mut ps, TeamRune::Guard, 100);
    assert_eq!(
        ps.stats[STAT_MAX_HEALTH], 200,
        "Guard pickup must set STAT_MAX_HEALTH to 200"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 200,
        "Guard pickup must refill STAT_HEALTH to 200"
    );
    assert_eq!(
        ps.stats[STAT_ARMOR], 200,
        "Guard pickup must refill STAT_ARMOR to 200"
    );

    // Passive regeneration: +15/s below 100 (soft-capped at 110), then +5/s up to 200.
    let mut health = 80;
    let mut residual_ms = 0;
    let gain1 = step_guard_health_regen(&mut health, &mut residual_ms, 1_000, 200);
    assert_eq!(gain1, 15, "Guard should heal +15 HP/s when below 100 HP");
    assert_eq!(health, 95, "health should rise from 80 to 95");

    let gain2 = step_guard_health_regen(&mut health, &mut residual_ms, 1_000, 200);
    assert_eq!(
        gain2, 15,
        "Guard should heal +15 from 95 to soft cap 110 in one tick"
    );
    assert_eq!(health, 110, "health should reach 110");

    let gain3 = step_guard_health_regen(&mut health, &mut residual_ms, 2_000, 200);
    assert_eq!(
        gain3, 10,
        "Guard should heal +5 HP/s above 100 HP (10 HP over 2 seconds)"
    );
    assert_eq!(health, 120, "health should reach 120");

    let _ = step_guard_health_regen(&mut health, &mut residual_ms, 30_000, 200);
    assert_eq!(
        health, 200,
        "Guard passive regeneration must stop at 200 max health"
    );

    let mut dead_health = 0;
    let mut dead_residual = 0;
    let dead_gain = step_guard_health_regen(&mut dead_health, &mut dead_residual, 5_000, 200);
    assert_eq!(dead_gain, 0, "dead players must not regenerate health");
}

#[test]
fn doubler_rune_doubles_damage_output() {
    let mods = apply_rune_modifiers(TeamRune::Doubler, 100);
    assert!(
        (mods.damage_scale - DOUBLER_DAMAGE_SCALE).abs() < f32::EPSILON,
        "Doubler damage_scale must be 2.0"
    );
    assert_eq!(
        mods.scaled_damage(100),
        200,
        "Doubler must scale 100 damage to 200"
    );
    assert!(
        (mods.speed_scale - 1.0).abs() < f32::EPSILON,
        "Doubler must not alter movement speed"
    );
    assert!(
        (mods.fire_rate_scale - 1.0).abs() < f32::EPSILON,
        "Doubler must not alter fire rate"
    );
}

#[test]
fn ammoregen_rune_boosts_fire_rate_and_regenerates_weapon_ammo() {
    let mods = apply_rune_modifiers(TeamRune::AmmoRegen, 100);
    assert!(
        (mods.fire_rate_scale - AMMOREGEN_FIRE_RATE_SCALE).abs() < f32::EPSILON,
        "AmmoRegen fire_rate_scale must be 1.33"
    );
    assert_eq!(
        mods.ammo_regen,
        AmmoRegenPolicy::Enabled,
        "AmmoRegen must enable periodic ammo regeneration"
    );
    assert_eq!(
        mods.scaled_fire_interval_ms(1_000),
        751,
        "AmmoRegen must shorten 1000 ms interval by 1.33x to 751 ms"
    );

    let mut timers = AmmoRegenTimers::new();
    let mut ammo = [0_i32; WP_MISSIONPACK_NUM_WEAPONS];
    ammo[WP_MACHINEGUN] = 48;

    // 1000 ms ticks Machinegun (+4 capped at 50) and Chaingun (+5 -> 5).
    let updated_1s = timers.step(&mut ammo, 1_000);
    assert_eq!(
        updated_1s, 2,
        "at 1000 ms Machinegun and Chaingun slots should regenerate"
    );
    assert_eq!(
        ammo[WP_MACHINEGUN], 50,
        "Machinegun ammo must cap at 50 under AmmoRegen"
    );
    assert_eq!(
        ammo[WP_CHAINGUN], 5,
        "Chaingun ammo must regenerate +5 after 1000 ms"
    );
    assert_eq!(
        ammo[WP_NAILGUN], 0,
        "Nailgun requires 1250 ms before first regen tick"
    );

    // Another 1000 ms (total 2000 ms): Nailgun (1250), Rocket (1750), Prox (2000), Chaingun (2000) all gain ammo.
    let _ = timers.step(&mut ammo, 1_000);
    assert_eq!(
        ammo[WP_NAILGUN], 1,
        "Nailgun must gain +1 after crossing 1250 ms"
    );
    assert_eq!(
        ammo[WP_ROCKET_LAUNCHER], 1,
        "Rocket Launcher must gain +1 after crossing 1750 ms"
    );
    assert_eq!(
        ammo[WP_PROX_LAUNCHER], 1,
        "Prox Launcher must gain +1 after crossing 2000 ms"
    );
    assert_eq!(
        ammo[WP_CHAINGUN], 10,
        "Chaingun must reach 10 after 2000 ms"
    );
}

#[test]
fn one_flag_ctf_pickup_drop_recover_and_enemy_base_capture() {
    let mut m = OneFlagMatch::new([0.0, 0.0, 0.0], [-500.0, 0.0, 0.0], [500.0, 0.0, 0.0]);
    assert_eq!(
        m.state,
        OneFlagState::AtCenter,
        "white flag must start at center"
    );

    // Red player picks up white flag from center.
    let pickup = m.touch_white_flag(1, Team::Red);
    assert_eq!(
        pickup,
        OneFlagEvent::PickedUp {
            carrier_id: 1,
            team: Team::Red,
            source: FlagPickupSource::Center,
        },
        "Red player must pick up white flag from center"
    );

    // Touching own Red base does not score in 1FCTF.
    let own_base = m.touch_enemy_base(1, Team::Red, Team::Red);
    assert_eq!(
        own_base,
        OneFlagEvent::Ignored,
        "carrying white flag into own base must not score"
    );

    // Red carrier drops white flag at mid-field.
    let dropped = m.drop_flag(1, [120.0, 40.0, 0.0], 10_000);
    assert_eq!(
        dropped,
        OneFlagEvent::Dropped {
            carrier_id: 1,
            team: Team::Red,
            origin: [120.0, 40.0, 0.0],
            drop_time_ms: 10_000,
        },
        "drop_flag must transition white flag to Dropped"
    );

    // Blue player recovers the dropped white flag.
    let recover = m.touch_white_flag(2, Team::Blue);
    assert_eq!(
        recover,
        OneFlagEvent::PickedUp {
            carrier_id: 2,
            team: Team::Blue,
            source: FlagPickupSource::Dropped,
        },
        "Blue player must recover dropped white flag"
    );

    // Blue player carries white flag into Red (enemy) base and scores!
    let capture = m.touch_enemy_base(2, Team::Blue, Team::Red);
    assert_eq!(
        capture,
        OneFlagEvent::Captured {
            carrier_id: 2,
            scoring_team: Team::Blue,
            new_team_score: 1,
            player_bonus: CTF_CAPTURE_BONUS,
        },
        "carrying white flag into enemy base must award capture"
    );
    assert_eq!(
        m.team_score(Team::Blue),
        1,
        "Blue team score must increment to 1"
    );
    assert_eq!(
        m.state,
        OneFlagState::AtCenter,
        "white flag must reset to center after capture"
    );
}

#[test]
fn one_flag_ctf_auto_returns_dropped_flag_after_30_seconds() {
    let mut m = OneFlagMatch::new([0.0, 0.0, 0.0], [-500.0, 0.0, 0.0], [500.0, 0.0, 0.0]);
    let _ = m.touch_white_flag(4, Team::Red);
    let _ = m.drop_flag(4, [80.0, -20.0, 16.0], 5_000);

    let before_timeout = m.tick_auto_return(5_000 + ONE_FLAG_RETURN_TIME_MS - 1);
    assert_eq!(
        before_timeout,
        OneFlagEvent::Ignored,
        "dropped white flag must not return before 30s timeout"
    );
    assert!(
        matches!(m.state, OneFlagState::Dropped { .. }),
        "flag must remain Dropped prior to 30s"
    );

    let at_timeout = m.tick_auto_return(5_000 + ONE_FLAG_RETURN_TIME_MS);
    assert_eq!(
        at_timeout,
        OneFlagEvent::AutoReturned {
            from_origin: [80.0, -20.0, 16.0],
        },
        "dropped white flag must auto-return at 30s timeout"
    );
    assert_eq!(
        m.state,
        OneFlagState::AtCenter,
        "flag state must return to AtCenter after auto-return"
    );
}

#[test]
fn overload_obelisk_damage_blocks_friendly_fire_and_regens_after_cooldown() {
    let mut m = OverloadMatch::new([-800.0, 0.0, 0.0], [800.0, 0.0, 0.0]);
    assert_eq!(
        m.red_obelisk.health, OBELISK_DEFAULT_HEALTH,
        "Red obelisk must start at 2500 HP"
    );
    assert_eq!(
        m.red_obelisk.regen_rate, OBELISK_REGEN_RATE,
        "Obelisk regen_rate must default to 15 HP/s"
    );

    // Friendly fire is ignored.
    let friendly = m.damage_obelisk(Team::Red, 1, Team::Red, 200, 1_000);
    assert_eq!(
        friendly,
        OverloadDamageOutcome::Ignored,
        "teammates must not damage their own obelisk"
    );
    assert_eq!(
        m.red_obelisk.health, 2_500,
        "friendly fire must leave obelisk HP untouched"
    );

    // Enemy damages Red obelisk by 500 HP at t = 1000 ms.
    let hit = m.damage_obelisk(Team::Red, 2, Team::Blue, 500, 1_000);
    assert!(
        matches!(
            hit,
            OverloadDamageOutcome::Damaged {
                target_team: Team::Red,
                remaining_health: 2_000,
                attacker_score_bonus: 50,
                ..
            }
        ),
        "enemy hit must reduce Red obelisk to 2000 HP and award pain bonus"
    );

    // Inside 3000 ms cooldown: zero regeneration.
    let during_cd = m.tick(1_000 + OBELISK_REGEN_COOLDOWN_MS - 1);
    assert!(
        during_cd.is_empty(),
        "obelisk must not regenerate before cooldown elapses"
    );
    assert_eq!(
        m.red_obelisk.health, 2_000,
        "obelisk HP must remain 2000 during cooldown"
    );

    // At cooldown expiry: first +15 HP tick.
    let first_regen = m.tick(1_000 + OBELISK_REGEN_COOLDOWN_MS);
    assert_eq!(
        first_regen,
        vec![OverloadTickEvent::Regenerated {
            team: Team::Red,
            healed: 15,
            new_health: 2_015,
        }],
        "obelisk must regenerate 15 HP once cooldown completes"
    );

    // Two seconds later: +30 HP.
    let next_regen = m.tick(1_000 + OBELISK_REGEN_COOLDOWN_MS + 2_000);
    assert_eq!(
        next_regen,
        vec![OverloadTickEvent::Regenerated {
            team: Team::Red,
            healed: 30,
            new_health: 2_045,
        }],
        "obelisk must regenerate 15 HP/s after cooldown"
    );
}

#[test]
fn overload_obelisk_destruction_awards_capture_shockwave_and_respawns() {
    let mut m = OverloadMatch::new([-800.0, 0.0, 0.0], [800.0, 0.0, 0.0]);
    let destroyed = m.damage_obelisk(Team::Blue, 7, Team::Red, 2_500, 5_000);
    match destroyed {
        OverloadDamageOutcome::Destroyed {
            target_team,
            scoring_team,
            attacker_id,
            new_team_score,
            capture_bonus,
            shockwave,
        } => {
            assert_eq!(
                target_team,
                Team::Blue,
                "Blue obelisk must be the destroyed target"
            );
            assert_eq!(
                scoring_team,
                Team::Red,
                "Red team must score on Blue obelisk destruction"
            );
            assert_eq!(attacker_id, 7, "attacker_id must be preserved");
            assert_eq!(new_team_score, 1, "Red team score must increment to 1");
            assert_eq!(
                capture_bonus, CTF_CAPTURE_BONUS,
                "attacker must receive CTF_CAPTURE_BONUS"
            );
            assert_eq!(
                shockwave.origin,
                [800.0, 0.0, 0.0],
                "shockwave must originate at the destroyed obelisk"
            );
            assert!(
                shockwave.radius > 0.0 && shockwave.damage > 0,
                "destruction shockwave must have positive radius and damage"
            );
        }
        other => panic!("expected Destroyed outcome, got {other:?}"),
    }

    assert!(
        m.blue_obelisk.destroyed,
        "Blue obelisk must be marked destroyed"
    );
    assert_eq!(
        m.damage_obelisk(Team::Blue, 7, Team::Red, 100, 6_000),
        OverloadDamageOutcome::AlreadyDestroyed,
        "subsequent attacks on a destroyed obelisk must return AlreadyDestroyed"
    );

    // Before respawn delay: remains destroyed.
    let before_respawn = m.tick(5_000 + OBELISK_RESPAWN_DELAY_MS - 1);
    assert!(
        before_respawn.is_empty(),
        "obelisk must not respawn before respawn delay elapses"
    );
    assert!(
        m.blue_obelisk.destroyed,
        "Blue obelisk must remain destroyed until delay elapses"
    );

    // At respawn delay: respawns with full 2500 HP.
    let respawned = m.tick(5_000 + OBELISK_RESPAWN_DELAY_MS);
    assert_eq!(
        respawned,
        vec![OverloadTickEvent::Respawned {
            team: Team::Blue,
            health: OBELISK_DEFAULT_HEALTH,
        }],
        "Blue obelisk must respawn at full health after respawn delay"
    );
    assert!(
        !m.blue_obelisk.destroyed && m.blue_obelisk.health == OBELISK_DEFAULT_HEALTH,
        "respawned obelisk must be intact with 2500 HP"
    );
}

#[test]
fn harvester_skull_spawn_and_carrying_cap_at_10() {
    let mut m = HarvesterMatch::new([0.0, 0.0, 10.0]);
    let mut ids = Vec::new();
    for i in 0..11 {
        let out = m.on_player_killed(20 + i, Team::Blue, 1_000 + i * 100);
        assert_eq!(
            out.destroyed_carried_skulls, 0,
            "slain player carrying no skulls destroys 0 skulls"
        );
        let Some(skull) = out.spawned_skull else {
            panic!("killing Blue player must spawn a Blue skull");
        };
        assert_eq!(
            skull.team,
            Team::Blue,
            "skull spawned from Blue death must be tagged Team::Blue"
        );
        assert!(
            (skull.origin[2] - (10.0 + HARVESTER_SPAWN_Z_OFFSET)).abs() < 1e-4,
            "skull must spawn at center generator Z + 44"
        );
        ids.push(skull.id);
    }

    // Red player collects 10 Blue skulls up to MAX_SKULLS.
    for (idx, skull_id) in ids.iter().take(MAX_SKULLS).enumerate() {
        let ev = m.touch_skull(1, Team::Red, *skull_id);
        assert_eq!(
            ev,
            HarvesterEvent::SkullCollected {
                skull_id: *skull_id,
                player_id: 1,
                carried_total: idx + 1,
            },
            "Red player must collect enemy skull #{}",
            idx + 1
        );
    }
    assert_eq!(
        m.carried_skulls(1),
        MAX_SKULLS,
        "player must hold MAX_SKULLS (10)"
    );

    // 11th enemy skull hits the carrying cap and remains in the arena.
    let overflow = m.touch_skull(1, Team::Red, ids[10]);
    assert_eq!(
        overflow,
        HarvesterEvent::CarryLimitReached {
            player_id: 1,
            carried_total: MAX_SKULLS,
        },
        "player at MAX_SKULLS must not pick up an 11th skull"
    );
    assert_eq!(
        m.active_skulls().len(),
        1,
        "11th skull must remain on the arena floor when carrier is full"
    );
}

#[test]
fn harvester_scoring_burst_at_enemy_obelisk_and_own_obelisk_ignored() {
    let mut m = HarvesterMatch::new([0.0, 0.0, 0.0]);
    for i in 0..4 {
        let out = m.on_player_killed(10 + i, Team::Blue, 1_000 + i * 50);
        if let Some(skull) = out.spawned_skull {
            let _ = m.touch_skull(1, Team::Red, skull.id);
        }
    }
    assert_eq!(m.carried_skulls(1), 4, "Red player should carry 4 skulls");

    // Touching own Red obelisk does not score.
    assert_eq!(
        m.touch_obelisk(1, Team::Red, Team::Red),
        HarvesterEvent::Ignored,
        "touching own obelisk must not score skulls"
    );
    assert_eq!(
        m.carried_skulls(1),
        4,
        "carried skulls must remain after touching own obelisk"
    );

    // Touching enemy Blue obelisk cashes in all 4 skulls at once.
    let scored = m.touch_obelisk(1, Team::Red, Team::Blue);
    assert_eq!(
        scored,
        HarvesterEvent::SkullsCaptured {
            player_id: 1,
            scoring_team: Team::Red,
            skulls_scored: 4,
            new_team_score: 4,
            player_bonus: 4 * CTF_CAPTURE_BONUS,
        },
        "touching enemy obelisk must score N points for N carried skulls"
    );
    assert_eq!(m.team_score(Team::Red), 4, "Red team score must be 4");
    assert_eq!(
        m.carried_skulls(1),
        0,
        "carried skulls must reset to 0 after scoring"
    );
}

#[test]
fn harvester_death_destroys_carried_skulls_and_friendly_skull_touch_clears() {
    let mut m = HarvesterMatch::new([0.0, 0.0, 0.0]);
    for i in 0..3 {
        let out = m.on_player_killed(30 + i, Team::Blue, 1_000);
        if let Some(skull) = out.spawned_skull {
            let _ = m.touch_skull(5, Team::Red, skull.id);
        }
    }
    assert_eq!(m.carried_skulls(5), 3, "Red carrier should hold 3 skulls");

    // Red carrier is killed: loses all 3 carried skulls and spawns a Red skull at generator.
    let death = m.on_player_killed(5, Team::Red, 2_000);
    assert_eq!(
        death.destroyed_carried_skulls, 3,
        "dying must destroy all 3 carried skulls"
    );
    assert_eq!(
        m.carried_skulls(5),
        0,
        "slain player's carried skull count must be cleared"
    );
    let Some(red_skull) = death.spawned_skull else {
        panic!("dying Red player must spawn a Red skull");
    };
    assert_eq!(
        red_skull.team,
        Team::Red,
        "spawned skull must belong to slain player's team"
    );

    // Friendly Red teammate touches the Red skull to clear/return it.
    let cleared = m.touch_skull(6, Team::Red, red_skull.id);
    assert_eq!(
        cleared,
        HarvesterEvent::FriendlySkullReturned {
            skull_id: red_skull.id,
            player_id: 6,
            team: Team::Red,
        },
        "friendly touch must return/remove the Red skull"
    );
    assert_eq!(
        m.carried_skulls(6),
        0,
        "clearing a friendly skull must not add to carried skulls"
    );
    assert!(
        m.active_skulls().is_empty(),
        "returned skull must be removed from active skulls"
    );

    // Skull expiration after timeout.
    let _ = m.on_player_killed(40, Team::Blue, 5_000);
    assert_eq!(
        m.tick_expired_skulls(34_999),
        0,
        "skull must not expire before timeout"
    );
    assert_eq!(
        m.tick_expired_skulls(35_000),
        1,
        "skull must expire once 30s timeout elapses"
    );
}

#[test]
fn nailgun_fires_15_nails_in_spread_cone_with_20_dmg_and_555_plus_speed() {
    let mut seed = 1_337;
    let nails = fire_nailgun(1, forward_aim(), 1_000, 1.0, &mut seed);
    assert_eq!(
        nails.len(),
        NUM_NAILSHOTS,
        "Nailgun must spawn exactly 15 nails"
    );

    let mut distinct_directions = 0_usize;
    let first_dir = nails[0].direction;

    for nail in &nails {
        assert_eq!(
            nail.damage, NAILGUN_DAMAGE,
            "each nail must deal 20 base damage"
        );
        assert_eq!(nail.method_of_death, MOD_NAIL, "nail must record MOD_NAIL");
        assert!(
            nail.speed >= NAILGUN_BASE_SPEED
                && nail.speed <= NAILGUN_BASE_SPEED + NAILGUN_SPEED_VARIANCE,
            "nail speed {} must be within [555, 2355]",
            nail.speed
        );
        let vel_len = vector_length(&nail.velocity);
        assert!(
            vel_len >= NAILGUN_BASE_SPEED - 1e-3,
            "nail velocity magnitude {vel_len} must be >= 555 u/s"
        );
        // Spread cone remains forward-directed (`dot(dir, forward) > 0.99`).
        assert!(
            dot_product(&nail.direction, &[1.0, 0.0, 0.0]) > 0.99,
            "nail direction must lie inside the forward spread cone"
        );
        if (nail.direction[1] - first_dir[1]).abs() > 1e-5
            || (nail.direction[2] - first_dir[2]).abs() > 1e-5
        {
            distinct_directions += 1;
        }
    }

    assert!(
        distinct_directions >= 10,
        "nails must fan out into a spread cone rather than identical trajectories"
    );

    // Doubler scales each nail to 40 damage.
    let mut doubler_seed = 1_337;
    let doubler_nails = fire_nailgun(1, forward_aim(), 1_000, 2.0, &mut doubler_seed);
    assert_eq!(
        doubler_nails[0].damage, 40,
        "2.0x damage scale must boost nail damage from 20 to 40"
    );
}

#[test]
fn prox_mine_arms_after_3s_and_ignores_owner_and_teammates() {
    let mut mines = vec![ProxMine::new(1, 10, Team::Red, [0.0, 0.0, 0.0], 1_000)];
    let players = [
        CombatantSnapshot {
            id: 10,
            team: Team::Red,
            origin: [10.0, 0.0, 0.0],
            life: CombatantLife::Alive,
        },
        CombatantSnapshot {
            id: 11,
            team: Team::Red,
            origin: [20.0, 0.0, 0.0],
            life: CombatantLife::Alive,
        },
        CombatantSnapshot {
            id: 20,
            team: Team::Blue,
            origin: [50.0, 0.0, 0.0],
            life: CombatantLife::Alive,
        },
    ];

    // Before 3s arm time: mine stays Arming even with enemy at 50u.
    let pre_arm = step_prox_mines(&mut mines, &players, 1_000 + PROX_MINE_ARM_TIME_MS - 1);
    assert!(
        pre_arm.is_empty(),
        "unarmed mine must not arm or trigger before 3000 ms"
    );
    assert_eq!(
        mines[0].state,
        ProxMineState::Arming,
        "mine must remain Arming prior to 3000 ms"
    );

    // Arm with only owner and Red teammate present: arms cleanly, does NOT trigger!
    let friendly_only = &players[..2];
    let armed_ev = step_prox_mines(&mut mines, friendly_only, 1_000 + PROX_MINE_ARM_TIME_MS);
    assert_eq!(
        armed_ev,
        vec![ProxMineEvent::Armed { mine_id: 1 }],
        "mine must arm at 3000 ms and ignore owner & teammates within 100u"
    );
    assert_eq!(
        mines[0].state,
        ProxMineState::Armed,
        "mine must stay Armed when only owner and teammates are near"
    );

    // FFA owner immunity check: owner is immune, non-owner triggers.
    let ffa_mine = ProxMine::new(2, 99, Team::Free, [0.0, 0.0, 0.0], 0);
    assert!(
        ffa_mine.is_immune_to_trigger(99, Team::Free),
        "FFA mine owner must be immune to triggering their own mine"
    );
    assert!(
        !ffa_mine.is_immune_to_trigger(100, Team::Free),
        "other FFA players must trigger the mine"
    );
}

#[test]
fn prox_mine_triggers_on_enemy_approach_and_detonates_with_splash_falloff() {
    let mut mines = vec![ProxMine::new(1, 10, Team::Red, [0.0, 0.0, 0.0], 0)];
    let _ = step_prox_mines(&mut mines, &[], PROX_MINE_ARM_TIME_MS);

    let far_enemy = [CombatantSnapshot {
        id: 20,
        team: Team::Blue,
        origin: [101.0, 0.0, 0.0],
        life: CombatantLife::Alive,
    }];
    let far_events = step_prox_mines(&mut mines, &far_enemy, 4_000);
    assert!(
        far_events.is_empty(),
        "enemy outside 100u trigger radius must not trigger mine"
    );

    // Enemy enters 100u trigger radius at t = 5000 ms.
    let close_enemies = [
        CombatantSnapshot {
            id: 20,
            team: Team::Blue,
            origin: [75.0, 0.0, 0.0],
            life: CombatantLife::Alive,
        },
        CombatantSnapshot {
            id: 21,
            team: Team::Blue,
            origin: [0.0, 0.0, 0.0],
            life: CombatantLife::Alive,
        },
        CombatantSnapshot {
            id: 22,
            team: Team::Blue,
            origin: [160.0, 0.0, 0.0],
            life: CombatantLife::Alive,
        },
    ];
    let triggered = step_prox_mines(&mut mines, &close_enemies, 5_000);
    assert_eq!(
        triggered,
        vec![ProxMineEvent::Triggered {
            mine_id: 1,
            triggered_by: 20,
            detonate_time_ms: 5_000 + PROX_MINE_TRIGGER_FUSE_MS,
        }],
        "enemy within 100u must trigger armed mine with 500 ms fuse"
    );

    // Fuse elapses -> detonates with 100 splash damage over 150u radius.
    let detonated = step_prox_mines(
        &mut mines,
        &close_enemies,
        5_000 + PROX_MINE_TRIGGER_FUSE_MS,
    );
    assert_eq!(detonated.len(), 1, "expected a single Detonated event");
    match &detonated[0] {
        ProxMineEvent::Detonated {
            mine_id,
            reason,
            hits,
            ..
        } => {
            assert_eq!(*mine_id, 1, "detonated mine_id must match");
            assert_eq!(
                *reason,
                ProxDetonationReason::Triggered,
                "detonation reason must be Triggered"
            );
            assert_eq!(
                hits.len(),
                2,
                "only the two enemies within 150u radius should take splash damage"
            );
            assert_eq!(
                hits[0].damage, 50,
                "enemy at 75u (half of 150u radius) must take 50 splash damage"
            );
            assert_eq!(
                hits[1].damage, PROX_MINE_SPLASH_DAMAGE,
                "enemy at 0u must take full 100 splash damage"
            );
            assert_eq!(
                hits[0].method_of_death, MOD_PROXIMITY_MINE,
                "splash hit must record MOD_PROXIMITY_MINE"
            );
        }
        other => panic!("expected Detonated event, got {other:?}"),
    }
    assert!(
        mines.is_empty(),
        "detonated mine must be pruned from active mines vector"
    );
}

#[test]
fn prox_mine_expires_after_3_minutes() {
    let mut mines = vec![ProxMine::new(5, 1, Team::Red, [0.0, 0.0, 0.0], 1_000)];
    let _ = step_prox_mines(&mut mines, &[], 4_000);
    assert_eq!(mines.len(), 1, "armed mine must remain active at 4s");

    let just_before = step_prox_mines(&mut mines, &[], 1_000 + PROX_MINE_MAX_LIFETIME_MS - 1);
    assert!(
        just_before.is_empty(),
        "mine must not expire prior to 3-minute lifetime"
    );

    let expired = step_prox_mines(&mut mines, &[], 1_000 + PROX_MINE_MAX_LIFETIME_MS);
    assert_eq!(expired.len(), 1, "mine must detonate upon 3-minute expiry");
    assert!(
        matches!(
            expired[0],
            ProxMineEvent::Detonated {
                mine_id: 5,
                reason: ProxDetonationReason::Expired,
                ..
            }
        ),
        "expiry detonation must report ProxDetonationReason::Expired"
    );
    assert!(mines.is_empty(), "expired mine must be removed");
}

#[test]
fn chaingun_damage_spread_and_30ms_fire_interval_with_runes() {
    let mut seed = 42;
    let shot_a = fire_chaingun(1, forward_aim(), TeamRune::None, &mut seed);
    let shot_b = fire_chaingun(1, forward_aim(), TeamRune::None, &mut seed);

    assert_eq!(
        shot_a.damage, CHAINGUN_DAMAGE,
        "base Chaingun damage must be 7"
    );
    assert_eq!(
        shot_a.fire_interval_ms, CHAINGUN_FIRE_INTERVAL_MS,
        "base Chaingun fire interval must be 30 ms"
    );
    assert_eq!(
        shot_a.method_of_death, MOD_CHAINGUN,
        "Chaingun must report MOD_CHAINGUN"
    );
    assert!(
        (shot_a.direction[1] - shot_b.direction[1]).abs() > 1e-6
            || (shot_a.direction[2] - shot_b.direction[2]).abs() > 1e-6,
        "consecutive Chaingun shots must exhibit 600-spread dispersion"
    );

    let doubler_shot = fire_chaingun(1, forward_aim(), TeamRune::Doubler, &mut seed);
    assert_eq!(
        doubler_shot.damage, 14,
        "Doubler must double Chaingun damage to 14"
    );

    let scout_shot = fire_chaingun(1, forward_aim(), TeamRune::Scout, &mut seed);
    assert_eq!(
        scout_shot.fire_interval_ms, 20,
        "Scout 1.5x fire rate must shorten 30 ms interval to 20 ms"
    );

    let regen_shot = fire_chaingun(1, forward_aim(), TeamRune::AmmoRegen, &mut seed);
    assert_eq!(
        regen_shot.fire_interval_ms, 22,
        "AmmoRegen 1.33x fire rate must shorten 30 ms interval to 22 ms"
    );
}

#[test]
fn kamikaze_shockwave_inner_outer_falloff_and_radial_knockback() {
    let targets = [
        alive_at_x(1, Team::Red, 0.0),
        alive_at_x(2, Team::Blue, 1.0),
        alive_at_x(3, Team::Blue, 175.0),
        alive_at_x(4, Team::Blue, 350.0),
        alive_at_x(5, Team::Blue, 525.0),
        alive_at_x(6, Team::Blue, 700.0),
    ];

    let blast = trigger_kamikaze(1, [0.0, 0.0, 0.0], &targets);
    assert_eq!(
        blast.hits.len(),
        5,
        "target at 700u edge must be outside shockwave; 5 nearer combatants hit"
    );

    assert_eq!(
        blast.hits[0].zone,
        KamikazeZone::ActivatorSelf,
        "activator must receive ActivatorSelf zone"
    );
    assert_eq!(
        blast.hits[0].damage, KAMIKAZE_SELF_DAMAGE,
        "activator must take self-destruction damage"
    );

    let near_core = blast.hits[1];
    let mid_inner = blast.hits[2];
    let boundary = blast.hits[3];
    let mid_outer = blast.hits[4];

    assert_eq!(near_core.zone, KamikazeZone::InnerBlast, "1u is InnerBlast");
    assert!(
        near_core.damage >= KAMIKAZE_INNER_DAMAGE - 2 && near_core.damage <= KAMIKAZE_INNER_DAMAGE,
        "near-core damage {} should be ~400",
        near_core.damage
    );
    assert_eq!(
        mid_inner.zone,
        KamikazeZone::InnerBlast,
        "175u is InnerBlast"
    );
    assert_eq!(
        mid_inner.damage, 300,
        "midpoint of inner zone (175u) should deal 300 damage"
    );
    assert_eq!(
        boundary.damage, KAMIKAZE_OUTER_DAMAGE,
        "boundary at 350u should deal 200 damage"
    );
    assert_eq!(
        mid_outer.zone,
        KamikazeZone::OuterShockwave,
        "525u is OuterShockwave"
    );
    assert_eq!(
        mid_outer.damage, 100,
        "midpoint of outer shockwave (525u) should deal 100 damage"
    );
    assert!(
        near_core.damage > mid_inner.damage
            && mid_inner.damage > boundary.damage
            && boundary.damage > mid_outer.damage,
        "Kamikaze shockwave damage must strictly fall off with distance"
    );
    assert_eq!(
        mid_outer.method_of_death, MOD_KAMIKAZE,
        "Kamikaze hits must report MOD_KAMIKAZE"
    );
    assert!(
        mid_inner.knockback_velocity[0] > 700.0 && mid_inner.knockback_velocity[2] >= 100.0,
        "Kamikaze must impart massive radial and upward knockback"
    );
    assert!(
        vector_length(&mid_inner.knockback_velocity) > vector_length(&mid_outer.knockback_velocity),
        "radial knockback must fall off with distance"
    );
}

#[test]
fn invuln_shield_timer_immobilization_and_damage_blocking() {
    let mut shield = InvulnShield::activate(3, [100.0, 200.0, 0.0], 2_000);
    assert!(
        shield.is_active(2_000),
        "shield must be active at activation time"
    );
    assert_eq!(
        shield.remaining_ms(2_000),
        INVULN_DURATION_MS,
        "shield must last 10_000 ms"
    );
    assert!(
        shield.is_active(2_000 + INVULN_DURATION_MS - 1),
        "shield must stay active through 9999 ms"
    );
    assert!(
        !shield.is_active(2_000 + INVULN_DURATION_MS),
        "shield must expire at 10_000 ms"
    );

    // Immobilization zeroes movement input and velocity while active.
    let mut ps = PlayerState {
        velocity: [320.0, -150.0, 80.0],
        ..PlayerState::default()
    };
    let mut cmd = UserCmd {
        forward_move: 127,
        right_move: -127,
        up_move: 127,
        ..UserCmd::default()
    };
    let mobility = shield.apply_immobilization(&mut ps, &mut cmd, 5_000);
    assert_eq!(
        mobility,
        ShieldMobility::Immobilized,
        "active shield must immobilize bearer"
    );
    assert_eq!(
        (cmd.forward_move, cmd.right_move, cmd.up_move),
        (0, 0, 0),
        "active shield must zero UserCmd movement"
    );
    assert_eq!(
        ps.velocity,
        [0.0, 0.0, 0.0],
        "active shield must zero player velocity"
    );
    assert_eq!(
        ps.powerups[PW_INVULNERABILITY],
        2_000 + INVULN_DURATION_MS,
        "active shield must populate PW_INVULNERABILITY timer"
    );

    // Blocks regular rocket damage while active.
    assert_eq!(
        shield.filter_damage(100, MOD_ROCKET, 5_000),
        ShieldDamageOutcome::Blocked,
        "active shield must block incoming rocket damage"
    );

    // Passes damage through after expiration.
    assert_eq!(
        shield.filter_damage(100, MOD_ROCKET, 12_000),
        ShieldDamageOutcome::PassedThrough { damage: 100 },
        "expired shield must allow damage through"
    );
    assert_eq!(
        shield.apply_immobilization(&mut ps, &mut cmd, 12_000),
        ShieldMobility::Normal,
        "expired shield must restore normal mobility"
    );

    // MOD_JUICED penetrates active shield and terminates it immediately.
    let mut juiced_shield = InvulnShield::activate(3, [0.0, 0.0, 0.0], 1_000);
    assert_eq!(
        juiced_shield.filter_damage(1_000, MOD_JUICED, 3_000),
        ShieldDamageOutcome::Juiced { damage: 1_000 },
        "MOD_JUICED must penetrate an active invulnerability sphere"
    );
    assert!(
        !juiced_shield.is_active(3_000),
        "MOD_JUICED must immediately end invulnerability"
    );
}

#[test]
fn invuln_shield_reflects_head_on_and_glancing_projectiles_and_ignores_misses() {
    let shield = InvulnShield::activate(3, [0.0, 0.0, 0.0], 1_000);

    // Head-on rocket approaching along +X reflects straight back along -X from (-42, 0, 0).
    let Some(head_on) = shield.reflect_projectile([-100.0, 0.0, 0.0], [900.0, 0.0, 0.0], 2_000)
    else {
        panic!("head-on projectile must intersect and reflect off the invulnerability sphere");
    };
    assert!(
        (head_on.impact_point[0] + INVUL_RADIUS).abs() < 1e-3,
        "head-on impact point must lie at -INVUL_RADIUS (-42)"
    );
    assert!(
        (head_on.reflected_velocity[0] + 900.0).abs() < 1e-3
            && head_on.reflected_velocity[1].abs() < 1e-3,
        "head-on reflection must reverse velocity to [-900, 0, 0]"
    );

    // Glancing shot at y = 21 (sin 30 deg = 0.5) preserves speed and reflects at 60 deg outward.
    let Some(glancing) = shield.reflect_projectile([-100.0, 21.0, 0.0], [1_000.0, 0.0, 0.0], 2_000)
    else {
        panic!("glancing projectile at y = 21 must hit the 42u sphere");
    };
    assert!(
        (vector_length(&glancing.reflected_velocity) - 1_000.0).abs() < 1e-2,
        "reflected projectile must preserve launch speed"
    );
    assert!(
        glancing.reflected_velocity[0] < 0.0 && glancing.reflected_velocity[1] > 800.0,
        "glancing hit on upper-left quadrant must deflect back and upward (+Y)"
    );

    // Miss outside 42u radius returns None.
    assert!(
        shield
            .reflect_projectile([-100.0, 50.0, 0.0], [900.0, 0.0, 0.0], 2_000)
            .is_none(),
        "projectile passing outside 42u radius must not reflect"
    );

    // Projectile flying away from sphere returns None.
    assert!(
        shield
            .reflect_projectile([100.0, 0.0, 0.0], [900.0, 0.0, 0.0], 2_000)
            .is_none(),
        "projectile moving away from sphere must not reflect"
    );

    // Expired shield does not reflect.
    assert!(
        shield
            .reflect_projectile([-100.0, 0.0, 0.0], [900.0, 0.0, 0.0], 11_000)
            .is_none(),
        "expired invulnerability sphere must not reflect projectiles"
    );
}
