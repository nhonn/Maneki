//! The files on the apps' memory screen: each layer's list of notes, and one file (`MEMORY.md` or a note) to read
//! or edit with its recent versions.

use super::files;
use crate::hub::Hub;
use crate::store::BotConfig;
use anyhow::{Result, anyhow};
use maneki_mem::files::{self as mf, MAIN};
use serde_json::{Value, json};

/// Versions the detail view lists.
const VERSIONS_SHOWN: usize = 20;

/// Both layers' notes for the memory screen. The caller has scanned the folders.
pub fn listing(hub: &Hub, cfg: &BotConfig) -> Result<Value> {
    let layer = |bot: Option<&str>| -> Result<Value> {
        let notes: Vec<mf::File> =
            hub.store.memory_read(|c| mf::layer(c, bot))?.into_iter().filter(|f| f.name != MAIN).collect();
        Ok(json!({"files": notes, "folder": files::folder(bot).display().to_string()}))
    };
    Ok(json!({
        "yours": layer(super::organization_layer(cfg).key())?,
        "bot": layer(Some(&cfg.id))?,
        "cap": mf::FILE_CAP,
        // Notes have no cap since 2.58.2; apps before it decode a cap and warn past it, so they get one never reached
        // that still fits a Kotlin `Int` (older Android apps decode it as one).
        "folderCap": i32::MAX,
    }))
}

/// A file as it is on disk now, and its recent versions.
pub fn detail(hub: &Hub, cfg: &BotConfig, b: &Value) -> Result<Value> {
    let name = b["file"].as_str().ok_or_else(|| anyhow!("file required"))?;
    let shared = super::organization_layer(cfg);
    let layer = if b["shared"] == true { shared.key() } else { Some(cfg.id.as_str()) };
    files::scan(hub, cfg);
    let content = files::read(layer, name)?;
    let versions = hub.store.memory_read(|c| mf::versions(c, layer, name, VERSIONS_SHOWN))?;
    // A note as its editor shows it: its description and its body without the frontmatter.
    let (description, body) = content.as_deref().map(mf::split_note).unzip();
    Ok(json!({
        "description": description.flatten(),
        "body": body,
        "file": name,
        "shared": b["shared"] == true,
        "content": content,
        "hash": content.as_deref().map(mf::hash),
        "path": files::folder(layer).join(name).display().to_string(),
        "versions": versions,
    }))
}
