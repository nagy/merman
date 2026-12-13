//! ELK JSON transport, the alternate engine behind the `elk-json` feature.
//!
//! `elk_layout` is a pure-Rust port of Eclipse ELK whose crates ship
//! `EPL-2.0 OR GPL-3.0-or-later`, so a GPL-3.0 or AGPL-3.0 consumer takes the GPL arm
//! (GPL-3.0 section 13). The source-backed `merman-elk-layered` engine stays the default and
//! keeps its per-phase work charging.
//!
//! The transport is the ELK JSON document that `elkjs` reads: [`graph_to_json`] writes it,
//! `elk_layout::layout_value` lays it out, and [`json_to_layout_result`] reads absolute geometry
//! back.
//!
//! One budget caveat: `elk_layout` lays a graph out in one call and offers no interruption hook,
//! so a [`WorkControl`] admits and charges the estimate once, before that call, and never inside
//! it. A `max_layout_work_units` ceiling calibrated on the default engine does not bound this
//! engine's real cost.
//!
//! Known divergences from the default engine:
//!
//! - The four Mermaid terminal labels collapse onto ELK's `TAIL` and `HEAD` placements, so a
//!   left/right pair stacks vertically instead of splitting.
//! - ELK applies a container algorithm only at the root. A container that selects another
//!   provider returns [`Error::JsonUnsupported`].
//! - A measured container title reaches ELK as a plain node label without `nodeSize` constraints,
//!   so titled containers size differently from the default engine. The Mermaid spacing option
//!   set (`spacing.baseValue`, `spacing.portsSurrounding`, `spacing.edgeNode`, `spacing.edgeLabel`,
//!   `spacing.labelNode`, `spacing.portPort`) is not forwarded.

use std::{collections::HashMap, num::NonZeroU64};

use serde_json::{Map, Value, json};

use crate::{
    Algorithm, CycleBreakingStrategy, Direction, Edge, EdgeLabelLayout, EdgeLayout, EdgeRouting,
    Error, Graph, HierarchyHandling, LayerConstraint, LayeringStrategy, LayoutResult,
    ModelOrderStrategy, Node, NodeKind, NodeLayout, NodePlacementAlignment, NodePlacementStrategy,
    Point, PortAlignment, Result, SelfLoopDistributionStrategy, SelfLoopOrderingStrategy,
    TerminalLabelKey, WorkControl, WorkError,
};

/// The slack one layout charges on top of its node and edge count.
const LOAD_WORK_SCALE: usize = 8;

/// The text a node or edge label carries into ELK.
///
/// Merman measures every label itself and paints it from its own model, so this text never
/// reaches the picture; the measured width and height drive placement.
const LABEL_PLACEHOLDER: &str = " ";

/// The ELK root element id. The JSON reader treats a document without one as this id.
const ROOT_ELEMENT_ID: &str = "\u{0}merman-root";

/// Lays `graph` out through the ELK JSON transport with no work budget.
///
/// A `randomSeed` of `0` in `LayeredOptions` resolves to `1`, because a seedless layout would
/// read ambient randomness.
///
/// # Errors
///
/// Returns [`Error`] when ELK rejects the document, the port cannot express the graph, or the
/// hierarchy nests deeper than [`MAX_HIERARCHY_DEPTH`].
pub fn layout_json(graph: &Graph) -> Result<LayoutResult> {
    layout_json_with_work_control(graph, &mut crate::NoopWorkControl)
}

/// Lays `graph` out through the ELK JSON transport with a work budget.
///
/// # Errors
///
/// Returns [`Error::JsonProvider`] on an ELK failure and [`Error::Work`] when the budget stops
/// the layout.
pub fn layout_json_with_work_control(
    graph: &Graph,
    work_control: &mut dyn WorkControl,
) -> Result<LayoutResult> {
    layout_json_with_seed_and_work_control(graph, None, work_control)
}

/// Lays `graph` out through the ELK JSON transport with an operation seed.
///
/// # Errors
///
/// Returns [`Error::JsonProvider`] on an ELK failure.
pub fn layout_json_with_operation_seed(graph: &Graph, seed: NonZeroU64) -> Result<LayoutResult> {
    layout_json_with_seed_and_work_control(graph, Some(seed), &mut crate::NoopWorkControl)
}

