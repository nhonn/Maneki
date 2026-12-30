//! *Compact while idle*, per bot: whether Codync compacts an idle chat before its prompt cache goes cold
//! ([cold rebase](../../../docs/plans/cold-rebase.md#compact-while-idle)), always through the agent's own compact
//! command (`agent::bot::compaction`), or into a new session with a summary where it has none. On unless the user
//! turns it off, at the time and from the size recommended for its cache unless they choose their own ([`advice`]).
//! The agents' self-triggered idle compaction stays off in Codync's launch (Claude Code's in its session
//! settings, OpenCode's for its process), so no session is compacted twice; what the user set for it in the agent's
//! own config is the switch's value, and the apps show it as coming from their agent config. Which agents have one and
//! how it's read and kept off are the agent crate's (`codync_agent::idle_compaction`).

use crate::agent::bot::KnownCache;
use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use codync_agent::idle_compaction;
use codync_mem::cache_ttl::{CacheTtl, Source};
use codync_mem::compaction::{IdleCompaction, When};
use codync_mem::prompt_caches::{Evidence, PromptCache};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ops::RangeInclusive;

const MINUTE_MS: i64 = 60_000;

/// How long a chat may be left idle before it is compacted, in minutes: a request can be up to five minutes long
/// itself, and past a day a chat is no longer idle but done.
pub const MINUTES: RangeInclusive<u32> = 5..=24 * 60;
/// The times a menu lists; any other is the user's to type.
const PRESETS: [u32; 5] = [30, 60, 120, 240, 480];

/// The key a reading of `what` in the user's own agent config is kept under: per bot, agent and login, as a fallback
/// agent (or login) reads its own config, and the apps show the bot's own agent's.
pub(crate) fn reading_key(what: &str, cfg: &BotConfig) -> String {
    format!("{what}.own.{}.{}.{}", cfg.id, cfg.backend, cfg.login_profile.as_deref().unwrap_or_default())
}

fn own_key(cfg: &BotConfig) -> String {
    reading_key("idle", cfg)
}

/// What the user's own agent config sets for idle compaction of `cfg`'s agent and login, as its last start read it.
fn own(store: &Store, cfg: &BotConfig) -> Option<bool> {
    store.kv_get(&own_key(cfg)).and_then(|v| v.parse().ok())
}

/// Whether Codync compacts the bot's idle chats: the user's own agent config, else the bot's switch.
fn on(store: &Store, cfg: &BotConfig) -> bool {
    own(store, cfg).unwrap_or(cfg.idle_compaction)
}

/// The bot's *Compact while idle* as the rules take it ([`Idle`]): the time and size its user chose, where they did.
pub fn setting(store: &Store, cfg: &BotConfig) -> IdleCompaction {
    if !on(store, cfg) {
        return IdleCompaction::Off;
    }
    let after = cfg.idle_compaction_after.map(|minutes| i64::from(minutes) * MINUTE_MS);
    IdleCompaction::On { after, size: cfg.idle_compaction_size }
}

