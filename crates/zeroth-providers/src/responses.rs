//! OpenAI **Responses** 接口的线上格式实现——ChatGPT 后端只讲这一种格式，
//! 说明见 `docs/providers/chatgpt.md`。
//!
//! 与 [`super::anthropic`] 一样，本模块只做双向翻译：进来的是 crate 其余
//! 部分通用的 Chat Completions 货币（[`ChatMessage`]），出去的是 `Delta` /
//! `StreamOutcome`。在 [`crate::openai::OpenAiClient`] 之上没有任何东西知道
//! 还存在第二种线上格式：agent 循环、transcript、rollout 与派生上下文都照旧。
//!
//! 有三处差异会让照搬的实现直接翻车：
//!
//! - **`messages` 换成 `input`**，一个带类型的条目数组——工具调用自成条目，
//!   并不挂在助手消息的字段上。
//! - **系统提示改叫 `instructions`**，顶层字符串，即便为空也必须出现。
//! - **内容片段叫 `input_text` / `input_image`**，图片 URL 就是值本身，不是
//!   再嵌一层的 `{url}` 对象。
//!
//! 全部是纯函数并有单元测试；HTTP 部分在 [`super::openai`]。

use std::borrow::Cow;

use serde_json::{Value, json};

use super::{ChatMessage, ContentPart, MessageContent};
use crate::config::ModelConfig;
use zeroth_model::events::{TokenUsage, ToolCallFragment};
use zeroth_model::tools::ToolCallRequest;

// ---------------------------------------------------------------------------
// 请求体
// ---------------------------------------------------------------------------

/// 把 `messages` 组装成流式请求的 JSON 树——也就是测试眼里的请求。
/// 真正发出去时流式写出的是 [`RequestSource`]，序列化同一份请求而不复制
/// 整段对话。
///
/// 这里有三个字段是**硬性要求**而非惯例，缺任何一个都会换来 400，而且报错
/// 不会点名：`instructions`（即使为空也得在）、`store: false`（后端不存
/// 任何东西）、`stream: true`。
#[must_use]
pub fn build_payload(cfg: &ModelConfig, tools: &[Value], messages: &[ChatMessage]) -> Value {
    match serde_json::to_value(request(cfg, tools, messages)) {
        Ok(value) => value,
        Err(_) => Value::Null,
    }
}

/// 序列化时的请求形态：标量字段平铺在 `input` 条目旁边，而条目**借用**
/// 对话——图片 URL 指向会话里唯一那份编码，最多是它的一段切片，绝不复制
/// （`docs/architecture/memory.md`）。
#[derive(serde::Serialize)]
struct Request<'a> {
    #[serde(flatten)]
    scalars: serde_json::Map<String, Value>,
    input: Vec<Item<'a>>,
}

/// 固定字段、翻译后的对话，以及供应商自己的覆盖项。
fn request<'a>(cfg: &ModelConfig, tools: &[Value], messages: &'a [ChatMessage]) -> Request<'a> {
    let (instructions, input) = separate(messages);
    let mut scalars = serde_json::Map::new();
    scalars.insert("model".to_owned(), json!(cfg.model));
    scalars.insert("instructions".to_owned(), json!(instructions));
    scalars.insert("store".to_owned(), json!(false));
    scalars.insert("stream".to_owned(), json!(true));
    // 输出上限的规则同 Chat Completions：模型声明的上界夹到保守默认值，
    // `extra_body` 仍可覆盖。
    let max_output = cfg.output_cap(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS);
    scalars.insert("max_output_tokens".to_owned(), json!(max_output));
    if !tools.is_empty() {
        scalars.insert("tools".to_owned(), json!(responses_tools(tools)));
        scalars.insert("tool_choice".to_owned(), json!("auto"));
        scalars.insert("parallel_tool_calls".to_owned(), json!(true));
    }
    if let Some(cache_key) = cfg.cache_key.as_deref().filter(|key| !key.is_empty()) {
        scalars.insert("prompt_cache_key".to_owned(), json!(cache_key));
    }
    // 推理是一个带 `effort` 的对象；这里没有 `enabled: false`——`Off` 干脆
    // 不发字段，免得服务端拒收。
    if let Some(effort) = cfg.thinking.and_then(super::reasoning::effort_label) {
        scalars.insert(
            "reasoning".to_owned(),
            json!({ "effort": effort, "summary": "auto" }),
        );
    }
    // fast mode（`docs/providers/fast-mode.md`）：档位 id 走顶层；standard
    // 什么都不发——那本来就是后端的默认值，不需要被告诉。
    if let Some(tier) = cfg.service_tier.as_deref() {
        scalars.insert("service_tier".to_owned(), json!(tier));
    }
    for (key, value) in &cfg.extra_body {
        scalars.insert(key.clone(), value.clone());
    }
    cfg.drop_refused(&mut scalars);
    Request { scalars, input }
}

