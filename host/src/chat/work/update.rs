//! New words for work that exists (`update_task`, and `thread_update` for an outside party's own threads): the one way,
//! beside what the user types in it, that a thread's work changes. What they do depends on the task alone
//! ([`Updated`]). Whoever asked for them is brought the round's report as whoever handed the work out is
//! (`Task::asked_from`).

use super::external::{Asked, StartedBy, Target};
use super::later::{By, note, note_waiting, note_waiting_of};
use super::tasks::{self, AskedFrom, Kind, Party, ReplyTo, Status, Task, TaskChat};
use super::tell::{followed_by, passed_on};
use super::thread::{self, Author, Refused, bots_own, post_to, take_up, thread_of};
use crate::agent::bot::Cmd;
use crate::analytics::{self, Event};
use crate::chat::group::chats;
use crate::chat::rounds;
use crate::chat::team::{conclusion, conversation};
use crate::hub::Hub;
use crate::store::rounds::{Question, Via};
use crate::store::{BotConfig, now_ms};
use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

/// What words did for the task they came to: `work_updated`'s `state`.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub(super) enum Updated {
    /// It hadn't started, or was stopped before it did: they are part of what its thread is told as it does.
    Waiting,
    /// Its thread reads them at its next step, in the session it works in.
    Working,
    /// It had ended: its thread takes the work up again once there is room, in the session that did it, and reports
    /// again.
    Ended,
}

/// Words from `chat`, one of `owner`'s chats, for one of its tasks.
pub(super) struct Update<'a> {
    pub chat: &'a str,
    pub text: &'a str,
    /// Where the turn that calls it is, and the question it answers.
    pub from: AskedFrom,
    /// The user had it said there: the rounds without them count from here.
    pub by_user: bool,
}

/// Gives `owner`'s task `id` the words `update`. Answers the task they went to, which is the one that followed it when
/// that has its thread now, and what they did.
pub(super) fn update(hub: &Arc<Hub>, owner: &BotConfig, id: &str, update: &Update) -> Result<(Task, Updated)> {
    let bot = owner.id.as_str();
    let id = &out_of_archive(hub, owner, id, update)?;
    // What came home of the thread's talks goes first: the words may rest on it.
    if let Some(thread) = tasks::thread_of_task(&hub.store, bot, id) {
        conclusion::before_words(hub, &thread);
    }
    // Whether it had ended, and waits for a seat again.
    let (mut again, mut waits_on_itself) = (false, false);
    let (task, updated, steer) = tasks::change(hub, bot, |tasks| {
        let last = tasks::last(tasks);
        let named = tasks::find(tasks, id)?.clone();
        may_change(&named)?;
        let next = followed_by(tasks, &named);
        let now = next.unwrap_or_else(|| id.clone());
        waits_on_itself = keeps_waiting(hub, tasks, &now, update.from.question.as_deref());
        // Only waiting for an answer, with its place taken since: it is given the words as it goes on, once one is free.
        super::dispatch::back_in_line(hub, owner, tasks, &now);
        let task = tasks::find(tasks, &now)?;
        again = task.status.ended();
        let from = asked_from(hub, bot, task, &update.from, waits_on_itself);
        let (updated, steer) = match task.status {
            Status::Waiting => {
                note_waiting(task, By::Bot, update.text);
                asks_too(task, from);
                (Updated::Waiting, None)
            }
            // One that waits on the user (never saved so) works all the same.
            Status::Working | Status::NeedsYou => {
                let thread = thread_of(&hub.store, task)?;
                asks_too(task, from);
                let mut data = passed_on(update.text);
                super::outcome::from_bot(hub, &thread, task, &mut data)?;
                let (entry, queued) = post_to(hub, &thread, data)?;
                note(task, By::Bot, update.text);
                (Updated::Working, queued.then_some((thread.id, entry.id)))
            }
            // It ended before it had a thread (stopped while it waited): it waits again, as it did.
            Status::Done | Status::Failed | Status::Stopped if task.thread.is_none() => {
                task.hops = next_hop(hub, owner, update.chat)?;
                task.start_over(last);
                task.asked_from = vec![from];
                note_waiting(task, By::Bot, update.text);
                (Updated::Waiting, None)
            }
            Status::Done | Status::Failed | Status::Stopped => {
                let mut thread = thread_of(&hub.store, task)?;
                let hops = next_hop(hub, owner, update.chat)?;
                take_up(hub, owner, task, &mut thread)?;
                task.order = last;
                task.hops = hops;
                task.reply_to = ReplyTo::Source;
                task.asked_from = vec![from];
                note_waiting(task, By::Bot, update.text);
                (Updated::Ended, None)
            }
        };
        if update.by_user {
            task.hops = 1;
            if let Some(thread) = task.thread.as_deref().filter(|_| task.status == Status::Working) {
                hub.work.answering(thread, 1);
            }
        }
        Ok((task.clone(), updated, steer))
    })?;
    // Its own question: these words are what it hears of it.
    if let Some(question) = asked_itself(hub, &task, update.from.question.as_deref()) {
        rounds::answered_in_words(hub, &question);
    }
    if let Some((thread, entry_id)) = steer {
        hub.send_cmd(&thread, Cmd::Steer { entry_id })?;
    }
    if again {
        super::dispatch(hub, bot);
    }
    Ok((task, updated))
}

