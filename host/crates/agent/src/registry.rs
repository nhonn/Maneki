//! The official ACP agent registry (<https://agentclientprotocol.com/registry>):
//! ~40 coding agents with a known-good way to launch each over ACP — an npm or
//! Python package, or a per-platform binary archive, each installed once, on first
//! use, into its build folder and started from there.
//!
//! Registry JSON is untrusted input: ids, versions and commands become paths on
//! disk, so they're checked before use.

mod npm;
mod uv;

pub use uv::fast_agent_entry_missing;

use crate::LockExt;
use crate::shell;
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

const URL: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
/// Upstream updates hourly; once a day is plenty for picking agents.
const REFRESH_EVERY: Duration = Duration::from_hours(24);

/// The wait after the first failed download when there is no saved copy: without one, the agents that need a registry
/// build can't be installed. It doubles with every failure, up to [`RETRY_AT_MOST`].
const RETRY_AFTER: Duration = Duration::from_secs(5);
const RETRY_AT_MOST: Duration = Duration::from_mins(10);

static CACHE: Mutex<Option<Value>> = Mutex::new(None);

/// How long a list of agents waits for the first download, well inside a client's 20 s for its `hello`.
// ponytail: a first download slower than this leaves the agents that need it out of lists already sent, until the
// client asks again; an event carrying the new list would cover it.
const FIRST_DOWNLOAD_WAIT: Duration = Duration::from_secs(5);
/// The first download runs, with no saved copy to answer from meanwhile.
static FIRST_DOWNLOAD: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::Sender::new(false));

/// How this machine would launch a registry agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// A per-platform archive, downloaded once into `~/.maneki/agents`.
    Download,
    /// An npm package (the registry's `npx` distribution), installed once with npm into `~/.maneki/agents`.
    Npx,
    /// A Python package (the registry's `uvx` distribution), installed once with `uv tool install` into
    /// `~/.maneki/agents`.
    Uvx,
}

fn cache_file() -> PathBuf {
    super::setup::get().data_dir.join("registry.json")
}

/// Registry agents (from memory, else the on-disk copy).
pub fn agents() -> Vec<Value> {
    let mut cache = CACHE.locked();
    if cache.is_none() {
        *cache = std::fs::read_to_string(cache_file()).ok().and_then(|s| serde_json::from_str(&s).ok());
    }
    cache.as_ref().and_then(|v| v["agents"].as_array().cloned()).unwrap_or_default()
}

pub fn agent(id: &str) -> Option<Value> {
    agents().into_iter().find(|a| a["id"] == id)
}

/// Waits for the first download when one runs, so a new host's first lists hold what the registry adds.
pub(crate) async fn first_download() {
    let mut running = FIRST_DOWNLOAD.subscribe();
    if tokio::time::timeout(FIRST_DOWNLOAD_WAIT, running.wait_for(|running| !running)).await.is_err() {
        tracing::warn!("the first ACP registry download is slow; listing the agents without it");
    }
}

/// What became of a first download that failed, with no saved copy to answer from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstDownload {
    /// The first try failed; more follow.
    Failed(DownloadError),
    /// A later try, the `attempts`th, got it `waited` after the first began.
    Recovered { attempts: u32, waited: Duration },
}

/// Why a registry download failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadError {
    Timeout,
    Connect,
    Status,
    Other,
}

impl DownloadError {
    fn of(error: &anyhow::Error) -> Self {
        match error.downcast_ref::<reqwest::Error>() {
            Some(e) if e.is_timeout() => Self::Timeout,
            Some(e) if e.is_connect() => Self::Connect,
            Some(e) if e.is_status() => Self::Status,
            _ => Self::Other,
        }
    }
}

/// Keeps the registry fresh, and tells `report` about a first download that failed. The first download counts as
/// running from this call on, not from the first poll, until a saved copy turns out to make waiting for it needless.
pub fn refresh_loop(report: impl Fn(FirstDownload) + Send) -> impl Future<Output = ()> + Send {
    FIRST_DOWNLOAD.send_replace(true);
    keep_fresh(fetch, report)
}

