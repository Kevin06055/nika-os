use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

/// Hash-bound schemas use strings, booleans, and exactly representable JSON integers.
/// Canonical bytes are RFC 8785 JSON, encoded as UTF-8 without a trailing newline.
pub fn canonical_bytes(value: &impl Serialize) -> serde_json::Result<Vec<u8>> {
    serde_json_canonicalizer::to_vec(value)
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, std::hash::Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Hash([u8; 32]);

impl Hash {
    pub fn of(value: &impl Serialize) -> serde_json::Result<Self> {
        Ok(Self(Sha256::digest(canonical_bytes(value)?).into()))
    }

    pub fn parse_hex(value: &str) -> Option<Self> {
        if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let mut bytes = [0; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok()?;
        }
        Some(Self(bytes))
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

// All identity fields are numeric hardware descriptors or normalized catalog IDs.
// Discovery must never derive a catalog ID from a machine-unique identifier.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CpuIdentity {
    pub vendor: CpuVendor,
    pub family: u16,
    pub model: u16,
    pub stepping: u16,
    pub microcode: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuVendor {
    Intel,
    Amd,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DeviceModel {
    pub vendor_id: u16,
    pub model_id: u32,
    pub firmware: Option<[u32; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hardware {
    pub cpu: Vec<CpuIdentity>,
    pub board: Option<DeviceModel>,
    pub bios_version: Option<[u32; 3]>,
    pub memory_mib: Option<u32>,
    pub memory_modules_mib: Vec<u32>,
    pub storage: Vec<DeviceModel>,
    pub gpu: Vec<DeviceModel>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Software {
    pub kernel: Option<[u32; 3]>,
    pub distribution: Option<Distribution>,
    pub gpu_drivers: Vec<DriverVersion>,
    pub storage_drivers: Vec<DriverVersion>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Distribution {
    Arch,
    CachyOs,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DriverVersion {
    pub catalog_id: u32,
    pub version: [u32; 3],
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Evidence {
    pub hardware: Hardware,
    pub software: Software,
    /// Display controllers found on the PCI bus. Held apart from
    /// `hardware.gpu` so schema-1 hashes stay reproducible.
    pub pci_gpus: Vec<DeviceModel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fingerprint {
    schema: u32,
    hardware: Hardware,
    pci_gpus: Vec<DeviceModel>,
    software: Software,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FingerprintHashes {
    /// Binds a plan to this hardware and software.
    pub full: Hash,
    /// Keys calibration and plan directories: CPU with microcode, memory to the
    /// GiB, board, storage and GPU models.
    pub h_hw: Hash,
    /// Binds the journal. It leaves out what an upgrade or a GPU mode switch can
    /// change, so neither strands recorded ownership.
    pub platform: Hash,
    pub legacy: LegacyHashes,
}

/// The schema-1 hashes of the same machine, still honoured for journals, plans
/// and calibration written before schema 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyHashes {
    pub full: Hash,
    pub h_hw: Hash,
}

impl FingerprintHashes {
    /// Hardware hashes under which this machine may have written the journal.
    pub fn journal_bindings(&self) -> [Hash; 3] {
        [self.platform, self.h_hw, self.legacy.h_hw]
    }

    /// Both hashes must come from the same schema.
    pub fn accepts_plan(&self, h_hw: Hash, full: Hash) -> bool {
        (h_hw, full) == (self.h_hw, self.full)
            || (h_hw, full) == (self.legacy.h_hw, self.legacy.full)
    }
}

/// Bump when the meaning of a hash changes, and keep the old computation.
pub const SCHEMA: u32 = 2;

impl Fingerprint {
    pub fn new(mut evidence: Evidence) -> Self {
        evidence.hardware.cpu.sort_unstable();
        evidence.hardware.memory_modules_mib.sort_unstable();
        evidence.hardware.storage.sort_unstable();
        evidence.hardware.gpu.sort_unstable();
        evidence.software.gpu_drivers.sort_unstable();
        evidence.software.storage_drivers.sort_unstable();
        evidence.pci_gpus.sort_unstable();
        Self {
            schema: SCHEMA,
            hardware: evidence.hardware,
            pci_gpus: evidence.pci_gpus,
            software: evidence.software,
        }
    }

    /// Project supplied evidence onto the fixed schema. Unknown fields, including
    /// all raw machine identifiers, are discarded at every level.
    pub fn from_evidence_json(input: &[u8]) -> Result<Self, InvalidEvidence> {
        serde_json::from_slice(input)
            .map(Self::new)
            .map_err(|_| InvalidEvidence)
    }

    pub fn hashes(&self) -> serde_json::Result<FingerprintHashes> {
        let hardware = &self.hardware;
        // Kernels reserve slightly different amounts of the installed memory.
        let memory_gib = hardware.memory_mib.map(|mib| mib.div_ceil(1024));
        let mut gpus: Vec<_> = hardware.gpu.iter().chain(&self.pci_gpus).collect();
        gpus.sort_unstable();
        let h_hw = Hash::of(&(
            "h_hw",
            SCHEMA,
            &hardware.cpu,
            &hardware.board,
            hardware.bios_version,
            memory_gib,
            &hardware.memory_modules_mib,
            &hardware.storage,
            gpus,
        ))?;
        let mut processors: Vec<_> = hardware
            .cpu
            .iter()
            .map(|cpu| (cpu.vendor, cpu.family, cpu.model, cpu.stepping))
            .collect();
        processors.sort_unstable();
        processors.dedup();
        Ok(FingerprintHashes {
            full: Hash::of(&("full", SCHEMA, h_hw, &self.software))?,
            h_hw,
            platform: Hash::of(&(
                "platform",
                SCHEMA,
                processors,
                memory_gib,
                &hardware.board,
            ))?,
            legacy: self.legacy_hashes()?,
        })
    }

    fn legacy_hashes(&self) -> serde_json::Result<LegacyHashes> {
        #[derive(Serialize)]
        struct SchemaOne<'a> {
            schema: u32,
            hardware: &'a Hardware,
            software: &'a Software,
        }
        Ok(LegacyHashes {
            full: Hash::of(&SchemaOne {
                schema: 1,
                hardware: &self.hardware,
                software: &self.software,
            })?,
            h_hw: Hash::of(&(1u32, &self.hardware))?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidEvidence;

impl fmt::Display for InvalidEvidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid fingerprint evidence")
    }
}

impl std::error::Error for InvalidEvidence {}
