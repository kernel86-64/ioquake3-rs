use ioq3_botlib::genetic::{genetic_parents_and_child_selection, genetic_selection};
use ioq3_c_reference::botlib as c;

#[test]
fn genetic_selection_matches_c() {
    // Exact binary fractions so the C weighted-subtraction loop always
    // reaches sum <= 0 and never enters the UB random() fallback path.
    let rankings: &[&[f32]] = &[
        &[1.0],
        &[0.5, 0.5],
        &[0.25, 0.25, 0.5],
        &[3.0, -1.0, 2.0, 5.0],
        &[0.0, 0.0, 4.0, -2.0, 1.0],
        &[10.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        &[100.0, 50.0, 25.0, 12.5, 6.25, 3.125, 1.5],
        &[0.25, 0.75, -5.0, 0.5],
        &[1.0, 2.0, 3.0, 4.0, 5.0],
        &[0.5, 1000.0, 0.5],
    ];
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for ranks in rankings {
        cases += 1;
        let r = i32::try_from(genetic_selection(ranks, 0)).unwrap_or(-1);
        let cv = c::genetic_selection(ranks);
        if r != cv {
            diffs += 1;
            eprintln!("DIFF select {ranks:?}: {r} {cv}");
        }
        cases += 1;
        let r = genetic_parents_and_child_selection(ranks, 0);
        let cv = c::genetic_parents_and_child(ranks);
        if r != cv {
            diffs += 1;
            eprintln!("DIFF parents {ranks:?}: {r:?} {cv:?}");
        }
    }
    println!("botlib genetic: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
