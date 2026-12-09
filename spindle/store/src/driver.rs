//! The turn driver: what a turn needs from its host next, decided from the committed
//! head, and what it does with the host's answer. Store reads/commits, repeatable host
//! facts and semantic events only; sends, execution, clocks and waits belong to the host.
#[path = "agent/app_tools.rs"]
pub mod app_tools;
#[path = "task_tool.rs"]
pub mod task_tool;
#[path = "driver_types.rs"]
mod types;
pub use types::*;
#[path = "driver_api.rs"]
mod api;
/// The allowance of a compaction's summary request, and the longest summary kept (about
/// six bytes per token of it): each compaction leaves room for one.
pub(crate) const SUMMARY_TOKENS: u64 = 8192;
pub(crate) const SUMMARY_BYTES: usize = SUMMARY_TOKENS as usize * 6;
/// The output a summary request asks for: as much as any request on the session's
/// route asks (`Route::sent_tokens`: the history budget leaves the model's window that
/// much beside a history, and the text summarized is no longer than that budget), at
/// most `SUMMARY_TOKENS`, so a model that thinks first has room to.
pub(crate) fn summary_tokens(reply: u32) -> u64 {
    u64::from(reply).clamp(1, SUMMARY_TOKENS)
}
// Model-written compaction: for the hosts that ask a model for its summary.
#[cfg(any(feature = "agent", feature = "embedded"))]
#[path = "driver_summary.rs"]
mod summary;
use crate::artifact::Stage;
use crate::rewind::RewindTargetKind;
use crate::transition::{EffectIntent, Proposal};
use crate::turn::{Action, ENGINE, execution_id, new_intents};
use crate::workspace::{Entry, Tree};
use crate::{Command, Store};
use api::Step;
pub use api::*;
use app_tools::AppAnswer;
use dext_core::model::PreparedRequest;
use dext_core::recovery::Contract;
use dext_core::turn::{Phase, Stop};
use dext_transcript::checkpoint::TranscriptCheckpoint;
use dext_transcript::{Block, Message};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(any(feature = "agent", feature = "embedded"))]
pub(crate) use summary::*;
pub type Result<T> = std::result::Result<T, String>;
const SCOPE: &str = "operator";
const ROUTE: &str = "spindle-cli-v1";
const MODEL_IMPLEMENTATION: &str = "dext-provider-v1";
const MAX_PROVIDER_RETRIES: u32 = 6;
const MAX_DROPPED_RETRIES: u32 = 3;
pub const DROPPED: u16 = 0;
/// The status a request is recorded refused with when no connection could be made: it
/// was never sent, so it is a known outcome (599 is the informal "network connect
/// timeout" status; a store keeps only HTTP-range statuses).
pub const UNREACHED: u16 = 599;
/// Automatic retries of a request no connection could be made for (after 1, 2 and 4 s).
const MAX_UNREACHED_RETRIES: u32 = 3;
const MAX_RETRY_WAIT: Duration = Duration::from_secs(300);
const COMPACT_KEEP_SHARE: usize = 4;
/// A model summary under this many bytes, for a dropped part over eight times as
/// long, is too thin to stand alone (the summary asks for up to about 1,500 words).
const THIN_SUMMARY: usize = 2048;
pub(crate) const COMPACTED: &str =
    "[Earlier conversation compacted by spindle to stay within session limits]";
pub(crate) const COMPACTED_TRAILER: &str =
    "The workspace files are current; inspect them rather than relying on this summary.";
pub(crate) const CURRENT_REQUEST: &str = "(the current request follows verbatim)";
/// The most a background task's file changes may come to for its report to merge them
/// into the session's workspace; over it, they stay in the task's own session.
const MAX_TASK_MERGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_TASK_MERGE_PATHS: usize = 8192;
/// A notes file the model keeps in the workspace: carried into every compaction summary
/// (`workspace_notes`), as much of it as `NOTES_KEPT` holds.
const NOTES_FILES: [&str; 2] = ["NOTES.md", "notes.md"];
const NOTES_KEPT: usize = 6 * 1024;
/// How many top-level workspace entries a compaction summary names.
const LISTED_ENTRIES: usize = 40;
use crate::Error;
use crate::broker::{DispatchOutcome, DispatchRequest};
use crate::completion::Attempt;
use crate::transition::Observation;
use crate::turn::receipt_binding;
use dext_core::model::ModelWait;

use dext_transcript::checkpoint::NativeResponse;
use dext_transcript::turn::{Effect, TurnContinuation};
use std::time::Duration;

/// The pending model request the turn sends next, checked and announced.
pub struct ModelNeed {
    /// The request's effect id.
    pub id: String,
    pub intent_revision: u64,
    pub request: DispatchRequest,
    /// A fresh send: the route to resolve credentials for, before anything is
    /// reserved (so a missing login never strands a reserved request). None when an
    /// attempt is reserved already: its outcome is settled from the store, never sent.
    pub route: Option<Route>,
}

/// What a refused or dropped request comes to when it is sent again: after `wait`,
/// compacting the history first when it did not fit (`compact`). A stop during the
/// wait ends the turn with `stopped`.
pub struct Backoff {
    pub wait: Duration,
    pub compact: bool,
    pub stopped: String,
}

/// What the host's send of a `ModelNeed` came to.
pub struct ModelSent {
    pub outcome: std::result::Result<DispatchOutcome, ModelFailure>,
    /// Live text was shown while the reply streamed (a preview of it).
    pub streamed: bool,
    /// The send was cut short to read queued messages first: the point the request
    /// is prepared again from.
    pub cut: Option<u64>,
    /// A provider refusal's detail, as the transport kept it.
    pub rejection: Option<Rejection>,
}

impl Step<'_> {
    /// The model request the head waits on: for a fresh send, its endpoint is still
    /// the route's, is one a request may go to (`Env::endpoint_allowed`), and the
    /// budget allows it (all refuse before reservation, so nothing is recorded as
    /// sent and it goes once they are fixed), and `ModelStep` announces it.
    pub fn model_need(&mut self, revision: u64, state: &TurnContinuation) -> Result<ModelNeed> {
        let Some(Effect::Model { id, waiting }) = state
            .pending_effects()
            .map_err(turn_error)?
            .into_iter()
            .next()
        else {
            return Err("no pending model request".into());
        };
        let (intent_revision, intent) = self.intent(&id)?;
        let existing = self.store.attempt_for(&id).map_err(store_error)?;
        let identity = waiting.request().identity().clone();
        let route = if existing.is_none() {
            let route = self.session_route(&identity.provider, Some(&identity.model))?;
            if route.endpoint != identity.endpoint {
                return Err(format!(
                    "the `{}` endpoint changed to {} since this request was prepared for {}. \
                     Nothing was sent. `spindle retry` prepares it again for the new address; \
                     or restore the address",
                    route.provider, route.endpoint, identity.endpoint
                ));
            }
            if !self.env.endpoint_allowed(&route.endpoint) {
                return Err(address_refused(&route.provider));
            }
            self.check_budget(waiting.request())?;
            self.emit(Event::ModelStep {
                provider: &route.provider,
                model: &identity.model,
                step: state.control().iterations(),
            });
            Some(route)
        } else {
            None
        };
        let attempt = existing.unwrap_or(Attempt {
            id: format!("a:{id}"),
            effect: id.clone(),
            owner_epoch: self.store.epoch(),
            implementation: MODEL_IMPLEMENTATION.into(),
            grant_reference: "dext-login".into(),
        });
        let request = DispatchRequest {
            scope: SCOPE.into(),
            owner_epoch: self.store.epoch(),
            expected_revision: revision,
            intent_revision,
            intent,
            attempt,
        };
        Ok(ModelNeed {
            id,
            intent_revision,
            request,
            route,
        })
    }

    /// What `need`'s send came to, in the turn: a reply is adopted (the step commits
    /// it); a refusal is recorded, and it or a drop is returned for the caller's
    /// recovery (`recover_rejection`); a cut prepares the request again from the point
    /// before it, where the queued messages are read first.
    pub fn model_sent(&mut self, need: ModelNeed, sent: ModelSent) -> Result<ModelNext> {
        let ModelNeed {
            id,
            intent_revision,
            request,
            ..
        } = need;
        if sent.streamed && sent.outcome.is_err() {
            self.emit(Event::ModelText { text: "" });
        }
        if let Some(point) = sent.cut {
            self.emit(Event::ReplyCut);
            return self.retry_in_place(Some(point)).map(ModelNext::Need);
        }
        let reused = matches!(sent.outcome, Ok(DispatchOutcome::Reused(_)));
        let bytes = match sent.outcome {
            Ok(DispatchOutcome::Recorded(bytes)) => bytes,
            Ok(DispatchOutcome::Reused(bytes)) => {
                self.emit(Event::ResponseReused);
                bytes
            }
            Ok(DispatchOutcome::Reconcile) => {
                // A refusal recorded before a stop or crash is still a known outcome.
                if let Some((status, body)) = self
                    .store
                    .rejection(&request.attempt.id)
                    .map_err(store_error)?
                {
                    return Ok(ModelNext::Retry(Rejection {
                        status,
                        retry_after: self
                            .store
                            .retry_delay(&request.attempt.id)
                            .map_err(store_error)?,
                        body,
                    }));
                }
                // A session that chose to resend these sends it again, as a dropped
                // connection is (bounded, and counted as possibly billed).
                if self.settings()?.resend_unknown {
                    return Ok(ModelNext::Retry(Rejection {
                        status: DROPPED,
                        retry_after: None,
                        body: "the model request in flight when spindle stopped has an \
                               unknown outcome"
                            .into(),
                    }));
                }
                return Err(
                    "the model request in flight when spindle stopped has an unknown \
                    outcome (it may have been billed). Run `spindle retry` to re-run it from \
                    the point before the request."
                        .into(),
                );
            }
            Err(ModelFailure::Http(status)) => {
                let rejection = sent.rejection.unwrap_or(Rejection {
                    status,
                    ..Default::default()
                });
                // A refusal is a known outcome: no reply to adopt.
                self.store
                    .record_rejection_with_delay(
                        &request.attempt.id,
                        status,
                        &rejection.body,
                        rejection.retry_after,
                    )
                    .map_err(store_error)?;
                return Ok(ModelNext::Retry(rejection));
            }
            // A drop is unknown, not a refusal. Backoff requires explicit resend consent.
            Err(ModelFailure::Dropped(error)) => {
                return Ok(ModelNext::Retry(Rejection {
                    status: DROPPED,
                    retry_after: None,
                    body: error,
                }));
            }
            Err(error) => {
                return Err(format!(
                    "{}. The request is recorded as sent with an unknown outcome; \
                     run `spindle retry` to re-run it.",
                    error.text()
                ));
            }
        };
        let (revision, state) = self.head()?;
        let (proposal, response, after) = self
            .adoption(revision, &state, &request.attempt.id, &bytes)
            .map_err(unadoptable)?;
        let committed = self
            .store
            .commit_turn_receipt(
                &proposal,
                &receipt_binding(&request.attempt, intent_revision, &request.intent, &bytes),
            )
            .map_err(|error| match error {
                // The same reply is refused again on every continue: retry asks anew.
                Error::Invalid | Error::TooLarge { .. } => unadoptable(store_error(error)),
                error => store_error(error),
            })?;
        self.committed(committed, after);
        let thought = crate::protocol::thought_of(&response.blocks);
        if !thought.is_empty() {
            self.emit(Event::ModelThought { text: &thought });
        }
        let text = text_of(&response.blocks);
        if sent.streamed {
            self.emit(Event::ModelText { text: "" });
        } else if !text.trim().is_empty() {
            self.emit(Event::ModelText { text: &text });
        }
        let usage = response.usage;
        let prompt = usage.input + usage.cache_read + usage.cache_create;
        self.emit(Event::Usage {
            input: prompt,
            output: usage.output,
        });
        // What the provider counted of this request and its reply (nothing from one that
        // says nothing, unless it said the window filled), for the next request to be
        // measured by (`filled_window`).
        self.driver.filled = filled_by(&response);
        self.driver.filled_known = true;
        // A reply adopted from the store was counted when it was recorded.
        if !reused {
            self.note_cost(Counted::Reply(&id));
        }
        Ok(ModelNext::Adopted)
    }

    /// The step that adopts `bytes`, the reply recorded for the head's model request
    /// under `attempt`, and that reply; Err says why it cannot be adopted (the engine or
    /// the store refuses it, the same way every time). Nothing is committed.
    pub(crate) fn adoption(
        &mut self,
        revision: u64,
        state: &TurnContinuation,
        attempt: &str,
        bytes: &[u8],
    ) -> Result<(Proposal, NativeResponse, TurnContinuation)> {
        let recorded = ModelWait::restore(bytes).map_err(|_| "invalid recorded response")?;
        let response = recorded
            .response()
            .and_then(|bytes| NativeResponse::restore(bytes).ok())
            .ok_or("invalid recorded response")?;
        let after = state.apply_model(&recorded, ROUTE).map_err(turn_error)?;
        let proposal = self.proposal(
            format!("adopt-r{revision}"),
            Observation::Receipt(attempt.into()),
            revision,
            state,
            &after,
        )?;
        crate::fits(proposal.continuation.len()).map_err(store_error)?;
        Ok((proposal, response, after))
    }

    /// Whether a refused request (or one whose connection dropped) is sent again, and
    /// after how long, announced with `ProviderRetry`; otherwise the turn stops with what
    /// the provider said. A refusal is sent again when it is transient, when the history
    /// did not fit the model's window (compacted first), when it states a lower output
    /// limit (learned, and asked for) or when it refuses the pictures the request showed
    /// (sent again without them). Drops require explicit resend consent and have
    /// their own bounded backoff. Never the session's first request (nothing to send
    /// it again from) nor past the retry caps.
    pub fn backoff(&mut self, rejection: Rejection, attempts: &mut u32) -> Result<Backoff> {
        let status = rejection.status;
        if status == DROPPED {
            return self.backoff_drop(rejection, attempts);
        }
        let overflow = context_overflow(status, &rejection.body);
        // A ChatGPT plan's refusal (its usage limit among them, a 429) is final, as are
        // Z.ai's balance and Coding Plan refusals (also 429s).
        let plan_refused = dext_core::recovery::chatgpt_plan_refusal(&rejection.body).is_some()
            || zai_refusal(&rejection.body).is_some();
        let unreached = status == UNREACHED;
        // Cloudflare's 520-527 (but 526, a bad certificate) say the provider behind it
        // did not answer as it should, for now.
        let transient = !plan_refused
            && matches!(
                status,
                408 | 409 | 425 | 429 | 500 | 502 | 503 | 504 | 520..=525 | 527 | 529 | UNREACHED
            );
        // A refusal that states the model's output limit: remember it and ask for less.
        let lowered = (|| -> Result<bool> {
            let config = self.settings()?;
            let route = self.session_route(&config.provider, Some(&config.model))?;
            let sent = route.sent_tokens;
            let Some(limit) = stated_output_limit(status, &rejection.body, sent) else {
                return Ok(false);
            };
            self.remember_limit(&route, limit)?;
            let after = self.session_route(&config.provider, Some(&config.model))?;
            Ok(after.sent_tokens < sent)
        })()?;
        // A refusal of images, of a request that showed a result's picture: the model
        // takes none, whatever the catalog says. This driver shows it no more of them.
        let blind = self
            .driver
            .showed_pictures
            .load(std::sync::atomic::Ordering::Relaxed)
            && refuses_images(status, &rejection.body);
        if blind {
            let config = self.settings()?;
            self.driver.no_pictures = Some((config.provider, config.model));
        }
        let said = clip(&rejection.body, 600);
        let said = if said.is_empty() {
            String::new()
        } else {
            format!(": {said}")
        };
        let tried = if *attempts > 0 {
            format!(" after {} automatic retries", *attempts)
        } else {
            String::new()
        };
        if unreached && *attempts >= MAX_UNREACHED_RETRIES {
            return Err(format!(
                "{}{said}{tried}. Nothing was sent; once the provider is reachable, `spindle \
                 continue` sends the request.",
                http_error(status)
            ));
        }
        if !(overflow || transient || lowered || blind) || *attempts >= MAX_PROVIDER_RETRIES {
            let refused = plan_limit(&rejection.body).unwrap_or_else(|| http_error(status));
            return Err(format!(
                "{refused}{said}. It was refused before any reply{tried}; `spindle retry` sends the request again.",
            ));
        }
        // The session's first request has no earlier point to send it again from.
        if self
            .store
            .rewind_targets(SCOPE)
            .map_err(store_error)?
            .is_empty()
        {
            if unreached {
                return Err(format!(
                    "{}{said}. Nothing was sent; once the provider is reachable, `spindle \
                     retry` sends the session's first request.",
                    http_error(status)
                ));
            }
            return Err(format!(
                "{}{said}. The session's first request was refused before any reply{tried}; \
                 `spindle retry` sends it again.",
                http_error(status)
            ));
        }
        *attempts += 1;
        let wait = if overflow || lowered || blind {
            Duration::ZERO
        } else if unreached {
            // A provider that is down: tried again soon, then the turn says so.
            Duration::from_secs(1 << (*attempts - 1))
        } else {
            rejection
                .retry_after
                .unwrap_or(Duration::from_secs(2u64 << (*attempts).min(5)))
                .min(MAX_RETRY_WAIT)
        };
        self.emit(Event::ProviderRetry {
            status,
            seconds: wait.as_secs(),
            attempt: *attempts,
            compacting: overflow,
        });
        Ok(Backoff {
            wait,
            compact: overflow,
            stopped: "stopped while waiting to retry the provider request".into(),
        })
    }

    /// Unknown outcomes may be billed twice; only explicit session consent permits
    /// bounded automatic retries. Manual retry remains available without that consent.
    fn backoff_drop(&mut self, dropped: Rejection, attempts: &mut u32) -> Result<Backoff> {
        let stop = |tried: u32| {
            format!(
                "{}{}. The request is recorded as sent with an unknown outcome (it may have \
                 been billed); `spindle retry` sends it again.",
                dropped.body,
                if tried > 0 {
                    format!(" after {tried} automatic retries")
                } else {
                    String::new()
                }
            )
        };
        if self.driver.until_unknown
            || !self.settings()?.resend_unknown
            || *attempts >= MAX_DROPPED_RETRIES
            || self
                .store
                .rewind_targets(SCOPE)
                .map_err(store_error)?
                .is_empty()
        {
            return Err(stop(*attempts));
        }
        *attempts += 1;
        let wait = Duration::from_secs(1 << (*attempts - 1));
        self.emit(Event::ProviderRetry {
            status: DROPPED,
            seconds: wait.as_secs(),
            attempt: *attempts,
            compacting: false,
        });
        Ok(Backoff {
            wait,
            compact: false,
            stopped: stop(*attempts - 1),
        })
    }

    /// The wait is over: the request is prepared again from the point before it
    /// (compacting first when the history did not fit).
    pub fn after_backoff(&mut self, backoff: Backoff) -> Result<Need> {
        self.driver.compact_next |= backoff.compact;
        self.retry_in_place(None)
    }
}

/// The next tool step either committed a guard/refusal, needs a native runner, or
/// needs the app. Runner selection and execution belong to the host.
pub enum ToolNeed {
    Committed,
    Run(Box<RunCall>),
    Ask(Box<AppNeed>),
    Task(Box<AppNeed>),
    Tasks(Vec<AppNeed>),
}

pub struct RunCall {
    pub id: String,
    pub call: dext_core::response::ToolCall<Value>,
    pub intent_revision: u64,
    pub intent: EffectIntent,
    pub existing: Option<Attempt>,
    pub config: Settings,
}

pub struct AppNeed {
    pub id: String,
    pub call_id: String,
    pub call: dext_core::response::ToolCall<Value>,
    pub request: DispatchRequest,
    pub app: AppDispatch,
}

pub struct ToolRan {
    pub request: DispatchRequest,
    pub helper: [u8; 32],
    pub outcome: crate::Result<DispatchOutcome>,
}

