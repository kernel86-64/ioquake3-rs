//! Bot fuzzy weight serialization, interbreeding, mutation, and genetic population evolution.
//!
//! Ports Quake III Arena's fuzzy weight writer (`WriteWeightConfig`,
//! `WriteFuzzySeperators_r`, `WriteFuzzyWeight` in `code/botlib/be_ai_weight.c`,
//! plus `WriteFloat`/`WriteIndent` in `code/botlib/l_struct.c`), goal fuzzy
//! logic evolution entry points (`BotInterbreedGoalFuzzyLogic`,
//! `BotMutateGoalFuzzyLogic`, `BotSaveGoalFuzzyLogic` in
//! `code/botlib/be_ai_goal.c`), and genetic selection population workflows
//! (`code/botlib/be_ai_gen.c`) into safe, deterministic Rust:
//!
//! * [`write_weight_config`] serializes any [`WeightConfig`] back into valid
//!   Quake III `.c` weight script syntax that round-trips cleanly through
//!   [`crate::ai_weight::read_weight_config_from_str`].
//! * [`save_weight_config`] writes a serialized [`WeightConfig`] to disk.
//! * [`diff_weight_configs`] compares deterministic fuzzy weight evaluations
//!   across all named weights between two configurations for round-trip checks
//!   or generational drift tracking.
//! * [`interbreed_fuzzy_weights`] and [`mutate_weight_config`] provide
//!   validated, non-negative, finite interbreeding and mutation operations
//!   layered over [`crate::ai_weight::try_interbreed_weight_configs`] and
//!   [`WeightConfig::evolve_weight_config`].
//! * [`GeneticPopulation`] manages multi-generation bot weight evolution with
//!   elitism, fitness-biased parent selection via
//!   [`crate::genetic::genetic_parents_and_child_selection`], reproducible
//!   64-bit seeding, and best-genome script export.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::ai_weight::{
    FuzzySeperator, MAX_INVENTORYVALUE, WT_BALANCE, WeightConfig, WeightError,
    try_interbreed_weight_configs,
};
use crate::genetic::genetic_parents_and_child_selection;

/// Minimum population size required by `GeneticParentsAndChildSelection` (`be_ai_gen.c`).
pub const MIN_POPULATION_SIZE: usize = 3;

/// Maximum population size accepted by `GeneticParentsAndChildSelection` (`be_ai_gen.c`).
///
/// Matches the fixed `float rankings[256]` stack array limit in `code/botlib/be_ai_gen.c`.
pub const MAX_POPULATION_SIZE: usize = 256;

/// Upper bound applied to evolved fuzzy weights to prevent unbounded drift across generations.
///
/// Chosen to match the scale of [`MAX_INVENTORYVALUE`] (`999_999`) while keeping all
/// serialized decimals compact and finite in IEEE-754 `f32`.
pub const MAX_EVOLVED_WEIGHT: f32 = 999_999.0;

/// Errors returned during fuzzy weight serialization, mutation, or population evolution.
#[derive(Debug)]
pub enum EvolutionError {
    /// Population contains fewer genomes than [`MIN_POPULATION_SIZE`].
    InsufficientPopulation {
        /// Actual number of genomes in the population.
        count: usize,
        /// Minimum number of genomes required (`3`).
        minimum: usize,
    },
    /// Population contains more genomes than [`MAX_POPULATION_SIZE`].
    PopulationTooLarge {
        /// Actual number of genomes in the population.
        count: usize,
        /// Maximum number of genomes supported (`256`).
        maximum: usize,
    },
    /// Supplied mutation range is negative or non-finite.
    InvalidMutationRange {
        /// Offending mutation range value.
        range: f32,
    },
    /// Genome index falls outside the current population slice.
    GenomeIndexOutOfBounds {
        /// Requested genome index.
        index: usize,
        /// Current population length.
        len: usize,
    },
    /// Genome carries a `NaN` or infinite fitness score.
    NonFiniteFitness {
        /// Index of the genome with invalid fitness.
        index: usize,
        /// Offending fitness value.
        fitness: f32,
    },
    /// Parent/child selection failed to produce a valid parent pair.
    SelectionFailed,
    /// Underlying [`WeightError`] from interbreeding or parsing weight trees.
    Weight(WeightError),
    /// Filesystem I/O failure while persisting a weight script.
    Io {
        /// Destination path that failed to write.
        path: PathBuf,
        /// Underlying operating-system error.
        source: std::io::Error,
    },
}

