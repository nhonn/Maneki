//! Device certificates (docs/plans/require-sign-in.md, phase 2): the Codync cloud vouches that a device key
//! is in an account. Checking one is a signature check with a key compiled in, so pairing in person works
//! with the cloud off, on a private relay, or with no network at all.

use super::crypto;
use crate::environment::Environment;
use serde::Deserialize;
use serde_json::Value;

/// Prefixed to the payload before signing, so the key signs nothing else by accident.
const DOMAIN: &str = "codync/device-cert/v1\n";

/// What a valid certificate says about the device that sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certified {
    pub user_id: String,
    pub email: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No certificate: an app older than this check.
    Missing,
    /// Not signed by the cloud, expired, or for another key.
    Invalid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    v: u8,
    device_key: String,
    user_id: String,
    email: Option<String>,
    exp: i64,
}

/// The cloud's public key: the built-in one, or `CODYNC_DEVICE_CERT_KEY` for a self-hosted cloud.
fn cloud_key() -> Option<[u8; 32]> {
    let key = std::env::var("CODYNC_DEVICE_CERT_KEY").unwrap_or_else(|_| built_in_key());
    crypto::unb64_n::<32>(&key).ok()
}

/// This build's environment's key.
fn built_in_key() -> String {
    Environment::current().device_cert_key().into()
}

/// Checks `certificate` (`{payload, sig}`) for the device whose channel key is `device_key`, at `now` (ms).
pub fn check(certificate: &Value, device_key: &str, now: i64) -> Result<Certified, Refusal> {
    if certificate.is_null() {
        return Err(Refusal::Missing);
    }
    check_with(cloud_key().ok_or(Refusal::Invalid)?, certificate, device_key, now)
}

fn check_with(key: [u8; 32], certificate: &Value, device_key: &str, now: i64) -> Result<Certified, Refusal> {
    let (Some(text), Some(sig)) = (certificate["payload"].as_str(), certificate["sig"].as_str()) else {
        return Err(Refusal::Invalid);
    };
    let sig = crypto::unb64_n::<64>(sig).map_err(|_| Refusal::Invalid)?;
    crypto::verify(&key, format!("{DOMAIN}{text}").as_bytes(), &sig).map_err(|_| Refusal::Invalid)?;
    let p: Payload = serde_json::from_str(text).map_err(|_| Refusal::Invalid)?;
    if p.v != 1 || p.device_key != device_key || p.exp <= now || p.user_id.is_empty() {
        return Err(Refusal::Invalid);
    }
    Ok(Certified { user_id: p.user_id, email: p.email.filter(|e| !e.is_empty()) })
}

/// `kevin@example.com` → `k•••@example.com`: enough to recognize your own account, not to read someone else's.
pub fn masked(email: &str) -> String {
    match email.split_once('@') {
        Some((name, domain)) => format!("{}•••@{domain}", name.chars().next().unwrap_or('•')),
        None => "•••".into(),
    }
}
