//! The card that asks the user to sign in to a bot's own agent (Claude Code…): posted when a
//! new bot's agent isn't signed in, or when a turn fails for that reason (also when a fallback agent
//! takes the turn over, then holding no message), and completed once it is.
//! Only agents Codync knows by name (`backends::HARNESSES`) get one; others show the agent's error.
use super::requests::{MAX_AGE, RequestKind, RequestStatus};
use crate::{
    LockExt,
    agent::{
        auth::Fetch,
        bot::Cmd,
        login_profiles::{self, Login},
    },
    analytics::{self, Event},
    chat::work::TaskMark,
    hub::Hub,
    store::{BotConfig, EntryKind, Lane, now_ms},
};
use anyhow::{Result, anyhow};
use codync_agent::backends;
use serde_json::{Value, json};
use std::sync::Arc;

/// Agent sign-in cards change from bot actors and API calls alike (no `.await` while held).
static SIGN_IN: std::sync::Mutex<()> = std::sync::Mutex::new(());

// The card's title names the agent.
const BEFORE_FIRST: &str = "Needs you to sign in before your first message.";
const NEEDED: &str = "Needs you to sign in.";
const HOLDING: &str = "Needs you to sign in. Your message goes out again once you're signed in.";

/// A new bot whose agent isn't signed in shows its sign-in card right away, so the user signs in
/// before writing instead of after the first message fails. The agent's own check runs in the
/// background.
///
/// A bot with its own command runs that, not the agent's CLI or build, which the check would start: it gets its card
/// when a turn of its own asks to sign in. The check downloads nothing ([`Fetch::OnComputer`]): an agent whose
/// registry build isn't here yet gets it on the bot's first start, as the user asked, and asks then.
pub fn ask_before_first_message(hub: &Arc<Hub>, cfg: &BotConfig) {
    if backends::harness(&cfg.backend).is_none() {
        return;
    }
    if cfg.command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
        return check_skipped(hub, &cfg.backend, "own_command");
    }
    let login = Login::of(&hub.store, cfg);
    if login.profile.is_none() && backends::signed_in(&cfg.backend) == Some(true) {
        return;
    }
    let (hub, bot, backend) = (hub.clone(), cfg.id.clone(), cfg.backend.clone());
    tokio::spawn(async move {
        let asked = match check(&hub, &backend, login.profile.as_deref(), Fetch::OnComputer).await {
            Ok(Some(false)) => ask_first(&hub, &bot, &login),
            // Other chats waiting on this login go on.
            Ok(Some(true)) => signed_in(&hub, &backend, login.profile.as_deref()),
            Ok(None) => Ok(()),
            Err(error) if crate::agent::auth::not_downloaded(&error) => {
                check_skipped(&hub, &backend, "not_downloaded");
                Ok(())
            }
            Err(error) => {
                tracing::info!(bot, backend, error = format!("{error:#}"), "sign-in check failed");
                Ok(())
            }
        };
        if let Err(error) = asked {
            tracing::warn!(bot, error = format!("{error:#}"), "couldn't ask to sign in");
        }
    });
}

/// A new bot's sign-in check didn't run `backend` for `reason` (`sign_in_check_skipped`).
fn check_skipped(hub: &Hub, backend: &str, reason: &str) {
    let props = serde_json::Map::from_iter([("agent".into(), json!(backend)), ("reason".into(), json!(reason))]);
    analytics::capture(hub, Event::SignInCheckSkipped, props);
}

