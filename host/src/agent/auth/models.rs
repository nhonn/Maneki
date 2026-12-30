//! The models an agent offers, read from a session it opens for that alone.

use super::{Started, agent::start_for_models, probe_dir};
use crate::LockExt;
use anyhow::{Result, bail};
use maneki_agent::acp::Incoming;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::OnceCell;

type InFlightKey = (String, Option<String>);

/// Model lists being fetched, by agent and login profile: a settings screen asks for one from several places at once
/// (the model picker, Permissions), and each would otherwise start the agent. An ask after one came fetches afresh.
#[derive(Default)]
pub struct InFlight(Mutex<HashMap<InFlightKey, Slot>>);

/// One fetch's answer, for every ask that came while it ran (a failure as its text).
type Slot = Arc<OnceCell<Result<Value, String>>>;

impl InFlight {
    pub(crate) async fn get(
        &self,
        backend: &str,
        login_profile: Option<&str>,
        fetch: impl Future<Output = Result<Value>>,
    ) -> Result<Value> {
        let key = (backend.to_owned(), login_profile.map(str::to_owned));
        let slot = self.0.locked().entry(key.clone()).or_default().clone();
        let answer = slot
            .get_or_init(|| async {
                let answer = fetch.await.map_err(|e| format!("{e:#}"));
                self.0.locked().remove(&key);
                answer
            })
            .await;
        answer.clone().map_err(anyhow::Error::msg)
    }
}

/// The agent gave no list within the minute it has (`model_list_fetched`'s `timed_out`).
#[derive(Debug)]
pub struct TimedOut;

impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The agent took too long to list its models.")
    }
}

impl std::error::Error for TimedOut {}

/// Discover the agent's advertised models in an isolated, prompt-free session.
/// This uses the same credentials as actual bot sessions and never reads project files, and doesn't install the agent.
pub async fn models(hub: &Arc<crate::hub::Hub>, backend: &str, login_profile: Option<&str>) -> Result<Value> {
    let login_profile = login_profile.filter(|s| !s.is_empty());
    super::open_vault(hub, backend, login_profile).await?;
    let running = crate::agent::login_profiles::hold(&hub.store, backend, login_profile)?;
    let Started { acp, mut inbox, report, .. } = start_for_models(&hub.store, backend, login_profile).await?;
    crate::analytics::agent_server_started(hub, backend, report);
    let result = tokio::time::timeout(Duration::from_mins(1), async {
        let request = acp.request("session/new", json!({"cwd": probe_dir(), "mcpServers": []}));
        tokio::pin!(request);
        let session = loop {
            tokio::select! {
                result = &mut request => break result?,
                incoming = inbox.recv() => match incoming {
                    Some(Incoming::Request(request)) => {
                        request.refuse(maneki_agent::acp::METHOD_NOT_FOUND, "not supported during model discovery").await?;
                    }
                    Some(Incoming::Notification { .. } | Incoming::Update(_)) => {}
                    Some(Incoming::Closed { .. }) | None => bail!("agent closed during model discovery"),
                }
            }
        };
        maneki_agent::acp::models::catalog(&acp, &session, backend).await
    })
    .await;
    acp.kill().await;
    drop(running);
    let mut catalog = result.map_err(|_| TimedOut)??;
    offer_own_modes(&mut catalog);
    Ok(catalog)
}

/// An agent that lists no modes is offered Codync's two instead, in the same place: Ask (what it asks about waits
/// for the user) and Approve automatically (`maneki_agent::modes::{ASK, APPROVE}`).
fn offer_own_modes(catalog: &mut Value) {
    if catalog["modes"].as_array().is_none_or(Vec::is_empty) {
        catalog["modes"] = own_modes();
    }
}

/// The model list of a bot's own command (`custom`), which only its sessions can tell: no models, and Codync's two
/// modes, so its Permissions still choose between asking and approving.
pub fn custom_models() -> Value {
    json!({"models": [], "modes": own_modes()})
}

fn own_modes() -> Value {
    json!([
        {"id": maneki_agent::modes::ASK, "name": "Ask me",
         "description": "You'll get an approval card and a notification whenever the agent asks."},
        {"id": maneki_agent::modes::APPROVE, "name": "Approve automatically",
         "description": "Tool requests are approved automatically. Your agent's own settings (like Claude Code's permission rules) still apply."},
    ])
}