async fn keep_fresh<D: Future<Output = Result<Value>> + Send>(
    download: impl Fn() -> D + Send,
    report: impl Fn(FirstDownload) + Send,
) {
    let mut has_copy = match tokio::task::spawn_blocking(agents).await {
        Ok(saved) => !saved.is_empty(),
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't read the saved ACP registry");
            false
        }
    };
    if has_copy {
        FIRST_DOWNLOAD.send_replace(false);
    }
    let began = Instant::now();
    let mut failures = 0;
    loop {
        let wait = match download().await {
            Ok(v) => {
                if let Err(error) = tokio::fs::write(cache_file(), v.to_string()).await {
                    tracing::warn!(error = format!("{error:#}"), "couldn't cache the ACP registry");
                }
                *CACHE.locked() = Some(v);
                if !has_copy && failures > 0 {
                    report(FirstDownload::Recovered { attempts: failures + 1, waited: began.elapsed() });
                }
                has_copy = true;
                REFRESH_EVERY
            }
            Err(error) if has_copy => {
                tracing::info!(error = format!("{error:#}"), "ACP registry refresh failed; using the cached copy");
                REFRESH_EVERY
            }
            Err(error) => {
                if failures == 0 {
                    report(FirstDownload::Failed(DownloadError::of(&error)));
                }
                failures += 1;
                let wait = retry_after(failures);
                tracing::warn!(
                    error = format!("{error:#}"),
                    retry_secs = wait.as_secs(),
                    "ACP registry download failed, with no saved copy"
                );
                wait
            }
        };
        FIRST_DOWNLOAD.send_replace(false);
        tokio::time::sleep(wait).await;
    }
}

/// How long to wait after the `failures`th failed download in a row.
fn retry_after(failures: u32) -> Duration {
    RETRY_AFTER.saturating_mul(2u32.saturating_pow(failures.saturating_sub(1))).min(RETRY_AT_MOST)
}

async fn fetch() -> Result<Value> {
    let v: Value = (super::setup::get().http)()
        .get(URL)
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if !v["agents"].is_array() {
        bail!("unexpected registry format");
    }
    Ok(v)
}

pub fn platform() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", "x86_64") => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        ("windows", "x86_64") => "windows-x86_64",
        _ => return None,
    })
}

/// This machine's build in a registry `distribution`.
fn binary(distribution: &Value) -> Option<&Value> {
    binary_for(distribution, platform()?)
}

/// Windows on ARM falls back to the x64 build, which Windows 11 runs through Prism.
fn binary_for<'a>(distribution: &'a Value, platform: &str) -> Option<&'a Value> {
    let prism = (platform == "windows-aarch64").then_some("windows-x86_64");
    std::iter::once(platform).chain(prism).map(|p| &distribution["binary"][p]).find(|target| target.is_object())
}

pub fn launch_kind(agent: &Value) -> Option<Launch> {
    let d = &agent["distribution"];
    let on_path = crate::backends::on_path;
    if binary(d).is_some() {
        return Some(Launch::Download);
    }
    if d["npx"].is_object() && on_path("npm") {
        return Some(Launch::Npx);
    }
    if d["uvx"].is_object() && on_path("uv") {
        return Some(Launch::Uvx);
    }
    None
}

/// The agent runs on Node here: an npm package, with no build of its own for this platform.
pub fn needs_node(agent: &Value) -> bool {
    let d = &agent["distribution"];
    d["npx"].is_object() && binary(d).is_none()
}

/// The arguments this machine's downloadable build of `agent` starts with, when it has one.
pub fn binary_args(agent: &Value) -> Option<String> {
    binary(&agent["distribution"]).map(args_of)
}

fn args_of(v: &Value) -> String {
    v["args"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(shell::quote).collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// `KEY=value ` pairs from a registry `env` object.
pub fn env_prefix(env: &Value) -> String {
    shell::env_prefix(env.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.as_str(), v.as_str()?))))
}

/// One path component made only of `[A-Za-z0-9._-]` and not `.`/`..`.
fn safe_component(s: &str) -> Option<&str> {
    let ok = !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    ok.then_some(s)
}

