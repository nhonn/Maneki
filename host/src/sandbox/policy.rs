//! The policy a sandboxed agent runs under: for a plan thread or a side question nothing of the user's writable, for
//! an outside app's thread its own folder; the agent's own footprint (`maneki_agent::footprint`), and Codync's lock and
//! hide lists.

use super::Profile;
use crate::store::BotConfig;
use maneki_agent::footprint;
use maneki_sandbox::{EnvFilter, Network, Policy};
use std::path::{Path, PathBuf};

/// Container daemons' sockets: reaching one runs anything as the daemon (root), outside the sandbox. Hiding them
/// keeps them out of reach on macOS and with bubblewrap; Landlock can't (`maneki_sandbox` says so). Unix only: Docker on
/// Windows listens on a named pipe, which MXC doesn't limit by path.
#[cfg(unix)]
const DAEMON_SOCKETS: &[&str] =
    &["/var/run/docker.sock", "/run/docker.sock", "/run/containerd/containerd.sock", "/run/podman/podman.sock"];

/// The same under the home.
const HOME_DAEMON_SOCKETS: &[&str] = &[".colima", ".orbstack/run", ".lima"];

/// Credentials no sandboxed agent reads, under the home.
const CREDENTIALS: &[&str] = &[
    ".ssh",
    ".aws",
    ".azure",
    ".config/gcloud",
    ".kube",
    ".docker",
    ".config/gh",
    ".config/hub",
    ".netrc",
    ".git-credentials",
    ".gnupg",
    ".npmrc",
    ".pypirc",
    ".cargo/credentials.toml",
    ".terraform.d",
    ".config/op",
    ".password-store",
    // Browsers: sessions and saved passwords.
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Firefox",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/Arc",
    "Library/Cookies",
    "Library/Safari",
    ".config/google-chrome",
    ".config/chromium",
    ".config/BraveSoftware",
    ".mozilla",
    "AppData/Local/Google/Chrome/User Data",
    "AppData/Local/Microsoft/Edge/User Data",
    "AppData/Local/BraveSoftware",
    "AppData/Roaming/Mozilla/Firefox",
    // Windows' GitHub CLI.
    "AppData/Roaming/GitHub CLI",
];

/// Shell startup files, under the home: hidden, not only locked. They often hold API keys in plain text (a security
/// audit found one in `~/.zshrc`), and the agent never needs them to start: the host reads the login shell's `PATH`
/// outside the sandbox (`maneki_agent::backends::hydrate_path`) and every agent inherits it, and an agent's sign-in is
/// in its launch environment. A shell that can't read one starts without it: zsh silently, bash with one line
/// ("Operation not permitted" under Seatbelt, "Permission denied" under Landlock), PowerShell without its profile;
/// bubblewrap shows it empty. Measured with `zsh -lic` and `bash -lic`: the user's tools resolve the same. A hidden
/// path can't be written either, so they stay as locked as before. What the agent loses: the user's aliases and
/// functions, and variables only an rc file sets.
const SHELL_RC: &[&str] = &[
    ".zshrc",
    ".zprofile",
    ".zshenv",
    ".zlogin",
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".profile",
    ".config/fish",
    // Where zsh users usually point `ZDOTDIR` (XDG): a host started by the service manager doesn't see a `ZDOTDIR` an
    // rc file sets, so this one is hidden whatever the host's environment says.
    ".config/zsh",
    // PowerShell's profiles (`$PROFILE`): the files only, its modules stay readable.
    "Documents/PowerShell/profile.ps1",
    "Documents/PowerShell/Microsoft.PowerShell_profile.ps1",
    "Documents/WindowsPowerShell/profile.ps1",
    "Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1",
];

/// What no sandboxed agent, and no other computer's bot (`remote_work::paths`), may read under `home`: the
/// credentials and the shell startup files.
pub(crate) fn private_paths(home: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = CREDENTIALS.iter().map(|p| home.join(p)).collect();
    paths.extend(shell_rc(home, dirs::document_dir(), std::env::var_os("ZDOTDIR")));
    paths
}

/// Where `SHELL_RC` is: under `home`, PowerShell's profiles also under the real Documents folder `documents` (`OneDrive`
/// can move it out of the home), zsh's files also under `zdotdir` (`ZDOTDIR`) when set.
fn shell_rc(home: &Path, documents: Option<PathBuf>, zdotdir: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = SHELL_RC.iter().map(|p| home.join(p)).collect();
    if let Some(documents) = documents {
        files.extend(SHELL_RC.iter().filter_map(|p| p.strip_prefix("Documents/")).map(|p| documents.join(p)));
    }
    if let Some(zdotdir) = zdotdir.map(PathBuf::from).filter(|dir| dir.is_absolute()) {
        files.extend(SHELL_RC.iter().filter(|p| p.starts_with(".z")).map(|p| zdotdir.join(p)));
    }
    files.sort();
    files.dedup();
    files
}

