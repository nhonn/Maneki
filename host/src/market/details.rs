//! `connectorDetails`: what an installed connector's page shows. How it was installed, how it signs in, whether it
//! needs Reconnect, and the tools a fresh start of it lists. Never a header or environment value, a token, a
//! command's arguments or a URL's query: any of them can hold a key.

use super::{Connector, composio, health, verify};
use crate::store::Store;
use anyhow::{Result, anyhow};
use serde::Serialize;
use serde_json::{Value, json};

/// The most tools a page lists, and how much of each description.
const MAX_TOOLS: usize = 100;
const MAX_DESCRIPTION: usize = 300;

/// How it was installed (`connector_details_opened`'s `source`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// From the MCP Registry.
    Registry,
    /// Added by URL.
    Remote,
    /// Added as a command on this computer.
    Local,
    /// An app connected through Composio.
    Composio,
}

/// How it signs in (`connector_details_opened`'s `signIn`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SignIn {
    OAuth,
    /// Saved keys: header or environment values.
    Key,
    None,
}

impl Source {
    fn of(c: &Connector) -> Self {
        if c.registry_name.is_some() {
            Self::Registry
        } else if c.command.is_some() {
            Self::Local
        } else {
            Self::Remote
        }
    }
}

impl SignIn {
    fn of(c: &Connector) -> Self {
        if c.oauth.is_some() {
            Self::OAuth
        } else if c.env.is_empty() && c.headers.is_empty() {
            Self::None
        } else {
            Self::Key
        }
    }
}

/// Connector `id`'s page. Starts it to list its tools (as `connectorVerify` does); a start that fails is the
/// page's `error`, not this call's.
pub async fn details(store: &Store, id: &str, port: u16) -> Result<Value> {
    if let Some(toolkit) = id.strip_prefix(composio::PREFIX) {
        let app = composio::connections(store)?
            .into_iter()
            .find(|c| c.toolkit == toolkit)
            .ok_or_else(|| anyhow!("unknown connector"))?;
        return Ok(json!({
            "id": id, "name": app.name, "source": Source::Composio, "registryName": null, "url": null,
            "command": null, "signIn": SignIn::None, "keys": [], "auth": "none", "needsReconnect": !app.active(),
            "health": null, "tools": [], "toolCount": null, "error": null,
        }));
    }
    let c = super::connectors(store)?.into_iter().find(|c| c.id == id).ok_or_else(|| anyhow!("unknown connector"))?;
    let checked = verify::tools(store, &c, port).await;
    checked_page(store, c, checked)
}

/// The page of `c` after its check answered `checked`. The check may have renewed or ended an OAuth sign-in, so the
/// connector is read again and `auth` agrees with `health`.
fn checked_page(store: &Store, c: Connector, checked: Result<Vec<Value>>) -> Result<Value> {
    let (tools, error) = match checked {
        Ok(tools) => (tools, None),
        Err(e) => (vec![], Some(codync_agent::acp::truncate(&format!("{e:#}"), 300))),
    };
    let c = super::connectors(store)?.into_iter().find(|saved| saved.id == c.id).unwrap_or(c);
    let mut page = page(store, &c);
    page["toolCount"] = (error.is_none()).then_some(tools.len()).into();
    page["tools"] = tools.iter().take(MAX_TOOLS).map(tool).collect();
    page["error"] = error.into();
    Ok(page)
}

/// Everything but the tools, read as saved (health after the check above, which may have just recorded it).
fn page(store: &Store, c: &Connector) -> Value {
    let mut listed = c.public();
    health::annotate(store, c, &mut listed);
    json!({
        "id": c.id,
        "name": c.name,
        "description": c.description,
        "source": Source::of(c),
        "registryName": c.registry_name,
        "url": c.public_url(),
        "command": c.command,
        "signIn": SignIn::of(c),
        "keys": listed["keys"],
        "auth": listed["auth"],
        "canSignIn": listed["canSignIn"],
        "needsReconnect": listed["needsReconnect"],
        "health": listed["health"],
    })
}

/// A tool's name and the start of its description.
fn tool(t: &Value) -> Value {
    let description = t["description"].as_str().unwrap_or_default();
    json!({"name": t["name"].as_str().unwrap_or_default(), "description": codync_agent::acp::truncate(description, MAX_DESCRIPTION)})
}
