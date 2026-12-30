//! Quote replies: a message the user sends in answer to an earlier one of the same chat (theirs or a bot's).
//! `send` stores the answered message as the new one's `replyTo`; the agent reads it as a note before the text.
//! A bot quotes the same way, with `reply_to` on `send_message` and `send_file` (`chat::outbox`).
//! A reply can answer one part of the message, the text the user selected in it: the quote is then that part.

use crate::hub::Hub;
use crate::prompt::{Element, Tag};
use crate::store::{EntryKind, Store, message_text};
use anyhow::{Result, anyhow, ensure};
use maneki_agent::acp;
use serde_json::{Value, json};

/// How much of the answered message's text the reply keeps.
const QUOTE_BYTES: usize = 500;
/// How much of a selected part it keeps: the user picked it on purpose, so it gets more room than a whole message.
const PART_BYTES: usize = 4000;

/// What `send` stores as `replyTo`: the message answered (`id`, in `chat`), who wrote it (`"user"` or a bot id), its
/// text (or its files' names), and the artifact when it's an artifact card. With `part`, the text the user selected in
/// that message, the quote is that part (`part: true`). The part is taken as sent: it comes from the user's own app, and
/// what they select in the rendered message isn't a substring of its Markdown source.
pub fn quote(store: &Store, chat: &str, id: &str, part: Option<&str>) -> Result<Value> {
    let e = store
        .entry(id)
        .filter(|e| e.bot_id == chat || artifact_card_for(store, e, chat))
        .ok_or_else(|| anyhow!("unknown message"))?;
    let user = e.kind == EntryKind::User.as_str();
    ensure!(e.is_message(), "only messages take replies");
    let author = if user { "user" } else { e.data["author"].as_str().unwrap_or(chat) };
    let text = message_text(&e.data);
    let reply = !user && e.data["request"].is_null() && crate::chat::team::conversation::get(store, chat).is_some();
    let text = if reply { crate::chat::team::conclusion::outward(&text) } else { text };
    let mut quote = quote_of(&e.id, author, text.trim());
    if let Some(artifact) = e.data["artifact"]["id"].as_str() {
        // Quoted under the artifact's current title: the card's text keeps the one it was published with.
        if let Some(current) = crate::chat::artifacts::get(store, author, artifact) {
            quote["text"] = crate::chat::artifacts::card_text(&current.title).into();
        }
        quote["artifact"] = artifact.into();
    } else if let Some(part) = part.map(str::trim).filter(|p| !p.is_empty()) {
        quote["text"] = acp::truncate(part, PART_BYTES).into();
        quote["part"] = true.into();
    }
    Ok(quote)
}

/// Whether `e` is an artifact card that a message in `chat` may be about though it's in another chat: its bot's
/// artifact is the bot's wherever its card went, so its own chat, the groups it is in and a group that holds a card of
/// that artifact (from a member since gone) reply to it from where the user opened it (the viewer's message box).
fn artifact_card_for(store: &Store, e: &crate::store::Entry, chat: &str) -> bool {
    let (Some(artifact), Some(author)) = (e.data["artifact"]["id"].as_str(), e.data["author"].as_str()) else {
        return false;
    };
    author == chat
        || crate::chat::group::chats::has_member(store, chat, author)
        || (crate::chat::group::chats::group(store, chat).is_some() && store.has_artifact_card(chat, artifact))
}

/// A `replyTo` quoting `text` of message `id` by `author`, as long as a quote keeps.
pub fn quote_of(id: &str, author: &str, text: &str) -> Value {
    json!({"id": id, "author": author, "text": acp::truncate(text, QUOTE_BYTES)})
}

/// A bot message's `data` with the message it quotes (`reply_to`, a `quote`), if any, as its `replyTo`.
pub fn with_quote(mut data: Value, quote: Option<Value>) -> Value {
    if let Some(quote) = quote {
        data["replyTo"] = quote;
    }
    data
}

/// The note `me` reads before a reply's text: a `<replying_to>` saying whose message it quotes ("This replies to your
/// message:", "… to this part of your message:" when the user selected a part) and the quote, or for its own
/// artifact's card, where that artifact is (`artifacts::note`). Coming from Codync, it stands even when the quoted
/// message is no longer in the agent's session.
pub fn note(hub: &Hub, me: &str, reply: &Value) -> Option<Element> {
    if reply["author"] == me
        && let Some(note) =
            reply["artifact"].as_str().and_then(|artifact| crate::chat::artifacts::note(&hub.store, me, artifact))
    {
        return Some(note);
    }
    let text = reply["text"].as_str()?.split_whitespace().collect::<Vec<_>>().join(" ");
    let whose = match reply["author"].as_str().unwrap_or_default() {
        "user" => "the user's earlier message".to_owned(),
        author if author == me => "your message".to_owned(),
        author => format!("{}'s message", hub.bot_name(author)),
    };
    let part = if reply["part"] == true { "this part of " } else { "" };
    // A bot's name is the user's to choose: the sentence goes in as outside words.
    Some(Element::new(Tag::ReplyingTo).data(&format!("This replies to {part}{whose}:")).data(&text))
}
