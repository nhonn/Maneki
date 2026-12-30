//! Tools a bot on this computer uses to read and rewrite its own workflows.

use super::graph::{self, BotState};
use super::model::{Graph, Node, NodeKind, TriggerKind, default_graph, field_str};
use super::service::{Workflows, count_refusal};
use super::store;
use crate::actions::{Ask, Gate, Kind};
use crate::chat::own_action::MAX_CARD_DETAIL;
use crate::hub::Hub;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

pub const INSTRUCTIONS: &str = "Workflows you created on this computer are graphs you can also read and rewrite as a script. list_workflows and read_workflow show only yours. save_workflow and run_workflow wait for the user to allow them, and a new workflow starts enabled. Every agent() call names your own bot; an empty or another bot's id is refused. For another bot's workflow, ask that bot with send_message to bot:<id>. Use list_workflows and read_workflow before changing one. save_workflow sends the whole script and the revision you read; a conflict means someone else saved first, so read it again. A save changes the next run, not the one already going. Do not put webhook secrets in the script. In a thread the user opened beside one workflow to build it, these tools work on that workflow only: read_workflow without an id reads it and lists the bots on this computer, and its agent() calls may name any of those bots. Keep the script one the canvas can draw: the shape read_workflow gives, one `// @node` line and one `await agent(botId, text, { label })` per step, a step's task at the start of its text (\"Task\\n\\n\" + step1); save_workflow refuses any other. Save once the user has said what to change.";

pub fn tools() -> Value {
    json!([
        {"name":"list_workflows","description":"List this bot's workflows.","inputSchema":{"type":"object","properties":{}}},
        {"name":"read_workflow","description":"Read one of this bot's workflows, including its script and revision.","inputSchema":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}},
        {"name":"save_workflow","description":"Replace one of this bot's scripts, after the user allows it. Send baseRevision from read_workflow. Omit id to create one.","inputSchema":{"type":"object","properties":{"id":{"type":"string"},"baseRevision":{"type":"integer"},"script":{"type":"string"},"title":{"type":"string"},"triggers":{"type":"array","items":{"type":"object"},"description":"The workflow's triggers, each {\"id\":\"t1\",\"kind\":\"trigger\",\"at\":{\"x\":80,\"y\":80},\"fields\":{\"trigger\":\"manual\"}} (\"webhook\" in the place of \"manual\"). A schedule has a time as well, in the user's IANA zone: \"fields\":{\"trigger\":\"schedule\",\"timezone\":\"Europe/Rome\"},\"schedule\":{\"type\":\"cron\",\"expression\":\"0 9 * * *\",\"timeZone\":\"Europe/Rome\"}. Left out, they stay as they are, and a new workflow only starts by hand"}},"required":["script"]}},
        {"name":"run_workflow","description":"Start one of this bot's workflows, after the user allows it. Fails when one run is already open.","inputSchema":{"type":"object","properties":{"id":{"type":"string"},"input":{"type":"string"}},"required":["id"]}}
    ])
}

/// Whose workflows a caller's tools reach: a bot's own, or the one workflow a thread was opened to build.
enum Scope<'a> {
    Owner(&'a str),
    Bound(String),
}

fn scope<'a>(hub: &Hub, bot: &'a str) -> Result<Scope<'a>> {
    let workflow = hub.store.bot(bot)?.filter(|row| !row.deleted).and_then(|row| row.config.workflow);
    Ok(workflow.map_or(Scope::Owner(bot), Scope::Bound))
}

pub async fn call(workflows: &Workflows, hub: &Arc<Hub>, bot: &str, name: &str, args: &Value) -> Result<Value> {
    match scope(hub, bot)? {
        Scope::Owner(bot) => owned(workflows, hub, bot, name, args).await,
        Scope::Bound(workflow) => bound(workflows, hub, bot, &workflow, name, args).await,
    }
}

