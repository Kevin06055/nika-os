//! Change-risk rules inherited from the retired `nika-aotd` tier model.

use aot_tuner::capability::Capability;
use aot_tuner::fingerprint::Hash;
use aot_tuner::planner::{Action, ActionNode, Plan, Profile, Tier};
use aot_tuner::transaction::{Consent, Error};

#[test]
fn only_tier0_is_reversible_and_tier3_never_runs() {
    assert!(Tier::Tier0.runtime_reversible());
    for tier in [Tier::Tier1, Tier::Tier2, Tier::Tier3] {
        assert!(!tier.runtime_reversible());
    }
    for tier in [Tier::Tier0, Tier::Tier1, Tier::Tier2] {
        assert!(tier.runtime_allowed());
    }
    assert!(!Tier::Tier3.runtime_allowed());
    assert!(Tier::Tier2.requires_scoped_consent());
    assert!(!Tier::Tier1.requires_scoped_consent());
}

#[test]
fn consent_cannot_be_granted_for_the_immutable_tier() {
    let fingerprint = Hash::of(&"machine").unwrap();
    let mut node = ActionNode::new(
        1,
        Action::Inspect {
            capability: Capability::CpuTopology,
        },
        [],
    );
    node.required = false;
    let plan = Plan::build(fingerprint, Profile::Balanced, [node], &Default::default()).unwrap();
    let hash = plan.hash().unwrap();
    assert!(Consent::approve(hash, &plan, Tier::Tier2).is_ok());
    assert_eq!(
        Consent::approve(hash, &plan, Tier::Tier3),
        Err(Error::ConsentMismatch)
    );
}