/// A relative path that stays inside its base directory (no `..`, no root).
fn contained(rel: &str) -> Option<&Path> {
    let p = Path::new(rel);
    p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then_some(p)
}

/// How to run a registry agent: `program` alone (what ACP `terminal` sign-in
/// methods add their own args to) and `args` for its ACP mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd {
    pub program: String,
    pub args: String,
}

impl Cmd {
    /// The shell command that starts it over ACP stdio.
    pub fn acp(&self) -> String {
        if self.args.is_empty() { self.program.clone() } else { format!("{} {}", self.program, self.args) }
    }
}

/// One way to start an agent. A registry build is resolved only when it's tried: that can mean a
/// download, which an installed CLI that starts never needs.
pub enum Candidate {
    /// Runs as it is: an installed CLI's own ACP mode, or a bot's own command.
    Ready(Cmd),
    /// A registry agent, downloaded first if needed.
    Build(Value),
}

impl Candidate {
    /// `progress` receives short status lines ("Downloading Cursor…").
    pub async fn resolve(self, progress: impl Fn(&str)) -> Result<Cmd> {
        match self {
            Self::Ready(cmd) => Ok(cmd),
            Self::Build(agent) => command(&agent, progress).await,
        }
    }

    /// Starting it downloads nothing first: a build counts once [`downloaded`]; one this computer can't run at all
    /// downloads nothing, and [`resolve`](Self::resolve) says what it needs.
    pub async fn on_computer(&self) -> bool {
        match self {
            Self::Ready(_) => true,
            // The e2e sandbox runs none: none is here ([`crate::real_agents`]).
            Self::Build(_) if crate::real_agents::refused() => false,
            Self::Build(agent) => launch_kind(agent).is_none() || downloaded(agent).await == Some(true),
        }
    }
}

/// Downloads the agent first if needed.
/// `progress` receives short status lines ("Downloading Cursor…").
pub async fn command(agent: &Value, progress: impl Fn(&str)) -> Result<Cmd> {
    if crate::real_agents::refused() {
        return Err(crate::real_agents::refuse(agent["id"].as_str().unwrap_or("agent"), "registry build").await);
    }
    let name = agent["name"].as_str().unwrap_or("agent");
    let d = &agent["distribution"];
    match launch_kind(agent) {
        Some(Launch::Download) => {
            let target = binary(d).ok_or_else(|| anyhow!("no download for this platform"))?;
            let cmd =
                target["cmd"].as_str().and_then(contained).ok_or_else(|| anyhow!("registry entry has a bad cmd"))?;
            let dir = install_binary(agent, target, cmd, &progress).await?;
            Ok(Cmd {
                program: format!("{}{}", env_prefix(&target["env"]), shell::quote(&dir.join(cmd).to_string_lossy())),
                args: args_of(target),
            })
        }
        Some(Launch::Npx) => {
            let npx = &d["npx"];
            let spec = npx["package"]
                .as_str()
                .and_then(npm::Spec::parse)
                .ok_or_else(|| anyhow!("registry entry has a bad npm package"))?;
            let install = async || {
                install_build(agent, Launch::Npx, spec.spec, async |dir| {
                    progress(&format!("Downloading {name}…"));
                    npm::install(dir, spec).await
                })
                .await
            };
            let dir = install().await?;
            if let Some(bin) = npm::bin(&dir, spec).await {
                return Ok(installed_cmd(npx, &bin));
            }
            // Installed once but its launcher is gone since (a cleaned-up folder): installed again, as `npx -y` would.
            let _ = tokio::fs::remove_file(dir.join(".installed")).await;
            let dir = install().await?;
            let bin = npm::bin(&dir, spec).await.ok_or_else(|| anyhow!("{name} has no command to run"))?;
            Ok(installed_cmd(npx, &bin))
        }
        Some(Launch::Uvx) => {
            let uvx = &d["uvx"];
            let spec = uvx["package"]
                .as_str()
                .and_then(uv::Spec::parse)
                .ok_or_else(|| anyhow!("registry entry has a bad Python package"))?;
            let mark = uvx["package"].as_str().unwrap_or_default();
            let install = async || {
                install_build(agent, Launch::Uvx, mark, async |dir| {
                    progress(&format!("Downloading {name}…"));
                    uv::install(dir, spec).await
                })
                .await
            };
            let dir = install().await?;
            if let Some(bin) = uv::bin(&dir, spec).await {
                return Ok(spec.command(uvx, &bin));
            }
            // As an npm build's: the command it lost is installed again, as `uvx` would.
            let _ = tokio::fs::remove_file(dir.join(".installed")).await;
            let dir = install().await?;
            let bin = uv::bin(&dir, spec).await.ok_or_else(|| anyhow!("{name} has no command to run"))?;
            Ok(spec.command(uvx, &bin))
        }
        None if needs_node(agent) => bail!("{name} needs Node.js on this computer: add it in Extensions"),
        None => bail!("{name} has no build for this computer (needs uv)"),
    }
}

