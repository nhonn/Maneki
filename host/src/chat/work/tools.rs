//! The `chat` server's work tools, and what a thread itself may not call. What works on the event box keeps "task"
//! (`add_task`, `update_task`, `steer_task`, `work_status`, `recall_task`): one adds work, one says more about work that
//! exists, one says when it runs. Talking with a thread is `send_message`, which its fork answers.

use super::later::{self, By};
use super::steer::{self, Steer};
use super::tasks::{self, AskedFrom, FolderKind, Kind, Party, Shown, Status, Task, TaskChat};
use super::update::{self, Update};
use super::worktree::PlaceChoice;
use super::{MAX_BRIEF, MAX_TITLE, dispatch, recall, sources};
use super::{rename, thread};
use crate::LockExt;
use crate::analytics::{self, Event};
use crate::chat::group::chats;
use crate::chat::team::conversation;
use crate::hub::Hub;
use crate::mcp::ChatOf;
use crate::store::{BotConfig, now_ms};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

/// The tool that puts a task in the bot's box.
pub const ADD: &str = "add_task";

/// The bot's tool that gives a task new words.
pub const UPDATE: &str = "update_task";

/// The `chat` server's tools that are the box's and its threads'.
pub const TOOLS: [&str; 5] = [ADD, UPDATE, "steer_task", "work_status", "recall_task"];

/// A thread can't do what only makes sense from the chat. `what`: the tool, as the refusal names it.
fn refuse_in_thread(hub: &Hub, bot: &str, what: &str) -> Result<()> {
    if hub.store.bot(bot)?.is_some_and(|row| row.config.is_thread()) {
        let properties = json!({"tool": what});
        analytics::capture(hub, Event::ThreadToolRefused, properties.as_object().cloned().unwrap_or_default());
        bail!(
            "{what} isn't available in a thread: say in your report what you need, and you will handle it in the chat"
        );
    }
    Ok(())
}

/// The bot a call to the servers that are the bot's own (`routines`, `team`) acts as. The bot's chat in a group is
/// the bot there, as its own chat is. A thread on a routine run is its bot
/// there, as that turn was when it ran in the chat (a run saves its progress and sets follow-ups); any other thread is
/// for asking other bots alone (`asks`).
pub fn acting_as(hub: &Hub, bot: &str, what: &str) -> Result<String> {
    let Some(cfg) = hub.store.bot(bot)?.map(|row| row.config).filter(BotConfig::is_thread) else {
        return Ok(bot.to_owned());
    };
    if cfg.is_group_chat() {
        return Ok(cfg.owner().to_owned());
    }
    let team = TEAM.contains(&what) && super::asks::may_ask(&cfg);
    if !team && sources::source_of(&hub.store, &cfg).own() {
        refuse_in_thread(hub, bot, what)?;
    }
    Ok(cfg.owner().to_owned())
}

/// The tool that asks another bot.
pub const SEND: &str = "send_message";
/// What finds and asks other bots.
const TEAM: [&str; 2] = ["list_bots", SEND];

/// The bot whose box, profile and skills a `chat` server's call works on: the bot itself, or the bot whose group chat
/// calls.
pub fn chat_owner(hub: &Hub, bot: &str) -> String {
    if crate::store::is_group_chat_id(bot) { super::owner(&hub.store, bot) } else { bot.to_owned() }
}

/// The `chat` server's tools a thread neither lists (`mcp::chat_tools`) nor may call: `react` (it answers no chat message, but see [`thread_may`]), and what changes the bot, its skills
/// or its box. What asks the user or shares with them goes to the thread's actor, which posts it in the bot's chat.
fn chat_only(name: &str) -> bool {
    use crate::chat::{fallbacks, profile, reactions, skills};
    [reactions::TOOL, skills::TOOL].contains(&name)
        || TOOLS.contains(&name)
        || profile::TOOLS.contains(&name)
        || fallbacks::TOOLS.contains(&name)
}

