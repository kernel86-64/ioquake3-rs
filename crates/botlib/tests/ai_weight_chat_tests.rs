//! Unit and integration tests for `ai_weight` (`be_ai_weight.c`) and
//! `ai_chat` (`be_ai_char.c`), including asset-gated Q3A `PakSet` coverage.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::rc::Rc;

use ioq3_botlib::ai_chat::{
    BotCharacter, CHARACTERISTIC_AGGRESSION, CHARACTERISTIC_AIM_ACCURACY,
    CHARACTERISTIC_AIM_ACCURACY_MACHINEGUN, CHARACTERISTIC_AIM_ACCURACY_RAILGUN,
    CHARACTERISTIC_AIM_SKILL, CHARACTERISTIC_ALERTNESS, CHARACTERISTIC_ATTACK_SKILL,
    CHARACTERISTIC_CHAT_CPM, CHARACTERISTIC_FIRETHROTTLE, CHARACTERISTIC_GENDER,
    CHARACTERISTIC_ITEMWEIGHTS, CHARACTERISTIC_NAME, CHARACTERISTIC_REACTIONTIME,
    CHARACTERISTIC_VIEW_MAXCHANGE, CHARACTERISTIC_WALKER, CHARACTERISTIC_WEAPONWEIGHTS,
    CharacterError, CharacteristicValue, MAX_CHARACTERISTICS, default_characteristics,
    interpolate_characters, load_character, load_character_from_str,
    load_character_with_precompiler,
};
use ioq3_botlib::ai_weight::{
    FuzzyNode, FuzzySeperator, MAX_INVENTORYVALUE, MAX_WEIGHTS, WT_BALANCE, WT_INTERPOLATE,
    WeightConfig, WeightError, interbreed_weight_configs, read_weight_config,
    read_weight_config_from_str, read_weight_config_with_precompiler,
    try_interbreed_weight_configs,
};
use ioq3_botlib::precomp::Precompiler;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

// Q3A inventory indices from `botfiles/inv.h`.
const INVENTORY_ARMOR: usize = 1;
const INVENTORY_GAUNTLET: usize = 4;
const INVENTORY_SHOTGUN: usize = 5;
const INVENTORY_ROCKETLAUNCHER: usize = 8;
const INVENTORY_SHELLS: usize = 18;
const INVENTORY_ROCKETS: usize = 23;
const INVENTORY_SCOUT: usize = 41;

fn assert_approx(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: expected {expected} +/- {eps}, got {actual}"
    );
}

fn map_loader(files: &[(&str, &str)]) -> impl FnMut(&str) -> Option<Vec<u8>> + 'static {
    let map: HashMap<String, Vec<u8>> = files
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec()))
        .collect();
    move |path: &str| map.get(path).cloned()
}

fn pak_loader(pak: &Rc<PakSet>) -> impl FnMut(&str) -> Option<Vec<u8>> + 'static {
    let pak = Rc::clone(pak);
    move |path: &str| pak.read_file(path).ok().flatten()
}

fn make_balanced_pair(w1: f32, w2: f32) -> WeightConfig {
    let src = format!(
        r#"
        weight "balanced"
        {{
            switch(1)
            {{
                case 10: return balance({w1}, 10, 90);
                default:
                {{
                    switch(2)
                    {{
                        case 5: return balance({w2}, 20, 100);
                        default: return 7;
                    }}
                }}
            }}
        }}
        "#
    );
    match read_weight_config_from_str("gen.c", &src) {
        Ok(cfg) => cfg,
        Err(err) => panic!("failed to parse generated weight config: {err}"),
    }
}

fn sample_character_files() -> [(&'static str, &'static str); 3] {
    const CHARS_H: &str = r"
        #define CHARACTERISTIC_NAME           0
        #define CHARACTERISTIC_ATTACK_SKILL   2
        #define CHARACTERISTIC_VIEW_MAXCHANGE 5
        #define CHARACTERISTIC_REACTIONTIME   6
        #define CHARACTERISTIC_AIM_ACCURACY   7
        #define CHARACTERISTIC_ALERTNESS      46
    ";
    const DEFAULT_C: &str = r#"
        #include "chars.h"
        skill 1
        {
            CHARACTERISTIC_NAME           "Default"
            CHARACTERISTIC_ATTACK_SKILL   0.2
            CHARACTERISTIC_VIEW_MAXCHANGE 90
            CHARACTERISTIC_REACTIONTIME   3.0
            CHARACTERISTIC_AIM_ACCURACY   0.3
            CHARACTERISTIC_ALERTNESS      0.4
        }
        skill 4
        {
            CHARACTERISTIC_NAME           "Default"
            CHARACTERISTIC_ATTACK_SKILL   0.8
            CHARACTERISTIC_VIEW_MAXCHANGE 240
            CHARACTERISTIC_REACTIONTIME   1.5
            CHARACTERISTIC_AIM_ACCURACY   0.7
            CHARACTERISTIC_ALERTNESS      0.9
        }
        skill 5
        {
            CHARACTERISTIC_NAME           "Default"
            CHARACTERISTIC_ATTACK_SKILL   1.0
            CHARACTERISTIC_VIEW_MAXCHANGE 360
            CHARACTERISTIC_REACTIONTIME   0.5
            CHARACTERISTIC_AIM_ACCURACY   1.0
            CHARACTERISTIC_ALERTNESS      1.0
        }
    "#;
    const BOT_C: &str = r#"
        #include "chars.h"
        skill 1
        {
            CHARACTERISTIC_NAME           "Hunter"
            CHARACTERISTIC_ATTACK_SKILL   0.5
            CHARACTERISTIC_VIEW_MAXCHANGE 180
            CHARACTERISTIC_REACTIONTIME   2.0
        }
        skill 4
        {
            CHARACTERISTIC_NAME           "Hunter"
            CHARACTERISTIC_ATTACK_SKILL   0.8
            CHARACTERISTIC_VIEW_MAXCHANGE 300
            CHARACTERISTIC_REACTIONTIME   1.0
            CHARACTERISTIC_AIM_ACCURACY   0.9
        }
        skill 5
        {
            CHARACTERISTIC_NAME           "Hunter"
            CHARACTERISTIC_ATTACK_SKILL   1.0
            CHARACTERISTIC_VIEW_MAXCHANGE 360
            CHARACTERISTIC_REACTIONTIME   0.2
            CHARACTERISTIC_AIM_ACCURACY   1.0
        }
    "#;
    [
        ("botfiles/chars.h", CHARS_H),
        ("botfiles/bots/default_c.c", DEFAULT_C),
        ("botfiles/bots/hunter_c.c", BOT_C),
    ]
}

