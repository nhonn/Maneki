//! Commands from clients and the queue of turns waiting for the bot.

use super::background_work::background_work;
use super::cmd::Refresh;
use super::decisions::Picked;
use super::opened_servers;
use super::steer::Otherwise;
use super::tools_change::{self, Apply, Change as ToolsChange};
use super::{Actor, CANCEL_GRACE, Cmd, Done, HostTurn, Inflight, Queued, RESUME_PROMPT, Seg};
use crate::agent::fallback::carry::Change;
use crate::agent::own_memory;
use crate::analytics::RebaseCause;
use crate::chat::group::{GroupTurn, TurnKind};
use crate::chat::work::{self, Failure, Outcome};
use crate::chat::{memory, rounds};
use crate::hub::BotStatus;
use crate::prompt::{self, NoteKind};
use crate::store::{Lane, now_ms};
use anyhow::{Result, anyhow};
use codync_agent::acp::StoppedPrompt;
use std::time::Instant;
use tokio::sync::mpsc;

impl Actor {
    pub(super) async fn on_cmd(&mut self, cmd: Cmd, done_tx: &mpsc::UnboundedSender<Done>) -> bool {
        match cmd {
            Cmd::RefreshTools(why) => {
                let change = match why {
                    // Its tools are the same: the restart keeps the cache.
                    Refresh::Edited => None,
                    Refresh::Asked => Some(tools_change::Change::Asked),
                    Refresh::Back => Some(tools_change::Change::Back),
                };
                if change.is_none_or(|change| self.connectors_reach(change) == Apply::Now) {
                    if change.is_some() {
                        opened_servers::forget(&self.hub.store, &self.cfg.id);
                    }
                    self.restart_stale();
                }
                self.rebase_input();
                self.rebase_if_due(RebaseCause::Patch, done_tx).await;
            }
            Cmd::FolderNotTrusted { name } => self.folder_not_trusted(&name),
            Cmd::KeeperRestarted => self.keeper_restarted().await,
            Cmd::FollowUp(id) => self.enqueue(Queued::FollowUp(id), done_tx).await,
            Cmd::WorkflowStep { step_id } => self.enqueue(Queued::WorkflowStep(step_id), done_tx).await,
            Cmd::WorkflowStop { step_id } => self.stop_workflow(&step_id).await,
            // Stopped before it got here (`stop_on_the_way`).
            Cmd::Send { entry_id, .. }
                if self.hub.store.entry(&entry_id).is_some_and(|e| e.data["status"] == "cancelled") => {}
            Cmd::Send { lane, entry_id, mut text } => {
                // What the user writes where a card waits answers it (a thread's too): the agent reads it.
                if !self.try_decision_message(&lane, &entry_id, &mut text) {
                    // A message is a new input to the rebase: one tried on the old ones may run before it.
                    self.rebase_input();
                    self.enqueue(Queued::User { lane, entry_id: entry_id.clone(), text }, done_tx).await;
                    self.hand_answer_over(entry_id).await;
                }
            }
            Cmd::Steer { entry_id } => self.steer(entry_id, Otherwise::StopTurn).await,
            Cmd::Steered { entry_id, outcome } => self.steer_answered(&entry_id, &outcome, done_tx).await,
            Cmd::Unqueue { entry_id } => self.unqueue(&entry_id),
            Cmd::Recall { entry_id, ask, reply } => {
                let _ = reply.send(self.recall(&entry_id, ask));
            }
            Cmd::Group(turn) => {
                self.enqueue(Queued::Group(turn), done_tx).await;
            }
            Cmd::RoundOver(round) => {
                self.round_over = Some(round);
                self.end_round().await;
            }
            // A side's chat for a page works for that page alone: the page's Stop is its Stop, which ends whatever it
            // does (the work a card it raised goes on with too) and marks what waited as cancelled.
            Cmd::CancelGroup => self.stop().await,
            Cmd::Records => {
                if !self.queue.iter().any(|q| matches!(q, Queued::Records)) {
                    self.enqueue(Queued::Records, done_tx).await;
                }
            }
            Cmd::Prompt { text, call } => self.enqueue(Queued::Prompt { text, call }, done_tx).await,
            // Each is claimed first: one whose call gave up waiting was told it failed, and never happens.
            Cmd::SendToUser { text, quote, reply } => {
                reply.answer(|| self.send_to_user(text, quote));
            }
            Cmd::Ask { data, started_at, reply } => {
                // A call gone since it was claimed was never told the card is up: it comes down again.
                if let Some(reply) = reply.claim()
                    && let Err(Ok(card)) = reply.send(self.ask(data, started_at))
                {
                    self.take_card_down(&card);
                }
            }
            Cmd::Decision { entry_id, choice, by, reply } => {
                reply.answer(|| {
                    // `request_decision`'s card is open: a press on it is the asker's next message.
                    self.expire_abandoned_decisions();
                    if self.open_card.as_ref().is_some_and(|card| card.id == entry_id) {
                        self.answer_open_card(&entry_id, &choice, by.as_ref().map_or(Picked::User, Picked::App))
                    } else {
                        // A kept card its question hasn't come back to yet keeps the press for it (`kept_cards`).
                        self.hold_kept_question(&entry_id, &choice, by.as_ref())
                            .unwrap_or_else(|| self.decided(&entry_id, &choice, None, by.as_ref()))
                    }
                });
            }
            Cmd::React { emoji, to, reply } => {
                reply.answer(|| self.react(&emoji, to.as_deref()));
            }
            Cmd::SendFile { path, name, text, quote, cancelled, reply } => {
                self.begin_file(path, name, text, quote, cancelled, reply);
            }
            Cmd::PostArtifact { data, reply } => {
                reply.answer(|| self.post_artifact(data));
            }
            Cmd::Stop { seen } => {
                self.stop().await;
                self.stop_on_the_way(seen);
            }
            Cmd::StopHung { step } => {
                if self.turn.is_some() && self.queue.is_empty() && work::hung_at(&self.hub, &self.cfg.id, step) {
                    self.hub.end_turn(&self.cfg.id);
                    self.cancel_turn().await;
                }
            }
            // A thread whose card is in the thread itself (a plan's) keeps it open: the user is there to answer it.
            Cmd::TaskOver if self.cfg.cards_in_chat() => {
                self.expire_open_card(crate::chat::decision::Expiry::TaskEnded);
            }
            Cmd::TaskOver => {}
            Cmd::CardsTakenBack { ids } => self.cards_taken_back(&ids).await,
            Cmd::Permission { entry_id, option_id } => self.answer_permission(&entry_id, option_id).await,
            Cmd::ShowAction { kind, title, detail, action, reply } => {
                reply.answer(|| self.show_action(kind, &title, &detail, &action));
            }
            Cmd::ReachHost { host } => self.ask_to_reach(host),
            Cmd::CardSettled { entry_id } => self.card_settled(&entry_id),
            Cmd::NewSession => {
                // Only the running turn stops: queued messages and follow-ups run in the new session; queued
                // workflow steps still run, each in its own.
                self.cancel_turn().await;
                self.forget_session();
                self.network.forget();
                // Before the new start is marked, so no agent is ever told what came before the divider.
                self.new_session_line();
                self.forget_parked();
                // The queued messages run in the new session, so the chat shows them below its divider.
                self.requeue_below();
                self.drop_handoff();
                // Retain and summarize completed exchanges even when the user starts afresh.
                let _ = self.dreamer.send(memory::DreamEvent::Flush);
            }
            Cmd::Rewind { entry_id, folder, reply } => self.rewind(&entry_id, folder, reply).await,
            Cmd::RecallStopped { ask, reply } => {
                let _ = reply.send(self.recall_stopped(ask).await);
            }
            Cmd::SwitchBack => self.switch_back().await,
            Cmd::Dream(turn) => {
                let _ = self.dreamer.send(memory::DreamEvent::Turn(turn));
            }
            Cmd::DreamRecount => {
                let _ = self.dreamer.send(memory::DreamEvent::Recount);
            }
            Cmd::CallEnded { call } => {
                if self.turn_call.as_ref() == Some(&call) {
                    self.turn_call = None;
                }
                let _ = self.dreamer.send(memory::DreamEvent::Flush);
            }
            Cmd::Reconfigure(mut base) => {
                // A task thread's folder is its own (`enter_worktree`): its bot's changes (`work::bot_changed`)
                // keep it. A group chat answers in its bot's.
                if self.cfg.in_box() {
                    base.cwd.clone_from(&self.base.cwd);
                }
                let old = std::mem::replace(&mut self.base, *base);
                self.versions.ready(&self.hub, &self.base);
                // On its own agent the bot takes the new one; on a fallback it keeps that agent (its step may have
                // moved) until `settle_chain` moves it off one it no longer uses.
                let mut cfg =
                    if crate::agent::fallback::step_of(&old, &crate::agent::fallback::key_of(&self.cfg)) == Some(0) {
                        crate::agent::fallback::effective(&self.base, 0)
                    } else {
                        super::fallback::running(&self.base, &self.cfg)
                    };
                super::fallback::keep_settled_model(&old, &self.base, &self.cfg, &mut cfg);
                // The harness reads its own memory's switch when it starts: an agent that can resume its session
                // restarts into it, one that can't starts afresh.
                let memory_changed = own_memory::kept(&cfg) != own_memory::kept(&self.cfg);
                let resumes = self.conn.as_ref().is_none_or(|c| c.sessions.reopen().is_some());
                // Each starts a new session, so each owes a recap below.
                let new_folder = cfg.cwd != self.cfg.cwd;
                let new_model = cfg.model != self.cfg.model || cfg.model_options != self.cfg.model_options;
                let new_login = cfg.backend != self.cfg.backend
                    || cfg.command != self.cfg.command
                    || cfg.login_profile != self.cfg.login_profile;
                // Another login of the same agent, whose logins share their sessions: it starts again on that login in
                // the session it was in (`switched_by_user` owes the recap for when that fails).
                let reopens = new_login
                    && cfg.command == self.cfg.command
                    && resumes
                    && !new_folder
                    && !new_model
                    && super::fallback::carries_session(&self.cfg.backend, &cfg);
                let restart = (new_login && !reopens) || new_folder || new_model || (memory_changed && !resumes);
                // Live sessions switch before their next turn (see `fast_mode`); the running turn's mode right away.
                let fast_changed = cfg.fast_mode != self.cfg.fast_mode;
                let mode_changed = cfg.mode != self.cfg.mode;
                let turbo_changed = super::modes::crosses_turbo(&self.cfg, &cfg);
                let applies = self.reconfigured_applies(&old, &cfg, memory_changed && resumes);
                // Another login (credentials), Turbo crossed (a permission boundary) and the agent's own keep-warm
                // pings (`agent::warming`: they spend the user's usage, and a pinging agent's cache never shows cold)
                // apply now, whatever the cache.
                let now = reopens || turbo_changed || cfg.cache_warming != self.cfg.cache_warming;
                self.restart_before_turn |= now || applies.contains(&Apply::Now);
                if !self.restart_before_turn && self.conn.is_some() && applies.last() == Some(&Apply::AtRebase) {
                    self.settings_waiting = true;
                }
                // Owed even with no process to restart, or across a host restart: the next reopen takes the servers
                // as they are now.
                if self.restart_before_turn {
                    opened_servers::forget(&self.hub.store, &self.cfg.id);
                }
                let threshold_changed =
                    (cfg.compaction, cfg.idle_choice()) != (self.cfg.compaction, self.cfg.idle_choice());
                // Name, description and skill changes reach the agent as a profile update
                // on the next message (see `context`).
                self.switched_by_user(&cfg);
                if new_folder && !self.cfg.is_thread() {
                    self.changed_in_place(Change::Folder);
                }
                // A switch of login owes its recap above (`switched_by_user`); one of model on it, here.
                if new_model {
                    self.changed_in_place(Change::Model);
                }
                self.cfg = cfg;
                self.apply_stranded().await;
                if new_login || new_model {
                    // Read again for the new one on its next turn (`note_agents_own_size`), from its own agent.
                    self.set_agents_own_size(None);
                }
                if threshold_changed {
                    self.threshold_changed();
                }
                if fast_changed {
                    self.fast_mode_changed();
                }
                // A running turn keeps its process: the next turn retires it (`start_turn`), as a restart waits.
                if self.turn.is_none() && (turbo_changed || self.conn.as_ref().is_some_and(|c| c.turbo)) {
                    self.enforce_turn_turbo_boundary().await;
                }
                let mode_changed = mode_changed && !turbo_changed;
                if mode_changed {
                    self.mode_changed().await;
                }
                if memory_changed {
                    // Claude Code's notes come or go on the memory screen.
                    memory::screen_changed(&self.hub, &self.cfg.id);
                }
                // The running turn finishes first: it may be the bot changing its own model (`update_bot`).
                if restart && self.turn.is_some() {
                    self.restart_after_turn = true;
                } else if restart {
                    self.restart_agent().await;
                }
                self.settle_chain(&old).await;
                self.rebase_input();
                self.rebase_if_due(RebaseCause::Patch, done_tx).await;
            }
            Cmd::Shutdown => return false,
        }
        true
    }

