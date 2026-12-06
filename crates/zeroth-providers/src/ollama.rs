//! Ollama's native chat API as a wire format (`wire_api = "ollama"`) — the
//! fourth after Chat Completions, Responses and Messages. See
//! `docs/providers/ollama.md`.
//!
//! Ollama's OpenAI-compatible `/v1` endpoint cannot carry `options.num_ctx`,
//! the context window a model is loaded with, and that is why this module
//! exists. On most machines the server default is 4096 tokens, and a prompt
//! that outgrows it is **silently** truncated from the front: tools and the
//! system prompt survive, the conversation does not. The native wire sets the
//! window per request, so the footer gauges against exactly what the server
//! holds.
//!
//! This module is therefore a **translation** in both directions between the
//! native shape and the Chat Completions currency the rest of the crate uses
//! ([`ChatMessage`] in, [`Delta`] / `StreamOutcome` out) — the same contract
//! [`super::responses`] and [`super::anthropic`] keep. Five shapes differ:
//!
//! - **The stream is NDJSON** — one JSON object per line, not SSE.
//! - **A tool call arrives whole** on one frame, its `arguments` a JSON
//!   sent as JSON text.
//! - Pictures travel as raw base64 in a message's `images` array; there is
//!   no `data:` URL part here.
//! - Reasoning shows up as `message.thinking`, while the request's `think`
//!   is a switch — a level string only for gpt-oss.
//! - A result message identifies its tool by name in `tool_name`, next to
//!   the id of the call it answers.
//!
//! All translation is pure and covered by tests; [`super::openai`] owns the
//! chat HTTP and [`super::models`] the catalog fetch.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::Deserialize;
use serde_json::{Value, json};

use super::reasoning::{ReasoningEffort, ReasoningSupport, ThinkingMode};
use super::{ChatMessage, ContentPart, LlmError, MessageContent, Result};
use crate::config::ModelConfig;
use crate::models::ModelEntry;
use crate::openai::Delta;
use crate::thinking::{ChatStreamResult, ThinkingSplitter};
use zeroth_model::events::{TokenUsage, ToolCallFragment};
use zeroth_model::tools::ToolCallRequest;

/// The address a local server uses by default, and the one `/login`
/// pre-fills.
pub const DEFAULT_HOST: &str = "http://127.0.0.1:11434";

/// The port assumed when a host names none.
const DEFAULT_PORT: &str = "11434";

/// The `options.num_ctx` ceiling for a request when neither a Modelfile
/// `num_ctx` nor `OLLAMA_CONTEXT_LENGTH` names a window, and always
/// clamped to the model's capacity. A bare server offers 4096, too small
/// for one agentic turn with a file read; the model's true maximum (128K,
/// 256K) exhausts a GPU. 32K matches Ollama's middle VRAM tier and Cline's
/// default; `ZEROTH_CONTEXT_WINDOW` raises it. See
/// `docs/providers/ollama.md`.
pub const DEFAULT_NUM_CTX_CAP: u64 = 32_768;

/// The variable holding the server's own default; this process reads it
/// as a mirror of how `ollama serve` was launched.
pub const CONTEXT_LENGTH_ENV: &str = "OLLAMA_CONTEXT_LENGTH";

/// The model family whose thinking takes a **level** rather than a switch.
const LEVELLED_FAMILY: &str = "gptoss";

// ---------------------------------------------------------------------------
// The host
// ---------------------------------------------------------------------------

/// Split `raw` into scheme, the scheme's own default port, and the remainder.
fn scheme_parts(raw: &str) -> (&str, &'static str, &str) {
    match raw.split_once("://") {
        Some(("http", rest)) => ("http", "80", rest),
        Some(("https", rest)) => ("https", "443", rest),
        Some((scheme, rest)) => (scheme, DEFAULT_PORT, rest),
        // `OLLAMA_HOST=ollama.com` is how the CLI names the cloud.
        None if raw == "ollama.com" => ("https", "443", "ollama.com:443"),
        None => ("http", DEFAULT_PORT, raw),
    }
}

/// Split an authority into usable host and port strings, falling back to the
/// given default port whenever the port is absent or out of range.
fn authority_parts(hostport: &str, default_port: &str) -> (String, String) {
    if let Some((host, port)) = host_port_pair(hostport) {
        let valid = port
            .parse::<u32>()
            .ok()
            .filter(|&n| n <= 65_535)
            .map_or_else(|| default_port.to_string(), |_| port.to_string());
        return (host.to_string(), valid);
    }
    let bare = hostport.trim_matches(|c| c == '[' || c == ']');
    let host = if bare.is_empty() {
        "127.0.0.1".to_string()
    } else if bare.parse::<IpAddr>().is_ok() {
        bare.to_string()
    } else {
        hostport.to_string()
    };
    (host, default_port.to_string())
}

/// Interpret an `OLLAMA_HOST`-style value the way Ollama does. No scheme
/// means `http`; no port means the scheme's default (11434 for http); a
/// lone `ollama.com` becomes the cloud over https. Paths and explicit
/// ports survive, a bad port falls back, and `0.0.0.0` or `::` becomes
/// loopback. An empty value is the local default; a complete URL is
/// returned untouched.
#[must_use]
pub fn host_url(raw: &str) -> String {
    let (scheme, fallback_port, rest) = scheme_parts(raw.trim());
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = authority_parts(authority, fallback_port);
    let host = connectable_host(&host);
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        format!("{scheme}://{host}:{port}")
    } else {
        format!("{scheme}://{host}:{port}/{path}")
    }
}

/// A bind address a client cannot usefully connect to becomes loopback, and
/// an IPv6 literal is bracketed for a URL.
fn connectable_host(host: &str) -> String {
    let host = match host {
        "0.0.0.0" => "127.0.0.1".to_string(),
        "::" => "::1".to_string(),
        other => other.to_string(),
    };
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    }
}

/// Go's `net.SplitHostPort`: `host:port`, or `[v6]:port`. `None` when there
/// is no port to split off (or too many colons for an unbracketed host).
fn host_port_pair(hostport: &str) -> Option<(&str, &str)> {
    if let Some(after_open) = hostport.strip_prefix('[') {
        let (host, tail) = after_open.split_once(']')?;
        return tail.strip_prefix(':').map(|port| (host, port));
    }
    match hostport.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Some((host, port)),
        _ => None,
    }
}

/// Does this base point at ollama.com? The hosted service loads a model at
/// its full window, so it is never capped here.
#[must_use]
pub fn is_cloud_host(base: &str) -> bool {
    let scheme_less = base
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = scheme_less.split(['/', ':']).next().unwrap_or_default();
    host.eq_ignore_ascii_case("ollama.com")
}

// ---------------------------------------------------------------------------
// The request body
// ---------------------------------------------------------------------------

/// The streamed `/api/chat` body as a JSON tree — the tests' window onto
/// the request. Production uses [`RequestSource`], which serializes the
/// same body while borrowing the messages.
///
/// The window is `options.num_ctx`, with temperature beside it. Tool specs
/// are passed through: Ollama's schema is already the Chat Completions one,
/// only without `tool_choice`. The thinking mode becomes [`think_value`].
/// An `options` table in the file merges **below** the session's own keys,
/// so a `num_gpu` travels while a stale `num_ctx` cannot override the
/// gauge.
#[must_use]
pub fn build_payload(cfg: &ModelConfig, tools: &[Value], messages: &[ChatMessage]) -> Value {
    serde_json::to_value(compose(cfg, tools, messages)).unwrap_or(Value::Null)
}

/// The `/api/chat` request as it is serialized: the `messages` **borrowed
/// from the conversation** — a picture's base64 is a slice of the session's
/// one shared encoding, never a copy into a tree (`docs/architecture/memory.md`) — beside
/// every other field in one small map.
#[derive(serde::Serialize)]
struct RequestBody<'a> {
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
    messages: Vec<WireMessage<'a>>,
}

