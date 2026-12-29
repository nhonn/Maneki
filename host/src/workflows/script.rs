//! The script face of a workflow: generate one from the canvas, or accept one a bot wrote.

#[path = "script_draw.rs"]
mod draw;
#[path = "script_parse.rs"]
mod parse;

use super::graph::{BotState, loop_edges};
use super::limits::MAX_TITLE;
use super::model::{Branch, Edge, Graph, Node, NodeKind, Point, PortType, field_str};
use super::outline::{outline_of, reading_order};
use anyhow::{Result, bail};
use parse::Kind;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fmt::Write as _;

pub use parse::{Meta, phases_of};

pub struct Applied {
    pub source: &'static str,
    pub script: String,
    pub graph: Graph,
    pub title: Option<String>,
    /// What this script takes off the canvas because the canvas can't draw it.
    pub left: Option<&'static str>,
}

pub fn has_body(graph: &Graph) -> bool {
    graph.nodes.iter().any(|n| {
        matches!(
            n.kind,
            NodeKind::Prompt | NodeKind::Agent | NodeKind::Condition | NodeKind::Approval | NodeKind::Output
        )
    })
}

/// A canvas save rewrites the script people and bots read. The walker still runs the graph.
pub fn generate(title: &str, graph: &Graph) -> String {
    let step = |id: &String| graph.nodes.iter().find(|node| node.id == *id && node.kind != NodeKind::Trigger);
    let steps: Vec<&Node> = reading_order(graph).iter().filter_map(step).collect();
    let outline = outline_of(graph).map(|list| {
        [list.main, list.condition.into_iter().collect(), list.yes, list.no, list.after, list.loose].concat()
    });
    let mut draft = Draft::new(graph);
    let mut left = outline.map_or_else(|| steps.clone(), |ids| ids.iter().filter_map(step).collect());
    draft.block(&mut left);
    if !left.is_empty() {
        // Some step belongs to no block, such as one a line from before a condition leads to.
        draft = Draft::new(graph);
        draft.flat(&steps);
    }
    let is_output = |id: &str| steps.iter().any(|step| step.id == id && step.kind == NodeKind::Output);
    let returned = draft.known.iter().rfind(|known| !is_output(known.lines[0].0));
    let returned = returned.map_or("args.input", |known| known.name.as_str()).to_owned();
    draft.line(&format!("return {returned}"));
    let body = draft.lines.join("\n");
    let uses = |kind: NodeKind| steps.iter().any(|step| step.kind == kind);
    let params: Vec<&str> = [
        ("agent", uses(NodeKind::Agent)),
        ("args", body.contains("args.input")),
        ("approval", uses(NodeKind::Approval)),
        ("output", uses(NodeKind::Output)),
    ]
    .into_iter()
    .filter_map(|(name, used)| used.then_some(name))
    .collect();
    let head = if params.is_empty() { "{}".into() } else { format!("{{ {} }}", params.join(", ")) };
    format!(
        "export const meta = {{\n  name: {},\n  description: \"\"\n}}\n\nexport default async function ({head}) {{\n{body}\n}}\n",
        js_str(&title.chars().take(MAX_TITLE).collect::<String>())
    )
}

/// The script of a canvas as it is stored, or a new one. Until 2.65 the host wrote one without what a condition and an
/// approval hand on, without a condition no outline has, and without the task of a step with several inputs, so a save
/// of that script would take them off the canvas.
pub fn current(title: &str, graph: &Graph, stored: &str) -> String {
    // What the steps are given: a text on each line and a task.
    let given = |graph: &Graph| {
        let tasks = graph.nodes.iter().filter(|node| !field_str(&node.fields, "task").unwrap_or("").is_empty());
        graph.edges.iter().filter(|edge| !edge.is_order()).count() + tasks.count()
    };
    // Of the scripts that were drawn, only the host's own had a `let`, for its condition. Others had just the `if`.
    let by_host = stored.contains("\n  let ");
    let stale = match parse::check(stored, &|_| BotState::Ok).map(|checked| checked.kind) {
        Ok(Kind::Static(steps)) => {
            (by_host || !stored.contains("if (")) && given(&draw::assemble(graph, &steps)) < given(graph)
        }
        _ => by_host,
    };
    if stale { generate(title, graph) } else { stored.to_owned() }
}

pub fn script_title(script: &str) -> Option<String> {
    parse::meta_name(script)
}

/// Whether the canvas can draw `script`: its steps are fixed, not decided while it runs.
pub fn draws(script: &str) -> Result<bool> {
    Ok(matches!(parse::check(script, &|_| BotState::Ok)?.kind, Kind::Static(_)))
}

