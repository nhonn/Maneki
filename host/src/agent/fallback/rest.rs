//! How long an agent rests after it couldn't answer. Usage belongs to the agent's login, not to one bot, so a
//! rest is the computer's: once one bot finds Claude Code out of usage, every bot skips it until it resets. A usage
//! limit rests until the reset time the agent reported (`usage`); other failures rest longer each time in a row.
//! Kept in `kv` (`rest.<login>`, see `login`), so a host restart remembers them.
//!
//! One model's own limit (Claude Code's weekly Opus limit, or a limit of a model the chain has another step on the
//! login for) rests only that model on the login (`model`): its other models still answer. A login that fails again right after its rest ended rests at least twice as long as before,
//! so it doesn't flap (`flap`).

mod flap;
mod model;

pub use flap::{note_return, returning};
pub use model::{clear_model, clear_refused, model_key, model_resting, model_rests, record_model};

use super::{Reason, login};
use crate::store::Store;
use crate::usage::Usage;
use maneki_agent::models_chain::{self, Family};

use serde::{Deserialize, Serialize};

const MINUTE: i64 = 60_000;
/// Transient failures in a row rest 1, 5, 25, then 60 minutes.
const BACKOFF: [i64; 4] = [MINUTE, 5 * MINUTE, 25 * MINUTE, 60 * MINUTE];
/// A usage limit whose reset time isn't known: try again in an hour.
const UNKNOWN_RESET: i64 = 60 * MINUTE;
/// No credits: the user has to add some, so don't look again for a while.
const OUT_OF_CREDITS: i64 = 6 * 60 * MINUTE;
/// Signed out of an agent Codync signs in to: signing in ends it sooner (`fallback::signed_in`), so look again only
/// now and then (a sign-in outside Codync).
const SIGNED_OUT: i64 = 60 * MINUTE;
/// Signed out of one it can't sign in to (not in `backends::HARNESSES`), or the key of one of its providers refused:
/// only the user outside Codync helps, so look again soon.
const SIGNED_OUT_ELSEWHERE: i64 = 10 * MINUTE;
const NOT_STARTING: i64 = 5 * MINUTE;
/// How long before an outage was found its failures count as its own: the agents retry for minutes first.
const OUTAGE_LEAD: i64 = 30 * MINUTE;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Rest {
    pub until: i64,
    pub reason: Reason,
    /// Failures in a row, for the backoff.
    pub failures: u32,
    /// When it started; 0 for a rest saved before this was kept.
    #[serde(default)]
    pub since: i64,
    /// It failed again right after its last rest ended, so this one is at least twice that long.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flapped: bool,
}

const PREFIX: &str = "rest.";

fn key(login: &str) -> String {
    format!("{PREFIX}{login}")
}

/// Every login's last rest, over or not.
fn all(store: &Store) -> impl Iterator<Item = (String, Rest)> + '_ {
    store.kv_prefix(PREFIX).into_iter().filter_map(|k| {
        let login = k.strip_prefix(PREFIX)?;
        Some((login.to_owned(), saved(store, login)?))
    })
}

/// `login`'s last rest, over or not.
fn saved(store: &Store, login: &str) -> Option<Rest> {
    store.kv_get_json(&key(login))
}

/// `login`'s rest at `now`, while it lasts.
pub fn get(store: &Store, login: &str, now: i64) -> Option<Rest> {
    saved(store, login).filter(|rest| rest.until > now)
}

/// Records that `login` couldn't answer for `reason` at `now`. `resets_at`: when its usage limit resets, if it
/// said. A model the agent lacks is the bot's setup, not the agent's, so it doesn't rest the agent.
pub fn record(store: &Store, login: &str, reason: Reason, now: i64, resets_at: Option<i64>) -> Option<Rest> {
    let (wait, failures) = wait(saved(store, login), login, reason, now, resets_at)?;
    let (wait, flapped) = flap::lengthen(store, login, now, wait);
    let rest = Rest { until: now + wait, reason, failures, since: now, flapped };
    save(store, &key(login), &rest);
    Some(rest)
}

/// How long `login` (or one of its models) rests for `reason` at `now`, after `before`, its last rest; and its
/// failures in a row. `None` for a reason that doesn't rest it.
fn wait(before: Option<Rest>, login: &str, reason: Reason, now: i64, resets_at: Option<i64>) -> Option<(i64, u32)> {
    // An hour after its last rest ended, a failure starts the backoff over.
    let failures = before.filter(|r| now - r.until < BACKOFF[3]).map_or(0, |r| r.failures) + 1;
    let wait = match reason {
        Reason::ModelMissing | Reason::ModeMissing => return None,
        Reason::UsageLimit => resets_at.filter(|t| *t > now).map_or(UNKNOWN_RESET, |t| t - now),
        Reason::OutOfCredits => OUT_OF_CREDITS,
        Reason::SignedOut if maneki_agent::backends::harness(login::backend_of(login)).is_some() => SIGNED_OUT,
        Reason::SignedOut | Reason::ProviderAuth => SIGNED_OUT_ELSEWHERE,
        Reason::NotStarting => NOT_STARTING,
        Reason::RateLimited | Reason::Overloaded => BACKOFF[(failures as usize - 1).min(BACKOFF.len() - 1)],
    };
    Some((wait, failures))
}

