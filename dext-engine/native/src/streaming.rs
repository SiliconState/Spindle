use anyhow::{Result, anyhow};
use dext_core::recovery::Contract as RequestContract;
use dext_transcript::{Block, Usage};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub use crate::sse::{SseDecoder, SseFrame};

const TOOL_ARGUMENT_BUFFER_CAP: usize = 256_000;
const REASONING_BUFFER_CAP: usize = 4 * 1024 * 1024;

pub fn sse_event_cap(contract: impl Into<RequestContract>) -> usize {
    // Responses terminals include full output snapshots and opaque reasoning items;
    // a Messages signature_delta carries the whole opaque thinking signature in one
    // event, which exceeds 256,000 bytes at high reasoning effort.
    match contract.into() {
        RequestContract::AnthropicMessages
        | RequestContract::OpenAiResponses
        | RequestContract::ChatGptResponses
        | RequestContract::ChatGptPlan => 4 * 1024 * 1024,
        RequestContract::OpenAiChatCompletions => 256_000,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamUpdate {
    TextDelta(String),
    TextBlockComplete(String),
    TextPreviewDiscarded,
    ThinkingDelta(String),
    ThinkingBlockComplete(String),
    ThinkingPreviewDiscarded,
}

pub use dext_transcript::checkpoint::NativeResponse as ParsedStream;

pub struct ProviderStreamParser {
    contract: RequestContract,
    state: ProviderState,
}

enum ProviderState {
    Anthropic(AnthropicState),
    OpenAi(OpenAiState),
    ChatGpt(ChatGptState),
}

#[derive(Default)]
struct AnthropicState {
    blocks: BTreeMap<usize, AnthropicBlock>,
    stop_reason: Option<String>,
    usage: Usage,
    cache_create_5m: u64,
    message_started: bool,
    message_stopped: bool,
    unknown_events: usize,
    thinking_bytes: usize,
}

#[derive(Default)]
struct AnthropicBlock {
    kind: String,
    text: String,
    id: String,
    name: String,
    input_json: Option<String>,
    thinking_signature: Option<String>,
    redacted_data: String,
    stopped: bool,
    implicit_stop: bool,
}

#[derive(Default)]
struct OpenAiState {
    text: String,
    reasoning: String,
    capture_reasoning: bool,
    show_reasoning: bool,
    /// Shown reasoning reached the buffer's cap: what follows is left out.
    shown_reasoning_full: bool,
    tool_calls: BTreeMap<usize, ToolCallParts>,
    stop_reason: Option<String>,
    usage: Usage,
    unknown_events: usize,
    preserve_timing_cache: bool,
    done: bool,
    request: Option<u64>,
}

#[derive(Default)]
struct ChatGptState {
    text: String,
    reasoning: String,
    reasoning_shown: ReasoningShown,
    text_in_progress: bool,
    reasoning_in_progress: bool,
    reasoning_items: BTreeMap<String, Value>,
    reasoning_item_order: Vec<String>,
    reasoning_item_bytes: usize,
    tool_calls: BTreeMap<String, ToolCallParts>,
    tool_call_order: Vec<String>,
    stop_reason: Option<String>,
    usage: Usage,
    unknown_events: usize,
    completed: bool,
    response_reconciled: bool,
}

#[derive(Default)]
struct ToolCallParts {
    id: String,
    name: String,
    arguments: String,
    done: bool,
}

impl ProviderStreamParser {
    pub fn new(contract: impl Into<RequestContract>, preserve_timing_cache: bool) -> Self {
        let contract = contract.into();
        let state = match contract {
            RequestContract::AnthropicMessages => {
                ProviderState::Anthropic(AnthropicState::default())
            }
            RequestContract::OpenAiChatCompletions => ProviderState::OpenAi(OpenAiState {
                preserve_timing_cache,
                ..OpenAiState::default()
            }),
            RequestContract::OpenAiResponses
            | RequestContract::ChatGptResponses
            | RequestContract::ChatGptPlan => ProviderState::ChatGpt(ChatGptState::default()),
        };
        Self { contract, state }
    }

    pub fn request_identity(mut self, identity: &dext_core::model::Identity) -> Self {
        if let ProviderState::OpenAi(state) = &mut self.state {
            let mut digest = Fnv::default();
            for field in [
                "dext-call-v1",
                &identity.effect,
                &identity.provider,
                &identity.contract,
                &identity.endpoint,
                &identity.model,
                &identity.credential_scope,
                &identity.configuration,
            ] {
                digest.write(field.as_bytes());
            }
            state.request = Some(digest.finish());
        }
        self
    }

    pub fn capture_openai_reasoning(mut self, enabled: bool) -> Self {
        if let ProviderState::OpenAi(state) = &mut self.state {
            state.capture_reasoning = enabled;
        }
        self
    }

    /// Keeps the reasoning an OpenAI Chat server streams for a reader, where
    /// `capture_openai_reasoning` is off (it reads its one field strictly, for a server
    /// that must be sent its reasoning back): `reasoning_content` or `reasoning`,
    /// whichever the server names it, taken when it is a string and passed over when it
    /// is anything else; what goes past the buffer's cap is left out. Nothing a server
    /// sends there fails its reply.
    pub fn show_openai_reasoning(mut self, enabled: bool) -> Self {
        if let ProviderState::OpenAi(state) = &mut self.state {
            state.show_reasoning = enabled;
        }
        self
    }

    pub fn push_frame(&mut self, frame: SseFrame) -> Result<Vec<StreamUpdate>> {
        let contract = self.contract;
        match &mut self.state {
            ProviderState::Anthropic(state) => parse_anthropic_frame(contract, state, frame),
            ProviderState::OpenAi(state) => parse_openai_frame(contract, state, frame),
            ProviderState::ChatGpt(state) => parse_chatgpt_frame(contract, state, frame),
        }
    }

    pub fn known_usage(&self) -> Usage {
        match &self.state {
            ProviderState::Anthropic(state) => state.usage,
            ProviderState::OpenAi(state) => state.usage,
            ProviderState::ChatGpt(state) => state.usage,
        }
    }

    pub fn finish(self) -> Result<ParsedStream> {
        let parsed = match self.state {
            ProviderState::Anthropic(state) => finish_anthropic(self.contract, state),
            ProviderState::OpenAi(state) => finish_openai(self.contract, state),
            ProviderState::ChatGpt(state) => finish_chatgpt(self.contract, state),
        }?;
        let proposal = dext_core::response::ResponseProposal::from_validated(
            parsed.blocks,
            (
                parsed.stop_reason,
                parsed.usage,
                parsed.unknown_events,
                parsed.unfinished_tool_calls,
            ),
            true,
        )
        .map_err(|error| protocol_error(self.contract, "finalize", &error.to_string()))?;
        let (blocks, (stop_reason, usage, unknown_events, unfinished_tool_calls)) =
            proposal.into_parts();
        Ok(ParsedStream {
            blocks,
            stop_reason,
            usage,
            unknown_events,
            unfinished_tool_calls,
        })
    }
}

fn parse_json_data(contract: RequestContract, event: &str, data: &str) -> Result<Value> {
    serde_json::from_str(data)
        .map_err(|_| protocol_error(contract, event, "recognized event data is not valid JSON"))
}

fn protocol_error(contract: RequestContract, event: &str, detail: &str) -> anyhow::Error {
    anyhow!(
        "stream protocol error [{}/{}]: {}",
        contract.as_str(),
        bounded_label(event),
        detail
    )
}

fn bounded_label(raw: &str) -> String {
    let mut label = raw
        .chars()
        .take(80)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    if label.is_empty() {
        label.push_str("unknown");
    }
    label
}

fn bounded_provider_message(raw: &str) -> String {
    const CAP: usize = 512;
    let mut message = raw
        .chars()
        .take(CAP + 1)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    if message.chars().count() > CAP {
        message = message.chars().take(CAP).collect();
        message.push('…');
    }
    message
}

fn provider_stream_error(
    contract: RequestContract,
    error: &serde_json::Map<String, Value>,
) -> anyhow::Error {
    let mut detail = serde_json::Map::new();
    for field in ["type", "code", "message"] {
        if let Some(value) = error.get(field).and_then(Value::as_str) {
            let value = if field == "message" {
                bounded_provider_message(value)
            } else {
                bounded_label(value)
            };
            detail.insert(field.to_string(), Value::String(value));
        }
    }
    anyhow!(
        "provider stream error [{}]: {}",
        contract.as_str(),
        Value::Object(detail)
    )
}

fn object<'a>(
    contract: RequestContract,
    event: &str,
    value: &'a Value,
    field: &str,
) -> Result<&'a serde_json::Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| protocol_error(contract, event, &format!("{field} must be an object")))
}

fn array<'a>(
    contract: RequestContract,
    event: &str,
    value: &'a Value,
    field: &str,
) -> Result<&'a Vec<Value>> {
    value
        .as_array()
        .ok_or_else(|| protocol_error(contract, event, &format!("{field} must be an array")))
}

fn string<'a>(
    contract: RequestContract,
    event: &str,
    value: &'a Value,
    field: &str,
) -> Result<&'a str> {
    value
        .as_str()
        .ok_or_else(|| protocol_error(contract, event, &format!("{field} must be a string")))
}

fn nonempty_string<'a>(
    contract: RequestContract,
    event: &str,
    value: &'a Value,
    field: &str,
) -> Result<&'a str> {
    let value = string(contract, event, value, field)?;
    if value.trim().is_empty() {
        return Err(protocol_error(
            contract,
            event,
            &format!("{field} must not be empty"),
        ));
    }
    Ok(value)
}

fn index(contract: RequestContract, event: &str, value: &Value, field: &str) -> Result<usize> {
    let raw = value
        .as_u64()
        .ok_or_else(|| protocol_error(contract, event, &format!("{field} must be an integer")))?;
    usize::try_from(raw)
        .map_err(|_| protocol_error(contract, event, &format!("{field} is out of range")))
}

fn optional_string(
    contract: RequestContract,
    event: &str,
    value: Option<&Value>,
    field: &str,
) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => Ok(Some(string(contract, event, value, field)?.to_string())),
    }
}

fn append_capped(
    contract: RequestContract,
    event: &str,
    field: &str,
    target: &mut String,
    fragment: &str,
) -> Result<()> {
    if target.len().saturating_add(fragment.len()) > TOOL_ARGUMENT_BUFFER_CAP {
        return Err(protocol_error(
            contract,
            event,
            &format!("{field} exceeded {TOOL_ARGUMENT_BUFFER_CAP} bytes"),
        ));
    }
    target.push_str(fragment);
    Ok(())
}

/// What a chunk's delta gives as reasoning to show (`show_openai_reasoning`): its
/// `reasoning_content` (llama.cpp's server, vLLM) or `reasoning` (Ollama, OpenRouter),
/// the first that is a string with something in it.
fn shown_reasoning(delta: &serde_json::Map<String, Value>) -> Option<&str> {
    ["reasoning_content", "reasoning"]
        .into_iter()
        .find_map(|field| {
            delta
                .get(field)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        })
}

fn append_reasoning_capped(
    contract: RequestContract,
    event: &str,
    field: &str,
    target: &mut String,
    fragment: &str,
) -> Result<()> {
    if target.len().saturating_add(fragment.len()) > REASONING_BUFFER_CAP {
        return Err(protocol_error(
            contract,
            event,
            &format!("{field} exceeded {REASONING_BUFFER_CAP} bytes"),
        ));
    }
    target.push_str(fragment);
    Ok(())
}

fn tool_arguments_json_is_incomplete(raw: &str) -> bool {
    raw.trim().is_empty() || serde_json::from_str::<Value>(raw).is_err_and(|error| error.is_eof())
}

/// How much of arguments that are not a JSON object a call keeps (`admitted_arguments`).
const UNPARSED_KEPT: usize = 4096;

/// The input of a whole call (not one a reply's end cut short) whose arguments
/// `parse_tool_arguments` refused: none at all are an empty object (some servers send
/// `""` for a tool without parameters); any other (malformed JSON, or JSON that is not
/// an object) an object holding them, bounded, and why, under
/// `dext_transcript::UNPARSED_ARGUMENTS`, so the call is answered as refused and the
/// model sends it again, rather than the whole reply, already paid for, failing.
/// Arguments over the buffer cap stay `error`.
fn admitted_arguments(raw: &str, error: anyhow::Error) -> Result<Value> {
    if raw.len() > TOOL_ARGUMENT_BUFFER_CAP {
        return Err(error);
    }
    if raw.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let why = match serde_json::from_str::<Value>(raw) {
        Err(parse) => format!("not valid JSON ({parse})"),
        Ok(_) => "JSON, but not an object of arguments".to_string(),
    };
    let mut text: String = raw.chars().take(UNPARSED_KEPT).collect();
    if text.len() < raw.len() {
        text.push('…');
    }
    let mut unparsed = serde_json::Map::new();
    unparsed.insert("text".into(), Value::String(text));
    unparsed.insert("error".into(), Value::String(why));
    let mut input = serde_json::Map::new();
    input.insert(
        dext_transcript::UNPARSED_ARGUMENTS.into(),
        Value::Object(unparsed),
    );
    Ok(Value::Object(input))
}

/// FNV-1a, 64 bits: a stable digest without a hashing crate (names made for calls a
/// server sent without one).
struct Fnv(u64);
impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}
impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
        // Each part ends: "ab"+"c" is not "a"+"bc".
        self.0 ^= 0xff;
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

fn parse_tool_arguments(
    contract: RequestContract,
    event: &str,
    call_label: &str,
    raw: &str,
) -> Result<Value> {
    if raw.len() > TOOL_ARGUMENT_BUFFER_CAP {
        return Err(protocol_error(
            contract,
            event,
            "tool arguments exceeded buffer cap",
        ));
    }
    if raw.trim().is_empty() {
        return Err(protocol_error(
            contract,
            event,
            &format!("tool call {call_label} has empty arguments"),
        ));
    }
    let value: Value = serde_json::from_str(raw).map_err(|_| {
        protocol_error(
            contract,
            event,
            &format!("tool call {call_label} has malformed arguments"),
        )
    })?;
    if !value.is_object() {
        return Err(protocol_error(
            contract,
            event,
            &format!("tool call {call_label} arguments must be a JSON object"),
        ));
    }
    Ok(value)
}

