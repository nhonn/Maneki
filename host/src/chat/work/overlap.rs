//! Two working threads of one bot whose changes would conflict if merged now, found by code alone as part of the
//! watchdog's look ([`super::watch`]; [overlap notice](../../../../docs/features/work.md#overlap-notice)). Each
//! thread's worktree is snapshotted (uncommitted changes to tracked files included) and the two are merged in memory
//! (`git merge-tree`, nothing on disk changes). A file counts when it conflicts, both threads changed it themselves
//! (not what they merged in from the project's own branch) and it isn't one that conflicts all the time (generated,
//! a lockfile, or one `.gitattributes` leaves out). Every working thread of the bot counts, whoever started it
//! ([`asks::takes_part`]), a thread working in the project's own folder too (its uncommitted changes). The thread that
//! started later is told, once per file, and owes no answer; an app's thread that may not see the other's title gets
//! the notice without it.

use super::tasks::{self, Status, Task};
use super::thread::{post_to, thread_of};
use super::worktree::Left;
use super::{asks, names, plan};
use crate::LockExt;
use crate::agent::bot::Cmd;
use crate::analytics::{self, Event};
use crate::chat::prompt::TOLD;
use crate::hub::Hub;
use crate::prompt::NoteKind;
use crate::store::BotConfig;
use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

/// The field of a host entry's `data` that marks the notice.
pub const FIELD: &str = "overlap";
/// The most files a notice names.
const NAMED: usize = 8;
/// Files a package manager writes, whose conflicts it resolves by running again (`*.lock` too).
const LOCKFILES: [&str; 6] =
    ["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "bun.lockb", "Package.resolved", "go.sum"];

/// (other task, told task) → the files the told one was told about.
// ponytail: gone with the host process, so a restart tells each pair once more; keep it on the task if that annoys.
pub(super) type Told = HashMap<(String, String), HashSet<String>>;

/// A thread's work as it is now.
struct Side<'a> {
    task: &'a Task,
    /// The top folder of the checkout it works in: its worktree, or the project's own folder.
    top: String,
    /// The repository both sides must share.
    repo: String,
    /// A commit of its files as they are now.
    now: String,
    /// The files it changed itself.
    own: HashSet<String>,
}

/// Looks at every bot's threads on the watchdog's beat, apart from its look: git that is slow or never answers holds
/// up only this, never the reports' deadlines. A look still running skips the next. Called on the runtime.
pub(super) fn start(hub: &Arc<Hub>) {
    if hub.work.overlap_busy.swap(true, Ordering::AcqRel) {
        return;
    }
    let (busy, hub) = (Arc::clone(hub), Arc::clone(hub));
    let looking = tokio::task::spawn_blocking(move || {
        for bot in tasks::bots(&hub.store) {
            if let Some(cfg) = hub.store.bot(&bot).ok().flatten().filter(|row| !row.deleted).map(|row| row.config) {
                look(&hub, &cfg, &tasks::load(&hub.store, &bot));
            }
        }
    });
    tokio::spawn(async move {
        if let Err(error) = looking.await {
            tracing::warn!(error = format!("{error:#}"), "the look for conflicting threads failed");
        }
        busy.work.overlap_busy.store(false, Ordering::Release);
    });
}

/// Looks at `bot`'s working threads two by two, and tells one of each pair ([`told`]) about files that now conflict.
pub(super) fn look(hub: &Arc<Hub>, bot: &BotConfig, tasks: &[Task]) {
    let mut working: Vec<(&Task, String, Option<&str>)> = tasks
        .iter()
        .filter(|t| t.status == Status::Working && asks::takes_part(bot, t))
        .filter_map(|t| place(hub, t).map(|(top, base)| (t, top, base)))
        .collect();
    if working.len() < 2 {
        return;
    }
    working.sort_by_key(|(t, ..)| t.started_at);
    let sides: Vec<Side> = working
        .into_iter()
        .filter_map(|(task, top, base)| {
            side(task, top, base)
                .inspect_err(|error| {
                    tracing::warn!(task = task.id, error = format!("{error:#}"), "couldn't read a thread's changes");
                    failed(hub, &task.id, Stage::Read, Reason::of_git());
                })
                .ok()
                .flatten()
        })
        .collect();
    for (i, later) in sides.iter().enumerate() {
        for earlier in sides[..i].iter().filter(|e| e.repo == later.repo && e.top != later.top) {
            match conflicts(earlier, later) {
                Ok(files) if !files.is_empty() => {
                    tell(hub, bot, earlier.task, later.task, files);
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(task = later.task.id, error = format!("{error:#}"), "couldn't try a merge");
                    failed(hub, &later.task.id, Stage::Merge, Reason::of_git());
                }
            }
        }
    }
}