/// The user's runtime folders, hidden whole: their sockets are the session's services (its bus, keyrings, agents,
/// container daemons), which no sandboxed agent needs. `XDG_RUNTIME_DIR`, and on Linux `/run/user/<uid>` where a
/// service manager left it unset; only those that exist, since bubblewrap covers a missing one's parent (`/run`, with
/// the resolver's files).
pub(crate) fn runtime_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).into_iter().collect();
    #[cfg(target_os = "linux")]
    {
        let run = user_run_dir();
        if !dirs.contains(&run) {
            dirs.push(run);
        }
    }
    dirs.retain(|dir| dir.is_dir());
    dirs
}

/// `/run/user/<uid>`: where the service manager puts this user's runtime folder.
#[cfg(target_os = "linux")]
fn user_run_dir() -> PathBuf {
    // SAFETY: getuid only reads this process's user.
    PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }))
}

/// In `.ssh`: what `ssh` and `git` read to check a host, never a key.
const SSH_READABLE: &[&str] = &[".ssh/known_hosts", ".ssh/config"];

/// In Codync's data folder: what an agent's process runs or reads (Codync's Node, the agents it installed, its
/// shims and skills, `/side`'s folder). The token, the database and other bots' folders stay hidden.
const DATA_READABLE: &[&str] = &["agents", "node", "opencode", "shims", "skills", "pi", "background"];

/// The policy `cfg`'s agent runs under with `profile`, started with launch environment `env` (the variables Codync
/// sets for it, which are kept even when they look like secrets: they are its sign-in). Read only but for the agent's
/// own state, and for an outside app's thread its folder (with what runs later locked in it).
/// `original`: the user's folder a throwaway copy was made from, hidden: the agent works on the copy, and the
/// original is in a temporary folder the sandbox leaves writable. `folders`: what a bot's Sandbox setting lets it
/// change ([`Profile::Bot`]).
pub(crate) fn build(
    profile: Profile,
    cfg: &BotConfig,
    env: &[(String, String)],
    original: Option<&Path>,
    folders: &[PathBuf],
) -> Policy {
    let data = crate::service::data_dir();
    let home = dirs::home_dir().unwrap_or_default();
    let agent = footprint::footprint(&cfg.backend, env);
    let mut policy = Policy::read_only();
    policy.network = Network::On;
    policy.keyring = agent.keyring;
    policy.env = EnvFilter::secrets()
        .keeping(env.iter().map(|(k, _)| k.clone()))
        .keeping(agent.sign_in.iter().map(|name| (*name).to_owned()));

    policy.writable.extend(writable_roots(&cfg.backend, env));
    policy.locked.extend(agent.locked);
    // A shell rc file is hidden instead (`SHELL_RC`).
    policy.locked.extend(footprint::HOME_LOCKED.iter().filter(|p| !SHELL_RC.contains(p)).map(|p| home.join(p)));

    policy.hidden.push(data.clone());
    policy.hidden.extend(original.map(Path::to_path_buf));
    policy.hidden.extend(CREDENTIALS.iter().map(|p| home.join(p)));
    policy.hidden.extend(shell_rc(&home, dirs::document_dir(), std::env::var_os("ZDOTDIR")));
    // Other agents' logins: a plan thread on one agent never reads another's.
    policy.hidden.extend(footprint::others_credentials(&cfg.backend, &agent.state));
    #[cfg(unix)]
    policy.hidden.extend(DAEMON_SOCKETS.iter().map(PathBuf::from));
    policy.hidden.extend(HOME_DAEMON_SOCKETS.iter().map(|p| home.join(p)));
    policy.hidden.extend(runtime_dirs());
    policy.readable.extend(SSH_READABLE.iter().map(|p| home.join(p)));
    policy.readable.extend(DATA_READABLE.iter().map(|p| data.join(p)));
    if let Ok(exe) = std::env::current_exe() {
        policy.readable.push(exe);
    }
    // A plan thread reads its bot's memory and its own folder (a thread's worktree is in the data folder).
    policy.readable.push(PathBuf::from(&cfg.cwd));
    policy.readable.push(data.join("bots").join(cfg.owner()));
    // The files sent to this thread, not another's.
    policy.readable.push(crate::chat::uploads::data_root(&cfg.id));
    policy.readable.push(crate::chat::memory::files::folder(crate::chat::memory::organization_layer(cfg).key()));
    let cwd = PathBuf::from(&cfg.cwd);
    policy.readable.extend(git_dir(&cwd));
    match profile {
        Profile::AppThread => open_folder(&mut policy, cwd),
        Profile::Bot => {
            policy.readable.extend(folders.iter().cloned());
            for folder in folders {
                open_folder(&mut policy, folder.clone());
            }
            lock_missing(&mut policy);
        }
        Profile::Off | Profile::PlanReadOnly | Profile::SideReadOnly => {}
    }
    policy
}

