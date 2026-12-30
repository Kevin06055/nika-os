//! The `nika_pace` contract: whether it may wait for frames on a given path,
//! how long, and what evidence that rests on.
//!
//! `nika_pace` runs inside the application's display session and probes its own
//! surface. What `discover` prints under `presentation` is advice about which
//! calls to try, and nothing here accepts it as proof.

use crate::fingerprint::Hash;
use crate::hw::{DeviceType, Graphics, MemoryClass, ProbeStatus};
use crate::kernel::Target;
use crate::planner::Profile;
use crate::power::{self, LimiterOwner, Pacing};
use crate::runtime::{Cause, Contention};
use crate::telemetry::{Spike, SpikeReport};
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;

const MIN_SLEEP_US: u32 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentPath {
    /// The PS1 player: X11 or GDI blits, paced by its own guest and presenter
    /// clocks. A Vulkan layer sees none of it.
    Ps1Host,
    /// A host that presents through `src/host/vulkan/presenter.cpp`.
    VulkanHost,
}

impl PresentPath {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "ps1-host" => Some(Self::Ps1Host),
            "vulkan-host" => Some(Self::VulkanHost),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Record telemetry and never wait.
    Observe,
    Pace,
}

/// What another owner of CPU power costs the wait budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Guard {
    #[default]
    Clear,
    /// A power daemon decides the clocks: use at most the balanced budget.
    Downgrade,
    /// Clocks changed behind the tuner: do not spin until a reviewed apply.
    Yield,
}

impl Guard {
    /// Only controls that set CPU clocks matter to a CPU wait.
    pub fn from_contention(contested: &[Contention]) -> Self {
        contested
            .iter()
            .filter(|entry| {
                matches!(
                    entry.target,
                    Target::CpuPolicy { .. } | Target::Boost | Target::IntelNoTurbo
                )
            })
            .map(|entry| match entry.cause {
                Cause::Daemon(_) => Self::Downgrade,
                Cause::Drift => Self::Yield,
            })
            .max()
            .unwrap_or_default()
    }

    /// A guard passed on by a launcher. Absent means no contention was reported.
    /// An unreadable one still reports it, so it gets the strictest answer, which
    /// only ever stops spinning.
    pub fn reported(name: Option<&str>) -> Self {
        match name.map(|name| name.trim().to_ascii_lowercase()).as_deref() {
            None | Some("clear") => Self::Clear,
            Some("downgrade") => Self::Downgrade,
            Some(_) => Self::Yield,
        }
    }

    /// Reads the guard from a switch report: one JSON document, or the last line
    /// `serve` printed. `None` when that is not a report, so nothing is known.
    pub fn from_switch_report(text: &str) -> Option<Self> {
        let report: serde_json::Value = serde_json::from_str(text)
            .or_else(|_| serde_json::from_str(text.trim_end().lines().last().unwrap_or_default()))
            .ok()?;
        report.get("state")?;
        Some(match report.get("pacing_guard") {
            None => Self::Clear,
            Some(name) => Self::reported(Some(name.as_str().unwrap_or_default())),
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Downgrade => "downgrade",
            Self::Yield => "yield",
        }
    }

    pub fn is_clear(&self) -> bool {
        *self == Self::Clear
    }

    pub(crate) fn pacing(self, mode: Profile, owner: LimiterOwner) -> Pacing {
        let mode = match (self, mode) {
            (Self::Downgrade, Profile::Performance) => Profile::Balanced,
            _ => mode,
        };
        let mut pacing = power::pacing(mode, owner);
        if self == Self::Yield {
            pacing.spin_us = 0;
        }
        pacing
    }
}

/// How the presenter learned that a frame was done, in the order
/// `presenter.cpp` tries them. Only the first two report the display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitMethod {
    PresentWait2,
    PresentWait,
    PresentFence,
    /// The GPU finished drawing, which says nothing about presentation.
    /// Presenters up to Commit 6A write this as `acquire_fence`.
    #[serde(alias = "acquire_fence")]
    RenderFence,
}

