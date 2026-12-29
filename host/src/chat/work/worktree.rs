//! A git worktree for a thread, by its bot's worktree mode (`BotConfig::worktree_mode`, [`beside`]): one that starts
//! while another thread of its bot works in the same checkout, or every one, so they and the user don't write over
//! each other: `~/.codync/worktrees/<bot>/<task>`, on a branch `codync/<title>` from the folder's HEAD. When its task
//! is over, a worktree with no changes and no commits of its own goes, with its branch; anything else stays, and the
//! task's report says where, until the user has merged its commits (looked at again at each host start and in the
//! hourly look at a box) or its folder is gone. Codync never merges, rebases or resets, and forces nothing that held
//! work (only a worktree it made a moment ago and can't use is taken back): work on a branch is the user's to take.

use super::tasks::{Status, Task};
use crate::hub::Hub;
use crate::prompt::NoteKind;
use crate::store::{BotConfig, WorktreeMode};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long one git command may take.
const LIMIT: Duration = Duration::from_mins(1);
/// Every branch Codync makes starts with this, and it deletes no other.
const BRANCH_PREFIX: &str = "codync/";
const SLUG_MOST: usize = 40;

/// Where a task's new thread works.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    /// The bot's folder.
    #[default]
    Folder,
    /// A git worktree of its own.
    Worktree,
    /// It was to have a worktree and git couldn't make one: the bot's folder after all.
    NoWorktree,
}

/// Where a task asks its new thread to work (`add_task` and `startThread`'s `place`); none: the bot's worktree mode
/// decides ([`wanted`]).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum PlaceChoice {
    /// In its folder, even beside another thread or in Always mode.
    Here,
    /// In a worktree of its own, even in Off mode, where its folder is in a git repository.
    Worktree,
}

/// What became of a worktree once its task was over.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub enum Left {
    /// Its thread still works in it, or work that follows will.
    #[default]
    InUse,
    /// Its task is over and it is being looked over (`settle_then`): work tried again waits until that says kept or
    /// removed; a message to the task's thread takes it back (`InUse`). A host that stopped meanwhile looks it over
    /// again when it starts (`recheck`).
    Settling,
    /// Looked over and on its way out: its folder may still be there for a moment, but nothing may start in it. A
    /// message to the task's thread moves that to the task's folder, work tried again waits, and a host that stopped
    /// meanwhile finishes it when it starts (`recheck`).
    Removing,
    /// It has changes, or commits of its own the user hasn't merged: it stays, with its branch.
    Kept,
    /// It had no changes, and no commits the repository's own checkout doesn't have: it and its branch are gone.
    Removed,
    /// Its folder was gone when it was looked over: its thread (as the project's rules asked) or the user removed it.
    /// Its branch, if any, is the repository's.
    Gone,
}

impl Left {
    /// Whether there is a worktree left to go to.
    pub(super) fn there(self) -> bool {
        !matches!(self, Self::Removing | Self::Removed | Self::Gone)
    }
}

