//! Which cloud this computer uses, the address a person saves, and turning the cloud on or off.
//!
//! `MANEKI_CLOUD=off` wins, then the switch in settings, then `MANEKI_CLOUD_URL`, then the
//! saved `cloud_url`, then the build's cloud.
//!
//! A private relay's registration token is kept apart from its address (kv `cloud_relay_token`,
//! or `MANEKI_CLOUD_TOKEN` beside `MANEKI_CLOUD_URL`), so it never sits in a URL, shell history
//! or the address `hello` publishes.

use super::cloud::{self, CloudStatus};
use crate::environment::Environment;
use crate::hub::Hub;
use crate::store::Store;
use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::Value;

/// kv: `false` while Reach from anywhere is off here.
const ENABLED: &str = "cloud_enabled";
/// kv: the relay address a person saved, and that relay's registration token.
const SAVED_URL: &str = "cloud_url";
const SAVED_TOKEN: &str = "cloud_relay_token";

/// Whose relay this is. Accounts, access requests, public webhooks and the screen's TURN exist
/// only in the Codync cloud, so the host never takes them from a private relay.
#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RelayKind {
    /// A Codync cloud: this build's, a saved official address, or one `MANEKI_CLOUD_URL` names
    /// without a token (a Codync cloud you develop or run yourself).
    #[default]
    Codync,
    /// An owner-run `private-relay/`: a saved address, or `MANEKI_CLOUD_URL` with `MANEKI_CLOUD_TOKEN`.
    Private,
}

/// The cloud in use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub url: String,
    /// The private relay's registration token, sent only when enrolling (`Maneki-Relay-Token`).
    pub token: Option<String>,
    pub kind: RelayKind,
}

/// Where an address can come from, with the token kept beside it.
#[derive(Clone, Copy, Default)]
struct Candidate<'a> {
    url: Option<&'a str>,
    token: Option<&'a str>,
}

/// The cloud in use: its public address, its kind, and the registration token when it has one.
pub fn current(store: &Store) -> Option<Address> {
    if store.kv_get(ENABLED).as_deref() == Some("false") {
        return None;
    }
    when_on(store)
}

/// The cloud this computer uses with Reach from anywhere on. `MANEKI_CLOUD=off` keeps it off whatever the switch says.
pub fn when_on(store: &Store) -> Option<Address> {
    let off = std::env::var("MANEKI_CLOUD").is_ok_and(|v| v == "off");
    let (env_url, env_token) = (std::env::var("MANEKI_CLOUD_URL").ok(), std::env::var("MANEKI_CLOUD_TOKEN").ok());
    let (saved_url, saved_token) = (store.kv_get(SAVED_URL), store.kv_get(SAVED_TOKEN));
    resolve(
        off,
        Candidate { url: env_url.as_deref(), token: env_token.as_deref() },
        Candidate { url: saved_url.as_deref(), token: saved_token.as_deref() },
        Environment::current().cloud_url(),
    )
}

/// The cloud a Codync Cloud computer's keeper gets its vault key from: `MANEKI_CLOUD_URL`, else this build's.
#[cfg(unix)]
pub fn keeper_cloud_url() -> String {
    let env = std::env::var("MANEKI_CLOUD_URL").ok();
    let builtin = Environment::current().cloud_url();
    resolve(false, Candidate { url: env.as_deref(), token: None }, Candidate::default(), builtin)
        .map_or_else(|| builtin.to_owned(), |address| address.url)
}

/// The cloud base URL in use, or `None` when the cloud is off.
pub fn url(store: &Store) -> Option<String> {
    current(store).map(|address| address.url)
}

/// `off` wins. Otherwise the first valid candidate, then `builtin`. An illegal candidate is skipped.
/// Each address carries only its own token: the saved token is never sent to an env URL.
fn resolve(off: bool, env: Candidate, saved: Candidate, builtin: &str) -> Option<Address> {
    if off {
        return None;
    }
    let token = |c: Candidate| c.token.filter(|token| valid_token(token)).map(str::to_owned);
    if let Some(url) = env.url.and_then(parse_url) {
        // A relay token marks a private relay: the Codync cloud never asks for one.
        let kind = if env.token.is_some_and(|t| !t.trim().is_empty()) { RelayKind::Private } else { RelayKind::Codync };
        return Some(Address { url, token: token(env), kind });
    }
    if let Some(url) = saved.url.and_then(parse_url) {
        let official = [Environment::Main, Environment::Dev].iter().any(|e| e.cloud_url() == url);
        let kind = if official { RelayKind::Codync } else { RelayKind::Private };
        return Some(Address { url, token: token(saved), kind });
    }
    let url = parse_url(builtin).unwrap_or_else(|| builtin.to_owned());
    Some(Address { url, token: None, kind: RelayKind::Codync })
}

