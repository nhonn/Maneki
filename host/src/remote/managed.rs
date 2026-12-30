//! Codync Cloud: a cloud computer Codync runs for its user (docs/plans/codync-cloud.md).
//!
//! It sleeps while nobody needs it: the host decides it is idle and asks the cloud to stop the machine, naming
//! when to wake it (its next routine). The relay wakes it earlier when a device connects or a mailbox message or
//! routine webhook arrives. From the request on, the relay counts this host as asleep; a machine resumed with its
//! memory brings the same process back, which then reconnects so the relay counts it awake again.
//!
//! Its updates come from the cloud, not from the host's own automatic updater: an order in the cloud state (an
//! app needs a newer host, or an emergency floor) is installed at once; before sleeping, the cloud may name a
//! newer release every device of the account can use, installed instead of sleeping. Its owner can still install
//! the latest release from any device (`installHostUpdate`), like on any computer.

use crate::LockExt;
use crate::analytics::{self, SleepOutcome};
use crate::hub::Hub;
use crate::remote::cloud::{self, CloudError};
use crate::store::Store;
use crate::update;
use anyhow::{Result, bail};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

mod keeper_checks;
pub use keeper_checks::on_start;

/// Store key: this host is a cloud computer Codync runs (set from its claim ticket).
const MANAGED: &str = "cloud_managed";
/// Store key: the name its user gave it in the cloud (`set_name`).
const NAME_KEY: &str = "cloud_name";
const NAME: &str = "Codync Cloud";
/// Store key: the name the user gave a computer of their own (`rename`); empty or unset, its hostname.
const OWN_NAME_KEY: &str = "computer_name";
/// The longest name the cloud takes, in UTF-16 units as it counts them.
const NAME_LIMIT: usize = 64;
/// No device, turn, run or setup terminal for this long.
const IDLE: Duration = Duration::from_mins(10);
/// Awake at least this long after starting, so a wake always gets its work done.
const MIN_AWAKE: Duration = Duration::from_mins(2);
/// A routine due sooner than this keeps the computer awake.
const ROUTINE_LEAD_MS: i64 = 5 * 60_000;
/// Wake this long before a routine is due.
const WAKE_EARLY_MS: i64 = 60_000;
const TICK: Duration = Duration::from_secs(30);
/// While asleep, how often this process (if it still runs) asks the cloud whether the machine was woken.
const AWAKE_POLL: Duration = Duration::from_secs(3);

pub fn is_managed(store: &Store) -> bool {
    store.kv_get(MANAGED).as_deref() == Some("1")
}

pub fn set_managed(store: &Store) -> Result<()> {
    store.kv_set(MANAGED, "1")
}

/// The name every app shows for this computer: the one its user gave it, else its hostname (a cloud computer's machine
/// gets another hostname on each wake, so it is Codync Cloud until named).
pub fn computer_name(store: &Store) -> String {
    let named = |key| store.kv_get(key).filter(|n| !n.trim().is_empty());
    if !is_managed(store) {
        return named(OWN_NAME_KEY).unwrap_or_else(crate::service::host_name);
    }
    named(NAME_KEY).unwrap_or_else(|| NAME.into())
}

/// `setComputerName`: the user's name for a computer of their own (a cloud computer is named in Codync Cloud); empty,
/// its hostname again. Apps connected now hear it as a `name` event, the others in their next `hello`; the account's
/// computer list once the cloud hears it again (`register`).
pub fn rename(hub: &Arc<Hub>, name: &str) -> Result<()> {
    if is_managed(&hub.store) {
        bail!("A cloud computer is renamed in Codync Cloud.");
    }
    let name = name.trim();
    let mut units = 0;
    let end = name.char_indices().find(|&(_, c)| {
        units += c.len_utf16();
        units > NAME_LIMIT
    });
    let name = end.map_or(name, |(i, _)| name[..i].trim_end());
    hub.store.kv_set(OWN_NAME_KEY, name)?;
    let _ = hub.events.send(json!({"type": "name", "name": computer_name(&hub.store)}));
    let hub = Arc::clone(hub);
    tokio::spawn(async move { cloud::register_again(&hub).await });
    Ok(())
}

/// The cloud's name for this cloud computer (its state's `name`): apps connected now hear it as a `name` event, the
/// others in their next `hello`.
pub fn set_name(hub: &Hub, name: &str) -> Result<()> {
    if !is_managed(&hub.store) || hub.store.kv_get(NAME_KEY).as_deref() == Some(name) {
        return Ok(());
    }
    hub.store.kv_set(NAME_KEY, name)?;
    let _ = hub.events.send(json!({"type": "name", "name": name}));
    Ok(())
}

/// What every app draws this computer as.
pub async fn computer_device(store: &Store) -> Result<crate::service::Device> {
    if is_managed(store) {
        return Ok(crate::service::Device::Cloud);
    }
    Ok(tokio::task::spawn_blocking(crate::service::device).await?)
}

