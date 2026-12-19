//! Unit and integration tests for `g_utils`, `g_spawn`, and `g_mover`.

use std::path::Path;

use ioq3_game::bg_misc::{TR_LINEAR, TR_LINEAR_STOP, TR_SINE, TR_STATIONARY};
use ioq3_game::bg_public::{
    DEFAULT_GRAVITY, EF_TELEPORT_BIT, ET_ITEM, ET_MOVER, ET_PUSH_TRIGGER, ET_TELEPORT_TRIGGER,
    EV_JUMP_PAD, GT_CTF, GT_FFA, GT_SINGLE_PLAYER, GT_TEAM, GT_TOURNAMENT, MAX_PS_EVENTS,
    PM_NORMAL, TEAM_FREE,
};
use ioq3_game::g_mover::{
    MoverState, init_func_bobbing, init_func_door, init_func_plat, init_func_rotating,
    run_mover_step, set_mover_state,
};
use ioq3_game::g_spawn::{
    SpawnVars, parse_entity_lump, should_spawn_entity_for_gametype, spawn_float, spawn_int,
    spawn_map_entities, spawn_map_entities_for_gametype, spawn_string, spawn_vector,
};
use ioq3_game::g_trigger::{
    JumpPadEventStatus, TELEPORT_PUSH_SPEED, TriggerPushOutcome, aim_at_target,
    apply_brush_model_bounds, entity_abs_bounds, trigger_push_touch, trigger_teleport_touch,
};
use ioq3_game::g_utils::{GEntity, find_by_targetname, pick_target, set_movedir, set_origin, vtos};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;

#[test]
fn set_movedir_handles_sentinels_and_yaw_and_clears_angles() {
    let mut up = [0.0, -1.0, 0.0];
    assert_eq!(set_movedir(&mut up), [0.0, 0.0, 1.0], "up sentinel");
    assert_eq!(up, [0.0, 0.0, 0.0], "angles cleared for up");

    let mut down = [0.0, -2.0, 0.0];
    assert_eq!(set_movedir(&mut down), [0.0, 0.0, -1.0], "down sentinel");
    assert_eq!(down, [0.0, 0.0, 0.0], "angles cleared for down");

    let mut east = [0.0, 90.0, 0.0];
    let dir = set_movedir(&mut east);
    assert!(dir[0].abs() < 1e-5, "yaw 90 x ~ 0, got {}", dir[0]);
    assert!((dir[1] - 1.0).abs() < 1e-5, "yaw 90 y ~ 1, got {}", dir[1]);
    assert!(dir[2].abs() < 1e-5, "yaw 90 z ~ 0, got {}", dir[2]);
    assert_eq!(east, [0.0, 0.0, 0.0], "angles cleared for yaw");
}

#[test]
fn vtos_and_set_origin_match_c_behavior() {
    assert_eq!(vtos([12.9, -45.7, 100.1]), "(12 -45 100)", "vtos truncates");

    let mut ent = GEntity::default();
    ent.s.pos.tr_type = TR_LINEAR;
    ent.s.pos.tr_time = 500;
    ent.s.pos.tr_duration = 1000;
    ent.s.pos.tr_delta = [10.0, 20.0, 30.0];

    set_origin(&mut ent, [64.0, -128.0, 32.0]);
    assert_eq!(ent.s.pos.tr_type, TR_STATIONARY, "stationary trajectory");
    assert_eq!(ent.s.pos.tr_time, 0, "tr_time cleared");
    assert_eq!(ent.s.pos.tr_duration, 0, "tr_duration cleared");
    assert_eq!(ent.s.pos.tr_delta, [0.0; 3], "tr_delta cleared");
    assert_eq!(ent.s.pos.tr_base, [64.0, -128.0, 32.0], "tr_base set");
    assert_eq!(ent.current_origin, [64.0, -128.0, 32.0], "current_origin");
}

#[test]
fn find_and_pick_target_respect_inuse_case_and_seed() {
    let e0 = GEntity {
        inuse: false,
        targetname: "door1".to_owned(),
        ..GEntity::default()
    };
    let e1 = GEntity {
        inuse: true,
        targetname: "Door1".to_owned(),
        ..GEntity::default()
    };
    let e2 = GEntity {
        inuse: true,
        targetname: "DOOR1".to_owned(),
        ..GEntity::default()
    };

    let entities = [e0, e1, e2];
    assert_eq!(
        find_by_targetname(&entities, "door1", 0),
        Some(1),
        "skips inactive entity 0"
    );
    assert_eq!(
        find_by_targetname(&entities, "door1", 2),
        Some(2),
        "respects start_index"
    );
    assert_eq!(
        find_by_targetname(&entities, "missing", 0),
        None,
        "missing targetname"
    );

    let mut seed = 12345;
    let picked = pick_target(&entities, "door1", &mut seed);
    assert!(
        picked == Some(1) || picked == Some(2),
        "picked active target"
    );
    assert_eq!(pick_target(&entities, "", &mut seed), None, "empty name");
}

