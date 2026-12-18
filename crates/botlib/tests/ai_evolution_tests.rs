//! Unit, integration, and real Quake III Arena asset tests for `ai_evolution`
//! (`WriteWeightConfig`, `BotInterbreedGoalFuzzyLogic`, `BotMutateGoalFuzzyLogic`,
//! `BotSaveGoalFuzzyLogic`, and `GeneticPopulation` built on `be_ai_gen.c`).

use std::path::Path;
use std::rc::Rc;

use ioq3_botlib::ai_evolution::{
    BotGenome, EvolutionConfig, EvolutionError, GenerationStats, GeneticPopulation,
    MAX_EVOLVED_WEIGHT, MAX_POPULATION_SIZE, MIN_POPULATION_SIZE, MutationBounds,
    diff_weight_configs, interbreed_fuzzy_weights, is_valid_weight_config, mutate_weight_config,
    save_weight_config, write_weight_config,
};
use ioq3_botlib::ai_weight::{
    FuzzySeperator, MAX_INVENTORYVALUE, Weight, WeightConfig, WeightError, read_weight_config,
    read_weight_config_from_str,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

// Q3A inventory indices from `botfiles/inv.h`.
const INVENTORY_ARMOR: usize = 1;
const INVENTORY_GAUNTLET: usize = 4;
const INVENTORY_SHOTGUN: usize = 5;
const INVENTORY_ROCKETLAUNCHER: usize = 8;
const INVENTORY_LIGHTNING: usize = 9;
const INVENTORY_RAILGUN: usize = 10;
const INVENTORY_SHELLS: usize = 15;
const INVENTORY_LIGHTNINGAMMO: usize = 20;
const INVENTORY_ROCKETS: usize = 21;
const INVENTORY_SLUGS: usize = 22;
const INVENTORY_HEALTH: usize = 24;
const INVENTORY_QUAD: usize = 27;
const ENEMY_HORIZONTAL_DIST: usize = 200;

fn pak_loader(archive: &Rc<PakSet>) -> impl FnMut(&str) -> Option<Vec<u8>> + 'static {
    let archive = Rc::clone(archive);
    move |path: &str| archive.read_file(path).ok().flatten()
}

fn open_q3a_paks() -> Option<Rc<PakSet>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    let pak0_file = basedir.join("pak0.pk3");
    if !pak0_file.exists() {
        eprintln!("skipping Q3A asset test: {} not found", pak0_file.display());
        return None;
    }
    match PakSet::open(basedir) {
        Ok(archive) => Some(Rc::new(archive)),
        Err(err) => panic!("failed to open local Q3A baseq3 PakSet: {err}"),
    }
}

fn assert_approx(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: expected {expected} +/- {eps}, got {actual}"
    );
}

fn parse_test_weights(filename: &str, src: &str) -> WeightConfig {
    match read_weight_config_from_str(filename, src) {
        Ok(cfg) => cfg,
        Err(err) => panic!("failed to parse weight config {filename}: {err}"),
    }
}

fn synthetic_multi_level_script() -> &'static str {
    r#"
    weight "flat_fixed"
    {
        return 42.5;
    }
    weight "flat_balance"
    {
        return balance(400, 370, 430);
    }
    weight "armor_ramp"
    {
        switch(1)
        {
            case 10: return balance(40, 10, 70);
            case 50: return balance(25, 5, 55);
            case 100: return balance(10, 0, 30);
            default: return 0;
        }
    }
    weight "deep_nested_weapon"
    {
        switch(8)
        {
            case 1:
            {
                switch(21)
                {
                    case 5: return balance(120, 90, 150);
                    case 20: return balance(95.5, 65.5, 125.5);
                    default: return balance(70, 40, 100);
                }
            }
            default:
            {
                switch(21)
                {
                    case 1: return 0;
                    case 10:
                    {
                        switch(24)
                        {
                            case 30: return balance(180, 140, 220);
                            case 80: return balance(110, 80, 140);
                            default: return 60;
                        }
                    }
                    default: return balance(90, 60, 120);
                }
            }
        }
    }
    weight "zero_index_switch"
    {
        switch(0)
        {
            case 5: return 15;
            default: return 30;
        }
    }
    "#
}

