//! The agent's own `/` commands (ACP `available_commands_update`): the latest list per bot, shown in the apps'
//! `/` list while it belongs to the agent the bot runs on. A message in the bot's own chat that starts with one
//! goes to the agent as typed, so the agent runs it. One that is a skill Codync can find the file of (`skill`) also
//! counts later in the text, where the agent reads its file first (`market::expand_command`); docs/features/marketplace.md,
//! "Commands".

use super::Actor;
use crate::hub::Hub;
use crate::store::{BotConfig, Store};
use codync_agent::events::Command;
use codync_agent::skill_files::{self, PluginEntry};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Names kept off the agent's list: Codync's own side questions, new session, plan threads and the terminal's dev
/// servers take them first, and `fast` is Fast mode, which Codync sets per bot (its run options, the bot's settings)
/// so the agent's own `/fast` would switch it behind Codync's back.
const BUILT_IN: [&str; 5] = ["fast", "side", "new", "servers", "plan"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommand {
    /// What follows the `/`.
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// What to type after the name, for a command that takes input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// One of the agent's skills whose `SKILL.md` Codync found (`codync_agent::skill_files`): it counts later in a
    /// message too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skill: bool,
    /// Where the command comes from, for the icon its row and capsule show (docs/design/visual-language.md, "Slash
    /// commands"). Worked out from `name` and `skill` each time the list is served ([`CommandSource::of`]), so a
    /// list an older host saved shows right too.
    #[serde(default)]
    pub source: CommandSource,
}

/// Where one of the agent's commands comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandSource {
    /// The agent's own command (`compact`, `model`), or a skill it brings whose file Codync doesn't know.
    #[default]
    Command,
    /// One of the agent's skills Codync found the `SKILL.md` of (the user's or the project's).
    Skill,
    /// A plugin's skill or command, listed as `<plugin>:<name>`.
    Plugin,
    /// An MCP server's prompt, listed as `mcp:<server>:<prompt>`.
    Mcp,
}

impl CommandSource {
    /// The source of the command `name`; `skill`: Codync found its skill file.
    fn of(name: &str, skill: bool) -> Self {
        if name.starts_with("mcp:") {
            Self::Mcp
        } else if name.contains(':') {
            Self::Plugin
        } else if skill {
            Self::Skill
        } else {
            Self::Command
        }
    }
}

/// The list as an agent last sent it.
#[derive(Serialize, Deserialize)]
struct Listed {
    agent: String,
    commands: Vec<AgentCommand>,
    /// The `SKILL.md` of each skill the agent named one for, by the skill's name (Codex, whose skills follow its login
    /// profile's folder). Others are looked up where the agent keeps them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, PathBuf>,
}

/// Where a bot's list is saved: this, then the bot's id.
const KEY_PREFIX: &str = "agent.commands.";

fn key(bot: &str) -> String {
    format!("{KEY_PREFIX}{bot}")
}

/// The commands the agent listed, each name once; a name with a space can't be typed, so it's left out. `is_skill`
/// tells the agent's skills Codync can hand over by file.
fn parse(commands: &[Command], is_skill: impl Fn(&str) -> bool) -> Vec<AgentCommand> {
    let mut seen = HashSet::new();
    commands
        .iter()
        .filter_map(|c| {
            let name = c.name.trim().trim_start_matches('/');
            let typable = !name.is_empty() && !name.contains(char::is_whitespace);
            (typable && seen.insert(name.to_owned())).then(|| {
                let skill = is_skill(name);
                AgentCommand {
                    name: name.to_owned(),
                    description: c.description.as_deref().unwrap_or_default().trim().to_owned(),
                    hint: c.hint.as_deref().map(str::trim).filter(|h| !h.is_empty()).map(str::to_owned),
                    skill,
                    source: CommandSource::of(name, skill),
                }
            })
        })
        .collect()
}

/// What `agent` last listed for `cfg`'s bot, without the names Codync's own commands and the bot's skills take:
/// typing those runs Codync's. Empty when another agent listed it.
pub fn listed(store: &Store, cfg: &BotConfig, agent: &str) -> Vec<AgentCommand> {
    saved(store, cfg, agent).map(|saved| offered(cfg, saved.commands)).unwrap_or_default()
}

