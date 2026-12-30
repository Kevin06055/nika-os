use aot_tuner::calibration::{Calibration, Metrics, Source};
use aot_tuner::fastplan::{self, PreparedSwitch};
use aot_tuner::fingerprint::{DeviceModel, Evidence, Fingerprint, FingerprintHashes, Hash};
use aot_tuner::kernel::{Backend, FsBackend, Reading, Skip, Target, Value};
use aot_tuner::planner::Profile;
use aot_tuner::profile::{compile, Artifact, Snapshot, Workload};
use aot_tuner::runtime::{Error, Runtime};
use aot_tuner::transaction::{CrashPoint, Fault, State};
use serde_json::Value as Json;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn files(root: &Path, attributes: &[(&str, &str)]) {
    for (path, value) in attributes {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{value}\n")).unwrap();
    }
}

const SWAPPINESS: &str = "proc/sys/vm/swappiness";
const THP: &str = "sys/kernel/mm/transparent_hugepage/enabled";
const GOVERNOR: &str = "sys/devices/system/cpu/cpufreq/policy0/scaling_governor";
const EPP: &str = "sys/devices/system/cpu/cpufreq/policy0/energy_performance_preference";
const BOOST: &str = "sys/devices/system/cpu/cpufreq/boost";
const COMPACTION: &str = "proc/sys/vm/compaction_proactiveness";

fn fixture(root: &Path) -> FsBackend {
    files(
        root,
        &[
            ("sys/devices/system/cpu/online", "0-5"),
            ("sys/devices/system/node/online", "0-1"),
            ("sys/devices/system/node/node0/cpulist", "0-3"),
            ("sys/devices/system/node/node1/cpulist", "4-5"),
            (
                "sys/devices/system/cpu/cpufreq/policy0/scaling_driver",
                "intel_pstate",
            ),
            (
                "sys/devices/system/cpu/cpufreq/policy0/scaling_available_governors",
                "performance powersave",
            ),
            (GOVERNOR, "powersave"),
            (
                "sys/devices/system/cpu/cpufreq/policy0/energy_performance_available_preferences",
                "default performance balance_performance balance_power power",
            ),
            (EPP, "balance_power"),
            (BOOST, "1"),
            (THP, "[always] madvise never"),
            (COMPACTION, "20"),
            (SWAPPINESS, "42"),
            ("proc/sys/vm/dirty_ratio", "15"),
            ("proc/sys/vm/dirty_background_ratio", "7"),
            ("proc/sys/vm/dirty_bytes", "0"),
            ("proc/sys/vm/dirty_background_bytes", "0"),
            ("proc/sys/kernel/numa_balancing", "1"),
            ("sys/fs/cgroup/cpuset.cpus.effective", "0-5"),
            ("sys/fs/cgroup/aot-tune-workload/cpuset.cpus", ""),
            (
                "sys/fs/cgroup/aot-tune-workload/cpuset.cpus.effective",
                "0-5",
            ),
            ("sys/block/nvme0n1/dev", "259:0"),
            ("sys/block/nvme0n1/queue/scheduler", "none [mq-deadline]"),
            ("sys/block/sda/dev", "8:0"),
            ("sys/block/sda/queue/scheduler", "mq-deadline [bfq]"),
            (
                "sys/module/pcie_aspm/parameters/policy",
                "[default] performance powersave powersupersave",
            ),
        ],
    );
    let gpu = if cfg!(windows) {
        "0000_00_02.0"
    } else {
        "0000:00:02.0"
    };
    let gpu = root.join("sys/bus/pci/devices").join(gpu);
    files(
        &gpu,
        &[
            ("class", "0x030000"),
            ("vendor", "0x8086"),
            ("device", "0x56a0"),
            ("power/control", "auto"),
        ],
    );
    for (cpu, siblings, llc, khz) in [
        (0, "0-1", "0-3", "4800000"),
        (1, "0-1", "0-3", "4800000"),
        (2, "2-3", "0-3", "4800000"),
        (3, "2-3", "0-3", "4800000"),
        (4, "4", "4-5", "2800000"),
        (5, "5", "4-5", "2800000"),
    ] {
        let cpu = root.join(format!("sys/devices/system/cpu/cpu{cpu}"));
        files(
            &cpu,
            &[
                ("topology/thread_siblings_list", siblings),
                ("cpufreq/cpuinfo_max_freq", khz),
                ("cache/index3/type", "Unified"),
                ("cache/index3/level", "3"),
                ("cache/index3/shared_cpu_list", llc),
                ("cache/index3/size", "16M"),
            ],
        );
    }
    FsBackend::fixture(root).unwrap()
}

