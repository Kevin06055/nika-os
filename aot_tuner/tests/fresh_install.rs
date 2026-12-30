//! What a first boot meets: a distribution this crate has no tuning for, a guest
//! without cpufreq, and a store that is filled one plan at a time.

use aot_tuner::fingerprint::{Distribution, Evidence, Fingerprint};
use aot_tuner::hw::{DeviceType, Graphics};
use serde_json::{json, Value as Json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const HYBRID: &str = include_str!("fixtures/vulkaninfo-hybrid-laptop.txt");
const LLVMPIPE: &str = include_str!("fixtures/vulkaninfo-summary-llvmpipe.txt");
const BAZZITE: &str = "NAME=\"Bazzite\"\nID=bazzite\nID_LIKE=\"fedora\"\nVERSION_ID=45";
const CORE: &str = "sys/devices/system/cpu/cpu0/topology";

fn write(root: &Path, path: &str, value: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("{value}\n")).unwrap();
}

/// A virtual machine: no cpufreq, and microcode the hypervisor left at all ones.
fn guest(root: &Path) {
    for (path, value) in [
        ("etc/os-release", BAZZITE),
        ("proc/sys/kernel/osrelease", "7.3.9-ogc1.1.fc45.x86_64"),
        (
            "proc/cpuinfo",
            "processor\t: 0\nvendor_id\t: GenuineIntel\ncpu family\t: 6\nmodel\t\t: 183\n\
             stepping\t: 1\nmicrocode\t: 0xffffffff\n",
        ),
        ("proc/meminfo", "MemTotal:       16303412 kB"),
        ("proc/sys/vm/swappiness", "42"),
        ("sys/devices/system/cpu/online", "0"),
        ("sys/devices/system/node/online", "0"),
        ("sys/devices/system/node/node0/cpulist", "0"),
        (
            "sys/kernel/mm/transparent_hugepage/enabled",
            "[always] madvise never",
        ),
    ] {
        write(root, path, value);
    }
    write(root, &format!("{CORE}/core_id"), "0");
    write(
        root,
        "measurements.json",
        r#"{"cores":{},"llc_latency_ns":{},"memory_mib_per_second":8400}"#,
    );
}

fn tuner(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(args)
        .arg("--sysroot")
        .arg(root)
        .output()
        .unwrap()
}

fn json_of(result: Output) -> Json {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn serve(root: &Path, store: &str, input: &[u8]) -> Output {
    let mut service = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(["serve", "--out-dir", store, "--sysroot"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The service may already have refused to start.
    let _ = service.stdin.take().unwrap().write_all(input);
    service.wait_with_output().unwrap()
}

#[test]
fn the_distribution_is_read_from_etc_then_usr_lib() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    assert_eq!(Distribution::read(root), None);
    write(root, "usr/lib/os-release", "ID='fedora'");
    assert_eq!(Distribution::read(root), Some(Distribution::Fedora));
    write(root, "etc/os-release", "# no identity here");
    assert_eq!(Distribution::read(root), Some(Distribution::Fedora));
    write(root, "etc/os-release", BAZZITE);
    assert_eq!(Distribution::read(root), Some(Distribution::Bazzite));
    write(
        root,
        "etc/os-release",
        "ID=nika\nID_LIKE=\"bazzite fedora\"",
    );
    assert_eq!(Distribution::read(root), Some(Distribution::Bazzite));
    write(root, "etc/os-release", "ID=haiku");
    assert_eq!(Distribution::read(root), Some(Distribution::Other));
}

/// Earlier binaries hashed an unread distribution, so naming it must not reject
/// the plans they stored.
#[test]
fn naming_the_distribution_changes_no_hash() {
    let unread = Evidence::default();
    let mut read = Evidence::default();
    read.software.distribution = Some(Distribution::Bazzite);
    assert_eq!(
        Fingerprint::new(unread).hashes().unwrap(),
        Fingerprint::new(read).hashes().unwrap()
    );
}

#[test]
fn a_hardware_gpu_is_preferred_to_an_integrated_one_and_to_llvmpipe() {
    let hybrid = Graphics::from_report(&Ok(HYBRID.into()));
    let chosen = hybrid.preferred().unwrap();
    assert_eq!(
        (chosen.vendor_id, chosen.device_type),
        (0x10de, DeviceType::Discrete)
    );
    let both = Graphics::from_report(&Ok(format!("{LLVMPIPE}\n{HYBRID}")));
    assert!(both.devices.len() > hybrid.devices.len());
    assert_eq!(both.preferred(), Some(chosen));

    let mut without_discrete = both.clone();
    without_discrete
        .devices
        .retain(|device| device.device_type != DeviceType::Discrete);
    assert_eq!(
        without_discrete.preferred().unwrap().device_type,
        DeviceType::Integrated
    );
    let software = Graphics::from_report(&Ok(LLVMPIPE.into()));
    assert_eq!(software.preferred().unwrap().device_type, DeviceType::Cpu);
    assert_eq!(Graphics::not_run().preferred(), None);
}

#[test]
fn a_guest_without_cpufreq_compiles_applies_and_serves() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    guest(root);
    let store = root.join("store");
    let store = store.to_str().unwrap();
    let measurements = root.join("measurements.json");
    let compiled = json_of(tuner(
        root,
        &[
            "calibrate",
            "--out-dir",
            store,
            "--calibration-fixture",
            measurements.to_str().unwrap(),
        ],
    ));
    let plans = compiled["plans"].as_array().unwrap();
    assert_eq!(plans.len(), 3);
    for plan in plans {
        let profile = plan["profile"].as_str().unwrap();
        let command = if profile == "balanced" {
            "apply"
        } else {
            "approve-profile"
        };
        json_of(tuner(
            root,
            &[
                command,
                "--profile",
                profile,
                "--out-dir",
                store,
                "--approve-plan",
                plan["plan_hash"].as_str().unwrap(),
            ],
        ));
    }
    let served = serve(root, store, b"performance\nquit\n");
    assert!(served.status.success());
    let report: Json = serde_json::from_slice(&served.stdout).unwrap();
    assert!(report["state"].is_string(), "{report}");
}

#[test]
fn serve_offers_the_plans_that_exist() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    guest(root);
    let store = root.join("store");
    let store = store.to_str().unwrap();
    let empty = serve(root, store, b"quit\n");
    assert!(!empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stderr).contains("No compiled plans"));

    json_of(tuner(
        root,
        &["compile", "--profile", "balanced", "--out-dir", store],
    ));
    let served = serve(root, store, b"battery\nquit\n");
    assert!(
        served.status.success(),
        "{}",
        String::from_utf8_lossy(&served.stderr)
    );
    let reply: Json = serde_json::from_slice(&served.stdout).unwrap();
    assert_eq!(reply, json!({"error": "profile_not_compiled"}));
}

