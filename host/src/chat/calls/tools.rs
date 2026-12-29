//! The voice's tools (`callTool`): what it may do for the user on the call. They run here, on the bot's chat.

use super::context::{self, RECENT};
use crate::hub::{Hub, Runtime};
use crate::store::{BotConfig, Entry, EntryKind};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::sync::Arc;

/// The tools' declarations in JSON Schema form (each client spells them for its provider).
pub fn declarations() -> Value {
    json!([
        {"name": "send_to_bot", "description": "Send a message to the bot on the computer, as if the user typed it. Its reply arrives later.",
         "parameters": {"type": "object", "properties": {"text": {"type": "string", "description": "The message"}}, "required": ["text"]}},
        {"name": "bot_status", "description": "Whether the bot is idle or working, what it is doing, any approval it is waiting for, and its work in the background (what is working, waiting or needs the user).",
         "parameters": {"type": "object", "properties": {}}},
        {"name": "recent_messages", "description": "The latest messages in the chat with the bot, oldest first.",
         "parameters": {"type": "object", "properties": {"count": {"type": "integer", "description": "How many, 1-20"}}}},
        {"name": "answer_approval", "description": "Answer the bot's pending approval request with one of its options.",
         "parameters": {"type": "object", "properties": {"option": {"type": "string", "description": "The option's name"}}, "required": ["option"]}},
        {"name": "stop_bot", "description": "Stop what the bot is doing now, its work in the background included.",
         "parameters": {"type": "object", "properties": {}}},
        {"name": "search_memory", "description": "Search what the bot remembers about the user and their work.",
         "parameters": {"type": "object", "properties": {"query": {"type": "string", "description": "Words to look for"}}, "required": ["query"]}},
    ])
}

/// Runs one of the voice's tool calls on call `call`'s bot, after adding what was said that the app still held
/// (`lines`). A failure is the tool's answer, for the voice to say.
pub async fn call(hub: &Arc<Hub>, call: &str, name: &str, args: &Value, lines: &Value) -> Value {
    let run = async {
        let bot = super::bot_of(&hub.store, call).ok_or_else(|| anyhow!("The call has ended."))?;
        super::add_lines(hub, call, lines)?;
        let cfg =
            hub.store.bot(&bot)?.filter(|r| !r.deleted).ok_or_else(|| anyhow!("The bot isn't available."))?.config;
        match name {
            "send_to_bot" => relay(hub, &cfg, call, args["text"].as_str().unwrap_or_default()),
            "bot_status" => Ok(status(hub, &cfg)),
            "recent_messages" => Ok(recent(hub, &cfg, args["count"].as_i64().unwrap_or(6))),
            "answer_approval" => answer(hub, &cfg, args["option"].as_str().unwrap_or_default()),
            "stop_bot" => stop(hub, &cfg),
            // With Codync's memory off the memory tool answers so itself.
            "search_memory" if !cfg.is_group() => {
                crate::chat::memory::tool_call(hub, &cfg.id, "search_memory", args).await
            }
            _ => Err(anyhow!("Unknown tool {name}.")),
        }
    };
    run.await.unwrap_or_else(|e| json!({"error": format!("{e:#}")}))
}

/// `send_to_bot`: the voice's words to the bot, with what the user said since the bot last heard from the call,
/// word for word. The message is the call's, so the chat shows it only there.
fn relay(hub: &Arc<Hub>, cfg: &BotConfig, call: &str, text: &str) -> Result<Value> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(json!({"error": "Nothing to send."}));
    }
    let said = super::take_said(&hub.store, call)?;
    let mut data = json!({"text": text, "attachments": [], "call": call, "from": "voice"});
    if !said.is_empty() && said != text {
        data[super::CALL_WORDS] = said.into();
    }
    crate::chat::messages::post(hub, cfg, data)?;
    Ok(json!({"sent": true, "note": "The bot's reply will arrive as a separate message."}))
}

fn status(hub: &Hub, cfg: &BotConfig) -> Value {
    let rt = runtime(hub, cfg);
    let mut out = json!({"status": rt.status, "activity": rt.activity});
    let recent = hub.store.history(&cfg.id, i64::MAX, RECENT).unwrap_or_default();
    if let Some(w) = waiting(&recent) {
        out["approval"] = json!({"request": w.request, "options": w.options});
        // Asked by its work in the background: which.
        if let Some(work) = w.work {
            out["approval"]["work"] = work.into();
        }
    }
    // What it works on away from the chat, and what waits.
    if let Some(lines) = crate::chat::work::going_on(hub, cfg, "Its", None).filter(|_| !cfg.is_group()) {
        out["background"] = lines.into();
    }
    out
}

