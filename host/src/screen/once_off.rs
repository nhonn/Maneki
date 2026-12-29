//! Once, on GNOME and KDE: Remote screen turned off by hand used to keep bots from acting there too, and no longer does.
//! So nobody gets that silently, the bots that had **Use the computer** on have it turned off, and their chat says so.

use crate::LockExt;
use crate::hub::Hub;
use anyhow::Result;
use serde_json::json;
use std::sync::Arc;

const DONE: &str = "screen_apart_from_bots";

/// Runs it on the first portal desktop this computer has with this version. True once it's done.
pub(super) fn run(hub: &Arc<Hub>) -> bool {
    if hub.store.kv_get(DONE).is_some() {
        return true;
    }
    let off = *hub.screen.enabled.locked() == Some(false);
    let done = if off { turn_off(hub) } else { Ok(0) }.and_then(|bots| {
        hub.store.kv_set(DONE, "1")?;
        Ok(bots)
    });
    match done {
        Ok(bots) => {
            if bots > 0 {
                tracing::info!(bots, "turned Use the computer off where Remote screen was off");
                crate::analytics::computer_use_turned_off(hub, bots);
            }
            true
        }
        Err(error) => {
            tracing::warn!(
                error = format!("{error:#}"),
                "couldn't turn Use the computer off where Remote screen was off"
            );
            false
        }
    }
}

fn turn_off(hub: &Arc<Hub>) -> Result<usize> {
    let on: Vec<String> = hub
        .store
        .bots()?
        .into_iter()
        .filter(|row| !row.deleted && row.config.computer)
        .map(|row| row.config.id)
        .collect();
    let text = format!(
        "Remote screen no longer stops bots on {}, so Use the computer was turned off for this bot. Turn it on to let it work while Remote screen is off.",
        crate::remote::managed::computer_name(&hub.store)
    );
    for bot in &on {
        if let Err(error) = hub.update_bot(&json!({"id": bot, "computer": false})) {
            // Its form has something else to fix, like a folder that is gone: that mustn't keep the switch on.
            tracing::warn!(bot, error = format!("{error:#}"), "turning only its computer switch off");
            switch_off(hub, bot)?;
        }
        super::notice(hub, bot, &text);
    }
    Ok(on.len())
}

/// Saves `bot`'s switch alone. Each of its calls reads it there.
fn switch_off(hub: &Arc<Hub>, bot: &str) -> Result<()> {
    {
        let _g = hub.emit_lock.locked();
        let Some(mut row) = hub.store.bot(bot)? else { return Ok(()) };
        row.config.computer = false;
        hub.store.save_bot(&row.config)?;
    }
    hub.emit_bot(bot);
    Ok(())
}
