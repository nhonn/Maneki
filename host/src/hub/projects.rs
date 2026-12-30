//! A bot's projects: the user's folders it sends work to, the first its default (`BotConfig::projects`). The bot
//! itself always lives in its own folder (`cwd`); whatever sets `cwd` to another folder (an older app's folder picker,
//! a managing bot's `folder`, an import) puts that folder first among its projects instead.

mod migrate;
mod unstamp;

pub(crate) use migrate::migrate;
pub(crate) use unstamp::unstamp_shared_memory;

use super::Hub;
use crate::analytics::{self, Event};
use crate::store::BotConfig;
use anyhow::{Result, anyhow, ensure};
use serde_json::json;
use std::path::{Component, Path};

/// Whether `cfg` is a bot that has projects: not a group, a thread, or the box of threads without a bot (which works
/// in the user's home folder on purpose).
fn has_projects(cfg: &BotConfig) -> bool {
    !(cfg.is_group() || cfg.is_thread() || cfg.plain)
}

/// A `cwd` that isn't the bot's own folder becomes its first project, and `cwd` empty, which `workspace::prepare`
/// fills with the bot's own folder.
pub(crate) fn adopt_cwd(cfg: &mut BotConfig) {
    if !has_projects(cfg) || cfg.cwd.is_empty() || Path::new(&cfg.cwd) == crate::agent::workspace::path(&cfg.id) {
        return;
    }
    let folder = std::mem::take(&mut cfg.cwd);
    cfg.projects.insert(0, folder);
}

/// Makes `cfg`'s projects ready to save over `before` (none: a new bot): a new `cwd` taken in as the first, no two
/// alike, each new one an absolute folder that exists. One saved before whose folder went since stays: an older app
/// can't take it off.
pub(super) fn settle(cfg: &mut BotConfig, before: Option<&BotConfig>) -> Result<()> {
    if before.is_none_or(|b| b.cwd != cfg.cwd) {
        adopt_cwd(cfg);
    }
    if !has_projects(cfg) {
        cfg.projects.clear();
        cfg.shared_folders.clear();
        return Ok(());
    }
    dedupe(&mut cfg.projects);
    for project in &cfg.projects {
        if !before.is_some_and(|b| b.projects.contains(project)) {
            check(project)?;
        }
    }
    shared_folders(cfg)
}

/// Keeps `cfg`'s shared folders to its projects (an older app that takes a project off sends none: its list goes
/// with it), each project's names once as [`shared_folder_name`] writes them, and refuses a name it refuses.
fn shared_folders(cfg: &mut BotConfig) -> Result<()> {
    let projects = &cfg.projects;
    cfg.shared_folders.retain(|project, _| projects.contains(project));
    for names in cfg.shared_folders.values_mut() {
        *names = names
            .iter()
            .map(|name| {
                shared_folder_name(name)
                    .ok_or_else(|| anyhow!("a shared folder is a folder inside its project, like node_modules: {name}"))
            })
            .collect::<Result<_>>()?;
        dedupe(names);
    }
    cfg.shared_folders.retain(|_, names| !names.is_empty());
    Ok(())
}

/// A shared folder's name (or a `.worktreeinclude` line) as the host keeps it: a plain path inside its project
/// (`node_modules`, `.cache/pip`), `/`-separated, without `./` or a trailing slash. None for nothing, an absolute
/// path or one with `..`.
pub(crate) fn shared_folder_name(typed: &str) -> Option<String> {
    let parts: Vec<_> = Path::new(typed.trim()).components().filter(|part| *part != Component::CurDir).collect();
    let plain = !parts.is_empty() && parts.iter().all(|part| matches!(part, Component::Normal(_)));
    plain.then(|| parts.iter().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

/// Each project once, where it first is.
fn dedupe(projects: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    projects.retain(|p| seen.insert(p.clone()));
}

/// A project the user adds: the full path of a folder that exists.
fn check(project: &str) -> Result<()> {
    ensure!(Path::new(project).is_absolute(), "Enter the full path of a folder.");
    ensure!(crate::agent::workspace::is_existing_folder(project), "There's no folder {project} on this computer.");
    Ok(())
}

/// `bot_project_added` / `bot_project_removed` for a save that took `before` to `after`: how many, never which.
pub(super) fn changed(hub: &Hub, before: &[String], after: &[String]) {
    let added = after.iter().filter(|p| !before.contains(p)).count();
    let removed = before.iter().filter(|p| !after.contains(p)).count();
    for (event, count) in [(Event::BotProjectAdded, added), (Event::BotProjectRemoved, removed)] {
        if count > 0 {
            analytics::capture(hub, event, json!({"count": count}).as_object().cloned().unwrap_or_default());
        }
    }
}
