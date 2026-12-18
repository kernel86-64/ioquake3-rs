//! Unit and integration tests for `g_active` (`g_active.c` & `g_cmds.c`).

use ioq3_game::bg_misc::{bg_add_predictable_event_to_playerstate, bg_itemlist};
use ioq3_game::bg_pmove::{
    BUTTON_ATTACK, BUTTON_GESTURE, BUTTON_USE_HOLDABLE, ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost,
};
use ioq3_game::bg_public::{
    CONTENTS_LAVA, CONTENTS_SLIME, CONTENTS_SOLID, CONTENTS_WATER, EV_EVENT_BIT1, EV_FALL_FAR,
    EV_FALL_MEDIUM, EV_FIRE_WEAPON, EV_FOOTSPLASH, EV_FOOTSTEP, EV_FOOTSTEP_METAL, EV_FOOTWADE,
    EV_JUMP_PAD, EV_PAIN, EV_POWERUP_BATTLESUIT, EV_POWERUP_REGEN, EV_TAUNT, EV_TAUNT_PATROL,
    EV_TAUNT_YES, EV_USE_ITEM1, EV_USE_ITEM2, HI_MEDKIT, IT_HOLDABLE, MOD_LAVA, MOD_SLIME,
    MOD_UNKNOWN, MOD_WATER, PM_DEAD, PM_NOCLIP, PM_NORMAL, PW_BATTLESUIT, PW_HASTE, PW_QUAD,
    PW_REGEN, STAT_ARMOR, STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, STAT_WEAPONS,
    WEAPON_READY, WP_ROCKET_LAUNCHER,
};
use ioq3_game::g_active::{
    AIR_OUT_BATTLESUIT_MS, AIR_OUT_INITIAL_MS, ClientCommand, ClientTimers, DEFAULT_PLAYER_GRAVITY,
    DEFAULT_PLAYER_SPEED, FL_GODMODE, PlayerEventEffect, VoteChoice, client_think_real,
    client_timer_actions, concat_args, damage_feedback, expire_powerups, is_valid_callvote,
    parse_client_command, process_client_events, sanitize_string, world_effects,
};
use ioq3_game::g_combat::DAMAGE_NO_ARMOR;
use ioq3_qcommon::cm_load::CPlane;
use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::msg::{MAX_STRING_CHARS, UserCmd};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::Vec3;

/// Synthetic `PmoveHost` with a flat infinite floor at `floor_z` and optional
/// fluid contents below `water_z`.
struct FloorHost {
    floor_z: f32,
    water_z: Option<f32>,
    water_contents: i32,
}

impl FloorHost {
    const fn flat(floor_z: f32) -> Self {
        Self {
            floor_z,
            water_z: None,
            water_contents: 0,
        }
    }

    const fn with_fluid(floor_z: f32, water_z: f32, water_contents: i32) -> Self {
        Self {
            floor_z,
            water_z: Some(water_z),
            water_contents,
        }
    }
}

impl PmoveHost for FloorHost {
    fn trace(
        &mut self,
        start: Vec3,
        end: Vec3,
        mins: Vec3,
        _maxs: Vec3,
        _pass: i32,
        mask: i32,
    ) -> (TraceResult, i32) {
        let floor_plane = CPlane {
            normal: [0.0, 0.0, 1.0],
            dist: self.floor_z,
            signbits: 0,
        };

        if (mask & CONTENTS_SOLID) == 0 {
            return (
                TraceResult {
                    endpos: end,
                    ..TraceResult::default()
                },
                ENTITYNUM_NONE,
            );
        }

        let start_bottom = start[2] + mins[2];
        let end_bottom = end[2] + mins[2];

        if start_bottom < self.floor_z && end_bottom < self.floor_z {
            return (
                TraceResult {
                    allsolid: true,
                    startsolid: true,
                    fraction: 0.0,
                    endpos: start,
                    plane: floor_plane,
                    surface_flags: 0,
                    contents: CONTENTS_SOLID,
                },
                ENTITYNUM_WORLD,
            );
        }

        if end_bottom < self.floor_z && start_bottom >= self.floor_z {
            let dz = start_bottom - end_bottom;
            let raw_frac = if dz > 1.0e-6 {
                ((start_bottom - self.floor_z) - 0.125) / dz
            } else {
                0.0
            };
            let fraction = raw_frac.clamp(0.0, 1.0);
            let endpos = [
                start[0] + fraction * (end[0] - start[0]),
                start[1] + fraction * (end[1] - start[1]),
                start[2] + fraction * (end[2] - start[2]),
            ];
            return (
                TraceResult {
                    allsolid: false,
                    startsolid: false,
                    fraction,
                    endpos,
                    plane: floor_plane,
                    surface_flags: 0,
                    contents: CONTENTS_SOLID,
                },
                ENTITYNUM_WORLD,
            );
        }

        (
            TraceResult {
                endpos: end,
                ..TraceResult::default()
            },
            ENTITYNUM_NONE,
        )
    }