#[test]
fn parse_entity_lump_and_spawn_accessors() {
    let lump = r#"
    // leading comment
    {
        "classname" "worldspawn"
        "message" "Line1\nLine2"
    }
    /* block comment */
    {
        "classname" "func_door"
        "origin" "10 20 30"
        "speed" "250.5"
        "dmg" "10"
        "angle" "-1"
    }
    "#;

    let parsed = parse_entity_lump(lump);
    assert_eq!(parsed.len(), 2, "two entity blocks");

    let (msg, found) = spawn_string(&parsed[0], "message", "");
    assert!(found, "message found");
    assert_eq!(msg, "Line1\\nLine2", "raw spawn string");

    let (spd, found_spd) = spawn_float(&parsed[1], "SPEED", "100");
    assert!(found_spd, "case-insensitive key");
    assert!((spd - 250.5).abs() < 1e-5, "parsed float");

    let (dmg, found_dmg) = spawn_int(&parsed[1], "dmg", "2");
    assert!(found_dmg, "dmg found");
    assert_eq!(dmg, 10, "parsed int");

    let (lip, found_lip) = spawn_int(&parsed[1], "lip", "8");
    assert!(!found_lip, "default fallback");
    assert_eq!(lip, 8, "default value");

    let (org, found_org) = spawn_vector(&parsed[1], "origin", "0 0 0");
    assert!(found_org, "origin found");
    assert_eq!(org, [10.0, 20.0, 30.0], "parsed vector");
}

#[test]
fn spawn_map_entities_resolves_all_supported_classes() {
    let lump = r#"
    { "classname" "worldspawn" "message" "Test\nMap" }
    { "classname" "info_player_start" "origin" "0 0 24" "nobots" "1" }
    { "classname" "info_player_intermission" "origin" "10 20 30" }
    { "classname" "trigger_push" "target" "t1" }
    { "classname" "target_position" "targetname" "t1" "origin" "100 0 200" }
    { "classname" "misc_teleporter_dest" "origin" "50 50 50" }
    { "classname" "weapon_rocketlauncher" "origin" "0 64 16" "wait" "5" }
    { "classname" "func_door" "origin" "0 0 0" "angle" "0" "speed" "200" "wait" "1" }
    { "classname" "func_plat" "origin" "0 0 128" "height" "128" }
    { "classname" "func_bobbing" "origin" "0 0 64" "height" "16" "speed" "2" }
    { "classname" "func_rotating" "origin" "0 0 0" "speed" "90" }
    { "classname" "unknown_custom_entity" "origin" "1 2 3" }
    "#;

    let ents = spawn_map_entities(lump);
    assert_eq!(ents.len(), 11, "unknown entity filtered out");
    assert_eq!(ents[0].classname, "worldspawn", "worldspawn present");
    assert_eq!(ents[0].message, "Test\nMap", "newline decoded");
    assert_eq!(
        ents[1].classname, "info_player_deathmatch",
        "info_player_start remaps"
    );
    assert_ne!(ents[1].flags & 0x2000, 0, "FL_NO_BOTS set");
    assert_eq!(ents[3].s.e_type, ET_PUSH_TRIGGER, "trigger_push eType");
    assert_eq!(ents[6].s.e_type, ET_ITEM, "item eType");
    assert!(ents[6].item_index.is_some(), "item_index populated");
    assert_eq!(ents[7].s.e_type, ET_MOVER, "func_door eType");
    assert_eq!(ents[8].s.e_type, ET_MOVER, "func_plat eType");
    assert_eq!(ents[9].s.e_type, ET_MOVER, "func_bobbing eType");
    assert_eq!(ents[10].s.e_type, ET_MOVER, "func_rotating eType");
}