/// What the apps show of it: `idleCompaction` (on or off), `idleCompactionFrom` (`agent` where the user's own agent
/// config decides), `idleCompactionVia` (the agent's own command Codync runs, or null where it lists none and Codync
/// starts a new session with a summary), `idleCompactionAfter` and `idleCompactionSize` (the user's own time in minutes
/// and size in tokens, null for the recommended ones), and `idleCompactionAdvice` ([`advice`]). `session`: the chat's.
pub fn wire(store: &Store, cfg: &BotConfig, session: Option<&str>) -> [(&'static str, Value); 6] {
    let own = own(store, cfg);
    let via = crate::agent::bot::compact_command(store, cfg);
    // On a fallback the session is another agent's: what it learned says nothing of the bot's own.
    let session = session.filter(|_| !crate::agent::bot::on_fallback(store, &cfg.id));
    let cache = crate::agent::bot::known_cache(store, cfg, session);
    [
        ("idleCompaction", own.unwrap_or(cfg.idle_compaction).into()),
        ("idleCompactionFrom", own.map_or(Value::Null, |_| "agent".into())),
        ("idleCompactionVia", via.into()),
        ("idleCompactionAfter", cfg.idle_compaction_after.into()),
        ("idleCompactionSize", cfg.idle_compaction_size.into()),
        ("idleCompactionAdvice", json!(advice(cache))),
    ]
}

/// [`wire`]'s fields where the bot shows no switch: all null.
pub fn hidden() -> [(&'static str, Value); 6] {
    [
        "idleCompaction",
        "idleCompactionFrom",
        "idleCompactionVia",
        "idleCompactionAfter",
        "idleCompactionSize",
        "idleCompactionAdvice",
    ]
    .map(|key| (key, Value::Null))
}

/// What the apps say beside the time and the size (`idleCompactionAdvice`), in English: they translate it. What a choice
/// costs is told by bounds, so one not saved yet has its note too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advice {
    pub time: TimeAdvice,
    pub size: SizeAdvice,
    pub minutes: Minutes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeAdvice {
    /// The recommended time as it reads ("55 minutes", "When you come back"), and why.
    pub text: String,
    pub reason: String,
    /// What later ones cost, soonest first: the last one a time reaches holds.
    pub past: Vec<Past>,
}

/// What waiting `minutes` or longer costs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Past {
    pub minutes: u64,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeAdvice {
    /// The recommended size, and why.
    pub tokens: u64,
    pub reason: String,
    /// What a smaller one costs.
    pub under: String,
}

/// The times the user may pick: the bounds of one they type, and the few a menu lists. A size of their own takes the
/// sizes *Summarize long chats* does (`compactionTokens`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Minutes {
    pub min: u32,
    pub max: u32,
    pub presets: Vec<u32>,
}

/// [`wire`]'s advice for a bot on `cache`.
fn advice(cache: KnownCache) -> Advice {
    let (text, reason) = time_advice(cache);
    let tokens = cache.pays_from();
    Advice {
        time: TimeAdvice { text, reason, past: past(cache.ttl) },
        size: SizeAdvice {
            tokens,
            reason: "From this size on, a summary costs less than reading the chat again.".into(),
            under: format!("Below {}K, a summary costs more than it saves.", tokens / 1000),
        },
        minutes: Minutes { min: *MINUTES.start(), max: *MINUTES.end(), presets: PRESETS.to_vec() },
    }
}

/// The recommended time for a chat on `cache`, and why: how long its cache lasts, and who says so.
fn time_advice(cache: KnownCache) -> (String, String) {
    match When::recommended(cache.ttl) {
        When::Idle(after) => (words(after, Bound::Least), lasts(cache, cache.ttl.warm_for, Bound::Least)),
        When::Return(after) => ("When you come back".into(), lasts(cache, after, Bound::Most)),
        When::Unknown => {
            let reason = "Unknown cache time: an idle chat isn't compacted unless you pick a time.";
            ("Not known yet".into(), reason.into())
        }
    }
}

/// How long `cache` lasts, `bound` of it being `ms`, in the words of what says so ([`Source`]): the agent, its account
/// or its settings, the chat's own turns, or the provider's pages and the day they were read.
fn lasts(cache: KnownCache, ms: i64, bound: Bound) -> String {
    let KnownCache { ttl, provider, agent } = cache;
    let time = words(ms, bound);
    let found = provider.filter(|p| match bound {
        // A turn that taught one bound leaves the other as it was found.
        Bound::Least => p.ttl().warm_for == ms,
        Bound::Most => p.ttl().cold_after == Some(ms),
    });
    match (ttl.source, found) {
        (Source::Usage, _) => format!("{agent} reports that this chat's cache lasts {time}."),
        (Source::Limits, _) => format!("On usage credits, {agent}'s cache lasts {time}."),
        (Source::Setting, _) => format!("The cache lasts {time}, as set for {agent}."),
        (_, Some(found)) => stated(found, &time, bound),
        (_, None) if bound == Bound::Least => format!("The cache has lasted at least {time} in this chat."),
        (_, None) => format!("The cache was gone after {time} in this chat."),
    }
}

/// [`lasts`] as it was found for the JSON's `cache`: written in its provider's docs, or measured where they don't say.
fn stated(cache: &PromptCache, time: &str, bound: Bound) -> String {
    let PromptCache { provider, checked, .. } = cache;
    let ttl = cache.ttl();
    let exact = ttl.cold_after == Some(ttl.warm_for);
    match (cache.evidence, bound) {
        (Evidence::Measured, Bound::Least) => {
            format!("Codync measured at least {time} for {provider}'s cache ({checked}).")
        }
        (Evidence::Measured, Bound::Most) => {
            format!("Codync measured at most {time} for {provider}'s cache ({checked}).")
        }
        _ if exact => format!("{provider}'s docs ({checked}) say the cache lasts {time}."),
        (_, Bound::Least) => format!("{provider}'s docs ({checked}) say the cache lasts at least {time}."),
        (_, Bound::Most) => format!("{provider}'s docs ({checked}) say the cache lasts {time} at most."),
    }
}

/// What a time costs once it is past a cache that lasts `ttl`: from the first minute the cache may be gone, and from
/// the first it surely is.
fn past(ttl: CacheTtl) -> Vec<Past> {
    let from = |ms: i64, note: &str| Past {
        minutes: u64::try_from(whole(ms, MINUTE_MS, Bound::Most)).unwrap_or_default(),
        note: note.into(),
    };
    let unsure = (ttl.cold_after != Some(ttl.warm_for))
        .then(|| from(ttl.warm_for, "The cache may be gone, so the summary may cost more."));
    let gone = ttl.cold_after.map(|ms| from(ms, "The cache is gone by then, so the summary costs more."));
    unsure.into_iter().chain(gone).collect()
}

/// Which way a time in words is rounded, so it never says more than is known.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Bound {
    Least,
    Most,
}

