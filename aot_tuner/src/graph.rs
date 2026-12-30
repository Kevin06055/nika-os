use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    UnknownNode(String),
    SelfReference(String),
    Cycle(Vec<String>),
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownNode(node) => write!(f, "unknown graph node: {node}"),
            Self::SelfReference(node) => write!(f, "node cannot reference itself: {node}"),
            Self::Cycle(nodes) => write!(f, "dependency cycle detected: {}", nodes.join(" -> ")),
        }
    }
}

impl std::error::Error for GraphError {}

#[derive(Debug, Clone, Default)]
pub struct DependencyGraph {
    nodes: BTreeSet<String>,
    prerequisites: BTreeMap<String, BTreeSet<String>>,
}

impl DependencyGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_node(&mut self, id: impl Into<String>) {
        self.nodes.insert(id.into());
    }

    pub fn has_node(&self, id: &str) -> bool {
        self.nodes.contains(id)
    }

    pub fn add_dependency(&mut self, node: &str, depends_on: &str) -> Result<(), GraphError> {
        if node == depends_on {
            return Err(GraphError::SelfReference(node.to_string()));
        }
        if !self.nodes.contains(node) {
            return Err(GraphError::UnknownNode(node.to_string()));
        }
        if !self.nodes.contains(depends_on) {
            return Err(GraphError::UnknownNode(depends_on.to_string()));
        }
        self.prerequisites
            .entry(node.to_string())
            .or_default()
            .insert(depends_on.to_string());
        Ok(())
    }

    pub fn dependencies_of(&self, node: &str) -> Vec<&str> {
        self.prerequisites
            .get(node)
            .map(|set| set.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    pub fn topological_order(&self) -> Result<Vec<String>, GraphError> {
        let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut in_degree: BTreeMap<&str, usize> = BTreeMap::new();

        for node in &self.nodes {
            in_degree.insert(node.as_str(), 0);
            dependents.entry(node.as_str()).or_default();
        }
        for (node, deps) in &self.prerequisites {
            in_degree.insert(node.as_str(), deps.len());
            for dep in deps {
                dependents
                    .entry(dep.as_str())
                    .or_default()
                    .push(node.as_str());
            }
        }

        let mut ready: BTreeSet<&str> = in_degree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(node, _)| *node)
            .collect();
        let mut order = Vec::with_capacity(self.nodes.len());

        while let Some(node) = ready.iter().next().copied() {
            ready.remove(node);
            order.push(node.to_string());
            if let Some(children) = dependents.get(node) {
                for child in children {
                    if let Some(degree) = in_degree.get_mut(child) {
                        *degree = degree.saturating_sub(1);
                        if *degree == 0 {
                            ready.insert(child);
                        }
                    }
                }
            }
        }

        if order.len() != self.nodes.len() {
            let mut remaining: Vec<String> = in_degree
                .iter()
                .filter(|(_, degree)| **degree > 0)
                .map(|(node, _)| (*node).to_string())
                .collect();
            remaining.sort();
            return Err(GraphError::Cycle(remaining));
        }
        Ok(order)
    }

    pub fn validate(&self) -> Result<(), GraphError> {
        self.topological_order().map(|_| ())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionKind {
    Shared,
    Contended,
    Exclusive,
}

impl InteractionKind {
    pub fn is_conflict(self) -> bool {
        !matches!(self, Self::Shared)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ResourceInteractionGraph {
    nodes: BTreeSet<String>,
    edges: BTreeMap<(String, String), InteractionKind>,
}

impl ResourceInteractionGraph {
    pub fn add_resource(&mut self, id: impl Into<String>) {
        self.nodes.insert(id.into());
    }

    pub fn add_interaction(
        &mut self,
        a: &str,
        b: &str,
        kind: InteractionKind,
    ) -> Result<(), GraphError> {
        if a == b {
            return Err(GraphError::SelfReference(a.to_string()));
        }
        if !self.nodes.contains(a) {
            return Err(GraphError::UnknownNode(a.to_string()));
        }
        if !self.nodes.contains(b) {
            return Err(GraphError::UnknownNode(b.to_string()));
        }
        let key = if a < b {
            (a.to_string(), b.to_string())
        } else {
            (b.to_string(), a.to_string())
        };
        self.edges.insert(key, kind);
        Ok(())
    }

    pub fn interaction(&self, a: &str, b: &str) -> Option<InteractionKind> {
        let key = if a < b {
            (a.to_string(), b.to_string())
        } else {
            (b.to_string(), a.to_string())
        };
        self.edges.get(&key).copied()
    }

    pub fn conflicts(&self) -> Vec<(String, String)> {
        self.edges
            .iter()
            .filter(|(_, kind)| kind.is_conflict())
            .map(|((a, b), _)| (a.clone(), b.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnobConflict {
    pub a: String,
    pub b: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct ParameterInteractionGraph {
    knobs: BTreeSet<String>,
    conflicts: BTreeMap<(String, String), String>,
}

impl ParameterInteractionGraph {
    pub fn add_knob(&mut self, id: impl Into<String>) {
        self.knobs.insert(id.into());
    }

    pub fn add_conflict(&mut self, a: &str, b: &str, reason: &str) -> Result<(), GraphError> {
        if a == b {
            return Err(GraphError::SelfReference(a.to_string()));
        }
        if !self.knobs.contains(a) {
            return Err(GraphError::UnknownNode(a.to_string()));
        }
        if !self.knobs.contains(b) {
            return Err(GraphError::UnknownNode(b.to_string()));
        }
        let key = if a < b {
            (a.to_string(), b.to_string())
        } else {
            (b.to_string(), a.to_string())
        };
        self.conflicts.insert(key, reason.to_string());
        Ok(())
    }

    pub fn is_conflicting(&self, a: &str, b: &str) -> bool {
        self.conflict_reason(a, b).is_some()
    }

    pub fn conflict_reason(&self, a: &str, b: &str) -> Option<&str> {
        let key = if a < b {
            (a.to_string(), b.to_string())
        } else {
            (b.to_string(), a.to_string())
        };
        self.conflicts.get(&key).map(String::as_str)
    }

    pub fn conflicting_pairs(&self) -> Vec<KnobConflict> {
        self.conflicts
            .iter()
            .map(|((a, b), reason)| KnobConflict {
                a: a.clone(),
                b: b.clone(),
                reason: reason.clone(),
            })
            .collect()
    }

    pub fn find_conflicts(&self, selected: &[String]) -> Vec<KnobConflict> {
        let selected: BTreeSet<&str> = selected.iter().map(String::as_str).collect();
        self.conflicting_pairs()
            .into_iter()
            .filter(|pair| selected.contains(pair.a.as_str()) && selected.contains(pair.b.as_str()))
            .collect()
    }
}
