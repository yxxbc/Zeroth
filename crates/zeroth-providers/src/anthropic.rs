//! Anthropic's **Messages** API as a wire format — the one both the pasted
//! `ANTHROPIC_API_KEY` and the Claude Pro/Max sign-in speak. See
//! `docs/providers/claude.md`.
//!
//! Everything here is a **translation**, in both directions, between that
//! format and the Chat Completions currency the rest of the crate already
//! uses ([`ChatMessage`] in, [`Delta`] / `StreamOutcome` out) — the same
//! contract [`super::responses`] keeps for OpenAI's Responses API. Nothing
//! above [`crate::wire`] knows which provider answered.
//!
//! Three asymmetries shape the translation:
//!
//! - **Blocks, not strings.** A message's content is an array of typed
//!   blocks (`text`, `image`, `tool_use`, `tool_result`, `thinking`, …), and
//!   some of them may only sit in a particular role.
//! - **No system role.** The caller's system messages are hoisted to the
//!   top-level `system` array.
//! - **No tool role.** A result is a `tool_result` block of a *user*
//!   message, so a round's parallel results merge into one message.
//!
//! Pure and unit-tested. The HTTP lives in [`super::openai`], which drives
//! both the SSE stream and this module's [`MessageAccumulator`].

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::reasoning::ThinkingMode;
use super::{CacheControl, ChatMessage, ContentPart, MessageContent};
use crate::config::ModelConfig;
use crate::openai::Delta;
use crate::wire::{AnthropicThinkingBlock, ProviderReasoning, ReasoningReplay, ToolCallSpec};
use zeroth_model::events::{TokenUsage, ToolCallFragment};
use zeroth_model::tools::ToolCallRequest;

/// The `max_tokens` every request carries: mandatory here, not a
/// convention — the API answers 400 without one. It sits under the smallest
/// output cap among the current models (Haiku 4.5 allows 64K; the
/// Opus/Sonnet families 128K) while leaving room for the long file writes an
/// agentic turn makes.
pub const MAX_TOKENS: u64 = 32_000;

/// The `budget_tokens` sent for a model that thinks without effort levels.
/// It must stay **below** `max_tokens` (the API refuses equality) and at
/// least 1024 (it refuses less).
pub const THINKING_BUDGET: u64 = 10_000;

// ---------------------------------------------------------------------------
// The request body
// ---------------------------------------------------------------------------

/// Build the streamed request for `messages` as a JSON tree — the tests'
/// view of the request. The wire streams a [`RequestSource`] instead, which
/// serializes the same thing without copying the conversation.
#[must_use]
pub fn build_payload(cfg: &ModelConfig, tools: &[Value], messages: &[ChatMessage]) -> Value {
    serde_json::to_value(request(cfg, tools, messages)).unwrap_or(Value::Null)
}

/// The request as it is serialized: the optional `system` array, the
/// `messages` array, and every other field flattened in beside them.
#[derive(serde::Serialize)]
struct Request<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    system: Vec<Block<'a>>,
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
    messages: Vec<Message<'a>>,
}

/// The fixed fields plus the translated conversation.
fn request<'a>(cfg: &ModelConfig, tools: &[Value], messages: &'a [ChatMessage]) -> Request<'a> {
    let (mut system, mut messages) = blocks_of(messages);
    apply_cache_breakpoints(&mut system, &mut messages);
    let mut fields = serde_json::Map::new();
    fields.insert("model".to_string(), json!(cfg.model));
    fields.insert("max_tokens".to_string(), json!(MAX_TOKENS));
    fields.insert("stream".to_string(), json!(true));
    if !tools.is_empty() {
        fields.insert("tools".to_string(), json!(anthropic_tools(tools)));
    }
    if let Some(mode) = cfg.thinking {
        fields.insert("thinking".to_string(), thinking_body(mode));
        // The effort ladder belongs to `output_config`, a sibling parameter:
        // a level inside the thinking object is an unknown-field 400.
        if let Some(effort) = super::reasoning::effort_label(mode) {
            fields.insert("output_config".to_string(), json!({ "effort": effort }));
        }
    }
    // Sampling parameters are gone from the current models — sending one is a
    // 400 that blames the request, not the field — so `temperature` is
    // deliberately never copied.
    for (key, value) in &cfg.extra_body {
        fields.insert(key.clone(), value.clone());
    }
    cfg.drop_refused(&mut fields);
    Request {
        system,
        fields,
        messages,
    }
}

/// The request as owned data the serializer thread writes from
/// ([`super::body::BodySource`]).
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
        super::body::write_json_streaming(out, &request(&self.cfg, &self.tools, &self.messages))
    }
}

/// The request's `thinking` object for a mode.
///
/// Which spelling a model takes is a property of the model:
///
/// - **adaptive** (`{"type": "adaptive"}`) on every current model, where the
///   depth lives in `output_config.effort` instead of a token budget;
/// - **budgeted** (`{"type": "enabled", "budget_tokens": N}`) on the older
///   models, which know no effort parameter at all.
///
/// [`ThinkingMode`] already distinguishes them: `On` is only ever produced
/// for a reasoner whose record listed no effort levels, which on this
/// provider *is* the budgeted family, so it takes the budget form and
/// `Effort` the adaptive one.
///
/// `display` is opt-in: the newer models default it to `omitted`, which
/// streams thinking blocks with empty text — an empty live `● Thinking…`
/// cell is worse than none (`docs/ui/thinking-stream.md`).
#[must_use]
pub fn thinking_body(mode: ThinkingMode) -> Value {
    match mode {
        ThinkingMode::Off => json!({ "type": "disabled" }),
        ThinkingMode::On => json!({ "type": "enabled", "budget_tokens": THINKING_BUDGET }),
        ThinkingMode::Effort(_) => json!({ "type": "adaptive", "display": "summarized" }),
    }
}

/// The translated conversation as JSON trees — the tests' view.
#[must_use]
pub fn build_messages(messages: &[ChatMessage]) -> (Vec<Value>, Vec<Value>) {
    let (system, messages) = blocks_of(messages);
    let to_tree = |blocks: &[Block<'_>]| {
        blocks
            .iter()
            .map(|block| serde_json::to_value(block).unwrap_or(Value::Null))
            .collect()
    };
    let system = to_tree(&system);
    let messages = messages
        .iter()
        .map(|message| json!({ "role": message.role, "content": to_tree(&message.content) }))
        .collect();
    (system, messages)
}