/// Calibration refuses to run as root and the system store belongs to root, so
/// the measurements have to cross over. Only they do: the plans are rebuilt.
#[test]
fn calibration_moves_to_another_store_and_yields_the_same_plans() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    guest(root);
    let (user, system) = (root.join("user"), root.join("system"));
    let measured = json_of(tuner(
        root,
        &[
            "calibrate",
            "--out-dir",
            user.to_str().unwrap(),
            "--calibration-fixture",
            root.join("measurements.json").to_str().unwrap(),
        ],
    ));
    let import = |file: &str| {
        tuner(
            root,
            &[
                "compile",
                "--out-dir",
                system.to_str().unwrap(),
                "--calibration",
                file,
            ],
        )
    };
    let file = measured["calibration_path"].as_str().unwrap();
    let imported = json_of(import(file));
    for (index, plan) in measured["plans"].as_array().unwrap().iter().enumerate() {
        assert_eq!(imported[index]["plan_hash"], plan["plan_hash"]);
    }
    // The imported entry is stored, so later commands need no flag.
    fs::remove_dir_all(&user).unwrap();
    let again = json_of(tuner(
        root,
        &["compile", "--out-dir", system.to_str().unwrap()],
    ));
    assert_eq!(again[0]["plan_hash"], imported[0]["plan_hash"]);

    let altered = root.join("altered.json");
    let stored = system.join(
        Path::new(file)
            .strip_prefix(&user)
            .expect("the calibration is inside its store"),
    );
    let text = fs::read_to_string(stored).unwrap().replace("8400", "8401");
    fs::write(&altered, text).unwrap();
    assert!(!import(altered.to_str().unwrap()).status.success());
}

/// Stands in for `nika-aotd.socket`: one connection becomes the standard input
/// and output of one `serve`.
#[cfg(unix)]
#[test]
fn a_launcher_switches_through_the_socket_and_reads_the_guard() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixListener;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    guest(root);
    let store = root.join("store");
    let compiled = json_of(tuner(
        root,
        &[
            "calibrate",
            "--profile",
            "balanced",
            "--out-dir",
            store.to_str().unwrap(),
            "--calibration-fixture",
            root.join("measurements.json").to_str().unwrap(),
        ],
    ));
    json_of(tuner(
        root,
        &[
            "apply",
            "--profile",
            "balanced",
            "--out-dir",
            store.to_str().unwrap(),
            "--approve-plan",
            compiled["plans"][0]["plan_hash"].as_str().unwrap(),
        ],
    ));
    let socket = root.join("aotd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let request = |profile: &str| {
        let client = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
            .args(["request-profile", profile, "--socket"])
            .arg(&socket)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (stream, _) = listener.accept().unwrap();
        let status = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
            .args(["serve", "--out-dir", store.to_str().unwrap(), "--sysroot"])
            .arg(root)
            .stdin(OwnedFd::from(stream.try_clone().unwrap()))
            .stdout(OwnedFd::from(stream))
            .status()
            .unwrap();
        assert!(status.success());
        client.wait_with_output().unwrap()
    };
    let switched = json_of(request("balanced"));
    assert_eq!(switched["state"], "committed");

    let refused = request("battery");
    assert!(!refused.status.success());
    let reply: Json = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(reply["error"], "profile_not_compiled");
}
