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

/// Lines as `nika_host_runner` prints them, first proof and final count.
const RUNNER: &str = "Win32 | S: filter, Esc: quit
event=surface_report json={\"vendor_id\":4098,\"device_id\":29631,\"image_count\":2,\"wait_method\":\"present_wait2\",\"completed_waits\":1}
frames=90 fps=60 avg_ms=16.6
event=surface_report json={\"vendor_id\":4098,\"device_id\":29631,\"image_count\":3,\"wait_method\":\"present_wait2\",\"completed_waits\":89}
";

#[test]
fn a_runner_log_proves_the_surface_to_the_contract() {
    let launcher = Launcher::new(Profile::Balanced);
    let feedback = |log: &str| {
        fs::write(launcher.root.path().join("runner.log"), log).unwrap();
        let record = launcher.record(&[
            "--present-path",
            "vulkan-host",
            "--limiter",
            "nika-pace",
            "--surface-report",
            "runner.log",
        ]);
        record["nika_pace"]["feedback"].as_str().unwrap().to_owned()
    };
    assert_eq!(feedback(RUNNER), "present_wait");
    let fence = RUNNER.replace("present_wait2", "render_fence");
    assert_eq!(feedback(&fence), "clock_only");
    // The bare record works too.
    let bare = include_str!("fixtures/presenter-present-wait2.json");
    assert_eq!(feedback(bare), "present_wait");
}

#[test]
fn a_surface_report_without_proof_is_refused() {
    let launcher = Launcher::new(Profile::Balanced);
    let refused = |log: &str, path: &str| {
        fs::write(launcher.root.path().join("runner.log"), log).unwrap();
        let output = launcher.run(&["--present-path", path, "--surface-report", "runner.log"]);
        assert!(!output.status.success(), "{log}");
        String::from_utf8(output.stderr).unwrap()
    };
    let untried = RUNNER.replace("\"completed_waits\":89", "\"completed_waits\":0");
    assert!(refused(&untried, "vulkan-host").contains("not completed"));
    assert!(refused("frames=90 fps=60\n", "vulkan-host").contains("No surface report"));
    // A broken newest record is not replaced by an older one.
    let broken = RUNNER.replace("\"image_count\":3", "\"image_count\":?");
    assert!(refused(&broken, "vulkan-host").contains("No surface report"));
    assert!(refused(RUNNER, "ps1-host").contains("no Vulkan surface"));
    assert!(!launcher
        .run(&["--surface-report", "runner.log"])
        .status
        .success());
}

fn guard_of(report: &str) -> (bool, String) {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .arg("pacing-guard")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(report.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let name = String::from_utf8(output.stdout).unwrap();
    (output.status.success(), name.trim_end().to_owned())
}

#[test]
fn a_wrapper_can_read_the_guard_from_a_switch_report() {
    let ok = |name: &str| (true, name.to_owned());
    // Reports leave the field out when nothing is contested.
    assert_eq!(guard_of(r#"{"state":"committed"}"#), ok("clear"));
    let contested = "{\n  \"state\": \"contested\",\n  \"pacing_guard\": \"downgrade\"\n}\n";
    assert_eq!(guard_of(contested), ok("downgrade"));
    // `serve` answers one line per switch; the newest one counts.
    let served =
        "{\"state\":\"committed\"}\n{\"state\":\"contested\",\"pacing_guard\":\"yield\"}\n";
    assert_eq!(guard_of(served), ok("yield"));
    // Whatever cannot be read still yields a usable, safe value.
    for unreadable in ["", "not json", r#"{"error":"Busy"}"#, "{\"state\":"] {
        assert_eq!(
            guard_of(unreadable),
            (false, "yield".into()),
            "{unreadable}"
        );
    }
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