pub fn agent_ids(script: &str) -> Result<Vec<String>> {
    let agents = parse::check(script, &|_| BotState::Ok)?.agents;
    if agents.iter().any(String::is_empty) {
        bail!("this workflow can only call you: name this bot in every agent() call");
    }
    Ok(agents)
}

pub fn prepare(
    script: &str,
    previous: &Graph,
    previous_script: &str,
    bots: &impl Fn(&str) -> BotState,
) -> Result<Applied> {
    let checked = parse::check(script, bots)?;
    let title = title_change(&checked.meta, previous_script);
    let (source, graph, left) = match &checked.kind {
        Kind::Static(steps) => ("graph", draw::assemble(previous, steps), None),
        Kind::Dynamic => ("script", triggers_only(previous), body_of(previous)),
    };
    Ok(Applied { source, script: script.to_owned(), graph, title, left })
}

/// What a canvas with steps loses when a script it can't draw replaces it.
fn body_of(graph: &Graph) -> Option<&'static str> {
    let conditions = graph.nodes.iter().any(|node| node.kind == NodeKind::Condition);
    has_body(graph).then_some(if conditions { "condition_left_canvas" } else { "left_canvas" })
}

fn title_change(meta: &Meta, previous_script: &str) -> Option<String> {
    if previous_script.is_empty() {
        return Some(meta.name.clone());
    }
    match parse::meta_name(previous_script) {
        Some(old) if old != meta.name => Some(meta.name.clone()),
        _ => None,
    }
}

fn triggers_only(previous: &Graph) -> Graph {
    Graph {
        nodes: previous
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Trigger || n.kind.is_annotation())
            .cloned()
            .collect(),
        edges: Vec::new(),
        strokes: previous.strokes.clone(),
    }
}

/// Where a line comes from: a step, or a side of a condition.
type Source<'a> = (&'a str, Option<Branch>);

/// What the script calls the text some lines bring.
struct Known<'a> {
    /// One line, or, after a condition, one from each of its sides, of which a run opens one.
    lines: Vec<Source<'a>>,
    /// Empty for an output, which has no text.
    name: String,
    /// The depth of the block it belongs to. Every run has what belongs to the outermost, 1.
    depth: usize,
}

/// A canvas as it is written down.
struct Draft<'a> {
    graph: &'a Graph,
    loops: HashSet<String>,
    lines: Vec<String>,
    depth: usize,
    names: u32,
    /// What the next line can name.
    known: Vec<Known<'a>>,
}

impl<'a> Draft<'a> {
    fn new(graph: &'a Graph) -> Self {
        let mut draft =
            Self { graph, loops: loop_edges(graph), lines: Vec::new(), depth: 1, names: 0, known: Vec::new() };
        for trigger in graph.nodes.iter().filter(|node| node.kind == NodeKind::Trigger) {
            draft.know(trigger, None, "args.input".into());
        }
        draft
    }

    /// Writes the steps of `left` that run exactly when this block does, conditions after the others.
    fn block(&mut self, left: &mut Vec<&'a Node>) {
        loop {
            let ready = |conditions: bool| {
                let mut steps = (0..left.len()).filter(|at| (left[*at].kind == NodeKind::Condition) == conditions);
                steps.find_map(|at| Some((at, self.given_here(left[at])?)))
            };
            let Some((at, reads)) = ready(false).or_else(|| ready(true)) else { return };
            let node = left.remove(at);
            self.line(&format!("// @node {}", node.id));
            if node.kind == NodeKind::Condition {
                self.condition(node, &reads, left);
            } else {
                let name = self.step(node, &reads);
                self.know(node, None, name);
            }
        }
    }

    /// What `node` is given if it runs exactly when this block does: each line into it is open here, and one it can't
    /// start without belongs to this block.
    fn given_here(&self, node: &Node) -> Option<Vec<String>> {
        let (waits, texts) = self.lines_into(node);
        let mut here = self.depth == 1;
        for wait in waits {
            here |= self.known.iter().find(|known| known.lines == [wait])?.depth == self.depth;
        }
        let mut reads = Vec::new();
        let mut all_here = !texts.is_empty();
        let mut texts = texts.as_slice();
        while let Some(text) = texts.first() {
            let known = self.known.iter().find(|known| !known.name.is_empty() && known.lines.contains(text))?;
            let (lines, rest) = texts.split_at_checked(known.lines.len())?;
            if !lines.iter().all(|line| known.lines.contains(line)) {
                return None;
            }
            all_here &= known.depth == self.depth;
            reads.push(known.name.clone());
            texts = rest;
        }
        (here || all_here).then_some(reads)
    }

