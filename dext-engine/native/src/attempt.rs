//! The response half of one provider attempt, with no transport: the host's HTTP
//! layer (reqwest natively, `fetch` in an app) pushes in what it receives and gets
//! the recorded response, or why there is none. Native and embedded sends record the
//! same bytes for the same stream. Failures never imply that the request was not
//! executed or billed.
use crate::sse::{SseDecoder, SseFrame};
use crate::streaming::{ProviderStreamParser, StreamUpdate, sse_event_cap};
use dext_core::model::{Identity, ModelWait, Phase};
use dext_core::recovery::Contract;
use std::time::Duration;

/// Largest response body one attempt reads.
pub const MAX_WIRE_RESPONSE: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptError {
    Invalid,
    Unauthorized,
    Interrupted,
    Deadline,
    Transport,
    /// The connection could not be made (refused, unresolved, TLS or proxy refusal), so
    /// no byte of the request was sent: a known outcome, never billed.
    Unsent,
    Http(u16),
    Protocol,
    Exhausted,
}
impl std::fmt::Display for AttemptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "provider attempt: {self:?}")
    }
}
impl std::error::Error for AttemptError {}

/// What a provider answered when it refused a request with a non-2xx status before
/// any stream: the status, its `Retry-After` and the start of the body. Diagnostic
/// input for host retry policy; it never proves the request was not billed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rejection {
    pub status: u16,
    pub retry_after: Option<Duration>,
    pub body: String,
}

/// Longest rejection body kept.
pub const MAX_REJECTION_BODY: usize = 4096;

/// Longest reason kept for a `Protocol` error.
const MAX_FAILURE: usize = 600;

/// A parse error as one bounded line (its causes joined).
fn failure_text(error: &anyhow::Error) -> String {
    let text = format!("{error:#}").replace(['\n', '\r'], " ");
    match text.char_indices().nth(MAX_FAILURE) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// Stream frames that come before any output: the message/response opening, keepalives,
/// and Chat Completions chunks whose delta carries nothing yet.
fn preamble(frame: &SseFrame) -> bool {
    let data = frame.data.as_deref().unwrap_or_default();
    if data.is_empty() {
        return true;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
        return false;
    };
    let kind = frame
        .event
        .as_deref()
        .or_else(|| value["type"].as_str())
        .unwrap_or_default();
    if matches!(
        kind,
        "message_start" | "ping" | "response.created" | "response.in_progress" | "response.queued"
    ) {
        return true;
    }
    value["choices"].as_array().is_some_and(|choices| {
        choices.iter().all(|choice| {
            choice["delta"].as_object().is_none_or(|delta| {
                delta
                    .iter()
                    .all(|(key, value)| key == "role" || value.is_null())
            })
        })
    })
}

/// A streamed error as the refusal it stands for: Anthropic `error` events, Responses
/// `error`/`response.failed`, and Chat Completions `{"error": ...}` chunks. The status
/// is the HTTP status the same refusal has when sent before the stream.
fn stream_refusal(frame: &SseFrame) -> Option<Rejection> {
    let data = frame.data.as_deref()?;
    let value = serde_json::from_str::<serde_json::Value>(data).ok()?;
    let kind = frame
        .event
        .as_deref()
        .or_else(|| value["type"].as_str())
        .unwrap_or_default();
    let error = match kind {
        "response.failed" => &value["response"]["error"],
        "error" => {
            if value["error"].is_object() {
                &value["error"]
            } else {
                &value
            }
        }
        _ if value["error"].is_object() && value.get("choices").is_none() => &value["error"],
        _ => return None,
    };
    let code = [&error["type"], &error["code"]]
        .iter()
        .filter_map(|field| field.as_str())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    let status = if code.contains("overloaded") {
        529
    } else if code.contains("rate_limit") {
        429
    } else if code.contains("context_length")
        || code.contains("invalid_request")
        || code.contains("request_too_large")
    {
        400
    } else if code.contains("timeout") {
        504
    } else {
        500
    };
    let mut body = data.to_string();
    if body.len() > MAX_REJECTION_BODY {
        let mut end = MAX_REJECTION_BODY;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body.truncate(end);
    }
    Some(Rejection {
        status,
        retry_after: None,
        body,
    })
}

/// The contract named by an identity, or `Invalid`.
pub fn contract(identity: &Identity) -> Result<Contract, AttemptError> {
    match identity.contract.as_str() {
        "anthropic-messages" => Ok(Contract::AnthropicMessages),
        "openai-chat-completions" => Ok(Contract::OpenAiChatCompletions),
        "openai-responses" => Ok(Contract::OpenAiResponses),
        "chatgpt-responses" => Ok(Contract::ChatGptResponses),
        "chatgpt-plan" => Ok(Contract::ChatGptPlan),
        _ => Err(AttemptError::Invalid),
    }
}

/// Whether a response's `Content-Type` allows reading it as the stream. The ChatGPT
/// Codex backend streams SSE without any Content-Type header, so only a declared
/// non-SSE type is refused; the SSE parser validates framing.
pub fn event_stream(content_type: Option<&str>) -> bool {
    content_type.is_none_or(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/event-stream"))
    })
}