fn parse_anthropic_frame(
    contract: RequestContract,
    state: &mut AnthropicState,
    frame: SseFrame,
) -> Result<Vec<StreamUpdate>> {
    let Some(data_str) = frame.data else {
        return Ok(Vec::new());
    };
    let hint = frame.event.as_deref().unwrap_or("event");
    let data = parse_json_data(contract, hint, &data_str)?;
    let data_object = object(contract, hint, &data, "event data")?;
    let payload_type = data_object
        .get("type")
        .map(|value| string(contract, hint, value, "type"))
        .transpose()?;
    let event = frame.event.as_deref().or(payload_type).unwrap_or_else(|| {
        if data_object.contains_key("error") {
            "error"
        } else {
            "unknown"
        }
    });
    if let (Some(frame_event), Some(payload_type)) = (frame.event.as_deref(), payload_type)
        && frame_event != payload_type
    {
        return Err(protocol_error(
            contract,
            frame_event,
            "event field does not match payload type",
        ));
    }

    match event {
        "message_start" => {
            if state.message_started {
                return Err(protocol_error(contract, event, "duplicate message start"));
            }
            let message = data_object
                .get("message")
                .ok_or_else(|| protocol_error(contract, event, "missing message"))?;
            let message = object(contract, event, message, "message")?;
            if let Some(usage) = message.get("usage") {
                object(contract, event, usage, "message.usage")?;
                state.usage = Usage::parse(usage);
                state.cache_create_5m = usage["cache_creation"]["ephemeral_5m_input_tokens"]
                    .as_u64()
                    .unwrap_or(0);
            }
            state.message_started = true;
        }
        "content_block_start" => {
            require_anthropic_message_open(contract, state, event)?;
            let idx = index(
                contract,
                event,
                data_object
                    .get("index")
                    .ok_or_else(|| protocol_error(contract, event, "missing index"))?,
                "index",
            )?;
            if state.blocks.contains_key(&idx) {
                return Err(protocol_error(contract, event, "duplicate block index"));
            }
            let content = data_object
                .get("content_block")
                .ok_or_else(|| protocol_error(contract, event, "missing content_block"))?;
            let content = object(contract, event, content, "content_block")?;
            let kind = nonempty_string(
                contract,
                event,
                content
                    .get("type")
                    .ok_or_else(|| protocol_error(contract, event, "missing content_block.type"))?,
                "content_block.type",
            )?
            .to_string();
            let mut block = AnthropicBlock {
                kind: kind.clone(),
                ..AnthropicBlock::default()
            };
            match kind.as_str() {
                "text" => {
                    block.text = string(
                        contract,
                        event,
                        content
                            .get("text")
                            .ok_or_else(|| protocol_error(contract, event, "missing text"))?,
                        "content_block.text",
                    )?
                    .to_string();
                }
                "thinking" => {
                    block.text = string(
                        contract,
                        event,
                        content
                            .get("thinking")
                            .ok_or_else(|| protocol_error(contract, event, "missing thinking"))?,
                        "content_block.thinking",
                    )?
                    .to_string();
                    if state.thinking_bytes.saturating_add(block.text.len()) > REASONING_BUFFER_CAP
                    {
                        return Err(protocol_error(
                            contract,
                            event,
                            &format!(
                                "content_block.thinking exceeded {REASONING_BUFFER_CAP} bytes"
                            ),
                        ));
                    }
                    state.thinking_bytes = state.thinking_bytes.saturating_add(block.text.len());
                    block.thinking_signature = optional_string(
                        contract,
                        event,
                        content.get("signature"),
                        "content_block.signature",
                    )?;
                }
                "redacted_thinking" => {
                    block.redacted_data = string(
                        contract,
                        event,
                        content.get("data").ok_or_else(|| {
                            protocol_error(contract, event, "missing redacted data")
                        })?,
                        "content_block.data",
                    )?
                    .to_string();
                }
                "tool_use" => {
                    block.id = nonempty_string(
                        contract,
                        event,
                        content
                            .get("id")
                            .ok_or_else(|| protocol_error(contract, event, "missing tool id"))?,
                        "content_block.id",
                    )?
                    .to_string();
                    block.name = nonempty_string(
                        contract,
                        event,
                        content
                            .get("name")
                            .ok_or_else(|| protocol_error(contract, event, "missing tool name"))?,
                        "content_block.name",
                    )?
                    .to_string();
                    let input = content
                        .get("input")
                        .ok_or_else(|| protocol_error(contract, event, "missing tool input"))?;
                    object(contract, event, input, "content_block.input")?;
                    block.input_json = Some(input.to_string());
                }
                _ => {}
            }
            let initial_update = match block.kind.as_str() {
                "thinking" if !block.text.is_empty() => {
                    Some(StreamUpdate::ThinkingDelta(block.text.clone()))
                }
                "text" if !block.text.is_empty() => {
                    Some(StreamUpdate::TextDelta(block.text.clone()))
                }
                _ => None,
            };
            state.blocks.insert(idx, block);
            if let Some(update) = initial_update {
                return Ok(vec![update]);
            }
        }
        "content_block_delta" => {
            require_anthropic_message_open(contract, state, event)?;
            let idx = index(
                contract,
                event,
                data_object
                    .get("index")
                    .ok_or_else(|| protocol_error(contract, event, "missing index"))?,
                "index",
            )?;
            let block = state.blocks.get_mut(&idx).ok_or_else(|| {
                protocol_error(contract, event, "delta references unknown block index")
            })?;
            if block.stopped {
                return Err(protocol_error(contract, event, "delta follows block stop"));
            }
            let delta = data_object
                .get("delta")
                .ok_or_else(|| protocol_error(contract, event, "missing delta"))?;
            let delta = object(contract, event, delta, "delta")?;
            let kind = nonempty_string(
                contract,
                event,
                delta
                    .get("type")
                    .ok_or_else(|| protocol_error(contract, event, "missing delta.type"))?,
                "delta.type",
            )?;
            let mut updates = Vec::new();
            match kind {
                "text_delta" => {
                    require_block_kind(contract, event, block, "text")?;
                    let text = string(
                        contract,
                        event,
                        delta
                            .get("text")
                            .ok_or_else(|| protocol_error(contract, event, "missing delta.text"))?,
                        "delta.text",
                    )?;
                    block.text.push_str(text);
                    updates.push(StreamUpdate::TextDelta(text.to_string()));
                }
                "thinking_delta" => {
                    require_block_kind(contract, event, block, "thinking")?;
                    let text = string(
                        contract,
                        event,
                        delta.get("thinking").ok_or_else(|| {
                            protocol_error(contract, event, "missing delta.thinking")
                        })?,
                        "delta.thinking",
                    )?;
                    if state.thinking_bytes.saturating_add(text.len()) > REASONING_BUFFER_CAP {
                        return Err(protocol_error(
                            contract,
                            event,
                            &format!("delta.thinking exceeded {REASONING_BUFFER_CAP} bytes"),
                        ));
                    }
                    block.text.push_str(text);
                    state.thinking_bytes = state.thinking_bytes.saturating_add(text.len());
                    updates.push(StreamUpdate::ThinkingDelta(text.to_string()));
                }
                "signature_delta" => {
                    require_block_kind(contract, event, block, "thinking")?;
                    block.thinking_signature = Some(
                        string(
                            contract,
                            event,
                            delta.get("signature").ok_or_else(|| {
                                protocol_error(contract, event, "missing delta.signature")
                            })?,
                            "delta.signature",
                        )?
                        .to_string(),
                    );
                }
                "redacted_thinking_delta" | "data_delta" => {
                    require_block_kind(contract, event, block, "redacted_thinking")?;
                    let value = string(
                        contract,
                        event,
                        delta
                            .get("data")
                            .ok_or_else(|| protocol_error(contract, event, "missing delta.data"))?,
                        "delta.data",
                    )?;
                    block.redacted_data.push_str(value);
                }
                "input_json_delta" => {
                    require_block_kind(contract, event, block, "tool_use")?;
                    let fragment = string(
                        contract,
                        event,
                        delta.get("partial_json").ok_or_else(|| {
                            protocol_error(contract, event, "missing delta.partial_json")
                        })?,
                        "delta.partial_json",
                    )?;
                    let target = block.input_json.get_or_insert_default();
                    if target.trim() == "{}" {
                        if fragment.trim().is_empty() {
                            return Ok(updates);
                        }
                        target.clear();
                    }
                    append_capped(contract, event, "tool arguments", target, fragment)?;
                }
                _ => state.unknown_events = state.unknown_events.saturating_add(1),
            }
            return Ok(updates);
        }
        "content_block_stop" => {
            require_anthropic_message_open(contract, state, event)?;
            let idx = index(
                contract,
                event,
                data_object
                    .get("index")
                    .ok_or_else(|| protocol_error(contract, event, "missing index"))?,
                "index",
            )?;
            let block = state.blocks.get_mut(&idx).ok_or_else(|| {
                protocol_error(contract, event, "stop references unknown block index")
            })?;
            if block.stopped {
                return Err(protocol_error(contract, event, "duplicate block stop"));
            }
            block.stopped = true;
            return Ok(match block.kind.as_str() {
                "text" => vec![StreamUpdate::TextBlockComplete(block.text.clone())],
                "thinking" => vec![StreamUpdate::ThinkingBlockComplete(block.text.clone())],
                _ => Vec::new(),
            });
        }
        "message_delta" => {
            require_anthropic_message_open(contract, state, event)?;
            let delta = data_object
                .get("delta")
                .ok_or_else(|| protocol_error(contract, event, "missing delta"))?;
            let delta = object(contract, event, delta, "delta")?;
            if let Some(reason) = optional_string(
                contract,
                event,
                delta.get("stop_reason"),
                "delta.stop_reason",
            )? {
                state.stop_reason = Some(reason);
            }
            if let Some(usage) = data_object.get("usage") {
                object(contract, event, usage, "usage")?;
                let parsed = Usage::parse(usage);
                if usage.get("output_tokens").and_then(Value::as_u64).is_some() {
                    state.usage.output = parsed.output;
                }
                if usage.get("input_tokens").and_then(Value::as_u64).is_some() {
                    state.usage.input = parsed.input;
                }
                // Usage is cumulative, but either TTL bucket may be omitted in a delta.
                state.cache_create_5m = state.cache_create_5m.max(
                    usage["cache_creation"]["ephemeral_5m_input_tokens"]
                        .as_u64()
                        .unwrap_or(0),
                );
                state.usage.cache_create_1h =
                    state.usage.cache_create_1h.max(parsed.cache_create_1h);
                state.usage.cache_create = state.usage.cache_create.max(parsed.cache_create).max(
                    state
                        .cache_create_5m
                        .saturating_add(state.usage.cache_create_1h),
                );
                if usage
                    .get("cache_read_input_tokens")
                    .and_then(Value::as_u64)
                    .is_some()
                {
                    state.usage.cache_read = parsed.cache_read;
                }
                if parsed.cost_usd.is_some() {
                    state.usage.cost_usd = parsed.cost_usd;
                }
            }
        }
        "message_stop" => {
            require_anthropic_message_open(contract, state, event)?;
            // Providers occasionally omit the final content_block_stop before
            // message_stop; close open blocks implicitly instead of failing the turn.
            let mut updates = Vec::new();
            for block in state.blocks.values_mut() {
                if block.stopped {
                    continue;
                }
                block.stopped = true;
                block.implicit_stop = true;
                match block.kind.as_str() {
                    "text" => updates.push(StreamUpdate::TextBlockComplete(block.text.clone())),
                    "thinking" => {
                        updates.push(StreamUpdate::ThinkingBlockComplete(block.text.clone()));
                    }
                    _ => {}
                }
            }
            state.message_stopped = true;
            return Ok(updates);
        }
        "error" => {
            let error = data_object
                .get("error")
                .ok_or_else(|| protocol_error(contract, event, "missing error"))?;
            return Err(provider_stream_error(
                contract,
                object(contract, event, error, "error")?,
            ));
        }
        _ => state.unknown_events = state.unknown_events.saturating_add(1),
    }
    Ok(Vec::new())
}

fn require_anthropic_message_open(
    contract: RequestContract,
    state: &AnthropicState,
    event: &str,
) -> Result<()> {
    if !state.message_started {
        return Err(protocol_error(
            contract,
            event,
            "event precedes message start",
        ));
    }
    if state.message_stopped {
        return Err(protocol_error(
            contract,
            event,
            "event follows message stop",
        ));
    }
    Ok(())
}

fn require_block_kind(
    contract: RequestContract,
    event: &str,
    block: &AnthropicBlock,
    expected: &str,
) -> Result<()> {
    if block.kind != expected {
        return Err(protocol_error(
            contract,
            event,
            &format!("delta type does not match {expected} block"),
        ));
    }
    Ok(())
}

fn finish_anthropic(contract: RequestContract, state: AnthropicState) -> Result<ParsedStream> {
    if !state.message_started || !state.message_stopped {
        return Err(protocol_error(
            contract,
            "finalize",
            "stream ended before message_stop",
        ));
    }
    let output_truncated = state.stop_reason.as_deref() == Some("max_tokens");
    let mut unfinished_tool_calls = 0usize;
    let mut blocks = Vec::new();
    for (idx, block) in state.blocks {
        if !block.stopped {
            return Err(protocol_error(
                contract,
                "finalize",
                &format!("block {idx} did not stop"),
            ));
        }
        match block.kind.as_str() {
            "text" => blocks.push(Block::Text { text: block.text }),
            "thinking" => {
                let signature = block.thinking_signature.filter(|value| !value.is_empty());
                if !block.text.is_empty() || signature.is_some() {
                    blocks.push(Block::Thinking {
                        text: block.text,
                        signature,
                    });
                }
            }
            "redacted_thinking" if !block.redacted_data.is_empty() => {
                blocks.push(Block::RedactedThinking {
                    data: block.redacted_data,
                });
            }
            "tool_use" if block.implicit_stop => {
                unfinished_tool_calls += 1;
            }
            "tool_use" => {
                match parse_tool_arguments(
                    contract,
                    "finalize",
                    &format!("block {idx}"),
                    block.input_json.as_deref().unwrap_or(""),
                ) {
                    Ok(input) => blocks.push(Block::ToolUse {
                        id: block.id,
                        name: block.name,
                        input,
                    }),
                    // An explicitly stopped block can still be cut mid-JSON
                    // when max_tokens ends the message. Implicitly stopped tool
                    // blocks are discarded above regardless of buffer shape:
                    // only an explicit completion marker makes a call executable.
                    Err(_)
                        if output_truncated
                            && tool_arguments_json_is_incomplete(
                                block.input_json.as_deref().unwrap_or(""),
                            ) =>
                    {
                        unfinished_tool_calls += 1;
                    }
                    Err(error) => blocks.push(Block::ToolUse {
                        id: block.id,
                        name: block.name,
                        input: admitted_arguments(
                            block.input_json.as_deref().unwrap_or(""),
                            error,
                        )?,
                    }),
                }
            }
            _ => {}
        }
    }
    Ok(ParsedStream {
        blocks,
        stop_reason: state.stop_reason,
        usage: state.usage,
        unknown_events: state.unknown_events,
        unfinished_tool_calls,
    })
}

fn parse_openai_frame(
    contract: RequestContract,
    state: &mut OpenAiState,
    frame: SseFrame,
) -> Result<Vec<StreamUpdate>> {
    let Some(data_str) = frame.data else {
        return Ok(Vec::new());
    };
    if data_str.trim() == "[DONE]" {
        state.done = true;
        return Ok(Vec::new());
    }
    if state.done {
        return Err(protocol_error(
            contract,
            "chunk",
            "payload event arrived after stream completion",
        ));
    }
    let data = parse_json_data(contract, "chunk", &data_str)?;
    let data_object = object(contract, "chunk", &data, "chunk")?;
    if let Some(error) = data_object.get("error") {
        let error = object(contract, "error", error, "error")?;
        return Err(provider_stream_error(contract, error));
    }
    let mut recognized = false;
    let mut updates = Vec::new();
    if let Some(choices) = data_object.get("choices") {
        recognized = true;
        for choice in array(contract, "chunk", choices, "choices")? {
            let choice = object(contract, "chunk", choice, "choice")?;
            if let Some(reason) = optional_string(
                contract,
                "chunk",
                choice.get("finish_reason"),
                "finish_reason",
            )? {
                state.stop_reason = Some(reason);
            }
            let delta = choice
                .get("delta")
                .ok_or_else(|| protocol_error(contract, "chunk", "missing choice.delta"))?;
            let delta = object(contract, "chunk", delta, "choice.delta")?;
            if state.capture_reasoning
                && let Some(reasoning) = delta.get("reasoning_content")
                && !reasoning.is_null()
            {
                let reasoning = string(contract, "chunk", reasoning, "delta.reasoning_content")?;
                if !reasoning.is_empty() {
                    append_reasoning_capped(
                        contract,
                        "chunk",
                        "delta.reasoning_content",
                        &mut state.reasoning,
                        reasoning,
                    )?;
                    updates.push(StreamUpdate::ThinkingDelta(reasoning.to_string()));
                }
            } else if !state.capture_reasoning
                && state.show_reasoning
                && !state.shown_reasoning_full
                && let Some(reasoning) = shown_reasoning(delta)
            {
                let room = REASONING_BUFFER_CAP.saturating_sub(state.reasoning.len());
                let mut end = room.min(reasoning.len());
                while !reasoning.is_char_boundary(end) {
                    end -= 1;
                }
                state.shown_reasoning_full = end < reasoning.len();
                if end > 0 {
                    state.reasoning.push_str(&reasoning[..end]);
                    updates.push(StreamUpdate::ThinkingDelta(reasoning[..end].to_string()));
                }
            }
            if let Some(content) = delta.get("content")
                && !content.is_null()
            {
                let content = string(contract, "chunk", content, "delta.content")?;
                state.text.push_str(content);
                updates.push(StreamUpdate::TextDelta(content.to_string()));
            }
            if let Some(tool_calls) = delta.get("tool_calls") {
                for tool_call in array(contract, "chunk", tool_calls, "delta.tool_calls")? {
                    let tool_call = object(contract, "chunk", tool_call, "tool call")?;
                    let idx = index(
                        contract,
                        "chunk",
                        tool_call.get("index").ok_or_else(|| {
                            protocol_error(contract, "chunk", "missing tool call index")
                        })?,
                        "tool call index",
                    )?;
                    let entry = state.tool_calls.entry(idx).or_default();
                    // A later chunk of the call may repeat its id and name as null or
                    // empty (some servers do): the ones it had stay.
                    if let Some(id) = tool_call.get("id").filter(|id| !id.is_null()) {
                        let id = string(contract, "chunk", id, "tool call id")?;
                        if !id.is_empty() {
                            entry.id = id.to_string();
                        }
                    }
                    if let Some(function) = tool_call.get("function") {
                        let function = object(contract, "chunk", function, "tool call function")?;
                        if let Some(name) = function.get("name").filter(|name| !name.is_null()) {
                            let name = string(contract, "chunk", name, "tool name")?;
                            if !name.is_empty() {
                                entry.name = name.to_string();
                            }
                        }
                        if let Some(arguments) = function.get("arguments") {
                            let arguments = string(contract, "chunk", arguments, "tool arguments")?;
                            append_capped(
                                contract,
                                "chunk",
                                "tool arguments",
                                &mut entry.arguments,
                                arguments,
                            )?;
                        }
                    }
                }
            }
        }
    }
    if let Some(timings) = data_object.get("timings") {
        recognized = true;
        object(contract, "chunk", timings, "timings")?;
        if let Some(usage) = Usage::parse_openai_timings(timings) {
            state.usage = usage;
        }
    }
    if let Some(usage) = data_object.get("usage") {
        recognized = true;
        if !usage.is_null() {
            object(contract, "chunk", usage, "usage")?;
            let parsed = Usage::parse_openai(usage);
            if !(state.preserve_timing_cache
                && state.usage.cache_read > 0
                && parsed.cache_read == 0)
            {
                state.usage = parsed;
            }
        }
    }
    if !recognized {
        state.unknown_events = state.unknown_events.saturating_add(1);
    }
    Ok(updates)
}

fn finish_openai(contract: RequestContract, state: OpenAiState) -> Result<ParsedStream> {
    if !state.done && state.stop_reason.is_none() {
        return Err(protocol_error(
            contract,
            "finalize",
            "unexpected EOF before finish_reason or [DONE]; function calls were not accepted",
        ));
    }
    let mut blocks = Vec::new();
    if !state.reasoning.is_empty() {
        blocks.push(Block::Thinking {
            text: state.reasoning,
            signature: None,
        });
    }
    if !state.text.is_empty() {
        blocks.push(Block::Text { text: state.text });
    }
    let output_truncated = state.stop_reason.as_deref() == Some("length");
    let mut unfinished_tool_calls = 0usize;
    for (idx, mut call) in state.tool_calls {
        if call.id.trim().is_empty() {
            let request = state.request.ok_or_else(|| {
                protocol_error(
                    contract,
                    "finalize",
                    "an id-less tool call needs its request identity",
                )
            })?;
            call.id = format!("call_dext_{request:016x}_{idx}");
        }
        if call.name.trim().is_empty() {
            return Err(protocol_error(
                contract,
                "finalize",
                &format!("tool call {idx} has no name"),
            ));
        }
        match parse_tool_arguments(contract, "finalize", &idx.to_string(), &call.arguments) {
            Ok(input) => blocks.push(Block::ToolUse {
                id: call.id,
                name: call.name,
                input,
            }),
            // finish_reason=length cuts a call mid-JSON exactly like Anthropic's
            // max_tokens; the same EOF-only rule keeps malformed non-EOF JSON
            // and complete non-object arguments fatal.
            Err(_) if output_truncated && tool_arguments_json_is_incomplete(&call.arguments) => {
                unfinished_tool_calls += 1;
            }
            Err(error) => blocks.push(Block::ToolUse {
                input: admitted_arguments(&call.arguments, error)?,
                id: call.id,
                name: call.name,
            }),
        }
    }
    Ok(ParsedStream {
        blocks,
        stop_reason: state.stop_reason,
        usage: state.usage,
        unknown_events: state.unknown_events,
        unfinished_tool_calls,
    })
}

