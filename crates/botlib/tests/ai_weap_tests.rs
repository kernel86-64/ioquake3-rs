use std::collections::HashMap;
use std::error::Error;
use std::path::Path;
use std::sync::Arc;

use ioq3_botlib::ai_weap::{
    BotWeaponState, DAMAGETYPE_IGNOREARMOR, DAMAGETYPE_IMPACT, DAMAGETYPE_RADIAL,
    DAMAGETYPE_VISIBLE, DEFAULT_MAX_PROJECTILEINFO, DEFAULT_MAX_WEAPONINFO, MAX_CLIENTS,
    PFL_RETURN, PFL_WINDOWDAMAGE, WFL_FIRERELEASED, WeaponAi, WeaponConfig, WeaponConfigLimits,
    WeaponError, WeaponInfo, WeaponStateHandle, WeaponWeightEvaluator, load_weapon_config,
};
use ioq3_botlib::precomp::Precompiler;
use ioq3_botlib::structs::MAX_STRINGFIELD;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

fn assert_f32_near(actual: f32, expected: f32, context: &str) {
    assert!(
        (actual - expected).abs() < 1e-4,
        "{context}: expected {expected}, got {actual}"
    );
}

fn assert_vec3_near(actual: [f32; 3], expected: [f32; 3], context: &str) {
    for idx in 0..3 {
        assert!(
            (actual[idx] - expected[idx]).abs() < 1e-4,
            "{context}[{idx}]: expected {}, got {}",
            expected[idx],
            actual[idx]
        );
    }
}

/// Synthetic [`WeaponWeightEvaluator`] mapping weapon names to `(inventory_slot, multiplier)` rules.
#[derive(Debug)]
struct InventoryRuleEvaluator {
    rules: Vec<(String, usize, f32)>,
}

impl InventoryRuleEvaluator {
    fn new(rules: Vec<(&str, usize, f32)>) -> Self {
        Self {
            rules: rules
                .into_iter()
                .map(|(name, slot, scale)| (name.to_string(), slot, scale))
                .collect(),
        }
    }
}

impl WeaponWeightEvaluator for InventoryRuleEvaluator {
    fn find_weight(&self, name: &str) -> Option<usize> {
        self.rules.iter().position(|(entry, _, _)| entry == name)
    }

    fn evaluate_weight(&self, inventory: &[i32], weight_index: usize) -> f32 {
        let Some((_, inv_slot, scale)) = self.rules.get(weight_index) else {
            return 0.0;
        };
        let count = inventory.get(*inv_slot).copied().unwrap_or(0);
        if count <= 0 {
            return 0.0;
        }
        let count_f = count.to_string().parse::<f32>().unwrap_or(0.0);
        count_f * *scale
    }
}

#[derive(Debug)]
struct StaticWeightTable {
    entries: Vec<(String, f32)>,
}

impl StaticWeightTable {
    fn new(entries: Vec<(&str, f32)>) -> Self {
        Self {
            entries: entries
                .into_iter()
                .map(|(name, weight)| (name.to_string(), weight))
                .collect(),
        }
    }
}

impl WeaponWeightEvaluator for StaticWeightTable {
    fn find_weight(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|(entry, _)| entry == name)
    }

    fn evaluate_weight(&self, _inventory: &[i32], weight_index: usize) -> f32 {
        self.entries
            .get(weight_index)
            .map_or(0.0, |(_, weight)| *weight)
    }
}

fn synthetic_full_field_files() -> HashMap<String, Vec<u8>> {
    let mut files: HashMap<String, Vec<u8>> = HashMap::new();
    files.insert(
        "botfiles/defs.h".to_string(),
        b"\
#define VEC_ORIGIN {0, 0, 0}
#define WEAP_NUM_ALPHA 1
#define WEAP_NUM_BETA 2
#define PFL_WINDOWDAMAGE 1
#define PFL_RETURN 2
#define WFL_FIRERELEASED 1
#define DAMAGETYPE_IMPACT 1
#define DAMAGETYPE_RADIAL 2
#define DAMAGETYPE_VISIBLE 4
#define DAMAGETYPE_IGNOREARMOR 8
"
        .to_vec(),
    );
    files.insert(
        "botfiles/custom_weapons.c".to_string(),
        b"\
#include \"defs.h\"

// Weapon defined BEFORE its projectile to verify post-parse projectile resolution.
weaponinfo
{
    number          WEAP_NUM_ALPHA
    name            \"Alpha Cannon\"
    level           4
    model           \"models/weapons/alpha.md3\"
    weaponindex     12
    flags           WFL_FIRERELEASED
    projectile      \"alpha_shell\"
    numprojectiles  3
    hspread         1.25
    vspread         0.75
    speed           1200
    acceleration    -50.5
    recoil          { -2.5, 0.5, 1 }
    offset          { 8, -4.5, 2.25 }
    angleoffset     VEC_ORIGIN
    extrazvelocity  180.5
    ammoamount      2
    ammoindex       23
    activate        0.25
    reload          0.8
    spinup          0.15
    spindown        0.35
}

projectileinfo
{
    name            \"alpha_shell\"
    model           \"models/ammo/alpha_shell.md3\"
    flags           $evalint(PFL_WINDOWDAMAGE|PFL_RETURN)
    gravity         0.75
    damage          110
    radius          140.5
    visdamage       35
    damagetype      $evalint(DAMAGETYPE_IMPACT|DAMAGETYPE_RADIAL|DAMAGETYPE_VISIBLE|DAMAGETYPE_IGNOREARMOR)
    healthinc       -5
    push            250.25
    detonation      2.5
    bounce          0.65
    bouncefric      0.4
    bouncestop      0.1
}

// Partial and empty vec3 arrays + negative int/float values.
projectileinfo
{
    name            \"beta_bolt\"
    damage          15
    damagetype      DAMAGETYPE_IMPACT
}

weaponinfo
{
    number          WEAP_NUM_BETA
    name            \"Beta Repeater\"
    projectile      \"beta_bolt\"
    numprojectiles  1
    speed           $evalfloat(1000.0 + 500.5)
    recoil          { -1.5, 2.0 }
    offset          { 3.0, }
    angleoffset     {}
}
"
        .to_vec(),
    );
    files
}

