//! Each agent's own idle compaction: summarizing a session on its own while it waits, before the prompt cache
//! expires. Which agents have one, what the user set for it in the agent's own config (an app reads it, never changes
//! it), and keeping it off for a process an app drives: an app that compacts idle sessions itself, through the
//! agent's own compact command, keeps the agent's self-triggered one off, since it can't take a new prompt or servers
//! and would compact a session twice.
//!
//! - Claude Code: `idleCompaction` (default `true`) in any settings file. Its idle timer and its summary on resume run
//!   only in an attended session: interactive, or started by one of its own front ends (VS Code, the desktop app).
//!   `-p` stream-json is `sdk-cli`, where the timer stops as unattended (read from the 2.1.337 binary). Kept off
//!   through the session settings anyway ([`claude_settings_off`]), for a later release that runs it headless.
//!   <https://code.claude.com/docs/en/settings-reference#idlecompaction>
//! - oh-my-pi: `compaction.idleEnabled` (default `true`); its SDK, RPC and ACP sessions never run idle work unless the
//!   embedder asks (`enableIdleMaintenance`). <https://github.com/can1357/oh-my-pi/blob/main/docs/compaction.md>
//! - Hermes Agent: at the end of its keep-warm pings it compacts a chat that grew to half its own threshold, over ACP
//!   too (its ACP server hands the chat to its gateway, which watches idle ones; 1.0.8), with nothing to configure and
//!   no message, only the chat's new size. It can't be kept off, so an app has to hear that size while no turn runs.
//!   `compression.idle_compact_after_seconds` (default off) is a time of the user's own for the same.
//!   <https://github.com/NousResearch/hermes-agent/tree/main/agent/prompt_cache_lifecycle>
//! - OpenCode: the experimental `idle_compaction` flag (default off, `experimental.idle_compaction` or
//!   `OPENCODE_FLAGS`; gone since 2.6.7), armed in its core runner at a turn's end, so in ACP too: kept off per process
//!   ([`keep_off`]).

use crate::project_mcp::ClaudeHome;
use crate::user_config::{
    OPENCODE_CONFIG_CONTENT, json_file, merge_inline_config, opencode_configs, set, var, yaml_file,
};
use serde_json::{Value, json};
use std::path::Path;

/// Whether agent `id` has an idle compaction of its own.
pub fn has_own(id: &str) -> bool {
    matches!(id, "claude" | "omp" | "hermes" | "opencode")
}

/// Blocking: whether the user's own config turns agent `id`'s idle compaction on or off, for a process started with
/// `env` in `cwd` (Claude Code's from `claude`, its login's home); none where it doesn't say.
pub fn users_own(id: &str, env: &[(String, String)], cwd: &Path, claude: Option<&ClaudeHome>) -> Option<bool> {
    match id {
        "claude" => {
            // The closest file first: local, then the project's, then the user's.
            let project = [".claude/settings.local.json", ".claude/settings.json"].map(|f| cwd.join(f));
            let files = project.into_iter().chain(claude.map(ClaudeHome::settings));
            files.filter_map(|f| json_file(&f)).find_map(|s| s["idleCompaction"].as_bool())
        }
        "omp" => {
            let global = var(env, "PI_CODING_AGENT_DIR").or_else(|| Some(dirs::home_dir()?.join(".omp").join("agent")));
            let files = [cwd.join(".omp").join("config.yml")].into_iter().chain(global.map(|d| d.join("config.yml")));
            files.filter_map(|f| yaml_file(&f)).find_map(|c| c["compaction"]["idleEnabled"].as_bool())
        }
        "opencode" => {
            if let Some(flags) = var(env, OPENCODE_FLAGS) {
                let flags = flags.to_string_lossy().into_owned();
                if flags.split(',').any(|f| f.trim() == "idle_compaction") {
                    return Some(true);
                }
            }
            opencode_configs(env, Some(cwd)).find_map(|c| c["experimental"]["idle_compaction"].as_bool())
        }
        _ => None,
    }
}

const OPENCODE_FLAGS: &str = "OPENCODE_FLAGS";

/// Keeps agent `id`'s self-triggered idle compaction off for a process started with `env`, where it would run there:
/// OpenCode's flag, out of `OPENCODE_FLAGS` and off in `OPENCODE_CONFIG_CONTENT` (merged into what the process would
/// have had). Read [`users_own`] first: this hides the user's value from the process. Claude Code's goes through its
/// session settings instead ([`claude_settings_off`]).
pub fn keep_off(id: &str, env: &mut Vec<(String, String)>) {
    if id != "opencode" {
        return;
    }
    if let Some(flags) = var(env, OPENCODE_FLAGS) {
        let flags = flags.to_string_lossy().into_owned();
        let kept: Vec<&str> = flags.split(',').map(str::trim).filter(|f| *f != "idle_compaction").collect();
        set(env, OPENCODE_FLAGS, kept.join(","));
    }
    merge_inline_config(env, OPENCODE_CONFIG_CONTENT, &json!({"experimental": {"idle_compaction": false}}));
}

/// Turns Claude Code's own idle compaction off in a session's `settings` (an app's settings source, above the user's
/// and the project's), whatever the user's own config sets.
pub fn claude_settings_off(settings: &mut Value) {
    settings["idleCompaction"] = false.into();
}
