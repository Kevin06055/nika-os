//! Frame, slice and audio measurements, and the spikes they show.
//!
//! The boundary follows the threads the PS1 player really has: the guest runs
//! slices, the presenter puts frames on screen, the audio worker feeds the
//! device. None of that passes through Vulkan, so no sample here claims to. A
//! Vulkan presenter can send the same `Present` samples later.

use crate::pace::Guard;
use crate::planner::Profile;
use crate::power::LimiterOwner;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const WINDOW: usize = 32_768;
const SECOND_NS: u64 = 1_000_000_000;

/// Frames per second as an exact ratio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Cadence {
    numerator: u32,
    denominator: u32,
}

impl Cadence {
    pub const NTSC: Self = Self {
        numerator: 60_000,
        denominator: 1_001,
    };
    pub const PAL: Self = Self {
        numerator: 50,
        denominator: 1,
    };

    pub fn new(numerator: u32, denominator: u32) -> Option<Self> {
        (numerator != 0 && denominator != 0).then_some(Self {
            numerator,
            denominator,
        })
    }

    /// Rounded down. Use it to judge a frame, not to accumulate deadlines.
    pub fn period_ns(self) -> u64 {
        SECOND_NS * u64::from(self.denominator) / u64::from(self.numerator)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRole {
    Guest,
    Presenter,
    Audio,
}

/// Cumulative counters, as the player keeps them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioStats {
    /// The guest did not deliver samples in time.
    pub source_underruns: u64,
    /// The device ran dry.
    pub device_underruns: u64,
    pub device_errors: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Sample {
    /// A new frame was handed to the display, on a monotonic clock.
    Present {
        at_ns: u64,
    },
    /// One emulated frame of guest work, without the wait that follows it.
    Slice {
        busy_ns: u64,
    },
    Audio(AudioStats),
    /// Pause, resume or seek: the next interval is not a frame time.
    Discontinuity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Spike {
    /// Frame times swing by more than a frame (root mean square of the change).
    FrameDelta,
    /// The 99th percentile exceeds 1.5 frames, or one frame exceeds 6.
    FrameOutlier,
    /// At least 1% of guest slices took longer than a frame.
    SliceOverrun,
    /// Any source or device underrun.
    AudioUnderrun,
}

const SPIKES: [Spike; 4] = [
    Spike::FrameDelta,
    Spike::FrameOutlier,
    Spike::SliceOverrun,
    Spike::AudioUnderrun,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Live,
    /// End-of-run summary printed by the PS1 player.
    Ps1PlayerLog,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FrameStats {
    pub intervals: u64,
    pub p50_ns: Option<u64>,
    pub p99_ns: u64,
    pub max_ns: u64,
    pub mean_delta_ns: Option<u64>,
    pub rms_delta_ns: Option<u64>,
    pub max_delta_ns: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SliceStats {
    pub count: u64,
    /// Slices whose own work exceeded a frame. Time blocked on a full audio
    /// queue is not work.
    pub overruns: u64,
    pub worst_ns: u64,
    pub p99_ns: Option<u64>,
    /// Total time blocked on the audio queue, when the source reports it.
    pub audio_wait_ns: Option<u64>,
}

/// The wait budget the PS1 player ran with, and the spinning it did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PacingStats {
    pub limiter_owner: LimiterOwner,
    /// `None` is the player's standalone budget.
    pub power_mode: Option<Profile>,
    pub guard: Guard,
    pub spin_budget_us: u32,
    pub max_sleep_us: Option<u32>,
    pub guest_spin_ns: u64,
    pub present_spin_ns: u64,
    pub guest_spin_per_frame_ns: Option<u64>,
    pub present_spin_per_frame_ns: Option<u64>,
    /// Either thread spun longer per frame, on average, than the budget allows.
    pub overspent: Option<bool>,
    /// Whether the budget is the one this tuner sets for that mode and guard.
    /// False means the two copies of the table have drifted apart.
    pub matches_policy: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SpikeReport {
    pub schema: u16,
    pub source: Source,
    /// False for an uncapped run. Its frame times are not judged, nor are its
    /// slices, which need not hold a frame of console time.
    pub paced: bool,
    pub frame_budget_ns: Option<u64>,
    /// Threads that supplied measurements.
    pub roles: BTreeSet<ThreadRole>,
    pub frames: Option<FrameStats>,
    pub missed_presents: Option<u64>,
    pub repeated_frames: Option<u64>,
    pub slices: Option<SliceStats>,
    pub pacing: Option<PacingStats>,
    pub guest_realtime_permille: Option<u64>,
    pub audio: Option<AudioStats>,
    pub spikes: BTreeSet<Spike>,
    /// Spikes that could not be judged either way.
    pub unmeasured: BTreeSet<Spike>,
}

impl SpikeReport {
    fn new(source: Source, paced: bool, frame_budget_ns: Option<u64>) -> Self {
        Self {
            schema: 1,
            source,
            paced,
            frame_budget_ns,
            roles: BTreeSet::new(),
            frames: None,
            missed_presents: None,
            repeated_frames: None,
            slices: None,
            pacing: None,
            guest_realtime_permille: None,
            audio: None,
            spikes: BTreeSet::new(),
            unmeasured: BTreeSet::new(),
        }
    }

    /// `None` when the spike could not be judged.
    pub fn verdict(&self, spike: Spike) -> Option<bool> {
        (!self.unmeasured.contains(&spike)).then(|| self.spikes.contains(&spike))
    }

    /// The frame thresholds match `check_ps1_verification` in the player.
    fn judge(&self, spike: Spike) -> Option<bool> {
        let paced = self
            .frames
            .as_ref()
            .zip(self.frame_budget_ns)
            .filter(|_| self.paced);
        match spike {
            Spike::FrameDelta => {
                let (frames, budget) = paced?;
                Some(frames.rms_delta_ns? > budget)
            }
            Spike::FrameOutlier => {
                let (frames, budget) = paced?;
                Some(
                    frames.p99_ns > budget.saturating_mul(3) / 2
                        || frames.max_ns > budget.saturating_mul(6),
                )
            }
            Spike::SliceOverrun => {
                let slices = self.slices.as_ref().filter(|_| self.paced)?;
                Some(slices.overruns > 0 && slices.overruns.saturating_mul(100) >= slices.count)
            }
            Spike::AudioUnderrun => {
                let audio = self.audio?;
                Some(audio.source_underruns > 0 || audio.device_underruns > 0)
            }
        }
    }

    fn finish(mut self) -> Self {
        for (role, seen) in [
            (ThreadRole::Guest, self.slices.is_some()),
            (ThreadRole::Presenter, self.frames.is_some()),
            (ThreadRole::Audio, self.audio.is_some()),
        ] {
            if seen {
                self.roles.insert(role);
            }
        }
        for spike in SPIKES {
            match self.judge(spike) {
                Some(true) => self.spikes.insert(spike),
                Some(false) => false,
                None => self.unmeasured.insert(spike),
            };
        }
        self
    }
}

/// Collects samples from the player's threads. Percentiles cover the newest
/// frames; the slice counters cover the whole run.
pub struct Recorder {
    cadence: Cadence,
    last_present: Option<u64>,
    /// Interval, and its change from the one before unless a pause fell between.
    intervals: VecDeque<(u64, Option<u64>)>,
    slices: Option<SliceStats>,
    audio: Option<AudioStats>,
    previous_interval: Option<u64>,
}

impl Recorder {
    pub fn new(cadence: Cadence) -> Self {
        Self {
            cadence,
            last_present: None,
            intervals: VecDeque::new(),
            slices: None,
            audio: None,
            previous_interval: None,
        }
    }

    pub fn record(&mut self, sample: Sample) {
        match sample {
            Sample::Present { at_ns } => {
                let Some(last) = self.last_present else {
                    self.last_present = Some(at_ns);
                    return;
                };
                // A clock that did not advance measures nothing.
                if at_ns <= last {
                    return;
                }
                self.last_present = Some(at_ns);
                let interval = at_ns - last;
                if self.intervals.len() == WINDOW {
                    self.intervals.pop_front();
                }
                self.intervals.push_back((
                    interval,
                    self.previous_interval
                        .map(|previous| previous.abs_diff(interval)),
                ));
                self.previous_interval = Some(interval);
            }
            Sample::Slice { busy_ns } => {
                let slices = self.slices.get_or_insert(SliceStats {
                    count: 0,
                    overruns: 0,
                    worst_ns: 0,
                    p99_ns: None,
                    audio_wait_ns: None,
                });
                slices.count += 1;
                slices.overruns += u64::from(busy_ns > self.cadence.period_ns());
                slices.worst_ns = slices.worst_ns.max(busy_ns);
            }
            Sample::Audio(stats) => self.audio = Some(stats),
            Sample::Discontinuity => {
                self.last_present = None;
                self.previous_interval = None;
            }
        }
    }

    pub fn report(&self) -> SpikeReport {
        let mut report = SpikeReport::new(Source::Live, true, Some(self.cadence.period_ns()));
        report.frames = self.frames();
        report.slices = self.slices.clone();
        report.audio = self.audio;
        report.finish()
    }

    fn frames(&self) -> Option<FrameStats> {
        let mut sorted: Vec<_> = self
            .intervals
            .iter()
            .map(|(interval, _)| *interval)
            .collect();
        sorted.sort_unstable();
        let length = sorted.len();
        let max_ns = *sorted.last()?;
        let deltas: Vec<_> = self
            .intervals
            .iter()
            .filter_map(|(_, delta)| *delta)
            .collect();
        let count = deltas.len() as f64;
        let mean = |values: f64| (!deltas.is_empty()).then(|| values / count);
        Some(FrameStats {
            intervals: length as u64,
            p50_ns: Some(sorted[(length - 1) / 2]),
            p99_ns: sorted[length - 1 - length / 100],
            max_ns,
            mean_delta_ns: mean(deltas.iter().map(|delta| *delta as f64).sum())
                .map(|value| value.round() as u64),
            rms_delta_ns: mean(deltas.iter().map(|delta| (*delta as f64).powi(2)).sum())
                .map(|value| value.sqrt().round() as u64),
            max_delta_ns: deltas.iter().copied().max(),
        })
    }
}

/// The `key=value` words of the last line that starts with `tag`. PowerShell may
/// put a byte-order mark before the first line.
pub(crate) fn tagged<'a>(log: &'a str, tag: &str) -> BTreeMap<&'a str, &'a str> {
    log.lines()
        .rev()
        .find_map(|line| line.trim_start_matches('\u{feff}').trim().strip_prefix(tag))
        .map(|line| {
            line.split_whitespace()
                .filter_map(|word| word.split_once('='))
                .collect()
        })
        .unwrap_or_default()
}

/// Reads the summary the PS1 player prints when it exits. `--verify-telemetry`
/// adds the line with the frame budget and the variance. Players older than the
/// slice and pacing lines leave those unmeasured. `None` means no telemetry line.
pub fn ps1_player_log(log: &str) -> Option<SpikeReport> {
    let fields = |tag: &str| tagged(log, tag);
    let verify = fields("[NIKA-PS1-VERIFY]");
    let present = fields("[NIKA-PS1-PRESENT]");
    let sound = fields("[NIKA-PS1-AUDIO]");
    let slice = fields("[NIKA-PS1-SLICE]");
    let waits = fields("[NIKA-PS1-PACING]");
    if [&verify, &present, &sound, &slice, &waits]
        .iter()
        .all(|line| line.is_empty())
    {
        return None;
    }
    // `unavailable` and non-finite values both read as missing.
    let scaled = |fields: &BTreeMap<&str, &str>, key: &str, scale: f64| {
        let value = fields.get(key)?.parse::<f64>().ok()? * scale;
        (value.is_finite() && (0.0..1e18).contains(&value)).then(|| value.round() as u64)
    };
    let count = |fields: &BTreeMap<&str, &str>, key: &str| fields.get(key)?.parse::<u64>().ok();
    const MS: f64 = 1e6;

    let banner = log
        .lines()
        .filter(|line| line.contains("[NIKA-PS1-PLAYER]"))
        .find_map(|line| line.split_once(" pace="))
        .and_then(|(_, pace)| match pace.split_whitespace().next()? {
            "59.94Hz" => Some(Cadence::NTSC),
            "50Hz" => Some(Cadence::PAL),
            _ => None,
        });
    let budget = scaled(&verify, "regional_budget_ms", MS)
        .or_else(|| banner.map(Cadence::period_ns))
        .or_else(|| scaled(&slice, "budget_ms", MS));
    let paced = verify
        .get("mode")
        .map_or(!present.is_empty(), |mode| *mode != "unpaced");

    let mut report = SpikeReport::new(Source::Ps1PlayerLog, paced, budget);
    report.frames = count(&verify, "intervals")
        .or_else(|| count(&present, "intervals"))
        .filter(|intervals| *intervals > 0)
        .and_then(|intervals| {
            Some(FrameStats {
                intervals,
                p50_ns: scaled(&verify, "p50_ms", MS),
                p99_ns: scaled(&verify, "p99_ms", MS).or_else(|| scaled(&present, "p99_ms", MS))?,
                max_ns: scaled(&verify, "max_ms", MS).or_else(|| scaled(&present, "max_ms", MS))?,
                mean_delta_ns: scaled(&verify, "jitter_avg_ns", 1.0)
                    .or_else(|| scaled(&present, "jitter_avg_ms", MS)),
                rms_delta_ns: verify
                    .get("delta_variance_ns2")
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|value| value.is_finite() && *value >= 0.0)
                    .map(|value| value.sqrt().round() as u64),
                max_delta_ns: scaled(&verify, "jitter_max_ns", 1.0)
                    .or_else(|| scaled(&present, "jitter_max_ms", MS)),
            })
        });
    report.slices = (slice.get("unit") == Some(&"guest_frame"))
        .then(|| {
            let total = count(&slice, "count").filter(|count| *count > 0)?;
            Some(SliceStats {
                count: total,
                overruns: count(&slice, "overruns").filter(|overruns| *overruns <= total)?,
                worst_ns: scaled(&slice, "max_ms", MS)?,
                p99_ns: scaled(&slice, "p99_ms", MS),
                audio_wait_ns: scaled(&slice, "audio_wait_ms", MS),
            })
        })
        .flatten();
    report.pacing = pacing_stats(
        &waits,
        report.slices.as_ref().map(|slices| slices.count),
        // The first present opens an interval instead of closing one.
        report.frames.as_ref().map(|frames| frames.intervals + 1),
        |key| scaled(&waits, key, MS),
    );
    report.missed_presents = count(&present, "missed");
    report.repeated_frames = count(&present, "repeated");
    report.guest_realtime_permille = scaled(&present, "guest_realtime_ratio", 1e3);
    let audio = |fields: &BTreeMap<&str, &str>, source: &str| {
        Some(AudioStats {
            source_underruns: count(fields, source)?,
            device_underruns: count(fields, "device_underruns")?,
            device_errors: count(fields, "device_errors")?,
        })
    };
    // A disabled backend prints zeros that measure nothing.
    report.audio = audio(&verify, "source_underruns").or_else(|| {
        sound
            .get("backend")
            .filter(|backend| **backend != "disabled")
            .and_then(|_| audio(&sound, "underruns"))
    });
    Some(report.finish())
}

/// A line with an unknown name or a missing number is no evidence, so it is
/// dropped whole.
fn pacing_stats(
    line: &BTreeMap<&str, &str>,
    guest_frames: Option<u64>,
    present_frames: Option<u64>,
    spun: impl Fn(&str) -> Option<u64>,
) -> Option<PacingStats> {
    fn named<T: DeserializeOwned>(name: &str) -> Option<T> {
        serde_json::from_value(name.into()).ok()
    }
    let power_mode = match *line.get("power_mode")? {
        "default" => None,
        name => Some(named(name)?),
    };
    let guard: Guard = named(line.get("guard")?)?;
    let spin_budget_us = line.get("spin_us")?.parse().ok()?;
    let max_sleep_us = match *line.get("max_sleep_us")? {
        "none" => None,
        bound => Some(bound.parse().ok()?),
    };
    let (guest_spin_ns, present_spin_ns) = (spun("guest_spin_ms")?, spun("present_spin_ms")?);
    let per_frame = |total: u64, frames: Option<u64>| frames.map(|frames| total / frames);
    let guest_spin_per_frame_ns = per_frame(guest_spin_ns, guest_frames);
    let present_spin_per_frame_ns = per_frame(present_spin_ns, present_frames);
    let limit = u64::from(spin_budget_us) * 1_000;
    let overspent = [
        (guest_spin_ns, guest_spin_per_frame_ns),
        (present_spin_ns, present_spin_per_frame_ns),
    ]
    .into_iter()
    .map(|(total, average)| {
        // With no budget, any spinning is too much.
        if limit == 0 {
            Some(total > 0)
        } else {
            average.map(|average| average > limit)
        }
    })
    .reduce(|left, right| match (left, right) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    })
    .flatten();
    Some(PacingStats {
        limiter_owner: named(line.get("limiter_owner")?)?,
        power_mode,
        guard,
        spin_budget_us,
        max_sleep_us,
        guest_spin_ns,
        present_spin_ns,
        guest_spin_per_frame_ns,
        present_spin_per_frame_ns,
        overspent,
        matches_policy: power_mode.map(|mode| {
            // The player waits as the limiter owner does.
            let policy = guard.pacing(mode, LimiterOwner::NikaPace);
            (policy.spin_us, policy.max_sleep_us) == (spin_budget_us, max_sleep_us)
        }),
    })
}
