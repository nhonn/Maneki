//! What passes between organizations: nothing. Bots of one organization find, message and answer each other; to a bot
//! of another one is unknown. The user, coding agents' own sessions and outside apps stand outside organizations.

use super::chart::Chart;
use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use anyhow::{Result, ensure};
use maneki_network::{Address, Agent, AgentKind};

/// The organization bot `cfg` is in: a thread's or a group chat's is its bot's.
pub fn organization_of(store: &Store, chart: &Chart, cfg: &BotConfig) -> Result<String> {
    let owner = if cfg.thread_of.is_some() { store.bot(cfg.owner())?.map(|row| row.config) } else { None };
    let department = owner.as_ref().unwrap_or(cfg).department.as_deref();
    Ok(chart.organization_of(department).id.clone())
}

/// Whether `a` and `b`, bots here, are in one organization.
pub fn together(store: &Store, a: &BotConfig, b: &BotConfig) -> Result<bool> {
    let chart = Chart::load(store)?;
    Ok(organization_of(store, &chart, a)? == organization_of(store, &chart, b)?)
}

/// Whether `a` and `b`, bots here, are in one department.
pub fn same_department(store: &Store, a: &BotConfig, b: &BotConfig) -> Result<bool> {
    let chart = Chart::load(store)?;
    Ok(chart.place(a.department.as_deref()) == chart.place(b.department.as_deref()))
}

/// Refuses what `from` sends `to` across organizations, whatever the access rules say.
pub fn check(hub: &Hub, from: &BotConfig, to: &BotConfig) -> Result<()> {
    ensure!(together(&hub.store, from, to)?, "{} is in another organization: bots message within their own", to.name);
    Ok(())
}

/// Whether a bot of organization `organization` and `agent` of another computer may reach each other. An agent that is
/// no bot is no organization's; a bot of a computer from before departments counts as the first organization's.
pub fn reaches(chart: &Chart, organization: &str, agent: &Agent) -> bool {
    let theirs = agent.department.as_deref().or(Some(super::chart::GENERAL));
    agent.kind != AgentKind::Codync || chart.organization_of(theirs).id == organization
}

/// Refuses a letter between bot `cfg` here and the agent at `address` in `network`, as its computer last offered it,
/// when they are bots of two organizations.
pub fn check_elsewhere(hub: &Hub, cfg: &BotConfig, network: &str, address: &Address) -> Result<()> {
    let peers = hub.network.slot(Some(network))?.node.directory();
    let agent = peers.into_iter().find(|p| p.name == address.computer);
    let Some(agent) = agent.and_then(|p| p.agents.into_iter().find(|a| a.id == address.agent)) else { return Ok(()) };
    let chart = Chart::load(&hub.store)?;
    let ours = organization_of(&hub.store, &chart, cfg)?;
    ensure!(reaches(&chart, &ours, &agent), "{address} is in another organization: bots message within their own");
    Ok(())
}
