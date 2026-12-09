#![cfg(feature = "driver")]
use dext_core::model::{Encoding, Identity, PreparedRequest};
use dext_core::recovery::Contract;
use dext_core::turn::Stop;
use dext_transcript::checkpoint::NativeResponse;
use dext_transcript::turn::{Effect, TurnContinuation};
use dext_transcript::{Block, Usage};
use serde_json::{Value, json};
use spindle_store::Store;
use spindle_store::broker::{AppReservation, DispatchOutcome, ModelReservation};
use spindle_store::completion::Attempt;
use spindle_store::driver::app_tools::AppAnswer;
use spindle_store::driver::{
    self, Answer, Driver, Env, Event, Inbox, Need, Observer, Settings, Start, ToolNeed,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static SERIAL: AtomicU64 = AtomicU64::new(0);
struct Realm(PathBuf);
impl Realm {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "spindle-driver-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        )))
    }
}
impl Drop for Realm {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[derive(Default)]
struct Facts {
    events: Mutex<Vec<&'static str>>,
    interrupted: AtomicBool,
    /// The route leaves thinking kept without a signature out of its requests
    /// (`driver::Route::thinking_sent` false).
    thinking_unsent: AtomicBool,
}
impl Inbox for Facts {
    fn next_steer(&self) -> Option<String> {
        None
    }
    fn take_state(&self) -> Vec<Value> {
        vec![]
    }
    fn return_steering(&self, _: Vec<String>) {}
    fn take_steering(&self) -> Vec<String> {
        vec![]
    }
    fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::SeqCst)
    }
}
impl Observer for Facts {
    fn event(&self, event: Event<'_>) {
        self.events.lock().unwrap().push(match event {
            Event::Prompt { .. } => "prompt",
            Event::ModelStep { .. } => "model_step",
            Event::ModelThought { .. } => "model_thought",
            Event::ModelText { .. } => "model_text",
            Event::Usage { .. } => "usage",
            Event::ResponseReused => "response_reused",
            Event::ToolCall { .. } => "tool_call",
            Event::ToolResult { .. } => "tool_result",
            Event::ToolReused => "tool_reused",
            Event::State { .. } => "state",
            Event::Stopped { .. } => "stopped",
            Event::AppToolDetails { .. } => "app_tool_details",
            Event::ProviderRetry { .. } => "provider_retry",
            Event::Compacted { .. } => "compacted",
            _ => "other",
        });
    }
}
impl Env for Facts {
    fn route(
        &self,
        provider: &str,
        model: Option<&str>,
        _: driver::Effort,
        learned: Option<u32>,
    ) -> driver::Result<driver::Route> {
        Ok(driver::Route {
            provider: provider.into(),
            model: model.unwrap_or("model").into(),
            endpoint: "https://example.invalid/responses".into(),
            contract: Contract::OpenAiResponses,
            history_budget: 512 * 1024,
            reply_reserve: 1024,
            sent_tokens: learned.unwrap_or(4096),
            window: None,
            thinking_sent: !self.thinking_unsent.load(Ordering::SeqCst),
        })
    }
    fn request(
        &self,
        state: &TurnContinuation,
        settings: &Settings,
        _: Option<u32>,
        _: &mut dyn FnMut(&str) -> Option<String>,
    ) -> driver::Result<PreparedRequest<Vec<u8>>> {
        PreparedRequest::new(
            Identity {
                effect: state.next_model_id().map_err(|e| format!("{e:?}"))?,
                provider: settings.provider.clone(),
                contract: "openai-responses".into(),
                endpoint: "https://example.invalid/responses".into(),
                model: settings.model.clone(),
                credential_scope: "operator/credential-v1".into(),
                configuration: "scripted-v1".into(),
            },
            Encoding::Json,
            serde_json::to_vec(&state.transcript().map_err(|e| format!("{e:?}"))?.messages)
                .unwrap(),
        )
        .map_err(|e| format!("{e:?}"))
    }
    fn refusal(&self, _: &Settings, _: &str, _: &Value) -> Option<String> {
        None
    }
    fn app_dispatch(
        &self,
        _: &Settings,
        name: &str,
        _: Option<&Attempt>,
    ) -> Option<driver::AppDispatch> {
        (name == "lookup").then_some(driver::AppDispatch {
            helper: [17; 32],
            rerun: false,
            timeout: Duration::from_secs(600),
            max_output: driver::app_tools::DEFAULT_MAX_OUTPUT,
        })
    }
    fn tasks_offered(&self, _: &Settings) -> bool {
        false
    }
    fn task_place(&self, id: &str) -> String {
        id.into()
    }
    fn budget_refusal(
        &self,
        _: &Store,
        _: &PreparedRequest<Vec<u8>>,
    ) -> driver::Result<Option<String>> {
        Ok(None)
    }
    fn endpoint_allowed(&self, _: &str) -> bool {
        true
    }
    fn counted(&self, _: &Store, _: driver::Counted<'_>) -> Option<driver::Cost> {
        None
    }
}
fn driver(facts: &Arc<Facts>) -> Driver {
    Driver::new(facts.clone(), facts.clone(), facts.clone())
}
fn setup() -> (Realm, Store, Arc<Facts>, Driver) {
    let realm = Realm::new();
    let mut store = Store::open(&realm.0).unwrap();
    store.set_metadata("settings", &serde_json::to_vec(&json!({"provider":"fake", "model":"model", "builtin_tools":"none", "compaction":"digest", "tools":[{"name":"lookup", "description":"Look up a note"}]})).unwrap()).unwrap();
    let facts = Arc::new(Facts::default());
    let driver = driver(&facts);
    (realm, store, facts, driver)
}
fn send(driver: &mut Driver, store: &mut Store) -> Box<driver::ModelNeed> {
    let mut next = None;
    for _ in 0..20 {
        match next.take().map_or_else(|| driver.next(store), Ok).unwrap() {
            Need::Continue => {}
            Need::Send(need) => return need,
            // A compaction: the digest stands in for a summary.
            Need::Summarize(need) => {
                next = Some(
                    driver
                        .deliver(
                            store,
                            Answer::Summary {
                                need,
                                summary: None,
                            },
                        )
                        .unwrap(),
                )
            }
            _ => panic!("expected model need"),
        }
    }
    panic!("driver made no progress")
}
fn record(store: &mut Store, need: &driver::ModelNeed, blocks: Vec<Block>) -> DispatchOutcome {
    let ModelReservation::Reserved(committed) = store
        .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
        .unwrap()
    else {
        panic!("fresh reservation")
    };
    let Effect::Model { waiting, .. } = committed.effect() else {
        panic!("model effect")
    };
    let response = NativeResponse {
        blocks,
        stop_reason: Some("stop".into()),
        usage: Usage::default(),
        unknown_events: 0,
        unfinished_tool_calls: 0,
    };
    let recorded = waiting
        .record(
            waiting.request(),
            waiting.attempt(),
            &response.checkpoint().unwrap(),
        )
        .unwrap();
    store
        .ingest_turn_model(&need.request, &committed, recorded.checkpoint())
        .unwrap()
}
fn deliver(
    driver: &mut Driver,
    store: &mut Store,
    need: Box<driver::ModelNeed>,
    outcome: DispatchOutcome,
) {
    assert!(matches!(
        driver
            .deliver(
                store,
                Answer::Model {
                    need,
                    sent: driver::ModelSent {
                        outcome: Ok(outcome),
                        streamed: false,
                        cut: None,
                        rejection: None
                    }
                }
            )
            .unwrap(),
        Need::Continue
    ));
}
fn finish(driver: &mut Driver, store: &mut Store) {
    for _ in 0..20 {
        match driver.next(store).unwrap() {
            Need::Continue => {}
            Need::Stopped(Stop::Complete) => {
                driver.report_stop(store).unwrap();
                return;
            }
            _ => panic!("expected completed turn"),
        }
    }
    panic!("driver made no progress")
}
fn text(text: &str) -> Block {
    Block::Text { text: text.into() }
}
fn start(driver: &mut Driver, store: &mut Store) {
    assert!(matches!(
        driver
            .start(
                store,
                "go".into(),
                Start::Import(vec![], vec![], vec![]),
                None
            )
            .unwrap(),
        Need::Continue
    ));
}
fn app(driver: &mut Driver, store: &mut Store) -> Box<driver::AppNeed> {
    let Need::Tool(ToolNeed::Ask(need)) = driver.next(store).unwrap() else {
        panic!("app need")
    };
    need
}
fn call() -> Block {
    Block::ToolUse {
        id: "call-1".into(),
        name: "lookup".into(),
        input: json!({"q":"note"}),
    }
}