fn build_synthetic_inventory_states() -> Vec<Vec<i32>> {
    let entries: &[(i32, i32, i32, i32, i32)] = &[
        (0, 0, 0, 0, 0),
        (2, 5, 0, 2, 0),
        (5, 10, 0, 12, 0),
        (99, 30, 0, 50, 0),
        (0, 50, 1, 0, 0),
        (0, 75, 1, 1, 10),
        (0, 100, 1, 5, 55),
        (0, 150, 1, 9, 100),
        (0, 200, 1, 10, 20),
        (0, 25, 1, 25, 50),
        (1, 99, 2, 7, 79),
        (0, 1, 0, 19, 1),
        (0, 1000, 5, 500, 200),
    ];

    let mut states = Vec::with_capacity(entries.len() + 1);
    states.push(Vec::new());
    for &(slot0, armor, rl, rockets, health) in entries {
        let mut inv = vec![0_i32; 32];
        inv[0] = slot0;
        inv[INVENTORY_ARMOR] = armor;
        inv[INVENTORY_ROCKETLAUNCHER] = rl;
        inv[INVENTORY_ROCKETS] = rockets;
        inv[INVENTORY_HEALTH] = health;
        states.push(inv);
    }
    states
}

fn make_optimizable_genome(
    id: usize,
    name: &str,
    w_health: f32,
    w_rail: f32,
    w_quad: f32,
) -> BotGenome {
    let src = format!(
        r#"
        weight "item_health"
        {{
            switch(24)
            {{
                case 50: return balance({w_health}, 0, 200);
                default: return 10;
            }}
        }}
        weight "weapon_railgun"
        {{
            switch(10)
            {{
                case 1: return balance({w_rail}, 0, 300);
                default:
                {{
                    switch(22)
                    {{
                        case 10: return balance({w_rail}, 0, 300);
                        default: return 25;
                    }}
                }}
            }}
        }}
        weight "item_quad"
        {{
            return balance({w_quad}, 0, 500);
        }}
        "#
    );
    let weights = parse_test_weights(&format!("{name}.c"), &src);
    BotGenome {
        id,
        name: name.to_string(),
        weights,
        fitness: 0.0,
    }
}

fn evaluate_synthetic_objective(weights: &WeightConfig) -> f32 {
    let mut low_hp = vec![0_i32; 64];
    low_hp[INVENTORY_HEALTH] = 25;
    let mut need_rail = vec![0_i32; 64];
    need_rail[INVENTORY_RAILGUN] = 0;
    let mut has_rail_low_ammo = vec![0_i32; 64];
    has_rail_low_ammo[INVENTORY_RAILGUN] = 1;
    has_rail_low_ammo[INVENTORY_SLUGS] = 4;

    let h = weights.fuzzy_weight(&low_hp, 0);
    let r1 = weights.fuzzy_weight(&need_rail, 1);
    let r2 = weights.fuzzy_weight(&has_rail_low_ammo, 1);
    let q = weights.fuzzy_weight(&low_hp, 2);

    // Target profile: health=160, rail_acquire=240, rail_ammo=190, quad=420.
    let err = (h - 160.0).abs() + (r1 - 240.0).abs() + (r2 - 190.0).abs() + (q - 420.0).abs();
    1000.0 - err
}

fn build_synthetic_population(seed: u64) -> GeneticPopulation {
    let initial = vec![
        make_optimizable_genome(0, "bot_0", 20.0, 30.0, 50.0),
        make_optimizable_genome(1, "bot_1", 40.0, 60.0, 100.0),
        make_optimizable_genome(2, "bot_2", 60.0, 90.0, 150.0),
        make_optimizable_genome(3, "bot_3", 80.0, 110.0, 200.0),
        make_optimizable_genome(4, "bot_4", 35.0, 50.0, 120.0),
        make_optimizable_genome(5, "bot_5", 70.0, 85.0, 180.0),
        make_optimizable_genome(6, "bot_6", 15.0, 40.0, 90.0),
        make_optimizable_genome(7, "bot_7", 90.0, 120.0, 220.0),
        make_optimizable_genome(8, "bot_8", 55.0, 75.0, 140.0),
        make_optimizable_genome(9, "bot_9", 65.0, 105.0, 175.0),
    ];
    GeneticPopulation::new(
        initial,
        EvolutionConfig {
            mutation_range: 0.6,
            elitism_count: 2,
            seed,
        },
    )
}