    fn point_contents(&mut self, point: Vec3, _pass: i32) -> i32 {
        if let Some(wz) = self.water_z
            && point[2] < wz
        {
            return self.water_contents;
        }
        0
    }
}

fn living_player(health: i32, max_health: i32, armor: i32) -> PlayerState {
    let mut ps = PlayerState {
        pm_type: PM_NORMAL,
        gravity: DEFAULT_PLAYER_GRAVITY,
        speed: DEFAULT_PLAYER_SPEED,
        ground_entity_num: ENTITYNUM_NONE,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = health;
    ps.stats[STAT_MAX_HEALTH] = max_health;
    ps.stats[STAT_ARMOR] = armor;
    ps
}

#[test]
fn timer_actions_decay_overheal_from_125_to_100_over_25_seconds() {
    let mut ps = living_player(125, 100, 50);
    let mut timers = ClientTimers::default();

    // Advance 25 seconds using 50ms steps (500 ticks).
    for _ in 0..500 {
        client_timer_actions(&mut ps, &mut timers, 50);
    }

    assert_eq!(
        ps.stats[STAT_HEALTH], 100,
        "health should decay by 1/s from 125 down to max_health (100)"
    );
    assert_eq!(
        ps.stats[STAT_ARMOR], 50,
        "armor at or below max_health must not decay"
    );
    assert_eq!(
        timers.time_residual, 0,
        "exact 25000ms elapsed leaves zero residual"
    );

    // Extra 10 seconds must not decay health below max_health.
    client_timer_actions(&mut ps, &mut timers, 10_000);
    assert_eq!(
        ps.stats[STAT_HEALTH], 100,
        "health must stop decaying at max_health"
    );
}

#[test]
fn timer_actions_decay_armor_above_max_health() {
    let mut ps = living_player(100, 100, 150);
    let mut timers = ClientTimers::default();

    // 49.9s -> 49 decays (150 -> 101), residual 900ms.
    client_timer_actions(&mut ps, &mut timers, 49_900);
    assert_eq!(
        ps.stats[STAT_ARMOR], 101,
        "49 ticks should reduce armor from 150 to 101"
    );
    assert_eq!(
        timers.time_residual, 900,
        "remaining 900ms should be retained in time_residual"
    );

    // Next 100ms crosses 1000ms threshold -> 100.
    client_timer_actions(&mut ps, &mut timers, 100);
    assert_eq!(
        ps.stats[STAT_ARMOR], 100,
        "50th tick should bring armor to max_health"
    );

    // Further ticks do not drop armor below max_health.
    client_timer_actions(&mut ps, &mut timers, 5_000);
    assert_eq!(
        ps.stats[STAT_ARMOR], 100,
        "armor must not decay below max_health"
    );
}

#[test]
fn timer_actions_pw_regen_heals_fast_below_max_and_slow_up_to_200() {
    let mut ps = living_player(50, 100, 120);
    ps.powerups[PW_REGEN] = 60_000;
    let mut timers = ClientTimers::default();

    // Below max_health (100): +15/s => 50 -> 65 -> 80 -> 95 -> 110.
    let below_max_expected = [65, 80, 95, 110];
    for expected in below_max_expected {
        client_timer_actions(&mut ps, &mut timers, 1000);
        assert_eq!(
            ps.stats[STAT_HEALTH], expected,
            "PW_REGEN below max_health should add +15/s up to 1.1*max"
        );
        assert_eq!(
            ps.external_event & !0x300,
            EV_POWERUP_REGEN,
            "healing tick should emit EV_POWERUP_REGEN"
        );
    }

    // Soft cap verification: 99 + 15 = 114, clamped to trunc(100 * 1.1) = 110.
    let mut cap_ps = living_player(99, 100, 0);
    cap_ps.powerups[PW_REGEN] = 60_000;
    let mut cap_timers = ClientTimers::default();
    client_timer_actions(&mut cap_ps, &mut cap_timers, 1000);
    assert_eq!(
        cap_ps.stats[STAT_HEALTH], 110,
        "PW_REGEN burst from 99 must clamp to max_health * 1.1 (110)"
    );

    // From 110 up to 200 (2 * max_health): +5/s takes 18 ticks.
    for tick in 1..=18 {
        client_timer_actions(&mut ps, &mut timers, 1000);
        assert_eq!(
            ps.stats[STAT_HEALTH],
            110 + tick * 5,
            "PW_REGEN above max_health should add +5/s"
        );
    }
    assert_eq!(
        ps.stats[STAT_HEALTH], 200,
        "PW_REGEN should reach 2 * max_health (200)"
    );

    // Armor still decayed during those 4 + 18 = 22 ticks: 120 -> 100 (capped at max_health).
    assert_eq!(
        ps.stats[STAT_ARMOR], 100,
        "armor above max_health still decays even with PW_REGEN active"
    );

    // At 200 health, further ticks do not exceed 200 or emit regen events.
    ps.external_event = 0;
    client_timer_actions(&mut ps, &mut timers, 3000);
    assert_eq!(
        ps.stats[STAT_HEALTH], 200,
        "PW_REGEN must cap at 2 * max_health"
    );
    assert_eq!(
        ps.external_event, 0,
        "no EV_POWERUP_REGEN emitted once already at 2 * max_health"
    );

    // Non-positive msec is ignored.
    client_timer_actions(&mut ps, &mut timers, 0);
    client_timer_actions(&mut ps, &mut timers, -500);
    assert_eq!(
        timers.time_residual, 0,
        "non-positive msec must not alter time_residual"
    );
}

#[test]
fn world_effects_drowning_after_12_seconds_escalates_and_resets_on_surface() {
    let mut ps = living_player(100, 100, 100);
    let mut timers = ClientTimers::new(1000);

    // Standing dry at t=1000 sets air_out_finished = 13_000.
    let dry = world_effects(&mut ps, &mut timers, 0, 0, 1000);
    assert!(!dry.has_damage(), "dry frame deals no damage");
    assert_eq!(
        timers.air_out_finished,
        1000 + AIR_OUT_INITIAL_MS,
        "dry air timer should be now_ms + 12000"
    );

    // Submerged at t=13_000 (exact boundary: airOutTime < level.time is false).
    let boundary = world_effects(&mut ps, &mut timers, 3, CONTENTS_WATER, 13_000);
    assert_eq!(
        boundary.damage, 0,
        "no drowning at exact 12000ms boundary before airOutTime < now_ms"
    );

    // Drowning ticks every 1000ms after 12s: damage escalates 4, 6, 8, 10, 12, 14, 15, 15.
    let expected_ticks = [4, 6, 8, 10, 12, 14, 15, 15];
    for (idx, &expected_dmg) in expected_ticks.iter().enumerate() {
        let tick_i32 = i32::try_from(idx).expect("small tick count");
        let now = 13_001 + tick_i32 * 1000;
        let dmg = world_effects(&mut ps, &mut timers, 3, CONTENTS_WATER, now);
        assert_eq!(
            dmg.damage, expected_dmg,
            "drowning tick {idx} damage mismatch"
        );
        assert_eq!(
            dmg.drown_damage, expected_dmg,
            "drown_damage component mismatch"
        );
        assert_eq!(
            dmg.means_of_death, MOD_WATER,
            "drowning must report MOD_WATER"
        );
        assert_eq!(
            dmg.dflags, DAMAGE_NO_ARMOR,
            "drowning must bypass armor via DAMAGE_NO_ARMOR"
        );
    }

    // Surfacing resets breath to now + 12s and drown_damage back to 2.
    let surfaced = world_effects(&mut ps, &mut timers, 1, CONTENTS_WATER, 25_000);
    assert_eq!(surfaced.damage, 0, "surfacing deals no drowning damage");
    assert_eq!(
        timers.air_out_finished, 37_000,
        "surfacing should reset air_out_finished to now + 12000"
    );
    assert_eq!(
        timers.drown_damage, 2,
        "surfacing should reset drown_damage baseline to 2"
    );
}

#[test]
fn world_effects_lava_and_slime_scale_by_waterlevel() {
    for level in 1..=3 {
        let mut ps = living_player(100, 100, 0);
        let mut timers = ClientTimers::new(5000);

        let lava = world_effects(&mut ps, &mut timers, level, CONTENTS_LAVA, 5000);
        assert_eq!(
            lava.damage,
            30 * level,
            "lava damage must equal 30 * waterlevel"
        );
        assert_eq!(lava.lava_damage, 30 * level, "lava_damage component");
        assert_eq!(lava.slime_damage, 0, "slime_damage must be 0 in pure lava");
        assert_eq!(lava.means_of_death, MOD_LAVA, "lava MOD_LAVA");
        assert_eq!(lava.dflags, 0, "lava does not set DAMAGE_NO_ARMOR");
        assert!(
            !lava.battlesuit_protected,
            "no battlesuit active during lava test"
        );

        let slime = world_effects(&mut ps, &mut timers, level, CONTENTS_SLIME, 5000);
        assert_eq!(
            slime.damage,
            10 * level,
            "slime damage must equal 10 * waterlevel"
        );
        assert_eq!(slime.slime_damage, 10 * level, "slime_damage component");
        assert_eq!(slime.lava_damage, 0, "lava_damage must be 0 in pure slime");
        assert_eq!(slime.means_of_death, MOD_SLIME, "slime MOD_SLIME");
        assert_eq!(slime.dflags, 0, "slime does not set DAMAGE_NO_ARMOR");
    }
}

#[test]
fn world_effects_battlesuit_noclip_and_dead_protection() {
    let mut ps = living_player(100, 100, 0);
    ps.powerups[PW_BATTLESUIT] = 20_000;
    let mut timers = ClientTimers::new(0);

    // Submerged in lava at t=15_000 with active battlesuit: no drowning, no lava damage.
    let shielded = world_effects(&mut ps, &mut timers, 3, CONTENTS_LAVA, 15_000);
    assert_eq!(
        shielded.damage, 0,
        "PW_BATTLESUIT must block both drowning and lava damage"
    );
    assert!(
        shielded.battlesuit_protected,
        "battlesuit_protected must be true in lava"
    );
    assert_eq!(
        timers.air_out_finished,
        15_000 + AIR_OUT_BATTLESUIT_MS,
        "battlesuit underwater should refresh air_out_finished to now + 10000"
    );
    assert_eq!(
        ps.external_event & !0x300,
        EV_POWERUP_BATTLESUIT,
        "battlesuit lava protection should emit EV_POWERUP_BATTLESUIT"
    );

    // Once battlesuit expires (powerups[PW_BATTLESUIT] == now_ms -> not > now_ms), lava hurts.
    let expired = world_effects(&mut ps, &mut timers, 2, CONTENTS_LAVA, 20_000);
    assert_eq!(
        expired.damage, 60,
        "expired battlesuit must no longer block lava damage"
    );
    assert!(
        !expired.battlesuit_protected,
        "expired battlesuit must report battlesuit_protected = false"
    );

    // Noclip clients ignore drowning and lava/slime.
    ps.pm_type = PM_NOCLIP;
    let noclip = world_effects(&mut ps, &mut timers, 3, CONTENTS_LAVA, 25_000);
    assert_eq!(noclip.damage, 0, "PM_NOCLIP must not take world damage");
    assert_eq!(
        noclip.means_of_death, MOD_UNKNOWN,
        "PM_NOCLIP leaves MOD_UNKNOWN"
    );
    assert_eq!(
        timers.air_out_finished,
        25_000 + AIR_OUT_INITIAL_MS,
        "PM_NOCLIP refreshes air_out_finished"
    );

    // Dead players take no lava/slime damage.
    ps.pm_type = PM_DEAD;
    ps.stats[STAT_HEALTH] = 0;
    let dead = world_effects(&mut ps, &mut timers, 3, CONTENTS_SLIME, 26_000);
    assert_eq!(dead.damage, 0, "dead player takes no slime damage");
}

#[test]
fn process_client_events_handles_falls_weapon_medkit_teleporter_and_misc() {
    let mut ps = living_player(40, 100, 0);
    ps.weapon = i32::try_from(WP_ROCKET_LAUNCHER).expect("small weapon id");
    let mut old_seq = 0;

    // Pair 1: EV_FALL_MEDIUM (5) and EV_FALL_FAR (10).
    bg_add_predictable_event_to_playerstate(EV_FALL_MEDIUM, 0, &mut ps);
    bg_add_predictable_event_to_playerstate(EV_FALL_FAR | EV_EVENT_BIT1, 0, &mut ps);
    let effects = process_client_events(&mut ps, &mut old_seq);
    assert_eq!(
        effects,
        vec![
            PlayerEventEffect::FallDamage(5),
            PlayerEventEffect::FallDamage(10),
        ],
        "medium and far falls must extract 5 and 10 damage"
    );
    assert_eq!(old_seq, 2, "old_event_sequence must advance to 2");

    // Re-running with no new events produces an empty Vec.
    assert!(
        process_client_events(&mut ps, &mut old_seq).is_empty(),
        "already-consumed events must not be emitted twice"
    );

    // Pair 2: EV_FIRE_WEAPON and EV_USE_ITEM2 (medkit restores health to max_health + 25).
    bg_add_predictable_event_to_playerstate(EV_FIRE_WEAPON, 0, &mut ps);
    bg_add_predictable_event_to_playerstate(EV_USE_ITEM2, 0, &mut ps);
    let effects = process_client_events(&mut ps, &mut old_seq);
    assert_eq!(
        effects,
        vec![
            PlayerEventEffect::FireWeapon(
                i32::try_from(WP_ROCKET_LAUNCHER).expect("small weapon id")
            ),
            PlayerEventEffect::UseMedkit,
        ],
        "fire weapon and medkit events must be extracted"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 125,
        "medkit must restore health to STAT_MAX_HEALTH + 25"
    );

    // Pair 3: EV_USE_ITEM1 (teleporter) and EV_JUMP_PAD.
    bg_add_predictable_event_to_playerstate(EV_USE_ITEM1, 0, &mut ps);
    bg_add_predictable_event_to_playerstate(EV_JUMP_PAD, 0, &mut ps);
    let effects = process_client_events(&mut ps, &mut old_seq);
    assert_eq!(
        effects,
        vec![PlayerEventEffect::UseTeleporter, PlayerEventEffect::JumpPad],
        "teleporter and jump pad events must be extracted"
    );

    // Pair 4: Footstep variants and taunt variants.
    for ev in [EV_FOOTSTEP, EV_FOOTSTEP_METAL, EV_FOOTSPLASH, EV_FOOTWADE] {
        bg_add_predictable_event_to_playerstate(ev, 0, &mut ps);
        let eff = process_client_events(&mut ps, &mut old_seq);
        assert_eq!(
            eff,
            vec![PlayerEventEffect::Footstep],
            "footstep variant {ev} must map to Footstep"
        );
    }

    for ev in [EV_TAUNT, EV_TAUNT_YES, EV_TAUNT_PATROL] {
        bg_add_predictable_event_to_playerstate(ev, 0, &mut ps);
        let eff = process_client_events(&mut ps, &mut old_seq);
        assert_eq!(
            eff,
            vec![PlayerEventEffect::Taunt],
            "taunt variant {ev} must map to Taunt"
        );
    }

    // Ring buffer overflow clamping: push 4 events before draining -> only last 2 survive.
    bg_add_predictable_event_to_playerstate(EV_FALL_MEDIUM, 0, &mut ps);
    bg_add_predictable_event_to_playerstate(EV_FALL_FAR, 0, &mut ps);
    bg_add_predictable_event_to_playerstate(EV_JUMP_PAD, 0, &mut ps);
    bg_add_predictable_event_to_playerstate(EV_TAUNT, 0, &mut ps);
    let overflow = process_client_events(&mut ps, &mut old_seq);
    assert_eq!(
        overflow,
        vec![PlayerEventEffect::JumpPad, PlayerEventEffect::Taunt],
        "only the latest MAX_PS_EVENTS (2) events survive ring overwrite"
    );
}

#[test]
fn client_think_real_drives_pmove_on_synthetic_floor_and_extracts_effects() {
    let mut host = FloorHost::flat(0.0);
    let mut ps = living_player(125, 100, 0);
    ps.origin = [0.0, 0.0, 24.0];
    ps.command_time = 1000;
    ps.weapon = i32::try_from(WP_ROCKET_LAUNCHER).expect("small weapon id");
    ps.weaponstate = WEAPON_READY;
    ps.stats[STAT_WEAPONS] = 1 << WP_ROCKET_LAUNCHER;
    ps.ammo[WP_ROCKET_LAUNCHER] = 10;
    let mut timers = ClientTimers::new(1000);

    // 1. Speedhack server_time clamped to now_ms + 200; stale command skipped.
    let stale_cmd = UserCmd {
        server_time: 900,
        ..UserCmd::default()
    };
    let skipped = client_think_real(&mut ps, stale_cmd, &mut timers, &mut host, 1000);
    assert_eq!(skipped.msec, 0, "stale command must be skipped");
    assert_eq!(
        ps.command_time, 1000,
        "skipped command must not advance command_time"
    );

    // 2. Run forward & fire weapon across 20 frames (1000ms total) on the floor.
    let mut saw_fire = false;
    let mut saw_footstep = false;
    let mut now = 1000;
    for step in 0..20 {
        now += 50;
        let cmd = UserCmd {
            server_time: now,
            forward_move: 127,
            buttons: if step == 0 { BUTTON_ATTACK } else { 0 },
            weapon: u8::try_from(WP_ROCKET_LAUNCHER).expect("small weapon id"),
            ..UserCmd::default()
        };
        let outcome = client_think_real(&mut ps, cmd, &mut timers, &mut host, now);
        assert_eq!(outcome.msec, 50, "each 50ms frame should report msec = 50");
        assert_eq!(
            outcome.clamped_server_time, now,
            "in-range server_time should not be clamped"
        );
        if outcome
            .effects
            .contains(&PlayerEventEffect::FireWeapon(ps.weapon))
        {
            saw_fire = true;
        }
        if outcome.effects.contains(&PlayerEventEffect::Footstep) {
            saw_footstep = true;
        }
    }

    assert!(
        ps.origin[0] > 100.0,
        "running forward for 1s on synthetic floor must advance +X origin, got {}",
        ps.origin[0]
    );
    assert_eq!(
        ps.ground_entity_num, ENTITYNUM_WORLD,
        "player must remain grounded on synthetic floor"
    );
    assert!(saw_fire, "BUTTON_ATTACK frame must emit FireWeapon effect");
    assert_eq!(
        ps.ammo[WP_ROCKET_LAUNCHER], 9,
        "firing rocket launcher must consume 1 ammo"
    );
    assert!(
        saw_footstep,
        "running for 1s on floor must emit at least one Footstep effect"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 124,
        "1000ms of client_think_real frames must tick overheal decay 125 -> 124"
    );

    // 3. Speedhack server_time far in the future clamps to now + 200.
    let future_cmd = UserCmd {
        server_time: now + 5000,
        forward_move: 127,
        weapon: u8::try_from(WP_ROCKET_LAUNCHER).expect("small weapon id"),
        ..UserCmd::default()
    };
    let clamped = client_think_real(&mut ps, future_cmd, &mut timers, &mut host, now);
    assert_eq!(
        clamped.clamped_server_time,
        now + 200,
        "server_time ahead of now_ms + 200 must clamp"
    );
    assert_eq!(clamped.msec, 200, "msec must clamp to 200");

    // 4. Heavily lagged server_time clamps upward to now_ms - 1000.
    let mut lag_ps = living_player(100, 100, 0);
    lag_ps.origin = [0.0, 0.0, 24.0];
    lag_ps.command_time = 1000;
    let mut lag_timers = ClientTimers::new(1000);
    let lagged_cmd = UserCmd {
        server_time: 1500,
        ..UserCmd::default()
    };
    let lagged = client_think_real(&mut lag_ps, lagged_cmd, &mut lag_timers, &mut host, 5000);
    assert_eq!(
        lagged.clamped_server_time, 4000,
        "server_time behind now_ms - 1000 must clamp up to now_ms - 1000"
    );
    assert_eq!(lagged.msec, 200, "large frame delta must cap msec at 200");
}

#[test]
fn client_think_real_emits_fall_damage_medkit_taunt_and_haste_speed() {
    let mut host = FloorHost::flat(0.0);

    // High-velocity impact onto floor at z=0 -> EV_FALL_FAR -> FallDamage(10).
    let mut ps = living_player(100, 100, 0);
    ps.origin = [0.0, 0.0, 30.0];
    ps.velocity = [0.0, 0.0, -900.0];
    ps.command_time = 2000;
    ps.powerups[PW_HASTE] = 10_000;
    let mut timers = ClientTimers::new(2000);

    let cmd = UserCmd {
        server_time: 2050,
        ..UserCmd::default()
    };
    let outcome = client_think_real(&mut ps, cmd, &mut timers, &mut host, 2050);
    assert!(
        outcome.effects.contains(&PlayerEventEffect::FallDamage(10)),
        "landing at -900 u/s must emit FallDamage(10), got {:?}",
        outcome.effects
    );
    assert_eq!(
        ps.speed, 416,
        "PW_HASTE must set ps.speed to trunc(320 * 1.3) = 416"
    );

    // Running a second frame with PW_HASTE must keep ps.speed at 416 (no compounding).
    let cmd2 = UserCmd {
        server_time: 2100,
        buttons: BUTTON_GESTURE,
        ..UserCmd::default()
    };
    let outcome2 = client_think_real(&mut ps, cmd2, &mut timers, &mut host, 2100);
    assert_eq!(
        ps.speed, 416,
        "PW_HASTE speed must not compound across frames"
    );
    assert!(
        outcome2.effects.contains(&PlayerEventEffect::Taunt),
        "BUTTON_GESTURE must emit Taunt effect, got {:?}",
        outcome2.effects
    );

    // Using a holdable medkit via BUTTON_USE_HOLDABLE heals to max_health + 25.
    let medkit_idx = bg_itemlist()
        .iter()
        .position(|item| {
            item.gi_type == IT_HOLDABLE
                && item.gi_tag == i32::try_from(HI_MEDKIT).expect("small HI_MEDKIT")
        })
        .expect("medkit exists in bg_itemlist");
    ps.stats[STAT_HEALTH] = 55;
    ps.stats[STAT_HOLDABLE_ITEM] = i32::try_from(medkit_idx).expect("small item index");
    let med_cmd = UserCmd {
        server_time: 2150,
        buttons: BUTTON_USE_HOLDABLE,
        ..UserCmd::default()
    };
    let med_outcome = client_think_real(&mut ps, med_cmd, &mut timers, &mut host, 2150);
    assert!(
        med_outcome.effects.contains(&PlayerEventEffect::UseMedkit),
        "using medkit holdable must emit UseMedkit, got {:?}",
        med_outcome.effects
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], 125,
        "medkit use via client_think_real must restore health to 125"
    );
    assert_eq!(
        ps.stats[STAT_HOLDABLE_ITEM], 0,
        "medkit holdable slot must be cleared after use"
    );
}