/// One content block. The variant and field names **are** the wire
/// (`serde` derives them), and `cache_control` is the single mutable slot a
/// breakpoint goes into.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block<'a> {
    Text {
        text: Cow<'a, str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    Image {
        source: Source<'a>,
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
    /// 回传给模型的思考块；工具轮必须原样带上签名。
    Thinking {
        thinking: Cow<'a, str>,
        signature: Cow<'a, str>,
    },
    /// 回放的 redacted_thinking 块。
    RedactedThinking { data: Cow<'a, str> },
}

impl Block<'_> {
    /// The marker slot, or `None` for a thinking block — those cannot carry
    /// one, and marking them is a 400.
    fn marker(&mut self) -> Option<&mut Option<CacheControl>> {
        match self {
            Self::Text { cache_control, .. }
            | Self::Image { cache_control, .. }
            | Self::ToolUse { cache_control, .. }
            | Self::ToolResult { cache_control, .. } => Some(cache_control),
            Self::Thinking { .. } | Self::RedactedThinking { .. } => None,
        }
    }

    fn mark(&mut self) {
        if let Some(slot) = self.marker() {
            *slot = Some(CacheControl::EPHEMERAL);
        }
    }

    const fn markable(&self) -> bool {
        !matches!(self, Self::Thinking { .. } | Self::RedactedThinking { .. })
    }
}

/// An `image` block's `source`: a `data:` URL split into media type and
/// payload (both slices of the shared encoding), or a plain http(s) URL.
enum Base64Data<'a> {
    Str(&'a str),
    Attachment(zeroth_model::types::AttachmentBase64<'a>),
}

impl Base64Data<'_> {
    #[cfg(test)]
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            Self::Attachment(_) => None,
        }
    }
}

impl std::fmt::Debug for Base64Data<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Str(s) => f.debug_tuple("Str").field(s).finish(),
            Self::Attachment(att) => f.debug_tuple("Attachment").field(&att.0).finish(),
        }
    }
}

impl serde::Serialize for Base64Data<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Str(s) => serializer.serialize_str(s),
            Self::Attachment(att) => att.serialize(serializer),
        }
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Source<'a> {
    Base64 {
        media_type: &'a str,
        data: Base64Data<'a>,
    },
    Url {
        url: &'a str,
    },
}

/// One `messages` entry.
#[derive(Debug, serde::Serialize)]
struct Message<'a> {
    role: &'static str,
    content: Vec<Block<'a>>,
}

/// A message list under construction: the system array, and the
/// role-run-merged `messages` array.
#[derive(Default)]
struct Wire<'a> {
    system: Vec<Block<'a>>,
    messages: Vec<Message<'a>>,
}

impl<'a> Wire<'a> {
    /// Append a block, folding it into the previous message when the role
    /// repeats. That fold is what keeps a parallel batch's `tool_result`s in
    /// a single user message, as the API and the model both expect.
    fn push(&mut self, role: &'static str, block: Block<'a>) {
        if let Some(last) = self.messages.last_mut()
            && last.role == role
        {
            last.content.push(block);
            return;
        }
        self.messages.push(Message {
            role,
            content: vec![block],
        });
    }

    fn absorb(&mut self, message: &'a ChatMessage) {
        match message.role.as_str() {
            "system" | "developer" => self.hoist(&message.content),
            "tool" => self.push("user", tool_result_block(message)),
            "assistant" => self.assistant(message),
            _ => self.user(&message.content),
        }
    }

    /// A system message's text becomes its own top-level block. An empty one
    /// contributes nothing: a blank text block is a 400.
    fn hoist(&mut self, content: &'a MessageContent) {
        if let Some(text) = non_blank(text_of(content)) {
            self.system.push(Block::Text {
                text,
                cache_control: None,
            });
        }
    }

    fn assistant(&mut self, message: &'a ChatMessage) {
        // 工具轮的思考块必须排在最前面，带签名一一回放。
        if let Some(ProviderReasoning {
            replay: ReasoningReplay::AnthropicBlocks(blocks),
            ..
        }) = &message.provider_reasoning
        {
            for block in blocks.iter() {
                self.push("assistant", replayed(block));
            }
        }
        if let Some(text) = non_blank(text_of(&message.content)) {
            self.push(
                "assistant",
                Block::Text {
                    text,
                    cache_control: None,
                },
            );
        }
        for call in &message.tool_calls {
            self.push("assistant", tool_use_block(call));
        }
    }

    fn user(&mut self, content: &'a MessageContent) {
        for block in user_blocks(content) {
            self.push("user", block);
        }
    }
}

/// A replayed thinking block, borrowed from the stored replay.
fn replayed(block: &AnthropicThinkingBlock) -> Block<'_> {
    match block {
        AnthropicThinkingBlock::Thinking {
            thinking,
            signature,
        } => Block::Thinking {
            thinking: Cow::Borrowed(thinking),
            signature: Cow::Borrowed(signature),
        },
        AnthropicThinkingBlock::Redacted { data } => Block::RedactedThinking {
            data: Cow::Borrowed(data),
        },
    }
}

/// A `tool` message as its `tool_result` block, keyed to the call.
fn tool_result_block(message: &ChatMessage) -> Block<'_> {
    Block::ToolResult {
        tool_use_id: message.tool_call_id.as_deref().unwrap_or(""),
        content: text_of(&message.content),
        cache_control: None,
    }
}

/// An assistant `tool_use` block. The crate carries `arguments` as a JSON
/// string; here it must be an object, so one that doesn't parse (a call the
/// model truncated) degrades to `{}` rather than failing the request.
fn tool_use_block(call: &ToolCallSpec) -> Block<'_> {
    let input = serde_json::from_str::<Value>(&call.function.arguments)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    Block::ToolUse {
        id: &call.id,
        name: &call.function.name,
        input,
        cache_control: None,
    }
}

/// Split `messages` into the top-level system blocks and the translated
/// messages array.
fn blocks_of(messages: &[ChatMessage]) -> (Vec<Block<'_>>, Vec<Message<'_>>) {
    let mut wire = Wire::default();
    for message in messages {
        wire.absorb(message);
    }
    (wire.system, wire.messages)
}

/// A user-side message's blocks: its text (split per part), and an `image`
/// block per usable image URL. Unusable parts are dropped rather than 400ing
/// the turn.
fn user_blocks(content: &MessageContent) -> Vec<Block<'_>> {
    match content {
        MessageContent::Text(text) => one_text(text).into_iter().collect(),
        MessageContent::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text { text, .. } => one_text(text),
                ContentPart::ImageUrl { image_url } => {
                    image_source_attachment(&image_url.url).map(|source| Block::Image {
                        source,
                        cache_control: None,
                    })
                }
            })
            .collect(),
    }
}

/// One non-blank text block.
fn one_text(text: &str) -> Option<Block<'_>> {
    non_blank(Cow::Borrowed(text)).map(|text| Block::Text {
        text,
        cache_control: None,
    })
}

