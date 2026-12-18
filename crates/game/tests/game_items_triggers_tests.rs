//! Unit and real-BSP integration tests for `g_items` and `g_trigger`.

use std::path::Path;

use ioq3_game::bg_misc::{
    BG_NUM_ITEMS, TR_GRAVITY, TR_STATIONARY, bg_evaluate_trajectory, bg_find_item,
    bg_find_item_for_holdable, bg_find_item_for_powerup, bg_find_item_for_weapon, bg_itemlist,
    item_index,
};
use ioq3_game::bg_public::{
    DEFAULT_GRAVITY, EF_BOUNCE_HALF, EF_KAMIKAZE, EF_NODRAW, EF_TELEPORT_BIT, ET_ITEM,
    ET_PUSH_TRIGGER, ET_TELEPORT_TRIGGER, EV_EVENT_BITS, EV_GENERAL_SOUND, EV_GLOBAL_ITEM_PICKUP,
    EV_GLOBAL_SOUND, EV_ITEM_PICKUP, EV_ITEM_RESPAWN, EV_JUMP_PAD, EV_PLAYER_TELEPORT_IN,
    EV_PLAYER_TELEPORT_OUT, GItem, GT_FFA, GT_TEAM, HI_KAMIKAZE, HI_TELEPORTER, IT_HOLDABLE,
    MOD_TRIGGER_HURT, PERS_PLAYEREVENTS, PLAYEREVENT_DENIEDREWARD, PM_DEAD, PM_NORMAL,
    PM_SPECTATOR, PMF_TIME_KNOCKBACK, PW_FLIGHT, PW_QUAD, STAT_ARMOR, STAT_HEALTH,
    STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, STAT_WEAPONS, TEAM_BLUE, TEAM_FREE, TEAM_RED,
    TEAM_SPECTATOR, WP_GAUNTLET, WP_GRAPPLING_HOOK, WP_MACHINEGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER,
    WP_SHOTGUN,
};
use ioq3_game::g_items::{
    BounceOutcome, CONTENTS_TRIGGER, DEFAULT_WEAPON_RESPAWN, DEFAULT_WEAPON_TEAM_RESPAWN,
    DROPPED_ITEM_LIFETIME_MS, ENTITYNUM_WORLD, FL_DROPPED_ITEM, FL_TEAMMEMBER, FinishSpawnOutcome,
    GlobalPickupBroadcast, INFINITE, ITEM_RADIUS, ITEM_SPAWNFLAG_SUSPENDED, ItemPostPickup,
    ItemRegistry, ItemRules, MAX_AMMO, POWERUP_RESPAWN_SOUND, PickupPredictMode, RESPAWN_AMMO,
    RESPAWN_ARMOR, RESPAWN_HEALTH, RESPAWN_HOLDABLE, RESPAWN_MEGAHEALTH, RESPAWN_POWERUP,
    SVF_BROADCAST, SVF_SINGLECLIENT, UNLIMITED_AMMO, WeaponStayMode, add_ammo, bounce_item,
    check_powerup_denied_reward, drop_item, finish_spawning_item, finish_spawning_item_with_trace,
    launch_item, pickup_armor, pickup_health, pickup_holdable, pickup_powerup, pickup_weapon,
    respawn_item, respawn_teamed_item, touch_item,
};
use ioq3_game::g_spawn::{SpawnVars, parse_entity_lump, spawn_map_entities};
use ioq3_game::g_trigger::{
    DAMAGE_NO_PROTECTION, ELECTRO_SOUND, FLY_SOUND_DEBOUNCE_MS, FRAMETIME, FUNC_TIMER_START_ON,
    FuncTimerOutcome, JUMPPAD_SOUND, JumpPadEventStatus, TARGET_PUSH_BOUNCEPAD,
    TARGET_PUSH_DEFAULT_SPEED, TELEPORT_HOLD_TIME_MS, TELEPORT_PUSH_SPEED,
    TRIGGER_HURT_DEFAULT_DAMAGE, TRIGGER_HURT_NO_PROTECTION, TRIGGER_HURT_SILENT,
    TRIGGER_HURT_SLOW, TRIGGER_HURT_SLOW_INTERVAL_MS, TRIGGER_HURT_START_OFF,
    TRIGGER_MULTIPLE_BLUE_ONLY, TRIGGER_MULTIPLE_RED_ONLY, TRIGGER_TELEPORT_SPECTATOR,
    TargetPushOutcome, TeleportEffects, TriggerActiveState, TriggerHurtState,
    TriggerMultipleNextAction, TriggerMultipleThinkOutcome, TriggerPushOutcome, WINDFLY_SOUND,
    aim_at_target, angle_to_short, apply_brush_model_bounds, compute_jump_pad_velocity,
    entity_abs_bounds, func_timer_step, func_timer_use, init_func_timer, init_target_push,
    init_trigger_hurt, init_trigger_multiple, init_trigger_push, multi_wait, resolve_targets,
    spawn_trigger_entity, target_push_use, teleport_player, trigger_hurt_touch, trigger_hurt_use,
    trigger_multiple_think, trigger_multiple_touch, trigger_push_touch, trigger_teleport_touch,
};
use ioq3_game::g_utils::GEntity;
use ioq3_qcommon::cm_load::{CPlane, ClipMap};
use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;

fn approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected}, got {actual}"
    );
}

fn approx_vec(actual: [f32; 3], expected: [f32; 3], tol: f32, label: &str) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() <= tol,
            "{label}[{axis}]: expected {}, got {}",
            expected[axis],
            actual[axis]
        );
    }
}