#[test]
fn client_think_real_water_reporting_feeds_world_effects() {
    let mut host = FloorHost::with_fluid(0.0, 100.0, CONTENTS_LAVA);
    let mut ps = living_player(100, 100, 0);
    ps.origin = [0.0, 0.0, 24.0];
    ps.command_time = 5000;
    let mut timers = ClientTimers::new(5000);

    let cmd = UserCmd {
        server_time: 5050,
        ..UserCmd::default()
    };
    let outcome = client_think_real(&mut ps, cmd, &mut timers, &mut host, 5050);
    assert_eq!(
        outcome.waterlevel, 3,
        "player submerged below water_z=100 must report waterlevel=3"
    );
    assert_eq!(
        outcome.watertype, CONTENTS_LAVA,
        "fluid contents must propagate into ClientThinkOutcome"
    );

    let env = world_effects(
        &mut ps,
        &mut timers,
        outcome.waterlevel,
        outcome.watertype,
        5050,
    );
    assert_eq!(
        env.damage, 90,
        "waterlevel 3 lava from pmove must deal 90 damage in world_effects"
    );
    assert_eq!(env.means_of_death, MOD_LAVA, "lava MOD_LAVA");
}

#[test]
fn parse_client_command_chat_and_gameplay_commands() {
    let cases: [(&[&str], ClientCommand, &str); 9] = [
        (&["kill"], ClientCommand::Kill, "kill command"),
        (
            &["KILL"],
            ClientCommand::Kill,
            "case-insensitive KILL command",
        ),
        (
            &["say", "good", "game\nfolks\r!"],
            ClientCommand::Say("good game folks !".to_owned()),
            "say joins args and replaces CR/LF with spaces",
        ),
        (
            &["SAY_TEAM", "quad", "in", "10"],
            ClientCommand::SayTeam("quad in 10".to_owned()),
            "say_team joins args case-insensitively",
        ),
        (
            &["tell", "2", "watch", "mid\nnow"],
            ClientCommand::Tell {
                target: "2".to_owned(),
                text: "watch mid now".to_owned(),
            },
            "tell extracts target and sanitized body",
        ),
        (
            &["team", "red"],
            ClientCommand::Team("red".to_owned()),
            "team with argument",
        ),
        (
            &["team"],
            ClientCommand::Team(String::new()),
            "team query without argument",
        ),
        (&["Score"], ClientCommand::Score, "score command"),
        (
            &["give", "Rocket", "Launcher"],
            ClientCommand::Give("Rocket Launcher".to_owned()),
            "give joins multi-word item name",
        ),
    ];

    for (argv, expected, label) in cases {
        assert_eq!(parse_client_command(argv), expected, "{label}");
    }
}

