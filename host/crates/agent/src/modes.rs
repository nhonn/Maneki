//! The agent's session modes: how it asks before it acts (Claude's Manual / Accept edits / Plan / Auto, Codex's
//! Read-only / Auto review / Full access…), as its `mode` config option or the older `modes` field lists them.
//! A bot names the one it wants (`BotConfig::mode`), kept as is on every agent: one that lacks it runs the bot in its
//! [`Modes::stand_in`], never freer than the mode the user picked. Codync's own [`ASK`] and [`APPROVE`] carry over to
//! every agent ([`carries_over`]): the agent works in the mode its session opened in, and they say what is done with
//! what it asks; [`asks_nothing`] tells the modes that never ask.

use crate::acp::text;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The mode where the agent itself decides what is safe and asks only about the rest. Codync's name for it, and
/// Claude's id: an agent that calls it something else (Codex's `agent`, "Auto review") is listed under it.
pub const AUTO: &str = "auto";

/// Claude's id for the mode that never asks (its `--dangerously-skip-permissions`).
pub const BYPASS: &str = "bypassPermissions";

/// Codync's own, on any agent: it works in the mode its session opened in, and what it asks about waits for the user.
pub const ASK: &str = "ask";

/// Codync's own, on any agent: it works in the mode its session opened in, and what it asks about is approved. Ranked
/// with bypass and full access ([`asks_nothing`]). Not `approve`: that is Goose's mode that asks before every tool.
pub const APPROVE: &str = "approveAll";

/// Codex's mode (Codync's adapter) for a thread its own config opened in no preset: only that session lists it, and
/// clients aren't offered it ([`Modes::catalog`]), since Ask me ([`ASK`]) already means the mode a session opened in.
pub const CODEX_CUSTOM: &str = "custom";

/// One mode, with the agent's own id and words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mode {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

/// A session's modes as the agent last listed them; kept for the next host when the agent outlives this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modes {
    /// The config option that switches them; none for an agent that lists only the older `modes` field.
    pub config_id: Option<String>,
    pub current: Option<String>,
    /// The mode the session opened in, which a bot without a mode of its own works in.
    pub opening: Option<String>,
    /// In the agent's order.
    pub list: Vec<Mode>,
    /// The id of its Auto mode, if it has one.
    auto: Option<String>,
    /// The mode a turn under a ceiling took the session out of, until the bot's own turn puts it back: where a bot
    /// that wants [`AUTO`] works on an agent without one, which no other field names.
    pub lowered_from: Option<String>,
}

/// How freely a turn may work at most, whatever the bot's mode (in Codync, what the network's rules allow the sender
/// of the text it works on).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ceiling {
    /// The agent's read-only or plan mode: it changes nothing without asking.
    ReadOnly,
    /// The agent asks before every change and command (a read-only mode where it has no such mode: there it asks
    /// to go further).
    Ask,
    /// The agent's Auto mode at most: it does by itself what it judges safe.
    Auto,
}