fn fresh_player(health: i32, armor: i32) -> PlayerState {
    let mut ps = PlayerState {
        pm_type: PM_NORMAL,
        client_num: 2,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = health;
    ps.stats[STAT_MAX_HEALTH] = 100;
    ps.stats[STAT_ARMOR] = armor;
    ps
}

fn item_entity_by_classname(classname: &str) -> GEntity {
    let list = bg_itemlist();
    let idx = list
        .iter()
        .position(|item| item.classname == classname)
        .unwrap_or_else(|| panic!("missing item classname {classname}"));
    let mut ent = GEntity {
        inuse: true,
        classname: classname.to_owned(),
        item_index: Some(idx),
        physics_bounce: 0.5,
        ..GEntity::default()
    };
    ent.s.e_type = ET_ITEM;
    ent.s.modelindex = i32::try_from(idx).unwrap_or_else(|err| panic!("index fits i32: {err}"));
    ent
}

#[test]
fn add_ammo_caps_at_200_and_preserves_infinite_and_unlimited() {
    let mut ps = fresh_player(100, 0);

    add_ammo(&mut ps, WP_ROCKET_LAUNCHER, 15);
    assert_eq!(ps.ammo[WP_ROCKET_LAUNCHER], 15, "initial ammo added");

    add_ammo(&mut ps, WP_ROCKET_LAUNCHER, 250);
    assert_eq!(
        ps.ammo[WP_ROCKET_LAUNCHER], MAX_AMMO,
        "normal ammo capped at 200"
    );

    ps.ammo[WP_GAUNTLET] = UNLIMITED_AMMO;
    add_ammo(&mut ps, WP_GAUNTLET, 50);
    assert_eq!(
        ps.ammo[WP_GAUNTLET], UNLIMITED_AMMO,
        "unlimited sentinel preserved"
    );

    add_ammo(&mut ps, WP_RAILGUN, INFINITE);
    assert_eq!(ps.ammo[WP_RAILGUN], INFINITE, "INFINITE ammo assigned");
    add_ammo(&mut ps, WP_RAILGUN, 10);
    assert_eq!(
        ps.ammo[WP_RAILGUN], INFINITE,
        "INFINITE ammo preserved on subsequent adds"
    );

    add_ammo(&mut ps, 999, 10);
}

#[test]
fn pickup_health_normal_small_and_megahealth_caps() {
    let rules = ItemRules::default();
    let mut seed = 101;

    let mut ps = fresh_player(85, 0);
    let mut med = item_entity_by_classname("item_health");
    let out = touch_item(
        &mut med,
        &mut ps,
        1000,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("normal health picked up at 85 HP");
    assert_eq!(ps.stats[STAT_HEALTH], 100, "normal health capped at 100");
    assert_eq!(
        out.respawn_seconds, RESPAWN_HEALTH,
        "normal health respawn 35s"
    );
    assert_eq!(
        out.nextthink,
        1000 + RESPAWN_HEALTH * 1000,
        "nextthink scheduled"
    );
    assert_ne!(med.s.e_flags & EF_NODRAW, 0, "picked up item hidden");
    assert_eq!(out.event, EV_ITEM_PICKUP, "pickup event emitted");
    assert_eq!(out.pickup_sound, "sound/items/n_health.wav", "pickup sound");

    let mut med2 = item_entity_by_classname("item_health");
    assert!(
        touch_item(
            &mut med2,
            &mut ps,
            2000,
            &rules,
            PickupPredictMode::Predictable,
            &mut seed,
        )
        .is_none(),
        "normal health rejected at full health"
    );

    let mut small = item_entity_by_classname("item_health_small");
    let small_out = touch_item(
        &mut small,
        &mut ps,
        2000,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("small health picked up over 100");
    assert_eq!(ps.stats[STAT_HEALTH], 105, "small health goes over 100");
    assert_eq!(
        small_out.respawn_seconds, RESPAWN_HEALTH,
        "small health respawn"
    );

    let mut mega = item_entity_by_classname("item_health_mega");
    let mega_out = touch_item(
        &mut mega,
        &mut ps,
        3000,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("megahealth picked up at 105");
    assert_eq!(ps.stats[STAT_HEALTH], 200, "megahealth capped at 200");
    assert_eq!(
        mega_out.respawn_seconds, RESPAWN_MEGAHEALTH,
        "megahealth respawn 35s"
    );

    let mut mega2 = item_entity_by_classname("item_health_mega");
    assert!(
        touch_item(
            &mut mega2,
            &mut ps,
            4000,
            &rules,
            PickupPredictMode::Predictable,
            &mut seed,
        )
        .is_none(),
        "megahealth rejected at 200 HP"
    );
}

#[test]
fn pickup_health_dead_rejection_and_custom_count() {
    let rules = ItemRules::default();
    let mut seed = 102;

    let mut dead = fresh_player(0, 0);
    let mut large = item_entity_by_classname("item_health_large");
    assert!(
        touch_item(
            &mut large,
            &mut dead,
            5000,
            &rules,
            PickupPredictMode::Predictable,
            &mut seed,
        )
        .is_none(),
        "dead player cannot pick up items"
    );

    let mut ps_custom = fresh_player(50, 0);
    let mut custom = item_entity_by_classname("item_health");
    custom.count = 10;
    let item = bg_find_item("25 Health").expect("25 Health item");
    assert_eq!(
        pickup_health(&custom, item, &mut ps_custom),
        RESPAWN_HEALTH,
        "custom health respawn"
    );
    assert_eq!(ps_custom.stats[STAT_HEALTH], 60, "custom count applied");
}

#[test]
fn pickup_armor_caps_at_200_and_respawns_in_25s() {
    let rules = ItemRules::default();
    let mut seed = 202;
    let mut ps = fresh_player(100, 140);

    let mut body = item_entity_by_classname("item_armor_body");
    let out = touch_item(
        &mut body,
        &mut ps,
        5000,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("red armor picked up at 140");
    assert_eq!(ps.stats[STAT_ARMOR], 200, "armor capped at 200");
    assert_eq!(out.respawn_seconds, RESPAWN_ARMOR, "armor respawn 25s");
    assert_eq!(
        out.nextthink,
        5000 + RESPAWN_ARMOR * 1000,
        "armor nextthink"
    );

    let mut shard = item_entity_by_classname("item_armor_shard");
    assert!(
        touch_item(
            &mut shard,
            &mut ps,
            6000,
            &rules,
            PickupPredictMode::Predictable,
            &mut seed,
        )
        .is_none(),
        "armor shard rejected at 200 armor"
    );

    let mut ps2 = fresh_player(100, 10);
    let combat = bg_find_item("Armor").expect("combat armor");
    assert_eq!(pickup_armor(combat, &mut ps2), RESPAWN_ARMOR, "respawn 25s");
    assert_eq!(ps2.stats[STAT_ARMOR], 60, "50 combat armor added");
}

#[test]
fn pickup_weapon_ffa_tdm_dropped_grapple_and_weapon_stay() {
    let rl_item = bg_find_item_for_weapon(WP_ROCKET_LAUNCHER).expect("rocket launcher item");

    let ffa = ItemRules::default();
    let mut ps = fresh_player(100, 0);
    ps.ammo[WP_ROCKET_LAUNCHER] = 4;
    let map_rl = item_entity_by_classname("weapon_rocketlauncher");
    assert_eq!(
        pickup_weapon(&map_rl, rl_item, &mut ps, &ffa),
        DEFAULT_WEAPON_RESPAWN,
        "FFA weapon respawn 5s"
    );
    assert_ne!(
        ps.stats[STAT_WEAPONS] & (1 << WP_ROCKET_LAUNCHER),
        0,
        "weapon bit set"
    );
    assert_eq!(ps.ammo[WP_ROCKET_LAUNCHER], 10, "topped up to minimum 10");

    assert_eq!(
        pickup_weapon(&map_rl, rl_item, &mut ps, &ffa),
        DEFAULT_WEAPON_RESPAWN,
        "FFA weapon respawn still 5s"
    );
    assert_eq!(
        ps.ammo[WP_ROCKET_LAUNCHER], 11,
        "single extra rocket when already >= 10"
    );

    let mut dropped_rl = item_entity_by_classname("weapon_rocketlauncher");
    dropped_rl.flags |= FL_DROPPED_ITEM;
    let _ = pickup_weapon(&dropped_rl, rl_item, &mut ps, &ffa);
    assert_eq!(
        ps.ammo[WP_ROCKET_LAUNCHER], 21,
        "dropped weapon gives full 10 rockets"
    );

    let mut empty_rl = item_entity_by_classname("weapon_rocketlauncher");
    empty_rl.count = -1;
    let _ = pickup_weapon(&empty_rl, rl_item, &mut ps, &ffa);
    assert_eq!(
        ps.ammo[WP_ROCKET_LAUNCHER], 21,
        "negative ent.count adds 0 ammo"
    );

    let tdm = ItemRules {
        gametype: GT_TEAM,
        ..ItemRules::default()
    };
    assert_eq!(
        pickup_weapon(&map_rl, rl_item, &mut ps, &tdm),
        DEFAULT_WEAPON_TEAM_RESPAWN,
        "TDM weapon respawn 30s"
    );
    assert_eq!(
        ps.ammo[WP_ROCKET_LAUNCHER], 31,
        "TDM weapon gives full 10 rockets"
    );

    let grapple_item = bg_find_item_for_weapon(WP_GRAPPLING_HOOK).expect("grapple item");
    let grapple_ent = item_entity_by_classname("weapon_grapplinghook");
    let _ = pickup_weapon(&grapple_ent, grapple_item, &mut ps, &ffa);
    assert_eq!(
        ps.ammo[WP_GRAPPLING_HOOK], UNLIMITED_AMMO,
        "grappling hook has unlimited ammo"
    );

    let stay_rules = ItemRules {
        weapon_stay: WeaponStayMode::Stay,
        ..ItemRules::default()
    };
    let mut seed = 7;
    let mut stay_rl = item_entity_by_classname("weapon_rocketlauncher");
    let stay_out = touch_item(
        &mut stay_rl,
        &mut ps,
        1000,
        &stay_rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("weapon stay pickup succeeds");
    assert_eq!(
        stay_out.lifecycle,
        ItemPostPickup::StaysActive,
        "weapon stays active"
    );
    assert_eq!(
        stay_rl.s.e_flags & EF_NODRAW,
        0,
        "weapon stay does not hide entity"
    );
}

#[test]
fn pickup_ammo_and_holdables() {
    let rules = ItemRules::default();
    let mut seed = 303;
    let mut ps = fresh_player(100, 0);

    ps.ammo[WP_SHOTGUN] = 195;
    let mut shells = item_entity_by_classname("ammo_shells");
    let ammo_out = touch_item(
        &mut shells,
        &mut ps,
        1000,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("shells picked up at 195");
    assert_eq!(ps.ammo[WP_SHOTGUN], 200, "shells capped at 200");
    assert_eq!(ammo_out.respawn_seconds, RESPAWN_AMMO, "ammo respawn 40s");

    let mut shells2 = item_entity_by_classname("ammo_shells");
    assert!(
        touch_item(
            &mut shells2,
            &mut ps,
            1500,
            &rules,
            PickupPredictMode::Predictable,
            &mut seed,
        )
        .is_none(),
        "ammo rejected when already at 200"
    );

    let tele_item = bg_find_item_for_holdable(HI_TELEPORTER).expect("teleporter holdable");
    let tele_idx = item_index(tele_item).expect("teleporter index");
    let mut tele = item_entity_by_classname("holdable_teleporter");
    let hold_out = touch_item(
        &mut tele,
        &mut ps,
        2000,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("holdable picked up into empty slot");
    assert_eq!(
        ps.stats[STAT_HOLDABLE_ITEM],
        i32::try_from(tele_idx).expect("index fits i32"),
        "STAT_HOLDABLE_ITEM stores item index"
    );
    assert_eq!(
        hold_out.respawn_seconds, RESPAWN_HOLDABLE,
        "holdable respawn 60s"
    );

    let mut medkit = item_entity_by_classname("holdable_medkit");
    assert!(
        touch_item(
            &mut medkit,
            &mut ps,
            2500,
            &rules,
            PickupPredictMode::Predictable,
            &mut seed,
        )
        .is_none(),
        "cannot pick up second holdable while carrying one"
    );

    let mut kami_ps = fresh_player(100, 0);
    let kami_item = GItem {
        classname: "holdable_kamikaze".to_owned(),
        gi_type: IT_HOLDABLE,
        gi_tag: i32::try_from(HI_KAMIKAZE).expect("HI_KAMIKAZE fits i32"),
        ..GItem::default()
    };
    assert_eq!(
        pickup_holdable(99, &kami_item, &mut kami_ps),
        RESPAWN_HOLDABLE,
        "kamikaze respawn 60s"
    );
    assert_ne!(kami_ps.e_flags & EF_KAMIKAZE, 0, "EF_KAMIKAZE flag set");
}

#[test]
fn pickup_powerups_timers_and_broadcast() {
    let rules = ItemRules::default();
    let mut seed = 304;
    let mut ps = fresh_player(100, 0);

    let mut quad = item_entity_by_classname("item_quad");
    let quad_out = touch_item(
        &mut quad,
        &mut ps,
        12_345,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("quad picked up");
    assert_eq!(
        ps.powerups[PW_QUAD], 42_000,
        "12345 rounded to 12000 + 30*1000 = 42000"
    );
    assert_eq!(
        quad_out.respawn_seconds, RESPAWN_POWERUP,
        "powerup respawn 120s"
    );
    assert_eq!(
        quad_out.predict_mode,
        PickupPredictMode::NonPredictable,
        "powerups force non-predictable event"
    );
    assert_eq!(
        ps.external_event & !EV_EVENT_BITS,
        EV_ITEM_PICKUP,
        "non-predictable EV_ITEM_PICKUP written to external_event"
    );
    assert_eq!(
        quad_out.global_broadcast,
        GlobalPickupBroadcast::AllClients {
            event: EV_GLOBAL_ITEM_PICKUP,
            event_parm: quad.s.modelindex,
            sv_flags: SVF_BROADCAST,
        },
        "global broadcast emitted when noglobalsound == 0"
    );

    let mut local_quad = item_entity_by_classname("item_quad");
    local_quad.speed = 1.0;
    let stacked_out = touch_item(
        &mut local_quad,
        &mut ps,
        15_999,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("second quad stacked");
    assert_eq!(
        ps.powerups[PW_QUAD], 72_000,
        "second quad adds +30000ms to existing timer"
    );
    assert_eq!(
        stacked_out.global_broadcast,
        GlobalPickupBroadcast::SingleClient {
            event: EV_GLOBAL_ITEM_PICKUP,
            event_parm: local_quad.s.modelindex,
            sv_flags: SVF_SINGLECLIENT,
            client_num: ps.client_num,
        },
        "noglobalsound limits broadcast to single client"
    );
}

#[test]
fn powerup_custom_count_and_denied_anti_reward() {
    let quad_item = bg_find_item_for_powerup(PW_QUAD).expect("quad item");
    let mut ps_custom = fresh_player(100, 0);
    let mut custom_quad = item_entity_by_classname("item_quad");
    custom_quad.count = 15;
    assert_eq!(
        pickup_powerup(&custom_quad, quad_item, &mut ps_custom, 5_678),
        RESPAWN_POWERUP,
        "custom powerup respawn"
    );
    assert_eq!(
        ps_custom.powerups[PW_QUAD], 20_000,
        "5678 -> 5000 + 15000 = 20000"
    );

    let mut enemy = fresh_player(100, 0);
    enemy.origin = [0.0, 0.0, 0.0];
    enemy.viewangles = [0.0, 0.0, 0.0];
    assert!(
        check_powerup_denied_reward(
            [100.0, 0.0, 0.0],
            GT_FFA,
            TEAM_FREE,
            TEAM_FREE,
            &mut enemy,
            |_, _| true,
        ),
        "nearby facing enemy gets denied reward"
    );
    assert_ne!(
        enemy.persistant[PERS_PLAYEREVENTS] & PLAYEREVENT_DENIEDREWARD,
        0,
        "PLAYEREVENT_DENIEDREWARD bit toggled"
    );
    assert!(
        !check_powerup_denied_reward(
            [100.0, 0.0, 0.0],
            GT_TEAM,
            TEAM_RED,
            TEAM_RED,
            &mut enemy,
            |_, _| true,
        ),
        "teammate does not receive denied reward"
    );
}

#[test]
fn respawn_item_wait_override_and_teamed_respawn() {
    let rules = ItemRules::default();
    let mut seed = 404;

    let mut one_shot = item_entity_by_classname("item_armor_combat");
    one_shot.wait = -1.0;
    one_shot.target = "door_open".to_owned();
    let mut ps = fresh_player(100, 0);
    let out = touch_item(
        &mut one_shot,
        &mut ps,
        1000,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("one-shot armor pickup");
    assert_eq!(
        out.lifecycle,
        ItemPostPickup::UnlinkAfterEvent,
        "wait -1 unlinks after event"
    );
    assert_eq!(
        out.fire_target.as_deref(),
        Some("door_open"),
        "item target reported"
    );

    let mut quad = item_entity_by_classname("item_quad");
    quad.s.e_flags |= EF_NODRAW;
    quad.nextthink = 50_000;
    let resp = respawn_item(&mut quad);
    assert_eq!(quad.s.e_flags & EF_NODRAW, 0, "EF_NODRAW cleared");
    assert_eq!(quad.nextthink, 0, "nextthink cleared");
    assert_eq!(
        quad.s.event & !EV_EVENT_BITS,
        EV_ITEM_RESPAWN,
        "EV_ITEM_RESPAWN attached"
    );
    assert_eq!(resp.contents, CONTENTS_TRIGGER, "CONTENTS_TRIGGER restored");
    let ann = resp.announcement.expect("powerup respawn announcement");
    assert_eq!(ann.event, EV_GLOBAL_SOUND, "global powerup respawn sound");
    assert_eq!(ann.sound, POWERUP_RESPAWN_SOUND, "powerup sound path");

    quad.speed = 1.0;
    let resp_local = respawn_item(&mut quad);
    assert_eq!(
        resp_local.announcement.expect("local announcement").event,
        EV_GENERAL_SOUND,
        "noglobalsound uses EV_GENERAL_SOUND"
    );

    let mut t0 = item_entity_by_classname("item_armor_combat");
    t0.team = "armor_group".to_owned();
    t0.s.e_flags |= EF_NODRAW;
    let mut t1 = item_entity_by_classname("item_armor_body");
    t1.team = "armor_group".to_owned();
    t1.s.e_flags |= EF_NODRAW;
    let mut team_ents = [t0, t1];
    let team_resp = respawn_teamed_item(&mut team_ents, 0, &mut seed).expect("team pick");
    assert!(team_resp.entity_index < 2, "picked valid team member index");
    assert_eq!(
        team_ents[team_resp.entity_index].s.e_flags & EF_NODRAW,
        0,
        "chosen team member unhidden"
    );
}

#[test]
fn drop_item_launch_trajectory_and_bounce_item() {
    let rules = ItemRules::default();
    let mut seed = 405;
    let rl_idx = item_index(bg_find_item_for_weapon(WP_ROCKET_LAUNCHER).expect("rl")).expect("idx");

    let mut owner = GEntity::default();
    owner.s.pos.tr_base = [100.0, 200.0, 50.0];
    owner.s.apos.tr_base = [30.0, 90.0, 0.0];
    let mut tossed = drop_item(&owner, rl_idx, 0.0, 2000, &mut seed).expect("drop_item");
    assert_eq!(tossed.s.pos.tr_type, TR_GRAVITY, "TR_GRAVITY trajectory");
    assert_eq!(tossed.s.pos.tr_time, 2000, "tr_time = level_time");
    assert_eq!(tossed.s.modelindex2, 1, "modelindex2 = 1 for dropped");
    assert_ne!(tossed.flags & FL_DROPPED_ITEM, 0, "FL_DROPPED_ITEM set");
    assert_ne!(tossed.s.e_flags & EF_BOUNCE_HALF, 0, "EF_BOUNCE_HALF set");
    assert_eq!(
        tossed.nextthink,
        2000 + DROPPED_ITEM_LIFETIME_MS,
        "30s auto-remove"
    );
    assert_eq!(tossed.mins, [-ITEM_RADIUS; 3], "item mins");
    assert_eq!(tossed.maxs, [ITEM_RADIUS; 3], "item maxs");
    approx(tossed.s.pos.tr_delta[0], 0.0, 1e-3, "yaw 90 vx");
    approx(tossed.s.pos.tr_delta[1], 150.0, 1e-3, "yaw 90 vy");
    assert!(
        (150.0..=250.0).contains(&tossed.s.pos.tr_delta[2]),
        "vertical toss speed in [150, 250], got {}",
        tossed.s.pos.tr_delta[2]
    );

    let pos_after_half_sec = bg_evaluate_trajectory(&tossed.s.pos, 2500).expect("eval gravity");
    approx(pos_after_half_sec[1], 275.0, 1e-2, "moved +75u along +Y");
    let expected_z = 50.0 + tossed.s.pos.tr_delta[2] * 0.5 - 0.5 * DEFAULT_GRAVITY * 0.25;
    approx(pos_after_half_sec[2], expected_z, 1e-2, "gravity z arc");

    let mut ps = fresh_player(100, 0);
    let dropped_out = touch_item(
        &mut tossed,
        &mut ps,
        2500,
        &rules,
        PickupPredictMode::Predictable,
        &mut seed,
    )
    .expect("dropped weapon picked up");
    assert_eq!(
        dropped_out.lifecycle,
        ItemPostPickup::FreeAfterEvent,
        "dropped item freed after pickup"
    );

    let mut falling =
        launch_item(rl_idx, [0.0, 0.0, 64.0], [100.0, 0.0, -200.0], 1000).expect("launch_item");
    let floor_hit = TraceResult {
        fraction: 0.5,
        endpos: [5.0, 0.0, 15.0],
        plane: CPlane {
            normal: [0.0, 0.0, 1.0],
            dist: 0.0,
            signbits: 0,
        },
        ..TraceResult::default()
    };
    let rebound = bounce_item(&mut falling, &floor_hit, 1000, 1100, ENTITYNUM_WORLD);
    assert!(
        matches!(rebound, BounceOutcome::Bounced { velocity, .. } if velocity[2] > 40.0),
        "fast impact rebounds upward, got {rebound:?}"
    );
    falling.s.pos.tr_delta = [0.0, 0.0, -20.0];
    falling.s.pos.tr_time = 1100;
    let stopped = bounce_item(&mut falling, &floor_hit, 1100, 1100, ENTITYNUM_WORLD);
    assert_eq!(
        stopped,
        BounceOutcome::Stopped {
            origin: [5.0, 0.0, 16.0],
            ground_entity_num: ENTITYNUM_WORLD,
        },
        "slow floor hit stops item"
    );
    assert_eq!(
        falling.s.pos.tr_type, TR_STATIONARY,
        "stopped item stationary"
    );
}

#[test]
fn finish_spawning_item_and_item_registry() {
    let mut seed = 406;

    let mut suspended = item_entity_by_classname("item_health");
    suspended.spawnflags = ITEM_SPAWNFLAG_SUSPENDED;
    suspended.s.origin = [10.0, 20.0, 100.0];
    assert_eq!(
        finish_spawning_item(&mut suspended, None, 0, &mut seed),
        FinishSpawnOutcome::Active {
            origin: [10.0, 20.0, 100.0],
            ground_entity_num: 0,
            contents: CONTENTS_TRIGGER,
        },
        "suspended item keeps exact origin"
    );

    let mut floor_item = item_entity_by_classname("item_health");
    floor_item.s.origin = [0.0, 0.0, 128.0];
    let drop_out = finish_spawning_item_with_trace(
        &mut floor_item,
        0,
        &mut seed,
        |_start, _end, _mins, _maxs| TraceResult {
            fraction: 0.025,
            endpos: [0.0, 0.0, 15.0],
            ..TraceResult::default()
        },
    );
    assert_eq!(
        drop_out,
        FinishSpawnOutcome::Active {
            origin: [0.0, 0.0, 15.0],
            ground_entity_num: ENTITYNUM_WORLD,
            contents: CONTENTS_TRIGGER,
        },
        "non-suspended item drops to floor"
    );

    let mut stuck = item_entity_by_classname("item_health");
    assert_eq!(
        finish_spawning_item_with_trace(&mut stuck, 0, &mut seed, |_, _, _, _| TraceResult {
            startsolid: true,
            ..TraceResult::default()
        }),
        FinishSpawnOutcome::StartSolidFreed,
        "startsolid frees item"
    );
    assert!(!stuck.inuse, "startsolid sets inuse = false");

    let mut team_mem = item_entity_by_classname("item_health");
    team_mem.flags |= FL_TEAMMEMBER;
    team_mem.spawnflags = ITEM_SPAWNFLAG_SUSPENDED;
    assert_eq!(
        finish_spawning_item(&mut team_mem, None, 0, &mut seed),
        FinishSpawnOutcome::HiddenUntilTriggered,
        "FL_TEAMMEMBER starts hidden"
    );

    let mut delayed_quad = item_entity_by_classname("item_quad");
    delayed_quad.spawnflags = ITEM_SPAWNFLAG_SUSPENDED;
    match finish_spawning_item(&mut delayed_quad, None, 1000, &mut seed) {
        FinishSpawnOutcome::DelayedPowerup { spawn_time } => {
            assert!(
                (31_000..=61_000).contains(&spawn_time),
                "powerup initial spawn in 1000 + [30s, 60s], got {spawn_time}"
            );
            assert_ne!(
                delayed_quad.s.e_flags & EF_NODRAW,
                0,
                "delayed powerup hidden"
            );
        }
        other => panic!("expected DelayedPowerup, got {other:?}"),
    }

    let mut reg = ItemRegistry::new();
    let mg_idx = item_index(bg_find_item_for_weapon(WP_MACHINEGUN).expect("mg")).expect("mg idx");
    let gaunt_idx = item_index(bg_find_item_for_weapon(WP_GAUNTLET).expect("g")).expect("g idx");
    let rl_idx = item_index(bg_find_item_for_weapon(WP_ROCKET_LAUNCHER).expect("rl")).expect("idx");
    assert!(reg.is_registered(mg_idx), "machinegun registered");
    assert!(reg.is_registered(gaunt_idx), "gauntlet registered");
    assert!(!reg.is_registered(rl_idx), "rocket launcher not yet");
    reg.register(rl_idx);
    let cs = reg.to_config_string();
    assert_eq!(
        cs.len(),
        BG_NUM_ITEMS,
        "CS_ITEMS length matches bg_numItems"
    );
    assert_eq!(cs.as_bytes()[rl_idx], b'1', "rl bit set in CS_ITEMS");
}

#[test]
fn aim_at_target_hits_exact_parabolic_apex() {
    let pad_origin = [100.0, -50.0, 20.0];
    let target_apex = [500.0, 250.0, 520.0];
    let gravity = DEFAULT_GRAVITY;

    let vel = compute_jump_pad_velocity(pad_origin, target_apex, gravity)
        .expect("valid upward jump pad trajectory");

    let expected_time = (500.0_f32 / (0.5 * gravity)).sqrt();
    approx(vel[2], expected_time * gravity, 1e-3, "vertical velocity");

    let reached_x = pad_origin[0] + vel[0] * expected_time;
    let reached_y = pad_origin[1] + vel[1] * expected_time;
    let reached_z =
        pad_origin[2] + vel[2] * expected_time - 0.5 * gravity * expected_time * expected_time;
    let apex_vz = vel[2] - gravity * expected_time;

    approx_vec(
        [reached_x, reached_y, reached_z],
        target_apex,
        1e-2,
        "parabolic apex position",
    );
    approx(apex_vz, 0.0, 1e-2, "vertical velocity at apex is zero");

    let vert = compute_jump_pad_velocity([0.0, 0.0, 0.0], [0.0, 0.0, 400.0], 800.0)
        .expect("vertical jump pad");
    approx_vec(vert, [0.0, 0.0, 800.0], 1e-3, "400u vertical under 800g");

    let mut pad = GEntity {
        inuse: true,
        classname: "trigger_push".to_owned(),
        target: "apex1".to_owned(),
        mins: [80.0, -70.0, 10.0],
        maxs: [120.0, -30.0, 30.0],
        ..GEntity::default()
    };
    init_trigger_push(&mut pad, None, 0);
    assert_eq!(pad.s.e_type, ET_PUSH_TRIGGER, "trigger_push e_type");
    assert_eq!(pad.nextthink, FRAMETIME, "AimAtTarget scheduled +100ms");

    let mut tgt = GEntity {
        inuse: true,
        classname: "target_position".to_owned(),
        targetname: "apex1".to_owned(),
        origin: target_apex,
        ..GEntity::default()
    };
    tgt.s.origin = target_apex;

    let mut ents = [pad, tgt];
    let mut seed = 11;
    let computed = aim_at_target(&mut ents, 0, gravity, &mut seed).expect("aim_at_target");
    approx_vec(computed, vel, 1e-3, "aim_at_target matches helper");
    assert_eq!(ents[0].s.origin2, computed, "stored into s.origin2");

    ents[1].s.origin[2] = 0.0;
    assert!(
        aim_at_target(&mut ents, 0, gravity, &mut seed).is_none(),
        "negative height fails"
    );
    assert!(!ents[0].inuse, "invalid jump pad freed");

    let orphan = GEntity {
        inuse: true,
        target: "nonexistent".to_owned(),
        ..GEntity::default()
    };
    let mut orphan_slice = [orphan];
    assert!(
        aim_at_target(&mut orphan_slice, 0, gravity, &mut seed).is_none(),
        "missing target fails"
    );
    assert!(!orphan_slice[0].inuse, "orphan jump pad freed");
}

#[test]
fn trigger_push_and_target_push_behavior() {
    let mut pad = GEntity {
        inuse: true,
        ..GEntity::default()
    };
    pad.s.number = 42;
    pad.s.origin2 = [300.0, 0.0, 700.0];

    let mut ps = fresh_player(100, 0);
    ps.pmove_framecount = 9;

    let first = trigger_push_touch(&pad, &mut ps);
    assert_eq!(
        first,
        TriggerPushOutcome::Pushed {
            velocity: [300.0, 0.0, 700.0],
            event_status: JumpPadEventStatus::Emitted,
        },
        "first touch launches and emits EV_JUMP_PAD"
    );
    assert_eq!(ps.velocity, [300.0, 0.0, 700.0], "player velocity updated");
    assert_eq!(ps.jumppad_ent, 42, "jumppad_ent stored");
    assert_eq!(ps.jumppad_frame, 9, "jumppad_frame stored");
    assert_eq!(ps.events[0], EV_JUMP_PAD, "EV_JUMP_PAD queued");
    assert_eq!(ps.event_parms[0], 1, "steep angle sets effect_num = 1");

    let second = trigger_push_touch(&pad, &mut ps);
    assert_eq!(
        second,
        TriggerPushOutcome::Pushed {
            velocity: [300.0, 0.0, 700.0],
            event_status: JumpPadEventStatus::SuppressedSamePad,
        },
        "same pad suppresses duplicate event"
    );
    assert_eq!(ps.event_sequence, 1, "event_sequence unchanged");

    ps.powerups[PW_FLIGHT] = 5000;
    assert_eq!(
        trigger_push_touch(&pad, &mut ps),
        TriggerPushOutcome::Ignored,
        "PW_FLIGHT ignores trigger_push"
    );
    ps.powerups[PW_FLIGHT] = 0;
    ps.pm_type = PM_SPECTATOR;
    assert_eq!(
        trigger_push_touch(&pad, &mut ps),
        TriggerPushOutcome::Ignored,
        "spectator ignores trigger_push"
    );

    let mut wind = GEntity {
        inuse: true,
        spawnflags: 0,
        ..GEntity::default()
    };
    wind.s.angles = [0.0, 0.0, 0.0];
    init_target_push(&mut wind, 500);
    approx_vec(
        wind.s.origin2,
        [TARGET_PUSH_DEFAULT_SPEED, 0.0, 0.0],
        1e-3,
        "default target_push speed 1000 along +X",
    );

    let mut runner = fresh_player(100, 0);
    let mut debounce = 0;
    assert_eq!(
        target_push_use(&wind, &mut runner, &mut debounce, 1000),
        TargetPushOutcome::Pushed {
            velocity: wind.s.origin2,
            sound: Some(WINDFLY_SOUND),
        },
        "first target_push plays windfly sound"
    );
    assert_eq!(
        debounce,
        1000 + FLY_SOUND_DEBOUNCE_MS,
        "1.5s sound debounce armed"
    );
    assert_eq!(
        target_push_use(&wind, &mut runner, &mut debounce, 2000),
        TargetPushOutcome::Pushed {
            velocity: wind.s.origin2,
            sound: None,
        },
        "sound debounced within 1500ms"
    );
    wind.spawnflags = TARGET_PUSH_BOUNCEPAD;
    assert_eq!(
        target_push_use(&wind, &mut runner, &mut debounce, 3000),
        TargetPushOutcome::Pushed {
            velocity: wind.s.origin2,
            sound: Some(JUMPPAD_SOUND),
        },
        "bouncepad spawnflag plays jumppad sound after debounce"
    );
}

#[test]
fn trigger_teleport_sets_origin_angles_bit_toggle_and_400_push() {
    let mut tele = GEntity {
        inuse: true,
        classname: "trigger_teleport".to_owned(),
        target: "dest1".to_owned(),
        ..GEntity::default()
    };
    tele.s.e_type = ET_TELEPORT_TRIGGER;

    let mut dest = GEntity {
        inuse: true,
        classname: "misc_teleporter_dest".to_owned(),
        targetname: "dest1".to_owned(),
        origin: [800.0, -200.0, 300.0],
        angles: [0.0, 90.0, 0.0],
        ..GEntity::default()
    };
    dest.s.origin = dest.origin;
    dest.s.angles = dest.angles;

    let ents = [tele.clone(), dest];
    let mut ps = fresh_player(100, 0);
    ps.origin = [10.0, 20.0, 30.0];
    let cmd_angles = [0, 1000, 0];
    let mut seed = 55;

    let out = trigger_teleport_touch(&tele, &ents, &mut ps, cmd_angles, TEAM_FREE, &mut seed)
        .expect("teleported to dest1");
    assert_eq!(out.dest_entity_index, Some(1), "picked dest entity 1");
    assert_eq!(out.source_origin, [10.0, 20.0, 30.0], "recorded source");
    assert_eq!(
        ps.origin,
        [800.0, -200.0, 301.0],
        "origin set to dest + (0, 0, 1)"
    );
    approx_vec(
        ps.velocity,
        [0.0, TELEPORT_PUSH_SPEED, 0.0],
        1e-2,
        "400 u/s push along yaw 90 (+Y)",
    );
    assert_eq!(ps.pm_time, TELEPORT_HOLD_TIME_MS, "pm_time = 160ms");
    assert_ne!(
        ps.pm_flags & PMF_TIME_KNOCKBACK,
        0,
        "PMF_TIME_KNOCKBACK set"
    );
    assert_eq!(ps.viewangles, [0.0, 90.0, 0.0], "viewangles set");
    assert_eq!(
        ps.delta_angles[1],
        angle_to_short(90.0).wrapping_sub(cmd_angles[1]),
        "delta_angles[YAW] updated via ANGLE2SHORT"
    );
    assert_ne!(ps.e_flags & EF_TELEPORT_BIT, 0, "EF_TELEPORT_BIT set");
    assert_eq!(
        out.effects,
        TeleportEffects::Standard {
            out_event: EV_PLAYER_TELEPORT_OUT,
            in_event: EV_PLAYER_TELEPORT_IN,
        },
        "teleport temp events emitted"
    );

    let _ = trigger_teleport_touch(&tele, &ents, &mut ps, cmd_angles, TEAM_FREE, &mut seed)
        .expect("second teleport");
    assert_eq!(
        ps.e_flags & EF_TELEPORT_BIT,
        0,
        "EF_TELEPORT_BIT toggled back off"
    );

    ps.pm_type = PM_DEAD;
    assert!(
        trigger_teleport_touch(&tele, &ents, &mut ps, cmd_angles, TEAM_FREE, &mut seed).is_none(),
        "dead player ignored by teleporter"
    );

    ps.pm_type = PM_NORMAL;
    tele.spawnflags = TRIGGER_TELEPORT_SPECTATOR;
    assert!(
        trigger_teleport_touch(&tele, &ents, &mut ps, cmd_angles, TEAM_FREE, &mut seed).is_none(),
        "non-spectator rejected by spectator teleporter"
    );
    let spec_out =
        trigger_teleport_touch(&tele, &ents, &mut ps, cmd_angles, TEAM_SPECTATOR, &mut seed)
            .expect("spectator allowed");
    assert_eq!(
        spec_out.effects,
        TeleportEffects::SpectatorSilent,
        "spectator teleport is silent"
    );

    let mut keep_ps = fresh_player(100, 0);
    keep_ps.velocity = [123.0, -45.0, 67.0];
    keep_ps.viewangles = [10.0, 20.0, 0.0];
    let _ = teleport_player(
        &mut keep_ps,
        [0; 3],
        TEAM_FREE,
        [50.0, 60.0, 70.0],
        [1_000_000.0, 0.0, 0.0],
    );
    assert_eq!(keep_ps.origin, [50.0, 60.0, 71.0], "origin updated");
    assert_eq!(
        keep_ps.velocity,
        [123.0, -45.0, 67.0],
        "noAngles preserves velocity"
    );
}

#[test]
fn trigger_hurt_flags_and_rate_limiting() {
    let mut hurt = GEntity {
        inuse: true,
        spawnflags: TRIGGER_HURT_START_OFF
            | TRIGGER_HURT_SILENT
            | TRIGGER_HURT_NO_PROTECTION
            | TRIGGER_HURT_SLOW,
        damage: 0,
        ..GEntity::default()
    };
    let mut state = init_trigger_hurt(&mut hurt, None);
    assert_eq!(
        hurt.damage, TRIGGER_HURT_DEFAULT_DAMAGE,
        "default hurt damage is 5"
    );
    assert_eq!(
        state.active,
        TriggerActiveState::Inactive,
        "START_OFF begins inactive"
    );

    let mut victim = GEntity {
        inuse: true,
        takedamage: true,
        ..GEntity::default()
    };
    assert!(
        trigger_hurt_touch(&hurt, &mut state, &victim, 1000).is_none(),
        "inactive trigger_hurt deals no damage"
    );

    assert_eq!(
        trigger_hurt_use(&mut state),
        TriggerActiveState::Active,
        "hurt_use activates trigger"
    );
    let hit = trigger_hurt_touch(&hurt, &mut state, &victim, 1000).expect("hurt fires");
    assert_eq!(hit.damage, 5, "default damage 5");
    assert_eq!(hit.dflags, DAMAGE_NO_PROTECTION, "NO_PROTECTION flag");
    assert_eq!(hit.means_of_death, MOD_TRIGGER_HURT, "MOD_TRIGGER_HURT");
    assert_eq!(hit.sound, None, "SILENT suppresses sound");
    assert_eq!(
        hit.next_damage_time,
        1000 + TRIGGER_HURT_SLOW_INTERVAL_MS,
        "SLOW rate is 1000ms"
    );
    assert!(
        trigger_hurt_touch(&hurt, &mut state, &victim, 1500).is_none(),
        "cooldown blocks mid-interval tick"
    );
    assert!(
        trigger_hurt_touch(&hurt, &mut state, &victim, 2000).is_some(),
        "fires again once 1000ms elapsed"
    );

    let mut fast_hurt = GEntity {
        inuse: true,
        damage: 25,
        ..GEntity::default()
    };
    let mut fast_state = init_trigger_hurt(&mut fast_hurt, None);
    let fast_hit = trigger_hurt_touch(&fast_hurt, &mut fast_state, &victim, 500).expect("fast hit");
    assert_eq!(fast_hit.damage, 25, "explicit damage");
    assert_eq!(fast_hit.dflags, 0, "standard protection");
    assert_eq!(fast_hit.sound, Some(ELECTRO_SOUND), "electro sound played");
    assert_eq!(
        fast_hit.next_damage_time,
        500 + FRAMETIME,
        "default interval is FRAMETIME (100ms)"
    );

    victim.takedamage = false;
    assert!(
        trigger_hurt_touch(&fast_hurt, &mut fast_state, &victim, 1000).is_none(),
        "non-damageable entity ignored"
    );
}

#[test]
fn trigger_multiple_cooldown_teams_and_oneshot() {
    let mut multi_vars = SpawnVars::new();
    multi_vars.insert("wait".to_owned(), "2.0".to_owned());
    multi_vars.insert("random".to_owned(), "0.5".to_owned());
    let mut multi = GEntity {
        inuse: true,
        target: "door_a".to_owned(),
        spawnflags: TRIGGER_MULTIPLE_RED_ONLY,
        ..GEntity::default()
    };
    init_trigger_multiple(&mut multi, &multi_vars, None);
    let mut seed = 77;
    assert!(
        trigger_multiple_touch(&mut multi, TEAM_BLUE, 1000, &mut seed).is_none(),
        "BLUE blocked by RED_ONLY trigger_multiple"
    );
    let fired = trigger_multiple_touch(&mut multi, TEAM_RED, 1000, &mut seed)
        .expect("RED activates trigger_multiple");
    assert_eq!(fired.target, "door_a", "target reported");
    let ready_at = match fired.next_action {
        TriggerMultipleNextAction::WaitCooldown { ready_at } => ready_at,
        TriggerMultipleNextAction::FreeAfterFrame { .. } => {
            panic!("expected WaitCooldown for positive wait")
        }
    };
    assert!(
        (2500..=3500).contains(&ready_at),
        "cooldown in 1000 + [1500, 2500]ms, got {ready_at}"
    );
    assert!(
        trigger_multiple_touch(&mut multi, TEAM_RED, 1500, &mut seed).is_none(),
        "retrigger blocked while nextthink != 0"
    );
    assert_eq!(
        trigger_multiple_think(&mut multi, ready_at - 1),
        TriggerMultipleThinkOutcome::Pending,
        "still pending 1ms early"
    );
    assert_eq!(
        trigger_multiple_think(&mut multi, ready_at),
        TriggerMultipleThinkOutcome::Ready,
        "multi_wait re-arms trigger"
    );

    // BLUE_ONLY team restriction.
    multi.spawnflags = TRIGGER_MULTIPLE_BLUE_ONLY;
    assert!(
        trigger_multiple_touch(&mut multi, TEAM_RED, 4000, &mut seed).is_none(),
        "RED blocked by BLUE_ONLY"
    );
    assert!(
        trigger_multiple_touch(&mut multi, TEAM_BLUE, 4000, &mut seed).is_some(),
        "BLUE activates BLUE_ONLY"
    );

    // One-shot trigger_multiple (wait = -1).
    let mut once_vars = SpawnVars::new();
    once_vars.insert("wait".to_owned(), "-1".to_owned());
    let mut once = GEntity {
        inuse: true,
        target: "secret".to_owned(),
        ..GEntity::default()
    };
    init_trigger_multiple(&mut once, &once_vars, None);
    let once_out =
        trigger_multiple_touch(&mut once, TEAM_FREE, 5000, &mut seed).expect("one-shot fires");
    assert_eq!(
        once_out.next_action,
        TriggerMultipleNextAction::FreeAfterFrame {
            free_at: 5000 + FRAMETIME
        },
        "one-shot scheduled to free after FRAMETIME"
    );
    assert_eq!(
        trigger_multiple_think(&mut once, 5000 + FRAMETIME),
        TriggerMultipleThinkOutcome::Freed,
        "one-shot freed on think"
    );
    assert!(!once.inuse, "freed trigger has inuse = false");
    multi_wait(&mut once);
}

#[test]
fn func_timer_start_on_step_and_toggle() {
    let mut seed = 88;
    // func_timer: START_ON, step scheduling, and use toggle.
    let mut timer_vars = SpawnVars::new();
    timer_vars.insert("wait".to_owned(), "10".to_owned());
    timer_vars.insert("random".to_owned(), "2".to_owned());
    let mut timer = GEntity {
        inuse: true,
        spawnflags: FUNC_TIMER_START_ON,
        target: "ambient_fx".to_owned(),
        ..GEntity::default()
    };
    init_func_timer(&mut timer, &timer_vars, 0);
    assert_eq!(timer.nextthink, FRAMETIME, "START_ON schedules FRAMETIME");
    assert!(
        func_timer_step(&mut timer, FRAMETIME - 1, &mut seed).is_none(),
        "timer waits until nextthink"
    );
    match func_timer_step(&mut timer, FRAMETIME, &mut seed).expect("timer fires") {
        FuncTimerOutcome::Fired { target, nextthink } => {
            assert_eq!(target, "ambient_fx", "timer target");
            assert!(
                (8100..=12100).contains(&nextthink),
                "next fire in 100 + [8000, 12000]ms, got {nextthink}"
            );
        }
        FuncTimerOutcome::Stopped => panic!("expected Fired"),
    }
    assert_eq!(
        func_timer_use(&mut timer, 500, &mut seed),
        FuncTimerOutcome::Stopped,
        "using active func_timer turns it off"
    );
    assert!(
        matches!(
            func_timer_use(&mut timer, 600, &mut seed),
            FuncTimerOutcome::Fired { .. }
        ),
        "using stopped func_timer restarts and fires immediately"
    );
}

#[test]
fn asset_q3dm17_all_jumppads_aim_at_target() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    let bytes = paks.load_bsp("q3dm17").expect("load maps/q3dm17.bsp");
    let cm = ClipMap::load(&bytes).expect("parse q3dm17.bsp");
    let mut ents = spawn_map_entities(&cm.entity_string);

    let mut push_indices = Vec::new();
    for (idx, ent) in ents.iter_mut().enumerate() {
        if ent.classname == "trigger_push" {
            assert!(
                apply_brush_model_bounds(ent, &cm),
                "q3dm17 trigger_push {idx} should resolve brush model {}",
                ent.model
            );
            push_indices.push(idx);
        }
    }
    assert!(
        !push_indices.is_empty(),
        "q3dm17 must have trigger_push jump pads"
    );

    let mut prng = 1337;
    for &idx in &push_indices {
        let target_name = ents[idx].target.clone();
        let (absmin, absmax) = entity_abs_bounds(&ents[idx]);
        let pad_mid = [
            f32::midpoint(absmin[0], absmax[0]),
            f32::midpoint(absmin[1], absmax[1]),
            f32::midpoint(absmin[2], absmax[2]),
        ];
        let targets = resolve_targets(&ents, &target_name);
        assert!(
            !targets.is_empty(),
            "q3dm17 jump pad {idx} target {target_name} must exist"
        );
        let apex = ents[targets[0]].s.origin;

        let vel = aim_at_target(&mut ents, idx, DEFAULT_GRAVITY, &mut prng)
            .unwrap_or_else(|| panic!("q3dm17 jump pad {idx} -> {target_name} failed AimAtTarget"));
        assert!(
            vel.iter().all(|v| v.is_finite()),
            "q3dm17 jump pad {idx} velocity finite: {vel:?}"
        );
        assert!(
            vel[2] > 0.0,
            "q3dm17 jump pad {idx} must launch upward, got vz = {}",
            vel[2]
        );

        let t = vel[2] / DEFAULT_GRAVITY;
        let landed = [
            pad_mid[0] + vel[0] * t,
            pad_mid[1] + vel[1] * t,
            pad_mid[2] + vel[2] * t - 0.5 * DEFAULT_GRAVITY * t * t,
        ];
        approx_vec(landed, apex, 0.5, "q3dm17 jump pad apex");

        let mut jumper = fresh_player(100, 0);
        assert_eq!(
            trigger_push_touch(&ents[idx], &mut jumper),
            TriggerPushOutcome::Pushed {
                velocity: vel,
                event_status: JumpPadEventStatus::Emitted,
            },
            "q3dm17 jump pad {idx} launches player"
        );
    }
}

#[test]
fn asset_q3dm17_teleporters_hurt_and_multiple() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    let bytes = paks.load_bsp("q3dm17").expect("load maps/q3dm17.bsp");
    let cm = ClipMap::load(&bytes).expect("parse q3dm17.bsp");
    let ents = spawn_map_entities(&cm.entity_string);
    let raw = parse_entity_lump(&cm.entity_string);
    let mut prng = 1338;
    let mut tele_count = 0usize;
    let mut hurt_count = 0usize;
    let mut multi_count = 0usize;
    for vars in &raw {
        let Some(mut trig) = spawn_trigger_entity(vars, Some(&cm), 0) else {
            continue;
        };
        match trig.classname.as_str() {
            "trigger_teleport" => {
                tele_count += 1;
                let mut traveler = fresh_player(100, 0);
                let out = trigger_teleport_touch(
                    &trig,
                    &ents,
                    &mut traveler,
                    [0; 3],
                    TEAM_FREE,
                    &mut prng,
                )
                .expect("q3dm17 trigger_teleport resolves misc_teleporter_dest");
                assert_ne!(
                    traveler.e_flags & EF_TELEPORT_BIT,
                    0,
                    "q3dm17 teleport flips EF_TELEPORT_BIT"
                );
                let launch_mag = (traveler.velocity[0] * traveler.velocity[0]
                    + traveler.velocity[1] * traveler.velocity[1]
                    + traveler.velocity[2] * traveler.velocity[2])
                    .sqrt();
                approx(
                    launch_mag,
                    TELEPORT_PUSH_SPEED,
                    1e-2,
                    "q3dm17 teleport 400 push",
                );
                let dest_ent = &ents[out.dest_entity_index.expect("dest index")];
                assert_eq!(
                    dest_ent.classname, "misc_teleporter_dest",
                    "teleporter targets misc_teleporter_dest"
                );
            }
            "trigger_hurt" => {
                hurt_count += 1;
                let mut hurt_state = TriggerHurtState::from_entity(&trig);
                let victim = GEntity {
                    inuse: true,
                    takedamage: true,
                    ..GEntity::default()
                };
                let hit = trigger_hurt_touch(&trig, &mut hurt_state, &victim, 1000)
                    .expect("q3dm17 void trigger_hurt fires");
                assert_eq!(hit.damage, 9999, "q3dm17 void trigger deals 9999 dmg");
                assert_eq!(
                    hit.dflags, DAMAGE_NO_PROTECTION,
                    "q3dm17 void trigger ignores protection"
                );
                assert_eq!(hit.sound, None, "q3dm17 void trigger is silent");
            }
            "trigger_multiple" => {
                multi_count += 1;
                let fired = trigger_multiple_touch(&mut trig, TEAM_FREE, 1000, &mut prng)
                    .expect("q3dm17 trigger_multiple fires");
                assert!(
                    !fired.target.is_empty(),
                    "q3dm17 trigger_multiple has target"
                );
            }
            _ => {}
        }
    }
    assert!(tele_count > 0, "q3dm17 has trigger_teleport entities");
    assert!(hurt_count > 0, "q3dm17 has trigger_hurt void trigger");
    assert!(multi_count > 0, "q3dm17 has trigger_multiple entities");
}

#[test]
fn asset_q3dm1_and_q3dm17_spawned_items() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    let rules = ItemRules::default();
    let mut prng = 2026;
    for map_name in ["q3dm1", "q3dm17"] {
        let bytes = paks
            .load_bsp(map_name)
            .unwrap_or_else(|e| panic!("load {map_name}.bsp: {e}"));
        let cm = ClipMap::load(&bytes).unwrap_or_else(|e| panic!("parse {map_name}.bsp: {e}"));
        let mut ents = spawn_map_entities(&cm.entity_string);

        let mut picked_up = 0usize;
        let mut delayed_powerups = 0usize;
        for ent in &mut ents {
            if ent.s.e_type != ET_ITEM {
                continue;
            }
            match finish_spawning_item(ent, Some(&cm), 1000, &mut prng) {
                FinishSpawnOutcome::Active { origin, .. } => {
                    assert!(
                        origin.iter().all(|v| v.is_finite()),
                        "{map_name} item floor origin finite"
                    );
                    let mut picker = fresh_player(50, 0);
                    let outcome = touch_item(
                        ent,
                        &mut picker,
                        2000,
                        &rules,
                        PickupPredictMode::Predictable,
                        &mut prng,
                    )
                    .unwrap_or_else(|| {
                        panic!("{map_name} injured player should pick up {}", ent.classname)
                    });
                    assert!(outcome.respawn_seconds > 0, "{map_name} item respawns");
                    picked_up += 1;

                    let resp = respawn_item(ent);
                    assert_eq!(resp.contents, CONTENTS_TRIGGER, "{map_name} item respawned");
                }
                FinishSpawnOutcome::DelayedPowerup { spawn_time } => {
                    assert!(
                        spawn_time > 1000,
                        "{map_name} powerup scheduled in the future"
                    );
                    delayed_powerups += 1;
                    let _ = respawn_item(ent);
                    let mut picker = fresh_player(100, 0);
                    let outcome = touch_item(
                        ent,
                        &mut picker,
                        spawn_time,
                        &rules,
                        PickupPredictMode::Predictable,
                        &mut prng,
                    )
                    .expect("respawned powerup picked up");
                    // q3dm17's item_quad sets map key "wait" "45", overriding RESPAWN_POWERUP (120).
                    let expected_respawn = if ent.wait == 0.0 { RESPAWN_POWERUP } else { 45 };
                    assert_eq!(
                        outcome.respawn_seconds, expected_respawn,
                        "{map_name} powerup respawn delay matches map wait/default"
                    );
                    picked_up += 1;
                }
                FinishSpawnOutcome::HiddenUntilTriggered => {}
                other => {
                    panic!(
                        "{map_name} unexpected outcome for {}: {other:?}",
                        ent.classname
                    );
                }
            }
        }
        assert!(picked_up > 0, "{map_name} should have picked up real items");
        if map_name == "q3dm17" {
            assert!(
                delayed_powerups > 0,
                "q3dm17 has Quad Damage delayed powerup"
            );
        }
    }
}

#[test]
fn asset_q3dm1_func_timer() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };

    let bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
    let cm = ClipMap::load(&bytes).expect("parse q3dm1.bsp");
    let raw = parse_entity_lump(&cm.entity_string);
    let mut prng = 9001;
    let mut timers = 0usize;
    for vars in &raw {
        if let Some(mut ent) = spawn_trigger_entity(vars, Some(&cm), 0)
            && ent.classname == "func_timer"
        {
            timers += 1;
            assert_eq!(ent.nextthink, FRAMETIME, "q3dm1 func_timer START_ON");
            let fired =
                func_timer_step(&mut ent, FRAMETIME, &mut prng).expect("q3dm1 func_timer fires");
            assert!(
                matches!(fired, FuncTimerOutcome::Fired { nextthink, .. } if nextthink > FRAMETIME),
                "q3dm1 func_timer reschedules: {fired:?}"
            );
        }
    }
    assert!(timers > 0, "q3dm1 has func_timer");
}
