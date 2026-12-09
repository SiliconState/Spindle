//! One embedded session: the native session's turn loop over the driver, turned
//! inside out. Where the native host blocks on I/O (a model request, an app tool, a
//! command, a backoff), this host parks the need and returns `Work` for the app; the
//! app's answer resumes the loop at the same point. Decisions stay in the driver.
use super::env::{Catalog, Events, Facts, Queue, lock};
use super::storage::{Storage, memory_store};
use crate::artifact::Stage;
use crate::broker::{
    AppReservation, CommittedEffect, DispatchOutcome, DispatchRequest, ModelReservation,
    RunnerReservation, RunnerResult,
};
use crate::bundle::{self, BundleFile};
use crate::completion::Attempt;
use crate::driver::app_tools::{AppAnswer, BuiltinTools};
use crate::driver::task_tool::{self, Workspace};
use crate::driver::{
    self, Answer, CompactCall, CompactReplacement, Compaction, Driver, Event, File, Journaled,
    ModelFailure, ModelNeed, ModelSent, Need, Retry, RunCall, Runner, Settings, Start, StartState,
    SummaryJournal, SummaryNeed, ToolNeed, ToolRan,
};
use crate::meta::{TaskEnd, TaskRun};
use crate::protocol::{Fault, busy, conflict, failed, not_found};
use crate::spend::{Billing, Call, CallKind};
use crate::workspace::Tree;
use crate::{Error, ModelError, Store};
use dext_core::turn::{Phase, Stop};
use dext_native::attempt::{self, AttemptError, WireAttempt};
use dext_native::streaming::StreamUpdate;
use dext_provider_catalog::catalog::{ProviderCatalog, RequestContract};
use dext_transcript::Block;
use dext_transcript::checkpoint::NativeResponse;
use dext_transcript::turn::{Effect, TurnContinuation};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub type Result<T> = std::result::Result<T, String>;
const SCOPE: &str = "operator";
/// Where a key goes in an authentication header template (`Work::Authorize::auth`).
pub const KEY_SLOT: &str = "{key}";
/// Where a value read from the key's own claims goes (`Work::Authorize::claims`).
pub const ACCOUNT_SLOT: &str = "{account}";

/// A header value the app reads from the key itself, a JWT (the ChatGPT backend takes
/// the account from its token): `slot` in an `auth` template is replaced by the claim
/// at `path` in the token's payload.
#[derive(Debug, Clone, PartialEq)]
pub struct Claim {
    pub slot: String,
    pub path: Vec<String>,
}

/// A request's headers, split as `Work::Authorize` carries them.
pub(crate) struct HeaderFacts {
    pub headers: Vec<(String, String)>,
    pub auth: Vec<(String, String)>,
    pub claims: Vec<Claim>,
}
/// The settings' mirror beside a native session's store, which a native host also
/// reads as the mark of a session directory.
const SETTINGS_SIDECAR: &str = "session.json";
/// A task directory's identity record: the input a later start must repeat.
const TASK_SIDECAR: &str = "task.json";

/// The identity of runs nothing isolates: the store's own file tools (no process
/// runs) and an app's runner (whatever isolation it has, Spindle cannot vouch for).
/// It is the native host runner's, so their attempts label as host runs.
pub fn host_helper() -> [u8; 32] {
    Sha256::digest(b"dext-host-runner-v1 (no isolation)").into()
}

/// A task's short name: as the native host names its directory.
pub fn task_key(call: &str) -> String {
    crate::reads::task_name(call)
}

/// Where a host's script call numbers start: at random (kept below 2^52, so a number
/// in JavaScript holds it exactly).
fn first_call() -> u64 {
    let mut bytes = [0u8; 8];
    let _ = getrandom::fill(&mut bytes);
    u64::from_le_bytes(bytes) >> 12
}

fn store_error(error: Error) -> String {
    crate::driver::store_error(error)
}

fn turn_error(error: dext_transcript::continuation::Error) -> String {
    format!("turn state rejected the step ({error:?})")
}

/// Settings the embedded package can honor, checked when they are set and before a
/// turn: no sandbox (file tools only, `bash` through a runner) and no host paths. Every
/// setting it cannot honor is named, with its fix, so one
/// `settings` call can change them all (a session made by a native host usually holds
/// several).
pub fn check_settings(settings: &Settings) -> Result<()> {
    let mut problems = Vec::new();
    if settings.builtin_tools == BuiltinTools::All {
        problems.push(
            "this app has no command sandbox: set `builtin_tools` to files or none (with \
             `runner` remote or app for bash)",
        );
    }
    if settings.toolchain {
        problems.push("`toolchain` needs a native Spindle host: set it false");
    }
    if !settings.sources.is_empty() {
        problems.push("`sources` names host directories this app lacks: set it to []");
    }
    if settings.self_edit {
        problems.push("`self_edit` is a native host's own: this session runs only there");
    }
    match problems.is_empty() {
        true => Ok(()),
        false => Err(problems.join("; ")),
    }
}

/// What `settings` must change to run in the package (`fit`): `{changes, notes,
/// refused}`. `changes` is one `settings` call that makes them run here (empty when
/// they do); `notes` says, setting by setting, what changes or carries over and why
/// (`{setting, from, to, why}`); `refused` names what no setting here can do. `runner`
/// is where the app would have commands run when the session names no runner of
/// this app's.
pub fn fit(settings: &Settings, runner: Runner) -> Value {
    let mut changes = serde_json::Map::new();
    let mut notes = vec![];
    let mut note = |setting: &str, from: Value, to: Value, why: &str| {
        notes.push(json!({"setting": setting, "from": from, "to": to, "why": why}));
    };
    let mut tools = settings.builtin_tools;
    if tools == BuiltinTools::All {
        tools = BuiltinTools::Files;
        changes.insert("builtin_tools".into(), json!("files"));
        note(
            "builtin_tools",
            json!("all"),
            json!("files"),
            "this app has no command sandbox of its own: \
            the file tools, and bash through a runner",
        );
    }
    let mut runs = settings.runner;
    if tools == BuiltinTools::Files && runs == Runner::None && runner != Runner::None {
        runs = runner;
        changes.insert("runner".into(), json!(runner.as_str()));
        note(
            "runner",
            json!("none"),
            json!(runner.as_str()),
            "bash runs through one of this app's runners",
        );
    }
    if settings.network && runs != Runner::None {
        note(
            "network",
            json!(true),
            json!(true),
            "commands keep their network",
        );
    }
    if settings.toolchain {
        changes.insert("toolchain".into(), json!(false));
        note(
            "toolchain",
            json!(true),
            json!(false),
            "the Rust toolchain needs a native Spindle host",
        );
    }
    if !settings.sources.is_empty() {
        changes.insert("sources".into(), json!([]));
        note(
            "sources",
            json!(settings.sources),
            json!([]),
            "host directories are not this app's to mount",
        );
    }
    if let Some(max) = settings.max_usd {
        note(
            "max_usd",
            json!(max),
            json!(max),
            "the budget carries over: spend is counted here as on a host",
        );
    }
    let refused: Vec<Value> = settings
        .self_edit
        .then(|| json!({"setting": "self_edit", "why": "a self-edit session runs only on its native host"}))
        .into_iter()
        .collect();
    json!({"changes": changes, "notes": notes, "refused": refused})
}

/// What this package can run (`capabilities`), for an app to compare a session's
/// settings with before it continues one (`fit` says what to change).
pub fn capabilities(remote: bool) -> Value {
    json!({
        "host": "embedded",
        "builtin_tools": ["files", "none"],
        // bash runs through a runner: the app's own, or a Spindle host's sandbox.
        "runners": if remote { json!(["app", "remote"]) } else { json!(["app"]) },
        "network": true,
        "toolchain": false,
        "sources": false,
        "self_edit": false,
        "budget": true,
        "tasks": ["wait", "queue"],
        "compaction": ["model", "digest"],
    })
}

/// What the app does next for a session, then answers with `Host::deliver` (`chunk`
/// takes a response body as it streams).
#[derive(Debug, Clone, PartialEq)]
pub enum Work {
    /// Credentials for a fresh model request, before it is reserved (so a missing
    /// login never leaves a request of unknown outcome). `headers` are the request's
    /// headers that do not depend on the key; `auth` the ones that do, as templates
    /// with `KEY_SLOT` where the key goes (the app fills them in, or adds its own) and
    /// each of `claims`' slots where that claim of the key goes.
    Authorize {
        provider: String,
        model: String,
        endpoint: String,
        contract: String,
        headers: Vec<(String, String)>,
        auth: Vec<(String, String)>,
        claims: Vec<Claim>,
    },
    /// Send the reserved request once: POST its body (`Host::request_body`, read
    /// while the work waits) to `endpoint` (with the authorized headers, `content-type:
    /// application/json` and `accept: text/event-stream`, and `content-encoding: gzip`
    /// when `gzip`), stream the response body into `chunk`, then answer `Response`; a
    /// request that cannot finish is `Dropped`. The body stays in the session (one
    /// copy, handed over as bytes when asked), never in the work itself.
    Fetch { endpoint: String, gzip: bool },
    /// Run `command` (bash) over the call's workspace for the session's runner, within
    /// `timeout` seconds; `network` is the session's grant. Files are read with
    /// `Host::runner_file`. Answer `Ran`.
    Run {
        /// Which of the app's runners the session uses (`app` or `remote`).
        runner: &'static str,
        command: String,
        timeout: u64,
        network: bool,
        files: Vec<(String, u64, bool, String)>,
        links: Vec<(String, String)>,
        directories: Vec<String>,
    },
    /// Wait this long (a stop ends the wait), then answer `Waited`.
    Wait { ms: u64 },
    /// An app tool call is waiting (its `app_tool` event says which); answer with
    /// `App` within `timeout_s`, or `AppTimeout` once it passes.
    App { call: String, timeout_s: u64 },
}

/// How a request failed to finish.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dropped {
    /// The connection failed or closed before the response ended.
    Transport,
    /// A deadline passed.
    Deadline,
    /// The app ended it for a stop.
    Stopped,
}

/// The app's answer to a `Work`.
pub enum WorkAnswer {
    Authorized,
    Unauthorized(String),
    /// The response ended: its status and headers; `body` is the refusal's body for a
    /// non-2xx status (a 2xx body was streamed into `chunk`).
    Response {
        status: u16,
        content_type: Option<String>,
        retry_after: Option<String>,
        body: Vec<u8>,
    },
    Dropped(Dropped),
    Ran(RunnerResult),
    Waited,
    App(AppAnswer),
    AppTimeout,
}

/// Where a session's operation stands after a call.
#[derive(Debug)]
pub enum Progress {
    /// Waiting for the app: the works now outstanding (a session's own, or its
    /// tasks'), each with the session it belongs to and its id.
    Waiting(Vec<(String, u64, Work)>),
    /// The response is still streaming; keep calling `chunk`.
    Streaming,
    /// The operation ended (see `Host::finish`).
    Done,
}

struct Fetch {
    need: Box<ModelNeed>,
    committed: Box<CommittedEffect>,
    attempt: WireAttempt,
    streamed: bool,
    /// The point a "read them now" cut prepares the request again from.
    redo: Option<u64>,
    /// A cut was asked for and could not be made (said once).
    refused: bool,
}

enum Waiting {
    Authorize(Box<ModelNeed>),
    Fetch(Box<Fetch>),
    /// Credentials for a compaction summary's request, before it is reserved.
    SummaryAuthorize(Box<SummaryWait>),
    /// A compaction summary's response, read as it streams; its request is reserved.
    SummaryFetch(Box<SummaryWait>, Box<super::code::Reading>),
    Run(Box<RunWait>),
    Backoff(driver::Backoff),
    App {
        need: Box<driver::AppNeed>,
    },
    Tasks(Box<Batch>),
    /// A task the app started (`task_start`): its child session runs to its end.
    Started(Box<Started>),
    /// A finished turn's background tasks still run: it takes their reports once they
    /// end (`background_moved`), as a native host waits for them.
    Background,
}

/// A compaction summary asked of the session's model (`compaction: model`), as the
/// native host asks it: the request, journaled as one nested call.
struct SummaryWait {
    need: Box<SummaryNeed>,
    /// What a queued prompt starting with this compaction carries until its start
    /// commits.
    joined: Joined,
    journal: SummaryJournal,
    /// The request (`code_model_request`'s form).
    prepared: Value,
}

/// What a compaction's summary comes to before anything is sent.
enum SummaryPlan {
    /// The summary the compaction uses now: a reply recorded for the same history, or
    /// None (the digest stands in).
    Ready(Option<String>),
    /// A request to send, with the credentials it needs first.
    Ask(SummaryJournal, Value, Box<Work>),
}

/// What a queued prompt's start carries until it commits: the messages it joined
/// (steered once it does), and what goes back to the queue if it fails, so nothing the
/// user wrote is lost: those messages, or a turn a retry restarted its own prompt (the
/// turn was rewound already: its prompt is held only here), as the native host gives
/// them back.
#[derive(Default)]
struct Joined {
    steered: Vec<String>,
    back: Vec<String>,
}

/// A nested need answered here, or waiting on the app.
enum Nested {
    /// The need the loop goes on with.
    Next(Need),
    /// A compaction summary's request waits on the app.
    Parked(Progress),
}

struct RunWait {
    need: Box<RunCall>,
    request: DispatchRequest,
    helper: [u8; 32],
    /// A script request of the running command whose children the app is running.
    code: Option<CodeWait>,
    /// The user's stop asked the app to stop the command (`work_stop`): its answer, with
    /// what it printed until then, is recorded as stopped.
    stopping: bool,
}

/// One script request's children, journaled and handed to the app (`code_call`), and
/// the results it brought back so far (`code_answer`).
struct CodeWait {
    call: u64,
    plan: crate::code_mode::CodeChildren,
    results: Vec<Option<Value>>,
}

/// Where a script request stands for the app.
pub enum CodeStep {
    /// The script's reply.
    Reply(Value),
    /// Children for the app to run, at most `parallel` at once, each answered by
    /// `code_answer` with `call`.
    Children {
        call: u64,
        children: Vec<Value>,
        parallel: usize,
    },
    /// Children still running.
    Pending(usize),
}

struct Started {
    /// Its row's key (`app:<task>`), where its end is kept.
    run: String,
    child: Box<Host>,
    input: Value,
    base: Tree,
}

/// A task running in the background (`task_start` with `report: queue`, or a `task`
/// call with `background`): this session goes on meanwhile. Its end is kept in its
/// `task_runs` row (`run`), and the driver reads its report to this session (its
/// answer, or that it stopped) at its next request.
struct Background {
    run: String,
    input: Value,
    base: Tree,
    child: Box<Host>,
}

/// How a background task's session ended.
enum Ended {
    /// Its turn reached its end: it answers.
    Done,
    /// Stopped where it was: it has no answer.
    Stopped,
    /// It could not go on (why): it stops saying so, so its session hears why (and
    /// started again, it goes on from there).
    Failed(String),
}

impl Ended {
    fn of(progress: Result<Progress>) -> Self {
        match progress {
            Ok(Progress::Done) => Self::Done,
            Ok(_) => Self::Stopped,
            Err(why) => Self::Failed(why),
        }
    }
}

/// A batch of task calls (one model step's), running as child sessions. Its base,
/// as every task's, is a tree (files by object digest): bytes are read only where a
/// task starts from them or an answer carries them (`files_of`, `changes`).
struct Batch {
    base: Tree,
    calls: Vec<TaskCall>,
}

struct TaskCall {
    need: driver::AppNeed,
    reservation: Option<AppReservation>,
    /// Reserved, not started yet: as many tasks run at once as `tasks.max_running`
    /// says, and this one starts when one of them ends (`start_waiting`).
    waits: bool,
    child: Option<Box<Host>>,
    /// The child's answer, or why it cannot go on now.
    result: Option<std::result::Result<AppAnswer, String>>,
}

/// One embedded session.
pub struct Host {
    label: String,
    store: Store,
    driver: Driver,
    facts: Arc<Facts>,
    queue: Arc<Queue>,
    events: Arc<Events>,
    storage: Box<dyn Storage>,
    /// Files the first prompt starts from (`create`).
    initial_files: Option<Vec<File>>,
    start_state: Option<StartState>,
    /// The running operation's name, if any.
    running: Option<&'static str>,
    waiting: Option<(u64, Waiting)>,
    next_work: u64,
    told_unisolated: bool,
    /// The last script call handed to the app (`code_call`); numbering starts at random,
    /// so an answer meant for another host of this session (before a reopen) never matches.
    next_code: u64,
    /// The identity the session's runner gives (`set_runner`), if it has one.
    runner: Option<[u8; 32]>,
    /// Works this session stopped waiting for before the app answered them.
    cancelled: Vec<(String, u64)>,
    /// Commands the user's stop asks the app to stop: their answers are still taken.
    stopping: Vec<(String, u64)>,
    /// Why the reply being handed to the driver could not be parsed (the parser's
    /// words), for the failure it reads: taken by `model_sent`.
    unparsed: Option<String>,
    /// What an app-started task answered (`task_start`), once its turn ended.
    started: Option<Value>,
    /// Tasks running in the background.
    background: Vec<Background>,
    /// Work background tasks need, for the app whatever this session's own turn does
    /// (`take_works`).
    works: Vec<(String, u64, Work)>,
    /// The store was moved aside and could not be opened again: this host no longer
    /// holds the session (the app opens it again).
    detached: bool,
    /// Its task sessions' kept spend is in the pool (`count_tasks`).
    tasks_counted: bool,
}

impl Host {
    fn assemble(
        label: String,
        store: Store,
        storage: Box<dyn Storage>,
        catalog: Arc<Catalog>,
        depth: usize,
        parent: Option<(Arc<Events>, String)>,
    ) -> Self {
        let facts = Arc::new(Facts {
            catalog,
            depth,
            spend: Default::default(),
            budget: Default::default(),
            pool: Default::default(),
            member: Mutex::new(label.clone()),
        });
        let queue = Arc::new(Queue::default());
        let events = Arc::new(Events {
            relay: parent,
            ..Events::default()
        });
        let driver = Driver::new(facts.clone(), queue.clone(), events.clone());
        Self {
            label,
            store,
            driver,
            facts,
            queue,
            events,
            storage,
            initial_files: None,
            start_state: None,
            running: None,
            waiting: None,
            next_work: 0,
            told_unisolated: false,
            next_code: first_call(),
            runner: None,
            cancelled: vec![],
            stopping: vec![],
            unparsed: None,
            started: None,
            background: Vec::new(),
            works: Vec::new(),
            detached: false,
            tasks_counted: false,
        }
    }

    /// Creates the session `label` in `storage` with `settings` (checked for this
    /// host); `files` are the workspace its first prompt starts from. Its work and
    /// events name it `label`.
    pub fn create(
        label: &str,
        storage: Box<dyn Storage>,
        settings: Settings,
        files: Vec<File>,
        catalog: Arc<Catalog>,
    ) -> Result<Self> {
        let mut host = Self::create_at(storage, settings, files, catalog, 0, None)?;
        host.set_label(label.into());
        Ok(host)
    }

    fn create_at(
        storage: Box<dyn Storage>,
        settings: Settings,
        files: Vec<File>,
        catalog: Arc<Catalog>,
        depth: usize,
        parent: Option<(Arc<Events>, String)>,
    ) -> Result<Self> {
        check_settings(&settings)?;
        catalog.route(&settings.provider, Some(&settings.model))?;
        let bytes = serde_json::to_vec_pretty(&settings.to_json()?).map_err(|e| e.to_string())?;
        let mut store = storage.open(true).map_err(store_error)?;
        store
            .set_metadata("settings", &bytes)
            .map_err(store_error)?;
        storage
            .keep_sidecar(SETTINGS_SIDECAR, &bytes)
            .map_err(store_error)?;
        let mut host = Self::assemble(storage.label(), store, storage, catalog, depth, parent);
        host.settings()?;
        host.initial_files = Some(files);
        Ok(host)
    }

    /// Opens the session `label` in `storage`, finishing a rewind its last owner began
    /// and the removal of a task's files one cut short (`drop_task`; nothing reads them,
    /// so one that fails again waits for the next open).
    pub fn open(label: &str, storage: Box<dyn Storage>, catalog: Arc<Catalog>) -> Result<Self> {
        let mut host = Self::open_at(storage, catalog, 0, None)?;
        host.set_label(label.into());
        let _ = host.finish_removals();
        Ok(host)
    }

    /// Finishes what removals of tasks' files cut short: the directory of a task this
    /// session records as removed (`dropped`) and still in `tasks/` (a stop between the
    /// record and the move) is moved out and removed (a native host, which reads no such
    /// record, would count and resume it), then whatever a removal left (`sweep`).
    fn finish_removals(&self) -> Result<()> {
        let dropped = self.dropped_keys()?;
        if !dropped.is_empty() {
            let kept = self.storage.tasks();
            for key in dropped.iter().filter(|key| kept.contains(key)) {
                self.storage.remove_task(key).map_err(store_error)?;
            }
        }
        self.storage.sweep().map_err(store_error)
    }

    fn open_at(
        storage: Box<dyn Storage>,
        catalog: Arc<Catalog>,
        depth: usize,
        parent: Option<(Arc<Events>, String)>,
    ) -> Result<Self> {
        let store = storage
            .open(false)
            .map_err(|error| open_error(storage.as_ref(), error))?;
        let mut host = Self::assemble(storage.label(), store, storage, catalog, depth, parent);
        host.settings()?;
        host.mirror_settings()?;
        host.finish_interrupted_rewind()?;
        Ok(host)
    }

