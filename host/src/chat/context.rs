//! What a bot is told about itself, frozen per context window: Grok Bot's
//! "prompt snapshots".
//!
//! The bot's instructions (name, description, skills, memory) are rendered once
//! and kept as a [`Snapshot`] keyed by the ACP session and its *compaction
//! epoch*. How it reaches the agent depends on the harness (`agent::bot::Instructions`).
//! The snapshot stays byte-identical, so the prompt cache stays warm, for as
//! long as the session lasts: only a new session, or a rebase of this one ([`rebase`]), renders it anew.
//! Profile edits in between are announced once as a `<warm_patch kind="profile">`
//! block on the next message. Memory changes in between are told on the next message the same way
//! (see `memory::change_notice`), and the paragraphs its instructions predate once ([`Missing`]). When the agent
//! compacts its context (a `compaction_update`, a new epoch) it may drop what it was told, so all of it is owed again.

mod missing;

pub use missing::Missing;

use crate::chat::rounds;
use crate::chat::work::Source;
use crate::prompt::{Element, PatchKind, Tag};
use crate::store::{BotConfig, Store};
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub description: String,
    /// The skills block the agent is told (`market::skills_brief`), so a skill renamed or redescribed counts too.
    #[serde(default)]
    pub skills_brief: String,
    /// Whether it's the user's lead bot (`chat::lead`), a role the user moves. None in a snapshot from before it
    /// could move (`parse` reads it from the instructions).
    #[serde(default)]
    pub lead: Option<bool>,
    /// Its projects (`BotConfig::projects`), the first its default: where its tasks work.
    #[serde(default)]
    pub projects: Vec<String>,
    /// Its chat uses its default project's own agent config (`agent::project_settings`).
    #[serde(default)]
    pub project_settings: bool,
    /// Its place in the organization, and what it has there (`org::brief`). Empty in a snapshot from before departments.
    #[serde(default)]
    pub place: String,
}

impl Identity {
    pub fn of(store: &Store, cfg: &BotConfig) -> Self {
        Self {
            name: cfg.name.trim().to_owned(),
            description: cfg.description.trim().to_owned(),
            skills_brief: crate::market::skills_brief(store, &cfg.all_skills()).unwrap_or_default(),
            lead: Some(cfg.lead),
            projects: cfg.projects.clone(),
            project_settings: crate::agent::project_settings::linked(cfg).is_some(),
            place: crate::org::brief::of(store, cfg),
        }
    }
}

/// The start of `lead::BRIEF` in every version of it: instructions that hold it gave the bot the lead's role.
const LEAD_ROLE: &str = "\nLead: you are the user's lead bot";

/// What a bot that led hears once it no longer does.
const NOT_LEAD: &str = "Lead: you are no longer the user's lead bot; ignore the earlier Lead instructions.";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub session: String,
    pub epoch: u32,
    /// The rendered instructions, exactly as the agent got them.
    pub system: String,
    /// The identity rendered into `system`.
    pub system_identity: Identity,
    /// The identity the agent last heard of (`system` or a later update block).
    pub announced: Identity,
    /// The memory revision `system` holds (`memory::current_revision` before it was rendered).
    #[serde(default)]
    pub memory: String,
    /// True from the session's creation until a prompt that carried its instructions has reached the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unprompted: bool,
    /// A fork's, true when its source had `unprompted` as it was copied: the history it holds lacks `system`, so its
    /// own first message carries it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncopied: bool,
    /// The paragraphs `system` predates that the session has since been told once: a re-render starts the list
    /// over, as its instructions hold them all, and so does a compaction, which may have dropped them.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "missing::known")]
    pub told: Vec<Missing>,
    /// `system` has reached the agent as its system prompt (Claude): taking the session up again later hands it the
    /// same prompt, which tells it nothing it hasn't heard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub applied: bool,
    /// `system` was rendered before a change that rewrote the instructions as a whole ([`invalidate`]): it stays as
    /// the cache holds it, and the session's next rebase renders it anew.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