impl fmt::Display for EvolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InsufficientPopulation { count, minimum } => {
                write!(
                    f,
                    "population size {count} is below the minimum of {minimum} genomes"
                )
            }
            Self::PopulationTooLarge { count, maximum } => {
                write!(
                    f,
                    "population size {count} exceeds the maximum of {maximum} genomes"
                )
            }
            Self::InvalidMutationRange { range } => {
                write!(f, "mutation range {range} must be finite and non-negative")
            }
            Self::GenomeIndexOutOfBounds { index, len } => {
                write!(
                    f,
                    "genome index {index} out of bounds for population of length {len}"
                )
            }
            Self::NonFiniteFitness { index, fitness } => {
                write!(f, "genome {index} has non-finite fitness {fitness}")
            }
            Self::SelectionFailed => {
                write!(f, "genetic parent selection failed to choose parents")
            }
            Self::Weight(err) => write!(f, "{err}"),
            Self::Io { path, source } => {
                write!(
                    f,
                    "failed to write weight config {}: {source}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for EvolutionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Weight(err) => Some(err),
            Self::Io { source, .. } => Some(source),
            Self::InsufficientPopulation { .. }
            | Self::PopulationTooLarge { .. }
            | Self::InvalidMutationRange { .. }
            | Self::GenomeIndexOutOfBounds { .. }
            | Self::NonFiniteFitness { .. }
            | Self::SelectionFailed => None,
        }
    }
}

impl From<WeightError> for EvolutionError {
    fn from(err: WeightError) -> Self {
        Self::Weight(err)
    }
}

/// Policy controlling how `WT_BALANCE` bounds respond to mutation in [`mutate_weight_config`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationBounds {
    /// Expand `[min_weight, max_weight]` when a mutated weight moves past them,
    /// mirroring C `EvolveFuzzySeperator_r`, while clamping into `[0.0, MAX_EVOLVED_WEIGHT]`.
    ExpandClamped,
    /// Clamp every mutated weight strictly within its existing `[min_weight, max_weight]` window.
    PreserveBalanceBounds,
}

/// Evaluation difference for a single named weight across two [`WeightConfig`]s.
#[derive(Clone, Debug, PartialEq)]
pub struct WeightDiffEntry {
    /// Name of the fuzzy weight entry (e.g. `"item_quad"`, `"Railgun"`).
    pub name: String,
    /// Evaluated weight in the first configuration, or `None` if absent.
    pub weight_a: Option<f32>,
    /// Evaluated weight in the second configuration, or `None` if absent.
    pub weight_b: Option<f32>,
    /// Signed difference (`weight_b - weight_a`), treating missing entries as `0.0`.
    pub delta: f32,
    /// Absolute difference (`delta.abs()`).
    pub abs_diff: f32,
}

impl WeightDiffEntry {
    /// Reports whether both configurations contain this entry with identical evaluated weight.
    #[must_use]
    pub fn is_exact_match(&self) -> bool {
        self.weight_a.is_some() && self.weight_b.is_some() && self.abs_diff <= 0.0
    }
}

/// Configuration controlling mutation intensity, elitism, and deterministic randomness
/// for a [`GeneticPopulation`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvolutionConfig {
    /// Non-negative scale factor applied to `WT_BALANCE` mutation steps (`0.0` disables mutation,
    /// `1.0` matches Quake III's stock `EvolveWeightConfig` step magnitude).
    pub mutation_range: f32,
    /// Number of top-ranked genomes copied verbatim into the next generation.
    pub elitism_count: usize,
    /// Deterministic 64-bit PRNG seed controlling parent selection and mutation.
    pub seed: u64,
}

impl Default for EvolutionConfig {
    fn default() -> Self {
        Self {
            mutation_range: 1.0,
            elitism_count: 1,
            seed: 1,
        }
    }
}

/// One candidate bot genome in a [`GeneticPopulation`].
#[derive(Clone, Debug, PartialEq)]
pub struct BotGenome {
    /// Unique identifier for tracking lineage across generations.
    pub id: usize,
    /// Human-readable label for this genome (e.g. `"sarge"`, `"gen3_id14"`).
    pub name: String,
    /// Fuzzy weight decision trees owned by this bot.
    pub weights: WeightConfig,
    /// Latest fitness score assigned to this genome before evolution.
    pub fitness: f32,
}

/// Summary statistics emitted after evolving one generation in [`GeneticPopulation`].
#[derive(Clone, Debug, PartialEq)]
pub struct GenerationStats {
    /// 1-based generation number produced by [`GeneticPopulation::evolve_generation`].
    pub generation: u32,
    /// Maximum fitness observed in the evaluated generation before replacement.
    pub best_fitness: f32,
    /// Arithmetic mean fitness across the evaluated generation before replacement.
    pub mean_fitness: f32,
    /// Minimum fitness observed in the evaluated generation before replacement.
    pub worst_fitness: f32,
    /// Parent population index pairs `(parent1, parent2)` used to breed each offspring.
    pub parent_indices: Vec<(usize, usize)>,
}