impl Step<'_> {
    pub fn tool_need(
        &mut self,
        revision: u64,
        state: &TurnContinuation,
    ) -> Result<Option<ToolNeed>> {
        let config = self.settings()?;
        let effects = state.pending_effects().map_err(turn_error)?;
        // After the user's stop no call of the batch starts (each is refused below).
        let halted = self.inbox.interrupted()
            || match effects.first() {
                Some(Effect::Tool { id, .. }) => self.batch_stopped(id)?,
                _ => false,
            };
        let mut batch = Vec::new();
        for effect in effects.iter().filter(|_| !halted) {
            let Effect::Tool { id, call } = effect else {
                break;
            };
            if call.name != "task"
                || self.env.refusal(&config, &call.name, &call.input).is_some()
                || state.guard_tool(id).map_err(turn_error)?.is_some()
            {
                break;
            }
            let existing = self.store.attempt_for(id).map_err(store_error)?;
            let Some(app) = self
                .env
                .app_dispatch(&config, &call.name, existing.as_ref())
            else {
                break;
            };
            let (intent_revision, intent) = self.intent(id)?;
            let attempt = existing.unwrap_or(Attempt {
                id: format!("a:{id}"),
                effect: id.clone(),
                owner_epoch: self.store.epoch(),
                implementation: crate::broker::app_label(&hex(&app.helper)),
                grant_reference: "spindle-app-tool".into(),
            });
            batch.push(AppNeed {
                id: id.clone(),
                call_id: self.store.call_id(id).map_err(store_error)?,
                call: call.clone(),
                app,
                request: DispatchRequest {
                    scope: SCOPE.into(),
                    owner_epoch: self.store.epoch(),
                    expected_revision: revision,
                    intent_revision,
                    intent,
                    attempt,
                },
            });
        }
        if batch.len() > 1 && !self.driver.until_unknown {
            for need in &batch {
                if self
                    .store
                    .attempt_for(&need.id)
                    .map_err(store_error)?
                    .is_none()
                {
                    self.emit(Event::ToolCall {
                        id: &need.call.id,
                        name: &need.call.name,
                        input: &need.call.input,
                    });
                }
            }
            return Ok(Some(ToolNeed::Tasks(batch)));
        }
        for effect in effects {
            let Effect::Tool { id, call } = effect else {
                continue;
            };
            let (intent_revision, intent) = self.intent(&id)?;
            let existing = self.store.attempt_for(&id).map_err(store_error)?;
            let config = self.settings()?;
            if existing.is_none() {
                // The user stopped the turn (now, or before a reopen, as an earlier call of
                // this batch records): this call never starts, and says so.
                if halted || self.batch_stopped(&id)? {
                    let reason = STOPPED_BEFORE.to_string();
                    let after = state.refuse_tool(&id, &reason).map_err(turn_error)?;
                    self.commit_action(
                        format!("refuse-r{revision}"),
                        &Action::Refuse {
                            effect: id,
                            reason: reason.clone(),
                        },
                        state,
                        after,
                    )?;
                    self.emit(Event::ToolCall {
                        id: &call.id,
                        name: &call.name,
                        input: &call.input,
                    });
                    self.emit(Event::ToolRefused { reason: &reason });
                    return Ok(Some(ToolNeed::Committed));
                }
                if let Some(after) = state.guard_tool(&id).map_err(turn_error)? {
                    self.commit_action(
                        format!("guard-r{revision}"),
                        &Action::Guard { effect: id },
                        state,
                        after,
                    )?;
                    self.emit(Event::ToolCall {
                        id: &call.id,
                        name: &call.name,
                        input: &call.input,
                    });
                    self.emit(Event::ToolSkipped);
                    return Ok(Some(ToolNeed::Committed));
                }
                // Calls of one batch run in order, each over the workspace the call before
                // it left (the broker runs over the scope head), so none is refused as stale.
                let refusal = self.env.refusal(&config, &call.name, &call.input);
                if let Some(reason) = refusal {
                    let after = state.refuse_tool(&id, &reason).map_err(turn_error)?;
                    self.commit_action(
                        format!("refuse-r{revision}"),
                        &Action::Refuse {
                            effect: id,
                            reason: reason.clone(),
                        },
                        state,
                        after,
                    )?;
                    self.emit(Event::ToolCall {
                        id: &call.id,
                        name: &call.name,
                        input: &call.input,
                    });
                    self.emit(Event::ToolRefused { reason: &reason });
                    return Ok(Some(ToolNeed::Committed));
                }
                self.emit(Event::ToolCall {
                    id: &call.id,
                    name: &call.name,
                    input: &call.input,
                });
            }
            if let Some(app) = self
                .env
                .app_dispatch(&config, &call.name, existing.as_ref())
            {
                let attempt = existing.unwrap_or(Attempt {
                    id: format!("a:{id}"),
                    effect: id.clone(),
                    owner_epoch: self.store.epoch(),
                    implementation: crate::broker::app_label(&hex(&app.helper)),
                    grant_reference: "spindle-app-tool".into(),
                });
                let request = DispatchRequest {
                    scope: SCOPE.into(),
                    owner_epoch: self.store.epoch(),
                    expected_revision: revision,
                    intent_revision,
                    intent,
                    attempt,
                };
                let task = call.name == "task";
                let need = Box::new(AppNeed {
                    call_id: self.store.call_id(&id).map_err(store_error)?,
                    id,
                    call,
                    request,
                    app,
                });
                return Ok(Some(if task {
                    ToolNeed::Task(need)
                } else {
                    ToolNeed::Ask(need)
                }));
            }
            return Ok(Some(ToolNeed::Run(Box::new(RunCall {
                id,
                call,
                intent_revision,
                intent,
                existing,
                config,
            }))));
        }
        Ok(None)
    }

    pub fn tool_ran(&mut self, need: RunCall, ran: ToolRan) -> Result<()> {
        let RunCall {
            id,
            call,
            intent_revision,
            ..
        } = need;
        let request = ran.request;
        let bytes = match ran.outcome {
            Ok(DispatchOutcome::Recorded(bytes)) => bytes,
            Ok(DispatchOutcome::Reused(bytes)) => {
                self.emit(Event::ToolCall {
                    id: &call.id,
                    name: &call.name,
                    input: &call.input,
                });
                self.emit(Event::ToolReused);
                bytes
            }
            Ok(DispatchOutcome::Reconcile) if request.attempt.owner_epoch < self.store.epoch() => {
                self.emit(Event::ToolCall {
                    id: &call.id,
                    name: &call.name,
                    input: &call.input,
                });
                self.emit(Event::ToolInterrupted);
                self.store
                    .seal_interrupted_strict_with_digest(&request, ran.helper)
                    .map_err(store_error)?
            }
            Ok(DispatchOutcome::Reconcile) => {
                return Err("a command's outcome is unknown; run `spindle continue`".into());
            }
            // The user's stop ended the call before anything about it was recorded: its
            // dispatch has returned, so it is recorded as stopped (a known outcome) and
            // never runs again; one never reserved did not start at all.
            Err(Error::Cancelled) if self.inbox.interrupted() => {
                let reserved = self.store.attempt_for(&id).map_err(store_error)?;
                match reserved {
                    Some(attempt) if attempt.id == request.attempt.id => self
                        .store
                        .seal_stopped_with_digest(&request, ran.helper)
                        .map_err(|error| {
                            format!(
                                "the stopped tool call could not be recorded: {}. Run \
                                 `spindle continue` to record it as not completed.",
                                store_error(error)
                            )
                        })?,
                    Some(_) => return Err("the stopped tool call holds another attempt".into()),
                    None => {
                        let (revision, state) = self.head()?;
                        let reason = STOPPED_BEFORE.to_string();
                        let after = state.refuse_tool(&id, &reason).map_err(turn_error)?;
                        self.commit_action(
                            format!("refuse-r{revision}"),
                            &Action::Refuse { effect: id, reason },
                            &state,
                            after,
                        )?;
                        self.emit(Event::ToolRefused {
                            reason: STOPPED_BEFORE,
                        });
                        return Ok(());
                    }
                }
            }
            Err(error) => {
                return Err(format!(
                    "the tool call failed to run: {}. Run `spindle continue` to record it \
                 as not completed.",
                    store_error(error)
                ));
            }
        };
        let block: Block =
            serde_json::from_slice(&bytes).map_err(|_| "invalid recorded command result")?;
        if let Block::ToolResult {
            content, is_error, ..
        } = &block
        {
            if call.name == "show"
                && is_error != &Some(true)
                && let Some(items) = display_of(content)
            {
                self.emit(Event::Display { items: &items });
            }
            self.emit(Event::ToolResult {
                content,
                failed: is_error == &Some(true),
            });
        }
        let (revision, state) = self.head()?;
        let after = state.apply_tool(&id, vec![block]).map_err(turn_error)?;
        let mut proposal = self.proposal(
            format!("adopt-r{revision}"),
            Observation::Receipt(request.attempt.id.clone()),
            revision,
            &state,
            &after,
        )?;
        proposal.workspace = self
            .store
            .workspace_receipt(&request.attempt.id)
            .map_err(store_error)?;
        let committed = self
            .store
            .commit_turn_workspace_receipt(
                &proposal,
                &receipt_binding(&request.attempt, intent_revision, &request.intent, &bytes),
                ran.helper,
            )
            .map_err(store_error)?;
        self.committed(committed, after);
        // A script's nested model calls (run_code's, and bash's through the runner's
        // bridge) are counted with the call that ran it.
        if matches!(call.name.as_str(), "run_code" | "bash") {
            self.note_cost(Counted::Script(&request.attempt.id));
        }
        Ok(())
    }
}

impl Step<'_> {
    pub fn app_need(&mut self, need: &AppNeed) -> crate::Result<crate::broker::AppReservation> {
        let reservation = self.store.reserve_app_call(
            &need.request,
            &std::sync::atomic::AtomicBool::new(self.inbox.interrupted()),
            &need.app.helper,
        )?;
        if let crate::broker::AppReservation::Reserved { call, again: true } = &reservation {
            self.emit(Event::ToolCall {
                id: &call.id,
                name: &call.name,
                input: &call.input,
            });
        }
        Ok(reservation)
    }

    pub fn record_app_answer(
        &mut self,
        need: &AppNeed,
        answer: AppAnswer,
    ) -> crate::Result<DispatchOutcome> {
        let result = |content: String| crate::broker::AppResult {
            content,
            success: false,
            writes: vec![],
            deletes: vec![],
            links: vec![],
            directories: vec![],
            state: None,
            details: None,
            picture: None,
            max_output: need.app.max_output,
        };
        let answer = match answer {
            AppAnswer::Result {
                content,
                failed,
                writes,
                deletes,
                links,
                directories,
                state,
                details,
                picture,
            } => crate::broker::AppResult {
                content,
                success: !failed,
                writes,
                deletes,
                links,
                directories,
                state: state.map(|patch| patch.to_string().into_bytes()),
                details: details.map(|details| details.to_string().into_bytes()),
                picture,
                max_output: need.app.max_output,
            },
            AppAnswer::Unknown(note) => result(app_tools::unknown_text(&note)),
            AppAnswer::NoAnswer => result(app_tools::no_answer_text(need.app.timeout)),
            AppAnswer::Stopped => return Err(Error::Cancelled),
        };
        self.store
            .record_app_answer(&need.request, &need.app.helper, answer)
    }

    pub fn app_answered(
        &mut self,
        need: AppNeed,
        outcome: crate::Result<DispatchOutcome>,
        waiting: Option<String>,
    ) -> Result<bool> {
        let AppNeed {
            id,
            call_id,
            call,
            request,
            app,
        } = need;
        let task = call.name == "task";
        let bytes = match outcome {
            Ok(DispatchOutcome::Recorded(bytes)) => bytes,
            Ok(DispatchOutcome::Reused(bytes)) => {
                self.emit(Event::ToolCall {
                    id: &call.id,
                    name: &call.name,
                    input: &call.input,
                });
                self.emit(Event::ToolReused);
                bytes
            }
            Ok(DispatchOutcome::Reconcile) => {
                return Err("an app tool call's answer is missing; run `spindle continue`".into());
            }
            Err(Error::Cancelled) if task => {
                let task_dir = self.env.task_place(&id);
                return Err(match waiting {
                    Some(why) => format!(
                        "the task cannot go on by itself: {why}. Settle it in its own session \
                         ({}), then continue this one.",
                        task_dir
                    ),
                    None => "stopped while the task was running; continue resumes it".into(),
                });
            }
            // A failure that asking again would only repeat: the call is recorded as
            // failed (a known outcome), so the turn goes on, and can be retried or
            // rewound, rather than wait on a call that never settles. (A stop is not one:
            // continue asks the app again.)
            Err(error @ (Error::Invalid | Error::TooLarge { .. })) => {
                let why = format!("The answer could not be kept: {}.", store_error(error));
                match self.failed_app_call(&id, &request, &app, why)? {
                    Some(bytes) => bytes,
                    None => return Ok(true),
                }
            }
            Err(Error::Cancelled) => {
                return Err(format!(
                    "stopped while the app was answering `{}`; continue asks it again",
                    call.name
                ));
            }
            Err(error) => {
                return Err(format!(
                    "the {} call failed: {}. Run `spindle continue` to ask again.",
                    if task { "task" } else { "app tool" },
                    store_error(error)
                ));
            }
        };
        let block: Block =
            serde_json::from_slice(&bytes).map_err(|_| "invalid recorded app tool result")?;
        if let Block::ToolResult {
            content, is_error, ..
        } = &block
        {
            self.emit(Event::ToolResult {
                content,
                failed: is_error == &Some(true),
            });
        }
        if let Some(bytes) = self
            .store
            .app_details(&request.attempt.id)
            .map_err(store_error)?
        {
            let details: Value =
                serde_json::from_slice(&bytes).map_err(|_| "invalid app details")?;
            self.emit(Event::AppToolDetails {
                call: &call_id,
                details: &details,
            });
        }
        let (revision, state) = self.head()?;
        let after = state.apply_tool(&id, vec![block]).map_err(turn_error)?;
        let mut proposal = self.proposal(
            format!("adopt-r{revision}"),
            Observation::Receipt(request.attempt.id.clone()),
            revision,
            &state,
            &after,
        )?;
        proposal.workspace = self
            .store
            .workspace_receipt(&request.attempt.id)
            .map_err(store_error)?;
        // The answer's change to the app state is set by the same step.
        proposal.state = self
            .store
            .adopted_state(SCOPE, revision, &request.attempt.id)
            .map_err(store_error)?;
        let prior = match proposal.state {
            Some(_) => Some(self.store.app_state(SCOPE, revision).map_err(store_error)?),
            None => None,
        };
        let committed = self
            .store
            .commit_turn_workspace_receipt(
                &proposal,
                &receipt_binding(
                    &request.attempt,
                    request.intent_revision,
                    &request.intent,
                    &bytes,
                ),
                app.helper,
            )
            .map_err(store_error)?;
        self.committed(committed, after);
        if let (Some(prior), Some(next)) = (prior, &proposal.state) {
            self.emit_state(&prior, next, committed);
        }
        Ok(true)
    }
}

impl Step<'_> {
    /// Records app call `id` as failed with `why`: its answer when it was reserved (the
    /// bytes to adopt), or a refusal committed now when it never was (None).
    fn failed_app_call(
        &mut self,
        id: &str,
        request: &DispatchRequest,
        app: &AppDispatch,
        why: String,
    ) -> Result<Option<Vec<u8>>> {
        if self.store.attempt_for(id).map_err(store_error)?.is_none() {
            let (revision, state) = self.head()?;
            let after = state.refuse_tool(id, &why).map_err(turn_error)?;
            self.commit_action(
                format!("refuse-r{revision}"),
                &Action::Refuse {
                    effect: id.into(),
                    reason: why.clone(),
                },
                &state,
                after,
            )?;
            self.emit(Event::ToolRefused { reason: &why });
            return Ok(None);
        }
        let failed = crate::broker::AppResult {
            content: why,
            success: false,
            writes: vec![],
            deletes: vec![],
            links: vec![],
            directories: vec![],
            state: None,
            details: None,
            picture: None,
            max_output: app.max_output,
        };
        match self.store.record_app_answer(request, &app.helper, failed) {
            Ok(DispatchOutcome::Recorded(bytes) | DispatchOutcome::Reused(bytes)) => {
                Ok(Some(bytes))
            }
            Ok(DispatchOutcome::Reconcile) => {
                Err("an app tool call's answer is missing; run `spindle continue`".into())
            }
            Err(error) => Err(format!(
                "the app tool call could not be recorded as failed: {}. Run `spindle \
                 continue` to ask again.",
                store_error(error)
            )),
        }
    }
}

pub enum Need {
    Continue,
    Summarize(Box<SummaryNeed>),
    Send(Box<ModelNeed>),
    Tool(ToolNeed),
    TaskWait,
    Stopped(Stop),
    Start(Box<StartCall>),
    Wait(Backoff),
    PackIdle(PackIdle),
    FollowUp { idle: PackIdle, follow: FollowUp },
}

