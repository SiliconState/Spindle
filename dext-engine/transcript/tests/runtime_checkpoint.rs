use dext_transcript::checkpoint::Error;
use dext_transcript::runtime::{
    ExternalOutcomeInput, PhaseTrigger, TurnRuntimeState, WorkPhase, normalize_bash_similarity_key,
};

fn observe(
    state: &mut TurnRuntimeState,
    tool: &str,
    hosts: &[&str],
    cache_key: Option<&str>,
    content: &str,
    is_error: Option<bool>,
) {
    let hosts: Vec<String> = hosts.iter().map(|h| h.to_string()).collect();
    let similarity = normalize_bash_similarity_key(content);
    let mut content = content.to_string();
    state.record_external_outcome(ExternalOutcomeInput {
        tool_name: tool,
        hosts: &hosts,
        cache_key,
        bash_similarity_key: Some(&similarity),
        command: Some("curl"),
        content: &mut content,
        is_error,
    });
}

fn busy_state(order: &[&str]) -> TurnRuntimeState {
    let mut state = TurnRuntimeState::new();
    state.advance_phase(PhaseTrigger::ScaleCollection);
    for host in order {
        observe(&mut state, "http", &[host], Some(host), "ok payload", None);
    }
    for _ in 0..2 {
        observe(
            &mut state,
            "bash",
            &["auth.example"],
            None,
            "HTTP 401 unauthorized",
            Some(true),
        );
    }
    state.mark_mutation_succeeded();
    for tool in order {
        state.tool_retry_guard(tool, "same failure");
    }
    state.record_empty_tool_calls(1);
    state.record_http_retry();
    state
}

#[test]
fn runtime_checkpoint_is_canonical_and_round_trips_decisions() {
    let a = busy_state(&["a.example", "b.example", "c.example", "d.example"]);
    let b = busy_state(&["d.example", "c.example", "b.example", "a.example"]);
    let bytes = a.checkpoint().unwrap();
    assert!(bytes.starts_with(b"DRS1"));
    assert_eq!(bytes, b.checkpoint().unwrap(), "insertion order leaked");

    let mut restored = TurnRuntimeState::restore(&bytes).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), bytes);
    assert_eq!(restored.phase(), WorkPhase::Scale);
    assert_eq!(restored.telemetry(), a.telemetry());
    let blocked = vec!["auth.example".to_string()];
    assert!(restored.blocked_host_guard(&blocked).is_some());
    assert!(
        restored
            .feasibility_guard(&["a.example".into()], true)
            .is_none()
    );
    assert!(
        restored
            .feasibility_guard(&["new.example".into()], true)
            .is_some()
    );
    let hit = restored.dedupe_guard(Some("b.example")).unwrap();
    assert!(hit.0.contains("ok payload"));
    assert_eq!(
        restored.telemetry().dedupe_hits,
        a.telemetry().dedupe_hits + 1
    );
}

#[test]
fn restored_retry_budgets_and_streaks_continue_instead_of_resetting() {
    let mut live = TurnRuntimeState::new();
    for _ in 0..3 {
        assert!(live.tool_retry_guard("bash", "boom").is_none());
    }
    for _ in 0..3 {
        live.record_empty_tool_calls(1);
    }
    let mut restored = TurnRuntimeState::restore(&live.checkpoint().unwrap()).unwrap();
    assert!(restored.tool_retry_guard("bash", "boom").is_some());
    assert!(live.tool_retry_guard("bash", "boom").is_some());
    restored.record_empty_tool_calls(1);
    live.record_empty_tool_calls(1);
    assert_eq!(
        restored.empty_tool_call_loop_note(),
        live.empty_tool_call_loop_note()
    );
    assert!(restored.empty_tool_call_loop_note().is_none());
    assert_eq!(restored.checkpoint().unwrap(), live.checkpoint().unwrap());
}

#[test]
fn similarity_history_survives_restore_and_mutation_epoch_scopes_it() {
    let mut live = TurnRuntimeState::new();
    let key = normalize_bash_similarity_key("curl https://x.example/a");
    for _ in 0..3 {
        observe(
            &mut live,
            "bash",
            &[],
            None,
            "curl https://x.example/a",
            Some(true),
        );
    }
    let mut restored = TurnRuntimeState::restore(&live.checkpoint().unwrap()).unwrap();
    assert!(restored.bash_similarity_guard(Some(&key)).is_some());
    restored.mark_mutation_succeeded();
    assert!(restored.bash_similarity_guard(Some(&key)).is_none());
}