/// What the CLI computes for `fixture`, which holds one PCI GPU and no cpuinfo.
fn hashes() -> FingerprintHashes {
    let gpu = DeviceModel {
        vendor_id: 0x8086,
        model_id: 0x56a0,
        firmware: None,
    };
    Fingerprint::new(Evidence {
        pci_gpus: vec![gpu],
        ..Evidence::default()
    })
    .hashes()
    .unwrap()
}

fn approved(artifact: &Artifact) -> Hash {
    artifact.validated_hash().unwrap()
}

fn value(artifact: &Artifact, predicate: impl Fn(Target) -> bool) -> &Value {
    &artifact
        .plan
        .steps
        .iter()
        .find(|step| predicate(step.target))
        .unwrap()
        .value
}

#[test]
fn hybrid_smt_numa_snapshot_synthesizes_all_profiles_and_stable_hashes() {
    let temp = tempfile::tempdir().unwrap();
    let backend = fixture(temp.path());
    let snapshot = Snapshot::capture(&backend);
    let plans: Vec<_> = [Profile::Performance, Profile::Balanced, Profile::Battery]
        .into_iter()
        .map(|profile| snapshot.compile(hashes(), profile).unwrap())
        .collect();
    for (index, artifact) in plans.iter().enumerate() {
        assert_eq!(artifact.plan.affinity.performance_cores, "0-3");
        assert_eq!(artifact.plan.affinity.efficiency_cores, "4-5");
        assert_eq!(
            artifact.plan.affinity.selected.as_deref(),
            Some(["0-3", "0-5", "4-5"][index])
        );
        let cpu = value(artifact, |target| {
            matches!(target, Target::CpuPolicy { .. })
        });
        assert_eq!(
            cpu.primary,
            ["performance", "powersave", "powersave"][index]
        );
        assert_eq!(
            cpu.secondary.as_deref(),
            Some(["performance", "balance_performance", "power"][index])
        );
        assert_eq!(
            value(artifact, |target| target == Target::Boost).primary,
            ["1", "1", "0"][index]
        );
        assert_eq!(
            value(artifact, |target| target == Target::Thp).primary,
            "madvise"
        );
        assert_eq!(
            value(artifact, |target| target == Target::CompactionProactiveness).primary,
            "0"
        );
        assert_eq!(
            value(artifact, |target| target == Target::NumaBalancing).primary,
            ["1", "1", "0"][index]
        );
        assert_eq!(
            value(artifact, |target| target == Target::Aspm).primary,
            ["performance", "default", "powersupersave"][index]
        );
        assert_eq!(
            value(artifact, |target| matches!(
                target,
                Target::GpuRuntimePm { .. }
            ))
            .primary,
            ["on", "auto", "auto"][index]
        );
        assert_eq!(
            *artifact,
            compile(&backend, hashes(), artifact.plan.profile).unwrap()
        );
        assert!(artifact.validated_hash().is_some());
        assert_eq!(artifact.plan.h_hw, hashes().h_hw.to_string());
    }
    assert_ne!(plans[0].plan_hash, plans[1].plan_hash);
    assert_ne!(plans[1].plan_hash, plans[2].plan_hash);
}

fn cli(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(args)
        .arg("--sysroot")
        .arg(root)
        .output()
        .unwrap()
}

fn output(result: Output) -> Json {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn cli_persists_applies_switches_and_reverts_in_dependency_order() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let store = root.join("store");
    let store = store.to_str().unwrap();
    let compiled = output(cli(root, &["compile", "--out-dir", store]));
    assert_eq!(compiled.as_array().unwrap().len(), 3);
    for profile in ["performance", "battery"] {
        let entry = compiled
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["profile"] == profile)
            .unwrap();
        let path = Path::new(entry["path"].as_str().unwrap());
        assert_eq!(
            path.parent().unwrap().file_name().unwrap(),
            hashes().h_hw.to_string().as_str()
        );
        let hash = entry["plan_hash"].as_str().unwrap();
        let result = output(cli(
            root,
            &[
                "apply",
                "--profile",
                profile,
                "--out-dir",
                store,
                "--approve-plan",
                hash,
            ],
        ));
        assert_eq!(result["state"], "committed");
        assert_eq!(result["partial"], false);
    }
    assert_eq!(fs::read_to_string(root.join(BOOST)).unwrap().trim(), "0");
    assert_eq!(
        fs::read_to_string(root.join(THP)).unwrap().trim(),
        "always [madvise] never"
    );
    assert_eq!(fs::read_to_string(root.join(COMPACTION)).unwrap().trim(), "0");
    let reverted = output(cli(root, &["revert"]));
    let changed = reverted["changed"].as_array().unwrap();
    let index = |predicate: fn(&Json) -> bool| changed.iter().position(predicate).unwrap();
    assert!(index(|target| target == "boost") < index(|target| target.get("cpu_policy").is_some()));
    assert_eq!(fs::read_to_string(root.join(BOOST)).unwrap().trim(), "1");
    assert_eq!(
        fs::read_to_string(root.join(GOVERNOR)).unwrap().trim(),
        "powersave"
    );
    assert_eq!(
        fs::read_to_string(root.join(EPP)).unwrap().trim(),
        "balance_power"
    );
    assert_eq!(
        fs::read_to_string(root.join(SWAPPINESS)).unwrap().trim(),
        "42"
    );
    assert_eq!(
        fs::read_to_string(root.join(THP)).unwrap().trim(),
        "[always] madvise never"
    );
    assert_eq!(fs::read_to_string(root.join(COMPACTION)).unwrap().trim(), "20");
    assert_eq!(
        output(cli(root, &["revert"]))["changed"],
        serde_json::json!([])
    );
}