// =========================================================================
// ai_weight tests
// =========================================================================

#[test]
fn weight_parse_bare_returns_and_find() {
    let source = r#"
        weight "flat_fixed" { return 42.5; }
        weight "flat_unbraced" return balance(100, 70, 130);
    "#;

    let cfg = read_weight_config_from_str("flat.c", source).expect("parse flat weights");
    assert_eq!(cfg.filename, "flat.c", "filename preserved");
    assert_eq!(cfg.weights.len(), 2, "two weights parsed");
    assert_eq!(WT_BALANCE, 1, "WT_BALANCE constant");
    assert_eq!(WT_INTERPOLATE, 2, "WT_INTERPOLATE constant");

    let idx_flat = cfg.find_fuzzy_weight("flat_fixed").expect("flat_fixed");
    let idx_bal = cfg
        .find_fuzzy_weight("flat_unbraced")
        .expect("flat_unbraced");
    assert_eq!(
        cfg.find_fuzzy_weight("does_not_exist"),
        None,
        "missing weight returns None"
    );

    let balanced_root: &FuzzyNode = &cfg.weights[idx_bal].root;
    assert_eq!(balanced_root.weight_type, WT_BALANCE, "balance type");
    assert_eq!(
        balanced_root.value, MAX_INVENTORYVALUE,
        "bare return uses MAX_INVENTORYVALUE"
    );
    assert_approx(balanced_root.weight, 100.0, 1e-6, "balance weight");
    assert_approx(balanced_root.min_weight, 70.0, 1e-6, "balance min");
    assert_approx(balanced_root.max_weight, 130.0, 1e-6, "balance max");

    assert_approx(cfg.fuzzy_weight(&[], idx_flat), 42.5, 1e-6, "flat weight");
    assert_approx(
        cfg.fuzzy_weight(&[], 999),
        0.0,
        1e-6,
        "out-of-bounds weight_num returns 0",
    );
}

#[test]
fn weight_switch_piecewise_interpolation_and_nested_trees() {
    let source = r#"
        weight "linear_ramp"
        {
            switch(1)
            {
                case 10: return 100;
                case 20: return 50;
                case 40: return 10;
                default: return 0;
            }
        }
        weight "nested_switch"
        {
            switch(1)
            {
                case 10:
                {
                    switch(2)
                    {
                        case 5: return 80;
                        default: return 40;
                    }
                }
                case 20:
                {
                    switch(2)
                    {
                        case 5: return 20;
                        default: return 10;
                    }
                }
                default: return 0;
            }
        }
        weight "missing_default"
        {
            switch(1) { case 5: return 25; }
        }
    "#;

    let cfg = read_weight_config_from_str("switches.c", source).expect("parse switches");
    let idx_ramp = cfg.find_fuzzy_weight("linear_ramp").expect("linear_ramp");
    let idx_nested = cfg
        .find_fuzzy_weight("nested_switch")
        .expect("nested_switch");
    let idx_nodef = cfg
        .find_fuzzy_weight("missing_default")
        .expect("missing_default");

    let ramp_cases: &[(i32, f32)] = &[
        (0, 100.0),
        (9, 100.0),
        (10, 100.0),
        (15, 75.0),
        (20, 50.0),
        (25, 40.0),
        (30, 30.0),
        (40, 0.0),
        (500, 0.0),
    ];
    for &(inv1, expected) in ramp_cases {
        assert_approx(
            cfg.fuzzy_weight(&[0, inv1], idx_ramp),
            expected,
            1e-5,
            &format!("linear_ramp inv[1]={inv1}"),
        );
    }

    assert_approx(
        cfg.fuzzy_weight(&[0, 15, 0], idx_nested),
        50.0,
        1e-5,
        "nested switch interpolation (child case)",
    );
    assert_approx(
        cfg.fuzzy_weight(&[0, 15, 10], idx_nested),
        25.0,
        1e-5,
        "nested switch interpolation (child default)",
    );
    assert_approx(
        cfg.fuzzy_weight(&[0, 20, 0], idx_nested),
        0.0,
        1e-5,
        "nested switch outer default",
    );
    assert_approx(
        cfg.fuzzy_weight(&[0, 3], idx_nodef),
        25.0,
        1e-5,
        "missing_default before case",
    );
    assert_approx(
        cfg.fuzzy_weight(&[0, 5], idx_nodef),
        0.0,
        1e-5,
        "missing_default synthesized default",
    );
}

