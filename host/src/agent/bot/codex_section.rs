//! Codex's own app lists every session kept in its folder, a bot's among the user's own chats. A bot's new Codex
//! session is put in a "Maneki" section there (`threadSection/*` of Codex's API), so that list tells them apart.
//! It goes there once, on the first reply or, for a silent turn, when it finishes, and stays where
//! the user moves it after that. A section the user removed comes back with the next new session.

use super::{Actor, Adapter};
use crate::agent::CODEX_CLIENT;
use crate::analytics::{self, Event};
use anyhow::Result;
use maneki_agent::acp::Acp;
use maneki_agent::backends;
use maneki_agent::codex_app::{self, SectionStep};
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::error::Elapsed;

const SECTION: &str = "Maneki";
const TIMEOUT: Duration = Duration::from_secs(20);
/// One at a time: two sessions filed at once would each make the section.
static FILING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The new Codex sessions that aren't in the section yet.
#[derive(Default)]
pub(super) struct Unfiled(HashSet<String>);

impl Unfiled {
    /// Notes a session the agent just opened. Never one it loaded again: that one was noted when it was new, and
    /// is the user's to place since.
    pub(super) fn opened(&mut self, adapter: Adapter, session: &str) {
        if adapter == Adapter::Codex {
            self.0.insert(session.to_owned());
        }
    }

    /// The session to file when `turn_session` replies or finishes, whichever happens first.
    fn due(&mut self, turn_session: Option<&str>) -> Option<String> {
        self.0.take(turn_session?)
    }
}

impl Actor {
    /// Files a new Codex session in the background once its first prompt has reached the agent.
    pub(super) fn file_codex_session(&mut self) {
        let Some(thread) = self.unfiled.due(self.turn_session.as_deref()) else { return };
        if backends::agent_checks_off() {
            return;
        }
        let home = self.conn.as_ref().and_then(|conn| conn.codex_home.clone());
        let env: Vec<_> = home.into_iter().map(|home| ("CODEX_HOME".to_owned(), home)).collect();
        let hub = self.hub.clone();
        tokio::spawn(async move {
            let outcome = file_with(move || codex_app::start(&env), &thread, TIMEOUT).await;
            let mut properties = json!({"outcome": outcome.word()});
            if let Outcome::Failed(step) = outcome {
                properties["error"] = step.word().into();
            }
            analytics::capture(&hub, Event::CodexSessionFiled, properties.as_object().cloned().unwrap_or_default());
        });
    }
}

/// How filing a session ended (`codex_session_filed`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Filed,
    /// No Codex CLI on the computer, or one from before sections.
    Unsupported,
    Failed(Failure),
}

impl Outcome {
    fn word(self) -> &'static str {
        match self {
            Self::Filed => "filed",
            Self::Unsupported => "unsupported",
            Self::Failed(_) => "failed",
        }
    }
}

/// The step filing failed at (the event's `error`). A request's error carries its step as context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    /// Codex's API didn't start, or refused the handshake.
    Start,
    Timeout,
    Step(SectionStep),
}

impl Failure {
    fn word(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Timeout => "timeout",
            Self::Step(step) => step.word(),
        }
    }

    /// The step `error` came from: the one it carries, else `codex_app::session`'s own.
    fn of(error: &anyhow::Error) -> Self {
        match error.downcast_ref::<SectionStep>() {
            Some(&step) => Self::Step(step),
            None if error.is::<Elapsed>() => Self::Timeout,
            None => Self::Start,
        }
    }
}

async fn file_with(
    start: impl FnOnce() -> Result<Option<Arc<Acp>>> + Send + 'static,
    thread: &str,
    timeout: Duration,
) -> Outcome {
    let _one_at_a_time = FILING.lock().await;
    let filed = codex_app::session(start, CODEX_CLIENT, timeout, async |client| {
        codex_app::move_to_section(client, thread, SECTION).await
    })
    .await;
    match filed {
        Ok(Some(true)) => Outcome::Filed,
        Ok(Some(false) | None) => Outcome::Unsupported,
        Err(error) => {
            let step = Failure::of(&error);
            let error = format!("{error:#}");
            tracing::warn!(step = step.word(), error, "couldn't put the bot's session in Codex's Codync section");
            Outcome::Failed(step)
        }
    }
}