/// Whether `chat`'s `chat` server answers tool `name` (every chat but a plan thread lists them all, `mcp::chat_tools`):
/// a bot's every tool, a thread's none of the [`chat_only`] ones.
pub fn thread_may(chat: ChatOf, name: &str) -> bool {
    use super::plan::tools::{IN_PLAN, IN_PLAN_SIDE, OPEN, PLAN_ONLY};
    match chat {
        // A plan thread: its plan tools and what reads, and anything added later is refused until listed.
        ChatOf::Plan => IN_PLAN.contains(&name),
        ChatOf::PlanSide => IN_PLAN_SIDE.contains(&name),
        _ if PLAN_ONLY.contains(&name) => false,
        // The bot's chat with the user (only the lead bot's call to open a plan goes through).
        ChatOf::Bot => true,
        _ if name == OPEN => false,
        // The bot's chat in a group: its own chat's tools, but for opening a plan.
        ChatOf::Group => true,
        // A thread names its own task.
        ChatOf::Thread => !chat_only(name) || name == "set_name",
        ChatOf::ThreadSide => !chat_only(name),
    }
}

/// Refuses a thread a call to a tool its `chat` server doesn't list ([`thread_may`]).
pub fn refuse_chat_only(hub: &Hub, bot: &str, name: &str) -> Result<()> {
    let chat = hub.store.bot(bot)?.map_or_else(|| ChatOf::of(bot), |row| ChatOf::of_config(&row.config));
    if thread_may(chat, name) {
        return Ok(());
    }
    if chat == ChatOf::Plan {
        let properties = json!({"tool": name});
        analytics::capture(hub, Event::ThreadToolRefused, properties.as_object().cloned().unwrap_or_default());
        bail!("{name} isn't available in a plan thread: it reads and plans; write what should be done into the plan");
    }
    if super::plan::tools::PLAN_ONLY.contains(&name) {
        bail!("{name} works only in a plan thread");
    }
    // Every chat lists the same tools (`mcp::chat_tools`), so the call is where it hears what isn't its.
    if matches!(chat, ChatOf::Group | ChatOf::ThreadSide | ChatOf::PlanSide) {
        let properties = json!({"tool": name});
        analytics::capture(hub, Event::ThreadToolRefused, properties.as_object().cloned().unwrap_or_default());
        bail!("{name} isn't available in this conversation: answer here, and leave it to your own chat or thread");
    }
    refuse_in_thread(hub, bot, name)
}

