//! Bots' agents in the OS sandbox (`maneki-sandbox`, [Codync sandbox](../../../docs/plans/codync-sandbox.md)): which
//! profile a session runs under, the policy it becomes, and the command line that applies it.
//!
//! The agent's command line gets `maneki-host sandbox-run <policy> --` in front ([`wrap_command`]): that helper
//! applies the policy to itself and runs the agent, so it works through the shim unchanged and `maneki-agent` needs
//! no sandbox of its own.

mod git_config;
mod policy;
mod proxy;
mod run;
mod setting;
mod token;

use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use anyhow::{Context as _, Result, bail};
use maneki_agent::native::claude::launch_files;
use maneki_sandbox::{Policy, Snapshot, Support};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) use policy::{build, private_paths, real, remote_shell, runtime_dirs};
pub(crate) use proxy::{Answer, Answers, Blocked, Proxy};
pub(crate) use run::{RUN_ARG, run_args};
pub(crate) use setting::{
    CantHold, Held, Hold, Network, OutsideFolders, Sandbox, add_domain, box_in, fixed_in_settings, folders, held,
    keeps_fallbacks, limited_servers, of as setting_of, saved, servers_changed, set, wire,
};
pub(crate) use token::{ENV as TOKEN_ENV, Grant, Kind as GrantKind, check as check_token, token_for};

/// Which sandbox a session runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Profile {
    /// None.
    Off,
    /// A plan thread: nothing writable but the temp folders and the agent's own state.
    PlanReadOnly,
    /// A side question (`chat::side`): the same read-only policy, in the bot's own folder.
    SideReadOnly,
    /// An outside app's thread below Allow (one with a ceiling): its folder writable, but Codync's data folder (its
    /// token among it) and the user's credentials out of sight, so its agent reaches the host only through its own
    /// servers, as that thread.
    AppThread,
    /// A bot whose user turned Codync's sandbox on, and its threads: the folders its Sandbox setting lists writable
    /// ([`setting::folders`]), the rest as for an app's thread. One it can't hold gets no turn.
    Bot,
}

impl Profile {
    /// The profile `cfg`'s agent runs under: a plan thread always read only (it gets no turn where the sandbox can't
    /// hold it: [`unavailable_for`]), anything else unsandboxed.
    pub(crate) fn of(cfg: &BotConfig) -> Self {
        if cfg.plan { Self::PlanReadOnly } else { Self::Off }
    }

    /// The profile bot or thread `cfg`'s agent runs under: [`Profile::of`], or by its bot's Sandbox setting, an
    /// outside app's thread below Allow in [`Profile::AppThread`] and the bot's own work in [`Profile::Bot`].
    pub(crate) fn of_in(store: &Store, cfg: &BotConfig) -> Self {
        match app_thread(store, cfg) {
            Some(app) => app.profile,
            None if Self::of(cfg) == Self::Off && held(store, cfg) == Held::Codync => Self::Bot,
            None => Self::of(cfg),
        }
    }

    /// The `kind` its analytics events carry.
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::PlanReadOnly => "plan",
            Self::SideReadOnly => "side",
            Self::AppThread => "app",
            Self::Bot => "bot",
        }
    }
}

/// How an outside app's thread below Allow runs ([`app_thread`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AppThread {
    pub(crate) profile: Profile,
    /// It gets only the servers of an app's thread, with a token of its own, and none of the user's connectors.
    pub(crate) own_servers: bool,
    /// The bot's setting keeps such threads isolated but nothing here can hold this one: its turns run at Ask.
    pub(crate) unheld: bool,
}

/// How thread `cfg` runs, when an outside app started it at a level below Allow. Isolated by default
/// (`Sandbox::isolate_apps`); always where Codync's sandbox holds the bot itself, so an app's thread is never freer
/// than its bot, and there it doesn't start where it can't be held. A plan thread is held as one.
pub(crate) fn app_thread(store: &Store, cfg: &BotConfig) -> Option<AppThread> {
    let by = crate::chat::work::external::of_thread(store, cfg)?;
    if by.level >= crate::access::Level::Allow {
        return None;
    }
    if cfg.plan {
        return Some(AppThread { profile: Profile::PlanReadOnly, own_servers: true, unheld: false });
    }
    let isolated = AppThread { profile: Profile::AppThread, own_servers: true, unheld: false };
    if held(store, cfg) == Held::Codync {
        return Some(isolated);
    }
    if !setting::of(store, cfg).isolate_apps {
        return Some(AppThread { profile: Profile::Off, ..isolated });
    }
    let holds = setting::unavailable(store, cfg).is_none() && locks_copied(cfg);
    Some(if holds { isolated } else { AppThread { profile: Profile::Off, own_servers: false, unheld: true } })
}