fn assert_alpha_weapon_fields(alpha: &WeaponInfo) {
    assert!(alpha.valid, "Alpha Cannon marked valid");
    assert_eq!(alpha.number, 1, "Alpha Cannon number");
    assert_eq!(alpha.name, "Alpha Cannon", "Alpha Cannon name");
    assert_eq!(alpha.level, 4, "Alpha Cannon level");
    assert_eq!(
        alpha.model, "models/weapons/alpha.md3",
        "Alpha Cannon model"
    );
    assert_eq!(alpha.weaponindex, 12, "Alpha Cannon weaponindex");
    assert_eq!(alpha.flags, WFL_FIRERELEASED, "Alpha Cannon flags");
    assert_eq!(alpha.projectile, "alpha_shell", "Alpha Cannon projectile");
    assert_eq!(alpha.numprojectiles, 3, "Alpha Cannon numprojectiles");
    assert_f32_near(alpha.hspread, 1.25, "Alpha Cannon hspread");
    assert_f32_near(alpha.vspread, 0.75, "Alpha Cannon vspread");
    assert_f32_near(alpha.speed, 1200.0, "Alpha Cannon speed");
    assert_f32_near(alpha.acceleration, -50.5, "Alpha Cannon acceleration");
    assert_vec3_near(alpha.recoil, [-2.5, 0.5, 1.0], "Alpha Cannon recoil");
    assert_vec3_near(alpha.offset, [8.0, -4.5, 2.25], "Alpha Cannon offset");
    assert_vec3_near(
        alpha.angleoffset,
        [0.0, 0.0, 0.0],
        "Alpha Cannon angleoffset",
    );
    assert_f32_near(alpha.extrazvelocity, 180.5, "Alpha Cannon extrazvelocity");
    assert_eq!(alpha.ammoamount, 2, "Alpha Cannon ammoamount");
    assert_eq!(alpha.ammoindex, 23, "Alpha Cannon ammoindex");
    assert_f32_near(alpha.activate, 0.25, "Alpha Cannon activate");
    assert_f32_near(alpha.reload, 0.8, "Alpha Cannon reload");
    assert_f32_near(alpha.spinup, 0.15, "Alpha Cannon spinup");
    assert_f32_near(alpha.spindown, 0.35, "Alpha Cannon spindown");
}

