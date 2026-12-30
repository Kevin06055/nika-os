//! Schema 2 of the fingerprint must not strand state written under schema 1.

mod common;

use aot_tuner::boot::Boot;
use aot_tuner::calibration;
use aot_tuner::fastplan::PreparedSwitch;
use aot_tuner::fingerprint::{Evidence, Fingerprint, FingerprintHashes, Hash};
use aot_tuner::planner::Profile;
use aot_tuner::runtime::{Error, Runtime};
use aot_tuner::transaction::{Fault, State};
use common::{calibration_for, compiled, machine, previous};
use serde_json::{json, Value as Json};
use std::fs;

/// Recorded in docs/driver-context/snapshots/vm-discover.json by the schema-1 code.
const VM_H_HW: &str = "fa819c5d3e1c76b8147e794464be526fbecfda0941f649256e68b2221a35b224";
const VM_FULL: &str = "52fa74b6d3d6f737277fe42d5653cfebee0b4626d0a5de64bd3d0971fadb0d46";

fn vm() -> Json {
    json!({
        "hardware": {
            "cpu": [{"vendor":"intel","family":6,"model":183,"stepping":1,"microcode":4294967295u32}],
            "memory_mib": 7905
        },
        "software": {"kernel":[7,3,9]}
    })
}

fn hashes_of(evidence: &Json) -> FingerprintHashes {
    serde_json::from_value::<Evidence>(evidence.clone())
        .map(Fingerprint::new)
        .unwrap()
        .hashes()
        .unwrap()
}

#[test]
fn schema_one_hashes_are_reproduced_exactly() {
    let hashes = hashes_of(&vm());
    assert_eq!(hashes.legacy.h_hw, Hash::parse_hex(VM_H_HW).unwrap());
    assert_eq!(hashes.legacy.full, Hash::parse_hex(VM_FULL).unwrap());
    assert_ne!(hashes.h_hw, hashes.legacy.h_hw);
    assert_ne!(hashes.full, hashes.legacy.full);
}

#[test]
fn the_fingerprint_declares_schema_two() {
    let value = serde_json::to_value(Fingerprint::new(Evidence::default())).unwrap();
    assert_eq!(value["schema"], 2);
}

#[test]
fn discovered_gpus_change_h_hw_but_not_the_journal_binding() {
    let before = hashes_of(&vm());
    let mut evidence = vm();
    evidence["pci_gpus"] = json!([{"vendor_id":4318,"model_id":10208,"firmware":null}]);
    let after = hashes_of(&evidence);
    assert_ne!(after.h_hw, before.h_hw);
    assert_ne!(after.full, before.full);
    assert_eq!(after.platform, before.platform);
    // Schema 1 never saw discovered devices.
    assert_eq!(after.legacy, before.legacy);
}

#[test]
fn small_memory_and_microcode_changes_keep_the_journal_binding() {
    let before = hashes_of(&vm());
    // A newer kernel reserves a little more memory.
    let mut evidence = vm();
    evidence["hardware"]["memory_mib"] = json!(7850);
    assert_eq!(hashes_of(&evidence).h_hw, before.h_hw);
    assert_eq!(hashes_of(&evidence).platform, before.platform);

    evidence["hardware"]["cpu"][0]["microcode"] = json!(9);
    let updated = hashes_of(&evidence);
    assert_ne!(updated.h_hw, before.h_hw);
    assert_eq!(updated.platform, before.platform);

    evidence["hardware"]["memory_mib"] = json!(16000);
    assert_ne!(hashes_of(&evidence).platform, before.platform);
}

