//! `CodeBuddy`'s ACP extensions (its CLI runs `CodeBuddy` Code and `WorkBuddy`): a prompt that fails answers `refusal`
//! with the error in `_meta["codebuddy.ai/errorMessage"]`, `authenticate` posts the sign-in page on
//! `_codebuddy.ai/authUrl`, and `_codebuddy.ai/getUserInfo` names the signed-in account.

use super::{Acp, Incoming, rpc_error};
use anyhow::Result;
use serde_json::{Value, json};
use std::time::Duration;

/// A `session/prompt` answer, with the error `CodeBuddy` hides in a refusal returned as that error, so a sign-in, a
/// fallback or the agent's own words follow from it as from any other agent's error answer.
pub fn prompt_result(result: Value) -> Result<Value> {
    let Some(raw) = result["_meta"]["codebuddy.ai/errorMessage"].as_str().filter(|_| result["stopReason"] == "refusal")
    else {
        return Ok(result);
    };
    let error =
        serde_json::from_str::<Value>(raw).ok().filter(Value::is_object).unwrap_or_else(|| json!({"message": raw}));
    Err(rpc_error(&error).into())
}

/// The sign-in page `authenticate` posted, when it is a web page: the host opens it in the browser.
pub fn sign_in_url(incoming: &Incoming) -> Option<String> {
    let Incoming::Notification { method, params } = incoming else { return None };
    let url = params["authUrl"].as_str().filter(|_| method == "_codebuddy.ai/authUrl")?;
    let url = reqwest::Url::parse(url).ok()?;
    (matches!(url.scheme(), "https" | "http") && url.has_host()).then(|| url.into())
}

/// Whether an account is signed in (signed out, the answer has no `userInfo`). `None`: it didn't say. Nothing else
/// of the answer is read: it carries the account's tokens.
pub async fn signed_in(acp: &Acp) -> Option<bool> {
    let info = tokio::time::timeout(Duration::from_secs(15), acp.request("_codebuddy.ai/getUserInfo", json!({})));
    info.await.ok()?.ok().map(|info| !info["userInfo"].is_null())
}
