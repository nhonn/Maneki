//! Keeps agents from talking too much. Every message can wake an agent and cost a turn, so the
//! receiving computer enforces budgets, whatever the sender's agents were told:
//!
//! - each pair of agents gets a small burst, then one message every [`REFILL`];
//! - a pair repeating itself word for word within [`REPEAT_WINDOW`] is refused.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

const BURST: f64 = 5.0;
pub const REFILL: Duration = Duration::from_mins(2);
pub const REPEAT_WINDOW: Duration = Duration::from_mins(10);

/// One budget per (sending computer, sending agent, receiving agent).
#[derive(Default)]
pub struct Guard {
    pairs: HashMap<String, Pair>,
}

struct Pair {
    tokens: f64,
    at: Instant,
    /// What it said last, and when.
    last: Option<(u64, Instant)>,
}

/// What a message says, for spotting repeats.
pub fn digest(parts: &[&str]) -> u64 {
    let mut hasher = DefaultHasher::new();
    parts.hash(&mut hasher);
    hasher.finish()
}

impl Guard {
    pub fn admit(&mut self, pair: String, said: u64, now: Instant) -> Result<(), String> {
        // A pair quiet for this long says nothing a new one wouldn't.
        let forget = REFILL.mul_f64(BURST).max(REPEAT_WINDOW);
        self.pairs.retain(|_, p| now.duration_since(p.at) < forget);
        let p = self.pairs.entry(pair).or_insert(Pair { tokens: BURST, at: now, last: None });
        if let Some((last, at)) = p.last
            && last == said
            && now.duration_since(at) < REPEAT_WINDOW
        {
            let ago = now.duration_since(at).as_secs();
            return Err(format!("the same message arrived {ago}s ago; it isn't delivered twice"));
        }
        let refilled = now.duration_since(p.at).as_secs_f64() / REFILL.as_secs_f64();
        p.tokens = (p.tokens + refilled).min(BURST);
        p.at = now;
        if p.tokens < 1.0 {
            let wait = REFILL.mul_f64(1.0 - p.tokens).as_secs();
            return Err(format!("too many messages between these two agents; slow down (next one in {wait}s)"));
        }
        p.tokens -= 1.0;
        p.last = Some((said, now));
        Ok(())
    }

    /// The last message couldn't be delivered: saying it again isn't a repeat.
    pub fn forget(&mut self, pair: &str) {
        if let Some(p) = self.pairs.get_mut(pair) {
            p.last = None;
        }
    }
}
