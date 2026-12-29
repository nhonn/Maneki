//! What runs on this computer, and what of it a host restart would cut off: an update waits only for that.

use super::{BotStatus, Hub};
use crate::LockExt;
use crate::agent::shim;
use crate::analytics::Refused;
use crate::chat::work;

/// Work a host restart now would cut off ([`Hub::cut_off`]).
#[derive(Debug, PartialEq, Eq)]
pub enum CutOff {
    /// A setup in a terminal: an install, a sign-in.
    Setup,
    /// A bot's or a thread's, by what it is called.
    Work(String),
}

impl CutOff {
    /// Why an update asked for now doesn't start (`host_update_installed`'s `error`: `setup_running`, `bot_working`).
    pub fn refusal(&self) -> anyhow::Error {
        match self {
            Self::Setup => Refused::error(
                "setup_running",
                "An install or a sign-in is running on this computer. Update it once that's done.",
            ),
            Self::Work(name) => Refused::error(
                "bot_working",
                format!("“{name}” is working and an update would interrupt it. Update this computer once it's done."),
            ),
        }
    }
}

impl Hub {
    /// Whether something runs: a turn, a thread whose task waits between turns, a setup in a terminal. A cloud computer
    /// stays awake for it.
    pub fn busy(&self) -> bool {
        self.terms.busy() || !self.at_work().is_empty()
    }

    /// What of that a host restart now would cut off, if anything. The work of an agent the next host takes over isn't:
    /// its shim's record is there only while nothing ties the agent to this host (`shim::Tie`).
    pub fn cut_off(&self) -> Option<CutOff> {
        if self.terms.busy() {
            return Some(CutOff::Setup);
        }
        let id = self.at_work().into_iter().find(|id| !shim::left_running(&self.store, id))?;
        let row = self.store.bot(&id).ok().flatten();
        Some(CutOff::Work(row.map_or_else(|| "A bot".into(), |row| work::side_name(&self.store, &row.config))))
    }

    /// Whose turn runs, and whose thread's task waits between turns. A bot's own chat whose card waits between turns is
    /// neither: a choice left open holds nothing up.
    fn at_work(&self) -> Vec<String> {
        let waits = |id: &str, status| status == BotStatus::NeedsYou && crate::store::is_side_id(id);
        let runtime = self.runtime.locked();
        runtime.iter().filter(|(id, r)| r.turn_runs() || waits(id, r.status)).map(|(id, _)| id.clone()).collect()
    }
}