#[test]
fn an_admitted_start_replays_identical_bytes_after_settings_change() {
    let (_reference_realm, mut reference, _, mut original) = setup();
    start(&mut original, &mut reference);
    let payload = reference.admitted("operator", "start").unwrap().unwrap();
    let spindle_store::turn::Action::Start { request, .. } =
        spindle_store::turn::Action::decode(&payload).unwrap()
    else {
        panic!("start action")
    };
    let expected = dext_core::model::ModelWait::restore(&request)
        .unwrap()
        .start()
        .unwrap()
        .checkpoint();
    let (_realm, mut store, _, mut engine) = setup();
    let lineage = store.lineage().unwrap();
    store
        .admit(&spindle_store::Command {
            scope: "operator".into(),
            id: "start".into(),
            lineage,
            kind: "dext-turn-v1".into(),
            payload,
        })
        .unwrap();
    let mut settings: Value =
        serde_json::from_slice(&store.metadata("settings").unwrap().unwrap()).unwrap();
    settings["model"] = json!("changed-model");
    store
        .set_metadata("settings", &serde_json::to_vec(&settings).unwrap())
        .unwrap();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    assert_eq!(need.request.intent.input, expected);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    store.check_integrity().unwrap();
}

#[test]
#[cfg(feature = "agent")]
fn an_admitted_prompt_blocks_automatic_wake_until_original_input_is_resubmitted() {
    let (_reference_realm, mut reference, _, mut original) = setup();
    start(&mut original, &mut reference);
    let payload = reference.admitted("operator", "start").unwrap().unwrap();
    let realm = Realm::new();
    std::fs::create_dir_all(&realm.0).unwrap();
    let mut store = Store::open(&realm.0.join("store")).unwrap();
    store
        .set_metadata(
            "settings",
            &reference.metadata("settings").unwrap().unwrap(),
        )
        .unwrap();
    let lineage = store.lineage().unwrap();
    store
        .admit(&spindle_store::Command {
            scope: "operator".into(),
            id: "start".into(),
            lineage,
            kind: spindle_store::turn::ENGINE.into(),
            payload,
        })
        .unwrap();
    let report = spindle_store::api::recovery(&realm.0).unwrap();
    assert_eq!(report["wake"]["work"], "blocked", "{report}");
    assert!(
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "prompt" && item["next"] == "prompt")
    );
    assert_eq!(store.snapshot().unwrap().revision, 0);
}

#[test]
fn an_admitted_prepare_replays_identical_bytes_after_settings_change() {
    let (realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![call()]);
    deliver(&mut engine, &mut store, need, outcome);
    let need = app(&mut engine, &mut store);
    engine.reserve_app(&mut store, &need).unwrap();
    let outcome = engine
        .record_app(
            &mut store,
            &need,
            AppAnswer::from_json(&json!({"content":"found"})).unwrap(),
        )
        .unwrap();
    engine
        .deliver(
            &mut store,
            Answer::App {
                need,
                outcome: Ok(outcome),
                waiting: None,
            },
        )
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    let before = TurnContinuation::restore(&snapshot.continuation).unwrap();
    let settings = Settings::from_json(
        &serde_json::from_slice(&store.metadata("settings").unwrap().unwrap()).unwrap(),
    )
    .unwrap();
    let request = facts
        .request(&before, &settings, None, &mut |_| None)
        .unwrap();
    let waiting = dext_core::model::ModelWait::new(request);
    let bytes = waiting.checkpoint();
    let expected_intent = waiting.start().unwrap().checkpoint();
    let lineage = store.lineage().unwrap();
    store
        .admit(&spindle_store::Command {
            scope: "operator".into(),
            id: format!("prepare-r{}", snapshot.revision),
            lineage,
            kind: "dext-turn-v1".into(),
            payload: spindle_store::turn::Action::Prepare {
                request: bytes.clone(),
            }
            .encode()
            .unwrap(),
        })
        .unwrap();
    let mut settings = settings.to_json().unwrap();
    settings["model"] = json!("changed-model");
    store
        .set_metadata("settings", &serde_json::to_vec(&settings).unwrap())
        .unwrap();
    drop(store);
    store = Store::open(&realm.0).unwrap();
    engine = driver(&facts);
    assert!(matches!(engine.resume(&mut store).unwrap(), Need::Continue));
    let need = send(&mut engine, &mut store);
    assert_eq!(need.request.intent.input, expected_intent);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    store.check_integrity().unwrap();
}

#[test]
fn a_recorded_reply_reopens_and_is_adopted_without_a_transport() {
    let (realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let body = need.request.intent.input.clone();
    record(&mut store, &need, vec![text("done")]);
    drop(store);
    store = Store::open(&realm.0).unwrap();
    engine = driver(&facts);
    let Need::Send(need) = engine.resume(&mut store).unwrap() else {
        panic!("saved model need")
    };
    assert!(need.route.is_none());
    assert_eq!(need.request.intent.input, body);
    let ModelReservation::Settled(outcome @ DispatchOutcome::Reused(_)) = store
        .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
        .unwrap()
    else {
        panic!("receipt reuse")
    };
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    assert_eq!(
        *facts.events.lock().unwrap(),
        [
            "prompt",
            "model_step",
            "response_reused",
            "model_text",
            "usage",
            "stopped"
        ]
    );
    store.check_integrity().unwrap();
}

#[test]
fn an_unknown_first_send_requires_the_host_to_replace_the_store() {
    let (realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    assert!(matches!(
        store
            .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
            .unwrap(),
        ModelReservation::Reserved(_)
    ));
    drop(store);
    store = Store::open(&realm.0).unwrap();
    engine = driver(&facts);
    let need = send(&mut engine, &mut store);
    let ModelReservation::Settled(outcome @ DispatchOutcome::Reconcile) = store
        .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
        .unwrap()
    else {
        panic!("unknown request")
    };
    let error = engine
        .deliver(
            &mut store,
            Answer::Model {
                need,
                sent: driver::ModelSent {
                    outcome: Ok(outcome),
                    streamed: false,
                    cut: None,
                    rejection: None,
                },
            },
        )
        .err()
        .unwrap();
    assert!(error.contains("unknown outcome") && error.contains("spindle retry"));
    assert!(
        matches!(engine.retry(&mut store).unwrap(), driver::Retry::FreshStore { prompt } if prompt == "go")
    );
}

#[test]
fn app_answers_keep_files_and_state_together_and_reuse_after_reopen() {
    let (realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![call()]);
    deliver(&mut engine, &mut store, need, outcome);
    let need = app(&mut engine, &mut store);
    let id = need.id.clone();
    assert!(matches!(
        engine.reserve_app(&mut store, &need).unwrap(),
        AppReservation::Reserved { again: false, .. }
    ));
    engine
        .record_app(
            &mut store,
            &need,
            AppAnswer::Result {
                content: "found".into(),
                failed: false,
                writes: vec![("note.txt".into(), b"note".to_vec(), false)],
                deletes: vec![],
                links: vec![],
                directories: vec![],
                state: Some(json!({"found":true})),
                details: Some(json!({"private":"not-for-model"})),
                picture: None,
            },
        )
        .unwrap();
    drop(store);
    store = Store::open(&realm.0).unwrap();
    engine = driver(&facts);
    let need = app(&mut engine, &mut store);
    assert_eq!(need.id, id);
    let AppReservation::Settled(outcome @ DispatchOutcome::Reused(_)) =
        engine.reserve_app(&mut store, &need).unwrap()
    else {
        panic!("saved app answer")
    };
    engine
        .deliver(
            &mut store,
            Answer::App {
                need,
                outcome: Ok(outcome),
                waiting: None,
            },
        )
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        store.app_state("operator", snapshot.revision).unwrap(),
        br#"{"found":true}"#
    );
    let root = snapshot.workspace.unwrap();
    let tree = store.tree_map("operator", &root).unwrap();
    assert_eq!(tree.files[0].path, "note.txt");
    assert_eq!(
        store
            .read_object("operator", &tree.files[0].object)
            .unwrap(),
        b"note"
    );
    let need = send(&mut engine, &mut store);
    assert!(
        !need
            .request
            .intent
            .input
            .windows(b"not-for-model".len())
            .any(|window| window == b"not-for-model")
    );
    assert!(facts.events.lock().unwrap().contains(&"app_tool_details"));
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    store.check_integrity().unwrap();
}

#[test]
fn app_output_limit_and_store_incarnation_survive_reopen() {
    let (realm, mut store, _facts, mut engine) = setup();
    let (_, other, _, _) = setup();
    assert_ne!(
        store.call_id("same-effect").unwrap(),
        other.call_id("same-effect").unwrap()
    );
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![call()]);
    deliver(&mut engine, &mut store, need, outcome);
    let mut need = app(&mut engine, &mut store);
    need.app.max_output = 4096;
    let external = need.call_id.clone();
    let attempt = need.request.attempt.id.clone();
    engine.reserve_app(&mut store, &need).unwrap();
    let outcome = engine
        .record_app(
            &mut store,
            &need,
            AppAnswer::Result {
                content: "hello".repeat(4000),
                failed: false,
                writes: vec![],
                deletes: vec![],
                links: vec![],
                directories: vec![],
                state: None,
                details: Some(json!({"ui":"private-value"})),
                picture: None,
            },
        )
        .unwrap();
    let DispatchOutcome::Recorded(bytes) = outcome else {
        panic!("fresh answer")
    };
    let block: Block = serde_json::from_slice(&bytes).unwrap();
    let Block::ToolResult {
        content, metadata, ..
    } = block
    else {
        panic!("tool result")
    };
    assert!(content.len() <= 4096, "{}", content.len());
    assert!(metadata.artifact.is_some());
    drop(store);
    store = Store::open(&realm.0).unwrap();
    assert_eq!(store.call_id(&need.id).unwrap(), external);
    assert_eq!(
        serde_json::from_slice::<Value>(&store.app_details(&attempt).unwrap().unwrap()).unwrap(),
        json!({"ui":"private-value"})
    );
    store.check_integrity().unwrap();
}