/// A task's worktree (`work[].worktree` carries `branch` and `path`).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub branch: String,
    /// The worktree's top folder.
    pub path: String,
    /// Where its thread works: `path`, or the workspace's own place in the repository under it.
    pub cwd: String,
    /// The commit it started from.
    base: String,
    #[serde(default)]
    pub left: Left,
    /// The project folder it was made of, as the host gave it (what folder trust counts it as:
    /// `chat::work::worktree_project`). None: not known (one found on disk, or saved before it was kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Worktree {
    /// The commit it started from.
    pub(super) fn base(&self) -> &str {
        &self.base
    }

    /// Whether a thread that works in `cwd` works in this one, and it went or is about to.
    pub(super) fn leaves(&self, cwd: &str) -> bool {
        !self.left.there() && self.cwd == cwd
    }

    /// `work[].worktree`, while there is one to go to.
    pub fn wire(&self) -> Option<serde_json::Value> {
        self.left.there().then(|| serde_json::json!({"branch": self.branch, "path": self.path}))
    }

    /// What its task's report says of it, for the bot to tell the user: a `<codync_note kind="worktree">`.
    pub fn line(&self) -> crate::prompt::Element {
        let Self { branch, path, .. } = self;
        let said = match self.left {
            Left::Removing | Left::Removed => {
                "It worked in a git worktree of its own, which had no changes and no commits your \
                              folder doesn't have, and was removed with its branch."
                    .to_owned()
            }
            Left::Gone => format!(
                "It worked in a git worktree of its own on branch {branch}, whose folder is gone now: commits it made \
                 are still on that branch unless it was deleted, and its report says what, if anything, was merged."
            ),
            Left::Kept | Left::Settling => format!(
                "It worked in a git worktree of its own, away from the user's checkout: branch {branch}, in {path}, \
                 started from the project's last commit (without the user's uncommitted changes). Its changes are \
                 there, not in the project folder, unless its report says it merged them as the project's own rules \
                 ask: tell the user the branch, and merge it when they ask."
            ),
            Left::InUse => format!(
                "It worked in a git worktree of its own: branch {branch}, in {path}, started from the project's last \
                 commit (without the user's uncommitted changes). The work that follows it goes on there."
            ),
        };
        // The branch and path hold the task's title: the sentence goes in as outside words.
        NoteKind::Worktree.element().data(&said)
    }

    /// What a thread that starts in it is told: a `<codync_note kind="worktree">`.
    pub fn brief(&self) -> String {
        NoteKind::Worktree
            .element()
            .data(&format!(
                "You work in a git worktree of your own, away from the user's checkout: {}, on branch {}, started \
                 from the project's last commit: the user's uncommitted changes aren't here. Commit what you want \
                 kept, but never the shared folders linked in from the main folder (like node_modules). By default \
                 don't merge, and leave this worktree and its branch in place (Codync removes them once their \
                 commits are merged), unless the project's own rules or the user say otherwise. Whatever they say, \
                 never merge in the main folder, move the branch it has checked out or change its branch: a step \
                 that needs that waits for the user, so report it as one that couldn't run. Your report tells where \
                 the work is and what, if anything, was merged.",
                self.cwd, self.branch
            ))
            .to_string()
    }
}

/// Where Codync keeps the worktrees it makes.
fn root() -> PathBuf {
    crate::service::data_dir().join("worktrees")
}

/// Whether `cwd` is in a worktree Codync made.
pub fn is_worktree(cwd: &str) -> bool {
    Path::new(cwd).starts_with(root())
}

/// The top folder of the checkout `cwd` is in (`git rev-parse --show-toplevel`: a repository's own, or one of its
/// worktrees), as far as its folders say: no git is run, so the dispatcher can ask under its lock.
pub fn top(cwd: &str) -> Option<&Path> {
    (!cwd.is_empty()).then(|| Path::new(cwd).ancestors().find(|dir| dir.join(".git").exists())).flatten()
}

/// Whether `cwd` is inside a git repository, as far as its folders say (no git is run).
pub fn in_repo(cwd: &str) -> bool {
    top(cwd).is_some()
}

/// Whether a thread that starts in `cwd` gets a worktree of its own under the bot's `mode`, `others` the checkouts
/// ([`top`]) the bot's other threads work in now: never outside a repository; side by side, only beside another
/// thread in the same checkout.
pub(super) fn beside(mode: WorktreeMode, cwd: &str, others: &[PathBuf]) -> bool {
    let Some(checkout) = top(cwd) else { return false };
    match mode {
        WorktreeMode::Off => false,
        WorktreeMode::SideBySide => others.iter().any(|other| other == checkout),
        WorktreeMode::Always => true,
    }
}

/// Whether a thread that starts in `cwd` gets a worktree of its own: as its task asks (`choice`), else as [`beside`]
/// says for the bot's `mode`. Never outside a repository: a task that asks for one there works in the folder.
pub(super) fn wanted(choice: Option<PlaceChoice>, mode: WorktreeMode, cwd: &str, others: &[PathBuf]) -> bool {
    match choice {
        Some(PlaceChoice::Here) => false,
        Some(PlaceChoice::Worktree) => {
            let repo = in_repo(cwd);
            if !repo {
                tracing::info!(cwd, "a task asked for a worktree outside a git repository: it works in the folder");
            }
            repo
        }
        None => beside(mode, cwd, others),
    }
}

