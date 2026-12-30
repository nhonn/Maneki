//! Linear, with the user's own API key: the issue a thread works on (`chat::work::issue`), issue events that start
//! routines (`events`), issues to start a thread from (`browse`), and, once the user turns it on, moving a thread's
//! issue along with it. The host polls Linear, so nothing has to reach this computer from outside: no public webhook,
//! no Linear admin and no Codync account.

pub mod api;
mod browse;
mod events;
pub mod issue;
pub mod key;
mod watch;
mod writes;

pub use browse::{choices, for_thread, search, teams};
pub use watch::run;
pub use writes::{Step, comment_pull, move_to};

use crate::LockExt;
use crate::hub::Hub;
use crate::store::{Store, now_ms};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

const ACCOUNT: &str = "linear.account";
const SYNC: &str = "linear.sync";

/// Whose key it is and where, as Linear said when it was saved: shown without opening the vault.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub user: String,
    pub workspace: String,
    pub workspace_id: String,
}

/// What the host remembers of Linear while it runs.
#[derive(Default)]
pub struct Linear {
    /// Wakes the watch before its minute is over: a thread began, or its turn ended.
    wake: tokio::sync::Notify,
    /// Why Linear can't be read now; none while it can.
    problem: Mutex<Option<api::Problem>>,
    /// It refuses what the host writes: the user's key may only read.
    read_only: AtomicBool,
    /// Linear asked to be left alone until then (Unix ms).
    rest_until: Mutex<i64>,
    teams: Mutex<Option<browse::Teams>>,
    /// The vault was asked to open for the watch, once per run of the host.
    asked_vault: AtomicBool,
}

impl Linear {
    /// Something about a thread changed: its issue is looked at soon.
    pub fn poke(&self) {
        self.wake.notify_one();
    }

    /// Whether Linear took the last write for a thread; false once it refused one for good.
    pub fn wrote(&self, taken: bool) {
        self.read_only.store(!taken, Ordering::Relaxed);
    }

    fn problem(&self, sync: bool) -> Option<api::Problem> {
        let read_only = sync && self.read_only.load(Ordering::Relaxed);
        self.problem.locked().or(read_only.then_some(api::Problem::Refused))
    }
}

pub fn account(store: &Store) -> Option<Account> {
    store.kv_get_json(ACCOUNT)
}

/// Since when threads move their issues (Unix ms); none while the user has it off.
pub fn sync_since(store: &Store) -> Option<i64> {
    store.kv_get_json(SYNC)
}

/// `linearStatus`: what every client's settings show.
pub fn status(hub: &Hub) -> Value {
    let (account, sync) = (account(&hub.store), sync_since(&hub.store).is_some());
    json!({
        "connected": account.is_some(),
        "user": account.as_ref().map(|a| &a.user),
        "workspace": account.as_ref().map(|a| &a.workspace),
        "sync": sync,
        "problem": account.as_ref().and_then(|_| hub.linear.problem(sync)),
    })
}

/// `setLinearKey`: keeps `key` once Linear took it; an empty one signs out, and what was turned on goes off.
pub async fn set_key(hub: &Hub, key: &str) -> Result<Value> {
    let key = key.trim();
    if key.is_empty() {
        key::remove(&hub.store)?;
        for slot in [ACCOUNT, SYNC] {
            hub.store.kv_delete(slot)?;
        }
        events::forget(&hub.store)?;
        hub.linear.reset();
        return Ok(status(hub));
    }
    if key.len() > 500 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        bail!("This isn't a Linear API key.");
    }
    let found = api::who(key).await?;
    if account(&hub.store).is_some_and(|had| had.workspace_id != found.workspace_id) {
        // Another workspace: what was read of the last one says nothing about it.
        events::forget(&hub.store)?;
        hub.store.kv_delete(SYNC)?;
    }
    key::save(&hub.store, key)?;
    hub.store.kv_set_json(ACCOUNT, &found)?;
    hub.linear.reset();
    hub.linear.poke();
    Ok(status(hub))
}

/// `setLinearSync`: whether threads move their issues. Only what goes on from now on counts, so turning it on never
/// writes about work that was over before.
pub fn set_sync(hub: &Hub, on: bool) -> Result<Value> {
    if !on {
        hub.store.kv_delete(SYNC)?;
    } else if account(&hub.store).is_none() {
        bail!("Connect Linear in Settings first.");
    } else if sync_since(&hub.store).is_none() {
        hub.store.kv_set_json(SYNC, &now_ms())?;
        hub.linear.poke();
    }
    Ok(status(hub))
}

impl Linear {
    fn reset(&self) {
        *self.problem.locked() = None;
        self.wrote(true);
        *self.rest_until.locked() = 0;
        *self.teams.locked() = None;
    }
}
