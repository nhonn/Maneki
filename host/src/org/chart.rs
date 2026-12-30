//! The chart: the user's organizations and their departments, the same on all of their computers. Each computer keeps
//! the whole of it and sends it to the others with its hellos (`network::share_chart`); where two differ, the later
//! change of a unit wins. A deleted unit stays as a marker, so a computer that was away learns of it.

use super::text;
use crate::store::{Store, now_ms};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const KV_CHART: &str = "org.chart";
/// The first organization and department, under the same ids on every computer: two that were set up apart hold the
/// same ones once they meet.
pub const FIRST_ORGANIZATION: &str = "organization";
pub const GENERAL: &str = "general";
/// The clock of a unit the host made by itself: any change of the user's, on any computer, is later.
const MADE_BY_HOST: i64 = 1;
const MAX_UNITS: usize = 500;
const MAX_NAME_CHARS: usize = 40;
const MAX_ABOUT_CHARS: usize = 1000;
const MAX_LINKS: usize = 20;
const MAX_LINK_TITLE_CHARS: usize = 120;
const MAX_LINK_NOTE_CHARS: usize = 300;
const MAX_URL_BYTES: usize = 1000;
const MAX_ID_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnitKind {
    Organization,
    Department,
}

/// Something outside Codync every bot of a unit works with: a Linear team or document, a site, a wiki page. What a bot
/// may do there is the connector's to say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub note: String,
}

/// An organization, or a department of one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unit {
    pub id: String,
    pub kind: UnitKind,
    /// A department's organization.
    #[serde(default)]
    pub parent: Option<String>,
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub position: i64,
    /// When all but the lead last changed, and on which computer: the later one wins.
    pub updated_at: i64,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub deleted: bool,
    /// Where a deleted department's bots go.
    #[serde(default)]
    pub into: Option<String>,
    /// The bot that leads a department, by its id on whichever computer it is. A clock of its own: a computer that
    /// fills an empty seat undoes no rename made elsewhere.
    #[serde(default)]
    pub lead: Option<String>,
    #[serde(default)]
    pub lead_at: i64,
}

impl Unit {
    pub fn new(id: String, kind: UnitKind, parent: Option<String>, name: String, by: &str) -> Self {
        let (about, links) = (String::new(), Vec::new());
        let by = by.to_owned();
        Self {
            id,
            kind,
            parent,
            name,
            about,
            links,
            by,
            position: 0,
            updated_at: now_ms(),
            deleted: false,
            into: None,
            lead: None,
            lead_at: 0,
        }
    }

    /// Notes a change made on computer `by`, later than the one it is made over even where that computer's clock is
    /// ahead.
    pub fn touch(&mut self, by: &str) {
        self.updated_at = now_ms().max(self.updated_at + 1);
        by.clone_into(&mut self.by);
    }

    pub fn set_lead(&mut self, lead: Option<String>) {
        self.lead = lead;
        self.lead_at = now_ms().max(self.lead_at + 1);
    }

    pub fn delete(&mut self, into: Option<String>, by: &str) {
        (self.deleted, self.into) = (true, into);
        self.about.clear();
        self.links.clear();
        self.touch(by);
    }

    /// Its ids name folders (an organization's shared memory), so another computer's hold nothing a path does.
    fn check_ids(&self) -> Result<()> {
        ensure!(
            is_id(&self.id) && [&self.parent, &self.into, &self.lead].into_iter().flatten().all(|id| is_id(id)),
            "a bad id"
        );
        Ok(())
    }

    /// Whether it is one this computer takes, from its own apps or another computer: these texts reach prompts.
    pub fn check(&self) -> Result<()> {
        self.check_ids()?;
        ensure!((self.kind == UnitKind::Department) == self.parent.is_some(), "a department has an organization");
        text::line("name", &self.name, MAX_NAME_CHARS)?;
        ensure!(!self.name.trim().is_empty(), "It needs a name.");
        text::block("description", &self.about, MAX_ABOUT_CHARS)?;
        ensure!(self.links.len() <= MAX_LINKS, "At most {MAX_LINKS} links.");
        for link in &self.links {
            ensure!(is_id(&link.id), "a bad id");
            text::line("link's title", &link.title, MAX_LINK_TITLE_CHARS)?;
            text::line("link's note", &link.note, MAX_LINK_NOTE_CHARS)?;
            ensure!(!link.title.trim().is_empty(), "A link needs a title.");
            let web = ["https://", "http://"].iter().any(|scheme| link.url.starts_with(scheme));
            ensure!(web && link.url.len() <= MAX_URL_BYTES, "A link starts with https:// or http://.");
            ensure!(!link.url.contains(|c: char| c.is_whitespace() || c.is_control()), "A link has no spaces.");
        }
        Ok(())
    }

