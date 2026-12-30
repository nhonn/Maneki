//! Which hosts a sandboxed agent may connect to: the patterns the user lists, and what they match.

use anyhow::{Result, bail};
use std::net::IpAddr;
use url::Host;

/// A domain the user lists, as it is saved: `example.com` (that host alone), `*.example.com` (its subdomains),
/// `**.example.com` (both), or an IP address. A pasted address (`https://example.com/a`) gives its host.
pub(crate) fn checked(text: &str) -> Result<String> {
    let text = text.trim();
    let text = text.split_once("://").map_or(text, |(_, rest)| rest);
    let text = text.split(['/', '?', '#']).next().unwrap_or_default();
    let (stars, name) =
        ["**.", "*."].iter().find_map(|stars| Some((*stars, text.strip_prefix(stars)?))).unwrap_or(("", text));
    // A port is dropped: a listed domain is open on every port.
    let name = match name.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => host,
        _ => name,
    };
    let Some(host) = host(name) else { bail!("“{text}” isn't a domain.") };
    match host.parse::<IpAddr>() {
        Ok(ip) if ip.is_loopback() || ip.is_unspecified() => {
            bail!("{ip} is this computer. Add the port under local ports instead.")
        }
        Ok(_) if !stars.is_empty() => bail!("“{text}” isn't a domain."),
        Ok(_) => return Ok(host),
        Err(_) => {}
    }
    if is_localhost(&host) {
        bail!("localhost is this computer. Add the port under local ports instead.");
    }
    let letters = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if !host.contains('.') || !host.chars().all(letters) || host.split('.').any(str::is_empty) {
        bail!("“{text}” isn't a domain, like registry.npmjs.org or *.example.com.");
    }
    Ok(format!("{stars}{host}"))
}

/// `name` as it is compared: lowercase, international names in their `xn--` form, an IP address however it is written
/// (`0x7f.1`) in its usual one without brackets, no dot at the end.
pub(super) fn host(name: &str) -> Option<String> {
    let name = name.strip_suffix('.').unwrap_or(name);
    let bare = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    match Host::parse(name).ok()? {
        Host::Domain(name) => Some(name).filter(|name| !name.is_empty()),
        Host::Ipv4(ip) => Some(ip.to_string()),
        Host::Ipv6(ip) => Some(ip.to_string()),
    }
}

/// Whether `host` (from [`host`]) names this computer.
pub(super) fn is_localhost(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost")
}

/// Whether `host` (from [`host`]) is one `pattern` names: [`checked`]'s, or one of an agent's own
/// (`codync_agent::network`), where a star may also stand for the start of a name (`*-x.example.com`)
/// and `<region>` for an AWS region.
pub(super) fn matches(pattern: &str, host: &str) -> bool {
    if let Some(domain) = pattern.strip_prefix("**.") {
        return host == domain || under(host, domain);
    }
    if let Some(domain) = pattern.strip_prefix("*.") {
        return under(host, domain);
    }
    let between = |start: &str, end: &str| host.strip_prefix(start).and_then(|rest| rest.strip_suffix(end));
    if let Some((start, end)) = pattern.split_once("<region>") {
        return between(start, end).is_some_and(is_aws_region);
    }
    match pattern.split_once('*') {
        Some((start, end)) => between(start, end).is_some_and(|part| !part.is_empty() && !part.contains('.')),
        None => host == pattern,
    }
}

/// `us-east-1`, `us-gov-west-1`: words of letters, then a number. `s3` and `s3-us-west-2`, where a bucket of anyone's
/// has any name, aren't.
fn is_aws_region(name: &str) -> bool {
    let letters = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase());
    name.rsplit_once('-').is_some_and(|(words, number)| {
        words.contains('-')
            && words.split('-').all(letters)
            && !number.is_empty()
            && number.bytes().all(|b| b.is_ascii_digit())
    })
}

fn under(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain).is_some_and(|start| start.len() > 1 && start.ends_with('.'))
        && host.parse::<IpAddr>().is_err()
}

/// Whether `ip` is on the internet, not this computer, the local network, a tailnet or a cloud's metadata service.
/// 198.18.0.0/15 counts as the internet: Clash's and Surge's fake-IP mode answers every name with one, which their
/// own network interface then takes out.
pub(super) fn is_public(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    let fake = matches!(ip, IpAddr::V4(v4) if matches!(v4.octets(), [198, 18 | 19, ..]));
    fake || crate::icons::public_ip(ip)
}
