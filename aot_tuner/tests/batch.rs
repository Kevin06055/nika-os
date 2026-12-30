use aot_tuner::batch::*;
use std::collections::BTreeSet;

fn required(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

#[test]
fn selects_cheapest_cover_ratio_first() {
    let candidates = vec![
        BenchmarkSuite::new("broad", 100, ["a", "b", "c"]),
        BenchmarkSuite::new("narrow", 10, ["a", "b"]),
        BenchmarkSuite::new("rest", 15, ["c"]),
    ];
    let selected =
        greedy_weighted_set_cover(&required(&["a", "b", "c"]), &candidates).expect("covered");
    let ids: Vec<&str> = selected.iter().map(|suite| suite.id.as_str()).collect();
    assert_eq!(ids, vec!["narrow", "rest"]);
    assert_eq!(total_cost(&selected), 25);
}

#[test]
fn skips_suites_with_no_new_coverage() {
    let candidates = vec![
        BenchmarkSuite::new("a", 5, ["a"]),
        BenchmarkSuite::new("a-again", 1, ["a"]),
        BenchmarkSuite::new("b", 5, ["b"]),
    ];
    let selected =
        greedy_weighted_set_cover(&required(&["a", "b"]), &candidates).expect("covered");
    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].id, "a-again");
    assert_eq!(selected[1].id, "b");
}

#[test]
fn tie_breaks_deterministically_by_id() {
    let candidates = vec![
        BenchmarkSuite::new("zeta", 5, ["a"]),
        BenchmarkSuite::new("alpha", 5, ["a"]),
    ];
    let selected = greedy_weighted_set_cover(&required(&["a"]), &candidates).expect("covered");
    assert_eq!(selected[0].id, "alpha");
}

#[test]
fn reports_uncovered_observations() {
    let candidates = vec![BenchmarkSuite::new("a", 1, ["a"])];
    let err = greedy_weighted_set_cover(&required(&["a", "b"]), &candidates)
        .expect_err("missing cover");
    assert_eq!(
        err,
        BatchError::Uncovered(vec!["b".to_string()])
    );
}

#[test]
fn rejects_empty_requirement() {
    let candidates = vec![BenchmarkSuite::new("a", 1, ["a"])];
    assert_eq!(
        greedy_weighted_set_cover(&BTreeSet::new(), &candidates),
        Err(BatchError::EmptyRequirement)
    );
}