/// One `image` content block for a URL as a JSON tree — the tests' view of
/// `image_source` — or `None` for a value this API cannot represent.
#[must_use]
pub fn image_block(url: &str) -> Option<Value> {
    let block = Block::Image {
        source: image_source(url)?,
        cache_control: None,
    };
    Some(serde_json::to_value(block).unwrap_or(Value::Null))
}

/// The `source` for an image URL: a `data:` URL becomes `base64` with the
/// media type and payload split apart (both borrow from the URL), and an
/// http(s) URL becomes `url`. Anything else — a relative path, a malformed
/// data URL — yields `None`.
fn image_source_attachment(url: &zeroth_model::types::AttachmentUrl) -> Option<Source<'_>> {
    if let Some((mime, _, _)) = url.file_parts() {
        return Some(Source::Base64 {
            media_type: mime,
            data: Base64Data::Attachment(zeroth_model::types::AttachmentBase64(url)),
        });
    }
    image_source(url.inline_str()?)
}

fn image_source(url: &str) -> Option<Source<'_>> {
    if let Some(rest) = url.strip_prefix("data:") {
        let (media_type, data) = rest.split_once(";base64,")?;
        return (!media_type.is_empty() && !data.is_empty()).then_some(Source::Base64 {
            media_type,
            data: Base64Data::Str(data),
        });
    }
    (url.starts_with("https://") || url.starts_with("http://")).then_some(Source::Url { url })
}

/// A message's text with any image parts dropped: borrowed for a string
/// content, joined (and owned) for parts.
fn text_of(content: &MessageContent) -> Cow<'_, str> {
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

/// `Some(text)` when it holds more than whitespace.
fn non_blank(text: Cow<'_, str>) -> Option<Cow<'_, str>> {
    (!text.trim().is_empty()).then_some(text)
}

/// Chat Completions tool specs, flattened into the Messages shape: the
/// `function` fields are lifted to the top level, `parameters` is renamed
/// `input_schema`, and the `type: "function"` wrapper disappears.
#[must_use]
pub fn anthropic_tools(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|spec| {
            let function = spec.get("function")?;
            let schema = function
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            let mut out = json!({
                "name": function.get("name")?.clone(),
                "input_schema": schema,
            });
            if let Some(description) = function.get("description") {
                out["description"] = description.clone();
            }
            Some(out)
        })
        .collect()
}

/// Mark up to three `cache_control` breakpoints — this API caches only what
/// a marker ends, so the placement is the whole feature:
///
/// 1. the last system block, the stable prefix every request shares;
/// 2. the last block of the newest message, the frontier that walks forward
///    with the conversation;
/// 3. the last block of the newest **user** message before that frontier,
///    so the provider's bounded lookback still finds the previous write when
///    a round lands many blocks between requests.
///
/// No model-id sniff is needed: on Anthropic's own API caching is always
/// explicit.
fn apply_cache_breakpoints(system: &mut [Block<'_>], messages: &mut [Message<'_>]) {
    if let Some(last) = system.last_mut() {
        last.mark();
    }
    let Some(frontier) = messages.len().checked_sub(1) else {
        return;
    };
    let previous = messages[..frontier]
        .iter()
        .rposition(|message| message.role == "user");
    for index in previous.into_iter().chain([frontier]) {
        if let Some(block) = messages[index]
            .content
            .iter_mut()
            .rev()
            .find(|block| block.markable())
        {
            block.mark();
        }
    }
}

// ---------------------------------------------------------------------------
// The event stream
// ---------------------------------------------------------------------------

/// What one frame did to the round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Text to surface (reply and/or thinking, split apart).
    Delta(Delta),
    /// Nothing this caller needs (a `ping`, a signature, a block boundary).
    Continue,
    /// The stream finished cleanly.
    Done,
    /// The server failed the response in-band.
    Failed(String),
}

/// Folds a Messages SSE stream into the crate's stream currency. Unlike the
/// Responses API's pure frame parser this is a **fold**: a `tool_use` block
/// opens with its id and name, receives its arguments as partial JSON
/// strings, and closes later — and several such blocks can be open at once,
/// so they are keyed by content-block index.
#[derive(Debug, Default)]
pub struct MessageAccumulator {
    open: BTreeMap<u64, PartialToolUse>,
    calls: Vec<ToolCallRequest>,
    stop_reason: Option<String>,
    usage: Option<TokenUsage>,
    saw_text: bool,
    thinking: Vec<AnthropicThinkingBlock>,
    open_thinking: BTreeMap<u64, PartialThinking>,
}

#[derive(Debug, Default)]
struct PartialToolUse {
    id: String,
    name: String,
    arguments: String,
}

/// A thinking block being assembled. A redacted block carries its opaque
/// `data` instead of text.
#[derive(Debug, Default)]
struct PartialThinking {
    text: String,
    signature: String,
    redacted: Option<String>,
}

