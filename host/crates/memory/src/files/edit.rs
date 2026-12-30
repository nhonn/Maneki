//! The user's own edits in an app: `MEMORY.md` whole or a note as its description and body, and what the checks say of
//! them. Unlike a bot's, these may change or take out anything; the checks refuse only what memory may never
//! hold, and sizes only warn, as for a bot.

use super::facts::gained;
use super::{MAIN, description, frontmatter, gained_lines, warnings};
use crate::check::{self, Refusal, Warning};
use crate::store::unmarked;

/// A note's description and body, as the apps edit them: the frontmatter goes, its other lines too.
pub fn split_note(content: &str) -> (Option<String>, String) {
    let body = frontmatter(content)
        .and_then(|rest| {
            let mut at = 0;
            for line in rest.split_inclusive('\n') {
                at += line.len();
                if line.trim() == "---" {
                    return Some(&rest[at..]);
                }
            }
            None
        })
        .unwrap_or(content);
    (description(content), body.trim_start_matches(['\r', '\n']).to_owned())
}

/// A note made of its description and body.
pub fn compose_note(description: &str, body: &str) -> String {
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("---\ndescription: {description}\n---\n\n{}\n", body.trim_end())
}

/// What a change the user makes in an app (`before`: the file it was made on) is told, of the lines it brings in:
/// refused for what memory may never hold (hidden text, planted instructions, secrets), and for a new description
/// that fails those checks; past a size, or without a description, saved with a warning.
pub fn check_users(name: &str, bot: Option<&str>, before: Option<&str>, after: &str) -> Result<Vec<Warning>, Refusal> {
    let new: Vec<&str> =
        gained(before, Some(after)).into_iter().filter(|line| !line.starts_with('#')).map(unmarked).collect();
    gained_lines(name, &new)?;
    check::secrets_added(before, after)?;
    if let Some(description) = description(after).filter(|d| before.and_then(description).as_ref() != Some(d)) {
        check::content(&description)?;
    }
    if name != MAIN && after.trim().is_empty() {
        return Err(Refusal::Empty);
    }
    Ok(warnings(bot, name, before, after, &new))
}
