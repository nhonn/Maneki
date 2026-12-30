//! What a computer's organizations and departments share with their bots: connectors, skills and folders. A connector is
//! a login and a folder a path of this computer's, so shares are this computer's too, on units it has with the others.
//! What a bot has by itself stays its own.

use super::chart::Chart;
use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

const KV_SHARES: &str = "org.shares";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Connector,
    Skill,
    Folder,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connector => "connector",
            Self::Skill => "skill",
            Self::Folder => "folder",
        }
    }
}

/// `unit`'s bots have `id`: a connector's or a skill's id, or a folder's path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Share {
    pub unit: String,
    pub kind: Kind,
    pub id: String,
}

/// What a bot has through its department and organization. The host works it out; no client sets it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Shared {
    /// The organization it is in, whose bots share one memory (`chat::memory::organization_layer`).
    pub organization: String,
    pub connectors: Vec<String>,
    pub skills: Vec<String>,
    pub folders: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Shares(Vec<Share>);

impl Shares {
    /// What a bot of `department` in `organization` gets, the organization's first.
    pub fn of(&self, organization: &str, department: &str) -> Shared {
        let of = |kind: Kind| {
            let mut ids: Vec<String> = Vec::new();
            for unit in [organization, department] {
                for share in self.0.iter().filter(|s| s.unit == unit && s.kind == kind) {
                    if !ids.contains(&share.id) {
                        ids.push(share.id.clone());
                    }
                }
            }
            ids
        };
        Shared {
            organization: organization.to_owned(),
            connectors: of(Kind::Connector),
            skills: of(Kind::Skill),
            folders: of(Kind::Folder),
        }
    }

    pub fn all(&self) -> &[Share] {
        &self.0
    }
}

pub fn load(store: &Store) -> Result<Shares> {
    let saved = store.kv_read(KV_SHARES)?;
    Ok(Shares(
        saved.map(|v| serde_json::from_str(&v)).transpose().context("the shares don't read")?.unwrap_or_default(),
    ))
}

/// Shares `share.id` with its unit's bots, or stops sharing it. Whether that changed anything.
pub fn set(hub: &Hub, share: Share, on: bool) -> Result<bool> {
    let changed = write(hub, |chart, shares| {
        if on {
            ensure!(chart.get(&share.unit).is_some(), "That organization or department is gone.");
            check(&hub.store, &share)?;
            if !shares.contains(&share) {
                shares.push(share);
            }
        } else {
            shares.retain(|s| *s != share);
        }
        Ok(())
    })?;
    if changed {
        super::changed(hub);
    }
    Ok(changed)
}

/// What of `installed` a new bot has as its own when nobody picked for it: with one organization, all that isn't
/// shared anywhere (what is, it has or doesn't by its place); with several, nothing the user didn't give it.
pub fn for_new_bot(store: &Store, kind: Kind, installed: Vec<String>) -> Result<Vec<String>> {
    if Chart::load(store)?.organizations().len() > 1 {
        return Ok(Vec::new());
    }
    let shares = load(store)?;
    Ok(installed.into_iter().filter(|id| !shares.0.iter().any(|s| s.kind == kind && s.id == *id)).collect())
}

/// A connector or skill is gone from this computer: so are its shares.
pub fn forget(hub: &Hub, kind: Kind, id: &str) -> Result<()> {
    if write(hub, |_, shares| {
        shares.retain(|s| s.kind != kind || s.id != id);
        Ok(())
    })? {
        super::changed(hub);
    }
    Ok(())
}

/// Shares `ids`, just installed, with the only organization there is: every bot gets them, as one user's bots do. With
/// several organizations the user says which one an install is for.
pub fn installed(hub: &Hub, kind: Kind, ids: &[String]) -> Result<()> {
    let changed = write(hub, |chart, shares| {
        if let [only] = chart.organizations().as_slice() {
            let new = ids.iter().map(|id| Share { unit: only.id.clone(), kind, id: id.clone() });
            let new: Vec<_> = new.filter(|s| !shares.contains(s)).collect();
            shares.extend(new);
        }
        Ok(())
    })?;
    if changed {
        super::changed(hub);
    }
    Ok(())
}

fn write(hub: &Hub, change: impl FnOnce(&Chart, &mut Vec<Share>) -> Result<()>) -> Result<bool> {
    use crate::LockExt;
    let _g = hub.emit_lock.locked();
    let chart = Chart::load(&hub.store)?;
    let before = load(&hub.store)?.0;
    let mut shares = before.clone();
    change(&chart, &mut shares)?;
    // A deleted unit's are gone for good, also from one another computer deleted.
    shares.retain(|s| chart.get(&s.unit).is_some());
    let changed = shares != before;
    if changed {
        hub.store.kv_set_json(KV_SHARES, &shares)?;
    }
    Ok(changed)
}

pub fn check(store: &Store, share: &Share) -> Result<()> {
    match share.kind {
        Kind::Connector => {
            ensure!(crate::market::connector_ids(store)?.contains(&share.id), "That connector isn't on this computer.");
        }
        Kind::Skill => {
            let skill = crate::market::skills(store).into_iter().any(|s| s.id == share.id);
            ensure!(skill, "That skill isn't on this computer.");
        }
        Kind::Folder => {
            let folder = Path::new(&share.id);
            ensure!(folder.is_absolute() && folder.is_dir(), "That folder isn't on this computer.");
            ensure!(!share.id.contains(char::is_control), "A folder's path can't contain control characters.");
            // The data folder holds every bot's own files and memory.
            let data = crate::service::data_dir();
            let inside = |a: &Path, b: &Path| a.starts_with(b);
            ensure!(!inside(folder, &data) && !inside(&data, folder), "Codync's own data can't be shared.");
        }
    }
    Ok(())
}

fn together(own: &[String], shared: &[String]) -> Vec<String> {
    let mut all = own.to_vec();
    all.extend(shared.iter().filter(|id| !own.contains(id)).cloned());
    all
}

impl BotConfig {
    /// The connectors it has: its own, then what its department and organization share.
    pub fn all_connectors(&self) -> Vec<String> {
        together(&self.connectors, &self.shared.connectors)
    }

    pub fn has_connector(&self, id: &str) -> bool {
        self.connectors.iter().chain(&self.shared.connectors).any(|c| c == id)
    }

    pub fn has_skill(&self, id: &str) -> bool {
        self.skills.iter().chain(&self.shared.skills).any(|s| s == id)
    }

    /// The skills it has: its own, then what its department and organization share.
    pub fn all_skills(&self) -> Vec<String> {
        together(&self.skills, &self.shared.skills)
    }
}
