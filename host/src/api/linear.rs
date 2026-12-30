//! Linear methods: the user's API key, the switch that lets threads move their issues, and what clients pick from.

use super::str_arg;
use crate::hub::Hub;
use crate::linear;
use anyhow::{Context as _, Result};
use serde_json::Value;
use std::ops::ControlFlow;
use std::sync::Arc;

pub(super) async fn call(hub: &Arc<Hub>, method: &str, b: Value) -> Result<ControlFlow<Value, Value>> {
    Ok(ControlFlow::Break(match method {
        "linearStatus" => linear::status(hub),
        // An empty `key` signs out. It never comes back.
        "setLinearKey" => linear::set_key(hub, str_arg(&b, "key")?).await?,
        "setLinearSync" => linear::set_sync(hub, b["enabled"].as_bool().context("`enabled` is required")?)?,
        // Issues to start a thread from (`startThread` with `issue`): the user's own open ones, or what `search` finds.
        "linearIssues" => linear::search(hub, b["search"].as_str().unwrap_or_default()).await?,
        // The teams, statuses and labels a routine's Linear trigger can be about.
        "linearChoices" => linear::choices(hub).await?,
        _ => return Ok(ControlFlow::Continue(b)),
    }))
}
