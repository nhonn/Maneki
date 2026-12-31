//! The watchdog's look at every running turn ([watchdog](../../../../docs/features/work.md#watchdog)): every five minutes,
//! code alone reads each one's steps. A thread whose turn repeats one tool call, keeps failing or has shown nothing new for
//! an hour is flagged on the page its work was handed out from, where its bot's fork looks at it (`rounds::watchdog`), at
//! most once a look, or as seldom as the bot's `limits.watchdogWakes` says when the user turned that on. The bot's chat
//! hears only what that fork hands it, or that nobody could look. A fork's own turn is looked at the same way, once: the
//! fork of whoever asked it something looks, and in a talk the user opened the page just says so. A card of a thread that
//! has waited on the user for two hours reminds them, once. Only a turn is looked at that way: a thread whose work runs in
//! the background, or that waits on someone, is never taken for stuck. A routine's run isn't watched so: its result has an
//! owner other than the bot's chat. Every working task's report the host asked for (`settling`) is held to its deadline,
//! and one in no phase at all is reported as a bug. On the same beat, apart from the look, `overlap` finds threads whose
//! changes would conflict.

use super::phase::{self, Phase};
use super::plan::start::is_plan_card;
use super::tasks::{self, Task};
use super::{Status, overlap, prompts};
use crate::LockExt;
use crate::agent::bot::{Cmd, NETWORK};
use crate::agent::fallback;
use crate::analytics::errors::host_error;
use crate::analytics::{self, Event};
use crate::chat::group::chats;
use crate::chat::rounds::{self, Speaks};
use crate::hub::{BotStatus, Hub};
use crate::remote::push::{self, AlertKind, AlertSource, Words};
use crate::store::rounds::{Question, Stuck, StuckTurn};
use crate::store::{BotConfig, Entry, EntryKind, now_ms};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// How often the watchdog looks; `MANEKI_WORK_WATCH_SECS` sets it for a walk.
const EVERY: Duration = Duration::from_mins(5);
/// The same tool call this many times in a row in a turn is a loop.
const LOOP: usize = 6;
/// Failed tool calls in a row in a turn.
const FAILS: usize = 5;
const MINUTE: i64 = 60_000;
/// A turn with no new or changed step this long is quiet.
const QUIET: i64 = 60 * MINUTE;
/// A card that has waited on the user this long reminds them, once.
const CARD: i64 = 120 * MINUTE;
/// A thread's newest entries a look reads.
const RECENT: i64 = 50;
/// How much of a tool call's title the bot is told.
const TITLE: usize = 120;

/// What looks wrong with a working thread's turn.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Signal {
    /// Its turn's last [`LOOP`] tool calls are one call with one result, of this title.
    Looping(String),
    /// Its turn's last [`FAILS`] tool calls failed: their titles, oldest first.
    Failing(Vec<String>),
    /// Its turn has shown no new step for so many minutes, with no tool call running.
    Quiet(i64),
}

impl Signal {
    /// `watchdog_flagged`'s `signal`.
    fn name(&self) -> &'static str {
        match self {
            Self::Looping(_) => "looping",
            Self::Failing(_) => "failing",
            Self::Quiet(_) => "quiet",
        }
    }

    /// The line its page shows of `name`'s turn: one of the phrases the apps translate.
    fn line(&self, name: &str) -> String {
        match self {
            Self::Looping(_) => format!("{name} looks stuck: the same step {LOOP} times in a row"),
            Self::Failing(titles) => format!("{name} looks stuck: its last {} steps failed", titles.len()),
            Self::Quiet(minutes) => format!("{name} looks stuck: nothing new for {minutes} minutes"),
        }
    }

    /// What shows it, in words for the bot.
    fn evidence(&self) -> String {
        match self {
            Self::Looping(title) => format!("it has called \"{title}\" {LOOP} times in a row"),
            Self::Failing(titles) => {
                let titles: Vec<String> = titles.iter().map(|title| format!("\"{title}\"")).collect();
                format!("its last {} tool calls failed ({})", titles.len(), titles.join(", "))
            }
            Self::Quiet(minutes) => format!("its turn has shown no new step for {minutes} minutes"),
        }
    }
}