/// A branch name's last part from a task's title: lowercase letters and digits, the rest dashes.
fn slug(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= SLUG_MOST {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() { "work".to_owned() } else { slug.to_owned() }
}

/// Only ids the host issued become folder names.
fn folder(bot: &str, task: &str) -> Result<PathBuf> {
    for id in [bot, task] {
        uuid::Uuid::parse_str(id).context("not an id Codync issued")?;
    }
    Ok(root().join(bot).join(task))
}

/// Whether `worktree` is one Codync made: under its own folder, with nothing in the path that leaves it, on a
/// branch of its own naming, its thread's folder inside it. What a box says is checked before git is pointed at it.
fn ours(worktree: &Worktree) -> bool {
    let plain = |rest: &Path| rest.components().all(|part| matches!(part, Component::Normal(_)));
    let path = Path::new(&worktree.path);
    let inside = path.strip_prefix(root()).is_ok_and(|rest| plain(rest) && rest.components().count() == 2);
    let branch = worktree.branch.strip_prefix(BRANCH_PREFIX);
    let named = branch.is_some_and(|name| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    inside && named && Path::new(&worktree.cwd).strip_prefix(path).is_ok_and(plain)
}

/// Whether `worktree` is still there to work in (one being looked over too: `dispatch` holds work back until that
/// is done).
pub fn usable(worktree: &Worktree) -> bool {
    worktree.left.there() && ours(worktree) && Path::new(&worktree.cwd).is_dir()
}

/// Whether `worktree`, held for the work that follows its task, was removed meanwhile (by its thread, as the
/// project's rules asked, or by the user): it is marked gone then. Only its root counts: one whose working subfolder
/// went still holds its changes, and is handed on.
pub(super) fn gone_meanwhile(worktree: &mut Worktree) -> bool {
    let gone = worktree.left == Left::InUse && ours(worktree) && !Path::new(&worktree.path).exists();
    if gone {
        worktree.left = Left::Gone;
    }
    gone
}

/// The worktree of the task a joining one follows in its thread (`from`): handed on while it is in use there, none
/// when there is none or it is gone ([`gone_meanwhile`]), and the task goes on in its folder.
pub(super) fn hand_on(from: &mut Option<Worktree>) -> Option<Worktree> {
    let worktree = from.as_mut().filter(|w| w.left == Left::InUse)?;
    if gone_meanwhile(worktree) {
        return None;
    }
    from.take()
}

/// Makes a worktree of the repository `workspace` is in, for `task` of `bot`, from the workspace's HEAD.
pub async fn create(workspace: &str, bot: &str, task: &str, title: &str) -> Result<Worktree> {
    let workspace = Path::new(workspace);
    let base = crate::git::run(workspace, &["rev-parse", "--verify", "HEAD"], LIMIT).await?;
    // The workspace's own place in the repository (`apps/web/`), empty at its top.
    let within = crate::git::run(workspace, &["rev-parse", "--show-prefix"], LIMIT).await?;
    let dir = folder(bot, task)?;
    ensure!(!dir.exists(), "a worktree is already at {}", dir.display());
    let parent = dir.parent().context("a worktree's folder is inside Codync's")?.to_owned();
    tokio::fs::create_dir_all(&parent).await.context("creating the worktrees folder")?;
    let name = slug(title);
    let mut branch = format!("{BRANCH_PREFIX}{name}");
    for n in 2..=20 {
        let taken = ["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")];
        if crate::git::run(workspace, &taken, LIMIT).await.is_err() {
            break;
        }
        branch = format!("{BRANCH_PREFIX}{name}-{n}");
    }
    let path = dir.to_string_lossy().into_owned();
    let made = async {
        crate::git::run(workspace, &["worktree", "add", "-b", &branch, &path, &base], LIMIT).await?;
        let cwd = dir.join(within.trim_end_matches('/'));
        // A folder git doesn't track (ignored, or never added) isn't in the checkout: the thread would work at the
        // repository's top, without the bot's files.
        ensure!(cwd.is_dir(), "the bot's folder isn't in the repository's checkout");
        let cwd = cwd.to_string_lossy().into_owned();
        let source = Some(workspace.to_string_lossy().into_owned());
        let made = Worktree { branch: branch.clone(), path: path.clone(), cwd, base, left: Left::InUse, source };
        ensure!(ours(&made), "the worktree isn't where Codync keeps them");
        Ok(made)
    }
    .await;
    if made.is_err() {
        discard(workspace, &dir, &branch).await;
    }
    made
}

/// Takes back the worktree `create` made at `dir` a moment ago and can't use (git checked it out and still failed,
/// as with a hook that fails, or it lacks the bot's folder), with its `branch`: nothing has worked there. Without
/// a folder git made nothing here, and `branch` may be one that was already there: it stays.
async fn discard(workspace: &Path, dir: &Path, branch: &str) {
    if !dir.exists() {
        return;
    }
    let path = dir.to_string_lossy();
    for args in [&["worktree", "remove", "--force", &path][..], &["branch", "-D", branch]] {
        if let Err(error) = crate::git::run(workspace, args, LIMIT).await {
            tracing::warn!(path = %path, error = format!("{error:#}"), "couldn't take back an unusable worktree");
        }
    }
}

/// `worktree`'s task is over: a worktree with no changes goes, with its branch, when it has no commits of its own or
/// they are merged into the repository's own checkout; anything else stays. One Codync didn't make, or can't read, is
/// never touched. One that should go and can't is counted (`hub`, `worktree_remove_failed` with its reason), again at
/// each later look while it stays (the hourly sweep, host start).
pub async fn settle(hub: Option<&Hub>, worktree: &Worktree) -> Left {
    settle_with(hub, worktree, || true).await
}

/// [`settle`], asking `claim_remove` right before touching the folder on disk: returning `false` leaves the worktree
/// intact as [`Left::InUse`] (a task reopened while its worktree was being looked over).
async fn settle_with(hub: Option<&Hub>, worktree: &Worktree, claim_remove: impl FnOnce() -> bool) -> Left {
    match remove_if_done(hub, worktree, claim_remove).await {
        Ok(left) => left,
        Err(error) => {
            tracing::warn!(path = worktree.path, error = format!("{error:#}"), "left a thread's worktree as it is");
            if let Some((hub, failed)) = hub.zip(error.downcast_ref::<NotRemoved>()) {
                let properties =
                    serde_json::json!({"reason": failed.reason()}).as_object().cloned().unwrap_or_default();
                crate::analytics::capture(hub, crate::analytics::Event::WorktreeRemoveFailed, properties);
            }
            Left::Kept
        }
    }
}

/// A worktree [`remove_if_done`] found done with that wasn't removed: the step that failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NotRemoved {
    /// `git worktree lock` holds it.
    Locked,
    /// The shared folders Codync linked in couldn't be taken out.
    Unlink,
    /// It couldn't be moved to the trash.
    Move,
    /// `git worktree prune` failed.
    Git,
}

