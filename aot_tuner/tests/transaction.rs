use aot_tuner::capability::Registry;
use aot_tuner::fingerprint::{Evidence, Fingerprint};
use aot_tuner::planner::{Action, ActionNode, Plan, Profile, Tier};
use aot_tuner::transaction::{Consent, CrashPoint, Engine, Error, Fault, FixtureState, State};
use serde_json::{json, Value};

fn baseline() -> FixtureState {
    FixtureState::new([(1, 11), (3, 33), (4, 44), (99, 99)])
}

fn plan(profile: Profile, value: i32) -> Plan {
    let nodes = [
        (1, Some(11), value, 1),
        (2, None, 20, 1),
        (3, Some(33), 30, 2),
        (4, Some(44), 40, 2),
    ]
    .into_iter()
    .map(|(slot, expected, value, group)| {
        let id = u32::from(slot) * 10;
        ActionNode::new(
            id,
            Action::SetFixtureValue {
                slot,
                expected,
                value,
                group,
            },
            [id - 10].into_iter().filter(|old| *old != 0),
        )
    });
    Plan::build(
        Fingerprint::new(Evidence::default()).hashes().unwrap().full,
        profile,
        nodes,
        &Registry::for_fixture(),
    )
    .unwrap()
}

fn approved(plan: &Plan) -> Consent {
    Consent::approve(plan.hash().unwrap(), plan, Tier::Tier0).unwrap()
}

fn apply(engine: &mut Engine, fault: Fault) -> Result<(), Error> {
    let plan = plan(Profile::Balanced, 10);
    engine.apply(&plan, &approved(&plan), &Registry::for_fixture(), fault)
}

fn reopen(engine: &Engine) -> Engine {
    Engine::reopen(engine.target().clone(), &engine.journal_bytes().unwrap()).unwrap()
}

fn crash_apply(point: CrashPoint, expected_target: FixtureState) {
    for temp in [false, true] {
        let mut engine = if temp {
            Engine::with_temp_journal(baseline()).unwrap()
        } else {
            Engine::new(baseline())
        };
        assert_eq!(
            apply(&mut engine, Fault::Crash(point)),
            Err(Error::Interrupted(point))
        );
        assert_eq!(engine.target(), &expected_target);
        assert_eq!(apply(&mut engine, Fault::None), Err(Error::PendingRecovery));
        let mut restarted = engine.restart().unwrap();
        restarted.recover(Fault::None).unwrap();
        assert_eq!(restarted.state(), Some(State::RolledBack));
        assert_eq!(restarted.target(), &baseline());
        let end = restarted.journal_bytes().unwrap();
        restarted.recover(Fault::None).unwrap();
        assert_eq!(restarted.journal_bytes().unwrap(), end);
    }
}

#[test]
fn crash_1_before_intent() {
    crash_apply(CrashPoint::BeforeIntent, baseline());
}

#[test]
fn crash_2_after_intent() {
    crash_apply(CrashPoint::AfterIntent, baseline());
}

#[test]
fn crash_3_mid_group() {
    let mut target = baseline();
    target.set(1, Some(10));
    crash_apply(CrashPoint::MidGroup, target);
}

fn applied() -> FixtureState {
    FixtureState::new([(1, 10), (2, 20), (3, 30), (4, 40), (99, 99)])
}

#[test]
fn crash_4_after_last_write() {
    crash_apply(CrashPoint::BeforePostcheck, applied());
}

#[test]
fn crash_5_after_postcheck() {
    crash_apply(CrashPoint::BeforeCommit, applied());
}

#[test]
fn crash_6_during_rollback() {
    let mut target = baseline();
    target.set(1, Some(10));
    crash_apply(CrashPoint::DuringRollback, target);
}