#[test]
fn parses_all_weapon_and_projectile_fields_with_macros_and_includes() {
    let files = synthetic_full_field_files();
    let config = load_weapon_config("custom_weapons.c", move |path| files.get(path).cloned())
        .expect("parse custom weapon config with includes");

    assert_eq!(
        config.num_weapons(),
        DEFAULT_MAX_WEAPONINFO,
        "default max_weaponinfo table length"
    );
    assert_eq!(
        config.num_projectiles(),
        2,
        "parsed two projectile definitions"
    );
    assert_eq!(
        config.valid_weapons().count(),
        2,
        "exactly two valid weapons"
    );

    let alpha = config
        .valid_weapon_info(1)
        .expect("weapon 1 Alpha Cannon present");
    assert_alpha_weapon_fields(alpha);

    let proj = &alpha.proj;
    assert_eq!(proj.name, "alpha_shell", "projectile name");
    assert_eq!(
        proj.model, "models/ammo/alpha_shell.md3",
        "projectile model"
    );
    assert_eq!(
        proj.flags,
        PFL_WINDOWDAMAGE | PFL_RETURN,
        "projectile flags"
    );
    assert_f32_near(proj.gravity, 0.75, "projectile gravity");
    assert_eq!(proj.damage, 110, "projectile damage");
    assert_f32_near(proj.radius, 140.5, "projectile radius");
    assert_eq!(proj.visdamage, 35, "projectile visdamage");
    assert_eq!(
        proj.damagetype,
        DAMAGETYPE_IMPACT | DAMAGETYPE_RADIAL | DAMAGETYPE_VISIBLE | DAMAGETYPE_IGNOREARMOR,
        "projectile damagetype"
    );
    assert_eq!(proj.healthinc, -5, "projectile healthinc");
    assert_f32_near(proj.push, 250.25, "projectile push");
    assert_f32_near(proj.detonation, 2.5, "projectile detonation");
    assert_f32_near(proj.bounce, 0.65, "projectile bounce");
    assert_f32_near(proj.bouncefric, 0.4, "projectile bouncefric");
    assert_f32_near(proj.bouncestop, 0.1, "projectile bouncestop");

    assert_eq!(
        config.projectile_by_name("alpha_shell"),
        Some(proj),
        "projectile_by_name matches linked weapon.proj"
    );
    assert_eq!(
        config.weapon_by_name("Alpha Cannon"),
        Some(alpha),
        "weapon_by_name finds Alpha Cannon"
    );

    let beta = config
        .valid_weapon_info(2)
        .expect("weapon 2 Beta Repeater present");
    assert_f32_near(beta.speed, 1500.5, "Beta Repeater $evalfloat speed");
    assert_vec3_near(beta.recoil, [-1.5, 2.0, 0.0], "Beta partial vec3 recoil");
    assert_vec3_near(
        beta.offset,
        [3.0, 0.0, 0.0],
        "Beta trailing-comma vec3 offset",
    );
    assert_vec3_near(
        beta.angleoffset,
        [0.0, 0.0, 0.0],
        "Beta empty vec3 angleoffset",
    );
}

#[test]
fn truncates_overlong_string_fields_and_overwrites_duplicate_weapon_slot() {
    let long_name = "W".repeat(MAX_STRINGFIELD + 25);
    let source = format!(
        r#"
projectileinfo {{ name "p1" damage 10 }}
projectileinfo {{ name "p2" damage 99 }}
weaponinfo {{ number 3 name "OldWeapon" projectile "p1" }}
weaponinfo {{ number 3 name "{long_name}" projectile "p2" }}
"#
    );

    let config = WeaponConfig::load_from_str("dup_and_long.c", &source)
        .expect("duplicate slot overwrite and string truncation succeed");
    let weapon = config.valid_weapon_info(3).expect("slot 3 defined");
    assert_eq!(
        weapon.name.len(),
        MAX_STRINGFIELD - 1,
        "FT_STRING truncated to MAX_STRINGFIELD - 1 bytes"
    );
    assert_eq!(
        weapon.proj.damage, 99,
        "later weaponinfo with same number overwrites earlier entry"
    );
}

#[test]
fn rejects_syntax_preprocessor_and_field_type_errors() {
    let err =
        WeaponConfig::load("nonexistent_weapons.c", |_| None).expect_err("missing file must error");
    assert!(
        matches!(err, WeaponError::FileNotFound { .. }),
        "expected FileNotFound, got {err:?}"
    );
    assert!(
        err.source().is_none(),
        "FileNotFound has no chained std error source"
    );
    assert!(
        err.to_string().contains("nonexistent_weapons.c"),
        "FileNotFound Display mentions filename: {err}"
    );

    let err = WeaponConfig::load_from_str("bad_inc.c", "#include \"missing_header.h\"\n")
        .expect_err("missing #include must fail preprocessing");
    assert!(
        matches!(err, WeaponError::Precomp(_)),
        "expected Precomp error, got {err:?}"
    );
    assert!(
        err.source().is_some(),
        "Precomp error chains PrecompError as source"
    );

    let err = WeaponConfig::load_from_str("unknown_top.c", "iteminfo { name \"x\" }")
        .expect_err("unknown top-level block must error");
    assert!(
        matches!(err, WeaponError::Parse { .. }),
        "expected Parse error for unknown top-level block, got {err:?}"
    );

    for (label, snippet) in [
        ("unknown weapon field", "weaponinfo { bogus 1 }"),
        ("unknown projectile field", "projectileinfo { bogus 1 }"),
        (
            "float in int field",
            "projectileinfo { name \"p\" damage 1.5 }",
        ),
        (
            "unexpected punctuation",
            "projectileinfo { name \"p\" damage +5 }",
        ),
        (
            "non-number in int field",
            "projectileinfo { name \"p\" damage \"five\" }",
        ),
        (
            "int above 32767",
            "projectileinfo { name \"p\" damage 40000 }",
        ),
        (
            "int below -32768",
            "projectileinfo { name \"p\" damage -40000 }",
        ),
        (
            "missing comma in vec3",
            "weaponinfo { number 1 recoil { 1 2 3 } }",
        ),
        (
            "too many elements in vec3",
            "weaponinfo { number 1 recoil { 1, 2, 3, 4 } }",
        ),
    ] {
        let err = WeaponConfig::load_from_str(label, snippet)
            .expect_err("malformed snippet must return Parse/Precomp error");
        assert!(
            matches!(err, WeaponError::Parse { .. } | WeaponError::Precomp(_)),
            "{label}: expected Parse or Precomp error, got {err:?}"
        );
    }
}