    /// When each change from the bot as it ran (`self.cfg`, `old` as saved) to `cfg` reaches its session
    /// (`tools_change`): its tools (connectors, computer use, team management, Codync's memory, the project's linked
    /// servers) by the agent and its cache, then the settings the agent reads only as it starts (its own memory where
    /// it resumes, `own_memory`; Claude Code's session messaging; the size it compacts at, which one under Claude Code's
    /// minimum changes all the same), last.
    fn reconfigured_applies(
        &self,
        old: &crate::store::BotConfig,
        cfg: &crate::store::BotConfig,
        own_memory: bool,
    ) -> Vec<Apply> {
        let linked = |c: &crate::store::BotConfig| crate::agent::project_settings::linked(c).map(str::to_owned);
        let project = match (linked(&self.cfg), linked(cfg)) {
            (before, after) if before == after => ToolsChange::None,
            (None, Some(_)) => ToolsChange::Added,
            _ => ToolsChange::Removed,
        };
        let tools = [
            ToolsChange::of(&self.cfg.all_connectors(), &cfg.all_connectors()),
            ToolsChange::switched(self.cfg.computer, cfg.computer),
            ToolsChange::switched(self.cfg.manage_team, cfg.manage_team),
            // Codync's memory tools come or go with Codync's memory (`chat::memory::on`, of the bot as saved).
            ToolsChange::switched(memory::on(old), memory::on(&self.base)),
            project,
        ];
        let settings = own_memory
            || cfg.agent_messaging != self.cfg.agent_messaging
            || super::compaction::agent_compact_at(cfg) != super::compaction::agent_compact_at(&self.cfg);
        let mut applies: Vec<Apply> = tools.into_iter().map(|change| self.connectors_reach(change)).collect();
        applies.push(tools_change::setting(settings, self.can_rebase()));
        applies
    }