/// The session's own `options` entries, before the file's fill the gaps.
fn session_options(cfg: &ModelConfig) -> serde_json::Map<String, Value> {
    let mut options = serde_json::Map::new();
    if let Some(window) = cfg.context {
        options.insert("num_ctx".to_string(), json!(window));
    }
    if let Some(temperature) = cfg.temperature {
        options.insert("temperature".to_string(), json!(temperature));
    }
    options
}

/// Assemble the whole request: the fixed fields, the options table (file
/// values under the session's), and the borrowed messages.
fn compose<'a>(cfg: &ModelConfig, tools: &[Value], messages: &'a [ChatMessage]) -> RequestBody<'a> {
    let mut fields = serde_json::Map::with_capacity(8);
    fields.insert("model".to_string(), json!(cfg.model));
    fields.insert("stream".to_string(), Value::Bool(true));
    if !tools.is_empty() {
        fields.insert("tools".to_string(), Value::Array(tools.to_vec()));
    }
    if let Some(mode) = cfg.thinking {
        fields.insert("think".to_string(), think_value(mode));
    }
    // The session's own knobs go in first; file-configured ones then fill the
    // gaps without overriding them.
    let mut options = session_options(cfg);
    let mut extra = cfg.extra_body.clone();
    let file_options = match extra
        .remove("options")
        .and_then(|value| value.as_object().cloned())
    {
        Some(table) => table,
        None => serde_json::Map::new(),
    };
    for (key, value) in extra {
        fields.insert(key, value);
    }
    for (key, value) in file_options {
        options.entry(key).or_insert(value);
    }
    // The output cap rides Ollama's own `num_predict`; a value in the user's
    // `options` table wins (the file's entries went in above).
    options
        .entry("num_predict".to_string())
        .or_insert_with(|| json!(cfg.output_cap(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS)));
    if !options.is_empty() {
        fields.insert("options".to_string(), Value::Object(options));
    }
    cfg.drop_refused(&mut fields);
    RequestBody {
        fields,
        messages: wire_messages(messages),
    }
}

/// The owned inputs the serializer thread writes from
/// ([`super::body::BodySource`]): config, tool specs, and this round's
/// messages — whose pictures remain shared, never copied.
pub struct RequestSource {
    settings: ModelConfig,
    specs: Vec<Value>,
    turns: Vec<ChatMessage>,
}

impl RequestSource {
    #[must_use]
    pub fn new(cfg: ModelConfig, tools: Vec<Value>, messages: Vec<ChatMessage>) -> Self {
        Self {
            settings: cfg,
            specs: tools,
            turns: messages,
        }
    }
}

impl super::body::BodySource for RequestSource {
    fn write_to(&self, out: &mut dyn std::io::Write) -> serde_json::Result<()> {
        super::body::write_json_streaming(out, &compose(&self.settings, &self.specs, &self.turns))
    }
}

/// The `think` value for a mode. On/off reasoners take a bool: `false` is
/// what quiets a qwen3 or deepseek-r1, while omitting the field means the
/// model's default, which is *on*. gpt-oss takes a level string instead,
/// because its thinking is a depth, not a switch.
#[must_use]
pub fn think_value(mode: ThinkingMode) -> Value {
    match mode {
        ThinkingMode::Effort(effort) => json!(think_level(effort)),
        ThinkingMode::On => Value::Bool(true),
        ThinkingMode::Off => Value::Bool(false),
    }
}

/// Ollama's three levels, onto which the crate's wider ladder is clamped
/// the way Ollama's OpenAI layer clamps `reasoning_effort`: `minimal`
/// becomes `low`, and anything above `high` stays `high`.
#[must_use]
pub const fn think_level(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High
        | ReasoningEffort::XHigh
        | ReasoningEffort::Max
        | ReasoningEffort::Ultra => "high",
        ReasoningEffort::Minimal | ReasoningEffort::Low => "low",
    }
}

/// The `messages` array as JSON trees — the tests' view of `wire_messages`.
#[must_use]
pub fn build_messages(messages: &[ChatMessage]) -> Vec<Value> {
    wire_messages(messages)
        .iter()
        .map(|message| serde_json::to_value(message).unwrap_or(Value::Null))
        .collect()
}

/// A borrowed `messages` entry. Every message has a role and text; a
/// result also names the call and tool it answers, an assistant may carry
/// calls, and a user message may carry pictures as bare base64.
#[derive(Debug, serde::Serialize)]
struct WireMessage<'a> {
    #[serde(rename = "role")]
    speaker: &'a str,
    #[serde(rename = "content")]
    text: Cow<'a, str>,
    #[serde(rename = "tool_call_id", skip_serializing_if = "Option::is_none")]
    answered_call: Option<&'a str>,
    #[serde(rename = "tool_name", skip_serializing_if = "Option::is_none")]
    answered_tool: Option<&'a str>,
    #[serde(rename = "tool_calls", skip_serializing_if = "Vec::is_empty")]
    calls: Vec<Value>,
    #[serde(rename = "images", skip_serializing_if = "Vec::is_empty")]
    pictures: Vec<ImageData<'a>>,
}

enum ImageData<'a> {
    Str(&'a str),
    Attachment(zeroth_model::types::AttachmentBase64<'a>),
}

impl std::fmt::Debug for ImageData<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Str(s) => f.debug_tuple("Str").field(s).finish(),
            Self::Attachment(att) => f.debug_tuple("Attachment").field(&att.0).finish(),
        }
    }
}

impl serde::Serialize for ImageData<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Str(s) => serializer.serialize_str(s),
            Self::Attachment(att) => att.serialize(serializer),
        }
    }
}

impl<'a> WireMessage<'a> {
    fn plain(role: &'a str, content: Cow<'a, str>) -> Self {
        Self {
            speaker: role,
            text: content,
            answered_call: None,
            answered_tool: None,
            calls: Vec::new(),
            pictures: Vec::new(),
        }
    }
}

/// The `messages` array. System and user roles are preserved. A picture
/// part turns into the message's `images` array holding raw base64. An
/// assistant call keeps `arguments` as an **object** — a string earns a
/// 400. A result names its tool, found in the assistant call earlier in
/// the same list.
fn wire_messages(messages: &[ChatMessage]) -> Vec<WireMessage<'_>> {
    let mut names: BTreeMap<&str, &str> = BTreeMap::new();
    let mut wire = Vec::with_capacity(messages.len());
    for message in messages {
        let entry = match message.role.as_str() {
            "system" | "developer" => WireMessage::plain("system", flat_text(&message.content)),
            "tool" => {
                let id = message.tool_call_id.as_deref();
                WireMessage {
                    answered_call: id,
                    answered_tool: id.and_then(|call_id| names.get(call_id).copied()),
                    ..WireMessage::plain("tool", flat_text(&message.content))
                }
            }
            "assistant" => {
                let mut calls = Vec::with_capacity(message.tool_calls.len());
                for call in &message.tool_calls {
                    names.insert(call.id.as_str(), call.function.name.as_str());
                    calls.push(call_value(call));
                }
                WireMessage {
                    calls,
                    ..WireMessage::plain("assistant", flat_text(&message.content))
                }
            }
            role => user_wire(role, &message.content),
        };
        wire.push(entry);
    }
    wire
}

/// One assistant `tool_calls` entry. The call's `arguments` is a JSON string
/// in the Chat Completions currency and must arrive here as an object; one
/// that doesn't parse (a call the model truncated) degrades to `{}` rather
/// than failing the whole request.
fn call_value(call: &crate::wire::ToolCallSpec) -> Value {
    let mut out = json!({
        "function": {
            "name": call.function.name,
            "arguments": object_args(&call.function.arguments),
        }
    });
    if !call.id.is_empty() {
        out["id"] = json!(call.id);
    }
    out
}

