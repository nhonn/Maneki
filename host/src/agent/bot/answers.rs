//! The user's answer to a `request_decision` card, on its way to the agent. It is a message like any other, pressed
//! (`from: decision`) or typed, which names its card (`decisionId`). A turn that already runs is handed it at once
//! (`steer`) and never stops for it: where that turn can't take it, it goes first in line and its card says that it waits
//! (`answerWaits`), since an answer pressed there shows nowhere else. A card reads answered only while its asker has the
//! answer or is going to: one the user takes back asks again, one a Stop drops expires.

use super::steer::Otherwise;
use super::{Actor, Queued};
use crate::analytics;
use crate::chat::decision::{self, ANSWER_WAITS, AnswerWait, Expiry};
use crate::store::{Entry, now_ms};

impl Actor {
    /// `Cmd::Send`, once message `entry_id` is in the queue: an answer that found a turn running goes to that turn.
    pub(super) async fn hand_answer_over(&mut self, entry_id: String) {
        if self.queued_at(&entry_id).is_some() && self.is_answer(&entry_id) {
            self.steer(entry_id, Otherwise::Wait).await;
        }
    }

    /// Whether message `entry_id` is the answer of a card that reads answered.
    pub(super) fn is_answer(&self, entry_id: &str) -> bool {
        let store = &self.hub.store;
        store.entry(entry_id).is_some_and(|e| decision::answered_card(store, &e.data).is_some())
    }

    /// Message `entry_id`, if it is an answer, waits for a turn of its own (`why`): its card says so.
    pub(super) fn answer_waits(&self, entry_id: &str, why: AnswerWait) {
        if let Some(answer) = self.hub.store.entry(entry_id) {
            decision::answer_waits(&self.hub, &answer.data, Some(why));
        }
    }

    /// The running turn is over: an answer still in line behind it is with its agent to decide on, or its card says why
    /// it waits. One with neither was never handed to that turn (`missed`), which should stay at zero.
    pub(super) fn mark_missed_answers(&self) {
        // An answer the agent turned down just as its turn ended waits behind a due compaction, its card saying nothing.
        if self.compacting.is_some() {
            return;
        }
        for queued in &self.queue {
            if let Queued::User { entry_id, .. } = queued
                && !self.steers_in_flight.contains_key(entry_id)
                && let Some(answer) = self.hub.store.entry(entry_id)
                && let Some(card) = decision::answered_card(&self.hub.store, &answer.data)
                && card.data[ANSWER_WAITS].is_null()
            {
                decision::answer_waits(&self.hub, &answer.data, Some(AnswerWait::Missed));
            }
        }
    }

    /// The agent has message `e`: if it is an answer, its card no longer says that it waits.
    pub(super) fn answer_heard(&self, e: &Entry) {
        let Some(why) = decision::answer_waits(&self.hub, &e.data, None) else { return };
        let seconds = (now_ms() - e.created_at) / 1000;
        analytics::decision_answer_waited(&self.hub, &self.cfg.backend, self.cfg.chat_kind(), why, seconds);
    }

    /// The user took message `e` back before the agent had it (Remove, Edit, a rewind to before it). If it is an answer,
    /// its card is open again, unless another question took its place meanwhile: one card waits at a time.
    pub(super) fn answer_taken_back(&mut self, e: &Entry) {
        if self.open_card.is_some() || !self.asked.is_empty() {
            decision::unanswered(&self.hub, e, Expiry::AskedAgain);
        } else if let Some(card) = decision::ask_again(&self.hub, e) {
            self.open_again(card);
        }
    }
}
