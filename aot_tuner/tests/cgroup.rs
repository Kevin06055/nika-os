use aot_tuner::kernel::{Backend, FsBackend, Provision, Skip, Target};
use std::fs;
use std::path::Path;
use std::process::Command;

const CONTROLLERS: &str = "sys/fs/cgroup/cgroup.controllers";
const SUBTREE: &str = "sys/fs/cgroup/cgroup.subtree_control";
const WORKLOAD: &str = "sys/fs/cgroup/aot-tune-workload";

fn files(root: &Path, attributes: &[(&str, &str)]) {
    for (path, value) in attributes {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{value}\n")).unwrap();
    }
}

#[test]
fn an_unmounted_hierarchy_is_reported_and_left_alone() {
    let temp = tempfile::tempdir().unwrap();
    let mut backend = FsBackend::fixture(temp.path()).unwrap();
    assert_eq!(backend.provision_workload_cgroup(), Provision::Unmounted);
    assert!(!temp.path().join(WORKLOAD).exists());
    assert_eq!(
        backend.observe(Target::WorkloadCpus).unwrap_err(),
        Skip::Absent
    );
}

#[test]
fn a_kernel_without_the_cpuset_controller_creates_nothing() {
    let temp = tempfile::tempdir().unwrap();
    files(temp.path(), &[(CONTROLLERS, "cpu memory"), (SUBTREE, "")]);
    let mut backend = FsBackend::fixture(temp.path()).unwrap();
    assert_eq!(
        backend.provision_workload_cgroup(),
        Provision::ControllerUnavailable
    );
    assert!(!temp.path().join(WORKLOAD).exists());
}

#[test]
fn provisioning_enables_cpuset_and_creates_the_group() {
    let temp = tempfile::tempdir().unwrap();
    files(
        temp.path(),
        &[(CONTROLLERS, "cpuset cpu"), (SUBTREE, "cpu")],
    );
    let mut backend = FsBackend::fixture(temp.path()).unwrap();
    // A fixture directory has no kernel to populate the control files.
    assert_eq!(
        backend.provision_workload_cgroup(),
        Provision::InterfaceMissing
    );
    assert!(temp.path().join(WORKLOAD).is_dir());
    assert_eq!(
        fs::read_to_string(temp.path().join(SUBTREE)).unwrap(),
        "+cpuset\n"
    );
}

#[test]
fn provisioning_an_existing_group_is_idempotent_and_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    files(
        temp.path(),
        &[
            (CONTROLLERS, "cpuset cpu"),
            (SUBTREE, "cpuset cpu"),
            ("sys/fs/cgroup/aot-tune-workload/cpuset.cpus", ""),
        ],
    );
    let mut backend = FsBackend::fixture(temp.path()).unwrap();
    for _ in 0..2 {
        assert_eq!(backend.provision_workload_cgroup(), Provision::Ready);
    }
    assert_eq!(
        fs::read_to_string(temp.path().join(SUBTREE)).unwrap(),
        "cpuset cpu\n"
    );
}

#[test]
fn the_cli_reports_a_missing_hierarchy_without_failing() {
    let temp = tempfile::tempdir().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(["provision-cgroup", "--sysroot"])
        .arg(temp.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["status"], "unmounted");
}
