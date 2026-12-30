//! The `bots` table: roster rows, sessions, read marks and unread counts.

use super::entries::{CONTENT_REV, NOT_REMOVED, UNREAD_MESSAGE, WAITING_CARD};
use super::model::{BotConfig, BotRow, EntryKind, LastMessage, message_text, side_ids};
use super::{Store, logged, next_rev};
use crate::LockExt;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// Raw `bots` row before the config JSON is parsed.
type RawBot = (String, String, i64, bool, Option<String>, i64);

fn row_bot(r: &rusqlite::Row) -> rusqlite::Result<RawBot> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0, r.get(4)?, r.get(5)?))
}

/// A stored config that no longer parses is skipped (and logged) rather than failing every listing.
fn parse_bot((id, cfg, rev, deleted, session_id, read_rev): RawBot) -> Option<BotRow> {
    match serde_json::from_str(&cfg) {
        Ok(config) => Some(BotRow { config, rev, deleted, session_id, read_rev }),
        Err(error) => {
            tracing::warn!(bot = %id, error = format!("{error:#}"), "skipping unreadable bot config");
            None
        }
    }
}

const BOT_COLS: &str = "id, config, rev, deleted, session_id, read_rev";
const SAVE_BOT: &str = "INSERT INTO bots(id, rev, config) VALUES(?1, ?2, ?3)
     ON CONFLICT(id) DO UPDATE SET rev = ?2, config = ?3 WHERE deleted = 0";

/// A chat's badge (`Store::badge`): what it counts, and how many of those are cards waiting on the user, which
/// turn it amber.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Badge {
    pub unread: i64,
    pub waiting: i64,
}

impl Badge {
    /// The messages in it the user hasn't read: what `Hub::mark_read` clears.
    pub fn unseen(self) -> i64 {
        self.unread - self.waiting
    }
}

/// The bot a thread bot works for, as the index `bots_thread_of` holds it; null for any other bot.
pub(super) const THREAD_OF: &str = "(CASE WHEN json_valid(config) THEN json_extract(config, '$.threadOf') END)";

/// [`Store::thread_bots_of`]'s read.
fn thread_bots_of_sql() -> String {
    format!("SELECT {BOT_COLS} FROM bots WHERE {THREAD_OF} = ?1 AND {} AND deleted = 0", side_ids("id"))
}

/// [`Store::badge`]'s read: the unread messages, and the waiting cards. Every event that carries a bot runs it under
/// the hub's emit lock, so it reads only the rows it counts (the indexes `entries_unread` and `entries_waiting`),
/// however long the chat is (#1117). `CROSS JOIN` keeps SQLite on the bot's own threads first, then their cards: the
/// other way round it would read every bot's waiting cards.
fn badge_sql() -> String {
    format!(
        "SELECT (SELECT COUNT(*) FROM entries WHERE bot_id = ?1 AND {UNREAD_MESSAGE} AND {CONTENT_REV} > ?2),
                (SELECT COUNT(*) FROM entries WHERE bot_id = ?1 AND {WAITING_CARD})
                + (SELECT COUNT(*) FROM bots CROSS JOIN entries ON entries.bot_id = bots.id
                   WHERE {THREAD_OF} = ?1 AND deleted = 0 AND {WAITING_CARD}
                     AND json_extract(config, '$.plan') = 1)"
    )
}

