//! Subscription usage: which agents' plan limits this computer reads, when, and what the apps get.
//!
//! Each agent's reader is in the agent crate (`maneki_agent::usage`): its CLI's own report, its server's account API,
//! or its files here (Cursor's saved login reads Cursor's own service, the only provider request). The host adds
//! Claude's status line and the ACP rate-limit event ([`claude`]), chooses which agents are read and shown
//! ([`services`]), lands each reading on its login, and reports failures ([`reading`]).

mod claude;
mod reading;
mod ring;
mod services;

pub use claude::{ingest_claude_rate_limit, ingest_statusline};
pub use maneki_agent::usage::Window;
pub use ring::Ring;
pub use services::{bots_changed, login_profiles_changed, set_order, set_shown};

use crate::LockExt;
use crate::hub::Hub;
use futures::future::BoxFuture;
use futures::stream::{FuturesUnordered, StreamExt};
use maneki_agent::usage::{self, Outcome};
use serde::Serialize;
use services::ProfileRead;
use services::{Reader, Service};
use std::sync::Arc;
use std::time::Duration;

const POLL_EVERY: Duration = Duration::from_mins(5);
/// How long a forced refresh holds up whoever asked. A slower reader lands through `usage` events.
const REFRESH_WAIT: Duration = Duration::from_mins(1);
/// While the agent's checks fail (offline, the API unreachable), a reading older than this says nothing about now.
/// Checks that succeed keep their reading however old: a reader that reads seldom (Copilot's, every 30 minutes)
/// or only on a turn (Claude's status line) still knows, and a window that reset since no longer counts.
const STALE_AFTER_MS: i64 = 30 * 60 * 1000;

/// Whether `cfg`'s background work (dreaming, the lead's check-ins, the watchdog waking it for its threads) waits:
/// only when the bot has that brake on (`limits.backgroundNearLimit`, off by default) and its plan is past the
/// brake's percent ([`above`]).
pub fn background_waits(hub: &Hub, cfg: &crate::store::BotConfig) -> bool {
    cfg.limits.cap(crate::store::LimitKey::BackgroundNearLimit).is_some_and(|at| above(hub, cfg, f64::from(at)))
}

/// Usage of the plan `cfg`'s agent runs on (its login profile's, or the default login's) above `percent` in any
/// window. A note (today's tokens, a dollar balance) is not a plan window. Not knowing is not near: no reading, one
/// older than [`STALE_AFTER_MS`] while checks fail, or a window that has reset since.
pub fn above(hub: &Hub, cfg: &crate::store::BotConfig, percent: f64) -> bool {
    let profile = crate::agent::login_profiles::of_bot(&hub.store, &cfg.backend, cfg);
    let model = cfg.model.as_deref().unwrap_or_default();
    let usage = hub.usage.locked();
    let plan = usage.plan_for(&cfg.backend, profile, model);
    plan.is_some_and(|(windows, checked)| over(&windows, checked, percent, crate::store::now_ms()))
}

/// The windows of `backend`'s plan that hold back `model`: a model's own weekly window (Claude's `seven_day_opus`,
/// `seven_day_sonnet`, `seven_day_fable`) only for that model, so a full Opus week doesn't slow a bot on Sonnet; on
/// Antigravity only the limits of the model's own family ([`antigravity_holds`]). A bot on its agent's default model
/// can't tell which one it runs on: not knowing is not near.
fn for_model(backend: &str, windows: &[Window], model: &str) -> Vec<Window> {
    let model = model.to_ascii_lowercase();
    let antigravity = maneki_agent::backends::agent_id(backend) == "antigravity";
    let applies = |w: &&Window| {
        if antigravity {
            antigravity_holds(&w.id, &model)
        } else {
            w.id.strip_prefix("seven_day_").is_none_or(|family| model.contains(family))
        }
    };
    windows.iter().filter(applies).cloned().collect()
}

