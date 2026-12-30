//! Grant requests: a device that doesn't reach this computer asks for a grant through its own host (`setBotComputer`
//! there, a `request` call here), and someone allows it here, on an approval card in this computer's lead bot's chat
//! (a stored action, `crate::actions`, so every client shows it and a press after a restart still works). Nothing is
//! granted until then: a computer can't grant itself ([who may grant](../../../docs/features/remote-computers.md#the-grant)).

use super::computers::Allowed;
use super::grants::{self, Grant};
use crate::LockExt;
use crate::actions::{self, Gate, Kind};
use crate::analytics::GrantRefused;
use crate::hub::Hub;
use crate::store::ActionState;
use anyhow::{Context, Result, anyhow, bail};
use maneki_network::CloudMember;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long a request waits for someone to allow it.
const WAITS: Duration = Duration::from_hours(24);
/// Requests waiting at once, from every computer.
const MAX_WAITING: usize = 20;

/// Whether `row` is a grant request's (they belong to no turn: a turn ending leaves them waiting).
pub fn is_request(kind: &str) -> bool {
    kind == Kind::RemoteGrant.as_str()
}

/// Whether `bot` can be a bot's address name, as `network::handles` makes them: letters, digits, `-` and `_`. The calling
/// computer says it, and the card repeats it, so nothing else gets that far; `*` (every bot) is only the user's to give.
pub fn is_address_name(bot: &str) -> bool {
    (1..=crate::network::MAX_NUMBERED).contains(&bot.chars().count())
        && bot.chars().all(|c| (c.is_alphanumeric() && !maneki_network::is_unseen(c)) || matches!(c, '-' | '_'))
}

/// Where each of `folders` really is now: a full path with its links followed, anything else as it was asked for
/// (`grants::set` refuses it).
fn real(folders: &[String]) -> Vec<String> {
    let real = |f: &str| super::paths::real(Path::new(f)).to_string_lossy().into_owned();
    folders.iter().map(|f| f.trim()).map(|f| if Path::new(f).is_absolute() { real(f) } else { f.to_owned() }).collect()
}

/// `real` folders as the card shows them. A request is read once for its card and once more when it is allowed, and
/// each time the same reading is both compared and used, so the card never shows one place while Allow gives another.
fn shown(real: &[String]) -> Vec<String> {
    real.iter().map(|f| visible(f)).collect()
}

/// `text` with a mark for every character that wouldn't show.
fn visible(text: &str) -> String {
    text.chars().map(|c| if maneki_network::is_unseen(c) { '\u{fffd}' } else { c }).collect()
}

/// One request at a time, from reading what waits to saving its row: two quick ones never both miss each other,
/// nor pass the limit together.
static ASKING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `request {files, shell, screen, folders}` from `computer`'s bot `bot`: puts up the card, answers at once.
pub fn request(
    hub: &Arc<Hub>,
    network: &str,
    computer_id: &str,
    computer: &str,
    bot: &str,
    args: &Value,
) -> Result<Value> {
    let wanted: Allowed =
        serde_json::from_value(args.clone()).context("a request names files, shell, screen, folders")?;
    let wanted = wanted.normal();
    if wanted.named().is_empty() {
        bail!("a request asks for at least one of files, shell, screen");
    }
    if wanted.folders.len() > grants::MAX_FOLDERS {
        bail!("a grant names at most {} folders", grants::MAX_FOLDERS);
    }
    let card_name = visible(computer);
    let cloud = crate::network::cloud::of(hub, network, computer_id);
    let on_card = shown(&real(&wanted.folders));
    let posted = {
        let _one = ASKING.locked();
        let waiting = waiting(hub);
        // A new request from the same bot replaces the one it had waiting.
        let (theirs, others): (Vec<_>, Vec<_>) =
            waiting.into_iter().partition(|r| r.payload["computerId"] == computer_id && r.payload["bot"] == bot);
        for row in &theirs {
            actions::withdraw(hub, row, "asked again");
        }
        let payload = json!({"network": network, "computerId": computer_id, "computer": computer, "bot": bot,
            "files": wanted.files, "shell": wanted.shell, "screen": wanted.screen, "sandbox": wanted.sandbox,
            "folders": wanted.folders, "shown": on_card});
        sandbox_back_on(hub, computer_id, bot, &wanted)?;
        // Asking for no more than it has (a toggle lowered, a folder dropped) needs nobody's Allow: it only takes away.
        if grants::of(hub, computer_id, bot).is_some_and(|g| within(&wanted, &g)) {
            execute(hub, &payload)?;
            return Ok(json!({"granted": true}));
        }
        if others.len() >= MAX_WAITING {
            bail!("{MAX_WAITING} requests are waiting on that computer already. Allow or decline some there first.");
        }
        let lead = crate::chat::lead::id(&hub.store)?.ok_or_else(|| {
            anyhow!("That computer has no lead bot to show the request to. Allow it there with `maneki-host network grants set`.")
        })?;
        let ask = actions::Ask {
            kind: Kind::RemoteGrant,
            payload,
            title: format!("{bot} on {card_name} asks to use this computer: {}", asked(&wanted)),
            detail: detail(&wanted, &on_card, &card_name, cloud.as_ref()),
            gate: Gate::Always,
            deadline: tokio::time::Instant::now() + WAITS,
        };
        (actions::post(hub, &lead, None, ask)?, lead)
    };
    let hub = hub.clone();
    tokio::spawn(async move {
        let (posted, lead) = posted;
        if let Err(error) = actions::shown(&hub, &lead, posted).await {
            tracing::info!(error = format!("{error:#}"), "a grant request ended without a grant");
        }
    });
    Ok(json!({"pending": true}))
}

