//! OpenAI's **Responses** API as a wire format — what the ChatGPT backend
//! speaks, and the only format it speaks. See `docs/providers/chatgpt.md`.
//!
//! Like [`super::anthropic`], this module is a **translation**, in both
//! directions, into and out of the Chat Completions currency the rest of the
//! crate uses ([`ChatMessage`] in, `Delta` / `StreamOutcome` out). Nothing
//! above [`crate::openai::OpenAiClient`] knows a second wire format exists:
//! the agent loop, the transcript, the rollout and the derived context all
//! stay as they were.
//!
//! Three differences reliably break a naive port:
//!
//! - **`messages` becomes `input`**, an array of *typed items* — and a tool
//!   call is its own item, not a field on an assistant message.
//! - **The system prompt is `instructions`**, a top-level string that must
//!   be present even when empty.
//! - **Content parts are `input_text` / `input_image`**, and an image's URL
//!   is the value itself, not a nested `{url}` object.
//!
//! Pure and unit-tested; the HTTP lives in [`super::openai`].

use std::borrow::Cow;

use serde_json::{Value, json};

use super::{ChatMessage, ContentPart, MessageContent};
use crate::config::ModelConfig;
use zeroth_model::events::{TokenUsage, ToolCallFragment};
use zeroth_model::tools::ToolCallRequest;

// ---------------------------------------------------------------------------
// The request body
// ---------------------------------------------------------------------------

/// Build the streamed request for `messages` as a JSON tree — the tests'
/// view of the request. The wire streams a [`RequestSource`], which
/// serializes the same request without copying the conversation.
///
/// Three fields are **mandatory** here rather than conventional, and each
/// missing one is a 400 that does not name the culprit: `instructions`
/// (present even when empty), `store: false` (this backend keeps nothing),
/// and `stream: true`.
#[must_use]
pub fn build_payload(cfg: &ModelConfig, tools: &[Value], messages: &[ChatMessage]) -> Value {
    serde_json::to_value(request(cfg, tools, messages)).unwrap_or(Value::Null)
}

/// The request as it is serialized: every scalar field flattened in beside
/// the `input` items, which are **borrowed from the conversation** — a
/// picture's URL is the session's one shared encoding, a slice of it, never
/// a copy (`docs/architecture/memory.md`).
#[derive(serde::Serialize)]
struct Request<'a> {
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
    input: Vec<Item<'a>>,
}

/// The fixed fields, the translated conversation, and the provider's own
/// overrides.
fn request<'a>(cfg: &ModelConfig, tools: &[Value], messages: &'a [ChatMessage]) -> Request<'a> {
    let (instructions, input) = split_input(messages);
    let mut fields = serde_json::Map::new();
    fields.insert("model".to_string(), json!(cfg.model));
    fields.insert("instructions".to_string(), json!(instructions));
    fields.insert("store".to_string(), json!(false));
    fields.insert("stream".to_string(), json!(true));
    // 输出上限的规则同 Chat Completions：模型声明的上界夹到保守默认值，
    // 而 `extra_body` 仍可覆盖。
    let cap = cfg.output_cap(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS);
    fields.insert("max_output_tokens".to_string(), json!(cap));
    if !tools.is_empty() {
        fields.insert("tools".to_string(), json!(responses_tools(tools)));
        fields.insert("tool_choice".to_string(), json!("auto"));
        fields.insert("parallel_tool_calls".to_string(), json!(true));
    }
    if let Some(key) = cfg.cache_key.as_deref().filter(|key| !key.is_empty()) {
        fields.insert("prompt_cache_key".to_string(), json!(key));
    }
    // Reasoning is an object with an `effort`, but there is no
    // `enabled: false` here: `Off` sends no field at all rather than a
    // disable the server would reject.
    if let Some(effort) = cfg.thinking.and_then(super::reasoning::effort_label) {
        fields.insert(
            "reasoning".to_string(),
            json!({"effort": effort, "summary": "auto"}),
        );
    }
    // fast mode (`docs/providers/fast-mode.md`): the tier's id rides
    // top-level, and standard sends nothing — that is the backend's own
    // default, not a value it needs told.
    if let Some(tier) = cfg.service_tier.as_deref() {
        fields.insert("service_tier".to_string(), json!(tier));
    }
    for (key, value) in &cfg.extra_body {
        fields.insert(key.clone(), value.clone());
    }
    cfg.drop_refused(&mut fields);
    Request { fields, input }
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

