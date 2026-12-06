//! Anthropic's **Messages** API, as spoken by both an API key and the
//! subscription sign-in. Provider notes: `docs/providers/claude.md`.
//!
//! The module is a pure translator between that wire format and the Chat
//! Completions vocabulary the rest of the crate uses — [`ChatMessage`] going
//! in, [`Delta`] and `StreamOutcome` coming out. It is the counterpart of
//! [`super::responses`], which performs the same job for OpenAI's Responses
//! API.
//!
//! Three quirks shape the translation:
//!
//! - a message's content is a list of typed blocks, not a string, and the
//!   legal block kinds depend on the role;
//! - system text has no role of its own — it is collected into a top-level
//!   array;
//! - tool results are not messages either: each is a `tool_result` block in a
//!   *user* turn, so a parallel batch shares one turn.
//!
//! Nothing here performs IO; [`super::openai`] carries the HTTP layer.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::reasoning::ThinkingMode;
use super::{CacheControl, ChatMessage, ContentPart, MessageContent};
use crate::config::ModelConfig;
use crate::openai::Delta;
use crate::wire::{AnthropicThinkingBlock, ProviderReasoning, ReasoningReplay, ToolCallSpec};
use zeroth_model::events::{TokenUsage, ToolCallFragment};
use zeroth_model::tools::ToolCallRequest;

/// The completion cap this client asks for. The Messages API treats the field
/// as mandatory and rejects a request that omits it.
pub const MAX_TOKENS: u64 = 32_000;

/// The budget sent for models that think in tokens rather than effort levels.
pub const THINKING_BUDGET: u64 = 10_000;

// ---------------------------------------------------------------------------
// Serialized request
// ---------------------------------------------------------------------------

#[derive(Debug, serde::Serialize)]
struct WireBody<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    system: Vec<Segment<'a>>,
    #[serde(flatten)]
    fields: Map<String, Value>,
    messages: Vec<Turn<'a>>,
}

#[derive(Debug, serde::Serialize)]
struct Turn<'a> {
    role: &'static str,
    content: Vec<Segment<'a>>,
}

/// The translated conversation as JSON trees — the tests' view.
#[must_use]
pub fn build_messages(messages: &[ChatMessage]) -> (Vec<Value>, Vec<Value>) {
    let (system, turn_list) = conversation(messages);
    let to_tree = |segments: &[Segment<'_>]| {
        segments
            .iter()
            .map(|segment| serde_json::to_value(segment).unwrap_or(Value::Null))
            .collect()
    };
    let system = to_tree(&system);
    let turns = turn_list
        .iter()
        .map(|turn| json!({ "role": turn.role, "content": to_tree(&turn.content) }))
        .collect();
    (system, turns)
}

/// One entry of a message's content array.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Segment<'a> {
    Text {
        text: Cow<'a, str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    Image {
        source: ImageSource<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    ToolUse {
        id: &'a str,
        name: &'a str,
        input: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    ToolResult {
        tool_use_id: &'a str,
        content: Cow<'a, str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    Thinking {
        thinking: Cow<'a, str>,
        signature: Cow<'a, str>,
    },
    RedactedThinking {
        data: Cow<'a, str>,
    },
}

/// The `source` object of an image block. `data` stays borrowed when the bytes
/// already live in an attachment, so a picture is never copied into the body.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ImageSource<'a> {
    Base64 {
        media_type: &'a str,
        data: BlobRef<'a>,
    },
    Url {
        url: &'a str,
    },
}

enum BlobRef<'a> {
    Str(&'a str),
    Attachment(zeroth_model::types::AttachmentBase64<'a>),
}

impl std::fmt::Debug for BlobRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Str(text) => f.debug_tuple("Str").field(text).finish(),
            Self::Attachment(payload) => f.debug_tuple("Attachment").field(&payload.0).finish(),
        }
    }
}

impl BlobRef<'_> {
    #[cfg(test)]
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(text) => Some(text),
            Self::Attachment(_) => None,
        }
    }
}

impl serde::Serialize for BlobRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Str(text) => serializer.serialize_str(text),
            Self::Attachment(attachment) => serde::Serialize::serialize(attachment, serializer),
        }
    }
}

// ---------------------------------------------------------------------------
// Assembling a request
// ---------------------------------------------------------------------------

/// The JSON view of the request, used by tests. Production streams the same
/// body through [`RequestSource`] without materializing the conversation.
///
/// # Panics
///
/// Never: the tree being serialized is a fixed shape, and a failure is mapped
/// to [`Value::Null`].
#[must_use]
pub fn build_payload(cfg: &ModelConfig, tools: &[Value], messages: &[ChatMessage]) -> Value {
    serde_json::to_value(compose_request(cfg, tools, messages)).unwrap_or(Value::Null)
}


/// The `thinking` object for a mode. Effort-capable models get the adaptive
/// form; a model that only understands a token budget gets the sized form;
/// `Off` still has to be stated because the API has no "unset".
#[must_use]
pub fn thinking_body(mode: ThinkingMode) -> Value {
    match mode {
        ThinkingMode::Off => json!({ "type": "disabled" }),
        ThinkingMode::On => json!({ "type": "enabled", "budget_tokens": THINKING_BUDGET }),
        ThinkingMode::Effort(_) => json!({ "type": "adaptive", "display": "summarized" }),
    }
}

/// Build the serialized body. The field order here is part of the wire
/// contract: `model`, `max_tokens`, `stream`, `tools`, `thinking`,
/// `output_config`, then any provider-supplied extras, with `system` and
/// `messages` serialized around the flattened middle.
fn compose_request<'a>(
    cfg: &ModelConfig,
    tools: &[Value],
    messages: &'a [ChatMessage],
) -> WireBody<'a> {
    let (mut system, mut turns) = conversation(messages);
    place_cache_points(&mut system, &mut turns);

    let mut fields = Map::new();
    fields.insert("model".into(), Value::String(cfg.model.clone()));
    fields.insert("max_tokens".into(), json!(MAX_TOKENS));
    fields.insert("stream".into(), json!(true));

    let definitions = anthropic_tools(tools);
    if !definitions.is_empty() {
        fields.insert("tools".into(), Value::Array(definitions));
    }

    if let Some(mode) = cfg.thinking {
        fields.insert("thinking".into(), thinking_body(mode));
        if let Some(effort) = super::reasoning::effort_label(mode) {
            fields.insert("output_config".into(), json!({ "effort": effort }));
        }
    }

    for (key, value) in &cfg.extra_body {
        fields.insert(key.clone(), value.clone());
    }
    cfg.drop_refused(&mut fields);

    WireBody {
        system,
        fields,
        messages: turns,
    }
}

/// Group the chat history into top-level system segments and role turns.
fn conversation(messages: &[ChatMessage]) -> (Vec<Segment<'_>>, Vec<Turn<'_>>) {
    let mut draft = Draft::default();
    for message in messages {
        draft.absorb(message);
    }
    (draft.system, draft.messages)
}