    /// Changes that waited for the rebase apply before the next turn once none can come to the session (*Compact
    /// while idle* turned off, in this edit or after the one that made them wait): a setting the agent reads as it
    /// starts, or a server set that differs from the one it opened with.
    async fn apply_stranded(&mut self) {
        if self.restart_before_turn || self.conn.is_none() || self.can_rebase() {
            return;
        }
        let servers = match self.session_id.clone() {
            Some(sid) if !self.tools_wait() => self.servers_changed(&sid).await,
            _ => false,
        };
        if self.settings_waiting || servers {
            self.restart_before_turn = true;
            self.settings_waiting = false;
            opened_servers::forget(&self.hub.store, &self.cfg.id);
        }
    }

    /// How a change to the bot's tools reaches its session (`tools_change`): by the agent it runs, and whether the
    /// session may go on with the tools it has (its cache may still be warm, and they wait: `tools_wait`; no session:
    /// nothing to keep).
    fn connectors_reach(&self, change: tools_change::Change) -> Apply {
        let warm = self.session_id.as_deref().is_some_and(|sid| !self.session_cold(sid));
        tools_change::reach(change, self.adapter().defers_mcp_tools(), warm && self.tools_wait())
    }

    /// A turbo process is a permission boundary: a turn may only reuse it while the bot's mode and this turn's
    /// ceiling still allow it, and it may only start a new one when the official CLI can carry the flag. A restricted
    /// process left by a ceiling turn is retired the same way once a turn may use Turbo again.
    pub(super) async fn enforce_turn_turbo_boundary(&mut self) {
        let current = self.conn.as_ref().is_some_and(|c| c.turbo);
        let wanted = super::modes::turbo_process_wanted(&self.cfg, &self.hub, current);
        let acp = self.conn.as_ref().filter(|c| c.turbo != wanted).map(|c| c.acp.clone());
        if let Some(acp) = acp {
            tracing::info!(bot = %self.cfg.id, current, wanted, "retiring an agent process across a Turbo boundary");
            self.forget_row();
            let sid = self.turn_session.clone().or_else(|| self.session_id.clone());
            if let Some(sid) = sid.as_deref() {
                self.close_reopenable(sid).await;
            }
            self.restart_before_turn = true;
            acp.kill().await;
            self.background_lost();
            self.conn = None;
        }
    }