/// The tools of a thread building `workflow`: that workflow only, whoever owns it, its steps on any bot here.
async fn bound(
    workflows: &Workflows,
    hub: &Arc<Hub>,
    thread: &str,
    workflow: &str,
    name: &str,
    args: &Value,
) -> Result<Value> {
    if let Some(id) = args["id"].as_str().filter(|id| !id.is_empty() && *id != workflow) {
        bail!("this thread builds one workflow ({workflow}), not {id}");
    }
    match name {
        "list_workflows" => Ok(json!({"workflows": [workflows.workflow(hub, workflow, false)?["workflow"].clone()]})),
        "read_workflow" => {
            let mut read = workflows.workflow(hub, workflow, false)?;
            read["bots"] = Value::Array(step_bots(hub)?);
            Ok(read)
        }
        "save_workflow" => {
            let script = args["script"].as_str().context("`script` is required")?;
            if !super::script::draws(script)? {
                bail!(
                    "the canvas can't draw this script, so the user couldn't edit it there: keep the shape read_workflow \
                     gave, one `// @node` line and one `await agent(botId, text, {{ label }})` per step, with a step's \
                     task at the start of its text (`\"Task\\n\\n\" + step1`), not in the options"
                );
            }
            let names = named_bots(hub, script)?;
            let base = args["baseRevision"].as_i64().context("`baseRevision` is required")?;
            // Everything is checked before the card: the user is never asked for a save that then fails.
            let triggers = asked_triggers(hub, args)?;
            let steps = if names.is_empty() {
                "Its steps message no bot.".to_owned()
            } else {
                format!("Its steps message {}.", names.join(", "))
            };
            confirm(
                hub,
                thread,
                Kind::SaveWorkflow,
                json!({"workflow": workflow, "base": base, "script": script, "triggers": args["triggers"]}),
                save_title(args),
                script_detail(REPLACES, &steps, triggers, script),
            )
            .await
        }
        "run_workflow" => {
            confirm(
                hub,
                thread,
                Kind::RunWorkflow,
                run_payload(workflow, args),
                "Run workflow".to_owned(),
                RUN_DETAIL.to_owned(),
            )
            .await
        }
        _ => bail!("unknown workflow tool"),
    }
}

/// The bots a step may name: this computer's, not its threads, groups or the box of threads without a bot.
fn step_bots(hub: &Hub) -> Result<Vec<Value>> {
    Ok(hub
        .store
        .bots()?
        .into_iter()
        .filter(|row| !row.deleted && !row.config.plain && !row.config.is_group())
        .map(|row| json!({"id": row.config.id, "name": row.config.name}))
        .collect())
}

