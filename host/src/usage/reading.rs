//! What the agents' usage readers take from the host: an agent started the way bots start it, the session kept for
//! its readings, and how each check ended, for usage analytics.

use crate::LockExt;
use crate::agent::auth;
use crate::analytics::{self, Event};
use crate::hub::Hub;
use futures::future::BoxFuture;
use maneki_agent::usage::{App, Stage, Started};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Mutex;

/// Agents whose last reading failed, so a failure is reported once, not every poll.
static FAILING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Agents and the reasons their readings were skipped this run, so a skip is reported once, not every poll.
static SKIPPED: Mutex<BTreeSet<(String, Stage)>> = Mutex::new(BTreeSet::new());

impl App for Hub {
    fn start<'a>(
        &'a self,
        backend: &'a str,
        extra: &'a [(&'a str, &'a str)],
    ) -> BoxFuture<'a, anyhow::Result<Started>> {
        Box::pin(async move {
            let auth::Started { acp, inbox, init, .. } = auth::start_with(&self.store, backend, None, extra).await?;
            Ok(Started { acp, inbox, init, dir: auth::probe_dir() })
        })
    }

    fn kept_session(&self, backend: &str) -> Option<String> {
        self.store.kv_get(&session_key(backend))
    }

    fn keep_session(&self, backend: &str, id: &str) -> anyhow::Result<()> {
        self.store.kv_set(&session_key(backend), id)
    }

    /// For usage analytics (`usage_read_failed`, `usage_read_skipped`): a failure or a skip once, not on every poll.
    fn report(&self, agent: &str, check: Result<(), Stage>) {
        self.report_failure(agent, agent, check);
    }
}

impl Hub {
    /// Reports a failure under `key` (the agent, or one of its login profiles) once, as `agent`'s; whether a failure
    /// was sent now. A reading that stopped where it was expected to ([`Stage::skipped`]: no usage command, no login it
    /// can use) is no failure: it goes out once per run as `usage_read_skipped`.
    fn report_failure(&self, key: &str, agent: &str, check: Result<(), Stage>) -> bool {
        let Err(stage) = check else {
            FAILING.locked().remove(key);
            return false;
        };
        if stage.skipped() {
            FAILING.locked().remove(key);
            self.report_skip(key, agent, stage);
            return false;
        }
        tracing::debug!(agent, key, ?stage, "couldn't read the agent's usage");
        let first = FAILING.locked().insert(key.to_owned());
        if first {
            let properties = json!({"agent": agent, "stage": stage});
            analytics::capture(self, Event::UsageReadFailed, properties.as_object().cloned().unwrap_or_default());
        }
        first
    }

    fn report_skip(&self, key: &str, agent: &str, reason: Stage) {
        tracing::debug!(agent, key, ?reason, "usage reading skipped");
        if SKIPPED.locked().insert((key.to_owned(), reason)) {
            let properties = json!({"agent": agent, "reason": reason});
            analytics::capture(self, Event::UsageReadSkipped, properties.as_object().cloned().unwrap_or_default());
        }
    }
}

fn session_key(backend: &str) -> String {
    format!("usage.session.{backend}")
}

fn profile_session_key(backend: &str, profile: &str) -> String {
    format!("usage.session.{backend}.{profile}")
}

/// An agent started on one login profile: its own environment, session and failure report.
pub(super) struct ProfileApp<'a> {
    hub: &'a Hub,
    profile: &'a str,
}

impl<'a> ProfileApp<'a> {
    pub(super) fn new(hub: &'a Hub, profile: &'a str) -> Self {
        Self { hub, profile }
    }
}

impl App for ProfileApp<'_> {
    fn start<'a>(
        &'a self,
        backend: &'a str,
        extra: &'a [(&'a str, &'a str)],
    ) -> BoxFuture<'a, anyhow::Result<Started>> {
        let profile = self.profile;
        Box::pin(async move {
            let auth::Started { acp, inbox, init, .. } =
                auth::start_with(&self.hub.store, backend, Some(profile), extra).await?;
            Ok(Started { acp, inbox, init, dir: auth::probe_dir() })
        })
    }

    fn kept_session(&self, backend: &str) -> Option<String> {
        self.hub.store.kv_get(&profile_session_key(backend, self.profile))
    }

    fn keep_session(&self, backend: &str, id: &str) -> anyhow::Result<()> {
        self.hub.store.kv_set(&profile_session_key(backend, self.profile), id)
    }

    fn report(&self, agent: &str, check: Result<(), Stage>) {
        self.hub.report_failure(&maneki_agent::usage::profile_key(agent, self.profile), agent, check);
    }
}
