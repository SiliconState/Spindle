//! Reads of committed state in the API's stable forms (docs/API.md): the head, the
//! conversation, the app state, the workspace, one file and the rewind targets. Both
//! hosts answer them from a `ReadView` (the native one over a second connection, the
//! embedded one over the store's own), so the same store reads the same everywhere.
use crate::driver::{COMPACTED, is_prompt, stop_words};
use crate::protocol::{message_json, phase_name, rewind_kind, stop_code};
use crate::view::ReadView;
use dext_core::turn::{Phase, Stop};
use dext_transcript::turn::{Effect, TurnContinuation};
use dext_transcript::{Block, Message};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub type Result<T> = std::result::Result<T, String>;

/// Rewind points listed by `targets_on`: the newest steps checked as candidates.
const LISTED_TARGETS: usize = 48;
/// How a steering message starts in the transcript (`driver`'s steering text).
const STEERED: &str = "[queued-user-update]";
/// The last line of a `show` result: its cards as JSON.
pub(crate) const DISPLAY: &str = "display: ";

fn view_error(error: crate::Error) -> String {
    format!("cannot read the session store: {error:?}")
}

fn restore(bytes: &[u8]) -> Result<TurnContinuation> {
    crate::turn::restored(bytes).map_err(|_| "unreadable continuation".to_string())
}
/// The committed continuation and workspace root at `revision` (the head when None),
/// with the head and the revision read. Revision 0 is the empty state before the
/// first turn: no conversation, no workspace.
fn at(
    view: &mut ReadView<'_>,
    revision: Option<u64>,
) -> crate::Result<(u64, u64, Vec<u8>, Option<String>)> {
    // One continuation read, the one asked for: the head's is not read for another.
    let head = view.head_revision()?;
    match revision {
        Some(0) if head != 0 => Ok((head, 0, vec![], None)),
        Some(revision) if revision != head => {
            let (continuation, root) = view.at(revision)?.ok_or(crate::Error::Invalid)?;
            Ok((head, revision, continuation, root))
        }
        _ => {
            let (head, continuation, root) = view.head()?;
            Ok((head, head, continuation, root))
        }
    }
}
/// `at` without the continuation (never read): the head, the revision read and its
/// workspace root.
fn root_at(
    view: &mut ReadView<'_>,
    revision: Option<u64>,
) -> crate::Result<(u64, u64, Option<String>)> {
    let (head, root) = view.head_root()?;
    match revision {
        Some(revision) if revision != head => {
            let root = view.root_at(revision)?.ok_or(crate::Error::Invalid)?;
            Ok((head, revision, root))
        }
        _ => Ok((head, head, root)),
    }
}
/// Where a session's committed head stands: `head`,
/// `phase` (`empty` before the first turn), `stop`/`stop_text` once stopped,
/// `complete`, `accepts_prompt`, `accepts_message` (text alone is taken: it starts a
/// turn, or goes on with one stopped part way), `prompts`, `files`, and for a waiting
/// model step
/// whether its reply is already `recorded` (Continue adopts it without sending) or
/// the provider's `rejection` of it.
pub fn head_on(view: &mut ReadView<'_>) -> Result<Value> {
    let read = view.read(|view| {
        let (head, continuation, root) = view.head()?;
        head_facts(view, head, &continuation, root.as_deref())
    });
    let (head, state, files, recorded, rejection) = read.map_err(view_error)?;
    head_json(head, state.as_ref(), files, recorded, rejection)
}