/// `CODYNC_SLEEP_IDLE_SECS` shortens the idle time for end-to-end tests.
fn idle_time() -> Duration {
    std::env::var("CODYNC_SLEEP_IDLE_SECS").ok().and_then(|s| s.parse().ok()).map_or(IDLE, Duration::from_secs)
}

fn in_use(hub: &Hub) -> bool {
    hub.busy() || hub.phone_clients.load(Ordering::Relaxed) > 0 || !hub.connected.locked().is_empty()
}

/// A release the cloud wants this host on. `force` interrupts working bots (their sessions resume).
#[derive(Deserialize, Debug, PartialEq, Eq)]
pub struct UpdateOrder {
    pub version: String,
    #[serde(default)]
    pub force: bool,
}

/// Installs `order` when it is newer than this host; an update already starting is left alone.
pub fn update_to(hub: &Hub, order: UpdateOrder) {
    if !newer(&order.version, env!("CARGO_PKG_VERSION")) {
        return;
    }
    if let Err(e) = update::require_updates() {
        tracing::warn!(version = order.version, error = format!("{e:#}"), "ignoring the cloud's update");
        return;
    }
    tracing::info!(version = order.version, force = order.force, "the cloud asked for a newer host; updating");
    let port = hub.port;
    tokio::task::spawn_blocking(move || {
        if let Err(e) = update::spawn_worker(port, order.force, Some(&order.version), update::Trigger::Cloud) {
            tracing::warn!(error = format!("{e:#}"), "couldn't start the update the cloud asked for");
        }
    });
}

fn newer(version: &str, than: &str) -> bool {
    matches!((semver::Version::parse(version), semver::Version::parse(than)), (Ok(v), Ok(t)) if v > t)
}

/// Background task: on a cloud computer, asks to sleep once it has been idle long enough.
pub async fn sleep_loop(hub: Arc<Hub>) {
    sleep_when_idle_for(hub, idle_time()).await;
}

async fn sleep_when_idle_for(hub: Arc<Hub>, idle: Duration) {
    let started = Instant::now();
    let mut active = Instant::now();
    // The release this process last asked the updater for. Still running here when the cloud names it again, that
    // try failed: the next request declines it once, so the computer sleeps instead of asking every few minutes
    // for weeks, and tries again after its next wake.
    let mut tried: Option<String> = None;
    loop {
        tokio::time::sleep(TICK.min(idle / 2)).await;
        let (running, next) = hub.routines.sleep_window();
        if !is_managed(&hub.store) || in_use(&hub) || running {
            active = Instant::now();
            continue;
        }
        let status = hub.cloud.status();
        if started.elapsed() < MIN_AWAKE.min(idle) || active.elapsed() < idle || !status.registered || !status.connected
        {
            continue;
        }
        if routine_soon(next, crate::store::now_ms()) {
            continue;
        }
        let wake_at = next.map(|t| t - WAKE_EARLY_MS);
        let mut answer = request(&hub, wake_at, None).await;
        let mut outcome = sleep_outcome(&answer);
        if let Ok(Some(order)) = &answer
            && failed_before(
                tried.as_deref(),
                order,
                tokio::task::spawn_blocking(update::running).await.unwrap_or(true),
            )
        {
            tracing::warn!(version = order.version, "the cloud's update didn't install; sleeping without it this time");
            answer = request(&hub, wake_at, Some(&order.version)).await;
            outcome = match sleep_outcome(&answer) {
                SleepOutcome::Asleep => SleepOutcome::Declined,
                other => other,
            };
        }
        analytics::cloud_sleep_asked(&hub, outcome, wake_at.is_some());
        remember_order(&mut tried, &answer);
        match answer {
            Ok(Some(order)) => {
                update_to(&hub, order);
                active = Instant::now();
            }
            Ok(None) => {
                tracing::info!(wake_at, "asked the cloud to put this computer to sleep");
                // The machine stops within seconds: what's queued goes now or never.
                analytics::flush_now(&hub).await;
                wait_for_wake(&hub, idle).await;
                active = Instant::now();
            }
            Err(_) if outcome == SleepOutcome::InUse => {
                tracing::debug!("a device is connected; staying awake");
                active = Instant::now();
            }
            Err(e) => {
                tracing::warn!(error = format!("{e:#}"), "couldn't ask the cloud to put this computer to sleep");
                if outcome == SleepOutcome::Unanswered {
                    wait_for_wake(&hub, idle).await;
                    active = Instant::now();
                }
            }
        }
    }
}

/// Whether the machine may have been stopped though the sleep request failed: a provider that stops it at once (boxd)
/// freezes this process before the cloud's answer arrives, and on waking the request it left open just breaks. The
/// relay counts this host as asleep all the same, so it has to reconnect. Only a refusal says nothing was stopped.
fn may_have_slept(e: &anyhow::Error) -> bool {
    e.downcast_ref::<CloudError>().is_none_or(|refused| refused.status >= 500)
}