#[test]
fn mover_door_full_cycle_and_start_open() {
    let mut vars = SpawnVars::new();
    vars.insert("lip".to_owned(), "8".to_owned());
    vars.insert("dmg".to_owned(), "5".to_owned());

    let mut door = GEntity {
        inuse: true,
        origin: [0.0, 0.0, 0.0],
        angles: [0.0, 0.0, 0.0],
        mins: [0.0, -32.0, 0.0],
        maxs: [64.0, 32.0, 96.0],
        speed: 100.0,
        wait: 1.0,
        ..GEntity::default()
    };

    init_func_door(&mut door, &vars);
    assert_eq!(door.mover_state, MoverState::Pos1, "starts at Pos1");
    assert_eq!(door.pos1, [0.0, 0.0, 0.0], "pos1");
    // size.x = 64, lip = 8 => distance = 56 along +X
    assert!((door.pos2[0] - 56.0).abs() < 1e-4, "pos2.x = 56");
    assert_eq!(door.s.pos.tr_duration, 560, "56 units at 100 u/s = 560ms");

    // Start opening at t = 1000
    set_mover_state(&mut door, MoverState::OneToTwo, 1000);
    assert_eq!(door.s.pos.tr_type, TR_LINEAR_STOP, "linear stop");

    // Midpoint at t = 1280
    run_mover_step(&mut door, 1280);
    assert_eq!(door.mover_state, MoverState::OneToTwo, "still moving");
    assert!(
        (door.current_origin[0] - 28.0).abs() < 1e-3,
        "halfway at 28.0, got {}",
        door.current_origin[0]
    );

    // Arrival at t = 1560
    run_mover_step(&mut door, 1560);
    assert_eq!(door.mover_state, MoverState::Pos2, "arrived at Pos2");
    assert!((door.current_origin[0] - 56.0).abs() < 1e-3, "at pos2");
    assert_eq!(door.nextthink, 2560, "wait = 1000ms -> return at 2560");

    // Trigger return at t = 2560
    run_mover_step(&mut door, 2560);
    assert_eq!(door.mover_state, MoverState::TwoToOne, "returning to Pos1");

    // Arrival back at Pos1 at t = 3120
    run_mover_step(&mut door, 3120);
    assert_eq!(door.mover_state, MoverState::Pos1, "back at Pos1");
    assert!(door.current_origin[0].abs() < 1e-3, "at pos1");

    // START_OPEN reverses pos1 and pos2
    let mut open_door = GEntity {
        inuse: true,
        spawnflags: 1,
        origin: [0.0, 0.0, 0.0],
        mins: [0.0, 0.0, 0.0],
        maxs: [64.0, 32.0, 96.0],
        ..GEntity::default()
    };
    init_func_door(&mut open_door, &vars);
    assert!((open_door.pos1[0] - 56.0).abs() < 1e-4, "START_OPEN pos1");
    assert_eq!(open_door.pos2, [0.0, 0.0, 0.0], "START_OPEN pos2");
}

#[test]
fn mover_plat_bobbing_and_rotating_trajectories() {
    let mut plat_vars = SpawnVars::new();
    plat_vars.insert("height".to_owned(), "100".to_owned());
    plat_vars.insert("speed".to_owned(), "200".to_owned());
    let mut plat = GEntity {
        inuse: true,
        origin: [0.0, 0.0, 100.0],
        ..GEntity::default()
    };
    init_func_plat(&mut plat, &plat_vars);
    assert_eq!(plat.pos1, [0.0, 0.0, 0.0], "plat bottom");
    assert_eq!(plat.pos2, [0.0, 0.0, 100.0], "plat top");
    assert_eq!(plat.s.pos.tr_duration, 500, "100u at 200u/s = 500ms");

    let mut bob_vars = SpawnVars::new();
    bob_vars.insert("speed".to_owned(), "4".to_owned());
    bob_vars.insert("height".to_owned(), "32".to_owned());
    let mut bob = GEntity {
        inuse: true,
        origin: [0.0, 0.0, 64.0],
        ..GEntity::default()
    };
    init_func_bobbing(&mut bob, &bob_vars);
    assert_eq!(bob.s.pos.tr_type, TR_SINE, "bobbing uses TR_SINE");
    run_mover_step(&mut bob, 1000); // quarter cycle of 4000ms => sin(pi/2) = 1
    assert!(
        (bob.current_origin[2] - 96.0).abs() < 1e-3,
        "bob peak at 64 + 32 = 96, got {}",
        bob.current_origin[2]
    );

    let mut rot = GEntity {
        inuse: true,
        speed: 90.0,
        ..GEntity::default()
    };
    init_func_rotating(&mut rot);
    assert_eq!(rot.s.apos.tr_type, TR_LINEAR, "rotating uses TR_LINEAR");
    run_mover_step(&mut rot, 2000);
    assert!(
        (rot.current_angles[1] - 180.0).abs() < 1e-3,
        "rotated 180 deg in 2s at 90 deg/s"
    );
}