#[test]
fn named_wal_recovers_interrupted_apply_across_processes() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    let artifact = compile(&backend, hashes(), Profile::Performance).unwrap();
    {
        let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
        let error = runtime
            .apply(
                &mut backend,
                &artifact,
                approved(&artifact),
                Fault::Crash(CrashPoint::MidGroup),
            )
            .unwrap_err();
        assert!(matches!(error, Error::Interrupted(CrashPoint::MidGroup)));
    }
    assert_eq!(
        fs::read_to_string(temp.path().join(GOVERNOR))
            .unwrap()
            .trim(),
        "performance"
    );
    let journal = temp.path().join(".aot-tune/runtime.wal");
    let wal = fs::read_to_string(&journal).unwrap();
    assert!(wal.contains("balance_power"));
    fs::OpenOptions::new()
        .append(true)
        .open(journal)
        .unwrap()
        .write_all(b"{\"torn\":")
        .unwrap();
    let result = output(cli(temp.path(), &["recover"]));
    assert_eq!(result["state"], "rolled_back");
    assert_eq!(
        fs::read_to_string(temp.path().join(GOVERNOR))
            .unwrap()
            .trim(),
        "powersave"
    );
    assert_eq!(
        fs::read_to_string(temp.path().join(EPP)).unwrap().trim(),
        "balance_power"
    );
    assert_eq!(
        output(cli(temp.path(), &["recover"]))["changed"],
        serde_json::json!([])
    );
}

#[test]
fn a_switch_that_leaves_boost_unchanged_keeps_reverse_dependency_order() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    files(temp.path(), &[(BOOST, "0")]);
    let snapshot = Snapshot::capture(&backend);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    for profile in [Profile::Performance, Profile::Balanced] {
        let artifact = snapshot.compile(hashes(), profile).unwrap();
        runtime
            .apply(&mut backend, &artifact, approved(&artifact), Fault::None)
            .unwrap();
    }
    let reverted = runtime.revert(&mut backend, Fault::None).unwrap();
    let boost = reverted
        .changed
        .iter()
        .position(|target| *target == Target::Boost)
        .unwrap();
    let policy = reverted
        .changed
        .iter()
        .position(|target| matches!(target, Target::CpuPolicy { .. }))
        .unwrap();
    assert!(boost < policy);
    assert_eq!(
        fs::read_to_string(temp.path().join(BOOST)).unwrap().trim(),
        "0"
    );
}

struct ReadOnlySwappiness(FsBackend);

impl Backend for ReadOnlySwappiness {
    fn observe(&self, target: Target) -> Result<Reading, Skip> {
        self.0.observe(target)
    }
    fn writable(&self, target: Target, value: &Value) -> Result<(), Skip> {
        if target == Target::Swappiness {
            Err(Skip::ReadOnly)
        } else {
            self.0.writable(target, value)
        }
    }
    fn set(&mut self, target: Target, value: &Value) -> Result<(), Skip> {
        self.0.set(target, value)
    }
    fn verify(&self, target: Target, value: &Value) -> bool {
        self.0.verify(target, value)
    }
}

