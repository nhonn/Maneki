//! Claude Code's MCP servers on one login, from `claude mcp list` run on it: the account's `claude.ai *` connectors
//! come with the login, so another login lists others.

use super::{Failure, Group, Server, State, public_detail, public_reason};
use anyhow::anyhow;
use std::time::Duration;

/// Each server is tried, so the command takes about 9 s for 30 of them.
const TIMEOUT: Duration = Duration::from_secs(60);
const ACCOUNT_PREFIX: &str = "claude.ai ";
/// What follows a server's address on its line, by state.
const STATES: [(&str, State); 4] =
    [(" - ✔ ", State::Connected), (" - ! ", State::NeedsAuth), (" - ✘ ", State::Failed), (" - - ", State::Unchecked)];

pub(super) async fn read(env: Vec<(String, String)>) -> Result<Vec<Server>, (Failure, anyhow::Error)> {
    let harness = codync_agent::backends::harness("claude").expect("Claude Code is a known agent");
    let Some(out) = codync_agent::backends::run_cli_within(harness, "mcp list", &env, TIMEOUT).await else {
        return Err((Failure::Unavailable, anyhow!("`claude mcp list` didn't run")));
    };
    if !out.status.success() {
        return Err((Failure::Failed, anyhow!("`claude mcp list` exited with {}", out.status)));
    }
    Ok(parse(&String::from_utf8_lossy(&out.stdout)))
}

/// `name: address - ✔ Connected`, `… - ! Needs authentication`, `… - ✘ Failed to connect — reason`,
/// `… - - Not checked (…)`. Other lines (the header, blanks) are skipped.
fn parse(text: &str) -> Vec<Server> {
    text.lines().filter_map(line).collect()
}

fn line(line: &str) -> Option<Server> {
    let (at, state, marker) =
        STATES.iter().filter_map(|(m, s)| line.find(m).map(|at| (at, *s, *m))).min_by_key(|x| x.0)?;
    let (name, address) = line[..at].split_once(": ")?;
    let status = line[at + marker.len()..].trim();
    let reason = match state {
        State::Failed => status.split_once('—').map(|(_, why)| public_reason(why)).filter(|w| !w.is_empty()),
        State::Unchecked => Some(public_reason(status)).filter(|w| !w.is_empty()),
        _ => None,
    };
    let group = if name.starts_with(ACCOUNT_PREFIX) { Group::Account } else { Group::Shared };
    // A trailing "(HTTP)" / "(SSE)" names the transport, not the address.
    let address = address.trim_end_matches(" (HTTP)").trim_end_matches(" (SSE)");
    Some(Server { name: name.trim().to_owned(), group, state, detail: public_detail(address), reason })
}