/// Split `messages` into the `instructions` string and the `input` array as
/// JSON trees — the tests' view of `split_input`.
#[must_use]
pub fn build_input(messages: &[ChatMessage]) -> (String, Vec<Value>) {
    let (instructions, items) = split_input(messages);
    let items = items
        .iter()
        .map(|item| serde_json::to_value(item).unwrap_or(Value::Null))
        .collect();
    (instructions, items)
}

/// One `input` item: a typed item built from the conversation, or a raw
/// reasoning item replayed exactly as the server sent it (its
/// `encrypted_content` must survive untouched).
#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
enum Item<'a> {
    Typed(TypedItem<'a>),
    Reasoning(&'a Value),
}

/// One typed `input` item, borrowed from the conversation.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TypedItem<'a> {
    Message {
        role: &'a str,
        content: Vec<Part<'a>>,
    },
    FunctionCall {
        call_id: &'a str,
        name: &'a str,
        arguments: &'a str,
    },
    FunctionCallOutput {
        call_id: &'a str,
        output: Cow<'a, str>,
    },
}

/// One content part of a `message` item.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    InputText {
        text: Cow<'a, str>,
    },
    InputImage {
        image_url: &'a zeroth_model::types::AttachmentUrl,
    },
    OutputText {
        text: Cow<'a, str>,
    },
}

/// The conversation split into `instructions` and `input`.
///
/// System messages are **hoisted** and joined with a blank line, in order:
/// there is no system role in `input`, and a request without `instructions`
/// is refused.
fn split_input(messages: &[ChatMessage]) -> (String, Vec<Item<'_>>) {
    let mut instructions: Vec<&str> = Vec::new();
    let mut input = Vec::new();
    for message in messages {
        match message.role.as_str() {
            "system" | "developer" => {
                if let MessageContent::Text(text) = &message.content
                    && !text.is_empty()
                {
                    instructions.push(text);
                }
            }
            "tool" => input.push(Item::Typed(TypedItem::FunctionCallOutput {
                call_id: message.tool_call_id.as_deref().unwrap_or(""),
                output: plain_text(&message.content),
            })),
            "assistant" => {
                // 工具轮的 reasoning item 必须排在最前，原样回传。
                if let Some(crate::wire::ProviderReasoning {
                    replay: crate::wire::ReasoningReplay::ResponsesItems(items),
                    ..
                }) = &message.provider_reasoning
                {
                    input.extend(items.iter().map(Item::Reasoning));
                }
                if let Some(content) = assistant_content(&message.content) {
                    input.push(Item::Typed(TypedItem::Message {
                        role: "assistant",
                        content,
                    }));
                }
                // The calls ride after the text that introduced them.
                input.extend(message.tool_calls.iter().map(|call| {
                    Item::Typed(TypedItem::FunctionCall {
                        call_id: &call.id,
                        name: &call.function.name,
                        arguments: &call.function.arguments,
                    })
                }));
            }
            role => input.push(Item::Typed(TypedItem::Message {
                role,
                content: user_content(&message.content),
            })),
        }
    }
    (instructions.join("\n\n"), input)
}

/// A user-side message's content parts. Text is `input_text`; an image is
/// `input_image` with the `data:` URL as the value — **not** the nested
/// `image_url: {url}` object Chat Completions uses.
fn user_content(content: &MessageContent) -> Vec<Part<'_>> {
    match content {
        MessageContent::Text(body) => vec![Part::InputText {
            text: Cow::Borrowed(body),
        }],
        MessageContent::Parts(parts) => parts
            .iter()
            .map(|part| match part {
                ContentPart::Text { text: body, .. } => Part::InputText {
                    text: Cow::Borrowed(body),
                },
                ContentPart::ImageUrl { image_url } => Part::InputImage {
                    image_url: &image_url.url,
                },
            })
            .collect(),
    }
}

/// An assistant message's content, or `None` when it said nothing (a round
/// that was only tool calls): an empty content array is a 400 here, where
/// Chat Completions tolerates `""`.
fn assistant_content(content: &MessageContent) -> Option<Vec<Part<'_>>> {
    let text = plain_text(content);
    (!text.is_empty()).then(|| vec![Part::OutputText { text }])
}

/// A message's text with any image parts dropped — what a
/// `function_call_output` and an assistant echo need. Borrowed for string
/// content, joined (and owned) for parts.
fn plain_text(content: &MessageContent) -> Cow<'_, str> {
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