/// What a session does for the mode a bot wants (see [`switch`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Switch<'a> {
    /// It's in that mode already, or the bot wants [`AUTO`] from an agent without one, which keeps its own (one no
    /// freer than Auto).
    Stay,
    To(&'a Mode),
    /// The agent doesn't have that mode: it runs the bot in this one, its [`Modes::stand_in`] (maybe the one it's in).
    StandIn(&'a Mode),
    /// The agent doesn't have that mode nor any to stand in for it: the turn doesn't start, rather than run more
    /// freely than the user picked.
    Missing,
}

impl Modes {
    /// From a `session/new` / `session/load` answer or a `config_option_update` of agent `backend`; none when the
    /// agent lists no modes.
    pub fn from_session(session: &Value, backend: &str) -> Option<Self> {
        let (config_id, current, list) = if let Some(option) =
            session["configOptions"].as_array().into_iter().flatten().find(|o| o["category"] == "mode")
        {
            let mut list = Vec::new();
            flatten(&option["options"], &mut list);
            (text(&option["id"]), text(&option["currentValue"]), list)
        } else {
            let modes = &session["modes"];
            let list: Vec<Mode> =
                modes["availableModes"].as_array().into_iter().flatten().filter_map(|m| entry(&m["id"], m)).collect();
            if mirrors_thinking(session, &list) {
                return None;
            }
            (None, text(&modes["currentModeId"]), list)
        };
        let auto = auto_mode(backend, &list).map(|m| m.id.clone());
        (!list.is_empty()).then(|| Self {
            config_id,
            opening: current.clone(),
            current,
            list,
            auto,
            lowered_from: None,
        })
    }

    fn by_id(&self, id: &str) -> Option<&Mode> {
        self.list.iter().find(|m| m.id == id)
    }

    /// The mode this agent runs a bot in when it doesn't have `wanted`, the bot's mode (another agent's id): the most
    /// permissive of its modes that is no more permissive than `wanted` (see [`rank`]; the same rank qualifies, so
    /// Claude's `bypassPermissions` runs as Codex's Full access), the first listed on a tie. `None` when none
    /// qualifies, so the agent doesn't take the turn rather than work more freely than the user picked; also when
    /// `wanted` itself can't be ranked (OpenCode's `build`), since how free it is can't be told.
    pub fn stand_in(&self, wanted: &str) -> Option<&Mode> {
        self.freest_within(if wanted == AUTO { AUTO_RANK } else { rank(wanted)? })
    }

    /// The most permissive mode ranked `limit` or lower, the first listed on a tie.
    fn freest_within(&self, limit: u8) -> Option<&Mode> {
        let mut best: Option<(u8, &Mode)> = None;
        for mode in &self.list {
            let r = self.rank_of(mode);
            if r < UNKNOWN && r <= limit && best.is_none_or(|(b, _)| r > b) {
                best = Some((r, mode));
            }
        }
        best.map(|(_, mode)| mode)
    }

    /// The mode a bot that wants `wanted` works in here: the agent's own id, [`AUTO`] for its Auto mode under any id
    /// (without one, see [`Self::without_auto`]), the mode the session opened in for `None` or for [`ASK`] /
    /// [`APPROVE`] where the agent has no mode by that id.
    fn own(&self, wanted: Option<&str>) -> Option<&Mode> {
        let id = match wanted {
            Some(AUTO) => return self.auto.as_deref().and_then(|id| self.by_id(id)).or_else(|| self.without_auto()),
            Some(id) if !carries_over(id) || self.by_id(id).is_some() => Some(id),
            _ => self.opening.as_deref(),
        };
        id.and_then(|id| self.by_id(id))
    }

    /// Where a bot that wants [`AUTO`] works on an agent without one: the mode a ceiling turn took the session out of,
    /// else the one it's in; but not one ranked freer than Auto (Gemini's YOLO), which gives way to the agent's
    /// freest mode that isn't (its Auto Edit), where it has one.
    fn without_auto(&self) -> Option<&Mode> {
        let kept = self.lowered_from.as_deref().or(self.current.as_deref()).and_then(|id| self.by_id(id))?;
        let freer = (AUTO_RANK + 1..UNKNOWN).contains(&self.rank_of(kept));
        Some(if freer { self.freest_within(AUTO_RANK).unwrap_or(kept) } else { kept })
    }

    /// The mode a turn under `ceiling` runs in for a bot that wants `wanted`: the bot's own when it is no freer than
    /// the ceiling, otherwise the freest that is no freer than either, so a ceiling never lets the bot work more
    /// freely than it is set to. `None` when the agent has none (or `wanted` is a mode it lacks that can't be
    /// ranked), so the turn doesn't start rather than work more freely than that.
    pub fn under(&self, wanted: Option<&str>, ceiling: Ceiling) -> Option<&Mode> {
        let ceiling = match ceiling {
            Ceiling::ReadOnly => READ_ONLY_RANK,
            Ceiling::Ask => ASK_RANK,
            Ceiling::Auto => AUTO_RANK,
        };
        let own = self.own(wanted);
        let limit = match (own, wanted) {
            (Some(mode), _) => self.rank_of(mode),
            // A mode the agent lacks (another agent's), as its stand-in ranks it.
            (None, Some(id)) if id != AUTO => rank(id)?,
            (None, _) => UNKNOWN,
        }
        .min(ceiling);
        own.filter(|m| self.rank_of(m) <= limit).or_else(|| self.freest_within(limit))
    }

    /// The mode an agent is held read only in, whatever the bot's: its read-only mode, else its asking mode. `None`
    /// when it has neither, so nothing in the session holds it.
    pub fn careful(&self) -> Option<&Mode> {
        self.under(None, Ceiling::ReadOnly).or_else(|| self.under(None, Ceiling::Ask))
    }

    /// How freely `mode` lets this agent act: its Auto mode ranks as Auto; any other the higher of what its id and
    /// name say, [`UNKNOWN`] when neither says.
    fn rank_of(&self, mode: &Mode) -> u8 {
        if self.auto.as_deref() == Some(mode.id.as_str()) {
            return AUTO_RANK;
        }
        rank(&mode.id).into_iter().chain(rank(&mode.name)).max().unwrap_or(UNKNOWN)
    }

    /// The session's reported selection under the same id as the client's menu, including Auto.
    pub fn current_catalog_id(&self) -> Option<String> {
        let mode = self.by_id(self.current.as_deref()?)?;
        (mode.id != CODEX_CUSTOM && (mode.id != AUTO || self.auto.as_deref() == Some(AUTO)))
            .then(|| self.catalog_id(mode))
    }

    /// The id clients list `mode` under: [`AUTO`] for the agent's Auto mode, its own id otherwise.
    fn catalog_id(&self, mode: &Mode) -> String {
        if self.auto.as_deref() == Some(mode.id.as_str()) { AUTO.to_owned() } else { mode.id.clone() }
    }

    /// The id a bot's stored mode `wanted` (another agent's) becomes once this agent runs it as `mode`, so clients list
    /// the mode in effect: the id `mode` has in the [`Self::catalog`]. `None` when `mode` is more restrictive than
    /// `wanted`: the user's pick is kept, not lowered.
    pub fn kept_id(&self, wanted: &str, mode: &Mode) -> Option<String> {
        let wanted = rank(wanted)?;
        (self.rank_of(mode) == wanted).then(|| self.catalog_id(mode))
    }

    /// What clients offer: `[{id, name, description}]`, the Auto mode first and listed as [`AUTO`], so a bot's choice
    /// carries over to another agent that has one.
    pub fn catalog(&self) -> Value {
        let auto = self.auto.as_deref();
        let mut modes: Vec<Mode> = self.list.clone();
        // Another agent's mode under Codync's id for Auto (Goose's approves every tool call) can't be told apart from
        // it, so it isn't offered.
        modes.retain(|m| m.id != AUTO || auto == Some(AUTO));
        // Not every session of the agent has it, so a bot set to it would find it missing on the next.
        modes.retain(|m| m.id != CODEX_CUSTOM);
        modes.sort_by_key(|m| Some(m.id.as_str()) != auto);
        for mode in &mut modes {
            mode.id = self.catalog_id(mode);
        }
        json!(modes)
    }
}

/// Whether Codync itself approves what the agent asks for a bot in `mode`: only Codync's own [`APPROVE`], for an agent
/// without modes. An agent's own mode that never asks (Antigravity's Turbo) is the agent's launch flag, never Codync
/// answering for it.
pub fn approves_requests(mode: Option<&str>) -> bool {
    mode == Some(APPROVE)
}

/// What a session in `modes` (none: the agent lists none) does for a bot that wants `wanted`: the agent's own id, or
/// [`AUTO`] for its Auto mode under any id; `None`, [`ASK`] and [`APPROVE`] for the mode the session opened in. Any
/// other agent's id runs in this agent's stand-in for it; on an agent without modes, only one that asks nothing
/// ([`asks_nothing`]) runs, in the mode the session opened in.
pub fn switch<'a>(modes: Option<&'a Modes>, wanted: Option<&str>) -> Switch<'a> {
    let lacked = wanted.filter(|id| !carries_over(id));
    let Some(modes) = modes else {
        // An agent without modes works in the one its session opened in, and what it asks comes to the user: never
        // freer than a mode that asks nothing, so it may run a bot in one (Pi taking over from Claude's Bypass).
        return if lacked.is_some_and(|id| !asks_nothing(Some(id))) { Switch::Missing } else { Switch::Stay };
    };
    match (modes.own(wanted), lacked) {
        (Some(mode), _) if modes.current.as_deref() != Some(&mode.id) => Switch::To(mode),
        (Some(_), _) | (None, None) => Switch::Stay,
        (None, Some(id)) => modes.stand_in(id).map_or(Switch::Missing, Switch::StandIn),
    }
}

