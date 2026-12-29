//! The computer lock: one session (a bot's turn, or a thread's) uses the computer at a time, from its first computer
//! call until its turn ends or stops (`Hub::end_turn`) or starts waiting on the user (`Hub::set_runtime`), when it
//! takes it again at its next computer call (a call still running keeps it until it ends); the others wait for it, then are refused naming it.

use super::Screen;
use crate::LockExt;
use crate::hub::{BotStatus, Hub};
use crate::store::BotConfig;
use anyhow::{Result, bail};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long after its last computer call a session without a live turn (its actor died, or the call came between
/// turns) still holds the computer.
const AGENT_HOLD: Duration = Duration::from_secs(20);
/// How long a computer call waits for another session's turn to give the computer back: less than Codex's MCP tool
/// timeout (300 s, see `own_action::APPROVAL_TIMEOUT`).
pub const WAIT: Duration = Duration::from_mins(2);
/// How often a waiting call, and the watch on a holder, look at the lock again.
const RECHECK: Duration = Duration::from_secs(2);

/// The session that holds the computer lock: from its first computer call until its turn ends or stops.
#[derive(Clone)]
pub(super) struct Holder {
    /// Whose turn holds it: a bot's id, or a thread's own.
    session: String,
    /// The bot that is to the user (a thread's bot): the one clients show using the computer.
    pub(super) bot: String,
    /// What the others waiting are told is using the computer.
    pub(super) name: String,
    /// Its last computer call.
    at: Instant,
    /// Its computer calls still running, which keep the computer its until they end (an approval card or a stop
    /// meanwhile doesn't free it). On a claim: how many that claim adds.
    calls: usize,
    /// Its turn gave the computer back while a call still ran: the last of them to end frees it.
    released: bool,
}

impl Holder {
    /// Whether its hold is over: its turn isn't `live` and its last call was [`AGENT_HOLD`] ago (its actor died:
    /// nothing deadlocks).
    fn lapsed(&self, live: bool) -> bool {
        !live && self.calls == 0 && self.at.elapsed() >= AGENT_HOLD
    }
}

/// What a computer call found of the lock.
#[derive(Debug, PartialEq, Eq)]
enum Claim {
    /// It took the computer.
    Fresh,
    /// It already held it.
    Held,
    /// Another session holds it: what it is called.
    Busy(String),
}

impl Screen {
    /// `me` takes the computer unless another session holds it, which it does until its hold lapses.
    fn claim(&self, me: Holder, read_only: bool, live: impl Fn(&str) -> bool) -> Result<Claim> {
        let mut c = self.control.locked();
        if c.user.is_some() && !read_only {
            bail!(
                "The user has taken over the screen from their phone. Wait until they hand it back, or ask them what to do."
            );
        }
        if let Some(other) = &c.agent
            && other.session != me.session
            && !other.lapsed(live(&other.session))
        {
            return Ok(Claim::Busy(other.name.clone()));
        }
        let mine = c.agent.as_ref().filter(|h| h.session == me.session);
        let (fresh, calls) = (mine.is_none(), mine.map_or(0, |h| h.calls) + me.calls);
        c.agent = Some(Holder { calls, ..me });
        Ok(if fresh { Claim::Fresh } else { Claim::Held })
    }

    /// The session holding the computer now, if any.
    pub fn holding(&self) -> Option<String> {
        self.control.locked().agent.as_ref().map(|h| h.session.clone())
    }

    /// `session`'s turn ended or stopped: it gives the computer back, now or, while its calls still run, when the last
    /// of them ends (`Holder::released`).
    pub fn release(&self, session: &str) {
        let freed = {
            let mut c = self.control.locked();
            match c.agent.as_mut().filter(|h| h.session == session) {
                Some(h) if h.calls > 0 => {
                    h.released = true;
                    false
                }
                Some(_) => {
                    c.agent = None;
                    true
                }
                None => false,
            }
        };
        if freed {
            self.emit();
        }
    }

    /// One of `session`'s computer calls ended: its hold runs from now, or ends with it when its turn already gave
    /// the computer back.
    fn call_ended(&self, session: &str) {
        let freed = {
            let mut c = self.control.locked();
            let Some(h) = c.agent.as_mut().filter(|h| h.session == session) else { return };
            h.calls = h.calls.saturating_sub(1);
            h.at = Instant::now();
            let freed = h.calls == 0 && h.released;
            if freed {
                c.agent = None;
            }
            freed
        };
        if freed {
            self.emit();
        }
    }

    /// Gives the computer back once `session`'s hold lapsed: its actor died without ending its turn.
    fn drop_if_dead(&self, session: &str, live: bool) -> Hold {
        let mut c = self.control.locked();
        match &c.agent {
            Some(h) if h.session == session && h.lapsed(live) => {
                c.agent = None;
                Hold::Dropped
            }
            Some(h) if h.session == session => Hold::Held,
            _ => Hold::Gone,
        }
    }
}

/// What the watch on a holder found.
#[derive(Debug, PartialEq, Eq)]
enum Hold {
    /// It still holds the computer.
    Held,
    /// Its hold lapsed: the watch took the computer back.
    Dropped,
    /// It no longer holds it (it gave it back, or another took it after it lapsed).
    Gone,
}

/// Whether `session`'s turn runs: the computer lock is its until it ends or waits on the user.
fn live(hub: &Hub, session: &str) -> bool {
    hub.has_actor(session) && hub.runtime(session).status == BotStatus::Working
}

/// `cfg`'s turns as the computer lock holds them.
fn holder(hub: &Hub, cfg: &BotConfig) -> Holder {
    Holder {
        session: cfg.id.clone(),
        bot: cfg.owner().to_owned(),
        name: crate::chat::work::session_name(&hub.store, cfg),
        at: Instant::now(),
        calls: 1,
        released: false,
    }
}

/// A computer call running: the computer stays its session's until it ends (dropped).
pub(super) struct Call<'a> {
    screen: &'a Screen,
    session: String,
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        self.screen.call_ended(&self.session);
    }
}

