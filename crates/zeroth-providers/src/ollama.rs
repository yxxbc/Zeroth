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
//!   **object**; sending it back as a JSON string is a 400.
//! - **An image is bare base64** in an `images` array on the message, not a
//!   `data:` URL part.
//! - **Thinking is a field** (`message.thinking`), and the request-side
//!   `think` is a bool — or, for gpt-oss, a level string.
//! - **A tool result names its tool** (`tool_name`), beside the call id.
//!
//! Pure and unit-tested — the HTTP lives in [`super::openai`] (the chat
//! stream) and [`super::models`] (the catalog fetch).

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

/// Where a local server listens when nothing says otherwise — Ollama's own
/// default, and what the `/login` host field offers.
pub const DEFAULT_HOST: &str = "http://127.0.0.1:11434";

/// Ollama's default port, for a host given without one.
const DEFAULT_PORT: &str = "11434";

/// The most `options.num_ctx` a request asks for when nothing names a
/// window — neither a Modelfile `num_ctx` nor `OLLAMA_CONTEXT_LENGTH` —
/// clamped to what the model can hold. A bare install serves 4096, which
/// an agentic turn overflows on its first file read; the model's own
/// maximum (128K, 256K) is what OOMs a GPU. 32K is Ollama's own middle
/// VRAM tier and Cline's default, and it is raised by
/// `ZEROTH_CONTEXT_WINDOW`. See `docs/providers/ollama.md`.
pub const DEFAULT_NUM_CTX_CAP: u64 = 32_768;

/// The server-side default's own variable, read from this process's
/// environment as a mirror of what `ollama serve` was started with.
pub const CONTEXT_LENGTH_ENV: &str = "OLLAMA_CONTEXT_LENGTH";

/// The model family whose thinking takes a **level** rather than a switch.
const LEVELLED_FAMILY: &str = "gptoss";

// ---------------------------------------------------------------------------
// The host
// ---------------------------------------------------------------------------