pub fn tools() -> Vec<Value> {
    vec![
        json!({
            "name": ADD,
            "description": "Put long work in your event box as a task: one of your threads does it away from this chat, in a session of its own that begins as a copy of this chat (one that can't be a copy is told its latest messages instead), and you stay free to answer the user. It starts when this turn ends and a thread is free; until then it waits its turn. Its report comes back to you later as a message by itself, so no follow-up is needed to wait for it. One task per piece of work.",
            "inputSchema": {"type": "object", "properties": {
                "title": {"type": "string", "description": "A few words the user sees while it works, e.g. \"Fix the login redirect\"."},
                "brief": {"type": "string", "description": "Everything needed to do the work, standing alone (a thread on another agent sees nothing of this chat): the goal, what you already know, the user's words that matter, what done looks like (with the steps the user's own instructions require for it where they set any, like a workflow to run after a change)."},
                "after": {"type": "string", "description": "The id of a task that is working or waiting: this one is done after it, in the same thread, knowing what that one did. For more of the same work."},
                "folder": {"type": "string", "description": "The full path of the folder the thread works in: one of your projects, or another folder the user named. On another of the user's computers that lets you work there, write it computer:/path (vps:/srv/app): the thread works there with the remote tools. Leave out for your default project (your own folder when you have none). With after, it works where that task does."},
                "place": {"type": "string", "enum": ["here", "worktree"], "description": "Where in a git repository it works. here: in the folder itself, e.g. to build on what the task before it left there. worktree: in a git worktree of its own from the last commit, away from the user's checkout, e.g. when it edits code the user may be touching. Leave out for your worktree mode's choice. Your own folder never gets a worktree."},
            }, "required": ["title", "brief"]},
            "annotations": {"readOnlyHint": false, "idempotentHint": false},
        }),
        json!({
            "name": UPDATE,
            "description": "Give a task in your event box new words: what changes, or what it should also know. One that waits has them as part of its brief. One that is working reads them at its next step and goes on in the same session. One that ended, or that you stopped, is taken up again by its thread once there is room, and reports to you again; one the user stopped, only they start again. The thread reads this in the middle of its work, so say all of it in one call, once you know how far it is: what changes, what stays as it was, and what to finish first. To ask a thread something, or to talk a change of more than a sentence through first, use send_message to thread:<taskId> instead: its copy answers while it works on.",
            "inputSchema": {"type": "object", "properties": {
                "task": {"type": "string", "description": "The task's id."},
                "text": {"type": "string", "description": "The new words, standing alone: the thread sees nothing said in this chat since it began."},
                "title": {"type": "string", "description": "A new title, only when the old one no longer fits the work. A name the user gave stays."},
            }, "required": ["task", "text"]},
            "annotations": {"readOnlyHint": false, "idempotentHint": false},
        }),
        json!({
            "name": "steer_task",
            "description": "Change when a task in your event box runs. first: a waiting task moves to the front. start: a waiting task starts now (once this turn ends); one that follows another (after) stops following it and starts in a thread of its own; with every thread busy a working task gives way (insteadOf, else the one started last), its thread closes and it starts again later. A task that still waits comes back with a note saying why. stop: the task stops; what it already changed stays. What a task is to do changes with update_task. A plan thread (kind plan in work_status) can only be stopped.",
            "inputSchema": {"type": "object", "properties": {
                "task": {"type": "string", "description": "The task's id."},
                "how": {"type": "string", "enum": ["first", "start", "stop"]},
                "insteadOf": {"type": "string", "description": "For start: the id of the working task that gives way."},
            }, "required": ["task", "how"]},
            "annotations": {"readOnlyHint": false, "idempotentHint": false},
        }),
        json!({
            "name": "work_status",
            "description": "From your chat: your event box, every task that is working or waiting, and those ended in the last day, with its status, what it does now, how long, and its result. Plan threads opened from this chat are listed too, with kind plan, the latest saved plan's planVersion and the tasks started from it (workStarted). From a thread: the other threads of your bot that are working now, one a line: id · title · branch. Send only to these with send_message to thread:<taskId>. talks lists your open talks with others: with whom, the topic, the state, and the where that search_history reads that conversation by.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "recall_task",
            "description": "Look back at your tasks, ended ones too, up to 30 days. With task: its brief, what was said about it since, by whom and when, its whole result, the tasks it follows and that follow it, while it works its thread's phase as work_status shows it, and a page of its thread's steps (a thread is kept a week; for the page before, pass before: the earlierSteps it gave). With query: the tasks whose title, brief or result has those words. With neither: the latest ones.",
            "inputSchema": {"type": "object", "properties": {
                "task": {"type": "string", "description": "A task's id."},
                "query": {"type": "string", "description": "Words to find in a task's title, brief or result."},
                "before": {"type": "integer", "description": "With task: the earlierSteps of the page you have, for the one before it."},
            }},
            "annotations": {"readOnlyHint": true},
        }),
    ]
}

/// A work tool's call from `chat` (a bot's own chat, or its chat in a group), on a blocking thread. None waits for a
/// thread: what a thread answers comes back later as a turn of its own. Both chats work on the bot's one box.
pub async fn call(hub: &Arc<Hub>, chat: &str, name: &str, args: &Value) -> Result<Value> {
    let (hub, chat, name, args) = (hub.clone(), chat.to_owned(), name.to_owned(), args.clone());
    tokio::task::spawn_blocking(move || call_now(&hub, &chat, &name, &args)).await?
}

fn call_now(hub: &Arc<Hub>, chat: &str, name: &str, args: &Value) -> Result<Value> {
    let bot = &chat_owner(hub, chat);
    match name {
        ADD => add(hub, chat, args),
        "steer_task" => {
            // A turn that winds down after a Stop changes no work any more (the others say so in their own count).
            crate::chat::rounds::check_open(hub, chat)?;
            let steered = steer_task(hub, bot, users_words(hub, chat), args)?;
            crate::chat::rounds::acted(hub, chat);
            Ok(steered)
        }
        UPDATE => update_task(hub, chat, args),
        "work_status" => status(hub, bot),
        "recall_task" => recall::call(hub, bot, args),
        _ => bail!("unknown work tool: {name}"),
    }
}

