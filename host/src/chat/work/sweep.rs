//! The hourly look at a box that still holds work, for what no event said: a dispatcher pass that couldn't save,
//! a thread whose end never arrived. It runs in the host alone and wakes no agent unless something is lost.

use super::dispatch::{self, Standing, ThreadState};
use super::worktree;
use super::{Failure, Outcome, Status, close, end_claimed, tasks};
use crate::LockExt;
use crate::analytics::errors::host_error;
use crate::hub::Hub;
use crate::store::BotConfig;
use std::sync::Arc;
use std::time::Duration;

/// How long after the last look at a box the next one comes, while the box holds work.
const EVERY: Duration = Duration::from_hours(1);
/// Why a task whose thread is gone, and that already started again once, didn't finish.
pub const LOST: &str = "its agent stopped without finishing";

/// Sets `bot`'s next look, or none once its box holds nothing waiting or working and keeps no worktree the user may
/// still merge. Called after every dispatcher pass, so the hour counts from the last time anything happened.
pub(super) fn arm(hub: &Arc<Hub>, bot: &str) {
    let mut sweeps = hub.work.sweeps.locked();
    if let Some(old) = sweeps.remove(bot) {
        old.abort();
    }
    let tasks = tasks::load(&hub.store, bot);
    if tasks.iter().all(|i| i.status.ended()) && !worktree::any_kept(&tasks) {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    let (hub, bot) = (Arc::downgrade(hub), bot.to_owned());
    let look = runtime.spawn({
        let bot = bot.clone();
        async move {
            tokio::time::sleep(EVERY).await;
            if let Some(hub) = hub.upgrade() {
                sweep(&hub, &bot);
            }
        }
    });
    sweeps.insert(bot, look);
}

/// Looks `bot`'s box over: a working task whose thread runs no turn waits again once, then fails (as after a host
/// restart), a kept worktree goes once the user merged it, and the dispatcher takes a pass, which sets the next look
/// if work is left.
pub(super) fn sweep(hub: &Arc<Hub>, bot: &str) {
    let Some(cfg) = hub.store.bot(bot).ok().flatten().filter(|row| !row.deleted).map(|row| row.config) else { return };
    let late = overlooked(hub, &cfg);
    if late > 0 {
        tracing::warn!(bot, late, "work that could start waited for the hourly look");
        crate::analytics::work_started_late(hub, late);
    }
    let lost = tasks::change(hub, bot, |tasks| {
        let kept = worktree::kept(tasks);
        // A report the host asked for has its own deadline (`watch`), whatever runs.
        let threads: Vec<String> = tasks
            .iter()
            .filter(|i| i.status == Status::Working && i.settling.is_none())
            .filter_map(|i| i.thread.clone())
            .filter(|thread| is_lost(hub, thread))
            .collect();
        let failed = threads
            .iter()
            .filter_map(|thread| {
                tracing::warn!(bot, thread, "a thread stopped without ending its task");
                super::phase::invalid(hub, thread, "sweep");
                end_claimed(tasks, thread, Outcome::Failed(Failure::Lost, LOST.into()))
            })
            .collect::<Vec<_>>();
        Ok((failed, kept))
    });
    match lost {
        Ok((failed, kept)) => {
            for over in failed {
                close(hub, bot, over, |_| {});
            }
            for (task, worktree) in kept {
                let owner = bot.to_owned();
                worktree::settle_then(hub, bot, &task, worktree, None, move |hub| dispatch::dispatch(hub, &owner));
            }
        }
        Err(error) => host_error!(hub, "couldn't look a bot's work over", error: &error, bot),
    }
    dispatch::dispatch(hub, bot);
}

/// How many of `bot`'s waiting tasks could start now. The pass at the end of the turn they waited for should have
/// started them: it missed them, a bug. One held back for usage only waited for the limit to reset.
fn overlooked(hub: &Hub, cfg: &BotConfig) -> usize {
    let tasks = tasks::load(&hub.store, &cfg.id);
    let usage = |id: &str| tasks.iter().any(|i| i.id == id && i.usage_held);
    let could = |standing: &Standing| !matches!(standing, Standing::Wait(_));
    dispatch::standings_now(hub, cfg, &tasks).iter().filter(|(id, standing)| could(standing) && !usage(id)).count()
}

/// Whether nothing of `thread` runs: no turn of its (however long and quiet a running one is), none its actor is
/// about to resume, none about to start for what the user wrote to its thread (a task they just reopened), and it
/// waits for no answer (its chat's, another thread's).
fn is_lost(hub: &Hub, thread: &str) -> bool {
    !matches!(dispatch::thread_state(hub, thread, None), ThreadState::Busy)
        && !crate::agent::bot::resumable(&hub.store, thread)
        && !super::thread::unheard(&hub.store, thread)
        && !crate::chat::rounds::waits(hub, thread)
}
