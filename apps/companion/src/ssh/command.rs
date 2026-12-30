//! The command lines: what ssh is started with here, and the few fixed commands it runs on the other computer. Only a
//! port number, already checked to be one, ever goes into a remote command.

use super::parse::Resolved;
use super::profile::Profile;
use std::path::Path;
use std::time::Duration;

/// The shell a computer runs commands in. Windows' OpenSSH server runs `cmd.exe` or PowerShell, and neither
/// understands the POSIX lines a Mac or a Linux computer gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteShell {
    Posix,
    Cmd,
    PowerShell,
}

impl RemoteShell {
    pub fn is_windows(self) -> bool {
        self != Self::Posix
    }
}

/// One probe every default shell answers: `cmd.exe` expands `%OS%`, PowerShell `$env:OS`, a POSIX shell neither.
const PROBE: &str = "echo %OS% $env:OS";

pub fn remote_shell(stdout: &str) -> RemoteShell {
    if !stdout.contains("Windows_NT") {
        RemoteShell::Posix
    } else if stdout.contains("$env:OS") {
        RemoteShell::Cmd
    } else {
        RemoteShell::PowerShell
    }
}

/// The login shell's PATH, then where the supported installers and the Mac app put the host.
const REMOTE_PATH: &str = "$PATH:/opt/homebrew/bin:/usr/local/bin:/home/linuxbrew/.linuxbrew/bin:$HOME/.local/bin:/Applications/Maneki.app/Contents/Resources";
const INSTALL_SCRIPT: &str = "https://raw.githubusercontent.com/leepokai/Codync/main/packaging/install.sh";
/// The service step prints this when keeping the host running after logout needs sudo.
const LINGER_NEEDED: &str = "maneki-linger-needed";

/// `maneki-host info --json` there. A missing host exits 127 in every shell.
fn info_command(port: u16, dev: bool, shell: RemoteShell) -> String {
    match (shell, dev) {
        (RemoteShell::Posix, false) => format!("sh -lc 'PATH=\"{REMOTE_PATH}\" maneki-host info --json --port {port}'"),
        (RemoteShell::Posix, true) => format!(
            "sh -lc 'export MANEKI_HOME=\"$HOME/.maneki-dev\"; for h in \"/Applications/Maneki Dev.app/Contents/Resources/maneki-host\" \"$HOME/.local/bin/maneki-dev-host\"; do [ -x \"$h\" ] && exec \"$h\" info --json --port {port}; done; exit 127'"
        ),
        (RemoteShell::Cmd, false) => format!(
            "set \"PATH=%PATH%;%LOCALAPPDATA%\\Programs\\maneki-desktop\\resources\" && (where maneki-host >nul 2>nul || exit 127) && maneki-host info --json --port {port}"
        ),
        (RemoteShell::Cmd, true) => {
            let exe = "%LOCALAPPDATA%\\Programs\\maneki-desktop-dev\\resources\\maneki-host.exe";
            format!(
                "set \"MANEKI_HOME=%USERPROFILE%\\.maneki-dev\" && (if not exist \"{exe}\" exit 127) && \"{exe}\" info --json --port {port}"
            )
        }
        // Single quotes only, so the double quotes sshd puts around the command can't end a string of ours.
        (RemoteShell::PowerShell, false) => format!(
            "$env:PATH = $env:PATH + ';' + $env:LOCALAPPDATA + '\\Programs\\maneki-desktop\\resources'; if (-not (Get-Command maneki-host -ErrorAction SilentlyContinue)) {{ exit 127 }}; maneki-host info --json --port {port}; exit $LASTEXITCODE"
        ),
        (RemoteShell::PowerShell, true) => format!(
            "$env:MANEKI_HOME = $env:USERPROFILE + '\\.maneki-dev'; $exe = $env:LOCALAPPDATA + '\\Programs\\maneki-desktop-dev\\resources\\maneki-host.exe'; if (-not (Test-Path $exe)) {{ exit 127 }}; & $exe info --json --port {port}; exit $LASTEXITCODE"
        ),
    }
}

/// Install's two steps, each a command of its own so the card can say which one runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InstallStep {
    Download,
    Service,
}

impl InstallStep {
    pub const ALL: [Self; 2] = [Self::Download, Self::Service];

    pub fn title(self) -> &'static str {
        match self {
            Self::Download => "Installing maneki-host…",
            Self::Service => "Starting maneki-host…",
        }
    }

    /// For `sh -c`, here or on another Mac or Linux computer. The script is read whole first: piped straight in, a
    /// failed download would be an empty script that "succeeds".
    pub fn script(self, port: u16) -> String {
        match self {
            Self::Download => format!(
                r#"script=$(curl -fsSL {INSTALL_SCRIPT}) && printf "%s\n" "$script" | MANEKI_BIN_DIR="$HOME/.local/bin" sh -s -- --host-only"#
            ),
            Self::Service => format!(
                r#"PATH="$HOME/.local/bin:$PATH"; maneki-host install --port {port} && {{ [ "$(uname -s)" != Linux ] || [ "$(loginctl show-user "$(id -un)" -p Linger --value 2>/dev/null)" = yes ] || loginctl --no-ask-password enable-linger 2>/dev/null || echo {LINGER_NEEDED}; }}"#
            ),
        }
    }
}

/// How long one install step may take: a release is some tens of megabytes.
pub const INSTALL_LIMIT: Duration = Duration::from_mins(5);