/// How `add_task` ended: `work_added`'s `outcome`.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
enum Admission {
    Added,
    /// Not in the bot's own chat.
    Elsewhere,
    Invalid,
    /// Too many tasks wait already.
    Full,
    /// A chain without the user paused near the usage limit.
    Usage,
    /// The chain went as far as the bot's brake on rounds.
    Rounds,
    Failed,
}

fn add(hub: &Arc<Hub>, chat: &str, args: &Value) -> Result<Value> {
    let added = admit(hub, chat, args);
    let outcome = added.as_ref().map_or_else(|(reason, _)| *reason, |_| Admission::Added);
    let folder = added.as_ref().ok().map(|i| i.folder);
    let place = added.as_ref().ok().and_then(|i| i.place);
    let source = if crate::store::is_group_chat_id(chat) { "group" } else { "bot" };
    let properties = json!({"outcome": outcome, "after": args["after"].is_string(), "source": source, "folder": folder,
        "place": place});
    analytics::capture(hub, Event::WorkAdded, properties.as_object().cloned().unwrap_or_default());
    let Admitted { id, owner, group, title, place_note, .. } = added.map_err(|(_, error)| error)?;
    // The group's Started line comes first: a dispatch that fails at once ends the task, and the room hears that too.
    // A group's task starts at once: no turn of the bot's own chat ends to start it (`work::turn_over`).
    if let Some(group) = &group {
        crate::chat::group::work::started(hub, &owner, group, &id, &title);
        dispatch(hub, &owner);
    }
    let note = match group {
        Some(_) => {
            "It starts as soon as one of your threads is free. The room sees that you started it; its report comes back to you here, in this group chat, as a message by itself: no follow-up needed."
        }
        None => {
            "It starts when this turn ends and a thread is free. Its report comes back to you later as a message by itself: no follow-up needed."
        }
    };
    let mut answer = json!({"taskId": id, "status": Status::Waiting, "note": note});
    if let Some(note) = place_note {
        answer["placeNote"] = note.into();
    }
    Ok(answer)
}

/// A task `add_task` put in the box.
#[derive(Debug)]
struct Admitted {
    id: String,
    /// The bot whose box it is in: the caller, or the bot whose group chat called.
    owner: String,
    /// The group chat it was started from.
    group: Option<tasks::FromGroup>,
    /// What it was stored with.
    title: String,
    /// What its folder is to the bot.
    folder: FolderKind,
    /// Where it asked to work, as it will.
    place: Option<PlaceChoice>,
    /// Why the place it asked for doesn't apply, for the bot.
    place_note: Option<&'static str>,
}

/// The place `add_task` asks for in `folder` (`kind` to the bot), as it will apply: with why one doesn't. A worktree
/// is never made of the bot's own folder, nor outside a git repository; a task that follows another works where it
/// does.
fn placed(
    asked: Option<PlaceChoice>,
    kind: FolderKind,
    folder: &str,
    after: bool,
) -> (Option<PlaceChoice>, Option<&'static str>) {
    match asked {
        Some(PlaceChoice::Worktree) if kind == FolderKind::Home => {
            (None, Some("place worktree was left out: your own folder never gets a worktree, so it works there"))
        }
        Some(PlaceChoice::Worktree) if !super::worktree::in_repo(folder) => {
            (None, Some("place worktree was left out: the folder isn't in a git repository, so it works there"))
        }
        Some(_) if after => (asked, Some("with after, it works where that task does once that task is done")),
        _ => (asked, None),
    }
}

type Refusal = (Admission, anyhow::Error);

/// A title and a brief `add_task` takes: both there, neither too long.
fn checked<'a>(title: Option<&'a str>, brief: Option<&'a str>) -> Result<(&'a str, &'a str), Refusal> {
    let (Some(title), Some(brief)) = (title, brief) else {
        return Err((Admission::Invalid, anyhow!("title and brief are required")));
    };
    if title.chars().count() > MAX_TITLE || brief.len() > MAX_BRIEF {
        let why = anyhow!("title is at most {MAX_TITLE} characters and brief at most {MAX_BRIEF} bytes");
        return Err((Admission::Invalid, why));
    }
    Ok((title, brief))
}

