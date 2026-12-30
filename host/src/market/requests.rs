//! Durable, non-secret connection requests. Only the client submits credentials;
//! tools receive status, never credential values.
use super::connectors;
use crate::analytics::{self, Event};
use crate::prompt::NoteKind;
use crate::{
    agent::bot::{Cmd, Refresh},
    hub::Hub,
    store::{Entry, EntryKind, Lane, now_ms},
};
use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

// interface-text-ok: the agent reads it
pub const INSTRUCTIONS: &str = "Connect external services with search_connectors, list_connectors and request_connection. To update an installed connector's key use request_secret. To sign in to a website or app on the screen, check list_logins, ask with request_login if it's missing, then type it with the computer tool type_login. Requests appear as secure cards in the user's conversation. Never ask for passwords or keys in ordinary chat or tool arguments. After requesting, finish your turn and wait; Codync resumes you after the user completes setup.";
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum RequestKind {
    Connection,
    Secret,
    App,
    Login,
    /// The bot's own agent (Claude Code…) needs signing in; posted by the host, not a tool.
    Agent,
    /// The bot's agent (Cursor) refused a folder it doesn't trust: may it trust it? Posted by the host, answered with
    /// `answerFolderTrust` (`folder_trust`), never through `finishConnectionRequest`.
    FolderTrust,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum RequestStatus {
    Pending,
    Ready,
    Cancelled,
    /// A password, login or connector request nobody answered in [`MAX_AGE`].
    Expired,
    /// The user said Not now to a folder trust card (`folder_trust`).
    Declined,
}

fn has_status(request: &Value, status: RequestStatus) -> bool {
    serde_json::from_value::<RequestStatus>(request["status"].clone()).ok() == Some(status)
}

pub(super) const MAX_AGE: i64 = 24 * 60 * 60 * 1000;
static MUTATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// interface-text-ok: what the agent's tools say of themselves
pub fn tools() -> Value {
    json!([
        {"name":"search_connectors","description":"Find registry connectors by service name.","inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}},
        {"name":"list_connectors","description":"List installed connectors without credentials.","inputSchema":{"type":"object","properties":{}}},
        {"name":"request_connection","description":"Invite the user to install or authorize a connector. Supply either registryName from search or connectorId from the installed list.","inputSchema":{"type":"object","properties":{"registryName":{"type":"string"},"connectorId":{"type":"string"},"reason":{"type":"string"}},"required":["reason"]}},
        {"name":"request_app","description":"Invite the user to connect a hosted app through Composio, for example gmail or slack.","inputSchema":{"type":"object","properties":{"toolkit":{"type":"string"},"reason":{"type":"string"}},"required":["toolkit","reason"]}},
        {"name":"list_logins","description":"List saved website and app logins (site and username; never passwords).","inputSchema":{"type":"object","properties":{}}},
        {"name":"request_login","description":"Ask the user to save a login for a website or app, e.g. github.com. They fill it in on a secure card; you never see the password. Then use the computer tool type_login.","inputSchema":{"type":"object","properties":{"site":{"type":"string","description":"The website's domain, or the app's name."},"reason":{"type":"string"}},"required":["site","reason"]}},
        {"name":"request_secret","description":"Ask the user to securely provide a credential for an installed connector. The value goes directly to that connector and is never returned to you.","inputSchema":{"type":"object","properties":{"connectorId":{"type":"string"},"field":{"type":"string"},"location":{"type":"string","enum":["env","header"]},"reason":{"type":"string"}},"required":["connectorId","field","location","reason"]}}
    ])
}

/// What a request `card` asks, and whether those are Codync's own words (its agent's sign-in, a folder to trust)
/// rather than the reason its bot gave. None for an entry that is no request card.
pub fn asks(card: &Entry) -> Option<(String, bool)> {
    let request = &card.data["connectionRequest"];
    if request.is_null() {
        return None;
    }
    let kind = serde_json::from_value::<RequestKind>(request["kind"].clone()).ok();
    let ours = matches!(kind, Some(RequestKind::Agent | RequestKind::FolderTrust));
    Some((card.data["text"].as_str().unwrap_or_default().to_owned(), ours))
}

pub async fn call(hub: &Arc<Hub>, bot: &str, name: &str, args: &Value) -> Result<Value> {
    hub.store.bot(bot)?.filter(|b| !b.deleted && !b.config.is_group()).ok_or_else(|| anyhow!("unknown bot"))?;
    // A card a group chat raises in its room is its bot's: the bot's connectors change, and the room shows who.
    let asker = crate::chat::work::chat_owner(hub, bot);
    match name {
        "search_connectors" => super::browse_connectors(&hub.store, text(args, "query")?, "").await,
        "list_connectors" => super::list_connectors(&hub.store),
        "list_logins" => super::logins::list(&hub.store),
        "request_login" => {
            let site = super::logins::normalize_site(text(args, "site")?);
            if site.is_empty() || site.len() > 200 {
                bail!("give the website's domain or the app's name");
            }
            let lane = hub.runtime(bot).lane.unwrap_or_else(|| Lane::main(bot));
            let reason: String = text(args, "reason")?.chars().take(400).collect();
            let entry = hub
                .add_entry(
                    &lane,
                    EntryKind::Notice,
                    hub.store.max_turn(&asker),
                    &json!({"text":reason,"connectionRequest":{"kind":RequestKind::Login,"status":RequestStatus::Pending,"title":site,"site":site,"botId":asker}}),
                )
                .ok_or_else(|| anyhow!("could not save login request"))?;
            Ok(json!({"requestId":entry.id,"status":"waitingForUser"}))
        }
        "request_app" => {
            let toolkit = text(args, "toolkit")?.to_ascii_lowercase();
            if toolkit.len() > 100 || !toolkit.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-') {
                bail!("invalid app identifier");
            }
            let lane = hub.runtime(bot).lane.unwrap_or_else(|| Lane::main(bot));
            let reason: String = text(args, "reason")?.chars().take(400).collect();
            // The card shows the app's own name and logo when Composio lists it.
            let listed = super::composio::toolkits(&hub.store, &toolkit, "")
                .await
                .ok()
                .and_then(|v| v["items"].as_array()?.iter().find(|t| t["slug"] == toolkit.as_str()).cloned());
            let title = listed.as_ref().and_then(|t| t["name"].as_str()).unwrap_or(&toolkit).to_owned();
            let logo = listed.as_ref().map_or(Value::Null, |t| t["logo"].clone());
            let entry = hub.add_entry(&lane,EntryKind::Notice,hub.store.max_turn(&asker),&json!({"text":reason,"connectionRequest":{
                "kind":RequestKind::App,"status":RequestStatus::Pending,"title":title,"logo":logo,"botId":asker,"toolkit":toolkit,"connectorId":format!("{}{}",super::composio::PREFIX,toolkit)
            }})).ok_or_else(|| anyhow!("could not save connection request"))?;
            Ok(json!({"requestId":entry.id,"status":"waitingForUser"}))
        }
        "request_connection" | "request_secret" => {
            let installed = args["connectorId"].as_str().filter(|s| !s.is_empty());
            let (title, registry) = if let Some(id) = installed {
                let c = connectors(&hub.store)?
                    .into_iter()
                    .find(|c| c.id == id)
                    .ok_or_else(|| anyhow!("unknown connector"))?;
                (c.name, c.registry_name)
            } else {
                let registry = text(args, "registryName")?;
                let item = super::connector_info(&hub.store, registry).await?;
                (item["title"].as_str().unwrap_or(registry).to_owned(), Some(registry.to_owned()))
            };
            let secret = name == "request_secret";
            if secret {
                if installed.is_none() {
                    bail!("a secret request needs an installed connector");
                }
                let field = text(args, "field")?;
                if field.len() > 128 || !field.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
                    bail!("invalid credential field");
                }
                if !matches!(text(args, "location")?, "env" | "header") {
                    bail!("invalid credential destination");
                }
            }
            let lane = hub.runtime(bot).lane.unwrap_or_else(|| Lane::main(bot));
            let request = json!({"kind":if secret {RequestKind::Secret} else {RequestKind::Connection}, "status":RequestStatus::Pending, "title":title,
                "registryName":registry, "connectorId":installed, "botId":asker,
                "field":if secret {args["field"].clone()} else {Value::Null},
                "location":if secret {args["location"].clone()} else {Value::Null}});
            let reason: String = text(args, "reason")?.chars().take(400).collect();
            let entry = hub
                .add_entry(
                    &lane,
                    EntryKind::Notice,
                    hub.store.max_turn(&asker),
                    &json!({"text":reason,"connectionRequest":request}),
                )
                .ok_or_else(|| anyhow!("could not save connection request"))?;
            Ok(json!({"requestId":entry.id,"status":"waitingForUser"}))
        }
        _ => bail!("unknown connection tool"),
    }
}

