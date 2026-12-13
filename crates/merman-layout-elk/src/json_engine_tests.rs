//! Observations pinned for the `elk_layout` JSON transport.

use std::num::NonZeroU64;

use serde_json::Value;

use super::*;

fn node(id: &str, parent: Option<&str>, kind: NodeKind) -> Node {
    Node {
        id: id.into(),
        kind,
        label_text: None,
        container: Default::default(),
        width: 40.0,
        height: 20.0,
        parent: parent.map(str::to_owned),
        direction: None,
        hierarchy_handling: None,
        layer_constraint: None,
        port_alignment: None,
        label: None,
    }
}

/// A root that lays out `DOWN` holds an `UP` container, which holds a second container.
fn nested_direction_graph() -> Graph {
    let mut outer = node("outer", None, NodeKind::Group);
    outer.direction = Some(Direction::Up);
    outer.hierarchy_handling = Some(HierarchyHandling::SeparateChildren);
    Graph {
        id: "root".into(),
        direction: Direction::Down,
        nodes: vec![
            outer,
            node("inner", Some("outer"), NodeKind::Group),
            node("a", Some("inner"), NodeKind::Leaf),
            node("b", Some("inner"), NodeKind::Leaf),
        ],
        edges: vec![Edge {
            id: "a-b".into(),
            source: "a".into(),
            target: "b".into(),
            label: None,
            terminal_labels: Vec::new(),
            minlen: 1,
            inside_self_loops_yo: false,
        }],
        ..Default::default()
    }
}

/// A separately scheduled layered scope keeps Layered's own default direction.
#[test]
fn separate_layered_scope_resolves_its_own_direction() {
    for (direction, expected) in [
        (None, Direction::Right),
        (Some(Direction::Left), Direction::Left),
    ] {
        let mut graph = nested_direction_graph();
        graph.nodes[1].direction = direction;
        let output = layout_json(&graph).unwrap();
        let source = output.nodes.iter().find(|node| node.id == "a").unwrap();
        let target = output.nodes.iter().find(|node| node.id == "b").unwrap();
        assert_eq!(source.x < target.x, expected == Direction::Right);
        assert!((source.y - target.y).abs() < 1e-7);
    }
}

/// An included hierarchy lays the whole subtree out in the outermost scope's direction.
#[test]
fn included_layered_hierarchy_keeps_compound_direction_inheritance() {
    let mut graph = nested_direction_graph();
    graph.nodes[0].hierarchy_handling = Some(HierarchyHandling::IncludeChildren);
    let output = layout_json(&graph).unwrap();
    let source = output.nodes.iter().find(|node| node.id == "a").unwrap();
    let target = output.nodes.iter().find(|node| node.id == "b").unwrap();
    assert!(source.y < target.y);
    assert!((source.x - target.x).abs() < 1e-7);
}

/// A container provider is refused instead of silently laid out as Layered.
#[test]
fn container_provider_is_refused() {
    let mut graph = nested_direction_graph();
    graph.nodes[1].container = ContainerNodeOptions {
        algorithm: Some(Algorithm::MrTree),
        ..Default::default()
    };
    let error = layout_json(&graph).expect_err("container provider");
    assert!(
        matches!(&error, Error::JsonUnsupported(message) if message.contains("MrTree")),
        "{error:?}"
    );
}

/// A measured group title without text still reaches ELK as a placed label.
#[test]
fn measured_group_title_without_text_is_a_placed_label() {
    let mut graph = nested_direction_graph();
    graph.nodes[0].label = Some(Label {
        width: 300.0,
        height: 10.0,
    });
    let request = graph_to_json(&graph, None);
    let outer = request
        .get("children")
        .and_then(Value::as_array)
        .and_then(|children| children.first())
        .expect("outer container");
    let text = outer
        .get("labels")
        .and_then(Value::as_array)
        .and_then(|labels| labels.first())
        .and_then(|label| label.get("text"))
        .and_then(Value::as_str)
        .expect("outer title text");
    assert!(!text.is_empty(), "the measured title keeps label text");
    layout_json(&graph).expect("a measured title lays out");
}

fn leaf(id: &str) -> Node {
    Node {
        id: id.to_owned(),
        kind: NodeKind::Leaf,
        label_text: None,
        container: ContainerNodeOptions::default(),
        width: 100.0,
        height: 40.0,
        parent: None,
        direction: None,
        hierarchy_handling: None,
        layer_constraint: None,
        port_alignment: None,
        label: None,
    }
}

fn two_node_graph() -> Graph {
    Graph {
        id: "root".to_owned(),
        direction: Direction::Down,
        spacing: Spacing::default(),
        options: LayoutOptions::default(),
        nodes: vec![leaf("a"), leaf("b")],
        edges: vec![Edge {
            id: "e".to_owned(),
            source: "a".to_owned(),
            target: "b".to_owned(),
            label: Some(Label {
                width: 30.0,
                height: 14.0,
            }),
            terminal_labels: Vec::new(),
            minlen: 1,
            inside_self_loops_yo: false,
        }],
    }
}

