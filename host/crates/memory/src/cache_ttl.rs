//! How long a provider keeps one session's prompt cached, as two bounds rather than one guess: until `warm_for` past
//! the session's last model call the cache is certainly there, and after `cold_after` it is certainly gone. An exact
//! signal (a turn's own usage saying what TTL it wrote) makes them equal; a provider's documented default is a lower
//! bound only; learning from turns tightens both ([cold rebase, live TTL](../../../../docs/plans/cold-rebase.md#live-ttl)).
//! Whatever must never throw a warm cache away (a cold rebase, a rollover for a cold cache) reads the upper bound;
//! whatever must act before the cache goes (idle compaction, how long an agent waits for it) reads the lower one.

use serde::{Deserialize, Serialize};

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;

/// Where a session's TTL comes from, the most exact first: a source is asked only where none before it says one
/// ([`CacheTtl::or_better`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The turn's own usage says what it wrote (Claude Code's `cache_creation` by TTL).
    Usage,
    /// The account's state says (Claude Code's `isUsingOverage`: credits get five minutes).
    Limits,
    /// What the agent was started with (its environment or config).
    Setting,
    /// Learned from turns after a pause.
    Observed,
    /// What was found of the provider's cache for the agent's sign-in and model ([`crate::prompt_caches`]).
    Default,
    /// Nothing known: a lower bound of five minutes, no upper bound.
    Unknown,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Limits => "limits",
            Self::Setting => "setting",
            Self::Default => "default",
            Self::Observed => "observed",
            Self::Unknown => "unknown",
        }
    }
}

/// What a turn after a pause showed of the cache its session had before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Most of the context was still there to read.
    Kept,
    /// Nothing of it was, and nothing but the pause explains that.
    Gone,
}

/// One session's cache TTL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheTtl {
    /// The cache is certainly still there this long after the last call (ms).
    pub warm_for: i64,
    /// And certainly gone this long after it (ms); none where no source bounds it.
    pub cold_after: Option<i64>,
    pub source: Source,
}

impl CacheTtl {
    pub const FIVE_MINUTES: i64 = 5 * MINUTE_MS;
    pub const ONE_HOUR: i64 = HOUR_MS;
    pub const ONE_DAY: i64 = 24 * HOUR_MS;

    /// A TTL `ms` long, as `source` says it exactly.
    pub fn exact(ms: i64, source: Source) -> Self {
        Self { warm_for: ms, cold_after: Some(ms), source }
    }

    /// At least `warm_for`, at most `cold_after`: a provider's documented minimum and longest.
    pub fn between(warm_for: i64, cold_after: Option<i64>, source: Source) -> Self {
        Self { warm_for, cold_after: cold_after.map(|c| c.max(warm_for)), source }
    }

    /// Nothing known: five minutes is the least any provider keeps a cache, and nothing says when it goes.
    pub fn unknown() -> Self {
        Self::between(Self::FIVE_MINUTES, None, Source::Unknown)
    }

    /// Whether its lower bound is one an agent may wait on: exact, or learned from turns, not a guess.
    pub fn known(self) -> bool {
        self.source != Source::Unknown && (self.cold_after == Some(self.warm_for) || self.source == Source::Observed)
    }

    /// Certainly still warm `away_ms` after the last call.
    pub fn warm(self, away_ms: i64) -> bool {
        away_ms < self.warm_for
    }

    /// Certainly gone `away_ms` after the last call; never where nothing bounds it.
    pub fn cold(self, away_ms: i64) -> bool {
        self.cold_after.is_some_and(|cold| away_ms >= cold)
    }

    /// What a turn that came `gap_ms` after the last call tells (`seen`) of a cache so far taken to last this: one
    /// still there lasts at least that long, one gone at most. None where a better source already said it, or the cache
    /// went sooner than it surely lasts: something else ended it then.
    pub fn observed(self, gap_ms: i64, seen: Seen) -> Option<Self> {
        if gap_ms <= 0 || self.source < Source::Observed {
            return None;
        }
        match seen {
            Seen::Kept => {
                let warm_for = self.warm_for.max(gap_ms);
                let cold_after = self.cold_after.map(|c| c.max(warm_for));
                Some(Self { warm_for, cold_after, source: Source::Observed })
            }
            Seen::Gone => (gap_ms > self.warm_for).then(|| {
                let cold_after = self.cold_after.map_or(gap_ms, |c| c.min(gap_ms));
                Self { cold_after: Some(cold_after), source: Source::Observed, ..self }
            }),
        }
    }

    /// What a turn's usage says it wrote, by TTL (Claude Code's `ephemeral_5m_input_tokens` and
    /// `ephemeral_1h_input_tokens`): an hour when anything went to the hour bucket (its subagents, compaction and
    /// titles write five-minute entries), else five minutes when anything went there; none when it wrote nothing.
    pub fn written(five_minutes: u64, one_hour: u64) -> Option<Self> {
        match (five_minutes, one_hour) {
            (_, h) if h > 0 => Some(Self::exact(Self::ONE_HOUR, Source::Usage)),
            (m, _) if m > 0 => Some(Self::exact(Self::FIVE_MINUTES, Source::Usage)),
            _ => None,
        }
    }

    /// Keeps the better of two readings: the one from the better source, or, from the same, the newer.
    #[must_use]
    pub fn or_better(self, newer: Self) -> Self {
        if newer.source <= self.source { newer } else { self }
    }
}