impl NotRemoved {
    /// `worktree_remove_failed`'s `reason`.
    fn reason(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::Unlink => "unlink",
            Self::Move => "move",
            Self::Git => "git",
        }
    }
}

impl std::fmt::Display for NotRemoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "couldn't remove a worktree its task is done with ({})", self.reason())
    }
}

async fn remove_if_done(hub: Option<&Hub>, worktree: &Worktree, claim_remove: impl FnOnce() -> bool) -> Result<Left> {
    ensure!(ours(worktree), "not a worktree Codync made");
    let dir = Path::new(&worktree.path);
    // Removed by its thread or the user: nothing is left here to keep. Git prunes its record of it by itself.
    match tokio::fs::metadata(dir).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Left::Gone),
        Err(e) => return Err(e).context("can't tell whether its folder is there"),
        Ok(meta) => ensure!(meta.is_dir(), "it isn't a folder"),
    }
    if tokio::fs::symlink_metadata(dir.join(".git")).await.is_err() {
        if !claim_remove() {
            return Ok(Left::InUse);
        }
        finish_cut_short(hub, dir).await?;
        return Ok(Left::Removed);
    }
    let git = |args: &'static [&'static str]| crate::git::run(dir, args, LIMIT);
    // Untracked files count whatever the user's `status.showUntrackedFiles` says, which git's own check on
    // removal follows: this one is what keeps a thread's new files. The shared folders Codync linked in git passes over.
    let status = git(&["status", "--porcelain", "--untracked-files=all"]).await?;
    let on = git(&["rev-parse", "--abbrev-ref", "HEAD"]).await?;
    // On another branch: it did something there.
    if !status.is_empty() || on != worktree.branch {
        return Ok(Left::Kept);
    }
    let tip = git(&["rev-parse", "HEAD"]).await?;
    // From the repository itself: a worktree can't remove the folder it is run in.
    let repo = crate::git::rev_parse_path(dir, &["--git-common-dir"], LIMIT).await?;
    // Commits of its own stay until the repository's own checkout has them (the user merged them).
    if tip != worktree.base
        && crate::git::run(&repo, &["merge-base", "--is-ancestor", &tip, "HEAD"], LIMIT).await.is_err()
    {
        return Ok(Left::Kept);
    }
    let admin = crate::git::rev_parse_path(dir, &["--git-dir"], LIMIT).await?;
    ensure!(!tokio::fs::try_exists(admin.join("locked")).await.unwrap_or(false), NotRemoved::Locked);
    if !claim_remove() {
        return Ok(Left::InUse);
    }
    super::leftovers::stop(hub, dir, super::leftovers::When::Removal).await;
    remove(dir, &repo, worktree).await?;
    Ok(Left::Removed)
}

