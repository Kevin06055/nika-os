use crate::capability::{Capability, CapabilityStatus, Registry};
use crate::fingerprint::Hash;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub type ActionId = u32;
pub type Slot = u16;
pub type Group = u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Tier0,
    Tier1,
    Tier2,
    Tier3,
}

impl Tier {
    /// Only Tier0 changes can be undone at runtime.
    pub fn runtime_reversible(self) -> bool {
        self == Self::Tier0
    }

    /// Tier3 crosses the immutable bootc boundary and stays a recommendation.
    pub fn runtime_allowed(self) -> bool {
        self != Self::Tier3
    }

    pub fn requires_scoped_consent(self) -> bool {
        self == Self::Tier2
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Performance,
    #[default]
    Balanced,
    Battery,
}

/// Closed action protocol. A slot is an integer key in the simulator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Inspect {
        capability: Capability,
    },
    SetFixtureValue {
        slot: Slot,
        expected: Option<i32>,
        value: i32,
        group: Group,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionNode {
    pub id: ActionId,
    pub version: u16,
    pub action: Action,
    pub prerequisites: BTreeSet<ActionId>,
    pub required: bool,
}

impl ActionNode {
    pub fn new(
        id: ActionId,
        action: Action,
        prerequisites: impl IntoIterator<Item = ActionId>,
    ) -> Self {
        Self {
            id,
            version: 1,
            action,
            prerequisites: prerequisites.into_iter().collect(),
            required: true,
        }
    }
}

impl Action {
    pub fn tier(&self) -> Tier {
        Tier::Tier0
    }

    fn required_capability(&self) -> Capability {
        match self {
            Self::Inspect { capability } => *capability,
            Self::SetFixtureValue { .. } => Capability::FixtureStore,
        }
    }

    fn available(&self, registry: &Registry) -> bool {
        match self {
            Self::Inspect { capability } => registry.permits_read(*capability),
            Self::SetFixtureValue { .. } => registry.permits_fixture_write(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Ready,
    CapabilityUnavailable {
        capability: Capability,
        status: CapabilityStatus,
    },
    PrerequisitesSkipped {
        ids: Vec<ActionId>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    ReadOnly,
    FixtureWriteWithReadbackAndRestore,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Assessment {
    pub node: ActionNode,
    pub tier: Tier,
    pub capability: Capability,
    pub effect: Effect,
    pub decision: Decision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plan {
    schema: u16,
    fingerprint: Hash,
    profile: Profile,
    ordered: Vec<Assessment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    DuplicateAction(ActionId),
    UnknownActionVersion {
        id: ActionId,
        version: u16,
    },
    MissingPrerequisite {
        id: ActionId,
        prerequisite: ActionId,
    },
    Cycle(Vec<ActionId>),
    DuplicateSlot(Slot),
    NoncontiguousGroup(Group),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PlanError {}

impl Plan {
    pub fn build(
        fingerprint: Hash,
        profile: Profile,
        nodes: impl IntoIterator<Item = ActionNode>,
        registry: &Registry,
    ) -> Result<Self, PlanError> {
        let mut by_id = BTreeMap::new();
        for node in nodes {
            let id = node.id;
            if node.version != 1 {
                return Err(PlanError::UnknownActionVersion {
                    id,
                    version: node.version,
                });
            }
            if by_id.insert(id, node).is_some() {
                return Err(PlanError::DuplicateAction(id));
            }
        }
        let mut incoming = BTreeMap::new();
        let mut outgoing = BTreeMap::<_, Vec<_>>::new();
        let mut ready = BTreeSet::new();
        for (&id, node) in &by_id {
            incoming.insert(id, node.prerequisites.len());
            if node.prerequisites.is_empty() {
                ready.insert(id);
            }
            for &prerequisite in &node.prerequisites {
                if !by_id.contains_key(&prerequisite) {
                    return Err(PlanError::MissingPrerequisite { id, prerequisite });
                }
                outgoing.entry(prerequisite).or_default().push(id);
            }
        }
        let mut sorted = Vec::new();
        while let Some(id) = ready.pop_first() {
            incoming.remove(&id);
            sorted.push(id);
            for &dependent in outgoing.get(&id).into_iter().flatten() {
                let count = incoming
                    .get_mut(&dependent)
                    .expect("dependent follows prerequisite");
                *count -= 1;
                if *count == 0 {
                    ready.insert(dependent);
                }
            }
        }
        if let Some((&first, _)) = incoming.first_key_value() {
            let mut positions = BTreeMap::new();
            let mut walk = Vec::new();
            let mut id = first;
            loop {
                if let Some(start) = positions.insert(id, walk.len()) {
                    let mut cycle = walk.split_off(start);
                    cycle.push(id);
                    return Err(PlanError::Cycle(cycle));
                }
                walk.push(id);
                id = *by_id[&id]
                    .prerequisites
                    .iter()
                    .find(|id| incoming.contains_key(id))
                    .expect("residual nodes have a residual prerequisite");
            }
        }
        let mut unavailable = BTreeSet::new();
        let mut slots = BTreeSet::new();
        let mut groups = BTreeSet::new();
        let mut last_group = None;
        let mut ordered = Vec::with_capacity(sorted.len());
        for id in sorted {
            let node = by_id.remove(&id).expect("sorted ID came from graph");
            if let Action::SetFixtureValue { slot, group, .. } = node.action {
                if !slots.insert(slot) {
                    return Err(PlanError::DuplicateSlot(slot));
                }
                if last_group != Some(group) && !groups.insert(group) {
                    return Err(PlanError::NoncontiguousGroup(group));
                }
                last_group = Some(group);
            }
            let skipped: Vec<_> = node
                .prerequisites
                .intersection(&unavailable)
                .copied()
                .collect();
            let capability = node.action.required_capability();
            let decision = if !skipped.is_empty() {
                Decision::PrerequisitesSkipped { ids: skipped }
            } else if !node.action.available(registry) {
                Decision::CapabilityUnavailable {
                    capability,
                    status: registry.status(capability),
                }
            } else {
                Decision::Ready
            };
            if decision != Decision::Ready {
                unavailable.insert(id);
            }
            let effect = match node.action {
                Action::Inspect { .. } => Effect::ReadOnly,
                Action::SetFixtureValue { .. } => Effect::FixtureWriteWithReadbackAndRestore,
            };
            ordered.push(Assessment {
                tier: node.action.tier(),
                node,
                capability,
                effect,
                decision,
            });
        }
        Ok(Self {
            schema: 1,
            fingerprint,
            profile,
            ordered,
        })
    }

    pub fn assessments(&self) -> &[Assessment] {
        &self.ordered
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    pub fn hash(&self) -> serde_json::Result<Hash> {
        Hash::of(self)
    }

    pub fn action_set_hash(&self) -> serde_json::Result<Hash> {
        Hash::of(&self.ready().collect::<Vec<_>>())
    }

    pub(crate) fn ready(&self) -> impl Iterator<Item = &ActionNode> {
        self.ordered
            .iter()
            .filter(|entry| entry.decision == Decision::Ready)
            .map(|entry| &entry.node)
    }

    pub(crate) fn executable(&self, registry: &Registry) -> bool {
        self.ordered.iter().all(|entry| match entry.decision {
            Decision::Ready => entry.node.action.available(registry),
            _ => !entry.node.required,
        })
    }
}
