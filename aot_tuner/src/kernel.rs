use crate::fingerprint::Hash;
use crate::topology::cpu_list;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

mod cgroup;
mod pooled;
pub use cgroup::Provision;
pub(crate) use pooled::Route;

#[derive(Default)]
pub(crate) struct FastCatalog {
    pub routes: HashMap<Target, Route>,
    pub payloads: HashMap<String, Vec<u8>>,
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, std::hash::Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Driver {
    IntelPstate,
    IntelCpufreq,
    AmdPstate,
    AmdPstateEpp,
    AcpiCpufreq,
}

impl Driver {
    fn parse(value: &str) -> Result<Self, Skip> {
        match value {
            "intel_pstate" => Ok(Self::IntelPstate),
            "intel_cpufreq" => Ok(Self::IntelCpufreq),
            "amd-pstate" => Ok(Self::AmdPstate),
            "amd-pstate-epp" => Ok(Self::AmdPstateEpp),
            "acpi-cpufreq" => Ok(Self::AcpiCpufreq),
            _ => Err(Skip::CapabilityMismatch),
        }
    }
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, std::hash::Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Disk {
    Nvme { controller: u16, namespace: u16 },
    Sata { index: u8 },
}

impl Disk {
    fn parse(name: &str) -> Option<Self> {
        if let Some((controller, namespace)) =
            name.strip_prefix("nvme").and_then(|s| s.split_once('n'))
        {
            let disk = Self::Nvme {
                controller: controller.parse().ok()?,
                namespace: namespace.parse().ok()?,
            };
            return (disk.name().ok()? == name).then_some(disk);
        }
        let index = name.strip_prefix("sd")?.as_bytes();
        (index.len() == 1 && index[0].is_ascii_lowercase()).then(|| Self::Sata {
            index: index[0] - b'a',
        })
    }

