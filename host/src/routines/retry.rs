//! Trying failed runs again. A run that failed before its agent used a tool that may change
//! something (a rate limit, an agent that didn't start, a session it couldn't reload) has done
//! nothing yet, so it runs again 1, 5 and 15 minutes later. One that acted may have done part of
//! its work (sent the mail, then failed), and one that hit its time limit could hold the bot that
//! long again: only the user retries those, from the failure notice.
use super::{
    Context, Hub, Refused, Result, Routines, Run, State, Status, Value, bail, busy, json, may_run, new_run, notice_id,
    result_notice_id,
};

/// Seconds before each automatic retry; a run that fails after the last one waits for the user.
const DELAYS: [i64; 3] = [60, 300, 900];

/// Whether run `id` used a tool that may have changed something. A run that never began didn't;
/// one whose check fails counts as acted. `thread`: the thread that worked it in the box, whose one turn is the run
/// (a run in the chat is the turn its line took).
pub fn acted(hub: &Hub, id: &str, thread: Option<&str>) -> bool {
    let turn = match thread {
        Some(thread) => Some((thread.to_owned(), hub.store.max_turn(thread))),
        None => hub.store.entry(&notice_id(id)).map(|notice| (notice.bot_id, notice.turn)),
    };
    let Some((chat, turn)) = turn else { return false };
    hub.store.acted_in_turn(&chat, turn).unwrap_or_else(|error| {
        tracing::warn!(run = id, error = format!("{error:#}"), "couldn't check what a failed run did; not retrying it");
        true
    })
}

/// What follows the run at `failed`, which just failed: a retry queued for later when running it
/// again is `safe`, or the run kept for the user to retry. Returns the earlier failures that no
/// longer offer a retry.
pub fn after_failure(s: &mut State, failed: usize, safe: bool, now: i64) -> Vec<String> {
    let run = &s.runs[failed];
    let Some(routine) = s.routines.iter().find(|r| r.id == run.routine_id && !r.deleted) else {
        return Vec::new();
    };
    if let Some(delay) = DELAYS.get(run.attempt as usize).filter(|_| safe && may_run(routine, &run.event)) {
        let attempt = run.attempt + 1;
        // A scheduled fire already queued does the same work: it is the retry (as in `schedule_due`).
        let scheduled = run.event["source"] == "schedule";
        let wake = s.runs.iter().position(|r| {
            scheduled && r.routine_id == routine.id && r.status == Status::Pending && r.event == run.event
        });
        let at = if let Some(wake) = wake {
            s.runs[wake].attempt = attempt;
            s.runs[wake].not_before.unwrap_or(now)
        } else {
            let mut next = new_run(routine, run.event.clone(), None);
            next.attempt = attempt;
            next.not_before = Some(now + delay * 1000);
            s.runs.push(next);
            now + delay * 1000
        };
        s.runs[failed].retry_at = Some(at);
        return Vec::new();
    }
    // Only a routine's latest failure keeps its event, so failed webhook payloads can't pile up.
    let routine_id = routine.id.clone();
    let withdrawn = forget(s, |r| r.routine_id == routine_id);
    s.runs[failed].retryable = true;
    withdrawn
}

/// Takes the retry off the failed runs `matches` picks, dropping the events they kept; returns their ids.
pub fn forget(s: &mut State, matches: impl Fn(&Run) -> bool) -> Vec<String> {
    let mut forgotten = Vec::new();
    for r in s.runs.iter_mut().filter(|r| r.retryable && matches(r)) {
        r.retryable = false;
        r.event = Value::Null;
        forgotten.push(r.id.clone());
    }
    forgotten
}

/// The note on a failure that is tried again automatically, `wait_ms` after it failed.
pub fn retry_note(wait_ms: i64) -> String {
    match (wait_ms + 30_000) / 60_000 {
        ..=0 => "Trying again now.".into(),
        1 => "Trying again in 1 minute.".into(),
        minutes => format!("Trying again in {minutes} minutes."),
    }
}

/// Takes the retry button off these runs' failure notices.
pub fn withdraw(hub: &Hub, runs: &[String]) {
    for id in runs {
        let notice = result_notice_id(id);
        if let Some(mut e) = hub.store.entry(&notice).filter(|e| e.data["retry"] == true) {
            e.data["retry"] = false.into();
            hub.set_entry(&notice, &e.data);
        }
    }
}

impl Routines {
    /// `retryRoutineRun`: does a failed run's work again, with the event it had.
    pub fn retry(&self, hub: &Hub, bot: &str, run_id: &str) -> Result<Value> {
        let cap = super::queue_cap(&hub.store, bot);
        let run = self.change(&hub.store, |s| {
            let old = s
                .runs
                .iter()
                .position(|r| r.id == run_id && r.bot_id == bot && r.retryable)
                .context("this run can't be retried anymore")?;
            let routine = s
                .routines
                .iter()
                .find(|r| r.id == s.runs[old].routine_id && !r.deleted)
                .context("routine not found")?;
            if !may_run(routine, &s.runs[old].event) {
                bail!(Refused::Paused);
            }
            if busy(s, &routine.id, cap) {
                bail!(Refused::Busy);
            }
            let run = new_run(routine, std::mem::take(&mut s.runs[old].event), None);
            s.runs[old].retryable = false;
            s.runs.push(run.clone());
            Ok(run)
        })?;
        withdraw(hub, &[run_id.to_owned()]);
        Ok(json!({"run": run}))
    }
}
