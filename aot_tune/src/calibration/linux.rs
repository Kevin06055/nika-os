use super::{invalid, CoreSample, Metrics};
use crate::topology::{CpuId, Topology};
use rustix::thread::{sched_getaffinity, sched_setaffinity, CpuSet};
use std::hint::black_box;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CPU_SAMPLES: usize = 8;
const COMPUTE_OPS: u32 = 262_144;
const SMALL_WORDS: usize = 32_768;
const NUMA_WORDS: usize = 1_048_576;
const THERMAL_ABORT_MILLIC: u32 = 80_000;
const HARD_BUDGET: Duration = Duration::from_millis(600);

pub fn measure(root: &Path, graph: &Topology) -> io::Result<Metrics> {
    if rustix::process::geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "run local calibration as an unprivileged user",
        ));
    }
    if std::fs::read_dir(root.join("sys/class/power_supply"))
        .into_iter()
        .flatten()
        .flatten()
        .take(16)
        .any(|entry| {
            small_text(&entry.path().join("type")).as_deref() == Some("Battery")
                && small_text(&entry.path().join("status")).as_deref() == Some("Discharging")
        })
    {
        return Err(io::Error::other(
            "local calibration waits for external power",
        ));
    }
    let mut budget = Budget::new(root)?;
    let available = sched_getaffinity(None)?;
    let mut metrics = Metrics::default();
    let cores = representative_cores(graph, &available);
    // Run on a worker so its original affinity is never applied to the caller.
    let measured = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, || {
                measure_cpu(&cores, graph, &available, &mut budget, &mut metrics)
            })?
            .join()
            .map_err(|_| io::Error::other("calibration worker failed"))?
    });
    measured?;
    budget.check()?;
    metrics.peak_temp_millic = budget.peak;
    metrics.package_power_mw = budget.package_power();
    storage_hints(root, &mut metrics, budget.deadline);
    budget.check()?;
    if metrics.cores.is_empty() {
        return Err(invalid("no complete affinity-pinned CPU samples"));
    }
    Ok(metrics)
}

fn allowed(set: &CpuSet, cpu: CpuId) -> bool {
    usize::from(cpu) < CpuSet::MAX_CPU && set.is_set(usize::from(cpu))
}

fn representative_cores(graph: &Topology, allowed_cpus: &CpuSet) -> Vec<(CpuId, CpuId)> {
    let mut candidates = Vec::new();
    let mut domains = std::collections::BTreeSet::new();
    let mut rest = Vec::new();
    let threads: std::collections::BTreeMap<_, _> = graph
        .threads
        .iter()
        .map(|thread| (thread.cpu, thread))
        .collect();
    for core in &graph.cores {
        let Some(cpu) = core
            .siblings
            .iter()
            .copied()
            .find(|cpu| allowed(allowed_cpus, *cpu))
        else {
            continue;
        };
        let Some(thread) = threads.get(&cpu) else {
            continue;
        };
        let signature = (thread.numa_node, thread.llc, class(core.core_type));
        if domains.insert(signature) {
            candidates.push((core.id, cpu));
        } else {
            rest.push((core.id, cpu));
        }
    }
    candidates
        .into_iter()
        .chain(rest)
        .take(CPU_SAMPLES)
        .collect()
}

fn class(kind: crate::topology::CoreType) -> (u8, u32) {
    use crate::topology::CoreType::*;
    match kind {
        Kernel(value) => (0, value),
        Uniform => (1, 0),
        Efficiency => (2, 0),
        Intermediate => (3, 0),
        Performance => (4, 0),
        Unknown => (5, 0),
    }
}

fn pin(cpu: CpuId) -> io::Result<()> {
    let mut one = CpuSet::new();
    one.set(usize::from(cpu));
    sched_setaffinity(None, &one)?;
    Ok(())
}