    fn name(self) -> Result<String, Skip> {
        match self {
            Self::Nvme {
                controller,
                namespace,
            } if namespace != 0 => Ok(format!("nvme{controller}n{namespace}")),
            Self::Sata { index } if index < 26 => Ok(format!("sd{}", char::from(b'a' + index))),
            _ => Err(Skip::CapabilityMismatch),
        }
    }
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, std::hash::Hash, Serialize, Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct PciAddress {
    domain: u16,
    bus: u8,
    slot: u8,
    function: u8,
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, std::hash::Hash, Serialize, Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct BlockIdentity {
    major: u32,
    minor: u32,
    model: Option<Hash>,
}

impl PciAddress {
    fn parse(name: &str) -> Option<Self> {
        let (domain, rest) = name.split_once(':')?;
        let (bus, rest) = rest.split_once(':')?;
        let (slot, function) = rest.split_once('.')?;
        let address = Self {
            domain: u16::from_str_radix(domain, 16).ok()?,
            bus: u8::from_str_radix(bus, 16).ok()?,
            slot: u8::from_str_radix(slot, 16).ok()?,
            function: function.parse().ok()?,
        };
        (address.name().ok()? == name).then_some(address)
    }

    fn name(self) -> Result<String, Skip> {
        if self.slot > 31 || self.function > 7 {
            return Err(Skip::CapabilityMismatch);
        }
        Ok(format!(
            "{:04x}:{:02x}:{:02x}.{}",
            self.domain, self.bus, self.slot, self.function
        ))
    }
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, std::hash::Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    CpuPolicy {
        id: u16,
        driver: Driver,
    },
    Boost,
    IntelNoTurbo,
    WorkloadCpus,
    Thp,
    Swappiness,
    DirtyRatios,
    NumaBalancing,
    BlockScheduler {
        disk: Disk,
        identity: BlockIdentity,
    },
    Aspm,
    GpuRuntimePm {
        address: PciAddress,
        vendor: u16,
        device: u16,
    },
    // Appended last: artifacts require their steps in this order.
    CompactionProactiveness,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Value {
    pub primary: String,
    pub secondary: Option<String>,
}

impl Value {
    pub fn single(value: impl Into<String>) -> Self {
        Self {
            primary: value.into(),
            secondary: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    Absent,
    ReadOnly,
    CapabilityMismatch,
    Contested,
    ForeignModified,
    AlreadySet,
    DependencySkipped,
    WriteFailed,
    Unowned,
}

impl From<io::Error> for Skip {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::NotFound => Self::Absent,
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => Self::ReadOnly,
            _ => Self::CapabilityMismatch,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Reading {
    pub current: Value,
    pub choices: Vec<String>,
    pub secondary_choices: Vec<String>,
}

impl Reading {
    pub fn supports(&self, target: Target, value: &Value) -> bool {
        target.valid(value)
            && (self.choices.is_empty() || self.choices.contains(&value.primary))
            && (value.secondary.is_some() == self.current.secondary.is_some())
            && (self.secondary_choices.is_empty()
                || value
                    .secondary
                    .as_ref()
                    .is_some_and(|value| self.secondary_choices.contains(value)))
    }
}

const GOVERNORS: &[&str] = &[
    "performance",
    "powersave",
    "schedutil",
    "ondemand",
    "conservative",
    "userspace",
];
const EPP: &[&str] = &[
    "default",
    "performance",
    "balance_performance",
    "balance_power",
    "power",
];
const THP: &[&str] = &["always", "madvise", "never"];
const SCHEDULERS: &[&str] = &["none", "mq-deadline", "bfq", "kyber", "adios"];
const ASPM: &[&str] = &["default", "performance", "powersave", "powersupersave"];

fn percent(value: &str) -> Option<u8> {
    let number: u8 = value.parse().ok()?;
    (number <= 100 && value == number.to_string()).then_some(number)
}

pub(crate) fn format_cpus(cpus: &std::collections::BTreeSet<u16>) -> String {
    let mut encoded = Vec::new();
    let mut iter = cpus.iter().copied().peekable();
    while let Some(start) = iter.next() {
        let mut end = start;
        while end
            .checked_add(1)
            .is_some_and(|next| iter.peek() == Some(&next))
        {
            end = iter.next().expect("checked next CPU");
        }
        encoded.push(if start == end {
            start.to_string()
        } else {
            format!("{start}-{end}")
        });
    }
    encoded.join(",")
}

impl Target {
    /// Controls another service may legitimately change. An outside change to one
    /// of these means another owner, so the tuner yields it. Besides power, tuned's
    /// `throughput-performance` profile sets swappiness and the dirty ratios, but
    /// only when that profile is selected, so a running tuned alone does not
    /// contest them.
    pub fn externally_managed(self) -> bool {
        self.power_managed() || matches!(self, Self::Swappiness | Self::DirtyRatios)
    }

    /// Controls a running power daemon owns.
    pub fn power_managed(self) -> bool {
        matches!(
            self,
            Self::CpuPolicy { .. }
                | Self::Boost
                | Self::IntelNoTurbo
                | Self::Aspm
                | Self::GpuRuntimePm { .. }
        )
    }

    pub fn valid(self, value: &Value) -> bool {
        let primary = value.primary.as_str();
        if primary.len() > 4096 {
            return false;
        }
        let secondary = value.secondary.as_deref();
        if secondary.is_some() && !matches!(self, Self::CpuPolicy { .. } | Self::DirtyRatios) {
            return false;
        }
        match self {
            Self::CpuPolicy { .. } => {
                GOVERNORS.contains(&primary) && secondary.is_none_or(|value| EPP.contains(&value))
            }
            Self::Thp => THP.contains(&primary),
            Self::BlockScheduler { disk, .. } => {
                disk.name().is_ok() && SCHEDULERS.contains(&primary)
            }
            Self::Aspm => ASPM.contains(&primary),
            Self::GpuRuntimePm { address, .. } => {
                address.name().is_ok() && matches!(primary, "auto" | "on")
            }
            Self::Boost | Self::IntelNoTurbo => matches!(primary, "0" | "1"),
            Self::NumaBalancing => matches!(primary, "0" | "1" | "2" | "3"),
            Self::Swappiness => primary
                .parse::<u8>()
                .is_ok_and(|value| value <= 200 && value.to_string() == primary),
            Self::DirtyRatios => percent(primary).zip(secondary.and_then(percent)).is_some(),
            Self::CompactionProactiveness => percent(primary).is_some(),
            Self::WorkloadCpus => cpu_list(primary).is_ok_and(|cpus| format_cpus(&cpus) == primary),
        }
    }
}

pub trait Backend {
    fn observe(&self, target: Target) -> Result<Reading, Skip>;
    fn writable(&self, target: Target, value: &Value) -> Result<(), Skip>;
    fn set(&mut self, target: Target, value: &Value) -> Result<(), Skip>;
    fn verify(&self, target: Target, value: &Value) -> bool;
    fn begin_mutations(&mut self) {}
    fn verify_observed(&self, target: Target, value: &Value, _reading: &Reading) -> bool {
        self.verify(target, value)
    }
    fn live_controls(&self) -> bool {
        false
    }
    /// Name of a running daemon that owns this control, if any.
    fn contender(&self, _target: Target) -> Option<String> {
        None
    }
    fn writable_change(&self, target: Target, before: &Value, after: &Value) -> Result<(), Skip> {
        self.writable(target, after)?;
        self.writable(target, before)
    }
    fn set_observed(
        &mut self,
        target: Target,
        value: &Value,
        _fresh: &Reading,
    ) -> Result<(), Skip> {
        self.set(target, value)
    }
}

/// An explicit fixture uses regular files with kernel-shaped readbacks.
/// Live mode uses kernel file descriptors and writes a single setting per attribute.
pub struct FsBackend {
    root: PathBuf,
    live: bool,
    daemons: OnceLock<Vec<String>>,
    pool: Option<RefCell<pooled::Pool>>,
    #[cfg(target_os = "linux")]
    mounts: Mounts,
}

const CPU: &str = "sys/devices/system/cpu/cpufreq";
const CGROUP: &str = "sys/fs/cgroup";
const WORKLOAD: &str = "sys/fs/cgroup/aot-tune-workload";
/// Process names as `/proc/<pid>/comm` reports them (truncated to 15 bytes).
/// `tuned` and `tuned-ppd` are scripts, whose comm is the script's own name; they
/// are what Bazzite runs, and its NVIDIA images also enable `nvidia-powerd`. A
/// daemon missing here is still caught by the drift readback.
const POWER_DAEMONS: &[&str] = &[
    "power-profiles-",
    "power-profiles-daemon",
    "tuned",
    "tuned-ppd",
    "tlp",
    "auto-cpufreq",
    "nvidia-powerd",
];
const NVIDIA_VENDOR: u16 = 0x10de;
const COMPACTION: &str = "proc/sys/vm/compaction_proactiveness";

impl FsBackend {
    pub fn fixture(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize()?;
        if root.parent().is_none() || !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "use an isolated fixture root",
            ));
        }
        Ok(Self {
            root,
            live: false,
            daemons: OnceLock::new(),
            pool: None,
            #[cfg(target_os = "linux")]
            mounts: Mounts::default(),
        })
    }

    #[cfg(target_os = "linux")]
    pub fn live() -> Self {
        Self {
            root: PathBuf::from("/"),
            live: true,
            daemons: OnceLock::new(),
            pool: None,
            mounts: Mounts::default(),
        }
    }

    fn power_daemons(&self) -> &[String] {
        self.daemons.get_or_init(|| {
            fs::read_dir(self.root.join("proc"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.parse::<u32>().is_ok())
                })
                .filter_map(|entry| fs::read_to_string(entry.path().join("comm")).ok())
                .filter_map(|comm| {
                    let comm = comm.trim();
                    POWER_DAEMONS.contains(&comm).then(|| comm.to_owned())
                })
                .collect()
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_live(&self) -> bool {
        self.live
    }

    pub(crate) fn begin_fast(&mut self, catalog: Arc<FastCatalog>) {
        self.daemons.take();
        self.pool
            .get_or_insert_with(Default::default)
            .get_mut()
            .begin(catalog);
    }

    pub(crate) fn end_fast(&mut self) {
        if let Some(pool) = &mut self.pool {
            pool.get_mut().end();
        }
    }

    pub fn topology(&self) -> Result<crate::topology::Topology, crate::topology::TopologyError> {
        crate::topology::Topology::discover(&crate::topology::Sysfs::new(self.root.join("sys")))
    }

    pub fn targets(&self) -> Vec<Target> {
        let mut targets = vec![
            Target::WorkloadCpus,
            Target::Thp,
            Target::Swappiness,
            Target::DirtyRatios,
            Target::NumaBalancing,
            Target::Aspm,
        ];
        // Absent on kernels built without memory compaction.
        if self.read(COMPACTION).is_ok() {
            targets.push(Target::CompactionProactiveness);
        }
        let mut policies = self.names(CPU).into_iter().filter_map(|name| {
            let id: u16 = name.strip_prefix("policy")?.parse().ok()?;
            if format!("policy{id}") != name {
                return None;
            }
            let driver =
                Driver::parse(&self.read(&format!("{CPU}/{name}/scaling_driver")).ok()?).ok()?;
            Some(Target::CpuPolicy { id, driver })
        });
        targets.extend(&mut policies);
        targets.push(if self.read(&format!("{CPU}/boost")).is_ok() {
            Target::Boost
        } else {
            Target::IntelNoTurbo
        });
        for name in self.names("sys/block") {
            if let Some(disk) = Disk::parse(&name) {
                if let Ok(identity) = self.disk_identity(disk) {
                    targets.push(Target::BlockScheduler { disk, identity });
                }
            }
        }
        for name in self.names("sys/bus/pci/devices") {
            let address = if !self.live && cfg!(windows) {
                PciAddress::parse(&name.replace('_', ":"))
            } else {
                PciAddress::parse(&name)
            };
            if let Some(address) = address {
                if let Ok((vendor, device)) = self.gpu_identity(address) {
                    targets.push(Target::GpuRuntimePm {
                        address,
                        vendor,
                        device,
                    });
                }
            }
        }
        targets.sort_unstable();
        targets
    }

    fn names(&self, path: &str) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.root.join(path))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort_unstable();
        names
    }

    fn device_path(&self, alias: &str) -> Result<String, Skip> {
        if !self.live {
            return Ok(alias.to_owned());
        }
        let resolved = self.root.join(alias).canonicalize()?;
        if !resolved.starts_with("/sys/devices") || resolved.starts_with("/sys/devices/virtual") {
            return Err(Skip::CapabilityMismatch);
        }
        resolved
            .strip_prefix(&self.root)
            .ok()
            .and_then(Path::to_str)
            .map(str::to_owned)
            .ok_or(Skip::CapabilityMismatch)
    }

    fn disk_identity(&self, disk: Disk) -> Result<BlockIdentity, Skip> {
        let base = self.device_path(&format!("sys/block/{}", disk.name()?))?;
        self.disk_at(disk, &base)
    }

    fn disk_at(&self, disk: Disk, base: &str) -> Result<BlockIdentity, Skip> {
        if self.live
            && match disk {
                Disk::Sata { .. } => !base.split('/').any(|part| {
                    part.strip_prefix("ata")
                        .is_some_and(|n| n.parse::<u32>().is_ok())
                }),
                Disk::Nvme { .. } => !base.split('/').any(|part| part == "nvme"),
            }
        {
            return Err(Skip::CapabilityMismatch);
        }
        let value = self.read(&format!("{base}/dev"))?;
        let (major, minor) = value.split_once(':').ok_or(Skip::CapabilityMismatch)?;
        let device = self.device_path(&format!("{base}/device"));
        let model = match device.and_then(|device| self.read(&format!("{device}/model"))) {
            Ok(model) if !model.is_empty() && model.len() <= 128 && model.is_ascii() => {
                Some(Hash::of(&model).map_err(|_| Skip::CapabilityMismatch)?)
            }
            Err(Skip::Absent) if !self.live => None,
            _ => return Err(Skip::CapabilityMismatch),
        };
        Ok(BlockIdentity {
            major: major.parse().map_err(|_| Skip::CapabilityMismatch)?,
            minor: minor.parse().map_err(|_| Skip::CapabilityMismatch)?,
            model,
        })
    }

    fn gpu_identity(&self, address: PciAddress) -> Result<(u16, u16), Skip> {
        let base = self.gpu_path(address)?;
        self.gpu_at(&base)
    }

    fn gpu_path(&self, address: PciAddress) -> Result<String, Skip> {
        let name = address.name()?;
        let name = if !self.live && cfg!(windows) {
            name.replace(':', "_")
        } else {
            name
        };
        self.device_path(&format!("sys/bus/pci/devices/{name}"))
    }

    fn gpu_at(&self, base: &str) -> Result<(u16, u16), Skip> {
        let number = |field: &str| {
            let value = self.read(&format!("{base}/{field}"))?;
            u32::from_str_radix(
                value.strip_prefix("0x").ok_or(Skip::CapabilityMismatch)?,
                16,
            )
            .map_err(|_| Skip::CapabilityMismatch)
        };
        if number("class")? >> 16 != 3 {
            return Err(Skip::CapabilityMismatch);
        }
        Ok((
            u16::try_from(number("vendor")?).map_err(|_| Skip::CapabilityMismatch)?,
            u16::try_from(number("device")?).map_err(|_| Skip::CapabilityMismatch)?,
        ))
    }

    fn paths(&self, target: Target) -> Result<Arc<Route>, Skip> {
        let Some(pool) = &self.pool else {
            return self.resolve_paths(target).map(Arc::new);
        };
        if let Some(route) = pool.borrow().routes.get(&target) {
            return route.clone();
        }
        let actual = self.resolve_paths(target).and_then(|route| {
            let pool = pool.borrow();
            if pool
                .catalog
                .as_ref()
                .and_then(|catalog| catalog.routes.get(&target))
                .is_some_and(|expected| *expected != route)
            {
                Err(Skip::CapabilityMismatch)
            } else {
                Ok(Arc::new(route))
            }
        });
        if pool.borrow().catalog.is_some() {
            pool.borrow_mut().routes.insert(target, actual.clone());
        }
        actual
    }

    pub(crate) fn resolve_paths(&self, target: Target) -> Result<Route, Skip> {
        let single = |path: &str| Ok((path.to_owned(), None));
        match target {
            Target::CpuPolicy { id, driver } => {
                let base = format!("{CPU}/policy{id}");
                if Driver::parse(&self.read(&format!("{base}/scaling_driver"))?)? != driver {
                    return Err(Skip::CapabilityMismatch);
                }
                let epp = format!("{base}/energy_performance_preference");
                let secondary = match self.with_file(&epp, false, |_| Ok(())).map_err(Skip::from) {
                    Ok(_) => Some(epp),
                    Err(Skip::Absent) => None,
                    Err(reason) => return Err(reason),
                };
                Ok((format!("{base}/scaling_governor"), secondary))
            }
            Target::Boost => single("sys/devices/system/cpu/cpufreq/boost"),
            Target::IntelNoTurbo => single("sys/devices/system/cpu/intel_pstate/no_turbo"),
            Target::WorkloadCpus => single(&format!("{WORKLOAD}/cpuset.cpus")),
            Target::Thp => single("sys/kernel/mm/transparent_hugepage/enabled"),
            Target::Swappiness => single("proc/sys/vm/swappiness"),
            Target::CompactionProactiveness => single(COMPACTION),
            Target::DirtyRatios => {
                for field in ["dirty_bytes", "dirty_background_bytes"] {
                    if self.read(&format!("proc/sys/vm/{field}"))? != "0" {
                        return Err(Skip::CapabilityMismatch);
                    }
                }
                Ok((
                    "proc/sys/vm/dirty_ratio".into(),
                    Some("proc/sys/vm/dirty_background_ratio".into()),
                ))
            }
            Target::NumaBalancing => single("proc/sys/kernel/numa_balancing"),
            Target::BlockScheduler { disk, identity } => {
                let base = self.device_path(&format!("sys/block/{}", disk.name()?))?;
                if self.disk_at(disk, &base)? != identity {
                    return Err(Skip::CapabilityMismatch);
                }
                single(&format!("{base}/queue/scheduler"))
            }
            Target::Aspm => single("sys/module/pcie_aspm/parameters/policy"),
            Target::GpuRuntimePm {
                address,
                vendor,
                device,
            } => {
                let base = self.gpu_path(address)?;
                if self.gpu_at(&base)? != (vendor, device) {
                    return Err(Skip::CapabilityMismatch);
                }
                single(&format!("{base}/power/control"))
            }
        }
    }

    fn read(&self, path: &str) -> Result<String, Skip> {
        self.with_text(path, |text| text.trim().to_owned())
    }

    fn with_text<T>(&self, path: &str, run: impl FnOnce(&str) -> T) -> Result<T, Skip> {
        if let Some(pool) = self.active_pool() {
            return pool.borrow_mut().read(self, path, run).map_err(Skip::from);
        }
        pooled::text(&self.open(path, false)?, run).map_err(Skip::from)
    }

    fn active_pool(&self) -> Option<&RefCell<pooled::Pool>> {
        self.pool
            .as_ref()
            .filter(|pool| pool.borrow().catalog.is_some())
    }

    fn with_file<T>(
        &self,
        path: &str,
        write: bool,
        run: impl FnOnce(&File) -> io::Result<T>,
    ) -> io::Result<T> {
        if let Some(pool) = self.active_pool() {
            return pool.borrow_mut().with_file(self, path, write, run);
        }
        run(&self.open(path, write)?)
    }

    fn open(&self, path: &str, write: bool) -> io::Result<File> {
        #[cfg(target_os = "linux")]
        if self.live {
            return self.mounts.open(path, write);
        }
        let full_path = self.root.join(path);
        if full_path.canonicalize()? != full_path {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fixture symlink",
            ));
        }
        let mut options = OpenOptions::new();
        options.read(!write).write(write);
        #[cfg(windows)]
        if self.pool.is_some() {
            use std::os::windows::fs::OpenOptionsExt;
            // Hold the name stable while allowing fixture editors to read and
            // write the existing file. Releasing the session allows replacement.
            options.share_mode(1 | 2);
        }
        let file = options.open(full_path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fixture is not a regular file",
            ));
        }
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fixture hard link",
            ));
        }
        #[cfg(target_os = "linux")]
        if write
            && matches!(
                rustix::fs::fstatfs(&file)?.f_type,
                0x9fa0 | 0x62656572 | 0x63677270
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fixture resolves to a kernel mount",
            ));
        }
        Ok(file)
    }

    fn write(&self, path: &str, value: &str, selected_style: bool) -> Result<(), Skip> {
        if !self.live && selected_style {
            let mut bytes = [0u8; 256];
            let rendered = self.with_text(path, |text| {
                let mut writer = io::Cursor::new(bytes.as_mut_slice());
                let written = pooled::selected(text, value, &mut writer);
                written.map(|()| writer.position() as usize)
            })?;
            if let Ok(size) = rendered {
                self.write_bytes(path, &bytes[..size])?;
            } else {
                let mut bytes = Vec::new();
                pooled::selected(&self.read(path)?, value, &mut bytes)?;
                self.write_bytes(path, &bytes)?;
            }
        } else {
            let catalog = self
                .pool
                .as_ref()
                .and_then(|pool| pool.borrow().catalog.clone());
            if let Some(bytes) = catalog
                .as_ref()
                .and_then(|catalog| catalog.payloads.get(path))
                .filter(|bytes| bytes.strip_suffix(b"\n") == Some(value.as_bytes()))
            {
                self.write_bytes(path, bytes)?;
            } else {
                let mut bytes = [0u8; 256];
                if value.len() < bytes.len() {
                    bytes[..value.len()].copy_from_slice(value.as_bytes());
                    bytes[value.len()] = b'\n';
                    self.write_bytes(path, &bytes[..=value.len()])?;
                } else {
                    self.write_bytes(path, format!("{value}\n").as_bytes())?;
                }
            }
            if !self.live && path == "sys/fs/cgroup/aot-tune-workload/cpuset.cpus" {
                let inherited;
                let effective = if value.is_empty() {
                    inherited = self.read("sys/fs/cgroup/cpuset.cpus.effective")?;
                    &inherited
                } else {
                    value
                };
                self.write(
                    "sys/fs/cgroup/aot-tune-workload/cpuset.cpus.effective",
                    effective,
                    false,
                )?;
            }
        }
        Ok(())
    }

    fn write_bytes(&self, path: &str, bytes: &[u8]) -> Result<(), Skip> {
        let result = if let Some(pool) = self.active_pool() {
            pool.borrow_mut().write(self, path, bytes)
        } else {
            self.with_file(path, true, |file| {
                pooled::write(file, self.live, bytes, None)
            })
        };
        result.map_err(|error| {
            if error.kind() == io::ErrorKind::WriteZero {
                Skip::WriteFailed
            } else {
                Skip::from(error)
            }
        })
    }

    fn validate_write(&self, target: Target, values: &[&Value]) -> Result<(), Skip> {
        if self.contender(target).is_some() {
            return Err(Skip::Contested);
        }
        if target == Target::WorkloadCpus {
            let effective = self.read(&format!("{CGROUP}/cpuset.cpus.effective"))?;
            let parent = cpu_list(&effective).map_err(|_| Skip::CapabilityMismatch)?;
            if values
                .iter()
                .any(|value| !cpu_list(&value.primary).is_ok_and(|mask| mask.is_subset(&parent)))
            {
                return Err(Skip::CapabilityMismatch);
            }
        }
        Ok(())
    }

    fn probe_write(&self, target: Target, values: &[&Value]) -> Result<(), Skip> {
        self.validate_write(target, values)?;
        let route = self.paths(target)?;
        let (primary, secondary) = route.as_ref();
        self.with_file(primary, true, |_| Ok(()))?;
        if let Some(secondary) = secondary {
            self.with_file(secondary, true, |_| Ok(()))?;
        }
        Ok(())
    }

    fn matches_readback(&self, target: Target, expected: &Value) -> Result<bool, Skip> {
        let route = self.paths(target)?;
        let (primary, secondary) = route.as_ref();
        let matches = self.with_text(primary, |text| {
            let expected = expected.primary.as_str();
            match target {
                Target::Thp | Target::Aspm | Target::BlockScheduler { .. } => {
                    let mut active = text
                        .split_whitespace()
                        .filter_map(|token| token.strip_prefix('[')?.strip_suffix(']'));
                    active.next() == Some(expected) && active.next().is_none()
                }
                Target::WorkloadCpus if text.trim() != expected => cpu_list(text.trim())
                    .ok()
                    .zip(cpu_list(expected).ok())
                    .is_some_and(|(a, b)| a == b),
                _ => text.trim() == expected,
            }
        })?;
        if !matches {
            return Ok(false);
        }
        match (secondary.as_deref(), expected.secondary.as_deref()) {
            (None, None) => Ok(true),
            (Some(path), Some(expected)) => self.with_text(path, |text| text.trim() == expected),
            _ => Ok(false),
        }
    }

    fn verify_effective(&self, target: Target, value: &Value) -> bool {
        if target != Target::WorkloadCpus {
            return true;
        }
        let requested = if value.primary.is_empty() {
            self.read(&format!("{CGROUP}/cpuset.cpus.effective")).ok()
        } else {
            Some(value.primary.clone())
        };
        let effective = self.read(&format!("{WORKLOAD}/cpuset.cpus.effective")).ok();
        requested
            .and_then(|value| cpu_list(&value).ok())
            .zip(effective.and_then(|value| cpu_list(&value).ok()))
            .is_some_and(|(requested, effective)| requested == effective)
    }
}

