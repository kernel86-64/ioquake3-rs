//! Integration tests for holdable items (`HI_TELEPORTER`, `HI_MEDKIT`) and
//! timed powerup lifecycle (`PW_QUAD`..`PW_FLIGHT`) in [`ioq3_game::g_holdables`].

use ioq3_game::bg_misc::{bg_find_item_for_holdable, bg_itemlist, item_index};
use ioq3_game::bg_public::{
    EF_TELEPORT_BIT, EV_EVENT_BITS, EV_POWERUP_REGEN, HI_MEDKIT, HI_NONE, HI_TELEPORTER,
    IT_HOLDABLE, PM_DEAD, PM_NORMAL, PMF_TIME_KNOCKBACK, PW_BATTLESUIT, PW_BLUEFLAG, PW_FLIGHT,
    PW_HASTE, PW_INVIS, PW_NEUTRALFLAG, PW_NONE, PW_QUAD, PW_REDFLAG, PW_REGEN, STAT_ARMOR,
    STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH,
};
use ioq3_game::g_holdables::{
    BATTLESUIT_DIRECT_SCALE, BATTLESUIT_SPLASH_SCALE, DEFAULT_POWERUP_DURATION_MS,
    DEFAULT_QUAD_FACTOR, DamageGeometry, FLIGHT_POWERUP_DURATION_MS, HoldableItem,
    HoldableUseOutcome, MEDKIT_USE_SOUND, POWERUP_WEAROFF_SOUND, PowerupKind,
    TELEPORT_HOLD_TIME_MS, TELEPORT_IN_SOUND, TELEPORT_ORIGIN_Z_OFFSET, TELEPORT_OUT_SOUND,
    TELEPORT_PUSH_SPEED, battlesuit_damage_scale, grant_powerup, haste_fire_interval_ms,
    haste_move_speed, quad_damage_multiplier, step_client_timers, use_holdable_item,
};
use ioq3_game::g_items::pickup_holdable;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::vector_length;