/// Lays `graph` out through the ELK JSON transport with an operation seed and work budget.
///
/// # Errors
///
/// Returns [`Error::JsonProvider`] on an ELK failure and [`Error::Work`] when the budget stops
/// the layout.
pub fn layout_json_with_operation_seed_and_work_control(
    graph: &Graph,
    seed: NonZeroU64,
    work_control: &mut dyn WorkControl,
) -> Result<LayoutResult> {
    layout_json_with_seed_and_work_control(graph, Some(seed), work_control)
}

fn layout_json_with_seed_and_work_control(
    graph: &Graph,
    seed: Option<NonZeroU64>,
    work_control: &mut dyn WorkControl,
) -> Result<LayoutResult> {
    check_graph(graph)?;
    let estimate = estimate_work(graph)?;
    work_control.check(estimate)?;
    work_control.charge(estimate)?;
    let request = graph_to_json(graph, seed);
    let answer = elk_layout::layout_value(request, "{}")
        .map_err(|error| Error::JsonProvider(error.to_string()))?;
    Ok(json_to_layout_result(&answer))
}

/// The deepest container nesting this adapter accepts.
///
/// `elk_layout` walks a nested hierarchy recursively, so a deeper document would exhaust a small
/// caller stack inside the third-party port instead of returning an error here.
pub const MAX_HIERARCHY_DEPTH: usize = 64;

/// Validates one graph before it reaches `elk_layout`.
fn check_graph(graph: &Graph) -> Result<()> {
    check_geometry(graph)?;
    check_hierarchy(graph)
}

fn check_geometry(graph: &Graph) -> Result<()> {
    for node in &graph.nodes {
        let sized = is_finite_non_negative(node.width) && is_finite_non_negative(node.height);
        let titled = node.kind != NodeKind::Group
            || node.label.is_none_or(|label| {
                is_finite_non_negative(label.width) && is_finite_non_negative(label.height)
            });
        if !sized || !titled {
            return Err(merman_elk_layered::NodeSizeError.into());
        }
        if let Some(algorithm) = node.container.algorithm
            && !matches!(algorithm, Algorithm::Layered)
        {
            return Err(Error::JsonUnsupported(format!(
                "container `{}` selects the {algorithm:?} provider; the JSON transport applies container algorithms only at the root",
                node.id
            )));
        }
    }
    for edge in &graph.edges {
        if let Some(label) = edge.label
            && !(is_finite_non_negative(label.width) && is_finite_non_negative(label.height))
        {
            return Err(Error::InvalidEdgeLabelSize {
                edge_id: edge.id.clone(),
                terminal: None,
            });
        }
        for terminal in &edge.terminal_labels {
            let label = terminal.label;
            if !(is_finite_non_negative(label.width) && is_finite_non_negative(label.height)) {
                return Err(Error::InvalidEdgeLabelSize {
                    edge_id: edge.id.clone(),
                    terminal: Some(terminal.key),
                });
            }
        }
    }
    Ok(())
}