#[test]
fn read_only_contended_and_mismatched_actions_skip_without_blocking_memory_or_io() {
    let temp = tempfile::tempdir().unwrap();
    let backend = fixture(temp.path());
    let artifact = compile(&backend, hashes(), Profile::Battery).unwrap();
    files(
        temp.path(),
        &[
            (
                "sys/devices/system/cpu/cpufreq/policy0/scaling_driver",
                "amd-pstate",
            ),
            ("proc/sys/vm/dirty_bytes", "8192"),
        ],
    );
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    let mut backend = ReadOnlySwappiness(backend);
    let report = runtime
        .apply(&mut backend, &artifact, approved(&artifact), Fault::None)
        .unwrap();
    assert!(report.partial);
    assert!(report.changed.contains(&Target::Thp));
    assert!(report.changed.contains(&Target::NumaBalancing));
    for (target, reason) in [
        (Target::Boost, Skip::DependencySkipped),
        (Target::Swappiness, Skip::ReadOnly),
        (Target::DirtyRatios, Skip::CapabilityMismatch),
    ] {
        assert!(report
            .skipped
            .iter()
            .any(|entry| entry.target == target && entry.reason == reason));
    }
    assert_eq!(
        fs::read_to_string(temp.path().join(SWAPPINESS))
            .unwrap()
            .trim(),
        "42"
    );
    files(temp.path(), &[(THP, "always madvise [never]")]);
    let reverted = runtime.revert(&mut backend, Fault::None).unwrap();
    assert!(reverted
        .skipped
        .iter()
        .any(|entry| entry.target == Target::Thp && entry.reason == Skip::ForeignModified));
}

#[test]
fn mismatched_consent_or_artifact_hash_never_creates_the_wal() {
    let temp = tempfile::tempdir().unwrap();
    fixture(temp.path());
    let mut artifact = output(cli(temp.path(), &["plan", "--profile", "performance"]));
    let path = temp.path().join("draft.json");
    fs::write(&path, serde_json::to_vec(&artifact).unwrap()).unwrap();
    let wrong = Hash::of(&"unapproved").unwrap().to_string();
    let cli_apply = |hash: &str| {
        cli(
            temp.path(),
            &[
                "apply",
                "--plan",
                path.to_str().unwrap(),
                "--approve-plan",
                hash,
            ],
        )
    };
    assert!(!cli_apply(&wrong).status.success());
    let original = artifact["plan_hash"].as_str().unwrap().to_owned();
    artifact["plan"]["profile"] = serde_json::json!("battery");
    fs::write(&path, serde_json::to_vec(&artifact).unwrap()).unwrap();
    assert!(!cli_apply(&original).status.success());
    assert!(!temp.path().join(".aot-tune").exists());
    assert_eq!(
        fs::read_to_string(temp.path().join(GOVERNOR))
            .unwrap()
            .trim(),
        "powersave"
    );
}

#[test]
fn fresh_install_without_wal_recovers_and_serves_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let recovered = output(cli(root, &["recover"]));
    assert_eq!(recovered["state"], "discovered");
    let wal = root.join(".aot-tune/runtime.wal");
    assert!(wal.is_file());
    assert_eq!(fs::metadata(&wal).unwrap().len(), 0);

    fs::remove_dir_all(root.join(".aot-tune")).unwrap();
    let store = root.join("plans");
    output(cli(root, &["compile", "--out-dir", store.to_str().unwrap()]));
    assert!(!root.join(".aot-tune").exists());
    let mut service = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(["serve", "--out-dir", store.to_str().unwrap(), "--sysroot"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    service.stdin.take().unwrap().write_all(b"quit\n").unwrap();
    let result = service.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(root.join(".aot-tune/runtime.wal").is_file());
}

#[cfg(unix)]
#[test]
fn non_private_state_directory_is_tightened_for_fresh_wal() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let state = root.join(".aot-tune");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o755)).unwrap();
    let recovered = output(cli(root, &["recover"]));
    assert_eq!(recovered["state"], "discovered");
    let mode = fs::metadata(&state).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    assert!(state.join("runtime.wal").is_file());
}

#[test]
fn journal_lock_serializes_executors_and_rejects_hardware_drift() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    let artifact = compile(&backend, hashes(), Profile::Performance).unwrap();
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    assert!(matches!(
        Runtime::for_backend(&backend, hashes()),
        Err(Error::Busy)
    ));
    let report = runtime
        .apply(&mut backend, &artifact, approved(&artifact), Fault::None)
        .unwrap();
    assert_eq!(report.state, State::Committed);
    drop(runtime);
    let mut changed = Evidence::default();
    changed.hardware.memory_mib = Some(8192);
    let changed = Fingerprint::new(changed).hashes().unwrap();
    assert!(matches!(
        Runtime::for_backend(&backend, changed),
        Err(Error::FingerprintMismatch)
    ));
}

fn calibration_fixture(root: &Path) -> std::path::PathBuf {
    let path = root.join("measurements.json");
    fs::write(
        &path,
        br#"{
        "cores": {
            "0":{"operations_per_us":720,"dependent_load_ns":7,"spread_permille":51},
            "4":{"operations_per_us":400,"dependent_load_ns":12,"spread_permille":44}
        },
        "llc_latency_ns":{"0":7,"4":12},
        "smt_penalty_permille":370,
        "memory_mib_per_second":8400,
        "numa_remote_penalty_permille":350,
        "nvme_requests_hint":32,
        "peak_temp_millic":77000
    }"#,
    )
    .unwrap();
    path
}