/// The names of the bots `script`'s steps message, each checked to be one a step may name.
fn named_bots(hub: &Hub, script: &str) -> Result<Vec<String>> {
    let bots = step_bots(hub)?;
    let mut names = Vec::new();
    for id in super::script::agent_ids(script)? {
        let Some(bot) = bots.iter().find(|bot| bot["id"] == id.as_str()) else {
            bail!("agent() names {id}, which isn't a bot on this computer: read_workflow lists them");
        };
        let name = bot["name"].as_str().unwrap_or(&id).to_owned();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

async fn owned(workflows: &Workflows, hub: &Arc<Hub>, bot: &str, name: &str, args: &Value) -> Result<Value> {
    match name {
        "list_workflows" => {
            let rows = store::list_owned(&hub.store, bot)?;
            let workflows: Vec<_> = rows.into_iter().filter(|row| !row.is_null()).collect();
            Ok(json!({"workflows": workflows}))
        }
        "read_workflow" => {
            let id = required(args, "id")?;
            require_owner(hub, bot, id)?;
            workflows.workflow(hub, id, false)
        }
        "save_workflow" => {
            let script = args["script"].as_str().context("`script` is required")?;
            own_agents(script, bot)?;
            let title = args["title"].as_str().unwrap_or("Workflow");
            if let Some(id) = args["id"].as_str() {
                require_owner(hub, bot, id)?;
                let base = args["baseRevision"].as_i64().context("`baseRevision` is required")?;
                let triggers = asked_triggers(hub, args)?;
                confirm(
                    hub,
                    bot,
                    Kind::SaveWorkflow,
                    json!({"workflow": id, "base": base, "script": script, "triggers": args["triggers"]}),
                    save_title(args),
                    script_detail(REPLACES, "It stays this bot's.", triggers, script),
                )
                .await
            } else {
                let triggers = asked_triggers(hub, args)?.unwrap_or_else(|| triggers_line(&default_graph()));
                confirm(
                    hub,
                    bot,
                    Kind::CreateWorkflow,
                    json!({"title": title, "script": script, "triggers": args["triggers"], "owner": bot}),
                    save_title(args),
                    script_detail("Creates this workflow.", "It starts enabled.", Some(triggers), script),
                )
                .await
            }
        }
        "run_workflow" => {
            let id = required(args, "id")?;
            require_owner(hub, bot, id)?;
            let title =
                store::load(&hub.store, id)?.map(|(summary, _)| summary["title"].as_str().unwrap_or(id).to_owned());
            let title = title.unwrap_or_else(|| id.to_owned());
            confirm(
                hub,
                bot,
                Kind::RunWorkflow,
                run_payload(id, args),
                format!("Run workflow: {title}"),
                RUN_DETAIL.to_owned(),
            )
            .await
        }
        _ => bail!("unknown workflow tool"),
    }
}

fn require_owner(hub: &Hub, bot: &str, id: &str) -> Result<()> {
    match store::owner(&hub.store, id)? {
        Some(owner) if owner == bot => Ok(()),
        _ => bail!(
            "workflow not found among yours: for another bot's workflow, ask that bot with send_message to bot:<id> to run it with \
             its own run_workflow"
        ),
    }
}

fn own_agents(script: &str, bot: &str) -> Result<()> {
    if super::script::agent_ids(script)?.iter().any(|id| id != bot) {
        bail!("Name your own bot in agent()");
    }
    Ok(())
}

const RUN_DETAIL: &str = "It can message the bots in its steps, including their tools and computer use.";
const REPLACES: &str = "Replaces this workflow's script.";

/// The title of a save's card, with the name the bot gave the workflow.
fn save_title(args: &Value) -> String {
    match args["title"].as_str() {
        Some(title) => format!("Save workflow: {title}"),
        None => "Save workflow".to_owned(),
    }
}

/// What a card says of a save, each line a phrase of the apps': what it does, what holds after it, what starts the
/// workflow when that is set, and last the script as written.
fn script_detail(does: &str, then: &str, triggers: Option<String>, script: &str) -> String {
    let script = format!("Script ({} characters):\n{}", script.chars().count(), clip(script));
    [Some(does.to_owned()), Some(then.to_owned()), triggers, Some(script)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

/// A run's payload, its request key made before the card: a run started again with it is the same run.
fn run_payload(workflow: &str, args: &Value) -> Value {
    json!({"workflow": workflow, "request": Uuid::new_v4().to_string(), "input": args["input"].as_str().unwrap_or("")})
}

/// Asks the user on a card, whatever the bot's mode, then does `kind` with `payload` ([`execute`]).
async fn confirm(
    hub: &Arc<Hub>,
    bot: &str,
    kind: Kind,
    payload: Value,
    title: String,
    detail: String,
) -> Result<Value> {
    let ask =
        Ask { kind, payload, title, detail: clip(&detail), gate: Gate::Always, deadline: crate::actions::deadline() };
    crate::actions::ask(hub, bot, ask).await
}

/// A workflow's save, creation or run the user allowed, from its payload. A save whose workflow changed since its
/// card is refused by its revision.
pub(crate) fn execute(hub: &Hub, kind: Kind, payload: &Value) -> Result<Value> {
    let text = |key: &str| payload[key].as_str().with_context(|| format!("this workflow change has no {key}"));
    let workflows = &hub.workflows;
    match kind {
        Kind::SaveWorkflow => {
            let base = payload["base"].as_i64().context("this save has no revision")?;
            let triggers = triggers_of(payload)?;
            workflows.save_script(hub, text("workflow")?, base, Some(text("script")?), triggers.as_ref())
        }
        Kind::CreateWorkflow => {
            let owner = text("owner")?;
            workflows.create(hub, text("title")?, None, Some(text("script")?), triggers_of(payload)?, Some(owner))
        }
        Kind::RunWorkflow => super::start_run(hub, text("workflow")?, text("request")?, None, text("input")?),
        _ => bail!("not a workflow's action"),
    }
}

fn clip(text: &str) -> String {
    let mut count = 0usize;
    let mut end = text.len();
    for (index, ch) in text.char_indices() {
        let next = count + ch.len_utf16();
        if next > MAX_CARD_DETAIL.saturating_sub(1) {
            end = index;
            break;
        }
        count = next;
    }
    if end == text.len() { text.to_owned() } else { format!("{}…", &text[..end]) }
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key].as_str().filter(|s| !s.is_empty()).with_context(|| format!("`{key}` is required"))
}

/// What the card says of the triggers of a save the user isn't asked for yet. Refusing them counts as refusing the save
/// does.
fn asked_triggers(hub: &Hub, args: &Value) -> Result<Option<String>> {
    let given = triggers_of(args).inspect_err(|error| count_refusal(hub, args["script"].as_str(), error))?;
    Ok(given.as_ref().map(triggers_line))
}

/// The triggers a save gives the workflow, checked as the save checks them.
fn triggers_of(args: &Value) -> Result<Option<Graph>> {
    if args.get("triggers").is_none() || args["triggers"].is_null() {
        return Ok(None);
    }
    let mut nodes: Vec<Node> = serde_json::from_value(args["triggers"].clone()).context("`triggers` is invalid")?;
    nodes.retain(|node| node.kind == NodeKind::Trigger);
    let given = Graph { nodes, edges: Vec::new(), strokes: Vec::new() };
    graph::validate(&given, &|_| BotState::Ok)?;
    Ok((!given.nodes.is_empty()).then_some(given))
}

/// What starts the workflow, a line of its card for each: the apps translate a line whole.
fn triggers_line(given: &Graph) -> String {
    let words = |node: &Node| match &node.schedule {
        Some(schedule) => schedule.description(),
        None if field_str(&node.fields, "trigger") == Some(TriggerKind::Webhook.as_str()) => "Webhook".to_owned(),
        None => "Manual".to_owned(),
    };
    given.nodes.iter().map(|node| format!("Triggers: {}", words(node))).collect::<Vec<_>>().join("\n")
}
