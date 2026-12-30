use aot_tuner::planner::Profile;
use aot_tuner::power::{
    delta, pacing, policy, LimiterOwner, MesaCache, MesaError, Scheduler, Wait, BASELINE,
};
use aot_tuner::scx::ScxMode;

const MODES: [Profile; 3] = [Profile::Performance, Profile::Balanced, Profile::Battery];

#[test]
fn balanced_is_the_baseline_and_other_modes_are_deltas() {
    assert_eq!(delta(Profile::Balanced), Default::default());
    assert_eq!(policy(Profile::Balanced), BASELINE);
    assert_ne!(policy(Profile::Performance), BASELINE);
    assert_ne!(policy(Profile::Battery), BASELINE);
}

#[test]
fn every_mode_maps_to_one_scheduler_and_loader_mode() {
    for (profile, scheduler, mode) in [
        (Profile::Performance, Scheduler::ScxLavd, ScxMode::Gaming),
        (Profile::Balanced, Scheduler::ScxBpfland, ScxMode::Auto),
        (Profile::Battery, Scheduler::ScxLavd, ScxMode::PowerSave),
    ] {
        let policy = policy(profile);
        assert_eq!((policy.scheduler, policy.scx_mode), (scheduler, mode));
    }
}

#[test]
fn hugepage_hygiene_does_not_vary_by_mode() {
    for profile in MODES {
        let policy = policy(profile);
        assert_eq!(policy.thp, "madvise");
        assert_eq!(policy.compaction_proactiveness, 0);
        assert!(policy.advise_hugepages);
    }
}

#[test]
fn battery_never_spins_and_sleeps_in_one_piece() {
    let pacing = pacing(Profile::Battery, LimiterOwner::NikaPace);
    assert_eq!(pacing.spin_us, 0);
    for remaining in [1, 500, 33_333] {
        assert_eq!(pacing.next_wait(remaining), Wait::Sleep(remaining));
    }
    assert_eq!(pacing.next_wait(0), Wait::Done);
}

#[test]
fn performance_bounds_each_sleep_then_spins_to_the_deadline() {
    let pacing = pacing(Profile::Performance, LimiterOwner::NikaPace);
    // A long frame-cap wait is split so clocks do not slump.
    assert_eq!(pacing.next_wait(16_000), Wait::Sleep(2_000));
    assert_eq!(pacing.next_wait(1_500), Wait::Sleep(800));
    assert_eq!(pacing.next_wait(700), Wait::Spin(700));
    assert_eq!(pacing.next_wait(0), Wait::Done);
}

#[test]
fn balanced_uses_a_shorter_spin_and_a_longer_sleep_floor() {
    let pacing = pacing(Profile::Balanced, LimiterOwner::NikaPace);
    assert_eq!(pacing.next_wait(16_000), Wait::Sleep(4_000));
    assert_eq!(pacing.next_wait(250), Wait::Spin(250));
}

#[test]
fn only_one_limiter_owns_the_frame() {
    use LimiterOwner::{DriverLowLatency, Gamescope, NikaPace, None};
    assert_eq!(LimiterOwner::resolve([]), None);
    assert_eq!(LimiterOwner::resolve([NikaPace]), NikaPace);
    assert_eq!(LimiterOwner::resolve([NikaPace, Gamescope]), Gamescope);
    assert_eq!(
        LimiterOwner::resolve([Gamescope, DriverLowLatency, NikaPace]),
        DriverLowLatency
    );
    for profile in MODES {
        for owner in [None, Gamescope, DriverLowLatency] {
            let pacing = pacing(profile, owner);
            assert_eq!(pacing.spin_us, 0);
            assert_eq!(pacing.next_wait(16_000), Wait::Done, "{owner:?}");
        }
    }
}

#[test]
fn a_size_cap_clears_single_file_mode_which_would_ignore_it() {
    let env = MesaCache::Capped { max_size_gib: 4 }.env().unwrap();
    assert_eq!(env.set["MESA_SHADER_CACHE_MAX_SIZE"], "4G");
    assert!(env.unset.contains(&"MESA_DISK_CACHE_SINGLE_FILE"));
}

#[test]
fn single_file_mode_never_carries_a_size_cap_or_the_overlay() {
    let env = MesaCache::SingleFile {
        read_only: vec!["base".into(), "title".into()],
    }
    .env()
    .unwrap();
    assert_eq!(env.set["MESA_DISK_CACHE_SINGLE_FILE"], "1");
    assert_eq!(env.set["MESA_DISK_CACHE_READ_ONLY_FOZ_DBS"], "base,title");
    for name in [
        "MESA_SHADER_CACHE_MAX_SIZE",
        "MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ",
    ] {
        assert!(!env.set.contains_key(name));
        assert!(env.unset.contains(&name));
    }
}

#[test]
fn the_overlay_requires_single_file_mode_to_be_unset() {
    let env = MesaCache::Overlay {
        read_only: vec!["base".into()],
        max_size_gib: Some(2),
    }
    .env()
    .unwrap();
    assert_eq!(env.set["MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ"], "1");
    assert_eq!(env.set["MESA_SHADER_CACHE_MAX_SIZE"], "2G");
    assert!(!env.set.contains_key("MESA_DISK_CACHE_SINGLE_FILE"));
    assert!(env.unset.contains(&"MESA_DISK_CACHE_SINGLE_FILE"));
}

#[test]
fn inheriting_leaves_the_environment_alone_and_bad_lists_are_refused() {
    let env = MesaCache::Inherit.env().unwrap();
    assert!(env.set.is_empty() && env.unset.is_empty());
    let overlay = |read_only| MesaCache::Overlay {
        read_only,
        max_size_gib: None,
    };
    assert_eq!(overlay(vec![]).env(), Err(MesaError::NoDatabases));
    assert_eq!(
        overlay((0..9).map(|n| format!("db{n}")).collect()).env(),
        Err(MesaError::TooManyDatabases)
    );
    for name in ["", "a,b", "../x", "c\\d"] {
        assert_eq!(
            overlay(vec![name.into()]).env(),
            Err(MesaError::InvalidName)
        );
    }
    assert_eq!(
        MesaCache::Capped { max_size_gib: 0 }.env(),
        Err(MesaError::ZeroSize)
    );
}
