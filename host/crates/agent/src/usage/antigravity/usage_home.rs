//! A private `HOME` for one login's `agy usage`: copies of only that login's CLI token files.

use std::io;
use std::path::{Path, PathBuf};

const CLI_TOKEN_FILES: [&str; 2] = ["antigravity-oauth-token", "jetski-cli-oauth-token"];

/// Isolated `HOME` holding only the target slot's `agy` file tokens in `.gemini/antigravity-cli`. `agy usage` has
/// no `--gemini-dir`, and with only `GEMINI_HOME` set it still reads the OS keychain's default login (agy 1.5.27),
/// so a profile would get the default login's numbers. The copies live in the host's own data folder (private,
/// unlike the shared temp folder) and are removed when the reading ends; a host killed meanwhile leaves them for
/// [`sweep_once`] to remove at the next start's first reading.
pub(super) struct UsageHome {
    pub(super) root: PathBuf,
}

impl Drop for UsageHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl UsageHome {
    /// `Ok(None)`: the slot has no CLI token file (anymore).
    pub(super) fn from_slot(slot: &Path) -> io::Result<Option<Self>> {
        let home = Self { root: new_usage_dir(&base())? };
        let cli_dir = home.root.join(".gemini/antigravity-cli");
        create_private_dir(&home.root.join(".gemini"))?;
        create_private_dir(&cli_dir)?;

        let src_dir = slot.join("antigravity-acp");
        let mut copied = false;
        for file in CLI_TOKEN_FILES {
            let src = src_dir.join(file);
            if src.is_file() {
                copy_private_file(&src, &cli_dir.join(file))?;
                copied = true;
            }
        }
        Ok(copied.then_some(home))
    }
}

fn base() -> PathBuf {
    crate::setup::get().data_dir.join("agy-usage")
}

/// Removes the token copies an earlier host left when it was killed during a reading, once per process. Every
/// reading calls it first, so it runs before this process makes a folder of its own.
pub(super) async fn sweep_once() {
    static SWEPT: std::sync::Once = std::sync::Once::new();
    if SWEPT.is_completed() {
        return;
    }
    let _ = tokio::task::spawn_blocking(|| SWEPT.call_once(|| sweep(&base()))).await;
}

fn sweep(base: &Path) {
    if let Err(e) = std::fs::remove_dir_all(base)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(error = format!("{e:#}"), "couldn't sweep earlier Antigravity usage folders");
    }
}

/// A new private folder under `base`.
fn new_usage_dir(base: &Path) -> io::Result<PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if let Some(parent) = base.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Err(e) = create_private_dir(base)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
    for _ in 0..16 {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let candidate = base.join(format!("{}-{n}", std::process::id()));
        match create_private_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new().mode(0o700).create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

fn copy_private_file(src: &Path, dst: &Path) -> io::Result<()> {
    let mut input = std::fs::File::open(src)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut output = opts.open(dst)?;
    io::copy(&mut input, &mut output)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}
