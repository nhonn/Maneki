//! This computer's ssh tools, and who owns a listening port.

use super::command;
use super::parse::Resolved;
use super::profile::Profile;
use crate::process::{Cancel, Output, run};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The system's own, by path: a `PATH` someone else changed never picks another ssh.
pub const SSH: &str = "/usr/bin/ssh";
const KEYGEN: &str = "/usr/bin/ssh-keygen";
const KEYSCAN: &str = "/usr/bin/ssh-keyscan";
const PKILL: &str = "/usr/bin/pkill";
const LSOF: [&str; 2] = ["/usr/sbin/lsof", "/usr/bin/lsof"];

const QUICK: Duration = Duration::from_secs(30);

pub fn are_missing() -> bool {
    [SSH, KEYGEN, KEYSCAN].iter().any(|tool| !Path::new(tool).exists())
}

pub fn ssh(args: &[String], timeout: Duration, cancel: &Cancel) -> Output {
    run(Path::new(SSH), args, None, timeout, cancel)
}

pub fn quick_ssh(args: &[String], cancel: &Cancel) -> Output {
    ssh(args, QUICK, cancel)
}

fn tool(program: &str, args: &[&str], input: Option<&str>, cancel: &Cancel) -> Output {
    let args: Vec<String> = args.iter().map(|&a| a.to_owned()).collect();
    run(Path::new(program), &args, input, QUICK, cancel)
}

/// What `ssh -G` makes of the profile, or what ssh said instead.
pub fn resolve(profile: &Profile, cancel: &Cancel) -> Result<Resolved, String> {
    let out = quick_ssh(&command::resolve(profile), cancel);
    if !out.succeeded() {
        return Err(out.last_line());
    }
    Resolved::parse(&out.stdout).ok_or_else(|| out.last_line())
}

/// Which key exchanges this ssh has.
pub fn supported_kex(cancel: &Cancel) -> Option<String> {
    let out = quick_ssh(&["-Q".to_owned(), "kex".to_owned()], cancel);
    out.succeeded().then_some(out.stdout)
}

/// The keys the computer presents, in `known_hosts` form, read before any sign-in.
pub fn scan(resolved: &Resolved, cancel: &Cancel) -> String {
    run(Path::new(KEYSCAN), &command::keyscan(resolved), None, QUICK, cancel).stdout
}

/// What the user compares; empty when ssh-keygen can't read the lines.
pub fn fingerprints(lines: &[String], cancel: &Cancel) -> Vec<String> {
    let out = tool(KEYGEN, &["-l", "-f", "-"], Some(&format!("{}\n", lines.join("\n"))), cancel);
    if out.succeeded() { out.stdout.lines().map(str::to_owned).collect() } else { Vec::new() }
}

/// The lines filed for `name` in one known hosts file; ssh-keygen finds hashed names too.
pub fn recorded(name: &str, file: &Path, cancel: &Cancel) -> String {
    if !file.exists() {
        return String::new();
    }
    let out = tool(KEYGEN, &["-F", name, "-f", &file.display().to_string()], None, cancel);
    if out.succeeded() { out.stdout } else { String::new() }
}

/// Tunnels an earlier copy of this app left when it crashed.
pub fn stop_orphans(known_hosts: &Path) {
    let pattern = command::orphans(Path::new(SSH), known_hosts);
    // 1: none matched.
    if !matches!(tool(PKILL, &["-f", "--", &pattern], None, &Cancel::default()).status, Some(0 | 1)) {
        eprintln!("could not look for leftover tunnels");
    }
}

/// Whether process `pid` is what listens on loopback `port`. The host's token goes to nothing else.
pub fn listens(pid: u32, port: u16, cancel: &Cancel) -> bool {
    if let Some(lsof) = LSOF.iter().find(|p| Path::new(p).exists()) {
        let (pid, address) = (pid.to_string(), format!("-iTCP@127.0.0.1:{port}"));
        let out = tool(lsof, &["-a", "-n", "-P", "-p", &pid, &address, "-sTCP:LISTEN", "-t"], None, cancel);
        return out.succeeded() && out.stdout.lines().any(|line| line.trim() == pid);
    }
    listens_by_proc(pid, port).unwrap_or(false)
}

/// Linux without lsof: the listener's socket is one of the process's open files.
fn listens_by_proc(pid: u32, port: u16) -> std::io::Result<bool> {
    let local = format!("0100007F:{port:04X}");
    let table = std::fs::read_to_string("/proc/net/tcp")?;
    let sockets: Vec<PathBuf> = table
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|f| f.len() > 9 && f[1] == local && f[3] == "0A")
        .map(|f| format!("socket:[{}]", f[9]).into())
        .collect();
    let open = std::fs::read_dir(format!("/proc/{pid}/fd"))?;
    Ok(open.filter_map(Result::ok).filter_map(|fd| std::fs::read_link(fd.path()).ok()).any(|f| sockets.contains(&f)))
}