    /// The lines into `node` that it only waits for, and those that bring it a text.
    fn lines_into(&self, node: &Node) -> (Vec<Source<'a>>, Vec<Source<'a>>) {
        let (mut waits, mut texts) = (Vec::new(), Vec::new());
        let mut started = false;
        for edge in self.graph.edges.iter().filter(|edge| edge.to == node.id && !self.loops.contains(&edge.id)) {
            let from_trigger = self.graph.nodes.iter().any(|n| n.id == edge.from && n.kind == NodeKind::Trigger);
            if edge.is_order() {
                waits.push((edge.from.as_str(), edge.branch));
            } else if !from_trigger || !started {
                // One trigger starts a run, whichever it is, so its text comes once.
                started |= from_trigger;
                texts.push((edge.from.as_str(), edge.branch));
            }
        }
        (waits, texts)
    }

    /// Writes a condition with the steps on its sides. The text of the side that ran gets a name for the steps after.
    fn condition(&mut self, node: &'a Node, reads: &[String], left: &mut Vec<&'a Node>) {
        let tested = sum("", reads);
        let result = self.name();
        self.line(&format!("let {result};"));
        let mut ends = Vec::new();
        for (open, side) in [(format!("if ({}) {{", test(node, &tested)), Branch::Yes), ("} else {".into(), Branch::No)]
        {
            self.line(&open);
            self.depth += 1;
            let outside = self.known.len();
            self.know(node, Some(side), tested.clone());
            self.block(left);
            let mut inside = self.known.split_off(outside).into_iter();
            let end = inside.rfind(|known| !known.name.is_empty()).expect("the first is what the condition tested");
            self.line(&format!("{result} = {};", end.name));
            ends.extend(end.lines);
            self.depth -= 1;
        }
        self.line("}");
        self.known.push(Known { lines: ends, name: result, depth: self.depth });
    }