const fn is_finite_non_negative(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

/// Rejects duplicate ids, missing parents, parent cycles, and hierarchies that are too deep.
fn check_hierarchy(graph: &Graph) -> Result<()> {
    let count = graph.nodes.len();
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(count);
    for (index, node) in graph.nodes.iter().enumerate() {
        if by_id.insert(node.id.as_str(), index).is_some() {
            return Err(Error::SourceImport(
                merman_elk_layered::ImportError::DuplicateNode {
                    id: node.id.clone(),
                },
            ));
        }
    }
    let mut parent: Vec<Option<usize>> = vec![None; count];
    for (index, node) in graph.nodes.iter().enumerate() {
        let Some(parent_id) = node.parent.as_deref() else {
            continue;
        };
        let Some(&parent_index) = by_id.get(parent_id) else {
            return Err(Error::SourceImport(
                merman_elk_layered::ImportError::MissingParent {
                    node_id: node.id.clone(),
                    parent_id: parent_id.to_owned(),
                },
            ));
        };
        parent[index] = Some(parent_index);
    }
    let mut state = vec![0_u8; count];
    let mut depth = vec![0_usize; count];
    for start in 0..count {
        if state[start] == 2 {
            continue;
        }
        let mut chain = Vec::new();
        let mut current = Some(start);
        let mut base = 0;
        while let Some(index) = current {
            if state[index] == 2 {
                base = depth[index] + 1;
                break;
            }
            if state[index] == 1 {
                return Err(Error::SourceImport(
                    merman_elk_layered::ImportError::ParentCycle {
                        node_id: graph.nodes[index].id.clone(),
                    },
                ));
            }
            state[index] = 1;
            chain.push(index);
            current = parent[index];
        }
        for (offset, &index) in chain.iter().rev().enumerate() {
            depth[index] = base + offset;
            state[index] = 2;
        }
    }
    match depth.into_iter().max() {
        Some(value) if value > MAX_HIERARCHY_DEPTH => Err(Error::JsonTooDeep {
            limit: MAX_HIERARCHY_DEPTH,
        }),
        _ => Ok(()),
    }
}

/// The work estimate of one graph: every node and edge, scaled up by [`LOAD_WORK_SCALE`].
fn estimate_work(graph: &Graph) -> Result<usize> {
    graph
        .nodes
        .len()
        .checked_add(graph.edges.len())
        .and_then(|total| total.checked_mul(LOAD_WORK_SCALE))
        .ok_or(Error::Work(WorkError::ArithmeticOverflow))
}

/// Write the ELK JSON document for `graph`.
///
/// The model names a parent per node, so the walk nests the flat list into `children` and hangs
/// every edge off the root: ELK then picks the nearest common container itself.
#[must_use]
pub fn graph_to_json(graph: &Graph, seed: Option<NonZeroU64>) -> Value {
    let root_id = root_element_id(graph);
    let children_by_parent = children_by_parent(graph);
    let mut object = Map::new();
    object.insert("id".into(), Value::String(root_id.clone()));
    object.insert(
        "layoutOptions".into(),
        Value::Object(root_options(graph, seed)),
    );
    let children = children_to_json(graph, &children_by_parent);
    if !children.is_empty() {
        object.insert("children".into(), Value::Array(children));
    }
    let edges = graph.edges.iter().map(edge_to_json).collect::<Vec<_>>();
    if !edges.is_empty() {
        object.insert("edges".into(), Value::Array(edges));
    }
    Value::Object(object)
}

/// The root element id, extended until it names no node.
fn root_element_id(graph: &Graph) -> String {
    let mut id = ROOT_ELEMENT_ID.to_owned();
    while graph.nodes.iter().any(|node| node.id == id) {
        id.push('_');
    }
    id
}

/// Group the node indices of `graph` by their parent id.
fn children_by_parent(graph: &Graph) -> HashMap<Option<&str>, Vec<usize>> {
    let mut map: HashMap<Option<&str>, Vec<usize>> = HashMap::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        map.entry(node.parent.as_deref()).or_default().push(index);
    }
    map
}

/// Nest every node under its parent without recursion.
///
/// A hierarchy deeper than a few dozen levels would exhaust a small worker stack if the walk
/// recursed, so this visits each node twice: once to reach its children, once to assemble it
/// after them.
fn children_to_json(
    graph: &Graph,
    children_by_parent: &HashMap<Option<&str>, Vec<usize>>,
) -> Vec<Value> {
    let mut built: Vec<Option<Value>> = graph.nodes.iter().map(|_| None).collect();
    let mut visiting = vec![false; graph.nodes.len()];
    let roots = children_by_parent.get(&None).cloned().unwrap_or_default();
    for &root in &roots {
        let mut pending = vec![(root, false)];
        while let Some((index, expanded)) = pending.pop() {
            if built[index].is_some() {
                continue;
            }
            if !expanded {
                if visiting[index] {
                    continue;
                }
                visiting[index] = true;
                pending.push((index, true));
                let children = child_indices(children_by_parent, &graph.nodes[index].id);
                for child in children.into_iter().rev() {
                    pending.push((child, false));
                }
                continue;
            }
            let children = child_indices(children_by_parent, &graph.nodes[index].id)
                .into_iter()
                .filter_map(|child| built[child].take())
                .collect();
            built[index] = Some(node_to_json(graph, children_by_parent, index, children));
        }
    }
    roots
        .into_iter()
        .filter_map(|root| built[root].take())
        .collect()
}

