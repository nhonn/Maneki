//! Codync's own tools by the names each agent writes for them. Most title an MCP call `mcp__<server>__<tool>`
//! ([`super::tool_label::parse`]); these write it their own way, so the call is read against Codync's servers and tools.
//! Each way counts only on the agent that writes it ([`Spelling::of`]) and only where that agent itself writes it, never
//! from words the model chose: what a label says is what the user approves.

use super::tool_input;
use maneki_agent::mcp_names::{Renamed, name_of};
use serde_json::Value;
use std::borrow::Cow;

/// Codync's own MCP servers.
const SERVERS: [&str; 10] =
    ["chat", "team", "manage", "maneki", "memory", "routines", "workflows", "connectors", "computer", "composio"];

/// Codync's server and its tool in `action`, OpenCode's `<server>_<tool>`, the server as the agent knows it.
pub fn own_server<'a>(action: &'a str, renamed: &'a Renamed) -> Option<(&'a str, &'a str)> {
    SERVERS.into_iter().find_map(|server| {
        let name = name_of(renamed, server);
        Some((name, action.strip_prefix(name)?.strip_prefix('_')?))
    })
}

/// How an agent writes a call of an MCP tool, when not as `mcp__<server>__<tool>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spelling {
    /// `MCP Tool read_memory`, the server and tool named in the arguments (`ServerName`, `ToolName`).
    Antigravity,
    /// `memory-read_memory`.
    Copilot,
    /// `read_memory(file: MEMORY.md)`, the server named only in the call's id:
    /// `mcp_memory_read_memory__mcp_memory_read_memory_1797765248548_0`.
    Gemini,
    /// `memory: read memory · MEMORY.md`.
    Goose,
    /// `mcp__editor_memory_6050ea2f__read_memory`, the server's name in one of its own.
    Hermes,
    /// `memory_read_memory`.
    Kilo,
    /// `[js] Calling read_memory` over a line of code that makes the call: `await tool.mcp__memory_read_memory({…})`, or
    /// `await chat.send_message({…})` for a server with more than 12 tools (19.8.2).
    OhMyPi,
    /// `execute`, with a line of code that makes the call: `await tools.memory.read_memory({…})`.
    OpenCode,
    /// `read_memory (memory MCP Server): {"file":"MEMORY.md"}`.
    Qwen,
}

/// A tool call as its agent reports it, `input` its whole arguments.
pub struct Call<'a> {
    pub title: &'a str,
    pub kind: Option<&'a str>,
    pub id: &'a str,
    pub input: &'a Value,
}

/// A call of one of Codync's tools: its server as Codync names it, the tool, and its arguments.
#[derive(Debug, PartialEq)]
pub struct OwnCall<'a> {
    pub server: &'static str,
    pub tool: String,
    pub input: Cow<'a, Value>,
}

impl Spelling {
    pub fn of(backend: &str) -> Option<Self> {
        Some(match backend {
            "antigravity" => Self::Antigravity,
            "copilot" => Self::Copilot,
            "gemini" => Self::Gemini,
            "goose" => Self::Goose,
            "hermes" => Self::Hermes,
            "kilo" => Self::Kilo,
            "omp" => Self::OhMyPi,
            "opencode" => Self::OpenCode,
            "qwen" => Self::Qwen,
            _ => return None,
        })
    }

