//! What the user has seen of the threads they started: each one's dot (`work[].dot`,
//! [notification dots](../../../../docs/design/notification-dots.md)). Only a thread the user started notifies; one
//! a bot started (its `add_task`, a routine's run, another bot's request) shows its status mark and nothing else.
//!
//! A thread's messages are read up to its thread bot's `read_rev`, as a chat's are (`Store::badge`); how it ended is
//! seen once the user looks after it ended (`Task::read_at`). Both move only on `markRead` with the thread's id, from
//! any device, so seen on one is seen on all.

use super::tasks::{self, Status, Task};
use crate::analytics::Event;
use crate::hub::{Dot, Hub};
use crate::store::{BotConfig, Store, now_ms};
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// The first start of a host with dots (`{rev, at}`): what came before counts as seen, so an upgrade lights up no
/// thread that ended or spoke before it.
const SINCE: &str = "dots.since";

#[derive(Serialize, Deserialize, Clone, Copy)]
pub(super) struct Since {
    rev: i64,
    at: i64,
}

/// When dots began; read once per pass over a bot's tasks and handed to [`dot`].
pub(super) fn since(store: &Store) -> Since {
    if let Some(since) = store.kv_get(SINCE).and_then(|v| serde_json::from_str(&v).ok()) {
        return since;
    }
    let since = Since { rev: store.current_rev(), at: now_ms() };
    let saved = serde_json::to_string(&since).map_err(anyhow::Error::from).and_then(|v| store.kv_set(SINCE, &v));
    if let Err(error) = saved {
        tracing::warn!(error = format!("{error:#}"), "couldn't save when thread dots began");
    }
    since
}

/// `task`'s dot as it reads now (`status`: with its thread's card), when the user started it: amber while it needs
/// them, red when it failed or was stopped since they last looked, white when it isn't working and its thread said
/// something since or it finished since (a working thread's row shows its spinner, so it waits for the end to go
/// white). None for a thread a bot started.
pub(super) fn dot(store: &Store, since: Since, task: &Task, status: Status) -> Option<Dot> {
    if !task.source.is_user() || status == Status::Working {
        return None;
    }
    if status == Status::NeedsYou {
        return Some(Dot::NeedsYou);
    }
    let looked = task.read_at.unwrap_or(0).max(since.at);
    let ended_since = task.ended_at.is_some_and(|at| at > looked);
    if matches!(status, Status::Failed | Status::Stopped) && ended_since {
        return Some(Dot::Failed);
    }
    let said = task.thread.as_deref().is_some_and(|thread| {
        let read_rev = store.bot(thread).ok().flatten().map_or(0, |row| row.read_rev).max(since.rev);
        store.badge(thread, read_rev).unseen() > 0
    });
    (said || (status == Status::Done && ended_since)).then_some(Dot::Unread)
}

/// Whether `task` is a thread the user started, on thread `thread`.
fn is_users(task: &Task, thread: &str) -> bool {
    task.source.is_user() && task.thread.as_deref() == Some(thread)
}

/// Whether `thread` is a box thread the user started: only those alert anyone. A thread a bot started stays quiet;
/// its cards are in its bot's chat, which alerts for them.
pub fn user_started(store: &Store, thread: &BotConfig) -> bool {
    let Some(bot) = thread.thread_of.as_deref().filter(|_| thread.in_box()) else { return false };
    tasks::load(store, bot).iter().any(|task| is_users(task, &thread.id))
}

/// Where an alert about a card thread `thread` posted in `chat` takes the user: the thread, when they started it
/// (its page shows the card, and one without a bot has no chat to open), else the bot's chat the card is in.
pub fn card_alert_target(store: &Store, thread: &BotConfig, chat: BotConfig) -> BotConfig {
    if user_started(store, thread) { thread.clone() } else { chat }
}

/// The user looked at thread `thread` (`markRead` with its id): its red or white dot goes, on every device. A card
/// still waiting keeps it amber; nothing new is a no-op, so clients may call it whenever the thread is on screen.
pub fn mark_seen(hub: &Hub, thread: &str) -> Result<()> {
    let Some(bot) = hub.store.bot(thread)?.and_then(|row| row.config.thread_of) else {
        return Ok(()); // gone, or parked with the older threads: nothing of it shows a dot
    };
    let tasks = tasks::load(&hub.store, &bot);
    let since = since(&hub.store);
    let dots =
        tasks.iter().filter(|task| is_users(task, thread)).filter_map(|task| dot(&hub.store, since, task, task.status));
    let Some(was) = dots.into_iter().find(|dot| dot.clears_on_open()) else {
        return Ok(());
    };
    hub.store.mark_read(thread)?;
    let now = now_ms();
    tasks::change(hub, &bot, |tasks| {
        for task in tasks.iter_mut().filter(|task| is_users(task, thread)) {
            task.read_at = Some(now);
        }
        Ok(())
    })?;
    hub.emit_bot(&bot);
    let properties = serde_json::json!({"dot": was});
    crate::analytics::capture(hub, Event::ThreadSeen, properties.as_object().cloned().unwrap_or_default());
    Ok(())
}