/// The mode a bot that wants `wanted` works in on agent `backend`, whose modes clients were offered as `catalog`
/// ([`Modes::catalog`], none while unread): `wanted` where the agent has it or it carries over, else the agent's
/// [`Modes::stand_in`] for it, by its catalog id, so clients show the mode in effect. `wanted` as it is when the agent
/// has none to stand in, since its turns don't start then. Antigravity's Turbo as it is: a launch flag the shared
/// catalog never lists ([`crate::turbo`]), not a mode it lacks.
pub fn in_effect(catalog: &Value, backend: &str, wanted: Option<&str>) -> Option<String> {
    if crate::turbo::is_mode(backend, wanted) {
        return wanted.map(str::to_owned);
    }
    let modes = Modes::from_session(&json!({"modes": {"availableModes": catalog}}), backend);
    match (modes.as_ref(), switch(modes.as_ref(), wanted)) {
        (Some(modes), Switch::StandIn(mode)) => Some(modes.catalog_id(mode)),
        _ => wanted.map(str::to_owned),
    }
}

/// The rank of a read-only or plan mode (see [`rank`]).
const READ_ONLY_RANK: u8 = 0;
/// The rank of a mode that asks before every edit and command (see [`rank`]).
const ASK_RANK: u8 = 1;
/// The rank of an Auto mode (see [`rank`]).
const AUTO_RANK: u8 = 3;
/// The rank of a mode that never asks: bypass, full access, YOLO, [`APPROVE`] (see [`rank`]).
const FREE_RANK: u8 = 4;
/// A mode [`rank`] can't place: the most permissive, so it never stands in for another.
const UNKNOWN: u8 = 5;