/// `head_on` and `messages_from` of the head (from message `from` on) out of one read
/// of the head's continuation: a long thread's is megabytes, read and decoded once for
/// both rather than once each.
pub fn head_and_messages(view: &mut ReadView<'_>, from: usize) -> Result<(Value, Value)> {
    let read = view.read(|view| {
        let (head, continuation, root) = view.head()?;
        let facts = head_facts(view, head, &continuation, root.as_deref())?;
        let details = view.app_details_at(head)?;
        // Only to mark reports: a store that cannot list them shows none marked.
        let tasks = view.task_keys().unwrap_or_default();
        Ok((facts, details, tasks))
    });
    let ((head, state, files, recorded, rejection), details, tasks) = read.map_err(view_error)?;
    let status = head_json(head, state.as_ref(), files, recorded, rejection)?;
    let transcript = match state {
        None => None,
        Some(state) => Some(
            state
                .into_transcript()
                .map_err(|_| "unreadable transcript".to_string())?,
        ),
    };
    let history = messages_json(
        view,
        head,
        head,
        transcript.as_ref().map(|t| t.messages.as_slice()),
        details,
        &tasks,
        from,
    )?;
    Ok((status, history))
}

/// What `head_on` reads of the head beside its continuation: the head, its restored
/// state (None before the first turn), its file count, and for a waiting model step
/// whether its reply is recorded and the provider's rejection of it.
#[allow(clippy::type_complexity)]
fn head_facts(
    view: &mut ReadView<'_>,
    head: u64,
    continuation: &[u8],
    root: Option<&str>,
) -> crate::Result<(
    u64,
    Option<TurnContinuation>,
    usize,
    bool,
    Option<(u16, String)>,
)> {
    // A count needs the manifest alone, not each file's size.
    let files = match root {
        Some(root) => view.file_count(root)?,
        None => 0,
    };
    let mut recorded = false;
    let mut rejection = None;
    if head == 0 {
        return Ok((head, None, files, recorded, rejection));
    }
    let Ok(state) = crate::turn::restored(continuation) else {
        return Err(crate::Error::Incompatible);
    };
    if state.control().phase() == Phase::ModelWait {
        for effect in state
            .pending_effects()
            .map_err(|_| crate::Error::Incompatible)?
        {
            if let Effect::Model { id, .. } = effect {
                recorded = view.recorded(&id)?;
                rejection = view.rejection(&id)?;
            }
        }
    }
    Ok((head, Some(state), files, recorded, rejection))
}

/// The head's JSON (`head_on`) from what `head_facts` read.
fn head_json(
    head: u64,
    state: Option<&TurnContinuation>,
    files: usize,
    recorded: bool,
    rejection: Option<(u16, String)>,
) -> Result<Value> {
    let rejection = rejection.map(|(status, detail)| json!({"status": status, "detail": detail}));
    let Some(state) = state else {
        return Ok(json!({
            "head": head, "phase": "empty", "stop": null, "stop_text": null,
            "complete": false, "accepts_prompt": true, "accepts_message": true, "prompts": 0,
            "files": files, "recorded": false, "rejection": null,
        }));
    };
    let phase = state.control().phase();
    let stop = match phase {
        Phase::Stopped(stop) => Some(stop),
        _ => None,
    };
    // Borrowed: a copy of a long thread's whole transcript only to count its prompts
    // was much of a status's time.
    let prompts = state
        .transcript_ref()
        .map_err(|_| "unreadable transcript".to_string())?
        .messages
        .iter()
        .filter(|message| is_prompt(message))
        .count();
    Ok(json!({
        "head": head,
        "phase": phase_name(phase),
        "stop": stop.map(stop_code),
        "stop_text": stop.map(|stop| stop_words(stop, state.step_limit())),
        "complete": stop == Some(Stop::Complete),
        "accepts_prompt": stop == Some(Stop::Complete),
        // A message also goes on with a turn stopped part way (`Driver::takes_message`).
        "accepts_message": match phase {
            Phase::Stopped(stop) => stop == Stop::Complete,
            Phase::Ready | Phase::AfterTools | Phase::FinalReview => true,
            Phase::ModelWait => !recorded && state.transcript_ref().is_ok_and(|t| t.messages.len() > 1),
            _ => false,
        },
        "prompts": prompts,
        "files": files,
        "recorded": recorded,
        "rejection": rejection,
    }))
}
/// What a session is doing, as one stable code (status `activity`), from its status's
/// head fields and `wake` and what its host knows live. While a turn runs: `stopping`
/// (a stop was asked), `waiting_app` (for the app's answer to one of its tools'
/// calls), `model` (a model step), `tools` (its tools) or `running` (between them).
/// Between turns: `blocked` (it needs a person first: `wake.why` says what),
/// `resumable` (`continue` takes it on) or `idle`.
pub fn activity(status: &Value, running: bool, stopping: bool, waiting_app: bool) -> &'static str {
    if running {
        return match status["phase"].as_str() {
            _ if stopping => "stopping",
            _ if waiting_app => "waiting_app",
            Some("model_wait") => "model",
            Some("tools_wait") => "tools",
            _ => "running",
        };
    }
    match status["wake"]["work"].as_str() {
        Some("blocked") => "blocked",
        Some("ready") => "resumable",
        _ => "idle",
    }
}