/// A chain of `depth` nested groups with one leaf at the bottom.
fn deep_hierarchy(depth: usize) -> Graph {
    let mut graph = two_node_graph();
    graph.edges.clear();
    let mut nodes = Vec::with_capacity(depth + 1);
    for level in 0..depth {
        let mut group = leaf(&format!("g{level}"));
        group.kind = NodeKind::Group;
        group.parent = (level > 0).then(|| format!("g{}", level - 1));
        nodes.push(group);
    }
    let mut child = leaf("leaf");
    child.parent = Some(format!("g{}", depth - 1));
    nodes.push(child);
    graph.nodes = nodes;
    graph
}

/// A layered layout places the second node below the first and routes one edge between them.
#[test]
fn layered_layout_answers_absolute_geometry() {
    let result = layout_json(&two_node_graph()).expect("layout");
    let a = result.nodes.iter().find(|node| node.id == "a").expect("a");
    let b = result.nodes.iter().find(|node| node.id == "b").expect("b");
    assert!(b.y > a.y, "b sits below a: {b:?} vs {a:?}");
    assert!((a.x - b.x).abs() < 1.0, "one column: {a:?} {b:?}");
    let edge = result.edges.iter().find(|edge| edge.id == "e").expect("e");
    assert!(edge.points.len() >= 2, "route points: {edge:?}");
    let start = edge.points.first().expect("start");
    let end = edge.points.last().expect("end");
    assert!(start.y < end.y, "the route flows down: {edge:?}");
    assert_eq!(edge.labels.len(), 1, "one center label: {edge:?}");
}

/// A container owns its children, and the child center lands inside the container box.
#[test]
fn nested_layout_keeps_children_inside_the_container() {
    let mut graph = two_node_graph();
    graph.nodes[0].kind = NodeKind::Group;
    graph.nodes[1].parent = Some("a".to_owned());
    graph.edges.clear();
    let result = layout_json(&graph).expect("layout");
    let group = result.nodes.iter().find(|node| node.id == "a").expect("a");
    let child = result.nodes.iter().find(|node| node.id == "b").expect("b");
    assert!(group.width >= 100.0 && group.height >= 40.0, "{group:?}");
    assert!(
        child.x > group.x - group.width / 2.0,
        "{child:?} in {group:?}"
    );
}

/// The deepest accepted hierarchy does not overflow a small worker stack.
#[test]
fn deep_hierarchy_layout_is_small_stack_safe() {
    let depth = MAX_HIERARCHY_DEPTH;
    let graph = deep_hierarchy(depth);
    let result = std::thread::Builder::new()
        .name("elk-deep-hierarchy-small-stack".to_owned())
        .stack_size(512 * 1024)
        .spawn(move || layout_json(&graph))
        .unwrap()
        .join()
        .expect("deep hierarchy must not overflow the worker stack")
        .expect("layout");
    assert_eq!(result.nodes.len(), depth + 1);
}

/// A hierarchy past the accepted depth stops before the port walks it.
#[test]
fn deeper_hierarchy_is_rejected() {
    let graph = deep_hierarchy(MAX_HIERARCHY_DEPTH + 1);
    let error = layout_json(&graph).expect_err("too deep");
    assert!(
        matches!(error, Error::JsonTooDeep { limit } if limit == MAX_HIERARCHY_DEPTH),
        "{error:?}"
    );
}

/// A seed of `0` never reaches ELK as an unseeded request.
#[test]
fn zero_seed_resolves_from_the_operation() {
    let mut graph = two_node_graph();
    graph.options.layered.random_seed = 0;
    let seed = NonZeroU64::MIN;
    let request = graph_to_json(&graph, Some(seed));
    let options = request.get("layoutOptions").expect("options");
    assert_eq!(
        options.get("elk.randomSeed").and_then(Value::as_i64),
        Some(1)
    );
}

/// A missing parent is reported like the default engine reports it, not silently dropped.
#[test]
fn missing_parent_is_rejected() {
    let mut graph = two_node_graph();
    graph.nodes[0].parent = Some("ghost".to_owned());
    let error = layout_json(&graph).expect_err("missing parent");
    assert!(
        matches!(
            error,
            Error::SourceImport(merman_elk_layered::ImportError::MissingParent { .. })
        ),
        "{error:?}"
    );
}

/// A parent cycle is rejected instead of answering an empty layout.
#[test]
fn parent_cycle_is_rejected() {
    let mut graph = two_node_graph();
    graph.edges.clear();
    graph.nodes[0].parent = Some("b".to_owned());
    graph.nodes[1].parent = Some("a".to_owned());
    let error = layout_json(&graph).expect_err("parent cycle");
    assert!(
        matches!(
            error,
            Error::SourceImport(merman_elk_layered::ImportError::ParentCycle { .. })
        ),
        "{error:?}"
    );
}

