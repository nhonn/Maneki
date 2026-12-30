//! The commands Codex runs, for a client that can't find by itself which of them a turn left running: Windows has no
//! sessions to tell them by. Codex's shell answers while a command still runs and keeps it for the turns after; its
//! item just doesn't complete. So at each turn's end Codex is asked what it still runs
//! (`thread/backgroundTerminals/list`), and the client hears of those as background tasks, until their items complete.

use crate::events::{Task, TaskChange, TaskEnd, TaskKind};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The commands that haven't completed, by their items' ids.
#[derive(Debug, Default)]
pub struct Commands(BTreeMap<String, Command>);

#[derive(Debug)]
struct Command {
    /// The thread it runs in: the session's own, or a subagent's.
    thread: String,
    /// The client heard that it runs on.
    told: bool,
}

impl Commands {
    /// Follows one of Codex's lines. The end of a command the client heard of is news for it.
    pub fn saw(&mut self, line: &Value) -> Option<Task> {
        let params = &line["params"];
        let item = Some(&params["item"]).filter(|item| item["type"] == "commandExecution")?;
        let id = item["id"].as_str()?;
        match line["method"].as_str()? {
            "item/started" => {
                let thread = params["threadId"].as_str()?.to_owned();
                self.0.entry(id.to_owned()).or_insert(Command { thread, told: false });
                None
            }
            "item/completed" => {
                let end = if item["status"] == "completed" { TaskEnd::Completed } else { TaskEnd::Failed };
                self.0.remove(id).filter(|command| command.told).map(|_| ended(id, end))
            }
            _ => None,
        }
    }

    /// The threads with a command that hasn't completed.
    pub fn threads(&self) -> BTreeSet<String> {
        self.0.values().map(|command| command.thread.clone()).collect()
    }

    /// The processes of the `listed` commands the client hasn't heard of: the turn that just ended started those.
    pub fn unheard(&self, listed: &[Value]) -> Vec<Value> {
        let heard = |id: &str| self.0.get(id).is_some_and(|command| command.told);
        let unheard = listed.iter().filter(|terminal| !terminal["itemId"].as_str().is_some_and(heard));
        unheard.map(|terminal| terminal["processId"].clone()).collect()
    }

    /// A turn ended while Codex runs `listed` in `thread` (`None`: it refused to say, so the thread is closed or this
    /// Codex leaves nothing running): what the client hears of it.
    pub fn left(&mut self, thread: &str, listed: Option<&[Value]>) -> Vec<Task> {
        let runs = |id: &str| listed.into_iter().flatten().any(|terminal| terminal["itemId"] == *id);
        let mut news = Vec::new();
        self.0.retain(|id, command| {
            if command.thread != thread || runs(id) {
                return true;
            }
            if command.told {
                // Its item completes in a moment, or never does (a closed subagent's).
                news.push(ended(id, TaskEnd::Completed));
                return false;
            }
            listed.is_some()
        });
        for terminal in listed.into_iter().flatten() {
            let Some(id) = terminal["itemId"].as_str() else { continue };
            // One that isn't held any more completed since it was listed.
            if let Some(command) = self.0.get_mut(id).filter(|command| !command.told) {
                command.told = true;
                news.push(started(id, &terminal["command"]));
            }
        }
        news
    }

    /// Codex exited, and with it every command: the end of each the client heard of.
    pub fn lost(&mut self) -> Vec<Task> {
        let running = std::mem::take(&mut self.0);
        running.iter().filter(|(_, command)| command.told).map(|(id, _)| ended(id, TaskEnd::Lost)).collect()
    }
}

/// `command` as the model wrote it names the task, by its first line.
fn started(id: &str, command: &Value) -> Task {
    let name = command.as_str().and_then(|command| command.trim().lines().next()).unwrap_or_default().to_owned();
    let change = TaskChange::Started { kind: TaskKind::Shell, name, description: None, tool_call: Some(id.to_owned()) };
    Task { id: id.to_owned(), change, error: None }
}

fn ended(id: &str, end: TaskEnd) -> Task {
    Task { id: id.to_owned(), change: TaskChange::Ended(end), error: None }
}