/// Where `task`'s thread works: its worktree's top folder and the commit it started from, or the top folder of the
/// project checkout it works in without one. None outside a git repository.
fn place<'a>(hub: &Hub, task: &'a Task) -> Option<(String, Option<&'a str>)> {
    if let Some(tree) = task.worktree.as_ref().filter(|w| w.left == Left::InUse) {
        return Some((tree.path.clone(), Some(tree.base())));
    }
    let cwd = hub.store.bot(task.thread.as_deref()?).ok().flatten()?.config.cwd;
    // Not one of Codync's own worktrees held by another task.
    let top = super::worktree::top(&cwd).filter(|top| !super::worktree::is_worktree(&top.to_string_lossy()))?;
    Some((top.to_string_lossy().into_owned(), None))
}

/// `task`'s work in `checkout`; `base`: the commit its worktree started from, none in the project's own folder, where
/// only its uncommitted changes are its own. None in a repository with no commit yet: nothing to merge.
fn side<'a>(task: &'a Task, checkout: String, base: Option<&str>) -> Result<Option<Side<'a>>> {
    let top = checkout.as_str();
    if !has_commit(top, "HEAD")? {
        return Ok(None);
    }
    let repo = path(top, &["rev-parse", "--git-common-dir"])?;
    // The project's own branch, as the repository's checkout has it and as its remote does: what a thread merged in
    // from there isn't its own work. Read from the worktree's own repository, which may not be the bot's folder.
    let project: Vec<String> = ["HEAD", "@{upstream}"]
        .iter()
        .filter_map(|rev| git(top, &["--git-dir", &repo, "rev-parse", "--verify", "-q", rev]).ok())
        .collect();
    let index = path(top, &["rev-parse", "--git-path", "maneki-overlap.index"])?;
    let head = git(top, &["rev-parse", "HEAD"])?;
    let stashed = plan::stash_commit(Path::new(top), Path::new(&index))?;
    let now = if stashed.is_empty() { head.clone() } else { stashed };
    let committed = match base {
        // A base that's gone (the history rewritten, the commit collected): none of its commits can be told apart.
        Some(base) if has_commit(top, base)? => {
            let mut log = vec!["log", "--no-merges", "--no-renames", "--name-only", "--pretty=format:", "-z"];
            log.extend([head.as_str(), "--not", base]);
            log.extend(project.iter().map(String::as_str));
            git(top, &log)?
        }
        // ponytail: in the project's folder its commits look like the project's own; record HEAD at start if missed.
        _ => String::new(),
    };
    let uncommitted = git(top, &["diff", "--no-renames", "--name-only", "-z", &head, &now])?;
    let own = names(&committed).chain(names(&uncommitted)).collect();
    Ok(Some(Side { task, top: checkout, repo, now, own }))
}

/// Whether `rev` names a commit the repository at `top` has. An error when git can't read the repository at all (a
/// worktree deleted or moved), not just "no".
fn has_commit(top: &str, rev: &str) -> Result<bool> {
    let mut verify = crate::git::blocking_command(Path::new(top));
    verify.args(["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")]);
    let out = verify.output().context("running git rev-parse")?;
    // 0: it does; 1: no such commit (an unborn HEAD, a collected one); anything else: git couldn't look.
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("git rev-parse --verify {rev} failed: {}", String::from_utf8_lossy(&out.stderr).trim()),
    }
}

/// The path git prints for `args` in `top`, made absolute and real: relative in a repository's own checkout, absolute
/// in a linked worktree. Not `--path-format=absolute`, which git before 2.31 prints back as part of the path.
fn path(top: &str, args: &[&str]) -> Result<String> {
    let joined = Path::new(top).join(git(top, args)?);
    Ok(dunce::canonicalize(&joined).unwrap_or(joined).to_string_lossy().into_owned())
}

/// The files of a `-z` list.
fn names(list: &str) -> impl Iterator<Item = String> {
    list.split('\0').map(|name| name.trim_start_matches('\n')).filter(|name| !name.is_empty()).map(str::to_owned)
}

