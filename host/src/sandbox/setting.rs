//! A bot's Sandbox setting (`BotConfig::sandbox`): what the user chose for the bot's own work, the folders it may
//! change besides its own, and whether outside apps' threads on it stay isolated. Only the user's clients change it.

use super::{Start, Unavailable, policy, real};
use crate::LockExt;
use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use anyhow::{Context as _, Result, bail};
use maneki_agent::footprint;
use maneki_agent::own_sandbox::{By, OwnSandbox, has_own_sandbox, own_sandbox};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::LazyCell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Folders the user may add at most.
pub(crate) const MAX_FOLDERS: usize = 32;

/// What holds the bot's own agent.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Hold {
    /// Nothing of Codync's: the agent runs as its own settings say.
    #[default]
    Off,
    /// Codync's OS sandbox, around the agent's whole process tree.
    Codync,
}

/// Local ports the user may list at most.
pub(crate) const MAX_PORTS: usize = 32;
/// Domains the user may list at most.
pub(crate) const MAX_DOMAINS: usize = 200;

/// Where a bot in Codync's sandbox may connect to.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Network {
    /// Anywhere.
    #[default]
    Open,
    /// Its model, the listed domains and local ports; a card asks about any other domain.
    Allowlist,
    /// Its model and the listed local ports; anything else is refused without asking.
    ModelOnly,
}

/// `BotConfig::sandbox`. The default is how every bot ran before the setting.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Sandbox {
    pub hold: Hold,
    /// Folders the bot may change besides its own and its projects: canonical paths ([`checked`]).
    pub writable: Vec<String>,
    pub network: Network,
    /// Domains the bot may reach on [`Network::Allowlist`], as `proxy::checked` writes them.
    pub domains: Vec<String>,
    /// Ports of this computer it may connect to where the network isn't open (a local model's, a dev server's).
    pub local_ports: Vec<u16>,
    /// An outside app's thread below Allow runs isolated (`Profile::AppThread`). Off is the user's choice, made after
    /// the risk is named.
    pub isolate_apps: bool,
}

impl Default for Sandbox {
    fn default() -> Self {
        Self {
            hold: Hold::Off,
            writable: Vec::new(),
            network: Network::Open,
            domains: Vec::new(),
            local_ports: Vec::new(),
            isolate_apps: true,
        }
    }
}