#[test]
fn admitted_task_report_replays_before_a_newly_finished_earlier_task() {
    let realm = Realm::new();
    std::fs::create_dir_all(&realm.0).unwrap();
    let mut store = Store::open(&realm.0.join("store")).unwrap();
    store.set_metadata("settings", &serde_json::to_vec(&json!({"provider":"fake", "model":"model", "builtin_tools":"none", "compaction":"digest"})).unwrap()).unwrap();
    let facts = Arc::new(Facts::default());
    let mut engine = driver(&facts);
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    let snapshot = store.snapshot().unwrap();
    let input = br#"{"prompt":"child"}"#;
    let answer = br#"{"content":"answer","failed":false}"#;
    for task in ["app:a", "app:b"] {
        store
            .register_task(&spindle_store::meta::TaskRun {
                task: task.into(),
                origin: None,
                input: input.to_vec(),
                base: snapshot.workspace.clone().unwrap(),
                revision: snapshot.revision,
                queued: true,
                state: "running".into(),
                answer: None,
                delivered: None,
                lease: None,
            })
            .unwrap();
    }
    spindle_store::meta::finish_task(
        &realm.0,
        "app:b",
        input,
        spindle_store::meta::TaskEnd::Answered(answer),
    )
    .unwrap();
    let action = spindle_store::turn::Action::TaskReport {
        task: "app:b".into(),
        text: "[task app:b: finished]\nanswer".into(),
    };
    // A crash after admission must not select a different now-finished task on reopen.
    let lineage = store.lineage().unwrap();
    store
        .admit(&spindle_store::Command {
            scope: "operator".into(),
            id: "task-report-app:b".into(),
            lineage,
            kind: spindle_store::turn::ENGINE.into(),
            payload: action.encode().unwrap(),
        })
        .unwrap();
    drop(store);
    spindle_store::meta::finish_task(
        &realm.0,
        "app:a",
        input,
        spindle_store::meta::TaskEnd::Answered(answer),
    )
    .unwrap();
    let mut store = Store::open(&realm.0.join("store")).unwrap();
    let mut engine = driver(&facts);
    assert!(matches!(engine.resume(&mut store).unwrap(), Need::TaskWait));
    assert!(
        store
            .task_runs()
            .unwrap()
            .iter()
            .all(|run| run.delivered.is_none())
    );
    for task in ["app:a", "app:b"] {
        engine.offer_task_changes(task, Ok(driver::TaskChanges::default()));
    }
    assert!(matches!(engine.resume(&mut store).unwrap(), Need::Continue));
    let runs = store.task_runs().unwrap();
    assert!(runs[0].delivered.is_none());
    assert!(runs[1].delivered.is_some());
    for _ in 0..40 {
        match engine.next(&mut store).unwrap() {
            Need::Continue => {}
            Need::Send(need) => {
                let outcome = record(&mut store, &need, vec![text("received")]);
                deliver(&mut engine, &mut store, need, outcome);
            }
            Need::Stopped(Stop::Complete) => break,
            _ => panic!("unexpected task report recovery need"),
        }
    }
    let runs = store.task_runs().unwrap();
    assert!(runs[0].delivered.is_some());
    assert!(runs[1].delivered < runs[0].delivered);
    store.check_integrity().unwrap();
}