/// Handed over by a presenter that has already shown frames on this surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExercisedSurface {
    pub vendor_id: u16,
    pub device_id: u16,
    pub image_count: u32,
    pub wait_method: WaitMethod,
    /// Waits that returned success. Zero proves nothing.
    pub completed_waits: u32,
}

impl ExercisedSurface {
    /// The newest `event=surface_report` line of a runner log, or a bare record.
    /// A damaged newest line is `None`: an older one no longer describes the
    /// surface.
    pub fn from_log(log: &str) -> Option<Self> {
        let record = log
            .lines()
            .rev()
            .find_map(|line| line.trim().strip_prefix("event=surface_report json="))
            .unwrap_or(log);
        serde_json::from_str(record).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Feedback {
    /// Not pacing.
    None,
    /// Wait on the clock alone.
    ClockOnly,
    PresentWait,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Upload {
    /// Frames never reach a GPU resource this contract knows about.
    NotApplicable,
    SharedPool,
    DirectMapped,
    /// Works on every device, so it also covers an unknown one.
    Staged,
}

/// Keys what `nika_pace` learns about a machine's graphics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct GraphicsBinding {
    #[serde(serialize_with = "hex")]
    pub graphics_hash: Hash,
    /// The same report without memory classes.
    #[serde(serialize_with = "hex")]
    pub device_hash: Hash,
}

/// The form `discover` prints, so the two can be compared.
fn hex<S: Serializer>(hash: &Hash, output: S) -> Result<S::Ok, S::Error> {
    output.collect_str(hash)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsChange {
    Unchanged,
    /// Same devices and drivers, sorted into another memory class. Choose the
    /// upload path again and restart timing baselines; pipeline caches hold.
    MemoryClass,
    /// Discard everything keyed to the old binding.
    Device,
}

impl GraphicsBinding {
    /// `None` unless a report was read, so a failed probe never becomes a key.
    pub fn new(graphics: &Graphics) -> Option<Self> {
        if graphics.status != ProbeStatus::Probed {
            return None;
        }
        let mut devices = graphics.devices.clone();
        for device in &mut devices {
            device.memory_class = None;
        }
        devices.dedup();
        Some(Self {
            graphics_hash: graphics.hash().ok()?,
            device_hash: Hash::of(&("graphics_devices", 1u16, devices)).ok()?,
        })
    }

    pub fn change_from(&self, previous: &Self) -> GraphicsChange {
        if self.graphics_hash == previous.graphics_hash {
            GraphicsChange::Unchanged
        } else if self.device_hash == previous.device_hash {
            GraphicsChange::MemoryClass
        } else {
            GraphicsChange::Device
        }
    }
}

pub struct Request<'a> {
    pub path: PresentPath,
    pub mode: Profile,
    /// The limiter the launcher configured, not one it merely found installed.
    pub limiter: LimiterOwner,
    pub guard: Guard,
    pub graphics: Option<&'a Graphics>,
    pub surface: Option<&'a ExercisedSurface>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `owner` cannot be switched off from here, so nothing may join it.
    StackedLimiter {
        owner: LimiterOwner,
        requested: LimiterOwner,
    },
    NoVulkanSurface,
    SurfaceNotExercised,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StackedLimiter { .. } => {
                f.write_str("The PS1 player already limits its own frame rate; use --limiter none.")
            }
            Self::NoVulkanSurface => f.write_str("The PS1 player has no Vulkan surface."),
            Self::SurfaceNotExercised => {
                f.write_str("The surface has not completed a present wait.")
            }
        }
    }
}

