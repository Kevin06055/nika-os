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

#[cfg(test)]
mod tests {
    use super::*;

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
}
