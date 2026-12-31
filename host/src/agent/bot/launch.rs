//! The agent process: which commands start it, the ACP handshake, the bot's model, and how its instructions are
//! attached to a session request.

use super::{Conn, ServerWatch};
use crate::store::BotConfig;
use anyhow::Result;
use maneki_agent::acp::{self, Acp, Capabilities, Incoming};
use maneki_agent::backends::{self, Launch, LaunchTrail, Server};
use maneki_agent::registry::{Candidate, Cmd};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// ACP's `systemPrompt`: the bot's instructions added to the agent's own.
pub(crate) fn system_prompt(system: &str) -> Value {
    json!({"mode": "append", "content": [{"type": "text", "text": system}]})
}

/// Claude's `_meta`: the bot's instructions appended to Claude Code's own system prompt, and its options. The
/// per-session parts of Claude Code's prompt (working directory, git status) move to the first message, so a
/// bot's chat, groups and routines share one cached system prompt.
/// Claude Code's own idle compaction stays off, whatever the user's settings say: Codync compacts the idle chat
/// itself, through its `/compact` (`agent::idle_compaction`).
/// `compact_at`: the size this session compacts at, where that isn't the bot's own (`compaction::Actor::raised_size`).
pub(super) fn claude_meta(cfg: &BotConfig, sandboxed: bool, system: &str, compact_at: Option<u64>) -> Value {
    let mut options = claude_options(cfg, sandboxed);
    if let Some(tokens) = compact_at {
        acp::claude::set_compact_window(&mut options["settings"], tokens);
    }
    maneki_agent::idle_compaction::claude_settings_off(&mut options["settings"]);
    crate::agent::own_servers::claude_options(&mut options);
    acp::claude::session_meta(system, &options)
}

/// Claude Code's own memory and its auto-dream stay off, so Codync's is the bot's one memory, unless the user kept
/// them on; then Claude Code sets both itself ([design](../../../../docs/design/bot-memory.md#claude-codes-own-memory)).
/// Claude's thinking shows as summaries, which the working steps a chat unfolds show: an SDK session otherwise
/// leaves its text out. Whether Claude thinks stays the user's Claude Code setting. `sandboxed`: its process runs in
/// Codync's OS sandbox.
fn claude_options(cfg: &BotConfig, sandboxed: bool) -> Value {
    // The bot's replies, memory and team management are Codync's own tools, which follow the bot's permission inside
    // Codync: the user's Claude Code auto-mode classifier mustn't refuse them (it blocked a reply naming the user's
    // daughter), and a team change, a workflow's save or run asks on Codync's own card.
    let mut settings = json!({"permissions": {"allow": ["mcp__chat", "mcp__memory", "mcp__manage", "mcp__workflows"]}});
    if !crate::agent::own_memory::kept(cfg) {
        maneki_agent::own_memory::claude_settings_off(&mut settings);
    }
    if let Some(tokens) = super::compaction::agent_compact_at(cfg) {
        acp::claude::set_compact_window(&mut settings, tokens);
    }
    // An agent in Codync's sandbox (a plan thread, always; an outside app's thread; a bot's when its user turned it
    // on) runs none of Claude Code's own sandbox (Seatbelt can't run inside Seatbelt); a plan thread keeps the bot's
    // own permission profile.
    if sandboxed {
        maneki_agent::footprint::claude_sandbox_off(&mut settings);
    }
    // Bots, threads and groups talk through Codync, never behind its back through Claude Code's own session
    // messaging, unless the user allowed it in Limits (`agent::session_messaging`).
    if !crate::agent::session_messaging::open(cfg) {
        acp::claude::refuse_peer_sessions(&mut settings);
    }
    let mut options = json!({"settings": settings, "extraArgs": {"thinking-display": "summarized"}});
    if crate::agent::project_settings::linked(cfg).is_some() {
        // Claude Code says how each hook ended, so a project's that fails here is counted.
        options["extraArgs"]["include-hook-events"] = Value::Null;
    }
    options
}

/// Codex's `CODEX_CONFIG`: its `/compact` takes no instructions, so the keep-list is its config's `compact_prompt`;
/// and the size the user set, where Codex compacts on its own.
pub(super) fn codex_config(cfg: &BotConfig) -> Value {
    let mut config = json!({"compact_prompt": crate::chat::context::keep_list()});
    if let Some(tokens) = super::compaction::agent_compact_at(cfg) {
        config["model_auto_compact_token_limit"] = tokens.into();
    }
    config
}

