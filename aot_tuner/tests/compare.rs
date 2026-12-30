//! Scores for a set of player logs. Every log here is generated; captures of real
//! games stay out of the repository.

use aot_tuner::compare::{compare, compare_with, Failure, Ignored, Summary, Trend, Verdict};
use aot_tuner::pace::Guard;
use aot_tuner::planner::Profile;
use aot_tuner::power::{policy, BASELINE};
use aot_tuner::system::{GuestRun, GuestSystem, Ps1};
use serde_json::Value as Json;
use std::process::Command;

#[derive(Clone)]
struct Log {
    title: &'static str,
    mode: &'static str,
    guard: &'static str,
    budget: &'static str,
    spin_ms: f64,
    p99_ms: f64,
    overruns: u64,
    realtime: f64,
    repeated: u64,
    underruns: u64,
    primitives: u64,
    retired: u64,
}

const GOOD: Log = Log {
    title: "first_game",
    mode: "balanced",
    guard: "clear",
    budget: "spin_us=250 max_sleep_us=4000",
    spin_ms: 3.0,
    p99_ms: 21.0,
    overruns: 0,
    realtime: 1.0,
    repeated: 0,
    underruns: 0,
    primitives: 9_000,
    retired: 1_000_000,
};

impl Log {
    fn mode(mut self, mode: &'static str) -> Self {
        self.mode = mode;
        self.budget = match mode {
            "battery" => "spin_us=0 max_sleep_us=none",
            "balanced" => "spin_us=250 max_sleep_us=4000",
            _ => "spin_us=700 max_sleep_us=2000",
        };
        if mode == "battery" {
            self.spin_ms = 0.0;
        }
        self
    }

    fn text(&self) -> String {
        let Self {
            title,
            mode,
            guard,
            budget,
            spin_ms,
            p99_ms,
            overruns,
            realtime,
            repeated,
            underruns,
            primitives,
            retired,
        } = self;
        // PowerShell writes a byte-order mark before the first tag.
        format!(
            "\u{feff}[NIKA-DISC-RESOLVER] cache=hit slug={title} resolved=\"x\"
[NIKA-PS1-PLAYER] backend=win32 region=SCEE discs=1 pace=50Hz
[NIKA-PS1-PRESENT] intervals=300 p99_ms={p99_ms} max_ms=25 guest_realtime_ratio={realtime} repeated={repeated} missed=0
[NIKA-PS1-PACING] limiter_owner=guest_runtime power_mode={mode} guard={guard} {budget} guest_spin_ms=0.0 present_spin_ms={spin_ms}
[NIKA-PS1-SLICE] unit=guest_frame count=300 overruns={overruns} budget_ms=20.0 p99_ms=18.0 max_ms=19.0 audio_wait_ms=2.0
[NIKA-PS1-AUDIO] backend=winmm underruns={underruns} device_underruns=0 device_errors=0 stretched_periods=7
[NIKA-PS1-PLAYER] backend=win32 frames=300 retired={retired} mdec=0 gpu_prim={primitives}
[NIKA-PS1-VERIFY] mode=live regional_budget_ms=20.0 intervals=300 p50_ms=20.0 p99_ms={p99_ms} max_ms=25.0 delta_variance_ns2=1000000000000 jitter_avg_ns=500000 jitter_max_ns=3000000 source_underruns={underruns} device_underruns=0 device_errors=0
"
        )
    }
}

/// Enough runs to settle a difference.
const RUNS: usize = 5;

/// `RUNS` runs of every mode, each adjusted by `change`.
fn set(title: &'static str, change: impl Fn(&mut Log)) -> Vec<Log> {
    let mut logs = Vec::new();
    for mode in ["battery", "balanced", "performance"] {
        for _ in 0..RUNS {
            let mut log = Log { title, ..GOOD }.mode(mode);
            change(&mut log);
            logs.push(log);
        }
    }
    logs
}

fn summarize(logs: &[Log]) -> Summary {
    let named: Vec<_> = logs
        .iter()
        .enumerate()
        .map(|(index, log)| (format!("{index:02}.log"), log.text()))
        .collect();
    compare(&named)
}

fn two_titles(change: impl Fn(&mut Log)) -> Vec<Log> {
    let mut logs = set("first_game", |_| {});
    logs.extend(set("second_game", change));
    logs
}

