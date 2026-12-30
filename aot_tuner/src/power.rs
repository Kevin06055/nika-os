//! Power-mode policy as one baseline plus per-mode deltas, so a new setting adds
//! one field instead of a new composite key for every mode combination.
//!
//! The spin and sleep windows are starting values that have not been measured on
//! target hardware.

use crate::planner::Profile;
use crate::scx::ScxMode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Scheduler {
    #[serde(rename = "scx_lavd")]
    ScxLavd,
    #[serde(rename = "scx_bpfland")]
    ScxBpfland,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub scheduler: Scheduler,
    pub scx_mode: ScxMode,
    /// Busy-wait tail of a frame wait.
    pub spin_us: u32,
    /// Longest single sleep. Splitting long frame-cap waits keeps clocks from
    /// slumping; `None` sleeps through in one piece.
    pub max_sleep_us: Option<u32>,
    /// Never `always`, which can stall a frame on synchronous compaction.
    pub thp: &'static str,
    /// Processes that want hugepages ask with `MADV_HUGEPAGE`.
    pub advise_hugepages: bool,
    pub compaction_proactiveness: u8,
}

pub const BASELINE: Policy = Policy {
    scheduler: Scheduler::ScxBpfland,
    scx_mode: ScxMode::Auto,
    spin_us: 250,
    max_sleep_us: Some(4_000),
    thp: "madvise",
    advise_hugepages: true,
    compaction_proactiveness: 0,
};

/// What a mode changes relative to [`BASELINE`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModeDelta {
    pub scheduler: Option<(Scheduler, ScxMode)>,
    pub spin_us: Option<u32>,
    pub max_sleep_us: Option<Option<u32>>,
}

pub fn delta(profile: Profile) -> ModeDelta {
    match profile {
        Profile::Performance => ModeDelta {
            scheduler: Some((Scheduler::ScxLavd, ScxMode::Gaming)),
            spin_us: Some(700),
            max_sleep_us: Some(Some(2_000)),
        },
        Profile::Balanced => ModeDelta::default(),
        Profile::Battery => ModeDelta {
            scheduler: Some((Scheduler::ScxLavd, ScxMode::PowerSave)),
            spin_us: Some(0),
            max_sleep_us: Some(None),
        },
    }
}

pub fn policy(profile: Profile) -> Policy {
    let delta = delta(profile);
    let (scheduler, scx_mode) = delta
        .scheduler
        .unwrap_or((BASELINE.scheduler, BASELINE.scx_mode));
    Policy {
        scheduler,
        scx_mode,
        spin_us: delta.spin_us.unwrap_or(BASELINE.spin_us),
        max_sleep_us: delta.max_sleep_us.unwrap_or(BASELINE.max_sleep_us),
        ..BASELINE
    }
}

/// The single component allowed to limit the frame rate. Variants are ordered by
/// precedence: a later one displaces an earlier one.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum LimiterOwner {
    #[default]
    None,
    NikaPace,
    Gamescope,
    /// Driver-level low latency or anti-lag.
    DriverLowLatency,
    /// The emulated console's own frame clock. It cannot be switched off from
    /// outside, so it displaces every other limiter.
    GuestRuntime,
}

impl LimiterOwner {
    pub fn resolve(active: impl IntoIterator<Item = Self>) -> Self {
        active.into_iter().max().unwrap_or_default()
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "none" => Some(Self::None),
            "nika-pace" => Some(Self::NikaPace),
            "gamescope" => Some(Self::Gamescope),
            "driver-low-latency" => Some(Self::DriverLowLatency),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Sleep(u32),
    Spin(u32),
    Done,
}

/// Frame-wait settings for `nika_pace`. It waits only while it owns the limiter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Pacing {
    pub limiter_owner: LimiterOwner,
    pub spin_us: u32,
    pub max_sleep_us: Option<u32>,
}

