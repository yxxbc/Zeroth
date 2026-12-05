//! The wire vocabulary every provider speaks: the chat message shape, the
//! content parts, the tool-call spec, the cache-control header and the error
//! a request returns.

use crate::config::ModelConfig;
use crate::tool_arguments::ToolArguments;
use crate::util::{error_chain_message, host_label, transport_message, truncate_chars};
use zeroth_model::types::AttachmentUrl;
/// One message in a chat-completion request.
///
/// The base shape is `{role, content}`; two optional fields carry the
/// tool-calling turn (see `docs/tools/tools.md`), both `skip_serializing_if`-guarded
/// so an ordinary system/user/assistant message serializes byte-for-byte as
/// before:
/// - `tool_calls` — on an **assistant** message, the function calls the model
///   requested (echoed back verbatim so the provider can pair the results);
/// - `tool_call_id` — on a **`role:"tool"`** message, which call this output
///   answers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: MessageContent,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Ephemeral provider data; it never enters the common wire or session log.
    #[doc(hidden)]
    #[serde(skip)]
    pub provider_reasoning: Option<ProviderReasoning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// 某条 route 签发的 reasoning 数据；只存在于内存中的 assistant 消息旁，
/// 从不进入公共 wire 或 session 日志。
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderReasoning {
    pub route: ReasoningRoute,
    pub replay: ReasoningReplay,
}

/// reasoning 数据由哪条 route 签发。Chat 用已验证的
/// [`ChatReasoningRoute`]（同 route 才回放）；Anthropic / Responses 用
/// provider + base + model 的三元组。
#[derive(Clone, PartialEq, Eq)]
pub enum ReasoningRoute {
    Chat(ChatReasoningRoute),
    Anthropic(ReasoningRouteKey),
    Responses(ReasoningRouteKey),
}

/// Anthropic / Responses 的 route key：同一 provider、同一 base、同一
/// wire model 才允许回放。
#[derive(Clone, PartialEq, Eq)]
pub struct ReasoningRouteKey {
    pub provider: String,
    pub api_base: String,
    pub model: String,
}

impl ReasoningRouteKey {
    #[must_use]
    pub fn for_config(cfg: &ModelConfig) -> Self {
        Self {
            provider: cfg.provider_id.clone(),
            api_base: cfg.api_base.trim_end_matches('/').to_string(),
            model: cfg.model.clone(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum ReasoningReplay {
    Text(std::sync::Arc<str>),
    Details(std::sync::Arc<[serde_json::Value]>, usize),
    /// Anthropic Messages 的 `thinking` / `redacted_thinking` 块，含
    /// signature；工具轮必须原样回传。
    AnthropicBlocks(std::sync::Arc<[AnthropicThinkingBlock]>),
    /// Responses API 的 reasoning item（含 `encrypted_content`），工具轮
    /// 必须原样回传。
    ResponsesItems(std::sync::Arc<[serde_json::Value]>),
}

/// 一个 Anthropic thinking 块。`Thinking` 带 signature；`Redacted` 是
/// API 返回的加密块，原样回传。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnthropicThinkingBlock {
    Thinking { thinking: String, signature: String },
    Redacted { data: String },
}

impl AnthropicThinkingBlock {
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        match self {
            Self::Thinking {
                thinking,
                signature,
            } => thinking.len().saturating_add(signature.len()),
            Self::Redacted { data } => data.len(),
        }
    }
}

impl ProviderReasoning {
    pub fn retained_bytes(&self) -> usize {
        match &self.replay {
            ReasoningReplay::Text(text) => text.len(),
            ReasoningReplay::Details(_, bytes) => *bytes,
            ReasoningReplay::AnthropicBlocks(blocks) => {
                blocks.iter().fold(0usize, |size, block| {
                    size.saturating_add(block.retained_bytes())
                })
            }
            ReasoningReplay::ResponsesItems(items) => items
                .iter()
                .map(|item| item.to_string().len())
                .fold(0usize, usize::saturating_add),
        }
    }
}

impl std::fmt::Debug for ProviderReasoning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderReasoning").finish_non_exhaustive()
    }
}

