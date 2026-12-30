//! Older threads ([older threads](../../../../docs/features/work.md#older-threads)): a box is read whole on every
//! change, so a task leaves it a week after it ended ([`super::KEEP_MS`]) for the archive, and its thread bot, once no
//! task in the box names it, is parked out of `bots`: the transcript, session and folder stay, so the thread still
//! opens, and a message reopens it as before. `threadKeepDays` (kv, the user's choice; none: [`DEFAULT_DAYS`]) deletes a
//! thread that many days after it last ended, with its transcript and own folder; a stored 0 keeps threads for good.

use super::tasks::{self, Task};
use crate::analytics::errors::host_error;
use crate::analytics::{self, Event};
use crate::hub::Hub;
use crate::store::{Archived, BotConfig, Store, now_ms};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

/// The kv key of how many days after it last ended a thread is deleted, 0 never; none: the user never chose.
const KEEP_DAYS: &str = "threadKeepDays";
/// How many days a computer whose user never chose keeps a thread after it last ended.
const DEFAULT_DAYS: u32 = 30;
/// The most days the user may pick: about ten years.
const MOST_DAYS: u32 = 3650;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How often the archive is looked over while the host runs, besides at its start and when the choice changes.
const EVERY: Duration = Duration::from_hours(24);
/// Older threads one page holds at most.
const PAGE: usize = 30;
/// Where tasks went before the archive (`recall_task`'s past): moved in once.
const OLD_PAST: &str = "work-past.";

/// How many days after it last ended a thread is deleted; 0: never.
pub fn keep_days(store: &Store) -> u32 {
    chosen_days(store).unwrap_or(DEFAULT_DAYS)
}

/// The days the user chose, 0 included; none while they never chose ([`DEFAULT_DAYS`] applies).
fn chosen_days(store: &Store) -> Option<u32> {
    store.kv_get(KEEP_DAYS).and_then(|days| days.parse().ok())
}

/// The user's choice: 0 keeps threads for good, else a week to [`MOST_DAYS`] (a thread is in its box its first week).
/// What is older goes now; then apps connected hear a `threadKeepDays` event, the others in their next `hello`.
pub fn set_keep_days(hub: &Arc<Hub>, days: u32) -> Result<()> {
    ensure!(days == 0 || (7..=MOST_DAYS).contains(&days), "keep threads for good (0) or 7 to {MOST_DAYS} days");
    // Kept even when 0 or the default: a choice stays the user's, whatever the default becomes.
    hub.store.kv_set(KEEP_DAYS, &days.to_string())?;
    delete_old(hub);
    announce(hub);
    Ok(())
}

/// The `threadKeepDays` event: apps list their older threads again, without the ones just deleted.
fn announce(hub: &Hub) {
    let _ = hub.events.send(json!({"type": "threadKeepDays", "days": keep_days(&hub.store)}));
}

/// `old`, tasks leaving `bot`'s box (`left`: what stays in it), go to the archive, and the thread bots no task in the
/// box names any more are parked. Refused when the archive can't keep them: they stay in the box.
pub(super) fn put(hub: &Hub, bot: &str, old: &[Task], left: &[Task]) -> Result<()> {
    if old.is_empty() {
        return Ok(());
    }
    let rows: Vec<_> = old
        .iter()
        .filter_map(|task| {
            let data = serde_json::to_string(&Task { report: None, earlier: Vec::new(), ..task.clone() }).ok()?;
            Some((task.id.clone(), task.thread.clone(), task.ended_at.unwrap_or_else(now_ms), data))
        })
        .collect();
    hub.store.archive_tasks(bot, &rows)?;
    let named: BTreeSet<&str> = left.iter().filter_map(|i| i.thread.as_deref()).collect();
    let threads: BTreeSet<&str> =
        old.iter().filter_map(|i| i.thread.as_deref()).filter(|t| !named.contains(t)).collect();
    for thread in threads {
        let Ok(Some(row)) = hub.store.bot(thread) else { continue };
        if row.deleted {
            continue;
        }
        hub.stop_actor(thread);
        if let Err(error) = hub.store.park_thread(&row.config) {
            tracing::warn!(thread, error = format!("{error:#}"), "couldn't park a thread");
        }
    }
    Ok(())
}