impl Step<'_> {
    pub fn next_need(&mut self, revision: u64, state: &TurnContinuation) -> Result<Need> {
        if self.driver.until_unknown
            && let Some(effect) = state
                .pending_effects()
                .map_err(turn_error)?
                .into_iter()
                .next()
        {
            let (id, app) = match effect {
                Effect::Model { id, .. } => (id, false),
                Effect::Tool { id, call } => (id, crate::turn::app_tool_name(&call.name)),
            };
            if let Some(attempt) = self.store.attempt_for(&id).map_err(store_error)?
                && self
                    .store
                    .receipt(&attempt.id)
                    .map_err(store_error)?
                    .is_none()
                && (app
                    || (attempt.implementation == MODEL_IMPLEMENTATION
                        && self
                            .store
                            .rejection(&attempt.id)
                            .map_err(store_error)?
                            .is_none()))
            {
                let id = if app {
                    self.store.call_id(&id).map_err(store_error)?
                } else {
                    id
                };
                return Err(format!(
                    "stopped at unknown outcome `{id}`; inspect recovery before retrying or answering"
                ));
            }
        }
        if matches!(state.control().phase(), Phase::Ready | Phase::AfterTools)
            && self.inbox.interrupted()
        {
            return Err(STOPPED_HERE.into());
        }
        if matches!(
            state.control().phase(),
            Phase::Ready | Phase::AfterTools | Phase::FinalReview | Phase::Stopped(Stop::Complete)
        ) && self.task_files_pending()?
        {
            return Ok(Need::TaskWait);
        }
        match state.control().phase() {
            Phase::Ready | Phase::AfterTools => self.prepare_need(revision, state),
            Phase::ModelWait => self
                .model_need(revision, state)
                .map(|need| Need::Send(Box::new(need))),
            Phase::ToolsWait => self
                .tool_need(revision, state)?
                .map(Need::Tool)
                .ok_or_else(|| "no tool call could be resolved".into()),
            Phase::FinalReview => {
                if self.steer_queued(revision, state)? || self.commit_queued_state()? {
                    return Ok(Need::Continue);
                }
                let after = state.finish().map_err(turn_error)?;
                self.commit_action(format!("finish-r{revision}"), &Action::Finish, state, after)?;
                Ok(Need::Continue)
            }
            Phase::Stopped(stop) => {
                if stop == Stop::Complete
                    && let Some(need) = self.task_report_need(revision, state)?
                {
                    return Ok(need);
                }
                if self.commit_queued_state()? {
                    return Ok(Need::Continue);
                }
                Ok(Need::Stopped(stop))
            }
            Phase::Preparing => Err("unexpected turn phase".into()),
        }
    }

    pub fn prepare_need(&mut self, revision: u64, state: &TurnContinuation) -> Result<Need> {
        let command = format!("prepare-r{revision}");
        if let Some(payload) = self.store.admitted(SCOPE, &command).map_err(store_error)? {
            let Action::Prepare { request } = Action::decode(&payload).map_err(store_error)? else {
                return Err(format!(
                    "`{command}` holds another command; run `spindle doctor`"
                ));
            };
            let waiting =
                ModelWait::restore(&request).map_err(|_| "invalid admitted model request")?;
            let after = state
                .prepare(waiting.request().clone(), ROUTE)
                .map_err(turn_error)?;
            self.commit_action(command, &Action::Prepare { request }, state, after)?;
            return Ok(Need::Continue);
        }
        // Steering first: its step is named by this revision, which a state
        // step would move on.
        if self.steer_queued(revision, state)? || self.commit_queued_state()? {
            return Ok(Need::Continue);
        }
        let config = self.settings()?;
        let route = self.session_route(&config.provider, Some(&config.model))?;
        let budget = self.history_room(&config, &route);
        let (full, wall) = self.filled_window(&route);
        let overflowed = std::mem::take(&mut self.driver.compact_next) || wall;
        let prepared = PrepareNext {
            config,
            route,
            budget,
            overflowed,
        };
        if let Some(compact) =
            self.compact_need(revision, state, budget, &prepared.route, overflowed || full)?
        {
            return self.compact_then(
                revision,
                state,
                compact,
                PrepareStage::BeforeRequest(Box::new(prepared)),
            );
        }
        self.prepare_after_compact(
            revision,
            state,
            PrepareStage::BeforeRequest(Box::new(prepared)),
            false,
        )
    }

    fn compact_then(
        &mut self,
        revision: u64,
        state: &TurnContinuation,
        compact: CompactCall,
        next: PrepareStage,
    ) -> Result<Need> {
        if let CompactReplacement::Summary { dropped, .. } = &compact.replacement {
            // Said before a summary is asked of the model (it has text to read: not a
            // session compacting by digest), as the turn may wait on it a while.
            if !dropped.source.is_empty() {
                self.emit(Event::Compacting {
                    before: compact.size,
                });
            }
            return Ok(Need::Summarize(Box::new(SummaryNeed { compact, next })));
        }
        let changed = self.compact_done(state, compact, None)?;
        self.prepare_after_compact(revision, state, next, changed)
    }

    fn prepare_after_compact(
        &mut self,
        revision: u64,
        state: &TurnContinuation,
        stage: PrepareStage,
        changed: bool,
    ) -> Result<Need> {
        if changed && !matches!(stage, PrepareStage::Start(_)) {
            return Ok(Need::Continue);
        }
        match stage {
            PrepareStage::Start(pending) => {
                if !changed && pending.overflowed {
                    return Err(OVERFLOW_STUCK.into());
                }
                self.commit_start(*pending)
            }
            PrepareStage::BeforeRequest(prepared) => {
                if prepared.overflowed {
                    return Err(OVERFLOW_STUCK.into());
                }
                let request = self.request(state, &prepared.config)?;
                let after = state.prepare(request.clone(), ROUTE).map_err(turn_error)?;
                // Encoded once: measured here, committed as it is.
                let continuation = after.checkpoint().map_err(turn_error)?;
                let needed = continuation.len() + prepared.route.reply_reserve;
                if needed > crate::MAX_PAYLOAD {
                    // Nothing prepared is held while the history is compacted: the request
                    // is prepared again from the compacted head.
                    drop((request, after, continuation));
                    if let Some(compact) =
                        self.compact_need(revision, state, prepared.budget, &prepared.route, true)?
                    {
                        return self.compact_then(
                            revision,
                            state,
                            compact,
                            PrepareStage::Overflow { needed },
                        );
                    }
                    return self.prepare_after_compact(
                        revision,
                        state,
                        PrepareStage::Overflow { needed },
                        false,
                    );
                }
                self.ensure_room(needed)?;
                let action = Action::Prepare {
                    request: ModelWait::new(request).checkpoint(),
                };
                self.commit_encoded(
                    format!("prepare-r{revision}"),
                    &action,
                    state,
                    after,
                    continuation,
                )?;
                Ok(Need::Continue)
            }
            // (Compacted, it went on above: here nothing was folded.)
            PrepareStage::Rest => Err(NOTHING_TO_COMPACT.into()),
            // The history could not be compacted: the request does not fit, and says so.
            PrepareStage::Overflow { needed } => {
                self.ensure_room(needed)?;
                Err(OVERFLOW_STUCK.into())
            }
        }
    }

    pub fn summary_done(
        &mut self,
        revision: u64,
        state: &TurnContinuation,
        need: SummaryNeed,
        summary: Option<String>,
    ) -> Result<Need> {
        let changed = self.compact_done(state, need.compact, summary)?;
        self.prepare_after_compact(revision, state, need.next, changed)
    }

    /// What the provider counted of the newest request says of the next one on `route`
    /// (taken: one request is measured once), as (full, wall). Full: that request alone
    /// left the largest reply the next one asks for no room in the model's window, so
    /// the history is compacted first, as far as it can be (the byte budget is an
    /// estimate; a small window has little room for its misses, and the system text and
    /// tools take a share of it). Wall: its reply was cut off with the window full (the
    /// provider said so, `WINDOW_FILLED`, or its count came within a 64th of the window),
    /// which asking the same again cannot finish: the history is compacted, or, when it
    /// cannot be, the turn stops saying so (`OVERFLOW_STUCK`) instead of asking again.
    /// Full needs a window the catalog states and a count from the provider; wall too,
    /// but for the provider's own word.
    fn filled_window(&mut self, route: &Route) -> (bool, bool) {
        if !std::mem::replace(&mut self.driver.filled_known, true) {
            self.driver.filled = self.recorded_fill();
        }
        let Some(filled) = self.driver.filled.take() else {
            return (false, false);
        };
        let full = route
            .window
            .is_some_and(|window| filled.prompt + u64::from(route.sent_tokens) > window);
        let wall = filled.cut
            && (filled.at_window
                || route
                    .window
                    .is_some_and(|window| filled.total >= window - window / 64));
        (full, wall)
    }

    /// `filled` of a driver that did not adopt the reply recorded last (a session opened
    /// again since: a browser's rests between turns, serve opens one per command), read
    /// from that reply's receipt as its adoption set it; only while nothing since used
    /// or left the count: no request prepared, no turn started (each measured by it),
    /// no compaction or rewind (the history it counted is gone). Commits since are read
    /// by their first bytes, at most `RECORDED_SPAN` of them; one this cannot read counts
    /// as none (a request then goes measured by its estimate alone, as before).
    fn recorded_fill(&mut self) -> Option<Filled> {
        let bytes = self
            .store
            .last_reply(
                SCOPE,
                MODEL_ADAPTER,
                (RECORDED_SPAN, Action::KIND_BYTES),
                |commit| {
                    commit.is_none_or(|(kind, start)| kind == ENGINE && Action::keeps_count(start))
                },
            )
            .ok()??;
        let recorded = ModelWait::restore(&bytes).ok()?;
        filled_by(&NativeResponse::restore(recorded.response()?).ok()?)
    }
}

/// The adapter of a model request's effect (`turn::new_intents`).
const MODEL_ADAPTER: &str = "dext-model-v1";
/// The commits after the reply recorded last that `recorded_fill` reads at most: one
/// step's tool results and the steering beside them, many times over.
const RECORDED_SPAN: usize = 4 * crate::transition::MAX_EFFECTS;

/// What the provider counted of a request and `response` to it (`Filled`): none from one
/// that says nothing, unless it said the window filled.
fn filled_by(response: &NativeResponse) -> Option<Filled> {
    let usage = response.usage;
    let prompt = usage.input + usage.cache_read + usage.cache_create;
    let at_window = response.stop_reason.as_deref() == Some(WINDOW_FILLED);
    (prompt > 0 || at_window).then_some(Filled {
        prompt,
        total: prompt + usage.output,
        cut: cut_short(response),
        at_window,
    })
}

/// The stop reason of a reply that stopped because the model's context window filled,
/// not at its output cap (Anthropic's, Claude 4.5 on). On Anthropic's wire the engine's
/// recovery asks again after such a reply, and that request compacts first; on another
/// (a server that says it on the chat wire) the reply is taken as finished, and the next
/// turn's request compacts first.
const WINDOW_FILLED: &str = "model_context_window_exceeded";

/// Whether a reply stopped unfinished at a length limit: its output cap, or the model's
/// window (`length`, `max_tokens`, a Responses `max_output_tokens`, `WINDOW_FILLED`, a
/// tool call cut).
fn cut_short(response: &NativeResponse) -> bool {
    response.unfinished_tool_calls > 0
        || matches!(
            response.stop_reason.as_deref(),
            Some("length" | "max_tokens" | "incomplete:max_output_tokens" | WINDOW_FILLED)
        )
}

/// The driver's input queue. Hosts own synchronization and waking; consuming input
/// is explicit so it can be restored if a restart fails before committing it.
pub trait Inbox: Send + Sync {
    fn next_steer(&self) -> Option<String>;
    fn take_state(&self) -> Vec<Value>;
    fn return_steering(&self, texts: Vec<String>);
    fn take_steering(&self) -> Vec<String>;
    fn interrupted(&self) -> bool;
}

