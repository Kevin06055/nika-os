use crate::boot::Boot;
use crate::fastplan::PreparedSwitch;
use crate::fingerprint::{FingerprintHashes, Hash};
use crate::kernel::{Backend, FsBackend, Skip, Target, Value};
use crate::pace::Guard;
use crate::planner::Profile;
use crate::profile::{Artifact, CompileSkip, Step};
use crate::transaction::{CrashPoint, Fault, State};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Instant, UNIX_EPOCH};

const MAX_JOURNAL_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub enum Error {
    InvalidPlan,
    ConsentMismatch,
    CalibrationRequired,
    FixtureCalibrationOnLive,
    FingerprintMismatch,
    InvalidJournal,
    JournalFull,
    Busy,
    PrivilegeRequired,
    PostcheckFailed(Target),
    RecoveryRequired(Target),
    Interrupted(CrashPoint),
    Io(io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub target: Target,
    pub reason: Skip,
}

/// Why a control was left to someone else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// A power daemon is running. Ownership is kept and writes resume when it exits.
    Daemon(String),
    /// The value changed behind the tuner. Ownership is released until a
    /// reviewed apply takes the control again.
    Drift,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contention {
    pub target: Target,
    pub cause: Cause,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<Value>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub state: State,
    pub changed: Vec<Target>,
    pub skipped: Vec<Diagnostic>,
    pub compilation_skips: Vec<CompileSkip>,
    pub partial: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contested: Vec<Contention>,
    /// What the contention above costs `nika_pace`.
    #[serde(skip_serializing_if = "Guard::is_clear")]
    pub pacing_guard: Guard,
    /// Controls whose ownership was reset to this boot's values.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rebaselined: Vec<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing: Option<SwitchTiming>,
    #[serde(skip)]
    preflight_us: u64,
}

#[derive(Debug, Serialize)]
pub struct SwitchTiming {
    pub transaction_us: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_us: Option<u64>,
    pub target_us: u64,
    pub below_target: bool,
    pub unchanged: usize,
    pub wal_write_us: u64,
    pub wal_records: u64,
    pub preflight_us: u64,
}

impl SwitchTiming {
    pub fn record_cli_time(&mut self, started: Instant) {
        let elapsed = micros(started);
        self.cli_us = Some(elapsed);
        self.below_target = elapsed < self.target_us;
    }
}

fn micros(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

impl Report {
    fn new(state: State) -> Self {
        Self {
            state,
            changed: Vec::new(),
            skipped: Vec::new(),
            compilation_skips: Vec::new(),
            partial: false,
            contested: Vec::new(),
            pacing_guard: Guard::Clear,
            rebaselined: Vec::new(),
            timing: None,
            preflight_us: 0,
        }
    }

    fn skip(&mut self, target: Target, reason: Skip) {
        self.partial |= reason != Skip::AlreadySet;
        self.skipped.push(Diagnostic { target, reason });
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    target: Target,
    before: Value,
    after: Value,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    hardware: Hash,
    plan: Option<Hash>,
    changes: Vec<Change>,
    release: Vec<Target>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    enroll: Vec<Enrolled>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    approve_profile: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<Profile>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrolled {
    target: Target,
    baseline: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Intent(Intent),
    Commit(Vec<Target>),
    Complete(Vec<u32>),
    Rollback,
    Approve { hardware: Hash, plan: Hash },
    RevokeApprovals,
    Contested {
        hardware: Hash,
        entries: Vec<Contention>,
    },
    /// The kernel restarted: earlier values are gone, approvals are not.
    Reboot {
        hardware: Hash,
        owned: Vec<Owned>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Owned {
    target: Target,
    value: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    schema: u16,
    previous: Option<Hash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot: Option<String>,
    event: Event,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    payload: Payload,
    hash: Hash,
}

#[derive(Default)]
struct History {
    // The compiler orders prerequisites before their dependents in target order.
    owned: Vec<Change>,
    pending: Option<Intent>,
    approved: BTreeSet<Hash>,
    contested: BTreeMap<Target, Cause>,
}

impl History {
    fn replay(&mut self, event: &Event, hardware: Option<[Hash; 3]>) -> Result<(), Error> {
        let foreign = |recorded: Hash| hardware.is_some_and(|known| !known.contains(&recorded));
        match event {
            Event::Intent(intent) => {
                if foreign(intent.hardware) {
                    return Err(Error::FingerprintMismatch);
                }
                let mut unique = BTreeSet::new();
                if self.pending.is_some()
                    || intent.changes.len() > 1024
                    || intent.changes.iter().any(|change| {
                        !unique.insert(change.target)
                            || !change.target.valid(&change.before)
                            || !change.target.valid(&change.after)
                            || change.before == change.after
                    })
                    || intent.release.iter().any(|target| !unique.insert(*target))
                    || (intent.plan.is_some() && !intent.release.is_empty())
                    || intent.enroll.len() > 1024
                    || (!intent.approve_profile && !intent.enroll.is_empty())
                    || (intent.approve_profile && intent.plan.is_none())
                    || intent.enroll.iter().any(|entry| {
                        !unique.insert(entry.target)
                            || !entry.target.valid(&entry.baseline)
                            || self.owned.iter().any(|owner| owner.target == entry.target)
                    })
                {
                    return Err(Error::InvalidJournal);
                }
                self.pending = Some(intent.clone());
            }
            Event::Commit(changed) => {
                let intent = self.pending.take().ok_or(Error::InvalidJournal)?;
                let expected: Vec<_> = intent
                    .changes
                    .iter()
                    .filter(|change| changed.contains(&change.target))
                    .map(|change| change.target)
                    .collect();
                if expected != *changed {
                    return Err(Error::InvalidJournal);
                }
                if let Some(plan) = intent.plan {
                    for mut change in intent
                        .changes
                        .into_iter()
                        .filter(|change| changed.contains(&change.target))
                    {
                        if let Some(index) = self
                            .owned
                            .iter()
                            .position(|owner| owner.target == change.target)
                        {
                            change.before = self.owned.remove(index).before;
                        }
                        self.owned.push(change);
                    }
                    for target in changed {
                        self.contested.remove(target);
                    }
                    for entry in intent.enroll {
                        self.contested.remove(&entry.target);
                        self.owned.push(Change {
                            target: entry.target,
                            before: entry.baseline.clone(),
                            after: entry.baseline,
                        });
                    }
                    self.owned.sort_unstable_by_key(|change| change.target);
                    if intent.approve_profile {
                        self.approved.insert(plan);
                    }
                } else {
                    self.owned.retain(|change| {
                        !changed.contains(&change.target)
                            && !intent.release.contains(&change.target)
                    });
                    self.approved.clear();
                    self.contested.clear();
                }
            }
            Event::Complete(bitmap) => {
                let intent = self.pending.as_ref().ok_or(Error::InvalidJournal)?;
                let count = intent.changes.len();
                let trailing = count % 32;
                if intent.profile.is_none()
                    || intent.plan.is_none()
                    || bitmap.len() != count.div_ceil(32)
                    || (trailing != 0 && bitmap.last().is_some_and(|word| *word >> trailing != 0))
                {
                    return Err(Error::InvalidJournal);
                }
                let changed = intent
                    .changes
                    .iter()
                    .enumerate()
                    .filter_map(|(index, change)| {
                        (bitmap[index / 32] & (1 << (index % 32)) != 0).then_some(change.target)
                    })
                    .collect();
                self.replay(&Event::Commit(changed), hardware)?;
            }
            Event::Rollback => {
                self.pending.take().ok_or(Error::InvalidJournal)?;
            }
            Event::Approve {
                hardware: recorded,
                plan,
            } => {
                if foreign(*recorded) {
                    return Err(Error::FingerprintMismatch);
                }
                if self.pending.is_some() {
                    return Err(Error::InvalidJournal);
                }
                self.approved.insert(*plan);
            }
            Event::RevokeApprovals => {
                if self.pending.is_some() {
                    return Err(Error::InvalidJournal);
                }
                self.approved.clear();
                self.contested.clear();
            }
            Event::Contested {
                hardware: recorded,
                entries,
            } => {
                if foreign(*recorded) {
                    return Err(Error::FingerprintMismatch);
                }
                if self.pending.is_some() || entries.len() > 1024 {
                    return Err(Error::InvalidJournal);
                }
                for entry in entries {
                    if entry.cause == Cause::Drift {
                        self.owned.retain(|owner| owner.target != entry.target);
                    }
                    self.contested.insert(entry.target, entry.cause.clone());
                }
            }
            Event::Reboot {
                hardware: recorded,
                owned,
            } => {
                if foreign(*recorded) {
                    return Err(Error::FingerprintMismatch);
                }
                let mut unique = BTreeSet::new();
                if owned.len() > 1024
                    || owned.iter().any(|entry| {
                        !unique.insert(entry.target) || !entry.target.valid(&entry.value)
                    })
                {
                    return Err(Error::InvalidJournal);
                }
                self.pending = None;
                self.contested.clear();
                self.owned = owned
                    .iter()
                    .map(|entry| Change {
                        target: entry.target,
                        before: entry.value.clone(),
                        after: entry.value.clone(),
                    })
                    .collect();
                self.owned.sort_unstable_by_key(|change| change.target);
            }
        }
        Ok(())
    }
}

/// The journal file while this process holds its lock.
struct Locked(File);

impl Drop for Locked {
    fn drop(&mut self) {
        // Closing alone is not enough: a child forked by another thread shares
        // the descriptor until it execs, and would keep the lock that long.
        let _ = self.0.unlock();
    }
}

pub struct Runtime {
    file: Locked,
    history: History,
    head: Option<Hash>,
    hashes: FingerprintHashes,
    boot: Boot,
    /// The newest journal entry belongs to an earlier boot.
    stale: bool,
    failed: bool,
    wal_write_us: u64,
    wal_len: u64,
    wal_records: u64,
}

impl Runtime {
    pub fn for_backend(backend: &FsBackend, hashes: FingerprintHashes) -> Result<Self, Error> {
        if backend.is_live() {
            #[cfg(target_os = "linux")]
            {
                if !rustix::process::geteuid().is_root() {
                    return Err(Error::PrivilegeRequired);
                }
                return Self::open_at(
                    Path::new("/var/lib/aot-tune"),
                    hashes,
                    Boot::read(backend.root()),
                );
            }
            #[cfg(not(target_os = "linux"))]
            return Err(Error::PrivilegeRequired);
        }
        Self::open_at(
            &backend.root().join(".aot-tune"),
            hashes,
            Boot::read(backend.root()),
        )
    }

    /// Opens a journal without boot information.
    pub fn open(directory: &Path, hashes: FingerprintHashes) -> Result<Self, Error> {
        Self::open_at(directory, hashes, Boot::default())
    }

    pub fn open_at(
        directory: &Path,
        hashes: FingerprintHashes,
        boot: Boot,
    ) -> Result<Self, Error> {
        ensure_private_directory(directory)?;
        let path = directory.join("runtime.wal");
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if !metadata.is_file() || !private(&metadata) || !single_link(&metadata) {
                    return Err(Error::InvalidJournal);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Fresh install: no WAL exists yet. The create/open below
                // initializes an empty journal; records are appended on write.
            }
            Err(error) => return Err(error.into()),
        }
        #[cfg(target_os = "linux")]
        let file: File = {
            // Prevent a final-component symlink or a mount swap at the state file.
            use rustix::fs::{Mode, OFlags, ResolveFlags};
            let base = rustix::fs::open(
                directory,
                OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?;
            rustix::fs::openat2(
                &base,
                "runtime.wal",
                OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::RUSR | Mode::WUSR,
                ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
            )
            .map_err(io::Error::from)?
            .into()
        };
        #[cfg(not(target_os = "linux"))]
        let file = {
            let mut open = fs::OpenOptions::new();
            open.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                open.mode(0o600);
            }
            open.open(&path)?
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || !private(&metadata) || !single_link(&metadata) {
            return Err(Error::InvalidJournal);
        }
        file.try_lock().map_err(|_| Error::Busy)?;
        let mut file = Locked(file);
        if metadata.len() == 0 {
            sync_parent(&path)?;
        }
        let mut bytes = Vec::new();
        (&mut file.0)
            .take(MAX_JOURNAL_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_JOURNAL_BYTES {
            return Err(Error::JournalFull);
        }
        let complete = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |index| index + 1);
        let mut records = Vec::new();
        let mut head = None;
        for line in bytes[..complete].split_inclusive(|byte| *byte == b'\n') {
            let record: Record = serde_json::from_slice(line).map_err(|_| Error::InvalidJournal)?;
            if record.payload.schema != 1
                || record.payload.previous != head
                || Hash::of(&record.payload)? != record.hash
            {
                return Err(Error::InvalidJournal);
            }
            head = Some(record.hash);
            records.push(record.payload);
        }
        // Entries without a boot ID are dated by the journal's last write.
        let written = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        let predates = written
            .zip(boot.started)
            .is_some_and(|(written, started)| written.as_secs() < started);
        let earlier = |recorded: &Option<String>| match (recorded, &boot.id) {
            (Some(recorded), Some(current)) => recorded != current,
            (None, Some(_)) => predates,
            _ => false,
        };
        let last_reboot = records
            .iter()
            .rposition(|payload| matches!(payload.event, Event::Reboot { .. }));
        let mut history = History::default();
        for (index, payload) in records.iter().enumerate() {
            let settled = last_reboot.is_some_and(|reboot| index < reboot)
                || earlier(&payload.boot);
            history.replay(&payload.event, (!settled).then(|| hashes.journal_bindings()))?;
        }
        let stale = records.last().is_some_and(|payload| earlier(&payload.boot));
        if complete < bytes.len() {
            file.0.set_len(complete as u64)?;
            file.0.sync_all()?;
        }
        file.0.seek(SeekFrom::End(0))?;
        Ok(Self {
            file,
            history,
            head,
            hashes,
            boot,
            stale,
            failed: false,
            wal_write_us: 0,
            wal_len: complete as u64,
            wal_records: 0,
        })
    }

    fn append(&mut self, event: Event) -> Result<(), Error> {
        if self.failed {
            return Err(Error::InvalidJournal);
        }
        let payload = Payload {
            schema: 1,
            previous: self.head,
            boot: self.boot.id.clone(),
            event,
        };
        let hash = Hash::of(&payload)?;
        let record = Record { payload, hash };
        let mut bytes = serde_json::to_vec(&record)?;
        bytes.push(b'\n');
        let reserve = if matches!(record.payload.event, Event::Intent(_)) {
            bytes.len() as u64 + 4096
        } else {
            0
        };
        if self.wal_len + bytes.len() as u64 + reserve > MAX_JOURNAL_BYTES {
            return Err(Error::JournalFull);
        }
        let started = Instant::now();
        let file = &mut self.file.0;
        if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_data())
        {
            self.failed = true;
            return Err(error.into());
        }
        self.wal_write_us = self.wal_write_us.saturating_add(micros(started));
        self.wal_len += bytes.len() as u64;
        self.wal_records += 1;
        self.history
            .replay(&record.payload.event, Some(self.hashes.journal_bindings()))?;
        self.head = Some(hash);
        Ok(())
    }

    pub fn approved(
        artifact: &Artifact,
        approval: Hash,
        hashes: FingerprintHashes,
    ) -> Result<Hash, Error> {
        let hash = Self::validate_plan(artifact, hashes)?;
        if hash != approval {
            return Err(Error::ConsentMismatch);
        }
        Ok(hash)
    }

    pub fn validate_plan(artifact: &Artifact, hashes: FingerprintHashes) -> Result<Hash, Error> {
        let hash = artifact.validated_hash().ok_or(Error::InvalidPlan)?;
        let h_hw = Hash::parse_hex(&artifact.plan.h_hw);
        let full = Hash::parse_hex(&artifact.plan.fingerprint);
        if !h_hw
            .zip(full)
            .is_some_and(|(h_hw, full)| hashes.accepts_plan(h_hw, full))
        {
            return Err(Error::FingerprintMismatch);
        }
        Ok(hash)
    }

    pub fn apply(
        &mut self,
        backend: &mut impl Backend,
        artifact: &Artifact,
        approval: Hash,
        fault: Fault,
    ) -> Result<Report, Error> {
        let hash = Self::approved(artifact, approval, self.hashes)?;
        Self::check_source(backend, artifact)?;
        let mode = if artifact.calibration().is_some() {
            ApplyMode::Enroll
        } else {
            ApplyMode::Normal
        };
        self.apply_plan(backend, artifact, hash, mode, fault)
    }

    pub fn check_source(backend: &impl Backend, artifact: &Artifact) -> Result<(), Error> {
        if backend.live_controls()
            && artifact
                .calibration()
                .is_some_and(|entry| entry.source == crate::calibration::Source::Fixture)
        {
            return Err(Error::FixtureCalibrationOnLive);
        }
        Ok(())
    }

    pub fn approve_profile(
        &mut self,
        backend: &mut impl Backend,
        artifact: &Artifact,
        approval: Hash,
    ) -> Result<(), Error> {
        let hash = Self::approved(artifact, approval, self.hashes)?;
        Self::check_source(backend, artifact)?;
        if artifact.calibration().is_none() {
            return Err(Error::CalibrationRequired);
        }
        self.recover(backend, Fault::None)?;
        if !self.history.approved.contains(&hash) {
            self.append(Event::Approve {
                hardware: self.hashes.platform,
                plan: hash,
            })?;
        }
        Ok(())
    }

    pub fn switch_profile(
        &mut self,
        backend: &mut impl Backend,
        artifact: &Artifact,
        fault: Fault,
    ) -> Result<Report, Error> {
        let hash = Self::validate_plan(artifact, self.hashes)?;
        self.check_switch(backend, artifact, hash)?;
        self.run_switch(backend, artifact, hash, ApplyMode::Fast, fault)
    }

    pub fn switch_prepared(
        &mut self,
        backend: &mut FsBackend,
        prepared: &PreparedSwitch,
        fault: Fault,
    ) -> Result<Report, Error> {
        let started = Instant::now();
        if prepared.fingerprints() != self.hashes {
            return Err(Error::FingerprintMismatch);
        }
        let artifact = prepared.artifact();
        let hash = prepared.hash();
        self.check_switch(backend, artifact, hash)?;
        backend.begin_fast(prepared.catalog.clone());
        let mut report = self.run_switch(
            backend,
            artifact,
            hash,
            ApplyMode::Prepared(&prepared.prerequisites),
            fault,
        );
        backend.end_fast();
        if let Ok(report) = &mut report {
            if let Some(timing) = &mut report.timing {
                timing.transaction_us = micros(started);
                timing.below_target = timing.transaction_us < timing.target_us;
            }
        }
        report
    }

    fn check_switch(
        &self,
        backend: &impl Backend,
        artifact: &Artifact,
        hash: Hash,
    ) -> Result<(), Error> {
        Self::check_source(backend, artifact)?;
        if artifact.calibration().is_none() {
            return Err(Error::CalibrationRequired);
        }
        if !self.history.approved.contains(&hash) {
            return Err(Error::ConsentMismatch);
        }
        Ok(())
    }

    fn run_switch(
        &mut self,
        backend: &mut impl Backend,
        artifact: &Artifact,
        hash: Hash,
        mode: ApplyMode<'_>,
        fault: Fault,
    ) -> Result<Report, Error> {
        let started = Instant::now();
        let wal_before = (self.wal_write_us, self.wal_records);
        let mut report = self.apply_plan(backend, artifact, hash, mode, fault)?;
        let transaction_us = micros(started);
        report.timing = Some(SwitchTiming {
            transaction_us,
            cli_us: None,
            target_us: 5000,
            below_target: transaction_us < 5000,
            unchanged: report
                .skipped
                .iter()
                .filter(|entry| entry.reason == Skip::AlreadySet)
                .count(),
            wal_write_us: self.wal_write_us.saturating_sub(wal_before.0),
            wal_records: self.wal_records.saturating_sub(wal_before.1),
            preflight_us: report.preflight_us,
        });
        Ok(report)
    }

    fn apply_plan(
        &mut self,
        backend: &mut impl Backend,
        artifact: &Artifact,
        hash: Hash,
        mode: ApplyMode<'_>,
        fault: Fault,
    ) -> Result<Report, Error> {
        let rebaselined = self.recover(backend, Fault::None)?.rebaselined;
        let prepare_started = Instant::now();
        let mut report = Report::new(State::Committed);
        report.rebaselined = rebaselined;
        report.compilation_skips = artifact.plan.skipped.clone();
        report.partial = !report.compilation_skips.is_empty();
        let mut satisfied = BTreeSet::new();
        let mut candidates = Vec::new();
        let mut enroll = Vec::new();
        let fallback;
        let prerequisite_targets = match mode {
            ApplyMode::Prepared(targets) => targets,
            ApplyMode::Fast => {
                fallback = artifact
                    .plan
                    .steps
                    .iter()
                    .flat_map(|step| step.prerequisites.iter().copied())
                    .collect();
                &fallback
            }
            _ => {
                fallback = BTreeSet::new();
                &fallback
            }
        };
        for Step {
            target,
            value,
            prerequisites,
        } in &artifact.plan.steps
        {
            let target = *target;
            if prerequisites.iter().any(|dep| !satisfied.contains(dep)) {
                report.skip(target, Skip::DependencySkipped);
                continue;
            }
            let owned = self
                .history
                .owned
                .binary_search_by_key(&target, |owner| owner.target)
                .ok()
                .map(|index| &self.history.owned[index]);
            if mode.fast() && owned.is_none() {
                if self.history.contested.get(&target) == Some(&Cause::Drift) {
                    report.contested.push(Contention {
                        target,
                        cause: Cause::Drift,
                        observed: None,
                    });
                    report.skip(target, Skip::Contested);
                } else {
                    report.skip(target, Skip::Unowned);
                }
                continue;
            }
            if mode.fast()
                && !prerequisite_targets.contains(&target)
                && owned.is_some_and(|owner| owner.after == *value)
                && backend.verify(target, value)
            {
                report.skip(target, Skip::AlreadySet);
                satisfied.insert(target);
                continue;
            }
            // A single-field control only needs an exact ownership readback
            // for its snapshot. Execution revalidates choices and write
            // access after the journal is durable.
            if let Some(owner) = owned.filter(|owner| {
                matches!(mode, ApplyMode::Prepared(_))
                    && owner.after != *value
                    && !matches!(
                        target,
                        Target::CpuPolicy { .. } | Target::DirtyRatios | Target::WorkloadCpus
                    )
                    && backend.verify(target, &owner.after)
            }) {
                candidates.push((
                    Change {
                        target,
                        before: owner.after.clone(),
                        after: value.clone(),
                    },
                    prerequisites.as_slice(),
                ));
                satisfied.insert(target);
                continue;
            }
            match prepare(backend, target, value, owned) {
                Ok(Some(change)) => candidates.push((change, prerequisites.as_slice())),
                Ok(None) => {
                    if mode == ApplyMode::Enroll && owned.is_none() {
                        if let Err(reason) = backend.writable_change(target, value, value) {
                            let reason = yield_to(backend, &mut report, target, reason);
                            report.skip(target, reason);
                            continue;
                        }
                        enroll.push(Enrolled {
                            target,
                            baseline: value.clone(),
                        });
                    }
                    report.skip(target, Skip::AlreadySet);
                }
                Err(reason) => {
                    let reason = yield_to(backend, &mut report, target, reason);
                    report.skip(target, reason);
                    continue;
                }
            }
            satisfied.insert(target);
        }
        let intent = Intent {
            hardware: self.hashes.platform,
            plan: Some(hash),
            changes: Vec::new(),
            release: Vec::new(),
            enroll,
            approve_profile: mode == ApplyMode::Enroll,
            profile: mode.fast().then_some(artifact.plan.profile),
        };
        report.preflight_us = micros(prepare_started);
        let early_checks = match mode {
            ApplyMode::Prepared(prerequisites) => Some(prerequisites),
            _ => None,
        };
        let mut report =
            self.execute(backend, intent, candidates, report, fault, early_checks)?;
        self.record_contention(&mut report)?;
        Ok(report)
    }

    /// Journal newly seen external owners once the batch is closed.
    fn record_contention(&mut self, report: &mut Report) -> Result<(), Error> {
        if report.contested.is_empty() {
            return Ok(());
        }
        report.state = State::Contested;
        report.pacing_guard = Guard::from_contention(&report.contested);
        let entries: Vec<_> = report
            .contested
            .iter()
            .filter(|entry| {
                self.history.contested.get(&entry.target) != Some(&entry.cause)
                    || (entry.cause == Cause::Drift
                        && self
                            .history
                            .owned
                            .iter()
                            .any(|owner| owner.target == entry.target))
            })
            .cloned()
            .collect();
        if entries.is_empty() {
            return Ok(());
        }
        self.append(Event::Contested {
            hardware: self.hashes.platform,
            entries,
        })
    }

    pub fn revert(&mut self, backend: &mut impl Backend, fault: Fault) -> Result<Report, Error> {
        let rebaselined = self.recover(backend, Fault::None)?.rebaselined;
        let mut report = Report::new(State::Committed);
        report.rebaselined = rebaselined;
        let mut candidates = Vec::new();
        let mut release = Vec::new();
        for owner in self.history.owned.iter().rev() {
            match prepare(backend, owner.target, &owner.before, Some(owner)) {
                Ok(Some(change)) => candidates.push((change, [].as_slice())),
                Ok(None) => release.push(owner.target),
                Err(reason) => {
                    if reason == Skip::ForeignModified {
                        release.push(owner.target);
                    }
                    let reason = yield_to(backend, &mut report, owner.target, reason);
                    report.skip(owner.target, reason);
                }
            }
        }
        let intent = Intent {
            hardware: self.hashes.platform,
            plan: None,
            changes: Vec::new(),
            release,
            enroll: Vec::new(),
            approve_profile: false,
            profile: None,
        };
        if candidates.is_empty()
            && intent.release.is_empty()
            && !(self.history.approved.is_empty() && self.history.contested.is_empty())
        {
            self.append(Event::RevokeApprovals)?;
        }
        let mut report = self.execute(backend, intent, candidates, report, fault, None)?;
        self.record_contention(&mut report)?;
        Ok(report)
    }

    /// After a reboot, own the same controls at their present values: nothing
    /// needs restoring, and no outside owner changed them.
    fn reconcile_boot(&mut self, backend: &impl Backend) -> Result<Vec<Target>, Error> {
        if !self.stale {
            return Ok(Vec::new());
        }
        let released = self
            .history
            .contested
            .iter()
            .filter(|(_, cause)| **cause == Cause::Drift)
            .map(|(target, _)| *target);
        let targets: BTreeSet<_> = self
            .history
            .owned
            .iter()
            .map(|owner| owner.target)
            .chain(released)
            .collect();
        let owned: Vec<_> = targets
            .into_iter()
            .filter_map(|target| {
                let value = backend.observe(target).ok()?.current;
                target.valid(&value).then_some(Owned { target, value })
            })
            .collect();
        let rebaselined = owned.iter().map(|entry| entry.target).collect();
        self.append(Event::Reboot {
            hardware: self.hashes.platform,
            owned,
        })?;
        self.stale = false;
        Ok(rebaselined)
    }

    pub fn recover(&mut self, backend: &mut impl Backend, fault: Fault) -> Result<Report, Error> {
        if self.failed {
            return Err(Error::InvalidJournal);
        }
        let rebaselined = self.reconcile_boot(backend)?;
        let Some(intent) = &self.history.pending else {
            let mut report = Report::new(State::Discovered);
            report.rebaselined = rebaselined;
            return Ok(report);
        };
        let mut report = Report::new(State::RolledBack);
        for change in intent.changes.iter().rev() {
            match restore(backend, change)? {
                Restore::Written => {
                    report.changed.push(change.target);
                    interrupt(fault, CrashPoint::DuringRecovery)?;
                }
                Restore::Yielded(entry) => {
                    report.skip(entry.target, Skip::Contested);
                    report.contested.push(entry);
                }
                Restore::Unchanged => {}
            }
        }
        self.append(Event::Rollback)?;
        self.record_contention(&mut report)?;
        Ok(report)
    }

    fn execute(
        &mut self,
        backend: &mut impl Backend,
        mut intent: Intent,
        candidates: Vec<(Change, &[Target])>,
        mut report: Report,
        fault: Fault,
        early_checks: Option<&BTreeSet<Target>>,
    ) -> Result<Report, Error> {
        if candidates.is_empty()
            && intent.release.is_empty()
            && intent.enroll.is_empty()
            && !intent.approve_profile
        {
            return Ok(report);
        }
        interrupt(fault, CrashPoint::BeforeIntent)?;
        let apply = intent.plan.is_some();
        let compact = intent.profile.is_some();
        let mut bitmap = if compact {
            vec![0; candidates.len().div_ceil(32)]
        } else {
            Vec::new()
        };
        intent.changes = candidates
            .iter()
            .map(|(change, _)| change.clone())
            .collect();
        self.append(Event::Intent(intent))?;
        interrupt(fault, CrashPoint::AfterIntent)?;
        backend.begin_mutations();
        let mut skipped = BTreeSet::new();
        let mut written = Vec::new();
        for (index, (change, dependencies)) in candidates.into_iter().enumerate() {
            let target = change.target;
            // Prerequisites need readback before dependents can run. Other
            // prepared targets can share the final verification pass.
            let defer = early_checks.is_some_and(|checks| !checks.contains(&target));
            let result = if dependencies.iter().any(|dep| skipped.contains(dep)) {
                Err(Skip::DependencySkipped)
            } else {
                match backend.observe(target) {
                    Ok(reading) if reading.current != change.before => Err(Skip::ForeignModified),
                    Ok(reading) if !reading.supports(target, &change.after) => {
                        Err(Skip::CapabilityMismatch)
                    }
                    Err(reason) => Err(reason),
                    Ok(reading) => match backend.set_observed(target, &change.after, &reading) {
                        Ok(()) if defer || backend.verify(target, &change.after) => Ok(()),
                        result => match restore(backend, &change)? {
                            Restore::Yielded(entry) => {
                                report.contested.push(entry);
                                Err(Skip::Contested)
                            }
                            _ => Err(result.err().unwrap_or(Skip::WriteFailed)),
                        },
                    },
                }
            };
            match result {
                Ok(()) => {
                    if compact {
                        bitmap[index / 32] |= 1 << (index % 32);
                    }
                    report.changed.push(target);
                    written.push((index, change, defer));
                    interrupt(
                        fault,
                        if apply {
                            CrashPoint::MidGroup
                        } else {
                            CrashPoint::DuringUninstall
                        },
                    )?;
                }
                Err(reason) => {
                    let reason = yield_to(backend, &mut report, target, reason);
                    report.skip(target, reason);
                    skipped.insert(target);
                }
            }
        }
        for (index, change, defer) in written {
            if backend.verify(change.target, &change.after) {
                continue;
            }
            if !defer {
                self.recover(backend, Fault::None)?;
                return Err(Error::PostcheckFailed(change.target));
            }
            let reason = match restore(backend, &change)? {
                Restore::Yielded(entry) => {
                    report.contested.push(entry);
                    Skip::Contested
                }
                _ => Skip::WriteFailed,
            };
            bitmap[index / 32] &= !(1 << (index % 32));
            report.changed.retain(|&target| target != change.target);
            report.skip(change.target, reason);
        }
        if let Some(entry) = self.history.pending.as_ref().and_then(|intent| {
            intent
                .enroll
                .iter()
                .find(|entry| !backend.verify(entry.target, &entry.baseline))
        }) {
            let target = entry.target;
            self.recover(backend, Fault::None)?;
            return Err(Error::PostcheckFailed(target));
        }
        interrupt(fault, CrashPoint::BeforeCommit)?;
        let completion = if compact {
            Event::Complete(bitmap)
        } else {
            Event::Commit(report.changed.clone())
        };
        self.append(completion)?;
        Ok(report)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ApplyMode<'a> {
    Normal,
    Enroll,
    Fast,
    Prepared(&'a BTreeSet<Target>),
}

impl ApplyMode<'_> {
    fn fast(self) -> bool {
        matches!(self, Self::Fast | Self::Prepared(_))
    }
}

fn prepare(
    backend: &impl Backend,
    target: Target,
    value: &Value,
    owner: Option<&Change>,
) -> Result<Option<Change>, Skip> {
    let reading = backend.observe(target)?;
    if owner.is_some_and(|owner| reading.current != owner.after) {
        return Err(Skip::ForeignModified);
    }
    if !reading.supports(target, value) {
        return Err(Skip::CapabilityMismatch);
    }
    if reading.current == *value {
        return if backend.verify_observed(target, value, &reading) {
            Ok(None)
        } else {
            Err(Skip::CapabilityMismatch)
        };
    }
    backend.writable_change(target, &reading.current, value)?;
    Ok(Some(Change {
        target,
        before: reading.current,
        after: value.clone(),
    }))
}

/// Turn a skip into a contention record when another owner holds the control.
fn yield_to(backend: &impl Backend, report: &mut Report, target: Target, reason: Skip) -> Skip {
    let drift = reason == Skip::ForeignModified && target.externally_managed();
    if reason != Skip::Contested && !drift {
        return reason;
    }
    if report.contested.iter().all(|entry| entry.target != target) {
        report.contested.push(if drift {
            Contention {
                target,
                cause: Cause::Drift,
                observed: backend.observe(target).ok().map(|reading| reading.current),
            }
        } else {
            daemon_contention(backend, target)
        });
    }
    Skip::Contested
}

fn daemon_contention(backend: &impl Backend, target: Target) -> Contention {
    Contention {
        target,
        cause: Cause::Daemon(backend.contender(target).unwrap_or_default()),
        observed: None,
    }
}

enum Restore {
    Unchanged,
    Written,
    Yielded(Contention),
}

fn restore(backend: &mut impl Backend, change: &Change) -> Result<Restore, Error> {
    let recovery = Error::RecoveryRequired(change.target);
    let current = backend
        .observe(change.target)
        .map_err(|_| Error::RecoveryRequired(change.target))?
        .current;
    if current == change.before && backend.verify(change.target, &change.before) {
        return Ok(Restore::Unchanged);
    }
    let coupled = matches!(
        change.target,
        Target::CpuPolicy { .. } | Target::DirtyRatios
    ) && (current.primary == change.before.primary
        || current.primary == change.after.primary)
        && (current.secondary == change.before.secondary
            || current.secondary == change.after.secondary
            || (matches!(change.target, Target::CpuPolicy { .. })
                && current.primary == change.after.primary
                && current.secondary.as_deref() == Some("performance")));
    if current != change.after && !coupled && current != change.before {
        if !change.target.externally_managed() {
            return Err(recovery);
        }
        return Ok(Restore::Yielded(Contention {
            target: change.target,
            cause: Cause::Drift,
            observed: Some(current),
        }));
    }
    match backend.set(change.target, &change.before) {
        Ok(()) => {}
        Err(Skip::Contested) => {
            return Ok(Restore::Yielded(daemon_contention(backend, change.target)))
        }
        Err(_) => return Err(recovery),
    }
    if !backend.verify(change.target, &change.before) {
        return Err(recovery);
    }
    Ok(Restore::Written)
}

fn interrupt(fault: Fault, point: CrashPoint) -> Result<(), Error> {
    if fault == Fault::Crash(point) {
        return Err(Error::Interrupted(point));
    }
    Ok(())
}

fn ensure_private_directory(directory: &Path) -> Result<(), Error> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true);
    match builder.create(directory) {
        Ok(()) => sync_parent(directory)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.is_dir() {
        return Err(Error::InvalidJournal);
    }
    if !private(&metadata) {
        tighten_private_directory(directory)?;
    }
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.is_dir() || !private(&metadata) {
        return Err(Error::InvalidJournal);
    }
    Ok(())
}

#[cfg(unix)]
fn tighten_private_directory(directory: &Path) -> Result<(), Error> {
    use std::os::unix::fs::PermissionsExt;
    #[cfg(target_os = "linux")]
    {
        let metadata = fs::symlink_metadata(directory)?;
        if std::os::unix::fs::MetadataExt::uid(&metadata)
            != rustix::process::geteuid().as_raw()
        {
            return Err(Error::InvalidJournal);
        }
    }
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn tighten_private_directory(_directory: &Path) -> Result<(), Error> {
    Err(Error::InvalidJournal)
}

fn private(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        #[cfg(target_os = "linux")]
        if metadata.uid() != rustix::process::geteuid().as_raw() {
            return false;
        }
        metadata.mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn single_link(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::MetadataExt::nlink(metadata) == 1
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