/// The list `agent` last sent for `cfg`'s bot, as it was saved.
fn saved(store: &Store, cfg: &BotConfig, agent: &str) -> Option<Listed> {
    let saved = store.kv_get(&key(&cfg.id)).and_then(|v| serde_json::from_str::<Listed>(&v).ok())?;
    (saved.agent == agent).then_some(saved)
}

/// Those of `commands` the bot's apps offer ([`listed`]).
fn offered(cfg: &BotConfig, commands: Vec<AgentCommand>) -> Vec<AgentCommand> {
    commands
        .into_iter()
        .filter(|c| !BUILT_IN.contains(&c.name.as_str()) && !cfg.skills.contains(&c.name))
        .map(|c| AgentCommand { source: CommandSource::of(&c.name, c.skill), ..c })
        .collect()
}

/// The `SKILL.md` of the skill `name` that `agent` lists for `cfg`'s bot: the one the agent `named`, else where the
/// agent itself would take it from (`codync_agent::skill_files`). Blocking: it looks at the disk.
fn skill_file(cfg: &BotConfig, agent: &str, named: Option<&PathBuf>, name: &str) -> Option<PathBuf> {
    if let Some(named) = named {
        return named.is_file().then(|| named.clone());
    }
    let home = dirs::home_dir()?;
    skill_files::find(agent, Path::new(&cfg.cwd), &home, name)
}

/// What [`remark_saved`] changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Remarked {
    /// The chats whose list changed: a thread's own bot for a thread's list, each once.
    pub bots: BTreeSet<String>,
    /// Commands marked as skills now: a list saved unmarked, the bug this mends.
    pub marked: usize,
    /// Commands no longer skills: their file went since.
    pub unmarked: usize,
    /// The plugins' `<plugin>:<name>` the saved lists hold, each once per agent, by what they are.
    pub plugin: PluginNames,
}

/// How many `<plugin>:<name>` commands are which [`PluginEntry`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PluginNames {
    pub skills: usize,
    pub commands: usize,
    /// Neither where the plugin is installed: a plugin layout Codync doesn't know, so its skills stay plain text.
    pub unknown: usize,
}

impl PluginNames {
    fn count(&mut self, entry: Option<&PluginEntry>) {
        match entry {
            Some(PluginEntry::Skill(_)) => self.skills += 1,
            Some(PluginEntry::Command) => self.commands += 1,
            Some(PluginEntry::Unknown) => self.unknown += 1,
            None => {}
        }
    }
}

/// Marks again which saved commands are skills Codync finds the file of, for the agent each list came from: a list
/// keeps its marks from when it arrived, so one saved before a host knew to mark skills (or before a skill's file
/// came or went) would otherwise wait for the bot's agent to start again. A list the bot's agent replaced meanwhile
/// is left as it is. Blocking: it looks at the disk; run once as the host starts.
pub fn remark_saved(store: &Store) -> Remarked {
    dirs::home_dir().map(|home| remark_saved_in(store, &home)).unwrap_or_default()
}

/// [`remark_saved`] with the user's `home`.
fn remark_saved_in(store: &Store, home: &Path) -> Remarked {
    let mut remarked = Remarked::default();
    // Lists repeat the same names: each looked up once per agent and folder, a plugin's once per agent.
    let mut found: HashMap<(String, String, String), bool> = HashMap::new();
    let mut plugins: HashMap<(String, String), bool> = HashMap::new();
    for saved_key in store.kv_prefix(KEY_PREFIX) {
        let Some(id) = saved_key.strip_prefix(KEY_PREFIX) else { continue };
        let Some(text) = store.kv_get(&saved_key) else { continue };
        let (Ok(mut saved), Ok(Some(bot))) = (serde_json::from_str::<Listed>(&text), store.bot(id)) else {
            continue;
        };
        if bot.deleted {
            continue;
        }
        let (mut marked, mut unmarked) = (0, 0);
        for c in &mut saved.commands {
            let skill = if let Some(file) = saved.files.get(&c.name) {
                file.is_file()
            } else if c.name.contains(':') {
                *plugins.entry((saved.agent.clone(), c.name.clone())).or_insert_with(|| {
                    let entry = skill_files::plugin_entry(&saved.agent, home, &c.name);
                    remarked.plugin.count(entry.as_ref());
                    matches!(entry, Some(PluginEntry::Skill(_)))
                })
            } else {
                let at = (saved.agent.clone(), bot.config.cwd.clone(), c.name.clone());
                *found.entry(at).or_insert_with(|| {
                    skill_files::find(&saved.agent, Path::new(&bot.config.cwd), home, &c.name).is_some()
                })
            };
            marked += usize::from(skill && !c.skill);
            unmarked += usize::from(!skill && c.skill);
            c.skill = skill;
        }
        if marked + unmarked == 0 {
            continue;
        }
        let new = serde_json::to_string(&saved).expect("a command list is plain data and always serializes");
        match store.kv_replace(&saved_key, &text, &new) {
            Ok(true) => {
                remarked.bots.insert(bot.config.thread_of.unwrap_or_else(|| id.to_owned()));
                remarked.marked += marked;
                remarked.unmarked += unmarked;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(bot = %id, error = format!("{error:#}"), "couldn't mark the agent's skills again");
            }
        }
    }
    remarked
}