#[derive(Default)]
struct Draft<'a> {
    system: Vec<Segment<'a>>,
    messages: Vec<Turn<'a>>,
}

impl<'a> Draft<'a> {
    /// Route one chat message to the system array or the messages array.
    fn absorb(&mut self, message: &'a ChatMessage) {
        match message.role.as_str() {
            "system" | "developer" => self.lift_system(&message.content),
            "tool" => {
                let segment = tool_result_segment(message);
                self.append("user", segment);
            }
            "assistant" => self.assistant_side(message),
            _ => {
                let segments = user_segments(&message.content);
                self.extend("user", segments);
            }
        }
    }

    /// Move system text out of the role sequence. Blank text is skipped: an
    /// empty text block is a 400, and an empty system array is not the same
    /// as an omitted one.
    fn lift_system(&mut self, content: &'a MessageContent) {
        if let Some(text) = meaningful(flatten_text(content)) {
            self.system.push(text_segment(text));
        }
    }

    /// An assistant turn carries its prose and one `tool_use` segment per
    /// call. A turn with neither is dropped: an empty content array is
    /// rejected.
    fn assistant_side(&mut self, message: &'a ChatMessage) {
        if let Some(ProviderReasoning {
            replay: ReasoningReplay::AnthropicBlocks(blocks),
            ..
        }) = &message.provider_reasoning
        {
            for block in blocks.iter() {
                self.append("assistant", replay_segment(block));
            }
        }
        if let Some(text) = meaningful(flatten_text(&message.content)) {
            self.append("assistant", text_segment(text));
        }
        for call in &message.tool_calls {
            self.append("assistant", call_segment(call));
        }
    }

    /// A user-side turn's segments, with adjacent text blocks merged into one
    /// turn when a parallel result batch arrives as separate chat messages.
    fn extend(&mut self, role: &'static str, segments: Vec<Segment<'a>>) {
        for segment in segments {
            self.append(role, segment);
        }
    }

    fn append(&mut self, role: &'static str, segment: Segment<'a>) {
        if let Some(last) = self.messages.last_mut() {
            if last.role == role {
                last.content.push(segment);
                return;
            }
        }
        self.messages.push(Turn {
            role,
            content: vec![segment],
        });
    }
}

/// A stored thinking block, borrowed from the replay data.
fn replay_segment(block: &AnthropicThinkingBlock) -> Segment<'_> {
    match block {
        AnthropicThinkingBlock::Thinking {
            thinking,
            signature,
        } => Segment::Thinking {
            thinking: Cow::Borrowed(thinking),
            signature: Cow::Borrowed(signature),
        },
        AnthropicThinkingBlock::Redacted { data } => Segment::RedactedThinking {
            data: Cow::Borrowed(data),
        },
    }
}

fn text_segment(text: Cow<'_, str>) -> Segment<'_> {
    Segment::Text {
        text,
        cache_control: None,
    }
}

/// A `tool` message expressed as its `tool_result` block.
fn tool_result_segment(message: &ChatMessage) -> Segment<'_> {
    Segment::ToolResult {
        tool_use_id: message.tool_call_id.as_deref().unwrap_or(""),
        content: flatten_text(&message.content),
        cache_control: None,
    }
}

/// An assistant `tool_use` block. Chat Completions stores `arguments` as a
/// JSON string; this API requires an object, so unparsable (truncated)
/// arguments degrade to `{}` instead of failing the request.
fn call_segment(call: &ToolCallSpec) -> Segment<'_> {
    let input = serde_json::from_str::<Value>(&call.function.arguments)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    Segment::ToolUse {
        id: &call.id,
        name: &call.function.name,
        input,
        cache_control: None,
    }
}

/// A user message's content as blocks. Usable images become `image` blocks;
/// unusable parts are dropped rather than turning the request into a 400.
fn user_segments(content: &MessageContent) -> Vec<Segment<'_>> {
    match content {
        MessageContent::Text(body) => meaningful(Cow::Borrowed(body))
            .map(|text| vec![text_segment(text)])
            .unwrap_or_default(),
        MessageContent::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text { text, .. } => {
                    meaningful(Cow::Borrowed(text)).map(text_segment)
                }
                ContentPart::ImageUrl { image_url } => {
                    attachment_source(&image_url.url).map(|source| Segment::Image {
                        source,
                        cache_control: None,
                    })
                }
            })
            .collect(),
    }
}

/// One `image` block as JSON, or `None` when the URL cannot be represented.
#[must_use]
pub fn image_block(url: &str) -> Option<Value> {
    let source = source_from(url)?;
    let segment = Segment::Image {
        source,
        cache_control: None,
    };
    Some(serde_json::to_value(segment).unwrap_or(Value::Null))
}

/// Resolve an attachment's URL: a `data:` payload is split into media type
/// and bytes (both borrowed from the attachment), and an http(s) URL is
/// passed through. Anything else yields `None`.
fn attachment_source(
    url: &zeroth_model::types::AttachmentUrl,
) -> Option<ImageSource<'_>> {
    if let Some((mime, _, _)) = url.file_parts() {
        return Some(ImageSource::Base64 {
            media_type: mime,
            data: BlobRef::Attachment(zeroth_model::types::AttachmentBase64(url)),
        });
    }
    source_from(url.inline_str()?)
}

fn source_from(url: &str) -> Option<ImageSource<'_>> {
    if let Some(rest) = url.strip_prefix("data:") {
        let (media_type, data) = rest.split_once(";base64,")?;
        return (!media_type.is_empty() && !data.is_empty()).then_some(ImageSource::Base64 {
            media_type,
            data: BlobRef::Str(data),
        });
    }
    let remote = url.starts_with("https://") || url.starts_with("http://");
    remote.then_some(ImageSource::Url { url })
}

/// The text of a message with image parts removed: borrowed for a plain
/// string, joined with newlines (and owned) for a part list.
fn flatten_text(content: &MessageContent) -> Cow<'_, str> {
    match content {
        MessageContent::Text(body) => Cow::Borrowed(body.as_str()),
        MessageContent::Parts(parts) => {
            let texts: Vec<&str> = parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text { text, .. } => Some(text.as_str()),
                    ContentPart::ImageUrl { .. } => None,
                })
                .collect();
            Cow::Owned(texts.join("\n"))
        }
    }
}