fn parse_chatgpt_frame(
    contract: RequestContract,
    state: &mut ChatGptState,
    frame: SseFrame,
) -> Result<Vec<StreamUpdate>> {
    let Some(data_str) = frame.data else {
        return Ok(Vec::new());
    };
    if data_str.trim() == "[DONE]" {
        state
            .stop_reason
            .get_or_insert_with(|| "completed".to_string());
        state.completed = true;
        return Ok(Vec::new());
    }
    if state.completed {
        return Err(protocol_error(
            contract,
            "event",
            "payload event arrived after stream completion",
        ));
    }
    let data = parse_json_data(contract, "event", &data_str)?;
    let data_object = object(contract, "event", &data, "event data")?;
    let event = nonempty_string(
        contract,
        "event",
        data_object
            .get("type")
            .ok_or_else(|| protocol_error(contract, "event", "missing type"))?,
        "type",
    )?;
    if let Some(frame_event) = frame.event.as_deref()
        && frame_event != event
    {
        return Err(protocol_error(
            contract,
            frame_event,
            "event field does not match payload type",
        ));
    }
    let mut updates = Vec::new();
    match event {
        "error" | "response.failed" => {
            let code = data
                .pointer("/error/code")
                .and_then(Value::as_str)
                .or_else(|| data.pointer("/response/error/code").and_then(Value::as_str))
                .unwrap_or("provider_error");
            let message = data
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| {
                    data.pointer("/response/error/message")
                        .and_then(Value::as_str)
                })
                .or_else(|| data.get("message").and_then(Value::as_str))
                .filter(|message| !message.trim().is_empty());
            let code = bounded_label(code);
            let detail = message
                .map(|message| format!("{code}: {}", bounded_provider_message(message)))
                .unwrap_or(code);
            return Err(anyhow!(
                "provider stream error [{}]: {}",
                contract.as_str(),
                detail
            ));
        }
        "response.output_text.delta" => {
            let delta = string(
                contract,
                event,
                data_object
                    .get("delta")
                    .ok_or_else(|| protocol_error(contract, event, "missing delta"))?,
                "delta",
            )?;
            state.text.push_str(delta);
            state.text_in_progress = true;
            updates.push(StreamUpdate::TextDelta(delta.to_string()));
        }
        "response.output_text.done" => {
            if state.text.is_empty() {
                let text = string(
                    contract,
                    event,
                    data_object
                        .get("text")
                        .ok_or_else(|| protocol_error(contract, event, "missing text"))?,
                    "text",
                )?;
                state.text.push_str(text);
                updates.push(StreamUpdate::TextDelta(text.to_string()));
            } else if let Some(text) = data_object.get("text") {
                string(contract, event, text, "text")?;
            }
            state.text_in_progress = false;
        }
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            let delta = string(
                contract,
                event,
                data_object
                    .get("delta")
                    .ok_or_else(|| protocol_error(contract, event, "missing delta"))?,
                "delta",
            )?;
            append_reasoning_capped(contract, event, "delta", &mut state.reasoning, delta)?;
            state.reasoning_in_progress = true;
            if let Some(visible) =
                reasoning_summary_stream_delta(&state.reasoning, &mut state.reasoning_shown)
            {
                updates.push(StreamUpdate::ThinkingDelta(visible));
            }
        }
        "response.reasoning_summary_text.done" | "response.reasoning_text.done" => {
            if state.reasoning.is_empty() {
                let text = string(
                    contract,
                    event,
                    data_object
                        .get("text")
                        .ok_or_else(|| protocol_error(contract, event, "missing text"))?,
                    "text",
                )?;
                append_reasoning_capped(contract, event, "text", &mut state.reasoning, text)?;
                if let Some(visible) =
                    reasoning_summary_stream_delta(&state.reasoning, &mut state.reasoning_shown)
                {
                    updates.push(StreamUpdate::ThinkingDelta(visible));
                }
            } else if let Some(text) = data_object.get("text") {
                string(contract, event, text, "text")?;
            }
            state.reasoning_in_progress = false;
        }
        "response.output_item.added" => {
            let item = data_object
                .get("item")
                .ok_or_else(|| protocol_error(contract, event, "missing item"))?;
            let item = object(contract, event, item, "item")?;
            let item_type = nonempty_string(
                contract,
                event,
                item.get("type")
                    .ok_or_else(|| protocol_error(contract, event, "missing item.type"))?,
                "item.type",
            )?;
            if item_type == "function_call" {
                let item_id = nonempty_string(
                    contract,
                    event,
                    item.get("id")
                        .ok_or_else(|| protocol_error(contract, event, "missing item.id"))?,
                    "item.id",
                )?
                .to_string();
                if state.tool_calls.contains_key(&item_id) {
                    return Err(protocol_error(contract, event, "duplicate function item"));
                }
                let call = ToolCallParts {
                    id: optional_string(contract, event, item.get("call_id"), "item.call_id")?
                        .unwrap_or_default(),
                    name: optional_string(contract, event, item.get("name"), "item.name")?
                        .unwrap_or_default(),
                    arguments: optional_string(
                        contract,
                        event,
                        item.get("arguments"),
                        "item.arguments",
                    )?
                    .unwrap_or_default(),
                    done: false,
                };
                if call.arguments.len() > TOOL_ARGUMENT_BUFFER_CAP {
                    return Err(protocol_error(
                        contract,
                        event,
                        "tool arguments exceeded buffer cap",
                    ));
                }
                state.tool_call_order.push(item_id.clone());
                state.tool_calls.insert(item_id, call);
            }
        }
        "response.function_call_arguments.delta" => {
            let item_id = chatgpt_item_id(contract, event, data_object)?;
            let call = state.tool_calls.get_mut(item_id).ok_or_else(|| {
                protocol_error(contract, event, "delta references unknown function item")
            })?;
            if call.done {
                return Err(protocol_error(
                    contract,
                    event,
                    "delta follows arguments done",
                ));
            }
            let delta = string(
                contract,
                event,
                data_object
                    .get("delta")
                    .ok_or_else(|| protocol_error(contract, event, "missing delta"))?,
                "delta",
            )?;
            append_capped(
                contract,
                event,
                "tool arguments",
                &mut call.arguments,
                delta,
            )?;
        }
        "response.output_item.done" => {
            let item = data_object
                .get("item")
                .ok_or_else(|| protocol_error(contract, event, "missing item"))?;
            let item = object(contract, event, item, "item")?;
            let item_type = nonempty_string(
                contract,
                event,
                item.get("type")
                    .ok_or_else(|| protocol_error(contract, event, "missing item.type"))?,
                "item.type",
            )?;
            if item_type == "function_call" {
                let item_id = nonempty_string(
                    contract,
                    event,
                    item.get("id")
                        .ok_or_else(|| protocol_error(contract, event, "missing item.id"))?,
                    "item.id",
                )?;
                let id = optional_string(contract, event, item.get("call_id"), "item.call_id")?
                    .unwrap_or_default();
                let name = optional_string(contract, event, item.get("name"), "item.name")?
                    .unwrap_or_default();
                let arguments =
                    optional_string(contract, event, item.get("arguments"), "item.arguments")?;
                let call = state.tool_calls.get_mut(item_id).ok_or_else(|| {
                    protocol_error(
                        contract,
                        event,
                        "final function item was not announced by output_item.added",
                    )
                })?;
                let identity_conflicts = (!id.is_empty() && !call.id.is_empty() && call.id != id)
                    || (!name.is_empty() && !call.name.is_empty() && call.name != name);
                if identity_conflicts {
                    return Err(protocol_error(
                        contract,
                        event,
                        "final function item conflicts with streamed state",
                    ));
                }
                if !id.is_empty() {
                    call.id = id;
                }
                if !name.is_empty() {
                    call.name = name;
                }
                if let Some(arguments) = arguments {
                    let arguments_conflict = if call.done {
                        call.arguments != arguments
                    } else {
                        !arguments.starts_with(&call.arguments)
                    };
                    if arguments_conflict {
                        return Err(protocol_error(
                            contract,
                            event,
                            "final function item conflicts with streamed state",
                        ));
                    }
                    if arguments.len() > TOOL_ARGUMENT_BUFFER_CAP {
                        return Err(protocol_error(
                            contract,
                            event,
                            "tool arguments exceeded buffer cap",
                        ));
                    }
                    call.arguments = arguments.to_string();
                    call.done = true;
                }
            } else if item_type == "reasoning" && contract == RequestContract::OpenAiResponses {
                capture_openai_reasoning_items(contract, event, state, [item])?;
            }
        }
        "response.function_call_arguments.done" => {
            let item_id = chatgpt_item_id(contract, event, data_object)?;
            let call = state.tool_calls.get_mut(item_id).ok_or_else(|| {
                protocol_error(contract, event, "done references unknown function item")
            })?;
            if call.done {
                return Err(protocol_error(contract, event, "duplicate arguments done"));
            }
            let arguments = string(
                contract,
                event,
                data_object
                    .get("arguments")
                    .ok_or_else(|| protocol_error(contract, event, "missing arguments"))?,
                "arguments",
            )?;
            if !call.arguments.is_empty() && !arguments.starts_with(&call.arguments) {
                return Err(protocol_error(
                    contract,
                    event,
                    "final arguments conflict with streamed prefix",
                ));
            }
            call.arguments = arguments.to_string();
            if call.arguments.len() > TOOL_ARGUMENT_BUFFER_CAP {
                return Err(protocol_error(
                    contract,
                    event,
                    "tool arguments exceeded buffer cap",
                ));
            }
            call.done = true;
        }
        "response.completed" | "response.done" | "response.incomplete" => {
            let response = data_object
                .get("response")
                .ok_or_else(|| protocol_error(contract, event, "missing response"))?;
            let response = object(contract, event, response, "response")?;
            let status =
                optional_string(contract, event, response.get("status"), "response.status")?;
            let response_incomplete =
                event == "response.incomplete" || status.as_deref() == Some("incomplete");
            if event == "response.incomplete"
                && status
                    .as_deref()
                    .is_some_and(|status| status != "incomplete")
            {
                return Err(protocol_error(
                    contract,
                    event,
                    "response.incomplete conflicted with response status",
                ));
            }
            if status
                .as_deref()
                .is_some_and(|status| !matches!(status, "completed" | "done" | "incomplete"))
            {
                return Err(protocol_error(
                    contract,
                    event,
                    "response terminal status was not usable; function calls were not accepted",
                ));
            }
            if response_incomplete {
                let incomplete_reason = match response.get("incomplete_details") {
                    None | Some(Value::Null) => None,
                    Some(details) => {
                        let details =
                            object(contract, event, details, "response.incomplete_details")?;
                        optional_string(
                            contract,
                            event,
                            details.get("reason"),
                            "response.incomplete_details.reason",
                        )?
                    }
                };
                state.stop_reason = Some(
                    incomplete_reason
                        .filter(|reason| !reason.trim().is_empty())
                        .map(|reason| {
                            format!("incomplete:{}", bounded_label(&reason.to_ascii_lowercase()))
                        })
                        .unwrap_or_else(|| "incomplete".to_string()),
                );
            } else if let Some(status) = status {
                state.stop_reason = Some(status);
            }
            if let Some(usage) = response.get("usage") {
                object(contract, event, usage, "response.usage")?;
                state.usage = Usage::parse_openai(usage);
            }
            let mut terminal_function_items = BTreeSet::new();
            let mut terminal_reasoning_items = Vec::new();
            let terminal_outputs = response
                .get("output")
                .map(|outputs| array(contract, event, outputs, "response.output"))
                .transpose()?;
            if !response_incomplete && let Some(outputs) = terminal_outputs {
                for output in outputs {
                    let output = object(contract, event, output, "response output item")?;
                    let output_type = nonempty_string(
                        contract,
                        event,
                        output.get("type").ok_or_else(|| {
                            protocol_error(contract, event, "missing output item type")
                        })?,
                        "output item type",
                    )?;
                    if output_type == "reasoning" && contract == RequestContract::OpenAiResponses {
                        terminal_reasoning_items.push(output);
                        continue;
                    }
                    if output_type != "function_call" {
                        continue;
                    }
                    let item_id = nonempty_string(
                        contract,
                        event,
                        output.get("id").ok_or_else(|| {
                            protocol_error(contract, event, "missing output item id")
                        })?,
                        "output item id",
                    )?
                    .to_string();
                    if !terminal_function_items.insert(item_id.clone()) {
                        return Err(protocol_error(
                            contract,
                            event,
                            "duplicate final function item",
                        ));
                    }
                    let call = ToolCallParts {
                        id: nonempty_string(
                            contract,
                            event,
                            output.get("call_id").ok_or_else(|| {
                                protocol_error(contract, event, "missing output call_id")
                            })?,
                            "output call_id",
                        )?
                        .to_string(),
                        name: nonempty_string(
                            contract,
                            event,
                            output.get("name").ok_or_else(|| {
                                protocol_error(contract, event, "missing output name")
                            })?,
                            "output name",
                        )?
                        .to_string(),
                        arguments: string(
                            contract,
                            event,
                            output.get("arguments").ok_or_else(|| {
                                protocol_error(contract, event, "missing output arguments")
                            })?,
                            "output arguments",
                        )?
                        .to_string(),
                        done: true,
                    };
                    if call.arguments.len() > TOOL_ARGUMENT_BUFFER_CAP {
                        return Err(protocol_error(
                            contract,
                            event,
                            "tool arguments exceeded buffer cap",
                        ));
                    }
                    let Some(streamed) = state.tool_calls.get(&item_id) else {
                        return Err(protocol_error(
                            contract,
                            event,
                            "final function item was not announced by output_item.added",
                        ));
                    };
                    let identity_conflicts = (!streamed.id.is_empty() && streamed.id != call.id)
                        || (!streamed.name.is_empty() && streamed.name != call.name);
                    let arguments_conflict = if streamed.done {
                        streamed.arguments != call.arguments
                    } else {
                        !call.arguments.starts_with(&streamed.arguments)
                    };
                    if identity_conflicts || arguments_conflict {
                        return Err(protocol_error(
                            contract,
                            event,
                            "final function item conflicts with streamed state",
                        ));
                    }
                    state.tool_calls.insert(item_id, call);
                }
            }
            if response_incomplete {
                let discard_all_response_content =
                    state.stop_reason.as_deref() == Some("incomplete:content_filter");
                let accepted_function_items = state
                    .tool_call_order
                    .iter()
                    .filter(|item_id| {
                        !discard_all_response_content
                            && state.tool_calls.get(*item_id).is_some_and(|call| {
                                call.done
                                    && !call.id.trim().is_empty()
                                    && !call.name.trim().is_empty()
                            })
                    })
                    .cloned()
                    .collect::<BTreeSet<_>>();
                state
                    .tool_call_order
                    .retain(|item_id| accepted_function_items.contains(item_id));
                state
                    .tool_calls
                    .retain(|item_id, _| accepted_function_items.contains(item_id));
                if discard_all_response_content {
                    state.reasoning_items.clear();
                    state.reasoning_item_order.clear();
                    state.reasoning_item_bytes = 0;
                }
                if state.text_in_progress
                    || (discard_all_response_content && !state.text.is_empty())
                {
                    state.text.clear();
                    state.text_in_progress = false;
                    updates.push(StreamUpdate::TextPreviewDiscarded);
                }
                let discard_thinking_preview = state.reasoning_in_progress
                    || (discard_all_response_content && !state.reasoning.is_empty());
                if discard_thinking_preview {
                    state.reasoning.clear();
                    state.reasoning_shown = ReasoningShown::default();
                    state.reasoning_in_progress = false;
                    updates.push(StreamUpdate::ThinkingBlockComplete(String::new()));
                    updates.push(StreamUpdate::ThinkingPreviewDiscarded);
                }
            }
            // Completed responses must reconcile every unfinished streamed call
            // against the terminal output array. Incomplete responses instead
            // keep only calls finalized by streamed *.done events above.
            if !response_incomplete
                && state.tool_call_order.iter().any(|item_id| {
                    !terminal_function_items.contains(item_id)
                        && !state.tool_calls.get(item_id).is_some_and(|call| call.done)
                })
            {
                return Err(protocol_error(
                    contract,
                    event,
                    "completed response omitted an unfinished streamed function item",
                ));
            }
            capture_openai_reasoning_items(contract, event, state, terminal_reasoning_items)?;
            state.completed = true;
            state.response_reconciled = true;
        }
        _ => state.unknown_events = state.unknown_events.saturating_add(1),
    }
    Ok(updates)
}