/// The agent's skills a message names as `/<name>` words ([`listed_skills`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct NamedSkills {
    /// By name with their `SKILL.md`: the ones a message may name later in its text (`market::expand_command`).
    pub found: Vec<(String, PathBuf)>,
    /// Listed as skills, but their `SKILL.md` is gone by now: they go as plain text.
    pub gone: Vec<String>,
}

/// The agent's skills `text` names as `/<name>` words, among those `cfg`'s bot lists for the agent it runs on now (a
/// fallback's while it answers). Only a named skill's file is looked up, so a message without one touches no disk.
pub fn listed_skills(hub: &Hub, cfg: &BotConfig, text: &str) -> NamedSkills {
    let named: HashSet<&str> = crate::market::slash_words(text).collect();
    if named.is_empty() {
        return NamedSkills::default();
    }
    let agent = hub.running_agent(cfg);
    let mut skills = NamedSkills::default();
    let Some(saved) = saved(&hub.store, cfg, &agent) else { return skills };
    for command in offered(cfg, saved.commands).into_iter().filter(|c| c.skill && named.contains(c.name.as_str())) {
        match skill_file(cfg, &agent, saved.files.get(&command.name), &command.name) {
            Some(file) => skills.found.push((command.name, file)),
            None => skills.gone.push(command.name),
        }
    }
    skills
}

/// Whether `text` opens with `/<name>` of a skill the bot's agent has on disk but left out of the list it sent: it
/// goes as plain text. `false` before the agent sent a list. Blocking: it looks at the disk.
pub fn opens_with_unlisted_skill(hub: &Hub, cfg: &BotConfig, text: &str) -> bool {
    let Some((name, _)) = crate::market::slash_command(text) else { return false };
    if BUILT_IN.contains(&name) || cfg.skills.iter().any(|s| s == name) {
        return false;
    }
    let agent = hub.running_agent(cfg);
    let Some(saved) = saved(&hub.store, cfg, &agent) else { return false };
    !saved.commands.iter().any(|c| c.name == name) && skill_file(cfg, &agent, None, name).is_some()
}

impl Actor {
    /// Keeps the commands the running agent just listed, and tells the apps when they changed.
    pub(super) fn note_commands(&self, commands: &[Command]) {
        let agent = &self.cfg.backend;
        let files: BTreeMap<String, PathBuf> =
            commands.iter().filter_map(|c| Some((c.name.clone(), c.skill_file.clone()?))).collect();
        let commands = parse(commands, |name| skill_file(&self.cfg, agent, files.get(name), name).is_some());
        let listed = Listed { agent: agent.clone(), commands, files };
        let text = serde_json::to_string(&listed).expect("a command list is plain data and always serializes");
        let key = key(&self.cfg.id);
        if self.hub.store.kv_get(&key).as_deref() == Some(text.as_str()) {
            return;
        }
        if let Err(error) = self.hub.store.kv_set(&key, &text) {
            tracing::warn!(bot = %self.cfg.id, error = format!("{error:#}"), "couldn't record the agent's commands");
            return;
        }
        self.hub.emit_bot(&self.cfg.id);
    }

    /// `text` starts with a command the running agent lists: the message goes to it as typed.
    pub(super) fn is_agent_command(&self, text: &str) -> bool {
        let Some((name, _)) = crate::market::slash_command(text) else { return false };
        listed(&self.hub.store, &self.cfg, &self.cfg.backend).iter().any(|c| c.name == name)
    }
}
