//! Organizations and departments. Every bot is in one department, and every department in one organization, so a bot
//! is never on its own ([`placement`]). Resources belong to an organization, a department or a bot; a bot has all three
//! together, worked out whenever it moves or a share changes ([`share`]). One bot leads each department ([`lead`]).
//!
//! The chart ([`chart`]) is one across the user's computers; bots, shares, paths and logins stay each computer's own.
//! Between organizations nothing passes in Codync: no messages, no shared memory, no shares ([`boundary`]). Files on
//! disk aren't fenced off: that is the Sandbox setting's.

pub mod boundary;
pub mod brief;
mod change;
pub mod chart;
mod lead;
mod migrate;
mod placement;
pub mod share;
mod text;
pub mod tools;
mod view;

pub use change::{call, rename_named};
pub use chart::{Chart, Unit};
pub use migrate::run as migrate;
pub use placement::settle;
pub use view::{elsewhere, view};

use crate::LockExt;
use crate::hub::Hub;
use anyhow::Result;

/// Changes the chart and brings along all that hangs on it.
fn edit<T>(hub: &Hub, change: impl FnOnce(&mut Chart) -> Result<T>) -> Result<T> {
    let made = {
        let _g = hub.emit_lock.locked();
        let mut chart = Chart::load(&hub.store)?;
        let made = change(&mut chart)?;
        chart.save(&hub.store)?;
        made
    };
    changed(hub);
    Ok(made)
}

/// The chart, a share or a bot's place changed: the bots here are filed again, each department has a lead, and the
/// apps and the other computers hear.
pub fn changed(hub: &Hub) {
    if let Err(error) = placement::refile(hub) {
        tracing::warn!(error = format!("{error:#}"), "couldn't file the bots by the changed organization chart");
        crate::analytics::organization_failed(hub, crate::analytics::OrganizationStage::File);
    }
    moved(hub);
}

/// A bot came, went, or moved to another department.
pub fn moved(hub: &Hub) {
    if let Err(error) = lead::fill(hub) {
        tracing::warn!(error = format!("{error:#}"), "couldn't give each department a lead");
        crate::analytics::organization_failed(hub, crate::analytics::OrganizationStage::File);
    }
    crate::network::publish(hub);
    emit(hub);
}

/// The `organization` event: what the stream's hello carries too.
pub fn emit(hub: &Hub) {
    hub.send_event(serde_json::json!({"type": "organization", "organization": view(hub)}));
}

/// What the other computers of the user's networks have changed in the chart later than this one. A cloud computer's
/// provider can use whatever it can, so what one says of the chart, which moves bots and reaches their instructions,
/// isn't taken.
pub fn hear(hub: &Hub) {
    let theirs: Vec<Vec<Unit>> = (hub.network.slots().iter())
        .flat_map(|slot| slot.node.directory())
        .filter(|peer| !peer.me && peer.cloud.is_none())
        .filter_map(|peer| peer.chart)
        // A unit from a newer version that doesn't read is left out, not the whole chart.
        .map(|chart| match chart {
            serde_json::Value::Array(units) => {
                units.into_iter().filter_map(|u| serde_json::from_value(u).ok()).collect()
            }
            _ => Vec::new(),
        })
        .collect();
    if theirs.is_empty() {
        return emit(hub);
    }
    let merged = {
        let _g = hub.emit_lock.locked();
        Chart::load(&hub.store).and_then(|mut chart| {
            let mut merged = false;
            for units in theirs {
                merged |= chart.merge(units);
            }
            if merged {
                chart.save(&hub.store)?;
            }
            Ok(merged)
        })
    };
    match merged {
        Ok(true) => changed(hub),
        Ok(false) => emit(hub),
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't take over the other computers' organization chart");
            crate::analytics::organization_failed(hub, crate::analytics::OrganizationStage::Merge);
        }
    }
}

/// Whether the chart is changed here: not on a cloud computer in a network, whose changes the others don't take.
pub fn may_edit(hub: &Hub) -> bool {
    !(crate::remote::managed::is_managed(&hub.store) && crate::network::joined(&hub.store))
}