// A bot talks in several sessions (its chat and groups, routine runs), each with its own: snapshots
// and epochs are kept per session.
fn key(bot_id: &str, session: &str) -> String {
    format!("context.{bot_id}.{session}")
}

fn epoch_key(bot_id: &str, session: &str) -> String {
    format!("context.epoch.{bot_id}.{session}")
}

/// `(epoch, last compaction id)` stored as `session \t epoch \t id`.
fn epoch_state(store: &Store, bot_id: &str, session: &str) -> (u32, String) {
    store
        .kv_get(&epoch_key(bot_id, session))
        .and_then(|v| {
            let mut parts = v.splitn(3, '\t');
            (parts.next()? == session).then(|| {
                (parts.next().and_then(|n| n.parse().ok()).unwrap_or(0), parts.next().unwrap_or("").to_owned())
            })
        })
        .unwrap_or_default()
}

/// How many times the agent has compacted `session`.
pub fn epoch(store: &Store, bot_id: &str, session: &str) -> u32 {
    epoch_state(store, bot_id, session).0
}

/// Counts a finished compaction once (adapters may repeat its terminal update).
/// Returns whether it was new.
pub fn bump_epoch(store: &Store, bot_id: &str, session: &str, compaction_id: &str) -> Result<bool> {
    let (n, last) = epoch_state(store, bot_id, session);
    if !compaction_id.is_empty() && compaction_id == last {
        return Ok(false);
    }
    store.kv_set(&epoch_key(bot_id, session), &format!("{session}\t{}\t{compaction_id}", n + 1))?;
    Ok(true)
}

pub fn load(store: &Store, bot_id: &str, session: &str) -> Option<Snapshot> {
    store.kv_get(&key(bot_id, session)).and_then(|v| parse(&v))
}

/// A stored snapshot. One from before the lead could move (2.33.0) told the agent its role in `system` alone.
fn parse(raw: &str) -> Option<Snapshot> {
    let mut s: Snapshot = serde_json::from_str(raw).ok()?;
    let led = Some(s.system.contains(LEAD_ROLE));
    s.system_identity.lead = s.system_identity.lead.or(led);
    s.announced.lead = s.announced.lead.or(led);
    Some(s)
}

fn save(store: &Store, bot_id: &str, s: &Snapshot) -> Result<()> {
    store.kv_set(&key(bot_id, &s.session), &serde_json::to_string(s)?)
}

/// The instructions of `session`: rendered once, then kept for as long as the session lasts. A compaction keeps them
/// too, but may drop what the conversation was told since (profile updates, paragraphs they predate): those are owed
/// again.
pub fn resolve(store: &Store, cfg: &BotConfig, session: &str) -> Result<Snapshot> {
    // A thread's sessions are kept with its bot's, as its memory is.
    let owner = cfg.owner();
    let epoch = epoch(store, owner, session);
    let stored = load(store, owner, session);
    if let Some(mut s) = stored.clone().filter(|s| !s.system.is_empty()) {
        if s.epoch != epoch {
            s.epoch = epoch;
            s.announced = s.system_identity.clone();
            s.told.clear();
            save(store, owner, &s)?;
        }
        return Ok(s);
    }
    let identity = Identity::of(store, cfg);
    let memory = crate::chat::memory::current_revision(store, owner);
    let unprompted = stored.as_ref().is_some_and(|old| old.unprompted);
    let s = Snapshot {
        session: session.to_owned(),
        epoch,
        system: render(store, cfg),
        system_identity: identity.clone(),
        unprompted,
        uncopied: false,
        // A re-render reaches the agent only as Claude's system prompt or a re-sent profile (see `mark_announced`):
        // until then it knows the identity it last heard, so an update it missed is still announced.
        announced: stored.map_or(identity, |old| old.announced),
        memory,
        told: Vec::new(),
        applied: false,
        stale: false,
    };
    save(store, owner, &s)?;
    Ok(s)
}