    /// Keeps the settings' native mirror (`session.json`) where the place has a native
    /// layout, written only when it is missing or differs (a session this package made
    /// before it kept one, or settings a native host changed without it).
    fn mirror_settings(&mut self) -> Result<()> {
        let bytes = self
            .store
            .metadata("settings")
            .map_err(store_error)?
            .ok_or("session settings are missing")?;
        if self.storage.sidecar(SETTINGS_SIDECAR).as_deref() != Some(bytes.as_slice()) {
            self.storage
                .keep_sidecar(SETTINGS_SIDECAR, &bytes)
                .map_err(store_error)?;
        }
        Ok(())
    }

    /// Names the session (in work, events and errors, and in its task tree's spend pool).
    fn set_label(&mut self, label: String) {
        *lock(&self.facts.member) = label.clone();
        self.label = label;
    }

    /// The session's name in work, events and errors.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Whether this host lost its store (a retry's move aside failed half way): the
    /// app drops it and opens the session again from its storage.
    pub fn detached(&self) -> bool {
        self.detached
    }

    fn finish_interrupted_rewind(&mut self) -> Result<()> {
        let Some(rewind) = self.store.unfinished_rewind(SCOPE).map_err(store_error)? else {
            return Ok(());
        };
        if rewind.phase == crate::rewind::RewindPhase::Pending {
            self.store
                .finish_rewind(SCOPE, &rewind.command)
                .map_err(store_error)?;
        }
        self.store
            .resume_rewind(SCOPE, &rewind.command)
            .map_err(store_error)
            .map(|_| ())
    }

    /// This session's files for a bundle: its store's image and every task
    /// store's kept here (each opened, so nothing else runs it meanwhile), with their
    /// sidecars. The task stores come back open, with their places, to be sealed once
    /// the bundle is safe (or dropped). `settings` are the copy's instead of the
    /// session's (where it goes runs it differently); this session keeps its own.
    /// Refused while an operation runs.
    #[allow(clippy::type_complexity)]
    pub fn bundle_files(
        &mut self,
        settings: Option<&Settings>,
    ) -> Result<(Vec<BundleFile>, Vec<(Box<dyn Storage>, Store)>)> {
        if let Some(running) = self.running {
            return Err(format!(
                "a {running} is running in this session; wait for it or stop it"
            ));
        }
        let copied = settings
            .map(|settings| {
                serde_json::to_vec_pretty(&settings.to_json()?).map_err(|e| e.to_string())
            })
            .transpose()?;
        let image = match &copied {
            Some(bytes) => self.store.image_with(&[("settings", bytes)]),
            None => self.store.image(),
        };
        let mut files = vec![BundleFile {
            path: bundle::STORE.into(),
            bytes: image.map_err(store_error)?,
        }];
        if let Some(bytes) = copied.or_else(|| self.storage.sidecar(SETTINGS_SIDECAR)) {
            files.push(BundleFile {
                path: SETTINGS_SIDECAR.into(),
                bytes,
            });
        }
        // A native host's MCP pack session id, where this place kept one (an import).
        if let Some(bytes) = self.storage.sidecar(bundle::PACK_SESSION) {
            files.push(BundleFile {
                path: bundle::PACK_SESSION.into(),
                bytes,
            });
        }
        // A task whose store was removed is not carried, even where a removal cut short
        // left its files: its spend is this session's own now.
        let mut opened = vec![];
        let dropped = self.dropped_keys()?;
        bundle_tasks(
            self.storage.as_ref(),
            "",
            &dropped,
            Some(&mut files),
            &mut opened,
        )?;
        Ok((files, opened))
    }

    /// Every task store kept beside this session's (nested ones too), opened so nothing
    /// else runs them meanwhile, with their places: to be sealed as the session moves.
    /// Refused while an operation runs.
    #[allow(clippy::type_complexity)]
    pub fn task_stores(&mut self) -> Result<Vec<(Box<dyn Storage>, Store)>> {
        if let Some(running) = self.running {
            return Err(format!(
                "a {running} is running in this session; wait for it or stop it"
            ));
        }
        let mut opened = vec![];
        let dropped = self.dropped_keys()?;
        bundle_tasks(self.storage.as_ref(), "", &dropped, None, &mut opened)?;
        Ok(opened)
    }

    pub fn transfer_fingerprint(&self, opened: &[(Box<dyn Storage>, Store)]) -> Result<String> {
        transfer_fingerprint(&self.store, opened)
    }

    /// Seals this session's place as moved elsewhere (`Storage::seal`), in effect once
    /// its store closes.
    pub fn seal(&self, note: &str) -> Result<()> {
        self.storage.seal(note).map_err(store_error)
    }

    /// The identity of the session's command runner, which its attempts are labelled
    /// with: a remote Spindle host's sandbox digest, or `host_helper` for an app's.
    pub fn set_runner(&mut self, helper: Option<[u8; 32]>) {
        self.runner = helper;
    }

    pub fn settings(&self) -> Result<Settings> {
        let bytes = self
            .store
            .metadata("settings")
            .map_err(store_error)?
            .ok_or("session settings are missing")?;
        let value = serde_json::from_slice(&bytes).map_err(|_| "stored settings are not JSON")?;
        let settings = Settings::from_json(&value)?;
        // The driver's budget check reads it from here, not the store, each request.
        *lock(&self.facts.budget) = settings.max_usd;
        Ok(settings)
    }

    /// Saves new settings between turns.
    pub fn set_settings(&mut self, settings: Settings) -> Result<()> {
        if self.running.is_some() {
            return Err("a turn is running; settings change between turns".into());
        }
        // Budget, resend consent and the step limit do not shape a frozen request, so any
        // may change while a stopped turn waits for a model reply, or is paused at its
        // step limit (Continue then goes by the limit as it is now).
        let control_only = {
            let mut now = self.settings()?;
            now.max_usd = settings.max_usd;
            now.resend_unknown = settings.resend_unknown;
            now.max_steps = settings.max_steps;
            now.show_thinking = settings.show_thinking;
            now.to_json()? == settings.to_json()?
        };
        if !control_only {
            self.ensure_settable()?;
        }
        let was = *lock(&self.facts.budget);
        check_settings(&settings)?;
        // A budget set where there was none: what the task tree spent meanwhile went
        // uncounted (a task without a budget counts nothing as it goes), so the tree is
        // counted again, the top session's own (a task's budget is its parent's): those
        // running here now, then the rest from their stores (`count_tasks`). Before the
        // budget is kept: one that cannot be counted is refused.
        let counted_again = was.is_none() && settings.max_usd.is_some() && self.facts.depth == 0;
        if counted_again {
            self.facts.forget_spent();
            self.facts.spent(&self.store, false)?;
            count_background(&self.background, settings.max_usd)?;
        }
        self.facts
            .catalog
            .route(&settings.provider, Some(&settings.model))?;
        let bytes = serde_json::to_vec_pretty(&settings.to_json()?).map_err(|e| e.to_string())?;
        self.store
            .set_metadata("settings", &bytes)
            .map_err(store_error)?;
        *lock(&self.facts.budget) = settings.max_usd;
        if counted_again {
            self.tasks_counted = false;
        }
        self.storage
            .keep_sidecar(SETTINGS_SIDECAR, &bytes)
            .map_err(store_error)
    }