/// 记录当前配置的 provider、规范化后的接口地址与原始模型名；不再限制于
/// 白名单模型，让所有 Chat Completions 路由都能同路由回放推理状态。
#[derive(Clone, PartialEq, Eq)]
pub struct ChatReasoningRoute {
    provider: String,
    endpoint: String,
    wire_model: String,
}

impl ChatReasoningRoute {
    pub fn for_config(cfg: &ModelConfig) -> Option<Self> {
        let route = cfg.chat_route()?;
        Some(Self {
            provider: route.provider.to_string(),
            endpoint: route.endpoint.trim_end_matches('/').to_string(),
            wire_model: route.model.to_string(),
        })
    }
}

/// One entry of an assistant message's `tool_calls` array — the Chat
/// Completions `{"id","type":"function","function":{"name","arguments"}}`
/// shape. `arguments` is the raw JSON string the model emitted.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ToolCallSpec {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

impl ToolCallSpec {
    /// A function tool call echoed back to the provider.
    #[must_use]
    pub fn function(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind: "function".to_string(),
            function: FunctionCall {
                name: name.into(),
                arguments: ToolArguments::from(arguments.into()),
            },
        }
    }
}

/// A chat message's content: the classic plain string, or the multimodal
/// parts array a vision request uses (text + `data:`-URL images). `untagged`
/// so `Text` serializes as a bare JSON string — the shape every
/// OpenAI-compatible endpoint accepts — and only image-carrying messages pay
/// the array form. See `docs/architecture/context.md`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

/// One element of a multimodal content array — OpenAI's
/// `{"type": "text", …}` / `{"type": "image_url", …}` shape.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text {
        text: String,
        /// A prompt-caching breakpoint (`docs/providers/prompt-caching.md`), set on the
        /// round's copy of the messages by `cache::apply_cache_breakpoints`
        /// for the models that need one; absent — and unserialized — on
        /// every other part.
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    ImageUrl {
        image_url: ImageUrl,
    },
}

/// The `cache_control: {"type": "ephemeral"}` marker an explicit-caching
/// provider reads a breakpoint from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub kind: &'static str,
}

impl CacheControl {
    /// The one marker the providers define.
    pub const EPHEMERAL: Self = Self { kind: "ephemeral" };
}

impl ContentPart {
    #[must_use]
    pub fn text(t: impl Into<String>) -> Self {
        Self::Text {
            text: t.into(),
            cache_control: None,
        }
    }

    #[must_use]
    pub fn image(url: impl Into<AttachmentUrl>) -> Self {
        Self::ImageUrl {
            image_url: ImageUrl { url: url.into() },
        }
    }
}

impl ChatMessage {
    #[must_use]
    pub fn new(role: &str, c: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: MessageContent::Text(c.into()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: None,
        }
    }

    /// A multimodal message — a text part plus image parts (vision).
    #[must_use]
    pub fn with_parts(role: &str, parts: Vec<ContentPart>) -> Self {
        Self {
            role: role.into(),
            content: MessageContent::Parts(parts),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: None,
        }
    }

    /// An assistant message that requested tool calls (its `content` may be
    /// empty when the model only called tools). Echoed back so the provider
    /// can pair each `role:"tool"` result to its call (see `docs/tools/tools.md`).
    #[must_use]
    pub fn assistant_tool_calls(text: impl Into<String>, tool_calls: Vec<ToolCallSpec>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: MessageContent::Text(text.into()),
            tool_calls,
            provider_reasoning: None,
            tool_call_id: None,
        }
    }

    /// A `role:"tool"` result message answering the call `tool_call_id`.
    #[must_use]
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_string(),
            content: MessageContent::Text(content.into()),
            tool_calls: Vec::new(),
            provider_reasoning: None,
            tool_call_id: Some(tool_call_id.into()),
        }
    }

    #[must_use]
    pub fn system(c: impl Into<String>) -> Self {
        Self::new("system", c)
    }

    #[must_use]
    pub fn user(c: impl Into<String>) -> Self {
        Self::new("user", c)
    }

    #[must_use]
    pub fn assistant(c: impl Into<String>) -> Self {
        Self::new("assistant", c)
    }
}