/// The files that conflict between the two, that both changed and that are worth a word.
fn conflicts(a: &Side, b: &Side) -> Result<BTreeSet<String>> {
    if a.own.is_disjoint(&b.own) {
        return Ok(BTreeSet::new());
    }
    let mut merge = crate::git::blocking_command(Path::new(&b.top));
    merge.args(["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", &a.now, &b.now]);
    let out = merge.output().context("running git merge-tree")?;
    // 0: merges cleanly; 1: conflicts, listed after the tree's id.
    match out.status.code() {
        Some(0) => return Ok(BTreeSet::new()),
        Some(1) => {}
        _ => bail!("git merge-tree failed: {}", String::from_utf8_lossy(&out.stderr).trim()),
    }
    let listed = String::from_utf8_lossy(&out.stdout);
    let both: Vec<String> =
        names(&listed).skip(1).filter(|f| a.own.contains(f) && b.own.contains(f) && !lockfile(f)).collect();
    if both.is_empty() {
        return Ok(BTreeSet::new());
    }
    let left_out = left_out(&b.top, &both)?;
    Ok(both.into_iter().filter(|f| !left_out.contains(f)).collect())
}

fn lockfile(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    Path::new(name).extension().is_some_and(|e| e == "lock") || LOCKFILES.contains(&name)
}

/// Those of `files` the repository's `.gitattributes` leaves out: generated (`linguist-generated`), binary (`-diff`),
/// or marked `-maneki-notice` (a file every change appends to).
fn left_out(top: &str, files: &[String]) -> Result<HashSet<String>> {
    let mut check = vec!["check-attr", "-z", "linguist-generated", "diff", "maneki-notice", "--"];
    check.extend(files.iter().map(String::as_str));
    let answer = git(top, &check)?;
    // Triples: path, attribute, value.
    let fields: Vec<&str> = answer.split('\0').collect();
    Ok(fields
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|t| match t[1] {
            "linguist-generated" => matches!(t[2], "set" | "true"),
            _ => matches!(t[2], "unset" | "false"),
        })
        .map(|t| t[0].to_owned())
        .collect())
}

/// Tells `told`'s thread that `files` conflict with `other`'s, those it wasn't told about yet.
fn tell(hub: &Arc<Hub>, bot: &BotConfig, other: &Task, told: &Task, files: BTreeSet<String>) {
    let pair = (other.id.clone(), told.id.clone());
    let new: Vec<String> = {
        let told = hub.work.overlaps.locked();
        files.into_iter().filter(|f| !told.get(&pair).is_some_and(|t| t.contains(f))).collect()
    };
    if new.is_empty() {
        return;
    }
    let mut cross_domain = false;
    // Under the box's lock, so the task can't end in between.
    let posted = tasks::change(hub, &bot.id, |tasks| {
        let Some(task) = tasks.iter().find(|t| t.id == told.id && t.status == Status::Working) else {
            return Ok(None);
        };
        let Some(peer_task) = tasks.iter().find(|t| t.id == other.id) else { return Ok(None) };
        let (from, to) = (task.started_by.as_ref(), peer_task.started_by.as_ref());
        cross_domain = !super::level::same_domain(&hub.store, from, to);
        let show_title = names::sees_title(&hub.store, task, peer_task);
        let said = said(peer_task, &new, show_title);
        let data = json!({
            "text": said, "from": "host", FIELD: true,
            // The title and the file names are outside words.
            TOLD: NoteKind::Overlap.element().data(&said).to_string(),
        });
        let thread = thread_of(&hub.store, task)?;
        let (entry, queued) = post_to(hub, &thread, data)?;
        Ok(Some((thread.id, queued.then_some(entry.id))))
    });
    let sent = posted.and_then(|posted| {
        let Some((thread, steer)) = posted else { return Ok(false) };
        if let Some(entry_id) = steer {
            hub.send_cmd(&thread, Cmd::Steer { entry_id })?;
        }
        Ok(true)
    });
    match sent {
        Ok(true) => {
            let mut properties = Map::new();
            properties.insert("files".into(), Value::from(new.len()));
            properties.insert("crossLevel".into(), Value::from(cross_domain));
            analytics::capture(hub, Event::ThreadOverlapNoticed, properties);
            hub.work.overlaps.locked().entry(pair).or_default().extend(new);
        }
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(task = told.id, error = format!("{error:#}"), "couldn't tell a thread of a conflict");
            failed(hub, &told.id, Stage::Tell, Reason::Other);
        }
    }
}

