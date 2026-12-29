//! The roster's order: where the user dragged each bot and, with automatic order on, the bot with
//! the newest message moved to the top.

use super::Hub;
use crate::LockExt;
use crate::store::{BotRow, Entry};
use anyhow::Result;

/// The `kv` key of the automatic order switch: "1" when on.
const AUTO_ORDER: &str = "autoOrderBots";

impl Hub {
    /// Puts `ids` (the roster as shown, top first) in that order. Unknown and deleted ids are
    /// skipped; bots left out (hidden ones) keep their place.
    pub fn reorder_bots(&self, ids: &[String]) -> Result<()> {
        for (position, id) in (0_i64..).zip(ids) {
            {
                // Read and save under one lock: an edit in between would otherwise be written back.
                let _g = self.emit_lock.locked();
                let Some(mut row) = self.store.bot(id)?.filter(|r| !r.deleted) else { continue };
                if row.config.position == position {
                    continue;
                }
                row.config.position = position;
                self.store.save_bot(&row.config)?;
            }
            self.emit_bot(id);
        }
        Ok(())
    }

    /// Whether a bot moves to the top of the roster when it gets a new message.
    pub fn auto_order(&self) -> bool {
        self.switch(AUTO_ORDER)
    }

    /// Apps connected now hear the switch as an `autoOrder` event, the others in their next `hello`.
    pub fn set_auto_order(&self, on: bool) -> Result<()> {
        self.set_switch(AUTO_ORDER, "autoOrder", on)
    }

    /// With automatic order on, puts the chat `entry` is in on top of the roster when `entry` is a message
    /// its preview shows (`Store::last_message`): the user's, or an agent's finished reply. Dragging still
    /// works; the chat's next message moves it again.
    pub(crate) fn order_on_message(&self, entry: &Entry) {
        let listed = !crate::store::is_side_id(&entry.bot_id);
        if !listed || !entry.is_message() || !entry.data["call"].is_null() || !self.auto_order() {
            return;
        }
        match self.move_to_top(&entry.bot_id) {
            Ok(true) => self.emit_bot(&entry.bot_id),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(error = format!("{error:#}"), bot = entry.bot_id, "couldn't move the bot to the top");
            }
        }
    }

    /// Gives `id` a position above every other live bot; `false` when it already had one.
    fn move_to_top(&self, id: &str) -> Result<bool> {
        let _g = self.emit_lock.locked();
        let bots = self.store.bots()?;
        let top = top_position(&bots, Some(id));
        let Some(mut row) = bots.into_iter().find(|b| b.config.id == id && !b.deleted) else { return Ok(false) };
        let Some(top) = top.filter(|&t| row.config.position >= t) else { return Ok(false) };
        row.config.position = top - 1;
        self.store.save_bot(&row.config)?;
        Ok(true)
    }

    /// A new bot goes on top once the user has arranged the roster; until then it stays at 0,
    /// so recent activity keeps ordering everything.
    pub(super) fn new_bot_position(&self) -> Result<i64> {
        let bots = self.store.bots()?;
        let arranged = bots.iter().any(|b| !b.deleted && b.config.position != 0);
        Ok(if arranged { top_position(&bots, None).unwrap_or(0) - 1 } else { 0 })
    }
}

/// The lowest position among live bots other than `except`: the top of the roster.
fn top_position(bots: &[BotRow], except: Option<&str>) -> Option<i64> {
    bots.iter().filter(|b| !b.deleted && Some(b.config.id.as_str()) != except).map(|b| b.config.position).min()
}