    /// Writes each step on its own, after those that lead to it, to run when the lines into it bring something. Any
    /// canvas can be written like this, but the script isn't drawn again.
    fn flat(&mut self, steps: &[&'a Node]) {
        self.line("const given = (...texts) => {");
        self.line("  const came = texts.filter((text) => text !== null);");
        self.line("  if (came.length < 2) return came[0] ?? null;");
        self.line(r#"  return came.map((text, at) => "Input " + (at + 1) + ":\n" + text).join("\n\n");"#);
        self.line("};");
        for &node in steps {
            let (waits, texts) = self.lines_into(node);
            let known = |line: &Source<'a>| self.known.iter().find(|known| known.lines == [*line]);
            // It is null in a run that doesn't have it.
            let maybe = |line: &&Source<'a>| known(line).is_some_and(|known| known.depth > 1);
            let name = |line: &Source<'a>| known(line).map(|known| known.name.clone());
            let mut needs: Vec<String> = waits.iter().filter(maybe).filter_map(name).collect();
            let mut reads: Vec<String> = texts.iter().filter_map(name).collect();
            let may_miss = texts.iter().filter(maybe).count();
            self.line(&format!("// @node {}", node.id));
            if may_miss > 0 {
                let given = self.name();
                self.line(&format!("const {given} = given({});", reads.join(", ")));
                needs.extend((may_miss == texts.len()).then(|| given.clone()));
                reads = vec![given];
            }
            let mut when: Vec<String> = needs.iter().map(|name| format!("{name} !== null")).collect();
            if node.kind == NodeKind::Condition {
                let tested = sum("", &reads);
                when.push(test(node, &tested));
                for side in [Branch::Yes, Branch::No] {
                    let name = self.name();
                    self.line(&format!("const {name} = {} ? {tested} : null;", when.join(" && ")));
                    when.pop();
                    when.push(format!("{name} === null"));
                    self.known.push(Known { lines: vec![(node.id.as_str(), Some(side))], name, depth: 2 });
                }
            } else if when.is_empty() {
                let name = self.step(node, &reads);
                self.know(node, None, name);
            } else {
                let name = self.name();
                self.line(&format!("let {name} = null;"));
                self.line(&format!("if ({}) {{", when.join(" && ")));
                self.depth += 1;
                let text = self.step(node, &reads);
                self.line(&format!("{name} = {};", if text.is_empty() { "\"\"" } else { &text }));
                self.know(node, None, name);
                self.depth -= 1;
                self.line("}");
            }
        }
    }

    /// Writes the call of a step, and gives what the script calls its text: nothing for an output.
    fn step(&mut self, node: &Node, reads: &[String]) -> String {
        let field = |key: &str| field_str(&node.fields, key).unwrap_or("");
        match node.kind {
            NodeKind::Prompt => self.named(&js_str(field("text"))),
            NodeKind::Agent => {
                let (bot, task) = (js_str(field("botId")), field("task"));
                let label = js_str(&label_of(task));
                self.named(&format!("await agent({bot}, {}, {{ label: {label} }})", sum(task, reads)))
            }
            NodeKind::Approval => {
                let question = field("question");
                let question = if question.is_empty() { "Approve this step?" } else { question };
                self.line(&format!("await approval({})", js_str(question)));
                // Approved, it hands on what it was given.
                let given = sum("", reads);
                if reads.len() < 2 { given } else { self.named(&given) }
            }
            NodeKind::Output => {
                let to = match field("target") {
                    "chat" => format!("target: \"chat\", botId: {}", js_str(field("botId"))),
                    _ => "target: \"notify\"".into(),
                };
                self.line(&format!("await output({{ {to}, text: {} }})", sum("", reads)));
                String::new()
            }
            _ => String::new(),
        }
    }

    fn named(&mut self, value: &str) -> String {
        let name = self.name();
        self.line(&format!("const {name} = {value}"));
        name
    }

    fn name(&mut self) -> String {
        self.names += 1;
        format!("step{}", self.names)
    }

    fn know(&mut self, node: &'a Node, side: Option<Branch>, name: String) {
        self.known.push(Known { lines: vec![(node.id.as_str(), side)], name, depth: self.depth });
    }

    fn line(&mut self, line: &str) {
        self.lines.push(format!("{}{line}", "  ".repeat(self.depth)));
    }
}

/// What a condition asks about the text it tests.
fn test(node: &Node, tested: &str) -> String {
    let probe = if tested.contains(" + ") { format!("({tested})") } else { tested.to_owned() };
    let value = js_str(field_str(&node.fields, "value").unwrap_or(""));
    match field_str(&node.fields, "op").unwrap_or("contains") {
        "equals" => format!("{probe} === {value}"),
        "empty" => format!("{probe}.trim() === \"\""),
        "regex" => format!("match({probe}, {value})"),
        _ => format!("{probe}.includes({value})"),
    }
}

/// A step's own words and the texts it is given, as a run puts them together: one as it is, several numbered.
fn sum(words: &str, texts: &[String]) -> String {
    let own = if words.is_empty() { String::new() } else { format!("{words}\n\n") };
    match texts {
        [] => js_str(words),
        [text] if words.is_empty() => text.clone(),
        [text] => format!("{} + {text}", js_str(&own)),
        _ => {
            let numbered = texts.iter().enumerate().map(|(at, text)| {
                let before = if at == 0 { own.as_str() } else { "\n\n" };
                format!("{} + {text}", js_str(&format!("{before}Input {}:\n", at + 1)))
            });
            numbered.collect::<Vec<_>>().join(" + ")
        }
    }
}

fn label_of(task: &str) -> String {
    let line = task.lines().next().unwrap_or("").trim();
    let line = if line.is_empty() { "Agent" } else { line };
    line.chars().take(80).collect()
}

fn js_str(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(ch));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub fn node(id: String, kind: NodeKind, x: f64, y: f64, fields: Map<String, Value>) -> Node {
    Node { id, kind, at: Point { x, y }, size: None, locked: false, fields, schedule: None }
}

fn line(from: &str, to: &str, branch: Option<Branch>, carries: &str) -> Edge {
    // Both sides of a condition can lead into one step.
    let side = branch.map_or_else(String::new, |branch| format!(".{}", branch.as_str()));
    Edge {
        id: format!("{from}{side}>{to}:{carries}"),
        from: from.to_owned(),
        to: to.to_owned(),
        port: PortType::Text,
        branch,
    }
}

pub fn edge(from: &str, to: &str, branch: Option<Branch>) -> Edge {
    line(from, to, branch, "text")
}

/// The later step waits for the earlier one. The line carries no text.
pub fn order_edge(from: &str, to: &str) -> Edge {
    line(from, to, None, "order")
}

/// The step runs on that side of the condition, given the text it tested or only waiting for it.
fn side_edge(condition: &str, to: &str, side: Branch, text: bool) -> Edge {
    line(condition, to, Some(side), if text { "text" } else { "order" })
}

pub fn field_map(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect()
}

pub fn json_str(text: &str) -> Value {
    json!(text)
}
