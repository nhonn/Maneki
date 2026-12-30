//! Calls to a Codync host on a loopback port: the one here, or another computer's at this end of its tunnel.

use anyhow::{Context as _, Result, anyhow, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// An update check downloads a release's details first.
const CALL: Duration = Duration::from_mins(1);
/// What is asked again every moment; closing the app waits at most this long for one.
const QUESTION: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Host {
    base: String,
    token: String,
}

/// `/health`: public, so it proves nothing about who answers.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub computer_id: String,
    /// Bots are at work, or something is being installed: a restart would cut them off.
    #[serde(default)]
    pub busy: bool,
}

/// A browser or phone asking to get in, by either way in.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    pub request_id: String,
    pub device_name: String,
    pub platform: String,
    pub email: Option<String>,
    /// The six digits the device shows too; an account's device has none until both sides are ready.
    pub code: Option<String>,
    /// Only a pairing says these: whether it can bring the computer into the device's account, and stay out of it.
    #[serde(default)]
    pub can_join: bool,
    #[serde(default)]
    pub phone_only: bool,
    #[serde(default)]
    pub removes: Vec<String>,
    /// It came by a pairing link, not through the computer's account.
    #[serde(skip)]
    pub is_pairing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Deny,
    Approve,
    /// Approve, and bring the computer into the device's account.
    Join,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    pub current_version: String,
    pub method: String,
    pub automatic: bool,
    pub state: UpdateState,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    pub phase: String,
    pub available_version: Option<String>,
    pub error: Option<String>,
}

impl Pairing {
    pub fn is_over(&self) -> bool {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        now.as_millis() >= self.expires_at.into()
    }
}

/// A one-time way in for a browser.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pairing {
    #[serde(rename = "pairingUrl")]
    pub url: String,
    pub short_code: Option<String>,
    /// Milliseconds since 1970.
    expires_at: u64,
}

fn agent(timeout: Duration) -> ureq::Agent {
    // Loopback only: never through a proxy of the user's, never on to wherever a redirect points.
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

pub fn health(port: u16, timeout: Duration) -> Result<Health> {
    Ok(agent(timeout).get(format!("http://127.0.0.1:{port}/health")).call()?.body_mut().read_json()?)
}

impl Host {
    pub fn new(port: u16, token: String) -> Self {
        Self { base: format!("http://127.0.0.1:{port}"), token }
    }

    fn call<T: DeserializeOwned>(&self, method: &str, body: &Value) -> Result<T> {
        self.call_within(CALL, method, body)
    }

    fn ask<T: DeserializeOwned>(&self, method: &str) -> Result<T> {
        self.call_within(QUESTION, method, &json!({}))
    }

    fn call_within<T: DeserializeOwned>(&self, limit: Duration, method: &str, body: &Value) -> Result<T> {
        let mut res = agent(limit)
            .post(format!("{}/api/{method}", self.base))
            .header("Authorization", format!("Bearer {}", self.token))
            .send_json(body)
            .context("codync-host isn't answering")?;
        let status = res.status();
        let answer: Value = res.body_mut().read_json().context("codync-host gave an answer that can't be read")?;
        if !status.is_success() {
            let error = &answer["error"];
            let message = error["message"].as_str().or_else(|| error.as_str());
            bail!("{}", message.map_or_else(|| format!("codync-host answered {status}"), str::to_owned));
        }
        serde_json::from_value(answer).context("codync-host gave an answer that can't be read")
    }

    pub fn asks(&self) -> Result<Vec<Ask>> {
        #[derive(Deserialize)]
        struct Requests {
            requests: Vec<Ask>,
        }
        let pairings: Requests = self.ask("pairingRequests")?;
        let access: Requests = self.ask("accessRequests")?;
        let pairings = pairings.requests.into_iter().map(|ask| Ask { is_pairing: true, ..ask });
        Ok(pairings.chain(access.requests).collect())
    }

    pub fn answer(&self, ask: &Ask, answer: Answer) -> Result<()> {
        let approve = answer != Answer::Deny;
        let (method, body) = if ask.is_pairing {
            let join = approve.then_some(answer == Answer::Join);
            ("decidePairing", json!({"requestId": ask.request_id, "approve": approve, "join": join}))
        } else {
            ("decideAccessRequest", json!({"requestId": ask.request_id, "approve": approve}))
        };
        self.call::<Value>(method, &body).map(drop)
    }

    pub fn pairing(&self) -> Result<Pairing> {
        self.call("pairing", &json!({"shortCode": true}))
    }

    pub fn update_status(&self) -> Result<Update> {
        self.ask("hostUpdateStatus")
    }

    pub fn check_update(&self) -> Result<Update> {
        self.call("checkHostUpdate", &json!({}))
    }

    pub fn set_automatic_updates(&self, enabled: bool) -> Result<Update> {
        self.call("setHostAutomaticUpdates", &json!({"enabled": enabled}))
    }

    pub fn install_update(&self, force: bool) -> Result<()> {
        self.call::<Value>("installHostUpdate", &json!({"force": force})).map(drop)
    }

    pub fn track(&self, event: &Value) -> Result<()> {
        self.call_within::<Value>(QUESTION, "track", event).map(drop)
    }

    pub fn is_busy(&self) -> Result<bool> {
        let port = self.base.rsplit(':').next().and_then(|p| p.parse().ok()).ok_or_else(|| anyhow!("no port"))?;
        Ok(health(port, Duration::from_secs(5))?.busy)
    }
}