/// Keep the text only when it is more than whitespace.
fn meaningful(text: Cow<'_, str>) -> Option<Cow<'_, str>> {
    (!text.trim().is_empty()).then_some(text)
}

/// Flatten Chat Completions tool specs into the Messages shape: the
/// `function` wrapper disappears, its fields move up one level, and
/// `parameters` is renamed `input_schema`.
#[must_use]
pub fn anthropic_tools(tools: &[Value]) -> Vec<Value> {
    let mut definitions = Vec::with_capacity(tools.len());
    for spec in tools {
        let Some(function) = spec.get("function") else {
            continue;
        };
        let Some(name) = function.get("name") else {
            continue;
        };
        let schema = function
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        let mut definition = json!({
            "name": name.clone(),
            "input_schema": schema,
        });
        if let Some(description) = function.get("description") {
            definition["description"] = description.clone();
        }
        definitions.push(definition);
    }
    definitions
}

/// Place the `cache_control` breakpoints. Caching is explicit on this API and
/// a marker covers everything up to it, so placement carries the feature:
///
/// 1. the final system segment, the stable prefix shared by every request;
/// 2. the final segment of the newest turn, which advances with the
///    conversation;
/// 3. the final segment of the newest user turn before that, keeping the
///    previous write inside the server's bounded lookback when one round
///    produced many segments.
///
/// No model check is needed because the provider always uses explicit
/// caching.
fn place_cache_points(system: &mut [Segment<'_>], messages: &mut [Turn<'_>]) {
    if let Some(last) = system.last_mut() {
        last.mark_ephemeral();
    }
    let Some(frontier) = messages.len().checked_sub(1) else {
        return;
    };
    let previous_user = messages[..frontier]
        .iter()
        .rposition(|turn| turn.role == "user");
    for turn_index in previous_user.into_iter().chain([frontier]) {
        let Some(segment) = messages[turn_index]
            .content
            .iter_mut()
            .rev()
            .find(|segment| segment.accepts_marker())
        else {
            continue;
        };
        segment.mark_ephemeral();
    }
}

impl Segment<'_> {
    fn cache_slot(&mut self) -> Option<&mut Option<CacheControl>> {
        match self {
            Self::Text { cache_control, .. }
            | Self::Image { cache_control, .. }
            | Self::ToolUse { cache_control, .. }
            | Self::ToolResult { cache_control, .. } => Some(cache_control),
            Self::Thinking { .. } | Self::RedactedThinking { .. } => None,
        }
    }

    /// Whether this segment can end a cached prefix. Thinking blocks have no
    /// cache field, so marking one would be a 400.
    const fn accepts_marker(&self) -> bool {
        !matches!(self, Self::Thinking { .. } | Self::RedactedThinking { .. })
    }

    fn mark_ephemeral(&mut self) {
        if let Some(slot) = self.cache_slot() {
            *slot = Some(CacheControl::EPHEMERAL);
        }
    }
}

// ---------------------------------------------------------------------------
// Event stream
// ---------------------------------------------------------------------------

/// The effect of one SSE frame on the round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Text for the caller (response or reasoning).
    Delta(Delta),
    /// Nothing the caller needs (ping, signature, block boundary).
    Continue,
    /// The stream ended cleanly.
    Done,
    /// The server failed the response in-band.
    Failed(String),
}

/// Folds a Messages SSE stream into the crate's streaming vocabulary. This is
/// a fold rather than a frame-by-frame parser: a `tool_use` block opens with
/// its id and name, receives partial JSON fragments, and closes later. A
/// parallel batch interleaves several open blocks, so they are keyed by
/// content-block index.
#[derive(Debug, Default)]
pub struct MessageAccumulator {
    live_calls: BTreeMap<u64, PendingCall>,
    finished: Vec<ToolCallRequest>,
    finish_reason: Option<String>,
    usage: Option<TokenUsage>,
    produced_text: bool,
    kept_thinking: Vec<AnthropicThinkingBlock>,
    live_thinking: BTreeMap<u64, PendingThought>,
}

#[derive(Debug, Default)]
struct PendingCall {
    id: String,
    name: String,
    arguments: String,
}

/// A thinking block still being assembled. A redacted one carries opaque
/// `data` instead of prose.
#[derive(Debug, Default)]
struct PendingThought {
    text: String,
    signature: String,
    redacted: Option<String>,
}

impl MessageAccumulator {
    /// Fold one SSE `data:` payload into the round.
    #[must_use]
    pub fn on_frame(&mut self, data: &str) -> Step {
        let Ok(frame) = serde_json::from_str::<Value>(data) else {
            return Step::Continue;
        };
        match frame.get("type").and_then(Value::as_str).unwrap_or_default() {
            "message_start" => {
                self.merge_counts(frame.get("message").and_then(|m| m.get("usage")));
                Step::Continue
            }
            "content_block_start" => self.block_started(&frame),
            "content_block_delta" => self.block_delta(&frame),
            "content_block_stop" => {
                self.block_ended(frame_index(&frame));
                Step::Continue
            }
            "message_delta" => self.message_delta(&frame),
            "message_stop" => Step::Done,
            "error" => Step::Failed(frame_error(&frame, data)),
            // `ping`, and any frame a newer API revision adds.
            _ => Step::Continue,
        }
    }

    fn block_started(&mut self, frame: &Value) -> Step {
        let Some(block) = frame.get("content_block") else {
            return Step::Continue;
        };
        let index = frame_index(frame);
        match block.get("type").and_then(Value::as_str) {
            Some("thinking") => {
                let text = field_text(block, "thinking");
                let thought = PendingThought {
                    text: text.clone(),
                    signature: field_text(block, "signature"),
                    redacted: None,
                };
                self.live_thinking.insert(index, thought);
                if text.is_empty() {
                    Step::Continue
                } else {
                    Step::Delta(Delta {
                        reasoning: text,
                        ..Delta::default()
                    })
                }
            }
            Some("redacted_thinking") => {
                self.live_thinking.insert(
                    index,
                    PendingThought {
                        redacted: Some(field_text(block, "data")),
                        ..PendingThought::default()
                    },
                );
                Step::Continue
            }
            Some("tool_use") => {
                let name = field_text(block, "name");
                self.live_calls.insert(
                    index,
                    PendingCall {
                        id: field_text(block, "id"),
                        name: name.clone(),
                        arguments: String::new(),
                    },
                );
                Step::Delta(Delta {
                    tool_calls: vec![ToolCallFragment {
                        index: fragment_slot(frame),
                        name,
                        arguments: String::new(),
                    }],
                    ..Delta::default()
                })
            }
            _ => Step::Continue,
        }
    }

    fn block_delta(&mut self, frame: &Value) -> Step {
        let Some(delta) = frame.get("delta") else {
            return Step::Continue;
        };
        let index = frame_index(frame);
        match delta.get("type").and_then(Value::as_str).unwrap_or_default() {
            "text_delta" => {
                let chunk = field_text(delta, "text");
                if chunk.is_empty() {
                    return Step::Continue;
                }
                self.produced_text = true;
                Step::Delta(Delta {
                    response: chunk,
                    ..Delta::default()
                })
            }
            "thinking_delta" => {
                let chunk = field_text(delta, "thinking");
                if chunk.is_empty() {
                    return Step::Continue;
                }
                if let Some(open) = self.live_thinking.get_mut(&index) {
                    open.text.push_str(&chunk);
                }
                Step::Delta(Delta {
                    reasoning: chunk,
                    ..Delta::default()
                })
            }
            "signature_delta" => {
                // The signature is the block's integrity proof and overrides
                // anything carried by the block start.
                if let Some(open) = self.live_thinking.get_mut(&index) {
                    open.signature = field_text(delta, "signature");
                }
                Step::Continue
            }
            "input_json_delta" => {
                let fragment = field_text(delta, "partial_json");
                if fragment.is_empty() {
                    return Step::Continue;
                }
                if let Some(open) = self.live_calls.get_mut(&index) {
                    open.arguments.push_str(&fragment);
                }
                // Streamed as it arrives so a `write` previews while the model
                // types (docs/ui/write-streaming.md), keyed by block slot so
                // interleaved calls stay apart.
                Step::Delta(Delta {
                    tool_calls: vec![ToolCallFragment {
                        index: fragment_slot(frame),
                        name: String::new(),
                        arguments: fragment,
                    }],
                    ..Delta::default()
                })
            }
            _ => Step::Continue,
        }
    }

