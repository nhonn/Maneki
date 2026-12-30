//! Whether an agent still runs something that stopping it would end, which keeps it running when it's idle, whether
//! it still runs Codync's MCP servers, and what a thread's turn left running detached that its task waits on (#634).

use super::{Actor, Done};
use crate::analytics::IdleHold;
use crate::chat::work::{self, SettleWhy};
use crate::hub::{BackgroundKind, BackgroundTask};
use crate::store::now_ms;
use codync_agent::acp::{Acp, StopReason};
use codync_agent::process::{self, JobProcess};
use std::time::{Duration, Instant};

/// Whether one of Codync's MCP servers (`codync-host mcp`) still runs under the agent. OpenCode 2.x drops them from a
/// live session once it has been idle a while (#508). Unsure counts as running.
#[cfg(unix)]
pub(super) async fn codync_servers_run(acp: &Acp) -> bool {
    let Some(leader) = acp.pid() else { return true };
    match process::list_processes().await {
        Ok(processes) => runs_host(&process::descendants(&processes, leader), host_program().as_deref()),
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't list processes");
            true
        }
    }
}

#[cfg(windows)]
pub(super) async fn codync_servers_run(acp: &Acp) -> bool {
    match acp.job_processes().await {
        Ok(processes) => runs_host(&processes, host_program().as_deref()),
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't list the agent's processes");
            true
        }
    }
}

/// Whether `processes` hold one running the host's own program (`host`; unknown counts as running).
fn runs_host(processes: &[JobProcess], host: Option<&str>) -> bool {
    host.is_none_or(|host| processes.iter().any(|p| process::program_name(&p.name).eq_ignore_ascii_case(host)))
}

fn host_program() -> Option<String> {
    std::env::current_exe().ok()?.file_name()?.to_str().map(str::to_owned)
}

/// Whether stopping an agent that dropped Codync's MCP servers (#508) would end work it runs detached, so it stays.
/// Windows can't tell: once the servers are gone, the agent's own engine or an MCP server from the user's config looks
/// like a dev server there ([`runs_something_else`]), so the agent starts again regardless.
#[cfg(unix)]
pub(super) async fn holds_restart(acp: &Acp) -> bool {
    background_work(acp).await
}

#[cfg(windows)]
#[expect(clippy::unused_async, reason = "Windows stub: keeps the Unix version's async signature")]
pub(super) async fn holds_restart(_acp: &Acp) -> bool {
    false
}

/// Whether something the agent started runs detached, in a session of its own, like a dev server
/// from its shell tool. Stopping the agent would orphan it and lose track of it, so the agent
/// stays. MCP servers stay in the agent's session and don't count, even in a process group of
/// their own (Codex starts each one in its own group), and neither does a session the agent's
/// own program or one of Codync's MCP servers leads (OpenCode 2.x, #515). Unsure counts as busy.
// ponytail: a dev server keeps its agent (and memory) indefinitely; add a cap if that matters.
#[cfg(unix)]
pub(super) async fn background_work(acp: &Acp) -> bool {
    detached_work(acp.pid()).await
}

/// What keeps an idle agent running ([`background_work`]), for `agent_idle_held`: the programs in the sessions it runs
/// detached, told apart by name on this computer only.
#[cfg(unix)]
pub(super) async fn what_holds(acp: &Acp) -> IdleHold {
    let (Some(leader), Some(host)) = (acp.pid(), host_program()) else { return IdleHold::Unsure };
    let Ok(processes) = process::list_processes().await else { return IdleHold::Unsure };
    let servers = mcp_servers(&processes, leader, &host).await;
    let Some(sessions) = detached_sessions(&processes, leader, &host, &servers, running_session) else {
        return IdleHold::Unsure;
    };
    let tree = process::descendants(&processes, leader);
    let in_held = |p: &&JobProcess| running_session(p.pid).is_some_and(|sid| sessions.contains(&sid));
    hold_of(&tree.iter().filter(in_held).map(|p| process::program_name(&p.name)).collect::<Vec<_>>())
}

