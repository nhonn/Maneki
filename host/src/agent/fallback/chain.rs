//! A conversation's chain: its head, then the bot's chain behind it. The head is what the conversation runs on first:
//! for a bot's chat its own agent, for a thread the agent, login and model the user picked in it (`setThreadModel`),
//! else the bot's own. Behind the head come the bot's steps in order (with Thread settings on the threads' chain), its own
//! agent included, but the steps on the head's login: a pick of another model replaces the step it was on. Only when
//! the chain has that login more than once (the user's steps from one model to another on it) do its steps on other
//! models than the head's stay. So a pick changes only the head, and a pick
//! that hits a limit still falls back along the bot's chain and comes back to the pick when it recovers.

use super::step_login;
use crate::store::{BotConfig, Fallback};

/// Step 0 of `chain` (the bot's own agent) as a fallback step: what `fallback::on` puts a bot on.
pub fn own_step(chain: &BotConfig) -> Fallback {
    Fallback {
        backend: chain.backend.clone(),
        command: chain.command.clone(),
        login_profile: chain.login_profile.clone(),
        model: chain.model.clone(),
        model_options: chain.model_options.clone(),
    }
}

/// The command `chain`'s fallback step on `backend` and login `profile` runs (none: the agent's own way to start), so
/// a pick of an agent the chain only runs on a command of the user's runs on that command too.
pub fn step_command(chain: &BotConfig, backend: &str, profile: Option<&str>) -> Option<String> {
    let on = |f: &&Fallback| f.backend == backend && f.login_profile.as_deref() == profile;
    chain.fallbacks.iter().find(on).and_then(|f| f.command.clone())
}

/// The steps behind `head` on `chain`: every step of `chain` (its own agent first, then its fallbacks) but the ones
/// on `head`'s login, other than one there on another model when the chain has that login more than once
/// (`model_step`). For a head that is `chain`'s own step, its fallbacks.
pub fn behind(head: &BotConfig, chain: &BotConfig) -> Vec<Fallback> {
    let steps = std::iter::once(own_step(chain)).chain(chain.fallbacks.iter().cloned()).collect();
    behind_on(steps, &super::login::of(head), &super::key_of(head))
}

/// `steps` behind a head now on `head` (a step of its own, as the apps' forms pick one): `behind`'s rule.
pub fn behind_step(steps: Vec<Fallback>, head: &Fallback) -> Vec<Fallback> {
    let login = step_login(head);
    let key = super::step_key(&login, head.model.as_deref());
    behind_on(steps, &login, &key)
}

/// `steps` but the ones on `login`, other than one there on another model than `key`'s while `steps` has `login` more
/// than once.
fn behind_on(steps: Vec<Fallback>, login: &str, key: &str) -> Vec<Fallback> {
    let on_login = steps.iter().filter(|f| step_login(f) == login).count();
    let model_step = |f: &Fallback| on_login > 1 && key != super::step_key(login, f.model.as_deref());
    steps.into_iter().filter(|f| step_login(f) != login || model_step(f)).collect()
}

/// Puts `thread` on the chain behind its head (`behind`), from `chain`, the chain its bot gives its threads
/// (`fallback::threads`).
pub fn follow(thread: &mut BotConfig, chain: &BotConfig) {
    thread.fallbacks = behind(thread, chain);
}
