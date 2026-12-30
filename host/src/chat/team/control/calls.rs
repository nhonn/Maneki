//! What one MCP call leaves behind, apart from the grants (`clients`): its line in the audit (`mcp.audit`), the
//! writes a retry must not repeat (`mcp.request.*`), each principal's calls of the last minute, and the gate every
//! app's writes pass one at a time.

use super::Caller;
use super::access::{Code, Refusal};
use super::clients::Principal;
use crate::LockExt;
use crate::chat::work::external::KEPT_MS;
use crate::hub::Hub;
use crate::store::{Store, now_ms};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const AUDIT: &str = "mcp.audit";
const REQUESTS: &str = "mcp.request.";
/// Calls an app may make a minute.
pub const CALLS_PER_MINUTE: usize = 60;
/// Calls the audit keeps, newest last, and how many a listing shows per app.
const AUDIT_KEPT: usize = 500;
const AUDIT_SHOWN: usize = 20;

// MARK: audit

pub(super) fn audit(store: &Store) -> Vec<Value> {
    store.kv_get(AUDIT).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

pub(super) fn recent(audit: &[Value], client: &str) -> Value {
    Value::Array(audit.iter().rev().filter(|c| c["client"] == client).take(AUDIT_SHOWN).cloned().collect())
}

/// Keeps `call` in the audit, the oldest going past [`AUDIT_KEPT`].
pub fn record(store: &Store, call: &Value) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _g = LOCK.locked();
    let mut all = audit(store);
    all.push(call.clone());
    let over = all.len().saturating_sub(AUDIT_KEPT);
    all.drain(..over);
    if let Err(error) = serde_json::to_string(&all).map_err(anyhow::Error::from).and_then(|v| store.kv_set(AUDIT, &v)) {
        tracing::warn!(error = format!("{error:#}"), "couldn't keep an MCP call in the audit");
    }
}

// MARK: writes, one at a time, and the ones a retry repeats

/// Every app's writes that start or reopen a thread pass here one at a time, so a look at how many of an app's
/// threads are going and what it then starts can't interleave. Taken before any box's lock, never inside one.
// ponytail: one gate for every app; one per app if apps write often enough to wait on each other.
pub fn gate() -> MutexGuard<'static, ()> {
    static GATE: Mutex<()> = Mutex::new(());
    GATE.locked()
}

/// The key a `clientRequestId` of `p`'s for `tool` is kept under: each session without a token and each cloud
/// assistant app has ids of its own, and so does each tool.
pub(super) fn request_key(p: &Principal, tool: &str, key: &str) -> String {
    let id = Sha256::digest(json!([p.id, p.session, p.via, tool, key]).to_string().as_bytes());
    crate::chat::files::digest_hex(&id)
}

/// Runs `write` (`tool`'s, for `p`) once per `key`: a retry gets what the first made (`replayed`), never a second
/// one. Under the [`gate`], so two retries at once make one.
pub fn once(
    store: &Store,
    p: &Principal,
    tool: &str,
    key: Option<&str>,
    write: impl FnOnce() -> Result<Value>,
) -> Result<(Value, bool)> {
    let _g = gate();
    let Some(key) = key.filter(|k| !k.is_empty()) else { return Ok((write()?, false)) };
    ensure!(key.len() <= 200, "clientRequestId is at most 200 characters");
    if let Some(made) = kept(store, p, tool, key) {
        return Ok((made, true));
    }
    let made = write()?;
    keep(store, p, tool, key, &made)?;
    Ok((made, false))
}

/// What `p`'s `tool` call with `key` made, while its days last: one kept past them counts as never made, though no
/// newer write has swept it away yet. Read under the [`gate`].
pub(super) fn kept(store: &Store, p: &Principal, tool: &str, key: &str) -> Option<Value> {
    let k = format!("{REQUESTS}{}", request_key(p, tool, key));
    let done = store.kv_get(&k).and_then(|v| serde_json::from_str::<Value>(&v).ok())?;
    done["at"].as_i64().is_some_and(|at| now_ms() - at <= KEPT_MS).then(|| done["made"].clone())
}

/// Keeps what `p`'s `tool` call with `key` made, for [`kept`], and sweeps away those past their days.
pub(super) fn keep(store: &Store, p: &Principal, tool: &str, key: &str, made: &Value) -> Result<()> {
    let now = now_ms();
    store.kv_set(&format!("{REQUESTS}{}", request_key(p, tool, key)), &json!({"made": made, "at": now}).to_string())?;
    // ponytail: scans every kept write on each new one; an index by time if apps write thousands a week.
    for old in store.kv_prefix(REQUESTS) {
        let at = store.kv_get(&old).and_then(|v| serde_json::from_str::<Value>(&v).ok()).and_then(|v| v["at"].as_i64());
        if at.is_none_or(|at| now - at > KEPT_MS)
            && let Err(error) = store.kv_delete(&old)
        {
            tracing::warn!(key = old, error = format!("{error:#}"), "couldn't sweep a kept MCP request");
        }
    }
    Ok(())
}

/// [`once`] off the async runtime, with the call's `clientRequestId`.
pub async fn once_blocking(
    hub: &Arc<Hub>,
    me: &Caller<'_>,
    tool: &'static str,
    args: &Value,
    write: impl FnOnce(&Arc<Hub>) -> Result<Value> + Send + 'static,
) -> Result<(Value, bool)> {
    let (hub, p, key) = (hub.clone(), me.principal.clone(), args["clientRequestId"].as_str().map(str::to_owned));
    tokio::task::spawn_blocking(move || once(&hub.store, &p, tool, key.as_deref(), || write(&hub))).await?
}

// MARK: rate limit

/// Each principal's calls in the last minute.
#[derive(Default)]
pub struct Calls(Mutex<HashMap<String, VecDeque<Instant>>>);

impl Calls {
    /// Counts a call of `principal`'s, refusing it past [`CALLS_PER_MINUTE`].
    pub fn take(&self, principal: &str) -> Result<()> {
        let now = Instant::now();
        let mut all = self.0.locked();
        // Every caller's calls past the minute go, and a caller with none left (a finished session) with them.
        // ponytail: looks at every caller on each call; fine for the handful of apps and sessions a computer has.
        all.retain(|_, calls| {
            while calls.front().is_some_and(|at| now.duration_since(*at) > Duration::from_mins(1)) {
                calls.pop_front();
            }
            !calls.is_empty()
        });
        let calls = all.entry(principal.to_owned()).or_default();
        if calls.len() >= CALLS_PER_MINUTE {
            return Err(Refusal::err(
                Code::RateLimited,
                format!("at most {CALLS_PER_MINUTE} calls a minute: wait a little, then try again"),
            ));
        }
        calls.push_back(now);
        Ok(())
    }
}