impl Step<'_> {
    /// What a finished turn does about its background tasks: reads the report of one
    /// that ended (its answer, or that it stopped without one, and why when it says: the
    /// session goes on either way), or waits while any still runs.
    pub(crate) fn task_report_need(
        &mut self,
        revision: u64,
        state: &TurnContinuation,
    ) -> Result<Option<Need>> {
        if self.task_files_pending()? {
            return Ok(Some(Need::TaskWait));
        }
        if self.commit_task_report(revision, state)? {
            return Ok(Some(Need::Continue));
        }
        let runs = self.store.task_runs().map_err(store_error)?;
        Ok(runs
            .iter()
            .any(|run| run.queued && run.state == "running")
            .then_some(Need::TaskWait))
    }

    fn task_files_pending(&self) -> Result<bool> {
        Ok(self
            .store
            .task_runs()
            .map_err(store_error)?
            .iter()
            .any(|run| {
                run.queued
                    && run.state == "finished"
                    && run.delivered.is_none()
                    && serde_json::from_slice::<Value>(&run.input)
                        .map(|input| input["files"] != "discard")
                        .unwrap_or(true)
                    && !self.driver.task_changes.contains_key(&run.task)
            }))
    }

    pub(crate) fn commit_task_report(
        &mut self,
        _revision: u64,
        state: &TurnContinuation,
    ) -> Result<bool> {
        let runs = self.store.task_runs().map_err(store_error)?;
        let mut retained = None;
        for (sequence, command, payload) in crate::view::ReadView::from_store(self.store)
            .queued_inputs()
            .map_err(store_error)?
        {
            if let Action::TaskReport { task, text } =
                Action::decode(&payload).map_err(store_error)?
            {
                retained = Some((sequence, command, task, text));
                break;
            }
        }
        let pending = |run: &&crate::meta::TaskRun| {
            run.queued
                && matches!(run.state.as_str(), "finished" | "stopped")
                && run.delivered.is_none()
        };
        let report = |run: &crate::meta::TaskRun| {
            crate::turn::task_report_of(&run.task, run.state == "stopped", run.answer.as_deref())
                .map_err(store_error)
        };
        // One admitted before a crash goes as it was admitted, unless its task moved on
        // since (started again after it stopped, say): then it tells nothing true now,
        // and is dropped for the task's report as it stands.
        let mut chosen = None;
        if let Some((sequence, command, task, text)) = retained {
            match runs.iter().find(|run| run.task == task).filter(pending) {
                Some(run) if report(run)? == text => chosen = Some((run, command, text)),
                _ => self
                    .store
                    .drop_admission(sequence, &format!("drop-{sequence}"))
                    .map_err(store_error)?,
            }
        }
        let retained_report = chosen.is_some();
        let (run, command, mut text) = match chosen {
            Some((run, command, text)) => (run.clone(), command, text),
            None => {
                let Some(run) = runs.iter().find(pending) else {
                    return Ok(false);
                };
                (run.clone(), self.report_command(&run.task)?, report(run)?)
            }
        };
        if run.state == "finished"
            && serde_json::from_slice::<Value>(&run.input)
                .map(|input| input["files"] != "discard")
                .unwrap_or(true)
            && !self.driver.task_changes.contains_key(&run.task)
        {
            return Ok(false);
        }
        // A finished task's file changes, as its host offered them (`offer_task_changes`):
        // staged over the head's tree and committed with the report, as a foreground
        // task's answer changes the workspace with its step. Not where the session
        // changed what the task changed since the task began (a conflict, said in the
        // report so the model knows; the files stay in the task's session), nor over the
        // merge limit. A report admitted before a crash goes with the text it was
        // admitted with: its files come along where they merge, and stay in the task
        // (said to the host, not in the report) where they do not.
        let offered = self.driver.task_changes.remove(&run.task);
        let mut root = None;
        if let Some(offered) = offered
            && run.state == "finished"
            && !matches!(&offered, Ok(changes) if changes.is_empty())
        {
            let (staged, note) = match offered {
                Ok(changes) => self.task_files_root(&run, changes)?,
                Err(note) => (None, Some(note)),
            };
            root = staged;
            match note {
                None => {}
                Some(note) => {
                    if !retained_report {
                        self.store
                            .amend_task_answer(&run.task, &note)
                            .map_err(store_error)?;
                        if let Some(now) = self
                            .store
                            .task_runs()
                            .map_err(store_error)?
                            .into_iter()
                            .find(|now| now.task == run.task)
                        {
                            text = report(&now)?;
                        }
                    }
                    let label = format!("{}: {note}", self.env.task_place(&run.task));
                    self.emit(Event::Nested { label: &label });
                }
            }
        }
        let after = state.task_report(text.clone()).map_err(turn_error)?;
        let action = Action::TaskReport {
            task: run.task.clone(),
            text: text.clone(),
        };
        match root {
            Some(root) => {
                self.commit_action_with_workspace(command, &action, state, after, root)?
            }
            None => self.commit_action(command, &action, state, after)?,
        };
        self.emit(Event::TaskReported {
            task: &run.task,
            text: &text,
        });
        Ok(true)
    }

    /// The root of the head's tree with a finished task's `changes` staged over it, for
    /// its report to commit (none when nothing is staged), and a note for the task's
    /// answer: what merged or stayed the session's where both changed a path
    /// (`task_tool::settle_conflicts`), or why nothing merged.
    fn task_files_root(
        &mut self,
        run: &crate::meta::TaskRun,
        changes: crate::broker::Changes,
    ) -> Result<(Option<String>, Option<String>)> {
        // (An empty why: nothing was left to stage, the note says what became of it.)
        Ok(match self.task_files_staged(run, changes)? {
            (Ok(root), note) => (Some(root), note),
            (Err(why), None) => (None, Some(why)),
            (Err(why), Some(note)) if why.is_empty() => (None, Some(note)),
            (Err(why), Some(note)) => (None, Some(format!("{note}\n{why}"))),
        })
    }

    fn task_files_staged(
        &mut self,
        run: &crate::meta::TaskRun,
        mut changes: crate::broker::Changes,
    ) -> Result<(std::result::Result<String, String>, Option<String>)> {
        let (bytes, count) = (changes.bytes(), changes.count());
        if bytes > MAX_TASK_MERGE_BYTES || count > MAX_TASK_MERGE_PATHS {
            return Ok((
                Err(format!(
                    "[task files not merged: {count} paths, {} MiB, over the merge limit ({} paths, {} MiB); they stay in the task's own session]",
                    bytes / (1024 * 1024),
                    MAX_TASK_MERGE_PATHS,
                    MAX_TASK_MERGE_BYTES / (1024 * 1024)
                )),
                None,
            ));
        }
        let (_, head_root) = self.store.head_root().map_err(store_error)?;
        let Some(head_root) = head_root else {
            return Ok((
                Err("[task files not merged: the session has no workspace]".into()),
                None,
            ));
        };
        // The tree the task began from (its row's base): one no longer kept leaves the
        // files in the task, said; the report still goes.
        let Ok(base) = self.store.tree_map(SCOPE, &run.base) else {
            return Ok((
                Err("[task files not merged: the files the task began from are no longer kept here]".into()),
                None,
            ));
        };
        let head = self
            .store
            .tree_map(SCOPE, &head_root)
            .map_err(store_error)?;
        let conflicts = task_conflicts(&base, &head, &changes);
        let mut note = None;
        if !conflicts.is_empty() {
            let file = |tree: &Tree, path: &str| {
                tree.files
                    .iter()
                    .find(|entry| entry.path == path)
                    .map(|entry| (entry.object.clone(), entry.executable))
            };
            let taken: std::collections::HashSet<&str> = head
                .files
                .iter()
                .map(|entry| entry.path.as_str())
                .chain(head.links.iter().map(|link| link.path.as_str()))
                .chain(head.directories.iter().map(String::as_str))
                .collect();
            let store = &mut *self.store;
            let crate::broker::Changes {
                writes,
                deletes,
                links,
                directories,
            } = &mut changes;
            let settled = task_tool::settle_conflicts(
                &conflicts,
                writes,
                deletes,
                links,
                directories,
                |path| {
                    let Some((now, now_x)) = file(&head, path) else {
                        return Ok(None);
                    };
                    let then = match file(&base, path) {
                        Some((then, then_x)) => Some((store.read_object(SCOPE, &then)?, then_x)),
                        None => None,
                    };
                    Ok(Some((then, (store.read_object(SCOPE, &now)?, now_x))))
                },
                |path| taken.contains(path),
            )
            .map_err(store_error)?;
            note = Some(settled.note);
            if changes.is_empty() {
                return Ok((Err(String::new()), note));
            }
        }
        if !self.store.make_app_room().map_err(store_error)? {
            return Ok((
                Err(format!(
                    "[task files not merged: {}]",
                    crate::broker::STORE_FULL
                )),
                note,
            ));
        }
        // The stage is named by a digest of the task's key (a key is any text an app
        // chose; a stage's label is bounded ASCII).
        let stage = Stage {
            id: format!(
                "task-files-{}",
                hex(&Sha256::digest(run.task.as_bytes())[..20])
            ),
            scope: SCOPE.into(),
            owner_epoch: self.store.epoch(),
        };
        self.store.adopt_stage(&stage).map_err(store_error)?;
        match self.store.begin_stage(&stage) {
            Ok(()) => {}
            // No room for a stage: the files stay in the task, the report goes.
            Err(Error::Exhausted) => {
                return Ok((
                    Err(format!(
                        "[task files not merged: {}]",
                        crate::broker::STORE_FULL
                    )),
                    note,
                ));
            }
            Err(error) => return Err(store_error(error)),
        }
        Ok((
            self.store
                .stage_task_changes(&stage, &head_root, changes)
                .map_err(store_error)?
                .map_err(|why| format!("[task files not merged: {why}]")),
            note,
        ))
    }

    /// The command a task's next report goes as: a task started again after it reported
    /// stopping reports again, under a command of its own.
    fn report_command(&mut self, task: &str) -> Result<String> {
        let base = format!("task-report-{task}");
        let mut command = base.clone();
        for next in 2.. {
            if self
                .store
                .admitted(SCOPE, &command)
                .map_err(store_error)?
                .is_none()
            {
                break;
            }
            command = format!("{base}-{next}");
        }
        Ok(command)
    }

    /// Whether the user's stop ended a call before `id` in its batch: its recorded
    /// result carries `STOPPED_STATUS`. Read from the store, so a reopened session
    /// decides as the stopped one did.
    fn batch_stopped(&mut self, id: &str) -> Result<bool> {
        let Some((model, position)) = id.rsplit_once("/t/") else {
            return Ok(false);
        };
        let Ok(position) = position.parse::<usize>() else {
            return Ok(false);
        };
        for earlier in 0..position {
            let effect = format!("{model}/t/{earlier}");
            let Some(attempt) = self.store.attempt_for(&effect).map_err(store_error)? else {
                continue;
            };
            let Some(bytes) = self.store.receipt(&attempt.id).map_err(store_error)? else {
                continue;
            };
            if let Ok(Block::ToolResult { metadata, .. }) = serde_json::from_slice(&bytes)
                && metadata.status.as_deref() == Some(crate::broker::STOPPED_STATUS)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn steer_queued(&mut self, revision: u64, state: &TurnContinuation) -> Result<bool> {
        if self.commit_task_report(revision, state)? {
            return Ok(true);
        }
        let command = format!("steer-r{revision}");
        let mut queued = false;
        let text = match self.store.admitted(SCOPE, &command).map_err(store_error)? {
            Some(payload) => match Action::decode(&payload).map_err(store_error)? {
                Action::Steer { text } => text,
                _ => {
                    return Err(format!(
                        "`{command}` holds another command; run `spindle doctor`"
                    ));
                }
            },
            None if state.control().phase() == Phase::AfterTools
                && let Some(text) = self.env.pack_round_steer(self.store, state)? =>
            {
                text
            }
            None => match self.inbox.next_steer() {
                Some(text) => {
                    queued = true;
                    text
                }
                None => return Ok(false),
            },
        };
        let committed = crate::turn::steered(state, text.clone())
            .map_err(turn_error)
            .and_then(|after| {
                self.commit_action(
                    command.clone(),
                    &Action::Steer { text: text.clone() },
                    state,
                    after,
                )
            });
        if let Err(error) = committed {
            // A message taken from the queue goes back unless its admission holds it
            // (that commits it on the next try): never lost, at worst sent twice.
            if queued && !matches!(self.store.admitted(SCOPE, &command), Ok(Some(_))) {
                self.inbox.return_steering(vec![text]);
            }
            return Err(error);
        }
        self.emit(Event::Steered { text: &text });
        Ok(true)
    }

    pub fn commit_state(&mut self, patch: &Value) -> Result<u64> {
        if !patch.is_object() {
            return Err("`state` is a JSON merge patch: an object".into());
        }
        let (revision, state) = self.head()?;
        // A step of its own goes between steps: in the middle of one (a request or tool
        // call cut off by a stop), a state step would hide the point a retry goes back to.
        if !matches!(
            state.control().phase(),
            Phase::Ready | Phase::AfterTools | Phase::FinalReview | Phase::Stopped(_)
        ) {
            return Err(
                "the turn stopped in the middle of a step; continue or rewind it \
                        first, or send the change with the next prompt"
                    .into(),
            );
        }
        let prior = self.store.app_state(SCOPE, revision).map_err(store_error)?;
        let bytes = patch.to_string().into_bytes();
        let next = state_after(&prior, &bytes)?;
        let id = format!("state-r{revision}-{}", hex(&Sha256::digest(&bytes)[..6]));
        let sequence = self.admit(&id, &Action::State { patch: bytes })?;
        let mut proposal = self.proposal(
            format!("commit-{id}"),
            Observation::Admission(sequence),
            revision,
            &state,
            &state,
        )?;
        proposal.state = Some(next.clone());
        let committed = self
            .store
            .commit_turn_action(&proposal)
            .map_err(store_error)?;
        // The conversation is as it was: the same turn is the new revision's.
        self.driver.head = Some((committed, state));
        self.emit_state(&prior, &next, committed);
        Ok(committed)
    }

    /// Commits the state changes queued while the turn ran (each a step of its own);
    /// one the store cannot keep is dropped and said so. Whether any was committed.
    pub fn commit_queued_state(&mut self) -> Result<bool> {
        let queued = self.inbox.take_state();
        let any = !queued.is_empty();
        for patch in queued {
            if let Err(reason) = self.commit_state(&patch) {
                self.emit(Event::StateRefused { reason: &reason });
            }
        }
        Ok(any)
    }

    /// Tells the observer which top-level keys of the app state a step changed.
    pub fn emit_state(&self, prior: &[u8], next: &[u8], revision: u64) {
        let (Ok(Value::Object(before)), Ok(Value::Object(after))) = (
            serde_json::from_slice::<Value>(prior),
            serde_json::from_slice::<Value>(next),
        ) else {
            return;
        };
        let mut changed: Vec<String> = after
            .iter()
            .filter(|(key, value)| before.get(*key) != Some(value))
            .map(|(key, _)| key.clone())
            .chain(
                before
                    .keys()
                    .filter(|key| !after.contains_key(*key))
                    .cloned(),
            )
            .collect();
        changed.sort();
        if !changed.is_empty() {
            self.emit(Event::State {
                revision,
                changed: &changed,
            });
        }
    }
}

pub struct CompactCall {
    pub command: String,
    size: usize,
    /// Forced by the history's message or block count (`crowded`), not its size.
    crowded: bool,
    pub replacement: CompactReplacement,
}

pub enum CompactReplacement {
    Ready(TranscriptCheckpoint),
    /// Made from the head's history when the summary (or None, for the digest) comes:
    /// about `keep` bytes stay (`compacted`). Nothing else of the history is held
    /// meanwhile.
    Summary {
        dropped: Dropped,
        prompt: Option<usize>,
        keep: usize,
    },
}

/// The dropped part of a compaction as its summary request reads it (`summary_input`):
/// bounded text, made only for a session whose model writes its summaries; the most
/// bytes the summary may take (`summary_room`), and the output its request asks for.
#[cfg_attr(not(any(feature = "agent", feature = "embedded")), allow(dead_code))]
pub struct Dropped {
    pub(crate) source: String,
    pub(crate) room: usize,
    /// The output its summary request asks for (`summary_tokens`).
    pub(crate) tokens: u64,
}

impl Dropped {
    /// The most bytes of a summary written for it that are kept (`summary_text`).
    pub fn room(&self) -> usize {
        self.room
    }
}

/// The most bytes a compaction's summary takes: a quarter of the history `budget`, at
/// most `SUMMARY_BYTES`. A compaction must drop that much and a quarter of the history
/// besides, so a summary sized for a large window would leave a small one (a model
/// found on this computer, or a low `compact_tokens`) no compaction at all.
pub(crate) fn summary_room(budget: usize) -> usize {
    (budget / COMPACT_KEEP_SHARE).min(SUMMARY_BYTES)
}

/// The most messages and blocks a compaction keeps verbatim, and past which history
/// is compacted whatever its size: the engine refuses a history past `MAX_MESSAGES`
/// messages or `MAX_TRANSCRIPT_BLOCKS` blocks (a reply that took it there could be
/// saved but never adopted), so a long thread of small steps is compacted well before.
const KEEP_MESSAGES: usize = dext_transcript::checkpoint::MAX_MESSAGES / 2;
const KEEP_BLOCKS: usize = dext_transcript::checkpoint::MAX_TRANSCRIPT_BLOCKS / 2;

/// The bytes of thinking `messages` keep without a signature: an OpenAI Chat server's
/// reasoning, which only a request that asked for thinking sends back
/// (`Route::thinking_sent`).
fn unsent_thinking(messages: &[Message]) -> usize {
    messages
        .iter()
        .flat_map(|message| &message.content)
        .map(|block| match block {
            Block::Thinking {
                text,
                signature: None,
            } => text.len(),
            _ => 0,
        })
        .sum()
}

/// The history's bytes (`size`) as a request on `route` carries them: without thinking
/// kept for the reader alone, where the route's requests leave it out.
fn sent_size(messages: &[Message], size: usize, route: &Route) -> usize {
    match route.thinking_sent {
        true => size,
        false => size.saturating_sub(unsent_thinking(messages)),
    }
}

impl Driver {
    /// Compacts the session's history now, between turns, because its user asked (a
    /// turn's own compaction waits for the history to outgrow its room): the older
    /// part folded into a summary the session's model writes, or its long tool results
    /// cleared where that alone makes it a quarter smaller, exactly as a turn's is. The
    /// need that follows is the summary to ask for, or the session's next step at rest
    /// (its stop, as after a turn). An error when a turn is under way or stopped part
    /// way (it compacts as it goes on), and when nothing can be folded
    /// (`NOTHING_TO_COMPACT`).
    pub fn compact(&mut self, store: &mut Store) -> Result<Need> {
        let mut step = self.step(store);
        step.ensure_idle()?;
        let (revision, state) = step.head()?;
        let config = step.settings()?;
        let route = step.session_route(&config.provider, Some(&config.model))?;
        let budget = step.history_room(&config, &route);
        match step.compact_need(revision, &state, budget, &route, true)? {
            Some(compact) => step.compact_then(revision, &state, compact, PrepareStage::Rest),
            None => Err(NOTHING_TO_COMPACT.into()),
        }
    }

    /// The session's history as its next request would carry it, and the room it has
    /// before its older turns are compacted, in bytes: the measure `Step::compact_need`
    /// goes by, for a client to say how near a compaction is. None before the first turn.
    pub fn history_fill(&mut self, store: &mut Store) -> Result<Option<(usize, usize)>> {
        let mut step = self.step(store);
        let (revision, state) = step.head()?;
        if revision == 0 {
            return Ok(None);
        }
        let config = step.settings()?;
        let route = step.session_route(&config.provider, Some(&config.model))?;
        let room = step.history_room(&config, &route);
        let transcript = state.transcript_ref().map_err(turn_error)?;
        let size = transcript_len(&transcript)?;
        Ok(Some((sent_size(&transcript.messages, size, &route), room)))
    }
}

/// Whether `messages` are past three quarters of either engine count limit.
fn crowded(messages: &[Message]) -> bool {
    use dext_transcript::checkpoint::{MAX_MESSAGES, MAX_TRANSCRIPT_BLOCKS};
    messages.len() > MAX_MESSAGES / 4 * 3
        || messages
            .iter()
            .map(|message| message.content.len())
            .sum::<usize>()
            > MAX_TRANSCRIPT_BLOCKS / 4 * 3
}

impl Step<'_> {
    pub fn compact_need(
        &mut self,
        revision: u64,
        state: &TurnContinuation,
        budget: usize,
        route: &Route,
        force: bool,
    ) -> Result<Option<CompactCall>> {
        let reply = route.sent_tokens;
        let transcript = state.transcript_ref().map_err(turn_error)?;
        let size = transcript_len(&transcript)?;
        let crowded = crowded(&transcript.messages);
        let force = force || crowded;
        let command = format!("compact-r{revision}");
        // A compaction admitted before a crash is committed exactly as admitted (its
        // summary was paid for once and is never asked for again), whatever the size.
        let admitted = self.store.admitted(SCOPE, &command).map_err(store_error)?;
        // The budget is the room a request has: thinking kept for the reader alone, which
        // this route's request leaves out, takes none of it (the history's own limits are
        // kept by its counts and by `MAX_PAYLOAD`, whatever it holds).
        let sent = sent_size(&transcript.messages, size, route);
        if admitted.is_none() && sent <= budget && !force {
            return Ok(None);
        }
        let replacement = match admitted {
            Some(payload) => match Action::decode(&payload).map_err(store_error)? {
                Action::Compact { transcript } => CompactReplacement::Ready(
                    TranscriptCheckpoint::restore(&transcript)
                        .map_err(|error| format!("history rejected ({error:?})"))?,
                ),
                _ => {
                    return Err(format!(
                        "`{command}` holds another command; run `spindle doctor`"
                    ));
                }
            },
            None => {
                // A forced compaction (the request did not fit, or the window was
                // counted full) keeps a quarter of what there is, however the budget was
                // estimated; else a quarter of the budget stays (`summary_room` and the
                // check below then leave a compaction its share to drop, however small
                // the model's window).
                let keep = if force {
                    (size / 4).min(budget / COMPACT_KEEP_SHARE).max(8 * 1024)
                } else {
                    budget / COMPACT_KEEP_SHARE
                };
                let Some((cut, prompt)) = compaction_cut(&transcript.messages, keep) else {
                    return Ok(None);
                };
                // First, without asking the model anything: the large tool results of the
                // part a summary would fold (pages read, files, outputs) cleared, the
                // conversation itself kept. Taken when that alone shrinks history as a
                // compaction must (by a quarter); a history cleared before shrinks no
                // more, and is summarized as before.
                if !crowded
                    && let Some(cleared) = cleared(&transcript, cut)
                    && transcript_len(&cleared)? <= size / 4 * 3
                {
                    return Ok(Some(CompactCall {
                        command,
                        size,
                        crowded,
                        replacement: CompactReplacement::Ready(cleared),
                    }));
                }
                // Each compaction must shrink history by a quarter (below); when the part
                // it can drop is too small for that with its summary (`summary_room`),
                // nothing is asked of the model.
                let dropped: usize = transcript.messages[..cut]
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| Some(*index) != prompt)
                    .map(|(_, message)| message_size(message))
                    .sum();
                if dropped < size / 4 + summary_room(budget) && !crowded {
                    return Ok(None);
                }
                CompactReplacement::Summary {
                    dropped: self.dropped(&transcript.messages[..cut], prompt, budget, reply)?,
                    prompt,
                    keep,
                }
            }
        };
        Ok(Some(CompactCall {
            command,
            size,
            crowded,
            replacement,
        }))
    }

    /// What a compaction summary carries of the workspace, so the model goes on knowing
    /// what it has whatever the summary says: how many files, the top-level entries
    /// (files, and directories with their counts), and the model's own notes file
    /// (`NOTES_FILES`, its first `NOTES_KEPT` bytes) when it keeps one. None for an
    /// empty workspace.
    fn workspace_notes(&mut self) -> Result<Option<String>> {
        let Some(root) = self.store.head_root().map_err(store_error)?.1 else {
            return Ok(None);
        };
        let tree = self.store.tree_map(SCOPE, &root).map_err(store_error)?;
        if tree.files.is_empty() && tree.links.is_empty() && tree.directories.is_empty() {
            return Ok(None);
        }
        let mut top: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        let paths = tree
            .files
            .iter()
            .map(|entry| entry.path.as_str())
            .chain(tree.links.iter().map(|link| link.path.as_str()))
            .chain(tree.directories.iter().map(String::as_str));
        for path in paths {
            match path.split_once('/') {
                Some((dir, _)) => *top.entry(format!("{dir}/")).or_default() += 1,
                None => {
                    top.entry(path.to_string()).or_default();
                }
            }
        }
        let mut listed: Vec<String> = top
            .iter()
            .take(LISTED_ENTRIES)
            .map(|(name, count)| match count {
                0 => name.clone(),
                1 => format!("{name} (1 file)"),
                _ => format!("{name} ({count} files)"),
            })
            .collect();
        if top.len() > LISTED_ENTRIES {
            listed.push(format!("and {} more", top.len() - LISTED_ENTRIES));
        }
        let mut text = format!(
            "Workspace now: {} file(s). Top level: {}.",
            tree.files.len(),
            listed.join(", ")
        );
        if let Some(entry) = tree
            .files
            .iter()
            .find(|entry| NOTES_FILES.contains(&entry.path.as_str()))
        {
            let bytes = self
                .store
                .read_object(SCOPE, &entry.object)
                .map_err(store_error)?;
            let mut notes = String::from_utf8_lossy(&bytes).into_owned();
            let cut = notes.len() > NOTES_KEPT;
            if cut {
                let mut end = NOTES_KEPT;
                while !notes.is_char_boundary(end) {
                    end -= 1;
                }
                notes.truncate(end);
            }
            text.push_str(&format!(
                "\nYour notes file, {} (kept across compactions{}):\n{}",
                entry.path,
                if cut {
                    "; its start, read it whole for the rest"
                } else {
                    ""
                },
                notes.trim_end()
            ));
        }
        Ok(Some(text))
    }

    /// What a compaction's summary request reads of its dropped part (no more than the
    /// history `budget`, so the request fits the model's window beside its reply, which
    /// asks no more than `reply`, the route's), the room its summary has, and the output
    /// it asks for: nothing to read for a session that compacts by digest, or a host
    /// that asks no model.
    fn dropped(
        &self,
        dropped: &[Message],
        prompt: Option<usize>,
        budget: usize,
        reply: u32,
    ) -> Result<Dropped> {
        let room = summary_room(budget);
        let tokens = summary_tokens(reply);
        #[cfg(any(feature = "agent", feature = "embedded"))]
        if self.settings()?.compaction == Compaction::Model {
            return Ok(Dropped {
                source: summary_source(dropped, prompt, SUMMARY_SOURCE.min(budget)),
                room,
                tokens,
            });
        }
        let _ = (dropped, prompt);
        Ok(Dropped {
            source: String::new(),
            room,
            tokens,
        })
    }

    /// Commits `need`'s compaction of the head `state` (a summary's is made from it now:
    /// the head it was asked for). Whether it committed.
    pub fn compact_done(
        &mut self,
        state: &TurnContinuation,
        need: CompactCall,
        summary: Option<String>,
    ) -> Result<bool> {
        let CompactCall {
            command,
            size,
            crowded: by_count,
            replacement,
        } = need;
        let replacement = match replacement {
            CompactReplacement::Ready(transcript) => transcript,
            CompactReplacement::Summary { keep, .. } => {
                let notes = self.workspace_notes()?;
                let transcript = state.transcript_ref().map_err(turn_error)?;
                let Some(replacement) =
                    compacted(&transcript, keep, summary.as_deref(), notes.as_deref())
                else {
                    return Ok(false);
                };
                replacement
            }
        };
        let bytes = transcript_bytes(&replacement)?;
        // Each compaction must shrink history by a quarter, so repeats are bounded; one
        // forced by the counts must bring them back under (it may keep the bytes).
        if bytes.len() > size / 4 * 3 && (!by_count || crowded(&replacement.messages)) {
            return Ok(false);
        }
        let cleared = only_cleared(&*state.transcript_ref().map_err(turn_error)?, &replacement);
        let after = state.compact(replacement).map_err(turn_error)?;
        let compacted_size = bytes.len();
        self.commit_action(
            command,
            &Action::Compact { transcript: bytes },
            state,
            after,
        )?;
        // What the provider counted was of the history this replaces: the next request
        // is not measured by it (a compaction made between turns, `Driver::compact`,
        // comes after the count was kept and before anything took it; the request after
        // it would be compacted again, by a window the history no longer fills). A
        // turn's own compaction took the count before it was decided (`filled_window`).
        self.driver.filled = None;
        self.driver.filled_known = true;
        self.emit(Event::Compacted {
            before: size,
            after: compacted_size,
            cleared,
        });
        Ok(true)
    }
}

pub struct SummaryNeed {
    pub compact: CompactCall,
    next: PrepareStage,
}

struct PrepareNext {
    config: Settings,
    route: Route,
    budget: usize,
    overflowed: bool,
}

enum PrepareStage {
    Start(Box<StartPending>),
    BeforeRequest(Box<PrepareNext>),
    /// A compaction asked for between turns (`Driver::compact`): nothing follows it but
    /// the session's rest.
    Rest,
    /// The prepared request (and room for its reply) is `needed` bytes, more than a
    /// step holds: it goes only if a compaction makes it fit (prepared again then).
    Overflow {
        needed: usize,
    },
}

/// A turn start waiting on a compaction: its history is read from the head when it
/// commits (compacted or not), never held meanwhile.
struct StartPending {
    prompt: String,
    start: Start,
    start_state: Option<StartState>,
    config: Settings,
    live: Route,
    overflowed: bool,
}