/// What a running agent was started under, compared with what its next turn needs: an agent started under anything
/// else is started again. None: outside the sandbox, with the computer's own token.
pub(crate) fn started_under(store: &Store, cfg: &BotConfig, profile: Profile) -> Option<String> {
    let own_servers = app_thread(store, cfg).is_some_and(|app| app.own_servers);
    let folders = if profile == Profile::Bot { folders(store, cfg).unwrap_or_default() } else { Vec::new() };
    // A domain counts at once; the choice itself and the ports are in the kernel's rules.
    let network = setting::limited(store, cfg, profile).map(|limited| format!(" {limited:?}")).unwrap_or_default();
    (profile != Profile::Off || own_servers).then(|| format!("{} {own_servers} {folders:?}{network}", profile.kind()))
}

/// Whether what an agent was started under ([`started_under`]) is the OS sandbox, not only a token of its own.
pub(crate) fn is_sandboxed(under: &str) -> bool {
    under.split(' ').next() != Some(Profile::Off.kind())
}

/// Whether the locked paths an outside app's thread `cfg` runs with can be copied before its agent starts, where the
/// kernel can't keep them read only (Landlock, Windows: `maneki_sandbox::snapshot_locked`). One too large to copy (a
/// big `.idea`) leaves the thread outside the sandbox, at Ask, instead of its agent never starting.
fn locks_copied(cfg: &BotConfig) -> bool {
    // ponytail: copies them on each check (16 MiB at most, nothing on macOS or under bubblewrap); a size-only walk if
    // that ever shows.
    maneki_sandbox::snapshot_locked(&build(Profile::AppThread, cfg, &[], None, &[])).is_ok()
}

/// The git config of the agent's folder couldn't be read, so what it names (a hooks folder) can't be locked: the
/// agent doesn't start in the sandbox.
#[derive(Debug)]
pub(crate) struct GitConfigUnread(pub(crate) anyhow::Error);

impl std::fmt::Display for GitConfigUnread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "The sandbox couldn't read this folder's git config, so the agent didn't start: {:#}", self.0)
    }
}

impl std::error::Error for GitConfigUnread {}

/// A sandboxed start, readied ([`ready`]): the policy the agent's command runs under, and the locked paths its
/// sandbox can't block (Linux), put back after each turn and when it ends ([`restore`]).
pub(crate) struct Ready {
    pub(crate) policy: Policy,
    pub(crate) locks: Arc<Snapshot>,
    /// The agent's only way out, where its bot's network is limited: kept for as long as the agent runs.
    pub(crate) proxy: Option<Proxy>,
}

/// Readies a sandboxed start of `cfg`'s agent under `profile` (not [`Profile::Off`]): [`prepare`], then a snapshot of
/// what it locks, off the async workers (it runs git and copies files). A failure is reported
/// (`sandbox_start_failed`) and the agent doesn't start. `answers`: the user's about the domains it wants to reach.
pub(crate) async fn ready(
    hub: &Arc<Hub>,
    profile: Profile,
    cfg: &BotConfig,
    env: &mut Vec<(String, String)>,
    original: Option<&Path>,
    answers: &Arc<Answers>,
) -> Result<Ready> {
    let proxy = proxy_for(hub, cfg, setting::limited(&hub.store, cfg, profile), env, answers)
        .await
        .inspect_err(|e| crate::analytics::sandbox_failed(hub, profile, e))?;
    let ports = proxy.as_ref().map(Proxy::ports);
    let (cfg, mut given, original) = (cfg.clone(), std::mem::take(env), original.map(Path::to_path_buf));
    let folders =
        given_folders(&hub.store, profile, &cfg).inspect_err(|e| crate::analytics::sandbox_failed(hub, profile, e))?;
    let readied = tokio::task::spawn_blocking(move || {
        let ready = prepare(profile, &cfg, &mut given, original.as_deref(), &folders).and_then(|mut policy| {
            policy.network = ports.map_or(policy.network, maneki_sandbox::Network::Ports);
            let locks = maneki_sandbox::snapshot_locked(&policy).map_err(anyhow::Error::from)?;
            Ok(Ready { policy, locks: Arc::new(locks), proxy: None })
        });
        (ready, given)
    })
    .await;
    let ready = match readied {
        Ok((ready, given)) => {
            *env = given;
            ready
        }
        Err(e) => Err(anyhow::Error::from(e).context("readying the sandbox")),
    };
    ready.map(|ready| Ready { proxy, ..ready }).inspect_err(|e| crate::analytics::sandbox_failed(hub, profile, e))
}

