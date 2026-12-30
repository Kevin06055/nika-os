//! External owners of power controls are yielded to, recorded, and reported.

use aot_tuner::calibration::{Calibration, Metrics, Source};
use aot_tuner::fastplan::PreparedSwitch;
use aot_tuner::fingerprint::{Evidence, Fingerprint, FingerprintHashes, Hash};
use aot_tuner::kernel::{FsBackend, Skip, Target, Value};
use aot_tuner::pace::Guard;
use aot_tuner::planner::Profile;
use aot_tuner::profile::{compile, Artifact, Snapshot, Workload};
use aot_tuner::runtime::{Cause, Error, Report, Runtime};
use aot_tuner::transaction::{CrashPoint, Fault, State};
use std::fs;
use std::path::Path;

const GOVERNOR: &str = "sys/devices/system/cpu/cpufreq/policy0/scaling_governor";
const SWAPPINESS: &str = "proc/sys/vm/swappiness";
const DAEMON: &str = "proc/812/comm";

fn files(root: &Path, attributes: &[(&str, &str)]) {
    for (path, value) in attributes {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{value}\n")).unwrap();
    }
}

fn fixture(root: &Path) -> FsBackend {
    files(
        root,
        &[
            (
                "sys/devices/system/cpu/cpufreq/policy0/scaling_driver",
                "acpi-cpufreq",
            ),
            (
                "sys/devices/system/cpu/cpufreq/policy0/scaling_available_governors",
                "performance powersave schedutil",
            ),
            (GOVERNOR, "powersave"),
            (SWAPPINESS, "42"),
        ],
    );
    FsBackend::fixture(root).unwrap()
}

fn nvidia_gpu(root: &Path) {
    let name = if cfg!(windows) {
        "0000_01_00.0"
    } else {
        "0000:01:00.0"
    };
    files(
        &root.join("sys/bus/pci/devices").join(name),
        &[
            ("class", "0x030000"),
            ("vendor", "0x10de"),
            ("device", "0x2704"),
            ("power/control", "auto"),
        ],
    );
}

fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap().trim().into()
}

fn journal(root: &Path) -> String {
    fs::read_to_string(root.join(".aot-tune/runtime.wal")).unwrap()
}

// The open runtime locks the journal, so only its metadata is readable.
fn journal_length(root: &Path) -> u64 {
    fs::metadata(root.join(".aot-tune/runtime.wal"))
        .unwrap()
        .len()
}

fn hashes() -> FingerprintHashes {
    Fingerprint::new(Evidence::default()).hashes().unwrap()
}

fn performance(backend: &FsBackend) -> Artifact {
    compile(backend, hashes(), Profile::Performance).unwrap()
}

fn calibrated(backend: &FsBackend, profile: Profile) -> Artifact {
    let snapshot = Snapshot::capture(backend);
    let calibration = Calibration::new(
        hashes().h_hw,
        Source::Fixture,
        snapshot.topology().map(Hash::of).transpose().unwrap(),
        Metrics {
            memory_mib_per_second: Some(8500),
            ..Metrics::default()
        },
    )
    .unwrap();
    snapshot
        .compile_with(hashes(), profile, Workload::General, Some(&calibration))
        .unwrap()
}

fn apply(runtime: &mut Runtime, backend: &mut FsBackend, artifact: &Artifact) -> Report {
    let hash = artifact.validated_hash().unwrap();
    runtime.apply(backend, artifact, hash, Fault::None).unwrap()
}

fn cause_of(report: &Report, predicate: fn(Target) -> bool) -> Option<&Cause> {
    report
        .contested
        .iter()
        .find(|entry| predicate(entry.target))
        .map(|entry| &entry.cause)
}

fn is_cpu(target: Target) -> bool {
    matches!(target, Target::CpuPolicy { .. })
}

fn is_gpu(target: Target) -> bool {
    matches!(target, Target::GpuRuntimePm { .. })
}

