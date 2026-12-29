//! Tokens and cost from Mistral Vibe's session logs. There is no plan
//! percent here — that lives behind a browser cookie — so these are notes,
//! not limit bars.
//!
//! A `messages.jsonl` line with a time and a token or cost count contributes
//! only when that time is today, including a session opened yesterday. A
//! session with no such lines counts only when its folder started today.
//!
//! Vibe 3.x keeps each session under `unified/<id>/` instead. Its running total
//! is the `tokenUsage` of the generation `CURRENT` names; the journal and the
//! chunks only repeat single replies (the journal twice, and folded away after
//! each turn), so they are not added. 3.x records no cost, and no time per
//! reply, so a session counts only when its `meta.json` `start_time` is today.

use serde_json::Value;
use std::path::Path;

use super::Window;

pub fn collect() -> Option<Vec<Window>> {
    let root = dirs::home_dir()?.join(".vibe/logs/session");
    if !root.is_dir() {
        return None;
    }
    let now = super::now_ms();
    let start = local_midnight(now)?;
    Some(windows_in(&root, start, now))
}

fn windows_in(root: &Path, start: i64, now: i64) -> Vec<Window> {
    let mut tokens = 0.0;
    let mut cost = 0.0;
    let mut from_stamp = false;
    let mut from_dated = false;
    let Some(entries) = std::fs::read_dir(root).ok() else { return Vec::new() };
    let end = now.saturating_add(86_400_000);
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(at) = session_ms(name) else { continue };
        let log = entry.path().join("messages.jsonl");
        // Untouched since midnight, and opened before today: it cannot add to today's total.
        if at < start && !written_since(&log, start) {
            continue;
        }
        if let Some((session_tokens, session_cost)) = dated_usage(&log, start, end) {
            if session_tokens > 0.0 || session_cost > 0.0 {
                from_dated = true;
                tokens += session_tokens;
                cost += session_cost;
            }
            continue;
        }
        if !(start..=end).contains(&at) {
            continue;
        }
        let Some((session_tokens, session_cost)) = read_meta(&entry.path().join("meta.json")) else { continue };
        if session_tokens > 0.0 || session_cost > 0.0 {
            from_stamp = true;
            tokens += session_tokens;
            cost += session_cost;
        }
    }
    let unified = unified_tokens(&root.join("unified"), start, end);
    if unified > 0.0 {
        from_stamp = true;
        tokens += unified;
    }
    notes(tokens, cost, from_stamp && !from_dated)
}

/// The published totals of the Vibe 3.x sessions that started today.
// ponytail: a turn still running shows once Vibe folds it into the next generation.
fn unified_tokens(root: &Path, start: i64, end: i64) -> f64 {
    let Ok(entries) = std::fs::read_dir(root) else { return 0.0 };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|dir| {
            read_json(&dir.join("meta.json"))
                .and_then(|meta| super::iso_ms(meta["start_time"].as_str()?))
                .is_some_and(|at| (start..=end).contains(&at))
        })
        .filter_map(|dir| published_tokens(&dir))
        .sum()
}

fn published_tokens(dir: &Path) -> Option<f64> {
    let current = read_json(&dir.join("CURRENT"))?;
    // The store is not ours: the generation is a path part only as Vibe's 16 digits.
    let generation =
        current["generation"].as_str().filter(|g| g.len() == 16 && g.bytes().all(|b| b.is_ascii_digit()))?;
    let state = read_json(&dir.join("generations").join(generation).join("projection-state.json"))?;
    json_f64(&state["snapshot"]["session"]["tokenUsage"]["totalTokens"])
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Whether `path` was last written at or after `start` (ms). Missing counts as not written.
fn written_since(path: &Path, start: i64) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    let Ok(modified) = meta.modified() else { return true };
    let Ok(elapsed) = modified.duration_since(std::time::UNIX_EPOCH) else { return true };
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX) >= start
}

/// Today's totals when the file has dated usage lines. `None` when it does not,
/// so the session total can be used for a folder started today.
fn dated_usage(path: &Path, start: i64, end: i64) -> Option<(f64, f64)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut saw = false;
    let mut tokens = 0.0;
    let mut cost = 0.0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
        let Some(record) = usage_record(&value) else { continue };
        // An undated line can't be placed in a day: it leaves the session total to `meta.json`.
        let Some(at) = record.at else { continue };
        saw = true;
        if !(start..=end).contains(&at) {
            continue;
        }
        tokens += record.tokens;
        cost += record.cost;
    }
    saw.then_some((tokens, cost))
}