#[test]
fn parse_client_command_cheats_votes_spectator_and_unknown() {
    let cases: [(&[&str], ClientCommand, &str); 14] = [
        (&["god"], ClientCommand::God, "god command"),
        (&["noclip"], ClientCommand::Noclip, "noclip command"),
        (&["NoTarget"], ClientCommand::Notarget, "notarget command"),
        (
            &["callvote", "map", "q3dm17"],
            ClientCommand::CallVote("map q3dm17".to_owned()),
            "callvote concatenates vote target and argument",
        ),
        (
            &["vote", "yes"],
            ClientCommand::Vote(VoteChoice::Yes),
            "vote yes",
        ),
        (
            &["vote", "Y"],
            ClientCommand::Vote(VoteChoice::Yes),
            "vote Y",
        ),
        (
            &["vote", "1"],
            ClientCommand::Vote(VoteChoice::Yes),
            "vote 1",
        ),
        (
            &["vote", "no"],
            ClientCommand::Vote(VoteChoice::No),
            "vote no",
        ),
        (
            &["vote", "0"],
            ClientCommand::Vote(VoteChoice::No),
            "vote 0",
        ),
        (
            &["vote"],
            ClientCommand::Vote(VoteChoice::No),
            "vote missing arg defaults to No",
        ),
        (
            &["follownext"],
            ClientCommand::FollowNext,
            "follownext command",
        ),
        (
            &["FOLLOWPREV"],
            ClientCommand::FollowPrev,
            "followprev command",
        ),
        (
            &["bogus", "arg"],
            ClientCommand::Unknown("bogus".to_owned()),
            "unknown command preserves original command token",
        ),
        (
            &[],
            ClientCommand::Unknown(String::new()),
            "empty argv yields Unknown empty string",
        ),
    ];

    for (argv, expected, label) in cases {
        assert_eq!(parse_client_command(argv), expected, "{label}");
    }
}