    pub fn running(&self) -> Option<&'static str> {
        self.running
    }

    /// Marks the store resting (`Store::rest`) when nothing of this session runs: no
    /// operation, background task or work waited for. Returns whether it rests.
    pub fn rest_store(&mut self) -> Result<bool> {
        if self.running.is_some()
            || self.waiting.is_some()
            || !self.background.is_empty()
            || !self.works.is_empty()
            || self.detached
        {
            return Ok(false);
        }
        self.store.rest().map_err(store_error)
    }

    /// Ends a rest of the store (`Store::wake`) before anything may be written.
    pub fn wake_store(&mut self) -> Result<()> {
        if self.detached {
            return Ok(());
        }
        self.store.wake().map_err(store_error)
    }

    /// Whether the store rests with nothing written since (`Store::resting`).
    pub fn store_resting(&self) -> bool {
        self.store.resting()
    }

    /// A request line from a script of the command running now (the code-mode bridge):
    /// answered at once, or its children journaled and handed to the app.
    pub fn code_call(&mut self, request: &Value, http: &Value) -> Result<CodeStep> {
        if !matches!(&self.waiting, Some((_, Waiting::Run(run))) if run.code.is_none()) {
            return Err(match &self.waiting {
                Some((_, Waiting::Run(_))) => "this command's last script call is still running",
                _ => "no command of this session is running",
            }
            .into());
        }
        let settings = self.settings()?;
        let (_, state) = self.head()?;
        let execution = state.execution().to_string();
        let catalog = self.facts.catalog.clone();
        // Under a budget a script's nested model calls fit beside what this session and
        // its task tree spent, as a native host admits them.
        let budget = match *lock(&self.facts.budget) {
            Some(max) => Some((
                max,
                self.facts.spent(&self.store, false)?.budget_spent() + self.facts.others_spent(),
            )),
            None => None,
        };
        let Some((_, Waiting::Run(run))) = &mut self.waiting else {
            unreachable!("checked above");
        };
        let mut bridge = super::code::Bridge {
            tools: &settings.tools,
            catalog: &catalog,
            provider: &settings.provider,
            model: &settings.model,
            session: &execution,
            http,
            network: settings.network,
            budget,
        };
        let plan = match self.store.code_plan(
            &run.request,
            request,
            &mut bridge,
            &self.queue.interrupt,
            // The app bounds the command's time (and wasm has no clock to read).
            &|| false,
        ) {
            Ok(crate::code_mode::CodePlan::Reply(reply)) => return Ok(CodeStep::Reply(reply)),
            Ok(crate::code_mode::CodePlan::Children(plan)) => plan,
            Err(error) => return Ok(CodeStep::Reply(self.store.code_failure(&error, false))),
        };
        // What the app needs for each, before any is reserved (a provider whose sign-in
        // the app cannot fill is refused with nothing journaled).
        let mut children = Vec::with_capacity(plan.prepared.len());
        for (index, prepared) in plan.prepared.iter().enumerate() {
            children.push(if prepared["kind"] == "model" {
                let provider = prepared["provider"].as_str().unwrap_or_default();
                let model = prepared["model"].as_str().unwrap_or_default();
                let facts = match Self::facts_of(&catalog, provider, model, &execution) {
                    Ok(facts) => facts,
                    Err(error) => return Ok(CodeStep::Reply(json!({"ok": false, "error": error}))),
                };
                let object = |pairs: Vec<(String, String)>| {
                    Value::Object(pairs.into_iter().map(|(name, value)| (name, Value::String(value))).collect())
                };
                let (headers, auth) = (object(facts.headers), object(facts.auth));
                json!({"index": index, "kind": "model", "provider": provider, "model": model,
                    "endpoint": prepared["endpoint"], "contract": prepared["contract"],
                    "body": prepared["body"], "headers": headers, "auth": auth, "key_slot": KEY_SLOT,
                    "claims": claims_json(&facts.claims)})
            } else if prepared["kind"] == "http" {
                // `app_headers`: the grant's headers the app adds, by name; `open`: no grant
                // covers it (the session's commands have network), for the app's own rules.
                let mut child = json!({"index": index, "kind": "http", "grant": prepared["grant"],
                    "method": prepared["method"],
                    "url": prepared["url"], "headers": prepared["headers"], "body": prepared["body"],
                    "timeout_seconds": prepared["timeout_seconds"],
                    "max_response_bytes": prepared["max_response_bytes"]});
                if let Some(added) = prepared.get("app_headers") {
                    child["app_headers"] = added.clone();
                }
                if prepared["open"] == true {
                    child["open"] = json!(true);
                }
                child
            } else {
                json!({"index": index, "kind": "app", "name": prepared["name"],
                    "input": prepared["input"], "call": prepared["call"]})
            });
        }
        // All are reserved before the app may run any (it runs them together); the app
        // has none yet, so a failure here ran nothing.
        for index in 0..plan.prepared.len() {
            if let Err(error) = self.store.code_reserve(&run.request, &plan, index) {
                return Ok(CodeStep::Reply(self.store.code_failure(&error, false)));
            }
        }
        self.next_code += 1;
        let call = self.next_code;
        let results = vec![None; plan.prepared.len()];
        // App tools one at a time, as native code mode runs them (the app answers one
        // call at a time); models and requests together.
        let parallel = match plan
            .prepared
            .iter()
            .any(|prepared| prepared["kind"] == "app")
        {
            true => 1,
            false => super::code::LIMITS.parallel,
        };
        run.code = Some(CodeWait {
            call,
            plan,
            results,
        });
        Ok(CodeStep::Children {
            call,
            children,
            parallel,
        })
    }

    /// `code_call` for session `label`: this one, or a running task's.
    pub fn code_call_of(&mut self, label: &str, request: &Value, http: &Value) -> Result<CodeStep> {
        if label == self.label {
            return self.code_call(request, http);
        }
        match self.child_toward(label) {
            Some(child) => child.code_call_of(label, request, http),
            None => Err(format!("no task `{label}` is running")),
        }
    }

    /// `code_answer` for session `label`: this one, or a running task's.
    pub fn code_answer_of(
        &mut self,
        label: &str,
        call: u64,
        index: usize,
        answer: &Value,
    ) -> Result<CodeStep> {
        if label == self.label {
            return self.code_answer(call, index, answer);
        }
        match self.child_toward(label) {
            Some(child) => child.code_answer_of(label, call, index, answer),
            None => Err(format!("no task `{label}` is running")),
        }
    }

    /// What the app brought back for child `index` of script call `call`: journaled,
    /// and once every child is in, the script's reply. An answer that is not one (an app
    /// tool's that `app_tool_result` would refuse) is refused, nothing recorded: the app
    /// answers again.
    pub fn code_answer(&mut self, call: u64, index: usize, answer: &Value) -> Result<CodeStep> {
        let Some((_, Waiting::Run(run))) = &mut self.waiting else {
            return Err("no command of this session is running".into());
        };
        let Some(code) = run.code.as_mut().filter(|code| code.call == call) else {
            return Err("that script call is not waiting".into());
        };
        let prepared = code
            .plan
            .prepared
            .get(index)
            .ok_or("there is no such child")?
            .clone();
        if code.results[index].is_some() {
            return Err("that child is answered already".into());
        }
        let result = match prepared["kind"].as_str() {
            Some("model") => super::code::model_result(&prepared, answer),
            Some("http") => crate::code_http::answered(&prepared, answer),
            _ => {
                let answer = AppAnswer::from_json(answer)
                    .map_err(|error| format!("the app's answer is not one: {error}"))?;
                if let AppAnswer::Result {
                    details: Some(details),
                    ..
                } = &answer
                    && details.to_string().len() > crate::transition::MAX_STATE
                {
                    return Err("the app's answer: `details` are over 1 MiB".into());
                }
                super::code::app_result(&prepared, &answer)
            }
        };
        let recorded = match self
            .store
            .code_record(&run.request, &code.plan, index, result)
        {
            Ok(recorded) => recorded,
            Err(error) => {
                let failed = self.store.code_failure(&error, true);
                run.code = None;
                return Ok(CodeStep::Reply(failed));
            }
        };
        code.results[index] = Some(recorded);
        let left = code
            .results
            .iter()
            .filter(|result| result.is_none())
            .count();
        if left > 0 {
            return Ok(CodeStep::Pending(left));
        }
        let code = run.code.take().expect("answered above");
        let results = code
            .results
            .into_iter()
            .map(Option::unwrap_or_default)
            .collect();
        Ok(CodeStep::Reply(crate::code_mode::reply(
            &code.plan.method,
            results,
        )))
    }

    /// Events since the last call, in their stable JSON form.
    pub fn take_events(&self) -> Vec<Value> {
        self.events.take()
    }

    /// Works this session (or its tasks) stopped waiting for: the app ends them.
    pub fn take_cancelled(&mut self) -> Vec<(String, u64)> {
        self.gather(|host| std::mem::take(&mut host.cancelled))
    }

    /// Commands this session (or its tasks) asks the app to stop: the app stops them
    /// and still answers, with what they printed until then.
    pub fn take_stopping(&mut self) -> Vec<(String, u64)> {
        self.gather(|host| std::mem::take(&mut host.stopping))
    }

    /// `take` of this host and of each child session it holds.
    fn gather(&mut self, take: fn(&mut Host) -> Vec<(String, u64)>) -> Vec<(String, u64)> {
        let mut works = take(self);
        for task in &mut self.background {
            works.extend(task.child.gather(take));
        }
        match &mut self.waiting {
            Some((_, Waiting::Tasks(batch))) => {
                for call in &mut batch.calls {
                    if let Some(child) = &mut call.child {
                        works.extend(child.gather(take));
                    }
                }
            }
            Some((_, Waiting::Started(started))) => {
                works.extend(started.child.gather(take));
            }
            _ => {}
        }
        works
    }

    pub(crate) fn store(&mut self) -> &mut Store {
        &mut self.store
    }

    fn emit(&self, event: Event<'_>) {
        driver::Observer::event(self.events.as_ref(), event);
    }

    fn head(&mut self) -> Result<(u64, TurnContinuation)> {
        let snapshot = self.store.snapshot().map_err(store_error)?;
        if snapshot.revision == 0 {
            return Err("this session has no turns yet".into());
        }
        let state = crate::turn::restored(&snapshot.continuation).map_err(turn_error)?;
        Ok((snapshot.revision, state))
    }

    fn ensure_idle(&mut self) -> Result<()> {
        let snapshot = self.store.snapshot().map_err(store_error)?;
        if snapshot.revision == 0 {
            return Ok(());
        }
        let prior = crate::turn::restored(&snapshot.continuation).map_err(turn_error)?;
        match prior.control().phase() {
            Phase::Stopped(Stop::Complete) => Ok(()),
            Phase::Stopped(stop) => Err(driver::stopped_first(stop, "")),
            _ => Err("a turn is still in progress; continue it first".into()),
        }
    }

    /// Settings change between turns, or where a stopped turn waits for its next model
    /// request (`driver::before_model`): a rewind there, then a new model, goes on with
    /// the turn instead of starting it over.
    fn ensure_settable(&mut self) -> Result<()> {
        let snapshot = self.store.snapshot().map_err(store_error)?;
        if snapshot.revision > 0
            && driver::before_model(
                &crate::turn::restored(&snapshot.continuation).map_err(turn_error)?,
            )
        {
            return Ok(());
        }
        self.ensure_idle()
    }

    /// Starts a turn-like operation: refused while one runs; the owner moves to a new
    /// epoch, as a native host's fresh open does, so work an earlier operation left
    /// unrecorded is settled from the store, never found in flight.
    fn begin(&mut self, name: &'static str) -> Result<()> {
        if self.detached {
            return Err("this session's store was moved aside; open the session again".into());
        }
        if let Some(running) = self.running {
            return Err(format!(
                "a {running} is running in this session; wait for it or stop it"
            ));
        }
        // A session made by a native host may hold settings this package cannot honor:
        // its turns wait for a change (`settings`); a rewind needs none.
        if name != "rewind" {
            check_settings(&self.settings()?)
                .map_err(|why| format!("this session's settings cannot run here: {why}"))?;
            self.count_tasks()?;
        }
        self.store.renew_epoch().map_err(store_error)?;
        self.running = Some(name);
        *lock(&self.events.stopped) = None;
        *lock(&self.events.rewound) = None;
        Ok(())
    }

    /// Ends the running operation (after `Progress::Done` or an error): steering it
    /// never reached, whether a stop ended it, and its stop and rewind events.
    pub fn finish(&mut self) -> Finished {
        self.running = None;
        if let Some((id, _)) = self.waiting.take() {
            self.cancelled.push((self.label.clone(), id));
        }
        let stopped = self.queue.interrupt.swap(false, Ordering::SeqCst);
        self.queue.hurry.store(false, Ordering::SeqCst);
        let unsent = std::mem::take(&mut *lock(&self.queue.steering));
        // State changes sent too late for the turn's last step are kept now, each a
        // step of its own (or refused with `state_refused`).
        let _ = self.driver.step(&mut self.store).commit_queued_state();
        // What the turn counted (under a budget) is kept with the session.
        let _ = self.facts.keep_spent(&self.store);
        // A rewind abandoned these: they end with it.
        self.drop_abandoned_background();
        let head = self.store.snapshot().map(|s| s.revision).unwrap_or(0);
        Finished {
            head,
            stopped: lock(&self.events.stopped).take(),
            rewound: lock(&self.events.rewound).take(),
            unsent,
            interrupted: stopped,
        }
    }

    fn park(&mut self, waiting: Waiting, work: Work) -> Progress {
        self.next_work += 1;
        let id = self.next_work;
        self.waiting = Some((id, waiting));
        Progress::Waiting(vec![(self.label.clone(), id, work)])
    }

    // ---- operations -----------------------------------------------------------

    /// Starts a turn with `text`, `files` added to the workspace first, and `state`
    /// (a JSON merge patch) applied with it. `pictures`: what the user attached, as a
    /// model that takes images is shown it with the message (`Driver::attach_pictures`;
    /// none given: those of `files` that are such pictures as they are).
    pub fn prompt(
        &mut self,
        text: &str,
        files: Vec<File>,
        state: Option<Value>,
        pictures: Option<Vec<Vec<u8>>>,
    ) -> Result<Progress> {
        self.begin("prompt")?;
        let outcome = (|| {
            if let Some(patch) = &state
                && !patch.is_object()
            {
                return Err("`state` is a JSON merge patch: an object".to_string());
            }
            // Finished background tasks' files go with their reports: delivered as the
            // prompt starts, or at the end of the turn a stopped one goes on with.
            self.offer_task_files()?;
            // A turn stopped part way goes on with the message (read after what it has);
            // a state sent with it is a step of its own just before it.
            if Driver::takes_message(&mut self.store)? {
                if !files.is_empty() || pictures.as_ref().is_some_and(|given| !given.is_empty()) {
                    return Err(driver::STOPPED_TEXT_ONLY.into());
                }
                if let Some(patch) = &state {
                    self.driver.set_state(&mut self.store, patch)?;
                }
                self.driver.begin_run();
                let need = self.driver.say(&mut self.store, text.to_string())?;
                return self.advance(Some(need));
            }
            if let Some(patch) = state {
                self.start_state = Some(StartState::Patch(patch));
            }
            let shown = self.driver.attach_pictures(match &pictures {
                None => files
                    .iter()
                    .map(|(_, bytes, _)| &bytes[..])
                    .collect::<Vec<_>>(),
                Some(given) => given.iter().map(|bytes| &bytes[..]).collect(),
            });
            let text = &format!("{text}{shown}");
            let first = self.store.snapshot().map_err(store_error)?.revision == 0;
            let start = match self.initial_files.take() {
                Some(mut initial) if first => {
                    for (path, bytes, executable) in files {
                        initial.retain(|(kept, _, _)| *kept != path);
                        initial.push((path, bytes, executable));
                    }
                    Start::Import(initial, vec![], vec![])
                }
                // A first turn that never started still gets the workspace it would
                // have made, or no tool could run.
                _ if first => Start::Import(files, vec![], vec![]),
                _ if files.is_empty() => Start::Same,
                _ => Start::Add(files),
            };
            let need = self.start_turn(text, start)?;
            self.driver.begin_run();
            self.advance(Some(need))
        })();
        self.start_state = None;
        outcome
    }

    /// Continues an interrupted run; `until_unknown` stops at an unknown outcome
    /// instead of sending anything again.
    pub fn resume(&mut self, until_unknown: bool) -> Result<Progress> {
        self.begin("continue")?;
        // A completed turn continued delivers its background tasks' reports: with their
        // files.
        self.offer_task_files()?;
        let need = if until_unknown {
            self.driver.resume_until_unknown(&mut self.store)?
        } else {
            self.driver.resume(&mut self.store)?
        };
        match need {
            Need::Stopped(_) => {
                self.report_stop()?;
                Ok(Progress::Done)
            }
            Need::PackIdle(_) => {
                self.emit(Event::NothingToContinue);
                self.report_stop()?;
                Ok(Progress::Done)
            }
            need => self.advance(Some(need)),
        }
    }

    /// Compacts the history now, between turns, because the user asked
    /// (`Driver::compact`): its summary is asked of the model as a turn's own is, and
    /// the session rests again once it is committed (its stop reported as after a turn).
    pub fn compact_history(&mut self) -> Result<Progress> {
        self.begin("compact_history")?;
        let need = self.driver.compact(&mut self.store)?;
        self.advance(Some(need))
    }

    /// Sends an unresolved model request again, from the point before it.
    pub fn retry(&mut self) -> Result<Progress> {
        self.begin("retry")?;
        match self.driver.retry(&mut self.store)? {
            Retry::FreshStore { prompt } => self.restart_first(prompt),
            Retry::InPlace(need) => {
                self.driver.begin_run();
                self.advance(Some(need))
            }
        }
    }

    /// The first request has no earlier point to rewind to: the old store is kept
    /// aside (its unknown request stays on record there) and a fresh one restarts the
    /// same prompt over the same files, settings and app state. The fresh store is made
    /// whole before it takes the old one's place (`Storage::replace_store`): settings,
    /// the spend ledger with the old store's requests of unknown outcome (at their worst
    /// case, keyed by where it is kept) and the restarted turn's start, its prompt
    /// included, so a crash or a failed rename never leaves the session without them
    /// (where the place cannot, they are written into the fresh store just after).
    fn restart_first(&mut self, prompt: String) -> Result<Progress> {
        if self.store.snapshot().map_err(store_error)?.revision != 1 {
            return Err("no earlier point can be rewound to (`targets`)".into());
        }
        let mut start = Start::Import(vec![], vec![], vec![]);
        if let Some(root) = self.store.snapshot().map_err(store_error)?.workspace {
            let tree = self.store.tree_map(SCOPE, &root).map_err(store_error)?;
            let mut files = vec![];
            for entry in tree.files {
                let bytes = self
                    .store
                    .read_object(SCOPE, &entry.object)
                    .map_err(store_error)?;
                files.push((entry.path, bytes, entry.executable));
            }
            start = Start::Import(files, tree.links, tree.directories);
        }
        self.driver.carry_pictures(&self.store, &prompt);
        let carried = self.store.app_state(SCOPE, 1).map_err(store_error)?;
        let metadata = ["settings", "pending_settings", "output_limits"]
            .into_iter()
            .map(|key| self.store.metadata(key).map(|bytes| (key, bytes)))
            .collect::<crate::Result<Vec<_>>>()
            .map_err(store_error)?;
        // Requests of the old store whose outcome is unknown may have been billed: they
        // stay counted (at their worst case) in the fresh one, as a native host keeps
        // them.
        let set_aside =
            crate::spend::aside_calls(&mut self.view(), Some(&*self.facts.catalog_now()))
                .unwrap_or_default();
        // The held ledger, read whole from the old store (what earlier retries and
        // removed tasks left in it included), goes on in the fresh one.
        self.facts.spent(&self.store, false)?;
        let metadata: Vec<(&str, Vec<u8>)> = metadata
            .into_iter()
            .filter_map(|(key, bytes)| Some((key, bytes?)))
            .collect();
        let old = std::mem::replace(&mut self.store, memory_store().map_err(store_error)?);
        let (mut next, mut refused) = (None, None);
        let replaced = {
            let (facts, driver, events) = (&self.facts, &mut self.driver, &self.events);
            let mut start = Some(start);
            let mut prepare = |fresh: &mut Store, aside: &str| -> crate::Result<()> {
                for (key, bytes) in &metadata {
                    fresh.set_metadata(key, bytes)?;
                }
                let started = facts
                    .keep_aside(fresh, aside, set_aside.clone())
                    .and_then(|()| {
                        driver::Observer::event(
                            events.as_ref(),
                            Event::RetryingFirst {
                                path: std::path::Path::new(aside),
                            },
                        );
                        driver.start(
                            fresh,
                            prompt.clone(),
                            start.take().ok_or("the turn was started already")?,
                            Some(StartState::Exact(carried.clone())),
                        )
                    });
                match started {
                    Ok(need) => {
                        next = Some(need);
                        Ok(())
                    }
                    Err(error) => {
                        refused = Some(error);
                        Err(Error::Invalid)
                    }
                }
            };
            self.storage.replace_store(old, &mut prepare)
        };
        // A fresh store's turn (or none) is not the head the driver kept, nor its ledger
        // the one held now.
        self.driver.begin_run();
        if let Err(error) = replaced {
            *lock(&self.facts.spend) = Default::default();
            // Where the old store still is (or the fresh one, if only its rename
            // failed), the session goes on from it; otherwise this host no longer holds
            // it.
            match self.storage.open(false) {
                Ok(store) => self.store = store,
                Err(_) => self.detached = true,
            }
            return Err(refused.unwrap_or_else(|| store_error(error)));
        }
        let (fresh, _) = replaced.expect("checked above");
        self.store = fresh;
        let need = next.ok_or("the restarted turn did not start")?;
        self.advance(Some(need))
    }

    /// Goes back to a rewind target, restoring its workspace and app state.
    pub fn rewind(&mut self, target: u64) -> Result<Progress> {
        self.begin("rewind")?;
        let report = self.store.reconciliation().map_err(store_error)?;
        for (scope, sequence) in report.queued {
            if scope == SCOPE {
                self.store
                    .drop_admission(sequence, &format!("drop-{sequence}"))
                    .map_err(store_error)?;
            }
        }
        let targets = self.store.rewind_targets(SCOPE).map_err(|error| {
            format!(
                "cannot rewind now: {}",
                match error {
                    Error::Conflict => "a command is still unresolved; continue first".into(),
                    other => store_error(other),
                }
            )
        })?;
        let Some(chosen) = targets.iter().find(|item| item.revision == target) else {
            return Err(format!(
                "revision {target} is not a rewind target; see `targets`"
            ));
        };
        let kind = chosen.kind;
        let head = self.store.snapshot().map_err(store_error)?.revision;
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
        let revision = self.store.snapshot().map_err(store_error)?.revision;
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
        self.driver
            .step(&mut self.store)
            .emit_state(&state_before, &state_after, revision);
        Ok(Progress::Done)
    }

    /// Commits `patch` to the app state as a step of its own (between turns).
    pub fn set_state(&mut self, patch: &Value) -> Result<u64> {
        if self.running.is_some() {
            return Err("a turn is running; queue the change instead".into());
        }
        self.driver.set_state(&mut self.store, patch)
    }

    /// Queues a state change for the running turn's next step boundary.
    pub fn queue_state(&self, patch: Value) -> Result<usize> {
        let mut queue = lock(&self.queue.state);
        if queue.len() >= crate::protocol::MAX_STEERS {
            return Err(format!(
                "{} state changes are already waiting for the turn",
                crate::protocol::MAX_STEERS
            ));
        }
        queue.push(patch);
        Ok(queue.len())
    }

    /// Queues a steering message for the running turn (`text` None: only `now`);
    /// `now` asks for the messages to be read now, cutting a reply being written.
    /// Returns how many wait, and where the turn stands (an error there is the
    /// turn's, ending it, not the call's).
    pub fn steer(&mut self, text: Option<String>, now: bool) -> Result<(usize, Result<Progress>)> {
        let queued = {
            let mut queue = lock(&self.queue.steering);
            match text {
                Some(_) if queue.len() >= crate::protocol::MAX_STEERS => {
                    return Err(format!(
                        "{} messages are already waiting for the turn",
                        crate::protocol::MAX_STEERS
                    ));
                }
                Some(text) => queue.push(text),
                None if queue.is_empty() => {
                    return Err("no message is waiting for the turn".into());
                }
                None => {}
            }
            queue.len()
        };
        if now {
            self.queue.hurry.store(true, Ordering::SeqCst);
        }
        let progress = self.poll_cut().unwrap_or(Ok(Progress::Streaming));
        Ok((queued, progress))
    }

    /// Asks the running turn to stop at its next safe point. What it waits on now
    /// ends: a request or command is cut off (recorded as not completed, never run
    /// again), a backoff or an app call ends, and the tasks it runs are stopped. A
    /// finished turn waiting only for its background tasks just ends: they go on, and
    /// report at the session's next turn. Refused when nothing runs; otherwise returns
    /// where the turn stands (its error is the turn's).
    pub fn stop(&mut self) -> Result<Result<Progress>> {
        if self.running.is_none() {
            return Err("nothing is running in this session".into());
        }
        self.queue.interrupt.store(true, Ordering::SeqCst);
        Ok(self.stop_waiting())
    }

    fn stop_waiting(&mut self) -> Result<Progress> {
        let Some((id, waiting)) = self.waiting.take() else {
            return Ok(Progress::Streaming);
        };
        // A command is asked to stop, and its answer (what it printed until then) is
        // recorded as stopped: a known outcome, never run again. Asked again before the
        // app answers, it is recorded as stopped without that answer.
        let waiting = match waiting {
            Waiting::Run(mut run) if !run.stopping => {
                run.stopping = true;
                self.stopping.push((self.label.clone(), id));
                self.waiting = Some((id, Waiting::Run(run)));
                return Ok(Progress::Waiting(vec![]));
            }
            waiting => waiting,
        };
        self.cancelled.push((self.label.clone(), id));
        match waiting {
            Waiting::Authorize(need) => self.reserve_model(need),
            Waiting::Fetch(fetch) => self.fetch_failed(*fetch, Dropped::Stopped),
            // A summary is never waited for past a stop: the digest stands in (a request
            // sent is recorded as cut off), and the turn stops at its next request.
            Waiting::SummaryAuthorize(wait) => self.summary_done(*wait, None),
            Waiting::SummaryFetch(wait, _) => self.summary_failed(*wait, AttemptError::Interrupted),
            Waiting::Run(run) => {
                let RunWait {
                    need,
                    request,
                    helper,
                    // A script call still waiting ends with its command (its children
                    // stay uncertain in the journal).
                    code: _,
                    stopping: _,
                } = *run;
                let unanswered = RunnerResult {
                    failure: Some("its runner had not answered the stop".into()),
                    stopped: true,
                    ..RunnerResult::default()
                };
                self.ran(need, request, helper, Ok(unanswered))
            }
            Waiting::Backoff(backoff) => Err(backoff.stopped),
            Waiting::App { need } => self.app_answered(need, AppAnswer::Stopped),
            Waiting::Tasks(mut batch) => {
                for call in &mut batch.calls {
                    if let Some(mut child) = call.child.take() {
                        let _ = child.stop();
                        child.finish();
                        self.cancelled.extend(child.take_cancelled());
                        call.result = Some(Ok(AppAnswer::Stopped));
                    }
                    // Never started: stopped as well.
                    if std::mem::take(&mut call.waits) {
                        call.result = Some(Ok(AppAnswer::Stopped));
                    }
                }
                self.tasks_done(*batch)
            }
            // The turn had finished (it ends as such); its background tasks go on.
            Waiting::Background => self.report_stop().map(|()| Progress::Done),
            Waiting::Started(mut started) => {
                let _ = started.child.stop();
                started.child.finish();
                self.cancelled.extend(started.child.take_cancelled());
                Err("stopped while the task ran".into())
            }
        }
    }

    // ---- the loop ---------------------------------------------------------------

    /// Starts a turn: the driver's next need (a compaction summary may come before the
    /// turn's first step commits; `advance` asks for it).
    fn start_turn(&mut self, prompt: &str, start: Start) -> Result<Need> {
        let state = self.start_state.take();
        self.driver
            .start(&mut self.store, prompt.to_string(), start, state)
    }

    /// A queued prompt's start (after a stop, or a retry's restart): the messages it
    /// joined are steered once it commits, which may wait for a compaction summary.
    fn start_queued(&mut self, start: driver::StartCall) -> Result<Nested> {
        let driver::StartCall {
            prompt,
            start,
            state,
            joined,
        } = start;
        let joined = Joined {
            back: match state.is_some() {
                true => vec![prompt.clone()],
                false => joined.clone(),
            },
            steered: joined,
        };
        self.start_state = state;
        match self.start_turn(&prompt, start) {
            // Until its start commits, a queued prompt (and what it joined) is held only
            // here: the digest stands in rather than a request that would hold it over
            // a network round trip.
            Ok(Need::Summarize(need)) => self.summarized(need, joined, None).map(Nested::Next),
            started => self.started(started, joined).map(Nested::Next),
        }
    }

    /// What a queued prompt's start came to: once it commits the messages it joined
    /// are steered; when it fails they wait for the next turn again.
    fn started(&mut self, next: Result<Need>, joined: Joined) -> Result<Need> {
        match next {
            Ok(need) => {
                for text in &joined.steered {
                    self.emit(Event::Steered { text });
                }
                Ok(need)
            }
            Err(error) => {
                driver::Inbox::return_steering(self.queue.as_ref(), joined.back);
                Err(error)
            }
        }
    }

    fn report_stop(&mut self) -> Result<()> {
        if !matches!(self.head()?.1.control().phase(), Phase::Stopped(_)) {
            return Ok(());
        }
        self.driver.report_stop(&mut self.store)
    }

    /// Runs the loop until the turn needs the app, or ends.
    fn advance(&mut self, mut next: Option<Need>) -> Result<Progress> {
        loop {
            let need = match next.take() {
                Some(need) => need,
                None => self.driver.next(&mut self.store)?,
            };
            match need {
                Need::Continue => {}
                Need::Summarize(need) => match self.summarize(need, Joined::default())? {
                    Nested::Next(need) => next = Some(need),
                    Nested::Parked(progress) => return Ok(progress),
                },
                Need::Start(start) => match self.start_queued(*start)? {
                    Nested::Next(need) => next = Some(need),
                    Nested::Parked(progress) => return Ok(progress),
                },
                Need::TaskWait => {
                    if !self
                        .driver
                        .pending_task_reports(&mut self.store)?
                        .is_empty()
                    {
                        self.offer_task_files()?;
                        continue;
                    }
                    self.next_work += 1;
                    self.waiting = Some((self.next_work, Waiting::Background));
                    return Ok(Progress::Waiting(vec![]));
                }
                Need::Send(need) => return self.send(need),
                Need::Wait(backoff) => {
                    if backoff.wait.is_zero() {
                        next = Some(
                            self.driver
                                .deliver(&mut self.store, Answer::Waited(backoff))?,
                        );
                        continue;
                    }
                    let ms = backoff.wait.as_millis().min(u64::MAX as u128) as u64;
                    return Ok(self.park(Waiting::Backoff(backoff), Work::Wait { ms }));
                }
                Need::Tool(ToolNeed::Committed) => {}
                Need::Tool(ToolNeed::Run(need)) => {
                    if let Some(progress) = self.run(need)? {
                        return Ok(progress);
                    }
                }
                Need::Tool(ToolNeed::Ask(need) | ToolNeed::Task(need)) => {
                    let progress = if need.call.name == task_tool::NAME {
                        Some(self.tasks(vec![*need])?)
                    } else {
                        self.app(need)?
                    };
                    if let Some(progress) = progress {
                        return Ok(progress);
                    }
                }
                Need::Tool(ToolNeed::Tasks(needs)) => return self.tasks(needs),
                // Session packs are native; this host never reports one active.
                Need::PackIdle(_) | Need::FollowUp { .. } => return Ok(Progress::Done),
                Need::Stopped(stop) => {
                    self.report_stop()?;
                    match self
                        .driver
                        .deliver(&mut self.store, Answer::Stopped(stop))?
                    {
                        Need::Stopped(_) => return Ok(Progress::Done),
                        need => next = Some(need),
                    }
                }
            }
        }
    }

    /// The progress after a delivery that continues the loop, or an error that ends
    /// the operation.
    fn resume_loop(&mut self, next: Result<Need>) -> Result<Progress> {
        let next = next?;
        self.advance(Some(next))
    }

    // ---- model requests -----------------------------------------------------------

    fn send(&mut self, need: Box<ModelNeed>) -> Result<Progress> {
        let Some(route) = &need.route else {
            return self.reserve_model(need);
        };
        let (_, state) = self.head()?;
        let facts = self.header_facts(&route.provider, &route.model, state.execution())?;
        let work = Work::Authorize {
            provider: route.provider.clone(),
            model: route.model.clone(),
            endpoint: route.endpoint.clone(),
            contract: route.contract.as_str().into(),
            headers: facts.headers,
            auth: facts.auth,
            claims: facts.claims,
        };
        Ok(self.park(Waiting::Authorize(need), work))
    }

    /// The request's headers as Dext's provider layer builds them, split in two: the
    /// ones that do not depend on the key, and templates of the ones that do (the key's
    /// place marked `KEY_SLOT`), which the app fills in. Nothing names an
    /// authentication header here: a header is the key's when its value changes with
    /// the key. A provider whose headers read a claim of its key (a ChatGPT sign-in's
    /// account) gets that claim's place marked too, for the app to fill from the key it
    /// holds; one that otherwise transforms the key (rather than placing it) is refused:
    /// the app could not fill it in. Spindle never sees a key.
    fn header_facts(&self, provider: &str, model: &str, execution: &str) -> Result<HeaderFacts> {
        Self::facts_of(&self.facts.catalog, provider, model, execution)
    }

    /// `header_facts` from a catalog (for a nested request, while a command waits, and
    /// for the request listing a provider's models).
    pub(crate) fn facts_of(
        catalog: &Catalog,
        provider: &str,
        model: &str,
        execution: &str,
    ) -> Result<HeaderFacts> {
        let route = catalog.route(provider, Some(model))?;
        use dext_provider_catalog::catalog;
        let base_url = route.profile.base_url.trim_end_matches('/').to_string();
        let session = crate::shape::subscription_session(execution);
        let context = catalog::HeaderContext {
            originator: "spindle",
            user_agent: concat!("spindle-embed/", env!("CARGO_PKG_VERSION")),
            request_id: None,
            kimi: None,
        };
        let refused = |why: String| {
            format!(
                "provider `{provider}` signs in a way this app cannot ({why}); use a provider \
                 that takes an API key"
            )
        };
        let build = |key: &str| {
            catalog::provider_headers_with_context(
                route.contract,
                key,
                catalog::is_official_kimi_profile(&route.profile, &base_url),
                false,
                false,
                Some(&session),
                &context,
            )
            .map_err(|error| refused(format!("{error:#}")))
        };
        // A key whose claims the headers read is a token (a JWT): the probe keys are
        // tokens carrying the claim slots' values, so a header taken from a claim shows
        // as that slot.
        let claims = match route.contract {
            RequestContract::ChatGptResponses => vec![Claim {
                slot: ACCOUNT_SLOT.into(),
                path: catalog::CHATGPT_ACCOUNT_CLAIM.map(String::from).to_vec(),
            }],
            _ => vec![],
        };
        let other_account = ACCOUNT_SLOT.replace("account", "other-account");
        let (key, other) = match claims.is_empty() {
            true => (KEY_SLOT.to_string(), KEY_SLOT.replace("key", "other-key")),
            false => (
                claim_token(&claims, ACCOUNT_SLOT, "key"),
                claim_token(&claims, &other_account, "other-key"),
            ),
        };
        // Another key in the same place: what differs between the two depends on it.
        let (with_key, with_other) = (build(&key)?, build(&other)?);
        let mut facts = Vec::new();
        let mut auth = Vec::new();
        for (name, value) in &with_key {
            let text = value
                .to_str()
                .map_err(|_| refused(format!("`{name}` is not text")))?;
            let alternative = with_other.get(name).and_then(|value| value.to_str().ok());
            if alternative == Some(text) {
                facts.push((name.as_str().to_string(), text.to_string()));
            } else if text.contains(&key)
                && alternative == Some(text.replace(&key, &other).as_str())
            {
                auth.push((name.as_str().to_string(), text.replace(&key, KEY_SLOT)));
            } else if !claims.is_empty()
                && text.contains(ACCOUNT_SLOT)
                && alternative == Some(text.replace(ACCOUNT_SLOT, &other_account).as_str())
            {
                auth.push((name.as_str().to_string(), text.to_string()));
            } else {
                return Err(refused(format!("`{name}` is derived from the key")));
            }
        }
        if crate::shape::binds_thinking(&route) {
            match facts.iter_mut().find(|(name, _)| name == "anthropic-beta") {
                Some((_, betas)) => {
                    betas.push(',');
                    betas.push_str(crate::shape::THINKING_BINDING_BETA);
                }
                None => facts.push((
                    "anthropic-beta".into(),
                    crate::shape::THINKING_BINDING_BETA.into(),
                )),
            }
        }
        Ok(HeaderFacts {
            headers: facts,
            auth,
            claims,
        })
    }

    /// Whether a fresh send is cut now: a stop, or messages the user asked to be read
    /// now when there is an earlier point to prepare the request from.
    fn cut_now(
        &mut self,
        fresh: bool,
        redo: Option<u64>,
        refused: &mut bool,
    ) -> Option<Option<u64>> {
        if self.queue.interrupt.load(Ordering::SeqCst) {
            return Some(None);
        }
        if fresh
            && !*refused
            && self.queue.hurry.load(Ordering::SeqCst)
            && !lock(&self.queue.steering).is_empty()
        {
            if let Some(point) = redo {
                return Some(Some(point));
            }
            *refused = true;
            self.emit(Event::ReplyNotCut);
        }
        None
    }

    fn reserve_model(&mut self, need: Box<ModelNeed>) -> Result<Progress> {
        let fresh = need.route.is_some();
        let redo = if fresh { redo_point(&self.store) } else { None };
        let mut refused = false;
        let cut = self.cut_now(fresh, redo, &mut refused);
        let flag = AtomicBool::new(cut.is_some());
        let reserved = self
            .store
            .reserve_turn_model(&need.request, &flag, |_| Ok(()));
        let point = cut.flatten();
        match reserved {
            Ok(ModelReservation::Settled(outcome)) => {
                self.model_sent(need, Ok(outcome), false, None, None)
            }
            Ok(ModelReservation::Reserved(committed)) => {
                let Effect::Model { waiting, .. } = committed.effect() else {
                    return self.model_sent(need, Err(Error::Invalid), false, None, None);
                };
                // An attempt reserved earlier is never sent from here (no route was
                // resolved for it): its outcome is settled from the store.
                if !fresh {
                    return self.model_sent(need, Err(Error::Conflict), false, None, None);
                }
                let request = waiting.request();
                let endpoint = request.identity().endpoint.clone();
                if !endpoint_allowed(&endpoint) {
                    return self.model_sent(
                        need,
                        Err(Error::Model(ModelError::Invalid)),
                        false,
                        None,
                        None,
                    );
                }
                // A chat server's reasoning is kept to be sent back where the request
                // asked for thinking; anywhere else only where the thread's reader
                // asked to see it (`Settings::show_thinking`).
                let shown = self.settings().is_ok_and(|settings| settings.show_thinking);
                let wire = match WireAttempt::new(
                    waiting,
                    crate::shape::captures_reasoning(request.body()),
                    false,
                )
                .map(|wire| wire.show_reasoning(shown))
                {
                    Ok(wire) => wire,
                    Err(error) => {
                        return self.model_sent(need, Err(attempt_error(error)), false, None, None);
                    }
                };
                let work = Work::Fetch {
                    endpoint,
                    gzip: request.encoding() == dext_core::model::Encoding::Gzip,
                };
                let fetch = Fetch {
                    need,
                    committed,
                    attempt: wire,
                    streamed: false,
                    redo,
                    refused,
                };
                Ok(self.park(Waiting::Fetch(Box::new(fetch)), work))
            }
            Err(error) => {
                let cut = point.filter(|_| !self.queue.interrupt.load(Ordering::SeqCst));
                self.model_sent(need, Err(error), false, cut, None)
            }
        }
    }

    /// Hands what the send came to to the driver and continues.
    fn model_sent(
        &mut self,
        need: Box<ModelNeed>,
        outcome: crate::Result<DispatchOutcome>,
        streamed: bool,
        cut: Option<u64>,
        rejection: Option<attempt::Rejection>,
    ) -> Result<Progress> {
        let unparsed = self.unparsed.take();
        let sent = ModelSent {
            outcome: outcome.map_err(|error| match error {
                Error::Model(ModelError::Http(status)) => ModelFailure::Http(status),
                Error::Model(error @ (ModelError::Transport | ModelError::Deadline)) => {
                    ModelFailure::Dropped(store_error(Error::Model(error)))
                }
                // What was wrong with the stream, so the failure says (not only that
                // it could not be parsed).
                Error::Model(ModelError::Protocol) => driver::protocol_failure(unparsed.as_deref()),
                other => ModelFailure::Failed(store_error(other)),
            }),
            streamed,
            cut,
            rejection: rejection.map(|r| driver::Rejection {
                status: r.status,
                retry_after: r.retry_after,
                body: r.body,
            }),
        };
        let next = self
            .driver
            .deliver(&mut self.store, Answer::Model { need, sent });
        self.resume_loop(next)
    }

    /// A "read them now" cut of the reply streaming, when one is asked for and can
    /// be made (or a stop): the send ends and the loop goes on.
    fn poll_cut(&mut self) -> Option<Result<Progress>> {
        let Some((id, Waiting::Fetch(fetch))) = &mut self.waiting else {
            return None;
        };
        let (id, fresh, redo, mut refused) =
            (*id, fetch.need.route.is_some(), fetch.redo, fetch.refused);
        let cut = self.cut_now(fresh, redo, &mut refused);
        if let Some((_, Waiting::Fetch(fetch))) = &mut self.waiting {
            fetch.refused = refused;
        }
        let point = cut?;
        let Some((_, Waiting::Fetch(fetch))) = self.waiting.take() else {
            unreachable!("matched above");
        };
        self.cancelled.push((self.label.clone(), id));
        Some(match point {
            Some(point) if !self.queue.interrupt.load(Ordering::SeqCst) => {
                let Fetch { need, streamed, .. } = *fetch;
                self.model_sent(
                    need,
                    Err(Error::Model(ModelError::Interrupted)),
                    streamed,
                    Some(point),
                    None,
                )
            }
            _ => self.fetch_failed(*fetch, Dropped::Stopped),
        })
    }

    /// The next part of a streaming response body.
    pub fn chunk(&mut self, work: u64, bytes: &[u8]) -> Result<Progress> {
        if let Some(cut) = self.poll_cut() {
            return cut;
        }
        if let Some((id, Waiting::SummaryFetch(_, reading))) = &mut self.waiting {
            if *id != work {
                return Err("that request is no longer waited for".into());
            }
            let Err(error) = reading.push(bytes) else {
                return Ok(Progress::Streaming);
            };
            let Some((id, Waiting::SummaryFetch(wait, _))) = self.waiting.take() else {
                unreachable!("matched above");
            };
            self.cancelled.push((self.label.clone(), id));
            return self.summary_failed(*wait, error);
        }
        let Some((id, Waiting::Fetch(fetch))) = &mut self.waiting else {
            return Err("no response is streaming for this session".into());
        };
        if *id != work {
            return Err("that request is no longer waited for".into());
        }
        match fetch.attempt.push(bytes) {
            Ok(updates) => {
                let mut events = Vec::new();
                for update in &updates {
                    match update {
                        StreamUpdate::TextDelta(text) if !text.is_empty() => {
                            fetch.streamed = true;
                            events.push(json!({"type": "model_delta", "text": text}));
                        }
                        StreamUpdate::TextPreviewDiscarded if fetch.streamed => {
                            events.push(json!({"type": "model_text_withdrawn"}));
                        }
                        _ => {}
                    }
                }
                for event in events {
                    self.events.push(event);
                }
                Ok(Progress::Streaming)
            }
            Err(error) => {
                let Some((id, Waiting::Fetch(mut fetch))) = self.waiting.take() else {
                    unreachable!("matched above");
                };
                self.cancelled.push((self.label.clone(), id));
                let rejection = fetch.attempt.take_rejection();
                self.unparsed = fetch.attempt.take_failure();
                let Fetch { need, streamed, .. } = *fetch;
                self.model_sent(need, Err(attempt_error(error)), streamed, None, rejection)
            }
        }
    }

    fn fetched(
        &mut self,
        fetch: Fetch,
        status: u16,
        content_type: Option<String>,
        retry_after: Option<String>,
        body: Vec<u8>,
    ) -> Result<Progress> {
        let Fetch {
            need,
            committed,
            attempt: wire,
            streamed,
            ..
        } = fetch;
        if !(200..300).contains(&status) {
            let rejection = attempt::rejection(status, retry_after.as_deref(), &body);
            return self.model_sent(
                need,
                Err(Error::Model(ModelError::Http(status))),
                streamed,
                None,
                Some(rejection),
            );
        }
        if !attempt::event_stream(content_type.as_deref()) {
            // (A reply with no stated type is read as a stream.)
            let stated: String = content_type
                .as_deref()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(120)
                .collect();
            self.unparsed = Some(format!("the reply was {stated}, not an event stream"));
            return self.model_sent(
                need,
                Err(Error::Model(ModelError::Protocol)),
                streamed,
                None,
                None,
            );
        }
        let Effect::Model { waiting, .. } = committed.effect() else {
            return self.model_sent(need, Err(Error::Invalid), streamed, None, None);
        };
        let streamed_now = AtomicBool::new(streamed);
        let events = self.events.clone();
        let observe = |update: &StreamUpdate| match update {
            StreamUpdate::TextDelta(text) if !text.is_empty() => {
                streamed_now.store(true, Ordering::SeqCst);
                events.push(json!({"type": "model_delta", "text": text}));
            }
            StreamUpdate::TextPreviewDiscarded if streamed_now.load(Ordering::SeqCst) => {
                events.push(json!({"type": "model_text_withdrawn"}));
            }
            _ => {}
        };
        let outcome = match wire.finish_explained(waiting, &observe) {
            Ok(recorded) => {
                self.store
                    .ingest_turn_model(&need.request, &committed, recorded.checkpoint())
            }
            Err((error, why)) => {
                self.unparsed = why;
                Err(attempt_error(error))
            }
        };
        let streamed = streamed_now.load(Ordering::SeqCst);
        self.model_sent(need, outcome, streamed, None, None)
    }

    fn fetch_failed(&mut self, fetch: Fetch, dropped: Dropped) -> Result<Progress> {
        let error = wire_error(dropped_error(dropped));
        let Fetch { need, streamed, .. } = fetch;
        self.model_sent(need, Err(Error::Model(error)), streamed, None, None)
    }

    // ---- compaction summaries ---------------------------------------------------------

    /// A compaction's summary, as the native host makes it: asked of the session's model
    /// when it compacts by model (credentials first, then the request, reserved and sent
    /// once), the reply recorded for the same history, or the digest. `joined`: what a
    /// queued prompt starting with this compaction carries.
    fn summarize(&mut self, need: Box<SummaryNeed>, joined: Joined) -> Result<Nested> {
        match self
            .summary_plan(&need.compact)
            .unwrap_or(SummaryPlan::Ready(None))
        {
            SummaryPlan::Ready(summary) => self.summarized(need, joined, summary).map(Nested::Next),
            SummaryPlan::Ask(journal, prepared, work) => {
                let wait = SummaryWait {
                    need,
                    joined,
                    journal,
                    prepared,
                };
                let parked = self.park(Waiting::SummaryAuthorize(Box::new(wait)), *work);
                Ok(Nested::Parked(parked))
            }
        }
    }

    /// What a compaction's summary comes to before anything is sent. None (the digest
    /// stands in): the session compacts by digest, the summary was asked for once with
    /// no reply to reuse, a stop was asked for, or the request cannot be made here.
    fn summary_plan(&mut self, compact: &CompactCall) -> Option<SummaryPlan> {
        let CompactReplacement::Summary {
            dropped, prompt, ..
        } = &compact.replacement
        else {
            return None;
        };
        let settings = self.settings().ok()?;
        if settings.compaction != Compaction::Model {
            return None;
        }
        let (_, state) = self.head().ok()?;
        let catalog = self.facts.catalog.clone();
        let route = catalog
            .route(&settings.provider, Some(&settings.model))
            .ok()?;
        let (source, input) = driver::summary_input(dropped, *prompt);
        let prepared = crate::shape::code_model_request(&input, &route, state.execution(), &|| {
            catalog.image_models()
        })
        .ok()?;
        let journal = match self.store.summary_journal(&compact.command, &source)? {
            Journaled::Fresh(journal) => journal,
            // Its compaction did not commit: the reply, counted when it came, serves.
            Journaled::Reused(reply) => {
                return Some(SummaryPlan::Ready(driver::summary_text(
                    &reply,
                    dropped.room(),
                )));
            }
            Journaled::Asked => return None,
        };
        if self.queue.interrupt.load(Ordering::SeqCst) || !endpoint_allowed(&route.endpoint) {
            return None;
        }
        let facts = self
            .header_facts(&route.profile.id, &route.model, state.execution())
            .ok()?;
        let work = Work::Authorize {
            provider: route.profile.id.clone(),
            model: route.model.clone(),
            endpoint: route.endpoint.clone(),
            contract: route.contract.as_str().into(),
            headers: facts.headers,
            auth: facts.auth,
            claims: facts.claims,
        };
        Some(SummaryPlan::Ask(journal, prepared, Box::new(work)))
    }

    /// The summary request's credentials are in: it is reserved, then sent once. A stop
    /// asked for meanwhile, or a request that cannot be reserved, sends nothing.
    fn summary_authorized(&mut self, wait: Box<SummaryWait>) -> Result<Progress> {
        if self.queue.interrupt.load(Ordering::SeqCst) {
            return self.summary_done(*wait, None);
        }
        let Ok(reading) = super::code::Reading::new(&wait.prepared) else {
            return self.summary_done(*wait, None);
        };
        // Under a budget a summary that might not fit is not asked for (the digest
        // stands in), as a native host decides; its worst case is kept with it.
        let worst =
            crate::spend::journal_request_worst(Some(&*self.facts.catalog_now()), &wait.prepared);
        let budget = *lock(&self.facts.budget);
        if let Some(max) = budget {
            let fits = worst.is_some_and(|worst| {
                self.facts.spent(&self.store, false).is_ok_and(|report| {
                    report.budget_spent() + self.facts.others_spent() + worst <= max
                })
            });
            if !fits {
                return self.summary_done(*wait, None);
            }
        }
        let reserved = self.head().is_ok_and(|(_, state)| {
            self.store
                .summary_reserve(&wait.journal, &state, &wait.prepared, worst)
                .is_ok()
        });
        if !reserved {
            return self.summary_done(*wait, None);
        }
        let work = Work::Fetch {
            endpoint: wait.prepared["endpoint"]
                .as_str()
                .unwrap_or_default()
                .into(),
            gzip: false,
        };
        Ok(self.park(Waiting::SummaryFetch(wait, Box::new(reading)), work))
    }

    /// The summary's response ended: read, or refused by its status or type.
    fn summary_fetched(
        &mut self,
        wait: SummaryWait,
        reading: super::code::Reading,
        status: u16,
        content_type: Option<String>,
    ) -> Result<Progress> {
        let read = if !(200..300).contains(&status) {
            Err(AttemptError::Http(status))
        } else if !attempt::event_stream(content_type.as_deref()) {
            Err(AttemptError::Protocol)
        } else {
            reading.finish()
        };
        let reply = summary_reply(&wait.prepared, read);
        self.summary_done(wait, Some(reply))
    }

    /// The summary request that was sent did not finish (it may have run).
    fn summary_failed(&mut self, wait: SummaryWait, error: AttemptError) -> Result<Progress> {
        let reply = summary_reply(&wait.prepared, Err(error));
        self.summary_done(wait, Some(reply))
    }

    /// Where a summary request ended: the reply of one that was sent (None: nothing was)
    /// recorded as the native host records it, its usage reported once and (under a
    /// budget) what it cost, then the compaction made with its text or, failing that,
    /// the digest, and the loop goes on.
    fn summary_done(&mut self, wait: SummaryWait, reply: Option<Value>) -> Result<Progress> {
        let SummaryWait {
            need,
            joined,
            journal,
            ..
        } = wait;
        // A summary is waited on only for a compaction that takes one (`summary_plan`).
        let room = match &need.compact.replacement {
            CompactReplacement::Summary { dropped, .. } => Some(dropped.room()),
            CompactReplacement::Ready(_) => None,
        };
        let summary = reply.and_then(|reply| {
            self.store.summary_record(&journal, &reply);
            if let Some((input, output)) = driver::summary_usage(&reply) {
                self.emit(Event::Usage { input, output });
                let counted = driver::Counted::Summary(&need.compact.command);
                if let Some(cost) = driver::Env::counted(&*self.facts, &self.store, counted) {
                    self.emit(Event::Cost {
                        usd: cost.usd,
                        turn: cost.turn,
                        total: cost.total,
                        billing: &cost.billing,
                    });
                }
            }
            room.and_then(|room| driver::summary_text(&reply, room))
        });
        let next = self.summarized(need, joined, summary);
        self.resume_loop(next)
    }

    /// Hands the driver the summary (None: the digest stands in): it compacts, and a
    /// queued prompt starting after it commits (`started`).
    fn summarized(
        &mut self,
        need: Box<SummaryNeed>,
        joined: Joined,
        summary: Option<String>,
    ) -> Result<Need> {
        let next = self
            .driver
            .deliver(&mut self.store, Answer::Summary { need, summary });
        self.started(next, joined)
    }

    // ---- tools -------------------------------------------------------------------------

    /// A workspace tool: the file tools run here, in the store; `bash` goes to the
    /// session's runner.
    fn run(&mut self, need: Box<RunCall>) -> Result<Option<Progress>> {
        let process = need.call.name == "bash";
        let helper = match &need.existing {
            // A recorded attempt keeps the runner that labelled it.
            Some(attempt) => runner_of(&attempt.implementation)
                .ok_or("this step's attempt names a runner this host does not know")?,
            None if process => self
                .runner
                .ok_or("this session's runner is not connected; set one before continuing")?,
            None => host_helper(),
        };
        // As a native host refuses to run unisolated when isolation is required: the
        // app's runner (or a remote host without a sandbox) isolates nothing.
        if process
            && need.existing.is_none()
            && need.config.isolation == driver::Isolation::Required
            && helper == host_helper()
        {
            return Err(
                "isolation is required for this session, but its runner does not isolate \
                 commands; use a remote runner with a sandbox (`runner: remote`), or set \
                 `isolation: auto` to run them without one"
                    .into(),
            );
        }
        let grant = match (process, need.config.runner) {
            (false, _) => "spindle-embed-files",
            (true, Runner::Remote) => "spindle-embed-runner-remote",
            (true, _) => "spindle-embed-runner-app",
        };
        let attempt = need.existing.clone().unwrap_or(Attempt {
            id: format!("a:{}", need.id),
            effect: need.id.clone(),
            owner_epoch: self.store.epoch(),
            implementation: crate::turn::runner_label(&helper),
            grant_reference: grant.into(),
        });
        let (revision, _) = self.head()?;
        let request = DispatchRequest {
            scope: SCOPE.into(),
            owner_epoch: self.store.epoch(),
            expected_revision: revision,
            intent_revision: need.intent_revision,
            intent: need.intent.clone(),
            attempt,
        };
        if !process {
            let outcome = self.store.dispatch_file_workspace(
                &request,
                &self.queue.interrupt,
                &helper,
                |_| Ok(()),
            );
            // As the native host does after every workspace tool.
            self.emit(Event::OutputEnd);
            self.deliver_ran(need, request, helper, outcome)?;
            return Ok(None);
        }
        match self
            .store
            .reserve_runner_call(&request, &self.queue.interrupt, &helper)
        {
            Ok(RunnerReservation::Settled(outcome)) => {
                self.emit(Event::OutputEnd);
                self.deliver_ran(need, request, helper, Ok(outcome))?;
                Ok(None)
            }
            Ok(RunnerReservation::Reserved(call)) => {
                if helper == host_helper() && !self.told_unisolated {
                    self.told_unisolated = true;
                    self.emit(Event::Unisolated {
                        reason: "commands in this session run by the app, which Spindle does \
                                 not isolate",
                    });
                }
                let (files, tree) = {
                    let mut view = crate::view::ReadView::from_store(&self.store);
                    let files = view.files(&call.root).map_err(store_error)?;
                    (files, view.tree(&call.root).map_err(store_error)?)
                };
                let files = files
                    .into_iter()
                    .map(|file| {
                        (
                            file.entry.path,
                            file.size,
                            file.entry.executable,
                            file.entry.object,
                        )
                    })
                    .collect();
                let work = Work::Run {
                    runner: need.config.runner.as_str(),
                    command: call.command,
                    timeout: call.timeout,
                    network: need.config.network,
                    files,
                    links: tree
                        .links
                        .into_iter()
                        .map(|link| (link.path, link.target))
                        .collect(),
                    directories: tree.directories,
                };
                Ok(Some(self.park(
                    Waiting::Run(Box::new(RunWait {
                        need,
                        request,
                        helper,
                        code: None,
                        stopping: false,
                    })),
                    work,
                )))
            }
            Err(error) => {
                self.deliver_ran(need, request, helper, Err(error))?;
                Ok(None)
            }
        }
    }

    fn deliver_ran(
        &mut self,
        need: Box<RunCall>,
        request: DispatchRequest,
        helper: [u8; 32],
        outcome: crate::Result<DispatchOutcome>,
    ) -> Result<()> {
        self.driver
            .deliver(
                &mut self.store,
                Answer::Ran {
                    need,
                    ran: Box::new(ToolRan {
                        request,
                        helper,
                        outcome,
                    }),
                },
            )
            .map(|_| ())
    }

    fn ran(
        &mut self,
        need: Box<RunCall>,
        request: DispatchRequest,
        helper: [u8; 32],
        result: crate::Result<RunnerResult>,
    ) -> Result<Progress> {
        let outcome =
            result.and_then(|result| self.store.record_runner_result(&request, &helper, result));
        self.emit(Event::OutputEnd);
        self.deliver_ran(need, request, helper, outcome)?;
        self.advance(None)
    }

    /// One file of the workspace a runner call runs over, by its object digest.
    pub fn runner_file(&mut self, work: u64, object: &str) -> Result<Vec<u8>> {
        let Some((id, Waiting::Run(run))) = &self.waiting else {
            return Err("no command is waiting to run in this session".into());
        };
        if *id != work {
            return Err("that command is no longer waited for".into());
        }
        self.store
            .runner_file(&run.request, object)
            .map_err(store_error)
    }

    /// An app tool call: reserved first, then asked (the `app_tool` event), its answer
    /// recorded once. A reserved call is asked again (`again`), never re-run blindly.
    fn app(&mut self, need: Box<driver::AppNeed>) -> Result<Option<Progress>> {
        match self.driver.reserve_app(&mut self.store, &need) {
            Ok(AppReservation::Settled(outcome)) => {
                self.deliver_app(need, Ok(outcome), None)?;
                Ok(None)
            }
            Ok(AppReservation::Reserved { call, again }) => {
                let timeout_s = need.app.timeout.as_secs();
                self.events.push(json!({
                    "type": "app_tool",
                    "call": need.call_id,
                    "tool_use_id": call.id,
                    "name": call.name,
                    "input": call.input,
                    "again": again,
                    "rerun": if need.app.rerun { "safe" } else { "no" },
                    "timeout_s": timeout_s,
                }));
                let work = Work::App {
                    call: need.call_id.clone(),
                    timeout_s,
                };
                Ok(Some(self.park(Waiting::App { need }, work)))
            }
            Err(error) => {
                self.deliver_app(need, Err(error), None)?;
                Ok(None)
            }
        }
    }

    fn deliver_app(
        &mut self,
        need: Box<driver::AppNeed>,
        outcome: crate::Result<DispatchOutcome>,
        waiting: Option<String>,
    ) -> Result<()> {
        self.driver
            .deliver(
                &mut self.store,
                Answer::App {
                    need,
                    outcome,
                    waiting,
                },
            )
            .map(|_| ())
    }

    fn app_answered(&mut self, need: Box<driver::AppNeed>, answer: AppAnswer) -> Result<Progress> {
        let outcome_name = match &answer {
            AppAnswer::Result { failed: false, .. } => "answered",
            AppAnswer::Result { failed: true, .. } => "failed",
            AppAnswer::Unknown(_) => "unknown",
            AppAnswer::NoAnswer => "no_answer",
            _ => "stopped",
        };
        let outcome = self.driver.record_app(&mut self.store, &need, answer);
        self.events
            .push(json!({"type": "app_tool_done", "call": need.call_id, "outcome": outcome_name}));
        self.deliver_app(need, outcome, None)?;
        self.advance(None)
    }

    /// The app call this session (or one of its tasks) waits on: the `call` of its
    /// `app_tool` event (a task's carry `tasks/<task>/` before it).
    pub fn waiting_app_call(&self) -> Option<String> {
        match &self.waiting {
            Some((_, Waiting::App { need })) => Some(need.call_id.clone()),
            _ => None,
        }
    }

    // ---- tasks --------------------------------------------------------------------------

    /// A step's task calls: each reserved, then run as a child session over the
    /// step's workspace; their answers are recorded in call order once all end.
    fn tasks(&mut self, needs: Vec<driver::AppNeed>) -> Result<Progress> {
        let base_revision = needs
            .first()
            .ok_or("empty task batch")?
            .request
            .intent_revision;
        let base = self.tree_at(base_revision)?;
        let settings = self.settings()?;
        // Tasks at once, those in the background too (as a native host's slots count
        // them): one reply asking for dozens otherwise started them all together.
        let most = settings.task_policy.max_running.max(1);
        let mut begun = 0;
        let mut calls = Vec::with_capacity(needs.len());
        for need in needs {
            let reservation = self
                .driver
                .reserve_app(&mut self.store, &need)
                .map_err(store_error)?;
            let reserved = matches!(reservation, AppReservation::Reserved { .. });
            let mut call = TaskCall {
                need,
                reservation: Some(reservation),
                waits: false,
                child: None,
                result: None,
            };
            // A call its task cannot run for (its policy, model or effort), begun or
            // not: answered so, a failed result the model reads, and its turn goes on.
            // Left waiting, the call would meet the same refusal on every continue. One
            // answered already keeps its answer, and nothing of it starts here either.
            if let Some(why) = self.task_refusal(&call.need.call.input, &settings) {
                if reserved {
                    call.result = Some(Ok(task_tool::refused(&why)));
                }
                calls.push(call);
                continue;
            }
            // In the background: registered, started beside this session, and answered
            // at once; its own answer is read to this session once it ends. With every
            // place taken, it is answered that it did not start (the model starts it
            // again later), not kept waiting behind tasks that may run for hours.
            // (One begun before, whose run is recorded, goes on as it was.)
            if call.need.call.input["background"] == true
                && reserved
                && self.background.len() + begun >= most
                && self.task_run(&call.need.id).is_err()
            {
                call.result = Some(Ok(task_tool::refused(&format!(
                    "{most} tasks already run at once (this session's tasks.max_running), so this one was not started: start it again once one of them has answered"
                ))));
                calls.push(call);
                continue;
            }
            if call.need.call.input["background"] == true {
                let started = self
                    .register_task_run(
                        &call.need.id,
                        &call.need.call.input,
                        base_revision,
                        true,
                        Some(call.need.id.clone()),
                    )
                    .and_then(|revision| {
                        let record = self.task_run(&call.need.id)?;
                        let running = self.background.iter().any(|task| task.run == call.need.id);
                        if record.state == "finished" || running {
                            return Ok(());
                        }
                        if record.state == "stopped" {
                            self.store.resume_task(&call.need.id).map_err(store_error)?;
                        }
                        self.start_background(
                            &call.need.id,
                            &call.need.call.input,
                            revision,
                            &settings,
                        )
                    });
                let label = format!("{}#{}", self.label, task_key(&call.need.id));
                call.result = Some(started.and_then(|()| {
                    AppAnswer::from_json(&json!({"content": format!(
                        "Task {label} started in the background; its answer will arrive as a queued update"
                    )}))
                    .map_err(|error| error.to_string())
                }));
                calls.push(call);
                continue;
            }
            // Started now while there is a place; otherwise it waits for one.
            if matches!(call.reservation, Some(AppReservation::Reserved { .. })) {
                if self.background.len() + begun >= most {
                    call.waits = true;
                } else {
                    begun += 1;
                    match self.start_child(&call.need.id, &call.need.call.input, &settings) {
                        Ok(child) => call.child = Some(Box::new(child)),
                        Err(why) => call.result = Some(Err(why)),
                    }
                }
            }
            calls.push(call);
        }
        let mut batch = Batch { base, calls };
        let mut works = Vec::new();
        let Batch { base, calls } = &mut batch;
        for call in calls.iter_mut() {
            works.extend(self.run_child(call, base));
        }
        works.extend(self.start_waiting(&mut batch)?);
        // Every call ended: answered now. Otherwise the batch waits, for its tasks' work
        // or (a call waiting for a place the session's background tasks hold) for one of
        // those to end (`background_moved`).
        if batch
            .calls
            .iter()
            .all(|call| call.child.is_none() && !call.waits)
        {
            return self.tasks_done(batch);
        }
        self.next_work += 1;
        self.waiting = Some((self.next_work, Waiting::Tasks(Box::new(batch))));
        Ok(Progress::Waiting(works))
    }

    /// Runs a task call's child (just started) to its first wait: the work it needs; or,
    /// ended at once, its answer, the child let go of (as `after_child` lets one go).
    fn run_child(&mut self, call: &mut TaskCall, base: &Tree) -> Vec<(String, u64, Work)> {
        let Some(child) = &mut call.child else {
            return vec![];
        };
        let input = &call.need.call.input;
        let progress = child.run_task(input, base, || self.files_of(base));
        let result = match progress {
            Ok(Progress::Waiting(more)) => return more,
            Ok(_) => {
                child.finish();
                child.task_answer(input, base)
            }
            Err(why) => {
                child.finish();
                Err(why)
            }
        };
        let mut child = call.child.take().expect("run above");
        self.cancelled.extend(child.take_cancelled());
        call.result = Some(result);
        vec![]
    }

    /// Starts the calls of `batch` that wait for a place (`TaskCall::waits`) as places
    /// free, in order; one that ends at once frees its place for the next. The work the
    /// started ones need.
    fn start_waiting(&mut self, batch: &mut Batch) -> Result<Vec<(String, u64, Work)>> {
        if !batch.calls.iter().any(|call| call.waits) {
            return Ok(vec![]);
        }
        let settings = self.settings()?;
        let most = settings.task_policy.max_running.max(1);
        let mut works = Vec::new();
        let Batch { base, calls } = batch;
        loop {
            let running =
                self.background.len() + calls.iter().filter(|call| call.child.is_some()).count();
            if running >= most {
                break;
            }
            let Some(call) = calls.iter_mut().find(|call| call.waits) else {
                break;
            };
            call.waits = false;
            match self.start_child(&call.need.id, &call.need.call.input, &settings) {
                Ok(child) => call.child = Some(Box::new(child)),
                Err(why) => {
                    call.result = Some(Err(why));
                    continue;
                }
            }
            works.extend(self.run_child(call, base));
        }
        Ok(works)
    }

    /// Under a budget, once per open (and again when a budget is set where there was
    /// none): the spend its task sessions kept (nested ones too) joins its tree's pool,
    /// as a native host counts every task directory, so tasks that ended before the
    /// session last closed still count. Tasks running here in the background are
    /// counted as they are (`count_background`), not from their stores. One whose
    /// spend cannot be read refuses (a budget must not take it for none).
    fn count_tasks(&mut self) -> Result<()> {
        if self.tasks_counted || lock(&self.facts.budget).is_none() {
            return Ok(());
        }
        let open: Vec<&str> = self
            .background
            .iter()
            .map(|task| task.child.label())
            .collect();
        // A task whose store was removed counts in this session's own spend.
        let dropped = self.dropped_keys()?;
        count_kept_tasks(
            self.storage.as_ref(),
            &self.label,
            &open,
            &dropped,
            &self.facts,
        )?;
        self.tasks_counted = true;
        Ok(())
    }

    /// Opens (or creates) task `id`'s session; its first turn (`run_task`) reads the
    /// base's files then.
    fn start_child(&mut self, id: &str, input: &Value, settings: &Settings) -> Result<Host> {
        if self.facts.depth >= settings.task_policy.max_depth {
            return Err("this session reached its configured task depth limit".into());
        }
        if let Some(why) =
            task_tool::model_refusal(&settings.task_policy.models, &settings.model, input)
        {
            return Err(why);
        }
        let key = task_key(id);
        // A task whose store was removed cannot go on, nor start over in its place.
        if self.dropped_keys()?.contains(&key) {
            return Err(format!(
                "task {key}'s working copy was removed to free space (its answer stays in \
                 this thread); it cannot go on: start a new task"
            ));
        }
        let storage = self.storage.child(&key);
        // Whether the task had a store before this start: one made here and cut short
        // goes again; one from before is never removed for a start that fails.
        let existed = self.storage.tasks().contains(&key);
        // As a native host checks a task directory before it runs again: the input
        // that created it must be this one.
        let identity = task_tool::identity(input);
        let kept = storage.sidecar(TASK_SIDECAR);
        if let Some(kept) = &kept {
            let kept: Value = serde_json::from_slice(kept).map_err(|_| {
                "cannot verify task identity (its task.json is not JSON); restore its original \
                 record or use a new task id"
                    .to_string()
            })?;
            if kept != identity {
                return Err(
                    "task was started with another prompt, model, effort or files policy; \
                     use a new task id"
                        .into(),
                );
            }
        }
        // Counted while its store is closed (a background task left running opens here
        // before this session's turn begins).
        self.count_tasks()?;
        let depth = self.facts.depth + 1;
        let parent = Some((self.events.clone(), key.clone()));
        let catalog = self.facts.catalog.clone();
        let mut child = match Host::open_at(storage, catalog.clone(), depth, parent.clone()) {
            Ok(child) => child,
            Err(_) => {
                let mut settings = settings.clone();
                let model = input["model"]
                    .as_str()
                    .or(input["settings"]["model"].as_str())
                    .filter(|model| !model.trim().is_empty());
                if let Some(model) = model {
                    settings.model = catalog.route(&settings.provider, Some(model))?.model;
                }
                if let Some(effort) = input["effort"]
                    .as_str()
                    .or(input["settings"]["effort"].as_str())
                {
                    settings.effort = driver::Effort::parse(effort).ok_or("invalid task effort")?;
                }
                settings.self_edit = false;
                // A making cut short (storage ran out) leaves no half-made store behind
                // to be found later: what it got as far as goes.
                match Host::create_at(
                    self.storage.child(&key),
                    settings,
                    vec![],
                    catalog,
                    depth,
                    parent,
                ) {
                    Ok(child) => child,
                    Err(why) => {
                        if !existed {
                            let _ = self.storage.remove_task(&key);
                        }
                        return Err(why);
                    }
                }
            }
        };
        if kept.is_none() {
            let bytes = serde_json::to_vec(&identity).map_err(|e| e.to_string())?;
            if let Err(error) = child.storage.keep_sidecar(TASK_SIDECAR, &bytes) {
                drop(child);
                if !existed {
                    let _ = self.storage.remove_task(&key);
                }
                return Err(match error.is_disk_full() {
                    true => format!(
                        "the disk is full (ENOSPC), so task {key} could not start; nothing of it \
                         was kept: free some space, then start it again"
                    ),
                    false => store_error(error),
                });
            }
        }
        child.runner = self.runner;
        // Its spend counts against this session's budget, with this session's own and
        // its other tasks': the pool has this session's spend before the task starts.
        if lock(&self.facts.budget).is_some() {
            self.facts.spent(&self.store, false)?;
        }
        *lock(&child.facts.pool) = lock(&self.facts.pool).clone();
        child.set_label(format!("{}#{key}", self.label));
        // Its budget is this session's (narrowed by its input's), whatever its own
        // store kept from an earlier run, as a native host leases it before each run.
        let lease = match (settings.max_usd, input["settings"]["max_usd"].as_f64()) {
            (Some(max), Some(narrower)) => Some(max.min(narrower)),
            (max, narrower) => max.or(narrower),
        };
        let mut kept = child.settings()?;
        if kept.max_usd != lease {
            kept.max_usd = lease;
            child.set_settings(kept)?;
        }
        // Its own background tasks left running go on with it.
        child.resume_background();
        self.events
            .push(json!({"type": "nested", "label": format!("task {key}: started")}));
        Ok(child)
    }

    /// Starts (or resumes) a task session's turn: its first prompt over the base
    /// workspace (`base`, its files' bytes read by `files` only then, from the parent's
    /// store), or the turn it left unfinished.
    fn run_task(
        &mut self,
        input: &Value,
        base: &Tree,
        files: impl FnOnce() -> Result<Vec<File>>,
    ) -> Result<Progress> {
        if self.store.snapshot().map_err(store_error)?.revision == 0 {
            let prompt = input["prompt"].as_str().unwrap_or_default().to_string();
            // Also a task created before a crash, its first turn never committed: it
            // starts from the base all the same.
            self.initial_files = None;
            let files = files()?;
            self.begin("prompt")?;
            return self
                .start_turn(
                    &prompt,
                    Start::Import(files, base.links.clone(), base.directories.clone()),
                )
                .and_then(|need| {
                    self.driver.begin_run();
                    self.advance(Some(need))
                });
        }
        if matches!(self.head()?.1.control().phase(), Phase::Stopped(_)) {
            self.begin("continue")?;
            return Ok(Progress::Done);
        }
        self.resume(false)
    }

    /// Runs the task `task` (an id the app chooses; the same id finds the same task)
    /// from this session's files at its head to the end of its turn. Its files stay
    /// in its own session; the answer is `take_started`.
    pub fn start_task(&mut self, task: &str, input: &Value) -> Result<Progress> {
        if let Some(reason) = task_tool::refusal(input) {
            return Err(reason);
        }
        self.ensure_idle()?;
        self.begin("task")?;
        let settings = self.settings()?;
        if let Some(why) = self.task_refusal(input, &settings) {
            return Err(why);
        }
        let head = self.store.snapshot().map_err(store_error)?.revision;
        let key = format!("app:{task}");
        let revision = self.register_app_task(&key, input, head)?;
        let base = self.tree_at(revision)?;
        let mut child = match self.start_child(&key, input, &settings) {
            Ok(child) => child,
            Err(why) => {
                // Never began: its row ends stopped, saying why, so it is not listed as
                // running (nothing of it is kept; started again, it begins afresh).
                let said = crate::turn::stopped_why(&why);
                let identity = task_tool::identity(input).to_string().into_bytes();
                let _ = self.store.finish_task_run(
                    &key,
                    &identity,
                    TaskEnd::Stopped(Some(said.as_bytes())),
                );
                return Err(why);
            }
        };
        let progress = child.run_task(input, &base, || self.files_of(&base));
        let label = format!("{}#{}", self.label, task_key(&key));
        let started = Started {
            run: key,
            child: Box::new(child),
            input: input.clone(),
            base,
        };
        self.next_work += 1;
        self.waiting = Some((self.next_work, Waiting::Started(Box::new(started))));
        self.after_child(&label, progress)
    }

    /// Background tasks this session left running (its app closed, or stopped,
    /// meanwhile) go on where they are, as a native host restarts them when a session
    /// opens; their work goes out with `take_works`. One that cannot is said, and the
    /// rest go on.
    pub fn resume_background(&mut self) {
        let runs = match self.store.task_runs() {
            Ok(runs) => runs,
            Err(error) => {
                return self.events.push(json!({"type": "nested",
                "label": format!("background tasks could not be read ({error:?})")}));
            }
        };
        // Under a budget, what its tasks kept spent is counted first: if a store cannot be
        // read, they are left running (said), never stopped for that, and taken up by the
        // next turn that can read it.
        let resumable = runs.iter().any(|run| {
            run.queued
                && run.state == "running"
                && !self.background.iter().any(|task| task.run == run.task)
        });
        if resumable && let Err(why) = self.settings().and_then(|_| self.count_tasks()) {
            return self.events.push(json!({"type": "nested",
                "label": format!("background tasks not resumed yet: {why}")}));
        }
        for run in runs {
            if !run.queued
                || run.state != "running"
                || self.background.iter().any(|task| task.run == run.task)
            {
                continue;
            }
            let resumed = serde_json::from_slice::<Value>(&run.input)
                .map_err(|_| "its retained input is not JSON".to_string())
                .and_then(|input| {
                    let settings = self.settings()?;
                    self.start_background(&run.task, &input, run.revision, &settings)
                });
            if let Err(why) = resumed {
                // Kept stopped, saying why (start_background did, or here for unreadable
                // input).
                let said = crate::turn::stopped_why(&why);
                let _ = self.store.finish_task_run(
                    &run.task,
                    &run.input,
                    TaskEnd::Stopped(Some(said.as_bytes())),
                );
                let key = task_key(&run.task);
                self.events.push(json!({"type": "nested",
                    "label": format!("task {key}: not resumed in the background ({why})")}));
            }
        }
    }

    /// Work background tasks need (the app does it as any other), this session's and
    /// its running tasks' own background tasks' too.
    pub fn take_works(&mut self) -> Vec<(String, u64, Work)> {
        let mut works = std::mem::take(&mut self.works);
        for task in &mut self.background {
            works.extend(task.child.take_works());
        }
        match &mut self.waiting {
            Some((_, Waiting::Tasks(batch))) => {
                for call in &mut batch.calls {
                    if let Some(child) = &mut call.child {
                        works.extend(child.take_works());
                    }
                }
            }
            Some((_, Waiting::Started(started))) => works.extend(started.child.take_works()),
            _ => {}
        }
        works
    }

    /// After a background task ended: a turn parked for its background tasks goes on
    /// (the driver reads the task's report, or parks it again while others run).
    fn background_moved(&mut self) -> Result<Progress> {
        if matches!(self.waiting, Some((_, Waiting::Background))) {
            self.waiting = None;
            return self.advance(None);
        }
        // A batch whose calls wait for a place: the ended task's goes to the next.
        if let Some((_, Waiting::Tasks(batch))) = &self.waiting
            && batch.calls.iter().any(|call| call.waits)
        {
            let Some((id, Waiting::Tasks(mut batch))) = self.waiting.take() else {
                unreachable!("matched above");
            };
            let works = match self.start_waiting(&mut batch) {
                Ok(works) => works,
                Err(why) => {
                    self.waiting = Some((id, Waiting::Tasks(batch)));
                    return Err(why);
                }
            };
            if batch
                .calls
                .iter()
                .all(|call| call.child.is_none() && !call.waits)
            {
                return self.tasks_done(*batch);
            }
            self.waiting = Some((id, Waiting::Tasks(batch)));
            return Ok(Progress::Waiting(works));
        }
        Ok(Progress::Waiting(vec![]))
    }

    /// What refuses task `input` here before anything is kept for it: the depth limit,
    /// the tasks' model policy, a model its provider does not have, an unknown effort.
    fn task_refusal(&self, input: &Value, settings: &Settings) -> Option<String> {
        if self.facts.depth >= settings.task_policy.max_depth {
            return Some("this session reached its configured task depth limit".into());
        }
        if let Some(why) =
            task_tool::model_refusal(&settings.task_policy.models, &settings.model, input)
        {
            return Some(why);
        }
        // Its model and effort as its first request would ask them (`start_child`).
        crate::shape::task_effort_refusal(settings, input, |model| {
            self.facts.catalog.route(&settings.provider, Some(model))
        })
    }

    /// Starts task `run` (registered, `queued`) in the background over the workspace
    /// at `revision`; the work its first steps need goes out with `take_works`. A task
    /// that ends at once is kept ended; one that cannot start, stopped saying why (the
    /// error says it too; starting it again tries again).
    fn start_background(
        &mut self,
        run: &str,
        input: &Value,
        revision: u64,
        settings: &Settings,
    ) -> Result<()> {
        let started = self
            .tree_at(revision)
            .and_then(|base| Ok((self.start_child(run, input, settings)?, base)));
        let (mut child, base) = match started {
            Ok(started) => started,
            Err(why) => {
                // Kept stopped, not running with nothing behind it.
                let identity = task_tool::identity(input).to_string();
                let said = crate::turn::stopped_why(&why);
                let _ = self.store.finish_task_run(
                    run,
                    identity.as_bytes(),
                    TaskEnd::Stopped(Some(said.as_bytes())),
                );
                return Err(why);
            }
        };
        let progress = child.run_task(input, &base, || self.files_of(&base));
        let task = Background {
            run: run.to_string(),
            input: input.clone(),
            base,
            child: Box::new(child),
        };
        match progress {
            Ok(Progress::Waiting(works)) => {
                self.works.extend(works);
                self.background.push(task);
            }
            ended => self.background_ended(task, Ended::of(ended)),
        }
        Ok(())
    }

    /// A background task ended (`ended`): its answer, or that it stopped without one
    /// (saying why, when it could not go on), kept in its row.
    fn background_ended(&mut self, mut task: Background, ended: Ended) {
        task.child.finish();
        self.cancelled.extend(task.child.take_cancelled());
        let ended = match ended {
            Ended::Done => match task.child.task_answer(&task.input, &task.base) {
                Ok(AppAnswer::Result {
                    content, failed, ..
                }) => Ok(Some(
                    json!({"content": content, "failed": failed}).to_string(),
                )),
                Ok(_) => Ok(None),
                Err(why) => Err(why),
            },
            Ended::Stopped => Ok(None),
            Ended::Failed(why) => Err(why),
        };
        let why = ended
            .as_ref()
            .err()
            .map(|why| crate::turn::stopped_why(why));
        let end = match (&ended, &why) {
            (Ok(Some(answer)), _) => TaskEnd::Answered(answer.as_bytes()),
            (_, why) => TaskEnd::Stopped(why.as_deref().map(str::as_bytes)),
        };
        let identity = task_tool::identity(&task.input).to_string();
        let kept = self
            .store
            .finish_task_run(&task.run, identity.as_bytes(), end);
        let key = task_key(&task.run);
        let said = match (&kept, &ended) {
            (Err(error), _) => format!("task {key}: its end could not be kept ({error:?})"),
            (Ok(()), Err(why)) => format!("task {key}: could not go on in the background ({why})"),
            (Ok(()), Ok(Some(_))) => format!("task {key}: finished in the background"),
            (Ok(()), Ok(None)) => format!("task {key}: stopped in the background"),
        };
        self.events.push(json!({"type": "nested", "label": said}));
        // Its files are offered now (one finishing mid-turn is reported at the turn's
        // end, before the next prompt would offer them): once its host has let its
        // store go, which the offer reads.
        let answered = matches!((&kept, &ended), (Ok(()), Ok(Some(_))));
        drop(task);
        if answered && let Err(why) = self.offer_task_files() {
            self.events.push(json!({"type": "nested",
                "label": format!("task {key}: its files could not be offered ({why})")}));
        }
    }

    /// Starts the app's task `task` in the background (`task_start` with `report:
    /// queue`): `{task, queued}` at once (its work goes out with `take_works`). Its
    /// answer is read to this session at its next request (`tasks` and `task_wait`
    /// tell it meanwhile).
    pub fn queue_task(&mut self, task: &str, input: &Value) -> Result<Value> {
        if let Some(reason) = task_tool::refusal(input) {
            return Err(reason);
        }
        let settings = self.settings()?;
        if let Some(why) = self.task_refusal(input, &settings) {
            return Err(why);
        }
        let head = self.store.snapshot().map_err(store_error)?.revision;
        let key = format!("app:{task}");
        let revision = self.register_task_run(&key, input, head, true, None)?;
        let label = format!("{}#{}", self.label, task_key(&key));
        if !self.background.iter().any(|task| task.child.label == label) {
            match self.task_run(&key)?.state.as_str() {
                "finished" => {}
                "stopped" => {
                    self.store.resume_task(&key).map_err(store_error)?;
                    self.start_background(&key, input, revision, &settings)?;
                }
                _ => self.start_background(&key, input, revision, &settings)?,
            }
        }
        Ok(json!({"task": label, "queued": true}))
    }

    fn task_run(&self, key: &str) -> Result<crate::meta::TaskRun> {
        self.store
            .task_runs()
            .map_err(store_error)?
            .into_iter()
            .find(|run| run.task == key)
            .ok_or_else(|| "no such task".to_string())
    }

    /// The tasks this session started: `{tasks: [{task, state, queued, answer,
    /// pending, delivered, prompt, store, bytes, dropped, orphan}]}` (`pending`: its
    /// session runs here in the background now; `delivered`: its answer was read to this
    /// session; `prompt`: the first line of what it was asked, at most 80 characters, to
    /// name it by; `store`: its store is kept here, its directory taking `bytes` (its own
    /// tasks' included), null without one; `dropped`: its store was removed to free space
    /// (`drop_task`'s record); `orphan`: no row of this session names it: a task
    /// directory a task call that waited for its answer left, or one an earlier first
    /// request left before a retry started it over, `finished` unless this session's turn
    /// may still need it, `running` then).
    pub fn task_list(&mut self) -> Result<Value> {
        let runs = self.store.task_runs().map_err(store_error)?;
        let dropped = self.dropped()?;
        let kept = self.storage.tasks();
        let mut tasks: Vec<Value> = runs.iter().map(|run| self.task_json(run)).collect();
        let mut named: Vec<String> = runs.iter().map(|run| task_key(&run.task)).collect();
        // Directories no row names, then removed tasks no row names.
        let mut settled = None;
        for key in &kept {
            if named.contains(key) {
                continue;
            }
            let finished = match settled {
                Some(settled) => settled,
                None => *settled.insert(self.settled()?),
            };
            let child = self.storage.child(key);
            // Remains only once nothing may still need it: a task a turn waits for has no
            // row and may hold no turn yet either.
            let remains = finished && never_began(child.as_ref());
            let prompt = child
                .sidecar(TASK_SIDECAR)
                .map(|identity| first_line(&identity))
                .unwrap_or_else(|| {
                    if remains {
                        NEVER_BEGAN.to_string()
                    } else {
                        String::new()
                    }
                });
            let mut orphan = orphan_json(
                &self.label,
                key,
                if finished || remains {
                    "finished"
                } else {
                    "running"
                },
                prompt,
            );
            if remains {
                orphan["remains"] = json!(true);
            }
            tasks.push(orphan);
            named.push(key.clone());
        }
        for record in &dropped {
            let Some(key) = record["key"]
                .as_str()
                .filter(|key| !named.iter().any(|named| named == key))
            else {
                continue;
            };
            let prompt = record["prompt"].as_str().unwrap_or_default().to_string();
            tasks.push(orphan_json(&self.label, key, "finished", prompt));
        }
        for task in &mut tasks {
            let key = task["task"]
                .as_str()
                .and_then(|label| label.rsplit('#').next())
                .unwrap_or_default()
                .to_string();
            let here = kept.contains(&key);
            task["store"] = json!(here);
            task["bytes"] = json!(here.then(|| self.storage.child(&key).size()));
            task["dropped"] = dropped
                .iter()
                .find(|record| record["key"] == key.as_str())
                .cloned()
                .unwrap_or(Value::Null);
        }
        Ok(json!({ "tasks": tasks }))
    }

    /// Whether nothing of this session may still need a task's store: no operation
    /// runs, and its head waits on no call (a task call a crash cut short goes on from
    /// its task's store).
    fn settled(&mut self) -> Result<bool> {
        if self.running.is_some() {
            return Ok(false);
        }
        let snapshot = self.store.snapshot().map_err(store_error)?;
        if snapshot.revision == 0 {
            return Ok(true);
        }
        let state = crate::turn::restored(&snapshot.continuation).map_err(turn_error)?;
        Ok(state.pending_effects().map_err(turn_error)?.is_empty())
    }

    /// The tasks whose stores were removed (`drop_task`), as this session's ledger
    /// records them (`{key, task, prompt, bytes, at}`).
    fn dropped(&self) -> Result<Vec<Value>> {
        let Some(bytes) = self.store.metadata("usage").map_err(store_error)? else {
            return Ok(vec![]);
        };
        // Only a ledger that names one is read whole.
        if !bytes.windows(10).any(|window| window == b"\"dropped\":") {
            return Ok(vec![]);
        }
        let mut ledger: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        Ok(match ledger["dropped"].take() {
            Value::Array(records) => records,
            _ => vec![],
        })
    }

    /// The keys of the tasks whose stores were removed.
    fn dropped_keys(&self) -> Result<Vec<String>> {
        Ok(self
            .dropped()?
            .iter()
            .filter_map(|record| record["key"].as_str().map(String::from))
            .collect())
    }

    /// Task `task` of this session (the app's name, a label `tasks` gave, its registered
    /// key, or the key of a task directory no row names) once nothing runs it or may still
    /// need it: its directory's key, and its row.
    fn finished_task(
        &mut self,
        task: &str,
    ) -> std::result::Result<(String, Option<TaskRun>), Fault> {
        if let Some(running) = self.running {
            return Err(busy(format!(
                "a {running} is running in this session; wait for it or stop it"
            )));
        }
        let runs = self
            .store
            .task_runs()
            .map_err(|error| failed(store_error(error)))?;
        let wanted = task.rsplit('#').next().unwrap_or(task);
        let run = runs.into_iter().find(|run| {
            run.task == format!("app:{task}") || task_key(&run.task) == wanted || run.task == task
        });
        let key = match &run {
            Some(run) => task_key(&run.task),
            None if wanted.len() == 20
                && wanted
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
            {
                wanted.to_string()
            }
            None => return Err(not_found(format!("no task `{task}` in this session"))),
        };
        let label = format!("{}#{key}", self.label);
        if self.background.iter().any(|task| task.child.label == label) {
            return Err(busy(format!(
                "task {label} runs in the background; wait for it or stop it (`task_stop`)"
            )));
        }
        match &run {
            // A background task left running (its app closed) goes on with the session's
            // next turn; an app task's left `running` goes on when the app starts it
            // again (`task_start`). Only a finished, failed or stopped one is let go.
            Some(run) if run.state == "running" => {
                return Err(conflict(match run.queued {
                    true => format!(
                        "task {label} has not finished: it goes on when this session runs again"
                    ),
                    false => format!(
                        "task {label} has not finished: it can still go on (`task_start` with \
                         its id takes it up again)"
                    ),
                }));
            }
            None if !self.settled().map_err(failed)? => {
                return Err(conflict(format!(
                    "this session's turn has not finished and may still need task {label}: \
                     continue or rewind it first"
                )));
            }
            _ => {}
        }
        Ok((key, run))
    }

    /// Task `task`'s files as a session bundle's, its store the bundle's own (a session
    /// of its own, to read): its store's image and its own tasks', with their sidecars.
    /// Refused while it runs or this session may still need it (`finished_task`), and
    /// once its store was removed.
    pub fn task_bundle(
        &mut self,
        task: &str,
    ) -> std::result::Result<(Vec<BundleFile>, String), Fault> {
        let (key, _) = self.finished_task(task)?;
        let label = format!("{}#{key}", self.label);
        if self.dropped_keys().map_err(failed)?.contains(&key) {
            return Err(not_found(format!(
                "task {label}'s store was removed; its answer and spend stay in this session"
            )));
        }
        if !self.storage.tasks().contains(&key) {
            return Err(not_found(format!("task {label} keeps no store here")));
        }
        let place = self.storage.child(&key);
        if never_began(place.as_ref()) {
            return Err(not_found(format!(
                "task {label} is {NEVER_BEGAN} (`task_drop`)"
            )));
        }
        let mut store = place
            .open(false)
            .map_err(|error| failed(open_error(place.as_ref(), error)))?;
        let mut files = vec![BundleFile {
            path: bundle::STORE.into(),
            bytes: store.image().map_err(|error| failed(store_error(error)))?,
        }];
        for name in [SETTINGS_SIDECAR, bundle::PACK_SESSION] {
            if let Some(bytes) = place.sidecar(name) {
                files.push(BundleFile {
                    path: name.into(),
                    bytes,
                });
            }
        }
        let mut opened = vec![];
        bundle_tasks(place.as_ref(), "", &[], Some(&mut files), &mut opened).map_err(failed)?;
        let state = transfer_fingerprint(&store, &opened).map_err(failed)?;
        Ok((files, state))
    }

    /// Frees task `task`'s space for good: its store (and its own tasks') removed. Its
    /// spend is kept in this session's first, with a record of it (`{key, task, prompt,
    /// bytes, at}`, `at` by the app's clock), in one write: from then on it counts as
    /// removed whatever stops the removal (a budget counts its spend once; no export
    /// carries it; it never runs again), and what a removal cut short is finished by the
    /// next open, or by removing it again. Its answer and the files it merged stay in
    /// this session. Refused while a turn or a background task runs, and for a task this
    /// session may still need (`finished_task`). `{task, dropped}`.
    pub fn drop_task(
        &mut self,
        task: &str,
        at: Option<u64>,
        expected: Option<&str>,
    ) -> std::result::Result<Value, Fault> {
        if self.background_running() {
            return Err(busy(
                "a background task of this session is running; wait for it or stop it (`task_stop`)",
            ));
        }
        let (key, run) = self.finished_task(task)?;
        let label = format!("{}#{key}", self.label);
        let unremoved = |error: Error| {
            failed(format!(
                "task {label}'s spend is kept in this session and it counts as removed, but \
                 its files could not all be removed yet ({}); remove it again to finish",
                store_error(error)
            ))
        };
        let dropped = self.dropped().map_err(failed)?;
        if let Some(record) = dropped
            .into_iter()
            .find(|record| record["key"] == key.as_str())
        {
            self.storage.remove_task(&key).map_err(unremoved)?;
            return Ok(json!({"task": label, "dropped": record}));
        }
        if !self.storage.tasks().contains(&key) {
            return Err(not_found(format!("task {label} keeps no store here")));
        }
        let place = self.storage.child(&key);
        // The remains of a task that never began were never saved: nothing to compare.
        let remains = never_began(place.as_ref());
        if let (Some(expected), false) = (expected, remains) {
            let store = place
                .open(false)
                .map_err(|error| failed(store_error(error)))?;
            let mut held = vec![];
            bundle_tasks(place.as_ref(), "", &[], None, &mut held).map_err(failed)?;
            let state = transfer_fingerprint(&store, &held).map_err(failed)?;
            if state != expected {
                return Err(conflict(
                    "the task changed since export; save it again before freeing it",
                ));
            }
        }
        let bytes = place.size();
        let mut calls = BTreeMap::new();
        let mut uncertain = 0.0;
        task_spend(
            place.as_ref(),
            &self.facts.catalog_now(),
            &mut calls,
            &mut uncertain,
        )
        .map_err(|why| {
            failed(format!(
                "the spend of task {label} cannot be read ({why}); nothing was removed"
            ))
        })?;
        let prompt = match &run {
            Some(run) => first_line(&run.input),
            None => place
                .sidecar(TASK_SIDECAR)
                .map(|identity| first_line(&identity))
                .unwrap_or_default(),
        };
        let record = json!({"key": key, "task": run.map(|run| run.task), "prompt": prompt,
            "bytes": bytes, "at": at});
        // The commit point: the spend and the record in one write, before any file goes.
        self.facts
            .keep_dropped(
                &self.store,
                &format!("tasks/{key}"),
                kept_calls(calls, uncertain),
                record.clone(),
                &label,
            )
            .map_err(failed)?;
        self.storage.remove_task(&key).map_err(unremoved)?;
        Ok(json!({"task": label, "dropped": record}))
    }

    fn task_json(&self, run: &crate::meta::TaskRun) -> Value {
        let label = format!("{}#{}", self.label, task_key(&run.task));
        let answer = run
            .answer
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
        let running = self.background.iter().any(|task| task.child.label == label);
        json!({"task": label, "state": run.state, "queued": run.queued, "answer": answer,
            "pending": running, "delivered": run.delivered.is_some(),
            "prompt": first_line(&run.input), "orphan": false})
    }

    /// Task `task` (the app's name, or a label `tasks` gave) as it stands now, without
    /// waiting (`task_wait`: an app waits on events, not on this call).
    pub fn task_wait(&self, task: &str) -> Result<Value> {
        let key = self.task_key_of(task)?;
        Ok(self.task_json(&self.task_run(&key)?))
    }

    /// Stops background task `task`: its session ends where it is, kept `stopped`
    /// (`task_start` with `report: queue` again takes it on). False: it was not running.
    pub fn stop_task(&mut self, task: &str) -> Result<(bool, Result<Progress>)> {
        let key = self.task_key_of(task)?;
        let label = format!("{}#{}", self.label, task_key(&key));
        let Some(index) = self
            .background
            .iter()
            .position(|task| task.child.label == label)
        else {
            return Ok((false, Ok(Progress::Waiting(vec![]))));
        };
        let mut task = self.background.remove(index);
        // Cut off where it is, as a session's own stop cuts it (what it waited on is
        // recorded as stopped, so taking it up again goes on from there).
        if task.child.running().is_some() {
            let _ = task.child.stop();
        }
        self.background_ended(task, Ended::Stopped);
        Ok((true, self.background_moved()))
    }

    /// Background tasks of this session a rewind abandoned (their rows say so) end
    /// here: their sessions stop, and nothing is kept of their end.
    fn drop_abandoned_background(&mut self) {
        if self.background.is_empty() {
            return;
        }
        let Ok(runs) = self.store.task_runs() else {
            return;
        };
        let abandoned: Vec<String> = runs
            .into_iter()
            .filter(|run| run.state == "abandoned")
            .map(|run| run.task)
            .collect();
        let mut kept = vec![];
        for mut task in std::mem::take(&mut self.background) {
            if !abandoned.contains(&task.run) {
                kept.push(task);
                continue;
            }
            if task.child.running().is_some() {
                let _ = task.child.stop();
            }
            task.child.finish();
            self.cancelled.extend(task.child.take_cancelled());
            let key = task_key(&task.run);
            self.events.push(json!({"type": "nested",
                "label": format!("task {key}: ended with the rewind that abandoned it")}));
        }
        self.background = kept;
    }

    /// How many of this session's tasks run in the background now.
    pub fn background_count(&self) -> usize {
        self.background.len()
    }

    /// A task's registered key from the app's name or a label `tasks` gave.
    fn task_key_of(&self, task: &str) -> Result<String> {
        let runs = self.store.task_runs().map_err(store_error)?;
        let wanted = task.rsplit('#').next().unwrap_or(task);
        runs.into_iter()
            .map(|run| run.task)
            .find(|key| key == &format!("app:{task}") || task_key(key) == wanted || key == task)
            .ok_or_else(|| format!("no task `{task}`"))
    }

    /// Whether a task of this session runs in the background.
    pub fn background_running(&self) -> bool {
        !self.background.is_empty()
    }

    /// What the app-started task answered: `{task, answer, failed, state}`.
    pub fn take_started(&mut self) -> Option<Value> {
        self.started.take()
    }

    /// Registers the app-started task `key` as the native host does: its identity
    /// (the input deciding what it does) and base revision are kept in this session's
    /// store, so a later start under the same id must repeat that input, and runs over
    /// the same base. Returns the base revision.
    fn register_app_task(&mut self, key: &str, input: &Value, head: u64) -> Result<u64> {
        self.register_task_run(key, input, head, false, None)
    }

    /// Registers task `key` (`queued`: in the background; `origin`: the call that
    /// started it, None for the app's), or finds it registered with the same input
    /// and policy. Returns its base revision.
    fn register_task_run(
        &mut self,
        key: &str,
        input: &Value,
        head: u64,
        queued: bool,
        origin: Option<String>,
    ) -> Result<u64> {
        let identity = task_tool::identity(input).to_string().into_bytes();
        if let Some(record) = self
            .store
            .task_runs()
            .map_err(store_error)?
            .into_iter()
            .find(|run| run.task == key)
        {
            if record.input != identity
                || record.queued != queued
                || record.origin != origin
                || record.state == "abandoned"
            {
                return Err(
                    "task identity or report policy conflicts with its durable record".into(),
                );
            }
            if record.state == "stopped" {
                self.store.resume_task(key).map_err(store_error)?;
            }
            return Ok(record.revision);
        }
        let base = match self
            .store
            .snapshot_at(SCOPE, head)
            .map_err(store_error)?
            .workspace
        {
            Some(root) => root,
            None => {
                let stage = Stage {
                    id: format!("task-base-{}", self.store.epoch()),
                    scope: SCOPE.into(),
                    owner_epoch: self.store.epoch(),
                };
                self.store.begin_stage(&stage).map_err(store_error)?;
                self.store
                    .stage_tree(&stage, &Tree::default())
                    .map_err(store_error)?
            }
        };
        self.store
            .register_task(&TaskRun {
                task: key.into(),
                origin,
                input: identity,
                base,
                revision: head,
                queued,
                state: "running".into(),
                answer: None,
                delivered: None,
                lease: None,
            })
            .map_err(store_error)?;
        Ok(head)
    }

    /// A finished task's answer: its last reply, and its file changes against the base
    /// unless its call discards them.
    fn task_answer(
        &mut self,
        input: &Value,
        base: &Tree,
    ) -> std::result::Result<AppAnswer, String> {
        let (revision, state) = self.head()?;
        let Phase::Stopped(stop) = state.control().phase() else {
            return Err("its turn did not finish".into());
        };
        let key = self
            .label
            .rsplit('#')
            .next()
            .unwrap_or_default()
            .to_string();
        let said = state
            .transcript()
            .map_err(turn_error)?
            .messages
            .iter()
            .rev()
            .find(|message| message.role == "assistant")
            .map(|message| crate::shape::text_of(&message.content))
            .unwrap_or_default();
        let (writes, deletes, links, directories) = if input["files"] == "discard" {
            (vec![], vec![], vec![], vec![])
        } else {
            let now = self.tree_at(revision)?;
            changes(base, &now, |object| {
                self.store.read_object(SCOPE, object).map_err(store_error)
            })?
        };
        let complete = stop == Stop::Complete;
        let mut content = said.trim().to_string();
        if !complete {
            content = format!(
                "The task stopped before it finished ({}).\n\n{content}",
                driver::stop_text(stop)
            );
        }
        let (written, removed) = (writes.len(), deletes.len());
        if written + removed > 0 {
            content.push_str(&format!(
                "\n\n[task {key}: {written} file(s) written, {removed} removed]"
            ));
        }
        if content.trim().is_empty() {
            content = format!("[task {key} finished without an answer]");
        }
        Ok(AppAnswer::Result {
            content: content.trim().to_string(),
            failed: !complete,
            writes,
            deletes,
            links,
            directories,
            state: None,
            details: None,
            picture: None,
        })
    }

    /// Records each task's answer in call order (conflicts with the parent's changes
    /// since the base are refused), then continues.
    fn tasks_done(&mut self, batch: Batch) -> Result<Progress> {
        let Batch { base, calls } = batch;
        let before = by_digest(&base);
        for call in calls {
            let TaskCall {
                mut need,
                reservation,
                result,
                ..
            } = call;
            let mut waiting = None;
            need.request.expected_revision = self.store.snapshot().map_err(store_error)?.revision;
            let outcome = match reservation.ok_or("a task call lost its reservation")? {
                AppReservation::Settled(outcome) => Ok(outcome),
                AppReservation::Reserved { .. } => match result {
                    Some(Ok(mut answer)) => {
                        let current = by_digest(&self.tree_at(need.request.expected_revision)?);
                        task_tool::refuse_conflicts(&before, &current, &mut answer);
                        self.driver.record_app(&mut self.store, &need, answer)
                    }
                    Some(Err(why)) => {
                        waiting = Some(why);
                        Err(Error::Cancelled)
                    }
                    None => {
                        waiting = Some("its session did not finish".into());
                        Err(Error::Cancelled)
                    }
                },
            };
            self.deliver_app(Box::new(need), outcome, waiting)?;
        }
        self.advance(None)
    }

    /// Finished background tasks' file changes, read from their own sessions and
    /// offered to the driver before a prompt or a continue, so the report that delivers
    /// each one's answer brings its files too (`Driver::offer_task_changes`; the driver
    /// stages them over the head, or says why not). A task that discards its files,
    /// one that stopped, or one whose store was freed offers none; one whose store
    /// cannot be read says so and keeps its files.
    fn offer_task_files(&mut self) -> Result<()> {
        self.driver.clear_task_changes();
        let pending = self.driver.pending_task_reports(&mut self.store)?;
        if pending.is_empty() {
            return Ok(());
        }
        let dropped = self.dropped_keys()?;
        let kept = self.storage.tasks();
        for run in pending {
            if run.state != "finished" {
                continue;
            }
            let input: Value = serde_json::from_slice(&run.input).unwrap_or(Value::Null);
            if input["files"] == "discard" {
                continue;
            }
            self.driver
                .offer_task_changes(&run.task, Ok(driver::TaskChanges::default()));
            let key = task_key(&run.task);
            if dropped.contains(&key) || !kept.contains(&key) {
                continue;
            }
            match self.task_file_changes(&key, &run.base) {
                Ok(Some(Ok(changes))) if !changes.is_empty() => {
                    self.driver.offer_task_changes(&run.task, Ok(changes));
                }
                Ok(Some(Err(note))) => self.driver.offer_task_changes(&run.task, Err(note)),
                Ok(_) => {}
                Err(why) => {
                    self.driver.offer_task_changes(&run.task, Err(format!(
                        "[task {key}: its files could not be read ({why}); they stay in the task]"
                    )));
                }
            }
        }
        Ok(())
    }

    /// What finished task `key` changed of the workspace it began from (`base`, that
    /// tree's root): read from its own store, closed again at once.
    fn task_file_changes(
        &mut self,
        key: &str,
        base: &str,
    ) -> Result<Option<std::result::Result<driver::TaskChanges, String>>> {
        let place = self.storage.child(key);
        let mut child = place.read().map_err(store_error)?;
        let Some(root) = child.head_root().map_err(store_error)?.1 else {
            return Ok(None);
        };
        let now = child.tree_map(SCOPE, &root).map_err(store_error)?;
        let base = self.store.tree_map(SCOPE, base).map_err(store_error)?;
        driver::tree_changes(&base, &now, |object| {
            child.read_object(SCOPE, object).map_err(store_error)
        })
        .map(Some)
    }

    /// The workspace tree at `revision`: its files by object digest, no bytes read.
    fn tree_at(&mut self, revision: u64) -> Result<Tree> {
        let root = match revision {
            0 => None,
            _ => {
                self.store
                    .snapshot_at(SCOPE, revision)
                    .map_err(store_error)?
                    .workspace
            }
        };
        match root {
            Some(root) => self.store.tree_map(SCOPE, &root).map_err(store_error),
            None => Ok(Tree::default()),
        }
    }

    /// The files of `tree` (one of this session's) with their bytes, for a task's
    /// first turn to start from.
    fn files_of(&mut self, tree: &Tree) -> Result<Vec<File>> {
        tree.files
            .iter()
            .map(|entry| {
                let bytes = self
                    .store
                    .read_object(SCOPE, &entry.object)
                    .map_err(store_error)?;
                Ok((entry.path.clone(), bytes, entry.executable))
            })
            .collect()
    }

    /// The name of this session's task that is, or leads to, session `label`
    /// (`<this>#<key>[#...]`).
    fn child_label(&self, label: &str) -> Option<String> {
        let rest = label.strip_prefix(&self.label)?.strip_prefix('#')?;
        let key = rest.split('#').next().filter(|key| !key.is_empty())?;
        Some(format!("{}#{key}", self.label))
    }

    /// The running task of this session that is, or leads to, session `label`. Each
    /// level hands an answer down and then takes its task's progress (`after_child`),
    /// so a task's own tasks finish into it, never past it.
    fn child_toward(&mut self, label: &str) -> Option<&mut Host> {
        let name = self.child_label(label)?;
        if let Some(index) = self
            .background
            .iter()
            .position(|task| task.child.label == name)
        {
            return Some(&mut self.background[index].child);
        }
        match &mut self.waiting {
            Some((_, Waiting::Tasks(batch))) => batch
                .calls
                .iter_mut()
                .find_map(|call| call.child.as_deref_mut().filter(|c| c.label == name)),
            Some((_, Waiting::Started(started))) if started.child.label == name => {
                Some(&mut started.child)
            }
            _ => None,
        }
    }

    /// After a task's operation moved: a finished task gives its answer, and once all
    /// tasks of the batch have, their answers are recorded and this session goes on.
    fn after_child(&mut self, label: &str, progress: Result<Progress>) -> Result<Progress> {
        if let Some(name) = self.child_label(label)
            && let Some(index) = self
                .background
                .iter()
                .position(|task| task.child.label == name)
        {
            match progress {
                Ok(Progress::Waiting(works)) => self.works.extend(works),
                Ok(Progress::Streaming) => return Ok(Progress::Streaming),
                ended => {
                    let task = self.background.remove(index);
                    self.background_ended(task, Ended::of(ended));
                    return self.background_moved();
                }
            }
            // This session's own work goes on as it was; the task's goes out apart.
            return Ok(Progress::Waiting(vec![]));
        }
        if let Some((_, Waiting::Started(_))) = &self.waiting {
            if matches!(progress, Ok(Progress::Waiting(_) | Progress::Streaming)) {
                return progress;
            }
            let Some((_, Waiting::Started(mut started))) = self.waiting.take() else {
                unreachable!("matched above");
            };
            started.child.finish();
            self.cancelled.extend(started.child.take_cancelled());
            progress?;
            let answer = started.child.task_answer(&started.input, &started.base)?;
            // Its end kept in its row, as the native host keeps it (`tasks` says so).
            let kept = match &answer {
                AppAnswer::Result {
                    content, failed, ..
                } => Some(json!({"content": content, "failed": failed}).to_string()),
                _ => None,
            };
            let end = match &kept {
                Some(kept) => TaskEnd::Answered(kept.as_bytes()),
                None => TaskEnd::Stopped(None),
            };
            let identity = task_tool::identity(&started.input).to_string();
            if let Err(error) = self
                .store
                .finish_task_run(&started.run, identity.as_bytes(), end)
            {
                let key = task_key(&started.run);
                self.events.push(json!({"type": "nested",
                    "label": format!("task {key}: its end could not be kept ({error:?})")}));
            }
            let AppAnswer::Result {
                content, failed, ..
            } = answer
            else {
                return Err("task stopped before answering".into());
            };
            self.started = Some(json!({"task": started.child.label, "answer": content,
                "failed": failed, "state": "finished"}));
            return Ok(Progress::Done);
        }
        // Still going (a streamed part, more work): nothing to take yet.
        if matches!(progress, Ok(Progress::Waiting(_) | Progress::Streaming)) {
            return progress;
        }
        let name = self.child_label(label).ok_or("no such task")?;
        let Some((_, Waiting::Tasks(batch))) = &mut self.waiting else {
            return Err("no task is running in this session".into());
        };
        let Batch { base, calls } = &mut **batch;
        let call = calls
            .iter_mut()
            .find(|call| call.child.as_ref().is_some_and(|c| c.label == name))
            .ok_or("no such task")?;
        match progress {
            Ok(Progress::Waiting(_) | Progress::Streaming) => unreachable!("returned above"),
            Ok(Progress::Done) => {
                let mut child = call.child.take().expect("found above");
                child.finish();
                self.cancelled.extend(child.take_cancelled());
                call.result = Some(child.task_answer(&call.need.call.input, base));
            }
            Err(why) => {
                let mut child = call.child.take().expect("found above");
                child.finish();
                self.cancelled.extend(child.take_cancelled());
                call.result = Some(Err(why));
            }
        }
        let Some((id, Waiting::Tasks(mut batch))) = self.waiting.take() else {
            unreachable!("matched above");
        };
        // Its place goes to the next call waiting for one.
        let works = match self.start_waiting(&mut batch) {
            Ok(works) => works,
            Err(why) => {
                self.waiting = Some((id, Waiting::Tasks(batch)));
                return Err(why);
            }
        };
        if !works.is_empty()
            || batch
                .calls
                .iter()
                .any(|call| call.child.is_some() || call.waits)
        {
            self.waiting = Some((id, Waiting::Tasks(batch)));
            return Ok(Progress::Waiting(works));
        }
        self.tasks_done(*batch)
    }

    // ---- the app's answers -----------------------------------------------------------

    /// Whether session `label` (this one or a task's) waits on work `work` now, and
    /// if so whether `answer` is an answer to that work. None: the answer is late (the
    /// work was cancelled, or answered already) and changes nothing.
    pub fn accepts(&mut self, label: &str, work: u64, answer: &WorkAnswer) -> Option<bool> {
        if label != self.label {
            return self.child_toward(label)?.accepts(label, work, answer);
        }
        let (id, waiting) = self.waiting.as_ref()?;
        if *id != work
            || matches!(
                waiting,
                Waiting::Tasks(_) | Waiting::Started(_) | Waiting::Background
            )
        {
            return None;
        }
        Some(matches!(
            (waiting, answer),
            (
                Waiting::Authorize(_) | Waiting::SummaryAuthorize(_),
                WorkAnswer::Authorized | WorkAnswer::Unauthorized(_)
            ) | (
                Waiting::Fetch(_) | Waiting::SummaryFetch(..),
                WorkAnswer::Response { .. } | WorkAnswer::Dropped(_)
            ) | (Waiting::Run(_), WorkAnswer::Ran(_) | WorkAnswer::Dropped(_))
                | (Waiting::Backoff(_), WorkAnswer::Waited)
                | (
                    Waiting::App { .. },
                    WorkAnswer::App(_) | WorkAnswer::AppTimeout
                )
        ))
    }

    /// Whether session `label` waits on work `work` as a response streaming in.
    pub fn streams(&mut self, label: &str, work: u64) -> bool {
        if label != self.label {
            return self
                .child_toward(label)
                .is_some_and(|child| child.streams(label, work));
        }
        matches!(&self.waiting,
            Some((id, Waiting::Fetch(_) | Waiting::SummaryFetch(..))) if *id == work)
    }

    /// The app's answer to work `work` of session `label` (this one or a task's).
    pub fn deliver(&mut self, label: &str, work: u64, answer: WorkAnswer) -> Result<Progress> {
        if label != self.label {
            let progress = match self.child_toward(label) {
                Some(child) => child.deliver(label, work, answer),
                None => return Err(format!("no task `{label}` is running")),
            };
            return self.after_child(label, progress);
        }
        let Some((id, _)) = &self.waiting else {
            return Err("this session is not waiting for that".into());
        };
        if *id != work {
            return Err("that work is no longer waited for".into());
        }
        let (_, waiting) = self.waiting.take().expect("checked above");
        match (waiting, answer) {
            (Waiting::Authorize(need), WorkAnswer::Authorized) => self.reserve_model(need),
            (Waiting::Authorize(_), WorkAnswer::Unauthorized(why)) => Err(why),
            (
                Waiting::Fetch(fetch),
                WorkAnswer::Response {
                    status,
                    content_type,
                    retry_after,
                    body,
                },
            ) => self.fetched(*fetch, status, content_type, retry_after, body),
            (Waiting::Fetch(fetch), WorkAnswer::Dropped(dropped)) => {
                self.fetch_failed(*fetch, dropped)
            }
            (Waiting::SummaryAuthorize(wait), WorkAnswer::Authorized) => {
                self.summary_authorized(wait)
            }
            // No credentials for the summary: the digest stands in (the turn's own
            // request asks for them again).
            (Waiting::SummaryAuthorize(wait), WorkAnswer::Unauthorized(_)) => {
                self.summary_done(*wait, None)
            }
            (
                Waiting::SummaryFetch(wait, reading),
                WorkAnswer::Response {
                    status,
                    content_type,
                    ..
                },
            ) => self.summary_fetched(*wait, *reading, status, content_type),
            (Waiting::SummaryFetch(wait, _), WorkAnswer::Dropped(dropped)) => {
                self.summary_failed(*wait, dropped_error(dropped))
            }
            (Waiting::Run(run), WorkAnswer::Ran(mut result)) => {
                let RunWait {
                    need,
                    request,
                    helper,
                    // A script call still waiting ends with its command (its children
                    // stay uncertain in the journal).
                    code: _,
                    stopping,
                } = *run;
                // Asked to stop, it ended so (one that finished first is told as it was).
                result.stopped = stopping && !(result.success && result.failure.is_none());
                self.ran(need, request, helper, Ok(result))
            }
            (Waiting::Run(run), WorkAnswer::Dropped(_)) => {
                let RunWait {
                    need,
                    request,
                    helper,
                    // A script call still waiting ends with its command (its children
                    // stay uncertain in the journal).
                    code: _,
                    stopping: _,
                } = *run;
                self.ran(need, request, helper, Err(Error::Cancelled))
            }
            (Waiting::Backoff(backoff), WorkAnswer::Waited) => {
                let next = self
                    .driver
                    .deliver(&mut self.store, Answer::Waited(backoff));
                self.resume_loop(next)
            }
            (Waiting::App { need }, WorkAnswer::App(answer)) => self.app_answered(need, answer),
            (Waiting::App { need }, WorkAnswer::AppTimeout) => {
                self.app_answered(need, AppAnswer::NoAnswer)
            }
            (waiting, _) => {
                self.waiting = Some((work, waiting));
                Err("that answer does not fit the work waited for".into())
            }
        }
    }

    /// A streamed body part for work `work` of session `label`.
    pub fn deliver_chunk(&mut self, label: &str, work: u64, bytes: &[u8]) -> Result<Progress> {
        if label != self.label {
            let progress = match self.child_toward(label) {
                Some(child) => child.deliver_chunk(label, work, bytes),
                None => return Err(format!("no task `{label}` is running")),
            };
            return self.after_child(label, progress);
        }
        self.chunk(work, bytes)
    }

    /// The body of the model request work `work` of session `label` (this one or a
    /// task's) sends (`Work::Fetch`), while that work waits.
    pub fn request_body_of(&mut self, label: &str, work: u64) -> Result<Vec<u8>> {
        if label != self.label {
            return match self.child_toward(label) {
                Some(child) => child.request_body_of(label, work),
                None => Err(format!("no task `{label}` is running")),
            };
        }
        match &self.waiting {
            Some((id, Waiting::Fetch(fetch))) if *id == work => match fetch.committed.effect() {
                Effect::Model { waiting, .. } => Ok(waiting.request().body().to_vec()),
                _ => Err("that work sends no model request".into()),
            },
            // The bytes `code::Reading` was made for (the same serialization).
            Some((id, Waiting::SummaryFetch(wait, _))) if *id == work => {
                serde_json::to_vec(&wait.prepared["body"]).map_err(|error| error.to_string())
            }
            _ => Err("that request is no longer waited for".into()),
        }
    }

    /// One file of the workspace that work `work` of session `label` (this one or a
    /// task's) runs a command over.
    pub fn runner_file_of(&mut self, label: &str, work: u64, object: &str) -> Result<Vec<u8>> {
        if label != self.label {
            return match self.child_toward(label) {
                Some(child) => child.runner_file_of(label, work, object),
                None => Err(format!("no task `{label}` is running")),
            };
        }
        self.runner_file(work, object)
    }

    /// The answer to app call `call` (from `app_tool_result`), for this session or a
    /// task's (`tasks/<task>/<call>`).
    pub fn answer_app(&mut self, call: &str, answer: AppAnswer) -> Result<Progress> {
        if let Some(rest) = call.strip_prefix("tasks/")
            && let Some((key, inner)) = rest.split_once('/')
        {
            let label = format!("{}#{key}", self.label);
            let progress = match self.child_toward(&label) {
                Some(child) => child.answer_app(inner, answer),
                None => return Err("that app tool call is not waiting for an answer".into()),
            };
            return self.after_child(&label, progress);
        }
        match &self.waiting {
            Some((_, Waiting::App { need })) if need.call_id == call => {}
            _ => return Err("that app tool call is not waiting for an answer".into()),
        }
        let Some((_, Waiting::App { need })) = self.waiting.take() else {
            unreachable!("matched above");
        };
        self.app_answered(need, answer)
    }

    /// Reads of committed state, in the API's stable forms.
    pub fn view(&self) -> crate::view::ReadView<'_> {
        crate::view::ReadView::from_store(&self.store)
    }

    /// `status`: where the session stands.
    pub fn status(&mut self) -> Result<Value> {
        let head = crate::reads::head_on(&mut self.view())?;
        self.status_of(head)
    }

    /// `status` with the conversation (`history` from message `from` on) beside it, both
    /// from one read of the head: what an app shows as a session opens.
    pub fn status_with_history(&mut self, from: usize) -> Result<Value> {
        let (head, mut history) = crate::reads::head_and_messages(&mut self.view(), from)?;
        crate::reads::annotate_display(&mut history["messages"]);
        crate::reads::annotate_steering(&mut history["messages"]);
        let mut value = self.status_of(head)?;
        value["history"] = history;
        Ok(value)
    }

    fn status_of(&mut self, mut value: Value) -> Result<Value> {
        let settings = self.settings()?;
        let report = self.store.reconciliation().map_err(store_error)?;
        // From the head just read (its phase and stop), not the continuation again.
        let state = match value["phase"].as_str() {
            Some("empty") => "no turns yet".to_string(),
            Some("stopped") => value["stop_text"].as_str().unwrap_or_default().to_string(),
            Some("model_wait") => "waiting for a model response (continue it)".into(),
            Some("tools_wait") => "running tools (continue it)".into(),
            _ => "between steps (continue it)".into(),
        };
        value["session"] = json!(self.label);
        value["provider"] = json!(settings.provider);
        value["model"] = json!(settings.model);
        // As the native host reports it: no owner epoch before the first turn.
        value["epoch"] = match value["head"] == 0 {
            true => Value::Null,
            false => json!(self.store.epoch()),
        };
        value["state"] = json!(state);
        value["unresolved"] = json!(report.unresolved_attempts.len());
        value["abandoned"] = json!(report.abandoned_attempts.len());
        value["rejected"] = json!(report.rejected_attempts.len());
        value["isolation"] = json!(settings.isolation.as_str());
        value["effort"] = json!(settings.effort.as_str());
        value["busy"] = json!(self.running.is_some());
        value["running"] = json!(self.running);
        value["settings"] = crate::protocol::settings_json(&settings);
        value["wake"] = match self.running {
            Some(_) => json!({"work": "running", "why": null}),
            None => self.wake(&value, report.unresolved_attempts.is_empty()),
        };
        value["background"] = json!(self.background.len());
        value["activity"] = json!(crate::reads::activity(
            &value,
            self.running.is_some(),
            self.queue.interrupt.load(Ordering::SeqCst),
            self.waiting_app_call().is_some(),
        ));
        if matches!(self.waiting, Some((_, Waiting::Background))) && value["activity"] != "stopping"
        {
            value["activity"] = json!("waiting_tasks");
        } else if self.running.is_none()
            && !self.background.is_empty()
            && value["activity"] == "idle"
        {
            value["activity"] = json!("background");
        }
        Ok(value)
    }

    /// Keeps the session's spend ledger in its store now, as `usage` does: a move
    /// fingerprints the store's metadata (`transfer_fingerprint`), which then stays the
    /// same when the app asks for the session's spend between its export and its seal.
    pub fn keep_usage(&self) -> Result<()> {
        self.facts.spent(&self.store, true).map(|_| ())
    }

    /// The session's spend (`usage`): the totals, by turn and by model, from the same
    /// ledger a native host keeps (calls counted here are undated).
    pub fn usage(&mut self) -> Result<Value> {
        let report = self.facts.spent(&self.store, true)?;
        let mut value = report.totals_json();
        let full = report.to_json();
        value["turns"] = full["turns"].clone();
        value["models"] = full["models"].clone();
        value["context"] = self.context(&report);
        Ok(value)
    }

    /// How full the session's context is (`usage`'s `context`). `tokens`: its last reply
    /// with its request, as the provider counted them (null before one, where the
    /// provider counts none, and once the history was compacted after that reply: the
    /// count is then of what is no longer sent, until the next reply; a reply a rewind
    /// left behind is not counted either, `spend::counted_reply`); `window`: the model's
    /// own (null where the catalog does not say). `history` and `room`: the history's
    /// bytes as its next request would carry them and the bytes it may reach before its
    /// older turns are compacted (`Driver::history_fill`: the measure a compaction goes
    /// by; null before the first turn). Nothing is estimated here.
    fn context(&mut self, report: &crate::spend::UsageReport) -> Value {
        let fill = self.driver.history_fill(&mut self.store).ok().flatten();
        let counted = crate::spend::counted_reply(&mut self.view()).ok().flatten();
        let tokens = counted
            .and_then(|effect| {
                report
                    .calls
                    .iter()
                    .rev()
                    .find(|call| call.kind == CallKind::Parent && call.key == effect)
            })
            .map(|call| {
                let usage = call.usage;
                usage.input + usage.cache_read + usage.cache_create + usage.output
            })
            .filter(|tokens| *tokens > 0);
        let window = self.settings().ok().and_then(|settings| {
            let route = self
                .facts
                .catalog
                .route(&settings.provider, Some(&settings.model))
                .ok()?;
            crate::shape::window(&route)
        });
        json!({"tokens": tokens, "window": window,
            "history": fill.map(|(history, _)| history), "room": fill.map(|(_, room)| room)})
    }

    /// What the session needs between turns (`wake` of its status and recovery): nothing
    /// once stopped, `continue` while its head waits, and a person first while an
    /// outcome is unknown (continue settles it from the store, never sending it again).
    pub fn wake(&self, head: &Value, known: bool) -> Value {
        if head["phase"] == "empty" || head["phase"] == "stopped" {
            json!({"work": "none", "why": null})
        } else if known {
            json!({"work": "ready", "why": null})
        } else {
            json!({"work": "blocked",
                "why": "an outcome is unknown: continue settles it from the store, never sends it again"})
        }
    }
}