fn calibration_plans(backend: &FsBackend) -> [Artifact; 3] {
    let snapshot = Snapshot::capture(backend);
    let calibration = Calibration::new(
        hashes().h_hw,
        Source::Fixture,
        snapshot.topology().map(Hash::of).transpose().unwrap(),
        Metrics {
            memory_mib_per_second: Some(8500),
            numa_remote_penalty_permille: Some(280),
            peak_temp_millic: Some(77_000),
            ..Metrics::default()
        },
    )
    .unwrap();
    [Profile::Performance, Profile::Balanced, Profile::Battery].map(|profile| {
        snapshot
            .compile_with(
                hashes(),
                profile,
                Workload::NikaInteractive,
                Some(&calibration),
            )
            .unwrap()
    })
}

#[test]
fn calibration_is_reused_across_kernel_fingerprints_and_refines_profiles() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let data = calibration_fixture(root);
    let store = root.join("profiles");
    let store = store.to_str().unwrap();
    let baseline = output(cli(
        root,
        &[
            "plan",
            "--profile",
            "balanced",
            "--out-dir",
            store,
            "--workload",
            "nika-interactive",
        ],
    ));
    let args = [
        "calibrate",
        "--workload",
        "nika-interactive",
        "--out-dir",
        store,
        "--calibration-fixture",
        data.to_str().unwrap(),
    ];
    let first = output(cli(root, &args));
    assert_eq!(first["reused"], false);
    let directory = Path::new(store).join(hashes().h_hw.to_string());
    let cache = directory.join("calibration.json");
    let initial_cache = fs::read(&cache).unwrap();
    let balanced_path = directory.join("nika-interactive/balanced.json");
    let balanced: Artifact = serde_json::from_slice(&fs::read(&balanced_path).unwrap()).unwrap();
    assert_ne!(baseline["plan_hash"], balanced.plan_hash);
    assert_eq!(
        value(&balanced, |target| target == Target::Boost).primary,
        "0"
    );
    assert_eq!(
        value(&balanced, |target| target == Target::DirtyRatios).primary,
        "10"
    );
    assert_eq!(balanced.plan.affinity.selected.as_deref(), Some("0-3"));
    let balanced_bytes = fs::read(&balanced_path).unwrap();
    fs::remove_file(&data).unwrap();
    let second = output(cli(root, &args));
    assert_eq!(second["reused"], true);
    assert_eq!(balanced_bytes, fs::read(&balanced_path).unwrap());
    assert_eq!(initial_cache, fs::read(&cache).unwrap());
    files(root, &[("proc/sys/kernel/osrelease", "6.13.1")]);
    let after_kernel_upgrade = output(cli(root, &args));
    assert_eq!(after_kernel_upgrade["reused"], true);
    assert_eq!(
        after_kernel_upgrade["calibration_hash"],
        first["calibration_hash"]
    );
    let upgraded: Artifact = serde_json::from_slice(&fs::read(&balanced_path).unwrap()).unwrap();
    assert_eq!(upgraded.plan.h_hw, balanced.plan.h_hw);
    assert_ne!(upgraded.plan.fingerprint, balanced.plan.fingerprint);
    assert_ne!(upgraded.plan_hash, balanced.plan_hash);
    let launcher = output(cli(
        root,
        &[
            "launch-profile",
            "--profile",
            "balanced",
            "--workload",
            "nika-interactive",
            "--out-dir",
            store,
        ],
    ));
    assert_eq!(launcher["plan_hash"], upgraded.plan_hash);
    assert_eq!(launcher["irq_policy"], "preserve");
    assert_eq!(launcher["prefer_local_numa"], true);
    assert_eq!(launcher["schema"], 2);
    assert_eq!(launcher["pacing"]["limiter_owner"], "none");
    assert_eq!(launcher["pacing"]["spin_us"], 0);
    assert_eq!(launcher["hugepages"]["advise"], true);
    assert_eq!(launcher["hugepages"]["compaction_proactiveness"], 0);
    assert_eq!(launcher["scheduler"]["name"], "scx_bpfland");
    assert_eq!(launcher["scheduler"]["mode"], 0);
    let paced = output(cli(
        root,
        &[
            "launch-profile",
            "--profile",
            "balanced",
            "--workload",
            "nika-interactive",
            "--out-dir",
            store,
            "--limiter",
            "nika-pace",
        ],
    ));
    assert_eq!(paced["pacing"]["limiter_owner"], "nika_pace");
    assert_eq!(paced["pacing"]["spin_us"], 250);
    let refused = cli(
        root,
        &[
            "launch-profile",
            "--profile",
            "balanced",
            "--workload",
            "nika-interactive",
            "--out-dir",
            store,
            "--limiter",
            "nika-pace",
            "--limiter",
            "gamescope",
        ],
    );
    assert!(!refused.status.success(), "two limiter owners must be refused");
}