#[test]
fn rejects_semantic_validation_and_limit_errors() {
    let err = WeaponConfig::load_from_str(
        "neg_num.c",
        "projectileinfo { name \"p\" } weaponinfo { number -1 name \"Bad\" projectile \"p\" }",
    )
    .expect_err("negative weapon number must error");
    assert_eq!(
        err,
        WeaponError::WeaponNumberOutOfRange {
            filename: "neg_num.c".to_string(),
            number: -1,
            max_weaponinfo: DEFAULT_MAX_WEAPONINFO,
        },
        "negative weapon number error"
    );

    let err = WeaponConfig::load_from_str_with_limits(
        "hi_num.c",
        "projectileinfo { name \"p\" } weaponinfo { number 4 name \"High\" projectile \"p\" }",
        WeaponConfigLimits::new(4, DEFAULT_MAX_PROJECTILEINFO),
    )
    .expect_err("weapon number == max_weaponinfo must error");
    assert_eq!(
        err,
        WeaponError::WeaponNumberOutOfRange {
            filename: "hi_num.c".to_string(),
            number: 4,
            max_weaponinfo: 4,
        },
        "weapon number at upper limit error"
    );

    let err = WeaponConfig::load_from_str_with_limits(
        "too_many_proj.c",
        "projectileinfo { name \"a\" } projectileinfo { name \"b\" }",
        WeaponConfigLimits::new(8, 1),
    )
    .expect_err("exceeding max_projectileinfo must error");
    assert_eq!(
        err,
        WeaponError::TooManyProjectiles {
            filename: "too_many_proj.c".to_string(),
            max_projectileinfo: 1,
        },
        "too many projectiles error"
    );

    let err = WeaponConfig::load_from_str(
        "no_name.c",
        "projectileinfo { name \"p\" } weaponinfo { number 2 projectile \"p\" }",
    )
    .expect_err("weapon without name must error");
    assert_eq!(
        err,
        WeaponError::MissingWeaponName {
            filename: "no_name.c".to_string(),
            weapon_number: 2,
        },
        "missing weapon name error"
    );

    let err = WeaponConfig::load_from_str("no_proj.c", "weaponinfo { number 2 name \"Laser\" }")
        .expect_err("weapon without projectile must error");
    assert_eq!(
        err,
        WeaponError::MissingWeaponProjectile {
            filename: "no_proj.c".to_string(),
            weapon_name: "Laser".to_string(),
        },
        "missing weapon projectile error"
    );

    let err = WeaponConfig::load_from_str(
        "undef_proj.c",
        "projectileinfo { name \"other\" } weaponinfo { number 2 name \"Laser\" projectile \"beam\" }",
    )
    .expect_err("undefined projectile must error");
    assert_eq!(
        err,
        WeaponError::UndefinedProjectile {
            filename: "undef_proj.c".to_string(),
            weapon_name: "Laser".to_string(),
            projectile_name: "beam".to_string(),
        },
        "undefined projectile error"
    );
}

fn synthetic_arena_config() -> WeaponConfig {
    let source = r#"
projectileinfo { name "p_gauntlet" damage 50 damagetype 1 }
weaponinfo { number 1 name "Gauntlet" projectile "p_gauntlet" numprojectiles 1 speed 0 }

projectileinfo { name "p_mg" damage 7 damagetype 1 }
weaponinfo { number 2 name "Machinegun" projectile "p_mg" numprojectiles 1 speed 0 }

projectileinfo { name "p_rocket" damage 100 radius 120 damagetype 3 }
weaponinfo { number 5 name "Rocket Launcher" projectile "p_rocket" numprojectiles 1 speed 900 }

projectileinfo { name "p_rail" damage 100 damagetype 1 }
weaponinfo { number 7 name "Railgun" projectile "p_rail" numprojectiles 1 speed 0 }
"#;
    WeaponConfig::load_from_str("synthetic.c", source)
        .unwrap_or_else(|err| panic!("parse synthetic arena config: {err}"))
}