impl Sandbox {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The setting as it is saved: every folder checked and canonical, each once. One of `kept` (the folders saved
    /// before) stays as it is: each is checked again whenever it is used ([`listed`]), and one that is gone since must
    /// not keep the user from taking out another.
    pub(crate) fn checked(mut self, kept: &[String]) -> Result<Self> {
        if self.writable.len() > MAX_FOLDERS {
            bail!("A bot's sandbox takes {MAX_FOLDERS} folders at most.");
        }
        let guarded = LazyCell::new(Guarded::here);
        let mut folders = Vec::with_capacity(self.writable.len());
        for folder in &self.writable {
            let folder = if kept.contains(folder) {
                folder.clone()
            } else {
                guarded.check(Path::new(folder))?.to_string_lossy().into_owned()
            };
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        self.writable = folders;
        self.network_checked()
    }

    /// Whether a program started under `next` is held to something else than one started under this. A domain counts at
    /// once: the proxy reads the list for each connection.
    fn holds_otherwise(&self, next: &Self) -> bool {
        let kept = |s: &Self| (s.hold == Hold::Codync).then(|| (s.writable.clone(), s.network, s.local_ports.clone()));
        kept(self) != kept(next)
    }

    /// Its domains and local ports as they are saved, its folders left as they are: a folder that is gone since it was
    /// added doesn't keep a domain from being taken off.
    fn network_checked(mut self) -> Result<Self> {
        if self.domains.len() > MAX_DOMAINS {
            bail!("A bot's sandbox takes {MAX_DOMAINS} domains at most.");
        }
        let mut domains = Vec::with_capacity(self.domains.len());
        for domain in &self.domains {
            let domain = super::proxy::checked(domain)?;
            if !domains.contains(&domain) {
                domains.push(domain);
            }
        }
        self.domains = domains;
        self.local_ports.sort_unstable();
        self.local_ports.dedup();
        if self.local_ports.len() > MAX_PORTS {
            bail!("A bot's sandbox takes {MAX_PORTS} local ports at most.");
        }
        // Linux's sandbox can't listen on a lower one in the agent's place.
        if let Some(port) = self.local_ports.iter().find(|port| **port < 1024) {
            bail!("Local ports start at 1024, so {port} can't be added.");
        }
        Ok(self)
    }
}

/// A saved setting: one this host can't read (a later version's) holds the bot, never lets it run free.
pub(crate) fn saved<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Sandbox, D::Error> {
    let value = Value::deserialize(value)?;
    Ok(if value.is_null() { Sandbox::default() } else { serde_json::from_value(value).unwrap_or_else(|_| held_shut()) })
}

/// What stands in for a setting that can't be read.
fn held_shut() -> Sandbox {
    Sandbox { hold: Hold::Codync, network: Network::ModelOnly, ..Sandbox::default() }
}

/// The setting thread or bot `cfg` runs under: its bot's, as saved now (an actor may hold an older copy).
pub(crate) fn of(store: &Store, cfg: &BotConfig) -> Sandbox {
    match store.bot(cfg.owner()) {
        Ok(Some(row)) => row.config.sandbox,
        Ok(None) => cfg.sandbox.clone(),
        Err(error) => {
            tracing::warn!(bot = %cfg.owner(), error = format!("{error:#}"), "couldn't read a bot's sandbox setting");
            held_shut()
        }
    }
}

/// Where `cfg`'s agent, started under `profile`, may connect to, and the local ports listed for it; none where nothing
/// limits it. It limits everything that runs for a bot in Codync's sandbox, a plan thread, a side question and an
/// app's thread too, on whatever agent they run: any of them would be a way out for the rest.
pub(crate) fn limited(store: &Store, cfg: &BotConfig, profile: super::Profile) -> Option<(Network, Vec<u16>)> {
    let setting = of(store, cfg);
    if profile == super::Profile::Off || setting.hold != Hold::Codync || setting.network == Network::Open {
        return None;
    }
    // While the agent's own has taken the place of Codync's in the bot's chat, nothing there limits the bot either.
    let codyncs = |cfg: &BotConfig| held(store, cfg) == Held::Codync;
    let holds = codyncs(cfg) || store.bot(cfg.owner()).ok().flatten().is_some_and(|row| codyncs(&row.config));
    holds.then_some((setting.network, setting.local_ports))
}

/// Where a dev server of bot `cfg` may connect to, as [`limited`]: by the user's choice alone, as its folders are
/// (`super::bots_shell`). The agent's own sandbox holds none, and a bot that goes back to Codync's finds its servers
/// limited already.
pub(crate) fn limited_servers(store: &Store, cfg: &BotConfig) -> Option<(Network, Vec<u16>)> {
    let setting = of(store, cfg);
    let limits = setting.hold == Hold::Codync && setting.network != Network::Open;
    limits.then_some((setting.network, setting.local_ports))
}

/// Why this computer can't limit the network, as clients show it.
pub(crate) fn network_gap() -> Option<String> {
    maneki_sandbox::ports_gap()
}

/// What holds a bot's agent, once the agent's own sandbox is read.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Held {
    Off,
    Codync,
    /// The user chose Codync's, then turned the agent's own on, which takes its place until it is off again.
    Agent,
}

/// What holds `cfg`'s agent now. Codync's stays wherever the agent's own isn't known to hold it.
pub(crate) fn held(store: &Store, cfg: &BotConfig) -> Held {
    match of(store, cfg).hold {
        Hold::Off => Held::Off,
        Hold::Codync if matches!(own(store, cfg), Some(OwnSandbox::On(_))) => Held::Agent,
        Hold::Codync => Held::Codync,
    }
}

/// Whether the own sandbox of `cfg`'s agent is on, in the mode `cfg` is set to; none for an agent without one.
pub(crate) fn own(store: &Store, cfg: &BotConfig) -> Option<OwnSandbox> {
    has_own_sandbox(&cfg.backend).then(|| {
        let mut env = super::agent_folders(store, &cfg.backend, cfg.login_profile.as_deref());
        let switch = "GEMINI_SANDBOX";
        let set = crate::agent::auth::launch_value(store, &cfg.backend, cfg.login_profile.as_deref(), switch);
        env.extend(set.ok().flatten().map(|value| (switch.to_owned(), value)));
        own_sandbox(&cfg.backend, cfg.mode.as_deref(), &env, Path::new(&cfg.cwd))
    })
}

/// Why a bot's folder is in its list.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kind {
    /// The bot's own folder.
    Own,
    /// One of its projects.
    Project,
    /// One the user added in its Sandbox settings.
    Added,
}

