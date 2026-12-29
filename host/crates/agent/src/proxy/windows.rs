//! Reading Windows' system proxy: the user's Internet Settings, where Windows Settings and proxy tools (Clash,
//! `v2rayN`) keep it. Browsers and `WinINet` programs follow it; agents built on Node.js, Rust or Go read only the
//! `*_proxy` variables, so it reaches them as those.

use super::SystemProxy;

#[cfg(windows)]
const INTERNET_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

/// The system proxy, or `None` when it is off or can't be read. A setup script (`AutoConfigURL`) isn't run.
#[cfg(windows)]
pub(super) fn system() -> Option<SystemProxy> {
    read(INTERNET_SETTINGS)
}

/// The proxy that the settings under the user's registry key `path` describe.
#[cfg(windows)]
fn read(path: &str) -> Option<SystemProxy> {
    let key = windows_registry::CURRENT_USER.open(path).ok()?;
    // Turning the proxy off leaves the other two values as they were.
    if key.get_u32("ProxyEnable").ok()? == 0 {
        return None;
    }
    Some(parse(&key.get_string("ProxyServer").ok()?, &key.get_string("ProxyOverride").unwrap_or_default()))
}

/// `ProxyServer` (one `host:port` for every protocol, or `http=host:port;https=host:port;socks=host:port`) and
/// `ProxyOverride` (hosts that go direct, split by `;`) as a [`SystemProxy`].
fn parse(server: &str, overrides: &str) -> SystemProxy {
    let mut proxy = SystemProxy::default();
    for entry in server.split([';', ' ']).filter(|e| !e.is_empty()) {
        match entry.split_once('=') {
            None if entry.starts_with("socks") => proxy.socks = true,
            None => {
                proxy.http = address(entry);
                proxy.https.clone_from(&proxy.http);
            }
            Some((protocol, at)) => match protocol.to_ascii_lowercase().as_str() {
                "http" => proxy.http = address(at),
                "https" => proxy.https = address(at),
                "socks" => proxy.socks = true,
                _ => {}
            },
        }
    }
    // `<local>` (every name without a dot) can't be said in `no_proxy`; loopback is added to it anyway.
    let hosts = overrides.split(';').map(str::trim).filter(|e| !e.is_empty() && !e.starts_with('<'));
    proxy.exceptions = hosts.map(|host| address_range(host).unwrap_or_else(|| host.to_owned())).collect();
    proxy
}

/// An entry's `host:port`, whether or not it is written as a URL. Port 80 when it names none, as `WinINet` takes it.
fn address(entry: &str) -> Option<String> {
    let url = if entry.contains("://") { entry.to_owned() } else { format!("http://{entry}") };
    super::proxy_host(&url)
}

/// An address wildcard (`192.168.*`, as proxy tools write private networks) as the CIDR range `no_proxy` takes.
fn address_range(host: &str) -> Option<String> {
    let octets: Vec<&str> = host.strip_suffix(".*")?.split('.').filter(|o| *o != "*").collect();
    let numbers = octets.len() < 4 && octets.iter().all(|o| o.parse::<u8>().is_ok());
    numbers.then(|| format!("{}{}/{}", octets.join("."), ".0".repeat(4 - octets.len()), octets.len() * 8))
}