/// Drops what bot `id` kept in the key-value table: its sessions' instructions and summaries, its place in its chains,
/// its notes on itself.
pub(super) fn drop_kept(c: &Connection, id: &str) -> Result<()> {
    // Its dreaming bookmark, notices' revisions and the record of its moved memory.
    c.execute("DELETE FROM kv WHERE k GLOB ?1", [format!("memory.*{id}*")])?;
    // Its routine runs' sessions (see `run_session_key`).
    c.execute("DELETE FROM kv WHERE k GLOB ?1", [format!("lane.session.{id}@*")])?;
    // Its fallback chain's place and each agent's parked session (`agent::bot::fallback::park`).
    c.execute(
        "DELETE FROM kv WHERE k GLOB ?1 OR k GLOB ?2",
        [format!("fallback.*.{id}"), format!("fallback.*.{id}.*")],
    )?;
    // ponytail: snapshots of replaced sessions stay until the bot goes; prune by session if kv grows.
    // With the servers each session opened with and what it knows of its connectors (`opened_servers`,
    // `market::told`).
    c.execute(
        "DELETE FROM kv WHERE k GLOB ?1 OR k GLOB ?2 OR k GLOB ?3 OR k GLOB ?4",
        [
            format!("context.{id}.*"),
            format!("context.epoch.{id}.*"),
            format!("context.servers.{id}.*"),
            format!("connectors.*.{id}.*"),
        ],
    )?;
    // Its conversations as compaction tracks them, their summaries, its window, its agent's own size, its
    // sessions' cache TTLs and the rebase its next turn follows (`agent::bot::compaction`, `cache_ttl`, `rebase`).
    c.execute(
        "DELETE FROM kv WHERE k GLOB ?1 OR k GLOB ?2 OR k = ?3 OR k = ?4 OR k GLOB ?5 OR k = ?6",
        [
            format!("compaction.{id}.*"),
            format!("compaction.summary.{id}.*"),
            format!("context.window.{id}"),
            format!("compaction.own.{id}"),
            format!("cache.{id}.*"),
            format!("rebase.after.{id}"),
        ],
    )?;
    // A thread's context use (`chat::work::context_use`).
    c.execute("DELETE FROM kv WHERE k = ?1", [format!("thread.context.{id}")])?;
    // The versions of its folder its turns started from (`agent::versions::at_key`).
    c.execute("DELETE FROM kv WHERE k GLOB ?1", [format!("version.{id}.*")])?;
    // What held its agent at its last turn (`agent::bot::session`, `tell_held`), and what holds the work that left
    // running (`agent::bot::inflight`).
    c.execute("DELETE FROM kv WHERE k IN (?1, ?2)", [format!("sandbox-held:{id}"), format!("background.hold.{id}")])?;
    // Its artifacts' details (`chat::artifacts`).
    c.execute("DELETE FROM kv WHERE k GLOB ?1", [format!("artifact.{id}.*")])?;
    // Its fork's session (`agent::bot::fork`).
    for kept in ["conversation.fork", "conversation.fork_note_due"] {
        c.execute("DELETE FROM kv WHERE k = ?1", [format!("{kept}.{id}")])?;
    }
    Ok(())
}

impl Store {
    /// The roster's rows: bots and groups, deleted ones included. Thread bots aren't among them (`thread_bots`).
    pub fn bots(&self) -> Result<Vec<BotRow>> {
        self.bots_where(&format!("NOT {}", side_ids("id")))
    }

    /// The thread bots (`chat::work`), deleted ones left out.
    pub fn thread_bots(&self) -> Result<Vec<BotRow>> {
        self.bots_where(&format!("{} AND deleted = 0", side_ids("id")))
    }

    /// `bot`'s own among [`Self::thread_bots`]: the index `bots_thread_of` finds them without reading every other
    /// bot's, which each event of a bot with work would do (#1117).
    pub fn thread_bots_of(&self, bot: &str) -> Result<Vec<BotRow>> {
        self.bots_read(&thread_bots_of_sql(), [bot])
    }

    fn bots_where(&self, condition: &str) -> Result<Vec<BotRow>> {
        self.bots_read(&format!("SELECT {BOT_COLS} FROM bots WHERE {condition}"), [])
    }

