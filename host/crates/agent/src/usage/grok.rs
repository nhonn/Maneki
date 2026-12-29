//! Grok's plan: the `x.ai/billing` extension on its ACP server, which asks xAI itself, with no
//! session and no prompt. Signed out or on an API key, it answers with an error.
//! Field names are from the 1.0.75 binary; no signed-in computer has run it yet.

use serde_json::{Value, json};
use std::time::Duration;

use super::reading::{self, Stage};
use super::{App, Started, Window, acp_read, iso_ms};

const READ_TIMEOUT: Duration = Duration::from_secs(20);

pub async fn collect(app: &dyn App) -> Option<Vec<Window>> {
    reading::guarded(app, "grok", read(app)).await
}

async fn read(app: &dyn App) -> Result<Vec<Window>, Stage> {
    let Started { acp, inbox: _inbox, .. } = acp_read::start(app, "grok").await?;
    // ACP's extension methods take a leading underscore, which not every build expects.
    let ask = async {
        match acp.request("x.ai/billing", json!({})).await {
            Ok(reply) => Ok(reply),
            Err(first) => acp.request("_x.ai/billing", json!({})).await.map_err(|second| refusal(&first, &second)),
        }
    };
    let reply = tokio::time::timeout(READ_TIMEOUT, ask).await;
    acp.kill().await;
    let reply = reply.map_err(|_| Stage::Timeout)??;
    let windows = parse(&reply);
    if windows.is_empty() {
        tracing::debug!(fields = ?acp_read::fields(&reply), "Grok's billing reply has no reading");
        Err(Stage::Parse)
    } else {
        Ok(windows)
    }
}

/// Where both billing names were refused: signed out, or on an API key (`Authentication required to fetch billing
/// data`, 1.0.117), is no plan to read, not a failure.
fn refusal(first: &anyhow::Error, second: &anyhow::Error) -> Stage {
    tracing::debug!(first = format!("{first:#}"), second = format!("{second:#}"), "Grok refused its billing request");
    if [first, second].into_iter().any(crate::acp::needs_sign_in) { Stage::SignedOut } else { Stage::Prompt }
}

fn parse(reply: &Value) -> Vec<Window> {
    let config = &reply["config"];
    let mut windows = Vec::new();
    if let Some(used) = config["creditUsagePercent"].as_f64().filter(|used| used.is_finite()) {
        let period = &config["currentPeriod"];
        let resets = period["end"].as_str().and_then(iso_ms);
        let kind = period["type"].as_str().unwrap_or_default();
        let label = if kind.ends_with("WEEKLY") {
            "Weekly"
        } else if kind.ends_with("MONTHLY") {
            "Monthly"
        } else {
            "Subscription"
        };
        windows.push(Window::new("plan", label, used.clamp(0.0, 100.0), resets));
    }
    // In cents, as `{"val": N}`.
    if let Some(cents) = config["prepaidBalance"]["val"].as_f64().filter(|cents| cents.is_finite() && *cents > 0.0) {
        windows.push(Window::note("prepaid", "Prepaid", format!("${:.2}", cents / 100.0)));
    }
    windows
}
