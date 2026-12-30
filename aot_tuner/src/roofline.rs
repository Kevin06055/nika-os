//! Cache-aware roofline arithmetic.
//!
//! Deferred: nothing in the tuner measures peak FLOPs, so no plan is derived
//! from this model. There are no built-in peak or bandwidth figures, and a
//! caller without a measurement gets an error.

use crate::calibration::Metrics;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheHierarchy {
    pub l1_bytes: u64,
    pub l2_bytes: u64,
    pub l3_bytes: u64,
}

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
    PeakComputeUnavailable,
}

/// Where a peak floating-point rate comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PeakCompute {
    Unavailable,
    /// FLOPs per second from a floating-point benchmark.
    Measured(f64),
}

impl PeakCompute {
    /// Calibration times integer operations and streaming reads. Neither is a
    /// FLOP rate, so this stays unavailable until calibration measures one.
    pub fn from_calibration(_metrics: &Metrics) -> Self {
        Self::Unavailable
    }
}

impl fmt::Display for RooflineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonPositiveBytes => write!(f, "bytes must be greater than zero"),
            Self::InvalidPeakCompute => write!(f, "peak compute must be finite and positive"),
            Self::InvalidBandwidth => write!(f, "bandwidth tiers must be finite and positive"),
            Self::PeakComputeUnavailable => write!(f, "no peak floating-point rate was measured"),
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

    pub fn from_peak(
        peak: PeakCompute,
        bandwidth: BandwidthTiers,
        caches: CacheHierarchy,
    ) -> Result<Self, RooflineError> {
        match peak {
            PeakCompute::Measured(rate) => Self::new(rate, bandwidth, caches),
            PeakCompute::Unavailable => Err(RooflineError::PeakComputeUnavailable),
        }
    }

    pub fn validate(&self) -> Result<(), RooflineError> {
        if !self.peak_flops_per_sec.is_finite() || self.peak_flops_per_sec <= 0.0 {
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
