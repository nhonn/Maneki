//! Saved sign-ins for websites and apps. A bot asks for one with `request_login` (a
//! secure card the user fills in), then `type_login` types it into the focused field;
//! the password reaches the screen, never the bot. Stored encrypted in the vault.
use crate::store::Store;
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const SLOT: &str = "logins";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Login {
    pub id: String,
    /// A domain (`github.com`) or an app name (`Slack`).
    pub site: String,
    #[serde(default)]
    pub username: String,
    /// The password, or an `op://` reference resolved when it's typed.
    pub password: String,
}

impl Login {
    /// Everything but the password.
    pub fn public(&self) -> Value {
        json!({"id": self.id, "site": self.site, "username": self.username})
    }
}

pub fn all(store: &Store) -> Result<Vec<Login>> {
    Ok(match super::vault::read(store, SLOT)? {
        Some(s) if !s.is_empty() => serde_json::from_str(&s)?,
        _ => vec![],
    })
}

fn save_all(store: &Store, items: &[Login]) -> Result<()> {
    super::vault::write(store, SLOT, &serde_json::to_string(items)?)
}

pub fn get(store: &Store, id: &str) -> Result<Login> {
    all(store)?
        .into_iter()
        .find(|l| l.id == id)
        .ok_or_else(|| anyhow!("no saved login `{id}`; ask for one with request_login"))
}

pub fn list(store: &Store) -> Result<Value> {
    Ok(json!({"items": all(store)?.iter().map(Login::public).collect::<Vec<_>>()}))
}

/// `https://www.GitHub.com/login` → `github.com`; an app name stays as typed.
pub fn normalize_site(site: &str) -> String {
    let s = site.trim();
    let s = s.split_once("://").map_or(s, |(_, rest)| rest);
    let s = s.split(['/', '?', '#']).next().unwrap_or(s);
    let s = s.rsplit_once('@').map_or(s, |(_, host)| host);
    s.strip_prefix("www.").unwrap_or(s).to_lowercase()
}

/// Saves a login, replacing the one for the same site and username.
pub fn save(store: &Store, site: &str, username: &str, password: &str) -> Result<Login> {
    let site = normalize_site(site);
    if site.is_empty() || site.len() > 200 {
        bail!("give the website or app this login is for");
    }
    if password.is_empty() || password.len() > 4096 || username.len() > 512 {
        bail!("invalid password");
    }
    let mut items = all(store)?;
    let username = username.trim().to_owned();
    let login = if let Some(l) = items.iter_mut().find(|l| l.site == site && l.username == username) {
        password.clone_into(&mut l.password);
        l.clone()
    } else {
        let taken: Vec<String> = items.iter().map(|l| l.id.clone()).collect();
        let l = Login { id: super::unique_id(&site, &taken), site, username, password: password.to_owned() };
        items.push(l.clone());
        l
    };
    save_all(store, &items)?;
    Ok(login)
}

pub fn remove(store: &Store, id: &str) -> Result<()> {
    let mut items = all(store)?;
    items.retain(|l| l.id != id);
    save_all(store, &items)
}

/// Whether a login is a website's (`github.com`, `localhost:3000`), not an app's (`slack`).
pub fn is_website(site: &str) -> bool {
    site.contains('.') || host_and_port(site).1.is_some()
}

/// `10.0.0.1:8006` → `10.0.0.1` and 8006; no port when the site names none.
fn host_and_port(site: &str) -> (&str, Option<u16>) {
    site.rsplit_once(':').and_then(|(host, port)| Some((host, Some(port.parse().ok()?)))).unwrap_or((site, None))
}

/// Whether the focused window belongs to the login's site: a website's page, whose host is the site or one of its
/// subdomains (on the site's port, when it names one), or the app of that name. A website's login goes into its pages
/// only, whatever the app is called.
pub fn matches(site: &str, url: Option<&str>, app: &str) -> bool {
    let by_app = !is_website(site) && !app.is_empty() && app.eq_ignore_ascii_case(site);
    let Some(url) = url.filter(|url| !url.is_empty()) else { return by_app };
    // Parsed as a browser would: the site's name elsewhere in the address (a path, a fragment, a
    // `data:` page's content, a user name) is not the page's host.
    let Ok(page) = url::Url::parse(url) else { return false };
    match page.host_str() {
        Some(host) => {
            let (site, port) = host_and_port(site);
            // An international name as the address spells it (`bücher.de` → `xn--bcher-kva.de`).
            let site = url::Host::parse(site).map_or_else(|_| site.to_owned(), |h| h.to_string());
            (host == site || host.ends_with(&format!(".{site}")))
                && port.is_none_or(|port| page.port_or_known_default() == Some(port))
        }
        // An app's own files are judged by the app; any other page without a host (`data:`,
        // `about:`) is anyone's.
        None => page.scheme() == "file" && by_app,
    }
}