/// Bot `bot`'s card asking to sign in to `login` before its first message, unless the user moved the bot to another
/// agent or login meanwhile: checked under the lock that `agent_changed`'s cancelling takes, so a move can't slip in
/// between.
fn ask_first(hub: &Hub, bot: &str, login: &Login) -> Result<()> {
    let _guard = SIGN_IN.locked();
    if !still_on(hub, bot, login) {
        return Ok(());
    }
    let mut props = serde_json::Map::from_iter([("agent".to_owned(), json!(login.backend))]);
    // Codex on a provider of its own needs no OpenAI sign-in: asked anyway, the 2.58.2 fix is undone.
    if login.backend == "codex" {
        let provider = crate::agent::project_settings::codex_provider(&hub.store, login.profile.as_deref());
        props.insert("provider".to_owned(), provider.into());
    }
    analytics::capture(hub, Event::SignInAskedBeforeFirst, props);
    post(hub, bot, &Lane::main(bot), login, &[], None, BEFORE_FIRST)
}

/// Bot `bot` still runs on `login` as its own agent.
fn still_on(hub: &Hub, bot: &str, login: &Login) -> bool {
    hub.store.bot(bot).ok().flatten().is_some_and(|row| !row.deleted && Login::of(&hub.store, &row.config) == *login)
}

/// Bot `before` became `after`: when its own agent or login changed, the sign-in cards that wait on another login are
/// cancelled, since the bot no longer runs on it (#1118). Gives back the messages they held, for the caller to send
/// again once the bot's actor runs on `after` ([`send_again`]); its fallbacks post their own card when one needs
/// signing in.
#[must_use = "the messages the cancelled cards held go out again once the actor has the new config"]
pub fn agent_changed(hub: &Hub, before: &BotConfig, after: &BotConfig) -> Vec<String> {
    let own = Login::of(&hub.store, after);
    if Login::of(&hub.store, before) == own {
        return Vec::new();
    }
    cancel_others(hub, &after.id, &own, |_| true, "switched").unwrap_or_else(|error| {
        tracing::warn!(bot = %after.id, error = format!("{error:#}"), "couldn't cancel the sign-in cards");
        Vec::new()
    })
}