/// What an operation ended with (`Host::finish`).
pub struct Finished {
    pub head: u64,
    pub stopped: Option<Value>,
    pub rewound: Option<Value>,
    pub unsent: Vec<String>,
    /// A stop ended it.
    pub interrupted: bool,
}

/// Why a store would not open, saying who holds it or where its session moved when
/// the place's fence says so.
fn open_error(storage: &dyn Storage, error: Error) -> String {
    if matches!(error, Error::Locked)
        && let Some(note) = storage.holder()
    {
        if let Some(moved) = note.strip_prefix(crate::MOVED_FENCE) {
            return format!(
                "this session moved elsewhere ({moved}); it continues where its bundle was \
                 imported. To use this copy as the session instead, remove its \
                 store/{}",
                crate::FENCE
            );
        }
        // A package owner's lock file stays if its app crashed: it is stale only once
        // that app (the process its note names) is gone.
        let stale = match note.starts_with("spindle-embed: ") {
            true => format!(
                "; if that app is no longer running (it crashed), its lock file is stale: \
                 remove store/{0} (and store/{0}.takeover, if one is there and the app \
                 its note names is gone too) to open the session here",
                crate::FENCE
            ),
            false => String::new(),
        };
        return format!("{} (held by: {}){stale}", store_error(error), note.trim());
    }
    store_error(error)
}

