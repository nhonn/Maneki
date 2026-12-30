//! What the user (the API) and the bot (`steer_task`) do to when a task runs: move it first, start it now, stop it, drop
//! it, try it again. What it is to do changes in `update`.

use super::dispatch::{Capacity, Standing, Wait};
use super::tasks::{self, Kind, Party, Status, Task, find};
use super::{dispatch, ended, sources, task_over};
use crate::hub::Hub;
use crate::store::{BotConfig, now_ms};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// What is done to a task: `work_steered`'s `how`.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum Steer {
    First,
    Start,
    Stop,
    /// The user's alone, as is `Retry`.
    Drop,
    Retry,
    /// The user's alone: Start anyway, past the usage guard, never making work give way.
    Anyway,
}

impl Steer {
    /// The steer an API method asks for.
    pub fn of_method(method: &str) -> Option<Self> {
        Some(match method {
            "workFirst" => Self::First,
            "workCutIn" => Self::Start,
            "stopWork" => Self::Stop,
            "dropWork" => Self::Drop,
            "retryWork" => Self::Retry,
            "workStartAnyway" => Self::Anyway,
            _ => return None,
        })
    }
}

/// The settings of live bot `bot`.
pub(super) fn config(hub: &Hub, bot: &str) -> Result<BotConfig> {
    Ok(hub.store.bot(bot)?.filter(|r| !r.deleted).ok_or_else(|| anyhow!("unknown bot"))?.config)
}

fn waiting<'a>(tasks: &'a mut [Task], id: &str) -> Result<&'a mut Task> {
    let task = find(tasks, id)?;
    if task.status != Status::Waiting {
        bail!("\"{}\" isn't waiting", task.title);
    }
    Ok(task)
}

/// Closes the work of the threads that gave their task up, then looks over the box.
fn settle(hub: &Arc<Hub>, bot: &str, released: Option<String>) {
    if let Some(thread) = released {
        super::thread::answers_left(hub, &thread);
        // Its turn's end clears it away; with no turn running, the dispatcher does at once.
        let _ = hub.stop_bot(&thread);
    }
    dispatch(hub, bot);
}

/// A waiting task moves to the front. Order only.
pub fn first(hub: &Arc<Hub>, bot: &str, id: &str) -> Result<()> {
    tasks::change(hub, bot, |tasks| {
        let front = tasks::front(tasks);
        waiting(tasks, id)?.order = front;
        Ok(())
    })?;
    settle(hub, bot, None);
    Ok(())
}

/// `task` gives its thread up to start again later. What the user wrote to its thread and no turn took yet goes with
/// it, as what they said since (the closed thread's Stop takes those messages back). The thread, to close.
fn release(hub: &Hub, task: &mut Task, front: i64) -> Option<String> {
    let thread = task.thread.clone();
    if let Some(thread) = &thread {
        super::thread::carry(&hub.store, task, thread);
        task_over(hub, thread, None);
    }
    task.set_aside(front);
    thread
}

/// Sets `gives_way` aside, if any, and puts `id` first. The thread that gave its task up, to close.
fn give_way(hub: &Hub, tasks: &mut [Task], id: &str, gives_way: Option<&str>) -> Result<Option<String>> {
    let mut released = None;
    if let Some(gives_way) = gives_way {
        let front = tasks::front(tasks);
        let task = find(tasks, gives_way)?;
        released = release(hub, task, front);
        task.cut_in = true;
    }
    let front = tasks::front(tasks);
    find(tasks, id)?.order = front;
    Ok(released)
}