#[test]
fn weight_virtual_loader_includes_macros_and_evalfloat() {
    let loader = map_loader(&[
        ("botfiles/defs.h", "#define INV_ARMOR 1\n#define BR 20\n"),
        (
            "botfiles/common_fw.c",
            r#"
                #define MZ(v) (v) < 0 ? 0 : (v)
                #define SCALE(v) balance($evalfloat(MZ(v)), $evalfloat(MZ((v)-BR)), $evalfloat(MZ((v)+BR)))
                weight "armor"
                {
                    switch(INV_ARMOR)
                    {
                        case 50: return SCALE(BASE_ARMOR);
                        default: return SCALE(10);
                    }
                }
            "#,
        ),
        (
            "botfiles/bots/test_i.c",
            r#"
                #include "defs.h"
                #define BASE_ARMOR 60
                #include "common_fw.c"
            "#,
        ),
    ]);

    let cfg = read_weight_config("bots/test_i.c", loader).expect("parse via virtual loader");
    assert_eq!(cfg.weights.len(), 1, "one weight included");
    let idx = cfg.find_fuzzy_weight("armor").expect("armor weight");

    assert_approx(
        cfg.fuzzy_weight(&[0, 25], idx),
        60.0,
        1e-4,
        "macro-evaluated weight",
    );
    assert_approx(
        cfg.fuzzy_weight(&[0, 50], idx),
        10.0,
        1e-4,
        "macro-evaluated default",
    );

    let default_node = cfg.weights[idx].root.next.as_deref().expect("default node");
    assert_eq!(default_node.weight_type, WT_BALANCE, "default is balanced");
    assert_approx(default_node.min_weight, 0.0, 1e-4, "MZ clamped min to 0");
    assert_approx(default_node.max_weight, 30.0, 1e-4, "max is 10+20=30");
}

#[test]
fn weight_undecided_and_balance_range_scaling() {
    let cfg = make_balanced_pair(30.0, 40.0);

    let mut seed_a = 12345_i32;
    let mut seed_b = 12345_i32;
    let first = cfg.fuzzy_weight_undecided(&[0, 5], 0, &mut seed_a);
    let first_b = cfg.fuzzy_weight_undecided(&[0, 5], 0, &mut seed_b);
    assert_eq!(
        first.to_bits(),
        first_b.to_bits(),
        "same PRNG seed yields identical undecided weight"
    );
    assert!(
        (10.0..90.0).contains(&first),
        "undecided weight {first} must lie in [10, 90)"
    );

    let mut seen_distinct = false;
    for _ in 0..32 {
        let sample = cfg.fuzzy_weight_undecided(&[0, 5], 0, &mut seed_a);
        assert!(
            (10.0..90.0).contains(&sample),
            "undecided sample {sample} out of [10, 90)"
        );
        if (sample - first).abs() > 1e-3 {
            seen_distinct = true;
        }
    }
    assert!(
        seen_distinct,
        "undecided samples should vary across PRNG steps"
    );

    let mut seed_fixed = 99_i32;
    assert_approx(
        cfg.fuzzy_weight_undecided(&[0, 20, 10], 0, &mut seed_fixed),
        7.0,
        1e-6,
        "fixed leaf stays exact in undecided mode",
    );

    let mut collapsed = cfg.clone();
    collapsed.scale_fuzzy_balance_range(0.0);
    let mut seed_col = 777_i32;
    for _ in 0..8 {
        assert_approx(
            collapsed.fuzzy_weight_undecided(&[0, 5], 0, &mut seed_col),
            50.0,
            1e-6,
            "zero balance scale collapses undecided weight to midpoint",
        );
    }

    let mut clamped_hi = cfg.clone();
    clamped_hi.scale_fuzzy_balance_range(250.0);
    assert_approx(
        clamped_hi.weights[0].root.min_weight,
        -3950.0,
        1e-3,
        "scale clamped at 100 min",
    );
    assert_approx(
        clamped_hi.weights[0].root.max_weight,
        4050.0,
        1e-3,
        "scale clamped at 100 max",
    );

    let mut scaled = cfg;
    scaled.scale_weight("balanced", 0.5);
    assert_approx(
        scaled.fuzzy_weight(&[0, 5], 0),
        50.0,
        1e-6,
        "scale_weight sets (min+max)*0.5",
    );
}

