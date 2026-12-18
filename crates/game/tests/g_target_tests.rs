//! Unit and real-asset tests for `ioq3_game::g_target` (`code/game/g_target.c`
//! and `code/game/g_misc.c`).

use std::path::Path;

use ioq3_game::bg_misc::{TR_GRAVITY, TR_LINEAR};
use ioq3_game::bg_public::{
    CS_LOCATIONS, EF_BOUNCE_HALF, EF_DEAD, EF_TELEPORT_BIT, ET_BEAM, ET_MISSILE, ET_PORTAL,
    ET_SPEAKER, EV_EVENT_BITS, EV_FIRE_WEAPON, MOD_TARGET_LASER, PERS_SCORE, PERS_TEAM, PM_DEAD,
    PM_NORMAL, PMF_TIME_KNOCKBACK, PW_BLUEFLAG, PW_FLIGHT, PW_NEUTRALFLAG, PW_QUAD, PW_REDFLAG,
    STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH, STAT_WEAPONS, TEAM_BLUE, TEAM_FREE, TEAM_RED,
    WP_GRENADE_LAUNCHER, WP_PLASMAGUN, WP_ROCKET_LAUNCHER,
};
use ioq3_game::g_spawn::{SpawnVars, parse_entity_lump};
use ioq3_game::g_target::{
    DAMAGE_NO_KNOCKBACK, FRAMETIME, PORTAL_CAMERA_FAST_ROTATE, PORTAL_CAMERA_NO_SWING,
    PORTAL_CAMERA_SLOW_ROTATE, PORTAL_ROTATE_SPEED_FAST, PORTAL_ROTATE_SPEED_SLOW, PortalPair,
    PrintScope, TARGET_KILL_MIN_HEALTH, TARGET_LASER_START_ON, TARGET_PRINT_BLUE_TEAM,
    TARGET_PRINT_PRIVATE, TARGET_PRINT_RED_TEAM, TARGET_RELAY_BLUE_ONLY, TARGET_RELAY_RANDOM,
    TARGET_RELAY_RED_ONLY, TARGET_SPEAKER_ACTIVATOR, TARGET_SPEAKER_GLOBAL,
    TARGET_SPEAKER_LOOPED_OFF, TARGET_SPEAKER_LOOPED_ON, TargetEffect, TargetKind,
    init_misc_portal_camera, init_misc_portal_surface, init_shooter_grenade, init_shooter_plasma,
    init_shooter_rocket, init_target_delay, init_target_score, init_target_speaker,
    link_target_locations, locate_camera, removed_flag_team, resolve_portal_pairs,
    resolve_relay_targets, shooter_spread_from_degrees, spawn_target_entities, spawn_target_entity,
    start_target_laser, target_laser_think, think_target_delay, use_target_entity,
};
use ioq3_game::g_trigger::{TELEPORT_HOLD_TIME_MS, TELEPORT_PUSH_SPEED};
use ioq3_game::g_utils::GEntity;
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, dir_to_byte, dot_product, vector_length, vector_normalize, vector_subtract,
};

fn fresh_player(health: i32, team: i32) -> PlayerState {
    let mut ps = PlayerState {
        pm_type: PM_NORMAL,
        origin: [10.0, 20.0, 30.0],
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = health;
    ps.stats[STAT_MAX_HEALTH] = 100;
    ps.persistant[PERS_TEAM] = team;
    ps
}

fn approx(a: f32, b: f32, eps: f32, label: &str) {
    assert!(
        (a - b).abs() <= eps,
        "{label}: expected {b} +/- {eps}, got {a}"
    );
}

fn approx_vec(a: [f32; 3], b: [f32; 3], eps: f32, label: &str) {
    for i in 0..3 {
        assert!(
            (a[i] - b[i]).abs() <= eps,
            "{label}[{i}]: expected {} +/- {eps}, got {}",
            b[i],
            a[i]
        );
    }
}

#[test]
fn target_kind_roundtrip_and_case_insensitivity() {
    let all = [
        TargetKind::Give,
        TargetKind::RemovePowerups,
        TargetKind::Delay,
        TargetKind::Score,
        TargetKind::Print,
        TargetKind::Speaker,
        TargetKind::Laser,
        TargetKind::Teleporter,
        TargetKind::Relay,
        TargetKind::Kill,
        TargetKind::Position,
        TargetKind::Location,
        TargetKind::MiscTeleporterDest,
        TargetKind::MiscModel,
        TargetKind::MiscPortalSurface,
        TargetKind::MiscPortalCamera,
        TargetKind::ShooterRocket,
        TargetKind::ShooterPlasma,
        TargetKind::ShooterGrenade,
    ];

    for kind in all {
        let name = kind.classname();
        assert_eq!(
            TargetKind::from_classname(name),
            Some(kind),
            "exact classname roundtrip for {name}"
        );
        assert_eq!(
            TargetKind::from_classname(&name.to_ascii_uppercase()),
            Some(kind),
            "uppercase classname roundtrip for {name}"
        );
    }
    assert_eq!(
        TargetKind::from_classname("func_door"),
        None,
        "non-target classname returns None"
    );
}

#[test]
fn target_give_grants_targeted_items_and_skips_non_items() {
    let mut giver = GEntity {
        inuse: true,
        classname: "target_give".to_owned(),
        target: "kit_a".to_owned(),
        ..GEntity::default()
    };
    let rl = GEntity {
        inuse: true,
        classname: "weapon_rocketlauncher".to_owned(),
        targetname: "kit_a".to_owned(),
        ..GEntity::default()
    };
    let red_armor = GEntity {
        inuse: true,
        classname: "item_armor_body".to_owned(),
        targetname: "KIT_A".to_owned(),
        ..GEntity::default()
    };
    let non_item = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "kit_a".to_owned(),
        ..GEntity::default()
    };

    let all = [rl, non_item, red_armor];
    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 101;

    let effects = use_target_entity(&mut giver, &all, &mut ps, 1000, &mut seed);
    assert_eq!(
        effects,
        vec![TargetEffect::GiveItems(vec![
            "weapon_rocketlauncher".to_owned(),
            "item_armor_body".to_owned(),
        ])],
        "target_give collects only item targets"
    );
    assert_ne!(
        ps.stats[STAT_WEAPONS] & (1 << WP_ROCKET_LAUNCHER),
        0,
        "rocket launcher granted to activator"
    );
    assert_eq!(
        ps.ammo[WP_ROCKET_LAUNCHER], 10,
        "rocket launcher default ammo granted"
    );
    assert_eq!(ps.stats[STAT_ARMOR], 100, "red armor granted to activator");
}

