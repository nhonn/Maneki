//! A connector a bot has turned on that its chat goes without: its command isn't on this computer (the session
//! leaves it out), or `maneki-host mcp local` couldn't start it (it answers with no tools instead). Either way the
//! chat says so, once in a while per connector (`agent::server_notice`), and the turn goes on with the rest. One that
//! failed [`MAX_FAILURES`] times in a row is left out of new sessions for [`PAUSE`] (`docker` with its daemon stopped
//! was started again for every session, all day; a start that answers ends the run), and each connector and stage is reported once while the host runs.

use super::Connector;
use super::runtime::{self, Runtime};
use crate::LockExt;
use crate::agent::server_notice::{self, Server};
use crate::analytics::{self, Event};
use crate::hub::Hub;
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Failures in a row after which a connector is left out of new sessions for [`PAUSE`].
const MAX_FAILURES: u32 = 3;
/// How long a connector that keeps failing is left out before it's tried again.
const PAUSE: Duration = Duration::from_hours(1);
/// Failures further apart than this start the count over.
const FORGET_AFTER: Duration = Duration::from_hours(24);

/// A connector's failures in a row (by id, for the whole computer: what stops it, like Docker's daemon, stops it for
/// every bot), and the last one's time.
static FAILURES: Mutex<Option<HashMap<String, (u32, Instant)>>> = Mutex::new(None);
/// The connectors and stages reported while this host runs.
static REPORTED: Mutex<Option<HashSet<(String, Stage)>>> = Mutex::new(None);

/// Why a connector isn't in a chat (`connectorFailed`' `stage`, and the `connector_unavailable` event's).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// Its command isn't on this computer, so the session didn't get it.
    Missing,
    /// Its keys couldn't be read when it started.
    Credentials,
    /// Its command couldn't be started.
    Start,
    /// Its command started, then ended before it answered (`docker` with its daemon stopped, #713).
    Exited,
    /// The host's own: it failed [`MAX_FAILURES`] times in a row, so sessions go without it for [`PAUSE`].
    Paused,
}

/// The shape of a missing connector's command (`connector_unavailable`'s `program`, never the command itself): a
/// drive-relative Windows path such as `C:Toolsx.exe` is what a command line split with POSIX rules made of
/// `C:\Tools\x.exe` before 2.65.0 (#1267), so its count is that bug.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Program {
    /// A name looked up on the search path.
    Name,
    /// A path with a separator in it.
    Path,
    /// A drive letter and a colon with no separator after it.
    DriveRelative,
}

impl Program {
    fn of(command: &str) -> Self {
        let bytes = command.as_bytes();
        let drive = bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        if command.contains(['/', '\\']) {
            Self::Path
        } else if drive {
            Self::DriveRelative
        } else {
            Self::Name
        }
    }
}

/// A local connector whose command isn't on this computer, which would stop some agents' whole turn (Antigravity):
/// `bot`'s session leaves it out, and its chat is told why.
pub fn left_out(hub: &Hub, bot: &str, connector: &Connector) -> bool {
    let missing = missing(connector);
    if missing {
        tell(hub, bot, connector, Stage::Missing, None);
    } else if paused(&connector.id, Instant::now()) {
        tell(hub, bot, connector, Stage::Paused, None);
        return true;
    }
    missing
}

/// Whether `connector` is local and its command isn't on this computer: sessions go without it.
pub fn missing(connector: &Connector) -> bool {
    connector.command.as_deref().is_some_and(|c| runtime::missing(c) && !on_own_path(connector, c))
}

/// Whether connector `id` failed [`MAX_FAILURES`] times in a row, the last less than [`PAUSE`] before `now`.
pub(super) fn paused(id: &str, now: Instant) -> bool {
    FAILURES
        .locked()
        .as_ref()
        .and_then(|all| all.get(id))
        .is_some_and(|&(count, last)| count >= MAX_FAILURES && now.saturating_duration_since(last) < PAUSE)
}