/// A failure talking to a provider. [`std::fmt::Display`] gives the user-facing
/// message surfaced as a red `StreamEvent::Error`.
#[derive(Debug)]
pub enum LlmError {
    /// A transport failure on a connection that **was** made — a stall past the
    /// per-operation timeout, a reset mid-exchange, a body read that failed.
    Http(String),
    /// No connection could be made to `host` at all: the name would not
    /// resolve, the TCP connect was refused or timed out, the TLS handshake
    /// failed, or the proxy in front of it could not be reached. The machine
    /// is offline, or the host is — and the retry policy *waits* for it
    /// rather than spending its bounded budget (`docs/providers/offline.md`). `host` is
    /// the host (and non-default port) the request was for; `message` the
    /// transport's own account, cause chain included.
    Unreachable { host: String, message: String },
    /// A non-2xx HTTP response, with the provider's error body.
    Api { status: u16, body: String },
    /// The response body didn't match the expected shape.
    Decode(String),
    /// The request was cancelled (the user interrupted or closed the picker).
    Cancelled,
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(e) => write!(f, "request failed: {e}"),
            Self::Unreachable { host, message } => write!(f, "could not reach {host}: {message}"),
            Self::Api { status, body } => {
                let body = body.trim();
                if body.is_empty() {
                    write!(f, "provider returned HTTP {status}")
                } else {
                    // Keep the surfaced error to one tidy line.
                    let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
                    let flat = truncate_chars(&flat, 300);
                    // Status 0 is a failure reported inside a 200 stream,
                    // which has no status of its own to name.
                    if *status == 0 {
                        write!(f, "{flat}")
                    } else {
                        write!(f, "HTTP {status}: {flat}")
                    }
                }
            }
            Self::Decode(e) => write!(f, "could not decode the response: {e}"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for LlmError {}

impl LlmError {
    /// Classify a failed `reqwest` send at the one seam that still has the
    /// typed error: a connection-level failure (`is_connect` — DNS, TCP, TLS,
    /// the connect timeout, an unreachable proxy) is [`Unreachable`], naming
    /// the host the request was for; anything else is a plain [`Http`]. Both
    /// carry the error's **whole cause chain**: `reqwest`'s own `Display` stops
    /// at `error sending request for url (…)`, and the part a user can act on
    /// (`Connection refused`, `failed to lookup address information`) is two
    /// sources down. See `docs/providers/offline.md`.
    ///
    /// [`Unreachable`]: LlmError::Unreachable
    /// [`Http`]: LlmError::Http
    pub fn transport(error: &reqwest::Error) -> Self {
        let message = transport_message(error);
        if error.is_connect() {
            let host = error
                .url()
                .map_or_else(|| "the provider".to_string(), host_label);
            return Self::Unreachable { host, message };
        }
        Self::Http(message)
    }

    /// A failed read of a response body: the `io::Error` the blocking client
    /// wraps its own error in, the cause — a reset, a stream closed early —
    /// further down. Always [`Http`](LlmError::Http): the connection existed,
    /// so there is nothing to wait for; the message walks the chain the way
    /// [`transport`](Self::transport) does for a send.
    pub fn body_read(error: &std::io::Error) -> Self {
        Self::Http(error_chain_message(error))
    }
}

pub type Result<T> = std::result::Result<T, LlmError>;

/// The `function` object of a [`ToolCallSpec`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: ToolArguments,
}

/// The `image_url` object of an image part. `url` is a base64 `data:` URL —
/// the attachment is embedded, never fetched — held by reference: it is the
/// session's one encoding of the picture ([`AttachmentUrl`]), which every
/// copy of the messages shares rather than duplicating megabytes of base64
/// per round (`docs/architecture/memory.md`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ImageUrl {
    pub url: AttachmentUrl,
}
