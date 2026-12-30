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