fn run_synthetic_evolution(
    seed: u64,
    generations: u32,
) -> (GeneticPopulation, Vec<GenerationStats>) {
    let mut pop = build_synthetic_population(seed);
    let mut history = Vec::with_capacity(usize::try_from(generations).unwrap_or(0));

    for gen_idx in 0..generations {
        for idx in 0..pop.len() {
            let score = evaluate_synthetic_objective(&pop.genomes()[idx].weights);
            pop.set_fitness(idx, score);
        }
        let Some(expected_top) = pop.best_genome().cloned() else {
            panic!("non-empty population must have a best genome");
        };

        let stats = match pop.evolve_generation() {
            Ok(stats) => stats,
            Err(err) => panic!("evolution generation {gen_idx} failed: {err}"),
        };

        assert_eq!(
            stats.generation,
            gen_idx + 1,
            "generation counter must increment by 1"
        );
        assert_eq!(
            stats.parent_indices.len(),
            pop.len() - pop.config().elitism_count,
            "parent_indices should contain one pair per non-elite offspring"
        );
        for &(p1, p2) in &stats.parent_indices {
            assert_ne!(p1, p2, "selected parents must be distinct");
            assert!(
                p1 < pop.len() && p2 < pop.len(),
                "parent indices must stay within population bounds"
            );
        }

        // Elitism invariant: top genome is preserved verbatim at index 0.
        let preserved = &pop.genomes()[0];
        assert_eq!(
            preserved.id, expected_top.id,
            "gen {}: elite genome id must be preserved",
            stats.generation
        );
        assert_eq!(
            preserved.weights, expected_top.weights,
            "gen {}: elite genome weights must be unchanged",
            stats.generation
        );

        for genome in pop.genomes() {
            assert!(
                is_valid_weight_config(&genome.weights),
                "gen {}, genome {} has invalid/NaN/out-of-bounds weights",
                stats.generation,
                genome.name
            );
        }

        history.push(stats);
    }

    (pop, history)
}

fn build_q3a_inventory_states() -> Vec<Vec<i32>> {
    vec![
        vec![0_i32; 256],
        {
            let mut inv = vec![0_i32; 256];
            inv[INVENTORY_ARMOR] = 5;
            inv[INVENTORY_HEALTH] = 25;
            inv[INVENTORY_GAUNTLET] = 1;
            inv[INVENTORY_SHOTGUN] = 1;
            inv[INVENTORY_SHELLS] = 10;
            inv
        },
        {
            let mut inv = vec![0_i32; 256];
            inv[INVENTORY_ARMOR] = 55;
            inv[INVENTORY_HEALTH] = 75;
            inv[INVENTORY_ROCKETLAUNCHER] = 1;
            inv[INVENTORY_ROCKETS] = 12;
            inv[INVENTORY_RAILGUN] = 1;
            inv[INVENTORY_SLUGS] = 8;
            inv
        },
        {
            let mut inv = vec![0_i32; 256];
            inv[INVENTORY_ARMOR] = 150;
            inv[INVENTORY_HEALTH] = 120;
            inv[INVENTORY_LIGHTNING] = 1;
            inv[INVENTORY_LIGHTNINGAMMO] = 80;
            inv[ENEMY_HORIZONTAL_DIST] = 400;
            inv
        },
        {
            let mut inv = vec![0_i32; 256];
            inv[INVENTORY_LIGHTNING] = 1;
            inv[INVENTORY_LIGHTNINGAMMO] = 80;
            inv[ENEMY_HORIZONTAL_DIST] = 900;
            inv[INVENTORY_QUAD] = 1;
            inv
        },
    ]
}

// =========================================================================
// 1. Fuzzy Weight Serializer & Diff Tests
// =========================================================================

#[test]
fn write_weight_config_round_trip_multi_level_trees_across_inventory_states() {
    let original = read_weight_config_from_str("synthetic.c", synthetic_multi_level_script())
        .expect("parse synthetic multi-level config");
    let serialized = write_weight_config(&original);

    assert!(
        serialized.contains("weight \"deep_nested_weapon\""),
        "serialized output should contain weight declarations"
    );
    assert!(
        serialized.contains("switch(8)"),
        "serialized output should contain outer switch"
    );
    assert!(
        serialized.contains("return balance(400,370,430);"),
        "serialized output should format integer balance triples without trailing decimals"
    );
    assert!(
        serialized.contains("} //end weight\n"),
        "serialized output should mirror C weight block closing comments"
    );

    let reparsed = read_weight_config_from_str("synthetic_roundtrip.c", &serialized)
        .expect("re-parse serialized synthetic config");
    assert_eq!(
        reparsed.weights.len(),
        original.weights.len(),
        "round-tripped config must preserve weight count"
    );

    let inventory_states = build_synthetic_inventory_states();
    assert!(
        inventory_states.len() >= 10,
        "must verify round-trip over at least 10 inventory states"
    );

    for (state_idx, inv) in inventory_states.iter().enumerate() {
        let diffs = diff_weight_configs(&original, &reparsed, inv);
        assert_eq!(
            diffs.len(),
            original.weights.len(),
            "state {state_idx}: diff entry count should match weight count"
        );
        for entry in &diffs {
            assert!(
                entry.is_exact_match(),
                "state {state_idx}, weight {}: expected exact match, got {entry:?}",
                entry.name
            );
            assert_eq!(
                entry.abs_diff.to_bits(),
                0.0_f32.to_bits(),
                "state {state_idx}, weight {}: expected 0.0 abs_diff, got {}",
                entry.name,
                entry.abs_diff
            );
        }
    }
}