/// A refusal before any stream: `status`, its `Retry-After` header and up to
/// `MAX_REJECTION_BODY` bytes of its body.
pub fn rejection(status: u16, retry_after: Option<&str>, body: &[u8]) -> Rejection {
    Rejection {
        status,
        retry_after: retry_after
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_secs),
        body: String::from_utf8_lossy(&body[..body.len().min(MAX_REJECTION_BODY)]).into_owned(),
    }
}

/// Where a model request may go, the one rule every host and the transport hold to
/// (a host checks it before it reserves a request, so a refused address is never
/// recorded as sent): HTTPS, or HTTP to this computer (a literal loopback address, or
/// `localhost`, which the transport and browsers keep on this computer whatever a
/// resolver says), with no user info and no fragment.
pub fn endpoint_allowed(endpoint: &str) -> bool {
    let lower = endpoint.to_ascii_lowercase();
    let (secure, rest) = match (
        lower.strip_prefix("https://"),
        lower.strip_prefix("http://"),
    ) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        _ => return false,
    };
    if endpoint.contains('#') {
        return false;
    }
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if secure {
        return true;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    };
    // An IPv6 address is written in brackets (`[::1]:8080`); a name or an IPv4 address
    // is not.
    match host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
    {
        Some(v6) => v6
            .parse::<std::net::Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => {
            host == LOCALHOST
                || host
                    .parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }
    }
}

/// The name of this computer in an address (`endpoint_allowed`).
pub const LOCALHOST: &str = "localhost";

/// One attempt's response stream, parsed as it arrives.
pub struct WireAttempt {
    decoder: SseDecoder,
    parser: ProviderStreamParser,
    total: usize,
    generating: bool,
    rejection: Option<Rejection>,
    /// Why the last `Protocol` error from `push` was raised (the parser's words).
    failure: Option<String>,
}

impl WireAttempt {
    /// For the request `waiting` is about to send (it must be waiting).
    pub fn new<B: AsRef<[u8]> + Clone>(
        waiting: &ModelWait<B>,
        capture_reasoning: bool,
        preserve_timing_cache: bool,
    ) -> Result<Self, AttemptError> {
        if waiting.phase() != Phase::Waiting {
            return Err(AttemptError::Invalid);
        }
        let contract = contract(waiting.request().identity())?;
        Ok(Self {
            decoder: SseDecoder::new(sse_event_cap(contract)),
            parser: ProviderStreamParser::new(contract, preserve_timing_cache)
                .request_identity(waiting.request().identity())
                .capture_openai_reasoning(capture_reasoning),
            total: 0,
            generating: false,
            rejection: None,
            failure: None,
        })
    }

    /// Keeps an OpenAI Chat server's reasoning for a reader where it is not captured to
    /// be sent back (`ProviderStreamParser::show_openai_reasoning`).
    pub fn show_reasoning(mut self, enabled: bool) -> Self {
        self.parser = self.parser.show_openai_reasoning(enabled);
        self
    }

    /// Takes the next chunk of the body: the preview updates it completes. An error
    /// the provider streams before any output is a refusal like an HTTP one
    /// (`Http(status)`; `take_rejection` has its detail).
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<StreamUpdate>, AttemptError> {
        self.total = self
            .total
            .checked_add(chunk.len())
            .ok_or(AttemptError::Exhausted)?;
        if self.total > MAX_WIRE_RESPONSE {
            return Err(AttemptError::Exhausted);
        }
        let mut updates = Vec::new();
        let frames = match self.decoder.push(chunk) {
            Ok(frames) => frames,
            Err(error) => return Err(self.protocol(&error)),
        };
        for frame in frames {
            match stream_refusal(&frame) {
                Some(rejection) if !self.generating => {
                    let status = rejection.status;
                    self.rejection = Some(rejection);
                    return Err(AttemptError::Http(status));
                }
                None if !preamble(&frame) => self.generating = true,
                _ => {}
            }
            match self.parser.push_frame(frame) {
                Ok(more) => updates.extend(more),
                Err(error) => return Err(self.protocol(&error)),
            }
        }
        Ok(updates)
    }

    /// A `Protocol` error, its reason kept for `take_failure`.
    fn protocol(&mut self, error: &anyhow::Error) -> AttemptError {
        self.failure = Some(failure_text(error));
        AttemptError::Protocol
    }

