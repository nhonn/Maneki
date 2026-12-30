//! What a tool request did, on the one line its answered card folds to (`summary` on the card): the agent's own words
//! for it, else a sentence of Codync's from the file or page it is about, else its command, shortened. And, once the
//! call it allowed has failed, that it did and why (`failed`, `error`).

use serde::Serialize;
use serde_json::Value;

/// Where agents put their own words for a call, among its arguments: Antigravity on every call, Claude Code on a command.
/// Any other tool's `description` is what it is asked to write, not words about it.
const NOTES: [(&str, Option<&str>); 2] = [("toolSummary", None), ("description", Some("execute"))];
/// The most of a line, in characters.
const LONGEST: usize = 200;
/// The most of a failed call's output its card keeps, in bytes: its end, where the error is.
const ERROR: usize = 2000;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "text")]
enum Summary {
    /// The agent's own words, shown as they are.
    Note(String),
    /// A sentence of Codync's, which every client translates through its `{token}` phrases.
    Phrase(String),
    /// The command, shortened: the whole one is on the card.
    Code(String),
}

/// Writes `summary` on a request's card whose other parts are complete. A call the host already has a sentence for
/// (`tool`) and a card with none of these keep their title. The agent's words then leave the arguments for the request's
/// own text (`detail`), where apps that don't know `summary` read them, and the others what the line shortens.
pub(super) fn write(card: &mut Value) {
    if !card["tool"].is_null() {
        return;
    }
    let Some(summary) = file(card).or_else(|| note(card)).or_else(|| page(card)).or_else(|| code(card)) else {
        return;
    };
    card["summary"] = serde_json::to_value(&summary).expect("a summary is plain strings");
}

/// The files a change touches.
fn file(card: &Value) -> Option<Summary> {
    let verb = match card["toolKind"].as_str() {
        Some("edit") => "Edit",
        Some("delete") => "Delete",
        _ => return None,
    };
    let mut paths: Vec<&str> =
        card["diffs"].as_array().into_iter().flatten().filter_map(|diff| diff["path"].as_str()).collect();
    paths.dedup();
    let words = match paths[..] {
        [] => format!("{verb} {}", last(argument(&card["arguments"], &["file_path", "path"])?)),
        [path] => format!("{verb} {}", last(path)),
        _ => format!("Change {} files", paths.len()),
    };
    Some(Summary::Phrase(words))
}

fn note(card: &mut Value) -> Option<Summary> {
    let said = |part: &str, key: &str| card[part][key].as_str().map(str::trim).filter(|words| !words.is_empty());
    // Words the request's own text repeats are in `detail` and the step's `input` alone.
    let (key, words) = NOTES
        .into_iter()
        .filter(|(_, kind)| kind.is_none_or(|kind| card["toolKind"] == kind))
        .find_map(|(key, _)| Some((key, said("arguments", key).or_else(|| said("input", key))?)))?;
    let words = words.to_owned();
    // A text that says something else keeps its place, and the words theirs.
    if card["detail"].as_str().is_none_or(|text| text.trim().is_empty())
        && card["arguments"].as_object_mut().is_some_and(|arguments| arguments.remove(key).is_some())
    {
        card["detail"] = words.as_str().into();
    }
    Some(Summary::Note(one_line(&words)))
}

/// The page or file a call reads.
fn page(card: &Value) -> Option<Summary> {
    let arguments = &card["arguments"];
    let name = match card["toolKind"].as_str() {
        Some("fetch") => {
            let url = argument(arguments, &["url"])?;
            let bare = url.split_once("://").map_or(url, |(_, rest)| rest);
            bare.split(['?', '#']).next()?.trim_end_matches('/')
        }
        Some("read") => last(argument(arguments, &["file_path", "path"])?),
        _ => return None,
    };
    Some(Summary::Phrase(format!("Read {}", one_line(name))))
}

/// A command without where it starts (`cd … &&`), its long paths as their last part.
fn code(card: &Value) -> Option<Summary> {
    let command = card["command"].as_str()?;
    let mut lines = command.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.find(|line| !sets_up(line)).or_else(|| command.lines().find(|line| !line.trim().is_empty()))?;
    let first = first.trim();
    let bare = first.split_once("&&").filter(|(start, _)| sets_up(start)).map_or(first, |(_, rest)| rest.trim());
    let words = bare.split_whitespace().map(short_word).collect::<Vec<_>>().join(" ");
    let more = if lines.next().is_some() { " …" } else { "" };
    Some(Summary::Code(format!("{}{more}", one_line(&words))))
}

/// Whether a part of a script only says where or how the rest runs.
fn sets_up(part: &str) -> bool {
    let part = part.trim();
    part.starts_with("cd ") && !part.contains("&&") || part.starts_with("set -") || part.starts_with('#')
}

/// A word that is an absolute path, alone or after `--option=`, as the path's last part.
fn short_word(word: &str) -> String {
    let (option, value) = match word.split_once('=') {
        Some((option, value)) if option.starts_with('-') => (format!("{option}="), value),
        _ => (String::new(), word),
    };
    let quote = value.chars().next().filter(|c| matches!(c, '\'' | '"')).map(String::from).unwrap_or_default();
    let path = &value[quote.len()..];
    if !(path.starts_with('/') || path.starts_with("~/")) || path.starts_with("/dev/") {
        return word.to_owned();
    }
    format!("{option}{quote}{}", last(path))
}

/// A path's last part, with the slash that ends a folder's.
fn last(path: &str) -> &str {
    let bare = path.trim_end_matches(['/', '\\']);
    let start = bare.rfind(['/', '\\']).map_or(0, |at| at + 1);
    if start == bare.len() { path } else { &path[start..] }
}

fn argument<'a>(arguments: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| arguments[*key].as_str()).filter(|value| !value.trim().is_empty())
}

fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// The end of what a call returned, where the error is.
pub(super) fn end(output: &str) -> String {
    let output = output.trim();
    let from = output.ceil_char_boundary(output.len().saturating_sub(ERROR));
    let end = &output[from..];
    if from == 0 {
        return end.to_owned();
    }
    // From the start of a line, when there is one to start from.
    format!("…\n{}", end.split_once('\n').map_or(end, |(_, rest)| rest))
}

/// What the card of a call that failed gains: that it did, and the [`end`] of what the call returned.
pub(super) fn failed(card: &mut Value, end: &str) {
    card["failed"] = true.into();
    if !end.is_empty() {
        card["error"] = end.into();
    }
}