#[test]
fn weight_interbreed_and_evolve() {
    let cfg1 = make_balanced_pair(30.0, 40.0);
    let cfg2 = make_balanced_pair(70.0, 80.0);

    let mut prng = 42_i32;
    let child = interbreed_weight_configs(&cfg1, &cfg2, &mut prng);
    assert_approx(
        child.fuzzy_weight(&[0, 5], 0),
        50.0,
        1e-6,
        "interbreed top-level average (30+70)/2",
    );
    assert_approx(
        child.fuzzy_weight(&[0, 20, 2], 0),
        60.0,
        1e-6,
        "interbreed nested child average (40+80)/2",
    );
    assert_approx(
        child.fuzzy_weight(&[0, 20, 10], 0),
        7.0,
        1e-6,
        "interbreed preserves fixed leaf",
    );
    let root = &child.weights[0].root;
    assert!(
        root.min_weight <= root.weight && root.weight <= root.max_weight,
        "interbreed keeps min <= weight <= max"
    );
    assert_approx(
        root.min_weight,
        10.0,
        1e-6,
        "interbreed preserves lower bound when weight is inside range",
    );

    let mismatched = read_weight_config_from_str("other.c", r#"weight "x" { return 1; }"#)
        .expect("parse mismatched");
    let err = try_interbreed_weight_configs(&cfg1, &mismatched, &mut prng)
        .expect_err("structural mismatch must error");
    assert!(
        matches!(err, WeightError::InterbreedMismatch { .. }),
        "expected InterbreedMismatch, got {err:?}"
    );

    let mut evolved = cfg1;
    let mut evo_seed = 2026_i32;
    let before = evolved.fuzzy_weight(&[0, 5], 0);
    for _ in 0..25 {
        evolved.evolve_weight_config(&mut evo_seed);
    }
    let after = evolved.fuzzy_weight(&[0, 5], 0);
    assert!(
        (after - before).abs() > 1e-4,
        "evolve should mutate balanced leaf ({before} -> {after})"
    );
    let evo_root = &evolved.weights[0].root;
    assert!(
        evo_root.min_weight <= evo_root.weight && evo_root.weight <= evo_root.max_weight,
        "evolved leaf maintains min <= weight <= max"
    );
    assert_approx(
        evolved.fuzzy_weight(&[0, 20, 10], 0),
        7.0,
        1e-6,
        "evolve leaves fixed leaf unchanged",
    );
}

#[test]
fn weight_parser_errors_and_edge_cases() {
    let err = read_weight_config("bots/missing_i.c", |_| None).expect_err("missing file errors");
    assert!(
        matches!(err, WeightError::FileNotFound { .. }),
        "expected FileNotFound, got {err:?}"
    );

    let dup_default = r#"
        weight "bad"
        {
            switch(1)
            {
                default: return 1;
                default: return 2;
            }
        }
    "#;
    let err = read_weight_config_from_str("dup.c", dup_default).expect_err("dup default errors");
    assert!(
        matches!(err, WeightError::Parse { .. }),
        "expected Parse error for duplicate default, got {err:?}"
    );

    let err = read_weight_config_from_str("bad.c", "bogus \"x\" { return 1; }")
        .expect_err("invalid top-level keyword errors");
    assert!(
        matches!(err, WeightError::Parse { .. }),
        "expected Parse error for bogus keyword, got {err:?}"
    );

    let neg_cfg =
        read_weight_config_from_str("neg.c", r#"weight "neg" { return -15; }"#).expect("neg value");
    assert_approx(
        neg_cfg.fuzzy_weight(&[], 0),
        15.0,
        1e-6,
        "C ReadValue quirk uses magnitude after '-'",
    );

    let mut many = String::new();
    for i in 0..(MAX_WEIGHTS + 10) {
        let _ = writeln!(many, "weight \"w{i}\" {{ return {i}; }}");
    }
    let capped = read_weight_config_from_str("many.c", &many).expect("parse > MAX_WEIGHTS");
    assert_eq!(
        capped.weights.len(),
        MAX_WEIGHTS,
        "weight list caps at MAX_WEIGHTS"
    );

    let leaf = FuzzySeperator::leaf(3, 10, 5.5);
    assert_eq!(leaf.weight_type, 0, "leaf weight_type is 0");
    let bal = FuzzySeperator::balanced(3, 10, 5.5, 2.0, 9.0);
    assert_eq!(bal.weight_type, WT_BALANCE, "balanced weight_type");
}

// =========================================================================
// ai_chat (be_ai_char.c) tests
// =========================================================================

#[test]
fn character_inheritance_and_skill_interpolation() {
    let files = sample_character_files();

    let ch1 = load_character("bots/hunter_c.c", 1.0, map_loader(&files)).expect("load skill 1");
    assert_eq!(
        ch1.characteristic_string(CHARACTERISTIC_NAME),
        Some("Hunter"),
        "bot name overrides default"
    );
    assert_approx(
        ch1.characteristic_float(CHARACTERISTIC_ATTACK_SKILL),
        0.5,
        1e-6,
        "skill 1 attack skill",
    );
    assert_approx(
        ch1.characteristic_float(CHARACTERISTIC_AIM_ACCURACY),
        0.3,
        1e-6,
        "skill 1 aim accuracy inherited from default_c.c",
    );
    assert_approx(
        ch1.characteristic_float(CHARACTERISTIC_ALERTNESS),
        0.4,
        1e-6,
        "skill 1 alertness inherited from default_c.c",
    );
    assert_eq!(
        ch1.characteristic_integer(CHARACTERISTIC_VIEW_MAXCHANGE),
        180,
        "skill 1 view maxchange integer"
    );

    let ch25 = load_character("bots/hunter_c.c", 2.5, map_loader(&files)).expect("load skill 2.5");
    assert_approx(ch25.skill, 2.5, 1e-6, "interpolated skill stored");
    assert_approx(
        ch25.characteristic_float(CHARACTERISTIC_ATTACK_SKILL),
        0.65,
        1e-6,
        "attack skill interpolated (0.5 + 0.8)/2",
    );
    assert_approx(
        ch25.characteristic_float(CHARACTERISTIC_REACTIONTIME),
        1.5,
        1e-6,
        "reaction time interpolated (2.0 + 1.0)/2",
    );
    assert_approx(
        ch25.characteristic_float(CHARACTERISTIC_AIM_ACCURACY),
        0.6,
        1e-6,
        "default-inherited skill 1 interpolated with overridden skill 4",
    );
    assert_approx(
        ch25.characteristic_float(CHARACTERISTIC_ALERTNESS),
        0.65,
        1e-6,
        "both-default interpolated alertness",
    );
    assert_eq!(
        ch25.characteristic_integer(CHARACTERISTIC_VIEW_MAXCHANGE),
        180,
        "integer characteristic comes from lower anchor skill"
    );

    let ch45 = load_character("bots/hunter_c.c", 4.5, map_loader(&files)).expect("load skill 4.5");
    assert_approx(
        ch45.characteristic_float(CHARACTERISTIC_ATTACK_SKILL),
        0.9,
        1e-6,
        "skill 4.5 attack skill",
    );
    assert_approx(
        ch45.characteristic_float(CHARACTERISTIC_REACTIONTIME),
        0.6,
        1e-6,
        "skill 4.5 reaction time",
    );
}

#[test]
fn character_skill_clamping_and_typed_bounded_accessors() {
    let files = sample_character_files();

    let ch1 = load_character("bots/hunter_c.c", 1.0, map_loader(&files)).expect("load skill 1");
    let ch_lo = load_character("bots/hunter_c.c", -3.0, map_loader(&files)).expect("clamp low");
    let ch_hi = load_character("bots/hunter_c.c", 99.0, map_loader(&files)).expect("clamp high");
    let ch_nan =
        load_character("bots/hunter_c.c", f32::NAN, map_loader(&files)).expect("clamp NaN");
    assert_approx(ch_lo.skill, 1.0, 1e-6, "low skill clamped to 1.0");
    assert_approx(ch_hi.skill, 5.0, 1e-6, "high skill clamped to 5.0");
    assert_approx(ch_nan.skill, 1.0, 1e-6, "NaN skill clamped to 1.0");

    assert_approx(
        ch1.characteristic_float(CHARACTERISTIC_VIEW_MAXCHANGE),
        180.0,
        1e-6,
        "integer characteristic converts to float",
    );
    assert_eq!(
        ch1.characteristic_integer(CHARACTERISTIC_REACTIONTIME),
        2,
        "float characteristic truncates to integer"
    );
    assert_eq!(
        ch1.characteristic_integer(CHARACTERISTIC_ATTACK_SKILL),
        0,
        "0.5 truncates toward zero to 0"
    );
    assert_approx(
        ch1.characteristic_b_float(CHARACTERISTIC_ATTACK_SKILL, 0.6, 1.0),
        0.6,
        1e-6,
        "b_float clamps to min",
    );
    assert_approx(
        ch1.characteristic_b_float(CHARACTERISTIC_ATTACK_SKILL, 0.0, 0.25),
        0.25,
        1e-6,
        "b_float clamps to max",
    );
    assert_approx(
        ch1.characteristic_b_float(CHARACTERISTIC_ATTACK_SKILL, 2.0, 1.0),
        0.0,
        1e-6,
        "b_float returns 0 when min > max",
    );
    assert_eq!(
        ch1.characteristic_b_integer(CHARACTERISTIC_VIEW_MAXCHANGE, 200, 360),
        200,
        "b_integer clamps to min"
    );
    assert_eq!(
        ch1.characteristic_b_integer(CHARACTERISTIC_VIEW_MAXCHANGE, 10, 120),
        120,
        "b_integer clamps to max"
    );
    assert_eq!(
        ch1.characteristic_b_integer(CHARACTERISTIC_VIEW_MAXCHANGE, 50, 10),
        0,
        "b_integer returns 0 when min > max"
    );
    assert_eq!(
        ch1.characteristic_string(CHARACTERISTIC_ATTACK_SKILL),
        None,
        "float slot returns None from characteristic_string"
    );
    assert_eq!(
        ch1.characteristic_string(MAX_CHARACTERISTICS),
        None,
        "out-of-range index returns None"
    );
    assert_approx(
        ch1.characteristic_float(CHARACTERISTIC_NAME),
        0.0,
        1e-6,
        "string slot returns 0.0 from characteristic_float",
    );
    assert_eq!(
        ch1.characteristic_integer(CHARACTERISTIC_NAME),
        0,
        "string slot returns 0 from characteristic_integer"
    );
}

#[test]
fn character_from_str_defaults_and_error_paths() {
    let text = r#"
        skill 1 { 0 "Solo" 2 0.25 5 120 }
        skill 4 { 0 "Solo" 2 0.85 5 240 }
    "#;
    let ch = load_character_from_str("solo_c.c", 2.0, text).expect("load_character_from_str");
    assert_approx(
        ch.characteristic_float(2),
        0.45,
        1e-5,
        "1/3 interpolation from in-memory string",
    );
    assert_eq!(
        ch.characteristic_string(0),
        Some("Solo"),
        "string from in-memory string"
    );
    assert_eq!(
        ch.characteristic_integer(5),
        120,
        "int kept from skill 1 in in-memory string"
    );

    let mut base = BotCharacter::new("a.c", 2.0);
    base.characteristics[0] = Some(CharacteristicValue::Text("Alpha".to_string()));
    base.characteristics[2] = Some(CharacteristicValue::Float(0.4));
    let mut def = BotCharacter::new("def.c", 2.0);
    def.characteristics[0] = Some(CharacteristicValue::Text("Def".to_string()));
    def.characteristics[6] = Some(CharacteristicValue::Float(1.5));
    default_characteristics(&mut base, &def);
    assert_eq!(
        base.characteristic_string(0),
        Some("Alpha"),
        "existing characteristic not overwritten"
    );
    assert_approx(
        base.characteristic_float(6),
        1.5,
        1e-6,
        "missing characteristic filled from default",
    );
    let same_skill = interpolate_characters(&base, &base, 2.0);
    assert_approx(
        same_skill.characteristic_float(2),
        0.4,
        1e-6,
        "equal-skill interpolation does not divide by zero",
    );

    let err = load_character("bots/missing_c.c", 1.0, |_| None).expect_err("missing char file");
    assert!(
        matches!(err, CharacterError::FileNotFound { .. }),
        "expected FileNotFound, got {err:?}"
    );
    let err = load_character_from_str("dup.c", 1.0, "skill 1 { 2 0.5 2 0.6 }")
        .expect_err("duplicate characteristic must error");
    assert!(
        matches!(err, CharacterError::Parse { .. }),
        "expected Parse error for duplicate index, got {err:?}"
    );
    let err = load_character_from_str("oob.c", 1.0, "skill 1 { 80 0.5 }")
        .expect_err("out-of-range characteristic index must error");
    assert!(
        matches!(err, CharacterError::Parse { .. }),
        "expected Parse error for index 80, got {err:?}"
    );
    let err = load_character_from_str("baddef.c", 1.0, "notaskill 1 { }")
        .expect_err("unknown top-level keyword must error");
    assert!(
        matches!(err, CharacterError::Parse { .. }),
        "expected Parse error for unknown keyword, got {err:?}"
    );
}

// =========================================================================
// Asset-gated real Quake III Arena PakSet tests
// =========================================================================

fn open_q3_paks() -> Option<Rc<PakSet>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        eprintln!("skipping Q3A asset test: {DEFAULT_BASEDIR} not found");
        return None;
    }
    match PakSet::open(basedir) {
        Ok(paks) => Some(Rc::new(paks)),
        Err(err) => panic!("failed to open local Q3A baseq3 PakSet: {err}"),
    }
}

