//! Who offers what: the last word from every other computer, and finding an agent by name.

use super::{Inner, locked};
use crate::roster::Role;
use crate::types::{Address, Peer};
use crate::wire::{Agent, CloudMember, Edition, Offer};
use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;
use serde_json::Value;

/// What a computer offered when it last answered, and whether the last try got through.
#[derive(Default)]
pub(super) struct Seen {
    agents: Vec<Agent>,
    /// The app's chart, as that computer has it.
    chart: Option<Value>,
    /// Which of its offers these are, when it said.
    edition: Option<Edition>,
    /// It made an offer, if only of no agents.
    offered: bool,
    answered: bool,
}

impl Seen {
    /// Whether what is kept comes after `offer`, of the same start of that computer.
    fn newer_than(&self, offer: &Offer) -> bool {
        self.edition.as_ref().zip(offer.edition.as_ref()).is_some_and(|(k, o)| k.run == o.run && k.count > o.count)
    }
}

/// The computer name an address uses for this one before it is in a network.
const LOCAL: &str = "local";
/// What another computer's offer may hold before the rest is left out: these show in every app
/// and in agents' prompts.
const MAX_AGENTS: usize = 200;
const MAX_AGENT_NAME: usize = 80;
const MAX_ABOUT: usize = 1024;

/// Whether `name` can be a provider's: a short name, as a warning puts it in a sentence.
fn is_provider_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_alphanumeric() || " .-&".contains(c))
}

/// Another computer's agents within bounds: the first [`MAX_AGENTS`] with an id a letter can
/// carry ([`wire::MAX_ADDRESS`](crate::wire::MAX_ADDRESS)), their names and descriptions cut to length.
fn bounded(agents: Vec<Agent>) -> Vec<Agent> {
    let cut = |text: &mut String, max: usize| {
        if text.len() > max {
            let end = (0..=max).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
            text.truncate(end);
        }
    };
    agents
        .into_iter()
        .filter(|a| !a.id.is_empty() && a.id.len() <= crate::wire::MAX_ADDRESS)
        .take(MAX_AGENTS)
        .map(|mut a| {
            cut(&mut a.name, MAX_AGENT_NAME);
            cut(&mut a.about, MAX_ABOUT);
            a.uid = a.uid.filter(|id| id.len() <= crate::wire::MAX_ID);
            a.department = a.department.filter(|id| id.len() <= crate::wire::MAX_ID);
            a
        })
        .collect()
}

impl Inner {
    /// Notes that `id` answered with `offer`, or (`None`) that it didn't. An offer older than the one kept (two hellos
    /// at once can arrive the other way round) says only that it answers.
    pub(super) fn saw(&self, id: EndpointId, offer: Option<Offer>) {
        let learned = offer.as_ref().is_some_and(|o| self.heard_clouds(id, &o.clouds));
        let mut seen = locked(&self.seen);
        let heard = seen.entry(id).or_default();
        let answered = offer.is_some();
        let turned = std::mem::replace(&mut heard.answered, answered) != answered;
        let mut changed = learned || turned;
        if let Some(offer) = offer.filter(|o| !heard.newer_than(o)) {
            let agents = bounded(offer.agents);
            let chart = offer.chart.filter(|chart| chart.to_string().len() <= crate::wire::MAX_CHART);
            changed |= heard.agents != agents || heard.chart != chart;
            heard.agents = agents;
            heard.chart = chart;
            heard.edition = offer.edition;
            heard.offered = true;
        }
        drop(seen);
        if changed {
            self.changed.send_replace(());
        }
    }

