//! `type_login`: types a saved login only into its own site or app, and a password only into a
//! password field, so a misled bot can't paste it into a page or chat that would show it.
//! Before typing, the focused field is read from accessibility (which app, which web pages,
//! whether it's secure): by Codync Screen on macOS and by the host over AT-SPI on Linux
//! (`maneki_computer::atspi`), then the driver (or on Linux desktops it doesn't support, Codync Screen)
//! types; by the host on Windows, which writes into the very control it checked
//! (`maneki_computer::uia`). Anything unreadable refuses.

#[cfg(not(windows))]
use super::cua;
#[cfg(target_os = "linux")]
use super::portal_tools;
use super::{Screen, computer::Backend};
use crate::hub::Hub;
use crate::market::logins;
use anyhow::{Result, anyhow};
use maneki_computer::FocusedField;
#[cfg(target_os = "macos")]
use maneki_screen_protocol::FocusedFieldReply;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const TYPE_LOGIN: &str = "type_login";

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum LoginField {
    Username,
    Password,
}

#[derive(Deserialize)]
struct LoginArgs {
    login: String,
    field: LoginField,
    pid: Option<i64>,
}

/// How a `type_login` call ended, as `login_typed` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Typed,
    /// The arguments, the saved login or its password couldn't be used.
    BadRequest,
    /// The focused field couldn't be read.
    Unreadable,
    /// Linux: the window in front shows none of its controls to accessibility.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "only Linux tells it from another unread field"))]
    NotShown,
    /// Windows: the app asked for isn't the one in front.
    #[cfg_attr(not(windows), expect(dead_code, reason = "only Windows reads just the front app"))]
    NotFront,
    /// The field is in another site's page, or in none: a window of the browser's own, or another app.
    WrongSite {
        in_page: bool,
    },
    NotPassword,
    TypeFailed,
}

/// Why a call typed nothing: what's counted, and what the agent is told.
#[derive(Debug)]
pub(super) struct Refused {
    pub(super) outcome: Outcome,
    pub(super) error: anyhow::Error,
}

impl Outcome {
    pub(super) fn refused(self, error: impl Into<anyhow::Error>) -> Refused {
        Refused { outcome: self, error: error.into() }
    }
}

pub(super) fn tool() -> Value {
    let front = if cfg!(windows) { " On Windows that app's window must be in front." } else { "" };
    json!({
        "name": TYPE_LOGIN,
        "description": format!("Type a saved login (see list_logins / request_login) into an app's focused sign-in field: click the field first, then pass that app's `pid`. Works only when the field belongs to the login's website or app; `password` only into a password field. You never see the value.{front}"),
        "inputSchema": {
            "type": "object",
            "properties": {
                "login": {"type": "string", "description": "The login's id."},
                "field": {"type": "string", "enum": ["username", "password"]},
                "pid": {"type": "integer", "description": "The app with the sign-in field (from list_windows); the frontmost app when left out."},
            },
            "required": ["login", "field"],
        },
    })
}

pub(super) async fn type_login(hub: &Arc<Hub>, bot: &str, backend: Backend, args: Value) -> Result<Value> {
    let result = attempt(hub, bot, backend, args).await;
    let outcome = result.as_ref().map_or_else(|refused| refused.outcome, |_| Outcome::Typed);
    crate::analytics::login_typed(hub, outcome);
    result.map_err(|refused| refused.error)
}

async fn attempt(hub: &Arc<Hub>, bot: &str, backend: Backend, args: Value) -> Result<Value, Refused> {
    let bad = |e| Outcome::BadRequest.refused(e);
    let a: LoginArgs = serde_json::from_value(args).map_err(|e| bad(anyhow!("invalid type_login call: {e}")))?;
    let login = logins::get(&hub.store, &a.login).map_err(bad)?;
    // Resolved before the field is read (an `op://` reference takes seconds), so nothing slow
    // sits between the check and the typing.
    let (text, password) = match a.field {
        LoginField::Username => (login.username, false),
        LoginField::Password => {
            (crate::market::passwords::resolve(&hub.store, &login.password).await.map_err(bad)?, true)
        }
    };
    deliver(&hub.screen, bot, backend, a.pid, Wanted { site: login.site, password }, text).await
}

/// What the focused field has to be for the value to go into it.
struct Wanted {
    site: String,
    password: bool,
}

