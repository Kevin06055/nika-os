//! A reboot resets kernel controls. The journal's boot ID tells that apart from
//! another owner changing them.

use aot_tuner::calibration::{Calibration, Metrics, Source};
use aot_tuner::fastplan::PreparedSwitch;
use aot_tuner::fingerprint::{Evidence, Fingerprint, FingerprintHashes, Hash};
use aot_tuner::kernel::{FsBackend, Target};
use aot_tuner::planner::Profile;
use aot_tuner::profile::{Artifact, Snapshot, Workload};
use aot_tuner::runtime::{Cause, Error, Report, Runtime};
use aot_tuner::transaction::{CrashPoint, Fault, State};
use std::fs;
use std::path::Path;

const GOVERNOR: &str = "sys/devices/system/cpu/cpufreq/policy0/scaling_governor";
const SWAPPINESS: &str = "proc/sys/vm/swappiness";
const BOOT_ID: &str = "proc/sys/kernel/random/boot_id";
const BOOT_A: &str = "11111111-1111-4111-8111-111111111111";
const BOOT_B: &str = "22222222-2222-4222-8222-222222222222";

fn files(root: &Path, attributes: &[(&str, &str)]) {
    for (path, value) in attributes {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{value}\n")).unwrap();
    }
}

fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap().trim().into()
}

/// Boot defaults, as the kernel would restore them.
fn defaults(root: &Path) {
    files(root, &[(GOVERNOR, "powersave"), (SWAPPINESS, "60")]);
}

fn machine(root: &Path, boot: Option<&str>) {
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
        ],
    );
    defaults(root);
    if let Some(boot) = boot {
        files(root, &[(BOOT_ID, boot)]);
    }
}

fn hashes() -> FingerprintHashes {
    Fingerprint::new(Evidence::default()).hashes().unwrap()
}

