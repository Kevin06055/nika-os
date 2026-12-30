//! Helpers shared by the schema-1 migration tests.

use aot_tuner::calibration::{Calibration, Metrics, Source};
use aot_tuner::fingerprint::{FingerprintHashes, Hash};
use aot_tuner::kernel::FsBackend;
use aot_tuner::planner::Profile;
use aot_tuner::profile::{Artifact, Snapshot, Workload};
use std::fs;
use std::path::Path;

/// What the previous binary recorded: every binding was the schema-1 hash.
pub fn previous(current: FingerprintHashes) -> FingerprintHashes {
    FingerprintHashes {
        full: current.legacy.full,
        h_hw: current.legacy.h_hw,
        platform: current.legacy.h_hw,
        ..current
    }
}

pub fn files(root: &Path, attributes: &[(&str, &str)]) {
    for (path, value) in attributes {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{value}\n")).unwrap();
    }
}

pub fn machine(root: &Path) -> FsBackend {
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
            (
                "sys/devices/system/cpu/cpufreq/policy0/scaling_governor",
                "powersave",
            ),
            ("proc/sys/vm/swappiness", "42"),
        ],
    );
    FsBackend::fixture(root).unwrap()
}

pub fn calibration_for(backend: &FsBackend, hashes: FingerprintHashes) -> Calibration {
    let snapshot = Snapshot::capture(backend);
    Calibration::new(
        hashes.h_hw,
        Source::Fixture,
        snapshot.topology().map(Hash::of).transpose().unwrap(),
        Metrics {
            memory_mib_per_second: Some(8500),
            ..Metrics::default()
        },
    )
    .unwrap()
}

pub fn compiled(backend: &FsBackend, hashes: FingerprintHashes, profile: Profile) -> Artifact {
    Snapshot::capture(backend)
        .compile_with(
            hashes,
            profile,
            Workload::General,
            Some(&calibration_for(backend, hashes)),
        )
        .unwrap()
}