/// `bot`'s task `id` back in its box from the archive, with its thread, for the user to write to it, try it again or
/// remove it. Nothing when it is in the box.
pub fn bring_back(hub: &Hub, bot: &str, id: &str) -> Result<()> {
    if tasks::load(&hub.store, bot).iter().any(|i| i.id == id) {
        return Ok(());
    }
    // Under the box's lock: the dispatcher never sees the thread back without the task that names it, and the task
    // leaves the archive only on its way into the box.
    tasks::change(hub, bot, |tasks| {
        if tasks.iter().any(|i| i.id == id) {
            return Ok(());
        }
        let Some(data) = hub.store.archived_task(bot, id)? else { return Ok(()) };
        let mut task: Task = serde_json::from_str(&data)?;
        let thread = task.thread.clone();
        if let Some(thread) = &thread {
            hub.store.unpark_thread(thread)?;
            // What the thread keeps of its own as it last had it, not as this task left it: the user may have changed
            // it since (`setThreadOptions` changes the tasks in the box only).
            if let Some(own) = latest_own(&hub.store, bot, tasks, thread) {
                task.setup.keep_own(own);
            }
        }
        hub.store.unarchive_task(bot, id)?;
        tasks.push(task);
        // As its bot is now: no change of the bot's reached it while it was parked.
        if let Some(thread) = &thread {
            super::follow_now(hub, bot, tasks, thread);
        }
        Ok(())
    })
}

/// What `thread` last kept of its own: as its tasks in the box keep it, else as its newest archived task did.
fn latest_own(store: &Store, bot: &str, tasks: &[Task], thread: &str) -> Option<tasks::Own> {
    if tasks.iter().any(|t| t.thread.as_deref() == Some(thread)) {
        return Some(tasks::own_of(tasks, thread));
    }
    last_of(store, bot, thread).map(|last| tasks::own_of(std::slice::from_ref(&last), thread))
}

/// [`bring_back`], once `check` lets an archived task `id` out: a refused one stays in the archive, its thread parked.
pub(super) fn bring_back_if(hub: &Hub, bot: &str, id: &str, check: impl FnOnce(&Task) -> Result<()>) -> Result<()> {
    if let Some(archived) = task(&hub.store, bot, id) {
        check(&archived)?;
    }
    bring_back(hub, bot, id)
}

/// An archived task as kept; one that can't be read is left out, and said.
fn read(data: &str) -> Option<Task> {
    serde_json::from_str(data)
        .inspect_err(|error| tracing::warn!(error = format!("{error:#}"), "couldn't read an archived task"))
        .ok()
}

/// Thread bot `id` of `bot`'s, parked or not.
pub(crate) fn thread(store: &Store, bot: &str, id: &str) -> Option<BotConfig> {
    let row = store.bot(id).ok().flatten().filter(|r| !r.deleted).map(|r| r.config);
    row.or_else(|| store.parked_thread(id).ok().flatten()).filter(|c| c.thread_of.as_deref() == Some(bot))
}

/// `bot`'s archived task `id`.
pub(super) fn task(store: &Store, bot: &str, id: &str) -> Option<Task> {
    read(&store.archived_task(bot, id).ok().flatten()?)
}

/// `bot`'s task `id`, in its box or the archive.
pub(super) fn find(store: &Store, bot: &str, id: &str) -> Option<Task> {
    tasks::load(store, bot).into_iter().find(|t| t.id == id).or_else(|| task(store, bot, id))
}

/// The archived task `thread` worked last, of `bot`'s.
pub(super) fn last_of(store: &Store, bot: &str, thread: &str) -> Option<Task> {
    let all = store.archived_by_thread(bot, thread).ok()?;
    all.iter().find_map(|data| read(data))
}

/// `bot`'s archived tasks that ended at `since` or later, newest first, `most` at most (`recall_task`).
pub(super) fn recent(store: &Store, bot: &str, since: i64, most: usize) -> Vec<Task> {
    let all = store.archived_of(bot, since, i64::try_from(most).unwrap_or(i64::MAX)).unwrap_or_default();
    all.iter().filter_map(|data| read(data)).collect()
}

/// A deleted bot's archive goes with it, and its parked threads with their transcripts.
pub(super) fn forget(hub: &Hub, bot: &str) {
    let old: Vec<Task> = match hub.store.drop_archived_of(bot) {
        Ok(all) => all.iter().filter_map(|data| read(data)).collect(),
        Err(error) => {
            tracing::warn!(bot, error = format!("{error:#}"), "couldn't drop a bot's archive");
            Vec::new()
        }
    };
    super::plain::forget_folders(&old);
    super::plan::forget(&old);
    for thread in hub.store.parked_of(bot).unwrap_or_default() {
        delete_parked(hub, &thread);
    }
}

