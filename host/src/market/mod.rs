//! The marketplace behind the phone's Plugins screen:
//!
//! - **Connectors** are MCP servers, found in the official MCP Registry
//!   (<https://registry.modelcontextprotocol.io>) or added by hand. They're
//!   installed once per computer and handed to the agent as `mcpServers` when a
//!   bot that has them turned on starts or resumes its session.
//! - **Apps** are connected through Composio and listed as `composio-*`
//!   connectors; see `composio`.
//! - **Skills** are instruction folders (a `SKILL.md` plus any files it uses),
//!   from <https://github.com/anthropics/skills> or written in Codync (by the
//!   user, or by a bot with `chat::skills`), kept in
//!   `~/.codync/skills/<id>`. A bot that has one turned on is told where it is
//!   and reads it when the task calls for it.
//! - **Agents** come from the ACP registry; see `backends`.
//!
//! Registry and GitHub JSON is untrusted input: names become ids and paths, so
//! they're reduced to a safe slug first. Secret values (API keys, tokens) stay
//! on this computer; listings only say which keys are set. On a Codync Cloud
//! computer, remote connectors' secrets are its keeper's: see `connector_keeper`.

pub mod agent_sign_in;
pub mod composio;
pub mod connector_update;
pub mod details;
pub mod folder_trust;
pub mod health;
pub mod logins;
pub mod oauth;
pub mod passwords;
pub mod requests;
pub mod runtime;
pub mod told;
pub mod unavailable;
pub mod vault;
pub mod verify;

mod asked;
mod command_line;
mod connector_keeper;
mod custom;
mod install;
mod registry;
mod remote_update;
mod skills;
mod updates;

pub(crate) use asked::slash_words;
pub use asked::{Askable, SkillsAsked, Words, asked_skills, expand_command, slash_command};
pub use connector_update::update_connector;
pub use custom::add_custom_connector;
pub use install::{InstallRefused, import_connectors, install_connector, list_connectors, remove_connector};
pub use registry::{browse_connectors, connector_info, refresh_first_page};
pub use skills::{
    add_custom_skill, browse_skills, install_skill, list_skills, remove_skill, skill_details, skills_brief,
    turn_on_installed_once, update_custom_skill,
};
pub(crate) use skills::{body as skill_body, front_matter};

pub use updates::{automatic_loop, refresh_connector};

