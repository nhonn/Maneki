//! Current Codex plan windows, read through the CLI's account API without a model turn.

use crate::acp::Acp;
use crate::codex_app::{self, ClientInfo};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

use super::Window;

const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// `env` points it at a login profile's folder; empty for the default login. `client` is who asks.
pub async fn collect(env: Vec<(String, String)>, client: ClientInfo) -> Option<Vec<Window>> {
    let reading = read_live(move || codex_app::start(&env), client, READ_TIMEOUT).await;
    // A failed sign-in or an unavailable CLI must not leave an expired snapshot on screen.
    match reading {
        Ok(windows) => Some(windows.unwrap_or_default()),
        Err(error) => {
            tracing::debug!(error = format!("{error:#}"), "codex account usage was unavailable");
            Some(Vec::new())
        }
    }
}

async fn read_live(
    start: impl FnOnce() -> Result<Option<Arc<Acp>>> + Send + 'static,
    client: ClientInfo,
    timeout: Duration,
) -> Result<Option<Vec<Window>>> {
    let limits = codex_app::session(start, client, timeout, read_limits).await?;
    Ok(limits.map(|limits| parse(&limits, super::now_ms())))
}

async fn read_limits(client: &Acp) -> Result<Value> {
    let limits = client.request("account/rateLimits/read", json!({})).await;
    limits.context("reading Codex account rate limits")
}

fn parse(response: &Value, now_ms: i64) -> Vec<Window> {
    let limits = response["rateLimitsByLimitId"]
        .get("codex")
        .filter(|v| v.is_object())
        .or_else(|| response.get("rateLimits").filter(|v| v.is_object()));
    let Some(limits) = limits else { return Vec::new() };
    ["primary", "secondary"].into_iter().filter_map(|id| window(id, &limits[id], now_ms)).collect()
}

fn window(id: &str, value: &Value, now_ms: i64) -> Option<Window> {
    let percent = value["usedPercent"].as_f64().filter(|p| p.is_finite() && *p >= 0.0)?;
    let resets = value["resetsAt"].as_i64().map(|s| s.saturating_mul(1000));
    if resets.is_some_and(|at| at <= now_ms) {
        return None;
    }
    // interface-text-ok: the lengths the plans have are phrases, and any other shows as it is
    let label = match value["windowDurationMins"].as_i64().unwrap_or(0) {
        300 => "5-hour".to_owned(),
        1440 => "Daily".to_owned(),
        10080 => "Weekly".to_owned(),
        43200 => "Monthly".to_owned(),
        m if m > 0 && m % 1440 == 0 => format!("{}-day", m / 1440),
        m if m > 0 && m % 60 == 0 => format!("{}-hour", m / 60),
        m if m > 0 => format!("{m}-minute"),
        _ => "Subscription".to_owned(),
    };
    Some(Window::new(id, label, percent.min(100.0), resets))
}
