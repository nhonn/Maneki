//! The calls of a subagent that the agent shows in the turn without ever saying they ended (Devin,
//! `docs/upstream-agents/devin.md`). It does say when the subagent itself ends, so they end with it instead of spinning
//! until the turn does.

use super::Actor;
use super::turn::tool_open;
use crate::analytics::{self, StepsClosed};
use codync_agent::events::{Subagent, SubagentEnd};
use serde_json::Value;

/// Where a tool entry keeps the id of the subagent that made its call.
const MADE_BY: &str = "subagentId";

/// A subagent, as the turn last heard of it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Heard {
    /// It works on after the turn, so the turn's end says nothing of it.
    background: bool,
    ended: Option<SubagentEnd>,
}

impl Actor {
    /// Takes in what the agent says of a subagent itself: its end is the end of every call it left open.
    pub(super) fn hear_of_subagent(&mut self, said: &Subagent) {
        let Some(id) = &said.id else { return };
        let heard = self.subagents.entry(id.clone()).or_default();
        heard.background = said.background.unwrap_or(heard.background);
        // One that starts again under its id makes calls again.
        heard.ended = said.ended;
        let Some(end) = said.ended else { return };
        let mut closed = 0;
        for entry_id in self.tools.values() {
            if let Some(mut e) = self.hub.store.entry(entry_id)
                && e.data[MADE_BY] == id.as_str()
                && tool_open(&e.data)
            {
                e.data["status"] = end.as_str().into();
                self.hub.set_entry(entry_id, &e.data);
                closed += 1;
            }
        }
        self.report_steps_closed(StepsClosed::WithSubagent, closed);
    }

    /// Keeps on a call's entry which subagent made it. A call that comes after its subagent ended is over too.
    pub(super) fn mark_made_by(&self, data: &mut Value, made_by: Option<String>) {
        if let Some(id) = made_by {
            data[MADE_BY] = id.into();
        }
        let ended = data[MADE_BY].as_str().and_then(|id| self.subagents.get(id)?.ended);
        if let Some(end) = ended
            && tool_open(data)
        {
            data["status"] = end.as_str().into();
            self.report_steps_closed(StepsClosed::Late, 1);
        }
    }

    /// Whether the turn's end finds this call open though its subagent can't have outlived the turn: the agent never
    /// said that it ended.
    pub(super) fn end_unheard(&self, data: &Value) -> bool {
        data[MADE_BY].as_str().is_some_and(|id| !self.subagents.get(id).is_some_and(|heard| heard.background))
    }

    pub(super) fn report_steps_closed(&self, when: StepsClosed, steps: usize) {
        if steps > 0 {
            analytics::subagent_steps_closed(&self.hub, &self.cfg.backend, when, steps);
        }
    }
}
