//! Work a bot does away from its chat, so the chat keeps answering
//! ([the box](../../../../docs/plans/event-box.md), [threads](../../../../docs/features/work.md)).
//!
//! What the bot should work on is a **task** in its box ([`tasks`]). A **thread** works tasks, one at a time: a
//! **thread bot**, a `bots` row of its own (`BotConfig::thread_of`) copied from its bot, with its own actor, agent
//! process, session and transcript, because everything a running turn touches is keyed by bot id. Its memory is its
//! bot's (`BotConfig::as_owner`). It starts in a new session of its own with its task's message, never told the chat;
//! its instructions depend on where the task came from (`chat::context::render`). [`dispatch`] gives waiting tasks to
//! threads, up to the bot's `maxThreads`; a thread's last message of a turn is its task's result and goes back to the
//! bot's side of the conversation it was handed out in, or of the one with that thread (`chat::rounds`), whose
//! conclusion reaches the chat (`team::conclusion`). A routine run is a task too ([`sources`]): its result goes to the
//! chat as the routine's message. No client lists a thread bot: they see `work` on the bot and fetch a thread's
//! transcript by id.
//!
//! Here: a thread's life from its turn's end to its report. [`steer`] has what the user and the bot do to a task,
//! [`tools`] the bot's tools ([`update`] new words for a task, [`tell`] what the host posts to its thread, [`recall`] looking back,
//! [`asks`] whom a thread may ask), [`prompts`] the words, [`worktree`] the git worktree of a thread that
//! works beside another in one repository ([`fill`] what a new one is given), [`plain`] threads without a bot,
//! [`watch`] the watchdog that wakes the bot for a thread that looks stuck, [`archive`] the threads that ended over a
//! week ago.

pub mod archive;
pub mod asks;
pub mod context_use;
mod details;
mod dispatch;
pub mod external;
mod fill;
pub mod issue;
mod later;
mod leftovers;
pub mod level;
pub mod names;
mod outcome;
mod overlap;
mod phase;
pub mod plain;
pub mod plan;
pub mod plan_ring;
mod prompts;
pub mod pull;
mod recall;
mod rename;
mod seen;
mod sources;
mod steer;
mod sweep;
mod task_card;
mod tasks;
mod tell;
mod thread;
mod thread_chain;
mod thread_model;
mod thread_options;
pub mod tools;
mod update;
mod watch;
mod worktree;

pub use details::words;
pub use dispatch::{as_side, dispatch};
pub use prompts::looked_words;
pub use prompts::{BRIEF, EACH_TURN, in_thread, relayed, report_prompt, report_words};
pub use prompts::{Writer, WrittenBy};
pub use rename::{by_thread as rename_by_thread, checked as checked_title, rename, title_by_app};
pub use seen::{card_alert_target, mark_seen, user_started};
pub use sources::{access_of, add_routine, add_thread, ceiling_of, routines_changed, source_of};
pub use steer::{Steer, cut_in, drop_task, first, retry, start_anyway, stop, stop_by};
pub use tasks::{
    Approval, AskedFrom, FromGroup, Kind, Model, Setup, Source, Status, doing, going_on, outside, reporting,
    waiting_threads, wire, working_threads,
};
pub use tasks::{Party, rewrite_approvals, task_title, thread_ended_by, thread_of_task, thread_works, threads_working};
pub use tell::{Concluded, NOT_WORKING, conclude, is_passed_on, kept, tell_choice};
pub use thread::{
    Refused as ThreadRefused, heard, message, picked_up, read_apps_words, reopen_for_answer, rest, taken_out,
    thread as thread_of, unhear, users_words, wake, went_on, written,
};
pub use thread_model::{Agent as ThreadAgent, Pick as ThreadPick, set_model as set_thread_model, switch_back};
pub use thread_options::{Options as ThreadOptions, set_options as set_thread_options};
pub use tools::{SEND, TOOLS, acting_as, call, chat_owner, own_thread, refuse_chat_only, tools};
pub use update::by_app;
pub use watch::{look_prompt, tried};
pub use worktree::{
    Left, Worktree, create as create_worktree, enter as enter_worktree, in_repo, is_worktree, settle as settle_worktree,
};

use crate::LockExt;
use crate::agent::bot::Cmd;
use crate::analytics::errors::host_error;
use crate::analytics::{self, Event};
use crate::chat::group::{self, chats};
use crate::chat::rounds::{self, End};
use crate::chat::team::{conclusion, conversation};
use crate::hub::Hub;
use crate::store::rounds::Reason;
use crate::store::{BotConfig, Entry, Store, now_ms};
use anyhow::{Result, anyhow};
pub use phase::SettleWhy;
use phase::Settling;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tasks::Task;

/// An ended task stays in its box this long, then goes to the [`archive`] with its thread, kept until the user's
/// `threadKeepDays`; `recall_task` still reads it for [`tasks::PAST_MS`].
const KEEP_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const MAX_TITLE: usize = 80;
pub const MAX_BRIEF: usize = 32_000;
/// How much of a thread's last message its task's report carries.
const MAX_REPORT: usize = 8_000;
/// A report shorter than this many characters may only point back to what the round said before ([`with_progress`]).
const POINTER_MAX: usize = 200;
/// Why a task that a host restart cut off, and that can't pick up, didn't finish.
pub const CUT_OFF: &str = "the computer's Codync restarted while it worked";
/// Why a task whose thread's turn never began didn't finish; the error follows.
const NOT_STARTED: &str = "it could not start: ";

/// What a task came to, for its bot. Equal to another when it is the same one (its task, `at` and where it goes),
/// whatever that says: a task that goes on has the next.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    // `item`: reads a report stored before this release.
    #[serde(alias = "item")]
    pub task: String,
    pub title: String,
    /// Its thread's last message; `Err` holds why it didn't finish.
    pub outcome: Result<String, String>,
    pub hops: u8,
    /// The git worktree it worked in, if it had one of its own: where its changes are.
    #[serde(default)]
    pub worktree: Option<Worktree>,
    /// What the user wrote to its thread since its last report, word for word: not the thread's words.
    #[serde(default)]
    pub told: Vec<String>,
    /// The carried level of the turn that wrote this report (`docs/plans/trust-domains.md`): none for this computer's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<crate::access::Level>,
    /// True when a finished task was reopened, failed to start, and therefore stayed done with its earlier result:
    /// `outcome` is `Err(why)` telling whoever sent the words, without turning the task or its capsule red.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stayed_done: bool,
    /// When it was made (ms).
    #[serde(default)]
    pub at: i64,
    /// Where the round it is of was asked for, which it goes to (one for each place, `Task::asked_from`). A question
    /// there waits until it was read, whatever its thread goes on with.
    #[serde(default)]
    pub from: AskedFrom,
}

impl PartialEq for Report {
    fn eq(&self, other: &Self) -> bool {
        (&self.task, self.at, &self.from) == (&other.task, other.at, &other.from)
    }
}

impl Eq for Report {}

impl Report {
    /// The last turn of `thread` wrote it: the ceiling that carried holds the turn that reads it, which goes on as far
    /// into its chain as the thread's work came. Never at its start, as the user's own turn does.
    fn left_by(&mut self, hub: &Hub, thread: &str) {
        let carried = hub.ceilings.carried(thread);
        if carried.is_ceiling() {
            self.level = Some(crate::access::Level::of(carried));
        }
        self.hops = hub.work.reached(thread).map_or(self.hops, |hops| hops.max(1));
    }

    /// The ceiling the bot's chat turn for this report runs under (`Allow` when none).
    pub fn access(&self) -> maneki_network::Access {
        self.level.map_or(maneki_network::Access::Allow, crate::access::Level::ceiling)
    }

    /// The question it is for.
    pub fn question(&self) -> Option<&str> {
        self.from.question.as_deref()
    }

    /// Its task didn't finish. One that stayed done did, whatever kept it from starting again.
    pub const fn failed(&self) -> bool {
        self.outcome.is_err() && !self.stayed_done
    }
}

/// How a thread's turn ended (from its actor).
pub enum Outcome {
    Done(Option<String>),
    /// It ended normally while work it left runs in the background: work its agent reports
    /// (`agent::bot::background_tasks`), or something it runs detached (`agent::bot::background_work`). Its task waits
    /// on it, as often as that happens ([`phase::Phase::Background`]); `text`: its last message, a progress line.
    Waiting {
        text: Option<String>,
    },
    /// Why, in words for its bot.
    Failed(Failure, String),
    /// The host couldn't give the task to its thread, so no agent was ever asked; why, in words for its bot.
    Undispatched(String),
    Stopped,
}

/// A turn's session setup ran into its time limit (a routine run's or a workflow step's).
#[derive(Debug)]
pub struct SetupTimedOut;

impl std::fmt::Display for SetupTimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("session setup ran past its time limit")
    }
}

impl std::error::Error for SetupTimedOut {}

impl Outcome {
    /// Its thread's turn never began, for `error`.
    pub fn not_started(error: &anyhow::Error) -> Self {
        Self::Failed(Failure::Start, format!("{NOT_STARTED}{error:#}"))
    }

    /// A routine run went past its time limit.
    pub fn timed_out() -> Self {
        Self::Failed(Failure::TimedOut, crate::routines::TIMED_OUT.into())
    }

    /// Its thread's turn couldn't start, for `error`: setup cut off by the time limit ([`SetupTimedOut`]) ends it as
    /// timed out, as the box's own timer (`sources::watch`) does, so the run ends the same whichever fires first.
    pub fn start_failed(error: &anyhow::Error) -> Self {
        if error.is::<SetupTimedOut>() { Self::timed_out() } else { Self::not_started(error) }
    }