/// The working task that gives way to one cutting in: `instead_of`, else the one that started last. Only the bot's
/// own work in one of its seats gives way: it starts again later, which a routine run or a request never does, and a
/// thread the user started, or one that only waits for an answer, frees no seat. Never `followed`, the work the task was to go on after: it cuts in to run
/// beside it.
fn giver(hub: &Hub, tasks: &mut [Task], instead_of: Option<&str>, followed: Option<&str>) -> Result<Option<String>> {
    let Some(named) = instead_of else {
        let working =
            dispatch::at_work(hub, tasks, None).filter(|i| i.source.is_bot() && Some(i.id.as_str()) != followed);
        return Ok(working.max_by_key(|i| i.started_at).map(|i| i.id.clone()));
    };
    let task = find(tasks, named)?;
    if task.status != Status::Working {
        bail!("\"{}\" isn't working: nothing to give way", task.title);
    }
    if task.thread.as_deref().is_some_and(|thread| dispatch::only_waits(hub, thread, None)) {
        bail!("\"{}\" only waits for an answer: it takes no seat meanwhile, so it can't give way", task.title);
    }
    if task.source.is_user() {
        bail!("\"{}\" is a thread the user started: it takes no seat, so it can't give way", task.title);
    }
    if !task.source.own() {
        bail!("\"{}\" is a routine run or another bot's request: it can't give way, stop it instead", task.title);
    }
    if followed == Some(named) {
        bail!("\"{}\" is the work it follows: it starts beside it, so name another to give way", task.title);
    }
    Ok(Some(named.to_owned()))
}

/// A waiting task starts now. One that follows unfinished work (`after`) stops following it once it starts: it works
/// in a thread of its own, in the project that work was given, and that work never gives way to it. With every thread
/// busy a working task gives way (`instead_of`, else the one that started last): its thread is closed, and it waits at
/// the front to start again in a new session. With a thread free, or when the task couldn't start anyway (no work can
/// give way, it waits for usage), this is [`first`], and it still follows what it followed.
pub fn cut_in(hub: &Arc<Hub>, bot: &str, id: &str, instead_of: Option<&str>) -> Result<()> {
    let cfg = config(hub, bot)?;
    let released = tasks::change(hub, bot, |tasks| cut_in_box(hub, &cfg, tasks, id, instead_of))?;
    settle(hub, bot, released);
    Ok(())
}

/// [`cut_in`] in `cfg`'s box `tasks`: the thread that gave its task up, to close.
fn cut_in_box(
    hub: &Hub,
    cfg: &BotConfig,
    tasks: &mut [Task],
    id: &str,
    instead_of: Option<&str>,
) -> Result<Option<String>> {
    waiting(tasks, id)?;
    let before = standing(hub, cfg, tasks, id, None);
    let follows = before == Some(Standing::Wait(Wait::After));
    let followed = find(tasks, id)?.after.clone().filter(|_| follows);
    let full = dispatch::capacity(hub, cfg, tasks, None).free == 0;
    let gives_way = giver(hub, tasks, instead_of, followed.as_deref())?.filter(|_| full);
    // Tried on a copy first: a session is only closed, and what it follows let go, for a task that then starts.
    let mut freed = tasks.to_vec();
    if follows {
        stop_following(&mut freed, id)?;
    }
    let closed = give_way(hub, &mut freed, id, gives_way.as_deref())?;
    // The bot's own turn (it may be the one steering) only delays the start, and so does the closed thread's
    // while it stops.
    // A follow-up whose thread is idle goes on there once a seat is free.
    let starts = matches!(
        standing(hub, cfg, &freed, id, closed.as_deref()),
        Some(Standing::Start | Standing::Join(_) | Standing::Again)
    );
    if starts && follows {
        stop_following(tasks, id)?;
    }
    give_way(hub, tasks, id, gives_way.as_deref().filter(|_| starts))
}

/// Start anyway (`workStartAnyway`, the user's alone): waiting task `id` goes past the usage guard (`pastLimit`) and to
/// the front. It starts beside what runs, in a free seat or as a thread the user started (which takes none); nothing
/// ever gives way to it. Once every seat is taken (another app started one first), it waits first in line for a seat.
pub fn start_anyway(hub: &Arc<Hub>, bot: &str, id: &str) -> Result<()> {
    let cfg = config(hub, bot)?;
    tasks::change(hub, bot, |tasks| start_anyway_box(hub, &cfg, tasks, id))?;
    settle(hub, bot, None);
    Ok(())
}

