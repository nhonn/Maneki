//! This computer's own host: where its binary is, whether it runs, and installing it.

use crate::environment::{DEV, home, port};
use crate::process::{Cancel, Output, run};
use crate::ssh::attach::{InstallStep, needs_linger};
use crate::ssh::{INSTALL_LIMIT, Info, install_output};
use std::path::{Path, PathBuf};
use std::time::Duration;

const BINARY: &str = if DEV { "maneki-dev-host" } else { "maneki-host" };
const MAC_APP: &str = if DEV {
    "/Applications/Codync Dev.app/Contents/Resources/maneki-host"
} else {
    "/Applications/Codync.app/Contents/Resources/maneki-host"
};

/// `CODYNC_HOST_BIN`, one shipped beside this app, then where the installers put it.
fn binary() -> Option<PathBuf> {
    if let Some(chosen) = std::env::var_os("CODYNC_HOST_BIN") {
        return Some(chosen.into());
    }
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("maneki-host")));
    let folders = ["/opt/homebrew/bin", "/usr/local/bin", "/home/linuxbrew/.linuxbrew/bin"];
    beside
        .into_iter()
        .chain([home().join(".local/bin").join(BINARY)])
        .chain(folders.iter().map(|folder| Path::new(folder).join(BINARY)))
        .chain([PathBuf::from(MAC_APP)])
        .find(|path| path.is_file())
}

pub enum Here {
    Running(Info),
    /// Installed, but its service isn't running.
    Stopped,
    NotInstalled,
    Broken(String),
}

fn host_command(binary: &Path, args: &[&str], cancel: &Cancel) -> Output {
    let port = port().to_string();
    let args: Vec<String> = args.iter().copied().chain(["--port", &port]).map(str::to_owned).collect();
    run(binary, &args, None, Duration::from_mins(2), cancel)
}

pub fn look(cancel: &Cancel) -> Here {
    let Some(binary) = binary() else { return Here::NotInstalled };
    let out = host_command(&binary, &["info", "--json"], cancel);
    match serde_json::from_str::<Info>(&out.stdout) {
        Ok(info) if info.running => Here::Running(info),
        Ok(_) => Here::Stopped,
        Err(_) => Here::Broken(format!("maneki-host couldn't report its identity.\n{}", out.last_line())),
    }
}

/// Starts the installed host's service.
pub fn start(cancel: &Cancel) -> Result<(), String> {
    let binary = binary().ok_or("maneki-host isn't installed.")?;
    let out = host_command(&binary, &["install"], cancel);
    if out.succeeded() { Ok(()) } else { Err(install_output(&out.stdout, &out.stderr)) }
}

/// Installs the released host and its service; whether it needs the user's sudo to outlive a logout.
pub fn install(step: &dyn Fn(&str), cancel: &Cancel) -> Result<bool, String> {
    let mut linger = false;
    for part in InstallStep::ALL {
        step(part.title());
        let args = ["-lc".to_owned(), part.script(port())];
        let out = run(Path::new("/bin/sh"), &args, None, INSTALL_LIMIT, cancel);
        if !out.succeeded() {
            return Err(install_output(&out.stdout, &out.stderr));
        }
        linger |= needs_linger(&out.stdout);
    }
    Ok(linger)
}
