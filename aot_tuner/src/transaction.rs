use crate::capability::Registry;
use crate::fingerprint::{canonical_bytes, Hash};
use crate::planner::{Action, ActionId, Group, Plan, Profile, Slot, Tier};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Consent {
    plan: Hash,
    actions: Hash,
    profile: Profile,
    max_tier: Tier,
}

impl Consent {
    pub fn approve(reviewed_hash: Hash, plan: &Plan, max_tier: Tier) -> Result<Self, Error> {
        if !max_tier.runtime_allowed()
            || reviewed_hash != plan.hash()?
            || plan.ready().any(|node| node.action.tier() > max_tier)
        {
            return Err(Error::ConsentMismatch);
        }
        Ok(Self {
            plan: reviewed_hash,
            actions: plan.action_set_hash()?,
            profile: plan.profile(),
            max_tier,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Discovered,
    Planned,
    DryRunApproved,
    PreStateCaptured,
    Applying,
    Postcheck,
    Committed,
    RollingBack,
    RollbackVerify,
    RolledBack,
    RecoveryRequired,
    /// Finished, but one or more controls were left to an external owner.
    Contested,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashPoint {
    BeforeIntent,
    AfterIntent,
    MidGroup,
    BeforePostcheck,
    BeforeCommit,
    DuringRollback,
    DuringRecovery,
    DuringMigration,
    DuringUninstall,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fault {
    #[default]
    None,
    Crash(CrashPoint),
    RejectPostcheck,
    RejectCompensation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    ConsentMismatch,
    CapabilityUnavailable,
    PendingRecovery,
    RecoveryRequired,
    UnsupportedSchema,
    InvalidJournal,
    JournalIo,
    Owned(Slot),
    BaselineChanged(Slot),
    PostcheckFailed,
    Interrupted(CrashPoint),
    Capacity,
    Serialization,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Serialization
    }
}

/// Independent simulated target state, retained across a simulated restart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FixtureState(BTreeMap<Slot, i32>);

impl FixtureState {
    pub fn new(values: impl IntoIterator<Item = (Slot, i32)>) -> Self {
        Self(values.into_iter().collect())
    }

    pub fn get(&self, slot: Slot) -> Option<i32> {
        self.0.get(&slot).copied()
    }

    pub fn set(&mut self, slot: Slot, value: Option<i32>) {
        match value {
            Some(value) => {
                self.0.insert(slot, value);
            }
            None => {
                self.0.remove(&slot);
            }
        }
    }

    /// Compare-and-set for one slot, accepting a replay after the desired value landed.
    fn transition(&mut self, slot: Slot, from: Option<i32>, to: Option<i32>) -> Result<(), Error> {
        let current = self.get(slot);
        if current == to {
            return Ok(());
        }
        if current != from {
            return Err(Error::BaselineChanged(slot));
        }
        self.set(slot, to);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    action: ActionId,
    group: Group,
    slot: Slot,
    before: Option<i32>,
    after: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdempotencyKey {
    transaction: u32,
    action: ActionId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Apply {
        plan: Hash,
        actions: Hash,
        consent: Hash,
        profile: Profile,
    },
    Uninstall {
        yielded: BTreeSet<Slot>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Opened { id: u32, operation: Operation },
    Planned(Vec<Step>),
    Approved,
    Captured,
    Applying,
    Intent(IdempotencyKey),
    Done(IdempotencyKey),
    Postcheck,
    Committed,
    RollingBack,
    UndoIntent(IdempotencyKey),
    UndoDone(IdempotencyKey),
    RollbackVerify,
    RolledBack,
    RecoveryRequired,
    MigrationIntent { source: Hash, target: Hash },
    MigrationStaged(Vec<OwnershipV2>),
    MigrationCommitted,
    MigrationAborted,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    sequence: u32,
    previous: Option<Hash>,
    event: Event,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    payload: Payload,
    hash: Hash,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    schema: u16,
    records: Vec<Record>,
}

impl Default for Journal {
    fn default() -> Self {
        Self {
            schema: 1,
            records: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Serialize)]
struct Ownership {
    prior: Option<i32>,
    last_written: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnershipV2 {
    slot: Slot,
    baseline: Option<i32>,
    managed_value: i32,
}

struct Active {
    id: u32,
    operation: Operation,
    state: State,
    steps: Vec<Step>,
    intended: usize,
    done: usize,
    undone: usize,
    undo_pending: bool,
}

impl Active {
    fn key(&self, step: Step) -> IdempotencyKey {
        IdempotencyKey {
            transaction: self.id,
            action: step.action,
        }
    }

    fn next_undo(&self) -> Option<Step> {
        (self.intended > self.undone).then(|| self.steps[self.intended - self.undone - 1])
    }

    fn terminal(&self) -> bool {
        matches!(
            self.state,
            State::Committed | State::RolledBack | State::RecoveryRequired
        )
    }
}

struct Migration {
    target: Hash,
    staged: bool,
}

struct History {
    active: Option<Active>,
    owned: BTreeMap<Slot, Ownership>,
    next_id: u32,
    ownership_schema: u16,
    migration: Option<Migration>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            active: None,
            owned: BTreeMap::new(),
            next_id: 1,
            ownership_schema: 1,
            migration: None,
        }
    }
}

impl History {
    fn ready(&self) -> Result<(), Error> {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.state == State::RecoveryRequired)
        {
            return Err(Error::RecoveryRequired);
        }
        if self.migration.is_some()
            || self
                .active
                .as_ref()
                .is_some_and(|active| !active.terminal())
        {
            return Err(Error::PendingRecovery);
        }
        Ok(())
    }

    fn ownership_v2(&self) -> Vec<OwnershipV2> {
        self.owned
            .iter()
            .map(|(&slot, owner)| OwnershipV2 {
                slot,
                baseline: owner.prior,
                managed_value: owner.last_written,
            })
            .collect()
    }

    fn record(&mut self, event: &Event) -> Result<(), Error> {
        use Event::*;
        let invalid = Error::InvalidJournal;
        match event {
            Opened { id, operation } => {
                self.ready().map_err(|_| invalid.clone())?;
                if *id != self.next_id {
                    return Err(invalid);
                }
                self.next_id = id.checked_add(1).ok_or(Error::Capacity)?;
                self.active = Some(Active {
                    id: *id,
                    operation: operation.clone(),
                    state: State::Discovered,
                    steps: Vec::new(),
                    intended: 0,
                    done: 0,
                    undone: 0,
                    undo_pending: false,
                });
                return Ok(());
            }
            MigrationIntent { source, target } => {
                self.ready().map_err(|_| invalid.clone())?;
                if self.ownership_schema != 1
                    || Hash::of(&(1, &self.owned))? != *source
                    || Hash::of(&(2, self.ownership_v2()))? != *target
                {
                    return Err(invalid);
                }
                self.migration = Some(Migration {
                    target: *target,
                    staged: false,
                });
                return Ok(());
            }
            MigrationStaged(entries) => {
                let migration = self.migration.as_mut().ok_or(invalid.clone())?;
                if migration.staged || migration.target != Hash::of(&(2, entries))? {
                    return Err(invalid);
                }
                migration.staged = true;
                return Ok(());
            }
            MigrationCommitted
                if self
                    .migration
                    .as_ref()
                    .is_some_and(|migration| migration.staged) =>
            {
                self.ownership_schema = 2;
                self.migration = None;
                return Ok(());
            }
            MigrationAborted if self.migration.is_some() => {
                self.migration = None;
                return Ok(());
            }
            _ => {}
        }
        if self.migration.is_some() {
            return Err(invalid);
        }
        let active = self.active.as_mut().ok_or(invalid.clone())?;
        active.state = match (active.state, event) {
            (State::Discovered, Planned(steps)) => {
                let mut slots = BTreeSet::new();
                let mut actions = BTreeSet::new();
                if steps
                    .iter()
                    .any(|step| !slots.insert(step.slot) || !actions.insert(step.action))
                {
                    return Err(invalid);
                }
                match &active.operation {
                    Operation::Apply { .. }
                        if !steps.is_empty()
                            && steps.iter().all(|step| {
                                step.after.is_some() && !self.owned.contains_key(&step.slot)
                            }) => {}
                    Operation::Uninstall { yielded }
                        if (!slots.is_empty() || !yielded.is_empty())
                            && slots.is_disjoint(yielded)
                            && slots.len() + yielded.len() == self.owned.len()
                            && yielded.iter().all(|slot| self.owned.contains_key(slot))
                            && steps.iter().all(|step| {
                                self.owned.get(&step.slot).is_some_and(|owner| {
                                    step.before == Some(owner.last_written)
                                        && step.after == owner.prior
                                })
                            }) => {}
                    _ => return Err(invalid),
                }
                active.steps = steps.clone();
                State::Planned
            }
            (State::Planned, Approved) => State::DryRunApproved,
            (State::DryRunApproved, Captured) => State::PreStateCaptured,
            (State::PreStateCaptured, Applying) => State::Applying,
            (State::Applying, Intent(key))
                if active.done == active.intended
                    && active
                        .steps
                        .get(active.intended)
                        .is_some_and(|step| active.key(*step) == *key) =>
            {
                active.intended += 1;
                State::Applying
            }
            (State::Applying, Done(key))
                if active.done < active.intended
                    && active.key(active.steps[active.done]) == *key =>
            {
                active.done += 1;
                State::Applying
            }
            (State::Applying, Postcheck) if active.done == active.steps.len() => State::Postcheck,
            (State::Postcheck, Committed) => {
                match &active.operation {
                    Operation::Apply { .. } => {
                        for step in &active.steps {
                            let after = step.after.ok_or(invalid.clone())?;
                            self.owned.insert(
                                step.slot,
                                Ownership {
                                    prior: step.before,
                                    last_written: after,
                                },
                            );
                        }
                    }
                    Operation::Uninstall { .. } => self.owned.clear(),
                }
                State::Committed
            }
            (
                State::Discovered
                | State::Planned
                | State::DryRunApproved
                | State::PreStateCaptured
                | State::Applying
                | State::Postcheck,
                RollingBack,
            ) => State::RollingBack,
            (State::RollingBack, UndoIntent(key))
                if !active.undo_pending
                    && active
                        .next_undo()
                        .is_some_and(|step| active.key(step) == *key) =>
            {
                active.undo_pending = true;
                State::RollingBack
            }
            (State::RollingBack, UndoDone(key))
                if active.undo_pending
                    && active
                        .next_undo()
                        .is_some_and(|step| active.key(step) == *key) =>
            {
                active.undo_pending = false;
                active.undone += 1;
                State::RollingBack
            }
            (State::RollingBack, RollbackVerify) if active.undone == active.intended => {
                State::RollbackVerify
            }
            (State::RollbackVerify, RolledBack) => State::RolledBack,
            (State::RollingBack | State::RollbackVerify, RecoveryRequired) => {
                State::RecoveryRequired
            }
            _ => return Err(invalid),
        };
        Ok(())
    }
}

/// Single-writer fixture engine. The target is always in memory. The journal
/// can use simulated durable appends or a private, synced temporary file.
#[derive(Default)]
pub struct Engine {
    target: FixtureState,
    journal: Journal,
    history: History,
    file: Option<File>,
    journal_io_failed: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct UninstallReport {
    pub foreign_modified: BTreeSet<Slot>,
}

impl Engine {
    pub fn new(target: FixtureState) -> Self {
        Self {
            target,
            ..Self::default()
        }
    }

    pub fn with_temp_journal(target: FixtureState) -> Result<Self, Error> {
        let mut file = tempfile::tempfile().map_err(|_| Error::JournalIo)?;
        file.write_all(b"AOT-TUNE-JOURNAL-1\n")
            .and_then(|()| file.sync_all())
            .map_err(|_| Error::JournalIo)?;
        Ok(Self {
            target,
            file: Some(file),
            ..Self::default()
        })
    }

    pub fn reopen(target: FixtureState, journal_bytes: &[u8]) -> Result<Self, Error> {
        let journal: Journal =
            serde_json::from_slice(journal_bytes).map_err(|_| Error::InvalidJournal)?;
        Self::replay(target, journal)
    }

    fn replay(target: FixtureState, journal: Journal) -> Result<Self, Error> {
        if journal.schema != 1 {
            return Err(Error::UnsupportedSchema);
        }
        let mut history = History::default();
        let mut previous = None;
        for (sequence, record) in journal.records.iter().enumerate() {
            if usize::try_from(record.payload.sequence).ok() != Some(sequence)
                || record.payload.previous != previous
                || Hash::of(&record.payload)? != record.hash
            {
                return Err(Error::InvalidJournal);
            }
            history.record(&record.payload.event)?;
            previous = Some(record.hash);
        }
        Ok(Self {
            target,
            journal,
            history,
            file: None,
            journal_io_failed: false,
        })
    }

    /// Discard the in-process transaction state and reconstruct it from the
    /// journal. The anonymous file handle stays alive across a fixture restart.
    pub fn restart(mut self) -> Result<Self, Error> {
        let Some(mut file) = self.file.take() else {
            return Self::replay(self.target, self.journal);
        };
        let mut bytes = Vec::new();
        file.rewind()
            .and_then(|()| file.read_to_end(&mut bytes))
            .map_err(|_| Error::JournalIo)?;
        let records = bytes
            .strip_prefix(b"AOT-TUNE-JOURNAL-1\n")
            .ok_or(Error::InvalidJournal)?;
        let complete = records
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |index| index + 1);
        let mut journal = Journal::default();
        for line in records[..complete].split_inclusive(|byte| *byte == b'\n') {
            journal
                .records
                .push(serde_json::from_slice(line).map_err(|_| Error::InvalidJournal)?);
        }
        let mut engine = Self::replay(self.target, journal)?;
        if complete != records.len() {
            let valid_len = bytes.len() - records.len() + complete;
            file.set_len(valid_len as u64)
                .and_then(|()| file.sync_all())
                .map_err(|_| Error::JournalIo)?;
        }
        file.seek(SeekFrom::End(0)).map_err(|_| Error::JournalIo)?;
        engine.file = Some(file);
        Ok(engine)
    }

    pub fn journal_bytes(&self) -> Result<Vec<u8>, Error> {
        self.check_journal()?;
        Ok(canonical_bytes(&self.journal)?)
    }

    pub fn target(&self) -> &FixtureState {
        &self.target
    }

    pub fn state(&self) -> Option<State> {
        if self.journal_io_failed {
            return Some(State::RecoveryRequired);
        }
        self.history.active.as_ref().map(|active| active.state)
    }

    pub fn ownership_schema(&self) -> u16 {
        self.history.ownership_schema
    }

    fn append(&mut self, event: Event) -> Result<(), Error> {
        let payload = Payload {
            previous: self.journal.records.last().map(|record| record.hash),
            sequence: u32::try_from(self.journal.records.len()).map_err(|_| Error::Capacity)?,
            event,
        };
        let hash = Hash::of(&payload)?;
        let record = Record { payload, hash };
        let bytes = self
            .file
            .as_ref()
            .map(|_| canonical_bytes(&record))
            .transpose()?;
        self.history.record(&record.payload.event)?;
        if let (Some(file), Some(mut bytes)) = (&mut self.file, bytes) {
            bytes.push(b'\n');
            if file
                .write_all(&bytes)
                .and_then(|()| file.sync_data())
                .is_err()
            {
                self.journal_io_failed = true;
                return Err(Error::JournalIo);
            }
        }
        self.journal.records.push(record);
        Ok(())
    }

    fn check_journal(&self) -> Result<(), Error> {
        if self.journal_io_failed {
            Err(Error::JournalIo)
        } else {
            Ok(())
        }
    }

    pub fn apply(
        &mut self,
        plan: &Plan,
        consent: &Consent,
        registry: &Registry,
        fault: Fault,
    ) -> Result<(), Error> {
        self.check_journal()?;
        self.history.ready()?;
        if Consent::approve(consent.plan, plan, consent.max_tier)? != *consent {
            return Err(Error::ConsentMismatch);
        }
        if !plan.executable(registry) {
            return Err(Error::CapabilityUnavailable);
        }
        let mut steps = Vec::new();
        for node in plan.ready() {
            if let Action::SetFixtureValue {
                slot,
                expected,
                value,
                group,
            } = node.action
            {
                if self.history.owned.contains_key(&slot) {
                    return Err(Error::Owned(slot));
                }
                steps.push(Step {
                    action: node.id,
                    group,
                    slot,
                    before: expected,
                    after: Some(value),
                });
            }
        }
        if steps.is_empty() {
            return Ok(());
        }
        let operation = Operation::Apply {
            plan: consent.plan,
            actions: consent.actions,
            profile: consent.profile,
            consent: Hash::of(consent)?,
        };
        self.execute(operation, steps, fault)
    }

    pub fn revert(&mut self, fault: Fault) -> Result<UninstallReport, Error> {
        self.uninstall(fault)
    }

    /// Simulated uninstall. Ownership metadata determines the full target set.
    pub fn uninstall(&mut self, fault: Fault) -> Result<UninstallReport, Error> {
        self.check_journal()?;
        self.history.ready()?;
        let mut report = UninstallReport::default();
        let mut steps = Vec::new();
        for (&slot, owner) in &self.history.owned {
            let last = Some(owner.last_written);
            if self.target.get(slot) != last {
                report.foreign_modified.insert(slot);
            } else {
                steps.push(Step {
                    action: u32::from(slot),
                    group: 0,
                    slot,
                    before: last,
                    after: owner.prior,
                });
            }
        }
        if !self.history.owned.is_empty() {
            self.execute(
                Operation::Uninstall {
                    yielded: report.foreign_modified.clone(),
                },
                steps,
                fault,
            )?;
        }
        Ok(report)
    }

    pub fn migrate_ownership(&mut self, fault: Fault) -> Result<(), Error> {
        self.check_journal()?;
        self.history.ready()?;
        if self.history.ownership_schema == 2 {
            return Ok(());
        }
        let source = Hash::of(&(1, &self.history.owned))?;
        let entries = self.history.ownership_v2();
        let target = Hash::of(&(2, &entries))?;
        self.append(Event::MigrationIntent { source, target })?;
        self.append(Event::MigrationStaged(entries))?;
        interrupt(fault, CrashPoint::DuringMigration)?;
        self.append(Event::MigrationCommitted)
    }

    pub fn recover(&mut self, fault: Fault) -> Result<(), Error> {
        self.check_journal()?;
        if self.history.migration.is_some() {
            self.append(Event::MigrationAborted)?;
        }
        match self.state() {
            None | Some(State::Committed | State::RolledBack) => Ok(()),
            Some(State::RecoveryRequired) => Err(Error::RecoveryRequired),
            _ => self.rollback(fault, true),
        }
    }

    fn execute(
        &mut self,
        operation: Operation,
        steps: Vec<Step>,
        fault: Fault,
    ) -> Result<(), Error> {
        for step in &steps {
            if self.target.get(step.slot) != step.before {
                return Err(Error::BaselineChanged(step.slot));
            }
        }
        let uninstall = matches!(operation, Operation::Uninstall { .. });
        let id = self.history.next_id;
        self.append(Event::Opened { id, operation })?;
        self.append(Event::Planned(steps.clone()))?;
        self.append(Event::Approved)?;
        self.append(Event::Captured)?;
        self.append(Event::Applying)?;
        let mut group_start = 0;
        for (index, &step) in steps.iter().enumerate() {
            let key = IdempotencyKey {
                transaction: id,
                action: step.action,
            };
            interrupt(fault, CrashPoint::BeforeIntent)?;
            self.append(Event::Intent(key))?;
            interrupt(fault, CrashPoint::AfterIntent)?;
            if self
                .target
                .transition(step.slot, step.before, step.after)
                .is_err()
            {
                self.rollback(fault, false)?;
                return Err(Error::BaselineChanged(step.slot));
            }
            if uninstall {
                interrupt(fault, CrashPoint::DuringUninstall)?;
            }
            self.append(Event::Done(key))?;
            let last = index + 1 == steps.len();
            if last {
                interrupt(fault, CrashPoint::BeforePostcheck)?;
                self.append(Event::Postcheck)?;
            }
            if steps
                .get(index + 1)
                .is_some_and(|next| next.group == step.group)
            {
                interrupt(fault, CrashPoint::MidGroup)?;
            } else {
                if !self.verify(&steps[group_start..=index], false) || rejects_postcheck(fault) {
                    self.rollback(fault, false)?;
                    return Err(Error::PostcheckFailed);
                }
                group_start = index + 1;
            }
        }
        if steps.is_empty() {
            self.append(Event::Postcheck)?;
        }
        if !self.verify(&steps, false) {
            self.rollback(fault, false)?;
            return Err(Error::PostcheckFailed);
        }
        interrupt(fault, CrashPoint::BeforeCommit)?;
        self.append(Event::Committed)
    }

    fn verify(&self, steps: &[Step], baseline: bool) -> bool {
        steps.iter().all(|step| {
            self.target.get(step.slot) == if baseline { step.before } else { step.after }
        })
    }

    fn rollback(&mut self, fault: Fault, recovering: bool) -> Result<(), Error> {
        if !matches!(
            self.state(),
            Some(State::RollingBack | State::RollbackVerify)
        ) {
            self.append(Event::RollingBack)?;
        }
        while let Some(active) = self.history.active.as_ref() {
            let Some(step) = active.next_undo() else {
                break;
            };
            let key = active.key(step);
            if !active.undo_pending {
                self.append(Event::UndoIntent(key))?;
            }
            if fault == Fault::RejectCompensation
                || self
                    .target
                    .transition(step.slot, step.after, step.before)
                    .is_err()
            {
                self.append(Event::RecoveryRequired)?;
                return Err(Error::RecoveryRequired);
            }
            interrupt(
                fault,
                if recovering {
                    CrashPoint::DuringRecovery
                } else {
                    CrashPoint::DuringRollback
                },
            )?;
            self.append(Event::UndoDone(key))?;
        }
        if self.state() != Some(State::RollbackVerify) {
            self.append(Event::RollbackVerify)?;
        }
        let active = self.history.active.as_ref().ok_or(Error::InvalidJournal)?;
        if self.verify(&active.steps[..active.intended], true) {
            self.append(Event::RolledBack)
        } else {
            self.append(Event::RecoveryRequired)?;
            Err(Error::RecoveryRequired)
        }
    }
}

fn interrupt(fault: Fault, point: CrashPoint) -> Result<(), Error> {
    if fault == Fault::Crash(point) {
        return Err(Error::Interrupted(point));
    }
    Ok(())
}

fn rejects_postcheck(fault: Fault) -> bool {
    matches!(
        fault,
        Fault::RejectPostcheck
            | Fault::RejectCompensation
            | Fault::Crash(CrashPoint::DuringRollback)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_journal_discards_a_torn_tail_before_replay() {
        let mut engine = Engine::with_temp_journal(FixtureState::default()).unwrap();
        engine
            .migrate_ownership(Fault::Crash(CrashPoint::DuringMigration))
            .unwrap_err();
        engine
            .file
            .as_mut()
            .unwrap()
            .write_all(b"{\"payload\":")
            .unwrap();
        let mut engine = engine.restart().unwrap();
        engine.recover(Fault::None).unwrap();
        assert_eq!(engine.ownership_schema(), 1);
        engine.migrate_ownership(Fault::None).unwrap();
        assert_eq!(engine.restart().unwrap().ownership_schema(), 2);
    }

    #[test]
    fn complete_malformed_records_fail_closed() {
        let mut engine = Engine::with_temp_journal(FixtureState::default()).unwrap();
        engine.file.as_mut().unwrap().write_all(b"{}\n").unwrap();
        assert!(matches!(engine.restart(), Err(Error::InvalidJournal)));
    }
}