/// [`start_anyway`] in `cfg`'s box `tasks`.
fn start_anyway_box(hub: &Hub, cfg: &BotConfig, tasks: &mut [Task], id: &str) -> Result<()> {
    waiting(tasks, id)?;
    if standing(hub, cfg, tasks, id, None) == Some(Standing::Wait(Wait::Usage)) {
        dispatch::usage_guard(hub, cfg, dispatch::GuardAction::StartedAnyway);
    }
    let front = tasks::front(tasks);
    let task = waiting(tasks, id)?;
    task.past_limit = true;
    task.order = front;
    Ok(())
}

/// Where waiting task `id` of `tasks` stands once the bot's own turn is over (`closed`: a thread that gave it way, still
/// stopping).
fn standing(hub: &Hub, cfg: &BotConfig, tasks: &[Task], id: &str, closed: Option<&str>) -> Option<Standing> {
    let capacity = Capacity { chat_free: true, ..dispatch::capacity(hub, cfg, tasks, closed) };
    let standings = dispatch::standings(
        tasks,
        &capacity,
        |thread| dispatch::thread_state(hub, thread, None),
        |task| dispatch::held(hub, task),
    );
    standings.into_iter().find(|(task, _)| task == id).map(|(_, standing)| standing)
}

/// Waiting task `id` no longer follows the task it was to go on after: it works in that task's project, not its thread.
fn stop_following(tasks: &mut [Task], id: &str) -> Result<()> {
    let before = find(tasks, id)?.after.take();
    let project = before.and_then(|before| project_of(tasks, &before));
    let task = find(tasks, id)?;
    if task.setup.cwd.is_none() {
        task.setup.cwd = project;
    }
    Ok(())
}

/// The project task `id` works in when it names none: the one of the work it follows, down the chain
/// (`dispatch::keep_setup` passes it on only as each one joins its thread). The chain ends at a task that started (its
/// project was settled then) and at one that failed or was stopped (what follows it starts on its own). None: the
/// bot's default.
fn project_of(tasks: &[Task], id: &str) -> Option<String> {
    let mut at = tasks.iter().find(|i| i.id == id);
    // A chain is as long as the box at most: a loop in it stops there.
    for _ in 0..tasks.len() {
        let task = at?;
        if let Some(cwd) = &task.setup.cwd {
            return Some(cwd.clone());
        }
        if task.status != Status::Waiting {
            return None;
        }
        at = task
            .after
            .as_deref()
            .and_then(|before| tasks.iter().find(|i| i.id == before))
            .filter(|before| !matches!(before.status, Status::Failed | Status::Stopped));
    }
    None
}

/// Why `bot`'s task `id` still waits after `steer_task start`, in words for the bot; none once it works.
pub(super) fn still_waits(hub: &Hub, bot: &str, id: &str) -> Option<String> {
    let cfg = config(hub, bot).ok()?;
    let mut tasks = tasks::load(&hub.store, bot);
    let task = tasks.iter().find(|i| i.id == id && i.status == Status::Waiting)?;
    if dispatch::held(hub, task) {
        return Some(HELD.into());
    }
    let note = match standing(hub, &cfg, &tasks, id, None)? {
        Standing::Start | Standing::Join(_) | Standing::Again => AFTER_TURN,
        Standing::Wait(Wait::Usage) => {
            return Some(format!(
                "It would start now, but the agent is near its usage limit: {}",
                dispatch::usage_guard_note(&cfg)
            ));
        }
        Standing::Wait(Wait::After) => FOLLOWS,
        // Dispatch never stands a task on a limit's reset: only its thread's turn waits for one (`tasks::shown`).
        Standing::Wait(Wait::LimitReset { .. }) => LIMIT_RESET,
        // A thread that gave way, or was told to stop, still ends its turn.
        Standing::Wait(Wait::Next | Wait::Behind { .. })
            if dispatch::capacity(hub, &cfg, &tasks, None).running > dispatch::at_work(hub, &tasks, None).count() =>
        {
            STOPPING
        }
        // Its own work could give way, yet one seat freed would leave none: more works than the ceiling.
        Standing::Wait(Wait::Next | Wait::Behind { .. }) if giver(hub, &mut tasks, None, None).ok()?.is_some() => OVER,
        Standing::Wait(Wait::Next | Wait::Behind { .. }) => NO_GIVER,
    };
    Some(note.into())
}