fn measure_cpu(
    cores: &[(CpuId, CpuId)],
    graph: &Topology,
    available: &CpuSet,
    budget: &mut Budget,
    metrics: &mut Metrics,
) -> io::Result<()> {
    let small = chain(SMALL_WORDS);
    let mut smt = None;
    for &(id, cpu) in cores {
        budget.check()?;
        pin(cpu)?;
        let mut rate = [0; 3];
        let mut latency = [0; 3];
        for (rate, latency) in rate.iter_mut().zip(&mut latency) {
            *rate = compute_rate();
            *latency = chase_ns(&small);
        }
        rate.sort_unstable();
        latency.sort_unstable();
        let spread = ratio_permille(rate[2].saturating_sub(rate[0]), rate[1]);
        let sample = CoreSample {
            operations_per_us: rate[1],
            dependent_load_ns: latency[1],
            spread_permille: spread,
        };
        metrics.cores.insert(id, sample);
        if let Some(domain) = graph
            .threads
            .iter()
            .find(|thread| thread.cpu == cpu)
            .and_then(|thread| thread.llc)
        {
            metrics
                .llc_latency_ns
                .entry(domain)
                .and_modify(|old| *old = (*old).min(latency[1]))
                .or_insert(latency[1]);
        }
        if smt.is_none() && spread <= 250 {
            smt = graph
                .cores
                .iter()
                .find(|core| core.id == id)
                .and_then(|core| {
                    core.siblings
                        .iter()
                        .copied()
                        .find(|sibling| *sibling != cpu && allowed(available, *sibling))
                })
                .map(|sibling| (cpu, sibling, rate[1]));
        }
    }
    if let Some((cpu, sibling, solo)) = smt {
        budget.check()?;
        pin(cpu)?;
        metrics.smt_penalty_permille = Some(smt_penalty(budget, sibling, solo)?);
    }
    if let Some(&(_, local)) = cores.first() {
        budget.check()?;
        pin(local)?;
        let memory = chain(NUMA_WORDS);
        let local_latency = median3(|| chase_ns(&memory));
        metrics.memory_mib_per_second = Some(median3(|| stream_mib(&memory)));
        let local_node = graph
            .threads
            .iter()
            .find(|thread| thread.cpu == local)
            .and_then(|thread| thread.numa_node);
        if let Some(remote) = graph.threads.iter().find(|thread| {
            local_node.is_some()
                && thread.numa_node.is_some()
                && thread.numa_node != local_node
                && allowed(available, thread.cpu)
        }) {
            budget.check()?;
            pin(remote.cpu)?;
            let remote_latency = median3(|| chase_ns(&memory));
            metrics.numa_remote_penalty_permille = Some(ratio_permille(
                remote_latency.saturating_sub(local_latency),
                local_latency,
            ));
        }
    }
    Ok(())
}

fn smt_penalty(budget: &Budget, sibling: CpuId, solo: u32) -> io::Result<u32> {
    let stop = AtomicBool::new(false);
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
    std::thread::scope(|scope| {
        let deadline = budget.deadline;
        let stop = &stop;
        let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
            let pinned = pin(sibling);
            let active = pinned.is_ok();
            if ready_tx.send(pinned).is_ok() && active {
                while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                    black_box(compute_rate());
                }
            }
        })?;
        let result = ready_rx
            .recv()
            .map_err(io::Error::other)
            .and_then(|result| result)
            .map(|()| ratio_permille(solo.saturating_sub(median3(compute_rate)), solo));
        stop.store(true, Ordering::Relaxed);
        worker
            .join()
            .map_err(|_| io::Error::other("SMT worker failed"))?;
        result
    })
}

fn median3(mut measure: impl FnMut() -> u32) -> u32 {
    let mut values = [measure(), measure(), measure()];
    values.sort_unstable();
    values[1]
}

fn ratio_permille(delta: u32, baseline: u32) -> u32 {
    (u64::from(delta) * 1000 / u64::from(baseline.max(1))).min(10_000) as u32
}

fn compute_rate() -> u32 {
    let start = Instant::now();
    let mut value = black_box(53u64);
    for _ in 0..COMPUTE_OPS {
        value = value
            .wrapping_mul(6_364_136_223_846_793_005)
            .rotate_left(17)
            ^ black_box(1);
    }
    black_box(value);
    (u128::from(COMPUTE_OPS) / start.elapsed().as_micros().max(1)).clamp(1, 1_000_000) as u32
}

fn chain(words: usize) -> Vec<u32> {
    let mut order: Vec<_> = (0..words as u32).collect();
    let mut seed = 0x60a49a51u32;
    for index in (1..words).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        order.swap(index, seed as usize % (index + 1));
    }
    let mut next = vec![0; words];
    for pair in order.windows(2) {
        next[pair[0] as usize] = pair[1];
    }
    next[order[words - 1] as usize] = order[0];
    next
}

