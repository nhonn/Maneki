//! Programs a thread left running in its worktree: a sandbox's host and app, a dev server or watch build started
//! through the agent's shell, which outlive the agent (a program that starts a session of its own leaves its tree).
//! They stop when the task is over and when the worktree goes, so nothing keeps running out of a folder no one uses.
//! An agent and what it runs itself (its MCP servers), a shell, the host and the devices every session shares (an
//! emulator, a VM, adb) are never touched. Unix only: on Windows a job ends with the agent that owns it.

#![cfg_attr(
    all(windows, not(test)),
    expect(dead_code, reason = "on Windows a job ends with the agent that owns it: nothing is looked for")
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use codync_agent::process::program_name as name;

/// When [`stop_in`] looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum When {
    /// The task is over and its worktree stays: only what its thread could have started stops (an agent above it, or
    /// it fell out of its tree there); the dev servers the host runs for the bot (`start_dev_server`) and what the user
    /// runs there stay.
    TaskEnd,
    /// The worktree goes, or went: everything that runs out of it stops.
    Removal,
}

impl When {
    fn label(self) -> &'static str {
        match self {
            Self::TaskEnd => "task_end",
            Self::Removal => "removal",
        }
    }
}

/// Programs that are an agent at work, or its ACP adapter (`claude-agent-acp`): matched on the name's first part.
const AGENTS: [&str; 11] =
    ["claude", "codex", "gemini", "cursor", "opencode", "goose", "amp", "qwen", "droid", "copilot", "kiro"];
const SHELLS: [&str; 5] = ["sh", "bash", "zsh", "fish", "dash"];
/// What every session on this computer shares, whoever started it: the Android emulator, the Lima VM, adb's server,
/// the compile cache.
const SHARED: [&str; 6] = ["emulator", "qemu-system", "adb", "limactl", "sccache", "ssh"];
/// Programs that run a script named next on their command line.
const INTERPRETERS: [&str; 5] = ["node", "python3", "python", "bun", "deno"];

/// One process: its parent, command line and working folder.
#[derive(Clone, Debug)]
pub(super) struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub command: String,
    pub cwd: Option<PathBuf>,
}

impl Proc {
    /// The program's path: the command line's first word, or the script an interpreter runs (its flags passed over),
    /// made absolute from its working folder.
    fn program(&self) -> PathBuf {
        let mut words = self.command.split(' ');
        let first = words.next().unwrap_or_default();
        let script =
            INTERPRETERS.contains(&name(first)).then(|| words.find(|w| !w.is_empty() && !w.starts_with('-'))).flatten();
        let path = Path::new(script.unwrap_or(first));
        match &self.cwd {
            Some(cwd) if path.is_relative() && path.components().count() > 1 => cwd.join(path),
            _ => path.to_path_buf(),
        }
    }

    fn names(&self) -> [String; 2] {
        let first = self.command.split(' ').next().unwrap_or_default();
        [
            name(first).to_owned(),
            self.program().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        ]
    }

    /// Any folder of its program or script names an agent: an agent run by an interpreter it ships with
    /// (`…/cursor-agent/versions/<v>/node …/index.js`) is one too.
    fn is_agent(&self) -> bool {
        let first = Path::new(self.command.split(' ').next().unwrap_or_default());
        first.components().chain(self.program().components()).any(|part| {
            let part = part.as_os_str().to_string_lossy();
            AGENTS.contains(&part.split('-').next().unwrap_or_default().to_lowercase().as_str())
        })
    }

    fn is_shell(&self) -> bool {
        let [first, _] = self.names();
        SHELLS.contains(&first.trim_start_matches('-'))
    }

    fn is_shared(&self) -> bool {
        self.names().iter().any(|n| SHARED.iter().any(|s| n == s || n.starts_with(&format!("{s}-"))))
    }

    fn in_folder(&self, dir: &Path) -> bool {
        self.cwd.as_deref().is_some_and(|cwd| cwd.starts_with(dir)) || self.program().starts_with(dir)
    }
}