/// Runs while the machine is stopping, and again right after a resume that kept this process. Once the cloud
/// has started the machine again (or the stop never happened and something woke it), reconnects to the relay.
/// Gives up after `limit`, when the loop may ask to sleep again.
async fn wait_for_wake(hub: &Hub, limit: Duration) {
    let since = Instant::now();
    while since.elapsed() < limit {
        tokio::time::sleep(AWAKE_POLL).await;
        match state(hub).await {
            Ok(Some(state)) if !matches!(state.as_str(), "stopping" | "stopped") => {
                tracing::info!(state, "the machine is awake again; reconnecting to the relay");
                hub.cloud.config.send_modify(|v| *v += 1);
                return;
            }
            Ok(_) => {}
            Err(e) => tracing::debug!(error = format!("{e:#}"), "couldn't ask the cloud whether the machine was woken"),
        }
    }
}

/// A routine due this soon keeps the computer awake.
fn routine_soon(next: Option<i64>, now: i64) -> bool {
    next.is_some_and(|t| t - now < ROUTINE_LEAD_MS)
}

/// `GET /v1/host/sleep`: this cloud machine's state as the cloud last saw it.
async fn state(hub: &Hub) -> Result<Option<String>> {
    let base = cloud::codync_url(hub)?;
    let v = cloud::call(hub, &base, Method::GET, "/v1/host/sleep", None).await?;
    Ok(v["state"].as_str().map(str::to_owned))
}

/// `POST /v1/host/sleep`: the cloud refuses with `conflict` while a device is connected, and answers with an
/// update to install instead when a newer release suits every device of the account.
/// `decline`: the release the cloud named last time, whose install failed here, so the cloud sleeps the computer
/// instead of naming it again.
async fn request(hub: &Hub, wake_at: Option<i64>, decline: Option<&str>) -> Result<Option<UpdateOrder>> {
    let base = cloud::codync_url(hub)?;
    let (_turn, analytics) = switch_turn(hub).await;
    let body = sleep_body(wake_at, analytics, decline);
    let v = cloud::call(hub, &base, Method::POST, "/v1/host/sleep", Some(&body)).await?;
    Ok(serde_json::from_value(v["update"].clone()).ok())
}

/// Every write of the analytics switch to the cloud (`share_analytics`, the sleep request) waits its turn here, reads
/// the switch only once it has it and keeps it until the cloud answers: a quick on → off can't end with an earlier "on"
/// landing last. A switch turned during a sleep request goes out once the cloud has answered, racing the machine's stop;
/// on a resume without memory it waits for the next sleep request.
async fn switch_turn(hub: &Hub) -> (tokio::sync::MutexGuard<'static, ()>, bool) {
    static SWITCH_WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let turn = SWITCH_WRITES.lock().await;
    (turn, hub.analytics.state())
}

/// A sleep request also says the owner's analytics switch, `analytics`: the cloud reports this computer's wakes only
/// while it is on (it hears a change at once too, `share_analytics`).
fn sleep_body(wake_at: Option<i64>, analytics: bool, decline: Option<&str>) -> Value {
    let mut body = json!({ "wakeAt": wake_at, "analytics": analytics });
    if let Some(version) = decline {
        body["declineUpdate"] = json!(version);
    }
    body
}

/// Keep declining a failed release until the cloud accepts sleep or proposes another release.
fn remember_order(tried: &mut Option<String>, answer: &Result<Option<UpdateOrder>>) {
    if let Ok(order) = answer {
        *tried = order.as_ref().map(|o| o.version.clone());
    }
}

/// Whether the cloud named `order` again after this process asked the updater for it (`tried`) and no update is
/// running now: the host still runs its old version, so that install failed.
fn failed_before(tried: Option<&str>, order: &UpdateOrder, running: bool) -> bool {
    tried == Some(order.version.as_str()) && !running
}

/// `POST /v1/host/analytics`: on a cloud computer, the cloud hears the owner's analytics switch as soon as it turns, so
/// a switch turned off stops its reports of this computer's wakes right away. Unreachable, it hears it with the next
/// sleep request.
pub fn share_analytics(hub: &Arc<Hub>) {
    if !is_managed(&hub.store) {
        return;
    }
    let hub = Arc::clone(hub);
    tokio::spawn(async move {
        let sent = async {
            let (_turn, analytics) = switch_turn(&hub).await;
            let body = json!({ "analytics": analytics });
            cloud::call(&hub, &cloud::codync_url(&hub)?, Method::POST, "/v1/host/analytics", Some(&body)).await
        };
        if let Err(e) = sent.await {
            tracing::warn!(error = format!("{e:#}"), "couldn't tell the cloud the analytics switch turned");
        }
    });
}

/// What came of asking to sleep (`cloud_sleep_asked`).
fn sleep_outcome(answer: &Result<Option<UpdateOrder>>) -> SleepOutcome {
    match answer {
        Ok(None) => SleepOutcome::Asleep,
        Ok(Some(_)) => SleepOutcome::Update,
        Err(e) if e.downcast_ref::<CloudError>().is_some_and(|c| c.code == "conflict") => SleepOutcome::InUse,
        Err(e) if may_have_slept(e) => SleepOutcome::Unanswered,
        Err(_) => SleepOutcome::Failed,
    }
}