/// Multi-generation genetic evolution engine for bot [`WeightConfig`] populations.
///
/// Combines elitist survival with parent selection via
/// [`crate::genetic::genetic_parents_and_child_selection`], tree interbreeding via
/// [`crate::ai_weight::try_interbreed_weight_configs`], and bounded mutation via
/// [`WeightConfig::evolve_weight_config`].
///
/// # Examples
///
/// ```
/// use ioq3_botlib::ai_evolution::{BotGenome, EvolutionConfig, GeneticPopulation};
/// use ioq3_botlib::ai_weight::read_weight_config_from_str;
///
/// let make_genome = |id: usize, w: f32| -> Result<BotGenome, ioq3_botlib::ai_weight::WeightError> {
///     let src = format!("weight \"item_quad\" {{ return balance({w}, 0, 200); }}");
///     let weights = read_weight_config_from_str("bot.c", &src)?;
///     Ok(BotGenome { id, name: format!("bot_{id}"), weights, fitness: 0.0 })
/// };
///
/// let initial = vec![
///     make_genome(0, 20.0)?,
///     make_genome(1, 80.0)?,
///     make_genome(2, 140.0)?,
///     make_genome(3, 50.0)?,
/// ];
/// let mut pop = GeneticPopulation::new(
///     initial,
///     EvolutionConfig { mutation_range: 0.5, elitism_count: 1, seed: 42 },
/// );
/// for i in 0..pop.len() {
///     let score = 200.0 - (pop.genomes()[i].weights.fuzzy_weight(&[], 0) - 150.0).abs();
///     pop.set_fitness(i, score);
/// }
/// let stats = pop.evolve_generation()?;
/// assert_eq!(stats.generation, 1);
/// assert!(pop.export_best_weight_script().is_some());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct GeneticPopulation {
    genomes: Vec<BotGenome>,
    config: EvolutionConfig,
    generation: u32,
    rng_state: u64,
    next_genome_id: usize,
}

impl GeneticPopulation {
    /// Creates a new population from `initial` genomes and `config`.
    #[must_use]
    pub fn new(initial: Vec<BotGenome>, config: EvolutionConfig) -> Self {
        let next_genome_id = initial
            .iter()
            .map(|genome| genome.id)
            .max()
            .map_or(0, |max_id| max_id.saturating_add(1));
        Self {
            genomes: initial,
            config,
            generation: 0,
            rng_state: config.seed,
            next_genome_id,
        }
    }

    /// Returns an immutable slice of all genomes in the current generation.
    #[must_use]
    pub fn genomes(&self) -> &[BotGenome] {
        &self.genomes
    }

    /// Returns the number of genomes in the population.
    #[must_use]
    pub fn len(&self) -> usize {
        self.genomes.len()
    }