use crate::LockExt;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const MCP_REGISTRY: &str = "https://registry.modelcontextprotocol.io/v0/servers";
const SKILLS_REPO: &str = "anthropics/skills";
const UA: &str = concat!("codync-host/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(15);
/// Registry search is slow (often 20-30 s); lookups by name are fast.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(45);

/// The largest value a connector keeps in its environment or headers.
pub const MAX_CREDENTIAL_BYTES: usize = 64 * 1024;

// MARK: stored items

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Connector {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The MCP Registry name it was installed from, if any.
    #[serde(default)]
    pub registry_name: Option<String>,
    /// stdio servers: the command the agent spawns.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Remote (streamable HTTP) servers.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Remote servers that want sign-in; see `oauth`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<oauth::OAuth>,
    /// Changes when a remote URL or headers are edited, invalidating in-flight sign-ins.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_revision: String,
}

impl Connector {
    /// Retires this connection's sign-ins, keeper grants and running proxies: call it on every remote
    /// URL or header change.
    pub fn new_auth_revision(&mut self) {
        self.auth_revision = uuid::Uuid::new_v4().to_string();
    }

    /// Its URL without credentials, query or fragment, which can carry a key.
    pub fn public_url(&self) -> Option<String> {
        self.url.as_deref().and_then(|raw| reqwest::Url::parse(raw).ok()).map(|mut url| {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        })
    }

    /// ACP `McpServer`. Remote servers run through this host's `remote` proxy (`codync-host mcp remote`),
    /// which keeps sign-in tokens fresh and works with agents that only speak stdio.
    /// A remote server still waiting for sign-in is left out.
    /// A local one names `bot`, whose chat hears when it can't start.
    pub fn acp(&self, exe: &std::path::Path, port: u16, bot: &str) -> Option<Value> {
        if self.command.is_some() {
            return Some(crate::mcp::acp_server(
                &self.id,
                exe,
                &["local", "--connector", &self.id, "--bot", bot],
                port,
            ));
        }
        self.url.as_ref()?;
        if self.oauth.as_ref().is_some_and(|o| !o.signed_in()) {
            return None;
        }
        Some(crate::mcp::acp_server(&self.id, exe, &["remote", "--connector", &self.id], port))
    }

    /// What clients see: everything but the secret values. `needsReconnect` here is a sign-in that ended;
    /// `health::annotate` adds a server that refused the key.
    pub fn public(&self) -> Value {
        let signed_out = self.oauth.as_ref().is_some_and(|o| !o.signed_in());
        json!({
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "registryName": self.registry_name,
            "kind": if self.command.is_some() { "local" } else { "remote" },
            "command": self.command.clone(),
            "url": self.public_url(),
            "keys": self.env.keys().chain(self.headers.keys()).collect::<Vec<_>>(),
            "auth": match &self.oauth {
                None => "none",
                Some(o) if o.signed_in() => "signedIn",
                Some(_) => "signedOut",
            },
            "needsReconnect": signed_out,
            // Set up with a token before Codync could sign in to it (GitHub): it can switch.
            "canSignIn": self.oauth.is_none() && self.url.as_deref().is_some_and(oauth::offers_sign_in),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// "anthropics/skills" or "custom".
    #[serde(default)]
    pub source: String,
    /// The bot that saved it (`chat::skills`): it's on only for that bot until the user turns it on for others,
    /// and only that bot can rewrite it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_by: Option<String>,
}

impl Skill {
    pub fn dir(&self) -> PathBuf {
        skills_dir().join(&self.id)
    }

    pub fn public(&self) -> Value {
        json!({"id": self.id, "name": self.name, "description": self.description, "source": self.source,
               "path": self.dir().join("SKILL.md").to_string_lossy()})
    }
}

fn skills_dir() -> PathBuf {
    crate::service::data_dir().join("skills")
}

/// Lowercase ASCII letters, digits and dashes; never empty, never a path.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').chars().take(48).collect::<String>();
    if out.is_empty() { "item".into() } else { out }
}

fn load<T: for<'de> Deserialize<'de>>(store: &crate::store::Store, key: &str) -> Vec<T> {
    store.kv_get(key).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

const CONNECTORS_SLOT: &str = "connectors";

pub fn connectors(store: &crate::store::Store) -> Result<Vec<Connector>> {
    vault::read(store, CONNECTORS_SLOT)?
        .map_or_else(|| Ok(Vec::new()), |s| serde_json::from_str(&s).map_err(Into::into))
}

pub fn skills(store: &crate::store::Store) -> Vec<Skill> {
    load(store, "skills")
}

/// Whether a connector or connected app was ever saved, answered without the vault.
pub fn connectors_saved(store: &crate::store::Store) -> Result<bool> {
    Ok(vault::saved(store, CONNECTORS_SLOT)? || vault::saved(store, composio::SLOT)?)
}

/// Everything a bot can turn on: installed connectors and connected apps.
pub fn connector_ids(store: &crate::store::Store) -> Result<Vec<String>> {
    Ok(list_connectors(store)?["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["id"].as_str().map(str::to_owned))
        .collect())
}

/// The bots that have this connector turned on.
pub fn bots_using(store: &crate::store::Store, id: &str) -> Result<Vec<crate::store::BotRow>> {
    let mut bots = store.bots()?;
    bots.retain(|row| !row.deleted && !row.config.is_group() && row.config.connectors.iter().any(|c| c == id));
    Ok(bots)
}

/// What the computer installs for its bots.
#[derive(Clone, Copy)]
pub enum Installed {
    Connectors,
    Skills,
}

impl Installed {
    /// What every bot gets: a skill a bot wrote stays with that bot.
    pub fn ids(self, store: &crate::store::Store) -> Result<Vec<String>> {
        match self {
            Self::Connectors => connector_ids(store),
            Self::Skills => Ok(skills(store).into_iter().filter(|s| s.written_by.is_none()).map(|s| s.id).collect()),
        }
    }
}

/// A connector or skill installed on the computer is on for every bot; each bot can turn it off.
pub fn enable_new(hub: &Arc<crate::hub::Hub>, kind: Installed, before: &[String]) -> Result<()> {
    let new: Vec<String> = kind.ids(&hub.store)?.into_iter().filter(|id| !before.contains(id)).collect();
    turn_on(hub, kind, &new, None)
}

/// Turns `ids` on for `bot`, or for every bot. One call at a time reads and writes the bots' lists, so two
/// installs can't drop each other's ids; a bot that can't take the change (its folder is gone, say) is skipped.
pub fn turn_on(hub: &Arc<crate::hub::Hub>, kind: Installed, ids: &[String], bot: Option<&str>) -> Result<()> {
    static TURN_ON: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if ids.is_empty() {
        return Ok(());
    }
    let _guard = TURN_ON.locked();
    for row in hub.store.bots()? {
        if row.deleted || row.config.is_group() || bot.is_some_and(|b| b != row.config.id) {
            continue;
        }
        let (key, mut on) = match kind {
            Installed::Connectors => ("connectors", row.config.connectors),
            Installed::Skills => ("skills", row.config.skills),
        };
        for id in ids {
            if !on.contains(id) {
                on.push(id.clone());
            }
        }
        if let Err(e) = hub.update_bot(&json!({"id": row.config.id, key: on})) {
            tracing::warn!(bot = %row.config.id, error = format!("{e:#}"), "couldn't turn on a new install");
        }
    }
    Ok(())
}

fn save<T: Serialize>(store: &crate::store::Store, key: &str, items: &[T]) -> Result<()> {
    store.kv_set(key, &serde_json::to_string(items)?)
}

/// Saves `items` and returns them as stored: on a managed computer, with the keeper's secrets replaced by placeholders.
pub fn save_connectors(store: &crate::store::Store, items: &[Connector]) -> Result<Vec<Connector>> {
    let mut items = items.to_vec();
    if crate::remote::managed::is_managed(store) {
        connector_keeper::hand_over(store, &mut items)?;
    }
    vault::write(store, CONNECTORS_SLOT, &serde_json::to_string(&items)?)?;
    Ok(items)
}

/// Serialize read/modify/write so OAuth refreshes and installations cannot replace each other.
pub fn update_connectors<T>(
    store: &crate::store::Store,
    change: impl FnOnce(&mut Vec<Connector>) -> Result<T>,
) -> Result<T> {
    update_saved(store, change).map(|(result, _)| result)
}

/// [`update_connectors`], also returning the list as stored.
fn update_saved<T>(
    store: &crate::store::Store,
    change: impl FnOnce(&mut Vec<Connector>) -> Result<T>,
) -> Result<(T, Vec<Connector>)> {
    let _guard = store.connector_lock.locked();
    let mut all = connectors(store)?;
    let result = change(&mut all)?;
    let saved = save_connectors(store, &all)?;
    Ok((result, saved))
}

fn add_connector(store: &crate::store::Store, mut c: Connector) -> Result<Value> {
    update_connectors(store, |all| {
        if c.registry_name.is_none() {
            // Recheck under the write lock: another install may have finished during OAuth discovery.
            ensure_name_available(&c.name, all, None)?;
        }
        // A registry server is installed once: installing it again replaces it under the id the bots know.
        if let Some(name) = c.registry_name.as_deref()
            && let Some(existing) = all.iter_mut().find(|x| x.registry_name.as_deref() == Some(name))
        {
            c.id.clone_from(&existing.id);
            *existing = c;
            health::clear(store, &existing.id);
            return Ok(existing.public());
        }
        c.id = unique_id(&c.name, &all.iter().map(|c| c.id.clone()).collect::<Vec<_>>());
        let public = c.public();
        all.push(c);
        Ok(public)
    })
}

/// A custom connector can't take an installed connector's name. Names are compared as
/// given, not as slugs: distinct names may share an id prefix.
fn ensure_name_available(name: &str, all: &[Connector], except_id: Option<&str>) -> Result<()> {
    if all.iter().any(|c| c.name == name && Some(c.id.as_str()) != except_id) {
        bail!(
            "A connector named \"{name}\" is already installed. Sign in to it or remove it in your library, or choose another name."
        );
    }
    Ok(())
}

pub(crate) fn unique_id(base: &str, taken: &[String]) -> String {
    let base = slug(base);
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

async fn get_json(url: &str) -> Result<Value> {
    get_json_within(url, TIMEOUT).await
}

async fn get_json_within(url: &str, timeout: Duration) -> Result<Value> {
    let res = crate::http().get(url).header("user-agent", UA).timeout(timeout).send().await?;
    if !res.status().is_success() {
        bail!("{} answered {}", url.split('/').nth(2).unwrap_or(url), res.status());
    }
    Ok(res.json().await?)
}
