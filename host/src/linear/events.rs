//! What happened to the workspace's issues since the last look, as events for routines (`Trigger::Event` with source
//! `linear`): `issue.created`, `issue.assigned`, `issue.labeled`, `issue.status` and `comment.created`.
//!
//! Linear groups nearby changes into one history entry and dates it by the last of them, so an entry seen before may
//! hold something new: each change in it is an event of its own, told once by its id (`Seen`). Looks overlap a little,
//! for changes Linear shows late.

use super::api::ask;
use super::issue::{FIELDS, Issue};
use super::writes;
use crate::analytics::{self, Event as Reported};
use crate::hub::Hub;
use crate::store::{Store, now_ms};
use anyhow::{Context as _, Result};
use chrono::{DateTime, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const CURSOR: &str = "linear.events";
const OVERLAP_MS: i64 = 2 * 60 * 1000;
/// A computer that was off hears of this much at most, as a public webhook's deliveries wait for it.
const MOST_BEHIND_MS: i64 = 72 * 60 * 60 * 1000;
/// How long a told event is remembered: longer than Linear goes on adding to a history entry.
const REMEMBERED_MS: i64 = 24 * 60 * 60 * 1000;
const PAGE: usize = 25;
/// Pages read in one look: older changes over them are skipped, which is logged and reported.
const PAGES: usize = 8;

/// How far the events were read, and which were told.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Seen {
    /// Nothing before it is told: when a Linear routine was first there.
    from: i64,
    /// Read up to here.
    to: i64,
    told: Vec<(String, i64)>,
}

/// One thing that happened.
#[derive(Clone, Debug)]
struct Happened {
    /// The same for the same change in every look.
    id: String,
    at: i64,
    event: Value,
}

pub fn forget(store: &Store) -> Result<()> {
    store.kv_delete(CURSOR)
}

/// Reads what happened and hands it to the routines it starts. Does nothing, and starts afresh later, while no
/// enabled routine waits for Linear.
pub async fn look(hub: &Arc<Hub>) -> Result<()> {
    if !hub.routines.wait_for("linear") {
        return forget(&hub.store);
    }
    let now = now_ms();
    let Some(mut seen) = hub.store.kv_get_json::<Seen>(CURSOR) else {
        return hub.store.kv_set_json(CURSOR, &Seen { from: now, to: now, told: Vec::new() });
    };
    seen.from = seen.from.max(now - MOST_BEHIND_MS);
    let since = (seen.to - OVERLAP_MS).max(seen.from);
    let mut happened = read(hub, since).await?;
    happened.sort_by_key(|h| h.at);
    let mut to = now;
    for Happened { id, at, event } in happened {
        let known = seen.told.iter().any(|(told, _)| *told == id);
        if known || at < seen.from || writes::own(&hub.store, &id, at) {
            continue;
        }
        if hub.routines.happened(hub, &event, &id) {
            seen.told.push((id, now));
        } else {
            // A routine's queue is full: it is read again, and the routines that took it know it by its id.
            to = to.min(at);
        }
    }
    seen.to = to;
    seen.told.retain(|(_, at)| now - at < REMEMBERED_MS);
    hub.store.kv_set_json(CURSOR, &seen)
}

/// Everything that happened since `since` (Unix ms), in no order.
async fn read(hub: &Hub, since: i64) -> Result<Vec<Happened>> {
    let issues = format!(
        "query($since:DateTimeOrDuration!,$after:String){{issues(first:{PAGE},after:$after,orderBy:updatedAt,filter:{{updatedAt:\
         {{gte:$since}}}}){{nodes{{{FIELDS} creator{{name}} history(first:15){{nodes{{id updatedAt actor{{name}} toState{{id name}} \
         toAssignee{{id name isMe}} addedLabels{{id name}}}}}}}} pageInfo{{hasNextPage endCursor}}}}}}"
    );
    let comments = format!(
        "query($since:DateTimeOrDuration!,$after:String){{comments(first:{PAGE},after:$after,filter:{{createdAt:{{gte:$since}},\
         issue:{{null:false}}}}){{nodes{{id body url createdAt user{{name}} issue{{{FIELDS}}}}} pageInfo{{hasNextPage \
         endCursor}}}}}}"
    );
    let mut all = Vec::new();
    for node in pages(hub, &issues, "issues", since).await? {
        all.extend(of_issue(&node, since));
    }
    all.extend(pages(hub, &comments, "comments", since).await?.iter().filter_map(of_comment));
    Ok(all)
}

