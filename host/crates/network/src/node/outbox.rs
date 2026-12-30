//! Letters for computers that are away: kept, and sent once they answer again. The same retry
//! pass opens a connection to each member this computer has none open to.

use super::{HEARD_MAX, Inner, locked, remember};
use crate::wire::{Envelope, Request, Response};
use anyhow::{Result, bail};
use iroh::EndpointId;
use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime};
use tokio::task::JoinHandle;

/// A letter for a computer that is away waits this long, then goes.
pub const LETTER_WAITS: Duration = Duration::from_hours(24);
const MAX_WAITING: usize = 200;
const RETRY_EVERY: Duration = Duration::from_secs(30);
/// How often it checks whether the computer slept.
const LOOK_EVERY: Duration = Duration::from_secs(5);
const RESYNC_EVERY: Duration = Duration::from_hours(6);

pub(super) struct Queued {
    to: EndpointId,
    envelope: Envelope,
    since: Instant,
}

/// How a letter that waited for a computer that was away went ([`Node::went`](super::Node::went)).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Went {
    Taken,
    Refused(String),
    /// That computer didn't come back within a day, so it never got it.
    Expired,
}

impl Inner {
    /// Whether no more letters fit in the outbox.
    pub(super) fn full(&self) -> bool {
        locked(&self.outbox).len() >= MAX_WAITING
    }

    pub(super) fn queue(&self, to: EndpointId, envelope: Envelope) -> Result<()> {
        let mut outbox = locked(&self.outbox);
        if outbox.len() >= MAX_WAITING {
            bail!("too many letters are waiting for computers that are away");
        }
        outbox.push(Queued { to, envelope, since: Instant::now() });
        Ok(())
    }

    /// How letter `id` went, told once; `None` while it still waits, or once it was taken back.
    pub(super) fn went(&self, id: &str) -> Option<Went> {
        let mut went = locked(&self.went);
        let at = went.iter().position(|(letter, _)| letter == id)?;
        went.remove(at).map(|(_, how)| how)
    }

    /// Sends what waited for `id`, in order, now that it answered.
    pub(super) fn flush(self: Arc<Self>, id: EndpointId) {
        if !self.waits_for(id) {
            return;
        }
        tokio::spawn(async move {
            let lane = self.lane(id);
            let _in_order = lane.lock().await;
            self.drain(id).await;
        });
    }

    /// The lock held while the letters waiting for `id` go, so two flushes never send them at once.
    pub(super) fn lane(&self, id: EndpointId) -> Arc<tokio::sync::Mutex<()>> {
        locked(&self.lanes).entry(id).or_default().clone()
    }

    /// Whether letters wait for `id`.
    pub(super) fn waits_for(&self, id: EndpointId) -> bool {
        locked(&self.outbox).iter().any(|q| q.to == id)
    }

    /// Whether letters wait for `id` that `envelope` goes after ([`Node::send`](super::Node::send)): those that carry a
    /// level as it does, or none as it does. A computer from before levels travelled takes none that carries one
    /// ([`Request::DeliverHeld`]), so such a letter never stands before the others.
    pub(super) fn waits_before(&self, id: EndpointId, envelope: &Envelope) -> bool {
        let held = envelope.level.is_ceiling();
        locked(&self.outbox).iter().any(|q| q.to == id && q.envelope.level.is_ceiling() == held)
    }

