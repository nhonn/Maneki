//! Which failures move a bot on to its next agent, read from what the agent answered over ACP: the JSON-RPC code,
//! the adapter's category (`errorKind`), and the host's own `Failure`. The agents
//! retry what is worth retrying before they answer with an error, so Codync never asks the same agent again in that
//! turn. The one exception is a failure while the computer is offline, which no category tells apart (Claude's adapter
//! calls a refused connection `server_error`): the actor checks the network first (`network`), and then the turn
//! waits for it on the same chain instead (`agent::bot::fallback::went_offline`).

use codync_agent::acp::{Failure, FailureKind, RpcError, provider_auth, signed_out};
use serde::{Deserialize, Serialize};

/// Why an agent couldn't answer, and how long it rests for it (see `rest`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    /// The plan's usage limit: it comes back when the limit resets.
    UsageLimit,
    /// No credits left, or the account is on hold.
    OutOfCredits,
    RateLimited,
    /// The provider is overloaded or failing.
    Overloaded,
    SignedOut,
    /// The provider of the bot's model refused its key or the model, on an agent that runs models of many providers
    /// (`codync_agent::acp::provider_auth`): the agent's sign-in and its other providers are fine.
    ProviderAuth,
    /// The agent didn't start, stopped answering, or exited.
    NotStarting,
    /// The agent doesn't have the step's model.
    ModelMissing,
    /// A fallback step lacks the mode the bot works in and any no freer than it, or won't switch to it.
    ModeMissing,
}

impl Reason {
    /// Its rest ends by time alone: a usage limit, a rate limit, an overload. A sign-in, credits or an agent that won't
    /// start need the user.
    pub fn ends_by_time(self) -> bool {
        match self {
            Self::UsageLimit | Self::RateLimited | Self::Overloaded => true,
            Self::OutOfCredits
            | Self::SignedOut
            | Self::ProviderAuth
            | Self::NotStarting
            | Self::ModelMissing
            | Self::ModeMissing => false,
        }
    }

    /// A network failure may read as it (Claude's adapter calls a refused connection an overload; an unreachable
    /// sign-in server, signed out); the others only the agent's account explains (`went_offline`).
    pub fn may_be_network(self) -> bool {
        match self {
            Self::Overloaded | Self::SignedOut | Self::NotStarting => true,
            Self::UsageLimit
            | Self::OutOfCredits
            | Self::RateLimited
            | Self::ProviderAuth
            | Self::ModelMissing
            | Self::ModeMissing => false,
        }
    }

    /// The provider said it of the account, however the agent was started. A one-shot job (`jobs`) starts its agent its
    /// own way (a read-only sandbox, which may hide the sign-in; a cheaper model), so its other failures may be its own.
    pub fn of_account(self) -> bool {
        match self {
            Self::UsageLimit | Self::OutOfCredits => true,
            Self::RateLimited
            | Self::Overloaded
            | Self::SignedOut
            | Self::ProviderAuth
            | Self::NotStarting
            | Self::ModelMissing
            | Self::ModeMissing => false,
        }
    }

    /// Translation key for the compact switch divider.
    pub fn switch_label(self) -> &'static str {
        match self {
            Self::UsageLimit => "Usage limit",
            Self::OutOfCredits => "Out of credits",
            Self::RateLimited => "Rate limited",
            Self::Overloaded => "Overloaded",
            Self::SignedOut => "Signed out",
            Self::ProviderAuth => "Provider refused",
            Self::NotStarting => "Couldn't start",
            Self::ModelMissing => "Model unavailable",
            Self::ModeMissing => "Mode unavailable",
        }
    }

    /// How the chat says it: "Claude Code reached its usage limit".
    pub fn phrase(self) -> &'static str {
        match self {
            Self::UsageLimit => "reached its usage limit",
            Self::OutOfCredits => "is out of credits",
            Self::RateLimited => "is rate limited",
            Self::Overloaded => "is overloaded",
            Self::SignedOut => "is signed out",
            Self::ProviderAuth => "was refused by its model's provider",
            Self::NotStarting => "couldn't start",
            Self::ModelMissing => "doesn't have this bot's model",
            Self::ModeMissing => "doesn't have this bot's mode",
        }
    }
}

/// How Claude's adapter words a usage limit (the Agent SDK's `USAGE_LIMIT_ERROR_PREFIXES`); it reports it as a
/// `rate_limit` or `billing_error` with this text in the message.
const USAGE_LIMIT_TEXT: [&str; 12] = [
    "You've hit your",
    "You've reached your",
    "You're out of usage credits",
    "Your org is out of usage",
    "Your seat type doesn't include usage credits",
    "Your seat type doesn't include usage",
    "Your usage allocation has been disabled by your admin",
    "Your group's usage limit is set to $0",
    "requires usage credits",
    "You're out of extra usage",
    "Your seat type doesn't include extra usage",
    "usage limit",
];

