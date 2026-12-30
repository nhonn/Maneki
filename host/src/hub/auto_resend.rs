//! *Resend when the limit resets*: when every agent of a chat's or thread's chain rests, its turn waits and goes out
//! again by itself once the first of them recovers (`agent::bot::resend`), rather than failing. On by default; one
//! switch for the computer, kept here so every device of the account shows the same choice.

use super::Hub;
use anyhow::Result;

/// The `kv` key that turns it off: "1" when off, so a computer that never chose has it on.
const AUTO_RESEND_OFF: &str = "autoResendOff";

impl Hub {
    /// Whether a turn every agent rests for waits to go out again when the first one recovers.
    pub fn auto_resend(&self) -> bool {
        !self.switch(AUTO_RESEND_OFF)
    }

    /// Apps connected now hear it as an `autoResend` event, the others in their next `hello`.
    pub fn set_auto_resend(&self, on: bool) -> Result<()> {
        if on { self.store.kv_delete(AUTO_RESEND_OFF) } else { self.store.kv_set(AUTO_RESEND_OFF, "1") }?;
        let _ = self.events.send(serde_json::json!({"type": "autoResend", "enabled": on}));
        Ok(())
    }
}
