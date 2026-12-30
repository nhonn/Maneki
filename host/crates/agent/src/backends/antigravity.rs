//! Launching Google Antigravity through its official `agy acp` server, with the
//! registry build (`antigravity-acp`: the `agy` CLI itself from 1.5.29, a `.par` before) kept as a fallback.

use super::Server;
use super::search_path::is_executable;
use crate::LockExt;
use crate::registry::{self, Cmd};
use crate::shell;
use semver::Version;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const MIN_VERSION: Version = Version::new(1, 5, 5);
/// `agentInfo.name` of `agy acp`; the registry build answers `antigravity-acp`.
pub(crate) const SERVER_NAME: &str = "Antigravity ACP Server";

/// Whether the ACP server that calls itself `name` is Antigravity's.
pub(crate) fn is_server(name: &str) -> bool {
    matches!(name, SERVER_NAME | "antigravity-acp")
}

const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the sign-in check of a started `agy` may take before the launch goes on without it.
const AUTH_CHECK: Duration = Duration::from_secs(10);

/// Why Antigravity runs on the registry build instead of `agy acp` (an analytics category, never a message).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    /// No `agy` on the search path or in `~/.local/bin`.
    NotInstalled,
    /// `agy` is older than 1.5.5, which has no usable ACP server.
    TooOld,
    /// `agy --version` failed or printed no version.
    VersionCheckFailed,
    /// `agy --version` didn't answer in time.
    VersionCheckTimedOut,
    /// The login was signed in through the registry build, whose token `agy` can't read.
    SignedInWithRegistry,
    /// `agy acp` didn't start, or didn't answer `initialize` like the official server.
    LaunchFailed,
    /// The CLI on the search path is a build its maker archived (the Kimi CLI's `kimi`, not Kimi Code's).
    Archived,
}

impl Fallback {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::TooOld => "too_old",
            Self::VersionCheckFailed => "version_check_failed",
            Self::VersionCheckTimedOut => "version_check_timed_out",
            Self::SignedInWithRegistry => "signed_in_with_registry",
            Self::LaunchFailed => "launch_failed",
            Self::Archived => "archived",
        }
    }

    /// The category of an `agy acp` launch that failed with `error`.
    pub fn of_launch(error: &anyhow::Error) -> Self {
        if error.downcast_ref::<RegistrySignIn>().is_some() { Self::SignedInWithRegistry } else { Self::LaunchFailed }
    }
}

/// A login holds only the registry build's token, which `agy` can't read: the registry build serves it.
#[derive(Debug)]
pub(crate) struct RegistrySignIn;

impl std::fmt::Display for RegistrySignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "This login was signed in through the Antigravity registry build, which `agy` can't read. Sign it in again.",
        )
    }
}

impl std::error::Error for RegistrySignIn {}

struct CliCache {
    generation: u64,
    checked: Option<Checked>,
}

/// A checked `agy`, and the paths it was looked for at: what stands there now decides, not what did then.
struct Checked {
    paths: Vec<PathBuf>,
    found: Result<Cli, Fallback>,
}

static CHECKED_CLI: Mutex<CliCache> = Mutex::new(CliCache { generation: 0, checked: None });
/// `agy` came, went or gave way to another since it was checked, and no launch has reported it ([`take_moved`]).
static MOVED: AtomicBool = AtomicBool::new(false);
type ObservedServer = (Server, Option<Fallback>);
type ObservedServerMap = HashMap<Option<String>, ObservedServer>;
static OBSERVED_SERVERS: LazyLock<Mutex<ObservedServerMap>> = LazyLock::new(Mutex::default);