/// A folder of a bot's list.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Folder {
    /// As the user named it.
    pub(crate) path: String,
    pub(crate) kind: Kind,
    /// Why the sandbox keeps it read only all the same (a project that is the home folder, one that is gone).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) refused: Option<String>,
}

/// The folders bot `owner` (never a thread) may change in Codync's sandbox, each checked again as it is now.
/// `guarded` is read only for a bot with folders besides its own.
fn listed(owner: &BotConfig, guarded: impl FnOnce() -> Arc<Guarded>) -> Vec<(Folder, Option<PathBuf>)> {
    let guarded = LazyCell::new(guarded);
    let own = Folder { path: owner.cwd.clone(), kind: Kind::Own, refused: None };
    let mut out = vec![(own, Some(real(Path::new(&owner.cwd))))];
    let given = owner.projects.iter().map(|p| (p, Kind::Project));
    for (path, kind) in given.chain(owner.sandbox.writable.iter().map(|p| (p, Kind::Added))) {
        let (folder, refused) = match guarded.check(Path::new(path)) {
            Ok(folder) => (Some(folder), None),
            Err(why) => (None, Some(format!("{why:#}"))),
        };
        out.push((Folder { path: path.clone(), kind, refused }, folder));
    }
    out
}

/// The folders `cfg`'s agent may change in Codync's sandbox: its bot's list, the bot's memory, and for a thread the
/// worktree Codync made of one of them. Fails where `cfg` works in a folder outside them.
pub(crate) fn folders(store: &Store, cfg: &BotConfig) -> Result<Vec<PathBuf>> {
    let owner = store.bot(cfg.owner())?.map_or_else(|| cfg.clone(), |row| row.config);
    let mut folders: Vec<PathBuf> =
        listed(&owner, || Arc::new(Guarded::here())).into_iter().filter_map(|(_, real)| real).collect();
    let within = |folder: &Path, roots: &[PathBuf]| roots.iter().any(|root| folder.starts_with(root));
    let cwd = real(Path::new(&cfg.cwd));
    if !within(&cwd, &folders) {
        let made_of = crate::chat::work::worktree_project(store, cfg);
        if !made_of.is_some_and(|project| within(&real(Path::new(&project)), &folders)) {
            bail!(OutsideFolders(cfg.cwd.clone()));
        }
        folders.push(cwd);
    }
    let memory = crate::chat::memory::files::folder(Some(owner.id.as_str()));
    folders.extend(memory.is_dir().then_some(memory));
    folders.sort();
    folders.dedup();
    Ok(folders)
}

