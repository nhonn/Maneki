//! Kimi Code's compactions (MoonshotAI/kimi-code#6974, docs/upstream-agents/kimi-code.md). It tells of them in chat
//! text where ACP has `compaction_update`, and answers `/compact` as soon as it began: until it is done it refuses
//! every prompt of that session, a cancel doesn't stop it, and a process stopped meanwhile has compacted nothing. So
//! its words are read as the updates they stand for, and the command counts as answered once the compaction is over.

use super::{Acp, INTERNAL_ERROR, NO_ANSWER, Pending, Waiter};
use crate::LockExt;
use crate::compaction::{self, LONGEST};
use crate::events::CompactionState;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::Instant;

/// Its name in its answer to `initialize`.
const NAME: &str = "Kimi Code CLI";

/// How its words begin as a compaction does: asked for, asked for while it runs a turn by itself, or its own at its
/// limit.
const BEGAN: [&str; 3] =
    ["Context compaction started — ", "Context compaction scheduled — ", "Compacting conversation context"];
// interface-text-ok: Kimi Code's words, read here
const DONE: &str = "Compaction completed.";
/// Said of one that failed, too; the reason then follows at once, where it tells one.
// interface-text-ok: Kimi Code's words, read here
const CANCELLED: &str = "Compaction cancelled.";
const FAILED: &str = "Compaction failed: ";
/// Nothing began.
const REFUSED: &str = "/compact failed: ";

/// How long the reason why one failed may take to come.
const REASON: Duration = Duration::from_millis(250);

/// What a prompt of the compact command waits for.
pub(super) struct Asked {
    session: String,
    kept: Option<Kept>,
}

/// The agent's answer, which came before the compaction was over.
struct Kept {
    answer: Value,
    /// When something was last heard of the session.
    heard: Instant,
}

impl Asked {
    /// What request `method` waits for, if it is a prompt of the compact command.
    pub(super) fn by(method: &str, params: &Value) -> Option<Self> {
        let asks = method == "session/prompt" && compaction::asked(&params["prompt"]);
        let session = params["sessionId"].as_str().filter(|_| asks)?;
        Some(Self { session: session.to_owned(), kept: None })
    }
}

/// What Kimi Code said of its sessions' compactions; nothing of another agent.
#[derive(Default)]
pub(super) struct Compactions {
    kimi: bool,
    latest: HashMap<String, Latest>,
}

/// A session's latest compaction.
struct Latest {
    id: String,
    runs: bool,
}

/// The end of a session's compaction.
pub(super) struct Ended {
    session: String,
    state: CompactionState,
}

impl Compactions {
    /// Takes the agent's `answer` to a request: the one to `initialize` says who it is.
    pub(super) fn meet(&mut self, answer: &Value) {
        self.kimi |= answer["agentInfo"]["name"] == NAME;
    }

    /// A `session/update`'s `params`: words on a compaction become the update they stand for, and one it sends itself
    /// counts as it is. The end they tell of, if they do.
    pub(super) fn update(&mut self, params: &mut Value, pending: &Pending) -> Option<Ended> {
        if !self.kimi {
            return None;
        }
        let session = params["sessionId"].as_str()?.to_owned();
        let runs = self.runs(&session);
        if runs {
            heard(&session, pending);
        }
        let update = params.get_mut("update")?;
        let (id, state) = if update["sessionUpdate"] == "compaction_update" {
            (update["compactionId"].as_str()?.to_owned(), CompactionState::parse(update["status"].as_str()))
        } else {
            let (state, error) = said(update, runs)?;
            // The reason is of the one that just failed.
            let same = runs || error.is_some();
            let known = self.latest.get(&session).filter(|_| same).map(|latest| latest.id.clone());
            let id = known.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            *update = json!({"sessionUpdate": "compaction_update", "compactionId": id, "status": state.as_str()});
            if let Some(error) = error {
                update["error"] = error.into();
            }
            (id, state)
        };
        self.latest.insert(session.clone(), Latest { id, runs: state == CompactionState::Running });
        (runs && state != CompactionState::Running).then_some(Ended { session, state })
    }

    fn runs(&self, session: &str) -> bool {
        self.latest.get(session).is_some_and(|latest| latest.runs)
    }

