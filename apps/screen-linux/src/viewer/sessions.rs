//! Serialize registration with close so a late answer cannot resurrect capture.

use super::stream::Session;
use anyhow::{Context, Result, bail};
use codync_screen_protocol::Candidate;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Mutex;

enum State {
    Preparing,
    Live(Session),
    Closed,
}

#[derive(Default)]
pub(crate) struct Sessions(Mutex<HashMap<String, Arc<Mutex<State>>>>);

impl Sessions {
    pub(crate) async fn answer(
        &self,
        id: String,
        offer: &str,
        create: impl Future<Output = Result<(Session, String)>>,
    ) -> Result<String> {
        let slot = {
            let mut sessions = self.0.lock().await;
            sessions
                .entry(id)
                .or_insert_with(|| Arc::new(Mutex::new(State::Preparing)))
                .clone()
        };
        // Only this viewer waits for creation; other viewers can negotiate and close concurrently.
        let mut state = slot.lock().await;
        match &*state {
            State::Live(session) => return session.answer(offer).await,
            State::Closed => bail!("screen session closed"),
            State::Preparing => {}
        }
        let created = create.await;
        match created {
            Ok((session, answer)) => {
                *state = State::Live(session);
                Ok(answer)
            }
            Err(error) => {
                *state = State::Closed;
                Err(error)
            }
        }
    }

    /// Runs `f` on session `id` while it is live: `Err` when unknown, `Ok(None)` while not ready.
    async fn live<R>(&self, id: &str, f: impl FnOnce(&Session) -> R) -> Result<Option<R>> {
        let slot = {
            let sessions = self.0.lock().await;
            sessions.get(id).context("unknown screen session")?.clone()
        };
        let state = slot.lock().await;
        Ok(match &*state {
            State::Live(session) => Some(f(session)),
            _ => None,
        })
    }

    pub(crate) async fn candidate(&self, id: &str, candidate: &Candidate) -> Result<()> {
        self.live(id, |session| session.candidate(candidate))
            .await?
            .context("screen session is not ready")?
    }

    pub(crate) async fn tune(&self, id: &str, encoding: super::encoding::Encoding) -> Result<()> {
        self.live(id, |session| session.tune(encoding))
            .await?
            .context("screen session is not ready")
    }

    pub(crate) async fn close(&self, id: &str) {
        let slot = {
            let mut sessions = self.0.lock().await;
            sessions.remove(id)
        };
        if let Some(slot) = slot {
            Self::close_slot(&slot).await;
        }
    }

    pub(crate) async fn is_live(&self, id: &str, peer: &gst::Element) -> bool {
        self.live(id, |session| session.webrtc == *peer)
            .await
            .is_ok_and(|live| live == Some(true))
    }

    /// Whether `peer` is session `id`'s live connection, and if so whether this is its first connect
    /// (ICE reports `connected`, then often `completed`).
    pub(crate) async fn connected(&self, id: &str, peer: &gst::Element) -> Option<bool> {
        self.live(id, |session| {
            (session.webrtc == *peer).then(|| {
                !session
                    .connected
                    .swap(true, std::sync::atomic::Ordering::Relaxed)
            })
        })
        .await
        .ok()
        .flatten()
        .flatten()
    }

    pub(crate) async fn close_all(&self) {
        let slots = {
            let mut sessions = self.0.lock().await;
            sessions.drain().map(|(_, slot)| slot).collect::<Vec<_>>()
        };
        for slot in slots {
            Self::close_slot(&slot).await;
        }
    }

    pub(crate) async fn close_peer(&self, id: &str, peer: &gst::Element, closed: impl FnOnce()) {
        let slot = {
            let sessions = self.0.lock().await;
            let Some(slot) = sessions.get(id) else { return };
            slot.clone()
        };
        let mut state = slot.lock().await;
        if !matches!(&*state, State::Live(session) if session.webrtc == *peer) {
            return;
        }
        if let State::Live(session) = std::mem::replace(&mut *state, State::Closed) {
            session.close();
        }
        let mut sessions = self.0.lock().await;
        if sessions
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, &slot))
        {
            sessions.remove(id);
            // Emit before the ID can be registered again, preserving close/replacement ordering.
            closed();
        }
    }

    async fn close_slot(slot: &Mutex<State>) {
        let mut state = slot.lock().await;
        if let State::Live(session) = std::mem::replace(&mut *state, State::Closed) {
            session.close();
        }
    }
}
