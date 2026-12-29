//! The durable outbox of runs that ended. A run's outcome is saved before it is told, so telling it is tried again on
//! its own, across restarts too, without running the work again. Each run is told by itself: one that can't be yet
//! never holds up the others.
use super::{EntryKind, Hub, Lane, LockExt, Result, Routines, Run, Status, Store, json, retry, setup};
use crate::agent::bot::NoticeStyle;
use crate::remote::push::{AlertKind, AlertSource, Words};
use std::{collections::HashSet, sync::Mutex};

/// The runs whose last try at telling their outcome failed: tried every second, but logged and counted once.
pub(super) type Failing = Mutex<HashSet<String>>;

/// How a run that ended is told to the user.
enum Outcome {
    /// Its reply is already in the chat and only alerts.
    Replied(String),
    /// A notice in the chat, which alerts when it needs the user.
    Notice { text: String, style: NoticeStyle, alert: Option<AlertKind> },
    /// Its chat already says it.
    Silent,
}

impl Outcome {
    fn of(run: &Run) -> Self {
        if let Some(text) = &run.result {
            return Self::Replied(text.clone());
        }
        // Told once, as its routine starts waiting. A delivery that failed the same way afterwards took the retry off
        // the earlier one, so it gets a quiet notice carrying its own; a fire let through to look again says nothing
        // more.
        if let Some(need) = run.setup.as_ref().filter(|_| run.status != Status::Succeeded) {
            return if run.left_waiting {
                let alert = Some(AlertKind::NeedsInput);
                Self::Notice { text: setup::notice(need), style: NoticeStyle::Error, alert }
            } else if run.retryable {
                Self::Notice { text: setup::waiting_notice(need), style: NoticeStyle::Info, alert: None }
            } else {
                Self::Silent
            };
        }
        let failure = match run.detail.as_deref() {
            Some(detail) => format!("Routine could not finish: {detail}"),
            None => "Routine could not finish. Look at its run history.".to_owned(),
        };
        match run.retry_at {
            Some(at) => {
                let note = retry::retry_note(at - run.finished_at.unwrap_or(at));
                Self::Notice { text: format!("{failure}\n{note}"), style: NoticeStyle::Info, alert: None }
            }
            None => Self::Notice { text: failure, style: NoticeStyle::Error, alert: Some(AlertKind::Failed) },
        }
    }
}

/// Nothing is left to tell of `run`.
pub(super) fn settle(run: &mut Run) {
    run.report_pending = false;
    run.result = None;
}

impl Routines {
    /// Tells the outcome of every run that still has one to tell. One that fails is tried again at the next call.
    pub(super) fn publish(&self, hub: &Hub) {
        let pending: Vec<_> = self.state.locked().runs.iter().filter(|r| r.report_pending).cloned().collect();
        let mut failing = HashSet::new();
        for run in pending {
            let Err(error) = self.report(hub, &run) else { continue };
            if !self.failing.locked().contains(&run.id) {
                tracing::error!(run = run.id, error = format!("{error:#}"), "couldn't report a run yet; trying again");
                capture_failure(hub, crate::analytics::errors::cause(&error));
            }
            failing.insert(run.id);
        }
        *self.failing.locked() = failing;
    }

    /// The notice's stable ID deduplicates a crash after `SQLite` inserted it but before the run is settled.
    fn report(&self, hub: &Hub, run: &Run) -> Result<()> {
        if hub.store.bot(&run.bot_id)?.is_none_or(|b| b.deleted) {
            self.settle_run(&hub.store, &run.id)?;
            left_for_a_deleted_chat(hub);
            return Ok(());
        }
        let alert = match Outcome::of(run) {
            Outcome::Replied(text) => Some((text, AlertKind::Done, false)),
            Outcome::Notice { text, style, alert } => {
                let data = json!({"text": text, "style": style, "routineId": run.routine_id, "runId": run.id,
                    "retry": run.retryable});
                let id = super::result_notice_id(&run.id);
                let (_, added) = hub.add_entry_once(&id, &Lane::main(&run.bot_id), EntryKind::Notice, 0, &data)?;
                alert.filter(|_| added).map(|kind| (text, kind, true))
            }
            Outcome::Silent => None,
        };
        self.settle_run(&hub.store, &run.id)?;
        // The chat may have been muted or deleted while the notice and the acknowledgement were written.
        if let Some((text, kind, ours)) = alert
            && let Some(bot) = hub.store.bot(&run.bot_id)?.filter(|b| !b.deleted).map(|b| b.config)
        {
            let (name, text) = (Words::Theirs(&bot.name), Words::of(&text, ours));
            crate::remote::push::notify(hub, &bot, None, name, text, kind, AlertSource::Routine, None);
        }
        Ok(())
    }

    fn settle_run(&self, store: &Store, id: &str) -> Result<()> {
        self.change(store, |s| {
            if let Some(run) = s.runs.iter_mut().find(|r| r.id == id) {
                settle(run);
            }
            Ok(())
        })
    }
}

/// A run was found still to be told in a chat that is gone: deleting the chat should have settled it.
pub fn left_for_a_deleted_chat(hub: &Hub) {
    capture_failure(hub, "chat_deleted");
}

fn capture_failure(hub: &Hub, error: &'static str) {
    let p = json!({"error": error});
    let event = crate::analytics::Event::RoutineReportFailed;
    crate::analytics::capture(hub, event, p.as_object().cloned().unwrap_or_default());
}
