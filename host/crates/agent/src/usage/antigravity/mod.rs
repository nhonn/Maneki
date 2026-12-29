//! Antigravity's quota. A login `agy` signed in (a CLI token file in its folder, or the default login's OS keychain)
//! reads `agy usage --json`; a login only the registry build (`antigravity-acp`) signed in reads that build's
//! `/usage` report; and the default login falls back to the language server of a running Antigravity app. No login
//! goes to Google from here: each of these asks with its own login.

mod cli;
mod language_server;
mod report;
mod usage_home;

use semver::Version;
use serde_json::Value;
use std::path::{Path, PathBuf};

use super::reading::guarded_optional_for;
use super::{App, Window};
use crate::backends::antigravity::Cli;
use language_server::from_language_server;
use report::parse_report;

/// The first `agy` with the `usage` command.
const USAGE_MIN: Version = Version::new(1, 5, 22);

/// The default login's quota. `gemini_home` is the `GEMINI_HOME` saved for the agent, if any.
pub async fn collect(app: &dyn App, gemini_home: Option<&Path>) -> Option<Vec<Window>> {
    let (slot, explicit_gemini_home) = resolve_default_slot(gemini_home);
    collect_with_default_slot(app, slot.as_deref(), explicit_gemini_home).await
}

async fn collect_with_default_slot(
    app: &dyn App,
    default_slot: Option<&Path>,
    explicit_gemini_home: bool,
) -> Option<Vec<Window>> {
    // One reading of the default login at a time, whichever reader it ends on: a second refresh while `agy usage`
    // runs must not go on to the registry build or the app, which may hold another login, and land its numbers.
    // Held under the agent's own key, so the app's `busy("antigravity")` sees the whole reading.
    let _default_login = super::reading::Reading::start("antigravity")?;
    usage_home::sweep_once().await;
    let cli = usage_cli().await;
    if let Some(cli) = &cli {
        if let Some(slot) = default_slot.filter(|slot| crate::accounts::antigravity_cli_signed_in(slot)) {
            if let Some(windows) =
                guarded_optional_for(app, "antigravity:cli", "antigravity", cli::file_login_reading(cli, slot)).await
            {
                return Some(windows);
            }
        } else if !explicit_gemini_home
            && let Some(windows) =
                guarded_optional_for(app, "antigravity:cli", "antigravity", cli::keychain_login_reading(cli)).await
        {
            return Some(windows);
        }
    }
    if !registry_build_here() {
        return from_language_server().await;
    }
    // With `agy usage` at hand only a login the registry build signed in still needs that build's `/usage`, so
    // installing `agy` doesn't take such a login's reading away: a token file only it reads, or on macOS its own
    // keychain entry, which no file shows.
    let ask_registry = if cli.is_some() {
        registry_signed_in(default_slot) || (cfg!(target_os = "macos") && !explicit_gemini_home)
    } else {
        signed_in_or_unknown(default_slot)
    };
    if ask_registry
        && let Some(windows) = super::acp_read::command_reading(app, "antigravity-acp", "usage", parse_report).await
    {
        return Some(windows);
    }
    from_language_server().await
}

/// One login profile's quota: `agy usage --json` for a CLI token, or the registry build's `/usage` for a login it
/// signed in; never the desktop app's language server, which answers for the default login only. The app passes the
/// profile's folder (its `GEMINI_HOME`), so this crate doesn't need to know where Codync keeps login profiles. A
/// profile keeps its tokens in files, so its folder tells which login it holds.
pub async fn collect_profile(app: &dyn App, profile: &str, slot: Option<&Path>) -> Option<Vec<Window>> {
    usage_home::sweep_once().await;
    let guard_key = super::profile_key("antigravity", profile);
    if let Some(slot) = slot.filter(|slot| crate::accounts::antigravity_cli_signed_in(slot))
        && let Some(cli) = usage_cli().await
    {
        return guarded_optional_for(app, &guard_key, "antigravity", cli::file_login_reading(&cli, slot)).await;
    }
    if !registry_build_here() || !registry_signed_in(slot) {
        return None;
    }
    super::acp_read::command_reading_for(app, "antigravity-acp", &guard_key, "usage", parse_report).await
}

/// The `agy` that has the `usage` command; none in the tests' disposable hosts.
async fn usage_cli() -> Option<Cli> {
    if crate::backends::agent_checks_off() {
        return None;
    }
    let cli = tokio::task::spawn_blocking(crate::backends::antigravity::cli).await.ok()?.ok()?;
    (cli.version >= USAGE_MIN).then_some(cli)
}

fn registry_build_here() -> bool {
    crate::setup::get().data_dir.join("agents/antigravity-acp").is_dir()
}

fn resolve_default_slot(saved_gemini_home: Option<&Path>) -> (Option<PathBuf>, bool) {
    if let Some(home) = saved_gemini_home.filter(|home| !home.as_os_str().is_empty()) {
        return (Some(home.to_path_buf()), true);
    }
    if let Some(home) = std::env::var_os("GEMINI_HOME").filter(|home| !home.is_empty()) {
        return (Some(PathBuf::from(home)), true);
    }
    (dirs::home_dir().map(|home| home.join(".gemini")), false)
}

/// Whether the slot holds a token only the registry build reads.
fn registry_signed_in(slot: Option<&Path>) -> bool {
    slot.is_some_and(crate::accounts::antigravity_registry_signed_in)
}

/// Windows has no command `BROWSER` could name to keep the signed-out adapter from opening a browser, so its
/// reading needs a login the registry build reads (off macOS kept only in files).
fn signed_in_or_unknown(slot: Option<&Path>) -> bool {
    cfg!(not(windows)) || registry_signed_in(slot)
}

/// A limit as both sources name it. Its row keeps the id and label named for the model whichever
/// source reads it.
struct Limit {
    /// The language server's `bucketId`.
    bucket: &'static str,
    /// Part of the ACP report's group name.
    group: &'static str,
    /// The ACP report's bucket, as `report::report_names` shortens it.
    span: &'static str,
    id: &'static str,
    label: &'static str,
}

// interface-text-ok: each is called by its models and how long it lasts, the same in every language
const LIMITS: [Limit; 5] = [
    Limit { bucket: "gemini-5h", group: "Gemini Models", span: "5h", id: "five_hour", label: "Gemini 5h" },
    Limit { bucket: "gemini-weekly", group: "Gemini Models", span: "7d", id: "seven_day", label: "Gemini 7d" },
    Limit { bucket: "3p-5h", group: "Claude and GPT models", span: "5h", id: "claude_five_hour", label: "Claude 5h" },
    Limit {
        bucket: "3p-weekly",
        group: "Claude and GPT models",
        span: "7d",
        id: "claude_seven_day",
        label: "Claude 7d",
    },
    Limit { bucket: "gemini-argon-wtu-weekly", group: "Argon", span: "7d", id: "argon", label: "Argon Weekly" },
];

fn epoch_ms(v: &Value) -> Option<i64> {
    if let Some(text) = v.as_str() {
        return super::iso_ms(text);
    }
    let n = v.as_i64().or_else(|| v.as_f64().and_then(super::finite_i64))?;
    Some(if n > 100_000_000_000 { n } else { n.saturating_mul(1000) })
}
