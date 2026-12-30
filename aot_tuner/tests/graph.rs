use aot_tuner::graph::*;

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
