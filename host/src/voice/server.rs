//! The server the `OpenAI` engine's Speech mode talks to: `api.openai.com`, or an OpenAI-compatible
//! one a person saves in the call settings (a local speech to text and text to speech server).
//!
//! Like the cloud address it must be https, or plain http to this computer, since the saved key
//! goes out as a bearer token. A trailing `/v1` is accepted (servers document their base URL
//! either way). An address that isn't usable is an error, never a quiet fallback to `OpenAI`: the
//! user meant their audio to stay on their own server.

use crate::analytics::Refused;
use crate::store::Store;
use anyhow::Result;

/// kv: the compatible server's base URL; absent while the engine talks to `OpenAI`.
const SAVED: &str = "voice-server.openai";

/// The saved compatible server, or `None` while the engine talks to `OpenAI`.
pub(super) fn saved(store: &Store) -> Option<String> {
    store.kv_get(SAVED).filter(|url| !url.is_empty())
}

/// Keeps `url` (as `parse` returned it); `None` goes back to `OpenAI`.
pub(super) fn save(store: &Store, url: Option<&str>) -> Result<()> {
    match url {
        Some(url) => store.kv_set(SAVED, url),
        None => store.kv_delete(SAVED),
    }
}

/// The base URL a person typed, or `None` for a blank one (`OpenAI` itself).
pub(super) fn parse(raw: &str) -> Result<Option<String>> {
    let raw = raw.trim().trim_end_matches('/');
    if raw.is_empty() {
        return Ok(None);
    }
    let without_v1 = raw.strip_suffix("/v1").unwrap_or(raw);
    match crate::remote::parse_url(without_v1) {
        Some(url) => Ok(Some(url)),
        None => Err(Refused::error(
            "bad_address",
            "The server must be an https URL, or http to this computer (http://127.0.0.1:8890).",
        )),
    }
}
