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

/// A candidate is accepted only when it beats the baseline beyond noise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValidationPolicy {
    pub noise_margin_ratio: f64,
    pub noise_margin_absolute: f64,
}

impl Default for ValidationPolicy {
    fn default() -> Self {
        Self {
            noise_margin_ratio: 0.02,
            noise_margin_absolute: 0.0,
        }
    }
}

impl ValidationPolicy {
    pub fn new(noise_margin_ratio: f64, noise_margin_absolute: f64) -> Self {
        Self {
            noise_margin_ratio,
            noise_margin_absolute,
        }
    }

    pub fn is_valid(&self) -> bool {
        let valid = |value: f64| value.is_finite() && value >= 0.0;
        valid(self.noise_margin_ratio) && valid(self.noise_margin_absolute)
    }

    pub fn beats_baseline(&self, candidate: f64, baseline: f64) -> bool {
        if !candidate.is_finite() || !baseline.is_finite() {
            return false;
        }
        let delta = candidate - baseline;
        let threshold = self
            .noise_margin_absolute
            .max(self.noise_margin_ratio * baseline.abs());
        delta > threshold
    }
}