#[test]
fn cli_fast_switch_reuses_exact_approval_and_reports_latency() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let backend = fixture(root);
    let plans = calibration_plans(&backend);
    let export = |index: usize| {
        let path = root.join(format!("preview-{index}.json"));
        fs::write(&path, serde_json::to_vec(&plans[index]).unwrap()).unwrap();
        path
    };
    let performance = export(0);
    let balanced = export(1);
    let battery = export(2);
    let arg = |path: &Path| path.to_string_lossy().into_owned();
    let performance = arg(&performance);
    let balanced = arg(&balanced);
    let battery = arg(&battery);
    output(cli(root, &["apply", "--plan", &balanced, "--dry-run"]));
    assert!(!root.join(".aot-tune").exists());
    output(cli(
        root,
        &[
            "apply",
            "--plan",
            &balanced,
            "--approve-plan",
            &plans[1].plan_hash,
        ],
    ));
    assert!(!cli(root, &["switch-profile", "--plan", &performance])
        .status
        .success());
    for (path, index) in [(&performance, 0), (&battery, 2)] {
        output(cli(
            root,
            &[
                "approve-profile",
                "--plan",
                path,
                "--approve-plan",
                &plans[index].plan_hash,
            ],
        ));
    }
    let first = output(cli(root, &["switch-profile", "--plan", &performance]));
    assert!(!first["changed"].as_array().unwrap().is_empty());
    let elapsed = first["timing"]["cli_us"].as_u64().unwrap();
    assert!(elapsed >= first["timing"]["transaction_us"].as_u64().unwrap());
    assert_eq!(first["timing"]["below_target"], elapsed < 5000);
    let journal = root.join(".aot-tune/runtime.wal");
    let size = fs::metadata(&journal).unwrap().len();
    let unchanged = output(cli(
        root,
        &["apply", "--fast-switch", "--plan", &performance],
    ));
    assert_eq!(unchanged["changed"], serde_json::json!([]));
    assert!(unchanged["timing"]["unchanged"].as_u64().unwrap() > 0);
    assert_eq!(fs::metadata(journal).unwrap().len(), size);
    output(cli(root, &["switch-profile", "--plan", &battery]));
    let reverted = output(cli(root, &["revert"]));
    let changed = reverted["changed"].as_array().unwrap();
    let boost = changed.iter().position(|target| target == "boost").unwrap();
    let cpu = changed
        .iter()
        .position(|target| target.get("cpu_policy").is_some())
        .unwrap();
    assert!(boost < cpu);
    assert!(!cli(root, &["switch-profile", "--plan", &performance])
        .status
        .success());
}

#[test]
fn interrupted_fast_switch_recovers_previous_profile_then_original_baseline() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    let [performance, balanced, battery] = calibration_plans(&backend);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    runtime
        .apply(&mut backend, &balanced, approved(&balanced), Fault::None)
        .unwrap();
    runtime
        .approve_profile(&mut backend, &performance, approved(&performance))
        .unwrap();
    runtime
        .approve_profile(&mut backend, &battery, approved(&battery))
        .unwrap();
    let performance = PreparedSwitch::prepare(&backend, performance, hashes()).unwrap();
    let battery = PreparedSwitch::prepare(&backend, battery, hashes()).unwrap();
    runtime
        .switch_prepared(&mut backend, &performance, Fault::None)
        .unwrap();
    assert!(matches!(
        runtime.switch_prepared(&mut backend, &battery, Fault::Crash(CrashPoint::MidGroup)),
        Err(Error::Interrupted(CrashPoint::MidGroup))
    ));
    assert_eq!(
        fs::read_to_string(temp.path().join(GOVERNOR))
            .unwrap()
            .trim(),
        "powersave"
    );
    drop(runtime);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    assert_eq!(
        runtime.recover(&mut backend, Fault::None).unwrap().state,
        State::RolledBack
    );
    assert_eq!(
        fs::read_to_string(temp.path().join(GOVERNOR))
            .unwrap()
            .trim(),
        "performance"
    );
    let report = runtime.revert(&mut backend, Fault::None).unwrap();
    assert_eq!(report.state, State::Committed);
    assert_eq!(
        fs::read_to_string(temp.path().join(GOVERNOR))
            .unwrap()
            .trim(),
        "powersave"
    );
    assert_eq!(
        fs::read_to_string(temp.path().join(EPP)).unwrap().trim(),
        "balance_power"
    );
}

