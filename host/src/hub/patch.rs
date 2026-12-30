//! An edit to a bot's settings: the fields a client sends, laid over what is saved.

use crate::store::BotConfig;
use anyhow::{Result, bail};
use serde_json::Value;

/// `stored` with `patch` laid over it: a field the patch leaves out keeps its saved value, a `null`
/// clears it. The id, creation, lead, project settings, sandbox and shared fields never change here.
pub(crate) fn patched(stored: &BotConfig, patch: &Value) -> Result<BotConfig> {
    let mut merged = serde_json::to_value(stored)?;
    for (k, v) in patch.as_object().into_iter().flatten() {
        if k == "limits"
            && let Some(sent) = v.as_object()
        {
            // The limits an app sends join the saved ones: one it leaves out keeps what the user set.
            for (limit, value) in sent {
                merged[k][limit] = value.clone();
            }
        } else if agents_own(patch, k) {
            // A switch the bot doesn't show (`null`) or the user's agent config sets keeps the bot's own.
        } else if !matches!(
            k.as_str(),
            "id" | "createdAt" | "createdBy" | "lead" | "projectSettings" | "sandbox" | "shared"
        ) {
            merged[k] = v.clone();
        }
    }
    let mut cfg: BotConfig = serde_json::from_value(merged)?;
    // A list that names each step's agent alone (a bot's own tools) sends no login profile, which isn't the user
    // clearing it: the step keeps its saved one (the apps send `loginProfile`, `null` for none).
    if let Some(sent) = patch.get("fallbacks").and_then(Value::as_array) {
        let agents: Vec<&str> = sent.iter().map(|step| step["backend"].as_str().unwrap_or_default()).collect();
        let saved = crate::agent::fallback::saved_steps(&stored.fallbacks, &agents);
        for ((step, sent), saved) in cfg.fallbacks.iter_mut().zip(sent).zip(saved) {
            if sent.get("loginProfile").is_none() {
                step.login_profile = saved.and_then(|f| f.login_profile.clone());
            }
        }
    }
    if cfg.name.trim().is_empty() {
        cfg.name.clone_from(&stored.name);
    }
    // A name the user picked ends automatic naming; the namer passes `autoName` itself.
    if cfg.name != stored.name && patch.get("autoName").is_none() {
        cfg.auto_name = false;
    }
    // Options belong to one model; an app that doesn't know them can't clear them itself.
    if (cfg.model != stored.model || cfg.backend != stored.backend) && patch.get("modelOptions").is_none() {
        cfg.model_options.clear();
    }
    // An older app sends the bool it knows: on keeps Always, off is Off.
    if patch.get("worktreeMode").is_none()
        && let Some(on) = patch.get("threadWorktrees").and_then(Value::as_bool)
    {
        cfg.worktree_mode = stored.worktree_mode.with_switch(on);
    }
    if cfg.kind != stored.kind {
        bail!("a bot can't become a group, or a group a bot");
    }
    Ok(cfg)
}

/// Whether field `k` of `patch` is a switch the bot's wire shows only as a view: `null` where the bot has none to
/// show, or the user's own agent config's value (its `…From` is `agent`), which a client sending the bot back as it
/// got it mustn't write into the bot's switch. *Compact while idle*'s time and size are its `null`s where the switch
/// isn't shown; with it, or alone, `null` is the user's choice of the recommended one.
fn agents_own(patch: &Value, k: &str) -> bool {
    let from = match k {
        "idleCompaction" => "idleCompactionFrom",
        "cacheWarming" => "cacheWarmingFrom",
        "idleCompactionAfter" | "idleCompactionSize" => {
            return patch.get("idleCompaction").is_some_and(Value::is_null);
        }
        _ => return false,
    };
    patch[k].is_null() || patch[from] == "agent"
}
