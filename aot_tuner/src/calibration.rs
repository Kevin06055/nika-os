use crate::fingerprint::{FingerprintHashes, Hash};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

#[cfg(target_os = "linux")]
pub mod linux;

const MAX_BYTES: u64 = 256 * 1024;
const METHOD: u16 = 1;
const MIN_NUMA_PENALTY: u32 = 200;
const LOW_BANDWIDTH_MIB_S: u32 = 12_000;
const HOT_MILLIC: u32 = 72_000;
const HIGH_PACKAGE_MW: u32 = 65_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Local,
    Fixture,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Metrics {
    pub cores: BTreeMap<u16, CoreSample>,
    pub llc_latency_ns: BTreeMap<u16, u32>,
    pub smt_penalty_permille: Option<u32>,
    pub memory_mib_per_second: Option<u32>,
    pub numa_remote_penalty_permille: Option<u32>,
    pub nvme_requests_hint: Option<u32>,
    pub rotational_device_seen: bool,
    pub peak_temp_millic: Option<u32>,
    pub package_power_mw: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreSample {
    pub operations_per_us: u32,
    pub dependent_load_ns: u32,
    pub spread_permille: u32,
}

impl Metrics {
    fn validate(&self) -> bool {
        let within = |value: Option<u32>, max| value.is_none_or(|value| value <= max);
        let measured = !self.cores.is_empty()
            || !self.llc_latency_ns.is_empty()
            || self.memory_mib_per_second.is_some_and(|value| value > 0)
            || self.smt_penalty_permille.is_some()
            || self.numa_remote_penalty_permille.is_some()
            || self.peak_temp_millic.is_some_and(|value| value > 0)
            || self.package_power_mw.is_some_and(|value| value > 0);
        measured
            && self.cores.len() <= 64
            && self.llc_latency_ns.len() <= 64
            && self.cores.values().all(|sample| {
                (1..=1_000_000).contains(&sample.operations_per_us)
                    && (1..=1_000_000).contains(&sample.dependent_load_ns)
                    && sample.spread_permille <= 10_000
            })
            && self
                .llc_latency_ns
                .values()
                .all(|value| (1..=1_000_000).contains(value))
            && within(self.smt_penalty_permille, 10_000)
            && within(self.memory_mib_per_second, 10_000_000)
            && within(self.numa_remote_penalty_permille, 10_000)
            && within(self.nvme_requests_hint, 1_048_576)
            && within(self.peak_temp_millic, 150_000)
            && within(self.package_power_mw, 1_000_000)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thresholds {
    pub prefer_local_numa: bool,
    pub low_bandwidth: bool,
    pub conserve_boost: bool,
    pub smt_contention: bool,
    pub prefer_deadline_on_nvme: bool,
}

impl Thresholds {
    fn from(metrics: &Metrics) -> Self {
        Self {
            prefer_local_numa: metrics
                .numa_remote_penalty_permille
                .is_some_and(|value| value >= MIN_NUMA_PENALTY),
            low_bandwidth: metrics
                .memory_mib_per_second
                .is_some_and(|value| value != 0 && value < LOW_BANDWIDTH_MIB_S),
            conserve_boost: metrics
                .peak_temp_millic
                .is_some_and(|value| value >= HOT_MILLIC)
                || metrics
                    .package_power_mw
                    .is_some_and(|value| value >= HIGH_PACKAGE_MW),
            smt_contention: metrics
                .smt_penalty_permille
                .is_some_and(|value| value >= 300),
            prefer_deadline_on_nvme: metrics
                .nvme_requests_hint
                .is_some_and(|value| value != 0 && value <= 64),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    schema: u16,
    method: u16,
    pub h_hw: Hash,
    pub source: Source,
    pub topology: Option<Hash>,
    pub metrics: Metrics,
    pub thresholds: Thresholds,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Calibration {
    pub evidence: Evidence,
    pub digest: Hash,
}

impl Calibration {
    pub fn new(
        h_hw: Hash,
        source: Source,
        topology: Option<Hash>,
        metrics: Metrics,
    ) -> io::Result<Self> {
        if !metrics.validate() {
            return Err(invalid("invalid calibration measurements"));
        }
        let evidence = Evidence {
            schema: 1,
            method: METHOD,
            h_hw,
            source,
            topology,
            thresholds: Thresholds::from(&metrics),
            metrics,
        };
        let digest = Hash::of(&evidence)?;
        Ok(Self { evidence, digest })
    }

    pub fn validate(&self, h_hw: Hash) -> io::Result<()> {
        if self.evidence.schema != 1
            || self.evidence.method != METHOD
            || self.evidence.h_hw != h_hw
            || !self.evidence.metrics.validate()
            || self.evidence.thresholds != Thresholds::from(&self.evidence.metrics)
            || self.digest != Hash::of(&self.evidence)?
        {
            return Err(invalid(
                "calibration is corrupt, stale, or for different hardware",
            ));
        }
        Ok(())
    }
}

pub fn path(store: &Path, h_hw: Hash) -> std::path::PathBuf {
    store.join(h_hw.to_string()).join("calibration.json")
}

pub fn load(store: &Path, h_hw: Hash) -> io::Result<Option<Calibration>> {
    let file = match File::open(path(store, h_hw)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let calibration: Calibration = read_limited(file)?;
    calibration.validate(h_hw)?;
    Ok(Some(calibration))
}

/// The cache for this machine, else its schema-1 cache rebound to the current
/// `h_hw`. The flag reports a rebound entry, which the caller may persist; the
/// old file stays for a rollback.
/// Reads an entry measured into another store on this machine.
pub fn import(file: &Path, h_hw: Hash) -> io::Result<Calibration> {
    let entry: Calibration = read_limited(File::open(file)?)?;
    entry.validate(h_hw)?;
    Ok(entry)
}

pub fn load_compatible(
    store: &Path,
    hashes: FingerprintHashes,
) -> io::Result<Option<(Calibration, bool)>> {
    if let Some(current) = load(store, hashes.h_hw)? {
        return Ok(Some((current, false)));
    }
    let Some(old) = load(store, hashes.legacy.h_hw)? else {
        return Ok(None);
    };
    let evidence = old.evidence;
    let rebound = Calibration::new(
        hashes.h_hw,
        evidence.source,
        evidence.topology,
        evidence.metrics,
    )?;
    Ok(Some((rebound, true)))
}

pub fn fixture(path: &Path) -> io::Result<Metrics> {
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("calibration fixture must be a regular file"));
    }
    read_limited(file)
}

/// The cache is checked again while holding the per-hardware lock. A killed
/// process releases the lock and an incomplete sample has no published entry.
pub fn load_or_measure(
    store: &Path,
    h_hw: Hash,
    measure: impl FnOnce() -> io::Result<Calibration>,
) -> io::Result<(Calibration, bool)> {
    if let Some(existing) = load(store, h_hw)? {
        return Ok((existing, true));
    }
    let path = path(store, h_hw);
    let directory = path
        .parent()
        .expect("cache path includes hardware directory");
    fs::create_dir_all(directory)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("calibration.lock"))?;
    lock.try_lock()
        .map_err(|error| io::Error::other(format!("calibration in progress: {error}")))?;
    if let Some(existing) = load(store, h_hw)? {
        return Ok((existing, true));
    }
    let calibration = measure()?;
    calibration.validate(h_hw)?;
    persist(&path, &calibration)?;
    Ok((calibration, false))
}

pub(crate) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn persist(path: &Path, data: &impl Serialize) -> io::Result<()> {
    publish(path, |file| {
        serde_json::to_writer_pretty(&mut *file, data)?;
        file.write_all(b"\n")
    })
}

pub fn persist_bytes(path: &Path, data: &[u8]) -> io::Result<()> {
    publish(path, |file| file.write_all(data))
}

fn publish(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| invalid("missing output directory"))?;
    fs::create_dir_all(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    write(staged.as_file_mut())?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    Ok(())
}

fn read_limited<T: serde::de::DeserializeOwned>(file: File) -> io::Result<T> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("calibration input is too large"));
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid("invalid calibration JSON"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured() -> Metrics {
        Metrics {
            memory_mib_per_second: Some(11_999),
            numa_remote_penalty_permille: Some(200),
            peak_temp_millic: Some(72_000),
            ..Metrics::default()
        }
    }

    #[test]
    fn thresholds_are_hash_bound_to_measurements_and_hardware() {
        let hw = Hash::of(&"hardware").unwrap();
        let first = Calibration::new(hw, Source::Fixture, None, measured()).unwrap();
        let mut second = Calibration::new(hw, Source::Fixture, None, measured()).unwrap();
        assert_eq!(first, second);
        assert!(first.evidence.thresholds.prefer_local_numa);
        assert!(first.evidence.thresholds.conserve_boost);
        assert!(first.evidence.thresholds.low_bandwidth);
        assert!(first.validate(Hash::of(&"different").unwrap()).is_err());
        second.evidence.metrics.peak_temp_millic = Some(71_999);
        assert!(second.validate(hw).is_err());
        assert!(Calibration::new(hw, Source::Fixture, None, Metrics::default()).is_err());
    }

    #[test]
    fn cache_reuses_one_measurement_and_refuses_tampered_entries() {
        let temp = tempfile::tempdir().unwrap();
        let hw = Hash::of(&"hardware").unwrap();
        let (first, reused) = load_or_measure(temp.path(), hw, || {
            Calibration::new(hw, Source::Fixture, None, measured())
        })
        .unwrap();
        assert!(!reused);
        let (second, reused) =
            load_or_measure(temp.path(), hw, || panic!("cached measurement reran")).unwrap();
        assert!(reused);
        assert_eq!(first, second);
        assert!(load(temp.path(), Hash::of(&"different").unwrap())
            .unwrap()
            .is_none());
        fs::write(path(temp.path(), hw), b"{}").unwrap();
        assert!(load_or_measure(temp.path(), hw, || panic!(
            "tampering triggered a fresh benchmark"
        ))
        .is_err());
    }
}
