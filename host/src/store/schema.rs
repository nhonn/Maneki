//! Opening the database: tables, pragmas and schema migrations.

mod into_groups;
mod into_homes;
mod into_records;
mod into_rounds;
mod into_updates;

use super::Store;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction};
use std::path::Path;
use std::sync::Mutex;

/// Current schema version (kv `schema`). `hello` carries it: a migration may rewrite or delete rows in place, so
/// a client whose copy was synced under another schema fetches the conversation again.
pub const SCHEMA: i64 = 26;

/// The last step [`migrate`] takes an older database to. [`rounds`] comes after it, in the write that takes over the
/// older host's records.
const IN_PLACE: i64 = 21;

/// 3: authorized devices (keys, not push tickets) with their push and Live Activity
/// tickets. The old ticket-only `devices` table is dropped; phones re-register on connect.
/// 4: threads (`entries.thread_id`); instruction snapshots are kept per session, so the
/// per-bot ones go.
/// 5: threads merge into their chats (quote replies took their place, see [`migrate_5`]).
/// 6: the dividers that announced a fresh agent session go; the chat no longer shows session resets.
/// 7: each device records the account it was let in for (`devices.account`), so a computer that changes
/// accounts drops the old account's devices.
/// 8: a phone that paired with no account is told apart from a device paired before 2.36.0 (`devices.no_account`).
/// 9: what a thread put in its bot's chat names its thread and its task by their new names (see [`rename_threads`]).
/// 10: workflows (a graph, its runs and its webhook secrets) live in their own tables.
/// 11: a workflow is also a script. Runs remember which executor started them.
/// 12: a workflow a bot creates records that bot. User-created workflows have no owner.
/// 13: a saved version records whether it was a graph or a script.
/// 14: a bot's `threadWorktrees` (a bool) becomes `worktreeMode` (see [`worktree_modes`]).
/// 15: Slow down near usage limit goes off for every bot (see [`slow_near_limit_off`]).
/// 16: a bot's Approvals (`permission`) give way to its agent's mode alone (see [`approvals_to_modes`]).
/// 17: a bot saved without `maxThreads` keeps the 3 it had before no ceiling became the default (see [`pin_threads`]).
/// 18: no rows change; shared files are read with a `preview` (`chat::files::stamp_previews`), so clients fetch again.
/// 19: a conversation that holds words with a level of their own keeps it as its floor (see [`floor_conversations`]).
/// 20: a bot's guessed cache lifetime (`cache.life.<bot>`) goes; each session keeps its own TTL (`cache.<bot>.<session>`).
/// 21: a mode that is one of pi's thinking levels goes, and so do pi's kept model lists (see [`thinking_levels_out`]).
///
/// 22 to 26: see [`rounds`].
fn migrate(c: &Connection) -> Result<()> {
    let version = version(c)?;
    if version >= IN_PLACE {
        return Ok(());
    }
    if version < 3 {
        migrate_3(c)?;
    }
    if version < 4 {
        migrate_4(c)?;
    }
    if version < 5 {
        migrate_5(c)?;
    }
    if version < 6 {
        migrate_6(c)?;
    }
    if version < 7 {
        migrate_7(c)?;
    }
    // A database built on the workflow branch used 8–12 for workflow tables, never added `no_account` and never
    // renamed tasks to threads. Each step below checks for itself, so repeating one is cheap and safe.
    ensure_no_account(c)?;
    rename_threads(c, version)?;
    if version < 10 {
        migrate_10(c)?;
    }
    if version < 11 {
        migrate_11(c)?;
    }
    if version < 12 {
        migrate_12(c)?;
    }
    if version < 13 {
        migrate_13(c)?;
    }
    if version < 14 {
        worktree_modes(c)?;
    }
    if version < 15 {
        slow_near_limit_off(c)?;
    }
    if version < 16 {
        approvals_to_modes(c)?;
    }
    if version < 17 {
        pin_threads(c)?;
    }
    if version < 19 {
        floor_conversations(c)?;
    }
    if version < 20 {
        c.execute("DELETE FROM kv WHERE k GLOB 'cache.life.*'", [])?;
    }
    if version < 21 {
        thinking_levels_out(c)?;
    }
    // A new database has nothing the later steps would move.
    let reached = if version == 0 { SCHEMA } else { IN_PLACE };
    c.execute("INSERT INTO kv(k, v) VALUES('schema', ?1) ON CONFLICT(k) DO UPDATE SET v = ?1", [reached.to_string()])?;
    Ok(())
}

