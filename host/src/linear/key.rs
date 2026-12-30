//! The Linear API key, and how a request reaches Linear: straight there with the key, or, on a Codync Cloud computer,
//! through its keeper (`crate::keeper`), which adds the key and never gives it back.

use crate::keeper::client;
use crate::keeper::record::{Keep, Record};
use crate::market::vault;
use crate::remote::managed::is_managed;
use crate::store::Store;
use anyhow::{Context as _, Result};

const SLOT: &str = "linear";
/// Its slot in a cloud computer's keeper.
const PROXIED: &str = "linear:api";
const LINEAR: &str = "https://api.linear.app";

/// Where requests go, and the key they carry (none through the keeper, which adds it).
pub struct Access {
    base: String,
    key: Option<String>,
}

impl Access {
    /// Straight to Linear with `key`, saved or not.
    pub fn with(key: &str) -> Self {
        Self { base: LINEAR.to_owned(), key: Some(key.to_owned()) }
    }

    /// A request to Linear's GraphQL API. A personal key goes as it is, without `Bearer`.
    pub fn request(&self) -> reqwest::RequestBuilder {
        let request = crate::http().post(format!("{}/graphql", self.base));
        match &self.key {
            Some(key) => request.header(reqwest::header::AUTHORIZATION, key),
            None => request,
        }
    }
}

/// How to reach Linear with the key saved here. The vault must be open.
pub fn access(store: &Store) -> Result<Access> {
    if is_managed(store) {
        return Ok(Access { base: client::short_grant(store, PROXIED)?, key: None });
    }
    let key = vault::read(store, SLOT)?.filter(|key| !key.is_empty()).context("Connect Linear in Settings first.")?;
    Ok(Access::with(&key))
}

pub fn save(store: &Store, key: &str) -> Result<()> {
    if is_managed(store) {
        let record = Record::header(LINEAR, "authorization", key.to_owned());
        return client::put_proxied(store, PROXIED, &record, &Keep::default());
    }
    vault::write(store, SLOT, key)
}

pub fn remove(store: &Store) -> Result<()> {
    vault::delete(store, if is_managed(store) { PROXIED } else { SLOT })
}