/// How many whole `unit`s `time` is.
fn whole(time: i64, unit: i64, bound: Bound) -> i64 {
    if bound == Bound::Most { (time + unit - 1) / unit } else { time / unit }
}

/// `ms` in words the apps have translated: whole hours from two hours on, else minutes.
fn words(ms: i64, bound: Bound) -> String {
    let minutes = whole(ms, MINUTE_MS, bound);
    match minutes {
        1 => "1 minute".into(),
        60 => "1 hour".into(),
        120.. => format!("{} hours", whole(minutes, 60, bound)),
        _ => format!("{minutes} minutes"),
    }
}

/// Before a launch: reads what the user's own agent config sets, for [`own`], then keeps the agent's self-triggered
/// idle compaction off for the process (`env`). An agent with no idle compaction of its own clears what an earlier
/// agent of the bot's had set.
pub async fn apply(hub: &Hub, cfg: &BotConfig, env: &mut Vec<(String, String)>) {
    let own = if idle_compaction::has_own(&cfg.backend) {
        let claude = crate::agent::project_settings::claude_home(&hub.store, cfg);
        let (backend, cwd, read_env) = (cfg.backend.clone(), cfg.cwd.clone(), env.clone());
        let read = tokio::task::spawn_blocking(move || {
            idle_compaction::users_own(&backend, &read_env, std::path::Path::new(&cwd), claude.as_ref())
        })
        .await;
        read.ok().flatten()
    } else {
        None
    };
    let saved = match own {
        Some(on) => hub.store.kv_set(&own_key(cfg), &on.to_string()),
        None => hub.store.kv_delete(&own_key(cfg)),
    };
    if let Err(error) = saved {
        tracing::warn!(bot = %cfg.id, error = format!("{error:#}"), "couldn't record the agent's own idle compaction");
    }
    idle_compaction::keep_off(&cfg.backend, env);
}