/// When `dir`'s `.git` file went (what a removal that stopped halfway left: git deletes the folder entry by entry), it
/// is no checkout any more and its commits are on its branch: what runs there stops and it goes. Whether it went.
async fn finish_cut_short(hub: Option<&Hub>, dir: &Path) -> Result<bool> {
    if tokio::fs::symlink_metadata(dir.join(".git")).await.is_ok() {
        return Ok(false);
    }
    super::leftovers::stop(hub, dir, super::leftovers::When::Removal).await;
    trash(dir).await.context(NotRemoved::Move)?;
    Ok(true)
}

/// Removes `worktree`, in `dir`, from the repository `repo` (its common git dir), with its branch when it is merged.
/// The folder is moved out of the way at once ([`trash`]) and deleted in the background, however long that takes: a
/// worktree holds hundreds of thousands of build files, and a removal cut short left half of one behind.
async fn remove(dir: &Path, repo: &Path, worktree: &Worktree) -> Result<()> {
    super::fill::unlink(dir, repo.parent().unwrap_or(repo)).await.context(NotRemoved::Unlink)?;
    trash(dir).await.context(NotRemoved::Move)?;
    // Git's record of a folder that is gone.
    crate::git::run(repo, &["worktree", "prune"], LIMIT).await.context(NotRemoved::Git)?;
    // Not forced: a branch that isn't merged stays.
    if let Err(error) = crate::git::run(repo, &["branch", "-d", &worktree.branch], LIMIT).await {
        tracing::info!(branch = worktree.branch, error = format!("{error:#}"), "left a thread's empty branch");
    }
    Ok(())
}

/// Where a worktree waits to be deleted: beside Codync's worktrees (the same volume, so moving one there is a rename),
/// not among them.
fn trash_root() -> PathBuf {
    crate::service::data_dir().join("worktrees-trash")
}

/// Moves `dir` into [`trash_root`] and deletes it there in the background. What a host that stopped meanwhile left
/// there, the next start deletes ([`tidy`]).
async fn trash(dir: &Path) -> Result<()> {
    let root = trash_root();
    tokio::fs::create_dir_all(&root).await.context("making the trash folder")?;
    let to = root.join(uuid::Uuid::new_v4().to_string());
    tokio::fs::rename(dir, &to).await.with_context(|| format!("moving {} to the trash", dir.display()))?;
    empty(to);
    Ok(())
}