/// Split `raw` into scheme, the scheme's own default port, and the remainder.
fn split_scheme(raw: &str) -> (&str, &'static str, &str) {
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
fn host_and_port(hostport: &str, default_port: &str) -> (String, String) {
    if let Some((host, port)) = split_host_port(hostport) {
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

/// A base URL out of an `OLLAMA_HOST`-style value, in Ollama's own grammar
/// (`envconfig.Host()`): no scheme means `http`, no port means 11434 — but
/// an explicit scheme brings its own default port — the bare `ollama.com`
/// is the cloud over https, a path survives, an invalid port falls back to
/// the default, and an unspecified bind address (`0.0.0.0`, `::`) becomes
/// the loopback a client can actually connect to. Empty is the local
/// default. A full URL comes out unchanged, so the file's own base takes
/// the same road as an override.
#[must_use]
pub fn host_url(raw: &str) -> String {
    let (scheme, default_port, rest) = split_scheme(raw.trim());
    let (hostport, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = host_and_port(hostport, default_port);
    // A server binds `0.0.0.0` / `::`; a client that connects to those fails
    // on some platforms, so the loopback stands in.
    let host = match host.as_str() {
        "0.0.0.0" => "127.0.0.1".to_string(),
        "::" => "::1".to_string(),
        _ => host,
    };
    // A bare IPv6 literal has to be bracketed inside a URL.
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        format!("{scheme}://{host}:{port}")
    } else {
        format!("{scheme}://{host}:{port}/{path}")
    }
}

/// Go's `net.SplitHostPort`: `host:port`, or `[v6]:port`. `None` when there
/// is no port to split off (or too many colons for an unbracketed host).
fn split_host_port(hostport: &str) -> Option<(&str, &str)> {
    if let Some(after_open) = hostport.strip_prefix('[') {
        let (host, tail) = after_open.split_once(']')?;
        return Some((host, tail.strip_prefix(':')?));
    }
    let (host, port) = hostport.rsplit_once(':')?;
    (!host.contains(':')).then_some((host, port))
}

/// Is this base the hosted service? The cloud serves a model at its
/// maximum window, so nothing caps it there.
#[must_use]
pub fn is_cloud_host(base: &str) -> bool {
    base.trim_start_matches("https://")
        .trim_start_matches("http://")
        .split(['/', ':'])
        .next()
        .is_some_and(|host| host.eq_ignore_ascii_case("ollama.com"))
}

// ---------------------------------------------------------------------------
// The request body
// ---------------------------------------------------------------------------

/// Build the streamed `/api/chat` body for `messages` — as a JSON tree, the
/// tests' view of the request. The wire streams a [`RequestSource`], which
/// writes the same request from the messages **by reference**.
///
/// The window rides as `options.num_ctx` and the temperature beside it; the
/// tool specs pass through untouched (Ollama's schema *is* the Chat
/// Completions one, minus `tool_choice`); the thinking mode becomes
/// [`think_value`]. A file-configured `options` table merges **under** the
/// session's own keys, so a `num_gpu` in `providers.toml` rides along
/// without a stale `num_ctx` beside it overriding the gauge.
#[must_use]
pub fn build_payload(cfg: &ModelConfig, tools: &[Value], messages: &[ChatMessage]) -> Value {
    serde_json::to_value(assemble(cfg, tools, messages)).unwrap_or(Value::Null)
}

/// The `/api/chat` request as it is serialized: the `messages` **borrowed
/// from the conversation** — a picture's base64 is a slice of the session's
/// one shared encoding, never a copy into a tree (`docs/architecture/memory.md`) — beside
/// every other field in one small map.
#[derive(serde::Serialize)]
struct Outgoing<'a> {
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
    messages: Vec<Message<'a>>,
}

/// Assemble the whole request: the fixed fields, the options table (file
/// values under the session's), and the borrowed messages.
fn assemble<'a>(cfg: &ModelConfig, tools: &[Value], messages: &'a [ChatMessage]) -> Outgoing<'a> {
    let mut fields = serde_json::Map::new();
    fields.insert("model".to_string(), json!(cfg.model));
    fields.insert("stream".to_string(), json!(true));
    if !tools.is_empty() {
        fields.insert("tools".to_string(), json!(tools));
    }
    if let Some(mode) = cfg.thinking {
        fields.insert("think".to_string(), think_value(mode));
    }
    // The session's own knobs go in first; file-configured ones then fill the
    // gaps without overriding them.
    let mut options = serde_json::Map::new();
    if let Some(window) = cfg.context {
        options.insert("num_ctx".to_string(), json!(window));
    }
    if let Some(temperature) = cfg.temperature {
        options.insert("temperature".to_string(), json!(temperature));
    }
    let mut extra = cfg.extra_body.clone();
    let file_options = extra
        .remove("options")
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for (key, value) in extra {
        fields.insert(key, value);
    }
    for (key, value) in file_options {
        options.entry(key).or_insert(value);
    }
    // 输出上限走 Ollama 自己的 `num_predict`；用户 `options` 表里的值
    // 优先（上面的 `entry(...).or_insert` 已经放了文件配置）。
    options
        .entry("num_predict".to_string())
        .or_insert_with(|| json!(cfg.output_cap(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS)));
    if !options.is_empty() {
        fields.insert("options".to_string(), Value::Object(options));
    }
    cfg.drop_refused(&mut fields);
    Outgoing {
        fields,
        messages: message_list(messages),
    }
}

/// The request as owned data the serializer thread writes from
/// ([`super::body::BodySource`]): the config, the tool specs and the round's
/// messages, their pictures shared.
pub struct RequestSource {
    cfg: ModelConfig,
    tools: Vec<Value>,
    messages: Vec<ChatMessage>,
}

impl RequestSource {
    #[must_use]
    pub fn new(cfg: ModelConfig, tools: Vec<Value>, messages: Vec<ChatMessage>) -> Self {
        Self {
            cfg,
            tools,
            messages,
        }
    }
}

impl super::body::BodySource for RequestSource {
    fn write_to(&self, out: &mut dyn std::io::Write) -> serde_json::Result<()> {
        super::body::write_json_streaming(out, &assemble(&self.cfg, &self.tools, &self.messages))
    }
}

/// The request's `think` field for a mode: a bool for the on/off reasoners
/// (`think: false` is what stops a qwen3 or deepseek-r1 from thinking, and
/// the field omitted means the model's default, which is *on*), a level
/// string for gpt-oss, whose thinking is a depth rather than a switch.
#[must_use]
pub fn think_value(mode: ThinkingMode) -> Value {
    match mode {
        ThinkingMode::Off => json!(false),
        ThinkingMode::On => json!(true),
        ThinkingMode::Effort(effort) => json!(think_level(effort)),
    }
}