/// The call's arguments as a JSON object: the parsed value when it is one,
/// else `{}`.
fn object_args(arguments: &str) -> Value {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// A user-side message: plain text as-is; a parts message flattened to its
/// text with the images split off into `images` — the payload of each
/// `data:` URL, no prefix, no media type, a slice of the shared encoding. A
/// URL that is not a `data:` one has no pixels to send and is dropped rather
/// than 400ing the turn.
fn user_wire<'a>(role: &'a str, content: &'a MessageContent) -> WireMessage<'a> {
    match content {
        MessageContent::Text(text) => WireMessage::plain(role, Cow::Borrowed(text.as_str())),
        MessageContent::Parts(parts) => WireMessage {
            pictures: parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::ImageUrl { image_url } => image_ref(&image_url.url),
                    ContentPart::Text { .. } => None,
                })
                .collect(),
            ..WireMessage::plain(role, flat_text(content))
        },
    }
}

fn image_ref(url: &zeroth_model::types::AttachmentUrl) -> Option<ImageData<'_>> {
    if url.file_parts().is_some() {
        return Some(ImageData::Attachment(
            zeroth_model::types::AttachmentBase64(url),
        ));
    }
    data_payload(url.inline_str()?).map(ImageData::Str)
}

/// The base64 body of a `data:` URL, or `None` for anything else.
fn data_payload(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("data:")?;
    let (_, payload) = rest.split_once(";base64,")?;
    (!payload.is_empty()).then_some(payload)
}

/// A message's text, with any image parts dropped. Borrowed when the
/// content is one string, joined (and so owned) when it is parts.
fn flat_text(content: &MessageContent) -> Cow<'_, str> {
    let parts = match content {
        MessageContent::Text(text) => return Cow::Borrowed(text.as_str()),
        MessageContent::Parts(parts) => parts,
    };
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { text, .. } => Some(text.as_str()),
            ContentPart::ImageUrl { .. } => None,
        })
        .collect();
    Cow::Owned(texts.join("\n"))
}

// ---------------------------------------------------------------------------
// The stream
// ---------------------------------------------------------------------------

/// The effect of one NDJSON line on the round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The round is over — this was the `done` frame.
    Done,
    /// An in-band failure (`{"error": …}` arriving on an HTTP 200).
    Failed(String),
    /// Nothing the caller needs: an empty frame or a non-JSON line.
    Continue,
    /// Reply/thinking text, or a tool call worth counting.
    Delta(Delta),
}

/// Folds a `/api/chat` NDJSON stream into the crate's `StreamOutcome`
/// currency: the reply and thinking text (through the same
/// [`ThinkingSplitter`] the Chat Completions wire runs, since a custom GGUF
/// import can lack the parser that fills `thinking` and emit `<think>` tags
/// in the content instead), the tool calls — each whole on the frame it
/// lands on, its object arguments re-serialized to the string the executor
/// parses, its id kept or minted — and the usage the final frame carries.
#[derive(Debug)]
pub struct ChatAccumulator {
    thinker: ThinkingSplitter,
    finished_calls: Vec<ToolCallRequest>,
    stop_reason: Option<String>,
    counts: Option<TokenUsage>,
    closed: bool,
}

impl Default for ChatAccumulator {
    fn default() -> Self {
        Self {
            // `new`, not `default`: the splitter's `first_chunk` flag is what
            // lets an opening `<think>` tag at the very start be recognised.
            thinker: ThinkingSplitter::new(),
            finished_calls: Vec::new(),
            stop_reason: None,
            counts: None,
            closed: false,
        }
    }
}

/// One streamed frame, decoded to the fields this fold reads.
#[derive(Debug, Deserialize)]
struct StreamFrame {
    #[serde(default, rename = "done")]
    last: bool,
    #[serde(default, rename = "eval_count")]
    generated: Option<u64>,
    #[serde(default, rename = "prompt_eval_count")]
    prompted: Option<u64>,
    #[serde(default, rename = "done_reason")]
    why: Option<String>,
    #[serde(default, rename = "error")]
    failure: Option<Value>,
    #[serde(default, rename = "message")]
    body: Option<FrameBody>,
}

#[derive(Debug, Default, Deserialize)]
struct FrameBody {
    #[serde(default)]
    tool_calls: Option<Vec<WireCall>>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireCall {
    #[serde(default)]
    function: CallFunction,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CallFunction {
    #[serde(default)]
    arguments: Value,
    #[serde(default)]
    name: String,
}

impl ChatAccumulator {
    /// Fold one line in.
    pub fn on_line(&mut self, line: &str) -> Step {
        let frame: StreamFrame = match serde_json::from_str(line.trim()) {
            Ok(frame) => frame,
            Err(_) if line.trim().is_empty() => return Step::Continue,
            Err(_) => return Step::Continue,
        };
        if let Some(failure) = frame.failure.as_ref() {
            return Step::Failed(error_text(failure));
        }
        let mut delta = Delta::default();
        if let Some(body) = frame.body {
            self.fold(body, &mut delta);
        }
        if frame.last {
            self.mark_done(frame.why, frame.prompted, frame.generated);
        }
        let silent =
            delta.response.is_empty() && delta.reasoning.is_empty() && delta.tool_calls.is_empty();
        match (silent, self.closed) {
            (false, _) => Step::Delta(delta),
            (true, true) => Step::Done,
            (true, false) => Step::Continue,
        }
    }

    /// Fold one frame's message into `delta` and the round's tool calls.
    fn fold(&mut self, message: FrameBody, delta: &mut Delta) {
        let content = message.content.unwrap_or_default();
        let thinking = message.thinking.unwrap_or_default();
        let (response, reasoning) = self.thinker.feed(&content, &thinking);
        delta.response = response;
        delta.reasoning = reasoning;
        for call in message.tool_calls.unwrap_or_default() {
            self.record_call(call, delta);
        }
    }

    /// Record one whole call. It is counted as it lands
    /// (`docs/ui/status-indicator.md`) under its position in the round, so a
    /// `write` previews whole (`docs/ui/write-streaming.md`).
    fn record_call(&mut self, call: WireCall, delta: &mut Delta) {
        let WireCall {
            id,
            function: CallFunction { name, arguments },
        } = call;
        if name.is_empty() {
            return;
        }
        let arguments = arguments_text(arguments);
        let position = self.finished_calls.len();
        let id = match id.filter(|id| !id.is_empty()) {
            Some(id) => id,
            None => format!("call_{position}"),
        };
        delta.tool_calls.push(ToolCallFragment {
            index: position,
            name: name.clone(),
            arguments: arguments.clone(),
        });
        self.finished_calls.push(ToolCallRequest {
            id,
            name,
            arguments,
        });
    }

    /// Record the `done` frame: its reason, and any usage it carried beyond
    /// zeros (a `load` frame reports none).
    fn mark_done(&mut self, reason: Option<String>, prompt: Option<u64>, eval: Option<u64>) {
        self.closed = true;
        self.stop_reason = reason;
        let (input, output) = (prompt.unwrap_or_default(), eval.unwrap_or_default());
        if input + output > 0 {
            self.counts = Some(TokenUsage {
                input,
                output,
                ..TokenUsage::default()
            });
        }
    }

    /// Has the `done` frame landed? A final frame that also carried text
    /// surfaces as a [`Step::Delta`], so the drain asks this beside it.
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        self.closed
    }

    /// Any text the splitter held back mid-tag at the end of the stream.
    pub fn flush(&mut self) -> Option<Delta> {
        let (reply, thought) = self.thinker.flush();
        if reply.is_empty() && thought.is_empty() {
            return None;
        }
        Some(Delta {
            response: reply,
            reasoning: thought,
            tool_calls: Vec::new(),
        })
    }

    /// The accumulated reply and thinking text so far.
    #[must_use]
    pub fn text(&self) -> ChatStreamResult {
        let response = self.thinker.response().to_string();
        let reasoning = self.thinker.reasoning().to_string();
        ChatStreamResult {
            reasoning,
            response,
        }
    }

    /// What the round produced: its tool calls, the `finish_reason` the rest
    /// of the crate speaks, and the server's own usage. A round that asked
    /// for tools finished *for* those tools, whatever `done_reason` said —
    /// Ollama reports `stop` for one — which is what the agent loop reads.
    #[must_use]
    pub fn finish(self) -> (Vec<ToolCallRequest>, Option<String>, Option<TokenUsage>) {
        let reason = match self.finished_calls.is_empty() {
            false => Some("tool_calls".to_string()),
            true => self.stop_reason,
        };
        (self.finished_calls, reason, self.counts)
    }
}

/// The arguments the executor parses: an object re-serialized to a string, a
/// string kept as-is, anything else (including `null`) as `{}`.
fn arguments_text(arguments: Value) -> String {
    match arguments {
        Value::Null => "{}".to_string(),
        Value::String(text) => text,
        other => other.to_string(),
    }
}

/// A readable message from an `error` value: the string it normally is,
/// otherwise the serialized value.
fn error_text(error: &Value) -> String {
    error
        .as_str()
        .map_or_else(|| error.to_string(), str::to_string)
}

// ---------------------------------------------------------------------------
// The catalog
// ---------------------------------------------------------------------------

/// One model as the server describes it — from a `/api/tags` record, non_empty
/// in (or replaced) by its `/api/show`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRecord {
    /// The name a request uses (`qwen3:8b`).
    pub name: String,
    /// `details.family` (`qwen3`, `gptoss`, …) — what tells a levelled
    /// reasoner from a switched one.
    pub family: String,
    /// The `capabilities` list (`completion`, `tools`, `vision`,
    /// `thinking`, `embedding`, …), or `None` when the server never said —
    /// an older release, or a record its `/api/show` failed for.
    pub capabilities: Option<Vec<String>>,
    /// The model's own maximum window: `details.context_length`, or the
    /// architecture's `model_info` key.
    pub context_length: Option<u64>,
    /// A `num_ctx` the model's Modelfile pins — the user's own per-model
    /// choice, read off `/api/show`'s `parameters`.
    pub modelfile_num_ctx: Option<u64>,
    /// A `-cloud` model a local server forwards to ollama.com: nothing is
    /// loaded locally, so the window rule leaves it at the cloud's maximum.
    pub remote: bool,
}