#[test]
fn asset_bsp_entity_lumps_spawn_and_step_movers() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    for map_name in ["q3dm1", "q3dm7", "q3dm17"] {
        let bytes = paks
            .load_bsp(map_name)
            .unwrap_or_else(|e| panic!("load {map_name}.bsp: {e}"));
        let cm = ClipMap::load(&bytes).unwrap_or_else(|e| panic!("parse {map_name}.bsp: {e}"));

        let raw_entities = parse_entity_lump(&cm.entity_string);
        assert!(
            !raw_entities.is_empty(),
            "{map_name} should have parsed entities"
        );

        let mut spawned = spawn_map_entities(&cm.entity_string);
        assert!(
            spawned.iter().any(|e| e.classname == "worldspawn"),
            "{map_name} has worldspawn"
        );
        assert!(
            spawned
                .iter()
                .any(|e| e.classname == "info_player_deathmatch"),
            "{map_name} has deathmatch spawns"
        );
        assert!(
            spawned.iter().any(|e| e.s.e_type == ET_ITEM),
            "{map_name} has items"
        );

        // Step any movers present in the map and verify finite coordinates.
        let mut mover_count = 0usize;
        for ent in &mut spawned {
            if ent.s.e_type == ET_MOVER {
                mover_count += 1;
                if ent.classname == "func_door" || ent.classname == "func_plat" {
                    set_mover_state(ent, MoverState::OneToTwo, 1000);
                }
                run_mover_step(ent, 1500);
                assert!(
                    ent.current_origin.iter().all(|v| v.is_finite()),
                    "{map_name} mover origin finite"
                );
                assert!(
                    ent.current_angles.iter().all(|v| v.is_finite()),
                    "{map_name} mover angles finite"
                );
            }
        }
        // q3dm7 has doors/plats/bobbing/etc., q3dm17 has movers/jumppads
        if map_name == "q3dm7" {
            assert!(mover_count > 0, "q3dm7 should have movers");
        }
    }
}

#[test]
fn gametype_spawn_filter_matches_q3a_g_spawn_rules() {
    let make_vars = |pairs: &[(&str, &str)]| -> SpawnVars {
        let mut vars = SpawnVars::new();
        for &(k, v) in pairs {
            vars.insert(k.to_owned(), v.to_owned());
        }
        vars
    };

    // worldspawn always spawns regardless of flags/gametype
    let world = make_vars(&[("classname", "worldspawn"), ("notfree", "1")]);
    for gt in [GT_FFA, GT_TOURNAMENT, GT_SINGLE_PLAYER, GT_TEAM, GT_CTF] {
        assert!(should_spawn_entity_for_gametype(&world, gt));
    }

    // notfree: skipped in FFA, Tournament, Single Player; spawned in TDM and CTF
    let notfree = make_vars(&[("classname", "ammo_bullets"), ("notfree", "1")]);
    assert!(!should_spawn_entity_for_gametype(&notfree, GT_FFA));
    assert!(!should_spawn_entity_for_gametype(&notfree, GT_TOURNAMENT));
    assert!(!should_spawn_entity_for_gametype(
        &notfree,
        GT_SINGLE_PLAYER
    ));
    assert!(should_spawn_entity_for_gametype(&notfree, GT_TEAM));
    assert!(should_spawn_entity_for_gametype(&notfree, GT_CTF));

    // notteam: skipped in TDM and CTF; spawned in FFA, Tournament, Single Player
    let notteam = make_vars(&[("classname", "holdable_teleporter"), ("notteam", "1")]);
    assert!(should_spawn_entity_for_gametype(&notteam, GT_FFA));
    assert!(should_spawn_entity_for_gametype(&notteam, GT_TOURNAMENT));
    assert!(should_spawn_entity_for_gametype(&notteam, GT_SINGLE_PLAYER));
    assert!(!should_spawn_entity_for_gametype(&notteam, GT_TEAM));
    assert!(!should_spawn_entity_for_gametype(&notteam, GT_CTF));

    // notsingle: skipped only in GT_SINGLE_PLAYER
    let notsingle = make_vars(&[("classname", "item_flight"), ("notsingle", "1")]);
    assert!(should_spawn_entity_for_gametype(&notsingle, GT_FFA));
    assert!(should_spawn_entity_for_gametype(&notsingle, GT_TOURNAMENT));
    assert!(!should_spawn_entity_for_gametype(
        &notsingle,
        GT_SINGLE_PLAYER
    ));
    assert!(should_spawn_entity_for_gametype(&notsingle, GT_TEAM));
    assert!(should_spawn_entity_for_gametype(&notsingle, GT_CTF));

    // notq3a: skipped in all base Q3A gametypes
    let notq3a = make_vars(&[("classname", "item_health"), ("notq3a", "1")]);
    for gt in [GT_FFA, GT_TOURNAMENT, GT_SINGLE_PLAYER, GT_TEAM, GT_CTF] {
        assert!(!should_spawn_entity_for_gametype(&notq3a, gt));
    }

    // "gametype" allowlist (space-delimited Q3A `strstr` match)
    let ffa_team = make_vars(&[("classname", "item_quad"), ("gametype", "ffa team")]);
    assert!(should_spawn_entity_for_gametype(&ffa_team, GT_FFA));
    assert!(!should_spawn_entity_for_gametype(&ffa_team, GT_TOURNAMENT));
    assert!(!should_spawn_entity_for_gametype(
        &ffa_team,
        GT_SINGLE_PLAYER
    ));
    assert!(should_spawn_entity_for_gametype(&ffa_team, GT_TEAM));
    assert!(!should_spawn_entity_for_gametype(&ffa_team, GT_CTF));

    let tourney_single = make_vars(&[
        ("classname", "item_armor_body"),
        ("gametype", "tournament single"),
    ]);
    assert!(!should_spawn_entity_for_gametype(&tourney_single, GT_FFA));
    assert!(should_spawn_entity_for_gametype(
        &tourney_single,
        GT_TOURNAMENT
    ));
    assert!(should_spawn_entity_for_gametype(
        &tourney_single,
        GT_SINGLE_PLAYER
    ));
    assert!(!should_spawn_entity_for_gametype(&tourney_single, GT_TEAM));
    assert!(!should_spawn_entity_for_gametype(&tourney_single, GT_CTF));

    let ctf_only = make_vars(&[("classname", "weapon_railgun"), ("gametype", "ctf")]);
    assert!(!should_spawn_entity_for_gametype(&ctf_only, GT_FFA));
    assert!(!should_spawn_entity_for_gametype(&ctf_only, GT_TEAM));
    assert!(should_spawn_entity_for_gametype(&ctf_only, GT_CTF));

    // Empty "gametype" key is ignored (entity still spawns).
    let empty_gt = make_vars(&[("classname", "item_health"), ("gametype", "  ")]);
    assert!(should_spawn_entity_for_gametype(&empty_gt, GT_FFA));
    assert!(should_spawn_entity_for_gametype(&empty_gt, GT_TEAM));

    // CTF flags only spawn in GT_CTF, never in FFA, Tournament, Single Player, or TDM.
    for flag_class in ["team_CTF_redflag", "team_CTF_blueflag"] {
        let flag = make_vars(&[("classname", flag_class)]);
        assert!(!should_spawn_entity_for_gametype(&flag, GT_FFA));
        assert!(!should_spawn_entity_for_gametype(&flag, GT_TOURNAMENT));
        assert!(!should_spawn_entity_for_gametype(&flag, GT_SINGLE_PLAYER));
        assert!(!should_spawn_entity_for_gametype(&flag, GT_TEAM));
        assert!(should_spawn_entity_for_gametype(&flag, GT_CTF));
    }
}

fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn assert_no_overlapping_items(items: &[GEntity], label: &str) {
    for (i, a) in items.iter().enumerate() {
        for b in items.iter().skip(i + 1) {
            let d = dist3(a.origin, b.origin);
            assert!(
                d > 8.0,
                "{label}: overlapping items {} at {:?} and {} at {:?} (distance={d:.2})",
                a.classname,
                a.origin,
                b.classname,
                b.origin
            );
        }
    }
}

fn has_item_near(items: &[GEntity], classname: &str, pos: [f32; 3]) -> bool {
    items
        .iter()
        .any(|e| e.classname == classname && dist3(e.origin, pos) <= 8.0)
}

#[test]
fn asset_q3dm6_gametype_item_filtering_and_zero_overlaps() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };
    let Ok(bytes) = paks.load_bsp("q3dm6") else {
        return;
    };
    let cm = ClipMap::load(&bytes).expect("parse maps/q3dm6.bsp");

    let spawn_items = |gt: i32| -> Vec<GEntity> {
        spawn_map_entities_for_gametype(&cm.entity_string, gt)
            .into_iter()
            .filter(|e| e.s.e_type == ET_ITEM)
            .collect()
    };
    let ffa_items = spawn_items(GT_FFA);
    let sp_items = spawn_items(GT_SINGLE_PLAYER);
    let tdm_items = spawn_items(GT_TEAM);

    // Each overlapping q3dm6 coordinate pair: (ffa_class, tdm_class, origin).
    let exclusive_pairs = [
        (
            "holdable_teleporter",
            "ammo_bullets",
            [-1600.0, -192.0, 529.0],
        ),
        ("item_health_large", "item_health", [-192.0, -576.0, 272.0]),
        (
            "item_armor_combat",
            "item_armor_body",
            [256.0, -1344.0, 208.0],
        ),
        ("item_health_mega", "ammo_rockets", [-1216.0, 64.0, 529.0]),
    ];

    for (ffa_cls, tdm_cls, pos) in exclusive_pairs {
        assert!(
            has_item_near(&ffa_items, ffa_cls, pos),
            "q3dm6 FFA must spawn {ffa_cls} at {pos:?}"
        );
        assert!(
            !has_item_near(&ffa_items, tdm_cls, pos),
            "q3dm6 FFA must NOT spawn notfree {tdm_cls} at {pos:?}"
        );
        assert!(
            has_item_near(&tdm_items, tdm_cls, pos),
            "q3dm6 TDM must spawn notfree {tdm_cls} at {pos:?}"
        );
        assert!(
            !has_item_near(&tdm_items, ffa_cls, pos),
            "q3dm6 TDM must NOT spawn notteam {ffa_cls} at {pos:?}"
        );
    }

    assert_no_overlapping_items(&ffa_items, "q3dm6 FFA");
    assert_no_overlapping_items(&sp_items, "q3dm6 Single Player");
    assert_no_overlapping_items(&tdm_items, "q3dm6 TDM");
    assert_eq!(
        ffa_items.len(),
        sp_items.len(),
        "q3dm6 has no notsingle keys so FFA and Single Player spawn the exact same item set"
    );

    // Verify CTF flags on real `maps/q3ctf1.bsp` only spawn in GT_CTF.
    if let Ok(ctf_bytes) = paks.load_bsp("q3ctf1") {
        let ctf_cm = ClipMap::load(&ctf_bytes).expect("parse maps/q3ctf1.bsp");
        let count_flags = |gt: i32| -> usize {
            spawn_map_entities_for_gametype(&ctf_cm.entity_string, gt)
                .into_iter()
                .filter(|e| e.classname == "team_CTF_redflag" || e.classname == "team_CTF_blueflag")
                .count()
        };
        assert_eq!(count_flags(GT_FFA), 0, "q3ctf1 FFA must spawn 0 CTF flags");
        assert_eq!(count_flags(GT_TEAM), 0, "q3ctf1 TDM must spawn 0 CTF flags");
        assert_eq!(count_flags(GT_CTF), 2, "q3ctf1 CTF must spawn both flags");
    }
}

