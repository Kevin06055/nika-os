//! GPU and Vulkan discovery.
//!
//! GPU models come from sysfs, which is the same for every user whether or not a
//! driver is loaded, so they feed the identity hashes. What `vulkaninfo` reports
//! depends on the loader, the drivers and who runs it, so it is kept beside the
//! fingerprint under its own digest.

use crate::fingerprint::{DeviceModel, Hash};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const MAX_REPORT: u64 = 4 * 1024 * 1024;
const MAX_DEVICES: usize = 16;

/// Display controllers under `<sys>/bus/pci/devices`.
pub fn pci_gpus(sys: &Path) -> Vec<DeviceModel> {
    let Ok(entries) = fs::read_dir(sys.join("bus/pci/devices")) else {
        return Vec::new();
    };
    let mut devices: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let hex = |name: &str| {
                let mut text = String::new();
                File::open(entry.path().join(name))
                    .ok()?
                    .take(32)
                    .read_to_string(&mut text)
                    .ok()?;
                u32::from_str_radix(text.trim().strip_prefix("0x")?, 16).ok()
            };
            // PCI base class 0x03 is a display controller.
            (hex("class")? >> 16 == 0x03).then_some(())?;
            Some(DeviceModel {
                vendor_id: u16::try_from(hex("vendor")?).ok()?,
                model_id: hex("device")?,
                firmware: None,
            })
        })
        .collect();
    devices.sort_unstable();
    devices
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceType {
    Integrated,
    Discrete,
    Virtual,
    Cpu,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryClass {
    /// One physical pool shared with the CPU.
    UmaShared,
    /// Separate video memory that the host can map in full.
    DiscreteRebar,
    /// Separate video memory reached through staging or a small aperture.
    DiscreteSplit,
}

/// Field order gives a stable device order. Per-unit identifiers are never read.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct GraphicsDevice {
    pub vendor_id: u16,
    pub device_id: u16,
    pub device_type: DeviceType,
    pub driver_id: Option<String>,
    pub driver_name: Option<String>,
    pub driver_info: Option<String>,
    pub driver_version: Option<String>,
    pub api_version: Option<String>,
    /// Changes when cached pipelines stop being valid.
    pub pipeline_cache_uuid: Option<String>,
    /// `None` when the report lacks what the answer needs.
    pub memory_class: Option<MemoryClass>,
}

#[derive(Default)]
struct Heap {
    bytes: u64,
    device_local: bool,
}

#[derive(Default)]
struct MemoryType {
    heap: Option<usize>,
    device_local: bool,
    host_visible: bool,
}

enum Entry {
    None,
    Heap,
    Type,
}

#[derive(Default)]
struct Block {
    fields: [Option<String>; FIELDS.len()],
    heaps: Vec<Heap>,
    types: Vec<MemoryType>,
}

const FIELDS: [&str; 9] = [
    "vendorID",
    "deviceID",
    "deviceType",
    "driverID",
    "driverName",
    "driverInfo",
    "driverVersion",
    "apiVersion",
    "pipelineCacheUUID",
];

impl Block {
    fn classify(&self, device_type: DeviceType) -> Option<MemoryClass> {
        match device_type {
            DeviceType::Integrated | DeviceType::Cpu => Some(MemoryClass::UmaShared),
            DeviceType::Discrete if !self.types.is_empty() => {
                let video = self
                    .heaps
                    .iter()
                    .filter(|heap| heap.device_local)
                    .map(|heap| heap.bytes)
                    .fold(0, u64::saturating_add);
                if video == 0 {
                    return None;
                }
                let mapped = self
                    .types
                    .iter()
                    .filter(|kind| kind.device_local && kind.host_visible)
                    .filter_map(|kind| self.heaps.get(kind.heap?))
                    .map(|heap| heap.bytes)
                    .max()
                    .unwrap_or(0);
                Some(if mapped >= video / 10 * 9 {
                    MemoryClass::DiscreteRebar
                } else {
                    MemoryClass::DiscreteSplit
                })
            }
            _ => None,
        }
    }