/// Puts `task` last in `tasks`, unless as many wait already as `cap` (the bot's `limits.waitingTasks`, when on) or it
/// follows nothing that is working or waiting.
fn place_task(tasks: &mut Vec<Task>, mut task: Task, cap: Option<usize>) -> Result<String, Refusal> {
    if let Some(cap) = cap.filter(|cap| tasks.iter().filter(|i| i.status == Status::Waiting).count() >= *cap) {
        let why = anyhow!(
            "{cap} tasks already wait, the limit the user set in the bot's settings: let some finish, or drop one, before adding more"
        );
        return Err((Admission::Full, why));
    }
    if let Some(after) = &task.after
        && !tasks.iter().any(|i| i.id == *after && !i.status.ended())
    {
        return Err((Admission::Invalid, anyhow!("after names no task that is working or waiting: see work_status")));
    }
    task.order = tasks::last(tasks);
    let id = task.id.clone();
    tasks.push(task);
    Ok(id)
}

/// Where a task `add_task` adds goes: the box it lands in, the bot whose setup it runs on, the chat it reports to, the
/// user's words it carries, and its hops.
struct Target {
    owner: BotConfig,
    chat: TaskChat,
    words: Option<String>,
    hops: u8,
}

/// Why a chain's next task can't be added.
fn brake(brake: super::Brake) -> (Admission, anyhow::Error) {
    match brake {
        super::Brake::Usage(why) => (Admission::Usage, anyhow!(why)),
        super::Brake::Rounds(why) => (Admission::Rounds, anyhow!(why)),
    }
}

/// Where a call of `chat`'s puts its task, or why it can't: only from a chat of the bot's with the user, its own or
/// one of its group chats while it answers there (the task reports back to that chat).
fn target(hub: &Hub, chat: &str) -> Result<Target, Refusal> {
    let failed = |error: anyhow::Error| (Admission::Failed, error);
    let row = hub.store.bot(chat).map_err(failed)?.filter(|r| !r.deleted);
    let cfg = row.ok_or_else(|| failed(anyhow!("unknown bot")))?.config;
    if cfg.is_group_chat() {
        let group = chats::answering(hub, chat);
        let owner = hub.store.bot(cfg.owner()).map_err(failed)?.filter(|r| !r.deleted).map(|r| r.config);
        let (Some(group), Some(owner)) = (group, owner) else {
            let why = anyhow!("add_task works only while you answer in this group chat");
            return Err((Admission::Elsewhere, why));
        };
        crate::chat::rounds::check_open(hub, chat).map_err(|stopped| (Admission::Elsewhere, stopped))?;
        // A pause near the usage limit tells the user in the group, where the chain runs.
        let hops = super::next_hop(hub, &owner, &group.id, chat).map_err(brake)?;
        let words = users_words(hub, chat);
        return Ok(Target { owner, chat: TaskChat::Group(group), words, hops });
    }
    // A routine run (a thread's): its reply goes elsewhere, and so would the report's.
    let own_chat = hub.runtime(chat).lane.is_some_and(|lane| lane.chat == chat);
    if !own_chat {
        let why = anyhow!("add_task works only in your own chat with the user: its report comes back there");
        return Err((Admission::Elsewhere, why));
    }
    let hops = super::next_hop(hub, &cfg, chat, chat).map_err(brake)?;
    Ok(Target { words: users_words(hub, chat), owner: cfg, chat: TaskChat::Own, hops })
}

