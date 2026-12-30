//! Reading what ssh's tools and the other computer's host printed.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;

/// The far side rejected our key. ssh never prompts here, so a password or passphrase can't help.
pub fn auth_refused(stderr: &str) -> bool {
    stderr.contains("Permission denied") || stderr.contains("Too many authentication failures")
}

/// What `ssh -G` resolved the destination to.
#[derive(Debug, PartialEq)]
pub struct Resolved {
    pub hostname: String,
    pub port: u16,
    host_key_alias: Option<String>,
    pub uses_proxy: bool,
    pub kex_algorithms: Option<String>,
}

impl Resolved {
    /// The first value of each key counts, as for ssh.
    pub fn parse(text: &str) -> Option<Self> {
        let value = |wanted: &str| {
            text.lines()
                .filter_map(|line| line.split_once(' '))
                .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
                .map(|(_, value)| value.trim().to_owned())
                .filter(|value| !value.is_empty() && value != "none")
        };
        Some(Self {
            hostname: value("hostname")?,
            port: value("port")?.parse().ok()?,
            host_key_alias: value("hostkeyalias"),
            uses_proxy: value("proxyjump").or_else(|| value("proxycommand")).is_some(),
            kex_algorithms: value("kexalgorithms"),
        })
    }

    /// The name ssh looks up in `known_hosts`.
    pub fn known_hosts_name(&self) -> String {
        let name = self.host_key_alias.as_ref().unwrap_or(&self.hostname);
        if self.port == 22 { name.clone() } else { format!("[{name}]:{}", self.port) }
    }
}

/// `type key` of each host key line (`known_hosts` or `ssh-keyscan`). Comments and revoked keys are skipped, and
/// certificate authorities unless asked for: a scan never returns one, so they can't be compared with it.
pub fn host_keys(text: &str, authorities: bool) -> BTreeSet<String> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().peekable();
            let first = *fields.peek()?;
            if first.starts_with('#') || first.starts_with('@') && !(authorities && first == "@cert-authority") {
                return None;
            }
            if first.starts_with('@') {
                fields.next();
            }
            fields.next()?;
            Some(format!("{} {}", fields.next()?, fields.next()?))
        })
        .collect()
}

/// A computer's identity as `codync-host info --json` prints it.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub name: String,
    pub computer_id: String,
    pub sign_key: String,
    pub token: String,
    pub running: bool,
}

impl Info {
    /// A computer id is the first 16 bytes of the SHA-256 of its signing key.
    pub fn is_consistent(&self) -> bool {
        URL_SAFE_NO_PAD
            .decode(&self.sign_key)
            .is_ok_and(|key| key.len() == 32 && URL_SAFE_NO_PAD.encode(&Sha256::digest(&key)[..16]) == self.computer_id)
    }
}

/// What the `info` run said, ssh's own failure (255) aside. A computer that had the host before never reads as one
/// without it: a host missing there is on its way back (an update replaces it), so it is tried again.
pub enum InfoReply {
    Info(Info),
    Unreachable,
    HostMissing,
    NotInstalled,
    NoIdentity,
}

pub fn read_info(status: Option<i32>, stdout: &str, remembered: bool) -> InfoReply {
    match status {
        None => return InfoReply::Unreachable,
        Some(127) => {}
        Some(_) => {
            if let Ok(info) = serde_json::from_str(stdout) {
                return InfoReply::Info(info);
            }
        }
    }
    match status {
        _ if remembered => InfoReply::HostMissing,
        Some(0 | 127) => InfoReply::NotInstalled,
        _ => InfoReply::NoIdentity,
    }
}