/// Ollama's three thinking levels, with the crate's wider ladder clamped
/// onto them the way Ollama's own OpenAI layer clamps `reasoning_effort`:
/// `minimal` is `low`, and everything above `high` is `high`.
#[must_use]
pub const fn think_level(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Minimal | ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High
        | ReasoningEffort::XHigh
        | ReasoningEffort::Max
        | ReasoningEffort::Ultra => "high",
    }
}

/// The `messages` array as JSON trees — the tests' view of `message_list`.
#[must_use]
pub fn build_messages(messages: &[ChatMessage]) -> Vec<Value> {
    message_list(messages)
        .iter()
        .map(|message| serde_json::to_value(message).unwrap_or(Value::Null))
        .collect()
}

/// One `messages` entry, borrowed from the conversation: the role and text
/// every message has, the call id and tool name a result names, the calls
/// an assistant made, and the bare base64 of a user message's pictures.
#[derive(Debug, serde::Serialize)]
struct Message<'a> {
    role: &'a str,
    content: Cow<'a, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    images: Vec<OllamaImage<'a>>,
}

enum OllamaImage<'a> {
    Str(&'a str),
    Attachment(zeroth_model::types::AttachmentBase64<'a>),
}

impl OllamaImage<'_> {
    #[cfg(test)]
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            Self::Attachment(_) => None,
        }
    }
}

impl std::fmt::Debug for OllamaImage<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Str(s) => f.debug_tuple("Str").field(s).finish(),
            Self::Attachment(att) => f.debug_tuple("Attachment").field(&att.0).finish(),
        }
    }
}

impl serde::Serialize for OllamaImage<'_> {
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

impl<'a> Message<'a> {
    fn plain(role: &'a str, content: Cow<'a, str>) -> Self {
        Self {
            role,
            content,
            tool_call_id: None,
            tool_name: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }
}

/// The `messages` array. System and user messages keep their roles; an
/// image part becomes the message's `images` array of bare base64; an
/// assistant call carries its `arguments` as an **object** (a string is a
/// 400 here); and a tool result names the tool it answers, read off the
/// assistant call seen earlier in the same list.
fn message_list(messages: &[ChatMessage]) -> Vec<Message<'_>> {
    let mut tool_names: BTreeMap<&str, &str> = BTreeMap::new();
    messages
        .iter()
        .map(|message| match message.role.as_str() {
            "system" | "developer" => Message::plain("system", flatten_text(&message.content)),
            "tool" => {
                let id = message.tool_call_id.as_deref();
                Message {
                    tool_call_id: id,
                    tool_name: id.and_then(|id| tool_names.get(id).copied()),
                    ..Message::plain("tool", flatten_text(&message.content))
                }
            }
            "assistant" => {
                let calls = message
                    .tool_calls
                    .iter()
                    .map(|call| {
                        tool_names.insert(&call.id, &call.function.name);
                        tool_call_value(call)
                    })
                    .collect();
                Message {
                    tool_calls: calls,
                    ..Message::plain("assistant", flatten_text(&message.content))
                }
            }
            role => user_message(role, &message.content),
        })
        .collect()
}

/// One assistant `tool_calls` entry. The call's `arguments` is a JSON string
/// in the Chat Completions currency and must arrive here as an object; one
/// that doesn't parse (a call the model truncated) degrades to `{}` rather
/// than failing the whole request.
fn tool_call_value(call: &crate::wire::ToolCallSpec) -> Value {
    let mut out = json!({
        "function": {
            "name": call.function.name,
            "arguments": object_arguments(&call.function.arguments),
        }
    });
    if !call.id.is_empty() {
        out["id"] = json!(call.id);
    }
    out
}

/// The call's arguments as a JSON object: the parsed value when it is one,
/// else `{}`.
fn object_arguments(arguments: &str) -> Value {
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
fn user_message<'a>(role: &'a str, content: &'a MessageContent) -> Message<'a> {
    match content {
        MessageContent::Text(text) => Message::plain(role, Cow::Borrowed(text.as_str())),
        MessageContent::Parts(parts) => Message {
            images: parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::ImageUrl { image_url } => image_payload(&image_url.url),
                    ContentPart::Text { .. } => None,
                })
                .collect(),
            ..Message::plain(role, flatten_text(content))
        },
    }
}

