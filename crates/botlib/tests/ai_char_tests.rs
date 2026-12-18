//! Comprehensive tests for `ai_char` (`code/botlib/be_ai_char.c`), covering
//! synthetic parsing, `#include` and `default_c.c` inheritance, `character`
//! and nested `skill` blocks, linear `Float`/`Integer` interpolation, bounded
//! accessors, error paths, handle lifecycle, and real Q3A `pak0.pk3` assets.

use std::collections::HashMap;
use std::error::Error as _;
use std::path::Path;

use ioq3_botlib::ai_char::{
    BOTFILES_BASE_FOLDER, BotCharAi, BotCharacter, CHARACTERISTIC_AGGRESSION,
    CHARACTERISTIC_AIM_ACCURACY, CHARACTERISTIC_AIM_ACCURACY_BFG10K,
    CHARACTERISTIC_AIM_ACCURACY_GRENADELAUNCHER, CHARACTERISTIC_AIM_ACCURACY_LIGHTNING,
    CHARACTERISTIC_AIM_ACCURACY_MACHINEGUN, CHARACTERISTIC_AIM_ACCURACY_PLASMAGUN,
    CHARACTERISTIC_AIM_ACCURACY_RAILGUN, CHARACTERISTIC_AIM_ACCURACY_ROCKETLAUNCHER,
    CHARACTERISTIC_AIM_ACCURACY_SHOTGUN, CHARACTERISTIC_AIM_SKILL, CHARACTERISTIC_AIM_SKILL_BFG10K,
    CHARACTERISTIC_AIM_SKILL_GRENADELAUNCHER, CHARACTERISTIC_AIM_SKILL_PLASMAGUN,
    CHARACTERISTIC_AIM_SKILL_ROCKETLAUNCHER, CHARACTERISTIC_ALERTNESS, CHARACTERISTIC_ATTACK_SKILL,
    CHARACTERISTIC_CAMPER, CHARACTERISTIC_CHAT_CPM, CHARACTERISTIC_CHAT_DEATH,
    CHARACTERISTIC_CHAT_ENEMYSUICIDE, CHARACTERISTIC_CHAT_ENTEREXITGAME, CHARACTERISTIC_CHAT_FILE,
    CHARACTERISTIC_CHAT_HITNODEATH, CHARACTERISTIC_CHAT_HITNOKILL, CHARACTERISTIC_CHAT_HITTALKING,
    CHARACTERISTIC_CHAT_INSULT, CHARACTERISTIC_CHAT_KILL, CHARACTERISTIC_CHAT_MISC,
    CHARACTERISTIC_CHAT_NAME, CHARACTERISTIC_CHAT_RANDOM, CHARACTERISTIC_CHAT_REPLY,
    CHARACTERISTIC_CHAT_STARTENDLEVEL, CHARACTERISTIC_CROUCHER, CHARACTERISTIC_EASY_FRAGGER,
    CHARACTERISTIC_FIRETHROTTLE, CHARACTERISTIC_GENDER, CHARACTERISTIC_GRAPPLE_USER,
    CHARACTERISTIC_ITEMWEIGHTS, CHARACTERISTIC_JUMPER, CHARACTERISTIC_NAME,
    CHARACTERISTIC_REACTIONTIME, CHARACTERISTIC_SELFPRESERVATION, CHARACTERISTIC_VENGEFULNESS,
    CHARACTERISTIC_VIEW_FACTOR, CHARACTERISTIC_VIEW_MAXCHANGE, CHARACTERISTIC_WALKER,
    CHARACTERISTIC_WEAPONJUMPING, CHARACTERISTIC_WEAPONWEIGHTS, CT_FLOAT, CT_INTEGER, CT_STRING,
    CharError, CharHandle, CharacterCachePolicy, CharacteristicType, CharacteristicValue,
    DEFAULT_CHARACTER, MAX_CHARACTERISTICS, MAX_CLIENTS, SkillQuery, bot_default_characteristics,
    bot_interpolate_characters, bot_load_character_from_file, load_character_from_pakset,
    load_character_from_str, load_character_with_loader,
};
use ioq3_botlib::precomp::Precompiler;
use ioq3_qcommon::pak::PakSet;

const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";
const Q3A_PAK0_PATH: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3/pak0.pk3";

const SYNTHETIC_CHARS_H: &str = r"
#define CHARACTERISTIC_NAME                  0
#define CHARACTERISTIC_GENDER                1
#define CHARACTERISTIC_ATTACK_SKILL          2
#define CHARACTERISTIC_WEAPONWEIGHTS         3
#define CHARACTERISTIC_VIEW_FACTOR           4
#define CHARACTERISTIC_VIEW_MAXCHANGE        5
#define CHARACTERISTIC_REACTIONTIME          6
#define CHARACTERISTIC_AIM_ACCURACY          7
#define CHARACTERISTIC_AIM_SKILL            16
#define CHARACTERISTIC_CHAT_FILE            21
#define CHARACTERISTIC_CHAT_NAME            22
#define CHARACTERISTIC_CHAT_CPM             23
#define CHARACTERISTIC_ITEMWEIGHTS          40
#define CHARACTERISTIC_ALERTNESS            46
#define CHARACTERISTIC_FIRETHROTTLE         47
#define CHARACTERISTIC_WALKER               48
";

const SYNTHETIC_DEFAULT_C: &str = r#"
#include "chars.h"

skill 1
{
    CHARACTERISTIC_NAME           "Player"
    CHARACTERISTIC_GENDER         "it"
    CHARACTERISTIC_ATTACK_SKILL   0.25
    CHARACTERISTIC_WEAPONWEIGHTS  "bots/default_w.c"
    CHARACTERISTIC_VIEW_FACTOR    0.25
    CHARACTERISTIC_VIEW_MAXCHANGE 100
    CHARACTERISTIC_REACTIONTIME   3.0
    CHARACTERISTIC_AIM_ACCURACY   0.30
    CHARACTERISTIC_AIM_SKILL      0.25
    CHARACTERISTIC_CHAT_FILE      "bots/default_t.c"
    CHARACTERISTIC_CHAT_NAME      "player"
    CHARACTERISTIC_CHAT_CPM       300
    CHARACTERISTIC_ITEMWEIGHTS    "bots/default_i.c"
    CHARACTERISTIC_ALERTNESS      0.40
    CHARACTERISTIC_FIRETHROTTLE   0.30
    CHARACTERISTIC_WALKER         0.0
}