#[test]
fn write_weight_config_handles_escaped_names_hand_built_nodes_and_save_file() {
    let child = FuzzySeperator::leaf(2, MAX_INVENTORYVALUE, 77.5);
    let mut root_no_default = FuzzySeperator::leaf(1, 10, 12.25);
    root_no_default.child = Some(Box::new(child));

    let tiny = FuzzySeperator::balanced(0, MAX_INVENTORYVALUE, 0.000_125, 0.0, 100_000.0);

    let cfg = WeightConfig {
        filename: "edge_cases.c".to_string(),
        weights: vec![
            Weight {
                name: "quoted \"item\" \\ path".to_string(),
                root: root_no_default,
            },
            Weight {
                name: "tiny_and_large".to_string(),
                root: tiny,
            },
        ],
    };

    let serialized = write_weight_config(&cfg);
    assert!(
        !serialized.contains("1e"),
        "serialized floats must not emit scientific notation: {serialized}"
    );
    let reparsed = read_weight_config_from_str("edge_roundtrip.c", &serialized)
        .expect("re-parse escaped and hand-built weight config");

    for inv in [&[0, 5, 0][..], &[0, 10, 0][..], &[0, 50, 0][..]] {
        let diffs = diff_weight_configs(&cfg, &reparsed, inv);
        assert_eq!(diffs.len(), 2, "both edge-case weights present");
        for entry in &diffs {
            assert!(
                entry.abs_diff <= 1e-6,
                "edge-case weight {} drifted by {}",
                entry.name,
                entry.abs_diff
            );
        }
    }

    let tmp_path =
        std::env::temp_dir().join(format!("ioq3_ai_evolution_test_{}.c", std::process::id()));
    save_weight_config(&tmp_path, &cfg).expect("save_weight_config should succeed");
    let disk_contents = std::fs::read_to_string(&tmp_path).expect("read saved weight file");
    let _ = std::fs::remove_file(&tmp_path);
    assert_eq!(
        disk_contents, serialized,
        "saved file contents must match write_weight_config output"
    );
}

#[test]
fn diff_weight_configs_tracks_signed_deltas_asymmetric_and_duplicate_names() {
    let cfg_a = read_weight_config_from_str(
        "a.c",
        r#"
        weight "shared_same" { return 50; }
        weight "shared_changed" { return balance(100, 50, 150); }
        weight "dup_entry" { return 10; }
        weight "dup_entry" { return 25; }
        weight "only_in_a" { return 30; }
        "#,
    )
    .expect("parse cfg_a");

    let cfg_b = read_weight_config_from_str(
        "b.c",
        r#"
        weight "shared_same" { return 50; }
        weight "shared_changed" { return balance(135, 50, 150); }
        weight "dup_entry" { return 10; }
        weight "dup_entry" { return 40; }
        weight "only_in_b" { return 75; }
        "#,
    )
    .expect("parse cfg_b");

    let diffs = diff_weight_configs(&cfg_a, &cfg_b, &[]);
    assert_eq!(diffs.len(), 6, "expected 6 occurrence-aligned diff entries");

    assert!(diffs[0].is_exact_match(), "shared_same must be exact match");
    assert_approx(diffs[1].delta, 35.0, 1e-6, "shared_changed signed delta");
    assert!(
        diffs[2].is_exact_match(),
        "first dup_entry occurrence (10 vs 10) must match"
    );
    assert_approx(
        diffs[3].delta,
        15.0,
        1e-6,
        "second dup_entry occurrence (25 vs 40) must align 1-to-1",
    );
    assert_eq!(diffs[4].weight_b, None, "only_in_a missing in b");
    assert_approx(diffs[4].delta, -30.0, 1e-6, "only_in_a signed delta");
    assert_eq!(diffs[5].weight_a, None, "only_in_b missing in a");
    assert_approx(diffs[5].delta, 75.0, 1e-6, "only_in_b signed delta");
}

// =========================================================================
// 2. GeneticPopulation Multi-Generation Evolution & Invariant Tests
// =========================================================================

