//! `list_bots`: this computer's bots, then those the user's other computers offer, narrowed and
//! paged so a computer with many bots doesn't flood the agent's context.

use super::{conversation, visible_bots};
use crate::hub::Hub;
use crate::network::sessions::Session;
use crate::store::{BotConfig, BotRow};
use anyhow::{Context, Result};
use codync_network::{AgentKind, Peer};
use serde::Deserialize;
use serde_json::{Value, json};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 50;
/// The `computer` that names the one the listing runs on, also before it is in a network.
const HERE: &str = "this";

struct Row {
    value: Value,
    /// Lowercase name, description and department, for `query`.
    words: String,
    /// The other computer it is on; `None` for this one.
    computer: Option<String>,
    online: bool,
    kind: AgentKind,
}

/// `keep` picks which of this computer's bots the caller may see; `sessions` are the coding
/// agents' sessions here it may message.
pub(super) fn list(
    hub: &Hub,
    from: &str,
    args: &Value,
    remote: &[Peer],
    sessions: &[Session],
    keep: impl Fn(&BotConfig) -> bool,
) -> Result<Value> {
    let filter = Filter::of(args);
    let here = hub.network.my_name();
    let rows: Vec<Row> =
        rows(hub, from, remote, sessions, keep)?.into_iter().filter(|r| filter.keeps(r, here.as_deref())).collect();
    Ok(page(&rows, args, !filter.narrows()))
}

/// The groups bot `from` is a member of, as `args`' `query` narrows them: what `send_message` takes after `group:`.
pub(super) fn groups(hub: &Hub, from: &str, args: &Value) -> Result<Vec<Value>> {
    let filter = Filter::of(args);
    let mine = |row: &BotRow| !row.deleted && row.config.is_group() && row.config.members.iter().any(|m| m == from);
    let groups = hub.store.bots()?.into_iter().filter(mine).map(|row| row.config).filter(conversation::is_group);
    let named = |group: &BotConfig| {
        let words = format!("{} {}", group.name, group.description).to_lowercase();
        filter.words.iter().all(|word| words.contains(word))
    };
    let listed = |group: BotConfig| {
        let members: Vec<String> = group.members.iter().map(|member| hub.bot_name(member)).collect();
        json!({"id": group.id, "name": group.name, "about": group.description, "members": members})
    };
    Ok(groups.filter(named).map(listed).collect())
}

/// Everyone `from` can message, nearest first: this computer's bots, then the ones on computers
/// that can take a message now.
fn rows(
    hub: &Hub,
    from: &str,
    remote: &[Peer],
    sessions: &[Session],
    keep: impl Fn(&BotConfig) -> bool,
) -> Result<Vec<Row>> {
    let chart = crate::org::Chart::load(&hub.store)?;
    let home = hub.store.bot(from)?.map(|row| row.config).context("unknown bot")?;
    let department = |of: Option<&str>| chart.department(chart.place(of));
    let (name, own) = (|of: Option<&str>| department(of).map(|d| d.name.clone()), home.department.as_deref());
    let mut here = Vec::new();
    for bot in visible_bots(&hub.store)?.into_iter().filter(|c| c.id != from && keep(c)) {
        if crate::org::boundary::together(&hub.store, &home, &bot)? {
            here.push(bot);
        }
    }
    here.sort_by_key(|c| chart.place(c.department.as_deref()) != chart.place(own));
    let mut rows: Vec<Row> = here
        .into_iter()
        .map(|c| Row {
            words: words(&c.name, &c.description, name(c.department.as_deref()).as_deref()),
            value: json!({
                "department": name(c.department.as_deref()),
                "leads": department(c.department.as_deref()).is_some_and(|d| d.lead.as_ref() == Some(&c.id)),
                "id": c.id, "name": c.name, "description": c.description, "kind": AgentKind::Codync,
                // Where its code work is: its default project, else its own folder.
                "backend": c.backend, "cwd": crate::agent::workspace::work_folder(&c), "projects": c.projects,
                "status": hub.runtime(&c.id).status,
            }),
            computer: None,
            online: true,
            kind: AgentKind::Codync,
        })
        .collect();
    rows.extend(sessions.iter().map(session_row));
    let mut others: Vec<Row> = remote
        .iter()
        .flat_map(|p| {
            p.agents.iter().map(|a| {
                let mut value = json!({
                    "id": format!("{}@{}", a.id, p.name), "name": a.name, "description": a.about, "kind": a.kind,
                    "computer": p.name, "status": if p.online { "online" } else { "away" },
                });
                // A coding agent's session is in none.
                let at = if a.kind == AgentKind::Codync { department(a.department.as_deref()) } else { None };
                if let Some(at) = at {
                    value["department"] = at.name.clone().into();
                    value["leads"] = (at.lead.is_some() && at.lead == a.uid).into();
                }
                Row {
                    words: words(&a.name, &a.about, at.map(|d| d.name.as_str())),
                    value,
                    computer: Some(p.name.clone()),
                    online: p.online,
                    kind: a.kind,
                }
            })
        })
        .collect();
    others.sort_by(|a, b| (!a.online, &a.computer).cmp(&(!b.online, &b.computer)));
    rows.extend(others);
    Ok(rows)
}

