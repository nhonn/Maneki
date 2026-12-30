//! *Show bot threads' status*: whether the apps' Threads lists show the status marks of threads a bot started
//! ([notification dots](../../../docs/design/notification-dots.md#show-bot-threads-status)). Off by default; kept here
//! so every device of the account shows the same choice. Bot-started threads never notify, whatever it says.

use super::Hub;
use anyhow::Result;

/// The `kv` key of the switch: "1" when on.
const BOT_THREAD_STATUS: &str = "botThreadStatus";

impl Hub {
    /// Whether the Threads lists show bot-started threads' status marks.
    pub fn bot_thread_status(&self) -> bool {
        self.switch(BOT_THREAD_STATUS)
    }

    /// Apps connected now hear the switch as a `botThreadStatus` event, the others in their next `hello`.
    pub fn set_bot_thread_status(&self, on: bool) -> Result<()> {
        self.set_switch(BOT_THREAD_STATUS, "botThreadStatus", on)
    }
}
