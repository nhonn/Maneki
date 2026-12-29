//! The `entries` table: the transcript of every chat.

use super::model::{Entry, EntryKind, Lane, side_ids};
use super::{Store, logged, next_rev, now_ms};
use crate::LockExt;
use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::Value;
use std::fmt::Write as _;

pub(super) fn row_entry(r: &rusqlite::Row) -> rusqlite::Result<Entry> {
    let data: String = r.get(6)?;
    let mut data = serde_json::from_str(&data).unwrap_or(Value::Null);
    crate::chat::files::stamp_previews(&mut data);
    Ok(Entry {
        seq: r.get(0)?,
        id: r.get(1)?,
        bot_id: r.get(2)?,
        rev: r.get(3)?,
        kind: r.get(4)?,
        turn: r.get(5)?,
        data,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

/// When a message was brought back to a message box (`recallQueued`), as the index `entries_recalled` reads it: an
/// index expression runs on every write, so a row whose data isn't JSON gets NULL here instead of failing the write.
pub(super) const RECALLED: &str = "(CASE WHEN json_valid(data) THEN json_extract(data, '$.recalled') END)";
pub(super) const ENTRY_COLS: &str = "seq, id, bot_id, rev, kind, turn, data, created_at, updated_at";
/// A bot still winding down after its deletion can't leave lines behind (`?2` is the chat).
const LIVE_CHAT: &str = "WHERE NOT EXISTS (SELECT 1 FROM bots WHERE id = ?2 AND deleted = 1)";
/// Leaves out a message the user took back before it went out (`unqueue`): no bot, model or list reads it. Words a
/// thread was told whose capsule a newer one replaced (`replaced`) are only hidden by the clients.
pub(super) const NOT_REMOVED: &str =
    "(json_extract(data, '$.removed') IS NOT 1 OR json_extract(data, '$.replaced') = 1)";
/// Leaves out a `/side` question (`chat::side`): an aside no bot, session, memory or room reads.
const NOT_SIDE: &str = "json_extract(data, '$.side') IS NOT 1";
/// A chat's messages: the user's words and final replies, without what they took back or asked aside. The kind comes
/// first, so no tool call's data is parsed for it.
const MESSAGE: &str = "kind IN ('user', 'agent') \
    AND (json_extract(data, '$.removed') IS NOT 1 OR json_extract(data, '$.replaced') = 1) \
    AND json_extract(data, '$.side') IS NOT 1 AND (kind = 'user' OR json_extract(data, '$.final') = 1)";
/// An approval or choice card still waiting: what a thread's cards are to its bot and apps, and what a restart expires.
pub(super) const OPEN_CARD: &str = "(kind = 'permission' AND json_extract(data, '$.status') = 'pending')
  OR (kind = 'notice' AND json_extract(data, '$.decision') = 1 AND json_extract(data, '$.status') = 'pending')";
/// Every card waiting on the user: [`OPEN_CARD`] plus a sign-in, password or connector request, unless a rewind took
/// it. The one answer to "is something waiting on the user": dots, the icon's count, Needs you and a task's card all
/// read it. [`Entry::waits_on_user`] is the same rule for an entry in hand.
///
/// The index `entries_waiting` holds only these rows; a query reads it when this is a condition of its own, not part
/// of an `OR`. Like [`RECALLED`], it runs on every write, so a row whose data isn't JSON doesn't match instead of
/// failing.
pub(super) const WAITING_CARD: &str = "(kind IN ('permission', 'notice') AND CASE WHEN json_valid(data) THEN
  ((json_extract(data, '$.status') = 'pending' AND (kind = 'permission' OR json_extract(data, '$.decision') = 1))
    OR (kind = 'notice' AND json_extract(data, '$.connectionRequest.status') = 'pending'))
  AND json_extract(data, '$.removed') IS NOT 1 END)";
/// A finished agent message, or the capsule something came to a chat with (`store::rounds::records`), which that chat's
/// badge counts until it is read ([`CONTENT_REV`]). The index `entries_news` holds
/// only these rows, as `entries_waiting` does [`WAITING_CARD`]'s.
pub(super) const UNREAD_MESSAGE: &str = "(kind = 'agent' AND CASE WHEN json_valid(data) THEN
  json_extract(data, '$.final') = 1 AND json_extract(data, '$.call') IS NULL
  AND json_extract(data, '$.reactions') IS NULL END
  OR kind = 'notice' AND CASE WHEN json_valid(data) THEN
  json_extract(data, '$.conversation.brought') = 1 AND json_extract(data, '$.removed') IS NULL END)";
/// The rev a message last said something new at: newer than its bot's `read_rev`, it is unread.
pub(super) const CONTENT_REV: &str =
    "(CASE WHEN json_valid(data) THEN COALESCE(json_extract(data, '$.contentRev'), rev) END)";

/// Why a request that was running when the host stopped has no reply.
pub const INTERRUPTED: &str = "Interrupted by host restart. Partial work may have happened; check before retrying.";

/// What `expire_pending` closed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expired {
    /// Every card and send it closed.
    pub closed: usize,
    /// The choice cards among them.
    pub decisions: usize,
}

