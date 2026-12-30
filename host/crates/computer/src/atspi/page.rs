//! What a document says of itself on the accessibility bus.

use anyhow::{Result, ensure};
use std::collections::HashMap;

/// The address of the web page a document is, among its `attributes`: `DocURL` from Firefox, `URI` from Chromium and
/// other browsers. `None` for a document that is no web page: an office app's, or a window of Firefox's own, which is
/// one at a `chrome:` address. A page may give itself any role, so its address is what tells; one whose role does say
/// it's a page (`page_role`) but that has no address fails.
pub(super) fn address(attributes: &HashMap<String, String>, page_role: bool) -> Result<Option<&str>> {
    let address = ["DocURL", "URI"].iter().find_map(|name| attributes.get(*name)).map(String::as_str);
    let address = address.filter(|address| !address.is_empty() && !address.starts_with("chrome:"));
    ensure!(address.is_some() || !page_role, "the web page doesn't say its address");
    Ok(address)
}