    /// Queues `item`, and starts it right away when the bot is free.
    async fn enqueue(&mut self, item: Queued, done_tx: &mpsc::UnboundedSender<Done>) {
        self.queue.push_back(item);
        if self.turn.is_none() {
            self.next_in_queue(done_tx).await;
        }
    }

    pub(super) async fn stop(&mut self) {
        self.hub.end_turn(&self.cfg.id);
        // A thread whose task waits between turns for an answer (its card's, its chat's) has no turn to cancel.
        let waited = self.turn.is_none()
            && self.cfg.is_thread()
            && (self.open_card.is_some() || rounds::waits(&self.hub, &self.cfg.id));
        // Stop means "stop everything": the question the bot left open goes too.
        self.expire_open_card(crate::chat::decision::Expiry::Stopped);
        if let Err(error) = self.hub.routines.drop_queued_follow_ups(&self.hub, &self.cfg.id) {
            tracing::error!(error = format!("{error:#}"), "couldn't drop queued follow-ups");
        }
        // Queued messages are dropped too: Stop means "stop everything".
        for queued in std::mem::take(&mut self.queue) {
            match queued {
                Queued::WorkflowStep(step) => {
                    self.hub.workflows.finish(&self.hub, &step, None, None, true);
                }
                // What came of the bot's talks and work is news the user still wants.
                Queued::Records => self.queue.push_back(queued),
                Queued::User { entry_id, .. } => {
                    if let Some(message) = self.hub.store.entry(&entry_id) {
                        self.cancel_waiting(message);
                    }
                }
                _ => {}
            }
        }
        self.cancel_turn().await;
        // A thread whose task waited for a sign-in has no turn to cancel: it no longer needs the user, and its box is
        // looked over again (its task stopped or gave way, so the thread ends).
        if waited
            || (self.turn.is_none()
                && self.cfg.is_thread()
                && self.hub.runtime(&self.id()).status == BotStatus::NeedsYou)
        {
            self.hub.set_runtime(&self.id(), |r| {
                r.status = BotStatus::Idle;
                r.activity.clear();
            });
            self.turn_over(Outcome::Stopped);
        }
        // Nor does one whose task waits on what its agent runs in the background: that stops with its agent.
        if self.turn.is_none() && self.cfg.is_thread() && self.runs_in_background() {
            self.hub.set_runtime(&self.id(), |r| r.background.clear());
            self.kill_agent().await;
            self.turn_over(Outcome::Stopped);
        }
    }