fn open(root: &Path) -> (FsBackend, Runtime) {
    let backend = FsBackend::fixture(root).unwrap();
    let runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    (backend, runtime)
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

/// Applies performance, then approves balanced for later fast switches.
fn enrolled(root: &Path) -> (Artifact, Artifact) {
    let (mut backend, mut runtime) = open(root);
    let performance = calibrated(&backend, Profile::Performance);
    let balanced = calibrated(&backend, Profile::Balanced);
    let hash = performance.validated_hash().unwrap();
    runtime
        .apply(&mut backend, &performance, hash, Fault::None)
        .unwrap();
    let hash = balanced.validated_hash().unwrap();
    runtime
        .approve_profile(&mut backend, &balanced, hash)
        .unwrap();
    (performance, balanced)
}

fn switch(backend: &mut FsBackend, runtime: &mut Runtime, artifact: Artifact) -> Report {
    let prepared = PreparedSwitch::prepare(backend, artifact, hashes()).unwrap();
    runtime
        .switch_prepared(backend, &prepared, Fault::None)
        .unwrap()
}

fn journal(root: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(root.join(".aot-tune/runtime.wal"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn every_record_carries_the_boot_id() {
    let temp = tempfile::tempdir().unwrap();
    machine(temp.path(), Some(BOOT_A));
    enrolled(temp.path());
    let records = journal(temp.path());
    assert!(!records.is_empty());
    for record in records {
        assert_eq!(record["payload"]["boot"], BOOT_A);
    }
}

#[test]
fn a_reboot_rebaselines_instead_of_contesting() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    machine(root, Some(BOOT_A));
    let (performance, balanced) = enrolled(root);
    machine(root, Some(BOOT_B));

    let (mut backend, mut runtime) = open(root);
    let report = switch(&mut backend, &mut runtime, performance);
    assert_eq!(report.state, State::Committed);
    assert!(report.contested.is_empty());
    assert!(report.rebaselined.contains(&Target::Swappiness));
    assert_eq!(read(root, GOVERNOR), "performance");
    assert_eq!(read(root, SWAPPINESS), "20");

    // Approvals survive the reboot, and only the first operation re-baselines.
    let report = switch(&mut backend, &mut runtime, balanced);
    assert_eq!(report.state, State::Committed);
    assert!(report.rebaselined.is_empty());

    // Revert returns to this boot's defaults.
    runtime.revert(&mut backend, Fault::None).unwrap();
    assert_eq!(read(root, GOVERNOR), "powersave");
    assert_eq!(read(root, SWAPPINESS), "60");
}

#[test]
fn drift_within_one_boot_is_still_contested() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    machine(root, Some(BOOT_A));
    let (performance, _) = enrolled(root);
    files(root, &[(GOVERNOR, "schedutil")]);

    let (mut backend, mut runtime) = open(root);
    let report = switch(&mut backend, &mut runtime, performance);
    assert_eq!(report.state, State::Contested);
    assert!(report.rebaselined.is_empty());
    assert_eq!(read(root, GOVERNOR), "schedutil");
}

#[test]
fn a_control_released_before_a_reboot_is_owned_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    machine(root, Some(BOOT_A));
    let (performance, _) = enrolled(root);
    files(root, &[(GOVERNOR, "schedutil")]);
    {
        let (mut backend, mut runtime) = open(root);
        switch(&mut backend, &mut runtime, calibrated_copy(root));
    }
    machine(root, Some(BOOT_B));

    let (mut backend, mut runtime) = open(root);
    let report = switch(&mut backend, &mut runtime, performance);
    assert_eq!(report.state, State::Committed);
    assert_eq!(read(root, GOVERNOR), "performance");
}

/// Recompiling against the same controls reproduces the applied plan's hash.
fn calibrated_copy(root: &Path) -> Artifact {
    let backend = FsBackend::fixture(root).unwrap();
    let governor = read(root, GOVERNOR);
    let swappiness = read(root, SWAPPINESS);
    defaults(root);
    let artifact = calibrated(&backend, Profile::Performance);
    files(root, &[(GOVERNOR, &governor), (SWAPPINESS, &swappiness)]);
    artifact
}

#[test]
fn a_transaction_cut_off_by_a_reboot_is_dropped_without_writes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    machine(root, Some(BOOT_A));
    {
        let (mut backend, mut runtime) = open(root);
        let artifact = calibrated(&backend, Profile::Performance);
        let hash = artifact.validated_hash().unwrap();
        assert!(matches!(
            runtime.apply(
                &mut backend,
                &artifact,
                hash,
                Fault::Crash(CrashPoint::BeforeCommit)
            ),
            Err(Error::Interrupted(_))
        ));
    }
    // A reset value that matches neither side of the intent.
    machine(root, Some(BOOT_B));
    files(root, &[(SWAPPINESS, "100")]);

    let (mut backend, mut runtime) = open(root);
    let report = runtime.recover(&mut backend, Fault::None).unwrap();
    assert_eq!(report.state, State::Discovered);
    assert_eq!(read(root, SWAPPINESS), "100");
}

#[test]
fn a_power_daemon_still_contests_after_a_reboot() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    machine(root, Some(BOOT_A));
    let (performance, _) = enrolled(root);
    machine(root, Some(BOOT_B));
    files(root, &[("proc/812/comm", "tuned-ppd")]);

    let (mut backend, mut runtime) = open(root);
    let report = switch(&mut backend, &mut runtime, performance);
    assert_eq!(report.state, State::Contested);
    assert!(report
        .contested
        .iter()
        .any(|entry| entry.cause == Cause::Daemon("tuned-ppd".into())));
    assert_eq!(read(root, GOVERNOR), "powersave");
}

/// A journal written before boot IDs existed is dated by its last write.
#[test]
fn an_unstamped_journal_is_classified_by_the_kernel_boot_time() {
    for (boot_time, expected) in [("4000000000", State::Committed), ("0", State::Contested)] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        machine(root, None);
        let (performance, _) = enrolled(root);
        assert!(journal(root)[0]["payload"].get("boot").is_none());
        machine(root, Some(BOOT_B));
        files(root, &[("proc/stat", &format!("cpu 0\nbtime {boot_time}"))]);

        let (mut backend, mut runtime) = open(root);
        let report = switch(&mut backend, &mut runtime, performance);
        assert_eq!(report.state, expected, "btime {boot_time}");
    }
}

#[test]
fn without_any_boot_source_behaviour_is_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    machine(root, None);
    let (performance, _) = enrolled(root);
    defaults(root);

    let (mut backend, mut runtime) = open(root);
    let report = switch(&mut backend, &mut runtime, performance);
    assert_eq!(report.state, State::Contested);
}