/// Checks the focused field and types `text` into it.
#[cfg(not(windows))]
async fn deliver(
    screen: &Screen,
    bot: &str,
    backend: Backend,
    pid: Option<i64>,
    wanted: Wanted,
    text: String,
) -> Result<Value, Refused> {
    let field = focused_field(screen, pid).await?;
    check(&field, &wanted.site, wanted.password)?;
    type_text(screen, bot, backend, &field, text).await.map_err(|e| Outcome::TypeFailed.refused(e))
}

/// Checks the focused field and writes `text` into that same control, so focus moving
/// meanwhile can't send it anywhere else.
#[cfg(windows)]
async fn deliver(
    _screen: &Screen,
    _bot: &str,
    _backend: Backend,
    pid: Option<i64>,
    wanted: Wanted,
    text: String,
) -> Result<Value, Refused> {
    use maneki_computer::uia::{self, Refused as Uia};
    let filled = uia::fill(pid, text, move |field| check(field, &wanted.site, wanted.password)).await;
    let app = filled.map_err(|refused| match refused {
        Uia::Unreadable(e) => Outcome::Unreadable.refused(e),
        Uia::NotFront(e) => Outcome::NotFront.refused(e),
        Uia::Check(refused) => refused,
        Uia::TypeFailed(e) => Outcome::TypeFailed.refused(e),
    })?;
    Ok(typed(&app))
}

fn typed(app: &str) -> Value {
    json!({"content": [{"type": "text", "text": format!("Typed the saved value into {app}. Take a fresh look to check it landed.")}]})
}

#[cfg(target_os = "macos")]
async fn focused_field(screen: &Screen, pid: Option<i64>) -> Result<FocusedField, Refused> {
    let read = async { screen.link()?.call(&maneki_screen_protocol::FocusedField { pid }).await };
    Ok(from_helper(read.await.map_err(|e| Outcome::Unreadable.refused(e))?))
}

/// Linux has one focus, in the active window, so `pid` can't pick another app.
#[cfg(target_os = "linux")]
async fn focused_field(_screen: &Screen, _pid: Option<i64>) -> Result<FocusedField, Refused> {
    use maneki_computer::atspi::{self, NotShown};
    atspi::focused_field().await.map_err(|e| {
        let outcome = if e.is::<NotShown>() { Outcome::NotShown } else { Outcome::Unreadable };
        outcome.refused(e)
    })
}

#[cfg(target_os = "macos")]
fn from_helper(focus: FocusedFieldReply) -> FocusedField {
    FocusedField { app: focus.app, pid: focus.pid, pages: focus.url.into_iter().collect(), secure: focus.secure }
}

/// Whether `field` may get `site`'s username, or its password: every page it sits in is the site's (for an app's login,
/// without a page, the app is), and a password goes only into a password field.
fn check(field: &FocusedField, site: &str, password: bool) -> Result<(), Refused> {
    let wrong = if field.pages.is_empty() {
        (!logins::matches(site, None, &field.app)).then_some(&field.app)
    } else {
        field.pages.iter().find(|page| !logins::matches(site, Some(page), &field.app))
    };
    if let Some(place) = wrong {
        let wanted = if logins::is_website(site) { format!("a page of {site}") } else { site.to_owned() };
        return Err(Outcome::WrongSite { in_page: !field.pages.is_empty() }.refused(anyhow!(
            "The focused field is in {place}, not in {wanted}. Open {site} and click its sign-in field first."
        )));
    }
    if password && !field.secure {
        return Err(Outcome::NotPassword.refused(anyhow!(
            "Click into the password field first; type_login types a password only into a password field."
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
async fn type_text(screen: &Screen, bot: &str, backend: Backend, field: &FocusedField, text: String) -> Result<Value> {
    let app = &field.app;
    match backend {
        Backend::Driver => {
            // macOS: into the checked app, in the background; Linux: the front window it checked.
            let args = if cfg!(target_os = "macos") {
                json!({"pid": field.pid, "text": text})
            } else {
                json!({"scope": "desktop", "text": text})
            };
            // The driver's answer may quote what it typed: the agent gets only the outcome.
            let res = cua::call(screen, bot, "type_text", args).await?;
            if res["isError"] == true {
                anyhow::bail!("Couldn't type into {app}'s field. Click it again and retry.");
            }
            Ok(typed(app))
        }
        #[cfg(target_os = "linux")]
        Backend::Portal => portal_tools::type_text(screen, text).await,
    }
}