/// Whether the bot's Sandbox settings are where the user fixes `error`, a turn that didn't start.
pub(crate) fn fixed_in_settings(error: &anyhow::Error) -> bool {
    error.downcast_ref::<OutsideFolders>().is_some() || error.downcast_ref::<CantHold>().is_some()
}

/// Codync's sandbox, which the user chose for a bot, can't hold the agent the turn was for.
#[derive(Debug)]
pub(crate) struct CantHold {
    pub(super) agent: String,
    pub(super) why: String,
}

impl std::fmt::Display for CantHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "This bot's sandbox can't hold {} here ({}), so the turn didn't run. Change the agent, or the bot's Sandbox \
             setting",
            self.agent, self.why
        )
    }
}

impl std::error::Error for CantHold {}

/// A bot held by Codync's sandbox was to work in a folder it may not change.
#[derive(Debug)]
pub(crate) struct OutsideFolders(String);

impl std::fmt::Display for OutsideFolders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} isn't one of the folders this bot's sandbox lets it change, so it didn't start. Add the folder in the \
             bot's Sandbox settings",
            self.0
        )
    }
}

impl std::error::Error for OutsideFolders {}

/// Why Codync's sandbox can't hold `cfg`'s agent in its folder here, if it can't.
pub(crate) fn unavailable(store: &Store, cfg: &BotConfig) -> Option<Unavailable> {
    super::unavailable_in(store, &cfg.backend, cfg.login_profile.as_deref(), Path::new(&cfg.cwd), Start::InPlace)
}

/// The setting as clients show it (`sandbox` of a bot): what the user chose, what is in effect, the agent's own
/// sandbox, why Codync's can't be chosen, and the folders it leaves writable. Null for a group and for the box of
/// threads without a bot, which have none.
pub(crate) fn wire(store: &Store, cfg: &BotConfig) -> Value {
    if cfg.is_group() || cfg.plain {
        return Value::Null;
    }
    let setting = &cfg.sandbox;
    let Shown { own, unavailable, folders } = recent(store, cfg);
    let in_effect = match (own, setting.hold) {
        (Some(OwnSandbox::On(_)), _) => Held::Agent,
        (_, Hold::Codync) => Held::Codync,
        (_, Hold::Off) => Held::Off,
    };
    // A folder the sandbox can't hold is the chat's: an app's thread works in one of its own.
    let apps = unavailable.as_ref().filter(|u| matches!(u.why, super::Why::Agent | super::Why::Computer));
    json!({
        "hold": setting.hold,
        "isolateApps": setting.isolate_apps,
        "inEffect": in_effect,
        "network": setting.network,
        "domains": setting.domains,
        "localPorts": setting.local_ports,
        "networkUnavailable": network_gap(),
        "own": own.map(|own| match own {
            OwnSandbox::On(by) => json!({"state": "on", "by": if by == By::Mode { "mode" } else { "settings" }}),
            OwnSandbox::Off => json!({"state": "off"}),
            OwnSandbox::Unknown => json!({"state": "unknown"}),
        }),
        "unavailable": unavailable.as_ref().map(|u| json!({"reason": u.why, "text": u.text})),
        "appsUnavailable": apps.map(|u| &u.text),
        "folders": folders,
    })
}

/// What [`wire`] shows that takes looking at the disk.
#[derive(Clone)]
struct Shown {
    own: Option<OwnSandbox>,
    unavailable: Option<Unavailable>,
    folders: Vec<Folder>,
}