fn child_indices(children_by_parent: &HashMap<Option<&str>, Vec<usize>>, id: &str) -> Vec<usize> {
    children_by_parent
        .get(&Some(id))
        .cloned()
        .unwrap_or_default()
}

fn node_has_children(children_by_parent: &HashMap<Option<&str>, Vec<usize>>, id: &str) -> bool {
    children_by_parent
        .get(&Some(id))
        .is_some_and(|children| !children.is_empty())
}

fn node_to_json(
    graph: &Graph,
    children_by_parent: &HashMap<Option<&str>, Vec<usize>>,
    index: usize,
    children: Vec<Value>,
) -> Value {
    let node = &graph.nodes[index];
    let has_children = node_has_children(children_by_parent, &node.id);
    let mut object = Map::new();
    object.insert("id".into(), Value::String(node.id.clone()));
    if !has_children {
        object.insert("width".into(), Value::from(node.width));
        object.insert("height".into(), Value::from(node.height));
    }
    if has_children {
        object.insert("children".into(), Value::Array(children));
    }
    if let Some(label) = node.label.filter(|_| node.kind == NodeKind::Group) {
        object.insert(
            "labels".into(),
            Value::Array(vec![json!({
                "id": format!("{}__title", node.id),
                // A measured title without text still keeps non-empty label text.
                "text": node
                    .label_text
                    .clone()
                    .unwrap_or_else(|| LABEL_PLACEHOLDER.to_owned()),
                "width": label.width,
                "height": label.height,
                "layoutOptions": { "elk.nodeLabels.placement": "[H_LEFT, V_TOP, INSIDE]" },
            })]),
        );
    }
    let options = node_options(graph, node, has_children);
    if !options.is_empty() {
        object.insert("layoutOptions".into(), Value::Object(options));
    }
    Value::Object(object)
}

fn node_options(graph: &Graph, node: &Node, has_children: bool) -> Map<String, Value> {
    let mut options = Map::new();
    if let Some(direction) = node.direction {
        options.insert(
            "elk.direction".into(),
            Value::String(direction_name(direction).into()),
        );
    }
    if let Some(handling) = node.hierarchy_handling {
        options.insert(
            "elk.hierarchyHandling".into(),
            Value::String(hierarchy_name(handling).into()),
        );
    }
    if let Some(algorithm) = node.container.algorithm {
        options.insert(
            "elk.algorithm".into(),
            Value::String(algorithm_name(algorithm).into()),
        );
    }
    if let Some(constraint) = node.layer_constraint {
        options.insert(
            "elk.alg.layered.layering.layerConstraint".into(),
            Value::String(layer_constraint_name(constraint).into()),
        );
    }
    if let Some(alignment) = node.port_alignment {
        options.insert(
            "elk.portAlignment.default".into(),
            Value::String(port_alignment_name(alignment).into()),
        );
    }
    if has_children {
        options.insert(
            "elk.padding".into(),
            Value::String(padding_string(container_padding(graph, node))),
        );
        options.insert(
            "elk.spacing.nodeNode".into(),
            Value::from(graph.spacing.node_node),
        );
        options.insert(
            "elk.alg.layered.spacing.nodeNodeBetweenLayers".into(),
            Value::from(graph.spacing.layer_layer),
        );
    }
    options
}

/// The container padding a group asks for, with the title band added on top.
fn container_padding(graph: &Graph, node: &Node) -> [f64; 4] {
    let spacing = graph.spacing;
    let mut top = spacing.group_padding_y;
    if let Some(label) = node.label.filter(|_| node.kind == NodeKind::Group) {
        top += label.height + spacing.group_label_gap;
    }
    [
        top,
        spacing.group_padding_x,
        spacing.group_padding_y,
        spacing.group_padding_x,
    ]
}

fn padding_string([top, left, bottom, right]: [f64; 4]) -> String {
    format!("[top={top},left={left},bottom={bottom},right={right}]")
}