    /// Cancels the user's messages up to `seen` that the chat shows as queued while this actor doesn't have them yet
    /// (`chat::messages` saves a message, then hands it over): Stop came in between, and they would run after it.
    fn stop_on_the_way(&self, seen: i64) {
        for message in self.hub.store.queued_until(&self.cfg.id, seen) {
            self.cancel_waiting(message);
            crate::analytics::stop_crossed_message(&self.hub, &self.cfg.backend);
        }
    }

    async fn stop_workflow(&mut self, step_id: &str) {
        self.queue.retain(|queued| !matches!(queued, Queued::WorkflowStep(id) if id == step_id));
        if self.active_workflow.as_deref() == Some(step_id) {
            self.cancel_turn().await;
        } else {
            self.hub.workflows.finish(&self.hub, step_id, None, None, true);
        }
    }

    /// Stops the running turn only (queued ones stay), or the compaction that runs in place while none does.
    pub(super) async fn cancel_turn(&mut self) {
        if self.turn.is_none() {
            return self.stop_in_place().await;
        }
        self.stop_requested = true;
        // A host that dies from here neither resumes the turn nor takes its agent over: what the user stopped stays
        // stopped. Both are written before the stop goes out.
        self.set_inflight(false);
        self.keep_row().await;
        self.expire_decisions(crate::chat::decision::Expiry::Stopped);
        self.cancel_deadline.get_or_insert_with(|| Instant::now() + CANCEL_GRACE);
        self.files.cancel();
        let ids: Vec<String> = self.perms.keys().cloned().collect();
        for id in ids {
            self.answer_permission(&id, None).await;
        }
        self.expire_network_cards();
        crate::actions::turn_stopped(&self.hub, &self.cfg.id);
        self.action_cards.clear();
        if let (Some(c), Some(sid)) = (&self.conn, &self.turn_session) {
            let _ = c.acp.session(sid).cancel().await;
            let unspoken = self.agent_text.is_empty() && self.tools.is_empty() && matches!(self.seg, Seg::None);
            if unspoken
                && c.sessions.answers_early_stops_late()
                && let (Some(id), Some(sent)) = (self.prompt_id, self.prompt_sent)
            {
                let (session, cwd) = (sid.clone(), self.cfg.cwd.clone());
                c.acp.end_late_stop(StoppedPrompt { id, session, cwd, sent });
            }
            // A compaction no cancel reaches ends with its agent, whose session then reopens as it was. Beside work the
            // agent runs, which would end too, it has the time any turn has to end by itself.
            if self.prompt_id.is_some_and(|id| c.acp.compacts_on(id)) && !background_work(&c.acp).await {
                self.kill_agent().await;
            }
        }
    }

    /// A new agent, model, command, folder or memory: the agent starts again with a fresh context.
    pub(super) async fn restart_agent(&mut self) {
        self.files.cancel();
        self.kill_agent().await;
        for slot in self.run_slots() {
            self.set_session(Some(&slot), None);
        }
        self.forget_session();
    }