    /// The host couldn't give the task to its thread, for `error`: to the user, it could not start either.
    fn not_dispatched(error: &anyhow::Error) -> Self {
        Self::Undispatched(format!("{NOT_STARTED}{error:#}"))
    }
}

/// What kept a task from finishing: `work_finished`'s `error`. Saved with its task, and a host from before a new
/// one reads a box that names it as empty (`tasks::load`): what only `work_finished` tells apart stays out of
/// here, as `dispatch` does ([`Outcome::Undispatched`]).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// Its thread's turn never began (the agent didn't start, needs sign-in, opened no session).
    Start,
    /// Its thread's agent failed mid-turn.
    Agent,
    /// Its thread's turn ended short of `end_turn` (output or step limit, a refusal).
    EndedEarly,
    /// A host restart cut it off and it couldn't pick up.
    Restart,
    /// Its thread ran no turn any more and no end ever arrived, twice (`sweep`).
    Lost,
    /// It was asked for its report (`settling`) and gave none.
    NoReport,
    /// A routine run went past its time limit.
    TimedOut,
    /// No longer given: a task now waits on what its thread leaves running in the background. Kept because an ended
    /// task saved with it must still read: one unknown value makes `tasks::load` read the whole box as empty.
    Background,
}

/// State of the boxes that lives only while the host runs.
#[derive(Default)]
pub struct Work {
    /// Thread → how far into its chain its work is: every turn of it goes on from there, until the user writes to it.
    chain: Mutex<HashMap<String, u8>>,
    /// Bot → the tasks its running turn added: a turn the user stops takes them with it.
    added: Mutex<HashMap<String, Vec<String>>>,
    /// Held across each change to a box (`tasks::change`).
    boxes: Mutex<()>,
    /// Bot → its box's next hourly look (`sweep`), while the box holds work.
    sweeps: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    /// What the watchdog remembers of the threads it looks at (`watch`).
    watch: Mutex<watch::Memory>,
    /// The conflicts threads were told of (`overlap`).
    overlaps: Mutex<overlap::Told>,
    /// Whether a look for conflicting threads is running (`overlap::start`).
    overlap_busy: AtomicBool,
    /// (task, stage) whose failure to look for a conflict was reported (`overlap`).
    overlap_failures: Mutex<HashSet<(String, overlap::Stage)>>,
    /// Threads whose turn the host stops because it hung instead of reporting (`watch`), until it ended.
    hung: Mutex<HashSet<String>>,
    /// Thread → its pull request's last look (`pull`).
    pulls: pull::Looks,
    /// Bot → the header rings its `work` last carried (`plan_ring`).
    rings: plan_ring::Rings,
}

impl Work {
    /// `thread` works on what is `hops` into its chain, however far it was before.
    fn answering(&self, thread: &str, hops: u8) {
        self.chain.locked().insert(thread.to_owned(), hops);
    }

    /// `thread` is `hops` into its chain, or further when it already was.
    pub(crate) fn carry(&self, thread: &str, hops: u8) {
        self.chain.locked().entry(thread.to_owned()).and_modify(|at| *at = (*at).max(hops)).or_insert(hops);
    }

    pub(crate) fn hops(&self, thread: &str) -> u8 {
        self.reached(thread).unwrap_or(0)
    }

    /// [`Self::hops`], once a turn of its began.
    fn reached(&self, thread: &str) -> Option<u8> {
        self.chain.locked().get(thread).copied()
    }
}

/// Whether the host message `data` waits for the running turn to end rather than stop it.
pub fn never_interrupts(data: &Value) -> bool {
    data[tell::CONCLUDED] == true || data[overlap::FIELD] == true
}

/// The hop that work `bot`'s running turn adds, or has go on, takes in its chain (work that goes on in a row with no
/// message of the user's in between: a report's turn adding the next task, or having an ended thread go on). Near
/// the usage limit of `bot`'s agent or the one its threads start on, the chain pauses (`limit`): the user gets the
/// Continue notice in `chat` and the bot [`limit::PAUSED`]. Past `bot`'s brake on rounds (`limit::rounds`), refused.
fn next_hop(hub: &Hub, bot: &BotConfig, chat: &str, turn: &str) -> Result<u8, Brake> {
    use crate::chat::team::limit;
    let hops = limit::brake(hub, chat, turn, limit::Via::Work, [bot, &crate::agent::fallback::threads(bot)])
        .map_err(Brake::Usage)?
        .saturating_add(1);
    limit::rounds(hub, bot, hops).map_err(Brake::Rounds)?;
    Ok(hops)
}