#[derive(Default)]
#[cfg(target_os = "linux")]
struct Mounts {
    sys: OnceLock<rustix::fd::OwnedFd>,
    proc: OnceLock<rustix::fd::OwnedFd>,
    cgroup: OnceLock<rustix::fd::OwnedFd>,
}

#[cfg(target_os = "linux")]
impl Mounts {
    fn open(&self, path: &str, write: bool) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags, ResolveFlags};
        let (slot, base, relative, fs_type) =
            if let Some(rest) = path.strip_prefix("sys/fs/cgroup/") {
                (&self.cgroup, "/sys/fs/cgroup", rest, 0x63677270)
            } else if let Some(rest) = path.strip_prefix("sys/") {
                (&self.sys, "/sys", rest, 0x62656572)
            } else {
                (
                    &self.proc,
                    "/proc/sys",
                    path.strip_prefix("proc/sys/")
                        .ok_or(io::ErrorKind::InvalidInput)?,
                    0x9fa0,
                )
            };
        if slot.get().is_none() {
            let root = rustix::fs::open(
                base,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )?;
            if rustix::fs::fstatfs(&root)?.f_type != fs_type {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let _ = slot.set(root);
        }
        let root = slot.get().expect("kernel mount verified");
        let flags = if write {
            OFlags::WRONLY
        } else {
            OFlags::RDONLY
        };
        let file = rustix::fs::openat2(
            root,
            relative,
            flags | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )?;
        Ok(file.into())
    }
}

