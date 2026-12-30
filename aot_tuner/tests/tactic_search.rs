use aot_tuner::tactic_search::*;

struct LinearScorer;

impl TacticScorer for LinearScorer {
    fn latency_ns(&self, shape: &Shape, tactic: &str) -> f64 {
        let base = match tactic {
            "small" => 10.0,
            "medium" => 20.0,
            "large" => 40.0,
            _ => 100.0,
        };
        base + (shape.m + shape.n + shape.k) as f64 * 0.001
    }
}

struct TieScorer;

impl TacticScorer for TieScorer {
    fn latency_ns(&self, _shape: &Shape, _tactic: &str) -> f64 {
        5.0
    }
}

struct NanScorer;

impl TacticScorer for NanScorer {
    fn latency_ns(&self, _shape: &Shape, _tactic: &str) -> f64 {
        f64::NAN
    }
}

fn bucket() -> ShapeBucket {
    ShapeBucket::from_dims("gemm", [(64, 64, 64), (128, 256, 512)])
}

fn tactics() -> Vec<String> {
    ["large", "medium", "small", "huge"]
        .into_iter()
        .map(str::to_string)
        .collect()
}

#[test]
fn successive_halving_finds_best_tactic() {
    let report = successive_halving(&LinearScorer, &bucket(), &tactics(), 4, 2)
        .expect("search succeeds");
    let winner = report.winner.expect("has winner");
    assert_eq!(winner.tactic, "small");
    assert_eq!(report.rounds.len(), 2);
    assert_eq!(report.rounds[0].evaluated.len(), 4);
    assert_eq!(report.rounds[0].survivors.len(), 2);
    assert_eq!(report.rounds[1].evaluated.len(), 2);
    assert_eq!(report.rounds[1].survivors, vec!["small".to_string()]);
}

#[test]
fn tie_breaks_deterministically_by_name() {
    let candidates = vec!["zeta".to_string(), "alpha".to_string()];
    let report = successive_halving(&TieScorer, &bucket(), &candidates, 2, 2)
        .expect("search succeeds");
    assert_eq!(report.winner.expect("winner").tactic, "alpha");
}

#[test]
fn single_candidate_is_evaluated_once() {
    let report =
        successive_halving(&LinearScorer, &bucket(), &["small".to_string()], 3, 2)
            .expect("search succeeds");
    assert_eq!(report.rounds.len(), 1);
    assert_eq!(report.winner.expect("winner").tactic, "small");
}

#[test]
fn rejects_invalid_inputs_and_non_finite_scores() {
    let empty: Vec<String> = Vec::new();
    assert_eq!(
        successive_halving(&LinearScorer, &bucket(), &empty, 2, 2),
        Err(TacticError::EmptyCandidates)
    );
    let empty_bucket = ShapeBucket::new("empty", Vec::new());
    assert_eq!(
        successive_halving(&LinearScorer, &empty_bucket, &tactics(), 2, 2),
        Err(TacticError::EmptyBucket)
    );
    assert_eq!(
        successive_halving(&LinearScorer, &bucket(), &tactics(), 0, 2),
        Err(TacticError::InvalidMaxRounds)
    );
    assert_eq!(
        successive_halving(&LinearScorer, &bucket(), &tactics(), 2, 1),
        Err(TacticError::InvalidReductionFactor)
    );
    assert!(matches!(
        successive_halving(&NanScorer, &bucket(), &tactics(), 2, 2),
        Err(TacticError::NonFiniteScore { .. })
    ));
}

#[test]
fn a_candidate_must_clear_the_noise_margin() {
    assert!(!ValidationPolicy::new(-0.1, 0.0).is_valid());
    assert!(ValidationPolicy::default().is_valid());
    assert!(!ValidationPolicy::new(0.02, 0.0).beats_baseline(f64::NAN, 1.0));
    assert!(ValidationPolicy::new(0.0, 2.0).beats_baseline(103.0, 100.0));
    assert!(!ValidationPolicy::new(0.0, 2.0).beats_baseline(101.0, 100.0));
}
