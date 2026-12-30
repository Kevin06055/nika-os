//! Scores a set of player logs and compares modes title by title.
//!
//! A title is only a label taken from the log; nothing here depends on which game
//! it is. Runs are compared when they did the same work, and a difference counts
//! only when repeated runs agree on it.

use crate::planner::Profile;
use crate::system::{GuestSystem, SYSTEMS};
use crate::telemetry::{Spike, SpikeReport};
use serde::Serialize;
use std::collections::BTreeMap;

const FULL: u64 = 1_000;
const MODES: [Profile; 3] = [Profile::Battery, Profile::Balanced, Profile::Performance];
/// Runs per side before a complete separation is worth a second look. Equal modes
/// still separate this way 1 time in 20, and a set makes about a hundred
/// comparisons.
const SUSPECT_RUNS: usize = 3;
/// Runs per side that settle it: equal modes separate 1 time in 252.
const CONFIRM_RUNS: usize = 5;
const MIN_TITLES: usize = 2;
/// Real-time share below which the guest itself cannot keep up.
const REAL_TIME_PERMILLE: u64 = 990;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    /// Pacing is sound, but some guest needs more time than a frame has.
    Limited,
    /// A regression is suspected; repeat the runs to settle it.
    Unconfirmed,
    Regressed,
    /// Too few titles or modes to judge the system.
    Incomplete,
    Fail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// The run used the player's standalone budget, which no policy covers.
    NoPolicy,
    PolicyMismatch,
    Overspent,
    AudioErrors,
    Unmeasured,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ignored {
    NoTelemetry,
    /// An uncapped or headless run has no cadence to score.
    Unpaced,
}

/// Each part is 0 to 1000. `combined` is their mean, or 0 when a check failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Scores {
    pub cadence: u64,
    pub headroom: u64,
    pub combined: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Run {
    pub log: String,
    pub title: String,
    pub cell: String,
    pub failures: Vec<Failure>,
    pub scores: Scores,
    pub metrics: BTreeMap<&'static str, u64>,
    #[serde(skip)]
    work: Work,
    #[serde(skip)]
    limited: bool,
    #[serde(skip)]
    spin_budget_ns: u64,
}

