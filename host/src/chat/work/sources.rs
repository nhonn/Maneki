//! Tasks that come from elsewhere than the bot's own `add_task`: a run of one of its routines, and a thread the user
//! starts. They wait and start like any task, so the chat stays free and they count under `maxThreads`. A run's result
//! takes no turn of the bot's: its last message is the routine's message in the chat, as a run in the chat posted it.

use super::issue::Tied;
use super::tasks::{self, FolderKind, Setup, Source, Status, Task};
use super::{Failure, MAX_BRIEF, MAX_TITLE, NOT_STARTED, dispatch, end, ended, prompts};
use crate::analytics::errors::host_error;
use crate::analytics::{self, Event};
use crate::hub::Hub;
use crate::routines;
use crate::store::{BotConfig, EntryKind, Lane, Store};
use anyhow::{Context as _, Result, bail, ensure};
use codync_network::Access;
use serde_json::json;
use std::sync::Arc;

/// Where the task thread `cfg` works on came from; the bot's own for anything that isn't a thread.
pub fn source_of(store: &Store, cfg: &BotConfig) -> Source {
    if !cfg.is_thread() {
        return Source::Bot;
    }
    super::task_of(store, cfg).map(|task| task.source).unwrap_or_default()
}

/// The ceiling thread `cfg`'s turns are held to: an outside app's works at the level it was given, kept on its task
/// across restarts (`Allow` for anything else). Auto only where the OS sandbox holds its agent
/// (`sandbox::app_thread`) or the user let its bot's app threads run outside it: elsewhere its turns run at Ask, where
/// the user approves each of its requests.
pub fn access_of(hub: &Hub, cfg: &BotConfig) -> Access {
    ceiling_of(hub, cfg).0
}

/// [`access_of`], and whether it was held to Ask for want of the sandbox.
pub fn ceiling_of(hub: &Hub, cfg: &BotConfig) -> (Access, bool) {
    let Some(by) = super::external::of_thread(&hub.store, cfg) else { return (Access::Allow, false) };
    let given = by.level.ceiling();
    if given != Access::Auto {
        // Only Auto depends on the sandbox: the folder and agent checks behind it are skipped.
        return (given, false);
    }
    let unheld = crate::sandbox::app_thread(&hub.store, cfg).is_some_and(|app| app.unheld);
    (if unheld { Access::Ask } else { given }, unheld)
}

/// `work_added` for a task that came from `source`.
fn added(hub: &Hub, source: &Source) {
    let properties = json!({"outcome": "added", "after": false, "source": source.kind()});
    analytics::capture(hub, Event::WorkAdded, properties.as_object().cloned().unwrap_or_default());
}

/// Puts `task` last in `bot`'s box.
fn put(hub: &Hub, bot: &str, mut task: Task) -> Result<()> {
    tasks::change(hub, bot, |tasks| {
        task.order = tasks::last(tasks);
        tasks.push(task);
        Ok(())
    })
}

/// A run of `bot`'s routine `routine` (named `name`) waits in its box. Its prompt is written when it starts, from
/// the routine as it is then. A run already there isn't added twice.
pub fn add_routine(hub: &Arc<Hub>, bot: &str, routine: &str, run: &str, name: &str) -> Result<()> {
    let known = |task: &Task| matches!(&task.source, Source::Routine { run: r, .. } if r == run);
    if !tasks::load(&hub.store, bot).iter().any(known) {
        let source = Source::Routine { id: routine.to_owned(), run: run.to_owned() };
        added(hub, &source);
        put(hub, bot, Task { source, ..Task::waiting(&title(name), "", None, None, 0) })?;
    }
    dispatch(hub, bot);
    Ok(())
}

