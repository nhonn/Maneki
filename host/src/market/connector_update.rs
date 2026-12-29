//! Editing an installed connector in place, so its id and every bot's reference to it stay.

use super::command_line::string_args;
use super::{Connector, MAX_CREDENTIAL_BYTES, connectors, update_connectors, verify};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What went wrong with an edit, in words analytics may report: its message can name the user's paths.
#[derive(Clone, Copy, Debug)]
pub enum EditFailure {
    /// The edit itself: a bad field, or a connector that doesn't exist.
    Invalid,
    /// A connector this method doesn't edit.
    Refused,
    /// The edited connector failed its readiness check.
    WontStart,
    /// Something else saved the connector during the check.
    Conflict,
}

impl EditFailure {
    /// An error that reads as `why` and carries this category.
    pub fn error(self, why: impl std::fmt::Display) -> anyhow::Error {
        EditFailed { failure: self, message: format!("{why:#}") }.into()
    }
}

#[derive(Debug)]
pub struct EditFailed {
    failure: EditFailure,
    message: String,
}

impl EditFailed {
    pub fn category(&self) -> &'static str {
        match self.failure {
            EditFailure::Invalid => "invalid",
            EditFailure::Refused => "refused",
            EditFailure::WontStart => "wont_start",
            EditFailure::Conflict => "conflict",
        }
    }
}

impl std::fmt::Display for EditFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for EditFailed {}

/// Edits a custom connector in place. Registry connectors are refused: their setup inputs rebuild them.
/// A local edit is checked before it is saved; a remote URL or header edit is saved first (`remote_update`).
pub async fn update_connector(store: &crate::store::Store, id: &str, b: &Value, port: u16) -> Result<Value> {
    let before = connectors(store)?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| EditFailure::Invalid.error("Unknown connector"))?;
    if before.registry_name.is_some() {
        return Err(EditFailure::Refused
            .error("This connector came from the MCP registry; use its setup inputs when reinstalling"));
    }
    if before.command.is_none() {
        return super::remote_update::update_remote(store, &before, b, port).await;
    }
    if b.get("url").is_some() || b.get("headers").is_some() {
        return Err(EditFailure::Invalid.error("A local connector accepts command, args and env, not URL or headers"));
    }
    update_custom_connector(store, id, b, port).await
}

/// Edits an installed local connector: omitted fields keep their value, `args` replaces the
/// argument list, and `env` merges, with `null` removing a key. A change to how it runs is checked
/// first and exactly what started is what gets saved, so an error means this edit changed nothing,
/// and overlapping edits never combine. A new name or description starts nothing: `verify` is null.
async fn update_custom_connector(store: &crate::store::Store, id: &str, b: &Value, port: u16) -> Result<Value> {
    let all = connectors(store)?;
    let before =
        all.iter().find(|c| c.id == id).cloned().ok_or_else(|| EditFailure::Invalid.error("Unknown connector"))?;
    let after = edited(&before, b).map_err(|e| EditFailure::Invalid.error(e))?;
    check_rename(&before, &after, &all)?;
    let runs_the_same = after.command == before.command && after.args == before.args && after.env == before.env;
    let check = if runs_the_same {
        None
    } else {
        Some(verify::check_connector(store, &after, port).await.map_err(|e| EditFailure::WontStart.error(e))?)
    };
    let connector = update_connectors(store, |all| {
        check_rename(&before, &after, all)?;
        let c = all.iter_mut().find(|c| c.id == id).ok_or_else(|| EditFailure::Conflict.error("Unknown connector"))?;
        // The check can take a minute: a save in between means it didn't prove what would be saved now.
        if *c != before {
            let why = format!("{} changed while it was being checked. Try again.", before.name);
            return Err(EditFailure::Conflict.error(why));
        }
        let public = after.public();
        *c = after;
        Ok(public)
    })?;
    Ok(json!({"connector": connector, "verify": check}))
}

/// Imported definitions may already share a name. An unchanged name needs no repair.
pub(super) fn check_rename(before: &Connector, after: &Connector, all: &[Connector]) -> Result<()> {
    if before.name != after.name {
        super::ensure_name_available(&after.name, all, Some(&before.id)).map_err(|e| EditFailure::Invalid.error(e))?;
    }
    Ok(())
}

/// `before` with the edit applied. Its `command` is the executable, never split into arguments.
fn edited(before: &Connector, b: &Value) -> Result<Connector> {
    let mut c = before.clone();
    if let Some(name) = text(b, "name")?.filter(|s| !s.is_empty()) {
        c.name = name;
    }
    if let Some(description) = text(b, "description")? {
        c.description = description;
    }
    if let Some(command) = text(b, "command")? {
        if command.is_empty() {
            bail!("Enter a command.");
        }
        c.command = Some(command);
    }
    if let Some(args) = b.get("args").filter(|a| !a.is_null()) {
        c.args = string_args(args)?;
    }
    if let Some(env) = b.get("env") {
        merge_env(&mut c.env, env)?;
    }
    Ok(c)
}

/// A present text field: `None` when it isn't there, an error when it isn't a string.
pub(super) fn text(b: &Value, key: &str) -> Result<Option<String>> {
    match b.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.trim().to_owned())),
        Some(_) => bail!("`{key}` is a string"),
    }
}

/// Sets `changes`' entries in `env`; `null` removes one. An empty value is a real value here, as it
/// is at install; only the credential form refuses it, because it fills in a secret.
fn merge_env(env: &mut BTreeMap<String, String>, changes: &Value) -> Result<()> {
    for (key, value) in changes.as_object().ok_or_else(|| anyhow!("`env` must be an object"))? {
        if key.is_empty() {
            bail!("`env` names can't be empty");
        }
        match value {
            Value::Null => {
                env.remove(key);
            }
            Value::String(value) if value.len() <= MAX_CREDENTIAL_BYTES => {
                env.insert(key.clone(), value.clone());
            }
            _ => bail!("`env` values are strings, or null to remove one"),
        }
    }
    Ok(())
}
