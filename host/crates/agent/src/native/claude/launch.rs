//! The command line one session's Claude Code starts with, from what an ACP client asks of the session
//! (`session/new`, `session/load`, `session/resume` or `session/fork`): its folder, MCP servers, more folders, and Codync's `_meta`
//! (`systemPrompt.append`, `claudeCode.options.settings` and `extraArgs`; see `acp::claude::session_meta`).

use super::launch_files::FileArg;
use serde_json::{Map, Value, json};

/// Whether the session starts new, continues one Claude Code saved, or begins as a copy of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start<'a> {
    New,
    Resume,
    /// A new session holding this one's conversation; that one stays as it is, even in the middle of a turn.
    Fork(&'a str),
}

/// The arguments for `claude` running session `id`: short ones without a line break, which any launcher passes on. Its
/// texts are [`files`].
pub fn args(id: &str, start: Start<'_>, params: &Value, bypass_allowed: bool) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--permission-prompt-tool",
        "stdio",
    ]
    .map(str::to_owned)
    .into();
    match start {
        Start::New => args.extend(["--session-id".to_owned(), id.to_owned()]),
        Start::Resume => args.extend(["--resume".to_owned(), id.to_owned()]),
        Start::Fork(source) => {
            args.extend(["--resume", source, "--fork-session", "--session-id", id].map(str::to_owned));
        }
    }
    // Lets a client switch to `bypassPermissions` later; it doesn't start in it. Claude Code refuses it to root outside a sandbox.
    if bypass_allowed {
        args.push("--allow-dangerously-skip-permissions".to_owned());
    }
    let meta = &params["_meta"];
    if meta["systemPrompt"]["excludeDynamicSections"] == true {
        args.push("--exclude-dynamic-system-prompt-sections".to_owned());
    }
    let options = &meta["claudeCode"]["options"];
    if let Some(tools) = options["tools"].as_array() {
        let names: Vec<&str> = tools.iter().filter_map(Value::as_str).collect();
        args.extend(["--tools".to_owned(), names.join(",")]);
    }
    if let Some(sources) = options["settingSources"].as_array() {
        let names: Vec<&str> = sources.iter().filter_map(Value::as_str).collect();
        args.extend(["--setting-sources".to_owned(), names.join(",")]);
    }
    if options["persistSession"] == false {
        args.push("--no-session-persistence".to_owned());
    }
    if let Some(model) = options["model"].as_str() {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    for (flag, value) in options["extraArgs"].as_object().into_iter().flatten() {
        args.push(format!("--{flag}"));
        match value {
            Value::String(v) => args.push(v.clone()),
            Value::Null | Value::Bool(true) => {}
            other => args.push(other.to_string()),
        }
    }
    args
}

/// The texts session `params` starts with, each for a file of its own: they run to any length and lines, and the MCP
/// servers may carry keys.
pub fn files(params: &Value, bypass_allowed: bool) -> Vec<FileArg> {
    let meta = &params["_meta"];
    let options = &meta["claudeCode"]["options"];
    let mut files = Vec::new();
    // A string replaces Claude Code's own prompt (a one-off job's); `append` adds to it (a bot's instructions).
    if let Some(system) = meta["systemPrompt"].as_str() {
        files.push(FileArg { flag: "--system-prompt-file", name: "system-prompt.md", text: system.to_owned() });
    }
    if let Some(append) = meta["systemPrompt"]["append"].as_str().filter(|s| !s.is_empty()) {
        files.push(FileArg { flag: "--append-system-prompt-file", name: "instructions.md", text: append.to_owned() });
    }
    if let Some(settings) = settings(options, &params["additionalDirectories"], bypass_allowed) {
        files.push(FileArg { flag: "--settings", name: "settings.json", text: settings.to_string() });
    }
    if let Some(servers) = mcp_config(&params["mcpServers"]) {
        files.push(FileArg { flag: "--mcp-config", name: "mcp.json", text: servers.to_string() });
    }
    files
}

/// The variables `claudeCode.options.env` adds to Claude Code's environment (a one-off job's: the env of the login's
/// `settings.json`, where a gateway's address and token may be, #772), kept off the command line; string values only.
pub fn env(params: &Value) -> Vec<(String, String)> {
    let env = params["_meta"]["claudeCode"]["options"]["env"].as_object();
    env.into_iter().flatten().filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned()))).collect()
}

/// The `--settings` value: Codync's own, plus the session's more `folders`, and `disableBypassPermissionsMode` when
/// Bypass isn't allowed (a `bypassPermissions` default in the user's settings would make Claude Code exit; this starts
/// it in `default`).
///
/// The folders go in `permissions.additionalDirectories`, which gives Claude Code their files alone: it reads and edits
/// them like its own folder's, and takes no skills, commands, agents or settings from them
/// (<https://code.claude.com/docs/en/permissions#additional-directories-grant-file-access-not-configuration>). What a
/// session uses of a folder's agent config is the app's to bring in ([`crate::project_config`]).
fn settings(options: &Value, folders: &Value, bypass_allowed: bool) -> Option<Value> {
    let own = &options["settings"];
    let mut settings = own.as_object().cloned().unwrap_or_default();
    let mut permissions = own["permissions"].as_object().cloned().unwrap_or_default();
    let listed = own["permissions"]["additionalDirectories"].as_array().into_iter().flatten();
    let given = folders.as_array().into_iter().flatten().filter(|folder| folder.is_string());
    let all: Vec<&Value> = listed.chain(given).collect();
    if !all.is_empty() {
        permissions.insert("additionalDirectories".to_owned(), json!(all));
    }
    if !bypass_allowed {
        permissions.insert("disableBypassPermissionsMode".to_owned(), json!("disable"));
    }
    if !permissions.is_empty() {
        settings.insert("permissions".to_owned(), permissions.into());
    }
    (!settings.is_empty()).then_some(Value::Object(settings))
}

/// ACP's `mcpServers` as Claude Code's `--mcp-config` (`{"mcpServers": {name: …}}`); `None` when there are none.
fn mcp_config(servers: &Value) -> Option<Value> {
    let mut out = Map::new();
    for server in servers.as_array().into_iter().flatten() {
        let Some(name) = server["name"].as_str() else { continue };
        let config = match server["type"].as_str() {
            Some(kind @ ("http" | "sse")) => {
                json!({"type": kind, "url": server["url"], "headers": pairs(&server["headers"])})
            }
            _ => json!({"command": server["command"], "args": server["args"], "env": pairs(&server["env"])}),
        };
        out.insert(name.to_owned(), config);
    }
    (!out.is_empty()).then(|| json!({"mcpServers": out}))
}

/// ACP's `[{name, value}]` as an object.
fn pairs(list: &Value) -> Value {
    let pairs = list.as_array().into_iter().flatten();
    Value::Object(pairs.filter_map(|p| Some((p["name"].as_str()?.to_owned(), p["value"].clone()))).collect())
}