/// Parked thread `id` goes for good, as a thread bot does (`Hub::delete_bot`).
fn delete_parked(hub: &Hub, id: &str) {
    let deleted = hub.store.unpark_thread(id).and_then(|_| hub.delete_bot(id));
    if let Err(error) = deleted {
        tracing::warn!(thread = id, error = format!("{error:#}"), "couldn't remove an old thread");
    }
}

/// The threads that last ended longer ago than the user keeps them go, and apps connected list theirs again.
pub fn prune(hub: &Arc<Hub>) {
    if delete_old(hub) {
        announce(hub);
    }
}

/// The threads that last ended longer ago than the user keeps them go, with their transcripts and own folders;
/// whether any went.
fn delete_old(hub: &Arc<Hub>) -> bool {
    let chosen = chosen_days(&hub.store);
    let days = chosen.unwrap_or(DEFAULT_DAYS);
    if days == 0 {
        return false;
    }
    let before = now_ms() - i64::from(days) * DAY_MS;
    let old = match hub.store.drop_archived_before(before) {
        Ok(old) => old,
        Err(error) => {
            host_error!(hub, "couldn't delete old threads", error: &error);
            return false;
        }
    };
    if old.is_empty() {
        return false;
    }
    let old = keep_plans_for_work(hub, old);
    if old.is_empty() {
        return false;
    }
    let tasks: Vec<Task> = old.iter().filter_map(|a| read(&a.data)).collect();
    super::plain::forget_folders(&tasks);
    super::plan::forget(&tasks);
    super::worktree::leave(Some(hub), &tasks);
    let threads: BTreeSet<&str> = tasks.iter().filter_map(|t| t.thread.as_deref()).collect();
    for thread in threads {
        // A thread that worked a later task stays with it.
        if !hub.store.thread_archived(thread).unwrap_or(true) && hub.store.bot(thread).ok().flatten().is_none() {
            delete_parked(hub, thread);
        }
    }
    let count = tasks.len();
    tracing::info!(count, days, "deleted old threads");
    let properties = json!({"count": count, "days": days, "default": chosen.is_none()});
    analytics::capture(hub, Event::ThreadsDeleted, properties.as_object().cloned().unwrap_or_default());
    true
}

/// Of `old`, the tasks to delete: a plan whose work still exists (in its bot's box or archive) goes back to the
/// archive, kept as long as that work is.
fn keep_plans_for_work(hub: &Hub, old: Vec<Archived>) -> Vec<Archived> {
    let mut gone = Vec::new();
    for archived in old {
        let plan = read(&archived.data);
        let exists = |id: &str| {
            tasks::load(&hub.store, &archived.bot).iter().any(|t| t.id == id)
                || task(&hub.store, &archived.bot, id).is_some()
        };
        match plan.filter(|t| super::plan::kept_for_work(t, exists)) {
            Some(plan) => {
                let row =
                    (plan.id.clone(), plan.thread.clone(), plan.ended_at.unwrap_or_else(now_ms), archived.data.clone());
                if let Err(error) = hub.store.archive_tasks(&archived.bot, &[row]) {
                    tracing::warn!(task = plan.id, error = format!("{error:#}"), "couldn't keep a plan for its work");
                    gone.push(archived);
                }
            }
            None => gone.push(archived),
        }
    }
    gone
}

/// `olderThreads`: the ended threads of `only` bot, or of every bot on the computer, that ended before `before` (none:
/// the first page), newest first, [`PAGE`] at a time but never splitting the ones that ended at once; the wire carries
/// only the last day's. Each is its bot's `work` row with `botId`.
pub fn older(hub: &Hub, only: Option<&str>, before: Option<i64>) -> Result<Value> {
    let (threads, more) = older_page(hub, only, before.unwrap_or(i64::MAX))?;
    let properties = json!({"count": threads.len(), "more": more, "first": before.is_none()});
    analytics::capture(hub, Event::OlderThreadsListed, properties.as_object().cloned().unwrap_or_default());
    Ok(json!({"threads": threads, "more": more}))
}