fn selected(text: &str, allowed: &[&str]) -> Result<(String, Vec<String>), Skip> {
    let mut current = None;
    let mut choices = Vec::new();
    for token in text.split_whitespace() {
        let marked = token.strip_prefix('[').and_then(|s| s.strip_suffix(']'));
        let name = marked.unwrap_or(token);
        if marked.is_some() && current.replace(name.to_owned()).is_some() {
            return Err(Skip::CapabilityMismatch);
        }
        if allowed.contains(&name) {
            choices.push(name.to_owned());
        }
    }
    let current = current
        .filter(|name| choices.contains(name))
        .ok_or(Skip::CapabilityMismatch)?;
    Ok((current, choices))
}

fn decode_primary(target: Target, value: String) -> Result<(String, Vec<String>), Skip> {
    match target {
        Target::Thp => selected(&value, THP),
        Target::Aspm => selected(&value, ASPM),
        Target::BlockScheduler { .. } => selected(&value, SCHEDULERS),
        Target::WorkloadCpus => {
            let cpus = cpu_list(&value).map_err(|_| Skip::CapabilityMismatch)?;
            Ok((format_cpus(&cpus), Vec::new()))
        }
        _ => Ok((value, Vec::new())),
    }
}

impl Backend for FsBackend {
    fn begin_mutations(&mut self) {
        if let Some(pool) = &mut self.pool {
            pool.get_mut().invalidate();
        }
    }