/// How freely a mode lets the agent act, from its id or name, least first: read-only and plan (0), ask, manual and
/// `default` (Claude's Manual) (1), auto-edit and Codex's `workspace` (its Default: edits the workspace unasked) (2),
/// Auto ([`AUTO_RANK`], only the agent's own: another agent's `auto` may approve everything), bypass,
/// full access and [`APPROVE`] ([`FREE_RANK`]). `None` for words it doesn't know.
fn rank(word: &str) -> Option<u8> {
    let word: String = word.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect();
    match word.as_str() {
        "readonly" | "plan" => Some(READ_ONLY_RANK),
        // `default` is Claude's Manual (and Gemini's ask-first default): it asks before every edit.
        "ask" | "manual" | "dontask" | "default" => Some(ASK_RANK),
        "autoedit" | "acceptedits" | "workspace" => Some(2),
        "bypass" | "bypasspermissions" | "fullaccess" | "agentfullaccess" | "yolo" | "approveall" => Some(FREE_RANK),
        _ => None,
    }
}

/// Whether `mode` (an agent's id or name) is read-only or plan: one that changes nothing without asking.
pub fn read_only(mode: &str) -> bool {
    rank(mode) == Some(READ_ONLY_RANK)
}

/// Whether `id` is one of Codync's own modes, which every agent runs a bot in ([`AUTO`], [`ASK`], [`APPROVE`]), so a
/// bot's choice of it carries over to another agent.
pub fn carries_over(id: &str) -> bool {
    matches!(id, AUTO | ASK | APPROVE)
}

/// Whether a bot in `mode` (its id, as `BotConfig::mode` names it) works without being asked anything: Claude's
/// Bypass permissions, Codex's Full access, Gemini's YOLO, or [`APPROVE`]. Every other
/// mode, Auto and the auto-edit ones included, and none, may still ask.
pub fn asks_nothing(mode: Option<&str>) -> bool {
    mode.and_then(rank) == Some(FREE_RANK)
}

/// The agent's Auto mode: Claude's or Antigravity's `auto` (which approves workspace edits and what its sandbox
/// contains, and judges the rest), or one named "Auto review" (Codex's `agent`). Only these: another agent's `auto` may
/// approve everything without asking (Goose's).
fn auto_mode<'a>(backend: &str, list: &'a [Mode]) -> Option<&'a Mode> {
    list.iter()
        .find(|m| matches!(backend, "claude" | "antigravity") && m.id == AUTO)
        .or_else(|| list.iter().find(|m| m.name.eq_ignore_ascii_case("auto review")))
}

/// Whether the older `modes` field only repeats the session's reasoning option (category `thought_level`), as pi-acp
/// lists pi's thinking levels there (#1312): how hard the model thinks, not how the agent asks, so no modes at all.
fn mirrors_thinking(session: &Value, list: &[Mode]) -> bool {
    let thinking =
        session["configOptions"].as_array().into_iter().flatten().filter(|o| o["category"] == "thought_level");
    let mut levels = Vec::new();
    for option in thinking {
        flatten(&option["options"], &mut levels);
    }
    !list.is_empty() && list.iter().all(|m| levels.iter().any(|level| level.id == m.id))
}

fn flatten(options: &Value, out: &mut Vec<Mode>) {
    for option in options.as_array().into_iter().flatten() {
        if option["options"].is_array() {
            flatten(&option["options"], out);
        } else if let Some(mode) = entry(&option["value"], option)
            && !out.iter().any(|m| m.id == mode.id)
        {
            out.push(mode);
        }
    }
}

fn entry(id: &Value, mode: &Value) -> Option<Mode> {
    let id = text(id)?;
    let description = text(&mode["description"]).map(sentence);
    Some(Mode { name: text(&mode["name"]).unwrap_or_else(|| id.clone()), description, id })
}

/// Clients put Codync's own sentence after the agent's description, so it ends like one ("Claude handles
/// permission decisions" has no period).
fn sentence(mut s: String) -> String {
    if !s.ends_with(['.', '!', '?', '。', '！', '？']) {
        s.push('.');
    }
    s
}