skill 4
{
    CHARACTERISTIC_NAME           "Player"
    CHARACTERISTIC_GENDER         "it"
    CHARACTERISTIC_ATTACK_SKILL   0.85
    CHARACTERISTIC_WEAPONWEIGHTS  "bots/default_w.c"
    CHARACTERISTIC_VIEW_FACTOR    0.85
    CHARACTERISTIC_VIEW_MAXCHANGE 260
    CHARACTERISTIC_REACTIONTIME   1.2
    CHARACTERISTIC_AIM_ACCURACY   0.80
    CHARACTERISTIC_AIM_SKILL      0.85
    CHARACTERISTIC_CHAT_FILE      "bots/default_t.c"
    CHARACTERISTIC_CHAT_NAME      "player"
    CHARACTERISTIC_CHAT_CPM       420
    CHARACTERISTIC_ITEMWEIGHTS    "bots/default_i.c"
    CHARACTERISTIC_ALERTNESS      0.90
    CHARACTERISTIC_FIRETHROTTLE   0.90
    CHARACTERISTIC_WALKER         0.0
}

skill 5
{
    CHARACTERISTIC_NAME           "Player"
    CHARACTERISTIC_GENDER         "it"
    CHARACTERISTIC_ATTACK_SKILL   1.0
    CHARACTERISTIC_WEAPONWEIGHTS  "bots/default_w.c"
    CHARACTERISTIC_VIEW_FACTOR    1.0
    CHARACTERISTIC_VIEW_MAXCHANGE 360
    CHARACTERISTIC_REACTIONTIME   0.1
    CHARACTERISTIC_AIM_ACCURACY   1.0
    CHARACTERISTIC_AIM_SKILL      1.0
    CHARACTERISTIC_CHAT_FILE      "bots/default_t.c"
    CHARACTERISTIC_CHAT_NAME      "player"
    CHARACTERISTIC_CHAT_CPM       500
    CHARACTERISTIC_ITEMWEIGHTS    "bots/default_i.c"
    CHARACTERISTIC_ALERTNESS      1.0
    CHARACTERISTIC_FIRETHROTTLE   1.0
    CHARACTERISTIC_WALKER         0.0
}
"#;

const SYNTHETIC_HUNTER_C: &str = r#"
#include "chars.h"

skill 1
{
    CHARACTERISTIC_NAME           "Hunter"
    CHARACTERISTIC_GENDER         "female"
    CHARACTERISTIC_ATTACK_SKILL   0.40
    CHARACTERISTIC_WEAPONWEIGHTS  "bots/hunter_w.c"
    CHARACTERISTIC_VIEW_MAXCHANGE 180
    CHARACTERISTIC_REACTIONTIME   2.0
    CHARACTERISTIC_CHAT_FILE      "bots/hunter_t.c"
    CHARACTERISTIC_CHAT_NAME      "hunter"
    CHARACTERISTIC_CHAT_CPM       400
    CHARACTERISTIC_ITEMWEIGHTS    "bots/hunter_i.c"
}

skill 4
{
    CHARACTERISTIC_NAME           "Hunter"
    CHARACTERISTIC_GENDER         "female"
    CHARACTERISTIC_ATTACK_SKILL   0.80
    CHARACTERISTIC_WEAPONWEIGHTS  "bots/hunter_w.c"
    CHARACTERISTIC_VIEW_MAXCHANGE 240
    CHARACTERISTIC_REACTIONTIME   1.0
    CHARACTERISTIC_AIM_ACCURACY   0.90
    CHARACTERISTIC_CHAT_FILE      "bots/hunter_t.c"
    CHARACTERISTIC_CHAT_NAME      "hunter"
    CHARACTERISTIC_CHAT_CPM       460
    CHARACTERISTIC_ITEMWEIGHTS    "bots/hunter_i.c"
}

skill 5
{
    CHARACTERISTIC_NAME           "Hunter"
    CHARACTERISTIC_GENDER         "female"
    CHARACTERISTIC_ATTACK_SKILL   1.0
    CHARACTERISTIC_WEAPONWEIGHTS  "bots/hunter_w.c"
    CHARACTERISTIC_VIEW_MAXCHANGE 360
    CHARACTERISTIC_REACTIONTIME   0.2
    CHARACTERISTIC_AIM_ACCURACY   1.0
    CHARACTERISTIC_CHAT_FILE      "bots/hunter_t.c"
    CHARACTERISTIC_CHAT_NAME      "hunter"
    CHARACTERISTIC_CHAT_CPM       500
    CHARACTERISTIC_ITEMWEIGHTS    "bots/hunter_i.c"
}
"#;

fn assert_approx(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: expected {expected} +/- {eps}, got {actual}"
    );
}

fn has_c_extension(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("c"))
}

fn synthetic_files() -> HashMap<String, Vec<u8>> {
    let mut map = HashMap::new();
    map.insert(
        "botfiles/chars.h".to_string(),
        SYNTHETIC_CHARS_H.as_bytes().to_vec(),
    );
    map.insert(
        "botfiles/bots/default_c.c".to_string(),
        SYNTHETIC_DEFAULT_C.as_bytes().to_vec(),
    );
    map.insert(
        "botfiles/bots/hunter_c.c".to_string(),
        SYNTHETIC_HUNTER_C.as_bytes().to_vec(),
    );
    map
}

fn open_q3_paks_if_present() -> Option<PakSet> {
    if !Path::new(Q3A_PAK0_PATH).exists() {
        eprintln!("skipping Q3A asset test: {Q3A_PAK0_PATH} not found");
        return None;
    }
    match PakSet::open(Path::new(Q3A_BASEQ3_DIR)) {
        Ok(paks) => Some(paks),
        Err(err) => panic!("failed to open Q3A PakSet at {Q3A_BASEQ3_DIR}: {err}"),
    }
}

fn parse_bots_txt_aifiles(bots_txt: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in bots_txt.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.split_whitespace();
        if let (Some(key), Some(val)) = (parts.next(), parts.next())
            && key.eq_ignore_ascii_case("aifile")
        {
            files.push(val.trim_matches('"').to_string());
        }
    }
    files
}

// =========================================================================
// Constants & Type Metadata Tests
// =========================================================================