#[test]
fn target_remove_powerups_clears_all_powerups_and_identifies_flags() {
    let mut ent = GEntity {
        inuse: true,
        classname: "target_remove_powerups".to_owned(),
        ..GEntity::default()
    };
    let mut ps = fresh_player(100, TEAM_RED);
    ps.powerups[PW_QUAD] = 30_000;
    ps.powerups[PW_FLIGHT] = 25_000;
    ps.powerups[PW_REDFLAG] = 1;
    assert_eq!(
        removed_flag_team(&ps),
        Some(TEAM_RED),
        "detects carried red flag before removal"
    );

    let mut seed = 7;
    let effects = use_target_entity(&mut ent, &[], &mut ps, 2000, &mut seed);
    assert_eq!(
        effects,
        vec![TargetEffect::RemovePowerups],
        "emits RemovePowerups effect"
    );
    assert_eq!(ps.powerups, [0; 16], "all powerups cleared");
    assert_eq!(removed_flag_team(&ps), None, "no flag after removal");

    ps.powerups[PW_BLUEFLAG] = 1;
    assert_eq!(
        removed_flag_team(&ps),
        Some(TEAM_BLUE),
        "detects carried blue flag"
    );
    ps.powerups[PW_BLUEFLAG] = 0;
    ps.powerups[PW_NEUTRALFLAG] = 1;
    assert_eq!(
        removed_flag_team(&ps),
        Some(TEAM_FREE),
        "detects carried neutral flag"
    );
}

#[test]
fn target_delay_wait_legacy_delay_and_random_variance() {
    // Legacy "delay" key takes precedence over "wait".
    let mut vars = SpawnVars::new();
    vars.insert("classname".to_owned(), "target_delay".to_owned());
    vars.insert("delay".to_owned(), "2.5".to_owned());
    vars.insert("wait".to_owned(), "9.0".to_owned());
    vars.insert("target".to_owned(), "door_open".to_owned());
    let mut legacy = spawn_target_entity(&vars, 0).expect("spawn target_delay");
    approx(legacy.wait, 2.5, 1e-5, "legacy delay key preferred");

    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 42;
    let effects = use_target_entity(&mut legacy, &[], &mut ps, 1000, &mut seed);
    assert_eq!(
        effects,
        vec![TargetEffect::ScheduleDelay {
            fire_at_ms: 3500,
            target: "door_open".to_owned(),
        }],
        "exact delay when random == 0"
    );
    assert_eq!(legacy.nextthink, 3500, "nextthink updated");
    assert_eq!(
        think_target_delay(&mut legacy, 3499),
        None,
        "delay does not fire early"
    );
    assert_eq!(
        think_target_delay(&mut legacy, 3500),
        Some(TargetEffect::FireTargets(vec!["door_open".to_owned()])),
        "delay fires at scheduled timestamp"
    );
    assert_eq!(legacy.nextthink, 0, "nextthink cleared after firing");

    // Default wait = 1.0 when neither delay nor wait is provided.
    let mut default_delay = GEntity {
        inuse: true,
        classname: "target_delay".to_owned(),
        target: "t_var".to_owned(),
        ..GEntity::default()
    };
    init_target_delay(&mut default_delay, &SpawnVars::new());
    approx(default_delay.wait, 1.0, 1e-5, "default wait is 1.0");

    // wait + crandom() * random variance spans within [wait - random, wait + random].
    default_delay.wait = 4.0;
    default_delay.random = 1.5;
    let mut min_fire = i32::MAX;
    let mut max_fire = i32::MIN;
    for _ in 0..64 {
        let out = use_target_entity(&mut default_delay, &[], &mut ps, 10_000, &mut seed);
        assert_eq!(out.len(), 1, "single ScheduleDelay emitted");
        let TargetEffect::ScheduleDelay { fire_at_ms, target } = &out[0] else {
            panic!("expected ScheduleDelay, got {:?}", out[0]);
        };
        assert_eq!(target, "t_var", "target preserved");
        assert!(
            (12_500..=15_500).contains(fire_at_ms),
            "fire_at_ms in 10000 + [2500, 5500], got {fire_at_ms}"
        );
        min_fire = min_fire.min(*fire_at_ms);
        max_fire = max_fire.max(*fire_at_ms);
    }
    assert!(
        max_fire > min_fire,
        "crandom variance produces differing fire times ({min_fire}..{max_fire})"
    );
}

#[test]
fn target_score_default_custom_and_negative() {
    let mut score_default = GEntity {
        inuse: true,
        classname: "target_score".to_owned(),
        count: 0,
        ..GEntity::default()
    };
    init_target_score(&mut score_default);
    assert_eq!(score_default.count, 1, "default target_score count is 1");

    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 1;
    assert_eq!(
        use_target_entity(&mut score_default, &[], &mut ps, 500, &mut seed),
        vec![TargetEffect::AddScore(1)],
        "default score adds 1"
    );
    assert_eq!(ps.persistant[PERS_SCORE], 1, "PERS_SCORE incremented to 1");

    let mut score_five = GEntity {
        inuse: true,
        classname: "target_score".to_owned(),
        count: 5,
        ..GEntity::default()
    };
    assert_eq!(
        use_target_entity(&mut score_five, &[], &mut ps, 600, &mut seed),
        vec![TargetEffect::AddScore(5)],
        "custom score adds 5"
    );
    assert_eq!(ps.persistant[PERS_SCORE], 6, "PERS_SCORE incremented to 6");

    let mut score_penalty = GEntity {
        inuse: true,
        classname: "target_score".to_owned(),
        count: -2,
        ..GEntity::default()
    };
    assert_eq!(
        use_target_entity(&mut score_penalty, &[], &mut ps, 700, &mut seed),
        vec![TargetEffect::AddScore(-2)],
        "negative score subtracts 2"
    );
    assert_eq!(ps.persistant[PERS_SCORE], 4, "PERS_SCORE reduced to 4");
}