/// Why a flag woke no one (`watchdog_flagged`'s `reason`).
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
enum Skip {
    /// The bot was woken for this thread more recently than its watchdog limit allows (`limits.watchdogWakes`).
    Cooldown,
    /// The chat's own agent rests (`agent::fallback::rest`).
    Rests,
    /// The bot's agent is near its usage limit.
    NearLimit,
}

/// What a flag did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    /// A look of a fork's.
    Woke,
    /// A line on its page, whose talk the user or someone outside opened.
    Shown,
    /// A push to the user.
    Reminded,
    /// Neither, for this reason.
    Skipped(Skip),
}

impl Action {
    /// `watchdog_flagged`'s properties for a flag of `signal` that did this.
    fn properties(self, signal: &str) -> Map<String, Value> {
        let (action, reason) = match self {
            Self::Woke => ("woke", None),
            Self::Shown => ("shown", None),
            Self::Reminded => ("reminded", None),
            Self::Skipped(reason) => ("skipped", Some(reason)),
        };
        let mut properties = Map::from_iter([("signal".into(), signal.into()), ("action".into(), action.into())]);
        if let Some(reason) = reason {
            properties.insert("reason".into(), json!(reason));
        }
        properties
    }
}

/// What the watchdog remembers while the host runs (`Work::watch`).
#[derive(Default)]
pub(super) struct Memory {
    /// Thread → when its bot was last woken for it.
    woke: HashMap<String, i64>,
    /// Thread → why its last flag woke no one, so each reason is counted once in a row.
    skipped: HashMap<String, Skip>,
    /// Threads something was done about, which haven't been fine since.
    tried: HashSet<String>,
    /// A fork's chat → when its turn that was flagged began.
    forks: HashMap<String, i64>,
    /// The cards the user was reminded of.
    reminded: HashSet<String>,
    /// Threads found in no phase at the last look: found so again, they are reported (`thread_phase_invalid`) once.
    phaseless: HashMap<String, bool>,
    /// A thread whose turn should give its report, and waits on no one → its last step, and the look that first saw
    /// it there.
    reporting: HashMap<String, (i64, i64)>,
}

impl Memory {
    /// Whether `thread`'s report turn, whose last step was at `step` (none: it runs no such turn, or waits on
    /// someone), has shown nothing new for `limit` at `now`. Counted from look to look, so time it waited (a card left
    /// overnight) or the computer slept (`awake`) never counts.
    fn hung(&mut self, thread: &str, step: Option<i64>, awake: i64, now: i64, limit: i64) -> bool {
        let Some(step) = step else {
            self.reporting.remove(thread);
            return false;
        };
        let seen = self.reporting.entry(thread.to_owned()).or_insert((step, now));
        if seen.0 != step {
            *seen = (step, now);
        }
        now - seen.1.max(awake) >= limit
    }
}

/// What `side`'s fork is told to look at. None once nothing is left to: that turn's task ended or was set aside, or its
/// question has its answer.
pub fn look_prompt(hub: &Hub, side: &str, stuck: &Stuck) -> Option<String> {
    match &stuck.turn {
        StuckTurn::Work { task, thread } => {
            let tasks = tasks::load(&hub.store, side);
            tasks::of_thread(&tasks, thread).filter(|working| working.id == *task)?;
            Some(prompts::stuck_work(stuck, task))
        }
        StuckTurn::Answer { question } => {
            hub.store.question(question).ok().flatten().filter(Question::waits)?;
            Some(prompts::stuck_answer(stuck, question))
        }
    }
}

/// Something was done about `thread`, which looked stuck.
pub fn tried(hub: &Hub, thread: &str) {
    hub.work.watch.locked().tried.insert(thread.to_owned());
}

