//! Reading the macOS system proxy from the System Configuration framework.

use super::SystemProxy;
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType as _};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;

/// The system proxy, or `None` when the dynamic store can't be read.
pub(super) fn system() -> Option<SystemProxy> {
    let store = system_configuration::dynamic_store::SCDynamicStoreBuilder::new("maneki-agent").build()?;
    Some(parse(&store.get_proxies()?))
}

/// `SCDynamicStoreCopyProxies`' dictionary (what `scutil --proxy` prints) as a [`SystemProxy`].
fn parse(settings: &CFDictionary<CFString, CFType>) -> SystemProxy {
    let value = |key: &str| settings.find(CFString::new(key)).map(|v| v.clone());
    let number = |key: &str| value(key).and_then(|v| v.downcast::<CFNumber>()).and_then(|n| n.to_i64());
    let text = |key: &str| value(key).and_then(|v| v.downcast::<CFString>()).map(|s| s.to_string());
    let proxy = |kind: &str| {
        let host = text(&format!("{kind}Proxy")).filter(|h| !h.is_empty())?;
        let port = number(&format!("{kind}Port"))?;
        (number(&format!("{kind}Enable")) == Some(1))
            .then(|| if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") })
    };
    let exceptions = value("ExceptionsList")
        .and_then(|v| v.downcast::<CFArray>())
        .map(|list| {
            list.iter()
                // SAFETY: a CFArray's items are CF objects it keeps alive; `get_rule` takes a reference of its own.
                .filter_map(|item| unsafe { CFType::wrap_under_get_rule(*item) }.downcast::<CFString>())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    SystemProxy { http: proxy("HTTP"), https: proxy("HTTPS"), socks: proxy("SOCKS").is_some(), exceptions }
}