/// Whether Antigravity's limit `id` holds back `model` (lowercase): its Gemini limits (`five_hour`, `seven_day`) a
/// Gemini model, the one Claude and GPT models share (`claude_five_hour`, `claude_seven_day`) those, and a quota of its
/// own (`argon`, a model's label as its reader slugs it, `gemini_4__argon_`) the model it names, matched on letters and
/// digits alone since the model's id spells it otherwise (`gemini-4-argon`). Its default model (empty) is none of them.
fn antigravity_holds(id: &str, model: &str) -> bool {
    let bare = |s: &str| s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    match id {
        "five_hour" | "seven_day" => model.contains("gemini"),
        "claude_five_hour" | "claude_seven_day" => model.contains("claude") || model.contains("gpt"),
        _ => {
            let (id, model) = (bare(id), bare(model));
            !id.is_empty() && model.contains(&id)
        }
    }
}

/// Whether `w` is a limit still running at `now`: not a note (today's tokens, a dollar balance), nor a window that has
/// reset since it was read. The usage guard and the header ring count only these.
fn running(w: &Window, now: i64) -> bool {
    w.text.is_none() && w.resets_at.is_none_or(|at| at > now)
}

fn over(windows: &[Window], checked: Checked, percent: f64, now: i64) -> bool {
    let stale = checked.updated_at == 0 || (checked.failed_at.is_some() && now - checked.updated_at >= STALE_AFTER_MS);
    !stale && windows.iter().filter(|w| running(w, now)).any(|w| w.percent > percent)
}

/// Everything the apps show about limits (wire shape of the `usage` event).
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub providers: Vec<Provider>,
    /// The agents the user can choose among in the Usage screen.
    pub services: Vec<Service>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    /// The agent's ACP registry id, which its logo goes by. Without one, its `id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<&'static str>,
    /// The default login's windows.
    pub windows: Vec<Window>,
    /// Where the numbers came from: `claude` (CLI), `statusline`, `agent`, `sessions`,
    /// or a short phrase for the other agents.
    pub source: &'static str,
    /// When the default login was last checked.
    #[serde(flatten)]
    pub checked: Checked,
    /// What the default login is called, while the agent has login profiles to tell it from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_login_profile: Option<String>,
    /// The agent's signed-in account login profiles, each with its own windows: none yet reads **No reading yet**.
    /// Which ones are listed is [`services::sync`]'s; a reading only fills a row that is there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub login_profiles: Vec<LoginReading>,
}

/// One login profile's plan windows.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoginReading {
    pub id: String,
    pub name: String,
    pub windows: Vec<Window>,
    #[serde(flatten)]
    pub checked: Checked,
}

/// When a login was last checked: read at `updated_at`, or failing since `failed_at`, which leaves the windows from
/// the reading at `updated_at`.
#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Checked {
    /// Zero until its first reading comes back.
    pub updated_at: i64,
    /// Cleared by the next reading.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<i64>,
}

impl Checked {
    fn now() -> Self {
        Self { updated_at: crate::store::now_ms(), failed_at: None }
    }

    /// A check lands: a reading, or a failure ([`Reading::Unknown`]) marked at the first one since the last
    /// reading, so a check that keeps failing changes nothing and sends no event. A reading of only some windows
    /// (Claude's status line) on a login marked failed stands for the whole login: the windows it doesn't bring are
    /// from before the failure, out of date with nothing left to mark them, so they go.
    fn land(&mut self, reading: Reading) -> Reading {
        match reading {
            Reading::Unknown => {
                self.failed_at.get_or_insert_with(crate::store::now_ms);
                Reading::Unknown
            }
            Reading::Some(new) if self.failed_at.is_some() => {
                *self = Self::now();
                Reading::All(new)
            }
            reading => {
                *self = Self::now();
                reading
            }
        }
    }

    /// Checked at least once, whether it read or failed.
    fn asked(self) -> bool {
        self.updated_at != 0 || self.failed_at.is_some()
    }
}

impl Usage {
    /// What the apps get: without the readings of the agents the user doesn't show.
    pub fn visible(&self) -> Self {
        let rank = |id: &str| self.services.iter().position(|service| service.id == id).unwrap_or(usize::MAX);
        let mut providers: Vec<Provider> =
            self.providers.iter().filter(|provider| !self.hidden(provider.id)).cloned().collect();
        providers.sort_by_key(|provider| rank(provider.id));
        Self { providers, services: self.services.clone() }
    }