/// Chat Completions tool specs flattened into this API's shape: the
/// `function` object's fields lifted beside `type: "function"`, `strict`
/// spelled out (every schema here has optional fields, so strict mode would
/// refuse them all).
#[must_use]
pub fn responses_tools(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|spec| {
            let function = spec.get("function")?;
            let mut out = json!({
                "type": "function",
                "name": function.get("name")?.clone(),
                "parameters": function.get("parameters").cloned().unwrap_or(json!({})),
                "strict": false,
            });
            if let Some(description) = function.get("description") {
                out["description"] = description.clone();
            }
            Some(out)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The event stream
// ---------------------------------------------------------------------------

/// What one `data:` frame means. This vocabulary is event-typed: the frame
/// names what happened, rather than carrying an anonymous delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponseEvent {
    /// Reply text to show.
    Text(String),
    /// Reasoning summary text — the model's own summary of its thinking.
    Reasoning(String),
    /// A `function_call` item **opened**: the first moment its name is
    /// known, so a call still being generated can be named and previewed
    /// (`docs/ui/write-streaming.md`). `slot` is the item's `output_index`,
    /// which its later frames repeat; `None` when this one left it out, for
    /// [`ToolStreams`] to key by order.
    ToolOpened { slot: Option<usize>, name: String },
    /// A piece of a tool call's arguments being generated, under its item's
    /// `output_index`.
    ToolFragment { slot: Option<usize>, delta: String },
    /// A tool call the model finished asking for.
    ToolCall {
        slot: Option<usize>,
        call: ToolCallRequest,
    },
    /// 一个完成的 reasoning item（含 `encrypted_content`），工具轮要原样回传。
    ReasoningItem(Value),
    /// The stream finished; the round's usage, when the frame carried one.
    Completed {
        usage: Option<TokenUsage>,
        status: Option<String>,
        /// Why an **incomplete** response stopped short —
        /// `max_output_tokens` or `content_filter` — which the bare
        /// `incomplete` status does not say
        /// (`docs/architecture/unfinished-replies.md`).
        reason: Option<String>,
        /// The response's reasoning items, when the final frame carries them.
        reasoning_items: Option<Vec<Value>>,
    },
    /// The server failed the response in-band.
    Failed(String),
    /// A frame this client has no use for (there are many).
    Ignored,
}

/// A frame's `delta` string, or `""`.
fn delta_of(value: &Value) -> String {
    value
        .get("delta")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// A frame's `output_index` as a slot; `None` when absent or unrepresentable.
fn slot_of(value: &Value) -> Option<usize> {
    value
        .get("output_index")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
}

/// The `item` a frame names, when it is of `kind`.
fn item_of<'v>(value: &'v Value, kind: &str) -> Option<&'v Value> {
    value
        .get("item")
        .filter(|item| item.get("type").and_then(Value::as_str) == Some(kind))
}

/// Classify one `data:` payload.
#[must_use]
pub fn parse_event(data: &str) -> ResponseEvent {
    let Ok(value) = serde_json::from_str::<Value>(data) else {
        return ResponseEvent::Ignored;
    };
    match value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "response.output_text.delta" => ResponseEvent::Text(delta_of(&value)),
        // Both spellings occur: a model that streams a *summary* of its
        // reasoning, and one that streams the reasoning text itself.
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            ResponseEvent::Reasoning(delta_of(&value))
        }
        "response.function_call_arguments.delta" => ResponseEvent::ToolFragment {
            slot: slot_of(&value),
            delta: delta_of(&value),
        },
        "response.output_item.added" => item_of(&value, "function_call")
            .and_then(|item| item.get("name").and_then(Value::as_str))
            .map_or(ResponseEvent::Ignored, |name| ResponseEvent::ToolOpened {
                slot: slot_of(&value),
                name: name.to_string(),
            }),
        "response.output_item.done" => {
            if let Some(item) = item_of(&value, "reasoning") {
                return ResponseEvent::ReasoningItem(item.clone());
            }
            item_of(&value, "function_call").map_or(ResponseEvent::Ignored, |item| {
                ResponseEvent::ToolCall {
                    slot: slot_of(&value),
                    call: as_tool_call(item),
                }
            })
        }
        "response.completed" | "response.incomplete" => completed(value.get("response")),
        "response.failed" | "error" => ResponseEvent::Failed(failure_message(&value, data)),
        _ => ResponseEvent::Ignored,
    }
}