#[test]
fn a_stopped_task_reports_so_and_a_stale_admitted_report_is_dropped_once_it_goes_on() {
    let realm = Realm::new();
    std::fs::create_dir_all(&realm.0).unwrap();
    let mut store = Store::open(&realm.0.join("store")).unwrap();
    store.set_metadata("settings", &serde_json::to_vec(&json!({"provider":"fake", "model":"model", "builtin_tools":"none", "compaction":"digest"})).unwrap()).unwrap();
    let facts = Arc::new(Facts::default());
    let mut engine = driver(&facts);
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    let snapshot = store.snapshot().unwrap();
    let input = br#"{"prompt":"child"}"#;
    store
        .register_task(&spindle_store::meta::TaskRun {
            task: "app:a".into(),
            origin: None,
            input: input.to_vec(),
            base: snapshot.workspace.clone().unwrap(),
            revision: snapshot.revision,
            queued: true,
            state: "running".into(),
            answer: None,
            delivered: None,
            lease: None,
        })
        .unwrap();
    // It stops without an answer, and a crash cuts its report off once admitted.
    spindle_store::meta::finish_task(
        &realm.0,
        "app:a",
        input,
        spindle_store::meta::TaskEnd::Stopped(None),
    )
    .unwrap();
    // Its worker's own end, after the stop, changes nothing: it stays as it was stopped.
    spindle_store::meta::finish_task(
        &realm.0,
        "app:a",
        input,
        spindle_store::meta::TaskEnd::Answered(br#"{"content":"late","failed":false}"#),
    )
    .unwrap();
    let runs = store.task_runs().unwrap();
    assert_eq!(
        (runs[0].state.as_str(), runs[0].answer.is_none()),
        ("stopped", true)
    );
    let stopped = "[task app:a: stopped]\nIt stopped before it finished and gave no answer.";
    let lineage = store.lineage().unwrap();
    store
        .admit(&spindle_store::Command {
            scope: "operator".into(),
            id: "task-report-app:a".into(),
            lineage,
            kind: spindle_store::turn::ENGINE.into(),
            payload: spindle_store::turn::Action::TaskReport {
                task: "app:a".into(),
                text: stopped.into(),
            }
            .encode()
            .unwrap(),
        })
        .unwrap();
    drop(store);
    // Before the session goes on, the task is started again: the admitted report says
    // nothing true now. It is dropped, and the turn waits for the task instead.
    let mut store = Store::open(&realm.0.join("store")).unwrap();
    store.resume_task("app:a").unwrap();
    let mut engine = driver(&facts);
    assert!(matches!(engine.resume(&mut store).unwrap(), Need::TaskWait));
    assert!(store.task_runs().unwrap()[0].delivered.is_none());
    // It finishes this time: its answer is read in, under a command of its own.
    drop(store);
    spindle_store::meta::finish_task(
        &realm.0,
        "app:a",
        input,
        spindle_store::meta::TaskEnd::Answered(br#"{"content":"answer","failed":false}"#),
    )
    .unwrap();
    let mut store = Store::open(&realm.0.join("store")).unwrap();
    let mut engine = driver(&facts);
    engine.offer_task_changes("app:a", Ok(driver::TaskChanges::default()));
    let mut need = engine.resume(&mut store).unwrap();
    for _ in 0..40 {
        match need {
            Need::Continue => {}
            Need::Send(sent) => {
                let outcome = record(&mut store, &sent, vec![text("received")]);
                deliver(&mut engine, &mut store, sent, outcome);
            }
            Need::Stopped(Stop::Complete) => break,
            _ => panic!("unexpected task report need"),
        }
        need = engine.next(&mut store).unwrap();
    }
    assert!(store.task_runs().unwrap()[0].delivered.is_some());
    assert!(
        store
            .admitted("operator", "task-report-app:a-2")
            .unwrap()
            .is_some()
    );
    store.check_integrity().unwrap();
}

#[test]
fn a_finished_task_waits_for_its_files_before_its_report_is_committed() {
    let (_realm, mut store, _facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    let snapshot = store.snapshot().unwrap();
    let input = br#"{"prompt":"write a file"}"#;
    store
        .register_task(&spindle_store::meta::TaskRun {
            task: "app:writer".into(),
            origin: None,
            input: input.to_vec(),
            base: snapshot.workspace.unwrap(),
            revision: snapshot.revision,
            queued: true,
            state: "running".into(),
            answer: None,
            delivered: None,
            lease: None,
        })
        .unwrap();
    store
        .finish_task_run(
            "app:writer",
            input,
            spindle_store::meta::TaskEnd::Answered(br#"{"content":"written","failed":false}"#),
        )
        .unwrap();
    for _ in 0..3 {
        assert!(matches!(engine.next(&mut store).unwrap(), Need::TaskWait));
        assert_eq!(store.head_revision().unwrap(), snapshot.revision);
        assert!(store.task_runs().unwrap()[0].delivered.is_none());
    }
    engine.offer_task_changes(
        "app:writer",
        Ok(driver::TaskChanges {
            writes: vec![("from-task.txt".into(), b"kept".to_vec(), false)],
            ..Default::default()
        }),
    );
    assert!(matches!(engine.next(&mut store).unwrap(), Need::Continue));
    let run = store.task_runs().unwrap().remove(0);
    let revision = run.delivered.unwrap();
    let root = store
        .snapshot_at("operator", revision)
        .unwrap()
        .workspace
        .unwrap();
    let tree = store.tree_map("operator", &root).unwrap();
    assert_eq!(tree.files[0].path, "from-task.txt");
    assert_eq!(
        store
            .read_object("operator", &tree.files[0].object)
            .unwrap(),
        b"kept"
    );
    store.check_integrity().unwrap();
}

#[test]
fn a_task_file_error_survives_report_clipping_and_is_only_added_once() {
    let (_realm, mut store, _facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    let snapshot = store.snapshot().unwrap();
    let input = br#"{"prompt":"write a file"}"#;
    let answer = json!({"content": "x".repeat(64 * 1024), "failed": false}).to_string();
    store
        .register_task(&spindle_store::meta::TaskRun {
            task: "app:writer".into(),
            origin: None,
            input: input.to_vec(),
            base: snapshot.workspace.unwrap(),
            revision: snapshot.revision,
            queued: true,
            state: "running".into(),
            answer: None,
            delivered: None,
            lease: None,
        })
        .unwrap();
    store
        .finish_task_run(
            "app:writer",
            input,
            spindle_store::meta::TaskEnd::Answered(answer.as_bytes()),
        )
        .unwrap();
    let note = "[task files could not be read; they stay in the task]";
    store.amend_task_answer("app:writer", note).unwrap();
    engine.offer_task_changes("app:writer", Err(note.into()));
    assert!(matches!(engine.next(&mut store).unwrap(), Need::Continue));
    let run = store.task_runs().unwrap().remove(0);
    let report =
        spindle_store::turn::task_report_of(&run.task, false, run.answer.as_deref()).unwrap();
    assert!(
        report.contains(note),
        "the file failure must survive report clipping"
    );
    assert_eq!(report.matches(note).count(), 1);
    assert!(report.len() <= 64 * 1024);
    assert_eq!(
        store.head_root().unwrap().1,
        store
            .snapshot_at("operator", snapshot.revision)
            .unwrap()
            .workspace
    );
    store.check_integrity().unwrap();
}

#[test]
fn stopping_between_tools_takes_precedence_over_pending_task_files() {
    let (_realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![call()]);
    deliver(&mut engine, &mut store, need, outcome);
    let need = app(&mut engine, &mut store);
    engine.reserve_app(&mut store, &need).unwrap();
    let outcome = engine
        .record_app(
            &mut store,
            &need,
            AppAnswer::from_json(&json!({"content":"found"})).unwrap(),
        )
        .unwrap();
    engine
        .deliver(
            &mut store,
            Answer::App {
                need,
                outcome: Ok(outcome),
                waiting: None,
            },
        )
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    let input = br#"{"prompt":"write a file"}"#;
    store
        .register_task(&spindle_store::meta::TaskRun {
            task: "app:writer".into(),
            origin: None,
            input: input.to_vec(),
            base: snapshot.workspace.unwrap(),
            revision: snapshot.revision,
            queued: true,
            state: "running".into(),
            answer: None,
            delivered: None,
            lease: None,
        })
        .unwrap();
    store
        .finish_task_run(
            "app:writer",
            input,
            spindle_store::meta::TaskEnd::Answered(br#"{"content":"written","failed":false}"#),
        )
        .unwrap();
    facts.interrupted.store(true, Ordering::SeqCst);
    assert!(matches!(engine.next(&mut store), Err(error) if error == driver::STOPPED_HERE));
    assert_eq!(store.head_revision().unwrap(), snapshot.revision);
    assert!(store.task_runs().unwrap()[0].delivered.is_none());
    facts.interrupted.store(false, Ordering::SeqCst);
    assert!(matches!(engine.next(&mut store).unwrap(), Need::TaskWait));
    engine.offer_task_changes("app:writer", Ok(driver::TaskChanges::default()));
    assert!(matches!(engine.next(&mut store).unwrap(), Need::Continue));
    assert!(store.task_runs().unwrap()[0].delivered.is_some());
    store.check_integrity().unwrap();
}

#[test]
fn a_discarded_task_does_not_need_a_file_offer() {
    let (_realm, mut store, _facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    let snapshot = store.snapshot().unwrap();
    let input = br#"{"prompt":"write a file","files":"discard"}"#;
    store
        .register_task(&spindle_store::meta::TaskRun {
            task: "app:writer".into(),
            origin: None,
            input: input.to_vec(),
            base: snapshot.workspace.clone().unwrap(),
            revision: snapshot.revision,
            queued: true,
            state: "running".into(),
            answer: None,
            delivered: None,
            lease: None,
        })
        .unwrap();
    store
        .finish_task_run(
            "app:writer",
            input,
            spindle_store::meta::TaskEnd::Answered(br#"{"content":"written","failed":false}"#),
        )
        .unwrap();
    assert!(matches!(engine.next(&mut store).unwrap(), Need::Continue));
    assert!(store.task_runs().unwrap()[0].delivered.is_some());
    assert_eq!(store.head_root().unwrap().1, snapshot.workspace);
    store.check_integrity().unwrap();
}

#[test]
fn until_unknown_overrides_resend_consent_and_preserves_the_reservation() {
    let (realm, mut store, facts, mut engine) = setup();
    let mut settings: Value =
        serde_json::from_slice(&store.metadata("settings").unwrap().unwrap()).unwrap();
    settings["resend_unknown"] = json!(true);
    store
        .set_metadata("settings", &serde_json::to_vec(&settings).unwrap())
        .unwrap();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    store
        .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
        .unwrap();
    drop(store);
    store = Store::open(&realm.0).unwrap();
    engine = driver(&facts);
    let error = engine.resume_until_unknown(&mut store).err().unwrap();
    assert!(
        error.contains("stopped at unknown outcome") && error.contains(&need.id),
        "{error}"
    );
    assert!(store.receipt(&need.request.attempt.id).unwrap().is_none());
}

#[test]
fn retry_after_is_retained_exactly_and_reused_after_reopen() {
    let (realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let first = send(&mut engine, &mut store);
    let outcome = record(&mut store, &first, vec![text("done")]);
    deliver(&mut engine, &mut store, first, outcome);
    finish(&mut engine, &mut store);
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    store
        .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
        .unwrap();
    let delay = Duration::from_millis(1234);
    let Need::Wait(wait) = engine
        .deliver(
            &mut store,
            Answer::Model {
                need,
                sent: driver::ModelSent {
                    outcome: Err(driver::ModelFailure::Http(429)),
                    streamed: false,
                    cut: None,
                    rejection: Some(driver::Rejection {
                        status: 429,
                        retry_after: Some(delay),
                        body: "busy".into(),
                    }),
                },
            },
        )
        .unwrap()
    else {
        panic!("backoff")
    };
    assert_eq!(wait.wait, delay);
    drop(store);
    store = Store::open(&realm.0).unwrap();
    engine = driver(&facts);
    let need = send(&mut engine, &mut store);
    assert_eq!(
        store.retry_delay(&need.request.attempt.id).unwrap(),
        Some(delay)
    );
    let ModelReservation::Settled(outcome) = store
        .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
        .unwrap()
    else {
        panic!("known refusal")
    };
    let Need::Wait(wait) = engine
        .deliver(
            &mut store,
            Answer::Model {
                need,
                sent: driver::ModelSent {
                    outcome: Ok(outcome),
                    streamed: false,
                    cut: None,
                    rejection: None,
                },
            },
        )
        .unwrap()
    else {
        panic!("backoff after restart")
    };
    assert_eq!(wait.wait, delay);
    store.check_integrity().unwrap();
}

#[test]
fn retry_policy_is_scripted_without_sleeping_or_a_network() {
    for (status, seconds) in [
        (429, vec![4, 8, 16, 32, 64, 64]),
        // Cloudflare in front of a provider that did not answer in time.
        (522, vec![4, 8, 16, 32, 64, 64]),
        (driver::DROPPED, vec![1, 2, 4]),
    ] {
        let (_realm, mut store, _facts, mut engine) = setup();
        let mut settings: Value =
            serde_json::from_slice(&store.metadata("settings").unwrap().unwrap()).unwrap();
        settings["resend_unknown"] = json!(true);
        store
            .set_metadata("settings", &serde_json::to_vec(&settings).unwrap())
            .unwrap();
        start(&mut engine, &mut store);
        let need = send(&mut engine, &mut store);
        let outcome = record(&mut store, &need, vec![text("first turn")]);
        deliver(&mut engine, &mut store, need, outcome);
        finish(&mut engine, &mut store);
        start(&mut engine, &mut store);
        for expected in seconds {
            let need = send(&mut engine, &mut store);
            store
                .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
                .unwrap();
            let failure = if status == driver::DROPPED {
                driver::ModelFailure::Dropped("lost connection".into())
            } else {
                driver::ModelFailure::Http(status)
            };
            let Need::Wait(backoff) = engine
                .deliver(
                    &mut store,
                    Answer::Model {
                        need,
                        sent: driver::ModelSent {
                            outcome: Err(failure),
                            streamed: false,
                            cut: None,
                            rejection: None,
                        },
                    },
                )
                .unwrap()
            else {
                panic!("retry wait")
            };
            assert_eq!(backoff.wait.as_secs(), expected);
            let next = engine.deliver(&mut store, Answer::Waited(backoff)).unwrap();
            let Need::Start(start) = next else {
                panic!("restart turn")
            };
            engine
                .start(&mut store, start.prompt, start.start, start.state)
                .unwrap();
        }
        let need = send(&mut engine, &mut store);
        store
            .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
            .unwrap();
        let failure = if status == driver::DROPPED {
            driver::ModelFailure::Dropped("lost connection".into())
        } else {
            driver::ModelFailure::Http(status)
        };
        assert!(
            engine
                .deliver(
                    &mut store,
                    Answer::Model {
                        need,
                        sent: driver::ModelSent {
                            outcome: Err(failure),
                            streamed: false,
                            cut: None,
                            rejection: None
                        }
                    }
                )
                .is_err()
        );
    }
}

#[test]
fn a_live_drop_without_consent_stops_and_reopens_without_resending() {
    let (realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("first turn")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let id = need.id.clone();
    store
        .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
        .unwrap();
    let error = engine
        .deliver(
            &mut store,
            Answer::Model {
                need,
                sent: driver::ModelSent {
                    outcome: Err(driver::ModelFailure::Dropped("lost connection".into())),
                    streamed: true,
                    cut: None,
                    rejection: None,
                },
            },
        )
        .err()
        .unwrap();
    assert!(
        error.contains("unknown outcome") && error.contains("spindle retry"),
        "{error}"
    );
    assert!(!facts.events.lock().unwrap().contains(&"provider_retry"));
    drop(store);
    store = Store::open(&realm.0).unwrap();
    engine = driver(&facts);
    let need = send(&mut engine, &mut store);
    assert_eq!(need.id, id);
    assert!(need.route.is_none());
    let ModelReservation::Settled(outcome @ DispatchOutcome::Reconcile) = store
        .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
        .unwrap()
    else {
        panic!("unknown reservation must not be resent")
    };
    let error = engine
        .deliver(
            &mut store,
            Answer::Model {
                need,
                sent: driver::ModelSent {
                    outcome: Ok(outcome),
                    streamed: false,
                    cut: None,
                    rejection: None,
                },
            },
        )
        .err()
        .unwrap();
    assert!(error.contains("unknown"), "{error}");
    store.check_integrity().unwrap();
}

#[test]
fn an_unanswered_app_reservation_keeps_its_identity_after_reopen() {
    let (realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![call()]);
    deliver(&mut engine, &mut store, need, outcome);
    let need = app(&mut engine, &mut store);
    let id = need.id.clone();
    assert!(matches!(
        engine.reserve_app(&mut store, &need).unwrap(),
        AppReservation::Reserved { again: false, .. }
    ));
    drop(store);
    store = Store::open(&realm.0).unwrap();
    engine = driver(&facts);
    let need = app(&mut engine, &mut store);
    assert_eq!(need.id, id);
    assert!(matches!(
        engine.reserve_app(&mut store, &need).unwrap(),
        AppReservation::Reserved { again: true, .. }
    ));
    let outcome = engine
        .record_app(
            &mut store,
            &need,
            AppAnswer::Unknown("host lost the answer".into()),
        )
        .unwrap();
    engine
        .deliver(
            &mut store,
            Answer::App {
                need,
                outcome: Ok(outcome),
                waiting: None,
            },
        )
        .unwrap();
    store.check_integrity().unwrap();
}

#[test]
fn a_failed_app_receipt_reports_its_outcome_before_reading_a_paused_head() {
    let (realm, mut store, _facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![call()]);
    deliver(&mut engine, &mut store, need, outcome);
    let need = app(&mut engine, &mut store);
    engine.reserve_app(&mut store, &need).unwrap();
    let fault = rusqlite::Connection::open(realm.0.join("authority.sqlite")).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER ignore_meta BEFORE UPDATE ON meta BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    assert!(matches!(
        store.set_metadata("settings", b"lost"),
        Err(spindle_store::Error::Incompatible)
    ));
    assert!(matches!(
        store.snapshot(),
        Err(spindle_store::Error::Paused)
    ));
    fault.execute_batch("DROP TRIGGER ignore_meta;").unwrap();
    let error = engine
        .deliver(
            &mut store,
            Answer::App {
                need,
                outcome: Err(spindle_store::Error::Paused),
                waiting: None,
            },
        )
        .err()
        .unwrap();
    assert!(error.starts_with("the app tool call failed:"), "{error}");
    assert!(
        error.ends_with("Run `spindle continue` to ask again."),
        "{error}"
    );
}

#[test]
fn malformed_saved_settings_never_widen_isolation_or_remove_a_budget() {
    for bad in [
        json!(null),
        json!([]),
        json!({"isolation":"require"}),
        json!({"isolation":false}),
        json!({"max_usd":-1}),
        json!({"max_usd":"2.5"}),
        json!({"network":"false"}),
        json!({"resend_unknown":"true"}),
        json!({"sources":[null]}),
        json!({"instructions":true}),
        json!({"instructions":"x".repeat(32 * 1024 + 1)}),
    ] {
        assert!(
            Settings::from_json(&bad).is_err(),
            "accepted malformed stored setting"
        );
    }
    let defaults = Settings::from_json(&json!({"provider":"fake","model":"model"})).unwrap();
    assert_eq!(defaults.isolation, driver::Isolation::Auto);
    assert_eq!(defaults.max_usd, None);
}

#[test]
fn driver_sources_have_no_native_effect_dependencies() {
    for (file, source) in [
        ("driver", include_str!("../src/driver.rs")),
        ("api", include_str!("../src/driver_api.rs")),
        ("types", include_str!("../src/driver_types.rs")),
        ("summary", include_str!("../src/driver_summary.rs")),
        ("app_tools", include_str!("../src/agent/app_tools.rs")),
    ] {
        for forbidden in [
            "std::fs",
            "std::thread",
            "Instant",
            "SystemTime",
            "std::process",
            "reqwest",
            "tokio",
            "dext_native",
            "Error::Provider",
        ] {
            assert!(!source.contains(forbidden), "{file} contains {forbidden}");
        }
    }
}

fn calls(n: usize) -> Vec<Block> {
    (0..n)
        .map(|i| Block::ToolUse {
            id: format!("call-{i}"),
            name: "lookup".into(),
            input: json!({"q": i}),
        })
        .collect()
}

fn delivered(
    driver: &mut Driver,
    store: &mut Store,
    need: Box<driver::ModelNeed>,
    outcome: DispatchOutcome,
) -> driver::Result<Need> {
    driver.deliver(
        store,
        Answer::Model {
            need,
            sent: driver::ModelSent {
                outcome: Ok(outcome),
                streamed: false,
                cut: None,
                rejection: None,
            },
        },
    )
}

fn answer(driver: &mut Driver, store: &mut Store, content: &str) {
    let need = app(driver, store);
    driver.reserve_app(store, &need).unwrap();
    let outcome = driver
        .record_app(
            store,
            &need,
            AppAnswer::Result {
                content: content.into(),
                failed: false,
                writes: vec![],
                deletes: vec![],
                links: vec![],
                directories: vec![],
                state: None,
                details: None,
                picture: None,
            },
        )
        .unwrap();
    driver
        .deliver(
            store,
            Answer::App {
                need,
                outcome: Ok(outcome),
                waiting: None,
            },
        )
        .unwrap();
}

#[test]
fn a_reply_with_as_many_calls_as_the_engine_allows_is_adopted_and_reopens() {
    for n in [9, 256] {
        let (realm, mut store, _facts, mut engine) = setup();
        start(&mut engine, &mut store);
        let need = send(&mut engine, &mut store);
        let outcome = record(&mut store, &need, calls(n));
        assert!(matches!(
            delivered(&mut engine, &mut store, need, outcome).unwrap(),
            Need::Continue
        ));
        let revision = store.snapshot().unwrap().revision;
        assert_eq!(store.intents(revision).unwrap().len(), n);
        // Every call is answered in turn, and the store still opens (each intent's
        // position is within the limit validation checks).
        answer(&mut engine, &mut store, "found");
        drop(store);
        let mut store = Store::open(&realm.0).unwrap();
        store.check_integrity().unwrap();
        assert_eq!(store.intents(revision).unwrap().len(), n);
    }
}

#[test]
fn a_tool_name_the_store_cannot_label_is_kept_as_a_call_to_refuse() {
    for name in ["read file", "functions.lookup<|x|>", &"x".repeat(129)] {
        let (_realm, mut store, _facts, mut engine) = setup();
        start(&mut engine, &mut store);
        let need = send(&mut engine, &mut store);
        let outcome = record(
            &mut store,
            &need,
            vec![Block::ToolUse {
                id: "c1".into(),
                name: name.into(),
                input: json!({}),
            }],
        );
        delivered(&mut engine, &mut store, need, outcome).unwrap();
        let revision = store.snapshot().unwrap().revision;
        let intents = store.intents(revision).unwrap();
        assert_eq!(intents.len(), 1);
        assert!(intents[0].adapter.starts_with("invalid:"), "{name}");
        assert_eq!(intents[0].adapter, spindle_store::turn::tool_adapter(name));
    }
}

/// A reply saved but never adoptable (here bytes no engine reads) is asked for again by
/// retry, as an unknown outcome: in a fresh store for the session's first request, from
/// the point before it otherwise. Continue says so.
#[test]
fn a_saved_reply_the_turn_cannot_adopt_is_retried_never_a_dead_end() {
    fn unreadable(store: &mut Store, need: &driver::ModelNeed) {
        let ModelReservation::Reserved(committed) = store
            .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
            .unwrap()
        else {
            panic!("fresh reservation")
        };
        assert!(
            store
                .ingest_turn_model(&need.request, &committed, b"not a reply".to_vec())
                .is_err()
        );
    }
    fn continued(engine: &mut Driver, store: &mut Store) -> String {
        let Need::Send(need) = engine.resume(store).unwrap() else {
            panic!("send")
        };
        let ModelReservation::Settled(outcome) = store
            .reserve_turn_model(&need.request, &false.into(), |_| Ok(()))
            .unwrap()
        else {
            panic!("settled")
        };
        delivered(engine, store, need, outcome).err().unwrap()
    }
    // The session's first request.
    let (realm, store, facts, _) = setup();
    drop(store);
    let mut store = Store::open(&realm.0).unwrap();
    let mut engine = driver(&facts);
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    unreadable(&mut store, &need);
    drop(store);
    let mut store = Store::open(&realm.0).unwrap();
    for _ in 0..2 {
        let error = continued(&mut engine, &mut store);
        assert!(
            error.contains("`spindle retry` asks for it again"),
            "{error}"
        );
    }
    assert!(
        matches!(engine.retry(&mut store).unwrap(), driver::Retry::FreshStore { prompt } if prompt == "go")
    );
    // Mid-turn: back to the point before the request, and on from there.
    let (_realm, mut store, _facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![call()]);
    deliver(&mut engine, &mut store, need, outcome);
    answer(&mut engine, &mut store, "found");
    let need = send(&mut engine, &mut store);
    unreadable(&mut store, &need);
    let error = continued(&mut engine, &mut store);
    assert!(
        error.contains("`spindle retry` asks for it again"),
        "{error}"
    );
    let driver::Retry::InPlace(Need::Continue) = engine.retry(&mut store).unwrap() else {
        panic!("retried in place")
    };
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    store.check_integrity().unwrap();
    // A message goes back past it too, and is read before the request is asked again.
    let (_realm, mut store, _facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![call()]);
    deliver(&mut engine, &mut store, need, outcome);
    answer(&mut engine, &mut store, "found");
    let need = send(&mut engine, &mut store);
    unreadable(&mut store, &need);
    assert!(matches!(
        engine.say(&mut store, "go on".into()).unwrap(),
        Need::Continue
    ));
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
}

/// An app or task call whose answer cannot be kept (asking again would only repeat
/// that) is recorded as failed: the turn goes on, and nothing waits on a call that
/// never settles (a rewind would refuse to pass it).
#[test]
fn an_app_call_whose_answer_cannot_be_kept_is_recorded_as_failed() {
    for reserved in [true, false] {
        let (_realm, mut store, _facts, mut engine) = setup();
        start(&mut engine, &mut store);
        let need = send(&mut engine, &mut store);
        let outcome = record(&mut store, &need, vec![call()]);
        deliver(&mut engine, &mut store, need, outcome);
        let need = app(&mut engine, &mut store);
        if reserved {
            engine.reserve_app(&mut store, &need).unwrap();
        }
        engine
            .deliver(
                &mut store,
                Answer::App {
                    need,
                    outcome: Err(spindle_store::Error::TooLarge {
                        size: 1 << 30,
                        limit: 1 << 25,
                    }),
                    waiting: None,
                },
            )
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        let state = TurnContinuation::restore(&snapshot.continuation).unwrap();
        let transcript = state.transcript().unwrap();
        let Some(Block::ToolResult {
            content, is_error, ..
        }) = transcript.messages.last().unwrap().content.first()
        else {
            panic!("a recorded result")
        };
        assert_eq!(*is_error, Some(true));
        assert!(content.contains("could not be kept"), "{content}");
        // Retry and rewind can pass it; the turn goes on to its next request.
        assert!(!store.rewind_targets("operator").unwrap().is_empty());
        let need = send(&mut engine, &mut store);
        let outcome = record(&mut store, &need, vec![text("done")]);
        deliver(&mut engine, &mut store, need, outcome);
        finish(&mut engine, &mut store);
    }
}

/// A long thread of small steps is compacted by its message and block counts, well
/// before the engine's limits (a reply past them could be saved but never adopted),
/// however small its history is in bytes.
#[test]
fn a_history_near_the_engines_block_limit_is_compacted_before_it_reaches_it() {
    let (_realm, mut store, facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let mut reply = vec![text("x"); 4000];
    reply.push(call());
    for _ in 0..4 {
        let need = send(&mut engine, &mut store);
        let outcome = record(&mut store, &need, reply.clone());
        deliver(&mut engine, &mut store, need, outcome);
        answer(&mut engine, &mut store, "found");
    }
    assert!(!facts.events.lock().unwrap().contains(&"compacted"));
    // Past three quarters of the block limit (and far below the byte budget).
    let need = send(&mut engine, &mut store);
    assert!(facts.events.lock().unwrap().contains(&"compacted"));
    let outcome = record(&mut store, &need, vec![text("y"); 4000]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
}

#[test]
fn compact_tokens_compacts_below_the_window_and_reads_back_as_set() {
    let settings = |value: Value| Settings::from_json(&value);
    let base = json!({"provider":"fake", "model":"model"});
    // Absent (a session from before it existed), null or 0: the window alone.
    for unset in [
        base.clone(),
        json!({"provider":"fake", "model":"model", "compact_tokens": null}),
        json!({"provider":"fake", "model":"model", "compact_tokens": 0}),
    ] {
        let read = settings(unset).unwrap();
        assert_eq!(read.compact_tokens, None);
        assert_eq!(read.history_budget(512 * 1024), 512 * 1024);
        assert!(read.to_json().unwrap().get("compact_tokens").is_none());
    }
    let set =
        settings(json!({"provider":"fake", "model":"model", "compact_tokens": 256_000})).unwrap();
    assert_eq!(set.compact_tokens, Some(256_000));
    assert_eq!(set.to_json().unwrap()["compact_tokens"], 256_000);
    assert_eq!(set.history_budget(usize::MAX), driver::token_bytes(256_000));
    assert_eq!(set.history_budget(1024), 1024);
    for bad in [json!(5), json!(-1), json!("big"), json!(1e12)] {
        let mut value = base.clone();
        value["compact_tokens"] = bad;
        assert!(settings(value).is_err());
    }
    // A session that set it compacts once its history passes it, though the model's
    // window (512 KiB here) is far from full.
    for (tokens, compacts) in [(None, false), (Some(16_000), true)] {
        let (_realm, mut store, facts, mut engine) = setup();
        let mut value: Value =
            serde_json::from_slice(&store.metadata("settings").unwrap().unwrap()).unwrap();
        value["compact_tokens"] = json!(tokens);
        store
            .set_metadata("settings", &serde_json::to_vec(&value).unwrap())
            .unwrap();
        start(&mut engine, &mut store);
        for round in 0..4 {
            let need = send(&mut engine, &mut store);
            let outcome = record(
                &mut store,
                &need,
                vec![text(&format!("step {round}")), call()],
            );
            deliver(&mut engine, &mut store, need, outcome);
            answer(&mut engine, &mut store, &"found ".repeat(8 * 1024));
        }
        let need = send(&mut engine, &mut store);
        let outcome = record(&mut store, &need, vec![text("done")]);
        deliver(&mut engine, &mut store, need, outcome);
        finish(&mut engine, &mut store);
        assert_eq!(
            facts.events.lock().unwrap().contains(&"compacted"),
            compacts
        );
    }
}

/// Thinking a reply left without a signature is kept to be read. On a route whose
/// requests leave it out it takes none of the model's window, so it does not bring a
/// compaction on; where a request sends it back it counts, as everything sent does.
/// Either way a step that kept some says so before its text.
#[test]
fn thinking_kept_for_the_reader_takes_none_of_the_history_room() {
    for (unsent, compacts) in [(false, true), (true, false)] {
        let (_realm, mut store, facts, mut engine) = setup();
        facts.thinking_unsent.store(unsent, Ordering::SeqCst);
        let mut value: Value =
            serde_json::from_slice(&store.metadata("settings").unwrap().unwrap()).unwrap();
        value["compact_tokens"] = json!(16_000);
        store
            .set_metadata("settings", &serde_json::to_vec(&value).unwrap())
            .unwrap();
        start(&mut engine, &mut store);
        for round in 0..4 {
            let need = send(&mut engine, &mut store);
            let outcome = record(
                &mut store,
                &need,
                vec![
                    Block::Thinking {
                        text: "weighing it ".repeat(4 * 1024),
                        signature: None,
                    },
                    text(&format!("step {round}")),
                    call(),
                ],
            );
            deliver(&mut engine, &mut store, need, outcome);
            answer(&mut engine, &mut store, "found");
        }
        let need = send(&mut engine, &mut store);
        let outcome = record(&mut store, &need, vec![text("done")]);
        deliver(&mut engine, &mut store, need, outcome);
        finish(&mut engine, &mut store);
        let events = facts.events.lock().unwrap();
        assert_eq!(events.contains(&"compacted"), compacts, "unsent: {unsent}");
        let thought = events.iter().position(|event| *event == "model_thought");
        let said = events.iter().position(|event| *event == "model_text");
        assert!(thought.is_some() && thought < said, "{events:?}");
        assert_eq!(
            events
                .iter()
                .filter(|event| **event == "model_thought")
                .count(),
            4
        );
    }
}

/// The whole conversation reads across a compaction, of either kind. Where a summary
/// took the place of older messages they are there once each, as they were, with a line
/// where the model went on from the summary, and what was kept beside it is not written
/// twice. Where only long tool results were cleared, each is there whole. Thinking a
/// reply kept is with what it led to.
#[test]
fn the_whole_conversation_reads_across_a_compaction() {
    // (The bulk in the replies: a summary; in the results: they are cleared instead.)
    for summarized in [true, false] {
        let (_realm, mut store, facts, mut engine) = setup();
        let mut value: Value =
            serde_json::from_slice(&store.metadata("settings").unwrap().unwrap()).unwrap();
        value["compact_tokens"] = json!(16_000);
        store
            .set_metadata("settings", &serde_json::to_vec(&value).unwrap())
            .unwrap();
        start(&mut engine, &mut store);
        let bulk = "```` x ".repeat(4 * 1024);
        let (wordy, long) = match summarized {
            true => (bulk.as_str(), ""),
            false => ("", bulk.as_str()),
        };
        for round in 0..4 {
            let need = send(&mut engine, &mut store);
            let outcome = record(
                &mut store,
                &need,
                vec![
                    Block::Thinking {
                        text: format!("weighing step {round}"),
                        signature: None,
                    },
                    text(&format!("said at step {round} {wordy}")),
                    call(),
                ],
            );
            deliver(&mut engine, &mut store, need, outcome);
            answer(
                &mut engine,
                &mut store,
                &format!("found at step {round} {long}"),
            );
        }
        let need = send(&mut engine, &mut store);
        let outcome = record(&mut store, &need, vec![text("all done")]);
        deliver(&mut engine, &mut store, need, outcome);
        finish(&mut engine, &mut store);
        assert!(facts.events.lock().unwrap().contains(&"compacted"));
        let mut view = spindle_store::view::ReadView::from_store(&store);
        assert!(!view.compactions().unwrap().is_empty());
        // What the model sees now has lost the first step's own words (or its result).
        let seen = spindle_store::reads::messages_on(&mut view, None)
            .unwrap()
            .to_string();
        let gone = match summarized {
            true => "weighing step 0".to_string(),
            false => format!("found at step 0 {}", long.trim_end()),
        };
        assert!(
            !seen.contains(&gone),
            "{summarized}: the head still holds it"
        );
        let whole =
            spindle_store::reads::transcript_markdown(&mut view, Some(" A thread "), None).unwrap();
        assert!(whole.starts_with("# A thread\n"), "{}", &whole[..80]);
        // Each step's thinking, reply and result once, in full.
        for round in 0..4 {
            for part in [
                format!("weighing step {round}"),
                format!("said at step {round} {}", wordy.trim_end()),
                format!("found at step {round} {}", long.trim_end()),
            ] {
                let part = part.trim_end();
                let times = whole.matches(part).count();
                assert_eq!(times, 1, "{summarized}: `{}` {times} times", &part[..24]);
            }
        }
        assert_eq!(whole.matches("\nall done\n").count(), 1);
        let note = match summarized {
            true => "went on from a summary",
            false => "no longer saw the long tool results",
        };
        assert!(
            whole.matches(note).count() >= 1,
            "{summarized}: no line for it"
        );
        let at = |text: &str| whole.find(text).unwrap_or_else(|| panic!("no `{text}`"));
        assert!(at("## You") < at("## Spindle"));
        assert!(at("> **Thought**") < at("weighing step 0"));
        assert!(at("weighing step 0") < at("said at step 0"));
        assert!(at("said at step 0") < at("**Step: lookup**"));
        assert!(at("*Result of lookup:*") < at("found at step 0"));
        assert!(at("found at step 0") < at(note));
        assert!(at(note) < at("\nall done\n"));
        // A result holding runs of backticks stays inside its fence.
        if !summarized {
            assert!(
                whole.contains("\n`````\nfound at step 0"),
                "the fence is too short"
            );
        }
    }
}

/// A session at rest compacts when its user asks, as a turn's own compaction would (here
/// by digest: no model is asked), though its history is far from outgrowing its room;
/// the whole conversation still reads in full afterwards. Asked of a session with too
/// little history, or of one that has no turn yet, it says so and changes nothing.
#[test]
fn a_session_at_rest_compacts_when_asked() {
    let (_realm, mut store, facts, mut engine) = setup();
    assert!(engine.compact(&mut store).is_err(), "no turn yet");
    start(&mut engine, &mut store);
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("a short answer")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    let head = store.head_revision().unwrap();
    let little = engine
        .compact(&mut store)
        .err()
        .expect("too little to fold");
    assert_eq!(little, driver::NOTHING_TO_COMPACT);
    assert_eq!(
        store.head_revision().unwrap(),
        head,
        "nothing was committed"
    );

    // A long turn, well within its room (512 KiB here): nothing compacts by itself.
    let bulk = "words ".repeat(5 * 1024);
    assert!(matches!(
        engine
            .start(&mut store, "and more".into(), Start::Same, None)
            .unwrap(),
        Need::Continue
    ));
    for round in 0..4 {
        let need = send(&mut engine, &mut store);
        let outcome = record(
            &mut store,
            &need,
            vec![text(&format!("said at step {round} {bulk}")), call()],
        );
        deliver(&mut engine, &mut store, need, outcome);
        answer(&mut engine, &mut store, &format!("found at step {round}"));
    }
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("all done")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    assert!(!facts.events.lock().unwrap().contains(&"compacted"));
    let seen = |store: &Store| {
        spindle_store::reads::messages_on(
            &mut spindle_store::view::ReadView::from_store(store),
            None,
        )
        .unwrap()
        .to_string()
    };
    let first = format!("said at step 0 {}", bulk.trim_end());
    assert!(seen(&store).contains(&first));

    // Asked: it compacts, and rests as after a turn.
    let mut need = engine.compact(&mut store).unwrap();
    for _ in 0..20 {
        need = match need {
            Need::Summarize(need) => engine
                .deliver(
                    &mut store,
                    Answer::Summary {
                        need,
                        summary: None,
                    },
                )
                .unwrap(),
            Need::Continue => engine.next(&mut store).unwrap(),
            Need::Stopped(Stop::Complete) => break,
            _ => panic!("a compaction asks for a summary, then rests"),
        };
    }
    assert!(matches!(need, Need::Stopped(Stop::Complete)));
    assert!(facts.events.lock().unwrap().contains(&"compacted"));
    assert!(
        !seen(&store).contains(&first),
        "the head still holds the first step"
    );
    let mut view = spindle_store::view::ReadView::from_store(&store);
    let whole = spindle_store::reads::transcript_markdown(&mut view, None, None).unwrap();
    // It ends with its record: the revision it was written at and a digest of all above
    // it, by which a copy is told from the thread it came of.
    use spindle_store::reads::{Checked, check_record};
    let at = view.head_revision().unwrap();
    let sealed = whole.lines().last().unwrap();
    assert!(
        sealed.starts_with(&format!(
            "Record: revision {at} of this thread; SHA-256 of every line above this one: "
        )),
        "{sealed}"
    );
    assert_eq!(sealed.rsplit(' ').next().unwrap().len(), 64, "{sealed}");
    // (Of exactly what it says: every line above the record's, as `head -n -1 | sha256sum`
    // gives it of a copy.)
    let above = &whole[..whole.len() - sealed.len() - 1];
    assert!(
        above.ends_with("\n---\n\n"),
        "{:?}",
        &above[above.len() - 12..]
    );
    let digest: String = {
        use sha2::{Digest, Sha256};
        Sha256::digest(above.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    assert_eq!(sealed.rsplit(' ').next().unwrap(), digest);
    let same = Checked {
        revision: at,
        differs: None,
    };
    assert_eq!(check_record(&mut view, &whole).unwrap(), same);
    // (Under a title of several lines too: it is written on one.)
    let titled =
        spindle_store::reads::transcript_markdown(&mut view, Some(" Two\nlines  of it "), None)
            .unwrap();
    assert!(
        titled.starts_with("# Two lines of it\n"),
        "{}",
        &titled[..40]
    );
    assert_eq!(check_record(&mut view, &titled).unwrap(), same);
    assert_eq!(
        check_record(&mut view, &whole.replace('\n', "\r\n")).unwrap(),
        same,
        "a copy that went through Windows"
    );
    assert_eq!(
        check_record(&mut view, whole.trim_end_matches('\n')).unwrap(),
        same,
        "a copy whose last line lost its end"
    );
    assert_eq!(
        check_record(&mut view, &format!("{whole}\n"))
            .unwrap()
            .differs,
        Some(whole.lines().count() + 1),
        "a blank line more is a line more"
    );
    // One word changed, a line taken out, a line added: told, from the line it begins at.
    let third = whole.lines().nth(2).unwrap();
    let changed = whole.replacen("said at step 2", "said at step two", 1);
    let line = changed
        .lines()
        .position(|line| line.contains("said at step two"))
        .unwrap()
        + 1;
    assert_eq!(
        check_record(&mut view, &changed).unwrap().differs,
        Some(line)
    );
    assert_eq!(
        check_record(&mut view, &whole.replacen(&format!("{third}\n"), "", 1))
            .unwrap()
            .differs,
        Some(3)
    );
    assert_eq!(
        check_record(&mut view, &format!("{whole}and one more line\n"))
            .unwrap()
            .differs,
        Some(whole.lines().count() + 1)
    );
    // No title, no record, a revision the thread never had: said, not guessed at.
    for (odd, why) in [
        (whole.replacen("# ", "", 1), "its first line is no title"),
        (
            whole.rsplit_once("\n---\n").unwrap().0.to_string(),
            "ends with no record line",
        ),
        (
            whole.replace(
                &format!("Record: revision {at} "),
                &format!("Record: revision {} ", at + 100),
            ),
            "",
        ),
    ] {
        let said = check_record(&mut view, &odd).unwrap_err();
        assert!(said.contains(why), "{said}");
    }
    for round in 0..4 {
        let said = format!("said at step {round} {}", bulk.trim_end());
        assert_eq!(
            whole.matches(&said).count(),
            1,
            "step {round} in the whole thread"
        );
    }
    assert_eq!(whole.matches("went on from a summary").count(), 1);
    // The thread goes on from it.
    assert!(matches!(
        engine
            .start(&mut store, "next".into(), Start::Same, None)
            .unwrap(),
        Need::Continue
    ));
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("went on")]);
    deliver(&mut engine, &mut store, need, outcome);
    finish(&mut engine, &mut store);
    // The thread went on: the copy saved before is still its transcript at the revision
    // it names, and the whole thread now is another, later record.
    let mut view = spindle_store::view::ReadView::from_store(&store);
    assert_eq!(check_record(&mut view, &whole).unwrap(), same);
    let later = spindle_store::reads::transcript_markdown(&mut view, None, None).unwrap();
    assert!(later.len() > whole.len() && later.contains("went on"));
    assert_ne!(later.lines().last(), whole.lines().last());
    assert_eq!(
        spindle_store::reads::transcript_markdown(&mut view, None, Some(at)).unwrap(),
        whole,
        "written again at that revision, it is the same file"
    );
}

/// A step restores its head once: every read until the head moves shares that turn,
/// and the turn a step commits is the next read's.
#[test]
fn the_head_turn_is_shared_until_the_head_moves() {
    let (_realm, mut store, _facts, mut engine) = setup();
    start(&mut engine, &mut store);
    let (revision, first) = engine.head(&mut store).unwrap();
    let (again, second) = engine.head(&mut store).unwrap();
    assert_eq!(revision, again);
    assert!(Arc::ptr_eq(&first, &second));
    let need = send(&mut engine, &mut store);
    let outcome = record(&mut store, &need, vec![text("done")]);
    deliver(&mut engine, &mut store, need, outcome);
    let (moved, adopted) = engine.head(&mut store).unwrap();
    assert!(moved > revision);
    let snapshot = store.snapshot().unwrap();
    assert_eq!(snapshot.revision, moved);
    assert_eq!(adopted.checkpoint().unwrap(), snapshot.continuation);
    // A new run may hold another store: it reads the head again.
    engine.begin_run();
    let (_, read) = engine.head(&mut store).unwrap();
    assert!(!Arc::ptr_eq(&adopted, &read));
    finish(&mut engine, &mut store);
}