/// Expires the password, login and connector requests older than [`MAX_AGE`], now and every ten minutes, so none
/// keeps its bot's dot for good.
pub fn watch_age(hub: &Arc<Hub>) {
    let hub = Arc::clone(hub);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_mins(10));
        loop {
            tick.tick().await;
            if let Err(error) = expire_old(&hub, now_ms()).await {
                tracing::warn!(error = format!("{error:#}"), "couldn't expire old requests");
            }
        }
    });
}

async fn expire_old(hub: &Hub, now: i64) -> Result<()> {
    let _guard = MUTATION.lock().await;
    for card in hub.store.requests_waiting_since_before(now - MAX_AGE)? {
        let kind = card.data["connectionRequest"]["kind"].clone();
        // Read again under the emission lock: a rewind or answer since the query above leaves the card as it is.
        let mut expired = false;
        hub.edit_entry(&card.id, |e| {
            if e.data["removed"] == true || !has_status(&e.data["connectionRequest"], RequestStatus::Pending) {
                return Ok(false);
            }
            e.data["connectionRequest"]["status"] = serde_json::to_value(RequestStatus::Expired)?;
            expired = true;
            Ok(true)
        })?;
        if expired {
            let properties = serde_json::Map::from_iter([("kind".to_owned(), kind)]);
            analytics::capture(hub, Event::ConnectionRequestExpired, properties);
        }
    }
    Ok(())
}

fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("{key} is required"))
}

fn pending(hub: &Hub, id: &str, cancelling: bool) -> Result<Entry> {
    let e = hub.store.entry(id).ok_or_else(|| anyhow!("unknown connection request"))?;
    if !has_status(&e.data["connectionRequest"], RequestStatus::Pending) {
        bail!("This request is already completed or cancelled.");
    }
    // An agent sign-in card doesn't expire; each message it holds does (`agent_sign_in`).
    let agent = serde_json::from_value(e.data["connectionRequest"]["kind"].clone()).ok() == Some(RequestKind::Agent);
    if !cancelling && !agent && now_ms() - e.created_at > MAX_AGE {
        bail!("This request expired. Ask the bot for a new request.");
    }
    let bot = text(&e.data["connectionRequest"], "botId")?;
    hub.store.bot(bot)?.filter(|b| !b.deleted).ok_or_else(|| anyhow!("The bot that asked was removed."))?;
    Ok(e)
}

pub async fn finish(hub: &Arc<Hub>, args: &Value) -> Result<Value> {
    let _guard = MUTATION.lock().await;
    let id = text(args, "entryId")?;
    if let Some(entry) = hub.store.entry(id)
        && has_status(&entry.data["connectionRequest"], RequestStatus::Ready)
    {
        return Ok(json!({"entry":entry}));
    }
    let e = pending(hub, id, args["cancel"] == true)?;
    let request = &e.data["connectionRequest"];
    let kind: RequestKind = serde_json::from_value(request["kind"].clone())?;
    // An older app shows a folder trust card as a connector's, with a Connect button that lands here.
    ensure!(kind != RequestKind::FolderTrust, "Update the app to answer this card: Trust or Not now.");
    if args["cancel"] == true {
        let mut data = e.data.clone();
        data["connectionRequest"]["status"] = serde_json::to_value(RequestStatus::Cancelled)?;
        return Ok(json!({"entry":hub.set_entry(id, &data).ok_or_else(|| anyhow!("could not cancel request"))?}));
    }
    if kind == RequestKind::Agent {
        let backend = text(request, "backend")?;
        if !super::agent_sign_in::confirm(hub, backend, request["loginProfile"].as_str()).await? {
            bail!("{} isn't signed in yet.", text(request, "title")?);
        }
        return Ok(json!({"entry": hub.store.entry(id)}));
    }
    if kind == RequestKind::Login {
        let login = super::logins::save(
            &hub.store,
            text(request, "site")?,
            args["username"].as_str().unwrap_or_default(),
            text(args, "value")?,
        )?;
        let (site, saved, username) = (&login.site, &login.id, &login.username);
        let note = if username.is_empty() {
            format!(
                "Login for {site} saved as `{saved}`. Type it with the computer tool type_login; the password is never shown to you. Continue your work."
            )
        } else {
            format!(
                "Login for {site} (username {username}) saved as `{saved}`. Type it with the computer tool type_login; the password is never shown to you. Continue your work."
            )
        };
        return complete(hub, &e, id, NoteKind::Login, &note);
    }
    let connector_id = request["connectorId"]
        .as_str()
        .or(args["connectorId"].as_str())
        .ok_or_else(|| anyhow!("choose a connector"))?;
    if kind != RequestKind::App {
        super::update_connectors(&hub.store, |all| {
            let c = all.iter_mut().find(|c| c.id == connector_id).ok_or_else(|| anyhow!("unknown connector"))?;
            if request["connectorId"].is_null() && request["registryName"].as_str() != c.registry_name.as_deref() {
                bail!("this connector does not match the request");
            }
            if kind == RequestKind::Secret {
                let value = text(args, "value")?;
                if value.len() > super::MAX_CREDENTIAL_BYTES {
                    bail!("A credential field is too large.");
                }
                let field = text(request, "field")?.to_owned();
                match text(request, "location")? {
                    "env" if c.command.is_some() => {
                        c.env.insert(field, value.to_owned());
                    }
                    "header" if c.url.is_some() => {
                        c.headers.insert(field, value.to_owned());
                    }
                    _ => bail!("credential destination does not match this connector"),
                }
            }
            Ok(())
        })?;
    }
    super::verify::verify(&hub.store, connector_id, hub.port).await?;
    let bot = text(request, "botId")?;
    let row = hub.store.bot(bot)?.ok_or_else(|| anyhow!("unknown bot"))?;
    let has = row.config.has_connector(connector_id);
    let mut enabled = row.config.connectors;
    if !has {
        enabled.push(connector_id.to_owned());
    }
    hub.update_bot(&json!({"id":bot,"connectors":enabled}))?;
    hub.send_cmd(bot, Cmd::RefreshTools(Refresh::Asked))?;
    let note = format!(
        "Connection setup completed: {}. Credentials were submitted securely and are not in this conversation. Continue your work.",
        request["title"].as_str().unwrap_or_default()
    );
    complete(hub, &e, id, NoteKind::Connection, &note)
}