/// [`Shown`] of `cfg`, as it was within the last two seconds: a bot goes out on each of its changes, several for every
/// tool call, which mustn't look at the agents' settings and every guarded folder each time.
fn recent(store: &Store, cfg: &BotConfig) -> Shown {
    type Key = (String, Option<String>, Option<String>, String, Vec<String>, Vec<String>);
    static READ: LazyLock<Mutex<HashMap<Key, (Instant, Shown)>>> = LazyLock::new(Mutex::default);
    /// The same for every bot, so listing them all reads them once.
    static GUARDED: Mutex<Option<(Instant, Arc<Guarded>)>> = Mutex::new(None);
    const FRESH: Duration = Duration::from_secs(2);
    let key = (
        cfg.backend.clone(),
        cfg.mode.clone(),
        cfg.login_profile.clone(),
        cfg.cwd.clone(),
        cfg.projects.clone(),
        cfg.sandbox.writable.clone(),
    );
    if let Some((_, shown)) = READ.locked().get(&key).filter(|(at, _)| at.elapsed() < FRESH) {
        return shown.clone();
    }
    let guarded = || {
        let mut guarded = GUARDED.locked();
        if guarded.as_ref().is_none_or(|(at, _)| at.elapsed() >= FRESH) {
            *guarded = Some((Instant::now(), Arc::new(Guarded::here())));
        }
        guarded.as_ref().expect("just read").1.clone()
    };
    let folders = listed(cfg, guarded).into_iter().map(|(folder, _)| folder).collect();
    let shown = Shown { own: own(store, cfg), unavailable: unavailable(store, cfg), folders };
    let mut read = READ.locked();
    read.retain(|_, (at, _)| at.elapsed() < FRESH);
    read.insert(key, (Instant::now(), shown.clone()));
    shown
}

/// What a client changes of a bot's setting (`setBotSandbox`); a field left out stays.
#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Change {
    hold: Option<Hold>,
    writable: Option<Vec<String>>,
    network: Option<Network>,
    domains: Option<Vec<String>>,
    local_ports: Option<Vec<u16>>,
    isolate_apps: Option<bool>,
    /// One domain more, whatever the list is by then: no client sends it ([`add_domain`]).
    #[serde(skip)]
    add_domain: Option<String>,
}

/// Saves `change` to bot `id`'s setting, for the user's own clients only. Blocking. Each running agent of the bot's
/// starts again under it before its next turn (`Actor::ensure_session` compares what it started under), and its dev
/// servers at once.
pub(crate) fn set(hub: &Arc<Hub>, id: &str, change: Change) -> Result<Value> {
    let saved = {
        let _saving = hub.emit_lock.locked();
        let row = hub.store.bot(id)?.filter(|row| !row.deleted).context("unknown bot")?;
        let mut cfg = row.config;
        if cfg.is_group() || cfg.plain || cfg.is_thread() {
            bail!("only a bot has a Sandbox setting");
        }
        let before = cfg.sandbox.clone();
        let domains = change.domains.is_some() || change.add_domain.is_some();
        if change.writable.is_some() || domains || change.local_ports.is_some() {
            let (now, folders) = (cfg.sandbox, change.writable.is_some());
            let next = Sandbox {
                writable: change.writable.unwrap_or(now.writable),
                domains: change.domains.unwrap_or(now.domains).into_iter().chain(change.add_domain).collect(),
                local_ports: change.local_ports.unwrap_or(now.local_ports),
                ..now
            };
            cfg.sandbox = if folders { next.checked(&before.writable)? } else { next.network_checked()? };
        }
        if let Some(network) = change.network {
            if network != Network::Open
                && network != before.network
                && let Some(gap) = network_gap()
            {
                bail!("This computer can't limit a bot's network: {gap}.");
            }
            cfg.sandbox.network = network;
        }
        cfg.sandbox.isolate_apps = change.isolate_apps.unwrap_or(before.isolate_apps);
        if let Some(hold) = change.hold {
            if hold == Hold::Codync && before.hold != Hold::Codync {
                can_hold(&hub.store, &cfg)?;
            }
            cfg.sandbox.hold = hold;
        }
        if cfg.sandbox == before {
            None
        } else {
            hub.store.save_bot(&cfg)?;
            Some((before, cfg))
        }
    };
    let Some((before, cfg)) = saved else { return Ok(hub.bot_value(id).unwrap_or(Value::Null)) };
    crate::analytics::sandbox_setting_changed(hub, &cfg.backend, &before, &cfg.sandbox);
    if before.holds_otherwise(&cfg.sandbox) {
        restart_servers(hub, id);
    }
    // Its actor keeps its own copy of the bot.
    let _ = hub.offer_cmd(id, crate::agent::bot::Cmd::Reconfigure(Box::new(cfg)));
    hub.emit_bot(id);
    Ok(hub.bot_value(id).unwrap_or(Value::Null))
}