fn profile_key(login_profile: Option<&str>) -> Option<String> {
    login_profile.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Records which server actually started Antigravity for `login_profile`, so eligibility checks know when a login
/// fell back to the registry build (which lacks `--dangerously-skip-permissions`).
pub fn note_launch(login_profile: Option<&str>, report: Option<&super::LaunchReport>) {
    let Some(report) = report else { return };
    let Some(server) = report.server else { return };
    OBSERVED_SERVERS.locked().insert(profile_key(login_profile), (server, report.fallback));
}

/// The server last observed starting Antigravity for `login_profile`, if any.
pub fn observed_server(login_profile: Option<&str>) -> Option<(Server, Option<Fallback>)> {
    OBSERVED_SERVERS.locked().get(&profile_key(login_profile)).copied()
}

/// Drops any remembered server for `login_profile` (after sign-in or profile removal).
pub fn forget_server(login_profile: Option<&str>) {
    OBSERVED_SERVERS.locked().remove(&profile_key(login_profile));
}

/// Clears every remembered server outcome (when the CLI cache clears).
pub fn clear_observed_servers() {
    OBSERVED_SERVERS.locked().clear();
}

/// Clears the cached `agy` probe so the next lookup re-checks the search path.
pub fn clear_cache() {
    clear_cache_in(&CHECKED_CLI);
    clear_observed_servers();
}

fn clear_cache_in(cache: &Mutex<CliCache>) {
    let mut guard = cache.locked();
    guard.generation = guard.generation.wrapping_add(1);
    guard.checked = None;
}

/// The check of the `agy` at `paths` kept in `cache`, or `probe`'s. Other paths than it was made for (an `agy` put ahead
/// of it, or removed) make it void: the agent list shows the `agy` there is now, and that one must be what starts.
/// A probe that started before a [`clear_cache`] (a new search path) doesn't fill the cache, nor does a version
/// check that failed or timed out (a busy computer at login): the next launch checks again.
fn probe_cached(
    cache: &Mutex<CliCache>,
    paths: &[PathBuf],
    probe: impl FnOnce() -> Result<Cli, Fallback>,
) -> Result<Cli, Fallback> {
    let gen_before = {
        let guard = cache.locked();
        if let Some(checked) = guard.checked.as_ref() {
            if checked.paths == paths {
                return checked.found.clone();
            }
            MOVED.store(true, Ordering::Relaxed);
        }
        guard.generation
    };
    let found = probe();
    let lasting = !matches!(found, Err(Fallback::VersionCheckFailed | Fallback::VersionCheckTimedOut));
    if lasting {
        let mut guard = cache.locked();
        if guard.generation == gen_before {
            guard.checked = Some(Checked { paths: paths.to_vec(), found: found.clone() });
        }
    }
    found
}

/// A native `agy` binary that can serve ACP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cli {
    pub path: PathBuf,
    pub version: Version,
}

/// Finds `agy` on the search path (or in `~/.local/bin`) and checks its version, or says why there is none to use.
pub fn cli() -> Result<Cli, Fallback> {
    let paths = candidates();
    probe_cached(&CHECKED_CLI, &paths, || find_cli(&paths))
}

/// Whether the `agy` checked last was found to have changed since the last call (`agent_server_started`'s `cli_moved`).
pub fn take_moved() -> bool {
    MOVED.swap(false, Ordering::Relaxed)
}

/// Where `agy` is installed, whatever its version: an older one still counts as Antigravity being set up, and
/// runs on the registry build.
pub fn installed() -> Option<PathBuf> {
    super::search_path::which("agy").or_else(home_bin)
}

/// Every `agy` to try, best first: the search path's, then `~/.local/bin`'s.
fn candidates() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = super::search_path::which("agy").into_iter().chain(home_bin()).collect();
    paths.dedup();
    paths
}

fn find_cli(paths: &[PathBuf]) -> Result<Cli, Fallback> {
    let mut why = Fallback::NotInstalled;
    for path in paths {
        match version(path) {
            Ok(version) if version >= MIN_VERSION => return Ok(Cli { path: path.clone(), version }),
            Ok(_) => why = Fallback::TooOld,
            Err(e) => why = e,
        }
    }
    Err(why)
}

fn home_bin() -> Option<PathBuf> {
    let path = dirs::home_dir()?.join(".local/bin/agy");
    is_executable(&path).then_some(path)
}

fn version(path: &Path) -> Result<Version, Fallback> {
    version_with_deadline(path, VERSION_TIMEOUT)
}

fn version_with_deadline(path: &Path, timeout: Duration) -> Result<Version, Fallback> {
    let mut child = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            tracing::info!(error = format!("{e:#}"), "couldn't run `agy --version`");
            Fallback::VersionCheckFailed
        })?;
    let version = bounded_version(&mut child, timeout);
    // An `agy` that hangs on `--version` must not stay behind as a zombie or keep a client waiting.
    if matches!(child.try_wait(), Ok(None))
        && let Err(e) = child.kill()
    {
        tracing::warn!(error = format!("{e:#}"), "couldn't stop a hung `agy --version`");
    }
    if let Err(e) = child.wait() {
        tracing::warn!(error = format!("{e:#}"), "couldn't reap `agy --version`");
    }
    version
}

