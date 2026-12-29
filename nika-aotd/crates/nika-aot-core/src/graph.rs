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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topological_order_places_dependencies_first() {
        let mut graph = DependencyGraph::new();
        for node in ["profile", "probe", "plan", "apply", "verify"] {
            graph.add_node(node);
        }
        graph.add_dependency("plan", "profile").expect("valid");
        graph.add_dependency("plan", "probe").expect("valid");
        graph.add_dependency("apply", "plan").expect("valid");
        graph.add_dependency("verify", "apply").expect("valid");

        let order = graph.topological_order().expect("acyclic");
        let position = |name: &str| order.iter().position(|n| n == name).expect("present");
        assert!(position("profile") < position("plan"));
        assert!(position("probe") < position("plan"));
        assert!(position("plan") < position("apply"));
        assert!(position("apply") < position("verify"));
        assert!(graph.validate().is_ok());
    }

    #[test]
    fn rejects_cycles_and_missing_nodes() {
        let mut graph = DependencyGraph::new();
        for node in ["a", "b", "c"] {
            graph.add_node(node);
        }
        graph.add_dependency("a", "b").expect("valid");
        graph.add_dependency("b", "c").expect("valid");
        graph.add_dependency("c", "a").expect("valid");
        let err = graph.validate().expect_err("cycle rejected");
        assert!(matches!(err, GraphError::Cycle(_)));
        assert!(err.to_string().contains("cycle"));

        assert_eq!(
            graph.add_dependency("a", "a"),
            Err(GraphError::SelfReference("a".to_string()))
        );
        assert_eq!(
            graph.add_dependency("a", "missing"),
            Err(GraphError::UnknownNode("missing".to_string()))
        );
        assert_eq!(
            graph.add_dependency("missing", "a"),
            Err(GraphError::UnknownNode("missing".to_string()))
        );
    }

    #[test]
    fn resource_graph_reports_conflicts_between_known_resources() {
        let mut graph = ResourceInteractionGraph::default();
        graph.add_resource("gpu");
        graph.add_resource("cpu");
        graph.add_resource("disk");
        graph
            .add_interaction("cpu", "gpu", InteractionKind::Shared)
            .expect("valid");
        graph
            .add_interaction("gpu", "disk", InteractionKind::Contended)
            .expect("valid");
        graph
            .add_interaction("cpu", "disk", InteractionKind::Exclusive)
            .expect("valid");
        assert_eq!(
            graph.interaction("cpu", "gpu"),
            Some(InteractionKind::Shared)
        );
        assert_eq!(
            graph.conflicts(),
            vec![
                ("cpu".to_string(), "disk".to_string()),
                ("disk".to_string(), "gpu".to_string())
            ]
        );
        assert_eq!(
            graph.add_interaction("gpu", "gpu", InteractionKind::Exclusive),
            Err(GraphError::SelfReference("gpu".to_string()))
        );
        assert_eq!(
            graph.add_interaction("gpu", "nic", InteractionKind::Exclusive),
            Err(GraphError::UnknownNode("nic".to_string()))
        );
    }

    #[test]
    fn parameter_graph_detects_conflicting_knob_pairs() {
        let mut graph = ParameterInteractionGraph::default();
        for knob in ["scx_lavd", "scx_bpfland", "governor_powersave", "governor_perf"] {
            graph.add_knob(knob);
        }
        graph
            .add_conflict("scx_lavd", "scx_bpfland", "only one sched_ext scheduler")
            .expect("valid");
        graph
            .add_conflict(
                "governor_powersave",
                "governor_perf",
                "mutually exclusive CPU governors",
            )
            .expect("valid");

        assert!(graph.is_conflicting("scx_lavd", "scx_bpfland"));
        assert!(!graph.is_conflicting("scx_lavd", "governor_perf"));
        assert_eq!(graph.conflicting_pairs().len(), 2);

        let selected = vec![
            "scx_bpfland".to_string(),
            "scx_lavd".to_string(),
            "governor_perf".to_string(),
        ];
        let conflicts = graph.find_conflicts(&selected);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].a, "scx_bpfland");
        assert_eq!(conflicts[0].b, "scx_lavd");
        assert_eq!(
            graph.add_conflict("scx_lavd", "unknown", "x"),
            Err(GraphError::UnknownNode("unknown".to_string()))
        );
    }
}