pub fn messages_on(view: &mut ReadView<'_>, revision: Option<u64>) -> Result<Value> {
    messages_from(view, revision, 0)
}
/// The transcript committed as of `revision` (the head when None) from message `from`
/// on (a screen that holds the ones before): `{head, revision, messages, total,
/// app_details}`, `total` counting them all.
pub fn messages_from(view: &mut ReadView<'_>, revision: Option<u64>, from: usize) -> Result<Value> {
    let (head, revision, continuation, _, raw_details, tasks) = view
        .read(|view| {
            let (head, revision, continuation, root) = at(view, revision)?;
            let details = view.app_details_at(revision)?;
            // Only to mark reports: a store that cannot list them shows none marked.
            let tasks = view.task_keys().unwrap_or_default();
            Ok((head, revision, continuation, root, details, tasks))
        })
        .map_err(|_| no_revision(revision))?;
    let transcript = if revision == 0 {
        None
    } else {
        Some(
            restore(&continuation)?
                .into_transcript()
                .map_err(|_| "unreadable transcript".to_string())?,
        )
    };
    messages_json(
        view,
        head,
        revision,
        transcript.as_ref().map(|t| t.messages.as_slice()),
        raw_details,
        &tasks,
        from,
    )
}

/// `messages_from`'s JSON: the messages (None before the first turn) from `from` on,
/// with the app details on their line.
fn messages_json(
    view: &ReadView<'_>,
    head: u64,
    revision: u64,
    messages: Option<&[Message]>,
    raw_details: Vec<(String, Vec<u8>)>,
    tasks: &[String],
    from: usize,
) -> Result<Value> {
    let (messages, total): (Vec<Value>, usize) = match messages {
        None => (vec![], 0),
        Some(all) => {
            let mut messages = window(all, from);
            annotate_reports(&mut messages, tasks);
            (messages, all.len())
        }
    };
    let details = raw_details.into_iter().map(|(effect, bytes)| {
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| "unreadable private app details".to_string())?;
        Ok(json!({"call":view.call_id(&effect).map_err(view_error)?, "effect":effect, "details":value}))
    }).collect::<Result<Vec<Value>>>()?;
    Ok(
        json!({"head": head, "revision": revision, "messages": messages, "total": total, "app_details": details}),
    )
}
/// The head, the revision read (the head when None) and its conversation.
pub fn transcript_on(
    view: &mut ReadView<'_>,
    revision: Option<u64>,
) -> Result<(u64, u64, Vec<Message>)> {
    let (head, revision, continuation) = view
        .read(|view| {
            let (head, revision, continuation, _) = at(view, revision)?;
            Ok((head, revision, continuation))
        })
        .map_err(|_| no_revision(revision))?;
    if revision == 0 {
        return Ok((head, revision, vec![]));
    }
    let transcript = restore(&continuation)?
        .into_transcript()
        .map_err(|_| "unreadable transcript".to_string())?;
    Ok((head, revision, transcript.messages))
}

