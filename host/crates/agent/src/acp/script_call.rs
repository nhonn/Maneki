//! Which action a request is about when a script made the call. OpenCode's Code Mode runs a script in its `execute`
//! tool, and every call the script makes asks by itself, on the script's own tool call: each request says the script,
//! and up to 2.6.7 nothing of the call that asks. Two ways to say it are proposed upstream, neither released
//! (docs/upstream-agents/opencode.md, "Code Mode approvals"): [`from_details`] and [`from_parent`] read one each, and
//! whichever loses is deleted once OpenCode ships the other.

use serde_json::Value;

/// OpenCode's tool that runs a script.
const SCRIPT_TOOL: &str = "execute";
/// `_meta` of a request on the script's call that adds the action (anomalyco/opencode#67581).
const DETAILS: &str = "opencode/codemode-permission";
/// `_meta` of a request on a call of its own that names the script's (anomalyco/opencode#67595).
const PARENT: &str = "opencode/parent-tool-call";

/// The call inside a script that a request is about, as far as the agent says.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ScriptCall {
    /// What it does, by OpenCode's name for the permission: `shell`, `edit`, an MCP tool as `<server>_<tool>`.
    pub action: Option<String>,
    /// The MCP server and its tool, when the agent names them apart.
    pub mcp: Option<(String, String)>,
    /// What it does it with. `None` when the agent sent nothing: the action alone doesn't say which call it is.
    pub input: Option<Value>,
    /// The script's own tool call, when the request is on another.
    pub script: Option<String>,
}

impl ScriptCall {
    /// What a request's `toolCall` says of the call in a script it is about; `None` when no script made it.
    pub(super) fn parse(tool: &Value) -> Option<Self> {
        from_details(tool).or_else(|| from_parent(tool)).or_else(|| unsaid(tool))
    }

    /// Whether the agent says which call it is: what it does, and with what.
    pub const fn told(&self) -> bool {
        self.action.is_some() && self.input.is_some()
    }
}

/// `{requestID, action, input, mcp?: {server, tool}}` beside the script's own title and input.
fn from_details(tool: &Value) -> Option<ScriptCall> {
    let details = Some(&tool["_meta"][DETAILS]).filter(|details| details.is_object())?;
    let mcp = name(&details["mcp"]["server"]).zip(name(&details["mcp"]["tool"]));
    Some(ScriptCall {
        action: name(&details["action"]),
        input: said(&details["input"], mcp.is_some()),
        mcp,
        script: None,
    })
}

/// The nested call as the request's own tool call: `name` its action, `rawInput` what its permission says of it (an MCP
/// call's arguments under `input`).
fn from_parent(tool: &Value) -> Option<ScriptCall> {
    let script = tool["_meta"][PARENT].as_str()?;
    let raw = &tool["rawInput"];
    let arguments = raw["input"].is_object();
    Some(ScriptCall {
        action: name(&tool["name"]),
        mcp: None,
        input: said(if arguments { &raw["input"] } else { raw }, arguments),
        script: Some(script.to_owned()),
    })
}

/// Only the script: OpenCode names the tool on the request (`name`) and sends the script as its input.
fn unsaid(tool: &Value) -> Option<ScriptCall> {
    (tool["name"] == SCRIPT_TOOL && tool["rawInput"]["code"].is_string()).then(ScriptCall::default)
}

/// A name exactly as the agent wrote it, when it isn't empty.
fn name(value: &Value) -> Option<String> {
    value.as_str().filter(|name| !name.is_empty()).map(str::to_owned)
}

/// `input` where it says something: empty only when it is a tool's own `arguments`, one called with none.
fn said(input: &Value, arguments: bool) -> Option<Value> {
    input.as_object().filter(|map| arguments || !map.is_empty()).map(|_| input.clone())
}