    fn device(&self) -> Option<GraphicsDevice> {
        let [vendor, device, kind, driver_id, driver_name, driver_info, driver_version, api, uuid] =
            &self.fields;
        let number = |text: &Option<String>| {
            u16::from_str_radix(text.as_ref()?.strip_prefix("0x")?, 16).ok()
        };
        // Vulkan's own vendor IDs, such as llvmpipe's 0x10005, exceed PCI's range.
        let vendor = u32::from_str_radix(vendor.as_ref()?.strip_prefix("0x")?, 16).ok()?;
        let device_type = match kind.as_deref()? {
            "PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU" => DeviceType::Integrated,
            "PHYSICAL_DEVICE_TYPE_DISCRETE_GPU" => DeviceType::Discrete,
            "PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU" => DeviceType::Virtual,
            "PHYSICAL_DEVICE_TYPE_CPU" => DeviceType::Cpu,
            _ => DeviceType::Other,
        };
        // `vulkaninfo` appends the raw number, as in `1.4.323 (4211011)`.
        let version = |text: &Option<String>| {
            text.as_ref()
                .and_then(|text| text.split_whitespace().next().map(str::to_owned))
        };
        Some(GraphicsDevice {
            vendor_id: vendor as u16,
            device_id: number(device)?,
            device_type,
            driver_id: driver_id.clone(),
            driver_name: driver_name.clone(),
            driver_info: driver_info.clone(),
            driver_version: version(driver_version),
            api_version: version(api),
            pipeline_cache_uuid: uuid.clone(),
            memory_class: self.classify(device_type),
        })
    }
}

/// Reads both `vulkaninfo` and `vulkaninfo --summary` text.
pub fn parse_vulkaninfo(report: &str) -> Vec<GraphicsDevice> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut memory = false;
    let mut entry = Entry::None;
    for line in report.lines() {
        let text = line.trim();
        if line
            .strip_prefix("GPU")
            .and_then(|rest| rest.strip_suffix(':'))
            .is_some_and(|index| index.parse::<u16>().is_ok())
        {
            if blocks.len() == MAX_DEVICES {
                break;
            }
            blocks.push(Block::default());
            memory = false;
            continue;
        }
        let Some(block) = blocks.last_mut() else {
            continue;
        };
        if line.starts_with("Vk") && text.ends_with(':') {
            memory = text == "VkPhysicalDeviceMemoryProperties:";
            entry = Entry::None;
        } else if memory {
            if text.starts_with("memoryHeaps[") {
                block.heaps.push(Heap::default());
                entry = Entry::Heap;
            } else if text.starts_with("memoryTypes[") {
                block.types.push(MemoryType::default());
                entry = Entry::Type;
            } else {
                match entry {
                    Entry::Heap => {
                        let Some(heap) = block.heaps.last_mut() else {
                            continue;
                        };
                        if let Some((key, value)) = text.split_once('=') {
                            if key.trim() == "size" {
                                heap.bytes = value
                                    .split_whitespace()
                                    .next()
                                    .and_then(|bytes| bytes.parse().ok())
                                    .unwrap_or(0);
                            }
                        }
                        heap.device_local |= text == "MEMORY_HEAP_DEVICE_LOCAL_BIT";
                    }
                    Entry::Type => {
                        let Some(kind) = block.types.last_mut() else {
                            continue;
                        };
                        if let Some((key, value)) = text.split_once('=') {
                            if key.trim() == "heapIndex" {
                                kind.heap = value.trim().parse().ok();
                            }
                        }
                        kind.device_local |= text == "MEMORY_PROPERTY_DEVICE_LOCAL_BIT";
                        kind.host_visible |= text == "MEMORY_PROPERTY_HOST_VISIBLE_BIT";
                    }
                    Entry::None => {}
                }
            }
        } else if let Some((key, value)) = text.split_once('=') {
            if let Some(index) = FIELDS.iter().position(|field| *field == key.trim()) {
                let value = value.trim();
                if block.fields[index].is_none() && value.len() <= 256 {
                    block.fields[index] = Some(value.to_owned());
                }
            }
        }
    }
    let mut devices: Vec<_> = blocks.iter().filter_map(Block::device).collect();
    devices.sort_unstable();
    devices.dedup();
    devices
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeFailure {
    Missing,
    Failed,
    TimedOut,
}