#[test]
fn genetic_population_elitism_determinism_improvement_and_bounds() {
    let (pop_a, history_a) = run_synthetic_evolution(0xDEAD_BEEF_CAFE_0042, 35);
    let (pop_b, history_b) = run_synthetic_evolution(0xDEAD_BEEF_CAFE_0042, 35);
    let (pop_diff_high_bits, _) =
        run_synthetic_evolution(0xDEAD_BEEF_CAFE_0042 ^ (1_u64 << 40), 10);

    // Deterministic reproducibility with identical 64-bit seed.
    assert_eq!(
        history_a, history_b,
        "identical seeds must yield identical GenerationStats across all generations"
    );
    assert_eq!(
        pop_a.genomes(),
        pop_b.genomes(),
        "identical seeds must yield identical evolved genomes"
    );
    assert_eq!(
        pop_a.export_best_weight_script(),
        pop_b.export_best_weight_script(),
        "identical seeds must export identical best weight script"
    );
    assert_ne!(
        pop_a.genomes()[2].weights,
        pop_diff_high_bits.genomes()[2].weights,
        "changing upper 32 bits of 64-bit seed must alter evolution trajectory"
    );

    // Monotonic best-fitness under elitism & significant fitness improvement.
    for pair in history_a.windows(2) {
        assert!(
            pair[1].best_fitness >= pair[0].best_fitness - 1e-4,
            "elitism must keep best_fitness non-decreasing: gen {} ({}) -> gen {} ({})",
            pair[0].generation,
            pair[0].best_fitness,
            pair[1].generation,
            pair[1].best_fitness
        );
    }

    let first = &history_a[0];
    let last = &history_a[history_a.len() - 1];
    assert!(
        last.best_fitness > first.best_fitness + 150.0,
        "best fitness should improve substantially: gen 1 = {}, gen {} = {}",
        first.best_fitness,
        last.generation,
        last.best_fitness
    );
    assert!(
        last.mean_fitness > first.mean_fitness + 100.0,
        "mean fitness should improve substantially: gen 1 = {}, gen {} = {}",
        first.mean_fitness,
        last.generation,
        last.mean_fitness
    );

    // Exported best weight script must parse cleanly and remain valid.
    let best_script = pop_a
        .export_best_weight_script()
        .expect("population has best script");
    let reparsed = read_weight_config_from_str("best_evolved.c", &best_script)
        .expect("exported best weight script must parse cleanly");
    assert!(
        is_valid_weight_config(&reparsed),
        "reparsed exported best weight config must be valid"
    );
}

#[test]
fn mutation_bounds_zero_range_and_long_horizon_stability() {
    let base_src = r#"
        weight "item_quad"
        {
            return balance(50, 20, 80);
        }
        weight "fixed_leaf"
        {
            return 12;
        }
    "#;
    let base = read_weight_config_from_str("base.c", base_src).expect("parse base");

    let mut no_mut = base.clone();
    let mut prng = 12345_i32;
    mutate_weight_config(&mut no_mut, 0.0, MutationBounds::ExpandClamped, &mut prng)
        .expect("zero range mutation succeeds");
    assert_eq!(no_mut, base, "zero mutation_range must not alter weights");

    let mut preserved = base;
    for _ in 0..100 {
        mutate_weight_config(
            &mut preserved,
            2.0,
            MutationBounds::PreserveBalanceBounds,
            &mut prng,
        )
        .expect("bounded mutation succeeds");
        let root = &preserved.weights[0].root;
        assert_approx(root.min_weight, 20.0, 1e-6, "min_weight preserved");
        assert_approx(root.max_weight, 80.0, 1e-6, "max_weight preserved");
        assert!(
            (20.0..=80.0).contains(&root.weight),
            "weight {} escaped [20, 80]",
            root.weight
        );
        assert_approx(
            preserved.weights[1].root.weight,
            12.0,
            1e-6,
            "fixed leaf must never mutate",
        );
    }

    // Stress test 60 generations of flat negative fitness + high mutation_range: zero NaN/OOB.
    let initial: Vec<BotGenome> = (0..6)
        .map(|i| make_optimizable_genome(i, &format!("flat_{i}"), 50.0, 80.0, 120.0))
        .collect();
    let mut pop = GeneticPopulation::new(
        initial,
        EvolutionConfig {
            mutation_range: 1.5,
            elitism_count: 1,
            seed: 987_654_321,
        },
    );
    for _ in 0..60 {
        for idx in 0..pop.len() {
            pop.set_fitness(idx, -42.0);
        }
        let stats = pop
            .evolve_generation()
            .expect("flat negative fitness generation should succeed");
        assert_approx(stats.best_fitness, -42.0, 1e-5, "flat best fitness");
        assert_approx(stats.mean_fitness, -42.0, 1e-5, "flat mean fitness");
        assert_approx(stats.worst_fitness, -42.0, 1e-5, "flat worst fitness");
        for genome in pop.genomes() {
            assert!(
                is_valid_weight_config(&genome.weights),
                "genome {} remained valid under 60-gen stress test",
                genome.name
            );
            assert!(
                genome.weights.weights[2].root.max_weight <= MAX_EVOLVED_WEIGHT,
                "evolved max_weight stayed <= MAX_EVOLVED_WEIGHT"
            );
        }
    }
}