/// The projects of bot `cfg` changed: in Codync's sandbox its dev servers may change only the ones it has now.
pub(crate) fn servers_changed(hub: &Arc<Hub>, cfg: &BotConfig) {
    if cfg.sandbox.hold == Hold::Codync {
        restart_servers(hub, &cfg.id);
    }
}

fn restart_servers(hub: &Arc<Hub>, bot: &str) {
    if hub.dev_servers.active(bot).is_empty() {
        return;
    }
    let (hub, bot) = (hub.clone(), bot.to_owned());
    tokio::spawn(async move { crate::dev_servers::reenter_sandbox(&hub, &bot).await });
}

/// Adds `domain` to the list of `cfg`'s bot: the user's Always allow on its card. Blocking.
pub(crate) fn add_domain(hub: &Arc<Hub>, cfg: &BotConfig, domain: &str) -> Result<()> {
    set(hub, cfg.owner(), Change { add_domain: Some(domain.to_owned()), ..Change::default() }).map(drop)
}

/// Refuses fallbacks `steps` that bot `cfg`'s own tools would set where one would take it out of Codync's sandbox: only
/// the user gives a sandboxed bot an agent whose own sandbox takes its place.
pub(crate) fn keeps_fallbacks(store: &Store, cfg: &BotConfig, steps: &[crate::store::Fallback]) -> Result<()> {
    if of(store, cfg).hold != Hold::Codync {
        return Ok(());
    }
    for step in steps {
        if held(store, &crate::agent::fallback::on(cfg, step)) != Held::Codync {
            bail!(
                "you run in the Codync sandbox, and {} would run in its own instead: ask the user to add it in your \
                 settings",
                crate::agent::fallback::name(&step.backend)
            );
        }
    }
    Ok(())
}

/// Makes the bot `new` that bot `maker`'s `create_bot` adds as boxed in as its maker: in Codync's sandbox too, on no
/// folder its maker may not change. Nothing for a maker the sandbox doesn't hold. Blocking.
pub(crate) fn box_in(store: &Store, maker: &BotConfig, new: &mut BotConfig) -> Result<()> {
    let setting = of(store, maker);
    if setting.hold != Hold::Codync {
        return Ok(());
    }
    let within = folders(store, maker)?;
    for project in new.projects.iter().chain((!new.cwd.is_empty()).then_some(&new.cwd)) {
        if !within.iter().any(|folder| real(Path::new(project)).starts_with(folder)) {
            bail!("you run in the Codync sandbox, so a bot you create can only have a project you may change");
        }
    }
    new.sandbox = setting;
    let in_its_own = |cfg: &BotConfig| !matches!(own(store, cfg), None | Some(OwnSandbox::Off));
    if in_its_own(new) {
        bail!(
            "you run in the Codync sandbox, and {} would run in its own instead: create the bot on another agent, or ask \
             the user to",
            crate::agent::fallback::name(&new.backend)
        );
    }
    for step in &new.fallbacks {
        if in_its_own(&crate::agent::fallback::on(new, step)) {
            bail!(
                "you run in the Codync sandbox, and the fallback {} would run in its own instead: leave it out",
                crate::agent::fallback::name(&step.backend)
            );
        }
    }
    Ok(())
}