impl From<ProbeFailure> for ProbeStatus {
    fn from(failure: ProbeFailure) -> Self {
        match failure {
            ProbeFailure::Missing => Self::Missing,
            ProbeFailure::Failed => Self::Failed,
            ProbeFailure::TimedOut => Self::TimedOut,
        }
    }
}

/// Source of a `vulkaninfo` report.
pub trait VulkanProbe {
    fn report(&self) -> Result<String, ProbeFailure>;
}

/// A report saved earlier.
pub struct ReportFile(pub PathBuf);

impl VulkanProbe for ReportFile {
    fn report(&self) -> Result<String, ProbeFailure> {
        let file = File::open(&self.0).map_err(failure)?;
        read_report(file).ok_or(ProbeFailure::Failed)
    }
}

/// Runs the tool, bounded in time and output.
pub struct VulkanInfo {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub timeout: Duration,
}

impl VulkanInfo {
    /// An absolute path, so a privileged run cannot pick up another `PATH` entry.
    pub fn system() -> Self {
        Self {
            program: "/usr/bin/vulkaninfo".into(),
            args: Vec::new(),
            timeout: Duration::from_secs(20),
        }
    }
}

impl VulkanProbe for VulkanInfo {
    fn report(&self) -> Result<String, ProbeFailure> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(failure)?;
        let mut output = child.stdout.take().ok_or(ProbeFailure::Failed)?;
        let (send, receive) = mpsc::channel();
        // Not joined: a stuck tool must not be able to hold up the caller.
        thread::spawn(move || {
            let report = read_report(&mut output);
            // Drain an oversized report so the child can exit.
            let _ = io::copy(&mut output, &mut io::sink());
            let _ = send.send(report);
        });
        let deadline = Instant::now() + self.timeout;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(failure)? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ProbeFailure::TimedOut);
            }
            thread::sleep(Duration::from_millis(10));
        };
        if !status.success() {
            return Err(ProbeFailure::Failed);
        }
        receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| ProbeFailure::TimedOut)?
            .ok_or(ProbeFailure::Failed)
    }
}

fn failure(error: io::Error) -> ProbeFailure {
    if error.kind() == io::ErrorKind::NotFound {
        ProbeFailure::Missing
    } else {
        ProbeFailure::Failed
    }
}

fn read_report(source: impl Read) -> Option<String> {
    let mut bytes = Vec::new();
    source.take(MAX_REPORT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_REPORT).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Probed,
    NotRun,
    Missing,
    Failed,
    TimedOut,
    Unparsed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Graphics {
    pub schema: u16,
    pub status: ProbeStatus,
    pub devices: Vec<GraphicsDevice>,
}

impl Graphics {
    /// The device a renderer should pick by default: a discrete GPU over an
    /// integrated one, and a software rasterizer only when nothing else exists.
    /// Advisory: the presenter reports the device it really used.
    pub fn preferred(&self) -> Option<&GraphicsDevice> {
        self.devices.iter().min_by_key(|device| match device.device_type {
            DeviceType::Discrete => 0,
            DeviceType::Integrated => 1,
            DeviceType::Virtual => 2,
            DeviceType::Other => 3,
            DeviceType::Cpu => 4,
        })
    }

    fn new(status: ProbeStatus, devices: Vec<GraphicsDevice>) -> Self {
        Self {
            schema: 1,
            status,
            devices,
        }
    }

    pub fn not_run() -> Self {
        Self::new(ProbeStatus::NotRun, Vec::new())
    }

    pub fn probe(probe: &dyn VulkanProbe) -> Self {
        Self::from_report(&probe.report())
    }

    pub fn from_report(report: &Result<String, ProbeFailure>) -> Self {
        let status = match report {
            Ok(report) => {
                let devices = parse_vulkaninfo(report);
                if !devices.is_empty() {
                    return Self::new(ProbeStatus::Probed, devices);
                }
                ProbeStatus::Unparsed
            }
            Err(failure) => (*failure).into(),
        };
        Self::new(status, Vec::new())
    }

    /// Key for anything that a driver or device change invalidates.
    pub fn hash(&self) -> serde_json::Result<Hash> {
        Hash::of(self)
    }
}
