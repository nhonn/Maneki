//! Cursor's plan usage, using the app's `state.vscdb` or CLI's `auth.json` login.
//! Unified plans use the dashboard service's weekly allowance. The website's
//! usage summary reports only the legacy monthly pools. The token is never logged.

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{Window, iso_ms};

/// Whether the dashboard last named a unified plan, so a failed poll keeps its weekly reading.
static LAST_UNIFIED: AtomicBool = AtomicBool::new(false);

/// Which reading a poll reports.
#[derive(Debug, PartialEq)]
enum Route {
    /// The dashboard's weekly window, or `None` to keep the last one.
    Unified(Option<Vec<Window>>),
    /// The legacy plan's usage summary.
    Summary,
}

pub async fn collect() -> Option<Vec<Window>> {
    let token = tokio::task::spawn_blocking(read_token).await.ok().flatten()?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;

    let status_request = client
        .post("https://api2.cursor.sh/aiserver.v1.DashboardService/GetSandUsageStatus")
        .bearer_auth(&token)
        .header("Connect-Protocol-Version", "1")
        .json(&serde_json::json!({}));
    let status = read_response(status_request).await;
    let route = choose(status.as_ref(), LAST_UNIFIED.load(Ordering::Relaxed));
    LAST_UNIFIED.store(matches!(route, Route::Unified(_)), Ordering::Relaxed);
    if let Route::Unified(windows) = route {
        return windows;
    }

    let summary_request = client
        .get("https://cursor.com/api/usage-summary")
        .header("Cookie", session_cookie(&token)?)
        .header("Accept", "application/json");
    let summary = read_response(summary_request).await?;
    Some(parse(&summary))
}

/// The dashboard service is internal: when it fails, a legacy plan still reads its summary,
/// while a unified plan keeps its last weekly reading (its summary pools read zero).
fn choose(status: Option<&Value>, last_unified: bool) -> Route {
    let unified = status.map_or(last_unified, |s| s["isUnified"].as_bool() == Some(true));
    if unified { Route::Unified(status.and_then(parse_unified)) } else { Route::Summary }
}

async fn read_response(request: reqwest::RequestBuilder) -> Option<Value> {
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        tracing::debug!(status = %response.status(), "cursor usage request was refused");
        return None;
    }
    response.json::<Value>().await.ok()
}

fn parse_unified(status: &Value) -> Option<Vec<Window>> {
    let percent = non_negative(status["usagePercent"].as_f64())?;
    let resets = status["nextResetTimestampUtc"].as_str().and_then(iso_ms);
    Some(vec![Window::new("weekly", "Weekly", percent, resets)])
}

fn cli_auth_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    return Some(dirs::home_dir()?.join(".cursor/auth.json"));
    #[cfg(windows)]
    return Some(dirs::config_dir()?.join("Cursor/auth.json"));
    #[cfg(not(any(target_os = "macos", windows)))]
    Some(dirs::config_dir()?.join("cursor/auth.json"))
}

fn app_db_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("Cursor/User/globalStorage/state.vscdb"))
}

fn read_token() -> Option<String> {
    read_saved_token(cli_auth_path().as_deref(), app_db_path().as_deref())
}

/// The app or CLI left a login file here. Whether it's still valid only a reading tells.
pub fn login_saved() -> bool {
    [cli_auth_path(), app_db_path()].into_iter().flatten().any(|path| path.is_file())
}

fn read_saved_token(cli_path: Option<&Path>, app_path: Option<&Path>) -> Option<String> {
    // A stale CLI login must not hide an already-working desktop login.
    let usable = |token: &String| session_cookie(token).is_some();
    app_path.and_then(read_app_token).filter(usable).or_else(|| read_cli_token(cli_path?).filter(usable))
}

fn read_cli_token(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let auth: Value = serde_json::from_str(&raw).ok()?;
    Some(token_text(auth["accessToken"].as_str()?))
}

fn read_app_token(path: &Path) -> Option<String> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    conn.busy_timeout(Duration::from_millis(200)).ok()?;
    let raw =
        conn.query_row("SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken'", [], stored_text).ok()?;
    let token = token_text(&raw);
    (!token.is_empty()).then_some(token)
}

/// `state.vscdb` stores the token as text or as a blob.
fn stored_text(row: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    let (rusqlite::types::ValueRef::Text(bytes) | rusqlite::types::ValueRef::Blob(bytes)) = row.get_ref(0)? else {
        return Ok(String::new());
    };
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

/// The column is sometimes the raw token and sometimes a JSON string.
fn token_text(raw: &str) -> String {
    let trimmed = raw.trim();
    serde_json::from_str::<String>(trimmed).unwrap_or_else(|_| trimmed.to_owned())
}

fn jwt_sub(token: &str) -> Option<String> {
    let claims = crate::accounts::jwt_claims(token)?;
    let sub = claims["sub"].as_str().filter(|s| !s.is_empty())?;
    Some(sub.to_owned())
}

fn session_cookie(token: &str) -> Option<String> {
    cookie(&jwt_sub(token)?, token)
}

fn cookie(sub: &str, token: &str) -> Option<String> {
    if sub.contains([';', ' ', '\r', '\n']) || token.contains([';', ' ', '\r', '\n']) {
        return None;
    }
    Some(format!("WorkosCursorSessionToken={sub}::{token}"))
}

fn parse(body: &Value) -> Vec<Window> {
    let mut windows = Vec::new();
    let resets = body["billingCycleEnd"].as_str().and_then(iso_ms);
    let plan = &body["individualUsage"]["plan"];
    if body["isUnlimited"].as_bool() == Some(true) {
        windows.push(Window::note("unlimited", "Monthly", "Unlimited"));
    } else if plan["enabled"].as_bool().unwrap_or(true)
        && let Some(percent) = non_negative(plan["totalPercentUsed"].as_f64())
    {
        windows.push(Window::new("monthly", "Monthly", percent, resets));
    }
    if let Some(percent) = non_negative(plan["autoPercentUsed"].as_f64()) {
        windows.push(Window::new("auto", "Auto", percent, resets));
    }
    if let Some(percent) = non_negative(plan["apiPercentUsed"].as_f64()) {
        // interface-text-ok: the same in every language
        windows.push(Window::new("api", "API", percent, resets));
    }
    if let Some(window) = spend("on_demand", "On-Demand", &body["individualUsage"]["onDemand"], resets) {
        windows.push(window);
    }
    if body["limitType"].as_str() == Some("team")
        && let Some(window) = spend("team", "Team", &body["teamUsage"]["onDemand"], resets)
    {
        windows.push(window);
    }
    windows
}

fn spend(id: &str, label: &str, node: &Value, resets: Option<i64>) -> Option<Window> {
    if node["enabled"].as_bool() == Some(false) {
        return None;
    }
    let limit = node["limit"].as_f64().filter(|n| *n > 0.0)?;
    let used = node["used"].as_f64().unwrap_or(0.0);
    Some(Window::new(id, label, (used / limit * 100.0).clamp(0.0, 100.0), resets))
}

fn non_negative(value: Option<f64>) -> Option<f64> {
    value.filter(|n| n.is_finite() && *n >= 0.0).map(|n| n.clamp(0.0, 100.0))
}
