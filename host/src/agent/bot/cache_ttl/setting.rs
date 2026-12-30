//! What an agent was started with, where that sets its cache's TTL whatever the model: Claude Code's variables. Others
//! tie theirs to the model (pi's `PI_CACHE_RETENTION`, Qwen Code's `cacheRetention`, OpenCode's `cache.ttl`), so their
//! turns show it instead ([`super::observed`]).

use codync_mem::cache_ttl::{CacheTtl, Source};

const FORCE_FIVE_MINUTES: &str = "FORCE_PROMPT_CACHING_5M";
const TTL: &str = "CLAUDE_CODE_PROMPT_CACHE_TTL";
const ENABLE_AN_HOUR: &str = "ENABLE_PROMPT_CACHING_1H";

/// The variables of `agent`'s process that set it; none where none does.
pub(super) fn variables(agent: &str) -> &'static [&'static str] {
    if agent == "claude" { &[FORCE_FIVE_MINUTES, TTL, ENABLE_AN_HOUR] } else { &[] }
}

/// The TTL `agent` is set to; `value` reads one of its [`variables`].
pub(super) fn ttl(agent: &str, value: impl Fn(&str) -> Option<String>) -> Option<CacheTtl> {
    if agent == "claude" { claude(value) } else { None }
}

/// Claude Code's, in the order it applies them
/// (code.claude.com/docs/en/prompt-caching#choose-the-ttl-yourself). The `promptCacheTtl` of a settings file is read
/// from its usage instead, a turn later.
fn claude(value: impl Fn(&str) -> Option<String>) -> Option<CacheTtl> {
    let set = |name: &str| value(name).is_some_and(|v| !v.is_empty() && v != "0");
    let exact = |ms: i64| Some(CacheTtl::exact(ms, Source::Setting));
    if set(FORCE_FIVE_MINUTES) {
        return exact(CacheTtl::FIVE_MINUTES);
    }
    match value(TTL).as_deref() {
        Some("5m") => exact(CacheTtl::FIVE_MINUTES),
        Some("1h") => exact(CacheTtl::ONE_HOUR),
        _ if set(ENABLE_AN_HOUR) => exact(CacheTtl::ONE_HOUR),
        _ => None,
    }
}