#[test]
fn target_print_all_red_blue_both_and_private_scopes() {
    let mut ps = fresh_player(100, TEAM_RED);
    let mut seed = 11;

    let mut ent = GEntity {
        inuse: true,
        classname: "target_print".to_owned(),
        message: "Capture the flag!".to_owned(),
        spawnflags: 0,
        ..GEntity::default()
    };
    assert_eq!(
        use_target_entity(&mut ent, &[], &mut ps, 100, &mut seed),
        vec![TargetEffect::Print {
            scope: PrintScope::All,
            text: "Capture the flag!".to_owned(),
        }],
        "no spawnflags prints to All"
    );

    ent.spawnflags = TARGET_PRINT_RED_TEAM;
    assert_eq!(
        use_target_entity(&mut ent, &[], &mut ps, 200, &mut seed),
        vec![TargetEffect::Print {
            scope: PrintScope::RedTeam,
            text: "Capture the flag!".to_owned(),
        }],
        "bit 1 prints to RedTeam"
    );

    ent.spawnflags = TARGET_PRINT_BLUE_TEAM;
    assert_eq!(
        use_target_entity(&mut ent, &[], &mut ps, 300, &mut seed),
        vec![TargetEffect::Print {
            scope: PrintScope::BlueTeam,
            text: "Capture the flag!".to_owned(),
        }],
        "bit 2 prints to BlueTeam"
    );

    ent.spawnflags = TARGET_PRINT_RED_TEAM | TARGET_PRINT_BLUE_TEAM;
    assert_eq!(
        use_target_entity(&mut ent, &[], &mut ps, 400, &mut seed),
        vec![
            TargetEffect::Print {
                scope: PrintScope::RedTeam,
                text: "Capture the flag!".to_owned(),
            },
            TargetEffect::Print {
                scope: PrintScope::BlueTeam,
                text: "Capture the flag!".to_owned(),
            },
        ],
        "bits 1|2 print to both RedTeam and BlueTeam"
    );

    ent.spawnflags = TARGET_PRINT_PRIVATE | TARGET_PRINT_RED_TEAM;
    assert_eq!(
        use_target_entity(&mut ent, &[], &mut ps, 500, &mut seed),
        vec![TargetEffect::Print {
            scope: PrintScope::Private,
            text: "Capture the flag!".to_owned(),
        }],
        "bit 4 (private) takes precedence over team flags"
    );
}

#[test]
fn target_speaker_normal_global_and_activator_modes() {
    let mut ps = fresh_player(100, TEAM_FREE);
    ps.origin = [111.0, 222.0, 333.0];
    let mut seed = 19;

    // 1. Normal speaker without .wav extension + wait/random encoding.
    let mut normal_vars = SpawnVars::new();
    normal_vars.insert("classname".to_owned(), "target_speaker".to_owned());
    normal_vars.insert("origin".to_owned(), "10 20 30".to_owned());
    normal_vars.insert("noise".to_owned(), "sound/world/klaxon".to_owned());
    normal_vars.insert("wait".to_owned(), "12".to_owned());
    normal_vars.insert("random".to_owned(), "3".to_owned());
    let mut normal = spawn_target_entity(&normal_vars, 0).expect("spawn normal speaker");
    assert_eq!(normal.s.e_type, ET_SPEAKER, "ET_SPEAKER set");
    assert_eq!(normal.s.frame, 120, "wait * 10 stored in s.frame");
    assert_eq!(
        normal.s.client_num, 30,
        "random * 10 stored in s.client_num"
    );
    assert_eq!(
        normal.message, "sound/world/klaxon.wav",
        ".wav suffix appended"
    );
    assert_eq!(
        use_target_entity(&mut normal, &[], &mut ps, 1000, &mut seed),
        vec![TargetEffect::PlaySound {
            sound: "sound/world/klaxon.wav".to_owned(),
            origin: [10.0, 20.0, 30.0],
            global: false,
        }],
        "normal speaker plays locally at speaker origin"
    );

    // 2. Global speaker (spawnflags & 4).
    let mut global_spk = GEntity {
        inuse: true,
        classname: "target_speaker".to_owned(),
        spawnflags: TARGET_SPEAKER_GLOBAL,
        origin: [50.0, 60.0, 70.0],
        message: "sound/world/gong.wav".to_owned(),
        ..GEntity::default()
    };
    assert_eq!(
        use_target_entity(&mut global_spk, &[], &mut ps, 1100, &mut seed),
        vec![TargetEffect::PlaySound {
            sound: "sound/world/gong.wav".to_owned(),
            origin: [50.0, 60.0, 70.0],
            global: true,
        }],
        "global speaker sets global = true"
    );

    // 3. Activator speaker via leading '*' auto-flagging spawnflags |= 8.
    let mut act_vars = SpawnVars::new();
    act_vars.insert("noise".to_owned(), "*falling1.wav".to_owned());
    let mut act_spk = GEntity {
        inuse: true,
        classname: "target_speaker".to_owned(),
        origin: [999.0, 999.0, 999.0],
        ..GEntity::default()
    };
    init_target_speaker(&mut act_spk, &act_vars);
    assert_ne!(
        act_spk.spawnflags & TARGET_SPEAKER_ACTIVATOR,
        0,
        "leading '*' forces TARGET_SPEAKER_ACTIVATOR"
    );
    assert_eq!(
        use_target_entity(&mut act_spk, &[], &mut ps, 1200, &mut seed),
        vec![TargetEffect::PlaySound {
            sound: "*falling1.wav".to_owned(),
            origin: [111.0, 222.0, 333.0],
            global: false,
        }],
        "activator speaker plays at activator_ps.origin"
    );
}