#[test]
fn genetic_population_size_and_config_errors() {
    let mut empty = GeneticPopulation::new(Vec::new(), EvolutionConfig::default());
    assert!(empty.is_empty(), "empty population reports is_empty");
    assert_eq!(
        empty.best_genome(),
        None,
        "empty population has no best genome"
    );
    assert_eq!(
        empty.export_best_weight_script(),
        None,
        "empty population exports None"
    );
    let err = empty
        .evolve_generation()
        .expect_err("empty population must fail to evolve");
    assert!(
        matches!(
            err,
            EvolutionError::InsufficientPopulation {
                count: 0,
                minimum: MIN_POPULATION_SIZE
            }
        ),
        "expected InsufficientPopulation, got {err:?}"
    );

    let two = vec![
        make_optimizable_genome(0, "a", 10.0, 20.0, 30.0),
        make_optimizable_genome(1, "b", 40.0, 50.0, 60.0),
    ];
    let mut small = GeneticPopulation::new(two, EvolutionConfig::default());
    let err = small
        .evolve_generation()
        .expect_err("population of 2 must fail");
    assert!(
        matches!(err, EvolutionError::InsufficientPopulation { count: 2, .. }),
        "expected InsufficientPopulation(2), got {err:?}"
    );

    let too_many: Vec<BotGenome> = (0..=MAX_POPULATION_SIZE)
        .map(|i| make_optimizable_genome(i, &format!("b{i}"), 10.0, 20.0, 30.0))
        .collect();
    let mut oversized = GeneticPopulation::new(too_many, EvolutionConfig::default());
    let err = oversized
        .evolve_generation()
        .expect_err("population > 256 must fail");
    assert!(
        matches!(
            err,
            EvolutionError::PopulationTooLarge {
                count: 257,
                maximum: MAX_POPULATION_SIZE
            }
        ),
        "expected PopulationTooLarge, got {err:?}"
    );

    let three = vec![
        make_optimizable_genome(0, "a", 10.0, 20.0, 30.0),
        make_optimizable_genome(1, "b", 40.0, 50.0, 60.0),
        make_optimizable_genome(2, "c", 70.0, 80.0, 90.0),
    ];
    let mut neg_mut = GeneticPopulation::new(
        three,
        EvolutionConfig {
            mutation_range: -0.5,
            elitism_count: 1,
            seed: 7,
        },
    );
    let err = neg_mut
        .evolve_generation()
        .expect_err("negative mutation range must fail");
    assert!(
        matches!(err, EvolutionError::InvalidMutationRange { .. }),
        "expected InvalidMutationRange, got {err:?}"
    );
}

#[test]
fn genetic_population_fitness_mismatch_and_full_elitism_edges() {
    let three = vec![
        make_optimizable_genome(0, "a", 10.0, 20.0, 30.0),
        make_optimizable_genome(1, "b", 40.0, 50.0, 60.0),
        make_optimizable_genome(2, "c", 70.0, 80.0, 90.0),
    ];

    let mut pop = GeneticPopulation::new(three.clone(), EvolutionConfig::default());
    let idx_err = pop
        .try_set_fitness(99, 1.0)
        .expect_err("out-of-bounds try_set_fitness must fail");
    assert!(
        matches!(
            idx_err,
            EvolutionError::GenomeIndexOutOfBounds { index: 99, len: 3 }
        ),
        "expected GenomeIndexOutOfBounds, got {idx_err:?}"
    );
    let nan_err = pop
        .try_set_fitness(1, f32::NAN)
        .expect_err("NaN try_set_fitness must fail");
    assert!(
        matches!(nan_err, EvolutionError::NonFiniteFitness { index: 1, .. }),
        "expected NonFiniteFitness, got {nan_err:?}"
    );
    pop.set_fitness(1, f32::INFINITY);
    let inf_err = pop
        .evolve_generation()
        .expect_err("infinite fitness must fail evolve_generation");
    assert!(
        matches!(inf_err, EvolutionError::NonFiniteFitness { index: 1, .. }),
        "expected NonFiniteFitness on evolve, got {inf_err:?}"
    );
    assert_eq!(
        pop.generation(),
        0,
        "failed evolve_generation must not increment generation"
    );

    // Incompatible weight tree shapes fail cleanly and roll back atomically.
    let mismatched_cfg =
        read_weight_config_from_str("other.c", "weight \"only_one\" { return 5; }")
            .expect("parse mismatched config");
    let mut mixed = three.clone();
    mixed[2].weights = mismatched_cfg;
    let mut mixed_pop = GeneticPopulation::new(
        mixed,
        EvolutionConfig {
            mutation_range: 0.5,
            elitism_count: 0,
            seed: 123,
        },
    );
    mixed_pop.set_fitness(0, 10.0);
    mixed_pop.set_fitness(1, 20.0);
    mixed_pop.set_fitness(2, 100.0);
    let mismatch_err = mixed_pop
        .evolve_generation()
        .expect_err("mismatched weight configs must error");
    assert!(
        matches!(
            mismatch_err,
            EvolutionError::Weight(WeightError::InterbreedMismatch { .. })
        ),
        "expected InterbreedMismatch, got {mismatch_err:?}"
    );
    assert_eq!(
        mixed_pop.generation(),
        0,
        "failed interbreeding must leave population unmodified"
    );

    // Full elitism (`elitism_count >= len`) preserves all genomes with zero offspring.
    let mut all_elite = GeneticPopulation::new(
        three,
        EvolutionConfig {
            mutation_range: 1.0,
            elitism_count: 10,
            seed: 55,
        },
    );
    all_elite.set_fitness(0, 5.0);
    all_elite.set_fitness(1, 25.0);
    all_elite.set_fitness(2, 15.0);
    let stats = all_elite
        .evolve_generation()
        .expect("all-elite generation succeeds");
    assert!(
        stats.parent_indices.is_empty(),
        "all-elite generation should breed zero offspring"
    );
    assert_eq!(
        all_elite.genomes()[0].id,
        1,
        "highest fitness genome ordered first"
    );
}

