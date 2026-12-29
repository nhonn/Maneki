//! A model picked in a thread (`setThreadModel`) and its bot's Thread settings, as a pick in a bot's chat makes the
//! bot's own (`chat::chat_model`): with them on, the pick becomes the threads' agent, first of their chain, with the
//! settings picked (a step the chain has keeps its command), and the agent that led them first behind it, the rest
//! after, without the pick's login (`chain::behind_step`); new threads start on it. While
//! Thread settings are off a pick stays the thread's own: no default or chain changes, and the bot's chat's never does.
//! Either way a pick that runs out of usage falls back along the chain as any thread does.

use crate::agent::fallback::{chain, step_login};
use crate::hub::Hub;
use crate::store::{BotConfig, Fallback};
use anyhow::Result;
use serde_json::json;
use std::sync::Arc;

/// With Thread settings on, puts `head` (a thread's new head) first of `bot`'s threads' chain, with its model settings.
/// Whether it changed the chain.
pub fn lead(hub: &Arc<Hub>, bot: &str, head: &BotConfig) -> Result<bool> {
    let Some(owner) = hub.store.bot(bot)?.filter(|row| !row.deleted).map(|row| row.config) else { return Ok(false) };
    let Some((agent, fallbacks)) = led(&owner, head) else { return Ok(false) };
    hub.update_bot(&json!({"id": bot, "threadAgent": agent, "threadFallbacks": fallbacks}))?;
    Ok(true)
}

/// The threads' agent and fallbacks of `owner` once `head`'s step leads them; none with Thread settings off, or when it
/// leads them already with the same settings.
fn led(owner: &BotConfig, head: &BotConfig) -> Option<(Fallback, Vec<Fallback>)> {
    let first = owner.thread_agent.clone()?;
    let steps: Vec<Fallback> = std::iter::once(first).chain(owner.thread_fallbacks.iter().cloned()).collect();
    let picked = chain::own_step(head);
    // A step the chain has keeps its own command; a new one runs as the pick does.
    let same = |f: &&Fallback| step_login(f) == step_login(&picked) && f.model == picked.model;
    let agent = match steps.iter().find(same) {
        Some(step) => Fallback { model_options: picked.model_options, ..step.clone() },
        None => picked,
    };
    if agent == steps[0] {
        return None;
    }
    let behind = chain::behind_step(steps, &agent);
    Some((agent, behind))
}