/// Opens `folder` for writing in `policy`, and the `.git` its commits go to (a worktree's is a file, its common one
/// elsewhere); what git, editors and agents run from them stays locked, each submodule's hooks and config (`modules`)
/// too. A `.git` file (or none) names where its commits go: locked, so the next start reads the one git wrote.
fn open_folder(policy: &mut Policy, folder: PathBuf) {
    let dot_git = folder.join(".git");
    policy.locked.extend(footprint::project_locked(&folder).into_iter().filter(|p| !p.starts_with(&dot_git)));
    if !dot_git.is_dir() {
        policy.locked.push(dot_git);
    }
    if let Some(git) = git_dir(&folder) {
        policy.locked.extend(footprint::project_locked(&git));
        policy.locked.push(git.join("modules"));
        policy.writable.push(git);
    }
    policy.writable.push(folder);
}

/// A hidden path that doesn't exist, inside a folder the user opened (`PowerShell`'s profile in Documents), is locked
/// instead: nothing is there to read, the agent mustn't make it, and the Linux and Windows sandboxes would close the
/// folder above it.
pub(crate) fn lock_missing(policy: &mut Policy) {
    let open: Vec<PathBuf> = policy.writable.iter().map(|root| real(root)).collect();
    let missing = |path: &PathBuf| !path.exists() && open.iter().any(|root| real(path).starts_with(root));
    let locked: Vec<PathBuf> = policy.hidden.extract_if(.., |path| missing(path)).collect();
    policy.locked.extend(locked);
}

/// The policy a command of another computer's bot runs under here (`remote_work::shell`): the granted `folders` (and
/// the `.git` their commits go to) writable beside the temp folders, what git and editors run from them later locked,
/// Codync's data folder, the credentials, the shell startup files and the container sockets hidden; network on.
pub(crate) fn remote_shell(folders: &[PathBuf]) -> Policy {
    let data = crate::service::data_dir();
    let home = dirs::home_dir().unwrap_or_default();
    let mut policy = Policy::read_only();
    policy.network = Network::On;
    policy.env = EnvFilter::secrets();
    policy.hidden.push(data);
    policy.hidden.extend(private_paths(&home));
    #[cfg(unix)]
    policy.hidden.extend(DAEMON_SOCKETS.iter().map(PathBuf::from));
    policy.hidden.extend(HOME_DAEMON_SOCKETS.iter().map(|p| home.join(p)));
    policy.hidden.extend(runtime_dirs());
    policy.readable.extend(SSH_READABLE.iter().map(|p| home.join(p)));
    if let Ok(exe) = std::env::current_exe() {
        policy.readable.push(exe);
    }
    for folder in folders {
        let dot_git = folder.join(".git");
        policy.locked.extend(footprint::project_locked(folder).into_iter().filter(|p| !p.starts_with(&dot_git)));
        if let Some(git) = git_dir(folder) {
            policy.locked.extend(footprint::project_locked(&git));
            policy.locked.push(git.join("modules"));
            policy.writable.push(git);
        }
        policy.writable.push(folder.clone());
    }
    for folder in folders {
        // A config git can't read leaves its hooks and config locked whole.
        if lock_git(&mut policy, folder).is_err() {
            policy.locked.extend(["hooks", "config"].map(|p| folder.join(".git").join(p)));
        }
    }
    policy
}

/// Locks in `policy` what the git config of the repository at `cwd` names that git runs or reads later outside the
/// sandbox, where the agent could write it: its hooks folder (`core.hooksPath`, which may be any folder), the config
/// files it reads, the files they include and its worktree config (`super::git_config`). A hooks folder that holds a
/// writable root (`core.hooksPath = .`) gets each hook locked instead of the whole folder. A path git names through
/// a symlink is locked where the link is too (`Policy::locked`), so it can't be swapped for a folder of the agent's.
pub(crate) fn lock_git(policy: &mut Policy, cwd: &Path) -> Result<(), super::GitConfigUnread> {
    let named = super::git_config::named(cwd).map_err(super::GitConfigUnread)?;
    let roots: Vec<PathBuf> = policy.writable.iter().map(|root| real(root)).collect();
    let writable = |path: &Path| roots.iter().any(|root| path.starts_with(root));
    let mut locks = Vec::new();
    for hooks in named.hooks {
        let real_hooks = real(&hooks);
        if roots.iter().any(|root| root.starts_with(&real_hooks)) {
            locks
                .extend(super::git_config::HOOKS.iter().flat_map(|hook| hook_files(hook)).map(|name| hooks.join(name)));
        } else {
            locks.push(hooks);
        }
    }
    locks.extend(named.files);
    for path in locks {
        // Where it is, and where it is named (a symlink there, which `maneki_sandbox` locks as well).
        let named_at = path.parent().map(|above| real(above).join(path.file_name().unwrap_or_default()));
        if writable(&real(&path)) || named_at.is_some_and(|at| writable(&at)) {
            policy.locked.push(path);
        }
    }
    policy.locked.sort();
    policy.locked.dedup();
    Ok(())
}