#[test]
fn the_defaults_are_balanced_clear_and_fail_safe() {
    assert_eq!(Profile::default(), Profile::Balanced);
    assert_eq!(policy(Profile::default()), BASELINE);
    assert_eq!(Guard::reported(None), Guard::Clear);
    assert_eq!(Guard::reported(Some("clear")), Guard::Clear);
    assert_eq!(Guard::reported(Some(" Downgrade ")), Guard::Downgrade);
    // An unreadable guard still says that something is contested.
    for unknown in ["", "off", "surprise"] {
        assert_eq!(Guard::reported(Some(unknown)), Guard::Yield, "{unknown:?}");
    }
}

#[test]
fn a_complete_clean_set_passes() {
    let summary = summarize(&two_titles(|_| {}));
    assert_eq!(summary.verdict, Verdict::Pass);
    assert_eq!(summary.baseline, "balanced");
    assert_eq!(summary.workloads.len(), 2);
    assert!(summary.system_score.unwrap() > 900);
    assert!(summary.missing.is_empty() && summary.ignored.is_empty());
    for workload in &summary.workloads {
        assert_eq!(workload.cells.len(), 3);
        assert!(workload.cells.iter().all(|cell| cell.runs == RUNS));
    }
}

#[test]
fn the_weakest_title_sets_the_system_score() {
    let summary = summarize(&two_titles(|log| {
        log.overruns = 270;
        log.realtime = 0.7;
        log.repeated = 90;
    }));
    // The heavy guest is a limit on headroom, not a pacing failure.
    assert_eq!(summary.verdict, Verdict::Limited);
    assert_eq!(summary.weakest.as_deref(), Some("second_game"));
    let worst = summary
        .workloads
        .iter()
        .map(|workload| workload.score.unwrap())
        .min();
    assert_eq!(summary.system_score, worst);
    assert!(summary.system_score.unwrap() < 850);
}

#[test]
fn one_title_or_a_missing_mode_is_incomplete() {
    let summary = summarize(&set("only_game", |_| {}));
    assert_eq!(summary.verdict, Verdict::Incomplete);
    let without_battery: Vec<_> = two_titles(|_| {})
        .into_iter()
        .filter(|log| log.title != "second_game" || log.mode != "battery")
        .collect();
    let summary = summarize(&without_battery);
    assert_eq!(summary.verdict, Verdict::Incomplete);
    assert_eq!(summary.missing, ["second_game: battery"]);
}

#[test]
fn a_blank_screen_does_not_count_as_a_title() {
    let summary = summarize(&two_titles(|log| log.primitives = 1));
    assert_eq!(summary.verdict, Verdict::Incomplete);
    let blank = &summary.workloads[1];
    assert!(blank.blank);
    assert_eq!(blank.score, None);
    assert_eq!(summary.weakest.as_deref(), Some("first_game"));
}

#[test]
fn a_broken_gate_fails_the_set_and_zeroes_the_run() {
    type Break = fn(&mut Log);
    let cases: [(Break, Failure); 4] = [
        (
            |log| log.budget = "spin_us=900 max_sleep_us=1000",
            Failure::PolicyMismatch,
        ),
        (|log| log.spin_ms = 500.0, Failure::Overspent),
        (|log| log.underruns = 1, Failure::AudioErrors),
        (|log| log.mode = "default", Failure::NoPolicy),
    ];
    for (change, failure) in cases {
        let mut logs = two_titles(|_| {});
        let broken = logs
            .iter_mut()
            .find(|log| log.mode == "performance")
            .unwrap();
        change(broken);
        let summary = summarize(&logs);
        assert_eq!(summary.verdict, Verdict::Fail, "{failure:?}");
        let run = summary
            .runs
            .iter()
            .find(|run| !run.failures.is_empty())
            .unwrap();
        assert!(run.failures.contains(&failure), "{:?}", run.failures);
        assert_eq!(run.scores.combined, 0);
    }
}

#[test]
fn an_unmeasured_field_fails_instead_of_passing_silently() {
    let logs = two_titles(|_| {});
    let mut named: Vec<_> = logs
        .iter()
        .enumerate()
        .map(|(index, log)| (format!("{index:02}.log"), log.text()))
        .collect();
    named[0].1 = named[0].1.replace("[NIKA-PS1-SLICE]", "[NIKA-PS1-OTHER]");
    let summary = compare(&named);
    assert_eq!(summary.verdict, Verdict::Fail);
    assert!(summary.runs[0].failures.contains(&Failure::Unmeasured));
}