    /// Reports whether the population contains zero genomes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.genomes.is_empty()
    }

    /// Returns the number of completed generations (`0` before the first evolution step).
    #[must_use]
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Returns the active [`EvolutionConfig`].
    #[must_use]
    pub fn config(&self) -> &EvolutionConfig {
        &self.config
    }

    /// Assigns `fitness` to the genome at `index`, ignoring out-of-bounds indices.
    ///
    /// Use [`Self::try_set_fitness`] to receive an [`EvolutionError`] on invalid
    /// indices or non-finite fitness scores.
    pub fn set_fitness(&mut self, index: usize, fitness: f32) {
        if let Some(genome) = self.genomes.get_mut(index) {
            genome.fitness = fitness;
        }
    }

    /// Assigns finite `fitness` to the genome at `index`, failing if out of bounds or non-finite.
    ///
    /// # Errors
    ///
    /// Returns [`EvolutionError::GenomeIndexOutOfBounds`] when `index >= self.len()`,
    /// or [`EvolutionError::NonFiniteFitness`] when `fitness` is `NaN` or infinite.
    pub fn try_set_fitness(&mut self, index: usize, fitness: f32) -> Result<(), EvolutionError> {
        if !fitness.is_finite() {
            return Err(EvolutionError::NonFiniteFitness { index, fitness });
        }
        let len = self.genomes.len();
        let genome = self
            .genomes
            .get_mut(index)
            .ok_or(EvolutionError::GenomeIndexOutOfBounds { index, len })?;
        genome.fitness = fitness;
        Ok(())
    }

    /// Evolves the population by one generation, preserving elites and breeding mutated offspring.
    ///
    /// Top `config.elitism_count` genomes are copied unchanged into the next
    /// generation. Each remaining slot selects two distinct parents via
    /// [`crate::genetic::genetic_parents_and_child_selection`] over fitness-weighted
    /// orderings, breeds them with [`interbreed_fuzzy_weights`], and mutates them
    /// with [`mutate_weight_config`]. On error, the population remains unmodified.
    ///
    /// # Errors
    ///
    /// Returns:
    /// * [`EvolutionError::InsufficientPopulation`] if fewer than [`MIN_POPULATION_SIZE`] genomes exist.
    /// * [`EvolutionError::PopulationTooLarge`] if more than [`MAX_POPULATION_SIZE`] genomes exist.
    /// * [`EvolutionError::InvalidMutationRange`] if `config.mutation_range` is negative or non-finite.
    /// * [`EvolutionError::NonFiniteFitness`] if any genome has `NaN` or infinite fitness.
    /// * [`EvolutionError::SelectionFailed`] if parent selection fails.
    /// * [`EvolutionError::Weight`] if two selected parents have incompatible weight tree shapes.
    pub fn evolve_generation(&mut self) -> Result<GenerationStats, EvolutionError> {
        let pop_len = self.genomes.len();
        if pop_len < MIN_POPULATION_SIZE {
            return Err(EvolutionError::InsufficientPopulation {
                count: pop_len,
                minimum: MIN_POPULATION_SIZE,
            });
        }
        if pop_len > MAX_POPULATION_SIZE {
            return Err(EvolutionError::PopulationTooLarge {
                count: pop_len,
                maximum: MAX_POPULATION_SIZE,
            });
        }
        if !self.config.mutation_range.is_finite() || self.config.mutation_range < 0.0 {
            return Err(EvolutionError::InvalidMutationRange {
                range: self.config.mutation_range,
            });
        }

        let (best_fitness, worst_fitness, mean_fitness) = compute_fitness_summary(&self.genomes)?;

        let mut ranked_indices: Vec<usize> = (0..pop_len).collect();
        ranked_indices.sort_by(|&a, &b| {
            self.genomes[b]
                .fitness
                .total_cmp(&self.genomes[a].fitness)
                .then_with(|| a.cmp(&b))
        });

        let elite_count = self.config.elitism_count.min(pop_len);
        let offspring_count = pop_len - elite_count;
        let next_generation = self.generation.saturating_add(1);

        let mut next_genomes = Vec::with_capacity(pop_len);
        for &elite_idx in ranked_indices.iter().take(elite_count) {
            next_genomes.push(self.genomes[elite_idx].clone());
        }

        let fit_span = best_fitness - worst_fitness;
        let norm_ranks: Vec<f32> = self
            .genomes
            .iter()
            .map(|genome| normalize_rank(genome.fitness, worst_fitness, fit_span))
            .collect();
        let selection_weights: Vec<f32> = self
            .genomes
            .iter()
            .map(|genome| selection_weight(genome.fitness, worst_fitness, fit_span))
            .collect();

        let mut rng_state = self.rng_state;
        let mut next_id = self.next_genome_id;
        let mut parent_indices = Vec::with_capacity(offspring_count);

        for _ in 0..offspring_count {
            let (p1, p2) = select_parent_pair(&norm_ranks, &selection_weights, &mut rng_state)?;
            let mut q_prng = next_prng_i32(&mut rng_state);
            let mut child_weights = interbreed_fuzzy_weights(
                &self.genomes[p1].weights,
                &self.genomes[p2].weights,
                &mut q_prng,
            )?;
            mutate_weight_config(
                &mut child_weights,
                self.config.mutation_range,
                MutationBounds::ExpandClamped,
                &mut q_prng,
            )?;

            let child_id = next_id;
            next_id = next_id.saturating_add(1);
            child_weights.filename = format!("evolved_gen{next_generation}_id{child_id}.c");
            next_genomes.push(BotGenome {
                id: child_id,
                name: format!("gen{next_generation}_id{child_id}"),
                weights: child_weights,
                fitness: 0.0,
            });
            parent_indices.push((p1, p2));
        }

        self.genomes = next_genomes;
        self.generation = next_generation;
        self.rng_state = rng_state;
        self.next_genome_id = next_id;

        Ok(GenerationStats {
            generation: self.generation,
            best_fitness,
            mean_fitness,
            worst_fitness,
            parent_indices,
        })
    }

    /// Returns a reference to the genome with the highest finite fitness, breaking ties
    /// in favor of the earliest index.
    #[must_use]
    pub fn best_genome(&self) -> Option<&BotGenome> {
        let mut best: Option<&BotGenome> = None;
        for genome in &self.genomes {
            if !genome.fitness.is_finite() {
                continue;
            }
            let is_better = match best {
                None => true,
                Some(current) => genome.fitness > current.fitness,
            };
            if is_better {
                best = Some(genome);
            }
        }
        best
    }

    /// Serializes the [`Self::best_genome`]'s fuzzy weights into a Quake III `.c` weight script.
    #[must_use]
    pub fn export_best_weight_script(&self) -> Option<String> {
        self.best_genome()
            .map(|genome| write_weight_config(&genome.weights))
    }
}