    /// Keeps `answer`, the agent's to request `id`, while the compaction that request asked for runs. Whether it does.
    pub(super) fn keep(&self, id: i64, answer: &Value, pending: &Pending) -> bool {
        {
            let mut waiting = pending.locked();
            let asked = waiting.get_mut(&id).and_then(|waiter| waiter.compaction.as_mut());
            let Some(asked) = asked.filter(|asked| self.runs(&asked.session)) else { return false };
            asked.kept = Some(Kept { answer: answer.clone(), heard: Instant::now() });
        }
        tokio::spawn(give_up(id, pending.clone()));
        true
    }
}

impl Ended {
    /// Answers who asked for the compaction, once its reason came where it failed.
    pub(super) fn answer(self, pending: &Pending) {
        if self.state == CompactionState::Done {
            return answer(&self.session, pending);
        }
        let pending = pending.clone();
        tokio::spawn(async move {
            tokio::time::sleep(REASON).await;
            answer(&self.session, &pending);
        });
    }
}

/// What `update` says of a compaction, and why it failed, if it is text of Kimi Code's own: that names no message, as
/// the model's does. `runs`: whether one runs already.
fn said(update: &Value, runs: bool) -> Option<(CompactionState, Option<String>)> {
    let own = update["sessionUpdate"] == "agent_message_chunk" && update["messageId"].is_null();
    let words = update["content"]["text"].as_str().filter(|_| own)?;
    if BEGAN.iter().any(|began| words.starts_with(began)) {
        return Some((CompactionState::Running, None));
    }
    if words.starts_with(DONE) {
        return Some((CompactionState::Done, None));
    }
    if words == CANCELLED {
        return Some((CompactionState::Failed, None));
    }
    // One refused because another runs says nothing of that one.
    let error = words.strip_prefix(FAILED).or_else(|| words.strip_prefix(REFUSED).filter(|_| !runs))?;
    Some((CompactionState::Failed, Some(error.to_owned())))
}

/// Something was heard of `session`, whose compaction runs.
fn heard(session: &str, pending: &Pending) {
    for asked in pending.locked().values_mut().filter_map(|waiter| waiter.compaction.as_mut()) {
        if let Some(kept) = asked.kept.as_mut().filter(|_| asked.session == session) {
            kept.heard = Instant::now();
        }
    }
}

/// Hands on the answers kept for the compaction of `session`.
fn answer(session: &str, pending: &Pending) {
    let over = |waiter: &Waiter| {
        waiter.compaction.as_ref().is_some_and(|asked| asked.session == session && asked.kept.is_some())
    };
    for (_, waiter) in pending.locked().extract_if(|_, waiter| over(waiter)) {
        if let Some(kept) = waiter.compaction.and_then(|asked| asked.kept) {
            let _ = waiter.answer.send(Ok(kept.answer));
        }
    }
}

/// Fails request `id`, whose answer is kept, once nothing was heard of its session for [`LONGEST`].
async fn give_up(id: i64, pending: Pending) {
    loop {
        let kept = |waiter: &Waiter| waiter.compaction.as_ref()?.kept.as_ref().map(|kept| kept.heard);
        let Some(heard) = pending.locked().get(&id).and_then(kept) else { return };
        if heard.elapsed() >= LONGEST {
            break;
        }
        tokio::time::sleep_until(heard + LONGEST).await;
    }
    let waiter = pending.locked().remove(&id);
    if let Some(waiter) = waiter {
        let message = "it never said that it was done summarizing the conversation";
        let error = json!({"code": INTERNAL_ERROR, "message": message, "data": {"errorKind": NO_ANSWER}});
        let _ = waiter.answer.send(Err(error));
    }
}

impl Acp {
    /// Whether the agent answered request `id` already but still runs the compaction it asked for, which no cancel
    /// reaches: only stopping the agent does ([`kimi`](self)).
    pub fn compacts_on(&self, id: i64) -> bool {
        let kept = |waiter: &Waiter| waiter.compaction.as_ref().is_some_and(|asked| asked.kept.is_some());
        self.pending.locked().get(&id).is_some_and(kept)
    }
}