/// What `query` looks through.
fn words(name: &str, about: &str, department: Option<&str>) -> String {
    format!("{name} {about} {}", department.unwrap_or_default()).to_lowercase()
}

/// A coding agent's session here: its address, and its own title when it says one. A temporary
/// one (no session id) shows no title, so nobody takes its address for a lasting one.
fn session_row(s: &Session) -> Row {
    if s.kind == AgentKind::Cloud {
        return cloud_row(s);
    }
    let status = match s.busy {
        Some(true) => "busy",
        Some(false) => "idle",
        None => "unknown",
    };
    let mut value = json!({"id": s.address, "kind": s.kind, "cwd": s.cwd, "status": status, "tier": s.tier});
    if s.temporary {
        value["temporary"] = true.into();
    } else if let Some(title) = &s.title {
        value["title"] = title.clone().into();
    }
    Row {
        words: format!("{} {}", s.address, s.title.as_deref().unwrap_or_default()).to_lowercase(),
        value,
        computer: None,
        online: true,
        kind: s.kind,
    }
}

/// A cloud assistant of the account (`chatgpt@cloud`): a letter to it waits here until it reads its mail.
fn cloud_row(s: &Session) -> Row {
    let label = s.title.as_deref().unwrap_or(&s.address);
    let value = json!({
        "id": super::cloud_mail::shown(s), "name": label, "kind": AgentKind::Cloud,
        "status": "reads its mail when the user next talks to it",
    });
    Row {
        words: format!("{} {label}", s.address).to_lowercase(),
        value,
        computer: None,
        online: true,
        kind: AgentKind::Cloud,
    }
}

/// What `query`, `computer`, `online` and `kind` keep.
struct Filter {
    words: Vec<String>,
    computer: Option<String>,
    online: bool,
    /// A kind this version doesn't know reads as `other`, never as no filter.
    kind: Option<AgentKind>,
}

impl Filter {
    fn of(args: &Value) -> Self {
        Self {
            words: args["query"].as_str().unwrap_or_default().split_whitespace().map(str::to_lowercase).collect(),
            computer: args["computer"].as_str().map(str::to_lowercase),
            online: args["online"].as_bool() == Some(true),
            kind: kind_of(args),
        }
    }

    fn narrows(&self) -> bool {
        !self.words.is_empty() || self.computer.is_some() || self.online || self.kind.is_some()
    }

    /// `here` is this computer's name in its network.
    fn keeps(&self, row: &Row, here: Option<&str>) -> bool {
        let at = row.computer.as_deref().or(here).map(str::to_lowercase);
        // `desk` also finds `desk.home`, a computer in one of this computer's several networks.
        let at_computer =
            |c: &String| at.as_deref().is_some_and(|a| a == c || crate::network::split_computer(a).0 == c);
        let on = |c: &String| at_computer(c) || (row.computer.is_none() && c == HERE);
        self.words.iter().all(|w| row.words.contains(w))
            && self.computer.as_ref().is_none_or(on)
            && (!self.online || row.online)
            && self.kind.is_none_or(|kind| kind == row.kind)
    }
}

/// The kind `list_bots`'s `args` keep, if it names one.
pub(super) fn kind_of(args: &Value) -> Option<AgentKind> {
    AgentKind::deserialize(&args["kind"]).ok()
}

/// The `kind` argument of the tools' `list_bots`, which [`Filter::of`] reads.
pub(super) fn kind_property() -> Value {
    json!({
        "type": "string",
        "enum": AgentKind::ALL.map(AgentKind::as_str),
        "description": "Only this kind of agent: codync (Codync bots), a coding agent's sessions (claude-code, codex, gemini, cursor, copilot, opencode, pi, amp, grok, antigravity), terminal (a person at a terminal on another computer), cloud (the user's cloud assistants, such as chatgpt@cloud) or other (any other agent, or one on a computer whose Codync doesn't say its kind).",
    })
}

/// `limit` rows from `cursor`, with `next` for the rest; an unnarrowed listing that doesn't fit
/// also says how many bots each computer has.
fn page(rows: &[Row], args: &Value, summarize: bool) -> Value {
    let total = rows.len();
    let limit =
        args["limit"].as_u64().map_or(DEFAULT_LIMIT, |n| usize::try_from(n).unwrap_or(MAX_LIMIT)).clamp(1, MAX_LIMIT);
    let start = args["cursor"].as_str().and_then(|c| c.parse::<usize>().ok()).unwrap_or(0).min(total);
    let end = (start + limit).min(total);
    let mut out = json!({"bots": rows[start..end].iter().map(|r| r.value.clone()).collect::<Vec<_>>(), "total": total});
    if end < total {
        out["next"] = end.to_string().into();
        if summarize {
            out["summary"] = summary(rows).into();
        }
    }
    out
}

/// How many bots each computer has, so the agent can narrow the list.
fn summary(rows: &[Row]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for r in rows {
        let name = r.computer.clone().unwrap_or_else(|| "this computer".into());
        match counts.iter_mut().find(|(n, _)| *n == name) {
            Some((_, n)) => *n += 1,
            None => counts.push((name, 1)),
        }
    }
    let parts: Vec<String> = counts.iter().map(|(name, n)| format!("{name} {n}")).collect();
    format!("{} bots: {}. Narrow with computer or query.", rows.len(), parts.join(", "))
}