    pub(super) async fn next_in_queue(&mut self, done_tx: &mpsc::UnboundedSender<Done>) {
        // Everything waits for a compaction in place, which goes on in the session it would run in.
        if self.in_place.is_some() {
            return;
        }
        // A rewind stopped the turn that just ended: it goes first, and takes what waited after its message.
        self.finish_rewind().await;
        // Before the next round's first turn, which may wait here already.
        self.end_round().await;
        if self.turn.is_none() && std::mem::take(&mut self.restart_after_turn) {
            self.restart_agent().await;
        }
        let main = Lane::main(&self.cfg.id);
        while self.turn.is_none() && self.in_place.is_none() && !self.queue.is_empty() {
            // What the rest of the queue works on is the user's, or this computer's own: only what came back to
            // a page or a thread and restricted messages carry a ceiling. Don't retire a process here before the item's
            // own access is known (a restricted Group or thread sets it below).
            self.turn_carried = None;
            self.own_row = false;
            self.turn_hops = 0;
            self.hold_turn();
            // A turn that comes back to the chat waits for a rebase that is due. The user's own `/compact` is that rebase,
            // and a call's opening doesn't wait: someone is on the line.
            let returns = match self.queue.front() {
                Some(Queued::User { lane, text, .. }) if *lane == main && !self.is_compact(text) => {
                    Some(RebaseCause::Message)
                }
                Some(Queued::FollowUp(_)) => Some(RebaseCause::NextTurn),
                // A thread's end may also free the bot's own chat for it.
                Some(Queued::Records) => Some(RebaseCause::ThreadEnd),
                _ => None,
            };
            if let Some(cause) = returns
                && self.check_rebase(cause).await
            {
                continue;
            }
            match self.queue.front() {
                Some(Queued::WorkflowStep(_)) => {
                    let Some(Queued::WorkflowStep(id)) = self.queue.pop_front() else {
                        unreachable!("front is a workflow step")
                    };
                    self.active_workflow = Some(id.clone());
                    match crate::workflows::agent_begin(&self.hub, &id) {
                        Ok(Some(prepared)) => {
                            self.routine_deadline = Some(Instant::now() + prepared.timeout);
                            let result = self.start_turn(prepared.lane, &[], &prepared.prompt, false, done_tx).await;
                            if let Err(error) = result {
                                self.start_error(error, done_tx).await;
                            }
                            // Still the step's turn, on the bot's own agent or the next in its list.
                            if self.active_workflow.is_some()
                                && let Err(error) = crate::workflows::agent_mark_started(&self.hub, &id)
                            {
                                tracing::warn!(error = format!("{error:#}"), "couldn't mark a workflow step started");
                            }
                        }
                        Ok(None) => self.active_workflow = None,
                        Err(error) => self.settle_step(None, Some(&format!("{error:#}")), false),
                    }
                    continue;
                }
                Some(Queued::Records) => {
                    self.queue.pop_front();
                    // Another turn read them: what is left can wait.
                    let taken = crate::chat::team::conclusion::take(&self.hub, &self.cfg.id);
                    let Some(taken) = taken.filter(|taken| taken.wakes) else { continue };
                    self.host_turn = Some(HostTurn::Records { work: taken.work });
                    self.turn_hops = taken.hops;
                    let prompt = crate::chat::team::conclusion::woken();
                    if let Err(e) = self.start_turn(main.clone(), &[], &prompt, false, done_tx).await {
                        self.start_error(e, done_tx).await;
                    }
                    continue;
                }
                Some(Queued::Prompt { .. }) => {
                    let Some(Queued::Prompt { text, call }) = self.queue.pop_front() else {
                        unreachable!("front is a prompt")
                    };
                    self.host_turn = Some(HostTurn::Opening);
                    self.prompt_call = call;
                    if let Err(e) = self.start_turn(main.clone(), &[], &text, false, done_tx).await {
                        self.start_error(e, done_tx).await;
                    }
                    continue;
                }
                Some(Queued::FollowUp(_)) => {
                    let Some(Queued::FollowUp(id)) = self.queue.pop_front() else {
                        unreachable!("front is a follow-up")
                    };
                    match self.hub.routines.begin_follow_up(&self.hub, &self.cfg.id, &id) {
                        Ok(Some(begun)) => {
                            self.host_turn = Some(HostTurn::FollowUp);
                            self.hub.routines.resume_follow_up(&self.cfg.id, begun.chain);
                            self.turn_hops = begun.hops;
                            if let Err(e) = self.start_turn(main.clone(), &[], &begun.prompt, false, done_tx).await {
                                self.start_error(e, done_tx).await;
                            }
                        }
                        // Cancelled while it waited for its turn.
                        Ok(None) => {}
                        Err(error) => {
                            tracing::error!(bot = %self.cfg.id, error = format!("{error:#}"), "couldn't begin a follow-up");
                        }
                    }
                    continue;
                }
                Some(Queued::Group(_)) => {
                    let Some(Queued::Group(mut turn)) = self.queue.pop_front() else {
                        unreachable!("front is a group turn")
                    };
                    match self.prepare_group(&mut turn) {
                        Ok(true) => {}
                        // Nothing is left of what it was for.
                        Ok(false) => {
                            let _ = turn.reply.send(Ok(None));
                            continue;
                        }
                        Err(error) => {
                            tracing::warn!(bot = self.cfg.id, error = format!("{error:#}"), "group turn dropped");
                            self.active_group = Some(*turn);
                            self.complete_group(Err(error), false);
                            continue;
                        }
                    }
                    let (lane, prompt, kind) = (turn.lane.clone(), turn.prompt.clone(), turn.asked.kind);
                    let resumed = turn.page.is_cut_off();
                    // What it brings (a reply from a stricter side) or reads there (`group::held_at`) holds the turn.
                    self.active_group = Some(*turn);
                    self.hold_turn();
                    self.side_turn_began(if kind == TurnKind::Room { "user" } else { "message" });
                    if let Err(e) = self.start_turn(lane, &[], &prompt, resumed, done_tx).await {
                        self.start_error(e, done_tx).await;
                    }
                    continue;
                }
                Some(Queued::Rebase(_)) => {
                    let Some(Queued::Rebase(rebase)) = self.queue.pop_front() else {
                        unreachable!("front is a rebase")
                    };
                    self.start_rebase(rebase, done_tx).await;
                    continue;
                }
                _ => {}
            }
            // Messages sent while the agent worked go out together as its next turn
            // without crossing a bot request or reply, another lane, or a different message level: each gets its own
            // turn so a user's waiting message and an outside app's never open one turn together.
            let Some(Queued::User { lane, entry_id, .. }) = self.queue.front() else { continue };
            let lane = lane.clone();
            let typed =
                |id: &str| self.cfg.in_box() && self.hub.store.entry(id).is_some_and(|e| work::direct_input(&e.data));
            let first_typed = typed(entry_id);
            let first_hold = self.entries_hold(std::slice::from_ref(entry_id));
            let mut batch = Vec::new();
            while let Some(Queued::User { lane: l, entry_id: next_id, .. }) = self.queue.front()
                && *l == lane
                && typed(next_id) == first_typed
                && self.entries_hold(std::slice::from_ref(next_id)) == first_hold
            {
                if let Some(Queued::User { entry_id, text, .. }) = self.queue.pop_front() {
                    batch.push((entry_id, text));
                }
            }
            let ids: Vec<String> = batch.iter().map(|(id, _)| id.clone()).collect();
            let text = batch.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("\n\n");
            // A handoff waiting in the chat starts a new conversation with this message, as does one already taken
            // for a turn that couldn't start.
            if lane == main {
                self.handoff = self.take_handoff().or_else(|| self.handoff.take());
            }
            let manual = if lane == main && batch.len() == 1 { self.manual_rebase(&text).await } else { None };
            let text = manual.unwrap_or(text);
            if let Err(e) = self.start_turn(lane, &ids, &text, false, done_tx).await {
                self.start_error(e, done_tx).await;
            }
        }
    }

