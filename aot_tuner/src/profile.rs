use crate::calibration::{Calibration, Source, Thresholds};
use crate::fingerprint::{FingerprintHashes, Hash};
use crate::kernel::{format_cpus, Backend, Disk, Driver, FsBackend, Reading, Skip, Target, Value};
use crate::pace::Contract;
use crate::planner::Profile;
use crate::power::{self, LimiterOwner, Pacing, Scheduler};
use crate::topology::{CoreType, Topology};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfilePlan {
    schema: u16,
    pub profile: Profile,
    pub h_hw: String,
    pub fingerprint: String,
    pub affinity: Affinity,
    pub steps: Vec<Step>,
    pub skipped: Vec<CompileSkip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthesis: Option<Synthesis>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Workload {
    #[default]
    General,
    NikaInteractive,
    NikaRelinked,
}

impl Workload {
    pub fn name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::NikaInteractive => "nika-interactive",
            Self::NikaRelinked => "nika-relinked",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Synthesis {
    pub workload: Workload,
    pub calibration: Option<CalibrationRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationRef {
    pub digest: Hash,
    pub source: Source,
    pub thresholds: Thresholds,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Affinity {
    pub performance_cores: String,
    pub efficiency_cores: String,
    pub selected: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub target: Target,
    pub value: Value,
    pub prerequisites: Vec<Target>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompileSkip {
    pub target: Option<Target>,
    pub domain: Domain,
    pub reason: Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Cpu,
    Affinity,
    Memory,
    Storage,
    Pcie,
    Gpu,
}

impl Domain {
    fn for_target(target: Target) -> Self {
        match target {
            Target::CpuPolicy { .. } | Target::Boost | Target::IntelNoTurbo => Self::Cpu,
            Target::WorkloadCpus => Self::Affinity,
            Target::BlockScheduler { .. } => Self::Storage,
            Target::Aspm => Self::Pcie,
            Target::GpuRuntimePm { .. } => Self::Gpu,
            _ => Self::Memory,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub plan_hash: String,
    pub plan: ProfilePlan,
}

impl Artifact {
    pub fn validated_hash(&self) -> Option<Hash> {
        let actual = Hash::of(&self.plan).ok()?;
        let mut seen = BTreeSet::new();
        if !matches!(
            (self.plan.schema, &self.plan.synthesis),
            (1, None) | (2, Some(_))
        ) || Hash::parse_hex(&self.plan_hash) != Some(actual)
            || Hash::parse_hex(&self.plan.h_hw).is_none()
            || Hash::parse_hex(&self.plan.fingerprint).is_none()
            || self.plan.steps.len() > 1024
            || self
                .plan
                .steps
                .windows(2)
                .any(|steps| steps[0].target >= steps[1].target)
            || self.plan.steps.iter().any(|step| {
                !step.target.valid(&step.value)
                    || step
                        .prerequisites
                        .iter()
                        .any(|target| !seen.contains(target))
                    || !seen.insert(step.target)
            })
        {
            return None;
        }
        Some(actual)
    }

    pub fn calibration(&self) -> Option<&CalibrationRef> {
        self.plan.synthesis.as_ref()?.calibration.as_ref()
    }

    pub fn workload(&self) -> Workload {
        self.plan
            .synthesis
            .as_ref()
            .map_or(Workload::General, |synthesis| synthesis.workload)
    }

    pub fn launcher_profile(&self, limiter: LimiterOwner) -> LauncherProfile<'_> {
        let policy = power::policy(self.plan.profile);
        LauncherProfile {
            schema: 2,
            plan_hash: &self.plan_hash,
            h_hw: &self.plan.h_hw,
            profile: self.plan.profile,
            workload: self.workload(),
            calibration_digest: self
                .calibration()
                .map(|calibration| calibration.digest.to_string()),
            cpus: self.plan.affinity.selected.as_deref(),
            latency_sensitive: self.plan.profile != Profile::Battery
                && self.workload() == Workload::NikaInteractive,
            prefer_local_numa: self
                .calibration()
                .is_some_and(|calibration| calibration.thresholds.prefer_local_numa),
            irq_policy: "preserve",
            transparent_hugepages: self
                .plan
                .steps
                .iter()
                .find(|step| step.target == Target::Thp)
                .map(|step| step.value.primary.as_str()),
            pacing: power::pacing(self.plan.profile, limiter),
            hugepages: Hugepages {
                advise: policy.advise_hugepages,
                compaction_proactiveness: policy.compaction_proactiveness,
            },
            scheduler: SchedulerChoice {
                name: policy.scheduler,
                mode: policy.scx_mode as u32,
            },
            nika_pace: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LauncherProfile<'a> {
    pub schema: u16,
    pub plan_hash: &'a str,
    pub h_hw: &'a str,
    pub profile: Profile,
    pub workload: Workload,
    pub calibration_digest: Option<String>,
    pub cpus: Option<&'a str>,
    pub latency_sensitive: bool,
    pub prefer_local_numa: bool,
    pub irq_policy: &'static str,
    pub transparent_hugepages: Option<&'a str>,
    pub pacing: Pacing,
    pub hugepages: Hugepages,
    pub scheduler: SchedulerChoice,
    /// Present only when the launcher names a presentation path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nika_pace: Option<Contract>,
}

#[derive(Debug, Serialize)]
pub struct Hugepages {
    pub advise: bool,
    pub compaction_proactiveness: u8,
}

#[derive(Debug, Serialize)]
pub struct SchedulerChoice {
    pub name: Scheduler,
    pub mode: u32,
}

pub fn compile(
    backend: &FsBackend,
    hashes: FingerprintHashes,
    profile: Profile,
) -> serde_json::Result<Artifact> {
    Snapshot::capture(backend).compile(hashes, profile)
}

pub struct Snapshot {
    topology: Option<Topology>,
    readings: BTreeMap<Target, Result<Reading, Skip>>,
}

impl Snapshot {
    pub fn capture(backend: &FsBackend) -> Self {
        Self::from_backend(backend, backend.targets(), backend.topology().ok())
    }

    pub fn from_backend(
        backend: &impl Backend,
        targets: Vec<Target>,
        topology: Option<Topology>,
    ) -> Self {
        let readings = targets
            .into_iter()
            .map(|target| (target, backend.observe(target)))
            .collect();
        Self { topology, readings }
    }

    pub fn compile(
        &self,
        hashes: FingerprintHashes,
        profile: Profile,
    ) -> serde_json::Result<Artifact> {
        compile_snapshot(
            &self.readings,
            self.topology.as_ref(),
            hashes,
            Policy::new(profile, Workload::General, None),
        )
    }

    pub fn topology(&self) -> Option<&Topology> {
        self.topology.as_ref()
    }

    pub fn compile_with(
        &self,
        hashes: FingerprintHashes,
        profile: Profile,
        workload: Workload,
        calibration: Option<&Calibration>,
    ) -> std::io::Result<Artifact> {
        if let Some(calibration) = calibration {
            calibration.validate(hashes.h_hw)?;
            let topology = self.topology().map(Hash::of).transpose()?;
            if calibration.evidence.topology.is_some() && calibration.evidence.topology != topology
            {
                return Err(crate::calibration::invalid(
                    "cached calibration topology differs from discovery",
                ));
            }
        }
        Ok(compile_snapshot(
            &self.readings,
            self.topology(),
            hashes,
            Policy::new(profile, workload, calibration),
        )?)
    }
}

#[derive(Clone, Copy)]
struct Policy<'a> {
    profile: Profile,
    workload: Workload,
    calibration: Option<&'a Calibration>,
}

impl<'a> Policy<'a> {
    fn new(profile: Profile, workload: Workload, calibration: Option<&'a Calibration>) -> Self {
        Self {
            profile,
            workload,
            calibration,
        }
    }

    fn thresholds(self) -> Option<&'a Thresholds> {
        self.calibration.map(|value| &value.evidence.thresholds)
    }
}

fn compile_snapshot(
    readings: &BTreeMap<Target, Result<Reading, Skip>>,
    topology: Option<&Topology>,
    hashes: FingerprintHashes,
    policy: Policy<'_>,
) -> serde_json::Result<Artifact> {
    let affinity = affinity(topology, policy);
    let multi_node = topology.is_some_and(|graph| {
        graph
            .numa_nodes
            .iter()
            .filter(|node| !node.cpus.is_empty())
            .count()
            > 1
    });
    let mut steps = Vec::new();
    let mut skipped = Vec::new();
    let mut cpu = Vec::new();
    for (&target, reading) in readings {
        let choice = match reading {
            Ok(reading) => choose(target, reading, policy, &affinity, multi_node)
                .ok_or(Skip::CapabilityMismatch),
            Err(reason) => Err(*reason),
        };
        match choice {
            Ok(value) => {
                let prerequisites = if matches!(target, Target::Boost | Target::IntelNoTurbo) {
                    cpu.clone()
                } else {
                    Vec::new()
                };
                if matches!(target, Target::CpuPolicy { .. }) {
                    cpu.push(target);
                }
                steps.push(Step {
                    target,
                    value,
                    prerequisites,
                });
            }
            Err(reason) => skipped.push(CompileSkip {
                target: Some(target),
                domain: Domain::for_target(target),
                reason,
            }),
        }
    }
    for domain in [Domain::Cpu, Domain::Storage, Domain::Gpu] {
        let found = steps
            .iter()
            .any(|step| Domain::for_target(step.target) == domain)
            || skipped.iter().any(|entry| entry.domain == domain);
        if !found {
            skipped.push(CompileSkip {
                target: None,
                domain,
                reason: Skip::Absent,
            });
        }
    }
    let synthesis =
        (policy.workload != Workload::General || policy.calibration.is_some()).then(|| Synthesis {
            workload: policy.workload,
            calibration: policy.calibration.map(|value| CalibrationRef {
                digest: value.digest,
                source: value.evidence.source,
                thresholds: value.evidence.thresholds.clone(),
            }),
        });
    let plan = ProfilePlan {
        schema: if synthesis.is_some() { 2 } else { 1 },
        profile: policy.profile,
        h_hw: hashes.h_hw.to_string(),
        fingerprint: hashes.full.to_string(),
        affinity,
        steps,
        skipped,
        synthesis,
    };
    Ok(Artifact {
        plan_hash: Hash::of(&plan)?.to_string(),
        plan,
    })
}

fn choose(
    target: Target,
    reading: &Reading,
    policy: Policy<'_>,
    affinity: &Affinity,
    multi_node: bool,
) -> Option<Value> {
    let profile = policy.profile;
    let thresholds = policy.thresholds();
    let profile_index = match profile {
        Profile::Performance => 0,
        Profile::Balanced => 1,
        Profile::Battery => 2,
    };
    let pick = |values: [&str; 3]| values[profile_index].to_owned();
    let first_supported = |choices: &[&str], advertised: &[String]| {
        choices
            .iter()
            .find(|value| advertised.iter().any(|supported| supported == **value))
            .map(|s| (*s).to_owned())
    };
    let mut secondary = None;
    let primary = match target {
        Target::CpuPolicy { driver, .. } => {
            let preferences: &[&str] = match profile {
                Profile::Performance => &["performance"],
                Profile::Balanced => &["schedutil", "powersave"],
                Profile::Battery => &["powersave", "schedutil"],
            };
            let governor = first_supported(preferences, &reading.choices)?;
            if reading.current.secondary.is_some() {
                let preferences: &[&str] =
                    if governor == "performance" && driver == Driver::IntelPstate {
                        &["performance"]
                    } else {
                        match profile {
                            Profile::Performance => &["performance", "balance_performance"],
                            Profile::Balanced
                                if policy.workload == Workload::NikaRelinked
                                    && thresholds.is_some_and(|value| {
                                        value.low_bandwidth || value.conserve_boost
                                    }) =>
                            {
                                &["balance_power", "balance_performance", "default"]
                            }
                            Profile::Balanced => &["balance_performance", "default"],
                            Profile::Battery => &["power", "balance_power"],
                        }
                    };
                secondary = Some(first_supported(preferences, &reading.secondary_choices)?);
            }
            governor
        }
        Target::Boost | Target::IntelNoTurbo => {
            let enabled = profile != Profile::Battery
                && !(profile == Profile::Balanced
                    && thresholds.is_some_and(|value| value.conserve_boost));
            if enabled == (target == Target::Boost) {
                "1"
            } else {
                "0"
            }
            .to_owned()
        }
        Target::WorkloadCpus => affinity.selected.clone()?,
        Target::Thp => power::policy(profile).thp.to_owned(),
        Target::CompactionProactiveness => {
            power::policy(profile).compaction_proactiveness.to_string()
        }
        Target::Swappiness => pick(["20", "60", "80"]),
        Target::DirtyRatios => {
            if thresholds.is_some_and(|value| value.low_bandwidth) {
                secondary = Some(pick(["5", "4", "3"]));
                pick(["12", "10", "8"])
            } else {
                secondary = Some(pick(["8", "5", "4"]));
                pick(["20", "12", "10"])
            }
        }
        Target::NumaBalancing
            if multi_node && thresholds.is_some_and(|value| value.prefer_local_numa) =>
        {
            "1".into()
        }
        Target::NumaBalancing if multi_node => pick(["1", "1", "0"]),
        Target::NumaBalancing => return None,
        Target::BlockScheduler { disk, .. } => {
            let preferences: &[&str] = match (disk, profile) {
                (Disk::Nvme { .. }, Profile::Performance)
                    if policy.workload == Workload::NikaInteractive
                        || thresholds.is_some_and(|value| value.prefer_deadline_on_nvme) =>
                {
                    &["mq-deadline", "none"]
                }
                (Disk::Nvme { .. }, Profile::Performance) => &["none", "mq-deadline"],
                (Disk::Nvme { .. }, Profile::Balanced | Profile::Battery) => {
                    &["mq-deadline", "none"]
                }
                (Disk::Sata { .. }, Profile::Performance)
                    if policy.workload == Workload::NikaInteractive
                        && policy
                            .calibration
                            .is_some_and(|data| data.evidence.metrics.rotational_device_seen) =>
                {
                    &["bfq", "mq-deadline"]
                }
                (Disk::Sata { .. }, Profile::Performance) => &["mq-deadline", "bfq"],
                (Disk::Sata { .. }, _) => &["bfq", "mq-deadline"],
            };
            first_supported(preferences, &reading.choices)?
        }
        Target::Aspm => pick(["performance", "default", "powersupersave"]),
        Target::GpuRuntimePm { .. } => pick(["on", "auto", "auto"]),
    };
    let value = Value { primary, secondary };
    reading.supports(target, &value).then_some(value)
}

fn affinity(topology: Option<&Topology>, policy: Policy<'_>) -> Affinity {
    let mut performance = BTreeMap::<u16, BTreeSet<u16>>::new();
    let mut efficiency = BTreeMap::<u16, BTreeSet<u16>>::new();
    let mut selected = None;
    if let Some(graph) = topology {
        let memberships: BTreeMap<_, _> = graph
            .threads
            .iter()
            .map(|thread| (thread.cpu, thread.llc))
            .collect();
        for core in &graph.cores {
            let Some(Some(llc)) = memberships.get(&core.id).copied() else {
                continue;
            };
            if !core
                .siblings
                .iter()
                .all(|cpu| memberships.get(cpu) == Some(&Some(llc)))
            {
                continue;
            }
            let domains = match core.core_type {
                CoreType::Performance | CoreType::Kernel(0x40) => &mut performance,
                CoreType::Efficiency | CoreType::Kernel(0x20) => &mut efficiency,
                _ => continue,
            };
            domains.entry(llc).or_default().extend(&core.siblings);
        }
        let best_domain = |domains: &BTreeMap<u16, BTreeSet<u16>>| {
            let score = |id: u16, cpus: &BTreeSet<u16>| {
                let metrics = &policy.calibration?.evidence.metrics;
                if policy.workload == Workload::NikaInteractive
                    || policy.profile == Profile::Battery
                {
                    return metrics
                        .llc_latency_ns
                        .get(&id)
                        .map(|value| u32::MAX - value);
                }
                graph
                    .cores
                    .iter()
                    .filter(|core| core.siblings.is_subset(cpus))
                    .filter_map(|core| metrics.cores.get(&core.id))
                    .filter(|sample| sample.spread_permille <= 250)
                    .map(|sample| sample.operations_per_us)
                    .max()
            };
            let calibrated = domains.iter().all(|(&id, cpus)| score(id, cpus).is_some());
            domains
                .iter()
                .max_by_key(|(id, cpus)| {
                    (
                        if calibrated {
                            score(**id, cpus).unwrap_or_default()
                        } else {
                            0
                        },
                        cpus.len(),
                        Reverse(**id),
                    )
                })
                .map(|(_, cpus)| format_cpus(cpus))
        };
        selected = match policy.profile {
            Profile::Performance => best_domain(&performance),
            Profile::Battery => best_domain(&efficiency),
            Profile::Balanced
                if policy.workload == Workload::NikaInteractive
                    && policy
                        .thresholds()
                        .is_some_and(|value| value.smt_contention)
                    && !performance.is_empty() =>
            {
                best_domain(&performance)
            }
            Profile::Balanced
                if !memberships.is_empty() && memberships.values().all(Option::is_some) =>
            {
                Some(format_cpus(&memberships.keys().copied().collect()))
            }
            Profile::Balanced => None,
        };
    }
    let all = |domains: BTreeMap<u16, BTreeSet<u16>>| {
        format_cpus(&domains.into_values().flatten().collect())
    };
    Affinity {
        performance_cores: all(performance),
        efficiency_cores: all(efficiency),
        selected,
    }
}