#[test]
fn target_speaker_looped_on_and_looped_off_toggle() {
    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 23;

    // Looped-on speaker (spawnflags & 1) starts playing and toggles off -> on.
    let mut loop_on_vars = SpawnVars::new();
    loop_on_vars.insert("classname".to_owned(), "target_speaker".to_owned());
    loop_on_vars.insert("origin".to_owned(), "0 0 64".to_owned());
    loop_on_vars.insert("noise".to_owned(), "sound/world/fire1.wav".to_owned());
    loop_on_vars.insert(
        "spawnflags".to_owned(),
        TARGET_SPEAKER_LOOPED_ON.to_string(),
    );
    let mut loop_on = spawn_target_entity(&loop_on_vars, 0).expect("spawn looped-on speaker");
    assert_ne!(
        loop_on.s.loop_sound, 0,
        "looped-on speaker starts with loop_sound active"
    );
    assert!(
        use_target_entity(&mut loop_on, &[], &mut ps, 1300, &mut seed).is_empty(),
        "first use toggles looped-on speaker OFF"
    );
    assert_eq!(loop_on.s.loop_sound, 0, "loop_sound cleared when off");
    assert_eq!(
        use_target_entity(&mut loop_on, &[], &mut ps, 1400, &mut seed),
        vec![TargetEffect::PlaySound {
            sound: "sound/world/fire1.wav".to_owned(),
            origin: [0.0, 0.0, 64.0],
            global: false,
        }],
        "second use toggles looped-on speaker back ON"
    );
    assert_ne!(loop_on.s.loop_sound, 0, "loop_sound restored when on");

    // Looped-off speaker (spawnflags & 2) starts silent and toggles on -> off.
    let mut loop_off = GEntity {
        inuse: true,
        classname: "target_speaker".to_owned(),
        spawnflags: TARGET_SPEAKER_LOOPED_OFF,
        origin: [5.0, 6.0, 7.0],
        message: "sound/world/hum.wav".to_owned(),
        ..GEntity::default()
    };
    assert_eq!(loop_off.s.loop_sound, 0, "looped-off starts silent");
    assert_eq!(
        use_target_entity(&mut loop_off, &[], &mut ps, 1500, &mut seed),
        vec![TargetEffect::PlaySound {
            sound: "sound/world/hum.wav".to_owned(),
            origin: [5.0, 6.0, 7.0],
            global: false,
        }],
        "first use starts looped-off speaker"
    );
    assert_ne!(loop_off.s.loop_sound, 0, "loop_sound active");
    assert!(
        use_target_entity(&mut loop_off, &[], &mut ps, 1600, &mut seed).is_empty(),
        "second use stops looped-off speaker"
    );
    assert_eq!(loop_off.s.loop_sound, 0, "loop_sound stopped");
}

#[test]
fn target_laser_toggle_aim_and_think() {
    let aim = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "laser_aim".to_owned(),
        origin: [0.0, 500.0, 100.0],
        ..GEntity::default()
    };
    let mut laser = GEntity {
        inuse: true,
        classname: "target_laser".to_owned(),
        origin: [0.0, 0.0, 100.0],
        target: "laser_aim".to_owned(),
        spawnflags: TARGET_LASER_START_ON,
        ..GEntity::default()
    };
    let all = [aim];
    start_target_laser(&mut laser, &all, 1000);
    assert_eq!(laser.s.e_type, ET_BEAM, "target_laser uses ET_BEAM");
    assert_eq!(laser.damage, 1, "default laser damage is 1");
    assert_eq!(
        laser.nextthink,
        1000 + FRAMETIME,
        "START_ON schedules think"
    );
    approx_vec(laser.movedir, [0.0, 1.0, 0.0], 1e-5, "laser aimed along +Y");

    let hit = target_laser_think(&mut laser, &all, 1100, |start, end| {
        approx_vec(start, [0.0, 0.0, 100.0], 1e-5, "trace start");
        approx_vec(end, [0.0, 2048.0, 100.0], 1e-4, "trace end at 2048u");
        ([0.0, 250.0, 100.0], Some(3))
    })
    .expect("laser hit entity 3");
    assert_eq!(hit.entity_num, 3, "hit entity number");
    assert_eq!(hit.damage, 1, "laser hit damage");
    assert_eq!(hit.dflags, DAMAGE_NO_KNOCKBACK, "laser has no knockback");
    assert_eq!(hit.means_of_death, MOD_TARGET_LASER, "MOD_TARGET_LASER");
    approx_vec(laser.s.origin2, [0.0, 250.0, 100.0], 1e-5, "beam endpoint");

    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 5;
    assert_eq!(
        use_target_entity(&mut laser, &all, &mut ps, 1200, &mut seed),
        vec![TargetEffect::ToggleLaser { active: false }],
        "using active laser turns it off"
    );
    assert_eq!(laser.nextthink, 0, "off laser clears nextthink");
    assert_eq!(
        use_target_entity(&mut laser, &all, &mut ps, 1300, &mut seed),
        vec![TargetEffect::ToggleLaser { active: true }],
        "using off laser turns it back on"
    );
    assert_eq!(
        laser.nextthink,
        1300 + FRAMETIME,
        "reactivated laser schedules nextthink"
    );
}

#[test]
fn target_relay_normal_random_and_team_filters() {
    let targets = [
        GEntity {
            inuse: true,
            classname: "target_print".to_owned(),
            targetname: "branch".to_owned(),
            message: "A".to_owned(),
            ..GEntity::default()
        },
        GEntity {
            inuse: true,
            classname: "target_print".to_owned(),
            targetname: "branch".to_owned(),
            message: "B".to_owned(),
            ..GEntity::default()
        },
        GEntity {
            inuse: true,
            classname: "target_print".to_owned(),
            targetname: "branch".to_owned(),
            message: "C".to_owned(),
            ..GEntity::default()
        },
    ];

    let mut relay = GEntity {
        inuse: true,
        classname: "target_relay".to_owned(),
        target: "branch".to_owned(),
        spawnflags: 0,
        ..GEntity::default()
    };
    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 77;

    // Normal relay fires ALL 3 matching targets.
    assert_eq!(
        use_target_entity(&mut relay, &targets, &mut ps, 1000, &mut seed),
        vec![TargetEffect::FireTargets(vec![
            "branch".to_owned(),
            "branch".to_owned(),
            "branch".to_owned(),
        ])],
        "normal relay fires all matching targets"
    );
    assert_eq!(
        resolve_relay_targets(&relay, &targets, TEAM_FREE, &mut seed),
        vec![0, 1, 2],
        "normal relay resolves all target indices"
    );

    // RANDOM relay (spawnflags & 4) picks only ONE target per activation.
    relay.spawnflags = TARGET_RELAY_RANDOM;
    let mut seen_indices = [false; 3];
    for _ in 0..48 {
        let mut seed_copy = seed;
        let out = use_target_entity(&mut relay, &targets, &mut ps, 1100, &mut seed);
        assert_eq!(
            out,
            vec![TargetEffect::FireTargets(vec!["branch".to_owned()])],
            "RANDOM relay fires exactly one target"
        );
        let picked = resolve_relay_targets(&relay, &targets, TEAM_FREE, &mut seed_copy);
        assert_eq!(picked.len(), 1, "RANDOM resolves single entity index");
        seen_indices[picked[0]] = true;
    }
    assert!(
        seen_indices.iter().all(|&hit| hit),
        "RANDOM relay hits all 3 candidates over multiple seeds: {seen_indices:?}"
    );

    // Team restrictions: RED_ONLY and BLUE_ONLY.
    relay.spawnflags = TARGET_RELAY_RED_ONLY;
    let mut blue_ps = fresh_player(100, TEAM_BLUE);
    let mut red_ps = fresh_player(100, TEAM_RED);
    assert!(
        use_target_entity(&mut relay, &targets, &mut blue_ps, 1200, &mut seed).is_empty(),
        "RED_ONLY blocks blue player"
    );
    assert_eq!(
        use_target_entity(&mut relay, &targets, &mut red_ps, 1200, &mut seed).len(),
        1,
        "RED_ONLY allows red player"
    );

    relay.spawnflags = TARGET_RELAY_BLUE_ONLY;
    assert!(
        use_target_entity(&mut relay, &targets, &mut red_ps, 1300, &mut seed).is_empty(),
        "BLUE_ONLY blocks red player"
    );
    assert_eq!(
        use_target_entity(&mut relay, &targets, &mut blue_ps, 1300, &mut seed).len(),
        1,
        "BLUE_ONLY allows blue player"
    );
}