/// Serializes `config` into Quake III Arena `.c` fuzzy weight script syntax
/// (`WriteWeightConfig` / `WriteFuzzySeperators_r` / `WriteFuzzyWeight` in `be_ai_weight.c`).
///
/// The emitted script preserves nested `switch` / `case` / `default` trees and
/// both fixed (`return w;`) and balanced (`return balance(w,min,max);`) leaves,
/// and round-trips cleanly through [`crate::ai_weight::read_weight_config_from_str`].
///
/// # Examples
///
/// ```
/// use ioq3_botlib::ai_evolution::{diff_weight_configs, write_weight_config};
/// use ioq3_botlib::ai_weight::read_weight_config_from_str;
///
/// let src = r#"
/// weight "item_quad"
/// {
///     return balance(400, 370, 430);
/// }
/// "#;
/// let original = read_weight_config_from_str("quad.c", src)?;
/// let serialized = write_weight_config(&original);
/// let reparsed = read_weight_config_from_str("quad_out.c", &serialized)?;
/// let diffs = diff_weight_configs(&original, &reparsed, &[]);
/// assert_eq!(diffs.len(), 1);
/// assert!(diffs[0].is_exact_match());
/// # Ok::<(), ioq3_botlib::ai_weight::WeightError>(())
/// ```
#[must_use]
pub fn write_weight_config(config: &WeightConfig) -> String {
    let mut out = String::new();
    for (index, weight) in config.weights.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str("weight \"");
        write_escaped_string(&mut out, &weight.name);
        out.push_str("\"\n{\n");
        if is_bare_return(&weight.root) {
            write_indent(&mut out, 1);
            write_fuzzy_weight(&mut out, &weight.root, LeadingSpace::None);
        } else {
            write_fuzzy_separators(&mut out, &weight.root, 1);
        }
        out.push_str("} //end weight\n");
    }
    out
}

/// Serializes `config` and writes it to `path` (`WriteWeightConfig` / `BotSaveGoalFuzzyLogic`).
///
/// # Errors
///
/// Returns [`EvolutionError::Io`] if writing the file fails.
pub fn save_weight_config(
    path: impl AsRef<Path>,
    config: &WeightConfig,
) -> Result<(), EvolutionError> {
    let path_ref = path.as_ref();
    let script = write_weight_config(config);
    fs::write(path_ref, script).map_err(|source| EvolutionError::Io {
        path: path_ref.to_path_buf(),
        source,
    })
}

/// Evaluates and compares every named fuzzy weight in `a` and `b` against `inventory`.
///
/// Entries appear in `a`'s declaration order (matching the k-th occurrence of each
/// weight name in `a` with the k-th occurrence in `b`, preserving 1-to-1 alignment
/// even when source scripts like Q3A `pak4.pk3` contain duplicate weight names),
/// followed by any remaining unmatched weights from `b`. Each [`WeightDiffEntry`]
/// records both evaluated weights, the signed delta (`weight_b - weight_a`), and
/// the absolute difference.
#[must_use]
pub fn diff_weight_configs(
    a: &WeightConfig,
    b: &WeightConfig,
    inventory: &[i32],
) -> Vec<WeightDiffEntry> {
    let mut b_by_name: HashMap<&str, VecDeque<usize>> = HashMap::with_capacity(b.weights.len());
    for (idx_b, weight_b) in b.weights.iter().enumerate() {
        b_by_name
            .entry(weight_b.name.as_str())
            .or_default()
            .push_back(idx_b);
    }

    let mut matched_b = vec![false; b.weights.len()];
    let mut entries = Vec::with_capacity(a.weights.len().max(b.weights.len()));

    for (idx_a, weight_a) in a.weights.iter().enumerate() {
        let val_a = a.fuzzy_weight(inventory, idx_a);
        let idx_b = b_by_name
            .get_mut(weight_a.name.as_str())
            .and_then(VecDeque::pop_front);
        let val_b = idx_b.map(|idx| {
            matched_b[idx] = true;
            b.fuzzy_weight(inventory, idx)
        });
        let delta = val_b.unwrap_or(0.0) - val_a;
        entries.push(WeightDiffEntry {
            name: weight_a.name.clone(),
            weight_a: Some(val_a),
            weight_b: val_b,
            delta,
            abs_diff: delta.abs(),
        });
    }

    for (idx_b, weight_b) in b.weights.iter().enumerate() {
        if !matched_b[idx_b] {
            let val_b = b.fuzzy_weight(inventory, idx_b);
            entries.push(WeightDiffEntry {
                name: weight_b.name.clone(),
                weight_a: None,
                weight_b: Some(val_b),
                delta: val_b,
                abs_diff: val_b.abs(),
            });
        }
    }

    entries
}

