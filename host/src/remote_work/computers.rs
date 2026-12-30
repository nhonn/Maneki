//! The home side: which of the user's other computers each bot may use, as each one last said (its `grants` answer).
//! The grants live on those computers; this keeps the last answer per bot (kv `bot_computers.<bot>`) so a computer
//! that is away still lists with what it allowed, and so a turn can say what changed without asking anyone
//! ([the warm patch](../../../docs/features/remote-computers.md#what-the-agent-is-told)).

use super::grants::Sandbox;
use crate::hub::Hub;
use crate::network::calls::{Ask, Op};
use futures::future::join_all;
use maneki_network::{CallError, Caller};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

const KV: &str = "bot_computers.";
/// How long asking each computer what it allows may take.
const ASK_FOR: Duration = Duration::from_secs(10);

/// What a computer lets the bot do, as it last said.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Allowed {
    pub files: bool,
    pub shell: bool,
    pub screen: bool,
    /// An older computer doesn't say: it always sandboxes where it can.
    #[serde(default)]
    pub sandbox: Sandbox,
    #[serde(default)]
    pub folders: Vec<String>,
}

impl Allowed {
    /// As a grant keeps it: shell has files, and without shell the sandbox is on.
    #[must_use]
    pub fn normal(self) -> Self {
        let sandbox = if self.shell { self.sandbox } else { Sandbox::On };
        Self { files: self.files || self.shell, sandbox, ..self }
    }

    /// Shell on with the sandbox off.
    pub fn unsandboxed(&self) -> bool {
        self.shell && self.sandbox == Sandbox::Off
    }

    /// The grants on, as the prompt and `remote_computers` name them.
    // interface-text-ok: the words agents know the grants by
    pub fn named(&self) -> Vec<&'static str> {
        [(self.files, "files"), (self.shell, "shell"), (self.screen, "screen")]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .collect()
    }
}

/// Whether a computer can run the sandbox around the commands it runs for bots (`maneki_sandbox::Support`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SandboxSupport {
    Full,
    /// Runs it, with gaps it names.
    Partial,
    /// Can't: commands run as they are.
    Unsupported,
}

impl SandboxSupport {
    pub fn of(support: &maneki_sandbox::Support) -> Self {
        match support {
            maneki_sandbox::Support::Full => Self::Full,
            maneki_sandbox::Support::Partial(_) => Self::Partial,
            maneki_sandbox::Support::Unsupported(_) => Self::Unsupported,
        }
    }
}

/// Whether a computer can serve remote work, as far as this computer knows.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Reach {
    #[default]
    Ready,
    /// Its Codync is too old for remote work.
    TooOld,
    /// It didn't answer (away, or lost on the way).
    Away,
}

/// One of the bot's computers.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// The name a tool's `computer` takes: `vps`, or `vps.home` where two networks have a `vps`.
    pub computer: String,
    pub computer_id: String,
    /// This computer's id for the network it is in.
    pub network: String,
    pub online: bool,
    pub reach: Reach,
    /// What it allows the bot, `None` when nothing.
    pub allowed: Option<Allowed>,
    /// What the bot asked for there and waits for someone to allow.
    #[serde(default)]
    pub pending: Option<Allowed>,
    /// Whether its screen can be used now (its own computer access set up).
    #[serde(default)]
    pub computer_use: bool,
    /// Whether it can run the sandbox, `None` from a computer too old to say (and to take the switch).
    #[serde(default)]
    pub sandbox_support: Option<SandboxSupport>,
    /// What its sandbox doesn't hold there, or why it can't run one (plain sentences).
    #[serde(default)]
    pub sandbox_gaps: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub version: String,
    /// When it last answered (ms), 0 never.
    #[serde(default)]
    pub answered_at: i64,
}

impl Row {
    /// What the bot may do there, as the agent reads it: the same text the prompt and `remote_computers` give.
    // interface-text-ok: the agent reads it
    pub fn told(&self) -> Value {
        let mut row = json!({
            "computer": self.computer,
            "online": self.online,
            "grants": self.allowed.as_ref().map(Allowed::named).unwrap_or_default(),
            "folders": self.allowed.as_ref().map(|a| a.folders.clone()).unwrap_or_default(),
            "os": self.os,
            "computerUse": self.computer_use,
        });
        // Only when off, so a session told before the switch existed isn't owed a note for nothing.
        if self.allowed.as_ref().is_some_and(Allowed::unsandboxed) {
            row["sandbox"] = "off".into();
        }
        if self.reach == Reach::TooOld {
            row["note"] = format!("Codync on {} is too old for remote work", self.computer).into();
        } else if self.allowed.as_ref().is_some_and(|a| a.screen) && !self.computer_use {
            row["note"] =
                format!("Computer access isn't set up on {} yet: its screen can't be used", self.computer).into();
        }
        row
    }
}