fn bounded_version(child: &mut Child, timeout: Duration) -> Result<Version, Fallback> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return Err(Fallback::VersionCheckFailed),
            Ok(None) if Instant::now() >= deadline => return Err(Fallback::VersionCheckTimedOut),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    let mut text = String::new();
    let read = child.stdout.take().map(|mut out| out.read_to_string(&mut text));
    if !matches!(read, Some(Ok(_))) {
        return Err(Fallback::VersionCheckFailed);
    }
    let found = text.split_whitespace().find(|part| part.starts_with(|c: char| c.is_ascii_digit()));
    found.and_then(|v| Version::parse(v).ok()).ok_or(Fallback::VersionCheckFailed)
}

/// Variables every Antigravity process gets, whatever login it runs on.
pub(super) fn apply_process_env(id: &str, env: &mut Vec<(String, String)>) {
    if id == "antigravity" && !env.iter().any(|(name, _)| name == "AGY_CLI_DISABLE_AUTO_UPDATE") {
        env.push(("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()));
    }
}

/// The checked CLI, before its login is known: [`prepare`] makes it the ACP command.
pub fn command(cli: &Cli) -> Cmd {
    Cmd { program: shell::quote(&cli.path.to_string_lossy()), args: String::new() }
}

/// Whether a file-backed login profile holds only the registry build's token, which `agy` can't read.
/// Read-only: clears nothing on disk and spawns no process.
pub fn registry_only_profile(env: &[(String, String)]) -> bool {
    file_storage_slot(env).is_some_and(|slot| {
        !crate::accounts::antigravity_cli_signed_in(&slot) && crate::accounts::antigravity_registry_signed_in(&slot)
    })
}

/// Whether a file-backed login profile holds a token `agy` itself can read.
pub fn cli_signed_in_profile(env: &[(String, String)]) -> bool {
    file_storage_slot(env).is_some_and(|slot| crate::accounts::antigravity_cli_signed_in(&slot))
}

/// The launch of `server` on the login `env` holds: stale auth state cleared, and for `agy acp`
/// (the installed CLI, or a registry build that is the same CLI) its `--gemini-dir`. Fails, so the
/// registry build is tried next, when `agy` can't read the profile's login.
pub(super) fn prepare(server: Server, cmd: Cmd, env: &[(String, String)]) -> anyhow::Result<Cmd> {
    let home = gemini_home(env);
    if let Some(dir) = gemini_dir(env) {
        clear_stale_auth_state(&dir);
    }
    if server == Server::Registry
        && let Some(rest) = registry_cli_args(&cmd.args)
    {
        let acp = acp_command(&cmd.program, home.as_deref());
        return Ok(Cmd { program: acp.program, args: rest.to_owned() });
    }
    if server != Server::Cli {
        return Ok(cmd);
    }
    if registry_only_profile(env) {
        return Err(RegistrySignIn.into());
    }
    Ok(acp_command(&cmd.program, home.as_deref()))
}

/// The slot of a login profile, whose tokens are files (never the Keychain), so what is on disk is
/// all of its sign-in.
fn file_storage_slot(env: &[(String, String)]) -> Option<PathBuf> {
    let var = |name: &str| env.iter().find(|(set, _)| set == name).map(|(_, value)| value.trim());
    (var("AGY_CLI_FORCE_FILE_TOKEN_STORAGE") == Some("1"))
        .then(|| var("GEMINI_HOME").filter(|v| !v.is_empty()).map(PathBuf::from))
        .flatten()
}

/// The registry build's arguments after its `acp` subcommand, when it is the `agy` CLI itself
/// (1.5.29 on, `antigravity acp --process-per-session`), not the older `.par` server: it then
/// needs `agy acp`'s flags too, or it ignores a login profile's folder and keeps its state apart.
fn registry_cli_args(args: &str) -> Option<&str> {
    let args = args.trim_start();
    let rest = args.strip_prefix("acp")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// `agy acp` on `program`; `--app-data-dir antigravity-acp` keeps its ACP state apart from `antigravity-cli`'s.
///
/// The ACP prefix stays in `program`: ACP terminal sign-in methods rebuild their command from it plus their own
/// login arguments, and must run `agy acp …` rather than a bare `agy --login`.
fn acp_command(program: &str, gemini_home: Option<&str>) -> Cmd {
    let mut prefix = format!("{program} acp");
    if let Some(home) = gemini_home {
        prefix.push_str(" --gemini-dir ");
        prefix.push_str(&shell::quote(home));
    }
    prefix.push_str(" --app-data-dir antigravity-acp");
    Cmd { program: prefix, args: String::new() }
}

/// `GEMINI_HOME` as the agent gets it: its launch environment's, else the one it inherits.
/// `agy` reads only `--gemini-dir`, so this must reach it as that.
fn gemini_home(env: &[(String, String)]) -> Option<String> {
    let set = env.iter().find(|(name, _)| name == "GEMINI_HOME").map(|(_, value)| value.clone());
    set.or_else(|| std::env::var("GEMINI_HOME").ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The folder `agy` keeps its state in for the launch environment `env`: its `GEMINI_HOME`, else `~/.gemini`.
pub(crate) fn gemini_dir(env: &[(String, String)]) -> Option<PathBuf> {
    gemini_home(env).map(PathBuf::from).or_else(|| dirs::home_dir().map(|home| home.join(".gemini")))
}

/// Checks a started `agy acp`: the official server ([`ready`]), signed in where the login holds only the registry
/// build's token. `agy` keeps its default login in the Keychain, so only asking it tells: `session/list` answers
/// "Authentication required" when it isn't signed in. A login with no token at all stays on `agy`, to sign in there.
pub(crate) async fn check_started(acp: &crate::acp::Acp, init: &Value, env: &[(String, String)]) -> anyhow::Result<()> {
    anyhow::ensure!(ready(init), "the Antigravity ACP server isn't ready");
    let Some(home) = gemini_dir(env) else { return Ok(()) };
    if crate::accounts::antigravity_cli_signed_in(&home) || !crate::accounts::antigravity_registry_signed_in(&home) {
        return Ok(());
    }
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let listed = tokio::time::timeout(AUTH_CHECK, acp.request("session/list", serde_json::json!({"cwd": cwd}))).await;
    match listed {
        Ok(Err(e)) if crate::acp::needs_sign_in(&e) => Err(RegistrySignIn.into()),
        // Anything else is for the session itself to report.
        _ => Ok(()),
    }
}

/// Whether the server answered like the official Antigravity ACP server with
/// the session operations Codync needs. The real 1.5.25 handshake uses both
/// `loadSession` and `sessionCapabilities.load`; either may be present.
pub fn ready(init: &Value) -> bool {
    if init["agentInfo"]["name"].as_str() != Some(SERVER_NAME) || init["protocolVersion"].as_i64() != Some(1) {
        return false;
    }
    let caps = &init["agentCapabilities"];
    let loaded = caps["loadSession"].as_bool().unwrap_or(false) || caps["sessionCapabilities"]["load"].is_object();
    let resumed = caps["sessionCapabilities"]["resume"].is_object();
    let listed = caps["sessionCapabilities"]["list"].is_object();
    loaded && resumed && listed
}

/// Which server the registry build is (`agent_server_started`'s `registry_build`, an analytics category).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryBuild {
    /// The `agy` CLI itself (1.5.29 on): started like `agy acp` ([`prepare`]).
    Cli,
    /// The older `.par` server, started with its own command.
    Par,
}

impl RegistryBuild {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Par => "par",
        }
    }

    fn of_args(args: &str) -> Self {
        if registry_cli_args(args).is_some() { Self::Cli } else { Self::Par }
    }
}

/// Which server the registry's current `antigravity-acp` build for this platform is, when it has one.
pub fn registry_build() -> Option<RegistryBuild> {
    let agent = registry::agent("antigravity-acp")?;
    registry::binary_args(&agent).map(|args| RegistryBuild::of_args(&args))
}

/// The registry build exists only for platforms with a downloadable binary.
/// An agent with no binary for this platform must not be offered as a build.
pub fn registry_build_available() -> bool {
    registry::agent("antigravity-acp").is_some_and(|agent| registry::launch_kind(&agent).is_some())
}

/// Removes a stale `gemini-api-key` auth override in `home` before starting the ACP server
/// (docs/upstream-agents/antigravity.md). Only the override file is touched: OAuth tokens and
/// account files stay intact.
fn clear_stale_auth_state(home: &Path) {
    for rel in ["antigravity-acp/cache/acp-auth-state.json", "antigravity-acp/acp-auth-state.json"] {
        let path = home.join(rel);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                tracing::warn!(error = format!("{e:#}"), "couldn't read Antigravity's sign-in state");
                continue;
            }
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(e) => {
                tracing::warn!(error = format!("{e:#}"), "Antigravity's sign-in state isn't JSON; left as it is");
                continue;
            }
        };
        let stale = ["methodId", "authType", "type", "provider"]
            .iter()
            .any(|key| value.get(key).and_then(Value::as_str) == Some("gemini-api-key"));
        if stale && let Err(e) = std::fs::remove_file(&path) {
            tracing::warn!(error = format!("{e:#}"), "couldn't remove Antigravity's stale API key sign-in state");
        }
    }
}
