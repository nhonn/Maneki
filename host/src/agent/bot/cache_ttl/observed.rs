//! What a turn after a pause showed of its cache: whether the context its session had was still there to read.
//!
//! Only the turn's first call shows it, as each later one reads what the one before it wrote, and few agents tell their
//! calls apart: a turn's `usage` counts all of them, the last one alone, or the session so far (as ACP's schema words
//! it). So a turn is read only for what holds whichever way its agent counts.

use codync_agent::events::ModelCall;
use codync_mem::cache_ttl::Seen;
use codync_mem::compaction::LARGE;
use serde_json::Value;

/// The least context whose cache is the chat's own to tell of: a smaller one is mostly what its bot's other chats send
/// too (instructions and tools), and keep in the cache for it.
const OWN: u64 = LARGE / 2;

/// A turn of a session, as far as its cache goes.
#[derive(Clone, Copy)]
pub(in crate::agent::bot) struct Turn<'a> {
    /// Its answer's `usage`.
    pub(in crate::agent::bot) usage: &'a Value,
    /// Its first model call, from an agent that tells each.
    pub(in crate::agent::bot) first_call: Option<ModelCall>,
    /// How long after the session's last turn it began (ms); none on the session's first, and on the first after a
    /// compaction, whose own call read what the cache had since.
    pub(in crate::agent::bot) pause_ms: Option<i64>,
    /// The context in use before it and after it, in tokens (0: the agent didn't say).
    pub(in crate::agent::bot) before: u64,
    pub(in crate::agent::bot) after: u64,
    /// Whether it used a tool, which takes a second call.
    pub(in crate::agent::bot) tools: bool,
    /// How often the session's conversation was compacted by now.
    pub(in crate::agent::bot) compactions: u32,
}

/// The tokens a turn says it sent, and what the cache gave and took of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Counts {
    sent: u64,
    read: u64,
    written: u64,
    /// Whether they surely take in the turn's first call.
    first: bool,
}

impl Counts {
    /// `turn`'s; none where its agent has no cache figures, as no figure is no cold read, and where it sent nothing:
    /// it was stopped before its first answer.
    pub(super) fn of(turn: &Turn) -> Option<Self> {
        Self::told(turn).filter(|counts| counts.sent > 0)
    }

    fn told(turn: &Turn) -> Option<Self> {
        if let Some(ModelCall { input, cached_read: read, cached_write: written, .. }) = turn.first_call {
            return Some(Self { sent: input.max(read + written), read, written, first: true });
        }
        let count = |key: &str| turn.usage[key].as_u64();
        let read = count("cachedReadTokens")?;
        let written = count("cachedWriteTokens").unwrap_or(0);
        let (input, cached) = (count("inputTokens").unwrap_or(0), read + written);
        // Some count the cached tokens within the input, others beside it: the total says which.
        let beside = count("totalTokens").is_none_or(|total| {
            let sent = total.saturating_sub(count("outputTokens").unwrap_or(0));
            sent >= input + cached.div_ceil(2)
        });
        let sent = if beside { input + cached } else { input.max(cached) };
        // One call was the first; of several, more than one call's worth is there only where all were counted.
        let first = !turn.tools || (turn.after > 0 && sent * 2 >= turn.after * 3);
        Some(Self { sent, read, written, first })
    }

    /// Whether the cache gave or took any of them, so that the agent does count it: some say zero without knowing.
    pub(super) fn cached(self) -> bool {
        self.read + self.written > 0
    }

    /// What they show of the cache `turn`'s session had. `same_prefix`: it sent what the last one did ahead of the
    /// conversation, as a changed one is written in full whatever is left. `counted`: its agent counts the cache.
    pub(super) fn show(self, turn: &Turn, same_prefix: bool, counted: bool) -> Option<Seen> {
        if !self.first {
            return None;
        }
        // Whatever was sent uncached, over all its calls, is at most a quarter of what was there and sent again: the
        // first call read the rest of it, more than other chats keep for it.
        let there = turn.before.min(self.sent);
        if there >= OWN && (self.sent - self.read) * 4 <= there {
            return Some(Seen::Kept);
        }
        (self.read == 0 && same_prefix && counted).then_some(Seen::Gone)
    }
}