/// Puts a task in the box of the bot `chat` is a chat of, or says why not: the refusal's `work_added` outcome and its
/// words for the bot.
fn admit(hub: &Hub, chat: &str, args: &Value) -> Result<Admitted, Refusal> {
    let text = |key: &str| args[key].as_str().map(str::trim).filter(|t| !t.is_empty());
    let Target { owner: cfg, chat: from, words, hops } = target(hub, chat)?;
    let (title, brief) = checked(text("title"), text("brief"))?;
    let mut asked = match &args["place"] {
        Value::Null => None,
        place => Some(
            PlaceChoice::deserialize(place).map_err(|_| (Admission::Invalid, anyhow!("place is here or worktree")))?,
        ),
    };
    let remote = text("folder").and_then(crate::remote_work::folder::parse);
    let remote = remote.map(|remote| on_another_computer(hub, &cfg.id, remote, &mut asked)).transpose()?;
    let folder = text("folder").filter(|_| remote.is_none()).map(checked_folder).transpose()?;
    let title = title.to_owned();
    let mut task = Task::waiting(&title, brief, words, text("after"), hops);
    task.setup.cwd = folder;
    task.setup.remote = remote;
    let group = from.group().cloned();
    task.asked_from = vec![AskedFrom { chat: from.clone(), question: hub.rounds.question_of(chat) }];
    task.chat = from;
    let folder = task.existing_folder(&cfg).map_err(|error| (Admission::Invalid, error))?;
    let kind = FolderKind::of(&cfg, &folder);
    let (place, place_note) = placed(asked, kind, &folder, task.after.is_some());
    task.setup.place = place;
    let cap = cfg.limits.count(crate::store::LimitKey::WaitingTasks);
    let owner = cfg.id;
    let id = tasks::change(hub, &owner, |tasks| {
        // What the thread it follows asked can't wait for what waits for that thread.
        let (after, place) = (task.after.clone(), task.asked_from.first_mut());
        if let (Some(after), Some(place)) = (after, place)
            && update::keeps_waiting(hub, tasks, &after, place.question.as_deref())
        {
            place.question = None;
        }
        Ok(place_task(tasks, task, cap))
    })
    .map_err(|error| (Admission::Failed, error))??;
    // Stopping the chat's turn that added it drops it; a group's task starts at once (its room turn takes no seat).
    if group.is_none() {
        hub.work.added.locked().entry(owner.clone()).or_default().push(id.clone());
    }
    Ok(Admitted { id, owner, group, title, folder: kind, place, place_note })
}

/// A folder `add_task` names on another computer (`vps:/srv/app`): one that computer lets the bot use. A worktree
/// asked for is made there; its thread works in the bot's folder here.
fn on_another_computer(
    hub: &Hub,
    bot: &str,
    mut remote: crate::remote_work::folder::RemoteFolder,
    asked: &mut Option<PlaceChoice>,
) -> Result<crate::remote_work::folder::RemoteFolder, Refusal> {
    crate::remote_work::folder::check(hub, bot, &mut remote).map_err(|why| (Admission::Invalid, why))?;
    remote.worktree = *asked == Some(PlaceChoice::Worktree);
    *asked = Some(PlaceChoice::Here);
    Ok(remote)
}

/// A folder `add_task` names: the full path of one that exists (any folder: the bot proposes its projects).
fn checked_folder(folder: &str) -> Result<String, Refusal> {
    if !crate::agent::workspace::is_existing_folder(folder) {
        return Err((Admission::Invalid, anyhow!("folder must be the full path of a folder that exists: {folder}")));
    }
    Ok(folder.to_owned())
}

/// The user's own typed message the bot's running turn answers.
fn users_words(hub: &Hub, bot: &str) -> Option<String> {
    let entry = hub.store.entry(&hub.runtime(bot).message?)?;
    let words = crate::chat::calls::words_of(&entry.data);
    Some(words.trim()).filter(|t| !t.is_empty()).map(str::to_owned)
}

/// Refuses a task the user started as a thread: it is theirs, not the bot's to steer or write to (a plan thread aside,
/// `Task::seen_by_bot`). Answers the task's kind, while it is in `bot`'s box.
pub(super) fn the_bots(hub: &Hub, bot: &str, id: &str) -> Result<Option<Kind>> {
    let task = tasks::load(&hub.store, bot).into_iter().find(|i| i.id == id);
    task.as_ref().map(thread::bots_own).transpose()?;
    Ok(task.map(|i| i.kind))
}