/// A thread the user starts with `bot` themselves (`startThread`): `text`, their first message, waits in its box as
/// a task of its own, named by its first line, and starts when a place is free. `setup`: what its thread runs with
/// in place of the bot's own, checked as a bot's setup is. `issue`: the Linear issue it starts from, which names it,
/// and is the work when there is no `text`. Answers the task's id.
pub fn add_thread(
    hub: &Arc<Hub>,
    bot: &str,
    text: &str,
    uploads: &[String],
    setup: Setup,
    issue: Option<Tied>,
) -> Result<String> {
    let Some(issue) = issue else { return add_thread_by(hub, bot, text, uploads, setup, From::Words) };
    let text = if text.trim().is_empty() { format!("Work on {}.", issue.identifier) } else { text.to_owned() };
    let id = add_thread_by(hub, bot, &text, uploads, setup, From::Issue(issue))?;
    hub.linear.poke();
    Ok(id)
}

/// What a thread of the user's starts from besides their words.
pub(super) enum From<'a> {
    Words,
    Issue(Tied),
    /// An outside app starts it.
    App(&'a super::external::StartedBy),
}

/// [`add_thread`], for the outside app when one starts it (`external`).
pub(super) fn add_thread_by(
    hub: &Arc<Hub>,
    bot: &str,
    text: &str,
    uploads: &[String],
    mut setup: Setup,
    from: From<'_>,
) -> Result<String> {
    let (by, issue) = match from {
        From::Words => (None, None),
        From::Issue(issue) => (None, Some(issue)),
        From::App(by) => (Some(by), None),
    };
    let from_issue = issue.is_some();
    let changes =
        (setup.model.is_some(), setup.approval.is_some(), setup.workflow.is_some(), setup.login_profile.is_some());
    let place = setup.place;
    let cfg = hub.store.bot(bot)?.filter(|row| !row.deleted).map(|row| row.config);
    let plain = cfg.as_ref().is_some_and(|cfg| cfg.plain);
    // The user's own thread without a bot (not an outside app's) is the one the next starts on.
    let users_plain = plain && by.is_none();
    // Whether it starts on what the last one did (the apps' first pick).
    let last_choice = users_plain.then(|| super::plain::is_last(&hub.store, &setup));
    let outcome = |outcome: &str, folder: Option<FolderKind>| {
        let properties = json!({
            "outcome": outcome, "after": false, "source": Source::User.kind(),
            "folder": folder, "model": changes.0, "approval": changes.1, "workflow": changes.2, "login": changes.3, "bot": !plain,
            "files": !uploads.is_empty(), "place": place, "mcp": by.is_some(), "issue": from_issue, "lastChoice": last_choice,
        });
        analytics::capture(hub, Event::WorkAdded, properties.as_object().cloned().unwrap_or_default());
    };
    let text = text.trim();
    // A workflow's chat works in that workflow's own folder unless the user picked another.
    if let Some(workflow) = setup.workflow.as_deref().filter(|_| setup.cwd.is_none()) {
        uuid::Uuid::parse_str(workflow).context("a workflow's id")?;
        ensure!(crate::workflows::exists(&hub.store, workflow)?, "unknown workflow");
        let dir = crate::agent::workspace::workflow_path(workflow);
        std::fs::create_dir_all(&dir).context("creating the workflow's folder")?;
        setup.cwd = Some(dir.to_string_lossy().into_owned());
    }
    let checked = (|| {
        let Some(cfg) = cfg.as_ref().filter(|cfg| !cfg.is_thread() && !cfg.is_group()) else { bail!("unknown bot") };
        ensure!(
            (!text.is_empty() || !uploads.is_empty()) && text.len() <= MAX_BRIEF,
            "a thread starts with a message of at most {MAX_BRIEF} bytes"
        );
        ensure!(!cfg.plain || setup.backend.is_some(), "a thread without a bot names its agent");
        let full = |cwd: &str| std::path::Path::new(cwd).is_absolute();
        ensure!(setup.cwd.as_deref().is_none_or(full), "a thread's folder is a full path");
        if let Some(remote) = setup.remote.as_mut() {
            crate::remote_work::folder::check(hub, &cfg.id, remote)?;
            // A worktree asked for is made there; the thread runs in the bot's folder here.
            remote.worktree = setup.place == Some(super::worktree::PlaceChoice::Worktree);
            remote.made = None;
            setup.place = Some(super::worktree::PlaceChoice::Here);
        }
        setup.model.as_ref().map_or(Ok(()), tasks::Model::check)?;
        if let Some(workflow) = &setup.workflow {
            ensure!(crate::workflows::exists(&hub.store, workflow)?, "unknown workflow");
        }
        // As its thread will run it (`dispatch`): with Thread settings on on the threads' agent.
        let run = setup.over(&crate::agent::fallback::threads(cfg));
        let login = crate::agent::login_profiles::of_bot(&hub.store, &run.backend, &run);
        ensure!(run.login_profile.as_deref() == login, "unknown login profile");
        crate::hub::validate(&run)?;
        // Its files, as they were uploaded to the bot (`upload`).
        crate::chat::uploads::resolve_all(&crate::chat::uploads::root(cfg), uploads)
    })();
    let files: Vec<serde_json::Value> = match checked {
        Ok(files) => files,
        Err(error) => {
            outcome("invalid", None);
            return Err(error);
        }
    };
    // Files alone are named by the first of them.
    let named = issue.as_ref().map(|issue| format!("{} {}", issue.identifier, issue.title));
    let named = title(if let Some(named) = &named {
        named
    } else if text.is_empty() {
        files.first().and_then(|f| f["name"].as_str()).unwrap_or_default()
    } else {
        text
    });
    let mut task = Task {
        source: Source::User,
        setup,
        files,
        started_by: by.cloned(),
        issue,
        ..Task::waiting(&named, text, None, None, 0)
    };
    let id = task.id.clone();
    // A thread without a bot works in a folder of its own unless the user picked one.
    if plain && task.setup.cwd.is_none() {
        let dir = super::plain::own_folder(&id)?;
        std::fs::create_dir_all(&dir).context("creating the thread's own folder")?;
        task.setup.cwd = Some(dir.to_string_lossy().into_owned());
    }
    let folder = match cfg
        .as_ref()
        .map(|cfg| task.existing_folder(cfg).map(|folder| FolderKind::of(cfg, &folder)))
        .transpose()
    {
        Ok(folder) => folder,
        Err(error) => {
            outcome("invalid", None);
            return Err(error);
        }
    };
    if let Err(error) = put(hub, bot, task.clone()) {
        super::plain::forget_folders(std::slice::from_ref(&task));
        return Err(error);
    }
    if users_plain {
        super::plain::remember(&hub.store, &task.setup);
    }
    outcome("added", folder);
    dispatch(hub, bot);
    Ok(id)
}