    /// Takes over what `other`, the same unit from another computer, changed later. Whether anything did.
    fn merge(&mut self, other: &Self) -> bool {
        let mine = &*self;
        let mut merged = if (other.updated_at, &other.by) > (mine.updated_at, &mine.by) { other } else { mine }.clone();
        let later = if (other.lead_at, &other.lead) > (mine.lead_at, &mine.lead) { other } else { mine };
        (merged.lead, merged.lead_at) = (later.lead.clone(), later.lead_at);
        let changed = merged != *self;
        *self = merged;
        changed
    }
}

/// The organization in a department's [`Chart::label`].
fn suffix(organization: &Unit) -> String {
    format!(" · {}", organization.name)
}

fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_BYTES && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Every unit, deleted ones included, by id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chart(BTreeMap<String, Unit>);

impl Chart {
    /// The chart of a computer that has none yet: one organization with one department.
    pub fn first() -> Self {
        let mut chart = Self(BTreeMap::new());
        chart.keep_one();
        chart
    }

    pub fn load(store: &Store) -> Result<Self> {
        let Some(saved) = store.kv_read(KV_CHART)? else { return Ok(Self::first()) };
        let units: Vec<Unit> = serde_json::from_str(&saved).context("the organization chart doesn't read")?;
        Ok(Self(units.into_iter().map(|unit| (unit.id.clone(), unit)).collect()))
    }

    pub fn is_saved(store: &Store) -> bool {
        store.kv_get(KV_CHART).is_some()
    }

    /// Saves it as it is after a change made here, once it is whole and within bounds.
    pub fn save(&mut self, store: &Store) -> Result<()> {
        self.keep_one();
        ensure!(self.0.len() <= MAX_UNITS, "At most {MAX_UNITS} organizations and departments.");
        self.0.values().filter(|unit| !unit.deleted).try_for_each(Unit::check)?;
        let units = serde_json::to_string(&self.units())?;
        ensure!(units.len() <= codync_network::MAX_CHART, "The organization chart is full: shorten its descriptions.");
        store.kv_set(KV_CHART, &units)
    }

    pub fn units(&self) -> Vec<&Unit> {
        self.0.values().collect()
    }

    /// Always an organization with a department in it, for a bot to be in.
    fn keep_one(&mut self) {
        if self.organizations().iter().any(|organization| !self.departments(&organization.id).is_empty()) {
            return;
        }
        for (id, kind, parent, name) in [
            (FIRST_ORGANIZATION, UnitKind::Organization, None, "My organization"),
            (GENERAL, UnitKind::Department, Some(FIRST_ORGANIZATION.to_owned()), "General"),
        ] {
            match self.0.get_mut(id) {
                Some(unit) if unit.deleted => {
                    (unit.deleted, unit.into) = (false, None);
                    unit.touch("");
                }
                Some(_) => {}
                None => self.made_by_host(Unit::new(id.into(), kind, parent, name.into(), "")),
            }
        }
    }

    /// Adds `unit`, which the host made by itself: another computer's change of it, if there is one, wins.
    pub fn made_by_host(&mut self, unit: Unit) {
        self.0.entry(unit.id.clone()).or_insert(Unit { updated_at: MADE_BY_HOST, ..unit });
    }

    pub fn add(&mut self, unit: Unit) {
        self.0.insert(unit.id.clone(), unit);
    }

    /// The live unit `id`: a department whose organization is gone is gone with it.
    pub fn get(&self, id: &str) -> Option<&Unit> {
        self.0.get(id).filter(|unit| {
            !unit.deleted && unit.parent.as_ref().is_none_or(|p| self.0.get(p).is_some_and(|p| !p.deleted))
        })
    }

    /// [`Self::get`], to change it.
    pub fn get_mut(&mut self, id: &str) -> Result<&mut Unit> {
        if self.get(id).is_none() {
            bail!("That organization or department is gone.");
        }
        self.0.get_mut(id).context("unknown unit")
    }