fn chase_ns(buffer: &[u32]) -> u32 {
    let mut index = 0;
    let start = Instant::now();
    for _ in 0..65_536u32 {
        index = buffer[index] as usize;
    }
    black_box(index);
    (start.elapsed().as_nanos() / 65_536).clamp(1, 1_000_000) as u32
}

fn stream_mib(buffer: &[u32]) -> u32 {
    let start = Instant::now();
    let mut checksum = 0u64;
    for _ in 0..4 {
        checksum = checksum.wrapping_add(
            black_box(buffer)
                .iter()
                .map(|&word| u64::from(word))
                .sum::<u64>(),
        );
    }
    black_box(checksum);
    let bytes = std::mem::size_of_val(buffer) as u128 * 4;
    (bytes * 1_000_000_000 / start.elapsed().as_nanos().max(1) / (1024 * 1024)).clamp(1, 10_000_000)
        as u32
}

fn small_text(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut value = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(128)
        .read_to_string(&mut value)
        .ok()?;
    Some(value.trim().to_owned())
}

fn number(path: &Path) -> Option<u64> {
    small_text(path)?.parse().ok()
}

fn storage_hints(root: &Path, metrics: &mut Metrics, deadline: Instant) {
    let block = root.join("sys/block");
    for entry in std::fs::read_dir(block)
        .into_iter()
        .flatten()
        .flatten()
        .take(64)
    {
        if Instant::now() >= deadline {
            break;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with("nvme") {
            if let Some(depth) =
                number(&entry.path().join("queue/nr_requests")).and_then(|n| u32::try_from(n).ok())
            {
                metrics.nvme_requests_hint = Some(
                    metrics
                        .nvme_requests_hint
                        .map_or(depth, |previous| previous.min(depth)),
                );
            }
        } else if name.starts_with("sd") {
            metrics.rotational_device_seen |=
                number(&entry.path().join("queue/rotational")) == Some(1);
        }
    }
}

struct Budget {
    start: Instant,
    deadline: Instant,
    sensors: Vec<PathBuf>,
    peak: Option<u32>,
    energy: PathBuf,
    initial_energy: Option<u64>,
    max_energy: Option<u64>,
}

impl Budget {
    fn new(root: &Path) -> io::Result<Self> {
        let mut sensors: Vec<_> = std::fs::read_dir(root.join("sys/class/thermal"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|s| s.starts_with("thermal_zone"))
            })
            .take(32)
            .map(|entry| entry.path().join("temp"))
            .collect();
        sensors.sort_unstable();
        let energy_zone = root.join("sys/class/powercap/intel-rapl:0");
        let energy = energy_zone.join("energy_uj");
        let start = Instant::now();
        let mut budget = Self {
            start,
            deadline: start + HARD_BUDGET,
            sensors,
            peak: None,
            initial_energy: number(&energy),
            energy,
            max_energy: number(&energy_zone.join("max_energy_range_uj")),
        };
        budget.check()?;
        if budget.peak.is_none() {
            budget.deadline = start + Duration::from_millis(400);
        }
        Ok(budget)
    }

    fn check(&mut self) -> io::Result<()> {
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "calibration exceeded its fixed measurement budget",
            ));
        }
        let current = self
            .sensors
            .iter()
            .filter_map(|path| number(path).and_then(|n| u32::try_from(n).ok()))
            .filter(|value| *value <= 150_000)
            .max();
        self.peak = self.peak.max(current);
        if self.peak.is_some_and(|peak| peak >= THERMAL_ABORT_MILLIC) {
            return Err(io::Error::other(
                "calibration stopped at the thermal cutoff",
            ));
        }
        Ok(())
    }

    fn package_power(&self) -> Option<u32> {
        let initial = self.initial_energy?;
        let final_energy = number(&self.energy)?;
        let consumed = final_energy.checked_sub(initial).or_else(|| {
            self.max_energy?
                .checked_sub(initial)?
                .checked_add(final_energy)
        })?;
        let average = u128::from(consumed) * 1000 / self.start.elapsed().as_micros().max(1);
        u32::try_from(average)
            .ok()
            .filter(|value| *value <= 1_000_000)
    }
}
