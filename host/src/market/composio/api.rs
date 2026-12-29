//! Composio's HTTP API. Composio takes its key only as the `x-api-key` header on one base URL, so on a Codync Cloud
//! computer the key is its keeper's (proxied slot `composio:key`, `crate::keeper`): calls go through a grant, which
//! adds it, and the saved config holds a marker in its place.

use super::Config;
use crate::keeper::client;
use crate::keeper::record::{Keep, Record};
use crate::remote::managed::is_managed;
use crate::store::Store;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::time::Duration;

const API: &str = "https://backend.composio.dev/api/v3.1";
const TIMEOUT: Duration = Duration::from_secs(30);
const KEEPER_SLOT: &str = "composio:key";
/// A cloud computer's saved `key`: the keeper has the key. A new marker per key, so a refresh still tells one key
/// from the next (`save_refresh`).
const KEPT: &str = "keeper:";

/// Where Composio calls go, and the key they carry (none through the keeper's grant).
pub(super) struct Api {
    base: String,
    key: Option<String>,
}

impl Api {
    /// Straight to Composio with `key`.
    pub(super) fn direct(key: &str) -> Self {
        Self { base: API.to_owned(), key: Some(key.to_owned()) }
    }

    /// Composio with the key `c` was saved with.
    pub(super) fn of(store: &Store, c: &Config) -> Result<Self> {
        if c.key.starts_with(KEPT) {
            return Ok(Self { base: client::short_grant(store, KEEPER_SLOT)?, key: None });
        }
        Ok(Self::direct(&c.key))
    }
}

/// Keeps `key` for good: what the config saves as its key (on a cloud computer, a marker; the keeper has the key).
pub(super) fn keep(store: &Store, key: &str) -> Result<String> {
    if !is_managed(store) {
        return Ok(key.to_owned());
    }
    client::put_proxied(store, KEEPER_SLOT, &Record::header(API, "x-api-key", key.to_owned()), &Keep::default())?;
    Ok(format!("{KEPT}{}", uuid::Uuid::new_v4()))
}

/// Forgets the key the keeper has for Composio.
pub(super) fn forget(store: &Store) -> Result<()> {
    if is_managed(store) { client::delete(store, KEEPER_SLOT) } else { Ok(()) }
}

pub(super) async fn request(
    api: &Api,
    method: reqwest::Method,
    path: &str,
    query: &[(&str, &str)],
    body: Option<&Value>,
) -> Result<Value> {
    let url = reqwest::Url::parse_with_params(&format!("{}{path}", api.base), query)?;
    let mut req = crate::http().request(method.clone(), url).timeout(TIMEOUT);
    if let Some(key) = &api.key {
        req = req.header("x-api-key", key);
    }
    if let Some(body) = body {
        req = req.json(body);
    }
    let res = req.send().await.with_context(|| format!("can't reach Composio ({method} {path})"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        if status.as_u16() == 401 {
            bail!("Composio did not accept the API key. Reconnect in Extensions.");
        }
        bail!("Composio request failed ({status}). Check the connection and try again.");
    }
    Ok(v)
}

pub(super) async fn get(api: &Api, path: &str, query: &[(&str, &str)]) -> Result<Value> {
    request(api, reqwest::Method::GET, path, query, None).await
}

pub(super) async fn post(api: &Api, path: &str, body: &Value) -> Result<Value> {
    request(api, reqwest::Method::POST, path, &[], Some(body)).await
}