/// [`older`]'s page, newest first, and whether more come after it.
pub fn older_page(hub: &Hub, only: Option<&str>, before: i64) -> Result<(Vec<Value>, bool)> {
    let lives = |bot: &str| hub.store.bot(bot).ok().flatten().is_some_and(|r| !r.deleted);
    let mut found: Vec<(String, Task)> = tasks::bots(&hub.store)
        .into_iter()
        .filter(|bot| only.is_none_or(|only| only == bot) && lives(bot))
        .flat_map(|bot| {
            let ended = tasks::load(&hub.store, &bot).into_iter().filter(|t| t.status.ended());
            ended.map(move |task| (bot.clone(), task)).collect::<Vec<_>>()
        })
        .filter(|(_, task)| task.ended_at.is_some_and(|at| at < before))
        .collect();
    let page = i64::try_from(PAGE + 1).unwrap_or(i64::MAX);
    let add = |archived: Vec<Archived>, found: &mut Vec<(String, Task)>| {
        for a in archived {
            if let Some(task) = read(&a.data)
                && lives(&a.bot)
                && !found.iter().any(|(bot, t)| *bot == a.bot && t.id == task.id)
            {
                found.push((a.bot, task));
            }
        }
    };
    add(hub.store.archived_before(only, before, page)?, &mut found);
    found.sort_by_key(|(_, task)| std::cmp::Reverse(task.ended_at));
    let more = found.len() > PAGE;
    // The next page asks before the last row's end: every other that ended then comes on this one.
    if let Some(edge) = found.get(PAGE.saturating_sub(1)).and_then(|(_, t)| t.ended_at)
        && more
    {
        found.retain(|(_, t)| t.ended_at >= Some(edge));
        add(hub.store.archived_at(only, edge)?, &mut found);
    } else {
        found.truncate(PAGE);
    }
    let own = tasks::own_approvals(found.iter().map(|(_, task)| task));
    let threads: Vec<Value> = found
        .into_iter()
        .map(|(bot, task)| {
            let thread = task.thread.as_deref().and_then(|id| thread(&hub.store, &bot, id));
            let on = thread.as_ref().map(|c| tasks::runs(hub, c));
            let context = task.thread.as_deref().and_then(|id| super::context_use::wire(&hub.store, id));
            let status = task.status;
            let own_approval = tasks::keeps_own(&task, &own);
            let runs_on = on.as_ref().map(|on| on.agent.clone());
            let plan = super::plan::row_fields(&hub.store, &task, status);
            let mut row = tasks::row(&task, status, "", None, false, thread.as_ref().map(|c| &c.cwd), runs_on);
            if let Some(fields) = row.as_object_mut() {
                fields.extend(plan);
            }
            // No plan ring: an older thread's row is paged once and kept, so a reading couldn't move it; it shows one again
            // once it works again, back in its bot's `work`.
            if let Some(on) = on {
                on.put(&mut row, own_approval);
            }
            if let Some(context) = context {
                row["context"] = context;
            }
            row["botId"] = bot.into();
            row
        })
        .collect();
    Ok((threads, more))
}

/// Every box's tasks that ended over a week ago go to the archive, then what the user keeps no longer goes; once a
/// day for as long as the host runs (host start does both itself).
pub fn look_daily(hub: &Arc<Hub>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    let hub = Arc::downgrade(hub);
    runtime.spawn(async move {
        loop {
            tokio::time::sleep(EVERY).await;
            let Some(hub) = hub.upgrade() else { return };
            let looked = tokio::task::spawn_blocking(move || {
                for bot in tasks::bots(&hub.store) {
                    super::age(&hub, &bot);
                }
                prune(&hub);
            });
            if let Err(error) = looked.await {
                tracing::warn!(error = format!("{error:#}"), "the daily look at old threads failed");
            }
        }
    });
}

/// The tasks a host from before the archive kept for `recall_task` (`work-past.<bot>`) move into it, once.
pub(super) fn move_old_past(hub: &Hub) {
    for key in hub.store.kv_prefix(OLD_PAST) {
        let Some(bot) = key.strip_prefix(OLD_PAST) else { continue };
        let old: Vec<Task> =
            hub.store.kv_get(&key).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
        // The box keeps a thread a task in it still names.
        let left = tasks::load(&hub.store, bot);
        if let Err(error) = put(hub, bot, &old, &left).and_then(|()| hub.store.kv_delete(&key)) {
            tracing::warn!(bot, error = format!("{error:#}"), "couldn't move a bot's past tasks");
        }
    }
}
