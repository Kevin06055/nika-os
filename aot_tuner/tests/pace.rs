//! The `nika_pace` contract: who may wait, for how long, and on what evidence.

use aot_tuner::hw::{Graphics, GraphicsDevice, MemoryClass};
use aot_tuner::kernel::{Target, Value};
use aot_tuner::pace::{
    suppress, Action, Contract, ExercisedSurface, Feedback, GraphicsBinding, GraphicsChange, Guard,
    PresentPath, Refusal, Request, Role, Upload, WaitMethod,
};
use aot_tuner::planner::Profile;
use aot_tuner::power::{LimiterOwner, Wait};
use aot_tuner::runtime::{Cause, Contention};
use aot_tuner::telemetry::{AudioStats, Cadence, Recorder, Sample, SpikeReport};

const HYBRID: &str = include_str!("fixtures/vulkaninfo-hybrid-laptop.txt");
const PARTIAL: &str = include_str!("fixtures/vulkaninfo-radv-partial-aperture.txt");
const MODES: [Profile; 3] = [Profile::Performance, Profile::Balanced, Profile::Battery];

fn graphics(report: &str) -> Graphics {
    Graphics::from_report(&Ok(report.into()))
}

fn vulkan(mode: Profile, limiter: LimiterOwner) -> Request<'static> {
    Request {
        path: PresentPath::VulkanHost,
        mode,
        limiter,
        guard: Guard::Clear,
        graphics: None,
        surface: None,
    }
}

fn exercised(vendor_id: u16, device_id: u16) -> ExercisedSurface {
    ExercisedSurface {
        vendor_id,
        device_id,
        image_count: 3,
        wait_method: WaitMethod::PresentWait2,
        completed_waits: 120,
    }
}

#[test]
fn the_ps1_player_paces_itself_so_nika_pace_only_observes() {
    for mode in MODES {
        let contract = Contract::new(&Request {
            path: PresentPath::Ps1Host,
            ..vulkan(mode, LimiterOwner::None)
        })
        .unwrap();
        assert_eq!(contract.role, Role::Observe);
        assert_eq!(contract.pacing.limiter_owner, LimiterOwner::GuestRuntime);
        assert_eq!(contract.pacing.spin_us, 0);
        assert_eq!(contract.pacing.next_wait(16_000), Wait::Done);
        assert_eq!(contract.upload, Upload::NotApplicable);
        assert_eq!(contract.feedback, Feedback::None);
    }
}

#[test]
fn no_second_limiter_can_be_stacked_on_the_ps1_player() {
    for limiter in [
        LimiterOwner::NikaPace,
        LimiterOwner::Gamescope,
        LimiterOwner::DriverLowLatency,
    ] {
        let refused = Contract::new(&Request {
            path: PresentPath::Ps1Host,
            ..vulkan(Profile::Balanced, limiter)
        });
        assert_eq!(
            refused.unwrap_err(),
            Refusal::StackedLimiter {
                owner: LimiterOwner::GuestRuntime,
                requested: limiter
            }
        );
    }
}

#[test]
fn a_vulkan_surface_cannot_be_claimed_for_the_ps1_path() {
    let surface = exercised(0x10de, 0x27e0);
    let refused = Contract::new(&Request {
        path: PresentPath::Ps1Host,
        surface: Some(&surface),
        ..vulkan(Profile::Balanced, LimiterOwner::None)
    });
    assert_eq!(refused.unwrap_err(), Refusal::NoVulkanSurface);
}

#[test]
fn on_vulkan_only_the_limiter_owner_waits() {
    for mode in MODES {
        for limiter in [
            LimiterOwner::None,
            LimiterOwner::Gamescope,
            LimiterOwner::DriverLowLatency,
        ] {
            let contract = Contract::new(&vulkan(mode, limiter)).unwrap();
            assert_eq!(contract.role, Role::Observe);
            assert_eq!(contract.pacing.next_wait(16_000), Wait::Done);
        }
        let contract = Contract::new(&vulkan(mode, LimiterOwner::NikaPace)).unwrap();
        assert_eq!(contract.role, Role::Pace);
    }
}

#[test]
fn spin_scales_with_the_mode_and_long_waits_stay_bounded() {
    let budget = |mode| {
        let pacing = Contract::new(&vulkan(mode, LimiterOwner::NikaPace))
            .unwrap()
            .pacing;
        (pacing.spin_us, pacing.max_sleep_us)
    };
    assert_eq!(budget(Profile::Performance), (700, Some(2_000)));
    assert_eq!(budget(Profile::Balanced), (250, Some(4_000)));
    assert_eq!(budget(Profile::Battery), (0, None));
}

