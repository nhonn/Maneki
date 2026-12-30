//! Every computer the app looks after, and one thread for each that keeps its connection and what is known about it.
//! The window draws a copy of the cards and sends intents; nothing it calls waits.

use crate::events::{Action, Event};
use crate::host::{Answer, Ask, Host, Pairing, Update, health};
use crate::process::Cancel;
use crate::ssh::attach::{Attempt, Problem, Stopped, Tunnel};
use crate::ssh::profile::{self, Profile};
use crate::ssh::tools;
use crate::{environment, local};
use anyhow::{Context as _, Result};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The card of the computer this app runs on.
pub const HERE: &str = "here";

const POLL: Duration = Duration::from_secs(2);
/// Update progress is asked for every few polls.
const UPDATE_EVERY: u32 = 5;
const LONGEST_WAIT: u32 = 30;
/// A tunnel that stayed up this long starts over with short waits when it drops.
const STEADY: Duration = Duration::from_mins(1);
/// Events kept while no host is reachable to report through.
const EVENTS_KEPT: usize = 50;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    /// What it is doing now.
    Working(String),
    ConfirmHostKey {
        name: String,
        fingerprints: Vec<String>,
        lines: Vec<String>,
    },
    Connected,
    /// Tried again by itself.
    Retrying(String),
    /// Needs the user; nothing retries.
    Failed(String),
    NotInstalled {
        windows: bool,
    },
    /// This computer's host is installed but not running.
    Stopped,
}

#[derive(Clone, Default)]
pub struct Card {
    pub status: Status,
    host: Option<Host>,
    pub asks: Vec<Ask>,
    pub update: Option<Update>,
    /// Its host stops at logout until the user runs a command with sudo.
    pub needs_linger: bool,
    /// What the last thing the user did ran into.
    pub error: Option<String>,
    /// An update was refused because bots are at work; the user may do it anyway.
    pub update_held: bool,
    /// Something the user asked for is under way.
    pub acting: bool,
    /// The last way in handed out, until it is used or runs out.
    pub pairing: Option<Pairing>,
}

#[derive(Default)]
struct State {
    profiles: Vec<Profile>,
    cards: HashMap<String, Card>,
    tasks: HashMap<String, (Cancel, JoinHandle<()>)>,
    /// A page to open, for the window to hand to the system.
    page: Option<String>,
    events: Vec<Event>,
    /// `ssh_kex_gap` reasons already reported, each once a run.
    kex_gaps: HashSet<bool>,
    /// The last problem reported per computer, so one that stays away counts once.
    problems: HashMap<String, Event>,
}

/// Cheap to clone: every clone is the same computers.
#[derive(Clone)]
pub struct Computers {
    state: Arc<Mutex<State>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    known_hosts: PathBuf,
}

/// What the window draws.
pub struct Shown {
    pub profiles: Vec<Profile>,
    pub cards: HashMap<String, Card>,
}

impl Computers {
    /// `wake` runs whenever there is something new to draw.
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let dir = environment::data_dir();
        let known_hosts = dir.join("ssh_known_hosts");
        let profiles = profile::load(&dir)?;
        // Before this copy has tunnels of its own, so only an earlier copy's match.
        tools::stop_orphans(&known_hosts);
        let ids: Vec<String> = profiles.iter().map(|p| p.id.clone()).collect();
        let state = State { profiles, events: vec![Event::AppOpened], ..State::default() };
        let computers = Self { state: Arc::new(Mutex::new(state)), wake: Arc::new(wake), known_hosts };
        computers.connect(HERE);
        for id in ids {
            computers.connect(&id);
        }
        Ok(computers)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn shown(&self) -> Shown {
        let state = self.state();
        Shown { profiles: state.profiles.clone(), cards: state.cards.clone() }
    }