fn root_options(graph: &Graph, seed: Option<NonZeroU64>) -> Map<String, Value> {
    let mut options = Map::new();
    let layered = &graph.options.layered;
    let spacing = graph.spacing;
    options.insert(
        "elk.algorithm".into(),
        Value::String(algorithm_name(graph.options.algorithm).into()),
    );
    options.insert(
        "elk.direction".into(),
        Value::String(direction_name(graph.direction).into()),
    );
    options.insert(
        "elk.edgeRouting".into(),
        Value::String(edge_routing_name(layered.edge_routing).into()),
    );
    options.insert(
        "elk.hierarchyHandling".into(),
        Value::String(hierarchy_name(layered.hierarchy_handling).into()),
    );
    let random_seed = if layered.random_seed == 0 {
        seed.map_or(1, |seed| seed.get().min(i64::MAX as u64) as i64)
    } else {
        i64::from(layered.random_seed)
    };
    options.insert("elk.randomSeed".into(), Value::from(random_seed));
    options.insert(
        "elk.spacing.nodeNode".into(),
        Value::from(spacing.node_node),
    );
    options.insert(
        "elk.alg.layered.spacing.nodeNodeBetweenLayers".into(),
        Value::from(spacing.layer_layer),
    );
    options.insert(
        "elk.alg.layered.cycleBreaking.strategy".into(),
        Value::String(cycle_breaking_name(layered.cycle_breaking).into()),
    );
    options.insert(
        "elk.alg.layered.layering.strategy".into(),
        Value::String(layering_name(layered.layering).into()),
    );
    options.insert(
        "elk.alg.layered.nodePlacement.strategy".into(),
        Value::String(node_placement_name(layered.node_placement).into()),
    );
    options.insert(
        "elk.alg.layered.nodePlacement.bk.fixedAlignment".into(),
        Value::String(node_placement_alignment_name(layered.node_placement_alignment).into()),
    );
    options.insert(
        "elk.alg.layered.considerModelOrder.strategy".into(),
        Value::String(
            if layered.consider_model_order {
                model_order_name(layered.model_order)
            } else {
                "NONE"
            }
            .to_owned(),
        ),
    );
    options.insert(
        "elk.alg.layered.mergeEdges".into(),
        Value::Bool(layered.merge_edges),
    );
    options.insert(
        "elk.alg.layered.mergeHierarchyEdges".into(),
        Value::Bool(layered.merge_hierarchy_edges),
    );
    options.insert(
        "elk.alg.layered.unnecessaryBendpoints".into(),
        Value::Bool(layered.unnecessary_bendpoints),
    );
    options.insert(
        "elk.insideSelfLoops.activate".into(),
        Value::Bool(layered.inside_self_loops_activate),
    );
    options.insert(
        "elk.alg.layered.edgeRouting.selfLoopDistribution".into(),
        Value::String(self_loop_distribution_name(layered.self_loop_distribution).into()),
    );
    options.insert(
        "elk.alg.layered.edgeRouting.selfLoopOrdering".into(),
        Value::String(self_loop_ordering_name(layered.self_loop_ordering).into()),
    );
    options.insert(
        "elk.alg.layered.crossingMinimization.forceNodeModelOrder".into(),
        Value::Bool(layered.force_node_model_order),
    );
    if matches!(layered.layering, LayeringStrategy::CoffmanGraham)
        && layered.layering_layer_bound > 0
    {
        options.insert(
            "elk.alg.layered.layering.coffmanGraham.layerBound".into(),
            Value::from(i64::from(layered.layering_layer_bound)),
        );
    }
    options
}

fn label_key_suffix(key: TerminalLabelKey) -> &'static str {
    match key {
        TerminalLabelKey::StartLeft => "sl",
        TerminalLabelKey::StartRight => "sr",
        TerminalLabelKey::EndLeft => "el",
        TerminalLabelKey::EndRight => "er",
    }
}

