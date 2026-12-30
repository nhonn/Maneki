//! A connector's command line: the program and its arguments.

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

/// A `command` line and an optional `args` list: the program, then its arguments.
/// Without `args` (or with `null`) the line is split like this computer's shell would (quotes work; on Windows
/// backslashes stay literal except when escaping `"`: #1267).
pub(super) fn split_command(line: &str, args: Option<&Value>) -> Result<(Option<String>, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() {
        bail!("Enter a command.");
    }
    if let Some(args) = args.filter(|a| !a.is_null()) {
        return Ok((Some(line.to_owned()), string_args(args)?));
    }
    let mut words =
        crate::command_words::split(line).ok_or_else(|| anyhow!("The command has an unclosed quote."))?.into_iter();
    let Some(program) = words.next().filter(|w| !w.is_empty()) else {
        bail!("Enter a command.");
    };
    Ok((Some(program), words.collect()))
}

/// An `args` list, every item of it a string.
pub(super) fn string_args(args: &Value) -> Result<Vec<String>> {
    args.as_array()
        .and_then(|args| args.iter().map(|a| a.as_str().map(str::to_owned)).collect())
        .ok_or_else(|| anyhow!("`args` are strings"))
}
