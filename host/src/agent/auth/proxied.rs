//! On a Codync Cloud computer, the provider keys saved for an agent (slot `agent-env:<backend>`) or in an API key
//! login profile (`login-profile:<id>`) that can go through a base URL are its keeper's (`crate::keeper`): proxied
//! slots `<slot>:<VAR>`. The agent starts with `VAR=codync-keeper` and the provider's base-URL variable set to a
//! grant, so it can call the provider but never read the key. A key saved with its base-URL variable stays visible:
//! it goes to that address as it is. Every other variable stays in the visible map `<slot>`, which agents can read.

use crate::keeper::PLACEHOLDER;
use crate::keeper::client::{self, Grants};
use crate::keeper::record::{ANTHROPIC, GEMINI, Keep, Record};
use crate::store::Store;
use anyhow::{Result, bail};
use std::collections::BTreeSet;

/// How a provider takes its key.
enum Auth {
    Header(&'static str),
    Bearer,
    /// `x-goog-api-key` (Google's SDKs may also send it as `?key=`).
    GoogleKey,
}

/// A key the keeper can stand in for, and where it goes.
struct Proxyable {
    var: &'static str,
    /// The variable that points the agent at the provider.
    base: &'static str,
    upstream: &'static str,
    auth: Auth,
}

#[rustfmt::skip]
const KEYS: [Proxyable; 5] = [
    Proxyable { var: "ANTHROPIC_API_KEY", base: "ANTHROPIC_BASE_URL", upstream: ANTHROPIC, auth: Auth::Header("x-api-key") },
    Proxyable { var: "ANTHROPIC_AUTH_TOKEN", base: "ANTHROPIC_BASE_URL", upstream: ANTHROPIC, auth: Auth::Bearer },
    Proxyable { var: "OPENAI_API_KEY", base: "OPENAI_BASE_URL", upstream: "https://api.openai.com/v1", auth: Auth::Bearer },
    Proxyable { var: "GEMINI_API_KEY", base: "GOOGLE_GEMINI_BASE_URL", upstream: GEMINI, auth: Auth::GoogleKey },
    Proxyable { var: "GOOGLE_API_KEY", base: "GOOGLE_GEMINI_BASE_URL", upstream: GEMINI, auth: Auth::GoogleKey },
];

impl Proxyable {
    fn record(&self, key: &str) -> Record {
        match self.auth {
            Auth::Header(name) => Record::header(self.upstream, name, key.to_owned()),
            Auth::Bearer => Record::bearer(self.upstream, key),
            Auth::GoogleKey => Record::google_key(self.upstream, key),
        }
    }
}

/// Where `slot`'s proxied key `var` is.
fn proxied_slot(slot: &str, var: &str) -> String {
    format!("{slot}:{var}")
}

/// The proxied keys saved in `slot`.
pub fn names(store: &Store, slot: &str) -> Result<Vec<String>> {
    let prefix = proxied_slot(slot, "");
    Ok(client::names(store, &prefix)?.into_iter().filter_map(|s| s.strip_prefix(&prefix).map(str::to_owned)).collect())
}

/// The variable that holds the address key `var` is sent to, when the keeper can stand in for it.
pub fn address_of(var: &str) -> Option<&'static str> {
    KEYS.iter().find(|k| k.var == var).map(|k| k.base)
}

/// Whether `env` sends what goes to the address variable `base` through the keeper: a key it is the address of
/// stands in as the placeholder.
pub fn through_keeper(env: &[(String, String)], base: &str) -> bool {
    KEYS.iter()
        .filter(|k| k.base == base)
        .any(|k| env.iter().any(|(name, value)| name == k.var && value == PLACEHOLDER))
}

/// Deletes `slot`'s proxied keys.
pub fn forget(store: &Store, slot: &str) -> Result<()> {
    names(store, slot)?.iter().try_for_each(|var| client::delete(store, &proxied_slot(slot, var)))
}

/// Adds `slot`'s proxied keys (but the ones `skip` names) to its process environment: each as the placeholder,
/// with its base-URL variable on a fresh grant (in `grants`, which the process holds until it ends). Two keys of one
/// provider share its base URL: the first one's grant serves both (the keeper drops whatever key header the agent
/// sends).
pub fn add(
    store: &Store,
    slot: &str,
    skip: &[&str],
    env: &mut Vec<(String, String)>,
    grants: &mut Grants,
) -> Result<()> {
    let saved = names(store, slot)?;
    for key in KEYS.iter().filter(|k| saved.iter().any(|s| s == k.var) && !skip.contains(&k.var)) {
        env.push((key.var.into(), PLACEHOLDER.into()));
        if !env.iter().any(|(name, _)| name == key.base) {
            env.push((key.base.into(), grants.grant(store, &proxied_slot(slot, key.var))?));
        }
    }
    Ok(())
}

/// Applies `changes` (a value, or `None` to remove it) to `slot`'s keys: proxyable keys go to the keeper unless
/// the result also sets their base-URL variable; the rest is saved in the visible map.
pub fn save(store: &Store, slot: &str, changes: &[(String, Option<String>)]) -> Result<()> {
    let proxied: BTreeSet<String> = names(store, slot)?.into_iter().collect();
    let mut visible = super::visible(store, slot)?;
    let removed = super::apply(&mut visible, changes);
    // `visible` holds every value known now; the proxied keys move out of it.
    let mut puts = Vec::new();
    let mut deletes: Vec<&str> = removed.iter().map(String::as_str).filter(|n| proxied.contains(*n)).collect();
    for key in &KEYS {
        let own_address = visible.contains_key(key.base);
        match visible.get(key.var) {
            Some(value) if !own_address => {
                puts.push((key, value.clone()));
                visible.remove(key.var);
            }
            Some(_) if proxied.contains(key.var) => deletes.push(key.var),
            None if own_address && proxied.contains(key.var) && !removed.contains(key.var) => {
                bail!("Enter {} again along with {}: a key for your own address is saved as it is.", key.var, key.base)
            }
            _ => {}
        }
    }
    for (key, value) in puts {
        client::put_proxied(store, &proxied_slot(slot, key.var), &key.record(&value), &Keep::default())?;
    }
    crate::market::vault::write(store, slot, &serde_json::to_string(&visible)?)?;
    for var in deletes {
        client::delete(store, &proxied_slot(slot, var))?;
    }
    Ok(())
}