    fn observe(&self, target: Target) -> Result<Reading, Skip> {
        let route = self.paths(target)?;
        let (primary, secondary) = route.as_ref();
        let (current, mut choices) = decode_primary(target, self.read(primary)?)?;
        if let Target::CpuPolicy { id, .. } = target {
            let advertised = self.read(&format!("{CPU}/policy{id}/scaling_available_governors"))?;
            choices = advertised
                .split_whitespace()
                .filter(|value| GOVERNORS.contains(value))
                .map(str::to_owned)
                .collect();
            if !choices.contains(&current) {
                return Err(Skip::CapabilityMismatch);
            }
        }
        let secondary = secondary
            .as_deref()
            .map(|path| self.read(path))
            .transpose()?;
        let mut secondary_choices = Vec::new();
        if let (Target::CpuPolicy { id, .. }, Some(value)) = (target, &secondary) {
            let advertised = self.read(&format!(
                "{CPU}/policy{id}/energy_performance_available_preferences"
            ))?;
            secondary_choices = advertised
                .split_whitespace()
                .filter(|value| EPP.contains(value))
                .map(str::to_owned)
                .collect();
            if !secondary_choices.contains(value) {
                return Err(Skip::CapabilityMismatch);
            }
        }
        let current = Value {
            primary: current,
            secondary,
        };
        if !target.valid(&current) {
            return Err(Skip::CapabilityMismatch);
        }
        Ok(Reading {
            current,
            choices,
            secondary_choices,
        })
    }