#[test]
fn a_power_daemon_keeps_its_controls_and_is_recorded() {
    for comm in ["power-profiles-", "tuned-ppd", "tuned"] {
        let temp = tempfile::tempdir().unwrap();
        let mut backend = fixture(temp.path());
        files(temp.path(), &[(DAEMON, comm)]);
        let artifact = performance(&backend);
        let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
        let report = apply(&mut runtime, &mut backend, &artifact);

        assert_eq!(report.state, State::Contested, "{comm}");
        assert_eq!(report.pacing_guard, Guard::Downgrade);
        assert_eq!(
            serde_json::to_value(&report).unwrap()["pacing_guard"],
            "downgrade"
        );
        assert!(report.partial);
        assert_eq!(cause_of(&report, is_cpu), Some(&Cause::Daemon(comm.into())));
        assert_eq!(read(temp.path(), GOVERNOR), "powersave");
        assert_eq!(read(temp.path(), SWAPPINESS), "20");
        drop(runtime);
        assert!(journal(temp.path()).contains(r#""contested""#));
    }
}

#[test]
fn nvidia_powerd_contests_only_the_nvidia_gpu() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    nvidia_gpu(temp.path());
    files(temp.path(), &[(DAEMON, "nvidia-powerd")]);
    let artifact = performance(&backend);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    let report = apply(&mut runtime, &mut backend, &artifact);

    assert_eq!(
        cause_of(&report, is_gpu),
        Some(&Cause::Daemon("nvidia-powerd".into()))
    );
    assert_eq!(cause_of(&report, is_cpu), None);
    assert_eq!(report.pacing_guard, Guard::Clear);
    assert!(serde_json::to_value(&report)
        .unwrap()
        .get("pacing_guard")
        .is_none());
    assert_eq!(read(temp.path(), GOVERNOR), "performance");
}

#[test]
fn governor_drift_is_released_and_stays_yielded_until_a_reviewed_apply() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    let artifact = calibrated(&backend, Profile::Performance);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    apply(&mut runtime, &mut backend, &artifact);
    let prepared = PreparedSwitch::prepare(&backend, artifact, hashes()).unwrap();

    files(temp.path(), &[(GOVERNOR, "schedutil")]);
    let report = runtime
        .switch_prepared(&mut backend, &prepared, Fault::None)
        .unwrap();
    assert_eq!(report.state, State::Contested);
    let entry = report.contested.iter().find(|e| is_cpu(e.target)).unwrap();
    assert_eq!(entry.cause, Cause::Drift);
    assert_eq!(report.pacing_guard, Guard::Yield);
    assert_eq!(entry.observed, Some(Value::single("schedutil")));
    assert_eq!(read(temp.path(), GOVERNOR), "schedutil");

    // The record survives a restart, and a matching value does not win it back.
    drop(runtime);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    files(temp.path(), &[(GOVERNOR, "performance")]);
    let length = journal_length(temp.path());
    let report = runtime
        .switch_prepared(&mut backend, &prepared, Fault::None)
        .unwrap();
    assert_eq!(report.state, State::Contested);
    assert!(report
        .skipped
        .iter()
        .any(|entry| is_cpu(entry.target) && entry.reason == Skip::Contested));
    assert_eq!(journal_length(temp.path()), length, "no duplicate records");

    files(temp.path(), &[(GOVERNOR, "schedutil")]);
    runtime.revert(&mut backend, Fault::None).unwrap();
    assert_eq!(read(temp.path(), GOVERNOR), "schedutil");

    let artifact = calibrated(&backend, Profile::Performance);
    let report = apply(&mut runtime, &mut backend, &artifact);
    assert_eq!(report.state, State::Committed);
    assert_eq!(read(temp.path(), GOVERNOR), "performance");
}