#[test]
fn weapon_state_handle_allocation_exhaustion_and_reuse() {
    assert_eq!(
        WeaponStateHandle::from_raw(0),
        None,
        "handle 0 is reserved/invalid"
    );
    assert_eq!(
        WeaponStateHandle::from_raw(-3),
        None,
        "negative handle is invalid"
    );
    assert_eq!(
        WeaponStateHandle::from_raw(i32::try_from(MAX_CLIENTS + 1).expect("MAX_CLIENTS + 1")),
        None,
        "handle above MAX_CLIENTS is invalid"
    );

    let mut ai = WeaponAi::new();
    let mut handles = Vec::new();
    for expected_slot in 1..=MAX_CLIENTS {
        let handle = ai
            .alloc_weapon_state()
            .expect("slot available up to MAX_CLIENTS");
        assert_eq!(
            handle.index(),
            expected_slot,
            "handles allocate sequentially from 1..=MAX_CLIENTS"
        );
        handles.push(handle);
    }
    assert_eq!(
        ai.active_weapon_state_count(),
        MAX_CLIENTS,
        "all MAX_CLIENTS slots active"
    );
    assert_eq!(
        ai.alloc_weapon_state(),
        None,
        "allocation fails cleanly when all MAX_CLIENTS slots are in use"
    );

    let slot3 = handles[2];
    ai.free_weapon_state(slot3)
        .expect("freeing allocated slot 3 succeeds");
    assert_eq!(
        ai.free_weapon_state(slot3),
        Err(WeaponError::InvalidWeaponState { handle: 3 }),
        "double-freeing slot 3 returns InvalidWeaponState"
    );
    assert_eq!(
        ai.reset_weapon_state(slot3),
        Err(WeaponError::InvalidWeaponState { handle: 3 }),
        "resetting freed slot returns InvalidWeaponState"
    );
    assert_eq!(
        ai.free_weapon_weights(slot3),
        Err(WeaponError::InvalidWeaponState { handle: 3 }),
        "freeing weights on freed slot returns InvalidWeaponState"
    );

    let reused = ai
        .alloc_weapon_state()
        .expect("reallocation reuses freed slot");
    assert_eq!(reused, slot3, "reused handle matches lowest freed slot 3");
}

#[test]
fn weapon_state_reset_preserves_weights_and_shutdown_clears_all() {
    let mut ai = WeaponAi::new();
    let handle = ai.alloc_weapon_state().expect("alloc handle");

    let err = ai
        .set_weapon_weights(
            handle,
            Box::new(StaticWeightTable::new(vec![("Gauntlet", 10.0)])),
        )
        .expect_err("setting weights without config must fail");
    assert_eq!(
        err,
        WeaponError::ConfigNotLoaded,
        "ConfigNotLoaded returned when no WeaponConfig installed"
    );

    ai.set_config(synthetic_arena_config());
    ai.set_weapon_weights(
        handle,
        Box::new(StaticWeightTable::new(vec![("Railgun", 90.0)])),
    )
    .expect("attach weights after config loaded");
    ai.reset_weapon_state(handle)
        .expect("reset valid weapon state succeeds");
    assert!(
        ai.weapon_state(handle)
            .expect("handle active")
            .has_weights(),
        "BotResetWeaponState preserves installed weapon weights"
    );
    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[]),
        7,
        "Railgun still chosen after reset_weapon_state"
    );

    ai.shutdown();
    assert!(ai.config().is_none(), "shutdown clears WeaponConfig");
    assert_eq!(
        ai.active_weapon_state_count(),
        0,
        "shutdown frees all weapon states"
    );
    assert!(
        ai.get_weapon_info(handle, 7).is_none(),
        "get_weapon_info returns None after shutdown"
    );
    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[]),
        0,
        "choose_best_fight_weapon returns 0 after shutdown"
    );
}

#[test]
fn get_weapon_info_validates_bounds_including_c_off_by_one_guard() {
    let config = synthetic_arena_config();
    let max_weap = i32::try_from(config.num_weapons()).expect("num_weapons fits i32");

    assert!(
        !config.is_valid_weapon_number(0),
        "weapon number 0 is invalid for BotValidWeaponNumber"
    );
    assert!(
        !config.is_valid_weapon_number(-1),
        "negative weapon number is invalid"
    );
    assert!(
        config.is_valid_weapon_number(1),
        "weapon number 1 is in range"
    );
    assert!(
        config.is_valid_weapon_number(max_weap - 1),
        "weapon number num_weapons - 1 is in range"
    );
    assert!(
        !config.is_valid_weapon_number(max_weap),
        "weapon number == num_weapons is rejected (fixes C off-by-one)"
    );

    let mut ai = WeaponAi::with_config(config);
    let handle = ai.alloc_weapon_state().expect("alloc handle");

    let rl = ai
        .get_weapon_info(handle, 5)
        .expect("slot 5 Rocket Launcher present");
    assert!(rl.valid, "slot 5 marked valid");
    assert_eq!(rl.name, "Rocket Launcher", "slot 5 name");
    assert_eq!(rl.proj.damage, 100, "slot 5 projectile damage");

    let unused = ai
        .get_weapon_info(handle, 3)
        .expect("in-range unused slot 3 returns invalid WeaponInfo");
    assert!(!unused.valid, "unused slot 3 has valid == false");
    assert!(
        ai.config()
            .expect("config present")
            .valid_weapon_info(3)
            .is_none(),
        "valid_weapon_info filters out unused slot 3"
    );

    assert!(
        ai.get_weapon_info(handle, 0).is_none(),
        "weapon 0 returns None"
    );
    assert!(
        ai.get_weapon_info(handle, -5).is_none(),
        "negative weapon returns None"
    );
    assert!(
        ai.get_weapon_info(handle, max_weap).is_none(),
        "weapon == num_weapons returns None"
    );

    ai.free_weapon_state(handle).expect("free handle");
    assert!(
        ai.get_weapon_info(handle, 5).is_none(),
        "freed handle cannot query weapon info"
    );
}