fn valid_bytes() -> Vec<u8> {
    busy_state(&["a.example", "b.example"])
        .checkpoint()
        .unwrap()
}

fn mutate(from: &str, to: &str) -> Vec<u8> {
    let text = String::from_utf8(valid_bytes()).unwrap();
    assert!(text.contains(from), "fixture drift: {from}");
    text.replacen(from, to, 1).into_bytes()
}

#[test]
fn malformed_runtime_checkpoints_fail_closed() {
    let mut trailing = valid_bytes();
    trailing.push(b' ');
    assert_eq!(
        TurnRuntimeState::restore(&trailing).unwrap_err(),
        Error::Encoding
    );
    let mut wrong_magic = valid_bytes();
    wrong_magic[..4].copy_from_slice(b"DNT1");
    assert_eq!(
        TurnRuntimeState::restore(&wrong_magic).unwrap_err(),
        Error::Encoding
    );
    assert_eq!(
        TurnRuntimeState::restore(&mutate("{\"phase\"", "{\"grant\":true,\"phase\"")).unwrap_err(),
        Error::Encoding
    );

    // Non-canonical order and duplicate keys would let two encodings mean one state.
    assert_eq!(
        TurnRuntimeState::restore(&mutate(
            "\"host_probe_passed\":[\"a.example\",\"b.example\"]",
            "\"host_probe_passed\":[\"b.example\",\"a.example\"]"
        ))
        .unwrap_err(),
        Error::InvalidRuntime
    );
    assert_eq!(
        TurnRuntimeState::restore(&mutate(
            "\"host_probe_passed\":[\"a.example\",\"b.example\"]",
            "\"host_probe_passed\":[\"a.example\",\"a.example\"]"
        ))
        .unwrap_err(),
        Error::InvalidRuntime
    );
    // Unblocking a host that crossed the auth threshold would reopen a tripped breaker.
    assert_eq!(
        TurnRuntimeState::restore(&mutate(
            "\"blocked_hosts\":[\"auth.example\"]",
            "\"blocked_hosts\":[]"
        ))
        .unwrap_err(),
        Error::InvalidRuntime
    );
    // A history entry newer than the current epoch is impossible. Lowering the epoch
    // itself stays consistent; tamper detection is the host's integrity binding.
    assert_eq!(
        TurnRuntimeState::restore(&mutate(
            "[\"ok payload\",false,0]",
            "[\"ok payload\",false,2]"
        ))
        .unwrap_err(),
        Error::InvalidRuntime
    );
    assert_eq!(
        TurnRuntimeState::restore(&mutate(
            "\"empty_tool_call_note_emitted\":false",
            "\"empty_tool_call_note_emitted\":true"
        ))
        .unwrap_err(),
        Error::InvalidRuntime
    );
}

/// What tool calls record stays within what a checkpoint holds, whatever the calls
/// were: state that could not be saved would stop its thread at that step for good (a
/// 5 KB bash command on a thread's first turn once did).
fn saved(state: &TurnRuntimeState) -> TurnRuntimeState {
    let bytes = state.checkpoint().expect("what was recorded can be saved");
    let restored = TurnRuntimeState::restore(&bytes).expect("and read back");
    assert_eq!(restored.checkpoint().unwrap(), bytes);
    restored
}

fn ran(state: &mut TurnRuntimeState, name: &str, input: serde_json::Value, said: &str, ok: bool) {
    let mut content = said.to_string();
    state.observe_tool_result(name, &input, &mut content, Some(!ok), true);
}