/// Cancels bot `bot`'s pending sign-in cards for logins other than `own` that `stale` picks, reporting each at `stage`,
/// and gives back the messages they held.
fn cancel_others(
    hub: &Hub,
    bot: &str,
    own: &Login,
    stale: impl Fn(&crate::store::Entry) -> bool,
    stage: &str,
) -> Result<Vec<String>> {
    let _guard = SIGN_IN.locked();
    let mut held = Vec::new();
    for card in hub.store.pending_sign_ins_of(bot)? {
        let request = &card.data["connectionRequest"];
        let on = Login {
            backend: request["backend"].as_str().unwrap_or_default().to_owned(),
            profile: request["loginProfile"].as_str().map(str::to_owned),
        };
        if on == *own || !stale(&card) {
            continue;
        }
        let mut data = card.data.clone();
        data["connectionRequest"]["status"] = serde_json::to_value(RequestStatus::Cancelled)?;
        hub.set_entry(&card.id, &data).ok_or_else(|| anyhow!("could not cancel the sign-in request"))?;
        let props =
            serde_json::Map::from_iter([("agent".to_owned(), json!(on.backend)), ("stage".to_owned(), json!(stage))]);
        analytics::capture(hub, Event::StaleSignInCard, props);
        let ids = data["connectionRequest"]["entryIds"].as_array().cloned().unwrap_or_default();
        held.extend(ids.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    Ok(held)
}

/// What the agent's own check says about the sign-in of `login_profile`, or of the computer's own login (`None`:
/// can't tell).
async fn check(hub: &Arc<Hub>, backend: &str, login_profile: Option<&str>, fetch: Fetch) -> Result<Option<bool>> {
    let Some(id) = login_profile else {
        crate::agent::auth::open_vault(hub, backend, None).await?;
        return crate::agent::auth::check_signed_in(&hub.store, backend, fetch).await;
    };
    Ok(Some(login_profiles::check(&hub.store, id).await?.account.signed_in))
}

/// Re-checks every installed agent's sign-in, and who each is signed in as; chats waiting on one that's signed
/// in now go on.
pub async fn refresh(hub: &Hub) {
    backends::refresh_sign_in(|agent| crate::agent::auth::saved_vars(&hub.store, agent)).await;
    login_profiles::refresh_default().await;
    // The Usage screens call each default login by who it signs in.
    crate::usage::login_profiles_changed(hub);
    for h in backends::HARNESSES.iter().filter(|h| backends::signed_in(h.id) == Some(true)) {
        if let Err(error) = agent_signed_in(hub, h.id) {
            tracing::warn!(backend = h.id, error = format!("{error:#}"), "couldn't complete the sign-in cards");
        }
    }
}

/// `bot`'s turn failed because `login` needs signing in: a card in `lane` asks the user to, and `entries` (the messages
/// it couldn't answer) go out again once they have, each to the chat it was written in. A bot keeps one such card per
/// login in each chat; messages that fail later join it. A background thread's card is in its bot's chat, marked as its
/// task's (`task`), and kept apart from the bot's own.
pub fn invite(
    hub: &Hub,
    bot: &str,
    lane: &Lane,
    login: &Login,
    entries: &[String],
    task: Option<&TaskMark>,
) -> Result<()> {
    // A routine's, a room's or another bot's turn has no message of the user's to send again.
    let text = if entries.is_empty() { NEEDED } else { HOLDING };
    invite_saying(hub, bot, lane, login, entries, task, text)
}

/// The card, saying `text` when it's new. Its title names the agent.
fn invite_saying(
    hub: &Hub,
    bot: &str,
    lane: &Lane,
    login: &Login,
    entries: &[String],
    task: Option<&TaskMark>,
    text: &str,
) -> Result<()> {
    let _guard = SIGN_IN.locked();
    post(hub, bot, lane, login, entries, task, text)
}

/// [`invite_saying`] under `SIGN_IN`, held by the caller.
fn post(
    hub: &Hub,
    bot: &str,
    lane: &Lane,
    login: &Login,
    entries: &[String],
    task: Option<&TaskMark>,
    text: &str,
) -> Result<()> {
    let backend = login.backend.as_str();
    // In a room the card's chat is the room's: `botId` says whose it is.
    let mine = |card: &crate::store::Entry| {
        let request = &card.data["connectionRequest"];
        card.bot_id == lane.chat
            && request["botId"] == bot
            && request["loginProfile"].as_str() == login.profile.as_deref()
            && card.data["thread"]["id"].as_str() == task.map(TaskMark::thread)
    };
    if let Some(card) = hub.store.pending_sign_ins(backend)?.into_iter().find(mine) {
        let mut data = card.data.clone();
        let mut ids = data["connectionRequest"]["entryIds"].as_array().cloned().unwrap_or_default();
        let held = ids.len();
        for id in entries {
            if !ids.iter().any(|v| v == id.as_str()) {
                ids.push(json!(id));
            }
        }
        if ids.len() > held {
            data["text"] = HOLDING.into();
            data["connectionRequest"]["entryIds"] = Value::Array(ids);
        }
        // A thread's card is the task's it works on now (the next task joins the thread).
        if let Some(task) = task {
            task.apply(&mut data);
        }
        if data != card.data {
            hub.set_entry(&card.id, &data).ok_or_else(|| anyhow!("could not update the sign-in request"))?;
        }
        return Ok(());
    }
    let name = backends::harness(backend).map_or(backend, |h| h.name);
    let mut request = json!({"kind": RequestKind::Agent, "status": RequestStatus::Pending, "title": name,
        "botId": bot, "backend": backend, "entryIds": entries});
    // A login profile's: the apps open that sign-in, not the computer's own.
    if let Some(profile) = &login.profile {
        request["loginProfile"] = profile.as_str().into();
    }
    let mut data = json!({"text": text, "connectionRequest": request});
    if let Some(task) = task {
        task.apply(&mut data);
    }
    hub.add_entry(lane, EntryKind::Notice, hub.store.max_turn(bot), &data)
        .ok_or_else(|| anyhow!("could not save the sign-in request"))?;
    Ok(())
}

/// A turn of `cfg`'s agent just finished, so the login it ran on is signed in whatever Codync last found (the
/// user signed in outside Codync, or since the host started): its cards complete.
pub fn answered(hub: &Hub, cfg: &BotConfig) {
    let backend = cfg.backend.as_str();
    left_behind(hub, cfg);
    if backends::harness(backend).is_none() {
        // Routines waiting for this agent run again: one Codync can't sign in to waits only for its install.
        hub.routines.agent_ready(&hub.store, backend, None, crate::routines::setup::Via::Answered);
        return;
    }
    let profile = login_profiles::of_bot(&hub.store, backend, cfg);
    // Routines waiting for this login run again.
    hub.routines.agent_ready(&hub.store, backend, profile, crate::routines::setup::Via::Answered);
    let news = if let Some(id) = profile {
        login_profiles::note_signed_in(&hub.store, id, true)
    } else {
        // A prompt got through, so an earlier auth refusal is over. A check that had said signed in was right then.
        if backends::clear_prompt_refused(backend) {
            let props = serde_json::Map::from_iter([("agent".to_owned(), json!(backend))]);
            analytics::capture(hub, Event::SignInOverruled, props);
        }
        let known = backends::signed_in(backend) == Some(true);
        backends::set_signed_in(backend, Some(true));
        !known
    };
    if news && let Err(error) = signed_in(hub, backend, profile) {
        tracing::warn!(backend, error = format!("{error:#}"), "couldn't complete the sign-in cards");
    }
}

/// `cfg` answered as its bot's own agent, yet a card asking to sign in before the first message waits on another
/// login: one the bot was moved off before Codync cancelled such cards (#1118). It is cancelled now.
fn left_behind(hub: &Hub, cfg: &BotConfig) {
    let own = Login::of(&hub.store, cfg);
    if !still_on(hub, &cfg.id, &own) {
        // A fallback answered: the bot's own agent may still need the user.
        return;
    }
    // The bot's actor already runs on `own`: what the cards held goes to it now.
    let sent = cancel_others(hub, &cfg.id, &own, |card| card.data["text"] == BEFORE_FIRST, "answered")
        .and_then(|held| send_again(hub, held.iter().map(String::as_str)));
    if let Err(error) = sent {
        tracing::warn!(bot = %cfg.id, error = format!("{error:#}"), "couldn't cancel the sign-in cards");
    }
}

/// Agent `backend` is signed in now on the computer's own login: the sign-in cards of the bots on it complete,
/// and the messages they hold go out again (a message older than a day doesn't).
pub fn agent_signed_in(hub: &Hub, backend: &str) -> Result<()> {
    signed_in(hub, backend, None)
}

/// The card `bot` got for agent `backend` is answered: whether the login it waits on is signed in now, which
/// completes that login's cards.
pub async fn confirm(hub: &Arc<Hub>, backend: &str, login_profile: Option<&str>) -> Result<bool> {
    if check(hub, backend, login_profile, Fetch::Allowed).await? != Some(true) {
        return Ok(false);
    }
    signed_in(hub, backend, login_profile)?;
    Ok(true)
}

/// Checks login profile `id`'s sign-in for the apps: `{signedIn, loginProfile}`. Chats that asked the user to
/// sign it in go on once it is.
pub async fn check_login_profile(hub: &Hub, id: &str) -> Result<Value> {
    settled(hub, &login_profiles::check(&hub.store, id).await?)
}

/// Gives API key login profile `id` its keys (`login_profiles::keys::set`), and answers as
/// [`check_login_profile`] does.
pub async fn set_keys(hub: &Hub, id: &str, typed: &serde_json::Map<String, Value>, import: &[String]) -> Result<Value> {
    let profile = login_profiles::keys::set(&hub.store, id, typed, import).await?;
    crate::agent::fallback::given_keys(hub, &profile.account.agent, Some(id));
    settled(hub, &profile)
}

/// `profile` as just checked or changed: once it's signed in, the cards that wait on it complete.
fn settled(hub: &Hub, profile: &login_profiles::Profile) -> Result<Value> {
    if profile.account.signed_in {
        signed_in(hub, &profile.account.agent, Some(&profile.account.id))?;
    } else {
        // Signed out, it leaves the Usage screens.
        crate::usage::login_profiles_changed(hub);
    }
    Ok(profile.status())
}

/// `backend` is signed in now on `login_profile`, or on the computer's own login: the cards of the bots on that
/// login complete.
pub fn signed_in(hub: &Hub, backend: &str, login_profile: Option<&str>) -> Result<()> {
    crate::agent::fallback::signed_in(hub, backend, login_profile);
    hub.routines.agent_ready(&hub.store, backend, login_profile, crate::routines::setup::Via::SignedIn);
    crate::agent::auth::model_list_signed_in(&hub.store, backend, login_profile);
    crate::agent::mcp_status::signed_in(&hub.store, backend, login_profile);
    if login_profile.is_some() {
        // Its limits are read and listed from now on.
        crate::usage::login_profiles_changed(hub);
    }
    let _guard = SIGN_IN.locked();
    for card in hub.store.pending_sign_ins(backend)? {
        if card.data["connectionRequest"]["loginProfile"].as_str() != login_profile {
            continue;
        }
        let mut data = card.data.clone();
        data["connectionRequest"]["status"] = serde_json::to_value(RequestStatus::Ready)?;
        hub.set_entry(&card.id, &data).ok_or_else(|| anyhow!("could not complete the sign-in request"))?;
        let ids = data["connectionRequest"]["entryIds"].as_array().cloned().unwrap_or_default();
        // One card's messages that can't go out don't keep the next card's from going.
        if let Err(error) = send_again(hub, ids.iter().filter_map(Value::as_str)) {
            tracing::warn!(card = card.id, error = format!("{error:#}"), "couldn't send held messages again");
        }
    }
    Ok(())
}

/// Signs account login profile `id` in through its agent itself (a browser on this computer), then checks it as
/// [`check_login_profile`] does. An API key profile has no such sign-in.
pub async fn sign_in_account(hub: &Hub, id: &str) -> Result<Value> {
    let backend = login_profiles::find_account(&hub.store, id)?.agent;
    // The login profile isn't removed under its sign-in.
    let _running = login_profiles::Running::on(id);
    crate::agent::auth::authenticate_account(hub, &backend, id).await?;
    // A finished sign-in counts again, whatever a prompt was refused for before.
    backends::clear_prompt_refused(id);
    crate::agent::fallback::given_keys(hub, &backend, Some(id));
    check_login_profile(hub, id).await
}

/// The messages `ids` that couldn't be answered go out again, each to the chat it was written in: a bot's own, or
/// a background thread's (its task's message, while the thread still works on that task, however long it waited). A
/// bot's own message older than a day doesn't, nor one the user took back (a rewind), nor one whose chat is gone.
pub fn send_again<'a>(hub: &Hub, ids: impl IntoIterator<Item = &'a str>) -> Result<()> {
    for mut entry in ids.into_iter().filter_map(|id| hub.store.entry(id)).filter(|e| e.data["removed"] != true) {
        let Some(bot) = hub.store.bot(&entry.bot_id)?.filter(|b| !b.deleted) else { continue };
        let goes = if bot.config.is_thread() {
            // A thread whose task was stopped, or went back to the box, has nothing to answer it in.
            crate::chat::work::card_task(&hub.store, &bot.config).is_some()
        } else {
            now_ms() - entry.created_at <= MAX_AGE
        };
        if !goes {
            continue;
        }
        let prompt = crate::chat::prompt::of_entry(hub, &bot.config, &entry);
        entry.data["status"] = "queued".into();
        hub.set_entry(&entry.id, &entry.data);
        let lane = Lane::main(&entry.bot_id);
        hub.send_cmd(&bot.config.id, Cmd::Send { lane, entry_id: entry.id, text: prompt })?;
    }
    Ok(())
}