fn open_stock_paks() -> Option<PakSet> {
    for candidate in [DEFAULT_BASEDIR, "baseq3", "../../baseq3"] {
        let path = Path::new(candidate);
        if path.is_dir()
            && let Ok(paks) = PakSet::open(path)
        {
            return Some(paks);
        }
    }
    None
}

#[test]
fn spawn_map_entities_supports_info_notnull_targets_and_triggers() {
    let lump = r#"
    { "classname" "info_notnull" "targetname" "jp_apex" "origin" "128 -256 512" }
    { "classname" "info_camp" "targetname" "camp1" "origin" "10 20 30" }
    { "classname" "target_location" "message" "Railgun" "origin" "40 50 60" }
    { "classname" "target_teleporter" "targetname" "tp_trig" "target" "tp_dest" "origin" "0 0 100" }
    { "classname" "misc_teleporter_dest" "targetname" "tp_dest" "origin" "816 64 348" "angle" "180" }
    { "classname" "target_push" "targetname" "wind1" "origin" "0 0 64" "angle" "-1" }
    { "classname" "trigger_teleport" "model" "*1" "target" "tp_dest" }
    { "classname" "trigger_hurt" "model" "*2" }
    { "classname" "trigger_multiple" "model" "*3" "target" "wind1" }
    { "classname" "trigger_always" "target" "tp_trig" }
    "#;

    let ents = spawn_map_entities(lump);
    assert_eq!(ents.len(), 10, "all 10 target/trigger entities must spawn");

    // info_notnull populates s.origin, s.pos.tr_base, current_origin, TR_STATIONARY
    let notnull = &ents[0];
    assert_eq!(notnull.classname, "info_notnull");
    assert_eq!(notnull.targetname, "jp_apex");
    assert_eq!(notnull.s.origin, [128.0, -256.0, 512.0]);
    assert_eq!(notnull.s.pos.tr_base, [128.0, -256.0, 512.0]);
    assert_eq!(notnull.current_origin, [128.0, -256.0, 512.0]);
    assert_eq!(notnull.s.pos.tr_type, TR_STATIONARY);

    // misc_teleporter_dest preserves origin and angle
    let dest = &ents[4];
    assert_eq!(dest.classname, "misc_teleporter_dest");
    assert_eq!(dest.s.origin, [816.0, 64.0, 348.0]);
    assert_eq!(dest.s.angles, [0.0, 180.0, 0.0]);

    // target_push initializes default speed 1000 upward for angle -1
    let push = &ents[5];
    assert_eq!(push.classname, "target_push");
    assert!((push.s.origin2[2] - 1000.0).abs() < 1e-3);

    // trigger_teleport, trigger_hurt, trigger_multiple, trigger_always
    assert_eq!(ents[6].s.e_type, ET_TELEPORT_TRIGGER);
    assert_eq!(ents[7].damage, 5, "trigger_hurt default damage is 5");
    assert!(
        (ents[8].wait - 0.5).abs() < 1e-5,
        "trigger_multiple default wait is 0.5"
    );
    assert_eq!(ents[9].classname, "trigger_always");
}

