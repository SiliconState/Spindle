//! Host contracts and owned effect data for the portable turn driver.
use super::*;
use std::sync::Arc;

/// Immutable route facts; request shaping is supplied by the host's wire layer.
#[derive(Clone)]
pub struct Route {
    pub provider: String,
    pub model: String,
    pub endpoint: String,
    pub contract: Contract,
    pub history_budget: usize,
    pub reply_reserve: usize,
    pub sent_tokens: u32,
    /// The model's context window in tokens, where its catalog entry says.
    pub window: Option<u64>,
    /// Whether a request on this route sends back the thinking a reply left without a
    /// signature (an OpenAI Chat server's reasoning, kept for the reader). Where it does
    /// not, that thinking takes none of the model's window and is not counted when the
    /// history is measured against its room (`Step::compact_need`).
    pub thinking_sent: bool,
}

#[derive(Clone)]
pub struct AppDispatch {
    pub helper: [u8; 32],
    pub rerun: bool,
    pub timeout: Duration,
    pub max_output: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Rejection {
    pub status: u16,
    pub retry_after: Option<Duration>,
    pub body: String,
}

pub enum ModelFailure {
    Http(u16),
    Dropped(String),
    Failed(String),
}
impl ModelFailure {
    pub(super) fn text(self) -> String {
        match self {
            Self::Http(status) => http_error(status),
            Self::Dropped(text) | Self::Failed(text) => text,
        }
    }
}

pub enum Counted<'a> {
    Reply(&'a str),
    Script(&'a str),
    Summary(&'a str),
}
pub struct Cost {
    pub usd: f64,
    pub turn: f64,
    pub total: f64,
    pub billing: String,
}

#[derive(Clone, Debug)]
pub struct FollowUp {
    pub prompt: String,
    pub delay_ms: u64,
}
#[derive(Default)]
pub struct PackEnd {
    pub follow_up: Option<FollowUp>,
    pub notes: Vec<String>,
}

/// Synchronous host facts. Implementations must not perform effects (model sends,
/// execution, sleeps, or user waits); request-shaping facts must be repeatable for
/// the same admitted state. Native configuration discovery stays behind this seam.
pub trait Env: Send + Sync {
    fn limit_key(&self, provider: &str, model: &str) -> Result<String> {
        Ok(format!("{provider}/{}", model.to_ascii_lowercase()))
    }
    fn route(
        &self,
        provider: &str,
        model: Option<&str>,
        effort: Effort,
        learned: Option<u32>,
    ) -> Result<Route>;
    /// The next model request of `state`. `picture` reads a result's picture by its
    /// digest (`Store::picture`), for the request to show (`shape::prepared_request`).
    fn request(
        &self,
        state: &TurnContinuation,
        settings: &Settings,
        learned: Option<u32>,
        picture: &mut dyn FnMut(&str) -> Option<String>,
    ) -> Result<PreparedRequest<Vec<u8>>>;
    fn refusal(&self, settings: &Settings, name: &str, input: &Value) -> Option<String>;
    /// The bytes a request under `settings` carries beside its history (its system text
    /// and tools' definitions, `shape::offered_bytes`), for the history's budget to leave
    /// them room (`Step::history_room`); 0 where the host does not say.
    fn offered_bytes(&self, _settings: &Settings) -> usize {
        0
    }
    fn app_dispatch(
        &self,
        settings: &Settings,
        name: &str,
        existing: Option<&Attempt>,
    ) -> Option<AppDispatch>;
    fn tasks_offered(&self, settings: &Settings) -> bool;
    fn task_place(&self, id: &str) -> String;
    fn budget_refusal(
        &self,
        store: &Store,
        request: &PreparedRequest<Vec<u8>>,
    ) -> Result<Option<String>>;
    /// Whether a model request may go to `endpoint` at all (the engine's one rule,
    /// `attempt::endpoint_allowed` of its native crate, which its transport holds to as
    /// well; hosts answer with it, the driver itself names no native code).
    /// Asked before a request is reserved, so one to an address refused is never
    /// recorded as sent.
    fn endpoint_allowed(&self, endpoint: &str) -> bool;
    fn counted(&self, store: &Store, counted: Counted<'_>) -> Option<Cost>;
    fn pack_active(&self, _store: &mut Store) -> Result<bool> {
        Ok(false)
    }
    fn pack_round_steer(
        &self,
        _store: &mut Store,
        _state: &TurnContinuation,
    ) -> Result<Option<String>> {
        Ok(None)
    }
    fn cancel_follow_up(&self, _store: &mut Store, _revision: u64, _execution: &str) -> Result<()> {
        Ok(())
    }
}

/// The tokens a model request came to, and with its reply, as the provider counted
/// them; whether the reply was cut off by a length limit, unfinished; and whether the
/// provider said it stopped because the model's window filled (`at_window`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Filled {
    pub(crate) prompt: u64,
    pub(crate) total: u64,
    pub(crate) cut: bool,
    pub(crate) at_window: bool,
}

/// The driver only emits semantic events; streaming previews are host-owned.
pub trait Observer: Send + Sync {
    fn event(&self, event: Event<'_>);
}

/// A driver owns transient policy state, never a connection, transport or runner.
/// Every call borrows the caller's sole authority connection.
pub struct Driver {
    pub(crate) compact_next: bool,
    /// What the provider counted of the newest model request and its reply (all of it
    /// history now), until the next request is prepared (`Step::filled_window`).
    pub(crate) filled: Option<Filled>,
    /// Whether `filled` says what this driver saw (a reply it adopted, a rewind, or the
    /// count read back once from the store): until then it is read from the reply
    /// recorded last (`Step::recorded_fill`), so a session opened again measures its next
    /// request as the one that adopted the reply would have.
    pub(crate) filled_known: bool,
    pub(crate) until_unknown: bool,
    retries: u32,
    /// The head revision this driver last committed or read, and its turn (shared, not
    /// copied, by every read until the head moves): a step restores its head once.
    pub(crate) head: Option<(u64, Arc<TurnContinuation>)>,
    /// Finished background tasks' file changes, by task, as the host offered them
    /// before this entry (`offer_task_changes`): a task's report delivers them with it;
    /// or why the host offers none (over the merge limit), for the report to say.
    pub(crate) task_changes:
        std::collections::HashMap<String, std::result::Result<crate::broker::Changes, String>>,
    /// Whether this driver's newest model request showed a result's picture, and the
    /// provider and model that have since refused one for its images (`Step::backoff`):
    /// requests to them show none. In memory: another run finds out again, with one
    /// refused request.
    pub(crate) showed_pictures: std::sync::atomic::AtomicBool,
    pub(crate) no_pictures: Option<(String, String)>,
    /// The pictures that came with the prompt about to start (`attach_pictures`), by
    /// digest: its first request is made before its turn's first step keeps them in the
    /// store, so until then they are read from here.
    pub(crate) fresh_pictures: Vec<(String, Vec<u8>)>,
    env: Arc<dyn Env>,
    inbox: Arc<dyn Inbox>,
    observer: Arc<dyn Observer>,
}

/// A task's file changes, as its host reads them from the task's own session for its
/// report to deliver (`Driver::offer_task_changes`).
pub use crate::broker::Changes as TaskChanges;

pub(crate) struct Step<'a> {
    pub(crate) store: &'a mut Store,
    pub(crate) driver: &'a mut Driver,
    pub(crate) env: Arc<dyn Env>,
    pub(crate) inbox: Arc<dyn Inbox>,
    pub(crate) observer: Arc<dyn Observer>,
}

impl Driver {
    pub fn new(env: Arc<dyn Env>, inbox: Arc<dyn Inbox>, observer: Arc<dyn Observer>) -> Self {
        Self {
            compact_next: false,
            filled: None,
            filled_known: false,
            until_unknown: false,
            retries: 0,
            task_changes: std::collections::HashMap::new(),
            showed_pictures: false.into(),
            no_pictures: None,
            fresh_pictures: vec![],
            head: None,
            env,
            inbox,
            observer,
        }
    }
    pub(crate) fn step<'a>(&'a mut self, store: &'a mut Store) -> Step<'a> {
        let (env, inbox, observer) = (self.env.clone(), self.inbox.clone(), self.observer.clone());
        Step {
            store,
            driver: self,
            env,
            inbox,
            observer,
        }
    }
    /// Rebinds the host's queues after replacing a native store for a first-request retry.
    pub fn set_inbox(&mut self, inbox: Arc<dyn Inbox>) {
        self.inbox = inbox;
        self.head = None;
    }
    /// The head revision of `store` and its turn, restored once per revision.
    pub fn head(&mut self, store: &mut Store) -> Result<(u64, Arc<TurnContinuation>)> {
        self.step(store).head()
    }
    /// Reserves an app call before asking the app. Receipt reuse never asks it again.
    pub fn reserve_app(
        &mut self,
        store: &mut Store,
        need: &AppNeed,
    ) -> crate::Result<crate::broker::AppReservation> {
        self.step(store).app_need(need)
    }
    /// Retains an app answer before delivering its outcome for adoption.
    pub fn record_app(
        &mut self,
        store: &mut Store,
        need: &AppNeed,
        answer: AppAnswer,
    ) -> crate::Result<DispatchOutcome> {
        self.step(store).record_app_answer(need, answer)
    }

    /// The background tasks whose reports are due: finished or stopped, queued, not yet
    /// delivered. A host reads each finished one's file changes from the task's own
    /// session and offers them (`offer_task_changes`) before a prompt or a continue,
    /// and after `Need::TaskWait` before asking again. Even no changes need an explicit
    /// empty offer; a missing offer leaves the report pending.
    pub fn pending_task_reports(&mut self, store: &mut Store) -> Result<Vec<crate::meta::TaskRun>> {
        Ok(store
            .task_runs()
            .map_err(store_error)?
            .into_iter()
            .filter(|run| {
                run.queued
                    && matches!(run.state.as_str(), "finished" | "stopped")
                    && run.delivered.is_none()
            })
            .collect())
    }

    /// Offers finished task `task`'s file changes for its report to deliver: the next
    /// report of that task commits them with it (`Step::commit_task_report`), refused
    /// where the session changed the same paths since the task began; or `Err(note)`,
    /// why the host read none (over the merge limit: `tree_changes`), which the report
    /// says. Offers are for this entry: `clear_task_changes` before offering again.
    pub fn offer_task_changes(
        &mut self,
        task: &str,
        changes: std::result::Result<TaskChanges, String>,
    ) {
        self.task_changes.insert(task.to_string(), changes);
    }

    pub fn clear_task_changes(&mut self) {
        self.task_changes.clear();
    }
    pub fn resume_until_unknown(&mut self, store: &mut Store) -> Result<Need> {
        self.until_unknown = true;
        self.resume_inner(store)
    }

    /// Continues the committed head, including a legacy step limit or pack follow-up.
    pub fn resume(&mut self, store: &mut Store) -> Result<Need> {
        self.until_unknown = false;
        self.resume_inner(store)
    }

    fn resume_inner(&mut self, store: &mut Store) -> Result<Need> {
        self.retries = 0;
        let mut step = self.step(store);
        let (revision, state) = step.head()?;
        if state.control().phase() == Phase::Stopped(Stop::Complete)
            && let Some(need) = step.task_report_need(revision, &state)?
        {
            return Ok(need);
        }
        match state.control().phase() {
            Phase::Stopped(Stop::Iterations) => {
                // Under the limit its session says now (it may have changed, or gone,
                // since the turn began): recorded when it is another than the turn had.
                let limit = step.settings()?.max_steps;
                let action = match limit == state.step_limit() {
                    true => Action::Extend,
                    false => Action::ExtendTo { limit },
                };
                let after = state.extend_steps_to(limit).map_err(turn_error)?;
                step.commit_action(format!("extend-r{revision}"), &action, &state, after)?;
                step.emit(Event::Extended { steps: limit });
                Ok(Need::Continue)
            }
            Phase::Stopped(stop) => {
                if stop == Stop::Complete
                    && let Some(idle) = step.pack_idle_need(revision)?
                {
                    return Ok(Need::PackIdle(idle));
                }
                step.emit(Event::NothingToContinue);
                Ok(Need::Stopped(stop))
            }
            _ => step.next_need(revision, &state),
        }
    }
    /// A message for a turn stopped part way (`Step::say`): it goes on with it, the
    /// message read first. A completed turn takes a prompt instead (`start`).
    pub fn say(&mut self, store: &mut Store, text: String) -> Result<Need> {
        self.retries = 0;
        self.step(store).say(text)
    }
    /// Whether a message goes on with the head's turn (`say`) rather than starting one:
    /// a turn stopped part way, resting between its steps or in a model request whose
    /// reply was not saved.
    pub fn takes_message(store: &mut Store) -> Result<bool> {
        if store.head_revision().map_err(store_error)? == 0 {
            return Ok(false);
        }
        let snapshot = store.snapshot().map_err(store_error)?;
        let state = crate::turn::restored(&snapshot.continuation).map_err(turn_error)?;
        Ok(match state.control().phase() {
            Phase::Ready | Phase::AfterTools | Phase::FinalReview => true,
            // Not a session's first request (its prompt alone): nothing is before it.
            Phase::ModelWait if after_first(&state)? => {
                match state.pending_effects().map_err(turn_error)?.first() {
                    Some(Effect::Model { id, .. }) => {
                        match store.attempt_for(id).map_err(store_error)? {
                            Some(attempt) => {
                                store.receipt(&attempt.id).map_err(store_error)?.is_none()
                            }
                            None => true,
                        }
                    }
                    _ => false,
                }
            }
            _ => false,
        })
    }
    /// Retries an unresolved model request, one never sent whose provider's address
    /// has changed since it was prepared, a stopped turn's last step (back to the point
    /// before its request), or a turn its replies halted (back to before the first of
    /// them, `Step::retry_halted`). Replacing a first store is host I/O.
    pub fn retry(&mut self, store: &mut Store) -> Result<Retry> {
        self.retries = 0;
        let mut step = self.step(store);
        let (revision, state) = step.head()?;
        let pending = state.pending_effects().map_err(turn_error)?;
        let model = pending.iter().find_map(|effect| match effect {
            Effect::Model { id, .. } => Some(id),
            _ => None,
        });
        let attempt = model
            .map(|id| step.store.attempt_for(id).map_err(store_error))
            .transpose()?
            .flatten();
        let unresolved = match &attempt {
            // A saved reply the turn cannot adopt (every continue refuses it the same
            // way) is no outcome to go on from: it is asked for again, as an unknown one.
            Some(attempt) => match step.store.receipt(&attempt.id).map_err(store_error)? {
                None => true,
                Some(bytes) => step
                    .adoption(revision, &state, &attempt.id, &bytes)
                    .is_err(),
            },
            None => false,
        };
        // A turn the user stopped between its steps: its last step is asked again.
        if model.is_none()
            && matches!(
                state.control().phase(),
                Phase::Ready | Phase::AfterTools | Phase::FinalReview
            )
        {
            return step.retry_step(&state);
        }
        // A turn its replies halted (cut off unfinished again and again, or filtered):
        // asked again from before the first of them.
        if model.is_none()
            && matches!(
                state.control().phase(),
                Phase::Stopped(Stop::RecoveryBudget | Stop::ContentFilter)
            )
        {
            return step.retry_halted();
        }
        // A request prepared and never sent, for an address its provider no longer has
        // (corrected after `address_refused`, or changed): `model_need` does not send
        // it there, so it is prepared again for the provider as it is now. Nothing was
        // sent, so nothing is asked twice.
        let moved = attempt.is_none()
            && pending.iter().any(|effect| match effect {
                Effect::Model { waiting, .. } => {
                    let identity = waiting.request().identity();
                    step.session_route(&identity.provider, Some(&identity.model))
                        .is_ok_and(|route| route.endpoint != identity.endpoint)
                }
                _ => false,
            });
        if !unresolved && !moved {
            return Err(match (model, attempt.is_some()) {
                (Some(_), true) => {
                    "the model response is already recorded; `spindle continue` uses it"
                }
                (Some(_), false) => "the model request was never sent; `spindle continue` sends it",
                (None, _) => "no model request is waiting; `spindle continue` resumes the run",
            }
            .into());
        }
        if step
            .store
            .rewind_targets(SCOPE)
            .map_err(store_error)?
            .is_empty()
        {
            let prompt = state
                .transcript_ref()
                .map_err(turn_error)?
                .messages
                .iter()
                .rev()
                .find(|message| is_prompt(message))
                .map(|message| text_of(&message.content))
                .ok_or("the interrupted prompt could not be found")?;
            return Ok(Retry::FreshStore { prompt });
        }
        step.retry_in_place(None).map(Retry::InPlace)
    }
    /// Emits the committed stop after the host has applied its between-turn settings.
    pub fn report_stop(&mut self, store: &mut Store) -> Result<()> {
        let mut step = self.step(store);
        let (revision, state) = step.head()?;
        let Phase::Stopped(stop) = state.control().phase() else {
            return Ok(());
        };
        let files = match step.store.head_root().map_err(store_error)?.1 {
            Some(root) => step
                .store
                .tree_map(SCOPE, &root)
                .map_err(store_error)?
                .files
                .len(),
            None => 0,
        };
        step.emit(Event::Stopped {
            reason: &super::stop_words(stop, state.step_limit()),
            steps: state.control().iterations(),
            revision,
            files,
            complete: stop == Stop::Complete,
        });
        // A resting session holds no turn in memory (a host may keep many open).
        self.head = None;
        Ok(())
    }
    /// Resets transient retry policy for a new host-driven run, not nested restarts.
    pub fn begin_run(&mut self) {
        self.until_unknown = false;
        self.retries = 0;
        // A host may have replaced the store (a first request retried in a fresh one).
        self.head = None;
    }
    /// Retains a state patch at a safe boundary.
    pub fn set_state(&mut self, store: &mut Store, patch: &Value) -> Result<u64> {
        if store.head_revision().map_err(store_error)? == 0 {
            return Err(
                "the session has no turn yet; send its first state with the first prompt".into(),
            );
        }
        self.step(store).commit_state(patch)
    }
    /// Decides and commits the next local transition, or returns an owned host need.
    pub fn next(&mut self, store: &mut Store) -> Result<Need> {
        let mut step = self.step(store);
        let (revision, state) = step.head()?;
        step.next_need(revision, &state)
    }
    /// Starts a turn; a summary may be requested before its first step commits.
    /// The pictures that come with the next prompt (what the user attached to their
    /// message, as a model is shown it): the line its text is to end with
    /// (`driver::pictures_line`; none: no line), by which a request finds them. Each is a
    /// JPEG within `broker::PICTURE_SIDE` and `PICTURE_BYTES`; any other, and those past
    /// the first `driver::ATTACHED_SHOWN`, are left out. Called for every prompt: one
    /// without pictures forgets the last one's.
    pub fn attach_pictures<'a>(&mut self, pictures: impl IntoIterator<Item = &'a [u8]>) -> String {
        self.fresh_pictures.clear();
        for bytes in pictures {
            if self.fresh_pictures.len() == crate::driver::ATTACHED_SHOWN {
                break;
            }
            if crate::broker::picture_refusal(bytes).is_some() {
                continue;
            }
            let digest = crate::artifact::object_digest(bytes);
            if !self.fresh_pictures.iter().any(|(kept, _)| *kept == digest) {
                self.fresh_pictures.push((digest, bytes.to_vec()));
            }
        }
        let digests: Vec<String> = self
            .fresh_pictures
            .iter()
            .map(|(digest, _)| digest.clone())
            .collect();
        crate::driver::pictures_line(&digests)
    }

    /// A prompt started again in another store (a session's first request, retried in
    /// a fresh one) takes its pictures with it: read from `store`, which kept them, for
    /// the start that follows (`attach_pictures`).
    pub fn carry_pictures(&mut self, store: &Store, prompt: &str) {
        let kept: Vec<Vec<u8>> = crate::driver::attached(prompt)
            .into_iter()
            .filter_map(|digest| store.picture_bytes(digest))
            .collect();
        self.attach_pictures(kept.iter().map(|bytes| &bytes[..]));
    }

    pub fn start(
        &mut self,
        store: &mut Store,
        prompt: String,
        start: Start,
        state: Option<StartState>,
    ) -> Result<Need> {
        let mut step = self.step(store);
        let config = step.settings()?;
        let route = step.session_route(&config.provider, Some(&config.model))?;
        let budget = step.history_room(&config, &route);
        step.start_need(prompt, start, state, config, route, budget)
    }
    /// Delivers an answer only after the host has emitted the need's preview events
    /// and retained its receipt. The returned need may continue nested work.
    pub fn deliver(&mut self, store: &mut Store, answer: Answer) -> Result<Need> {
        let mut retries = self.retries;
        let mut step = self.step(store);
        match answer {
            Answer::Model { need, sent } => {
                let result = step.model_delivered(*need, sent, &mut retries);
                self.retries = retries;
                result
            }
            Answer::Ran { need, ran } => {
                step.tool_ran(*need, *ran)?;
                Ok(Need::Continue)
            }
            Answer::App {
                need,
                outcome,
                waiting,
            } => {
                step.app_answered(*need, outcome, waiting)?;
                Ok(Need::Continue)
            }
            Answer::Summary { need, summary } => {
                let (revision, state) = step.head()?;
                step.summary_done(revision, &state, *need, summary)
            }
            Answer::Waited(backoff) => step.after_backoff(backoff),
            Answer::Pack { idle, end } => Ok(match step.pack_idle_done(end) {
                Some(follow) => Need::FollowUp { idle, follow },
                None => Need::Stopped(Stop::Complete),
            }),
            Answer::FollowUp {
                idle,
                follow,
                waited,
            } => step.follow_up_done(idle, follow, waited),
            Answer::Stopped(stop) => {
                let (revision, _) = step.head()?;
                step.stopped_next(revision, stop)
            }
        }
    }
}

/// Whether the head's model request comes after more than the session's first prompt
/// (so a point before it can be gone back to).
pub(crate) fn after_first(state: &TurnContinuation) -> Result<bool> {
    Ok(state.transcript_ref().map_err(turn_error)?.messages.len() > 1)
}

pub enum Retry {
    InPlace(Need),
    FreshStore { prompt: String },
}

pub enum Answer {
    Model {
        need: Box<ModelNeed>,
        sent: ModelSent,
    },
    Ran {
        need: Box<RunCall>,
        ran: Box<ToolRan>,
    },
    App {
        need: Box<AppNeed>,
        outcome: crate::Result<DispatchOutcome>,
        waiting: Option<String>,
    },
    Summary {
        need: Box<SummaryNeed>,
        summary: Option<String>,
    },
    Waited(Backoff),
    Pack {
        idle: PackIdle,
        end: PackEnd,
    },
    FollowUp {
        idle: PackIdle,
        follow: FollowUp,
        waited: bool,
    },
    Stopped(Stop),
}