/// Takes the computer for `cfg`'s turn, waiting up to [`WAIT`] while another session's turn holds it; its chat
/// says who it waits for meanwhile. The computer stays the turn's while the call it returns runs.
pub(super) async fn take<'a>(hub: &'a Arc<Hub>, cfg: &BotConfig, read_only: bool) -> Result<Call<'a>> {
    let mut waited = None;
    // The turn this call is part of: once it ends (Stop), the call waits no more and never takes the computer.
    let turn = hub.runtime(&cfg.id).started_at;
    let claim = wait_for(
        &hub.screen,
        &holder(hub, cfg),
        read_only,
        |s| live(hub, s),
        || live(hub, &cfg.id) && hub.runtime(&cfg.id).started_at == turn,
        |name| {
            let waiting = format!("Waiting: {name} is using this computer");
            waited = Some((hub.runtime(&cfg.id).activity, waiting.clone()));
            hub.set_runtime(&cfg.id, |r| r.activity = waiting);
        },
    )
    .await;
    if let Some((before, waiting)) = waited {
        // Unless its turn ended or another call said something meanwhile.
        hub.set_runtime(&cfg.id, |r| {
            if r.activity == waiting {
                r.activity = before;
            }
        });
        report_wait(hub, cfg, &claim);
    }
    match claim? {
        Claim::Busy(name) => bail!(
            "{name} is using this computer until its turn ends. Do other work first and try again later, or tell \
             the user."
        ),
        Claim::Held => {}
        Claim::Fresh => {
            hub.screen.emit();
            watch_holder(hub.clone(), cfg.id.clone());
        }
    }
    Ok(Call { screen: &hub.screen, session: cfg.id.clone() })
}

