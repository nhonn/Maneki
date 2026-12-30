//! The saved SSH computers. Nothing secret: keys stay in ssh-agent or on disk.

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    /// A `~/.ssh/config` alias or a hostname.
    pub host: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub identity_file: Option<PathBuf>,
    /// The Codync host's port on that computer.
    pub remote_port: u16,
    /// Remembered after the first connection: a different computer behind the same address is refused.
    pub computer_id: Option<String>,
    pub name: String,
}

impl Profile {
    /// What to call it: the computer's own name once known.
    pub fn title(&self) -> &str {
        if self.name.is_empty() { &self.host } else { &self.name }
    }

    /// A reason it can't be used.
    pub fn problem(&self) -> Option<&'static str> {
        if !is_host(&self.host) {
            return Some("Use an SSH alias or a hostname: letters, digits, dots, dashes and underscores.");
        }
        if self.user.as_deref().is_some_and(|u| !is_user(u)) {
            return Some("That user name isn't valid.");
        }
        if self.port == Some(0) || self.remote_port == 0 {
            return Some("Ports are between 1 and 65535.");
        }
        if self.identity_file.as_ref().is_some_and(|f| !f.is_absolute() || !f.is_file()) {
            return Some("The key file doesn't exist. Give its whole path.");
        }
        None
    }
}

/// A name ssh takes as a destination without it reading as an option.
fn is_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_user(user: &str) -> bool {
    user.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && user.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Makes `dir`, readable by this user alone.
pub fn private_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).with_context(|| format!("make {}", dir.display()))
}

fn file(dir: &Path) -> PathBuf {
    dir.join("ssh-computers.json")
}

pub fn load(dir: &Path) -> Result<Vec<Profile>> {
    match fs::read(file(dir)) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("the saved SSH computers can't be read"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error).context("the saved SSH computers can't be read"),
    }
}

/// Written beside and renamed, so a crash leaves the old list whole.
pub fn save(dir: &Path, profiles: &[Profile]) -> Result<()> {
    private_dir(dir)?;
    let (path, new) = (file(dir), dir.join("ssh-computers.json.new"));
    let mut out = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new)?;
    out.write_all(&serde_json::to_vec_pretty(profiles)?)?;
    out.sync_all()?;
    fs::rename(new, path).context("save the SSH computers")
}

/// Adds keys the user compared to this app's own known hosts.
pub fn trust(known_hosts: &Path, lines: &[String]) -> Result<()> {
    if let Some(dir) = known_hosts.parent() {
        private_dir(dir)?;
    }
    let mut out = fs::OpenOptions::new().append(true).create(true).mode(0o600).open(known_hosts)?;
    out.write_all(format!("{}\n", lines.join("\n")).as_bytes()).context("save the host key")
}
