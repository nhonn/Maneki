//! A pipeline's errors, which GStreamer only posts on its bus: without reading them a stream whose capture or
//! encoder broke still counts as live. Each error is told as one of a few fixed kinds, never its text, which can
//! hold paths and device names.

use crate::viewer::encoding::ENCODERS;
use codync_screen_protocol::StreamFailure;
use gst::prelude::*;

/// Calls `failed` once, from a GStreamer thread, for the first error `pipeline` posts that ends its stream.
pub fn watch(pipeline: &gst::Pipeline, failed: impl Fn(StreamFailure) + Send + Sync + 'static) {
    let Some(bus) = pipeline.bus() else { return };
    let once = std::sync::Once::new();
    bus.set_sync_handler(move |_, message| {
        if let gst::MessageView::Error(error) = message.view()
            && let Some(failure) = failure(error.src())
        {
            tracing::warn!(kind = ?failure, "screen pipeline error");
            once.call_once(|| failed(failure));
        }
        gst::BusSyncReply::Drop
    });
}

/// The kind of an error posted by `src`; None for one that ends nothing. An SCTP error only follows its peer going
/// away (a viewer that left posts "SCTP association went into error state"): the connection's own state reports
/// that, so it isn't the stream failing.
fn failure(src: Option<&gst::Object>) -> Option<StreamFailure> {
    // The shared X capture's outputs are built without a factory (`x11/capture.rs`).
    if src.is_some_and(ObjectExt::is::<gst_app::AppSrc>) {
        return Some(StreamFailure::Capture);
    }
    let factory = src
        .and_then(|o| o.downcast_ref::<gst::Element>())
        .and_then(gst::Element::factory)
        .map(|f| f.name().to_string());
    // Inside webrtcbin, the elements' parents' names are all its own: look at the element itself.
    Some(match factory.as_deref() {
        Some(name) if name.starts_with("sctp") => return None,
        Some(name) if ENCODERS.contains(&name) => StreamFailure::Encode,
        Some("pipewiresrc" | "ximagesrc" | "appsrc") => StreamFailure::Capture,
        _ => StreamFailure::Pipeline,
    })
}