#[test]
fn a_schema_one_journal_plan_and_approval_keep_working() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = machine(temp.path());
    let current = hashes_of(&vm());
    let old = previous(current);
    let performance = compiled(&backend, old, Profile::Performance);
    let balanced = compiled(&backend, old, Profile::Balanced);
    let state = temp.path().join(".aot-tune");
    {
        let mut runtime = Runtime::open(&state, old).unwrap();
        let hash = performance.validated_hash().unwrap();
        runtime
            .apply(&mut backend, &performance, hash, Fault::None)
            .unwrap();
        let hash = balanced.validated_hash().unwrap();
        runtime
            .approve_profile(&mut backend, &balanced, hash)
            .unwrap();
    }
    let mut runtime = Runtime::open(&state, current).unwrap();
    let prepared = PreparedSwitch::prepare(&backend, balanced, current).unwrap();
    let report = runtime
        .switch_prepared(&mut backend, &prepared, Fault::None)
        .unwrap();
    assert_eq!(report.state, State::Committed);
    assert!(!report.changed.is_empty());
    drop(runtime);
    // Mixed old and new records replay again.
    let mut runtime = Runtime::open(&state, current).unwrap();
    runtime.revert(&mut backend, Fault::None).unwrap();
}

#[test]
fn old_records_stay_replayable_after_a_reboot_even_if_old_hashes_moved() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = machine(temp.path());
    let old = previous(hashes_of(&vm()));
    let performance = compiled(&backend, old, Profile::Performance);
    let state = temp.path().join(".aot-tune");
    {
        let mut runtime = Runtime::open(&state, old).unwrap();
        let hash = performance.validated_hash().unwrap();
        runtime
            .apply(&mut backend, &performance, hash, Fault::None)
            .unwrap();
    }
    // The upgrade shipped new microcode, so no old hash can be recomputed.
    let mut evidence = vm();
    evidence["hardware"]["cpu"][0]["microcode"] = json!(9);
    let current = hashes_of(&evidence);
    let boot = Boot {
        id: Some("22222222-2222-4222-8222-222222222222".into()),
        started: Some(4_000_000_000),
    };
    let mut runtime = Runtime::open_at(&state, current, boot.clone()).unwrap();
    let report = runtime.recover(&mut backend, Fault::None).unwrap();
    assert!(!report.rebaselined.is_empty());
    drop(runtime);
    Runtime::open_at(&state, current, boot).unwrap();
}

#[test]
fn another_machines_journal_is_still_refused_within_one_boot() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = machine(temp.path());
    let current = hashes_of(&vm());
    let performance = compiled(&backend, current, Profile::Performance);
    let state = temp.path().join(".aot-tune");
    {
        let mut runtime = Runtime::open(&state, current).unwrap();
        let hash = performance.validated_hash().unwrap();
        runtime
            .apply(&mut backend, &performance, hash, Fault::None)
            .unwrap();
    }
    let mut evidence = vm();
    evidence["hardware"]["cpu"][0]["model"] = json!(151);
    assert!(matches!(
        Runtime::open(&state, hashes_of(&evidence)),
        Err(Error::FingerprintMismatch)
    ));
}

#[test]
fn a_plan_mixing_old_and_new_hashes_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let backend = machine(temp.path());
    let current = hashes_of(&vm());
    let mixed = FingerprintHashes {
        h_hw: current.legacy.h_hw,
        ..current
    };
    let artifact = compiled(&backend, mixed, Profile::Balanced);
    assert!(matches!(
        Runtime::validate_plan(&artifact, current),
        Err(Error::FingerprintMismatch)
    ));
}

#[test]
fn old_calibration_is_rebound_without_touching_the_original() {
    let temp = tempfile::tempdir().unwrap();
    let backend = machine(temp.path());
    let current = hashes_of(&vm());
    let original = calibration_for(&backend, previous(current));
    let store = temp.path().join("plans");
    let old_path = calibration::path(&store, current.legacy.h_hw);
    calibration::persist(&old_path, &original).unwrap();
    let bytes = fs::read(&old_path).unwrap();

    let (rebound, migrated) = calibration::load_compatible(&store, current)
        .unwrap()
        .unwrap();
    assert!(migrated);
    assert_eq!(rebound.evidence.h_hw, current.h_hw);
    assert_eq!(rebound.evidence.metrics, original.evidence.metrics);
    rebound.validate(current.h_hw).unwrap();
    assert_eq!(fs::read(&old_path).unwrap(), bytes);
}