/// Why work couldn't take one more hop ([`next_hop`]).
#[derive(Debug)]
enum Brake {
    /// The chain paused near the usage limit.
    Usage(&'static str),
    /// It went as far as the bot's brake on rounds.
    Rounds(String),
}

/// `report` of `task` as that is now: where the work is, and what it is called.
fn as_now(task: &Task, report: &Report) -> Report {
    Report { worktree: task.worktree.clone(), title: task.title.clone(), ..report.clone() }
}

/// Those of `reports` on `bot`'s work that are still to be read, with where the work is, as its worktree stands now. A
/// task has each until then, unless the user had it start over (`steer::retry`) or removed it since.
pub fn unread(store: &Store, bot: &str, reports: &[Report]) -> Vec<Report> {
    let tasks = tasks::load(store, bot);
    let now = |report: &Report| {
        let task = tasks.iter().find(|task| task.unread().any(|unread| unread == report))?;
        Some(as_now(task, report))
    };
    reports.iter().filter_map(now).collect()
}

/// Whether work `bot` handed out for `question` still owes a report: one a thread is at work on, or one on its way,
/// beside those in `read`, which the turn that asks has in hand. Once the user took a thread over, what it does for them
/// owes none.
pub fn works_for(store: &Store, bot: &str, question: &str, read: &[Report]) -> bool {
    let owes = |task: &Task| task.is_for(question) && !task.status.ended() && task.reply_to == tasks::ReplyTo::Source;
    let unread =
        |task: &Task| task.unread().any(|report| report.question() == Some(question) && !read.contains(report));
    tasks::load(store, bot).iter().any(|task| unread(task) || owes(task))
}

/// `bot`'s thread bots, without its group chats (`chat::group::chats`), which aren't the box's.
pub fn of(store: &Store, bot: &str) -> Vec<BotConfig> {
    let rows = store.thread_bots_of(bot).unwrap_or_else(|error| {
        tracing::warn!(error = format!("{error:#}"), "couldn't list threads");
        Vec::new()
    });
    let mut threads: Vec<BotConfig> = rows.into_iter().map(|r| r.config).filter(BotConfig::in_box).collect();
    threads.sort_by_key(|c| c.created_at);
    threads
}

/// What `thread`, one of bot `cfg`'s, takes from it as it is now: the chain behind its head (what it was started on or
/// switched to, else the bot's own; `fallback::chain`), with Thread settings on the threads' own; computer use and
/// Manage the team, only while the bot has them, its memory switches, Compact while idle and Keep the cache warm; and,
/// unless the thread keeps its own (`tasks::own_of`), its threads' mode, Fast mode (on the agent they run on only) and
/// when its chats are summarized (`fallback::threads`: Thread settings' where set, else the bot's; `tasks`: the bot's
/// box).
fn follow(store: &Store, cfg: &BotConfig, tasks: &[Task], thread: &mut BotConfig) {
    thread.computer = cfg.computer;
    thread.manage_team = cfg.manage_team;
    thread.department.clone_from(&cfg.department);
    thread.shared.clone_from(&cfg.shared);
    thread.agent_messaging = cfg.agent_messaging;
    thread.harness_memory = cfg.harness_memory;
    thread.codync_memory = cfg.codync_memory;
    thread.remember_person = cfg.remember_person;
    thread.idle_compaction = cfg.idle_compaction;
    thread.idle_compaction_after = cfg.idle_compaction_after;
    thread.idle_compaction_size = cfg.idle_compaction_size;
    thread.cache_warming = cfg.cache_warming;
    let chain = crate::agent::fallback::threads(cfg);
    let own = tasks::own_of(tasks, &thread.id);
    crate::agent::fallback::chain::follow(thread, &chain);
    plan::hold_fallbacks(store, thread);
    thread.compaction = own.compaction.unwrap_or(chain.compaction);
    thread.fast_mode = own.fast_mode.unwrap_or(chain.fast_mode && thread.backend == chain.backend);
    thread.mode = tasks::approval_of(cfg, tasks, thread).mode;
}

/// Thread `was`, which no actor runs, as `follow` gave it chain `now`: the fallback its main session is on (`from`)
/// with the thread it leaves for, when `now` no longer has that step.
fn lost(store: &Store, was: &BotConfig, now: &BotConfig) -> Option<(BotConfig, BotConfig)> {
    let step = crate::agent::bot::lost_step(store, was, now)?;
    Some((crate::agent::fallback::effective(was, step), now.clone()))
}

/// Each thread `lost` found goes back to its head as a switch while no actor runs does (`thread_model::switch`):
/// the agent it left doesn't reopen another's session, and its next message carries the conversation. Outside the
/// emit lock, which writing the handoff's line takes.
fn hand_off_lost(hub: &Hub, lost: Vec<(BotConfig, BotConfig)>) {
    for (from, to) in lost {
        let session = hub.store.bot(&to.id).ok().flatten().and_then(|row| row.session_id);
        let left = crate::agent::bot::leave_fallback(hub, &to)
            .and_then(|()| crate::agent::bot::owe_switch(hub, &from, &to, session));
        if let Err(error) = left {
            tracing::warn!(thread = %to.id, error = format!("{error:#}"), "couldn't move a thread off a fallback it lost");
        }
    }
}

/// `cfg`'s own agent, login, command or model, fallbacks, computer use, Manage the team, the agent's own session
/// messaging, compaction, memory switches or mode changed: its threads fall back the same way from their next agent
/// on, as the bot does, and take the rest from it (`follow`; a running turn switches mode right
/// away where the agent can, see `Cmd::Reconfigure`). Under the box's lock, which a new or reopened thread is saved under
/// as the bot then reads, so none misses this change; read, saved and sent under one lock, so nothing a thread saves
/// meanwhile is lost and a later change reaches it after this one.
pub fn bot_changed(hub: &Hub, cfg: &BotConfig) {
    let _boxes = hub.work.boxes.locked();
    let g = hub.emit_lock.locked();
    // The bot as saved now, not as this caller saved it: two changes at once reach the threads in the order they
    // were saved, the later one last.
    let saved = hub.store.bot(&cfg.id).ok().flatten().filter(|row| !row.deleted).map(|row| row.config);
    let cfg = saved.as_ref().unwrap_or(cfg);
    let mut threads = of(&hub.store, &cfg.id);
    let tasks = tasks::load(&hub.store, &cfg.id);
    let mut lost_steps = Vec::new();
    for thread in &mut threads {
        let was = thread.clone();
        follow(&hub.store, cfg, &tasks, thread);
        // A running thread moves off it itself (`Cmd::Reconfigure`).
        if !hub.has_actor(&thread.id) {
            lost_steps.extend(lost(&hub.store, &was, thread));
        }
    }
    if let Err(error) = hub.store.save_bots(&threads) {
        tracing::warn!(bot = %cfg.id, error = format!("{error:#}"), "couldn't give its threads the bot's settings");
        analytics::approvals_sync_failed(hub, analytics::ApprovalsStage::Save);
        return;
    }
    for thread in threads.into_iter().filter(|thread| hub.has_actor(&thread.id)) {
        let id = thread.id.clone();
        if let Err(error) = hub.send_cmd(&id, Cmd::Reconfigure(Box::new(thread))) {
            tracing::warn!(thread = %id, error = format!("{error:#}"), "couldn't give a thread its bot's settings");
        }
    }
    drop(g);
    hand_off_lost(hub, lost_steps);
}

/// Thread `thread` of `bot`'s, saved as it follows its bot now (`follow`; `tasks`: the box, held under its lock): a
/// thread back from the archive missed every change while it was parked.
fn follow_now(hub: &Hub, bot: &str, tasks: &[Task], thread: &str) {
    let g = hub.emit_lock.locked();
    let (Ok(Some(cfg)), Ok(Some(mut row))) = (hub.store.bot(bot), hub.store.bot(thread)) else { return };
    let was = row.config.clone();
    follow(&hub.store, &cfg.config, tasks, &mut row.config);
    if let Err(error) = hub.store.save_bot(&row.config) {
        tracing::warn!(thread, error = format!("{error:#}"), "couldn't give a thread its bot's settings");
        analytics::approvals_sync_failed(hub, analytics::ApprovalsStage::Save);
        return;
    }
    drop(g);
    hand_off_lost(hub, lost(&hub.store, &was, &row.config).into_iter().collect());
}

/// At host start, before threads resume (`pick_up` starts their actors from their rows): each thread takes from its bot what `bot_changed` keeps
/// so from then on (a row saved before that, or one a failed save left behind), and each group chat its member's setup
/// as `group::chats::sync` gives it (a change of the member's while the chat didn't run reaches it only at its next
/// room turn). A thread found stale is reported (`approvals_sync_failed` `stale`); a group chat isn't, as that wait is
/// by design.
fn align_threads(hub: &Hub) {
    let g = hub.emit_lock.locked();
    let mut lost_steps = Vec::new();
    // Each bot and its box, read once for all its threads.
    let mut bots: HashMap<String, Option<(BotConfig, Vec<Task>)>> = HashMap::new();
    let aligned: Vec<BotConfig> = hub
        .store
        .thread_bots()
        .unwrap_or_default()
        .into_iter()
        // A thread's side session takes its thread's setup at its next turn (`group::chats::sync`).
        .filter(|row| !row.config.is_thread_side())
        .filter_map(|row| {
            let was = row.config;
            let bot = bots.entry(was.owner().to_owned()).or_insert_with_key(|owner| {
                let cfg = hub.store.bot(owner).ok().flatten().filter(|row| !row.deleted)?.config;
                let tasks = tasks::load(&hub.store, owner);
                Some((cfg, tasks))
            });
            let (cfg, tasks) = bot.as_ref()?;
            if was.is_group_chat() {
                let synced = as_side(cfg, cfg.clone(), was.id.clone(), was.created_at);
                return (serde_json::to_value(&synced).ok() != serde_json::to_value(&was).ok()).then_some(synced);
            }
            let mut aligned = was.clone();
            follow(&hub.store, cfg, tasks, &mut aligned);
            lost_steps.extend(lost(&hub.store, &was, &aligned));
            let stale = was.mode != aligned.mode;
            if stale {
                let asks_nothing = |c: &BotConfig| maneki_agent::modes::asks_nothing(c.mode.as_deref());
                let freer = asks_nothing(&was) && !asks_nothing(&aligned);
                analytics::approvals_sync_failed(hub, analytics::ApprovalsStage::Stale { freer });
            }
            let moved = was.fallbacks != aligned.fallbacks;
            // A plan's chain also changes with what this computer's sandbox holds (`plan::hold_fallbacks`).
            if moved && !was.plan {
                analytics::thread_fallbacks_stale(hub, &was.backend);
            }
            let rest = |c: &BotConfig| (c.computer, c.manage_team, c.compaction, c.idle_choice(), c.cache_warming);
            (stale || moved || rest(&was) != rest(&aligned)).then_some(aligned)
        })
        .collect();
    if let Err(error) = hub.store.save_bots(&aligned) {
        tracing::warn!(error = format!("{error:#}"), "couldn't give threads their bots' settings");
        analytics::approvals_sync_failed(hub, analytics::ApprovalsStage::Save);
        return;
    }
    drop(g);
    hand_off_lost(hub, lost_steps);
}

/// What other bots and threads are told `cfg` is when its turn holds something they wait for: its bot's name, said
/// as a thread of it for a thread.
pub fn session_name(store: &Store, cfg: &BotConfig) -> String {
    let Some(bot) = cfg.thread_of.as_deref() else { return cfg.name.clone() };
    let name = store.bot(bot).ok().flatten().map_or_else(|| cfg.name.clone(), |row| row.config.name);
    format!("A thread of {name}")
}

/// The bot `id` is to the user: a thread's bot, else `id` itself.
pub fn owner(store: &Store, id: &str) -> String {
    let thread_of = store.bot(id).ok().flatten().and_then(|row| row.config.thread_of);
    thread_of.unwrap_or_else(|| id.to_owned())
}

/// The actor that waits on an approval card's answer: the thread that raised it, else in a group the member's group
/// chat there (`chat::group::chats`), as a side's on its page, else the chat's own.
pub fn card_actor(card: &Entry) -> String {
    if let Some((page, side)) = rounds::card_place(&card.data) {
        return chats::id(page, side);
    }
    if let Some(thread) = card.data["thread"]["id"].as_str() {
        return thread.to_owned();
    }
    match card.data["author"].as_str() {
        Some(member) if member != card.bot_id => chats::id(&card.bot_id, member),
        _ => card.bot_id.clone(),
    }
}

/// A direct follow-up stays local through retries, a host restart and replies
/// to a request it sent. External apps retain their original permissions.
pub fn direct_input(data: &Value) -> bool {
    users_words(data) && data["decisionId"].is_null()
}

pub fn direct(hub: &Hub, cfg: &BotConfig) -> bool {
    task_of(&hub.store, cfg).is_none_or(|task| {
        task.reply_to == tasks::ReplyTo::Thread || task.source.is_user() && task.started_by.is_none()
    }) || hub
        .runtime(&cfg.id)
        .message
        .and_then(|id| hub.store.entry(&id))
        .is_some_and(|entry| direct_input(&entry.data))
}

/// The id of the task that `thread` works on.
pub(crate) fn task_id_of(store: &Store, thread: &str) -> Option<String> {
    let cfg = store.bot(thread).ok().flatten()?.config;
    task_of(store, &cfg).map(|task| task.id)
}

fn task_of(store: &Store, cfg: &BotConfig) -> Option<Task> {
    tasks::of_thread(&tasks::load(store, cfg.thread_of.as_deref()?), &cfg.id).cloned()
}

/// The task thread `cfg` works on, or worked on last (in its bot's box, else the archive), which its conversation
/// stands for.
fn shown_task(store: &Store, cfg: &BotConfig) -> Option<Task> {
    let owner = cfg.thread_of.as_deref()?;
    let task = tasks::display_task(&tasks::load(store, owner), &cfg.id).cloned();
    task.or_else(|| archive::last_of(store, owner, &cfg.id))
}

pub fn conversation_task(store: &Store, cfg: &BotConfig) -> Option<(String, String)> {
    shown_task(store, cfg).map(|task| (task.id, task.title))
}

/// What a thread is called: its task's title (its row carries its bot's name); any other bot's own name.
pub fn side_name(store: &Store, cfg: &BotConfig) -> String {
    let thread = cfg.is_thread() && !cfg.is_group_chat();
    if thread {
        // interface-text-ok: stands in for a name, which no app translates
        conversation_task(store, cfg).map_or_else(|| "Thread".into(), |(_, title)| title)
    } else {
        cfg.name.clone()
    }
}

/// The task of thread `cfg` when it works in a folder on another computer: its id, its title and that folder.
pub fn task_remote(
    store: &Store,
    cfg: &BotConfig,
) -> Option<(String, String, crate::remote_work::folder::RemoteFolder)> {
    let task = task_of(store, cfg)?;
    Some((task.id, task.title, task.setup.remote?))
}

/// Keeps what became of thread `cfg`'s folder on another computer (the worktree made there).
pub fn set_task_remote(hub: &Hub, cfg: &BotConfig, remote: crate::remote_work::folder::RemoteFolder) {
    update(hub, cfg, "its remote folder", |task| task.setup.remote = Some(remote));
}

/// The project folder the task of thread `cfg` was set to work in, when it names one.
pub fn task_folder(store: &Store, cfg: &BotConfig) -> Option<String> {
    task_of(store, cfg)?.setup.cwd
}

/// The project thread `cfg` made its Codync worktree of (`worktree::is_worktree`): the folder the host made it of, as
/// it saved it then (never the bot's default project now, nor read from the worktree). None for any other folder.
pub fn worktree_project(store: &Store, cfg: &BotConfig) -> Option<String> {
    if !cfg.is_thread() || !is_worktree(&cfg.cwd) {
        return None;
    }
    task_of(store, cfg)?.worktree?.source
}

/// Changes the task thread `cfg` works on, for a change whose loss only costs a detail (`what`, for the log).
fn update(hub: &Hub, cfg: &BotConfig, what: &str, change: impl FnOnce(&mut Task)) -> bool {
    let Some(bot) = cfg.thread_of.as_deref() else { return false };
    let changed = tasks::change(hub, bot, |tasks| {
        let task = tasks::of_thread_mut(tasks, &cfg.id);
        Ok(task.map(change).is_some())
    });
    changed.unwrap_or_else(|error| {
        tracing::warn!(thread = %cfg.id, what, error = format!("{error:#}"), "couldn't save a task's detail");
        false
    })
}

/// The task thread `cfg` works on, as the cards it puts in its bot's chat name it ([`mark`]): its id and title.
pub fn card_task(store: &Store, cfg: &BotConfig) -> Option<(String, String)> {
    task_of(store, cfg).map(|task| (task.id, task.title))
}

/// What marks an entry a thread puts in its bot's chat as its task's (`data.author`, `data.thread`, `data.task`).
pub struct TaskMark {
    /// The thread's bot, whose chat it is.
    pub bot: String,
    thread: String,
    title: String,
    task: Option<String>,
}

impl TaskMark {
    /// The thread it marks as.
    pub fn thread(&self) -> &str {
        &self.thread
    }