/// `from` is brought `task`'s report too. Where the user talked to its thread since its last one, it owes one again from
/// here on.
fn asks_too(task: &mut Task, from: AskedFrom) {
    if task.reply_to == ReplyTo::Thread {
        task.reply_to = ReplyTo::Source;
        task.asked_from = vec![from];
    } else {
        task.asked_too(from);
    }
}

/// `from` as `task` of `bot` keeps it. The bot's fork on its page with the task's own thread stands where the bot's chat
/// does, whose report that page is brought too. `waits_on_itself`: its question isn't kept waiting ([`keeps_waiting`]).
fn asked_from(hub: &Hub, bot: &str, task: &Task, from: &AskedFrom, waits_on_itself: bool) -> AskedFrom {
    let mut place = from.clone();
    if waits_on_itself {
        place.question = None;
    }
    let Some(thread) = task.thread.as_deref() else { return place };
    let page = place.chat.group().and_then(|page| conversation::get(&hub.store, &page.id));
    if page.is_some_and(|page| [bot, thread].iter().all(|side| page.members.iter().any(|member| member == side))) {
        place.chat = TaskChat::Own;
    }
    place
}

/// Question `id`, when the thread of `task` asked it itself.
fn asked_itself(hub: &Hub, task: &Task, id: Option<&str>) -> Option<String> {
    let question = hub.store.question(id?).ok().flatten().filter(Question::waits)?;
    (task.thread.as_deref() == Some(&question.asker)).then_some(question.id)
}

/// Whether question `id` would wait for itself if it waited for task `task` of `tasks`: whoever asked it, or what it was
/// asked for, is a thread that task needs. It goes on there, or after what that thread does, which goes on once it has its
/// answer.
pub(super) fn keeps_waiting(hub: &Hub, tasks: &[Task], task: &str, id: Option<&str>) -> bool {
    let mut needs = HashSet::new();
    let mut next = Some(task.to_owned());
    while let Some(on) = next.take().and_then(|id| tasks.iter().find(|task| task.id == id)) {
        needs.extend(on.thread.as_deref());
        next = on.after.clone().filter(|_| !on.status.ended() && on.thread.is_none());
    }
    let mut asked = id.map(str::to_owned);
    let mut seen = HashSet::new();
    while let Some(id) = asked.take().filter(|id| seen.insert(id.clone())) {
        let Some(question) = hub.store.question(&id).ok().flatten() else { break };
        if needs.contains(question.asker.as_str()) {
            return true;
        }
        asked = question.serves;
    }
    false
}

