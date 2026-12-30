//! A Linear issue as the host reads it, and the issue names (`ENG-123`) written in a thread's words.

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::LazyLock;

/// What every query asks of an issue.
pub const FIELDS: &str = "id identifier title url priorityLabel createdAt updatedAt state{id name type color position} \
     team{id key} project{name} assignee{name isMe} labels(first:20){nodes{name}}";

/// The kinds of status Linear has, whatever a team calls its own, in the order Linear shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatusType {
    Triage,
    Backlog,
    Unstarted,
    Started,
    Completed,
    Canceled,
    Duplicate,
    /// One Linear added since.
    #[default]
    #[serde(other)]
    Unknown,
}

impl StatusType {
    /// Nobody has begun it.
    pub fn waits(self) -> bool {
        matches!(self, Self::Triage | Self::Backlog | Self::Unstarted)
    }
}

/// One of a team's statuses.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct State {
    pub id: String,
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: StatusType,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub position: f64,
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub id: String,
    pub identifier: String,
    pub title: String,
    pub url: String,
    pub state: State,
    pub team: String,
    pub team_id: String,
    pub project: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub mine: bool,
    pub labels: Vec<String>,
}

impl Issue {
    /// One of a query's nodes ([`FIELDS`]); none for one that can't be read.
    pub fn read(node: &Value) -> Option<Self> {
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let url = text(&node["url"]).filter(|url| url.starts_with("https://"))?;
        let labels = node["labels"]["nodes"].as_array().map_or(&[][..], Vec::as_slice);
        Some(Self {
            id: text(&node["id"])?,
            identifier: text(&node["identifier"])?,
            title: text(&node["title"])?,
            url,
            state: State::deserialize(&node["state"]).ok()?,
            team: text(&node["team"]["key"])?,
            team_id: text(&node["team"]["id"])?,
            project: text(&node["project"]["name"]),
            priority: text(&node["priorityLabel"]),
            assignee: text(&node["assignee"]["name"]),
            mine: node["assignee"]["isMe"] == true,
            labels: labels.iter().filter_map(|l| text(&l["name"])).collect(),
        })
    }

    /// The nodes of a connection.
    pub fn read_all(connection: &Value) -> Vec<Self> {
        connection["nodes"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Self::read).collect()
    }

    /// `linearIssues`' row.
    pub fn wire(&self) -> Value {
        json!({
            "id": self.id, "identifier": self.identifier, "title": self.title, "url": self.url,
            "statusName": self.state.name, "statusType": self.state.kind, "statusColor": self.state.color,
            "project": self.project, "assignee": self.assignee, "mine": self.mine,
        })
    }
}

/// An issue's name: its team's key and its number.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name {
    pub team: String,
    pub number: u32,
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.team, self.number)
    }
}

static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b([a-z][a-z0-9]{0,9})-([1-9][0-9]{0,6})\b").expect("a valid pattern"));
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"https://linear\.app/[A-Za-z0-9_-]+/issue/([A-Za-z][A-Za-z0-9]{0,9}-[1-9][0-9]{0,6})\b")
        .expect("a valid pattern")
});

/// The issues `text` names, in its order, of the teams `keys`: `UTF-8` and `GPT-5` look the same and aren't.
pub fn names(text: &str, keys: &[String]) -> Vec<Name> {
    let mut found: Vec<Name> = Vec::new();
    for part in NAME.captures_iter(text) {
        let Some(team) = keys.iter().find(|key| key.eq_ignore_ascii_case(&part[1])) else { continue };
        let Ok(number) = part[2].parse() else { continue };
        let name = Name { team: team.clone(), number };
        if !found.contains(&name) {
            found.push(name);
        }
    }
    found
}

/// The issues `text` links to, in its order.
pub fn linked(text: &str, keys: &[String]) -> Vec<Name> {
    let links: Vec<&str> = LINK.captures_iter(text).filter_map(|l| Some(l.get(1)?.as_str())).collect();
    names(&links.join(" "), keys)
}

/// The issues with these ids or names, those that are there and the key can see.
pub async fn find(hub: &crate::hub::Hub, ids: &[String], named: &[Name]) -> Result<Vec<Issue>> {
    /// Linear answers at most 250 rows at once; fewer keep the query within its complexity limit.
    const AT_ONCE: usize = 50;
    let query = format!(
        "query($any:[IssueFilter!]){{issues(first:{AT_ONCE},includeArchived:true,filter:{{or:$any}}){{nodes{{{FIELDS}}}}}}}"
    );
    let mut found = Vec::new();
    let wanted: Vec<Value> = ids
        .iter()
        .map(|id| json!({"id": {"eq": id}}))
        .chain(named.iter().map(|n| json!({"team": {"key": {"eq": n.team}}, "number": {"eq": n.number}})))
        .collect();
    for some in wanted.chunks(AT_ONCE) {
        let said = super::api::ask(hub, &query, json!({"any": some})).await?;
        found.extend(Issue::read_all(&said["issues"]));
    }
    Ok(found)
}
