//! What the app counts, as the host's `track` takes it (`host/src/analytics/reported.rs`). Never a name, an address or
//! anything else that says which computer.

use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Install,
    Start,
    OpenBrowser,
    Approve,
    Deny,
    CheckUpdate,
    SetAutomaticUpdates,
    Update,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    AppOpened,
    CompanionAction { action: Action, outcome: &'static str },
    SshConnectProblem { problem: &'static str },
    SshKexGap { reason: &'static str },
}

impl Event {
    pub fn action(action: Action, worked: bool) -> Self {
        Self::CompanionAction { action, outcome: if worked { "done" } else { "failed" } }
    }

    pub fn body(&self) -> Value {
        let mut body = json!(self);
        body["app"] = "companion".into();
        body
    }
}
