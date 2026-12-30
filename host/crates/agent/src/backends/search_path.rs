//! Where harness CLIs are looked up: the login shell's PATH plus the usual install dirs.

use crate::LockExt;
use crate::node;
use crate::shell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static SEARCH_PATH: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// `…/v22.1.0` → `[22, 1, 0]` (unparseable parts count as 0).
fn node_version(dir: &Path) -> Vec<u32> {
    dir.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect())
        .unwrap_or_default()
}

fn well_known_dirs() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    well_known_dirs_for(&home, dirs::data_local_dir().as_deref())
}

fn well_known_dirs_for(home: &Path, data_local: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        ["/opt/homebrew/bin", "/usr/local/bin", "/home/linuxbrew/.linuxbrew/bin", "/usr/bin", "/bin"]
            .iter()
            .map(PathBuf::from)
            .collect();
    if cfg!(windows) {
        // Global npm CLIs (%APPDATA%\npm), and Node itself.
        dirs.extend(dirs::data_dir().map(|d| d.join("npm")));
        dirs.extend(std::env::var_os("ProgramFiles").map(|d| PathBuf::from(d).join("nodejs")));
        // oh-my-pi's binary install (%LOCALAPPDATA%\omp); a Bun install lands in ~/.bun/bin below.
        dirs.extend(data_local.map(|d| d.join("omp")));
        // Hermes Agent's Windows launchers, including older source installs.
        dirs.extend(data_local.map(|d| d.join("hermes").join("bin")));
        dirs.extend(data_local.map(|d| d.join("hermes").join("hermes-agent").join(".hermes").join("bin")));
    }
    for rel in [
        // Hermes Agent's Unix installer also puts its launcher here.
        ".local/bin",
        ".bun/bin",
        ".cargo/bin",
        ".volta/bin",
        ".asdf/shims",
        ".local/share/mise/shims",
        ".fnm/aliases/default/bin",
        ".local/share/pnpm",
        "Library/pnpm",
        ".npm-global/bin",
        ".opencode/bin",
        // MiniMax Code's installer.
        ".minimax-code/bin",
        ".deno/bin",
        "go/bin",
    ] {
        dirs.push(home.join(rel));
    }
    // Every nvm-installed node, newest first (global npm CLIs live next to node).
    if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
        let mut versions: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        // Numeric, not lexicographic: v22.1.0 is newer than v9.11.2.
        versions.sort_by_key(|p| std::cmp::Reverse(node_version(p)));
        dirs.extend(versions.into_iter().map(|p| p.join("bin")));
    }
    dirs
}

/// Folders put ahead of the login shell's PATH: CLIs that must win over another of the same name.
pub(crate) const PATH_FIRST_VAR: &str = "CODYNC_PATH_FIRST";

/// Whether [`hydrate_path`] read the login shell's PATH.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginPath {
    /// Read; its folders lead the search path.
    Read,
    /// The login shell failed or timed out: only the host's own PATH and the usual folders are searched.
    Unreadable,
}

/// Re-detects the search path and exports it as this process's PATH, so every
/// agent we spawn (and the `npx`/`node` they need) resolves the same way. The login shell's folders
/// come first, in its order, as in a fresh terminal: a service manager's start PATH (launchd's
/// `/usr/bin:/bin:…`) would otherwise put Apple's `java`/`python3` stubs ahead of the user's own.
/// The login shell's other variables reach an agent only when the user imports them into a login profile.
pub fn hydrate_path() -> LoginPath {
    let first = std::env::var(PATH_FIRST_VAR).unwrap_or_default();
    let current = std::env::var("PATH").unwrap_or_default();
    let login = shell::user_path();
    let state = if login.is_some() { LoginPath::Read } else { LoginPath::Unreadable };
    let path =
        search_dirs(&first, login.as_deref().unwrap_or_default(), &current, well_known_dirs(), node::search_dirs());
    if let Ok(joined) = std::env::join_paths(&path) {
        // SAFETY: called at startup and from the single refresh command, before/between spawns.
        unsafe { std::env::set_var("PATH", joined) };
    }
    *SEARCH_PATH.locked() = path;
    super::antigravity::clear_cache();
    state
}

/// The search path: [`PATH_FIRST_VAR`]'s folders, the login shell's PATH, then the host's own, then the usual
/// install folders (existing ones only), then Codync's Node; each folder once.
fn search_dirs(
    first: &str,
    login: &str,
    current: &str,
    well_known: Vec<PathBuf>,
    node: impl IntoIterator<Item = PathBuf>,
) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut path: Vec<PathBuf> = vec![];
    let given = std::env::split_paths(first).chain(std::env::split_paths(login)).chain(std::env::split_paths(current));
    for p in given.chain(well_known) {
        if p.as_os_str().is_empty() || !p.is_dir() {
            continue;
        }
        if seen.insert(p.clone()) {
            path.push(p);
        }
    }
    // Codync's Node last, so the computer's own comes first; listed even before it exists, so
    // adding it (a separate `maneki-host node` process) counts without another refresh.
    for p in node {
        if seen.insert(p.clone()) {
            path.push(p);
        }
    }
    path
}

pub fn which(bin: &str) -> Option<PathBuf> {
    let dirs = {
        let cached = SEARCH_PATH.locked();
        if cached.is_empty() {
            std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default()
        } else {
            cached.clone()
        }
    };
    dirs.into_iter().flat_map(|d| executable_names(bin).map(move |name| d.join(name))).find(|p| is_executable(p))
}

/// `bin` on an explicit `PATH`-style search list.
pub fn which_in(bin: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .flat_map(|d| executable_names(bin).map(move |name| d.join(name)))
        .find(|p| is_executable(p))
}

/// What `bin` can be called on disk: Windows adds the extensions it runs.
fn executable_names(bin: &str) -> impl Iterator<Item = String> + '_ {
    let extensions: &[&str] =
        if cfg!(windows) && Path::new(bin).extension().is_none() { &[".exe", ".cmd", ".bat"] } else { &[""] };
    extensions.iter().map(move |e| format!("{bin}{e}"))
}

pub(super) fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

pub fn on_path(bin: &str) -> bool {
    which(bin).is_some()
}