/// The whole conversation of the line that leads to the head, as Markdown to read and
/// keep: every prompt, what the model thought (where a reply kept it), said and called,
/// and each result in full. What a compaction folded into a summary is read from just
/// before it (`ReadView::compactions`), so the file holds the messages the model no
/// longer sees, with a line where each summary took their place. It ends with a record
/// line: the revision it was written at (`revision`: the head when None) and a digest
/// of all above it, by which a copy is told from the thread it came of (`check_record`).
pub fn transcript_markdown(
    view: &mut ReadView<'_>,
    title: Option<&str>,
    revision: Option<u64>,
) -> Result<String> {
    let (_, head, now) = transcript_on(view, revision)?;
    // The compactions on the head's line, oldest first, each with the revision on the
    // line before it (what it was made from).
    let made: std::collections::BTreeSet<u64> = view
        .compactions()
        .map_err(view_error)?
        .into_iter()
        .collect();
    let (mut folds, mut newer) = (Vec::new(), None::<u64>);
    view.line_revisions(head, |revision| {
        if let Some(at) = newer.filter(|at| made.contains(at)) {
            folds.push((revision, at));
        }
        newer = Some(revision);
        false
    })
    .map_err(view_error)?;
    folds.reverse();
    let mut page = Page::default();
    // (On one line, whatever the title holds: a saved copy is checked under the title
    // its first line gives, `check_record`.)
    page.out.push_str(&format!(
        "# {}\n\nA Spindle thread, whole: what was asked, thought, said, run and read.\n",
        title
            .map(|title| title.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "Thread".into())
    ));
    // The messages as the last compaction left them: what follows repeats them first.
    let mut left: Vec<Message> = Vec::new();
    for (before, at) in folds {
        // A revision no longer kept (a store made smaller, a thread brought from a file)
        // is said, and what can still be read is written: its summary stands for it.
        let was = transcript_on(view, Some(before)).ok().map(|read| read.2);
        let after = transcript_on(view, Some(at)).ok().map(|read| read.2);
        match &was {
            Some(was) => page.messages(&was[shared(&left, was)..]),
            None => page.note("The messages before this point are no longer kept."),
        }
        match (was, after) {
            (Some(_), Some(after)) => left = after,
            // What it left is known, not what it took the place of: the summary alone
            // is skipped below, and what was kept beside it follows.
            (None, Some(mut after)) => {
                after.truncate(1);
                left = after;
            }
            // What it left is not known: the next stretch is written from its start.
            (_, None) => left.clear(),
        }
        match left.is_empty() {
            true => {
                page.note("Here the history was compacted; what it was left as is no longer kept.")
            }
            false => page.folded(left.first()),
        }
    }
    page.messages(&now[shared(&left, &now)..]);
    // The digest is of all that stands above the record's line, the rule and the blank
    // line before it included: what `head -n -1 FILE | sha256sum` gives of a copy.
    page.out.push_str(RECORD_RULE);
    let digest = digest_of(&page.out);
    page.out.push_str(&format!(
        "{RECORD_LINE}{head} of this thread; SHA-256 of every line above this one: {digest}\n"
    ));
    Ok(page.out)
}

/// What a transcript ends with: a rule, then its record's line, which begins so before
/// the revision it was written at.
const RECORD_RULE: &str = "\n---\n\n";
const RECORD_LINE: &str = "Record: revision ";

