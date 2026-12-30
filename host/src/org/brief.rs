//! What a bot is told of its place: its organization and department, who leads there, and what they work with. In its
//! instructions (`chat::context::render`), and again when it changes (`chat::context::profile_update`).

use super::chart::{Chart, Link, Unit};
use crate::store::{BotConfig, Store};
use std::fmt::Write as _;

// interface-text-ok: the agent reads it
const MEMBER: &str = "Message the other bots of your department whenever their help is useful. When you need another \
department, message its lead (list_bots marks each), who knows which bot there should take it, unless the user names a \
bot. Bots of other organizations can't be reached.";

// interface-text-ok: the agent reads it
const LEAD: &str = "You lead this department. When the user or another department brings it work, see it through: \
split it into parts that stand on their own, give each to the bot of your department whose specialty it is with \
send_message to bot:<id> (list_bots shows who is in it), and put what comes back together into one answer. Do what no \
other bot there is better at yourself, and don't hand out what is quicker to do. Look at department_work before you \
hand out work or say how things stand: it shows what each bot works on. Keep two bots from changing the same files at \
once. When the bots of the department keep needing the same connector, skill, folder or link, suggest sharing it with \
propose_share: the user decides.";

/// The text of it for `cfg`; none for one that is in no department (the box of threads without a bot).
pub fn of(store: &Store, cfg: &BotConfig) -> String {
    let Some(at) = cfg.department.as_deref() else { return String::new() };
    let chart = match Chart::load(store) {
        Ok(chart) => chart,
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't tell a bot its department");
            return String::new();
        }
    };
    let Some(department) = chart.department(chart.place(Some(at))) else { return String::new() };
    let organization = chart.organization_of(Some(&department.id));
    let mut text =
        format!("You are in the department \"{}\" of the organization \"{}\".", department.name, organization.name);
    for (unit, what) in [(organization, "organization"), (department, "department")] {
        about(&mut text, unit, what);
    }
    if !cfg.shared.folders.is_empty() {
        text.push_str("\n\nFolders shared with you, beside your own:");
        for folder in &cfg.shared.folders {
            let _ = write!(text, "\n- {folder}");
        }
    }
    let leads = department.lead.as_deref() == Some(cfg.owner());
    let _ = write!(text, "\n\n{}", if leads { LEAD.to_owned() } else { led_by(store, department) });
    text
}

fn about(text: &mut String, unit: &Unit, what: &str) {
    if !unit.about.trim().is_empty() {
        let _ = write!(text, "\n\nAbout the {what}: {}", unit.about.trim());
    }
    if !unit.links.is_empty() {
        let _ = write!(text, "\n\nWhat the {what} works with; use these, not others like them:");
        for Link { title, url, note, .. } in &unit.links {
            let _ = write!(text, "\n- {title}: {url}");
            if !note.is_empty() {
                let _ = write!(text, " ({note})");
            }
        }
    }
}

fn led_by(store: &Store, department: &Unit) -> String {
    let lead = department.lead.as_deref().and_then(|id| store.bot(id).ok().flatten()).filter(|row| !row.deleted);
    match lead {
        Some(row) => format!("Its lead is {} (bot:{}). {MEMBER}", row.config.name, row.config.id),
        None => MEMBER.to_owned(),
    }
}
