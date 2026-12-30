//! Which department each of this computer's bots and groups is in, and so what is shared with it.

use super::chart::{Chart, GENERAL, Unit, UnitKind};
use super::share::{self, Shares};
use crate::LockExt;
use crate::agent::bot::Cmd;
use crate::chat::memory;
use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use anyhow::{Context, Result, bail, ensure};

/// Whether `cfg` is a bot or a group of the roster: a thread and a group chat are their bot's, two bots' conversation
/// theirs, and the box of threads without a bot nobody's.
fn is_filed(cfg: &BotConfig) -> bool {
    !cfg.plain && cfg.conversation.is_none() && !cfg.is_thread() && !crate::store::is_side_id(&cfg.id)
}

/// Files `cfg`, about to be saved over `before`: in the department it asks for, by its id or (an app that knows
/// sections alone, an import) by its name; else where it was; a new one where its maker is, a new group where its first
/// member is. Under `emit_lock`.
pub fn settle(store: &Store, cfg: &mut BotConfig, before: Option<&BotConfig>) -> Result<()> {
    if !is_filed(cfg) {
        return Ok(());
    }
    let mut chart = Chart::load(store)?;
    let was = before.and_then(|b| b.department.as_deref());
    let asked = cfg.department.as_deref().filter(|asked| Some(*asked) != was).map(str::to_owned);
    let named = cfg.section.as_deref().map(str::trim).filter(|name| !name.is_empty());
    if let Some(asked) = asked {
        ensure!(chart.department(&asked).is_some(), "That department is gone.");
        cfg.department = Some(asked);
    } else if cfg.section != before.and_then(|b| b.section.clone()) {
        cfg.department = Some(match named {
            Some(name) => {
                let organization = chart.organization_of(was.or(cfg.department.as_deref())).id.clone();
                called(&mut chart, store, &organization, name)?
            }
            None => chart.place(Some(GENERAL)).to_owned(),
        });
    } else if before.is_none() {
        let from = cfg.created_by.as_ref().or_else(|| cfg.members.first().filter(|_| cfg.is_group()));
        let from = from.map(|id| store.bot(id)).transpose()?.flatten();
        cfg.department = from.and_then(|row| row.config.department);
    }
    file(cfg, &chart, &share::load(store)?);
    check_groups(store, &chart, cfg)
}

/// The department of `organization` called `name`, made when there is none.
fn called(chart: &mut Chart, store: &Store, organization: &str, name: &str) -> Result<String> {
    let there = chart.labelled(organization, name).map(|(department, _)| department);
    if let Some(department) = there.or_else(|| chart.named(organization, name)) {
        return Ok(department.id.clone());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let parent = Some(organization.to_owned());
    let mut unit = Unit::new(id.clone(), UnitKind::Department, parent, name.to_owned(), "");
    unit.position = chart.departments(organization).last().map_or(0, |d| d.position + 1);
    chart.add(unit);
    chart.save(store)?;
    Ok(id)
}

/// Puts `cfg` where the chart has its department now, with what is shared there. Whether that changed it.
fn file(cfg: &mut BotConfig, chart: &Chart, shares: &Shares) -> bool {
    let at = chart.place(cfg.department.as_deref());
    // One department alone is no section: an app that knows sections alone lists its bots plainly.
    let name = chart.department(at).filter(|_| chart.has_several()).map(|d| chart.label(d));
    let organization = chart.organization_of(Some(at));
    let shared = if cfg.is_group() { share::Shared::default() } else { shares.of(&organization.id, at) };
    let changed = cfg.department.as_deref() != Some(at) || cfg.section != name || cfg.shared != shared;
    cfg.department = Some(at.to_owned());
    (cfg.section, cfg.shared) = (name, shared);
    changed
}

/// A group has bots of one organization, also after one of them, or the group, moved.
fn check_groups(store: &Store, chart: &Chart, cfg: &BotConfig) -> Result<()> {
    let home = |department: Option<&str>| chart.organization_of(department).id.clone();
    let own = home(cfg.department.as_deref());
    if cfg.is_group() {
        for member in &cfg.members {
            let Some(member) = store.bot(member)? else { continue };
            ensure!(home(member.config.department.as_deref()) == own, "A group has bots of one organization.");
        }
        return Ok(());
    }
    for group in store.bots()?.into_iter().filter(|r| !r.deleted && is_filed(&r.config) && r.config.is_group()) {
        if group.config.members.contains(&cfg.id) && home(group.config.department.as_deref()) != own {
            bail!(
                "It is in the group \"{}\" of another organization. Take it out of that group first.",
                group.config.name
            );
        }
    }
    Ok(())
}

/// Files every bot and group here by the chart and the shares as they are, and saves those that changed: them,
/// each with whether that took it to another organization.
pub fn file_all(hub: &Hub) -> Result<Vec<(BotConfig, bool)>> {
    let _g = hub.emit_lock.locked();
    let (chart, shares) = (Chart::load(&hub.store)?, share::load(&hub.store)?);
    let rows = hub.store.bots()?.into_iter().filter(|row| !row.deleted && is_filed(&row.config));
    let moved: Vec<(BotConfig, bool)> = rows
        .filter_map(|mut row| {
            let before = memory::organization_layer(&row.config);
            let changed = file(&mut row.config, &chart, &shares);
            let elsewhere = memory::organization_layer(&row.config) != before;
            changed.then_some((row.config, elsewhere))
        })
        .collect();
    hub.store.save_bots(&moved.iter().map(|(cfg, _)| cfg.clone()).collect::<Vec<_>>())?;
    Ok(moved)
}

/// [`file_all`] while the bots run: each one's sessions hear of what changed.
pub fn refile(hub: &Hub) -> Result<()> {
    for (cfg, elsewhere) in &file_all(hub)? {
        if !cfg.is_group() {
            if *elsewhere {
                memory::organization_moved(hub, cfg);
            }
            crate::chat::work::bot_changed(hub, cfg);
            crate::chat::group::chats::follow(hub, cfg);
            // One whose actor hasn't started reads the saved row.
            if hub.has_actor(&cfg.id) {
                hub.send_cmd(&cfg.id, Cmd::Reconfigure(Box::new(cfg.clone()))).context("a bot stopped")?;
            }
        }
        hub.emit_bot(&cfg.id);
    }
    Ok(())
}

/// The bots here that others see, each with its department, oldest first.
pub fn bots(store: &Store, chart: &Chart) -> Result<Vec<(String, BotConfig)>> {
    let mut bots = crate::chat::team::visible_bots(store)?;
    bots.retain(is_filed);
    bots.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    Ok(bots.into_iter().map(|cfg| (chart.place(cfg.department.as_deref()).to_owned(), cfg)).collect())
}