/// Puts what each task running here in the background spent so far (nested ones too)
/// in its tree's pool, and holds one that had no budget to `max` from now on (a task's
/// budget is its parent's; as it starts again, it is leased so).
fn count_background(background: &[Background], max: Option<f64>) -> Result<()> {
    for task in background {
        task.child.facts.spent(&task.child.store, false)?;
        let mut budget = lock(&task.child.facts.budget);
        if budget.is_none() {
            *budget = max;
        }
        drop(budget);
        count_background(&task.child.background, max)?;
    }
    Ok(())
}

/// The first line of the prompt a task's input (or identity record) holds, at most 80
/// characters, to name it by.
fn first_line(input: &[u8]) -> String {
    serde_json::from_slice::<Value>(input)
        .ok()
        .and_then(|input| input["prompt"].as_str().map(String::from))
        .unwrap_or_default()
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .chars()
        .take(80)
        .collect()
}

/// A task `tasks` lists that no row of session `label` names (`task_list`).
fn orphan_json(label: &str, key: &str, state: &str, prompt: String) -> Value {
    json!({"task": format!("{label}#{key}"), "state": state, "queued": false,
        "answer": null, "pending": false, "delivered": false, "prompt": prompt,
        "orphan": true})
}

/// What a task directory that never began says for itself in a listing.
const NEVER_BEGAN: &str = "a task that never began (its store was left half-made: storage ran \
                           out as it started); nothing to save, free it";

