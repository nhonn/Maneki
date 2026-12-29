//! The computer-use driver: cua-driver (MIT, <https://github.com/trycua/cua>), pinned in
//! `packaging/cua-driver/driver.json`. It works on apps in the background, by accessibility element where it can.
//! On Windows and Linux this crate runs it ([`Daemon`]). On macOS Codync Screen does, since macOS counts the driver's
//! Accessibility and Screen Recording use as its parent's, and the caller implements [`Driver`] over its connection.

#[cfg(not(target_os = "macos"))]
mod daemon;

#[cfg(not(target_os = "macos"))]
pub use daemon::{Daemon, executable};

use anyhow::Result;
use serde_json::{Value, json};
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

/// The tools bots get (`packaging/cua-driver/tools.mjs`), listed as-is when the driver can't start.
static TOOLS: LazyLock<Vec<Value>> =
    LazyLock::new(|| serde_json::from_str(include_str!("tools.json")).expect("tools.json is valid JSON"));
/// The longest one call may take: the host's MCP bridge gives up at 60 s.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(55);
/// Content text shorter than this is a summary; the data is then only in `structuredContent`.
const SUMMARY_LEN: usize = 400;

/// A way to the running driver.
pub trait Driver: Sync {
    /// Its tools, as MCP's `tools/list` has them.
    fn list(&self) -> impl Future<Output = Result<Vec<Value>>> + Send;
    /// One tool's MCP `CallToolResult`. `args` already name `session`.
    fn call(&self, session: &str, name: &str, args: Value) -> impl Future<Output = Result<Value>> + Send;
}

pub fn offered(name: &str) -> bool {
    TOOLS.iter().any(|t| t["name"] == name)
}

pub fn read_only(name: &str) -> bool {
    TOOLS.iter().any(|t| t["name"] == name && t["annotations"]["readOnlyHint"] == true)
}

/// The offered tools, stored with this crate.
pub fn stored_tools() -> Vec<Value> {
    TOOLS.clone()
}

/// The offered tools with the running driver's own descriptions for this platform, or the stored ones when it can't
/// be reached.
pub async fn tools(driver: &impl Driver) -> Vec<Value> {
    match driver.list().await {
        Ok(tools) => {
            let offered = |t: &&Value| t["name"].as_str().is_some_and(offered);
            let tools: Vec<Value> = tools.iter().filter(offered).map(listed_tool).collect();
            if tools.is_empty() { stored_tools() } else { tools }
        }
        Err(e) => {
            tracing::debug!(error = format!("{e:#}"), "listing the stored driver tools");
            stored_tools()
        }
    }
}

/// Runs one driver tool in `session`, which has its own window snapshots and zoom: `{content, isError?}` for the agent.
pub async fn call(driver: &impl Driver, session: &str, name: &str, args: Value) -> Result<Value> {
    let mut result = driver.call(session, name, in_session(session, args)).await?;
    let mut out = json!({"content": agent_content(&mut result)});
    if result["isError"] == true {
        out["isError"] = true.into();
    }
    Ok(out)
}

/// The call's arguments in `session`, whatever session the agent named: every driver tool takes `session`, and without
/// it calls share their connection's state (on macOS everyone's, as they all go through Codync Screen's one
/// connection).
fn in_session(session: &str, mut args: Value) -> Value {
    if !args.is_object() {
        args = json!({});
    }
    args["session"] = session.into();
    args
}

/// The tool result as the agent reads it. Most tools put their data in `structuredContent` and
/// only a summary in `content`, which some agents never look past, so a short summary gets the
/// data as text. Window snapshots spell out their element tokens (`<snapshot_id>:<index>`).
fn agent_content(result: &mut Value) -> Value {
    let mut content = match result["content"].take() {
        Value::Array(c) => c,
        _ => vec![],
    };
    let structured = &result["structuredContent"];
    let text_len: usize = content.iter().filter_map(|c| c["text"].as_str()).map(str::len).sum();
    if let Some(id) = structured["snapshot_id"].as_str() {
        let line = format!("element_token for element [N] in this snapshot: {id}:N");
        content.push(json!({"type": "text", "text": line}));
    } else if text_len < SUMMARY_LEN && structured.as_object().is_some_and(|s| !s.is_empty()) {
        content.push(json!({"type": "text", "text": structured.to_string()}));
    }
    Value::Array(content)
}

/// A tool without the fields only the driver uses (`_meta`).
fn listed_tool(t: &Value) -> Value {
    json!({"name": t["name"], "description": t["description"], "inputSchema": t["inputSchema"], "annotations": t["annotations"]})
}