fn living_player(health: i32, max_health: i32) -> PlayerState {
    let mut ps = PlayerState {
        pm_type: PM_NORMAL,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = health;
    ps.stats[STAT_MAX_HEALTH] = max_health;
    ps
}

#[test]
fn holdable_item_encoding_roundtrips_and_matches_bg_itemlist() {
    let variants = [
        (HoldableItem::None, HI_NONE),
        (HoldableItem::Teleporter, HI_TELEPORTER),
        (HoldableItem::Medkit, HI_MEDKIT),
    ];

    for (item, expected_tag) in variants {
        assert_eq!(
            item.hi_tag(),
            expected_tag,
            "hi_tag should match bg_public HI_* constant for {item:?}"
        );
        assert_eq!(
            HoldableItem::from_hi_tag(expected_tag),
            item,
            "from_hi_tag should round-trip {item:?}"
        );

        let stat_val = item.to_stat_holdable();
        assert_eq!(
            HoldableItem::from_stat_holdable(stat_val),
            item,
            "from_stat_holdable should round-trip to_stat_holdable for {item:?}"
        );

        if item == HoldableItem::None {
            assert_eq!(stat_val, 0, "HoldableItem::None must encode to stat 0");
        } else {
            let expected_idx = bg_find_item_for_holdable(expected_tag)
                .and_then(item_index)
                .and_then(|idx| i32::try_from(idx).ok());
            assert_eq!(
                Some(stat_val),
                expected_idx,
                "to_stat_holdable must return bg_itemlist index for {item:?}"
            );
            let idx = usize::try_from(stat_val).unwrap_or(0);
            let def = bg_itemlist().get(idx);
            assert!(
                def.is_some_and(|d| d.gi_type == IT_HOLDABLE),
                "encoded stat {stat_val} must point to an IT_HOLDABLE entry"
            );
        }
    }

    // Bare HI_* tags are also decoded for callers that populate STAT_HOLDABLE_ITEM directly.
    assert_eq!(
        HoldableItem::from_stat_holdable(0),
        HoldableItem::None,
        "bare HI_NONE should decode to None"
    );
    assert_eq!(
        HoldableItem::from_stat_holdable(1),
        HoldableItem::Teleporter,
        "bare HI_TELEPORTER should decode to Teleporter"
    );
    assert_eq!(
        HoldableItem::from_stat_holdable(2),
        HoldableItem::Medkit,
        "bare HI_MEDKIT should decode to Medkit"
    );

    // Invalid, negative, or non-holdable item indices decode safely to None.
    for invalid in [-1, 3, 10, 28, 999] {
        assert_eq!(
            HoldableItem::from_stat_holdable(invalid),
            HoldableItem::None,
            "invalid stat value {invalid} should decode to HoldableItem::None"
        );
    }
}

#[test]
fn use_medkit_heals_from_40_to_125_and_clears_slot() {
    let mut ps = living_player(40, 100);
    ps.stats[STAT_HOLDABLE_ITEM] = HoldableItem::Medkit.to_stat_holdable();
    let mut seed = 1337;

    let outcome = use_holdable_item(&mut ps, &[], &mut seed);
    assert_eq!(
        outcome,
        HoldableUseOutcome::UsedMedkit {
            old_health: 40,
            new_health: 125,
            sound: MEDKIT_USE_SOUND,
        },
        "medkit should heal from 40 to 125 and emit use_medkit.wav"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 125,
        "STAT_HEALTH should be updated to max_health + 25 (125)"
    );
    assert_eq!(
        ps.stats[STAT_HOLDABLE_ITEM], 0,
        "STAT_HOLDABLE_ITEM slot must be cleared after medkit use"
    );

    let second = use_holdable_item(&mut ps, &[], &mut seed);
    assert_eq!(
        second,
        HoldableUseOutcome::NotHeld,
        "subsequent use on empty slot must return NotHeld"
    );
}

#[test]
fn use_medkit_respects_handicap_and_refuses_when_already_at_or_above_cap() {
    let mut handicapped = living_player(50, 80);
    handicapped.stats[STAT_HOLDABLE_ITEM] = HoldableItem::Medkit.to_stat_holdable();
    let mut seed = 7;

    let outcome = use_holdable_item(&mut handicapped, &[], &mut seed);
    assert_eq!(
        outcome,
        HoldableUseOutcome::UsedMedkit {
            old_health: 50,
            new_health: 105,
            sound: MEDKIT_USE_SOUND,
        },
        "medkit should heal to handicap max_health + 25 (80 + 25 = 105)"
    );
    assert_eq!(
        handicapped.stats[STAT_HEALTH], 105,
        "handicapped player health should become 105"
    );

    // Player already at 125 or overhealed to 175 must not waste the medkit or lose HP.
    for start_health in [125, 175] {
        let mut full = living_player(start_health, 100);
        let medkit_stat = HoldableItem::Medkit.to_stat_holdable();
        full.stats[STAT_HOLDABLE_ITEM] = medkit_stat;

        let res = use_holdable_item(&mut full, &[], &mut seed);
        assert_eq!(
            res,
            HoldableUseOutcome::AlreadyAtMaxHealth,
            "medkit must be refused when health ({start_health}) >= max_health + 25"
        );
        assert_eq!(
            full.stats[STAT_HEALTH], start_health,
            "health ({start_health}) must not be reduced by refused medkit"
        );
        assert_eq!(
            full.stats[STAT_HOLDABLE_ITEM], medkit_stat,
            "medkit slot must remain intact when refused at full health"
        );
    }
}

#[test]
fn use_medkit_interoperates_with_g_items_pickup_holdable() {
    let Some(medkit_item) = bg_find_item_for_holdable(HI_MEDKIT) else {
        panic!("bg_itemlist must contain holdable_medkit");
    };
    let Some(medkit_idx) = item_index(medkit_item) else {
        panic!("medkit item must have a valid bg_itemlist index");
    };

    let mut ps = living_player(25, 100);
    let _respawn = pickup_holdable(medkit_idx, medkit_item, &mut ps);
    assert_eq!(
        HoldableItem::from_stat_holdable(ps.stats[STAT_HOLDABLE_ITEM]),
        HoldableItem::Medkit,
        "pickup_holdable slot value must decode to HoldableItem::Medkit"
    );

    let mut seed = 1;
    let outcome = use_holdable_item(&mut ps, &[], &mut seed);
    assert_eq!(
        outcome,
        HoldableUseOutcome::UsedMedkit {
            old_health: 25,
            new_health: 125,
            sound: MEDKIT_USE_SOUND,
        },
        "medkit acquired via pickup_holdable should activate cleanly"
    );
}

#[test]
fn use_teleporter_moves_to_furthest_spawn_applies_400_push_toggles_bit_and_clears_slot() {
    let mut ps = living_player(100, 100);
    ps.origin = [0.0, 0.0, 0.0];
    ps.velocity = [150.0, -250.0, 90.0];
    ps.powerups[PW_QUAD] = 40_000;
    ps.powerups[PW_REDFLAG] = 99_999;
    ps.stats[STAT_HOLDABLE_ITEM] = HoldableItem::Teleporter.to_stat_holdable();

    let candidates = [
        ([50.0, 0.0, 0.0], 0.0_f32),
        ([300.0, 0.0, 0.0], 180.0_f32),
        ([1000.0, 500.0, 32.0], 90.0_f32),
    ];
    let mut seed = 42;

    let outcome = use_holdable_item(&mut ps, &candidates, &mut seed);
    let expected_origin = [1000.0, 500.0, 32.0 + TELEPORT_ORIGIN_Z_OFFSET];
    assert_eq!(
        outcome,
        HoldableUseOutcome::UsedTeleporter {
            dest_origin: expected_origin,
            dest_yaw: 90.0,
            sound_out: TELEPORT_OUT_SOUND,
            sound_in: TELEPORT_IN_SOUND,
        },
        "teleporter with 3 spots must choose the furthest spawn and emit teleout/telein sounds"
    );

    assert_eq!(
        ps.origin, expected_origin,
        "ps.origin should move to dest_origin with +1 Z offset"
    );
    assert!(
        ps.velocity[0].abs() < 1e-3
            && (ps.velocity[1] - TELEPORT_PUSH_SPEED).abs() < 1e-3
            && ps.velocity[2].abs() < 1e-3,
        "yaw 90 must produce ~[0, 400, 0] forward push, got {:?}",
        ps.velocity
    );
    assert!(
        (vector_length(&ps.velocity) - TELEPORT_PUSH_SPEED).abs() < 1e-3,
        "teleporter exit velocity magnitude must be 400"
    );
    assert_eq!(
        ps.pm_time, TELEPORT_HOLD_TIME_MS,
        "teleporter should set 160 ms knockback hold time"
    );
    assert_ne!(
        ps.pm_flags & PMF_TIME_KNOCKBACK,
        0,
        "teleporter should set PMF_TIME_KNOCKBACK"
    );
    assert_eq!(
        ps.viewangles,
        [0.0, 90.0, 0.0],
        "teleporter should align viewangles to destination yaw"
    );
    assert_ne!(
        ps.e_flags & EF_TELEPORT_BIT,
        0,
        "EF_TELEPORT_BIT must be toggled on after first teleport"
    );
    assert_eq!(
        ps.stats[STAT_HOLDABLE_ITEM], 0,
        "STAT_HOLDABLE_ITEM must be cleared after teleporter use"
    );
    assert_eq!(
        ps.powerups[PW_REDFLAG], 0,
        "personal teleporter must drop carried CTF flag"
    );
    assert_eq!(
        ps.powerups[PW_QUAD], 40_000,
        "personal teleporter must preserve timed combat powerups"
    );

    // Second teleport toggles EF_TELEPORT_BIT back off and clears blue/neutral flags too.
    ps.stats[STAT_HOLDABLE_ITEM] = HoldableItem::Teleporter.to_stat_holdable();
    ps.powerups[PW_BLUEFLAG] = 99_999;
    ps.powerups[PW_NEUTRALFLAG] = 99_999;
    let second = use_holdable_item(&mut ps, &[([0.0, 0.0, 10.0], 180.0)], &mut seed);
    assert!(
        matches!(second, HoldableUseOutcome::UsedTeleporter { .. }),
        "second teleport should succeed"
    );
    assert_eq!(
        ps.e_flags & EF_TELEPORT_BIT,
        0,
        "EF_TELEPORT_BIT must toggle off on second teleport"
    );
    assert!(
        (ps.velocity[0] + TELEPORT_PUSH_SPEED).abs() < 1e-3 && ps.velocity[1].abs() < 1e-3,
        "yaw 180 must push ~[-400, 0, 0], got {:?}",
        ps.velocity
    );
    assert_eq!(
        ps.powerups[PW_BLUEFLAG], 0,
        "second teleport must clear PW_BLUEFLAG"
    );
    assert_eq!(
        ps.powerups[PW_NEUTRALFLAG], 0,
        "second teleport must clear PW_NEUTRALFLAG"
    );
}

#[test]
fn use_teleporter_seeded_selection_picks_from_furthest_half_deterministically() {
    let candidates = [
        ([10.0, 0.0, 0.0], 0.0_f32),
        ([20.0, 0.0, 0.0], 45.0_f32),
        ([800.0, 0.0, 0.0], 90.0_f32),
        ([900.0, 0.0, 0.0], 270.0_f32),
    ];

    let mut saw_800 = false;
    let mut saw_900 = false;

    for initial_seed in 1..=64_i32 {
        let mut ps_a = living_player(100, 100);
        ps_a.stats[STAT_HOLDABLE_ITEM] = HoldableItem::Teleporter.to_stat_holdable();
        let mut seed_a = initial_seed;
        let out_a = use_holdable_item(&mut ps_a, &candidates, &mut seed_a);

        let mut ps_b = living_player(100, 100);
        ps_b.stats[STAT_HOLDABLE_ITEM] = HoldableItem::Teleporter.to_stat_holdable();
        let mut seed_b = initial_seed;
        let out_b = use_holdable_item(&mut ps_b, &candidates, &mut seed_b);

        assert_eq!(
            out_a, out_b,
            "identical seed {initial_seed} must pick the exact same destination"
        );
        match out_a {
            HoldableUseOutcome::UsedTeleporter { dest_origin, .. } => {
                assert!(
                    dest_origin[0] >= 800.0,
                    "seeded teleporter must only choose from the furthest half, got {dest_origin:?}"
                );
                if (dest_origin[0] - 800.0).abs() < 1e-3 {
                    saw_800 = true;
                }
                if (dest_origin[0] - 900.0).abs() < 1e-3 {
                    saw_900 = true;
                }
            }
            other => panic!("expected UsedTeleporter, got {other:?}"),
        }
    }

    assert!(
        saw_800 && saw_900,
        "PRNG sweep across seeds should exercise both candidates in the furthest half"
    );
}

#[test]
fn use_teleporter_with_no_spawns_refuses_without_consuming_slot() {
    let mut ps = living_player(100, 100);
    ps.origin = [12.0, 34.0, 56.0];
    ps.velocity = [10.0, 20.0, 30.0];
    let tele_stat = HoldableItem::Teleporter.to_stat_holdable();
    ps.stats[STAT_HOLDABLE_ITEM] = tele_stat;
    let mut seed = 9;

    let outcome = use_holdable_item(&mut ps, &[], &mut seed);
    assert_eq!(
        outcome,
        HoldableUseOutcome::NoSpawnPointAvailable,
        "empty spawn_candidates must return NoSpawnPointAvailable"
    );
    assert_eq!(
        ps.stats[STAT_HOLDABLE_ITEM], tele_stat,
        "teleporter must not be consumed when no spawn point is available"
    );
    assert_eq!(
        ps.origin,
        [12.0, 34.0, 56.0],
        "origin must remain unchanged on NoSpawnPointAvailable"
    );
    assert_eq!(
        ps.e_flags & EF_TELEPORT_BIT,
        0,
        "EF_TELEPORT_BIT must not toggle on NoSpawnPointAvailable"
    );
}

#[test]
fn use_holdable_refuses_dead_players_and_empty_slot() {
    let mut seed = 11;

    // Dead via health <= 0 holding Medkit.
    let mut dead_hp = living_player(0, 100);
    let medkit_stat = HoldableItem::Medkit.to_stat_holdable();
    dead_hp.stats[STAT_HOLDABLE_ITEM] = medkit_stat;
    assert_eq!(
        use_holdable_item(&mut dead_hp, &[], &mut seed),
        HoldableUseOutcome::DeadCannotUse,
        "player with 0 HP must be refused with DeadCannotUse"
    );
    assert_eq!(
        dead_hp.stats[STAT_HEALTH], 0,
        "dead player must not be healed"
    );
    assert_eq!(
        dead_hp.stats[STAT_HOLDABLE_ITEM], medkit_stat,
        "dead player holdable slot must remain unconsumed"
    );

    // Dead via PM_DEAD holding Teleporter.
    let mut dead_pm = living_player(50, 100);
    dead_pm.pm_type = PM_DEAD;
    let tele_stat = HoldableItem::Teleporter.to_stat_holdable();
    dead_pm.stats[STAT_HOLDABLE_ITEM] = tele_stat;
    assert_eq!(
        use_holdable_item(&mut dead_pm, &[([500.0, 0.0, 0.0], 0.0)], &mut seed),
        HoldableUseOutcome::DeadCannotUse,
        "PM_DEAD player must be refused with DeadCannotUse"
    );
    assert_eq!(
        dead_pm.origin,
        [0.0, 0.0, 0.0],
        "PM_DEAD player must not teleport"
    );
    assert_eq!(
        dead_pm.stats[STAT_HOLDABLE_ITEM], tele_stat,
        "PM_DEAD player teleporter must remain unconsumed"
    );

    // Living player with empty slot.
    let mut empty = living_player(80, 100);
    assert_eq!(
        use_holdable_item(&mut empty, &[([500.0, 0.0, 0.0], 0.0)], &mut seed),
        HoldableUseOutcome::NotHeld,
        "living player with empty slot must receive NotHeld"
    );
}

#[test]
fn powerup_kind_maps_exact_bg_public_indices_and_default_durations() {
    let expected = [
        (PowerupKind::Quad, PW_QUAD, DEFAULT_POWERUP_DURATION_MS),
        (
            PowerupKind::Battlesuit,
            PW_BATTLESUIT,
            DEFAULT_POWERUP_DURATION_MS,
        ),
        (PowerupKind::Haste, PW_HASTE, DEFAULT_POWERUP_DURATION_MS),
        (PowerupKind::Invis, PW_INVIS, DEFAULT_POWERUP_DURATION_MS),
        (PowerupKind::Regen, PW_REGEN, DEFAULT_POWERUP_DURATION_MS),
        (PowerupKind::Flight, PW_FLIGHT, FLIGHT_POWERUP_DURATION_MS),
    ];

    assert_eq!(
        PowerupKind::ALL.len(),
        expected.len(),
        "PowerupKind::ALL must list all 6 timed baseq3 powerups"
    );

    for (kind, pw_idx, duration_ms) in expected {
        assert_eq!(
            kind.index(),
            pw_idx,
            "{kind:?} index must match bg_public constant"
        );
        assert_eq!(
            PowerupKind::from_index(pw_idx),
            Some(kind),
            "PowerupKind::from_index({pw_idx}) must return {kind:?}"
        );
        assert_eq!(
            kind.default_duration_ms(),
            duration_ms,
            "{kind:?} default duration must match bg_itemlist"
        );
    }

    for non_timed in [PW_NONE, PW_REDFLAG, PW_BLUEFLAG, PW_NEUTRALFLAG, 99] {
        assert_eq!(
            PowerupKind::from_index(non_timed),
            None,
            "non-timed powerup slot {non_timed} must not map to PowerupKind"
        );
    }
}

#[test]
fn grant_powerup_fresh_second_alignment_and_stacking() {
    let mut ps = living_player(100, 100);

    // Fresh grant aligns start down to whole-second boundary matching Pickup_Powerup.
    grant_powerup(&mut ps, PowerupKind::Quad, 30_000, 5_350);
    assert_eq!(
        ps.powerups[PW_QUAD], 35_000,
        "fresh grant at 5350ms for 30000ms must align to 5000 + 30000 = 35000ms"
    );
    assert!(
        PowerupKind::Quad.is_active(&ps, 5_350),
        "freshly granted Quad must be active"
    );
    assert_eq!(
        PowerupKind::Quad.remaining_ms(&ps, 5_350),
        29_650,
        "remaining_ms should report expiry - now_ms"
    );

    // Second distinct powerup picked up within the same second syncs to the same expiry.
    grant_powerup(&mut ps, PowerupKind::Haste, 30_000, 5_750);
    assert_eq!(
        ps.powerups[PW_HASTE], 35_000,
        "second powerup in same second must tick in sync at 35000ms"
    );

    // Stacking onto an active powerup extends the existing expiry directly.
    grant_powerup(&mut ps, PowerupKind::Quad, 30_000, 10_200);
    assert_eq!(
        ps.powerups[PW_QUAD], 65_000,
        "stacking 30000ms onto active 35000ms expiry must yield 65000ms"
    );

    // Granting after expiry (even before cleanup) starts a fresh aligned timer.
    grant_powerup(&mut ps, PowerupKind::Quad, 30_000, 70_400);
    assert_eq!(
        ps.powerups[PW_QUAD], 100_000,
        "grant after stale expiry must start fresh at 70000 + 30000 = 100000ms"
    );

    // Non-positive durations are ignored.
    grant_powerup(&mut ps, PowerupKind::Quad, 0, 71_000);
    grant_powerup(&mut ps, PowerupKind::Quad, -5_000, 71_000);
    assert_eq!(
        ps.powerups[PW_QUAD], 100_000,
        "non-positive duration_ms must leave powerup expiry unchanged"
    );
}

#[test]
fn step_client_timers_decays_overmax_health_and_armor_to_100() {
    let mut ps = living_player(105, 100);
    ps.stats[STAT_ARMOR] = 103;

    // Sub-second steps within [1000, 1999] cross no second boundary.
    let sub1 = step_client_timers(&mut ps, 1_500, 1_000, DEFAULT_QUAD_FACTOR);
    let sub2 = step_client_timers(&mut ps, 1_999, 1_500, DEFAULT_QUAD_FACTOR);
    assert_eq!(
        sub1.decay_lost_health + sub2.decay_lost_health,
        0,
        "no health decay should occur before crossing 1000ms boundary"
    );
    assert_eq!(
        sub1.decay_lost_armor + sub2.decay_lost_armor,
        0,
        "no armor decay should occur before crossing 1000ms boundary"
    );

    // Crossing 2000ms executes exactly 1 decay tick.
    let tick1 = step_client_timers(&mut ps, 2_000, 1_999, DEFAULT_QUAD_FACTOR);
    assert_eq!(
        tick1.decay_lost_health, 1,
        "crossing 2000ms must decay health by 1"
    );
    assert_eq!(
        tick1.decay_lost_armor, 1,
        "crossing 2000ms must decay armor by 1"
    );
    assert_eq!(ps.stats[STAT_HEALTH], 104, "health should drop 105 -> 104");
    assert_eq!(ps.stats[STAT_ARMOR], 102, "armor should drop 103 -> 102");

    // Advancing 8 seconds decays remaining excess and floors both cleanly at max_health (100).
    let multi = step_client_timers(&mut ps, 10_000, 2_000, DEFAULT_QUAD_FACTOR);
    assert_eq!(
        multi.decay_lost_health, 4,
        "only the 4 HP above 100 should decay"
    );
    assert_eq!(
        multi.decay_lost_armor, 2,
        "only the 2 AP above 100 should decay"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 100,
        "health must stop decaying at 100"
    );
    assert_eq!(ps.stats[STAT_ARMOR], 100, "armor must stop decaying at 100");
}

#[test]
fn step_client_timers_regen_heals_15_below_100_and_5_up_to_200_suppressing_health_decay() {
    let mut ps = living_player(50, 100);
    ps.stats[STAT_ARMOR] = 150;
    grant_powerup(&mut ps, PowerupKind::Regen, 50_000, 1_000);

    // Below 100: +15 HP per second.
    let t1 = step_client_timers(&mut ps, 2_000, 1_000, DEFAULT_QUAD_FACTOR);
    assert_eq!(t1.regen_healed, 15, "50 -> 65 should heal +15");
    assert_eq!(ps.stats[STAT_HEALTH], 65, "health should be 65");
    assert_eq!(
        t1.decay_lost_health, 0,
        "PW_REGEN must suppress health decay"
    );
    assert_eq!(
        t1.decay_lost_armor, 1,
        "over-max armor must still decay under PW_REGEN"
    );
    assert_eq!(
        ps.external_event & !EV_EVENT_BITS,
        EV_POWERUP_REGEN,
        "regen heal tick should record EV_POWERUP_REGEN"
    );

    // Verify 1.1x soft cap on the +15 burst (matching g_active.c: health 99 + 15 -> capped at 110).
    ps.stats[STAT_HEALTH] = 99;
    let soft = step_client_timers(&mut ps, 3_000, 2_000, DEFAULT_QUAD_FACTOR);
    assert_eq!(
        soft.regen_healed, 11,
        "99 + 15 must soft-cap at max_health * 1.1 = 110 (+11)"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 110,
        "health should be capped at 110 on crossing max_health"
    );

    // Between 100 and 200: +5 HP per second up to 200.
    let over1 = step_client_timers(&mut ps, 4_000, 3_000, DEFAULT_QUAD_FACTOR);
    assert_eq!(over1.regen_healed, 5, "110 -> 115 should heal +5");
    assert_eq!(ps.stats[STAT_HEALTH], 115, "health should be 115");

    // Near 200 cap: clamps cleanly at 200.
    ps.stats[STAT_HEALTH] = 198;
    let cap = step_client_timers(&mut ps, 5_000, 4_000, DEFAULT_QUAD_FACTOR);
    assert_eq!(cap.regen_healed, 2, "198 -> 200 should heal +2 and clamp");
    assert_eq!(ps.stats[STAT_HEALTH], 200, "health must clamp at 200");

    // At 200 with PW_REGEN active: no over-cap heal AND no health decay.
    let hold = step_client_timers(&mut ps, 6_000, 5_000, DEFAULT_QUAD_FACTOR);
    assert_eq!(hold.regen_healed, 0, "no heal above 2 * max_health (200)");
    assert_eq!(
        hold.decay_lost_health, 0,
        "health at 200 must not decay while PW_REGEN is active"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 200,
        "health must stay at 200 while PW_REGEN is active"
    );

    // Dead player with active PW_REGEN must never be revived.
    let mut dead = living_player(0, 100);
    dead.pm_type = PM_DEAD;
    grant_powerup(&mut dead, PowerupKind::Regen, 30_000, 1_000);
    let dead_ev = step_client_timers(&mut dead, 2_000, 1_000, DEFAULT_QUAD_FACTOR);
    assert_eq!(
        dead_ev.regen_healed, 0,
        "dead player must not regenerate health"
    );
    assert_eq!(
        dead.stats[STAT_HEALTH], 0,
        "dead player must remain at 0 HP"
    );
}

#[test]
fn step_client_timers_wearoff_warnings_at_3s_2s_1s_and_clean_expiry() {
    // 100ms frame stepping from 25_000ms to 30_500ms.
    let mut ps = living_player(100, 100);
    grant_powerup(&mut ps, PowerupKind::Quad, 30_000, 0);
    grant_powerup(&mut ps, PowerupKind::Haste, 30_000, 0);
    grant_powerup(&mut ps, PowerupKind::Flight, 60_000, 0);

    let mut warning_times: Vec<(i32, Vec<PowerupKind>)> = Vec::new();
    let mut expiry_times: Vec<(i32, Vec<PowerupKind>)> = Vec::new();

    let mut prev = 25_000;
    while prev < 30_500 {
        let now = prev + 100;
        let ev = step_client_timers(&mut ps, now, prev, DEFAULT_QUAD_FACTOR);
        if ev.wearoff_warning.is_empty() {
            assert_eq!(
                ev.wearoff_sound(),
                None,
                "wearoff_sound must be None when no warning fired"
            );
        } else {
            assert_eq!(
                ev.wearoff_sound(),
                Some(POWERUP_WEAROFF_SOUND),
                "wearoff_sound must return sound/items/wearoff.wav when warnings fire"
            );
            warning_times.push((now, ev.wearoff_warning));
        }
        if !ev.expired.is_empty() {
            expiry_times.push((now, ev.expired));
        }
        prev = now;
    }

    assert_eq!(
        warning_times,
        vec![
            (27_000, vec![PowerupKind::Quad, PowerupKind::Haste]),
            (28_000, vec![PowerupKind::Quad, PowerupKind::Haste]),
            (29_000, vec![PowerupKind::Quad, PowerupKind::Haste]),
        ],
        "wear-off warnings must fire exactly when remaining time crosses 3000, 2000, and 1000ms"
    );
    assert_eq!(
        expiry_times,
        vec![(30_000, vec![PowerupKind::Quad, PowerupKind::Haste])],
        "expiry must fire once cleanly at t == expiry (30000ms)"
    );
    assert_eq!(ps.powerups[PW_QUAD], 0, "expired PW_QUAD must be zeroed");
    assert_eq!(ps.powerups[PW_HASTE], 0, "expired PW_HASTE must be zeroed");
    assert_eq!(
        ps.powerups[PW_FLIGHT], 60_000,
        "unexpired PW_FLIGHT must remain active"
    );

    // 1-second stepping produces the exact same 3s/2s/1s warnings and clean expiry.
    let mut ps_1s = living_player(100, 100);
    grant_powerup(&mut ps_1s, PowerupKind::Invis, 30_000, 0);
    let w3 = step_client_timers(&mut ps_1s, 27_000, 26_000, DEFAULT_QUAD_FACTOR);
    let w2 = step_client_timers(&mut ps_1s, 28_000, 27_000, DEFAULT_QUAD_FACTOR);
    let w1 = step_client_timers(&mut ps_1s, 29_000, 28_000, DEFAULT_QUAD_FACTOR);
    let exp = step_client_timers(&mut ps_1s, 30_000, 29_000, DEFAULT_QUAD_FACTOR);

    assert_eq!(
        w3.wearoff_warning,
        vec![PowerupKind::Invis],
        "3s warning on 1s step"
    );
    assert_eq!(
        w2.wearoff_warning,
        vec![PowerupKind::Invis],
        "2s warning on 1s step"
    );
    assert_eq!(
        w1.wearoff_warning,
        vec![PowerupKind::Invis],
        "1s warning on 1s step"
    );
    assert!(
        exp.wearoff_warning.is_empty(),
        "no wearoff warning on exact expiry tick"
    );
    assert_eq!(
        exp.expired,
        vec![PowerupKind::Invis],
        "clean expiry at t == expiry"
    );
    assert_eq!(ps_1s.powerups[PW_INVIS], 0, "expired PW_INVIS cleared to 0");
}

#[test]
fn quad_damage_multiplier_handles_active_custom_fallback_and_expiry() {
    let mut ps = living_player(100, 100);
    assert!(
        (quad_damage_multiplier(&ps, 5_000, DEFAULT_QUAD_FACTOR) - 1.0).abs() < f32::EPSILON,
        "inactive Quad must return 1.0"
    );

    grant_powerup(&mut ps, PowerupKind::Quad, 30_000, 5_000);
    assert!(
        (quad_damage_multiplier(&ps, 10_000, DEFAULT_QUAD_FACTOR) - 3.0).abs() < f32::EPSILON,
        "active Quad with default factor must return 3.0"
    );
    assert!(
        (quad_damage_multiplier(&ps, 10_000, 4.0) - 4.0).abs() < f32::EPSILON,
        "active Quad must honor positive custom quad_factor"
    );
    for invalid_factor in [0.0, -3.0, f32::NAN, f32::INFINITY] {
        assert!(
            (quad_damage_multiplier(&ps, 10_000, invalid_factor) - DEFAULT_QUAD_FACTOR).abs()
                < f32::EPSILON,
            "non-positive or non-finite quad_factor ({invalid_factor}) must fall back to 3.0"
        );
    }
    assert!(
        (quad_damage_multiplier(&ps, 35_000, DEFAULT_QUAD_FACTOR) - 1.0).abs() < f32::EPSILON,
        "Quad at exact expiry boundary (now_ms == expiry) must return 1.0"
    );
}

#[test]
fn battlesuit_damage_scale_distinguishes_direct_and_splash() {
    let mut ps = living_player(100, 100);

    // Without Battle Suit: full damage for both geometries.
    assert!(
        (battlesuit_damage_scale(&ps, 5_000, DamageGeometry::Direct) - 1.0).abs() < f32::EPSILON,
        "inactive Battle Suit must scale Direct damage by 1.0"
    );
    assert!(
        (battlesuit_damage_scale(&ps, 5_000, DamageGeometry::Splash) - 1.0).abs() < f32::EPSILON,
        "inactive Battle Suit must scale Splash damage by 1.0"
    );

    grant_powerup(&mut ps, PowerupKind::Battlesuit, 30_000, 5_000);
    assert!(
        (battlesuit_damage_scale(&ps, 20_000, DamageGeometry::Direct) - BATTLESUIT_DIRECT_SCALE)
            .abs()
            < f32::EPSILON,
        "active Battle Suit must scale Direct damage by 0.5"
    );
    assert!(
        (battlesuit_damage_scale(&ps, 20_000, DamageGeometry::Splash) - BATTLESUIT_SPLASH_SCALE)
            .abs()
            < f32::EPSILON,
        "active Battle Suit must block Splash damage completely (0.0)"
    );

    // At expiry boundary (35_000ms): returns 1.0 again.
    assert!(
        (battlesuit_damage_scale(&ps, 35_000, DamageGeometry::Direct) - 1.0).abs() < f32::EPSILON,
        "expired Battle Suit must scale Direct damage by 1.0"
    );
    assert!(
        (battlesuit_damage_scale(&ps, 35_000, DamageGeometry::Splash) - 1.0).abs() < f32::EPSILON,
        "expired Battle Suit must scale Splash damage by 1.0"
    );
}

#[test]
fn haste_fire_interval_and_move_speed_match_q3_weapons() {
    let mut ps = living_player(100, 100);

    let weapon_intervals = [
        ("lightning", 50, 38),
        ("machinegun/plasma", 100, 76),
        ("bfg", 200, 153),
        ("gauntlet/grapple", 400, 307),
        ("rocket/grenade", 800, 615),
        ("shotgun", 1_000, 769),
        ("railgun", 1_500, 1_153),
    ];

    for (name, base_ms, _) in weapon_intervals {
        assert_eq!(
            haste_fire_interval_ms(base_ms, &ps, 5_000),
            base_ms,
            "inactive Haste must keep {name} base interval {base_ms}ms"
        );
    }
    assert_eq!(
        haste_move_speed(320, &ps, 5_000),
        320,
        "inactive Haste must keep base speed 320"
    );

    grant_powerup(&mut ps, PowerupKind::Haste, 30_000, 5_000);
    for (name, base_ms, expected_haste_ms) in weapon_intervals {
        assert_eq!(
            haste_fire_interval_ms(base_ms, &ps, 10_000),
            expected_haste_ms,
            "active Haste must divide {name} ({base_ms}ms) by 1.3 -> {expected_haste_ms}ms"
        );
    }
    assert_eq!(
        haste_fire_interval_ms(0, &ps, 10_000),
        0,
        "zero base fire interval under Haste stays 0"
    );
    assert_eq!(
        haste_move_speed(320, &ps, 10_000),
        416,
        "active Haste must multiply base speed 320 by 1.3 -> 416"
    );

    // At expiry boundary (35_000ms): reverts to normal interval and speed.
    assert_eq!(
        haste_fire_interval_ms(800, &ps, 35_000),
        800,
        "expired Haste must restore base fire interval"
    );
    assert_eq!(
        haste_move_speed(320, &ps, 35_000),
        320,
        "expired Haste must restore base move speed"
    );
}