fn digest_of(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Whether a saved transcript is this thread's own (`check_record`).
#[derive(Debug, PartialEq)]
pub struct Checked {
    /// The revision its record line names.
    pub revision: u64,
    /// The first line (from 1) that is not what the thread gives there; None: every
    /// line is the thread's.
    pub differs: Option<usize>,
}

/// Checks `saved`, a transcript `transcript_markdown` wrote (its title in its first
/// line, its record in its last), against the thread: written again at the revision it
/// names, under its title, it must come out the same, line for line (line ends aside:
/// a copy that went through Windows has others). A thread that went on since is no
/// matter: the record is of the revision it says.
pub fn check_record(view: &mut ReadView<'_>, saved: &str) -> Result<Checked> {
    let saved = saved.replace("\r\n", "\n");
    let title = saved
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("# "))
        .ok_or("this is no Spindle transcript: its first line is no title")?;
    let record = format!("{RECORD_RULE}{RECORD_LINE}");
    let at = saved.rfind(&record).ok_or(
        "it ends with no record line: it was saved before transcripts had one, or its end \
         was cut off",
    )?;
    let revision: u64 = saved[at + record.len()..]
        .split(' ')
        .next()
        .and_then(|number| number.parse().ok())
        .ok_or("its record line names no revision")?;
    let written = transcript_markdown(view, Some(title), Some(revision))?;
    // Line for line: a copy whose last line lost its end (an editor's doing) is the same
    // transcript still; one with a line more, or fewer, is not.
    let same = written
        .lines()
        .zip(saved.lines())
        .take_while(|(ours, theirs)| ours == theirs)
        .count();
    let differs = (same < written.lines().count().max(saved.lines().count())).then_some(same + 1);
    Ok(Checked { revision, differs })
}

