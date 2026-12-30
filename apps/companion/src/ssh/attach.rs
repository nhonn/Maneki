//! One attempt at a connection: the host key checked against what the user confirmed, the computer's identity against
//! the one remembered, a tunnel, and proof that ssh holds its port before the host's token goes into it.

use super::command::{RemoteShell, Target, kex_algorithms, remote_shell};
use super::parse::{Info, InfoReply, Resolved, auth_refused, host_keys, read_info};
use super::profile::Profile;
use super::{command, tools};
use crate::environment::DEV;
use crate::host::{Health, Host, health};
use crate::process::{Cancel, last_line, stop};
use std::io::Read as _;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub use super::command::{InstallStep, needs_linger};

/// How long a new tunnel may take to answer, ssh's sign-in included; a jump host makes a working one take seconds.
const TUNNEL_LIMIT: Duration = Duration::from_secs(60);
const PORT_TRIES: usize = 3;

/// Why a computer that is tried again isn't connected, as `ssh_connect_problem` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Unreachable,
    TunnelSilent,
    HostMissing,
}

/// Why an attempt ended without a tunnel.
pub enum Stopped {
    Cancelled,
    /// Tried again by itself.
    Retry(String, Problem),
    /// Needs the user: settings, the other side, or a security problem.
    Failed(String),
    /// First time: the user compares the fingerprints before anything signs in; then `lines` are trusted.
    ConfirmHostKey {
        name: String,
        fingerprints: Vec<String>,
        lines: Vec<String>,
    },
    NotInstalled {
        windows: bool,
    },
}

/// An open tunnel. Dropped, its ssh ends.
pub struct Tunnel {
    child: Child,
    stderr: Arc<Mutex<String>>,
    pub host: Host,
    pub info: Info,
}

impl Tunnel {
    /// What ssh said, once it ended.
    pub fn ended(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(_)) => Some(said(&self.stderr)),
            Err(error) => Some(error.to_string()),
        }
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

fn said(stderr: &Mutex<String>) -> String {
    last_line(&stderr.lock().unwrap_or_else(PoisonError::into_inner))
}

fn with_detail(message: String, detail: &str) -> String {
    if detail.is_empty() { message } else { format!("{message}\n{detail}") }
}

/// What every step of an attempt works with.
pub struct Attempt<'a> {
    pub profile: &'a Profile,
    /// This app's own, where confirmed keys go.
    pub known_hosts: &'a Path,
    pub cancel: &'a Cancel,
    pub step: &'a dyn Fn(&str),
    /// This ssh has no post-quantum key exchange (`true`), or didn't say (`false`).
    pub kex_gap: &'a dyn Fn(bool),
}

