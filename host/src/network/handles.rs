//! The names this computer's bots go by in addresses: `Code Reviewer` is `code-reviewer`, and
//! two bots with one name are `reviewer` and `reviewer-2`. A name once given never goes to
//! another bot, so a letter on its way to a renamed or deleted bot can't reach the wrong one.

use std::collections::HashMap;

/// An address name's longest, in characters.
pub const MAX_LEN: usize = 40;
/// The longest with the number a taken name gets (`numbered`): a dash and at most 20 digits more.
pub const MAX_NUMBERED: usize = MAX_LEN + 21;

/// A bot or computer name as an address holds it: lowercase letters and digits (any script),
/// `_`, and dashes for everything else, a letter that draws as nothing included.
pub fn handle(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if (c.is_alphanumeric() && !codync_network::is_unseen(c)) || c == '_' {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(MAX_LEN).collect();
    if out.is_empty() { "bot".into() } else { out }
}

/// `base`, or the first of `base-2`, `base-3`… that is `free`, when at most `taken` names aren't.
pub fn numbered(base: &str, taken: usize, free: impl Fn(&str) -> bool) -> String {
    std::iter::once(base.to_owned())
        // One more number than there are names taken: one of them is free.
        .chain((2..=taken + 2).map(|n| format!("{base}-{n}")))
        .find(|name| free(name))
        .expect("a number is free")
}

/// The address name of the bot `id` called `name`: its name's, or the first numbered one no other bot or session was
/// ever given (`given`: every name handed out so far, and to whom).
pub fn name_of(id: &str, name: &str, given: &HashMap<String, String>) -> String {
    numbered(&handle(name), given.len(), |h| given.get(h).is_none_or(|holder| holder == id))
}

/// Address names both ways, for the bots this computer offers.
#[derive(Default)]
pub struct Handles {
    to_bot: HashMap<String, String>,
    to_handle: HashMap<String, String>,
}

impl Handles {
    /// Names for `(bot id, bot name)` ([`name_of`]). `given` (name → bot) holds every name handed out so far and
    /// takes the new ones.
    pub fn of(bots: impl IntoIterator<Item = (String, String)>, given: &mut HashMap<String, String>) -> Self {
        let mut handles = Self::default();
        for (id, name) in bots {
            let free = name_of(&id, &name, given);
            given.insert(free.clone(), id.clone());
            handles.to_bot.insert(free.clone(), id.clone());
            handles.to_handle.insert(id, free);
        }
        handles
    }

    pub fn bot(&self, handle: &str) -> Option<String> {
        self.to_bot.get(&handle.to_lowercase()).cloned()
    }

    pub fn handle(&self, bot: &str) -> Option<String> {
        self.to_handle.get(bot).cloned()
    }
}