#[cfg(windows)]
pub(super) async fn what_holds(acp: &Acp) -> IdleHold {
    let Some(own) = host_program() else { return IdleHold::Unsure };
    let Ok(processes) = acp.job_processes().await else { return IdleHold::Unsure };
    hold_of(
        &something_else(&processes, &own, acp.pid()).iter().map(|p| process::program_name(&p.name)).collect::<Vec<_>>(),
    )
}

/// What the programs `held` are, by name: git first (what kept Claude bots before 2.62.1), then an interpreter.
fn hold_of(held: &[&str]) -> IdleHold {
    let names: Vec<String> =
        held.iter().map(|name| name.to_ascii_lowercase().trim_end_matches(".exe").to_owned()).collect();
    if names.is_empty() {
        IdleHold::Unsure
    } else if names.iter().any(|name| name == "git") {
        IdleHold::Git
    } else if names.iter().any(|name| is_runtime(name) && !is_shell(name)) {
        IdleHold::Runtime
    } else if names.iter().all(|name| is_shell(name)) {
        IdleHold::Shell
    } else {
        IdleHold::Other
    }
}

fn is_shell(program: &str) -> bool {
    ["sh", "bash", "zsh", "dash", "fish", "cmd", "powershell", "pwsh"].contains(&program)
}

#[cfg(unix)]
async fn detached_work(leader: Option<u32>) -> bool {
    detached_sessions_of(leader).await.is_none_or(|sessions| !sessions.is_empty())
}

/// The sessions of what the agent led by `leader` runs detached ([`detached_sessions`]); None when unsure.
#[cfg(unix)]
async fn detached_sessions_of(leader: Option<u32>) -> Option<Vec<i32>> {
    let (leader, host) = (leader?, host_program()?);
    let listed = process::list_processes().await;
    let processes = listed.inspect_err(|e| tracing::warn!(error = format!("{e:#}"), "couldn't list processes")).ok()?;
    let servers = mcp_servers(&processes, leader, &host).await;
    detached_sessions(&processes, leader, &host, &servers, running_session)
}

/// The processes under `leader` that are Codync's MCP servers (`codync-host mcp`), told from a command of Codync's CLI
/// (`codync-host send --wait`) by their arguments, which the process listing leaves out. None when they can't be read,
/// so nothing is taken for a server's helper.
#[cfg(unix)]
async fn mcp_servers(processes: &[JobProcess], leader: u32, host: &str) -> Vec<u32> {
    let pids: Vec<String> = process::descendants(processes, leader)
        .iter()
        .filter(|p| process::program_name(&p.name).eq_ignore_ascii_case(host))
        .map(|p| p.pid.to_string())
        .collect();
    if pids.is_empty() {
        return Vec::new();
    }
    // Fails when one of them ended since, and still lists the others.
    let mut ps = tokio::process::Command::new("ps");
    match ps.args(["-ww", "-o", "pid=,command=", "-p", &pids.join(",")]).output().await {
        Ok(output) => {
            let listed = String::from_utf8_lossy(&output.stdout);
            listed.lines().filter_map(|row| mcp_server(row, host)).collect()
        }
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't read the arguments of Codync's processes");
            Vec::new()
        }
    }
}

/// The pid of a `ps -o pid=,command=` row when it runs `host mcp …`. `host`'s folder may hold spaces, or its name.
#[cfg(unix)]
fn mcp_server(row: &str, host: &str) -> Option<u32> {
    let (pid, command) = row.trim_start().split_once(' ')?;
    let args = command
        .match_indices(host)
        .map(|(at, _)| &command[at + host.len()..])
        .find(|rest| rest.is_empty() || rest.starts_with(' '))?;
    if args.split_whitespace().next() != Some("mcp") {
        return None;
    }
    pid.parse().ok()
}