// =========================================================================
// 3. Real Quake III Arena Asset Tests (`/mnt/TOSHIBA2TB/Games/q3a/baseq3/pak0.pk3`)
// =========================================================================

#[test]
fn q3a_real_sarge_and_xaero_weight_config_zero_diff_round_trip() {
    let Some(archive) = open_q3a_paks() else {
        return;
    };

    let sarge_items = read_weight_config("bots/sarge_i.c", pak_loader(&archive))
        .expect("load real bots/sarge_i.c from pak0.pk3");
    let xaero_weapons = read_weight_config("bots/xaero_w.c", pak_loader(&archive))
        .expect("load real bots/xaero_w.c from pak0.pk3");

    assert!(
        sarge_items.weights.len() >= 30,
        "sarge_i.c should have full item weight table, got {}",
        sarge_items.weights.len()
    );
    assert!(
        xaero_weapons.weights.len() >= 9,
        "xaero_w.c should have full weapon weight table, got {}",
        xaero_weapons.weights.len()
    );

    let sarge_script = write_weight_config(&sarge_items);
    let sarge_reparsed = read_weight_config_from_str("sarge_i_rt.c", &sarge_script)
        .expect("re-parse serialized bots/sarge_i.c");

    let xaero_w_script = write_weight_config(&xaero_weapons);
    let xaero_w_reparsed = read_weight_config_from_str("xaero_w_rt.c", &xaero_w_script)
        .expect("re-parse serialized bots/xaero_w.c");

    let inventories = build_q3a_inventory_states();
    for (inv_idx, inv) in inventories.iter().enumerate() {
        let sarge_diffs = diff_weight_configs(&sarge_items, &sarge_reparsed, inv);
        assert_eq!(
            sarge_diffs.len(),
            sarge_items.weights.len(),
            "sarge_i.c diff covers all weights"
        );
        for entry in &sarge_diffs {
            assert_eq!(
                entry.abs_diff.to_bits(),
                0.0_f32.to_bits(),
                "inv {inv_idx}: bots/sarge_i.c weight {} had non-zero round-trip diff {}",
                entry.name,
                entry.abs_diff
            );
        }

        let xaero_diffs = diff_weight_configs(&xaero_weapons, &xaero_w_reparsed, inv);
        assert_eq!(
            xaero_diffs.len(),
            xaero_weapons.weights.len(),
            "xaero_w.c diff covers all weights"
        );
        for entry in &xaero_diffs {
            assert_eq!(
                entry.abs_diff.to_bits(),
                0.0_f32.to_bits(),
                "inv {inv_idx}: bots/xaero_w.c weight {} had non-zero round-trip diff {}",
                entry.name,
                entry.abs_diff
            );
        }
    }
}

