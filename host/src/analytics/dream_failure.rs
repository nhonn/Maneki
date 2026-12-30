//! Why a dreaming run failed, for `dream_failed` and `dream_ran`: categories only, never an error's text.

use serde_json::Value;

/// Why a dreaming run failed, into `p`: `failure`, as `turn_finished`'s category, and for an agent's error answer
/// (`agent_error`) `agent_reason`, as `turn_finished`'s.
pub fn why_failed(p: &mut Value, error: &anyhow::Error) {
    let (kind, rpc) = super::turns::failure_kind(error);
    p["failure"] = kind.into();
    if let Some(rpc) = rpc {
        p["agent_reason"] = super::turns::agent_reason(rpc).into();
    }
}