fn save(store: &Store, key: &str, value: &impl Serialize) {
    if let Err(error) = store.kv_set_json(key, value) {
        tracing::warn!(key, error = format!("{error:#}"), "couldn't record the agent's rest");
    }
}

/// Usage-limit rests whose login's windows (`usage`, just read) now give a reset time other than their own end take
/// it, so a rest guessed at an hour (no reset known when it began) ends when the limit really resets. The logins whose
/// rest changed.
pub fn retime(store: &Store, usage: &Usage, now: i64) -> Vec<String> {
    let mut changed = Vec::new();
    for (login, mut rest) in all(store).filter(|(_, r)| r.until > now && r.reason == Reason::UsageLimit) {
        let Some(resets) = reset_time(usage, login::backend_of(&login), login::login_profile(&login), None, now) else {
            continue;
        };
        if resets != rest.until {
            rest.until = resets;
            save(store, &key(&login), &rest);
            changed.push(login);
        }
    }
    changed
}

/// The logins whose rest (theirs, or one of their models') ended after `after` and by `now`.
pub fn ended_between(store: &Store, after: i64, now: i64) -> Vec<String> {
    let ended = |r: &Rest| r.until > after && r.until <= now;
    let own = all(store).filter(|(_, r)| ended(r)).map(|(login, _)| login);
    let models = model::all(store).into_iter().filter(|(_, r)| ended(r)).map(|(login, _)| login);
    let mut logins: Vec<String> = own.chain(models).collect();
    logins.sort();
    logins.dedup();
    logins
}

/// When the usage limit of `backend`'s login (`login_profile`'s, or the default one's) resets, from the windows it
/// last reported (`usage`): the latest reset of a window that is used up. Only the whole login's windows count, and
/// `family`'s own one (the model the login would run): another model's weekly limit doesn't hold the login back.
/// `None` when none is, or none said when.
pub fn reset_time(
    usage: &Usage,
    backend: &str,
    login_profile: Option<&str>,
    family: Option<Family>,
    now: i64,
) -> Option<i64> {
    let windows = usage.windows(backend, login_profile)?;
    let own = family.and_then(Family::scoped_window);
    let holds = |id: &str| !models_chain::is_scoped(id) || Some(id) == own;
    windows.iter().filter(|w| w.percent >= 99.5 && holds(&w.id)).filter_map(|w| w.resets_at).filter(|t| *t > now).max()
}

/// Agent `backend`'s accounts on one login (`login_profile`'s, or the computer's own, which a command of its own
/// runs on too) whose last rest was for being signed out.
pub fn signed_out(store: &Store, backend: &str, login_profile: Option<&str>) -> Vec<String> {
    // The prefix also finds agents whose name starts with `backend`'s.
    store
        .kv_prefix(&key(backend))
        .iter()
        .filter_map(|k| k.strip_prefix(PREFIX))
        .filter(|a| login::backend_of(a) == backend && login::login_profile(a) == login_profile)
        .filter(|a| saved(store, a).is_some_and(|r| r.reason == Reason::SignedOut))
        .map(str::to_owned)
        .collect()
}

/// The network, down since `since`, is back: the rests it caused end (an overload or a start failure from about then;
/// a network failure reads as either). The logins whose rest ended.
pub fn end_outage(store: &Store, since: i64) -> Vec<String> {
    let now = crate::store::now_ms();
    // A signed-out rest stays: a sign-in ends it (`signed_in`).
    let caused =
        |r: &Rest| r.reason.may_be_network() && r.reason != Reason::SignedOut && r.since >= since - OUTAGE_LEAD;
    let logins: Vec<String> = all(store).filter(|(_, r)| r.until > now && caused(r)).map(|(login, _)| login).collect();
    logins.into_iter().filter(|login| clear(store, login)).collect()
}

/// The agent answered (or the user asked for it again): its rest and backoff are over. Whether it was resting.
pub fn clear(store: &Store, login: &str) -> bool {
    if store.kv_get(&key(login)).is_none() {
        return false;
    }
    if let Err(error) = store.kv_delete(&key(login)) {
        tracing::warn!(login, error = format!("{error:#}"), "couldn't clear the agent's rest");
    }
    true
}