/// How many of `paths` (locked paths put back) the git config of the repository at `cwd` names: inside its hooks
/// folder, or one of its config files. None when that config can't be read.
pub(crate) fn named_by_git(cwd: &Path, paths: &[PathBuf]) -> usize {
    let Ok(named) = super::git_config::named(cwd) else { return 0 };
    let hooks: Vec<PathBuf> = named.hooks.iter().map(|hooks| real(hooks)).collect();
    let files: Vec<PathBuf> = named.files.iter().map(|file| real(file)).collect();
    paths.iter().filter(|path| hooks.iter().any(|h| path.starts_with(h)) || files.contains(path)).count()
}

/// The files git may run for `hook`: Git for Windows also runs `<hook>.exe`.
fn hook_files(hook: &str) -> impl Iterator<Item = String> {
    std::iter::once(hook.to_owned()).chain(cfg!(windows).then(|| format!("{hook}.exe")))
}

/// `path` with links resolved as far as it exists, the rest appended as named.
pub(crate) fn real(path: &Path) -> PathBuf {
    for above in path.ancestors() {
        if let (Ok(found), Ok(rest)) = (above.canonicalize(), path.strip_prefix(above)) {
            return if rest.as_os_str().is_empty() { found } else { found.join(rest) };
        }
    }
    path.to_path_buf()
}

/// The folders agent `backend` may write under the plan sandbox, besides the temporary folders: its own state and the
/// sandbox's npm cache.
pub(crate) fn writable_roots(backend: &str, env: &[(String, String)]) -> Vec<PathBuf> {
    let mut roots = footprint::footprint(backend, env).state;
    roots.push(npm_cache());
    roots
}

/// The npm cache sandboxed agents use (`npm_config_cache`), so `npx` can start an MCP server or a bot's own command
/// inside (a registry agent's npm build is installed outside, and only read inside): never the user's `~/.npm`, where a
/// package planted from inside would run outside later.
pub(crate) fn npm_cache() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("maneki-sandbox-npm")
}

/// The git folder of the repository `dir` is in, where its commits, index and hooks go: the `.git` folder in `dir` or
/// the nearest folder above it that has one, or where that `.git` is a file (`gitdir: <dir>`) the folder it names: a
/// submodule's own (`<parent>/.git/modules/<name>`), or a worktree's common one (named by `<gitdir>/commondir`). A `.git`
/// file is written from inside `dir`: the folder it names counts only outside `dir` and where it names that file's
/// folder back (a worktree's `gitdir`, a submodule's `core.worktree`), else `None`.
fn git_dir(dir: &Path) -> Option<PathBuf> {
    let (top, dot_git) = dir.ancestors().map(|a| (a, a.join(".git"))).find(|(_, git)| git.exists())?;
    if dot_git.is_dir() {
        return dot_git.canonicalize().ok();
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir = top.join(text.strip_prefix("gitdir:")?.trim()).canonicalize().ok()?;
    let (top, dot_git) = (top.canonicalize().ok()?, dot_git.canonicalize().ok()?);
    if gitdir.starts_with(dir.canonicalize().ok()?) {
        return None;
    }
    let names = |file: &str, line: Option<&str>| {
        let text = std::fs::read_to_string(gitdir.join(file)).ok()?;
        let named = match line {
            None => text.trim(),
            Some(key) => text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('='))?.trim(),
        };
        gitdir.join(named).canonicalize().ok()
    };
    if gitdir.join("commondir").is_file() {
        (names("gitdir", None)? == dot_git).then_some(())?;
        // `commondir` is in the common folder an app's thread writes: it counts only where it names the folder that
        // holds this one (`<common>/worktrees/<name>`, as git writes it) and that is a git folder.
        let common = names("commondir", None)?;
        (gitdir.parent() == Some(&common.join("worktrees")) && common.join("HEAD").is_file()).then_some(common)
    } else {
        (names("config", Some("worktree"))? == top).then_some(gitdir.clone())
    }
}
