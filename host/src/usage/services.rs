//! Which agents' usage this computer reads and shows.
//!
//! An agent shows when a bot here runs it, as its own agent or a fallback, unless the user said
//! otherwise in the Usage screen. Reading follows the same list: an agent nobody runs or asked
//! for is never started and its saved login never read. One hidden while a bot still runs it keeps
//! being read, because background work and fallbacks go by its limits.

use super::Window;
use super::reading::ProfileApp;
use crate::LockExt;
use crate::agent::CODEX_CLIENT;
use crate::agent::login_profiles;
use crate::hub::Hub;
use crate::store::Store;
use anyhow::{Context, Result};
use futures::FutureExt;
use futures::future::BoxFuture;
use maneki_agent::backends;
use maneki_agent::usage::{
    Outcome, amp, antigravity, auggie, claude, codex, copilot, cursor, grok, hermes, junie, kilo, kimi, kiro, omp,
    opencode, vibe,
};
use serde::Serialize;
use std::collections::HashSet;

/// An agent the apps can list in the Usage screen's chooser.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Service {
    pub id: &'static str,
    pub name: &'static str,
    /// The agent's ACP registry id, which its logo goes by. Without one, its `id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<&'static str>,
    pub shown: bool,
}

type ReadFromCli = fn(Vec<(String, String)>) -> BoxFuture<'static, Option<Vec<Window>>>;
type ReadFromApp = for<'a> fn(&'a Hub, &'a str, Vec<(String, String)>) -> BoxFuture<'a, Option<Vec<Window>>>;

#[derive(Clone, Copy)]
pub(super) enum ProfileRead {
    Cli(ReadFromCli),
    App(ReadFromApp),
}

pub(super) struct Reader {
    /// The agent's harness id (`backends::HARNESSES`), which also names it.
    pub(super) id: &'static str,
    pub(super) source: &'static str,
    /// Something to read without the agent's CLI: an app's saved login or quota file.
    pub(super) found_without_cli: Option<fn() -> bool>,
    pub(super) read: for<'a> fn(&'a Hub) -> BoxFuture<'a, Outcome>,
    /// The same reading for a login profile, given the variables that point the agent's CLI at the profile's
    /// folder. Without one, the agent's login profiles list with no reading.
    pub(super) read_profile: Option<ProfileRead>,
}

fn blocking(read: fn() -> Option<Vec<Window>>) -> BoxFuture<'static, Outcome> {
    Box::pin(async move { tokio::task::spawn_blocking(read).await.ok().flatten().into() })
}

/// Every agent the host can read, in the order the chooser lists them.
pub(super) const READERS: &[Reader] = &[
    Reader {
        id: "claude",
        source: "claude",
        found_without_cli: None,
        read: |_| Box::pin(claude::collect(Vec::new()).map(Outcome::from)),
        read_profile: Some(ProfileRead::Cli(|env| Box::pin(claude::collect(env)))),
    },
    Reader {
        id: "codex",
        source: "Codex CLI",
        found_without_cli: None,
        read: |_| Box::pin(codex::collect(Vec::new(), CODEX_CLIENT).map(Outcome::from)),
        read_profile: Some(ProfileRead::Cli(|env| Box::pin(codex::collect(env, CODEX_CLIENT)))),
    },
    Reader {
        id: "antigravity",
        source: "antigravity",
        found_without_cli: None,
        read: |hub| {
            let gemini_home = antigravity_gemini_home(hub);
            Box::pin(async move { antigravity::collect(hub, gemini_home.as_deref()).await.into() })
        },
        read_profile: Some(ProfileRead::App(|hub, profile, env| Box::pin(antigravity_profile(hub, profile, env)))),
    },
    Reader {
        id: "cursor",
        source: "Cursor",
        found_without_cli: Some(cursor::login_saved),
        read: |_| Box::pin(cursor::collect().map(Outcome::from)),
        read_profile: None,
    },
    Reader {
        id: "copilot",
        source: "Copilot CLI",
        found_without_cli: None,
        read: |hub| Box::pin(copilot::collect(hub, || copilot_held(hub))),
        read_profile: None,
    },
    Reader {
        id: "grok",
        source: "Grok CLI",
        found_without_cli: None,
        read: |hub| Box::pin(grok::collect(hub).map(Outcome::from)),
        read_profile: None,
    },
    Reader {
        id: "amp",
        source: "amp usage",
        found_without_cli: None,
        read: |_| Box::pin(amp::collect().map(Outcome::from)),
        read_profile: None,
    },
    Reader {
        id: "auggie",
        source: "auggie account status",
        found_without_cli: None,
        read: |hub| Box::pin(auggie::collect(hub).map(Outcome::from)),
        read_profile: None,
    },
    Reader {
        id: "hermes",
        source: "hermes usage",
        found_without_cli: None,
        read: |hub| Box::pin(hermes::collect(hub).map(Outcome::from)),
        read_profile: None,
    },
    Reader {
        id: "junie",
        source: "JetBrains IDE",
        found_without_cli: Some(junie::quota_saved),
        read: |_| blocking(junie::collect),
        read_profile: None,
    },
    Reader {
        id: "kilo",
        source: "kilo profile",
        found_without_cli: None,
        read: |hub| Box::pin(kilo::collect(hub).map(Outcome::from)),
        read_profile: None,
    },
    Reader {
        id: "kimi",
        source: "kimi",
        found_without_cli: None,
        read: |_| blocking(kimi::collect),
        read_profile: None,
    },
    Reader {
        id: "kiro",
        source: "kiro-cli",
        found_without_cli: None,
        read: |_| Box::pin(kiro::collect().map(Outcome::from)),
        read_profile: None,
    },
    Reader {
        id: "vibe",
        source: "vibe logs",
        found_without_cli: None,
        read: |_| blocking(vibe::collect),
        read_profile: None,
    },
    Reader {
        id: "omp",
        source: "omp usage",
        found_without_cli: None,
        read: |_| Box::pin(omp::collect().map(Outcome::from)),
        read_profile: None,
    },
    Reader {
        id: "opencode",
        source: "opencode database",
        found_without_cli: None,
        read: |_| blocking(opencode::collect),
        read_profile: None,
    },
];

