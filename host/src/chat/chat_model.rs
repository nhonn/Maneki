//! What the user picks in a bot's chat, from its message box (`setChatModel`): an agent, login and model. The chat is
//! the bot, so the pick is the bot's own setting, step 0 of its chain, as its settings would make it. Two things make
//! it fit a bot on a fallback: the agent it ran on before keeps a place, first of its fallbacks (nothing the user set
//! up is dropped by a pick), and the login picked stops resting and the bot moves to it now when idle (as Switch back),
//! else on its next turn: the user asked for it.

use crate::agent::bot::Cmd;
use crate::agent::fallback;
use crate::hub::Hub;
use crate::store::{BotConfig, Fallback};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// An agent, login and model the user picks for a bot's chat.
pub struct Pick {
    pub backend: String,
    /// None: the agent's default login.
    pub login_profile: Option<String>,
    /// None: the agent's default model.
    pub model: Option<String>,
    pub options: BTreeMap<String, String>,
}

/// Puts bot `id`'s chat on `pick`: the bot's own agent, login and model. Its updated wire shape.
pub fn set(hub: &Arc<Hub>, id: &str, pick: &Pick) -> Result<Value> {
    let Some(row) = hub.store.bot(id)?.filter(|row| !row.deleted) else { bail!("unknown bot") };
    if row.config.is_group() {
        bail!("a group has no agent of its own");
    }
    let fallbacks = with_own_behind(&row.config, pick);
    let mut patch = json!({
        "id": id, "backend": pick.backend, "loginProfile": pick.login_profile, "model": pick.model,
        "modelOptions": pick.options, "fallbacks": fallbacks,
    });
    // Another agent: no command of the old one's, but the one the chain's step on that login runs, if any (a pick of
    // a fallback on a command of the user's runs on that command, not on the computer's own CLI of that agent); the
    // bot's mode carries as it is (the agent runs its stand-in).
    let command = head_command(&row.config, pick);
    let other_agent = pick.backend != row.config.backend;
    if other_agent {
        patch["command"] = command.clone().map_or(Value::Null, Value::String);
    }
    let bot = hub.update_bot(&patch)?;
    let saved = hub.store.bot(id)?.map(|row| row.config).unwrap_or(row.config);
    // The user asked for it: its rest is over, and the bot goes to it now when idle.
    let on_fallback = hub.runtime(id).agent_step.is_some();
    fallback::end_rest(hub, &fallback::login(&saved, 0));
    if on_fallback {
        hub.send_cmd(id, Cmd::SwitchBack)?;
    }
    crate::analytics::chat_model_picked(hub, &saved.backend, on_fallback, other_agent && command.is_some());
    Ok(bot)
}

/// The command `pick` runs on as `cfg`'s own agent: the bot's own on its own agent, else the one `cfg`'s step on the
/// pick's login runs (None: the agent's own CLI).
fn head_command(cfg: &BotConfig, pick: &Pick) -> Option<String> {
    if pick.backend == cfg.backend {
        return cfg.command.clone();
    }
    fallback::chain::step_command(cfg, &pick.backend, pick.login_profile.as_deref())
}

/// `cfg`'s fallbacks once `pick` is its own agent: the agent it ran on before first (unless it is the pick's login),
/// then the rest, without the pick's login: nothing the user set up is dropped.
fn with_own_behind(cfg: &BotConfig, pick: &Pick) -> Vec<Fallback> {
    let head = BotConfig {
        backend: pick.backend.clone(),
        login_profile: pick.login_profile.clone(),
        model: pick.model.clone(),
        command: head_command(cfg, pick),
        ..cfg.clone()
    };
    fallback::chain::behind(&head, cfg)
}