/// Starts the command `bin` of an installed npm or Python build, as its registry `distribution` entry says.
fn installed_cmd(entry: &Value, bin: &Path) -> Cmd {
    Cmd {
        program: format!("{}{}", env_prefix(&entry["env"]), shell::quote(&bin.to_string_lossy())),
        args: args_of(entry),
    }
}

/// Codync already has `agent`'s registry build on this computer: its archive unpacked, or its npm or Python package
/// installed. `None`: this computer can't run it.
pub(crate) async fn downloaded(agent: &Value) -> Option<bool> {
    let kind = launch_kind(agent)?;
    let mark = match kind {
        Launch::Download => "",
        Launch::Npx => agent["distribution"]["npx"]["package"].as_str()?,
        Launch::Uvx => agent["distribution"]["uvx"]["package"].as_str()?,
    };
    let dir = build_dir(agent).ok()?;
    if !installed(&dir, mark).await {
        return Some(false);
    }
    // A partial cleanup can leave the marker behind. Starting a package without its launcher reinstalls it.
    Some(match kind {
        Launch::Download => true,
        Launch::Npx => npm::bin(&dir, npm::Spec::parse(mark)?).await.is_some(),
        Launch::Uvx => uv::bin(&dir, uv::Spec::parse(mark)?).await.is_some(),
    })
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes).iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `~/.maneki/agents/<id>/<version>`, where an archive is unpacked or an npm package installed.
fn build_dir(agent: &Value) -> Result<PathBuf> {
    let id = agent["id"].as_str().and_then(safe_component).ok_or_else(|| anyhow!("registry entry has a bad id"))?;
    let version = agent["version"].as_str().and_then(safe_component).unwrap_or("latest");
    Ok(super::setup::get().data_dir.join("agents").join(id).join(version))
}

/// Why installing a registry build failed: analytics' `error`, never the error's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallError {
    /// The entry names no archive, or one that isn't HTTPS.
    BadEntry,
    Download,
    Checksum,
    /// The archive didn't unpack, or its files couldn't be written.
    Unpack,
    /// npm couldn't be run.
    NpmMissing,
    /// `npm install` failed.
    Npm,
    /// uv couldn't be run.
    UvMissing,
    /// `uv tool install` failed.
    Uv,
    Timeout,
    /// The package installed has no command npx or uvx would run.
    NoBin,
    /// The build folder couldn't be emptied or marked.
    Folder,
}

/// One install of a registry build, for analytics' `agent_build_installed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// The registry id (`pi-acp`).
    pub agent: String,
    pub kind: Launch,
    /// How long it took, or why it failed.
    pub outcome: Result<Duration, InstallError>,
}

static REPORT: OnceLock<Box<dyn Fn(Installed) + Send + Sync>> = OnceLock::new();

/// Tells `report` of every install of a registry build this process makes (the first call wins).
pub fn report_installs(report: impl Fn(Installed) + Send + Sync + 'static) {
    let _ = REPORT.set(Box::new(report));
}

/// An install that failed, and why.
struct Failed {
    why: InstallError,
    error: anyhow::Error,
}

impl Failed {
    fn new(why: InstallError, error: anyhow::Error) -> Self {
        Self { why, error }
    }
}

trait Why<T> {
    fn why(self, why: InstallError) -> std::result::Result<T, Failed>;
}

