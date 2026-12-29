//! *Compact while idle*: when a conversation its user left is compacted, and from what size on.
//!
//! Two things bring it, each by its own clock. The conversation's size: at the time and from the size the user chose for
//! the bot, or the recommended ones where they chose none. And the changes waiting to be folded into its opening: by
//! its cache alone, so a time the user chose never holds a change back.

use super::{Conversation, HOUR_MS, MINUTE_MS, Threshold};
use crate::cache_ttl::CacheTtl;

/// How long before its cache may expire a conversation is compacted.
const BEFORE_EXPIRY_MS: i64 = 5 * MINUTE_MS;
/// A cache kept less than this expires before compacting ahead of it pays off.
const WORTH_COMPACTING_MS: i64 = 30 * MINUTE_MS;
/// The longest a cache puts off a compaction, or a change that waits for one: a longer one is read as this.
const LONGEST_WAIT_MS: i64 = HOUR_MS;

/// The bot's switch, with the time and the size its user chose; none is the recommended one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleCompaction {
    Off,
    On {
        /// Once idle this long (ms).
        after: Option<i64>,
        /// From this much context in use on.
        size: Option<u64>,
    },
}

impl IdleCompaction {
    /// On, at the recommended time and size.
    pub const RECOMMENDED: Self = Self::On { after: None, size: None };

    fn after(self) -> Option<i64> {
        match self {
            Self::On { after, .. } => after,
            Self::Off => None,
        }
    }

    fn size(self) -> Option<u64> {
        match self {
            Self::On { size, .. } => size,
            Self::Off => None,
        }
    }
}

/// When a conversation past its size is compacted while its user is away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// Once idle this long (ms).
    Idle(i64),
    /// As the user comes back, once idle this long: the cache goes too soon to compact ahead of it, and with the cache
    /// gone a summary saves nothing until someone needs the conversation again.
    Return(i64),
    /// Not until turns tell how long the cache lasts, or the user picks a time.
    Unknown,
}

impl When {
    /// The recommended time for a cache that lasts `ttl`: its last few minutes, while the summary still reads it.
    pub fn recommended(ttl: CacheTtl) -> Self {
        match ttl.cold_after {
            _ if ttl.warm_for >= WORTH_COMPACTING_MS => {
                Self::Idle(ttl.warm_for.min(LONGEST_WAIT_MS) - BEFORE_EXPIRY_MS)
            }
            Some(cold) => Self::Return(cold),
            None => Self::Unknown,
        }
    }
}

/// What decides when one conversation is compacted while idle: the switch with its own time and size, and what is known
/// of its cache. When the user has it summarized as it grows ([`Threshold`]) has no say: that is for a conversation in
/// use, whose cache makes a long one cheap to carry on with, and one left until its cache goes is paid for whole again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Idle {
    pub compaction: IdleCompaction,
    pub ttl: CacheTtl,
    /// The recommended size: from where a compaction costs less than reading the conversation again
    /// ([`crate::prompt_caches::Price::pays_from`]).
    pub pays_from: u64,
}

impl Idle {
    /// On at the recommended time and size, for a cache that lasts `ttl` and pays for a compaction from `pays_from` on.
    pub fn recommended(ttl: CacheTtl, pays_from: u64) -> Self {
        Self { compaction: IdleCompaction::RECOMMENDED, ttl, pays_from }
    }

    /// Whether the user chose the time.
    pub fn own_time(&self) -> bool {
        self.compaction.after().is_some()
    }

    /// Whether the user chose the size.
    pub fn own_size(&self) -> bool {
        self.compaction.size().is_some()
    }

    /// When a conversation past its size is compacted: at the user's time, else the recommended one.
    pub fn when(&self) -> When {
        self.compaction.after().map_or_else(|| When::recommended(self.ttl), When::Idle)
    }

    /// The context use in a window of `window` tokens (0: not known yet) from which it is compacted: the user's size,
    /// else the recommended one.
    fn size(&self, window: u64) -> u64 {
        self.compaction.size().map_or(self.pays_from, |own| Threshold::held(own, window))
    }

    /// Whether `c` is compacted for its size alone now. `returning`: its user is back, their message waiting for this.
    pub fn due_for_size(&self, c: &Conversation, returning: bool, now: i64) -> bool {
        let Some(away) = self.away(c, now) else { return false };
        let time_is_up = match self.when() {
            When::Idle(after) => away >= after,
            When::Return(after) => returning && away >= after,
            When::Unknown => false,
        };
        time_is_up && self.large(c, now)
    }

    /// Whether `c` is compacted now if changes wait to be folded into its opening: at the recommended time whatever the
    /// user chose, in the last minutes of its cache or once that is surely gone, back or not.
    pub fn due_for_changes(&self, c: &Conversation, now: i64) -> bool {
        let Some(after) = self.changes_after() else { return false };
        self.away(c, now).is_some_and(|away| away >= after)
    }

    /// Whether a change may wait for a compaction to fold it in: on, and that comes within the hour. Where it doesn't,
    /// the change applies now.
    pub fn folds_changes(&self) -> bool {
        self.compaction != IdleCompaction::Off && self.changes_after().is_some_and(|after| after <= LONGEST_WAIT_MS)
    }

    /// How long the chat is idle before its waiting changes are folded in; none where nothing tells when its cache goes.
    fn changes_after(&self) -> Option<i64> {
        match When::recommended(self.ttl) {
            When::Idle(after) | When::Return(after) => Some(after),
            When::Unknown => None,
        }
    }

    /// Whether `c` is past the size, and compacting it again would help (the loop guard). A size of the user's own can
    /// be less than a compaction leaves, so what the last one left is measured against what is in use now.
    pub fn large(&self, c: &Conversation, now: i64) -> bool {
        let trigger = if self.own_size() { c.used } else { Threshold::early(c.size) };
        c.used >= self.size(c.size) && c.thrashing(trigger, now).is_none()
    }

    /// Whether a cold cache starts `c` over: never where the user chose when it is compacted, which a new conversation
    /// would forestall, nor short of the size they chose.
    pub(super) fn starts_over_cold(&self, c: &Conversation, large: u64, now: i64) -> bool {
        !self.own_time() && self.ttl.cold(now - c.last_turn) && c.used >= large.max(self.compaction.size().unwrap_or(0))
    }

    /// How long `c` has been idle, where it may be compacted at all: on, with a turn behind it, and not tried yet on
    /// the same inputs.
    fn away(&self, c: &Conversation, now: i64) -> Option<i64> {
        (self.compaction != IdleCompaction::Off && c.last_turn != 0 && !c.rebase_tried).then(|| now - c.last_turn)
    }
}