/// The bot's computers as last heard, every computer in this computer's networks listed (none asked).
pub fn cached(hub: &Hub, bot: &str) -> Vec<Row> {
    let kept: Vec<Row> = hub.store.kv_get_json(&format!("{KV}{bot}")).unwrap_or_default();
    peers(hub)
        .into_iter()
        .map(|peer| {
            let mut row = kept.iter().find(|r| r.computer_id == peer.computer_id).cloned().unwrap_or(peer.clone());
            row.computer = peer.computer;
            row.network = peer.network;
            row.online = peer.online;
            row
        })
        .collect()
}

/// Whether bots here work on other computers at all: this computer is in a network with another one. What mounts
/// the `remote` server, so it never changes with a grant.
pub fn any(hub: &Hub) -> bool {
    hub.network.slots().iter().any(|s| s.node.directory().iter().any(|p| !p.me))
}

/// Every other computer in this computer's networks, as a row with nothing known yet.
fn peers(hub: &Hub) -> Vec<Row> {
    let slots = hub.network.slots();
    let all: Vec<(String, String, maneki_network::Peer)> = slots
        .iter()
        .flat_map(|s| s.node.directory().into_iter().filter(|p| !p.me).map(|p| (s.id.clone(), s.name.clone(), p)))
        .collect();
    all.iter()
        .map(|(network, network_name, peer)| {
            let shared = all.iter().filter(|(_, _, p)| p.name.eq_ignore_ascii_case(&peer.name)).count() > 1;
            Row {
                computer: if shared { format!("{}.{network_name}", peer.name) } else { peer.name.clone() },
                computer_id: peer.id.to_string(),
                network: network.clone(),
                online: peer.online,
                ..Row::default()
            }
        })
        .collect()
}

/// The caller a call for `bot` (a thread: its bot's) goes as: the bot's address name, which grants name.
pub fn caller(hub: &Hub, bot: &str, session: &str) -> Caller {
    let owner = owner(hub, bot);
    let agent = hub.network.handle_of(&owner).unwrap_or(owner);
    Caller { agent, session: session.to_owned() }
}

/// The bot whose grants a chat uses: a thread's or a group chat's bot.
pub fn owner(hub: &Hub, bot: &str) -> String {
    let id = crate::chat::work::chat_owner(hub, bot);
    hub.store.bot(&id).ok().flatten().map_or(id, |row| row.config.owner().to_owned())
}

/// Asks every online computer what it allows `bot` now, keeps the answers and tells open clients when they changed.
pub async fn refresh(hub: &Hub, bot: &str) -> Vec<Row> {
    let before = cached(hub, bot);
    let caller = caller(hub, bot, "");
    let asked = before.iter().map(|row| {
        let caller = caller.clone();
        async move {
            let mut row = row.clone();
            if !row.online {
                return row;
            }
            let ask = Ask { limit: ASK_FOR, ..Ask::new(caller, Op::Grants, json!({})) };
            let answer = crate::network::calls::ask(hub, &row.computer, ask).await;
            told_dropped(hub, heard(&mut row, answer.map(|(v, _)| v)));
            row
        }
    });
    let rows = join_all(asked).await;
    keep(hub, bot, &rows);
    rows
}

fn told_dropped(hub: &Hub, folders: usize) {
    if folders > 0 {
        crate::analytics::remote_folders_dropped(hub, folders);
    }
}

/// The longest folder path another computer may name: as long as a path on Linux can be.
const FOLDER_CHARS: usize = 4_096;
/// The longest name of a system, or version, another computer may give.
const WORD_CHARS: usize = 40;
/// The most it may say of its sandbox's gaps.
const GAPS_CHARS: usize = 2_000;

/// Whether `folder`, as another computer named it, is a full path on one line that reads as it is written: every
/// session of the bot reads it. Spaces and joiners of any language are part of a folder's real name, so they stay.
fn is_plain_folder(folder: &str) -> bool {
    let drive = folder.as_bytes().get(1..3).is_some_and(|b| b[0] == b':' && matches!(b[1], b'/' | b'\\'));
    (folder.starts_with(['/', '\\']) || drive)
        && folder.chars().count() <= FOLDER_CHARS
        && !folder.chars().any(misreads)
}

/// Whether `c` ends a line or is another control character, turns the text around it (bidi overrides and isolates),
/// or spells hidden text (Unicode's tags).
fn misreads(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{e0000}'..='\u{e007f}')
}

/// What another computer says it allows, with only the folders that are plain paths, and how many were left out.
fn allowed_of(given: &Value) -> (Option<Allowed>, usize) {
    let Some(mut allowed) = serde_json::from_value::<Option<Allowed>>(given.clone()).ok().flatten() else {
        return (None, 0);
    };
    let named = allowed.folders.len();
    allowed.folders.retain(|f| is_plain_folder(f));
    allowed.folders.truncate(super::grants::MAX_FOLDERS);
    let dropped = named - allowed.folders.len();
    (Some(allowed), dropped)
}