    /// Close a block. A thinking block is kept for replay; a `tool_use`
    /// becomes a finished call, with an empty accumulation spelled `{}` —
    /// the one form every provider can read back.
    fn block_ended(&mut self, index: u64) {
        if let Some(thought) = self.live_thinking.remove(&index) {
            let kept = match thought.redacted {
                Some(data) if !data.is_empty() => {
                    Some(AnthropicThinkingBlock::Redacted { data })
                }
                Some(_) => None,
                None if !thought.text.is_empty() => Some(AnthropicThinkingBlock::Thinking {
                    thinking: thought.text,
                    signature: thought.signature,
                }),
                None => None,
            };
            self.kept_thinking.extend(kept);
        }
        let Some(open) = self.live_calls.remove(&index) else {
            return;
        };
        let arguments = if open.arguments.trim().is_empty() {
            "{}".to_string()
        } else {
            open.arguments
        };
        self.finished.push(ToolCallRequest {
            id: open.id,
            name: open.name,
            arguments,
        });
    }

    /// Handle `message_delta`: usage, the stop reason, and a refusal that
    /// streamed no text. The last case would otherwise end the turn on a
    /// blank bubble with no explanation.
    fn message_delta(&mut self, frame: &Value) -> Step {
        self.merge_counts(frame.get("usage"));
        let reason = frame
            .get("delta")
            .and_then(|delta| delta.get("stop_reason"))
            .and_then(Value::as_str);
        let Some(reason) = reason else {
            return Step::Continue;
        };
        self.finish_reason = Some(reason.to_string());
        if reason == "refusal" && !self.produced_text {
            return Step::Failed(declined_message(frame.get("delta")));
        }
        Step::Continue
    }

    /// Merge one frame's `usage` object.
    ///
    /// Counters arrive twice — complete on `message_start`, then cumulatively
    /// on `message_delta` — and all are monotonic. A later frame can only
    /// report more, and a frame that omits a counter leaves the earlier value
    /// intact.
    ///
    /// This API's `input_tokens` is the *uncached remainder*, while the
    /// crate's [`TokenUsage::input`] is the entire prompt, so both cache
    /// figures are added back. Taking each counter's maximum prevents a delta
    /// that names the remainder **without** the cache keys (an older shape,
    /// or a shim's abbreviation) from reading as "cache gone" and shrinking
    /// `input` on the receipt and the gauge.
    fn merge_counts(&mut self, usage: Option<&Value>) {
        let Some(usage) = usage else { return };
        let count = |key: &str| usage.get(key).and_then(Value::as_u64);
        let merged = self.usage.get_or_insert_with(TokenUsage::default);
        if let Some(cached) = count("cache_read_input_tokens") {
            merged.cached = merged.cached.max(cached);
        }
        if let Some(written) = count("cache_creation_input_tokens") {
            merged.cache_write = merged.cache_write.max(written);
        }
        if let Some(remainder) = count("input_tokens") {
            let prompt = remainder
                .saturating_add(merged.cached)
                .saturating_add(merged.cache_write);
            merged.input = merged.input.max(prompt);
        }
        if let Some(output) = count("output_tokens") {
            merged.output = merged.output.max(output);
        }
    }

    /// Thinking blocks that finished and can be replayed in a request.
    #[must_use]
    pub fn thinking_blocks(&self) -> &[AnthropicThinkingBlock] {
        &self.kept_thinking
    }

    /// What the round produced: calls, the crate's `finish_reason` spelling,
    /// and provider usage.
    #[must_use]
    pub fn finish(self) -> (Vec<ToolCallRequest>, Option<String>, Option<TokenUsage>) {
        let reason = self.finish_reason.map(|reason| {
            if reason == "tool_use" {
                "tool_calls".to_string()
            } else {
                reason
            }
        });
        (self.finished, reason, self.usage)
    }
}

/// A string field of `value`, or `""` when absent or not a string.
fn field_text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// The content-block index named by a frame. The field is always present in
/// practice; one that lost it folds into block 0 rather than disappearing.
fn frame_index(value: &Value) -> u64 {
    value.get("index").and_then(Value::as_u64).unwrap_or(0)
}

/// [`frame_index`] as the slot of a streamed tool-call fragment. An index past
/// `usize` cannot name a block this client opened, so it saturates instead of
/// wrapping onto a live one.
fn fragment_slot(value: &Value) -> usize {
    usize::try_from(frame_index(value)).unwrap_or(usize::MAX)
}

/// The sentence for a refusal: the server's explanation when present,
/// otherwise the quoted category (an open set, so never mapped).
fn declined_message(delta: Option<&Value>) -> String {
    let details = delta.and_then(|delta| delta.get("stop_details"));
    let field = |key: &str| {
        details
            .and_then(|details| details.get(key))
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
    };
    match (field("category"), field("explanation")) {
        (_, Some(explanation)) => format!("the model declined this request: {explanation}"),
        (Some(category), None) => format!("the model declined this request ({category})"),
        (None, None) => "the model declined this request".to_string(),
    }
}

/// The message from an in-band `error` frame, however deeply nested. The raw
/// payload stands in when there is no message, rather than an empty reason.
fn frame_error(value: &Value, data: &str) -> String {
    value
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .filter(|message| !message.trim().is_empty())
        .map_or_else(|| data.to_string(), str::to_string)
}

// ---------------------------------------------------------------------------
// Streaming request body
// ---------------------------------------------------------------------------