const LIMIT_RESET: &str = "Every agent its thread runs on is out of usage: it goes out again by itself when the first \
                           limit resets.";
const AFTER_TURN: &str = "It is first in line and starts as soon as this turn of yours ends: work never starts during \
                          your own turn.";
const FOLLOWS: &str = "It still follows the unfinished work named in its after, since no seat is free beside it and \
                       that work doesn't give way to it: it goes on in that work's thread once it is done. To start it \
                       now, name another working task with insteadOf, or stop one with steer_task stop.";
const STOPPING: &str = "It is first in line and takes the next seat that frees: the work that gave way to it, or was \
                        told to stop, still ends its turn first.";
const OVER: &str = "It is first in line, but more work runs than Threads at once allows (the user wrote to a thread \
                    that had ended, or lowered the number), so even one giving way would leave no seat free: it starts \
                    once enough of it ends.";
const NO_GIVER: &str = "It is first in line, but every seat is taken by work that can't give way (a routine's run or \
                        another bot's request): it starts when one ends. Stop one with steer_task stop to start it now.";
const HELD: &str = "It is first in line, but can't start yet: a run of its routine is under way, or the worktree it \
                    had is still being looked over.";

/// The user stops one of `bot`'s tasks, or every one that is working or waiting (`None`) ([`stop_by`]).
pub fn stop(hub: &Arc<Hub>, bot: &str, id: Option<&str>) -> Result<()> {
    stop_by(hub, bot, id, Party::User)
}

/// Stops one of `bot`'s tasks, or every one that is working or waiting (`None`). What a thread already changed stays.
/// A plan's open start card ends with it: nothing starts from a stopped plan. Work that waited to be taken up again has
/// what it came to before.
pub fn stop_by(hub: &Arc<Hub>, bot: &str, id: Option<&str>, by: Party) -> Result<()> {
    let stopped = tasks::change(hub, bot, |tasks| {
        // An open plan named by its id stops too: between its turns it reads done, but it is still open.
        let named = |i: &Task| id.is_some_and(|id| i.id == id);
        let stoppable = |i: &Task| !i.status.ended() || (named(i) && super::plan::is_open(i));
        if let Some(id) = id
            && !stoppable(find(tasks, id)?)
        {
            bail!("that work has already ended");
        }
        let now = now_ms();
        let live = tasks.iter_mut().filter(|i| stoppable(i) && (id.is_none() || named(i)));
        Ok(live
            .map(|task| {
                let thread = task.thread.clone().filter(|_| task.status == Status::Working);
                // Its turn ended already, and `work_finished` said so then.
                let was_open = super::plan::is_open(task);
                if task.waits_in_thread() {
                    task.result.clone_from(&task.said);
                    task.prior_done = None;
                }
                task.status = Status::Stopped;
                // A plan its bot stops is still news to the user.
                task.stopped_by = Some(by);
                task.ended_at = Some(now);
                // Its report from before is on its way already: that isn't how this ended.
                task.came_to(None);
                // The user stopped a thread of their own: they know, so it isn't news.
                if task.source.is_user() && by == Party::User {
                    task.read_at = Some(now);
                }
                // Under the box's lock, so it comes before any message the user writes to its thread from here,
                // which reopens it: its Stop drops only what waited in the thread until now.
                if let Some(thread) = thread {
                    let _ = hub.stop_bot(&thread);
                }
                (task.clone(), was_open)
            })
            .collect::<Vec<_>>())
    })?;
    for (task, was_open) in stopped {
        if task.kind == Kind::Plan
            && let Some(card) = &task.start_card
        {
            super::plan::start::stopped(hub, bot, &task.id, card);
        }
        // A turn its thread waited to send again once a limit resets stays unsent.
        if let Some(thread) = &task.thread
            && let Err(error) = crate::agent::fallback::resend::let_go(hub, thread)
        {
            tracing::warn!(thread, error = format!("{error:#}"), "couldn't let go of a waiting resend");
        }
        if was_open {
            if let Some(thread) = &task.thread {
                task_over(hub, thread, task.ended_at);
            }
        } else {
            // A routine's run is cancelled; the bot that asked hears its request was stopped.
            ended(hub, bot, &task);
        }
    }
    settle(hub, bot, None);
    Ok(())
}