#[test]
fn constants_match_botfiles_chars_h_and_spec() {
    assert_eq!(MAX_CHARACTERISTICS, 80, "MAX_CHARACTERISTICS");
    assert_eq!(CT_FLOAT, 1, "CT_FLOAT");
    assert_eq!(CT_INTEGER, 2, "CT_INTEGER");
    assert_eq!(CT_STRING, 3, "CT_STRING");
    assert_eq!(MAX_CLIENTS, 64, "MAX_CLIENTS");
    assert_eq!(DEFAULT_CHARACTER, "bots/default_c.c", "DEFAULT_CHARACTER");
    assert_eq!(BOTFILES_BASE_FOLDER, "botfiles", "BOTFILES_BASE_FOLDER");

    let expected_indices: &[(usize, usize)] = &[
        (CHARACTERISTIC_NAME, 0),
        (CHARACTERISTIC_GENDER, 1),
        (CHARACTERISTIC_ATTACK_SKILL, 2),
        (CHARACTERISTIC_WEAPONWEIGHTS, 3),
        (CHARACTERISTIC_VIEW_FACTOR, 4),
        (CHARACTERISTIC_VIEW_MAXCHANGE, 5),
        (CHARACTERISTIC_REACTIONTIME, 6),
        (CHARACTERISTIC_AIM_ACCURACY, 7),
        (CHARACTERISTIC_AIM_ACCURACY_MACHINEGUN, 8),
        (CHARACTERISTIC_AIM_ACCURACY_SHOTGUN, 9),
        (CHARACTERISTIC_AIM_ACCURACY_ROCKETLAUNCHER, 10),
        (CHARACTERISTIC_AIM_ACCURACY_GRENADELAUNCHER, 11),
        (CHARACTERISTIC_AIM_ACCURACY_LIGHTNING, 12),
        (CHARACTERISTIC_AIM_ACCURACY_PLASMAGUN, 13),
        (CHARACTERISTIC_AIM_ACCURACY_RAILGUN, 14),
        (CHARACTERISTIC_AIM_ACCURACY_BFG10K, 15),
        (CHARACTERISTIC_AIM_SKILL, 16),
        (CHARACTERISTIC_AIM_SKILL_ROCKETLAUNCHER, 17),
        (CHARACTERISTIC_AIM_SKILL_GRENADELAUNCHER, 18),
        (CHARACTERISTIC_AIM_SKILL_PLASMAGUN, 19),
        (CHARACTERISTIC_AIM_SKILL_BFG10K, 20),
        (CHARACTERISTIC_CHAT_FILE, 21),
        (CHARACTERISTIC_CHAT_NAME, 22),
        (CHARACTERISTIC_CHAT_CPM, 23),
        (CHARACTERISTIC_CHAT_INSULT, 24),
        (CHARACTERISTIC_CHAT_MISC, 25),
        (CHARACTERISTIC_CHAT_STARTENDLEVEL, 26),
        (CHARACTERISTIC_CHAT_ENTEREXITGAME, 27),
        (CHARACTERISTIC_CHAT_KILL, 28),
        (CHARACTERISTIC_CHAT_DEATH, 29),
        (CHARACTERISTIC_CHAT_ENEMYSUICIDE, 30),
        (CHARACTERISTIC_CHAT_HITTALKING, 31),
        (CHARACTERISTIC_CHAT_HITNODEATH, 32),
        (CHARACTERISTIC_CHAT_HITNOKILL, 33),
        (CHARACTERISTIC_CHAT_RANDOM, 34),
        (CHARACTERISTIC_CHAT_REPLY, 35),
        (CHARACTERISTIC_CROUCHER, 36),
        (CHARACTERISTIC_JUMPER, 37),
        (CHARACTERISTIC_WEAPONJUMPING, 38),
        (CHARACTERISTIC_GRAPPLE_USER, 39),
        (CHARACTERISTIC_ITEMWEIGHTS, 40),
        (CHARACTERISTIC_AGGRESSION, 41),
        (CHARACTERISTIC_SELFPRESERVATION, 42),
        (CHARACTERISTIC_VENGEFULNESS, 43),
        (CHARACTERISTIC_CAMPER, 44),
        (CHARACTERISTIC_EASY_FRAGGER, 45),
        (CHARACTERISTIC_ALERTNESS, 46),
        (CHARACTERISTIC_FIRETHROTTLE, 47),
        (CHARACTERISTIC_WALKER, 48),
    ];
    for &(actual, expected) in expected_indices {
        assert_eq!(actual, expected, "CHARACTERISTIC_* constant value mismatch");
    }

    assert_eq!(
        CharacteristicType::from_code(0),
        Some(CharacteristicType::Empty),
        "code 0 -> Empty"
    );
    assert_eq!(
        CharacteristicType::from_code(CT_FLOAT),
        Some(CharacteristicType::Float),
        "CT_FLOAT -> Float"
    );
    assert_eq!(
        CharacteristicType::from_code(CT_INTEGER),
        Some(CharacteristicType::Integer),
        "CT_INTEGER -> Integer"
    );
    assert_eq!(
        CharacteristicType::from_code(CT_STRING),
        Some(CharacteristicType::String),
        "CT_STRING -> String"
    );
    assert_eq!(
        CharacteristicType::from_code(99),
        None,
        "unknown code -> None"
    );
}

// =========================================================================
// Synthetic Parsing, Inheritance, and Linear Interpolation Tests
// =========================================================================

#[test]
fn synthetic_inheritance_and_float_interpolation_at_2_5() {
    let files = synthetic_files();
    let mut ai = BotCharAi::new();

    let h1 = ai
        .load_character_with_loader("bots/hunter_c.c", 1.0, |p| files.get(p).cloned())
        .expect("load skill 1");
    let h25 = ai
        .load_character_with_loader("bots/hunter_c.c", 2.5, |p| files.get(p).cloned())
        .expect("load skill 2.5");

    assert_approx(
        ai.characteristic_float(h1, CHARACTERISTIC_AIM_ACCURACY)
            .expect("skill 1 aim accuracy"),
        0.30,
        1e-6,
        "skill 1 AIM_ACCURACY inherited from default_c.c",
    );
    assert_approx(
        ai.characteristic_float(h1, CHARACTERISTIC_ALERTNESS)
            .expect("skill 1 alertness"),
        0.40,
        1e-6,
        "skill 1 ALERTNESS inherited from default_c.c",
    );

    assert_approx(
        ai.characteristic_float(h25, CHARACTERISTIC_ATTACK_SKILL)
            .expect("skill 2.5 attack skill"),
        0.60,
        1e-6,
        "ATTACK_SKILL interpolated midpoint (0.40..0.80)",
    );
    assert_approx(
        ai.characteristic_float(h25, CHARACTERISTIC_REACTIONTIME)
            .expect("skill 2.5 reaction time"),
        1.50,
        1e-6,
        "REACTIONTIME interpolated midpoint (2.0..1.0)",
    );
    assert_approx(
        ai.characteristic_float(h25, CHARACTERISTIC_AIM_ACCURACY)
            .expect("skill 2.5 aim accuracy"),
        0.60,
        1e-6,
        "default-inherited skill 1 (0.30) interpolated with overridden skill 4 (0.90)",
    );
    assert_approx(
        ai.characteristic_float(h25, CHARACTERISTIC_ALERTNESS)
            .expect("skill 2.5 alertness"),
        0.65,
        1e-6,
        "both-default ALERTNESS interpolated (0.40..0.90)",
    );
    assert_eq!(
        ai.characteristic_string(h25, CHARACTERISTIC_NAME)
            .expect("skill 2.5 name"),
        "Hunter",
        "NAME string preserved"
    );
    assert_eq!(
        ai.characteristic_string(h25, CHARACTERISTIC_GENDER)
            .expect("skill 2.5 gender"),
        "female",
        "GENDER string preserved"
    );
    assert_eq!(
        ai.characteristic_string(h25, CHARACTERISTIC_WEAPONWEIGHTS)
            .expect("skill 2.5 weapon weights"),
        "bots/hunter_w.c",
        "WEAPONWEIGHTS string preserved"
    );
}