/// A row's title from `text`: its first line, as long as a title may be.
fn title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("Request");
    line.chars().take(MAX_TITLE).collect()
}

/// A routine was paused, deleted or changed: runs of it that waited in the box and were cancelled leave it.
pub fn routines_changed(hub: &Arc<Hub>, bot: &str) {
    dispatch(hub, bot);
}

/// Whether what a waiting `task` came from no longer wants it: its run was cancelled (the routine paused or
/// deleted). Never one that goes on in its thread: its run began.
pub(super) fn withdrawn(hub: &Hub, task: &Task) -> bool {
    match &task.source {
        Source::Bot | Source::User => false,
        Source::Routine { .. } if task.waits_in_thread() => false,
        Source::Routine { run, .. } => !hub.routines.waits(run),
    }
}

/// What the dispatcher does with a task it was about to start.
pub(super) enum Begin {
    Go,
    /// Not now: it stays waiting.
    Later,
    /// It left the box: its source no longer wants it.
    Gone,
}

/// Whether waiting `task` can't start now, whatever seats are free: the host is stopping (a routine run stays queued
/// for the next start), or a run of its routine is under way that isn't its own.
pub(super) fn held(hub: &Hub, task: &Task) -> bool {
    let behind = |run: &str| !task.waits_in_thread() && hub.routines.waits_its_turn(run);
    matches!(&task.source, Source::Routine { run, .. } if hub.routines.stopping() || behind(run))
}

