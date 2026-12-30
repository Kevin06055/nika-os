//! The command-line side of the schema-1 migration.

mod common;

use aot_tuner::calibration;
use aot_tuner::fingerprint::{Evidence, Fingerprint};
use aot_tuner::planner::Profile;
use common::{calibration_for, compiled, machine, previous};
use serde_json::Value as Json;
use std::path::Path;
use std::process::Command;

fn cli(root: &Path, store: &Path, args: &[&str]) -> Json {
    let output = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(args)
        .arg("--out-dir")
        .arg(store)
        .arg("--sysroot")
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn the_cli_finds_schema_one_plans_and_carries_calibration_forward() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let backend = machine(root);
    // A fixture with no cpuinfo has empty evidence.
    let current = Fingerprint::new(Evidence::default()).hashes().unwrap();
    let old = previous(current);
    let store = root.join("plans");
    let old_directory = store.join(old.h_hw.to_string());
    let artifact = compiled(&backend, old, Profile::Balanced);
    calibration::persist(&old_directory.join("balanced.json"), &artifact).unwrap();
    calibration::persist(
        &calibration::path(&store, old.h_hw),
        &calibration_for(&backend, old),
    )
    .unwrap();

    let applied = cli(
        root,
        &store,
        &[
            "apply",
            "--profile",
            "balanced",
            "--approve-plan",
            &artifact.plan_hash,
        ],
    );
    assert_eq!(applied["state"], "committed");

    let compiled = cli(root, &store, &["calibrate"]);
    assert_eq!(compiled["reused"], true);
    let new_directory = store.join(current.h_hw.to_string());
    assert!(new_directory.join("calibration.json").is_file());
    assert!(new_directory.join("balanced.json").is_file());
    assert!(old_directory.join("balanced.json").is_file());
}
