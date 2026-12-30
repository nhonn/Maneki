//! A driven sandbox's refusal of real agents: a host started with [`VAR`] (`apps/desktop/tools/dev.mjs --cdp`)
//! downloads, installs and starts no registry build of an agent, nor runs an agent's install script, so a scripted walk
//! never puts a real agent on the computer it runs on. Nor does it start an agent CLI already installed there to work on
//! anything (a message, a side question, a background job), so none reaches the account it is signed in to: only a bot's
//! own command and the programs in [`PATH_FIRST_VAR`]'s folders do. Each refusal is noted in the file [`VAR`] names, one
//! agent per line.

use crate::backends::{self, PATH_FIRST_VAR};
use crate::registry::Cmd;
use crate::shell;
use anyhow::{Error, Result, anyhow};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

/// The file each refusal is noted in; unset or empty, nothing is refused.
pub const VAR: &str = "CODYNC_REFUSE_REAL_AGENTS";

fn note_file() -> Option<PathBuf> {
    note_file_from(std::env::var_os(VAR))
}

fn note_file_from(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|file| !file.is_empty()).map(PathBuf::from)
}

/// This host refuses every real agent's registry build and install.
#[must_use]
pub fn refused() -> bool {
    note_file().is_some()
}

/// Refuses `cmd`, the installed CLI `backend`'s bot would run on, unless it is a stand-in. The command itself is read,
/// not where the CLI is looked up, so nothing found or kept elsewhere lets a real one through.
pub async fn check_cli(backend: &str, cmd: &Cmd) -> Result<()> {
    if !refused() || runs_stand_in(backend, cmd, &std::env::var_os(PATH_FIRST_VAR).unwrap_or_default()) {
        return Ok(());
    }
    Err(refuse(backend, "installed CLI").await)
}

/// Whether `cmd` runs one of `backend`'s CLIs from the folders `first` lists.
fn runs_stand_in(backend: &str, cmd: &Cmd, first: &OsStr) -> bool {
    let command = format!(" {} ", cmd.acp());
    std::env::split_paths(first).filter(|dir| !dir.as_os_str().is_empty()).any(|dir| {
        let cli = |bin: &&str| format!(" {} ", shell::quote(&dir.join(bin).to_string_lossy()));
        backends::bins(backend).iter().any(|bin| command.contains(&cli(bin)))
    })
}

/// Refuses `what` (`<agent id> registry build`, `<agent id> install`, `<agent id> installed CLI`): notes it in
/// [`VAR`]'s file and gives the error the caller returns.
pub async fn refuse(agent: &str, what: &str) -> Error {
    refuse_noting_in(note_file().as_deref(), agent, what).await
}

async fn refuse_noting_in(file: Option<&Path>, agent: &str, what: &str) -> Error {
    tracing::error!(agent, what, "refused a real agent: the e2e sandbox starts no real agent");
    if let Some(file) = file {
        let noted = async {
            let mut out = tokio::fs::OpenOptions::new().create(true).append(true).open(file).await?;
            out.write_all(format!("{agent}\t{what}\n").as_bytes()).await?;
            // Tokio can return from write_all with the append still queued. The reporter reads immediately.
            out.flush().await
        };
        if let Err(error) = noted.await {
            tracing::warn!(agent, file = %file.display(), error = format!("{error:#}"), "couldn't note a refused agent");
        }
    }
    // interface-text-ok: for whoever runs the e2e sandbox
    anyhow!(
        "{agent}: {what} refused, the e2e sandbox starts no real agent ({VAR}). Give the bot a stand-in's command \
         (docs/guides/walking-a-change.md#agents-on-this-computer)."
    )
}