/// Whether `place` is what a task's start left when it was cut short (storage ran out
/// between its store's making and its identity record, `TASK_SIDECAR`): no identity,
/// and a store that does not open, or holds no turn. Such remains hold nothing worth
/// a byte: no spend, nothing to bundle; they are freed like any finished task.
fn never_began(place: &dyn Storage) -> bool {
    if place.sidecar(TASK_SIDECAR).is_some() {
        return false;
    }
    match place.read() {
        Ok(mut store) => store
            .snapshot()
            .map(|snapshot| snapshot.revision == 0)
            .unwrap_or(true),
        Err(_) => true,
    }
}

/// Adds what the task sessions in `place` spent (its own store's and its tasks', nested)
/// to `calls`, as a session keeps them once their stores are gone: one call per kind of
/// call, way it was paid and model, its worst case (for unknown outcomes) the group's
/// total until `kept_calls`, with no `turn` or `after` (those are the task's own); and to
/// `uncertain` what its requests not final yet may still cost, at their worst case.
fn task_spend(
    place: &dyn Storage,
    catalog: &ProviderCatalog,
    calls: &mut BTreeMap<String, Call>,
    uncertain: &mut f64,
) -> Result<()> {
    let store = match place.read() {
        Ok(store) => store,
        // Nothing was spent in a task that never began.
        Err(_) if never_began(place) => return Ok(()),
        Err(error) => return Err(open_error(place, error)),
    };
    let report = crate::spend::HeldLedger::default().report(
        &mut crate::view::ReadView::from_store(&store),
        Some(catalog),
        None,
        false,
    )?;
    drop(store);
    let mut unknown = 0.0;
    for call in report.calls {
        let worst = match call.billing {
            Billing::Unknown => call.worst * call.count as f64,
            _ => 0.0,
        };
        unknown += worst;
        let key = format!(
            "{}/{}/{}/{}",
            call.kind.as_str(),
            call.billing.as_str(),
            call.provider,
            call.model
        );
        let kept = calls.entry(key.clone()).or_insert_with(|| Call {
            key,
            turn: None,
            after: None,
            usage: Default::default(),
            usd: 0.0,
            at: None,
            count: 0,
            worst: 0.0,
            ..call.clone()
        });
        let add = |total: &mut u64, more: u64| *total = total.saturating_add(more);
        add(&mut kept.count, call.count);
        add(&mut kept.usage.input, call.usage.input);
        add(&mut kept.usage.output, call.usage.output);
        add(&mut kept.usage.cache_read, call.usage.cache_read);
        add(&mut kept.usage.cache_create, call.usage.cache_create);
        kept.usd += call.usd;
        kept.worst += worst;
        kept.at = kept.at.max(call.at);
    }
    *uncertain += (report.uncertain_usd - unknown).max(0.0);
    for key in place.tasks() {
        task_spend(place.child(&key).as_ref(), catalog, calls, uncertain)?;
    }
    Ok(())
}