impl Step<'_> {
    #[allow(clippy::too_many_arguments)]
    pub fn start_need(
        &mut self,
        prompt: String,
        start: Start,
        start_state: Option<StartState>,
        config: Settings,
        live: Route,
        budget: usize,
    ) -> Result<Need> {
        let revision = self.store.head_revision().map_err(store_error)?;
        if revision == 0 {
            // A store of its own (a first turn, or one that replaced a store whose first
            // request is retried): nothing read before is its.
            self.driver.head = None;
            return self.commit_start(StartPending {
                prompt,
                start,
                start_state,
                config,
                live,
                overflowed: false,
            });
        }
        self.ensure_idle()?;
        let (revision, prior) = self.head()?;
        let command = self.turn_command(revision, &prompt)?;
        if self
            .store
            .admitted(SCOPE, &command)
            .map_err(store_error)?
            .is_some()
        {
            return self.commit_start(StartPending {
                prompt,
                start,
                start_state,
                config,
                live,
                overflowed: false,
            });
        }
        let history = transcript_len(&*prior.transcript_ref().map_err(turn_error)?)?;
        let (full, wall) = self.filled_window(&live);
        let overflowed = std::mem::take(&mut self.driver.compact_next) || wall;
        let force = overflowed || full || 2 * history + live.reply_reserve > crate::MAX_PAYLOAD;
        let pending = StartPending {
            prompt,
            start,
            start_state,
            config,
            live,
            overflowed,
        };
        if let Some(compact) = self.compact_need(revision, &prior, budget, &pending.live, force)? {
            return self.compact_then(
                revision,
                &prior,
                compact,
                PrepareStage::Start(Box::new(pending)),
            );
        }
        self.prepare_after_compact(
            revision,
            &prior,
            PrepareStage::Start(Box::new(pending)),
            false,
        )
    }

    fn commit_start(&mut self, pending: StartPending) -> Result<Need> {
        let StartPending {
            prompt,
            start,
            start_state,
            config,
            live,
            ..
        } = pending;
        let revision = self.store.head_revision().map_err(store_error)?;
        let command = self.turn_command(revision, &prompt)?;
        let (initial, request) = match self.store.admitted(SCOPE, &command).map_err(store_error)? {
            Some(payload) => {
                let Action::Start { initial, request } =
                    Action::decode(&payload).map_err(store_error)?
                else {
                    return Err(format!(
                        "`{command}` holds another command; run `spindle doctor`"
                    ));
                };
                let initial = crate::turn::restored(&initial).map_err(turn_error)?;
                let request =
                    ModelWait::restore(&request).map_err(|_| "invalid admitted model request")?;
                (initial, request.request().clone())
            }
            None => {
                // The history the turn goes on from, as the head holds it now.
                let mut transcript = match revision {
                    0 => TranscriptCheckpoint {
                        route_binding: ROUTE.into(),
                        messages: vec![],
                    },
                    _ => self.head()?.1.transcript().map_err(turn_error)?,
                };
                transcript.messages.push(Message {
                    role: "user".into(),
                    content: vec![Block::Text {
                        text: prompt.clone(),
                    }],
                });
                let initial = TurnContinuation::new(
                    SCOPE.into(),
                    execution_id(SCOPE, &command).map_err(store_error)?,
                    live.contract,
                    config.max_steps,
                    transcript,
                )
                .map_err(turn_error)?;
                let request = self.request(&initial, &config)?;
                (initial, request)
            }
        };
        let next = initial
            .prepare(request.clone(), ROUTE)
            .map_err(turn_error)?;
        let continuation = next.checkpoint().map_err(turn_error)?;
        self.ensure_room(continuation.len() + live.reply_reserve)?;
        // Files that cannot form a workspace are refused before the turn is admitted
        // (a queued admission that never commits would block every later prompt).
        let planned = match &start {
            Start::Same | Start::Root(_) => None,
            Start::Import(files, links, directories) => Some(planned_tree(
                Tree {
                    files: vec![],
                    links: links.clone(),
                    directories: directories.clone(),
                },
                files,
            )),
            Start::Add(files) => {
                let tree = match self.store.head_root().map_err(store_error)?.1 {
                    Some(root) => self.store.tree_map(SCOPE, &root).map_err(store_error)?,
                    None => Tree::default(),
                };
                Some(planned_tree(tree, files))
            }
        };
        if planned.is_some_and(|tree| crate::workspace::validate_tree(&tree).is_err()) {
            return Err(BAD_FILES.into());
        }
        // App state sent with the prompt is set by the turn's first step; a change that
        // cannot be kept is refused before the turn is admitted, as bad files are.
        let prior_state = self.store.app_state(SCOPE, revision).map_err(store_error)?;
        let start_state = match start_state {
            Some(StartState::Patch(patch)) => {
                Some(state_after(&prior_state, patch.to_string().as_bytes())?)
            }
            Some(StartState::Exact(state)) if state != prior_state => Some(state),
            _ => None,
        };
        let action = Action::Start {
            initial: initial.checkpoint().map_err(turn_error)?,
            request: ModelWait::new(request).checkpoint(),
        };
        let sequence = self.admit(&command, &action)?;
        drop(action);
        let mut proposal = self.proposal_encoded(
            format!("commit-{command}"),
            Observation::Admission(sequence),
            revision,
            &initial,
            &next,
            continuation,
        )?;
        drop(initial);
        proposal.state = start_state;
        // Per owner epoch: a stage an earlier process began cannot be continued.
        let stage = format!(
            "{}-e{}",
            if revision == 0 {
                "initial-workspace".to_string()
            } else {
                format!("workspace-{command}")
            },
            self.store.epoch()
        );
        let root = match start {
            Start::Same => None,
            Start::Root(root) => Some(root),
            Start::Import(files, links, directories) => Some(self.stage_workspace(
                stage,
                Tree {
                    files: vec![],
                    links,
                    directories,
                },
                files,
            )?),
            Start::Add(files) => {
                let tree = match self.store.head_root().map_err(store_error)?.1 {
                    Some(root) => self.store.tree_map(SCOPE, &root).map_err(store_error)?,
                    None => Tree::default(),
                };
                Some(self.stage_workspace(stage, tree, files)?)
            }
        };
        // The pictures that came with the prompt are kept, in a stage of their own (a
        // store too full for one keeps none: later requests then show the text alone).
        let fresh = std::mem::take(&mut self.driver.fresh_pictures);
        if !fresh.is_empty() {
            let kept = Stage {
                id: format!("pictures-{command}-e{}", self.store.epoch()),
                scope: SCOPE.into(),
                owner_epoch: self.store.epoch(),
            };
            if self.store.begin_stage(&kept).is_ok() {
                for (_, bytes) in &fresh {
                    let _ = self.store.put_object(&kept, bytes);
                }
            }
        }
        let committed = if let Some(root) = root {
            proposal.workspace = Some(root);
            self.store
                .commit_turn_workspace_start(&proposal)
                .map_err(store_error)?
        } else {
            self.store
                .commit_turn_action(&proposal)
                .map_err(store_error)?
        };
        self.committed(committed, next);
        self.emit(Event::Prompt {
            text: unpictured(&prompt),
        });
        if let Some(next) = &proposal.state {
            self.emit_state(&prior_state, next, committed);
        }
        Ok(Need::Continue)
    }
}

pub struct PackIdle {
    pub revision: u64,
    pub execution: String,
}

impl Step<'_> {
    pub fn pack_idle_need(&mut self, revision: u64) -> Result<Option<PackIdle>> {
        if !self.env.pack_active(self.store)? {
            return Ok(None);
        }
        let (head, state) = self.head()?;
        if head != revision {
            return Ok(None);
        }
        Ok(Some(PackIdle {
            revision,
            execution: state.execution().into(),
        }))
    }

    pub fn pack_idle_done(&self, end: PackEnd) -> Option<FollowUp> {
        for note in &end.notes {
            self.emit(Event::Nested { label: note });
        }
        end.follow_up
    }

    pub fn follow_up_done(
        &mut self,
        need: PackIdle,
        follow: FollowUp,
        waited: bool,
    ) -> Result<Need> {
        if !waited {
            self.env
                .cancel_follow_up(self.store, need.revision, &need.execution)?;
            return Ok(Need::Stopped(Stop::Complete));
        }
        Ok(Need::Start(Box::new(StartCall {
            prompt: follow.prompt,
            start: Start::Same,
            state: None,
            joined: vec![],
        })))
    }
}

impl Step<'_> {
    /// Rewinds to the newest point before the pending model request so the next drive
    /// prepares it again under a fresh identity (a settled point re-sends its prompt).
    /// Jobs keep running and queued settings stay: only the request is undone. A `cut`
    /// for queued messages names that point (`redo_point`) and nothing else will do;
    /// there they are read first, or, re-sending a turn's prompt, join it.
    pub fn retry_in_place(&mut self, cut: Option<u64>) -> Result<Need> {
        let targets = self.store.rewind_targets(SCOPE).map_err(store_error)?;
        let Some(target) = targets.first().copied() else {
            return Err(
                "the session's first request cannot be re-sent automatically; run `spindle retry`"
                    .into(),
            );
        };
        if cut.is_some_and(|point| point != target.revision) {
            return Err(
                "the reply was cut, but the point before its request cannot be restored; \
                 the request has an unknown outcome (it may have been billed); run `spindle retry`"
                    .into(),
            );
        }
        self.retry_to(target, cut.is_some())
    }

    /// Goes back to `target` and goes on from there: a mid-turn point prepares its
    /// request again; a settled one starts the turn again with its prompt (a `cut`
    /// joins the messages waiting to it, as the user would have written them).
    fn retry_to(&mut self, target: crate::rewind::RewindTarget, cut: bool) -> Result<Need> {
        let (revision, state) = self.head()?;
        let prompt = state
            .transcript_ref()
            .map_err(turn_error)?
            .messages
            .iter()
            .rev()
            .find(|message| is_prompt(message))
            .map(|message| text_of(&message.content));
        if !cut {
            self.emit(Event::Retrying {
                target: target.revision,
                head: revision,
            });
        }
        // A turn's first request re-sends its prompt from the end of the turn before; the
        // files it brought (attachments) are in the workspace the request saw.
        let started = self.store.head_root().map_err(store_error)?.1;
        // The app state the interrupted turn had (its prompt's, and any change made
        // before its request) comes back with the restarted turn.
        let carried = self.store.app_state(SCOPE, revision).map_err(store_error)?;
        self.rewind_to(target.revision, true)?;
        if target.kind == RewindTargetKind::Settled {
            let mut prompt = prompt.ok_or("the interrupted prompt could not be found")?;
            let current = self.store.head_root().map_err(store_error)?.1;
            let start = match started {
                Some(root) if Some(&root) != current.as_ref() => Start::Root(root),
                _ => Start::Same,
            };
            // A turn starts with one message: the waiting ones join the prompt they
            // followed, as the user would have written it.
            let joined = match cut {
                true => self.inbox.take_steering(),
                false => vec![],
            }
            .into_iter()
            .filter(|text| !text.trim().is_empty() && text.len() <= MAX_STEER)
            .collect::<Vec<_>>();
            for text in &joined {
                prompt = format!("{prompt}\n\n{text}");
            }
            return Ok(Need::Start(Box::new(StartCall {
                prompt,
                start,
                state: Some(StartState::Exact(carried)),
                joined,
            })));
        }
        Ok(Need::Continue)
    }
}

impl Step<'_> {
    /// A message for a turn stopped part way. Resting between its steps (the user's stop
    /// recorded the call it cut off), the turn takes it as its next user message, read
    /// after the results it has, and goes on. Stopped in its model request (never sent,
    /// refused, or cut off with an unknown outcome that stays counted as possibly billed),
    /// it goes back to the point before that request, as `retry` does, and reads the
    /// message there. Committed as any steering update is: admitted, then committed.
    pub(crate) fn say(&mut self, text: String) -> Result<Need> {
        if text.trim().is_empty() || text.len() > MAX_STEER {
            return Err(format!("a message is 1-{MAX_STEER} bytes"));
        }
        let (revision, state) = self.head()?;
        match state.control().phase() {
            Phase::Ready | Phase::AfterTools | Phase::FinalReview => {
                self.commit_steer(revision, state, text)?;
                Ok(Need::Continue)
            }
            Phase::ModelWait => {
                let Some(Effect::Model { id, .. }) = state
                    .pending_effects()
                    .map_err(turn_error)?
                    .into_iter()
                    .next()
                else {
                    return Err("no pending model request".into());
                };
                let attempt = self.store.attempt_for(&id).map_err(store_error)?;
                // A saved reply the turn cannot adopt is gone back past, as retry does.
                if let Some(attempt) = &attempt
                    && let Some(bytes) = self.store.receipt(&attempt.id).map_err(store_error)?
                    && self.adoption(revision, &state, &attempt.id, &bytes).is_ok()
                {
                    return Err("the reply to this turn's last request is saved: continue \
                                reads it in, then send the message"
                        .into());
                }
                let targets = self.store.rewind_targets(SCOPE).map_err(store_error)?;
                let Some(target) = targets.first().copied() else {
                    return Err("this is the session's first request, with no point before \
                                it to go back to: retry it, or take it back"
                        .into());
                };
                if attempt.is_some() {
                    self.emit(Event::Retrying {
                        target: target.revision,
                        head: revision,
                    });
                }
                if target.kind == RewindTargetKind::Settled {
                    // The turn starts again with its prompt and the message joined to it.
                    self.inbox.return_steering(vec![text]);
                    return self.retry_to(target, true);
                }
                self.retry_to(target, true)?;
                let (revision, state) = self.head()?;
                self.commit_steer(revision, state, text)?;
                Ok(Need::Continue)
            }
            Phase::ToolsWait => Err("a tool call of this turn has no recorded result yet: \
                                     continue settles it first, then send the message"
                .into()),
            Phase::Stopped(Stop::Complete) => {
                Err("the turn is complete; send the message as a prompt".into())
            }
            Phase::Stopped(stop) => Err(stopped_first(stop, "spindle")),
            Phase::Preparing => Err("unexpected turn phase".into()),
        }
    }

    /// Commits `text` as the user's next message at the resting head `revision`. A
    /// message an earlier owner admitted here and never committed goes first.
    fn commit_steer(
        &mut self,
        mut revision: u64,
        mut state: std::sync::Arc<TurnContinuation>,
        text: String,
    ) -> Result<()> {
        loop {
            let command = format!("steer-r{revision}");
            let admitted = match self.store.admitted(SCOPE, &command).map_err(store_error)? {
                Some(payload) => match Action::decode(&payload).map_err(store_error)? {
                    Action::Steer { text } => Some(text),
                    _ => {
                        return Err(format!(
                            "`{command}` holds another command; run `spindle doctor`"
                        ));
                    }
                },
                None => None,
            };
            let next = admitted.clone().unwrap_or_else(|| text.clone());
            let after = crate::turn::steered(&state, next.clone()).map_err(turn_error)?;
            self.commit_action(
                command,
                &Action::Steer { text: next.clone() },
                &state,
                after,
            )?;
            self.emit(Event::Steered { text: &next });
            if admitted.is_none_or(|earlier| earlier == text) {
                return Ok(());
            }
            (revision, state) = self.head()?;
        }
    }

    /// `retry` at a turn resting between its steps (a stop recorded the call it cut off):
    /// back to the point before the request whose reply made its last calls, asked again
    /// (a request that may be billed again), or the turn started again with its prompt.
    pub(crate) fn retry_step(&mut self, state: &TurnContinuation) -> Result<Retry> {
        let ordinal = state.control().request_ordinal();
        if ordinal == 0 {
            return Err("no model step of this turn to retry; continue sends its request".into());
        }
        // A rewind to just before the turn's next request (a retry, or another model
        // chosen there) forks the turn under a fresh execution: its last request was made
        // under the execution it was forked from (perhaps a fork itself). A fork is
        // taken out of `sources` once followed, so the search ends.
        let mut execution = state.execution().to_string();
        let mut sources = None;
        let prepared = loop {
            let request = format!("{execution}/m/{ordinal}");
            if let Some(revision) = self.store.intent_revision(&request).map_err(store_error)? {
                break revision;
            }
            if sources.is_none() {
                sources = Some(self.store.fork_sources(SCOPE).map_err(store_error)?);
            }
            let Some(source) = sources
                .as_mut()
                .and_then(|sources| sources.remove(&execution))
            else {
                return Err("the turn's last request was not found".into());
            };
            let snapshot = self.store.snapshot_at(SCOPE, source).map_err(store_error)?;
            execution = crate::turn::restored(&snapshot.continuation)
                .map_err(turn_error)?
                .execution()
                .to_string();
        };
        let targets = self.store.rewind_targets(SCOPE).map_err(store_error)?;
        match targets.iter().find(|target| target.revision < prepared) {
            Some(target) => self.retry_to(*target, false).map(Retry::InPlace),
            // Its step came from the session's first request: nothing is before it, and
            // the session has done work since, so no fresh store stands in for it.
            None => Err(FIRST_STEP_RETRY.into()),
        }
    }

    /// `retry` at a turn its replies halted: cut off unfinished again and again (each
    /// asked again in vain), or filtered. Continuing cannot go on from there: back to the
    /// newest point before the first of those requests, where the turn was not yet
    /// recovering, and asked again with its attempts fresh (requests that may be billed
    /// again); a settled point starts the turn again with its prompt. The newer points
    /// would only ask what was already asked, with no attempt left. When the first of
    /// them was the session's first request (no point comes before it), back to the
    /// oldest point there is, after its first reply, with the attempts left there.
    pub(crate) fn retry_halted(&mut self) -> Result<Retry> {
        let mut oldest = None;
        for target in self.store.rewind_targets(SCOPE).map_err(store_error)? {
            let fresh = target.kind == RewindTargetKind::Settled || {
                let snapshot = self
                    .store
                    .snapshot_at(SCOPE, target.revision)
                    .map_err(store_error)?;
                crate::turn::restored(&snapshot.continuation)
                    .map_err(turn_error)?
                    .control()
                    .recovery()
                    == Default::default()
            };
            if fresh {
                return self.retry_to(target, false).map(Retry::InPlace);
            }
            oldest = Some(target);
        }
        match oldest {
            Some(target) => self.retry_to(target, false).map(Retry::InPlace),
            None => Err(FIRST_REPLIES_RETRY.into()),
        }
    }
}

pub enum ModelNext {
    Adopted,
    Retry(Rejection),
    Need(Need),
}

pub struct StartCall {
    pub prompt: String,
    pub start: Start,
    pub state: Option<StartState>,
    pub joined: Vec<String>,
}

impl Step<'_> {
    pub fn model_delivered(
        &mut self,
        need: ModelNeed,
        sent: ModelSent,
        retries: &mut u32,
    ) -> Result<Need> {
        match self.model_sent(need, sent)? {
            ModelNext::Adopted => {
                *retries = 0;
                Ok(Need::Continue)
            }
            ModelNext::Need(need) => {
                *retries = 0;
                Ok(need)
            }
            ModelNext::Retry(rejection) => self.backoff(rejection, retries).map(Need::Wait),
        }
    }

    pub fn stopped_next(&mut self, revision: u64, stop: Stop) -> Result<Need> {
        if stop == Stop::Complete {
            let (_, state) = self.head()?;
            if let Some(need) = self.task_report_need(revision, &state)? {
                return Ok(need);
            }
        }
        if stop == Stop::Complete
            && let Some(idle) = self.pack_idle_need(revision)?
        {
            return Ok(Need::PackIdle(idle));
        }
        Ok(Need::Stopped(stop))
    }
}

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} [...]", &text[..end])
}

/// Tool results at least this long are what clearing (`cleared`) takes out.
const CLEARED_FROM: usize = 2048;
/// What a cleared tool result begins with (the rest says what it was).
pub(crate) const CLEARED: &str = "[Cleared to make room in the history:";

/// The history with the long tool results of `messages[..cut]` (the part a compaction
/// would fold into its summary) each cleared to a line saying what it was and how long:
/// what the model read there it has acted on, and what it needs again it reads again (a
/// page, a file, a command's output kept in the workspace). None when none is long.
fn cleared(transcript: &TranscriptCheckpoint, cut: usize) -> Option<TranscriptCheckpoint> {
    let mut replacement = transcript.clone();
    let mut any = false;
    for message in &mut replacement.messages[..cut.min(transcript.messages.len())] {
        for block in &mut message.content {
            let Block::ToolResult { content, .. } = block else {
                continue;
            };
            if content.len() < CLEARED_FROM || content.starts_with(CLEARED) {
                continue;
            }
            let first: String = content
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default()
                .chars()
                .take(160)
                .collect();
            *content = format!(
                "{CLEARED} {} characters, beginning \"{}\". Read it again if it is needed.]",
                content.chars().count(),
                first.trim()
            );
            any = true;
        }
    }
    any.then_some(replacement)
}

/// Whether `after` is `before` with tool results cleared (`cleared`) and nothing else
/// changed: the same messages, but for results whose text became a cleared line.
fn only_cleared(before: &TranscriptCheckpoint, after: &TranscriptCheckpoint) -> bool {
    before.messages.len() == after.messages.len()
        && before
            .messages
            .iter()
            .zip(&after.messages)
            .all(|(was, now)| {
                was.role == now.role
                    && was.content.len() == now.content.len()
                    && was.content.iter().zip(&now.content).all(|(was, now)| {
                        was == now
                            || matches!((was, now), (
                            Block::ToolResult { tool_use_id: id, is_error: failed, .. },
                            Block::ToolResult { tool_use_id: same, content, is_error: still, .. },
                        ) if id == same && failed == still && content.starts_with(CLEARED))
                    })
            })
}

fn message_size(message: &Message) -> usize {
    serde_json::to_vec(message)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX / 8)
}

/// Deterministic, host-produced compaction: older messages become one digest of the
/// prompts, replies and tool calls they held; about `keep` bytes of recent history stay
/// verbatim. The kept part starts at an assistant message, so tool results always
/// follow their calls. `notes` (the workspace as it stands, and the model's notes file:
/// `Step::workspace_notes`) go after the summary, so what the model goes on from names
/// the files it has. None if nothing can be dropped.
pub(crate) fn compacted(
    transcript: &TranscriptCheckpoint,
    keep: usize,
    summary: Option<&str>,
    notes: Option<&str>,
) -> Option<TranscriptCheckpoint> {
    let messages = &transcript.messages;
    let (cut, prompt) = compaction_cut(messages, keep)?;
    let mut digest = match summary.map(str::trim) {
        // A summary far shorter than what it replaces (a model that answered with a
        // fragment) keeps the plain record of that part beside it.
        Some(summary)
            if summary.len() < THIN_SUMMARY
                && messages[..cut].iter().map(message_size).sum::<usize>() > 8 * THIN_SUMMARY =>
        {
            format!(
                "{summary}\n\nThat part step by step, as recorded:\n{}",
                digest(&messages[..cut], prompt)
            )
        }
        Some(summary) => summary.to_string(),
        None => digest(&messages[..cut], prompt),
    };
    if let Some(notes) = notes.map(str::trim).filter(|notes| !notes.is_empty()) {
        digest = format!("{digest}\n\n{notes}");
    }
    let mut replacement = vec![Message {
        role: "user".into(),
        content: vec![Block::Text {
            text: format!("{COMPACTED}\n{digest}\n{COMPACTED_TRAILER}"),
        }],
    }];
    replacement.extend(prompt.map(|index| messages[index].clone()));
    replacement.extend(messages[cut..].iter().cloned());
    if replacement.len() > messages.len() {
        return None;
    }
    Some(TranscriptCheckpoint {
        route_binding: transcript.route_binding.clone(),
        messages: replacement,
    })
}