pub fn pacing(profile: Profile, limiter_owner: LimiterOwner) -> Pacing {
    let policy = policy(profile);
    let owns = limiter_owner == LimiterOwner::NikaPace;
    Pacing {
        limiter_owner,
        spin_us: if owns { policy.spin_us } else { 0 },
        max_sleep_us: policy.max_sleep_us.filter(|_| owns),
    }
}

impl Pacing {
    /// The next step toward a deadline `remaining_us` away. Call again with the
    /// new remaining time until it returns [`Wait::Done`].
    pub fn next_wait(&self, remaining_us: u32) -> Wait {
        if self.limiter_owner != LimiterOwner::NikaPace || remaining_us == 0 {
            return Wait::Done;
        }
        if remaining_us <= self.spin_us {
            return Wait::Spin(remaining_us);
        }
        let sleep = remaining_us - self.spin_us;
        Wait::Sleep(self.max_sleep_us.map_or(sleep, |max| sleep.min(max)))
    }
}

/// Mesa's Fossilize loader holds the writable database and eight read-only ones.
const MAX_READ_ONLY_DATABASES: usize = 8;
const SINGLE_FILE: &str = "MESA_DISK_CACHE_SINGLE_FILE";
const MAX_SIZE: &str = "MESA_SHADER_CACHE_MAX_SIZE";
const OVERLAY: &str = "MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ";
const READ_ONLY: &str = "MESA_DISK_CACHE_READ_ONLY_FOZ_DBS";

/// The Mesa shader-cache layouts that work. Single-file mode never evicts, so it
/// cannot be capped, and the read-only overlay is ignored while it is set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MesaCache {
    Inherit,
    Capped {
        max_size_gib: u32,
    },
    SingleFile {
        read_only: Vec<String>,
    },
    /// A writable multi-file cache over prebuilt read-only databases.
    Overlay {
        read_only: Vec<String>,
        max_size_gib: Option<u32>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MesaEnv {
    pub set: BTreeMap<&'static str, String>,
    /// Variables that must be removed from the inherited environment.
    pub unset: Vec<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MesaError {
    ZeroSize,
    NoDatabases,
    TooManyDatabases,
    InvalidName,
}

impl MesaCache {
    pub fn env(&self) -> Result<MesaEnv, MesaError> {
        let mut env = MesaEnv::default();
        match self {
            Self::Inherit => {}
            Self::Capped { max_size_gib } => {
                env.set.insert(MAX_SIZE, size(*max_size_gib)?);
                env.unset.push(SINGLE_FILE);
            }
            Self::SingleFile { read_only } => {
                env.set.insert(SINGLE_FILE, "1".into());
                if !read_only.is_empty() {
                    env.set.insert(READ_ONLY, databases(read_only)?);
                }
                env.unset.extend([MAX_SIZE, OVERLAY]);
            }
            Self::Overlay {
                read_only,
                max_size_gib,
            } => {
                env.set.insert(OVERLAY, "1".into());
                env.set.insert(READ_ONLY, databases(read_only)?);
                if let Some(gib) = max_size_gib {
                    env.set.insert(MAX_SIZE, size(*gib)?);
                }
                env.unset.push(SINGLE_FILE);
            }
        }
        Ok(env)
    }
}

fn size(gib: u32) -> Result<String, MesaError> {
    if gib == 0 {
        // Mesa reads zero as its 1 GiB default.
        return Err(MesaError::ZeroSize);
    }
    Ok(format!("{gib}G"))
}

fn databases(names: &[String]) -> Result<String, MesaError> {
    if names.is_empty() {
        return Err(MesaError::NoDatabases);
    }
    if names.len() > MAX_READ_ONLY_DATABASES {
        return Err(MesaError::TooManyDatabases);
    }
    let invalid = |name: &String| name.is_empty() || name.contains([',', '/', '\\']);
    if names.iter().any(invalid) {
        return Err(MesaError::InvalidName);
    }
    Ok(names.join(","))
}