/// The `/api/tags` envelope. Each record stays an unparsed slice of the
/// body and is decoded one at a time (the `parse_models` posture,
/// `docs/architecture/memory.md`). The list is optional so that a body carrying none is
/// told apart from an Ollama with nothing pulled.
#[derive(Debug, Deserialize)]
struct TagEnvelope<'a> {
    #[serde(default, borrow)]
    models: Option<Vec<&'a serde_json::value::RawValue>>,
}

#[derive(Debug, Deserialize)]
struct TagEntry {
    #[serde(default, rename = "capabilities")]
    caps: Option<Vec<String>>,
    #[serde(default, rename = "details")]
    facts: Option<ModelDetails>,
    #[serde(default, rename = "remote_host")]
    cloud_host: Option<String>,
    #[serde(default, rename = "remote_model")]
    cloud_model: Option<String>,
    #[serde(default, rename = "name")]
    label: Option<String>,
    #[serde(default, rename = "model")]
    id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ModelDetails {
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    family: Option<String>,
}

/// Is some field present and non-empty? The cloud markers only count when
/// they name something.
fn non_empty(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|text| !text.is_empty())
}

/// Decode an `/api/tags` body. A row with no usable name is skipped rather
/// than failing the listing.
///
/// # Errors
/// A decode error when the body isn't the envelope, or carries no models
/// list — what another server answering this port says (LM Studio answers
/// every path it does not serve with 200 and an error object).
pub fn tags_records(body: &str) -> Result<Vec<CatalogRecord>> {
    let parsed: TagEnvelope =
        serde_json::from_str(body).map_err(|e| LlmError::Decode(e.to_string()))?;
    let Some(models) = parsed.models else {
        return Err(crate::models::not_a_listing(body));
    };
    let records = models
        .into_iter()
        .filter_map(|raw| tag_record(raw.get()))
        .collect();
    Ok(records)
}

/// One `/api/tags` record, or `None` when the line is not a record or names
/// no model.
fn tag_record(raw: &str) -> Option<CatalogRecord> {
    let tag: TagEntry = serde_json::from_str(raw).ok()?;
    let name = tag.id.or(tag.label).filter(|name| !name.is_empty())?;
    let details = tag.facts.unwrap_or_default();
    Some(CatalogRecord {
        name,
        family: details.family.unwrap_or_default(),
        capabilities: tag.caps,
        context_length: details.context_length.filter(|&n| n > 0),
        modelfile_num_ctx: None,
        remote: non_empty(&tag.cloud_model) || non_empty(&tag.cloud_host),
    })
}

/// The `/api/show` body, decoded to what the record needs. `model_info` is
/// a flat map of scalars (the tokenizer arrays are null unless `verbose`),
/// and the `tensors` list beside it is skipped unread.
#[derive(Debug, Deserialize)]
struct ShowBody {
    #[serde(default)]
    remote_host: Option<String>,
    #[serde(default)]
    remote_model: Option<String>,
    #[serde(default)]
    capabilities: Option<Vec<String>>,
    #[serde(default)]
    model_info: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    details: Option<ModelDetails>,
    #[serde(default)]
    parameters: Option<String>,
}

/// The window a `/api/show` body declares: the architecture-keyed
/// `model_info` entry first, then any `.context_length` key, then
/// `details.context_length`; zero counts as absent.
fn show_window(info: &BTreeMap<String, Value>, details: &ModelDetails) -> Option<u64> {
    let architecture = info.get("general.architecture").and_then(Value::as_str);
    let declared = architecture
        .and_then(|arch| info.get(&format!("{arch}.context_length")))
        .or_else(|| {
            info.iter()
                .find(|(key, _)| key.ends_with(".context_length"))
                .map(|(_, value)| value)
        })
        .and_then(Value::as_u64);
    match declared.or(details.context_length) {
        Some(window) if window > 0 => Some(window),
        _ => None,
    }
}

/// The record a `/api/show` body describes, for the model `name`.
///
/// # Errors
/// A decode error when the body isn't a show response.
pub fn show_record(name: &str, body: &str) -> Result<CatalogRecord> {
    let show: ShowBody = serde_json::from_str(body).map_err(|e| LlmError::Decode(e.to_string()))?;
    let details = show.details.unwrap_or_default();
    let info = show.model_info.unwrap_or_default();
    Ok(CatalogRecord {
        name: name.to_string(),
        family: details.family.clone().unwrap_or_default(),
        capabilities: show.capabilities,
        context_length: show_window(&info, &details),
        modelfile_num_ctx: show.parameters.as_deref().and_then(modelfile_num_ctx),
        remote: non_empty(&show.remote_model) || non_empty(&show.remote_host),
    })
}

/// The `num_ctx` line of a Modelfile `parameters` block — one `name value`
/// pair per line, whitespace-aligned.
fn modelfile_num_ctx(parameters: &str) -> Option<u64> {
    for line in parameters.lines() {
        let pair: Vec<&str> = line.split_whitespace().collect();
        if let [name, value, ..] = pair.as_slice()
            && *name == "num_ctx"
        {
            return value.parse::<u64>().ok().filter(|&n| n > 0);
        }
    }
    None
}

/// What a record says about one supports: `Some(true)`/`Some(false)` from
/// an explicit list, `None` when the server never listed them.
fn supports(record: &CatalogRecord, name: &str) -> Option<bool> {
    record
        .capabilities
        .as_ref()
        .map(|caps| caps.iter().any(|cap| cap == name))
}