/// Picks the rows of `entries` a step looks at. A bot's tool calls and thoughts are most of a large database and never
/// say who asked, answered or handed out what; `kind` is read without the long `data` beside it. Goes first in a
/// `WHERE`, so what follows reads `data` of the few rows left.
const SAID: &str = "kind NOT IN ('tool', 'thought')";

/// 0 in a new database.
pub(super) fn version(c: &Connection) -> Result<i64> {
    let row = "SELECT CAST(v AS INTEGER) FROM kv WHERE k = 'schema'";
    Ok(c.query_row(row, [], |r| r.get(0)).optional()?.unwrap_or_default())
}

/// Brings the database to this version's shape, but for [`rounds`]. An older one only by the host that serves it
/// ([`Store::take_over`]).
pub(super) fn bring_up(c: &Connection) -> Result<()> {
    migrate(c)?;
    drop_room_threads(c)?;
    ensure_ticket_level(c)?;
    maneki_mem::schema::migrate(c)?;
    index_chats(c)
}

/// Every index of `entries`, and the bots' one. Building one reads every chat, minutes on a slow disk, so an older
/// host's database gets those it lacks here, never in [`Store::open`].
fn index_chats(c: &Connection) -> Result<()> {
    let (recalled, waiting) = (super::entries::RECALLED, super::entries::WAITING_CARD);
    let (unread, content_rev) = (super::entries::UNREAD_MESSAGE, super::entries::CONTENT_REV);
    let thread_of = super::bots::THREAD_OF;
    // The last three serve what every bot event reads (`Store::badge`, `waiting_cards`, `thread_bots_of`): without
    // them each event reads the whole chat and every bot's threads (#1117).
    c.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS entries_rev ON entries(rev);
         CREATE INDEX IF NOT EXISTS entries_bot ON entries(bot_id, seq);
         CREATE INDEX IF NOT EXISTS entries_turn ON entries(bot_id, turn);
         CREATE INDEX IF NOT EXISTS entries_recalled ON entries({recalled}) WHERE {recalled} IS NOT NULL;
         CREATE INDEX IF NOT EXISTS entries_waiting ON entries(bot_id, seq) WHERE {waiting};
         DROP INDEX IF EXISTS entries_unread;
         CREATE INDEX IF NOT EXISTS entries_news ON entries(bot_id, {content_rev}) WHERE {unread};
         CREATE INDEX IF NOT EXISTS bots_thread_of ON bots({thread_of}) WHERE {thread_of} IS NOT NULL;"
    ))?;
    Ok(())
}

/// 22: the pages of two sides run in rounds, one page for each pair (see [`into_rounds`]). Answers the pages whose files
/// are with another one now. 23: what a round leaves behind is its record (see [`into_records`]). 24: a task takes
/// new words (see [`into_updates`]). 25: a thread is a home as a bot's chat is (see [`into_homes`]). 26: groups run in
/// rounds too (see [`into_groups`]).
pub(super) fn rounds(tx: &Transaction<'_>) -> Result<Vec<String>> {
    let moved = if version(tx)? < 22 { into_rounds::migrate(tx)? } else { Vec::new() };
    if version(tx)? < 24 {
        into_updates::questions(tx)?;
    }
    if version(tx)? < 25 {
        into_homes::questions(tx)?;
    }
    if version(tx)? < 23 {
        into_records::migrate(tx)?;
    }
    if version(tx)? < 24 {
        into_updates::migrate(tx)?;
    }
    if version(tx)? < 25 {
        into_homes::migrate(tx)?;
    }
    if version(tx)? < 26 {
        into_groups::migrate(tx)?;
    }
    Ok(moved)
}