/// A system's name or a version, as another computer gives it; empty when it is neither.
fn word_of(given: &Value) -> String {
    let word = given.as_str().unwrap_or_default();
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_');
    if word.len() <= WORD_CHARS && word.chars().all(plain) { word.to_owned() } else { String::new() }
}

/// Updates `row` with a computer's `grants` answer: how many folders it named were left out ([`is_plain_folder`]).
pub fn heard(row: &mut Row, answer: Result<Value, CallError>) -> usize {
    let mut dropped = 0;
    match answer {
        Ok(v) => {
            row.reach = Reach::Ready;
            row.online = true;
            let (allowed, pending) = (allowed_of(&v["grant"]), allowed_of(&v["pending"]));
            dropped = allowed.1 + pending.1;
            (row.allowed, row.pending) = (allowed.0, pending.0);
            row.computer_use = v["computerUse"] == true;
            row.sandbox_support = serde_json::from_value(v["sandboxSupport"].clone()).ok();
            row.sandbox_gaps = v["sandboxGaps"].as_str().unwrap_or_default().chars().take(GAPS_CHARS).collect();
            (row.os, row.version) = (word_of(&v["os"]), word_of(&v["version"]));
            row.answered_at = crate::store::now_ms();
        }
        Err(CallError::TooOld(_)) => row.reach = Reach::TooOld,
        Err(_) => {
            row.reach = Reach::Away;
            row.online = false;
        }
    }
    dropped
}

/// Keeps `rows` for `bot`, telling open clients when they differ from the rows kept before. Not from
/// [`cached`]'s, which take `online` from the network's directory: a computer the directory still lists but that
/// doesn't answer would differ on every ask, and a client that lists again on the event would never stop.
fn keep(hub: &Hub, bot: &str, rows: &[Row]) {
    let key = format!("{KV}{bot}");
    let before: Vec<Row> = hub.store.kv_get_json(&key).unwrap_or_default();
    if let Err(error) = hub.store.kv_set_json(&key, &rows) {
        tracing::warn!(error = format!("{error:#}"), "couldn't keep a bot's computers");
    }
    if changed(&before, rows) {
        hub.send_event(json!({"type": "botComputers", "botId": bot}));
    }
}

/// Whether open clients have something new to show: when each computer answered changes on every ask, so it
/// doesn't count (a client that refetches on the event would ask again and again).
fn changed(before: &[Row], rows: &[Row]) -> bool {
    let said = |rows: &[Row]| rows.iter().map(|r| Row { answered_at: 0, ..r.clone() }).collect::<Vec<_>>();
    said(before) != said(rows)
}

/// Keeps what one computer just said about `bot` (a tool call heard it), as [`refresh`] would.
pub fn heard_from(hub: &Hub, bot: &str, computer_id: &str, answer: Result<Value, CallError>) {
    let mut rows = cached(hub, bot);
    if let Some(row) = rows.iter_mut().find(|r| r.computer_id == computer_id) {
        told_dropped(hub, heard(row, answer));
    }
    keep(hub, bot, &rows);
}

/// Computer `computer_id` said it changed what it lets this computer's bot `handle` do (`*`: every bot): asks it again
/// for each bot that has it listed, so the bot's next turn starts with the change ([`super::notice::due`]).
pub async fn asked_again(hub: &Hub, computer_id: &str, handle: &str) {
    let bots: Vec<String> = if handle == super::grants::ANY_BOT {
        hub.store.bots().map(|rows| rows.into_iter().map(|row| row.config.id).collect()).unwrap_or_default()
    } else {
        hub.network.bot_for(handle).into_iter().collect()
    };
    for bot in bots {
        let Some(row) = cached(hub, &bot).into_iter().find(|r| r.computer_id == computer_id) else { continue };
        let ask = Ask { limit: ASK_FOR, ..Ask::new(caller(hub, &bot, ""), Op::Grants, json!({})) };
        let answer = crate::network::calls::ask(hub, &row.computer, ask).await;
        heard_from(hub, &bot, computer_id, answer.map(|(v, _)| v));
    }
}

/// The row of the computer a tool names, refused with the list `remote_computers` would give when it names none.
pub fn named(hub: &Hub, bot: &str, computer: &str) -> Result<Row, String> {
    let rows = cached(hub, bot);
    if let Some(row) = rows.iter().find(|r| r.computer.eq_ignore_ascii_case(computer.trim())) {
        return Ok(row.clone());
    }
    let listed = names(&rows);
    Err(format!(
        "no computer called `{computer}`: the user's other computers are {listed} (remote_computers says what each allows)"
    ))
}

/// The computers' names as the agent reads them, `none` when there are none.
pub fn names(rows: &[Row]) -> String {
    let names: Vec<&str> = rows.iter().map(|r| r.computer.as_str()).collect();
    if names.is_empty() { "none".to_owned() } else { names.join(", ") }
}