/// Ways to start the bot's agent over ACP, best first: its own command, else its backend's.
pub(crate) async fn launch_commands(cfg: &BotConfig) -> Result<Launch> {
    Ok(match cfg.command.as_deref().map(str::trim) {
        Some(c) if !c.is_empty() => vec![Candidate::Ready(Cmd { program: c.to_owned(), args: String::new() })].into(),
        _ => backends::launch_candidates_async(&cfg.backend).await?,
    })
}

/// Resolves `candidate` to the command that starts the bot's agent on the login `env` holds, and the server it runs
/// (the bot's own command, the harness's CLI or the registry build). Fails when that server can't serve the login, and
/// in an e2e sandbox for a CLI that isn't a stand-in (`maneki_agent::real_agents`).
pub(crate) async fn resolve_candidate(
    cfg: &BotConfig,
    candidate: Candidate,
    env: &[(String, String)],
    progress: impl Fn(&str),
) -> Result<(Cmd, Server)> {
    let server = Server::of(&candidate, has_own_command(cfg));
    let cmd = candidate.resolve(progress).await?;
    if server == Server::Cli {
        maneki_agent::real_agents::check_cli(&cfg.backend, &cmd).await?;
    }
    Ok((backends::prepare_launch(&cfg.backend, server, cmd, env).await?, server))
}

pub(super) fn has_own_command(cfg: &BotConfig) -> bool {
    cfg.command.as_deref().is_some_and(|c| !c.trim().is_empty())
}

/// Switches a session (`session/new`, `session/load` or `session/resume` answered `res`) to the bot's
/// chosen model, then sets that model's options (effort, fast…). Returns the answer holding
/// the session's config options now: a model can change them.
pub(crate) async fn select_model(acp: &Acp, res: &Value, sid: &str, cfg: &BotConfig) -> Result<Value> {
    let selected = cfg.model.as_deref().filter(|m| !m.is_empty());
    let (model, options) = model_choice(res, selected.unwrap_or("Default"), &cfg.model_options);
    let set = |id: &str, value: &str| {
        acp.request("session/set_config_option", json!({"sessionId": sid, "configId": id, "value": value}))
    };
    let mut current = res.clone();
    if selected.is_some() {
        if let Some(config_id) = acp::models::model_config(res).and_then(|c| c["id"].as_str()) {
            let answer = set(config_id, model).await.map_err(|e| model_error(model, e))?;
            if answer["configOptions"].is_array() {
                current = answer;
            }
        } else {
            acp.request("session/set_model", json!({"sessionId": sid, "modelId": model}))
                .await
                .map_err(|e| model_error(model, e))?;
        }
    }
    for (id, value) in options {
        let answer = set(id, value).await.map_err(|e| option_error(model, id, value, &e))?;
        if answer["configOptions"].is_array() {
            current = answer;
        }
    }
    // The older `modes` field comes only with the session (`maneki_agent::modes`).
    if current.get("modes").is_none()
        && let Some(modes) = res.get("modes")
    {
        current["modes"] = modes.clone();
    }
    Ok(current)
}

/// The model to select and the options to set on it: the model id's variant, then the bot's own. How the agent
/// approves tools is the bot's Approvals, never a model option (`opus[mode=acceptEdits]`).
fn model_choice<'a>(
    res: &Value,
    model: &'a str,
    own: &'a BTreeMap<String, String>,
) -> (&'a str, Vec<(&'a str, &'a str)>) {
    let (model, mut options) = split_variant(res, model);
    options.extend(own.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let mode = res["configOptions"].as_array().into_iter().flatten().find(|o| o["category"] == "mode");
    options.retain(|(id, _)| mode.is_none_or(|m| m["id"] != *id));
    (model, options)
}

/// The agent didn't take `model`: refused (an error answer), `NoModel`; any other failure (it timed out or quit, as an
/// adapter says of the agent behind it with [`acp::NO_ANSWER`]) stays what it was, so a session that never answered
/// isn't read as a model the agent dropped (`model_refused`).
fn model_error(model: &str, e: anyhow::Error) -> anyhow::Error {
    tracing::warn!(model, error = format!("{e:#}"), "couldn't set model");
    let message = format!("Couldn't select model {model}");
    let Some(answer) = e.chain().find_map(|cause| cause.downcast_ref::<acp::RpcError>()) else {
        return e.context(message);
    };
    let unanswered = answer.kind.as_deref() == Some(acp::NO_ANSWER);
    let kind = if unanswered { acp::FailureKind::Timeout } else { acp::FailureKind::NoModel };
    acp::Failure::error(kind, format!("{message}: {e:#}"))
}

/// The agent refused option `id`=`value` of `model` (an effort level that model doesn't have).
fn option_error(model: &str, id: &str, value: &str, e: &anyhow::Error) -> anyhow::Error {
    tracing::warn!(model, option = id, error = format!("{e:#}"), "couldn't set a model option");
    super::StartFailure::error(
        super::StartKind::OptionRefused,
        format!("Couldn't select model {model} with {id}={value}: {e:#}"),
    )
}

/// A Cursor model variant ([`cursor_variant`](acp::models::cursor_variant)): when the agent lists plain
/// models instead, the bracket becomes options of the plain model.
fn split_variant<'a>(res: &Value, model: &'a str) -> (&'a str, Vec<(&'a str, &'a str)>) {
    let listed = |id: &str| acp::models::model_ids(res).iter().any(|m| m == id);
    if let Some((name, params)) = acp::models::cursor_variant(model)
        && !listed(model)
        && listed(name)
    {
        return (name, params);
    }
    (model, Vec::new())
}