fn image_payload(url: &zeroth_model::types::AttachmentUrl) -> Option<OllamaImage<'_>> {
    if url.file_parts().is_some() {
        return Some(OllamaImage::Attachment(
            zeroth_model::types::AttachmentBase64(url),
        ));
    }
    base64_payload(url.inline_str()?).map(OllamaImage::Str)
}

/// The base64 body of a `data:` URL, or `None` for anything else.
fn base64_payload(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("data:")?;
    let (_, payload) = rest.split_once(";base64,")?;
    (!payload.is_empty()).then_some(payload)
}

/// A message's text, with any image parts dropped. Borrowed when the
/// content is one string, joined (and so owned) when it is parts.
fn flatten_text(content: &MessageContent) -> Cow<'_, str> {
    match content {
        MessageContent::Text(text) => Cow::Borrowed(text.as_str()),
        MessageContent::Parts(parts) => Cow::Owned(
            parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { text, .. } => Some(text.as_str()),
                    ContentPart::ImageUrl { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    }
}

// ---------------------------------------------------------------------------
// The stream
// ---------------------------------------------------------------------------

/// What one NDJSON line did to the round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Text to surface (reply and/or thinking), or a tool call to count.
    Delta(Delta),
    /// Nothing this caller needs (an empty frame, a line that isn't JSON).
    Continue,
    /// The `done` frame: the round is over.
    Done,
    /// The server failed the response in-band (`{"error": …}` on a 200).
    Failed(String),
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
    splitter: ThinkingSplitter,
    calls: Vec<ToolCallRequest>,
    done_reason: Option<String>,
    usage: Option<TokenUsage>,
    finished: bool,
}

impl Default for ChatAccumulator {
    fn default() -> Self {
        Self {
            // `new`, not `default`: the splitter's `first_chunk` flag is what
            // lets an opening `<think>` tag at the very start be recognised.
            splitter: ThinkingSplitter::new(),
            calls: Vec::new(),
            done_reason: None,
            usage: None,
            finished: false,
        }
    }
}

/// One streamed frame, decoded to the fields this fold reads.
#[derive(Debug, Deserialize)]
struct Frame {
    #[serde(default)]
    message: Option<FrameMessage>,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    done_reason: Option<String>,
    #[serde(default)]
    prompt_eval_count: Option<u64>,
    #[serde(default)]
    eval_count: Option<u64>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
struct FrameMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<FrameCall>>,
}

#[derive(Debug, Deserialize)]
struct FrameCall {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: FrameFunction,
}

#[derive(Debug, Default, Deserialize)]
struct FrameFunction {
    #[serde(default)]
    name: String,
    #[serde(default)]
    arguments: Value,
}

impl ChatAccumulator {
    /// Fold one line in.
    pub fn on_line(&mut self, line: &str) -> Step {
        let line = line.trim();
        if line.is_empty() {
            return Step::Continue;
        }
        let Ok(frame) = serde_json::from_str::<Frame>(line) else {
            return Step::Continue;
        };
        if let Some(error) = frame.error.as_ref() {
            return Step::Failed(error_text(error));
        }
        let mut delta = Delta::default();
        if let Some(message) = frame.message {
            self.absorb(message, &mut delta);
        }
        if frame.done {
            self.close(frame.done_reason, frame.prompt_eval_count, frame.eval_count);
        }
        let silent =
            delta.response.is_empty() && delta.reasoning.is_empty() && delta.tool_calls.is_empty();
        if !silent {
            return Step::Delta(delta);
        }
        if self.finished {
            Step::Done
        } else {
            Step::Continue
        }
    }

