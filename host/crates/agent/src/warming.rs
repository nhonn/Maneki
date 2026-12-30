//! Each agent's own keep-warm pings: requests it sends while a session waits, only to keep the provider's prompt
//! cache from expiring. Which agents send them, whether an app can turn them off or on for one process, and what the
//! user set in the agent's own config, which an app leaves as it is.
//!
//! - pi: `cacheWarming` (`off`/`streaming`/`idle`, default `idle`), in its global `settings.json` only; turned off per
//!   process by the app's pi extension ([`crate::pi::warming_var`]).
//!   <https://github.com/earendil-works/pi/blob/main/docs/settings.md>
//! - oh-my-pi: `providers.cacheWarming` (default `idle`) and `providers.anthropic.cacheKeepalive` (default `true`),
//!   in `config.yml` (global, or the project's `.omp/`); turned off per process by an overlay file the app owns
//!   (`PI_CONFIG_FILES`), which ranks above both, so only where the user set neither.
//!   <https://github.com/can1357/oh-my-pi/blob/main/docs/settings.md>
//! - OpenCode: `warming` (default off), in `opencode.json(c)`, or `settings.cache.warming` of a provider or a model
//!   for its sessions only; turned on per process through `OPENCODE_CONFIG_CONTENT`. <https://opencode.ai/docs/warming>
//! - Factory Droid: `anthropicConversationCacheMode` (`5m`/`1h`/`5m-1h-keepalive`), in `.factory/settings(.local).json`.
//!   Its default is undocumented, so an app reads it but never sets it.
//! - Hermes Agent and Devin: always on for ACP sessions, with no setting to turn them off (Hermes' developer guide:
//!   "no config key"; Devin's comes from its server).

use crate::user_config::{
    OPENCODE_CONFIG_CONTENT, json_file, merge_inline_config, opencode_configs, set, var, yaml_file,
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::Path;

/// Whether an app can set an agent's pings for one process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// It can: off, or on.
    Switch,
    /// The agent keeps its own: an app can only show them.
    Agent,
}

/// What agent `id`'s pings are, where it sends any.
pub fn control(id: &str) -> Option<Control> {
    match id {
        "pi" | "omp" | "opencode" => Some(Control::Switch),
        "droid" | "hermes" | "devin" => Some(Control::Agent),
        _ => None,
    }
}

/// Whether agent `id` pings by its own default; none where that isn't known (Droid).
pub fn default_on(id: &str) -> Option<bool> {
    match id {
        "pi" | "omp" | "hermes" | "devin" => Some(true),
        "opencode" => Some(false),
        _ => None,
    }
}

const OMP_OVERLAY: &str = "PI_CONFIG_FILES";

/// Blocking: whether the user's own config for agent `id` sets its pings (on or off), for a process started with `env`
/// in `cwd`; none where it doesn't, and an app may set them.
pub fn users_own(id: &str, env: &[(String, String)], cwd: &Path) -> Option<bool> {
    let home = dirs::home_dir();
    match id {
        "pi" => {
            let dir = var(env, "PI_CODING_AGENT_DIR").or_else(|| Some(home?.join(".pi").join("agent")))?;
            let mode = json_file(&dir.join("settings.json"))?;
            mode["cacheWarming"].as_str().map(|m| m != "off")
        }
        "omp" => {
            // The user's own overlays rank above the rest.
            let overlays = var(env, OMP_OVERLAY).map(|v| std::env::split_paths(&v).collect::<Vec<_>>());
            let global = var(env, "PI_CODING_AGENT_DIR").or_else(|| Some(home?.join(".omp").join("agent")));
            let files = overlays
                .into_iter()
                .flatten()
                .chain(global.into_iter().flat_map(|d| [d.join("config.yml"), d.join("config.yaml")]))
                .chain([cwd.join(".omp").join("config.yml"), cwd.join(".omp").join("config.yaml")]);
            files.filter_map(|f| yaml_file(&f)).find_map(|c| omp_pings(&c))
        }
        "opencode" => opencode_configs(env, Some(cwd)).find_map(|c| opencode_pings(&c)),
        "droid" => {
            let user = home.map(|h| h.join(".factory"));
            let dirs = [cwd.join(".factory")].into_iter().chain(user);
            dirs.flat_map(|d| [d.join("settings.local.json"), d.join("settings.json")])
                .filter_map(|f| json_file(&f))
                .find_map(|s| s["anthropicConversationCacheMode"].as_str().map(|m| m == "5m-1h-keepalive"))
        }
        _ => None,
    }
}

/// Blocking: sets agent `id`'s pings `on` for one process through its environment `env`, with any file it needs
/// written in `dir` (a folder of the app's own). Only where [`control`] is [`Control::Switch`] and [`users_own`] is
/// none; an agent already pinging as asked gets nothing. What the process would have had in the variable it uses
/// (other overlays, the rest of an inline config) is kept; an inline config that isn't a JSON object is left as it is.
pub fn apply(id: &str, on: bool, app: &str, env: &mut Vec<(String, String)>, dir: &Path) -> Result<()> {
    match (id, on) {
        ("pi", false) => set(env, &crate::pi::warming_var(app), "off".into()),
        ("omp", false) => {
            let file = dir.join("omp-no-cache-warming.yml");
            write_whole(&file, "providers:\n  cacheWarming: off\n  anthropic:\n    cacheKeepalive: false\n")?;
            let theirs = var(env, OMP_OVERLAY).map(|v| std::env::split_paths(&v).collect::<Vec<_>>());
            let files = std::env::join_paths(theirs.into_iter().flatten().chain([file]))
                .context("an overlay path holds the list separator")?;
            set(env, OMP_OVERLAY, files.to_string_lossy().into_owned());
        }
        ("opencode", true) => merge_inline_config(env, OPENCODE_CONFIG_CONTENT, &json!({"warming": true})),
        _ => {}
    }
    Ok(())
}

/// oh-my-pi's pings in one of its config files: off when either kind is off, on when either is on.
fn omp_pings(config: &Value) -> Option<bool> {
    let providers = &config["providers"];
    let warming = providers["cacheWarming"].as_str().map(|m| m != "off");
    let keepalive = providers["anthropic"]["cacheKeepalive"].as_bool();
    match (warming, keepalive) {
        (None, None) => None,
        (w, k) => Some(w.unwrap_or(true) && k.unwrap_or(true)),
    }
}

/// OpenCode's warming in one of its config files, for all its sessions, a provider's or a model's: on where any of them
/// is, as nothing here says which model a session runs.
fn opencode_pings(config: &Value) -> Option<bool> {
    let own = |v: &Value| match &v["warming"] {
        Value::Bool(b) => Some(*b),
        Value::Object(_) => Some(true),
        _ => None,
    };
    let under = |v: &Value| own(&v["settings"]["cache"]);
    let providers = config["providers"].as_object().into_iter().flat_map(|p| p.values());
    let narrower = providers.flat_map(|p| {
        let models = p["models"].as_object().into_iter().flat_map(|m| m.values());
        std::iter::once(under(p)).chain(models.map(under))
    });
    own(config).into_iter().chain(narrower.flatten()).reduce(|any, on| any || on)
}

/// Written aside and renamed: a process reading it at the same moment never sees half of it.
fn write_whole(file: &Path, text: &str) -> Result<()> {
    let dir = file.parent().context("file has no folder")?;
    std::fs::create_dir_all(dir)?;
    let partial = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&partial, text).with_context(|| format!("writing {}", partial.display()))?;
    std::fs::rename(&partial, file).with_context(|| format!("writing {}", file.display()))
}