    pub(super) fn start_failed(&mut self, e: &anyhow::Error) {
        // A rebase's compaction that never started (the threshold's, or the user's `/compact`) ran nothing to finish.
        self.rebase_dropped();
        if self.turn.is_some() {
            self.report_turn(false, Some(e), "start_failed");
        }
        self.complete_group(Err(anyhow!("couldn't start: {e:#}")), false);
        let asked = self.note_routine_setup(e);
        if !self.invite_folder_trust(e) && (asked || !self.invite_sign_in(e)) {
            // `{:#}` keeps the reason ("starting `npx …`: EACCES"), not just "agent process exited".
            self.failure_notice(e, &format!("Couldn't start the agent: {e:#}"), "start_failed");
        }
        self.settle_step(None, Some(&format!("{e:#}")), false);
        let cant_hold = self.cfg.is_thread()
            && self.hub.ceilings.held(&self.cfg.id).is_from_message()
            && crate::agent::fallback::reason::of(e) == Some(crate::agent::fallback::Reason::ModeMissing);
        let goes_on = if cant_hold {
            let entries = std::mem::take(&mut self.turn_all_entries);
            let idle = self.queue.is_empty()
                && !self.runs_in_background()
                && self.open_card.is_none()
                && !rounds::waits(&self.hub, &self.cfg.id);
            work::asks::cant_hold(&self.hub, &self.cfg, &entries, idle);
            None
        } else {
            self.end_task(|| Outcome::start_failed(e))
        };
        self.forget_tried();
        // What the chain carried in (a recap, a takeover) was this turn's; the user's handoff waits for the next.
        self.relay.carried = None;
        self.turn = None;
        self.turn_carried = None;
        self.end_host_turn(false);
        memory::turns::drop_turn(&self.cfg.id);
        self.set_inflight(false);
        let needs = self.needs_after(goes_on.as_ref());
        self.hub.set_runtime(&self.id(), |r| {
            r.status = if needs.is_some() {
                BotStatus::NeedsYou
            } else if cant_hold {
                BotStatus::Idle
            } else {
                BotStatus::Failed
            };
            r.activity = needs.unwrap_or_else(|| if cant_hold { String::new() } else { "Couldn't start".into() });
            r.started_at = None;
            r.lane = None;
            r.message = None;
            r.session = None;
        });
        self.wait_for_sign_in(goes_on.as_ref());
        self.wait_for_folder_trust(goes_on.as_ref());
        self.hub.end_turn(&self.cfg.id);
    }

    /// The turn is over: whether it `read` what it had of its records, or leaves that to the next one. Answers what the
    /// host started it as, for the turn's end to act on.
    pub(super) fn end_host_turn(&mut self, read: bool) -> Option<HostTurn> {
        let ended = self.host_turn.take();
        if ended == Some(HostTurn::FollowUp) {
            self.hub.routines.end_follow_up(&self.cfg.id);
        }
        self.records.clear();
        crate::chat::team::conclusion::read_over(&self.hub, &self.cfg.id, read);
        ended
    }

    /// The turn is over, however it ended (or never began): a thread's task says how and its bot gets the report;
    /// the tasks a bot added in the turn may start. Whether the thread's task goes on with what the turn left running
    /// instead, which then stays as it is ([`work::finished`]).
    pub(super) fn turn_over(&mut self, outcome: Outcome) -> bool {
        self.hub.mark_turn_ended(&self.cfg.id);
        if !self.cfg.is_thread() {
            work::turn_over(&self.hub, &self.cfg.id, matches!(outcome, Outcome::Stopped));
            return false;
        }
        let goes_on = work::finished(&self.hub, &self.cfg, outcome);
        if !goes_on {
            // Its task's next round begins from what runs then.
            self.detached_before = None;
        }
        goes_on
    }

    /// Readies `turn` as it starts: what its side reads there, in a new session when this one is from an earlier round. False when nothing is left of what it was for.
    fn prepare_group(&mut self, turn: &mut GroupTurn) -> Result<bool> {
        match rounds::ready(&self.hub, turn, self.side(), self.session_id.is_some())? {
            rounds::Ready::Over => return Ok(false),
            rounds::Ready::Runs { afresh: true } => self.start_afresh(),
            rounds::Ready::Runs { afresh: false } => {}
        }
        self.round = Some(turn.page.round());
        Ok(true)
    }

