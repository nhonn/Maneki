//! Native ICE state notifications run on GStreamer's threads, outside Tokio.

use crate::Helper;
use gst::prelude::*;
use std::sync::Arc;

pub(super) fn observe(peer: &gst::Element, id: String, helper: &Arc<Helper>) {
    let runtime = tokio::runtime::Handle::current();
    let helper = Arc::downgrade(helper);
    peer.connect_notify(Some("ice-connection-state"), move |peer, _| {
        let state = peer.property::<gst_webrtc::WebRTCICEConnectionState>("ice-connection-state");
        let Some(helper) = helper.upgrade() else {
            return;
        };
        let id = id.clone();
        let peer = peer.clone();
        runtime.spawn(async move { changed(&helper, &id, &peer, state).await });
    });
}

async fn changed(
    helper: &Arc<Helper>,
    id: &str,
    peer: &gst::Element,
    state: gst_webrtc::WebRTCICEConnectionState,
) {
    use gst_webrtc::WebRTCICEConnectionState as Ice;
    match state {
        Ice::Connected | Ice::Completed => helper.connected(id, peer).await,
        Ice::Failed | Ice::Closed => helper.ended_peer(id, peer).await,
        // A disconnected connection may recover without renegotiating.
        _ => {}
    }
}
