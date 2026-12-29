//! A thread's header ring (`work[].plan`): how much of its plan the account it runs on has used, in the window
//! [`crate::usage::Ring`] picks. The ring follows the usage readings, which land apart from the box: when one changes a
//! ring a bot's rows last carried, that bot's `work` goes out again; a reading that changes no ring sends nothing.

use crate::LockExt;
use crate::agent::login_profiles::Login;
use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use crate::usage::{Ring, Usage};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

/// Whose plan a ring reads: the login a thread runs on and its model (empty: its agent's default), which picks a
/// model's own weekly window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub login: Login,
    pub model: String,
}

impl Key {
    /// What `cfg` runs on: its login ([`Login::of`]) and its model.
    pub fn of(store: &Store, cfg: &BotConfig) -> Self {
        Self { login: Login::of(store, cfg), model: cfg.model.clone().unwrap_or_default() }
    }

    /// Its ring in `usage`, now; none without a reading of its plan.
    fn ring_in(&self, usage: &Usage) -> Option<Ring> {
        usage.ring(&self.login.backend, self.login.profile.as_deref(), &self.model, crate::store::now_ms())
    }
}

/// The rings of the plans `keys` (each a task of `bot`'s and whose plan its row reads) read now, one each (none
/// without a reading). Which plan each row reads is noted, so [`broadcast`] knows whose ring a row it sends carries;
/// a read that sends nothing (an API answer, a thread list) notes no ring as sent.
pub fn read(hub: &Hub, bot: &str, keys: Vec<(String, Key)>) -> Vec<Option<Ring>> {
    let rings = {
        let usage = hub.usage.locked();
        keys.iter().map(|(_, key)| key.ring_in(&usage)).collect()
    };
    hub.work.rings.read(bot, keys);
    rings
}

/// The rings of a bot's `work` rows as they went out, each with whose plan it read.
pub type Sent = Vec<(Key, Option<Ring>)>;

/// Per bot, whose plan each of its rows reads, and the rings its `work` last went out with.
#[derive(Default)]
pub struct Rings {
    /// Bot → task → whose plan its row reads.
    keys: Mutex<HashMap<String, HashMap<String, Key>>>,
    /// Bot → the rings its last broadcast `work` carried.
    sent: Mutex<HashMap<String, Sent>>,
}

impl Rings {
    fn read(&self, bot: &str, keys: Vec<(String, Key)>) {
        let mut all = self.keys.locked();
        if keys.is_empty() {
            all.remove(bot);
        } else {
            all.insert(bot.to_owned(), keys.into_iter().collect());
        }
    }

    /// `bot` is gone: no reading sends its `work` again.
    pub fn forget(&self, bot: &str) {
        self.keys.locked().remove(bot);
        self.sent.locked().remove(bot);
    }

    /// The bots one of whose rings reads otherwise in `usage` now.
    fn moved(&self, usage: &Usage) -> Vec<String> {
        let moved = |rings: &Sent| rings.iter().any(|(key, was)| key.ring_in(usage) != *was);
        self.sent.locked().iter().filter(|(_, rings)| moved(rings)).map(|(bot, _)| bot.clone()).collect()
    }
}

/// `bot`'s `work` went out as `work` (its rows, each with the ring it carried): noted as sent under the usage lock.
/// Whether a reading landed since those rings were read, which sends it again.
pub fn broadcast(hub: &Hub, bot: &str, work: &Value) -> bool {
    let keys = hub.work.rings.keys.locked().get(bot).cloned().unwrap_or_default();
    let sent: Sent = work
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let key = keys.get(row["id"].as_str()?)?.clone();
            Some((key, serde_json::from_value(row["plan"].clone()).ok()))
        })
        .collect();
    let usage = hub.usage.locked();
    let behind = sent.iter().any(|(key, was)| key.ring_in(&usage) != *was);
    let mut all = hub.work.rings.sent.locked();
    if sent.is_empty() {
        all.remove(bot);
    } else {
        all.insert(bot.to_owned(), sent);
    }
    behind
}

/// Each bot one of whose rings now reads otherwise sends its `work` again: after the usage changed, and on each poll,
/// since a window that resets drops out of its ring with no new reading. `usage` is the locked usage, compared while
/// still held so a `work` sent after the change can't hide it; it is released before the bots go out.
pub fn resend_moved(hub: &Hub, usage: MutexGuard<'_, Usage>) {
    let moved = hub.work.rings.moved(&usage);
    drop(usage);
    for bot in moved {
        hub.emit_bot(&bot);
    }
}
