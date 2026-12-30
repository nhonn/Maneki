//! Encrypted records backed by the operating system credential store. The database
//! contains ciphertext only; its random master key lives in Keychain/Secret Service
//! (a disposable host: in a file beside its data, see `key_in_folder`).
//!
//! A Codync Cloud computer keeps none of this: its records live in its keeper (`crate::keeper`), a process its
//! agents can't read, and the host only asks it for them.
use crate::remote::managed::is_managed;
use crate::{LockExt, environment::Environment, store::Store};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use std::{sync::Arc, time::Duration};
use zeroize::Zeroizing;

const PREFIX: &str = "vault:v1:";
const SERVICE: &str = match Environment::current() {
    Environment::Main => "dev.codync.credentials",
    Environment::Dev => "dev.codync.development.credentials",
};

/// How long an unlock prompt (Keychain, Secret Service) may wait for an answer.
const PROMPT_TIMEOUT: Duration = Duration::from_mins(1);

/// Loads the master key once. The keyring read can wait on an unlock prompt nobody
/// sees (a headless Linux host), so it never holds `secret_key`, which async code
/// locks on runtime workers. One read runs at a time and owns `vault_unlock`: callers
/// arriving meanwhile share its outcome instead of prompting again.
pub async fn unlock(hub: Arc<crate::hub::Hub>) -> Result<()> {
    if is_managed(&hub.store) {
        return crate::keeper::client::wait_unlocked(&hub).await;
    }
    if hub.store.secret_key.locked().is_some() {
        return Ok(());
    }
    // The read's own prompt is bounded too; this margin covers the D-Bus calls around it.
    let wait = PROMPT_TIMEOUT + Duration::from_secs(5);
    let Ok(guard) = Arc::clone(&hub.store.vault_unlock).try_lock_owned() else {
        let _ = tokio::time::timeout(wait, hub.store.vault_unlock.lock()).await;
        return if hub.store.secret_key.locked().is_some() { Ok(()) } else { Err(unavailable()) };
    };
    let read = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        if hub.store.secret_key.locked().is_some() {
            return Ok(());
        }
        let key = read_key(&hub.store)?;
        *hub.store.secret_key.locked() = Some(key);
        Ok(())
    });
    tokio::time::timeout(wait, read).await.map_err(|_| unavailable())??
}

/// Whether nothing would ask the user to unlock the credential store: the vault is open, or a cloud computer's keeper
/// holds it. Work nobody asked for (at start, on a timer) leaves a closed one shut, so no keychain prompt comes up
/// unasked.
pub fn is_open(store: &Store) -> bool {
    is_managed(store) || store.secret_key.locked().is_some()
}

/// Where a folder key (`key_in_folder`) is kept.
fn key_file() -> std::path::PathBuf {
    crate::service::data_dir().join("vault.key")
}

fn read_key(store: &Store) -> Result<Zeroizing<Vec<u8>>> {
    let path = key_file();
    let in_folder = key_in_folder(
        Environment::current(),
        std::env::var("CODYNC_VAULT").ok().as_deref(),
        path.try_exists()?,
        store.kv_read("vault.initialized")?.is_some(),
    );
    let key = if in_folder { folder_key(&path)? } else { keyring_key(store)? };
    if key.len() != 32 {
        bail!("Invalid credential key.");
    }
    store.kv_set("vault.initialized", "true")?;
    Ok(Zeroizing::new(key))
}

/// `CODYNC_VAULT=folder`, for data that gets thrown away (tests, worktree sandboxes): the key sits beside the
/// data and goes with it, and the credential store never hears of this host. Only file permissions protect
/// it, so a production build ignores the switch. Data already sealed with a credential store key stays there:
/// it is initialized with no key file (a sandbox from before the switch, or one given a copy of a host's database).
fn key_in_folder(env: Environment, switch: Option<&str>, file_exists: bool, initialized: bool) -> bool {
    env == Environment::Dev && switch == Some("folder") && (file_exists || !initialized)
}

