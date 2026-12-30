use std::collections::BTreeSet;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchmarkSuite {
    pub id: String,
    pub cost: u64,
    pub covers: BTreeSet<String>,
}

impl BenchmarkSuite {
    pub fn new<I, S>(id: impl Into<String>, cost: u64, covers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            id: id.into(),
            cost,
            covers: covers.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchError {
    EmptyRequirement,
    Uncovered(Vec<String>),
}

impl fmt::Display for BatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyRequirement => write!(f, "at least one required observation is needed"),
            Self::Uncovered(items) => {
                write!(f, "no benchmark covers required observations: {}", items.join(", "))
            }
        }
    }
}

impl std::error::Error for BatchError {}

pub fn total_cost(suites: &[BenchmarkSuite]) -> u64 {
    suites
        .iter()
        .fold(0_u64, |acc, suite| acc.saturating_add(suite.cost))
}

/// Greedy weighted set-cover: repeatedly pick the suite with the lowest cost
/// per newly covered observation, breaking ties by cost then suite id.
pub fn greedy_weighted_set_cover(
    required: &BTreeSet<String>,
    candidates: &[BenchmarkSuite],
) -> Result<Vec<BenchmarkSuite>, BatchError> {
    if required.is_empty() {
        return Err(BatchError::EmptyRequirement);
    }

    let mut remaining = required.clone();
    let mut used = vec![false; candidates.len()];
    let mut selected = Vec::new();

    while !remaining.is_empty() {
        let mut best: Option<(usize, f64, u64, &str)> = None;
        for (index, suite) in candidates.iter().enumerate() {
            if used[index] {
                continue;
            }
            let gain = suite
                .covers
                .intersection(&remaining)
                .count();
            if gain == 0 {
                continue;
            }
            let ratio = suite.cost as f64 / gain as f64;
            let candidate_key = (ratio, suite.cost, suite.id.as_str());
            let is_better = match best {
                None => true,
                Some((_, best_ratio, best_cost, best_id)) => {
                    candidate_key.0 < best_ratio
                        || (candidate_key.0 == best_ratio
                            && (candidate_key.1 < best_cost
                                || (candidate_key.1 == best_cost && candidate_key.2 < best_id)))
                }
            };
            if is_better {
                best = Some((index, ratio, suite.cost, suite.id.as_str()));
            }
        }

        let Some((index, _, _, _)) = best else {
            break;
        };
        used[index] = true;
        let suite = &candidates[index];
        remaining.retain(|item| !suite.covers.contains(item));
        selected.push(suite.clone());
    }

    if !remaining.is_empty() {
        return Err(BatchError::Uncovered(remaining.into_iter().collect()));
    }
    Ok(selected)
}
