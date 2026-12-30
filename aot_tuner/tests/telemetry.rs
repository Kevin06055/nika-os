//! Spike metrics, live and from the PS1 player's own output.

use aot_tuner::pace::Guard;
use aot_tuner::planner::Profile;
use aot_tuner::power::LimiterOwner;
use aot_tuner::telemetry::{
    ps1_player_log, AudioStats, Cadence, Recorder, Sample, Source, Spike, ThreadRole,
};
use serde_json::Value as Json;
use std::path::Path;
use std::process::{Command, Output};

/// Written by hand from the format strings in `ps1_player_main.cpp` and
/// `ps1_verification.cpp`; not captured from a run.
const VERIFIED: &str = include_str!("fixtures/ps1-player-verify-synthetic.txt");
const PLAIN: &str = include_str!("fixtures/ps1-player-plain-synthetic.txt");
const PACED: &str = include_str!("fixtures/ps1-player-paced-default.txt");
const BATTERY: &str = include_str!("fixtures/ps1-player-paced-battery.txt");
const HEADLESS: &str = include_str!("fixtures/ps1-player-headless.txt");

#[test]
fn cadence_is_an_exact_ratio() {
    assert_eq!(Cadence::NTSC.period_ns(), 16_683_333);
    assert_eq!(Cadence::PAL.period_ns(), 20_000_000);
    assert_eq!(Cadence::new(0, 1), None);
    assert_eq!(Cadence::new(60, 0), None);
}

#[test]
fn nothing_recorded_means_nothing_judged() {
    let report = Recorder::new(Cadence::PAL).report();
    assert!(report.spikes.is_empty());
    assert_eq!(
        report.unmeasured.iter().copied().collect::<Vec<_>>(),
        [
            Spike::FrameDelta,
            Spike::FrameOutlier,
            Spike::SliceOverrun,
            Spike::AudioUnderrun
        ]
    );
    assert!(report.roles.is_empty());
}

#[test]
fn a_single_long_frame_is_an_outlier_and_a_delta() {
    let mut recorder = Recorder::new(Cadence::PAL);
    let mut now = 5;
    recorder.record(Sample::Present { at_ns: now });
    for interval in [20, 20, 150, 20] {
        now += interval * 1_000_000;
        recorder.record(Sample::Present { at_ns: now });
    }
    let report = recorder.report();
    let frames = report.frames.as_ref().unwrap();
    assert_eq!(frames.intervals, 4);
    assert_eq!(frames.p50_ns, Some(20_000_000));
    assert_eq!(frames.p99_ns, 150_000_000);
    assert_eq!(frames.max_ns, 150_000_000);
    assert_eq!(frames.max_delta_ns, Some(130_000_000));
    assert!(report.spikes.contains(&Spike::FrameOutlier));
    assert!(report.spikes.contains(&Spike::FrameDelta));
    assert_eq!(
        report.roles.iter().collect::<Vec<_>>(),
        [&ThreadRole::Presenter]
    );
}

#[test]
fn a_pause_is_not_a_spike() {
    let mut recorder = Recorder::new(Cadence::PAL);
    for at_ns in [0, 20_000_000, 40_000_000] {
        recorder.record(Sample::Present { at_ns });
    }
    recorder.record(Sample::Discontinuity);
    for at_ns in [9_000_000_000, 9_020_000_000, 9_040_000_000] {
        recorder.record(Sample::Present { at_ns });
    }
    let report = recorder.report();
    assert_eq!(report.frames.unwrap().intervals, 4);
    assert!(report.spikes.is_empty());
}

#[test]
fn slices_and_audio_are_judged_on_their_own_threads() {
    let mut recorder = Recorder::new(Cadence::NTSC);
    for busy_ns in [9_000_000, 16_683_333, 16_683_334] {
        recorder.record(Sample::Slice { busy_ns });
    }
    // Counters are cumulative, so the newest sample stands.
    for source_underruns in [0, 2] {
        recorder.record(Sample::Audio(AudioStats {
            source_underruns,
            ..AudioStats::default()
        }));
    }
    let report = recorder.report();
    let slices = report.slices.as_ref().unwrap();
    assert_eq!((slices.count, slices.overruns), (3, 1));
    assert_eq!(slices.worst_ns, 16_683_334);
    assert_eq!(report.audio.unwrap().source_underruns, 2);
    assert!(report.spikes.contains(&Spike::SliceOverrun));
    assert!(report.spikes.contains(&Spike::AudioUnderrun));
    assert!(report.unmeasured.contains(&Spike::FrameOutlier));
}

