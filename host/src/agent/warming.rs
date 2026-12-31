//! The agent's own keep-warm pings, per bot: *Keep the cache warm*, off unless the user turns it on
//! ([cold rebase](../../../docs/plans/cold-rebase.md#keep-the-cache-warm)). Off by default because pings spend usage
//! to keep a cache a bot may never read again, and Codync compacts an idle chat before its cache goes cold instead.
//! Which agents ping, how each is set for one process and what the user set in the agent's own config are the agent
//! crate's (`maneki_agent::warming`); what the user set there wins, and the apps show it as coming from their agent
//! config.

use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use maneki_agent::warming::{self, Control};
use serde_json::{Value, json};

/// Whether the bot's agent sends pings of its own, and so the apps show the setting.
pub fn offered(cfg: &BotConfig) -> bool {
    !cfg.is_group() && warming::control(&cfg.backend).is_some()
}

fn own_key(cfg: &BotConfig) -> String {
    crate::agent::idle_compaction::reading_key("warming", cfg)
}

/// Where the pings stand for the bot: whether they're on, and whether that is the agent's own (`true`: the user's
/// agent config, or an agent that keeps its own); none where they are unknown (Droid's undocumented default).
fn state(store: &Store, cfg: &BotConfig) -> Option<(bool, bool)> {
    let own = store.kv_get(&own_key(cfg)).and_then(|v| v.parse::<bool>().ok());
    match (warming::control(&cfg.backend)?, own) {
        (_, Some(on)) => Some((on, true)),
        (Control::Agent, None) => warming::default_on(&cfg.backend).map(|on| (on, true)),
        (Control::Switch, None) => Some((cfg.cache_warming, false)),
    }
}

/// Whether the bot's agent keeps its cache warm by itself, or may: also where nothing says it doesn't (Droid).
pub fn pings(store: &Store, cfg: &BotConfig) -> bool {
    warming::control(&cfg.backend).is_some() && state(store, cfg).is_none_or(|(on, _)| on)
}

/// The bot's `cacheWarming` and `cacheWarmingFrom` (`agent` where the agent's own config decides, else null): both
/// null where the agent sends no pings.
pub fn wire(store: &Store, cfg: &BotConfig) -> (Value, Value) {
    if !offered(cfg) {
        return (Value::Null, Value::Null);
    }
    match state(store, cfg) {
        Some((on, true)) => (on.into(), "agent".into()),
        Some((on, false)) => (on.into(), Value::Null),
        None => (Value::Null, "agent".into()),
    }
}

/// Sets the pings for one launch through the agent's environment `env`, by the bot's switch unless the user's own
/// agent config sets them, and records what it read for [`wire`]. A failure leaves the agent's own default.
pub async fn apply(hub: &Hub, cfg: &BotConfig, env: &mut Vec<(String, String)>) {
    let Some(control) = warming::control(&cfg.backend) else {
        // An agent without pings (the bot moved to it from one with) leaves nothing read.
        if let Err(error) = hub.store.kv_delete(&own_key(cfg)) {
            tracing::warn!(bot = %cfg.id, error = format!("{error:#}"), "couldn't forget the agent's own pings");
        }
        return;
    };
    let (backend, cwd, on, mut owned) = (cfg.backend.clone(), cfg.cwd.clone(), cfg.cache_warming, env.clone());
    let dir = crate::service::data_dir().join("agents");
    let joined = tokio::task::spawn_blocking(move || {
        let own = warming::users_own(&backend, &owned, std::path::Path::new(&cwd));
        let result = match (control, own) {
            (Control::Switch, None) => warming::apply(&backend, on, crate::agent::APP, &mut owned, &dir),
            _ => Ok(()),
        };
        (owned, own, result)
    })
    .await;
    let (owned, own, result) = match joined {
        Ok(read) => read,
        Err(error) => {
            tracing::warn!(bot = %cfg.id, error = format!("{error:#}"), "couldn't read the agent's own pings");
            return;
        }
    };
    *env = owned;
    let saved = match own {
        Some(on) => hub.store.kv_set(&own_key(cfg), &on.to_string()),
        None => hub.store.kv_delete(&own_key(cfg)),
    };
    if let Err(error) = saved.and(result) {
        tracing::warn!(bot = %cfg.id, error = format!("{error:#}"), "couldn't set the agent's own pings");
        return;
    }
    let state = state(&hub.store, cfg);
    let p = json!({
        "agent": cfg.backend,
        "state": state.map_or("unknown", |(on, _)| if on { "on" } else { "off" }),
        "from": if state.is_none_or(|(_, agent)| agent) { "agent" } else { "bot" },
    });
    crate::analytics::cache_warming_applied(hub, &p);
}
