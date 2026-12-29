//! Viewers of the screen (phones, the desktop app): prepared WebRTC sessions, offers, takeover and the on/off switch.

use super::quality::{Profile, Summary, Tuner};
use super::{EndedViewer, KV_ENABLED, Screen, ScreenError, Viewer, ViewerState};
use crate::LockExt;
use crate::hub::Hub;
use anyhow::{Context, Result, bail};
use codync_screen_protocol::{Answer, Close, CloseAll, IceServer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// The ICE servers a session gets. Credentials are memory-only and must not be logged.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceConfig {
    pub ice_servers: Vec<IceServer>,
    pub expires_at: i64,
}

impl Default for IceConfig {
    fn default() -> Self {
        Self { ice_servers: vec![], expires_at: crate::store::now_ms() + 3_600_000 }
    }
}

impl Screen {
    /// Reserve one session before the phone gathers ICE; the host keeps the exact configuration.
    pub fn prepare(&self, owner: &str, ice: IceConfig, trickle: bool) -> Result<Value> {
        self.with_viewer_link(|link| {
            let trickle = trickle && self.status.locked().trickle;
            let mut sessions = self.sessions.locked();
            let now = crate::store::now_ms();
            // Started/failed viewers stay registered until their watcher closes the helper.
            self.end_viewers(&mut sessions, |_, v| v.state == ViewerState::Prepared && v.pending_until <= now);
            if sessions.len() >= 32 || sessions.values().filter(|v| v.owner == owner).count() >= 4 {
                bail!("Too many screens are open. Close one and try again.");
            }
            let session = uuid::Uuid::new_v4().to_string();
            let result = json!({"session": session, "iceServers": ice.ice_servers, "expiresAt": ice.expires_at, "trickle": trickle});
            // A first guess until the helper reports the selected pair: TURN handed out means away from home.
            let tuner = Tuner::new(if ice.ice_servers.is_empty() { Profile::Lan } else { Profile::Remote });
            sessions.insert(
                session,
                Viewer {
                    owner: owner.to_owned(),
                    ice,
                    tuner,
                    summary: Summary::default(),
                    state: ViewerState::Prepared,
                    opened_at: now,
                    pending_until: now + 60_000,
                    link_id: link.id,
                    signaling: trickle.then(super::signaling::Signaling::new),
                    closing: false,
                },
            );
            Ok(result)
        })
    }

    pub fn owns_session(&self, session: &str, owner: &str) -> bool {
        self.sessions.locked().get(session).is_some_and(|v| v.owner == owner)
    }

    /// Answers an offer on a session `prepare` reserved.
    pub async fn offer(&self, owner: &str, sdp: &str, session: &str, display: Option<u32>) -> Result<Value> {
        let link = self.viewer_link()?;
        if !self.status.locked().capture {
            bail!("Codync isn't allowed to record this computer's screen yet. Allow it in System Settings there.");
        }
        let (ice, trickle, profile) = {
            let mut sessions = self.sessions.locked();
            let viewer = sessions.get_mut(session).filter(|v| v.owner == owner).context("unknown screen session")?;
            let now = crate::store::now_ms();
            if viewer.expired(now) {
                bail!("The screen connection expired. Connect again.");
            }
            if viewer.link_id != link.id {
                bail!("The screen helper restarted. Connect again.");
            }
            let trickle = viewer.signaling.is_some();
            if let Some(signaling) = &mut viewer.signaling {
                signaling.begin_offer()?;
            }
            (viewer.ice.clone(), trickle, viewer.tuner.profile())
        };
        let answer = Answer {
            session: session.to_owned(),
            sdp: sdp.to_owned(),
            trickle,
            display,
            ice_servers: ice.ice_servers,
            encoding: profile.encoding(),
        };
        let answered = link.call(&answer).await;
        let answered = match answered {
            Ok(answered) => answered,
            Err(error) => {
                // A helper can finish after the RPC times out. Keep retrying close until it acknowledges.
                if let Some(viewer) = self.sessions.locked().get_mut(session) {
                    viewer.state = ViewerState::Failed(Some(ScreenError::Answer));
                }
                if let Err(close_error) = self.close(session).await {
                    tracing::warn!(error = format!("{close_error:#}"), "couldn't close failed screen session");
                }
                return Err(error);
            }
        };
        let accepted = {
            let mut sessions = self.sessions.locked();
            if let Some(viewer) = sessions.get_mut(session) {
                if let Some(signaling) = &mut viewer.signaling {
                    signaling.answered()?;
                }
                if viewer.state == ViewerState::Prepared {
                    viewer.state = ViewerState::Started;
                }
                true
            } else {
                false
            }
        };
        if !accepted || !self.enabled() {
            self.close(session).await?;
            bail!("The screen closed while it was connecting.");
        }
        self.emit();
        Ok(json!({"session": session, "sdp": answered.sdp}))
    }

    pub async fn close(&self, session: &str) -> Result<()> {
        if let Some(viewer) = self.sessions.locked().get_mut(session) {
            viewer.closing = true;
            viewer.end_signaling("screen session closed");
        }
        let link = self.link.locked().clone();
        if let Some(link) = link {
            link.call(&Close { session: session.to_owned() }).await?;
        }
        self.session_closed(session);
        Ok(())
    }

    pub(super) fn session_closed(&self, session: &str) {
        if self.remove_session(session) {
            self.emit();
        }
    }

