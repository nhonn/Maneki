//! Step 26: groups run in rounds as every page does (docs/features/groups-and-replies.md). In one transaction, once the
//! host before stopped (`Store::take_over`):
//!
//! - a message that asks somebody something lists whom it asks, each with how it stands;
//! - how many turns a member's chat in a group had taken goes: its session is new with each round.

use super::SAID;
use anyhow::Result;
use rusqlite::Transaction;

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute(
        &format!(
            "UPDATE entries SET data = json_set(data, '$.request.to', json_array(json_patch(
                 json_object('id', json_extract(data, '$.request.to'), 'state', json_extract(data, '$.request.state')),
                 json_object('detail', json_extract(data, '$.request.detail')))))
             WHERE {SAID} AND json_valid(data) AND json_type(data, '$.request.to') = 'text'
               AND json_type(data, '$.request.from') = 'text'"
        ),
        [],
    )?;
    tx.execute("DELETE FROM kv WHERE k GLOB 'group.chat.turns.*'", [])?;
    tx.execute("INSERT INTO kv(k, v) VALUES('schema', '26') ON CONFLICT(k) DO UPDATE SET v = '26'", [])?;
    Ok(())
}
