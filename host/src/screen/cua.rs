//! Bots' way to the computer-use driver (`maneki_computer::cua`). On macOS Codync Screen runs it
//! (`cua-driver mcp --direct --embedded`) on a pipe only Codync Screen holds, and the host reaches it through Codync
//! Screen (`driverTools`, `driverCall`): macOS counts its Accessibility and Screen Recording use as Codync Screen's, and
//! no socket exists that another process of this user could use to act with those grants. On Windows and Linux the host
//! runs one daemon for every bot.

use super::Screen;
use anyhow::Result;
#[cfg(target_os = "macos")]
use maneki_computer::cua::CALL_TIMEOUT;
pub(super) use maneki_computer::cua::{offered, read_only};
#[cfg(target_os = "macos")]
use maneki_screen_protocol::{DriverCall, DriverTools};
use serde_json::Value;

/// The daemon's socket folder, or pipe: Codync and Codync Dev never share one.
#[cfg(not(target_os = "macos"))]
pub(super) fn daemon() -> maneki_computer::cua::Daemon {
    let name = match crate::environment::Environment::current() {
        crate::environment::Environment::Main => "maneki-cua",
        crate::environment::Environment::Dev => "maneki-dev-cua",
    };
    maneki_computer::cua::Daemon::new(crate::service::data_dir(), name)
}

#[cfg(not(target_os = "macos"))]
fn driver(screen: &Screen) -> &maneki_computer::cua::Daemon {
    &screen.driver
}

#[cfg(target_os = "macos")]
fn driver(screen: &Screen) -> &Screen {
    screen
}

/// The driver Codync Screen runs, so its grants are the ones that count.
#[cfg(target_os = "macos")]
impl maneki_computer::cua::Driver for Screen {
    async fn list(&self) -> Result<Vec<Value>> {
        Ok(self.link()?.call_within(&DriverTools {}, CALL_TIMEOUT).await?.tools)
    }

    async fn call(&self, _session: &str, name: &str, args: Value) -> Result<Value> {
        let call = DriverCall { name: name.to_owned(), arguments: args };
        self.link()?.call_within(&call, CALL_TIMEOUT).await
    }
}

pub(super) async fn tools(screen: &Screen) -> Vec<Value> {
    maneki_computer::cua::tools(driver(screen)).await
}

/// Runs one driver tool for `bot`: `{content, isError?}` for the agent.
pub(super) async fn call(screen: &Screen, bot: &str, name: &str, args: Value) -> Result<Value> {
    maneki_computer::cua::call(driver(screen), &session(bot), name, args).await
}

/// The driver session a bot's calls run in, which no other bot's calls can replace.
fn session(bot: &str) -> String {
    format!("maneki-{bot}")
}