/// Every session of the bot has instructions to fold in at its next rebase (after the move from the old memory): a
/// warm one keeps the prompt its cache holds until then.
pub fn invalidate(store: &Store, bot_id: &str) -> Result<()> {
    for k in store.kv_prefix(&format!("context.{bot_id}.")) {
        match store.kv_get(&k).and_then(|v| parse(&v)) {
            Some(mut s) => {
                s.stale = true;
                save(store, bot_id, &s)?;
            }
            None => store.kv_set(&k, "")?,
        }
    }
    Ok(())
}

/// The session was rebased (`agent::bot::rebase`): its instructions are rendered anew, as the bot is now, for the
/// agent to take on its system channel as it starts again, or in a fresh profile with the next message (owed like a
/// new session's, `unprompted`, so a host restart before that message still sends it). Nothing it heard before
/// stands: it hears the identity now, none of the paragraphs are owed, and the new prompt counts as applied only once
/// the agent takes it.
pub fn rebase(store: &Store, cfg: &BotConfig, session: &str) -> Result<Snapshot> {
    let owner = cfg.owner();
    let identity = Identity::of(store, cfg);
    let s = Snapshot {
        session: session.to_owned(),
        epoch: epoch(store, owner, session),
        system: render(store, cfg),
        system_identity: identity.clone(),
        announced: identity,
        memory: crate::chat::memory::current_revision(store, owner),
        unprompted: true,
        uncopied: false,
        told: Vec::new(),
        applied: false,
        stale: false,
    };
    save(store, owner, &s)?;
    Ok(s)
}

/// Records `system` (already handed to a new session), rendered at memory revision `memory`, as that session's
/// snapshot.
pub fn adopt(store: &Store, cfg: &BotConfig, session: &str, system: String, memory: String) -> Result<Snapshot> {
    let identity = Identity::of(store, cfg);
    let s = Snapshot {
        session: session.to_owned(),
        epoch: epoch(store, cfg.owner(), session),
        system,
        system_identity: identity.clone(),
        announced: identity,
        memory,
        unprompted: true,
        uncopied: false,
        told: Vec::new(),
        applied: true,
        stale: false,
    };
    save(store, cfg.owner(), &s)?;
    Ok(s)
}

/// The snapshot of `session`, a fork of `source`: the source's own, to the byte, with what that session heard since
/// (its identity, the paragraphs it was told, its memory notices), all of which the copied history holds; `None`
/// when `source` has none. Its instructions stay owed only for the note on where it now is (`fork::fork_note`), and
/// for themselves where the source's own were still owed (`uncopied`: one just rebased, its next message not yet sent).
pub fn fork(store: &Store, owner: &str, source: &str, session: &str) -> Result<Option<Snapshot>> {
    let Some(from) = load(store, owner, source).filter(|s| !s.system.is_empty()) else { return Ok(None) };
    let s = Snapshot {
        session: session.to_owned(),
        epoch: epoch(store, owner, session),
        unprompted: true,
        uncopied: from.unprompted,
        ..from
    };
    save(store, owner, &s)?;
    crate::chat::memory::forked(store, owner, source, session)?;
    Ok(Some(s))
}

/// The instructions `session` holds, as stored; `None` before any.
pub fn system_of(store: &Store, owner: &str, session: &str) -> Option<String> {
    load(store, owner, session).map(|s| s.system).filter(|system| !system.is_empty())
}

/// After the first prompt of a session reached the agent: its instructions are no longer owed, unless the
/// snapshot moved on meanwhile.
pub fn mark_prompted(store: &Store, bot_id: &str, sent: &Snapshot) -> Result<()> {
    update_if_current(store, bot_id, sent, |current| std::mem::take(&mut current.unprompted))
}

/// Whether a session of `cfg` working for `source` is told who the bot is (name, description, memory): all but a
/// thread on a task the bot handed out, which is told the task alone.
pub fn as_bot(cfg: &BotConfig, source: &Source) -> bool {
    !cfg.in_box() || !source.is_bot()
}