/// What must match before two runs can be compared.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Work {
    system: &'static str,
    title: String,
    region: String,
    frames: u64,
    retired: u64,
    blank: bool,
    budget_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Cell {
    pub cell: String,
    pub runs: usize,
    /// Median of the runs.
    pub scores: Scores,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Workload {
    pub system: &'static str,
    pub title: String,
    pub region: String,
    pub frames: u64,
    pub instructions: u64,
    /// Hardly anything was drawn, so it is not evidence about a game.
    pub blank: bool,
    /// The weakest cell.
    pub score: Option<u64>,
    pub cells: Vec<Cell>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trend {
    Regression,
    SuspectedRegression,
    Improvement,
    SuspectedImprovement,
    /// Later by no more than the spin a guard took away, which is its price.
    GuardCost,
    Noise,
    TooFewRuns,
    /// Reported without a better or worse direction.
    Informational,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Delta {
    pub metric: &'static str,
    pub baseline: u64,
    pub candidate: u64,
    pub delta: i64,
    pub trend: Trend,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Comparison {
    pub system: &'static str,
    pub title: String,
    pub cell: String,
    pub against: String,
    /// Medians of the runs on each side.
    pub deltas: Vec<Delta>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub schema: u16,
    pub verdict: Verdict,
    /// The score of the weakest title, so an easy one cannot hide it.
    pub system_score: Option<u64>,
    pub weakest: Option<String>,
    pub baseline: &'static str,
    pub missing: Vec<String>,
    pub workloads: Vec<Workload>,
    pub comparisons: Vec<Comparison>,
    pub runs: Vec<Run>,
    pub ignored: Vec<(String, Ignored)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Better {
    Lower,
    Higher,
    Neither,
}

/// The smallest change that matters, in the metric's own unit.
#[derive(Clone, Copy)]
enum Material {
    /// 1% of the frame budget.
    Time,
    Permille(u64),
}

const METRICS: [(&str, Better, Material); 12] = [
    ("p50_error_ns", Better::Lower, Material::Time),
    ("p99_ns", Better::Lower, Material::Time),
    ("rms_delta_ns", Better::Lower, Material::Time),
    ("repeated_permille", Better::Lower, Material::Permille(10)),
    ("missed_permille", Better::Lower, Material::Permille(1)),
    ("overrun_permille", Better::Lower, Material::Permille(10)),
    ("slice_p99_ns", Better::Lower, Material::Time),
    ("slice_worst_ns", Better::Lower, Material::Time),
    ("realtime_permille", Better::Higher, Material::Permille(10)),
    ("audio_wait_ns", Better::Neither, Material::Time),
    ("stretched_audio_periods", Better::Neither, Material::Time),
    ("spin_per_frame_ns", Better::Neither, Material::Time),
];

fn mode_name(mode: Profile) -> &'static str {
    match mode {
        Profile::Battery => "battery",
        Profile::Balanced => "balanced",
        Profile::Performance => "performance",
    }
}

fn permille(part: u64, whole: u64) -> u64 {
    part.saturating_mul(FULL).checked_div(whole).unwrap_or(0)
}

/// 1000 at zero, falling to 0 once `excess` reaches `limit`.
fn remaining(excess: u64, limit: u64) -> u64 {
    FULL - permille(excess, limit.max(1)).min(FULL)
}

fn mean(parts: &[u64]) -> u64 {
    parts.iter().sum::<u64>() / parts.len() as u64
}

fn median(values: &[u64]) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[(sorted.len() - 1) / 2]
}

fn failures(report: &SpikeReport) -> Vec<Failure> {
    let mut found = Vec::new();
    if let Some(pacing) = &report.pacing {
        match pacing.matches_policy {
            Some(true) => {}
            Some(false) => found.push(Failure::PolicyMismatch),
            None => found.push(Failure::NoPolicy),
        }
        if pacing.overspent == Some(true) {
            found.push(Failure::Overspent);
        }
    }
    if report.audio.is_some_and(|audio| {
        audio.source_underruns + audio.device_underruns + audio.device_errors > 0
    }) {
        found.push(Failure::AudioErrors);
    }
    let measured = report.unmeasured.is_empty()
        && report
            .pacing
            .as_ref()
            .is_some_and(|pacing| pacing.overspent.is_some())
        && report.missed_presents.is_some()
        && report.repeated_frames.is_some()
        && report.guest_realtime_permille.is_some()
        && report
            .frames
            .as_ref()
            .is_some_and(|frames| frames.p50_ns.is_some())
        && report
            .slices
            .as_ref()
            .is_some_and(|slices| slices.audio_wait_ns.is_some());
    if !measured {
        found.push(Failure::Unmeasured);
    }
    found
}

fn score(systems: &[&dyn GuestSystem], log: &str, text: &str) -> Result<Run, Ignored> {
    let (system, guest) = systems
        .iter()
        .find_map(|system| Some((system.name(), system.parse(text)?)))
        .ok_or(Ignored::NoTelemetry)?;
    let report = guest.report;
    if !report.paced {
        return Err(Ignored::Unpaced);
    }
    let budget = report.frame_budget_ns.unwrap_or(0);
    let failures = failures(&report);

    let mut metrics = BTreeMap::new();
    let mut cadence = 0;
    if let Some(frames) = &report.frames {
        let presents = frames.intervals + 1;
        let p50_error = frames.p50_ns.unwrap_or(0).abs_diff(budget);
        let rms = frames.rms_delta_ns.unwrap_or(0);
        let missed_presents = report.missed_presents.unwrap_or(0);
        let repeated = permille(report.repeated_frames.unwrap_or(0), presents);
        let missed = permille(missed_presents, presents + missed_presents);
        // Zero marks sit at the limits the player's own check uses.
        cadence = mean(&[
            remaining(p50_error, budget),
            remaining(frames.p99_ns.saturating_sub(budget), budget / 2),
            remaining(rms, budget),
            remaining(repeated, FULL),
            remaining(missed, FULL),
        ]);
        metrics.extend([
            ("p50_error_ns", p50_error),
            ("p99_ns", frames.p99_ns),
            ("rms_delta_ns", rms),
            ("repeated_permille", repeated),
            ("missed_permille", missed),
        ]);
    }
    let realtime = report.guest_realtime_permille.unwrap_or(0);
    let mut headroom = 0;
    if let Some(slices) = &report.slices {
        let overrun = permille(slices.overruns, slices.count);
        let blocked = slices.audio_wait_ns.unwrap_or(0);
        headroom = mean(&[
            remaining(overrun, FULL),
            remaining(
                slices.worst_ns.saturating_sub(budget),
                budget.saturating_mul(5),
            ),
            realtime.min(FULL),
            remaining(blocked, budget.saturating_mul(slices.count)),
        ]);
        metrics.extend([
            ("overrun_permille", overrun),
            ("slice_worst_ns", slices.worst_ns),
            ("audio_wait_ns", blocked),
        ]);
        metrics.extend(slices.p99_ns.map(|p99| ("slice_p99_ns", p99)));
    }
    metrics.insert("realtime_permille", realtime);
    if let Some(stretched) = guest.stretched_audio_periods {
        metrics.insert("stretched_audio_periods", stretched);
    }
    let mut cell = "unknown".to_owned();
    if let Some(pacing) = &report.pacing {
        cell = format!(
            "{}/{}",
            pacing.power_mode.map_or("default", mode_name),
            pacing.guard.name()
        );
        metrics.insert(
            "spin_per_frame_ns",
            pacing.guest_spin_per_frame_ns.unwrap_or(0)
                + pacing.present_spin_per_frame_ns.unwrap_or(0),
        );
    }
    Ok(Run {
        log: log.to_owned(),
        title: guest.title.clone(),
        cell,
        scores: Scores {
            cadence,
            headroom,
            combined: if failures.is_empty() {
                mean(&[cadence, headroom])
            } else {
                0
            },
        },
        failures,
        metrics,
        work: Work {
            system,
            title: guest.title,
            region: guest.region,
            frames: guest.frames,
            retired: guest.instructions,
            // Less than one drawing step in ten frames is still a blank screen.
            blank: guest.drawn.saturating_mul(10) < guest.frames.max(1),
            budget_ns: budget,
        },
        limited: report.verdict(Spike::SliceOverrun) == Some(true) || realtime < REAL_TIME_PERMILLE,
        spin_budget_ns: report
            .pacing
            .as_ref()
            .map_or(0, |pacing| u64::from(pacing.spin_budget_us) * 1_000),
    })
}

fn trend(better: Better, material: u64, baseline: &[u64], candidate: &[u64]) -> Trend {
    if better == Better::Neither {
        return Trend::Informational;
    }
    let runs = baseline.len().min(candidate.len());
    if runs < SUSPECT_RUNS {
        return Trend::TooFewRuns;
    }
    let range = |values: &[u64]| {
        (
            values.iter().copied().min().unwrap_or(0),
            values.iter().copied().max().unwrap_or(0),
        )
    };
    let (base_low, base_high) = range(baseline);
    let (low, high) = range(candidate);
    if median(candidate).abs_diff(median(baseline)) < material {
        return Trend::Noise;
    }
    // Every run on one side must beat every run on the other.
    let worse = match (low > base_high, high < base_low) {
        (true, _) => better == Better::Lower,
        (_, true) => better == Better::Higher,
        _ => return Trend::Noise,
    };
    match (worse, runs >= CONFIRM_RUNS) {
        (true, true) => Trend::Regression,
        (true, false) => Trend::SuspectedRegression,
        (false, true) => Trend::Improvement,
        (false, false) => Trend::SuspectedImprovement,
    }
}

/// Spin is what makes a wake-up precise. A guard that removes some may cost that
/// much lateness and no more; the bound comes from the policy, not from a capture.
fn guard_cost(metric: &str, delta: i64, baseline: &[&Run], candidate: &[&Run]) -> bool {
    let budget = |runs: &[&Run]| runs.first().map_or(0, |run| run.spin_budget_ns);
    let removed = budget(baseline).saturating_sub(budget(candidate));
    matches!(metric, "p50_error_ns" | "p99_ns") && delta <= removed as i64
}

fn deltas(baseline: &[&Run], candidate: &[&Run], budget_ns: u64, guarded: bool) -> Vec<Delta> {
    METRICS
        .iter()
        .filter_map(|&(metric, better, material)| {
            let values = |runs: &[&Run]| -> Vec<u64> {
                runs.iter()
                    .filter_map(|run| run.metrics.get(metric).copied())
                    .collect()
            };
            let (before, after) = (values(baseline), values(candidate));
            if before.is_empty() || after.is_empty() {
                return None;
            }
            let material = match material {
                Material::Time => budget_ns / 100,
                Material::Permille(limit) => limit,
            };
            let (from, to) = (median(&before), median(&after));
            let delta = to as i64 - from as i64;
            let trend = match trend(better, material, &before, &after) {
                Trend::Regression | Trend::SuspectedRegression
                    if guarded && guard_cost(metric, delta, baseline, candidate) =>
                {
                    Trend::GuardCost
                }
                trend => trend,
            };
            Some(Delta {
                metric,
                baseline: from,
                candidate: to,
                delta,
                trend,
            })
        })
        .collect()
}

/// Takes `(name, text)` pairs. The result does not depend on their order.
pub fn compare(logs: &[(String, String)]) -> Summary {
    compare_with(SYSTEMS, logs)
}

pub fn compare_with(systems: &[&dyn GuestSystem], logs: &[(String, String)]) -> Summary {
    let mut logs: Vec<_> = logs.iter().collect();
    logs.sort();
    let baseline = mode_name(Profile::default());
    let mut runs = Vec::new();
    let mut ignored = Vec::new();
    for (name, text) in logs {
        match score(systems, name, text) {
            Ok(run) => runs.push(run),
            Err(reason) => ignored.push((name.clone(), reason)),
        }
    }

    let mut groups: BTreeMap<&Work, BTreeMap<&str, Vec<&Run>>> = BTreeMap::new();
    for run in &runs {
        groups
            .entry(&run.work)
            .or_default()
            .entry(&run.cell)
            .or_default()
            .push(run);
    }
    let mut workloads = Vec::new();
    let mut comparisons = Vec::new();
    let mut missing = Vec::new();
    for (work, cells) in &groups {
        for (&cell, candidate) in cells {
            // A guard is judged against its own mode, a mode against the default.
            let against = match cell.split_once('/') {
                Some((mode, guard)) if guard != "clear" => format!("{mode}/clear"),
                _ => format!("{baseline}/clear"),
            };
            if let Some(base) = cells.get(against.as_str()).filter(|_| cell != against) {
                let guarded = !cell.ends_with("/clear");
                comparisons.push(Comparison {
                    system: work.system,
                    title: work.title.clone(),
                    cell: cell.to_owned(),
                    against,
                    deltas: deltas(base, candidate, work.budget_ns, guarded),
                });
            }
        }
        if !work.blank {
            missing.extend(
                MODES
                    .iter()
                    .map(|mode| mode_name(*mode))
                    .filter(|mode| !cells.contains_key(format!("{mode}/clear").as_str()))
                    .map(|mode| format!("{}: {mode}", work.title)),
            );
        }
        let cells: Vec<_> = cells
            .iter()
            .map(|(cell, runs)| {
                let part = |pick: fn(&Scores) -> u64| {
                    median(&runs.iter().map(|run| pick(&run.scores)).collect::<Vec<_>>())
                };
                Cell {
                    cell: (*cell).to_owned(),
                    runs: runs.len(),
                    scores: Scores {
                        cadence: part(|scores| scores.cadence),
                        headroom: part(|scores| scores.headroom),
                        combined: part(|scores| scores.combined),
                    },
                }
            })
            .collect();
        workloads.push(Workload {
            system: work.system,
            title: work.title.clone(),
            region: work.region.clone(),
            frames: work.frames,
            instructions: work.retired,
            blank: work.blank,
            score: cells
                .iter()
                .map(|cell| cell.scores.combined)
                .min()
                .filter(|_| !work.blank),
            cells,
        });
    }

    let weakest = workloads
        .iter()
        .filter(|workload| workload.score.is_some())
        .min_by_key(|workload| workload.score);
    let mut titles: Vec<_> = workloads
        .iter()
        .filter(|workload| !workload.blank)
        .map(|workload| (workload.system, workload.title.as_str()))
        .collect();
    titles.dedup();
    let found = |trend: Trend| {
        comparisons
            .iter()
            .flat_map(|comparison| &comparison.deltas)
            .any(|delta| delta.trend == trend)
    };
    let verdict = if runs.iter().any(|run| !run.failures.is_empty()) {
        Verdict::Fail
    } else if titles.len() < MIN_TITLES || !missing.is_empty() {
        Verdict::Incomplete
    } else if found(Trend::Regression) {
        Verdict::Regressed
    } else if found(Trend::SuspectedRegression) {
        Verdict::Unconfirmed
    } else if runs.iter().any(|run| run.limited && !run.work.blank) {
        Verdict::Limited
    } else {
        Verdict::Pass
    };
    let system_score = weakest.and_then(|workload| workload.score);
    let weakest = weakest.map(|workload| workload.title.clone());
    Summary {
        schema: 1,
        verdict,
        system_score,
        weakest,
        baseline,
        missing,
        workloads,
        comparisons,
        runs,
        ignored,
    }
}
