//! Each harness's own MCP servers: the ones its user set up in its config files, its plugins' and its account's
//! connectors. An app whose sessions must reach only the servers it sends leaves them out of a launch, each by the
//! harness's own switch for one run; the user's files stay as they are.
//!
//! - Claude Code: `--strict-mcp-config` keeps the session's servers alone ([`claude_options_off`]).
//!   `ENABLE_CLAUDEAI_MCP_SERVERS` takes the account's connectors from a `claude` the agent runs in its shell too.
//!   <https://code.claude.com/docs/en/cli-reference>
//! - Codex: `features.apps` (the account's connectors), `features.plugins`, and each server of its config files by
//!   name, with a stand-in for what it starts. <https://learn.chatgpt.com/docs/config-file/config-reference>
//! - Copilot: `--disable-builtin-mcps`, computer use beside it, and each server of its config files by name; a
//!   plugin's stay. <https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference>
//! - OpenCode and Kilo: each server of their config files by name. <https://opencode.ai/docs/mcp-servers/>
//! - Grok: only the ones it takes from Claude Code's and Cursor's files. <https://docs.grok.com/build/settings/reference>
//! - Mistral Vibe: only its account's connectors. <https://docs.mistral.ai/vibe/code/cli/configuration>
//!
//! oh-my-pi starts none of its own over ACP but those its `mcp.acpServers` names. Cursor, Antigravity and Hermes Agent
//! have no such switch, and pi's (`--no-mcp`) leaves out the app's servers too. The other harnesses weren't checked.

use crate::mcp_names::{self, Agent, Transport};
use crate::native::codex::CODEX_CONFIG;
use crate::user_config::{OPENCODE_CONFIG_CONTENT, json_file, merge_inline_config, opencode_configs, var};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// For any harness's process: a harness ignores the variables meant for the others.
const ENV: &[(&str, &str)] = &[
    ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
    ("GROK_CLAUDE_MCPS_ENABLED", "false"),
    ("GROK_CURSOR_MCPS_ENABLED", "false"),
    ("VIBE_ENABLE_CONNECTORS", "false"),
];

/// Kilo's inline config variable, OpenCode's under its own name.
const KILO_CONFIG_CONTENT: &str = "KILO_CONFIG_CONTENT";

/// Blocking: the servers harness `id` finds in its config files, for a process started with `env` in `cwd`, where
/// [`turn_off`] takes them by name. It may not load each of those files.
pub fn configured(id: &str, env: &[(String, String)], cwd: &Path) -> BTreeMap<String, Transport> {
    match id {
        "codex" => {
            let files = mcp_names::config_files(Agent::Codex, cwd, var(env, Agent::Codex.home_var()));
            mcp_names::codex_servers(&files)
        }
        "copilot" => {
            let user = var(env, "COPILOT_HOME").or_else(|| Some(dirs::home_dir()?.join(".copilot")));
            let project = cwd.ancestors().flat_map(|dir| [".mcp.json", ".github/mcp.json"].map(|f| dir.join(f)));
            let files = user.map(|dir| dir.join("mcp-config.json")).into_iter().chain(project);
            files.filter_map(|f| json_file(&f)).flat_map(|config| servers(&config["mcpServers"])).collect()
        }
        // Both read the project's files from every folder up from `cwd`.
        "opencode" => {
            let configs = cwd.ancestors().flat_map(|dir| opencode_configs(env, Some(dir)));
            configs.flat_map(|config| opencode_servers(&config)).collect()
        }
        "kilo" => {
            let user = var(env, "XDG_CONFIG_HOME").or_else(|| Some(dirs::home_dir()?.join(".config")));
            let user = user.map(|dir| ["kilo.json", "kilo.jsonc", "config.json"].map(|f| dir.join("kilo").join(f)));
            let project = ["kilo.json", "kilo.jsonc", ".kilo/kilo.json", ".kilo/kilo.jsonc"];
            let project = cwd.ancestors().flat_map(|dir| project.map(|f| dir.join(f)));
            let files = user.into_iter().flatten().chain(project).chain(var(env, "KILO_CONFIG"));
            files.filter_map(|f| json_file(&f)).flat_map(|config| opencode_servers(&config)).collect()
        }
        _ => BTreeMap::new(),
    }
}

/// Leaves harness `id`'s own servers out of one launch, where it can: its environment and its ACP `commands`.
/// `configured` are the ones its config files name ([`configured`]).
pub fn turn_off(
    id: &str,
    configured: &BTreeMap<String, Transport>,
    env: &mut Vec<(String, String)>,
    commands: &mut [String],
) {
    env.extend(ENV.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let each = |off: fn(Transport) -> Value| -> Value {
        configured.iter().map(|(name, transport)| (name.clone(), off(*transport))).collect::<Map<_, _>>().into()
    };
    match id {
        "codex" => {
            // To Codex this is the whole of a server whose file it doesn't load, and it won't start on one that has no
            // transport, or two: each goes off with a stand-in of the kind it has.
            let servers = each(|transport| match transport {
                Transport::Command => json!({"enabled": false, "command": "true"}),
                Transport::Url => json!({"enabled": false, "url": "http://localhost"}),
            });
            let off = json!({"features": {"apps": false, "plugins": false}, "mcp_servers": servers});
            merge_inline_config(env, CODEX_CONFIG, &off);
        }
        "copilot" => {
            let mut args = " --disable-builtin-mcps --disable-mcp-server=computer-use".to_owned();
            for name in configured.keys() {
                args.push_str(" --disable-mcp-server=");
                args.push_str(&crate::shell::quote(name));
            }
            for command in commands {
                command.push_str(&args);
            }
        }
        "opencode" | "kilo" if !configured.is_empty() => {
            let mut mcp = each(|_| json!({"enabled": false}));
            // OpenCode 2 reads this one instead, which has to be a whole server.
            mcp["servers"] = each(|_| json!({"type": "local", "command": ["true"], "disabled": true}));
            let inline = if id == "kilo" { KILO_CONFIG_CONTENT } else { OPENCODE_CONFIG_CONTENT };
            merge_inline_config(env, inline, &json!({"mcp": mcp}));
        }
        _ => {}
    }
}

/// Leaves Claude Code's own servers out of a session, by its `options` (`_meta.claudeCode.options`).
pub fn claude_options_off(options: &mut Value) {
    options["extraArgs"]["strict-mcp-config"] = Value::Null;
}

/// The servers of a JSON config.
fn servers(configured: &Value) -> Vec<(String, Transport)> {
    let servers = configured.as_object().into_iter().flatten();
    servers.map(|(name, server)| (name.clone(), Transport::of(server.get("url").is_some()))).collect()
}

/// The servers in one of OpenCode's or Kilo's configs: under `mcp`, or OpenCode 2's `mcp.servers` (its `mcp` also
/// holds a `timeout`).
fn opencode_servers(config: &Value) -> Vec<(String, Transport)> {
    let mcp = &config["mcp"];
    let mut found = servers(mcp);
    found.retain(|(name, _)| !matches!(name.as_str(), "servers" | "timeout"));
    found.extend(servers(&mcp["servers"]));
    found
}
