//! Private R2 transport; domain-separated encryption binds each blob to its slot.
use crate::hub::Hub;
use crate::remote::{cloud, crypto};
use anyhow::{Result, anyhow, ensure};
use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use reqwest::Method;
use std::time::Duration;

pub(super) async fn put(hub: &Hub, slot: u8, png: &[u8]) -> Result<()> {
    let key = crypto::sha256(&[b"codync/custom-icons/v1", hub.identity.box_secret.seed()]);
    let bytes = seal(&key, slot, png)?;
    request(hub, slot, Method::PUT, bytes).await
}

pub(super) async fn delete(hub: &Hub, slot: u8) -> Result<()> {
    request(hub, slot, Method::DELETE, Vec::new()).await
}

async fn request(hub: &Hub, slot: u8, method: Method, bytes: Vec<u8>) -> Result<()> {
    let base = cloud::codync_url(hub)?;
    let path = format!("/v1/host/icons/{slot}");
    let signature = hub.identity.sign_request(method.as_str(), &cloud::authority(&base)?, &path, &bytes);
    let response = crate::http()
        .request(method, format!("{base}{path}"))
        .header("Maneki-Sig", signature)
        .header("Content-Type", "application/octet-stream")
        .timeout(Duration::from_secs(20))
        .body(bytes)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!(error = format!("{error:#}"), "couldn't reach the icon storage");
            anyhow!("Couldn't reach the icon storage.\nYour previous icon stays.")
        })?;
    ensure!(response.status().is_success(), "{}\nYour previous icon stays.", storage_error(response.status()));
    Ok(())
}

fn storage_error(status: reqwest::StatusCode) -> String {
    match status.as_u16() {
        401 | 403 => "Sign in and add this computer to your account to use your own icons.".into(),
        404 => "This server can't store custom icons yet.".into(),
        429 => "Too many icon changes. Wait a moment and try again.".into(),
        500..=599 => "The icon storage is unavailable right now. Try again later.".into(),
        _ => format!("The icon storage answered {status}."),
    }
}

fn seal(key: &[u8; 32], slot: u8, png: &[u8]) -> Result<Vec<u8>> {
    let nonce = crypto::random::<12>();
    let encrypted = ChaCha20Poly1305::new(key.into())
        .encrypt(&Nonce::from(nonce), Payload { msg: png, aad: &[1, slot] })
        .map_err(|_| anyhow::anyhow!("cannot encrypt icon"))?;
    Ok([&[1], nonce.as_slice(), encrypted.as_slice()].concat())
}