/// Paths a finished task's `changes` touch that the session changed too since the
/// task began (`base`, its tree then; `head`, the tree now): each as a file, link or
/// directory, in either, differs. A path under a changed directory, or over one,
/// conflicts too.
fn task_conflicts(base: &Tree, head: &Tree, changes: &crate::broker::Changes) -> Vec<String> {
    #[derive(PartialEq)]
    enum Node<'a> {
        File(&'a str, bool),
        Link(&'a str),
        Directory,
    }
    fn nodes(tree: &Tree) -> std::collections::BTreeMap<&str, Node<'_>> {
        tree.files
            .iter()
            .map(|entry| {
                (
                    entry.path.as_str(),
                    Node::File(&entry.object, entry.executable),
                )
            })
            .chain(
                tree.links
                    .iter()
                    .map(|link| (link.path.as_str(), Node::Link(&link.target))),
            )
            .chain(
                tree.directories
                    .iter()
                    .map(|path| (path.as_str(), Node::Directory)),
            )
            .collect()
    }
    let prior = nodes(base);
    let now = nodes(head);
    let changed: Vec<&str> = prior
        .keys()
        .chain(now.keys())
        .filter(|path| prior.get(**path) != now.get(**path))
        .copied()
        .collect();
    let overlap = |a: &str, b: &str| {
        a == b
            || a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'))
            || b.strip_prefix(a).is_some_and(|rest| rest.starts_with('/'))
    };
    let mut conflicts: Vec<String> = changes
        .writes
        .iter()
        .map(|(path, _, _)| path.as_str())
        .chain(changes.deletes.iter().map(String::as_str))
        .chain(changes.links.iter().map(|link| link.path.as_str()))
        .chain(changes.directories.iter().map(String::as_str))
        .filter(|path| changed.iter().any(|changed| overlap(path, changed)))
        .map(String::from)
        .collect();
    conflicts.sort();
    conflicts.dedup();
    conflicts
}

