//! The chain of a one-shot job (`chat::oneshot`: a bot's name, a call's title, dreaming, a side question): the same
//! steps, rests and reasons as the bot's own turn. A job holds nothing to hand over: every agent gets the whole
//! request, which is all there is to know, and starts it from the beginning. What it finds out moves the bot's chats
//! only where it holds for them too (`Reason::of_account`): an agent that fails just this job rests nothing.

use super::failed::Failing;
use super::{Reason, network, reason};
use crate::chat::oneshot::{JobEnded, JobModel, to_gateway};
use crate::hub::Hub;
use crate::store::{BotConfig, DreamModelRule, Store, now_ms};
use anyhow::Result;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// The logins of a bot's chain where Claude's requests go to a gateway, which may serve no cheapest model (#772): a job
/// runs on the bot's model there, so that model's limits and rests are the job's.
#[derive(Default)]
pub struct Gateways(HashSet<String>);

impl Gateways {
    /// As each job finds it when it starts (`oneshot::to_gateway`). A login that can't be read counts as none: its job
    /// fails on the same error and says so.
    pub async fn of(hub: &Arc<Hub>, cfg: &BotConfig) -> Self {
        let mut behind = HashSet::new();
        for step in (0..super::steps(cfg)).map(|s| super::effective(cfg, s)) {
            match to_gateway(hub, &step).await {
                Ok(true) => {
                    behind.insert(super::login::of(&step));
                }
                Ok(false) => {}
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::info!(bot = %cfg.id, error, "can't tell whether Claude has a gateway");
                }
            }
        }
        Self(behind)
    }
}

/// One agent a job can run on: the bot as it runs there, and on which model.
#[derive(Clone)]
struct Step {
    cfg: BotConfig,
    model: JobModel,
}

/// What a job is, which says what holds it back.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    /// A bot's name: Codync's own work, which waits while every agent rests. The bot's next turn asks for it again.
    Name,
    /// A call's title: asked for once, as the call ends, so it never waits.
    Title,
    /// Dreaming: it also waits while the ones that don't rest are near their usage limits, with the bot's brake for
    /// that on (`usage::background_waits`).
    Dream,
    /// The user's side question: it never waits either.
    Side,
}

impl Work {
    /// Nobody asks for it again: with every agent resting it goes to the one that recovers first, as a message does.
    fn never_waits(self) -> bool {
        matches!(self, Self::Title | Self::Side)
    }

    /// Its name in analytics.
    fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Title => "title",
            Self::Dream => "dream",
            Self::Side => "side",
        }
    }
}

/// A job's agents, in order.
pub struct Jobs {
    steps: Vec<Step>,
    /// The same steps as a chain of the models they run, for what rests.
    chain: BotConfig,
    work: Work,
}

/// This agent can't run the job as it must be run (its sandbox, or no mode careful enough): the next one is tried, and
/// nothing rests.
#[derive(Debug)]
pub struct Unfit(pub String);

impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unfit {}

/// Why no agent could take one of Codync's own jobs now, with none of them tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waits {
    /// Every one rests.
    Rest,
    /// One that doesn't rest is near its usage limit, with the bot's brake for that on.
    NearLimit,
}

impl std::fmt::Display for Waits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Rest => "every agent of this bot is resting after a failure, such as a used-up limit",
            Self::NearLimit => "this bot's agents are near their usage limits",
        })
    }
}

impl std::error::Error for Waits {}

/// The agent a job was meant for, when another one answered it.
pub struct Left {
    pub from: BotConfig,
    /// Why, and when it comes back where it rests; none for one near its limit, or that couldn't run the job as it must
    /// be run.
    pub stopped: Option<(Reason, Option<i64>)>,
}

/// A job's answer: its text, the bot as it ran on the agent that gave it and on which model, and the first agent left
/// for that one.
pub struct Answer {
    pub text: String,
    pub on: BotConfig,
    pub model: JobModel,
    pub left: Option<Left>,
}

/// Why the next agent may do what a failed attempt couldn't.
enum Move {
    /// Its agent can't answer.
    Failed(Reason),
    /// Its agent can't do this job as it must be done ([`Unfit`]).
    Unfit,
}

impl Move {
    /// `None`: another agent wouldn't do better (the user's ceiling came, a card expired, it was at work all its time,
    /// the job itself is wrong).
    fn of(error: &anyhow::Error) -> Option<Self> {
        if error.downcast_ref::<Unfit>().is_some() {
            return Some(Self::Unfit);
        }
        if matches!(error.downcast_ref::<JobEnded>(), Some(JobEnded::Exited | JobEnded::Hung)) {
            return Some(Self::Failed(Reason::NotStarting));
        }
        reason::of(error).map(Self::Failed)
    }
}

