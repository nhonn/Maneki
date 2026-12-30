//! `hermes usage --json`: the account limits Hermes Agent reads for its configured provider, in a
//! document it keeps stable for scripts, with no session. A provider it has no reading for exits
//! non-zero with nothing on stdout.

use serde_json::Value;
use std::time::Duration;

use super::{App, Window, iso_ms, slug};

pub async fn collect(app: &dyn App) -> Option<Vec<Window>> {
    super::command::json_windows(app, "hermes", &["usage", "--json"], Duration::from_secs(30), parse).await
}

/// `None`: neither limits nor a reason why there are none, so the document changed.
fn parse(document: &Value) -> Option<Vec<Window>> {
    match document["windows"].as_array() {
        Some(windows) => Some(windows.iter().filter_map(window).collect()),
        None => document["unavailable_reason"].is_string().then(Vec::new),
    }
}

fn window(value: &Value) -> Option<Window> {
    let label = value["label"].as_str().filter(|label| !label.is_empty())?;
    let id = slug(label);
    let resets = value["resets_at"].as_str().and_then(iso_ms);
    match value["used_percent"].as_f64().filter(|used| used.is_finite()) {
        Some(used) => Some(Window::new(id, label, used.clamp(0.0, 100.0), resets)),
        // Credits with no cap are a note. A window with neither is one the provider didn't report.
        None => Some(Window::note(id, label, value["detail"].as_str().filter(|detail| !detail.is_empty())?)),
    }
}
