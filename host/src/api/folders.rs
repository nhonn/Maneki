//! Host-owned folder browsing and recent workspace selections.
use crate::store::Store;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) fn listing(store: &Store, path: Option<PathBuf>) -> Result<Value> {
    let mut result = list_dirs(path)?;
    result["recent"] = serde_json::to_value(store.recent_workspaces()?)?;
    Ok(result)
}

pub(super) fn select(store: &Store, path: &str) -> Result<Value> {
    if path.trim().is_empty() {
        bail!("Choose a folder first.");
    }
    let path = resolve(Path::new(path))?;
    // Check readability before recording a selection; never remember invalid paths.
    std::fs::read_dir(&path).with_context(|| format!("opening {}", path.display()))?;
    let path = path.to_string_lossy().into_owned();
    store.remember_workspace(&path)?;
    Ok(json!({"path": path}))
}

fn resolve(path: &Path) -> Result<PathBuf> {
    let text = path.to_string_lossy();
    let expanded = if text == "~" {
        dirs::home_dir().context("no home directory")?
    } else if let Some(tail) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        dirs::home_dir().context("no home directory")?.join(tail)
    } else {
        path.to_path_buf()
    };
    if !expanded.is_absolute() {
        bail!("Enter the full path of a folder.");
    }
    // Preserve symlink names the user chose, while rejecting nonexistent folders.
    if !expanded.is_dir() {
        bail!("There's no folder {} on this computer.", expanded.display());
    }
    Ok(expanded)
}

/// Blocking (`std::fs`): call through `spawn_blocking`. An empty path lists the drives (Windows),
/// which is also the parent a drive root reports, so pickers can move between drives.
fn list_dirs(path: Option<PathBuf>) -> Result<Value> {
    let dir = match path {
        Some(p) if p.as_os_str().is_empty() && cfg!(windows) => return Ok(list_drives()),
        Some(p) if !p.as_os_str().is_empty() => resolve(&p)?,
        _ => dirs::home_dir().ok_or_else(|| anyhow!("no home directory"))?,
    };
    let mut dirs: Vec<Value> = std::fs::read_dir(&dir)
        .with_context(|| format!("listing {}", dir.display()))?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let p = e.path();
            // `is_dir` follows symlinks, junctions and mount points; `file_type` would drop them.
            if name.starts_with('.') || !p.is_dir() {
                return None;
            }
            Some(json!({"name": name, "path": p.to_string_lossy(), "isGit": p.join(".git").exists()}))
        })
        .collect();
    dirs.sort_by_key(|d| d["name"].as_str().unwrap_or_default().to_lowercase());
    let parent = match dir.parent() {
        Some(p) => Some(p.to_string_lossy().into_owned()),
        None if cfg!(windows) => Some(String::new()),
        None => None,
    };
    Ok(json!({
        "path": dir.to_string_lossy(),
        "parent": parent,
        "isGit": dir.join(".git").exists(),
        "dirs": dirs,
        "ancestors": dir.ancestors().collect::<Vec<_>>().into_iter().rev().map(|p| json!({
            "path": p.to_string_lossy(),
            "name": p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()),
            "isGit": false,
        })).collect::<Vec<_>>(),
    }))
}

/// The drives that are mounted (`C:\`, `D:\`, …), as a listing with no path of its own.
fn list_drives() -> Value {
    let dirs: Vec<Value> = (b'A'..=b'Z')
        .map(|letter| format!("{}:\\", char::from(letter)))
        .filter(|root| Path::new(root).is_dir())
        .map(|root| json!({"name": root.trim_end_matches('\\'), "path": root, "isGit": false}))
        .collect();
    json!({"path": "", "parent": null, "isGit": false, "dirs": dirs})
}
