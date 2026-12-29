//! When an agent's saved sign-in on this computer last changed, so one done outside Codync is told from the one a
//! prompt was refused on (#1635). Never what is saved: the files' times and sizes, and the Keychain item's date.

use super::sign_in::agent_checks_off;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

/// How long the Keychain may take to answer.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// A login's saved sign-in as it was at one moment.
#[derive(Clone, Debug, Default)]
pub(super) struct LoginStamp {
    files: Vec<Option<(SystemTime, u64)>>,
    /// The Keychain item's date (`None`: no such item). Unset: not read, or not yet.
    keychain: Arc<OnceLock<Option<String>>>,
}

impl LoginStamp {
    /// Agent `id`'s own login now, started with `env`. A login profile (any other id) has none: nobody signs one in
    /// outside Codync.
    pub(super) async fn read(id: &str, env: &[(String, String)]) -> Self {
        let stamp = Self::of_files(&files_of(id, env));
        if let Some(service) = keychain_service(id, env) {
            date_keychain(service, stamp.keychain.clone()).await;
        }
        stamp
    }

    /// [`Self::read`] for a caller that can't wait: the Keychain's date follows.
    pub(super) fn start(id: &str, env: &[(String, String)]) -> Self {
        let stamp = Self::of_files(&files_of(id, env));
        if let Some(service) = keychain_service(id, env) {
            tokio::spawn(date_keychain(service, stamp.keychain.clone()));
        }
        stamp
    }

    pub(super) fn of_files(files: &[PathBuf]) -> Self {
        let time = |file: &PathBuf| {
            let meta = std::fs::metadata(file).ok()?;
            Some((meta.modified().ok()?, meta.len()))
        };
        Self { files: files.iter().map(time).collect(), keychain: Arc::default() }
    }

    /// Whether somebody signed in, out or renewed the login between the two. A Keychain that didn't answer tells
    /// nothing.
    pub(super) fn differs_from(&self, other: &Self) -> bool {
        let dates = self.keychain.get().zip(other.keychain.get());
        self.files != other.files || dates.is_some_and(|(a, b)| a != b)
    }
}

fn files_of(id: &str, env: &[(String, String)]) -> Vec<PathBuf> {
    if agent_checks_off() { Vec::new() } else { crate::footprint::credentials_of(id, env) }
}

/// The Keychain item Claude Code keeps its login in on a Mac.
fn keychain_service(id: &str, env: &[(String, String)]) -> Option<String> {
    let reads = cfg!(target_os = "macos") && id == "claude" && !agent_checks_off();
    reads.then(|| claude_item(crate::user_config::var(env, "CLAUDE_CONFIG_DIR")))
}

/// Its item's name: a config folder of its own has one named after the folder's path.
fn claude_item(folder: Option<PathBuf>) -> String {
    use sha2::{Digest, Sha256};
    let Some(folder) = folder else { return "Claude Code-credentials".into() };
    let hash = Sha256::digest(folder.to_string_lossy().as_bytes());
    format!("Claude Code-credentials-{:08x}", u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]))
}

/// Fills `date` with the last change of Keychain item `service`. Asking for an item's attributes alone never reads the
/// secret, so macOS asks the user nothing.
async fn date_keychain(service: String, date: Arc<OnceLock<Option<String>>>) {
    /// `security`'s exit code for an item that isn't there.
    const NOT_FOUND: i32 = 44;
    let mut command = tokio::process::Command::new("/usr/bin/security");
    command.args(["find-generic-password", "-s", &service]).stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(KEYCHAIN_TIMEOUT, command.output()).await {
        Ok(Ok(out)) if out.status.success() || out.status.code() == Some(NOT_FOUND) => {
            date.get_or_init(|| modified(&String::from_utf8_lossy(&out.stdout)));
        }
        Ok(Ok(out)) => tracing::warn!(status = %out.status, "the Keychain didn't date Claude Code's login"),
        Ok(Err(e)) => tracing::warn!(error = format!("{e:#}"), "couldn't ask the Keychain about Claude Code's login"),
        Err(_) => tracing::warn!("the Keychain took too long to date Claude Code's login"),
    }
}

/// The modification date in what `security find-generic-password` prints.
fn modified(attributes: &str) -> Option<String> {
    attributes.lines().map(str::trim).find(|line| line.starts_with("\"mdat\"")).map(str::to_owned)
}