/// Starts the proxy an agent or dev server of `cfg` goes out through, held to `limits`, and points its launch
/// environment `env` at it; none without limits. Fails where this computer can't limit it (any more).
pub(crate) async fn proxy_for(
    hub: &Arc<Hub>,
    cfg: &BotConfig,
    limits: Option<(Network, Vec<u16>)>,
    env: &mut Vec<(String, String)>,
    answers: &Arc<Answers>,
) -> Result<Option<Proxy>> {
    let Some((network, ports)) = limits else { return Ok(None) };
    if let Some(gap) = setting::network_gap() {
        bail!(CantHold { agent: crate::agent::fallback::name(&cfg.backend), why: gap });
    }
    let proxy = Proxy::start(hub, cfg, (network, &ports), env, answers.clone()).await?;
    proxy.point(env);
    Ok(Some(proxy))
}

/// The folders `profile` gives `cfg`'s agent besides its own: a bot's, by its Sandbox setting. Fails where the sandbox
/// can't hold a bot the user turned it on for, or an app's thread of such a bot works outside the bot's folders.
fn given_folders(store: &Store, profile: Profile, cfg: &BotConfig) -> Result<Vec<PathBuf>> {
    let bots = profile == Profile::Bot || (profile == Profile::AppThread && held(store, cfg) == Held::Codync);
    if !bots {
        return Ok(Vec::new());
    }
    if let Some(u) = setting::unavailable(store, cfg) {
        bail!(CantHold { agent: crate::agent::fallback::name(&cfg.backend), why: u.text });
    }
    let folders = folders(store, cfg)?;
    Ok(if profile == Profile::Bot { folders } else { Vec::new() })
}

/// What a sandboxed agent ran for: where the notice that something was put back goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ran {
    /// A thread's turn: the notice is in its chat.
    Thread,
    /// A side question (`chat::side`): in its bot's chat, kept out of every session (`side: true`).
    Side,
}

/// Puts back `locks` (from [`ready`]), reports what the agent of `cfg` had changed (counts only), and tells the
/// user in its bot's chat which files went back, and which couldn't. Only where the kernel can't block those writes
/// (Linux): a change the user or another agent made to one of them meanwhile is undone too, which the notice says.
pub(crate) async fn restore(hub: &Hub, cfg: &BotConfig, locks: Arc<Snapshot>, ran: Ran) {
    if locks.is_empty() {
        return;
    }
    let cwd = PathBuf::from(&cfg.cwd);
    let (restored, git) = tokio::task::spawn_blocking(move || {
        let restored = locks.restore();
        let git = if restored.is_empty() { 0 } else { policy::named_by_git(&cwd, &restored.put_back) };
        (restored, git)
    })
    .await
    .unwrap_or_default();
    if restored.is_empty() {
        return;
    }
    let bot = cfg.id.as_str();
    tracing::warn!(
        bot,
        put_back = restored.put_back.len(),
        failed = restored.failed.len(),
        "a sandboxed agent changed locked files"
    );
    crate::analytics::sandbox_lock_restored(hub, restored.put_back.len(), restored.failed.len(), git);
    for data in notices(&restored, dirs::home_dir().as_deref(), ran) {
        hub.add_entry(&crate::store::Lane::main(bot), crate::store::EntryKind::Notice, hub.store.live_turn(bot), &data);
    }
}

/// Files a notice of [`restore`] names at most; the rest are counted.
const NAMED: usize = 5;

/// The chat notices for what [`restore`] found: the files put back (info), and those it couldn't put back (error),
/// each named under `home` as `~`. A side question's (`ran`) stay out of every session (`side: true`).
fn notices(restored: &maneki_sandbox::Restored, home: Option<&Path>, ran: Ran) -> Vec<serde_json::Value> {
    use crate::agent::bot::NoticeStyle;
    let back = (!restored.put_back.is_empty()).then(|| {
        let files = named(&restored.put_back, home);
        let text = format!(
            "The agent changed settings that run outside the sandbox later, so the sandbox put them back: {files}. \
             What you or another agent changed there while it ran was undone too."
        );
        (text, NoticeStyle::Info)
    });
    let failed = (!restored.failed.is_empty()).then(|| {
        let files = named(&restored.failed, home);
        let text = format!(
            "The agent changed settings that run outside the sandbox later, and the sandbox couldn't put them back: \
             {files}. Check them before the agent or another program reads them."
        );
        (text, NoticeStyle::Error)
    });
    back.into_iter()
        .chain(failed)
        .map(|(text, style)| {
            let mut data = serde_json::json!({"text": text, "style": style});
            if ran == Ran::Side {
                data["side"] = true.into();
            }
            data
        })
        .collect()
}

