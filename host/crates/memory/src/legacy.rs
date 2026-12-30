//! The memory entries Codync kept before memory became files (2.18 to 2.20): read once to move them into each
//! layer's `MEMORY.md`, then dropped.

use rusqlite::{Connection, OptionalExtension};

use crate::files::{Fact, parse_author};
use crate::store;

/// An old entry, as a fact of the layer it was in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// `None` for the shared layer.
    pub bot: Option<String>,
    /// Archived entries were out of the opening, still searchable.
    pub active: bool,
    pub fact: Fact,
}

/// The old entries, in the order the opening took them (pinned first, then the newest); `None` once they moved.
/// An entry a newer one replaced stays out: it is no longer true.
pub fn entries(conn: &Connection) -> store::Result<Option<Vec<Entry>>> {
    let exists = conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'memory_entries'", [], |_| Ok(()))
        .optional()?
        .is_some();
    if !exists {
        return Ok(None);
    }
    let mut stmt = conn.prepare(
        "SELECT bot, state, text, author, author_bot, evidence, created_at FROM memory_entries
         WHERE superseded_by IS NULL OR state = 'active'
         ORDER BY pinned DESC, updated_at DESC, id DESC",
    )?;
    let rows = stmt.query_map([], |row| {
        let evidence: String = row.get(5)?;
        Ok(Entry {
            bot: row.get(0)?,
            active: row.get::<_, String>(1)? == "active",
            fact: Fact {
                text: row.get(2)?,
                author: parse_author(&row.get::<_, String>(3)?),
                author_bot: row.get(4)?,
                message: evidence.split(',').find(|id| !id.is_empty()).map(str::to_owned),
                at: row.get(6)?,
            },
        })
    })?;
    Ok(Some(rows.collect::<rusqlite::Result<_>>()?))
}

/// After the entries moved: old dream runs keep the lines they added and took out, then the entries' tables go.
pub fn finish(conn: &Connection) -> store::Result<()> {
    conn.execute_batch(
        "INSERT INTO memory_dream_lines (dream, change, text)
            SELECT c.dream, CASE c.change WHEN 'added' THEN 'added' ELSE 'removed' END, e.text
            FROM memory_dream_changes c JOIN memory_entries e ON e.id = c.entry ORDER BY c.rowid;
         DROP TABLE memory_dream_changes;
         DROP TABLE memory_entries;",
    )?;
    Ok(())
}