impl std::error::Error for Refusal {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Contract {
    pub schema: u16,
    pub path: PresentPath,
    pub role: Role,
    pub mode: Profile,
    pub guard: Guard,
    pub pacing: Pacing,
    pub feedback: Feedback,
    pub upload: Upload,
    pub memory_class: Option<MemoryClass>,
    pub graphics: Option<GraphicsBinding>,
}

impl Contract {
    pub fn new(request: &Request<'_>) -> Result<Self, Refusal> {
        let owner = match request.path {
            PresentPath::VulkanHost => request.limiter,
            PresentPath::Ps1Host if request.limiter != LimiterOwner::None => {
                return Err(Refusal::StackedLimiter {
                    owner: LimiterOwner::GuestRuntime,
                    requested: request.limiter,
                })
            }
            PresentPath::Ps1Host if request.surface.is_some() => {
                return Err(Refusal::NoVulkanSurface)
            }
            PresentPath::Ps1Host => LimiterOwner::GuestRuntime,
        };
        if request
            .surface
            .is_some_and(|surface| surface.completed_waits == 0)
        {
            return Err(Refusal::SurfaceNotExercised);
        }
        let role = if owner == LimiterOwner::NikaPace {
            Role::Pace
        } else {
            Role::Observe
        };
        let feedback = match (role, request.surface.map(|surface| surface.wait_method)) {
            (Role::Observe, _) => Feedback::None,
            (Role::Pace, Some(WaitMethod::PresentWait2 | WaitMethod::PresentWait)) => {
                Feedback::PresentWait
            }
            (Role::Pace, _) => Feedback::ClockOnly,
        };
        let vulkan = request.path == PresentPath::VulkanHost;
        let graphics = request.graphics.filter(|_| vulkan);
        let memory_class = graphics.and_then(|graphics| memory_class(graphics, request.surface));
        Ok(Self {
            schema: 1,
            path: request.path,
            role,
            mode: request.mode,
            guard: request.guard,
            pacing: request.guard.pacing(request.mode, owner),
            feedback,
            upload: match memory_class {
                _ if !vulkan => Upload::NotApplicable,
                Some(MemoryClass::UmaShared) => Upload::SharedPool,
                Some(MemoryClass::DiscreteRebar) => Upload::DirectMapped,
                Some(MemoryClass::DiscreteSplit) | None => Upload::Staged,
            },
            memory_class,
            graphics: graphics.and_then(GraphicsBinding::new),
        })
    }
}

/// The class of the device in use. Before a surface names it, every real GPU
/// must agree.
fn memory_class(graphics: &Graphics, surface: Option<&ExercisedSurface>) -> Option<MemoryClass> {
    let mut classes = graphics
        .devices
        .iter()
        .filter(|device| match surface {
            Some(surface) => {
                (device.vendor_id, device.device_id) == (surface.vendor_id, surface.device_id)
            }
            None => device.device_type != DeviceType::Cpu,
        })
        .map(|device| device.memory_class);
    let first = classes.next()??;
    classes.all(|class| class == Some(first)).then_some(first)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Unchanged,
    /// Something else limits the frame rate.
    NotOwner,
    ReduceSpin,
    ShortenSleep,
    /// Frames were late but slice or audio data is missing, so no cause is known.
    Unattributed,
}

/// One bounded step against a measured spike. It only ever lowers the budget, so
/// a mode's spin limit holds however often it runs.
pub fn suppress(pacing: Pacing, report: &SpikeReport) -> (Pacing, Action) {
    if pacing.limiter_owner != LimiterOwner::NikaPace {
        return (pacing, Action::NotOwner);
    }
    let causes = [Spike::SliceOverrun, Spike::AudioUnderrun].map(|spike| report.verdict(spike));
    let late = [Spike::FrameOutlier, Spike::FrameDelta]
        .iter()
        .any(|spike| report.verdict(*spike) == Some(true));
    let mut next = pacing;
    if causes.contains(&Some(true)) {
        // The work itself missed: hand CPU time back to it.
        if pacing.spin_us == 0 {
            return (pacing, Action::Unchanged);
        }
        next.spin_us /= 2;
        return (next, Action::ReduceSpin);
    }
    if !late {
        return (pacing, Action::Unchanged);
    }
    if causes.contains(&None) {
        return (pacing, Action::Unattributed);
    }
    // The work fit, so the wake-up was late. Battery has no bound to tighten.
    match pacing.max_sleep_us {
        Some(bound) if bound > MIN_SLEEP_US => {
            next.max_sleep_us = Some((bound / 2).max(MIN_SLEEP_US));
            (next, Action::ShortenSleep)
        }
        _ => (pacing, Action::Unchanged),
    }
}