/// Looks at every bot's working tasks every [`EVERY`], for as long as the host runs.
pub(super) fn start(hub: &Arc<Hub>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    let every =
        std::env::var("MANEKI_WORK_WATCH_SECS").ok().and_then(|s| s.parse().ok()).map_or(EVERY, Duration::from_secs);
    let hub = Arc::downgrade(hub);
    runtime.spawn(async move {
        let mut awake = now_ms();
        let mut last = awake;
        loop {
            tokio::time::sleep(every).await;
            let Some(hub) = hub.upgrade() else { return };
            let now = now_ms();
            // A turn shows nothing while the computer sleeps.
            if crate::watchdog::slept(last, now, every) {
                awake = now;
            }
            last = now;
            overlap::start(&hub);
            if let Err(error) = tokio::task::spawn_blocking(move || look(&hub, awake)).await {
                tracing::warn!(error = format!("{error:#}"), "the watchdog's look failed");
            }
        }
    });
}

/// One look at every bot's working tasks, at the turns of their forks and at what waits in the conversations; `awake`:
/// since when the computer has been awake.
fn look(hub: &Arc<Hub>, awake: i64) {
    rounds::sweep(hub);
    let now = now_ms();
    let (mut threads, mut cards) = (HashSet::new(), HashSet::new());
    for bot in tasks::bots(&hub.store) {
        let Some(cfg) = hub.store.bot(&bot).ok().flatten().filter(|row| !row.deleted).map(|row| row.config) else {
            continue;
        };
        for task in tasks::load(&hub.store, &bot).into_iter().filter(|i| i.status == Status::Working) {
            let Some(thread) = task.thread.clone() else { continue };
            threads.insert(thread.clone());
            let phase = phase::of(hub, &task);
            if !hold_to_phase(hub, &bot, &task, &thread, phase, awake, now) || !task.source.is_bot() {
                continue;
            }
            let open = hub.store.open_cards(&bot, &thread).unwrap_or_else(|error| {
                tracing::warn!(thread, error = format!("{error:#}"), "couldn't read a thread's cards");
                Vec::new()
            });
            cards.extend(open.iter().map(|card| card.id.clone()));
            let open: Vec<Entry> = {
                let memory = hub.work.watch.locked();
                open.into_iter().filter(|card| !memory.reminded.contains(&card.id)).collect()
            };
            if let Some(card) = overdue_card(&open, now) {
                remind(hub, &cfg, card);
            } else {
                act(hub, &cfg, &task, &thread, see(hub, &thread, phase, awake, now), now);
            }
        }
    }
    let forks = look_at_forks(hub, awake, now);
    // What is no longer watched is forgotten.
    let mut memory = hub.work.watch.locked();
    memory.woke.retain(|thread, _| threads.contains(thread));
    memory.skipped.retain(|thread, _| threads.contains(thread));
    memory.tried.retain(|thread| threads.contains(thread));
    memory.forks.retain(|chat, _| forks.contains(chat));
    memory.phaseless.retain(|thread, _| threads.contains(thread));
    memory.reporting.retain(|thread, _| threads.contains(thread));
    memory.reminded.retain(|card| cards.contains(card));
}

/// Looks at each turn a fork has now, and flags one that looks stuck, once. The chats whose turns run.
fn look_at_forks(hub: &Hub, awake: i64, now: i64) -> HashSet<String> {
    let mut running = HashSet::new();
    for Speaks { page, side, question } in rounds::speaking(hub) {
        let chat = chats::id(&page, &side);
        let rt = hub.runtime(&chat);
        let Some(began) = rt.started_at.filter(|_| rt.status == BotStatus::Working) else { continue };
        running.insert(chat.clone());
        if hub.work.watch.locked().forks.get(&chat) == Some(&began) {
            continue;
        }
        let Some(mut steps) = steps(hub, &page) else { continue };
        // The page has the other side's too.
        steps.retain(|step| step.data["author"] == side.as_str());
        let Some(signal) = signal(&steps, Some(began), awake, now) else { continue };
        hub.work.watch.locked().forks.insert(chat.clone(), began);
        let action = fork_stuck(hub, (&page, &side, &chat), question.as_deref(), &signal);
        analytics::capture(hub, Event::WatchdogFlagged, action.properties(signal.name()));
    }
    running
}

