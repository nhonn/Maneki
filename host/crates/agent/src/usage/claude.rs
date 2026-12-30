//! Claude plan windows: the CLI's `/usage` report, the status-line hook, and
//! the ACP adapter's rate-limit event.

use serde_json::Value;

use super::Window;

/// Flags for `claude -p /usage`. Stream JSON carries the structured
/// `usage_report`. The empty strict MCP config keeps the check from starting
/// every MCP server the user has set up. `--settings` blanks the variables
/// that route Claude Code off the subscription, whether the environment or a
/// settings file sets them: a routed `/usage` reports token costs instead of
/// the plan's limits (#372). The rest of the settings' `env`, a proxy for one,
/// still applies.
const USAGE_ARGS: [&str; 11] = [
    "-p",
    "/usage",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--strict-mcp-config",
    "--mcp-config",
    r#"{"mcpServers":{}}"#,
    "--settings",
    r#"{"env":{"ANTHROPIC_API_KEY":"","ANTHROPIC_AUTH_TOKEN":"","ANTHROPIC_BASE_URL":"","CLAUDE_CODE_USE_BEDROCK":"","CLAUDE_CODE_USE_VERTEX":"","CLAUDE_CODE_USE_FOUNDRY":""}}"#,
];

/// `claude -p /usage`: Claude Code's own local usage report, no model call.
/// `env` points it at a login profile's folder; empty for the default login.
pub async fn collect(env: Vec<(String, String)>) -> Option<Vec<Window>> {
    let mut command = tokio::process::Command::new(super::command::program("claude")?);
    crate::shell::apply_env(command.as_std_mut(), &env);
    let out = tokio::time::timeout(
        std::time::Duration::from_mins(1),
        command
            .args(USAGE_ARGS)
            .current_dir(dirs::home_dir()?)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let windows = parse_usage_stream(&String::from_utf8_lossy(&out.stdout));
    (!windows.is_empty()).then_some(windows)
}

/// The `usage_report` event's limits, exact instants included; a CLI without
/// one leaves its report text in the `result` event. The text's reset times
/// follow the CLI's date formatting, which differs between platforms.
fn parse_usage_stream(stdout: &str) -> Vec<Window> {
    let events: Vec<Value> = stdout.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    if let Some(limits) = events.iter().find_map(|e| e["usage_report"]["rate_limits"]["limits"].as_array()) {
        return limits.iter().filter_map(report_window).collect();
    }
    events.iter().find_map(|e| e["result"].as_str()).map(parse_claude_usage).unwrap_or_default()
}

/// One of `usage_report.rate_limits.limits`:
/// `{"kind": "weekly_scoped", "percent": 0, "resets_at": "2026-10-31T03:59:59+00:00", "scope": {"model": {"display_name": "Fable"}}}`.
// interface-text-ok: the apps show a model's week by the model alone, and the terminal looks up each part
fn report_window(limit: &Value) -> Option<Window> {
    let (id, label) = match limit["kind"].as_str()? {
        "session" => ("five_hour".to_owned(), "5-hour".to_owned()),
        "weekly_all" => ("seven_day".to_owned(), "Weekly".to_owned()),
        "weekly_scoped" => {
            let model = limit["scope"]["model"]["display_name"].as_str()?;
            (format!("seven_day_{}", model.to_lowercase()), format!("Weekly · {model}"))
        }
        _ => return None,
    };
    let resets = limit["resets_at"].as_str().and_then(super::iso_ms);
    Some(Window::new(id, label, limit["percent"].as_f64()?, resets))
}

/// Lines like `Current week (all models): 53% used · resets Sep 26 at 12pm (Asia/Taipei)`.
// interface-text-ok: the apps show a model's week by the model alone, and the terminal looks up each part
fn parse_claude_usage(text: &str) -> Vec<Window> {
    text.lines()
        .filter_map(|line| {
            let (name, rest) = line.trim().split_once(": ")?;
            let percent: f64 = rest.split_once("% used")?.0.trim().parse().ok()?;
            let resets = rest.split_once("resets ").map(|(_, r)| r.trim().to_owned());
            let (id, label) = match name {
                "Current session" => ("five_hour".to_owned(), "5-hour".to_owned()),
                "Current week (all models)" => ("seven_day".to_owned(), "Weekly".to_owned()),
                n => {
                    let model = n.strip_prefix("Current week (")?.strip_suffix(')')?;
                    (format!("seven_day_{}", model.to_lowercase()), format!("Weekly · {model}"))
                }
            };
            Some(Window { resets_text: resets, ..Window::new(id, label, percent, None) })
        })
        .collect()
}

/// The windows in Claude Code's status-line JSON (`rate_limits`), which its status-line command is given.
pub fn statusline(body: &Value) -> Vec<Window> {
    let rl = &body["rate_limits"];
    ["five_hour", "seven_day"]
        .into_iter()
        .filter_map(|key| {
            let (_, label) = claude_kind(key)?;
            let percent = rl[key]["used_percentage"].as_f64()?;
            Some(Window::new(key, label, percent, rl[key]["resets_at"].as_i64().map(|s| s.saturating_mul(1000))))
        })
        .collect()
}

/// The windows in the Claude ACP adapter's rate-limit event, `usage_update._meta["_claude/rateLimit"]` (the SDK's
/// `SDKRateLimitInfo`): the limit the event is about, and the others it lists in `unifiedWindows`: the only place a
/// limit that is merely `allowed` has its utilization. A `claude setup-token` login is read this
/// way, because its `/usage` reports no plan limits. Claude Code marks the field internal and the
/// SDK's types leave it out, so an event without it reads as before.
pub fn rate_limit(info: &Value) -> Vec<Window> {
    let listed = info["unifiedWindows"].as_object().into_iter().flatten();
    let mut windows: Vec<Window> = listed.filter_map(|(kind, limit)| unified_window(kind, limit)).collect();
    if let Some(own) = claude_window(info) {
        windows.retain(|w| w.id != own.id);
        windows.push(own);
    }
    windows
}

fn claude_window(info: &Value) -> Option<Window> {
    let (id, label) = claude_kind(info["rateLimitType"].as_str()?)?;
    // A limit that refused a request comes without a utilization: it is used up.
    let percent = match info["utilization"].as_f64() {
        Some(u) => fraction_percent(u),
        None if info["status"] == "rejected" => 100.0,
        None => return None,
    };
    Some(Window::new(id, label, percent, reset_ms(&info["resetsAt"])))
}

/// One of `unifiedWindows`: `{"utilization": 0.26, "resetsAt": 1794470400, "status": "allowed"}`.
fn unified_window(kind: &str, limit: &Value) -> Option<Window> {
    let (id, label) = claude_kind(kind)?;
    let percent = fraction_percent(limit["utilization"].as_f64()?);
    Some(Window::new(id, label, percent, reset_ms(&limit["resetsAt"])))
}

/// The SDK's utilization is a 0–1 fraction (from the unified rate-limit headers), above 1 once
/// usage runs past the cap: that is used up.
fn fraction_percent(utilization: f64) -> f64 {
    (utilization * 100.0).clamp(0.0, 100.0)
}

/// A limit kind's window id and label, the ones the `/usage` report gives it, so both readings
/// land on one row. `seven_day_overage_included` is what Claude Code itself calls the "Fable
/// limit"; the event names no model, so the name is fixed here as it is there.
// interface-text-ok: the apps show a model's week by the model alone, and the terminal looks up each part
fn claude_kind(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "five_hour" => Some(("five_hour", "5-hour")),
        "seven_day" => Some(("seven_day", "Weekly")),
        "seven_day_opus" => Some(("seven_day_opus", "Weekly · Opus")),
        "seven_day_sonnet" => Some(("seven_day_sonnet", "Weekly · Sonnet")),
        "seven_day_overage_included" => Some(("seven_day_fable", "Weekly · Fable")),
        _ => None,
    }
}

/// `resetsAt` as epoch milliseconds: it comes in seconds, but accept milliseconds too.
fn reset_ms(at: &Value) -> Option<i64> {
    at.as_i64().map(|t| if t > 100_000_000_000 { t } else { t.saturating_mul(1000) })
}