/// 请求的有主数据形态，交给序列化线程写出（[`super::body::BodySource`]）。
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

/// 把 `messages` 拆成 `instructions` 字符串和 `input` 数组的 JSON 树——
/// 测试眼里的 `separate`。
#[must_use]
pub fn build_input(messages: &[ChatMessage]) -> (String, Vec<Value>) {
    let (instructions, items) = separate(messages);
    let rendered = items
        .iter()
        .map(|item| serde_json::to_value(item).unwrap_or(Value::Null))
        .collect();
    (instructions, rendered)
}

/// 一个 `input` 条目：由对话构建的类型化条目，或原样回放的 reasoning 条目
/// （其中的 `encrypted_content` 必须一字不动地活下来）。
#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
enum Item<'a> {
    Typed(TypedItem<'a>),
    Reasoning(&'a Value),
}

/// 一个从对话借来的类型化 `input` 条目。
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

/// `message` 条目里的一段内容。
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

/// 把对话分成 `instructions` 与 `input`。
///
/// 系统消息会被**提到前面**并按顺序用空行连接：`input` 里没有 system 角色，
/// 而缺少 `instructions` 的请求会被拒。
fn separate(messages: &[ChatMessage]) -> (String, Vec<Item<'_>>) {
    let mut instructions: Vec<&str> = Vec::new();
    let mut items: Vec<Item<'_>> = Vec::new();
    for message in messages {
        match message.role.as_str() {
            "system" | "developer" => {
                if let MessageContent::Text(system) = &message.content
                    && !system.is_empty()
                {
                    instructions.push(system);
                }
            }
            "tool" => items.push(Item::Typed(TypedItem::FunctionCallOutput {
                call_id: message.tool_call_id.as_deref().unwrap_or_default(),
                output: text_only(&message.content),
            })),
            "assistant" => {
                // 工具轮的 reasoning 条目必须排在最前，原样回传。
                if let Some(crate::wire::ProviderReasoning {
                    replay: crate::wire::ReasoningReplay::ResponsesItems(reasoning),
                    ..
                }) = &message.provider_reasoning
                {
                    items.extend(reasoning.iter().map(Item::Reasoning));
                }
                if let Some(content) = assistant_parts(&message.content) {
                    items.push(Item::Typed(TypedItem::Message {
                        role: "assistant",
                        content,
                    }));
                }
                // 调用条目紧跟在引出它们的文本之后。
                items.extend(message.tool_calls.iter().map(|call| {
                    Item::Typed(TypedItem::FunctionCall {
                        call_id: &call.id,
                        name: &call.function.name,
                        arguments: &call.function.arguments,
                    })
                }));
            }
            other => items.push(Item::Typed(TypedItem::Message {
                role: other,
                content: user_parts(&message.content),
            })),
        }
    }
    (instructions.join("\n\n"), items)
}

/// 用户侧消息的内容片段。文本是 `input_text`；图片是 `input_image`，值就是
/// 那个 `data:` URL——**不是** Chat Completions 的 `image_url: {url}` 嵌套
/// 对象。
fn user_parts(content: &MessageContent) -> Vec<Part<'_>> {
    match content {
        MessageContent::Text(body) => vec![Part::InputText {
            text: Cow::Borrowed(body),
        }],
        MessageContent::Parts(parts) => parts
            .iter()
            .map(|part| match part {
                ContentPart::Text { text, .. } => Part::InputText {
                    text: Cow::Borrowed(text),
                },
                ContentPart::ImageUrl { image_url } => Part::InputImage {
                    image_url: &image_url.url,
                },
            })
            .collect(),
    }
}

/// 助手消息的内容；一句话没说（整轮只有工具调用）时为 `None`：空的
/// content 数组在这里是 400，而 Chat Completions 能容忍 `""`。
fn assistant_parts(content: &MessageContent) -> Option<Vec<Part<'_>>> {
    let text = text_only(content);
    if text.is_empty() {
        return None;
    }
    Some(vec![Part::OutputText { text }])
}