impl MessageAccumulator {
    /// Fold one `data:` payload in.
    #[must_use]
    pub fn on_frame(&mut self, data: &str) -> Step {
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return Step::Continue;
        };
        match value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "message_start" => {
                self.merge_usage(value.get("message").and_then(|m| m.get("usage")));
                Step::Continue
            }
            "content_block_start" => self.start_block(&value),
            "content_block_delta" => self.delta(&value),
            "content_block_stop" => {
                self.close_block(index_of(&value));
                Step::Continue
            }
            "message_delta" => self.finish_message(&value),
            "message_stop" => Step::Done,
            "error" => Step::Failed(failure_message(&value, data)),
            // `ping`, plus anything a later API version adds.
            _ => Step::Continue,
        }
    }

    /// A content block opened.
    fn start_block(&mut self, value: &Value) -> Step {
        let Some(block) = value.get("content_block") else {
            return Step::Continue;
        };
        let index = index_of(value);
        match block.get("type").and_then(Value::as_str) {
            Some("thinking") => {
                let text = string_at(block, "thinking");
                let thinking = PartialThinking {
                    text: text.clone(),
                    signature: string_at(block, "signature"),
                    redacted: None,
                };
                self.open_thinking.insert(index, thinking);
                return if text.is_empty() {
                    Step::Continue
                } else {
                    Step::Delta(Delta {
                        reasoning: text,
                        ..Delta::default()
                    })
                };
            }
            Some("redacted_thinking") => {
                self.open_thinking.insert(
                    index,
                    PartialThinking {
                        redacted: Some(string_at(block, "data")),
                        ..PartialThinking::default()
                    },
                );
                return Step::Continue;
            }
            Some("tool_use") => {}
            _ => return Step::Continue,
        }
        let name = string_at(block, "name");
        self.open.insert(
            index,
            PartialToolUse {
                id: string_at(block, "id"),
                name: name.clone(),
                arguments: String::new(),
            },
        );
        Step::Delta(Delta {
            tool_calls: vec![ToolCallFragment {
                index: slot_of(value),
                name,
                arguments: String::new(),
            }],
            ..Delta::default()
        })
    }

    /// A delta landed on an open block.
    fn delta(&mut self, value: &Value) -> Step {
        let Some(delta) = value.get("delta") else {
            return Step::Continue;
        };
        let index = index_of(value);
        match delta
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "text_delta" => {
                let chunk = string_at(delta, "text");
                if chunk.is_empty() {
                    return Step::Continue;
                }
                self.saw_text = true;
                Step::Delta(Delta {
                    response: chunk,
                    ..Delta::default()
                })
            }
            "thinking_delta" => {
                let chunk = string_at(delta, "thinking");
                if chunk.is_empty() {
                    return Step::Continue;
                }
                if let Some(open) = self.open_thinking.get_mut(&index) {
                    open.text.push_str(&chunk);
                }
                Step::Delta(Delta {
                    reasoning: chunk,
                    ..Delta::default()
                })
            }
            "signature_delta" => {
                // The signature verifies the block's integrity and replaces
                // whatever the start carried.
                if let Some(open) = self.open_thinking.get_mut(&index) {
                    open.signature = string_at(delta, "signature");
                }
                Step::Continue
            }
            "input_json_delta" => {
                let fragment = string_at(delta, "partial_json");
                if fragment.is_empty() {
                    return Step::Continue;
                }
                if let Some(open) = self.open.get_mut(&index) {
                    open.arguments.push_str(&fragment);
                }
                // Counted as it arrives (`docs/ui/status-indicator.md`), under
                // its block's slot so a `write` previews while it streams
                // (`docs/ui/write-streaming.md`).
                Step::Delta(Delta {
                    tool_calls: vec![ToolCallFragment {
                        index: slot_of(value),
                        name: String::new(),
                        arguments: fragment,
                    }],
                    ..Delta::default()
                })
            }
            _ => Step::Continue,
        }
    }

    /// A block closed: a thinking block is kept for replay, a `tool_use`
    /// becomes a finished call (an empty accumulation is `{}`, the only
    /// spelling every provider reads back).
    fn close_block(&mut self, index: u64) {
        if let Some(thinking) = self.open_thinking.remove(&index) {
            let kept = match thinking.redacted {
                Some(data) if !data.is_empty() => Some(AnthropicThinkingBlock::Redacted { data }),
                Some(_) => None,
                None if !thinking.text.is_empty() => Some(AnthropicThinkingBlock::Thinking {
                    thinking: thinking.text,
                    signature: thinking.signature,
                }),
                None => None,
            };
            if let Some(kept) = kept {
                self.thinking.push(kept);
            }
        }
        let Some(open) = self.open.remove(&index) else {
            return;
        };
        let arguments = if open.arguments.trim().is_empty() {
            "{}".to_string()
        } else {
            open.arguments
        };
        self.calls.push(ToolCallRequest {
            id: open.id,
            name: open.name,
            arguments,
        });
    }

    /// The `message_delta` frame: usage, the stop reason, and a refusal that
    /// streamed no text — which would otherwise end the turn on a blank
    /// bubble with no reason.
    fn finish_message(&mut self, value: &Value) -> Step {
        self.merge_usage(value.get("usage"));
        let reason = value
            .get("delta")
            .and_then(|delta| delta.get("stop_reason"))
            .and_then(Value::as_str);
        let Some(reason) = reason else {
            return Step::Continue;
        };
        self.stop_reason = Some(reason.to_string());
        if reason == "refusal" && !self.saw_text {
            return Step::Failed(refusal_notice(value.get("delta")));
        }
        Step::Continue
    }

    /// Merge one frame's `usage` object in.
    ///
    /// The counters arrive twice — whole on `message_start`, repeated
    /// cumulatively on `message_delta` — and every one is monotonic: a later
    /// frame can only report more, and a frame omitting a counter leaves the
    /// earlier value standing.
    ///
    /// Anthropic's `input_tokens` is the *uncached remainder*; the crate's
    /// [`TokenUsage::input`] is the whole prompt, so both cache figures are
    /// added back. Keeping each counter's maximum is what stops a delta that
    /// names the remainder **without** the cache keys (an older documented
    /// shape, or a shim's abbreviation) from reading as "the cache is gone"
    /// and shrinking `input` on the receipt and the gauge.
    fn merge_usage(&mut self, usage: Option<&Value>) {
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
            let whole = remainder
                .saturating_add(merged.cached)
                .saturating_add(merged.cache_write);
            merged.input = merged.input.max(whole);
        }
        if let Some(output) = count("output_tokens") {
            merged.output = merged.output.max(output);
        }
    }

    /// 已闭合、可用于请求回放的 thinking 块。
    #[must_use]
    pub fn thinking_blocks(&self) -> &[AnthropicThinkingBlock] {
        &self.thinking
    }

    /// What the round produced: its calls, the crate's `finish_reason`
    /// spelling, and the provider's usage.
    #[must_use]
    pub fn finish(self) -> (Vec<ToolCallRequest>, Option<String>, Option<TokenUsage>) {
        let reason = self.stop_reason.map(|reason| {
            if reason == "tool_use" {
                "tool_calls".to_string()
            } else {
                reason
            }
        });
        (self.calls, reason, self.usage)
    }
}