fn contested(target: Target, cause: Cause) -> Contention {
    Contention {
        target,
        cause,
        observed: None::<Value>,
    }
}

#[test]
fn contention_over_cpu_power_lowers_the_wait_budget() {
    let daemon = contested(Target::Boost, Cause::Daemon("tuned".into()));
    let drift = contested(Target::Boost, Cause::Drift);
    let aspm = contested(Target::Aspm, Cause::Drift);
    assert_eq!(Guard::from_contention(&[]), Guard::Clear);
    assert_eq!(Guard::from_contention(&[aspm]), Guard::Clear);
    assert_eq!(
        Guard::from_contention(std::slice::from_ref(&daemon)),
        Guard::Downgrade
    );
    assert_eq!(Guard::from_contention(&[drift, daemon]), Guard::Yield);

    let budget = |mode, guard| {
        let pacing = Contract::new(&Request {
            guard,
            ..vulkan(mode, LimiterOwner::NikaPace)
        })
        .unwrap()
        .pacing;
        (pacing.spin_us, pacing.max_sleep_us)
    };
    // A daemon caps the budget at balanced and never raises a lower mode.
    assert_eq!(
        budget(Profile::Performance, Guard::Downgrade),
        (250, Some(4_000))
    );
    assert_eq!(
        budget(Profile::Balanced, Guard::Downgrade),
        (250, Some(4_000))
    );
    assert_eq!(budget(Profile::Battery, Guard::Downgrade), (0, None));
    // Drift stops spinning; the sleep bound against clock slump stays.
    assert_eq!(budget(Profile::Performance, Guard::Yield), (0, Some(2_000)));
    assert_eq!(budget(Profile::Battery, Guard::Yield), (0, None));
}

#[test]
fn present_feedback_needs_a_surface_that_was_exercised() {
    let graphics = graphics(HYBRID);
    let feedback = |surface: Option<&ExercisedSurface>| {
        Contract::new(&Request {
            graphics: Some(&graphics),
            surface,
            ..vulkan(Profile::Balanced, LimiterOwner::NikaPace)
        })
        .map(|contract| contract.feedback)
    };
    // The report lists present_wait2, which is only a claim.
    assert_eq!(feedback(None), Ok(Feedback::ClockOnly));
    let surface = exercised(0x10de, 0x27e0);
    assert_eq!(feedback(Some(&surface)), Ok(Feedback::PresentWait));
    let fence = ExercisedSurface {
        wait_method: WaitMethod::PresentFence,
        ..surface
    };
    assert_eq!(feedback(Some(&fence)), Ok(Feedback::ClockOnly));
    let untried = ExercisedSurface {
        completed_waits: 0,
        ..surface
    };
    assert_eq!(feedback(Some(&untried)), Err(Refusal::SurfaceNotExercised));
}

#[test]
fn presenter_reports_are_read_under_the_old_and_new_fence_names() {
    let direct: ExercisedSurface =
        serde_json::from_str(include_str!("fixtures/presenter-present-wait2.json")).unwrap();
    assert_eq!(
        direct,
        ExercisedSurface {
            image_count: 2,
            completed_waits: 59,
            ..exercised(0x10de, 0x27e0)
        }
    );

    // Commit 6A still writes `acquire_fence` for its render fence.
    let old = include_str!("fixtures/presenter-render-fence-old-name.json");
    let new = old.replace("acquire_fence", "render_fence");
    let parse = |text: &str| serde_json::from_str::<ExercisedSurface>(text).unwrap();
    assert_eq!(parse(old), parse(&new));
    let fallback = parse(old);
    assert_eq!(fallback.wait_method, WaitMethod::RenderFence);
    assert_eq!(serde_json::to_string(&fallback).unwrap(), new.trim_end());
    let contract = Contract::new(&Request {
        surface: Some(&fallback),
        ..vulkan(Profile::Balanced, LimiterOwner::NikaPace)
    })
    .unwrap();
    assert_eq!(contract.feedback, Feedback::ClockOnly);
}