#[test]
fn asset_q3dm6_all_three_info_notnull_jumppads_resolve_and_launch() {
    let Some(paks) = open_stock_paks() else {
        return;
    };
    let Ok(bytes) = paks.load_bsp("q3dm6") else {
        return;
    };
    let cm = ClipMap::load(&bytes).expect("parse maps/q3dm6.bsp");
    let mut ents = spawn_map_entities(&cm.entity_string);

    let mut push_indices = Vec::new();
    for (idx, ent) in ents.iter_mut().enumerate() {
        if ent.classname == "trigger_push" {
            assert!(
                apply_brush_model_bounds(ent, &cm),
                "q3dm6 trigger_push {idx} must resolve brush model {}",
                ent.model
            );
            push_indices.push(idx);
        }
    }
    assert_eq!(
        push_indices.len(),
        3,
        "maps/q3dm6.bsp has exactly 3 trigger_push jump pads"
    );

    let mut prng = 4242;
    for &idx in &push_indices {
        let target_name = ents[idx].target.clone();
        let target_idx = find_by_targetname(&ents, &target_name, 0)
            .unwrap_or_else(|| panic!("q3dm6 jump pad {idx} target {target_name} must exist"));
        assert_eq!(
            ents[target_idx].classname, "info_notnull",
            "q3dm6 jump pad target {target_name} is info_notnull"
        );
        let apex = ents[target_idx].s.origin;
        let (absmin, absmax) = entity_abs_bounds(&ents[idx]);
        let pad_mid = [
            f32::midpoint(absmin[0], absmax[0]),
            f32::midpoint(absmin[1], absmax[1]),
            f32::midpoint(absmin[2], absmax[2]),
        ];

        let vel = aim_at_target(&mut ents, idx, DEFAULT_GRAVITY, &mut prng)
            .unwrap_or_else(|| panic!("q3dm6 jump pad {idx} -> {target_name} failed AimAtTarget"));
        assert!(ents[idx].inuse, "q3dm6 jump pad {idx} must remain active");
        assert!(vel.iter().all(|v| v.is_finite()), "finite velocity {vel:?}");
        assert!(
            vel[2] > 500.0,
            "q3dm6 jump pad {idx} must launch strongly upward, got vz={}",
            vel[2]
        );
        assert_eq!(ents[idx].s.origin2, vel, "s.origin2 stored");

        // Verify parabolic trajectory hits exact target apex.
        let t = vel[2] / DEFAULT_GRAVITY;
        let landed = [
            pad_mid[0] + vel[0] * t,
            pad_mid[1] + vel[1] * t,
            pad_mid[2] + vel[2] * t - 0.5 * DEFAULT_GRAVITY * t * t,
        ];
        assert!(
            dist3(landed, apex) < 0.5,
            "q3dm6 jump pad {idx} landed {landed:?} != apex {apex:?}"
        );

        let mut ps = PlayerState {
            pm_type: PM_NORMAL,
            pmove_framecount: 1,
            ..PlayerState::default()
        };
        assert_eq!(
            trigger_push_touch(&ents[idx], &mut ps),
            TriggerPushOutcome::Pushed {
                velocity: vel,
                event_status: JumpPadEventStatus::Emitted,
            },
            "q3dm6 jump pad {idx} must launch player and emit EV_JUMP_PAD"
        );
        let ev_idx = usize::try_from((ps.event_sequence - 1) & (MAX_PS_EVENTS - 1)).unwrap_or(0);
        assert_eq!(ps.events[ev_idx], EV_JUMP_PAD, "EV_JUMP_PAD queued");
    }
}

const STOCK_PAK0_MAPS: [&str; 30] = [
    "q3dm0",
    "q3dm1",
    "q3dm2",
    "q3dm3",
    "q3dm4",
    "q3dm5",
    "q3dm6",
    "q3dm7",
    "q3dm8",
    "q3dm9",
    "q3dm10",
    "q3dm11",
    "q3dm12",
    "q3dm13",
    "q3dm14",
    "q3dm15",
    "q3dm16",
    "q3dm17",
    "q3dm18",
    "q3dm19",
    "q3tourney1",
    "q3tourney2",
    "q3tourney3",
    "q3tourney4",
    "q3tourney5",
    "q3tourney6",
    "q3ctf1",
    "q3ctf2",
    "q3ctf3",
    "q3ctf4",
];

