use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Shape {
    pub m: u64,
    pub n: u64,
    pub k: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapeBucket {
    pub name: String,
    pub shapes: Vec<Shape>,
}

impl ShapeBucket {
    pub fn new(name: impl Into<String>, shapes: Vec<Shape>) -> Self {
        Self {
            name: name.into(),
            shapes,
        }
    }

    pub fn from_dims(
        name: impl Into<String>,
        dims: impl IntoIterator<Item = (u64, u64, u64)>,
    ) -> Self {
        let shapes = dims
            .into_iter()
            .map(|(m, n, k)| Shape { m, n, k })
            .collect();
        Self::new(name, shapes)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TacticScore {
    pub tactic: String,
    pub mean_cost_ns: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchRound {
    pub round: usize,
    pub evaluated: Vec<TacticScore>,
    pub survivors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TacticSearchReport {
    pub bucket: String,
    pub rounds: Vec<SearchRound>,
    pub winner: Option<TacticScore>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TacticError {
    EmptyCandidates,
    EmptyBucket,
    InvalidMaxRounds,
    InvalidReductionFactor,
    NonFiniteScore { tactic: String },
}

impl fmt::Display for TacticError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCandidates => write!(f, "tactic search requires at least one candidate"),
            Self::EmptyBucket => write!(f, "shape bucket must contain at least one shape"),
            Self::InvalidMaxRounds => write!(f, "max_rounds must be greater than zero"),
            Self::InvalidReductionFactor => {
                write!(f, "reduction_factor must be at least 2")
            }
            Self::NonFiniteScore { tactic } => {
                write!(f, "scorer returned a non-finite latency for tactic {tactic}")
            }
        }
    }
}

impl std::error::Error for TacticError {}

/// Pure scoring contract. Lower latency is better; v1 uses synthetic/trait
/// implementations so no CUDA or GPU runtime is required.
pub trait TacticScorer {
    fn latency_ns(&self, shape: &Shape, tactic: &str) -> f64;
}

/// Successive-halving search over a shape bucket. Each round evaluates all
/// surviving tactics over the bucket shapes and keeps the best
/// `ceil(n / reduction_factor)` candidates, until one tactic remains or
/// `max_rounds` is reached.
pub fn successive_halving(
    scorer: &dyn TacticScorer,
    bucket: &ShapeBucket,
    candidates: &[String],
    max_rounds: usize,
    reduction_factor: usize,
) -> Result<TacticSearchReport, TacticError> {
    if candidates.is_empty() {
        return Err(TacticError::EmptyCandidates);
    }
    if bucket.shapes.is_empty() {
        return Err(TacticError::EmptyBucket);
    }
    if max_rounds == 0 {
        return Err(TacticError::InvalidMaxRounds);
    }
    if reduction_factor < 2 {
        return Err(TacticError::InvalidReductionFactor);
    }

    let mut active = candidates.to_vec();
    let mut rounds = Vec::new();
    let mut winner = None;

    for round_index in 0..max_rounds {
        if active.is_empty() {
            break;
        }
        let mut evaluated = Vec::with_capacity(active.len());
        for tactic in &active {
            let mut sum = 0.0_f64;
            for shape in &bucket.shapes {
                let latency = scorer.latency_ns(shape, tactic);
                if !latency.is_finite() || latency < 0.0 {
                    return Err(TacticError::NonFiniteScore {
                        tactic: tactic.clone(),
                    });
                }
                sum += latency;
            }
            let mean = sum / bucket.shapes.len() as f64;
            if !mean.is_finite() {
                return Err(TacticError::NonFiniteScore {
                    tactic: tactic.clone(),
                });
            }
            evaluated.push(TacticScore {
                tactic: tactic.clone(),
                mean_cost_ns: mean,
            });
        }

        evaluated.sort_by(|a, b| {
            a.mean_cost_ns
                .total_cmp(&b.mean_cost_ns)
                .then_with(|| a.tactic.cmp(&b.tactic))
        });

        let keep = active
            .len()
            .div_ceil(reduction_factor)
            .max(1);
        let survivors: Vec<String> = evaluated
            .iter()
            .take(keep)
            .map(|score| score.tactic.clone())
            .collect();

        let round = SearchRound {
            round: round_index,
            evaluated: evaluated.clone(),
            survivors: survivors.clone(),
        };
        rounds.push(round);

        if survivors.len() == 1 {
            winner = evaluated.first().cloned();
            break;
        }
        active = survivors;
        if round_index + 1 == max_rounds {
            winner = evaluated.first().cloned();
        }
    }

    Ok(TacticSearchReport {
        bucket: bucket.name.clone(),
        rounds,
        winner,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