/// Fails, with what to do first, where Codync's sandbox can't be chosen for `cfg`.
fn can_hold(store: &Store, cfg: &BotConfig) -> Result<()> {
    let agent = crate::agent::fallback::name(&cfg.backend);
    match own(store, cfg) {
        Some(OwnSandbox::On(By::Mode)) => bail!(
            "{agent}'s own sandbox is on in the mode this bot works in, and the two can't run together. Pick a mode \
             that turns it off first."
        ),
        Some(OwnSandbox::On(By::Settings)) => {
            bail!(
                "{agent}'s own sandbox is on in its settings, and the two can't run together. Turn it off there first."
            )
        }
        _ => {}
    }
    match unavailable(store, cfg) {
        Some(u) => bail!("Codync's sandbox can't hold this bot here: {}.", u.text),
        None => Ok(()),
    }
}

/// System folders nothing of the user's work is in.
#[cfg(unix)]
const SYSTEM: &[&str] =
    &["/System", "/Library", "/usr", "/bin", "/sbin", "/etc", "/private/etc", "/boot", "/dev", "/proc", "/sys"];
#[cfg(windows)]
const SYSTEM: &[&str] = &[r"C:\Windows", r"C:\Program Files", r"C:\Program Files (x86)", r"C:\ProgramData"];

/// What a writable folder may neither be, hold nor lie in.
pub(crate) struct Guarded {
    home: PathBuf,
    /// Codync's data folder, credentials and agents' own folders.
    private: Vec<PathBuf>,
}

/// The data folders of every host under `home`, upstream Codync's (`.codync*`) too: a development one can run beside the
/// released one, and each holds its own host's token.
fn data_folders(home: &Path) -> Vec<PathBuf> {
    let folders = std::fs::read_dir(home).into_iter().flatten().flatten().map(|entry| entry.path());
    let codyncs = |path: &PathBuf| {
        path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with(".maneki") || name.starts_with(".codync")
        })
    };
    folders.filter(|path| codyncs(path) && path.join("token").is_file()).collect()
}

impl Guarded {
    /// This computer's.
    pub(crate) fn here() -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        let mut private = policy::private_paths(&home);
        private.push(crate::service::data_dir());
        private.extend(data_folders(&home));
        for agent in maneki_agent::backends::list() {
            private.extend(agent["id"].as_str().into_iter().flat_map(|id| footprint::footprint(id, &[]).state));
        }
        Self::new(&home, private)
    }

    fn new(home: &Path, private: Vec<PathBuf>) -> Self {
        // One that isn't there has nothing to guard yet; the policy keeps it from being made (`policy::build`).
        let private = private.into_iter().filter_map(|path| path.canonicalize().ok()).collect();
        Self { home: home.canonicalize().unwrap_or_else(|_| home.to_path_buf()), private }
    }

    /// `folder` with its links resolved, when a bot may be given it to change.
    pub(crate) fn check(&self, folder: &Path) -> Result<PathBuf> {
        let named = folder.display();
        if !folder.is_absolute() || folder.components().any(|part| part == Component::ParentDir) {
            bail!("{named} must be a full path without “..”.");
        }
        let Some(real) = folder.canonicalize().ok().filter(|real| real.is_dir()) else {
            bail!("{named} isn't a folder on this computer.");
        };
        if real.parent().is_none() {
            bail!("{named} is a whole disk: pick a folder in it.");
        }
        if self.home.starts_with(&real) {
            bail!("{named} holds your whole home folder: pick a folder in it.");
        }
        // Resolved too: a canonical Windows path starts with `\\?\`, which the plain one never matches.
        let system = |system: &&str| real.starts_with(system) || real.starts_with(super::canonical(Path::new(system)));
        if SYSTEM.iter().any(system) {
            bail!("{named} is a system folder.");
        }
        if self.private.iter().any(|private| real.starts_with(private) || private.starts_with(&real)) {
            bail!("{named} holds Codync's, an agent's or sign-in files, which the sandbox protects.");
        }
        Ok(real)
    }
}