fn folder_key(path: &std::path::Path) -> Result<Vec<u8>> {
    match std::fs::read(path) {
        Ok(key) => Ok(key),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = new_key()?;
            crate::remote::identity::write_private(path, &key)?;
            Ok(key)
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn new_key() -> Result<Vec<u8>> {
    let mut key = vec![0; 32];
    getrandom::fill(&mut key).map_err(|_| anyhow!("could not generate credential key"))?;
    Ok(key)
}

fn keyring_key(store: &Store) -> Result<Vec<u8>> {
    let id = if let Some(id) = store.kv_read("vault.id")? {
        id
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        store.kv_set("vault.id", &id)?;
        id
    };
    #[cfg(target_os = "linux")]
    unlock_secret_service().map_err(|_| unavailable())?;
    let entry = keyring::Entry::new(SERVICE, &id).map_err(|_| unavailable())?;
    match entry.get_secret() {
        Ok(key) => Ok(key),
        Err(keyring::Error::NoEntry) => {
            if store.kv_read("vault.initialized")?.is_some() {
                bail!(
                    "The key to this computer's saved credentials is missing, as after moving Codync's data to a new computer. Restore the old keychain, or reset saved credentials on that computer (the desktop app's Settings, under Computers) and enter them again."
                );
            }
            let key = new_key()?;
            entry.set_secret(&key).map_err(|_| unavailable())?;
            Ok(key)
        }
        Err(_) => Err(unavailable()),
    }
}

/// Forgets every sealed record and the key they were sealed with: for a computer whose key is gone (its data moved
/// here without its keychain), whose records nothing can open again. The next unlock makes a new key, and the user
/// enters the credentials again. Returns how many records went.
pub async fn reset(hub: Arc<crate::hub::Hub>) -> Result<usize> {
    if is_managed(&hub.store) {
        bail!("A Codync Cloud computer keeps its credentials in its keeper; there is nothing to reset here.");
    }
    // No unlock reads the old key while its records go.
    let _reading = Arc::clone(&hub.store.vault_unlock).lock_owned().await;
    let removed = tokio::task::spawn_blocking(move || -> Result<_> {
        let store = &hub.store;
        // Held throughout: a `write` meanwhile would seal a record with the key being forgotten.
        let mut key = store.secret_key.locked();
        *key = None;
        let removed = store.kv_delete_values(PREFIX)?;
        // The old keyring item stays: a copy of this database elsewhere may still use it, and a new id never reads it.
        store.kv_delete("vault.id")?;
        store.kv_delete("vault.initialized")?;
        let path = key_file();
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
        }
        Ok(removed)
    })
    .await??;
    tracing::info!(removed, "saved credentials reset");
    Ok(removed)
}

/// keyring keeps its item in the default collection and prompts to unlock it with no
/// time limit. Unlocking it first, with one, means keyring never prompts itself.
#[cfg(target_os = "linux")]
fn unlock_secret_service() -> Result<(), dbus_secret_service::Error> {
    use dbus_secret_service::{EncryptionType, SecretService};
    let service = SecretService::connect_with_max_prompt_timeout(EncryptionType::Plain, PROMPT_TIMEOUT.as_secs())?;
    match service.get_default_collection() {
        Ok(collection) => collection.ensure_unlocked(),
        // No default collection: keyring reports that without prompting.
        Err(_) => Ok(()),
    }
}

/// The vault is closed: nothing opened it since the host started, or the credential store didn't.
#[derive(Debug)]
pub struct Locked;

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "Secure credential storage is locked or unavailable. Unlock Keychain on macOS, or start and unlock a Secret Service keyring in this Linux user's D-Bus session (Windows keeps it in Credential Manager). Credentials are never saved as plain text.",
        )
    }
}

impl std::error::Error for Locked {}

fn unavailable() -> anyhow::Error {
    Locked.into()
}

/// Whether `slot` holds a record, answered without opening the vault.
pub fn saved(store: &Store, slot: &str) -> Result<bool> {
    if is_managed(store) {
        return crate::keeper::client::has(store, slot);
    }
    Ok(store.kv_read(slot)?.is_some())
}

pub fn read(store: &Store, slot: &str) -> Result<Option<String>> {
    if is_managed(store) {
        return crate::keeper::client::reveal(store, slot);
    }
    let Some(raw) = store.kv_read(slot)? else {
        return Ok(None);
    };
    let Some(sealed) = raw.strip_prefix(PREFIX) else {
        // Move existing host configuration into the vault before returning it.
        write(store, slot, &raw)?;
        return Ok(Some(raw));
    };
    let key = store.secret_key.locked();
    let key = key.as_ref().ok_or_else(unavailable)?;
    Ok(Some(String::from_utf8(open(key, slot.as_bytes(), sealed)?.to_vec())?))
}

pub fn write(store: &Store, slot: &str, value: &str) -> Result<()> {
    if is_managed(store) {
        return crate::keeper::client::put(store, slot, value);
    }
    let key = store.secret_key.locked();
    let key = key.as_ref().ok_or_else(unavailable)?;
    store.kv_set(slot, &format!("{PREFIX}{}", seal(key, slot.as_bytes(), value.as_bytes())?))
}

/// Deletes `slot`'s record. Needs no open vault: nothing is read.
pub fn delete(store: &Store, slot: &str) -> Result<()> {
    if is_managed(store) {
        return crate::keeper::client::delete(store, slot);
    }
    store.kv_delete(slot)
}

/// Seals `plain` with the 32-byte `key` (XChaCha20-Poly1305, a random nonce), bound to `aad`: base64 of the nonce
/// and the ciphertext. The keeper seals its records the same way.
pub(crate) fn seal(key: &[u8], aad: &[u8], plain: &[u8]) -> Result<String> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).map_err(|_| unavailable())?;
    let mut nonce = [0; 24];
    getrandom::fill(&mut nonce).map_err(|_| anyhow!("could not generate credential nonce"))?;
    let sealed = cipher
        .encrypt(&nonce.into(), Payload { msg: plain, aad })
        .map_err(|_| anyhow!("could not encrypt credentials"))?;
    let bytes: Vec<u8> = nonce.into_iter().chain(sealed).collect();
    Ok(STANDARD.encode(bytes))
}

/// Opens what [`seal`] made with the same `key` and `aad`; anything else fails.
pub(crate) fn open(key: &[u8], aad: &[u8], sealed: &str) -> Result<Zeroizing<Vec<u8>>> {
    let bytes = STANDARD.decode(sealed).map_err(|_| anyhow!("invalid encrypted credential record"))?;
    if bytes.len() < 24 {
        bail!("invalid encrypted credential record");
    }
    let cipher = XChaCha20Poly1305::new_from_slice(key).map_err(|_| unavailable())?;
    let plain = cipher
        .decrypt(
            &XNonce::try_from(&bytes[..24]).map_err(|_| anyhow!("invalid credential nonce"))?,
            Payload { msg: &bytes[24..], aad },
        )
        .map_err(|_| anyhow!("could not decrypt credentials; the stored record was preserved"))?;
    Ok(Zeroizing::new(plain))
}
