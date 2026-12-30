//! A new bot's defaults, for a client's `createBot` and a bot's `create_bot` (`chat::manage`) alike.

use crate::hub::Hub;
use crate::market;
use crate::org::share;
use crate::store::BotConfig;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::sync::Arc;

/// The bot or group `b` asks for, with the defaults for what the caller left out.
pub async fn with_defaults(hub: &Arc<Hub>, mut b: Value) -> Result<BotConfig> {
    b["id"] = "".into();
    // A lead is made by the host or picked by the user (`chat::lead`), never on creation; the box of threads
    // without a bot only by the host (`chat::work::plain`).
    b["lead"] = false.into();
    b["plain"] = false.into();
    // Whether its chat uses its project's agent config is the user's answer, given after (`agent::project_settings`).
    if let Some(bot) = b.as_object_mut() {
        bot.remove("projectSettings");
        // Its Sandbox setting too (`setBotSandbox`); a sandboxed bot's `create_bot` gives its own (`chat::manage`).
        bot.remove("sandbox");
        // What its department and organization share is the host's to work out (`org::share`).
        bot.remove("shared");
    }
    // An older app names when threads get worktrees with a bool.
    if let Some(on) = b["threadWorktrees"].as_bool().filter(|_| b["worktreeMode"].is_null()) {
        b["worktreeMode"] = json!(crate::store::WorktreeMode::default().with_switch(on));
    }
    // A new bot has what is installed unless the client picked, or the user shares it by department (`org::share`).
    if b["connectors"].is_null() && b["kind"] != "group" {
        b["connectors"] = default_connectors(hub).await?;
    }
    // Skills too, but a skill a bot wrote stays with that bot.
    if b["skills"].is_null() && b["kind"] != "group" {
        let skills = market::Installed::Skills.ids(&hub.store)?;
        b["skills"] = json!(share::for_new_bot(&hub.store, share::Kind::Skill, skills)?);
    }
    // A bot works in its agent's Auto mode and asks about the rest, unless the client picked a mode.
    if b["mode"].is_null() && b["kind"] != "group" {
        b["mode"] = codync_agent::modes::AUTO.into();
    }
    // And the agent, when the client names none.
    if b["backend"].as_str().is_none_or(str::is_empty) && b["kind"] != "group" {
        let agents = codync_agent::backends::list_async().await?;
        b["backend"] = default_backend(&agents).into();
    }
    serde_json::from_value(b).context("invalid bot")
}

/// Every connector a new bot gets. With none saved the credential store stays shut, which is what keeps the
/// lead bot of a new computer from opening it at start-up.
async fn default_connectors(hub: &Arc<Hub>) -> Result<Value> {
    if !market::connectors_saved(&hub.store)? {
        return Ok(json!([]));
    }
    // Without a credential store (headless Linux) no connector can run, so the bot starts with none.
    Ok(match market::vault::unlock(hub.clone()).await {
        Ok(()) => {
            let connectors = market::connector_ids(&hub.store)?;
            json!(share::for_new_bot(&hub.store, share::Kind::Connector, connectors)?)
        }
        Err(e) => {
            tracing::warn!(error = format!("{e:#}"), "credential store unavailable; new bot starts without connectors");
            json!([])
        }
    })
}

/// A new bot's agent (`agents` as `backends::list` gives them): Claude when it runs here, else the
/// first one Codync knows that does. A registry agent nobody chose is never the default.
fn default_backend(agents: &[Value]) -> &str {
    let runnable = || agents.iter().filter(|a| a["available"] == true);
    if runnable().any(|a| a["id"] == "claude") {
        return "claude";
    }
    runnable().find(|a| a["curated"] == true).and_then(|a| a["id"].as_str()).unwrap_or("claude")
}
