//! A bot reacts to the message it's answering with one emoji (the `chat` server's `react`):
//! the user's message in its own chat, or someone's in a group's room turn. The bot's actor
//! picks the message (`Actor::react`), since it knows what the turn answers.

use crate::hub::Hub;
use crate::store::{Entry, EntryKind, Lane};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};

pub const TOOL: &str = "react";
/// Room messages searched for the one to react to.
const RECENT: i64 = 24;
/// A bot reacts at most once among a chat's latest this many messages.
const SPACING: i64 = 6;

pub fn tool() -> Value {
    json!({
        "name": TOOL,
        "description": "React to the message you're answering with one emoji, as a person would in a chat app. It replaces your earlier reaction on that message.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "emoji": {"type": "string", "description": "One emoji, e.g. ❤️ 👍 🎉 😂."},
                "to": {"type": "string", "description": "Group chats: whose newest message you react to, \"user\" or a participant's name. Without it: the newest message that isn't yours."},
            },
            "required": ["emoji"],
        },
        "annotations": {"readOnlyHint": false, "idempotentHint": true},
    })
}

/// In a room, the newest message up to `shown` (the newest the bot's prompt showed) from `to`, or from anyone
/// but `bot` when `None`.
pub fn in_room(hub: &Hub, lane: &Lane, bot: &str, to: Option<&str>, shown: i64) -> Result<String> {
    let to = to.map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty());
    let from = |e: &Entry| match (&to, e.data["author"].as_str()) {
        (_, Some(author)) if author == bot => false,
        (None, _) => true,
        (Some(to), _) if e.kind == EntryKind::User.as_str() => to == "user",
        (Some(to), Some(author)) => hub.bot_name(author).trim().to_lowercase() == *to,
        (Some(_), None) => false,
    };
    hub.store
        .messages_after(lane, 0, RECENT)?
        .into_iter()
        .rev()
        .find(|e| e.seq <= shown && from(e))
        .map(|e| e.id)
        .ok_or_else(|| anyhow!("no recent message from {} in this chat", to.as_deref().unwrap_or("anyone else")))
}

/// Whether `bot` reacted to one of the lane's last [`SPACING`] messages other than `target`: reactions stay rare
/// whatever the agent makes of its instructions.
pub fn reacted_lately(hub: &Hub, lane: &Lane, bot: &str, target: &str) -> Result<bool> {
    let mine = |e: &Entry| e.data["botReactions"].as_array().is_some_and(|rs| rs.iter().any(|r| r["bot"] == bot));
    Ok(hub.store.messages_after(lane, 0, SPACING)?.iter().any(|e| e.id != target && mine(e)))
}

/// A room line's reactions, as members read them: ` (reactions: User 👍, Owen 🎉)`, or nothing.
pub fn describe(hub: &Hub, e: &Entry) -> String {
    let user =
        e.data["reactions"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|r| format!("User {r}"));
    let bots = e.data["botReactions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some(format!("{} {}", hub.bot_name(r["bot"].as_str()?), r["emoji"].as_str()?)));
    let all: Vec<String> = user.chain(bots).collect();
    if all.is_empty() { String::new() } else { format!(" (reactions: {})", all.join(", ")) }
}