/// Whether `text` opens with a usage-limit or rate-limit notice streamed by an agent instead of a real reply
/// ("You've hit your 5-hour limit…", "Usage Limit Reached…", "⚠ Individual quota reached…"): skipped when picking a
/// failed turn's progress notes.
pub fn is_limit_notice(text: &str) -> bool {
    let trimmed = text.trim_start();
    codync_agent::acp::refusal::is_limit_notice(trimmed)
        || USAGE_LIMIT_TEXT
            .iter()
            .any(|prefix| trimmed.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix)))
}

/// When `error` itself carries a relative reset duration (`Resets in 3h50m12s.`, as Antigravity's quota notice does),
/// the timestamp `now` plus that duration; `None` when none is named.
pub fn resets_at(error: &anyhow::Error, now: i64) -> Option<i64> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<RpcError>())
        .and_then(|rpc| codync_agent::acp::refusal::resets_in_ms(&rpc.message))
        .and_then(|ms| now.checked_add(ms))
}

/// Why `error` moves the bot on, or `None` when it shouldn't (a stop, a refusal, a bug in the request).
pub fn of(error: &anyhow::Error) -> Option<Reason> {
    // The user decides on its card whether the agent may trust the folder: no other agent takes over meanwhile
    // (`Actor::invite_folder_trust`). Its `Failure` is context, which the chain below doesn't find.
    if codync_agent::trust::refused(error) {
        return None;
    }
    for cause in error.chain() {
        // A refused option of the step's model, like a refused model: another agent may take it.
        if let Some(f) = cause.downcast_ref::<crate::agent::bot::StartFailure>() {
            return (f.kind == crate::agent::bot::StartKind::OptionRefused).then_some(Reason::ModelMissing);
        }
        if let Some(f) = cause.downcast_ref::<Failure>() {
            return match f.kind {
                FailureKind::NotSetUp | FailureKind::Timeout | FailureKind::Exited | FailureKind::StartRace => {
                    Some(Reason::NotStarting)
                }
                FailureKind::NoModel => Some(Reason::ModelMissing),
                FailureKind::ModeMissing => Some(Reason::ModeMissing),
                FailureKind::FolderUntrusted => None,
            };
        }
        if let Some(r) = cause.downcast_ref::<RpcError>() {
            return of_rpc(r);
        }
    }
    None
}

/// The agent can't run until the user signs in, installs it or fixes its provider's key, so retrying won't help: the same
/// tests `analytics::turns::failure_kind` sorts into `not_installed` and `sign_in`.
pub fn needs_setup(error: &anyhow::Error) -> bool {
    if let Some(f) = error.downcast_ref::<Failure>() {
        return matches!(f.kind, FailureKind::NotSetUp);
    }
    codync_agent::acp::needs_sign_in(error) || matches!(of(error), Some(Reason::SignedOut | Reason::ProviderAuth))
}

/// Why an agent's error answer moves the bot on (see [`of`]).
pub fn of_rpc(r: &RpcError) -> Option<Reason> {
    if signed_out(r) {
        return Some(Reason::SignedOut);
    }
    let usage_text = USAGE_LIMIT_TEXT.iter().any(|t| r.message.contains(t));
    // Claude's adapter sends Claude Code's error category (`rate_limit`…); Codex's its turn's `codexErrorInfo`
    // (`usage_limit_exceeded`…), and the crate reads Vibe's exhausted allowance as the same; CodeBuddy its
    // `category` (`auth`…).
    Some(match r.kind.as_deref() {
        Some("usage_limit_exceeded") => Reason::UsageLimit,
        Some("rate_limit" | "billing_error" | "account_on_hold") if usage_text => Reason::UsageLimit,
        Some("billing_error" | "account_on_hold") => Reason::OutOfCredits,
        Some("rate_limit" | "rate_limit_exceeded") => Reason::RateLimited,
        Some(
            "overloaded"
            | "server_error"
            | "server_overloaded"
            | "internal_server_error"
            | "response_too_many_failed_attempts",
        ) => Reason::Overloaded,
        Some("model_not_found") => Reason::ModelMissing,
        Some(provider_auth::KIND) => Reason::ProviderAuth,
        _ if usage_text => Reason::UsageLimit,
        _ => return None,
    })
}