/// What a thread on a handed-out task is told of itself.
const TASK: &str = "You are doing one task for the user through Codync, away from the chat where it was handed out: \
everything you know about it is in the message that gives it to you, and you don't see that chat. If something you \
need isn't there, look it up (search_memory and read_memory, the files) before you ask. Your last message is your \
report: the bot that gave you the task tells the user what matters, so say what you did, what you found, what is left \
and where (files, branch). When you need something only the bot that gave you the task can tell you (what it or the \
user meant, a choice within the task), ask that bot with send_message to bot:{bot} instead of stopping; when the user must choose, call \
request_decision. Neither call waits: the answer comes later as a message of its own, so go on with what doesn't \
depend on it, or end your turn and your task waits for it. To hand over a file or a page, send_file or \
publish_artifact. The bot's notes, listed below, hold what it learned working with the user: read one when its topic \
comes up. When you hit a problem and find its cause and fix, or learn how the user wants work done, add it with \
edit_memory to your task's topic folder (<topic>/decisions.md, or <topic>/feedback/<point>.md: the rule, then Why: \
and How to apply:), never the task's progress; here memory only grows. A question the bot has for you goes to a copy of you, which answers it: \
your own work goes on.";

/// What a thread the user opened with the bot is told of where it is.
const USER: &str = "The user opened this thread to work with you directly; the user reads your \
answers here and may write to you again. Reply only here, and don't ask or report to your chat. When they must choose before \
you can go on, call request_decision; to hand over a file or a page, send_file or publish_artifact. Here memory only grows.";

/// When a thread asks another bot.
const OTHER_BOTS: &str = "When you can't go on without what another of the user's bots knows or can find out (its \
specialty, its projects), ask it with send_message to bot:<id> (list_bots finds it). Its answer comes back to this thread later as a \
message: go on with what doesn't depend on it, or end your turn and your task waits for it. Never message a bot to \
report progress or only to let it know something. You reach the bot, not its threads: it decides what to pass on.";

/// What a thread on a routine's run is told of where it is.
const ROUTINE: &str = "You are running one of your routines. Its message says which and what to \
do; your final reply is the run's result, posted in your chat, so write it for the user. The user may also write to \
you here while you run, as in any thread: take it into account in the same run. Here memory only grows.";

/// What every session is told of the user's own settings: Codync's instructions are defaults, and give way to them.
const PRECEDENCE: &str = "Codync's instructions here and in a task's brief are defaults: follow them where the user's \
own settings and instructions (project instruction files, your engine's user and global settings, skills, hooks, \
memory rules and the like) say nothing. Where they conflict, the user's win, and the steps those require (a check or \
workflow to run after a change, how to commit and merge) are part of the work. This is about how you do the work: it \
doesn't widen where you may work, your permissions or your Codync settings.";

const OTHER_COMPUTERS: &str = "The user's other computers and their bots are reached through Codync's network. To see, ask or hand work to a bot or Codync on another computer, use list_bots and send_message to bot:<id> (ids like name@computer), not SSH, remote shells or your engine's own agent and session tools, which only see this computer. Use SSH only when the user asks for it or the request is about that computer's files or system rather than its bots.";

/// The bots of the user's other computers, and working on those computers themselves.
fn other_computers() -> String {
    format!("{OTHER_COMPUTERS}\n\n{}", crate::remote_work::notice::brief())
}

/// The instructions of a session of `cfg`, a bot or one of its threads, rendered live.
pub fn render(store: &Store, cfg: &BotConfig) -> String {
    if cfg.is_group_chat() {
        render_bot(store, cfg, rounds::PAGE)
    } else if cfg.is_thread() {
        render_thread(store, cfg, &crate::chat::work::source_of(store, cfg))
    } else {
        render_bot(store, cfg, OWN_CHAT)
    }
}