/// The [`ResponseEvent::Completed`] for a terminal frame's `response`.
fn completed(response: Option<&Value>) -> ResponseEvent {
    let field = |key: &str| response.and_then(|r| r.get(key));
    ResponseEvent::Completed {
        usage: response.and_then(usage_of),
        status: field("status").and_then(Value::as_str).map(str::to_string),
        reason: field("incomplete_details")
            .and_then(|details| details.get("reason"))
            .and_then(Value::as_str)
            .map(str::to_string),
        reasoning_items: response
            .and_then(|r| r.get("output"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item.get("type").and_then(Value::as_str) == Some("reasoning"))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .filter(|items| !items.is_empty()),
    }
}

/// The calls one Responses round streams, and what each has already sent —
/// so every [`ToolCallFragment`] names its call by one key, and a finished
/// item streams only what no earlier frame did: its name when the item never
/// announced its opening, its arguments when none of them arrived as deltas
/// (`docs/ui/write-streaming.md`). The preview gets the whole call either
/// way, and the tally counts each part exactly once.
///
/// Frames are keyed by their `output_index` when the server sends one. When
/// it doesn't, items are produced one at a time, so a frame that *continues*
/// a call belongs to the newest unfinished one, and one that starts a call
/// gets a key past every other.
#[derive(Debug, Default)]
pub struct ToolStreams {
    calls: Vec<StreamedCall>,
}

/// What one call of a [`ToolStreams`] round has sent so far.
#[derive(Debug)]
struct StreamedCall {
    /// The [`ToolCallFragment::index`] its pieces carry.
    key: usize,
    /// Its item's opening already sent the name.
    named: bool,
    /// At least one argument delta already streamed.
    streamed: bool,
    /// Its `output_item.done` landed.
    finished: bool,
}

impl ToolStreams {
    /// A call's item opened, naming its tool: the piece naming it, or `None`
    /// when the name is empty or was already sent.
    pub fn opened(&mut self, slot: Option<usize>, name: &str) -> Option<ToolCallFragment> {
        let at = self.position(slot, false);
        let call = &mut self.calls[at];
        if name.is_empty() || call.named {
            return None;
        }
        call.named = true;
        Some(ToolCallFragment {
            index: call.key,
            name: name.to_string(),
            arguments: String::new(),
        })
    }

    /// A piece of a call's arguments.
    pub fn fragment(&mut self, slot: Option<usize>, delta: String) -> ToolCallFragment {
        let at = self.position(slot, true);
        let call = &mut self.calls[at];
        call.streamed = true;
        ToolCallFragment {
            index: call.key,
            name: String::new(),
            arguments: delta,
        }
    }

    /// A call finished: the piece carrying whatever of it no earlier frame
    /// sent, or `None` when they all did.
    pub fn finished(
        &mut self,
        slot: Option<usize>,
        request: &ToolCallRequest,
    ) -> Option<ToolCallFragment> {
        let at = self.position(slot, true);
        let call = &mut self.calls[at];
        let name = if call.named {
            String::new()
        } else {
            request.name.clone()
        };
        let arguments = if call.streamed {
            String::new()
        } else {
            request.arguments.clone()
        };
        call.named = true;
        call.streamed = true;
        call.finished = true;
        (!name.is_empty() || !arguments.is_empty()).then_some(ToolCallFragment {
            index: call.key,
            name,
            arguments,
        })
    }

    /// The call a frame belongs to, created when new: the one its `slot`
    /// names; with none, the unfinished call when the frame `continues` one,
    /// else a fresh call keyed past every other.
    fn position(&mut self, slot: Option<usize>, continues: bool) -> usize {
        let found = match slot {
            Some(key) => self.calls.iter().position(|call| call.key == key),
            None if continues => self.calls.iter().rposition(|call| !call.finished),
            None => None,
        };
        if let Some(at) = found {
            return at;
        }
        let key = slot.unwrap_or_else(|| {
            self.calls
                .iter()
                .map(|call| call.key.saturating_add(1))
                .max()
                .unwrap_or(0)
        });
        self.calls.push(StreamedCall {
            key,
            named: false,
            streamed: false,
            finished: false,
        });
        self.calls.len() - 1
    }
}

/// A finished `function_call` item as a [`ToolCallRequest`].
fn as_tool_call(item: &Value) -> ToolCallRequest {
    let text = |key: &str, fallback: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .unwrap_or(fallback)
            .to_string()
    };
    ToolCallRequest {
        // `call_id` is the key a `function_call_output` links back with; the
        // item's own `id` is a different thing (and, with `store: false`,
        // uninteresting).
        id: text("call_id", ""),
        name: text("name", ""),
        arguments: text("arguments", "{}"),
    }
}

/// The message out of a failure frame, however it is nested. Falls back to
/// the whole payload rather than reporting an empty reason.
fn failure_message(value: &Value, data: &str) -> String {
    let error = value
        .get("response")
        .and_then(|response| response.get("error"))
        .or_else(|| value.get("error"));
    error
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .filter(|message| !message.trim().is_empty())
        .map_or_else(|| data.to_string(), str::to_string)
}