/// The changes that make `now` of `base` (a finished task's tree of its own session,
/// against the tree it began from): files written (their bytes through `read`, by
/// object), paths removed, links and empty directories added. What both hosts offer a
/// task's report (`Driver::offer_task_changes`). Over the merge limit (paths counted
/// first, bytes as they are read, so no more than the limit is ever held) nothing is
/// read further: `Err` names the limit, for the report to say.
#[cfg_attr(not(any(feature = "embedded", feature = "agent")), allow(dead_code))]
pub(crate) fn tree_changes(
    base: &Tree,
    now: &Tree,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<std::result::Result<crate::broker::Changes, String>> {
    let before: std::collections::HashMap<&str, (&str, bool)> = base
        .files
        .iter()
        .map(|entry| {
            (
                entry.path.as_str(),
                (entry.object.as_str(), entry.executable),
            )
        })
        .collect();
    let kept: std::collections::HashSet<&str> =
        now.files.iter().map(|entry| entry.path.as_str()).collect();
    let changed: Vec<&Entry> = now
        .files
        .iter()
        .filter(|entry| {
            before.get(entry.path.as_str()) != Some(&(entry.object.as_str(), entry.executable))
        })
        .collect();
    let mut deletes: Vec<String> = base
        .files
        .iter()
        .filter(|entry| !kept.contains(entry.path.as_str()))
        .map(|entry| entry.path.clone())
        .collect();
    let links: Vec<crate::workspace::Link> = now
        .links
        .iter()
        .filter(|link| !base.links.contains(link))
        .cloned()
        .collect();
    let directories: Vec<String> = now
        .directories
        .iter()
        .filter(|path| !base.directories.contains(path))
        .cloned()
        .collect();
    deletes.extend(
        base.links
            .iter()
            .filter(|link| !now.links.iter().any(|kept| kept.path == link.path))
            .map(|link| link.path.clone()),
    );
    deletes.extend(
        base.directories
            .iter()
            .filter(|path| !now.directories.contains(path))
            .cloned(),
    );
    let count = changed.len() + deletes.len() + links.len() + directories.len();
    let over = |count: usize, bytes: usize| {
        format!(
            "[task files not merged: {count} paths, {} MiB, over the merge limit ({} paths, {} MiB); they stay in the task's own session]",
            bytes / (1024 * 1024),
            MAX_TASK_MERGE_PATHS,
            MAX_TASK_MERGE_BYTES / (1024 * 1024)
        )
    };
    if count > MAX_TASK_MERGE_PATHS {
        return Ok(Err(over(count, 0)));
    }
    let mut writes = Vec::with_capacity(changed.len());
    let mut bytes = 0usize;
    for entry in changed {
        let content = read(&entry.object)?;
        bytes += content.len();
        if bytes > MAX_TASK_MERGE_BYTES {
            return Ok(Err(over(count, bytes)));
        }
        writes.push((entry.path.clone(), content, entry.executable));
    }
    Ok(Ok(crate::broker::Changes {
        writes,
        deletes,
        links,
        directories,
    }))
}

/// Where a compaction cuts: about `keep` bytes of recent history stay, starting at an
/// assistant message. Also the current prompt's index when it falls in the dropped
/// part; it stays verbatim (retry re-sends it), placed after the summary.
fn compaction_cut(messages: &[Message], keep: usize) -> Option<(usize, Option<usize>)> {
    let (mut kept, mut blocks) = (0usize, 0usize);
    let mut cut = None;
    for index in (1..messages.len()).rev() {
        kept += message_size(&messages[index]);
        blocks += messages[index].content.len();
        // At most `keep` bytes, and well under the engine's counts (`crowded`).
        let fits = kept <= keep && messages.len() - index <= KEEP_MESSAGES && blocks <= KEEP_BLOCKS;
        if messages[index].role == "assistant" {
            if fits || cut.is_none() {
                cut = Some(index);
            }
            if !fits {
                break;
            }
        }
    }
    let cut = cut?;
    let prompt = if messages[cut..].iter().any(is_prompt) {
        None
    } else {
        messages[..cut].iter().rposition(is_prompt)
    };
    Some((cut, prompt))
}

/// The text of an earlier compaction folded into the next one.
fn folded(text: &str) -> &str {
    text.trim_start_matches(COMPACTED)
        .trim_end()
        .trim_end_matches(COMPACTED_TRAILER)
        .trim_end()
        .trim_end_matches(CURRENT_REQUEST)
}

/// The deterministic digest of a compaction's dropped part.
fn digest(dropped: &[Message], prompt: Option<usize>) -> String {
    let messages = dropped;
    let mut entries = vec![];
    for (index, message) in messages.iter().enumerate() {
        if Some(index) == prompt {
            entries.push(CURRENT_REQUEST.into());
            continue;
        }
        for block in &message.content {
            match block {
                Block::Text { text } if text.starts_with(COMPACTED) => {
                    entries.push(clip(folded(text), 6 * 1024))
                }
                Block::Text { text } if message.role == "user" => {
                    entries.push(format!("User asked: {}", clip(text, 1024)))
                }
                Block::Text { text } | Block::PartialStream { text } => {
                    if !text.trim().is_empty() {
                        entries.push(format!("Assistant: {}", clip(text, 512)))
                    }
                }
                Block::ToolUse { name, input, .. } => {
                    entries.push(format!("Tool: {}", clip(&describe_call(name, input), 200)))
                }
                Block::ToolResult {
                    is_error: Some(true),
                    ..
                } => entries.push("  (that call failed)".into()),
                _ => {}
            }
        }
    }
    // Newest entries matter most; older ones are dropped first to bound the digest.
    let mut digest = vec![];
    let mut size = 0;
    for entry in entries.iter().rev() {
        size += entry.len() + 1;
        if size > 8 * 1024 {
            digest.push("(older history omitted)".to_string());
            break;
        }
        digest.push(entry.clone());
    }
    digest.reverse();
    digest.join("\n")
}

fn state_after(prior: &[u8], patch: &[u8]) -> Result<Vec<u8>> {
    crate::transition::apply_state_patch(prior, patch).map_err(|error| match error {
        Error::Exhausted => format!(
            "the app state would be over {} KiB",
            crate::transition::MAX_STATE / 1024
        ),
        _ => "`state` is a JSON merge patch: an object".into(),
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether a turn waits for its next model request with nothing in flight: its
/// settings may change there, since that request is prepared from them when it goes.
#[cfg(any(feature = "agent", feature = "embedded"))]
pub(crate) fn before_model(state: &TurnContinuation) -> bool {
    matches!(state.control().phase(), Phase::Ready | Phase::AfterTools)
        && state
            .pending_effects()
            .is_ok_and(|effects| effects.is_empty())
}

/// A user's request: an all-text user message that is neither a compaction digest nor
/// a message sent while the turn ran (steering).
pub(crate) fn is_prompt(message: &Message) -> bool {
    message.role == "user"
        && !message.content.is_empty()
        && message.content.iter().all(|block| {
            matches!(block, Block::Text { text }
                if !text.starts_with(COMPACTED) && !text.starts_with(STEERED) && !text.starts_with("[task "))
        })
}

/// How many pictures come with one prompt at most (`Driver::attach_pictures`): those
/// the user attached to their message. They stay in view until a later prompt brings its
/// own, whatever the results in between picture.
pub(crate) const ATTACHED_SHOWN: usize = 4;

/// What a prompt's text ends with when pictures came with it: their digests, which
/// `shape::pictured` reads back. The engine's own line: `unpictured` takes it off what a client
/// is shown of the message.
const PICTURES_LINE: &str = "\n\n[Shown with this message to a model that takes images: ";

/// The line for pictures of these digests (none: no line).
pub(crate) fn pictures_line(digests: &[String]) -> String {
    match digests {
        [] => String::new(),
        digests => format!("{PICTURES_LINE}{}]", digests.join(" ")),
    }
}

/// A prompt's text without its pictures line, and that line's digests.
pub(crate) fn pictures_of(text: &str) -> Option<(&str, Vec<&str>)> {
    let at = text.rfind(PICTURES_LINE)?;
    let digests: Vec<&str> = text[at + PICTURES_LINE.len()..]
        .strip_suffix(']')?
        .split(' ')
        .collect();
    digests
        .iter()
        .all(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
        .then_some((&text[..at], digests))
}

/// The digests of the pictures that came with a prompt of this text.
pub(crate) fn attached(text: &str) -> Vec<&str> {
    pictures_of(text).map_or(vec![], |(_, digests)| digests)
}

/// A prompt's text as its sender wrote it: without the engine's pictures line.
pub(crate) fn unpictured(text: &str) -> &str {
    pictures_of(text).map_or(text, |(written, _)| written)
}

const BAD_FILES: &str = "the files do not form a valid workspace (paths are relative, without \
     empty, `.` or `..` parts; a file cannot sit where a file or link already is)";

/// `tree` with `files` added (a path already there, as a file, link or empty directory,
/// is replaced), each file under its object digest.
fn planned_tree(mut tree: Tree, files: &[File]) -> Tree {
    for (path, bytes, executable) in files {
        let inside = |directory: &str| path.starts_with(&format!("{directory}/"));
        tree.files.retain(|entry| entry.path != *path);
        tree.links.retain(|link| link.path != *path);
        tree.directories
            .retain(|directory| directory != path && !inside(directory));
        tree.files.push(Entry {
            path: path.clone(),
            object: crate::artifact::object_digest(bytes),
            executable: *executable,
        });
    }
    tree.files.sort_by(|a, b| a.path.cmp(&b.path));
    tree
}

/// The result of a call of a batch the user stopped before that call started.
pub const STOPPED_BEFORE: &str = "Not run: the user stopped the turn before this call started.";
/// Why `retry` cannot redo a stopped step that the session's first request made.
pub const FIRST_STEP_RETRY: &str = "this step came from the session's first request, which \
has no point before it to go back to: take that message back to start again, or continue";
/// Why a turn that stopped part way takes no new prompt or message, and the way on: a
/// rewind, for a turn its replies halted a retry from before them
/// (`Step::retry_halted`), or for one paused at its step limit a continue. `cli`: the program the commands are typed to (`spindle`), or
/// empty for an embedded host's calls.
pub(crate) fn stopped_first(stop: Stop, cli: &str) -> String {
    let command = |name: &str| match cli {
        "" => name.to_string(),
        cli => format!("{cli} {name}"),
    };
    // A pause at the step limit is no failure to take back: Continue goes on with it.
    if stop == Stop::Iterations {
        return format!(
            "the last turn is paused at its step limit; run `{}` to go on with it, or rewind \
             to a target first (`{}`)",
            command("continue"),
            command("targets")
        );
    }
    let retry = match stop {
        Stop::RecoveryBudget | Stop::ContentFilter => format!(
            "run `{}` to ask again from before those replies, or ",
            command("retry")
        ),
        _ => String::new(),
    };
    format!(
        "the last turn stopped ({}); {retry}rewind to a target first (`{}`)",
        stop_text(stop),
        command("targets")
    )
}
/// Why `retry` cannot ask again from before the replies that halted a turn.
pub const FIRST_REPLIES_RETRY: &str = "the replies that stopped this turn began with the \
session's first request, which has no point before it to go back to: take that message back \
to start again";
/// Why files cannot go with a message for a turn stopped part way.
pub const STOPPED_TEXT_ONLY: &str = "this turn was stopped part way and takes a message \
without files: send the text alone (or continue it), then the files with the next message";
/// Why a turn the user stopped ends where it is: it rests between its steps.
pub const STOPPED_HERE: &str = "stopped by the user; the turn rests here: send a message to go \
on with it, or continue, retry or rewind it";
/// What a compaction asked for between turns says when it can fold nothing: every
/// compaction must make the history a quarter smaller, and the newest of it stays.
pub const NOTHING_TO_COMPACT: &str = "there is too little history to compact: what a      compaction keeps as it is (the newest messages) is most of it";
/// Why a turn stops when the provider keeps saying the request is too long.
const OVERFLOW_STUCK: &str = "the request does not fit the model's context window (the \
     provider refused it, or the model's reply was cut off with the window full), and the \
     history cannot be compacted further; rewind to an earlier point (`spindle targets`) or \
     start a new thread";

/// Longest message the turn state accepts as steering.
pub const MAX_STEER: usize = 64 * 1024;

/// How a steering message starts in history (the engine's shared wrapper).
const STEERED: &str = "[queued-user-update]";

/// What the user wrote in a steering message: the wrapper's guidance for the model
/// ends at its first `User update:` line, and the rest is the literal text.
pub fn steered_text(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(STEERED)?;
    rest.split_once("\nUser update:\n").map(|(_, user)| user)
}

/// Adds `steer` (what the user wrote) to each steering message's text block among
/// `messages` (the transcript's JSON form), so screens show the user's words and not
/// the guidance the model reads with them.
pub fn annotate_steering(messages: &mut Value) {
    for message in messages.as_array_mut().into_iter().flatten() {
        if message["role"] != "user" {
            continue;
        }
        for block in message["content"].as_array_mut().into_iter().flatten() {
            if block["type"] == "text"
                && let Some(user) = block["text"].as_str().and_then(steered_text)
            {
                block["steer"] = json!(user);
            }
        }
    }
}

/// The prompt of an admitted turn start, if `payload` is one.
fn admitted_prompt(payload: &[u8]) -> Option<String> {
    let Ok(Action::Start { initial, .. }) = Action::decode(payload) else {
        return None;
    };
    let transcript = crate::turn::restored(&initial)
        .ok()?
        .into_transcript()
        .ok()?;
    match transcript.messages.last()?.content.as_slice() {
        [Block::Text { text }] => Some(text.clone()),
        _ => None,
    }
}

/// Another owner, or a connection briefly holding SQLite's lock, has the store.
const LOCKED: &str = "another spindle process or connection is using this session's store; \
wait for it to finish, then run the command again";

/// A full disk or quota. Nothing saved is lost: the step that failed is repeated (or
/// found saved after all) once there is room.
const DISK_FULL: &str = "the disk is full, so the session could not save its next step; \
free some space, then run `spindle continue` (it resumes from the last saved step)";

pub(crate) fn store_error(error: Error) -> String {
    match error {
        Error::Locked => LOCKED.into(),
        error if error.is_disk_full() => DISK_FULL.into(),
        Error::Sql(rusqlite::Error::SqliteFailure(failure, _))
            if failure.code == rusqlite::ErrorCode::SystemIoFailure =>
        {
            "the disk reported an error while the session was saving a step (SQLite I/O error); \
             check the disk and free space, then run `spindle continue`"
                .into()
        }
        Error::Paused => {
            "the session's store is paused (an earlier storage error, or a rewind still being \
             finished); run the command again"
                .into()
        }

        Error::Exhausted => {
            "a store capacity limit was reached (revisions or stored files); `spindle doctor` shows which".into()
        }
        Error::Model(error) => model_error(error),
        error @ Error::TooLarge { .. } => error.to_string(),
        other => format!("store refused the step ({other:?})"),
    }
}

/// A reply that could not be read, saying why when the parser said (`why`): an error
/// the provider streamed after its reply began is the provider's own, not unreadable.
/// Only the hosts that parse replies (native `agent`, `embedded`) use it.
#[cfg(any(feature = "agent", feature = "embedded"))]
pub(crate) fn unreadable(why: Option<&str>) -> String {
    let failed = model_error(crate::ModelError::Protocol);
    let Some(why) = why else {
        return failed;
    };
    // The parser words a streamed error `provider stream error [contract]: …`.
    let said = why
        .strip_prefix("provider stream error [")
        .and_then(|rest| rest.split_once("]: "))
        .map(|(_, said)| said)
        .filter(|said| !said.trim().is_empty());
    match said {
        Some(said) => format!("the provider ended its reply with an error ({said})"),
        None => format!("{failed} ({why})"),
    }
}

/// What a reply that could not be read comes to (`unreadable` says why): an error the
/// provider streamed after its reply began that says it is passing (overloaded, rate
/// limited, a server error, try again) is a dropped reply, its outcome unknown, which a
/// session that chose `resend_unknown` sends again (bounded, counted as possibly billed);
/// anything else fails the step as before.
#[cfg(any(feature = "agent", feature = "embedded"))]
pub(crate) fn protocol_failure(why: Option<&str>) -> ModelFailure {
    let said = unreadable(why);
    // Z.ai's plan and balance refusals name a rate limit but do not pass.
    if let Some(refused) = why.and_then(zai_refusal) {
        return ModelFailure::Failed(format!("{refused}: {said}"));
    }
    let passing = why.is_some_and(|why| {
        let why = why.to_ascii_lowercase();
        why.starts_with("provider stream error [")
            && [
                "overload",
                "rate limit",
                "rate_limit",
                "too many requests",
                "server_error",
                "server error",
                "internal error",
                "internal_error",
                "api_error",
                "try again",
                "timeout",
                "timed out",
                "temporarily",
                "unavailable",
                "capacity",
            ]
            .iter()
            .any(|word| why.contains(word))
            // A request the model cannot take (too long for it, say) fails the same
            // way however often it is sent, whatever else its words say.
            && ![
                "invalid_request",
                "context length",
                "context window",
                "context_length",
                "maximum context",
                "too long",
                "too large",
            ]
            .iter()
            .any(|word| why.contains(word))
    });
    match passing {
        true => ModelFailure::Dropped(said),
        false => ModelFailure::Failed(said),
    }
}

/// A model send's failure as people read it.
pub(crate) fn model_error(error: crate::ModelError) -> String {
    match error {
        crate::ModelError::Http(401 | 403) => "the provider rejected the credentials".into(),
        crate::ModelError::Http(429) => "the provider rate-limited the request (HTTP 429)".into(),
        crate::ModelError::Http(status) => format!("the provider returned HTTP {status}"),
        crate::ModelError::Deadline => "the provider did not answer in time".into(),
        crate::ModelError::Transport => "the connection to the provider failed".into(),
        crate::ModelError::Unsent => "could not connect to the provider; nothing was sent".into(),
        crate::ModelError::Interrupted => "stopped while waiting for the provider's reply".into(),
        crate::ModelError::Protocol => "the provider stream could not be parsed".into(),
        crate::ModelError::Exhausted => "the provider response was too large".into(),
        other => format!("provider attempt failed ({other:?})"),
    }
}

pub(crate) fn context_overflow(status: u16, body: &str) -> bool {
    let body = body.to_ascii_lowercase();
    matches!(status, 400 | 413 | 422)
        && [
            "context_length",
            "context length",
            "context window",
            "maximum context",
            "too many tokens",
            "prompt is too long",
            "input is too long",
            "exceeds max length",
            "reduce the length",
        ]
        .iter()
        .any(|phrase| body.contains(phrase))
}

pub(crate) fn transcript_bytes(transcript: &TranscriptCheckpoint) -> Result<Vec<u8>> {
    transcript
        .checkpoint()
        .map_err(|error| format!("history rejected ({error:?})"))
}

/// `transcript_bytes(transcript)?.len()`, without building them.
fn transcript_len(transcript: &TranscriptCheckpoint) -> Result<usize> {
    transcript
        .checkpoint_len()
        .map_err(|error| format!("history rejected ({error:?})"))
}

/// Why a saved reply cannot be read into the turn, pointing at the way on: `retry`
/// treats it as an unknown outcome and asks again (`Driver::retry`).
fn unadoptable(why: String) -> String {
    format!(
        "the reply saved for this request cannot be used ({why}); `spindle retry` asks for \
         it again (it may be billed again)"
    )
}

fn turn_error(error: dext_transcript::continuation::Error) -> String {
    format!("turn state rejected the step ({error:?})")
}

pub(crate) fn stated_output_limit(status: u16, body: &str, sent: u32) -> Option<u32> {
    let lower = body.to_ascii_lowercase();
    if !matches!(status, 400 | 422)
        || context_overflow(status, body)
        || ![
            "max_tokens",
            "max_output_tokens",
            "max_completion_tokens",
            "output tokens",
            "completion tokens",
        ]
        .iter()
        .any(|phrase| lower.contains(phrase))
    {
        return None;
    }
    lower
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|digits| digits.parse::<u32>().ok())
        .filter(|number| (1024..sent).contains(number))
        .max()
}

/// Whether a provider's refusal says the model takes no images (a route the catalog
/// says takes them, on a model or a server that does not): a client error, or the 500 a
/// local server answers with, that names them.
pub(crate) fn refuses_images(status: u16, body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    matches!(status, 400 | 404 | 415 | 422 | 500)
        && ["image", "vision", "multimodal", "multi-modal"]
            .iter()
            .any(|word| lower.contains(word))
}

pub fn describe_call(name: &str, input: &Value) -> String {
    let path = input["path"].as_str().unwrap_or("?");
    let line = match name {
        "bash" => format!(
            "$ {}",
            input["command"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| input.to_string())
        ),
        "read_file" => match input["offset"].as_u64() {
            Some(offset) => format!("read {path} from line {offset}"),
            None => format!("read {path}"),
        },
        "write_file" => format!(
            "write {path} ({} bytes)",
            input["content"].as_str().map(str::len).unwrap_or_default()
        ),
        "edit_file" => format!("edit {path}"),
        "start_job" => format!(
            "& {}",
            input["command"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| input.to_string())
        ),
        "read_job" => match (input["job"].as_str(), input["wait"].as_u64()) {
            (None, _) => "list background jobs".into(),
            (Some(job), Some(wait)) if wait > 0 => format!("read {job} (wait up to {wait} s)"),
            (Some(job), _) => format!("read {job}"),
        },
        "stop_job" => format!("stop {}", input["job"].as_str().unwrap_or("?")),
        "show" => format!(
            "show {}",
            input["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        "settings" if input.as_object().is_none_or(|fields| fields.is_empty()) => {
            "read settings".into()
        }
        "spindle_source" => format!(
            "spindle source: {}",
            input["action"].as_str().unwrap_or("?")
        ),
        "spindle_install" => format!(
            "request install: {}",
            input["summary"].as_str().unwrap_or_default()
        ),
        "run_code" => format!(
            "{} script:\n{}",
            input["language"].as_str().unwrap_or("?"),
            input["code"].as_str().unwrap_or_default()
        ),
        other => format!("{other} {input}"),
    };
    let mut lines = line.lines();
    let first: String = lines.next().unwrap_or_default().chars().take(300).collect();
    match lines.count() {
        0 => first,
        more => format!("{first}\n  ... ({more} more lines)"),
    }
}

impl Step<'_> {
    /// The head revision and its turn: the one this driver last committed or read
    /// (a revision's turn never changes), else restored from the store.
    pub(crate) fn head(&mut self) -> Result<(u64, std::sync::Arc<TurnContinuation>)> {
        let revision = self.store.head_revision().map_err(store_error)?;
        if revision == 0 {
            return Err("this session has no turns yet".into());
        }
        if let Some((kept, state)) = &self.driver.head
            && *kept == revision
        {
            return Ok((revision, state.clone()));
        }
        let snapshot = self.store.snapshot().map_err(store_error)?;
        let state =
            std::sync::Arc::new(crate::turn::restored(&snapshot.continuation).map_err(turn_error)?);
        self.driver.head = Some((snapshot.revision, state.clone()));
        Ok((snapshot.revision, state))
    }
    /// Keeps `state` as the turn of `revision`, just committed.
    pub(crate) fn committed(&mut self, revision: u64, state: TurnContinuation) {
        self.driver.head = Some((revision, std::sync::Arc::new(state)));
    }
    pub(crate) fn proposal(
        &mut self,
        id: String,
        observation: Observation,
        expected_revision: u64,
        before: &TurnContinuation,
        after: &TurnContinuation,
    ) -> Result<Proposal> {
        let continuation = after.checkpoint().map_err(turn_error)?;
        self.proposal_encoded(
            id,
            observation,
            expected_revision,
            before,
            after,
            continuation,
        )
    }
    /// `proposal`, with `after` encoded already (`continuation`).
    pub(crate) fn proposal_encoded(
        &mut self,
        id: String,
        observation: Observation,
        expected_revision: u64,
        before: &TurnContinuation,
        after: &TurnContinuation,
        continuation: Vec<u8>,
    ) -> Result<Proposal> {
        Ok(Proposal {
            id,
            scope: SCOPE.into(),
            observation,
            expected_revision,
            owner_epoch: self.store.epoch(),
            engine: ENGINE.into(),
            continuation,
            workspace: None,
            effects: new_intents(Some(before), after).map_err(store_error)?,
            state: None,
        })
    }
    pub(crate) fn admit(&mut self, id: &str, action: &Action) -> Result<u64> {
        let lineage = self.store.lineage().map_err(store_error)?;
        let admission = self
            .store
            .admit(&Command {
                scope: SCOPE.into(),
                id: id.into(),
                lineage,
                kind: ENGINE.into(),
                payload: action.encode().map_err(store_error)?,
            })
            .map_err(store_error)?;
        Ok(admission.sequence)
    }
    pub(crate) fn turn_command(&mut self, revision: u64, prompt: &str) -> Result<String> {
        let base = if revision == 0 {
            "start".to_string()
        } else {
            format!("turn-r{revision}")
        };
        let mut command = base.clone();
        for next in 2.. {
            let Some(payload) = self.store.admitted(SCOPE, &command).map_err(store_error)? else {
                break;
            };
            if admitted_prompt(&payload).as_deref() == Some(prompt) {
                return Ok(command);
            }
            command = format!("{base}-{next}");
        }
        if command != base {
            self.drop_queued()?;
        }
        Ok(command)
    }
    pub(crate) fn commit_action(
        &mut self,
        id: String,
        action: &Action,
        before: &TurnContinuation,
        after: TurnContinuation,
    ) -> Result<u64> {
        let continuation = after.checkpoint().map_err(turn_error)?;
        self.commit_encoded(id, action, before, after, continuation)
    }
    /// `commit_action`, with `after` encoded already (`continuation`).
    pub(crate) fn commit_encoded(
        &mut self,
        id: String,
        action: &Action,
        before: &TurnContinuation,
        after: TurnContinuation,
        continuation: Vec<u8>,
    ) -> Result<u64> {
        let sequence = self.admit(&id, action)?;
        let revision = self.store.head_revision().map_err(store_error)?;
        let proposal = self.proposal_encoded(
            format!("commit-{id}"),
            Observation::Admission(sequence),
            revision,
            before,
            &after,
            continuation,
        )?;
        let committed = self
            .store
            .commit_turn_action(&proposal)
            .map_err(store_error)?;
        self.committed(committed, after);
        Ok(committed)
    }
    /// `commit_action` with a workspace root for the revision it makes: a task's
    /// report with the files it brings (`Store::commit_turn_task_report`).
    pub(crate) fn commit_action_with_workspace(
        &mut self,
        id: String,
        action: &Action,
        before: &TurnContinuation,
        after: TurnContinuation,
        root: String,
    ) -> Result<u64> {
        let continuation = after.checkpoint().map_err(turn_error)?;
        let sequence = self.admit(&id, action)?;
        let revision = self.store.head_revision().map_err(store_error)?;
        let mut proposal = self.proposal_encoded(
            format!("commit-{id}"),
            Observation::Admission(sequence),
            revision,
            before,
            &after,
            continuation,
        )?;
        proposal.workspace = Some(root);
        let committed = self
            .store
            .commit_turn_task_report(&proposal)
            .map_err(store_error)?;
        self.committed(committed, after);
        Ok(committed)
    }
    pub(crate) fn intent(&mut self, effect: &str) -> Result<(u64, EffectIntent)> {
        let revision = self
            .store
            .intent_revision(effect)
            .map_err(store_error)?
            .ok_or("the pending step has no committed intent")?;
        let intent = self
            .store
            .intents(revision)
            .map_err(store_error)?
            .into_iter()
            .find(|intent| intent.id == effect)
            .ok_or("the pending step has no committed intent")?;
        Ok((revision, intent))
    }
    pub(crate) fn stage_workspace(
        &mut self,
        id: String,
        tree: Tree,
        files: Vec<File>,
    ) -> Result<String> {
        let stage = Stage {
            id,
            scope: SCOPE.into(),
            owner_epoch: self.store.epoch(),
        };
        self.store.begin_stage(&stage).map_err(store_error)?;
        for (_, bytes, _) in &files {
            self.store.put_object(&stage, bytes).map_err(store_error)?;
        }
        let tree = planned_tree(tree, &files);
        // Only a tree the store cannot take is the files' fault; a disk that filled
        // while its manifest was written (or any other storage failure) says so.
        self.store
            .stage_tree(&stage, &tree)
            .map_err(|error| match error {
                Error::Invalid => BAD_FILES.into(),
                other => store_error(other),
            })
    }
    pub(crate) fn ensure_idle(&mut self) -> Result<()> {
        if self.store.head_revision().map_err(store_error)? == 0 {
            return Ok(());
        }
        let (_, prior) = self.head()?;
        match prior.control().phase() {
            Phase::Stopped(Stop::Complete) => Ok(()),
            Phase::Stopped(stop) => Err(stopped_first(stop, "spindle")),
            _ => Err("a turn is still in progress; run `spindle continue`".into()),
        }
    }
    pub(crate) fn ensure_room(&mut self, needed: usize) -> Result<()> {
        if needed > crate::MAX_PAYLOAD {
            return Err(format!(
                "the next model call needs {} (history, its request and room for the largest reply it allows), more than the {} one step can hold, and the history cannot be compacted further; lower the effort or rewind",
                crate::human_size(needed),
                crate::human_size(crate::MAX_PAYLOAD)
            ));
        }
        let records = 4 + crate::transition::MAX_EFFECTS as i64;
        for (name, used, cap) in self.store.capacity().map_err(store_error)? {
            if matches!(name, "revisions" | "admissions") && used + records > cap {
                return Err(format!(
                    "this session has used {used} of its {cap} {name}, so the next model step could not be saved; nothing was sent. Start a new thread to keep working"
                ));
            }
        }
        Ok(())
    }
    pub(crate) fn drop_queued(&mut self) -> Result<()> {
        let report = self.store.reconciliation().map_err(store_error)?;
        for (scope, sequence) in report.queued {
            if scope == SCOPE {
                self.store
                    .drop_admission(sequence, &format!("drop-{sequence}"))
                    .map_err(store_error)?;
            }
        }
        Ok(())
    }
    fn rewind_to(&mut self, target: u64, _same_work: bool) -> Result<()> {
        self.drop_queued()?;
        // The count was of a history the rewind leaves.
        self.driver.filled = None;
        self.driver.filled_known = true;
        let targets = self.store.rewind_targets(SCOPE).map_err(|error| {
            format!(
                "cannot rewind now: {}",
                match error {
                    Error::Conflict =>
                        "a command is still unresolved; run `spindle continue` first".into(),
                    other => store_error(other),
                }
            )
        })?;
        let Some(chosen) = targets.iter().find(|item| item.revision == target) else {
            return Err(format!(
                "revision {target} is not a rewind target; see `spindle targets`"
            ));
        };
        let kind = chosen.kind;
        let head = self.store.head_revision().map_err(store_error)?;
        let lineage = self.store.lineage().map_err(store_error)?;
        let cut = self
            .store
            .answered_app_calls(SCOPE, target)
            .map_err(store_error)?
            .iter()
            .map(|id| self.store.call_id(id).map_err(store_error))
            .collect::<Result<Vec<_>>>()?;
        let state_before = self.store.app_state(SCOPE, head).map_err(store_error)?;
        let command = format!("rw-{head}");
        self.store
            .begin_rewind(SCOPE, &command, target, head, lineage)
            .map_err(store_error)?;
        self.store
            .finish_rewind(SCOPE, &command)
            .map_err(store_error)?;
        self.store
            .resume_rewind(SCOPE, &command)
            .map_err(store_error)?;
        let report = self.store.reconciliation().map_err(store_error)?;
        let revision = self.store.head_revision().map_err(store_error)?;
        self.emit(Event::Rewound {
            target,
            revision,
            kind,
            abandoned: report.abandoned_attempts.len(),
        });
        if !cut.is_empty() {
            self.emit(Event::AppCallsRewound { calls: &cut });
        }
        let state_after = self.store.app_state(SCOPE, revision).map_err(store_error)?;
        self.emit_state(&state_before, &state_after, revision);
        Ok(())
    }

    fn emit(&self, event: Event<'_>) {
        self.observer.event(event);
    }
    fn settings(&self) -> Result<Settings> {
        let bytes = self
            .store
            .metadata("settings")
            .map_err(store_error)?
            .ok_or("session settings are missing")?;
        Settings::from_json(
            &serde_json::from_slice(&bytes).map_err(|_| "stored settings are not JSON")?,
        )
    }
    fn learned(&self, provider: &str, model: &str) -> Result<Option<u32>> {
        let bytes = self.store.metadata("output_limits").map_err(store_error)?;
        let value: Value = bytes
            .as_deref()
            .and_then(|bytes| serde_json::from_slice(bytes).ok())
            .unwrap_or_default();
        let key = self.env.limit_key(provider, model)?;
        Ok(value[key].as_u64().and_then(|v| u32::try_from(v).ok()))
    }
    /// The history a request under `config` on `route` keeps before older turns are
    /// compacted (`types::history_room`), with what this host's request carries beside it.
    pub(crate) fn history_room(&self, config: &Settings, route: &Route) -> usize {
        history_room(
            config.history_budget(route.history_budget),
            route.window,
            route.sent_tokens,
            self.env.offered_bytes(config),
        )
    }
    fn session_route(&self, provider: &str, model: Option<&str>) -> Result<Route> {
        let settings = self.settings()?;
        let model = model.unwrap_or(&settings.model);
        self.env.route(
            provider,
            Some(model),
            settings.effort,
            self.learned(provider, model)?,
        )
    }
    fn request(
        &self,
        state: &TurnContinuation,
        config: &Settings,
    ) -> Result<PreparedRequest<Vec<u8>>> {
        // The pictures the request shows are read as it is made (`shape::pictured`): none
        // for a provider and model that refused them here (`backoff`).
        let none = self
            .driver
            .no_pictures
            .as_ref()
            .is_some_and(|(provider, model)| {
                *provider == config.provider && *model == config.model
            });
        let mut showed = false;
        let request = self.env.request(
            state,
            config,
            self.learned(&config.provider, &config.model)?,
            &mut |digest| {
                let picture = match none {
                    true => None,
                    // (One that came with the prompt being started is not in the store
                    // yet: `commit_start` keeps it once the turn is admitted.)
                    false => self
                        .driver
                        .fresh_pictures
                        .iter()
                        .find(|(fresh, _)| fresh == digest)
                        .map(|(_, bytes)| crate::protocol::base64_encode(bytes))
                        .or_else(|| self.store.picture(digest)),
                };
                showed |= picture.is_some();
                picture
            },
        );
        self.driver
            .showed_pictures
            .store(showed, std::sync::atomic::Ordering::Relaxed);
        request
    }
    fn remember_limit(&mut self, route: &Route, limit: u32) -> Result<()> {
        let bytes = self.store.metadata("output_limits").map_err(store_error)?;
        let mut value: serde_json::Map<String, Value> = bytes
            .as_deref()
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or_default();
        let key = self.env.limit_key(&route.provider, &route.model)?;
        let prior = value
            .get(&key)
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(limit));
        value.insert(key, Value::from(prior.min(u64::from(limit))));
        self.store
            .set_metadata(
                "output_limits",
                &serde_json::to_vec(&value).map_err(|e| e.to_string())?,
            )
            .map_err(store_error)
    }
    fn check_budget(&self, request: &PreparedRequest<Vec<u8>>) -> Result<()> {
        match self.env.budget_refusal(self.store, request)? {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }
    fn note_cost(&self, counted: Counted<'_>) {
        if let Some(cost) = self.env.counted(self.store, counted) {
            self.emit(Event::Cost {
                usd: cost.usd,
                turn: cost.turn,
                total: cost.total,
                billing: &cost.billing,
            });
        }
    }
}

fn display_of(content: &str) -> Option<Value> {
    let value: Value =
        serde_json::from_str(content.lines().last()?.strip_prefix("display: ")?).ok()?;
    value
        .as_array()?
        .iter()
        .all(|item| item["path"].is_string() && item["kind"].is_string())
        .then_some(value)
}
/// What a refusal says when it is a ChatGPT plan's usage limit (the plan's, or the one
/// the user set for this app in ChatGPT's settings), or Z.ai's word on the key's
/// balance or GLM Coding Plan (`zai_refusal`).
fn plan_limit(body: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    if lower.contains("subscription_sharing_") && lower.contains("usage_limit_exceeded") {
        return Some(format!(
            "your ChatGPT plan's usage limit is reached (the plan's, or the one set for this app): review it at {CHATGPT_USAGE}"
        ));
    }
    zai_refusal(body)
}

/// Z.ai's code in an error it sent (`{"error":{"code":"1113","message":...}}`).
fn zai_code(body: &str) -> Option<u32> {
    let at = body.find("\"code\":")? + "\"code\":".len();
    let rest = body[at..].trim_start().trim_start_matches('"');
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// A refusal of Z.ai's that waiting does not end, said plainly: Z.ai sends its account,
/// balance and GLM Coding Plan refusals as HTTP 429, the status of a rate limit, so
/// without this they read as one and are sent again. Its passing ones (1302, a rate
/// limit; 1305, overloaded) are not among them.
pub(crate) fn zai_refusal(body: &str) -> Option<String> {
    let code = zai_code(body)?;
    Some(match code {
        1113 => "Z.ai found no balance and no plan for this request (Z.ai code 1113): a \
                 GLM Coding Plan serves its models (GLM-5.4, GLM-5.3 and GLM-5.3-Flash, \
                 Z.ai says) to a key of the account that holds it; for another model, or \
                 a key of an account without a plan, add balance to that account at z.ai"
            .into(),
        1308 | 1310 | 1316..=1321 => format!(
            "your GLM Coding Plan's usage limit is reached (Z.ai code {code}); Z.ai's message \
             says when it resets"
        ),
        1309 => "your GLM Coding Plan has expired (Z.ai code 1309): renew it at \
                 https://z.ai/subscribe"
            .into(),
        1311 => "your GLM Coding Plan does not include this model (Z.ai code 1311; the \
                 plan serves GLM-5.4, GLM-5.3 and GLM-5.3-Flash, Z.ai says)"
            .into(),
        1313 => "Z.ai has limited this account's requests under its fair usage policy \
                 (Z.ai code 1313); Z.ai's message says how to ask for them back"
            .into(),
        1314 => "the Z.ai enterprise package of this key has expired (Z.ai code 1314): \
                 your enterprise's administrator can renew it"
            .into(),
        1315 => "this key serves only Z.ai's enterprise coding package (Z.ai code 1315): \
                 use a key made for what this request calls"
            .into(),
        _ => return None,
    })
}

/// Where a ChatGPT user reviews and limits what apps use of their plan.
pub(crate) const CHATGPT_USAGE: &str = "https://chatgpt.com/settings/usage";

/// What an address no model request may go to is told (`Env::endpoint_allowed`): the
/// rule. Whoever is told adds what follows from it there.
pub(crate) fn address_rule(provider: &str) -> String {
    format!(
        "the `{provider}` provider's address is not one a model request is sent to: it must \
         be https, or http on this computer (localhost, 127.0.0.1 or [::1]), with no user \
         name, password or fragment"
    )
}

/// `address_rule` for a turn's own request. It is refused before it is reserved, so
/// nothing is recorded as sent; `retry` prepares it again once the address is right.
pub(crate) fn address_refused(provider: &str) -> String {
    format!(
        "{}. Nothing was sent. Correct the address, then run `spindle retry`",
        address_rule(provider)
    )
}

fn http_error(status: u16) -> String {
    match status {
        UNREACHED => "could not connect to the provider".into(),
        401 | 403 => "the provider rejected the credentials".into(),
        429 => "the provider rate-limited the request (HTTP 429)".into(),
        _ => format!("the provider returned HTTP {status}"),
    }
}

fn text_of(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { text } | Block::PartialStream { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The model requests (steps; each may call several tools) a turn makes before it
/// pauses, to be continued, in a session that does not say (`Settings::max_steps`: its
/// own number, or none): a turn looping on the same few steps, or running on far past
/// what was asked, pauses there rather than spending without end. Nothing failed, and
/// `continue` gives it as many again, or what the session says by then. A turn keeps
/// the limit it began with until it is continued; `stop_words` names the number.
pub const TURN_STEPS: u32 = 1000;

/// What a turn that stopped says. For a pause at the step limit these are its first
/// words, which hosts and clients know it by (`stop_words` adds the number).
pub fn stop_text(stop: Stop) -> &'static str {
    match stop {
        Stop::Complete => "done",
        Stop::Iterations => "stopped: step limit reached",
        Stop::Budget => "stopped: budget reached",
        Stop::ToolPolicy => "stopped by tool policy",
        Stop::ContentFilter => "stopped by the provider's content filter",
        Stop::RecoveryBudget => "stopped: too many incomplete responses",
        Stop::Cancelled => "cancelled",
    }
}

/// `stop_text`, a pause at the step limit saying the turn's `limit` too (its own, as it
/// began or was last continued with: `TurnContinuation::step_limit`). How many more
/// continuing gives is the session's to say by then (`Settings::max_steps`), so the
/// words do not: a host that shows them adds it from the session's settings.
pub fn stop_words(stop: Stop, limit: Option<u32>) -> std::borrow::Cow<'static, str> {
    match (stop, limit) {
        // (True of a first pause and of a later one: the count begins again each time
        // the turn is continued.)
        (Stop::Iterations, Some(steps)) => format!(
            "{} (the turn pauses every {steps} model {}; nothing failed, and continuing it goes on)",
            stop_text(stop),
            match steps {
                1 => "request",
                _ => "requests",
            }
        )
        .into(),
        _ => stop_text(stop).into(),
    }
}

/// What a turn continued past its step limit says: with how many steps, or that it
/// pauses there no more.
pub fn extended_words(steps: Option<u32>) -> String {
    match steps {
        Some(steps) => format!("Continuing past the step limit with {steps} more steps"),
        None => "Continuing past the step limit: this session's turns pause there no more".into(),
    }
}

pub use crate::protocol::base64_decode;

#[cfg(test)]
mod merge_tests {
    use super::{task_conflicts, tree_changes};
    use crate::broker::Changes;
    use crate::workspace::{Entry, Link, Tree};

    fn file(path: &str, object: &str) -> Entry {
        Entry {
            path: path.into(),
            object: object.into(),
            executable: false,
        }
    }

    fn tree(files: &[(&str, &str)], links: &[(&str, &str)], directories: &[&str]) -> Tree {
        Tree {
            files: files
                .iter()
                .map(|(path, object)| file(path, object))
                .collect(),
            links: links
                .iter()
                .map(|(path, target)| Link {
                    path: (*path).into(),
                    target: (*target).into(),
                })
                .collect(),
            directories: directories.iter().map(|path| (*path).into()).collect(),
        }
    }

    fn writes(paths: &[&str]) -> Changes {
        Changes {
            writes: paths
                .iter()
                .map(|path| ((*path).into(), b"new".to_vec(), false))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_task_conflicts_only_where_the_session_changed_since_it_began() {
        let base = tree(
            &[("a.txt", "a1"), ("src/b.txt", "b1"), ("c.txt", "c1")],
            &[],
            &[],
        );
        // The session rewrote a.txt, removed c.txt and added src/d.txt since.
        let head = tree(
            &[("a.txt", "a2"), ("src/b.txt", "b1"), ("src/d.txt", "d1")],
            &[],
            &[],
        );
        assert!(task_conflicts(&base, &head, &writes(&["src/b.txt", "e.txt"])).is_empty());
        assert_eq!(
            task_conflicts(&base, &head, &writes(&["a.txt", "e.txt"])),
            ["a.txt"]
        );
        assert_eq!(task_conflicts(&base, &head, &writes(&["c.txt"])), ["c.txt"]);
        // A delete of what the session changed, and a write over or under a changed path.
        let deletes = Changes {
            deletes: vec!["src/d.txt".into()],
            ..Default::default()
        };
        assert_eq!(task_conflicts(&base, &head, &deletes), ["src/d.txt"]);
        assert_eq!(
            task_conflicts(&base, &head, &writes(&["src/d.txt/x"])),
            ["src/d.txt/x"]
        );
        // Unchanged between base and head: nothing conflicts, whatever the task touched.
        assert!(task_conflicts(&base, &base, &writes(&["a.txt", "c.txt"])).is_empty());
        // A link or directory that changed counts like a file.
        let linked = tree(&[], &[("l", "a.txt")], &["empty"]);
        let relinked = tree(&[], &[("l", "b.txt")], &[]);
        let touching = Changes {
            links: vec![Link {
                path: "l".into(),
                target: "c.txt".into(),
            }],
            directories: vec!["empty".into()],
            ..Default::default()
        };
        assert_eq!(
            task_conflicts(&linked, &relinked, &touching),
            ["empty", "l"]
        );
    }

    #[test]
    fn a_tasks_tree_against_its_base_names_what_it_changed() {
        let base = tree(
            &[("keep.txt", "k1"), ("edit.txt", "e1"), ("gone.txt", "g1")],
            &[("old-link", "keep.txt")],
            &["was-empty"],
        );
        let mut now = tree(
            &[("keep.txt", "k1"), ("edit.txt", "e2"), ("new.txt", "n1")],
            &[("new-link", "new.txt")],
            &["now-empty"],
        );
        now.files[0].executable = true;
        let changes = tree_changes(&base, &now, |object| {
            Ok(format!("bytes of {object}").into_bytes())
        })
        .unwrap()
        .unwrap();
        let written: Vec<(&str, &str, bool)> = changes
            .writes
            .iter()
            .map(|(path, bytes, executable)| {
                (
                    path.as_str(),
                    std::str::from_utf8(bytes).unwrap(),
                    *executable,
                )
            })
            .collect();
        assert_eq!(
            written,
            [
                ("keep.txt", "bytes of k1", true),
                ("edit.txt", "bytes of e2", false),
                ("new.txt", "bytes of n1", false)
            ]
        );
        let mut deletes = changes.deletes.clone();
        deletes.sort();
        assert_eq!(deletes, ["gone.txt", "old-link", "was-empty"]);
        assert_eq!(changes.links.len(), 1);
        assert_eq!(changes.links[0].path, "new-link");
        assert_eq!(changes.directories, ["now-empty"]);
        assert_eq!(changes.count(), 8);
        // Nothing changed: nothing to offer.
        assert!(
            tree_changes(&base, &base, |_| unreachable!())
                .unwrap()
                .unwrap()
                .is_empty()
        );
        // A read that fails fails the whole.
        assert!(tree_changes(&base, &now, |_| Err("object missing".into())).is_err());
        // Over the merge limit, reading stops where the limit is passed (no more than
        // the limit is ever held), and the note says so.
        let mut reads = 0;
        let big = tree_changes(&base, &now, |_| {
            reads += 1;
            Ok(vec![0u8; super::MAX_TASK_MERGE_BYTES / 2 + 1])
        })
        .unwrap();
        assert!(
            big.as_ref()
                .is_err_and(|note| note.contains("over the merge limit")),
            "{big:?}"
        );
        assert_eq!(reads, 2, "the third file was never read");
        let many = Tree {
            files: (0..=super::MAX_TASK_MERGE_PATHS)
                .map(|n| file(&format!("f{n}"), "x"))
                .collect(),
            ..Default::default()
        };
        let counted =
            tree_changes(&base, &many, |_| unreachable!("counted before any read")).unwrap();
        assert!(counted.is_err(), "{counted:?}");
    }
}

#[cfg(test)]
mod plan_tests {
    use super::{CHATGPT_USAGE, http_error, plan_limit};

    #[test]
    fn a_chatgpt_plan_usage_limit_says_where_to_review_it() {
        let limit = r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}"#;
        let said = plan_limit(limit).unwrap();
        assert!(said.contains("usage limit is reached"), "{said}");
        assert!(said.contains(CHATGPT_USAGE), "{said}");
        // Any other 429 is the rate limit it always was.
        assert_eq!(
            plan_limit(r#"{"error":{"code":"rate_limit_exceeded"}}"#),
            None
        );
        assert!(http_error(429).contains("rate-limited"));
        assert!(
            dext_core::recovery::chatgpt_plan_refusal(limit).is_some(),
            "and backoff gives up on it at once"
        );
    }

    #[test]
    fn zai_plan_and_balance_refusals_are_said_and_final() {
        // As Z.ai sent it to a key without a plan (HTTP 429, a rate limit's type).
        let balance = r#"{"type":"error","error":{"type":"rate_limit_error","code":"1113","message":"[1113][Insufficient balance or no resource package. Please recharge.][2026]"},"request_id":"2026"}"#;
        let said = plan_limit(balance).unwrap();
        assert!(
            said.contains("no balance and no plan")
                && said.contains("a key of the account that holds it"),
            "{said}"
        );
        let used = r#"{"error":{"code":"1308","message":"Usage limit reached for 5 hour. Your limit will reset at 2026-11-24 10:00:00"}}"#;
        assert!(plan_limit(used).unwrap().contains("usage limit is reached"));
        assert!(
            plan_limit(r#"{"error":{"code":1311,"message":"no access"}}"#)
                .unwrap()
                .contains("does not include this model")
        );
        // Its passing ones stay rate limits, sent again.
        for passing in ["1302", "1305"] {
            let body = format!(r#"{{"error":{{"code":"{passing}","message":"slow down"}}}}"#);
            assert_eq!(plan_limit(&body), None, "{passing}");
        }
        // In a stream, too: the reply fails at once instead of being sent again.
        #[cfg(any(feature = "agent", feature = "embedded"))]
        {
            let streamed = format!("provider stream error [anthropic-messages]: {used}");
            assert!(matches!(
                super::protocol_failure(Some(&streamed)),
                super::ModelFailure::Failed(said) if said.contains("usage limit is reached")
            ));
        }
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn the_step_limit_says_how_many_model_requests() {
        // Its first words are the ones hosts and clients know the pause by.
        assert_eq!(stop_text(Stop::Iterations), "stopped: step limit reached");
        let said = stop_words(Stop::Iterations, Some(TURN_STEPS));
        assert!(
            said.starts_with(stop_text(Stop::Iterations))
                && said.contains(&format!("{TURN_STEPS} model requests"))
                && said.contains("nothing failed"),
            "{said}"
        );
        // A turn's own number, when its session set one; without one, the words alone.
        assert_eq!(
            stop_words(Stop::Iterations, Some(40)),
            "stopped: step limit reached (the turn pauses every 40 model requests; nothing failed, and continuing it goes on)"
        );
        assert!(stop_words(Stop::Iterations, Some(1)).contains("every 1 model request;"));
        assert_eq!(
            stop_words(Stop::Iterations, None),
            stop_text(Stop::Iterations)
        );
        // Read on every host (a browser has no command line to name).
        assert!(!said.contains("spindle "), "{said}");
        // Other stops say what they always did.
        assert_eq!(stop_words(Stop::Budget, Some(40)), stop_text(Stop::Budget));
    }

    #[test]
    fn a_session_pauses_its_turns_at_a_thousand_requests_unless_it_says_otherwise() {
        use serde_json::json;
        let base = json!({"provider": "fake", "model": "model"});
        let with = |steps: serde_json::Value| {
            let mut value = base.clone();
            value["max_steps"] = steps;
            Settings::from_json(&value)
        };
        // One that does not say: the default, and its file holds no word of it (the file
        // an older build reads and writes).
        let unsaid = Settings::from_json(&base).unwrap();
        assert_eq!(unsaid.max_steps, Some(TURN_STEPS));
        assert_eq!(TURN_STEPS, 1000);
        assert!(unsaid.to_json().unwrap().get("max_steps").is_none());
        // Its own number, or none (0 or null), kept through its file.
        for (given, kept, written) in [
            (json!(2500), Some(2500), json!(2500)),
            (json!(1), Some(1), json!(1)),
            (json!(0), None, json!(0)),
            (json!(null), None, json!(0)),
        ] {
            let settings = with(given.clone()).unwrap();
            assert_eq!(settings.max_steps, kept, "{given}");
            let file = settings.to_json().unwrap();
            assert_eq!(file["max_steps"], written, "{given}");
            assert_eq!(Settings::from_json(&file).unwrap().max_steps, kept);
        }
        // The default said outright is the default.
        assert!(
            with(json!(1000))
                .unwrap()
                .to_json()
                .unwrap()
                .get("max_steps")
                .is_none()
        );
        for bad in [
            json!(-1),
            json!(1.5),
            json!("many"),
            json!(u64::from(u32::MAX) + 1),
        ] {
            assert!(with(bad.clone()).is_err(), "{bad}");
        }
        // An app's change: absent stays, a number or none replaces.
        let mut settings = unsaid.clone();
        app_tools::apply_json(&mut settings, &json!({"tasks": false})).unwrap();
        assert_eq!(settings.max_steps, Some(TURN_STEPS));
        app_tools::apply_json(&mut settings, &json!({"max_steps": null})).unwrap();
        assert_eq!(settings.max_steps, None);
        app_tools::apply_json(&mut settings, &json!({"max_steps": 4000})).unwrap();
        assert_eq!(settings.max_steps, Some(4000));
        assert!(app_tools::apply_json(&mut settings, &json!({"max_steps": "no"})).is_err());
    }

    /// Showing the model's thinking is off unless a session says so, and a session that
    /// does not say keeps the settings file an older build reads and writes.
    #[test]
    fn show_thinking_is_off_unless_said_and_written_only_when_on() {
        let unsaid = Settings::from_json(&json!({"provider": "p", "model": "m"})).unwrap();
        assert!(!unsaid.show_thinking);
        assert!(unsaid.to_json().unwrap().get("show_thinking").is_none());
        assert_eq!(
            crate::protocol::settings_json(&unsaid)["show_thinking"],
            false
        );
        let mut settings = unsaid.clone();
        app_tools::apply_json(&mut settings, &json!({"tasks": false})).unwrap();
        assert!(!settings.show_thinking);
        app_tools::apply_json(&mut settings, &json!({"show_thinking": true})).unwrap();
        assert!(settings.show_thinking);
        let file = settings.to_json().unwrap();
        assert_eq!(file["show_thinking"], true);
        assert!(Settings::from_json(&file).unwrap().show_thinking);
        assert_eq!(
            crate::protocol::settings_json(&settings)["show_thinking"],
            true
        );
        for off in [json!(false), json!(null)] {
            let mut settings = settings.clone();
            app_tools::apply_json(&mut settings, &json!({"show_thinking": off})).unwrap();
            assert!(!settings.show_thinking);
            assert!(settings.to_json().unwrap().get("show_thinking").is_none());
        }
        assert!(app_tools::apply_json(&mut settings, &json!({"show_thinking": "yes"})).is_err());
    }

    fn result(id: &str, content: &str) -> Message {
        Message {
            role: "user".into(),
            content: vec![Block::ToolResult {
                tool_use_id: id.into(),
                content: content.into(),
                is_error: None,
                metadata: Default::default(),
            }],
        }
    }

    fn content(message: &Message) -> &str {
        match &message.content[0] {
            Block::ToolResult { content, .. } => content,
            other => panic!("{other:?}"),
        }
    }

    /// Clearing takes the long tool results of the part before the cut, each to a line
    /// saying what it was; short ones, and all after the cut, stay; a history cleared
    /// already gives nothing more.
    #[test]
    fn clearing_takes_long_results_before_the_cut_only() {
        let long = format!("first line\n{}", "x".repeat(4000));
        let transcript = TranscriptCheckpoint {
            route_binding: "r".into(),
            messages: vec![result("a", &long), result("b", "short"), result("c", &long)],
        };
        let cleared_once = cleared(&transcript, 2).expect("a long result before the cut");
        let said = content(&cleared_once.messages[0]);
        assert!(
            said.starts_with(CLEARED)
                && said.contains("\"first line\"")
                && said.contains("4011 characters"),
            "{said}"
        );
        assert_eq!(content(&cleared_once.messages[1]), "short");
        assert_eq!(
            content(&cleared_once.messages[2]),
            long,
            "after the cut, kept"
        );
        assert_eq!(cleared_once.messages.len(), transcript.messages.len());
        assert!(cleared(&cleared_once, 2).is_none(), "nothing more to clear");
        assert!(only_cleared(&transcript, &cleared_once));
        assert!(!only_cleared(
            &transcript,
            &TranscriptCheckpoint {
                route_binding: "r".into(),
                messages: transcript.messages[1..].to_vec()
            }
        ));
        assert!(cleared(&transcript, 0).is_none(), "nothing before the cut");
    }

    /// A passing error streamed mid-reply is a drop (sent again where the session
    /// resends); any other unreadable reply fails the step.
    #[cfg(any(feature = "agent", feature = "embedded"))]
    #[test]
    fn a_passing_stream_error_is_a_drop_and_a_lasting_one_a_failure() {
        let streamed = |said: &str| format!("provider stream error [anthropic-messages]: {said}");
        for passing in [
            "overloaded_error: Overloaded",
            "{\"code\":\"server_error\"}",
            "rate_limit_error: slow down",
            "api_error: Internal server error",
        ] {
            assert!(
                matches!(
                    protocol_failure(Some(&streamed(passing))),
                    ModelFailure::Dropped(_)
                ),
                "{passing}"
            );
        }
        for lasting in [
            "invalid_request_error: bad field",
            "permission_error: no",
            "api_error: the prompt exceeds the model's context window capacity",
        ] {
            assert!(
                matches!(
                    protocol_failure(Some(&streamed(lasting))),
                    ModelFailure::Failed(_)
                ),
                "{lasting}"
            );
        }
        // An unreadable stream (not the provider's own error) is not a drop.
        assert!(matches!(
            protocol_failure(Some("tool call 0 has no name; server overloaded")),
            ModelFailure::Failed(_)
        ));
        assert!(matches!(protocol_failure(None), ModelFailure::Failed(_)));
    }
}