    /// Takes in which members `from` says are cloud computers; true when that taught this one something. Being one is
    /// only ever added: it makes a member trusted less, so a wrong word costs a warning, never hides one. A cloud
    /// computer is heard about itself alone, and never on who runs it.
    fn heard_clouds(&self, from: EndpointId, said: &[CloudMember]) -> bool {
        let Some(roster) = locked(&self.roster).clone() else { return false };
        let mut clouds = locked(&self.clouds);
        let itself = clouds.contains_key(&from) || said.iter().any(|c| c.id == from);
        let mut learned = false;
        for c in said.iter().filter(|c| roster.is_member(&c.id) && (!itself || c.id == from) && c.id != self.me()) {
            let provider = c.provider.clone().filter(|p| !itself && is_provider_name(p));
            let known = clouds.entry(c.id).or_insert_with(|| {
                learned = true;
                CloudMember { id: c.id, provider: None }
            });
            if known.provider.is_none() && provider.is_some() {
                known.provider = provider;
                learned = true;
            }
        }
        learned
    }

    /// Notes that `id` just joined, so it answers: what it offers comes with its first hello.
    pub(super) fn joined(&self, id: EndpointId) {
        locked(&self.seen).insert(id, Seen { answered: true, ..Seen::default() });
        self.changed.send_replace(());
    }

    /// Whether `id` can read a letter that carries a level, as far as it said: a computer from before levels travelled
    /// makes its offers without an edition. One that hasn't made any yet is taken to.
    pub(super) fn reads_levels(&self, id: &EndpointId) -> bool {
        locked(&self.seen).get(id).is_none_or(|heard| !heard.offered || heard.edition.is_some())
    }

    /// This computer, then every other member as last heard, by name.
    pub(super) fn directory(&self) -> Vec<Peer> {
        let me = self.me();
        let roster = locked(&self.roster).clone();
        let mine = Peer {
            id: me,
            name: roster.as_ref().map_or_else(|| LOCAL.into(), |r| r.name(&me)),
            role: roster.as_ref().and_then(|r| r.role(&me)).unwrap_or(Role::Owner),
            me: true,
            online: true,
            agents: self.offered(),
            cloud: locked(&self.clouds).get(&me).cloned(),
            chart: locked(&self.chart).clone(),
        };
        let clouds = locked(&self.clouds).clone();
        let seen = locked(&self.seen);
        let mut others: Vec<Peer> = roster
            .iter()
            .flat_map(|r| r.members().iter())
            .filter(|(id, _)| **id != me)
            .map(|(id, m)| {
                let heard = seen.get(id);
                Peer {
                    id: *id,
                    name: m.name.clone(),
                    role: m.role,
                    me: false,
                    online: heard.is_some_and(|s| s.answered),
                    agents: heard.map(|s| s.agents.clone()).unwrap_or_default(),
                    cloud: clouds.get(id).cloned(),
                    chart: heard.and_then(|s| s.chart.clone()),
                }
            })
            .collect();
        others.sort_by(|a, b| a.name.cmp(&b.name));
        std::iter::once(mine).chain(others).collect()
    }

    pub(super) fn resolve(&self, name: &str) -> Result<Address> {
        let name = name.trim();
        let peers = self.directory();
        if name.contains('@') {
            let address: Address = name.parse()?;
            let peer = peers
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(&address.computer))
                .ok_or_else(|| anyhow!("no computer called {}", address.computer))?;
            return Ok(Address { agent: address.agent, computer: peer.name.clone() });
        }
        // Nearest first: this computer's own agents win.
        let found: Vec<Address> = peers
            .iter()
            .filter(|p| p.agents.iter().any(|a| a.id == name))
            .map(|p| Address { agent: name.into(), computer: p.name.clone() })
            .collect();
        match &found[..] {
            [] => bail!("no agent called {name}; list the agents to see who is around"),
            [only] => Ok(only.clone()),
            [first, ..] if peers[0].agents.iter().any(|a| a.id == name) => Ok(first.clone()),
            many => {
                let names: Vec<String> = many.iter().map(ToString::to_string).collect();
                bail!("more than one agent is called {name}: {}; use the full address", names.join(", "))
            }
        }
    }
}