fn edge_to_json(edge: &Edge) -> Value {
    let mut labels = Vec::new();
    if let Some(label) = edge.label {
        labels.push(json!({
            "id": format!("{}__c", edge.id),
            "text": LABEL_PLACEHOLDER,
            "width": label.width,
            "height": label.height,
            "layoutOptions": { "elk.edgeLabels.placement": "CENTER" },
        }));
    }
    for terminal in &edge.terminal_labels {
        let placement = if terminal.key.at_start() {
            "TAIL"
        } else {
            "HEAD"
        };
        labels.push(json!({
            "id": format!("{}__{}", edge.id, label_key_suffix(terminal.key)),
            "text": LABEL_PLACEHOLDER,
            "width": terminal.label.width,
            "height": terminal.label.height,
            "layoutOptions": {
                "elk.edgeLabels.placement": placement,
                "elk.edgeLabels.inline": false,
            },
        }));
    }
    let mut object = Map::new();
    object.insert("id".into(), Value::String(edge.id.clone()));
    object.insert(
        "sources".into(),
        Value::Array(vec![Value::String(edge.source.clone())]),
    );
    object.insert(
        "targets".into(),
        Value::Array(vec![Value::String(edge.target.clone())]),
    );
    if !labels.is_empty() {
        object.insert("labels".into(), Value::Array(labels));
    }
    if edge.inside_self_loops_yo {
        object.insert(
            "layoutOptions".into(),
            json!({ "elk.insideSelfLoops.yo": true }),
        );
    }
    Value::Object(object)
}

/// Reads ELK's answer into absolute geometry.
#[must_use]
pub fn json_to_layout_result(value: &Value) -> LayoutResult {
    let mut result = LayoutResult::default();
    let mut origins: HashMap<String, Point> = HashMap::new();
    let root_id = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(ROOT_ELEMENT_ID)
        .to_owned();
    origins.insert(root_id.clone(), Point { x: 0.0, y: 0.0 });
    collect_nodes(value, &root_id, &mut result, &mut origins);
    collect_edges(value, &root_id, &origins, &mut result);
    result
}

fn point_at(value: &Value, key: &str) -> Option<Point> {
    let point = value.get(key)?;
    Some(Point {
        x: point.get("x").and_then(Value::as_f64)?,
        y: point.get("y").and_then(Value::as_f64)?,
    })
}

/// Walk every container once, keeping preorder output and absolute origins.
///
/// The walk holds its own stack: an answered hierarchy can be as deep as the request, and
/// recursion there would let one document exhaust a small worker stack.
fn collect_nodes(
    scope: &Value,
    scope_id: &str,
    result: &mut LayoutResult,
    origins: &mut HashMap<String, Point>,
) {
    let mut pending: Vec<(&Value, Point, String)> = Vec::new();
    let zero = Point { x: 0.0, y: 0.0 };
    for child in children_of(scope).iter().rev() {
        pending.push((child, zero, scope_id.to_owned()));
    }
    while let Some((child, origin, _)) = pending.pop() {
        let Some(id) = child.get("id").and_then(Value::as_str) else {
            continue;
        };
        let width = child.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        let height = child.get("height").and_then(Value::as_f64).unwrap_or(0.0);
        let left = origin.x + child.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let top = origin.y + child.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        origins.insert(id.to_owned(), Point { x: left, y: top });
        result.nodes.push(NodeLayout {
            id: id.to_owned(),
            x: left + width / 2.0,
            y: top + height / 2.0,
            width,
            height,
        });
        let child_origin = Point { x: left, y: top };
        for grandchild in children_of(child).iter().rev() {
            pending.push((grandchild, child_origin, id.to_owned()));
        }
    }
}

