//! Step 25: a thread is a home like a bot's chat (docs/features/conversations/questions.md). In
//! one transaction, once the host before stopped (`Store::take_over`):
//!
//! - what a thread asked goes back to that thread, its bot's own question too, as any home's does ([`questions`]);
//! - what its words hold a round by is kept under the thread, not under its task;
//! - the answers a thread was given are words passed on, as all that comes home is, which its task kept none of.

use super::SAID;
use super::into_rounds::{pairs, tasks};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute(
        &format!(
            "UPDATE entries SET data = json_set(json_remove(data, '$.botReply'), '$.relay', json('true'), '$.kept', 0)
             WHERE {SAID} AND json_valid(data) AND json_extract(data, '$.botReply') = 1"
        ),
        [],
    )?;
    tx.execute("INSERT INTO kv(k, v) VALUES('schema', '25') ON CONFLICT(k) DO UPDATE SET v = '25'", [])?;
    Ok(())
}

/// Before the steps that read questions and rounds: whom each question goes back to, in this host's words.
pub(super) fn questions(c: &Connection) -> Result<()> {
    let mut threads = HashMap::new();
    for (id, data) in pairs(c, "SELECT id, data FROM questions", [])? {
        let Ok(mut question) = serde_json::from_str::<Value>(&data) else { continue };
        if !goes_home(c, &mut question, &mut threads)? {
            continue;
        }
        c.execute("UPDATE questions SET data = ?2 WHERE id = ?1", params![id, question.to_string()])?;
    }
    if threads.is_empty() {
        return Ok(());
    }
    for (row, data) in pairs(c, "SELECT page || '#' || n, data FROM rounds", [])? {
        let Ok(mut round) = serde_json::from_str::<Value>(&data) else { continue };
        if let Some((page, n)) = row.rsplit_once('#')
            && by_thread(&mut round["levels"], &threads)
        {
            let n: i64 = n.parse()?;
            c.execute("UPDATE rounds SET data = ?3 WHERE page = ?1 AND n = ?2", params![page, n, round.to_string()])?;
        }
    }
    Ok(())
}

/// `question` as this host keeps it; `threads`: the thread of each task that asked one, by its id. Whether it changed.
fn goes_home(c: &Connection, question: &mut Value, threads: &mut HashMap<String, String>) -> Result<bool> {
    let back = &question["back"];
    let said = |key: &str| back[key].as_str().unwrap_or_default().to_owned();
    let (home, bot) = match back["to"].as_str() {
        Some("bot") => (said("bot"), said("bot")),
        Some("own") => (said("thread"), said("bot")),
        Some("thread") => {
            let (bot, task) = (said("botId"), said("taskId"));
            // One whose task is gone too has nobody but its bot left.
            let thread = thread_of(c, &bot, &task)?.unwrap_or_else(|| bot.clone());
            threads.insert(task, thread.clone());
            (thread, bot)
        }
        _ => return Ok(false),
    };
    question["back"] = json!({"to": "home", "home": home, "bot": bot});
    if question["via"] == "askChat" {
        question["via"] = "toBot".into();
    }
    for path in ["/asked", "/held", "/underWay/held"] {
        if let Some(levels) = question.pointer_mut(path) {
            by_thread(levels, threads);
        }
    }
    Ok(true)
}

/// Has what `levels` keeps under a task under its thread. Whether there was any.
fn by_thread(levels: &mut Value, threads: &HashMap<String, String>) -> bool {
    let Some(kept) = levels.as_object_mut().filter(|kept| kept.keys().any(|place| threads.contains_key(place))) else {
        return false;
    };
    let named = |(place, level)| (threads.get(&place).cloned().unwrap_or(place), level);
    *kept = std::mem::take(kept).into_iter().map(named).collect::<Map<_, _>>();
    true
}

/// The thread that works, or worked, on `task` of `bot`'s.
pub(super) fn thread_of(c: &Connection, bot: &str, task: &str) -> Result<Option<String>> {
    let tasks = tasks(c, bot)?;
    let thread = tasks.iter().find(|t| t["id"] == task).and_then(|t| t["thread"].as_str());
    if thread.is_some() {
        return Ok(thread.map(str::to_owned));
    }
    let sql = "SELECT thread FROM thread_archive WHERE bot = ?1 AND task = ?2";
    Ok(c.query_row(sql, [bot, task], |row| row.get(0)).optional()?.flatten())
}