/// Where a look for a conflict failed (`thread_overlap_failed`'s `stage`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Stage {
    /// Snapshotting a thread's worktree or listing its own changes.
    Read,
    /// `git merge-tree`.
    Merge,
    /// Posting the notice in the thread.
    Tell,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Merge => "merge",
            Self::Tell => "tell",
        }
    }
}

/// Why a look for a conflict failed (`thread_overlap_failed`'s `reason`).
#[derive(Clone, Copy)]
enum Reason {
    /// Git older than 2.38, which has no `git merge-tree --write-tree`.
    OldGit,
    Other,
}

impl Reason {
    /// Why git failed: this computer's git is too old, or something else.
    fn of_git() -> Self {
        static OLD: OnceLock<bool> = OnceLock::new();
        let old = *OLD.get_or_init(|| {
            git(&std::env::temp_dir().to_string_lossy(), &["version"])
                .ok()
                .and_then(|v| version(&v))
                .is_some_and(|v| v < (2, 38))
        });
        if old { Self::OldGit } else { Self::Other }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::OldGit => "old_git",
            Self::Other => "other",
        }
    }
}

/// Git's major and minor version in what `git version` prints (`git version 2.39.5 (Apple Git-154)`).
fn version(printed: &str) -> Option<(u32, u32)> {
    let mut parts = printed.split_whitespace().nth(2)?.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// Reports `stage` failing for `task`, once a host run: the look comes back every few minutes.
fn failed(hub: &Hub, task: &str, stage: Stage, reason: Reason) {
    if !hub.work.overlap_failures.locked().insert((task.to_owned(), stage)) {
        return;
    }
    let mut properties = Map::new();
    properties.insert("stage".into(), Value::from(stage.as_str()));
    properties.insert("reason".into(), Value::from(reason.as_str()));
    analytics::capture(hub, Event::ThreadOverlapFailed, properties);
}

/// The notice: `other` conflicts in `files`; `show_title` when the told thread may see `other`'s title.
fn said(other: &Task, files: &[String], show_title: bool) -> String {
    let mut named = files.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
    if files.len() > NAMED {
        named = format!("{named} and {} more", files.len() - NAMED);
    }
    let (id, tell) = (&other.id, "use send_message to thread:");
    let who = if show_title {
        // One line, whatever the title holds.
        let title = other.title.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("the thread \"{title}\" ({id})")
    } else if let Some(app) = other.started_by.as_ref() {
        format!("another thread from {} ({id})", app.label)
    } else {
        format!("another thread ({id})")
    };
    format!(
        "Codync noticed that you and {who} changed the same lines: merged now, these would \
         conflict: {named}. If your change goes the opposite way to theirs, not only through the same lines \
         (they split a function you are folding back, say), {tell}{id} once: what you are doing and why. If it \
         is only the same lines, carry on, and whoever merges second resolves it. This needs no reply."
    )
}

/// A message between the two threads of a conflict: `fromThread`'s `overlap`, and `thread_messaged`'s `afterOverlap`.
/// At most one round: the told thread speaks, the other may answer once (only at the same level: a lower one can't
/// reach it), and that answer gets none.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Exchange {
    /// From the thread that was told to the one it conflicts with, which may answer once.
    Opened,
    /// From the other thread to the one that was told, which doesn't answer it.
    Answered,
}

/// What a message from task `from` to task `to` is in a conflict between them, if they have one.
pub(super) fn exchange(hub: &Hub, from: &str, to: &str) -> Option<Exchange> {
    let told = hub.work.overlaps.locked();
    if told.contains_key(&(to.to_owned(), from.to_owned())) {
        Some(Exchange::Opened)
    } else {
        told.contains_key(&(from.to_owned(), to.to_owned())).then_some(Exchange::Answered)
    }
}

/// Runs git in `dir`; its output, trimmed of line ends.
fn git(dir: &str, args: &[&str]) -> Result<String> {
    let mut command = crate::git::blocking_command(Path::new(dir));
    // Paths are paths, never patterns.
    command.arg("--literal-pathspecs").args(args);
    let out = command.output().context("running git")?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_owned())
}
