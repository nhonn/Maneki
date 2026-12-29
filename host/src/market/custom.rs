//! Custom connectors: a command line or a URL the user describes and names.

use super::{Connector, add_connector, connectors, ensure_name_available, oauth, unique_id};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::collections::BTreeMap;

/// A connector you describe yourself: a command line or an https URL.
pub async fn add_custom_connector(store: &crate::store::Store, b: &Value) -> Result<Value> {
    let name =
        b["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("`name` is required"))?;
    let all = connectors(store)?;
    ensure_name_available(name, &all, None)?;
    let c = custom(name, b, &all).await?;
    add_connector(store, c)
}

/// A connector from `{command, args?, env?}` or `{url, headers?}`. A command without
/// `args` is split like this computer's shell would (quotes work).
pub(super) async fn custom(name: &str, b: &Value, all: &[Connector]) -> Result<Connector> {
    let map = |v: &Value| -> BTreeMap<String, String> {
        v.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect()
    };
    let mut c = Connector {
        id: unique_id(name, &all.iter().map(|c| c.id.clone()).collect::<Vec<_>>()),
        name: name.to_owned(),
        description: b["description"].as_str().unwrap_or_default().to_owned(),
        registry_name: None,
        command: None,
        args: vec![],
        env: map(&b["env"]),
        url: None,
        headers: map(&b["headers"]),
        oauth: None,
        auth_revision: String::new(),
    };
    let url =
        ["url", "serverUrl", "httpUrl"].iter().find_map(|k| b[*k].as_str()).map(str::trim).filter(|s| !s.is_empty());
    if let Some(url) = url {
        validate_url(url)?;
        if oauth::required(url, &c.headers).await {
            c.oauth = Some(oauth::OAuth::default());
        }
        c.url = Some(url.to_owned());
        return Ok(c);
    }
    let line = b["command"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("Enter a command or a URL."))?;
    (c.command, c.args) = super::command_line::split_command(line, b.get("args"))?;
    Ok(c)
}

pub(super) fn validate_url(raw: &str) -> Result<()> {
    let url = reqwest::Url::parse(raw).map_err(|_| anyhow!("The server's URL isn't valid."))?;
    let loopback = url.host_str().is_some_and(|h| {
        h == "localhost" || h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    });
    if !(url.scheme() == "https" || url.scheme() == "http" && loopback) || url.host_str().is_none() {
        bail!("Use https, or http for a server on this computer.");
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        bail!("The server's URL can't contain a username, a password or a # part.");
    }
    Ok(())
}