/// 一条消息的纯文本，丢掉其中的图片片段——`function_call_output` 与助手
/// 回显只需要这个。字符串内容直接借用，多片段则拼成有主字符串。
fn text_only(content: &MessageContent) -> Cow<'_, str> {
    match content {
        MessageContent::Text(text) => Cow::Borrowed(text.as_str()),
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

/// 把 Chat Completions 的工具描述压成本 API 的形状：`function` 对象里的
/// 字段提到 `type: "function"` 旁边，`strict` 明确写死（这里的 schema 个个
/// 带可选字段，strict 模式会全部拒掉）。
#[must_use]
pub fn responses_tools(tools: &[Value]) -> Vec<Value> {
    let mut flattened = Vec::with_capacity(tools.len());
    for spec in tools {
        let Some(function) = spec.get("function") else {
            continue;
        };
        let (Some(name), parameters) = (
            function.get("name"),
            function
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({})),
        ) else {
            continue;
        };
        let mut tool = json!({
            "type": "function",
            "name": name.clone(),
            "parameters": parameters,
            "strict": false,
        });
        if let Some(description) = function.get("description") {
            tool["description"] = description.clone();
        }
        flattened.push(tool);
    }
    flattened
}

// ---------------------------------------------------------------------------
// 事件流
// ---------------------------------------------------------------------------

/// 一帧 `data:` 的含义。这套词汇是按事件命名的：帧名说的是发生了什么，
/// 而不是塞来一段匿名增量。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponseEvent {
    /// 要展示的回复文本。
    Text(String),
    /// 推理摘要文本——模型对自己思考过程的概括。
    Reasoning(String),
    /// 一个 `function_call` 条目**开始**：这是它的名字第一次可知，于是还在
    /// 生成中的调用就能被命名并预览（`docs/ui/write-streaming.md`）。`slot`
    /// 是条目的 `output_index`，后续帧会重复它；这一帧没带时为 `None`，由
    /// [`ToolStreams`] 按顺序编号。
    ToolOpened { slot: Option<usize>, name: String },
    /// 工具调用参数正在生成的一小段，归在条目的 `output_index` 下。
    ToolFragment { slot: Option<usize>, delta: String },
    /// 模型已经索要完毕的一次工具调用。
    ToolCall {
        slot: Option<usize>,
        call: ToolCallRequest,
    },
    /// 一个完成的 reasoning 条目（含 `encrypted_content`），工具轮要原样回传。
    ReasoningItem(Value),
    /// 流结束；帧里带了用量时一并给出。
    Completed {
        usage: Option<TokenUsage>,
        status: Option<String>,
        /// **未完成**的响应为何提前停下——`max_output_tokens` 或
        /// `content_filter`——光看 `incomplete` 状态是看不出来的
        /// （`docs/architecture/unfinished-replies.md`）。
        reason: Option<String>,
        /// 响应里的 reasoning 条目，若最后一帧带着它们。
        reasoning_items: Option<Vec<Value>>,
    },
    /// 服务端在流内宣告本次响应失败。
    Failed(String),
    /// 本客户端用不上的帧（这种帧很多）。
    Ignored,
}

/// 帧的 `delta` 字符串，缺省为 `""`。
fn delta_of(frame: &Value) -> String {
    frame
        .get("delta")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// 帧的 `output_index`，转成槽位；缺失或放不进 `usize` 时为 `None`。
fn slot_of(frame: &Value) -> Option<usize> {
    usize::try_from(frame.get("output_index").and_then(Value::as_u64)?).ok()
}

/// 帧点名的 `item`，且它确实是 `kind` 类型。
fn item_named<'v>(frame: &'v Value, kind: &str) -> Option<&'v Value> {
    let item = frame.get("item")?;
    (item.get("type").and_then(Value::as_str) == Some(kind)).then_some(item)
}