/// Whether connector `id` is left out of new sessions now (its pause hasn't ended).
pub fn paused_now(id: &str) -> bool {
    paused(id, Instant::now())
}

/// Counts a failure of connector `id` at `now`.
pub(super) fn count_failure(id: &str, now: Instant) {
    let mut all = FAILURES.locked();
    let entry = all.get_or_insert_with(HashMap::new).entry(id.to_owned()).or_insert((0, now));
    let count = if now.saturating_duration_since(entry.1) > FORGET_AFTER { 1 } else { entry.0 + 1 };
    *entry = (count, now);
}

/// Connector `id` just ran (a check in Extensions listed its tools, or it answered a session through
/// `maneki-host mcp local`, `connectorRan`): its failures start over, and sessions take it again at once.
pub fn ran(id: &str) {
    if let Some(all) = FAILURES.locked().as_mut() {
        all.remove(id);
    }
}

/// Whether `id` at `stage` is reported for the first time while this host runs.
fn first_report(id: &str, stage: Stage) -> bool {
    REPORTED.locked().get_or_insert_with(HashSet::new).insert((id.to_owned(), stage))
}

/// A bare `command` of a connector that sets its own `PATH` may be found there: `maneki-host mcp local` starts it with
/// that `PATH`, and serves no tools if it isn't there either, so it's left to that.
fn on_own_path(connector: &Connector, command: &str) -> bool {
    let bare = !(command.contains('/') || (cfg!(windows) && command.contains('\\')));
    bare && connector.env.keys().any(|k| if cfg!(windows) { k.eq_ignore_ascii_case("PATH") } else { k == "PATH" })
}

/// `connectorFailed`: `maneki-host mcp local` couldn't start connector `id` for `bot`, or it ended before it answered.
pub fn failed(hub: &Hub, bot: &str, id: &str, stage: Stage, error: &str) -> Result<()> {
    hub.store.bot(bot)?.filter(|row| !row.deleted).context("unknown bot")?;
    let connector = super::connectors(&hub.store)?.into_iter().find(|c| c.id == id).context("unknown connector")?;
    tell(hub, bot, &connector, stage, Some(error));
    count_failure(id, Instant::now());
    Ok(())
}

/// Tells `bot`'s chat that `connector` isn't there and why (`error`: what failed, read for `Start` and `Exited`).
fn tell(hub: &Hub, bot: &str, connector: &Connector, stage: Stage, error: Option<&str>) {
    let command = connector.command.as_deref().unwrap_or_default();
    let name = &connector.name;
    let text = match stage {
        Stage::Missing => format!(
            "The connector {name} isn't in this chat: it runs with {command}, which isn't installed on this computer. \
             Install {command}, or remove {name} and add it again another way in Extensions."
        ),
        Stage::Credentials => {
            format!("The connector {name} didn't start, so this chat goes on without it: its keys couldn't be read.")
        }
        Stage::Start | Stage::Exited => format!(
            "The connector {name} didn't start, so this chat goes on without it: {}",
            maneki_agent::acp::truncate(error.unwrap_or_default(), 600)
        ),
        Stage::Paused => format!(
            "The connector {name} isn't in this chat: it failed to start {MAX_FAILURES} times in a row. Codync tries it \
             again in an hour, or as soon as checking it in Extensions works."
        ),
    };
    // The pause is quieted on its own: the failure notices that led to it were told minutes before, and would hide it.
    let quiet_key = if stage == Stage::Paused { format!("{}#paused", connector.id) } else { connector.id.clone() };
    server_notice::tell(hub, bot, Server::Connector, &quiet_key, &text);
    if first_report(&connector.id, stage) {
        let mut props =
            Map::from_iter([("stage".to_owned(), json!(stage)), ("runtime".to_owned(), json!(Runtime::of(command)))]);
        if stage == Stage::Missing {
            props.insert("program".to_owned(), json!(Program::of(command)));
        }
        analytics::capture(hub, Event::ConnectorUnavailable, props);
    }
}
