//! What an account's slot shares with the user's own setup. A slot separates more than the login: skills, rules,
//! MCP servers, settings and sessions live in the same folder, and an agent started on an empty one loses them
//! without a word. Folders are linked, so both sides see one copy; files the agent rewrites by rename (which
//! replaces a link) are copied before each start.
//!
//! Claude Code's global `CLAUDE.md` is linked too, and kept out of its project lookup: a folder under the user's
//! home finds `~/.claude/CLAUDE.md` on the way up and would load it a second time, as project instructions.

use crate::accounts::Error;
use crate::accounts::identity::read_json;
use serde_json::Value;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Clone, Copy)]
pub(crate) enum Shared {
    /// Claude Code keeps runtime state of its own beside the setup, so only what's named here is shared.
    Claude,
    /// Everything in the agent's home is linked except `private`, which holds the login (Codex). `sessions` is
    /// linked even before the user has it.
    AllBut { private: &'static [&'static str], sessions: &'static str },
    /// Google Antigravity: everything but its ACP server's folder, where only the conversations are shared.
    Antigravity,
    /// The slot holds only the login: the agent's setup lives elsewhere and every account reads it (`OpenCode`).
    Nothing,
}

type Result<T = ()> = std::result::Result<T, Error>;

/// An I/O failure on `path`, with what was being done.
fn failed(doing: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Slot { doing, path, source }
}

/// The ACP server's folder in Antigravity's home, and what of it every account shares.
const ANTIGRAVITY_SERVER: &str = "antigravity-acp";
const ANTIGRAVITY_SHARED: [&str; 2] = ["conversations", "brain"];

pub(crate) fn make(folder: &Path) -> Result {
    fs::create_dir_all(folder).map_err(failed("creating", folder))
}

/// Claude Code's setup folders: linked when the user has them.
const CLAUDE_SETUP: [&str; 6] = ["skills", "agents", "commands", "plugins", "rules", "output-styles"];
/// The folders a session is stored in: always linked, so a bot moved to another account picks its conversation up.
const CLAUDE_SESSIONS: [&str; 8] =
    ["projects", "file-history", "shell-snapshots", "session-env", "todos", "plans", "tasks", "paste-cache"];
const CLAUDE_KEYBINDINGS: &str = "keybindings.json";
/// The user's global instructions: linked, so an edit shows at once (a copy where Windows can't link a file).
const CLAUDE_RULES: &str = "CLAUDE.md";
/// Settings that choose a login: an account keeps its own.
const CLAUDE_LOGIN_SETTINGS: [&str; 3] = ["apiKeyHelper", "forceLoginMethod", "forceLoginOrgUUID"];
pub(crate) const CLAUDE_LOGIN_ENV: [&str; 3] = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"];

/// Makes `slot` share `home` (the agent's folder in `user_home`).
pub(crate) fn share(shared: Shared, user_home: &Path, home: &Path, slot: &Path) -> Result {
    make(slot)?;
    match shared {
        Shared::Nothing => Ok(()),
        Shared::Antigravity => {
            link_all_but(home, slot, &[ANTIGRAVITY_SERVER])?;
            let (server, own) = (home.join(ANTIGRAVITY_SERVER), slot.join(ANTIGRAVITY_SERVER));
            make(&own)?;
            for name in ANTIGRAVITY_SHARED {
                link_shared(&server.join(name), &own.join(name))?;
            }
            Ok(())
        }
        Shared::Claude => {
            for name in CLAUDE_SETUP {
                link(&home.join(name), &slot.join(name))?;
            }
            for name in CLAUDE_SESSIONS {
                link_shared(&home.join(name), &slot.join(name))?;
            }
            copy(&home.join(CLAUDE_KEYBINDINGS), &slot.join(CLAUDE_KEYBINDINGS))?;
            relink(&home.join(CLAUDE_RULES), &slot.join(CLAUDE_RULES))?;
            claude_settings(&home.join("settings.json"), &home.join(CLAUDE_RULES), &slot.join("settings.json"))?;
            // Without `CLAUDE_CONFIG_DIR` Claude Code keeps this file beside its folder, with it inside.
            claude_mcp_servers(&user_home.join(".claude.json"), &slot.join(".claude.json"))
        }
        Shared::AllBut { private, sessions } => {
            link_shared(&home.join(sessions), &slot.join(sessions))?;
            link_all_but(home, slot, private)
        }
    }
}

/// Links everything in `home` into `slot`, except `private`.
fn link_all_but(home: &Path, slot: &Path, private: &[&str]) -> Result {
    let Ok(entries) = fs::read_dir(home) else { return Ok(()) };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !private.iter().any(|p| name == *p) {
            link(&entry.path(), &slot.join(&name))?;
        }
    }
    Ok(())
}

/// Links a folder both sides must share. One the user doesn't have yet is made first: left to the agent, the
/// slot's would be a folder of its own that is never shared, and goes with the account.
fn link_shared(source: &Path, target: &Path) -> Result {
    make(source)?;
    link(source, target)
}

