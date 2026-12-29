//! Secret detection on what memory would keep: values, never words. gitleaks' rules ([`gitleaks`]) find keys and
//! tokens; [`personal`] adds what gitleaks, built for code, doesn't look for: a password given in prose, a card
//! number that passes Luhn, a Taiwan national ID that passes its checksum. "Password reset flow uses argon2id" or "API key
//! renewal is due" mention a secret and hold none, so they pass.

mod gitleaks;
mod personal;

/// What `text` holds that looks like a secret, named for the one who wrote it (`github-pat`, `password`), never the
/// value; `None` when nothing does.
pub fn find(text: &str) -> Option<&'static str> {
    gitleaks::find(text).or_else(|| personal::findings(text).first().map(|(kind, _)| *kind))
}

/// A secret value `after` holds more often than `before` did, so a change brought it in or made it whole, even one
/// whose new lines hold none alone (a key block written header first, then body and footer, or a block's body
/// swapped). A value the file already held doesn't count again, even when the change only made a rule see it (a
/// commit hash a new word such as "Sourcegraph" turns into a token): it was in memory before.
pub fn added(before: Option<&str>, after: &str) -> Option<&'static str> {
    let all = |text: &str| {
        let mut found = gitleaks::findings(text);
        found.extend(personal::findings(text));
        found
    };
    let held = before.map(all).unwrap_or_default();
    let found = all(after);
    let times = |list: &[(&str, String)], value: &str| list.iter().filter(|(_, v)| v == value).count();
    found.iter().find_map(|(kind, value)| {
        let before_times = times(&held, value).max(before.map_or(0, |text| text.matches(value.as_str()).count()));
        (times(&found, value) > before_times).then_some(*kind)
    })
}
