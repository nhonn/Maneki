//! Which of the controls around the focused one are web pages, by what each says of itself in UI Automation.

use anyhow::{Result, ensure};

/// The browser engines, by the framework UI Automation names. Other apps call their text areas documents too, whose
/// value is whatever text is in them, never an address.
const WEB_ENGINES: [&str; 2] = ["Chrome", "Gecko"];

/// What a control is, by the type UI Automation gives it and where it is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Document,
    /// Text is typed in it, so its value is that text.
    Field,
    /// The app's window. Firefox's has the address of the browser's own interface as its value.
    Window,
    Other,
}

/// The address of the web page a control is, `None` when it is no page. A page may give itself another role, and with
/// it another type than `document`, but never a field's, so any other control whose value is an address counts as one,
/// the focused one too. A browser's document without an address fails. `value` is asked only of a control that may be a
/// page.
pub(super) fn address(framework: &str, kind: Kind, value: impl FnOnce() -> Result<String>) -> Result<Option<String>> {
    if !WEB_ENGINES.contains(&framework) || matches!(kind, Kind::Field | Kind::Window) {
        return Ok(None);
    }
    let value = value()?;
    let document = kind == Kind::Document;
    ensure!(!document || !value.is_empty(), "the page doesn't say its address");
    Ok((document || has_scheme(&value)).then_some(value))
}

/// Whether `value` begins as an address does (`https:`, `about:`, `data:`).
fn has_scheme(value: &str) -> bool {
    value.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}