/// `steer_task` from a chat of `bot`'s, while it answers the user's `words` there.
fn steer_task(hub: &Arc<Hub>, bot: &str, words: Option<String>, args: &Value) -> Result<Value> {
    let text = |key: &str| args[key].as_str().map(str::trim).filter(|t| !t.is_empty());
    let id = text("task").ok_or_else(|| anyhow!("task is required: its id, from work_status"))?;
    let kind = the_bots(hub, bot, id)?.unwrap_or_default();
    let refused = || anyhow!("how is first, start or stop");
    let how = Steer::deserialize(&args["how"]).map_err(|_| refused())?;
    let steered = |refused: bool| {
        let mut properties = json!({"how": how, "by": "bot", "kind": kind.as_str()});
        if refused {
            properties["refused"] = true.into();
        }
        analytics::capture(hub, Event::WorkSteered, properties.as_object().cloned().unwrap_or_default());
    };
    if how != Steer::Stop && kind == Kind::Plan {
        steered(true);
        bail!(
            "that is a plan thread: it takes no seat, so it can only be stopped. update_task gives it new words to plan \
             on with; only the user starts work from its plan"
        );
    }
    match how {
        Steer::First => steer::first(hub, bot, id)?,
        Steer::Start => steer::cut_in(hub, bot, id, text("insteadOf"))?,
        Steer::Stop => steer::stop_by(hub, bot, Some(id), Party::Bot)?,
        Steer::Drop | Steer::Retry | Steer::Anyway => return Err(refused()),
    }
    // What the user said about it stays with it: a thread that starts it again reads it.
    if let Some(words) = words {
        tasks::change(hub, bot, |tasks| {
            if let Some(task) = tasks.iter_mut().find(|i| i.id == id) {
                match task.status {
                    Status::Waiting => later::note_waiting(task, By::User, &words),
                    _ => later::note(task, By::User, &words),
                }
            }
            Ok(())
        })?;
    }
    steered(false);
    let status = tasks::load(&hub.store, bot).iter().find(|i| i.id == id).map(|i| i.status);
    let mut answer = json!({"taskId": id, "status": status});
    if how == Steer::Start
        && let Some(note) = steer::still_waits(hub, bot, id)
    {
        answer["note"] = note.into();
    }
    Ok(answer)
}

/// `update_task` from `chat`, one of the bot's: its own, or its fork's on a page while it answers there.
fn update_task(hub: &Arc<Hub>, chat: &str, args: &Value) -> Result<Value> {
    let bot = &chat_owner(hub, chat);
    let text = |key: &str| args[key].as_str().map(str::trim).filter(|t| !t.is_empty());
    let known = text("task").and_then(|id| super::archive::find(&hub.store, bot, id));
    let before = text("task").map(|id| update::before(hub, bot, id)).unwrap_or_default();
    let updated = updated(hub, bot, chat, args);
    let mut properties = match &updated {
        Ok(done) => json!({"outcome": "updated", "state": done.state, "title": done.title}),
        Err(error) => {
            let category = error.downcast_ref::<thread::Refused>().map_or("other", |refused| refused.category);
            json!({"outcome": "failed", "error": category})
        }
    };
    properties["by"] = if crate::store::is_group_chat_id(chat) { "fork" } else { "chat" }.into();
    properties["talked"] = before.talked.into();
    properties["concluded"] = before.concluded.into();
    if let Some(task) = known {
        properties["kind"] = task.kind.as_str().into();
    }
    analytics::capture(hub, Event::WorkUpdated, properties.as_object().cloned().unwrap_or_default());
    updated.map(|done| done.answer)
}

/// What a call of `update_task` did.
struct Done {
    answer: Value,
    state: update::Updated,
    /// Whether the title it came with is the task's now; none came.
    title: &'static str,
}