fn migrate_3(c: &Connection) -> Result<()> {
    c.execute_batch(
        "BEGIN;
         DROP TABLE IF EXISTS devices;
         CREATE TABLE devices(
            key TEXT PRIMARY KEY, name TEXT NOT NULL, platform TEXT NOT NULL,
            source TEXT NOT NULL, grant_id TEXT, scopes TEXT NOT NULL,
            lease_until INTEGER, created_at INTEGER NOT NULL, last_seen_at INTEGER);
         CREATE TABLE IF NOT EXISTS push_tickets(
            ticket TEXT PRIMARY KEY, device_key TEXT NOT NULL, push_key TEXT, ctx TEXT, name TEXT,
            created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS activity_tickets(
            ticket TEXT PRIMARY KEY, bot_id TEXT NOT NULL, device_key TEXT NOT NULL, created_at INTEGER NOT NULL);
         INSERT INTO kv(k, v) VALUES('schema', '3') ON CONFLICT(k) DO UPDATE SET v = '3';
         COMMIT;",
    )?;
    Ok(())
}

fn migrate_4(c: &Connection) -> Result<()> {
    c.execute_batch(
        "BEGIN;
         ALTER TABLE entries ADD COLUMN thread_id TEXT;
         CREATE INDEX IF NOT EXISTS entries_thread ON entries(bot_id, thread_id, seq);
         DELETE FROM kv WHERE k GLOB 'context.*';
         INSERT INTO kv(k, v) VALUES('schema', '4') ON CONFLICT(k) DO UPDATE SET v = '4';
         COMMIT;",
    )?;
    Ok(())
}

/// Thread replies join their chat in time order. Each thread's first user reply quotes the message the thread was
/// on; a routine run's own reply stays in its trace, since its result is already in the chat, and the result shows
/// the run's trace. Thread sessions and read marks go (a routine run's session stays for its recovery). Rows whose
/// chat changes get new revs so synced clients pick them up, and keep their old one as `contentRev`. Thread trace
/// (thoughts, tool calls) keeps its rev: only the dropped column changed, and resending every run's trace would
/// flood each client's first catch-up.
fn migrate_5(c: &Connection) -> Result<()> {
    let tx = c.unchecked_transaction()?;
    let changed: Vec<String> = tx
        .prepare(
            "SELECT id FROM entries
             WHERE (thread_id IS NOT NULL AND (kind IN ('user', 'permission', 'notice')
                                               OR (kind = 'agent' AND json_extract(data, '$.final') = 1)))
               OR json_extract(data, '$.thread') IS NOT NULL OR id GLOB 'routine-result-*' ORDER BY seq",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute_batch(
        // Without it each subquery below scans the whole table, for every row it is asked about.
        "CREATE INDEX migrate5_thread ON entries(thread_id, turn, kind);
         UPDATE entries SET data = json_set(data, '$.final', json('false'))
           WHERE thread_id GLOB 'routine-*' AND kind = 'agent' AND json_extract(data, '$.final') = 1
             AND NOT EXISTS (SELECT 1 FROM entries u WHERE u.thread_id = entries.thread_id AND u.turn = entries.turn
                               AND u.kind = 'user');
         UPDATE entries SET turn = COALESCE((SELECT MIN(t.turn) FROM entries t
                                             WHERE t.thread_id = 'routine-' || substr(entries.id, 16) AND t.turn > 0), turn)
           WHERE id GLOB 'routine-result-*';
         UPDATE entries SET data = json_set(data, '$.replyTo', json((SELECT json_object(
               'id', r.id,
               'author', CASE WHEN r.kind = 'user' THEN 'user' ELSE COALESCE(json_extract(r.data, '$.author'), r.bot_id) END,
               -- `replies::quote`'s text: the message's, or its files' names.
               'text', substr(COALESCE(NULLIF(json_extract(r.data, '$.text'), ''),
                                       (SELECT group_concat(json_extract(a.value, '$.name'), ', ')
                                          FROM json_each(r.data, '$.attachments') a), ''), 1, 500))
             FROM entries r WHERE r.id = entries.thread_id)))
           WHERE kind = 'user' AND EXISTS (SELECT 1 FROM entries r WHERE r.id = entries.thread_id)
             AND seq = (SELECT MIN(f.seq) FROM entries f WHERE f.thread_id = entries.thread_id AND f.kind = 'user');
         UPDATE entries SET data = json_remove(data, '$.thread') WHERE json_extract(data, '$.thread') IS NOT NULL;
         DROP INDEX migrate5_thread;
         DROP INDEX IF EXISTS entries_thread;
         ALTER TABLE entries DROP COLUMN thread_id;
         DELETE FROM kv WHERE k GLOB 'read.*' OR (k GLOB 'lane.*' AND NOT k GLOB 'lane.session.*/routine-*');
         INSERT INTO kv(k, v) VALUES('schema', '5') ON CONFLICT(k) DO UPDATE SET v = '5';",
    )?;
    for id in changed {
        let rev = super::next_rev(&tx)?;
        // A message the user read stays read (`contentRev`, as for a bot's reaction).
        tx.execute(
            "UPDATE entries SET rev = ?2, data = CASE WHEN json_extract(data, '$.contentRev') IS NULL
               THEN json_set(data, '$.contentRev', rev) ELSE data END WHERE id = ?1",
            rusqlite::params![id, rev],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn migrate_6(c: &Connection) -> Result<()> {
    c.execute_batch(
        "BEGIN;
         DELETE FROM entries WHERE kind = 'notice' AND json_extract(data, '$.style') = 'divider';
         INSERT INTO kv(k, v) VALUES('schema', '6') ON CONFLICT(k) DO UPDATE SET v = '6';
         COMMIT;",
    )?;
    Ok(())
}

fn migrate_7(c: &Connection) -> Result<()> {
    let has: bool =
        c.query_row("SELECT count(*) > 0 FROM pragma_table_info('devices') WHERE name = 'account'", [], |r| r.get(0))?;
    if !has {
        c.execute_batch("ALTER TABLE devices ADD COLUMN account TEXT;")?;
    }
    c.execute_batch("INSERT INTO kv(k, v) VALUES('schema', '7') ON CONFLICT(k) DO UPDATE SET v = '7';")?;
    Ok(())
}

/// A bot's room thread in a group (`thread-room-`) became its group chat there (`chat::group::chats`), under a new id: the old rows go, with
/// their transcripts (the room's words are in the group's own) and turn counts. Each start checks, so it is cheap once
/// none are left.
fn drop_room_threads(c: &Connection) -> Result<()> {
    let old = "thread-room-";
    c.execute(&format!("DELETE FROM entries WHERE bot_id GLOB '{old}*'"), [])?;
    c.execute(&format!("DELETE FROM bots WHERE id GLOB '{old}*'"), [])?;
    c.execute(&format!("DELETE FROM kv WHERE k GLOB 'room.turns.{old}*' OR k GLOB 'group.work.notes.*'"), [])?;
    Ok(())
}

/// `push_tickets.level`: the notification level each phone registered (null: everything).
fn ensure_ticket_level(c: &Connection) -> Result<()> {
    let has: bool =
        c.query_row("SELECT count(*) > 0 FROM pragma_table_info('push_tickets') WHERE name = 'level'", [], |r| {
            r.get(0)
        })?;
    if !has {
        c.execute_batch("ALTER TABLE push_tickets ADD COLUMN level TEXT;")?;
    }
    Ok(())
}

fn ensure_no_account(c: &Connection) -> Result<()> {
    let has: bool =
        c.query_row("SELECT count(*) > 0 FROM pragma_table_info('devices') WHERE name = 'no_account'", [], |r| {
            r.get(0)
        })?;
    if !has {
        c.execute_batch("ALTER TABLE devices ADD COLUMN no_account INTEGER NOT NULL DEFAULT 0;")?;
    }
    Ok(())
}

/// The entries a thread put in its bot's chat (cards, files, artifacts) were marked `data.task = {id, title}` (the
/// session) and `data.item` (the piece of work). They become `data.thread` and `data.task`, as new ones are written,
/// so the host and every client read one shape. Revs stay: the schema number in `hello` makes a client fetch again.
/// A bot's stored config is renamed the same way (`taskOf`, `maxAgents`, `taskWorktrees` become `threadOf`,
/// `maxThreads`, `threadWorktrees`), so nothing reads the old names afterwards, `updateBot` included.
/// After step 9 only the workflow branch's databases can still hold one, and none in what a bot's steps are.
fn rename_threads(c: &Connection, version: i64) -> Result<()> {
    let rows = if version < 9 { "true" } else { SAID };
    c.execute_batch(&format!(
        "BEGIN;
         UPDATE entries SET data = json_remove(
             json_set(data, '$.thread', json_extract(data, '$.task'), '$.task', json_extract(data, '$.item')), '$.item')
           WHERE {rows} AND json_valid(data) AND json_type(data, '$.task') = 'object';
         UPDATE bots SET config = json_remove(json_set(config, '$.threadOf', json_extract(config, '$.taskOf')), '$.taskOf')
           WHERE json_valid(config) AND json_type(config, '$.taskOf') = 'text';
         UPDATE bots SET config = json_remove(json_set(config, '$.maxThreads', json_extract(config, '$.maxAgents')), '$.maxAgents')
           WHERE json_valid(config) AND json_type(config, '$.maxAgents') = 'integer';
         UPDATE bots SET config = json_remove(json_set(config, '$.threadWorktrees',
             json(CASE json_type(config, '$.taskWorktrees') WHEN 'false' THEN 'false' ELSE 'true' END)), '$.taskWorktrees')
           WHERE json_valid(config) AND json_type(config, '$.taskWorktrees') IN ('true', 'false');
         COMMIT;"
    ))?;
    Ok(())
}

/// A stored bot with no `maxThreads` at all read as 3 until no ceiling became the default; it is written down as 3 so
/// its limit doesn't change. A stored `null` (Unlimited) and any number stay as they are.
fn pin_threads(c: &Connection) -> Result<()> {
    c.execute_batch(
        "UPDATE bots SET config = json_set(config, '$.maxThreads', 3)
           WHERE json_valid(config) AND json_type(config, '$.maxThreads') IS NULL;",
    )?;
    Ok(())
}

/// The level of what two bots said was kept beside it: on the request (`data.request.level`), and for what a reply
/// brought in from elsewhere in a row of its own (`conversation.ceiling.<conversation>.<source>`). The strictest of them
/// is the conversation's floor here, which step 22 puts on each of its messages. What the peer itself may do isn't taken
/// over: the access rules say that at every turn.
fn floor_conversations(c: &Connection) -> Result<()> {
    use crate::access::{Level, stricter};
    use maneki_network::Access;
    let rows = |sql: &str, id: &str| -> Result<Vec<(String, String)>> {
        Ok(c.prepare(sql)?.query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    };
    let talks = rows(
        "SELECT id, COALESCE(json_extract(config, '$.conversation.peer.id'), '') FROM bots
           WHERE json_valid(config) AND json_type(config, '$.conversation') = 'object' AND id != ?1",
        "",
    )?;
    for (id, peer) in talks {
        // One it has already stays: this only makes it stricter.
        let mut kept = rows(
            "SELECT 'floor', json_extract(config, '$.conversation.floor') FROM bots
               WHERE id = ?1 AND json_type(config, '$.conversation.floor') = 'text'
             UNION ALL
             SELECT 'request', json_extract(data, '$.request.level') FROM entries
               WHERE bot_id = ?1 AND json_valid(data) AND json_type(data, '$.request.level') = 'text'",
            &id,
        )?;
        let prefix = format!("conversation.ceiling.{id}.");
        let brought = rows("SELECT k, v FROM kv WHERE substr(k, 1, length(?1)) = ?1", &prefix)?;
        kept.extend(brought.into_iter().filter(|(k, _)| k[prefix.len()..] != peer || peer.is_empty()));
        // A word this host doesn't know is Ask.
        let levels = kept.iter().map(|(_, word)| Level::parse(word).map_or(Access::Ask, Level::ceiling));
        let floor = levels.fold(Access::Allow, stricter);
        if floor.is_ceiling() {
            c.execute(
                "UPDATE bots SET config = json_set(config, '$.conversation.floor', ?1) WHERE id = ?2",
                [Level::of(floor).word(), &id],
            )?;
        }
    }
    Ok(())
}

/// A stored bot's `threadWorktrees` becomes `worktreeMode`: off stays off, on is side by side. Older apps still send
/// and read the bool (`hub::patch`, `hub::sync`), never the store.
fn worktree_modes(c: &Connection) -> Result<()> {
    c.execute_batch(
        "UPDATE bots SET config = json_remove(json_set(config, '$.worktreeMode',
             CASE json_type(config, '$.threadWorktrees') WHEN 'false' THEN 'off' ELSE 'sideBySide' END), '$.threadWorktrees')
           WHERE json_valid(config) AND json_type(config, '$.threadWorktrees') IN ('true', 'false');",
    )?;
    Ok(())
}

/// Slow down near usage limit (`slowNearLimit`) was on by default and is now off. The store wrote the default into every
/// bot's config, so a stored `true` can't tell the default from a choice: every bot goes off, and from here a stored
/// `true` is the user's own.
fn slow_near_limit_off(c: &Connection) -> Result<()> {
    c.execute_batch(
        "UPDATE bots SET config = json_set(config, '$.slowNearLimit', json('false'))
           WHERE json_valid(config) AND json_type(config, '$.slowNearLimit') = 'true';",
    )?;
    Ok(())
}

/// Codync's own Approvals setting (`permission`: `ask` or `auto`) is gone: the agent's mode alone says how a bot is
/// approved. A bot (or parked thread bot) or a thread's own setup (in its bot's box `work.<bot>`, the archive, or
/// what the last thread without a bot started on) that approved automatically in the agent's default mode takes
/// `approveAll`, which approves the same way ([`maneki_agent::modes::APPROVE`]); any other keeps its mode, which now
/// decides (Ask with Bypass permissions now works as Bypass permissions).
fn approvals_to_modes(c: &Connection) -> Result<()> {
    for table in ["bots", "parked_threads"] {
        c.execute(
            &format!(
                "UPDATE {table} SET config = json_remove(
                     CASE WHEN json_extract(config, '$.permission') = 'auto' AND COALESCE(json_type(config, '$.mode'), 'null') = 'null'
                          THEN json_set(config, '$.mode', ?1) ELSE config END, '$.permission')
                   WHERE json_valid(config) AND json_type(config, '$.permission') IS NOT NULL;"
            ),
            [maneki_agent::modes::APPROVE],
        )?;
    }
    each_setup(c, approval_to_mode)
}

/// Runs `change` on each thread's own setup: in its bot's box (`work.<bot>`, at `/setup/approval`), what the last thread
/// without a bot started on (`plain.lastThread`, at `/approval`) and the archive's, writing back the ones it changed.
fn each_setup(c: &Connection, change: impl Fn(&mut serde_json::Value, &str) -> bool) -> Result<()> {
    let rows = |sql: &str| -> Result<Vec<(String, String)>> {
        Ok(c.prepare(sql)?.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    };
    for (key, json) in rows("SELECT k, v FROM kv WHERE k LIKE 'work.%'")? {
        // A box that isn't JSON is left as it is: its reader skips it the same way.
        let Ok(serde_json::Value::Array(mut tasks)) = serde_json::from_str(&json) else { continue };
        // Every task's, not only up to the first that changed.
        let changed: Vec<bool> = tasks.iter_mut().map(|task| change(task, "/setup/approval")).collect();
        if changed.contains(&true) {
            c.execute("UPDATE kv SET v = ?1 WHERE k = ?2", [serde_json::Value::Array(tasks).to_string(), key])?;
        }
    }
    for (key, json) in rows("SELECT k, v FROM kv WHERE k = 'plain.lastThread'")? {
        let Ok(mut last) = serde_json::from_str(&json) else { continue };
        if change(&mut last, "/approval") {
            c.execute("UPDATE kv SET v = ?1 WHERE k = ?2", [last.to_string(), key])?;
        }
    }
    for (rowid, json) in rows("SELECT CAST(rowid AS TEXT), data FROM thread_archive")? {
        let Ok(mut task) = serde_json::from_str(&json) else { continue };
        if change(&mut task, "/setup/approval") {
            c.execute(
                "UPDATE thread_archive SET data = ?1 WHERE rowid = CAST(?2 AS INTEGER)",
                [task.to_string(), rowid],
            )?;
        }
    }
    Ok(())
}

/// The setup's approval at `pointer` in `value` without its `permission`, `auto` in the agent's default mode taking
/// `approveAll` (see [`approvals_to_modes`]); whether it had one.
fn approval_to_mode(value: &mut serde_json::Value, pointer: &str) -> bool {
    let Some(approval) = value.pointer_mut(pointer).and_then(serde_json::Value::as_object_mut) else { return false };
    let Some(permission) = approval.remove("permission") else { return false };
    if permission == "auto" && approval.get("mode").is_none_or(serde_json::Value::is_null) {
        approval.insert("mode".into(), maneki_agent::modes::APPROVE.into());
    }
    true
}

/// pi-acp lists pi's thinking levels as session modes, and Codync offered them under Permissions, so a bot (for itself
/// or its threads, or a thread's own setup) could save `high` as its mode: no other agent has it nor any to stand in
/// for it, so every turn on another agent failed (#1312). Such a mode goes, leaving the agent's default, which is
/// never freer than what the user picked; pi's kept model lists, which still offer them, go too and are read again.
fn thinking_levels_out(c: &Connection) -> Result<()> {
    let levels = serde_json::to_string(&maneki_agent::pi::THINKING_LEVELS)?;
    // A bot's own mode, and the one its threads work in with Thread settings on (`BotConfig::thread_mode`).
    for (table, field) in [("bots", "mode"), ("bots", "threadMode"), ("parked_threads", "mode")] {
        c.execute(
            &format!(
                "UPDATE {table} SET config = json_remove(config, '$.{field}')
                   WHERE json_valid(config) AND json_extract(config, '$.{field}') IN (SELECT value FROM json_each(?1));"
            ),
            [&levels],
        )?;
    }
    c.execute("DELETE FROM kv WHERE k GLOB 'models.pi/*'", [])?;
    each_setup(c, |value, pointer| {
        let Some(mode) = value.pointer_mut(&format!("{pointer}/mode")) else { return false };
        if !mode.as_str().is_some_and(|m| maneki_agent::pi::THINKING_LEVELS.contains(&m)) {
            return false;
        }
        *mode = serde_json::Value::Null;
        true
    })
}

fn migrate_10(c: &Connection) -> Result<()> {
    if table_exists(c, "workflows")? {
        return Ok(());
    }
    c.execute_batch(include_str!("schema_7.sql"))?;
    Ok(())
}

fn migrate_11(c: &Connection) -> Result<()> {
    if column_exists(c, "source")? {
        return Ok(());
    }
    c.execute_batch(include_str!("schema_8.sql"))?;
    Ok(())
}

fn migrate_12(c: &Connection) -> Result<()> {
    if column_exists(c, "owner_bot_id")? {
        return Ok(());
    }
    c.execute_batch(include_str!("schema_9.sql"))?;
    Ok(())
}

fn migrate_13(c: &Connection) -> Result<()> {
    if version_column(c, "source")? {
        return Ok(());
    }
    c.execute_batch(include_str!("schema_10.sql"))?;
    Ok(())
}

fn table_exists(c: &Connection, name: &str) -> Result<bool> {
    Ok(c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [name], |row| {
        row.get::<_, i64>(0)
    })? > 0)
}

fn column_exists(c: &Connection, column: &str) -> Result<bool> {
    table_column(c, "workflows", column)
}

fn version_column(c: &Connection, column: &str) -> Result<bool> {
    table_column(c, "workflow_versions", column)
}

fn table_column(c: &Connection, table: &str, column: &str) -> Result<bool> {
    let sql = if table == "workflows" {
        "SELECT name FROM pragma_table_info('workflows')"
    } else {
        "SELECT name FROM pragma_table_info('workflow_versions')"
    };
    let mut statement = c.prepare(sql)?;
    let names = statement.query_map([], |row| row.get::<_, String>(0))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let c = Connection::open(path)?;
        c.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA secure_delete=ON;
             CREATE TABLE IF NOT EXISTS kv(k TEXT PRIMARY KEY, v TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS bots(
                id TEXT PRIMARY KEY, rev INTEGER NOT NULL, deleted INTEGER NOT NULL DEFAULT 0,
                config TEXT NOT NULL, session_id TEXT, read_rev INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS entries(
                seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, bot_id TEXT NOT NULL,
                rev INTEGER NOT NULL, kind TEXT NOT NULL, turn INTEGER NOT NULL, data TEXT NOT NULL,
                created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);",
        )?;
        c.execute_batch(super::archive::TABLES)?;
        c.execute_batch(super::plans::TABLES)?;
        c.execute_batch(super::remote_activity::TABLES)?;
        c.execute_batch(super::actions::TABLES)?;
        c.execute_batch(super::durable::TABLES)?;
        c.execute_batch(super::rounds::TABLES)?;
        c.execute_batch(super::rounds::records::TABLES)?;
        // An older one waits for the host that will serve it: `maneki-host install` or `reset-token` may open it here
        // while the host before goes on writing it.
        if version(&c)? == 0 {
            bring_up(&c)?;
        }
        let secret_key = if path == Path::new(":memory:") {
            let mut key = vec![0; 32];
            getrandom::fill(&mut key).map_err(|_| anyhow::anyhow!("random key unavailable"))?;
            Some(zeroize::Zeroizing::new(key))
        } else {
            None
        };
        Ok(Self {
            icon_lock: tokio::sync::Mutex::new(()),
            db: Mutex::new(c),
            connector_lock: Mutex::new(()),
            secret_key: Mutex::new(secret_key),
            vault_unlock: std::sync::Arc::default(),
        })
    }
}
