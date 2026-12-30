//! What each provider says of its prompt cache: how long it keeps one, and what reading it, writing it and writing a
//! summary cost. `prompt_caches.json` holds only what was found, where and when, checked again now and then
//! ([how](../../../../docs/reference/prompt-caches.md)); what follows from it (the recommended time,
//! [`crate::compaction::When`], and size, [`Price::pays_from`]) is worked out here, so new facts move it by themselves.
//! A conversation's own turns know better, and go first ([`crate::cache_ttl::Source`]).

use crate::cache_ttl::{CacheTtl, Source};
use crate::compaction::LARGE;
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::sync::LazyLock;

const SCANNED: &str = include_str!("prompt_caches.json");

/// What a summary takes to write, and what a compaction leaves for the next message to write to a new cache (the
/// agent's own opening and the summary), in tokens: a long summary, and the middle of what Codex (some 30k) and Claude
/// Code (some 70k) were seen to go on with.
const SUMMARY: f64 = 8_000.0;
const LEFT: f64 = 50_000.0;

/// How an agent reaches its model, where what it knows of the sign-in tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    /// The provider's own plan (Claude Pro and Max, ChatGPT).
    Subscription,
    /// The provider's API, with a key.
    Api,
    Bedrock,
    Vertex,
    Foundry,
}

/// One provider's cache, as one way to reach it has it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptCache {
    pub id: String,
    /// Who serves the model and keeps the cache ("Anthropic", "Amazon Bedrock"): its pages say how long.
    pub provider: String,
    /// Kept at least this long after its last use, and at most this long; null where nothing says it.
    at_least_minutes: Option<u32>,
    at_most_minutes: Option<u32>,
    price: Option<Price>,
    pub evidence: Evidence,
    /// The day it was last checked (`2026-12-22`).
    pub checked: String,
}

/// What stands behind a cache's bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Evidence {
    /// The provider's own pages say so.
    Documented,
    /// Read off real sessions, where the provider doesn't say.
    Measured,
    /// Its pages were read, and say neither bound.
    Unstated,
}

/// What a token costs, as a multiple of an uncached input token's price.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Price {
    /// Read from the cache.
    pub read: f64,
    /// Written to it.
    pub write: f64,
    pub output: f64,
}

/// Which cache the requests of some agents get: by their sign-in and model where those decide, the first that fits.
#[derive(Debug, Deserialize)]
struct Route {
    agents: Vec<String>,
    /// None: however it signs in.
    access: Option<Access>,
    /// Patterns of the agents' own model ids, `*` for any text; none: whatever the model, known or not.
    #[serde(default)]
    models: Vec<String>,
    /// The [`PromptCache::id`].
    cache: String,
}

/// An agent some route names.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    id: String,
    /// What has it sign in other than on its provider's own plan, in the order it goes by; left out where its sign-in
    /// changes nothing of its cache.
    #[serde(default)]
    sign_ins: Vec<SignIn>,
    /// Which field of what it sends says how long a cache lasts, for whoever reads that ([`reporting`]).
    reports: Option<IgnoredAny>,
}

/// A variable that, set as an agent starts, has it reach its model through `access`.
#[derive(Debug, Deserialize)]
struct SignIn {
    variable: String,
    access: Access,
}

#[derive(Debug, Deserialize)]
struct Scan {
    caches: Vec<PromptCache>,
    routes: Vec<Route>,
    agents: Vec<Agent>,
}

static SCAN: LazyLock<Scan> =
    LazyLock::new(|| serde_json::from_str(SCANNED).expect("prompt_caches.json is checked by this module's tests"));

/// What was found of the cache that agent `agent` gets for `model` (its id as the agent lists it; none: not known),
/// reached through `access` (none: not known). None where nothing says which provider's it is.
pub fn find(agent: &str, access: Option<Access>, model: Option<&str>) -> Option<&'static PromptCache> {
    let model = model.map(str::to_lowercase);
    let route = SCAN.routes.iter().find(|r| {
        r.agents.iter().any(|a| a == agent)
            && r.access.is_none_or(|a| access == Some(a))
            && (r.models.is_empty() || model.as_deref().is_some_and(|m| r.models.iter().any(|p| fits(p, m))))
    })?;
    SCAN.caches.iter().find(|c| c.id == route.cache)
}

/// Every cache the file has, whichever agent gets it.
pub fn all() -> impl Iterator<Item = &'static PromptCache> {
    SCAN.caches.iter()
}

/// The agents the file has a route for, for some model at least.
pub fn agents() -> impl Iterator<Item = &'static str> {
    SCAN.agents.iter().map(|a| a.id.as_str())
}

/// The agents that say themselves how long a cache lasts, which goes before anything found of it: whoever runs one reads
/// the field the file names.
pub fn reporting() -> impl Iterator<Item = &'static str> {
    SCAN.agents.iter().filter(|a| a.reports.is_some()).map(|a| a.id.as_str())
}

fn sign_ins(agent: &str) -> &'static [SignIn] {
    SCAN.agents.iter().find(|a| a.id == agent).map_or(&[], |a| &a.sign_ins)
}

/// The variables that say how `agent` signs in ([`access`]); none where that changes nothing of its cache.
pub fn sign_in_variables(agent: &str) -> impl Iterator<Item = &'static str> {
    sign_ins(agent).iter().map(|s| s.variable.as_str())
}

/// How `agent` signs in, by which of its [`sign_in_variables`] `sets` says it starts with: the first it goes by, and
/// with none of them its provider's own plan. None where that changes nothing of its cache.
pub fn access(agent: &str, sets: impl Fn(&str) -> bool) -> Option<Access> {
    let known = sign_ins(agent);
    let by = known.iter().find(|s| sets(&s.variable)).map_or(Access::Subscription, |s| s.access);
    (!known.is_empty()).then_some(by)
}

/// Whether `id` fits `pattern`, where `*` stands for any text.
fn fits(pattern: &str, id: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == id,
        Some((start, rest)) => id
            .strip_prefix(start)
            .is_some_and(|after| after.char_indices().any(|(i, _)| fits(rest, &after[i..])) || fits(rest, "")),
    }
}

impl PromptCache {
    /// How long it lasts; [`CacheTtl::unknown`] where the provider says neither bound.
    pub fn ttl(&self) -> CacheTtl {
        let ms = |minutes: u32| i64::from(minutes) * 60_000;
        if self.at_least_minutes.is_none() && self.at_most_minutes.is_none() {
            return CacheTtl::unknown();
        }
        let warm_for = self.at_least_minutes.map_or(CacheTtl::unknown().warm_for, ms);
        CacheTtl::between(warm_for, self.at_most_minutes.map(ms), Source::Default)
    }

    /// The recommended size: from how much context on an idle conversation is worth compacting.
    pub fn pays_from(&self) -> u64 {
        self.price.and_then(Price::pays_from).unwrap_or(LARGE)
    }
}

impl Price {
    /// The least context, in steps of 10k from [`LARGE`] up to a million tokens, that costs less to compact while it is
    /// cached than to write to a new cache once it isn't. Compacting reads it from the cache, writes the summary and has
    /// the next message write what is left; not compacting has that message write all of it again. None where that is
    /// never so.
    pub fn pays_from(self) -> Option<u64> {
        let pays = |used: &u32| {
            let used = f64::from(*used);
            used * self.read + SUMMARY * self.output + LEFT * self.write <= used * self.write
        };
        (1..=100_u32).map(|n| n * 10_000).filter(|used| u64::from(*used) >= LARGE).find(pays).map(u64::from)
    }
}