/// `pid`'s session while it runs. A zombie is work that ended and its parent hasn't reaped yet: macOS gives no session
/// for it, Linux still does.
// ponytail: the crate's `process::session` belongs to answer None for a Linux zombie too; this stays here so the fix
// costs no codync-agent release, and moves there with its next change.
#[cfg(unix)]
fn running_session(pid: u32) -> Option<i32> {
    #[cfg(target_os = "linux")]
    if std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| stat.rsplit_once(") ").is_some_and(|(_, state)| state.starts_with('Z')))
    {
        return None;
    }
    process::session(pid)
}

/// The sessions `acp` runs detached in now ([`detached_sessions`]), which aren't what a thread's task leaves running
/// later ([`Actor::left_running`]). None when unsure, and on Windows.
#[cfg(unix)]
async fn detached_now(acp: &Acp) -> Option<Vec<i32>> {
    detached_sessions_of(acp.pid()).await
}

#[cfg(windows)]
#[expect(clippy::unused_async, reason = "Windows stub: keeps the Unix version's async signature")]
async fn detached_now(_acp: &Acp) -> Option<Vec<i32>> {
    None
}

/// Whether a thread's agent left something running detached that its task may wait on: a session of its own
/// ([`background_work`]) that isn't one of `before` (already there when its task's round began), where nothing
/// listens. A server left listening is meant to stay, and shows among the bot's dev servers. None when unsure: a turn's
/// end counts that as nothing, so no task waits on a guess; a later look as still running ([`Actor::tend_detached`]).
#[cfg(unix)]
async fn left_detached(acp: &Acp, before: &[i32]) -> Option<bool> {
    left_detached_under(acp.pid(), before).await
}

#[cfg(unix)]
async fn left_detached_under(leader: Option<u32>, before: &[i32]) -> Option<bool> {
    let sessions = detached_sessions_of(leader).await?;
    let sessions: Vec<i32> = sessions.into_iter().filter(|sid| !before.contains(sid)).collect();
    if sessions.is_empty() {
        return Some(false);
    }
    let listening = tokio::task::spawn_blocking(crate::dev_servers::ports::listening).await.ok()?.ok()?;
    let serving: Vec<i32> = listening.iter().filter_map(|l| process::session(l.pid)).collect();
    Some(sessions.iter().any(|sid| !serving.contains(sid)))
}

/// Windows has no sessions to tell what the agent left running from its own servers ([`runs_something_else`]): unsure,
/// so nothing.
#[cfg(windows)]
#[expect(clippy::unused_async, reason = "Windows stub: keeps the Unix version's async signature")]
async fn left_detached(_acp: &Acp, _before: &[i32]) -> Option<bool> {
    None
}

impl Actor {
    /// A thread's turn begins: what its agent already runs detached isn't what its task leaves running, unless the
    /// task's round began earlier and goes on with what a turn left running ([`Self::turn_over`]).
    pub(super) async fn note_detached(&mut self) {
        if self.cfg.is_thread()
            && self.detached_before.is_none()
            && let Some(conn) = &self.conn
        {
            self.detached_before = Some(detached_now(&conn.acp).await.unwrap_or_default());
        }
    }

    /// What a thread's turn that just ended normally (`done`) left running in the background, which its task waits
    /// on: work its agent reports running ([`Capabilities::tasks`](codync_agent::acp::Capabilities),
    /// `background_tasks`), or else something it runs detached since its task's round began ([`left_detached`]). None
    /// for any other turn.
    pub(super) async fn left_running(&mut self, done: &Done) -> Option<Left> {
        let ended = done.as_ref().is_ok_and(|v| StopReason::of(v) == StopReason::EndTurn);
        if !self.cfg.is_thread() || self.stop_requested || !ended {
            return None;
        }
        if self.conn.as_ref()?.sessions.tasks {
            return self.waits_on_background().await.then_some(Left::Reported);
        }
        (self.still_detached().await == Some(true))
            .then(|| Left::Detached("a command started in the background".to_owned()))
    }

