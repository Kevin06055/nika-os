use aot_tuner::capability::{Capability, CapabilityStatus, Registry};
use aot_tuner::fingerprint::{canonical_bytes, Hash};
use aot_tuner::planner::{Action, ActionNode, Decision, Plan, PlanError, Profile};
use std::collections::BTreeMap;

fn inspect(id: u32, prerequisites: impl IntoIterator<Item = u32>) -> ActionNode {
    ActionNode::new(
        id,
        Action::Inspect {
            capability: Capability::FixtureStore,
        },
        prerequisites,
    )
}

fn plan(
    nodes: impl IntoIterator<Item = ActionNode>,
    registry: &Registry,
) -> Result<Plan, PlanError> {
    Plan::build(Hash::of(&0).unwrap(), Profile::Balanced, nodes, registry)
}

#[test]
fn missing_dependencies_duplicates_and_cycles_are_reported() {
    let registry = Registry::for_fixture();
    assert_eq!(
        plan([inspect(1, [99])], &registry),
        Err(PlanError::MissingPrerequisite {
            id: 1,
            prerequisite: 99
        })
    );
    assert_eq!(
        plan([inspect(1, []), inspect(1, [])], &registry),
        Err(PlanError::DuplicateAction(1))
    );
    assert_eq!(
        plan([inspect(1, [1])], &registry),
        Err(PlanError::Cycle(vec![1, 1]))
    );
    assert_eq!(
        plan(
            [
                inspect(1, [2]),
                inspect(2, [3]),
                inspect(3, [2]),
                inspect(4, [])
            ],
            &registry
        ),
        Err(PlanError::Cycle(vec![2, 3, 2]))
    );
}

#[test]
fn unknown_capabilities_skip_downstream_nodes() {
    let registry = Registry::for_fixture();
    let unknown = ActionNode::new(
        1,
        Action::Inspect {
            capability: Capability::CpuFreqGovernor,
        },
        [],
    );
    let plan = plan([inspect(2, [1]), inspect(3, []), unknown], &registry).unwrap();
    assert_eq!(
        plan.assessments()
            .iter()
            .map(|entry| entry.decision.clone())
            .collect::<Vec<_>>(),
        [
            Decision::CapabilityUnavailable {
                capability: Capability::CpuFreqGovernor,
                status: CapabilityStatus::Unknown
            },
            Decision::PrerequisitesSkipped { ids: vec![1] },
            Decision::Ready,
        ]
    );
}

#[test]
fn rejects_unrecognized_action_fields_and_interleaved_fixture_groups() {
    let extra = br#"{"id":1,"version":1,"action":{"inspect":{"capability":"cpu_topology","path":"/sys"}},"prerequisites":[],"required":true}"#;
    assert!(serde_json::from_slice::<ActionNode>(extra).is_err());
    let nodes = [1, 2, 1].into_iter().zip(1u16..).map(|(group, slot)| {
        ActionNode::new(
            u32::from(slot),
            Action::SetFixtureValue {
                slot,
                expected: None,
                value: 1,
                group,
            },
            [],
        )
    });
    assert_eq!(
        plan(nodes, &Registry::for_fixture()),
        Err(PlanError::NoncontiguousGroup(1))
    );
}

fn random(seed: &mut u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed
}

fn shuffle<T>(input: &mut [T], seed: &mut u32) {
    for index in (1..input.len()).rev() {
        input.swap(index, random(seed) as usize % (index + 1));
    }
}

#[test]
fn generated_dags_preserve_every_edge_and_hash_under_input_permutations() {
    let registry = Registry::for_fixture();
    let mut seed = 0xa07_7124;
    for n in 1..=64 {
        let mut ids: Vec<_> = (1..=n).collect();
        shuffle(&mut ids, &mut seed);
        let mut nodes: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(index, &id)| {
                inspect(
                    id,
                    ids[..index]
                        .iter()
                        .filter(|_| random(&mut seed) & 3 == 0)
                        .copied(),
                )
            })
            .collect();
        let first = plan(nodes.clone(), &registry).unwrap();
        let positions: BTreeMap<_, _> = first
            .assessments()
            .iter()
            .enumerate()
            .map(|(index, assessment)| (assessment.node.id, index))
            .collect();
        assert_eq!(positions.len(), n as usize);
        for node in &nodes {
            for id in &node.prerequisites {
                assert!(positions[id] < positions[&node.id]);
            }
        }
        shuffle(&mut nodes, &mut seed);
        let second = plan(nodes, &registry).unwrap();
        assert_eq!(first.hash().unwrap(), second.hash().unwrap());
        assert_eq!(
            canonical_bytes(&first).unwrap(),
            canonical_bytes(&second).unwrap()
        );
    }
}