async fn pages(hub: &Hub, query: &str, name: &str, since: i64) -> Result<Vec<Value>> {
    let since = DateTime::from_timestamp_millis(since).context("a time")?.to_rfc3339_opts(SecondsFormat::Millis, true);
    let (mut all, mut after) = (Vec::new(), Value::Null);
    for page in 1..=PAGES {
        let mut said = ask(hub, query, json!({"since": since, "after": after})).await?;
        let mut found = said[name].take();
        if let Value::Array(nodes) = found["nodes"].take() {
            all.extend(nodes);
        }
        if found["pageInfo"]["hasNextPage"] != true {
            break;
        }
        if page == PAGES {
            // The newest come first, so what is missed is the oldest: said, never silent.
            tracing::warn!(read = all.len(), what = name, "more happened in Linear than one look reads");
            let properties = json!({"outcome": "skipped", "event": name});
            analytics::capture(hub, Reported::LinearEventRead, properties.as_object().cloned().unwrap_or_default());
        }
        after = found["pageInfo"]["endCursor"].take();
    }
    Ok(all)
}

fn time(at: &Value) -> Option<i64> {
    Some(DateTime::parse_from_rfc3339(at.as_str()?).ok()?.timestamp_millis())
}

/// What a routine sees of `kind` on `issue`: the fields its trigger filters by are strings at the top.
fn event(kind: &str, issue: &Issue, by: &Value, more: &Value) -> Value {
    let mut event = json!({
        "source": "linear", "event": kind, "issue": issue.identifier, "team": issue.team, "project": issue.project,
        "status": issue.state.name, "priority": issue.priority, "assignee": issue.assignee,
        "assignedToMe": if issue.mine { "true" } else { "false" },
        "labels": issue.labels, "sender": by["name"], "text": issue.title, "title": issue.title, "url": issue.url,
    });
    for (key, value) in more.as_object().into_iter().flatten() {
        event[key] = value.clone();
    }
    event
}

/// What happened to the issue `node` since `since`. A new issue is also assigned and labeled as it was made: Linear
/// writes no history for that.
fn of_issue(node: &Value, since: i64) -> Vec<Happened> {
    let Some(issue) = Issue::read(node) else { return Vec::new() };
    let mut all = Vec::new();
    let labeled = |label: &str| json!({"label": label});
    let entries = node["history"]["nodes"].as_array().map_or(&[][..], Vec::as_slice);
    if let Some(at) = time(&node["createdAt"]).filter(|at| *at >= since) {
        let id = |what: &str| format!("created:{}:{what}", issue.id);
        let by = &node["creator"];
        all.push(Happened { id: id("issue"), at, event: event("issue.created", &issue, by, &Value::Null) });
        // Unless its history already says so.
        if issue.assignee.is_some() && entries.iter().all(|e| e["toAssignee"].is_null()) {
            all.push(Happened { id: id("assigned"), at, event: event("issue.assigned", &issue, by, &Value::Null) });
        }
        let added = |label: &str| {
            entries.iter().any(|e| e["addedLabels"].as_array().is_some_and(|l| l.iter().any(|l| l["name"] == label)))
        };
        for label in issue.labels.iter().filter(|label| !added(label)) {
            let event = event("issue.labeled", &issue, by, &labeled(label));
            all.push(Happened { id: id(&format!("labeled:{label}")), at, event });
        }
    }
    for entry in entries {
        let (Some(at), Some(entry_id)) = (time(&entry["updatedAt"]).filter(|at| *at >= since), entry["id"].as_str())
        else {
            continue;
        };
        let by = &entry["actor"];
        let mut add = |id: String, kind: &str, more: Value| {
            all.push(Happened { id, at, event: event(kind, &issue, by, &more) });
        };
        if let (Some(state), Some(name)) = (entry["toState"]["id"].as_str(), entry["toState"]["name"].as_str()) {
            add(writes::status_id(&issue.id, state, Some(entry_id)), "issue.status", json!({"status": name}));
        }
        if let (Some(user), Some(name)) = (entry["toAssignee"]["id"].as_str(), entry["toAssignee"]["name"].as_str()) {
            let mine = if entry["toAssignee"]["isMe"] == true { "true" } else { "false" };
            add(
                format!("assigned:{entry_id}:{user}"),
                "issue.assigned",
                json!({"assignee": name, "assignedToMe": mine}),
            );
        }
        for label in entry["addedLabels"].as_array().into_iter().flatten() {
            if let (Some(id), Some(name)) = (label["id"].as_str(), label["name"].as_str()) {
                add(format!("labeled:{entry_id}:{id}"), "issue.labeled", labeled(name));
            }
        }
    }
    all
}

fn of_comment(node: &Value) -> Option<Happened> {
    let issue = Issue::read(&node["issue"])?;
    let more = json!({"text": node["body"], "url": node["url"]});
    Some(Happened {
        id: writes::comment_id(node["id"].as_str()?),
        at: time(&node["createdAt"])?,
        event: event("comment.created", &issue, &node["user"], &more),
    })
}
