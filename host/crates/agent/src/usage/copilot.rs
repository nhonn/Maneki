//! GitHub Copilot's plan: `account.getQuota` on the CLI's headless server, with no session and no
//! prompt. The server asks GitHub itself; signed out, it answers with an error and opens nothing.
//! Its protocol frames messages with `Content-Length` headers, unlike the agents' ACP.

use crate::LockExt;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

use super::reading::{self, Outcome, Stage};
use super::{App, Window, iso_ms};

const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// ponytail: each start leaves an empty log file in `~/.copilot/logs`, even with `--log-level none`,
/// so this reads less often than the other agents. Back to every poll if the CLI stops doing that.
const READ_EVERY: Duration = Duration::from_mins(30);
/// A failure tries again sooner: a `copilot login` shouldn't wait out [`READ_EVERY`].
const RETRY_AFTER: Duration = Duration::from_mins(10);

static LAST_READ: Mutex<Option<LastRead>> = Mutex::new(None);

struct LastRead {
    at: Instant,
    /// `None`: it failed.
    windows: Option<Vec<Window>>,
}

impl LastRead {
    fn due(&self, now: Instant) -> bool {
        let wait = if self.windows.is_some() { READ_EVERY } else { RETRY_AFTER };
        now.duration_since(self.at) >= wait
    }

    /// What a read between server starts lands. The reading held stands, with its own time, so it's skipped; one
    /// that was dropped (the agent turned off and on again) comes back from here.
    fn between_starts(&self, held: bool) -> Outcome {
        match &self.windows {
            Some(_) if held => Outcome::Skipped,
            windows => windows.clone().into(),
        }
    }
}

/// `held`: whether the app still holds Copilot's last reading, asked only between server starts.
pub async fn collect(app: &dyn App, held: impl FnOnce() -> bool) -> Outcome {
    let now = Instant::now();
    if let Some(last) = LAST_READ.locked().as_ref().filter(|last| !last.due(now)) {
        return last.between_starts(held());
    }
    let Some(bin) = super::command::program("copilot") else { return Outcome::Failed };
    let windows = reading::guarded(app, "copilot", read(&bin)).await;
    *LAST_READ.locked() = Some(LastRead { at: now, windows: windows.clone() });
    windows.into()
}

async fn read(bin: &Path) -> Result<Vec<Window>, Stage> {
    let mut command = tokio::process::Command::new(bin);
    command
        .args(["--headless", "--no-auto-update", "--log-level", "none", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(home) = dirs::home_dir() {
        command.current_dir(home);
    }
    let mut child = command.spawn().map_err(|_| Stage::Start)?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(Stage::Start);
    };
    let reply = tokio::time::timeout(READ_TIMEOUT, read_quota(stdin, stdout))
        .await
        .map_err(|_| Stage::Timeout)?
        .map_err(|error| {
            tracing::debug!(error = format!("{error:#}"), "couldn't read Copilot's quota");
            // Signed out, the server refuses the quota: no plan to read, not a failure.
            if crate::acp::needs_sign_in(&error) { Stage::SignedOut } else { Stage::Prompt }
        })?;
    parse(&reply, super::now_ms()).ok_or_else(|| {
        tracing::debug!(fields = ?super::acp_read::fields(&reply), "Copilot's quota reply has no reading");
        Stage::Parse
    })
}

async fn read_quota(mut stdin: ChildStdin, stdout: ChildStdout) -> Result<Value> {
    let mut reader = BufReader::new(stdout);
    write_frame(&mut stdin, 1, "connect").await?;
    write_frame(&mut stdin, 2, "account.getQuota").await?;
    loop {
        let message = read_frame(&mut reader).await?;
        if message["id"] != 2 {
            continue;
        }
        if !message["error"].is_null() {
            return Err(anyhow::Error::new(crate::acp::rpc_error(&message["error"])).context("the server refused"));
        }
        return Ok(message["result"].clone());
    }
}

async fn write_frame(stdin: &mut (impl AsyncWrite + Unpin), id: i64, method: &str) -> Result<()> {
    let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}}).to_string();
    stdin.write_all(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await?;
    Ok(stdin.flush().await?)
}

async fn read_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            bail!("the server closed");
        }
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; length.context("a message without a length")?];
    reader.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

/// One bar per capped quota. A plan with none is a note, as Cursor's unlimited plan is.
/// `None`: not the reply this reader knows, so the server's format changed.
fn parse(reply: &Value, now_ms: i64) -> Option<Vec<Window>> {
    let snapshots = reply["quotaSnapshots"].as_object()?;
    let mut windows: Vec<Window> = snapshots.iter().filter_map(|(id, snapshot)| capped(id, snapshot, now_ms)).collect();
    if windows.is_empty() && snapshots.values().any(|s| s["isUnlimitedEntitlement"] == true) {
        windows.push(Window::note("unlimited", "Subscription", "Unlimited"));
    }
    Some(windows)
}

fn capped(id: &str, snapshot: &Value, now_ms: i64) -> Option<Window> {
    if snapshot["isUnlimitedEntitlement"] == true {
        return None;
    }
    let left = snapshot["remainingPercentage"].as_f64().filter(|left| left.is_finite())?;
    let label = match id {
        "premium_interactions" => "Premium requests",
        "chat" => "Chat",
        "completions" => "Completions",
        other => other,
    };
    let resets = snapshot["resetDate"]
        .as_str()
        .and_then(iso_ms)
        // Some plans report the moment of the request here.
        .filter(|at| *at > now_ms + 3_600_000);
    Some(Window::new(id, label, (100.0 - left).clamp(0.0, 100.0), resets))
}