/// The request as a streaming body: serializes the same tree [`build_payload`]
/// shows, but reads the conversation only while writing and never copies an
/// image's bytes.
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
        let body = compose_request(&self.cfg, &self.tools, &self.messages);
        super::body::write_json_streaming(out, &body)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AuthScheme;
    use crate::reasoning::ReasoningEffort;
    use crate::wire::{ImageUrl, ToolCallSpec};

    /// A streamed tool-call fragment attributed to content block `index`.
    fn fragment(index: usize, name: &str, arguments: &str) -> ToolCallFragment {
        ToolCallFragment {
            index,
            name: name.to_owned(),
            arguments: arguments.to_owned(),
        }
    }

    fn say(role: &str, body: &str) -> ChatMessage {
        ChatMessage {
            role: role.into(),
            content: MessageContent::Text(body.into()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: None,
        }
    }

    fn result(call_id: &str, body: &str) -> ChatMessage {
        ChatMessage {
            tool_call_id: Some(call_id.into()),
            ..say("tool", body)
        }
    }

    fn model() -> ModelConfig {
        ModelConfig {
            model: "claude-opus-5".into(),
            api_base: "https://api.anthropic.com/v1".into(),
            wire_api: crate::config::WireApi::Anthropic,
            ..ModelConfig::fallback()
        }
    }

    // Requests ------------------------------------------------------------

    #[test]
    fn a_payload_carries_the_required_fields() {
        // Unlike the chat APIs, this endpoint has no default for
        // `max_tokens`: leave it out and the answer is a 400.
        let body = build_payload(&model(), &[], &[say("user", "hi")]);
        assert_eq!(body["model"], json!("claude-opus-5"));
        assert_eq!(body["max_tokens"], json!(MAX_TOKENS));
        assert_eq!(body["stream"], json!(true));
        let first = &body["messages"][0];
        assert_eq!(first["role"], json!("user"));
        assert_eq!(first["content"][0]["type"], json!("text"));
        assert_eq!(first["content"][0]["text"], json!("hi"));
    }

    #[test]
    fn a_provider_drops_the_fields_its_server_refuses_here_too() {
        // `drop_params` belongs to the provider, not to its wire: a proxy
        // fronting the Messages API can reject a field just like a chat shim
        // (see docs/providers/user-providers.md).
        let mut provider = model();
        provider
            .extra_body
            .insert("metadata".into(), json!({"user_id": "u"}));
        provider.drop_params.push("metadata".into());
        let all_tools = zeroth_tools::tool_specs();
        let body = build_payload(&provider, &all_tools, &[say("user", "hi")]);
        assert!(body.get("metadata").is_none(), "{body}");
        assert!(body.get("tools").is_some(), "only the named field goes");
    }

    #[test]
    fn a_payload_never_sends_temperature() {
        // Current models treat sampling parameters as a 400, and the error
        // blames the request rather than the field.
        let mut provider = model();
        provider.temperature = Some(0.7);
        let body = build_payload(&provider, &[], &[say("user", "hi")]);
        assert!(body.get("temperature").is_none());
        assert!(body.get("top_p").is_none());
    }

    #[test]
    fn the_system_prompt_is_hoisted_out_of_the_messages() {
        let history = [say("system", "be helpful"), say("user", "hi")];
        let body = build_payload(&model(), &[], &history);
        assert_eq!(body["system"][0]["text"], json!("be helpful"));
        let turns = body["messages"].as_array().unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0]["role"], json!("user"));
    }

    #[test]
    fn no_client_identity_is_ever_injected_into_the_system_prompt() {
        // The subscription endpoint wants a specific client identity line.
        // This app does not sign in there, so the only system text that may
        // leave is the user's own (docs/providers/claude.md).
        let mut keyed = model();
        keyed.auth = AuthScheme::ApiKey;
        let history = [say("system", "be helpful"), say("user", "hi")];
        for provider in [&keyed, &model()] {
            let body = build_payload(provider, &[], &history);
            let system = body["system"].as_array().unwrap();
            assert_eq!(system.len(), 1);
            assert_eq!(system[0]["text"], json!("be helpful"));
            assert!(
                !body.to_string().contains("official CLI"),
                "no identity claim rides the request"
            );
        }
    }

    #[test]
    fn an_empty_system_prompt_sends_no_system_field() {
        // An absent array and an empty one are different, while a single
        // empty text block is rejected outright.
        let body = build_payload(&model(), &[], &[say("user", "hi")]);
        assert!(body.get("system").is_none());
    }

    #[test]
    fn a_tool_result_becomes_a_tool_result_block_in_a_user_message() {
        // There is no tool role here: a result is a content block in a user
        // message, paired to its call by `tool_use_id`.
        let (_, turns) = build_messages(&[result("toolu_1", "42")]);
        assert_eq!(turns.len(), 1);
        let turn = &turns[0];
        assert_eq!(turn["role"], json!("user"));
        assert_eq!(turn["content"][0]["type"], json!("tool_result"));
        assert_eq!(turn["content"][0]["tool_use_id"], json!("toolu_1"));
        assert_eq!(turn["content"][0]["content"], json!("42"));
    }

    #[test]
    fn a_parallel_batchs_results_ride_one_user_message() {
        // Splitting a parallel batch over several messages teaches the model
        // to stop emitting parallel calls — hence the merge of neighbouring
        // same-role turns.
        let batch = [
            result("toolu_1", "one"),
            result("toolu_2", "two"),
            result("toolu_3", "three"),
        ];
        let (_, turns) = build_messages(&batch);
        assert_eq!(turns.len(), 1, "one message, three blocks");
        let blocks = turns[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[2]["tool_use_id"], json!("toolu_3"));
    }

    #[test]
    fn consecutive_user_messages_merge_into_one() {
        let (_, turns) = build_messages(&[say("user", "a"), say("user", "b")]);
        assert_eq!(turns.len(), 1);
        let blocks = turns[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
    }

    #[test]
    fn an_assistant_tool_call_becomes_a_tool_use_block_with_an_object_input() {
        // The crate stores call arguments as a JSON string; this API wants an
        // object under `input`.
        let message = ChatMessage {
            role: "assistant".into(),
            content: MessageContent::Text("let me look".into()),
            tool_calls: vec![ToolCallSpec::function(
                "toolu_1",
                "read",
                r#"{"path":"/tmp/x"}"#,
            )],
            provider_reasoning: None,
            tool_call_id: None,
        };
        let (_, turns) = build_messages(&[message]);
        assert_eq!(turns.len(), 1);
        let blocks = turns[0]["content"].as_array().unwrap();
        let (text, call) = (&blocks[0], &blocks[1]);
        assert_eq!(text["type"], json!("text"));
        assert_eq!(text["text"], json!("let me look"));
        assert_eq!(call["type"], json!("tool_use"));
        assert_eq!(call["id"], json!("toolu_1"));
        assert_eq!(call["name"], json!("read"));
        assert_eq!(call["input"]["path"], json!("/tmp/x"));
        assert!(call["input"].is_object(), "an object, not a string");
    }

    #[test]
    fn a_tool_call_whose_arguments_do_not_parse_degrades_to_an_empty_object() {
        // A truncated call must not sink the whole request.
        let truncated = ChatMessage {
            role: "assistant".into(),
            content: MessageContent::Text(String::new()),
            tool_calls: vec![ToolCallSpec::function("toolu_1", "read", "{\"path\":")],
            provider_reasoning: None,
            tool_call_id: None,
        };
        let (_, turns) = build_messages(&[truncated]);
        assert_eq!(turns[0]["content"][0]["input"], json!({}));
    }

    #[test]
    fn an_assistant_message_with_no_content_at_all_is_dropped() {
        // An empty content array is a 400, so a blank turn never leaves.
        let blank = ChatMessage {
            role: "assistant".into(),
            content: MessageContent::Text("   ".into()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: None,
        };
        let (_, turns) = build_messages(&[blank]);
        assert!(turns.is_empty());
    }

    #[test]
    fn a_whole_agentic_round_translates_to_the_shape_the_api_documents() {
        // The individual pieces have their own tests; this one pins how they
        // compose, where an ordering or merging mistake would surface.
        let assistant = ChatMessage {
            role: "assistant".into(),
            content: MessageContent::Text("Checking both.".into()),
            tool_calls: vec![
                ToolCallSpec::function("toolu_1", "read", r#"{"path":"a.rs"}"#),
                ToolCallSpec::function("toolu_2", "read", r#"{"path":"b.rs"}"#),
            ],
            provider_reasoning: None,
            tool_call_id: None,
        };
        let round = [
            say("system", "You are Zeroth."),
            say("user", "read both files"),
            assistant,
            result("toolu_1", "fn a() {}"),
            result("toolu_2", "fn b() {}"),
            say("user", "now summarise"),
        ];
        let body = build_payload(&model(), &[], &round);

        assert_eq!(body["system"][0]["text"], json!("You are Zeroth."));
        let turns = body["messages"].as_array().unwrap();
        // user → assistant (text + 2 calls) → user (2 results + the new
        // text), the last two user turns having merged.
        assert_eq!(turns.len(), 3, "{}", body["messages"]);

        let opener = &turns[0];
        assert_eq!(opener["role"], json!("user"));
        assert_eq!(opener["content"][0]["text"], json!("read both files"));

        assert_eq!(turns[1]["role"], json!("assistant"));
        let said = turns[1]["content"].as_array().unwrap();
        assert_eq!(said.len(), 3, "the text it wrote, then the calls it made");
        assert_eq!(said[0]["type"], json!("text"));
        assert_eq!(said[1]["type"], json!("tool_use"));
        assert_eq!(said[1]["id"], json!("toolu_1"));
        assert_eq!(said[2]["id"], json!("toolu_2"));

        assert_eq!(turns[2]["role"], json!("user"));
        let back = turns[2]["content"].as_array().unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back[0]["type"], json!("tool_result"));
        assert_eq!(back[0]["tool_use_id"], json!("toolu_1"));
        assert_eq!(back[1]["tool_use_id"], json!("toolu_2"));
        assert_eq!(back[2]["type"], json!("text"));
        assert_eq!(back[2]["text"], json!("now summarise"));

        // No turn may claim a role this API does not acknowledge.
        let roles: Vec<&str> = turns
            .iter()
            .map(|turn| turn["role"].as_str().unwrap())
            .collect();
        assert!(
            roles.iter().all(|role| matches!(*role, "user" | "assistant")),
            "{roles:?}"
        );
    }

    #[test]
    fn a_data_url_image_is_split_into_a_base64_source() {
        let block = image_block("data:image/png;base64,AAAA").expect("a base64 source");
        let fields = &block["source"];
        assert_eq!(block["type"], json!("image"));
        assert_eq!(fields["type"], json!("base64"));
        assert_eq!(fields["media_type"], json!("image/png"));
        assert_eq!(fields["data"], json!("AAAA"));
    }

    #[test]
    fn an_http_image_url_becomes_a_url_source_and_anything_else_is_dropped() {
        let block = image_block("https://example.com/cat.png").expect("a url source");
        assert_eq!(block["source"]["type"], json!("url"));
        assert_eq!(
            block["source"]["url"],
            json!("https://example.com/cat.png")
        );
        // Dropping an unusable part is better than failing the turn.
        for unusable in [
            "cat.png",
            "data:image/png,notbase64",
            "data:;base64,AAAA",
        ] {
            assert!(image_block(unusable).is_none(), "{unusable}");
        }
    }

    #[test]
    fn a_multimodal_user_message_carries_text_and_image_blocks() {
        let message = ChatMessage {
            role: "user".into(),
            content: MessageContent::Parts(vec![
                ContentPart::text("what is this"),
                ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: "data:image/jpeg;base64,ZZZZ".into(),
                    },
                },
            ]),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: None,
        };
        let (_, turns) = build_messages(&[message]);
        let blocks = turns[0]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], json!("text"));
        assert_eq!(blocks[1]["type"], json!("image"));
        assert_eq!(blocks[1]["source"]["media_type"], json!("image/jpeg"));
    }

    #[test]
    fn tool_specs_flatten_and_rename_parameters_to_input_schema() {
        let spec = json!({
            "type": "function",
            "function": {
                "name": "bash",
                "description": "run a command",
                "parameters": {"type": "object", "properties": {"cmd": {"type": "string"}}},
            }
        });
        let specs = anthropic_tools(std::slice::from_ref(&spec));
        assert_eq!(specs.len(), 1);
        let tool = &specs[0];
        assert_eq!(tool["name"], json!("bash"));
        assert_eq!(tool["description"], json!("run a command"));
        assert_eq!(
            tool["input_schema"]["properties"]["cmd"]["type"],
            json!("string")
        );
        assert!(tool.get("parameters").is_none());
        assert!(tool.get("type").is_none(), "no function wrapper here");
    }

    #[test]
    fn a_tool_spec_with_no_parameters_still_gets_an_object_schema() {
        let spec = json!({"type": "function", "function": {"name": "ping"}});
        let specs = anthropic_tools(&[spec]);
        assert_eq!(specs[0]["input_schema"]["type"], json!("object"));
    }

    // Thinking ------------------------------------------------------------

    #[test]
    fn an_effort_mode_sends_adaptive_thinking_with_the_level_in_output_config() {
        let mut provider = model();
        provider.thinking = Some(ThinkingMode::Effort(ReasoningEffort::XHigh));
        let body = build_payload(&provider, &[], &[say("user", "hi")]);
        assert_eq!(body["thinking"]["type"], json!("adaptive"));
        assert_eq!(body["thinking"]["display"], json!("summarized"));
        // The effort lives in `output_config`; inside `thinking` it is a 400.
        assert_eq!(body["output_config"]["effort"], json!("xhigh"));
        assert!(body["thinking"].get("effort").is_none());
        assert!(body["thinking"].get("budget_tokens").is_none());
    }

    #[test]
    fn an_effort_less_reasoner_sends_the_budgeted_form() {
        // `On` is only produced for records that list no effort levels,
        // which on this provider means the budgeted model family.
        let mut provider = model();
        provider.thinking = Some(ThinkingMode::On);
        let body = build_payload(&provider, &[], &[say("user", "hi")]);
        assert_eq!(body["thinking"]["type"], json!("enabled"));
        assert_eq!(body["thinking"]["budget_tokens"], json!(THINKING_BUDGET));
        assert!(body.get("output_config").is_none());
    }

    #[test]
    fn thinking_off_disables_it_explicitly() {
        let mut provider = model();
        provider.thinking = Some(ThinkingMode::Off);
        let body = build_payload(&provider, &[], &[say("user", "hi")]);
        assert_eq!(body["thinking"]["type"], json!("disabled"));
        assert!(body.get("output_config").is_none());
    }

    #[test]
    fn no_thinking_mode_sends_no_thinking_field() {
        let body = build_payload(&model(), &[], &[say("user", "hi")]);
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn the_thinking_budget_fits_inside_the_output_cap() {
        // The endpoint rejects a budget at or above `max_tokens`, and one
        // below 1024.
        const { assert!(THINKING_BUDGET < MAX_TOKENS) };
        const { assert!(THINKING_BUDGET >= 1024) };
    }

    // Prompt caching ------------------------------------------------------

    #[test]
    fn cache_breakpoints_mark_the_system_prefix_and_the_frontier() {
        let history = [
            say("system", "persona"),
            say("user", "one"),
            say("assistant", "answer"),
            say("user", "two"),
        ];
        let body = build_payload(&model(), &[], &history);
        let ephemeral = json!({"type": "ephemeral"});
        assert_eq!(body["system"][0]["cache_control"], ephemeral);
        let turns = body["messages"].as_array().unwrap();
        assert_eq!(turns.len(), 3);
        // Both the newest turn and the user turn preceding it are marked.
        assert_eq!(turns[2]["content"][0]["cache_control"], ephemeral);
        assert_eq!(turns[0]["content"][0]["cache_control"], ephemeral);
        // The turn between them is not, so no two markers coincide.
        assert!(turns[1]["content"][0].get("cache_control").is_none());
    }

    #[test]
    fn cache_breakpoints_stay_under_the_api_limit() {
        let history = [
            say("system", "persona"),
            say("user", "one"),
            say("assistant", "a"),
            say("user", "two"),
            say("assistant", "b"),
            say("user", "three"),
        ];
        let body = build_payload(&model(), &[], &history);
        let count = body.to_string().matches("cache_control").count();
        assert!(
            count <= crate::cache::MAX_BREAKPOINTS,
            "{count} breakpoints placed"
        );
        assert_eq!(count, 3, "system + frontier + the user before it");
    }

    #[test]
    fn whitespace_system_blocks_cannot_take_the_cache_breakpoint() {
        let history = [
            say("system", "persona"),
            say("system", " \n\t "),
            say("developer", "   "),
            say("user", "hi"),
        ];
        let body = build_payload(&model(), &[], &history);
        let system = body["system"].as_array().unwrap();
        assert_eq!(system.len(), 1);
        assert_eq!(system[0]["text"], json!("persona"));
        assert_eq!(
            system[0]["cache_control"],
            json!({"type": "ephemeral"})
        );

        let blank = build_payload(&model(), &[], &[say("system", " \n "), say("user", "hi")]);
        assert!(blank.get("system").is_none());
    }

    #[test]
    fn merged_tool_batches_and_large_image_followups_keep_the_previous_frontier() {
        let mut history = vec![say("system", "persona"), say("user", "run it")];
        for round in 0..32 {
            let calls: Vec<_> = (0..32)
                .map(|call| {
                    crate::wire::ToolCallSpec::function(format!("r{round}-c{call}"), "bash", "{}")
                })
                .collect();
            history.push(ChatMessage::assistant_tool_calls("checking", calls.clone()));
            for call in calls {
                history.push(ChatMessage::tool_result(
                    &call.id,
                    format!("result {}", call.id),
                ));
            }
            let body = build_payload(&model(), &[], &history);
            let turns = body["messages"].as_array().unwrap();
            let frontier = turns.last().unwrap()["content"].as_array().unwrap();
            assert_eq!(frontier.len(), 32, "a batch is merged into one user message");
            let previous = turns[turns.len() - 3]["content"].as_array().unwrap();
            assert!(previous.last().unwrap().get("cache_control").is_some());
            assert!(frontier.last().unwrap().get("cache_control").is_some());
            assert_eq!(body.to_string().matches("cache_control").count(), 3);
        }

        history.push(say("assistant", "done"));
        history.push(ChatMessage::with_parts(
            "user",
            (0..32)
                .map(|_| ContentPart::image("https://example.test/image.png"))
                .collect(),
        ));
        let body = build_payload(&model(), &[], &history);
        let turns = body["messages"].as_array().unwrap();
        let previous = turns[turns.len() - 3]["content"].as_array().unwrap();
        assert!(previous.last().unwrap().get("cache_control").is_some());
        let frontier = turns.last().unwrap()["content"].as_array().unwrap();
        let last_image = frontier.last().unwrap();
        assert_eq!(last_image["type"], json!("image"));
        assert!(last_image.get("cache_control").is_some());
        assert_eq!(body.to_string().matches("cache_control").count(), 3);
    }

    // Event stream --------------------------------------------------------

    /// Feed frames through a fresh accumulator, returning its deltas, the
    /// accumulator and each step in order.
    fn run(frames: &[&str]) -> (Vec<Delta>, MessageAccumulator, Vec<Step>) {
        let mut accumulator = MessageAccumulator::default();
        let mut deltas = Vec::new();
        let mut steps = Vec::new();
        for frame in frames {
            let step = accumulator.on_frame(frame);
            if let Step::Delta(delta) = &step {
                deltas.push(delta.clone());
            }
            steps.push(step);
        }
        (deltas, accumulator, steps)
    }

    #[test]
    fn text_deltas_become_response_text() {
        let (deltas, _, _) = run(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}"#,
        ]);
        let joined: String = deltas.iter().map(|delta| delta.response.as_str()).collect();
        assert_eq!(joined, "Hello");
        assert!(deltas.iter().all(|delta| delta.reasoning.is_empty()));
    }

    #[test]
    fn thinking_deltas_become_reasoning_and_signatures_are_ignored() {
        let (deltas, _, steps) = run(&[
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqQB"}}"#,
        ]);
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].reasoning, "hmm");
        assert_eq!(steps[1], Step::Continue, "a signature is not text");
    }

    #[test]
    fn a_tool_use_block_accumulates_partial_json_into_one_call() {
        // The name arrives complete on the block start; the arguments trickle
        // in as partial JSON strings that only mean anything concatenated.
        let (deltas, accumulator, _) = run(&[
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"get_weather","input":{}}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"location\":"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":" \"Paris\"}"}}"#,
            r#"{"type":"content_block_stop","index":1}"#,
        ]);
        let (calls, _, _) = accumulator.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "toolu_1");
        assert_eq!(calls[0].name, "get_weather");
        assert_eq!(calls[0].arguments, r#"{"location": "Paris"}"#);
        // Pieces carry their block index so the loop knows which call they
        // belong to (docs/ui/write-streaming.md).
        let pieces: Vec<ToolCallFragment> = deltas
            .iter()
            .flat_map(|delta| delta.tool_calls.iter().cloned())
            .collect();
        assert_eq!(
            pieces,
            [
                fragment(1, "get_weather", ""),
                fragment(1, "", r#"{"location":"#),
                fragment(1, "", r#" "Paris"}"#),
            ]
        );
        assert!(deltas.iter().all(|delta| delta.response.is_empty()));
    }

    #[test]
    fn two_tool_use_blocks_are_kept_apart_by_their_index() {
        // A parallel batch interleaves blocks, so one "current call" would
        // splice one call's arguments into another's.
        let (deltas, accumulator, _) = run(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"read","input":{}}}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"b","name":"bash","input":{}}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"cmd\":\"ls\"}"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"x\"}"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"content_block_stop","index":1}"#,
        ]);
        let slots: Vec<usize> = deltas
            .iter()
            .flat_map(|delta| &delta.tool_calls)
            .map(|piece| piece.index)
            .collect();
        assert_eq!(slots, [0, 1, 1, 0], "each piece names its own block");
        let (calls, _, _) = accumulator.finish();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "a");
        assert_eq!(calls[0].arguments, r#"{"path":"x"}"#);
        assert_eq!(calls[1].id, "b");
        assert_eq!(calls[1].arguments, r#"{"cmd":"ls"}"#);
    }

    #[test]
    fn a_parameterless_call_closes_with_an_empty_object() {
        // The empty string is not JSON that any provider can read back.
        let (_, accumulator, _) = run(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"ping","input":{}}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
        ]);
        let (calls, _, _) = accumulator.finish();
        assert_eq!(calls[0].arguments, "{}");
    }

    #[test]
    fn a_text_block_stop_closes_no_call() {
        let (_, accumulator, _) = run(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
        ]);
        assert!(accumulator.finish().0.is_empty());
    }

    #[test]
    fn the_usage_sums_the_uncached_remainder_with_both_cache_figures() {
        // `input_tokens` counts only what neither came from nor went to the
        // cache; the crate's `input` means the whole prompt.
        let (_, accumulator, _) = run(&[
            r#"{"type":"message_start","message":{"usage":{"input_tokens":25,"cache_creation_input_tokens":100,"cache_read_input_tokens":900,"output_tokens":1}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":42}}"#,
        ]);
        let (_, reason, usage) = accumulator.finish();
        let usage = usage.expect("a usage frame landed");
        assert_eq!(usage.input, 1025);
        assert_eq!(usage.cached, 900);
        assert_eq!(usage.cache_write, 100);
        // Output is cumulative: the later frame wins.
        assert_eq!(usage.output, 42);
        assert_eq!(reason.as_deref(), Some("end_turn"));
    }

    #[test]
    fn a_delta_that_repeats_the_input_side_without_the_cache_keys_keeps_them() {
        // The live wire repeats all four counters cumulatively on
        // `message_delta`, e.g. `{"input_tokens":10,
        // "cache_creation_input_tokens":7998,"cache_read_input_tokens":0,
        // "output_tokens":5}`. A frame that names only the uncached
        // remainder — the older documented shape, or a shim's abbreviation —
        // must not read as "the cache figures are now zero".
        let (_, accumulator, _) = run(&[
            r#"{"type":"message_start","message":{"usage":{"input_tokens":25,"cache_creation_input_tokens":100,"cache_read_input_tokens":900,"output_tokens":1}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":25,"output_tokens":42}}"#,
        ]);
        let usage = accumulator.finish().2.expect("usage");
        assert_eq!(usage.input, 1025, "the whole prompt, not the remainder");
        assert_eq!(usage.cached, 900);
        assert_eq!(usage.cache_write, 100);
        assert_eq!(usage.output, 42);
    }

    #[test]
    fn a_delta_that_grows_the_input_side_wins_over_the_start() {
        // Cumulative counters can grow mid-message when a server tool runs
        // (the docs' example jumps 2679 → 10682 on the delta); the larger
        // figures are what the round billed.
        let (_, accumulator, _) = run(&[
            r#"{"type":"message_start","message":{"usage":{"input_tokens":2679,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":3}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":10682,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":510}}"#,
        ]);
        let usage = accumulator.finish().2.expect("usage");
        assert_eq!(usage.input, 10_682);
        assert_eq!(usage.output, 510);
    }

    #[test]
    fn a_usage_frame_without_the_input_side_keeps_what_the_start_reported() {
        let (_, accumulator, _) = run(&[
            r#"{"type":"message_start","message":{"usage":{"input_tokens":500,"cache_read_input_tokens":0}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}"#,
        ]);
        let usage = accumulator.finish().2.expect("usage");
        assert_eq!(usage.input, 500, "not zeroed by the later frame");
        assert_eq!(usage.output, 7);
    }

    #[test]
    fn a_tool_use_stop_reason_speaks_the_crates_own_vocabulary() {
        // The agent loop reads one word for this whatever the provider
        // called it.
        let (_, accumulator, _) = run(&[
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":9}}"#,
        ]);
        assert_eq!(accumulator.finish().1.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn message_stop_ends_the_stream() {
        let (_, _, steps) = run(&[r#"{"type":"message_stop"}"#]);
        assert_eq!(steps[0], Step::Done);
    }

    #[test]
    fn a_ping_and_an_unknown_frame_are_ignored() {
        let (_, _, steps) = run(&[
            r#"{"type":"ping"}"#,
            r#"{"type":"from_the_future"}"#,
            "not json",
        ]);
        assert!(steps.iter().all(|step| *step == Step::Continue));
    }

    #[test]
    fn an_in_band_error_frame_fails_the_stream_with_its_message() {
        let (_, _, steps) = run(&[
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        ]);
        assert_eq!(steps[0], Step::Failed("Overloaded".to_string()));
    }

    #[test]
    fn a_refusal_with_nothing_streamed_fails_rather_than_answering_blank() {
        // A refusal still arrives as an HTTP 200; without this the turn
        // would end in an empty bubble with no explanation.
        let (_, _, steps) = run(&[
            r#"{"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"type":"refusal","category":"cyber"}},"usage":{"output_tokens":0}}"#,
        ]);
        let Step::Failed(reason) = &steps[0] else {
            panic!("a bare refusal must fail the turn: {steps:?}");
        };
        assert!(reason.contains("declined"), "{reason}");
        assert!(reason.contains("cyber"), "{reason}");
    }

    #[test]
    fn a_refusal_after_text_keeps_what_was_streamed() {
        let (_, _, steps) = run(&[
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"refusal"},"usage":{"output_tokens":3}}"#,
        ]);
        assert_eq!(steps[1], Step::Continue, "the partial is the answer");
    }

    #[test]
    fn the_request_borrows_a_pictures_bytes_rather_than_copying_them() {
        // An image block's `data` must point into the session's single shared
        // encoding rather than a copy (docs/architecture/memory.md).
        let url = zeroth_model::types::AttachmentUrl::from("data:image/png;base64,AAAA");
        let history = [ChatMessage::with_parts(
            "user",
            vec![ContentPart::text("look"), ContentPart::image(url.clone())],
        )];
        let (_, turns) = conversation(&history);
        let Segment::Image {
            source: ImageSource::Base64 { data, media_type },
            ..
        } = &turns[0].content[1]
        else {
            panic!("an image block: {:?}", turns[0].content);
        };
        let payload = &url.inline_str().unwrap()["data:image/png;base64,".len()..];
        let data = data.as_str().expect("inline str");
        assert!(
            std::ptr::eq(data.as_ptr(), payload.as_ptr()) && data.len() == payload.len(),
            "the block points into the shared encoding"
        );
        assert_eq!(*media_type, "image/png");
    }
}