#[test]
fn a_repeated_material_loss_against_the_baseline_is_a_regression() {
    let summary = summarize(&two_titles(|log| {
        if log.mode == "battery" {
            log.p99_ms = 23.5;
        }
    }));
    assert_eq!(summary.verdict, Verdict::Regressed);
    let regressions: Vec<_> = summary
        .comparisons
        .iter()
        .flat_map(|comparison| {
            comparison
                .deltas
                .iter()
                .filter(|delta| delta.trend == Trend::Regression)
                .map(move |delta| (comparison, delta))
        })
        .collect();
    let [(comparison, delta)] = regressions[..] else {
        panic!("{regressions:?}");
    };
    assert_eq!(comparison.title, "second_game");
    assert_eq!(comparison.cell, "battery/clear");
    assert_eq!(comparison.against, "balanced/clear");
    assert_eq!((delta.metric, delta.delta), ("p99_ns", 2_500_000));
}

#[test]
fn a_loss_seen_in_too_few_runs_is_only_suspected() {
    // Four runs a side separate by chance too often to call it.
    let logs = two_titles(|log| {
        if log.mode == "battery" {
            log.p99_ms = 23.5;
        }
    });
    let fewer: Vec<_> = logs
        .iter()
        .enumerate()
        .filter(|(index, _)| index % RUNS != 0)
        .map(|(_, log)| log.clone())
        .collect();
    let summary = summarize(&fewer);
    assert_eq!(summary.verdict, Verdict::Unconfirmed);
    let trends: Vec<_> = summary
        .comparisons
        .iter()
        .flat_map(|comparison| &comparison.deltas)
        .filter(|delta| delta.metric == "p99_ns")
        .map(|delta| delta.trend)
        .collect();
    assert!(trends.contains(&Trend::SuspectedRegression), "{trends:?}");
    assert!(!trends.contains(&Trend::Regression));
}

#[test]
fn overlapping_small_or_unrepeated_differences_are_not_regressions() {
    let trend = |logs: &[Log], metric: &str| {
        summarize(logs)
            .comparisons
            .iter()
            .find(|comparison| {
                comparison.title == "second_game" && comparison.cell == "battery/clear"
            })
            .and_then(|comparison| {
                comparison
                    .deltas
                    .iter()
                    .find(|delta| delta.metric == metric)
            })
            .unwrap()
            .trend
    };
    let first = 3 * RUNS;
    // One slow run among several overlaps the baseline.
    let mut logs = two_titles(|_| {});
    logs[first].p99_ms = 27.0;
    assert_eq!(trend(&logs, "p99_ns"), Trend::Noise);
    // Consistent, but only 0.1 ms.
    let logs = two_titles(|log| {
        if log.mode == "battery" {
            log.p99_ms = 21.1;
        }
    });
    assert_eq!(trend(&logs, "p99_ns"), Trend::Noise);
    // Large, but seen once.
    let mut logs = two_titles(|_| {});
    logs.drain(first + 1..first + RUNS);
    logs[first].p99_ms = 27.0;
    assert_eq!(trend(&logs, "p99_ns"), Trend::TooFewRuns);
}

#[test]
fn a_guard_is_compared_with_its_own_mode() {
    let mut logs = two_titles(|_| {});
    for _ in 0..RUNS {
        let mut log = GOOD.mode("performance");
        log.guard = "yield";
        log.budget = "spin_us=0 max_sleep_us=2000";
        log.spin_ms = 0.0;
        logs.push(log);
    }
    let summary = summarize(&logs);
    assert_eq!(summary.verdict, Verdict::Pass);
    let guarded = summary
        .comparisons
        .iter()
        .find(|comparison| comparison.cell == "performance/yield")
        .unwrap();
    assert_eq!(guarded.against, "performance/clear");
}

fn guarded(p99_ms: f64) -> Summary {
    let mut logs = two_titles(|_| {});
    for title in ["first_game", "second_game"] {
        for _ in 0..RUNS {
            let mut log = Log { title, ..GOOD }.mode("performance");
            log.guard = "yield";
            log.budget = "spin_us=0 max_sleep_us=2000";
            log.spin_ms = 0.0;
            log.p99_ms = p99_ms;
            logs.push(log);
        }
    }
    summarize(&logs)
}

