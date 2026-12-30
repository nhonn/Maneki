//! Which Codync this build manages: the production host, or the isolated Codync Dev one. `CODYNC_ENV=main` at build
//! time makes a production build, as for the host itself.

use std::path::PathBuf;

pub const DEV: bool = match option_env!("CODYNC_ENV") {
    Some(value) => !matches!(value.as_bytes(), b"main"),
    None => true,
};

pub const NAME: &str = if DEV { "Codync Dev" } else { "Codync" };
pub const APP_ID: &str = if DEV { "com.pokai.Codync.dev.companion" } else { "com.pokai.Codync.companion" };
const DEFAULT_PORT: u16 = if DEV { 19223 } else { 19222 };
/// Where a remote computer keeps this environment's host data, under its home folder.
pub const REMOTE_FOLDER: &str = if DEV { ".maneki-dev" } else { ".codync" };

/// The host's port here; `CODYNC_PORT` points at a development host started by hand.
pub fn port() -> u16 {
    std::env::var("CODYNC_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}

/// The web app this build opens computers in; `CODYNC_WEB_URL` points at one served from this computer.
pub fn web_url() -> String {
    std::env::var("CODYNC_WEB_URL").unwrap_or_else(|_| {
        if DEV { "https://dev-app.codync.dev".to_owned() } else { "https://app.codync.dev".to_owned() }
    })
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

/// The host's data folder.
pub fn host_dir() -> PathBuf {
    std::env::var_os("CODYNC_HOME").map_or_else(|| home().join(REMOTE_FOLDER), PathBuf::from)
}

/// This app's own files. Not the host's folder itself: its known hosts file marks which tunnels are this app's.
pub fn data_dir() -> PathBuf {
    host_dir().join("companion")
}