/// `paths` joined, under `home` as `~`, at most [`NAMED`] of them and then a count of the rest.
fn named(paths: &[PathBuf], home: Option<&Path>) -> String {
    let name = |p: &PathBuf| match home.and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    };
    let mut names: Vec<String> = paths.iter().take(NAMED).map(name).collect();
    if paths.len() > NAMED {
        names.push(format!("+{}", paths.len() - NAMED));
    }
    names.join(", ")
}

/// Readies a sandboxed start of `cfg`'s agent under `profile`: adds to its launch environment `env` what turns its own
/// sandbox off, and returns the policy. Fails, so the agent doesn't start, where the sandbox can't run.
pub(crate) fn prepare(
    profile: Profile,
    cfg: &BotConfig,
    env: &mut Vec<(String, String)>,
    original: Option<&Path>,
    folders: &[PathBuf],
) -> Result<Policy> {
    if let Support::Unsupported(reason) = support() {
        bail!("This computer can't run the sandbox that holds the agent ({reason}), so it didn't start.");
    }
    let npm = policy::npm_cache();
    if let Err(e) = std::fs::create_dir_all(&npm) {
        tracing::warn!(error = format!("{e:#}"), "couldn't make the sandbox's npm cache");
    }
    let npm = ("npm_config_cache".to_owned(), npm.to_string_lossy().into_owned());
    for (key, value) in maneki_agent::footprint::footprint(&cfg.backend, env).env.into_iter().chain([npm]) {
        env.retain(|(k, _)| *k != key);
        env.push((key, value));
    }
    let mut policy = build(profile, cfg, env, original, folders);
    if cfg.backend == "claude" {
        open_launch_folder(&mut policy, cfg, env)?;
    }
    for folder in std::iter::once(Path::new(&cfg.cwd)).chain(folders.iter().map(PathBuf::as_path)) {
        policy::lock_git(&mut policy, folder)?;
    }
    // The Linux sandboxes skip a writable folder that doesn't exist, so one the agent makes on its first run (pi-acp's
    // `~/.pi/pi-acp`) is made now, where the folder above it is there.
    for dir in policy.writable.iter().filter(|d| !d.exists() && d.parent().is_some_and(Path::exists)) {
        if let Err(e) = std::fs::create_dir(dir) {
            tracing::debug!(error = format!("{e:#}"), "couldn't make an agent's folder before its sandbox");
        }
    }
    // They skip a missing readable folder too: made now, so a file sent while the agent runs is in its reach.
    let uploads = crate::chat::uploads::data_root(&cfg.id);
    std::fs::create_dir_all(&uploads).with_context(|| format!("creating {}", uploads.display()))?;
    // An outside app's thread writes its folder: the refusal is about folders the agent writes besides it.
    if let Some(reason) = launch_refusal(&cfg.cwd, &policy::writable_roots(&cfg.backend, env)) {
        bail!("The sandbox can't hold the agent here ({reason}), so it didn't start.");
    }
    Ok(policy)
}

/// Gives `cfg`'s Claude Code a folder of its own in the data folder, hidden from every other agent, for the texts it
/// starts with (`launch_files`): the shared temporary folders would show them to every sandboxed agent.
fn open_launch_folder(policy: &mut Policy, cfg: &BotConfig, env: &mut Vec<(String, String)>) -> Result<()> {
    let folder = launch_files::root(&crate::service::data_dir()).join(&cfg.id);
    std::fs::create_dir_all(&folder).with_context(|| format!("creating {}", folder.display()))?;
    env.retain(|(name, _)| name != launch_files::DIR_ENV);
    env.push((launch_files::DIR_ENV.to_owned(), folder.to_string_lossy().into_owned()));
    policy.readable.push(folder.clone());
    policy.writable.push(folder);
    Ok(())
}

/// Why an agent starting in `cwd` with `writable` (its policy's writable folders) wouldn't be held read only, checked
/// again as it starts: a login profile's folders (its `CODEX_HOME`) aren't known before its launch environment, and
/// the sandbox leaves temporary folders writable (a plan in one runs on its copy, thrown away after).
fn launch_refusal(cwd: &str, writable: &[PathBuf]) -> Option<String> {
    let folder = canonical(Path::new(cwd));
    if is_temp(&folder) && !crate::chat::work::plan::copy::is_copy(cwd) {
        return Some(format!("{} is inside a temporary folder, which the sandbox leaves writable", folder.display()));
    }
    inside_writable(&folder, writable)
}