/// Links `target` to `source`. What the agent or the user put at `target` meanwhile stays: an empty folder is the
/// only thing replaced.
// ponytail: a file the agent rewrote by rename (Codex's `config.toml`) is its own copy from then on. Upgrade:
// merge the slot's changes back into the user's file, then link again.
fn link(source: &Path, target: &Path) -> Result {
    let Ok(meta) = fs::metadata(source) else { return Ok(()) };
    match fs::symlink_metadata(target) {
        Ok(existing) if existing.is_dir() && !existing.is_symlink() => {
            // Not empty: `remove_dir` fails and the folder stays the slot's own.
            if fs::remove_dir(target).is_err() {
                return Ok(());
            }
        }
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(failed("reading", target)(e)),
    }
    match make_link(source, target, meta.is_dir()) {
        // Another start linked it meanwhile.
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        made => made.map_err(failed("linking", target)),
    }
}

/// [`link`], replacing a file of the slot's own (a copy made before this was linked) or a link elsewhere. When the
/// user has no such file, the slot's own stays.
fn relink(source: &Path, target: &Path) -> Result {
    if !source.exists() || fs::read_link(target).is_ok_and(|to| to == source) {
        return Ok(());
    }
    match fs::symlink_metadata(target) {
        // Windows links a file only with a privilege: a copy is refreshed in place, never removed first.
        Ok(existing) if cfg!(windows) && existing.is_file() => return copy(source, target),
        // Another start may have replaced it already.
        Ok(existing) if !existing.is_dir() => fs::remove_file(target)
            .or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })
            .map_err(failed("replacing", target))?,
        _ => {}
    }
    link(source, target)
}

#[cfg(unix)]
fn make_link(source: &Path, target: &Path, _dir: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, target)
}

/// A junction for a folder: unlike a symlink it needs no privilege. A file symlink does, so without it the file
/// is copied once (never a database: a copy of one is a second, stale database).
#[cfg(windows)]
fn make_link(source: &Path, target: &Path, dir: bool) -> std::io::Result<()> {
    if dir {
        let made =
            std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(target).arg(source).output()?;
        return if made.status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(String::from_utf8_lossy(&made.stderr).into_owned()))
        };
    }
    if std::os::windows::fs::symlink_file(source, target).is_ok() || source.to_string_lossy().contains(".sqlite") {
        return Ok(());
    }
    fs::copy(source, target).map(drop)
}

/// Makes `target` the same file as `source`, when there is one.
fn copy(source: &Path, target: &Path) -> Result {
    match fs::read(source) {
        Ok(bytes) => write_if_changed(target, &bytes),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(failed("reading", source)(e)),
    }
}

fn write_if_changed(target: &Path, bytes: &[u8]) -> Result {
    if fs::read(target).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    fs::write(target, bytes).map_err(failed("writing", target))
}

/// JSON as the agents write it. A `Value` always serializes.
fn pretty(value: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(value).unwrap_or_default()
}

fn read_object(path: &Path) -> Option<Value> {
    read_json(path).filter(Value::is_object)
}

/// The user's settings, without the ones that would sign the account in as someone else (the slot's own when the
/// user has none), and with the user's `rules` kept from loading again as a project's: the slot's own `CLAUDE.md`
/// already loads them as the user's. A link alone does it (Claude Code skips a file it already read under another
/// path), but not a copy, which is what Windows makes without the privilege to link a file.
fn claude_settings(source: &Path, rules: &Path, target: &Path) -> Result {
    let settings = if source.exists() {
        settings_at(source).map(|mut settings| {
            without_login(&mut settings);
            settings
        })
    } else {
        settings_at(target)
    };
    // Unreadable: the slot keeps what it had.
    let Some(mut settings) = settings else { return Ok(()) };
    exclude(&mut settings, rules);
    write_if_changed(target, &pretty(&settings))
}

/// A settings file's object: empty when there is none, `None` when it can't be read.
fn settings_at(path: &Path) -> Option<Value> {
    read_object(path).or_else(|| (!path.exists()).then(|| Value::Object(serde_json::Map::new())))
}

/// Adds `file` to `claudeMdExcludes`, after the user's own.
fn exclude(settings: &mut Value, file: &Path) {
    let file = Value::String(file.to_string_lossy().into_owned());
    let excludes = &mut settings["claudeMdExcludes"];
    match excludes.as_array_mut() {
        Some(list) if list.contains(&file) => {}
        Some(list) => list.push(file),
        None => *excludes = Value::Array(vec![file]),
    }
}

fn without_login(settings: &mut Value) {
    let Some(map) = settings.as_object_mut() else { return };
    map.retain(|key, _| !CLAUDE_LOGIN_SETTINGS.contains(&key.as_str()));
    if let Some(env) = map.get_mut("env").and_then(Value::as_object_mut) {
        env.retain(|key, _| !CLAUDE_LOGIN_ENV.contains(&key.as_str()));
    }
}

/// The user's own MCP servers are in a file that also says who is signed in, so only that one key is carried
/// over. The file is written only when the servers changed: Claude Code writes it too while it runs.
fn claude_mcp_servers(source: &Path, target: &Path) -> Result {
    let Some(servers) = read_object(source).and_then(|mut v| v.get_mut("mcpServers").map(Value::take)) else {
        return Ok(());
    };
    let mut state = read_object(target).unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    if state["mcpServers"] == servers {
        return Ok(());
    }
    state["mcpServers"] = servers;
    write_if_changed(target, &pretty(&state))
}
