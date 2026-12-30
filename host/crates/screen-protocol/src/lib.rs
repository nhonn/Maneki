//! What `maneki-host` and its screen helpers (Codync Screen on macOS, `maneki-screen` on Linux) say on
//! `~/.codync/screen.sock`: newline-delimited JSON-RPC 2.0, requests from the host, notifications from the helper.
//!
//! Both Rust sides use these types, so they can't disagree. The Swift helper can't link them: change a message
//! here and in `apps/screen-macos` together.
//!
//! The viewer's own input goes straight to the helper over WebRTC data channels (`input-fast`, unordered, for moves
//! and scrolls; `input`, reliable, for the rest) and isn't part of this.

mod candidate;
mod notification;
mod request;

pub use candidate::{Candidate, Candidates, MAX_CANDIDATES};
pub use notification::{
    Display, Notification, Placement, PortalGrant, Refusal, Sample, SessionState, Status, StreamFailure,
};
pub use request::{
    Answer, Answered, Call, Close, CloseAll, Done, DriverCall, DriverTools, Encoding, FocusedField, FocusedFieldReply,
    IceServer, Input, InputEvent, Modifier, MouseButton, Permission, PutCandidate, Request, RequestPermission,
    Screenshot, ScreenshotReply, ToolList, Tune,
};

/// Raised when a message changes in a way the other side can't read. A helper says its own in `status`; one that says
/// none (Codync Screen, which no change has touched) speaks 1.
pub const PROTOCOL: u32 = 1;
