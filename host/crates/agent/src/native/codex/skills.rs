//! Codex's skills, as `skills/list` answers them: what the client lists as `/` commands beside Codex's own
//! `/compact`, and the skill a prompt that opens with `/<name>` picks. Codex reads no `/<name>` itself (its terminal
//! UI's picker sends the skill as an input item of its own), so the adapter sends that item.

use crate::events::{Command, Event};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;

/// Codex's own command, which no skill of the same name replaces.
const COMPACT: &str = "compact";

/// A skill Codex has on for the session's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    name: String,
    description: String,
    /// Its `SKILL.md`.
    path: String,
}

/// The enabled skills of a `skills/list` answer, the first of each name.
pub fn from_list(listed: &Value) -> Vec<Skill> {
    let mut seen = HashSet::from([COMPACT]);
    let entries = listed["data"].as_array().into_iter().flatten();
    entries
        .flat_map(|entry| entry["skills"].as_array().into_iter().flatten())
        .filter(|skill| skill["enabled"] != false)
        .filter_map(|skill| {
            let (name, path) = (skill["name"].as_str()?, skill["path"].as_str()?);
            let short = [&skill["interface"]["shortDescription"], &skill["shortDescription"], &skill["description"]];
            let description = short.into_iter().find_map(|d| d.as_str().filter(|d| !d.is_empty())).unwrap_or_default();
            seen.insert(name).then(|| Skill {
                name: name.to_owned(),
                description: description.to_owned(),
                path: path.to_owned(),
            })
        })
        .collect()
}

/// The `/` commands a client offers: `/compact`, then `skills`, each with its `SKILL.md`.
pub fn commands(skills: &[Skill]) -> Event {
    let command = |name: &str, description: &str, skill_file| Command {
        name: name.to_owned(),
        description: Some(description.to_owned()),
        hint: None,
        skill_file,
    };
    let compact = command(COMPACT, "Summarize the conversation so far to free up context", None);
    let skills = skills.iter().map(|s| command(&s.name, &s.description, Some(PathBuf::from(&s.path))));
    Event::Commands(std::iter::once(compact).chain(skills).collect())
}

/// The `UserInput` of the skill `prompt` opens with (`/<name> …`), if it is one of `skills`.
pub fn picked(prompt: &Value, skills: &[Skill]) -> Option<Value> {
    let name = prompt[0]["text"].as_str()?.trim_start().strip_prefix('/')?.split_whitespace().next()?;
    let skill = skills.iter().find(|s| s.name == name)?;
    Some(json!({"type": "skill", "name": skill.name, "path": skill.path}))
}