/// The round's token usage out of a completed response. The counts are
/// named differently from Chat Completions (`input_tokens` /
/// `output_tokens`), with the cache and reasoning detail nested below.
fn usage_of(response: &Value) -> Option<TokenUsage> {
    let usage = response.get("usage")?;
    let count = |value: Option<&Value>| value.and_then(Value::as_u64).unwrap_or(0);
    let detail =
        |section: &str, key: &str| count(usage.get(section).and_then(|details| details.get(key)));
    Some(TokenUsage {
        input: count(usage.get("input_tokens")),
        output: count(usage.get("output_tokens")),
        cached: detail("input_tokens_details", "cached_tokens"),
        // Reported beside `cached_tokens` on this API, where chat
        // completions leaves it to Anthropic-style aliases.
        cache_write: detail("input_tokens_details", "cache_write_tokens"),
        reasoning: detail("output_tokens_details", "reasoning_tokens"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{ImageUrl, ToolCallSpec};

    fn user(text: &str) -> ChatMessage {
        ChatMessage::user(text)
    }

    fn assistant_saying(content: &str, calls: Vec<ToolCallSpec>) -> ChatMessage {
        ChatMessage {
            role: "assistant".to_string(),
            content: MessageContent::Text(content.to_string()),
            tool_calls: calls,
            provider_reasoning: None,
            tool_call_id: None,
        }
    }

    // --- 请求体 -----------------------------------------------------------

    #[test]
    fn the_payload_carries_the_three_fields_this_backend_refuses_to_do_without() {
        let cfg = ModelConfig::fallback();
        let payload = build_payload(&cfg, &[], &[user("hi")]);
        // Each of these is a 400 that does not say which one is missing.
        assert_eq!(payload["store"], json!(false));
        assert_eq!(payload["stream"], json!(true));
        assert!(payload.get("instructions").is_some(), "always present");
        // And none of Chat Completions' own field names survive.
        assert!(payload.get("messages").is_none());
        assert!(payload.get("stream_options").is_none());
    }

    #[test]
    fn the_system_prompt_is_hoisted_into_instructions() {
        let messages = vec![
            ChatMessage::system("be helpful"),
            user("hi"),
            ChatMessage::system("also be brief"),
        ];
        let (instructions, input) = build_input(&messages);
        assert_eq!(instructions, "be helpful\n\nalso be brief");
        assert_eq!(input.len(), 1, "no system item survives in the input array");
        assert_eq!(input[0]["role"], "user");
    }

    #[test]
    fn user_text_is_an_input_text_part() {
        // `text` (the Chat Completions spelling) is refused here.
        let (_, input) = build_input(&[user("hello")]);
        assert_eq!(input[0]["type"], "message");
        assert_eq!(input[0]["content"][0]["type"], "input_text");
        assert_eq!(input[0]["content"][0]["text"], "hello");
    }

    #[test]
    fn an_image_part_becomes_a_flat_input_image_url() {
        // Chat Completions nests `image_url: {url}`; here the URL is the value.
        let message = ChatMessage {
            role: "user".to_string(),
            content: MessageContent::Parts(vec![
                ContentPart::text("look"),
                ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: "data:image/png;base64,AAA".into(),
                    },
                },
            ]),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: None,
        };
        let (_, input) = build_input(&[message]);
        let parts = input[0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "input_text");
        assert_eq!(parts[1]["type"], "input_image");
        assert_eq!(parts[1]["image_url"], "data:image/png;base64,AAA");
    }

    #[test]
    fn a_tool_round_becomes_a_function_call_item_and_its_output_item() {
        let assistant = assistant_saying(
            "running it",
            vec![ToolCallSpec::function(
                "call_1",
                "bash",
                r#"{"command":"ls"}"#,
            )],
        );
        let result = ChatMessage {
            role: "tool".to_string(),
            content: MessageContent::Text("a.txt".to_string()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: Some("call_1".to_string()),
        };
        let (_, input) = build_input(&[user("ls"), assistant, result]);
        assert_eq!(input.len(), 4, "user, assistant text, the call, its output");
        assert_eq!(input[1]["type"], "message");
        assert_eq!(input[1]["content"][0]["type"], "output_text");
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[2]["call_id"], "call_1");
        assert_eq!(input[2]["name"], "bash");
        assert_eq!(input[2]["arguments"], r#"{"command":"ls"}"#);
        assert_eq!(input[3]["type"], "function_call_output");
        assert_eq!(input[3]["call_id"], "call_1");
        assert_eq!(input[3]["output"], "a.txt");
    }

    #[test]
    fn an_assistant_round_that_only_called_tools_carries_no_empty_message() {
        // An empty `content` array is a 400 here, where Chat Completions
        // tolerates `""`.
        let message = assistant_saying("", vec![ToolCallSpec::function("c", "bash", "{}")]);
        let (_, input) = build_input(&[message]);
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["type"], "function_call");
    }

    #[test]
    fn tool_specs_are_flattened_out_of_their_function_object() {
        let specs = zeroth_tools::tool_specs();
        let flat = responses_tools(&specs);
        assert_eq!(flat.len(), specs.len());
        assert_eq!(flat[0]["type"], "function");
        assert_eq!(flat[0]["name"], "bash", "the name is top-level now");
        assert!(flat[0].get("function").is_none(), "and never nested");
        assert!(flat[0]["parameters"].is_object());
        assert_eq!(flat[0]["strict"], json!(false));
    }

    #[test]
    fn a_provider_drops_the_fields_its_server_refuses_here_too() {
        // `drop_params` is the provider's, whatever its wire
        // (docs/providers/user-providers.md).
        let mut cfg = ModelConfig::fallback();
        cfg.cache_key = Some("k".to_string());
        cfg.drop_params = vec!["prompt_cache_key".to_string(), "model".to_string()];
        let payload = build_payload(&cfg, &[], &[user("hi")]);
        assert!(payload.get("prompt_cache_key").is_none(), "{payload}");
        assert_eq!(payload["model"], json!("gpt-4o-mini"), "never dropped");
    }

    #[test]
    fn offering_tools_asks_for_parallel_calls_and_omitting_them_sends_neither_field() {
        let cfg = ModelConfig::fallback();
        let with = build_payload(&cfg, &zeroth_tools::tool_specs(), &[user("hi")]);
        assert_eq!(with["tool_choice"], "auto");
        assert_eq!(with["parallel_tool_calls"], json!(true));
        let without = build_payload(&cfg, &[], &[user("hi")]);
        assert!(without.get("tools").is_none());
        assert!(without.get("tool_choice").is_none());
    }

    #[test]
    fn the_payload_carries_a_conservative_output_cap() {
        let cfg = ModelConfig::fallback();
        let payload = build_payload(&cfg, &[], &[user("hi")]);
        assert_eq!(
            payload["max_output_tokens"],
            json!(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS)
        );

        let mut small = ModelConfig::fallback();
        small.max_output = Some(8_000);
        let payload = build_payload(&small, &[], &[user("hi")]);
        assert_eq!(payload["max_output_tokens"], json!(8_000));
    }

    #[test]
    fn a_reasoning_item_is_captured_and_replayed_before_the_call() {
        let item = json!({
            "type": "reasoning",
            "id": "rs_1",
            "summary": [],
            "encrypted_content": "opaque-fixture"
        });
        let frame = json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": item
        })
        .to_string();
        assert_eq!(
            parse_event(&frame),
            ResponseEvent::ReasoningItem(item.clone())
        );

        let mut assistant = ChatMessage::assistant_tool_calls(
            "answer",
            vec![ToolCallSpec::function("call_1", "read", "{}")],
        );
        assistant.provider_reasoning = Some(crate::wire::ProviderReasoning {
            route: crate::wire::ReasoningRoute::Responses(crate::wire::ReasoningRouteKey {
                provider: "p".into(),
                api_base: "b".into(),
                model: "m".into(),
            }),
            replay: crate::wire::ReasoningReplay::ResponsesItems(vec![item].into()),
        });
        let (_, input) = build_input(&[assistant]);
        assert_eq!(input[0]["type"], "reasoning");
        assert_eq!(input[0]["encrypted_content"], "opaque-fixture");
        assert_eq!(input[1]["type"], "message");
        assert_eq!(input[2]["type"], "function_call");
    }

    #[test]
    fn the_thinking_mode_rides_as_a_reasoning_effort() {
        use crate::reasoning::{ReasoningEffort, ThinkingMode};
        let mut cfg = ModelConfig::fallback();
        cfg.thinking = Some(ThinkingMode::Effort(ReasoningEffort::High));
        let payload = build_payload(&cfg, &[], &[user("hi")]);
        assert_eq!(payload["reasoning"]["effort"], "high");
        assert_eq!(payload["reasoning"]["summary"], "auto");
        // `Off` sends no reasoning field at all: this API has no
        // `enabled: false`, and inventing one is a 400.
        cfg.thinking = Some(ThinkingMode::Off);
        assert!(
            build_payload(&cfg, &[], &[user("hi")])
                .get("reasoning")
                .is_none()
        );
    }

    // --- 事件流 -----------------------------------------------------------

    #[test]
    fn a_text_delta_is_reply_text() {
        assert_eq!(
            parse_event(r#"{"type":"response.output_text.delta","delta":"Hi"}"#),
            ResponseEvent::Text("Hi".to_string())
        );
    }

    #[test]
    fn both_reasoning_deltas_are_reasoning() {
        for kind in [
            "response.reasoning_summary_text.delta",
            "response.reasoning_text.delta",
        ] {
            let frame = format!(r#"{{"type":"{kind}","delta":"why"}}"#);
            assert_eq!(
                parse_event(&frame),
                ResponseEvent::Reasoning("why".to_string()),
                "{kind}"
            );
        }
    }

    #[test]
    fn a_finished_output_item_yields_the_whole_tool_call() {
        let frame = r#"{"type":"response.output_item.done","item":{"type":"function_call",
            "id":"fc_1","call_id":"call_abc","name":"bash","arguments":"{\"command\":\"ls\"}"}}"#;
        let ResponseEvent::ToolCall { slot, call } = parse_event(frame) else {
            panic!("expected a tool call");
        };
        // A frame that names no `output_index` says so, for the drain to key
        // it by order.
        assert_eq!(slot, None);
        // `call_id` links the result back, not the item's own `id`.
        assert_eq!(call.id, "call_abc");
        assert_eq!(call.name, "bash");
        assert_eq!(call.arguments, r#"{"command":"ls"}"#);
    }

    #[test]
    fn a_finished_message_item_is_not_a_tool_call() {
        let frame = r#"{"type":"response.output_item.done","item":{"type":"message","id":"m"}}"#;
        assert_eq!(parse_event(frame), ResponseEvent::Ignored);
    }

    #[test]
    fn argument_fragments_surface_under_their_output_index() {
        assert_eq!(
            parse_event(
                r#"{"type":"response.function_call_arguments.delta","output_index":3,"delta":"{\"c"}"#
            ),
            ResponseEvent::ToolFragment {
                slot: Some(3),
                delta: "{\"c".to_string(),
            }
        );
    }

    #[test]
    fn an_opening_function_call_item_names_its_call() {
        // The name used to arrive only with the finished item, too late to
        // preview a call being generated (docs/ui/write-streaming.md).
        assert_eq!(
            parse_event(
                r#"{"type":"response.output_item.added","output_index":2,"item":{"type":"function_call","id":"fc_1","call_id":"call_a","name":"write","arguments":""}}"#
            ),
            ResponseEvent::ToolOpened {
                slot: Some(2),
                name: "write".to_string(),
            }
        );
    }

    fn request(name: &str, arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "call_1".to_string(),
            name: name.to_string(),
            arguments: arguments.to_string(),
        }
    }

    #[test]
    fn a_call_is_named_once_however_often_its_item_says_so() {
        let mut streams = ToolStreams::default();
        assert!(streams.opened(Some(4), "write").is_some());
        assert_eq!(streams.opened(Some(4), "write"), None);
        assert_eq!(
            streams.finished(Some(4), &request("write", "{}")),
            Some(ToolCallFragment {
                index: 4,
                name: String::new(),
                arguments: "{}".to_string(),
            }),
            "the finished item still owes its arguments, never the name"
        );
    }

    #[test]
    fn a_piece_with_no_output_index_never_joins_a_call_that_finished() {
        // A server sending neither the index nor the opening item: once a
        // call's item is done, the next piece is the next call's — and its
        // finished item then owes the name alone, not the arguments again.
        let mut streams = ToolStreams::default();
        let first = streams.fragment(None, "{}".to_string());
        streams.finished(None, &request("read", "{}"));
        let second = streams.fragment(None, "{\"a\"".to_string());
        assert_ne!(first.index, second.index);
        assert_eq!(
            streams.finished(None, &request("bash", "{\"a\"}")),
            Some(ToolCallFragment {
                index: second.index,
                name: "bash".to_string(),
                arguments: String::new(),
            })
        );
    }

    #[test]
    fn a_completed_response_carries_the_rounds_usage() {
        // The shape a live `response.completed` actually carries.
        let frame = r#"{"type":"response.completed","response":{"status":"completed","usage":{
            "input_tokens":100,"input_tokens_details":{"cached_tokens":40,"cache_write_tokens":7},
            "output_tokens":20,"output_tokens_details":{"reasoning_tokens":12},
            "total_tokens":120}}}"#;
        let ResponseEvent::Completed { usage, status, .. } = parse_event(frame) else {
            panic!("expected completion");
        };
        let usage = usage.expect("usage present");
        // The names differ from Chat Completions; the meaning does not.
        assert_eq!(usage.input, 100);
        assert_eq!(usage.output, 20);
        assert_eq!(usage.cached, 40);
        assert_eq!(usage.cache_write, 7);
        assert_eq!(usage.reasoning, 12);
        assert_eq!(status.as_deref(), Some("completed"));
    }

    #[test]
    fn an_incomplete_response_names_why_it_stopped() {
        let frame = r#"{"type":"response.incomplete","response":{"status":"incomplete",
            "incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":100,"output_tokens":4096}}}"#;
        let ResponseEvent::Completed {
            usage,
            status,
            reason,
            ..
        } = parse_event(frame)
        else {
            panic!("an incomplete response still ends the stream");
        };
        assert_eq!(usage.map(|u| u.output), Some(4096));
        assert_eq!(status.as_deref(), Some("incomplete"));
        assert_eq!(reason.as_deref(), Some("max_output_tokens"));
        // A finished response has no reason to give.
        let ResponseEvent::Completed { reason, .. } =
            parse_event(r#"{"type":"response.completed","response":{"status":"completed"}}"#)
        else {
            panic!("expected completion");
        };
        assert_eq!(reason, None);
    }

    #[test]
    fn a_completion_without_usage_still_ends_the_stream() {
        let ResponseEvent::Completed { usage, .. } =
            parse_event(r#"{"type":"response.completed","response":{}}"#)
        else {
            panic!("expected completion");
        };
        assert!(usage.is_none());
    }

    #[test]
    fn an_in_band_failure_surfaces_its_message() {
        for frame in [
            r#"{"type":"response.failed","response":{"error":{"message":"rate limited"}}}"#,
            r#"{"type":"error","error":{"message":"rate limited"}}"#,
        ] {
            assert_eq!(
                parse_event(frame),
                ResponseEvent::Failed("rate limited".to_string()),
                "{frame}"
            );
        }
    }

    #[test]
    fn a_failure_with_no_message_reports_the_payload_rather_than_nothing() {
        let frame = r#"{"type":"response.failed","response":{}}"#;
        assert_eq!(parse_event(frame), ResponseEvent::Failed(frame.to_string()));
    }

    #[test]
    fn the_many_frames_this_client_has_no_use_for_are_skipped() {
        for frame in [
            r#"{"type":"response.created","response":{}}"#,
            r#"{"type":"response.in_progress"}"#,
            r#"{"type":"response.output_item.added","item":{"type":"message"}}"#,
            r#"{"type":"response.content_part.added"}"#,
            "not json",
            "",
        ] {
            assert_eq!(parse_event(frame), ResponseEvent::Ignored, "{frame}");
        }
    }

    #[test]
    fn the_request_borrows_a_pictures_bytes_rather_than_copying_them() {
        // The whole point of the typed request (`docs/architecture/memory.md`): an
        // `input_image` part's URL is the session's one shared encoding.
        let url = zeroth_model::types::AttachmentUrl::from("data:image/png;base64,AAAA");
        let messages_in = [ChatMessage::with_parts(
            "user",
            vec![ContentPart::text("look"), ContentPart::image(url.clone())],
        )];
        let (_, input) = split_input(&messages_in);
        let Item::Typed(TypedItem::Message { content, .. }) = &input[0] else {
            panic!("a message item: {input:?}");
        };
        let Part::InputImage { image_url } = &content[1] else {
            panic!("an image part: {content:?}");
        };
        assert!(
            zeroth_model::types::AttachmentUrl::ptr_eq(image_url, &url),
            "the part points at the shared encoding"
        );
    }

    #[test]
    fn the_selected_speed_tier_rides_as_the_top_level_service_tier() {
        // fast mode on the wire (docs/providers/fast-mode.md): the tier's id,
        // top-level, beside `reasoning` — and nothing at all for standard,
        // the backend's own default, rather than a `"default"` it would
        // have to know.
        let mut cfg = ModelConfig::fallback();
        cfg.service_tier = Some("priority".to_string());
        let payload = build_payload(&cfg, &[], &[user("hi")]);
        assert_eq!(payload["service_tier"], "priority");
        cfg.service_tier = None;
        assert!(
            build_payload(&cfg, &[], &[user("hi")])
                .get("service_tier")
                .is_none()
        );
    }
}
