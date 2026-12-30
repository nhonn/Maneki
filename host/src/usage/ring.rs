//! The plan window a thread's header ring shows (`work[].plan`): how much of its plan the account the thread runs on
//! has used. The weekly window, the one Claude's apps lead with and the one that changes slowly enough to read at a
//! glance; but once another window that holds the thread back (the 5-hour one, the model's own week) is past
//! [`NEAR_PERCENT`] and fuller than the week, that one, since it is what will stop the thread first.

use super::{Checked, Usage, Window, running};
use serde::{Deserialize, Serialize};

/// Past this the ring turns amber: a look, not a brake (the brakes go by the percents each bot sets).
const NEAR_PERCENT: f64 = 75.0;

/// How close the ring's window is to its limit, which its color follows: ink, amber, coral.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    /// Room left.
    Low,
    /// Past [`NEAR_PERCENT`].
    Near,
    /// Used up: the thread can't run on it until it resets.
    Exhausted,
}

/// The ring of one thread: its window, the whole percent used, and whether the reading is current.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Ring {
    /// The window's id (`seven_day`, `five_hour`, `seven_day_opus`, Codex's `secondary`…).
    pub id: String,
    /// Its name as the Usage tab shows it ("Weekly", "5-hour", "Weekly Opus").
    pub label: String,
    /// Whole percent used, 0 to 100.
    pub percent: u8,
    pub level: Level,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
    /// The agent's checks fail since its last reading, which this is: the Usage tab's "Out of date".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub out_of_date: bool,
}

/// Whether `w` is a plan's whole week: Claude's `seven_day`, Gemini's `weekly`/`weekly_all`, Antigravity's week of the
/// limit Claude and GPT models share (`claude_seven_day`; its Gemini week is `seven_day`), Codex's window that lasts a
/// week (named by its length, either `primary` or `secondary`). A model's own week is not the whole plan's.
fn weekly(w: &Window) -> bool {
    matches!(w.id.as_str(), "seven_day" | "claude_seven_day" | "weekly" | "weekly_all") || w.label == "Weekly"
}

impl Usage {
    /// The ring of a thread running `model` on `backend`'s login `profile` (none: the default one), at `now`; none
    /// when the computer has no reading of that login's plan, none that is a limit still running, or the user turned
    /// the agent's usage off (as the Usage tab and the thread's Usage sheet then show none of it).
    pub fn ring(&self, backend: &str, profile: Option<&str>, model: &str, now: i64) -> Option<Ring> {
        if self.hidden(maneki_agent::backends::agent_id(backend)) {
            return None;
        }
        let (windows, checked) = self.plan_for(backend, profile, model)?;
        ring_of(&windows, checked, now)
    }
}

fn ring_of(windows: &[Window], checked: Checked, now: i64) -> Option<Ring> {
    let limits: Vec<&Window> = windows.iter().filter(|w| running(w, now)).collect();
    let tightest = limits.iter().copied().max_by(|a, b| a.percent.total_cmp(&b.percent))?;
    let week = limits.iter().copied().find(|w| weekly(w));
    let shown = match week {
        Some(week) if !(tightest.percent > NEAR_PERCENT && tightest.percent > week.percent) => week,
        _ => tightest,
    };
    let percent = shown.percent.clamp(0.0, 100.0);
    let level = if percent >= 100.0 {
        Level::Exhausted
    } else if percent > NEAR_PERCENT {
        Level::Near
    } else {
        Level::Low
    };
    Some(Ring {
        id: shown.id.clone(),
        label: shown.label.clone(),
        // Floor, so the ring reads 100 only once the window is used up.
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=100 above")]
        percent: percent.floor() as u8,
        level,
        resets_at: shown.resets_at,
        out_of_date: checked.failed_at.is_some(),
    })
}