    /// Sends the letters waiting for `id`, oldest first, each kept until it went (a newer one queues behind it);
    /// called with its [`Inner::lane`] held. Stops at one that can't go yet (that computer is away again, or still
    /// starting); past one that carries a level, those that carry none still go ([`Inner::waits_before`]).
    pub(super) async fn drain(self: &Arc<Self>, id: EndpointId) {
        let mut held_wait = false;
        loop {
            let next = locked(&self.outbox)
                .iter()
                .find(|q| q.to == id && !(held_wait && q.envelope.level.is_ceiling()))
                .map(|q| q.envelope.clone());
            let Some(envelope) = next else { return };
            let letter = envelope.id.clone();
            let held = envelope.level.is_ceiling();
            let how = match self.call(id, &Request::deliver(envelope)).await {
                Ok(Response::Refused { reason }) => {
                    tracing::warn!(id = %letter, reason, "a waiting letter was refused");
                    Went::Refused(reason)
                }
                // That computer may only be too old for a letter that carries a level.
                Err(_) if held => {
                    held_wait = true;
                    continue;
                }
                // Still starting there, or away again: it waits for the next answer.
                Ok(Response::Later { .. }) | Err(_) => return,
                Ok(_) => Went::Taken,
            };
            let mut outbox = locked(&self.outbox);
            let at = outbox.iter().position(|q| q.to == id && q.envelope.id == letter);
            // Taken back while it went: nobody waits to hear how.
            if let Some(at) = at {
                outbox.remove(at);
                remember(&mut locked(&self.went), (letter, how), HEARD_MAX);
            }
        }
    }

    /// Takes letter `id` out of the outbox; false when it isn't there.
    pub(super) fn unqueue(&self, id: &str) -> bool {
        let mut outbox = locked(&self.outbox);
        let before = outbox.len();
        outbox.retain(|q| q.envelope.id != id);
        outbox.len() < before
    }

    /// Lets the letters go that waited `keep` or longer.
    fn give_up(&self, keep: Duration) {
        for old in locked(&self.outbox).extract_if(.., |q| q.since.elapsed() >= keep) {
            remember(&mut locked(&self.went), (old.envelope.id, Went::Expired), HEARD_MAX);
        }
    }

    /// Says hello to every computer letters wait for and every one with no open connection: one
    /// that gets through opens a connection and flushes that computer's letters.
    pub(super) async fn retry(self: &Arc<Self>) {
        self.give_up(LETTER_WAITS);
        let mut due: HashSet<EndpointId> = locked(&self.outbox).iter().map(|q| q.to).collect();
        due.extend(self.unconnected());
        self.hello_each(due).await;
    }
}

/// Letters for computers that were away go out when those answer; this asks them now and then,
/// and every computer this one has no open connection to, so a computer whose firewall lets in
/// only what it started opens one the others then write over. And every few hours it compares
/// rosters with everyone, so a removal reaches a computer nobody happened to write to.
///
/// Waking from sleep lets the kept connections go (the other computers gave them up meanwhile,
/// and a letter would wait on one until it timed out) and asks at every look for a while, since
/// the network takes a few seconds to come back. The asking runs beside the looks, so a sleep
/// while it waits on a computer that is away is noticed too. `clock` is the wall clock.
pub(super) async fn retry_loop(inner: Weak<Inner>, clock: impl Fn() -> SystemTime) {
    let mut synced = Instant::now();
    let mut tried = Instant::now();
    let mut trying: Option<JoinHandle<()>> = None;
    let mut woke: Option<Instant> = None;
    loop {
        let looked = clock();
        tokio::time::sleep(LOOK_EVERY).await;
        let Some(inner) = inner.upgrade() else { return };
        if slept(looked, clock()) {
            tracing::info!("the computer woke up: connecting to the others again");
            inner.let_go();
            woke = Some(Instant::now());
            // What it asked before the sleep runs out by itself; it asks anew now.
            trying = None;
        }
        if trying.as_ref().is_some_and(|asking| !asking.is_finished())
            || tried.elapsed() < RETRY_EVERY && woke.is_none_or(|at| at.elapsed() >= RETRY_EVERY)
        {
            continue;
        }
        if synced.elapsed() >= RESYNC_EVERY {
            synced = Instant::now();
            inner.clone().hello_all();
        }
        tried = Instant::now();
        trying = Some(tokio::spawn(async move { inner.retry().await }));
    }
}

/// Whether the wall clock went on much longer than a look takes: timers stop while the computer sleeps.
fn slept(before: SystemTime, now: SystemTime) -> bool {
    now.duration_since(before).is_ok_and(|passed| passed > 2 * LOOK_EVERY)
}