#[test]
fn target_kill_eliminates_activator() {
    let mut killer = GEntity {
        inuse: true,
        classname: "target_kill".to_owned(),
        ..GEntity::default()
    };
    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 3;

    let effects = use_target_entity(&mut killer, &[], &mut ps, 2000, &mut seed);
    assert_eq!(
        effects,
        vec![TargetEffect::KillActivator],
        "target_kill emits KillActivator"
    );
    assert_eq!(
        ps.stats[STAT_HEALTH], TARGET_KILL_MIN_HEALTH,
        "activator health reduced to lethal floor (-999)"
    );
    assert_eq!(ps.pm_type, PM_DEAD, "activator pm_type becomes PM_DEAD");
    assert_ne!(ps.e_flags & EF_DEAD, 0, "EF_DEAD flag set on activator");
}

#[test]
fn target_teleporter_relocates_activator_via_teleport_player() {
    let dest = GEntity {
        inuse: true,
        classname: "misc_teleporter_dest".to_owned(),
        targetname: "tele_exit".to_owned(),
        origin: [300.0, -150.0, 64.0],
        angles: [0.0, 90.0, 0.0],
        ..GEntity::default()
    };
    let mut tele = GEntity {
        inuse: true,
        classname: "target_teleporter".to_owned(),
        target: "tele_exit".to_owned(),
        ..GEntity::default()
    };
    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 17;

    let effects = use_target_entity(&mut tele, &[dest], &mut ps, 3000, &mut seed);
    assert_eq!(
        effects,
        vec![TargetEffect::Teleport {
            origin: [300.0, -150.0, 65.0],
            angles: [0.0, 90.0, 0.0],
        }],
        "target_teleporter emits Teleport with z+1 landed origin and exit angles"
    );
    approx_vec(ps.origin, [300.0, -150.0, 65.0], 1e-4, "teleported origin");
    approx_vec(ps.viewangles, [0.0, 90.0, 0.0], 1e-4, "teleported angles");
    approx_vec(
        ps.velocity,
        [0.0, TELEPORT_PUSH_SPEED, 0.0],
        1e-2,
        "400 u/s forward teleport push along +Y",
    );
    assert_eq!(ps.pm_time, TELEPORT_HOLD_TIME_MS, "160ms hold time");
    assert_ne!(
        ps.pm_flags & PMF_TIME_KNOCKBACK,
        0,
        "PMF_TIME_KNOCKBACK set"
    );
    assert_ne!(ps.e_flags & EF_TELEPORT_BIT, 0, "EF_TELEPORT_BIT toggled");

    // Missing destination produces no effect.
    tele.target = "missing_dest".to_owned();
    let before = ps;
    assert!(
        use_target_entity(&mut tele, &[], &mut ps, 3100, &mut seed).is_empty(),
        "missing teleporter destination emits nothing"
    );
    assert_eq!(
        ps, before,
        "player state unchanged when destination missing"
    );
}

struct ShooterExpect {
    classname: &'static str,
    proj_class: &'static str,
    weapon: usize,
    tr_type: i32,
    speed: f32,
    damage: i32,
    lifetime: i32,
    bounces: bool,
}

const SHOOTER_SPECS: [ShooterExpect; 3] = [
    ShooterExpect {
        classname: "shooter_rocket",
        proj_class: "rocket",
        weapon: WP_ROCKET_LAUNCHER,
        tr_type: TR_LINEAR,
        speed: 900.0,
        damage: 100,
        lifetime: 15_000,
        bounces: false,
    },
    ShooterExpect {
        classname: "shooter_plasma",
        proj_class: "plasma",
        weapon: WP_PLASMAGUN,
        tr_type: TR_LINEAR,
        speed: 2000.0,
        damage: 20,
        lifetime: 10_000,
        bounces: false,
    },
    ShooterExpect {
        classname: "shooter_grenade",
        proj_class: "grenade",
        weapon: WP_GRENADE_LAUNCHER,
        tr_type: TR_GRAVITY,
        speed: 700.0,
        damage: 100,
        lifetime: 2_500,
        bounces: true,
    },
];

#[test]
fn shooters_rocket_plasma_grenade_aim_at_target_position() {
    let target_pos = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "bullseye".to_owned(),
        origin: [0.0, 400.0, 100.0],
        current_origin: [0.0, 400.0, 100.0],
        ..GEntity::default()
    };
    let all = [target_pos];
    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 99;

    for spec in &SHOOTER_SPECS {
        let mut shooter = GEntity {
            inuse: true,
            classname: spec.classname.to_owned(),
            origin: [0.0, 0.0, 100.0],
            target: "bullseye".to_owned(),
            random: 0.0,
            ..GEntity::default()
        };
        let out = use_target_entity(&mut shooter, &all, &mut ps, 5000, &mut seed);
        assert_eq!(out.len(), 1, "{} emits one projectile", spec.classname);
        let TargetEffect::FireProjectile(proj) = &out[0] else {
            panic!(
                "{}: expected FireProjectile, got {:?}",
                spec.classname, out[0]
            );
        };
        assert_eq!(
            proj.classname, spec.proj_class,
            "{} projectile class",
            spec.classname
        );
        assert_eq!(
            proj.s.e_type, ET_MISSILE,
            "{} uses ET_MISSILE",
            spec.classname
        );
        assert_eq!(
            proj.s.weapon,
            i32::try_from(spec.weapon).unwrap(),
            "{} weapon id",
            spec.classname
        );
        assert_eq!(
            proj.s.pos.tr_type, spec.tr_type,
            "{} trajectory type",
            spec.classname
        );
        assert_eq!(proj.damage, spec.damage, "{} direct damage", spec.classname);
        assert_eq!(
            proj.nextthink,
            5000 + spec.lifetime,
            "{} fuse/lifetime",
            spec.classname
        );
        assert_eq!(
            (proj.s.e_flags & EF_BOUNCE_HALF) != 0,
            spec.bounces,
            "{} bounce flag",
            spec.classname
        );
        approx_vec(
            proj.s.pos.tr_delta,
            [0.0, spec.speed, 0.0],
            1.0,
            &format!("{} aimed velocity along +Y", spec.classname),
        );
        assert_eq!(
            shooter.s.event & !EV_EVENT_BITS,
            EV_FIRE_WEAPON,
            "{} emits EV_FIRE_WEAPON",
            spec.classname
        );
    }
}