#[test]
fn a_marked_daemon_target_resumes_once_the_daemon_is_gone() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    let performance = calibrated(&backend, Profile::Performance);
    let balanced = calibrated(&backend, Profile::Balanced);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    apply(&mut runtime, &mut backend, &performance);
    runtime
        .approve_profile(&mut backend, &balanced, balanced.validated_hash().unwrap())
        .unwrap();
    let balanced = PreparedSwitch::prepare(&backend, balanced, hashes()).unwrap();

    files(temp.path(), &[(DAEMON, "tuned-ppd")]);
    let report = runtime
        .switch_prepared(&mut backend, &balanced, Fault::None)
        .unwrap();
    assert_eq!(report.state, State::Contested);
    assert_eq!(read(temp.path(), GOVERNOR), "performance");

    fs::remove_file(temp.path().join(DAEMON)).unwrap();
    let report = runtime
        .switch_prepared(&mut backend, &balanced, Fault::None)
        .unwrap();
    assert_eq!(report.state, State::Committed);
    assert_eq!(read(temp.path(), GOVERNOR), "schedutil");
}

fn interrupted_apply(root: &Path) {
    let mut backend = fixture(root);
    let artifact = performance(&backend);
    let hash = artifact.validated_hash().unwrap();
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    assert!(matches!(
        runtime.apply(
            &mut backend,
            &artifact,
            hash,
            Fault::Crash(CrashPoint::BeforeCommit)
        ),
        Err(Error::Interrupted(CrashPoint::BeforeCommit))
    ));
}

#[test]
fn recovery_keeps_a_foreign_write_instead_of_latching() {
    let temp = tempfile::tempdir().unwrap();
    interrupted_apply(temp.path());
    files(temp.path(), &[(GOVERNOR, "schedutil")]);

    let mut backend = FsBackend::fixture(temp.path()).unwrap();
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    let report = runtime.recover(&mut backend, Fault::None).unwrap();
    assert_eq!(report.state, State::Contested);
    assert_eq!(cause_of(&report, is_cpu), Some(&Cause::Drift));
    assert_eq!(read(temp.path(), GOVERNOR), "schedutil");
    assert_eq!(read(temp.path(), SWAPPINESS), "42");
    // Nothing is left pending.
    let report = runtime.recover(&mut backend, Fault::None).unwrap();
    assert_eq!(report.state, State::Discovered);
}

#[test]
fn recovery_does_not_overwrite_a_control_a_daemon_now_owns() {
    let temp = tempfile::tempdir().unwrap();
    interrupted_apply(temp.path());
    files(temp.path(), &[(DAEMON, "power-profiles-")]);

    let mut backend = FsBackend::fixture(temp.path()).unwrap();
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    let report = runtime.recover(&mut backend, Fault::None).unwrap();
    assert_eq!(report.state, State::Contested);
    assert_eq!(read(temp.path(), GOVERNOR), "performance");
    assert_eq!(read(temp.path(), SWAPPINESS), "42");
}

/// Bazzite's tuned writes these when the desktop selects Performance. That is
/// another owner, not damage, so an interrupted switch must still recover.
#[test]
fn memory_settings_changed_by_tuned_are_yielded() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut backend = fixture(root);
    let artifact = performance(&backend);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    apply(&mut runtime, &mut backend, &artifact);
    files(root, &[(SWAPPINESS, "10")]);
    let report = apply(&mut runtime, &mut backend, &artifact);
    assert_eq!(report.state, State::Contested);
    assert_eq!(
        cause_of(&report, |target| target == Target::Swappiness),
        Some(&Cause::Drift)
    );
    assert_eq!(report.pacing_guard, Guard::Clear);
    assert_eq!(read(root, SWAPPINESS), "10");
}

#[test]
fn a_crash_followed_by_a_tuned_write_still_recovers() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut backend = fixture(root);
    let artifact = performance(&backend);
    let hash = artifact.validated_hash().unwrap();
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    let crash = Fault::Crash(CrashPoint::BeforeCommit);
    assert!(matches!(
        runtime.apply(&mut backend, &artifact, hash, crash),
        Err(Error::Interrupted(_))
    ));
    drop(runtime);
    files(root, &[(SWAPPINESS, "10")]);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    let report = runtime.recover(&mut backend, Fault::None).unwrap();
    assert_eq!(report.state, State::Contested);
    assert_eq!(read(root, SWAPPINESS), "10");
    assert_eq!(read(root, GOVERNOR), "powersave");
}