/// Interbreeds two structurally compatible [`WeightConfig`]s (`BotInterbreedGoalFuzzyLogic`
/// / `InterbreedWeightConfigs`), guaranteeing finite non-negative weights and ordered bounds.
///
/// # Errors
///
/// Returns [`EvolutionError::Weight`] if `parent1` and `parent2` differ in weight
/// count, decision-tree shape, or `WT_BALANCE` leaf placement.
pub fn interbreed_fuzzy_weights(
    parent1: &WeightConfig,
    parent2: &WeightConfig,
    prng: &mut i32,
) -> Result<WeightConfig, EvolutionError> {
    let mut child = try_interbreed_weight_configs(parent1, parent2, prng)?;
    for weight in &mut child.weights {
        sanitize_separator(&mut weight.root);
    }
    Ok(child)
}

/// Mutates every `WT_BALANCE` leaf in `config` (`BotMutateGoalFuzzyLogic` / `EvolveWeightConfig`)
/// scaled by `range` and constrained by `bounds`.
///
/// Delegates random step generation to [`WeightConfig::evolve_weight_config`],
/// scales each balance leaf's delta by `range`, clamps values into
/// `[0.0, MAX_EVOLVED_WEIGHT]`, and preserves `min_weight <= weight <= max_weight`.
/// Fixed (`weight_type != WT_BALANCE`) leaves remain unchanged.
///
/// # Errors
///
/// Returns [`EvolutionError::InvalidMutationRange`] if `range` is negative or non-finite.
pub fn mutate_weight_config(
    config: &mut WeightConfig,
    range: f32,
    bounds: MutationBounds,
    prng: &mut i32,
) -> Result<(), EvolutionError> {
    if !range.is_finite() || range < 0.0 {
        return Err(EvolutionError::InvalidMutationRange { range });
    }
    if range <= 0.0 {
        for weight in &mut config.weights {
            sanitize_separator(&mut weight.root);
        }
        return Ok(());
    }

    let mut snapshots = Vec::new();
    for weight in &config.weights {
        collect_balance_snapshots(&weight.root, &mut snapshots);
    }

    config.evolve_weight_config(prng);

    let mut cursor = 0_usize;
    for weight in &mut config.weights {
        apply_scaled_mutation(&mut weight.root, &snapshots, &mut cursor, range, bounds);
    }
    Ok(())
}

/// Reports whether every node in `config` has finite, non-negative weights within
/// `[0.0, MAX_EVOLVED_WEIGHT]` and valid ordering `min_weight <= weight <= max_weight`.
#[must_use]
pub fn is_valid_weight_config(config: &WeightConfig) -> bool {
    config
        .weights
        .iter()
        .all(|weight| is_valid_separator(&weight.root))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeadingSpace {
    None,
    Single,
}

#[derive(Clone, Copy, Debug)]
struct BalanceSnapshot {
    weight: f32,
    min_weight: f32,
    max_weight: f32,
}

fn is_bare_return(root: &FuzzySeperator) -> bool {
    root.index == 0
        && root.value == MAX_INVENTORYVALUE
        && root.child.is_none()
        && root.next.is_none()
}

fn write_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push('\t');
    }
}

fn write_escaped_string(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
}

fn write_weight_float(out: &mut String, value: f32) {
    if !value.is_finite() || value <= 0.0 {
        out.push('0');
        return;
    }
    // Rust's `Display` for `f32` never emits scientific notation and outputs
    // clean integers without `.0` (matching C `l_struct.c` `WriteFloat`).
    let _ = write!(out, "{value}");
}

fn write_fuzzy_weight(out: &mut String, node: &FuzzySeperator, leading: LeadingSpace) {
    if leading == LeadingSpace::Single {
        out.push(' ');
    }
    if node.weight_type == WT_BALANCE {
        out.push_str("return balance(");
        write_weight_float(out, node.weight);
        out.push(',');
        write_weight_float(out, node.min_weight);
        out.push(',');
        write_weight_float(out, node.max_weight);
        out.push_str(");\n");
    } else {
        out.push_str("return ");
        write_weight_float(out, node.weight);
        out.push_str(";\n");
    }
}

