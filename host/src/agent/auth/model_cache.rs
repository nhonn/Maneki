//! The model lists this computer read, kept per agent and login profile (`kv` `models.<backend>/<profile>`): reading
//! one starts the agent and switches it to each model (seconds), so a model panel opens on the kept one at once.

use super::models::{TimedOut, models};
use crate::analytics::{self, Event};
use crate::hub::Hub;
use crate::market::vault;
use crate::store::{Store, now_ms};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A kept list younger than this answers without asking the agent again.
const FRESH_FOR_MS: i64 = 10 * 60 * 1000;

/// Which list an ask takes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wanted {
    /// Any kept list, at once; one older than [`FRESH_FOR_MS`] is read again in the background (a client's panel).
    Kept,
    /// A kept list younger than [`FRESH_FOR_MS`], else a new read (checking a value against it).
    Fresh,
    /// A new read (a client's refresh).
    New,
}

/// Reads an agent login's list from the agent: [`models`], or a stand-in in tests.
type Read = fn(Arc<Hub>, String, Option<String>) -> Pin<Box<dyn Future<Output = Result<Value>> + Send>>;

fn read_agent(
    hub: Arc<Hub>,
    backend: String,
    login_profile: Option<String>,
) -> Pin<Box<dyn Future<Output = Result<Value>> + Send>> {
    Box::pin(async move { models(&hub, &backend, login_profile.as_deref()).await })
}

/// [`models`] for `backend` on `login_profile` as `wanted` takes it. No kept list waits for a read; a failed read
/// keeps the old list.
pub async fn shared_models(
    hub: &Arc<Hub>,
    backend: &str,
    login_profile: Option<&str>,
    wanted: Wanted,
) -> Result<Value> {
    answer(hub, backend, login_profile, wanted, read_agent).await
}

async fn answer(
    hub: &Arc<Hub>,
    backend: &str,
    login_profile: Option<&str>,
    wanted: Wanted,
    read: Read,
) -> Result<Value> {
    let login_profile = login_profile.filter(|s| !s.is_empty());
    let kept = (wanted != Wanted::New).then(|| Kept::read(&hub.store, backend, login_profile)).flatten();
    match kept {
        Some(kept) if kept.is_fresh() => Ok(kept.list),
        Some(kept) if wanted == Wanted::Kept => {
            let (hub, backend, login_profile) = (hub.clone(), backend.to_owned(), login_profile.map(str::to_owned));
            tokio::spawn(async move { fetch(&hub, &backend, login_profile.as_deref(), true, read).await });
            Ok(kept.list)
        }
        _ => fetch(hub, backend, login_profile, false, read).await,
    }
}

/// One read, shared with the asks for the same agent and login profile meanwhile (`InFlight`), kept when it worked.
/// `background`: a kept list answered the ask, or no one asked.
async fn fetch(
    hub: &Arc<Hub>,
    backend: &str,
    login_profile: Option<&str>,
    background: bool,
    read: Read,
) -> Result<Value> {
    let read_and_keep = async {
        let started = Instant::now();
        let mut answer = read(hub.clone(), backend.to_owned(), login_profile.map(str::to_owned)).await;
        if let (Ok(list), Some(kept)) = (&mut answer, Kept::read(&hub.store, backend, login_profile)) {
            fill_unread(list, &kept.list);
        }
        keep(hub, backend, login_profile, &answer);
        let properties = json!({
            "agent": backend,
            "outcome": match &answer {
                // Handled: too many models to read each one's settings in time.
                Ok(list) if list["settingsUnread"].is_u64() => "partial",
                Ok(_) => "loaded",
                // Handled: the agent isn't installed, so it wasn't started.
                Err(error) if error.is::<super::NotDownloaded>() => "not_installed",
                Err(error) if error.is::<TimedOut>() => "timed_out",
                // The agent's saved keys are in a vault the credential store kept shut, or nothing opened (#1370).
                Err(error) if error.is::<vault::Locked>() => "vault_locked",
                Err(_) => "failed",
            },
            "background": background,
            "seconds": started.elapsed().as_secs(),
            "providers": answer.as_ref().map_or(0, maneki_agent::acp::models::provider_count),
        });
        analytics::capture(hub, Event::ModelListFetched, properties.as_object().cloned().unwrap_or_default());
        answer
    };
    Box::pin(hub.model_lists.get(backend, login_profile, Box::pin(read_and_keep))).await
}

