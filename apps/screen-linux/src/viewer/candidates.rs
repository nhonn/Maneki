//! Ordered ICE candidates: out from GStreamer's signaling callbacks, in from the host.

use crate::Helper;
use anyhow::{Result, anyhow};
use codync_screen_protocol::{Candidate, Candidates, Notification};
use gst::prelude::*;
use std::sync::{Arc, Mutex};

pub(super) fn observe(webrtc: &gst::Element, id: &str, helper: &Arc<Helper>) {
    let state = Arc::new(Mutex::new(Candidates::default()));
    let runtime = tokio::runtime::Handle::current();
    let emit = Arc::new({
        let id = id.to_owned();
        let helper = Arc::downgrade(helper);
        move |candidate: Result<Candidate>| {
            let Some(helper) = helper.upgrade() else {
                return;
            };
            // Both callback kinds enter one FIFO synchronously; no spawned task can reorder them.
            let mut state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let sent = candidate.and_then(|candidate| {
                state.accept(&candidate).map_err(anyhow::Error::msg)?;
                let session = id.clone();
                helper.notify(&Notification::Candidate { session, candidate })
            });
            if let Err(error) = sent {
                tracing::warn!(%error, "screen candidate exchange failed");
                let _guard = runtime.enter();
                helper.ended(&id);
            }
        }
    });
    webrtc.connect("on-ice-candidate", false, {
        let emit = emit.clone();
        move |values| {
            match (values[1].get::<u32>(), values[2].get::<String>()) {
                // webrtcbin emits an empty end-of-candidates marker for each
                // transport. Aggregate gathering-state Complete below ends the
                // wire exchange only after every transport has finished.
                (Ok(_), Ok(candidate)) if candidate.is_empty() => {}
                (Ok(sdp_m_line_index), Ok(candidate)) => emit(Ok(Candidate::Candidate {
                    candidate,
                    sdp_m_line_index,
                    sdp_mid: None,
                })),
                _ => emit(Err(anyhow!("malformed native ICE candidate"))),
            }
            None
        }
    });
    webrtc.connect_notify(Some("ice-gathering-state"), move |peer, _| {
        if peer.property::<gst_webrtc::WebRTCICEGatheringState>("ice-gathering-state")
            == gst_webrtc::WebRTCICEGatheringState::Complete
        {
            emit(Ok(Candidate::Complete));
        }
    });
}