/// Which of `procs` to stop for the worktree `dir`, `host` being this process: in it (working there, or its program
/// is), and none of an agent, what leads to one, what an agent runs itself (an MCP server: an agent above it before any shell), a shell,
/// what every session shares, the host or what leads to it; at a task's end, only what its thread could have started
/// ([`When::TaskEnd`]).
pub(super) fn pick(procs: &[Proc], dir: &Path, host: u32, when: When) -> Vec<u32> {
    let by_pid: HashMap<u32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let above = |p: &Proc| {
        std::iter::successors(by_pid.get(&p.parent).copied(), |c| by_pid.get(&c.parent).copied()).take(procs.len())
    };
    let host_line: Vec<u32> =
        std::iter::once(host).chain(by_pid.get(&host).into_iter().flat_map(|h| above(h).map(|p| p.pid))).collect();
    let agents_own = |p: &Proc| above(p).find(|a| a.is_shell() || a.is_agent()).is_some_and(Proc::is_agent);
    // What leads to an agent: its launcher (`codync-host agent-native`, the host's shim).
    let leads: Vec<u32> = procs.iter().filter(|p| p.is_agent()).flat_map(|a| above(a).map(|p| p.pid)).collect();
    // What its thread could have started: an agent above it, or it (or what started it) fell out of its tree in the
    // worktree (its parent went: launchd, init or a user's systemd took it). Not a dev server the host runs, nor what
    // the user runs there (a terminal or an editor above it).
    let orphan = |a: &Proc| a.parent <= 1 || by_pid.get(&a.parent).is_none_or(|p| name(&p.command) == "systemd");
    let threads = |p: &Proc| {
        let fell = |a: &Proc| orphan(a) && a.in_folder(dir);
        above(p).any(|a| a.is_agent() || fell(a)) || fell(p)
    };
    procs
        .iter()
        .filter(|p| p.in_folder(dir) && !host_line.contains(&p.pid) && !leads.contains(&p.pid))
        .filter(|p| !p.is_agent() && !p.is_shell() && !p.is_shared() && !agents_own(p))
        .filter(|p| when == When::Removal || threads(p))
        .map(|p| p.pid)
        .collect()
}

/// Stops what of `procs` runs in the worktree `dir` ([`pick`]): asked to end, then killed after [`GRACE`] if still
/// there. How many it stopped. Blocking.
#[cfg(unix)]
fn stop_in(procs: &[Proc], dir: &Path, when: When) -> usize {
    // Processes name their folder by its real path (`/private/tmp`, not `/tmp`); a folder that is gone keeps its own.
    let real = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let picked = pick(procs, &real, std::process::id(), when);
    if picked.is_empty() {
        return 0;
    }
    let started: Vec<(u32, Option<String>)> =
        picked.iter().map(|&pid| (pid, crate::dev_servers::process_start(pid))).collect();
    for &pid in &picked {
        signal(pid, libc::SIGTERM);
    }
    let deadline = std::time::Instant::now() + GRACE;
    while std::time::Instant::now() < deadline && picked.iter().any(|&pid| alive(pid)) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    for (pid, start) in started {
        // Only the same process: its pid may have gone to another since.
        if alive(pid) && start.is_some() && crate::dev_servers::process_start(pid) == start {
            signal(pid, libc::SIGKILL);
        }
    }
    tracing::info!(dir = %dir.display(), stopped = picked.len(), when = when.label(), "stopped the programs left in a worktree");
    picked.len()
}

#[cfg(windows)]
fn stop_in(_procs: &[Proc], _dir: &Path, _when: When) -> usize {
    0
}