/// How many leading messages `a` and `b` share.
fn shared(a: &[Message], b: &[Message]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

/// A transcript being written (`transcript_markdown`).
#[derive(Default)]
struct Page {
    out: String,
    /// The model's part is being written (its heading is there).
    spindle: bool,
    /// The tool each call id names, for its result's line.
    calls: std::collections::HashMap<String, String>,
}

impl Page {
    fn heading(&mut self, text: &str) {
        self.out.push_str(&format!("\n## {text}\n"));
        self.spindle = false;
    }
    /// What follows is the model's: its heading, once per run of its messages.
    fn model(&mut self) {
        if !self.spindle {
            self.heading("Spindle");
            self.spindle = true;
        }
    }
    fn note(&mut self, text: &str) {
        self.out.push_str(&format!("\n---\n\n*{text}*\n"));
        self.spindle = false;
    }
    /// The line where a compaction took the place of older messages, with its summary
    /// (`first`: the conversation's first message after it).
    fn folded(&mut self, first: Option<&Message>) {
        let summary = first.and_then(|message| {
            message.content.iter().find_map(|block| match block {
                Block::Text { text } => text.strip_prefix(COMPACTED).map(str::trim),
                _ => None,
            })
        });
        match summary {
            Some(summary) => {
                self.note(
                    "From here the model went on from a summary of the messages above \
                     (they no longer fit its context window). The summary:",
                );
                self.fenced("", summary);
            }
            None => self.note(
                "From here the model no longer saw the long tool results above: they were \
                 cleared to make room in its context window.",
            ),
        }
    }
    /// `text` in a code fence longer than any run of backticks it holds.
    fn fenced(&mut self, language: &str, text: &str) {
        let (mut longest, mut run) = (0, 0);
        for byte in text.bytes() {
            run = if byte == b'`' { run + 1 } else { 0 };
            longest = longest.max(run);
        }
        let fence = "`".repeat(longest.max(2) + 1);
        self.out.push_str(&format!(
            "\n{fence}{language}\n{}\n{fence}\n",
            text.trim_end_matches('\n')
        ));
    }
    fn messages(&mut self, messages: &[Message]) {
        for message in messages {
            let thought = crate::protocol::thought_of(&message.content);
            if message.role == "assistant" && !thought.is_empty() {
                self.model();
                let quoted = thought.replace('\n', "\n> ");
                self.out
                    .push_str(&format!("\n> **Thought**\n>\n> {quoted}\n"));
            }
            for block in &message.content {
                match block {
                    Block::Text { text } if message.role == "user" => {
                        if let Some(user) = steered_text(text) {
                            self.heading("You, while it ran");
                            self.out.push_str(&format!("\n{}\n", user.trim()));
                        } else if let Some(summary) = text.strip_prefix(COMPACTED) {
                            self.heading("Summary of earlier messages");
                            self.fenced("", summary.trim());
                        } else if text.starts_with("[task ") {
                            self.heading("A task's report");
                            self.fenced("", text.trim());
                        } else if !text.trim().is_empty() {
                            self.heading("You");
                            let written = crate::driver::unpictured(text).trim();
                            self.out.push_str(&format!("\n{written}\n"));
                        }
                    }
                    Block::Text { text } | Block::PartialStream { text } => {
                        if !text.trim().is_empty() {
                            self.model();
                            self.out.push_str(&format!("\n{}\n", text.trim()));
                        }
                    }
                    Block::ToolUse { id, name, input } => {
                        self.model();
                        self.calls.insert(id.clone(), name.clone());
                        // A command or a file's text as it is; any other input as JSON.
                        let path = input["path"].as_str().unwrap_or_default();
                        let given = |key: &str| input[key].as_str();
                        match (name.as_str(), given("command"), given("content")) {
                            ("bash" | "start_job", Some(command), _) => {
                                self.out.push_str(&format!("\n**Step: {name}**\n"));
                                self.fenced("sh", command);
                            }
                            ("write_file", _, Some(content)) => {
                                self.out
                                    .push_str(&format!("\n**Step: write_file** `{path}`\n"));
                                self.fenced("", content);
                            }
                            ("edit_file", ..) if given("old_string").is_some() => {
                                self.out
                                    .push_str(&format!("\n**Step: edit_file** `{path}`\n"));
                                let marked = |mark: &str, text: &str| {
                                    text.lines()
                                        .map(|line| format!("{mark} {line}\n"))
                                        .collect::<String>()
                                };
                                self.fenced(
                                    "diff",
                                    &format!(
                                        "{}{}",
                                        marked("-", given("old_string").unwrap_or_default()),
                                        marked("+", given("new_string").unwrap_or_default())
                                    ),
                                );
                            }
                            _ => {
                                self.out.push_str(&format!("\n**Step: {name}**\n"));
                                self.fenced("json", &input.to_string());
                            }
                        }
                    }
                    Block::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                        metadata,
                    } => {
                        self.model();
                        let name = self.calls.get(tool_use_id).map_or("step", String::as_str);
                        let mut said = format!("Result of {name}");
                        if *is_error == Some(true) {
                            said.push_str(", failed");
                        }
                        if let Some(code) = metadata.exit_code {
                            said.push_str(&format!(", exit code {code}"));
                        }
                        if let Some(ms) = metadata.duration_ms {
                            said.push_str(&format!(", {:.1} s", ms as f64 / 1000.0));
                        }
                        self.out.push_str(&format!("\n*{said}:*\n"));
                        self.fenced("", content);
                    }
                    Block::ImageReference { path, .. } => {
                        self.out.push_str(&format!("\n*(a picture: {path})*\n"));
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Messages from index `from` on in their JSON form, a `show` result's cards (`display`)
/// included though its call (the message before it) is not.
fn window(messages: &[Message], from: usize) -> Vec<Value> {
    let before = usize::from(from > 0 && from <= messages.len());
    let mut json = Value::Array(
        messages
            .iter()
            .skip(from - before)
            .map(message_json)
            .collect(),
    );
    if before == 1 {
        annotate_display(&mut json);
    }
    let mut json = match json {
        Value::Array(json) => json,
        _ => vec![],
    };
    json.drain(..before);
    json
}
/// The app state committed as of `revision` (the head when None): `{head, revision,
/// state}`.
pub fn state_on(view: &mut ReadView<'_>, revision: Option<u64>) -> Result<Value> {
    let (head, revision, state) = view
        .read(|view| {
            let (head, revision, _) = root_at(view, revision)?;
            Ok((
                head,
                revision,
                view.app_state(crate::view::SCOPE, revision)?,
            ))
        })
        .map_err(|_| no_revision(revision))?;
    let state: Value =
        serde_json::from_slice(&state).map_err(|_| "unreadable app state".to_string())?;
    Ok(json!({"head": head, "revision": revision, "state": state}))
}
fn no_revision(revision: Option<u64>) -> String {
    match revision {
        Some(revision) => format!("revision {revision} is not a committed revision"),
        None => "cannot read the session store".into(),
    }
}
/// The workspace committed at `revision` (the head when None): files with size,
/// content digest and executable bit, symbolic links with their stored target, and
/// empty directories.
pub fn files_on(view: &mut ReadView<'_>, revision: Option<u64>) -> Result<Value> {
    view.read(|view| {
        let (head, revision, root) = root_at(view, revision)?;
        let Some(root) = root else {
            return Ok(json!({"head": head, "revision": revision, "files": [], "links": [], "directories": []}));
        };
        let files: Vec<Value> = view
            .files(&root)?
            .into_iter()
            .map(|file| {
                json!({"path": file.entry.path, "size": file.size, "digest": file.entry.object, "executable": file.entry.executable})
            })
            .collect();
        let tree = view.tree(&root)?;
        let links: Vec<Value> = tree
            .links
            .iter()
            .map(|link| json!({"path": link.path, "target": link.target}))
            .collect();
        Ok(json!({"head": head, "revision": revision, "files": files, "links": links, "directories": tree.directories}))
    })
    .map_err(|_| no_revision(revision))
}
/// The bytes of one workspace file committed at `revision` (the head when None).
pub fn read_on(view: &mut ReadView<'_>, revision: Option<u64>, path: &str) -> Result<Vec<u8>> {
    view.read(|view| {
        let (_, _, root) = root_at(view, revision)?;
        let root = root.ok_or(crate::Error::Invalid)?;
        // Found in the manifest: one file's read never looks at the others.
        let entry = view.entry(&root, path)?.ok_or(crate::Error::Invalid)?;
        view.object(&entry.object)
    })
    .map_err(|_| format!("no file `{path}` in the workspace at that revision"))
}
/// Rewind points among the newest steps, newest first, with what each restores. A
/// rewind re-checks its target in full; the list is cheap enough for every request.
pub fn targets_on(view: &mut ReadView<'_>) -> Result<Vec<Value>> {
    targets_among(view, LISTED_TARGETS)
}
/// Rewind targets among the newest `listed` steps (at most 8192), newest first.
pub fn targets_among(view: &mut ReadView<'_>, listed: usize) -> Result<Vec<Value>> {
    let candidates = view
        .read(|view| view.newest_revisions(listed))
        .map_err(view_error)?;
    Ok(view
        .targets(&candidates)
        .into_iter()
        .map(|(revision, kind)| json!({"revision": revision, "kind": rewind_kind(kind)}))
        .collect())
}

/// Where a stopped turn can go on from (`targets` with `until: "settled"`): its rewind
/// targets newest first, up to and including the newest completed turn; `completed`,
/// false only when the whole history holds no completed turn (its first turn); and
/// `prompt`, the turn's own message: the newest user request, never a compaction
/// summary, a message sent while it ran or a task's report (each turn's request stays
/// verbatim through compaction).
pub fn turn_on(view: &mut ReadView<'_>) -> Result<Value> {
    let (targets, completed, continuation) = view
        .read(|view| {
            let (targets, completed) = view.targets_to_settled()?;
            let (_, continuation, _) = view.head()?;
            Ok((targets, completed, continuation))
        })
        .map_err(view_error)?;
    let prompt = if continuation.is_empty() {
        None
    } else {
        restore(&continuation)?
            .transcript_ref()
            .map_err(|_| "unreadable transcript".to_string())?
            .messages
            .iter()
            .rev()
            .find(|message| is_prompt(message))
            .map(|message| {
                message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        dext_transcript::Block::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
    };
    let targets: Vec<Value> = targets
        .into_iter()
        .map(|(revision, kind)| json!({"revision": revision, "kind": rewind_kind(kind)}))
        .collect();
    // (As it was written: without the engine's line for its pictures.)
    let prompt = prompt.as_deref().map(crate::driver::unpictured);
    Ok(json!({"targets": targets, "completed": completed, "prompt": prompt}))
}

/// A task's short name, from its key (a call's id, or `app:` and an app's own id): as a
/// native host names the task's directory, and as events and `tasks` name it.
pub fn task_name(task: &str) -> String {
    Sha256::digest(task.as_bytes())[..10]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Adds `report: {task, state}` to each task report among `messages` (the message a
/// session reads when one of its `tasks` ends: `[task KEY: finished|failed|stopped]`,
/// then the task's answer), `task` being its short name, so screens show it as the
/// task's and not as something the user wrote.
pub fn annotate_reports(messages: &mut [Value], tasks: &[String]) {
    for message in messages
        .iter_mut()
        .filter(|message| message["role"] == "user")
    {
        for block in message["content"].as_array_mut().into_iter().flatten() {
            let report = (block["type"] == "text")
                .then(|| block["text"].as_str())
                .flatten()
                .and_then(|text| report_head(text, tasks))
                .map(|(task, state)| json!({"task": task_name(task), "state": state}));
            if let Some(report) = report {
                block["report"] = report;
            }
        }
    }
}

/// The task and state a report's first line names, when it is one of `tasks`.
fn report_head<'a>(text: &'a str, tasks: &[String]) -> Option<(&'a str, &'a str)> {
    let head = text
        .strip_prefix("[task ")?
        .split('\n')
        .next()?
        .strip_suffix(']')?;
    let (task, state) = head.rsplit_once(": ")?;
    (matches!(state, "finished" | "failed" | "stopped") && tasks.iter().any(|known| known == task))
        .then_some((task, state))
}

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
/// The cards of a `show` result (its `display:` line), or None.
pub fn display_of(content: &str) -> Option<Value> {
    let line = content.lines().last()?.strip_prefix(DISPLAY)?;
    let items: Value = serde_json::from_str(line).ok()?;
    items
        .as_array()?
        .iter()
        .all(|item| item["path"].is_string() && item["kind"].is_string())
        .then_some(items)
}
/// Adds `display` (the cards) to each successful `show` result among `messages` (the
/// transcript's JSON form or `api::message_json`'s: blocks `tool_use` {id, name} and
/// `tool_result` {tool_use_id, content, is_error}).
pub fn annotate_display(messages: &mut Value) {
    let Some(messages) = messages.as_array_mut() else {
        return;
    };
    let blocks = |message: &Value| message["content"].as_array().cloned().unwrap_or_default();
    let shown: Vec<String> = messages
        .iter()
        .flat_map(blocks)
        .filter(|block| block["type"] == "tool_use" && block["name"] == "show")
        .filter_map(|block| block["id"].as_str().map(String::from))
        .collect();
    if shown.is_empty() {
        return;
    }
    for message in messages {
        for block in message["content"].as_array_mut().into_iter().flatten() {
            if block["type"] == "tool_result"
                && block["is_error"] != true
                && block["tool_use_id"]
                    .as_str()
                    .is_some_and(|id| shown.iter().any(|shown| shown == id))
                && let Some(items) = block["content"].as_str().and_then(display_of)
            {
                block["display"] = items;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_keeps_the_cards_of_a_show_result_whose_call_is_before_it() {
        let message = |value: Value| serde_json::from_value::<Message>(value).unwrap();
        let messages = [
            message(json!({"role": "user", "content": [{"type": "text", "text": "show it"}]})),
            message(
                json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "show", "input": {"paths": ["a.md"]}}]}),
            ),
            message(
                json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1",
                "content": format!("Shown.\n{DISPLAY}[{{\"path\":\"a.md\",\"kind\":\"markdown\"}}]")}]}),
            ),
        ];
        let whole = window(&messages, 0);
        let mut all = Value::Array(whole.clone());
        annotate_display(&mut all);
        let from = window(&messages, 2);
        assert_eq!(from.len(), 1);
        assert_eq!(from[0], all[2], "the result as the whole history gives it");
        assert!(from[0]["content"][0]["display"].is_array(), "{}", from[0]);
        assert!(window(&messages, 3).is_empty());
        assert!(window(&messages, 9).is_empty());
    }
}