    /// Fold one frame's message into `delta` and the round's tool calls.
    fn absorb(&mut self, message: FrameMessage, delta: &mut Delta) {
        let content = message.content.unwrap_or_default();
        let thinking = message.thinking.unwrap_or_default();
        let (response, reasoning) = self.splitter.feed(&content, &thinking);
        delta.response = response;
        delta.reasoning = reasoning;
        for call in message.tool_calls.unwrap_or_default() {
            if call.function.name.is_empty() {
                continue;
            }
            let arguments = arguments_text(call.function.arguments);
            let id = call
                .id
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| format!("call_{}", self.calls.len()));
            // Counted as it lands (`docs/ui/status-indicator.md`) — the whole
            // call in one piece, under its position in the round, so a
            // `write` previews whole (`docs/ui/write-streaming.md`).
            delta.tool_calls.push(ToolCallFragment {
                index: self.calls.len(),
                name: call.function.name.clone(),
                arguments: arguments.clone(),
            });
            self.calls.push(ToolCallRequest {
                id,
                name: call.function.name,
                arguments,
            });
        }
    }

    /// Record the `done` frame: its reason, and any usage it carried beyond
    /// zeros (a `load` frame reports none).
    fn close(&mut self, reason: Option<String>, prompt: Option<u64>, eval: Option<u64>) {
        self.finished = true;
        self.done_reason = reason;
        let input = prompt.unwrap_or(0);
        let output = eval.unwrap_or(0);
        if input > 0 || output > 0 {
            self.usage = Some(TokenUsage {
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
        self.finished
    }

    /// Any text the splitter held back mid-tag at the end of the stream.
    pub fn flush(&mut self) -> Option<Delta> {
        let (response, reasoning) = self.splitter.flush();
        (!response.is_empty() || !reasoning.is_empty()).then_some(Delta {
            response,
            reasoning,
            tool_calls: Vec::new(),
        })
    }

    /// The accumulated reply and thinking text so far.
    #[must_use]
    pub fn text(&self) -> ChatStreamResult {
        ChatStreamResult {
            response: self.splitter.response().to_string(),
            reasoning: self.splitter.reasoning().to_string(),
        }
    }

    /// What the round produced: its tool calls, the `finish_reason` the rest
    /// of the crate speaks, and the server's own usage. A round that asked
    /// for tools finished *for* those tools, whatever `done_reason` said —
    /// Ollama reports `stop` for one — which is what the agent loop reads.
    #[must_use]
    pub fn finish(self) -> (Vec<ToolCallRequest>, Option<String>, Option<TokenUsage>) {
        let reason = if self.calls.is_empty() {
            self.done_reason
        } else {
            Some("tool_calls".to_string())
        };
        (self.calls, reason, self.usage)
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

/// An `error` value's message: the string it usually is, else the whole
/// value.
fn error_text(error: &Value) -> String {
    error
        .as_str()
        .map_or_else(|| error.to_string(), str::to_string)
}

// ---------------------------------------------------------------------------
// The catalog
// ---------------------------------------------------------------------------

/// One model as the server describes it — from a `/api/tags` record, filled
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
struct TagsResponse<'a> {
    #[serde(default, borrow)]
    models: Option<Vec<&'a serde_json::value::RawValue>>,
}

#[derive(Debug, Deserialize)]
struct TagRecord {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    remote_model: Option<String>,
    #[serde(default)]
    remote_host: Option<String>,
    #[serde(default)]
    details: Option<Details>,
    #[serde(default)]
    capabilities: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
struct Details {
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    context_length: Option<u64>,
}

/// Is some field present and non-empty? The cloud markers only count when
/// they name something.
fn filled(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|text| !text.is_empty())
}

/// Parse a `/api/tags` body into records. A record without a usable name is
/// skipped, never fatal.
///
/// # Errors
/// A decode error when the body isn't the envelope, or carries no models
/// list — what another server answering this port says (LM Studio answers
/// every path it does not serve with 200 and an error object).
pub fn tags_records(body: &str) -> Result<Vec<CatalogRecord>> {
    let parsed: TagsResponse =
        serde_json::from_str(body).map_err(|e| LlmError::Decode(e.to_string()))?;
    let Some(models) = parsed.models else {
        return Err(crate::models::not_a_listing(body));
    };
    let mut records = Vec::with_capacity(models.len());
    for raw in models {
        let Ok(tag) = serde_json::from_str::<TagRecord>(raw.get()) else {
            continue;
        };
        let Some(name) = tag.model.or(tag.name).filter(|name| !name.is_empty()) else {
            continue;
        };
        let details = tag.details.unwrap_or_default();
        records.push(CatalogRecord {
            name,
            family: details.family.unwrap_or_default(),
            capabilities: tag.capabilities,
            context_length: details.context_length.filter(|&n| n > 0),
            modelfile_num_ctx: None,
            remote: filled(&tag.remote_model) || filled(&tag.remote_host),
        });
    }
    Ok(records)
}

/// The `/api/show` body, decoded to what the record needs. `model_info` is
/// a flat map of scalars (the tokenizer arrays are null unless `verbose`),
/// and the `tensors` list beside it is skipped unread.
#[derive(Debug, Deserialize)]
struct ShowResponse {
    #[serde(default)]
    parameters: Option<String>,
    #[serde(default)]
    details: Option<Details>,
    #[serde(default)]
    model_info: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    capabilities: Option<Vec<String>>,
    #[serde(default)]
    remote_model: Option<String>,
    #[serde(default)]
    remote_host: Option<String>,
}

/// The window a `/api/show` body declares: the architecture-keyed
/// `model_info` entry first, then any `.context_length` key, then
/// `details.context_length`; zero counts as absent.
fn show_window(info: &BTreeMap<String, Value>, details: &Details) -> Option<u64> {
    let keyed = info
        .get("general.architecture")
        .and_then(Value::as_str)
        .map(|arch| format!("{arch}.context_length"));
    let from_info = keyed
        .as_deref()
        .and_then(|key| info.get(key))
        .or_else(|| {
            info.iter()
                .find(|(key, _)| key.ends_with(".context_length"))
                .map(|(_, value)| value)
        })
        .and_then(Value::as_u64);
    from_info.or(details.context_length).filter(|&n| n > 0)
}

/// The record a `/api/show` body describes, for the model `name`.
///
/// # Errors
/// A decode error when the body isn't a show response.
pub fn show_record(name: &str, body: &str) -> Result<CatalogRecord> {
    let show: ShowResponse =
        serde_json::from_str(body).map_err(|e| LlmError::Decode(e.to_string()))?;
    let details = show.details.unwrap_or_default();
    let info = show.model_info.unwrap_or_default();
    Ok(CatalogRecord {
        name: name.to_string(),
        family: details.family.clone().unwrap_or_default(),
        capabilities: show.capabilities,
        context_length: show_window(&info, &details),
        modelfile_num_ctx: show.parameters.as_deref().and_then(modelfile_num_ctx),
        remote: filled(&show.remote_model) || filled(&show.remote_host),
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

/// What a record says about one capability: `Some(true)`/`Some(false)` from
/// an explicit list, `None` when the server never listed them.
fn capability(record: &CatalogRecord, name: &str) -> Option<bool> {
    record
        .capabilities
        .as_ref()
        .map(|caps| caps.iter().any(|cap| cap == name))
}

/// The reasoning support a thinking-capable model gets: gpt-oss is a
/// three-level ladder it cannot leave, every other family is a switch.
fn reasoning_of(family: &str) -> ReasoningSupport {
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

/// The picker row for a record, or `None` for a model with no chat surface
/// (an embedding model: it lists, and fails every turn).
///
/// The capabilities list is explicit, so absence *is* the answer — a record
/// with the list and no `vision` cannot see; one with no list at all stays
/// unknown, the optimistic default every other provider gets. `thinking`
/// makes an on/off reasoner, except for gpt-oss, whose thinking is a
/// **level** it cannot turn off. The window is [`context_window`]'s.
#[must_use]
pub fn entry_of(
    record: &CatalogRecord,
    provider: &str,
    server_default: Option<u64>,
    uncapped: bool,
) -> Option<ModelEntry> {
    if capability(record, "completion") == Some(false) {
        return None;
    }
    Some(ModelEntry {
        id: record.name.clone(),
        provider: provider.to_string(),
        display_name: record.name.clone(),
        reasoning: (capability(record, "thinking") == Some(true))
            .then(|| reasoning_of(&record.family)),
        vision: capability(record, "vision"),
        context: context_window(record, server_default, uncapped),
        // Ollama has no OpenAI-style output cap; `options.num_predict` is the
        // wire's own knob and is not set here.
        max_output: None,
        // Ollama's `/api/show` names no speed tier (`docs/providers/fast-mode.md`).
        service_tiers: Vec::new(),
    })
}

/// The window a session gauges against — and, on this wire, asks the
/// server for. In order: the Modelfile's own `num_ctx` (the user's per-model
/// choice), the server's configured default (`OLLAMA_CONTEXT_LENGTH`), else
/// [`DEFAULT_NUM_CTX_CAP`] — never past what the model can hold, since the
/// server clamps there anyway and a gauge against more would lie. A model
/// whose maximum is unknown takes the first two or nothing: inventing a
/// window for it would gauge against a number nobody stated. The cloud
/// (reached directly, or through a local server's `-cloud` proxy) serves a
/// model at its maximum, so nothing caps it there.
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
/// capability the model lacks, a cloud key missing. `None` keeps the
/// server's own body, which for everything else is the best account.
#[must_use]
pub fn advice(status: u16, body: &str, model: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    let says = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    match status {
        404 if says(&["not found"]) => Some(format!(
            "Ollama has no model named {model} — pull it with `ollama pull {model}`, \
             or pick one it has with /model."
        )),
        400 if says(&["does not support tools"]) => Some(format!(
            "{model} does not support tool calling on Ollama — turn Tools off in \
             /settings, or pick a model that does with /model."
        )),
        400 if says(&["does not support thinking"]) => Some(format!(
            "{model} does not support thinking — press ctrl+t to turn it off, or \
             pick a model that does with /model."
        )),
        400 if says(&["multimodal", "does not support vision"]) => Some(format!(
            "{model} cannot see images — Ollama refused the attachment. Pick a \
             vision model with /model."
        )),
        401 | 403 => Some(
            "Ollama refused the request as unauthorized — for Ollama Cloud set \
             OLLAMA_API_KEY to a key from ollama.com/settings/keys (or paste one with \
             /login); for a server of your own set OLLAMA_HOST_API_KEY."
                .to_string(),
        ),
        429 => {
            Some("Ollama is rate-limiting this account — wait a moment and try again.".to_string())
        }
        502 => Some(format!(
            "Ollama could not reach the cloud model behind {model} (502) — try again in \
             a moment."
        )),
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
    let Ok(url) = url::Url::parse(base) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// The sentence for a transport failure that means the server is not there:
/// a refused connection is `ollama serve` not running (or the wrong host),
/// and a name that won't resolve is a mistyped `OLLAMA_HOST`. A timeout or a
/// dropped connection is neither, and keeps its own message.
#[must_use]
pub fn connection_advice(base: &str, error: &str) -> Option<String> {
    let lower = error.to_ascii_lowercase();
    if lower.contains("connection refused") {
        return Some(zeroth_state::i18n::app::ollama_unreachable(base));
    }
    if lower.contains("dns error") || lower.contains("failed to lookup") {
        return Some(zeroth_state::i18n::app::ollama_unresolved(base));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AuthScheme, ModelConfig, WireApi};
    use crate::reasoning::{ReasoningEffort, ThinkingMode};
    use crate::wire::{ChatMessage, ContentPart, MessageContent, ToolCallSpec};
    use serde_json::json;
    use zeroth_model::events::{TokenUsage, ToolCallFragment};

    // ---- the host variable ----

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

    // ---- the request ----

    fn config() -> ModelConfig {
        let mut cfg = ModelConfig::fallback();
        cfg.provider_id = "ollama".to_string();
        cfg.model = "qwen3:8b".to_string();
        cfg.api_base = DEFAULT_HOST.to_string();
        cfg.api_model_base = DEFAULT_HOST.to_string();
        cfg.api_key = None;
        cfg.auth = AuthScheme::OptionalKey;
        cfg.wire_api = WireApi::Ollama;
        cfg
    }

    fn say(role: &str, body: &str) -> ChatMessage {
        ChatMessage::new(role, body)
    }

    fn payload(cfg: &ModelConfig, tools: &[Value], messages: &[ChatMessage]) -> Value {
        build_payload(cfg, tools, messages)
    }

    #[test]
    fn the_native_fields_are_always_there() {
        let body = payload(&config(), &[], &[say("user", "hi")]);
        assert_eq!(body["model"], json!("qwen3:8b"));
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["messages"], json!([{"role":"user","content":"hi"}]));
        assert_eq!(
            body["options"]["num_predict"],
            json!(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS)
        );
        assert!(body["options"].get("num_ctx").is_none());
        assert!(body.get("think").is_none());
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn the_window_the_footer_gauges_is_the_one_the_server_loads() {
        let mut cfg = config();
        cfg.context = Some(32_768);
        cfg.temperature = Some(0.5);
        let body = payload(&cfg, &[], &[say("user", "hi")]);
        assert_eq!(body["options"]["num_ctx"], json!(32_768));
        assert_eq!(body["options"]["temperature"], json!(0.5));
    }

    #[test]
    fn a_user_knob_wins_and_the_files_other_knobs_ride_along() {
        let mut cfg = config();
        cfg.context = Some(8192);
        cfg.extra_body
            .insert("keep_alive".to_string(), json!("30m"));
        cfg.extra_body.insert(
            "options".to_string(),
            json!({"num_gpu": 1, "num_ctx": 2048, "num_predict": 512}),
        );
        let body = payload(&cfg, &[], &[say("user", "hi")]);
        assert_eq!(body["keep_alive"], json!("30m"));
        assert_eq!(body["options"]["num_gpu"], json!(1));
        assert_eq!(body["options"]["num_ctx"], json!(8192));
        assert_eq!(body["options"]["num_predict"], json!(512));
    }

    #[test]
    fn drop_params_applies_on_this_wire_too() {
        let mut cfg = config();
        cfg.thinking = Some(ThinkingMode::On);
        cfg.drop_params = vec!["think".to_string()];
        let body = payload(&cfg, &[], &[say("user", "hi")]);
        assert!(body.get("think").is_none());
        assert_eq!(body["stream"], json!(true));
    }

    #[test]
    fn tool_specs_pass_through_unchanged() {
        let tools = zeroth_tools::tool_specs();
        let body = payload(&config(), &tools, &[say("user", "hi")]);
        assert_eq!(body["tools"], json!(tools));
        assert!(body.get("tool_choice").is_none());
    }

    #[test]
    fn every_thinking_mode_has_its_spelling() {
        let think = |mode| {
            let mut cfg = config();
            cfg.thinking = Some(mode);
            payload(&cfg, &[], &[say("user", "hi")])["think"].clone()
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

    // ---- the messages ----

    #[test]
    fn system_stays_system_and_a_developer_becomes_one() {
        let messages = build_messages(&[say("system", "terse"), say("developer", "also kind")]);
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

    // ---- the NDJSON stream ----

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

    // ---- the catalog ----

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

    fn records() -> Vec<CatalogRecord> {
        tags_records(TAGS).expect("the envelope")
    }

    #[test]
    fn a_tags_row_gives_its_name_family_window_and_capabilities() {
        let qwen = &records()[1];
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
        let body =
            r#"{"models":[{"name":"llama3:8b","model":"llama3:8b","details":{"family":"llama"}}]}"#;
        let rows = tags_records(body).unwrap();
        assert_eq!(rows[0].capabilities, None);
        assert_eq!(rows[0].context_length, None);
        assert!(!rows[0].remote);
    }

    #[test]
    fn a_cloud_row_a_local_server_forwards_is_remote() {
        let body = r#"{"models":[{"name":"gpt-oss:120b-cloud","model":"gpt-oss:120b-cloud","remote_model":"gpt-oss:120b","remote_host":"https://ollama.com:443","details":{"family":"gptoss","context_length":131072},"capabilities":["completion","tools","thinking"]}]}"#;
        let row = &tags_records(body).unwrap()[0];
        assert!(row.remote);
        assert_eq!(
            entry_of(row, "ollama", None, false).unwrap().context,
            Some(131_072)
        );
    }

    #[test]
    fn one_bad_row_is_dropped_and_the_rest_still_parse() {
        let body = r#"{"models":[{"name":"ok","model":"ok","details":{}},{"model":42},"junk"]}"#;
        let rows = tags_records(body).unwrap();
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
        let entries: Vec<_> = records()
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
        let entry = entry_of(&records()[3], "ollama", None, false).unwrap();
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
    fn a_thinking_model_starts_on_so_the_footer_matches_the_wire() {
        let entry = entry_of(&records()[1], "ollama", None, false).unwrap();
        assert_eq!(entry.reasoning.unwrap().default_mode(), ThinkingMode::On);
    }

    // ---- the advice a failure deserves ----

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
        let list = message_list(&input);
        let payload = &url.inline_str().unwrap()["data:image/png;base64,".len()..];
        let image = list[0].images[0].as_str().expect("inline str");
        assert!(std::ptr::eq(image.as_ptr(), payload.as_ptr()));
        assert_eq!(image.len(), payload.len());
        let borrowed = match &input[0].content {
            MessageContent::Parts(_) => true,
            MessageContent::Text(_) => false,
        };
        assert!(borrowed, "the parts message stayed parts");
    }
}
