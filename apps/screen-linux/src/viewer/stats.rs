//! A session's `stats` for the host (see `host/src/screen/quality.rs`): the selected ICE pair, RTT, loss
//! and keyframe requests, once connected and every 5 seconds after. `webrtcbin` has no frame rate or size.

use crate::Helper;
use codync_screen_protocol::{Notification, Sample};
use gst::prelude::*;
use std::sync::Arc;
use std::time::Duration;

/// Reports while `peer` is still `id`'s live session.
pub(crate) fn watch(helper: Arc<Helper>, id: String, peer: gst::Element) {
    tokio::spawn(async move {
        while helper.sessions.is_live(&id, &peer).await {
            if let Some(sample) = sample(&peer).await {
                let (session, sample) = (id.clone(), Box::new(sample));
                if helper
                    .notify(&Notification::Stats { session, sample })
                    .is_err()
                {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

async fn sample(peer: &gst::Element) -> Option<Sample> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let promise = gst::Promise::with_change_func(move |reply| {
        let _ = tx.send(reply.ok().flatten().map(ToOwned::to_owned));
    });
    peer.emit_by_name::<()>("get-stats", &[&None::<gst::Pad>, &promise]);
    let report = tokio::time::timeout(Duration::from_secs(2), rx)
        .await
        .ok()?
        .ok()??;
    Some(read(&report))
}

/// The host's fields from one `get-stats` reply.
pub(crate) fn read(report: &gst::StructureRef) -> Sample {
    use gst_webrtc::WebRTCStatsType as Type;
    let all: Vec<gst::Structure> = report
        .iter()
        .filter_map(|(_, v)| v.get::<gst::Structure>().ok())
        .collect();
    let of = |kind: Type| {
        all.iter()
            .find(|s| s.get::<Type>("type").ok() == Some(kind))
    };
    let by_id = |id: Option<String>| {
        let id = id?;
        all.iter()
            .find(|s| s.get::<String>("id").ok().as_deref() == Some(&id))
    };
    let mut out = Sample::default();
    // webrtcbin keeps a candidate pair only for the selected one.
    if let Some(pair) = of(Type::CandidatePair) {
        if let Some(local) = by_id(text(pair, "local-candidate-id")) {
            out.local_type = text(local, "candidate-type");
            out.local_address = text(local, "address");
            out.local_protocol = text(local, "relay-protocol").or_else(|| text(local, "protocol"));
        }
        if let Some(remote) = by_id(text(pair, "remote-candidate-id")) {
            out.remote_type = text(remote, "candidate-type");
            out.remote_address = text(remote, "address");
        }
    }
    if let Some(rtp) = of(Type::OutboundRtp) {
        out.packets_sent = number(rtp, "packets-sent");
        out.pli = number(rtp, "pli-count");
    }
    if let Some(rr) = of(Type::RemoteInboundRtp) {
        out.packets_lost = number(rr, "packets-lost");
        out.fraction_lost = number(rr, "fraction-lost");
        out.rtt_ms = number(rr, "round-trip-time").map(|s| s * 1000.0);
    }
    out
}

/// A string field, or an enum's nick (`host`, `srflx`, `udp`, …).
fn text(s: &gst::StructureRef, name: &str) -> Option<String> {
    let v = s.value(name).ok()?;
    v.get::<String>().ok().or_else(|| {
        let nick = gst::glib::EnumValue::from_value(v)?.1.nick().to_owned();
        Some(nick)
    })
}

/// A numeric field of any of the types webrtcbin's versions use.
fn number(s: &gst::StructureRef, name: &str) -> Option<f64> {
    let v = s.value(name).ok()?;
    v.get::<u64>()
        .ok()
        .map(|n| n as f64)
        .or_else(|| v.get::<i64>().ok().map(|n| n as f64))
        .or_else(|| v.get::<u32>().ok().map(f64::from))
        .or_else(|| v.get::<i32>().ok().map(f64::from))
        .or_else(|| v.get::<f64>().ok())
}