impl Jobs {
    /// Naming a bot: the bot's own chain, each agent on its cheapest model.
    pub fn naming(cfg: &BotConfig, gateways: &Gateways) -> Self {
        Self::cheapest(cfg, gateways, Work::Name)
    }

    /// Titling a call: the same agents and models.
    pub fn titling(cfg: &BotConfig, gateways: &Gateways) -> Self {
        Self::cheapest(cfg, gateways, Work::Title)
    }

    /// The user's side question (`chat::side`): the same agents and models.
    pub fn side(cfg: &BotConfig, gateways: &Gateways) -> Self {
        Self::cheapest(cfg, gateways, Work::Side)
    }

    fn cheapest(cfg: &BotConfig, gateways: &Gateways, work: Work) -> Self {
        Self::new((0..super::steps(cfg)).map(|s| Step::cheapest(super::effective(cfg, s), gateways)), work)
    }

    /// Dreaming's: the agent the user picked for it first (`dream_agent`, on its login and model, without Fast mode),
    /// then the bot's chain, each agent on the model `dream_model_rule` picks for it.
    pub fn dreaming(cfg: &BotConfig, gateways: &Gateways) -> Self {
        let picked = cfg
            .dream_agent
            .as_ref()
            .map(|agent| Step { cfg: BotConfig { fast_mode: false, ..super::on(cfg, agent) }, model: JobModel::AsSet });
        let own = (0..super::steps(cfg)).map(|s| dreams(super::effective(cfg, s), gateways));
        Self::new(picked.into_iter().chain(own), Work::Dream)
    }

    fn new(steps: impl Iterator<Item = Step>, work: Work) -> Self {
        let mut seen = HashSet::new();
        // Two steps on one login that only differed in a model the job doesn't run are one.
        let steps: Vec<Step> = steps.filter(|s| seen.insert(super::key_of(&s.runs()))).collect();
        let fallbacks = steps[1..].iter().map(|s| super::chain::own_step(&s.runs())).collect();
        let chain = BotConfig { fallbacks, ..steps[0].runs() };
        Self { steps, chain, work }
    }

    /// The bot with this job's agents as its chain, on the models they run.
    pub fn chain(&self) -> &BotConfig {
        &self.chain
    }

    /// The agent and model a run that starts now gets, or why it waits.
    pub fn ready(&self, hub: &Hub) -> Result<(BotConfig, JobModel), Waits> {
        self.pick(hub, now_ms(), &[]).map(|(_, step)| (step.cfg, step.model))
    }

    /// The first agent at `now` that isn't resting, near its limit under the brake, or `passed` over; for work that
    /// never waits, with every one resting and none tried, the one that recovers first.
    fn pick(&self, hub: &Hub, now: i64, passed: &[String]) -> Result<(usize, Step), Waits> {
        let mut waits = Waits::Rest;
        for at in super::free_steps(&hub.store, &self.chain, now, |key| passed.iter().any(|p| p == key)) {
            let step = self.at(&hub.store, at, now);
            if self.work != Work::Dream || !crate::usage::background_waits(hub, &step.runs()) {
                return Ok((at, step));
            }
            waits = Waits::NearLimit;
        }
        if self.work.never_waits()
            && passed.is_empty()
            && let Some(at) = super::earliest_step(&hub.store, &self.chain, now, |_| false)
        {
            return Ok((at, self.at(&hub.store, at, now)));
        }
        Err(waits)
    }

    /// Step `at` as it runs at `now`: a model whose own limit is used up gives way to the login's next one
    /// (`fallback::model_for`), as in the bot's own turn.
    fn at(&self, store: &Store, at: usize, now: i64) -> Step {
        let step = self.steps[at].clone();
        let model = super::model_for(store, &self.chain, at, now);
        if model.as_deref() == super::model(&self.chain, at) { step } else { Step::on_model(step.cfg, model) }
    }

    /// Runs the job, `attempt` on each agent in turn until one answers. One that fails for a reason that moves a turn on
    /// hands the job to the next, and rests as it would there when its account is what said no (`Reason::of_account`).
    /// When none answers, the error is the first agent's that the user needn't set up, else the first's; [`Waits`] when
    /// none was tried.
    pub async fn run<F>(&self, hub: &Hub, attempt: impl Fn(BotConfig, JobModel) -> F) -> Result<Answer>
    where
        F: Future<Output = Result<String>>,
    {
        let (answered, left) = self.down_the_list(hub, attempt).await;
        // Counted here, however it ended: also when the one it moved on to failed for a reason that moves nothing on.
        if left.is_some() && self.steps.len() > 1 {
            let to = answered.as_ref().ok().map(|(_, step)| step.cfg.backend.as_str());
            crate::analytics::job_fell_back(hub, self.work.as_str(), &self.chain.backend, to);
        }
        answered.map(|(text, step)| Answer { text, on: step.cfg, model: step.model, left })
    }