#[test]
fn the_upload_path_follows_the_memory_class_of_the_device_in_use() {
    let hybrid = graphics(HYBRID);
    let partial = graphics(PARTIAL);
    let upload = |graphics, surface| {
        Contract::new(&Request {
            graphics,
            surface,
            ..vulkan(Profile::Balanced, LimiterOwner::NikaPace)
        })
        .unwrap()
        .upload
    };
    let nvidia = exercised(0x10de, 0x27e0);
    let intel = exercised(0x8086, 0xa788);
    assert_eq!(upload(Some(&hybrid), Some(&nvidia)), Upload::DirectMapped);
    assert_eq!(upload(Some(&hybrid), Some(&intel)), Upload::SharedPool);
    // Two GPUs that disagree, or no report at all: staging works everywhere.
    assert_eq!(upload(Some(&hybrid), None), Upload::Staged);
    assert_eq!(upload(None, None), Upload::Staged);
    assert_eq!(upload(Some(&partial), None), Upload::Staged);
}

#[test]
fn a_reclassified_device_is_told_apart_from_a_new_one() {
    let current = graphics(PARTIAL);
    // What 5775ef0 reported for the same card.
    let before = Graphics {
        devices: current
            .devices
            .iter()
            .cloned()
            .map(|device| GraphicsDevice {
                memory_class: Some(MemoryClass::DiscreteRebar),
                ..device
            })
            .collect(),
        ..current.clone()
    };
    let bind = |graphics: &Graphics| GraphicsBinding::new(graphics).unwrap();
    let (now, old) = (bind(&current), bind(&before));
    assert_ne!(now.graphics_hash, old.graphics_hash);
    assert_eq!(now.change_from(&old), GraphicsChange::MemoryClass);
    assert_eq!(now.change_from(&now), GraphicsChange::Unchanged);
    assert_eq!(
        bind(&graphics(HYBRID)).change_from(&now),
        GraphicsChange::Device
    );
    assert!(GraphicsBinding::new(&Graphics::not_run()).is_none());
}

fn report(slice_ns: &[u64], present_ns: &[u64], underruns: Option<u64>) -> SpikeReport {
    let mut recorder = Recorder::new(Cadence::PAL);
    let mut now = 0;
    recorder.record(Sample::Present { at_ns: now });
    for interval in present_ns {
        now += interval;
        recorder.record(Sample::Present { at_ns: now });
    }
    for &busy_ns in slice_ns {
        recorder.record(Sample::Slice { busy_ns });
    }
    if let Some(source_underruns) = underruns {
        recorder.record(Sample::Audio(AudioStats {
            source_underruns,
            ..AudioStats::default()
        }));
    }
    recorder.report()
}

#[test]
fn suppression_never_raises_a_budget_and_acts_only_on_a_known_cause() {
    const STEADY: [u64; 4] = [20_000_000; 4];
    const LATE: [u64; 4] = [20_000_000, 200_000_000, 20_000_000, 20_000_000];
    const FITS: [u64; 4] = [8_000_000; 4];
    const OVERRUNS: [u64; 4] = [8_000_000, 40_000_000, 8_000_000, 8_000_000];
    let pacing = |mode| {
        Contract::new(&vulkan(mode, LimiterOwner::NikaPace))
            .unwrap()
            .pacing
    };
    let performance = pacing(Profile::Performance);

    let clean = report(&FITS, &STEADY, Some(0));
    assert_eq!(
        suppress(performance, &clean),
        (performance, Action::Unchanged)
    );

    // Work missed its budget, so give CPU time back.
    for spiky in [
        report(&OVERRUNS, &LATE, Some(0)),
        report(&FITS, &STEADY, Some(3)),
    ] {
        let (next, action) = suppress(performance, &spiky);
        assert_eq!(action, Action::ReduceSpin);
        assert_eq!((next.spin_us, next.max_sleep_us), (350, Some(2_000)));
    }

    // Work fit but the frame was late, so the wake-up was: sleep in shorter steps.
    let late = report(&FITS, &LATE, Some(0));
    let (mut next, action) = suppress(performance, &late);
    assert_eq!(action, Action::ShortenSleep);
    assert_eq!((next.spin_us, next.max_sleep_us), (700, Some(1_000)));
    (next, _) = suppress(next, &late);
    assert_eq!(next.max_sleep_us, Some(1_000));

    // Without slice or audio data the cause is unknown.
    for unknown in [report(&[], &LATE, Some(0)), report(&FITS, &LATE, None)] {
        assert_eq!(
            suppress(performance, &unknown),
            (performance, Action::Unattributed)
        );
    }

    let battery = pacing(Profile::Battery);
    for spiky in [report(&OVERRUNS, &LATE, Some(1)), late.clone()] {
        assert_eq!(suppress(battery, &spiky), (battery, Action::Unchanged));
    }

    let observed = Contract::new(&vulkan(Profile::Performance, LimiterOwner::Gamescope))
        .unwrap()
        .pacing;
    assert_eq!(suppress(observed, &late), (observed, Action::NotOwner));
}
