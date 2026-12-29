//! `taskWords`: what a task is, as its details show it on every client: the brief it was handed out with, by whom and
//! when, and what was said about it since ([`later::wire`]). One that hasn't started has them too, and one in the
//! archive.

use super::tasks::{Source, Task};
use super::{archive, later};
use crate::analytics::{self, Event};
use crate::hub::Hub;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};

/// The words of `bot`'s task `id`. `opened`: its details have just been opened, not read again for something new.
pub fn words(hub: &Hub, bot: &str, id: &str, opened: bool) -> Result<Value> {
    let task = archive::find(&hub.store, bot, id).ok_or_else(|| anyhow!("no such task"))?;
    let said = later::wire(&task);
    if opened {
        let properties = json!({"kind": task.kind.as_str(), "status": task.status, "later": said.len()});
        analytics::capture(hub, Event::TaskWordsShown, properties.as_object().cloned().unwrap_or_default());
    }
    let (by, name) = handed_out(&task);
    Ok(json!({
        "title": task.title, "by": by, "name": name, "at": task.created_at, "brief": task.brief,
        "usersWords": task.words, "later": said,
    }))
}

/// Who `task` is from: `by`, and an app's name.
fn handed_out(task: &Task) -> (&'static str, Option<&str>) {
    match (&task.started_by, &task.source) {
        (Some(app), _) => ("app", Some(&app.label)),
        (None, Source::Bot) => ("bot", None),
        (None, Source::User) => ("user", None),
        (None, Source::Routine { .. }) => ("routine", None),
    }
}