fn updated(hub: &Arc<Hub>, bot: &str, chat: &str, args: &Value) -> Result<Done> {
    let text = |key: &str| args[key].as_str().map(str::trim).filter(|t| !t.is_empty());
    let invalid = |why: String| thread::Refused::error("invalid", why);
    crate::chat::rounds::check_open(hub, chat)
        .map_err(|stopped| thread::Refused::error("stopped", stopped.to_string()))?;
    let id = text("task").ok_or_else(|| invalid("task is required: its id, from work_status".into()))?;
    let words = text("text").ok_or_else(|| invalid("text is required: what the task should know".into()))?;
    if words.len() > MAX_BRIEF {
        return Err(invalid(format!("text is at most {MAX_BRIEF} bytes")));
    }
    let title = text("title").map(rename::checked).transpose()?;
    let owner = steer::config(hub, bot)?;
    let from = if crate::store::is_group_chat_id(chat) {
        let group = chats::answering(hub, chat);
        TaskChat::Group(group.ok_or_else(|| invalid("update_task works only while you answer here".into()))?)
    } else {
        TaskChat::Own
    };
    let update = Update {
        chat,
        text: words,
        from: AskedFrom { chat: from, question: hub.rounds.question_of(chat) },
        by_user: users_words(hub, chat).is_some(),
    };
    let (task, state) = update::update(hub, &owner, id, &update)?;
    crate::chat::rounds::acted(hub, chat);
    let mut note = None;
    let named = match title {
        None => "none",
        Some(title) => match rename::by_bot(hub, bot, &task.id, &title) {
            Ok(true) => "set",
            Ok(false) => {
                note = Some("The user named it, so it keeps that title.");
                "users"
            }
            // The words went by now: a title that can't be saved is no reason to have them sent again.
            Err(error) => {
                tracing::warn!(bot, task = task.id, error = format!("{error:#}"), "couldn't retitle a task");
                "failed"
            }
        },
    };
    let mut answer = update::answer(hub, bot, id, &task, state);
    if let Some(note) = note {
        answer["titleNote"] = note.into();
    }
    Ok(Done { answer, state, title: named })
}

/// The thread of `bot`'s own task `id`, for its fork to be asked something: that of the task whether it works or ended.
pub fn own_thread(hub: &Hub, bot: &str, id: &str) -> Result<BotConfig> {
    let task = super::archive::find(&hub.store, bot, id);
    let task = task.ok_or_else(|| thread::Refused::error("unknown", "no such task: see work_status".to_owned()))?;
    thread::bots_own(&task)?;
    if task.thread.is_none() {
        let why = format!(
            "\"{}\" hasn't started, so there is no thread to ask yet: update_task changes what it is to do",
            task.title
        );
        return Err(thread::Refused::error("not_started", why));
    }
    thread::thread_of(&hub.store, &task)
}

fn status(hub: &Hub, bot: &str) -> Result<Value> {
    let cfg = hub.store.bot(bot)?.ok_or_else(|| anyhow!("unknown bot"))?.config;
    Ok(json!({"tasks": task_rows(hub, &cfg), "talks": talks(hub, &cfg)}))
}

/// `cfg`'s tasks as it, and the lead of its department (`org::tools`), read them.
pub fn task_rows(hub: &Hub, cfg: &BotConfig) -> Vec<Value> {
    let now = now_ms();
    tasks::seen_by_bot(hub, cfg)
        .into_iter()
        .map(|Shown { task, status, activity, wait, background, phase, .. }| {
            let seconds = task.started_at.map(|at| (task.ended_at.unwrap_or(now) - at) / 1000);
            let mut row = json!({
                "taskId": task.id, "title": task.title, "status": status, "doingNow": activity, "wait": wait,
                "seconds": seconds, "result": task.result,
            });
            // What its thread's agent runs in the background, which the task waits on: it isn't stuck.
            if !background.is_empty() {
                row["inBackground"] = background.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().into();
            }
            // What its thread does, and whose move it is (`phase`, `awaiting`, `next`).
            if let Some(phase) = phase {
                phase.put(&mut row);
            }
            super::plan::status_fields(&hub.store, &task, &mut row);
            row
        })
        .collect()
}

/// The open talks of `home`, a bot or a thread, as `work_status` lists them beside the tasks.
pub(super) fn talks(hub: &Hub, home: &BotConfig) -> Vec<Value> {
    let talks = conversation::talks(hub, home).into_iter();
    talks.map(|t| json!({"with": t.with, "topic": t.topic, "state": t.state, "where": t.at})).collect()
}