    /// The windows of `backend`'s login: `profile`'s, or the default one's.
    pub fn windows(&self, backend: &str, profile: Option<&str>) -> Option<&[Window]> {
        self.plan(backend, profile).map(|(windows, _)| windows)
    }

    /// Whether the user turned agent `id`'s usage off: the apps get none of its readings.
    fn hidden(&self, id: &str) -> bool {
        self.services.iter().any(|service| service.id == id && !service.shown)
    }

    /// The windows of `backend`'s login `profile` that hold back `model` ([`for_model`]), with when they were read.
    fn plan_for(&self, backend: &str, profile: Option<&str>, model: &str) -> Option<(Vec<Window>, Checked)> {
        self.plan(backend, profile).map(|(windows, checked)| (for_model(backend, windows, model), checked))
    }

    /// [`Self::windows`], with when they were read.
    fn plan(&self, backend: &str, profile: Option<&str>) -> Option<(&[Window], Checked)> {
        let id = maneki_agent::backends::agent_id(backend);
        let provider = self.providers.iter().find(|p| p.id == id)?;
        match profile {
            None => Some((&provider.windows, provider.checked)),
            Some(profile) => {
                provider.login_profiles.iter().find(|l| l.id == profile).map(|l| (l.windows.as_slice(), l.checked))
            }
        }
    }

    /// The login profiles `reader`'s agent lists (`rows`: id and name) and what its default login is called beside
    /// them. A row that stays keeps its reading; an agent with rows is listed before its first reading.
    fn list_login_profiles(&mut self, reader: &Reader, default: Option<String>, rows: Vec<(String, String)>) {
        if rows.is_empty() && !self.providers.iter().any(|p| p.id == reader.id) {
            return;
        }
        let provider = self.provider(reader, reader.source);
        let old = std::mem::take(&mut provider.login_profiles);
        let row = |(id, name): (String, String)| {
            let kept = old.iter().find(|row| row.id == id);
            let windows = kept.map(|row| row.windows.clone()).unwrap_or_default();
            LoginReading { id, name, windows, checked: kept.map(|row| row.checked).unwrap_or_default() }
        };
        provider.login_profiles = rows.into_iter().map(row).collect();
        provider.default_login_profile = default.filter(|_| !provider.login_profiles.is_empty());
        self.tidy();
    }

    /// `reader`'s agent, listed with nothing read yet when it wasn't there.
    fn provider(&mut self, reader: &Reader, source: &'static str) -> &mut Provider {
        let at = self.providers.iter().position(|p| p.id == reader.id).unwrap_or_else(|| {
            let unread =
                Provider { checked: Checked::default(), ..Provider::new(reader.id, reader.name(), source, Vec::new()) };
            self.providers.push(unread);
            self.providers.len() - 1
        });
        &mut self.providers[at]
    }

    /// An agent with no windows and no login profiles has nothing to show.
    fn tidy(&mut self) {
        self.providers.retain(|p| !p.windows.is_empty() || !p.login_profiles.is_empty());
        self.providers.sort_by_key(|p| p.id);
    }

    /// A reading of `reader`'s agent lands: on login profile `profile`'s row (dropped when the row is gone), or on
    /// the default login. A failed one ([`Reading::Unknown`]) keeps the windows and their time, and marks when it
    /// failed. An agent left with no windows and no rows is removed.
    fn land(&mut self, reader: &Reader, source: &'static str, profile: Option<&str>, reading: Reading) {
        let provider = self.provider(reader, source);
        match profile {
            // A probe doesn't mark windows another source wrote, which it can't read: Claude's rate-limit event or
            // status line, on a login whose `/usage` reports no plan limits.
            None if matches!(reading, Reading::Unknown) && provider.source != source => {}
            None => {
                provider.checked.land(reading).onto(&mut provider.windows);
                provider.source = source;
            }
            Some(profile) => {
                if let Some(row) = provider.login_profiles.iter_mut().find(|l| l.id == profile) {
                    row.checked.land(reading).onto(&mut row.windows);
                }
            }
        }
        self.tidy();
    }
}

