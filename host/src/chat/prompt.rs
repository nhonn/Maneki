//! What a user message asks the agent: a `<user_message>` with its id, the note on the message it replies to, its
//! text with a `/skill …` command expanded, then the paths of the files attached to it.

use crate::chat::{replies, uploads};
use crate::hub::Hub;
use crate::prompt::{Element, Tag, When};
use crate::store::{BotConfig, Entry, Store};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The field of a host entry that holds what the agent hears when its `text` is only what the thread shows: a later
/// entry, shown as a quote where it happened (the report-due note, the next task's brief), so its tags stay out of it.
pub const TOLD: &str = "told";

/// A message as the agent reads it, in parts: Codync's notes before its words (the skills it asked for), the words
/// themselves (outside words: the user's, an app's), and what follows them (the user's own words on a call, the
/// files it came with).
#[derive(Clone, Debug, Default)]
pub struct Asked {
    pub notes: Vec<Element>,
    pub words: String,
    pub after: Vec<Element>,
}

impl Asked {
    /// The agent's own `/command`: it runs only while it starts the prompt, so it goes as typed.
    pub fn command(&self) -> bool {
        self.notes.is_empty() && self.words.starts_with('/')
    }

    /// In `tag`: the notes and files as tags of their own, the words escaped.
    pub fn within(&self, tag: Element) -> Element {
        let tag = tag.children(&self.notes);
        let tag = if self.words.is_empty() { tag } else { tag.data(&self.words) };
        tag.children(&self.after)
    }

    /// With no tag around it: the notes, the words as written and the files, a paragraph each.
    pub fn plain(&self) -> String {
        let notes = self.notes.iter().map(ToString::to_string);
        let words = Some(self.words.clone()).filter(|w| !w.is_empty());
        let after = self.after.iter().map(ToString::to_string);
        notes.chain(words).chain(after).collect::<Vec<_>>().join("\n\n")
    }
}

/// `skills`: what the asked bot's message may ask for (`market::Askable`). `root`: the chat's uploads (`uploads::root`; a group's
/// own in a group). `data`: the message as saved in the chat (its text, who wrote it, its `{id, name}` attachments).
pub fn of_message(store: &Store, skills: crate::market::Askable<'_>, root: &Path, data: &Value) -> Asked {
    let text = data["text"].as_str().unwrap_or_default();
    let attachments = data["attachments"].as_array().map_or(&[][..], Vec::as_slice);
    let (notes, words) = match crate::market::expand_command(store, skills, text, crate::market::Words::of(data)) {
        Some(expanded) => (expanded.notes, expanded.task.to_owned()),
        None => (Vec::new(), text.to_owned()),
    };
    let paths: Vec<PathBuf> = attachments.iter().filter_map(|meta| uploads::path_of(root, meta)).collect();
    // What the user said on a call since the bot last heard from it, word for word (`calls::tools::relay`).
    let on_call = data[crate::chat::calls::CALL_WORDS]
        .as_str()
        .map(|said| Element::new(Tag::UserWords).attr("when", When::OnCall).data(said));
    let files = (!paths.is_empty()).then(|| uploads::files(&paths));
    Asked { notes, words, after: on_call.into_iter().chain(files).collect() }
}

/// What a user message `e` in `bot`'s own chat asks the agent: a `<user_message>` with its id, which
/// `send_message`'s `reply_to` quotes. An agent's own `/command` goes as typed: it only runs while it starts the
/// prompt. What the host wrote (a task's brief, what a chat passes on to its thread) goes as written: the user never
/// sees it, so there is nothing to quote. An agent on its own (`BotConfig::plain`) has no `send_message`: it hears the
/// words alone. An outside app's message (`work::external`) is an `<outside_app>`, never the user's.
pub fn of_entry(hub: &Hub, bot: &BotConfig, e: &Entry) -> String {
    let data = &e.data;
    if let Some(told) = data[TOLD].as_str().filter(|_| data["from"] == "host") {
        return told.to_owned();
    }
    // The agent's own skills count later in the user's message too: it reads their files first.
    let agent_skills = crate::agent::bot::agent_skills(hub, bot, data["text"].as_str().unwrap_or_default());
    let enabled = bot.all_skills();
    let skills = crate::market::Askable { enabled: &enabled, agent: &agent_skills.found };
    let asked = of_message(&hub.store, skills, &uploads::root(bot), data);
    let app = crate::chat::work::external::app(data);
    // An app's message is always its own, even one that starts with `/`: it never runs as the agent's command.
    if app.is_none() && (asked.command() || data["from"] == "host") {
        return passed(bot, data, &asked);
    }
    let tag = match app {
        Some(app) => crate::chat::work::external::element(app),
        None if bot.plain => return asked.plain(),
        None => Element::new(Tag::UserMessage),
    };
    let tag = if bot.plain { tag } else { tag.attr("id", &e.id) };
    let replying = replies::note(hub, &bot.id, &data["replyTo"]).filter(|_| !bot.plain);
    asked.within(tag.children(replying.as_ref())).to_string()
}

/// What the host wrote to a thread, as it hears it: what a bot's chat passed on to its task's thread (`update_task`)
/// says so. What came home of its talks says it by itself (`team::conclusion`).
fn passed(bot: &BotConfig, data: &Value, asked: &Asked) -> String {
    let kind = if bot.plan { crate::chat::work::Kind::Plan } else { crate::chat::work::Kind::Work };
    if crate::chat::work::is_passed_on(data) && !bot.plain {
        crate::chat::work::relayed(asked, kind)
    } else {
        asked.plain()
    }
}
