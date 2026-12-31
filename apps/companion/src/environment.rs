//! Which Codync this build manages: the production host, or the isolated Codync Dev one. `MANEKI_ENV=main` at build
//! time makes a production build, as for the host itself.

use std::path::PathBuf;

pub const DEV: bool = match option_env!("MANEKI_ENV") {
    Some(value) => !matches!(value.as_bytes(), b"main"),
    None => true,
};

pub const NAME: &str = if DEV { "Maneki Dev" } else { "Maneki" };
pub const APP_ID: &str = if DEV { "com.nhonn.Maneki.dev.companion" } else { "com.nhonn.Maneki.companion" };
const DEFAULT_PORT: u16 = if DEV { 19233 } else { 19232 };
/// Where a remote computer keeps this environment's host data, under its home folder.
pub const REMOTE_FOLDER: &str = if DEV { ".maneki-dev" } else { ".maneki" };

/// The host's port here; `MANEKI_PORT` points at a development host started by hand.
pub fn port() -> u16 {
    std::env::var("MANEKI_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}

/// The web app this build opens computers in; `MANEKI_WEB_URL` points at one served from this computer.
pub fn web_url() -> String {
    std::env::var("MANEKI_WEB_URL").unwrap_or_else(|_| {
        if DEV { "https://dev-app.codync.dev".to_owned() } else { "https://app.codync.dev".to_owned() }
    })
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

/// The host's data folder.
pub fn host_dir() -> PathBuf {
    std::env::var_os("MANEKI_HOME").map_or_else(|| home().join(REMOTE_FOLDER), PathBuf::from)
}

/// This app's own files. Not the host's folder itself: its known hosts file marks which tunnels are this app's.
pub fn data_dir() -> PathBuf {
    host_dir().join("companion")
}