/// The turn of `side`'s fork on `page` looks stuck, as `signal` says: the page says so, and the fork of whoever asked what
/// it answers looks at it. Nobody has a fork to look in a talk the user or someone outside opened.
fn fork_stuck(hub: &Hub, (page, side, chat): (&str, &str, &str), question: Option<&str>, signal: &Signal) -> Action {
    let name = hub.store.bot(side).ok().flatten().map(|row| super::side_name(&hub.store, &row.config));
    let name = name.unwrap_or_else(|| hub.bot_name(side));
    rounds::flag(hub, page, &signal.line(&name));
    let question = question.and_then(|id| hub.store.question(id).ok().flatten()).filter(Question::waits);
    let asked = question.as_ref().and_then(|question| Some((question, question.back.home()?)));
    let Some((question, home)) = asked else { return Action::Shown };
    let from = question.from.as_ref().map_or(page, |from| from.page.as_str());
    let stuck = Stuck {
        turn: StuckTurn::Answer { question: question.id.clone() },
        name: question.name.clone(),
        evidence: signal.evidence(),
        level: hub.ceilings.access(chat),
        hops: question.hops,
        tried: false,
    };
    if rounds::watchdog(hub, home, from, stuck) { Action::Woke } else { Action::Shown }
}

/// Holds `task` of `bot` to its thread's `phase`: a report asked for and overdue fails the task (`work::overdue`), and
/// a turn that hangs instead of giving it is stopped, whatever tool call it shows as running (`Cmd::StopHung`); no
/// phase at all, found twice in a row (a message between turns is one), is reported once as a bug. Whether to look at
/// the thread further.
fn hold_to_phase(
    hub: &Arc<Hub>,
    bot: &str,
    task: &Task,
    thread: &str,
    phase: Option<Phase>,
    awake: i64,
    now: i64,
) -> bool {
    let mut memory = hub.work.watch.locked();
    if phase.is_some() {
        memory.phaseless.remove(thread);
    }
    match phase {
        Some(Phase::Settling) => {
            if task.settling.is_some_and(|s| s.overdue(phase::busy(hub, thread), now)) {
                drop(memory);
                super::overdue(hub, bot, thread);
                return false;
            }
            let step = phase::reporting(hub, thread).then(|| last_step(hub, thread)).flatten();
            let hung = memory.hung(thread, step, awake, now, report_limit());
            if let Some(step) = step.filter(|_| hung) {
                memory.reporting.remove(thread);
                drop(memory);
                if let Err(error) = hub.send_cmd(thread, Cmd::StopHung { step }) {
                    host_error!(hub, "couldn't stop a hung thread", error: &error, thread);
                }
                return false;
            }
            true
        }
        None => {
            match memory.phaseless.get(thread).copied() {
                None => {
                    memory.phaseless.insert(thread.to_owned(), false);
                }
                Some(false) => {
                    memory.phaseless.insert(thread.to_owned(), true);
                    drop(memory);
                    tracing::warn!(thread, task = task.id, "a working task's thread is in no phase");
                    phase::invalid(hub, thread, "watchdog");
                }
                Some(true) => {}
            }
            false
        }
        Some(_) => true,
    }
}

/// How long a turn that should give its report may show nothing new: [`QUIET`], or `MANEKI_WORK_HUNG_SECS` for a
/// walk.
fn report_limit() -> i64 {
    std::env::var("MANEKI_WORK_HUNG_SECS").ok().and_then(|s| s.parse::<i64>().ok()).map_or(QUIET, |secs| secs * 1000)
}

/// When `thread`'s transcript last changed. None: it couldn't be read, and nothing is known to hang.
pub(super) fn last_step(hub: &Hub, thread: &str) -> Option<i64> {
    hub.store
        .last_change(thread)
        .inspect_err(|error| tracing::warn!(thread, error = format!("{error:#}"), "couldn't read a thread's steps"))
        .ok()?
}