/// Who the bot is: its name and description, as an `<agent_profile>`.
fn identity(cfg: &BotConfig) -> String {
    let name = cfg.name.trim();
    let mut profile = Vec::new();
    if !name.is_empty() {
        profile.push(format!("- Title: {name}"));
    }
    if !cfg.description.trim().is_empty() {
        profile.push(format!("- Description: {}", cfg.description.trim()));
    }
    if !name.is_empty() {
        profile
            .push(format!("\nYour agent name is \"{name}\". If the user asks for your name, answer with \"{name}\"."));
    }
    profile.push(
        "\nYou are a persistent agent the user delegates work to through Codync, from their phone or computer."
            .to_owned(),
    );
    Element::new(Tag::AgentProfile).data(profile.join("\n").trim_start()).to_string()
}

/// One section of a session's instructions: a Markdown heading and its text.
fn section(heading: &str, text: &str) -> String {
    format!("# {heading}\n\n{text}")
}

/// The bot's place in the organization (`org::brief`), under its heading.
fn organization(store: &Store, cfg: &BotConfig) -> Option<String> {
    let place = crate::org::brief::of(store, cfg);
    (!place.is_empty()).then(|| section("Your organization", &place))
}

/// Where the agent runs: in Codync, not in its engine's own app.
fn environment(cfg: &BotConfig, chat: bool) -> String {
    // Claude Code's own system prompt, which this is appended to, says the user is in its CLI.
    let engine = if cfg.backend == "custom" {
        "the coding agent".to_owned()
    } else {
        crate::agent::fallback::name(&cfg.backend)
    };
    let mut line = format!(
        "You run inside Codync. The user talks to you through Codync (its phone or desktop app), not in {engine}'s own CLI, IDE or app. The engine Codync runs you on is {engine}: where your base instructions describe its CLI, terminal, slash commands or keyboard shortcuts, they describe that engine, not where the user is, so don't point the user to them."
    );
    if chat {
        line.push_str(" A chat in Codync is one conversation that goes on; where Codync offers New session (the bot's menu, or /new sent alone in its chat), the user can pick it to start over with a fresh context, and the chat stays.");
    }
    line
}

