//! The `spindle` command line as a caller (person or agent) uses it, against a scripted
//! loopback provider (no paid calls): `--json` results with the way on, what the model
//! is told (the workspace it starts with, exit codes and stderr, searching retained
//! output, a job's server), reading a session another process runs, `diff` as a patch,
//! and a provider no connection reaches (nothing sent, nothing uncertain).
#![cfg(target_os = "linux")]
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

/// What the scripted model answers, request by request: tool calls, or a final text.
enum Step {
    Calls(Vec<(&'static str, Value)>),
    Say(&'static str),
}

/// The provider's script and every request body it was sent.
#[derive(Clone, Default)]
struct Provider {
    steps: Arc<Mutex<VecDeque<Step>>>,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Provider {
    /// Serves `steps` in order on a loopback port.
    fn start(steps: Vec<Step>) -> (Self, u16) {
        let provider = Self {
            steps: Arc::new(Mutex::new(steps.into())),
            seen: Arc::default(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let serving = provider.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let provider = serving.clone();
                std::thread::spawn(move || provider.answer(stream));
            }
        });
        (provider, port)
    }

    fn answer(&self, mut stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let (mut first, mut length) = (String::new(), 0);
        if reader.read_line(&mut first).is_err() {
            return;
        }
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        if reader.read_exact(&mut body).is_err() || !first.starts_with("POST") {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let count = request["messages"].as_array().map_or(0, Vec::len);
        self.seen.lock().unwrap().push(request.clone());
        let step = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Step::Say("(no more steps)"));
        let chunk = |delta: Value, finish: Value| {
            json!({"id": "x", "object": "chat.completion.chunk", "model": request["model"],
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
        };
        let chunks = match step {
            Step::Calls(calls) => {
                let calls: Vec<Value> = calls
                    .into_iter()
                    .enumerate()
                    .map(|(index, (name, arguments))| {
                        json!({"index": index, "id": format!("call_{count}_{index}"), "type": "function",
                            "function": {"name": name, "arguments": arguments.to_string()}})
                    })
                    .collect();
                vec![
                    chunk(
                        json!({"role": "assistant", "tool_calls": calls}),
                        Value::Null,
                    ),
                    chunk(json!({}), json!("tool_calls")),
                ]
            }
            Step::Say(text) => vec![
                chunk(json!({"role": "assistant", "content": text}), Value::Null),
                chunk(json!({}), json!("stop")),
            ],
        };
        // Every reply reasons first, in the field a local server streams it under: kept
        // only by a thread that shows thinking.
        let mut out = format!(
            "data: {}\n\n",
            chunk(
                json!({"role": "assistant", "reasoning_content": "weighing it"}),
                Value::Null
            )
        );
        for chunk in chunks {
            out.push_str(&format!("data: {chunk}\n\n"));
        }
        out.push_str("data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n");
        out.push_str("data: [DONE]\n\n");
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
            out.len()
        );
    }

    /// The text of tool result `index` (in call order) in request `request`.
    fn tool_result(&self, request: usize, index: usize) -> String {
        let seen = self.seen.lock().unwrap();
        let results: Vec<String> = seen[request]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .map(|message| message["content"].as_str().unwrap_or_default().to_string())
            .collect();
        let before: usize = seen[..request]
            .iter()
            .map(|request| {
                request["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|message| message["role"] == "tool")
                    .count()
            })
            .max()
            .unwrap_or(0);
        results[before + index].clone()
    }
}

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("spindle-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    root
}

/// `spindle` with a fake home and every provider request sent to `port`.
fn spindle(root: &Path, port: u16, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spindle"))
        .current_dir(root)
        .args(args)
        .env("HOME", root.join("home"))
        .env("DEXT_HOME", root.join("home/.dext"))
        .env("DEXT_BASE_URL", format!("http://127.0.0.1:{port}"))
        .env_remove("SPINDLE_DIR")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("ANTHROPIC_BASE_URL")
        .env_remove("SPINDLE_CODE_POLICY")
        .output()
        .unwrap()
}

/// `spindle` as `spindle` runs it, with the provider's address given whole.
fn spindle_at(root: &Path, base: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spindle"))
        .current_dir(root)
        .args(args)
        .env("HOME", root.join("home"))
        .env("DEXT_HOME", root.join("home/.dext"))
        .env("DEXT_BASE_URL", base)
        .env_remove("SPINDLE_DIR")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("ANTHROPIC_BASE_URL")
        .env_remove("SPINDLE_CODE_POLICY")
        .output()
        .unwrap()
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "not JSON:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn a_delegated_turn_is_driven_and_read_back_through_the_command_line() {
    let root = scratch("turn");
    let project = root.join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/app.py"), "print('hello')\n").unwrap();
    std::fs::write(project.join("README.md"), "# app\n").unwrap();
    let noisy =
        "seq 1 3000 | sed 's/$/ compiling/'; echo 'error[E0308]: mismatched types'; seq 1 50";
    let (provider, port) = Provider::start(vec![
        Step::Calls(vec![
            ("bash", json!({"command": "echo out; echo err >&2; exit 3"})),
            (
                "bash",
                json!({"command": "echo started; sleep 5", "timeout": 1}),
            ),
            ("bash", json!({"command": noisy})),
            (
                "edit_file",
                json!({"path": "src/app.py", "old_string": "hello", "new_string": "hello, world"}),
            ),
            ("bash", json!({"command": "whoami; ls src"})),
        ]),
        Step::Say("Edited src/app.py."),
    ]);
    let project_arg = project.to_string_lossy().into_owned();
    let output = spindle(
        &root,
        port,
        &[
            "new",
            "--provider",
            "local",
            "--import",
            &project_arg,
            "--json",
            "--dir",
            "s1",
            "Greet the world.",
        ],
    );
    let result = json_of(&output);
    assert!(output.status.success(), "{result}");
    assert_eq!(result["complete"], true, "{result}");
    assert_eq!(result["answer"], "Edited src/app.py.");
    assert_eq!(result["next"], "say");
    // The narration went to stderr, the result alone to stdout.
    assert!(String::from_utf8_lossy(&output.stderr).contains("> Greet the world."));

    let first = provider.seen.lock().unwrap()[0].clone();
    let tools: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert!(!tools.contains(&"spindle_source") && !tools.contains(&"spindle_install"));
    let prompt = first["messages"][1]["content"].as_str().unwrap();
    assert!(
        prompt.starts_with("Greet the world.\n\n[The workspace this thread starts with: 2 file(s)"),
        "{prompt}"
    );
    assert!(
        prompt.contains("\nREADME.md  6 bytes\nsrc/app.py  15 bytes"),
        "{prompt}"
    );
    let system = first["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.contains(" Commands have bash with the usual Unix tools"),
        "{system}"
    );
    assert!(!system.contains("  Commands have"), "{system}");

    // What the model was told about each call.
    let failed = provider.tool_result(1, 0);
    assert!(
        failed.contains("out\n[stderr]\nerr\n\n[exit status 3]"),
        "{failed}"
    );
    let timed_out = provider.tool_result(1, 1);
    assert!(
        timed_out.contains("ran past its 1 s timeout") && timed_out.contains("start_job"),
        "{timed_out}"
    );
    let noisy_result = provider.tool_result(1, 2);
    let artifact = noisy_result
        .split("artifact=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("retained output named")
        .to_string();
    let isolated = provider.tool_result(1, 4).starts_with("spindle\n");

    // Read back without the model: the final answer, status, a file at a revision,
    // and the turn's changes as a patch.
    let last = spindle(&root, port, &["--dir", "s1", "log", "--last"]);
    assert_eq!(
        String::from_utf8_lossy(&last.stdout),
        "Edited src/app.py.\n"
    );
    let status = json_of(&spindle(&root, port, &["status", "--dir", "s1", "--json"]));
    assert_eq!(status["next"], "say");
    assert_eq!(status["running"], false);
    assert_eq!(status["complete"], true);
    let before = spindle(
        &root,
        port,
        &["--dir", "s1", "cat", "--revision", "1", "src/app.py"],
    );
    assert_eq!(String::from_utf8_lossy(&before.stdout), "print('hello')\n");
    let patch = spindle(&root, port, &["--dir", "s1", "diff"]);
    let patch = String::from_utf8_lossy(&patch.stdout).into_owned();
    assert!(
        patch.contains("--- a/src/app.py\n+++ b/src/app.py\n@@ -1 +1 @@\n-print('hello')\n+print('hello, world')\n"),
        "{patch}"
    );
    let stat = json_of(&spindle(&root, port, &["--dir", "s1", "diff", "--json"]));
    assert_eq!(stat["files"][0]["path"], "src/app.py");
    assert_eq!(stat["files"][0]["added"], 1);

    // Searching and tailing the retained output, as a later turn's model does.
    let (provider, port) = Provider::start(vec![
        Step::Calls(vec![
            (
                "read_output",
                json!({"artifact": artifact, "find": "error["}),
            ),
            ("read_output", json!({"artifact": artifact, "tail": 12})),
            ("read_output", json!({"artifact": &artifact[..8]})),
        ]),
        Step::Say("Found it."),
    ]);
    let again = spindle(&root, port, &["--dir", "s1", "say", "Where did it fail?"]);
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    let found = provider.tool_result(1, 0);
    assert!(
        found.contains(": error[E0308]: mismatched types\n[1 of 1 line(s) holding `error[`"),
        "{found}"
    );
    let at: usize = found
        .trim_start_matches('@')
        .split(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(at > 30_000);
    assert!(provider.tool_result(1, 1).contains("49\n50\n"));
    assert!(provider.tool_result(1, 2).contains("whole 64-hex digest"));
    if isolated {
        // Sandboxed: no bytecode written into the workspace by Python.
        let files = json_of(&spindle(&root, port, &["--dir", "s1", "files", "--json"]));
        assert!(
            files["files"]
                .as_array()
                .unwrap()
                .iter()
                .all(|file| !file["path"].as_str().unwrap().contains("__pycache__"))
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_provider_no_connection_reaches_is_told_and_nothing_counts_as_uncertain() {
    let root = scratch("unreached");
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let output = spindle(
        &root,
        closed,
        &["--dir", "s1", "new", "--provider", "local", "hello"],
    );
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        said.contains("could not connect to the provider") && said.contains("Nothing was sent"),
        "{said}"
    );
    let status = json_of(&spindle(
        &root,
        closed,
        &["--dir", "s1", "status", "--json"],
    ));
    assert_eq!(status["usage"]["uncertain_calls"], 0, "{status}");
    assert_eq!(status["usage"]["refused_calls"], 1, "{status}");
    assert_eq!(status["unresolved"], 0, "{status}");
    let _ = std::fs::remove_dir_all(root);
}

/// A server on this computer named `localhost` in its address is reached: the provider
/// list calls such an address local and ready, and the transport once refused it after
/// the request was recorded as sent ("may have been billed").
#[test]
fn a_provider_at_localhost_by_name_is_reached() {
    let root = scratch("localhost");
    let (provider, port) = Provider::start(vec![Step::Say("hello back")]);
    let output = spindle_at(
        &root,
        &format!("http://localhost:{port}"),
        &["--dir", "s1", "new", "--provider", "local", "hello"],
    );
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert_eq!(provider.seen.lock().unwrap().len(), 1);
    let status = json_of(&spindle_at(
        &root,
        &format!("http://localhost:{port}"),
        &["--dir", "s1", "status", "--json"],
    ));
    assert_eq!(status["usage"]["uncertain_calls"], 0, "{status}");
    assert_eq!(status["unresolved"], 0, "{status}");
    let _ = std::fs::remove_dir_all(root);
}

/// An address no model request may go to (plain HTTP on another machine) is refused
/// before the request is recorded: nothing counts as sent or uncertain, and with the
/// address corrected the thread goes on.
#[test]
fn an_address_no_request_goes_to_is_refused_before_anything_is_recorded_as_sent() {
    let root = scratch("address");
    let (provider, port) = Provider::start(vec![Step::Say("hello back")]);
    let elsewhere = "http://192.0.2.7:9";
    let output = spindle_at(
        &root,
        elsewhere,
        &["--dir", "s1", "new", "--provider", "local", "hello"],
    );
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        said.contains("not one a model request is sent to")
            && said.contains("Nothing was sent")
            && said.contains("run `spindle retry`"),
        "{said}"
    );
    assert!(!said.contains("unknown outcome"), "{said}");
    let status = json_of(&spindle_at(
        &root,
        elsewhere,
        &["--dir", "s1", "status", "--json"],
    ));
    assert_eq!(status["usage"]["calls"], 0, "{status}");
    assert_eq!(status["usage"]["uncertain_calls"], 0, "{status}");
    assert_eq!(status["usage"]["refused_calls"], 0, "{status}");
    assert_eq!(status["unresolved"], 0, "{status}");
    assert_eq!(
        status["why"], "the next model request was prepared and never sent",
        "{status}"
    );
    // Asked again with the address as it was, it is refused the same way, and Retry
    // says there is nothing to ask again (the address is the one it was prepared for).
    let again = spindle_at(&root, elsewhere, &["--dir", "s1", "continue"]);
    assert!(
        String::from_utf8_lossy(&again.stderr).contains("not one a model request is sent to"),
        "{again:?}"
    );
    let early = spindle_at(&root, elsewhere, &["--dir", "s1", "retry"]);
    assert!(
        String::from_utf8_lossy(&early.stderr).contains("was never sent"),
        "{early:?}"
    );
    // The address corrected: Continue will not send what was prepared for the other
    // address, and says what does; Retry prepares it again and the thread goes on.
    let here = format!("http://127.0.0.1:{port}");
    let held = spindle_at(&root, &here, &["--dir", "s1", "continue"]);
    let said = String::from_utf8_lossy(&held.stderr);
    assert!(
        said.contains("endpoint changed") && said.contains("`spindle retry` prepares it again"),
        "{said}"
    );
    assert_eq!(provider.seen.lock().unwrap().len(), 0);
    let retried = spindle_at(&root, &here, &["--dir", "s1", "retry"]);
    assert!(
        retried.status.success(),
        "{}",
        String::from_utf8_lossy(&retried.stderr)
    );
    assert_eq!(provider.seen.lock().unwrap().len(), 1);
    let status = json_of(&spindle_at(
        &root,
        &here,
        &["--dir", "s1", "status", "--json"],
    ));
    assert_eq!(status["complete"], true, "{status}");
    assert_eq!(status["usage"]["calls"], 1, "{status}");
    assert_eq!(status["usage"]["uncertain_calls"], 0, "{status}");
    assert_eq!(status["unresolved"], 0, "{status}");
    let _ = std::fs::remove_dir_all(root);
}

/// `--max-steps` sets the model requests a turn makes before it pauses: at the pause the
/// command line says how many and how to go on, `continue` gives as many again, and
/// `continue --max-steps none` goes on to the turn's end.
#[test]
fn a_turn_pauses_at_max_steps_and_continue_goes_on_under_what_it_is_given() {
    let root = scratch("steps");
    let read = |n: usize| Step::Calls(vec![("read_file", json!({"path": format!("n{n}.txt")}))]);
    let mut steps: Vec<Step> = (0..7).map(read).collect();
    steps.push(Step::Say("read them all"));
    let (provider, port) = Provider::start(steps);
    let said = |output: &Output| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    };
    let refused = spindle(
        &root,
        port,
        &[
            "--dir",
            "s1",
            "new",
            "--provider",
            "local",
            "--max-steps",
            "many",
            "go",
        ],
    );
    assert_eq!(refused.status.code(), Some(2), "{}", said(&refused));
    assert!(said(&refused).contains("--max-steps must be a whole number"));
    let first = spindle(
        &root,
        port,
        &[
            "--dir",
            "s1",
            "new",
            "--provider",
            "local",
            "--max-steps",
            "3",
            "go",
        ],
    );
    let text = said(&first);
    assert!(
        text.contains(
            "step limit reached (the turn pauses every 3 model requests; nothing failed, and continuing it goes on)"
        ) && text.contains("`spindle continue`"),
        "{text}"
    );
    assert_eq!(provider.seen.lock().unwrap().len(), 3);
    let status = json_of(&spindle(&root, port, &["--dir", "s1", "status", "--json"]));
    assert_eq!(status["next"], "continue", "{status}");
    assert_eq!(status["complete"], false, "{status}");
    assert_eq!(status["unresolved"], 0, "{status}");
    // A new message is not taken at a pause, and is told how the turn goes on.
    let early = spindle(&root, port, &["--dir", "s1", "say", "and then?"]);
    assert!(!early.status.success());
    assert!(
        said(&early).contains("paused at its step limit; run `spindle continue` to go on"),
        "{}",
        said(&early)
    );
    assert_eq!(provider.seen.lock().unwrap().len(), 3);
    // As many again.
    let second = spindle(&root, port, &["--dir", "s1", "continue"]);
    assert!(
        said(&second).contains("Continuing past the step limit with 3 more steps"),
        "{}",
        said(&second)
    );
    assert_eq!(provider.seen.lock().unwrap().len(), 6);
    // And with none, to its end.
    let third = spindle(
        &root,
        port,
        &["--dir", "s1", "continue", "--max-steps", "none"],
    );
    let text = said(&third);
    assert!(third.status.success(), "{text}");
    assert!(text.contains("pause there no more"), "{text}");
    assert_eq!(provider.seen.lock().unwrap().len(), 8);
    let status = json_of(&spindle(&root, port, &["--dir", "s1", "status", "--json"]));
    assert_eq!(status["complete"], true, "{status}");
    let _ = std::fs::remove_dir_all(root);
}

/// A chat server's reasoning is kept only by a thread that shows thinking: by default
/// none of it is stored (the thread is no larger for it), with `--show-thinking` each
/// reply's is, to be read (`log --json`, `log --full`) and never sent back; and
/// `--no-show-thinking` stops keeping it. `log --full` is the thread whole: the prompt,
/// the thought, the step with its input and its result in full.
#[test]
fn a_chat_servers_reasoning_is_kept_only_by_a_thread_that_shows_thinking() {
    let root = scratch("thinking");
    std::fs::create_dir_all(root.join("project")).unwrap();
    std::fs::write(root.join("project/notes.txt"), "line one\nline two\n").unwrap();
    let read = || Step::Calls(vec![("read_file", json!({"path": "notes.txt"}))]);
    let (provider, port) = Provider::start(vec![
        read(),
        Step::Say("first done"),
        read(),
        Step::Say("second done"),
        Step::Say("third done"),
    ]);
    let text = |output: &Output| String::from_utf8_lossy(&output.stdout).into_owned();
    let run = |args: &[&str]| {
        let output = spindle(&root, port, args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    // By default: nothing of it in the thread.
    run(&[
        "--dir",
        "s1",
        "new",
        "--provider",
        "local",
        "--import",
        "project",
        "read the notes",
    ]);
    let plain = text(&run(&["--dir", "s1", "--json", "log"]));
    assert!(
        plain.contains("first done") && !plain.contains("weighing it"),
        "{plain}"
    );
    let whole = text(&run(&["--dir", "s1", "log", "--full"]));
    assert!(
        !whole.contains("Thought") && !whole.contains("weighing it"),
        "{whole}"
    );
    let saved = |session: &str| -> Value {
        serde_json::from_slice(&std::fs::read(root.join(session).join("session.json")).unwrap())
            .unwrap()
    };
    assert!(
        saved("s1").get("show_thinking").is_none(),
        "{}",
        saved("s1")
    );
    // Shown: each reply's reasoning is kept with it, and none is sent back.
    run(&[
        "--dir",
        "s2",
        "new",
        "--provider",
        "local",
        "--import",
        "project",
        "--show-thinking",
        "read the notes",
    ]);
    let kept = json_of(&run(&["--dir", "s2", "--json", "log"]));
    let thoughts = kept["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().unwrap())
        .filter(|block| block["type"] == "thinking" && block["text"] == "weighing it")
        .count();
    assert_eq!(thoughts, 2, "{kept}");
    assert_eq!(saved("s2")["show_thinking"], true);
    {
        let seen = provider.seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert!(!seen[3].to_string().contains("weighing it"), "{}", seen[3]);
        assert!(
            !seen[3].to_string().contains("reasoning_content"),
            "{}",
            seen[3]
        );
    }
    let whole = text(&run(&["--dir", "s2", "log", "--full"]));
    let at = |part: &str| {
        whole
            .find(part)
            .unwrap_or_else(|| panic!("no `{part}` in:\n{whole}"))
    };
    assert!(at("## You") < at("read the notes"));
    assert!(at("read the notes") < at("## Spindle"));
    assert!(at("> **Thought**") < at("> weighing it"));
    assert!(at("> weighing it") < at("**Step: read_file**"));
    assert!(at("**Step: read_file**") < at("{\"path\":\"notes.txt\"}"));
    assert!(at("*Result of read_file") < at("line one"));
    assert!(at("line two") < at("second done"));
    assert_eq!(whole.matches("## Spindle").count(), 1, "{whole}");
    let json = json_of(&run(&["--dir", "s2", "--json", "log", "--full"]));
    assert_eq!(json["text"], whole);
    // It ends with its record (the revision it is of, a digest of all above it), and a
    // saved copy is checked against the thread: its own, or said to differ and from
    // which line. An earlier revision's is that thread's too, written again or checked.
    let head = json["head"].as_u64().unwrap();
    assert!(
        whole.lines().last().unwrap().starts_with(&format!(
            "Record: revision {head} of this thread; SHA-256 of every line above this one: "
        )),
        "{whole}"
    );
    std::fs::write(root.join("whole.md"), &whole).unwrap();
    let checked = spindle(&root, port, &["--dir", "s2", "log", "--check", "whole.md"]);
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&checked.stdout),
        format!("whole.md is this thread's whole transcript at revision {head}.\n")
    );
    let as_json = json_of(&spindle(
        &root,
        port,
        &["--dir", "s2", "--json", "log", "--check", "whole.md"],
    ));
    assert_eq!(
        as_json,
        json!({"matches": true, "revision": head, "line": null})
    );
    std::fs::write(root.join("altered.md"), whole.replace("line two", "line 2")).unwrap();
    let altered = spindle(
        &root,
        port,
        &["--dir", "s2", "log", "--check", "altered.md"],
    );
    assert_eq!(altered.status.code(), Some(1));
    let line = whole
        .lines()
        .position(|line| line.contains("line two"))
        .unwrap()
        + 1;
    assert!(
        String::from_utf8_lossy(&altered.stderr).contains(&format!(
            "altered.md is not this thread's transcript at revision {head}: it differs from line {line} on"
        )),
        "{}",
        String::from_utf8_lossy(&altered.stderr)
    );
    let earlier = text(&run(&["--dir", "s2", "log", "--full", "--revision", "2"]));
    assert!(
        earlier.len() < whole.len() && earlier.contains("Record: revision 2 of this thread"),
        "{earlier}"
    );
    std::fs::write(root.join("earlier.md"), &earlier).unwrap();
    assert!(
        spindle(
            &root,
            port,
            &["--dir", "s2", "log", "--check", "earlier.md"]
        )
        .status
        .success()
    );
    // It checks one file and takes nothing else; a file that is no transcript is said.
    let both = spindle(
        &root,
        port,
        &["--dir", "s2", "log", "--check", "whole.md", "--full"],
    );
    assert_eq!(both.status.code(), Some(2));
    std::fs::write(root.join("notes.md"), "some notes\n").unwrap();
    let none = spindle(&root, port, &["--dir", "s2", "log", "--check", "notes.md"]);
    assert_eq!(none.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&none.stderr).contains("this is no Spindle transcript"));
    // Turned off again: the next reply's is not kept; what was kept stays.
    run(&["--dir", "s2", "say", "--no-show-thinking", "and again"]);
    assert!(
        saved("s2").get("show_thinking").is_none(),
        "{}",
        saved("s2")
    );
    let after = text(&run(&["--dir", "s2", "--json", "log"]));
    assert!(after.contains("third done"));
    assert_eq!(after.matches("weighing it").count(), 2, "{after}");
    let _ = std::fs::remove_dir_all(root);
}

/// `spindle compact` compacts a session's history now, between turns: it says what it
/// came to, the next message goes on from the summary, and the whole thread still reads
/// in full. With too little to fold it says so, fails, and changes nothing.
#[test]
fn compact_folds_the_history_when_asked_and_says_when_there_is_too_little() {
    let root = scratch("compact");
    let long = |tag: &str| -> &'static str {
        Box::leak(format!("{tag} {}", "lorem ipsum dolor sit amet ".repeat(1200)).into_boxed_str())
    };
    let (provider, port) = Provider::start(vec![
        Step::Say("short"),
        Step::Say(long("first")),
        Step::Say(long("second")),
        Step::Say(long("third")),
        Step::Say(long("fourth")),
        Step::Say("went on"),
    ]);
    let said = |output: &Output| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    };
    let run = |args: &[&str]| {
        let output = spindle(&root, port, args);
        assert!(output.status.success(), "{args:?}: {}", said(&output));
        output
    };
    run(&[
        "--dir",
        "s1",
        "new",
        "--provider",
        "local",
        "--compaction",
        "digest",
        "hello",
    ]);
    // One short turn: nothing to fold.
    let head = json_of(&run(&["--dir", "s1", "status", "--json"]))["head"].clone();
    let little = spindle(&root, port, &["--dir", "s1", "compact"]);
    assert!(!little.status.success());
    assert!(
        said(&little).contains("too little history to compact"),
        "{}",
        said(&little)
    );
    assert_eq!(
        json_of(&run(&["--dir", "s1", "status", "--json"]))["head"],
        head
    );
    for prompt in ["one", "two", "three", "four"] {
        run(&["--dir", "s1", "say", prompt]);
    }
    let before = json_of(&run(&["--dir", "s1", "--json", "log"])).to_string();
    assert!(before.contains("first lorem"));
    let compacted = run(&["--dir", "s1", "compact"]);
    assert!(
        said(&compacted).contains("compacted earlier history"),
        "{}",
        said(&compacted)
    );
    let after = json_of(&run(&["--dir", "s1", "--json", "log"])).to_string();
    assert!(
        !after.contains(long("first").trim_end()),
        "the head still holds the first reply whole"
    );
    let whole =
        String::from_utf8_lossy(&run(&["--dir", "s1", "log", "--full"]).stdout).into_owned();
    for part in ["first", "second", "third", "fourth"] {
        assert_eq!(whole.matches(long(part).trim_end()).count(), 1, "{part}");
    }
    assert_eq!(whole.matches("went on from a summary").count(), 1);
    // No model was asked for a digest; the thread goes on.
    assert_eq!(provider.seen.lock().unwrap().len(), 5);
    run(&["--dir", "s1", "say", "and now"]);
    assert_eq!(provider.seen.lock().unwrap().len(), 6);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn command_lines_spindle_cannot_take_change_nothing() {
    let root = scratch("args");
    let (provider, port) = Provider::start(vec![]);
    let run = |args: &[&str]| spindle(&root, port, args);
    // Help anywhere is help: nothing is created or sent.
    let help = run(&["--dir", "s1", "new", "--provider", "local", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("new --provider ID"));
    assert!(!root.join("s1").exists());
    for (args, says) in [
        (
            &[
                "--dir",
                "s1",
                "new",
                "--provider",
                "local",
                "--modle",
                "x",
                "hi",
            ][..],
            "unknown option `--modle`",
        ),
        (
            &["--dir", "s1", "status", "--model", "x"][..],
            "`--model` does not apply to `status`",
        ),
        (&["--dir", "s1", "status", "now"][..], "unexpected `now`"),
        (
            &["--dir", "s1", "doctor", "--json"][..],
            "--json is not offered for `doctor`",
        ),
        (
            &["--dir", "s1", "new", "--provider", "local"][..],
            "a PROMPT is required",
        ),
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(says),
            "{args:?}"
        );
    }
    assert!(provider.seen.lock().unwrap().is_empty());
    // Steering or stopping a session nothing runs says so.
    let (provider, port) = Provider::start(vec![Step::Say("hi")]);
    assert!(
        spindle(
            &root,
            port,
            &["--dir", "s1", "new", "--provider", "local", "hi"]
        )
        .status
        .success()
    );
    let steer = spindle(&root, port, &["--dir", "s1", "steer", "also this"]);
    assert_eq!(steer.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&steer.stderr).contains("no turn is running"));
    // A prompt from standard input.
    let mut child = Command::new(env!("CARGO_BIN_EXE_spindle"))
        .current_dir(&root)
        .args(["--dir", "s1", "say", "-"])
        .env("HOME", root.join("home"))
        .env("DEXT_HOME", root.join("home/.dext"))
        .env("DEXT_BASE_URL", format!("http://127.0.0.1:{port}"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"a prompt\nover two lines")
        .unwrap();
    assert!(child.wait().unwrap().success());
    let seen = provider.seen.lock().unwrap();
    let last = seen.last().unwrap()["messages"].as_array().unwrap().clone();
    assert!(
        last.iter()
            .any(|message| message["content"] == "a prompt\nover two lines")
    );
    drop(seen);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn init_says_what_a_new_install_has_and_writes_a_unit_only_when_asked() {
    let root = scratch("init");
    let config = root.join("home/config");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_spindle"))
            .current_dir(&root)
            .args(args)
            .env("HOME", root.join("home"))
            .env("DEXT_HOME", root.join("home/.dext"))
            .env("XDG_CONFIG_HOME", &config)
            .env_remove("SPINDLE_DIR")
            .env_remove("DEXT_CGROUP_DELEGATED")
            .output()
            .unwrap()
    };
    let text = |output: &Output| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    };
    // What it has and what to run next; nothing is written.
    let told = run(&["--dir", "host", "init"]);
    let said = text(&told);
    assert!(told.status.success(), "{said}");
    assert!(said.starts_with("spindle "), "{said}");
    for check in ["sandbox", "memory", "providers"] {
        assert!(
            said.lines().any(|line| {
                let mut words = line.split_whitespace();
                matches!(words.next(), Some("ok" | "warn")) && words.next() == Some(check)
            }),
            "{check}: {said}"
        );
    }
    assert!(said.contains("no delegated cgroup here"), "{said}");
    assert!(said.contains("spindle --dir host serve"), "{said}");
    assert!(
        !root.join("host").exists() && !config.exists(),
        "nothing made"
    );
    // Asked for the unit: `serve` for this host by this binary, its options as given.
    let unit = config.join("systemd/user/spindle.service");
    let made = run(&["--dir", "my host", "init", "--service", "--port", "9000"]);
    assert!(made.status.success(), "{}", text(&made));
    let written = std::fs::read_to_string(&unit).unwrap();
    let command = format!(
        "ExecStart={} --dir \"{}\" serve --port 9000",
        Path::new(env!("CARGO_BIN_EXE_spindle"))
            .canonicalize()
            .unwrap()
            .display(),
        root.canonicalize().unwrap().join("my host").display()
    );
    assert!(written.lines().any(|line| line == command), "{written}");
    assert!(written.contains("Delegate=yes\nEnvironment=DEXT_CGROUP_DELEGATED=1\n"));
    let said = text(&made);
    for told in [
        "systemctl --user enable --now spindle",
        "loginctl enable-linger",
        "pairing.key",
    ] {
        assert!(said.contains(told), "{told}: {said}");
    }
    // One that is there stays unless told; options `serve` would refuse write nothing.
    let again = run(&["--dir", "other", "init", "--service"]);
    assert_eq!(again.status.code(), Some(1));
    assert!(text(&again).contains("exists: `--force` replaces it"));
    assert_eq!(std::fs::read_to_string(&unit).unwrap(), written);
    let refused = run(&[
        "--dir",
        "other",
        "init",
        "--force",
        "--service",
        "--port",
        "nope",
    ]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(text(&refused).contains("invalid port"));
    assert_eq!(std::fs::read_to_string(&unit).unwrap(), written);
    let forced = run(&["--dir", "other", "init", "--service", "--force"]);
    assert!(forced.status.success(), "{}", text(&forced));
    assert!(
        std::fs::read_to_string(&unit)
            .unwrap()
            .contains("other serve\n")
    );
    // Anything else is not init's.
    let stray = run(&["init", "now"]);
    assert_eq!(stray.status.code(), Some(2));
    assert!(text(&stray).contains("usage: spindle [--dir HOST] init"));
    let help = run(&["help", "init"]);
    assert!(text(&help).contains("init [--service [SERVE OPTIONS]] [--force]"));
    let _ = std::fs::remove_dir_all(root);
}

/// A release as the installer finds one: `ROOT/download/browser-vVERSION/` holding the
/// archive for this machine (this build's `spindle`, a licence and the notices) and its
/// checksum. Returns the archive's path. `runs`: false for a release whose binary does
/// not start on this machine (as one built for a newer C library does not).
fn stand_in_release(releases: &Path, version: &str, runs: bool) -> PathBuf {
    use sha2::{Digest, Sha256};
    let folder = releases.join(format!("download/browser-v{version}"));
    let pack = releases.join(format!("pack-{version}"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&pack).unwrap();
    match runs {
        true => {
            std::fs::copy(env!("CARGO_BIN_EXE_spindle"), pack.join("spindle")).unwrap();
        }
        false => std::fs::write(pack.join("spindle"), "#!/bin/sh\nexit 127\n").unwrap(),
    }
    std::fs::write(pack.join("LICENSE"), "MIT\n").unwrap();
    std::fs::write(pack.join("THIRD-PARTY.md"), "notices\n").unwrap();
    let name = format!("spindle-linux-{}.tar.gz", std::env::consts::ARCH);
    let archive = folder.join(&name);
    let packed = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&pack)
        .args(["spindle", "LICENSE", "THIRD-PARTY.md"])
        .status()
        .unwrap();
    assert!(packed.success());
    let digest: String = Sha256::digest(std::fs::read(&archive).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    std::fs::write(
        folder.join(format!("{name}.sha256")),
        format!("{digest}  {name}\n"),
    )
    .unwrap();
    archive
}

/// One version names a release: the extension's manifest says it, the embedded package
/// takes it from there (embed/kit.sh), and the native binary says the same, so a release
/// cannot carry a binary that names another.
#[test]
fn the_binary_says_the_version_the_extension_does() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../chrome/manifest.json");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    let version = manifest["version"].as_str().unwrap();
    let said = Command::new(env!("CARGO_BIN_EXE_spindle"))
        .args(["--json", "version"])
        .output()
        .unwrap();
    assert!(said.status.success());
    let said: serde_json::Value = serde_json::from_slice(&said.stdout).unwrap();
    assert_eq!(
        said["version"], version,
        "store/Cargo.toml's version and chrome/manifest.json's differ"
    );
    let embed =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../embed/Cargo.toml"))
            .unwrap();
    assert!(
        embed.contains(&format!(
            "name = \"spindle-embed\"\nversion = \"{version}\""
        )),
        "embed/Cargo.toml's version and chrome/manifest.json's differ"
    );
}

#[test]
fn the_installer_puts_a_checked_binary_in_place_and_nothing_else() {
    let root = scratch("install");
    let releases = root.join("releases");
    let archive = stand_in_release(&releases, "9.9.9", true);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../install.sh");
    let install = |from: &str, version: Option<&str>, bin: &Path| {
        let mut command = Command::new("sh");
        command
            .arg(&script)
            .current_dir(&root)
            .env("HOME", root.join("home"))
            .env("SPINDLE_RELEASES", from)
            .env("SPINDLE_BIN_DIR", bin)
            .env_remove("SPINDLE_KEEP")
            .env_remove("SPINDLE_VERSION");
        if let Some(version) = version {
            command.env("SPINDLE_VERSION", version);
        }
        command.output().unwrap()
    };
    let text = |output: &Output| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    };
    let files = format!("file://{}", releases.display());
    // The version asked for, its checksum met: the binary, runnable, and what to do next.
    let bin = root.join("bin");
    let done = install(&files, Some("9.9.9"), &bin);
    let said = text(&done);
    assert!(done.status.success(), "{said}");
    assert!(
        said.contains("Installed ") && said.ends_with("Next: spindle init\n"),
        "{said}"
    );
    assert!(said.contains("is not on your PATH"), "{said}");
    let version = Command::new(bin.join("spindle"))
        .arg("version")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("spindle "));
    let left: Vec<_> = std::fs::read_dir(&bin)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["spindle"], "nothing else beside it");
    assert!(!root.join("home/.local").exists() && !root.join("home/.config").exists());
    // The latest release, told from where its page leads (a redirect, as the site makes).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = releases.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            if reader.read_line(&mut first).is_err() {
                continue;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
            if path == "/latest" {
                let _ = write!(
                    stream,
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/tag/browser-v9.9.9\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            }
            match std::fs::read(served.join(path.trim_start_matches('/'))) {
                Ok(body) => {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    if !first.starts_with("HEAD") {
                        let _ = stream.write_all(&body);
                    }
                }
                Err(_) => {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                }
            }
        }
    });
    let latest = root.join("latest-bin");
    let done = install(&format!("http://127.0.0.1:{port}"), None, &latest);
    assert!(done.status.success(), "{}", text(&done));
    assert!(
        text(&done).contains("Spindle 9.9.9 for "),
        "{}",
        text(&done)
    );
    assert!(latest.join("spindle").is_file());
    // A version with no binary, and words that are no version: said, nothing installed.
    let none = root.join("none-bin");
    let missing = install(&files, Some("9.9.8"), &none);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        text(&missing).contains("in release browser-v9.9.8"),
        "{}",
        text(&missing)
    );
    let odd = install(&files, Some("9.9;id"), &none);
    assert!(text(&odd).contains("not a version"), "{}", text(&odd));
    assert!(!none.exists());
    // A binary that does not start on this machine is not put in place: what was
    // installed before stays as it was, and nothing is left beside it.
    let before = std::fs::read(bin.join("spindle")).unwrap();
    stand_in_release(&releases, "9.9.7", false);
    let dead = install(&files, Some("9.9.7"), &bin);
    assert_eq!(dead.status.code(), Some(1), "{}", text(&dead));
    assert!(
        text(&dead).contains("does not run from") && text(&dead).contains("Nothing was installed"),
        "{}",
        text(&dead)
    );
    assert_eq!(std::fs::read(bin.join("spindle")).unwrap(), before);
    assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1);
    // A script cut short on its way (piped from a download that broke off) runs nothing,
    // wherever it is cut: all of it is one function, called on its last line.
    let whole = std::fs::read_to_string(&script).unwrap();
    assert!(whole.ends_with("\nmain \"$@\"\n"), "its last line calls it");
    let cut = root.join("cut-bin");
    for end in [
        whole.len() - "main \"$@\"\n".len(),
        whole.len() / 2,
        whole.find("mv -f").unwrap(),
    ] {
        let part = root.join("cut.sh");
        std::fs::write(&part, &whole[..end]).unwrap();
        let ran = Command::new("sh")
            .arg(&part)
            .current_dir(&root)
            .env("HOME", root.join("home"))
            .env("SPINDLE_RELEASES", &files)
            .env("SPINDLE_VERSION", "9.9.9")
            .env("SPINDLE_BIN_DIR", &cut)
            .output()
            .unwrap();
        assert!(
            !cut.exists() && ran.stdout.is_empty(),
            "cut at {end}: {}",
            text(&ran)
        );
    }
    // An archive that is not the one its release names is never unpacked or run: what
    // was installed before stays as it was.
    let mut bytes = std::fs::read(&archive).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&archive, bytes).unwrap();
    let wrong = install(&files, Some("9.9.9"), &bin);
    assert_eq!(wrong.status.code(), Some(1));
    assert!(
        text(&wrong).contains("nothing was installed"),
        "{}",
        text(&wrong)
    );
    assert_eq!(std::fs::read(bin.join("spindle")).unwrap(), before);
    let _ = std::fs::remove_dir_all(root);
}
