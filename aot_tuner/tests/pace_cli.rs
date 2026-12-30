//! `launch-profile` carries the pacing contract only when a path is named.

use aot_tuner::fingerprint::{Evidence, Fingerprint};
use aot_tuner::kernel::FsBackend;
use aot_tuner::planner::Profile;
use aot_tuner::profile::compile;
use serde_json::Value as Json;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use tempfile::TempDir;

struct Launcher {
    root: TempDir,
    plan: PathBuf,
}

impl Launcher {
    fn new(profile: Profile) -> Self {
        let root = tempfile::tempdir().unwrap();
        let swappiness = root.path().join("proc/sys/vm/swappiness");
        fs::create_dir_all(swappiness.parent().unwrap()).unwrap();
        fs::write(swappiness, "60\n").unwrap();
        let backend = FsBackend::fixture(root.path()).unwrap();
        let hashes = Fingerprint::new(Evidence::default()).hashes().unwrap();
        let plan = root.path().join("plan.json");
        let artifact = compile(&backend, hashes, profile).unwrap();
        fs::write(&plan, serde_json::to_vec(&artifact).unwrap()).unwrap();
        fs::write(
            root.path().join("vulkan.txt"),
            include_str!("fixtures/vulkaninfo-radv-partial-aperture.txt"),
        )
        .unwrap();
        Self { root, plan }
    }

    fn run(&self, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
            .current_dir(self.root.path())
            .arg("launch-profile")
            .arg("--plan")
            .arg(&self.plan)
            .arg("--sysroot")
            .arg(self.root.path())
            .args(extra)
            .output()
            .unwrap()
    }

    fn record(&self, extra: &[&str]) -> Json {
        let output = self.run(extra);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

#[test]
fn the_default_record_is_unchanged() {
    let record = Launcher::new(Profile::Balanced).record(&["--limiter", "nika-pace"]);
    assert_eq!(record["schema"], 2);
    assert!(record.get("nika_pace").is_none());
    assert_eq!(record["pacing"]["spin_us"], 250);
}

#[test]
fn the_ps1_record_names_the_player_as_limiter() {
    let launcher = Launcher::new(Profile::Performance);
    let record = launcher.record(&["--present-path", "ps1-host"]);
    assert_eq!(record["nika_pace"]["role"], "observe");
    assert_eq!(record["nika_pace"]["path"], "ps1_host");
    assert_eq!(record["pacing"]["limiter_owner"], "guest_runtime");
    assert_eq!(record["pacing"], record["nika_pace"]["pacing"]);
    let refused = launcher.run(&["--present-path", "ps1-host", "--limiter", "nika-pace"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("already limits"));
}

#[test]
fn the_vulkan_record_takes_its_upload_path_from_a_supplied_report() {
    let launcher = Launcher::new(Profile::Performance);
    let record = launcher.record(&[
        "--present-path",
        "vulkan-host",
        "--limiter",
        "nika-pace",
        "--vulkan-report",
        "vulkan.txt",
    ]);
    let contract = &record["nika_pace"];
    assert_eq!(contract["role"], "pace");
    assert_eq!(contract["memory_class"], "discrete_split");
    assert_eq!(contract["upload"], "staged");
    // A saved report cannot stand in for a surface.
    assert_eq!(contract["feedback"], "clock_only");
    let discovered = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .current_dir(launcher.root.path())
        .args(["discover", "--sysfs", ".", "--vulkan-report", "vulkan.txt"])
        .output()
        .unwrap();
    let discovered: Json = serde_json::from_slice(&discovered.stdout).unwrap();
    assert!(discovered["graphics_hash"].is_string());
    assert_eq!(
        contract["graphics"]["graphics_hash"],
        discovered["graphics_hash"]
    );
}

#[test]
fn a_passed_on_guard_reaches_the_contract_and_an_unknown_one_yields() {
    let launcher = Launcher::new(Profile::Performance);
    let pacing = |guard: &[&str]| {
        let mut args = vec!["--present-path", "vulkan-host", "--limiter", "nika-pace"];
        args.extend(guard);
        let record = launcher.record(&args);
        let contract = &record["nika_pace"];
        (
            contract["guard"].as_str().unwrap().to_owned(),
            contract["pacing"]["spin_us"].as_u64().unwrap(),
        )
    };
    assert_eq!(pacing(&[]), ("clear".into(), 700));
    assert_eq!(
        pacing(&["--pacing-guard", "downgrade"]),
        ("downgrade".into(), 250)
    );
    assert_eq!(pacing(&["--pacing-guard", "surprise"]), ("yield".into(), 0));
    assert!(!launcher.run(&["--pacing-guard", "clear"]).status.success());
}

#[test]
fn a_report_without_a_path_and_unknown_paths_are_refused() {
    let launcher = Launcher::new(Profile::Balanced);
    for extra in [
        ["--vulkan-report", "vulkan.txt"],
        ["--present-path", "ps1-vulkan"],
    ] {
        assert!(!launcher.run(&extra).status.success());
    }
    let missing = launcher.run(&[
        "--present-path",
        "vulkan-host",
        "--vulkan-report",
        "absent.txt",
    ]);
    assert!(!missing.status.success(), "a bad path must not be ignored");
}