/// Gives the models whose settings weren't read in time this time the ones `kept` has: one slow read doesn't take
/// away what an earlier one found.
fn fill_unread(list: &mut Value, kept: &Value) {
    let known: HashMap<&str, &Value> = kept["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["options"].as_array().is_some_and(|options| !options.is_empty()))
        .filter_map(|m| Some((m["id"].as_str()?, &m["options"])))
        .collect();
    for model in list["models"].as_array_mut().into_iter().flatten().filter(|m| m["optionsUnread"] == true) {
        let Some(options) = model["id"].as_str().and_then(|id| known.get(id)) else { continue };
        let options = (*options).clone();
        if let Some(model) = model.as_object_mut() {
            model.insert("options".into(), options);
            model.remove("optionsError");
            model.remove("optionsUnread");
        }
    }
}

/// Keeps a list just read, and sends it to open model panels when it differs from the kept one.
fn keep(hub: &Hub, backend: &str, login_profile: Option<&str>, answer: &Result<Value>) {
    let list = match answer {
        Ok(list) => list,
        Err(e) => return tracing::info!(backend, error = format!("{e:#}"), "couldn't read the agent's model list"),
    };
    if Kept::read(&hub.store, backend, login_profile).is_none_or(|old| old.list != *list) {
        // No rev, so a stream that missed it reads the list again on the next open.
        let _ = hub
            .events
            .send(json!({"type": "models", "backend": backend, "loginProfile": login_profile, "models": list}));
    }
    Kept { at: now_ms(), list: list.clone() }.save(&hub.store, backend, login_profile);
}

/// Reads the lists of the logins the bots run on, when they aren't kept or are old, one at a time a little after the host
/// starts: the first model panel on a computer opens with its list. One with saved keys is read only once something
/// opened the vault ([`vault::is_open`]); until then its list is read as a panel asks for it.
pub async fn warm(hub: Arc<Hub>) {
    if maneki_agent::backends::agent_checks_off() {
        return;
    }
    tokio::time::sleep(Duration::from_secs(30)).await;
    let bots = match hub.store.bots() {
        Ok(bots) => bots,
        Err(e) => return tracing::warn!(error = format!("{e:#}"), "couldn't list the bots to read their model lists"),
    };
    let logins: BTreeSet<(String, Option<String>)> = bots
        .into_iter()
        .filter(|row| !row.deleted && !row.config.is_group() && row.config.backend != "custom")
        .map(|row| {
            let profile = crate::agent::login_profiles::of_bot(&hub.store, &row.config.backend, &row.config);
            (row.config.backend.clone(), profile.map(str::to_owned))
        })
        .collect();
    for (backend, profile) in logins {
        let fresh = Kept::read(&hub.store, &backend, profile.as_deref()).is_some_and(|kept| kept.is_fresh());
        if !fresh && !waits_for_vault(&hub.store, &backend, profile.as_deref()) {
            let _ = fetch(&hub, &backend, profile.as_deref(), true, read_agent).await;
        }
    }
}

/// Whether reading this login's list now would open the vault, which only something the user does may.
fn waits_for_vault(store: &Store, backend: &str, login_profile: Option<&str>) -> bool {
    // One that can't tell is read, and says why it couldn't be.
    !vault::is_open(store) && super::launch_reads_vault(store, backend, login_profile).unwrap_or(false)
}

/// A login was just signed in (maybe to another account or plan): its kept list answers once more and is read again.
pub fn signed_in(store: &Store, backend: &str, login_profile: Option<&str>) {
    if backend == "antigravity" {
        maneki_agent::backends::antigravity::forget_server(login_profile);
    }
    if let Some(kept) = Kept::read(store, backend, login_profile) {
        Kept { at: 0, ..kept }.save(store, backend, login_profile);
    }
}

/// A login profile was removed: its list goes with it.
pub fn forget(store: &Store, backend: &str, login_profile: &str) {
    if backend == "antigravity" {
        maneki_agent::backends::antigravity::forget_server(Some(login_profile));
    }
    if let Err(e) = store.kv_delete(&key(backend, Some(login_profile))) {
        tracing::warn!(backend, error = format!("{e:#}"), "couldn't forget the model list");
    }
}

/// The list last read for `backend` on `login_profile`, without asking the agent.
pub fn kept(store: &Store, backend: &str, login_profile: Option<&str>) -> Option<Value> {
    Kept::read(store, backend, login_profile.filter(|s| !s.is_empty())).map(|k| k.list)
}

fn key(backend: &str, login_profile: Option<&str>) -> String {
    format!("models.{backend}/{}", login_profile.unwrap_or_default())
}

/// A kept list and when it was read.
#[derive(Debug, PartialEq)]
struct Kept {
    at: i64,
    list: Value,
}

impl Kept {
    /// None when there isn't one or the row doesn't read as one.
    fn read(store: &Store, backend: &str, login_profile: Option<&str>) -> Option<Self> {
        let row: Value = serde_json::from_str(&store.kv_get(&key(backend, login_profile))?).ok()?;
        let at = row["at"].as_i64()?;
        let list = row.get("list").filter(|l| l["models"].is_array())?.clone();
        Some(Self { at, list })
    }

    fn save(&self, store: &Store, backend: &str, login_profile: Option<&str>) {
        let row = json!({"at": self.at, "list": self.list}).to_string();
        if let Err(e) = store.kv_set(&key(backend, login_profile), &row) {
            tracing::warn!(backend, error = format!("{e:#}"), "couldn't keep the model list");
        }
    }

    fn is_fresh(&self) -> bool {
        now_ms() - self.at <= FRESH_FOR_MS
    }
}