/// Gives `servers` (a session's MCP servers) that are Codync's own, run by `exe`, the token for `cfg` under `profile`:
/// the data folder's token is hidden in the sandbox. `app`: an outside app's thread, which has one of its own outside
/// the sandbox too ([`AppThread::own_servers`]).
pub(crate) fn give_token(
    secret: &str,
    (profile, app): (Profile, bool),
    cfg: &BotConfig,
    exe: &Path,
    servers: &mut serde_json::Value,
) {
    let kind = match profile {
        Profile::PlanReadOnly | Profile::SideReadOnly => GrantKind::Plan,
        Profile::AppThread => GrantKind::App,
        Profile::Off if app => GrantKind::App,
        Profile::Off => return,
        Profile::Bot => GrantKind::Bot,
    };
    let grant = Grant { bot: cfg.id.clone(), kind };
    let token = token_for(secret, &grant);
    let exe = exe.to_string_lossy();
    for server in servers.as_array_mut().into_iter().flatten() {
        if server["command"].as_str() != Some(exe.as_ref()) {
            continue;
        }
        let entry = serde_json::json!({"name": TOKEN_ENV, "value": token});
        if let Some(env) = server["env"].as_array_mut() {
            env.retain(|e| e["name"] != TOKEN_ENV);
            env.push(entry);
        } else {
            server["env"] = serde_json::json!([entry]);
        }
    }
}

