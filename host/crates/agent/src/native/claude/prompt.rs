//! An ACP prompt as the content of Claude Code's user message, and a saved session's transcript as the updates that
//! replay it (`session/load`).

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// ACP content blocks as Anthropic content blocks.
pub fn content(prompt: &Value) -> Value {
    let blocks = prompt.as_array().into_iter().flatten().filter_map(block);
    Value::Array(blocks.collect())
}

fn block(b: &Value) -> Option<Value> {
    match b["type"].as_str()? {
        "text" => Some(json!({"type": "text", "text": b["text"]})),
        "image" => Some(json!({"type": "image",
            "source": {"type": "base64", "media_type": b["mimeType"], "data": b["data"]}})),
        "resource" => {
            let resource = &b["resource"];
            let uri = resource["uri"].as_str().unwrap_or_default();
            let text = resource["text"].as_str()?;
            // interface-text-ok: the agent reads it
            Some(json!({"type": "text", "text": format!("<context ref=\"{uri}\">\n{text}\n</context>")}))
        }
        "resource_link" => {
            let uri = b["uri"].as_str()?;
            let name = b["name"].as_str().unwrap_or(uri);
            Some(json!({"type": "text", "text": format!("[@{name}]({uri})")}))
        }
        _ => None,
    }
}

/// Where Claude Code keeps its sessions: `$CLAUDE_CONFIG_DIR/projects`, else `~/.claude/projects`.
fn projects_dir() -> Option<PathBuf> {
    let base =
        std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| Some(dirs::home_dir()?.join(".claude")));
    base.map(|b| b.join("projects"))
}

/// The transcript of session `id`: in the folder of `cwd` first, else wherever Claude Code filed it.
fn find_transcript(id: &str, cwd: &Path) -> Option<PathBuf> {
    let projects = projects_dir()?;
    let file = format!("{id}.jsonl");
    let own = projects.join(folder_name(cwd)).join(&file);
    if own.is_file() {
        return Some(own);
    }
    std::fs::read_dir(&projects).ok()?.flatten().map(|d| d.path().join(&file)).find(|p| p.is_file())
}

/// Session `id`'s transcript ([`find_transcript`]), looked up off the async runtime: it may list every project folder.
pub async fn transcript(id: &str, cwd: &Path) -> Option<PathBuf> {
    let (id, cwd) = (id.to_owned(), cwd.to_owned());
    tokio::task::spawn_blocking(move || find_transcript(&id, &cwd)).await.ok().flatten()
}

/// How many compactions session `id`'s transcript holds (its `compact_boundary` lines); 0 for a new session.
pub async fn compactions(id: &str, cwd: &Path) -> u32 {
    let Some(path) = transcript(id, cwd).await else { return 0 };
    let Ok(text) = tokio::fs::read_to_string(&path).await else { return 0 };
    let count = text.lines().filter(|l| l.contains("\"compact_boundary\"")).count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Claude Code's folder name for a working directory: every character but letters and digits becomes `-`.
fn folder_name(cwd: &Path) -> String {
    cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// The transcript's lines a replay reads: the conversation, without Claude Code's own notes to itself (`isMeta`).
pub fn replay_lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|l| {
        (matches!(l["type"].as_str(), Some("user" | "assistant")) && l["isMeta"] != true)
            || l["subtype"] == "compact_boundary"
    })
}