/// Deletes `folder` in the background, with no time limit.
fn empty(folder: PathBuf) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    runtime.spawn_blocking(move || {
        if let Err(error) = std::fs::remove_dir_all(&folder) {
            tracing::warn!(path = %folder.display(), error = format!("{error:#}"), "couldn't delete a removed worktree");
        }
    });
}

/// The worktree of task `id` of `tasks`, when the task is over and no work waits to follow it there: taken to be
/// looked over ([`settle_then`]), once. It reads as settling until that says what became of it.
pub(super) fn claim(tasks: &mut [Task], id: &str) -> Option<Worktree> {
    take(tasks, id, |left| left == Left::InUse)
}

/// At host start: the worktrees the last process kept (the user may have merged one since), or didn't finish
/// looking over, each with its task, taken to be looked over again as [`claim`] takes one.
pub(super) fn recheck(tasks: &mut [Task]) -> Vec<(String, Worktree)> {
    retake(tasks, |left| matches!(left, Left::Kept | Left::Settling | Left::Removing))
}

/// In the hourly look at a box (`sweep`): the worktrees kept, taken to be looked over again (one being looked over
/// now is that look's).
pub(super) fn kept(tasks: &mut [Task]) -> Vec<(String, Worktree)> {
    retake(tasks, |left| left == Left::Kept)
}

/// Whether `tasks` keep a worktree the user may still merge.
pub(super) fn any_kept(tasks: &[Task]) -> bool {
    tasks.iter().any(|i| i.worktree.as_ref().is_some_and(|w| w.left == Left::Kept))
}

fn retake(tasks: &mut [Task], again: impl Fn(Left) -> bool + Copy) -> Vec<(String, Worktree)> {
    let ids: Vec<String> =
        tasks.iter().filter(|i| i.worktree.as_ref().is_some_and(|w| again(w.left))).map(|i| i.id.clone()).collect();
    ids.into_iter().filter_map(|id| take(tasks, &id, again).map(|worktree| (id, worktree))).collect()
}

fn take(tasks: &mut [Task], id: &str, from: impl Fn(Left) -> bool) -> Option<Worktree> {
    let followed = tasks.iter().any(|i| i.status == Status::Waiting && i.after.as_deref() == Some(id));
    let task = tasks.iter_mut().find(|i| i.id == id && i.status.ended() && !followed)?;
    let worktree = task.worktree.as_mut().filter(|w| from(w.left))?;
    worktree.left = Left::Settling;
    Some(worktree.clone())
}

/// At host start, once every box was picked up: what the last process left in the trash is deleted, and the worktrees
/// no task knows any more (it was over long ago, or its bot is gone) go when their commits are merged.
pub(super) fn tidy(hub: &Arc<Hub>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    let hub = hub.clone();
    runtime.spawn(async move {
        empty_trash(&trash_root()).await;
        let mut removed = 0;
        let Ok(mut bots) = tokio::fs::read_dir(root()).await else { return };
        while let Ok(Some(bot)) = bots.next_entry().await {
            let name = bot.file_name().to_string_lossy().into_owned();
            let mut known = known(&super::tasks::load(&hub.store, &name));
            // Another computer's threads work in the ones made for them here (`remote_work::worktrees`).
            known.extend(crate::remote_work::worktrees::tasks_in(&hub, &name));
            removed += tidy_orphans(&hub, &bot.path(), &known).await;
        }
        if removed > 0 {
            let properties = serde_json::json!({"removed": removed}).as_object().cloned().unwrap_or_default();
            crate::analytics::capture(&hub, crate::analytics::Event::WorktreesTidied, properties);
        }
    });
}

/// Deletes in the background what a host that stopped left in the trash folder `root`.
async fn empty_trash(root: &Path) {
    let Ok(mut left) = tokio::fs::read_dir(root).await else { return };
    while let Ok(Some(entry)) = left.next_entry().await {
        empty(entry.path());
    }
}

