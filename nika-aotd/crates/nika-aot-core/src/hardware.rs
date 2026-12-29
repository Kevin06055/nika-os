use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreKind {
    Performance,
    Efficiency,
    Standard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuCore {
    pub id: u32,
    pub kind: CoreKind,
    pub max_mhz: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuTopology {
    pub cores: Vec<CpuCore>,
    pub physical_cores: usize,
    pub logical_cpus: usize,
    pub model_name: Option<String>,
    pub hybrid: bool,
}

impl CpuTopology {
    pub fn performance_cores(&self) -> Vec<&CpuCore> {
        self.cores
            .iter()
            .filter(|core| core.kind == CoreKind::Performance)
            .collect()
    }

    pub fn efficiency_cores(&self) -> Vec<&CpuCore> {
        self.cores
            .iter()
            .filter(|core| core.kind == CoreKind::Efficiency)
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheHierarchy {
    pub l1_bytes: u64,
    pub l2_bytes: u64,
    pub l3_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuInfo {
    pub pci_vendor: u16,
    pub pci_device: u16,
}

impl GpuInfo {
    pub const NVIDIA_VENDOR_ID: u16 = 0x10de;

    pub fn is_nvidia(&self) -> bool {
        self.pci_vendor == Self::NVIDIA_VENDOR_ID
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerState {
    Ac,
    Battery,
    Unknown,
}

impl PowerState {
    pub fn on_battery(self) -> bool {
        self == Self::Battery
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareProfile {
    pub cpu: CpuTopology,
    pub caches: CacheHierarchy,
    pub ram_mib: u64,
    pub gpu: Option<GpuInfo>,
    pub power: PowerState,
}

impl HardwareProfile {
    /// Conservative synthetic baseline for v1. Live `/sys` and `/proc` probing
    /// is intentionally parked for v2; unit tests parse fixture strings instead.
    pub fn fallback() -> Self {
        Self {
            cpu: CpuTopology {
                cores: vec![CpuCore {
                    id: 0,
                    kind: CoreKind::Standard,
                    max_mhz: None,
                }],
                physical_cores: 1,
                logical_cpus: 1,
                model_name: Some("unknown".to_string()),
                hybrid: false,
            },
            caches: CacheHierarchy {
                l1_bytes: 32 * 1024,
                l2_bytes: 512 * 1024,
                l3_bytes: 8 * 1024 * 1024,
            },
            ram_mib: 4096,
            gpu: None,
            power: PowerState::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HardwareParseError {
    EmptyInput,
    MissingField(&'static str),
    InvalidValue { field: &'static str, value: String },
}

impl fmt::Display for HardwareParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "input did not contain any recognizable entries"),
            Self::MissingField(field) => write!(f, "missing required field: {field}"),
            Self::InvalidValue { field, value } => {
                write!(f, "invalid value for {field}: {value:?}")
            }
        }
    }
}

impl std::error::Error for HardwareParseError {}

#[derive(Debug)]
struct CpuBlock {
    processor: Option<u32>,
    physical_id: Option<String>,
    core_id: Option<String>,
    mhz: Option<f64>,
    model_name: Option<String>,
}

impl CpuBlock {
    fn new() -> Self {
        Self {
            processor: None,
            physical_id: None,
            core_id: None,
            mhz: None,
            model_name: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.processor.is_none()
            && self.physical_id.is_none()
            && self.core_id.is_none()
            && self.mhz.is_none()
            && self.model_name.is_none()
    }
}

/// Parse a synthetic `/proc/cpuinfo` fixture into a typed CPU topology.
pub fn parse_proc_cpuinfo(input: &str) -> Result<CpuTopology, HardwareParseError> {
    let mut blocks: Vec<CpuBlock> = Vec::new();
    let mut current = CpuBlock::new();

    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if !current.is_empty() {
                blocks.push(current);
                current = CpuBlock::new();
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();

        if key == "processor" {
            if !current.is_empty() {
                blocks.push(current);
                current = CpuBlock::new();
            }
            let id = value
                .parse::<u32>()
                .map_err(|_| HardwareParseError::InvalidValue {
                    field: "processor",
                    value: value.to_string(),
                })?;
            current.processor = Some(id);
        } else if key == "physical id" {
            current.physical_id = Some(value.to_string());
        } else if key == "core id" {
            current.core_id = Some(value.to_string());
        } else if key == "cpu MHz" {
            let mhz = value
                .parse::<f64>()
                .map_err(|_| HardwareParseError::InvalidValue {
                    field: "cpu MHz",
                    value: value.to_string(),
                })?;
            current.mhz = Some(mhz);
        } else if key == "model name" {
            current.model_name = Some(value.to_string());
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    if blocks.is_empty() {
        return Err(HardwareParseError::EmptyInput);
    }

    let mut cores = Vec::with_capacity(blocks.len());
    let mut physical = std::collections::BTreeSet::new();
    let mut model_name = None;

    for block in &blocks {
        let Some(id) = block.processor else {
            return Err(HardwareParseError::MissingField("processor"));
        };
        let physical_id = block.physical_id.clone().unwrap_or_else(|| "0".to_string());
        let core_id = block.core_id.clone().unwrap_or_else(|| id.to_string());
        physical.insert((physical_id, core_id));
        if model_name.is_none() {
            model_name = block.model_name.clone();
        }
        let max_mhz = block.mhz.and_then(|mhz| {
            if mhz.is_finite() && mhz > 0.0 {
                Some(mhz.round() as u32)
            } else {
                None
            }
        });
        cores.push(CpuCore {
            id,
            kind: CoreKind::Standard,
            max_mhz,
        });
    }

    let logical_cpus = cores.len();
    Ok(CpuTopology {
        cores,
        physical_cores: physical.len(),
        logical_cpus,
        model_name,
        hybrid: false,
    })
}

/// Parse a synthetic core-type fixture with one assignment per line, e.g.
/// `cpu0=P`, `cpu1: E`, `cpu2=S` (P/E/S case-insensitive, `#` comments allowed).
pub fn parse_core_type_fixture(
    input: &str,
) -> Result<Vec<(u32, CoreKind)>, HardwareParseError> {
    let mut assignments = Vec::new();
    for raw_line in input.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (cpu_part, kind_part) = line
            .split_once('=')
            .or_else(|| line.split_once(':'))
            .ok_or_else(|| HardwareParseError::InvalidValue {
                field: "core_type",
                value: line.to_string(),
            })?;
        let cpu_text = cpu_part.trim().trim_start_matches("cpu").trim();
        let cpu_id = cpu_text
            .parse::<u32>()
            .map_err(|_| HardwareParseError::InvalidValue {
                field: "core_type cpu",
                value: cpu_part.trim().to_string(),
            })?;
        let kind = match kind_part.trim().to_ascii_uppercase().as_str() {
            "P" | "PERFORMANCE" => CoreKind::Performance,
            "E" | "EFFICIENCY" => CoreKind::Efficiency,
            "S" | "STANDARD" => CoreKind::Standard,
            other => {
                return Err(HardwareParseError::InvalidValue {
                    field: "core_type kind",
                    value: other.to_string(),
                })
            }
        };
        assignments.push((cpu_id, kind));
    }
    if assignments.is_empty() {
        return Err(HardwareParseError::EmptyInput);
    }
    Ok(assignments)
}

/// Apply parsed core-type assignments to a topology, updating hybrid flags.
pub fn apply_core_types(
    topology: &mut CpuTopology,
    assignments: &[(u32, CoreKind)],
) -> Result<(), HardwareParseError> {
    for (cpu_id, kind) in assignments {
        let Some(core) = topology.cores.iter_mut().find(|core| core.id == *cpu_id) else {
            return Err(HardwareParseError::InvalidValue {
                field: "cpu id",
                value: cpu_id.to_string(),
            });
        };
        core.kind = *kind;
    }
    let has_p = topology.cores.iter().any(|core| core.kind == CoreKind::Performance);
    let has_e = topology.cores.iter().any(|core| core.kind == CoreKind::Efficiency);
    topology.hybrid = has_p && has_e;
    Ok(())
}

/// Parse `/proc/meminfo` text and return `MemTotal` in MiB.
pub fn parse_meminfo_mib(input: &str) -> Result<u64, HardwareParseError> {
    for raw_line in input.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let mut parts = rest.split_whitespace();
            let value = parts.next().ok_or(HardwareParseError::MissingField("MemTotal"))?;
            let kb = value
                .parse::<u64>()
                .map_err(|_| HardwareParseError::InvalidValue {
                    field: "MemTotal",
                    value: value.to_string(),
                })?;
            return Ok(kb / 1024);
        }
    }
    Err(HardwareParseError::MissingField("MemTotal"))
}

fn parse_size_bytes(raw: &str) -> Option<u64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let (number, multiplier) = match text.as_bytes().last().copied() {
        Some(b'K') | Some(b'k') => (&text[..text.len() - 1], 1024_u64),
        Some(b'M') | Some(b'm') => (&text[..text.len() - 1], 1024_u64 * 1024),
        Some(b'G') | Some(b'g') => (&text[..text.len() - 1], 1024_u64 * 1024 * 1024),
        _ => (text, 1_u64),
    };
    let value = number.trim().parse::<u64>().ok()?;
    value.checked_mul(multiplier)
}

/// Parse a synthetic cache fixture with lines such as `L1: 32K`, `L2 512K`,
/// `L3=8M`. Size values are bytes unless suffixed with K/M/G (1024-based).
pub fn parse_cache_fixture(input: &str) -> Result<CacheHierarchy, HardwareParseError> {
    let mut caches = CacheHierarchy::default();
    let mut found_any = false;

    for raw_line in input.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let normalized = line.replace([':', '='], " ");
        let mut parts = normalized.split_whitespace();
        let Some(level) = parts.next() else {
            continue;
        };
        let Some(size_text) = parts.next() else {
            return Err(HardwareParseError::InvalidValue {
                field: "cache size",
                value: line.to_string(),
            });
        };
        let bytes = parse_size_bytes(size_text).ok_or_else(|| {
            HardwareParseError::InvalidValue {
                field: "cache size",
                value: size_text.to_string(),
            }
        })?;
        match level.to_ascii_uppercase().as_str() {
            "L1" | "L1D" => {
                caches.l1_bytes = bytes;
                found_any = true;
            }
            "L2" => {
                caches.l2_bytes = bytes;
                found_any = true;
            }
            "L3" => {
                caches.l3_bytes = bytes;
                found_any = true;
            }
            _ => {}
        }
    }

    if !found_any {
        return Err(HardwareParseError::EmptyInput);
    }
    Ok(caches)
}

fn parse_hex_u16(raw: &str) -> Option<u16> {
    let trimmed = raw.trim().trim_start_matches("0x").trim_start_matches("0X");
    u16::from_str_radix(trimmed, 16).ok()
}

/// Parse a synthetic GPU PCI ID fixture: `0x10de:0x2684`, `10de:2684`, or
/// `vendor=0x10de device=0x2684`. Returns `None` for `none`/empty input.
pub fn parse_gpu_fixture(input: &str) -> Result<Option<GpuInfo>, HardwareParseError> {
    let text = input.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let (vendor_text, device_text) = if let Some((vendor_part, device_part)) = text.split_once(':') {
        (vendor_part.trim(), device_part.trim())
    } else {
        let mut vendor = None;
        let mut device = None;
        for token in text.split_whitespace() {
            if let Some(value) = token.strip_prefix("vendor=") {
                vendor = Some(value);
            } else if let Some(value) = token.strip_prefix("device=") {
                device = Some(value);
            }
        }
        match (vendor, device) {
            (Some(v), Some(d)) => (v, d),
            _ => {
                return Err(HardwareParseError::InvalidValue {
                    field: "gpu pci id",
                    value: text.to_string(),
                })
            }
        }
    };
    let vendor = parse_hex_u16(vendor_text).ok_or_else(|| HardwareParseError::InvalidValue {
        field: "gpu vendor",
        value: vendor_text.to_string(),
    })?;
    let device = parse_hex_u16(device_text).ok_or_else(|| HardwareParseError::InvalidValue {
        field: "gpu device",
        value: device_text.to_string(),
    })?;
    Ok(Some(GpuInfo {
        pci_vendor: vendor,
        pci_device: device,
    }))
}

/// Parse a synthetic power-supply fixture (`1`/`online`/`ac`, `0`/`offline`/
/// `discharging`/`battery`).
pub fn parse_power_fixture(input: &str) -> PowerState {
    match input.trim().to_ascii_lowercase().as_str() {
        "1" | "online" | "ac" | "charging" | "full" => PowerState::Ac,
        "0" | "offline" | "battery" | "discharging" => PowerState::Battery,
        _ => PowerState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPUINFO_FIXTURE: &str = "\
processor\t: 0
vendor_id\t: GenuineIntel
model name\t: Test Hybrid CPU
cpu MHz\t\t: 2400.000
physical id\t: 0
core id\t\t: 0

processor\t: 1
vendor_id\t: GenuineIntel
model name\t: Test Hybrid CPU
cpu MHz\t\t: 2400.000
physical id\t: 0
core id\t\t: 1

processor\t: 2
vendor_id\t: GenuineIntel
model name\t: Test Hybrid CPU
cpu MHz\t\t: 1800.000
physical id\t: 0
core id\t\t: 0

processor\t: 3
vendor_id\t: GenuineIntel
model name\t: Test Hybrid CPU
cpu MHz\t\t: 1800.000
physical id\t: 0
core id\t\t: 1
";

    #[test]
    fn parses_cpuinfo_logical_and_physical_counts() {
        let topology = parse_proc_cpuinfo(CPUINFO_FIXTURE).expect("fixture parses");
        assert_eq!(topology.logical_cpus, 4);
        assert_eq!(topology.physical_cores, 2);
        assert_eq!(topology.model_name.as_deref(), Some("Test Hybrid CPU"));
        assert_eq!(topology.cores[0].max_mhz, Some(2400));
        assert_eq!(topology.cores[2].max_mhz, Some(1800));
        assert!(!topology.hybrid);
    }

    #[test]
    fn empty_cpuinfo_is_rejected() {
        assert_eq!(
            parse_proc_cpuinfo("  \n\n"),
            Err(HardwareParseError::EmptyInput)
        );
    }

    #[test]
    fn applies_hybrid_core_types() {
        let mut topology = parse_proc_cpuinfo(CPUINFO_FIXTURE).expect("fixture parses");
        let assignments = parse_core_type_fixture("cpu0=P\ncpu1: p\ncpu2=E\ncpu3=E # atom\n")
            .expect("core types parse");
        apply_core_types(&mut topology, &assignments).expect("assignment applies");
        assert!(topology.hybrid);
        assert_eq!(topology.performance_cores().len(), 2);
        assert_eq!(topology.efficiency_cores().len(), 2);
    }

    #[test]
    fn applying_unknown_core_id_fails() {
        let mut topology = parse_proc_cpuinfo(CPUINFO_FIXTURE).expect("fixture parses");
        let err = apply_core_types(&mut topology, &[(99, CoreKind::Performance)])
            .expect_err("unknown cpu id rejected");
        assert!(matches!(err, HardwareParseError::InvalidValue { .. }));
    }

    #[test]
    fn parses_meminfo_mib() {
        let fixture = "MemTotal:       32768000 kB\nMemFree:        1024000 kB\n";
        assert_eq!(parse_meminfo_mib(fixture), Ok(32_000));
        assert!(parse_meminfo_mib("MemFree: 10 kB").is_err());
    }

    #[test]
    fn parses_cache_fixture_with_units() {
        let cache = parse_cache_fixture("L1: 32K\nL2 = 512K\nL3 8M\n# ignored\n").expect("parses");
        assert_eq!(cache.l1_bytes, 32 * 1024);
        assert_eq!(cache.l2_bytes, 512 * 1024);
        assert_eq!(cache.l3_bytes, 8 * 1024 * 1024);
        assert!(parse_cache_fixture("garbage").is_err());
    }

    #[test]
    fn parses_nvidia_gpu_pci_id() {
        let gpu = parse_gpu_fixture("0x10de:0x2684")
            .expect("parses")
            .expect("present");
        assert_eq!(gpu.pci_vendor, 0x10de);
        assert_eq!(gpu.pci_device, 0x2684);
        assert!(gpu.is_nvidia());

        let alt = parse_gpu_fixture("vendor=0x10de device=0x2684")
            .expect("parses")
            .expect("present");
        assert_eq!(alt, gpu);

        let amd = parse_gpu_fixture("0x1002:0x744c")
            .expect("parses")
            .expect("present");
        assert!(!amd.is_nvidia());
        assert_eq!(parse_gpu_fixture("none"), Ok(None));
        assert!(parse_gpu_fixture("nonsense").is_err());
    }

    #[test]
    fn parses_power_state_fixture() {
        assert_eq!(parse_power_fixture("1"), PowerState::Ac);
        assert_eq!(parse_power_fixture("Charging"), PowerState::Ac);
        assert_eq!(parse_power_fixture("0"), PowerState::Battery);
        assert_eq!(parse_power_fixture("Discharging"), PowerState::Battery);
        assert!(parse_power_fixture("discharging").on_battery());
        assert_eq!(parse_power_fixture("weird"), PowerState::Unknown);
    }
}