#[test]
fn choose_best_fight_weapon_with_evaluator_and_ties() {
    let config = synthetic_arena_config();
    let mut ai = WeaponAi::with_config(config);
    let handle = ai.alloc_weapon_state().expect("alloc handle");

    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[1, 1, 1]),
        0,
        "returns 0 when no weapon weights are installed"
    );

    let evaluator = InventoryRuleEvaluator::new(vec![
        ("Gauntlet", 0, 10.0),
        ("Rocket Launcher", 1, 25.0),
        ("Railgun", 2, 40.0),
    ]);
    ai.set_weapon_weights(handle, Box::new(evaluator))
        .expect("install inventory evaluator");

    let ws = ai.weapon_state(handle).expect("handle active");
    assert_eq!(
        ws.weight_index()[1],
        Some(0),
        "Gauntlet mapped to weight index 0"
    );
    assert_eq!(
        ws.weight_index()[2],
        None,
        "Machinegun unmapped (missing from weight table)"
    );
    assert_eq!(
        ws.weight_index()[5],
        Some(1),
        "Rocket Launcher mapped to weight index 1"
    );
    assert_eq!(
        ws.weight_index()[7],
        Some(2),
        "Railgun mapped to weight index 2"
    );

    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[0, 0, 0]),
        0,
        "all-zero scores yield 0"
    );
    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[1, 0, 0]),
        1,
        "Gauntlet selected when only slot 0 stocked"
    );
    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[1, 5, 2]),
        5,
        "Rocket Launcher beats Railgun at 125 vs 80"
    );
    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[1, 2, 2]),
        7,
        "Railgun beats Rocket Launcher at 80 vs 50"
    );

    ai.set_weapon_weights(
        handle,
        Box::new(StaticWeightTable::new(vec![
            ("Gauntlet", -5.0),
            ("Machinegun", 50.0),
            ("Rocket Launcher", f32::NAN),
            ("Railgun", 50.0),
        ])),
    )
    .expect("replace weights with tie/NaN table");
    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[]),
        2,
        "strict > tie-breaker keeps lower slot index (2 over 7) and ignores NaN/negative"
    );

    ai.free_weapon_weights(handle)
        .expect("free weapon weights succeeds");
    assert_eq!(
        ai.choose_best_fight_weapon(handle, &[]),
        0,
        "returns 0 after free_weapon_weights"
    );
}

#[test]
fn choose_best_fight_weapon_with_closure_slice_and_standalone_state() {
    let config = synthetic_arena_config();
    let mut ai = WeaponAi::with_config(config);
    let handle = ai.alloc_weapon_state().expect("alloc handle");

    let best_by_damage =
        ai.choose_best_fight_weapon_with(handle, &[10], |weapon: &WeaponInfo, inv| {
            let base = f32::from(i16::try_from(weapon.proj.damage).unwrap_or(0));
            if inv.first().copied().unwrap_or(0) > 0
                && (weapon.proj.damagetype & DAMAGETYPE_RADIAL) != 0
            {
                base * 2.0
            } else {
                base
            }
        });
    assert_eq!(
        best_by_damage, 5,
        "closure scorer picks radial Rocket Launcher (200) over Railgun (100)"
    );

    let slice_weights = [
        1000.0_f32, // slot 0: invalid
        10.0,       // slot 1: Gauntlet
        20.0,       // slot 2: Machinegun
        999.0,      // slot 3: invalid
        0.0,        // slot 4: invalid
        -10.0,      // slot 5: Rocket Launcher (negative ignored)
        f32::NAN,   // slot 6: invalid
        75.0,       // slot 7: Railgun
    ];
    assert_eq!(
        ai.choose_best_fight_weapon_from_weights(handle, &slice_weights),
        7,
        "slice scorer ignores invalid high-weight slots and selects Railgun (7)"
    );
    assert_eq!(
        ai.choose_best_fight_weapon_from_weights(handle, &[-1.0, 0.0, -5.0, 99.0, 0.0, 0.0]),
        0,
        "slice scorer returns 0 when all valid slots are <= 0"
    );

    // Direct standalone BotWeaponState usage without WeaponAi.
    let standalone_cfg = WeaponConfig::load_from_str(
        "slot0.c",
        "projectileinfo { name \"p\" damage 10 } weaponinfo { number 0 name \"ZeroGun\" projectile \"p\" }",
    )
    .expect("slot 0 weapon config");
    let mut standalone_ws = BotWeaponState::new();
    standalone_ws.set_weights(
        &standalone_cfg,
        Box::new(StaticWeightTable::new(vec![("ZeroGun", 42.0)])),
    );
    assert_eq!(
        standalone_ws.choose_best_fight_weapon(&standalone_cfg, &[]),
        0,
        "weapon at slot 0 evaluates to 0"
    );
    assert_eq!(
        standalone_ws.choose_best_fight_weapon_from_weights(&standalone_cfg, &[42.0]),
        0,
        "slice scorer evaluates slot 0"
    );
}