/// `task_spend`'s calls as a ledger keeps them (an unknown outcome's worst case per
/// call), with what was not final yet as one request of unknown outcome more.
fn kept_calls(calls: BTreeMap<String, Call>, uncertain: f64) -> Vec<Call> {
    let mut kept: Vec<Call> = calls
        .into_values()
        .map(|mut call| {
            call.worst /= call.count.max(1) as f64;
            call
        })
        .collect();
    if uncertain > 0.0 {
        kept.push(Call {
            key: "pending".into(),
            kind: CallKind::Parent,
            turn: None,
            after: None,
            provider: String::new(),
            model: String::new(),
            billing: Billing::Unknown,
            usage: Default::default(),
            usd: 0.0,
            at: None,
            count: 1,
            worst: uncertain,
        });
    }
    kept
}

/// Counts the spend of the task sessions kept beside `storage` (session `label`'s),
/// nested ones too, in `facts`' pool: all but those `open` here (and theirs) and those
/// whose store was removed (`dropped`, their spend kept in the session's own).
fn count_kept_tasks(
    storage: &dyn Storage,
    label: &str,
    open: &[&str],
    dropped: &[String],
    facts: &Facts,
) -> Result<()> {
    for key in storage.tasks() {
        let label = format!("{label}#{key}");
        if open.contains(&label.as_str()) || dropped.contains(&key) {
            continue;
        }
        let child = storage.child(&key);
        facts.count_kept(&label, || {
            child.read().map_err(|error| {
                let why = open_error(child.as_ref(), error);
                format!(
                    "the spend of task {label} cannot be read for the budget ({why}); \
                     without a budget the thread goes on"
                )
            })
        })?;
        count_kept_tasks(child.as_ref(), &label, open, &[], facts)?;
    }
    Ok(())
}