/// How a reading changes the windows a login already shows.
enum Reading {
    /// Some windows at a time, for Claude's status line and rate-limit events. The others stay.
    Some(Vec<Window>),
    /// A probe's full reading: windows it no longer reports are dropped.
    All(Vec<Window>),
    /// The probe couldn't tell: what's shown stays.
    Unknown,
}

impl Reading {
    fn onto(self, windows: &mut Vec<Window>) {
        match self {
            Self::Some(new) => {
                windows.retain(|w| !new.iter().any(|n| n.id == w.id));
                windows.extend(new);
            }
            Self::All(new) => *windows = new,
            Self::Unknown => {}
        }
        windows.sort_by(|a, b| a.id.cmp(&b.id));
    }
}

impl Provider {
    fn new(id: &'static str, name: &'static str, source: &'static str, windows: Vec<Window>) -> Self {
        Self {
            id,
            name,
            registry: services::registry(id),
            windows,
            source,
            checked: Checked::now(),
            default_login_profile: None,
            login_profiles: Vec::new(),
        }
    }
}

pub async fn poll(hub: Arc<Hub>) {
    loop {
        read_all(&hub, Asked::ByTimer).await;
        crate::chat::work::plan_ring::resend_moved(&hub, hub.usage.locked());
        // A usage limit's rest ends when the reading says it resets (one begun without a reset time guessed an hour).
        let retimed = crate::agent::fallback::rest::retime(&hub.store, &hub.usage.locked(), crate::store::now_ms());
        for login in retimed {
            crate::agent::fallback::tell_bots(&hub, &login);
        }
        let next = tokio::time::Instant::now() + POLL_EVERY;
        // An agent that just became wanted (a new bot's, one the user turned on) reads right away.
        while tokio::time::timeout_at(next, hub.usage_wake.notified()).await.is_ok() {
            read(&hub, readers(&hub, services::unread_readers).await, Asked::ByTimer).await;
        }
    }
}

/// A forced read for a caller that's waiting, which gets what has landed by [`REFRESH_WAIT`].
pub async fn refresh(hub: &Arc<Hub>) {
    let reading = tokio::spawn({
        let hub = hub.clone();
        async move { read_all(&hub, Asked::ByPerson).await }
    });
    // Past the wait the reading carries on by itself.
    if let Ok(Err(error)) = tokio::time::timeout(REFRESH_WAIT, reading).await {
        tracing::warn!(error = format!("{error:#}"), "a usage refresh failed");
    }
}

async fn read_all(hub: &Arc<Hub>, asked: Asked) {
    let wanted = |hub: &Hub| {
        services::sync(hub);
        services::wanted_readers(&hub.store)
    };
    read(hub, readers(hub, wanted).await, asked).await;
}

/// The readers `pick` names, away from the async workers: it goes to the database and the disk.
async fn readers(hub: &Arc<Hub>, pick: fn(&Hub) -> Vec<&'static Reader>) -> Vec<&'static Reader> {
    let hub = hub.clone();
    tokio::task::spawn_blocking(move || pick(&hub)).await.unwrap_or_else(|error| {
        tracing::warn!(error = format!("{error:#}"), "couldn't list the agents to read");
        Vec::new()
    })
}

/// Each reading lands as it comes in: a slow agent doesn't hold back the others. A reader that can read a login
/// profile reads each one listed under its agent, beside the default login.
async fn read(hub: &Arc<Hub>, readers: Vec<&'static Reader>, asked: Asked) {
    if maneki_agent::backends::agent_checks_off() {
        return;
    }
    let mut readings: FuturesUnordered<BoxFuture<'_, ()>> = FuturesUnordered::new();
    let default_logins = default_logins_read();
    for reader in readers {
        if default_logins {
            readings.push(Box::pin(async move {
                asked.open_vault(hub, reader.id, None).await;
                let outcome = (reader.read)(hub).await;
                let name = outcome.name();
                let reading = match outcome {
                    Outcome::Read(windows) => Reading::All(windows),
                    // Skipped while the agent is being read already, whose reading lands instead, or on purpose.
                    Outcome::Skipped => return,
                    Outcome::Failed if usage::busy(reader.id) => return,
                    Outcome::Failed => Reading::Unknown,
                };
                tracing::debug!(agent = reader.id, outcome = name, "usage reading ended");
                hub.update_usage(|usage| usage.land(reader, reader.source, None, reading));
            }));
        }
        for profile in listed_profiles(hub, reader) {
            readings.push(Box::pin(async move {
                let guard_key = usage::profile_key(reader.id, &profile);
                asked.open_vault(hub, reader.id, Some(&profile)).await;
                let Some(reading) = profile_reading(hub, reader, &profile, &guard_key).await else {
                    return;
                };
                hub.update_usage(|usage| usage.land(reader, reader.source, Some(&profile), reading));
            }));
        }
    }
    while readings.next().await.is_some() {}
}

/// Who a reading is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// The poll: it reads an agent with saved keys only once something else opened the vault, as opening it may ask to
    /// unlock the keychain.
    ByTimer,
    /// A person who opened or refreshed the Usage screen.
    ByPerson,
}