/// https, or plain http to this computer (local dev). No user name, password, path, query or fragment.
pub(crate) fn parse_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let parsed = reqwest::Url::parse(&format!("{trimmed}/")).ok()?;
    let local = matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !(parsed.scheme() == "https" || (parsed.scheme() == "http" && local))
    {
        return None;
    }
    let host = parsed.host_str()?;
    let port = parsed.port().map_or(String::new(), |port| format!(":{port}"));
    Some(format!("{}://{host}{port}", parsed.scheme()))
}

/// What the private relay accepts (`MANEKI_PRIVATE_RELAY_TOKEN`): 16 to 256 visible ASCII characters.
fn valid_token(token: &str) -> bool {
    (16..=256).contains(&token.len()) && token.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

/// What `setCloudUrl` does with the saved registration token.
#[derive(Debug, PartialEq, Eq)]
pub enum TokenChange {
    /// Keep it while the address stays the same; a new address drops it, since a token belongs to one relay.
    Keep,
    Clear,
    Set(String),
}

impl TokenChange {
    /// `setCloudUrl`'s `token`: absent keeps the saved token for the same address; null or blank clears it.
    pub fn from_json(token: Option<&Value>) -> Result<Self> {
        Ok(match token {
            None => Self::Keep,
            Some(Value::Null) => Self::Clear,
            Some(Value::String(token)) if token.trim().is_empty() => Self::Clear,
            Some(Value::String(token)) => Self::Set(token.trim().to_owned()),
            Some(_) => bail!("`token` must be a string"),
        })
    }
}

/// Writes which cloud is in use into the status. Only the Codync cloud has an account owner.
pub fn show(s: &mut CloudStatus, address: Option<&Address>) {
    s.enabled = address.is_some();
    s.url = address.map(|a| a.url.clone());
    s.token_set = address.is_some_and(|a| a.token.is_some());
    s.relay = address.map(|a| a.kind).unwrap_or_default();
    if s.relay == RelayKind::Private {
        s.owner = None;
    }
}

/// `setCloud`: turns the cloud on or off; the relay restarts.
pub fn set_cloud(hub: &Hub, enabled: bool) -> Result<CloudStatus> {
    hub.store.kv_set(ENABLED, if enabled { "true" } else { "false" })?;
    Ok(restart(hub))
}

/// `setCloudUrl`: points this computer at a cloud, or clears the saved URL (and its token) so the
/// build's cloud is used again. Empty and null clear it. An illegal URL or token is refused and
/// changes nothing. The relay restarts either way. Local only.
pub fn set_cloud_url(hub: &Hub, raw: Option<&str>, token: TokenChange) -> Result<CloudStatus> {
    match raw.map(str::trim).filter(|u| !u.is_empty()) {
        None => {
            hub.store.kv_delete(SAVED_URL)?;
            hub.store.kv_delete(SAVED_TOKEN)?;
        }
        Some(raw) => {
            if raw.contains('@') {
                bail!("Enter the relay token in its own field, not in the address.");
            }
            let Some(url) = parse_url(raw) else {
                bail!("That relay address isn't a usable cloud URL.");
            };
            let same = hub.store.kv_get(SAVED_URL).as_deref() == Some(url.as_str());
            match token {
                TokenChange::Set(token) if !valid_token(&token) => {
                    bail!("A relay token is 16 to 256 visible characters, with no spaces.");
                }
                TokenChange::Set(token) => hub.store.kv_set(SAVED_TOKEN, &token)?,
                TokenChange::Keep if same => {}
                TokenChange::Keep | TokenChange::Clear => hub.store.kv_delete(SAVED_TOKEN)?,
            }
            hub.store.kv_set(SAVED_URL, &url)?;
        }
    }
    Ok(restart(hub))
}

/// Shows the new choice and restarts the relay on it.
fn restart(hub: &Hub) -> CloudStatus {
    let address = current(&hub.store);
    cloud::update_status(hub, |s| show(s, address.as_ref()));
    hub.cloud.config.send_modify(|g| *g += 1);
    // The Network page's cloud assistants show only while the account's cloud can be reached.
    crate::network::emit(hub);
    hub.cloud.status()
}
