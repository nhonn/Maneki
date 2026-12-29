//! The files one Claude Code reads its long texts from (its prompt, settings and MCP servers), instead of taking them
//! as arguments: Windows refuses an argument with a line break to npm's `claude.cmd` and any command line past 32,767
//! characters (8,191 through `cmd`).
//!
//! Each start gets a folder of its own, readable by this user only, removed once its Claude Code ended. The adapter
//! holds a lock in it while it runs, so what one that crashed left is told apart and removed by [`sweep`].

use anyhow::{Context, Result, anyhow};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the folders go when the app names a place of its own (its sandbox hides the data folder from the agent and
/// opens this one).
pub const DIR_ENV: &str = "CODYNC_LAUNCH_DIR";

const LOCK: &str = "lock";

/// A folder this young may belong to a start that hasn't locked it yet.
const SETTLING: Duration = Duration::from_mins(1);

/// A text Claude Code reads from a file: the flag that takes the file, the file's name, what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileArg {
    pub flag: &'static str,
    pub name: &'static str,
    pub text: String,
}

/// In the app's data folder, where the folders go otherwise.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("launch")
}

/// The folder this adapter's starts get theirs in.
pub(super) fn dir() -> PathBuf {
    std::env::var_os(DIR_ENV).map_or_else(|| root(&crate::setup::get().data_dir), PathBuf::from)
}

/// One start's files, removed when dropped.
#[derive(Debug)]
pub struct Files {
    dir: PathBuf,
    /// Held while Claude Code may read them.
    lock: Option<File>,
}

impl Files {
    /// Writes `files` in a new folder under `root` for a start of `session`, and the arguments that name them.
    pub fn write(root: &Path, session: &str, files: &[FileArg]) -> Result<(Self, Vec<String>)> {
        sweep(root);
        let mut made = Self { dir: new_folder(root, session)?, lock: None };
        let lock = create_private(&made.dir.join(LOCK))?;
        lock.try_lock().context("locking Claude Code's files")?;
        made.lock = Some(lock);
        let mut args = Vec::with_capacity(files.len() * 2);
        for file in files {
            let path = made.dir.join(file.name);
            create_private(&path)?.write_all(file.text.as_bytes()).with_context(|| format!("writing {}", file.name))?;
            let path = path.into_os_string().into_string().map_err(|_| anyhow!("the data folder's name isn't text"))?;
            args.extend([file.flag.to_owned(), path]);
        }
        Ok((made, args))
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        // Windows keeps a folder with an open file. Elsewhere the lock goes last, so the session's next start can't have
        // made its folder of the same name before this one is gone.
        #[cfg(windows)]
        drop(self.lock.take());
        if let Err(error) = std::fs::remove_dir_all(&self.dir) {
            // `sweep` tries again.
            tracing::debug!(target: "agent", error = format!("{error:#}"), "couldn't remove Claude Code's launch files");
        }
    }
}

/// [`sweep`] of `root` and of the folders in it that the app gave its sandboxed agents ([`DIR_ENV`]), which stay: they
/// go with their bot.
pub fn sweep_all(root: &Path) {
    sweep(root);
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for dir in entries.flatten().map(|entry| entry.path()) {
        if !is_start(&dir) && age(&dir).is_some() {
            sweep(&dir);
        }
    }
}

/// Removes from `root` the folders of starts whose adapter is gone without removing them (it crashed or was killed), and
/// touches nothing else there.
fn sweep(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for dir in entries.flatten().map(|entry| entry.path()) {
        if !is_start(&dir) || age(&dir).is_none_or(|age| age <= SETTLING) {
            continue;
        }
        let removed = if std::fs::symlink_metadata(dir.join(LOCK)).is_err() {
            // It died before it wrote anything.
            std::fs::remove_dir(&dir)
        } else {
            let Some(lock) = left_behind(&dir) else { continue };
            #[cfg(windows)]
            drop(lock);
            #[cfg(not(windows))]
            let _held = lock;
            std::fs::remove_dir_all(&dir)
        };
        if let Err(error) = removed {
            tracing::debug!(target: "agent", error = format!("{error:#}"), "couldn't remove launch files left behind");
        }
    }
}

/// The lock of the start whose folder `dir` is, taken, when that start is gone.
fn left_behind(dir: &Path) -> Option<File> {
    let path = dir.join(LOCK);
    // A sandboxed agent can write in its folder: only a plain file is a start's lock, and opening a pipe would wait.
    std::fs::symlink_metadata(&path).ok().filter(std::fs::Metadata::is_file)?;
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let lock = options.open(&path).ok()?;
    lock.try_lock().ok()?;
    // The session's next start may have taken the folder's place since it was opened.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (held, there) = (lock.metadata().ok()?, std::fs::symlink_metadata(&path).ok()?);
        if (held.dev(), held.ino()) != (there.dev(), there.ino()) {
            return None;
        }
    }
    Some(lock)
}

/// A new folder in `root` for a start of `session`: the same one each time where it is free. Claude Code can tell the
/// model where its settings are (its own sandbox protects them), and another path would cost the session its cached
/// prefix. Windows has no such sandbox, and there each start's is new.
fn new_folder(root: &Path, session: &str) -> Result<PathBuf> {
    create_private_dir(root, true).with_context(|| format!("creating {}", root.display()))?;
    #[cfg(unix)]
    if let Ok(session) = uuid::Uuid::parse_str(session) {
        let dir = root.join(session.simple().to_string());
        if let Some(_held) = left_behind(&dir) {
            // One that stays makes the folder below fail, and this start takes another.
            let _ = std::fs::remove_dir_all(&dir);
        }
        if create_private_dir(&dir, false).is_ok() {
            return Ok(dir);
        }
    }
    #[cfg(not(unix))]
    let _ = session;
    let dir = root.join(uuid::Uuid::new_v4().simple().to_string());
    create_private_dir(&dir, false).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// Whether `dir` has the name [`Files::write`] gives a start's folder. A bot's id has dashes.
fn is_start(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.len() == 32 && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// How long ago something in the folder `dir` was made or removed; none for anything but a folder.
fn age(dir: &Path) -> Option<Duration> {
    let meta = std::fs::symlink_metadata(dir).ok().filter(std::fs::Metadata::is_dir)?;
    meta.modified().ok()?.elapsed().ok()
}

/// `dir` for this user only (on Windows the user's own folders already are). `parents`: with what is missing above it,
/// and one that is there is fine.
fn create_private_dir(dir: &Path, parents: bool) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(parents).create(dir)
}

/// A new file only this user can read.
fn create_private(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).with_context(|| format!("creating {}", path.display()))
}