impl Entry {
    /// Whether this is a card still waiting on the user ([`WAITING_CARD`]).
    pub fn waits_on_user(&self) -> bool {
        let pending = |status: &Value| status == "pending";
        self.data["removed"] != true
            && match self.kind.as_str() {
                "permission" => pending(&self.data["status"]),
                "notice" => {
                    (self.data["decision"] == true && pending(&self.data["status"]))
                        || pending(&self.data["connectionRequest"]["status"])
                }
                _ => false,
            }
    }
}

/// [`Store::waiting_cards`]'s read, which every event of a bot with work runs too (`entries_waiting`).
pub(super) fn waiting_cards_sql() -> String {
    format!("SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND {WAITING_CARD} ORDER BY seq")
}

/// Adds the entry `id` in a transaction of the caller's own, and answers it as a read gives it. Refused once the chat
/// was deleted.
pub(super) fn insert(
    tx: &Transaction<'_>,
    id: &str,
    lane: &Lane,
    kind: EntryKind,
    turn: i64,
    data: &Value,
) -> Result<Entry> {
    let added = tx.execute(
        &format!(
            "INSERT INTO entries(id, bot_id, rev, kind, turn, data, created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7 {LIVE_CHAT}"
        ),
        params![id, lane.chat, next_rev(tx)?, kind.as_str(), turn, data.to_string(), now_ms()],
    )?;
    ensure!(added == 1, "the chat was deleted");
    Ok(tx.query_row(&format!("SELECT {ENTRY_COLS} FROM entries WHERE id = ?1"), [id], row_entry)?)
}

impl Store {
    pub fn insert_entry(&self, lane: &Lane, kind: EntryKind, turn: i64, data: &Value) -> Result<Entry> {
        let c = self.db.locked();
        let rev = next_rev(&c)?;
        let now = now_ms();
        let id = uuid::Uuid::new_v4().to_string();
        let added = c.execute(
            &format!(
                "INSERT INTO entries(id, bot_id, rev, kind, turn, data, created_at, updated_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7 {LIVE_CHAT}"
            ),
            params![id, lane.chat, rev, kind.as_str(), turn, data.to_string(), now],
        )?;
        ensure!(added == 1, "the chat was deleted");
        Ok(Entry {
            id,
            seq: c.last_insert_rowid(),
            bot_id: lane.chat.clone(),
            rev,
            kind: kind.as_str().to_owned(),
            turn,
            data: data.clone(),
            created_at: now,
            updated_at: now,
        })
    }

    /// Deterministic IDs make routine transcript publication retryable after a crash.
    pub fn insert_entry_once(
        &self,
        id: &str,
        lane: &Lane,
        kind: EntryKind,
        turn: i64,
        data: &Value,
    ) -> Result<(Entry, bool)> {
        // Immediate, since it reads before it writes: SQLite refuses a read that turns into a write at once, without
        // waiting, while another connection writes, and the entry would be lost.
        self.with_immediate(|tx| {
            if let Some(entry) =
                tx.query_row(&format!("SELECT {ENTRY_COLS} FROM entries WHERE id = ?"), [id], row_entry).optional()?
            {
                return Ok((entry, false));
            }
            Ok((insert(tx, id, lane, kind, turn, data)?, true))
        })
    }

    pub fn update_entry(&self, id: &str, data: &Value) -> Result<Option<Entry>> {
        self.update_entry_turn(id, None, data)
    }

    /// [`Self::update_entry`] that also moves the entry into `turn` when given (a queued message on its way out).
    pub fn update_entry_turn(&self, id: &str, turn: Option<i64>, data: &Value) -> Result<Option<Entry>> {
        let c = self.db.locked();
        let rev = next_rev(&c)?;
        c.execute(
            "UPDATE entries SET rev = ?2, data = ?3, updated_at = ?4, turn = COALESCE(?5, turn) WHERE id = ?1",
            params![id, rev, data.to_string(), now_ms(), turn],
        )?;
        Ok(c.query_row(&format!("SELECT {ENTRY_COLS} FROM entries WHERE id = ?1"), [id], row_entry).optional()?)
    }