    /// Marks `data`: to the user it is the bot's; an answer finds the thread by `data.thread.id` ([`card_actor`]).
    pub fn apply(&self, data: &mut Value) {
        data["author"] = self.bot.as_str().into();
        data["thread"] = json!({"id": self.thread, "title": self.title});
        data["task"] = self.task.clone().into();
    }
}

/// From thread `cfg`: what marks an entry in its bot's chat as its task's, named by what the user knows it by. None
/// for a bot's own.
pub fn mark(store: &Store, cfg: &BotConfig) -> Option<TaskMark> {
    // A group chat's cards go in the room it answers, as the room's other entries do.
    // A plan thread's cards stay in it: it is a conversation with the user of its own.
    let bot = cfg.thread_of.clone().filter(|_| cfg.in_box() && !cfg.plan)?;
    let (task, title) = card_task(store, cfg).unzip();
    Some(TaskMark { bot, thread: cfg.id.clone(), title: title.unwrap_or_default(), task })
}

/// Thread `cfg`'s session began on its task: once, so a later session of the thread (a restart, a fallback) doesn't
/// make the task's worktree again.
pub fn began(hub: &Hub, cfg: &BotConfig) {
    if cfg.is_thread() && task_of(&hub.store, cfg).is_some_and(|task| !task.began) {
        update(hub, cfg, "its start", |task| task.began = true);
    }
}

/// A turn of thread `cfg` starts on `messages`: one the user or an app wrote starts a new chain. Any other goes on in
/// the one it is in (`update::update`); a task's first, in the one it was added in
/// (`dispatch::begin`, or here after a host restart). One that is further into its chain takes the thread's work along.
pub fn thread_turn_starts(hub: &Hub, cfg: &BotConfig, messages: &[String]) {
    // A side of a page, or a member of a group, has no work of its own.
    if !cfg.is_thread() || cfg.is_group_chat() {
        return;
    }
    // It goes on after all, so a Stop of its turn before is over: who stops this one says so again.
    let task = task_of(&hub.store, cfg);
    if task.as_ref().is_some_and(|task| !task.status.ended() && task.stopped_by.is_some()) {
        update(hub, cfg, "its turn", |task| task.stopped_by = None);
    }
    if messages.iter().filter_map(|id| hub.store.entry(id)).any(|e| e.data["from"] != "host") {
        return hub.work.answering(&cfg.id, 0);
    }
    if let Some(task) = task {
        hub.work.chain.locked().entry(cfg.id.clone()).or_insert(task.hops);
    }
    if let Some(hops) = hub.team.chain_hops(&cfg.id).filter(|hops| *hops > 0) {
        hub.work.carry(&cfg.id, hops);
    }
}

/// A turn of thread `cfg` that the last host left goes on `hops` into its chain. Its task may have come further before
/// the user wrote to it, which started the count over.
pub fn thread_turn_resumes(hub: &Hub, cfg: &BotConfig, hops: u8) {
    if cfg.in_box() {
        hub.work.answering(&cfg.id, hops);
    }
}

/// Thread `cfg`'s turn ended, and its task waits for an answer: others may have its place meanwhile.
pub fn rests(hub: &Arc<Hub>, cfg: &BotConfig) {
    dispatch::run(hub, cfg.owner(), Some(&cfg.id));
}

/// `bot`'s own turn ended: the tasks it added may start now, since stopping that turn drops them. A turn the user
/// stopped takes the tasks it added with it.
pub fn turn_over(hub: &Arc<Hub>, bot: &str, stopped: bool) {
    let added = hub.work.added.locked().remove(bot).unwrap_or_default();
    if stopped && !added.is_empty() {
        let dropped = tasks::change(hub, bot, |tasks| {
            tasks.retain(|i| !(i.status == Status::Waiting && added.contains(&i.id)));
            Ok(())
        });
        if let Err(error) = dropped {
            tracing::warn!(bot, error = format!("{error:#}"), "couldn't drop a stopped turn's work");
        }
    }
    dispatch::run(hub, bot, Some(bot));
}

/// Thread `cfg`'s turn ended: its task says how, its result goes where its source reads it (the bot's own work: a
/// report, as a turn in the chat), and the dispatcher decides what the thread does next. A task the user stopped
/// reports nothing: they know. While a message the user wrote to its thread still waits for its turn the task isn't
/// over: that turn's end is its end. Nor while work the turn left runs in the background ([`Outcome::Waiting`]): the
/// task waits on it ([`phase::Phase::Background`]), its agent and session stay as they
/// are, and what the turn said is kept as progress. Nor when the turn said nothing to report: the host asks for the
/// report once ([`phase::Phase::Settling`]). Whether its agent and session stay for either.
pub fn finished(hub: &Arc<Hub>, cfg: &BotConfig, outcome: Outcome) -> bool {
    let hung = hub.work.hung.locked().remove(&cfg.id);
    // The host stopped it, not the user: its task owes a report and has none. One that came after all stands.
    let outcome = if hung && !matches!(outcome, Outcome::Done(Some(_))) { Outcome::Done(None) } else { outcome };
    // A group chat has no task: its turn's end is its page's, which waits for what the
    // turn left running (`rounds::ended`).
    let Some(bot) = cfg.thread_of.as_deref().filter(|_| cfg.in_box()) else {
        let Some((page, side)) = conversation::of_fork(&hub.store, &cfg.id) else { return false };
        if matches!(outcome, Outcome::Waiting { .. }) {
            return true;
        }
        rounds::rested(hub, page, side);
        return false;
    };
    let (owner, thread) = (bot.to_owned(), cfg.id.clone());
    let next = move |hub: &Arc<Hub>| dispatch::run(hub, &owner, Some(&thread));
    let left = matches!(outcome, Outcome::Waiting { .. });
    let mut goes_on = false;
    let mut settled = None;
    let mut asked = None;
    let mut prior = None;
    let ended = tasks::change(hub, bot, |tasks| {
        if let Some(first) = thread::waiting(&hub.store, &cfg.id).first() {
            goes_on = true;
            // An explicit steer joins the delegation. A separate typed turn has its own
            // destination. Save the preceding report before it can see any of those words.
            if direct_input(&first.data) && !matches!(outcome, Outcome::Stopped | Outcome::Waiting { .. }) {
                prior = before_direct(hub, tasks, &cfg.id, outcome);
            }
            return Ok(None);
        }
        let Some(task) = tasks::of_thread_mut(tasks, &cfg.id) else {
            return Ok(None);
        };
        match &outcome {
            Outcome::Waiting { text } => {
                // The turn asked for the report left work running instead: its report comes once that ends.
                if let Some(settling) = task.settling.take() {
                    settled_event(hub, cfg, settling.why, "background");
                }
                if let Some(text) = report_text(task, text.clone()) {
                    task.progress = Some(text);
                }
                goes_on = true;
                return Ok(None);
            }
            Outcome::Done(text)
                if task.settling.is_none()
                    // A run's result may be nothing (`(pass)`); reopened, it reports as the bot's own work does.
                    && (!task.source.is_routine() || sources::run_over(task))
                    && report_text(task, text.clone()).is_none()
                    && ask_for_report(hub, cfg, SettleWhy::NoText) =>
            {
                task.settling = Some(Settling::now(SettleWhy::NoText));
                settled = Some(SettleWhy::NoText);
                goes_on = true;
                return Ok(None);
            }
            _ => {}
        }
        asked = task.settling.map(|s| s.why);
        let mut ended = end_claimed(tasks, &cfg.id, outcome);
        stamp_report(hub, &cfg.id, tasks, &mut ended);
        Ok(ended)
    });
    if ended.is_ok()
        && let Some(task) = prior
    {
        deliver(hub, bot, &task);
    }
    if let Some(why) = settled {
        settled_event(hub, cfg, why, "asked");
    }
    if let (Some(why), Ok(Some((task, _)))) = (asked, &ended) {
        let action = match (task.status, task.failure) {
            (Status::Done, _) => "reported",
            (_, Some(Failure::NoReport)) if hung => "hung",
            (_, Some(Failure::NoReport)) => "no_report",
            _ => "ended",
        };
        settled_event(hub, cfg, why, action);
    }
    // Its turn may have opened or changed a pull request.
    pull::refresh(hub, bot, &cfg.id, pull::TURN_EVERY);
    hub.linear.poke();
    match ended {
        Ok(Some(over)) => close(hub, bot, over, next),
        Ok(None) => {
            next(hub);
        }
        Err(error) => {
            host_error!(hub, "couldn't save a task's end", error: &error, thread = %cfg.id);
            next(hub);
        }
    }
    // Its agent stays for the request it was just sent, as for the work it left running.
    goes_on && (left || settled.is_some())
}

/// Thread `cfg`'s task still works, but nothing of it runs or waits any more (`why`): the host asks it for its report
/// once ([`phase::Phase::Settling`]); its task fails if none comes by [`phase::SETTLE_DEADLINE_MS`]. Once only: a
/// thread asked already isn't asked again. Whether it was asked now. A side's fork on a page is asked by its round
/// (`rounds::rested`), which has no report to wait for.
pub fn settle(hub: &Arc<Hub>, cfg: &BotConfig, why: SettleWhy) -> bool {
    let Some(bot) = cfg.thread_of.as_deref().filter(|_| cfg.in_box()) else {
        if let Some((page, side)) = chats::place(&cfg.id) {
            rounds::rested(hub, page, side);
        }
        return false;
    };
    let asked = tasks::change(hub, bot, |tasks| {
        let task = tasks::of_thread_mut(tasks, &cfg.id);
        let Some(task) = task.filter(|task| task.settling.is_none()) else { return Ok(false) };
        if !ask_for_report(hub, cfg, why) {
            return Ok(false);
        }
        task.settling = Some(Settling::now(why));
        Ok(true)
    });
    match asked {
        Ok(asked) => {
            if asked {
                settled_event(hub, cfg, why, "asked");
            }
            asked
        }
        Err(error) => {
            host_error!(hub, "couldn't ask a thread for its report", error: &error, thread = %cfg.id);
            false
        }
    }
}

/// The report thread `thread` of `bot` was asked for (`settle`) didn't come by its deadline: its task fails
/// (`NoReport`), with what it said along the way, unless a turn of it began or it reported meanwhile.
fn overdue(hub: &Arc<Hub>, bot: &str, thread: &str) {
    let ended = tasks::change(hub, bot, |tasks| {
        let late = tasks::of_thread(tasks, thread)
            .and_then(|task| task.settling)
            .filter(|s| s.overdue(phase::busy(hub, thread), now_ms()));
        let Some(settling) = late else { return Ok(None) };
        let mut over = end_claimed(tasks, thread, Outcome::Done(None));
        stamp_report(hub, thread, tasks, &mut over);
        Ok(over.map(|over| (over, settling.why)))
    });
    match ended {
        Ok(Some((over, why))) => {
            if let Ok(Some(row)) = hub.store.bot(thread) {
                settled_event(hub, &row.config, why, "overdue");
            }
            let (owner, thread) = (bot.to_owned(), thread.to_owned());
            close(hub, bot, over, move |hub| dispatch::run(hub, &owner, Some(&thread)));
        }
        Ok(None) => {}
        Err(error) => {
            host_error!(hub, "couldn't end a task whose report never came", error: &error, thread);
        }
    }
}

/// Whether `thread`'s turn still hangs where the watch found it, its transcript last changed at `step`: then its end
/// fails the task (`NoReport`, [`finished`]), with what it said along the way. Asked by its actor as it stops the turn
/// (`Cmd::StopHung`), so a step, a message or a card that came
/// meanwhile keeps it going.
pub(crate) fn hung_at(hub: &Hub, thread: &str, step: i64) -> bool {
    let hung = phase::reporting(hub, thread) && watch::last_step(hub, thread) == Some(step);
    if hung {
        tracing::warn!(thread, "a thread's turn hung instead of reporting: stopping it");
        hub.work.hung.locked().insert(thread.to_owned());
    }
    hung
}

/// Thread `cfg`'s reopened turn has started its agent prompt: a failure from here on fails the task instead of keeping
/// its earlier done state.
pub fn round_started(hub: &Hub, cfg: &BotConfig) {
    let Some(bot) = cfg.thread_of.as_deref() else { return };
    if task_of(&hub.store, cfg).is_none_or(|t| t.prior_done.is_none()) {
        return;
    }
    let cleared = tasks::change(hub, bot, |tasks| {
        if let Some(task) = tasks::of_thread_mut(tasks, &cfg.id) {
            task.prior_done = None;
        }
        Ok(())
    });
    if let Err(error) = cleared {
        tracing::warn!(thread = %cfg.id, error = format!("{error:#}"), "couldn't clear a reopened task's prior done state");
    }
}

/// Whether thread `cfg` works in a worktree of one of its bot's tasks that went or is on its way out, whose folder may
/// still be there.
pub fn leaves_worktree(hub: &Hub, cfg: &BotConfig) -> bool {
    let Some(bot) = cfg.thread_of.as_deref().filter(|_| is_worktree(&cfg.cwd)) else { return false };
    tasks::load(&hub.store, bot).iter().filter_map(|t| t.worktree.as_ref()).any(|w| w.leaves(&cfg.cwd))
}

/// Moves a thread whose worktree folder disappeared on disk back to its task's folder, when that folder exists.
/// Returns the new working folder if moved.
pub fn back_to_task_folder(hub: &Hub, cfg: &BotConfig) -> Option<String> {
    let bot = cfg.thread_of.as_deref()?;
    let owner = hub.store.bot(bot).ok().flatten()?.config;
    let task = task_of(&hub.store, cfg)?;
    let folder = task.folder(&owner);
    if folder == cfg.cwd || !std::path::Path::new(&folder).is_dir() {
        return None;
    }
    let mut row = hub.store.bot(&cfg.id).ok().flatten().map_or_else(|| cfg.clone(), |r| r.config);
    row.cwd.clone_from(&folder);
    let saved = {
        let _g = hub.emit_lock.locked();
        hub.store.save_bot(&row)
    };
    if let Err(error) = saved {
        tracing::warn!(thread = %cfg.id, error = format!("{error:#}"), "couldn't move a thread back to its task folder");
        return None;
    }
    Some(folder)
}

/// Whether thread `cfg` still works on a task of its bot's.
pub fn works_on(store: &Store, cfg: &BotConfig) -> bool {
    task_of(store, cfg).is_some()
}

/// Posts the host's request for thread `cfg`'s report (`why`) in its thread. Whether it could.
fn ask_for_report(hub: &Arc<Hub>, cfg: &BotConfig, why: SettleWhy) -> bool {
    let data = host_message(hub, cfg, prompts::settle(why));
    if let Err(error) = thread::post_to(hub, cfg, data) {
        host_error!(hub, "couldn't ask a thread for its report", error: &error, thread = %cfg.id);
        return false;
    }
    true
}

/// The host's message to thread `cfg` (as its thread shows it, then as its agent hears it), held as the turn it
/// follows was.
fn host_message(hub: &Hub, cfg: &BotConfig, (said, told): (String, String)) -> Value {
    let mut data = json!({"text": said, "from": "host", crate::chat::prompt::TOLD: told});
    level::stamp_hold(&mut data, hub.ceilings.held(&cfg.id));
    data
}

/// The host's request that thread `cfg` go on with the turn its agent began by itself, which no agent could answer
/// now: kept while the turn runs, whose level it carries, and posted once one can (`agent::fallback::resend`).
pub fn go_on_request(hub: &Hub, cfg: &BotConfig) -> Value {
    host_message(hub, cfg, prompts::go_on())
}

/// `thread_settled`: what came of the host's request for thread `cfg`'s report (`action`: `asked`, `reported`,
/// `no_report`, `ended` otherwise (failed, stopped), `background` when the asked turn left work running instead,
/// `overdue` when its deadline passed, `hung` when the turn that should have given it made no progress and was stopped).
fn settled_event(hub: &Hub, cfg: &BotConfig, why: SettleWhy, action: &str) {
    let properties = json!({"action": action, "why": why, "agent": cfg.backend});
    analytics::capture(hub, Event::ThreadSettled, properties.as_object().cloned().unwrap_or_default());
}

/// A task that just ended, with its worktree when that is to be looked over before its report says where the
/// work is.
type Over = (Task, Option<Worktree>);

/// The report of a task that `thread` just ended says what its last turn leaves with it ([`Report::left_by`]): both the
/// returned snapshot's and the saved box row's.
fn stamp_report(hub: &Hub, thread: &str, tasks: &mut [Task], ended: &mut Option<Over>) {
    let Some((task, _)) = ended.as_mut() else { return };
    // What the user asked in the thread itself leaves none: one that still waits there is an earlier round's.
    let Some(at) = task.report.as_ref().map(|report| report.at) else { return };
    left_by(hub, thread, task, at);
    if let Some(saved) = tasks.iter_mut().find(|t| t.id == task.id) {
        left_by(hub, thread, saved, at);
    }
}

/// [`Report::left_by`] for each report of the round of `task` that ended `at`.
fn left_by(hub: &Hub, thread: &str, task: &mut Task, at: i64) {
    let round = task.earlier.iter_mut().chain(&mut task.report).filter(|report| report.at == at);
    round.for_each(|report| report.left_by(hub, thread));
}

/// The actor keeps its seat, folder and session for the user's queued turn.
/// Only the delegated round closes. Recovery can still find its unacknowledged report.
fn before_direct(hub: &Hub, tasks: &mut [Task], thread: &str, outcome: Outcome) -> Option<Task> {
    let active = tasks::of_thread_mut(tasks, thread)?;
    if !active.source.is_bot() || active.kind != Kind::Work || active.reply_to == tasks::ReplyTo::Thread {
        return None;
    }
    let mut snapshot = active.clone();
    let mut prior = end(std::slice::from_mut(&mut snapshot), thread, outcome)?;
    if let Some(at) = prior.report.as_ref().map(|report| report.at) {
        left_by(hub, thread, &mut prior, at);
    }
    (active.report, active.earlier) = (prior.report.clone(), prior.earlier.clone());
    active.told.clear();
    active.reply_to = tasks::ReplyTo::Thread;
    active.restarted = true;
    active.new_round();
    Some(prior)
}

/// The outside app that started `bot`'s task `id` is about to stop its thread's turn.
pub fn stopped_by_app(hub: &Hub, bot: &str, id: &str) -> Result<()> {
    tasks::change(hub, bot, |tasks| {
        // One that ended meanwhile was stopped by someone else, which stands.
        let task = tasks::find(tasks, id)?;
        if !task.status.ended() {
            task.stopped_by = Some(Party::App);
        }
        Ok(())
    })
}

/// [`end`], with the ended task's worktree claimed.
fn end_claimed(tasks: &mut [Task], thread: &str, outcome: Outcome) -> Option<Over> {
    let mut task = end(tasks, thread, outcome)?;
    let worktree = worktree::claim(tasks, &task.id);
    // Held for the work that follows it, but its thread removed it: its report says so, not that work goes on there.
    if worktree.is_none()
        && let Some(held) = tasks.iter_mut().find(|i| i.id == task.id).and_then(|i| i.worktree.as_mut())
        && worktree::gone_meanwhile(held)
    {
        task.worktree = Some(held.clone());
    }
    Some((task, worktree))
}

/// `bot`'s task ended: its worktree is looked over if it has one to, it says so and its result goes where its
/// source reads it ([`ended`]), and `then` follows.
fn close(hub: &Arc<Hub>, bot: &str, (task, worktree): Over, then: impl FnOnce(&Arc<Hub>) + Send + 'static) {
    // A worktree on another computer is handed on to the work that follows this task, which looks it over at its end.
    let followed =
        tasks::load(&hub.store, bot).iter().any(|t| !t.status.ended() && t.after.as_deref() == Some(&task.id));
    if !followed {
        crate::remote_work::folder::leave(hub, bot, task.setup.remote.as_ref());
    }
    let Some(worktree) = worktree else {
        // One its thread removed meanwhile (`end_claimed`) takes its dev servers along.
        if let Some(gone) = task.worktree.as_ref().filter(|w| w.left == Left::Gone) {
            worktree::end_servers_in(hub, gone);
        }
        ended_with(hub, bot, &task, true);
        return then(hub);
    };
    let owner = bot.to_owned();
    worktree::settle_then(hub, bot, &task.id.clone(), worktree, Some(leftovers::When::TaskEnd), move |hub| {
        // Only the worktree changed for this round. A newer round may already have a different recipient.
        let mut task = task;
        let reopened = tasks::load(&hub.store, &owner).into_iter().find(|i| i.id == task.id).is_some_and(|saved| {
            task.worktree = saved.worktree;
            !saved.status.ended()
        });
        ended_with(hub, &owner, &task, !reopened);
        then(hub);
    });
}

/// Ends the task `thread` works on, in `tasks`. None: it has none (stopped, or it gave way), or a host restart or a
/// lost thread cut it off for the first time and it waits again.
fn end(tasks: &mut [Task], thread: &str, outcome: Outcome) -> Option<Task> {
    let front = tasks::front(tasks);
    let task = tasks::of_thread_mut(tasks, thread)?;
    let progress = task.progress.take();
    let prior_done = task.prior_done.take();
    // A finished task that was reopened and couldn't start stays done with its earlier result; the failed start is
    // reported on its own in plain words to whoever sent the words.
    if let Some(prior) = prior_done {
        let not_started = match &outcome {
            Outcome::Failed(Failure::Start, why) => Some((why.as_str(), false)),
            Outcome::Undispatched(why) => Some((why.as_str(), true)),
            _ => None,
        };
        if let Some((why, dispatch)) = not_started {
            let detail = why.strip_prefix(NOT_STARTED).unwrap_or(why).to_owned();
            let reason = if dispatch {
                "dispatch"
            } else if detail.starts_with("folder ") && detail.ends_with(" does not exist") {
                "missing_folder"
            } else {
                "start"
            };
            task.status = Status::Done;
            task.ended_at = prior.ended_at.or_else(|| Some(now_ms()));
            task.result = prior.result;
            task.failure = None;
            task.undispatched = false;
            task.resume_failed = Some(tasks::ResumeFailed { detail: detail.clone(), reason });
            if task.reply_to == tasks::ReplyTo::Thread {
                task.told.clear();
                return Some(Task { report: None, ..task.clone() });
            }
            let report = Report {
                task: task.id.clone(),
                title: task.title.clone(),
                outcome: Err(detail),
                hops: task.hops,
                worktree: None,
                told: std::mem::take(&mut task.told),
                level: None,
                stayed_done: true,
                at: now_ms(),
                from: AskedFrom::default(),
            };
            task.came_to(Some(report));
            return Some(task.clone());
        }
    }
    let (status, result, failure) = match outcome {
        // Only the bot's own work starts again: a routine run or a request done twice could act twice.
        Outcome::Failed(Failure::Restart | Failure::Lost, _) if !task.restarted && task.source.own() => {
            task.progress = progress;
            task.set_aside(front);
            task.restarted = true;
            task.cut_in = true;
            return None;
        }
        // Its agent's work ended with no turn of its own after it: what the thread said last is all there is.
        Outcome::Done(text) | Outcome::Waiting { text } => {
            match report_text(task, text) {
                Some(text) => {
                    let (text, joined) = with_progress(task, text, progress.as_deref());
                    // Kept on the ended task only when it went into the report (`work_finished`'s `progressJoined`).
                    task.progress = progress.filter(|_| joined);
                    (Status::Done, Some(Ok(text)), None)
                }
                // A routine run with nothing to tell says nothing (`(pass)`), unless the host asked it for its report.
                None if task.source.is_routine() && !sources::run_over(task) && task.settling.is_none() => {
                    (Status::Done, Some(Ok(String::new())), None)
                }
                // Asked for its report and gave none (`settling`): what it said along the way is all there is.
                None => {
                    let why = match progress {
                        Some(said) => format!("it ended without a report. What it said last along the way:\n\n{said}"),
                        None => "it ended without a report".to_owned(),
                    };
                    (Status::Failed, Some(Err(why)), Some(Failure::NoReport))
                }
            }
        }
        Outcome::Failed(failure, why) => (Status::Failed, Some(Err(why)), Some(failure)),
        // To its bot, and in the box, a turn that never began; only `work_finished` tells the two apart.
        Outcome::Undispatched(why) => {
            task.undispatched = true;
            (Status::Failed, Some(Err(why)), Some(Failure::Start))
        }
        Outcome::Stopped => (Status::Stopped, None, None),
    };
    task.status = status;
    // The app that started the thread said so before it stopped the turn (`stopped_by_app`); anyone else is the user.
    task.stopped_by = (status == Status::Stopped).then(|| task.stopper());
    task.ended_at = Some(now_ms());
    task.result = result.as_ref().map(|r| r.clone().unwrap_or_else(|why| why)).filter(|r| !r.is_empty());
    task.failure = failure;
    if task.reply_to == tasks::ReplyTo::Thread {
        // Leave any earlier, unacknowledged report in the box for recovery. This round delivers nothing.
        task.told.clear();
        return Some(Task { report: None, ..task.clone() });
    }
    let report = result.map(|outcome| Report {
        task: task.id.clone(),
        title: task.title.clone(),
        outcome,
        hops: task.hops,
        worktree: None,
        told: std::mem::take(&mut task.told),
        level: None,
        stayed_done: false,
        at: now_ms(),
        from: AskedFrom::default(),
    });
    task.came_to(report);
    Some(task.clone())
}

/// A report the host asked for (`settling`) too short to stand alone (under [`POINTER_MAX`] characters, "see above")
/// after a longer message the round said along the way (`progress`) starts with that message, so the chat never gets a
/// pointer to words it never saw. A report the thread gave by itself is its own.
/// The report, and whether it took the progress in.
fn with_progress(task: &Task, text: String, progress: Option<&str>) -> (String, bool) {
    match progress {
        Some(said)
            if task.settling.is_some()
                && text.chars().count() < POINTER_MAX
                && said.len() > text.len()
                && !text.contains(said) =>
        {
            let most = if task.source.own() { MAX_REPORT } else { usize::MAX };
            (maneki_agent::acp::truncate(&format!("{said}\n\n{text}"), most), true)
        }
        _ => (text, false),
    }
}

/// What its thread's last message gives as `task`'s report: one to the bot's own turn carries only so much; a routine
/// run's or a request's result is posted whole, as its message.
fn report_text(task: &Task, text: Option<String>) -> Option<String> {
    let most = if task.source.own() { MAX_REPORT } else { usize::MAX };
    text.map(|t| maneki_agent::acp::truncate(t.trim(), most)).filter(|t| !t.is_empty())
}

/// `work_finished` for `task`, which just ended. `agent`: the one its thread was given, where a thread took it (a turn
/// that fell back names the agent it ran on in `turn_finished`).
fn finished_properties(task: &Task, agent: Option<&str>) -> serde_json::Map<String, Value> {
    let mut properties = json!({
        "outcome": task.status,
        "minutes": (now_ms() - task.started_at.unwrap_or(task.created_at)) / 60_000,
        "source": task.source.kind(), "worktree": task.worktree.is_some(),
        "kind": task.kind.as_str(), "fromPlan": task.from_plan.is_some(), "fromGroup": task.chat.group().is_some(),
    });
    // A plan whose turn ended with no work started from it stays open (`planOpen`); a plan ended done without it is
    // the bug of a plan thread moving to Done before the user started it.
    if plan::is_open(task) {
        properties["planOpen"] = true.into();
    }
    if task.reply_to == tasks::ReplyTo::Thread {
        // A direct follow-up reopens its task (`restarted`): one tried again from its brief reports to its chat.
        properties["directReply"] = match (task.restarted, task.report.is_some()) {
            (false, _) => "tried_again",
            (true, true) => "unexpected_report",
            (true, false) => "thread",
        }
        .into();
    }
    if let Some(started) = task.started_at {
        properties["waitedMs"] = (started - task.created_at).max(0).into();
    }
    if let Some(agent) = agent {
        properties["agent"] = agent.into();
    }
    if let Some(failure) = task.failure {
        properties["error"] = if task.undispatched { "dispatch".into() } else { json!(failure) };
    }
    match task.worktree.as_ref().map(|w| w.left) {
        Some(Left::Kept) => properties["kept"] = true.into(),
        Some(Left::Gone) => properties["worktreeGone"] = true.into(),
        Some(Left::InUse | Left::Settling | Left::Removing | Left::Removed) | None => {}
    }
    if task.place == worktree::Place::NoWorktree {
        properties["worktreeFailed"] = true.into();
    }
    // Its report only pointed back to what it said along the way, which it now starts with (`with_progress`).
    if task.progress.is_some() {
        properties["progressJoined"] = true.into();
    }
    properties.as_object().cloned().unwrap_or_default()
}

/// Sends what `task` came to where its source reads it: the bot's own work, to its side of the conversation it was
/// handed out in, a group too, else of the one with the thread (`chat::rounds`); a routine run, as the routine's message there, and once that was posted, as the bot's own
/// work (a message reopened it, `sources::run_over`); a thread the user started, nowhere (they read it there). A
/// report that can't be handed on stays on its task for the next host start.
fn deliver(hub: &Hub, bot: &str, task: &Task) {
    let reports = task.last_reports();
    if !task.source.is_bot() && !sources::run_over(task) {
        if sources::deliver(hub, bot, task) {
            // Nothing of the bot's takes a turn for it: it has arrived.
            reported(hub, bot, &reports);
        }
        return;
    }
    for report in &reports {
        hand_on(hub, bot, task, &as_now(task, report));
    }
}

/// `report` of `task` goes to the one place it is for ([`deliver`]).
fn hand_on(hub: &Hub, bot: &str, task: &Task, report: &Report) {
    let chat = report.from.chat.clone();
    let page = match chat.group() {
        Some(page) => Some(page.id.clone()),
        None => with_thread(hub, bot, task),
    };
    if let Some(page) = &page {
        if chat.is_own()
            && let Err(error) = outcome::reported(hub, page, task, report)
        {
            tracing::warn!(error = format!("{error:#}"), "couldn't record the thread report");
            return;
        }
        if rounds::report(hub, bot, page, report) {
            return;
        }
    }
    conclusion::report_home(hub, bot, page.as_deref(), report);
}

/// The page `bot`'s fork looks at `task` on while it works: the one it was handed out from, else that of the two.
fn page_of(hub: &Hub, bot: &str, task: &Task) -> Option<String> {
    let page = task.chat.group().filter(|room| conversation::get(&hub.store, &room.id).is_some());
    page.map_or_else(|| with_thread(hub, bot, task), |page| Some(page.id.clone()))
}

/// The conversation of `bot` with the thread that worked on its `task`.
fn with_thread(hub: &Hub, bot: &str, task: &Task) -> Option<String> {
    let opened = conversation::handed(hub, bot, task.thread.as_deref()?, &task.id);
    let opened = opened.inspect_err(|error| {
        tracing::warn!(task = task.id, error = format!("{error:#}"), "couldn't open a thread's conversation");
    });
    opened.ok().map(|page| page.id)
}

/// `thread`'s task ended (at `ended_at`) or was set aside: what it waited on goes unanswered (its question to its bot,
/// another bot's answer, its open choice card), and what others asked it too: its side sessions stop.
fn task_over(hub: &Hub, thread: &str, ended_at: Option<i64>) {
    rounds::task_over(hub, thread);
    // Its actor may be gone already: then nothing of it waits.
    let _ = hub.send_cmd(thread, Cmd::TaskOver);
    told_over(hub, thread, ended_at);
}

/// What others asked `thread` (`asks`) for its task that ended goes unanswered, and so does what it asked itself that
/// nobody took up; its side sessions on it stop. A task
/// that followed it there may work already (its worktree was looked over first): what that one was asked since
/// `ended_at` stays. Both are picked here, so nothing that comes later is.
fn told_over(hub: &Hub, thread: &str, ended_at: Option<i64>) {
    let (Ok(runtime), Some(hub)) = (tokio::runtime::Handle::try_current(), hub.me()) else { return };
    let followed = ended_at.filter(|_| {
        hub.store.bot(thread).ok().flatten().is_some_and(|row| thread_works(&hub.store, row.config.owner(), thread))
    });
    let until = followed.unwrap_or_else(now_ms);
    let unanswered = rounds::asked_of(&hub, thread, until);
    let sides = sides_until(&hub, thread, until, followed.is_some());
    let thread = thread.to_owned();
    // Off the box's lock, which this may be called under and which telling whoever asked takes.
    runtime.spawn_blocking(move || {
        rounds::asked_for_nothing(&hub, &thread, until);
        for question in &unanswered {
            rounds::end(&hub, &question.id, &End::cut(question, Reason::Over));
        }
        for side in sides {
            let _ = hub.stop_bot(&side);
        }
    });
}

/// `thread`'s side sessions whose turn began by `until` (ms). `followed`: another task works on it since, so one with no
/// turn yet may be about to begin that one's and isn't among them.
fn sides_until(hub: &Hub, thread: &str, until: i64, followed: bool) -> Vec<String> {
    let sides = conversation::of(&hub.store, thread).into_iter();
    sides
        // A finished-work query is independent of the lifetime of a later task.
        .filter(|id| !conversation::get(&hub.store, id).is_some_and(|talk| conversation::own_work(hub, &talk)))
        .map(|talk| chats::id(&talk, thread))
        .filter(|side| hub.has_actor(side))
        .filter(|side| hub.runtime(side).started_at.map_or(!followed, |at| at <= until))
        .collect()
}

/// `task` of `bot` ended: says so (`work_finished`), and its result goes where its source reads it.
fn ended(hub: &Hub, bot: &str, task: &Task) {
    ended_with(hub, bot, task, true);
}

fn ended_with(hub: &Hub, bot: &str, task: &Task, close_thread: bool) {
    if close_thread && let Some(thread) = &task.thread {
        task_over(hub, thread, task.ended_at);
    }
    let thread = task.thread.as_deref().and_then(|thread| hub.store.bot(thread).ok().flatten());
    let agent = thread.as_ref().map(|thread| thread.config.backend.as_str());
    analytics::capture(hub, Event::WorkFinished, finished_properties(task, agent));
    if let Some(failed) = &task.resume_failed {
        let properties = json!({"reason": failed.reason, "stayedDone": true});
        analytics::capture(hub, Event::WorkResumeFailed, properties.as_object().cloned().unwrap_or_default());
    }
    if task.reply_to == tasks::ReplyTo::Thread {
        return;
    }
    deliver(hub, bot, task);
    if task.report.is_some() || !task.source.is_bot() {
        return;
    }
    // Stopped, with nothing for its bot to tell: whoever is in the chat it was started from still sees it end, and what
    // it was for ends too.
    if let Some(from) = task.chat.group() {
        group::work::ended(hub, bot, from, &task.id, &task.title, group::work::Line::Stopped, None);
    }
    called_off(hub, task, &format!("its thread \"{}\" was stopped", task.title));
}

/// `task` ended without a report (`why`): the questions it was for don't wait for it any more.
fn called_off(hub: &Hub, task: &Task, why: &str) {
    for question in task.asked_from.iter().filter_map(|place| place.question.as_ref()) {
        rounds::work_over(hub, question, Some(why));
    }
}

/// A deleted bot's box goes with it, and the apps its threads still owed an answer (`Task::asked`) hear so.
pub fn forget(hub: &Hub, bot: &str) {
    let tasks = tasks::forget(hub, bot);
    outcome::deleted(hub, &tasks);
    worktree::leave(None, &tasks);
    plain::forget_folders(&tasks);
    plan::forget(&tasks);
    archive::forget(hub, bot);
    hub.work.rings.forget(bot);
}

/// `bot`'s tasks that ended over [`KEEP_MS`] ago leave its box for the archive, once their last report was read.
fn age(hub: &Hub, bot: &str) {
    let now = now_ms();
    let aged = tasks::change(hub, bot, |tasks| {
        // An open plan stays until the user starts work from it or ends it.
        let told = |i: &Task| !plan::is_open(i) && i.unread().next().is_none();
        let old = |i: &Task| told(i) && i.ended_at.is_some_and(|at| now - at > KEEP_MS);
        if !tasks.iter().any(old) {
            return Ok(());
        }
        let (old, kept): (Vec<Task>, Vec<Task>) = std::mem::take(tasks).into_iter().partition(old);
        // On an error `change` saves nothing: the box stays as it was.
        archive::put(hub, bot, &old, &kept)?;
        *tasks = kept;
        Ok(())
    });
    if let Err(error) = aged {
        host_error!(hub, "couldn't archive a bot's old threads", error: &error, bot);
    }
}

/// These reports on `bot`'s work arrived: the bot's turn for them is over (they reached the user, from the bot or as the
/// chat's own notice), or they went where a routine's go. One that came from the same task since is still to be read.
pub fn reported(hub: &Hub, bot: &str, delivered: &[Report]) {
    let cleared = tasks::change(hub, bot, |tasks| {
        for task in tasks {
            task.report = task.report.take().filter(|report| !delivered.contains(report));
            task.earlier.retain(|report| !delivered.contains(report));
        }
        Ok(())
    });
    if let Err(error) = cleared {
        tracing::warn!(bot, error = format!("{error:#}"), "couldn't save that reports were delivered");
    }
}

/// At host start: old tasks go, and the others pick up where the last process left them.
pub fn restore(hub: &Arc<Hub>) {
    watch::start(hub);
    archive::move_old_past(hub);
    let lives = |bot: &str| hub.store.bot(bot).ok().flatten().is_some_and(|r| !r.deleted);
    let threads = hub.store.thread_bots().unwrap_or_default();
    for thread in threads.iter().filter(|thread| !thread.config.thread_of.as_deref().is_some_and(lives)) {
        if let Err(error) = hub.delete_bot(&thread.config.id) {
            tracing::warn!(thread = %thread.config.id, error = format!("{error:#}"), "couldn't remove a thread");
        }
    }
    align_threads(hub);
    // Every bot with a box, or with a thread bot left to clear away (a group chat isn't the box's).
    let mut bots = tasks::bots(&hub.store);
    bots.extend(
        threads.into_iter().filter(|thread| thread.config.in_box()).filter_map(|thread| thread.config.thread_of),
    );
    bots.sort();
    bots.dedup();
    let asked = rounds::waited_for(hub);
    for bot in &bots {
        if !lives(bot) {
            forget(hub, bot);
        } else if let Err(error) = pick_up(hub, bot, &asked) {
            host_error!(hub, "couldn't pick up a bot's work", error: &error, bot);
        }
    }
    sources::settle_runs(hub);
    worktree::tidy(hub);
    archive::prune(hub);
    archive::look_daily(hub);
}

/// `bot`'s box at host start: its threads resume the turns the last process cut off, a task whose thread can't ends,
/// and the reports that never arrived are sent again. `asked`: the tasks whose thread waits for another bot's answer.
fn pick_up(hub: &Arc<Hub>, bot: &str, asked: &HashSet<String>) -> Result<()> {
    age(hub, bot);
    let (resumed, idle, failed, undelivered, recheck) = tasks::change(hub, bot, |tasks| {
        let recheck = worktree::recheck(tasks);
        // The last process was to give a thread the words that take its work up again, and hadn't: it waits as before.
        let waits = |i: &&mut Task| i.status == Status::Working && (i.paused || i.later.iter().any(|l| l.waits));
        for task in tasks.iter_mut().filter(waits) {
            task.status = Status::Waiting;
        }
        // A thread's actor resumes the turn the last process cut off, or takes over the agent it left running (in
        // the background, which the task waits on), or waits on for another bot's answer (`rounds::restore`) or for a
        // limit or the network (`fallback::resend`, armed again after this); when it won't, nothing of the thread runs.
        let working = tasks.iter().filter(|i| i.status == Status::Working && i.thread.is_some());
        let (resumed, cut_off): (Vec<&Task>, Vec<&Task>) = working.partition(|i| {
            let thread = i.thread.as_deref().unwrap_or_default();
            asked.contains(&i.id)
                || crate::agent::bot::resumable(&hub.store, thread)
                || crate::agent::shim::left_running(&hub.store, thread)
                || crate::agent::fallback::resend::waits(&hub.store, thread)
        });
        let threads = |of: Vec<&Task>| of.into_iter().filter_map(|i| i.thread.clone()).collect::<Vec<_>>();
        let (resumed, cut_off) = (threads(resumed), threads(cut_off));
        // Every thread no actor starts for here: cut off, or its task ended (a plan thread left open); read
        // before a cut-off task that starts again is set aside, which takes its thread off it.
        let mut idle: Vec<String> =
            tasks.iter().filter_map(|i| i.thread.clone()).filter(|thread| !resumed.contains(thread)).collect();
        idle.sort();
        idle.dedup();
        // The reports that never arrived, each with its task, before this start's own are added.
        let with =
            |task: &Task, report: &Report| Task { report: Some(report.clone()), earlier: Vec::new(), ..task.clone() };
        let undelivered: Vec<Task> = tasks.iter().flat_map(|i| i.unread().map(move |report| with(i, report))).collect();
        let failed: Vec<Over> = cut_off
            .iter()
            .filter_map(|thread| end_claimed(tasks, thread, Outcome::Failed(Failure::Restart, CUT_OFF.into())))
            .collect();
        Ok((resumed, idle, failed, undelivered, recheck))
    })?;
    // No actor of theirs starts here to take a press on the card they left open (`Actor::reopen_card`).
    for thread in &idle {
        crate::chat::decision::expire_idle(hub, bot, thread);
    }
    for (task, kept) in recheck {
        let owner = bot.to_owned();
        worktree::settle_then(hub, bot, &task, kept, None, move |hub| dispatch(hub, &owner));
    }
    for thread in resumed {
        if let Ok(Some(row)) = hub.store.bot(&thread) {
            sources::resumed(hub, &row.config);
            hub.spawn_bot(row.config.clone());
            ask_again(hub, bot, &row.config);
        }
    }
    for task in &undelivered {
        deliver(hub, bot, task);
    }
    for over in failed {
        close(hub, bot, over, |_| {});
    }
    dispatch(hub, bot);
    Ok(())
}

/// Thread `cfg` of `bot` was asked for its report before the host restarted, and no turn of it resumes: the request
/// may have gone with the last process (a message queued then fails), so it is asked again, its deadline from now.
fn ask_again(hub: &Arc<Hub>, bot: &str, cfg: &BotConfig) {
    let asked = tasks::change(hub, bot, |tasks| {
        let task = tasks::of_thread_mut(tasks, &cfg.id);
        let Some(task) = task.filter(|task| task.settling.is_some()) else { return Ok(false) };
        if crate::agent::bot::resumable(&hub.store, &cfg.id)
            || thread::unheard(&hub.store, &cfg.id)
            || crate::agent::fallback::resend::waits(&hub.store, &cfg.id)
        {
            return Ok(false);
        }
        let why = task.settling.map_or(SettleWhy::Invalid, |s| s.why);
        task.settling = Some(Settling::now(why));
        Ok(ask_for_report(hub, cfg, why))
    });
    if let Err(error) = asked {
        host_error!(hub, "couldn't ask a thread for its report again", error: &error, thread = %cfg.id);
    }
}

/// `threadEntries`: a thread's transcript, newest `limit`, for its details. `bot` must be the thread's own.
pub fn entries(hub: &Hub, bot: &str, id: &str, limit: i64) -> Result<Value> {
    // A thread that ended over a week ago is parked, its task in the archive.
    let cfg = archive::thread(&hub.store, bot, id).ok_or_else(|| anyhow!("unknown thread"))?;
    // What it works on, else what it worked on last.
    let mut worked: Vec<Task> =
        tasks::load(&hub.store, bot).into_iter().filter(|i| i.thread.as_deref() == Some(id)).collect();
    if worked.is_empty() {
        worked.extend(archive::last_of(&hub.store, bot, id));
    }
    worked.sort_by_key(|i| (i.status.ended(), i.started_at));
    let task = worked.iter().find(|i| !i.status.ended()).or(worked.last()).ok_or_else(|| anyhow!("unknown thread"))?;
    Ok(json!({
        "thread": {"id": cfg.id, "title": task.title, "status": task.status, "startedAt": task.started_at,
                 "endedAt": task.ended_at},
        "entries": hub.store.history(id, i64::MAX, limit)?,
    }))
}
