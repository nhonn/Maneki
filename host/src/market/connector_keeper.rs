//! A Codync Cloud computer's remote connectors: their secrets (literal header values, sign-in tokens) are its
//! keeper's (`crate::keeper`, proxied slot `connector:<id>`, sent only to the connector's origin), and the saved list
//! keeps a placeholder in their place. The `remote` bridge, which runs as the agents' user, gets a grant URL and no
//! headers; the keeper refreshes the sign-in itself, and drops it once it can't (`sign_in_ended`). The sign-in still
//! runs in the host, which hands the tokens over as soon as it has them.
//!
//! Left readable by agents: a local connector's `env` (its process gets it anyway), the connector's URL (a token in
//! its query or user part too), 1Password references (resolved at each use, like the 1Password token they need), the
//! sign-in's client registration, and the headers of a connector on plain `http` (the keeper sends secrets over https
//! only).

use super::{Connector, oauth::OAuth, passwords};
use crate::LockExt;
use crate::keeper::PLACEHOLDER;
use crate::keeper::client;
use crate::keeper::record::{self, Keep, Record};
use crate::store::Store;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn slot(id: &str) -> String {
    format!("connector:{id}")
}

/// A header value only the keeper may hold: not handed over yet, and not a 1Password reference.
fn literal(value: &str) -> bool {
    value != PLACEHOLDER && !value.starts_with("op://")
}

/// Where a connector's secrets may go: its origin, when it is on https (a server on the older SSE transport names
/// its message path from the origin's root).
fn origin(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let origin = url.origin().ascii_serialization();
    record::upstream(&origin).is_ok().then_some(origin)
}

/// Hands the secrets of `items`, about to be saved, to the keeper, leaving placeholders; drops the keeper's records
/// of connectors that are gone.
pub fn hand_over(store: &Store, items: &mut [Connector]) -> Result<()> {
    let mut live = BTreeSet::new();
    for c in items.iter_mut() {
        let Some((url, upstream)) = c.url.clone().and_then(|url| origin(&url).map(|o| (url, o))) else { continue };
        let headers: BTreeMap<String, String> =
            c.headers.iter().filter(|(_, v)| literal(v)).map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect();
        let token: Option<OAuth> = c.oauth.clone().filter(|o| o.signed_in() && o.access_token != PLACEHOLDER);
        let mut record = Record::new(&upstream, headers);
        record.auth_revision.clone_from(&c.auth_revision);
        if let Some(o) = &token {
            record.headers.insert("authorization".into(), format!("Bearer {}", o.access_token));
            record.oauth = Some(record::OAuth {
                token_url: o.token_endpoint.clone(),
                client_id: o.client_id.clone(),
                client_secret: o.client_secret.clone(),
                refresh_token: o.refresh_token.clone(),
                expires_at: o.expires_at.unwrap_or(0),
                header: "authorization".into(),
                resource: Some(url.clone()),
            });
        }
        // `target` fills 1Password references' values at each use: keep the last ones, so a save with the same
        // connection revision leaves the slot and its grants alone, and a new revision still retires the grants.
        let keep = Keep {
            headers: c.headers.iter().filter(|(_, v)| !literal(v)).map(|(k, _)| k.clone()).collect(),
            oauth: token.is_none() && c.oauth.as_ref().is_some_and(|o| o.access_token == PLACEHOLDER),
        };
        // Rebuild even when only placeholders remain: omitted headers must disappear.
        // With nothing to retain, cleanup below deletes the old slot and its grants.
        if record.headers.is_empty() && record.oauth.is_none() && keep.headers.is_empty() && !keep.oauth {
            continue;
        }
        live.insert(slot(&c.id));
        put(store, &c.id, &record, &keep)?;
        for value in c.headers.values_mut().filter(|v| literal(v)) {
            PLACEHOLDER.clone_into(value);
        }
        if let Some(o) = c.oauth.as_mut().filter(|_| token.is_some()) {
            PLACEHOLDER.clone_into(&mut o.access_token);
            o.refresh_token = None;
            o.expires_at = None;
        }
    }
    for gone in client::names(store, "connector:")?.into_iter().filter(|s| !live.contains(s)) {
        client::delete(store, &gone)?;
    }
    Ok(())
}

/// Saves connector `id`'s `record` with the keeper. One from before connection revisions refuses a record that has
/// one: it still gets the revision already saved, without the field, as it always did. A new revision waits for its
/// update: that keeper's live grants would carry the new secret to the old upstream.
fn put(store: &Store, id: &str, record: &Record, keep: &Keep) -> Result<()> {
    match client::put_proxied(store, &slot(id), record, keep) {
        Err(e) if !record.auth_revision.is_empty() && client::predates_revisions(&e) => {
            if !super::connectors(store)?.iter().any(|c| c.id == id && c.auth_revision == record.auth_revision) {
                bail!("this computer's keeper is out of date: update Codync on this computer first");
            }
            client::put_proxied(store, &slot(id), &Record { auth_revision: String::new(), ..record.clone() }, keep)
        }
        answer => answer,
    }
}

/// Whether the keeper dropped `c`'s sign-in, which it does once it can't renew it (no refresh token, or the server
/// refused): the host then signs the connector out, so the apps offer to sign in again.
pub fn sign_in_ended(store: &Store, c: &Connector) -> Result<bool> {
    let with_keeper = c.oauth.as_ref().is_some_and(|o| o.access_token == PLACEHOLDER);
    Ok(with_keeper && !client::signed_in(store, &slot(&c.id))?)
}

/// What the `remote` bridge sends connector `c` (at `url`) to: a grant with the connector's path, and `base`, the
/// grant itself, for the paths a server on the older SSE transport names. `None`: the keeper has nothing for it.
pub async fn target(store: &Store, c: &Connector, url: &str) -> Result<Option<Value>> {
    let Some(upstream) = origin(url) else { return Ok(None) };
    let slot = slot(&c.id);
    // 1Password references resolve at each use, as on any computer; the keeper sends what they hold.
    let mut resolved = BTreeMap::new();
    for (name, value) in c.headers.iter().filter(|(_, v)| v.starts_with("op://")) {
        resolved.insert(name.to_ascii_lowercase(), passwords::resolve(store, value).await?);
    }
    // Resolution can await another process. Never grant a replacement slot to a
    // lookup made from its previous definition, or overwrite it with stale secrets.
    let _guard = store.connector_lock.locked();
    if super::connectors(store)?.iter().find(|saved| saved.id == c.id) != Some(c) {
        // interface-text-ok: the connector's bridge reads it
        bail!("The connector changed while resolving its target. Retry the request.");
    }
    if !resolved.is_empty() {
        let mut record = Record::new(&upstream, resolved);
        record.auth_revision.clone_from(&c.auth_revision);
        let keep = Keep { headers: c.headers.keys().cloned().collect(), oauth: true };
        put(store, &c.id, &record, &keep)?;
    }
    if !client::has(store, &slot)? {
        return Ok(None);
    }
    let base = client::short_grant(store, &slot)?;
    let parsed = reqwest::Url::parse(url)?;
    let query = parsed.query().map(|q| format!("?{q}")).unwrap_or_default();
    Ok(Some(
        json!({"url": format!("{base}{}{query}", parsed.path()), "headers": {}, "base": base, "connectorUrl": url, "authRevision": c.auth_revision}),
    ))
}