/// 分类一帧 `data:` 载荷。
#[must_use]
pub fn parse_event(data: &str) -> ResponseEvent {
    let Ok(frame) = serde_json::from_str::<Value>(data) else {
        return ResponseEvent::Ignored;
    };
    let kind = frame
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "response.output_text.delta" => ResponseEvent::Text(delta_of(&frame)),
        // 两种拼写都会出现：有模型流式输出推理*摘要*，也有模型直接输出推理
        // 正文。
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            ResponseEvent::Reasoning(delta_of(&frame))
        }
        "response.function_call_arguments.delta" => ResponseEvent::ToolFragment {
            slot: slot_of(&frame),
            delta: delta_of(&frame),
        },
        "response.output_item.added" => tool_opening(&frame),
        "response.output_item.done" => finished_item(&frame),
        "response.completed" | "response.incomplete" => terminal_frame(frame.get("response")),
        "response.failed" | "error" => ResponseEvent::Failed(failure_text(&frame, data)),
        _ => ResponseEvent::Ignored,
    }
}

/// `output_item.added` 帧：新开的 `function_call` 条目叫什么。
fn tool_opening(frame: &Value) -> ResponseEvent {
    let Some(name) = item_named(frame, "function_call")
        .and_then(|item| item.get("name"))
        .and_then(Value::as_str)
    else {
        return ResponseEvent::Ignored;
    };
    ResponseEvent::ToolOpened {
        slot: slot_of(frame),
        name: name.to_owned(),
    }
}

/// `output_item.done` 帧：reasoning 条目原样收下，`function_call` 条目变成
/// 一次完整的调用。
fn finished_item(frame: &Value) -> ResponseEvent {
    if let Some(reasoning) = item_named(frame, "reasoning") {
        return ResponseEvent::ReasoningItem(reasoning.clone());
    }
    let Some(item) = item_named(frame, "function_call") else {
        return ResponseEvent::Ignored;
    };
    ResponseEvent::ToolCall {
        slot: slot_of(frame),
        call: call_from_item(item),
    }
}

/// 终止帧里 `response` 对应的 [`ResponseEvent::Completed`]。
fn terminal_frame(response: Option<&Value>) -> ResponseEvent {
    let field = |name: &str| response.and_then(|body| body.get(name));
    let reason = field("incomplete_details")
        .and_then(|details| details.get("reason"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let reasoning_items = field("output")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.get("type").and_then(Value::as_str) == Some("reasoning"))
                .cloned()
                .collect::<Vec<_>>()
        })
        .filter(|items: &Vec<Value>| !items.is_empty());
    ResponseEvent::Completed {
        usage: response.and_then(usage_from),
        status: field("status").and_then(Value::as_str).map(str::to_owned),
        reason,
        reasoning_items,
    }
}

/// 一轮 Responses 流式产生的调用，以及每个调用已经发过什么——这样每个
/// [`ToolCallFragment`] 都用同一个键指向自己的调用，而已完成的条目只补发
/// 先前帧没发过的部分：条目从未宣告开始时补名字，参数一段都没流式到达时
/// 补参数（`docs/ui/write-streaming.md`）。无论哪种情况，预览都拿到完整
/// 调用，而计数对每一部分恰好记一次。
///
/// 服务端给了 `output_index` 时按键归并。没给时，条目是逐个产生的：所以
/// *续写*某个调用的帧属于最新的未完成调用，而*新开*调用的帧拿到一个比其
/// 他调用都大的键。
#[derive(Debug, Default)]
pub struct ToolStreams {
    tracks: Vec<Track>,
}

/// 一轮 [`ToolStreams`] 中某个调用目前发过的内容。
#[derive(Debug)]
struct Track {
    /// 它的各片段携带的 [`ToolCallFragment::index`]。
    key: usize,
    /// 条目开始时的名字已经发送。
    announced: bool,
    /// 至少一段参数增量已经流出。
    streaming: bool,
    /// 它的 `output_item.done` 已经落地。
    done: bool,
}

impl ToolStreams {
    /// 调用的条目开始了，报出工具名：返回点名的那一片；名字为空或已经发过
    /// 时返回 `None`。
    pub fn opened(&mut self, slot: Option<usize>, name: &str) -> Option<ToolCallFragment> {
        let at = self.locate(slot, false);
        let track = &mut self.tracks[at];
        if name.is_empty() || track.announced {
            return None;
        }
        track.announced = true;
        Some(ToolCallFragment {
            index: track.key,
            name: name.to_owned(),
            arguments: String::new(),
        })
    }

    /// 调用参数的一小段。
    pub fn fragment(&mut self, slot: Option<usize>, delta: String) -> ToolCallFragment {
        let at = self.locate(slot, true);
        let track = &mut self.tracks[at];
        track.streaming = true;
        ToolCallFragment {
            index: track.key,
            name: String::new(),
            arguments: delta,
        }
    }

