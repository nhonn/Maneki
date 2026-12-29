//! The account's cloud assistant apps (ChatGPT, Claude, …), each with its address on the account, the same on every
//! computer (docs/plans/cloud-assistant-addresses.md §1). The cloud names them; this computer keeps the list it last
//! pulled (`/v1/host/state`) for the Network page, and renames or forgets one through the cloud for any paired device:
//! a name is the account's, not access, so a rename changes no permission.

use super::cloud;
use crate::hub::Hub;
use crate::network::sessions::{Session, cloud_key};
use crate::store::Store;
use anyhow::{Context, Result};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// kv: the list as last pulled.
const KV: &str = "cloud_assistant_list";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloudAssistant {
    /// Its OAuth client, as the cloud names it.
    pub client_id: String,
    /// Its address name: `chatgpt` is `chatgpt@cloud`.
    pub address: String,
    /// What the apps show it as, always beside its domain.
    pub label: String,
    /// Where its client is published; `None` for one registered in the sign-in service itself.
    #[serde(default)]
    pub domain: Option<String>,
    /// Its last call (ms), as the cloud last wrote it.
    #[serde(default)]
    pub last_seen_at: i64,
    /// What analytics may name it by.
    #[serde(default)]
    pub family: AssistantFamily,
}

/// The known assistant apps, as the cloud names them; any other is `other`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AssistantFamily {
    Chatgpt,
    Claude,
    Grok,
    #[default]
    #[serde(other)]
    Other,
}

pub fn all(store: &Store) -> Vec<CloudAssistant> {
    store.kv_get(KV).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// `cloudAssistants` in `networkView`: none while the account's cloud can't be reached (off, or a private relay),
/// where Rename and Forget could only fail. Each with how many letters wait for it here (`unread`), never their text.
pub fn view(hub: &Hub) -> Value {
    if cloud::codync_url(hub).is_err() {
        return json!([]);
    }
    let sessions = &hub.network.sessions;
    let rows = all(&hub.store).into_iter().map(|a| {
        let unread = sessions.unread(&hub.store, &cloud_key(&a.client_id));
        let mut v = serde_json::to_value(a).unwrap_or_default();
        v["unread"] = unread.into();
        v
    });
    Value::Array(rows.collect())
}

/// The mailbox here of the assistant app `client`, under its account `address`, which this computer keeps for it
/// (`Network::claim`) unless a bot or session here already goes by it: a bare name then means that one, and
/// `address@cloud` still the assistant.
pub fn mailbox(hub: &Hub, client: &str, address: &str, label: &str) -> Result<Session> {
    hub.network.claim(&hub.store, address, &cloud_key(client))?;
    hub.network.sessions.keep_cloud(&hub.store, client, address, label)
}

/// Brings the assistants' mailboxes here in line with the account's `list`, pulled at `pulled_at` (ms): a forgotten
/// one's goes with its letters. One made after the pull started stays: its assistant's first call can beat the list.
fn keep_mailboxes(hub: &Hub, list: &[CloudAssistant], pulled_at: i64) -> Result<()> {
    for a in list {
        mailbox(hub, &a.client_id, &a.address, &a.label)?;
    }
    let listed: Vec<String> = list.iter().map(|a| cloud_key(&a.client_id)).collect();
    if hub.network.sessions.forget_clouds(&hub.store, |s| s.seen < pulled_at && !listed.contains(&s.key))? {
        crate::network::emit(hub);
    }
    Ok(())
}

/// Keeps the `list` a state pull that started at `pulled_at` (ms) brought; the apps hear of a change.
pub fn remember(hub: &Hub, list: &[CloudAssistant], pulled_at: i64) -> Result<()> {
    keep_mailboxes(hub, list, pulled_at)?;
    let before = all(&hub.store);
    if before == list {
        return Ok(());
    }
    for new in list.iter().filter(|a| !before.iter().any(|b| b.client_id == a.client_id)) {
        crate::analytics::assistant_client(hub, crate::analytics::AssistantAction::Registered, new.family, None);
    }
    hub.store.kv_set(KV, &serde_json::to_string(list)?)?;
    crate::network::emit(hub);
    Ok(())
}

/// `renameAssistant`: gives `client_id` the address `name` makes, on the account.
pub async fn rename(hub: &Hub, client_id: &str, name: &str) -> Result<Value> {
    let family = family_of(&hub.store, client_id);
    let done = async {
        let body = json!({"clientId": client_id, "name": name});
        let done =
            cloud::call(hub, &cloud::codync_url(hub)?, Method::POST, "/v1/host/assistants/rename", Some(&body)).await?;
        let renamed: CloudAssistant =
            serde_json::from_value(done["assistant"].clone()).context("reading the renamed assistant")?;
        mailbox(hub, &renamed.client_id, &renamed.address, &renamed.label)?;
        change(hub, |list| {
            if let Some(a) = list.iter_mut().find(|a| a.client_id == client_id) {
                *a = renamed.clone();
            }
        })?;
        Ok(serde_json::to_value(renamed)?)
    }
    .await;
    crate::analytics::assistant_client(hub, crate::analytics::AssistantAction::Renamed, family, done.as_ref().err());
    done
}

/// `forgetAssistant`: takes `client_id` off the account; its address is never given out again.
pub async fn forget(hub: &Hub, client_id: &str) -> Result<Value> {
    let family = family_of(&hub.store, client_id);
    let done = async {
        let body = json!({"clientId": client_id});
        cloud::call(hub, &cloud::codync_url(hub)?, Method::POST, "/v1/host/assistants/forget", Some(&body)).await?;
        let key = cloud_key(client_id);
        hub.network.sessions.forget_clouds(&hub.store, |s| s.key == key)?;
        change(hub, |list| list.retain(|a| a.client_id != client_id))?;
        Ok(json!({}))
    }
    .await;
    crate::analytics::assistant_client(hub, crate::analytics::AssistantAction::Forgotten, family, done.as_ref().err());
    done
}

fn family_of(store: &Store, client_id: &str) -> AssistantFamily {
    all(store).into_iter().find(|a| a.client_id == client_id).map(|a| a.family).unwrap_or_default()
}

/// The cloud tells every computer (`cloud.changed`); this one shows the change at once. Only the assistant changed has
/// its mailbox changed: the list kept here may not have one that called since.
fn change(hub: &Hub, f: impl FnOnce(&mut Vec<CloudAssistant>)) -> Result<()> {
    let mut list = all(&hub.store);
    f(&mut list);
    hub.store.kv_set(KV, &serde_json::to_string(&list)?)?;
    crate::network::emit(hub);
    Ok(())
}

/// The computer changed its account (`owner::remember`): the old account's assistants, their mailboxes and the
/// requests whose replies would go there are forgotten, so the next account's assistant with the same client gets
/// none of them.
pub fn forget_account(hub: &Hub) -> Result<()> {
    // Before the mailboxes go: it finds the requests by them.
    crate::chat::team::remote::forget_cloud_requests(hub);
    hub.network.sessions.forget_clouds(&hub.store, |_| true)?;
    hub.store.kv_delete(KV)?;
    // What the old account's assistants were let do goes too: the next account is asked again.
    crate::access::reset_cloud(&hub.store)?;
    crate::access::api::applied(hub);
    Ok(())
}