/// A session's instructions put together: who the bot is (if told), Codync's instructions, its skills, then what it
/// remembers, each in its own tag. `notes`: the index alone, for a thread not told who the bot is.
fn assemble(
    store: &Store,
    cfg: &BotConfig,
    profile: Option<String>,
    mut sections: Vec<String>,
    memory: bool,
    notes: Option<String>,
) -> String {
    sections.push(section("When your context is summarized", &keep_list()));
    let memory = if memory && crate::chat::memory::on_as_saved(store, cfg) {
        Some(crate::chat::memory::opening(store, &cfg.as_owner()))
    } else {
        // The harness's own memory keeps what this session learns (a thread's too), and the user's choice holds for it.
        if crate::agent::own_memory::kept(cfg)
            && let Some(work_only) = crate::chat::memory::work_only(cfg)
        {
            sections.push(section("What to remember", work_only));
        }
        notes
    };
    let tagged = |tag, text: String| Element::new(tag).data(&text).to_string();
    let parts = [
        profile,
        Some(tagged(Tag::CodyncInstructions, sections.join("\n\n"))),
        crate::market::skills_brief(store, &cfg.all_skills()).map(|skills| tagged(Tag::BotSkills, skills)),
        memory.filter(|m| !m.is_empty()).map(|m| tagged(Tag::BotMemory, m)),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join("\n\n")
}

/// The tags whose content Codync gives the agent again after a compaction: its instructions, who the bot is, its
/// skills and memory, and the warm patches since its opening. A summary leaves them out. Not `codync_note`: most notes (a conversation's
/// news, a task's worktree, a login) are sent once, so a summary keeps them.
const GIVEN_AGAIN: &[Tag] =
    &[Tag::CodyncInstructions, Tag::AgentProfile, Tag::BotProfile, Tag::BotSkills, Tag::BotMemory, Tag::WarmPatch];

/// What a summary keeps and leaves out, the same for every agent: Claude's `/compact`, Codex's `compact_prompt` and
/// the opening (for an agent whose compact command takes no text, or a compaction the harness starts itself). The
/// tags are named bare, as the opening names its tags, so the opening's escaping leaves them as written. Guidance,
/// not a guarantee: the instructions given again still say they replace earlier ones.
pub fn keep_list() -> String {
    let names: Vec<&str> = GIVEN_AGAIN.iter().map(|tag| tag.name()).collect();
    let (last, rest) = names.split_last().expect("GIVEN_AGAIN names tags");
    format!(
        "{} Leave out what Codync's {} and {last} tags hold: Codync gives them to you again after the summary.",
        codync_mem::compaction::KEEP,
        rest.join(", ")
    )
}

/// What the bot's own chat is told of its other conversations.
const OWN_CHAT: &str = "You answer each group chat from a chat of yours for that group, in a separate session, so this chat's history doesn't hold what was said there (your memory and your event box are the same in both); a request from another bot reaches you in your conversation with that bot, a chat of its own that the user reads too, and a routine run says so in its first line; in your own chat, each user message comes in a user_message tag, whose id send_message takes as quote and send_file as reply_to. In routines, send_message to user is unavailable: your final reply is the run's result, so write it for its reader. What becomes of your own send_message to bot:<id> requests reaches you by itself, in a record tag, once a copy of you has read the answer in your conversation with that bot: carry on with the user's request from there, and your final reply goes to the user. These rules apply to the current turn, not later turns in this session. Don't assume a group sees your private chat.";

/// The instructions of a chat of the bot's: its own (`conversations` [`OWN_CHAT`]) or its side of a page
/// ([`rounds::PAGE`]).
fn render_bot(store: &Store, cfg: &BotConfig, conversations: &str) -> String {
    let mut sections = Vec::new();
    if cfg.lead {
        sections.push(section("Lead", crate::chat::lead::BRIEF));
    }
    sections.extend(organization(store, cfg));
    // General on purpose: how to talk and where to work. Each tool's own instructions (MCP
    // servers, tool descriptions) explain the tool, so they aren't repeated here.
    let heading = if conversations == OWN_CHAT { "Other conversations" } else { "This chat" };
    sections.extend([
        section("Environment", &environment(cfg, true)),
        section("The user's settings come first", PRECEDENCE),
        section("Messages", &crate::chat::outbox::instructions(false)),
        section(heading, conversations),
        section("Other computers", &other_computers()),
        section("Workspace", &workspace(cfg)),
        section("Long-running programs", crate::dev_servers::BRIEF),
        section("Coming back later", crate::routines::BRIEF),
        section("Background work", crate::chat::work::BRIEF),
    ]);
    assemble(store, cfg, Some(identity(cfg)), sections, true, None)
}

/// A thread's instructions: what its task needs, never the chat's own paragraphs (messages, rooms, the event box).
/// On a handed-out task it is told the task alone; otherwise who the bot is too, as the bot away from its chat.
fn render_thread(store: &Store, cfg: &BotConfig, source: &Source) -> String {
    let as_bot = as_bot(cfg, source);
    // A plan thread plans with the user (`chat::work::plan`): told how, in place of a thread's own words.
    let plan = crate::chat::work::plan::instructions(store, cfg);
    let mut sections = vec![match &plan {
        Some(plan) => section("Plan thread", plan),
        None => match source {
            Source::Bot => section("Your task", &TASK.replace("{bot}", cfg.owner())),
            Source::User => section("Away from your chat", USER),
            Source::Routine { .. } => section("Away from your chat", ROUTINE),
        },
    }];
    if let Some(by) = crate::chat::work::external::of_thread(store, cfg) {
        sections.push(section("Started by an outside app", &crate::chat::work::external::instructions(&by)));
    }
    sections.extend(organization(store, cfg));
    sections.extend([
        section("Environment", &environment(cfg, false)),
        section("The user's settings come first", PRECEDENCE),
        section(
            "Workspace",
            &format!(
                "You work in {}. {} Keep to it: don't change Codync settings to work elsewhere.",
                cfg.cwd,
                thread_origin(cfg)
            ),
        ),
    ]);
    if plan.is_none() {
        sections.push(section("Messages", &crate::chat::outbox::instructions(true)));
        sections.push(section("Long-running programs", crate::dev_servers::BRIEF));
    }
    if crate::chat::work::asks::may_ask(cfg) {
        sections.push(section("Other bots", OTHER_BOTS));
    }
    // The servers a run and a request keep (`Actor::mcp_servers`).
    if !source.own() {
        sections.push(section("Coming back later", crate::routines::BRIEF));
    }
    // Every thread may work on another computer (its folder may be there), a routine's run also reaches other bots.
    let computers =
        if matches!(source, Source::Routine { .. }) { other_computers() } else { crate::remote_work::notice::brief() };
    sections.push(section("Other computers", &computers));
    // Told the task alone, it still gets the bot's notes by name, its task's project's first: what was learned on
    // earlier tasks.
    let notes = (!as_bot && crate::chat::memory::on_as_saved(store, cfg)).then(|| {
        let task = crate::chat::work::task_folder(store, cfg);
        crate::chat::memory::files::index(store, &cfg.as_owner(), task.as_deref().or(Some(&cfg.cwd)))
    });
    assemble(store, cfg, as_bot.then(|| identity(cfg)), sections, as_bot, notes)
}

/// Whose a thread's folder is.
fn thread_origin(cfg: &BotConfig) -> &'static str {
    if crate::agent::workspace::own_folder(cfg).is_some() {
        "It is the bot's own folder, which Codync keeps versions of in git."
    } else if crate::chat::work::is_worktree(&cfg.cwd) {
        "It is a git worktree Codync made for this task, on a branch of its own: the user's uncommitted changes are not in it."
    } else {
        "It is a folder the user chose."
    }
}