    /// [`Self::run`]'s way down the list: who answered with what, and the first agent once it was left.
    async fn down_the_list<F>(
        &self,
        hub: &Hub,
        attempt: impl Fn(BotConfig, JobModel) -> F,
    ) -> (Result<(String, Step)>, Option<Left>)
    where
        F: Future<Output = Result<String>>,
    {
        let mut passed: Vec<String> = Vec::new();
        let mut errors: Vec<anyhow::Error> = Vec::new();
        let mut left = None;
        loop {
            let now = now_ms();
            let (at, step) = match self.pick(hub, now, &passed) {
                Ok(next) => next,
                Err(_) if !errors.is_empty() => {
                    let shown = errors.iter().position(|e| !reason::needs_setup(e)).unwrap_or(0);
                    return (Err(errors.swap_remove(shown)), left);
                }
                Err(waits) => return (Err(waits.into()), left),
            };
            if at > 0 && left.is_none() {
                left = Some(self.head_left(hub, now));
            }
            // Boxed: what a job holds while it runs would make each caller's future too big (clippy's `large_futures`, on
            // Windows first).
            let error = match Box::pin(attempt(step.cfg.clone(), step.model)).await {
                Ok(text) => return (Ok((text, step)), left),
                Err(error) => error,
            };
            let on = step.runs();
            let before = |key: &str| passed.iter().any(|p| p == key);
            let (key, stopped) = match Move::of(&error) {
                None => return (Err(error), left),
                Some(Move::Unfit) => (super::key_of(&on), None),
                // With the computer offline every agent fails the same way, and none of them is to blame.
                Some(Move::Failed(reason)) if reason.may_be_network() && !network::online().await => {
                    return (Err(error), left);
                }
                Some(Move::Failed(reason)) => {
                    let failing = Failing { hub, chain: &self.chain, on: &on };
                    let (key, rest) = if reason.of_account() {
                        failing.rest(reason, &error, now_ms(), before)
                    } else {
                        (failing.passes_over(reason, now_ms(), before), None)
                    };
                    (key, Some((reason, rest.map(|r| r.until))))
                }
            };
            let work = self.work.as_str();
            tracing::info!(bot = %on.id, work, agent = %on.backend, error = format!("{error:#}"), "a job moves on");
            left.get_or_insert(Left { from: step.cfg, stopped });
            passed.push(key);
            errors.push(error);
        }
    }

    /// The agent heading the chain, passed over before anything ran: it rests, or is near its limit.
    fn head_left(&self, hub: &Hub, now: i64) -> Left {
        let rest = super::step_rest(&hub.store, &self.chain, 0, now);
        Left { from: self.steps[0].cfg.clone(), stopped: rest.map(|r| (r.reason, Some(r.until))) }
    }
}

impl Step {
    /// `cfg`'s agent on its cheapest model, or the bot's behind a gateway.
    fn cheapest(cfg: BotConfig, gateways: &Gateways) -> Self {
        let behind = gateways.0.contains(&super::login::of(&cfg));
        Self { cfg, model: if behind { JobModel::AsSet } else { JobModel::Cheapest } }
    }

    /// `cfg`'s agent on `model` instead of its own, whose options go with it.
    fn on_model(cfg: BotConfig, model: Option<String>) -> Self {
        Self { cfg: BotConfig { model, model_options: BTreeMap::new(), ..cfg }, model: JobModel::AsSet }
    }

    /// The bot on the model this step's job really runs: the agent's cheapest where it has one.
    fn runs(&self) -> BotConfig {
        let agent = codync_agent::backends::agent_id(&self.cfg.backend);
        match codync_agent::models_chain::cheapest_model(agent).filter(|_| self.model == JobModel::Cheapest) {
            Some(model) => BotConfig { model: Some(model.into()), ..self.cfg.clone() },
            None => self.cfg.clone(),
        }
    }
}

/// Dreaming on `cfg`, a step of the bot's chain: on the model `dream_model_rule` picks for that agent.
fn dreams(cfg: BotConfig, gateways: &Gateways) -> Step {
    let picked = cfg.dream_models.get(codync_agent::backends::agent_id(&cfg.backend)).cloned();
    match (cfg.dream_model_rule, picked) {
        (DreamModelRule::Same, _) => Step { cfg, model: JobModel::AsSet },
        (DreamModelRule::PerAgent, picked @ Some(_)) => Step::on_model(cfg, picked),
        (DreamModelRule::Cheapest | DreamModelRule::PerAgent, _) => Step::cheapest(cfg, gateways),
    }
}
