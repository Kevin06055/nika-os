use crate::topology::{Sysfs, Topology, TopologyError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Supported,
    SupportedLimited,
    Unsupported,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    CpuTopology,
    CpuFreqGovernor,
    TransparentHugePages,
    FixtureStore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeReason {
    Observed,
    DiscoveryOnly,
    PartialTopology,
    Absent,
    Unreadable,
    InvalidEvidence,
    UnknownDriver,
    Denylisted,
    FixtureOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Driver {
    IntelPstate,
    IntelCpufreq,
    AmdPstate,
    AmdPstateEpp,
    AcpiCpufreq,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Performance,
    Powersave,
    Userspace,
    Ondemand,
    Conservative,
    Schedutil,
    Always,
    Madvise,
    Never,
}

fn governor(value: &str) -> Option<Choice> {
    Some(match value {
        "performance" => Choice::Performance,
        "powersave" => Choice::Powersave,
        "userspace" => Choice::Userspace,
        "ondemand" => Choice::Ondemand,
        "conservative" => Choice::Conservative,
        "schedutil" => Choice::Schedutil,
        _ => return None,
    })
}

fn thp_mode(value: &str) -> Option<Choice> {
    Some(match value {
        "always" => Choice::Always,
        "madvise" => Choice::Madvise,
        "never" => Choice::Never,
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CapabilityRecord {
    pub capability: Capability,
    pub status: CapabilityStatus,
    pub reason: ProbeReason,
    pub method: ProbeMethod,
    pub observed_at_unix_seconds: u64,
    pub kernel: Option<[u32; 3]>,
    pub driver: Option<Driver>,
    pub current: Option<Choice>,
    pub advertised: BTreeSet<Choice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeMethod {
    ReadOnlySysfs,
    InMemoryFixture,
}

#[derive(Default)]
pub struct Registry(BTreeMap<Capability, CapabilityRecord>);

pub struct Discovery {
    pub registry: Registry,
    pub topology: Result<Topology, TopologyError>,
}

impl Registry {
    pub fn discover(
        sys: &Sysfs,
        kernel: Option<[u32; 3]>,
        denied: &BTreeSet<Capability>,
    ) -> Discovery {
        use Capability::*;
        use CapabilityStatus::*;
        let topology = Topology::discover(sys);
        let mut registry = Self::default();
        let mut topology_record = record(CpuTopology, kernel, ProbeMethod::ReadOnlySysfs);
        (topology_record.status, topology_record.reason) = match &topology {
            Ok(graph)
                if graph
                    .threads
                    .iter()
                    .any(|thread| thread.llc.is_none() || thread.numa_node.is_none()) =>
            {
                (SupportedLimited, ProbeReason::PartialTopology)
            }
            Ok(_) => (Supported, ProbeReason::Observed),
            Err(TopologyError::MissingOnlineCpus) => (Unsupported, ProbeReason::Absent),
            Err(TopologyError::Unreadable(_)) => (Unknown, ProbeReason::Unreadable),
            Err(_) => (Unknown, ProbeReason::InvalidEvidence),
        };
        for mut result in [
            topology_record,
            probe_governor(sys, kernel),
            probe_thp(sys, kernel),
        ] {
            if denied.contains(&result.capability) {
                result.status = Unsupported;
                result.reason = ProbeReason::Denylisted;
            }
            registry.0.insert(result.capability, result);
        }
        Discovery { registry, topology }
    }

    /// Explicit synthetic capability. It is never returned by a sysfs probe.
    pub fn for_fixture() -> Self {
        let mut entry = record(Capability::FixtureStore, None, ProbeMethod::InMemoryFixture);
        entry.status = CapabilityStatus::Supported;
        entry.reason = ProbeReason::FixtureOnly;
        Self(BTreeMap::from([(entry.capability, entry)]))
    }

    pub fn records(&self) -> impl Iterator<Item = &CapabilityRecord> {
        self.0.values()
    }

    pub fn status(&self, capability: Capability) -> CapabilityStatus {
        self.0
            .get(&capability)
            .map_or(CapabilityStatus::Unknown, |entry| entry.status)
    }

    pub fn permits_read(&self, capability: Capability) -> bool {
        matches!(
            self.status(capability),
            CapabilityStatus::Supported | CapabilityStatus::SupportedLimited
        )
    }

    pub(crate) fn permits_fixture_write(&self) -> bool {
        self.status(Capability::FixtureStore) == CapabilityStatus::Supported
    }
}

fn record(
    capability: Capability,
    kernel: Option<[u32; 3]>,
    method: ProbeMethod,
) -> CapabilityRecord {
    CapabilityRecord {
        capability,
        method,
        kernel,
        driver: None,
        current: None,
        advertised: BTreeSet::new(),
        status: CapabilityStatus::Unknown,
        reason: ProbeReason::InvalidEvidence,
        observed_at_unix_seconds: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs()),
    }
}

fn read(sys: &Sysfs, path: &str) -> Result<String, (CapabilityStatus, ProbeReason)> {
    sys.read(path).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => (CapabilityStatus::Unsupported, ProbeReason::Absent),
        io::ErrorKind::InvalidData => (CapabilityStatus::Unknown, ProbeReason::InvalidEvidence),
        _ => (CapabilityStatus::Unknown, ProbeReason::Unreadable),
    })
}

fn probe_governor(sys: &Sysfs, kernel: Option<[u32; 3]>) -> CapabilityRecord {
    // This initial probe reports policy 0 only, with no assumptions about other policies.
    const POLICY: &str = "devices/system/cpu/cpufreq/policy0";
    let mut result = record(
        Capability::CpuFreqGovernor,
        kernel,
        ProbeMethod::ReadOnlySysfs,
    );
    let probe = (|| {
        let driver = read(sys, &format!("{POLICY}/scaling_driver"))?;
        result.driver = Some(match driver.trim() {
            "intel_pstate" => Driver::IntelPstate,
            "intel_cpufreq" => Driver::IntelCpufreq,
            "amd-pstate" => Driver::AmdPstate,
            "amd-pstate-epp" => Driver::AmdPstateEpp,
            "acpi-cpufreq" => Driver::AcpiCpufreq,
            _ => return Err((CapabilityStatus::Unknown, ProbeReason::UnknownDriver)),
        });
        let available = read(sys, &format!("{POLICY}/scaling_available_governors"))?;
        let active = read(sys, &format!("{POLICY}/scaling_governor"))?;
        let invalid = (CapabilityStatus::Unknown, ProbeReason::InvalidEvidence);
        let advertised = available
            .split_whitespace()
            .map(governor)
            .collect::<Option<BTreeSet<_>>>()
            .ok_or(invalid)?;
        let current = governor(active.trim())
            .filter(|value| advertised.contains(value))
            .ok_or(invalid)?;
        result.current = Some(current);
        result.advertised = advertised;
        Ok((
            CapabilityStatus::SupportedLimited,
            ProbeReason::DiscoveryOnly,
        ))
    })();
    (result.status, result.reason) = match probe {
        Ok(found) | Err(found) => found,
    };
    result
}

fn probe_thp(sys: &Sysfs, kernel: Option<[u32; 3]>) -> CapabilityRecord {
    let mut result = record(
        Capability::TransparentHugePages,
        kernel,
        ProbeMethod::ReadOnlySysfs,
    );
    match read(sys, "kernel/mm/transparent_hugepage/enabled") {
        Ok(contents) => {
            let mut advertised = BTreeSet::new();
            let mut current = None;
            for entry in contents.split_whitespace() {
                let selected = entry
                    .strip_prefix('[')
                    .and_then(|value| value.strip_suffix(']'));
                let Some(value) = thp_mode(selected.unwrap_or(entry)) else {
                    return result;
                };
                if !advertised.insert(value)
                    || (selected.is_some() && current.replace(value).is_some())
                {
                    return result;
                }
            }
            if let Some(active) = current {
                result.current = Some(active);
                result.advertised = advertised;
                result.status = CapabilityStatus::SupportedLimited;
                result.reason = ProbeReason::DiscoveryOnly;
            }
        }
        Err(reason) => (result.status, result.reason) = reason,
    }
    result
}
