//! Which steps can start, given the ones already recorded for this run.

use super::limits::{MAX_INPUT, MAX_PASSES};
use super::model::{Branch, Graph, Node, NodeKind, StepStatus};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct Recorded {
    pub node_id: String,
    pub status: StepStatus,
    pub output: String,
    pub branch: Option<Branch>,
    pub ended_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Start { node_id: String, input: String, truncated: bool, passes: i64 },
    Skip { node_id: String },
    Fail { node_id: String, error: &'static str },
}

/// The steps that can move now. Loop edges don't count as inputs or as something to wait for.
pub fn next_actions(
    graph: &Graph,
    steps: &[Recorded],
    scope: &HashSet<String>,
    loops: &HashSet<String>,
) -> Vec<Action> {
    let nodes: Vec<&Node> = graph.nodes.iter().filter(|n| n.kind.is_step() && scope.contains(&n.id)).collect();
    let mut latest: HashMap<&str, &Recorded> = HashMap::new();
    let mut attempts: HashMap<&str, i64> = HashMap::new();
    for step in steps {
        *attempts.entry(step.node_id.as_str()).or_insert(0) += 1;
        // Rows are in attempt order. An open attempt ends at 0 and still replaces the older one.
        latest.insert(step.node_id.as_str(), step);
    }
    let incoming = |id: &str, looped: bool| {
        graph.edges.iter().filter(move |e| e.to == id && loops.contains(&e.id) == looped).collect::<Vec<_>>()
    };
    let waiting = |id: &str| latest.get(id).is_some_and(|s| s.status.is_open());
    let due = |id: &str| -> bool {
        if waiting(id) {
            return false;
        }
        let Some(had) = latest.get(id) else { return true };
        if had.status.is_open() {
            return false;
        }
        incoming(id, false).into_iter().any(|edge| newer(latest.get(edge.from.as_str()).copied(), had))
            || incoming(id, true).into_iter().any(|edge| {
                // A loop line on a branch restarts its target only when that branch was taken.
                let source = latest.get(edge.from.as_str()).copied();
                newer(source, had) && (edge.branch.is_none() || source.is_some_and(|s| s.branch == edge.branch))
            })
    };
    let trigger = |id: &str| graph.nodes.iter().any(|n| n.id == id && n.kind == NodeKind::Trigger);
    // A trigger the run did not start from never moves, so it is nothing to wait for.
    let unselected_trigger = |id: &str| !scope.contains(id) && trigger(id);
    let order = topo(graph, &nodes, loops);
    let mut actions = Vec::new();
    for id in &order {
        if !due(id) {
            continue;
        }
        let blocked = incoming(id, false)
            .iter()
            .any(|edge| !unselected_trigger(&edge.from) && (due(&edge.from) || waiting(&edge.from)));
        if blocked {
            continue;
        }
        let ins = incoming(id, false);
        let gated: HashSet<&str> =
            ins.iter().filter(|edge| edge.branch.is_some()).map(|edge| edge.from.as_str()).collect();
        let order_unmet = ins.iter().any(|edge| {
            // A condition is only done for the side it took.
            edge.is_order()
                && !unselected_trigger(&edge.from)
                && latest
                    .get(edge.from.as_str())
                    .is_none_or(|source| source.status != StepStatus::Done || source.branch != edge.branch)
        });
        if order_unmet {
            actions.push(Action::Skip { node_id: (*id).to_owned() });
            continue;
        }
        // The run's own trigger starts it without a text: what only another trigger brings isn't missing.
        let started = ins.iter().any(|edge| edge.is_order() && scope.contains(&edge.from) && trigger(&edge.from));
        let mut parts = Vec::new();
        let mut text_edges = 0;
        for edge in &ins {
            if edge.is_order() || (started && unselected_trigger(&edge.from)) {
                continue;
            }
            text_edges += 1;
            let Some(source) = latest.get(edge.from.as_str()) else { continue };
            if source.status != StepStatus::Done {
                continue;
            }
            // A conditional line is the gate. A plain line from that same step cannot start the other branch.
            if gated.contains(edge.from.as_str()) {
                if edge.branch != source.branch {
                    continue;
                }
            } else if edge.branch.is_some() && edge.branch != source.branch {
                continue;
            }
            parts.push((edge_pos(graph, &edge.id), source.output.clone()));
        }
        parts.sort_by(|a, b| a.0.cmp(&b.0));
        if text_edges > 0 && parts.is_empty() {
            actions.push(Action::Skip { node_id: (*id).to_owned() });
            continue;
        }
        let passes = attempts.get(*id).copied().unwrap_or(0) + 1;
        if passes > MAX_PASSES {
            actions.push(Action::Fail { node_id: (*id).to_owned(), error: "This step repeated too many times" });
            continue;
        }
        let (input, truncated) = join(parts.into_iter().map(|(_, text)| text).collect());
        actions.push(Action::Start { node_id: (*id).to_owned(), input, truncated, passes });
    }
    actions
}

fn newer(source: Option<&Recorded>, had: &Recorded) -> bool {
    source.is_some_and(|source| source.status == StepStatus::Done && source.ended_at > had.ended_at)
}

fn join(parts: Vec<String>) -> (String, bool) {
    let text = if parts.len() <= 1 {
        parts.into_iter().next().unwrap_or_default()
    } else {
        parts.iter().enumerate().map(|(i, part)| format!("Input {}:\n{part}", i + 1)).collect::<Vec<_>>().join("\n\n")
    };
    if text.chars().count() > MAX_INPUT { (text.chars().take(MAX_INPUT).collect(), true) } else { (text, false) }
}

fn node_pos(graph: &Graph, id: &str) -> (i64, String) {
    let index = graph.nodes.iter().position(|n| n.id == id).unwrap_or(0);
    (i64::try_from(index).unwrap_or(i64::MAX), id.to_owned())
}

fn edge_pos(graph: &Graph, id: &str) -> (i64, String) {
    let index = graph.edges.iter().position(|e| e.id == id).unwrap_or(0);
    (i64::try_from(index).unwrap_or(i64::MAX), id.to_owned())
}

fn topo<'a>(graph: &'a Graph, nodes: &[&'a Node], loops: &HashSet<String>) -> Vec<&'a str> {
    let ids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let mut indegree: HashMap<&str, usize> = ids.iter().map(|id| (*id, 0)).collect();
    let mut outs: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in &graph.edges {
        if loops.contains(&edge.id) || !ids.contains(edge.from.as_str()) || !ids.contains(edge.to.as_str()) {
            continue;
        }
        *indegree.entry(edge.to.as_str()).or_insert(0) += 1;
        outs.entry(edge.from.as_str()).or_default().push(edge.to.as_str());
    }
    let mut ready: Vec<&str> = indegree.iter().filter(|(_, n)| **n == 0).map(|(id, _)| *id).collect();
    ready.sort_by_key(|id| node_pos(graph, id));
    let mut order = Vec::new();
    while let Some(id) = ready.first().copied() {
        ready.remove(0);
        order.push(id);
        for next in outs.get(id).into_iter().flatten() {
            if let Some(left) = indegree.get_mut(next) {
                *left = left.saturating_sub(1);
                if *left == 0 {
                    ready.push(next);
                    ready.sort_by_key(|id| node_pos(graph, id));
                }
            }
        }
    }
    for node in nodes {
        if !order.contains(&node.id.as_str()) {
            order.push(node.id.as_str());
        }
    }
    order
}