/// Starts the first of `candidates` (best first) that `start` gets running; `start` gets each with its environment
/// and whether another is left after it. An OpenCode older than 2 never ends a turn its model refused
/// ([OpenCode](../../../../docs/upstream-agents/opencode.md)): it runs only when nothing after it starts, and the
/// registry build standing in for it keeps a database of its own, since on the user's its first start would migrate
/// their 1.x sessions one way; logins added to `auth.json` since that database was made are imported into it again
/// ([`opencode_logins`](super::opencode_logins)).
pub(crate) async fn start_first<F: Future<Output = Result<Conn>>>(
    hub: &crate::hub::Hub,
    cfg: &BotConfig,
    launch: impl Into<Launch>,
    env: &[(String, String)],
    mut start: impl FnMut(Candidate, Vec<(String, String)>, bool) -> F,
) -> Result<Conn> {
    let Launch { candidates, cli_skipped } = launch.into();
    let mut env = env.to_vec();
    let (mut last_err, mut superseded, mut importing) = (None, None::<Conn>, None);
    let mut trail = LaunchTrail::new(&cfg.backend, cli_skipped);
    let count = candidates.len();
    for (i, candidate) in candidates.into_iter().enumerate() {
        let fallback_left = i + 1 < count;
        let server = Server::of(&candidate, has_own_command(cfg));
        let started = start(candidate, env.clone(), fallback_left).await;
        drop(importing.take());
        match started {
            Ok(conn) if conn.superseded() && fallback_left => {
                // A login profile keeps that database with its login: the shared one would sign every one of them in
                // as whoever signed in last (OpenCode 2 keeps its logins there).
                let own = env.iter().any(|(name, _)| name == crate::agent::login_profiles::PROFILE_VAR);
                let slot = env.iter().find(|(name, _)| own && name == "XDG_DATA_HOME").map(|(_, folder)| folder);
                let dir = slot.map_or_else(crate::service::data_dir, std::path::PathBuf::from).join("opencode");
                let dir = if slot.is_some() { dir.join("registry") } else { dir };
                if let Err(e) = tokio::fs::create_dir_all(&dir).await {
                    tracing::warn!(
                        error = format!("{e:#}"),
                        "OpenCode 1.x: no folder for the registry build's database"
                    );
                    return Ok(conn);
                }
                tracing::info!("OpenCode 1.x: starting the registry build");
                let db = dir.join("opencode.db");
                importing = Some(super::opencode_logins::import_new(hub, &db, &env).await);
                env.push(("OPENCODE_DB".into(), db.to_string_lossy().into_owned()));
                superseded = Some(conn);
            }
            Ok(conn) => {
                if let Some(old) = superseded {
                    old.acp.kill().await;
                }
                if server == Server::Registry {
                    crate::agent::auth::note_used(&hub.store, &cfg.backend);
                }
                let report = trail.started(server);
                if cfg.backend == "antigravity" {
                    backends::antigravity::note_launch(cfg.login_profile.as_deref(), report.as_ref());
                }
                crate::analytics::agent_server_started(hub, &cfg.backend, report);
                return Ok(conn);
            }
            Err(e) => {
                trail.failed(server, &e);
                last_err = Some(e);
            }
        }
    }
    if let Some(conn) = superseded {
        let error = last_err.map(|e| format!("{e:#}")).unwrap_or_default();
        tracing::warn!(error, "OpenCode 1.x: the registry build didn't start, so the installed one runs");
        return Ok(conn);
    }
    crate::analytics::agent_server_started(hub, &cfg.backend, trail.gave_up());
    Err(last_err.unwrap_or_else(|| super::StartFailure::error(super::StartKind::NoneStarted, "agent failed to start")))
}