#[test]
fn unchanged_cpu_readback_does_not_authorize_boost_when_capabilities_disappear() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    fs::remove_file(temp.path().join(EPP)).unwrap();
    let snapshot = Snapshot::capture(&backend);
    let calibration = Calibration::new(
        hashes().h_hw,
        Source::Fixture,
        None,
        Metrics {
            memory_mib_per_second: Some(8500),
            ..Metrics::default()
        },
    )
    .unwrap();
    let [balanced, battery] = [Profile::Balanced, Profile::Battery].map(|profile| {
        snapshot
            .compile_with(hashes(), profile, Workload::General, Some(&calibration))
            .unwrap()
    });
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    runtime
        .apply(&mut backend, &balanced, approved(&balanced), Fault::None)
        .unwrap();
    runtime
        .approve_profile(&mut backend, &battery, approved(&battery))
        .unwrap();
    fs::remove_file(
        temp.path()
            .join("sys/devices/system/cpu/cpufreq/policy0/scaling_available_governors"),
    )
    .unwrap();
    let report = runtime
        .switch_profile(&mut backend, &battery, Fault::None)
        .unwrap();
    assert!(report
        .skipped
        .iter()
        .any(|entry| entry.target == Target::Boost && entry.reason == Skip::DependencySkipped));
    assert!(report.changed.contains(&Target::Swappiness));
    assert_eq!(
        fs::read_to_string(temp.path().join(BOOST)).unwrap().trim(),
        "1"
    );
}

#[test]
fn corrupted_binary_payload_is_rejected_and_redirected_route_is_never_opened() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    let [performance, balanced, _] = calibration_plans(&backend);
    let bytes = fastplan::compile_bytes(&backend, &performance).unwrap();
    let mut tampered: Json = rmp_serde::from_slice(&bytes).unwrap();
    tampered["rows"][0]["primary"] = serde_json::json!([120]);
    assert!(
        PreparedSwitch::decode(&rmp_serde::to_vec_named(&tampered).unwrap(), hashes()).is_err()
    );
    let mut tampered: Json = rmp_serde::from_slice(&bytes).unwrap();
    let row = tampered["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["target"] == "swappiness")
        .unwrap();
    const OTHER: &str = "proc/sys/vm/overcommit_ratio";
    row["route"][0] = serde_json::json!(OTHER);
    files(temp.path(), &[(OTHER, "66")]);
    let prepared =
        PreparedSwitch::decode(&rmp_serde::to_vec_named(&tampered).unwrap(), hashes()).unwrap();
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    runtime
        .apply(&mut backend, &balanced, approved(&balanced), Fault::None)
        .unwrap();
    runtime
        .approve_profile(&mut backend, &performance, approved(&performance))
        .unwrap();
    let report = runtime
        .switch_prepared(&mut backend, &prepared, Fault::None)
        .unwrap();
    assert!(report.skipped.iter().any(
        |entry| entry.target == Target::Swappiness && entry.reason == Skip::CapabilityMismatch
    ));
    assert_eq!(
        fs::read_to_string(temp.path().join(OTHER)).unwrap().trim(),
        "66"
    );
    assert_eq!(
        fs::read_to_string(temp.path().join(SWAPPINESS))
            .unwrap()
            .trim(),
        "60"
    );
}

#[test]
fn prepared_writes_respect_a_control_that_becomes_read_only() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    let [performance, balanced, battery] = calibration_plans(&backend);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    runtime
        .apply(&mut backend, &balanced, approved(&balanced), Fault::None)
        .unwrap();
    for artifact in [&performance, &battery] {
        runtime
            .approve_profile(&mut backend, artifact, approved(artifact))
            .unwrap();
    }
    let performance = PreparedSwitch::prepare(&backend, performance, hashes()).unwrap();
    let battery = PreparedSwitch::prepare(&backend, battery, hashes()).unwrap();
    runtime
        .switch_prepared(&mut backend, &performance, Fault::None)
        .unwrap();
    let path = temp.path().join(SWAPPINESS);
    let original = fs::metadata(&path).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let result = runtime.switch_prepared(&mut backend, &battery, Fault::None);
    fs::set_permissions(&path, original).unwrap();
    let report = result.unwrap();
    assert!(report
        .skipped
        .iter()
        .any(|entry| entry.target == Target::Swappiness && entry.reason == Skip::ReadOnly));
    assert!(report.changed.contains(&Target::DirtyRatios));
    assert_eq!(fs::read_to_string(path).unwrap().trim(), "20");
}