#[test]
fn q3a_real_sarge_item_weights() {
    let Some(paks) = open_q3_paks() else {
        return;
    };

    let item_cfg = read_weight_config("botfiles/bots/sarge_i.c", pak_loader(&paks))
        .expect("parse real botfiles/bots/sarge_i.c");
    assert!(
        item_cfg.weights.len() >= 40,
        "sarge_i.c should load full Q3A item weight table, got {}",
        item_cfg.weights.len()
    );

    let quad_idx = item_cfg
        .find_fuzzy_weight("item_quad")
        .expect("item_quad in sarge_i.c");
    let shard_idx = item_cfg
        .find_fuzzy_weight("item_armor_shard")
        .expect("item_armor_shard in sarge_i.c");
    let rl_item_idx = item_cfg
        .find_fuzzy_weight("weapon_rocketlauncher")
        .expect("weapon_rocketlauncher in sarge_i.c");
    let roam_idx = item_cfg
        .find_fuzzy_weight("item_botroam")
        .expect("item_botroam in sarge_i.c");

    let mut inv = vec![0_i32; 256];
    assert_approx(
        item_cfg.fuzzy_weight(&inv, quad_idx),
        400.0,
        1e-3,
        "Sarge item_quad weight",
    );
    assert_approx(
        item_cfg.fuzzy_weight(&inv, roam_idx),
        1.0,
        1e-3,
        "Sarge item_botroam weight",
    );

    let mut prng = 1337_i32;
    for _ in 0..16 {
        let undecided = item_cfg.fuzzy_weight_undecided(&inv, quad_idx, &mut prng);
        assert!(
            (370.0..430.0).contains(&undecided),
            "Sarge item_quad undecided {undecided} outside [370, 430)"
        );
    }

    inv[INVENTORY_SCOUT] = 0;
    inv[INVENTORY_ARMOR] = 5;
    assert_approx(
        item_cfg.fuzzy_weight(&inv, shard_idx),
        40.0,
        1e-3,
        "Sarge armor shard at 5 armor",
    );
    inv[INVENTORY_ARMOR] = 55;
    assert_approx(
        item_cfg.fuzzy_weight(&inv, shard_idx),
        35.0,
        1e-3,
        "Sarge armor shard interpolated at 55 armor",
    );
    inv[INVENTORY_SCOUT] = 1;
    assert_approx(
        item_cfg.fuzzy_weight(&inv, shard_idx),
        0.0,
        1e-3,
        "Sarge armor shard with Scout powerup returns 0",
    );

    let mut scaled_item = item_cfg.clone();
    scaled_item.scale_fuzzy_balance_range(0.0);
    assert_approx(
        scaled_item.fuzzy_weight_undecided(&inv, quad_idx, &mut prng),
        400.0,
        1e-3,
        "collapsed item_quad undecided equals 400.0",
    );

    let visor_item = read_weight_config("botfiles/bots/visor_i.c", pak_loader(&paks))
        .expect("parse real botfiles/bots/visor_i.c");
    inv.fill(0);
    let sarge_rl = item_cfg.fuzzy_weight(&inv, rl_item_idx);
    let visor_rl = visor_item.fuzzy_weight(&inv, rl_item_idx);
    let mut child = interbreed_weight_configs(&item_cfg, &visor_item, &mut prng);
    assert_approx(
        child.fuzzy_weight(&inv, rl_item_idx),
        f32::midpoint(sarge_rl, visor_rl),
        1e-3,
        "interbred Sarge+Visor weapon_rocketlauncher weight",
    );
    child.evolve_weight_config(&mut prng);
    assert!(
        child.fuzzy_weight(&inv, quad_idx).is_finite(),
        "evolved weight remains finite"
    );
}