#[test]
fn crash_7_during_recovery() {
    let mut engine = Engine::with_temp_journal(baseline()).unwrap();
    assert_eq!(
        apply(&mut engine, Fault::Crash(CrashPoint::BeforeCommit)),
        Err(Error::Interrupted(CrashPoint::BeforeCommit))
    );
    let mut engine = engine.restart().unwrap();
    assert_eq!(
        engine.recover(Fault::Crash(CrashPoint::DuringRecovery)),
        Err(Error::Interrupted(CrashPoint::DuringRecovery))
    );
    assert_eq!(engine.state(), Some(State::RollingBack));
    assert_eq!(engine.target().get(4), Some(44));
    assert_eq!(engine.target().get(3), Some(30));
    let mut engine = engine.restart().unwrap();
    engine.recover(Fault::None).unwrap();
    assert_eq!(engine.target(), &baseline());
    let journal: Value = serde_json::from_slice(&engine.journal_bytes().unwrap()).unwrap();
    let compensations: Vec<_> = journal["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|record| record["payload"]["event"]["undo_intent"]["action"].as_u64())
        .collect();
    assert_eq!(compensations, [40, 30, 20, 10]);
}

#[test]
fn crash_8_during_schema_migration() {
    let mut engine = Engine::with_temp_journal(baseline()).unwrap();
    apply(&mut engine, Fault::None).unwrap();
    assert_eq!(
        engine.migrate_ownership(Fault::Crash(CrashPoint::DuringMigration)),
        Err(Error::Interrupted(CrashPoint::DuringMigration))
    );
    let mut engine = engine.restart().unwrap();
    assert_eq!(engine.uninstall(Fault::None), Err(Error::PendingRecovery));
    engine.recover(Fault::None).unwrap();
    assert_eq!(engine.ownership_schema(), 1);
    assert_eq!(engine.state(), Some(State::Committed));
    assert_eq!(engine.target(), &applied());
    engine.migrate_ownership(Fault::None).unwrap();
    let mut engine = engine.restart().unwrap();
    assert_eq!(engine.ownership_schema(), 2);
    let journal = engine.journal_bytes().unwrap();
    engine.migrate_ownership(Fault::None).unwrap();
    assert_eq!(engine.journal_bytes().unwrap(), journal);
    engine.revert(Fault::None).unwrap();
    assert_eq!(engine.target(), &baseline());
}

#[test]
fn crash_9_during_uninstall() {
    let mut engine = Engine::with_temp_journal(baseline()).unwrap();
    apply(&mut engine, Fault::None).unwrap();
    assert_eq!(
        engine.uninstall(Fault::Crash(CrashPoint::DuringUninstall)),
        Err(Error::Interrupted(CrashPoint::DuringUninstall))
    );
    assert_eq!(engine.target().get(1), Some(11));
    assert_eq!(engine.target().get(2), Some(20));
    let mut engine = engine.restart().unwrap();
    engine.recover(Fault::None).unwrap();
    assert_eq!(engine.state(), Some(State::RolledBack));
    assert_eq!(engine.target(), &applied());
    engine.uninstall(Fault::None).unwrap();
    assert_eq!(engine.target(), &baseline());
    let journal = engine.journal_bytes().unwrap();
    engine.uninstall(Fault::None).unwrap();
    assert_eq!(engine.journal_bytes().unwrap(), journal);
}

#[test]
fn consent_rejects_changed_action_profile_and_review_hash() {
    let original = plan(Profile::Balanced, 10);
    let consent = approved(&original);
    let mut engine = Engine::new(baseline());
    let registry = Registry::for_fixture();
    for changed in [plan(Profile::Balanced, 101), plan(Profile::Battery, 10)] {
        assert_eq!(
            Consent::approve(original.hash().unwrap(), &changed, Tier::Tier0),
            Err(Error::ConsentMismatch)
        );
        assert_eq!(
            engine.apply(&changed, &consent, &registry, Fault::None),
            Err(Error::ConsentMismatch)
        );
    }
    assert_eq!(
        engine.apply(&original, &consent, &Registry::default(), Fault::None),
        Err(Error::CapabilityUnavailable)
    );
    assert_eq!(engine.target(), &baseline());
    assert_eq!(engine.state(), None);
}

#[test]
fn rejects_baseline_drift_before_any_intent() {
    let mut target = baseline();
    target.set(3, Some(667));
    let mut engine = Engine::new(target.clone());
    assert_eq!(
        apply(&mut engine, Fault::None),
        Err(Error::BaselineChanged(3))
    );
    assert_eq!(engine.target(), &target);
    assert_eq!(engine.state(), None);
}

#[test]
fn failed_postcheck_rolls_back_and_failed_compensation_latches_safe_mode() {
    let mut engine = Engine::new(baseline());
    assert_eq!(
        apply(&mut engine, Fault::RejectPostcheck),
        Err(Error::PostcheckFailed)
    );
    assert_eq!(engine.state(), Some(State::RolledBack));
    assert_eq!(engine.target(), &baseline());
    assert_eq!(
        apply(&mut engine, Fault::RejectCompensation),
        Err(Error::RecoveryRequired)
    );
    let mut engine = reopen(&engine);
    assert_eq!(engine.state(), Some(State::RecoveryRequired));
    assert_eq!(engine.recover(Fault::None), Err(Error::RecoveryRequired));
    assert_eq!(engine.revert(Fault::None), Err(Error::RecoveryRequired));
    assert_eq!(
        apply(&mut engine, Fault::None),
        Err(Error::RecoveryRequired)
    );
}

#[test]
fn recovery_never_overwrites_foreign_values_or_declares_success() {
    let mut engine = Engine::new(baseline());
    assert!(apply(&mut engine, Fault::Crash(CrashPoint::BeforeCommit)).is_err());
    let mut changed = engine.target().clone();
    changed.set(4, Some(4444));
    let mut engine = Engine::reopen(changed, &engine.journal_bytes().unwrap()).unwrap();
    assert_eq!(engine.recover(Fault::None), Err(Error::RecoveryRequired));
    assert_eq!(engine.target().get(4), Some(4444));
}

#[test]
fn replay_in_rollback_verify_checks_restored_state_before_reporting_success() {
    let mut engine = Engine::new(baseline());
    assert_eq!(
        apply(&mut engine, Fault::RejectPostcheck),
        Err(Error::PostcheckFailed)
    );
    let mut journal: Value = serde_json::from_slice(&engine.journal_bytes().unwrap()).unwrap();
    let last = journal["records"].as_array_mut().unwrap().pop().unwrap();
    assert_eq!(last["payload"]["event"], "rolled_back");
    let mut changed = baseline();
    changed.set(1, Some(1234));
    let mut engine = Engine::reopen(changed, &serde_json::to_vec(&journal).unwrap()).unwrap();
    assert_eq!(engine.state(), Some(State::RollbackVerify));
    assert_eq!(engine.recover(Fault::None), Err(Error::RecoveryRequired));
    assert_eq!(engine.target().get(1), Some(1234));
}

#[test]
fn uninstall_yields_foreign_modified_values_and_committed_recovery_is_noop() {
    let mut engine = Engine::new(baseline());
    apply(&mut engine, Fault::None).unwrap();
    let mut target = engine.target().clone();
    target.set(3, Some(333));
    let mut engine = Engine::reopen(target, &engine.journal_bytes().unwrap()).unwrap();
    engine.recover(Fault::None).unwrap();
    assert_eq!(engine.state(), Some(State::Committed));
    let report = engine.uninstall(Fault::None).unwrap();
    assert_eq!(report.foreign_modified.into_iter().collect::<Vec<_>>(), [3]);
    let mut expected = baseline();
    expected.set(3, Some(333));
    assert_eq!(engine.target(), &expected);
}

#[test]
fn strict_journal_reader_rejects_tampering_and_unknown_major() {
    let mut engine = Engine::new(baseline());
    apply(&mut engine, Fault::None).unwrap();
    let bytes = engine.journal_bytes().unwrap();
    let mut journal: Value = serde_json::from_slice(&bytes).unwrap();
    journal["records"][0]["payload"]["sequence"] = json!(55);
    assert!(matches!(
        Engine::reopen(applied(), &serde_json::to_vec(&journal).unwrap()),
        Err(Error::InvalidJournal)
    ));
    let mut journal: Value = serde_json::from_slice(&bytes).unwrap();
    journal["schema"] = json!(2);
    assert!(matches!(
        Engine::reopen(applied(), &serde_json::to_vec(&journal).unwrap()),
        Err(Error::UnsupportedSchema)
    ));
}