    /// Whether what the thread's turn left running detached ([`Left::Detached`]) still runs; None when unsure. Nothing
    /// runs without an agent.
    async fn still_detached(&self) -> Option<bool> {
        let Some(conn) = self.conn.as_ref() else { return Some(false) };
        left_detached(&conn.acp, self.detached_before.as_deref().unwrap_or_default()).await
    }

    /// A thread's turn ended while what it started detached still runs (`running`, words that fit "while … still
    /// runs"), and its task waits on that: it shows as the thread's background work, which keeps it busy and its agent
    /// running until it ends ([`Self::tend_detached`]).
    pub(super) fn note_left_detached(&mut self, running: String) {
        let task = BackgroundTask {
            id: DETACHED.into(),
            kind: BackgroundKind::Other,
            name: running,
            activity: None,
            started_at: now_ms(),
        };
        self.detached_checked = Instant::now();
        self.capture(task.kind, "started");
        self.hub.set_runtime(&self.cfg.id, |r| {
            r.background.retain(|t| t.id != DETACHED);
            r.background.push(task);
        });
    }

    /// On the actor's tick, every [`DETACHED_EVERY`], for a thread between turns that waits on what it left running
    /// detached: once that ended (or ran [`DETACHED_MAX`]), nothing runs any more and the thread is asked for its
    /// report (`work::settle`), unless it waits on someone.
    pub(super) async fn tend_detached(&mut self) {
        if !self.cfg.is_thread() || self.turn.is_some() {
            return;
        }
        let since = self.hub.runtime(&self.cfg.id).background.iter().find(|t| t.id == DETACHED).map(|t| t.started_at);
        let every = DETACHED_EVERY.min(super::lifecycle::check_every());
        let Some(since) = since.filter(|_| self.detached_checked.elapsed() >= every) else { return };
        self.detached_checked = Instant::now();
        let gave_up = now_ms() - since >= DETACHED_MAX;
        if gave_up {
            // A watcher (`tsc --watch`) never ends by itself: what runs now is no longer what the task waits on, so the
            // report the thread is asked for ends it.
            if let Some(conn) = &self.conn {
                self.detached_before = Some(detached_now(&conn.acp).await.unwrap_or_default());
            }
        } else if self.still_detached().await != Some(false) {
            return;
        }
        self.hub.set_runtime(&self.cfg.id, |r| r.background.retain(|t| t.id != DETACHED));
        self.capture(BackgroundKind::Other, if gave_up { "gave_up" } else { "completed" });
        if !self.held() && !self.awaits_background().await {
            work::settle(&self.hub, &self.cfg, SettleWhy::DetachedEnded);
        }
    }
}

/// How often what a thread left running detached is looked for: a process listing each time. As often as an idle agent
/// is looked at where a test has that sooner.
const DETACHED_EVERY: Duration = Duration::from_secs(15);
/// How long a thread's task waits on what its turn left running detached before it is asked for its report anyway.
const DETACHED_MAX: i64 = 4 * 60 * 60 * 1000;
/// The id of the entry in `runtime.background` that stands for what a thread's turn left running detached.
const DETACHED: &str = "detached";

/// What a thread's turn left running that its task waits on ([`Actor::left_running`]).
pub(super) enum Left {
    /// Work its agent reports, which says itself when it ends ([`Outcome::Waiting`](crate::chat::work::Outcome)).
    Reported,
    /// Something it runs detached, in words that fit "while … still runs".
    Detached(String),
}

/// Windows has no sessions to tell a dev server from an MCP server, and stopping the agent ends everything in its
/// job there, so the job's processes are judged by what they are ([`runs_something_else`]). Unsure counts as busy.
#[cfg(windows)]
pub(super) async fn background_work(acp: &Acp) -> bool {
    let Some(own) = host_program() else { return true };
    match acp.job_processes().await {
        Ok(processes) => runs_something_else(&processes, &own, acp.pid()),
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't list the agent's processes");
            true
        }
    }
}