#[test]
fn compiled_service_switches_without_json_and_commits_only_the_delta() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let measurements = calibration_fixture(root);
    let store = root.join("plans");
    let store = store.to_str().unwrap();
    let compiled = output(cli(
        root,
        &[
            "calibrate",
            "--out-dir",
            store,
            "--calibration-fixture",
            measurements.to_str().unwrap(),
        ],
    ));
    for entry in compiled["plans"].as_array().unwrap() {
        let profile = entry["profile"].as_str().unwrap();
        let hash = entry["plan_hash"].as_str().unwrap();
        let command = if profile == "balanced" {
            "apply"
        } else {
            "approve-profile"
        };
        output(cli(
            root,
            &[
                command,
                "--profile",
                profile,
                "--out-dir",
                store,
                "--approve-plan",
                hash,
            ],
        ));
        assert!(Path::new(entry["fastplan"].as_str().unwrap()).is_file());
        fs::remove_file(entry["path"].as_str().unwrap()).unwrap();
    }
    let mut service = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(["serve", "--out-dir", store, "--sysroot"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    service
        .stdin
        .take()
        .unwrap()
        .write_all(b"performance\nperformance\nquit\n")
        .unwrap();
    let result = service.wait_with_output().unwrap();
    assert!(result.status.success());
    let reports: Vec<Json> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0]["timing"]["wal_records"], 2);
    assert_eq!(reports[1]["timing"]["wal_records"], 0);
    let journal = fs::read_to_string(root.join(".aot-tune/runtime.wal")).unwrap();
    let tail: Vec<Json> = journal
        .lines()
        .rev()
        .take(2)
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let intent = &tail[1]["payload"]["event"]["intent"];
    assert_eq!(intent["profile"], "performance");
    assert_eq!(
        intent["changes"].as_array().unwrap().len(),
        reports[0]["changed"].as_array().unwrap().len()
    );
    assert_eq!(
        tail[0]["payload"]["event"]["complete"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    output(cli(root, &["revert"]));
    assert_eq!(
        fs::read_to_string(root.join(SWAPPINESS)).unwrap().trim(),
        "42"
    );
}

#[test]
#[ignore = "reports local fixture latency without imposing a shared-runner threshold"]
fn warm_switch_latency_sample() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = fixture(temp.path());
    let [performance, balanced, battery] = calibration_plans(&backend);
    let mut runtime = Runtime::for_backend(&backend, hashes()).unwrap();
    runtime
        .apply(&mut backend, &balanced, approved(&balanced), Fault::None)
        .unwrap();
    for artifact in [&performance, &battery] {
        runtime
            .approve_profile(&mut backend, artifact, approved(artifact))
            .unwrap();
    }
    let performance = PreparedSwitch::prepare(&backend, performance, hashes()).unwrap();
    let battery = PreparedSwitch::prepare(&backend, battery, hashes()).unwrap();
    let baseline = std::env::var("AOT_TUNE_BENCH_MODE").is_ok_and(|mode| mode == "legacy");
    let mut switch = |plan: &PreparedSwitch| {
        if baseline {
            runtime
                .switch_profile(&mut backend, plan.artifact(), Fault::None)
                .unwrap()
        } else {
            runtime
                .switch_prepared(&mut backend, plan, Fault::None)
                .unwrap()
        }
    };
    switch(&performance);
    switch(&battery);
    switch(&performance);
    let mut switches = Vec::new();
    let mut noops = Vec::new();
    let mut journal = Vec::new();
    let mut preflight = Vec::new();
    for plan in [&battery, &performance].into_iter().cycle().take(30) {
        let report = switch(plan);
        assert!(!report.changed.is_empty());
        let timing = report.timing.unwrap();
        switches.push(timing.transaction_us);
        journal.push(timing.wal_write_us);
        preflight.push(timing.preflight_us);
        assert_eq!(timing.wal_records, 2);
        let unchanged = switch(plan);
        assert!(unchanged.changed.is_empty());
        let timing = unchanged.timing.unwrap();
        assert_eq!(timing.wal_records, 0);
        noops.push(timing.transaction_us);
    }
    println!("mode={}", if baseline { "legacy" } else { "prepared" });
    for (name, mut samples) in [
        ("switch", switches),
        ("unchanged", noops),
        ("WAL writes and flushes", journal),
        ("changed preflight", preflight),
    ] {
        samples.sort_unstable();
        println!(
            "{name}, n={}, min={} µs, median={} µs, p95={} µs, max={} µs",
            samples.len(),
            samples[0],
            (samples[14] + samples[15]) / 2,
            samples[28],
            samples[29]
        );
    }
}