impl Reader {
    /// The agent's name, as every screen calls it.
    pub(super) fn name(&self) -> &'static str {
        backends::harness(self.id).expect("every usage reader is a known harness").name
    }
}

/// `profile`'s quota, read with the agent started on that profile; `env` points the agent at the profile's folder.
async fn antigravity_profile(hub: &Hub, profile: &str, env: Vec<(String, String)>) -> Option<Vec<Window>> {
    let slot =
        env.into_iter().find(|(name, _)| name == "GEMINI_HOME").map(|(_, value)| std::path::PathBuf::from(value));
    antigravity::collect_profile(&ProfileApp::new(hub, profile), profile, slot.as_deref()).await
}

/// The `GEMINI_HOME` saved for the agent, if any.
fn antigravity_gemini_home(hub: &Hub) -> Option<std::path::PathBuf> {
    crate::agent::auth::saved_value(&hub.store, "antigravity", "GEMINI_HOME")
        .inspect_err(|e| tracing::warn!(error = format!("{e:#}"), "couldn't read Antigravity's saved GEMINI_HOME"))
        .ok()
        .flatten()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

/// Whether Copilot's last reading is still held: its reader skips between server starts.
fn copilot_held(hub: &Hub) -> bool {
    hub.usage.locked().providers.iter().any(|provider| provider.id == "copilot")
}

/// The order the user arranged the agents in, as ids.
const ORDER_KEY: &str = "usage.order";

fn arranged(store: &Store) -> Vec<String> {
    let Some(saved) = store.kv_get(ORDER_KEY) else { return Vec::new() };
    serde_json::from_str(&saved).unwrap_or_else(|error| {
        tracing::warn!(error = format!("{error:#}"), "couldn't read the usage order");
        Vec::new()
    })
}

pub(super) fn reader(id: &str) -> Result<&'static Reader> {
    READERS.iter().find(|reader| reader.id == id).context("unknown usage service")
}

fn choice_key(id: &str) -> String {
    format!("usage.shown.{id}")
}

/// What the user chose for `id`, when they did.
fn chosen(store: &Store, id: &str) -> Option<bool> {
    store.kv_get(&choice_key(id)).map(|value| value == "1")
}

/// `id`'s ACP registry entry, when it has one.
pub(super) fn registry(id: &str) -> Option<&'static str> {
    backends::harness(id).and_then(|harness| harness.registry)
}

/// The agents this computer's bots run, by their readers' ids.
fn used_agents(store: &Store) -> HashSet<&'static str> {
    let bots = store.bots().unwrap_or_else(|error| {
        tracing::warn!(error = format!("{error:#}"), "couldn't list the bots for their usage");
        Vec::new()
    });
    bots.iter()
        .filter(|bot| !bot.deleted)
        .flat_map(|bot| {
            let c = &bot.config;
            std::iter::once(c.backend.as_str()).chain(c.fallback_steps().map(|step| step.backend.as_str()))
        })
        .filter_map(|backend| backends::harness_of(backend).map(|harness| harness.id))
        .collect()
}