/// Duplicate node ids are rejected before ELK sees two nodes with one id.
#[test]
fn duplicate_node_id_is_rejected() {
    let mut graph = two_node_graph();
    graph.nodes[1].id = "a".to_owned();
    graph.edges.clear();
    let error = layout_json(&graph).expect_err("duplicate id");
    assert!(
        matches!(
            error,
            Error::SourceImport(merman_elk_layered::ImportError::DuplicateNode { .. })
        ),
        "{error:?}"
    );
}

/// A node named like the synthetic root element does not collide with it.
#[test]
fn node_named_root_does_not_collide_with_the_document_root() {
    let mut graph = two_node_graph();
    graph.nodes[0].id = "root".to_owned();
    graph.edges[0].source = "root".to_owned();
    let result = layout_json(&graph).expect("a node named root lays out");
    assert_eq!(result.nodes.len(), 2);
    assert!(result.nodes.iter().any(|node| node.id == "root"));

    graph.nodes[1].parent = Some("root".to_owned());
    graph.nodes[0].kind = NodeKind::Group;
    graph.edges.clear();
    let result = layout_json(&graph).expect("a nested node named root lays out");
    assert_eq!(result.nodes.len(), 2);
}

/// Non-finite and negative dimensions are rejected, not serialised as `null`.
#[test]
fn invalid_dimensions_are_rejected() {
    let mut graph = two_node_graph();
    graph.nodes[0].width = f64::NAN;
    assert!(matches!(layout_json(&graph), Err(Error::NodeSize(_))));

    let mut graph = two_node_graph();
    graph.nodes[0].height = -1.0;
    assert!(matches!(layout_json(&graph), Err(Error::NodeSize(_))));

    let mut graph = two_node_graph();
    graph.edges[0].label = Some(Label {
        width: 10.0,
        height: -5.0,
    });
    assert!(matches!(
        layout_json(&graph),
        Err(Error::InvalidEdgeLabelSize { terminal: None, .. })
    ));
}

/// Every option id this transport emits resolves to exactly one registered ELK option.
#[test]
fn emitted_option_ids_resolve_in_the_port() {
    let mut graph = two_node_graph();
    graph.nodes[0].kind = NodeKind::Group;
    graph.nodes[0].label = Some(Label {
        width: 50.0,
        height: 16.0,
    });
    graph.nodes[0].direction = Some(Direction::Right);
    graph.nodes[0].hierarchy_handling = Some(HierarchyHandling::IncludeChildren);
    graph.nodes[0].layer_constraint = Some(LayerConstraint::First);
    graph.nodes[0].port_alignment = Some(PortAlignment::Center);
    graph.nodes[1].parent = Some("a".to_owned());
    graph.options.layered.force_node_model_order = true;
    graph.options.layered.layering = LayeringStrategy::CoffmanGraham;
    graph.options.layered.layering_layer_bound = 2;
    graph.edges[0].terminal_labels = vec![TerminalLabel {
        key: TerminalLabelKey::EndRight,
        label: Label {
            width: 10.0,
            height: 10.0,
        },
    }];
    graph.edges[0].inside_self_loops_yo = true;
    let request = graph_to_json(&graph, None);
    let mut keys = Vec::new();
    collect_option_keys(&request, &mut keys);
    assert!(!keys.is_empty());
    let known = elk_layout::known_layout_options().expect("registered options");
    let known: Vec<String> = serde_json::from_str::<Value>(&known)
        .expect("option list is JSON")
        .as_array()
        .expect("option list is an array")
        .iter()
        .filter_map(|option| option.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let unresolved: Vec<String> = keys
        .into_iter()
        .filter(|key| {
            let matches = known
                .iter()
                .filter(|id| id.as_str() == key || id.ends_with(&format!(".{key}")))
                .count();
            matches != 1
        })
        .collect();
    assert!(
        unresolved.is_empty(),
        "unresolved ELK option ids: {unresolved:?}"
    );
}

fn collect_option_keys(value: &Value, keys: &mut Vec<String>) {
    if let Some(options) = value.get("layoutOptions").and_then(Value::as_object) {
        keys.extend(options.keys().cloned());
    }
    for slot in ["children", "edges"] {
        if let Some(items) = value.get(slot).and_then(Value::as_array) {
            for item in items {
                collect_option_keys(item, keys);
            }
        }
    }
}

/// A refused charge stops the layout before the port runs.
#[test]
fn a_refused_charge_stops_before_the_port_runs() {
    struct DenyCharge;
    impl WorkControl for DenyCharge {
        fn check(&mut self, _units: usize) -> std::result::Result<(), WorkError> {
            Ok(())
        }
        fn charge(&mut self, _units: usize) -> std::result::Result<(), WorkError> {
            Err(WorkError::Interrupted)
        }
    }
    let error = layout_json_with_work_control(&two_node_graph(), &mut DenyCharge)
        .expect_err("charge refused");
    assert!(matches!(error, Error::Work(_)), "{error:?}");
}