/// The last lines an install printed, for the card: its errors if any.
pub fn install_output(stdout: &str, stderr: &str) -> String {
    const LINES: usize = 6;
    let lines = |text: &str| -> Vec<String> {
        text.split(['\r', '\n']).map(|l| without_colors(l).trim_end().to_owned()).filter(|l| !l.is_empty()).collect()
    };
    let errors = lines(stderr);
    let lines = if errors.is_empty() { lines(stdout) } else { errors };
    lines[lines.len().saturating_sub(LINES)..].join("\n")
}

/// `line` without its terminal color codes (`ESC [ … letter`).
fn without_colors(line: &str) -> String {
    let mut parts = line.split("\x1b[");
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |out, part| {
        out + part.trim_start_matches(|c: char| !c.is_ascii_alphabetic()).get(1..).unwrap_or("")
    })
}

pub fn needs_linger(stdout: &str) -> bool {
    stdout.lines().any(|line| line.trim() == LINGER_NEEDED)
}

/// Both known hosts files. ssh's own tokenizer splits the option on spaces, so each path is quoted.
fn host_key_options(known_hosts: &[&Path]) -> [String; 4] {
    let files: Vec<String> = known_hosts.iter().map(|f| format!("\"{}\"", f.display())).collect();
    ["-o".into(), format!("UserKnownHostsFile={}", files.join(" ")), "-o".into(), "StrictHostKeyChecking=yes".into()]
}

/// Best first; the second is all that OpenSSH 8.5 to 9.8 has.
const PQ_KEX: [&str; 2] = ["mlkem768x25519-sha256", "sntrup761x25519-sha512@openssh.com"];

/// `KexAlgorithms` with the post-quantum exchanges this ssh has (`ssh -Q kex`) first, then the list `ssh -G` resolved,
/// whole: the option replaces the config's own. `None` when this ssh has none.
pub fn kex_algorithms(supported: &str, resolved: Option<&str>) -> Option<String> {
    let first: Vec<&str> = PQ_KEX.into_iter().filter(|k| supported.lines().any(|l| l.trim() == *k)).collect();
    if first.is_empty() {
        return None;
    }
    let Some(resolved) = resolved else { return Some(format!("^{}", first.join(","))) };
    let rest = resolved.split(',').filter(|k| !first.contains(k));
    Some(first.iter().copied().chain(rest).collect::<Vec<_>>().join(","))
}

/// How to reach one computer: its profile, the key exchange and the known hosts files every sign-in uses.
pub struct Target<'a> {
    pub profile: &'a Profile,
    pub kex: Option<String>,
    pub known_hosts: [&'a Path; 2],
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|&a| a.to_owned()).collect()
}

impl Target<'_> {
    /// Host key checks, port, key and user, then the destination.
    fn finish(&self, mut args: Vec<String>) -> Vec<String> {
        args.extend(self.kex.iter().flat_map(|kex| ["-o".to_owned(), format!("KexAlgorithms={kex}")]));
        args.extend(host_key_options(&self.known_hosts));
        if let Some(port) = self.profile.port {
            args.extend(["-p".to_owned(), port.to_string()]);
        }
        if let Some(file) = &self.profile.identity_file {
            args.extend(["-i".to_owned(), file.display().to_string()]);
        }
        if let Some(user) = &self.profile.user {
            args.extend(["-l".to_owned(), user.clone()]);
        }
        args.extend(["--".to_owned(), self.profile.host.clone()]);
        args
    }

    fn command(&self, command: String) -> Vec<String> {
        let mut args = self.finish(strings(&[
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
        ]));
        args.push(command);
        args
    }

    pub fn probe(&self) -> Vec<String> {
        self.command(PROBE.to_owned())
    }

    pub fn info(&self, dev: bool, shell: RemoteShell) -> Vec<String> {
        self.command(info_command(self.profile.remote_port, dev, shell))
    }

    /// The scripts hold no single quote, so `sh -lc '…'` carries them as they are.
    pub fn install(&self, step: InstallStep) -> Vec<String> {
        self.command(format!("sh -lc '{}'", step.script(self.profile.remote_port)))
    }

    /// `-S none`: a shared master would own the listener, and this app must own it to check it and to close it.
    pub fn tunnel(&self, local_port: u16) -> Vec<String> {
        let mut args = strings(&[
            "-N",
            "-T",
            "-S",
            "none",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "BatchMode=yes",
        ]);
        args.extend(["-L".to_owned(), format!("127.0.0.1:{local_port}:127.0.0.1:{}", self.profile.remote_port)]);
        self.finish(args)
    }
}

/// `ssh -G`: what the user's config makes of the profile.
pub fn resolve(profile: &Profile) -> Vec<String> {
    let mut args = strings(&["-G"]);
    if let Some(port) = profile.port {
        args.extend(["-p".to_owned(), port.to_string()]);
    }
    if let Some(user) = &profile.user {
        args.extend(["-l".to_owned(), user.clone()]);
    }
    args.extend(["--".to_owned(), profile.host.clone()]);
    args
}

pub fn keyscan(resolved: &Resolved) -> Vec<String> {
    let mut args = strings(&["-T", "5", "-p"]);
    args.extend([resolved.port.to_string(), "--".to_owned(), resolved.hostname.clone()]);
    args
}

/// `pkill -f`'s pattern for tunnels that use `known_hosts`: this app's own, never another program's.
pub fn orphans(ssh: &Path, known_hosts: &Path) -> String {
    let escape = |text: String| {
        text.chars().fold(String::new(), |mut out, c| {
            if ".*+?^${}()|[]\\".contains(c) {
                out.push('\\');
            }
            out.push(c);
            out
        })
    };
    format!("^{} -N .*{}", escape(ssh.display().to_string()), escape(known_hosts.display().to_string()))
}