#[test]
fn q3a_real_sarge_weapon_weights() {
    let Some(paks) = open_q3_paks() else {
        return;
    };

    let weap_cfg = read_weight_config("botfiles/bots/sarge_w.c", pak_loader(&paks))
        .expect("parse real botfiles/bots/sarge_w.c");
    let gauntlet_idx = weap_cfg
        .find_fuzzy_weight("Gauntlet")
        .expect("Gauntlet in sarge_w.c");
    let shotgun_idx = weap_cfg
        .find_fuzzy_weight("Shotgun")
        .expect("Shotgun in sarge_w.c");
    let rl_weap_idx = weap_cfg
        .find_fuzzy_weight("Rocket Launcher")
        .expect("Rocket Launcher in sarge_w.c");

    let mut inv = vec![0_i32; 256];
    assert_approx(
        weap_cfg.fuzzy_weight(&inv, gauntlet_idx),
        0.0,
        1e-3,
        "no gauntlet -> 0",
    );
    inv[INVENTORY_GAUNTLET] = 1;
    assert_approx(
        weap_cfg.fuzzy_weight(&inv, gauntlet_idx),
        10.0,
        1e-3,
        "Sarge W_GAUNTLET = 10",
    );

    assert_approx(
        weap_cfg.fuzzy_weight(&inv, shotgun_idx),
        0.0,
        1e-3,
        "no shotgun -> 0",
    );
    inv[INVENTORY_SHOTGUN] = 1;
    assert_approx(
        weap_cfg.fuzzy_weight(&inv, shotgun_idx),
        0.0,
        1e-3,
        "shotgun with 0 shells -> 0",
    );
    inv[INVENTORY_SHELLS] = 10;
    assert_approx(
        weap_cfg.fuzzy_weight(&inv, shotgun_idx),
        250.0,
        1e-3,
        "Sarge W_SHOTGUN = 250",
    );

    inv[INVENTORY_ROCKETLAUNCHER] = 1;
    inv[INVENTORY_ROCKETS] = 5;
    assert_approx(
        weap_cfg.fuzzy_weight(&inv, rl_weap_idx),
        100.0,
        1e-3,
        "Sarge W_ROCKETLAUNCHER = 100",
    );
}

