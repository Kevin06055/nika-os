use super::{FsBackend, CGROUP, WORKLOAD};
use serde::Serialize;
use std::{fs, io};

/// Outcome of preparing the launcher's cgroup. Every variant is a normal
/// result: a host without cgroup v2 keeps running with affinity skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provision {
    Ready,
    /// The group exists but the kernel exposes no `cpuset.cpus` in it.
    InterfaceMissing,
    /// No cgroup v2 hierarchy is mounted.
    Unmounted,
    ControllerUnavailable,
    Unwritable,
}

fn lists_cpuset(controllers: &str) -> bool {
    controllers.split_whitespace().any(|name| name == "cpuset")
}

impl FsBackend {
    pub fn provision_workload_cgroup(&mut self) -> Provision {
        let Ok(available) = self.read(&format!("{CGROUP}/cgroup.controllers")) else {
            return Provision::Unmounted;
        };
        if !lists_cpuset(&available) {
            return Provision::ControllerUnavailable;
        }
        let control = format!("{CGROUP}/cgroup.subtree_control");
        let Ok(enabled) = self.read(&control) else {
            return Provision::Unwritable;
        };
        if !lists_cpuset(&enabled) && self.write_bytes(&control, b"+cpuset\n").is_err() {
            return Provision::Unwritable;
        }
        if self.create_workload_directory().is_err() {
            return Provision::Unwritable;
        }
        if self.read(&format!("{WORKLOAD}/cpuset.cpus")).is_ok() {
            Provision::Ready
        } else {
            Provision::InterfaceMissing
        }
    }

    fn create_workload_directory(&self) -> io::Result<()> {
        let parent = self.root.join(CGROUP);
        // A fixture must never reach the host hierarchy through a link.
        if !self.live && parent.canonicalize()? != parent {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        match fs::create_dir(self.root.join(WORKLOAD)) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => Ok(()),
        }
    }
}