fn write_fuzzy_separators(out: &mut String, first: &FuzzySeperator, indent: usize) {
    write_indent(out, indent);
    let _ = writeln!(out, "switch({})", first.index);
    write_indent(out, indent);
    out.push_str("{\n");

    let inner_indent = indent + 1;
    let mut emitted_default = false;
    let mut current = Some(first);

    while let Some(node) = current {
        write_indent(out, inner_indent);

        let emit_as_default = !emitted_default
            && (node.value == MAX_INVENTORYVALUE || (node.next.is_none() && node.child.is_none()));

        if emit_as_default {
            out.push_str("default:");
            emitted_default = true;
        } else {
            let _ = write!(out, "case {}:", node.value);
        }

        if let Some(child) = node.child.as_deref() {
            out.push('\n');
            write_indent(out, inner_indent);
            out.push_str("{\n");
            write_fuzzy_separators(out, child, inner_indent + 1);
            write_indent(out, inner_indent);
            if emit_as_default {
                out.push_str("} //end default\n");
            } else {
                out.push_str("} //end case\n");
            }

            // If a hand-built terminal `case` has a nested switch and no explicit
            // `default:`, emit a matching default branch so `inv >= node.value`
            // evaluates identically to `FuzzyWeight_r` after re-parsing.
            if node.next.is_none() && !emitted_default {
                write_indent(out, inner_indent);
                out.push_str("default:");
                write_fuzzy_weight(out, node, LeadingSpace::Single);
                emitted_default = true;
            }
        } else {
            write_fuzzy_weight(out, node, LeadingSpace::Single);
        }

        current = node.next.as_deref();
    }

    write_indent(out, indent);
    out.push_str("} //end switch\n");
}

fn collect_balance_snapshots(mut node: &FuzzySeperator, out: &mut Vec<BalanceSnapshot>) {
    loop {
        if let Some(child) = node.child.as_deref() {
            collect_balance_snapshots(child, out);
        } else if node.weight_type == WT_BALANCE {
            out.push(BalanceSnapshot {
                weight: node.weight,
                min_weight: node.min_weight,
                max_weight: node.max_weight,
            });
        }
        let Some(next) = node.next.as_deref() else {
            break;
        };
        node = next;
    }
}

fn clamp_weight(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    value.clamp(0.0, MAX_EVOLVED_WEIGHT)
}

fn sanitize_separator(mut node: &mut FuzzySeperator) {
    loop {
        if let Some(child) = node.child.as_deref_mut() {
            sanitize_separator(child);
        } else if node.weight_type == WT_BALANCE {
            let weight = clamp_weight(node.weight);
            let mut min_w = clamp_weight(node.min_weight);
            let mut max_w = clamp_weight(node.max_weight);
            if min_w > max_w {
                std::mem::swap(&mut min_w, &mut max_w);
            }
            if weight < min_w {
                min_w = weight;
            }
            if weight > max_w {
                max_w = weight;
            }
            node.weight = weight;
            node.min_weight = min_w;
            node.max_weight = max_w;
        } else {
            let weight = clamp_weight(node.weight);
            node.weight = weight;
            node.min_weight = weight;
            node.max_weight = weight;
        }

        let Some(next) = node.next.as_deref_mut() else {
            break;
        };
        node = next;
    }
}

fn apply_scaled_mutation(
    mut node: &mut FuzzySeperator,
    snapshots: &[BalanceSnapshot],
    cursor: &mut usize,
    range: f32,
    bounds: MutationBounds,
) {
    loop {
        if let Some(child) = node.child.as_deref_mut() {
            apply_scaled_mutation(child, snapshots, cursor, range, bounds);
        } else if node.weight_type == WT_BALANCE {
            if let Some(orig) = snapshots.get(*cursor) {
                *cursor += 1;
                let orig_weight = clamp_weight(orig.weight);
                let mut orig_min = clamp_weight(orig.min_weight);
                let mut orig_max = clamp_weight(orig.max_weight);
                if orig_min > orig_max {
                    std::mem::swap(&mut orig_min, &mut orig_max);
                }

                let raw_delta = if node.weight.is_finite() && orig.weight.is_finite() {
                    node.weight - orig.weight
                } else {
                    0.0
                };
                let candidate = clamp_weight(orig_weight + raw_delta * range);

                match bounds {
                    MutationBounds::ExpandClamped => {
                        node.weight = candidate;
                        node.min_weight = orig_min.min(candidate);
                        node.max_weight = orig_max.max(candidate);
                    }
                    MutationBounds::PreserveBalanceBounds => {
                        node.min_weight = orig_min;
                        node.max_weight = orig_max;
                        node.weight = candidate.clamp(orig_min, orig_max);
                    }
                }
            }
        } else {
            let weight = clamp_weight(node.weight);
            node.weight = weight;
            node.min_weight = weight;
            node.max_weight = weight;
        }

        let Some(next) = node.next.as_deref_mut() else {
            break;
        };
        node = next;
    }
}

