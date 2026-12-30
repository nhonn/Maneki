//! Git worktrees this computer made for another computer's threads (the `worktree` op): made from a granted folder
//! with the same code as a local thread's (`chat::work::worktree`), under Codync's worktrees folder, and looked over
//! the same way when the thread ends (gone when untouched, kept with its branch otherwise). Each is remembered with
//! the bot it was made for, whose grant covers it while it still covers the folder it was made from.

use super::grants::Grant;
use super::jobs::Owner;
use crate::LockExt;
use crate::chat::work::{self, Worktree};
use crate::hub::Hub;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;

const KV: &str = "remote_worktrees";
/// Worktrees kept for one bot at once.
const MAX_PER_BOT: usize = 50;

static CHANGING: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct Made {
    computer_id: String,
    bot: String,
    /// The id its worktrees' folder is named by here (`worktrees/<space>/<task>`).
    space: String,
    worktree: Worktree,
}

impl Made {
    fn is_of(&self, owner: &Owner) -> bool {
        self.computer_id == owner.computer_id && self.bot == owner.bot
    }

    /// Its folder is still here (Codync's sweep removes a kept one once its commits are merged).
    fn is_here(&self) -> bool {
        Path::new(&self.worktree.path).is_dir()
    }
}

fn all(hub: &Hub) -> Vec<Made> {
    hub.store.kv_get_json(KV).unwrap_or_default()
}

fn save(hub: &Hub, made: &[Made]) -> Result<()> {
    hub.store.kv_set_json(KV, &made)
}

/// The worktrees made for `owner` from a folder `grant` still holds: its grant covers them too, each as far as the
/// broadest granted folder holding its source reaches in the repository (a grant of `/repo/web` covers
/// `<worktree>/web`, not the whole checkout; with `/repo` granted too, the whole of it).
pub fn covered(hub: &Hub, owner: &Owner, grant: &Grant) -> Vec<String> {
    all(hub)
        .into_iter()
        .filter(|m| m.is_of(owner) && m.is_here())
        .filter_map(|m| {
            let source = m.worktree.source.as_deref()?;
            reach(&m.worktree, source, broadest(&grant.folders, source)?)
        })
        .collect()
}

/// The broadest of `folders` that holds `source` (granted `/repo/web` and `/repo`, the whole repository counts).
fn broadest<'a>(folders: &'a [String], source: &str) -> Option<&'a str> {
    folders
        .iter()
        .filter(|f| Path::new(source).starts_with(f))
        .min_by_key(|f| Path::new(f).components().count())
        .map(String::as_str)
}

/// The part of `worktree` (made of `source`) that granted `folder` stands for: the whole of it when the folder holds
/// the repository's top, else the same place under its top.
fn reach(worktree: &Worktree, source: &str, folder: &str) -> Option<String> {
    let path = Path::new(&worktree.path);
    let below = Path::new(&worktree.cwd).strip_prefix(path).ok()?;
    let top = Path::new(source).ancestors().nth(below.components().count())?;
    match Path::new(folder).strip_prefix(top) {
        Ok(inner) if !inner.as_os_str().is_empty() => Some(path.join(inner).to_string_lossy().into_owned()),
        _ => Some(worktree.path.clone()),
    }
}

/// The task ids of the worktrees made here for other computers' threads still working in them, by the folder they
/// are in: Codync's own sweep of worktrees no local task knows leaves them alone (a kept one it looks over as its own).
pub fn tasks_in(hub: &Hub, space: &str) -> Vec<String> {
    all(hub)
        .into_iter()
        .filter(|m| m.space == space && m.worktree.left == work::Left::InUse)
        .filter_map(|m| Path::new(&m.worktree.path).file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect()
}

/// `worktree {action: "add", path, task, title}`: a worktree of the repository `path` (inside the grant) is in, for
/// the caller's thread `task`. `{action: "settle", path}`: its thread ended; it goes when untouched.
pub async fn op(hub: &Hub, owner: &Owner, inside: Option<String>, args: &Value) -> Result<Value> {
    match args["action"].as_str() {
        Some("add") => add(hub, owner, &inside.context("`path` is required")?, args).await,
        Some("settle") => settle(hub, owner, args["path"].as_str().context("`path` is required")?).await,
        _ => anyhow::bail!("`action` is add or settle"),
    }
}

async fn add(hub: &Hub, owner: &Owner, folder: &str, args: &Value) -> Result<Value> {
    let task = args["task"].as_str().context("`task` is required")?;
    uuid::Uuid::parse_str(task).context("`task` is the thread's task id")?;
    let title = args["title"].as_str().unwrap_or("work");
    let space = {
        let made = all(hub);
        anyhow::ensure!(
            made.iter().filter(|m| m.is_of(owner) && m.is_here()).count() < MAX_PER_BOT,
            "{MAX_PER_BOT} worktrees made for this bot are still here: let their threads end first"
        );
        made.iter().find(|m| m.is_of(owner)).map_or_else(|| uuid::Uuid::new_v4().to_string(), |m| m.space.clone())
    };
    let worktree = work::create_worktree(folder, &space, task, title).await?;
    {
        let _one = CHANGING.locked();
        let mut made = all(hub);
        // Those whose folders the sweep removed are forgotten, so they never count against the limit.
        made.retain(Made::is_here);
        made.push(Made {
            computer_id: owner.computer_id.clone(),
            bot: owner.bot.clone(),
            space,
            worktree: worktree.clone(),
        });
        save(hub, &made)?;
    }
    Ok(json!({"path": worktree.path, "cwd": worktree.cwd, "branch": worktree.branch}))
}

async fn settle(hub: &Hub, owner: &Owner, path: &str) -> Result<Value> {
    let found = all(hub).into_iter().find(|m| m.is_of(owner) && m.worktree.path == path);
    // Already looked over (a retry whose first answer was lost): nothing is left of it here.
    let Some(made) = found else { return Ok(json!({"left": work::Left::Gone})) };
    let left = work::settle_worktree(Some(hub), &made.worktree).await;
    let _one = CHANGING.locked();
    let mut made = all(hub);
    // A kept one stays covered by the grant, for the bot to go on with, until the sweep finds its commits merged.
    made.retain(|m| !(m.is_of(owner) && m.worktree.path == path) || left == work::Left::Kept);
    for m in made.iter_mut().filter(|m| m.is_of(owner) && m.worktree.path == path) {
        m.worktree.left = left;
    }
    save(hub, &made)?;
    Ok(json!({"left": left}))
}
