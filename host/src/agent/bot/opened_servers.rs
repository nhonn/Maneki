//! The MCP server set each session opened with, kept in `kv` as `context.servers.<bot>.<session>`: each server's
//! name and, for Codync's own, its arguments, never a port or a token. An agent stopped while its session's cache
//! still holds (its idle stop, a crash, a host restart) reopens with that set, so the tool list the cache holds stays
//! as it was; a server added since waits for the conversation to be folded in (a set that differs from the current one
//! is a warm patch to fold, `Actor::waiting_patches`), and one taken away never comes back
//! ([warm reopen](../../../../docs/plans/cold-rebase.md#the-rule)). A rebase forgets the session's record, so it
//! reopens with the current set and records that ([`forget_session`]).

use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One server of a session's opening.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(super) struct Opened {
    name: String,
    /// Codync's own server's arguments (`maneki-host mcp …`) up to a project command's `--`, without `--port`: the
    /// project's own command after it is read from its `.mcp.json` as it is now, which may hold its secrets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
}

fn key(bot: &str, session: &str) -> String {
    format!("context.servers.{bot}.{session}")
}

/// The path Codync's own servers run (`command` of each), as [`of`] and [`keep`] compare it; empty when unknown.
pub(super) fn own_exe() -> String {
    std::env::current_exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The `--port` flag every Codync server takes (`mcp::acp_server`).
const PORT: &str = "--port";

/// What `servers` (the session's `mcpServers`, before any rename) records, where `exe` runs Codync's own.
pub(super) fn of(servers: &Value, exe: &str) -> Vec<Opened> {
    let servers = servers.as_array().map(Vec::as_slice).unwrap_or_default();
    servers
        .iter()
        .filter_map(|s| {
            let name = s["name"].as_str()?.to_owned();
            let own = s["command"].as_str() == Some(exe);
            let args = if own { own_args(s) } else { Vec::new() };
            Some(Opened { name, args })
        })
        .collect()
}

/// The names of `opened`.
pub(super) fn names(opened: &[Opened]) -> Vec<String> {
    opened.iter().map(|o| o.name.clone()).collect()
}

/// A Codync server's arguments up to `--`, without its port.
fn own_args(server: &Value) -> Vec<String> {
    let args = server["args"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut out = Vec::new();
    let mut words = args.iter().filter_map(Value::as_str).take_while(|a| *a != "--");
    while let Some(word) = words.next() {
        if word == PORT {
            words.next();
        } else {
            out.push(word.to_owned());
        }
    }
    out
}

pub(super) fn save(store: &Store, bot: &str, session: &str, opened: &[Opened]) {
    let saved =
        serde_json::to_string(opened).map_err(anyhow::Error::from).and_then(|v| store.kv_set(&key(bot, session), &v));
    if let Err(error) = saved {
        tracing::warn!(bot, error = format!("{error:#}"), "couldn't record the servers a session opened with");
    }
}

/// Every session of `bot` opens next with the servers as they are now: a change that must reach them (a connector
/// turned off, one the bot asked for) holds even with no process to restart, or across a host restart.
pub(super) fn forget(store: &Store, bot: &str) {
    for k in store.kv_prefix(&key(bot, "")) {
        if let Err(error) = store.kv_delete(&k) {
            tracing::warn!(bot, error = format!("{error:#}"), "couldn't forget the servers a session opened with");
        }
    }
}

/// Session `session` was rebased: it reopens with the servers as they are now, which become its record.
pub(super) fn forget_session(store: &Store, bot: &str, session: &str) {
    if let Err(error) = store.kv_delete(&key(bot, session)) {
        tracing::warn!(bot, error = format!("{error:#}"), "couldn't forget the servers a session opened with");
    }
}

pub(super) fn load(store: &Store, bot: &str, session: &str) -> Option<Vec<Opened>> {
    store.kv_get(&key(bot, session)).and_then(|v| serde_json::from_str(&v).ok())
}

/// What a session of chat `from` `opened` with, for a fork of it in chat `to`: Codync's own servers take whose session
/// they serve from their arguments, so a fork's must name the fork's own chat, never its source's.
pub(super) fn for_chat(mut opened: Vec<Opened>, from: &str, to: &str) -> Vec<Opened> {
    for arg in opened.iter_mut().flat_map(|o| o.args.iter_mut()).filter(|arg| *arg == from) {
        to.clone_into(arg);
    }
    opened
}

/// Whether every server a session `opened` with is still among `current`: else its tool list changes on a reopen
/// whatever is sent, and it reopens with `current` as it is.
pub(super) fn all_in(current: &Value, opened: &[Opened]) -> bool {
    let current = current.as_array().map(Vec::as_slice).unwrap_or_default();
    opened.iter().all(|o| current.iter().any(|s| s["name"].as_str() == Some(o.name.as_str())))
}

/// `current` (the servers as they are now, fresh ports and tokens) kept to the set a session `opened` with: only the
/// servers it had, Codync's own with the arguments it had. A server it had that isn't in `current` stays out: a
/// connector turned off, a server taken away, never comes back ([`all_in`] sends `current` itself then).
pub(super) fn keep(current: &mut Value, opened: &[Opened], exe: &str) {
    let Some(list) = current.as_array_mut() else { return };
    list.retain(|s| opened.iter().any(|o| s["name"].as_str() == Some(o.name.as_str())));
    for server in list.iter_mut().filter(|s| s["command"].as_str() == Some(exe)) {
        let Some(had) = opened.iter().find(|o| server["name"].as_str() == Some(o.name.as_str())) else { continue };
        if had.args.is_empty() || own_args(server) == had.args {
            continue;
        }
        let args = server["args"].as_array().cloned().unwrap_or_default();
        let port = args.iter().skip_while(|a| a.as_str() != Some(PORT)).nth(1).cloned();
        let tail = args.iter().skip_while(|a| a.as_str() != Some("--")).cloned();
        let mut rebuilt: Vec<Value> = had.args.iter().map(|a| Value::from(a.as_str())).collect();
        if let Some(port) = port {
            rebuilt.extend([Value::from(PORT), port]);
        }
        rebuilt.extend(tail);
        // Kept by another version, whose server took a flag this one's doesn't: it wouldn't start at all.
        if !crate::takes_args(rebuilt.iter().filter_map(Value::as_str)) {
            continue;
        }
        server["args"] = Value::Array(rebuilt);
    }
}