#[test]
fn q3a_real_sarge_character_strings_and_ints() {
    let Some(paks) = open_q3_paks() else {
        return;
    };

    let skill_1 = load_character("botfiles/bots/sarge_c.c", 1.0, pak_loader(&paks))
        .expect("load Sarge skill 1");
    let skill_2_5 = load_character("botfiles/bots/sarge_c.c", 2.5, pak_loader(&paks))
        .expect("load Sarge skill 2.5");
    let skill_4 = load_character("botfiles/bots/sarge_c.c", 4.0, pak_loader(&paks))
        .expect("load Sarge skill 4");

    assert_eq!(
        skill_2_5.characteristic_string(CHARACTERISTIC_NAME),
        Some("Sarge"),
        "Sarge name"
    );
    assert_eq!(
        skill_2_5.characteristic_string(CHARACTERISTIC_GENDER),
        Some("male"),
        "Sarge gender"
    );
    assert_eq!(
        skill_2_5.characteristic_string(CHARACTERISTIC_WEAPONWEIGHTS),
        Some("bots/sarge_w.c"),
        "Sarge weapon weights path"
    );
    assert_eq!(
        skill_2_5.characteristic_string(CHARACTERISTIC_ITEMWEIGHTS),
        Some("bots/sarge_i.c"),
        "Sarge item weights path"
    );
    assert_eq!(
        skill_1.characteristic_integer(CHARACTERISTIC_VIEW_MAXCHANGE),
        180,
        "Sarge skill 1 view maxchange"
    );
    assert_eq!(
        skill_4.characteristic_integer(CHARACTERISTIC_VIEW_MAXCHANGE),
        240,
        "Sarge skill 4 view maxchange"
    );
    assert_eq!(
        skill_2_5.characteristic_integer(CHARACTERISTIC_VIEW_MAXCHANGE),
        180,
        "Sarge skill 2.5 keeps integer view maxchange from skill 1"
    );
    assert_eq!(
        skill_2_5.characteristic_b_integer(CHARACTERISTIC_CHAT_CPM, 1, 300),
        300,
        "Sarge chat cpm bounded to 300"
    );
}

#[test]
fn q3a_real_sarge_character_float_interpolation() {
    let Some(paks) = open_q3_paks() else {
        return;
    };

    let skill_1 = load_character("botfiles/bots/sarge_c.c", 1.0, pak_loader(&paks))
        .expect("load Sarge skill 1");
    let skill_2_5 = load_character("botfiles/bots/sarge_c.c", 2.5, pak_loader(&paks))
        .expect("load Sarge skill 2.5");
    let skill_4 = load_character("botfiles/bots/sarge_c.c", 4.0, pak_loader(&paks))
        .expect("load Sarge skill 4");
    let skill_4_5 = load_character("botfiles/bots/sarge_c.c", 4.5, pak_loader(&paks))
        .expect("load Sarge skill 4.5");
    let skill_5 = load_character("botfiles/bots/sarge_c.c", 5.0, pak_loader(&paks))
        .expect("load Sarge skill 5");

    let float_checks: &[(&BotCharacter, usize, f32, &str)] = &[
        (&skill_1, CHARACTERISTIC_ATTACK_SKILL, 0.5, "Sarge s1 atk"),
        (&skill_4, CHARACTERISTIC_ATTACK_SKILL, 0.75, "Sarge s4 atk"),
        (
            &skill_2_5,
            CHARACTERISTIC_ATTACK_SKILL,
            0.625,
            "Sarge s2.5 atk",
        ),
        (
            &skill_2_5,
            CHARACTERISTIC_REACTIONTIME,
            1.5,
            "Sarge s2.5 react",
        ),
        (
            &skill_1,
            CHARACTERISTIC_AIM_ACCURACY_RAILGUN,
            0.3,
            "Sarge s1 railgun (default_c.c)",
        ),
        (
            &skill_2_5,
            CHARACTERISTIC_AIM_ACCURACY_RAILGUN,
            0.55,
            "Sarge s2.5 railgun (0.3 -> 0.8)",
        ),
        (
            &skill_4_5,
            CHARACTERISTIC_AIM_ACCURACY_RAILGUN,
            0.9,
            "Sarge s4.5 railgun (0.8 -> 1.0)",
        ),
        (
            &skill_4,
            CHARACTERISTIC_AIM_ACCURACY_MACHINEGUN,
            0.6,
            "Sarge s4 mg",
        ),
        (&skill_5, CHARACTERISTIC_FIRETHROTTLE, 1.0, "Sarge s5 fire"),
        (&skill_1, CHARACTERISTIC_WALKER, 0.0, "Sarge s1 walker"),
    ];
    for &(ch, idx, expected, label) in float_checks {
        assert_approx(ch.characteristic_float(idx), expected, 1e-5, label);
    }
}