    fn writable(&self, target: Target, value: &Value) -> Result<(), Skip> {
        self.probe_write(target, &[value])
    }

    fn writable_change(&self, target: Target, before: &Value, after: &Value) -> Result<(), Skip> {
        self.probe_write(target, &[before, after])
    }

    fn live_controls(&self) -> bool {
        self.live
    }

    fn contender(&self, target: Target) -> Option<String> {
        if !target.power_managed() {
            return None;
        }
        self.power_daemons()
            .iter()
            .find(|name| {
                name.as_str() != "nvidia-powerd"
                    || matches!(
                        target,
                        Target::GpuRuntimePm { vendor, .. } if vendor == NVIDIA_VENDOR
                    )
            })
            .cloned()
    }

    fn set(&mut self, target: Target, value: &Value) -> Result<(), Skip> {
        let reading = self.observe(target)?;
        self.set_observed(target, value, &reading)
    }

    fn set_observed(
        &mut self,
        target: Target,
        value: &Value,
        reading: &Reading,
    ) -> Result<(), Skip> {
        if !reading.supports(target, value) {
            return Err(Skip::CapabilityMismatch);
        }
        self.validate_write(target, &[value])?;
        let route = self.paths(target)?;
        let (primary, secondary) = route.as_ref();
        let selected_style = matches!(
            target,
            Target::Thp | Target::Aspm | Target::BlockScheduler { .. }
        );
        let first = (
            primary.as_str(),
            value.primary.as_str(),
            selected_style,
            reading.current.primary.as_str(),
            false,
        );
        let second = secondary
            .as_deref()
            .zip(value.secondary.as_deref())
            .zip(reading.current.secondary.as_deref())
            .map(|((path, next), previous)| {
                (
                    path,
                    next,
                    false,
                    previous,
                    matches!(target, Target::CpuPolicy { .. }),
                )
            });
        let mut fields = [Some(first), second];
        if target == Target::DirtyRatios
            && second
                .is_some_and(|(_, next, _, _, _)| percent(next) < percent(&reading.current.primary))
        {
            fields.swap(0, 1);
        }
        for (path, next, selected_style, previous, refresh) in fields.into_iter().flatten() {
            // A governor change can also change the EPP, so refresh coupled readbacks.
            let needs_write = if refresh {
                self.with_text(path, |text| text.trim() != next)?
            } else {
                next != previous
            };
            if needs_write {
                self.write(path, next, selected_style)?;
            }
        }
        Ok(())
    }