#[test]
fn samples_have_a_wire_form_for_the_player() {
    let sample: Sample = serde_json::from_str(r#"{"slice":{"busy_ns":7}}"#).unwrap();
    assert_eq!(sample, Sample::Slice { busy_ns: 7 });
    assert!(serde_json::from_str::<Sample>(r#"{"vulkan_present":{"at_ns":7}}"#).is_err());
}

#[test]
fn the_verification_line_supplies_frames_and_audio_but_no_slices() {
    let report = ps1_player_log(VERIFIED).unwrap();
    assert_eq!(report.source, Source::Ps1PlayerLog);
    assert_eq!(report.frame_budget_ns, Some(16_683_300));
    let frames = report.frames.as_ref().unwrap();
    assert_eq!(frames.intervals, 3_599);
    assert_eq!(frames.p99_ns, 31_250_000);
    assert_eq!(frames.rms_delta_ns, Some(2_000_000));
    assert_eq!(report.missed_presents, Some(4));
    assert_eq!(report.guest_realtime_permille, Some(998));
    assert_eq!(report.audio.as_ref().unwrap().device_underruns, 1);
    assert_eq!(
        report.spikes.iter().copied().collect::<Vec<_>>(),
        [Spike::FrameOutlier, Spike::AudioUnderrun]
    );
    // Players before the slice line publish no guest timing.
    assert_eq!(report.slices, None);
    assert_eq!(
        report.unmeasured.iter().copied().collect::<Vec<_>>(),
        [Spike::SliceOverrun]
    );
    assert!(!report.roles.contains(&ThreadRole::Guest));
}

#[test]
fn the_plain_output_is_enough_for_outliers_and_disabled_audio_is_unknown() {
    let report = ps1_player_log(PLAIN).unwrap();
    assert_eq!(report.frame_budget_ns, Some(20_000_000));
    assert_eq!(report.frames.as_ref().unwrap().rms_delta_ns, None);
    assert!(report.spikes.is_empty());
    assert_eq!(report.audio, None);
    assert_eq!(
        report.unmeasured.iter().copied().collect::<Vec<_>>(),
        [Spike::FrameDelta, Spike::SliceOverrun, Spike::AudioUnderrun]
    );
}

#[test]
fn an_unpaced_run_is_not_judged_for_pacing() {
    let unpaced = VERIFIED.replace("mode=live", "mode=unpaced");
    let report = ps1_player_log(&unpaced).unwrap();
    assert!(report.unmeasured.contains(&Spike::FrameOutlier));
    assert!(report.unmeasured.contains(&Spike::FrameDelta));
    assert!(report.spikes.contains(&Spike::AudioUnderrun));
    assert!(ps1_player_log("no telemetry here\n").is_none());
}

#[test]
fn the_slice_line_measures_guest_work_apart_from_audio_waits() {
    let report = ps1_player_log(PACED).unwrap();
    let slices = report.slices.as_ref().unwrap();
    assert_eq!((slices.count, slices.overruns), (250, 243));
    assert_eq!(slices.p99_ns, Some(25_822_900));
    assert_eq!(slices.worst_ns, 27_467_600);
    // Blocked time is reported beside the work, not inside it.
    assert_eq!(slices.audio_wait_ns, Some(2_732_300));
    assert!(report.roles.contains(&ThreadRole::Guest));
    assert_eq!(report.verdict(Spike::SliceOverrun), Some(true));
    assert!(report.unmeasured.is_empty());

    // A long wait does not turn work that fits into an overrun.
    let waiting = PACED
        .replace("overruns=243", "overruns=0")
        .replace("audio_wait_ms=2.7323", "audio_wait_ms=9000.0");
    let report = ps1_player_log(&waiting).unwrap();
    assert_eq!(report.verdict(Spike::SliceOverrun), Some(false));
    assert_eq!(report.slices.unwrap().audio_wait_ns, Some(9_000_000_000));
}

#[test]
fn an_uncapped_run_shows_slices_without_clearing_them() {
    // Headless frames run a fixed step count, not a frame of console time.
    let report = ps1_player_log(HEADLESS).unwrap();
    assert!(!report.paced);
    assert_eq!(report.frame_budget_ns, Some(20_000_000));
    let slices = report.slices.as_ref().unwrap();
    assert_eq!((slices.count, slices.overruns), (60, 0));
    assert_eq!(report.verdict(Spike::SliceOverrun), None);
    assert_eq!(report.pacing, None);
}

#[test]
fn a_malformed_slice_line_is_not_a_measurement() {
    for (from, to) in [
        ("overruns=243", "overruns=251"),
        ("overruns=243", "overruns=unavailable"),
        ("unit=guest_frame", "unit=cpu_slice"),
        (" count=250", " count=0"),
        ("max_ms=27.4676 audio", "max_ms=nan audio"),
    ] {
        let report = ps1_player_log(&PACED.replace(from, to)).unwrap();
        assert_eq!(report.slices, None, "{to}");
        assert_eq!(report.verdict(Spike::SliceOverrun), None, "{to}");
    }
}

#[test]
fn the_pacing_line_sets_the_budget_against_the_spin() {
    let pacing = ps1_player_log(PACED).unwrap().pacing.unwrap();
    assert_eq!(pacing.limiter_owner, LimiterOwner::GuestRuntime);
    assert_eq!((pacing.power_mode, pacing.guard), (None, Guard::Clear));
    assert_eq!(
        (pacing.spin_budget_us, pacing.max_sleep_us),
        (700, Some(3_000))
    );
    assert_eq!(
        (pacing.guest_spin_ns, pacing.present_spin_ns),
        (0, 17_160_400)
    );
    // 17.16 ms over 277 presented frames.
    assert_eq!(pacing.present_spin_per_frame_ns, Some(61_950));
    assert_eq!(pacing.overspent, Some(false));
    // The standalone budget is the player's own.
    assert_eq!(pacing.matches_policy, None);

    let pacing = ps1_player_log(BATTERY).unwrap().pacing.unwrap();
    assert_eq!(pacing.power_mode, Some(Profile::Battery));
    assert_eq!((pacing.spin_budget_us, pacing.max_sleep_us), (0, None));
    assert_eq!(pacing.overspent, Some(false));
    assert_eq!(pacing.matches_policy, Some(true));
}

#[test]
fn spin_beyond_the_budget_and_a_foreign_budget_are_flagged() {
    let pacing = |from: &str, to: &str| {
        assert!(BATTERY.contains(from), "{from}");
        ps1_player_log(&BATTERY.replace(from, to)).unwrap().pacing
    };
    let spun = pacing("present_spin_ms=0.0000", "present_spin_ms=0.5000").unwrap();
    assert_eq!(spun.overspent, Some(true));
    let foreign = pacing("spin_us=0", "spin_us=700").unwrap();
    assert_eq!(foreign.matches_policy, Some(false));
    let guarded = pacing(
        "power_mode=battery guard=clear spin_us=0 max_sleep_us=none",
        "power_mode=performance guard=downgrade spin_us=250 max_sleep_us=4000",
    )
    .unwrap();
    assert_eq!(guarded.guard, Guard::Downgrade);
    assert_eq!(guarded.matches_policy, Some(true));
    for (from, to) in [
        ("power_mode=battery", "power_mode=turbo"),
        ("guard=clear", "guard=off"),
        ("max_sleep_us=none", "max_sleep_us=soon"),
    ] {
        assert_eq!(pacing(from, to), None, "{to}");
    }
}

fn run(args: &[&str], file: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(args)
        .arg(file)
        .output()
        .unwrap()
}

#[test]
fn the_cli_reports_spikes_from_a_player_log() {
    let temp = tempfile::tempdir().unwrap();
    let log = temp.path().join("player.log");
    std::fs::write(&log, VERIFIED).unwrap();
    let output = run(&["pace-report", "--ps1-log"], &log);
    assert!(output.status.success());
    let report: Json = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["source"], "ps1_player_log");
    assert_eq!(report["spikes"][0], "frame_outlier");
    assert_eq!(report["slices"], Json::Null);
    std::fs::write(&log, PACED).unwrap();
    let output = run(&["pace-report", "--ps1-log"], &log);
    let report: Json = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["spikes"], serde_json::json!(["slice_overrun"]));
    assert_eq!(report["pacing"]["limiter_owner"], "guest_runtime");
    std::fs::write(&log, "nothing").unwrap();
    assert!(!run(&["pace-report", "--ps1-log"], &log).status.success());
}