/// A string field of `value`, or `""` when absent or not a string.
fn string_at(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The content-block index a frame names; a frame that lost it folds into
/// block 0 rather than being dropped (it is always present in practice).
fn index_of(value: &Value) -> u64 {
    value.get("index").and_then(Value::as_u64).unwrap_or(0)
}

/// [`index_of`] as the slot a streamed tool-call piece names: an index past
/// `usize` is no block this client could have opened, so it saturates rather
/// than wrapping onto a live one.
fn slot_of(value: &Value) -> usize {
    usize::try_from(index_of(value)).unwrap_or(usize::MAX)
}

/// The sentence for a refusal: the server's explanation when it sent one,
/// else the quoted category (an open set, so it is never mapped).
fn refusal_notice(delta: Option<&Value>) -> String {
    let details = delta.and_then(|delta| delta.get("stop_details"));
    let field = |key: &str| {
        details
            .and_then(|details| details.get(key))
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
    };
    let category = field("category");
    let explanation = field("explanation");
    match (category, explanation) {
        (_, Some(explanation)) => format!("the model declined this request: {explanation}"),
        (Some(category), None) => format!("the model declined this request ({category})"),
        (None, None) => "the model declined this request".to_string(),
    }
}

/// The message out of an in-band `error` frame, however deeply nested; the
/// whole payload stands in rather than an empty reason.
fn failure_message(value: &Value, data: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AuthScheme;
    use crate::reasoning::ReasoningEffort;
    use crate::wire::{ImageUrl, ToolCallSpec};

    /// One streamed tool-call piece under content block `index`.
    fn piece(index: usize, name: &str, arguments: &str) -> ToolCallFragment {
        ToolCallFragment {
            index,
            name: name.to_string(),
            arguments: arguments.to_string(),
        }
    }

    fn text(role: &str, body: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_string(),
            content: MessageContent::Text(body.to_string()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: None,
        }
    }

    fn tool_result(id: &str, body: &str) -> ChatMessage {
        ChatMessage {
            role: "tool".to_string(),
            content: MessageContent::Text(body.to_string()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: Some(id.to_string()),
        }
    }

    fn cfg() -> ModelConfig {
        let mut cfg = ModelConfig::fallback();
        cfg.model = "claude-opus-5".to_string();
        cfg.api_base = "https://api.anthropic.com/v1".to_string();
        cfg.wire_api = crate::config::WireApi::Anthropic;
        cfg
    }

    // --- 请求体 -----------------------------------------------------------

    #[test]
    fn a_payload_carries_the_required_fields() {
        // `max_tokens` is mandatory here rather than conventional: without it
        // the API answers 400 rather than defaulting.
        let payload = build_payload(&cfg(), &[], &[text("user", "hi")]);
        assert_eq!(payload["model"], "claude-opus-5");
        assert_eq!(payload["max_tokens"], MAX_TOKENS);
        assert_eq!(payload["stream"], true);
        assert_eq!(payload["messages"][0]["role"], "user");
        assert_eq!(payload["messages"][0]["content"][0]["type"], "text");
        assert_eq!(payload["messages"][0]["content"][0]["text"], "hi");
    }

    #[test]
    fn a_provider_drops_the_fields_its_server_refuses_here_too() {
        // `drop_params` is the provider's, whatever its wire
        // (docs/providers/user-providers.md) — a proxy in front of the
        // Messages API may refuse a field like any chat shim.
        let mut cfg = cfg();
        cfg.extra_body
            .insert("metadata".to_string(), json!({"user_id": "u"}));
        cfg.drop_params = vec!["metadata".to_string()];
        let tools = zeroth_tools::tool_specs();
        let payload = build_payload(&cfg, &tools, &[text("user", "hi")]);
        assert!(payload.get("metadata").is_none(), "{payload}");
        assert!(payload.get("tools").is_some(), "only the named field goes");
    }

    #[test]
    fn a_payload_never_sends_temperature() {
        // Sampling parameters were removed from the current models, where
        // sending one is a 400 that blames the request, not the field.
        let mut cfg = cfg();
        cfg.temperature = Some(0.7);
        let payload = build_payload(&cfg, &[], &[text("user", "hi")]);
        assert!(payload.get("temperature").is_none());
        assert!(payload.get("top_p").is_none());
    }

    #[test]
    fn the_system_prompt_is_hoisted_out_of_the_messages() {
        // There is no `system` role in this API's `messages` array.
        let messages = [text("system", "be helpful"), text("user", "hi")];
        let payload = build_payload(&cfg(), &[], &messages);
        assert_eq!(payload["system"][0]["text"], "be helpful");
        assert_eq!(payload["messages"].as_array().unwrap().len(), 1);
        assert_eq!(payload["messages"][0]["role"], "user");
    }

    #[test]
    fn no_client_identity_is_ever_injected_into_the_system_prompt() {
        // The subscription endpoint mandates an identity line;
        // this app does not sign in to that endpoint and must not claim to
        // be that client. What goes on the wire is the user's own prompt.
        // See `docs/providers/claude.md`.
        let mut sub = cfg();
        sub.auth = AuthScheme::ApiKey;
        let messages = [text("system", "be helpful"), text("user", "hi")];
        for cfg in [&sub, &cfg()] {
            let payload = build_payload(cfg, &[], &messages);
            assert_eq!(payload["system"].as_array().unwrap().len(), 1);
            assert_eq!(payload["system"][0]["text"], "be helpful");
            assert!(
                !payload.to_string().contains("official CLI"),
                "no identity claim rides the request"
            );
        }
    }

    #[test]
    fn an_empty_system_prompt_sends_no_system_field() {
        // An empty array is not the same as an absent one, and one empty text
        // block is a 400.
        let payload = build_payload(&cfg(), &[], &[text("user", "hi")]);
        assert!(payload.get("system").is_none());
    }

    #[test]
    fn a_tool_result_becomes_a_tool_result_block_in_a_user_message() {
        // There is no `tool` role: the result is a content block of a *user*
        // message, keyed to the call by `tool_use_id`.
        let (_, messages) = build_messages(&[tool_result("toolu_1", "42")]);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"][0]["type"], "tool_result");
        assert_eq!(messages[0]["content"][0]["tool_use_id"], "toolu_1");
        assert_eq!(messages[0]["content"][0]["content"], "42");
    }

    #[test]
    fn a_parallel_batchs_results_ride_one_user_message() {
        // Splitting them across messages silently teaches the model to stop
        // calling tools in parallel — the whole reason consecutive same-role
        // messages merge.
        let batch = [
            tool_result("toolu_1", "one"),
            tool_result("toolu_2", "two"),
            tool_result("toolu_3", "three"),
        ];
        let (_, messages) = build_messages(&batch);
        assert_eq!(messages.len(), 1, "one message, three blocks");
        let blocks = messages[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[2]["tool_use_id"], "toolu_3");
    }

    #[test]
    fn consecutive_user_messages_merge_into_one() {
        let (_, messages) = build_messages(&[text("user", "a"), text("user", "b")]);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn an_assistant_tool_call_becomes_a_tool_use_block_with_an_object_input() {
        // `arguments` is a JSON *string* in the crate's currency and must
        // arrive here as an object.
        let message = ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::Text("let me look".to_string()),
            tool_calls: vec![ToolCallSpec::function(
                "toolu_1",
                "read",
                r#"{"path":"/tmp/x"}"#,
            )],
            provider_reasoning: None,
            tool_call_id: None,
        };
        let (_, messages) = build_messages(&[message]);
        assert_eq!(messages.len(), 1);
        let blocks = messages[0]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "let me look");
        assert_eq!(blocks[1]["type"], "tool_use");
        assert_eq!(blocks[1]["id"], "toolu_1");
        assert_eq!(blocks[1]["name"], "read");
        assert_eq!(blocks[1]["input"]["path"], "/tmp/x");
        assert!(blocks[1]["input"].is_object(), "an object, not a string");
    }

    #[test]
    fn a_tool_call_whose_arguments_do_not_parse_degrades_to_an_empty_object() {
        // A call the model truncated must not fail the whole request.
        let message = ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::Text(String::new()),
            tool_calls: vec![ToolCallSpec::function("toolu_1", "read", "{\"path\":")],
            provider_reasoning: None,
            tool_call_id: None,
        };
        let (_, messages) = build_messages(&[message]);
        assert_eq!(messages[0]["content"][0]["input"], json!({}));
    }

    #[test]
    fn an_assistant_message_with_no_content_at_all_is_dropped() {
        // An empty `content` array is a 400.
        let message = ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::Text("   ".to_string()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: None,
        };
        let (_, messages) = build_messages(&[message]);
        assert!(messages.is_empty());
    }

    #[test]
    fn a_whole_agentic_round_translates_to_the_shape_the_api_documents() {
        // The pieces are covered above; this pins how they *compose*, which
        // is where an ordering or merging slip would actually land.
        let assistant = ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::Text("Checking both.".to_string()),
            tool_calls: vec![
                ToolCallSpec::function("toolu_1", "read", r#"{"path":"a.rs"}"#),
                ToolCallSpec::function("toolu_2", "read", r#"{"path":"b.rs"}"#),
            ],
            provider_reasoning: None,
            tool_call_id: None,
        };
        let round = [
            text("system", "You are Zeroth."),
            text("user", "read both files"),
            assistant,
            tool_result("toolu_1", "fn a() {}"),
            tool_result("toolu_2", "fn b() {}"),
            text("user", "now summarise"),
        ];
        let payload = build_payload(&cfg(), &[], &round);

        assert_eq!(payload["system"][0]["text"], "You are Zeroth.");
        let wire = payload["messages"].as_array().unwrap();
        // user → assistant(text + 2 tool_use) → user(2 tool_result) → user,
        // with the two adjacent user messages at the end merged.
        assert_eq!(wire.len(), 3, "{}", payload["messages"]);

        assert_eq!(wire[0]["role"], "user");
        assert_eq!(wire[0]["content"][0]["text"], "read both files");

        assert_eq!(wire[1]["role"], "assistant");
        let said = wire[1]["content"].as_array().unwrap();
        assert_eq!(said.len(), 3, "the text it wrote, then the calls it made");
        assert_eq!(said[0]["type"], "text");
        assert_eq!(said[1]["type"], "tool_use");
        assert_eq!(said[1]["id"], "toolu_1");
        assert_eq!(said[2]["id"], "toolu_2");

        // Both results in ONE user message, contiguous, then the new turn's
        // own text folded onto the end of it.
        assert_eq!(wire[2]["role"], "user");
        let back = wire[2]["content"].as_array().unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back[0]["type"], "tool_result");
        assert_eq!(back[0]["tool_use_id"], "toolu_1");
        assert_eq!(back[1]["tool_use_id"], "toolu_2");
        assert_eq!(back[2]["type"], "text");
        assert_eq!(back[2]["text"], "now summarise");

        // And nothing anywhere claims to be a role this API doesn't have.
        for message in wire {
            let role = message["role"].as_str().unwrap();
            assert!(matches!(role, "user" | "assistant"), "role {role}");
        }
    }

    #[test]
    fn a_data_url_image_is_split_into_a_base64_source() {
        let block = image_block("data:image/png;base64,AAAA").expect("a base64 source");
        assert_eq!(block["type"], "image");
        assert_eq!(block["source"]["type"], "base64");
        assert_eq!(block["source"]["media_type"], "image/png");
        assert_eq!(block["source"]["data"], "AAAA");
    }

    #[test]
    fn an_http_image_url_becomes_a_url_source_and_anything_else_is_dropped() {
        let block = image_block("https://example.com/cat.png").expect("a url source");
        assert_eq!(block["source"]["type"], "url");
        assert_eq!(block["source"]["url"], "https://example.com/cat.png");
        // Dropping the part beats 400ing the whole turn over it.
        assert!(image_block("cat.png").is_none());
        assert!(image_block("data:image/png,notbase64").is_none());
        assert!(image_block("data:;base64,AAAA").is_none());
    }

    #[test]
    fn a_multimodal_user_message_carries_text_and_image_blocks() {
        let message = ChatMessage {
            role: "user".to_string(),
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
        let (_, messages) = build_messages(&[message]);
        let blocks = messages[0]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["source"]["media_type"], "image/jpeg");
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
        let tools = anthropic_tools(std::slice::from_ref(&spec));
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "bash");
        assert_eq!(tools[0]["description"], "run a command");
        assert_eq!(
            tools[0]["input_schema"]["properties"]["cmd"]["type"],
            "string"
        );
        assert!(tools[0].get("parameters").is_none());
        assert!(tools[0].get("type").is_none(), "no function wrapper here");
    }

    #[test]
    fn a_tool_spec_with_no_parameters_still_gets_an_object_schema() {
        let spec = json!({"type": "function", "function": {"name": "ping"}});
        let tools = anthropic_tools(&[spec]);
        assert_eq!(tools[0]["input_schema"]["type"], "object");
    }

    // --- thinking ---------------------------------------------------------

    #[test]
    fn an_effort_mode_sends_adaptive_thinking_with_the_level_in_output_config() {
        let mut cfg = cfg();
        cfg.thinking = Some(ThinkingMode::Effort(ReasoningEffort::XHigh));
        let payload = build_payload(&cfg, &[], &[text("user", "hi")]);
        assert_eq!(payload["thinking"]["type"], "adaptive");
        assert_eq!(payload["thinking"]["display"], "summarized");
        // The level is `output_config`'s — inside `thinking` it is a 400.
        assert_eq!(payload["output_config"]["effort"], "xhigh");
        assert!(payload["thinking"].get("effort").is_none());
        assert!(payload["thinking"].get("budget_tokens").is_none());
    }

    #[test]
    fn an_effort_less_reasoner_sends_the_budgeted_form() {
        // `On` is only ever produced for a model whose record listed no
        // effort levels, which on this provider is the budgeted family.
        let mut cfg = cfg();
        cfg.thinking = Some(ThinkingMode::On);
        let payload = build_payload(&cfg, &[], &[text("user", "hi")]);
        assert_eq!(payload["thinking"]["type"], "enabled");
        assert_eq!(payload["thinking"]["budget_tokens"], THINKING_BUDGET);
        assert!(payload.get("output_config").is_none());
    }

    #[test]
    fn thinking_off_disables_it_explicitly() {
        let mut cfg = cfg();
        cfg.thinking = Some(ThinkingMode::Off);
        let payload = build_payload(&cfg, &[], &[text("user", "hi")]);
        assert_eq!(payload["thinking"]["type"], "disabled");
        assert!(payload.get("output_config").is_none());
    }

    #[test]
    fn no_thinking_mode_sends_no_thinking_field() {
        let payload = build_payload(&cfg(), &[], &[text("user", "hi")]);
        assert!(payload.get("thinking").is_none());
    }

    #[test]
    fn the_thinking_budget_fits_inside_the_output_cap() {
        // The API refuses a budget that meets or exceeds `max_tokens`, and
        // one below 1024.
        const { assert!(THINKING_BUDGET < MAX_TOKENS) };
        const { assert!(THINKING_BUDGET >= 1024) };
    }

    // --- 提示缓存 ---------------------------------------------------------

    #[test]
    fn cache_breakpoints_mark_the_system_prefix_and_the_frontier() {
        let messages = [
            text("system", "persona"),
            text("user", "one"),
            text("assistant", "answer"),
            text("user", "two"),
        ];
        let payload = build_payload(&cfg(), &[], &messages);
        let ephemeral = json!({"type": "ephemeral"});
        assert_eq!(payload["system"][0]["cache_control"], ephemeral);
        let wire = payload["messages"].as_array().unwrap();
        assert_eq!(wire.len(), 3);
        // The frontier (the newest message) and the user message before it.
        assert_eq!(wire[2]["content"][0]["cache_control"], ephemeral);
        assert_eq!(wire[0]["content"][0]["cache_control"], ephemeral);
        // Never the one in between, so two breakpoints are never the same.
        assert!(wire[1]["content"][0].get("cache_control").is_none());
    }

    #[test]
    fn cache_breakpoints_stay_under_the_api_limit() {
        let messages = [
            text("system", "persona"),
            text("user", "one"),
            text("assistant", "a"),
            text("user", "two"),
            text("assistant", "b"),
            text("user", "three"),
        ];
        let payload = build_payload(&cfg(), &[], &messages);
        let count = payload.to_string().matches("cache_control").count();
        assert!(
            count <= crate::cache::MAX_BREAKPOINTS,
            "{count} breakpoints placed"
        );
        assert_eq!(count, 3, "system + frontier + the user before it");
    }

    #[test]
    fn whitespace_system_blocks_cannot_take_the_cache_breakpoint() {
        let messages = [
            text("system", "persona"),
            text("system", " \n\t "),
            text("developer", "   "),
            text("user", "hi"),
        ];
        let payload = build_payload(&cfg(), &[], &messages);
        assert_eq!(payload["system"].as_array().unwrap().len(), 1);
        assert_eq!(payload["system"][0]["text"], "persona");
        assert_eq!(
            payload["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );

        let blank = build_payload(&cfg(), &[], &[text("system", " \n "), text("user", "hi")]);
        assert!(blank.get("system").is_none());
    }

    #[test]
    fn merged_tool_batches_and_large_image_followups_keep_the_previous_frontier() {
        let mut messages = vec![text("system", "persona"), text("user", "run it")];
        for round in 0..32 {
            let calls: Vec<_> = (0..32)
                .map(|call| {
                    crate::wire::ToolCallSpec::function(format!("r{round}-c{call}"), "bash", "{}")
                })
                .collect();
            messages.push(ChatMessage::assistant_tool_calls("checking", calls.clone()));
            for call in calls {
                messages.push(ChatMessage::tool_result(
                    &call.id,
                    format!("result {}", call.id),
                ));
            }
            let payload = build_payload(&cfg(), &[], &messages);
            let wire = payload["messages"].as_array().unwrap();
            let frontier = wire.last().unwrap()["content"].as_array().unwrap();
            assert_eq!(
                frontier.len(),
                32,
                "a batch is merged into one user message"
            );
            let previous = wire[wire.len() - 3]["content"].as_array().unwrap();
            assert!(previous.last().unwrap().get("cache_control").is_some());
            assert!(frontier.last().unwrap().get("cache_control").is_some());
            assert_eq!(payload.to_string().matches("cache_control").count(), 3);
        }

        messages.push(text("assistant", "done"));
        messages.push(ChatMessage::with_parts(
            "user",
            (0..32)
                .map(|_| ContentPart::image("https://example.test/image.png"))
                .collect(),
        ));
        let payload = build_payload(&cfg(), &[], &messages);
        let wire = payload["messages"].as_array().unwrap();
        let previous = wire[wire.len() - 3]["content"].as_array().unwrap();
        assert!(previous.last().unwrap().get("cache_control").is_some());
        let frontier = wire.last().unwrap()["content"].as_array().unwrap();
        assert_eq!(frontier.last().unwrap()["type"], "image");
        assert!(frontier.last().unwrap().get("cache_control").is_some());
        assert_eq!(payload.to_string().matches("cache_control").count(), 3);
    }

    // --- 事件流 -----------------------------------------------------------

    fn fold(frames: &[&str]) -> (Vec<Delta>, MessageAccumulator, Vec<Step>) {
        let mut acc = MessageAccumulator::default();
        let mut deltas = Vec::new();
        let mut steps = Vec::new();
        for frame in frames {
            let step = acc.on_frame(frame);
            if let Step::Delta(delta) = &step {
                deltas.push(delta.clone());
            }
            steps.push(step);
        }
        (deltas, acc, steps)
    }

    #[test]
    fn text_deltas_become_response_text() {
        let (deltas, _, _) = fold(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}"#,
        ]);
        let joined: String = deltas.iter().map(|d| d.response.as_str()).collect();
        assert_eq!(joined, "Hello");
        assert!(deltas.iter().all(|d| d.reasoning.is_empty()));
    }

    #[test]
    fn thinking_deltas_become_reasoning_and_signatures_are_ignored() {
        let (deltas, _, steps) = fold(&[
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqQB"}}"#,
        ]);
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].reasoning, "hmm");
        assert_eq!(steps[1], Step::Continue, "a signature is not text");
    }

    #[test]
    fn a_tool_use_block_accumulates_partial_json_into_one_call() {
        // The name arrives whole on the block start; the arguments dribble in
        // as *partial JSON strings* and only make sense concatenated.
        let (deltas, acc, _) = fold(&[
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"get_weather","input":{}}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"location\":"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":" \"Paris\"}"}}"#,
            r#"{"type":"content_block_stop","index":1}"#,
        ]);
        let (calls, _, _) = acc.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "toolu_1");
        assert_eq!(calls[0].name, "get_weather");
        assert_eq!(calls[0].arguments, r#"{"location": "Paris"}"#);
        // Every piece names its content block, so the loop can tell which
        // call a piece belongs to (docs/ui/write-streaming.md): the name rides
        // the block's start, the partial JSON its deltas.
        let pieces: Vec<ToolCallFragment> =
            deltas.iter().flat_map(|d| d.tool_calls.clone()).collect();
        assert_eq!(
            pieces,
            [
                piece(1, "get_weather", ""),
                piece(1, "", r#"{"location":"#),
                piece(1, "", r#" "Paris"}"#),
            ]
        );
        assert!(deltas.iter().all(|d| d.response.is_empty()));
    }

    #[test]
    fn two_tool_use_blocks_are_kept_apart_by_their_index() {
        // A parallel batch interleaves its blocks, so a single "current call"
        // would splice one call's arguments into another's.
        let (deltas, acc, _) = fold(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"read","input":{}}}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"b","name":"bash","input":{}}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"cmd\":\"ls\"}"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"x\"}"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"content_block_stop","index":1}"#,
        ]);
        let slots: Vec<usize> = deltas
            .iter()
            .flat_map(|d| &d.tool_calls)
            .map(|piece| piece.index)
            .collect();
        assert_eq!(slots, [0, 1, 1, 0], "each piece names its own block");
        let (calls, _, _) = acc.finish();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "a");
        assert_eq!(calls[0].arguments, r#"{"path":"x"}"#);
        assert_eq!(calls[1].id, "b");
        assert_eq!(calls[1].arguments, r#"{"cmd":"ls"}"#);
    }

    #[test]
    fn a_parameterless_call_closes_with_an_empty_object() {
        // The empty string is not JSON any provider can read back.
        let (_, acc, _) = fold(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"ping","input":{}}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
        ]);
        let (calls, _, _) = acc.finish();
        assert_eq!(calls[0].arguments, "{}");
    }

    #[test]
    fn a_text_block_stop_closes_no_call() {
        let (_, acc, _) = fold(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
        ]);
        let (calls, _, _) = acc.finish();
        assert!(calls.is_empty());
    }

    #[test]
    fn the_usage_sums_the_uncached_remainder_with_both_cache_figures() {
        // Anthropic reports `input_tokens` as what was NOT served from or
        // written to cache; the crate's `input` means the whole prompt.
        let (_, acc, _) = fold(&[
            r#"{"type":"message_start","message":{"usage":{"input_tokens":25,"cache_creation_input_tokens":100,"cache_read_input_tokens":900,"output_tokens":1}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":42}}"#,
        ]);
        let (_, reason, usage) = acc.finish();
        let usage = usage.expect("a usage frame landed");
        assert_eq!(usage.input, 1025);
        assert_eq!(usage.cached, 900);
        assert_eq!(usage.cache_write, 100);
        // The output count is cumulative — the later frame wins.
        assert_eq!(usage.output, 42);
        assert_eq!(reason.as_deref(), Some("end_turn"));
    }

    #[test]
    fn a_delta_that_repeats_the_input_side_without_the_cache_keys_keeps_them() {
        // The real wire repeats all four counters on `message_delta`
        // (verified live: `{"input_tokens":10,"cache_creation_input_tokens":7998,
        // "cache_read_input_tokens":0,"output_tokens":5}`), cumulative. A
        // frame that names the uncached remainder *without* the cache keys —
        // the documented older shape, a shim's abbreviation — must not read
        // as "the cache figures are now zero": the whole-prompt `input` and
        // the cached share are what the receipt and the gauge show.
        let (_, acc, _) = fold(&[
            r#"{"type":"message_start","message":{"usage":{"input_tokens":25,"cache_creation_input_tokens":100,"cache_read_input_tokens":900,"output_tokens":1}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":25,"output_tokens":42}}"#,
        ]);
        let usage = acc.finish().2.expect("usage");
        assert_eq!(usage.input, 1025, "the whole prompt, not the remainder");
        assert_eq!(usage.cached, 900);
        assert_eq!(usage.cache_write, 100);
        assert_eq!(usage.output, 42);
    }

    #[test]
    fn a_delta_that_grows_the_input_side_wins_over_the_start() {
        // Cumulative means a later frame can only report *more*: a server
        // tool round grows the prompt mid-message (the docs' own example
        // goes 2679 → 10682 on the delta), and the delta's larger figures
        // are the ones the round billed.
        let (_, acc, _) = fold(&[
            r#"{"type":"message_start","message":{"usage":{"input_tokens":2679,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":3}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":10682,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":510}}"#,
        ]);
        let usage = acc.finish().2.expect("usage");
        assert_eq!(usage.input, 10_682);
        assert_eq!(usage.output, 510);
    }

    #[test]
    fn a_usage_frame_without_the_input_side_keeps_what_the_start_reported() {
        let (_, acc, _) = fold(&[
            r#"{"type":"message_start","message":{"usage":{"input_tokens":500,"cache_read_input_tokens":0}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}"#,
        ]);
        let usage = acc.finish().2.expect("usage");
        assert_eq!(usage.input, 500, "not zeroed by the later frame");
        assert_eq!(usage.output, 7);
    }

    #[test]
    fn a_tool_use_stop_reason_speaks_the_crates_own_vocabulary() {
        // The agent loop and the transcript read one word for this whatever
        // the provider called it.
        let (_, acc, _) = fold(&[
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":9}}"#,
        ]);
        assert_eq!(acc.finish().1.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn message_stop_ends_the_stream() {
        let (_, _, steps) = fold(&[r#"{"type":"message_stop"}"#]);
        assert_eq!(steps[0], Step::Done);
    }

    #[test]
    fn a_ping_and_an_unknown_frame_are_ignored() {
        let (_, _, steps) = fold(&[
            r#"{"type":"ping"}"#,
            r#"{"type":"from_the_future"}"#,
            "not json",
        ]);
        assert!(steps.iter().all(|s| *s == Step::Continue));
    }

    #[test]
    fn an_in_band_error_frame_fails_the_stream_with_its_message() {
        let (_, _, steps) = fold(&[
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        ]);
        assert_eq!(steps[0], Step::Failed("Overloaded".to_string()));
    }

    #[test]
    fn a_refusal_with_nothing_streamed_fails_rather_than_answering_blank() {
        // A refusal is an HTTP 200; without this the turn ends with an empty
        // bubble and no reason.
        let (_, _, steps) = fold(&[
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
        let (_, _, steps) = fold(&[
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"refusal"},"usage":{"output_tokens":3}}"#,
        ]);
        assert_eq!(steps[1], Step::Continue, "the partial is the answer");
    }

    #[test]
    fn the_request_borrows_a_pictures_bytes_rather_than_copying_them() {
        // The whole point of the typed request (`docs/architecture/memory.md`): an image
        // block's `data` is a slice of the session's one shared encoding.
        let url = zeroth_model::types::AttachmentUrl::from("data:image/png;base64,AAAA");
        let messages_in = [ChatMessage::with_parts(
            "user",
            vec![ContentPart::text("look"), ContentPart::image(url.clone())],
        )];
        let (_, messages) = blocks_of(&messages_in);
        let Block::Image {
            source: Source::Base64 { data, media_type },
            ..
        } = &messages[0].content[1]
        else {
            panic!("an image block: {:?}", messages[0].content);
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
