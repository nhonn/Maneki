//! Which other models of an agent to try on the same login when one model's own limit is used up. Claude Code
//! counts some models against a weekly limit of their own (`seven_day_opus`, …) beside the login's, so Opus can be
//! out while Sonnet still answers. Other agents' limits aren't per model, so they have no chain.

use serde::{Deserialize, Serialize};

/// A Claude Code model family: what one model's own limit and the chain of models after it are about.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Fable,
    Opus,
    Sonnet,
    Haiku,
}

impl Family {
    const ALL: [Self; 4] = [Self::Fable, Self::Opus, Self::Sonnet, Self::Haiku];

    /// The family of the bot's model (an id or alias) on agent `backend`. No model, or `default`, is Opus: Claude
    /// Code's default. `None` for another agent, or a model this can't place.
    pub fn of(backend: &str, model: Option<&str>) -> Option<Self> {
        if backend != "claude" {
            return None;
        }
        let model = model.map(str::to_ascii_lowercase).filter(|m| !m.is_empty() && m != "default");
        let Some(model) = model else { return Some(Self::Opus) };
        Self::ALL.into_iter().find(|f| model.contains(f.as_str()))
    }

    /// Its alias, which the agent takes as a model id ("opus"); also how it's kept and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fable => "fable",
            Self::Opus => "opus",
            Self::Sonnet => "sonnet",
            Self::Haiku => "haiku",
        }
    }

    /// What the chat calls it: "Opus".
    pub fn name(self) -> &'static str {
        match self {
            Self::Fable => "Fable",
            Self::Opus => "Opus",
            Self::Sonnet => "Sonnet",
            Self::Haiku => "Haiku",
        }
    }

    /// The models to try next, in order, on the same login once this one's own limit is used up.
    pub fn next(self) -> &'static [Self] {
        match self {
            Self::Fable => &[Self::Opus, Self::Sonnet],
            Self::Opus => &[Self::Sonnet],
            Self::Sonnet | Self::Haiku => &[],
        }
    }

    /// The usage window (`usage::Window::id`) that is this model's own limit, not the login's.
    pub fn scoped_window(self) -> Option<&'static str> {
        match self {
            Self::Fable => Some("seven_day_fable"),
            Self::Opus => Some("seven_day_opus"),
            Self::Sonnet => Some("seven_day_sonnet"),
            Self::Haiku => None,
        }
    }
}

/// Whether usage window `id` is one model's own limit rather than the whole login's.
pub fn is_scoped(id: &str) -> bool {
    Family::ALL.iter().any(|f| f.scoped_window() == Some(id))
}

/// A window this full is used up.
#[cfg(feature = "usage")]
const USED_UP: f64 = 99.5;

/// Whether `family`'s own limit is what's used up in `windows` (the login's last reading): its scoped window is,
/// while no limit of the whole login is (then another model wouldn't answer either).
#[cfg(feature = "usage")]
pub fn model_limited(family: Family, windows: &[crate::usage::Window]) -> bool {
    let Some(own) = family.scoped_window() else { return false };
    let used_up = |w: &&crate::usage::Window| w.text.is_none() && w.percent >= USED_UP;
    windows.iter().filter(used_up).any(|w| w.id == own) && !windows.iter().filter(used_up).any(|w| !is_scoped(&w.id))
}

/// The cheapest model of agent `agent_id` (`backends::agent_id`), as an alias the agent itself moves to its newest
/// release, so background jobs that only need a small model run on it. `None` where the agent has no such alias:
/// Codex, Gemini and the others list only versioned ids, which a new release would leave behind.
pub fn cheapest_model(agent_id: &str) -> Option<&'static str> {
    (agent_id == "claude").then_some(Family::Haiku.as_str())
}