    /// 一个调用完成了：返回携带此前帧没发过的那些部分的一片；全都发过则
    /// 返回 `None`。
    pub fn finished(
        &mut self,
        slot: Option<usize>,
        request: &ToolCallRequest,
    ) -> Option<ToolCallFragment> {
        let at = self.locate(slot, true);
        let track = &mut self.tracks[at];
        let owed = ToolCallFragment {
            index: track.key,
            name: if track.announced {
                String::new()
            } else {
                request.name.clone()
            },
            arguments: if track.streaming {
                String::new()
            } else {
                request.arguments.clone()
            },
        };
        track.announced = true;
        track.streaming = true;
        track.done = true;
        if owed.name.is_empty() && owed.arguments.is_empty() {
            return None;
        }
        Some(owed)
    }

    /// 帧属于哪个调用，不存在就新建：有 `slot` 时找同键的；没有时，若该帧
    /// `continues` 某个调用则取最新的未完成者，否则新建一个键更大的调用。
    fn locate(&mut self, slot: Option<usize>, continues: bool) -> usize {
        let existing = match slot {
            Some(key) => self.tracks.iter().position(|track| track.key == key),
            None if continues => self.tracks.iter().rposition(|track| !track.done),
            None => None,
        };
        if let Some(at) = existing {
            return at;
        }
        let key = slot.unwrap_or_else(|| {
            self.tracks
                .iter()
                .map(|track| track.key.saturating_add(1))
                .max()
                .unwrap_or(0)
        });
        self.tracks.push(Track {
            key,
            announced: false,
            streaming: false,
            done: false,
        });
        self.tracks.len() - 1
    }
}

/// 已完成的 `function_call` 条目转成 [`ToolCallRequest`]。
fn call_from_item(item: &Value) -> ToolCallRequest {
    let field = |name: &str, fallback: &str| {
        item.get(name)
            .and_then(Value::as_str)
            .unwrap_or(fallback)
            .to_owned()
    };
    ToolCallRequest {
        // `call_id` 才是 `function_call_output` 回链用的键；条目自己的 `id`
        // 是另一回事（在 `store: false` 下也不值得关心）。
        id: field("call_id", ""),
        name: field("name", ""),
        arguments: field("arguments", "{}"),
    }
}

/// 失败帧里的消息，无论嵌套几层。取不到就退回整个载荷，而不是给一个空的
/// 原因。
fn failure_text(frame: &Value, data: &str) -> String {
    let error = frame
        .get("response")
        .and_then(|body| body.get("error"))
        .or_else(|| frame.get("error"));
    let message = error.and_then(|error| {
        error
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| error.as_str())
    });
    match message {
        Some(text) if !text.trim().is_empty() => text.to_owned(),
        _ => data.to_owned(),
    }
}

