//! What a message asks for by `/<id>`: the skills its words name (Codync's the bot has on, and the agent's own the
//! host found the file of), and the "read this skill first" lines the agent gets for them.

use crate::prompt::{Element, NoteKind};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// `/name rest` → `name` and the rest; the rest is `None` while the name is still being typed.
pub fn slash_command(text: &str) -> Option<(&str, Option<&str>)> {
    let body = text.strip_prefix('/')?;
    Some(match body.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, Some(rest)),
        None => (body, None),
    })
}

/// The `/<id>` words of a message: each starts the text or follows whitespace, and runs to the next
/// whitespace. The composer shows the ones naming a skill as chips anywhere in the text.
pub(crate) fn slash_words(text: &str) -> impl Iterator<Item = &str> {
    text.split(char::is_whitespace).filter_map(|word| word.strip_prefix('/')).filter(|id| !id.is_empty())
}

/// Whose a message's words are, which decides which of its `/<id>` words ask for a skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Words {
    /// The user's own (typed or pasted into their box, where the desktop draws a skill word as a chip): one anywhere.
    User,
    /// The host's (a task's brief) or an outside app's (`work::external`): only a `/<id>` starting it.
    Written,
}

impl Words {
    /// The words of a saved user message's `data`.
    pub fn of(data: &Value) -> Self {
        if data["from"] == "host" || data.get("mcp").is_some() { Self::Written } else { Self::User }
    }
}

/// The skills a message to a bot may ask for by `/<id>`: Codync's skills it has on (`enabled`), and in a bot's own
/// chat the agent's own skills Codync found the file of (`agent`, by name: `agent::bot::commands::listed_skills`),
/// which count only later in the text (one starting it is the agent's own command, which runs as typed).
#[derive(Clone, Copy, Debug)]
pub struct Askable<'a> {
    pub enabled: &'a [String],
    pub agent: &'a [(String, PathBuf)],
}

impl<'a> Askable<'a> {
    /// Only Codync's skills (a group, or a message the agent's skills don't apply to).
    pub fn codync(enabled: &'a [String]) -> Self {
        Self { enabled, agent: &[] }
    }

    fn agent_file(&self, id: &str) -> Option<&'a Path> {
        self.agent.iter().find(|(name, _)| name == id).map(|(_, file)| file.as_path())
    }
}

/// A skill a message asked for, by the id written: one of Codync's, or the agent's own with its `SKILL.md`.
enum Asked<'t, 'a> {
    Codync(&'t str),
    Agent { id: &'t str, file: &'a Path },
}

impl Asked<'_, '_> {
    fn id(&self) -> &str {
        match self {
            Self::Codync(id) | Self::Agent { id, .. } => id,
        }
    }
}

/// The skills a message names as `/<id>` words, each once, in the order written. None when it starts with a `/name`
/// that isn't one of Codync's (one of the agent's own commands, a path): that message goes as typed.
fn asked_ids<'t, 'a>(skills: Askable<'a>, text: &'t str, words: Words) -> Vec<Asked<'t, 'a>> {
    let leading = slash_command(text).map(|(id, _)| id);
    if leading.is_some_and(|id| !skills.enabled.iter().any(|e| e == id)) {
        return Vec::new();
    }
    let mut ids: Vec<Asked<'t, 'a>> = Vec::new();
    for id in slash_words(text) {
        let starts = Some(id) == leading;
        if !(starts || words == Words::User) || ids.iter().any(|a| a.id() == id) {
            continue;
        }
        if skills.enabled.iter().any(|e| e == id) {
            ids.push(Asked::Codync(id));
        } else if let Some(file) = skills.agent_file(id).filter(|_| !starts) {
            ids.push(Asked::Agent { id, file });
        }
    }
    ids
}

/// Where a message asked for a skill: a `/<id>` starting it, or only later in the text (a composer chip).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillPlace {
    Start,
    Text,
}

/// What a message asked for, for analytics: where the first skill stands, how many of Codync's and of the agent's own,
/// and how many of the agent's own it named whose `SKILL.md` was gone (they went as plain text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillsAsked {
    pub place: SkillPlace,
    pub skills: usize,
    pub agent_skills: usize,
    pub agent_skills_missing: usize,
}

/// What `text` asks for among `skills`, for analytics, counting the agent's skills in `gone` (listed as skills, their
/// files gone) it would have asked for; `None` when it asks for none.
pub fn asked_skills(skills: Askable<'_>, gone: &[String], text: &str, words: Words) -> Option<SkillsAsked> {
    let agent_count = |ids: &[Asked<'_, '_>]| ids.iter().filter(|a| matches!(a, Asked::Agent { .. })).count();
    let ids = asked_ids(skills, text, words);
    let gone: Vec<(String, PathBuf)> = gone.iter().map(|name| (name.clone(), PathBuf::new())).collect();
    let agent_skills_missing = agent_count(&asked_ids(Askable { agent: &gone, ..skills }, text, words));
    if ids.is_empty() && agent_skills_missing == 0 {
        return None;
    }
    let starts =
        matches!(ids.first(), Some(Asked::Codync(id)) if slash_command(text).is_some_and(|(lead, _)| lead == *id));
    let agent_skills = agent_count(&ids);
    Some(SkillsAsked {
        place: if starts { SkillPlace::Start } else { SkillPlace::Text },
        skills: ids.len() - agent_skills,
        agent_skills,
        agent_skills_missing,
    })
}

/// A message naming `/<skill id>`s of `skills`, at its start or later in the text, asks for those skills: the agent
/// gets told to read each first (a `<codync_note kind="skill">` each). One that starts the message is taken off it
/// (the rest is the task); one later in the text stays where it was written. A message that starts with another
/// `/name` (the agent's own command) asks for none, and so does a later one the user didn't write (`Words`). `None`
/// sends the message as written.
pub fn expand_command<'t>(
    store: &crate::store::Store,
    skills: Askable<'_>,
    text: &'t str,
    words: Words,
) -> Option<Expanded<'t>> {
    let ids = asked_ids(skills, text, words);
    if ids.is_empty() {
        return None;
    }
    let installed = super::skills(store);
    let picked: Vec<(String, PathBuf)> = ids
        .iter()
        .filter_map(|asked| match asked {
            Asked::Codync(id) => {
                installed.iter().find(|s| s.id == *id).map(|s| (s.name.clone(), s.dir().join("SKILL.md")))
            }
            Asked::Agent { id, file } => Some(((*id).to_owned(), file.to_path_buf())),
        })
        .collect();
    if picked.is_empty() {
        return None;
    }
    // A skill's name and path are the user's: the sentence goes in whole as outside words.
    let notes = picked
        .iter()
        .map(|(name, file)| {
            // interface-text-ok: the agent reads it
            NoteKind::Skill.element().data(&format!(
                "The user picked the \"{name}\" skill for this message. Read {} first and follow it.",
                file.display()
            ))
        })
        .collect();
    let task = match slash_command(text) {
        Some((id, rest)) if matches!(ids.first(), Some(Asked::Codync(first)) if *first == id) => {
            rest.unwrap_or_default()
        }
        _ => text,
    };
    Some(Expanded { notes, task: task.trim() })
}

/// What a message that asks for skills becomes ([`expand_command`]): a note for each skill, then the task.
#[derive(Debug, PartialEq, Eq)]
pub struct Expanded<'t> {
    pub notes: Vec<Element>,
    pub task: &'t str,
}

impl Expanded<'_> {}
