//! The bot that leads each department: a department with bots always has one. The user picks it; where they haven't, or
//! the one they picked left, the host does. It is told so in its instructions (`chat::context`).

use super::chart::Chart;
use super::placement;
use crate::LockExt;
use crate::hub::Hub;
use anyhow::{Result, ensure};
use std::collections::HashMap;

/// Gives each department of a bot here a lead when it has none, or its lead is a bot of this computer that isn't there
/// any more: the starred lead bot if it is there, else the oldest. A lead on another computer is that computer's to
/// replace.
pub fn fill(hub: &Hub) -> Result<()> {
    if !super::may_edit(hub) {
        return Ok(());
    }
    let _g = hub.emit_lock.locked();
    let mut chart = Chart::load(&hub.store)?;
    let mut there: HashMap<String, Vec<_>> = HashMap::new();
    for (department, bot) in placement::bots(&hub.store, &chart)? {
        there.entry(department).or_default().push(bot);
    }
    let mut seats: Vec<(String, Option<String>)> = Vec::new();
    for department in chart.organizations().into_iter().flat_map(|o| chart.departments(&o.id)) {
        let bots = there.get(&department.id).map(Vec::as_slice).unwrap_or_default();
        let vacant = match &department.lead {
            None => !bots.is_empty(),
            Some(lead) => !bots.iter().any(|b| b.id == *lead) && hub.store.bot(lead)?.is_some(),
        };
        if vacant {
            let next = bots.iter().find(|b| b.lead).or(bots.first());
            seats.push((department.id.clone(), next.map(|b| b.id.clone())));
        }
    }
    if seats.is_empty() {
        return Ok(());
    }
    for (department, lead) in seats {
        chart.get_mut(&department)?.set_lead(lead);
    }
    chart.save(&hub.store)
}

/// The user makes `bot`, here or on another computer, the lead of `department`.
pub fn set(hub: &Hub, department: &str, bot: &str) -> Result<()> {
    let elsewhere = super::elsewhere(hub);
    super::edit(hub, |chart| {
        let here = placement::bots(&hub.store, chart)?.into_iter().any(|(at, b)| at == department && b.id == bot);
        let there = elsewhere
            .iter()
            .any(|b| b.uid.as_deref() == Some(bot) && chart.place(b.department.as_deref()) == department);
        ensure!(here || there, "A department's lead is one of its bots.");
        chart.get_mut(department)?.set_lead(Some(bot.to_owned()));
        Ok(())
    })
}