impl Asked {
    /// Opens the vault for an agent whose reading starts it on saved keys. One that stays shut is the reading's to fail
    /// on, and report.
    async fn open_vault(self, hub: &Arc<Hub>, agent: &str, profile: Option<&str>) {
        if self == Self::ByPerson
            && let Err(error) = crate::agent::auth::open_vault(hub, agent, profile).await
        {
            tracing::debug!(agent, error = format!("{error:#}"), "reading usage with the vault closed");
        }
    }
}

/// `CODYNC_DEFAULT_LOGIN_USAGE=off`, the e2e sandbox (`npm run dev -- --cdp`): the host never reads the plan of the
/// computer's own default logins, so a test's made-up reading (Claude's status line) is the only one and the result
/// doesn't depend on the machine's account. Login profiles are the host's own folders and are still read.
fn default_logins_read() -> bool {
    std::env::var("CODYNC_DEFAULT_LOGIN_USAGE").map_or(true, |value| value != "off")
}

/// One profile's reading, or `None` to land nothing: a check that found nothing while the same profile's reading
/// is still under way is that reading's to tell.
async fn profile_reading(hub: &Hub, reader: &Reader, profile: &str, guard_key: &str) -> Option<Reading> {
    profile_reading_with(hub, reader, profile, usage::busy, guard_key).await
}

async fn profile_reading_with<F: Fn(&str) -> bool>(
    hub: &Hub,
    reader: &Reader,
    profile: &str,
    busy: F,
    guard_key: &str,
) -> Option<Reading> {
    match read_profile(hub, reader, profile).await {
        Some(windows) => Some(Reading::All(windows)),
        None if busy(guard_key) => None,
        None => Some(Reading::Unknown),
    }
}

/// The login profiles listed under `reader`'s agent, when it can read one.
fn listed_profiles(hub: &Hub, reader: &Reader) -> Vec<String> {
    if reader.read_profile.is_none() {
        return Vec::new();
    }
    let usage = hub.usage.locked();
    let rows = usage.providers.iter().find(|p| p.id == reader.id).map(|p| p.login_profiles.as_slice());
    rows.unwrap_or_default().iter().map(|row| row.id.clone()).collect()
}

/// `profile`'s windows, read by its agent's own CLI pointed at the profile's folder, or by the agent started on
/// that profile. `None`: it couldn't tell.
async fn read_profile(hub: &Hub, reader: &Reader, profile: &str) -> Option<Vec<Window>> {
    use crate::agent::login_profiles;
    use anyhow::Context;
    let read = reader.read_profile?;
    let ready = || {
        // Held while the CLI runs, so the profile isn't removed under it.
        let running = login_profiles::hold(&hub.store, reader.id, Some(profile))?.context("another agent's profile")?;
        anyhow::Ok((running, login_profiles::env(&hub.store, reader.id, Some(profile))?.0))
    };
    match ready() {
        Ok((_running, env)) => match read {
            ProfileRead::Cli(read) => read(env).await,
            ProfileRead::App(read) => read(hub, profile, env).await,
        },
        Err(error) => {
            tracing::debug!(agent = reader.id, error = format!("{error:#}"), "couldn't read a login profile's usage");
            None
        }
    }
}
