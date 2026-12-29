use crate::hardware::{CacheHierarchy, HardwareProfile};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheTier {
    L1,
    L2,
    L3,
    Dram,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bottleneck {
    ComputeBound,
    MemoryBound { level: CacheTier },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandwidthTiers {
    pub l1_bytes_per_sec: f64,
    pub l2_bytes_per_sec: f64,
    pub l3_bytes_per_sec: f64,
    pub dram_bytes_per_sec: f64,
}

impl Default for BandwidthTiers {
    fn default() -> Self {
        Self {
            l1_bytes_per_sec: 256.0 * 1e9,
            l2_bytes_per_sec: 128.0 * 1e9,
            l3_bytes_per_sec: 64.0 * 1e9,
            dram_bytes_per_sec: 51.2 * 1e9,
        }
    }
}

impl BandwidthTiers {
    pub fn for_tier(&self, tier: CacheTier) -> f64 {
        match tier {
            CacheTier::L1 => self.l1_bytes_per_sec,
            CacheTier::L2 => self.l2_bytes_per_sec,
            CacheTier::L3 => self.l3_bytes_per_sec,
            CacheTier::Dram => self.dram_bytes_per_sec,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandwidthCeilings {
    pub l1: f64,
    pub l2: f64,
    pub l3: f64,
    pub dram: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RooflineError {
    NonPositiveBytes,
    InvalidPeakCompute,
    InvalidBandwidth,
}

impl fmt::Display for RooflineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonPositiveBytes => write!(f, "bytes must be greater than zero"),
            Self::InvalidPeakCompute => write!(f, "peak compute must be finite and non-negative"),
            Self::InvalidBandwidth => write!(f, "bandwidth tiers must be finite and positive"),
        }
    }
}

impl std::error::Error for RooflineError {}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RooflineModel {
    pub peak_flops_per_sec: f64,
    pub bandwidth: BandwidthTiers,
    pub caches: CacheHierarchy,
}

impl RooflineModel {
    pub fn new(
        peak_flops_per_sec: f64,
        bandwidth: BandwidthTiers,
        caches: CacheHierarchy,
    ) -> Result<Self, RooflineError> {
        let model = Self {
            peak_flops_per_sec,
            bandwidth,
            caches,
        };
        model.validate()?;
        Ok(model)
    }

    pub fn from_profile(profile: &HardwareProfile) -> Result<Self, RooflineError> {
        Self::new(
            profile_default_peak_flops(profile),
            BandwidthTiers::default(),
            profile.caches,
        )
    }

    pub fn validate(&self) -> Result<(), RooflineError> {
        if !self.peak_flops_per_sec.is_finite() || self.peak_flops_per_sec < 0.0 {
            return Err(RooflineError::InvalidPeakCompute);
        }
        for tier in [CacheTier::L1, CacheTier::L2, CacheTier::L3, CacheTier::Dram] {
            let bandwidth = self.bandwidth.for_tier(tier);
            if !bandwidth.is_finite() || bandwidth <= 0.0 {
                return Err(RooflineError::InvalidBandwidth);
            }
        }
        Ok(())
    }

    pub fn operational_intensity(flops: f64, bytes: u64) -> Result<f64, RooflineError> {
        if bytes == 0 {
            return Err(RooflineError::NonPositiveBytes);
        }
        Ok(flops / bytes as f64)
    }

    pub fn ridge_point(&self, tier: CacheTier) -> f64 {
        self.peak_flops_per_sec / self.bandwidth.for_tier(tier)
    }

    pub fn memory_bound_ceiling(&self, tier: CacheTier, operational_intensity: f64) -> f64 {
        self.bandwidth.for_tier(tier) * operational_intensity
    }

    pub fn achievable_flops_per_sec(&self, tier: CacheTier, operational_intensity: f64) -> f64 {
        self.memory_bound_ceiling(tier, operational_intensity)
            .min(self.peak_flops_per_sec)
    }

    pub fn ceilings(&self, operational_intensity: f64) -> BandwidthCeilings {
        BandwidthCeilings {
            l1: self.achievable_flops_per_sec(CacheTier::L1, operational_intensity),
            l2: self.achievable_flops_per_sec(CacheTier::L2, operational_intensity),
            l3: self.achievable_flops_per_sec(CacheTier::L3, operational_intensity),
            dram: self.achievable_flops_per_sec(CacheTier::Dram, operational_intensity),
        }
    }

    pub fn tier_for_working_set(&self, working_set_bytes: u64) -> CacheTier {
        if self.caches.l1_bytes > 0 && working_set_bytes <= self.caches.l1_bytes {
            CacheTier::L1
        } else if self.caches.l2_bytes > 0 && working_set_bytes <= self.caches.l2_bytes {
            CacheTier::L2
        } else if self.caches.l3_bytes > 0 && working_set_bytes <= self.caches.l3_bytes {
            CacheTier::L3
        } else {
            CacheTier::Dram
        }
    }

    pub fn classify(&self, operational_intensity: f64, working_set_bytes: u64) -> Bottleneck {
        let tier = self.tier_for_working_set(working_set_bytes);
        let ridge = self.ridge_point(tier);
        if operational_intensity >= ridge {
            Bottleneck::ComputeBound
        } else {
            Bottleneck::MemoryBound { level: tier }
        }
    }
}

fn profile_default_peak_flops(profile: &HardwareProfile) -> f64 {
    let base_per_core = 64.0 * 1e9;
    let cores = profile.cpu.logical_cpus.max(1) as f64;
    if profile.gpu.is_some_and(|gpu| gpu.is_nvidia()) {
        cores * base_per_core + 8.0 * 1e12
    } else {
        cores * base_per_core
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{CoreKind, CpuCore, CpuTopology, GpuInfo, PowerState};

    fn model() -> RooflineModel {
        RooflineModel::new(
            100.0 * 1e9,
            BandwidthTiers {
                l1_bytes_per_sec: 200.0 * 1e9,
                l2_bytes_per_sec: 100.0 * 1e9,
                l3_bytes_per_sec: 50.0 * 1e9,
                dram_bytes_per_sec: 20.0 * 1e9,
            },
            CacheHierarchy {
                l1_bytes: 32 * 1024,
                l2_bytes: 256 * 1024,
                l3_bytes: 8 * 1024 * 1024,
            },
        )
        .expect("valid model")
    }

    #[test]
    fn computes_operational_intensity() {
        assert_eq!(
            RooflineModel::operational_intensity(256.0, 64),
            Ok(4.0)
        );
        assert_eq!(
            RooflineModel::operational_intensity(1.0, 0),
            Err(RooflineError::NonPositiveBytes)
        );
    }

    #[test]
    fn ridge_points_match_peak_over_bandwidth() {
        let model = model();
        assert_eq!(model.ridge_point(CacheTier::L1), 0.5);
        assert_eq!(model.ridge_point(CacheTier::Dram), 5.0);
    }

    #[test]
    fn ceilings_are_clamped_to_peak_compute() {
        let model = model();
        let low = model.ceilings(1.0);
        assert_eq!(low.l1, 100.0 * 1e9);
        assert_eq!(low.dram, 20.0 * 1e9);

        let high = model.ceilings(100.0);
        assert_eq!(high.l1, 100.0 * 1e9);
        assert_eq!(high.dram, 100.0 * 1e9);
    }

    #[test]
    fn classifies_tier_aware_bottlenecks() {
        let model = model();
        assert_eq!(
            model.classify(0.25, 1024),
            Bottleneck::MemoryBound {
                level: CacheTier::L1
            }
        );
        assert_eq!(model.classify(1.0, 1024), Bottleneck::ComputeBound);
        assert_eq!(
            model.classify(1.0, 1024 * 1024),
            Bottleneck::MemoryBound {
                level: CacheTier::L3
            }
        );
        assert_eq!(
            model.classify(2.0, 64 * 1024 * 1024),
            Bottleneck::MemoryBound {
                level: CacheTier::Dram
            }
        );
        assert_eq!(model.classify(8.0, 64 * 1024 * 1024), Bottleneck::ComputeBound);
    }

    #[test]
    fn rejects_invalid_model_parameters() {
        let bandwidth = BandwidthTiers::default();
        let caches = CacheHierarchy::default();
        assert_eq!(
            RooflineModel::new(-1.0, bandwidth, caches),
            Err(RooflineError::InvalidPeakCompute)
        );
        let mut bad_bandwidth = bandwidth;
        bad_bandwidth.dram_bytes_per_sec = 0.0;
        assert_eq!(
            RooflineModel::new(1.0, bad_bandwidth, caches),
            Err(RooflineError::InvalidBandwidth)
        );
    }

    #[test]
    fn builds_from_hardware_profile() {
        let profile = HardwareProfile {
            cpu: CpuTopology {
                cores: vec![CpuCore {
                    id: 0,
                    kind: CoreKind::Standard,
                    max_mhz: Some(3000),
                }],
                physical_cores: 1,
                logical_cpus: 4,
                model_name: Some("Test".to_string()),
                hybrid: false,
            },
            caches: CacheHierarchy {
                l1_bytes: 48 * 1024,
                l2_bytes: 1024 * 1024,
                l3_bytes: 32 * 1024 * 1024,
            },
            ram_mib: 16384,
            gpu: Some(GpuInfo {
                pci_vendor: 0x10de,
                pci_device: 0x2684,
            }),
            power: PowerState::Ac,
        };
        let model = RooflineModel::from_profile(&profile).expect("model builds");
        assert!(model.peak_flops_per_sec > 8.0 * 1e12);
        assert_eq!(model.caches.l3_bytes, 32 * 1024 * 1024);
        assert_eq!(model.tier_for_working_set(1024), CacheTier::L1);
    }
}