fn recent(hub: &Hub, cfg: &BotConfig, count: i64) -> Value {
    let said = context::said(hub, cfg, count.clamp(1, 20), 1_500);
    json!({"messages": said.into_iter().map(|(from, text)| json!({"from": from, "text": text})).collect::<Vec<_>>()})
}

/// The bot's runtime; a group's is that of the member working in it.
pub(super) fn runtime(hub: &Hub, cfg: &BotConfig) -> Runtime {
    if cfg.is_group() { hub.group_runtime(cfg) } else { hub.runtime(&cfg.id) }
}

/// An approval the bot waits for: its card, what it asks and its options' names.
pub(super) struct Waiting<'a> {
    pub card: &'a Entry,
    pub request: &'a str,
    pub options: Vec<&'a str>,
    /// The work in the background that asks, by its title; none for the chat's own turn.
    pub work: Option<&'a str>,
}

/// The newest approval card still pending in `recent` (oldest first).
pub(super) fn waiting(recent: &[Entry]) -> Option<Waiting<'_>> {
    let card =
        recent.iter().rev().find(|e| e.kind == EntryKind::Permission.as_str() && e.data["status"] == "pending")?;
    let (request, options) = approval(&card.data);
    let work = card.data["thread"]["title"].as_str().filter(|title| !title.is_empty());
    Some(Waiting { card, request, options, work })
}

/// What an approval card asks and its options' names.
pub(super) fn approval(data: &Value) -> (&str, Vec<&str>) {
    let request = (data["tool"]["title"].as_str().or_else(|| data["title"].as_str()))
        .or_else(|| data["command"].as_str())
        .unwrap_or_default();
    (request, data["options"].as_array().into_iter().flatten().map(option_word).filter(|w| !w.is_empty()).collect())
}

/// What the voice calls an option: the agent's own name for it, else the standard words for its kind (Codync's own
/// cards send no names, for clients to label them in the app's language).
fn option_word(o: &Value) -> &str {
    let name = o["name"].as_str().map(str::trim).unwrap_or_default();
    if !name.is_empty() {
        return name;
    }
    match o["kind"].as_str() {
        Some("allow_once") => "Allow once",
        Some("allow_always") => "Always allow",
        Some("reject_once") => "Deny",
        Some("reject_always") => "Never",
        _ => "",
    }
}

fn answer(hub: &Arc<Hub>, cfg: &BotConfig, option: &str) -> Result<Value> {
    let recent = hub.store.history(&cfg.id, i64::MAX, RECENT).unwrap_or_default();
    let Some(card) = waiting(&recent).map(|w| w.card) else {
        return Ok(json!({"error": "Nothing is waiting for approval."}));
    };
    // It opens the bot's own sandbox, which only a press in the user's app does.
    if card.data[crate::agent::bot::NETWORK].is_object() {
        return Ok(
            json!({"error": "The user answers this one on its card in the app: it is about the bot's sandbox."}),
        );
    }
    let options = card.data["options"].as_array().cloned().unwrap_or_default();
    let Some(pick) = pick(&options, option) else {
        let names: Vec<String> = options.iter().map(option_name).collect();
        return Ok(json!({"error": "No such option.", "options": names}));
    };
    // A card in a group belongs to the bot that asked; a side question's to the question.
    let option_id = pick["optionId"].as_str().map(str::to_owned);
    crate::chat::side::cards::press(hub, card, option_id)?;
    Ok(json!({"answered": option_word(pick)}))
}

fn option_name(o: &Value) -> String {
    option_word(o).to_lowercase()
}

/// The option the user picked by name (any case) or id, else the one whose name holds what they said or the other
/// way round. An option with no words to say is picked by its id only.
fn pick<'a>(options: &'a [Value], wanted: &str) -> Option<&'a Value> {
    let lower = wanted.to_lowercase();
    let named = |o: &&Value| !option_name(o).is_empty();
    options.iter().find(|o| (named(o) && option_name(o) == lower) || o["optionId"] == wanted).or_else(|| {
        let near = |o: &&Value| {
            named(o) && !lower.is_empty() && (option_name(o).contains(&lower) || lower.contains(&option_name(o)))
        };
        options.iter().find(near)
    })
}

fn stop(hub: &Arc<Hub>, cfg: &BotConfig) -> Result<Value> {
    if cfg.is_group() {
        crate::chat::rounds::stop(hub, &cfg.id);
    } else {
        hub.stop_bot(&cfg.id)?;
        // Its work in the background too: "stop" on a call means all of it.
        crate::chat::work::stop(hub, &cfg.id, None)?;
    }
    Ok(json!({"stopped": true}))
}