/// Whether an agent's job holds a process that isn't the agent or Codync's MCP servers (`own`: the host's own
/// program name, and whatever those servers start; `leader`: the process Codync started, [`started_it`]). Anything
/// else that starts nothing further counts: a dev server from its shell tool, but also an MCP server from the user's
/// own config, a shell the agent keeps open, and an agent behind a launcher (an npm shim) once its servers have gone.
/// What Claude Code and Codex start runs under the host's own program too, their adapter, and is told from those
/// servers by the adapter alone, which reports it (`background_tasks`): only what lost its parent counts here.
// ponytail: those last three keep their agent as before; tell them from a dev server by the agent's config if it
// matters.
#[cfg(windows)]
fn runs_something_else(processes: &[JobProcess], own: &str, leader: Option<u32>) -> bool {
    !something_else(processes, own, leader).is_empty()
}

/// The processes [`runs_something_else`] counts.
#[cfg(windows)]
fn something_else<'a>(processes: &'a [JobProcess], own: &str, leader: Option<u32>) -> Vec<&'a JobProcess> {
    let ours = process::under_program(processes, own);
    let started = started_it(processes, leader);
    processes
        .iter()
        .filter(|p| !process::is_console(p) && !ours(p) && !started(p) && process::starts_nothing(processes, p))
        .collect()
}

/// Whether a process is one Codync started (`leader`): that one, and when it is the shell Codync runs the command
/// line in (`cmd.exe`), the agent it runs. Neither is ever a dev server: what the agent starts runs under it, or with
/// its parent gone, so an agent whose servers have all gone stops (and rebases) like one that still runs them.
#[cfg(windows)]
fn started_it(processes: &[JobProcess], leader: Option<u32>) -> impl Fn(&JobProcess) -> bool {
    let launcher = leader.filter(|&leader| {
        processes.iter().any(|p| p.pid == leader && process::program_name(&p.name).eq_ignore_ascii_case("cmd.exe"))
    });
    move |p| Some(p.pid) == leader || (Some(p.parent) == launcher && p.pid != p.parent)
}

/// The sessions what the agent led by `leader` runs detached in, each once; None when the agent's own can't be looked
/// up. `processes`: what's on the computer; `session` finds a live process's session. One that exited since the listing
/// holds nothing. What only starts the agent ([`process::launchers`]) is neither its work nor one of Codync's servers.
/// In a session of its own, these are still the agent's: what runs the agent's own program and what it
/// starts in that session, Codync's MCP servers and what they start (`host`: the host's program name, `servers`: the servers' pids), and a process
/// the agent's program starts to lead a session of its own, without what that one starts. OpenCode 2.x starts its
/// engine (`opencode serve --stdio`), each MCP server and its terminal daemon (`opencode-pty daemon`) that way (#515),
/// and a dev server from its shell tool runs under that daemon, so it still counts. A helper an agent starts Codync's
/// servers behind is the agent's too ([`wraps_codyncs_server`], #1288).
// ponytail: matched by program name, so an agent behind a launcher of another name (an npm shim) still keeps its
// engine, a generic runtime (node, python) never exempts its own name, and what an MCP server from the user's own agent
// config starts still holds the agent; match the launched program or the agent's config if one such shows up.
#[cfg(unix)]
fn detached_sessions(
    processes: &[JobProcess],
    leader: u32,
    host: &str,
    servers: &[u32],
    session: impl Fn(u32) -> Option<i32>,
) -> Option<Vec<i32>> {
    let own = session(leader)?;
    let agent = processes
        .iter()
        .find(|p| p.pid == leader)
        .map(|p| process::program_name(&p.name))
        .filter(|name| !is_runtime(name));
    let runs_agent = |p: &JobProcess| agent.is_some_and(|agent| process::program_name(&p.name) == agent);
    let launchers = process::launchers(processes, leader, host);
    let mut descendants = process::descendants(processes, leader);
    descendants.retain(|p| launchers.iter().all(|launcher| launcher.pid != p.pid));
    let codync = process::under_program(&descendants, host);
    let find = |pid: u32| descendants.iter().find(|p| p.pid == pid);
    let agents_own = |p: &JobProcess, sid: i32| {
        let leads = u32::try_from(sid) == Ok(p.pid);
        let started_by_agent = find(p.parent).is_some_and(runs_agent);
        if leads {
            runs_agent(p) || started_by_agent
        } else {
            u32::try_from(sid).ok().and_then(find).is_some_and(runs_agent)
        }
    };
    // Codync's own adapter (`codync-host agent-native`) starts each session's CLI in a session of its own: that
    // session, with all it holds, is the agent itself, as the adapter's own session is for any other agent, and
    // bubblewrap's for a sandboxed one on Linux. What else runs right under bubblewrap lost its parent, and counts.
    let adapter =
        |pid: u32| launchers.iter().any(|p| p.pid == pid && process::program_name(&p.name).eq_ignore_ascii_case(host));
    let clis = descendants.iter().filter(|p| adapter(p.parent));
    let itself: Vec<i32> = launchers.iter().copied().chain(clis).filter_map(|p| session(p.pid)).collect();
    let mut sessions: Vec<i32> = descendants
        .iter()
        .filter_map(|p| {
            session(p.pid).filter(|&sid| sid != own && !itself.contains(&sid) && !codync(p) && !agents_own(p, sid))
        })
        .collect();
    sessions.sort_unstable();
    sessions.dedup();
    sessions.retain(|&sid| {
        !watches_git(&descendants, sid, &session)
            && !wraps_codyncs_server(&descendants, sid, servers, &codync, &session)
    });
    Some(sessions)
}