    /// The tool of Codync's that `call` is. `known` says whether a server has a tool; only those count.
    pub fn read<'a>(
        self,
        call: &Call<'a>,
        renamed: &Renamed,
        known: impl Fn(&str, &str) -> bool,
    ) -> Option<OwnCall<'a>> {
        SERVERS.into_iter().find_map(|server| {
            let (tool, input) = self.call_of(call, name_of(renamed, server))?;
            known(server, &tool).then(|| OwnCall { server, tool: tool.into_owned(), input })
        })
    }

    /// Whether a call is read from its code, which its entry keeps only the start of.
    pub fn in_code(self) -> bool {
        matches!(self, Self::OhMyPi | Self::OpenCode)
    }

    /// The tool of the server the agent knows as `server` that `call` names, and its arguments.
    fn call_of<'a>(self, call: &Call<'a>, server: &str) -> Option<(Cow<'a, str>, Cow<'a, Value>)> {
        let (title, input) = (call.title.trim(), call.input);
        match self {
            Self::Antigravity => {
                let tool = title.strip_prefix("MCP Tool ")?;
                let named = input["ServerName"] == server && input["ToolName"] == tool;
                return named.then(|| (tool.into(), Cow::Borrowed(&input["Arguments"])));
            }
            Self::OhMyPi | Self::OpenCode => {
                let written = if self == Self::OpenCode { title == "execute" } else { title.starts_with('[') };
                let code = input["code"].as_str().filter(|_| written)?;
                let (tool, arguments) = self.only_call(code, server)?;
                return Some((tool.into(), Cow::Owned(tool_input::kept(&arguments).unwrap_or_default())));
            }
            _ => {}
        }
        // The rest name it in the title, which for a command can be the model's words for it.
        if call.kind == Some("execute") {
            return None;
        }
        let after = |separator: char| title.strip_prefix(server)?.strip_prefix(separator);
        let tool = match self {
            Self::Copilot => after('-')?.into(),
            Self::Kilo => after('_')?.into(),
            // The tool's name in words, then its subject.
            Self::Goose => after(':')?.trim_start().split(" · ").next()?.trim().replace(' ', "_").into(),
            Self::Hermes => hermes(title, server)?.into(),
            Self::Qwen => {
                let (tool, rest) = title.split_once(" (")?;
                rest.strip_prefix(server)?.strip_prefix(" MCP Server)")?;
                tool.into()
            }
            Self::Gemini => {
                let (name, _) = call.id.strip_prefix("mcp_")?.split_once("__")?;
                name.strip_prefix(server)?.strip_prefix('_')?.into()
            }
            Self::Antigravity | Self::OhMyPi | Self::OpenCode => return None,
        };
        Some((tool, Cow::Borrowed(input)))
    }

    /// The tool and arguments of `code` that only calls one tool of `server`, with its arguments written out as JSON.
    /// Anything more is work the user should see as the agent wrote it.
    fn only_call<'a>(self, code: &'a str, server: &str) -> Option<(&'a str, Value)> {
        let code = code.trim();
        let code = code.strip_prefix("return ").unwrap_or(code).strip_prefix("await ")?;
        let call = if self == Self::OpenCode {
            code.strip_prefix("tools.")?.strip_prefix(server)?.strip_prefix('.')?
        } else if let Some(call) = code.strip_prefix("tool.mcp__") {
            call.strip_prefix(server)?.strip_prefix('_')?
        } else {
            code.strip_prefix(server)?.strip_prefix('.')?
        };
        let (tool, arguments) = call.split_once('(')?;
        let arguments = arguments.trim_end().trim_end_matches(';').strip_suffix(')')?.trim();
        let arguments = if arguments.is_empty() { Value::Null } else { serde_json::from_str(arguments).ok()? };
        Some((tool, arguments))
    }
}

/// The tool in Hermes's `mcp__editor_<server>_<hash>__<tool>`.
fn hermes<'a>(title: &'a str, server: &str) -> Option<&'a str> {
    let rest = title.strip_prefix("mcp__editor_")?.strip_prefix(server)?.strip_prefix('_')?;
    let (hash, tool) = rest.split_once("__")?;
    hash.chars().all(|c| c.is_ascii_hexdigit()).then_some(tool)
}

/// The server of Codync's that a call names (`mcp__memory…`, `tools.memory.…`) without being read as one of its tools:
/// a name no agent wrote before, or code that does more than the call.
pub fn unread(title: &str, input: &Value, renamed: &Renamed) -> Option<&'static str> {
    let code = input["code"].as_str().unwrap_or_default();
    SERVERS.into_iter().find(|server| {
        let name = name_of(renamed, server);
        let names = [format!("mcp__{name}_"), format!("tools.{name}."), format!("await {name}.")];
        names.iter().any(|name| title.contains(name.as_str()) || code.contains(name.as_str()))
    })
}
