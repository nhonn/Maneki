//! `recall_task`: the bot looks back at its tasks, ended ones too, up to 30 days: those in its box and its past ones
//! (`archive::recent`).

use super::tasks::{self, Task};
use crate::analytics::{self, Event};
use crate::chat::calls::context::local_time;
use crate::hub::Hub;
use crate::store::{Store, now_ms};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};

/// Steps of a thread one page holds.
const STEPS: i64 = 30;
/// How much of one step a page carries.
const STEP: usize = 600;
/// Tasks a list holds at most, and how much of each result.
const LISTED: usize = 20;
const GIST: usize = 280;

/// What `recall_task` finds of `bot`'s tasks: the one `args` names, those with its query, or the latest.
pub(super) fn call(hub: &Hub, bot: &str, args: &Value) -> Result<Value> {
    let text = |key: &str| args[key].as_str().map(str::trim).filter(|t| !t.is_empty());
    let mut all = tasks::load(&hub.store, bot);
    let now = now_ms();
    all.retain(|i| i.ended_at.is_none_or(|at| tasks::within_past(at, now)));
    all.extend(super::archive::recent(&hub.store, bot, now - tasks::PAST_MS, tasks::PAST_MOST));
    // The user's own threads are theirs: the bot doesn't look back at them, plan threads aside (`Task::seen_by_bot`).
    all.retain(Task::seen_by_bot);
    let (by, recalled) = if let Some(id) = text("task") {
        ("task", one(hub, &all, id, args["before"].as_i64().unwrap_or(i64::MAX)))
    } else {
        let query = text("query");
        (if query.is_some() { "query" } else { "latest" }, Ok(list(&all, query)))
    };
    let outcome = match &recalled {
        Ok(found) if found["tasks"].as_array().is_some_and(Vec::is_empty) => "none",
        Ok(_) => "found",
        Err(_) => "failed",
    };
    let properties = json!({"by": by, "outcome": outcome});
    analytics::capture(hub, Event::WorkRecalled, properties.as_object().cloned().unwrap_or_default());
    recalled
}

/// Task `id` of `all` in full, with the page of its thread's steps before the seq `before`, and, while it works, its
/// thread's phase (`phase`, `awaiting`, `next`), as `work_status` shows it.
fn one(hub: &Hub, all: &[Task], id: &str, before: i64) -> Result<Value> {
    let task = all.iter().find(|i| i.id == id);
    let task = task.ok_or_else(|| anyhow!("no task {id} in the last 30 days: recall_task with query finds one"))?;
    let followed_by: Vec<&str> = all.iter().filter(|i| i.after.as_deref() == Some(id)).map(|i| i.id.as_str()).collect();
    let (steps, earlier) = match &task.thread {
        Some(thread) => steps(&hub.store, thread, before)?,
        None => (Vec::new(), None),
    };
    let mut found = json!({
        "taskId": task.id, "title": task.title, "status": task.status, "brief": task.brief,
        "usersWords": task.words, "saidSince": said_since(task), "result": task.result,
        "after": task.after, "followedBy": followed_by, "created": local_time(task.created_at),
        "started": task.started_at.map(local_time), "ended": task.ended_at.map(local_time), "steps": steps,
        "earlierSteps": earlier,
    });
    if let Some(phase) = super::phase::of(hub, task) {
        phase.put(&mut found);
    }
    Ok(found)
}

/// What was said about `task` since it was handed out: who, when and the words.
fn said_since(task: &Task) -> Vec<Value> {
    let mut said = super::later::wire(task);
    for row in &mut said {
        row["at"] = row["at"].as_i64().map(local_time).into();
    }
    said
}

/// The tasks of `all` whose title, brief or result has `query` (any case), all of them without one: what still runs
/// or waits first, then the latest to end, [`LISTED`] at most.
fn list(all: &[Task], query: Option<&str>) -> Value {
    let query = query.map(str::to_lowercase);
    let has = |i: &Task| {
        let fields = [Some(&i.title), Some(&i.brief), i.result.as_ref()];
        query.as_deref().is_none_or(|q| fields.into_iter().flatten().any(|t| t.to_lowercase().contains(q)))
    };
    let mut found: Vec<&Task> = all.iter().filter(|i| has(i)).collect();
    found.sort_by_key(|i| std::cmp::Reverse(i.ended_at.unwrap_or(i64::MAX)));
    let tasks: Vec<Value> = found
        .into_iter()
        .take(LISTED)
        .map(|i| {
            let gist = i.result.as_deref().map(|r| maneki_agent::acp::truncate(r, GIST));
            let ended = i.ended_at.map(local_time);
            json!({"taskId": i.id, "title": i.title, "status": i.status, "ended": ended, "result": gist})
        })
        .collect();
    json!({"tasks": tasks})
}

/// A page of `thread`'s steps before the seq `before`, oldest first, and the `before` for the page before it.
fn steps(store: &Store, thread: &str, before: i64) -> Result<(Vec<Value>, Option<i64>)> {
    let page = store.history(thread, before, STEPS)?;
    let earlier = page.first().map(|e| e.seq).filter(|_| page.len() == usize::try_from(STEPS).unwrap_or(0));
    let steps = page
        .iter()
        .filter_map(|e| {
            let text = match e.kind.as_str() {
                "user" | "agent" | "notice" => e.data["text"].as_str()?,
                "tool" | "permission" => e.data["title"].as_str()?,
                _ => return None,
            };
            let text = maneki_agent::acp::truncate(text, STEP);
            Some(json!({"kind": e.kind, "text": text, "status": e.data["status"]}))
        })
        .collect();
    Ok((steps, earlier))
}
