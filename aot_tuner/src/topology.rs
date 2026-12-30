use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub type CpuId = u16;
type CpuSet = BTreeSet<CpuId>;
const MAX_ATTRIBUTE_BYTES: u64 = 65_536;

/// A read-only view of Linux sysfs or a directory with the same layout.
pub struct Sysfs {
    root: PathBuf,
}

impl Sysfs {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_owned(),
        }
    }

    pub(crate) fn read(&self, attribute: &str) -> io::Result<String> {
        let mut contents = String::new();
        File::open(self.root.join(attribute))?
            .take(MAX_ATTRIBUTE_BYTES + 1)
            .read_to_string(&mut contents)?;
        if contents.len() as u64 > MAX_ATTRIBUTE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized sysfs attribute",
            ));
        }
        Ok(contents)
    }

    fn optional<T>(
        &self,
        attribute: &str,
        parse: impl FnOnce(&str) -> Result<T, TopologyError>,
    ) -> Result<Option<T>, TopologyError> {
        match self.read(attribute) {
            Ok(contents) => parse(contents.trim()).map(Some),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(TopologyError::Unreadable(err.kind())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopologyError {
    MissingOnlineCpus,
    MissingSiblings(CpuId),
    InvalidAttribute,
    Inconsistent,
    ChangedDuringProbe,
    Unreadable(io::ErrorKind),
}

impl fmt::Display for TopologyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for TopologyError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreType {
    Kernel(u32),
    Uniform,
    Efficiency,
    Intermediate,
    Performance,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HardwareThread {
    pub cpu: CpuId,
    pub core: CpuId,
    pub llc: Option<CpuId>,
    pub numa_node: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Core {
    pub id: CpuId,
    pub siblings: CpuSet,
    pub core_type: CoreType,
    pub max_khz: Option<u32>,
    pub llc_kib: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Domain {
    pub id: u16,
    pub cpus: CpuSet,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Topology {
    pub threads: Vec<HardwareThread>,
    pub cores: Vec<Core>,
    pub llc_domains: Vec<Domain>,
    pub numa_nodes: Vec<Domain>,
}

fn number<T: std::str::FromStr>(value: &str) -> Result<T, TopologyError> {
    value.parse().map_err(|_| TopologyError::InvalidAttribute)
}

pub(crate) fn cpu_list(value: &str) -> Result<CpuSet, TopologyError> {
    let mut cpus = CpuSet::new();
    if value.is_empty() {
        return Ok(cpus);
    }
    for entry in value.split(',') {
        let (first, last) = match entry.split_once('-') {
            Some((start, end)) => (number(start)?, number(end)?),
            None => {
                let cpu = number(entry)?;
                (cpu, cpu)
            }
        };
        if first > last {
            return Err(TopologyError::InvalidAttribute);
        }
        for cpu in first..=last {
            if !cpus.insert(cpu) {
                return Err(TopologyError::InvalidAttribute);
            }
        }
    }
    Ok(cpus)
}

fn cache_kib(value: &str) -> Result<u32, TopologyError> {
    if let Some(kib) = value.strip_suffix('K') {
        return number(kib);
    }
    if let Some(mib) = value.strip_suffix('M') {
        return number::<u32>(mib)?
            .checked_mul(1024)
            .ok_or(TopologyError::InvalidAttribute);
    }
    Err(TopologyError::InvalidAttribute)
}

#[derive(PartialEq, Eq)]
struct Cache {
    level: u8,
    cpus: CpuSet,
    kib: Option<u32>,
}

fn last_level_cache(
    sys: &Sysfs,
    cpu_path: &str,
    online: &CpuSet,
) -> Result<Option<Cache>, TopologyError> {
    let cache_path = format!("{cpu_path}/cache");
    let entries = match fs::read_dir(sys.root.join(&cache_path)) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(TopologyError::Unreadable(err.kind())),
    };
    let mut best: Option<Cache> = None;
    let mut ambiguous = false;
    for entry in entries {
        let entry = entry.map_err(|err| TopologyError::Unreadable(err.kind()))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name
            .strip_prefix("index")
            .and_then(|index| index.parse::<u8>().ok())
            .is_none()
        {
            continue;
        }
        let index = format!("{cache_path}/{name}");
        let kind = sys.optional(&format!("{index}/type"), |kind| match kind {
            "Data" | "Unified" => Ok(true),
            "Instruction" => Ok(false),
            _ => Err(TopologyError::InvalidAttribute),
        })?;
        if !kind.ok_or(TopologyError::InvalidAttribute)? {
            continue;
        }
        let level = sys
            .optional(&format!("{index}/level"), number)?
            .filter(|level| *level > 0)
            .ok_or(TopologyError::InvalidAttribute)?;
        if best.as_ref().is_some_and(|cache| cache.level > level) {
            continue;
        }
        let cpus = sys
            .optional(&format!("{index}/shared_cpu_list"), cpu_list)?
            .ok_or(TopologyError::InvalidAttribute)?;
        let cache = Cache {
            level,
            cpus: cpus.intersection(online).copied().collect(),
            kib: sys.optional(&format!("{index}/size"), cache_kib)?,
        };
        match &best {
            Some(other) if other.level == level => ambiguous |= *other != cache,
            _ => {
                best = Some(cache);
                ambiguous = false;
            }
        }
    }
    if ambiguous {
        Err(TopologyError::Inconsistent)
    } else {
        Ok(best)
    }
}

fn group_id(cpu: CpuId, cpus: &CpuSet) -> Result<CpuId, TopologyError> {
    if !cpus.contains(&cpu) {
        return Err(TopologyError::Inconsistent);
    }
    cpus.first().copied().ok_or(TopologyError::Inconsistent)
}

impl Topology {
    pub fn discover(sys: &Sysfs) -> Result<Self, TopologyError> {
        const ONLINE: &str = "devices/system/cpu/online";
        let online = sys
            .optional(ONLINE, cpu_list)?
            .filter(|cpus| !cpus.is_empty())
            .ok_or(TopologyError::MissingOnlineCpus)?;
        let mut numa_nodes = Vec::new();
        let mut node_for_cpu = BTreeMap::new();
        if let Some(nodes) = sys.optional("devices/system/node/online", cpu_list)? {
            for id in nodes {
                let listed = sys
                    .optional(&format!("devices/system/node/node{id}/cpulist"), cpu_list)?
                    .ok_or(TopologyError::InvalidAttribute)?;
                let cpus: CpuSet = listed.intersection(&online).copied().collect();
                for &cpu in &cpus {
                    if node_for_cpu.insert(cpu, id).is_some() {
                        return Err(TopologyError::Inconsistent);
                    }
                }
                numa_nodes.push(Domain { id, cpus });
            }
            if node_for_cpu.len() != online.len() {
                return Err(TopologyError::Inconsistent);
            }
        }
        let mut threads = Vec::new();
        let mut cores = BTreeMap::<CpuId, Core>::new();
        let mut caches = BTreeMap::<CpuId, Cache>::new();
        for &cpu in &online {
            let path = format!("devices/system/cpu/cpu{cpu}");
            let siblings = sys
                .optional(&format!("{path}/topology/thread_siblings_list"), cpu_list)?
                .ok_or(TopologyError::MissingSiblings(cpu))?;
            let siblings = siblings.intersection(&online).copied().collect();
            let core_id = group_id(cpu, &siblings)?;
            let cache = last_level_cache(sys, &path, &online)?;
            let mut llc = None;
            let mut llc_kib = None;
            if let Some(cache) = cache {
                let id = group_id(cpu, &cache.cpus)?;
                llc = Some(id);
                llc_kib = cache.kib;
                let registered = caches.entry(id).or_insert_with(|| Cache {
                    level: cache.level,
                    cpus: cache.cpus.clone(),
                    kib: cache.kib,
                });
                if *registered != cache {
                    return Err(TopologyError::Inconsistent);
                }
            }
            let core_type = sys
                .optional(&format!("{path}/topology/core_type"), number)?
                .map_or(CoreType::Unknown, CoreType::Kernel);
            let max_khz = sys
                .optional(&format!("{path}/cpufreq/cpuinfo_max_freq"), number)?
                .filter(|frequency| *frequency > 0);
            let core = cores.entry(core_id).or_insert_with(|| Core {
                id: core_id,
                siblings: siblings.clone(),
                core_type,
                max_khz,
                llc_kib,
            });
            if core.siblings != siblings || core.llc_kib != llc_kib {
                return Err(TopologyError::Inconsistent);
            }
            match (core.core_type, core_type) {
                (CoreType::Unknown, label) => core.core_type = label,
                (previous, label) if label != CoreType::Unknown && previous != label => {
                    return Err(TopologyError::Inconsistent);
                }
                _ => {}
            }
            core.max_khz = core.max_khz.max(max_khz);
            threads.push(HardwareThread {
                cpu,
                core: core_id,
                llc,
                numa_node: node_for_cpu.get(&cpu).copied(),
            });
        }
        let by_cpu: BTreeMap<_, _> = threads.iter().map(|thread| (thread.cpu, thread)).collect();
        for core in cores.values() {
            let representative = by_cpu[&core.id];
            if core.siblings.iter().any(|cpu| {
                let thread = by_cpu[cpu];
                thread.core != core.id
                    || thread.llc != representative.llc
                    || thread.numa_node != representative.numa_node
            }) {
                return Err(TopologyError::Inconsistent);
            }
        }
        for (&id, cache) in &caches {
            if cache.cpus.iter().any(|cpu| by_cpu[cpu].llc != Some(id)) {
                return Err(TopologyError::Inconsistent);
            }
        }
        if sys.optional(ONLINE, cpu_list)?.as_ref() != Some(&online) {
            return Err(TopologyError::ChangedDuringProbe);
        }
        let mut cores: Vec<_> = cores.into_values().collect();
        classify(&mut cores);
        Ok(Self {
            threads,
            cores,
            llc_domains: caches
                .into_iter()
                .map(|(id, cache)| Domain {
                    id,
                    cpus: cache.cpus,
                })
                .collect(),
            numa_nodes,
        })
    }
}

fn classify(cores: &mut [Core]) {
    let mut samples: Vec<_> = cores
        .iter()
        .enumerate()
        .filter_map(|(index, core)| core.max_khz.map(|khz| (khz, core.llc_kib, index)))
        .collect();
    samples.sort_unstable();
    let mut gaps: Vec<_> = samples
        .windows(2)
        .enumerate()
        .filter_map(|(index, pair)| {
            let gap = pair[1].0 - pair[0].0;
            // A conservative initial separation threshold. Cache distinguishes tied gaps.
            (u64::from(gap) * 10 >= u64::from(pair[1].0)).then_some((
                gap,
                pair[0].1.zip(pair[1].1).is_some_and(|(a, b)| a != b),
                index + 1,
            ))
        })
        .collect();
    gaps.sort_unstable_by(|a, b| b.cmp(a));
    let mut cuts: Vec<_> = gaps.into_iter().take(2).map(|(_, _, end)| end).collect();
    cuts.sort_unstable();
    let mut start = 0;
    let mut centers = Vec::new();
    for end in cuts.into_iter().chain(std::iter::once(samples.len())) {
        if start == end {
            return;
        }
        centers.push(mean_khz(&samples[start..end]));
        start = end;
    }
    let mut assignments = vec![0; samples.len()];
    for _ in 0..32 {
        let mut sums = vec![(0u64, 0u64); centers.len()];
        for (assignment, &(khz, _, _)) in assignments.iter_mut().zip(&samples) {
            let khz = u64::from(khz);
            *assignment = centers
                .iter()
                .enumerate()
                .min_by_key(|(_, center)| center.abs_diff(khz))
                .map_or(0, |(cluster, _)| cluster);
            sums[*assignment].0 += khz;
            sums[*assignment].1 += 1;
        }
        if sums.iter().any(|(_, count)| *count == 0) {
            return; // Keep the unlabelled cores unknown if a cluster collapsed.
        }
        let next: Vec<_> = sums.into_iter().map(|(sum, count)| sum / count).collect();
        if next == centers {
            let labels: &[CoreType] = match centers.len() {
                1 => &[CoreType::Uniform],
                2 => &[CoreType::Efficiency, CoreType::Performance],
                _ => &[
                    CoreType::Efficiency,
                    CoreType::Intermediate,
                    CoreType::Performance,
                ],
            };
            for (&cluster, &(_, _, index)) in assignments.iter().zip(&samples) {
                if cores[index].core_type == CoreType::Unknown {
                    cores[index].core_type = labels[cluster];
                }
            }
            return;
        }
        centers = next;
    }
}

fn mean_khz(samples: &[(u32, Option<u32>, usize)]) -> u64 {
    samples
        .iter()
        .map(|sample| u64::from(sample.0))
        .sum::<u64>()
        / samples.len() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clustering_keeps_missing_samples_unknown_and_preserves_kernel_labels() {
        let mut cores: Vec<_> = [
            Some(4000),
            Some(2000),
            None,
            Some(3000),
            Some(2050),
            Some(4000),
        ]
        .into_iter()
        .zip(0u16..)
        .map(|(max_khz, id)| Core {
            id,
            siblings: CpuSet::from([id]),
            core_type: CoreType::Unknown,
            max_khz,
            llc_kib: None,
        })
        .collect();
        cores[0].core_type = CoreType::Kernel(22);
        classify(&mut cores);
        assert_eq!(
            cores
                .into_iter()
                .map(|core| core.core_type)
                .collect::<Vec<_>>(),
            [
                CoreType::Kernel(22),
                CoreType::Efficiency,
                CoreType::Unknown,
                CoreType::Intermediate,
                CoreType::Efficiency,
                CoreType::Performance,
            ],
        );
    }

    #[test]
    fn cpu_lists_reject_overlaps_reversed_ranges_and_overflow() {
        for invalid in ["0-3,3", "3-0", "65536", "2,", "1-2-3"] {
            assert_eq!(cpu_list(invalid), Err(TopologyError::InvalidAttribute));
        }
        assert_eq!(cpu_list(""), Ok(CpuSet::new()));
        assert_eq!(cpu_list("0,3-5"), Ok(CpuSet::from([0, 3, 4, 5])));
    }
}