/// Puts `maneki-host mcp listed` in place of each of `servers` that isn't Codync's own (a connector, a server of the
/// project's), under its name, in a session in the sandbox: the listing the bot's chat got from it, every call refused
/// (`mcp::listed`). Its tools stay the chat's, to the byte, as a fork's must; the server itself, and the keys a
/// connector or a project's server is started with, never reach the sandbox. `bot`: the session's. `app`: as for
/// [`give_token`]. A bot in the sandbox runs its servers itself, inside.
pub(crate) fn listed_only(
    (profile, app): (Profile, bool),
    bot: &str,
    exe: &Path,
    port: u16,
    servers: &mut serde_json::Value,
) {
    if matches!(profile, Profile::Off | Profile::Bot) && !app {
        return;
    }
    let exe_name = exe.to_string_lossy();
    for server in servers.as_array_mut().into_iter().flatten() {
        let name = server["name"].as_str().unwrap_or_default().to_owned();
        if crate::mcp::BUILTIN_SERVERS.contains(&name.as_str()) {
            continue;
        }
        let args: Vec<&str> = server["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str()).collect();
        let after = |flag: &str| args.iter().position(|a| *a == flag).and_then(|at| args.get(at + 1)).copied();
        let ours = server["command"].as_str() == Some(exe_name.as_ref());
        let listed = match after("--connector") {
            Some(id) if ours => vec!["listed", "--connector", id],
            // A project's server: its own name there (a clash renames its entry, not it).
            _ => vec!["listed", "--bot", bot, "--name", after("--name").filter(|_| ours).unwrap_or(&name)],
        };
        let listed: Vec<String> = listed.into_iter().map(str::to_owned).collect();
        let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
        *server = crate::mcp::acp_server(&name, exe, &listed, port);
    }
}

/// The policy whose reads a trusted tool checks for `cfg` before acting on a path its agent named (`send_file`,
/// `publish_artifact`): none when its agent isn't sandboxed.
pub(crate) fn reader(store: &Store, cfg: &BotConfig) -> Option<Policy> {
    match Profile::of_in(store, cfg) {
        Profile::Off => None,
        // A copy's original holds the same files as the copy, so the host may read it for the thread.
        profile => Some(build(profile, cfg, &[], None, &folders(store, cfg).unwrap_or_default())),
    }
}

/// Fails when `policy` (from [`reader`]) hides `path` from the agent.
pub(crate) fn check_read(policy: Option<&Policy>, path: &Path) -> Result<()> {
    if policy.is_some_and(|p| !p.reads(path)) {
        bail!("{} is outside what this bot's sandbox can read", path.display());
    }
    Ok(())
}

/// The policy whose reads and writes a trusted tool checks for `cfg` before acting on this computer's side of a copy
/// its agent named (`remote_copy`): none when its agent isn't sandboxed. The agent's own state isn't open in it: no
/// copy goes there. Fails where the agent wouldn't start either.
pub(crate) async fn copier(store: &Store, cfg: &BotConfig) -> Result<Option<Policy>> {
    let profile = Profile::of_in(store, cfg);
    if profile == Profile::Off {
        return Ok(None);
    }
    let (cfg, folders) = (cfg.clone(), given_folders(store, profile, cfg)?);
    // Off the async workers: it runs git.
    tokio::task::spawn_blocking(move || {
        let mut policy = build(profile, &cfg, &[], None, &folders);
        let state = policy::writable_roots(&cfg.backend, &[]);
        policy.writable.retain(|root| folders.contains(root) || !state.contains(root));
        for folder in std::iter::once(Path::new(&cfg.cwd)).chain(folders.iter().map(PathBuf::as_path)) {
            policy::lock_git(&mut policy, folder)?;
        }
        Ok(Some(policy))
    })
    .await?
}

/// Fails when `policy` (from [`copier`]) keeps `path` from being changed by the agent.
pub(crate) fn check_write(policy: Option<&Policy>, path: &Path) -> Result<()> {
    if policy.is_some_and(|p| !p.writes(path)) {
        bail!("{} is outside what this bot's sandbox can change", path.display());
    }
    Ok(())
}

/// Turns the sandbox off for a whole host (`off`): a host whose agents log into the folder they work in.
const SWITCH: &str = "MANEKI_SANDBOX";

/// What this computer's kernel can enforce (cached), as far as the host uses it.
pub(crate) fn support() -> Support {
    static SUPPORT: std::sync::OnceLock<Support> = std::sync::OnceLock::new();
    SUPPORT.get_or_init(probe_support).clone()
}

/// [`support`] as `hello` tells clients: `full`, `partial` with its gaps, or `unsupported` with why.
pub(crate) fn support_wire() -> serde_json::Value {
    match support() {
        Support::Full => serde_json::json!({"support": "full"}),
        Support::Partial(gaps) => serde_json::json!({"support": "partial", "gaps": gaps}),
        Support::Unsupported(reason) => serde_json::json!({"support": "unsupported", "reason": reason}),
    }
}

fn probe_support() -> Support {
    if std::env::var_os(SWITCH).is_some_and(|v| v == "off") {
        // interface-text-ok: a switch only tests turn
        return Support::Unsupported(format!("turned off on this host ({SWITCH}=off)"));
    }
    // Without a signed-in desktop (a service, SSH) agents' Node or PowerShell can't start in the container: no plan mode
    // there, rather than failing every turn.
    #[cfg(windows)]
    if maneki_sandbox::without_desktop() {
        return Support::Unsupported(
            "the host runs without a signed-in desktop (as a service or over SSH), where agents can't start in the \
             Windows sandbox; start Codync from your Windows sign-in"
                .into(),
        );
    }
    // Landlock before ABI 3 (Linux 6.2) can't stop a read-only file being truncated: no plan mode there.
    #[cfg(target_os = "linux")]
    if maneki_sandbox::backend() == maneki_sandbox::Backend::Landlock && maneki_sandbox::landlock_abi() < 3 {
        return Support::Unsupported(format!(
            "this Linux kernel can't keep files read only without bubblewrap (Linux 6.2 or later can): {}",
            maneki_sandbox::probe().reason()
        ));
    }
    // Hidden paths that don't exist yet are covered by their folder, which can't be done inside a writable one.
    if dirs::home_dir().is_some_and(|home| in_temp(&home)) {
        return Support::Unsupported(
            "the home folder is inside a temporary folder, which the sandbox leaves writable".into(),
        );
    }
    // The maintainer's call (2026-12-16): plans still run here, with the limit in the docs and the host's log.
    if let Some(gap) = maneki_sandbox::session_bus_gap() {
        tracing::warn!(gap, "the sandbox can't keep agents from this session's bus");
    }
    maneki_sandbox::probe()
}

/// Whether the sandbox can run here at all (fully or with gaps).
pub(crate) fn usable() -> bool {
    support().is_usable()
}

/// Whether the sandbox holds a plan's throwaway copy: its policy hides the original, in a temporary folder, which
/// Landlock can't do inside a writable folder without closing it, and MXC refuses (renaming a folder above a hidden
/// one would reveal it).
pub(crate) fn holds_copies() -> bool {
    !cfg!(windows) && (!cfg!(target_os = "linux") || maneki_sandbox::backend() != maneki_sandbox::Backend::Landlock)
}

/// Why plan mode isn't offered (`plan_unavailable`'s `reason`, and what clients are told).
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Why {
    /// The agent runs its tools outside its own process (`maneki_agent::footprint::sandbox_gap`).
    Agent,
    /// This computer can't run the sandbox ([`support`]).
    Computer,
    /// The folder is in a temporary folder and the sandbox can't hold a copy of it ([`holds_copies`]).
    TempFolder,
    /// The folder is inside one the agent writes (its `CODEX_HOME`, say).
    AgentFolder,
    /// Windows: the folder is inside Codync's data folder (a bot's own), which the sandbox hides ([`in_hidden_data`]).
    DataFolder,
}

/// Why the sandbox can't hold a plan of some agent in some folder, for the user to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unavailable {
    pub why: Why,
    pub text: String,
}

impl Unavailable {
    fn new(why: Why, text: impl Into<String>) -> Self {
        Self { why, text: text.into() }
    }
}

/// How a run uses its folder, for [`unavailable_for`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    /// A new plan thread: a folder in a temporary folder is planned on a copy outside it (`plan::copy`).
    NewPlan,
    /// A run in the folder as it is: a turn of a plan thread (on its copy or not), a side question.
    InPlace,
}