#[test]
fn synthetic_integer_interpolation_and_skill_4_5() {
    let files = synthetic_files();
    let mut ai = BotCharAi::new();

    let h1 = ai
        .load_character_with_loader("bots/hunter_c.c", 1.0, |p| files.get(p).cloned())
        .expect("load skill 1");
    let h25 = ai
        .load_character_with_loader("bots/hunter_c.c", 2.5, |p| files.get(p).cloned())
        .expect("load skill 2.5");
    let h4 = ai
        .load_character_with_loader("bots/hunter_c.c", 4.0, |p| files.get(p).cloned())
        .expect("load skill 4");
    let h45 = ai
        .load_character_with_loader("bots/hunter_c.c", 4.5, |p| files.get(p).cloned())
        .expect("load skill 4.5");

    assert_eq!(
        ai.characteristic_integer(h1, CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("skill 1 view maxchange"),
        180,
        "skill 1 VIEW_MAXCHANGE"
    );
    assert_eq!(
        ai.characteristic_integer(h4, CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("skill 4 view maxchange"),
        240,
        "skill 4 VIEW_MAXCHANGE"
    );
    assert_eq!(
        ai.characteristic_integer(h25, CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("skill 2.5 view maxchange"),
        210,
        "skill 2.5 VIEW_MAXCHANGE interpolated midpoint (180..240)"
    );
    assert_eq!(
        ai.characteristic_integer(h25, CHARACTERISTIC_CHAT_CPM)
            .expect("skill 2.5 chat cpm"),
        430,
        "skill 2.5 CHAT_CPM interpolated midpoint (400..460)"
    );
    assert_approx(
        ai.characteristic_float(h45, CHARACTERISTIC_ATTACK_SKILL)
            .expect("skill 4.5 attack skill"),
        0.90,
        1e-6,
        "skill 4.5 ATTACK_SKILL (0.80..1.0)",
    );
    assert_eq!(
        ai.characteristic_integer(h45, CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("skill 4.5 view maxchange"),
        300,
        "skill 4.5 VIEW_MAXCHANGE (240..360)"
    );
    assert_approx(
        ai.characteristic_float(h45, CHARACTERISTIC_REACTIONTIME)
            .expect("skill 4.5 reaction time"),
        0.60,
        1e-6,
        "skill 4.5 REACTIONTIME (1.0..0.2)",
    );
}

#[test]
fn include_default_c_override_syntax() {
    let mut files = synthetic_files();
    files.insert(
        "botfiles/bots/included_c.c".to_string(),
        r#"
        #include "chars.h"
        #include "bots/default_c.c"

        skill 1
        {
            CHARACTERISTIC_NAME "IncludedBot"
            CHARACTERISTIC_ATTACK_SKILL 0.50
        }

        skill 4
        {
            CHARACTERISTIC_NAME "IncludedBot"
            CHARACTERISTIC_ATTACK_SKILL 0.90
        }
        "#
        .as_bytes()
        .to_vec(),
    );

    let mut ai = BotCharAi::new();
    let inc_25 = ai
        .load_character_with_loader("bots/included_c.c", 2.5, |p| files.get(p).cloned())
        .expect("load included_c.c");
    assert_eq!(
        ai.characteristic_string(inc_25, CHARACTERISTIC_NAME)
            .expect("included name"),
        "IncludedBot",
        "#include override sets NAME"
    );
    assert_approx(
        ai.characteristic_float(inc_25, CHARACTERISTIC_ATTACK_SKILL)
            .expect("included attack skill"),
        0.70,
        1e-6,
        "#include override interpolates ATTACK_SKILL (0.50..0.90)",
    );
    assert_approx(
        ai.characteristic_float(inc_25, CHARACTERISTIC_ALERTNESS)
            .expect("included alertness"),
        0.65,
        1e-6,
        "non-overridden ALERTNESS inherited from included default_c.c (0.40..0.90)",
    );
}

#[test]
fn character_block_with_nested_skill_syntax() {
    let mut files = synthetic_files();
    files.insert(
        "botfiles/bots/nested_c.c".to_string(),
        r#"
        #include "chars.h"

        character "NestedBot"
        {
            CHARACTERISTIC_NAME "NestedBot"
            CHARACTERISTIC_GENDER "male"
            CHARACTERISTIC_CHAT_CPM 440

            skill 1
            {
                CHARACTERISTIC_ATTACK_SKILL 0.20
                CHARACTERISTIC_VIEW_MAXCHANGE 120
            }

            skill 4
            {
                CHARACTERISTIC_ATTACK_SKILL 0.80
                CHARACTERISTIC_VIEW_MAXCHANGE 300
            }
        }
        "#
        .as_bytes()
        .to_vec(),
    );

    let mut ai = BotCharAi::new();
    let nested_25 = ai
        .load_character_with_loader("bots/nested_c.c", 2.5, |p| files.get(p).cloned())
        .expect("load nested_c.c");
    assert_eq!(
        ai.characteristic_string(nested_25, CHARACTERISTIC_NAME)
            .expect("nested name"),
        "NestedBot",
        "character block base NAME inherited by nested skills"
    );
    assert_eq!(
        ai.characteristic_string(nested_25, CHARACTERISTIC_GENDER)
            .expect("nested gender"),
        "male",
        "character block base GENDER inherited by nested skills"
    );
    assert_eq!(
        ai.characteristic_integer(nested_25, CHARACTERISTIC_CHAT_CPM)
            .expect("nested cpm"),
        440,
        "character block base CHAT_CPM overrides default_c.c"
    );
    assert_approx(
        ai.characteristic_float(nested_25, CHARACTERISTIC_ATTACK_SKILL)
            .expect("nested attack skill"),
        0.50,
        1e-6,
        "nested skill 1..4 ATTACK_SKILL interpolated to 0.50",
    );
    assert_eq!(
        ai.characteristic_integer(nested_25, CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("nested view maxchange"),
        210,
        "nested skill 1..4 VIEW_MAXCHANGE interpolated (120..300 -> 210)"
    );
    assert_approx(
        ai.characteristic_float(nested_25, CHARACTERISTIC_ALERTNESS)
            .expect("nested alertness"),
        0.65,
        1e-6,
        "nested character still inherits missing fields from default_c.c",
    );
}

#[test]
fn lower_skill_inheritance_without_default_file_and_negative_values() {
    let source = r#"
        skill 1
        {
            0 "Standalone"
            1 "it"
            2 0.2
            5 100
            6 -1.5
            23 -50
        }
        skill 4
        {
            2 0.8
            5 220
            6 0.5
            23 50
        }
    "#;
    let ch4 = load_character_from_str("standalone_c.c", 4.0, source).expect("load skill 4");
    assert_eq!(
        ch4.characteristic_string(CHARACTERISTIC_NAME)
            .expect("skill 4 inherits NAME from skill 1"),
        "Standalone",
        "skill 4 inherits NAME from lower skill 1 when default_c.c is absent"
    );
    assert_eq!(
        ch4.characteristic_string(CHARACTERISTIC_GENDER)
            .expect("skill 4 inherits GENDER from skill 1"),
        "it",
        "skill 4 inherits GENDER from lower skill 1"
    );

    let ch25 = load_character_from_str("standalone_c.c", 2.5, source).expect("load skill 2.5");
    assert_approx(
        ch25.characteristic_float(CHARACTERISTIC_REACTIONTIME)
            .expect("interpolated negative float"),
        -0.5,
        1e-6,
        "negative float interpolates (-1.5..0.5 -> -0.5)",
    );
    assert_eq!(
        ch25.characteristic_integer(CHARACTERISTIC_CHAT_CPM)
            .expect("interpolated negative int"),
        0,
        "negative int interpolates (-50..50 -> 0)"
    );
}

#[test]
fn bounded_accessors_and_cross_type_numeric_conversions() {
    let files = synthetic_files();
    let mut ai = BotCharAi::new();
    let handle = ai
        .load_character_with_loader("bots/hunter_c.c", 1.0, |p| files.get(p).cloned())
        .expect("load hunter skill 1");

    assert_approx(
        ai.characteristic_float(handle, CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("int slot as float"),
        180.0,
        1e-6,
        "Integer converts to f32",
    );
    assert_eq!(
        ai.characteristic_integer(handle, CHARACTERISTIC_REACTIONTIME)
            .expect("float slot as int"),
        2,
        "Float 2.0 truncates to 2"
    );
    assert_eq!(
        ai.characteristic_integer(handle, CHARACTERISTIC_ATTACK_SKILL)
            .expect("0.40 truncates to 0"),
        0,
        "Float 0.40 truncates toward zero to 0"
    );

    assert_approx(
        ai.characteristic_bfloat(handle, CHARACTERISTIC_ATTACK_SKILL, 0.5, 1.0)
            .expect("bfloat clamp min"),
        0.5,
        1e-6,
        "bfloat clamps up to min",
    );
    assert_approx(
        ai.characteristic_bfloat(handle, CHARACTERISTIC_ATTACK_SKILL, 0.0, 0.25)
            .expect("bfloat clamp max"),
        0.25,
        1e-6,
        "bfloat clamps down to max",
    );
    assert_approx(
        ai.characteristic_bfloat(handle, CHARACTERISTIC_ATTACK_SKILL, 0.0, 1.0)
            .expect("bfloat in-range"),
        0.40,
        1e-6,
        "bfloat passes in-range value",
    );
    assert_eq!(
        ai.characteristic_bfloat(handle, CHARACTERISTIC_ATTACK_SKILL, 0.8, 0.2),
        Err(CharError::InvalidBounds {
            index: CHARACTERISTIC_ATTACK_SKILL
        }),
        "bfloat rejects min > max"
    );
    assert_eq!(
        ai.characteristic_bfloat(handle, CHARACTERISTIC_ATTACK_SKILL, f32::NAN, 1.0),
        Err(CharError::InvalidBounds {
            index: CHARACTERISTIC_ATTACK_SKILL
        }),
        "bfloat rejects NaN min bound"
    );

    assert_eq!(
        ai.characteristic_binteger(handle, CHARACTERISTIC_VIEW_MAXCHANGE, 200, 360)
            .expect("binteger clamp min"),
        200,
        "binteger clamps up to min"
    );
    assert_eq!(
        ai.characteristic_binteger(handle, CHARACTERISTIC_VIEW_MAXCHANGE, 10, 120)
            .expect("binteger clamp max"),
        120,
        "binteger clamps down to max"
    );
    assert_eq!(
        ai.characteristic_binteger(handle, CHARACTERISTIC_VIEW_MAXCHANGE, 100, 200)
            .expect("binteger in-range"),
        180,
        "binteger passes in-range value"
    );
    assert_eq!(
        ai.characteristic_binteger(handle, CHARACTERISTIC_VIEW_MAXCHANGE, 200, 100),
        Err(CharError::InvalidBounds {
            index: CHARACTERISTIC_VIEW_MAXCHANGE
        }),
        "binteger rejects min > max"
    );
}

#[test]
fn type_mismatch_and_index_error_checks() {
    let files = synthetic_files();
    let mut ai = BotCharAi::new();
    let handle = ai
        .load_character_with_loader("bots/hunter_c.c", 1.0, |p| files.get(p).cloned())
        .expect("load hunter skill 1");

    assert_eq!(
        ai.characteristic_float(handle, CHARACTERISTIC_NAME),
        Err(CharError::TypeMismatch {
            index: CHARACTERISTIC_NAME,
            expected: CharacteristicType::Float,
            actual: CharacteristicType::String,
        }),
        "reading String as float yields TypeMismatch"
    );
    assert_eq!(
        ai.characteristic_integer(handle, CHARACTERISTIC_NAME),
        Err(CharError::TypeMismatch {
            index: CHARACTERISTIC_NAME,
            expected: CharacteristicType::Integer,
            actual: CharacteristicType::String,
        }),
        "reading String as integer yields TypeMismatch"
    );
    assert_eq!(
        ai.characteristic_string(handle, CHARACTERISTIC_ATTACK_SKILL),
        Err(CharError::TypeMismatch {
            index: CHARACTERISTIC_ATTACK_SKILL,
            expected: CharacteristicType::String,
            actual: CharacteristicType::Float,
        }),
        "reading Float as string yields TypeMismatch"
    );
    assert_eq!(
        ai.characteristic_string(handle, CHARACTERISTIC_CHAT_CPM),
        Err(CharError::TypeMismatch {
            index: CHARACTERISTIC_CHAT_CPM,
            expected: CharacteristicType::String,
            actual: CharacteristicType::Integer,
        }),
        "reading Integer as string yields TypeMismatch"
    );

    assert_eq!(
        ai.check_characteristic_index(handle, CHARACTERISTIC_NAME),
        Ok(()),
        "initialized index passes check"
    );
    assert_eq!(
        ai.check_characteristic_index(handle, MAX_CHARACTERISTICS),
        Err(CharError::InvalidCharacteristicIndex(MAX_CHARACTERISTICS)),
        "index == MAX_CHARACTERISTICS is out of range"
    );
    assert_eq!(
        ai.check_characteristic_index(handle, MAX_CHARACTERISTICS - 1),
        Err(CharError::UninitializedCharacteristic(
            MAX_CHARACTERISTICS - 1
        )),
        "uninitialized slot 79 reports UninitializedCharacteristic"
    );
}

#[test]
fn handle_lifecycle_caching_and_slot_exhaustion() {
    let files = synthetic_files();
    let mut ai = BotCharAi::new();
    assert_eq!(
        ai.cache_policy(),
        CharacterCachePolicy::ReuseCached,
        "default policy is ReuseCached"
    );

    assert_eq!(
        ai.character(CharHandle(0)),
        Err(CharError::InvalidHandle),
        "handle 0 is invalid"
    );
    assert_eq!(
        ai.character(CharHandle(MAX_CLIENTS + 1)),
        Err(CharError::InvalidHandle),
        "handle > MAX_CLIENTS is invalid"
    );
    assert_eq!(
        ai.free_character(CharHandle(1)),
        Err(CharError::InvalidHandle),
        "freeing unused handle fails"
    );

    let h_lo = ai
        .load_character_with_loader("bots/hunter_c.c", -5.0, |p| files.get(p).cloned())
        .expect("clamp low");
    let h_nan = ai
        .load_character_with_loader("bots/hunter_c.c", f32::NAN, |p| files.get(p).cloned())
        .expect("clamp NaN");
    let h_near_1 = ai
        .load_character_with_loader("bots/hunter_c.c", 1.005, |p| files.get(p).cloned())
        .expect("cache hit within 0.01");
    assert_eq!(h_lo, h_nan, "NaN clamps to 1.0 and reuses cached handle");
    assert_eq!(h_lo, h_near_1, "skill 1.005 hits 1.0 cache within 0.01");
    assert_eq!(ai.active_count(), 1, "only one slot consumed");

    let h_hi = ai
        .load_character_with_loader("bots/hunter_c.c", 99.0, |p| files.get(p).cloned())
        .expect("clamp high");
    assert_approx(
        ai.character(h_hi).expect("skill 5 char").skill,
        5.0,
        1e-6,
        "skill > 5.0 clamped to 5.0",
    );
    assert_eq!(ai.active_count(), 2, "two distinct skill slots allocated");

    let h_mid = ai
        .interpolate_handles(h_lo, h_hi, 3.0)
        .expect("interpolate handles");
    assert_approx(
        ai.characteristic_float(h_mid, CHARACTERISTIC_ATTACK_SKILL)
            .expect("mid attack skill"),
        0.70,
        1e-6,
        "handle interpolation midpoint (0.40..1.0 -> 0.70)",
    );

    ai.free_character(h_lo).expect("free handle");
    assert_eq!(
        ai.free_character(h_lo),
        Err(CharError::InvalidHandle),
        "double free fails with InvalidHandle"
    );
    assert_eq!(
        ai.characteristic_float(h_lo, CHARACTERISTIC_ATTACK_SKILL),
        Err(CharError::InvalidHandle),
        "access after free fails"
    );

    ai.shutdown_characters();
    assert_eq!(ai.active_count(), 0, "shutdown frees all slots");

    ai.set_cache_policy(CharacterCachePolicy::ReloadAlways);
    let mut handles = Vec::with_capacity(MAX_CLIENTS);
    for slot_idx in 1..=MAX_CLIENTS {
        let h = ai
            .load_character_with_loader("bots/hunter_c.c", 1.0, |p| files.get(p).cloned())
            .expect("allocate slot");
        assert_eq!(h, CharHandle(slot_idx), "sequential slot allocation");
        handles.push(h);
    }
    assert_eq!(ai.active_count(), MAX_CLIENTS, "all 64 slots occupied");
    assert_eq!(
        ai.load_character_with_loader("bots/hunter_c.c", 1.0, |p| files.get(p).cloned()),
        Err(CharError::NoFreeSlots),
        "65th allocation returns NoFreeSlots"
    );

    let freed = handles[7];
    ai.free_character(freed).expect("free slot 8");
    let reused = ai
        .load_character_with_loader("bots/hunter_c.c", 1.0, |p| files.get(p).cloned())
        .expect("reuse freed slot");
    assert_eq!(reused, freed, "freed slot 8 is reused");
}

#[test]
fn parse_and_file_error_paths() {
    let files = synthetic_files();

    let err = load_character_with_loader("bots/missing_c.c", 1.0, |p| files.get(p).cloned())
        .expect_err("missing bot file");
    assert!(
        matches!(err, CharError::FileNotFound(_)),
        "expected FileNotFound, got {err:?}"
    );
    assert!(
        !err.to_string().is_empty(),
        "CharError Display is non-empty"
    );
    assert!(
        err.source().is_none(),
        "CharError implements std::error::Error"
    );

    let err = load_character_from_str("bad_inc.c", 1.0, r#"#include "does_not_exist.h""#)
        .expect_err("missing include");
    assert!(
        matches!(err, CharError::FileNotFound(_)),
        "missing #include should return FileNotFound, got {err:?}"
    );

    let err = load_character_from_str("dup.c", 1.0, "skill 1 { 2 0.5 2 0.6 }")
        .expect_err("duplicate characteristic");
    assert!(
        matches!(err, CharError::ParseError(_)),
        "duplicate index returns ParseError, got {err:?}"
    );

    let err = load_character_from_str("oob.c", 1.0, "skill 1 { 80 0.5 }").expect_err("index 80");
    assert!(
        matches!(err, CharError::ParseError(_)),
        "index 80 returns ParseError, got {err:?}"
    );

    let err = load_character_from_str("unknown.c", 1.0, "bogus 1 { }").expect_err("unknown def");
    assert!(
        matches!(err, CharError::ParseError(_)),
        "unknown keyword returns ParseError, got {err:?}"
    );

    let err = load_character_from_str("badval.c", 1.0, "skill 1 { 2 invalid_ident }")
        .expect_err("invalid value");
    assert!(
        matches!(err, CharError::ParseError(_)),
        "invalid value returns ParseError, got {err:?}"
    );

    let err = load_character_from_str("empty.c", 1.0, "/* nothing here */")
        .expect_err("empty file must error");
    assert!(
        matches!(err, CharError::ParseError(_)),
        "empty file returns ParseError, got {err:?}"
    );
}

#[test]
fn direct_helpers_mixed_interpolation_and_flat_character() {
    let mut pc = Precompiler::new();
    pc.set_loader(|p| (p == "direct.c").then(|| b"skill 1 { 0 \"Direct\" 2 0.5 5 180 }".to_vec()));
    let mut ch = bot_load_character_from_file(&mut pc, "direct.c", SkillQuery::Exact(1))
        .expect("direct load skill 1");
    let any = bot_load_character_from_file(&mut pc, "direct.c", SkillQuery::Any)
        .expect("direct load any");
    assert_eq!(ch, any, "Exact(1) and Any load identical single skill");

    let mut def = BotCharacter::new("default.c", 1.0);
    def.characteristics[CHARACTERISTIC_NAME] = CharacteristicValue::String("Default".to_string());
    def.characteristics[CHARACTERISTIC_ALERTNESS] = CharacteristicValue::Float(0.75);
    bot_default_characteristics(&mut ch, &def);
    assert_eq!(
        ch.characteristic_string(CHARACTERISTIC_NAME)
            .expect("kept own name"),
        "Direct",
        "existing slot not overwritten by default"
    );
    assert_approx(
        ch.characteristic_float(CHARACTERISTIC_ALERTNESS)
            .expect("filled alertness"),
        0.75,
        1e-6,
        "empty slot filled from default",
    );

    let same = bot_interpolate_characters(&ch, &ch, 1.0);
    assert_approx(
        same.characteristic_float(CHARACTERISTIC_ATTACK_SKILL)
            .expect("same skill interp"),
        0.5,
        1e-6,
        "equal-skill interpolation does not divide by zero",
    );

    let dumped = ch.dump();
    assert!(
        dumped.contains("direct.c") && dumped.contains("Direct"),
        "dump includes filename and characteristics"
    );

    let mut mixed_a = BotCharacter::new("mixed.c", 1.0);
    mixed_a.characteristics[CHARACTERISTIC_VIEW_MAXCHANGE] = CharacteristicValue::Integer(100);
    mixed_a.characteristics[CHARACTERISTIC_ATTACK_SKILL] = CharacteristicValue::Float(0.2);
    let mut mixed_b = BotCharacter::new("mixed.c", 4.0);
    mixed_b.characteristics[CHARACTERISTIC_VIEW_MAXCHANGE] = CharacteristicValue::Float(220.0);
    mixed_b.characteristics[CHARACTERISTIC_ATTACK_SKILL] = CharacteristicValue::Integer(1);
    let mixed_mid = bot_interpolate_characters(&mixed_a, &mixed_b, 2.5);
    assert_approx(
        mixed_mid
            .characteristic_float(CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("mixed int/float -> float"),
        160.0,
        1e-5,
        "mixed Integer..Float interpolates to Float",
    );
    assert_approx(
        mixed_mid
            .characteristic_float(CHARACTERISTIC_ATTACK_SKILL)
            .expect("mixed float/int -> float"),
        0.6,
        1e-5,
        "mixed Float..Integer interpolates to Float",
    );

    let flat_char = load_character_from_str(
        "flat_c.c",
        2.5,
        r#"character "FlatBot" { 0 "FlatBot" 2 0.75 5 200 }"#,
    )
    .expect("load flat character block");
    assert_eq!(
        flat_char
            .characteristic_string(CHARACTERISTIC_NAME)
            .expect("flat name"),
        "FlatBot",
        "flat character block sets NAME"
    );
    assert_approx(
        flat_char
            .characteristic_float(CHARACTERISTIC_ATTACK_SKILL)
            .expect("flat attack skill"),
        0.75,
        1e-6,
        "flat character block sets ATTACK_SKILL",
    );
}

// =========================================================================
// Real Quake III Arena Asset Tests (`pak0.pk3` / `baseq3`)
// =========================================================================

#[test]
fn q3a_real_featured_bots_across_skills() {
    let Some(paks) = open_q3_paks_if_present() else {
        return;
    };

    let mut ai = BotCharAi::new();
    let featured = [
        ("bots/sarge_c.c", "Sarge"),
        ("bots/visor_c.c", "Visor"),
        ("bots/xaero_c.c", "Xaero"),
        ("bots/anarki_c.c", "Anarki"),
        ("bots/crash_c.c", "Crash"),
    ];
    for &(file, expected_name) in &featured {
        for skill in [1.0_f32, 2.5_f32, 5.0_f32] {
            let handle = ai
                .load_character(file, skill, &paks)
                .unwrap_or_else(|err| panic!("failed to load {file} at skill {skill}: {err}"));
            assert_eq!(
                ai.characteristic_string(handle, CHARACTERISTIC_NAME)
                    .expect("bot name"),
                expected_name,
                "{file} skill {skill} name mismatch"
            );
            assert_approx(
                ai.character(handle).expect("char ref").skill,
                skill,
                1e-6,
                "stored skill matches requested skill",
            );
            ai.free_character(handle).expect("free featured bot handle");
        }
    }

    // Crash skill 1 walks (1.0), skill 5 omits WALKER and inherits 0.0 from default_c.c skill 5.
    let crash_1 = ai
        .load_character("bots/crash_c.c", 1.0, &paks)
        .expect("load Crash skill 1");
    let crash_5 = ai
        .load_character("bots/crash_c.c", 5.0, &paks)
        .expect("load Crash skill 5");
    assert_approx(
        ai.characteristic_float(crash_1, CHARACTERISTIC_WALKER)
            .expect("crash s1 walker"),
        1.0,
        1e-6,
        "Crash skill 1 WALKER = 1.0",
    );
    assert_approx(
        ai.characteristic_float(crash_5, CHARACTERISTIC_WALKER)
            .expect("crash s5 walker"),
        0.0,
        1e-6,
        "Crash skill 5 inherits WALKER = 0.0 from default_c.c skill 5",
    );
}

#[test]
fn q3a_real_sarge_skill_progression_and_referenced_files() {
    let Some(paks) = open_q3_paks_if_present() else {
        return;
    };

    let mut ai = BotCharAi::new();
    let sarge_low = ai
        .load_character("bots/sarge_c.c", 1.0, &paks)
        .expect("load Sarge skill 1");
    let sarge_mid = ai
        .load_character("bots/sarge_c.c", 2.5, &paks)
        .expect("load Sarge skill 2.5");
    let sarge_max = ai
        .load_character("bots/sarge_c.c", 5.0, &paks)
        .expect("load Sarge skill 5");

    let low_accuracy = ai
        .characteristic_float(sarge_low, CHARACTERISTIC_AIM_ACCURACY)
        .expect("sarge low aim accuracy");
    let max_accuracy = ai
        .characteristic_float(sarge_max, CHARACTERISTIC_AIM_ACCURACY)
        .expect("sarge max aim accuracy");
    assert!(
        max_accuracy > low_accuracy,
        "Sarge skill 5 AIM_ACCURACY ({max_accuracy}) must exceed skill 1 ({low_accuracy})"
    );

    let low_attack = ai
        .characteristic_float(sarge_low, CHARACTERISTIC_ATTACK_SKILL)
        .expect("sarge low attack skill");
    let mid_attack = ai
        .characteristic_float(sarge_mid, CHARACTERISTIC_ATTACK_SKILL)
        .expect("sarge mid attack skill");
    let max_attack = ai
        .characteristic_float(sarge_max, CHARACTERISTIC_ATTACK_SKILL)
        .expect("sarge max attack skill");
    assert!(
        max_attack > low_attack,
        "Sarge skill 5 ATTACK_SKILL ({max_attack}) must exceed skill 1 ({low_attack})"
    );
    assert_approx(
        mid_attack,
        0.625,
        1e-5,
        "Sarge skill 2.5 ATTACK_SKILL midpoint (0.5 -> 0.75)",
    );

    let low_reaction = ai
        .characteristic_float(sarge_low, CHARACTERISTIC_REACTIONTIME)
        .expect("sarge low reaction time");
    let mid_reaction = ai
        .characteristic_float(sarge_mid, CHARACTERISTIC_REACTIONTIME)
        .expect("sarge mid reaction time");
    let max_reaction = ai
        .characteristic_float(sarge_max, CHARACTERISTIC_REACTIONTIME)
        .expect("sarge max reaction time");
    assert!(
        max_reaction < low_reaction,
        "Sarge skill 5 REACTIONTIME ({max_reaction}) must be lower than skill 1 ({low_reaction})"
    );
    assert_approx(
        mid_reaction,
        1.5,
        1e-5,
        "Sarge skill 2.5 REACTIONTIME midpoint (2.0 -> 1.0)",
    );

    assert_eq!(
        ai.characteristic_integer(sarge_low, CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("sarge low view maxchange"),
        180,
        "Sarge skill 1 VIEW_MAXCHANGE"
    );
    assert_eq!(
        ai.characteristic_integer(sarge_mid, CHARACTERISTIC_VIEW_MAXCHANGE)
            .expect("sarge mid view maxchange"),
        210,
        "Sarge skill 2.5 VIEW_MAXCHANGE linearly interpolated (180 -> 240)"
    );
    assert_approx(
        ai.characteristic_float(sarge_mid, CHARACTERISTIC_AIM_ACCURACY_RAILGUN)
            .expect("sarge mid railgun accuracy"),
        0.55,
        1e-5,
        "Sarge skill 2.5 default-inherited railgun accuracy (0.3 -> 0.8)",
    );

    for &(idx, label) in &[
        (CHARACTERISTIC_CHAT_FILE, "CHAT_FILE"),
        (CHARACTERISTIC_WEAPONWEIGHTS, "WEAPONWEIGHTS"),
        (CHARACTERISTIC_ITEMWEIGHTS, "ITEMWEIGHTS"),
    ] {
        let rel = ai
            .characteristic_string(sarge_mid, idx)
            .unwrap_or_else(|err| panic!("missing Sarge {label}: {err}"));
        assert!(
            has_c_extension(rel),
            "Sarge {label} should reference a .c file, got {rel}"
        );
        let pak_path = format!("{BOTFILES_BASE_FOLDER}/{rel}");
        assert!(
            paks.contains_file(&pak_path),
            "Sarge {label} ({pak_path}) must exist in Q3A PakSet"
        );
    }
}

#[test]
fn q3a_all_bots_txt_characters_across_skills_1_2_5_and_5() {
    let Some(paks) = open_q3_paks_if_present() else {
        return;
    };

    let bots_txt_bytes = paks
        .read_file("scripts/bots.txt")
        .expect("read scripts/bots.txt")
        .expect("scripts/bots.txt must exist in pak0.pk3");
    let bots_txt = String::from_utf8_lossy(&bots_txt_bytes);
    let aifiles = parse_bots_txt_aifiles(&bots_txt);
    assert!(
        aifiles.len() >= 32,
        "expected >= 32 bots in scripts/bots.txt, found {}",
        aifiles.len()
    );

    let mut ai = BotCharAi::new();
    for aifile in &aifiles {
        for skill in [1.0_f32, 2.5_f32, 5.0_f32] {
            let handle = ai
                .load_character(aifile, skill, &paks)
                .unwrap_or_else(|err| panic!("failed to load {aifile} at skill {skill}: {err}"));

            let name = ai
                .characteristic_string(handle, CHARACTERISTIC_NAME)
                .unwrap_or_else(|err| panic!("{aifile} skill {skill} missing NAME: {err}"));
            assert!(
                !name.is_empty(),
                "{aifile} skill {skill} NAME should be non-empty"
            );

            let gender = ai
                .characteristic_string(handle, CHARACTERISTIC_GENDER)
                .unwrap_or_else(|err| panic!("{aifile} skill {skill} missing GENDER: {err}"));
            assert!(
                matches!(gender, "male" | "female" | "it"),
                "{aifile} skill {skill} unexpected GENDER {gender}"
            );

            for &(idx, label) in &[
                (CHARACTERISTIC_CHAT_FILE, "CHAT_FILE"),
                (CHARACTERISTIC_WEAPONWEIGHTS, "WEAPONWEIGHTS"),
                (CHARACTERISTIC_ITEMWEIGHTS, "ITEMWEIGHTS"),
            ] {
                let rel = ai
                    .characteristic_string(handle, idx)
                    .unwrap_or_else(|err| panic!("{aifile} skill {skill} missing {label}: {err}"));
                assert!(
                    has_c_extension(rel),
                    "{aifile} skill {skill} {label} ({rel}) must end in .c"
                );
                let pak_path = format!("{BOTFILES_BASE_FOLDER}/{rel}");
                assert!(
                    paks.contains_file(&pak_path),
                    "{aifile} skill {skill} {label} ({pak_path}) missing from PakSet"
                );
            }

            let atk = ai
                .characteristic_bfloat(handle, CHARACTERISTIC_ATTACK_SKILL, 0.0, 1.0)
                .expect("bounded attack skill");
            assert!(
                (0.0..=1.0).contains(&atk),
                "{aifile} skill {skill} bounded ATTACK_SKILL {atk} out of [0, 1]"
            );
            let cpm = ai
                .characteristic_binteger(handle, CHARACTERISTIC_CHAT_CPM, 1, 4000)
                .expect("bounded chat cpm");
            assert!(
                (1..=4000).contains(&cpm),
                "{aifile} skill {skill} bounded CHAT_CPM {cpm} out of [1, 4000]"
            );

            ai.free_character(handle).expect("free bot handle");
        }
    }
    assert_eq!(ai.active_count(), 0, "all bot handles freed cleanly");
}

#[test]
fn q3a_all_pak_character_files_and_single_skill_fallback() {
    let Some(paks) = open_q3_paks_if_present() else {
        return;
    };

    let bot_files = paks.file_list("botfiles/bots", ".c");
    let char_files: Vec<String> = bot_files
        .into_iter()
        .filter(|name| name.to_ascii_lowercase().ends_with("_c.c"))
        .collect();
    assert!(
        char_files.len() >= 33,
        "expected >= 33 *_c.c profiles in Q3A baseq3, found {}",
        char_files.len()
    );

    for name in &char_files {
        let rel = if name.to_ascii_lowercase().starts_with("botfiles/") {
            name.clone()
        } else {
            format!("bots/{name}")
        };
        for skill in [1.0_f32, 2.5_f32, 5.0_f32] {
            let ch = load_character_from_pakset(&rel, skill, &paks)
                .unwrap_or_else(|err| panic!("failed to load {rel} at skill {skill}: {err}"));
            let bot_name = ch
                .characteristic_string(CHARACTERISTIC_NAME)
                .unwrap_or_else(|err| panic!("{rel} skill {skill} missing NAME: {err}"));
            assert!(
                !bot_name.is_empty(),
                "{rel} skill {skill} NAME should be non-empty"
            );
            assert_approx(ch.skill, skill, 1e-6, "loaded character skill");
        }
    }
}