    /// The helper ended `session` because its stream failed (`error`): it ends as failed, saying why. Whether it was
    /// removed, as [`Screen::remove_session`] says.
    #[cfg(unix)]
    pub(super) fn session_failed(&self, session: &str, error: ScreenError) -> bool {
        if let Some(viewer) = self.sessions.locked().get_mut(session) {
            viewer.state = ViewerState::Failed(Some(error));
            viewer.end_signaling("screen session failed");
        }
        self.remove_session(session)
    }

    #[cfg(unix)]
    pub(super) fn session_connected(&self, session: &str) {
        if let Some(viewer) = self.sessions.locked().get_mut(session)
            && !viewer.failed()
        {
            viewer.state = ViewerState::Connected;
        }
    }

    /// A `stats` report: logs it, adds it to the session's summary, and returns the profile it was on and
    /// the one to switch to, when the selected pair's path or the link's bandwidth calls for another one.
    #[cfg(unix)]
    pub(super) fn session_stats(
        &self,
        session: &str,
        sample: &codync_screen_protocol::Sample,
    ) -> Option<(Profile, Profile)> {
        let mut sessions = self.sessions.locked();
        let viewer = sessions.get_mut(session)?;
        let path = super::quality::path_of(sample);
        super::quality::log(session, sample, path);
        viewer.summary.add(sample, path);
        let previous = viewer.tuner.profile();
        viewer.tuner.next(sample, path).map(|next| (previous, next))
    }

    /// The helper didn't apply `tried`: the session is back on `previous`, so the next report asks again.
    /// Whether it's the session's first failed `tune` (the one `host.log` keeps).
    #[cfg(unix)]
    pub(super) fn tune_failed(&self, session: &str, tried: Profile, previous: Profile) -> bool {
        self.sessions.locked().get_mut(session).is_some_and(|viewer| viewer.tuner.revert(tried, previous))
    }

    pub(super) fn remove_session(&self, session: &str) -> bool {
        let mut sessions = self.sessions.locked();
        let removed = self.end_viewers(&mut sessions, |id, _| id == session);
        // The device that took over has gone (another may still be watching, view only): control goes back to the bots.
        let mut control = self.control.locked();
        if control.user.as_ref().is_some_and(|owner| !sessions.values().any(|v| &v.owner == owner)) {
            control.user = None;
        }
        removed
    }

    /// Removes the viewers `ends` picks; every removal goes through here, so each one's watcher reports how it ended.
    /// Whether any was removed.
    pub(super) fn end_viewers(
        &self,
        sessions: &mut HashMap<String, Viewer>,
        ends: impl Fn(&str, &Viewer) -> bool,
    ) -> bool {
        let now = crate::store::now_ms();
        let gstreamer = self.status.locked().gstreamer.clone();
        let mut ended = self.ended.locked();
        let before = sessions.len();
        sessions.retain(|id, viewer| {
            let end = ends(id, viewer);
            if end {
                ended.insert(id.clone(), viewer.ended(now, gstreamer.clone()));
            }
            !end
        });
        sessions.len() < before
    }

    /// How `session` ended, once (`watch_viewer` reports it).
    pub(super) fn take_ended(&self, session: &str) -> Option<EndedViewer> {
        self.ended.locked().remove(session)
    }

    /// `owner` (a device key) takes the screen from the bots, or hands it back.
    pub fn takeover(&self, owner: &str, on: bool) {
        self.control.locked().user = on.then(|| owner.to_owned());
        self.emit();
    }

    /// Only callable from this computer (see `api/devices.rs`).
    pub async fn set_enabled(&self, store: &crate::store::Store, on: bool) -> Result<()> {
        if on && cfg!(windows) {
            anyhow::bail!("Remote screen isn't available on Windows yet.");
        }
        store.kv_set(KV_ENABLED, if on { "1" } else { "0" })?;
        *self.enabled.locked() = Some(on);
        if !on {
            let link = self.link.locked().clone();
            if let Some(link) = link
                && let Err(error) = link.call(&CloseAll {}).await
            {
                tracing::warn!(error = format!("{error:#}"), "couldn't close screen sessions");
            }
            self.end_viewers(&mut self.sessions.locked(), |_, _| true);
            // Only the remote takeover ends: a bot's turn keeps the computer lock, since on Linux X11 and Sway
            // (and Windows) bots act without Remote screen.
            self.control.locked().user = None;
        }
        self.emit();
        Ok(())
    }
}

/// Media bypasses the API, so keep checking the device lease while a viewer is connected.
pub async fn watch_viewer(hub: Arc<Hub>, session: String, owner: String) {
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let expired = {
            let sessions = hub.screen.sessions.locked();
            let Some(viewer) = sessions.get(&session) else { break };
            let now = crate::store::now_ms();
            viewer.expired(now)
        };
        if expired || !crate::api::devices::may_view_screen(&hub, &owner) || !hub.screen.enabled() {
            if let Err(error) = hub.screen.close(&session).await {
                tracing::warn!(error = format!("{error:#}"), "couldn't close expired screen session");
                continue;
            }
            break;
        }
    }
    if let Some(ended) = hub.screen.take_ended(&session) {
        let summary = Value::Object(ended.fields());
        tracing::info!(session, %summary, "screen session ended");
        crate::analytics::remote_screen_finished(&hub, &owner, &ended);
    }
}