/// Whether an agent is asked to report the work it runs apart from its turn ([`Event::Task`](maneki_agent::events::Event::Task)).
/// A thread's is: its task waits on that work, and the user follows it there. A bot's own chat asks for the turns its
/// agent begins by itself (after such work, or a message from another of the user's sessions), to show them, and hears
/// of the work itself with them where the adapter tells it apart from those turns (Codync's own for Claude Code, and for
/// Codex on Windows), so that the host never stops an agent under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Background {
    Reported,
    OwnTurns,
    Unreported,
}

/// Spawns `backend`'s ACP agent on `server` and completes the `initialize` handshake. An agent that quits during it
/// fails with what it printed on the way out (`backends::exit_reason`), one whose answer `server` can't use fails too
/// (`backends::check_start`).
pub(crate) async fn start_agent(
    backend: &str,
    server: Server,
    command: &str,
    cwd: &str,
    env: &[(String, String)],
    budget: Duration,
    background: Background,
) -> Result<Conn> {
    crate::agent::shim::cleared().await;
    if !cwd.is_empty() && !tokio::fs::metadata(cwd).await.is_ok_and(|meta| meta.is_dir()) {
        return Err(super::StartFailure::error(
            super::StartKind::MissingFolder,
            format!("folder {cwd} does not exist"),
        ));
    }
    let turn = acp::first_session::turn(backend).await;
    let (acp, mut rx) = match crate::agent::shim::shim() {
        Some(shim) => Acp::spawn_shimmed(command, cwd, env, shim).await?,
        None => Acp::spawn(command, cwd, env)?,
    };
    acp.until_session(turn);
    let mut meta = serde_json::Map::from_iter([("parameterizedModelPicker".to_owned(), true.into())]);
    // Codync's adapters read the first, Copilot the second; every other agent passes over a `_meta` key it doesn't know.
    let asks = match background {
        Background::Reported => acp::claude::background_tasks_meta(),
        Background::OwnTurns => acp::claude::own_turns_meta(),
        Background::Unreported => Value::Null,
    };
    for asks in [asks, acp::copilot::events_meta()] {
        if let Value::Object(asks) = asks {
            meta.extend(asks);
        }
    }
    let init = tokio::time::timeout(
        budget,
        acp.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                // `session.compaction`: tell us when the agent summarizes its context.
                // `elicitation`: the agent's own questions come as forms the user answers on a card.
                // `parameterizedModelPicker`: Cursor lists plain models with their options
                // (effort, fast…) instead of one fixed variant each; model discovery asks the same.
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false,
                    "session": {"compaction": {}},
                    "elicitation": crate::agent::elicitation::capability(),
                    "_meta": meta,
                },
                "clientInfo": {"name": "codync", "title": "Codync", "version": env!("CARGO_PKG_VERSION")},
            }),
        ),
    )
    .await;
    let init = match init {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            let e = backends::explain_exit(backend, e, &mut rx).await;
            acp.kill().await;
            return Err(e);
        }
        Err(_) => {
            acp.kill().await;
            let message = format!("the agent didn't answer the ACP handshake within {}s", budget.as_secs());
            return Err(acp::Failure::error(acp::FailureKind::Timeout, message));
        }
    };
    if let Err(e) = backends::check_start(backend, server, &acp, &init, env).await {
        acp.kill().await;
        return Err(e);
    }
    Ok(Conn::new(acp, rx, init, command))
}

impl Conn {
    /// The agent `acp` runs as `command`, which answered `initialize` with `init`. `turbo` records the actual
    /// launch flag, so a later mode or ceiling change knows this process must be retired.
    pub(crate) fn new(acp: Arc<Acp>, rx: mpsc::UnboundedReceiver<Incoming>, init: Value, command: &str) -> Self {
        let sessions = Capabilities::from_initialize(&init);
        Self {
            acp,
            rx,
            init,
            command: command.to_owned(),
            turbo: command.split_whitespace().any(|part| part == maneki_agent::turbo::SKIP_PERMISSIONS),
            trusted: maneki_agent::trust::in_command(command),
            servers: if sessions.drops_servers() { ServerWatch::Unseen } else { ServerWatch::Off },
            sessions,
            loaded: HashMap::new(),
            spent: false,
            idle_held: false,
            stopped_last: false,
            started: Instant::now(),
            opening: false,
            fast_options: HashMap::new(),
            current_model: HashMap::new(),
            modes: HashMap::new(),
            mode_set: HashSet::new(),
            reports_compaction: false,
            own_compaction: None,
            sources: maneki_agent::native::codex::citations::Sources::default(),
            usage: HashMap::new(),
            renamed: HashMap::new(),
            on_profile: None,
            codex_home: None,
            locks: None,
            proxy: None,
            under: None,
        }
    }
}