#[test]
fn sanitize_string_and_concat_args_and_callvote_validation() {
    assert_eq!(
        sanitize_string("^1Sarge^7"),
        "sarge",
        "strips Q3 color escapes and lowercases"
    );
    assert_eq!(
        sanitize_string("^2Major\x07\n\r\t ^aPlayer\x7f!"),
        "major player!",
        "strips color codes and control characters while keeping spaces and punctuation"
    );
    assert_eq!(
        sanitize_string("\x1b1Visor\x1b"),
        "visor",
        "strips legacy ESC escape pairs safely even at end of string"
    );
    assert_eq!(
        sanitize_string("Keep^ Caret^"),
        "keep^ caret^",
        "preserves carets not followed by alphanumeric color code"
    );
    assert_eq!(sanitize_string(""), "", "empty string stays empty");

    // ConcatArgs stops before MAX_STRING_CHARS - 1.
    let big_token = "a".repeat(600);
    let joined = concat_args(&["cmd", &big_token, &big_token], 1);
    assert!(
        joined.len() < MAX_STRING_CHARS,
        "concat_args must stay strictly below MAX_STRING_CHARS"
    );
    assert_eq!(
        joined,
        format!("{big_token} "),
        "second 600-byte token would overflow 1023 bytes and must be omitted like C ConcatArgs"
    );

    // Callvote validation matches Cmd_CallVote_f allowlist & separator blocking.
    assert!(
        is_valid_callvote("map q3dm17"),
        "map vote should be accepted"
    );
    assert!(
        is_valid_callvote("MAP_RESTART"),
        "vote command check should be case-insensitive"
    );
    assert!(
        !is_valid_callvote("map q3dm17; quit"),
        "semicolon separator must be rejected"
    );
    assert!(
        !is_valid_callvote("kick player\nquit"),
        "newline separator must be rejected"
    );
    assert!(
        !is_valid_callvote("sv_cheats 1"),
        "non-whitelisted vote command must be rejected"
    );
}