/// Marks a request ready and resumes its bot once with `note`.
/// The chat shows `note` as written; the bot reads it as a `<codync_note>` of `kind` (a site, a username and a
/// connector's title are outside words).
fn complete(hub: &Arc<Hub>, e: &Entry, id: &str, kind: NoteKind, note: &str) -> Result<Value> {
    let bot = text(&e.data["connectionRequest"], "botId")?.to_owned();
    let mut data = e.data.clone();
    data["connectionRequest"]["status"] = serde_json::to_value(RequestStatus::Ready)?;
    let entry = hub.set_entry(id, &data).ok_or_else(|| anyhow!("could not complete request"))?;
    let lane = Lane::main(&e.bot_id);
    let text = kind.element().data(note).to_string();
    let (ack, added) = hub.add_entry_once(
        &format!("connection-ack-{id}"),
        &lane,
        EntryKind::User,
        0,
        // Written for the user, not by them: memory doesn't take it as their words, and the apps show Codync's own
        // sentence (`ours`) in their language. A resend reads `told`.
        &json!({"text": note, (crate::chat::prompt::TOLD): &text, "status": "queued", "from": "host", "ours": true}),
    )?;
    if added {
        hub.send_cmd(&resumed(hub, e, &bot)?, Cmd::Send { lane, entry_id: ack.id, text })?;
    }
    Ok(json!({"entry":entry}))
}

/// Who goes on after `bot`'s request `e`: the bot, or for a card in a group its group chat there, which asked, set
/// up as the bot is now (`chat::group::chats`).
fn resumed(hub: &Arc<Hub>, e: &Entry, bot: &str) -> Result<String> {
    if !hub.store.bot(&e.bot_id)?.is_some_and(|row| row.config.is_group()) {
        return Ok(bot.to_owned());
    }
    let member = hub.store.bot(bot)?.filter(|row| !row.deleted).ok_or_else(|| anyhow!("unknown bot"))?.config;
    let group = hub.store.bot(&e.bot_id)?.map(|row| row.config.members).unwrap_or_default();
    if !group.iter().any(|m| m == bot) {
        bail!("The bot that asked left the group.");
    }
    crate::chat::group::chats::sync(hub, &e.bot_id, &member)
}
