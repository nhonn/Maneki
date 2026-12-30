//! What the host writes to Linear for a thread, once the user turned it on: its issue's status, and a comment with its
//! pull request. An issue only ever moves forward, and one that is closed stays so. The host remembers what it wrote,
//! so no routine starts on it (`events`).

use super::api::ask;
use super::browse::teams;
use super::issue::{Issue, State, StatusType};
use crate::chat::work::pull::Pull;
use crate::hub::Hub;
use crate::store::{Store, now_ms};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Digest as _;

const OWN: &str = "linear.own";
/// How long after a write of the host's the same change is taken for it: afterwards it is someone else's.
const OWN_FOR_MS: i64 = 10 * 60 * 1000;
const OWN_KEPT_MS: i64 = 4 * 24 * 60 * 60 * 1000;

/// How far a thread has brought its issue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    /// Its thread works on it.
    Started,
    /// Its pull request is open.
    InReview,
    /// Its pull request was merged.
    Done,
}

/// The status of `states` (a team's, in its order) for `step`; the review one is a started status the team calls so,
/// and the first started one for a team without it.
fn target(states: &[State], step: Step) -> Option<&State> {
    let of = |kind: StatusType| states.iter().find(move |s| s.kind == kind);
    match step {
        Step::Started => of(StatusType::Started),
        Step::InReview => states
            .iter()
            .find(|s| s.kind == StatusType::Started && s.name.to_lowercase().contains("review"))
            .or_else(|| of(StatusType::Started)),
        Step::Done => of(StatusType::Completed),
    }
}

/// Whether going from `now` to `next` is a step forward: never out of a closed status, nor back within the started.
fn forward(now: &State, next: &State) -> bool {
    match now.kind {
        kind if kind.waits() => true,
        StatusType::Started => next.kind == StatusType::Completed || next.position > now.position,
        _ => false,
    }
}

/// Moves `issue` to its team's status for `step`. The status it has now; none when it stays as it is.
pub async fn move_to(hub: &Hub, issue: &Issue, step: Step) -> Result<Option<State>> {
    let teams = teams(hub).await?;
    let team = teams.iter().find(|t| t.id == issue.team_id).context("the issue's team")?;
    let Some(next) = target(&team.states, step).filter(|next| forward(&issue.state, next)) else { return Ok(None) };
    // Before it is written: a look at the events may see it first.
    remember(&hub.store, status_id(&issue.id, &next.id, None))?;
    let query = "mutation($id:String!,$input:IssueUpdateInput!){issueUpdate(id:$id,input:$input){success}}";
    let said = ask(hub, query, json!({"id": issue.id, "input": {"stateId": next.id}})).await?;
    ensure!(said["issueUpdate"]["success"] == true, "Linear didn't move the issue");
    Ok(Some(next.clone()))
}

/// Says on `issue` that `task`'s pull request `pull` is there. Its id is made of the two, so it is there once however
/// often this runs.
pub async fn comment_pull(hub: &Hub, issue: &str, task: &str, pull: &Pull) -> Result<()> {
    let id = made_id(&[issue, task, &pull.url]);
    remember(&hub.store, comment_id(&id))?;
    let query = "mutation($input:CommentCreateInput!){commentCreate(input:$input){success}}";
    let body = format!("Pull request: [#{}]({})", pull.number, pull.url);
    let written = ask(hub, query, json!({"input": {"id": id, "issueId": issue, "body": body}})).await;
    let Err(error) = written else { return Ok(()) };
    // Refused because an earlier try did arrive, whose answer got lost.
    let there = ask(hub, "query($id:String!){comment(id:$id){id}}", json!({"id": id})).await;
    if there.is_ok_and(|said| said["comment"]["id"] == id.as_str()) { Ok(()) } else { Err(error) }
}

/// A version 4 UUID that is always the same for the same `parts`.
fn made_id(parts: &[&str]) -> String {
    let hash = sha2::Sha256::digest(parts.join("\n").as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid().to_string()
}

/// The event id of an issue coming to a status: in history entry `entry`, or as the host writes it, before it has one.
pub fn status_id(issue: &str, state: &str, entry: Option<&str>) -> String {
    let own = format!("status:{issue}:{state}");
    entry.map_or(own.clone(), |entry| format!("{own}:{entry}"))
}

pub fn comment_id(comment: &str) -> String {
    format!("comment:{comment}")
}

fn remember(store: &Store, id: String) -> Result<()> {
    let now = now_ms();
    let mut own: Vec<(String, i64)> = store.kv_get_json(OWN).unwrap_or_default();
    own.retain(|(had, at)| now - at < OWN_KEPT_MS && *had != id);
    own.push((id, now));
    store.kv_set_json(OWN, &own)
}

/// Whether event `id`, which happened `at`, is a write of the host's.
pub fn own(store: &Store, id: &str, at: i64) -> bool {
    let own: Vec<(String, i64)> = store.kv_get_json(OWN).unwrap_or_default();
    own.iter().any(|(had, wrote)| {
        (id == had || id.strip_prefix(had.as_str()).is_some_and(|rest| rest.starts_with(':')))
            && (at - wrote).abs() < OWN_FOR_MS
    })
}
