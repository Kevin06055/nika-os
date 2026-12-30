//! Spike metrics, live and from the PS1 player's own output.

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
    // The player publishes no per-slice timing.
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
    std::fs::write(&log, "nothing").unwrap();
    assert!(!run(&["pace-report", "--ps1-log"], &log).status.success());
}
