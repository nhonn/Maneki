//! Reading a mailbox without losing mail: a read returns its letters with a `cursor`, and they stay until a later read
//! acknowledges it (docs/plans/cloud-assistant-addresses.md §2). A letter returned but never acknowledged (the answer
//! never reached its reader: a dropped cloud call, an MCP server that died) comes back once more, marked `again`, and
//! goes a day after that. A session's own MCP server acknowledges each read as soon as it wrote the result; a cloud
//! assistant passes the cursor back with its next read, and a read it made without one is acknowledged by its next.

use super::{DAY_MS, Mail, Sessions, kept_for, load, load_mail, save_mail};
use crate::LockExt;
use crate::store::{Store, now_ms};
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// How long a returned letter waits for its read's acknowledgment before it counts as unread again.
const UNACKED_GRACE_MS: i64 = 60 * 1000;

impl Mail {
    /// Waiting to be read at `now` (Unix ms): what `unread` counts and hooks tell of. Never returned by a read, or
    /// returned a while ago by one that still waits for its acknowledgment (its reader never got it: the next read
    /// returns it again); not one a read returned just now, nor one the next read acknowledges anyway.
    pub fn unread(&self, now: i64) -> bool {
        self.handed.as_ref().is_none_or(|h| !h.implicit && !self.again && now - h.at >= UNACKED_GRACE_MS)
    }
}

/// Drops `over` letters from a full mailbox, oldest first: those already read (only their acknowledgment waits),
/// then unread ones. The ids of the letters dropped unread.
pub(super) fn make_room(waiting: &mut Vec<Mail>, over: usize) -> Vec<String> {
    let mut read = 0;
    waiting.retain(|m| {
        let drop = read < over && m.handed.is_some();
        read += usize::from(drop);
        !drop
    });
    waiting.drain(..over - read).map(|m| m.id).collect()
}

/// The read that returned a letter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handed {
    pub cursor: String,
    pub at: i64,
    /// Made without a cursor by a reader that acknowledges by passing one back (the cloud): any later read
    /// acknowledges it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub implicit: bool,
}

/// Which letters a read returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Only<'a> {
    All,
    /// Bots' replies to the mailbox's own requests (`read_replies`).
    Replies,
    /// The reply to one request.
    Request(&'a str),
}

/// What a read asks for.
#[derive(Clone, Copy, Debug)]
pub struct Read<'a> {
    /// The cursors of earlier reads it acknowledges (`check_inbox`'s `cursor`; the cloud's names one per computer,
    /// comma-separated, and a cursor this mailbox never gave is ignored).
    pub acks: Option<&'a str>,
    pub only: Only<'a>,
    /// At most this many letters, and this many bytes of bodies (the first letter always fits).
    pub max: usize,
    pub max_bytes: usize,
    /// The reader passes cursors back itself (the cloud), rather than its MCP server acknowledging for it.
    pub cursors_back: bool,
}

/// What a read returned, and what it did to the mailbox.
#[derive(Debug, Default)]
pub struct Taken {
    pub letters: Vec<Mail>,
    /// What the next read passes back to acknowledge these; `None` when none were returned.
    pub cursor: Option<String>,
    /// Letters left for a later read (past `max` or `max_bytes`).
    pub more: usize,
    pub acked: usize,
    /// Returned a second time (`again`).
    pub redelivered: usize,
    /// Gone unacknowledged after a day, or unread past its time (`expire`).
    pub dropped: usize,
}

impl Sessions {
    /// Reads the mailbox at `key` as `read` asks.
    pub fn read(&self, store: &Store, key: &str, read: &Read<'_>) -> Result<Taken> {
        let taken = {
            let _one = self.lock.locked();
            let keep_ms = load(store).get(key).and_then(|s| kept_for(s.kind));
            let mut all = load_mail(store);
            let Some(waiting) = all.get_mut(key) else { return Ok(Taken::default()) };
            let taken = settle(waiting, read, keep_ms, now_ms());
            if waiting.is_empty() {
                all.remove(key);
            }
            if taken.acked + taken.dropped > 0 || taken.cursor.is_some() {
                save_mail(store, &all)?;
            }
            taken
        };
        Ok(taken)
    }

    /// Acknowledges the read `cursor` of the mailbox at `key` (its MCP server, once it wrote that read's result);
    /// how many letters that let go.
    pub fn ack(&self, store: &Store, key: &str, cursor: &str) -> Result<usize> {
        let _one = self.lock.locked();
        let mut all = load_mail(store);
        let Some(waiting) = all.get_mut(key) else { return Ok(0) };
        let before = waiting.len();
        waiting.retain(|m| m.handed.as_ref().is_none_or(|h| h.cursor != cursor));
        let acked = before - waiting.len();
        if waiting.is_empty() {
            all.remove(key);
        }
        if acked > 0 {
            save_mail(store, &all)?;
        }
        Ok(acked)
    }
}

/// Lets go of the letters past their time at `now`: returned twice and still unacknowledged a day after, or unread
/// for longer than `keep_ms` (`kept_for`). How many went. Every read, letter and count does this first, so an
/// abandoned mailbox keeps no more than its limits allow.
pub(super) fn expire(waiting: &mut Vec<Mail>, keep_ms: Option<i64>, now: i64) -> usize {
    let before = waiting.len();
    waiting.retain(|m| match &m.handed {
        Some(h) if m.again => now - h.at < DAY_MS,
        _ => keep_ms.is_none_or(|keep| now - m.at < keep),
    });
    before - waiting.len()
}

/// `read` on one mailbox's letters at `now`: acknowledges, drops what is past its time, then returns what is due.
fn settle(waiting: &mut Vec<Mail>, read: &Read<'_>, keep_ms: Option<i64>, now: i64) -> Taken {
    let acks: Vec<&str> = read.acks.unwrap_or_default().split(',').map(str::trim).filter(|c| !c.is_empty()).collect();
    let before = waiting.len();
    waiting.retain(|m| m.handed.as_ref().is_none_or(|h| !h.implicit && !acks.contains(&h.cursor.as_str())));
    let acked = before - waiting.len();
    let dropped = expire(waiting, keep_ms, now);
    let cursor = uuid::Uuid::new_v4().simple().to_string();
    // A read with no cursor, from a reader that passes them back, is acknowledged by its next read.
    let implicit = read.cursors_back && acks.is_empty();
    let mut taken = Taken { acked, dropped, ..Taken::default() };
    let mut bytes = 0;
    for m in waiting.iter_mut().filter(|m| wanted(m, read.only)) {
        // Returned before and still unacknowledged: once more, then it waits out its day.
        if m.handed.is_some() && m.again {
            continue;
        }
        let full =
            taken.letters.len() >= read.max || (!taken.letters.is_empty() && bytes + m.body.len() > read.max_bytes);
        if full {
            taken.more += 1;
            continue;
        }
        if m.handed.is_some() {
            m.again = true;
            taken.redelivered += 1;
        }
        m.handed = Some(Handed { cursor: cursor.clone(), at: now, implicit });
        bytes += m.body.len();
        taken.letters.push(m.clone());
    }
    if !taken.letters.is_empty() {
        taken.cursor = Some(cursor);
    }
    taken
}

fn wanted(m: &Mail, only: Only<'_>) -> bool {
    match only {
        Only::All => true,
        Only::Replies => m.status.is_some(),
        Only::Request(id) => m.status.is_some() && m.reply_to.as_deref() == Some(id),
    }
}