fn children_of(scope: &Value) -> &[Value] {
    scope
        .get("children")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn collect_scope_edges(
    scope: &Value,
    scope_id: &str,
    origins: &HashMap<String, Point>,
    result: &mut LayoutResult,
) {
    if let Some(edges) = scope.get("edges").and_then(Value::as_array) {
        for edge in edges {
            let Some(id) = edge.get("id").and_then(Value::as_str) else {
                continue;
            };
            let container = edge
                .get("container")
                .and_then(Value::as_str)
                .unwrap_or(scope_id);
            let offset = origins
                .get(container)
                .copied()
                .unwrap_or(Point { x: 0.0, y: 0.0 });
            let mut points = Vec::new();
            if let Some(sections) = edge.get("sections").and_then(Value::as_array) {
                for section in sections {
                    if let Some(start) = point_at(section, "startPoint") {
                        push_point(&mut points, translate(start, offset));
                    }
                    if let Some(bends) = section.get("bendPoints").and_then(Value::as_array) {
                        for bend in bends {
                            if let (Some(x), Some(y)) = (
                                bend.get("x").and_then(Value::as_f64),
                                bend.get("y").and_then(Value::as_f64),
                            ) {
                                push_point(
                                    &mut points,
                                    Point {
                                        x: x + offset.x,
                                        y: y + offset.y,
                                    },
                                );
                            }
                        }
                    }
                    if let Some(end) = point_at(section, "endPoint") {
                        push_point(&mut points, translate(end, offset));
                    }
                }
            }
            let mut labels = Vec::new();
            if let Some(edge_labels) = edge.get("labels").and_then(Value::as_array) {
                for label in edge_labels {
                    let Some(label_id) = label.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(suffix) = label_id.rsplit("__").next() else {
                        continue;
                    };
                    let Some(terminal) = terminal_from_suffix(suffix) else {
                        continue;
                    };
                    let Some(x) = label.get("x").and_then(Value::as_f64) else {
                        continue;
                    };
                    let Some(y) = label.get("y").and_then(Value::as_f64) else {
                        continue;
                    };
                    labels.push(EdgeLabelLayout {
                        terminal,
                        x: x + offset.x,
                        y: y + offset.y,
                        width: label.get("width").and_then(Value::as_f64).unwrap_or(0.0),
                        height: label.get("height").and_then(Value::as_f64).unwrap_or(0.0),
                    });
                }
            }
            result.edges.push(EdgeLayout {
                id: id.to_owned(),
                points,
                labels,
            });
        }
    }
}

/// Visit every container's edges with an explicit stack for the same reason as [`collect_nodes`].
fn collect_edges(
    scope: &Value,
    scope_id: &str,
    origins: &HashMap<String, Point>,
    result: &mut LayoutResult,
) {
    let mut pending: Vec<(&Value, String)> = vec![(scope, scope_id.to_owned())];
    while let Some((current, current_id)) = pending.pop() {
        collect_scope_edges(current, &current_id, origins, result);
        for child in children_of(current).iter().rev() {
            if let Some(id) = child.get("id").and_then(Value::as_str) {
                pending.push((child, id.to_owned()));
            }
        }
    }
}

fn terminal_from_suffix(suffix: &str) -> Option<Option<TerminalLabelKey>> {
    match suffix {
        "c" => Some(None),
        other => TerminalLabelKey::ALL
            .into_iter()
            .find(|key| label_key_suffix(*key) == other)
            .map(Some),
    }
}

fn translate(point: Point, offset: Point) -> Point {
    Point {
        x: point.x + offset.x,
        y: point.y + offset.y,
    }
}

fn push_point(points: &mut Vec<Point>, point: Point) {
    if points.last() != Some(&point) {
        points.push(point);
    }
}

fn algorithm_name(algorithm: Algorithm) -> &'static str {
    match algorithm {
        Algorithm::Layered => "layered",
        Algorithm::Box => "box",
        Algorithm::Rectpacking => "rectpacking",
        Algorithm::Force => "force",
        Algorithm::Stress => "stress",
        Algorithm::MrTree => "mrtree",
        Algorithm::Radial => "radial",
        Algorithm::SporeOverlap => "sporeOverlap",
    }
}

const fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Left => "LEFT",
        Direction::Right => "RIGHT",
        Direction::Up => "UP",
        Direction::Down => "DOWN",
    }
}

const fn edge_routing_name(edge_routing: EdgeRouting) -> &'static str {
    match edge_routing {
        EdgeRouting::Orthogonal => "ORTHOGONAL",
        EdgeRouting::Polyline => "POLYLINE",
    }
}

const fn hierarchy_name(hierarchy: HierarchyHandling) -> &'static str {
    match hierarchy {
        HierarchyHandling::IncludeChildren => "INCLUDE_CHILDREN",
        HierarchyHandling::SeparateChildren => "SEPARATE_CHILDREN",
    }
}

