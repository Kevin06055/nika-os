use aot_tuner::calibration::{CoreSample, Metrics};
use aot_tuner::roofline::*;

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
    let bandwidth = model().bandwidth;
    let caches = CacheHierarchy::default();
    for peak in [-1.0, 0.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            RooflineModel::new(peak, bandwidth, caches),
            Err(RooflineError::InvalidPeakCompute),
            "{peak}"
        );
    }
    let mut bad_bandwidth = bandwidth;
    bad_bandwidth.dram_bytes_per_sec = 0.0;
    assert_eq!(
        RooflineModel::new(1.0, bad_bandwidth, caches),
        Err(RooflineError::InvalidBandwidth)
    );
}

#[test]
fn calibration_offers_no_peak_flops_so_no_model_is_built_from_it() {
    // The core samples time integer operations, which are not FLOPs.
    let mut metrics = Metrics::default();
    metrics.cores.insert(
        0,
        CoreSample {
            operations_per_us: 720,
            dependent_load_ns: 7,
            spread_permille: 51,
        },
    );
    metrics.memory_mib_per_second = Some(8500);
    let peak = PeakCompute::from_calibration(&metrics);
    assert_eq!(peak, PeakCompute::Unavailable);
    assert_eq!(
        RooflineModel::from_peak(peak, model().bandwidth, model().caches),
        Err(RooflineError::PeakComputeUnavailable)
    );
}

#[test]
fn an_explicit_measurement_builds_a_model() {
    let measured = RooflineModel::from_peak(
        PeakCompute::Measured(100.0 * 1e9),
        model().bandwidth,
        model().caches,
    );
    assert_eq!(measured, Ok(model()));
}
