//! What an agent said about a tool call before, put back where a later message leaves it out. In ACP a field a tool
//! call's update or a permission request's `toolCall` leaves out is unchanged, and agents do leave them out: an update
//! that only moves a call on (Codync's own adapters send a status or new output alone) or a permission request's
//! `toolCall` with only its id, title and input. Filled in here, every
//! message says it whole, so the events need no state.

use serde_json::{Map, Value};
use std::collections::{HashMap, VecDeque};

/// How many tool calls are remembered, the oldest forgotten first.
const KEPT: usize = 256;
/// The `_meta.claudeCode` keys that say whose a call is, which every update of it is read for.
const IDENTITY: [&str; 2] = ["toolName", "parentToolUseId"];

/// What the tool calls of one agent said so far.
#[derive(Default)]
pub(crate) struct Calls {
    known: HashMap<String, Known>,
    order: VecDeque<String>,
}

/// What one tool call said: its identity keys, its kind and its last content that showed a file change.
// ponytail: keeps the last diff of each of the last 256 calls, for an approval card; drop it once the adapter sends
// the permission request's own content.
#[derive(Default)]
struct Known {
    identity: Map<String, Value>,
    kind: Option<Value>,
    diff: Option<Value>,
}

impl Calls {
    /// A `session/update`'s `params`: a tool call's update gets back the identity keys it left out.
    pub(crate) fn update(&mut self, params: &mut Value) {
        let Some(u) = params.get_mut("update").filter(|u| u.is_object()) else { return };
        let started = u["sessionUpdate"] == "tool_call";
        if !started && u["sessionUpdate"] != "tool_call_update" {
            return;
        }
        let Some(id) = u["toolCallId"].as_str().map(str::to_owned) else { return };
        let known = self.remember(id);
        if started {
            *known = Known::default();
        }
        if let Some(kind) = u.get("kind").filter(|k| !k.is_null()) {
            known.kind = Some(kind.clone());
        }
        if u["content"].as_array().is_some_and(|items| items.iter().any(|i| i["type"] == "diff")) {
            known.diff = Some(u["content"].clone());
        }
        let claude = &u["_meta"]["claudeCode"];
        for key in IDENTITY {
            if let Some(value) = claude.get(key) {
                known.identity.insert(key.to_owned(), value.clone());
            }
        }
        if known.identity.is_empty() {
            return;
        }
        let identity = known.identity.clone();
        if !u["_meta"].is_object() {
            u["_meta"] = Value::Object(Map::new());
        }
        if !u["_meta"]["claudeCode"].is_object() {
            u["_meta"]["claudeCode"] = Value::Object(Map::new());
        }
        if let Some(claude) = u["_meta"]["claudeCode"].as_object_mut() {
            for (key, value) in identity {
                claude.entry(key).or_insert(value);
            }
        }
    }

    /// A `session/request_permission`'s `params`: its `toolCall` gets back the kind and the file change it left out.
    pub(crate) fn permission(&self, params: &mut Value) {
        let Some(tool) = params.get_mut("toolCall").and_then(Value::as_object_mut) else { return };
        let Some(known) = tool.get("toolCallId").and_then(Value::as_str).and_then(|id| self.known.get(id)) else {
            return;
        };
        for (key, value) in [("kind", &known.kind), ("content", &known.diff)] {
            if let Some(value) = value
                && tool.get(key).is_none_or(Value::is_null)
            {
                tool.insert(key.to_owned(), value.clone());
            }
        }
    }

    fn remember(&mut self, id: String) -> &mut Known {
        if !self.known.contains_key(&id) {
            if self.order.len() == KEPT
                && let Some(oldest) = self.order.pop_front()
            {
                self.known.remove(&oldest);
            }
            self.order.push_back(id.clone());
        }
        self.known.entry(id).or_default()
    }
}
