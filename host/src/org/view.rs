//! The chart as the apps get it.

use super::chart::Chart;
use super::share;
use crate::hub::Hub;
use codync_network::AgentKind;
use serde::Serialize;
use serde_json::{Value, json};

/// A bot of another computer in the user's networks.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Elsewhere {
    /// Its id there; none from a computer before departments.
    pub uid: Option<String>,
    pub name: String,
    pub about: String,
    /// As that computer files it; none from a computer before departments.
    pub department: Option<String>,
    pub computer: String,
    pub address: String,
    pub online: bool,
}

/// The other computers' bots, each once where two networks have it.
pub fn elsewhere(hub: &Hub) -> Vec<Elsewhere> {
    let mut bots: Vec<Elsewhere> = Vec::new();
    for slot in hub.network.slots() {
        for peer in slot.node.directory().into_iter().filter(|peer| !peer.me) {
            for agent in peer.agents.into_iter().filter(|agent| agent.kind == AgentKind::Codync) {
                if agent.uid.is_some() && bots.iter().any(|b| b.uid == agent.uid) {
                    continue;
                }
                bots.push(Elsewhere {
                    address: format!("{}@{}", agent.id, peer.name),
                    uid: agent.uid,
                    name: agent.name,
                    about: agent.about,
                    department: agent.department,
                    computer: peer.name.clone(),
                    online: peer.online,
                });
            }
        }
    }
    bots
}

/// The `organization` event and the stream's hello: every organization and department in order (`units`), what this
/// computer shares with them (`shares`), the bots of the other computers in the networks (`elsewhere`), filed where
/// this chart has them, and whether it can be changed here (`editable`).
pub fn view(hub: &Hub) -> Value {
    let read = Chart::load(&hub.store).and_then(|chart| Ok((chart, share::load(&hub.store)?)));
    let (chart, shares) = match read {
        Ok(read) => read,
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't read the organization chart");
            return Value::Null;
        }
    };
    let mut units = Vec::new();
    for organization in chart.organizations() {
        units.push(organization);
        units.extend(chart.departments(&organization.id));
    }
    let mut elsewhere = elsewhere(hub);
    for bot in &mut elsewhere {
        bot.department = Some(chart.place(bot.department.as_deref()).to_owned());
    }
    json!({"units": units, "shares": shares.all(), "elsewhere": elsewhere, "editable": super::may_edit(hub)})
}