/// What looks wrong with `thread` now, in `phase`, if anything: only a running turn is looked at, the one writing its
/// report included.
fn see(hub: &Hub, thread: &str, phase: Option<Phase>, awake: i64, now: i64) -> Option<Signal> {
    let rt = hub.runtime(thread);
    let running = matches!(phase, Some(Phase::Turn | Phase::Settling)) && rt.status == BotStatus::Working;
    let turn = rt.started_at.filter(|_| running);
    let entries = steps(hub, thread)?;
    signal(&entries, turn, awake, now)
}

/// The newest entries of `chat`, a thread's or a page's, oldest first.
fn steps(hub: &Hub, chat: &str) -> Option<Vec<Entry>> {
    let read = hub.store.history(chat, i64::MAX, RECENT);
    read.inspect_err(|error| tracing::warn!(chat, error = format!("{error:#}"), "couldn't read a turn's steps")).ok()
}

/// What looks wrong with a working thread at `now`, if anything. `entries`: its newest transcript entries, oldest
/// first; `turn`: when its running turn began (none while no turn runs, or while it waits on someone); `awake`: since
/// when the computer has been awake.
fn signal(entries: &[Entry], turn: Option<i64>, awake: i64, now: i64) -> Option<Signal> {
    // A thread between turns has nothing running to look at.
    let start = turn?;
    let steps: Vec<&Entry> = entries.iter().filter(|e| e.created_at >= start).collect();
    let calls: Vec<&Entry> = steps.iter().copied().filter(|e| e.kind == EntryKind::Tool.as_str()).collect();
    let last = |n: usize| calls.get(calls.len().saturating_sub(n)..).filter(|last| last.len() == n);
    let title = |e: &Entry| maneki_agent::acp::truncate(e.data["title"].as_str().unwrap_or_default(), TITLE);
    // One call with one result: a title can leave the call's arguments out (an MCP tool's is its name alone), and a
    // call with no title of its own (`agent::bot::updates` names it "Tool") is no call in particular.
    // ponytail: a call run again whose output changes each time (a timing, a temporary path) isn't seen looping; a hash
    // of the call's `rawInput` kept on its entry would tell the same call by its arguments.
    let same =
        |a: &Entry, b: &Entry| ["title", "output", "diffs", "locations"].iter().all(|k| a.data[*k] == b.data[*k]);
    if let Some(repeated) = last(LOOP)
        && repeated[0].data["title"] != "Tool"
        && repeated.iter().all(|e| same(e, repeated[0]))
    {
        return Some(Signal::Looping(title(repeated[0])));
    }
    if let Some(failed) = last(FAILS)
        && failed.iter().all(|e| e.data["status"] == "failed")
    {
        return Some(Signal::Failing(failed.iter().map(|e| title(e)).collect()));
    }
    // A tool call still running (a long build) is not silence.
    let running = calls.iter().any(|e| matches!(e.data["status"].as_str(), Some("pending" | "in_progress")));
    let shown = steps.iter().map(|e| e.updated_at).max().unwrap_or(start).max(start).max(awake);
    (!running && now - shown >= QUIET).then(|| Signal::Quiet((now - shown) / MINUTE))
}

/// The first of a thread's `cards` (in its bot's chat, waiting on the user, not reminded of yet, oldest first) that
/// has waited for [`CARD`] at `now`.
fn overdue_card(cards: &[Entry], now: i64) -> Option<&Entry> {
    cards.iter().find(|card| now - card.created_at >= CARD)
}

/// What `card` asks, and whether that is Codync's own sentence: a call it has one for, its sandbox's question, a plan
/// card of its own.
fn asks(card: &Entry) -> (String, bool) {
    let data = &card.data;
    let question = data["question"].as_str().unwrap_or_default();
    let (text, ours) = if let Some(label) = data["tool"]["title"].as_str() {
        (label, true)
    } else if is_plan_card(card) {
        // What follows its first line are the plan's and the bot's own words.
        (question.lines().next().unwrap_or_default(), true)
    } else {
        (data["title"].as_str().unwrap_or(question), data[NETWORK].is_object())
    };
    (maneki_agent::acp::truncate(text, TITLE), ours)
}