    /// The running turn in a room or on a page is over, as `result` says: its page takes note first (`rounds::ended`),
    /// then whoever handed it over hears so. `left`: its agent still runs something it will say more of.
    pub(super) fn complete_group(&mut self, result: Result<Option<String>>, left: bool) {
        let Some(turn) = self.active_group.take() else { return };
        self.hub.mark_turn_ended(&self.cfg.id);
        rounds::ended(&self.hub, self.side(), &turn, &result, left);
        let _ = turn.reply.send(result);
    }

    /// Grok Bot's upgrade resume: the previous host process stopped mid-turn, so
    /// the agent is told, in the same session, to finish without redoing steps.
    pub(super) async fn resume_interrupted(&mut self, lane: Lane, done_tx: &mpsc::UnboundedSender<Done>) {
        let inflight = Inflight::load(&self.hub.store, &self.cfg.id).map(|turn| turn.under_row_now(&self.hub.store));
        let follow_up = inflight.and_then(|turn| turn.follow_up);
        let hold = inflight.and_then(|turn| turn.hold);
        self.set_inflight(false);
        self.resume_chain(inflight.map_or(0, |turn| turn.hops));
        if self.session_id.is_none() {
            // Its next turn reads what this one had of its records.
            crate::chat::team::conclusion::read_over(&self.hub, &self.cfg.id, false);
            self.turn_over(Outcome::Failed(Failure::Restart, work::CUT_OFF.into()));
            return;
        }
        self.turn_carried = hold;
        self.own_row = inflight.is_some_and(|turn| turn.own_row);
        let prompt = if let Some(chain) = follow_up {
            // Still the follow-up's turn: a `(pass)` stays silent and alerts no one, and a follow-up it sets
            // continues the chain it was in.
            self.host_turn = Some(HostTurn::FollowUp);
            self.hub.routines.resume_follow_up(&self.cfg.id, chain);
            prompt::note(
                NoteKind::Restart,
                &format!(
                    // interface-text-ok: the agent reads it
                    "{RESUME_PROMPT} This is still the follow-up you set for yourself. If there is nothing worth telling the user yet, return exactly (pass)."
                ),
            )
        } else {
            prompt::note(NoteKind::Restart, RESUME_PROMPT)
        };
        let cut_off = self.kept_turn();
        match self.start_turn(lane.clone(), &[], &prompt, true, done_tx).await {
            // Still the cut-off turn's messages: it moves on as it would have.
            Ok(()) if self.turn.is_some() => self.relay_restored(&lane, cut_off),
            Ok(()) => {}
            // It couldn't start: the cut-off turn is restored all the same, so the chain can still move it on.
            Err(e) => {
                self.relay_restored(&lane, cut_off);
                self.start_error(e, done_tx).await;
            }
        }
    }

    /// The turn that was cut off, or is taken over, goes on as far into its chain as its row says, and a thread's work
    /// with it.
    pub(super) fn resume_chain(&mut self, hops: u8) {
        self.turn_hops = hops;
        work::thread_turn_resumes(&self.hub, &self.cfg, hops);
    }

    /// Whether a host restart resumes the turn starting now. A side's turn on a page isn't: its round takes that
    /// up (`chat::rounds::restore`). Nor is a call's
    /// opening (the call is over). A turn on its records is, and so is a follow-up, which is gone from the list by now. A held
    /// turn is resumed held (`Inflight::hold`), words from elsewhere included. Nor is a workflow step: its run doesn't
    /// outlive the host.
    pub(super) fn resumes(&self) -> bool {
        self.active_group.is_none() && self.host_turn.is_none_or(HostTurn::resumed) && self.active_workflow.is_none()
    }

    /// Marks a turn in the bot's own chat as running across host restarts (see [`Self::resume_interrupted`]); a
    /// follow-up's turn is marked as one, with its place in its chain, and a held turn keeps its hold.
    pub(super) fn set_inflight(&self, on: bool) {
        if let Err(error) = self.hub.store.update_entries_kv(&[], &[], &[], &[self.inflight_row(on)]) {
            tracing::warn!(bot = %self.cfg.id, error = format!("{error:#}"), "couldn't record the running turn");
        }
    }

    /// The row [`Self::set_inflight`] saves, for a write that saves it with others.
    pub(super) fn inflight_row(&self, on: bool) -> crate::store::Put {
        let turn = on.then(|| {
            let follow_up = (self.host_turn == Some(HostTurn::FollowUp))
                .then(|| self.hub.routines.follow_up_chain(&self.cfg.id).unwrap_or(0));
            let held = self.hub.ceilings.held(&self.cfg.id);
            let hold = held.access().is_ceiling().then_some(held);
            let hops = crate::chat::team::limit::hops(&self.hub, &self.cfg.id);
            Inflight { started: now_ms(), follow_up, hold, own_row: self.own_row, hops }
        });
        Inflight::put(&self.cfg.id, turn)
    }
}
