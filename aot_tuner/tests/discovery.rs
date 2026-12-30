use aot_tuner::capability::{Capability, CapabilityStatus, Choice, ProbeReason, Registry};
use aot_tuner::fingerprint::{canonical_bytes, Fingerprint};
use aot_tuner::topology::{CoreType, Sysfs, Topology, TopologyError};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn attribute(root: &Path, name: &str, value: &str) {
    let target = root.join(name);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, value).unwrap();
}

fn topology_fixture(root: &Path) {
    attribute(root, "devices/system/cpu/online", "0-2,4\n");
    attribute(root, "devices/system/node/online", "0-1");
    attribute(root, "devices/system/node/node0/cpulist", "0-1,3");
    attribute(root, "devices/system/node/node1/cpulist", "2,4");
    for (cpu, siblings, shared, khz) in [
        (0, "0-1,3", "0-1,3", "2100000"),
        (1, "0-1,3", "0-1,3", "2100000"),
        (2, "2", "2,4", "4800000"),
        (4, "4", "2,4", "4700000"),
    ] {
        let base = format!("devices/system/cpu/cpu{cpu}");
        attribute(
            root,
            &format!("{base}/topology/thread_siblings_list"),
            siblings,
        );
        attribute(root, &format!("{base}/cpufreq/cpuinfo_max_freq"), khz);
        attribute(root, &format!("{base}/cache/index0/type"), "Data");
        attribute(root, &format!("{base}/cache/index0/level"), "1");
        attribute(
            root,
            &format!("{base}/cache/index0/shared_cpu_list"),
            siblings,
        );
        attribute(root, &format!("{base}/cache/index0/size"), "32K");
        attribute(root, &format!("{base}/cache/index7/type"), "Unified");
        attribute(root, &format!("{base}/cache/index7/level"), "3");
        attribute(
            root,
            &format!("{base}/cache/index7/shared_cpu_list"),
            shared,
        );
        attribute(root, &format!("{base}/cache/index7/size"), "8M");
    }
    attribute(root, "devices/system/cpu/cpu4/topology/core_type", "64");
}

#[test]
fn topology_represents_smt_llc_numa_and_kernel_labels() {
    let directory = tempfile::tempdir().unwrap();
    topology_fixture(directory.path());
    let graph = Topology::discover(&Sysfs::new(directory.path())).unwrap();
    assert_eq!(graph.cores.len(), 3);
    assert_eq!(graph.cores[0].siblings, BTreeSet::from([0, 1]));
    assert_eq!(graph.cores[0].core_type, CoreType::Efficiency);
    assert_eq!(graph.cores[1].core_type, CoreType::Performance);
    assert_eq!(graph.cores[2].core_type, CoreType::Kernel(64));
    assert_eq!(graph.llc_domains[1].cpus, BTreeSet::from([2, 4]));
    assert_eq!(graph.numa_nodes[0].cpus, BTreeSet::from([0, 1]));
    assert_eq!(graph.threads[3].llc, Some(2));
    assert_eq!(graph.threads[3].numa_node, Some(1));
}

#[test]
fn inconsistent_topology_is_unknown_instead_of_inventing_groups() {
    let directory = tempfile::tempdir().unwrap();
    topology_fixture(directory.path());
    attribute(
        directory.path(),
        "devices/system/cpu/cpu1/topology/thread_siblings_list",
        "1",
    );
    let discovered = Registry::discover(&Sysfs::new(directory.path()), None, &BTreeSet::new());
    assert_eq!(discovered.topology, Err(TopologyError::Inconsistent));
    assert_eq!(
        discovered.registry.status(Capability::CpuTopology),
        CapabilityStatus::Unknown
    );
    assert!(!discovered.registry.permits_read(Capability::CpuTopology));
}

#[test]
fn probes_validate_constraints_and_never_modify_fixture_files() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    const DRIVER: &str = "devices/system/cpu/cpufreq/policy0/scaling_driver";
    const AVAILABLE: &str = "devices/system/cpu/cpufreq/policy0/scaling_available_governors";
    const ACTIVE: &str = "devices/system/cpu/cpufreq/policy0/scaling_governor";
    const THP: &str = "kernel/mm/transparent_hugepage/enabled";
    let files = [
        (DRIVER, "intel_pstate\n"),
        (AVAILABLE, "performance powersave\n"),
        (ACTIVE, "powersave\n"),
        (THP, "always [madvise] never\n"),
    ];
    for (path, content) in files {
        attribute(root, path, content);
    }
    let sys = Sysfs::new(root);
    let discovery = Registry::discover(&sys, Some([6, 12, 0]), &BTreeSet::new());
    let registry = discovery.registry;
    let entry = registry
        .records()
        .find(|record| record.capability == Capability::CpuFreqGovernor)
        .unwrap();
    assert_eq!(entry.status, CapabilityStatus::SupportedLimited);
    assert_eq!(entry.current, Some(Choice::Powersave));
    assert_eq!(
        entry.advertised,
        BTreeSet::from([Choice::Performance, Choice::Powersave])
    );
    assert_eq!(entry.kernel, Some([6, 12, 0]));
    assert_eq!(
        registry.status(Capability::CpuTopology),
        CapabilityStatus::Unsupported
    );
    assert_eq!(
        registry.status(Capability::FixtureStore),
        CapabilityStatus::Unknown
    );
    for (path, content) in files {
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), content);
    }
    let denied = BTreeSet::from([Capability::TransparentHugePages]);
    let discovery = Registry::discover(&sys, None, &denied);
    let thp = discovery
        .registry
        .records()
        .find(|record| record.capability == Capability::TransparentHugePages)
        .unwrap();
    assert_eq!(thp.status, CapabilityStatus::Unsupported);
    assert_eq!(thp.reason, ProbeReason::Denylisted);

    attribute(root, AVAILABLE, "powersave");
    attribute(root, ACTIVE, "performance");
    attribute(root, THP, "always [madvise] [never]");
    let malformed = Registry::discover(&sys, None, &BTreeSet::new()).registry;
    for capability in [
        Capability::CpuFreqGovernor,
        Capability::TransparentHugePages,
    ] {
        assert_eq!(malformed.status(capability), CapabilityStatus::Unknown);
        assert!(!malformed.permits_read(capability));
    }
}