/// Takes a waiting task, or one that ended, out of the box. A waiting routine run is cancelled, and the bot whose
/// request waited hears it was; so does the app that wrote into a thread set aside since a host restart. One that waits
/// to go on in the thread it has is stopped instead: the work it did there stays.
pub fn drop_task(hub: &Arc<Hub>, bot: &str, id: &str) -> Result<()> {
    if tasks::load(&hub.store, bot).iter().any(|task| task.id == id && task.waits_in_thread()) {
        return stop(hub, bot, Some(id));
    }
    super::archive::bring_back(hub, bot, id)?;
    let dropped = tasks::change(hub, bot, |tasks| {
        let task = find(tasks, id)?.clone();
        if task.status == Status::Working {
            bail!("\"{}\" is being worked on: stop it first", task.title);
        }
        tasks.retain(|i| i.id != id);
        Ok(task)
    })?;
    if dropped.status == Status::Waiting {
        super::outcome::app_answered(hub, &dropped, &dropped.asked);
        sources::deliver(hub, bot, &dropped);
        // The group it came from last heard that it started, and no report will tell it more.
        if let Some(group) = dropped.chat.group() {
            let line = crate::chat::group::work::Line::Stopped;
            crate::chat::group::work::ended(hub, bot, group, &dropped.id, &dropped.title, line, None);
        }
        super::called_off(hub, &dropped, &format!("its task \"{}\" was dropped before it started", dropped.title));
    }
    // A worktree it had from before it gave way goes with it, if nothing was done there; so does a thread's own folder.
    super::worktree::leave(Some(hub), std::slice::from_ref(&dropped));
    super::plain::forget_folders(std::slice::from_ref(&dropped));
    super::plan::forget(std::slice::from_ref(&dropped));
    settle(hub, bot, None);
    Ok(())
}

/// A stopped or failed task goes back to waiting, last, and nobody hears any more what went wrong before. A routine's
/// run isn't done again as it was: the routine runs again, as a new task.
pub fn retry(hub: &Arc<Hub>, bot: &str, id: &str) -> Result<()> {
    super::archive::bring_back(hub, bot, id)?;
    let task = tasks::load(&hub.store, bot).into_iter().find(|i| i.id == id).ok_or_else(|| anyhow!("no such task"))?;
    if !matches!(task.status, Status::Stopped | Status::Failed) {
        bail!("only work that was stopped or failed can be tried again");
    }
    if !task.source.own() {
        return sources::run_again(hub, bot, &task);
    }
    tasks::change(hub, bot, |tasks| {
        let last = tasks::last(tasks);
        let task = find(tasks, id)?;
        if !matches!(task.status, Status::Stopped | Status::Failed) {
            bail!("only work that was stopped or failed can be tried again");
        }
        task.start_over(last);
        Ok(())
    })?;
    // The group it came from heard how it ended: now that it starts again.
    if let Some(group) = task.chat.group() {
        crate::chat::group::work::started(hub, bot, group, &task.id, &task.title);
    }
    settle(hub, bot, None);
    Ok(())
}
