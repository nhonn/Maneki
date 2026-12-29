//! Plan threads' plans (`chat::plan`): one row per save, keyed by the plan thread (one thread per plan task), so the
//! plan goes with its thread when the thread is deleted (`Store::delete_bot`).

use super::Store;
use crate::LockExt;
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

/// The table, made with the others (`Store::open`).
pub(super) const TABLES: &str = "CREATE TABLE IF NOT EXISTS plans(
        thread TEXT NOT NULL, version INTEGER NOT NULL, title TEXT NOT NULL, text TEXT NOT NULL,
        saved_at INTEGER NOT NULL, PRIMARY KEY(thread, version));";

/// One saved version of a plan.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub version: i64,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    pub saved_at: i64,
}

fn plan(row: &rusqlite::Row<'_>) -> rusqlite::Result<Plan> {
    Ok(Plan { version: row.get(0)?, title: row.get(1)?, text: row.get(2)?, saved_at: row.get(3)? })
}

impl Store {
    /// Saves `text` as `thread`'s next plan version and answers it.
    pub fn save_plan(&self, thread: &str, title: &str, text: &str, saved_at: i64) -> Result<Plan> {
        let mut c = self.db.locked();
        let tx = c.transaction()?;
        let last: i64 =
            tx.query_row("SELECT COALESCE(MAX(version), 0) FROM plans WHERE thread = ?1", [thread], |r| r.get(0))?;
        let version = last + 1;
        tx.execute(
            "INSERT INTO plans(thread, version, title, text, saved_at) VALUES(?1, ?2, ?3, ?4, ?5)",
            params![thread, version, title, text, saved_at],
        )?;
        tx.commit()?;
        Ok(Plan { version, title: title.to_owned(), text: text.to_owned(), saved_at })
    }

    /// `thread`'s plan at `version`, else its latest; none before its first save.
    pub fn plan(&self, thread: &str, version: Option<i64>) -> Result<Option<Plan>> {
        let c = self.db.locked();
        let sql = "SELECT version, title, text, saved_at FROM plans WHERE thread = ?1 AND (?2 IS NULL OR version = ?2)
             ORDER BY version DESC LIMIT 1";
        Ok(c.query_row(sql, params![thread, version], plan).optional()?)
    }

    /// Every version of `thread`'s plan without its text, newest first.
    pub fn plan_versions(&self, thread: &str) -> Result<Vec<Plan>> {
        let c = self.db.locked();
        let mut st =
            c.prepare("SELECT version, title, '', saved_at FROM plans WHERE thread = ?1 ORDER BY version DESC")?;
        Ok(st.query_map([thread], plan)?.collect::<rusqlite::Result<_>>()?)
    }
}