#[test]
fn fingerprint_discards_identifiers_even_inside_allowed_records() {
    let cleaned = json!({
        "hardware": {
            "cpu": [{"vendor":"intel","family":6,"model":151,"stepping":2,"microcode":8}],
            "storage": [{"vendor_id":2,"model_id":1,"firmware":[1,2,3]}],
            "memory_mib":32768
        },
        "software": {"kernel":[6,12,4]}
    });
    let mut planted = cleaned.clone();
    for (key, secret) in [
        ("hostname", "private-machine"),
        ("username", "private-person"),
        ("serial", "private-serial"),
        ("mac_address", "11:22:33:44:55:66"),
        ("ip_address", "192.168.41.22"),
        ("filesystem_uuid", "667b564b-10ff-42c4-8155-2b99ed311281"),
        ("label", "private-label"),
        ("home_path", "/home/private-person"),
    ] {
        planted[key] = json!(secret);
        planted["hardware"]["storage"][0][key] = json!(secret);
        planted["hardware"]["cpu"][0][key] = json!(secret);
        planted["software"][key] = json!(secret);
    }
    let expected = Fingerprint::from_evidence_json(&serde_json::to_vec(&cleaned).unwrap()).unwrap();
    let observed = Fingerprint::from_evidence_json(&serde_json::to_vec(&planted).unwrap()).unwrap();
    assert_eq!(observed, expected);
    assert_eq!(observed.hashes().unwrap(), expected.hashes().unwrap());
    assert_eq!(
        canonical_bytes(&observed).unwrap(),
        canonical_bytes(&expected).unwrap()
    );
    let err =
        Fingerprint::from_evidence_json(br#"{"hardware":{"memory_mib":"private-identifier"}}"#)
            .unwrap_err();
    assert_eq!(err.to_string(), "invalid fingerprint evidence");
}

#[test]
fn hardware_hash_tracks_firmware_and_microcode_but_survives_kernel_changes() {
    let mut evidence = json!({
        "hardware": {
            "cpu": [{"vendor":"amd","family":25,"model":1,"stepping":2,"microcode":8}],
            "storage": [{"vendor_id":2,"model_id":1,"firmware":[1,2,3]}, {"vendor_id":1,"model_id":2,"firmware":null}]
        },
        "software": {"kernel":[6,12,4]}
    });
    let hashes = |fixture: &serde_json::Value| {
        Fingerprint::from_evidence_json(&serde_json::to_vec(fixture).unwrap())
            .unwrap()
            .hashes()
            .unwrap()
    };
    let first = hashes(&evidence);
    evidence["hardware"]["storage"]
        .as_array_mut()
        .unwrap()
        .reverse();
    assert_eq!(hashes(&evidence), first);
    evidence["software"]["kernel"] = json!([6, 12, 5]);
    let changed = hashes(&evidence);
    assert_eq!(changed.h_hw, first.h_hw);
    assert_ne!(changed.full, first.full);
    evidence["hardware"]["cpu"][0]["microcode"] = json!(9);
    let microcode = hashes(&evidence);
    assert_ne!(microcode.h_hw, changed.h_hw);
    evidence["hardware"]["storage"][1]["firmware"] = json!([2, 0, 0]);
    assert_ne!(hashes(&evidence).h_hw, microcode.h_hw);
}

#[test]
fn cli_dry_run_emits_a_canonical_read_only_plan() {
    let directory = tempfile::tempdir().unwrap();
    topology_fixture(directory.path());
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(["dry-run", "--sysfs"])
        .arg(directory.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(parsed["plan"]["schema"], 1);
    assert_eq!(parsed["h_hw"].as_str().unwrap().len(), 64);
    for assessment in parsed["plan"]["ordered"].as_array().unwrap() {
        assert_eq!(assessment["effect"], "read_only");
    }
    assert_eq!(
        &output.stdout[..output.stdout.len() - 1],
        canonical_bytes(&parsed).unwrap()
    );
}
