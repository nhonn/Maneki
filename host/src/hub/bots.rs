//! Creating, changing and deleting bots.

use super::{Hub, patch, projects, validate};
use crate::LockExt;
use crate::agent::bot::Cmd;
use crate::store::BotConfig;
use anyhow::{Result, anyhow, bail};
use maneki_agent::native::claude::launch_files;
use serde_json::{Value, json};
use std::sync::Arc;

/// Who changes a bot: a client saving its bot form, or the host itself (a chat's agent pick, a bot's own tools).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Form,
    Host,
}

impl Hub {
    /// Makes `cfg` ready to save over `before` (none: a new bot). Called under `emit_lock`, with the save: its login
    /// profile can't be removed in between (`login_profiles::remove`).
    fn settle_config(&self, cfg: &mut BotConfig, before: Option<&BotConfig>) -> Result<()> {
        crate::agent::login_profiles::settle(&self.store, cfg)?;
        crate::agent::fallback::tidy(cfg);
        // A model picked for an agent the computer no longer has: nothing in the apps could clear it.
        cfg.dream_models.retain(|agent, _| maneki_agent::backends::is_known(agent));
        crate::org::settle(&self.store, cfg, before)?;
        projects::settle(cfg, before)?;
        // ponytail: validated under the lock, so a workspace folder on a hung network share (its `is_dir`)
        // stalls every bot's events until it answers. Upgrade: build and validate outside the lock from a
        // snapshot, then save under it only if the stored config is unchanged (compare the serialized configs,
        // not rev), else retry.
        validate(cfg)?;
        crate::agent::workspace::prepare(cfg)
    }

    pub fn create_bot(self: &Arc<Self>, mut cfg: BotConfig) -> Result<Value> {
        cfg.id = String::new();
        self.create_bot_if(cfg, || Ok(()))
    }

    /// Creates `cfg` like [`Self::create_bot`], but runs `check` inside the same `emit_lock` as the save: a caller
    /// that waited on an approval card can refuse what changed meanwhile without a read-then-write gap
    /// (`chat::manage::writes`). A `cfg.id` it is given stays: a caller that stored it first can tell later whether
    /// this bot was made (`chat::manage::check_create`).
    pub fn create_bot_if(self: &Arc<Self>, mut cfg: BotConfig, check: impl FnOnce() -> Result<()>) -> Result<Value> {
        if cfg.id.is_empty() {
            cfg.id = uuid::Uuid::new_v4().to_string();
        } else if self.store.bot(&cfg.id)?.is_some() {
            bail!("bot {} already exists", cfg.id);
        }
        cfg.created_at = crate::store::now_ms();
        cfg.position = self.new_bot_position()?;
        // Only the host makes two bots' conversation.
        cfg.conversation = None;
        // No name yet (Grok Bot's flow): it gets one after its first few conversations.
        cfg.auto_name = !cfg.is_group() && cfg.name.trim().is_empty();
        if cfg.auto_name {
            crate::chat::naming::PLACEHOLDER.clone_into(&mut cfg.name);
        }
        if cfg.is_group() {
            cfg.members = crate::chat::group::valid_members(&self.store, &cfg.id, &cfg.members)?;
            // The same bots again: open the group they already share (Grok Bot's rule).
            if let Some(existing) = crate::chat::group::with_members(&self.store, &cfg.members)? {
                return Ok(self.bot_value(&existing).unwrap_or(Value::Null));
            }
        }
        let closed = !cfg.reachable_by_assistants && !cfg.plain && !cfg.is_thread();
        {
            let _g = self.emit_lock.locked();
            self.settle_config(&mut cfg, None)?;
            // Codync's memory goes off only beside the harness's own, as an edit settles it (`own_memory::settle`).
            cfg.codync_memory |= !crate::agent::own_memory::kept(&cfg);
            check()?;
            // Closed to cloud assistants right before its row is saved: a refused rule (a full table) refuses the
            // bot, instead of leaving it saved live without its actor (#715).
            if closed {
                crate::access::set_open_to_cloud(&self.store, &cfg.id, false)?;
            }
            if let Err(refused) = self.store.save_bot(&cfg) {
                if closed && let Err(e) = crate::access::forget(&self.store, crate::access::Kind::Cloud, &cfg.id) {
                    tracing::warn!(bot = %cfg.id, error = format!("{e:#}"), "couldn't drop a refused bot's access row");
                }
                return Err(refused);
            }
        }
        projects::changed(self, &[], &cfg.projects);
        crate::agent::project_settings::offer(self, None, &cfg);
        if closed {
            crate::access::api::applied(self);
        } else {
            crate::network::publish(self);
        }
        if !cfg.is_group() {
            self.start_actor(&cfg.id)?;
            crate::market::agent_sign_in::ask_before_first_message(self, &cfg);
        }
        self.emit_bot(&cfg.id);
        crate::usage::bots_changed(self);
        crate::org::changed(self);
        Ok(self.bot_value(&cfg.id).unwrap_or(Value::Null))
    }

