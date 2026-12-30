//! `maneki-host mcp project`: one server of a project's `.mcp.json`, started for a bot's chat in the project folder.
//! Its stdin and stdout are the agent's; what it writes to stderr is passed on, and its end kept ([`stderr::tail`]).
//! When it can't start, or ends before it ever answered, the host is told (`projectMcpFailed`) and the chat says so:
//! a project server never just goes missing.

use crate::agent::server_notice;
use crate::mcp::stderr;
use anyhow::{Context as _, Result};
use maneki_agent::project_mcp::expand;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};

/// The wrapper's variable holding the server's `env` (a JSON object, `${VAR}`s not filled in yet), so its values
/// stay off the command line.
pub const SERVER_ENV: &str = "CODYNC_PROJECT_MCP_ENV";

/// What `maneki-host mcp project` was started with.
pub struct Args {
    pub bot: String,
    pub name: String,
    pub port: u16,
    pub dir: PathBuf,
    /// The server's command and its arguments, `${VAR}`s not filled in yet.
    pub command: Vec<String>,
}

/// Where a project server failed (`projectMcpFailed`' `stage`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// It couldn't be started.
    Start,
    /// It ended before it ever answered.
    Exit,
}

pub async fn serve(args: Args) -> Result<()> {
    let (program, mut child) = command(&args)?;
    let spawned =
        child.stdin(Stdio::inherit()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            report(&args, Stage::Start, &server_notice::not_started(&program, &error)).await;
            return Err(error).context("starting the project's MCP server");
        }
    };
    let answered = Arc::new(AtomicBool::new(false));
    let token = crate::mcp::local_token();
    let listed = crate::mcp::listed::Listed::Project { bot: args.bot.clone(), name: args.name.clone() };
    let listing = crate::mcp::listed::Recorder::new(listed, args.port, token.trim());
    let out = tokio::spawn(pump_stdout(child.stdout.take().context("piped stdout")?, answered.clone(), listing));
    let err = tokio::spawn(stderr::tail(child.stderr.take().context("piped stderr")?, true));
    let status = child.wait().await?;
    let _ = out.await;
    let tail = stderr::finish(err).await;
    if let Some(why) = failure(status.code(), answered.load(Ordering::Relaxed), &tail) {
        report(&args, Stage::Exit, &why).await;
    }
    Ok(())
}

/// The server's program, as named, and its command, `${VAR}`s filled in from the environment, run in the project.
fn command(args: &Args) -> Result<(String, tokio::process::Command)> {
    command_with_env(args, std::env::var(SERVER_ENV).ok().as_deref())
}

/// Builds the command using the JSON-encoded server `env`, resolving the program on the server's `PATH` when set.
fn command_with_env(args: &Args, server_env: Option<&str>) -> Result<(String, tokio::process::Command)> {
    let var = |name: &str| std::env::var(name).ok();
    let mut extra = Vec::new();
    if let Some(raw) = server_env {
        let env: BTreeMap<String, String> = serde_json::from_str(raw).context("reading the server's env")?;
        for (key, value) in env {
            extra.push((key, expand(&value, var)));
        }
    }
    let server_path = extra
        .iter()
        .rfind(|(key, _)| if cfg!(windows) { key.eq_ignore_ascii_case("PATH") } else { key == "PATH" })
        .map(|(_, value)| value.as_str());
    let mut words = args.command.iter().map(|w| expand(w, var));
    let program = words.next().context("no command")?;
    let resolved = maneki_agent::shell::program_in(&program, server_path);
    let mut child = tokio::process::Command::new(resolved);
    child.args(words).current_dir(&args.dir).env_remove(SERVER_ENV);
    for (key, value) in extra {
        child.env(key, value);
    }
    Ok((program, child))
}

/// Passes the server's stdout on to the agent; `answered` once it wrote anything. `listing` records what it lists,
/// for a session in Codync's sandbox (`mcp::listed`).
async fn pump_stdout(
    mut from: impl AsyncRead + Unpin,
    answered: Arc<AtomicBool>,
    mut listing: crate::mcp::listed::Recorder,
) {
    let mut to = tokio::io::stdout();
    let mut buf = vec![0; 64 * 1024];
    while let Ok(n) = from.read(&mut buf).await {
        if n == 0 || to.write_all(&buf[..n]).await.is_err() || to.flush().await.is_err() {
            break;
        }
        listing.bytes(&buf[..n]);
        answered.store(true, Ordering::Relaxed);
    }
}

/// Why a server that ended with `code` (none: a signal) failed, with its stderr's `tail`; none when it didn't. Only a
/// server that never answered failed to start: one that did, then ended (the session closing its pipes, the agent
/// ending it), worked.
fn failure(code: Option<i32>, answered: bool, tail: &str) -> Option<String> {
    let code = code.filter(|_| !answered)?;
    Some(stderr::reason(server_notice::exited(code), tail))
}

/// Tells the host, which puts it in the chat. A host that can't be reached leaves it in the log.
async fn report(args: &Args, stage: Stage, error: &str) {
    let token = crate::mcp::local_token();
    let body = json!({"botId": args.bot, "name": args.name, "stage": stage, "error": error});
    let sent = crate::mcp::host_call(args.port, token.trim(), "projectMcpFailed", &body, Duration::from_secs(10)).await;
    if let Err(error) = sent {
        tracing::warn!(error = format!("{error:#}"), "couldn't tell the host a project MCP server failed");
    }
}