/// The worktree folders `tasks` still use: each task's own, and the one it works in, named after the task it went
/// on from, which may be gone since.
fn known(tasks: &[Task]) -> HashSet<String> {
    let used = tasks.iter().filter_map(|i| i.worktree.as_ref()).filter_map(|w| Path::new(&w.path).file_name());
    tasks.iter().map(|i| i.id.clone()).chain(used.map(|name| name.to_string_lossy().into_owned())).collect()
}

/// The worktrees in a bot's folder of them, `dir`, whose task isn't one of `known`: each goes when its commits are
/// merged, as [`settle`] says, and one that is no checkout any more (its `.git` went) goes at once. How many went.
async fn tidy_orphans(hub: &Arc<Hub>, dir: &Path, known: &HashSet<String>) -> usize {
    let mut removed = 0;
    let Ok(mut tasks) = tokio::fs::read_dir(dir).await else { return 0 };
    while let Ok(Some(task)) = tasks.next_entry().await {
        if known.contains(&*task.file_name().to_string_lossy()) {
            continue;
        }
        let dir = task.path();
        match finish_cut_short(Some(hub), &dir).await {
            Ok(true) => {
                removed += 1;
                continue;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(path = %dir.display(), error = format!("{error:#}"), "couldn't remove what a cut short removal left");
                continue;
            }
        }
        let Ok(branch) = crate::git::run(&dir, &["symbolic-ref", "--short", "HEAD"], LIMIT).await else { continue };
        let path = dir.to_string_lossy().into_owned();
        // No base known: only its merged commits let it go.
        let orphan = Worktree { branch, cwd: path.clone(), path, base: String::new(), left: Left::Kept, source: None };
        let gone = settle(Some(hub), &orphan).await == Left::Removed;
        if gone {
            end_servers_in(hub, &orphan);
        }
        removed += usize::from(gone);
    }
    removed
}

/// A worktree that went takes the dev servers that ran in it along, the host's and what its thread left running
/// ([`super::leftovers`]): nothing keeps running out of a deleted folder.
pub(super) fn end_servers_in(hub: &Arc<Hub>, worktree: &Worktree) {
    let ended = hub.dev_servers.forget_folder(hub, Path::new(&worktree.path));
    if ended > 0 {
        tracing::info!(path = worktree.path, ended, "stopped the dev servers of a worktree that went");
    }
    end_leftovers(hub, worktree, super::leftovers::When::Removal);
}

/// Stops in the background what `worktree`'s thread left running there ([`super::leftovers`]).
fn end_leftovers(hub: &Arc<Hub>, worktree: &Worktree, when: super::leftovers::When) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    let (hub, dir) = (hub.clone(), PathBuf::from(&worktree.path));
    runtime.spawn(async move { super::leftovers::stop(Some(&hub), &dir, when).await });
}

/// The worktrees of `tasks` that are over and that nothing works in any more (`busy`: a thread's turn still runs),
/// each with its task: what a stopped task, or one whose follower never came, left behind.
pub(super) fn over(tasks: &mut [Task], busy: impl Fn(&str) -> bool) -> Vec<(String, Worktree)> {
    let idle = |task: &Task| {
        let thread = task.thread.as_deref();
        !thread.is_some_and(|thread| super::tasks::of_thread(tasks, thread).is_some() || busy(thread))
    };
    let ids: Vec<String> = tasks
        .iter()
        .filter(|i| i.status.ended() && i.worktree.as_ref().is_some_and(|w| w.left == Left::InUse) && idle(i))
        .map(|i| i.id.clone())
        .collect();
    ids.into_iter().filter_map(|id| claim(tasks, &id).map(|worktree| (id, worktree))).collect()
}

/// Takes the worktree of `bot`'s task `task`, found done with, to be removed. Under the box's lock, before its folder
/// is touched: a task reopened before this has it back (`InUse`), so it stays, and one reopened after sees `Removing`
/// and works in its folder.
fn claim_removal(hub: &Hub, bot: &str, task: &str) -> bool {
    let claimed = super::tasks::change(hub, bot, |tasks| {
        let worktree = tasks.iter_mut().find(|i| i.id == task).and_then(|i| i.worktree.as_mut());
        let Some(worktree) = worktree.filter(|w| w.left == Left::Settling) else { return Ok(false) };
        worktree.left = Left::Removing;
        Ok(true)
    });
    claimed.unwrap_or_else(|error| {
        tracing::warn!(task, error = format!("{error:#}"), "couldn't claim a worktree to remove: it stays");
        false
    })
}

