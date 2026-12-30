//! Codex's approval of an MCP tool call: an MCP elicitation with an empty form, marked
//! `codex_approval_kind: mcp_tool_call`. The session asks it as a permission card on the call it is about, and sends
//! the answer back as Codex's elicitation reply.
//!
//! The request names the call's server, tool and arguments but not the call itself, which Codex started
//! (`item/started`) before asking. So the session follows each thread's running MCP calls, and an approval claims the
//! one it is about on its own thread: the call with the same arguments, else the only call of that tool still without
//! a card. One it can't tell apart gets a card of its own.

use crate::acp::UnmatchedApproval;
use crate::native::text;
use serde_json::{Map, Value, json};

/// The running MCP calls of every thread of the session (a subagent's included), from `item/started` until they
/// complete or their thread's turn ends, oldest first.
#[derive(Debug, Default)]
pub struct McpCalls(Vec<McpCall>);

#[derive(Debug)]
struct McpCall {
    id: String,
    thread: String,
    server: String,
    tool: String,
    arguments: Value,
    /// Whether an approval's card is already on it.
    claimed: bool,
}

impl McpCalls {
    /// Follows one of Codex's notifications: an MCP call that starts joins, one that completes leaves, and a thread's
    /// turn end drops that thread's calls (a stopped turn completes none of them).
    pub fn saw(&mut self, line: &Value) {
        let params = &line["params"];
        let item = &params["item"];
        match line["method"].as_str() {
            Some("item/started") if item["type"] == "mcpToolCall" => {
                let (Some(id), Some(thread), Some(server), Some(tool)) =
                    (text(&item["id"]), text(&params["threadId"]), text(&item["server"]), text(&item["tool"]))
                else {
                    return;
                };
                if self.0.iter().all(|c| c.id != id) {
                    let arguments = item["arguments"].clone();
                    self.0.push(McpCall { id, thread, server, tool, arguments, claimed: false });
                }
            }
            Some("item/completed") => self.0.retain(|c| item["id"] != *c.id),
            Some("turn/completed") => self.0.retain(|c| params["threadId"] != *c.thread),
            _ => {}
        }
    }

    /// The call on `thread` an approval of `server`'s `tool` with `arguments` is about, now carrying its card: the
    /// oldest one without a card and with the same arguments, else the only one without a card. Why none, when it
    /// can't tell. A request that names no server or tool is about none.
    pub fn claim(
        &mut self,
        thread: &str,
        server: &Value,
        tool: &Value,
        arguments: &Value,
    ) -> Result<String, UnmatchedApproval> {
        let running = self.0.iter_mut();
        let mut open: Vec<&mut McpCall> =
            running.filter(|c| !c.claimed && c.thread == thread && *server == c.server && *tool == c.tool).collect();
        let at = match (open.iter().position(|c| c.arguments == *arguments), open.len()) {
            (Some(same), _) => same,
            (None, 1) => 0,
            (None, 0) => return Err(UnmatchedApproval::NoCall),
            (None, _) => return Err(UnmatchedApproval::Ambiguous),
        };
        let call = open.swap_remove(at);
        call.claimed = true;
        Ok(call.id.clone())
    }
}

/// Whether an MCP elicitation is Codex's own approval of a tool call: marked so, with nothing to fill in.
pub fn is_tool_approval(params: &Value) -> bool {
    params["_meta"]["codex_approval_kind"] == "mcp_tool_call"
        && params["requestedSchema"]["properties"].as_object().is_none_or(Map::is_empty)
}

/// Whether Codex's MCP tool approval offers to remember the answer for the session (its `persist`).
pub fn offers_session(meta: &Value) -> bool {
    let persist = &meta["persist"];
    persist == "session" || persist.as_array().is_some_and(|p| p.iter().any(|m| m == "session"))
}

/// Codex's reply to its MCP tool approval for the option picked: "for this session" only where its `persist` offers
/// it (else once); a refusal declines, a cancelled card cancels.
pub fn reply(picked: Option<&str>, meta: &Value) -> Value {
    match picked {
        Some("allow-always") if offers_session(meta) => {
            json!({"action": "accept", "content": null, "_meta": {"persist": "session"}})
        }
        Some("allow-once" | "allow-always") => json!({"action": "accept", "content": null, "_meta": null}),
        Some(_) => json!({"action": "decline", "content": null, "_meta": null}),
        None => json!({"action": "cancel", "content": null, "_meta": null}),
    }
}