/// Whether the agent gets read: a bot runs it, or the user asked for it.
fn wanted(id: &str, used: &HashSet<&str>, store: &Store) -> bool {
    used.contains(id) || chosen(store, id) == Some(true)
}

/// Whether the chooser lists it: there is something on this computer to read it from.
fn listed(reader: &Reader, used: &HashSet<&str>, store: &Store, held: &HashSet<&str>) -> bool {
    wanted(reader.id, used, store)
        || held.contains(reader.id)
        || backends::installed(reader.id)
        || reader.found_without_cli.is_some_and(|found| found())
}

/// Every reader this computer should run.
pub(super) fn wanted_readers(store: &Store) -> Vec<&'static Reader> {
    let used = used_agents(store);
    READERS.iter().filter(|reader| wanted(reader.id, &used, store)).collect()
}

/// The wanted readers with no reading yet, of the default login or of a login profile they can read. An agent
/// listed only for its login profiles hasn't had its default login read.
pub(super) fn unread_readers(hub: &Hub) -> Vec<&'static Reader> {
    let wanted = wanted_readers(&hub.store);
    let usage = hub.usage.locked();
    let read = |reader: &Reader| {
        usage.providers.iter().find(|provider| provider.id == reader.id).is_some_and(|provider| {
            provider.checked.asked()
                && (reader.read_profile.is_none() || provider.login_profiles.iter().all(|row| row.checked.asked()))
        })
    };
    wanted.into_iter().filter(|reader| !read(reader)).collect()
}

fn held_readings(hub: &Hub) -> HashSet<&'static str> {
    hub.usage.locked().providers.iter().map(|provider| provider.id).collect()
}

/// Brings the chooser's list up to date and drops readings nobody wants any more. One at a time: a sync that read the
/// settings before a change can't land after the sync that change made.
pub(super) fn sync(hub: &Hub) {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = ONE_AT_A_TIME.locked();
    let store = &hub.store;
    let used = used_agents(store);
    // The database and the disk stay outside the usage lock: a reading landing meanwhile is kept.
    let held = held_readings(hub);
    let mut services: Vec<Service> = READERS
        .iter()
        .filter(|reader| listed(reader, &used, store, &held))
        .map(|reader| Service {
            id: reader.id,
            name: reader.name(),
            registry: registry(reader.id),
            shown: chosen(store, reader.id).unwrap_or_else(|| used.contains(reader.id)),
        })
        .collect();
    // Stable: an agent the order doesn't name follows the others, in the readers' order.
    let order = arranged(store);
    services.sort_by_key(|service| order.iter().position(|id| id == service.id).unwrap_or(usize::MAX));
    let keep: Vec<&Reader> = READERS.iter().filter(|reader| wanted(reader.id, &used, store)).collect();
    let logins: Vec<_> = keep.iter().map(|reader| (*reader, login_profiles::usage_rows(store, reader.id))).collect();
    hub.update_usage(|usage| {
        usage.services = services;
        usage.providers.retain(|provider| keep.iter().any(|reader| reader.id == provider.id));
        for (reader, (default, rows)) in logins {
            usage.list_login_profiles(reader, default, rows);
        }
    });
}

fn changed(hub: &Hub) {
    sync(hub);
    if !unread_readers(hub).is_empty() {
        hub.usage_wake.notify_one();
    }
}

/// A bot was added, removed or moved to other agents.
pub fn bots_changed(hub: &Hub) {
    changed(hub);
}

/// A login profile was removed, renamed, signed in or out, or the default logins' names were looked up again: the
/// rows under its agent follow, and a new one is read right away.
pub fn login_profiles_changed(hub: &Hub) {
    changed(hub);
}

/// The user's choice for one agent.
pub fn set_shown(hub: &Hub, id: &str, shown: bool) -> Result<()> {
    hub.store.kv_set(&choice_key(reader(id)?.id), if shown { "1" } else { "0" })?;
    changed(hub);
    Ok(())
}

/// The user's order for the agents, which every Usage screen follows.
pub fn set_order(hub: &Hub, ids: &[String]) -> Result<()> {
    for id in ids {
        reader(id)?;
    }
    hub.store.kv_set(ORDER_KEY, &serde_json::to_string(ids)?)?;
    sync(hub);
    Ok(())
}