/// A thread is about to take `task`: its source is told, and a routine run gets its prompt and its line in the chat.
pub(super) fn begin(hub: &Hub, bot: &str, task: &mut Task) -> Result<Begin> {
    match &task.source {
        Source::Bot | Source::User => {}
        // The host is stopping: the run stays queued for the next start. Or a run of its routine has started.
        Source::Routine { .. } if held(hub, task) => {
            return Ok(Begin::Later);
        }
        Source::Routine { run, .. } => {
            let Some(prepared) = hub.routines.begin(hub, bot, run)? else { return Ok(Begin::Gone) };
            // Its folder went since it was saved: the run fails and says so, rather than work somewhere else.
            if let Some(folder) = prepared.folder.as_deref().filter(|f| !std::path::Path::new(f).is_dir()) {
                let detail = routines::could_not_start(format!("its folder {folder} is gone"));
                let ran = routines::Ran { timed_out: false, thread: None };
                hub.routines.complete(hub, run, routines::Status::Failed, Some(detail), None, &ran)?;
                return Ok(Begin::Gone);
            }
            task.brief = prepared.prompt;
            task.setup.cwd = prepared.folder;
        }
    }
    Ok(Begin::Go)
}

/// `thread` took a routine run: when the routine's time limit passes it is stopped and the run fails.
pub(super) fn watch(hub: &Arc<Hub>, bot: &str, thread: &str, task: &Task) {
    let Source::Routine { run, .. } = &task.source else { return };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    let (limit, weak, bot, thread) =
        (hub.routines.timeout(run), Arc::downgrade(hub), bot.to_owned(), thread.to_owned());
    let its_task = task.id.clone();
    runtime.spawn(async move {
        tokio::time::sleep(limit).await;
        let Some(hub) = weak.upgrade() else { return };
        match tasks::change(&hub, &bot, |tasks| Ok(time_out(tasks, &its_task, &thread))) {
            Ok(Some(task)) => {
                ended(&hub, &bot, &task);
                // Its turn's end clears the thread away.
                let _ = hub.stop_bot(&thread);
                dispatch(&hub, &bot);
            }
            // It ended in time.
            Ok(None) => {}
            Err(error) => host_error!(&hub, "couldn't end a run past its limit", error: &error, thread),
        }
    });
}

/// Ends the routine run `task`, which `thread` took, as past its time limit. None when it ended in time: the thread
/// may be on a task that followed the run by now, or on the run reopened by a message since (`restarted`), which the
/// limit isn't for.
fn time_out(tasks: &mut [Task], task: &str, thread: &str) -> Option<Task> {
    let run = tasks.iter_mut().find(|i| i.id == task && i.under_way() && !i.restarted)?;
    // Also while it waits for a place to go on in.
    (run.status, run.paused) = (Status::Working, false);
    end(tasks, thread, super::Outcome::timed_out())
}

/// Thread `cfg` resumes the turn a host restart cut off: a routine run's time limit counts again from here.
pub(super) fn resumed(hub: &Arc<Hub>, cfg: &BotConfig) {
    if let (Some(bot), Some(task)) = (cfg.thread_of.as_deref(), super::task_of(&hub.store, cfg)) {
        watch(hub, bot, &cfg.id, &task);
    }
}

/// Whether `task` is a routine's run that ended and was reopened since by a message to its thread (`thread::reopen`,
/// the only thing that marks a run `restarted`: a run is never started again after a crash): its result went to its
/// routine at its first end, and what it comes to now is reported to the bot's chat, as the bot's own work is.
pub(super) fn run_over(task: &Task) -> bool {
    task.source.is_routine() && task.restarted
}

/// Sends what `task` (ended, or stopped while it waited) came to where its source reads it. Whether it arrived:
/// if not, its report stays for the next host start.
pub(super) fn deliver(hub: &Hub, bot: &str, task: &Task) -> bool {
    match &task.source {
        Source::Bot | Source::User => true,
        Source::Routine { run, .. } => routine_result(hub, bot, task, run)
            .inspect_err(|error| host_error!(hub, "couldn't save a run's result", error: &error, run))
            .is_ok(),
    }
}