/// 从已完成的响应里取本轮 token 用量。各计数的名字与 Chat Completions 不同
/// （`input_tokens` / `output_tokens`），缓存与推理明细嵌在下层。
fn usage_from(response: &Value) -> Option<TokenUsage> {
    let usage = response.get("usage")?;
    let plain = |field: Option<&Value>| field.and_then(Value::as_u64).unwrap_or(0);
    let nested =
        |section: &str, field: &str| plain(usage.get(section).and_then(|body| body.get(field)));
    Some(TokenUsage {
        input: plain(usage.get("input_tokens")),
        output: plain(usage.get("output_tokens")),
        cached: nested("input_tokens_details", "cached_tokens"),
        // 本 API 把它与 `cached_tokens` 并列上报，而 Chat Completions 留给
        // Anthropic 风格的别名。
        cache_write: nested("input_tokens_details", "cache_write_tokens"),
        reasoning: nested("output_tokens_details", "reasoning_tokens"),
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
            role: "assistant".to_owned(),
            content: MessageContent::Text(content.to_owned()),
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
        // 这几个缺任何一个都是 400，而报错不会说缺的是谁。
        assert_eq!(payload["stream"], json!(true));
        assert_eq!(payload["store"], json!(false));
        assert!(payload.get("instructions").is_some(), "always present");
        // 另外，Chat Completions 自己的字段名一个都不许留下。
        assert!(payload.get("stream_options").is_none());
        assert!(payload.get("messages").is_none());
    }

    #[test]
    fn the_system_prompt_is_hoisted_into_instructions() {
        let conversation = [
            ChatMessage::system("be helpful"),
            user("hi"),
            ChatMessage::system("also be brief"),
        ];
        let (instructions, input) = build_input(&conversation);
        assert_eq!(instructions, "be helpful\n\nalso be brief");
        assert_eq!(input.len(), 1, "no system item survives in the input array");
        assert_eq!(input[0]["role"], "user");
    }

    #[test]
    fn user_text_is_an_input_text_part() {
        // Chat Completions 的 `text` 拼写在这里会被拒。
        let (_, input) = build_input(&[user("hello")]);
        let part = &input[0]["content"][0];
        assert_eq!(input[0]["type"], "message");
        assert_eq!(part["type"], "input_text");
        assert_eq!(part["text"], "hello");
    }

    #[test]
    fn an_image_part_becomes_a_flat_input_image_url() {
        // Chat Completions 把 URL 包在 `image_url: {url}` 里；这里 URL 就是值。
        let image = ChatMessage {
            role: "user".to_owned(),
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
        let (_, input) = build_input(&[image]);
        let parts = input[0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["type"], "input_text");
        assert_eq!(parts[1]["type"], "input_image");
        assert_eq!(parts[1]["image_url"], "data:image/png;base64,AAA");
    }

    #[test]
    fn a_tool_round_becomes_a_function_call_item_and_its_output_item() {
        let call = ToolCallSpec::function("call_1", "bash", r#"{"command":"ls"}"#);
        let assistant = assistant_saying("running it", vec![call]);
        let output = ChatMessage {
            role: "tool".to_owned(),
            content: MessageContent::Text("a.txt".to_owned()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: Some("call_1".to_owned()),
        };
        let (_, input) = build_input(&[user("ls"), assistant, output]);
        assert_eq!(input.len(), 4, "user, assistant text, the call, its output");
        assert_eq!(input[1]["type"], "message");
        assert_eq!(input[1]["content"][0]["type"], "output_text");
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[2]["name"], "bash");
        assert_eq!(input[2]["call_id"], "call_1");
        assert_eq!(input[2]["arguments"], r#"{"command":"ls"}"#);
        assert_eq!(input[3]["type"], "function_call_output");
        assert_eq!(input[3]["call_id"], "call_1");
        assert_eq!(input[3]["output"], "a.txt");
    }

    #[test]
    fn an_assistant_round_that_only_called_tools_carries_no_empty_message() {
        // 空的 content 数组在这里是 400，而 Chat Completions 能容忍 `""`。
        let only_call = assistant_saying("", vec![ToolCallSpec::function("c", "bash", "{}")]);
        let (_, input) = build_input(&[only_call]);
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["type"], "function_call");
    }

    #[test]
    fn tool_specs_are_flattened_out_of_their_function_object() {
        let specs = zeroth_tools::tool_specs();
        let flat = responses_tools(&specs);
        assert_eq!(flat.len(), specs.len());
        let first = &flat[0];
        assert_eq!(first["type"], "function");
        assert_eq!(first["name"], "bash", "the name is top-level now");
        assert!(first.get("function").is_none(), "and never nested");
        assert!(first["parameters"].is_object());
        assert_eq!(first["strict"], json!(false));
    }

    #[test]
    fn a_provider_drops_the_fields_its_server_refuses_here_too() {
        // `drop_params` 属于供应商，与线上格式无关
        // （docs/providers/user-providers.md）。
        let mut cfg = ModelConfig::fallback();
        cfg.cache_key = Some("k".to_owned());
        cfg.drop_params = vec!["prompt_cache_key".to_owned(), "model".to_owned()];
        let payload = build_payload(&cfg, &[], &[user("hi")]);
        assert!(payload.get("prompt_cache_key").is_none(), "{payload}");
        assert_eq!(payload["model"], json!("gpt-4o-mini"), "never dropped");
    }

    #[test]
    fn offering_tools_asks_for_parallel_calls_and_omitting_them_sends_neither_field() {
        let cfg = ModelConfig::fallback();
        let payload = build_payload(&cfg, &zeroth_tools::tool_specs(), &[user("hi")]);
        assert_eq!(payload["parallel_tool_calls"], json!(true));
        assert_eq!(payload["tool_choice"], "auto");
        let bare = build_payload(&cfg, &[], &[user("hi")]);
        assert!(bare.get("tools").is_none());
        assert!(bare.get("tool_choice").is_none());
    }

    #[test]
    fn the_payload_carries_a_conservative_output_cap() {
        let cfg = ModelConfig::fallback();
        let default_cap = build_payload(&cfg, &[], &[user("hi")]);
        assert_eq!(
            default_cap["max_output_tokens"],
            json!(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS)
        );

        let mut tiny = ModelConfig::fallback();
        tiny.max_output = Some(8_000);
        let capped = build_payload(&tiny, &[], &[user("hi")]);
        assert_eq!(capped["max_output_tokens"], json!(8_000));
    }

    #[test]
    fn a_reasoning_item_is_captured_and_replayed_before_the_call() {
        let reasoning = json!({
            "type": "reasoning",
            "id": "rs_1",
            "summary": [],
            "encrypted_content": "opaque-fixture"
        });
        let done = json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": reasoning
        })
        .to_string();
        assert_eq!(
            parse_event(&done),
            ResponseEvent::ReasoningItem(reasoning.clone())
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
            replay: crate::wire::ReasoningReplay::ResponsesItems(vec![reasoning].into()),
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
        assert_eq!(payload["reasoning"]["summary"], "auto");
        assert_eq!(payload["reasoning"]["effort"], "high");
        // `Off` 完全不发 reasoning 字段：本 API 没有 `enabled: false`，
        // 凭空造一个就是 400。
        cfg.thinking = Some(ThinkingMode::Off);
        let off = build_payload(&cfg, &[], &[user("hi")]);
        assert!(off.get("reasoning").is_none());
    }

    // --- 事件流 -----------------------------------------------------------

    #[test]
    fn a_text_delta_is_reply_text() {
        let frame = r#"{"type":"response.output_text.delta","delta":"Hi"}"#;
        assert_eq!(parse_event(frame), ResponseEvent::Text("Hi".to_owned()));
    }

    #[test]
    fn both_reasoning_deltas_are_reasoning() {
        let kinds = [
            "response.reasoning_summary_text.delta",
            "response.reasoning_text.delta",
        ];
        for kind in kinds {
            let frame = format!(r#"{{"type":"{kind}","delta":"why"}}"#);
            assert_eq!(
                parse_event(&frame),
                ResponseEvent::Reasoning("why".to_owned()),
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
        // 帧里没有 `output_index`，排空时按顺序编号。
        assert_eq!(slot, None);
        // 回链靠 `call_id`，不是条目自己的 `id`。
        assert_eq!(call.name, "bash");
        assert_eq!(call.id, "call_abc");
        assert_eq!(call.arguments, r#"{"command":"ls"}"#);
    }

    #[test]
    fn a_finished_message_item_is_not_a_tool_call() {
        let frame = r#"{"type":"response.output_item.done","item":{"type":"message","id":"m"}}"#;
        assert_eq!(parse_event(frame), ResponseEvent::Ignored);
    }

    #[test]
    fn argument_fragments_surface_under_their_output_index() {
        let frame =
            r#"{"type":"response.function_call_arguments.delta","output_index":3,"delta":"{\"c"}"#;
        let expected = ResponseEvent::ToolFragment {
            slot: Some(3),
            delta: "{\"c".to_owned(),
        };
        assert_eq!(parse_event(frame), expected);
    }

    #[test]
    fn an_opening_function_call_item_names_its_call() {
        // 名字过去只在完成的条目里才出现，来不及预览正在生成的调用
        // （docs/ui/write-streaming.md）。
        let frame = r#"{"type":"response.output_item.added","output_index":2,"item":{"type":"function_call","id":"fc_1","call_id":"call_a","name":"write","arguments":""}}"#;
        let expected = ResponseEvent::ToolOpened {
            slot: Some(2),
            name: "write".to_owned(),
        };
        assert_eq!(parse_event(frame), expected);
    }

    fn call(name: &str, arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "call_1".into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    #[test]
    fn a_call_is_named_once_however_often_its_item_says_so() {
        let mut streams = ToolStreams::default();
        let named = streams.opened(Some(4), "write");
        assert_eq!(
            named.map(|piece| piece.name),
            Some("write".to_owned()),
            "the opening names the call"
        );
        assert_eq!(streams.opened(Some(4), "write"), None);
        let done = streams.finished(Some(4), &call("write", "{}"));
        assert_eq!(
            done,
            Some(ToolCallFragment {
                index: 4,
                name: String::new(),
                arguments: "{}".to_owned(),
            }),
            "the finished item still owes its arguments, never the name"
        );
    }

    #[test]
    fn a_piece_with_no_output_index_never_joins_a_call_that_finished() {
        // 服务端既不给索引也不给开始条目：调用的条目一旦完成，下一片就属于
        // 下一个调用——它的完成条目只补名字，不再补参数。
        let mut streams = ToolStreams::default();
        let first = streams.fragment(None, "{}".to_owned());
        streams.finished(None, &call("read", "{}"));
        let second = streams.fragment(None, "{\"a\"".to_owned());
        assert_ne!(first.index, second.index);
        let expected = ToolCallFragment {
            index: second.index,
            name: "bash".to_owned(),
            arguments: String::new(),
        };
        assert_eq!(
            streams.finished(None, &call("bash", "{\"a\"}")),
            Some(expected)
        );
    }

    #[test]
    fn a_completed_response_carries_the_rounds_usage() {
        // 线上 `response.completed` 的真实形状。
        let frame = r#"{"type":"response.completed","response":{"status":"completed","usage":{
            "input_tokens":100,"input_tokens_details":{"cached_tokens":40,"cache_write_tokens":7},
            "output_tokens":20,"output_tokens_details":{"reasoning_tokens":12},
            "total_tokens":120}}}"#;
        let ResponseEvent::Completed { usage, status, .. } = parse_event(frame) else {
            panic!("expected completion");
        };
        let usage = usage.expect("usage present");
        // 名字与 Chat Completions 不同，含义相同。
        assert_eq!((usage.input, usage.output), (100, 20));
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
        assert_eq!(reason.as_deref(), Some("max_output_tokens"));
        assert_eq!(status.as_deref(), Some("incomplete"));
        // 正常结束的响应没有原因可给。
        let done = r#"{"type":"response.completed","response":{"status":"completed"}}"#;
        let ResponseEvent::Completed { reason, .. } = parse_event(done) else {
            panic!("expected completion");
        };
        assert_eq!(reason, None);
    }

    #[test]
    fn a_completion_without_usage_still_ends_the_stream() {
        let frame = r#"{"type":"response.completed","response":{}}"#;
        let ResponseEvent::Completed { usage, .. } = parse_event(frame) else {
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
            let expected = ResponseEvent::Failed("rate limited".to_owned());
            assert_eq!(parse_event(frame), expected, "{frame}");
        }
    }

    #[test]
    fn a_failure_with_no_message_reports_the_payload_rather_than_nothing() {
        let frame = r#"{"type":"response.failed","response":{}}"#;
        assert_eq!(parse_event(frame), ResponseEvent::Failed(frame.to_owned()));
    }

    #[test]
    fn the_many_frames_this_client_has_no_use_for_are_skipped() {
        let frames = [
            r#"{"type":"response.created","response":{}}"#,
            r#"{"type":"response.in_progress"}"#,
            r#"{"type":"response.output_item.added","item":{"type":"message"}}"#,
            r#"{"type":"response.content_part.added"}"#,
            "not json",
            "",
        ];
        for frame in frames {
            assert_eq!(parse_event(frame), ResponseEvent::Ignored, "{frame}");
        }
    }

    #[test]
    fn the_request_borrows_a_pictures_bytes_rather_than_copying_them() {
        // 类型化请求的意义所在（`docs/architecture/memory.md`）：`input_image`
        // 片段的 URL 就是会话里唯一那份共享编码。
        let url = zeroth_model::types::AttachmentUrl::from("data:image/png;base64,AAAA");
        let conversation = [ChatMessage::with_parts(
            "user",
            vec![ContentPart::text("look"), ContentPart::image(url.clone())],
        )];
        let (_, input) = separate(&conversation);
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
        // 线上的 fast mode（docs/providers/fast-mode.md）：档位 id 放顶层，
        // 与 `reasoning` 并列；standard 则什么都不发——那是后端自己的默认
        // 值，而不是一个还得被告知的 `"default"`。
        let mut cfg = ModelConfig::fallback();
        cfg.service_tier = Some("priority".to_owned());
        let fast = build_payload(&cfg, &[], &[user("hi")]);
        assert_eq!(fast["service_tier"], "priority");
        cfg.service_tier = None;
        let standard = build_payload(&cfg, &[], &[user("hi")]);
        assert!(standard.get("service_tier").is_none());
    }
}