fn capture_openai_reasoning_items<'a>(
    contract: RequestContract,
    event: &str,
    state: &mut ChatGptState,
    items: impl IntoIterator<Item = &'a serde_json::Map<String, Value>>,
) -> Result<()> {
    let mut replacements = Vec::new();
    let mut item_ids = BTreeSet::new();
    let mut retained_bytes = state.reasoning_item_bytes;
    let mut replacement_bytes = 0usize;
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("reasoning") {
            continue;
        }
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
        else {
            continue;
        };
        if !item_ids.insert(id) {
            return Err(protocol_error(
                contract,
                event,
                "duplicate final reasoning item",
            ));
        }
        if item
            .get("encrypted_content")
            .and_then(Value::as_str)
            .is_none_or(|value| value.is_empty())
        {
            continue;
        }
        if let Some(previous) = state.reasoning_items.get(id) {
            retained_bytes = retained_bytes.saturating_sub(serde_json::to_vec(previous)?.len());
        }
        replacement_bytes = replacement_bytes.saturating_add(serde_json::to_vec(item)?.len());
        replacements.push((id, item));
    }
    // Budget the whole snapshot: one item may grow while another shrinks.
    let total = retained_bytes.saturating_add(replacement_bytes);
    if total > REASONING_BUFFER_CAP {
        return Err(protocol_error(
            contract,
            event,
            "opaque reasoning items exceeded buffer cap",
        ));
    }
    // Drop superseded copies before retaining replacements, keeping original order.
    for &(id, _) in &replacements {
        if state.reasoning_items.remove(id).is_none() {
            state.reasoning_item_order.push(id.to_string());
        }
    }
    for (id, item) in replacements {
        // Opaque ciphertext can differ between streamed and terminal snapshots.
        state
            .reasoning_items
            .insert(id.to_string(), Value::Object(item.clone()));
    }
    state.reasoning_item_bytes = total;
    Ok(())
}

fn chatgpt_item_id<'a>(
    contract: RequestContract,
    event: &str,
    data: &'a serde_json::Map<String, Value>,
) -> Result<&'a str> {
    let value = data
        .get("item_id")
        .or_else(|| data.get("id"))
        .ok_or_else(|| protocol_error(contract, event, "missing item_id"))?;
    nonempty_string(contract, event, value, "item_id")
}

fn finish_chatgpt(contract: RequestContract, mut state: ChatGptState) -> Result<ParsedStream> {
    if !state.completed {
        return Err(protocol_error(
            contract,
            "finalize",
            "unexpected EOF before response completed; function calls were not accepted",
        ));
    }
    if !state.tool_call_order.is_empty() && !state.response_reconciled {
        return Err(protocol_error(
            contract,
            "finalize",
            "function calls require a completed response terminal event",
        ));
    }
    let mut blocks = Vec::new();
    if contract == RequestContract::OpenAiResponses {
        for id in &state.reasoning_item_order {
            let item = state.reasoning_items.remove(id).ok_or_else(|| {
                protocol_error(contract, "finalize", "reasoning item disappeared")
            })?;
            blocks.push(Block::ResponsesReasoning { item });
        }
    }
    if !state.reasoning.is_empty() {
        let reasoning = normalize_reasoning_summary_text(&state.reasoning);
        if !reasoning.is_empty() {
            blocks.push(Block::Thinking {
                text: reasoning,
                signature: None,
            });
        }
    }
    if !state.text.is_empty() {
        blocks.push(Block::Text { text: state.text });
    }
    for (idx, item_id) in state.tool_call_order.iter().enumerate() {
        let call = state
            .tool_calls
            .remove(item_id)
            .ok_or_else(|| protocol_error(contract, "finalize", "function item disappeared"))?;
        if !call.done {
            return Err(protocol_error(
                contract,
                "finalize",
                &format!("function item {idx} did not complete"),
            ));
        }
        if call.id.trim().is_empty() || call.name.trim().is_empty() {
            return Err(protocol_error(
                contract,
                "finalize",
                &format!("function item {idx} has incomplete identity"),
            ));
        }
        let input = match parse_tool_arguments(
            contract,
            "finalize",
            &format!("function item {idx}"),
            &call.arguments,
        ) {
            Ok(input) => input,
            Err(error) => admitted_arguments(&call.arguments, error)?,
        };
        blocks.push(Block::ToolUse {
            id: call.id,
            name: call.name,
            input,
        });
    }
    Ok(ParsedStream {
        blocks,
        stop_reason: state.stop_reason,
        usage: state.usage,
        unknown_events: state.unknown_events,
        unfinished_tool_calls: 0,
    })
}

pub fn normalize_reasoning_summary_text(text: &str) -> String {
    normalize_reasoning_from(text, &mut ReasoningMarks::default())
}

/// Where the Markdown of a reasoning summary stands at a point in it: the code span open
/// there (its run of backticks), whether bold is open, and whether that bold began its
/// line. Text normalized from such a point on comes out as it does within the whole
/// (`ReasoningShown::settle` says at which points).
#[derive(Clone, Copy, Default)]
struct ReasoningMarks {
    code: Option<usize>,
    bold: bool,
    bold_started_as_heading: bool,
}

/// `text` normalized from where `marks` stands, which is left where its end stands.
fn normalize_reasoning_from(text: &str, marks: &mut ReasoningMarks) -> String {
    let normalized = without_separator_comments(text, marks.code);
    separate_adjacent_reasoning_headings(&normalized, marks)
}

/// The empty comments that part a summary's sections taken out (a paragraph break in
/// their place); `code` is the code span open where `text` begins.
fn without_separator_comments(text: &str, code: Option<usize>) -> String {
    let mut normalized = String::with_capacity(text.len());
    let mut remaining = text;
    while let Some(start) = remaining.find("<!--") {
        normalized.push_str(&remaining[..start]);
        let comment = &remaining[start + "<!--".len()..];
        let paragraph_separator = normalized
            .chars()
            .rev()
            .take_while(|ch| ch.is_whitespace())
            .filter(|ch| *ch == '\n')
            .count()
            >= 2;
        let in_markdown_code = markdown_code_span_open(code, &normalized);
        let Some(end) = comment.find("-->") else {
            let heading_separator = ends_with_reasoning_heading(&normalized);
            if !in_markdown_code
                && (paragraph_separator || heading_separator)
                && comment.trim().is_empty()
            {
                normalized.truncate(normalized.trim_end().len());
            } else {
                normalized.push_str(&remaining[start..]);
            }
            return normalized;
        };
        let after = &comment[end + "-->".len()..];
        let empty_heading_separator = !in_markdown_code
            && comment[..end].trim().is_empty()
            && ends_with_reasoning_heading(&normalized)
            && (after.trim().is_empty() || after.trim_start().starts_with("**"));
        if !in_markdown_code
            && (paragraph_separator || empty_heading_separator)
            && comment[..end].trim().is_empty()
        {
            normalized.truncate(normalized.trim_end().len());
            if after.trim().is_empty() {
                return normalized;
            }
            normalized.push_str("\n\n");
            remaining = if empty_heading_separator {
                after.trim_start()
            } else {
                after
            };
            continue;
        } else {
            normalized.push_str("<!--");
            normalized.push_str(&comment[..end]);
            normalized.push_str("-->");
        }
        remaining = after;
    }
    normalized.push_str(remaining);
    normalized
}

/// The last point in `text` (which begins outside a comment) that a summary's text can
/// be settled up to: the start of a line that a letter or digit begins (of any script: a
/// summary in Chinese or Russian settles as one in English does), outside every comment,
/// closed or still open (`ReasoningShown::settle`).
fn reasoning_settle_point(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut found = None;
    let mut from = 0;
    loop {
        let comment = text[from..].find("<!--").map(|start| from + start);
        let outside = from.max(1)..comment.unwrap_or(text.len());
        // (After a newline, `at` is the start of a character.)
        if let Some(at) = outside.rev().find(|&at| {
            bytes[at - 1] == b'\n' && text[at..].chars().next().is_some_and(char::is_alphanumeric)
        }) {
            found = Some(at);
        }
        let Some(comment) = comment else {
            return found;
        };
        let inside = comment + "<!--".len();
        match text[inside..].find("-->") {
            Some(end) => from = inside + end + "-->".len(),
            None => return found,
        }
    }
}

fn ends_with_reasoning_heading(text: &str) -> bool {
    let line = text
        .trim_end()
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .trim();
    line.len() > 4
        && line.starts_with("**")
        && line.ends_with("**")
        && !line[2..line.len() - 2].contains("**")
}

fn advance_markdown_code_delimiter(delimiter: &mut Option<usize>, text: &str) {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'`' {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index] == b'`' {
            index += 1;
        }
        let run = index - start;
        match *delimiter {
            None => *delimiter = Some(run),
            Some(open) if open == run => *delimiter = None,
            Some(_) => {}
        }
    }
}

/// Whether a code span is open after `text`, `delimiter` being the one open before it.
fn markdown_code_span_open(mut delimiter: Option<usize>, text: &str) -> bool {
    advance_markdown_code_delimiter(&mut delimiter, text);
    delimiter.is_some()
}

fn separate_adjacent_reasoning_headings(text: &str, marks: &mut ReasoningMarks) -> String {
    let mut separated = String::with_capacity(text.len());
    let mut remaining = text;
    let ReasoningMarks {
        code: mut code_delimiter,
        bold: mut in_bold,
        mut bold_started_as_heading,
    } = *marks;
    while let Some(marker) = remaining.find("**") {
        let before_marker = &remaining[..marker];
        separated.push_str(before_marker);
        advance_markdown_code_delimiter(&mut code_delimiter, before_marker);
        if code_delimiter.is_none() && !in_bold {
            bold_started_as_heading = separated
                .rsplit('\n')
                .next()
                .is_none_or(|line| line.trim().is_empty());
        }
        separated.push_str("**");
        remaining = &remaining[marker + 2..];
        if code_delimiter.is_some() {
            continue;
        }
        in_bold = !in_bold;
        if !in_bold && bold_started_as_heading {
            let whitespace_len = remaining
                .find(|ch: char| !ch.is_whitespace())
                .unwrap_or(remaining.len());
            let whitespace = &remaining[..whitespace_len];
            if remaining[whitespace_len..].starts_with("**")
                && (whitespace.is_empty() || whitespace.contains('\n'))
            {
                let newline_count = whitespace.chars().filter(|ch| *ch == '\n').count();
                for _ in 0..newline_count.max(2) {
                    separated.push('\n');
                }
                remaining = &remaining[whitespace_len..];
            }
        }
    }
    separated.push_str(remaining);
    advance_markdown_code_delimiter(&mut code_delimiter, remaining);
    *marks = ReasoningMarks {
        code: code_delimiter,
        bold: in_bold,
        bold_started_as_heading,
    };
    separated
}

/// How much more of a summary must have arrived before a later point to settle at is
/// looked for.
#[cfg(not(test))]
const REASONING_SETTLE_EVERY: usize = 4096;
/// (Small under test, so that every test of the preview settles many times.)
#[cfg(test)]
const REASONING_SETTLE_EVERY: usize = 24;

/// What of a reasoning summary has been shown as it streams, and how far its text is
/// settled, so that a delta costs what arrived since and not the whole summary again
/// (normalizing all of it for each delta made a long one cost its length squared).
#[derive(Default)]
struct ReasoningShown {
    /// The visible text sent so far.
    emitted: String,
    /// The raw text before this offset is settled: whatever follows, its visible form
    /// is the first `out` bytes of `emitted`.
    raw: usize,
    out: usize,
    /// Where the Markdown stands at `raw`.
    marks: ReasoningMarks,
    /// The raw length at which a later point to settle at was last looked for.
    looked: usize,
    /// What was sent and what the settled text came to have parted for good: nothing
    /// further can extend what was sent, so nothing more is.
    apart: bool,
}

impl ReasoningShown {
    /// Moves the settled point on, to the last start of a line that a letter or digit
    /// begins, outside every comment. At such a point nothing later reaches back and
    /// nothing earlier reaches on, beyond what `marks` carries: no token straddles it
    /// (a newline before, a letter or digit after); the checks made at a comment (the
    /// blank line before it, the heading it follows, what follows it) and at a closed
    /// heading (the next one after its whitespace) stop at the letter or digit or at
    /// the line's start; and what is taken back as a comment or star arrives is
    /// whitespace, never that first character (none of these reads a letter or digit
    /// as anything else, whatever its script). (Inside a comment it would not hold: an
    /// empty comment written within one is text there, and a separator on its own.) So
    /// the text before it is normalized here as it stands within the whole, with one
    /// such character after it, and the rest from `marks` on its own.
    fn settle(&mut self, raw: &str) {
        if self.apart || raw.len() < self.looked.saturating_add(REASONING_SETTLE_EVERY) {
            return;
        }
        self.looked = raw.len();
        let tail = &raw[self.raw..];
        let Some(at) = reasoning_settle_point(tail) else {
            return;
        };
        let mut before = String::with_capacity(at + 1);
        before.push_str(&tail[..at]);
        before.push('a');
        let mut marks = self.marks;
        let mut settled = normalize_reasoning_from(&before, &mut marks);
        settled.pop();
        let sent = &self.emitted[self.out..];
        if sent.starts_with(&settled) {
            self.raw += at;
            self.out += settled.len();
            self.marks = marks;
        } else if !settled.starts_with(sent) {
            self.apart = true;
        }
    }
}

/// How many bytes at the end of `text` may be the start of the `-->` that closes a
/// comment empty so far: one or two dashes after a `<!--` and whitespace. They are held
/// back until what follows says: shown, they made the comment one with text in it, which
/// was sent, and the separator it closed into could then never extend what was sent (the
/// preview stopped for the rest of the reply).
fn partial_comment_end(text: &str) -> usize {
    ["--", "-"]
        .into_iter()
        .find(|dashes| {
            text.strip_suffix(dashes)
                .is_some_and(|before| before.trim_end().ends_with("<!--"))
        })
        .map_or(0, str::len)
}

/// What of a summary still arriving is shown: `text` normalized from where `marks`
/// stands, less what its end may yet take back (a comment's start or end arriving in
/// parts, trailing blanks, a star that may open the next heading).
fn reasoning_preview(text: &str, marks: ReasoningMarks) -> String {
    let text = &text[..text.len() - partial_comment_end(text)];
    let mut visible = normalize_reasoning_from(text, &mut { marks });
    for partial_comment_start in ["<!-", "<!", "<"] {
        if text.ends_with(partial_comment_start) && visible.ends_with(partial_comment_start) {
            visible.truncate(visible.len() - partial_comment_start.len());
            break;
        }
    }
    while visible.ends_with([' ', '\t']) {
        visible.pop();
    }
    if let Some(before_star) = visible.strip_suffix('*') {
        let stable = before_star.trim_end();
        if stable.ends_with("**") {
            visible.truncate(stable.len());
        }
    }
    visible
}