struct ExpectedQ3Weapon {
    number: i32,
    name: &'static str,
    projectile: &'static str,
    numprojectiles: i32,
    speed: f32,
    damage: i32,
    radius: f32,
    damagetype: i32,
}

fn assert_expected_weapons(config: &WeaponConfig, expected: &[ExpectedQ3Weapon]) {
    for spec in expected {
        let wi = config
            .valid_weapon_info(spec.number)
            .unwrap_or_else(|| panic!("expected valid weapon #{} ({})", spec.number, spec.name));
        assert!(wi.valid, "{}: valid flag", spec.name);
        assert_eq!(wi.number, spec.number, "{}: weapon number", spec.name);
        assert_eq!(wi.name, spec.name, "{}: weapon name", spec.name);
        assert_eq!(
            wi.projectile, spec.projectile,
            "{}: projectile reference",
            spec.name
        );
        assert_eq!(
            wi.numprojectiles, spec.numprojectiles,
            "{}: numprojectiles",
            spec.name
        );
        assert_f32_near(wi.speed, spec.speed, &format!("{}: speed", spec.name));
        assert_eq!(
            wi.proj.name, spec.projectile,
            "{}: linked proj.name",
            spec.name
        );
        assert_eq!(
            wi.proj.damage, spec.damage,
            "{}: linked proj.damage",
            spec.name
        );
        assert_f32_near(
            wi.proj.radius,
            spec.radius,
            &format!("{}: linked proj.radius", spec.name),
        );
        assert_eq!(
            wi.proj.damagetype, spec.damagetype,
            "{}: linked proj.damagetype",
            spec.name
        );
    }
}

const CLASSIC_Q3_WEAPONS: &[ExpectedQ3Weapon] = &[
    ExpectedQ3Weapon {
        number: 1,
        name: "Gauntlet",
        projectile: "gauntletdamage",
        numprojectiles: 1,
        speed: 0.0,
        damage: 50,
        radius: 0.0,
        damagetype: DAMAGETYPE_IMPACT,
    },
    ExpectedQ3Weapon {
        number: 2,
        name: "Machinegun",
        projectile: "machinegunbullet",
        numprojectiles: 1,
        speed: 0.0,
        damage: 7,
        radius: 0.0,
        damagetype: DAMAGETYPE_IMPACT,
    },
    ExpectedQ3Weapon {
        number: 3,
        name: "Shotgun",
        projectile: "shotgunbullet",
        numprojectiles: 11,
        speed: 0.0,
        damage: 10,
        radius: 0.0,
        damagetype: DAMAGETYPE_IMPACT,
    },
    ExpectedQ3Weapon {
        number: 4,
        name: "Grenade Launcher",
        projectile: "grenade",
        numprojectiles: 1,
        speed: 700.0,
        damage: 120,
        radius: 160.0,
        damagetype: DAMAGETYPE_IMPACT | DAMAGETYPE_RADIAL,
    },
    ExpectedQ3Weapon {
        number: 5,
        name: "Rocket Launcher",
        projectile: "rocket",
        numprojectiles: 1,
        speed: 900.0,
        damage: 100,
        radius: 120.0,
        damagetype: DAMAGETYPE_IMPACT | DAMAGETYPE_RADIAL,
    },
    ExpectedQ3Weapon {
        number: 6,
        name: "Lightning Gun",
        projectile: "lightning",
        numprojectiles: 1,
        speed: 0.0,
        damage: 8,
        radius: 0.0,
        damagetype: DAMAGETYPE_IMPACT,
    },
    ExpectedQ3Weapon {
        number: 7,
        name: "Railgun",
        projectile: "rail",
        numprojectiles: 1,
        speed: 0.0,
        damage: 100,
        radius: 0.0,
        damagetype: DAMAGETYPE_IMPACT,
    },
    ExpectedQ3Weapon {
        number: 8,
        name: "Plasma Gun",
        projectile: "plasma",
        numprojectiles: 1,
        speed: 2000.0,
        damage: 20,
        radius: 20.0,
        damagetype: DAMAGETYPE_IMPACT | DAMAGETYPE_RADIAL,
    },
    ExpectedQ3Weapon {
        number: 9,
        name: "BFG10K",
        projectile: "bfgexplosion",
        numprojectiles: 1,
        speed: 2000.0,
        damage: 100,
        radius: 100.0,
        damagetype: DAMAGETYPE_IMPACT | DAMAGETYPE_RADIAL,
    },
];