/// Whether the bot may give `task` new words: not the user's own thread, nor work the user stopped, nor a routine's run
/// that ended, whose next run is its next.
fn may_change(task: &Task) -> Result<()> {
    bots_own(task)?;
    let title = &task.title;
    if task.status == Status::Stopped && task.stopper() != Party::Bot {
        let why = format!(
            "the user stopped \"{title}\", so only they start it again: tell them what you would change, or add new \
             work if that is something else"
        );
        return Err(Refused::error("stopped", why));
    }
    if task.status.ended() && task.source.is_routine() {
        let why = format!("\"{title}\" is a routine's run that ended: its routine runs again by itself");
        return Err(Refused::error("ended", why));
    }
    Ok(())
}

/// The task `update` goes to for `owner`'s task `id`. One that ended over a week ago is in the archive: when its thread
/// has a task that followed it now, that one is told; else it comes back to the box only once it may go on, so a refused
/// call leaves it there.
fn out_of_archive(hub: &Hub, owner: &BotConfig, id: &str, update: &Update) -> Result<String> {
    let Some(archived) = super::archive::task(&hub.store, &owner.id, id) else { return Ok(id.to_owned()) };
    may_change(&archived)?;
    if let Some(next) = followed_by(&tasks::load(&hub.store, &owner.id), &archived) {
        return Ok(next);
    }
    next_hop(hub, owner, update.chat)?;
    super::archive::bring_back(hub, &owner.id, id)?;
    Ok(id.to_owned())
}

/// How far into its chain the work that `chat`'s running turn has go on is, unless a brake of the bot's holds it. A pause
/// near the usage limit tells the user where the chain runs: in the conversation, for a fork's turn.
fn next_hop(hub: &Hub, owner: &BotConfig, chat: &str) -> Result<u8> {
    super::next_hop(hub, owner, chats::group_id(chat).unwrap_or(chat), chat).map_err(|brake| match brake {
        super::Brake::Usage(why) => Refused::error("usage", why.to_owned()),
        super::Brake::Rounds(why) => Refused::error("rounds", why),
    })
}

/// App `by` gives its thread, `bot`'s task `id`, the words `text`: with a task that has no thread yet, else a message
/// there ([`thread::send`]), read at its next step. `check` sees the task under the box's lock first.
pub fn by_app(
    hub: &Arc<Hub>,
    bot: &str,
    id: &str,
    (text, nonce): (&str, &str),
    (by, asked): (&StartedBy, Option<&Asked>),
    check: impl Fn(&Target) -> Result<()>,
) -> Result<Value> {
    let looked = |task: &Task, _: &BotConfig| check(&super::external::target_of(hub, bot, task));
    let owner = super::steer::config(hub, bot)?;
    super::archive::bring_back_if(hub, bot, id, |archived| looked(archived, &owner))?;
    let waits = tasks::change(hub, bot, |tasks| {
        let last = tasks::last(tasks);
        let without =
            |t: &&mut Task| t.id == id && t.thread.is_none() && (t.status == Status::Waiting || t.status.ended());
        let Some(task) = tasks.iter_mut().find(without) else { return Ok(false) };
        looked(task, &owner)?;
        if task.status.ended() {
            task.start_over(last);
        }
        note_waiting_of(task, by, text);
        task.asked.extend(asked.cloned());
        Ok(true)
    })?;
    if waits {
        super::dispatch(hub, bot);
        return Ok(done(hub, Updated::Waiting, None));
    }
    let mut sent = thread::send(hub, bot, id, text, nonce, Author::App { by, asked }, looked)?;
    // A message its thread holds already (the same nonce) changes nothing more.
    if sent["reopened"].is_null() {
        sent["replayed"] = true.into();
        return Ok(sent);
    }
    let reopened = sent["reopened"] == true;
    if sent["queued"] == true
        && let Some(entry) = sent["entry"]["id"].as_str()
    {
        hub.send_cmd(&thread::thread(hub, bot, id)?, Cmd::Steer { entry_id: entry.to_owned() })?;
    }
    Ok(done(hub, if reopened { Updated::Ended } else { Updated::Working }, Some(sent)))
}