#[test]
fn shooters_initialized_spread_and_untargeted_movedir() {
    let target_pos = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "bullseye".to_owned(),
        origin: [0.0, 400.0, 100.0],
        current_origin: [0.0, 400.0, 100.0],
        ..GEntity::default()
    };
    let all = [target_pos];
    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 109;

    let mut init_rocket = GEntity {
        inuse: true,
        classname: "shooter_rocket".to_owned(),
        origin: [0.0, 0.0, 100.0],
        target: "bullseye".to_owned(),
        ..GEntity::default()
    };
    init_shooter_rocket(&mut init_rocket, 1000);
    approx(
        init_rocket.random,
        shooter_spread_from_degrees(1.0),
        1e-6,
        "default shooter spread is sin(1 deg)",
    );
    assert_eq!(
        init_rocket.nextthink, 1500,
        "targeted shooter schedules 500ms init think"
    );
    let spread_out = use_target_entity(&mut init_rocket, &all, &mut ps, 6000, &mut seed);
    let TargetEffect::FireProjectile(proj) = &spread_out[0] else {
        panic!("expected FireProjectile");
    };
    let spd = vector_length(&proj.s.pos.tr_delta);
    approx(spd, 900.0, 2.0, "initialized rocket speed ~900 u/s");
    let mut vel_dir = proj.s.pos.tr_delta;
    let _ = vector_normalize(&mut vel_dir);
    assert!(
        dot_product(&vel_dir, &[0.0, 1.0, 0.0]) > 0.999,
        "1-degree spread stays closely aligned with +Y: {vel_dir:?}"
    );

    let mut free_plasma = GEntity {
        inuse: true,
        classname: "shooter_plasma".to_owned(),
        angles: [0.0, -1.0, 0.0],
        ..GEntity::default()
    };
    init_shooter_plasma(&mut free_plasma, 0);
    free_plasma.random = 0.0;
    let up_out = use_target_entity(&mut free_plasma, &[], &mut ps, 7000, &mut seed);
    let TargetEffect::FireProjectile(up_bolt) = &up_out[0] else {
        panic!("expected plasma bolt");
    };
    approx_vec(
        up_bolt.s.pos.tr_delta,
        [0.0, 0.0, 2000.0],
        1.0,
        "untargeted plasma fires upward along movedir",
    );

    let mut free_grenade = GEntity {
        inuse: true,
        classname: "shooter_grenade".to_owned(),
        angles: [0.0, 180.0, 0.0],
        ..GEntity::default()
    };
    init_shooter_grenade(&mut free_grenade, 0);
    free_grenade.random = 0.0;
    let back_out = use_target_entity(&mut free_grenade, &[], &mut ps, 7100, &mut seed);
    let TargetEffect::FireProjectile(back_nade) = &back_out[0] else {
        panic!("expected grenade");
    };
    approx_vec(
        back_nade.s.pos.tr_delta,
        [-700.0, 0.0, 0.0],
        1.0,
        "untargeted grenade fires along -X",
    );
}

fn build_portal_test_scene() -> Vec<GEntity> {
    let mut mirror = GEntity {
        inuse: true,
        classname: "misc_portal_surface".to_owned(),
        origin: [100.0, 200.0, 50.0],
        ..GEntity::default()
    };
    init_misc_portal_surface(&mut mirror, 0);

    let mut remote_surface = GEntity {
        inuse: true,
        classname: "misc_portal_surface".to_owned(),
        origin: [500.0, 0.0, 64.0],
        target: "cam_1".to_owned(),
        ..GEntity::default()
    };
    init_misc_portal_surface(&mut remote_surface, 0);

    let mut cam_vars = SpawnVars::new();
    cam_vars.insert("roll".to_owned(), "180".to_owned());
    let mut cam1 = GEntity {
        inuse: true,
        classname: "misc_portal_camera".to_owned(),
        targetname: "cam_1".to_owned(),
        target: "cam_1_aim".to_owned(),
        origin: [1000.0, 500.0, 128.0],
        spawnflags: PORTAL_CAMERA_SLOW_ROTATE,
        ..GEntity::default()
    };
    init_misc_portal_camera(&mut cam1, &cam_vars);

    let cam1_aim = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "cam_1_aim".to_owned(),
        origin: [1000.0, 700.0, 128.0],
        ..GEntity::default()
    };

    let remote_surface2 = GEntity {
        inuse: true,
        classname: "misc_portal_surface".to_owned(),
        origin: [-200.0, 0.0, 0.0],
        target: "cam_2".to_owned(),
        ..GEntity::default()
    };
    let cam2 = GEntity {
        inuse: true,
        classname: "misc_portal_camera".to_owned(),
        targetname: "cam_2".to_owned(),
        origin: [-400.0, 100.0, 32.0],
        angles: [0.0, 270.0, 0.0],
        spawnflags: PORTAL_CAMERA_FAST_ROTATE | PORTAL_CAMERA_NO_SWING,
        ..GEntity::default()
    };

    let broken_surface = GEntity {
        inuse: true,
        classname: "misc_portal_surface".to_owned(),
        origin: [0.0, 0.0, 0.0],
        target: "nonexistent_cam".to_owned(),
        ..GEntity::default()
    };

    vec![
        mirror,
        remote_surface,
        cam1,
        cam1_aim,
        remote_surface2,
        cam2,
        broken_surface,
    ]
}

