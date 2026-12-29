//! `JetBrains` AI credits, the monthly quota the IDE saves after AI Assistant
//! (and Junie) has been used. The newest IDE file wins. Nothing is requested.

use std::path::{Path, PathBuf};

use super::Window;

const FILE: &str = "options/AIAssistantQuotaManager2.xml";

pub fn collect() -> Option<Vec<Window>> {
    let mut files = Vec::new();
    for root in roots() {
        files.extend(quota_files(&root));
    }
    let newest = files.into_iter().max_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok())?;
    let text = std::fs::read_to_string(&newest).ok()?;
    let windows = parse(&text);
    (!windows.is_empty()).then_some(windows)
}

/// An IDE saved a quota here, with or without the `junie` CLI.
pub fn quota_saved() -> bool {
    roots().iter().any(|root| !quota_files(root).is_empty())
}

fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for base in [dirs::config_dir(), dirs::data_local_dir()].into_iter().flatten() {
        roots.push(base.join("JetBrains"));
        roots.push(base.join("Google"));
    }
    roots
}

fn quota_files(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries.filter_map(Result::ok).map(|entry| entry.path().join(FILE)).filter(|path| path.is_file()).collect()
}

fn parse(xml: &str) -> Vec<Window> {
    let Some(info) = option(xml, "quotaInfo") else { return Vec::new() };
    if let Some("Unknown" | "Error") = info["type"].as_str() {
        return Vec::new();
    }
    let Some(used) = number(&info["current"]) else { return Vec::new() };
    let Some(maximum) = number(&info["maximum"]) else { return Vec::new() };
    if maximum <= 0.0 {
        return Vec::new();
    }
    let percent = (used / maximum * 100.0).clamp(0.0, 100.0);
    let resets = option(xml, "nextRefill").and_then(|refill| refill["next"].as_str().and_then(super::iso_ms));
    vec![Window::new("monthly", "AI credits", percent, resets)]
}

fn option(xml: &str, name: &str) -> Option<serde_json::Value> {
    let marker = format!("name=\"{name}\"");
    let at = xml.find(&marker)?;
    let value_at = xml[at..].find("value=\"")? + at + "value=\"".len();
    let end = xml[value_at..].find('"')? + value_at;
    let text = decode(&xml[value_at..end]);
    serde_json::from_str(&text).ok()
}

fn decode(text: &str) -> String {
    let mut out = text.replace("&#10;", "\n");
    // Numeric entities, then the named ones. `&amp;` is last so `&quot;` survives.
    let mut decoded = String::new();
    let mut rest = out.as_str();
    while let Some(at) = rest.find("&#") {
        decoded.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find(';') else {
            decoded.push_str(&rest[at..]);
            rest = "";
            break;
        };
        if let Ok(code) = after[..end].parse::<u32>()
            && let Some(c) = char::from_u32(code)
        {
            decoded.push(c);
        }
        rest = &after[end + 1..];
    }
    decoded.push_str(rest);
    out = decoded;
    out = out.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">");
    out.replace("&amp;", "&")
}

fn number(value: &serde_json::Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str().and_then(|text| text.trim().parse().ok())).filter(|n| n.is_finite())
}