    fn bots_read(&self, sql: &str, args: impl rusqlite::Params) -> Result<Vec<BotRow>> {
        let c = self.db.locked();
        let mut st = c.prepare(sql)?;
        let rows = st.query_map(args, row_bot)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().filter_map(parse_bot).collect())
    }

    pub fn bot(&self, id: &str) -> Result<Option<BotRow>> {
        let c = self.db.locked();
        let row = c.query_row(&format!("SELECT {BOT_COLS} FROM bots WHERE id = ?1"), [id], row_bot).optional()?;
        Ok(row.and_then(parse_bot))
    }

    pub fn save_bot(&self, cfg: &BotConfig) -> Result<i64> {
        let c = self.db.locked();
        let rev = next_rev(&c)?;
        c.execute(SAVE_BOT, params![cfg.id, rev, serde_json::to_string(cfg)?])?;
        Ok(rev)
    }

    /// Saves several bots in one transaction, each with its own rev: all of them or, on an error, none.
    pub fn save_bots(&self, cfgs: &[BotConfig]) -> Result<()> {
        let mut c = self.db.locked();
        let tx = c.transaction()?;
        for cfg in cfgs {
            let rev = next_rev(&tx)?;
            tx.execute(SAVE_BOT, params![cfg.id, rev, serde_json::to_string(cfg)?])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn touch_bot(&self, id: &str) -> Result<i64> {
        let c = self.db.locked();
        let rev = next_rev(&c)?;
        c.execute("UPDATE bots SET rev = ?2 WHERE id = ?1", params![id, rev])?;
        Ok(rev)
    }

    /// Removes the row of bot `id`, deleted already, for good: a bot that comes back under the same id (a group reply
    /// thread, `chat::group::chats`) is saved anew.
    pub fn purge_bot(&self, id: &str) -> Result<()> {
        self.db.locked().execute("DELETE FROM bots WHERE id = ?1 AND deleted = 1", [id])?;
        Ok(())
    }

    /// Marks bot `id` deleted and drops what it kept, in one transaction: all of it or, on an error, none, so a
    /// failed delete leaves the bot live (`Hub::delete_bot` stops its actor only after this).
    pub fn delete_bot(&self, id: &str) -> Result<i64> {
        let mut db = self.db.locked();
        let c = db.transaction()?;
        let rev = next_rev(&c)?;
        c.execute("UPDATE bots SET rev = ?2, deleted = 1, session_id = NULL WHERE id = ?1", params![id, rev])?;
        c.execute("DELETE FROM entries WHERE bot_id = ?1", [id])?;
        // A plan thread's plans (`chat::plan`).
        c.execute("DELETE FROM plans WHERE thread = ?1", [id])?;
        codync_mem::store::drop_bot(&c, id)?;
        drop_kept(&c, id)?;
        c.commit()?;
        Ok(rev)
    }

    pub fn set_session(&self, id: &str, session: Option<&str>) -> Result<()> {
        let c = self.db.locked();
        c.execute("UPDATE bots SET session_id = ?2 WHERE id = ?1", params![id, session])?;
        Ok(())
    }

    /// The chat read: bumps the bot's `read_rev`.
    pub fn mark_read(&self, id: &str) -> Result<i64> {
        let c = self.db.locked();
        let rev = next_rev(&c)?;
        c.execute("UPDATE bots SET read_rev = ?2, rev = ?2 WHERE id = ?1", params![id, rev])?;
        Ok(rev)
    }

    /// The badge: final agent messages newer than what the user has read, plus every card still waiting on them
    /// ([`WAITING_CARD`]; opening the chat doesn't answer it, so it counts until answered), its plan threads' own cards
    /// included. A reacted-to message doesn't count
    /// again when it changes: the user reacted, so they have seen it. A bot's reaction isn't a change either
    /// (`contentRev`, see `Hub::bot_react`). Nor is a reply on a voice call: the user heard it.
    pub fn badge(&self, id: &str, read_rev: i64) -> Badge {
        let c = self.db.locked();
        let badge = c.query_row(&badge_sql(), params![id, read_rev], |r| {
            let waiting = r.get(1)?;
            Ok(Badge { unread: r.get::<_, i64>(0)? + waiting, waiting })
        });
        logged("unread", badge).unwrap_or_default()
    }

    /// What the app icon's badge sums, in one pass: `unread` across the roster the phones show (no deleted or hidden
    /// bots), for apps from before dots; `waiting`, the cards waiting on the user there and in the threads without a
    /// bot (their hidden box), which is all the icon counts now.
    pub fn totals(&self) -> Badge {
        let rows = self.bots().unwrap_or_else(|error| {
            tracing::warn!(error = format!("{error:#}"), "couldn't list bots for the app icon's totals");
            Vec::new()
        });
        let mut totals = Badge::default();
        for b in rows.iter().filter(|b| !b.deleted && (!b.config.hidden || b.config.plain)) {
            let badge = self.badge(&b.config.id, b.read_rev);
            // Two bots' conversation isn't in the roster: what's said there isn't unread, a card there still waits.
            if !b.config.hidden && b.config.conversation.is_none() {
                totals.unread += badge.unread;
            }
            totals.waiting += badge.waiting;
        }
        totals
    }

    /// Newest chat-visible line for the roster preview, with its author
    /// (`None` for the user; a group reply names the bot that wrote it). A voice call's messages show only behind
    /// its line, so they aren't it.
    pub fn last_message(&self, id: &str) -> Option<LastMessage> {
        let c = self.db.locked();
        let row = c.query_row(
            &format!(
                "SELECT kind, data, updated_at FROM entries WHERE bot_id = ?1 AND
                   (kind = 'user' OR (kind = 'agent' AND json_extract(data, '$.final') = 1)
                     OR json_extract(data, '$.conversation.brought') = 1) AND
                   json_extract(data, '$.call') IS NULL AND {NOT_REMOVED}
                 ORDER BY seq DESC LIMIT 1"
            ),
            [id],
            |r| {
                let kind: String = r.get(0)?;
                let data: String = r.get(1)?;
                let at: i64 = r.get(2)?;
                let data = serde_json::from_str::<Value>(&data).unwrap_or_default();
                // A files-only message previews as its file names.
                let text = message_text(&data);
                let author =
                    (kind != EntryKind::User.as_str()).then(|| data["author"].as_str().unwrap_or(id).to_owned());
                Ok(LastMessage { text, at, author })
            },
        );
        logged("last message", row.optional()).flatten()
    }
}