/// The reasoning support a thinking-capable model gets: gpt-oss is a
/// three-level ladder it cannot leave, every other family is a switch.
fn ladder_for(family: &str) -> ReasoningSupport {
    if family == LEVELLED_FAMILY {
        ReasoningSupport {
            efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
            can_disable: false,
            default_effort: None,
        }
    } else {
        ReasoningSupport {
            efforts: Vec::new(),
            can_disable: true,
            default_effort: None,
        }
    }
}

/// One picker row for a catalog record. `None` means no chat surface — an
/// embedding model that lists but fails every turn.
///
/// A present capabilities list is authoritative: without `vision`, the
/// model cannot see. A missing list leaves the question open, the same
/// optimistic default other providers get. `thinking` means a switchable
/// reasoner, except gpt-oss, which thinks in **levels** and cannot be
/// switched off. [`context_window`] supplies the window.
#[must_use]
pub fn entry_of(
    record: &CatalogRecord,
    provider: &str,
    server_default: Option<u64>,
    uncapped: bool,
) -> Option<ModelEntry> {
    if supports(record, "completion") == Some(false) {
        return None;
    }
    Some(ModelEntry {
        id: record.name.clone(),
        provider: provider.to_string(),
        display_name: record.name.clone(),
        reasoning: (supports(record, "thinking") == Some(true)).then(|| ladder_for(&record.family)),
        vision: supports(record, "vision"),
        context: context_window(record, server_default, uncapped),
        // Ollama has no OpenAI-style output cap; `options.num_predict` is the
        // wire's own knob and is not set here.
        max_output: None,
        // Ollama's `/api/show` names no speed tier (`docs/providers/fast-mode.md`).
        service_tiers: Vec::new(),
    })
}

/// The window the session gauges against, and asks the server for on this
/// wire. Priority: the Modelfile's `num_ctx` (the user's own per-model
/// choice), then the server default (`OLLAMA_CONTEXT_LENGTH`), then
/// [`DEFAULT_NUM_CTX_CAP`] — never beyond what the model can hold, because
/// the server clamps there and a larger gauge would be a lie. A model with
/// an unknown maximum uses the first two, or nothing: inventing a number
/// nobody stated would make the gauge meaningless. The cloud — direct or
/// via a local server's `-cloud` proxy — loads at maximum, so nothing caps
/// it there.
#[must_use]
pub fn context_window(
    record: &CatalogRecord,
    server_default: Option<u64>,
    uncapped: bool,
) -> Option<u64> {
    let ceiling = record.context_length.filter(|&n| n > 0);
    if uncapped || record.remote {
        return ceiling;
    }
    let named = record
        .modelfile_num_ctx
        .or(server_default)
        .filter(|&n| n > 0);
    match ceiling {
        Some(max) => Some(named.unwrap_or(DEFAULT_NUM_CTX_CAP).min(max)),
        None => named,
    }
}

// ---------------------------------------------------------------------------
// The errors worth explaining
// ---------------------------------------------------------------------------

/// Rewrite an HTTP refusal a user can act on: a model not pulled, a
/// supports the model lacks, a cloud key missing. `None` keeps the
/// server's own body, which for everything else is the best account.
#[must_use]
pub fn advice(status: u16, body: &str, model: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    let mentions_any = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    match status {
        404 if mentions_any(&["not found"]) => Some(format!(
            "Ollama has no model named {model} — pull it with `ollama pull {model}`, \
             or pick one it has with /model."
        )),
        400 if mentions_any(&["does not support tools"]) => Some(format!(
            "{model} does not support tool calling on Ollama — turn Tools off in \
             /settings, or pick a model that does with /model."
        )),
        400 if mentions_any(&["does not support thinking"]) => Some(format!(
            "{model} does not support thinking — press ctrl+t to turn it off, or \
             pick a model that does with /model."
        )),
        400 if mentions_any(&["multimodal", "does not support vision"]) => Some(format!(
            "{model} cannot see images — Ollama refused the attachment. Pick a \
             vision model with /model."
        )),
        429 => {
            Some("Ollama is rate-limiting this account — wait a moment and try again.".to_string())
        }
        502 => Some(format!(
            "Ollama could not reach the cloud model behind {model} (502) — try again in \
             a moment."
        )),
        401 | 403 => Some(
            "Ollama refused the request as unauthorized — for Ollama Cloud set \
             OLLAMA_API_KEY to a key from ollama.com/settings/keys (or paste one with \
             /login); for a server of your own set OLLAMA_HOST_API_KEY."
                .to_string(),
        ),
        _ => None,
    }
}

/// Does `base` name a server on **this machine** — a loopback address or
/// `localhost`? The one case a refused connection is `ollama serve` not
/// running rather than the network being gone, so it is the one case the
/// connection advice replaces the wait for the host to come back
/// (`docs/providers/offline.md`).
#[must_use]
pub fn is_local_base(base: &str) -> bool {
    let parsed = match url::Url::parse(base) {
        Ok(parsed) => parsed,
        Err(_) => return false,
    };
    let host = match parsed.host() {
        Some(host) => host,
        None => return false,
    };
    match host {
        url::Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    }
}

