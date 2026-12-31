//! What says a cache's TTL outright, read as it is: what the provider's API answers a turn or a model call with, as the
//! agent passes it on, and the state of the account it runs on. Which providers and agents report one, and in which
//! field, is in `prompt_caches.json` (`reports`).

use maneki_agent::events::ModelCall;
use maneki_mem::cache_ttl::{CacheTtl, Source};
use serde_json::Value;

/// By the tokens a turn wrote for each TTL (`usage._meta.cacheWrites`, which Codync's adapter fills from Claude Code's
/// `cache_creation.ephemeral_5m_input_tokens` and `ephemeral_1h_input_tokens`).
pub(super) fn by_usage(usage: &Value) -> Option<CacheTtl> {
    let writes = &usage["_meta"]["cacheWrites"];
    CacheTtl::written(writes["5m"].as_u64().unwrap_or(0), writes["1h"].as_u64().unwrap_or(0))
}

/// By one model call, from an agent that tells each (GitHub Copilot's `assistant.usage`).
pub(super) fn by_call(call: ModelCall) -> Option<CacheTtl> {
    let ms = i64::try_from(call.cached_for?.as_millis()).ok()?;
    Some(CacheTtl::exact(ms, Source::Usage))
}

/// By the account's state: on usage credits (Claude Code's `isUsingOverage`) the main conversation gets five minutes,
/// known before the first turn there reports it.
pub(super) fn by_account(limits: &Value) -> Option<CacheTtl> {
    (limits["isUsingOverage"] == true).then(|| CacheTtl::exact(CacheTtl::FIVE_MINUTES, Source::Limits))
}