    pub fn take_page(&self) -> Option<String> {
        self.state().page.take()
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut Card)) {
        change(self.state().cards.entry(id.to_owned()).or_default());
        (self.wake)();
    }

    /// `update` for a computer's thread: one the user stopped or replaced meanwhile changes nothing.
    fn update_if_current(&self, id: &str, cancel: &Cancel, change: impl FnOnce(&mut Card)) {
        let mut state = self.state();
        // Checked under the lock `stop` cancels under, so nothing slips in between.
        if !cancel.is_cancelled() {
            change(state.cards.entry(id.to_owned()).or_default());
            drop(state);
            (self.wake)();
        }
    }

    fn report(&self, event: Event) {
        let mut state = self.state();
        if state.events.len() < EVENTS_KEPT {
            state.events.push(event);
        }
    }

    // MARK: SSH computers

    /// Adds a computer and connects to it; a problem to show when it can't be used.
    pub fn add(&self, profile: Profile) -> Result<(), String> {
        if let Some(problem) = profile.problem() {
            return Err(problem.to_owned());
        }
        let id = profile.id.clone();
        self.change_profiles(|profiles| profiles.push(profile)).map_err(|e| format!("{e:#}"))?;
        self.connect(&id);
        Ok(())
    }

    pub fn remove(&self, id: &str) {
        self.stop(id);
        if let Err(error) = self.change_profiles(|profiles| profiles.retain(|p| p.id != id)) {
            return self.update(id, |card| card.error = Some(format!("{error:#}")));
        }
        self.state().cards.remove(id);
        (self.wake)();
    }

    /// Saved first: the list in memory never says more than the file.
    fn change_profiles(&self, change: impl FnOnce(&mut Vec<Profile>)) -> Result<()> {
        let mut state = self.state();
        let mut profiles = state.profiles.clone();
        change(&mut profiles);
        profile::save(&environment::data_dir(), &profiles)?;
        state.profiles = profiles;
        Ok(())
    }

    /// The user compared the fingerprints.
    pub fn trust(&self, id: &str, lines: &[String]) {
        match profile::trust(&self.known_hosts, lines) {
            Ok(()) => self.connect(id),
            Err(error) => self.update(id, |card| card.status = Status::Failed(format!("{error:#}"))),
        }
    }

    pub fn disconnect(&self, id: &str) {
        self.stop(id);
        self.update(id, |card| *card = Card::default());
    }

    // MARK: threads

    /// Starts a computer's thread, in place of the one it had.
    pub fn connect(&self, id: &str) {
        self.run(
            id,
            |computers, id, cancel| {
                if id == HERE { computers.watch_here(cancel) } else { computers.keep_tunnel(id, cancel) }
            },
        );
    }

    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the method's path isn't general over Attempt's lifetime"
    )]
    /// Installs the host on a computer that has none, then connects.
    pub fn install(&self, id: &str) {
        self.run(id, |computers, id, cancel| {
            let step =
                |step: &str| computers.update_if_current(id, cancel, |c| c.status = Status::Working(step.into()));
            let done = if id == HERE {
                local::install(&step, cancel)
            } else {
                match computers.attempt(id, cancel, &step, |attempt| attempt.install()) {
                    Ok(linger) => Ok(linger),
                    Err(Stopped::Failed(said) | Stopped::Retry(said, _)) => Err(said),
                    Err(stopped) => return computers.stopped(id, cancel, stopped),
                }
            };
            computers.report(Event::action(Action::Install, done.is_ok()));
            match done {
                Ok(linger) => {
                    computers.update_if_current(id, cancel, |card| card.needs_linger = linger);
                    if id == HERE { computers.watch_here(cancel) } else { computers.keep_tunnel(id, cancel) }
                }
                Err(said) => computers.update_if_current(id, cancel, |card| {
                    card.status = Status::NotInstalled { windows: false };
                    card.error = Some(said);
                }),
            }
        });
    }

    /// Starts this computer's installed host.
    pub fn start_here(&self) {
        self.run(HERE, |computers, id, cancel| {
            computers.update_if_current(id, cancel, |c| c.status = Status::Working("Starting codync-host…".into()));
            let started = local::start(cancel);
            computers.report(Event::action(Action::Start, started.is_ok()));
            computers.update_if_current(id, cancel, |card| card.error = started.err());
            computers.watch_here(cancel);
        });
    }

    fn run(&self, id: &str, work: impl FnOnce(&Self, &str, &Cancel) + Send + 'static) {
        self.stop(id);
        let (computers, name, cancel) = (self.clone(), id.to_owned(), Cancel::default());
        self.update(id, |card| *card = Card { needs_linger: card.needs_linger, ..Card::default() });
        let token = cancel.clone();
        let thread = thread::spawn(move || work(&computers, &name, &token));
        self.state().tasks.insert(id.to_owned(), (cancel, thread));
    }

    /// Its tunnel ends with its thread, moments later.
    fn stop(&self, id: &str) -> Option<JoinHandle<()>> {
        let (cancel, thread) = self.state().tasks.remove(id)?;
        cancel.cancel();
        Some(thread)
    }

    /// The app closes: waits for every tunnel to end, as ssh would outlive it.
    pub fn stop_all(&self) {
        let ids: Vec<String> = self.state().tasks.keys().cloned().collect();
        let threads: Vec<_> = ids.iter().filter_map(|id| self.stop(id)).collect();
        for thread in threads {
            if thread.join().is_err() {
                eprintln!("a computer's thread had already failed");
            }
        }
    }

    fn watch_here(&self, cancel: &Cancel) {
        while !cancel.is_cancelled() {
            let status = match local::look(cancel) {
                local::Here::Running(info) => {
                    let port = environment::port();
                    let is_ours = health(port, POLL).is_ok_and(|h| h.computer_id == info.computer_id);
                    if is_ours {
                        self.serve(HERE, &Host::new(port, info.token), cancel, || true);
                        continue;
                    }
                    Status::Retrying("Another program answers on codync-host's port.".into())
                }
                local::Here::Stopped => Status::Stopped,
                local::Here::NotInstalled => Status::NotInstalled { windows: false },
                local::Here::Broken(why) => Status::Retrying(why),
            };
            self.update_if_current(HERE, cancel, |card| card.status = status);
            cancel.sleep(POLL);
        }
    }

    fn attempt<T>(
        &self,
        id: &str,
        cancel: &Cancel,
        step: &dyn Fn(&str),
        run: impl FnOnce(&Attempt) -> Result<T, Stopped>,
    ) -> Result<T, Stopped> {
        let profile = self.state().profiles.iter().find(|p| p.id == id).cloned().ok_or(Stopped::Cancelled)?;
        let kex_gap = |answered: bool| {
            if self.state().kex_gaps.insert(answered) {
                self.report(Event::SshKexGap { reason: if answered { "unsupported" } else { "unanswered" } });
            }
        };
        run(&Attempt { profile: &profile, known_hosts: &self.known_hosts, cancel, step, kex_gap: &kex_gap })
    }

    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the method's path isn't general over Attempt's lifetime"
    )]
    /// Connects, and connects again whenever the tunnel drops, waiting longer each time it fails.
    fn keep_tunnel(&self, id: &str, cancel: &Cancel) {
        let mut wait = 1;
        while !cancel.is_cancelled() {
            let step = |step: &str| self.update_if_current(id, cancel, |c| c.status = Status::Working(step.into()));
            let message = match self.attempt(id, cancel, &step, |attempt| attempt.connect()) {
                Ok(tunnel) => {
                    let since = Instant::now();
                    let said = self.use_tunnel(id, tunnel, cancel);
                    if since.elapsed() >= STEADY {
                        wait = 1;
                    }
                    format!("The SSH connection dropped.\n{said}").trim_end().to_owned()
                }
                Err(Stopped::Retry(message, problem)) => {
                    self.note(id, problem.into());
                    message
                }
                Err(stopped) => return self.stopped(id, cancel, stopped),
            };
            self.update_if_current(id, cancel, |card| card.status = Status::Retrying(message));
            // Jittered, so computers that dropped together don't all come back at once.
            cancel.sleep(Duration::from_secs(wait.into()).mul_f32(0.5 + random_fraction() / 2.0));
            wait = (wait * 2).min(LONGEST_WAIT);
        }
    }

    /// Until the tunnel ends; what ssh said then.
    fn use_tunnel(&self, id: &str, mut tunnel: Tunnel, cancel: &Cancel) -> String {
        self.state().problems.remove(id);
        if let Err(error) = self.remember(id, &tunnel) {
            self.update_if_current(id, cancel, |card| card.error = Some(format!("{error:#}")));
        }
        let host = tunnel.host.clone();
        let mut said = None;
        self.serve(id, &host, cancel, || {
            said = tunnel.ended();
            said.is_none()
        });
        self.update_if_current(id, cancel, |card| card.host = None);
        said.unwrap_or_default()
    }

    /// From now on only this computer is let in under this profile.
    fn remember(&self, id: &str, tunnel: &Tunnel) -> Result<()> {
        if self.state().profiles.iter().any(|p| p.id == id && p.computer_id.is_some()) {
            return Ok(());
        }
        self.change_profiles(|profiles| {
            for profile in profiles.iter_mut().filter(|p| p.id == id) {
                profile.computer_id = Some(tunnel.info.computer_id.clone());
                profile.name.clone_from(&tunnel.info.name);
            }
        })
    }

    fn stopped(&self, id: &str, cancel: &Cancel, stopped: Stopped) {
        let status = match stopped {
            Stopped::Cancelled => return,
            Stopped::Retry(message, _) | Stopped::Failed(message) => Status::Failed(message),
            Stopped::ConfirmHostKey { name, fingerprints, lines } => {
                Status::ConfirmHostKey { name, fingerprints, lines }
            }
            Stopped::NotInstalled { windows } => {
                self.note(id, Event::SshConnectProblem { problem: "not_installed" });
                Status::NotInstalled { windows }
            }
        };
        self.update_if_current(id, cancel, |card| card.status = status);
    }

    fn note(&self, id: &str, event: Event) {
        let is_new = self.state().problems.insert(id.to_owned(), event.clone()).as_ref() != Some(&event);
        if is_new {
            self.report(event);
        }
    }

    /// Follows a host that answers: who asks to get in, and its updates. Ends when `is_up` says so, or, for this
    /// computer, when the host stops answering.
    fn serve(&self, id: &str, host: &Host, cancel: &Cancel, mut is_up: impl FnMut() -> bool) {
        for turn in 0_u32.. {
            if cancel.is_cancelled() || !is_up() {
                return;
            }
            match host.asks() {
                Ok(asks) => self.update_if_current(id, cancel, |card| {
                    card.status = Status::Connected;
                    card.host = Some(host.clone());
                    card.asks = asks;
                    card.pairing.take_if(|pairing| pairing.is_over());
                }),
                Err(error) => {
                    self.update_if_current(id, cancel, |card| {
                        card.status = Status::Retrying(format!("{error:#}"));
                        card.host = None;
                        card.asks.clear();
                    });
                    if id == HERE {
                        cancel.sleep(POLL);
                        return;
                    }
                }
            }
            if turn % UPDATE_EVERY == 0
                && let Ok(update) = host.update_status()
            {
                self.update_if_current(id, cancel, |card| card.update = Some(update));
            }
            self.send_events(host);
            cancel.sleep(POLL);
        }
    }

    /// Through whichever host answers first; the user's analytics choice is that host's to keep.
    fn send_events(&self, host: &Host) {
        let events = std::mem::take(&mut self.state().events);
        for event in events {
            if host.track(&event.body()).is_err() {
                // An older host does not know every event.
                eprintln!("an event was not taken by the host");
            }
        }
    }

    // MARK: what the user asks of a connected host

    fn act(&self, id: &str, action: Action, work: impl FnOnce(&Self, &Host) -> Result<()> + Send + 'static) {
        let Some(host) = self.state().cards.get(id).and_then(|card| card.host.clone()) else { return };
        self.update(id, |card| {
            card.acting = true;
            card.error = None;
            card.update_held = false;
        });
        let (computers, id) = (self.clone(), id.to_owned());
        thread::spawn(move || {
            let done = work(&computers, &host);
            computers.report(Event::action(action, done.is_ok()));
            let held = action == Action::Update && done.is_err() && host.is_busy().unwrap_or(false);
            computers.update(&id, |card| {
                card.acting = false;
                card.update_held = held;
                card.error = done.err().map(|e| format!("{e:#}"));
            });
        });
    }

    /// Opens the web app with a one-time way in. The browser still shows a code that is approved here.
    pub fn open_browser(&self, id: &str) {
        let name = id.to_owned();
        self.act(id, Action::OpenBrowser, move |computers, host| {
            let pairing = host.pairing()?;
            // After the `#`: no server is ever sent it.
            let page = format!("{}/#pair={}", environment::web_url(), percent_encode(&pairing.url));
            computers.state().page = Some(page);
            computers.update(&name, |card| card.pairing = Some(pairing));
            Ok(())
        });
    }

    pub fn answer(&self, id: &str, ask: Ask, answer: Answer) {
        let action = if answer == Answer::Deny { Action::Deny } else { Action::Approve };
        let name = id.to_owned();
        self.act(id, action, move |computers, host| {
            host.answer(&ask, answer)?;
            computers.update(&name, |card| {
                card.asks.retain(|a| a.request_id != ask.request_id);
                card.pairing = None;
            });
            Ok(())
        });
    }

    fn act_on_update(&self, id: &str, action: Action, work: impl FnOnce(&Host) -> Result<Update> + Send + 'static) {
        let name = id.to_owned();
        self.act(id, action, move |computers, host| {
            let update = work(host)?;
            computers.update(&name, |card| card.update = Some(update));
            Ok(())
        });
    }

    pub fn check_update(&self, id: &str) {
        self.act_on_update(id, Action::CheckUpdate, Host::check_update);
    }

    pub fn set_automatic_updates(&self, id: &str, enabled: bool) {
        self.act_on_update(id, Action::SetAutomaticUpdates, move |host| host.set_automatic_updates(enabled));
    }

    /// `force`: although bots are at work; their sessions resume.
    pub fn install_update(&self, id: &str, force: bool) {
        self.act_on_update(id, Action::Update, move |host| {
            host.install_update(force)?;
            host.update_status()
        });
    }
}

impl From<Problem> for Event {
    fn from(problem: Problem) -> Self {
        let problem = match problem {
            Problem::Unreachable => "unreachable",
            Problem::TunnelSilent => "tunnel_silent",
            Problem::HostMissing => "host_missing",
        };
        Self::SshConnectProblem { problem }
    }
}

/// 0 to 1. Only spreads waits out, so a failure to get one is no matter.
fn random_fraction() -> f32 {
    getrandom::u32().map_or(0.5, |n| n as f32 / u32::MAX as f32)
}

/// A new computer's id.
pub fn new_id() -> Result<String> {
    Ok(format!("{:016x}", getrandom::u64().context("no random numbers")?))
}

fn percent_encode(text: &str) -> String {
    text.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b.into());
        } else {
            out.push('%');
            out.extend([b >> 4, b & 15].map(|half| char::from(b"0123456789ABCDEF"[usize::from(half)])));
        }
        out
    })
}
