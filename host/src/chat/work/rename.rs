//! A task's title: the one name its row, its thread's header, its conversations, its cards and its reports go by. The user
//! gives it one (`renameWork`, from the thread's ⋯ menu), which stays; else it follows its work: its bot gives it one
//! with new words (`update_task`), its thread by itself (`set_name` there). A thread that ended a while ago comes back
//! into the box first, as a message to it does. A routine's run is renamed as any thread is.

use super::tasks::{self, Party, Task};
use super::thread::Refused;
use super::{MAX_TITLE, archive};
use crate::analytics::{self, Event};
use crate::chat::team::conversation;
use crate::hub::Hub;
use crate::store::{BotConfig, EntryKind, Lane};
use anyhow::Result;
use serde_json::json;

/// `title` as a task takes it: one line, trimmed, at most [`MAX_TITLE`] characters.
pub fn checked(title: &str) -> Result<String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err(Refused::error("empty", "a thread's name can't be empty"));
    }
    if title.chars().count() > MAX_TITLE {
        return Err(Refused::error("too_long", format!("a thread's name is at most {MAX_TITLE} characters")));
    }
    Ok(title)
}

/// The user names `bot`'s task `id` `title`.
pub fn rename(hub: &Hub, bot: &str, id: &str, title: &str) -> Result<()> {
    let title = checked(title)?;
    archive::bring_back(hub, bot, id)?;
    retitle(hub, bot, id, &title, Party::User).map(drop)
}

/// The running thread `thread` names its task `title` (`set_name` there). Answers the title it has, and whether that is
/// this one.
pub fn by_thread(hub: &Hub, thread: &BotConfig, title: &str) -> Result<(String, bool)> {
    let title = checked(title)?;
    let task = super::task_of(&hub.store, thread).ok_or_else(|| Refused::error("ended", "its task has ended"))?;
    let named = retitle(hub, thread.owner(), &task.id, &title, Party::Bot)?;
    counted(hub, "thread", named);
    Ok(if named { (title, true) } else { (task.title, false) })
}

/// The app that started `bot`'s task `id` names it `title`. Whether it goes by that now: not where the user named it.
pub fn title_by_app(hub: &Hub, bot: &str, id: &str, title: &str) -> Result<bool> {
    let named = retitle(hub, bot, id, &checked(title)?, Party::App)?;
    counted(hub, "app", named);
    Ok(named)
}

/// The bot of `bot`'s box names its task `id` `title`. Whether it goes by that now: not where the user named it.
pub(super) fn by_bot(hub: &Hub, bot: &str, id: &str, title: &str) -> Result<bool> {
    let named = retitle(hub, bot, id, title, Party::Bot)?;
    counted(hub, "bot", named);
    Ok(named)
}

/// `thread_renamed` for a title that isn't the user's (theirs is counted with their call, `analytics::observe`).
fn counted(hub: &Hub, by: &str, named: bool) {
    let properties = json!({"by": by, "outcome": if named { "renamed" } else { "kept" }});
    analytics::capture(hub, Event::ThreadRenamed, properties.as_object().cloned().unwrap_or_default());
}

/// `by` gives `bot`'s task `id` the title `title`, everywhere it goes by one. False where the user named it and `by` is
/// someone else: it keeps that name.
fn retitle(hub: &Hub, bot: &str, id: &str, title: &str, by: Party) -> Result<bool> {
    let thread = tasks::change(hub, bot, |tasks| {
        let task = tasks::find(tasks, id)?;
        if by != Party::User && task.title_by == Party::User {
            return Ok(None);
        }
        task.title_by = by;
        let new = task.title != title;
        if new {
            title.clone_into(&mut task.title);
            // Before the box is let go, so the last of two renames stands everywhere.
            everywhere(hub, bot, task)?;
        }
        Ok(Some(task.thread.clone().filter(|_| new)))
    })?;
    let Some(renamed_in) = thread else { return Ok(false) };
    if let Some(thread) = renamed_in {
        conversation::renamed(hub, &thread);
        // The user knows what they named it themselves.
        if by != Party::User {
            let renamed = json!({"text": format!("Renamed to {title}")});
            hub.add_entry(&Lane::main(&thread), EntryKind::Notice, hub.store.max_turn(&thread), &renamed);
        }
    }
    hub.emit_bot(bot);
    Ok(true)
}

/// What keeps `task`'s title beside it goes by the new one: its records and rounds, its cards in the chat of `bot`, and
/// the lines about it in the group it was started from.
fn everywhere(hub: &Hub, bot: &str, task: &Task) -> Result<()> {
    let (id, title) = (task.id.as_str(), task.title.as_str());
    hub.change_rounds(|c| {
        c.rename_work(id, title)?;
        if let Some(thread) = &task.thread {
            c.edit_where(bot, "$.thread.id", thread, |data| {
                let changed = data["thread"]["title"] != title;
                if changed {
                    data["thread"]["title"] = title.into();
                }
                changed
            })?;
        }
        if let Some(group) = task.chat.group() {
            c.edit_where(&group.id, "$.groupTask.task", id, |data| crate::chat::group::work::renamed(data, title))?;
        }
        Ok(())
    })
}