/// `sent` with what the app's words did, which `work_updated` counts.
fn done(hub: &Hub, state: Updated, sent: Option<Value>) -> Value {
    let properties = json!({"outcome": "updated", "by": "app", "state": state, "kind": Kind::Work.as_str()});
    analytics::capture(hub, Event::WorkUpdated, properties.as_object().cloned().unwrap_or_default());
    let mut sent = sent.unwrap_or_else(|| json!({}));
    sent["state"] = json!(state);
    sent
}

/// What the bot said to the thread before it changed its work: whether the two talked since the bot's last word on
/// `task`, and whether that talk gave the thread itself something already (`work_updated`).
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Before {
    pub talked: bool,
    pub concluded: bool,
}

/// [`Before`] for `bot`'s task `id`, as it is before the words go to it.
pub(super) fn before(hub: &Hub, bot: &str, id: &str) -> Before {
    let mut tasks = tasks::load(&hub.store, bot);
    let Ok(task) = tasks::find(&mut tasks, id) else { return Before::default() };
    let Some(thread) = task.thread.as_deref() else { return Before::default() };
    let said = task.later.iter().rfind(|later| later.by == By::Bot).and_then(|later| later.at);
    let since = said.or(task.started_at).unwrap_or_else(now_ms);
    let mut found = Before::default();
    for page in conversation::of(&hub.store, thread) {
        let Some(round) = hub.store.newest_round(&page).ok().flatten() else { continue };
        let asked = hub.store.questions_of(&page, round.n).unwrap_or_default();
        if asked.iter().any(|q| q.via == Via::OwnThread && q.recipient == thread && q.asked_at >= since) {
            found.talked = true;
            found.concluded |= round.conclusions.iter().any(|said| said.by == thread);
        }
    }
    found
}

/// What `updated` did for `task`, for the bot that said the words. `asked`: the task it named.
// interface-text-ok: the agent reads it
pub(super) fn answer(hub: &Hub, bot: &str, asked: &str, task: &Task, updated: Updated) -> Value {
    let now = tasks::load(&hub.store, bot).into_iter().find(|t| t.id == task.id);
    let waits = now.as_ref().is_some_and(|task| task.status == Status::Waiting);
    let note = match updated {
        Updated::Waiting if task.thread.is_some() => "Its thread reads this as it takes the work up again.",
        Updated::Waiting => "It is part of its brief now: its thread reads it when it starts.",
        Updated::Working => "Its thread reads this at its next step and goes on in the same session.",
        Updated::Ended if waits => {
            "Its thread takes the work up again, in the same session, once there is room, and reports to you again."
        }
        Updated::Ended if task.kind == Kind::Plan => {
            "Its plan thread plans on with this, in the same session: it never reports to you."
        }
        Updated::Ended => "Its thread takes the work up again now, in the same session, and reports to you again.",
    };
    let mut note = note.to_owned();
    if task.id != asked {
        note = format!("The work went on in that thread as \"{}\", so this went to that task. {note}", task.title);
    }
    let on_card = task.thread.as_deref().is_some_and(|thread| awaits_card(hub, bot, thread));
    if updated == Updated::Working && on_card {
        note.push_str(
            " Its thread waits for the user on a card first: these words don't answer it. Tell the user it waits for \
             their choice on its card.",
        );
    }
    json!({"taskId": task.id, "title": now.as_ref().map(|t| &t.title), "status": now.as_ref().map(|t| t.status), "note": note})
}

/// Whether `bot`'s thread `thread` waits on the user's choice card in `bot`'s chat: only the user's own answer does. A
/// usage limit, a sign-in or the network the thread waits out takes the words.
fn awaits_card(hub: &Hub, bot: &str, thread: &str) -> bool {
    hub.store.open_cards(bot, thread).unwrap_or_default().iter().any(crate::chat::decision::is_card)
}