#[test]
fn damage_feedback_and_expire_powerups_match_q3() {
    let mut ps = living_player(80, 100, 50);
    ps.powerups[PW_QUAD] = 5000;
    ps.powerups[PW_REGEN] = 15_000;
    expire_powerups(&mut ps, 10_000);
    assert_eq!(
        ps.powerups[PW_QUAD], 0,
        "powerup ending before now_ms must expire"
    );
    assert_eq!(
        ps.powerups[PW_REGEN], 15_000,
        "powerup ending after now_ms must remain active"
    );

    // World damage feedback (zero damage_from -> 255/255 pitch/yaw).
    let mut timers = ClientTimers::new(1000);
    timers.damage_blood = 30;
    timers.damage_armor = 40;
    timers.damage_knockback = 25;
    timers.damage_from = [0.0; 3];
    damage_feedback(&mut ps, &mut timers, 1000, 0);
    assert_eq!(ps.damage_count, 70, "damage_count = blood + armor");
    assert_eq!(ps.damage_pitch, 255, "world damage pitch sentinel 255");
    assert_eq!(ps.damage_yaw, 255, "world damage yaw sentinel 255");
    assert_eq!(ps.damage_event, 1, "pain increments damage_event");
    assert_eq!(
        ps.external_event & !0x300,
        EV_PAIN,
        "pain emits EV_PAIN external event"
    );
    assert_eq!(
        timers.damage_blood, 0,
        "damage_blood cleared after feedback"
    );
    assert_eq!(
        timers.damage_armor, 0,
        "damage_armor cleared after feedback"
    );
    assert_eq!(
        timers.damage_knockback, 0,
        "damage_knockback cleared after feedback"
    );

    // Godmode suppresses pain event while still updating clamped damage_count.
    timers.damage_blood = 400;
    timers.damage_from = [1.0, 0.0, 0.0];
    damage_feedback(&mut ps, &mut timers, 3000, FL_GODMODE);
    assert_eq!(ps.damage_count, 255, "damage_count clamps at 255");
    assert_eq!(
        ps.damage_event, 1,
        "FL_GODMODE suppresses pain sound / damage_event increment"
    );
}