    fn verify(&self, target: Target, value: &Value) -> bool {
        target.valid(value)
            && self.matches_readback(target, value).unwrap_or(false)
            && self.verify_effective(target, value)
    }

    fn verify_observed(&self, target: Target, value: &Value, reading: &Reading) -> bool {
        reading.current == *value && self.verify_effective(target, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_abi_values_are_closed_and_bounded() {
        assert!(Target::Swappiness.valid(&Value::single("200")));
        for invalid in ["201", "-1", "060", "60\n1"] {
            assert!(!Target::Swappiness.valid(&Value::single(invalid)));
        }
        assert!(Target::WorkloadCpus.valid(&Value::single("0-3,5")));
        for invalid in ["0,1", "0-3,3", "../../proc/sys", "0-99999"] {
            assert!(!Target::WorkloadCpus.valid(&Value::single(invalid)));
        }
        assert!(Disk::parse("nvme1n2").is_some());
        assert!(Disk::parse("nvme1n2p3").is_none());
        assert!(Disk::parse("dm-0").is_none());
    }

    #[test]
    fn bracket_lists_require_a_single_known_active_value() {
        assert_eq!(
            selected("none [mq-deadline] future", SCHEDULERS).unwrap().0,
            "mq-deadline"
        );
        assert_eq!(
            selected("[none] [mq-deadline]", SCHEDULERS),
            Err(Skip::CapabilityMismatch)
        );
        assert_eq!(
            selected("none [future]", SCHEDULERS),
            Err(Skip::CapabilityMismatch)
        );
    }
}