    /// Updates `entries` (each stamped with the next rev), deletes the `delete` kv rows, saves the `set` ones and writes
    /// the `put` durable rows in one transaction, so a crash keeps all of it or none; the entries as updated.
    pub fn update_entries_kv(
        &self,
        entries: &[(String, Value)],
        delete: &[String],
        set: &[(String, String)],
        put: &[super::Put],
    ) -> Result<Vec<Entry>> {
        let mut c = self.db.locked();
        let tx = c.transaction()?;
        let updated = Self::write_entries_kv(&tx, entries, delete, set, put)?;
        tx.commit()?;
        Ok(updated)
    }

    pub(super) fn write_entries_kv(
        tx: &Transaction<'_>,
        entries: &[(String, Value)],
        delete: &[String],
        set: &[(String, String)],
        put: &[super::Put],
    ) -> Result<Vec<Entry>> {
        let mut updated = Vec::with_capacity(entries.len());
        for (id, data) in entries {
            let rev = next_rev(tx)?;
            tx.execute(
                "UPDATE entries SET rev = ?2, data = ?3, updated_at = ?4 WHERE id = ?1",
                params![id, rev, data.to_string(), now_ms()],
            )?;
            updated.extend(
                tx.query_row(&format!("SELECT {ENTRY_COLS} FROM entries WHERE id = ?1"), [id], row_entry).optional()?,
            );
        }
        for k in delete {
            tx.execute("DELETE FROM kv WHERE k = ?1", [k])?;
        }
        for (k, v) in set {
            tx.execute("INSERT INTO kv(k, v) VALUES(?1, ?2) ON CONFLICT(k) DO UPDATE SET v = ?2", params![k, v])?;
        }
        for row in put {
            row.apply(tx)?;
        }
        Ok(updated)
    }