/// Whether session `sid` is there only to run Codync's MCP servers: everything in it is one of them, what they start, or
/// a helper that started them (Freehand runs each MCP server under a Python process leading a session of its own, #1288).
/// A shell is no helper: the agent's shell tool runs commands under one. Nor is a script around a command of Codync's
/// CLI. `servers`: the MCP servers' pids; `codync`: whether a process runs Codync's program or under it.
#[cfg(unix)]
fn wraps_codyncs_server(
    tree: &[JobProcess],
    sid: i32,
    servers: &[u32],
    codync: impl Fn(&JobProcess) -> bool,
    session: impl Fn(u32) -> Option<i32>,
) -> bool {
    let starts_server = |p: &JobProcess| process::descendants(tree, p.pid).iter().any(|p| servers.contains(&p.pid));
    tree.iter()
        .filter(|p| session(p.pid) == Some(sid) && !codync(p))
        .all(|p| !is_shell(process::program_name(&p.name)) && starts_server(p))
}

/// Whether session `sid` holds git's file watcher and nothing else: Claude Code keeps `git fsmonitor--daemon run`,
/// under a `sh` that ends it with Claude, in a session of its own for as long as it runs. That session is the agent's,
/// not work it left running; counted, it kept every idle Claude bot and its sessions running.
// ponytail: told by program name (the listing has no arguments), so a git command the shell tool leaves running in the
// background doesn't hold the agent either; read the session leader's arguments if that matters.
#[cfg(unix)]
fn watches_git(tree: &[JobProcess], sid: i32, session: impl Fn(u32) -> Option<i32>) -> bool {
    let held: Vec<&str> =
        tree.iter().filter(|p| session(p.pid) == Some(sid)).map(|p| process::program_name(&p.name)).collect();
    held.contains(&"git") && held.iter().all(|name| ["git", "sh", "bash", "zsh", "dash"].contains(name))
}

/// A shell or an interpreter (`python3.12` too, and `Python`, as macOS names a framework build's process): as an
/// agent's program it says nothing about what else running it is the agent's.
fn is_runtime(program: &str) -> bool {
    let program = program.to_ascii_lowercase();
    let program = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    ["node", "bun", "deno", "python", "ruby", "perl", "sh", "bash", "zsh", "dash", "fish"].contains(&program)
}