struct Dated {
    at: Option<i64>,
    tokens: f64,
    cost: f64,
}

fn usage_record(value: &Value) -> Option<Dated> {
    let tokens = token_count(value);
    let cost = json_f64(&value["cost"]).or_else(|| json_f64(&value["usage"]["cost"]));
    if tokens.is_none() && cost.is_none() {
        return None;
    }
    Some(Dated { at: message_time(value), tokens: tokens.unwrap_or(0.0), cost: cost.unwrap_or(0.0) })
}

fn token_count(value: &Value) -> Option<f64> {
    let usage = value.get("usage").filter(|v| v.is_object()).unwrap_or(value);
    if let Some(total) = json_f64(&usage["total_tokens"]) {
        return Some(total);
    }
    let prompt = json_f64(&usage["prompt_tokens"]);
    let completion = json_f64(&usage["completion_tokens"]);
    if prompt.is_none() && completion.is_none() {
        return json_f64(&usage["tokens"]);
    }
    Some(prompt.unwrap_or(0.0) + completion.unwrap_or(0.0))
}

fn message_time(value: &Value) -> Option<i64> {
    let stamp = ["created_at", "timestamp"].iter().find_map(|key| value.get(*key).filter(|v| !v.is_null()))?;
    if let Some(text) = stamp.as_str() {
        return super::iso_ms(text);
    }
    let n = stamp.as_i64().or_else(|| stamp.as_f64().and_then(super::finite_i64))?;
    Some(if n > 100_000_000_000 { n } else { n.saturating_mul(1000) })
}

fn json_f64(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_i64().map(|n| n as f64))
}

fn notes(tokens: f64, cost: f64, stamp_only: bool) -> Vec<Window> {
    // Parentheses, not " · ": the apps read the part after " · " as Claude's model name.
    let (token_label, cost_label) =
        if stamp_only { ("Tokens (started today)", "Cost (started today)") } else { ("Tokens today", "Cost today") };
    let mut windows = Vec::new();
    if tokens > 0.0 {
        windows.push(Window::note("tokens", token_label, token_text(tokens)));
    }
    if cost > 0.0 {
        windows.push(Window::note("cost", cost_label, format!("${cost:.2}")));
    }
    windows
}

fn read_meta(path: &Path) -> Option<(f64, f64)> {
    let value = read_json(path)?;
    let stats = &value["stats"];
    let tokens = json_f64(&stats["session_total_llm_tokens"]).unwrap_or(0.0);
    let cost = json_f64(&stats["session_cost"]).unwrap_or(0.0);
    Some((tokens, cost))
}

/// `session_YYYYMMDD_HHMMSS`, the stamp Vibe puts on the folder, in UTC.
fn session_ms(name: &str) -> Option<i64> {
    let stamp = name.strip_prefix("session_")?;
    let (date, time) = stamp.split_once('_')?;
    if date.len() != 8 || time.len() < 6 {
        return None;
    }
    let year: i32 = date[0..4].parse().ok()?;
    let month: u32 = date[4..6].parse().ok()?;
    let day: u32 = date[6..8].parse().ok()?;
    let hour: u32 = time[0..2].parse().ok()?;
    let minute: u32 = time[2..4].parse().ok()?;
    let second: u32 = time[4..6].parse().ok()?;
    let at = chrono::NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, minute, second)?;
    Some(at.and_utc().timestamp_millis())
}

fn local_midnight(now_ms: i64) -> Option<i64> {
    let now = chrono::DateTime::from_timestamp_millis(now_ms)?.with_timezone(&chrono::Local);
    let day = now.date_naive();
    Some(day.and_hms_opt(0, 0, 0)?.and_local_timezone(chrono::Local).single()?.timestamp_millis())
}

fn token_text(n: f64) -> String {
    if n >= 1_000_000.0 {
        format!("{:.1}M tokens", n / 1_000_000.0)
    } else if n >= 1_000.0 {
        format!("{:.1}k tokens", n / 1_000.0)
    } else {
        format!("{n:.0} tokens")
    }
}
