//! How a change to the bot reaches a session that is already live ([every scenario](../../../../docs/plans/cold-rebase.md#every-scenario)):
//! now (the agent restarts into the same session before its next turn, with its launch settings and servers as they
//! are now: a tool taken away, permissions, credentials, a repair, tools on an agent that defers them, a connection
//! the conversation waits on), or at the rebase, the session going on as it opened meanwhile (a tool given to an
//! agent that loads its tools upfront while its cache is warm, a setting the agent reads only as it starts)
//! ([decision 1](../../../../docs/plans/cold-rebase.md#decisions)). A change waits only where a rebase can come
//! (`Actor::can_rebase`); anywhere else it applies now.

/// What changed in the bot's connectors, or in one of Codync's own servers it switches (computer use, team
/// management, Codync's memory, the project's linked servers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    /// Nothing that reaches a session.
    None,
    /// One or more turned off: their tools go at once on every agent, a safety boundary.
    Removed,
    /// One or more turned on by the user.
    Added,
    /// A Composio app turned on: its tools come through the one `composio` server, which no warm patch lists
    /// (`market::told` lists connectors only), so it reaches the session at once.
    App,
    /// A connection the bot itself asked for (`request_connection`) was set up: the conversation waits on it.
    Asked,
    /// A paused connector works again (`market::unavailable`).
    Back,
}

impl Change {
    /// What the user's change of the bot's connectors from `before` to `after` is.
    pub(super) fn of(before: &[String], after: &[String]) -> Self {
        if before.iter().any(|id| !after.contains(id)) {
            Self::Removed
        } else if after.iter().any(|id| !before.contains(id) && id.starts_with(crate::market::composio::PREFIX)) {
            Self::App
        } else if after.iter().any(|id| !before.contains(id)) {
            Self::Added
        } else {
            Self::None
        }
    }

    /// A server the bot has `before` and `after` (a switch): taken away, given, or neither.
    pub(super) fn switched(before: bool, after: bool) -> Self {
        match (before, after) {
            (true, false) => Self::Removed,
            (false, true) => Self::Added,
            _ => Self::None,
        }
    }
}

/// When a change reaches the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Apply {
    Nothing,
    /// The agent restarts into its session before its next turn, with its launch settings and servers as they are
    /// now (`restart_before_turn`). On an agent that defers its MCP tools the cached prefix stays, and the agent tells
    /// the model of the new tools itself, so Codync sends no patch.
    Now,
    /// The session goes on as it opened until the rebase folds the change in: a new tool's server set differs from
    /// the one it opened with (and a connector's `connectors` warm patch says so, `market::told`), a setting the
    /// agent reads as it starts waits as a `settings` one.
    AtRebase,
}

/// How a change of tools reaches a session on an agent that defers its MCP tools behind tool search (`defers`), which
/// may wait for the rebase or not (`waits`: its cache is warm, an unknown TTL counting as warm, and a rebase can come
/// to it, `Actor::can_rebase`).
pub(super) fn reach(change: Change, defers: bool, waits: bool) -> Apply {
    match change {
        Change::None => Apply::Nothing,
        Change::Removed | Change::Asked | Change::App => Apply::Now,
        Change::Added | Change::Back if defers || !waits => Apply::Now,
        Change::Added | Change::Back => Apply::AtRebase,
    }
}

/// A setting the agent reads only as it starts, with no part in its prompt or tools (its own memory where it resumes,
/// Claude Code's session messaging, the size it compacts at): it waits for the rebase where one can come (`can_rebase`,
/// `Actor::can_rebase`), else the agent restarts for it.
pub(super) fn setting(changed: bool, can_rebase: bool) -> Apply {
    match (changed, can_rebase) {
        (false, _) => Apply::Nothing,
        (true, true) => Apply::AtRebase,
        (true, false) => Apply::Now,
    }
}