#[test]
fn resolve_portal_pairs_mirror_and_remote_cameras() {
    let entities = build_portal_test_scene();
    let pairs = resolve_portal_pairs(&entities);
    assert_eq!(pairs.len(), 3, "3 valid portal pairs (broken one omitted)");

    assert_eq!(
        pairs[0],
        PortalPair {
            surface_origin: [100.0, 200.0, 50.0],
            camera_origin: [100.0, 200.0, 50.0],
            camera_angles: [0.0, 0.0, 0.0],
            roll_speed: 0.0,
            sway_enabled: false,
            is_mirror: true,
        },
        "mirror portal pair"
    );

    assert_eq!(
        pairs[1],
        PortalPair {
            surface_origin: [500.0, 0.0, 64.0],
            camera_origin: [1000.0, 500.0, 128.0],
            camera_angles: [0.0, 90.0, 180.0],
            roll_speed: PORTAL_ROTATE_SPEED_SLOW,
            sway_enabled: true,
            is_mirror: false,
        },
        "remote aimed camera with roll 180 and slowrotate"
    );

    assert_eq!(
        pairs[2],
        PortalPair {
            surface_origin: [-200.0, 0.0, 0.0],
            camera_origin: [-400.0, 100.0, 32.0],
            camera_angles: [0.0, 270.0, 0.0],
            roll_speed: PORTAL_ROTATE_SPEED_FAST,
            sway_enabled: false,
            is_mirror: false,
        },
        "remote angle-only camera with fastrotate and noswing"
    );
}

#[test]
fn locate_camera_mutates_portal_state_and_frees_broken() {
    let mut entities = build_portal_test_scene();
    let expected = resolve_portal_pairs(&entities)[1];

    let located = locate_camera(&mut entities, 1).expect("locate_camera resolves cam_1");
    assert_eq!(
        located, expected,
        "locate_camera matches resolve_portal_pairs"
    );
    assert_eq!(entities[1].s.e_type, ET_PORTAL, "ET_PORTAL set");
    assert_eq!(
        entities[1].s.origin2,
        [1000.0, 500.0, 128.0],
        "s.origin2 set to camera origin"
    );
    assert_eq!(entities[1].s.frame, 25, "s.frame set to 25 (slowrotate)");
    assert_eq!(entities[1].s.powerups, 1, "s.powerups set to 1 (sway on)");
    assert_eq!(
        entities[1].s.client_num, 128,
        "s.client_num encodes roll 180"
    );
    assert_eq!(
        entities[1].s.event_parm,
        dir_to_byte(Some(&[0.0, 1.0, 0.0])),
        "s.event_parm encodes camera aim direction"
    );

    assert!(
        locate_camera(&mut entities, 6).is_none(),
        "missing camera returns None"
    );
    assert!(
        !entities[6].inuse,
        "broken portal surface freed by locate_camera"
    );
}

#[test]
fn target_location_linkup_assigns_sequential_ids_and_configstrings() {
    let mut ents = vec![
        GEntity {
            inuse: true,
            classname: "target_location".to_owned(),
            message: "Red Armor".to_owned(),
            ..GEntity::default()
        },
        GEntity {
            inuse: false,
            classname: "target_location".to_owned(),
            message: "Inactive".to_owned(),
            ..GEntity::default()
        },
        GEntity {
            inuse: true,
            classname: "target_location".to_owned(),
            message: "Quad".to_owned(),
            ..GEntity::default()
        },
    ];

    let cs = link_target_locations(&mut ents);
    assert_eq!(
        cs,
        vec![
            (CS_LOCATIONS, "unknown".to_owned()),
            (CS_LOCATIONS + 1, "Red Armor".to_owned()),
            (CS_LOCATIONS + 2, "Quad".to_owned()),
        ],
        "location configstrings start with unknown followed by active locations"
    );
    assert_eq!(ents[0].health, 1, "first location gets id 1");
    assert_eq!(ents[1].health, 0, "inactive location untouched");
    assert_eq!(ents[2].health, 2, "second active location gets id 2");
}

fn load_real_map_clipmap(map_name: &str) -> Option<ClipMap> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return None;
    }
    let paks = PakSet::open(basedir).ok()?;
    let bytes = paks
        .load_bsp(map_name)
        .unwrap_or_else(|e| panic!("load maps/{map_name}.bsp: {e}"));
    let cm = ClipMap::load(&bytes).unwrap_or_else(|e| panic!("parse maps/{map_name}.bsp: {e}"));
    Some(cm)
}

#[test]
fn asset_real_maps_resolve_all_targets_and_speakers() {
    for map_name in ["q3dm1", "q3dm7", "q3dm17", "q3tourney1"] {
        let Some(cm) = load_real_map_clipmap(map_name) else {
            return;
        };

        let raw = parse_entity_lump(&cm.entity_string);
        let mut raw_target_misc_count = 0usize;
        for vars in &raw {
            let Some(cn) = vars.get("classname") else {
                continue;
            };
            if cn.starts_with("target_") || cn.starts_with("misc_") || cn.starts_with("shooter_") {
                assert!(
                    TargetKind::from_classname(cn).is_some(),
                    "{map_name}: unrecognized entity classname {cn}"
                );
                raw_target_misc_count += 1;
            }
        }

        let entities = spawn_target_entities(&cm.entity_string, 1000);
        assert_eq!(
            entities.len(),
            raw_target_misc_count,
            "{map_name}: spawned count matches raw target/misc/shooter count"
        );

        let speaker_count = entities
            .iter()
            .filter(|e| e.inuse && e.classname == "target_speaker")
            .count();
        assert!(
            speaker_count > 0,
            "{map_name}: expected real target_speaker entities"
        );
        for spk in entities
            .iter()
            .filter(|e| e.inuse && e.classname == "target_speaker")
        {
            assert_eq!(spk.s.e_type, ET_SPEAKER, "{map_name}: speaker eType");
            assert!(
                Path::new(&spk.message)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("wav")),
                "{map_name}: speaker noise normalized to .wav, got {}",
                spk.message
            );
            assert!(
                spk.origin.iter().all(|v| v.is_finite()),
                "{map_name}: speaker origin finite"
            );
        }
        if map_name == "q3tourney1" {
            assert_eq!(
                speaker_count, 60,
                "q3tourney1 spawns all 60 target_speaker entities"
            );
        }
    }
}