fn transfer_fingerprint(store: &Store, opened: &[(Box<dyn Storage>, Store)]) -> Result<String> {
    let mut digest = Sha256::new();
    digest.update(
        store
            .transfer_fingerprint()
            .map_err(store_error)?
            .as_bytes(),
    );
    let mut tasks = opened
        .iter()
        .map(|(place, store)| {
            Ok((
                place.label(),
                store.transfer_fingerprint().map_err(store_error)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    tasks.sort();
    for (label, state) in tasks {
        digest.update((label.len() as u64).to_le_bytes());
        digest.update(label.as_bytes());
        digest.update(state.as_bytes());
    }
    Ok(digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Adds the task sessions kept beside `storage` (at bundle path `prefix`) to a bundle's
/// `files` (when given): each store opened, imaged and kept open in `opened`, with its
/// sidecars. Those whose store was removed (`dropped`) are left out.
fn bundle_tasks(
    storage: &dyn Storage,
    prefix: &str,
    dropped: &[String],
    mut files: Option<&mut Vec<BundleFile>>,
    opened: &mut Vec<(Box<dyn Storage>, Store)>,
) -> Result<()> {
    let mut keys = storage.tasks();
    keys.retain(|key| !dropped.contains(key));
    keys.sort();
    for key in keys {
        let child = storage.child(&key);
        let mut store = match child.open(false) {
            Ok(store) => store,
            Err(Error::Locked) => {
                return Err(format!(
                    "task {key} is in use; wait for it, then export again"
                ));
            }
            // The remains of a task that never began hold nothing to bundle.
            Err(_) if never_began(child.as_ref()) => continue,
            Err(other) => return Err(store_error(other)),
        };
        let at = format!("{prefix}tasks/{key}/");
        if let Some(files) = files.as_deref_mut() {
            files.push(BundleFile {
                path: format!("{at}{}", bundle::STORE),
                bytes: store.image().map_err(store_error)?,
            });
            for name in [SETTINGS_SIDECAR, TASK_SIDECAR, bundle::PACK_SESSION] {
                if let Some(bytes) = child.sidecar(name) {
                    files.push(BundleFile {
                        path: format!("{at}{name}"),
                        bytes,
                    });
                }
            }
        }
        bundle_tasks(child.as_ref(), &at, &[], files.as_deref_mut(), opened)?;
        opened.push((child, store));
    }
    Ok(())
}

/// The runner identity an attempt label names (`dext-(host|strict)-bash-v1-<hex>`).
fn runner_of(label: &str) -> Option<[u8; 32]> {
    let hex = label
        .strip_prefix("dext-host-bash-v1-")
        .or_else(|| label.strip_prefix("dext-strict-bash-v1-"))?;
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut helper = [0u8; 32];
    for (index, byte) in helper.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * index..2 * index + 2], 16).ok()?;
    }
    (crate::turn::runner_label(&helper) == label).then_some(helper)
}

/// Whether a model request may go to `endpoint`: the engine's rule (HTTPS, or HTTP to
/// this computer: a literal loopback address, or `localhost`, the name provider lists
/// give a server here, which a browser keeps there whatever a resolver says; `found`
/// counts it as this computer too). The driver asks it before a request is reserved
/// (`Env::endpoint_allowed`); the checks here are the last before a request leaves.
fn endpoint_allowed(endpoint: &str) -> bool {
    attempt::endpoint_allowed(endpoint)
}

fn attempt_error(error: AttemptError) -> Error {
    Error::Model(wire_error(error))
}

fn wire_error(error: AttemptError) -> ModelError {
    match error {
        AttemptError::Invalid => ModelError::Invalid,
        AttemptError::Unauthorized => ModelError::Unauthorized,
        AttemptError::Interrupted => ModelError::Interrupted,
        AttemptError::Deadline => ModelError::Deadline,
        AttemptError::Transport => ModelError::Transport,
        AttemptError::Unsent => ModelError::Unsent,
        AttemptError::Http(status) => ModelError::Http(status),
        AttemptError::Protocol => ModelError::Protocol,
        AttemptError::Exhausted => ModelError::Exhausted,
    }
}

/// Why a request the app could not finish failed, as the native transport says it.
fn dropped_error(dropped: Dropped) -> AttemptError {
    match dropped {
        Dropped::Transport => AttemptError::Transport,
        Dropped::Deadline => AttemptError::Deadline,
        Dropped::Stopped => AttemptError::Interrupted,
    }
}

/// A compaction summary's reply as the native host records one: its text and usage,
/// or why there is none (worded as the native transport words it; once sent, it may
/// have run, and a status says the provider refused it).
fn summary_reply(
    prepared: &Value,
    read: std::result::Result<NativeResponse, AttemptError>,
) -> Value {
    let error = match read {
        Ok(response)
            if response
                .blocks
                .iter()
                .any(|block| matches!(block, Block::ToolUse { .. })) =>
        {
            return json!({"ok": false, "may_have_run": true,
                "error": "nested model returned an unexpected tool call"});
        }
        Ok(response) => {
            // An app signs in with a key; only a ChatGPT plan (either route) is a
            // subscription.
            let subscription =
                crate::spend::plan_paid(prepared["contract"].as_str().unwrap_or_default());
            return json!({"ok": true, "data": {"text": crate::shape::text_of(&response.blocks),
                "usage": response.usage, "provider": prepared["provider"],
                "model": prepared["model"], "subscription": subscription}});
        }
        Err(error) => error,
    };
    let mut failure = json!({"ok": false, "may_have_run": true,
        "error": driver::model_error(wire_error(error))});
    if let AttemptError::Http(status) = error {
        failure["status"] = json!(status);
    }
    failure
}

/// The newest step before the head when it is a rewind target: where a cut request
/// is prepared again from.
fn redo_point(store: &Store) -> Option<u64> {
    let mut view = crate::view::ReadView::from_store(store);
    let steps = view.recent_steps(32).ok()?;
    let before = steps.get(steps.len().checked_sub(2)?)?.revision;
    matches!(view.targets(&[before]).as_slice(), [(revision, _)] if *revision == before)
        .then_some(before)
}

type Changes = (
    Vec<File>,
    Vec<String>,
    Vec<crate::workspace::Link>,
    Vec<String>,
);

/// A task's workspace changes from `base` to `now`: files written (their bytes read
/// with `read`, by object digest), paths removed, links and empty directories added
/// (as the native host computes them). Objects are named by their content, so a file
/// whose digest and mode are the base's is unchanged.
fn changes(
    base: &Tree,
    now: &Tree,
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Changes> {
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
    let writes = now
        .files
        .iter()
        .filter(|entry| {
            before.get(entry.path.as_str()) != Some(&(entry.object.as_str(), entry.executable))
        })
        .map(|entry| Ok((entry.path.clone(), read(&entry.object)?, entry.executable)))
        .collect::<Result<Vec<File>>>()?;
    let mut deletes: Vec<String> = base
        .files
        .iter()
        .filter(|entry| !kept.contains(entry.path.as_str()))
        .map(|entry| entry.path.clone())
        .collect();
    let links = now
        .links
        .iter()
        .filter(|link| !base.links.contains(link))
        .cloned()
        .collect();
    let directories = now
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
    Ok((writes, deletes, links, directories))
}

/// `tree` as a workspace whose files hold their object digests in place of their bytes:
/// for comparing workspaces (`task_tool::refuse_conflicts`), which needs to know only
/// whether two files' contents are the same, and digests name contents.
fn by_digest(tree: &Tree) -> Workspace {
    Workspace {
        files: tree
            .files
            .iter()
            .map(|entry| {
                (
                    entry.path.clone(),
                    entry.object.clone().into_bytes(),
                    entry.executable,
                )
            })
            .collect(),
        links: tree.links.clone(),
        directories: tree.directories.clone(),
    }
}

/// A probe key shaped as a token (a JWT) whose payload holds `value` at each claim's
/// path, signed `signature` (never checked: only the header layer reads it).
fn claim_token(claims: &[Claim], value: &str, signature: &str) -> String {
    let mut payload = Value::Object(Default::default());
    for claim in claims {
        let mut place = &mut payload;
        for (depth, step) in claim.path.iter().enumerate() {
            let last = depth + 1 == claim.path.len();
            let next = match last {
                true => Value::String(value.into()),
                false => Value::Object(Default::default()),
            };
            place = place
                .as_object_mut()
                .expect("claim paths name objects")
                .entry(step.clone())
                .or_insert(next);
        }
    }
    let part = |bytes: &[u8]| base64_url(bytes);
    format!(
        "{}.{}.{signature}",
        part(b"{}"),
        part(payload.to_string().as_bytes())
    )
}

/// Base64url without padding, as JWTs write their parts.
fn base64_url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (index, byte)| {
            n | u32::from(*byte) << (16 - 8 * index)
        });
        for index in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * index) & 63) as usize] as char);
        }
    }
    out
}

/// `claims` as `Work::Authorize` carries them to the app.
pub(crate) fn claims_json(claims: &[Claim]) -> Value {
    Value::Array(
        claims
            .iter()
            .map(|claim| json!({"slot": claim.slot, "path": claim.path}))
            .collect(),
    )
}
