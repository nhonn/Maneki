//! Plugins an agent has installed for the user. Claude also lists project installs
//! and plugins its settings turn off; those stay out. A manifest's other fields
//! (hooks, tokens) stay in the file.

use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use toml_edit::{DocumentMut, Item};

use super::{MAX_DEPTH, MAX_ITEMS, MCP_BYTES, NAME_CHARS, TEXT_CHARS, clip, homes, is_dir, read_limited, skipped_name};

use super::Named;

const MANIFESTS: &[&str] = &[
    ".cursor-plugin/plugin.json",
    ".claude-plugin/plugin.json",
    ".codebuddy-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".copilot-plugin/plugin.json",
    "plugin.json",
];

pub(super) fn list(backend: &str, home: &Path) -> Vec<Named> {
    let mut out = Vec::new();
    match backend {
        "claude" => {
            read_installed(
                &home.join(".claude/plugins/installed_plugins.json"),
                &mut out,
                true,
                &disabled_claude(home),
            );
        }
        "copilot" => read_copilot(home, &mut out),
        "codex" => read_codex(home, &mut out),
        _ => {
            for file in homes(home, indexes(backend)) {
                read_installed(&file, &mut out, false, &HashSet::new());
            }
        }
    }
    super::dedupe(&mut out);
    out.truncate(MAX_ITEMS);
    out
}

fn indexes(backend: &str) -> &'static [&'static str] {
    match backend {
        "cursor" => &[".cursor/plugins/installed_plugins.json"],
        "codebuddy" | "workbuddy" => &[".codebuddy/plugins/installed_plugins.json"],
        _ => &[],
    }
}

fn disabled_claude(home: &Path) -> HashSet<String> {
    let Some(text) = read_limited(&home.join(".claude/settings.json"), MCP_BYTES) else { return HashSet::new() };
    let Ok(value) = serde_json::from_str::<Value>(&text) else { return HashSet::new() };
    value
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, on)| on.as_bool() == Some(false))
        .map(|(key, _)| key.clone())
        .collect()
}

fn read_installed(path: &Path, out: &mut Vec<Named>, user_only: bool, disabled: &HashSet<String>) {
    let Some(text) = read_limited(path, MCP_BYTES) else { return };
    let Ok(value) = serde_json::from_str::<Value>(&text) else { return };
    let Some(plugins) = value.get("plugins").and_then(Value::as_object) else { return };
    for (key, entry) in plugins {
        if out.len() >= MAX_ITEMS || disabled.contains(key) {
            continue;
        }
        let Some(install) = chosen_install(entry, user_only) else { continue };
        let fallback = key.split('@').next().unwrap_or(key);
        let item = install
            .get("installPath")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .and_then(|dir| manifest_under(Path::new(dir)))
            .unwrap_or_else(|| Named {
                name: clip(fallback, NAME_CHARS),
                description: String::new(),
                detail: String::new(),
            });
        if !item.name.is_empty() {
            out.push(item);
        }
    }
}

fn chosen_install(entry: &Value, user_only: bool) -> Option<&serde_json::Map<String, Value>> {
    let rows: Vec<&serde_json::Map<String, Value>> = match entry {
        Value::Array(rows) => rows.iter().filter_map(Value::as_object).collect(),
        Value::Object(row) => vec![row],
        _ => return None,
    };
    if user_only {
        rows.into_iter().find(|row| row.get("scope").and_then(Value::as_str) == Some("user"))
    } else {
        rows.into_iter().next()
    }
}

fn read_copilot(home: &Path, out: &mut Vec<Named>) {
    let path = home.join(".copilot/installed-plugins");
    if path.is_file() {
        read_installed(&path, out, false, &HashSet::new());
        return;
    }
    walk_plugins(&path, 0, out);
}

/// `[plugins."<name>@<marketplace>"]` tables in Codex's `config.toml`, each named by its cached
/// manifest. `enabled = false` leaves the plugin out. (`codync_agent::skill_files` reads the same layouts to find a
/// plugin's skills.)
fn read_codex(home: &Path, out: &mut Vec<Named>) {
    let Some(text) = read_limited(&home.join(".codex/config.toml"), MCP_BYTES) else { return };
    let Ok(doc) = text.parse::<DocumentMut>() else { return };
    let Some(plugins) = doc.get("plugins").and_then(Item::as_table_like) else { return };
    let cache = home.join(".codex/plugins/cache");
    for (key, plugin) in plugins.iter() {
        if out.len() >= MAX_ITEMS {
            return;
        }
        if plugin.get("enabled").and_then(Item::as_bool) == Some(false) {
            continue;
        }
        let Some((name, market)) = key.split_once('@').filter(|(name, market)| !name.is_empty() && !market.is_empty())
        else {
            continue;
        };
        let item = manifest_under(&cache.join(market).join(name)).unwrap_or(Named {
            name: clip(name, NAME_CHARS),
            description: String::new(),
            detail: String::new(),
        });
        if !item.name.is_empty() {
            out.push(item);
        }
    }
}

fn walk_plugins(dir: &Path, depth: usize, out: &mut Vec<Named>) {
    if depth > MAX_DEPTH || out.len() >= MAX_ITEMS || !is_dir(dir) {
        return;
    }
    if let Some(item) = manifest_here(dir) {
        out.push(item);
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
        if is_dir(&path) {
            walk_plugins(&path, depth + 1, out);
        }
    }
}

fn manifest_here(dir: &Path) -> Option<Named> {
    MANIFESTS.iter().map(|rel| dir.join(rel)).find(|path| path.is_file()).and_then(|path| plugin_meta(&path))
}

fn manifest_under(dir: &Path) -> Option<Named> {
    if let Some(item) = manifest_here(dir) {
        return Some(item);
    }
    let mut children =
        std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| is_dir(p)).collect::<Vec<_>>();
    children.sort();
    children.into_iter().rev().find_map(|child| {
        let name = child.file_name()?.to_string_lossy();
        if skipped_name(&name) { None } else { manifest_here(&child) }
    })
}

fn plugin_meta(path: &Path) -> Option<Named> {
    let text = read_limited(path, MCP_BYTES)?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let obj = value.as_object()?;
    let fallback = path.parent().and_then(|dir| dir.file_name()).and_then(|n| n.to_str()).unwrap_or("plugin");
    let name = obj.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(fallback);
    let name = clip(name, NAME_CHARS);
    if name.is_empty() {
        return None;
    }
    let description = obj.get("description").and_then(Value::as_str).unwrap_or("");
    Some(Named { name, description: clip(description, TEXT_CHARS), detail: String::new() })
}