/// Reminds the user, once, of `card`, from the bot's chat, where it is: a thread alerts no one itself.
fn remind(hub: &Hub, cfg: &BotConfig, card: &Entry) {
    hub.work.watch.locked().reminded.insert(card.id.clone());
    let (asks, ours) = asks(card);
    push::notify(
        hub,
        cfg,
        None,
        Words::Ours(&format!("{} needs you", cfg.name)),
        Words::of(&asks, ours),
        AlertKind::NeedsInput,
        AlertSource::Card,
        None,
    );
    analytics::capture(hub, Event::WatchdogFlagged, Action::Reminded.properties("card"));
}

/// Acts on what the look at `task`'s `thread` saw: something wrong has the bot's fork look at it.
fn act(hub: &Hub, cfg: &BotConfig, task: &Task, thread: &str, signal: Option<Signal>, now: i64) {
    let Some(signal) = signal else {
        // Fine again: a later flag's reason to wait is counted anew, and nothing was done about that one yet.
        let mut memory = hub.work.watch.locked();
        memory.skipped.remove(thread);
        memory.tried.remove(thread);
        return;
    };
    if let Some(action) = wake(hub, cfg, task, thread, &signal, now) {
        analytics::capture(hub, Event::WatchdogFlagged, action.properties(signal.name()));
    }
}

/// Has `cfg`'s fork look at `task`, whose `thread` looks stuck, on the page the work was handed out from. Answers what to
/// count: the look, or what held it back the first time in a row; none while an earlier look goes on, or when there is no
/// page to look on (logged).
fn wake(hub: &Hub, cfg: &BotConfig, task: &Task, thread: &str, signal: &Signal, now: i64) -> Option<Action> {
    let turn = StuckTurn::Work { task: task.id.clone(), thread: thread.to_owned() };
    let page = super::page_of(hub, &cfg.id, task);
    if page.as_ref().is_some_and(|page| rounds::is_watched(hub, page, &cfg.id, &turn)) {
        return None;
    }
    if let Some(skip) = held(hub, cfg, thread, now) {
        let again = hub.work.watch.locked().skipped.insert(thread.to_owned(), skip) == Some(skip);
        return (!again).then_some(Action::Skipped(skip));
    }
    let side = hub.store.bot(thread).ok().flatten().map(|row| row.config);
    let stuck = Stuck {
        turn,
        name: task.title.clone(),
        evidence: signal.evidence(),
        level: side.as_ref().map(|side| super::ceiling_of(hub, side).0).unwrap_or_default(),
        hops: task.hops,
        tried: hub.work.watch.locked().tried.contains(thread),
    };
    let looks = page.as_ref().is_some_and(|page| rounds::watchdog(hub, &cfg.id, page, stuck));
    let Some(page) = page.filter(|_| looks) else {
        host_error!(hub, "nobody could look at a stuck task", bot = %cfg.id, task = task.id);
        return None;
    };
    rounds::flag(
        hub,
        &page,
        &signal.line(&side.map_or_else(|| task.title.clone(), |side| super::side_name(&hub.store, &side))),
    );
    let mut memory = hub.work.watch.locked();
    memory.woke.insert(thread.to_owned(), now);
    memory.skipped.remove(thread);
    Some(Action::Woke)
}

/// Why `cfg` isn't woken for `thread` at `now`, if it isn't: it was within the minutes its watchdog limit sets (when
/// on), the chat's own agent rests, or that agent is past its background brake.
fn held(hub: &Hub, cfg: &BotConfig, thread: &str, now: i64) -> Option<Skip> {
    let apart = cfg.limits.cap(crate::store::LimitKey::WatchdogWakes).map(|minutes| i64::from(minutes) * MINUTE);
    let woke = hub.work.watch.locked().woke.get(thread).copied();
    if let (Some(apart), Some(at)) = (apart, woke)
        && now - at < apart
    {
        Some(Skip::Cooldown)
    } else if fallback::rest::get(&hub.store, &fallback::login::of(cfg), now).is_some() {
        Some(Skip::Rests)
    } else if crate::usage::background_waits(hub, cfg) {
        Some(Skip::NearLimit)
    } else {
        None
    }
}
