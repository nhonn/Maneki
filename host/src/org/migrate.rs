//! The first start with departments: each roster section becomes a department of the first organization, and a bot
//! without one is in General. A bot keeps the connectors and skills it has as its own.

use super::chart::{Chart, FIRST_ORGANIZATION, GENERAL, Unit, UnitKind};
use super::placement;
use crate::LockExt;
use crate::analytics::{self, Event};
use crate::hub::Hub;
use anyhow::Result;
use serde_json::Map;

/// Before the bots' actors start.
pub fn run(hub: &Hub) {
    if !Chart::is_saved(&hub.store) {
        match sections(hub) {
            Ok(0) => {}
            Ok(departments) => {
                let properties = Map::from_iter([("departments".to_owned(), departments.into())]);
                analytics::capture(hub, Event::OrganizationMigrated, properties);
            }
            Err(error) => {
                tracing::error!(error = format!("{error:#}"), "couldn't make departments from the sections");
                analytics::organization_failed(hub, analytics::OrganizationStage::Migrate);
            }
        }
    }
    // Also what a host stopped halfway left: every start files the bots by the chart as it is.
    // Their threads take it from them as they start (`chat::work::restore`).
    if let Err(error) = placement::file_all(hub).and_then(|_| super::lead::fill(hub)) {
        tracing::error!(error = format!("{error:#}"), "couldn't file the bots by the organization chart");
        analytics::organization_failed(hub, analytics::OrganizationStage::File);
    }
}

/// Makes the departments and files the bots there. How many departments came of sections.
fn sections(hub: &Hub) -> Result<usize> {
    let _g = hub.emit_lock.locked();
    let mut chart = Chart::first();
    let mut rows = hub.store.bots()?;
    rows.retain(|row| !row.deleted && row.config.section.is_some());
    rows.sort_by_key(|row| (row.config.position, row.config.created_at));
    let mut filed = Vec::new();
    let mut made = 0;
    for row in rows {
        let mut cfg = row.config;
        let name = cfg.section.clone().unwrap_or_default();
        let id = if let Some(department) = chart.named(FIRST_ORGANIZATION, &name) {
            department.id.clone()
        } else {
            made += 1;
            // Named after the section, so another computer's section of that name is the same department.
            let id =
                format!("section-{}", &crate::update::release::sha256(name.trim().to_lowercase().as_bytes())[..16]);
            let parent = Some(FIRST_ORGANIZATION.to_owned());
            let by = hub.host_id.as_str();
            let unit = Unit::new(id.clone(), UnitKind::Department, parent, name, by);
            chart.made_by_host(Unit { position: made, ..unit });
            id
        };
        cfg.department = Some(id);
        filed.push(cfg);
    }
    debug_assert!(chart.department(GENERAL).is_some(), "the first chart has General");
    // The bots first: one the host stops halfway through still has its section to file it by.
    hub.store.save_bots(&filed)?;
    chart.save(&hub.store)?;
    Ok(usize::try_from(made)?)
}
