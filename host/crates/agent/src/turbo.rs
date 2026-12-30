//! Antigravity's Turbo: the official `agy acp --dangerously-skip-permissions` launch flag, not an ACP mode the session
//! can switch to. A bot keeps it under the cross-agent id for a mode that never asks ([`BYPASS`], Claude's id for its
//! own `--dangerously-skip-permissions`); "Turbo" is only the name clients show for it on Antigravity.

use crate::modes::BYPASS;
use serde_json::{Value, json};

/// The agent whose official CLI has the flag.
pub const BACKEND: &str = "antigravity";

/// The CLI flag that makes official `agy acp` run every command without asking.
pub const SKIP_PERMISSIONS: &str = "--dangerously-skip-permissions";

/// What clients see for Turbo, when the agent doesn't already list a mode by its id.
// interface-text-ok: one of the agent's own modes, which every app shows as the agent lists them
pub fn mode() -> Value {
    json!({
        "id": BYPASS,
        "name": "Turbo",
        "description": "Runs every command without asking (agy's --dangerously-skip-permissions).",
    })
}

/// Appends Turbo to a mode catalog once, by id (never by name), leaving an agent's own entry untouched.
pub fn append_to(catalog: &mut Value) {
    let Some(modes) = catalog["modes"].as_array_mut().filter(|modes| !modes.is_empty()) else { return };
    if modes.iter().all(|m| m["id"] != BYPASS) {
        modes.push(mode());
    }
}

/// Whether a bot of agent `backend` in `mode` wants Turbo: Antigravity in the mode that never asks.
pub fn is_mode(backend: &str, mode: Option<&str>) -> bool {
    backend == BACKEND && mode == Some(BYPASS)
}