    pub fn department(&self, id: &str) -> Option<&Unit> {
        self.get(id).filter(|unit| unit.kind == UnitKind::Department)
    }

    fn sorted(&self, keep: impl Fn(&Unit) -> bool) -> Vec<&Unit> {
        let mut units: Vec<&Unit> = self.0.values().filter(|u| self.get(&u.id).is_some() && keep(u)).collect();
        units.sort_by(|a, b| {
            (a.position, a.name.to_lowercase(), &a.id).cmp(&(b.position, b.name.to_lowercase(), &b.id))
        });
        units
    }

    pub fn organizations(&self) -> Vec<&Unit> {
        self.sorted(|unit| unit.kind == UnitKind::Organization)
    }

    /// The departments of `organization`, in order.
    pub fn departments(&self, organization: &str) -> Vec<&Unit> {
        self.sorted(|unit| unit.parent.as_deref() == Some(organization))
    }

    /// The live organization a bot whose department is `department` is in.
    pub fn organization_of(&self, department: Option<&str>) -> &Unit {
        let parent = self.department(self.place(department)).and_then(|d| d.parent.as_deref());
        parent.and_then(|id| self.get(id)).expect("a live department has a live organization")
    }

    /// The department a bot is in whose own says `department`: that one, the one its bots went to when it was deleted,
    /// or the first there is.
    pub fn place<'a>(&'a self, department: Option<&'a str>) -> &'a str {
        let mut at = department;
        // As many steps as there are units: two computers that merged two departments into each other make a ring.
        for _ in 0..=self.0.len() {
            let Some(id) = at else { break };
            if self.department(id).is_some() {
                return id;
            }
            at = self.0.get(id).and_then(|gone| gone.into.as_deref());
        }
        if self.department(GENERAL).is_some() {
            return GENERAL;
        }
        let first =
            self.organizations().into_iter().find_map(|o| self.departments(&o.id).first().map(|d| d.id.as_str()));
        first.expect("a chart keeps a department (`keep_one`)")
    }

    /// Whether there is more than one department.
    pub fn has_several(&self) -> bool {
        self.sorted(|unit| unit.kind == UnitKind::Department).len() > 1
    }

    /// What an app that lists departments by name alone calls `department`: with its organization where another one
    /// has a department of that name.
    pub fn label(&self, department: &Unit) -> String {
        let name = department.name.trim().to_lowercase();
        let twice = self.sorted(|unit| {
            unit.kind == UnitKind::Department
                && unit.parent != department.parent
                && unit.name.trim().to_lowercase() == name
        });
        let organization = department.parent.as_deref().and_then(|id| self.get(id)).filter(|_| !twice.is_empty());
        organization.map_or_else(|| department.name.clone(), |o| format!("{}{}", department.name, suffix(o)))
    }

    /// The department an app calls `label` ([`Self::label`]), and what it calls the organization in it (nothing where it
    /// leaves that out); one of `organization` first.
    pub fn labelled(&self, organization: &str, label: &str) -> Option<(&Unit, String)> {
        let label = label.trim().to_lowercase();
        let mut departments = self.sorted(|unit| unit.kind == UnitKind::Department);
        departments.sort_by_key(|d| d.parent.as_deref() != Some(organization));
        let found = departments.into_iter().find(|d| self.label(d).trim().to_lowercase() == label)?;
        Some((found, self.label(found).strip_prefix(&found.name).unwrap_or_default().to_owned()))
    }

    /// The department of `organization` called `name`, in any case.
    pub fn named(&self, organization: &str, name: &str) -> Option<&Unit> {
        let name = name.trim().to_lowercase();
        self.departments(organization).into_iter().find(|d| d.name.trim().to_lowercase() == name)
    }

    /// Takes over what another computer changed later than this one, leaving out what isn't a unit this computer would
    /// take. Whether anything changed.
    pub fn merge(&mut self, theirs: Vec<Unit>) -> bool {
        let mut changed = false;
        for unit in theirs
            .into_iter()
            .take(MAX_UNITS)
            .filter(|unit| if unit.deleted { unit.check_ids() } else { unit.check() }.is_ok())
        {
            if let Some(mine) = self.0.get_mut(&unit.id) {
                changed |= mine.kind == unit.kind && mine.merge(&unit);
            } else if self.0.len() < MAX_UNITS {
                self.0.insert(unit.id.clone(), unit);
                changed = true;
            }
        }
        changed
    }
}