impl<T, E: Into<anyhow::Error>> Why<T> for std::result::Result<T, E> {
    fn why(self, why: InstallError) -> std::result::Result<T, Failed> {
        self.map_err(|e| Failed::new(why, e.into()))
    }
}

/// The build in `dir` finished installing: its `.installed` holds `mark` (an npm or Python build's package; empty for
/// an archive). An install cut short has none, and a registry entry whose package changed under the same version another.
async fn installed(dir: &Path, mark: &str) -> bool {
    tokio::fs::read_to_string(dir.join(".installed")).await.is_ok_and(|m| m == mark)
}

/// Runs `command` (`npm install`, `uv tool install`, named `what`) in `dir` to its end, 20 minutes at most: the first
/// Codex download took minutes. `error_line` picks what went wrong from its stderr; `why` is (it couldn't be run, it
/// failed).
async fn run_installer(
    mut command: tokio::process::Command,
    dir: &Path,
    what: &str,
    error_line: fn(&str) -> &str,
    why: (InstallError, InstallError),
) -> std::result::Result<(), Failed> {
    let run = command.current_dir(dir).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    match tokio::time::timeout(Duration::from_mins(20), run).await {
        Ok(Ok(out)) if out.status.success() => Ok(()),
        Ok(Ok(out)) => {
            let error = error_line(&String::from_utf8_lossy(&out.stderr)).to_owned();
            Err(Failed::new(why.1, anyhow!("{what} failed: {error}")))
        }
        Ok(Err(error)) => Err(Failed::new(why.0, anyhow::Error::new(error).context(format!("running {what}")))),
        Err(_) => Err(Failed::new(InstallError::Timeout, anyhow!("{what} timed out"))),
    }
}

/// The installs of one kind, one at a time: a sign-in check and a usage reading can start the same agent at once, and
/// installing side by side, each would delete the other's files.
// ponytail: one lock for every agent of a kind. Per agent if one big download holding up another hurts.
fn install_lock(kind: Launch) -> &'static tokio::sync::Mutex<()> {
    static ARCHIVES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static NPM: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static UV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    match kind {
        Launch::Download => &ARCHIVES,
        Launch::Npx => &NPM,
        Launch::Uvx => &UV,
    }
}

/// Installs `agent`'s build into [`build_dir`] unless it is there: `fill` puts it into the emptied folder, which is then
/// marked `.installed` with `mark`, and the other versions of that build are removed.
async fn install_build(
    agent: &Value,
    kind: Launch,
    mark: &str,
    fill: impl AsyncFnOnce(&Path) -> std::result::Result<(), Failed>,
) -> Result<PathBuf> {
    let dir = build_dir(agent)?;
    // Before the `.installed` check: a removal running now either sees this folder or has already taken `.installed`.
    STARTED_FROM.locked().insert(dir.clone());
    if installed(&dir, mark).await {
        return Ok(dir);
    }
    let _one_at_a_time = install_lock(kind).lock().await;
    if installed(&dir, mark).await {
        return Ok(dir);
    }
    let began = Instant::now();
    let filled = async {
        let _ = tokio::fs::remove_dir_all(&dir).await;
        tokio::fs::create_dir_all(&dir).await.why(InstallError::Folder)?;
        fill(&dir).await?;
        tokio::fs::write(dir.join(".installed"), mark).await.why(InstallError::Folder)?;
        let done = dir.clone();
        tokio::task::spawn_blocking(move || remove_other_versions(&done)).await.why(InstallError::Folder)
    }
    .await;
    let id = agent["id"].as_str().unwrap_or("agent");
    if let Some(report) = REPORT.get() {
        let outcome = filled.as_ref().map(|()| began.elapsed()).map_err(|f| f.why);
        report(Installed { agent: id.to_owned(), kind, outcome });
    }
    filled.map_err(|f| f.error.context(format!("installing {id}")))?;
    Ok(dir)
}

