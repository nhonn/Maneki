//! Asking Linear's GraphQL API, and what its refusals mean.

use super::{Account, account, key};
use crate::LockExt;
use crate::analytics::{self, Event};
use crate::hub::Hub;
use crate::store::now_ms;
use anyhow::{Context as _, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(30);
/// How long Linear is left alone after a rate limit that doesn't say.
const REST: Duration = Duration::from_mins(5);

/// Why Linear can't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Problem {
    /// It no longer takes the key.
    SignedOut,
    /// Too many requests: the host waits as long as Linear asks.
    RateLimited,
    /// The credential store the key is in is closed.
    Locked,
    /// No answer.
    Unreachable,
    /// It answered this one request with an error. As the connection's problem: it refuses what the host writes (a key
    /// that may only read).
    Refused,
}

impl Problem {
    pub fn code(self) -> &'static str {
        match self {
            Self::SignedOut => "signed_out",
            Self::RateLimited => "rate_limited",
            Self::Locked => "locked",
            Self::Unreachable => "unreachable",
            Self::Refused => "refused",
        }
    }
}

/// A request Linear didn't answer as asked.
#[derive(Debug)]
pub struct Failed {
    pub problem: Problem,
    /// What Linear said, for the log.
    said: String,
    rest: Option<Duration>,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.problem {
            Problem::SignedOut => "Linear doesn't accept this API key.",
            Problem::RateLimited => "Linear is taking a break from requests. Try again in a few minutes.",
            Problem::Locked => "The credential store with the Linear key is locked.",
            Problem::Unreachable => "Linear can't be reached.",
            Problem::Refused => return write!(f, "Linear refused the request: {}", self.said),
        })
    }
}

impl std::error::Error for Failed {}

impl Failed {
    fn new(problem: Problem, said: impl Into<String>) -> Self {
        Self { problem, said: said.into(), rest: None }
    }
}

/// Asks Linear `query` with the key saved here; its `data`. What came of it shows in `linearStatus`.
pub async fn ask(hub: &Hub, query: &str, variables: Value) -> Result<Value> {
    if now_ms() < *hub.linear.rest_until.locked() {
        return Err(Failed::new(Problem::RateLimited, "").into());
    }
    if account(&hub.store).is_none() {
        bail!("Connect Linear in Settings first.");
    }
    let access = key::access(&hub.store);
    let answer = match &access {
        Ok(access) => send(access, query, variables).await,
        Err(error) if error.is::<crate::market::vault::Locked>() => Err(Failed::new(Problem::Locked, "")),
        Err(error) => Err(Failed::new(Problem::SignedOut, format!("{error:#}"))),
    };
    note(hub, answer.as_ref().err());
    Ok(answer?)
}

/// Keeps how the last request ended, and reports a problem once as it begins.
fn note(hub: &Hub, failed: Option<&Failed>) {
    if let Some(Failed { problem: Problem::RateLimited, rest, .. }) = failed {
        let rest = i64::try_from(rest.unwrap_or(REST).as_millis()).unwrap_or(i64::MAX);
        *hub.linear.rest_until.locked() = now_ms().saturating_add(rest);
    }
    // One it only refused says nothing of the next: it was reached, and took the key.
    let problem = failed.map(|f| f.problem).filter(|p| *p != Problem::Refused);
    let had = std::mem::replace(&mut *hub.linear.problem.locked(), problem);
    if let Some(problem) = problem.filter(|p| had != Some(*p)) {
        let said = failed.map(|f| f.said.as_str());
        tracing::warn!(problem = problem.code(), said, "Linear can't be read");
        let properties = json!({"reason": problem.code()});
        analytics::capture(hub, Event::LinearUnavailable, properties.as_object().cloned().unwrap_or_default());
    }
}

async fn send(access: &key::Access, query: &str, variables: Value) -> Result<Value, Failed> {
    let request = access.request().timeout(LIMIT).json(&json!({"query": query, "variables": variables}));
    // Never the error itself: a cloud computer's has the keeper's grant in its address.
    let answer =
        request.send().await.map_err(|error| Failed::new(Problem::Unreachable, error.without_url().to_string()))?;
    let status = answer.status();
    let after = answer.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()?.parse().ok());
    let body: Value = answer.json().await.unwrap_or_default();
    read(status, after.map(Duration::from_secs), body)
}

/// Linear's answer: its `data`, or what its errors mean. A partial answer (`data` beside `errors`) is an error too.
fn read(status: reqwest::StatusCode, after: Option<Duration>, mut body: Value) -> Result<Value, Failed> {
    let error = &body["errors"][0];
    if status.is_success() && error.is_null() && body["data"].is_object() {
        return Ok(body["data"].take());
    }
    let said = error["extensions"]["userPresentableMessage"].as_str().or(error["message"].as_str());
    let said = said.map_or_else(|| status.to_string(), |s| s.chars().take(200).collect());
    let problem = match error["extensions"]["code"].as_str() {
        Some("RATELIMITED") => Problem::RateLimited,
        Some("AUTHENTICATION_ERROR") => Problem::SignedOut,
        _ if status == reqwest::StatusCode::TOO_MANY_REQUESTS => Problem::RateLimited,
        _ if status == reqwest::StatusCode::UNAUTHORIZED => Problem::SignedOut,
        _ if status.is_server_error() => Problem::Unreachable,
        _ => Problem::Refused,
    };
    Err(Failed { problem, said, rest: after })
}

/// Whose `key` it is, asked with it before it is saved.
pub async fn who(key: &str) -> Result<Account> {
    let said = send(&key::Access::with(key), "query{viewer{name} organization{id name}}", json!({})).await?;
    let text = |v: &Value| v.as_str().map(str::to_owned).context("Linear didn't say whose key this is.");
    Ok(Account {
        user: text(&said["viewer"]["name"])?,
        workspace: text(&said["organization"]["name"])?,
        workspace_id: text(&said["organization"]["id"])?,
    })
}