/// Why another computer's call that was cancelled, or lost its `screen` grant, while it waited never ran.
const STOPPED_ELSEWHERE: &str =
    "This call was stopped, or its access to the screen was taken away, while it waited: it wasn't made.";

/// Takes the computer for a bot of another computer (`session`, `<bot>/<chat>@<its network key>`, shown as `name`), as
/// [`take`] does for a local turn. Its turn runs elsewhere, so here it is never live: its hold lapses
/// [`AGENT_HOLD`] after its last call, or ends sooner when its home computer says its turn ended (`release`).
pub(super) async fn take_from_elsewhere<'a>(
    hub: &'a Arc<Hub>,
    session: &str,
    name: &str,
    read_only: bool,
    still: &(dyn Fn() -> bool + Sync),
) -> Result<Call<'a>> {
    let me = Holder {
        session: session.to_owned(),
        bot: session.to_owned(),
        name: name.to_owned(),
        at: Instant::now(),
        calls: 1,
        released: false,
    };
    // A call stopped while it waited is told why in its own words, not as a turn that ended here.
    let claim = match wait_for(&hub.screen, &me, read_only, |s| live(hub, s), still, |_| {}).await {
        Err(_) if !still() => bail!(STOPPED_ELSEWHERE),
        claim => claim?,
    };
    if let Claim::Busy(name) = claim {
        bail!("{name} is using that computer until its turn ends. Try again later, or tell the user.");
    }
    let call = Call { screen: &hub.screen, session: session.to_owned() };
    // Cancelled, or its grant lost `screen`, while it waited: nothing runs, and a hold it just took goes back.
    if !still() {
        drop(call);
        if claim == Claim::Fresh {
            hub.screen.release(session);
        }
        bail!(STOPPED_ELSEWHERE);
    }
    if claim == Claim::Fresh {
        hub.screen.emit();
        watch_holder(hub.clone(), session.to_owned());
    }
    Ok(call)
}

/// Claims the computer for `me`, again every [`RECHECK`] while another session holds it, for up to [`WAIT`] and
/// while `me`'s own turn (`mine`) still runs: one that ended meanwhile is refused, and never takes the computer.
/// `live` says whether another session's turn runs; `waiting` hears who holds it when it first has to wait.
async fn wait_for(
    screen: &Screen,
    me: &Holder,
    read_only: bool,
    live: impl Fn(&str) -> bool,
    mine: impl Fn() -> bool,
    waiting: impl FnOnce(&str),
) -> Result<Claim> {
    let deadline = Instant::now() + WAIT;
    let mut waiting = Some(waiting);
    loop {
        match screen.claim(Holder { at: Instant::now(), ..me.clone() }, read_only, &live) {
            Ok(Claim::Busy(name)) if Instant::now() < deadline && mine() => {
                if let Some(waiting) = waiting.take() {
                    waiting(&name);
                }
                tokio::time::sleep(RECHECK).await;
                if !mine() {
                    bail!("Your turn ended while this call waited for the computer, so it wasn't made.");
                }
            }
            claim => return claim,
        }
    }
}

/// How a computer call that had to wait ended: `computer_lock_waited`.
fn report_wait(hub: &Hub, cfg: &BotConfig, claim: &Result<Claim>) {
    let outcome = match claim {
        Ok(Claim::Busy(_)) => "busy",
        Ok(_) => "taken",
        Err(_) => "refused",
    };
    let properties = json!({"outcome": outcome, "thread": cfg.is_thread()});
    crate::analytics::capture(
        hub,
        crate::analytics::Event::ComputerLockWaited,
        properties.as_object().cloned().unwrap_or_default(),
    );
}

/// Gives back the computer of a holder that died mid-turn, and tells phones it's free.
fn watch_holder(hub: Arc<Hub>, session: String) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(RECHECK).await;
            match hub.screen.drop_if_dead(&session, live(&hub, &session)) {
                Hold::Held => {}
                Hold::Dropped => return hub.screen.emit(),
                Hold::Gone => return,
            }
        }
    });
}