/// A routine run's end as its routine records it: the reply goes in the chat in the turn the run's line took, and
/// the run's outcome is saved, which alerts, retries or offers a retry as for a run in the chat.
fn routine_result(hub: &Hub, bot: &str, task: &Task, run: &str) -> Result<()> {
    use routines::Status as Run;
    let outcome = task.report.as_ref().map(|report| &report.outcome);
    let (status, detail, text) = match (task.status, task.failure, outcome) {
        (Status::Stopped, ..) | (.., None) => (Run::Cancelled, Some(routines::STOPPED_BY_USER.to_owned()), None),
        (_, _, Some(Ok(text))) => {
            let told = task.report.as_ref().map_or(&[][..], |report| report.told.as_slice());
            (
                Run::Succeeded,
                None,
                Some(text.clone()).filter(|text| !text.is_empty()).map(|t| prompts::run_result(t, told)),
            )
        }
        (_, Some(Failure::TimedOut), Some(Err(_))) => (Run::Failed, Some(routines::TIMED_OUT.to_owned()), None),
        (_, Some(Failure::Restart | Failure::Lost), Some(Err(why))) => (Run::Interrupted, Some(why.clone()), None),
        (_, Some(Failure::Start), Some(Err(why))) => {
            (Run::Failed, Some(routines::could_not_start(why.strip_prefix(NOT_STARTED).unwrap_or(why))), None)
        }
        (_, _, Some(Err(why))) => (Run::Failed, Some(why.clone()), None),
    };
    if let Some(text) = &text {
        let line = hub.store.entry(&routines::notice_id(run));
        let turn = line.map_or_else(|| hub.store.max_turn(bot), |line| line.turn);
        let data = json!({"text": text, "final": true, "author": bot});
        // Once: a host restart between this and the run's saved outcome sends the result again.
        hub.add_entry_once(&routines::reply_id(run), &Lane::main(bot), EntryKind::Agent, turn, &data)?;
    }
    let ran = routines::Ran { timed_out: task.failure == Some(Failure::TimedOut), thread: task.thread.as_deref() };
    hub.routines.complete(hub, run, status, detail, text, &ran)
}

/// Try again on an ended `task` that isn't the bot's own: a routine runs again, as a new run and a new task.
pub(super) fn run_again(hub: &Arc<Hub>, bot: &str, task: &Task) -> Result<()> {
    match &task.source {
        Source::Bot | Source::User => Ok(()),
        Source::Routine { id, run } => {
            let again = hub.routines.run_again(hub, bot, id, run)?;
            tasks::change(hub, bot, |tasks| {
                tasks.retain(|i| i.id != task.id);
                Ok(())
            })?;
            hub.routines.put_in_box(hub, &again)
        }
    }
}

/// At host start, once every box is picked up: a run that the box no longer holds is told so. One that waited is
/// queued again; one that ran is interrupted, which retries it or offers a retry as its routine's rules say.
pub(super) fn settle_runs(hub: &Arc<Hub>) {
    for (bot, run, waits) in hub.routines.boxed_runs() {
        let tasks = tasks::load(&hub.store, &bot);
        let of_run = |task: &&Task| matches!(&task.source, Source::Routine { run: r, .. } if *r == run);
        let held = match tasks.iter().find(of_run) {
            Some(task) if waits => task.status == Status::Waiting,
            Some(task) => task.under_way(),
            None => false,
        };
        if held {
            continue;
        }
        let settled = if waits {
            hub.routines.unbox(&hub.store, &run)
        } else {
            let ran = routines::Ran { timed_out: false, thread: None };
            hub.routines.complete(hub, &run, routines::Status::Interrupted, Some(super::CUT_OFF.into()), None, &ran)
        };
        if let Err(error) = settled {
            host_error!(hub, "couldn't settle a routine run the box lost", error: &error, run);
        }
    }
}