#[test]
fn q3a_real_sarge_x_xaero_direct_breeding_and_script_export() {
    let Some(archive) = open_q3a_paks() else {
        return;
    };

    let sarge_items = read_weight_config("bots/sarge_i.c", pak_loader(&archive))
        .expect("load real bots/sarge_i.c");
    let xaero_items = read_weight_config("bots/xaero_i.c", pak_loader(&archive))
        .expect("load real bots/xaero_i.c");

    let mut prng = 2026_i32;
    let sarge_x_xaero = interbreed_fuzzy_weights(&sarge_items, &xaero_items, &mut prng)
        .expect("interbreed real Sarge x Xaero item weights");
    assert!(
        is_valid_weight_config(&sarge_x_xaero),
        "Sarge x Xaero offspring must satisfy weight invariants"
    );

    let empty_inv = vec![0_i32; 256];
    let quad_idx = sarge_items
        .find_fuzzy_weight("item_quad")
        .expect("item_quad in sarge_i.c");
    let rail_idx = sarge_items
        .find_fuzzy_weight("weapon_railgun")
        .expect("weapon_railgun in sarge_i.c");

    assert_approx(
        sarge_x_xaero.fuzzy_weight(&empty_inv, quad_idx),
        f32::midpoint(
            sarge_items.fuzzy_weight(&empty_inv, quad_idx),
            xaero_items.fuzzy_weight(&empty_inv, quad_idx),
        ),
        1e-4,
        "Sarge x Xaero item_quad midpoint",
    );
    assert_approx(
        sarge_x_xaero.fuzzy_weight(&empty_inv, rail_idx),
        f32::midpoint(
            sarge_items.fuzzy_weight(&empty_inv, rail_idx),
            xaero_items.fuzzy_weight(&empty_inv, rail_idx),
        ),
        1e-4,
        "Sarge x Xaero weapon_railgun midpoint",
    );

    let hybrid_script = write_weight_config(&sarge_x_xaero);
    let hybrid_reparsed = read_weight_config_from_str("sarge_x_xaero_i.c", &hybrid_script)
        .expect("re-parse Sarge x Xaero exported .c script");
    for entry in diff_weight_configs(&sarge_x_xaero, &hybrid_reparsed, &empty_inv) {
        assert_eq!(
            entry.abs_diff.to_bits(),
            0.0_f32.to_bits(),
            "Sarge x Xaero exported weight {} must round-trip with 0.0 diff",
            entry.name
        );
    }
}

#[test]
fn q3a_real_roster_population_evolution_and_script_export() {
    let Some(archive) = open_q3a_paks() else {
        return;
    };

    let sarge_items = read_weight_config("bots/sarge_i.c", pak_loader(&archive))
        .expect("load real bots/sarge_i.c");
    let xaero_items = read_weight_config("bots/xaero_i.c", pak_loader(&archive))
        .expect("load real bots/xaero_i.c");
    let visor_items = read_weight_config("bots/visor_i.c", pak_loader(&archive))
        .expect("load real bots/visor_i.c");

    let mut prng = 2026_i32;
    let sarge_x_xaero = interbreed_fuzzy_weights(&sarge_items, &xaero_items, &mut prng)
        .expect("interbreed real Sarge x Xaero item weights");

    let empty_inv = vec![0_i32; 256];
    let quad_idx = sarge_items
        .find_fuzzy_weight("item_quad")
        .expect("item_quad in sarge_i.c");
    let rail_idx = sarge_items
        .find_fuzzy_weight("weapon_railgun")
        .expect("weapon_railgun in sarge_i.c");

    let mut pop = GeneticPopulation::new(
        vec![
            BotGenome {
                id: 0,
                name: "sarge".to_string(),
                weights: sarge_items,
                fitness: 0.0,
            },
            BotGenome {
                id: 1,
                name: "xaero".to_string(),
                weights: xaero_items,
                fitness: 0.0,
            },
            BotGenome {
                id: 2,
                name: "visor".to_string(),
                weights: visor_items,
                fitness: 0.0,
            },
            BotGenome {
                id: 3,
                name: "sarge_x_xaero".to_string(),
                weights: sarge_x_xaero,
                fitness: 0.0,
            },
        ],
        EvolutionConfig {
            mutation_range: 0.5,
            elitism_count: 1,
            seed: 0x5A26_E001,
        },
    );

    for _ in 0..5 {
        for idx in 0..pop.len() {
            let w = &pop.genomes()[idx].weights;
            let quad = w.fuzzy_weight(&empty_inv, quad_idx);
            let rail = w.fuzzy_weight(&empty_inv, rail_idx);
            let score = 1000.0 - (quad - 320.0).abs() - (rail - 220.0).abs();
            pop.set_fitness(idx, score);
        }
        let stats = pop
            .evolve_generation()
            .expect("real Q3A bot population generation should succeed");
        assert_eq!(
            stats.parent_indices.len(),
            3,
            "4 bots with 1 elite breeds 3 offspring"
        );
        for genome in pop.genomes() {
            assert!(
                is_valid_weight_config(&genome.weights),
                "evolved real Q3A bot {} must remain valid",
                genome.name
            );
        }
    }

    let best_exported = pop
        .export_best_weight_script()
        .expect("real Q3A population exports best script");
    let best_reparsed = read_weight_config_from_str("best_q3a_evolved.c", &best_exported)
        .expect("re-parse evolved real Q3A .c weight script");
    let best_weights = &pop.best_genome().expect("best genome exists").weights;
    for entry in diff_weight_configs(best_weights, &best_reparsed, &empty_inv) {
        assert!(
            entry.abs_diff <= 1e-3,
            "evolved Q3A script weight {} drifted by {}",
            entry.name,
            entry.abs_diff
        );
    }
}