impl Attempt<'_> {
    fn host(&self) -> &str {
        &self.profile.host
    }

    fn check(&self) -> Result<(), Stopped> {
        if self.cancel.is_cancelled() { Err(Stopped::Cancelled) } else { Ok(()) }
    }

    fn refused(&self) -> Stopped {
        let host = self.host();
        Stopped::Failed(format!(
            "{host} refused the key. Codync signs in with an SSH key (ssh-agent or the key file) and can't type a password or passphrase. Make `ssh {host}` work in a terminal without prompting, then connect again."
        ))
    }

    fn resolve(&self) -> Result<Resolved, Stopped> {
        if tools::are_missing() {
            return Err(Stopped::Failed("Install OpenSSH, then connect again.".into()));
        }
        if let Some(problem) = self.profile.problem() {
            return Err(Stopped::Failed(problem.into()));
        }
        (self.step)("Reading SSH settings…");
        let resolved = tools::resolve(self.profile, self.cancel);
        self.check()?;
        resolved.map_err(|said| {
            Stopped::Failed(with_detail(format!("SSH couldn't read the settings for {}.", self.host()), &said))
        })
    }

    fn target<'t>(&'t self, resolved: &Resolved, user_hosts: &'t Path) -> Target<'t> {
        let supported = tools::supported_kex(self.cancel);
        let kex = kex_algorithms(supported.as_deref().unwrap_or_default(), resolved.kex_algorithms.as_deref());
        if kex.is_none() && !self.cancel.is_cancelled() {
            (self.kex_gap)(supported.is_some());
        }
        Target { profile: self.profile, kex, known_hosts: [user_hosts, self.known_hosts] }
    }

    fn recorded(&self, name: &str, user_hosts: &Path, authorities: bool) -> std::collections::BTreeSet<String> {
        [user_hosts, self.known_hosts]
            .into_iter()
            .flat_map(|file| host_keys(&tools::recorded(name, file, self.cancel), authorities))
            .collect()
    }

    /// Nothing signs in to a computer whose key no one confirmed. Read from the files, never from ssh's error text.
    fn check_host_key(&self, resolved: &Resolved, user_hosts: &Path) -> Result<(), Stopped> {
        let name = resolved.known_hosts_name();
        if !self.recorded(&name, user_hosts, true).is_empty() {
            return Ok(());
        }
        let host = self.host();
        if resolved.uses_proxy {
            return Err(Stopped::Failed(format!(
                "{host} goes through a jump host. Connect once with ssh in a terminal to confirm its host key, then try again."
            )));
        }
        (self.step)("Reading the host key…");
        let keys = host_keys(&tools::scan(resolved, self.cancel), false);
        self.check()?;
        if keys.is_empty() {
            let message = format!("Can't reach {}:{}.", resolved.hostname, resolved.port);
            return Err(Stopped::Retry(message, Problem::Unreachable));
        }
        let lines: Vec<String> = keys.iter().map(|key| format!("{name} {key}")).collect();
        let fingerprints = tools::fingerprints(&lines, self.cancel);
        self.check()?;
        if fingerprints.is_empty() {
            return Err(Stopped::Failed(format!("Couldn't read the host key of {host}.")));
        }
        Err(Stopped::ConfirmHostKey { name, fingerprints, lines })
    }

    /// Whether the computer now presents none of the keys it had.
    fn key_changed(&self, resolved: &Resolved, user_hosts: &Path) -> bool {
        if resolved.uses_proxy {
            return false;
        }
        let now = host_keys(&tools::scan(resolved, self.cancel), false);
        let pinned = self.recorded(&resolved.known_hosts_name(), user_hosts, false);
        !now.is_empty() && !pinned.is_empty() && now.is_disjoint(&pinned)
    }

    /// Signs in and asks the host there who it is.
    fn identify(&self, target: &Target, resolved: &Resolved, user_hosts: &Path) -> Result<Info, Stopped> {
        let host = self.host();
        (self.step)("Signing in…");
        let probe = tools::quick_ssh(&target.probe(), self.cancel);
        self.check()?;
        // A probe that didn't come back leaves the POSIX command to report why.
        let shell = if probe.succeeded() { remote_shell(&probe.stdout) } else { RemoteShell::Posix };
        let out = tools::quick_ssh(&target.info(DEV, shell), self.cancel);
        self.check()?;
        let unreachable = || {
            let message = with_detail(format!("SSH couldn't connect to {host}."), &out.last_line());
            Stopped::Retry(message, Problem::Unreachable)
        };
        if out.status == Some(255) {
            if auth_refused(&out.stderr) {
                return Err(self.refused());
            }
            if self.key_changed(resolved, user_hosts) {
                return Err(Stopped::Failed(format!(
                    "The host key of {host} changed. This can mean someone is intercepting the connection. Codync won't connect until the old key is removed from known_hosts."
                )));
            }
            return Err(unreachable());
        }
        let info = match read_info(out.status, &out.stdout, self.profile.computer_id.is_some()) {
            InfoReply::Info(info) => info,
            InfoReply::Unreachable => return Err(unreachable()),
            InfoReply::HostMissing => {
                let message = format!(
                    "codync-host on {host} isn't answering. If it was removed, run `codync-host install` there."
                );
                return Err(Stopped::Retry(with_detail(message, &out.last_line()), Problem::HostMissing));
            }
            InfoReply::NotInstalled => return Err(Stopped::NotInstalled { windows: shell.is_windows() }),
            InfoReply::NoIdentity => {
                let message =
                    format!("codync-host on {host} couldn't report its identity. Run `codync-host install` there.");
                return Err(Stopped::Failed(with_detail(message, &out.last_line())));
            }
        };
        if !info.is_consistent() {
            return Err(Stopped::Failed(format!("{host} reported an invalid identity.")));
        }
        if self.profile.computer_id.as_ref().is_some_and(|known| *known != info.computer_id) {
            return Err(Stopped::Failed(format!(
                "{host} is now a different computer than the one saved. If it was reinstalled, remove it and add it again."
            )));
        }
        if !info.running {
            let message =
                format!("codync-host is installed on {} but not running. Run `codync-host install` there.", info.name);
            return Err(Stopped::Retry(message, Problem::HostMissing));
        }
        Ok(info)
    }

    pub fn connect(&self) -> Result<Tunnel, Stopped> {
        let resolved = self.resolve()?;
        let user_hosts = crate::environment::home().join(".ssh/known_hosts");
        self.check_host_key(&resolved, &user_hosts)?;
        let target = self.target(&resolved, &user_hosts);
        let info = self.identify(&target, &resolved, &user_hosts)?;
        self.open(&target, &info)
    }

    /// A free loopback port each try; one taken in between only makes ssh exit (`ExitOnForwardFailure`).
    fn open(&self, target: &Target, info: &Info) -> Result<Tunnel, Stopped> {
        (self.step)("Opening the tunnel…");
        let mut failure = format!("Couldn't open the tunnel to {}.", self.host());
        for _ in 0..PORT_TRIES {
            let Some(port) = free_port() else { break };
            let (child, stderr) =
                spawn_tunnel(target, port).map_err(|e| Stopped::Failed(format!("Couldn't start ssh: {e}")))?;
            let mut tunnel = Tunnel { child, stderr, host: Host::new(port, info.token.clone()), info: info.clone() };
            let answered = self.wait_for_host(&mut tunnel, port);
            self.check()?;
            let Some(health) = answered else {
                let Some(said) = tunnel.ended() else {
                    // Its whole minute went by: another port wouldn't answer either.
                    return Err(Stopped::Retry(failure, Problem::TunnelSilent));
                };
                if auth_refused(&said) {
                    return Err(self.refused());
                }
                failure = with_detail(format!("Couldn't open the tunnel to {}.", self.host()), &said);
                continue;
            };
            if health.computer_id != info.computer_id {
                return Err(Stopped::Failed(format!(
                    "The tunnel to {} reached a different computer than expected.",
                    self.host()
                )));
            }
            // `/health` is public, so the answer alone doesn't prove it came through ssh: another user of this
            // computer could have taken the port. Only a listener our ssh owns gets the token.
            let owned = tools::listens(tunnel.child.id(), port, self.cancel);
            self.check()?;
            if owned && tunnel.ended().is_none() {
                return Ok(tunnel);
            }
            failure =
                format!("Couldn't open the tunnel to {}. Another program answered on its local port.", self.host());
        }
        Err(Stopped::Retry(failure, Problem::Unreachable))
    }

    fn wait_for_host(&self, tunnel: &mut Tunnel, port: u16) -> Option<Health> {
        let until = Instant::now() + TUNNEL_LIMIT;
        while Instant::now() < until && !self.cancel.is_cancelled() && tunnel.ended().is_none() {
            if let Ok(health) = health(port, Duration::from_secs(10)) {
                return Some(health);
            }
            self.cancel.sleep(Duration::from_millis(250));
        }
        None
    }

    /// Puts the released host on a Mac or Linux computer and starts it; whether it needs the user's sudo to outlive a
    /// logout, or the last lines of what went wrong.
    pub fn install(&self) -> Result<bool, Stopped> {
        let resolved = self.resolve()?;
        let user_hosts = crate::environment::home().join(".ssh/known_hosts");
        self.check_host_key(&resolved, &user_hosts)?;
        let target = self.target(&resolved, &user_hosts);
        let mut linger = false;
        for step in InstallStep::ALL {
            (self.step)(step.title());
            let out = tools::ssh(&target.install(step), command::INSTALL_LIMIT, self.cancel);
            self.check()?;
            if !out.succeeded() {
                return Err(Stopped::Failed(command::install_output(&out.stdout, &out.stderr)));
            }
            linger |= needs_linger(&out.stdout);
        }
        Ok(linger)
    }
}

fn free_port() -> Option<u16> {
    TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).ok().map(|a| a.port())
}

/// ssh with its stderr read as it arrives: left unread, the pipe fills and ssh blocks mid-write.
fn spawn_tunnel(target: &Target, port: u16) -> std::io::Result<(Child, Arc<Mutex<String>>)> {
    const KEPT: usize = 4096;
    let mut child = Command::new(tools::SSH)
        .args(target.tunnel(port))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let text = Arc::new(Mutex::new(String::new()));
    if let Some(mut pipe) = child.stderr.take() {
        let text = Arc::clone(&text);
        std::thread::spawn(move || {
            let mut buffer = [0; 1024];
            while let Ok(n @ 1..) = pipe.read(&mut buffer) {
                let mut text = text.lock().unwrap_or_else(PoisonError::into_inner);
                text.push_str(&String::from_utf8_lossy(&buffer[..n]));
                if text.len() > KEPT {
                    let cut = text.ceil_char_boundary(text.len() - KEPT);
                    text.drain(..cut);
                }
            }
        });
    }
    Ok((child, text))
}