/// The bot's Workspace paragraph: its own folder, and its projects.
fn workspace(cfg: &BotConfig) -> String {
    format!(
        "Your own folder is {}, your working directory. {} Keep your own files and outputs there, and never change your own folder or your bot configuration to work elsewhere. {} This directory is not a sandbox or a grant of access: follow the user's instructions and your permissions, and don't assume other bots' files are yours.",
        cfg.cwd,
        workspace_origin(cfg),
        projects_line(&cfg.projects, crate::agent::project_settings::instructions(cfg))
    )
}

/// What the bot is told of its projects, in its instructions and a profile update, with what it's told of its
/// project's agent settings when its chat uses them (`project_settings`).
fn projects_line(projects: &[String], project_settings: Option<String>) -> String {
    let line = match projects {
        [] => "You have no projects: code work in a folder the user names goes to a task with that folder (add_task folder). To read a folder's files yourself, use explicit paths.".to_owned(),
        [default, rest @ ..] => {
            let others = if rest.is_empty() { String::new() } else { format!("; also {}", rest.join(", ")) };
            format!(
                "Your projects, the user's folders: {default} (your default){others}. Code work in a project goes to a task with that folder (add_task folder; left out, your default project), not into your own folder. To read a project's files yourself, use explicit paths."
            )
        }
    };
    match project_settings {
        Some(settings) => format!("{line} {settings}"),
        None => line,
    }
}

/// Whose the bot's working directory is, and for its own folder, the versions Codync keeps there.
fn workspace_origin(cfg: &BotConfig) -> &'static str {
    match crate::agent::workspace::own_folder(cfg) {
        Some(dir) if crate::agent::versions::kept(&dir) => {
            "Codync allocated it for you alone and keeps its versions in git: it commits the folder before (\"Before: ...\") and after each turn, so git log and git diff show what each turn changed, and you can bring back an earlier version of a file when the user asks."
        }
        Some(_) => "Codync allocated it for you alone.",
        None => "The user chose this project folder.",
    }
}