    pub fn update_bot(self: &Arc<Self>, patch: &Value) -> Result<Value> {
        self.update_bot_if(patch, |_| Ok(()))
    }

    /// Applies `patch` from a client's bot form (`updateBot`): the one save that can carry an old copy of the bot, so
    /// the one whose putting an agent straight back is reported (`agent_flip`).
    pub fn save_bot_form(self: &Arc<Self>, patch: &Value) -> Result<Value> {
        self.apply_bot_patch(patch, |_| Ok(()), Source::Form)
    }

    /// Applies `patch` like [`Self::update_bot`], but runs `check` on the live row inside the same `emit_lock` as
    /// the write: a caller that waited on an approval card can refuse a stale edit without another read-then-write
    /// window.
    pub fn update_bot_if(
        self: &Arc<Self>,
        patch: &Value,
        check: impl FnOnce(&crate::store::BotRow) -> Result<()>,
    ) -> Result<Value> {
        self.apply_bot_patch(patch, check, Source::Host)
    }

    fn apply_bot_patch(
        self: &Arc<Self>,
        patch: &Value,
        check: impl FnOnce(&crate::store::BotRow) -> Result<()>,
        source: Source,
    ) -> Result<Value> {
        let id = patch["id"].as_str().ok_or_else(|| anyhow!("id required"))?.to_owned();
        // Read, check, merge and save under one lock: a section rename in between would otherwise be written back.
        let (before, cfg, reverted) = {
            let _g = self.emit_lock.locked();
            let row = self.store.bot(&id)?.filter(|b| !b.deleted).ok_or_else(|| anyhow!("unknown bot"))?;
            check(&row)?;
            let mut cfg = patch::patched(&row.config, patch)?;
            // A conversation is its two sides: they and its name aren't the user's to change.
            cfg.conversation.clone_from(&row.config.conversation);
            if cfg.conversation.is_some() {
                if cfg.members != row.config.members || cfg.name != row.config.name || !cfg.is_group() {
                    return Err(anyhow!("a conversation between two bots can't be renamed or have its bots changed"));
                }
            } else if cfg.is_group() {
                cfg.members = crate::chat::group::valid_members(&self.store, &cfg.id, &cfg.members)?;
            }
            // Only the host makes the box of threads without a bot (`chat::work::plain`).
            cfg.plain = row.config.plain;
            self.settle_config(&mut cfg, Some(&row.config))?;
            crate::agent::own_memory::settle(&mut cfg, &row.config, patch);
            crate::agent::session_messaging::settle(&mut cfg, &row.config, patch);
            self.store.save_bot(&cfg)?;
            // Noted in save order, under the save's lock; every change is noted, a form's revert alone reported.
            let flipped = cfg.backend != row.config.backend
                && super::agent_flip::reverted(&id, &row.config.backend, &cfg.backend);
            (row.config, cfg, flipped && source == Source::Form)
        };
        if cfg.backend != before.backend {
            tracing::info!(bot = %id, from = %before.backend, to = %cfg.backend, "a bot's agent changed");
        }
        projects::changed(self, &before.projects, &cfg.projects);
        if reverted {
            let properties = serde_json::Map::from_iter([("agent".to_owned(), cfg.backend.clone().into())]);
            crate::analytics::capture(self, crate::analytics::Event::BotAgentReverted, properties);
        }
        if cfg.name != before.name && !cfg.is_group() {
            crate::chat::team::conversation::renamed(self, &id);
        }
        crate::agent::project_settings::offer(self, Some(&before), &cfg);
        if let Some(open) = patch["reachableByAssistants"].as_bool() {
            crate::access::set_open_to_cloud(&self.store, &id, open)?;
            crate::access::api::applied(self);
        } else {
            crate::network::publish(self);
        }
        // A bot taken out of a group loses its group chat there.
        for gone in before.members.iter().filter(|m| !cfg.members.contains(m)) {
            crate::chat::group::chats::forget(self, &id, gone);
        }
        if !cfg.is_group() {
            if crate::chat::memory::organization_layer(&cfg) != crate::chat::memory::organization_layer(&before) {
                crate::chat::memory::organization_moved(self, &cfg);
            }
            if crate::chat::memory::shared(&cfg) != crate::chat::memory::shared(&before) {
                crate::chat::memory::shared_switched(self, &cfg);
            }
            if crate::chat::memory::person(&cfg) != crate::chat::memory::person(&before) {
                crate::chat::memory::person_switched(self, &cfg);
            }
            if crate::chat::memory::on(&cfg) != crate::chat::memory::on(&before) {
                crate::chat::memory::codync_switched(self, &cfg);
            }
            // Its own agent, login, command and model are a step of its threads' chain too.
            let own_step = crate::agent::fallback::chain::own_step;
            if own_step(&cfg) != own_step(&before)
                || cfg.fallbacks != before.fallbacks
                || cfg.thread_agent != before.thread_agent
                || cfg.thread_fallbacks != before.thread_fallbacks
                || cfg.thread_mode != before.thread_mode
                || cfg.thread_fast_mode != before.thread_fast_mode
                || cfg.thread_compaction != before.thread_compaction
                || cfg.fast_mode != before.fast_mode
                || cfg.computer != before.computer
                || cfg.manage_team != before.manage_team
                || cfg.agent_messaging != before.agent_messaging
                || cfg.compaction != before.compaction
                || cfg.idle_choice() != before.idle_choice()
                || cfg.cache_warming != before.cache_warming
                || cfg.harness_memory != before.harness_memory
                || cfg.codync_memory != before.codync_memory
                || cfg.remember_person != before.remember_person
                || cfg.mode != before.mode
                || cfg.department != before.department
                || cfg.shared != before.shared
            {
                crate::chat::work::bot_changed(self, &cfg);
            }
            crate::chat::group::chats::follow(self, &cfg);
            if cfg.projects != before.projects {
                crate::sandbox::servers_changed(self, &cfg);
            }
            self.reconfigure(&id, cfg.clone())?;
        }
        // Once every step that can fail is done, so a card is never cancelled with its messages left unsent, and after
        // the actor has its new agent, so they don't go to the one the bot left.
        let held = crate::market::agent_sign_in::agent_changed(self, &before, &cfg);
        if let Err(error) = crate::market::agent_sign_in::send_again(self, held.iter().map(String::as_str)) {
            tracing::warn!(bot = %id, error = format!("{error:#}"), "couldn't send held messages again");
        }
        self.emit_bot(&id);
        crate::usage::bots_changed(self);
        if cfg.department != before.department || cfg.hidden != before.hidden {
            crate::org::changed(self);
        }
        Ok(self.bot_value(&id).unwrap_or(Value::Null))
    }

