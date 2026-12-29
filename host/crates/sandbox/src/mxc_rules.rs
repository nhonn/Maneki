//! A resolved [`Policy`] as MXC's three path lists (Windows `ProcessContainer`). Measured on Windows 11 26H2 (build
//! 26300.9974), where the documentation doesn't say:
//!
//! - Everything is an allowlist, so "readable everywhere" is a read-only grant on each local volume root (those
//!   cascade; writable volume roots don't).
//! - A more specific rule wins: a read-only path inside a writable one is refused writes, a writable or read-only
//!   path inside a denied one is reopened, a denied one inside either is hidden.
//! - A rule follows the object that existed at the start: a folder above a locked or hidden path can be renamed (if
//!   it is writable) and the rule goes with it, so a new folder made in its place is unguarded. Hidden paths inside a
//!   writable root are refused for that reason; locked ones are put back after each turn ([`crate::Snapshot`]).
//! - A read-only rule on a path that doesn't exist does nothing; a denied one refuses creating it (directly or by
//!   moving something in), but only when its folder exists (a denied path whose folder is missing fails the start).

use std::path::{Path, PathBuf};

use crate::policy::Policy;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Rules {
    pub readwrite: Vec<PathBuf>,
    pub readonly: Vec<PathBuf>,
    pub denied: Vec<PathBuf>,
}

/// The innermost rule a path falls under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    Write,
    Reveal,
    Hide,
}

/// The rules for `policy` (resolved), readable from each of `volumes` (the local drives' roots).
pub(crate) fn rules(policy: &Policy, volumes: &[PathBuf]) -> Result<Rules, crate::Error> {
    let mut rules = Rules {
        readwrite: policy.writable.clone(),
        readonly: volumes.iter().chain(&policy.readable).cloned().collect(),
        denied: Vec::new(),
    };
    for hidden in &policy.hidden {
        // Any writable folder above it, however deep a revealed one sits between them, can rename the hidden path
        // (or a folder holding it) away from its rule.
        if policy.writable.iter().any(|w| hidden.parent().is_some_and(|above| above.starts_with(w))) {
            return Err(crate::Error::Unenforceable(format!(
                "{} is inside a writable folder, so it could be renamed out from under its rule",
                hidden.display()
            )));
        }
        rules.denied.push(first_missing(hidden).unwrap_or_else(|| hidden.clone()));
    }
    for locked in &policy.locked {
        if nearest(policy, locked) != Some(Rule::Write) {
            continue; // hidden, or read-only already
        }
        if locked.exists() {
            rules.readonly.push(locked.clone());
        } else if let Some(missing) = first_missing(locked).filter(|missing| missing == locked) {
            rules.denied.push(missing); // its folder exists: creating it is refused
        }
        // Else a folder above it is missing too: denying that folder would refuse it to the whole tree (`git init`
        // where `.git/hooks` is locked), so the snapshot puts the locked path back after each turn instead.
    }
    Ok(rules)
}

/// The deepest rule at or above `path`; at one depth a writable or revealed path reopens a hidden one.
fn nearest(policy: &Policy, path: &Path) -> Option<Rule> {
    let tagged = [(Rule::Write, &policy.writable), (Rule::Reveal, &policy.readable), (Rule::Hide, &policy.hidden)];
    tagged
        .iter()
        .flat_map(|(rule, paths)| paths.iter().map(move |p| (*rule, p)))
        .filter(|(_, p)| path.starts_with(p))
        .max_by_key(|(rule, p)| (p.components().count(), *rule != Rule::Hide))
        .map(|(rule, _)| rule)
}

/// The shallowest part of `path` that doesn't exist (its folder does), or `None` when it all exists.
fn first_missing(path: &Path) -> Option<PathBuf> {
    let mut missing = None;
    for above in path.ancestors() {
        if above.exists() {
            break;
        }
        missing = Some(above.to_path_buf());
    }
    missing
}