/// What [`stop_in`] gives a program to end by itself (a sandbox's `npm run dev` stops its host and app).
#[cfg(unix)]
const GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// [`stop_in`] off the async workers, then counted (`orphan_dev_servers_stopped`).
pub(super) async fn stop(hub: Option<&crate::hub::Hub>, dir: &Path, when: When) {
    let procs = match list().await {
        Ok(procs) => procs,
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't list the programs left in a worktree");
            return;
        }
    };
    let owned = dir.to_path_buf();
    let stopped = tokio::task::spawn_blocking(move || stop_in(&procs, &owned, when)).await.unwrap_or_default();
    if let Some(hub) = hub.filter(|_| stopped > 0) {
        let properties = serde_json::json!({"count": stopped, "when": when.label()});
        crate::analytics::capture(
            hub,
            crate::analytics::Event::OrphanDevServersStopped,
            properties.as_object().cloned().unwrap_or_default(),
        );
    }
}

#[cfg(unix)]
fn signal(pid: u32, sig: libc::c_int) {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return };
    // SAFETY: only sends a signal, to a process `pick` chose.
    unsafe { libc::kill(pid, sig) };
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // SAFETY: signal 0 only checks that the process is there.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// This user's processes with their working folders.
#[cfg(unix)]
async fn list() -> anyhow::Result<Vec<Proc>> {
    use anyhow::Context as _;
    // SAFETY: getuid only reads this process's user.
    let uid = unsafe { libc::getuid() }.to_string();
    let out = within(tokio::process::Command::new("ps").args(["-U", &uid, "-o", "pid=,ppid=,command="]))
        .await
        .context("ps")?;
    anyhow::ensure!(out.status.success(), "ps failed");
    let mut procs = parse(&String::from_utf8_lossy(&out.stdout));
    let cwds = cwds(&uid).await;
    for p in &mut procs {
        p.cwd = cwds.get(&p.pid).cloned();
    }
    Ok(procs)
}

#[cfg(windows)]
#[expect(clippy::unused_async, reason = "the same signature as the Unix listing, which awaits ps and lsof")]
async fn list() -> anyhow::Result<Vec<Proc>> {
    Ok(Vec::new())
}

/// How long `ps` and `lsof` may take: lsof can hang on a network folder that stopped answering.
#[cfg(unix)]
const LIST_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

/// What `command` printed, stopped after [`LIST_LIMIT`].
#[cfg(unix)]
async fn within(command: &mut tokio::process::Command) -> anyhow::Result<std::process::Output> {
    use anyhow::Context as _;
    tokio::time::timeout(LIST_LIMIT, command.kill_on_drop(true).output())
        .await
        .context("took too long")?
        .context("couldn't start")
}

/// Rows of `ps -o pid=,ppid=,command=`.
fn parse(listed: &str) -> Vec<Proc> {
    listed
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            let command = fields.collect::<Vec<_>>().join(" ");
            (!command.is_empty()).then_some(Proc { pid, parent, command, cwd: None })
        })
        .collect()
}

/// Each process's working folder: `/proc` on Linux, lsof elsewhere (it names a removed folder by its last path).
#[cfg(target_os = "linux")]
async fn cwds(_uid: &str) -> HashMap<u32, PathBuf> {
    let read = || {
        let Ok(entries) = std::fs::read_dir("/proc") else { return HashMap::new() };
        entries
            .flatten()
            .filter_map(|e| {
                let pid = e.file_name().to_str()?.parse().ok()?;
                let cwd = std::fs::read_link(e.path().join("cwd")).ok()?;
                Some((pid, PathBuf::from(cwd.to_string_lossy().trim_end_matches(" (deleted)"))))
            })
            .collect()
    };
    tokio::task::spawn_blocking(read).await.unwrap_or_default()
}

#[cfg(all(unix, not(target_os = "linux")))]
async fn cwds(uid: &str) -> HashMap<u32, PathBuf> {
    let Ok(out) = within(tokio::process::Command::new("lsof").args(["-a", "-d", "cwd", "-u", uid, "-Fpn"])).await
    else {
        return HashMap::new();
    };
    let mut found = HashMap::new();
    let mut pid = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().ok();
        } else if let (Some(path), Some(pid)) = (line.strip_prefix('n'), pid) {
            found.insert(pid, PathBuf::from(path));
        }
    }
    found
}
