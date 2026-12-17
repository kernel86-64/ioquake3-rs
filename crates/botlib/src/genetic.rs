//! Port of deterministic genetic selection from `code/botlib/be_ai_gen.c`.
//!
//! C falls back to `random() * numranks` without masking, which is an
//! out-of-bounds bug. Rust takes an explicit fallback index and wraps it
//! safely; the C differential tests cover the deterministic `sum > 0` paths.

/// `GeneticSelection`: weighted pick among non-negative rankings.
#[must_use]
pub fn genetic_selection(rankings: &[f32], fallback_seed: usize) -> usize {
    let n = rankings.len();
    if n == 0 {
        return 0;
    }
    let mut sum = 0.0_f32;
    for &ranking in rankings {
        if ranking < 0.0 {
            continue;
        }
        sum += ranking;
    }
    if sum > 0.0 {
        for (i, &ranking) in rankings.iter().enumerate() {
            if ranking < 0.0 {
                continue;
            }
            sum -= ranking;
            if sum <= 0.0 {
                return i;
            }
        }
    }
    // C: index = random() * numranks (UB); use a caller-provided seed modulo n.
    let mut index = fallback_seed % n;
    for _ in 0..n {
        if rankings[index] >= 0.0 {
            return index;
        }
        index = (index + 1) % n;
    }
    0
}

/// `GeneticParentsAndChildSelection`; returns `None` when fewer than three
/// valid (non-negative) bots exist (C also rejects `numranks > 256`).
#[must_use]
pub fn genetic_parents_and_child_selection(
    ranks: &[f32],
    fallback_seed: usize,
) -> Option<(usize, usize, usize)> {
    if ranks.len() > 256 {
        return None;
    }
    let valid = ranks.iter().filter(|&&ranking| ranking >= 0.0).count();
    if valid < 3 {
        return None;
    }
    let mut rankings = ranks.to_vec();
    let parent1 = genetic_selection(&rankings, fallback_seed);
    rankings[parent1] = -1.0;
    let parent2 = genetic_selection(&rankings, fallback_seed.wrapping_add(1));
    rankings[parent2] = -1.0;
    let mut max = 0.0_f32;
    for &ranking in &rankings {
        if ranking < 0.0 {
            continue;
        }
        if ranking > max {
            max = ranking;
        }
    }
    for ranking in &mut rankings {
        if *ranking < 0.0 {
            continue;
        }
        *ranking = max - *ranking;
    }
    let child = genetic_selection(&rankings, fallback_seed.wrapping_add(2));
    Some((parent1, parent2, child))
}
