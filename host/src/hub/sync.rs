//! Bot snapshots shared by full, incremental and live synchronization.

use super::Hub;
use crate::LockExt;
use crate::store::BotRow;
use anyhow::Result;
use serde_json::{Value, json};

impl Hub {
    pub fn bot_json(&self, row: &BotRow) -> Value {
        let cfg = &row.config;
        let mut v = serde_json::to_value(cfg).expect("BotConfig is plain data and always serializes");
        // What is in effect beside what the user chose (`sandbox::wire`).
        v["sandbox"] = crate::sandbox::wire(&self.store, cfg);
        v["managedWorkspace"] = crate::agent::workspace::is_managed(cfg).into();
        // The bot editor's switch: a view of the bot's `cloud:* → <bot> deny` row.
        v["reachableByAssistants"] = crate::access::open_to_cloud(&crate::access::load(&self.store), cfg).into();
        // `worktreeMode` as the bool older apps read and send back.
        v["threadWorktrees"] = cfg.worktree_mode.as_bool().into();
        // Null where there is no switch to show.
        v["harnessMemory"] =
            (!cfg.is_group() && crate::agent::own_memory::switchable(cfg)).then_some(cfg.harness_memory).into();
        // Null where there is no switch to show: an agent without its own session messaging to close.
        v["agentMessaging"] = crate::agent::session_messaging::switchable(cfg).then_some(cfg.agent_messaging).into();
        // Null where Codync doesn't summarize the chat. The sizes it may take: none until the agent tells its window.
        let compacts = crate::agent::bot::offers_threshold(&self.store, cfg);
        v["compaction"] = if compacts { v["compaction"].take() } else { Value::Null };
        let window = compacts.then(|| crate::agent::bot::context_window(&self.store, cfg)).flatten();
        v["compactionTokens"] = json!(window.and_then(maneki_mem::compaction::sizes));
        // *Compact while idle* sits beside it, and goes where it goes.
        let session = row.session_id.as_deref();
        let idle = compacts.then(|| crate::agent::idle_compaction::wire(&self.store, cfg, session));
        for (key, value) in idle.unwrap_or_else(crate::agent::idle_compaction::hidden) {
            v[key] = value;
        }
        // *Keep the cache warm*: only for agents that send pings of their own.
        (v["cacheWarming"], v["cacheWarmingFrom"]) = crate::agent::warming::wire(&self.store, cfg);
        // Where the agent compacts on its own by the user's settings, shown beside Auto ("Default · 400K").
        v["agentCompactSize"] =
            compacts.then(|| crate::agent::bot::agents_own_size(&self.store, &cfg.id)).flatten().into();
        if cfg.conversation.is_some() {
            v["conversation"] = crate::chat::team::conversation::wire(self, cfg);
        }
        if cfg.is_group() {
            // Who has a turn there now or still to come, and which of them goes last and sums up.
            let open = self.store.open_round(&cfg.id).ok().flatten();
            let answering = open.map(|round| round.answering()).unwrap_or_default().into_iter();
            v["answering"] = answering
                .filter_map(|one| {
                    let mut shown = crate::chat::team::conversation::party(&self.store, cfg, &one.side)?;
                    (shown["working"], shown["sumsUp"]) = (one.working.into(), one.sums_up.into());
                    if one.working {
                        let now = self.runtime(&crate::chat::group::chats::id(&cfg.id, &one.side));
                        shown["activity"] = now.activity.into();
                        shown["startedAt"] = now.started_at.into();
                        shown["needsYou"] = (now.status == super::BotStatus::NeedsYou).into();
                    }
                    Some(shown)
                })
                .collect();
        }
        if !cfg.is_group() {
            v["harnessMemoryShared"] = crate::agent::own_memory::shared(cfg).into();
            v["sharedMemory"] = crate::chat::memory::shared(cfg).into();
            v["codyncMemory"] = crate::chat::memory::on(cfg).into();
            // Whether the bot keeps what the user says about themselves, as its switch and its memories make it: the
            // line under "Remember things about you".
            v["rememberingPerson"] = crate::chat::memory::person(cfg).into();
            v["memoryRev"] = self.store.memory_rev().into();
            v["devServers"] = self.dev_servers.wire(&cfg.id);
            // What the bot works on away from the chat, and what waits for it.
            v["work"] = crate::chat::work::wire(self, cfg);
            // Its group chats that work now: threads too, but outside its box and its seats.
            v["groupChats"] = crate::chat::group::chats::working(self, &cfg.id);
            // Which of its projects are in a git repository (`projectGitRepos`, in `projects`' order): where the
            // worktree mode matters, and a client shows it. `gitRepo`, for older apps: its default project is one
            // (the bot's own folder never gets worktrees).
            let repos: Vec<bool> = cfg.projects.iter().map(|p| crate::chat::work::in_repo(p)).collect();
            // Its default project's own agent config and whether the chat uses it (`agent::project_settings`), as
            // last built off this lock.
            v["projectSettings"] = crate::agent::project_settings::snapshot(self, cfg);
            v["gitRepo"] = repos.first().copied().unwrap_or_default().into();
            v["projectGitRepos"] = repos.into();
            // Whether the host can run git at all: without it a repository gets no worktrees either.
            v["gitInstalled"] = crate::git::installed().into();
            // Why the chat offers no plan mode (`/plan`), where the OS sandbox can't hold its agent there.
            v["planUnavailable"] = crate::chat::work::plan::unavailable_in_chat(&self.store, cfg)
                .map(|u| json!({"reason": u.why, "text": crate::chat::work::plan::unavailable_message(&u)}))
                .into();
        }
        let rt = if cfg.is_group() {
            // A group has no agent: Fast mode belongs to its members.
            crate::hub::Runtime {
                fast_mode: maneki_agent::config::FastModeSupport::default(),
                ..self.group_runtime(cfg)
            }
        } else {
            self.runtime.locked().get(&cfg.id).cloned().unwrap_or_default()
        };
        let last = self.store.last_message(&cfg.id);
        v["rev"] = row.rev.into();
        v["deleted"] = row.deleted.into();
        v["status"] = json!(rt.status);
        v["activity"] = rt.activity.clone().into();
        v["startedAt"] = rt.started_at.into();
        v["workingChat"] = rt.lane.as_ref().map(|l| l.chat.clone()).into();
        v["fastModeSupport"] = rt.fast_mode.as_str().into();
        if !cfg.is_group() {
            // The commands of the agent the bot runs on now: a fallback's while it answers.
            v["agentCommands"] = json!(crate::agent::bot::agent_commands(&self.store, cfg, rt.agent(cfg)));
            // Why side questions don't run for it on this computer (no OS sandbox holds its agent): every client shows
            // it on `/side`. Absent where they run.
            v["sideUnavailable"] = crate::chat::side::unavailable(&self.store, cfg).into();
            // How it stands to what shows it outside its chat (a Live Activity, an ongoing notification, a tray):
            // the chat's status with its work in the background, as the pushes say it.
            let (status, started_at) = crate::chat::work::outside(self, cfg, &rt);
            v["outside"] = json!({"status": status, "startedAt": started_at});
            v["agentStep"] = json!(rt.agent_step);
            if let Some(step) = &rt.agent_step {
                // The step's model settings, for the message box's model panel; how the agent heading the chain rests
                // (`headRest`: its login, or its own model on it), and whether it stopped (`headBack`): its next turn
                // goes back to it.
                let on = crate::agent::fallback::effective(cfg, step.step);
                v["runningMode"] = crate::agent::bot::running_mode(self, &on).into();
                v["agentStep"]["modelOptions"] = json!(on.model_options);
                let head_rest = crate::agent::fallback::head_rest(&self.store, cfg, crate::store::now_ms());
                v["agentStep"]["headRest"] = head_rest.map(|r| json!({"until": r.until, "reason": r.reason})).into();
                v["agentStep"]["headBack"] = head_rest.is_none().into();
            } else {
                v["runningMode"] = crate::agent::bot::running_mode(self, cfg).into();
            }
            v["resting"] = json!(crate::agent::fallback::resting(&self.store, cfg, crate::store::now_ms()));
        }
        v["fastModeIssue"] = rt.fast_mode.issue().into();
        let badge = self.store.badge(&cfg.id, row.read_rev);
        v["unread"] = badge.unread.into();
        // How many of those are cards waiting on the user: the badge turns amber.
        v["waiting"] = badge.waiting.into();
        // The one mark the roster shows for it: amber while a card waits, else white while something is unread.
        v["dot"] = json!(crate::hub::Dot::of_chat(badge));
        // Apps since `lastMine` say "You" in their own language, and drop the one here.
        v["lastMine"] = last.as_ref().is_some_and(|l| l.author.is_none()).into();
        let preview = last.as_ref().map(|l| match &l.author {
            // A group names who spoke.
            Some(author) if cfg.is_group() => format!("{}: {}", self.bot_name(author), l.text),
            Some(_) => l.text.clone(),
            None => format!("You: {}", l.text),
        });
        v["lastMessage"] = preview.map(|p| maneki_agent::acp::truncate(&p, 280)).into();
        v["lastAt"] = last.map_or(cfg.created_at, |l| l.at).into();
        v
    }

    /// Full refreshes retain cached client state, so they need deletion records too.
    pub fn bots_json(&self, since: i64) -> Result<Vec<Value>> {
        Ok(self.store.bots()?.iter().filter(|b| b.rev > since).map(|b| self.bot_json(b)).collect())
    }
}