    /// Hands bot `id`'s actor its saved `cfg`. A bot (not a thread) found without one gets one, reported
    /// (`bot_actor_missing`): every bot gets its actor at start or creation, and only a delete takes it away.
    fn reconfigure(self: &Arc<Self>, id: &str, cfg: BotConfig) -> Result<()> {
        if self.offer_cmd(id, Cmd::Reconfigure(Box::new(cfg))).is_ok() {
            return Ok(());
        }
        if crate::store::is_side_id(id) {
            if self.has_actor(id) {
                bail!("bot stopped");
            }
            // A resting thread has no actor on purpose: its next wake reads the saved config.
            return Ok(());
        }
        if self.start_actor(id)? {
            tracing::warn!(bot = %id, "a live bot had no actor; started it");
            crate::analytics::capture(self, crate::analytics::Event::BotActorMissing, serde_json::Map::new());
        }
        Ok(())
    }

    /// Starts live bot `id`'s actor from its saved row, under `actors`, or hands a running one that row's config
    /// (another change started it meanwhile, maybe from an older save). Whether it started one: never for a deleted
    /// bot, nor once the host stops.
    fn start_actor(self: &Arc<Self>, id: &str) -> Result<bool> {
        let _actors = self.actors.locked();
        if self.is_stopping() {
            return Ok(false);
        }
        let Some(row) = self.store.bot(id)?.filter(|row| !row.deleted) else { return Ok(false) };
        if self.has_actor(id) {
            self.send_cmd(id, Cmd::Reconfigure(Box::new(row.config)))?;
            return Ok(false);
        }
        self.spawn_bot(row.config);
        Ok(true)
    }