const PAK4_MISSIONPACK_WEAPONS: &[ExpectedQ3Weapon] = &[
    ExpectedQ3Weapon {
        number: 11,
        name: "Nailgun",
        projectile: "nail",
        numprojectiles: 13,
        speed: 0.0,
        damage: 30,
        radius: 0.0,
        damagetype: DAMAGETYPE_IMPACT,
    },
    ExpectedQ3Weapon {
        number: 12,
        name: "Prox Launcher",
        projectile: "mine",
        numprojectiles: 1,
        speed: 0.0,
        damage: 0,
        radius: 0.0,
        damagetype: DAMAGETYPE_RADIAL,
    },
    ExpectedQ3Weapon {
        number: 13,
        name: "Chaingun",
        projectile: "chaingunbullet",
        numprojectiles: 1,
        speed: 0.0,
        damage: 7,
        radius: 0.0,
        damagetype: DAMAGETYPE_IMPACT,
    },
];

#[test]
fn parses_real_quake3_weapons_c_from_baseq3_pakset() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!("skipping real Q3A weapons.c test: {DEFAULT_BASEDIR} missing");
        return;
    }

    let paks = Arc::new(PakSet::open(basedir).expect("open local baseq3 PK3 archives"));

    let paks_for_full = Arc::clone(&paks);
    let config = WeaponConfig::load("botfiles/weapons.c", move |path| {
        paks_for_full.read_file(path).ok().flatten()
    })
    .expect("load real botfiles/weapons.c with #include \"inv.h\"");

    let mut pc = Precompiler::new();
    pc.add_include_path("botfiles");
    let paks_for_pc = Arc::clone(&paks);
    pc.set_loader(move |path| paks_for_pc.read_file(path).ok().flatten());
    let config_via_pc = WeaponConfig::load_with_precompiler(&mut pc, "weapons.c")
        .expect("load real weapons.c via configured Precompiler");
    assert_eq!(
        config, config_via_pc,
        "loading botfiles/weapons.c and weapons.c via Precompiler must produce identical configs"
    );

    assert_eq!(
        config.num_weapons(),
        DEFAULT_MAX_WEAPONINFO,
        "real config has 32 weapon slots"
    );
    assert!(
        config.num_projectiles() >= 9,
        "real Q3A weapons.c defines at least 9 projectiles, got {}",
        config.num_projectiles()
    );
    assert!(!config.weapons[0].valid, "slot 0 is invalid");
    assert!(
        !config.weapon_info(10).expect("slot 10 in bounds").valid,
        "slot 10 (Grappling Hook) is not defined in baseq3 weapons.c"
    );

    assert_expected_weapons(&config, CLASSIC_Q3_WEAPONS);
    if config.num_projectiles() == 12 {
        assert_expected_weapons(&config, PAK4_MISSIONPACK_WEAPONS);
    }

    let mut ai = WeaponAi::new();
    let paks_for_ai = Arc::clone(&paks);
    ai.setup_with_loader("weapons.c", move |path| {
        paks_for_ai.read_file(path).ok().flatten()
    })
    .expect("WeaponAi::setup_with_loader succeeds on real Q3A weapons.c");

    let ws_handle = ai.alloc_weapon_state().expect("allocate bot weapon state");
    let bfg = ai
        .get_weapon_info(ws_handle, 9)
        .expect("BotGetWeaponInfo(9) returns BFG10K");
    assert_eq!(bfg.name, "BFG10K", "BotGetWeaponInfo(9) name");
    assert_eq!(bfg.proj.name, "bfgexplosion", "BFG10K projectile name");

    ai.set_weapon_weights(
        ws_handle,
        Box::new(StaticWeightTable::new(vec![
            ("Gauntlet", 10.0),
            ("Shotgun", 70.0),
            ("Rocket Launcher", 120.0),
            ("Railgun", 110.0),
            ("BFG10K", 200.0),
        ])),
    )
    .expect("install weapon weights on real Q3A config");
    assert_eq!(
        ai.choose_best_fight_weapon(ws_handle, &[]),
        9,
        "BFG10K (9) chosen as highest-weighted weapon"
    );

    let fastest_projectile = ai.choose_best_fight_weapon_with(ws_handle, &[], |wi, _| wi.speed);
    assert_eq!(
        fastest_projectile, 8,
        "Plasma Gun (8) ties BFG10K at speed 2000 and wins via lower weapon number"
    );

    ai.free_weapon_state(ws_handle)
        .expect("free bot weapon state");
}