    /// Why the last `Protocol` error from `push` was raised, taken once: the parser's
    /// words (which event, what was wrong, or the error the provider streamed).
    pub fn take_failure(&mut self) -> Option<String> {
        self.failure.take()
    }

    /// The refusal behind the last `Http` error from `push`, taken once.
    pub fn take_rejection(&mut self) -> Option<Rejection> {
        self.rejection.take()
    }

    /// The body ended: the response recorded for `waiting`, passing the last preview
    /// updates to `observe`.
    pub fn finish<B: AsRef<[u8]> + Clone>(
        self,
        waiting: &ModelWait<B>,
        observe: &dyn Fn(&StreamUpdate),
    ) -> Result<ModelWait<B>, AttemptError> {
        self.finish_explained(waiting, observe)
            .map_err(|(error, _)| error)
    }

    /// As `finish`, with why a `Protocol` error was raised (the parser's words).
    pub fn finish_explained<B: AsRef<[u8]> + Clone>(
        self,
        waiting: &ModelWait<B>,
        observe: &dyn Fn(&StreamUpdate),
    ) -> Result<ModelWait<B>, (AttemptError, Option<String>)> {
        let protocol = |error: anyhow::Error| (AttemptError::Protocol, Some(failure_text(&error)));
        let mut parser = self.parser;
        for frame in self.decoder.finish().map_err(protocol)? {
            for update in parser.push_frame(frame).map_err(protocol)? {
                observe(&update);
            }
        }
        let response = parser.finish().map_err(protocol)?;
        let bytes = response
            .checkpoint()
            .map_err(|_| (AttemptError::Exhausted, None))?;
        waiting
            .record(waiting.request(), waiting.attempt(), &bytes)
            .map_err(|_| {
                (
                    AttemptError::Protocol,
                    Some("the response could not be recorded".into()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dext_core::model::{Encoding, PreparedRequest};

    fn waiting(contract: &str) -> ModelWait<Vec<u8>> {
        ModelWait::new(
            PreparedRequest::new(
                Identity {
                    effect: "fixture/m/1".into(),
                    provider: "fixture".into(),
                    contract: contract.into(),
                    endpoint: "https://example.invalid/v1".into(),
                    model: "fixture".into(),
                    credential_scope: "operator".into(),
                    configuration: "policy".into(),
                },
                Encoding::Json,
                b"{}".to_vec(),
            )
            .unwrap(),
        )
        .start()
        .unwrap()
    }

    const CHAT: &str = concat!(
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );

    #[test]
    fn idless_calls_are_scoped_to_the_request_and_replay_deterministically() {
        let body = b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"lookup\",\"arguments\":\"{}\"}},{\"index\":1,\"function\":{\"name\":\"lookup\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n";
        let parsed = |effect: &str| {
            let original = waiting("openai-chat-completions");
            let mut identity = original.request().identity().clone();
            identity.effect = effect.into();
            let request = ModelWait::new(
                PreparedRequest::new(identity, Encoding::Json, b"{}".to_vec()).unwrap(),
            )
            .start()
            .unwrap();
            let mut attempt = WireAttempt::new(&request, false, false).unwrap();
            for part in body.chunks(7) {
                attempt.push(part).unwrap();
            }
            let recorded = attempt.finish(&request, &|_| {}).unwrap();
            dext_transcript::checkpoint::NativeResponse::restore(recorded.response().unwrap())
                .unwrap()
        };
        let first = parsed("turn/m/1");
        assert_eq!(
            first.checkpoint().unwrap(),
            parsed("turn/m/1").checkpoint().unwrap()
        );
        let ids = |response: &dext_transcript::checkpoint::NativeResponse| {
            response
                .blocks
                .iter()
                .filter_map(|block| match block {
                    dext_transcript::Block::ToolUse { id, .. } => Some(id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let first = ids(&first);
        assert_ne!(first[0], first[1]);
        assert_ne!(first, ids(&parsed("turn/m/2")));
        assert!(
            first
                .iter()
                .all(|id| id.len() <= 64
                    && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
        );
    }

    #[test]
    fn endpoints_need_https_or_http_on_this_computer() {
        for good in [
            "https://api.example.com/v1/chat",
            "HTTPS://api.example.com",
            "http://127.0.0.1:8080/v1",
            "http://127.9.9.9/x?y=1",
            "http://[::1]:8080/v1",
            "http://[::1]/v1",
            "http://localhost:8080/v1",
            "http://LocalHost/v1/chat/completions?x=1",
        ] {
            assert!(endpoint_allowed(good), "{good}");
        }
        for bad in [
            "http://example.com/v1",
            // Names that only look like this computer's.
            "http://localhost.example.com/v1",
            "http://localhost.:8080/v1",
            "http://127.0.0.1.example.com/v1",
            "http://[localhost]/v1",
            "http://[127.0.0.1]/v1",
            "http://localhost@example.com/v1",
            "http://localhost:8080@example.com/v1",
            "http://localhost\\example.com/v1",
            "http://local\thost/v1",
            "http://%6cocalhost/v1",
            "http://0.0.0.0:8080/v1",
            "http://192.168.1.5:8080/v1",
            "https://user:pass@example.com/",
            "https://example.com/#frag",
            "ftp://example.com",
            "https://",
            "http://10.0.0.1/",
            "http://[::2]:8080/",
            "http://::1/",
        ] {
            assert!(!endpoint_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn only_a_declared_non_sse_type_is_refused() {
        assert!(event_stream(None));
        assert!(event_stream(Some("text/event-stream; charset=utf-8")));
        assert!(event_stream(Some(" Text/Event-Stream")));
        assert!(!event_stream(Some("application/json")));
    }

    #[test]
    fn rejections_keep_status_retry_after_and_a_bounded_body() {
        let body = vec![b'x'; MAX_REJECTION_BODY + 10];
        let refused = rejection(429, Some(" 12 "), &body);
        assert_eq!(refused.status, 429);
        assert_eq!(refused.retry_after, Some(Duration::from_secs(12)));
        assert_eq!(refused.body.len(), MAX_REJECTION_BODY);
        assert_eq!(rejection(503, Some("soon"), b"").retry_after, None);
    }

    #[test]
    fn a_stream_records_the_same_response_however_it_is_chunked() {
        let waiting = self::waiting("openai-chat-completions");
        let whole = {
            let mut attempt = WireAttempt::new(&waiting, false, false).unwrap();
            let updates = attempt.push(CHAT.as_bytes()).unwrap();
            assert!(!updates.is_empty(), "text deltas preview the reply");
            attempt.finish(&waiting, &|_| {}).unwrap()
        };
        let mut attempt = WireAttempt::new(&waiting, false, false).unwrap();
        for byte in CHAT.as_bytes() {
            attempt.push(std::slice::from_ref(byte)).unwrap();
        }
        let split = attempt.finish(&waiting, &|_| {}).unwrap();
        assert_eq!(whole.checkpoint(), split.checkpoint());
        assert_eq!(whole.phase(), Phase::Recorded);
    }

    #[test]
    fn an_error_streamed_before_any_output_is_a_refusal() {
        let waiting = self::waiting("anthropic-messages");
        let mut attempt = WireAttempt::new(&waiting, false, false).unwrap();
        let stream = concat!(
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\n\n",
        );
        assert_eq!(
            attempt.push(stream.as_bytes()).unwrap_err(),
            AttemptError::Http(529)
        );
        assert_eq!(attempt.take_rejection().unwrap().status, 529);
        assert!(attempt.take_rejection().is_none(), "taken once");
    }

    #[test]
    fn a_protocol_error_keeps_its_reason() {
        let waiting = self::waiting("openai-chat-completions");
        // Mid-reply: the provider's own error, after text began.
        let mut attempt = WireAttempt::new(&waiting, false, false).unwrap();
        let stream = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n",
            "data: {\"error\":{\"code\":\"server_error\",\"message\":\"try\\nagain\"}}\n\n",
        );
        assert_eq!(
            attempt.push(stream.as_bytes()).unwrap_err(),
            AttemptError::Protocol
        );
        let reason = attempt.take_failure().unwrap();
        assert!(
            reason.contains("server_error") && reason.contains("try"),
            "{reason}"
        );
        assert!(!reason.contains('\n'), "one line: {reason}");
        assert!(attempt.take_failure().is_none(), "taken once");
        // At the end: a stream that stops before it is complete.
        let mut attempt = WireAttempt::new(&waiting, false, false).unwrap();
        attempt
            .push(b"data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n")
            .unwrap();
        let (error, reason) = attempt.finish_explained(&waiting, &|_| {}).unwrap_err();
        assert_eq!(error, AttemptError::Protocol);
        assert!(reason.unwrap().contains("unexpected EOF"));
    }

    #[test]
    fn oversized_and_malformed_streams_fail_closed() {
        let fixture = self::waiting("openai-chat-completions");
        let waiting = &fixture;
        let mut attempt = WireAttempt::new(waiting, false, false).unwrap();
        assert_eq!(
            attempt
                .push(&vec![b' '; MAX_WIRE_RESPONSE + 1])
                .unwrap_err(),
            AttemptError::Exhausted
        );
        let mut attempt = WireAttempt::new(waiting, false, false).unwrap();
        attempt
            .push(b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n")
            .unwrap();
        assert!(
            attempt.finish(waiting, &|_| {}).is_err(),
            "no end of stream"
        );
        assert_eq!(
            WireAttempt::new(&self::waiting("unknown"), false, false).err(),
            Some(AttemptError::Invalid)
        );
    }
}
