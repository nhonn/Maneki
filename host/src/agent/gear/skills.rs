//! Skill folders an agent keeps in the user's home. A symlink to a folder is followed;
//! `MAX_DEPTH` stops a loop. Claude reads `~/.claude/skills` only. Codex and Cursor also
//! read `~/.agents/skills`, as does `dsh` (`DeepSeek` Harness) after its own `~/.dsh/skills`.
//! Copilot keeps its own `~/.copilot/skills`.

use std::path::Path;

use super::{
    MAX_DEPTH, MAX_ITEMS, NAME_CHARS, SKILL_BYTES, TEXT_CHARS, clip, homes, is_dir, read_limited, skipped_name,
};
use crate::market::front_matter;

use super::Named;

pub(super) fn list(backend: &str, home: &Path) -> Vec<Named> {
    let mut out = read(home, roots(backend));
    super::dedupe(&mut out);
    out
}

/// The skills in `folders`, each read up to `MAX_ITEMS` of its own, so a full one never hides another's.
fn read(home: &Path, folders: &[&str]) -> Vec<Named> {
    let mut out = Vec::new();
    for root in homes(home, folders) {
        let mut found = Vec::new();
        walk(&root, 0, &mut found);
        out.append(&mut found);
    }
    out
}

/// How many skills `~/.<backend>/skills` holds when [`roots`] doesn't read that folder, where most agents keep their
/// own: skills missing from [`list`], as `~/.dsh/skills`' were.
pub(super) fn unread(backend: &str, home: &Path) -> usize {
    let own = format!(".{backend}/skills");
    if roots(backend).contains(&own.as_str()) {
        return 0;
    }
    read(home, &[&own]).len()
}

/// Of two skills with the same name, the one in the later folder is listed (`dedupe`).
fn roots(backend: &str) -> &'static [&'static str] {
    match backend {
        "cursor" => &[
            ".cursor/skills-cursor",
            ".cursor/skills",
            ".cursor/cloud-skills",
            ".agents/skills",
            ".claude/skills",
            ".codex/skills",
            ".grok/skills",
        ],
        "claude" => &[".claude/skills"],
        "copilot" => &[".copilot/skills"],
        "codex" => &[".codex/skills", ".agents/skills"],
        "dsh" => &[".agents/skills", ".dsh/skills"],
        "grok" => &[".grok/skills", ".agents/skills"],
        "codebuddy" | "workbuddy" => &[".codebuddy/skills", ".claude/skills", ".agents/skills"],
        "gemini" | "antigravity" => &[".gemini/skills", ".agents/skills"],
        _ => &[".agents/skills"],
    }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<Named>) {
    if depth > MAX_DEPTH || out.len() >= MAX_ITEMS || !is_dir(dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if out.len() >= MAX_ITEMS {
            return;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if skipped_name(&name) {
            continue;
        }
        let path = entry.path();
        if !is_dir(&path) {
            continue;
        }
        let skill = path.join("SKILL.md");
        if skill.is_file() {
            if let Some(item) = skill_item(&skill, &name) {
                out.push(item);
            }
        } else {
            walk(&path, depth + 1, out);
        }
    }
}

fn skill_item(path: &Path, folder: &str) -> Option<Named> {
    let text = read_limited(path, SKILL_BYTES)?;
    let (name, description) = front_matter(&text);
    let name = clip(&name.unwrap_or_else(|| folder.to_owned()), NAME_CHARS);
    if name.is_empty() {
        return None;
    }
    Some(Named { name, description: clip(&description.unwrap_or_default(), TEXT_CHARS), detail: String::new() })
}