#[test]
fn long_and_empty_tool_calls_leave_state_that_saves() {
    use serde_json::json;
    let blob = "QUJD".repeat(1250);
    let commands = [
        // One word of 5,000 bytes.
        format!("echo '{blob}' | base64 -d > out.bin"),
        // A fetch inside a 5 KB script: the whole command is the cache key.
        format!(
            "curl -s https://example.com/data.json -o d.json\ncat <<'EOF' > notes.txt\n{}\nEOF",
            "line of notes text\n".repeat(270)
        ),
        // A "host" of 5,000 bytes, and one that fails as an auth error.
        format!("curl -s https://{}/x", "h".repeat(5000)),
        // Nothing at all, and only spaces (a model's empty call).
        String::new(),
        "   \n ".into(),
        // Characters of several bytes across the cut.
        format!("printf '{}'", "\u{1F9F5}".repeat(2000)),
    ];
    for command in &commands {
        let mut state = TurnRuntimeState::new();
        ran(
            &mut state,
            "bash",
            json!({ "command": command }),
            "done",
            true,
        );
        ran(
            &mut state,
            "bash",
            json!({ "command": command }),
            "HTTP 401 unauthorized",
            false,
        );
        ran(
            &mut state,
            "bash",
            json!({ "command": command }),
            "HTTP 401 unauthorized",
            false,
        );
        saved(&state);
    }
    let mut state = TurnRuntimeState::new();
    ran(&mut state, "bash", json!({}), "refused", false);
    ran(
        &mut state,
        "http",
        json!({ "args": ["GET", format!("https://example.com/{blob}{blob}")] }),
        "ok",
        true,
    );
    let path = format!("dir/{}", "p".repeat(6000));
    for _ in 0..5 {
        ran(
            &mut state,
            "write_file",
            json!({ "path": path, "content": "x" }),
            "no",
            false,
        );
    }
    state.tool_retry_guard(&"k".repeat(5000), &"e".repeat(20_000));
    state.tool_retry_guard("bash", &format!("{} failed", "w".repeat(9000)));
    let restored = saved(&state);
    // Cut keys still match: the same long path met three unproductive times is refused.
    let mut restored = restored;
    let keys = dext_transcript::runtime::ToolCallKeys::derive(
        "write_file",
        &json!({ "path": path, "content": "x" }),
    );
    assert!(
        restored
            .preflight(&keys)
            .is_some_and(|verdict| verdict.content.contains("similarity guard"))
    );
}

#[test]
fn a_command_keeps_its_similarity_to_its_like_when_words_are_cut() {
    let command = |data: &str| {
        normalize_bash_similarity_key(&format!(
            "python3 run.py --mode fast --retries 3 --out result.json --data {}",
            data.repeat(5000)
        ))
    };
    let (a, b) = (command("a"), command("b"));
    assert!(a.len() < 600 && b.len() < 600);
    // Two that differ in one long word are told apart, and are as alike as two that
    // differ in one short word.
    assert_ne!(a, b);
    assert!(dext_transcript::runtime::commands_similar(&a, &b));
    // Ordinary commands are as they were.
    assert_eq!(
        normalize_bash_similarity_key("curl -s https://example.com/a 12 | JQ ."),
        "curl -s <url> <num> | jq ."
    );
}

#[test]
fn full_tables_stop_growing_and_still_save() {
    use serde_json::json;
    let most = dext_transcript::runtime::MAX_RUNTIME_ENTRIES;
    let mut state = TurnRuntimeState::new();
    // More kinds of failure, fetched addresses, probed hosts and refused hosts than a
    // checkpoint holds (a turn of thousands of steps).
    for index in 0..most + 50 {
        state.tool_retry_guard(&format!("tool{index}"), "x");
        ran(
            &mut state,
            "bash",
            json!({ "command": format!("curl -s https://ok{index}.example/item") }),
            "a page of text long enough to count as productive output for the similarity guard ....",
            true,
        );
        ran(
            &mut state,
            "bash",
            json!({ "command": format!("curl -s https://no{index}.example/item") }),
            "HTTP 401 unauthorized",
            false,
        );
    }
    let restored = saved(&state);
    // What was recorded before the tables filled is still counted: a fourth failure of
    // the first tool trips its budget, an early address is answered from the cache.
    let mut restored = restored;
    for _ in 0..2 {
        assert!(restored.tool_retry_guard("tool0", "x").is_none());
    }
    assert!(restored.tool_retry_guard("tool0", "x").is_some());
    assert!(
        restored
            .dedupe_guard(Some(
                "bash:get:https://ok0.example/item::curl -s https://ok0.example/item"
            ))
            .is_some()
    );
    // What came after is not: no new kind is counted (the guard lapses for it), and with
    // the table of probed hosts full the feasibility gate no longer blocks a new source.
    for _ in 0..8 {
        assert!(restored.tool_retry_guard("another", "x").is_none());
    }
    assert!(
        restored
            .feasibility_guard(&["new.example".to_string()], true)
            .is_none()
    );
    saved(&restored);
    // The state it grew from is still its predecessor (nothing recorded was dropped).
    assert!(restored.is_successor_of(&state));
}