fn reasoning_summary_stream_delta(raw: &str, shown: &mut ReasoningShown) -> Option<String> {
    if shown.apart {
        return None;
    }
    let visible = reasoning_preview(&raw[shown.raw..], shown.marks);
    let delta = visible
        .strip_prefix(&shown.emitted[shown.out..])
        .map(str::to_string);
    if let Some(delta) = &delta {
        shown.emitted.push_str(delta);
    }
    shown.settle(raw);
    delta.filter(|delta| !delta.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(effect: &str) -> dext_core::model::Identity {
        dext_core::model::Identity {
            effect: effect.into(),
            provider: "fixture".into(),
            contract: "openai-chat-completions".into(),
            endpoint: "https://example.invalid".into(),
            model: "fixture".into(),
            credential_scope: "operator".into(),
            configuration: "policy".into(),
        }
    }

    /// A reply whose one call's arguments were kept aside (`admitted_arguments`), the
    /// reason saying `why`.
    fn assert_unparsed(parsed: &ParsedStream, why: &str) {
        let Some(Block::ToolUse { name, input, .. }) = parsed
            .blocks
            .iter()
            .find(|block| matches!(block, Block::ToolUse { .. }))
        else {
            panic!("no call kept: {:?}", parsed.blocks);
        };
        let refusal = dext_transcript::unparsed_arguments_refusal(name, input)
            .expect("its arguments kept aside");
        assert!(refusal.contains(why), "{refusal}");
        assert_eq!(
            input.as_object().map(|object| object.len()),
            Some(1),
            "{input}"
        );
    }

    #[test]
    fn shared_response_proposal_rejects_duplicate_native_call_ids() {
        let mut parser = ProviderStreamParser::new(RequestContract::OpenAiChatCompletions, false);
        for data in [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"same-id","function":{"name":"read_file","arguments":"{}"}},{"index":1,"id":"same-id","function":{"name":"write_file","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.into()),
                })
                .unwrap();
        }
        let error = parser.finish().unwrap_err().to_string();
        assert!(error.contains("DuplicateIdentity"), "{error}");
    }

    #[test]
    fn shared_response_proposal_preserves_native_blocks_and_metadata() {
        let blocks = vec![
            Block::Thinking {
                text: "reasoning".into(),
                signature: Some("signature".into()),
            },
            Block::ResponsesReasoning {
                item: serde_json::json!({"id":"opaque", "encrypted_content":"ciphertext"}),
            },
            Block::RedactedThinking {
                data: "redacted-provider-data".into(),
            },
            Block::ToolUse {
                id: "z".into(),
                name: "read_file".into(),
                input: serde_json::json!({"path":"a"}),
            },
            Block::Text {
                text: "between".into(),
            },
            Block::ToolUse {
                id: "a".into(),
                name: "read_file".into(),
                input: serde_json::json!({"path":"b"}),
            },
        ];
        let metadata = (
            Some("max_tokens".to_string()),
            Usage::default(),
            3usize,
            1usize,
        );
        let proposal =
            dext_core::response::ResponseProposal::from_validated(blocks.clone(), metadata, true)
                .unwrap();
        assert_eq!(proposal.blocks(), blocks);
        assert_eq!(proposal.metadata().0.as_deref(), Some("max_tokens"));
        assert_eq!(proposal.metadata().2, 3);
        assert_eq!(proposal.metadata().3, 1);
        let calls = proposal.into_calls();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.id.as_str())
                .collect::<Vec<_>>(),
            ["z", "a"]
        );
        assert_eq!(calls[1].input, serde_json::json!({"path":"b"}));
    }

    #[test]
    fn shared_response_proposal_refuses_nonassistant_or_partial_native_blocks() {
        for block in [
            Block::PartialStream {
                text: "incomplete".into(),
            },
            Block::ToolUse {
                id: "call".into(),
                name: "read_file".into(),
                input: Value::Null,
            },
            Block::ToolResult {
                tool_use_id: "call".into(),
                content: "result".into(),
                is_error: None,
                metadata: Default::default(),
            },
        ] {
            assert!(
                dext_core::response::ResponseProposal::from_validated(vec![block], (), true)
                    .is_err()
            );
        }
    }

    #[test]
    fn reasoning_accumulation_uses_one_uniform_cap() {
        for contract in [
            RequestContract::AnthropicMessages,
            RequestContract::OpenAiChatCompletions,
            RequestContract::OpenAiResponses,
            RequestContract::ChatGptResponses,
        ] {
            let mut reasoning = "x".repeat(REASONING_BUFFER_CAP);
            let error = append_reasoning_capped(contract, "test", "reasoning", &mut reasoning, "y")
                .expect_err("reasoning over the cap must fail")
                .to_string();
            assert!(error.contains("exceeded 4194304 bytes"), "{error}");
            assert_eq!(reasoning.len(), REASONING_BUFFER_CAP);
        }
    }

    #[test]
    fn provider_parsers_enforce_reasoning_byte_caps_at_event_boundaries() {
        fn frame(data: Value) -> SseFrame {
            SseFrame {
                event: None,
                data: Some(data.to_string()),
            }
        }
        let mut anthropic = ProviderStreamParser::new(RequestContract::AnthropicMessages, false);
        anthropic
            .push_frame(frame(
                serde_json::json!({"type":"message_start","message":{"usage":{}}}),
            ))
            .unwrap();
        anthropic
            .push_frame(frame(serde_json::json!({
                "type":"content_block_start", "index":0,
                "content_block":{"type":"thinking","thinking":"x".repeat(REASONING_BUFFER_CAP - 2)}
            })))
            .unwrap();
        anthropic
            .push_frame(frame(serde_json::json!({
                "type":"content_block_delta", "index":0,
                "delta":{"type":"thinking_delta","thinking":"é"}
            })))
            .unwrap();
        anthropic
            .push_frame(frame(
                serde_json::json!({"type":"content_block_stop","index":0}),
            ))
            .unwrap();
        let error = anthropic
            .push_frame(frame(serde_json::json!({
                "type":"content_block_start", "index":1,
                "content_block":{"type":"thinking","thinking":"y"}
            })))
            .unwrap_err();
        assert!(error.to_string().contains("exceeded 4194304 bytes"));
        let ProviderState::Anthropic(state) = &anthropic.state else {
            unreachable!()
        };
        assert_eq!(state.thinking_bytes, REASONING_BUFFER_CAP);
        assert_eq!(state.blocks.len(), 1);

        for contract in [
            RequestContract::OpenAiResponses,
            RequestContract::ChatGptResponses,
        ] {
            for event in [
                "response.reasoning_summary_text.delta",
                "response.reasoning_summary_text.done",
            ] {
                let mut parser = ProviderStreamParser::new(contract, false);
                let field = if event.ends_with(".done") {
                    "text"
                } else {
                    "delta"
                };
                parser
                    .push_frame(frame(
                        serde_json::json!({"type":event, field:"x".repeat(REASONING_BUFFER_CAP)}),
                    ))
                    .unwrap();
                let error = parser
                    .push_frame(frame(serde_json::json!({
                        "type":"response.reasoning_summary_text.delta", "delta":"é"
                    })))
                    .unwrap_err();
                assert!(error.to_string().contains("exceeded 4194304 bytes"));
                let ProviderState::ChatGpt(state) = &parser.state else {
                    unreachable!()
                };
                assert_eq!(state.reasoning.len(), REASONING_BUFFER_CAP);
            }
        }
    }

    #[test]
    fn incomplete_responses_explicitly_discard_reasoning_preview() {
        let contract = RequestContract::ChatGptResponses;
        let mut parser = ProviderStreamParser::new(contract, false);
        let mut updates = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.reasoning_summary_text.delta","delta":"discard me"}"#
                        .to_string(),
                ),
            })
            .unwrap();
        updates.extend(
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(
                        r#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[]}}"#
                            .to_string(),
                    ),
                })
                .unwrap(),
        );

        assert_eq!(
            updates,
            vec![
                StreamUpdate::ThinkingDelta("discard me".to_string()),
                StreamUpdate::ThinkingBlockComplete(String::new()),
                StreamUpdate::ThinkingPreviewDiscarded,
            ]
        );
        assert!(parser.finish().unwrap().blocks.is_empty());
    }

    #[test]
    fn anthropic_nonempty_thinking_start_emits_initial_delta() {
        let contract = RequestContract::AnthropicMessages;
        let mut parser = ProviderStreamParser::new(contract, false);
        parser
            .push_frame(SseFrame {
                event: Some("message_start".to_string()),
                data: Some(r#"{"type":"message_start","message":{"usage":{}}}"#.to_string()),
            })
            .unwrap();
        let updates = parser
            .push_frame(SseFrame {
                event: Some("content_block_start".to_string()),
                data: Some(
                    r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"initial reasoning","signature":""}}"#
                        .to_string(),
                ),
            })
            .unwrap();
        assert_eq!(
            updates,
            vec![StreamUpdate::ThinkingDelta("initial reasoning".to_string())]
        );
    }

    #[test]
    fn anthropic_validates_order_identity_and_object_arguments() {
        let contract = RequestContract::AnthropicMessages;
        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{"input_tokens":2}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_1","name":"read_file","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"README.md\"}"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ToolUse { id, name, input }]
                if id == "call_1" && name == "read_file" && input["path"] == "README.md"
        ));

        let mut parser = ProviderStreamParser::new(contract, false);
        parser
            .push_frame(SseFrame {
                event: Some("message_start".to_string()),
                data: Some(r#"{"type":"message_start","message":{"usage":{}}}"#.to_string()),
            })
            .unwrap();
        let error = parser
            .push_frame(SseFrame {
                event: Some("content_block_delta".to_string()),
                data: Some(
                    r#"{"type":"content_block_delta","index":4,"delta":{"type":"text_delta","text":"no"}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("unknown block index"), "{error}");

        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_1","name":"read_file","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"[1,2]"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        assert_unparsed(&parser.finish().unwrap(), "not an object");
    }

    #[test]
    fn anthropic_cache_ttls_survive_cumulative_usage_updates() {
        for final_usage in [
            serde_json::json!({"output_tokens": 5}),
            serde_json::json!({"output_tokens":5,"cache_creation":null}),
            serde_json::json!({"output_tokens":5,"cache_creation":{}}),
            serde_json::json!({"output_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":40}}),
            serde_json::json!({"output_tokens":5,"cache_creation":{"ephemeral_1h_input_tokens":60}}),
            serde_json::json!({"input_tokens": 10,"output_tokens": 5}),
            serde_json::json!({"input_tokens": 10,"output_tokens": 5,"cache_creation_input_tokens":100}),
            serde_json::json!({"input_tokens": 10,"output_tokens": 5,"cache_creation_input_tokens":100,
                "cache_creation":{"ephemeral_5m_input_tokens":40,"ephemeral_1h_input_tokens":60}}),
        ] {
            let mut parser = ProviderStreamParser::new(RequestContract::AnthropicMessages, false);
            for value in [
                serde_json::json!({"type":"message_start","message":{"usage":{"input_tokens":10,
                    "cache_creation_input_tokens":100,"cache_creation":{"ephemeral_5m_input_tokens":40,"ephemeral_1h_input_tokens":60}}}}),
                serde_json::json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":final_usage}),
                serde_json::json!({"type":"message_stop"}),
            ] {
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(value.to_string()),
                    })
                    .unwrap();
            }
            let usage = parser.finish().unwrap().usage;
            assert_eq!(
                (
                    usage.input,
                    usage.output,
                    usage.cache_create,
                    usage.cache_create_1h
                ),
                (10, 5, 100, 60)
            );
        }
    }

    #[test]
    fn anthropic_cache_ttls_merge_independently_without_inventing_tokens() {
        let mut parser = ProviderStreamParser::new(RequestContract::AnthropicMessages, false);
        parser
            .push_frame(SseFrame {
                event: None,
                data: Some(serde_json::json!({"type":"message_start","message":{"usage":{"cache_creation_input_tokens":100}}}).to_string()),
            })
            .unwrap();
        for (delta, total, hour) in [
            (
                serde_json::json!({"cache_creation":{"ephemeral_1h_input_tokens":60}}),
                100,
                60,
            ),
            (
                serde_json::json!({"cache_creation":{"ephemeral_5m_input_tokens":50}}),
                110,
                60,
            ),
            (
                serde_json::json!({"cache_creation":{"ephemeral_1h_input_tokens":70}}),
                120,
                70,
            ),
            (
                serde_json::json!({"cache_creation_input_tokens":200}),
                200,
                70,
            ),
            (
                serde_json::json!({"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}),
                200,
                70,
            ),
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(
                        serde_json::json!({"type":"message_delta","delta":{},"usage":delta})
                            .to_string(),
                    ),
                })
                .unwrap();
            let usage = parser.known_usage();
            assert_eq!((usage.cache_create, usage.cache_create_1h), (total, hour));
            assert!(usage.is_valid());
        }
        parser
            .push_frame(SseFrame {
                event: None,
                data: Some(r#"{"type":"message_stop"}"#.into()),
            })
            .unwrap();
        assert_eq!(parser.finish().unwrap().usage.cache_create, 200);
    }

    #[test]
    fn anthropic_empty_input_deltas_preserve_empty_object_arguments() {
        let contract = RequestContract::AnthropicMessages;
        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call_1","name":"todo_read","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"   "}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":1}"#,
            ),
            (
                "message_delta",
                r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"}}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }

        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ToolUse { id, name, input }]
                if id == "call_1" && name == "todo_read" && input == &serde_json::json!({})
        ));
        assert_eq!(parsed.unfinished_tool_calls, 0);
    }

    #[test]
    fn anthropic_empty_input_deltas_do_not_block_later_argument_json() {
        let contract = RequestContract::AnthropicMessages;
        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_1","name":"read_file","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"  "}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"README.md\"}"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }

        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ToolUse { input, .. }] if input == &serde_json::json!({"path": "README.md"})
        ));
    }

    #[test]
    fn anthropic_message_stop_closes_open_blocks_implicitly() {
        let contract = RequestContract::AnthropicMessages;
        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{"input_tokens":2}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial answer"}}"#,
            ),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let updates = parser
            .push_frame(SseFrame {
                event: Some("message_stop".to_string()),
                data: Some(r#"{"type":"message_stop"}"#.to_string()),
            })
            .unwrap();
        assert_eq!(
            updates,
            vec![StreamUpdate::TextBlockComplete(
                "partial answer".to_string()
            )]
        );
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::Text { text }] if text == "partial answer"
        ));
    }

    #[test]
    fn anthropic_only_classifies_eof_argument_json_as_truncated() {
        assert!(tool_arguments_json_is_incomplete(""));
        assert!(tool_arguments_json_is_incomplete(r#"{"path":"cut"#));
        assert!(!tool_arguments_json_is_incomplete(r#"{"path":]"#));
        assert!(!tool_arguments_json_is_incomplete("[]"));
        assert!(!tool_arguments_json_is_incomplete(r#"{"path":"ok"}"#));
    }

    #[test]
    fn anthropic_unfinished_tool_call_is_dropped_not_fatal() {
        let contract = RequestContract::AnthropicMessages;
        // Case 1: explicit content_block_stop, stop_reason=max_tokens, cut JSON.
        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{"input_tokens":2}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":"working"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call_1","name":"write_file","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"big.txt\",\"content\":\"trunc"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":1}"#,
            ),
            (
                "message_delta",
                r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::Text { text }] if text == "working"
        ));
        assert_eq!(parsed.unfinished_tool_calls, 1);
        assert_eq!(parsed.stop_reason.as_deref(), Some("max_tokens"));

        // Case 2: abrupt message_stop never authorizes a tool block, even if
        // the buffered JSON happens to look complete.
        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_1","name":"write_file","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"big.txt\"}"}}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert!(parsed.blocks.is_empty());
        assert_eq!(parsed.unfinished_tool_calls, 1);
        assert_eq!(parsed.stop_reason, None);

        // Case 3: malformed non-EOF JSON at max_tokens was not cut off: the call is kept,
        // refused for its arguments (the model sends it again), the reply not lost.
        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_1","name":"write_file","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":]"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
            (
                "message_delta",
                r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        assert_unparsed(&parser.finish().unwrap(), "not valid JSON");

        // Case 4: a syntactically complete non-object was not cut off either, even when
        // max_tokens coincides with the terminal event: kept, to be refused.
        let mut parser = ProviderStreamParser::new(contract, false);
        for (event, data) in [
            (
                "message_start",
                r#"{"type":"message_start","message":{"usage":{}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_1","name":"write_file","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"[]"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
            (
                "message_delta",
                r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        assert_unparsed(&parser.finish().unwrap(), "not an object");
    }

    #[test]
    fn openai_null_usage_chunks_preserve_text_and_final_usage() {
        let contract = RequestContract::OpenAiChatCompletions;
        for usage_only_terminal in [false, true] {
            let mut chunks = vec![
                serde_json::json!({"choices":[{"delta":{"role":"assistant","content":""},"finish_reason":null}],"usage":null}),
                serde_json::json!({"choices":[{"delta":{"content":"Hello é"},"finish_reason":null}],"usage":null}),
            ];
            let usage = serde_json::json!({
                "prompt_tokens":17,"completion_tokens":9,"total_tokens":26,
                "prompt_cache_hit_tokens":6,"prompt_cache_miss_tokens":11
            });
            chunks.push(serde_json::json!({
                "choices":[{"delta":{},"finish_reason":"stop"}],
                "usage":if usage_only_terminal { Value::Null } else { usage.clone() }
            }));
            if usage_only_terminal {
                chunks.push(serde_json::json!({"choices":[],"usage":usage}));
            }
            let mut wire = chunks
                .iter()
                .map(|chunk| format!("data: {chunk}\r\n\r\n"))
                .collect::<String>();
            wire.push_str("data: [DONE]\r\n\r\n");
            for chunk_size in [1, 7, wire.len()] {
                let mut decoder = SseDecoder::new(sse_event_cap(contract));
                let mut parser = ProviderStreamParser::new(contract, false);
                let mut updates = Vec::new();
                for bytes in wire.as_bytes().chunks(chunk_size) {
                    for frame in decoder.push(bytes).unwrap() {
                        updates.extend(parser.push_frame(frame).unwrap());
                    }
                }
                for frame in decoder.finish().unwrap() {
                    updates.extend(parser.push_frame(frame).unwrap());
                }
                assert_eq!(
                    updates,
                    [
                        StreamUpdate::TextDelta(String::new()),
                        StreamUpdate::TextDelta("Hello é".to_string()),
                    ]
                );
                let parsed = parser.finish().unwrap();
                assert!(matches!(
                    parsed.blocks.as_slice(),
                    [Block::Text { text }] if text == "Hello é"
                ));
                assert_eq!(parsed.stop_reason.as_deref(), Some("stop"));
                assert_eq!(parsed.usage.input, 11);
                assert_eq!(parsed.usage.cache_read, 6);
                assert_eq!(parsed.usage.output, 9);
                assert_eq!(parsed.unknown_events, 0);
            }
        }
    }

    #[test]
    fn openai_null_usage_preserves_tool_call_assembly() {
        // A continuation names the call by its index alone, or repeats its id and name
        // as null or empty.
        for named in ["", r#""id":null,"#, r#""id":"","#] {
            let name = if named.is_empty() {
                ""
            } else if named.contains("null") {
                r#""name":null,"#
            } else {
                r#""name":"","#
            };
            openai_tool_call_assembles(&format!(
                r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":0,{named}"function":{{{name}"arguments":"\"README.md\"}}"}}}}]}},"finish_reason":null}}],"usage":null}}"#
            ));
        }
    }

    fn openai_tool_call_assembles(continuation: &str) {
        let mut parser = ProviderStreamParser::new(RequestContract::OpenAiChatCompletions, false);
        for data in [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"path\":"}}]},"finish_reason":null}],"usage":null}"#,
            continuation,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":12,"completion_tokens":4}}"#,
            "[DONE]",
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ToolUse { id, name, input }]
                if id == "call_1" && name == "read_file" && input["path"] == "README.md"
        ));
        assert_eq!(parsed.stop_reason.as_deref(), Some("tool_calls"));
        let restored = ParsedStream::restore(&parsed.checkpoint().unwrap()).unwrap();
        assert_eq!(restored, parsed);
        assert_eq!(parsed.usage.input, 12);
        assert_eq!(parsed.usage.output, 4);
        assert_eq!(parsed.unfinished_tool_calls, 0);
    }

    #[test]
    fn openai_null_usage_does_not_clear_known_usage() {
        for preserve_timing_cache in [false, true] {
            for source in [
                serde_json::json!({"usage":{"prompt_tokens":17,"completion_tokens":9,"prompt_cache_hit_tokens":6}}),
                serde_json::json!({"timings":{"prompt_n":11,"predicted_n":9,"cache_n":6}}),
            ] {
                let mut parser = ProviderStreamParser::new(
                    RequestContract::OpenAiChatCompletions,
                    preserve_timing_cache,
                );
                let null_frame = || SseFrame {
                    event: None,
                    data: Some(r#"{"usage":null}"#.to_string()),
                };
                assert!(parser.push_frame(null_frame()).unwrap().is_empty());
                assert_eq!(parser.known_usage().total_tokens(), 0);
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(source.to_string()),
                    })
                    .unwrap();
                assert!(parser.push_frame(null_frame()).unwrap().is_empty());
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some("[DONE]".into()),
                    })
                    .unwrap();
                let known = parser.known_usage();
                assert_eq!(known.input, 11);
                assert_eq!(known.cache_read, 6);
                assert_eq!(known.output, 9);
                let parsed = parser.finish().unwrap();
                assert_eq!(parsed.usage.total_tokens(), 26);
                assert_eq!(parsed.unknown_events, 0);
            }
        }
    }

    #[test]
    fn openai_rejects_non_object_non_null_usage() {
        for usage in [
            serde_json::json!([]),
            serde_json::json!("invalid-usage"),
            serde_json::json!(42),
            serde_json::json!(true),
        ] {
            let mut parser =
                ProviderStreamParser::new(RequestContract::OpenAiChatCompletions, false);
            let error = parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(serde_json::json!({"choices":[],"usage":usage}).to_string()),
                })
                .unwrap_err()
                .to_string();
            assert!(error.contains("usage must be an object"), "{error}");
            assert!(!error.contains("invalid-usage"), "{error}");
        }
    }

    #[test]
    fn openai_requires_completion_before_accepting_text_or_calls() {
        let contract = RequestContract::OpenAiChatCompletions;
        for payload in [
            serde_json::json!({"content":"partial"}),
            serde_json::json!({"tool_calls":[{"index":0,"id":"call_1","function":{"name":"write_file","arguments":"{}"}}]}),
        ] {
            for terminal in [None, Some("done"), Some("finish_reason")] {
                let mut parser = ProviderStreamParser::new(contract, false);
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(
                            serde_json::json!({"choices":[{"delta":payload,"finish_reason":null}]})
                                .to_string(),
                        ),
                    })
                    .unwrap();
                if let Some(terminal) = terminal {
                    let data = if terminal == "done" {
                        "[DONE]".to_string()
                    } else {
                        serde_json::json!({"choices":[{"delta":{},"finish_reason":"stop"}]})
                            .to_string()
                    };
                    parser
                        .push_frame(SseFrame {
                            event: None,
                            data: Some(data),
                        })
                        .unwrap();
                    assert_eq!(parser.finish().unwrap().blocks.len(), 1);
                } else {
                    let error = parser.finish().unwrap_err().to_string();
                    assert!(
                        error.contains("unexpected EOF before finish_reason or [DONE]"),
                        "{error}"
                    );
                    assert!(dext_core::recovery::classify_stream_error(&error).retry);
                }
            }
        }
        let mut parser = ProviderStreamParser::new(contract, false);
        parser
            .push_frame(SseFrame {
                event: None,
                data: Some("[DONE]".into()),
            })
            .unwrap();
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"choices":[{"delta":{"content":"late"},"finish_reason":null}]}"#.into(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("payload event arrived after stream completion"),
            "{error}"
        );
    }

    #[test]
    fn responses_discarded_terminal_text_has_explicit_buffer_reset() {
        for contract in [
            RequestContract::OpenAiResponses,
            RequestContract::ChatGptResponses,
        ] {
            let mut parser = ProviderStreamParser::new(contract, false);
            parser.push_frame(SseFrame { event: None, data: Some(serde_json::json!({"type":"response.output_text.delta","delta":"discarded draft"}).to_string()) }).unwrap();
            let updates = parser.push_frame(SseFrame { event: None, data: Some(serde_json::json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"content_filter"},"output":[]}}).to_string()) }).unwrap();
            assert_eq!(updates, [StreamUpdate::TextPreviewDiscarded]);
            assert!(parser.finish().unwrap().blocks.is_empty());
        }
    }

    #[test]
    fn openai_rejects_malformed_json_incomplete_identity_and_bad_arguments() {
        let contract = RequestContract::OpenAiChatCompletions;
        let mut parser = ProviderStreamParser::new(contract, false);
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some("{not-json".to_string()),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("not valid JSON"), "{error}");
        assert!(!error.contains("not-json"), "{error}");

        let mut parser =
            ProviderStreamParser::new(contract, false).request_identity(&identity("turn/m/1"));
        for data in [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"read_file","arguments":"{\"path\":"}}]},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"README.md\"}"}}]},"finish_reason":"tool_calls"}]}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        // A call without an id is named by its request, not the provider's metadata.
        let parsed = parser.finish().unwrap();
        let [Block::ToolUse { id, input, .. }] = parsed.blocks.as_slice() else {
            panic!("{:?}", parsed.blocks)
        };
        assert!(id.starts_with("call_dext_"), "{id}");
        assert_eq!(input["path"], "README.md");

        let mut parser = ProviderStreamParser::new(contract, false);
        parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"[]"}}]},"finish_reason":"tool_calls"}]}"#
                        .to_string(),
                ),
            })
            .unwrap();
        assert_unparsed(&parser.finish().unwrap(), "not an object");
    }

    /// A call some servers send with no arguments at all (`""`, for a tool without
    /// parameters) and no id: an empty object of arguments, named the same each time
    /// the reply is read.
    #[test]
    fn openai_call_without_arguments_or_id_is_kept() {
        let contract = RequestContract::OpenAiChatCompletions;
        let name = |effect: &str, created: u64| {
            let mut parser =
                ProviderStreamParser::new(contract, false).request_identity(&identity(effect));
            let chunk = format!(
                r#"{{"id":"chatcmpl-1","created":{created},"choices":[{{"delta":{{"tool_calls":[{{"index":0,"function":{{"name":"list_tabs","arguments":""}}}}]}},"finish_reason":"tool_calls"}}]}}"#
            );
            for data in [chunk.as_str(), "[DONE]"] {
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(data.to_string()),
                    })
                    .unwrap();
            }
            let parsed = parser.finish().unwrap();
            let [Block::ToolUse { id, input, .. }] = parsed.blocks.as_slice() else {
                panic!("{:?}", parsed.blocks)
            };
            assert_eq!(input, &serde_json::json!({}));
            id.clone()
        };
        assert_eq!(
            name("turn/m/1", 1_700_000_000),
            name("turn/m/1", 1_700_000_000),
            "read again, the same"
        );
        assert_eq!(
            name("turn/m/1", 1),
            name("turn/m/1", 2),
            "metadata does not rename a request"
        );
        assert_ne!(name("turn/m/1", 1), name("turn/m/2", 1));
    }

    #[test]
    fn openai_length_truncated_tool_call_is_dropped_not_fatal() {
        let contract = RequestContract::OpenAiChatCompletions;
        let push_all = |parser: &mut ProviderStreamParser, chunks: &[&str]| {
            for data in chunks {
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(data.to_string()),
                    })
                    .unwrap();
            }
        };
        let cut_call = r#"{"choices":[{"delta":{"content":"working","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"big.txt\",\"content\":\"trunc"}}]},"finish_reason":null}]}"#;

        // Case 1: finish_reason=length with EOF-cut JSON drops the call, keeps
        // the text, and reports the drop instead of failing the turn.
        let mut parser = ProviderStreamParser::new(contract, false);
        push_all(
            &mut parser,
            &[
                cut_call,
                r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
                "[DONE]",
            ],
        );
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::Text { text }] if text == "working"
        ));
        assert_eq!(parsed.unfinished_tool_calls, 1);
        assert_eq!(parsed.stop_reason.as_deref(), Some("length"));

        // Case 2: the same cut JSON under any other finish_reason was not cut by the
        // reply's end: kept, refused for its arguments.
        let mut parser = ProviderStreamParser::new(contract, false);
        push_all(
            &mut parser,
            &[
                cut_call,
                r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            ],
        );
        assert_unparsed(&parser.finish().unwrap(), "not valid JSON");

        // Case 3: malformed non-EOF JSON at length was not cut off: kept, to be refused.
        let mut parser = ProviderStreamParser::new(contract, false);
        push_all(
            &mut parser,
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"write_file","arguments":"{\"path\":]"}}]},"finish_reason":"length"}]}"#,
            ],
        );
        assert_unparsed(&parser.finish().unwrap(), "not valid JSON");

        // Case 4: a complete non-object was not cut off: kept, to be refused.
        let mut parser = ProviderStreamParser::new(contract, false);
        push_all(
            &mut parser,
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"write_file","arguments":"[]"}}]},"finish_reason":"length"}]}"#,
            ],
        );
        assert_unparsed(&parser.finish().unwrap(), "not an object");

        // Case 5: length after a complete call still executes that call; only
        // the call that was actually cut is dropped.
        let mut parser = ProviderStreamParser::new(contract, false);
        push_all(
            &mut parser,
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"path\":\"README.md\"}"}}]},"finish_reason":null}]}"#,
                r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_2","function":{"name":"write_file","arguments":"{\"path\":\"big"}}]},"finish_reason":"length"}]}"#,
                "[DONE]",
            ],
        );
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ToolUse { id, name, input }]
                if id == "call_1" && name == "read_file" && input["path"] == "README.md"
        ));
        assert_eq!(parsed.unfinished_tool_calls, 1);
    }

    #[test]
    fn openai_local_reasoning_streams_and_preserves_thinking_before_output() {
        let contract = RequestContract::OpenAiChatCompletions;
        let mut parser = ProviderStreamParser::new(contract, false).capture_openai_reasoning(true);
        let mut updates = Vec::new();
        for data in [
            r#"{"choices":[{"delta":{"reasoning_content":"plan "},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"then act","content":"answer","tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"path\":\"README.md\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":null},"finish_reason":null}]}"#,
        ] {
            updates.extend(
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(data.to_string()),
                    })
                    .unwrap(),
            );
        }
        assert_eq!(
            updates,
            [
                StreamUpdate::ThinkingDelta("plan ".to_string()),
                StreamUpdate::ThinkingDelta("then act".to_string()),
                StreamUpdate::TextDelta("answer".to_string()),
            ]
        );

        let parsed = parser.finish().unwrap();
        assert_eq!(parsed.stop_reason.as_deref(), Some("tool_calls"));
        assert!(matches!(
            parsed.blocks.as_slice(),
            [
                Block::Thinking { text, signature: None },
                Block::Text { text: answer },
                Block::ToolUse { id, name, input },
            ] if text == "plan then act"
                && answer == "answer"
                && id == "call_1"
                && name == "read_file"
                && input == &serde_json::json!({"path": "README.md"})
        ));
    }

    /// The preview with nothing settled: the whole summary normalized for each delta, as
    /// it was made before. What `reasoning_summary_stream_delta` must still send.
    fn whole_summary_delta(raw: &str, emitted: &mut String) -> Option<String> {
        let visible = reasoning_preview(raw, ReasoningMarks::default());
        let delta = visible.strip_prefix(emitted.as_str())?.to_string();
        *emitted = visible;
        (!delta.is_empty()).then_some(delta)
    }

    /// `text` arriving a few bytes at a time (`step` says how many next): what the
    /// preview sends must be what the whole text normalized each time would send.
    /// Returns how far the text was settled.
    fn assert_preview_as_whole(text: &str, mut step: impl FnMut() -> usize, what: &str) -> usize {
        let (mut raw, mut was) = (String::new(), String::new());
        let mut shown = ReasoningShown::default();
        let mut at = 0;
        while at < text.len() {
            let mut end = (at + step().max(1)).min(text.len());
            while !text.is_char_boundary(end) {
                end += 1;
            }
            raw.push_str(&text[at..end]);
            at = end;
            let expected = whole_summary_delta(&raw, &mut was);
            let sent = reasoning_summary_stream_delta(&raw, &mut shown);
            assert_eq!(sent, expected, "{what}, after {raw:?}");
            assert_eq!(shown.emitted, was, "{what}, after {raw:?}");
        }
        shown.raw
    }

    #[test]
    fn a_reasoning_preview_settles_what_it_sent_and_sends_what_the_whole_text_would() {
        // Every mark the normalizing reads, whole and in parts, among plain lines (which
        // give it points to settle at): made-up summaries, the same ones each run.
        let pieces = [
            "**",
            "*",
            "`",
            "```",
            "<!--",
            "-->",
            "<!-- -->",
            "<!---->",
            "<!-- note -->",
            "\n",
            "\n\n",
            " ",
            "\t",
            "word",
            "Heading",
            "x",
            "2**10",
            "é",
            "<",
            "<!",
            "<!-",
            "-",
            "**Plan**",
            "**Next step**\n\n",
            "**A**\n**B**",
            "a line of plain words here\n",
            "then another line\n\n",
            "\n这一行是中文。\n",
            "\nСтрока по-русски\n",
            "\n١٢٣ digits of another script\n",
            "`code` ",
            "- item\n",
            "1. first\n",
            "\n<!-- -->\n\n",
            "\n\n<!--\nabc\n\n<!-- -->\n\ndef",
            "*\n",
            "** \n",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let mut settled = 0;
        for round in 0..6000 {
            let mut text = String::new();
            for _ in 0..(10 + next(110)) {
                text.push_str(pieces[next(pieces.len())]);
            }
            let most = 1 + next(12);
            let far = assert_preview_as_whole(&text, || 1 + next(most), &format!("round {round}"));
            settled += usize::from(far > 0);
        }
        assert!(settled > 3000, "most of them settle some: {settled}");

        // A long summary as a model writes one: its cost stays with what is new, the
        // text settled to within a few lines of its end.
        let section = "**Checking the build**\n\nThe build reads `Cargo.toml` first, then each \
            crate in turn.\nIt stops at the first error.\n\n<!-- -->\n\n**Next**\n\nRun the \
            tests: 2**10 of them, and `cargo test` again.\n\n";
        let long = section.repeat(60);
        let mut chunk = 0;
        let far = assert_preview_as_whole(
            &long,
            || {
                chunk = chunk % 11 + 1;
                chunk
            },
            "a long summary",
        );
        assert!(
            long.len() - far < 2 * section.len(),
            "{} of {}",
            far,
            long.len()
        );
        // One whose lines no ASCII letter begins settles as far (it never settled, so a
        // long summary in such a script cost its length squared still).
        let section = "**检查构建**\n\n先读取 `Cargo.toml`，然后依次读取每个包。\n遇到第一个错误就停止。\n\n\
            <!-- -->\n\n**Дальше**\n\nЗапустить тесты ещё раз.\n\n";
        let long = section.repeat(60);
        let far = assert_preview_as_whole(&long, || 7, "a long summary in other scripts");
        assert!(
            long.len() - far < 2 * section.len(),
            "{} of {}",
            far,
            long.len()
        );

        // Sent text that the settled text parts from is never extended again, as before:
        // the whitespace between two headings is rewritten once the second arrives (here
        // it was sent first, its eight bytes being one delta).
        let far = assert_preview_as_whole(
            &format!(
                "**A**\n \n**B**\n\n{}",
                "plain words on a line\n".repeat(20)
            ),
            || 8,
            "text that parts from what was sent",
        );
        assert_eq!(far, 0);

        // A separator's `-->` arriving in parts shows nothing of it, wherever it is cut,
        // and what follows is still shown (a dash shown early stopped the preview for
        // the rest of the reply).
        let parted = "**One**\n\nfirst words.\n\n<!-- -->\n\n**Two**\n\nlast words.";
        let comment = parted.find("<!--").unwrap();
        for cut in comment..comment + "<!-- -->".len() + 1 {
            let (mut raw, mut shown) = (String::new(), ReasoningShown::default());
            let mut sent = String::new();
            for part in [&parted[..cut], &parted[cut..]] {
                raw.push_str(part);
                sent.extend(reasoning_summary_stream_delta(&raw, &mut shown));
                assert!(
                    !sent.contains("<!") && !sent.contains("->"),
                    "cut at {cut}: {sent:?}"
                );
            }
            assert_eq!(
                sent, "**One**\n\nfirst words.\n\n\n\n**Two**\n\nlast words.",
                "cut at {cut}"
            );
        }
        assert_eq!(partial_comment_end("a\n\n<!-- -"), 1);
        assert_eq!(partial_comment_end("a\n\n<!-- --"), 2);
        assert_eq!(partial_comment_end("a <!---"), 1);
        assert_eq!(partial_comment_end("a <!--"), 0);
        assert_eq!(partial_comment_end("a <!-- note --"), 0);
        assert_eq!(partial_comment_end("a -- "), 0);
    }

    #[test]
    fn openai_reasoning_shown_is_lenient_and_never_fails_a_reply() {
        let contract = RequestContract::OpenAiChatCompletions;
        let frame = |data: String| SseFrame {
            event: None,
            data: Some(data),
        };
        // Either name a server gives it; a value that is no string is passed over.
        let mut parser = ProviderStreamParser::new(contract, false).show_openai_reasoning(true);
        let mut updates = Vec::new();
        for data in [
            r#"{"choices":[{"delta":{"reasoning_content":"plan "},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"reasoning":"then act"},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":{"secret":"kept out"}},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"","reasoning":null,"content":"answer"},"finish_reason":"stop"}]}"#,
        ] {
            updates.extend(parser.push_frame(frame(data.to_string())).unwrap());
        }
        assert_eq!(
            updates,
            [
                StreamUpdate::ThinkingDelta("plan ".to_string()),
                StreamUpdate::ThinkingDelta("then act".to_string()),
                StreamUpdate::TextDelta("answer".to_string()),
            ]
        );
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::Thinking { text, signature: None }, Block::Text { text: answer }]
                if text == "plan then act" && answer == "answer"
        ));

        // Past the cap the rest is left out, on a character's boundary, and the reply stands.
        let mut long = ProviderStreamParser::new(contract, false).show_openai_reasoning(true);
        let fill = "x".repeat(REASONING_BUFFER_CAP - 1);
        for reasoning in [fill.as_str(), "éé", "more"] {
            long.push_frame(frame(format!(
                r#"{{"choices":[{{"delta":{{"reasoning_content":"{reasoning}"}},"finish_reason":null}}]}}"#
            )))
            .unwrap();
        }
        long.push_frame(frame(
            r#"{"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]}"#.to_string(),
        ))
        .unwrap();
        let parsed = long.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::Thinking { text, signature: None }, Block::Text { text: answer }]
                if text.len() == REASONING_BUFFER_CAP - 1 && answer == "done"
        ));

        // The strict reading stays as it was where it is asked for, whatever this says.
        let mut strict = ProviderStreamParser::new(contract, false)
            .capture_openai_reasoning(true)
            .show_openai_reasoning(true);
        assert!(
            strict
                .push_frame(frame(
                    r#"{"choices":[{"delta":{"reasoning":"other name"},"finish_reason":null}]}"#
                        .to_string()
                ))
                .unwrap()
                .is_empty()
        );
        let error = strict
            .push_frame(frame(
                r#"{"choices":[{"delta":{"reasoning_content":7},"finish_reason":"stop"}]}"#
                    .to_string(),
            ))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("delta.reasoning_content must be a string"),
            "{error}"
        );
    }

    #[test]
    fn openai_reasoning_content_is_opt_in_and_strict_when_enabled() {
        let contract = RequestContract::OpenAiChatCompletions;
        let frame = || {
            SseFrame {
            event: None,
            data: Some(
                r#"{"choices":[{"delta":{"reasoning_content":{"secret":"not leaked"}},"finish_reason":"stop"}]}"#
                    .to_string(),
            ),
        }
        };

        let mut ordinary = ProviderStreamParser::new(contract, false);
        assert!(ordinary.push_frame(frame()).unwrap().is_empty());
        assert!(ordinary.finish().unwrap().blocks.is_empty());

        let mut local = ProviderStreamParser::new(contract, false).capture_openai_reasoning(true);
        let error = local.push_frame(frame()).unwrap_err().to_string();
        assert!(
            error.contains("delta.reasoning_content must be a string"),
            "{error}"
        );
        assert!(!error.contains("secret"), "{error}");

        let mut oversized =
            ProviderStreamParser::new(contract, false).capture_openai_reasoning(true);
        let frame = SseFrame {
            event: None,
            data: Some(
                serde_json::json!({
                    "choices": [{
                        "delta": {"reasoning_content": "x".repeat(REASONING_BUFFER_CAP + 1)},
                        "finish_reason": "stop",
                    }]
                })
                .to_string(),
            ),
        };
        let error = oversized.push_frame(frame).unwrap_err().to_string();
        assert!(
            error.contains("delta.reasoning_content exceeded 4194304 bytes"),
            "{error}"
        );
    }

    #[test]
    fn responses_opaque_reasoning_has_an_aggregate_cap_without_double_counting() {
        let mut parser = ProviderStreamParser::new(RequestContract::OpenAiResponses, false);
        let item = serde_json::json!({"type":"response.output_item.done", "item": {
            "type":"reasoning", "id":"rs_first", "encrypted_content":"x".repeat(2_200_000), "summary":[]
        }});
        for _ in 0..2 {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(item.to_string()),
                })
                .unwrap();
        }
        let second = serde_json::json!({"type":"response.output_item.done", "item": {
            "type":"reasoning", "id":"rs_second", "encrypted_content":"y".repeat(2_200_000), "summary":[]
        }});
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(second.to_string()),
            })
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("opaque reasoning items exceeded buffer cap")
        );
        let ProviderState::ChatGpt(state) = &parser.state else {
            unreachable!()
        };
        assert_eq!(state.reasoning_items.len(), 1);
        assert!(state.reasoning_item_bytes < REASONING_BUFFER_CAP);
    }

    #[test]
    fn responses_large_terminal_frames_preserve_text_usage_and_reasoning() {
        let encrypted = "x".repeat(300_000);
        let terminal = serde_json::json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "usage": {"input_tokens": 17, "output_tokens": 9},
                "output": [{"type": "reasoning", "id": "rs_large",
                    "encrypted_content": encrypted, "summary": []}]
            }
        });
        let wire = format!(
            "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"visible answer\"}}\n\nevent: response.completed\ndata: {terminal}\n\n"
        );
        assert!(wire.len() > 256_000);
        assert!(SseDecoder::new(256_000).push(wire.as_bytes()).is_err());
        for contract in [
            RequestContract::ChatGptResponses,
            RequestContract::OpenAiResponses,
        ] {
            for chunk_size in [4093, wire.len()] {
                let mut decoder = SseDecoder::new(sse_event_cap(contract));
                let mut parser = ProviderStreamParser::new(contract, false);
                let mut updates = Vec::new();
                for chunk in wire.as_bytes().chunks(chunk_size) {
                    for frame in decoder.push(chunk).unwrap() {
                        updates.extend(parser.push_frame(frame).unwrap());
                    }
                }
                for frame in decoder.finish().unwrap() {
                    updates.extend(parser.push_frame(frame).unwrap());
                }
                let parsed = parser.finish().unwrap();
                assert_eq!(parsed.stop_reason.as_deref(), Some("completed"));
                assert_eq!(parsed.usage.input, 17);
                assert_eq!(parsed.usage.output, 9);
                assert_eq!(
                    updates,
                    vec![StreamUpdate::TextDelta("visible answer".into())]
                );
                assert!(parsed.blocks.iter().any(|block| matches!(block,
                    Block::Text { text } if text == "visible answer")));
                let reasoning = parsed.blocks.iter().find_map(|block| match block {
                    Block::ResponsesReasoning { item } => Some(item),
                    _ => None,
                });
                if contract == RequestContract::OpenAiResponses {
                    assert_eq!(reasoning.unwrap()["encrypted_content"], encrypted);
                } else {
                    assert!(reasoning.is_none());
                }
            }
        }
    }

    #[test]
    fn responses_event_caps_still_reject_oversized_frames_and_tool_arguments() {
        for contract in [
            RequestContract::AnthropicMessages,
            RequestContract::OpenAiChatCompletions,
            RequestContract::ChatGptResponses,
            RequestContract::OpenAiResponses,
        ] {
            let cap = sse_event_cap(contract);
            assert_eq!(
                cap,
                if contract == RequestContract::OpenAiChatCompletions {
                    256_000
                } else {
                    4 * 1024 * 1024
                }
            );
            let mut decoder = SseDecoder::new(cap);
            assert!(
                decoder
                    .push(&vec![b'x'; cap + 5])
                    .unwrap_err()
                    .to_string()
                    .contains(&format!("event exceeded {cap} bytes"))
            );
        }
        let oversized =
            serde_json::json!({"content":"x".repeat(TOOL_ARGUMENT_BUFFER_CAP)}).to_string();
        for contract in [
            RequestContract::ChatGptResponses,
            RequestContract::OpenAiResponses,
        ] {
            let mut parser = ProviderStreamParser::new(contract, false);
            let added = serde_json::json!({"type":"response.output_item.added", "item": {
                "type":"function_call", "id":"fc_initial", "call_id":"call_initial",
                "name":"write_file", "arguments":oversized}});
            assert!(
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(added.to_string())
                    })
                    .unwrap_err()
                    .to_string()
                    .contains("tool arguments exceeded buffer cap")
            );
            assert!(
                parse_tool_arguments(contract, "finalize", "oversized", &oversized)
                    .unwrap_err()
                    .to_string()
                    .contains("tool arguments exceeded buffer cap")
            );
            let wire = format!(
                "data: {}\n\ndata: {}\n\n",
                serde_json::json!({"type":"response.output_item.added", "item": {
                    "type":"function_call", "id":"fc_large", "call_id":"call_large",
                    "name":"write_file", "arguments":""}}),
                serde_json::json!({"type":"response.function_call_arguments.done",
                    "item_id":"fc_large", "arguments":"x".repeat(TOOL_ARGUMENT_BUFFER_CAP + 1)})
            );
            let mut decoder = SseDecoder::new(sse_event_cap(contract));
            let mut parser = ProviderStreamParser::new(contract, false);
            let mut frames = decoder.push(wire.as_bytes()).unwrap().into_iter();
            parser.push_frame(frames.next().unwrap()).unwrap();
            assert!(
                parser
                    .push_frame(frames.next().unwrap())
                    .unwrap_err()
                    .to_string()
                    .contains("tool arguments exceeded buffer cap")
            );
        }
    }

    #[test]
    fn openai_responses_takes_a_reasoning_item_encrypted_again_in_the_terminal_snapshot() {
        // As OpenAI streams one: the item done with one encryption, then the completed
        // response's copy of the same item encrypted afresh (a new nonce and time).
        let mut parser = ProviderStreamParser::new(RequestContract::OpenAiResponses, false);
        for (event, data) in [
            (
                "response.output_item.added",
                r#"{"type":"response.output_item.added","item":{"type":"reasoning","id":"rs_1","summary":[]}}"#,
            ),
            (
                "response.output_item.done",
                r#"{"type":"response.output_item.done","item":{"type":"reasoning","id":"rs_1","encrypted_content":"gAAAAAB-first","summary":[],"content":null}}"#,
            ),
            (
                "response.output_item.added",
                r#"{"type":"response.output_item.added","item":{"type":"message","id":"msg_1","role":"assistant","content":[]}}"#,
            ),
            (
                "response.output_text.delta",
                r#"{"type":"response.output_text.delta","item_id":"msg_1","delta":"I am","obfuscation":"x1"}"#,
            ),
            (
                "response.output_text.done",
                r#"{"type":"response.output_text.done","item_id":"msg_1","text":"I am"}"#,
            ),
            (
                "response.completed",
                r#"{"type":"response.completed","response":{"status":"completed","output":[{"type":"reasoning","id":"rs_1","encrypted_content":"gAAAAAB-second","summary":[],"content":null},{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"I am"}]}]}}"#,
            ),
        ] {
            parser
                .push_frame(SseFrame {
                    event: Some(event.to_string()),
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        let reasoning: Vec<_> = parsed
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::ResponsesReasoning { item } => Some(item),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning.len(),
            1,
            "one item, kept once: {:?}",
            parsed.blocks
        );
        assert_eq!(reasoning[0]["encrypted_content"], "gAAAAAB-second");
        assert!(
            parsed
                .blocks
                .iter()
                .any(|block| matches!(block, Block::Text { text } if text == "I am"))
        );
    }

    #[test]
    fn openai_responses_reasoning_terminal_replacements_share_one_budget() {
        for event in ["response.completed", "response.done"] {
            let mut parser = ProviderStreamParser::new(RequestContract::OpenAiResponses, false);
            for (id, size) in [("rs_first", 1_000_000), ("rs_second", 3_000_000)] {
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(
                            serde_json::json!({
                                "type": "response.output_item.done",
                                "item": {"type": "reasoning", "id": id,
                                    "encrypted_content": "x".repeat(size), "summary": []}
                            })
                            .to_string(),
                        ),
                    })
                    .unwrap();
            }
            let mut output = serde_json::json!([
                {"type": "reasoning", "id": "rs_first",
                    "encrypted_content": "y".repeat(3_000_000), "summary": []},
                {"type": "reasoning", "id": "rs_new",
                    "encrypted_content": "new", "summary": []},
                {"type": "reasoning", "id": "rs_second",
                    "encrypted_content": "z".repeat(1_000_000), "summary": []}
            ]);
            let expected = vec![output[0].clone(), output[2].clone(), output[1].clone()];
            if event == "response.done" {
                output.as_array_mut().unwrap().reverse();
            }
            let wire = format!(
                "event: {event}\ndata: {}\n\n",
                serde_json::json!({
                    "type": event, "response": {"status": "completed", "output": output}
                })
            );
            let mut decoder = SseDecoder::new(sse_event_cap(RequestContract::OpenAiResponses));
            for chunk in wire.as_bytes().chunks(4093) {
                for frame in decoder.push(chunk).unwrap() {
                    parser.push_frame(frame).unwrap();
                }
            }
            for frame in decoder.finish().unwrap() {
                parser.push_frame(frame).unwrap();
            }
            let ProviderState::ChatGpt(state) = &parser.state else {
                unreachable!()
            };
            assert_eq!(
                state.reasoning_item_order,
                ["rs_first", "rs_second", "rs_new"]
            );
            assert_eq!(
                state.reasoning_item_bytes,
                output
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| serde_json::to_vec(item).unwrap().len())
                    .sum::<usize>()
            );
            let parsed = parser.finish().unwrap();
            let items = parsed
                .blocks
                .iter()
                .map(|block| match block {
                    Block::ResponsesReasoning { item } => item.clone(),
                    _ => panic!("unexpected block"),
                })
                .collect::<Vec<_>>();
            assert!(items == expected, "terminal snapshot was not retained");
        }
    }

    #[test]
    fn openai_responses_reasoning_terminal_rejects_invalid_snapshots_without_mutation() {
        for event in ["response.completed", "response.done"] {
            for invalid in [
                "overflow",
                "duplicate",
                "placeholder_first",
                "placeholder_last",
                "unfinished_tool",
            ] {
                let original = serde_json::json!({"type": "reasoning", "id": "rs_first",
                    "encrypted_content": "original", "summary": []});
                let mut parser = ProviderStreamParser::new(RequestContract::OpenAiResponses, false);
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(
                            serde_json::json!({
                                "type": "response.output_item.done", "item": original
                            })
                            .to_string(),
                        ),
                    })
                    .unwrap();
                let replacement = serde_json::json!({"type": "reasoning", "id": "rs_first",
                    "encrypted_content": "replacement", "summary": []});
                let placeholder =
                    serde_json::json!({"type": "reasoning", "id": "rs_first", "summary": []});
                let output = match invalid {
                    "duplicate" => serde_json::json!([replacement, replacement]),
                    "placeholder_first" => serde_json::json!([placeholder, replacement]),
                    "placeholder_last" => serde_json::json!([replacement, placeholder]),
                    "unfinished_tool" => {
                        parser.push_frame(SseFrame {
                            event: None,
                            data: Some(serde_json::json!({"type": "response.output_item.added", "item": {
                                "type": "function_call", "id": "fc_pending", "call_id": "call_pending",
                                "name": "todo_read", "arguments": ""}}).to_string()),
                        }).unwrap();
                        serde_json::json!([replacement])
                    }
                    "overflow" => {
                        parser.push_frame(SseFrame {
                            event: None,
                            data: Some(serde_json::json!({"type": "response.output_item.done", "item": {
                                "type": "reasoning", "id": "rs_omitted", "summary": [],
                                "encrypted_content": "y".repeat(2_200_000)}}).to_string()),
                        }).unwrap();
                        serde_json::json!([{"type": "reasoning", "id": "rs_first",
                            "encrypted_content": "x".repeat(2_200_000), "summary": []}])
                    }
                    _ => unreachable!(),
                };
                let ProviderState::ChatGpt(state) = &parser.state else {
                    unreachable!()
                };
                let original_items = state.reasoning_items.clone();
                let original_order = state.reasoning_item_order.clone();
                let original_bytes = state.reasoning_item_bytes;
                let wire = format!(
                    "event: {event}\ndata: {}\n\n",
                    serde_json::json!({
                        "type": event, "response": {"status": "completed", "output": output}
                    })
                );
                let mut decoder = SseDecoder::new(sse_event_cap(RequestContract::OpenAiResponses));
                let frame = decoder.push(wire.as_bytes()).unwrap().pop().unwrap();
                let error = parser.push_frame(frame).unwrap_err().to_string();
                let expected = match invalid {
                    "overflow" => "opaque reasoning items exceeded buffer cap",
                    "unfinished_tool" => {
                        "completed response omitted an unfinished streamed function item"
                    }
                    _ => "duplicate final reasoning item",
                };
                assert!(error.contains(expected), "{invalid}: {error}");
                let ProviderState::ChatGpt(state) = &parser.state else {
                    unreachable!()
                };
                assert!(
                    state.reasoning_items == original_items,
                    "{invalid}: rejected snapshot changed retained reasoning"
                );
                assert_eq!(state.reasoning_item_order, original_order);
                assert_eq!(state.reasoning_item_bytes, original_bytes);
                assert!(!state.completed);
                assert!(!state.response_reconciled);
                assert!(parser.finish().is_err());
            }
        }
    }

    #[test]
    fn openai_responses_reasoning_replacements_count_serialized_bytes_at_the_cap() {
        let contract = RequestContract::OpenAiResponses;
        let mut state = ChatGptState::default();
        let omitted = serde_json::json!({"type": "reasoning", "id": "rs_omitted",
            "encrypted_content": "retained", "summary": []});
        let mut replacement = serde_json::json!({"type": "reasoning", "id": "rs_replaced",
            "encrypted_content": "é\n\"\\", "summary": []});
        let overhead = serde_json::to_vec(&omitted).unwrap().len()
            + serde_json::to_vec(&replacement).unwrap().len();
        let padding = "x".repeat(REASONING_BUFFER_CAP - overhead);
        let mut encrypted = replacement["encrypted_content"]
            .as_str()
            .unwrap()
            .to_string();
        encrypted.push_str(&padding);
        replacement["encrypted_content"] = Value::String(encrypted);
        capture_openai_reasoning_items(
            contract,
            "test",
            &mut state,
            [
                omitted.as_object().unwrap(),
                replacement.as_object().unwrap(),
            ],
        )
        .unwrap();
        assert_eq!(state.reasoning_item_bytes, REASONING_BUFFER_CAP);
        let mut over = replacement.clone();
        let mut encrypted = over["encrypted_content"].as_str().unwrap().to_string();
        encrypted.push('x');
        over["encrypted_content"] = Value::String(encrypted);
        let error = capture_openai_reasoning_items(
            contract,
            "test",
            &mut state,
            [over.as_object().unwrap()],
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("opaque reasoning items exceeded buffer cap"),
            "{error}"
        );
        assert!(state.reasoning_items["rs_replaced"] == replacement);
        assert_eq!(state.reasoning_item_bytes, REASONING_BUFFER_CAP);
        let smaller = serde_json::json!({"type": "reasoning", "id": "rs_replaced",
            "encrypted_content": "smaller", "summary": []});
        capture_openai_reasoning_items(
            contract,
            "test",
            &mut state,
            [smaller.as_object().unwrap()],
        )
        .unwrap();
        assert_eq!(state.reasoning_item_order, ["rs_omitted", "rs_replaced"]);
        assert!(state.reasoning_items["rs_omitted"] == omitted);
        assert_eq!(
            state.reasoning_item_bytes,
            serde_json::to_vec(&omitted).unwrap().len()
                + serde_json::to_vec(&smaller).unwrap().len()
        );
    }

    #[test]
    fn openai_responses_invalid_reasoning_copies_do_not_erase_retained_items() {
        let original = serde_json::json!({"type": "reasoning", "id": "rs_retained",
            "encrypted_content": "valid", "summary": []});
        for invalid in [
            serde_json::json!({"type": "reasoning", "id": "rs_retained", "summary": []}),
            serde_json::json!({"type": "reasoning", "id": "rs_retained", "encrypted_content": null}),
            serde_json::json!({"type": "reasoning", "id": "rs_retained", "encrypted_content": ""}),
            serde_json::json!({"type": "reasoning", "id": "rs_retained", "encrypted_content": 42}),
            serde_json::json!({"type": "reasoning", "encrypted_content": "invalid"}),
            serde_json::json!({"type": "reasoning", "id": " \t", "encrypted_content": "invalid"}),
        ] {
            let mut parser = ProviderStreamParser::new(RequestContract::OpenAiResponses, false);
            for data in [
                serde_json::json!({"type": "response.output_item.done", "item": original}),
                serde_json::json!({"type": "response.output_item.done", "item": invalid}),
                serde_json::json!({"type": "response.completed", "response": {"status": "completed", "output": [invalid]}}),
            ] {
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(data.to_string()),
                    })
                    .unwrap();
            }
            let ProviderState::ChatGpt(state) = &parser.state else {
                unreachable!()
            };
            assert_eq!(state.reasoning_item_order, ["rs_retained"]);
            assert_eq!(
                state.reasoning_item_bytes,
                serde_json::to_vec(&original).unwrap().len()
            );
            assert!(matches!(parser.finish().unwrap().blocks.as_slice(),
                [Block::ResponsesReasoning { item }] if *item == original));
        }
    }

    #[test]
    fn responses_incomplete_terminals_do_not_replace_streamed_reasoning() {
        for contract in [
            RequestContract::OpenAiResponses,
            RequestContract::ChatGptResponses,
        ] {
            for reason in ["max_output_tokens", "content_filter"] {
                let original = serde_json::json!({"type": "reasoning", "id": "rs_streamed",
                    "encrypted_content": "streamed", "summary": []});
                let mut parser = ProviderStreamParser::new(contract, false);
                for data in [
                    serde_json::json!({"type": "response.output_item.done", "item": original}),
                    serde_json::json!({"type": "response.incomplete", "response": {
                        "status": "incomplete", "incomplete_details": {"reason": reason},
                        "output": [{"type": "reasoning", "id": "rs_streamed", "encrypted_content": "untrusted-terminal"}]}}),
                ] {
                    parser
                        .push_frame(SseFrame {
                            event: None,
                            data: Some(data.to_string()),
                        })
                        .unwrap();
                }
                let ProviderState::ChatGpt(state) = &parser.state else {
                    unreachable!()
                };
                if contract == RequestContract::OpenAiResponses && reason == "max_output_tokens" {
                    assert_eq!(
                        state.reasoning_item_bytes,
                        serde_json::to_vec(&original).unwrap().len()
                    );
                    assert!(matches!(parser.finish().unwrap().blocks.as_slice(),
                        [Block::ResponsesReasoning { item }] if *item == original));
                } else {
                    assert!(state.reasoning_items.is_empty());
                    assert!(state.reasoning_item_order.is_empty());
                    assert_eq!(state.reasoning_item_bytes, 0);
                    assert!(parser.finish().unwrap().blocks.is_empty());
                }
            }
        }
    }

    #[test]
    fn openai_responses_preserves_encrypted_reasoning_but_ignores_placeholders() {
        let mut parser = ProviderStreamParser::new(RequestContract::OpenAiResponses, false);
        for data in [
            r#"{"type":"response.output_item.done","item":{"type":"reasoning","id":"rs_1","summary":[]}}"#,
            r#"{"type":"response.completed","response":{"status":"completed","output":[{"type":"reasoning","id":"rs_1","encrypted_content":"encrypted-state","summary":[]}]}}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ResponsesReasoning { item }]
                if item["id"] == "rs_1"
                    && item["encrypted_content"] == "encrypted-state"
        ));

        let mut filtered = ProviderStreamParser::new(RequestContract::OpenAiResponses, false);
        for data in [
            r#"{"type":"response.output_item.done","item":{"type":"reasoning","id":"rs_filtered","encrypted_content":"filtered-state","summary":[]}}"#,
            r#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"content_filter"},"output":[]}}"#,
        ] {
            filtered
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = filtered.finish().unwrap();
        assert_eq!(
            parsed.stop_reason.as_deref(),
            Some("incomplete:content_filter")
        );
        assert!(parsed.blocks.is_empty(), "{:?}", parsed.blocks);

        let mut chatgpt = ProviderStreamParser::new(RequestContract::ChatGptResponses, false);
        chatgpt
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.completed","response":{"status":"completed","output":[{"type":"reasoning","id":"rs_1","encrypted_content":"encrypted-state","summary":[]}]}}"#
                        .to_string(),
                ),
            })
            .unwrap();
        assert!(chatgpt.finish().unwrap().blocks.is_empty());
    }

    #[test]
    fn compatible_stream_errors_retain_bounded_classification_fields() {
        for contract in [
            RequestContract::AnthropicMessages,
            RequestContract::OpenAiChatCompletions,
        ] {
            for (code, message, retry) in [
                ("1234", "Internal network failure", true),
                ("9999", "unrecognized failure", true),
                ("invalid_api_key", "try again", false),
                ("usage_limit_reached", "quota exhausted", false),
                ("invalid_request_error", "invalid request; try again", false),
                ("permission_error", "try again later", false),
                ("insufficient_quota", "try again later", false),
            ] {
                let mut parser = ProviderStreamParser::new(contract, false);
                let error = parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(
                            serde_json::json!({"error":{"code":code,"message":message}})
                                .to_string(),
                        ),
                    })
                    .unwrap_err()
                    .to_string();
                assert!(error.contains(code), "{error}");
                assert_eq!(
                    dext_core::recovery::classify_stream_error(&error).retry,
                    retry,
                    "{error}"
                );
            }
            let mut parser = ProviderStreamParser::new(contract, false);
            let error = parser.push_frame(SseFrame {
                event: None,
                data: Some(serde_json::json!({"error":{
                    "code":"1234", "message":"\u{1b}\n".repeat(2000), "untrusted_extra":"not retained"
                }}).to_string()),
            }).unwrap_err().to_string();
            assert!(error.len() < 800, "{}", error.len());
            assert!(!error.contains("not retained"));
            assert!(!error.contains('\u{1b}'));
        }
    }

    #[test]
    fn chatgpt_failed_response_preserves_bounded_retry_message() {
        let contract = RequestContract::ChatGptResponses;
        let mut parser = ProviderStreamParser::new(contract, false);
        let error = parser
            .push_frame(SseFrame {
                event: Some("response.failed".to_string()),
                data: Some(
                    r#"{"type":"response.failed","response":{"error":{"code":"server_error","message":"An error occurred while processing your request. You can retry your request, or contact us through our help center."}}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("server_error"), "{error}");
        assert!(error.contains("retry your request"), "{error}");
        assert!(error.len() < 700, "{error}");

        let mut parser = ProviderStreamParser::new(contract, false);
        let error = parser
            .push_frame(SseFrame {
                event: Some("response.failed".to_string()),
                data: Some(
                    r#"{"type":"response.failed","response":{"error":{"code":"server_error","message":"The request could not be completed."}}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("server_error"), "{error}");

        let mut parser = ProviderStreamParser::new(contract, false);
        let long_message = "x".repeat(2_000);
        let error = parser
            .push_frame(SseFrame {
                event: Some("response.failed".to_string()),
                data: Some(
                    serde_json::json!({
                        "type": "response.failed",
                        "response": {"error": {"message": long_message}}
                    })
                    .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.len() < 700, "{}", error.len());
        assert!(error.ends_with('…'), "{error}");
    }

    #[test]
    fn chatgpt_requires_added_item_before_deltas_and_complete_final_call() {
        let contract = RequestContract::ChatGptResponses;
        let mut parser = ProviderStreamParser::new(contract, false);
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{}"}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("unknown function item"), "{error}");

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.created","response":{"id":"r_1"}}"#,
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file"}}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"path\":"}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
            r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":2,"output_tokens":1},"output":[{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file","arguments":"{\"path\":\"README.md\"}"}]}}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert_eq!(parsed.unknown_events, 1);
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ToolUse { id, name, input }]
                if id == "call_1" && name == "read_file" && input["path"] == "README.md"
        ));

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1"}}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{}"}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.completed","response":{"status":"completed","output":[{"type":"function_call","id":"fc_1","name":"read_file","arguments":"{}"}]}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("missing output call_id"), "{error}");

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file"}}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"path\":\"README"}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"Cargo.toml\"}"}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("conflict with streamed prefix"), "{error}");

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file"}}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.completed","response":{"status":"completed","output":[{"type":"function_call","id":"fc_1","call_id":"call_2","name":"write_file","arguments":"{\"path\":\"README.md\"}"}]}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("conflicts with streamed state"), "{error}");

        // A terminal event that omits an already finalized function item is
        // accepted — observed with gpt-5.6 models on the ChatGPT backend.
        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file"}}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{}"}"#,
            r#"{"type":"response.completed","response":{"status":"completed","output":[]}}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ToolUse { id, name, .. }] if id == "call_1" && name == "read_file"
        ));

        // output_item.done alone finalizes a call when arguments.done never
        // arrives and the terminal output omits the item.
        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file"}}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"path\":"}"#,
            r#"{"type":"response.output_item.done","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file","arguments":"{\"path\":\"README.md\"}"}}"#,
            r#"{"type":"response.completed","response":{"status":"completed","output":[]}}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::ToolUse { id, name, input }]
                if id == "call_1" && name == "read_file" && input["path"] == "README.md"
        ));

        // output_item.done that contradicts streamed argument prefixes stays fatal.
        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file"}}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"path\":\"README"}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.output_item.done","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file","arguments":"{\"path\":\"Cargo.toml\"}"}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("conflicts with streamed state"), "{error}");

        // An item that never finished anywhere is still a protocol violation.
        let mut parser = ProviderStreamParser::new(contract, false);
        parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read_file"}}"#
                        .to_string(),
                ),
            })
            .unwrap();
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.completed","response":{"status":"completed","output":[]}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("omitted an unfinished streamed function item"),
            "{error}"
        );

        for terminal in [
            r#"{"type":"response.incomplete","response":{"status":"incomplete","output":[{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file","arguments":"{\"path\":\"README.md\"}"}]}}"#,
            r#"{"type":"response.incomplete","response":{"output":[]}}"#,
            r#"{"type":"response.completed","response":{"status":"incomplete","output":[]}}"#,
        ] {
            let mut parser = ProviderStreamParser::new(contract, false);
            for data in [
                r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#,
                r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
                terminal,
            ] {
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(data.to_string()),
                    })
                    .unwrap();
            }
            let parsed = parser.finish().unwrap();
            assert_eq!(parsed.stop_reason.as_deref(), Some("incomplete"));
            assert!(matches!(
                parsed.blocks.as_slice(),
                [Block::ToolUse { id, name, input }]
                    if id == "call_1"
                        && name == "write_file"
                        && input["path"] == "README.md"
            ));
        }

        // A function call truncated by an incomplete response is not executable,
        // even if the terminal snapshot contains a syntactically complete-looking
        // version. Discard it and let the agent issue a fresh request.
        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"path\":\"README"}"#,
            r#"{"type":"response.incomplete","response":{"status":"incomplete","output":[{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file","arguments":"{\"path\":\"README.md\"}"}]}}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert_eq!(parsed.stop_reason.as_deref(), Some("incomplete"));
        assert!(parsed.blocks.is_empty(), "{:?}", parsed.blocks);

        // The provider can also stop before producing any output item. This is
        // a recoverable terminal response, not a malformed SSE stream.
        let mut parser = ProviderStreamParser::new(contract, false);
        parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[]}}"#
                        .to_string(),
                ),
            })
            .unwrap();
        let parsed = parser.finish().unwrap();
        assert_eq!(
            parsed.stop_reason.as_deref(),
            Some("incomplete:max_output_tokens")
        );
        assert!(parsed.blocks.is_empty());

        let mut parser = ProviderStreamParser::new(contract, false);
        parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"content_filter"},"output":[]}}"#
                        .to_string(),
                ),
            })
            .unwrap();
        let parsed = parser.finish().unwrap();
        assert_eq!(
            parsed.stop_reason.as_deref(),
            Some("incomplete:content_filter")
        );
        assert!(parsed.blocks.is_empty());

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_text.delta","delta":"filtered draft"}"#,
            r#"{"type":"response.output_text.done","text":"filtered draft"}"#,
            r#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"content_filter"},"output":[]}}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert_eq!(
            parsed.stop_reason.as_deref(),
            Some("incomplete:content_filter")
        );
        assert!(parsed.blocks.is_empty());

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
            r#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"content_filter"},"output":[{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file","arguments":"{\"path\":\"README.md\"}"}]}}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert_eq!(
            parsed.stop_reason.as_deref(),
            Some("incomplete:content_filter")
        );
        assert!(parsed.blocks.is_empty());

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.completed","response":{"status":"failed","output":[]}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("terminal status was not usable"), "{error}");

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.incomplete","response":{"status":"completed","output":[]}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("conflicted with response status"), "{error}");

        for unfinished_event in [
            r#"{"type":"response.output_text.delta","delta":"partial"}"#,
            r#"{"type":"response.reasoning_summary_text.delta","delta":"partial"}"#,
        ] {
            let mut parser = ProviderStreamParser::new(contract, false);
            for data in [
                unfinished_event,
                r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#,
                r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
                r#"{"type":"response.incomplete","response":{"status":"incomplete","output":[]}}"#,
            ] {
                parser
                    .push_frame(SseFrame {
                        event: None,
                        data: Some(data.to_string()),
                    })
                    .unwrap();
            }
            let parsed = parser.finish().unwrap();
            assert_eq!(parsed.stop_reason.as_deref(), Some("incomplete"));
            assert!(matches!(
                parsed.blocks.as_slice(),
                [Block::ToolUse { id, name, input }]
                    if id == "call_1"
                        && name == "write_file"
                        && input["path"] == "README.md"
            ));
        }

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let error = parser.finish().unwrap_err().to_string();
        assert!(error.contains("unexpected EOF"), "{error}");

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#,
            r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","arguments":"{\"path\":\"README.md\"}"}"#,
            "[DONE]",
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let error = parser.finish().unwrap_err().to_string();
        assert!(
            error.contains("completed response terminal event"),
            "{error}"
        );

        let mut parser = ProviderStreamParser::new(contract, false);
        for data in [
            r#"{"type":"response.output_text.delta","delta":"complete text"}"#,
            "[DONE]",
        ] {
            parser
                .push_frame(SseFrame {
                    event: None,
                    data: Some(data.to_string()),
                })
                .unwrap();
        }
        let parsed = parser.finish().unwrap();
        assert!(matches!(
            parsed.blocks.as_slice(),
            [Block::Text { text }] if text == "complete text"
        ));

        let mut parser = ProviderStreamParser::new(contract, false);
        parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.completed","response":{"status":"completed"}}"#
                        .to_string(),
                ),
            })
            .unwrap();
        let error = parser
            .push_frame(SseFrame {
                event: None,
                data: Some(
                    r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"write_file"}}"#
                        .to_string(),
                ),
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("after stream completion"), "{error}");
    }

    #[test]
    fn protocol_error_labels_are_bounded_and_do_not_echo_payloads() {
        let event = format!("{} secret-token", "x".repeat(200));
        let mut parser = ProviderStreamParser::new(RequestContract::ChatGptResponses, false);
        let error = parser
            .push_frame(SseFrame {
                event: Some(event),
                data: Some(r#"{"type":"different"}"#.to_string()),
            })
            .unwrap_err()
            .to_string();
        assert!(error.len() < 180, "{error}");
        assert!(!error.contains("secret-token"), "{error}");
    }

    #[test]
    fn decodes_split_mixed_delimiters_comments_and_multiline_data() {
        let mut decoder = SseDecoder::new(1024);
        assert!(
            decoder
                .push(b": keep-alive\r\nevent: update\r\nda")
                .unwrap()
                .is_empty()
        );
        let frames = decoder
            .push(b"ta: first\r\ndata: second\r\n\ndata: third\n\n")
            .unwrap();
        assert_eq!(
            frames,
            vec![
                SseFrame {
                    event: Some("update".to_string()),
                    data: Some("first\nsecond".to_string()),
                },
                SseFrame {
                    event: None,
                    data: Some("third".to_string()),
                },
            ]
        );
    }

    #[test]
    fn accepts_comment_keepalive_and_final_unterminated_frame() {
        let mut decoder = SseDecoder::new(1024);
        let frames = decoder.push(b": ping\n\ndata: final").unwrap();
        assert_eq!(
            frames,
            vec![SseFrame {
                event: None,
                data: None
            }]
        );
        assert_eq!(
            decoder.finish().unwrap(),
            vec![SseFrame {
                event: None,
                data: Some("final".to_string()),
            }]
        );
    }

    #[test]
    fn rejects_oversized_and_non_utf8_frames_without_echoing_payload() {
        let mut decoder = SseDecoder::new(4);
        let error = decoder.push(b"data: secret").unwrap_err().to_string();
        assert!(error.contains("exceeded 4 bytes"), "{error}");
        assert!(!error.contains("secret"), "{error}");

        let mut decoder = SseDecoder::new(32);
        let error = decoder
            .push(&[b'd', b'a', b't', b'a', b':', 0xff, b'\n', b'\n'])
            .unwrap_err()
            .to_string();
        assert!(error.contains("not valid UTF-8"), "{error}");
    }
}