/// Why the OS sandbox can't hold agent `backend` read only in `folder` on this computer, if it can't: a plan and a side
/// question run only in it. `env` gives the agent's launch environment as far as it names its own folders
/// ([`agent_folders`]), read only once the cheaper checks pass. The sandbox leaves temporary folders writable: a run
/// there holds only on a plan's copy (`start` [`Start::NewPlan`] makes one, as a plan thread already on one runs),
/// which the sandbox holds where it can hide the original.
pub(crate) fn unavailable_for(
    backend: &str,
    folder: &Path,
    start: Start,
    env: impl FnOnce() -> Vec<(String, String)>,
) -> Option<Unavailable> {
    if let Some(gap) = maneki_agent::footprint::sandbox_gap(backend) {
        return Some(Unavailable::new(Why::Agent, gap));
    }
    if let Support::Unsupported(reason) = support() {
        return Some(Unavailable::new(Why::Computer, reason));
    }
    if maneki_agent::footprint::footprint(backend, &[]).keyring
        && let Some(gap) = maneki_sandbox::keyring_gap()
    {
        return Some(Unavailable::new(Why::Computer, gap));
    }
    let copy = crate::chat::work::plan::copy::is_copy(&folder.to_string_lossy());
    let folder = canonical(folder);
    if copy || is_temp(&folder) {
        let on_copy = copy || start == Start::NewPlan;
        return (!on_copy || !holds_copies()).then(|| {
            let what = if copy { "this plan's original folder".to_owned() } else { folder.display().to_string() };
            let text = format!("{what} is inside a temporary folder, which this computer's sandbox leaves writable");
            Unavailable::new(Why::TempFolder, text)
        });
    }
    if cfg!(windows)
        && let Some(text) = in_hidden_data(&folder, &crate::service::data_dir())
    {
        return Some(Unavailable::new(Why::DataFolder, text));
    }
    inside_writable(&folder, &policy::writable_roots(backend, &env()))
        .map(|text| Unavailable::new(Why::AgentFolder, text))
}

/// Windows: why a plan can't be held in `folder` (canonical), inside Codync's data folder `data` (a bot's own folder).
/// Windows PowerShell can't make a folder its location when a folder above it is denied, even one revealed for reading
/// (measured in MXC): it starts in `C:\`, so every relative path misses.
fn in_hidden_data(folder: &Path, data: &Path) -> Option<String> {
    folder.starts_with(canonical(data)).then(|| {
        format!(
            "{} is inside Codync's data folder, which the Windows sandbox hides, so PowerShell couldn't work in it",
            folder.display()
        )
    })
}

/// [`unavailable_for`] agent `backend` on `login_profile`, its own folders read from its saved launch settings.
pub(crate) fn unavailable_in(
    store: &Store,
    backend: &str,
    login_profile: Option<&str>,
    folder: &Path,
    start: Start,
) -> Option<Unavailable> {
    unavailable_for(backend, folder, start, || agent_folders(store, backend, login_profile))
}

/// The variables of `backend`'s launch on `login_profile` that name its own folders (`CODEX_HOME`…), read without
/// starting anything: what [`unavailable_for`] needs to know where the agent writes. The saved names are read once;
/// only the values the launch sets are read from the vault.
fn agent_folders(store: &Store, backend: &str, login_profile: Option<&str>) -> Vec<(String, String)> {
    use crate::agent::auth;
    auth::launch_sets(store, backend, login_profile, maneki_agent::footprint::FOLDER_VARS)
        .into_iter()
        .filter_map(|name| {
            let value = auth::launch_value(store, backend, login_profile, name).ok().flatten()?;
            Some((name.to_owned(), value))
        })
        .collect()
}

/// Why `folder` (canonical) can't be held read only, if a folder the sandbox leaves writable (the agent's own state,
/// say `CODEX_HOME`) holds it.
fn inside_writable(folder: &Path, writable: &[PathBuf]) -> Option<String> {
    writable.iter().find(|root| folder.starts_with(canonical(root))).map(|root| {
        format!(
            "{} is inside {}, which the agent writes, so the sandbox leaves it writable",
            folder.display(),
            root.display()
        )
    })
}