/// Looks over the claimed `worktree` of `bot`'s task `task` (it goes when untouched) and notes what became of it,
/// then does `then`: what had to wait for where the work is. When the task just ended (`stop`:
/// `Some(When::TaskEnd)`) and its worktree stays, what its thread left running there stops ([`super::leftovers`]);
/// a later look (`None`) leaves it running. Without a runtime it stays as it is.
pub(super) fn settle_then(
    hub: &Arc<Hub>,
    bot: &str,
    task: &str,
    worktree: Worktree,
    stop: Option<super::leftovers::When>,
    then: impl FnOnce(&Arc<Hub>) + Send + 'static,
) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return then(hub) };
    let (hub, bot, task) = (hub.clone(), bot.to_owned(), task.to_owned());
    runtime.spawn(async move {
        // A host that stops here looks it over again when it starts (`recheck`).
        let left = settle_with(Some(&hub), &worktree, || claim_removal(&hub, &bot, &task)).await;
        if left == Left::InUse {
            return then(&hub);
        }
        if !left.there() {
            end_servers_in(&hub, &worktree);
        } else if let Some(when) = stop {
            end_leftovers(&hub, &worktree, when);
        }
        let noted = super::tasks::change(&hub, &bot, |tasks| {
            let Some(task) = tasks.iter_mut().find(|i| i.id == task) else { return Ok(()) };
            // Reopened meanwhile, it works in its folder: a removal that failed is tried again at the next host start.
            let elsewhere = left.there() && matches!(task.status, Status::Working | Status::NeedsYou);
            let looked_over = |w: &&mut Worktree| matches!(w.left, Left::Settling | Left::Removing);
            if let Some(w) = task.worktree.as_mut().filter(looked_over).filter(|_| !elsewhere) {
                w.left = left;
            }
            Ok(())
        });
        if let Err(error) = noted {
            tracing::warn!(task, error = format!("{error:#}"), "couldn't note what became of a worktree");
        }
        then(&hub);
    });
}

/// `tasks` leave their box (dropped, or their bot deleted): a worktree one still had goes if nothing was done in it,
/// and the dev servers that ran there with it (`hub`; none for a deleted bot, whose servers went with it).
pub(super) fn leave(hub: Option<&Arc<Hub>>, tasks: &[Task]) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
    for worktree in tasks.iter().filter_map(|i| i.worktree.clone()).filter(|w| w.left == Left::InUse) {
        let hub = hub.cloned();
        runtime.spawn(async move {
            if !settle(hub.as_deref(), &worktree).await.there()
                && let Some(hub) = hub
            {
                end_servers_in(&hub, &worktree);
            }
        });
    }
}

/// Thread `cfg` starts on its task: the worktree it works in, when it gets one (made now, or the one the task has
/// from before). None: it works in the bot's folder; so it does when git fails.
pub async fn enter(hub: &Arc<Hub>, cfg: &BotConfig) -> Option<Worktree> {
    let bot = cfg.thread_of.as_deref()?;
    let task = super::task_of(&hub.store, cfg).filter(|i| i.place == Place::Worktree && !i.began)?;
    let worktree = match task.worktree.filter(usable) {
        Some(worktree) => worktree,
        None => match create(&cfg.cwd, bot, &task.id, &task.title).await {
            Ok(worktree) => {
                super::fill::fill(hub, bot, &cfg.cwd, &worktree).await;
                worktree
            }
            Err(error) => {
                tracing::warn!(thread = %cfg.id, error = format!("{error:#}"), "no worktree: it works in the bot's folder");
                super::update(hub, cfg, "its missing worktree", |task| task.place = Place::NoWorktree);
                return None;
            }
        },
    };
    let worktree = Worktree { left: Left::InUse, ..worktree };
    super::update(hub, cfg, "its worktree", |task| task.worktree = Some(worktree.clone()));
    Some(worktree)
}
