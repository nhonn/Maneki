//! Issues to start a thread from, what a thread is told of the one it starts from, and what a routine's Linear trigger
//! can be set to.

use super::api::ask;
use super::issue::{FIELDS, Issue, State};
use crate::LockExt;
use crate::chat::work::issue::Tied;
use crate::hub::Hub;
use anyhow::{Context as _, Result, ensure};
use serde::Deserialize as _;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

const SHOWN: usize = 30;
/// How long a workspace's teams stand before they are read again.
const TEAMS_FRESH: Duration = Duration::from_mins(30);
/// What a thread is told of its issue at most.
const MAX_DESCRIPTION: usize = 16_000;
const MAX_COMMENT: usize = 2_000;
const COMMENTS: usize = 20;

#[derive(Clone)]
pub struct Team {
    pub id: String,
    pub key: String,
    pub name: String,
    pub states: Vec<State>,
}

#[derive(Clone)]
pub struct Teams {
    at: Instant,
    pub all: Vec<Team>,
}

/// The workspace's teams with their statuses, as read at most half an hour ago.
pub async fn teams(hub: &Hub) -> Result<Vec<Team>> {
    let kept = hub.linear.teams.locked().clone().filter(|teams| teams.at.elapsed() < TEAMS_FRESH);
    if let Some(teams) = kept {
        return Ok(teams.all);
    }
    let query = "query($after:String){teams(first:50,after:$after){nodes{id key name states(first:50){nodes{id name type \
                 color position}}} pageInfo{hasNextPage endCursor}}}";
    let mut all: Vec<Team> = Vec::new();
    let mut after = Value::Null;
    loop {
        let mut said = ask(hub, query, json!({"after": after})).await?;
        let nodes = said["teams"]["nodes"].take();
        all.extend(nodes.as_array().into_iter().flatten().filter_map(read_team));
        if said["teams"]["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = said["teams"]["pageInfo"]["endCursor"].take();
    }
    *hub.linear.teams.locked() = Some(Teams { at: Instant::now(), all: all.clone() });
    Ok(all)
}

fn read_team(node: &Value) -> Option<Team> {
    let states = node["states"]["nodes"].as_array()?;
    let mut states: Vec<State> = states.iter().filter_map(|s| State::deserialize(s).ok()).collect();
    // Positions only order the statuses of one kind.
    states.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.position.total_cmp(&b.position)));
    let text = |k: &str| node[k].as_str().map(str::to_owned);
    Some(Team { id: text("id")?, key: text("key")?, name: text("name")?, states })
}

/// `linearIssues`: with no `search`, the user's own open issues, the latest changed first; else what Linear finds.
pub async fn search(hub: &Hub, search: &str) -> Result<Value> {
    let search = search.trim();
    let issues = if search.is_empty() {
        let query = format!(
            "query{{issues(first:{SHOWN},orderBy:updatedAt,filter:{{assignee:{{isMe:{{eq:true}}}},state:{{type:{{nin:[\"completed\",\
             \"canceled\",\"duplicate\"]}}}}}}){{nodes{{{FIELDS}}}}}}}"
        );
        Issue::read_all(&ask(hub, &query, json!({})).await?["issues"])
    } else {
        ensure!(search.len() <= 200, "That is too long to search for.");
        let query = format!("query($term:String!){{searchIssues(first:{SHOWN},term:$term){{nodes{{{FIELDS}}}}}}}");
        Issue::read_all(&ask(hub, &query, json!({"term": search})).await?["searchIssues"])
    };
    Ok(json!({"issues": issues.iter().map(Issue::wire).collect::<Vec<_>>()}))
}

/// `linearChoices`: the teams, statuses and labels a routine's Linear trigger can be about.
pub async fn choices(hub: &Hub) -> Result<Value> {
    let teams = teams(hub).await?;
    let said = ask(hub, "query{issueLabels(first:250){nodes{name isGroup}}}", json!({})).await?;
    let labels = said["issueLabels"]["nodes"].as_array().map_or(&[][..], Vec::as_slice).iter();
    // Teams may have labels of the same name, and a trigger goes by the name.
    let labels: BTreeSet<&str> = labels.filter(|l| l["isGroup"] != true).filter_map(|l| l["name"].as_str()).collect();
    let teams: Vec<Value> = teams
        .iter()
        .map(
            |t| json!({"key": t.key, "name": t.name, "statuses": t.states.iter().map(|s| &s.name).collect::<Vec<_>>()}),
        )
        .collect();
    Ok(json!({"teams": teams, "labels": labels}))
}

/// Issue `id` (its id or its name) for a thread that starts from it, with what the thread is told of it.
pub async fn for_thread(hub: &Hub, id: &str) -> Result<Tied> {
    let query = format!(
        "query($id:String!){{issue(id:$id){{{FIELDS} description comments(first:{COMMENTS}){{nodes{{body user{{name}}}}}}}}}}"
    );
    let said = ask(hub, &query, json!({"id": id})).await?;
    let node = &said["issue"];
    let issue = Issue::read(node).context("Linear has no such issue.")?;
    Ok(Tied::started(&issue, told(&issue, node)))
}

/// The issue in words: its title, fields, description and latest comments, oldest first.
fn told(issue: &Issue, node: &Value) -> String {
    let mut text = format!("{}: {}\n{}\nStatus: {}", issue.identifier, issue.title, issue.url, issue.state.name);
    for (name, value) in [("Priority", &issue.priority), ("Project", &issue.project), ("Assignee", &issue.assignee)] {
        if let Some(value) = value {
            let _ = write!(text, "\n{name}: {value}");
        }
    }
    if !issue.labels.is_empty() {
        let _ = write!(text, "\nLabels: {}", issue.labels.join(", "));
    }
    if let Some(description) = node["description"].as_str().filter(|d| !d.trim().is_empty()) {
        let _ = write!(text, "\n\n{}", codync_agent::acp::truncate(description, MAX_DESCRIPTION));
    }
    // Linear gives the newest first.
    for comment in node["comments"]["nodes"].as_array().map_or(&[][..], Vec::as_slice).iter().rev() {
        let Some(body) = comment["body"].as_str() else { continue };
        let by = comment["user"]["name"].as_str().unwrap_or("an integration");
        let _ = write!(text, "\n\nComment by {by}:\n{}", codync_agent::acp::truncate(body, MAX_COMMENT));
    }
    text
}