/// Advice for a transport failure that says the server is absent: refused
/// means `ollama serve` is down or the host is wrong, while an unresolved
/// name points at a typo in `OLLAMA_HOST`. A timeout or a dropped link is
/// neither, and keeps its original message.
#[must_use]
pub fn connection_advice(base: &str, error: &str) -> Option<String> {
    let lower = error.to_ascii_lowercase();
    let refused = lower.contains("connection refused");
    if refused {
        return Some(zeroth_state::i18n::app::ollama_unreachable(base));
    }
    let unresolved = lower.contains("dns error") || lower.contains("failed to lookup");
    unresolved.then(|| zeroth_state::i18n::app::ollama_unresolved(base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AuthScheme, ModelConfig, WireApi};
    use crate::reasoning::{ReasoningEffort, ThinkingMode};
    use crate::wire::{ChatMessage, ContentPart, MessageContent, ToolCallSpec};
    use serde_json::json;
    use zeroth_model::events::{TokenUsage, ToolCallFragment};

    // The host variable

    #[test]
    fn an_absent_host_means_the_local_server() {
        for raw in ["", "  \t "] {
            assert_eq!(host_url(raw), DEFAULT_HOST, "{raw:?}");
        }
        assert_eq!(DEFAULT_HOST, "http://127.0.0.1:11434");
    }

    #[test]
    fn a_host_without_a_scheme_takes_http_and_11434() {
        assert_eq!(host_url("box"), "http://box:11434");
        assert_eq!(host_url("box:8080"), "http://box:8080");
        assert_eq!(host_url("127.0.0.1:11434"), "http://127.0.0.1:11434");
    }

    #[test]
    fn a_scheme_typed_is_a_url_meant_so_its_port_comes_from_the_scheme() {
        assert_eq!(host_url("http://box"), "http://box:80");
        assert_eq!(host_url("https://box"), "https://box:443");
        assert_eq!(host_url("https://box:8443"), "https://box:8443");
    }

    #[test]
    fn the_bare_cloud_name_is_https() {
        assert_eq!(host_url("ollama.com"), "https://ollama.com:443");
        assert_eq!(host_url("https://ollama.com"), "https://ollama.com:443");
    }

    #[test]
    fn a_bind_address_is_swapped_for_the_loopback() {
        assert_eq!(host_url("0.0.0.0"), "http://127.0.0.1:11434");
        assert_eq!(host_url("0.0.0.0:4321"), "http://127.0.0.1:4321");
        assert_eq!(host_url("[::]:11434"), "http://[::1]:11434");
        assert_eq!(host_url("[::1]:11434"), "http://[::1]:11434");
        assert_eq!(host_url("::1"), "http://[::1]:11434");
    }

    #[test]
    fn a_path_survives_and_one_trailing_slash_does_not() {
        assert_eq!(host_url("http://box:11434/"), "http://box:11434");
        assert_eq!(host_url("box:11434/ollama/"), "http://box:11434/ollama");
        assert_eq!(host_url("  http://box:11434  "), "http://box:11434");
    }

    #[test]
    fn a_port_that_is_not_a_port_falls_back() {
        assert_eq!(host_url("box:70000"), "http://box:11434");
        assert_eq!(host_url("box:http"), "http://box:11434");
    }

    // The request

    fn ollama_cfg() -> ModelConfig {
        let mut settings = ModelConfig::fallback();
        settings.provider_id = "ollama".to_string();
        settings.model = "qwen3:8b".to_string();
        settings.api_base = DEFAULT_HOST.to_string();
        settings.api_model_base = DEFAULT_HOST.to_string();
        settings.api_key = None;
        settings.auth = AuthScheme::OptionalKey;
        settings.wire_api = WireApi::Ollama;
        settings
    }

    fn chat_msg(role: &str, wire: &str) -> ChatMessage {
        ChatMessage::new(role, wire)
    }

    fn request_json(settings: &ModelConfig, tools: &[Value], messages: &[ChatMessage]) -> Value {
        build_payload(settings, tools, messages)
    }

    #[test]
    fn the_native_fields_are_always_there() {
        let wire = request_json(&ollama_cfg(), &[], &[chat_msg("user", "hi")]);
        assert_eq!(wire["model"], json!("qwen3:8b"));
        assert_eq!(wire["stream"], json!(true));
        assert_eq!(wire["messages"], json!([{"role":"user","content":"hi"}]));
        assert_eq!(
            wire["options"]["num_predict"],
            json!(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS)
        );
        assert!(wire["options"].get("num_ctx").is_none());
        assert!(wire.get("think").is_none());
        assert!(wire.get("tools").is_none());
    }

    #[test]
    fn the_window_the_footer_gauges_is_the_one_the_server_loads() {
        let mut settings = ollama_cfg();
        settings.context = Some(32_768);
        settings.temperature = Some(0.5);
        let wire = request_json(&settings, &[], &[chat_msg("user", "hi")]);
        assert_eq!(wire["options"]["num_ctx"], json!(32_768));
        assert_eq!(wire["options"]["temperature"], json!(0.5));
    }

    #[test]
    fn a_user_knob_wins_and_the_files_other_knobs_ride_along() {
        let mut settings = ollama_cfg();
        settings.context = Some(8192);
        settings
            .extra_body
            .insert("keep_alive".to_string(), json!("30m"));
        settings.extra_body.insert(
            "options".to_string(),
            json!({"num_gpu": 1, "num_ctx": 2048, "num_predict": 512}),
        );
        let wire = request_json(&settings, &[], &[chat_msg("user", "hi")]);
        assert_eq!(wire["keep_alive"], json!("30m"));
        assert_eq!(wire["options"]["num_gpu"], json!(1));
        assert_eq!(wire["options"]["num_ctx"], json!(8192));
        assert_eq!(wire["options"]["num_predict"], json!(512));
    }

    #[test]
    fn drop_params_applies_on_this_body_too() {
        let mut settings = ollama_cfg();
        settings.thinking = Some(ThinkingMode::On);
        settings.drop_params = vec!["think".to_string()];
        let wire = request_json(&settings, &[], &[chat_msg("user", "hi")]);
        assert!(wire.get("think").is_none());
        assert_eq!(wire["stream"], json!(true));
    }

    #[test]
    fn tool_specs_pass_through_unchanged() {
        let tools = zeroth_tools::tool_specs();
        let wire = request_json(&ollama_cfg(), &tools, &[chat_msg("user", "hi")]);
        assert_eq!(wire["tools"], json!(tools));
        assert!(wire.get("tool_choice").is_none());
    }

    #[test]
    fn every_thinking_mode_has_its_spelling() {
        let think = |mode| {
            let mut settings = ollama_cfg();
            settings.thinking = Some(mode);
            request_json(&settings, &[], &[chat_msg("user", "hi")])["think"].clone()
        };
        assert_eq!(think(ThinkingMode::Off), json!(false));
        assert_eq!(think(ThinkingMode::On), json!(true));
        assert_eq!(
            think(ThinkingMode::Effort(ReasoningEffort::Low)),
            json!("low")
        );
        assert_eq!(
            think(ThinkingMode::Effort(ReasoningEffort::Minimal)),
            json!("low")
        );
        assert_eq!(
            think(ThinkingMode::Effort(ReasoningEffort::Medium)),
            json!("medium")
        );
        for high in [
            ReasoningEffort::High,
            ReasoningEffort::XHigh,
            ReasoningEffort::Max,
            ReasoningEffort::Ultra,
        ] {
            assert_eq!(think(ThinkingMode::Effort(high)), json!("high"), "{high:?}");
        }
    }

    // Messages and request bodies

    #[test]
    fn system_stays_system_and_a_developer_becomes_one() {
        let messages = build_messages(&[
            chat_msg("system", "terse"),
            chat_msg("developer", "also kind"),
        ]);
        assert_eq!(messages[0], json!({"role":"system","content":"terse"}));
        assert_eq!(messages[1], json!({"role":"system","content":"also kind"}));
    }

    #[test]
    fn a_picture_is_the_base64_alone() {
        let message = ChatMessage::with_parts(
            "user",
            vec![
                ContentPart::text("what is this?"),
                ContentPart::image("data:image/png;base64,AAAA"),
            ],
        );
        assert_eq!(
            build_messages(&[message]),
            vec![json!({"role":"user","content":"what is this?","images":["AAAA"]})]
        );
    }

    #[test]
    fn an_image_that_is_not_inline_is_left_out() {
        let message = ChatMessage::with_parts(
            "user",
            vec![
                ContentPart::text("look"),
                ContentPart::image("https://x/a.png"),
            ],
        );
        assert_eq!(
            build_messages(&[message]),
            vec![json!({"role":"user","content":"look"})]
        );
    }

    #[test]
    fn a_call_carries_an_object_not_a_string() {
        let call = ChatMessage::assistant_tool_calls(
            "checking",
            vec![ToolCallSpec::function(
                "call_1",
                "bash",
                r#"{"command":"ls"}"#,
            )],
        );
        let messages = build_messages(&[call]);
        assert_eq!(
            messages[0]["tool_calls"],
            json!([{"id":"call_1","function":{"name":"bash","arguments":{"command":"ls"}}}])
        );
    }

    #[test]
    fn a_truncated_call_becomes_an_empty_object_instead_of_a_failed_request() {
        let call = ChatMessage::assistant_tool_calls(
            "",
            vec![ToolCallSpec::function("call_1", "bash", "{\"command\": ")],
        );
        assert_eq!(
            build_messages(&[call])[0]["tool_calls"][0]["function"]["arguments"],
            json!({})
        );
    }

    #[test]
    fn a_result_is_paired_with_its_call_by_name() {
        let messages = build_messages(&[
            ChatMessage::assistant_tool_calls(
                "",
                vec![ToolCallSpec::function("call_1", "read", r#"{"path":"f"}"#)],
            ),
            ChatMessage::tool_result("call_1", "L1\n"),
        ]);
        assert_eq!(
            messages[1],
            json!({"role":"tool","content":"L1\n","tool_call_id":"call_1","tool_name":"read"})
        );
        let orphan = build_messages(&[ChatMessage::tool_result("call_9", "x")]);
        assert_eq!(
            orphan[0],
            json!({"role":"tool","content":"x","tool_call_id":"call_9"})
        );
    }

    #[test]
    fn a_multi_part_message_without_pictures_is_joined() {
        let message =
            ChatMessage::with_parts("user", vec![ContentPart::text("a"), ContentPart::text("b")]);
        assert_eq!(
            build_messages(&[message]),
            vec![json!({"role":"user","content":"a\nb"})]
        );
    }

    // The ndjson stream

    /// Feed lines and collect the deltas plus every step.
    fn feed(lines: &[&str]) -> (ChatAccumulator, Vec<Delta>, Vec<Step>) {
        let mut acc = ChatAccumulator::default();
        let (mut deltas, mut steps) = (Vec::new(), Vec::new());
        for line in lines {
            let step = acc.on_line(line);
            if let Step::Delta(delta) = &step {
                deltas.push(delta.clone());
            }
            steps.push(step);
        }
        (acc, deltas, steps)
    }

    #[test]
    fn a_thinking_frame_and_a_text_frame_take_different_paths() {
        let (acc, deltas, steps) = feed(&[
            r#"{"message":{"content":"","thinking":"Okay"},"done":false}"#,
            r#"{"message":{"content":"Hi"},"done":false}"#,
            r#"{"message":{"content":""},"done":true,"done_reason":"stop","prompt_eval_count":141,"eval_count":120}"#,
        ]);
        assert_eq!(deltas.len(), 2);
        assert_eq!(deltas[0].reasoning, "Okay");
        assert_eq!(deltas[1].response, "Hi");
        assert_eq!(steps[2], Step::Done);
        let (calls, finish, usage) = acc.finish();
        assert!(calls.is_empty());
        assert_eq!(finish.as_deref(), Some("stop"));
        assert_eq!(
            usage,
            Some(TokenUsage {
                input: 141,
                output: 120,
                ..TokenUsage::default()
            })
        );
    }

    #[test]
    fn a_call_lands_in_one_piece_under_its_slot() {
        let (acc, deltas, _) = feed(&[
            r#"{"message":{"tool_calls":[{"id":"call_v1gr5rr3","function":{"index":0,"name":"get_weather","arguments":{"city":"Paris"}}}]},"done":false}"#,
            r#"{"message":{"content":""},"done":true,"done_reason":"stop"}"#,
        ]);
        assert_eq!(
            deltas[0].tool_calls,
            [ToolCallFragment {
                index: 0,
                name: "get_weather".into(),
                arguments: r#"{"city":"Paris"}"#.into(),
            }]
        );
        let (calls, finish, _) = acc.finish();
        assert_eq!(calls[0].id, "call_v1gr5rr3");
        assert_eq!(calls[0].name, "get_weather");
        assert_eq!(calls[0].arguments, r#"{"city":"Paris"}"#);
        assert_eq!(finish.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn a_call_the_server_did_not_name_gets_a_minted_id() {
        let (acc, _, _) = feed(&[
            r#"{"message":{"tool_calls":[{"function":{"name":"read","arguments":{}}},{"function":{"name":"bash","arguments":{"command":"ls"}}}]},"done":false}"#,
        ]);
        let (calls, _, _) = acc.finish();
        assert_eq!(calls[0].id, "call_0");
        assert_eq!(calls[1].id, "call_1");
        assert_eq!(calls[0].arguments, "{}");
    }

    #[test]
    fn an_in_band_error_fails_the_round() {
        let (_, _, steps) = feed(&[r#"{"error":"model 'nope:latest' not found"}"#]);
        assert_eq!(
            steps[0],
            Step::Failed("model 'nope:latest' not found".to_string())
        );
    }

    #[test]
    fn noise_between_frames_is_skipped() {
        let (_, deltas, steps) =
            feed(&["", "garbage", r#"{"message":{"content":""},"done":false}"#]);
        assert!(deltas.is_empty());
        assert!(steps.iter().all(|step| *step == Step::Continue));
    }

    #[test]
    fn inline_think_tags_are_peeled_long_before_the_reply() {
        let (acc, deltas, _) =
            feed(&[r#"{"message":{"content":"<think>hmm</think>Hi"},"done":false}"#]);
        assert_eq!(deltas[0].reasoning, "hmm");
        assert_eq!(deltas[0].response, "Hi");
        let text = acc.text();
        assert_eq!(
            (text.response.as_str(), text.reasoning.as_str()),
            ("Hi", "hmm")
        );
    }

    #[test]
    fn a_load_frame_carries_no_usage() {
        let (acc, _, _) = feed(&[r#"{"message":{"content":""},"done":true,"done_reason":"load"}"#]);
        let (_, finish, usage) = acc.finish();
        assert_eq!(usage, None);
        assert_eq!(finish.as_deref(), Some("load"));
    }

    // The catalog

    const TAGS: &str = r#"{"models":[
        {"name":"moondream:latest","model":"moondream:latest","size":1,"digest":"d",
         "details":{"family":"phi2","context_length":2048},
         "capabilities":["completion","vision"]},
        {"name":"qwen3:0.6b","model":"qwen3:0.6b","size":1,"digest":"d",
         "details":{"family":"qwen3","context_length":40960},
         "capabilities":["completion","tools","thinking"]},
        {"name":"nomic-embed-text:latest","model":"nomic-embed-text:latest","size":1,"digest":"d",
         "details":{"family":"nomic-bert","context_length":2048},
         "capabilities":["embedding"]},
        {"name":"gpt-oss:20b","model":"gpt-oss:20b","size":1,"digest":"d",
         "details":{"family":"gptoss","context_length":131072},
         "capabilities":["completion","tools","thinking"]}
    ]}"#;

    fn catalog_rows() -> Vec<CatalogRecord> {
        tags_records(TAGS).expect("the envelope")
    }

    #[test]
    fn a_tags_row_gives_its_name_family_window_and_capabilities() {
        let qwen = &catalog_rows()[1];
        assert_eq!(qwen.name, "qwen3:0.6b");
        assert_eq!(qwen.family, "qwen3");
        assert_eq!(qwen.context_length, Some(40_960));
        assert_eq!(
            qwen.capabilities.as_deref(),
            Some(
                ["completion", "tools", "thinking"]
                    .map(str::to_string)
                    .as_slice()
            )
        );
    }

    #[test]
    fn an_older_row_says_nothing_rather_than_no() {
        let wire =
            r#"{"models":[{"name":"llama3:8b","model":"llama3:8b","details":{"family":"llama"}}]}"#;
        let rows = tags_records(wire).unwrap();
        assert_eq!(rows[0].capabilities, None);
        assert_eq!(rows[0].context_length, None);
        assert!(!rows[0].remote);
    }

    #[test]
    fn a_cloud_row_a_local_server_forwards_is_remote() {
        let wire = r#"{"models":[{"name":"gpt-oss:120b-cloud","model":"gpt-oss:120b-cloud","remote_model":"gpt-oss:120b","remote_host":"https://ollama.com:443","details":{"family":"gptoss","context_length":131072},"capabilities":["completion","tools","thinking"]}]}"#;
        let row = &tags_records(wire).unwrap()[0];
        assert!(row.remote);
        assert_eq!(
            entry_of(row, "ollama", None, false).unwrap().context,
            Some(131_072)
        );
    }

    #[test]
    fn one_bad_row_is_dropped_and_the_rest_still_parse() {
        let wire = r#"{"models":[{"name":"ok","model":"ok","details":{}},{"model":42},"junk"]}"#;
        let rows = tags_records(wire).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "ok");
        assert!(tags_records("not json").is_err());
    }

    #[test]
    fn a_body_that_is_not_a_listing_is_not_ollama() {
        let err = tags_records(r#"{"error":"Unexpected endpoint or method. (GET /api/tags)"}"#)
            .unwrap_err();
        assert!(matches!(err, LlmError::Decode(_)), "{err:?}");
        assert!(tags_records(r#"{"models":[]}"#).unwrap().is_empty());
    }

    #[test]
    fn a_show_body_fills_a_row_in() {
        let show = r#"{"parameters":"top_k                          20\nnum_ctx                        16384\nstop                           \"<|im_end|>\"",
            "details":{"family":"qwen3"},
            "model_info":{"general.architecture":"qwen3","qwen3.context_length":40960},
            "capabilities":["completion","tools","thinking"]}"#;
        let row = show_record("qwen3:0.6b", show).unwrap();
        assert_eq!(row.name, "qwen3:0.6b");
        assert_eq!(row.family, "qwen3");
        assert_eq!(row.context_length, Some(40_960));
        assert_eq!(row.modelfile_num_ctx, Some(16_384));
        assert_eq!(row.capabilities.as_ref().map(Vec::len), Some(3));
    }

    #[test]
    fn a_cloud_show_body_has_no_modelfile_parameters() {
        let show = r#"{"capabilities":["completion","tools","thinking"],
            "details":{"family":"gptoss"},
            "model_info":{"general.architecture":"gptoss","gptoss.context_length":131072}}"#;
        let row = show_record("gpt-oss:120b", show).unwrap();
        assert_eq!(row.context_length, Some(131_072));
        assert_eq!(row.modelfile_num_ctx, None);
        assert!(show_record("x", "nope").is_err());
    }

    #[test]
    fn a_chat_model_lists_with_what_it_can_do() {
        let entries: Vec<_> = catalog_rows()
            .iter()
            .filter_map(|row| entry_of(row, "ollama", None, false))
            .collect();
        assert_eq!(
            entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["moondream:latest", "qwen3:0.6b", "gpt-oss:20b"],
        );
        assert_eq!(entries[0].vision, Some(true));
        assert_eq!(entries[0].context, Some(2048));
        assert_eq!(entries[1].vision, Some(false));
        assert_eq!(entries[1].context, Some(DEFAULT_NUM_CTX_CAP));
        assert_eq!(entries[1].provider, "ollama");
        assert_eq!(entries[1].display_name, "qwen3:0.6b");
    }

    #[test]
    fn gpt_oss_thinks_in_three_levels_it_cannot_leave() {
        let entry = entry_of(&catalog_rows()[3], "ollama", None, false).unwrap();
        let support = entry.reasoning.expect("thinking");
        assert_eq!(
            support.efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High
            ]
        );
        assert!(!support.can_disable);
        assert_eq!(
            support.default_mode(),
            ThinkingMode::Effort(ReasoningEffort::Low)
        );
    }

    #[test]
    fn an_absent_capability_list_stays_unknown() {
        let row = CatalogRecord {
            name: "old:latest".into(),
            family: "llama".into(),
            capabilities: None,
            context_length: Some(8192),
            modelfile_num_ctx: None,
            remote: false,
        };
        let entry = entry_of(&row, "ollama", None, false).unwrap();
        assert_eq!(entry.vision, None);
        assert_eq!(entry.reasoning, None);
        assert_eq!(entry.context, Some(8192));
    }

    #[test]
    fn the_window_prefers_the_modelfile_then_the_server_then_the_cap_never_the_ceiling() {
        let row = |ceiling: Option<u64>, modelfile: Option<u64>| CatalogRecord {
            name: "m".into(),
            family: String::new(),
            capabilities: None,
            context_length: ceiling,
            modelfile_num_ctx: modelfile,
            remote: false,
        };
        assert_eq!(
            context_window(&row(Some(131_072), Some(16_384)), Some(65_536), false),
            Some(16_384)
        );
        assert_eq!(
            context_window(&row(Some(131_072), None), Some(65_536), false),
            Some(65_536)
        );
        assert_eq!(
            context_window(&row(Some(131_072), None), None, false),
            Some(DEFAULT_NUM_CTX_CAP)
        );
        assert_eq!(
            context_window(&row(Some(8192), Some(16_384)), None, false),
            Some(8192)
        );
        assert_eq!(
            context_window(&row(Some(8192), None), Some(65_536), false),
            Some(8192)
        );
        assert_eq!(
            context_window(&row(None, None), Some(4096), false),
            Some(4096)
        );
        assert_eq!(context_window(&row(None, None), None, false), None);
        assert_eq!(context_window(&row(Some(0), None), None, false), None);
        assert_eq!(
            context_window(&row(Some(131_072), None), None, true),
            Some(131_072)
        );
        let mut proxied = row(Some(131_072), None);
        proxied.remote = true;
        assert_eq!(context_window(&proxied, None, false), Some(131_072));
    }

    #[test]
    fn a_thinking_model_starts_on_so_the_footer_matches_the_body() {
        let entry = entry_of(&catalog_rows()[1], "ollama", None, false).unwrap();
        assert_eq!(entry.reasoning.unwrap().default_mode(), ThinkingMode::On);
    }

    // The advice a failure deserves

    #[test]
    fn a_model_that_is_not_pulled_says_how_to_pull_it() {
        let text = advice(404, r#"{"error":"model 'qwen3:8b' not found"}"#, "qwen3:8b").unwrap();
        assert!(text.contains("ollama pull qwen3:8b"), "{text}");
        assert!(text.contains("/model"), "{text}");
    }

    #[test]
    fn a_refused_capability_names_the_setting_that_causes_it() {
        let tools = advice(
            400,
            r#"{"error":"registry.ollama.ai/library/gemma3:270m does not support tools"}"#,
            "gemma3:270m",
        )
        .unwrap();
        assert!(
            tools.contains("tool") && tools.contains("/settings"),
            "{tools}"
        );

        let thinking = advice(
            400,
            r#"{"error":"\"gemma3:270m\" does not support thinking"}"#,
            "gemma3:270m",
        )
        .unwrap();
        assert!(thinking.contains("ctrl+t"), "{thinking}");

        let vision = advice(
            400,
            r#"{"error":"{\"error\":{\"code\":400,\"message\":\"Multimodal data provided, but model does not support multimodal requests.\"}}"}"#,
            "gemma3:270m",
        )
        .unwrap();
        assert!(vision.contains("image"), "{vision}");
        assert_eq!(advice(500, r#"{"error":"boom"}"#, "m"), None);
    }

    #[test]
    fn an_unauthorized_refusal_names_both_key_variables() {
        let text = advice(401, r#"{"error":"Unauthorized"}"#, "gpt-oss:120b").unwrap();
        for needle in [
            "OLLAMA_API_KEY",
            "OLLAMA_HOST_API_KEY",
            "ollama.com/settings/keys",
        ] {
            assert!(text.contains(needle), "{text}");
        }
    }

    #[test]
    fn only_a_loopback_or_localhost_counts_as_this_machine() {
        for base in [
            "http://127.0.0.1:11434",
            "http://localhost:11434",
            "http://LOCALHOST:11434",
            "http://[::1]:11434",
        ] {
            assert!(is_local_base(base), "{base}");
        }
        for base in [
            "https://ollama.com",
            "http://192.168.1.20:11434",
            "http://ollama.lan:11434",
            "not a url",
        ] {
            assert!(!is_local_base(base), "{base}");
        }
    }

    #[test]
    fn a_refused_connection_talks_about_ollama_serve() {
        let text = connection_advice(
            "http://127.0.0.1:11434",
            "client error (Connect): tcp connect error: Connection refused (os error 111)",
        )
        .unwrap();
        assert!(text.contains("http://127.0.0.1:11434"), "{text}");
        assert!(text.contains("ollama serve"), "{text}");
        assert_eq!(connection_advice("http://x", "operation timed out"), None);
    }

    #[test]
    fn a_pictures_bytes_are_borrowed_not_copied() {
        let url = zeroth_model::types::AttachmentUrl::from("data:image/png;base64,AAAA");
        let input = [ChatMessage::with_parts(
            "user",
            vec![ContentPart::text("look"), ContentPart::image(url.clone())],
        )];
        let list = wire_messages(&input);
        let payload = &url.inline_str().unwrap()["data:image/png;base64,".len()..];
        let image = match &list[0].pictures[0] {
            ImageData::Str(text) => *text,
            ImageData::Attachment(_) => panic!("an attachment stayed borrowed"),
        };
        assert!(std::ptr::eq(image.as_ptr(), payload.as_ptr()));
        assert_eq!(image.len(), payload.len());
        let borrowed = match &input[0].content {
            MessageContent::Parts(_) => true,
            MessageContent::Text(_) => false,
        };
        assert!(borrowed, "the parts message stayed parts");
    }
}