#[test]
fn a_guard_may_cost_up_to_the_spin_it_removes() {
    let p99 = |summary: &Summary| {
        summary
            .comparisons
            .iter()
            .find(|comparison| comparison.cell == "performance/yield")
            .and_then(|comparison| {
                comparison
                    .deltas
                    .iter()
                    .find(|delta| delta.metric == "p99_ns")
            })
            .unwrap()
            .trend
    };
    // Yield gives up 0.7 ms of spin, so 0.5 ms later is what it was asked for.
    let expected = guarded(21.5);
    assert_eq!(p99(&expected), Trend::GuardCost);
    assert_eq!(expected.verdict, Verdict::Pass);
    // Beyond that something else is wrong.
    let excessive = guarded(21.8);
    assert_eq!(p99(&excessive), Trend::Regression);
    assert_eq!(excessive.verdict, Verdict::Regressed);
}

/// Stands in for a console that is added later.
struct OtherConsole;

impl GuestSystem for OtherConsole {
    fn name(&self) -> &'static str {
        "other"
    }

    fn parse(&self, log: &str) -> Option<GuestRun> {
        Ps1.parse(log.strip_prefix("OTHER\n")?)
    }
}

#[test]
fn another_system_is_scored_without_changing_the_comparison() {
    let mut named: Vec<_> = set("same_name", |_| {})
        .iter()
        .enumerate()
        .map(|(index, log)| (format!("a{index:02}.log"), log.text()))
        .collect();
    let other: Vec<_> = named
        .iter()
        .map(|(name, text)| (name.replace('a', "b"), format!("OTHER\n{text}")))
        .collect();
    named.extend(other);
    let summary = compare_with(&[&OtherConsole, &Ps1], &named);
    // The same title on two consoles is two workloads, never one comparison.
    let systems: Vec<_> = summary
        .workloads
        .iter()
        .map(|workload| (workload.system, workload.cells.len()))
        .collect();
    assert_eq!(systems, [("other", 3), ("ps1", 3)]);
    assert_eq!(summary.verdict, Verdict::Pass);
}

#[test]
fn only_runs_that_did_the_same_work_are_compared() {
    let mut logs = two_titles(|_| {});
    for log in &mut logs[0..RUNS] {
        log.retired = 2_000_000;
    }
    let summary = summarize(&logs);
    assert_eq!(summary.workloads.len(), 3);
    assert!(summary
        .comparisons
        .iter()
        .all(|comparison| comparison.title != "first_game" || comparison.cell != "battery/clear"));
    assert_eq!(summary.verdict, Verdict::Incomplete);
}

#[test]
fn logs_that_cannot_be_scored_are_listed_with_a_reason() {
    let mut named = vec![
        ("empty.log".to_owned(), "nothing here".to_owned()),
        (
            "headless.log".to_owned(),
            include_str!("fixtures/ps1-player-headless.txt").to_owned(),
        ),
    ];
    let summary = compare(&named);
    assert_eq!(summary.verdict, Verdict::Incomplete);
    assert_eq!(summary.system_score, None);
    assert_eq!(
        summary.ignored,
        [
            ("empty.log".to_owned(), Ignored::NoTelemetry),
            ("headless.log".to_owned(), Ignored::Unpaced)
        ]
    );
    // Order of arrival does not change the summary.
    named.reverse();
    assert_eq!(
        serde_json::to_string(&compare(&named)).unwrap(),
        serde_json::to_string(&summary).unwrap()
    );
}

#[test]
fn the_cli_reads_a_directory_and_reports_no_paths() {
    let temp = tempfile::tempdir().unwrap();
    for (index, log) in two_titles(|_| {}).iter().enumerate() {
        std::fs::write(temp.path().join(format!("{index:02}.log")), log.text()).unwrap();
    }
    std::fs::write(temp.path().join("notes.md"), "not a log").unwrap();
    let run = |argument: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
            .arg("pace-compare")
            .arg(argument)
            .output()
            .unwrap()
    };
    let output = run(temp.path());
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let summary: Json = serde_json::from_str(&text).unwrap();
    assert_eq!(summary["verdict"], "pass");
    assert_eq!(summary["runs"].as_array().unwrap().len(), 6 * RUNS);
    assert!(!text.contains(&*temp.path().file_name().unwrap().to_string_lossy()));

    // A failed gate is an exit code too, with the summary still printed.
    let broken = Log {
        underruns: 3,
        ..GOOD
    };
    std::fs::write(temp.path().join("99.log"), broken.text()).unwrap();
    let output = run(temp.path());
    assert!(!output.status.success());
    let summary: Json = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["verdict"], "fail");
}