#[test]
fn asset_q3dm1_locations_and_global_speaker() {
    let Some(cm) = load_real_map_clipmap("q3dm1") else {
        return;
    };
    let mut entities = spawn_target_entities(&cm.entity_string, 1000);
    let locations = link_target_locations(&mut entities);
    assert!(
        locations.len() > 1,
        "q3dm1 should link target_location callouts"
    );

    let global_spk = entities
        .iter_mut()
        .find(|e| e.classname == "target_speaker" && e.targetname == "t27")
        .expect("q3dm1 has global target_speaker t27");
    let mut ps = fresh_player(100, TEAM_FREE);
    let mut seed = 2026;
    let fx = use_target_entity(global_spk, &[], &mut ps, 2000, &mut seed);
    assert!(
        matches!(
            fx.as_slice(),
            [TargetEffect::PlaySound { global: true, .. }]
        ),
        "q3dm1 global speaker emits global PlaySound: {fx:?}"
    );
}

#[test]
fn asset_q3dm7_portal_camera_pair() {
    let Some(cm) = load_real_map_clipmap("q3dm7") else {
        return;
    };
    let mut entities = spawn_target_entities(&cm.entity_string, 1000);
    let pairs = resolve_portal_pairs(&entities);
    assert_eq!(
        pairs.len(),
        1,
        "q3dm7 has 1 misc_portal_surface remote camera pair"
    );
    let pair = pairs[0];
    assert!(!pair.is_mirror, "q3dm7 portal is a remote camera");
    assert!(pair.sway_enabled, "q3dm7 portal camera has sway enabled");
    approx_vec(
        pair.surface_origin,
        [1078.0, -832.0, -384.0],
        1e-3,
        "q3dm7 portal surface origin",
    );
    approx_vec(
        pair.camera_origin,
        [1088.0, -2232.0, 104.0],
        1e-3,
        "q3dm7 portal camera origin",
    );
    approx(pair.camera_angles[2], 180.0, 1e-2, "q3dm7 camera roll 180");

    let mut expected_dir = vector_subtract(&[1090.0, -2436.0, 60.0], &pair.camera_origin);
    let _ = vector_normalize(&mut expected_dir);
    let (actual_fwd, _, _) = angle_vectors(&pair.camera_angles);
    approx_vec(actual_fwd, expected_dir, 1e-3, "q3dm7 camera aim forward");

    let surface_idx = entities
        .iter()
        .position(|e| e.classname == "misc_portal_surface")
        .expect("q3dm7 surface index");
    let located = locate_camera(&mut entities, surface_idx).expect("q3dm7 locate_camera succeeds");
    assert_eq!(located, pair, "q3dm7 locate_camera matches resolved pair");
    assert_eq!(entities[surface_idx].s.e_type, ET_PORTAL, "q3dm7 ET_PORTAL");
    assert_eq!(
        entities[surface_idx].s.client_num, 128,
        "q3dm7 roll 180 encoded as 128"
    );
}

#[test]
fn asset_q3dm17_powerups_teleporter_dest_and_speakers() {
    let Some(cm) = load_real_map_clipmap("q3dm17") else {
        return;
    };
    let entities = spawn_target_entities(&cm.entity_string, 1000);
    let mut seed = 2027;

    let mut rm_ent = entities
        .iter()
        .find(|e| e.classname == "target_remove_powerups")
        .expect("q3dm17 has target_remove_powerups")
        .clone();
    let mut ps = fresh_player(100, TEAM_FREE);
    ps.powerups[PW_QUAD] = 40_000;
    ps.powerups[PW_FLIGHT] = 40_000;
    let rm_fx = use_target_entity(&mut rm_ent, &entities, &mut ps, 3000, &mut seed);
    assert_eq!(
        rm_fx,
        vec![TargetEffect::RemovePowerups],
        "q3dm17 target_remove_powerups clears void-pit flight/quad"
    );
    assert_eq!(ps.powerups, [0; 16], "q3dm17 powerups zeroed");

    let dest = entities
        .iter()
        .find(|e| e.classname == "misc_teleporter_dest")
        .expect("q3dm17 has misc_teleporter_dest");
    assert_eq!(dest.targetname, "t33", "q3dm17 teleporter dest targetname");
    let mut tele = GEntity {
        inuse: true,
        classname: "target_teleporter".to_owned(),
        target: dest.targetname.clone(),
        ..GEntity::default()
    };
    let tele_fx = use_target_entity(&mut tele, &entities, &mut ps, 3100, &mut seed);
    assert_eq!(
        tele_fx,
        vec![TargetEffect::Teleport {
            origin: [816.0, 64.0, 349.0],
            angles: [0.0, 180.0, 0.0],
        }],
        "q3dm17 teleporter lands at misc_teleporter_dest t33"
    );

    let mut scream = entities
        .iter()
        .find(|e| e.classname == "target_speaker" && e.targetname == "t70")
        .expect("q3dm17 has *falling1.wav speaker")
        .clone();
    ps.origin = [12.0, -34.0, -560.0];
    let scream_fx = use_target_entity(&mut scream, &entities, &mut ps, 3200, &mut seed);
    assert_eq!(
        scream_fx,
        vec![TargetEffect::PlaySound {
            sound: "*falling1.wav".to_owned(),
            origin: [12.0, -34.0, -560.0],
            global: false,
        }],
        "q3dm17 falling scream plays on activator origin"
    );

    let mut drone = entities
        .iter()
        .find(|e| {
            e.classname == "target_speaker"
                && (e.spawnflags & (TARGET_SPEAKER_LOOPED_ON | TARGET_SPEAKER_GLOBAL))
                    == (TARGET_SPEAKER_LOOPED_ON | TARGET_SPEAKER_GLOBAL)
        })
        .expect("q3dm17 has looped+global drone speaker")
        .clone();
    assert_ne!(drone.s.loop_sound, 0, "q3dm17 drone starts looping");
    assert!(
        use_target_entity(&mut drone, &entities, &mut ps, 3300, &mut seed).is_empty(),
        "q3dm17 drone toggles off"
    );
    let on_fx = use_target_entity(&mut drone, &entities, &mut ps, 3400, &mut seed);
    assert!(
        matches!(
            on_fx.as_slice(),
            [TargetEffect::PlaySound { global: true, .. }]
        ),
        "q3dm17 drone toggles back on with global=true"
    );
}