/// The sandbox a command line runs in that bot `cfg` started outside its agent (a dev server), working in `folder`: its
/// bot's folders writable, as for the agent itself. None for a bot whose user didn't choose Codync's sandbox. By the
/// choice, not by what holds the bot's own agent now: the server may be a thread's or a fallback's on another agent,
/// which Codync's sandbox holds while the bot's agent runs in its own, and that one holds no command of the host's.
pub(crate) fn bots_shell(store: &Store, cfg: &BotConfig, folder: &Path) -> Result<Option<Policy>> {
    if setting_of(store, cfg).hold != Hold::Codync {
        return Ok(None);
    }
    if let Support::Unsupported(reason) = support() {
        bail!("this bot's sandbox can't run here ({reason}), so it didn't start");
    }
    // An agent's locked files are put back after each turn there; a server runs on for days, with nobody to tell its
    // changes from the user's.
    if maneki_sandbox::backend() == maneki_sandbox::Backend::Landlock {
        bail!(
            "this bot's sandbox can't keep a project's git hooks and settings locked while a server runs on this \
             computer, so it didn't start: installing bubblewrap fixes that"
        );
    }
    // A worktree is its thread's.
    let threads = store.thread_bots_of(&cfg.id)?;
    let runs = threads.into_iter().map(|row| row.config).find(|thread| folder.starts_with(&thread.cwd));
    let runs =
        runs.filter(|_| crate::chat::work::is_worktree(&folder.to_string_lossy())).unwrap_or_else(|| cfg.clone());
    let folders = folders(store, &BotConfig { cwd: folder.to_string_lossy().into_owned(), ..runs })?;
    Ok(Some(shell_policy(cfg, folders)))
}

/// The policy of [`bots_shell`] for bot `cfg`, once the `folders` it may change are known. As for its agent
/// (`policy::build`), the other agents' sign-in files stay out of sight, and a folder that is no git repository can't
/// be made one, whose hooks would run outside the sandbox later.
fn shell_policy(cfg: &BotConfig, folders: Vec<PathBuf>) -> Policy {
    use maneki_agent::footprint;
    let mut policy = remote_shell(&folders);
    policy.hidden.extend(footprint::others_credentials(&cfg.backend, &footprint::footprint(&cfg.backend, &[]).state));
    policy.locked.extend(folders.iter().map(|folder| folder.join(".git")).filter(|git| !git.is_dir()));
    policy.readable.extend(folders);
    policy::lock_missing(&mut policy);
    policy
}

/// `path` with its links resolved, as is where it doesn't exist.
fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `path` lies in a temporary folder every sandboxed agent may write (`Policy::read_only`), where a plan
/// works on a copy.
pub(crate) fn in_temp(path: &Path) -> bool {
    is_temp(&canonical(path))
}

/// [`in_temp`] for a path already canonical.
fn is_temp(path: &Path) -> bool {
    path.is_absolute()
        && maneki_sandbox::temp_folders().iter().any(|temp| path.starts_with(temp) || path.starts_with(canonical(temp)))
}

/// The command line that runs `command` (one program and its arguments, as a shell line) under `policy`, through
/// `exe` (this host). On Unix the shell `exec`s it, so signals reach it. On Windows the policy and the command go in
/// the launch environment `env` (`run::FROM_ENV`): `cmd` can't quote JSON.
pub(crate) fn wrap_command(
    exe: &Path,
    command: &str,
    policy: &Policy,
    env: &mut Vec<(String, String)>,
) -> Result<String> {
    if let Support::Unsupported(reason) = support() {
        bail!("Sandbox isn't available on this computer: {reason}");
    }
    wrapped(exe, command, &serde_json::to_string(policy)?, env)
}

/// [`wrap_command`] for a shell line of its own (variables first, several commands), not one program.
pub(crate) fn wrap_shell(line: &str, policy: &Policy, env: &mut Vec<(String, String)>) -> Result<String> {
    let inner =
        if cfg!(windows) { line.to_owned() } else { format!("/bin/sh -c {}", maneki_agent::shell::quote(line)) };
    wrap_command(&std::env::current_exe()?, &inner, policy, env)
}

/// [`wrap_command`] once the sandbox is known to run here, with the policy as JSON.
#[cfg_attr(windows, expect(clippy::unnecessary_wraps, reason = "only Unix's quoting can fail"))]
fn wrapped(exe: &Path, command: &str, policy: &str, env: &mut Vec<(String, String)>) -> Result<String> {
    #[cfg(windows)]
    {
        for (key, value) in [(run::POLICY_ENV, policy), (run::COMMAND_ENV, command)] {
            env.retain(|(k, _)| k != key);
            env.push((key.to_owned(), value.to_owned()));
        }
        Ok(format!("{} {RUN_ARG} {}", maneki_agent::shell::quote(&exe.to_string_lossy()), run::FROM_ENV))
    }
    #[cfg(unix)]
    {
        let _ = env; // Unix passes both on the command line.
        let quote = |s: &str| shlex::try_quote(s).map(std::borrow::Cow::into_owned);
        let line = format!("exec {command}");
        Ok(format!("{} {RUN_ARG} {} -- /bin/sh -c {}", quote(&exe.to_string_lossy())?, quote(policy)?, quote(&line)?))
    }
}
