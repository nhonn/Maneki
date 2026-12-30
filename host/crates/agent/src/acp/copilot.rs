//! GitHub Copilot's own ACP extension: a client that asks for them is sent its raw session events
//! (`github.com/copilot/sessionEvent`). `assistant.usage` tells of each model call what the `session/prompt` answer
//! doesn't: how long the provider keeps what the call wrote to the prompt cache, and that call's tokens alone (the
//! answer's `usage` counts the session so far).

use crate::events::{Event, ModelCall, Update};
use chrono::DateTime;
use serde_json::{Value, json};
use std::time::Duration;

/// The notification each session event comes in.
pub const SESSION_EVENT: &str = "github.com/copilot/sessionEvent";
/// The event of a model call.
const USAGE: &str = "assistant.usage";

/// What `initialize`'s `clientCapabilities._meta` adds to hear of each model call ([`Event::ModelCall`]).
pub fn events_meta() -> Value {
    json!({"github.com/copilot": {"events": [USAGE]}})
}

/// The model call a notification (`method`, `params`) tells of, as an update of its session. None for anything else,
/// and for a call that isn't the conversation's own: a subagent's or a summary's has a prompt and a cache of its own.
pub fn model_call(method: &str, params: &Value) -> Option<Update> {
    let data = &params["data"];
    if method != SESSION_EVENT || params["type"] != USAGE || data["interactionType"] != "conversation-agent" {
        return None;
    }
    let tokens = |key: &str| data[key].as_u64().unwrap_or(0);
    let call = ModelCall {
        input: tokens("inputTokens"),
        cached_read: tokens("cacheReadTokens"),
        cached_write: tokens("cacheWriteTokens"),
        cached_for: cached_for(params),
    };
    Some(Update { session: Some(params["sessionId"].as_str()?.to_owned()), event: Event::ModelCall(call) })
}

/// How long the call's cache lasts: its effective time, else its policy's, else until when it is said to last. Copilot's
/// package names all three (`schemas/session-events.schema.json`), its docs the last alone; the real one was only seen
/// sending the policy's, after a write.
fn cached_for(event: &Value) -> Option<Duration> {
    let data = &event["data"];
    let stated = ["cacheTtlSeconds", "cachePolicyTtlSeconds"].iter().find_map(|key| data[key].as_u64());
    let lasts = stated.map(Duration::from_secs).or_else(|| {
        let at = |v: &Value| DateTime::parse_from_rfc3339(v.as_str()?).ok();
        let left = (at(&data["cacheExpiresAt"])? - at(&event["timestamp"])?).to_std().ok()?;
        // In whole minutes: the event comes a moment after the call the time counts from.
        Some(Duration::from_mins((left.as_secs() + 30) / 60))
    });
    lasts.filter(|time| *time >= Duration::from_mins(1))
}