const fn cycle_breaking_name(strategy: CycleBreakingStrategy) -> &'static str {
    match strategy {
        CycleBreakingStrategy::ModelOrder => "MODEL_ORDER",
        CycleBreakingStrategy::Greedy => "GREEDY",
        CycleBreakingStrategy::DepthFirst => "DEPTH_FIRST",
        CycleBreakingStrategy::Interactive => "INTERACTIVE",
        CycleBreakingStrategy::GreedyModelOrder => "GREEDY_MODEL_ORDER",
    }
}

const fn layering_name(strategy: LayeringStrategy) -> &'static str {
    match strategy {
        LayeringStrategy::NetworkSimplex => "NETWORK_SIMPLEX",
        LayeringStrategy::LongestPath => "LONGEST_PATH",
        LayeringStrategy::LongestPathSource => "LONGEST_PATH_SOURCE",
        LayeringStrategy::CoffmanGraham => "COFFMAN_GRAHAM",
        LayeringStrategy::MinWidth => "MIN_WIDTH",
        LayeringStrategy::StretchWidth => "STRETCH_WIDTH",
        LayeringStrategy::Interactive => "INTERACTIVE",
    }
}

const fn node_placement_name(strategy: NodePlacementStrategy) -> &'static str {
    match strategy {
        NodePlacementStrategy::Simple => "SIMPLE",
        NodePlacementStrategy::Interactive => "INTERACTIVE",
        NodePlacementStrategy::NetworkSimplex => "NETWORK_SIMPLEX",
        NodePlacementStrategy::LinearSegments => "LINEAR_SEGMENTS",
        NodePlacementStrategy::BrandesKoepf => "BRANDES_KOEPF",
    }
}

const fn node_placement_alignment_name(alignment: NodePlacementAlignment) -> &'static str {
    match alignment {
        NodePlacementAlignment::None => "NONE",
        NodePlacementAlignment::LeftUp => "LEFTUP",
        NodePlacementAlignment::RightUp => "RIGHTUP",
        NodePlacementAlignment::LeftDown => "LEFTDOWN",
        NodePlacementAlignment::RightDown => "RIGHTDOWN",
        NodePlacementAlignment::Balanced => "BALANCED",
    }
}

const fn model_order_name(strategy: ModelOrderStrategy) -> &'static str {
    match strategy {
        ModelOrderStrategy::None => "NONE",
        ModelOrderStrategy::NodesAndEdges => "NODES_AND_EDGES",
        ModelOrderStrategy::PreferEdges => "PREFER_EDGES",
        ModelOrderStrategy::PreferNodes => "PREFER_NODES",
    }
}

const fn self_loop_distribution_name(strategy: SelfLoopDistributionStrategy) -> &'static str {
    match strategy {
        SelfLoopDistributionStrategy::North => "NORTH",
        SelfLoopDistributionStrategy::Equally => "EQUALLY",
        SelfLoopDistributionStrategy::NorthSouth => "NORTH_SOUTH",
    }
}

const fn self_loop_ordering_name(strategy: SelfLoopOrderingStrategy) -> &'static str {
    match strategy {
        SelfLoopOrderingStrategy::Stacked => "STACKED",
        SelfLoopOrderingStrategy::ReverseStacked => "REVERSE_STACKED",
        SelfLoopOrderingStrategy::Sequenced => "SEQUENCED",
    }
}

const fn layer_constraint_name(constraint: LayerConstraint) -> &'static str {
    match constraint {
        LayerConstraint::First => "FIRST",
        LayerConstraint::FirstSeparate => "FIRST_SEPARATE",
        LayerConstraint::Last => "LAST",
        LayerConstraint::LastSeparate => "LAST_SEPARATE",
    }
}

const fn port_alignment_name(alignment: PortAlignment) -> &'static str {
    match alignment {
        PortAlignment::Distributed => "DISTRIBUTED",
        PortAlignment::Justified => "JUSTIFIED",
        PortAlignment::Begin => "BEGIN",
        PortAlignment::Center => "CENTER",
        PortAlignment::End => "END",
    }
}