fn is_valid_separator(mut node: &FuzzySeperator) -> bool {
    loop {
        if let Some(child) = node.child.as_deref() {
            if !is_valid_separator(child) {
                return false;
            }
        } else {
            let finite = node.weight.is_finite()
                && node.min_weight.is_finite()
                && node.max_weight.is_finite();
            if !finite {
                return false;
            }
            let in_bounds = node.min_weight >= 0.0
                && node.min_weight <= node.weight
                && node.weight <= node.max_weight
                && node.max_weight <= MAX_EVOLVED_WEIGHT;
            if !in_bounds {
                return false;
            }
        }

        let Some(next) = node.next.as_deref() else {
            return true;
        };
        node = next;
    }
}

fn compute_fitness_summary(genomes: &[BotGenome]) -> Result<(f32, f32, f32), EvolutionError> {
    let mut best = f32::NEG_INFINITY;
    let mut worst = f32::INFINITY;
    let mut mean = 0.0_f32;

    for (index, genome) in genomes.iter().enumerate() {
        let fitness = genome.fitness;
        if !fitness.is_finite() {
            return Err(EvolutionError::NonFiniteFitness { index, fitness });
        }
        if fitness > best {
            best = fitness;
        }
        if fitness < worst {
            worst = fitness;
        }
        let count = u16::try_from(index + 1).unwrap_or(u16::MAX);
        mean += (fitness - mean) / f32::from(count);
    }

    Ok((best, worst, mean))
}

fn normalize_rank(fitness: f32, worst: f32, span: f32) -> f32 {
    if span > 0.0 && span.is_finite() {
        let ratio = ((fitness - worst) / span).clamp(0.0, 1.0);
        ratio.mul_add(999.0, 1.0)
    } else {
        1.0
    }
}

fn selection_weight(fitness: f32, worst: f32, span: f32) -> f32 {
    if span > 0.0 && span.is_finite() {
        let ratio = ((fitness - worst) / span).clamp(0.0, 1.0);
        // Quadratic fitness weighting keeps strong selection pressure while
        // giving every valid genome a positive chance of contributing diversity.
        ratio.mul_add(ratio, 0.05)
    } else {
        1.0
    }
}

fn select_parent_pair(
    norm_ranks: &[f32],
    selection_weights: &[f32],
    rng_state: &mut u64,
) -> Result<(usize, usize), EvolutionError> {
    let pop_len = norm_ranks.len();

    // Efraimidis-Spirakis weighted sampling without replacement:
    // key_i = ln(U_i) / w_i, sorted ascending so the highest-priority sampled
    // candidates occupy the tail indices picked by `genetic_parents_and_child_selection`.
    let mut keyed: Vec<(usize, f32)> = selection_weights
        .iter()
        .enumerate()
        .map(|(idx, &weight)| {
            let u = next_open_unit_f32(rng_state);
            let key = u.ln() / weight;
            (idx, key)
        })
        .collect();
    keyed.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let ordered_ranks: Vec<f32> = keyed.iter().map(|&(idx, _)| norm_ranks[idx]).collect();
    let fallback_seed = next_fallback_seed(rng_state);
    let (sel_p1, sel_p2, _sel_child) =
        genetic_parents_and_child_selection(&ordered_ranks, fallback_seed)
            .ok_or(EvolutionError::SelectionFailed)?;

    if sel_p1 >= pop_len || sel_p2 >= pop_len {
        return Err(EvolutionError::SelectionFailed);
    }
    Ok((keyed[sel_p1].0, keyed[sel_p2].0))
}

fn splitmix64_next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn next_prng_i32(state: &mut u64) -> i32 {
    let bytes = splitmix64_next(state).to_le_bytes();
    let low = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let high = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    low ^ high
}

fn next_fallback_seed(state: &mut u64) -> usize {
    let bytes = splitmix64_next(state).to_le_bytes();
    let low = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    usize::try_from(low).unwrap_or(0)
}

fn next_open_unit_f32(state: &mut u64) -> f32 {
    let bytes = splitmix64_next(state).to_le_bytes();
    let sample = u16::from_le_bytes([bytes[0], bytes[1]]);
    (f32::from(sample) + 0.5) / 65536.0
}