#[test]
fn q3a_real_visor_character_profile() {
    let Some(paks) = open_q3_paks() else {
        return;
    };

    let visor_2_5 = load_character("botfiles/bots/visor_c.c", 2.5, pak_loader(&paks))
        .expect("load Visor skill 2.5");
    let visor_4_5 = load_character("botfiles/bots/visor_c.c", 4.5, pak_loader(&paks))
        .expect("load Visor skill 4.5");

    assert_eq!(
        visor_2_5.characteristic_string(CHARACTERISTIC_NAME),
        Some("Visor"),
        "Visor name"
    );
    assert_approx(
        visor_2_5.characteristic_float(CHARACTERISTIC_AGGRESSION),
        0.95,
        1e-5,
        "Visor aggression",
    );
    assert_approx(
        visor_2_5.characteristic_float(CHARACTERISTIC_AIM_SKILL),
        0.5,
        1e-5,
        "Visor aim skill",
    );
    assert_approx(
        visor_2_5.characteristic_float(CHARACTERISTIC_REACTIONTIME),
        2.5,
        1e-5,
        "Visor skill 2.5 reaction time (3.0 -> 2.0)",
    );
    assert_approx(
        visor_4_5.characteristic_float(CHARACTERISTIC_REACTIONTIME),
        1.5,
        1e-5,
        "Visor skill 4.5 reaction time (2.0 -> 1.0)",
    );
    assert_approx(
        visor_2_5.characteristic_float(CHARACTERISTIC_ALERTNESS),
        0.625,
        1e-5,
        "Visor skill 2.5 alertness (0.5 -> 0.75)",
    );
    assert_approx(
        visor_2_5.characteristic_float(CHARACTERISTIC_AIM_ACCURACY_RAILGUN),
        0.525,
        1e-5,
        "Visor skill 2.5 default-inherited railgun accuracy",
    );
    assert_approx(
        visor_4_5.characteristic_float(CHARACTERISTIC_AIM_ACCURACY_RAILGUN),
        0.875,
        1e-5,
        "Visor skill 4.5 default-inherited railgun accuracy",
    );
    assert_approx(
        visor_2_5.characteristic_b_float(CHARACTERISTIC_AGGRESSION, 0.0, 0.8),
        0.8,
        1e-5,
        "Visor bounded aggression clamped to 0.8",
    );
}

#[test]
fn q3a_all_roster_bot_weights_and_characters_parse() {
    let Some(paks) = open_q3_paks() else {
        return;
    };

    let mut pc = Precompiler::new();
    pc.add_include_path("botfiles");
    pc.set_loader({
        let paks = Rc::clone(&paks);
        move |path: &str| {
            let normalized = path.replace('\\', "/");
            if let Ok(Some(bytes)) = paks.read_file(&normalized) {
                return Some(bytes);
            }
            if !normalized.starts_with("botfiles/") {
                let with_base = format!("botfiles/{normalized}");
                if let Ok(Some(bytes)) = paks.read_file(&with_base) {
                    return Some(bytes);
                }
            }
            None
        }
    });

    let bot_files = paks.file_list("botfiles/bots", ".c");
    assert!(
        !bot_files.is_empty(),
        "PakSet should list botfiles/bots/*.c files"
    );

    let mut item_count = 0_usize;
    let mut weap_count = 0_usize;
    let mut char_count = 0_usize;
    let inventory = [0_i32; 256];

    for name in &bot_files {
        let lower = name.to_ascii_lowercase();
        let full_path = if lower.starts_with("botfiles/") {
            name.clone()
        } else {
            format!("botfiles/bots/{name}")
        };
        if lower.ends_with("_i.c") {
            if lower.ends_with("cadaver_i.c") {
                // Cut Q3A bot file omits `#define FS_ARMOR` / `FS_HEALTH` in stock pak4.pk3.
                let err = read_weight_config_with_precompiler(&mut pc, &full_path)
                    .expect_err("cut cadaver_i.c lacks FS_ARMOR define");
                assert!(
                    matches!(err, WeightError::Precomp(_)),
                    "expected Precomp error for cadaver_i.c, got {err:?}"
                );
                continue;
            }
            let cfg = read_weight_config_with_precompiler(&mut pc, &full_path)
                .unwrap_or_else(|err| panic!("failed to parse item weights {full_path}: {err}"));
            assert!(
                !cfg.weights.is_empty(),
                "item weight config {full_path} should be non-empty"
            );
            let _ = cfg.fuzzy_weight(&inventory, 0);
            item_count += 1;
        } else if lower.ends_with("_w.c") {
            let cfg = read_weight_config_with_precompiler(&mut pc, &full_path)
                .unwrap_or_else(|err| panic!("failed to parse weapon weights {full_path}: {err}"));
            assert!(
                !cfg.weights.is_empty(),
                "weapon weight config {full_path} should be non-empty"
            );
            let _ = cfg.fuzzy_weight(&inventory, 0);
            weap_count += 1;
        } else if lower.ends_with("_c.c") {
            let ch = load_character_with_precompiler(&mut pc, &full_path, 2.5)
                .unwrap_or_else(|err| panic!("failed to load character {full_path}: {err}"));
            assert!(
                ch.characteristic_string(CHARACTERISTIC_NAME).is_some(),
                "character {full_path} should have a name"
            );
            assert_approx(ch.skill, 2.5, 1e-6, "loaded character skill");
            char_count += 1;
        }
    }

    assert!(
        item_count >= 40,
        "expected >= 40 item weight configs, parsed {item_count}"
    );
    assert!(
        weap_count >= 40,
        "expected >= 40 weapon weight configs, parsed {weap_count}"
    );
    assert!(
        char_count >= 40,
        "expected >= 40 character profiles, parsed {char_count}"
    );
}
