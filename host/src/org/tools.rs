//! What the lead of a department has beside the team's tools (`chat::team`): what its bots work on, and a card that
//! asks the user to share something with them.

use super::chart::{Chart, Unit};
use super::share::{self, Kind as Shareable, Share};
use super::{boundary, change, placement};
use crate::actions::{Ask, Gate, Kind};
use crate::analytics::{self, Refused};
use crate::chat::own_action::APPROVAL_TIMEOUT;
use crate::hub::Hub;
use crate::store::BotConfig;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::time::Instant;

pub const WORK: &str = "department_work";
pub const PROPOSE: &str = "propose_share";

// interface-text-ok: what the agent's tools say of themselves
pub fn tools() -> Vec<Value> {
    vec![
        json!({
            "name": WORK,
            "description": "For the lead of a department: each of its bots on this computer, whether it is busy, and the tasks it works on or has waiting. Threads the user started themselves aren't shown.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": PROPOSE,
            "description": "For the lead of a department: ask the user to share something with every bot of your department, or of the whole organization. The user allows it on a card. You can share a connector, skill or folder you have yourself, or a link (a Linear team or document, a site).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["connector", "skill", "folder", "link"]},
                    "id": {"type": "string", "description": "The connector's or skill's id, or the folder's absolute path. Not for a link."},
                    "title": {"type": "string", "description": "A link's title."},
                    "url": {"type": "string", "description": "A link's address, https://…"},
                    "note": {"type": "string", "description": "What the bots should use a link for, in a line."},
                    "with": {"type": "string", "enum": ["department", "organization"], "description": "Who gets it (default department)."},
                    "why": {"type": "string", "description": "Why they need it, in a line: the user reads it."},
                },
                "required": ["kind", "why"],
            },
            "annotations": {"readOnlyHint": false, "idempotentHint": true},
        }),
    ]
}

/// Bot `bot`'s call to one of the tools.
pub async fn call(hub: &Arc<Hub>, bot: &str, caller: &str, name: &str, args: &Value) -> Result<Value> {
    if crate::chat::team::app_of(hub, caller).is_some() {
        return Err(Refused::error("outside_app", "a thread an outside app started doesn't have this"));
    }
    let cfg = hub.store.bot(bot)?.filter(|row| !row.deleted).context("unknown bot")?.config;
    let chart = Chart::load(&hub.store)?;
    let department = chart.department(chart.place(cfg.department.as_deref())).context("unknown department")?;
    if department.lead.as_deref() != Some(bot) {
        return Err(Refused::error("not_lead", format!("only the lead of {} has this", department.name)));
    }
    match name {
        WORK => work(hub, &chart, department),
        PROPOSE => propose(hub, &cfg, caller, &chart, department, args).await,
        _ => Err(Refused::error("input", format!("unknown tool: {name}"))),
    }
}

fn work(hub: &Hub, chart: &Chart, department: &Unit) -> Result<Value> {
    let there = placement::bots(&hub.store, chart)?.into_iter().filter(|(at, _)| *at == department.id);
    let bots: Vec<Value> = there
        .map(|(_, bot)| {
            json!({
                "id": bot.id, "name": bot.name, "status": hub.runtime(&bot.id).status,
                "tasks": crate::chat::work::tools::task_rows(hub, &bot),
            })
        })
        .collect();
    let leads = super::elsewhere(hub).into_iter().filter(|b| chart.place(b.department.as_deref()) == department.id);
    // interface-text-ok: the agent reads it
    let elsewhere: Vec<Value> = leads.map(|b| json!({"id": b.address, "name": b.name, "online": b.online})).collect();
    let mut found = json!({"department": department.name, "bots": bots});
    if !elsewhere.is_empty() {
        found["onOtherComputers"] = elsewhere.into();
        found["note"] = "What the bots on other computers work on isn't shown here: ask them.".into();
    }
    Ok(found)
}

async fn propose(
    hub: &Arc<Hub>,
    cfg: &BotConfig,
    caller: &str,
    chart: &Chart,
    department: &Unit,
    args: &Value,
) -> Result<Value> {
    let deadline = Instant::now() + APPROVAL_TIMEOUT;
    let word = |key: &str| args[key].as_str().map(str::trim).filter(|text| !text.is_empty());
    let need = |key: &str| word(key).ok_or_else(|| Refused::error("input", format!("{key} is required")));
    let unit = match word("with") {
        None | Some("department") => department,
        Some("organization") => chart.organization_of(Some(&department.id)),
        Some(_) => return Err(Refused::error("input", "with is department or organization")),
    };
    let why = need("why")?;
    let (what, payload) = if need("kind")? == "link" {
        let link = json!({"title": need("title")?, "url": need("url")?, "note": word("note").unwrap_or_default()});
        change::check_link(chart, unit, &link)?;
        let what = format!("{} ({})", need("title")?, need("url")?);
        (what, json!({"unit": unit.id, "link": link}))
    } else {
        let kind: Shareable =
            serde_json::from_value(args["kind"].clone()).map_err(|_| Refused::error("input", "unknown kind"))?;
        let id = need("id")?;
        let has = match kind {
            Shareable::Connector => cfg.has_connector(id),
            Shareable::Skill => cfg.has_skill(id),
            Shareable::Folder => cfg.projects.iter().chain(&cfg.shared.folders).any(|folder| folder == id),
        };
        if !has {
            let why = format!("you have no {} {id} yourself: ask the user to share it", kind.as_str());
            return Err(Refused::error("input", why));
        }
        let share = Share { unit: unit.id.clone(), kind, id: id.to_owned() };
        share::check(&hub.store, &share)?;
        (format!("{} {id}", kind.as_str()), json!({"unit": unit.id, "share": share}))
    };
    let ask = Ask {
        kind: Kind::ShareResource,
        payload,
        title: format!("Share with {}", unit.name),
        detail: format!("{what}\n\nEvery bot in {} gets it.\n\n{why}", unit.name),
        gate: Gate::Always,
        deadline,
    };
    crate::actions::ask(hub, caller, ask).await
}

/// What [`propose`] asked for, once the user allowed it: as things are now. Doing it again changes nothing.
pub fn execute(hub: &Hub, payload: &Value) -> Result<Value> {
    if payload["link"].is_null() {
        let share: Share = serde_json::from_value(payload["share"].clone())?;
        let kind = share.kind;
        if share::set(hub, share, true)? {
            analytics::organization_shared(hub, kind.as_str(), true, "lead");
        }
    } else {
        change::add_link(hub, payload["unit"].as_str().context("no unit")?, &payload["link"])?;
        analytics::organization_shared(hub, "link", true, "lead");
    }
    Ok(json!({"shared": true}))
}

/// Refuses bot `manager` a change to a bot outside its department: a manager's team is its own.
pub fn check_managed(hub: &Hub, manager: &BotConfig, target: &BotConfig) -> Result<()> {
    if boundary::same_department(&hub.store, manager, target)? {
        return Ok(());
    }
    Err(Refused::error("not_allowed", format!("{} is in another department: you manage your own", target.name)))
}