fn audit_stock_map_triggers(map_name: &str, bytes: &[u8], prng: &mut i32) -> (usize, usize) {
    let cm = ClipMap::load(bytes).unwrap_or_else(|e| panic!("parse {map_name}.bsp: {e}"));
    let raw_vars = parse_entity_lump(&cm.entity_string);

    // Stock id Software maps contain 3 known raw-BSP orphan triggers whose target entity
    // was deleted in Radiant (q3tourney6:t187, q3dm11:t319, q3dm11:t320).
    let raw_targetnames: Vec<String> = raw_vars
        .iter()
        .filter_map(|v| v.get("targetname").map(str::to_ascii_lowercase))
        .collect();

    let mut ents = spawn_map_entities(&cm.entity_string);
    let mut push_indices = Vec::new();
    let mut teleport_indices = Vec::new();
    for (idx, ent) in ents.iter_mut().enumerate() {
        if ent.classname == "trigger_push" {
            assert!(
                apply_brush_model_bounds(ent, &cm),
                "{map_name}: trigger_push {idx} must resolve brush model {}",
                ent.model
            );
            push_indices.push(idx);
        } else if ent.classname == "trigger_teleport" {
            assert!(
                apply_brush_model_bounds(ent, &cm),
                "{map_name}: trigger_teleport {idx} must resolve brush model {}",
                ent.model
            );
            teleport_indices.push(idx);
        }
    }

    let mut resolved_push = 0usize;
    for &idx in &push_indices {
        let target_name = ents[idx].target.clone();
        let exists_in_bsp = raw_targetnames
            .iter()
            .any(|tn| tn.eq_ignore_ascii_case(&target_name));
        if !exists_in_bsp {
            assert!(
                aim_at_target(&mut ents, idx, DEFAULT_GRAVITY, prng).is_none(),
                "{map_name}: orphan trigger_push {target_name} should fail AimAtTarget"
            );
            assert!(!ents[idx].inuse, "orphan trigger_push freed");
            continue;
        }
        let vel = aim_at_target(&mut ents, idx, DEFAULT_GRAVITY, prng).unwrap_or_else(|| {
            panic!(
                "{map_name}: trigger_push {idx} -> {target_name} MUST resolve target and compute launch velocity"
            )
        });
        assert!(
            ents[idx].inuse,
            "{map_name}: trigger_push {idx} must stay active"
        );
        assert!(
            vel.iter().all(|v| v.is_finite()) && vel[2] > 0.0,
            "{map_name}: trigger_push {idx} invalid launch vel {vel:?}"
        );
        resolved_push += 1;
    }

    let mut resolved_teleport = 0usize;
    for &idx in &teleport_indices {
        let target_name = ents[idx].target.clone();
        if !raw_targetnames
            .iter()
            .any(|tn| tn.eq_ignore_ascii_case(&target_name))
        {
            continue;
        }
        let trigger = ents[idx].clone();
        let mut ps = PlayerState {
            pm_type: PM_NORMAL,
            ..PlayerState::default()
        };
        let outcome = trigger_teleport_touch(&trigger, &ents, &mut ps, [0; 3], TEAM_FREE, prng)
            .unwrap_or_else(|| {
                panic!(
                    "{map_name}: trigger_teleport {idx} -> {target_name} MUST resolve destination"
                )
            });
        assert_ne!(
            ps.e_flags & EF_TELEPORT_BIT,
            0,
            "{map_name}: teleporter must toggle EF_TELEPORT_BIT"
        );
        let speed = (outcome.velocity[0] * outcome.velocity[0]
            + outcome.velocity[1] * outcome.velocity[1]
            + outcome.velocity[2] * outcome.velocity[2])
            .sqrt();
        assert!(
            (speed - TELEPORT_PUSH_SPEED).abs() < 1e-1,
            "{map_name}: teleporter exit speed must be ~400, got {speed}"
        );
        resolved_teleport += 1;
    }

    (resolved_push, resolved_teleport)
}

#[test]
fn asset_all_stock_pak0_maps_resolve_every_trigger_push_and_teleport_target() {
    let Some(paks) = open_stock_paks() else {
        return;
    };

    let mut maps_checked = 0usize;
    let mut total_resolved_push = 0usize;
    let mut total_resolved_teleport = 0usize;
    let mut prng = 9001;

    for map_name in STOCK_PAK0_MAPS {
        let Ok(bytes) = paks.load_bsp(map_name) else {
            continue;
        };
        maps_checked += 1;
        let (push_ok, tp_ok) = audit_stock_map_triggers(map_name, &bytes, &mut prng);
        total_resolved_push += push_ok;
        total_resolved_teleport += tp_ok;
    }

    assert_eq!(
        maps_checked, 30,
        "all 30 stock Q3A maps in pak0.pk3 must be audited"
    );
    assert_eq!(
        total_resolved_push, 148,
        "all 148 valid stock trigger_push jump pads must resolve across all 30 maps"
    );
    assert_eq!(
        total_resolved_teleport, 17,
        "all 17 valid stock trigger_teleport portals must resolve across all 30 maps"
    );
}
