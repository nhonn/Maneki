//! Why an agent process went away: the stderr it left, read before its exit is reported.

use super::{Failure, FailureKind, Incoming};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::sync::mpsc;

/// How long an exited agent's last stderr lines get to be read before its exit is reported.
pub(crate) const STDERR_FLUSH: Duration = Duration::from_secs(1);
/// stderr lines kept to explain a crash: enough to reach the error line above a Bun stack trace (oh-my-pi's).
pub(crate) const STDERR_TAIL_LINES: usize = 24;

/// Keeps `line` in `tail`, the last [`STDERR_TAIL_LINES`] the agent wrote on stderr.
pub(crate) fn push_tail(tail: &mut VecDeque<String>, line: String) {
    if tail.len() == STDERR_TAIL_LINES {
        tail.pop_front();
    }
    tail.push_back(line);
}

/// What an agent that failed with `e` printed to stderr, when `e` is its process going away: the reader reports
/// the tail right after it fails the waiters. `None` when it's still running or says nothing in time.
pub async fn exit_tail(e: &anyhow::Error, inbox: &mut mpsc::UnboundedReceiver<Incoming>) -> Option<String> {
    let exited = e.chain().filter_map(|c| c.downcast_ref::<Failure>()).any(|f| f.kind == FailureKind::Exited);
    if !exited {
        return None;
    }
    let closed = async {
        while let Some(incoming) = inbox.recv().await {
            if let Incoming::Closed { stderr_tail } = incoming {
                return Some(stderr_tail);
            }
        }
        None
    };
    tokio::time::timeout(STDERR_FLUSH * 2, closed).await.ok().flatten()
}

/// The stderr line that says why the agent quit: an error line, else the last one that isn't a pretty-printed Node
/// error's closing brace.
pub fn stderr_reason(stderr_tail: &str) -> Option<String> {
    let lines: Vec<&str> = stderr_tail.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    lines
        .iter()
        .rev()
        .find(|line| line.contains("Error"))
        .or_else(|| lines.iter().rev().find(|line| !matches!(**line, "}" | "{" | "}," | "]" | "[")))
        .map(|line| (*line).to_owned())
}