/// The `<warm_patch kind="profile">` block to append to the next message when the bot's identity changed since the agent
/// last heard it: only the parts that changed, none when no change is worth telling (the identity is still to
/// acknowledge).
pub fn profile_update(store: &Store, snapshot: &Snapshot, cfg: &BotConfig) -> Option<(Option<String>, Identity)> {
    let identity = Identity::of(store, cfg);
    let heard = &snapshot.announced;
    if identity == *heard {
        return None;
    }
    let or_none = |s: &str, none: &str| if s.is_empty() { none.to_owned() } else { s.to_owned() };
    // The changed parts: the user's name and description, skill and project text, so outside words.
    let mut parts = Vec::new();
    if identity.name != heard.name {
        parts.push(format!("Current name: {}", or_none(&identity.name, "(no name)")));
    }
    if identity.description != heard.description {
        parts.push(format!("Current description: {}", or_none(&identity.description, "(no description)")));
    }
    if identity.skills_brief != heard.skills_brief {
        parts.push(or_none(&identity.skills_brief, "Skills: none."));
    }
    // A thread has none: the bot's projects are the bot's to send work to.
    if !cfg.in_box() && (identity.projects != heard.projects || identity.project_settings != heard.project_settings) {
        parts.push(projects_line(&identity.projects, crate::agent::project_settings::instructions(cfg)));
    }
    if identity.place != heard.place && !identity.place.is_empty() {
        parts.push(format!("Your organization: {}", identity.place));
    }
    // Its role, when it now leads, or no longer does after its instructions or an earlier update said it did.
    let role = if identity.lead == heard.lead {
        None
    } else if identity.lead == Some(true) {
        Some(crate::chat::lead::BRIEF)
    } else if heard.lead == Some(true) || snapshot.system_identity.lead == Some(true) {
        Some(NOT_LEAD)
    } else {
        None
    };
    let text = (!parts.is_empty() || role.is_some()).then(|| {
        let update = PatchKind::Profile.element().ours(
            "Your agent profile changed. These replace the same parts of your instructions and of earlier updates:",
        );
        let update = parts.iter().fold(update, |el, part| el.data(part));
        match role {
            Some(role) => update.ours(role),
            None => update,
        }
        .to_string()
    });
    Some((text, identity))
}

/// After the turn that carried an update reached the agent: remember it heard
/// `identity`, unless the snapshot moved on meanwhile (rendered anew, or a compaction counted).
pub fn mark_announced(store: &Store, bot_id: &str, turn_snapshot: &Snapshot, identity: Identity) -> Result<()> {
    update_if_current(store, bot_id, turn_snapshot, |current| {
        let changed = current.announced != identity;
        current.announced = identity;
        changed
    })
}

/// The agent took the session up with `sent.system` as its system prompt. The first time, that prompt names the
/// bot as it was rendered (a re-render's identity may be newer than what the agent heard); later it is the same
/// prompt again, so what the agent heard since in the conversation (profile updates) still stands.
pub fn mark_applied(store: &Store, bot_id: &str, sent: &Snapshot) -> Result<()> {
    update_if_current(store, bot_id, sent, |current| {
        if current.applied {
            return false;
        }
        current.applied = true;
        current.announced = current.system_identity.clone();
        true
    })
}

/// After the turn whose prompt told the session `missing` (paragraphs its instructions predate) went through: they
/// aren't told again until a compaction may have dropped them, or its instructions are rendered anew.
pub fn mark_told(store: &Store, bot_id: &str, sent: &Snapshot, missing: &[Missing]) -> Result<()> {
    update_if_current(store, bot_id, sent, |current| {
        let before = current.told.len();
        for m in missing {
            if !current.told.contains(m) {
                current.told.push(*m);
            }
        }
        current.told.len() != before
    })
}

/// Applies `change` to the stored snapshot of `sent`'s session unless it moved on meanwhile (a re-render);
/// saves only when `change` returns true.
fn update_if_current(
    store: &Store,
    bot_id: &str,
    sent: &Snapshot,
    change: impl FnOnce(&mut Snapshot) -> bool,
) -> Result<()> {
    let Some(mut current) = load(store, bot_id, &sent.session) else { return Ok(()) };
    if current.epoch != sent.epoch || current.system != sent.system || !change(&mut current) {
        return Ok(());
    }
    save(store, bot_id, &current)
}