    /// A rewind (`agent::bot::rewind`): takes back every entry of `bot_id`'s chat from `from_seq` on, in one
    /// transaction, each stamped with the next rev and marked `removed` (what every client already hides, and no
    /// bot, model or list reads) and `rewound`. The entries as updated, oldest first. Of those, entries of a turn before
    /// `from_turn` stay: a message queued while the turn before ran is stored before that turn's later steps and
    /// reply. The host's own messages of turn 0 (a sign-in's go-on, `market::requests`) and their replies go.
    pub fn rewind_entries(&self, bot_id: &str, from_seq: i64, from_turn: i64) -> Result<Vec<Entry>> {
        let mut c = self.db.locked();
        let tx = c.transaction()?;
        let ids: Vec<String> = {
            let mut st = tx.prepare(&format!(
                "SELECT id FROM entries WHERE bot_id = ?1 AND {NOT_REMOVED}
                   AND seq >= ?2 AND (turn >= ?3 OR turn = 0) ORDER BY seq"
            ))?;
            st.query_map(params![bot_id, from_seq, from_turn], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        let mut updated = Vec::with_capacity(ids.len());
        for id in ids {
            let rev = next_rev(&tx)?;
            tx.execute(
                "UPDATE entries SET rev = ?2, updated_at = ?3,
                   data = json_set(data, '$.removed', json('true'), '$.rewound', json('true')) WHERE id = ?1",
                params![id, rev, now_ms()],
            )?;
            updated.push(tx.query_row(&format!("SELECT {ENTRY_COLS} FROM entries WHERE id = ?1"), [&id], row_entry)?);
        }
        tx.commit()?;
        Ok(updated)
    }

    pub fn entry(&self, id: &str) -> Option<Entry> {
        let c = self.db.locked();
        let row = c.query_row(&format!("SELECT {ENTRY_COLS} FROM entries WHERE id = ?1"), [id], row_entry);
        logged("entry", row.optional()).flatten()
    }

    /// Whether `bot_id`'s chat holds a card of artifact `artifact` (`chat::artifacts`).
    pub fn has_artifact_card(&self, bot_id: &str, artifact: &str) -> bool {
        let c = self.db.locked();
        let row = c.query_row(
            &format!(
                "SELECT 1 FROM entries WHERE bot_id = ?1 AND json_extract(data, '$.artifact.id') = ?2 AND {NOT_REMOVED} LIMIT 1"
            ),
            params![bot_id, artifact],
            |_| Ok(()),
        );
        logged("artifact card", row.optional()).is_some_and(|found| found.is_some())
    }

    pub fn find_by_nonce(&self, bot_id: &str, nonce: &str) -> Option<Entry> {
        let c = self.db.locked();
        let row = c.query_row(
            &format!(
                "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND kind = 'user' AND json_extract(data, '$.clientNonce') = ?2 ORDER BY seq DESC LIMIT 1"
            ),
            params![bot_id, nonce],
            row_entry,
        );
        logged("entry by nonce", row.optional()).flatten()
    }

    /// The user's newest message in `chat` that answers choice card `card` (`chat::decision`), not one taken back.
    pub fn answer_to(&self, chat: &str, card: &Entry) -> Option<Entry> {
        let c = self.db.locked();
        let row = c.query_row(
            &format!(
                "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND seq > ?2 AND kind = 'user'
                   AND json_extract(data, '$.decisionId') = ?3 AND {NOT_REMOVED} ORDER BY seq DESC LIMIT 1"
            ),
            params![chat, card.seq, card.id],
            row_entry,
        );
        logged("a card's answer", row.optional()).flatten()
    }

    /// The messages brought back to a message box (`recallQueued`) before `cutoff`, whose files may be left over.
    pub fn recalled_before(&self, cutoff: i64) -> Vec<Entry> {
        let c = self.db.locked();
        let rows = c
            // The partial index `entries_recalled` holds only these rows, so the hourly sweep reads no other.
            .prepare(&format!("SELECT {ENTRY_COLS} FROM entries WHERE {RECALLED} IS NOT NULL AND {RECALLED} < ?1"))
            .and_then(|mut st| st.query_map([cutoff], row_entry)?.collect::<rusqlite::Result<Vec<_>>>());
        logged("recalled entries", rows).unwrap_or_default()
    }

    /// Whether a message of `bot_id`'s that the chat still shows, or one recalled at `recalled_since` or later, names
    /// upload `upload`.
    pub fn upload_in_use(&self, bot_id: &str, upload: &str, recalled_since: i64) -> bool {
        let c = self.db.locked();
        let row = c.query_row(
            &format!(
                "SELECT 1 FROM entries, json_each(entries.data, '$.attachments') AS a
                 WHERE bot_id = ?1 AND ({NOT_REMOVED} OR json_extract(data, '$.recalled') >= ?3)
                 AND lower(json_extract(a.value, '$.id')) = lower(?2) LIMIT 1"
            ),
            params![bot_id, upload, recalled_since],
            |_| Ok(()),
        );
        // Unsure counts as in use: a file is never deleted on a guess.
        logged("upload in use", row.optional()).is_none_or(|found| found.is_some())
    }

    /// What a voice call carried in `bot_id`'s chat (`chat::calls`), oldest first: its messages and final replies.
    /// The newest `limit` of them.
    pub fn call_entries(&self, bot_id: &str, call: &str, limit: i64) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND json_extract(data, '$.call') = ?2 AND
               (kind = 'user' OR (kind = 'agent' AND json_extract(data, '$.final') = 1))
             ORDER BY seq DESC LIMIT ?3"
        ))?;
        let mut rows: Vec<Entry> =
            st.query_map(params![bot_id, call, limit], row_entry)?.collect::<rusqlite::Result<_>>()?;
        rows.reverse();
        Ok(rows)
    }

    pub fn max_turn(&self, bot_id: &str) -> i64 {
        let c = self.db.locked();
        let n = c.query_row("SELECT COALESCE(MAX(turn), 0) FROM entries WHERE bot_id = ?1", [bot_id], |r| r.get(0));
        logged("max turn", n).unwrap_or(0)
    }

    /// The turn the chat is on: [`Self::max_turn`] without the queued messages, which already hold the turns after
    /// it. What every client takes as the running turn, so an aside (`chat::side`) stamped with it moves nothing.
    pub fn live_turn(&self, bot_id: &str) -> i64 {
        let c = self.db.locked();
        let n = c.query_row(
            &format!(
                "SELECT COALESCE(MAX(turn), 0) FROM entries
                 WHERE bot_id = ?1 AND json_extract(data, '$.status') IS NOT 'queued' AND {NOT_REMOVED}"
            ),
            [bot_id],
            |r| r.get(0),
        );
        logged("live turn", n).unwrap_or(0)
    }

    /// Whether the agent used a tool in `turn` of `bot_id`'s chat that may have changed something:
    /// reading, searching, fetching and thinking don't count (ACP tool kinds).
    pub fn acted_in_turn(&self, bot_id: &str, turn: i64) -> Result<bool> {
        let c = self.db.locked();
        Ok(c.query_row(
            "SELECT EXISTS(SELECT 1 FROM entries WHERE bot_id = ?1 AND turn = ?2 AND kind = 'tool'
             AND COALESCE(json_extract(data, '$.toolKind'), 'other') NOT IN ('read', 'search', 'fetch', 'think'))",
            params![bot_id, turn],
            |r| r.get(0),
        )?)
    }

    /// Entries changed after `since`, in the chats clients list: a thread's transcript is fetched by itself
    /// (`threadEntries`). A fresh client (`since == 0`) only gets the
    /// newest `cap` entries per bot and pages older ones in with `history`.
    pub fn entries_since(&self, since: i64, cap: i64) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let threads = side_ids("bot_id");
        let sql = if since == 0 {
            format!(
                "SELECT {ENTRY_COLS} FROM (SELECT *, ROW_NUMBER() OVER (PARTITION BY bot_id ORDER BY seq DESC) AS rn FROM entries
                   WHERE NOT {threads})
                 WHERE rn <= ?2 AND rev > ?1 ORDER BY seq"
            )
        } else {
            format!("SELECT {ENTRY_COLS} FROM entries WHERE rev > ?1 AND ?2 > 0 AND NOT {threads} ORDER BY seq")
        };
        let mut st = c.prepare(&sql)?;
        Ok(st.query_map(params![since, cap], row_entry)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Older entries of a chat, without the messages taken back: a client hears of those through `entries_since`.
    pub fn history(&self, bot_id: &str, before_seq: i64, limit: i64) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND seq < ?2 AND {NOT_REMOVED}
             ORDER BY seq DESC LIMIT ?3"
        ))?;
        let mut rows: Vec<Entry> =
            st.query_map(params![bot_id, before_seq, limit], row_entry)?.collect::<rusqlite::Result<_>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// When `bot_id`'s chat last gained or changed an entry, however far back the changed one is. None: it has none.
    pub fn last_change(&self, bot_id: &str) -> Result<Option<i64>> {
        Ok(self
            .db
            .locked()
            .query_row("SELECT MAX(updated_at) FROM entries WHERE bot_id = ?1", [bot_id], |r| r.get(0))?)
    }

    /// The chat's last `limit` messages with text, the user's and the bot's (narration too), oldest first: what a
    /// `/side` question is answered from (`chat::side`), without steps or earlier asides.
    pub fn recent_talk(&self, bot_id: &str, limit: i64) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND kind IN ('user', 'agent') AND {NOT_REMOVED}
               AND {NOT_SIDE} AND TRIM(COALESCE(json_extract(data, '$.text'), '')) <> ''
             ORDER BY seq DESC LIMIT ?2"
        ))?;
        let mut rows: Vec<Entry> = st.query_map(params![bot_id, limit], row_entry)?.collect::<rusqlite::Result<_>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// A chat's messages with files (shared by a bot, attached by the user), newest first: its Library.
    // ponytail: scans the chat's entries without an index; add one if a long chat's Library gets slow.
    pub fn file_messages(&self, bot_id: &str, limit: i64) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND {NOT_REMOVED}
               AND (json_array_length(data, '$.files') > 0 OR json_array_length(data, '$.attachments') > 0)
             ORDER BY seq DESC LIMIT ?2"
        ))?;
        Ok(st.query_map(params![bot_id, limit], row_entry)?.collect::<rusqlite::Result<_>>()?)
    }

    /// The user's own messages in `bot_id`'s chat that still wait for their turn (not what the host wrote there, but
    /// what a thread's chat passed on to it, `relay`, or its conflict notice, `overlap`), oldest first.
    pub fn queued_messages(&self, bot_id: &str) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND kind = 'user'
               AND json_extract(data, '$.status') = 'queued'
               AND (COALESCE(json_extract(data, '$.from'), '') != 'host' OR json_extract(data, '$.relay') = 1
                    OR json_extract(data, '$.overlap') = 1)
             ORDER BY seq"
        ))?;
        Ok(st.query_map([bot_id], row_entry)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Cards still waiting for the user to sign in to agent `backend`, oldest first; not one a rewind took back.
    pub fn pending_sign_ins(&self, backend: &str) -> Result<Vec<Entry>> {
        self.waiting_where(
            "json_extract(data, '$.connectionRequest.kind') = 'agent'
               AND json_extract(data, '$.connectionRequest.status') = 'pending'
               AND json_extract(data, '$.connectionRequest.backend') = ?1",
            [backend],
        )
    }

    /// The pending folder trust cards of agent `backend` (`market::folder_trust`), in any chat.
    pub fn pending_folder_trusts(&self, backend: &str) -> Result<Vec<Entry>> {
        self.waiting_where(
            "json_extract(data, '$.connectionRequest.kind') = 'folderTrust'
               AND json_extract(data, '$.connectionRequest.status') = 'pending'
               AND json_extract(data, '$.connectionRequest.backend') = ?1",
            [backend],
        )
    }

    /// Bot `bot`'s pending agent sign-in cards, whatever agent each waits on, in any chat (a room's included), but
    /// not its background threads' (marked as the thread's task) nor one a rewind took. Read as each turn ends.
    pub fn pending_sign_ins_of(&self, bot: &str) -> Result<Vec<Entry>> {
        self.waiting_where(
            "json_extract(data, '$.connectionRequest.kind') = 'agent'
               AND json_extract(data, '$.connectionRequest.status') = 'pending'
               AND json_extract(data, '$.connectionRequest.botId') = ?1
               AND json_extract(data, '$.thread.id') IS NULL",
            [bot],
        )
    }

    /// The cards waiting on the user ([`WAITING_CARD`]) that also meet `condition`, oldest first. Read through the
    /// index, which SQLite must use or fail: a pass over every entry under the store's lock takes minutes once the
    /// disk is busy, and everything else waits (#1117).
    fn waiting_where(&self, condition: &str, params: impl rusqlite::Params) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries INDEXED BY entries_waiting
             WHERE {WAITING_CARD} AND {condition} ORDER BY seq"
        ))?;
        Ok(st.query_map(params, row_entry)?.collect::<rusqlite::Result<_>>()?)
    }

    /// The cards in `chat` that wait on the user, oldest first.
    pub fn waiting_cards(&self, chat: &str) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&waiting_cards_sql())?;
        Ok(st.query_map([chat], row_entry)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a card of thread `thread` waits on the user ([`WAITING_CARD`]): in its bot's chat, marked with it
    /// (`work::TaskMark`), or in its own (a plan thread's).
    pub fn thread_card_waits(&self, thread: &str) -> Result<bool> {
        Ok(!self.waiting_where("(bot_id = ?1 OR json_extract(data, '$.thread.id') = ?1)", [thread])?.is_empty())
    }

    /// Password, login and connector requests still waiting since before `cutoff`. An agent's sign-in card isn't one:
    /// it waits until the agent is signed in (`market::agent_sign_in`). Nor is one a rewind took back.
    pub fn requests_waiting_since_before(&self, cutoff: i64) -> Result<Vec<Entry>> {
        self.waiting_where(
            "created_at < ?1 AND json_extract(data, '$.connectionRequest.status') = 'pending'
               AND json_extract(data, '$.connectionRequest.kind') NOT IN ('agent', 'folderTrust')",
            [cutoff],
        )
    }

    /// The approval and choice cards thread `thread` put in `bot_id`'s chat that still wait on the user, oldest
    /// first.
    pub fn open_cards(&self, bot_id: &str, thread: &str) -> Result<Vec<Entry>> {
        self.waiting_where(
            &format!("bot_id = ?1 AND ({OPEN_CARD}) AND json_extract(data, '$.thread.id') = ?2"),
            [bot_id, thread],
        )
    }

    /// Chat-visible messages (the user's, final replies, what a page shows of work: `chat::work::outcome`) in `chats`
    /// that contain every term (case-insensitive for ASCII), newest first across them (every chat shares one `seq`), from `from` (a `seq`) back.
    // ponytail: substring scan, no index (CJK needs no tokenizer this way): 0.6 s over 180k messages of one bot.
    // An FTS5 trigram table once a bot's search passes a second.
    pub fn search_messages(
        &self,
        chats: &[&str],
        terms: &[String],
        from: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Entry>> {
        let mut sql = format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND seq <= ?3 AND {NOT_REMOVED} AND {NOT_SIDE} AND
               (kind = 'user' OR (kind = 'agent' AND json_extract(data, '$.final') = 1)
                  OR (kind = 'notice' AND json_extract(data, '$.exchange') IS NOT NULL))"
        );
        for i in 0..terms.len() {
            let _ = write!(sql, " AND instr(lower(json_extract(data, '$.text')), ?{}) > 0", i + 4);
        }
        sql.push_str(" ORDER BY seq DESC LIMIT ?2");
        let c = self.db.locked();
        let mut st = c.prepare(&sql)?;
        let mut found: Vec<Entry> = Vec::new();
        // One read a chat, each in its index's order: a single one over them all would sort every message.
        for chat in chats {
            let mut args: Vec<rusqlite::types::Value> =
                vec![(*chat).to_owned().into(), i64::try_from(limit)?.into(), from.unwrap_or(i64::MAX).into()];
            args.extend(terms.iter().map(|t| t.to_lowercase().into()));
            for entry in st.query_map(rusqlite::params_from_iter(args), row_entry)? {
                found.push(entry?);
            }
        }
        found.sort_unstable_by_key(|e| std::cmp::Reverse(e.seq));
        found.truncate(limit);
        Ok(found)
    }

    /// Messages in `bot_id`'s chat after `after_seq`, oldest first: the
    /// user's, final replies and voice calls' transcripts; and in the `groups` it is in, the user's messages, calls'
    /// transcripts and its own replies (every chat shares one `seq`). Dreaming reads these.
    pub fn conversation_since(
        &self,
        bot_id: &str,
        groups: &[String],
        after_seq: i64,
        limit: i64,
    ) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE seq > ?2 AND {NOT_REMOVED} AND {NOT_SIDE} AND
               ((bot_id = ?1 AND (kind = 'user' OR (kind = 'agent' AND json_extract(data, '$.final') = 1)
                  OR (kind = 'notice' AND json_extract(data, '$.transcript') IS NOT NULL)))
                OR (bot_id IN (SELECT value FROM json_each(?4)) AND (kind = 'user'
                  OR (kind = 'notice' AND json_extract(data, '$.transcript') IS NOT NULL)
                  OR (kind = 'agent' AND json_extract(data, '$.final') = 1 AND json_extract(data, '$.author') = ?1))))
             ORDER BY seq LIMIT ?3"
        ))?;
        let groups = serde_json::to_string(groups)?;
        Ok(st.query_map(params![bot_id, after_seq, limit, groups], row_entry)?.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest entry of a bot's chat.
    pub fn last_seq(&self, bot_id: &str) -> i64 {
        let c = self.db.locked();
        logged(
            "last seq",
            c.query_row("SELECT COALESCE(MAX(seq), 0) FROM entries WHERE bot_id = ?1", [bot_id], |r| r.get(0)),
        )
        .unwrap_or(0)
    }

    /// Chat-visible messages (the user's, final replies) in `lane` after `after_seq`, oldest first.
    pub fn messages_after(&self, lane: &Lane, after_seq: i64, limit: i64) -> Result<Vec<Entry>> {
        self.messages_through(lane, after_seq, i64::MAX, limit)
    }

    /// Like `messages_after`, bounded at the last entry of a particular round.
    pub fn messages_through(&self, lane: &Lane, after_seq: i64, through: i64, limit: i64) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND seq > ?2 AND seq <= ?4 AND {MESSAGE}
             ORDER BY seq DESC LIMIT ?3"
        ))?;
        let mut rows: Vec<Entry> =
            st.query_map(params![lane.chat, after_seq, limit, through], row_entry)?.collect::<rusqlite::Result<_>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// How many of [`Self::messages_after`]'s messages there are in `lane` after `after_seq` and before `before_seq`.
    pub fn count_messages(&self, lane: &Lane, after_seq: i64, before_seq: i64) -> Result<i64> {
        let sql = format!("SELECT COUNT(*) FROM entries WHERE bot_id = ?1 AND seq > ?2 AND seq < ?3 AND {MESSAGE}");
        Ok(self.db.locked().query_row(&sql, params![lane.chat, after_seq, before_seq], |r| r.get(0))?)
    }

    /// The newest `limit` tool calls of the work done in `lane` after `after_seq`, newest first: what a handoff's
    /// ledger reads. Not the bot's own bookkeeping (a message sent, a memory kept), nor turn `except_turn`'s calls.
    pub fn tools_after(&self, lane: &Lane, after_seq: i64, except_turn: Option<i64>, limit: i64) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND seq > ?2 AND {NOT_REMOVED} AND kind = 'tool'
               AND (?3 IS NULL OR turn != ?3) AND json_extract(data, '$.bookkeeping') IS NOT 1
             ORDER BY seq DESC LIMIT ?4"
        ))?;
        let rows = st.query_map(params![lane.chat, after_seq, except_turn, limit], row_entry)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest `kind` entry in `lane` after `after_seq`.
    pub fn last_of_kind(&self, lane: &Lane, kind: EntryKind, after_seq: i64) -> Option<Entry> {
        let c = self.db.locked();
        let row = c.query_row(
            &format!(
                "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND kind = ?2 AND seq > ?3 AND {NOT_REMOVED}
                 ORDER BY seq DESC LIMIT 1"
            ),
            params![lane.chat, kind.as_str(), after_seq],
            row_entry,
        );
        logged("last entry of kind", row.optional()).flatten()
    }

    /// Whether `bot` put anything on page `chat` after `seq`: a message, a card, a line on work it started there.
    pub fn posted_after(&self, chat: &str, bot: &str, seq: i64) -> Result<bool> {
        let sql = "SELECT EXISTS(SELECT 1 FROM entries WHERE bot_id = ?1 AND seq > ?3
               AND json_extract(data, '$.author') = ?2
               AND (kind = 'agent' AND json_extract(data, '$.final') = 1 OR json_extract(data, '$.decision') = 1))";
        Ok(self.db.locked().query_row(sql, params![chat, bot, seq], |r| r.get(0))?)
    }

    /// `bot_id`'s newest finished agent reply, however many steps came after it.
    pub fn last_reply(&self, bot_id: &str) -> Option<Entry> {
        let c = self.db.locked();
        let row = c.query_row(
            &format!(
                "SELECT {ENTRY_COLS} FROM entries WHERE bot_id = ?1 AND kind = 'agent'
                   AND json_extract(data, '$.final') = 1 AND {NOT_REMOVED} ORDER BY seq DESC LIMIT 1"
            ),
            [bot_id],
            row_entry,
        );
        logged("last reply", row.optional()).flatten()
    }

    /// The user's messages left `queued` behind a turn by the last host, oldest first: the next host hands them to
    /// their bots again (`chat::messages::hand_on_queued`), since the queue itself lived in the last one's memory. Not
    /// a removed copy: one written again below a *New session* divider is in the chat as its newer entry.
    pub fn queued_at_start(&self) -> Result<Vec<Entry>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries WHERE kind = 'user' AND json_extract(data, '$.status') = 'queued'
               AND {NOT_REMOVED}
              ORDER BY seq"
        ))?;
        Ok(st.query_map([], row_entry)?.collect::<rusqlite::Result<_>>()?)
    }

    /// The user's messages still queued in a bot's chat, up to the entry `seq`.
    pub fn queued_until(&self, bot_id: &str, seq: i64) -> Vec<Entry> {
        let c = self.db.locked();
        let read = || -> rusqlite::Result<Vec<Entry>> {
            let mut st = c.prepare_cached(&format!(
                "SELECT {ENTRY_COLS} FROM entries
                  WHERE bot_id = ?1 AND seq <= ?2 AND kind = 'user' AND json_extract(data, '$.status') = 'queued'
                    AND {NOT_REMOVED}
                  ORDER BY seq"
            ))?;
            st.query_map(params![bot_id, seq], row_entry)?.collect()
        };
        logged("queued messages", read()).unwrap_or_default()
    }

    /// Codync's own actions' cards still waiting, each with its action's id (`crate::actions::restore`).
    pub fn open_action_cards(&self) -> Result<Vec<(String, String)>> {
        let c = self.db.locked();
        let mut st = c.prepare(&format!(
            "SELECT id, json_extract(data, '$.action') FROM entries
              WHERE ({OPEN_CARD}) AND json_extract(data, '$.action') IS NOT NULL"
        ))?;
        Ok(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Approval and choice cards left `pending` by a crash or restart that no one can answer any more close; returns
    /// how many. These stay open: Codync's own actions' (rows of theirs, `crate::actions::restore`), `request_decision`'s
    /// (its answer is the bot's next message, `Actor::reopen_card`), a plan's start (the host answers it alone) and the
    /// `kept` cards of an agent the next host takes over, whose requests come again to them. The user's queued messages
    /// stay queued ([`Self::queued_at_start`]); what one side of a conversation asked another is left to
    /// `chat::rounds::restore`, which asks it again or tells whoever asked.
    pub fn expire_pending_but(&self, kept: &std::collections::HashSet<String>) -> Result<Expired> {
        let ids: Vec<String> = {
            let c = self.db.locked();
            // Codync's own actions' cards are rows of theirs, which outlive the host (`crate::actions::restore`).
            let mut st = c.prepare(&format!(
                "SELECT id FROM entries WHERE (({OPEN_CARD}) AND json_extract(data, '$.action') IS NULL)
                  OR (kind = 'notice' AND json_extract(data, '$.delegationId') IS NOT NULL
                      AND json_extract(data, '$.status') IN ('queued', 'sent'))"
            ))?;
            st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        let (mut closed, mut decisions) = (0, 0);
        // The chats whose badge counted a card that closes here (`Store::badge`).
        let mut badged = std::collections::BTreeSet::new();
        for id in ids.iter().filter(|id| !kept.contains(*id)) {
            let entry = self.entry(id);
            if entry.as_ref().is_some_and(crate::chat::decision::outlives_host) {
                continue;
            }
            closed += 1;
            if let Some(mut e) = entry {
                if e.waits_on_user() {
                    badged.insert(e.bot_id.clone());
                }
                let status = if crate::chat::decision::is_card(&e) {
                    crate::chat::decision::mark_expired(&mut e.data, crate::chat::decision::Expiry::Restart.text());
                    self.update_entry(id, &e.data)?;
                    decisions += 1;
                    continue;
                } else if e.kind == EntryKind::Notice.as_str() {
                    let heading = e.data["heading"].as_str().unwrap_or("Bot request");
                    e.data["text"] = format!("{heading}\n{INTERRUPTED}").into();
                    e.data["style"] = "error".into();
                    "failed"
                } else {
                    "expired"
                };
                e.data["status"] = status.into();
                self.update_entry(id, &e.data)?;
            }
        }
        for chat in badged {
            // A thread's card counts on its bot: resync that one.
            let owner = self.bot(&chat)?.and_then(|row| row.config.thread_of);
            self.touch_bot(owner.as_deref().unwrap_or(&chat))?;
        }
        Ok(Expired { closed, decisions })
    }
}
