//! `auggie account status --json`: the plan's credits left this cycle, with no session. Signed out
//! or on a plan without it, the CLI exits non-zero with nothing on stdout.
//! Read from the 0.36.0 CLI's source; no signed-in computer has run it yet.

use serde_json::Value;
use std::time::Duration;

use super::{App, Window, iso_ms};

pub async fn collect(app: &dyn App) -> Option<Vec<Window>> {
    let args = ["account", "status", "--json"];
    super::command::json_windows(app, "auggie", &args, Duration::from_secs(20), parse).await
}

/// `None`: a status with no amount left, which the CLI doesn't print for a plan without credits.
fn parse(status: &Value) -> Option<Vec<Window>> {
    let left = amount(&status["amountRemaining"])?;
    let resets = status["billingCycleEndDate"].as_str().and_then(iso_ms);
    Some(match amount(&status["amountIncludedPerCycle"]).filter(|included| *included > 0.0) {
        Some(included) => {
            vec![Window::new("cycle", "Credits", ((included - left) / included * 100.0).clamp(0.0, 100.0), resets)]
        }
        None => vec![Window::note("balance", "Balance", format!("{left} remaining"))],
    })
}

/// The CLI passes the server's amount on as it came: a number or a string.
fn amount(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|amount: &f64| amount.is_finite())
}