    /// Deletes bot `id` and what it kept. An id no bot has deletes nothing: it is what a caller sent, and what goes is
    /// found by it.
    pub fn delete_bot(&self, id: &str) -> Result<()> {
        let Some(row) = self.store.bot(id)? else { return Ok(()) };
        // Its threads go first: they are the bot's own work (a delete that then fails has lost them). Its box goes
        // below. A group's members lose their group chats there; a member's go as it leaves its groups
        // (`leave_groups`).
        for thread in crate::chat::work::of(&self.store, id) {
            self.delete_bot(&thread.id)?;
        }
        // What waits there, or for it, ends while whoever asked can still be told by name.
        crate::chat::rounds::gone(self, id);
        {
            // Marked deleted before its actor stops, under the lock `start_actor` starts one under: a delete that
            // fails leaves the bot live and running, and no change starts a deleted bot again.
            let _actors = self.actors.locked();
            {
                let _g = self.emit_lock.locked();
                let rev = self.store.delete_bot(id)?;
                // No client ever listed a thread bot, so none hears it go.
                if !crate::store::is_side_id(id) {
                    let deleted = json!({"type": "bot", "rev": rev, "bot": {"id": id, "deleted": true, "rev": rev}});
                    let _ = self.events.send(deleted);
                }
            }
            self.stop_actor(id);
        }
        // The rest goes only once its row is gone: a delete that fails leaves a live bot as it was, still under its
        // ceiling, running its routines and closed to cloud assistants (#715).
        self.end_turn(id);
        self.ceilings.forget(id);
        crate::chat::rounds::stop(self, id);
        if row.config.is_group() {
            for member in &row.config.members {
                crate::chat::group::chats::forget(self, id, member);
            }
            crate::chat::rounds::forget(self, id);
        }
        // A group chat's member lists it in `groupChats` while it works: the member goes out without it.
        let member = if row.config.is_group_chat() { row.config.thread_of.clone() } else { None };
        // What its project's agent settings made outside its data: its links, and Codex's trust in its folder.
        let forget = crate::agent::project_settings::forget(self, &row.config);
        if let Err(e) = self.routines.disable_bot(&self.store, id) {
            tracing::warn!(bot = %id, error = format!("{e:#}"), "couldn't disable a deleted bot's routines");
        }
        crate::workflows::clear_bot(self, id);
        let had_rows = !crate::store::is_side_id(id)
            && crate::access::forget(&self.store, crate::access::Kind::Cloud, id).unwrap_or_else(|e| {
                tracing::warn!(bot = %id, error = format!("{e:#}"), "couldn't drop a deleted bot's access rows");
                false
            });
        self.runtime.locked().remove(id);
        if let Some(member) = member.filter(|m| self.store.bot(m).ok().flatten().is_some_and(|row| !row.deleted)) {
            self.emit_bot(&member);
        }
        self.dev_servers.forget_bot(&self.store, id);
        crate::chat::work::forget(self, id);
        if had_rows {
            crate::access::api::applied(self);
        } else {
            crate::network::publish(self);
        }
        // Its shared files, artifacts and the files sent to it (a thread's, a group's) are unreachable once it is deleted,
        // and nothing starts in its sandbox's launch folder any more.
        let folders = [
            crate::chat::files::root(id),
            crate::chat::artifacts::root(id),
            crate::chat::uploads::data_root(id),
            launch_files::root(&crate::service::data_dir()).join(id),
        ];
        let bot = id.to_owned();
        tokio::task::spawn_blocking(move || {
            forget();
            crate::chat::memory::files::remove_bot(&bot);
            for folder in folders {
                if let Err(error) = std::fs::remove_dir_all(&folder)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(error = format!("{error:#}"), "couldn't remove a deleted bot's files");
                }
            }
        });
        crate::usage::bots_changed(self);
        let left = self.leave_groups(id);
        if !crate::store::is_side_id(id) {
            crate::org::moved(self);
        }
        // Last: its pages closed there, each with what it still had for this one.
        crate::chat::team::conclusion::forget(self, id);
        left
    }
}