/// A request that keeps the sandbox on, from a bot whose commands run without it here: turning it back on only takes
/// away, so it applies to the grant at once, even when the rest of the request (more toggles or folders) waits for
/// Allow; the commands left running without it stop.
fn sandbox_back_on(hub: &Hub, computer_id: &str, bot: &str, wanted: &Allowed) -> Result<()> {
    if wanted.unsandboxed() {
        return Ok(());
    }
    if let Some(changed) = grants::sandbox_back_on(hub, computer_id, bot)? {
        super::grant_changed(hub, &changed);
    }
    Ok(())
}

/// What the card's title names, as the apps call each: the grants, and the sandbox turned off.
fn asked(wanted: &Allowed) -> String {
    let asked = [
        (wanted.files, "Files"),
        (wanted.shell, "Shell"),
        (wanted.screen, "Use the computer"),
        (wanted.unsandboxed(), "No sandbox"),
    ];
    asked.into_iter().filter_map(|(on, name)| on.then_some(name)).collect::<Vec<_>>().join(", ")
}

/// Whether `grant` gives its bot nothing it doesn't have here already.
pub fn adds_nothing(hub: &Hub, grant: &Grant) -> bool {
    let wanted = Allowed {
        files: grant.files,
        shell: grant.shell,
        screen: grant.screen,
        sandbox: grant.sandbox,
        folders: grant.folders.clone(),
    };
    grant.is_empty() || grants::of(hub, &grant.computer_id, &grant.bot).is_some_and(|now| within(&wanted, &now))
}

/// Whether `wanted` gives nothing `grant` doesn't: no toggle it lacks, every folder inside one of its folders, and no
/// sandbox taken away (turning it off is more, never less).
fn within(wanted: &Allowed, grant: &Grant) -> bool {
    let inside = |folder: &String| {
        let real = super::paths::real(Path::new(folder));
        grant.folders.iter().any(|g| real.starts_with(g))
    };
    (!wanted.files || grant.files)
        && (!wanted.shell || grant.shell)
        && (!wanted.screen || grant.screen)
        && (!wanted.unsandboxed() || grant.unsandboxed())
        && wanted.folders.iter().all(inside)
}

/// What the card explains: first whose machine a cloud computer is, then what each grant gives, in the folders asked for
/// (`on_card`: where they really are).
fn detail(wanted: &Allowed, on_card: &[String], computer: &str, cloud: Option<&CloudMember>) -> String {
    let mut lines: Vec<String> = cloud.iter().map(|c| crate::network::cloud::warning(c, computer)).collect();
    if wanted.files {
        lines.push(format!("Files: reads and changes files in {}.", on_card.join(", ")));
    }
    if wanted.shell {
        lines.push(format!("Shell: runs commands on this computer as you, from {computer}, in those folders."));
    }
    if wanted.unsandboxed() {
        lines.push(
            "No sandbox: its commands reach everything you can on this computer, not only those folders: your \
             credentials, secrets in the environment, Git hooks, and Codync's own data, with which it could give itself \
             more."
                .to_owned(),
        );
    }
    if wanted.screen {
        lines.push("Use the computer: sees and controls this screen, signed-in apps included.".to_owned());
    }
    lines.push(
        "Allow only what you'd let that bot, and whoever runs its computer, do here; you can turn it off any time."
            .to_owned(),
    );
    lines.join("\n")
}

/// The grant requests waiting here.
fn waiting(hub: &Hub) -> Vec<crate::store::ActionRow> {
    let pending = hub.store.actions_in(ActionState::Pending).unwrap_or_default();
    pending.into_iter().filter(|row| is_request(&row.kind)).collect()
}

/// What `computer_id`'s bot `bot` asked for here and waits on, if anything.
pub fn waiting_for(hub: &Hub, computer_id: &str, bot: &str) -> Option<Allowed> {
    let row = waiting(hub).into_iter().find(|r| r.payload["computerId"] == computer_id && r.payload["bot"] == bot)?;
    serde_json::from_value(row.payload).ok()
}

/// Grants what an allowed request asked for (`actions::exec`).
pub fn execute(hub: &Hub, payload: &Value) -> Result<Value> {
    let text = |k: &str| payload[k].as_str().map(str::to_owned).with_context(|| format!("a request without `{k}`"));
    let wanted: Allowed = serde_json::from_value(payload.clone())?;
    // A card from before an update says nothing of where its folders really are; it waits up to a day (`WAITS`).
    let Ok(on_card) = serde_json::from_value::<Vec<String>>(payload["shown"].clone()) else {
        crate::analytics::remote_grant_refused(hub, GrantRefused::OldCard);
        bail!("Codync was updated after this request was made, so nothing was given. The bot has to ask again.");
    };
    let folders = real(&wanted.folders);
    if shown(&folders) != on_card {
        crate::analytics::remote_grant_refused(hub, GrantRefused::FolderMoved);
        bail!(
            "A folder in this request leads somewhere else now than the card said, so nothing was given. The bot has to ask again."
        );
    }
    let grant = Grant {
        network: text("network")?,
        computer_id: text("computerId")?,
        computer: text("computer")?,
        bot: text("bot")?,
        files: wanted.files || wanted.shell,
        shell: wanted.shell,
        screen: wanted.screen,
        sandbox: wanted.sandbox,
        folders,
        made: Vec::new(),
        generation: 0,
        at: 0,
    };
    let changed = grants::set(hub, grant)?;
    super::grant_changed(hub, &changed);
    Ok(json!({"granted": true}))
}