/// Downloads + extracts a binary distribution into [`build_dir`].
async fn install_binary(agent: &Value, target: &Value, cmd: &Path, progress: &impl Fn(&str)) -> Result<PathBuf> {
    let id = agent["id"].as_str().unwrap_or("agent");
    install_build(agent, Launch::Download, "", async |dir| {
        let url = target["archive"]
            .as_str()
            .ok_or_else(|| anyhow!("registry entry has no archive"))
            .why(InstallError::BadEntry)?;
        if !url.starts_with("https://") {
            return Err(Failed::new(InstallError::BadEntry, anyhow!("refusing a non-HTTPS download for {id}")));
        }
        progress(&format!("Downloading {}…", agent["name"].as_str().unwrap_or(id)));
        let file_name = asset_name(url);
        let bytes = download(url, Duration::from_mins(10))
            .await
            .with_context(|| format!("downloading {file_name} for {id}"))
            .why(InstallError::Download)?;
        if let Some(want) = target["sha256"].as_str()
            && !sha256_hex(&bytes).eq_ignore_ascii_case(want)
        {
            return Err(Failed::new(InstallError::Checksum, anyhow!("download checksum mismatch for {id}")));
        }
        progress("Installing…");
        let (archive, dir, cmd) = (dir.join(file_name), dir.to_owned(), cmd.to_owned());
        tokio::task::spawn_blocking(move || -> Result<()> {
            std::fs::write(&archive, &bytes)?;
            extract(&archive, &dir, &cmd)
        })
        .await
        .why(InstallError::Unpack)?
        .why(InstallError::Unpack)
    })
    .await
}

/// The file name at the end of `url`, without its query.
fn asset_name(url: &str) -> &str {
    url.rsplit('/').next().and_then(|f| f.split('?').next()).and_then(safe_component).unwrap_or("download")
}

/// GETs `url` whole. Errors leave the URL out: a release asset redirects to a signed, temporary URL, and the error is
/// shown in the chat (#783).
async fn download(url: &str, timeout: Duration) -> Result<Vec<u8>> {
    async { (super::setup::get().http)().get(url).timeout(timeout).send().await?.error_for_status()?.bytes().await }
        .await
        .map(Vec::from)
        .map_err(|e: reqwest::Error| e.without_url().into())
}

/// The builds this host run has started agents from. One may still run, and an adapter can open each new session with
/// a CLI shipped beside it (#500), so its folder stays until the host restarts and a later update removes it.
// ponytail: grows by one build per update while the host runs; count live processes per folder if disk use hurts.
static STARTED_FROM: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Registry builds update often; keep only the version just installed, and the ones agents may still run from.
fn remove_other_versions(installed: &Path) {
    let Some(parent) = installed.parent() else { return };
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    let started = STARTED_FROM.locked();
    for e in entries.flatten() {
        let p = e.path();
        if p != installed && p.is_dir() && !started.contains(&p) {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

/// Blocking: unpacks `archive` into `dir` and makes `cmd` executable.
pub(crate) fn extract(archive: &Path, dir: &Path, cmd: &Path) -> Result<()> {
    let name = archive.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    // Windows' bsdtar (`tar.exe`) reads zips too; it has no `unzip`.
    let status = if archive.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) && cfg!(unix) {
        std::process::Command::new("unzip").arg("-q").arg("-o").arg(archive).arg("-d").arg(dir).status()
    } else if [".zip", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".tar"].iter().any(|e| name.ends_with(e)) {
        // Both GNU tar and bsdtar refuse `..` members by default.
        std::process::Command::new("tar").arg("-xf").arg(archive).arg("-C").arg(dir).status()
    } else {
        // Raw binary: it *is* the command.
        let exe = dir.join(cmd);
        if let Some(parent) = exe.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(archive, &exe)?;
        #[cfg(unix)]
        chmod_x(&exe)?;
        return Ok(());
    }
    .context("running the extractor")?;
    if !status.success() {
        bail!("couldn't extract {}", archive.display());
    }
    let _ = std::fs::remove_file(archive);
    #[cfg(unix)]
    if dir.join(cmd).exists() {
        chmod_x(&dir.join(cmd))?;
    }
    Ok(())
}

#[cfg(unix)]
fn chmod_x(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut p = std::fs::metadata(path)?.permissions();
    p.set_mode(p.mode() | 0o755);
    std::fs::set_permissions(path, p)?;
    Ok(())
}
