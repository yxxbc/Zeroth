//! 兼容 OpenAI 的流式客户端。
//!
//! 与任何接受 `/chat/completions` 形状的对端通信（OpenAI、OpenRouter、
//! Groq、Together、Sambanova、Ollama、……）。endpoint/payload 构建器和
//! SSE 帧解析都是纯函数并有单元测试；[`OpenAiClient::stream_chat`] 是
//! 边界，负责发起阻塞请求并将其排空。见 `docs/providers/llm.md`。

use std::borrow::Cow;
use std::io::Read;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use super::body::{BodyReader, BodySource, streamed_request};
use super::{ChatMessage, LlmError, Result};
use crate::config::ModelConfig;
use crate::thinking::ThinkingSplitter;
use zeroth_model::cancel::CancelToken;
use zeroth_model::events::{TokenUsage, ToolCallFragment};
use zeroth_model::tools::ToolCallRequest;

/// HTTP 客户端的每次操作 deadline（见 [`crate::util::http_client`]）：它
/// 约束整个 send/header 交换 —— 连接、上传请求体、等待响应头 ——
/// 以及每次单独的 body 读取。这是一个**停滞检测器**，而不是取消唤醒
/// （排空按自己的 `CANCEL_POLL_INTERVAL` 节奏轮询 [`CancelToken`]），
/// 因此设置得比较宽裕：一个 vision 请求会上传数 MB 的 base64 `data:`
/// URL，而繁忙的 provider 可能在第一个 header 之前或 token 之间停留
/// 远超任何敏捷的 deadline。它的前身 —— 一个 3 秒的
/// `STREAM_OP_TIMEOUT` 兼作取消唤醒 —— 恰好让那些请求失败：
/// 一张粘贴的图片其上传无法在 3 秒内完成，于是把整个重试预算
/// 花在反复撞同一堵墙上；而缓慢的 header 交换会在正常 turn 开始
/// 几秒后闪现虚假的 `retrying n/3` 计数。
///
/// `/models` 获取（[`crate::models::fetch_models`]）刻意共享
/// 这个确切的 deadline：[`crate::util::http_client`] 为每个
/// **timeout** 缓存一个客户端，因此仅给 models 用的 deadline 会在
/// chat 客户端旁边再建一整套客户端栈 —— 它自己的阻塞 runtime 线程、
/// 连接池和 TLS 配置 —— 并在进程整个生命周期内持有。一个 timeout 意味着
/// 一个客户端：`/model` 和 chat turn 使用同一个池，picker 的
/// 获取会预热下一次 turn 复用的连接。
pub const NET_OP_TIMEOUT: Duration = Duration::from_secs(120);

/// transport channel 安静时，[`drain_stream`] 多久醒来一次轮询
/// [`CancelToken`] —— 即 Esc 中断/退出的确认延迟，与
/// `retry::sleep_cancellable` 的时间片一致。
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// 每个 SSE 帧都会向调用方呈现一个拆分后的 delta：可见的响应
/// 文本和（隐藏的）推理文本，已由 [`ThinkingSplitter`] 分离，
/// 加上本帧流式传输的工具调用片段 —— 每个都位于其所属调用的
/// slot 之下，这样调用方可以像统计推理一样统计模型*生成*调用
/// 所花的 token（`docs/ui/status-indicator.md`），并在 `write` 的内容
/// 仍在到达时预览它（`docs/ui/write-streaming.md`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delta {
    pub response: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCallFragment>,
}

/// 一个完成的流产生了什么：累积的文本/推理，模型请求的工具
/// 调用（纯回答时为空），provider 报告的 `finish_reason`，以及当
/// 最后一帧携带真实 token 用量时 provider 的用量
/// （`stream_options.include_usage` ——
/// 后端将其作为 [`zeroth_model::events::StreamEvent::Usage`] 转发）。
/// 后端检查 `tool_calls` 来决定是否运行工具并再次循环
/// （见 `docs/tools/tools.md`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamOutcome {
    pub text: crate::thinking::ChatStreamResult,
    pub tool_calls: Vec<ToolCallRequest>,
    pub finish_reason: Option<String>,
    pub usage: Option<TokenUsage>,
    // OpenRouter 的 blocks 不是 splitter 返回的可见文本。
    pub chat_reasoning_details: Option<crate::chat_reasoning::ReasoningDetails>,
    /// Anthropic 的 thinking / redacted_thinking 原始块（含 signature）。
    pub anthropic_thinking: Option<Vec<crate::wire::AnthropicThinkingBlock>>,
    /// Responses API 的 reasoning item（含 encrypted_content）。
    pub responses_reasoning: Option<Vec<serde_json::Value>>,
}

/// 流为什么结束，用 crate 自己的术语 —— 每种 wire 对每个原因的拼写都
/// 折叠为一，因此无论 provider 怎么称呼它，agent loop 只问一个问题
/// （`docs/architecture/unfinished-replies.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// 模型结束了它的回复 —— 或者 provider 根本没有给出原因。
    Finished,
    /// provider 在模型完成回复之前于输出 token 上限处停止了它：
    /// Chat Completions 和 Ollama 的 `length`、Anthropic 的
    /// `max_tokens`、Responses API 的 `max_output_tokens`。
    OutputCap,
    /// 回复填满了模型的整个 context window（Anthropic 的
    /// `model_context_window_exceeded`）。
    ContextWindow,
    /// 内容过滤器停止了回复（`content_filter`）。
    ContentFilter,
}

impl StreamOutcome {
    /// 这个流为什么结束（[`StopReason`]），从 `finish_reason` 不区分大小写地
    /// 读取 —— shim 可能透传 provider 自己的 `MAX_TOKENS`。未知或缺失的
    /// 原因视为正常结束。
    #[must_use]
    pub fn stop_reason(&self) -> StopReason {
        let Some(reason) = self.finish_reason.as_deref() else {
            return StopReason::Finished;
        };
        let is = |spelling: &str| reason.eq_ignore_ascii_case(spelling);
        if ["length", "max_tokens", "max_output_tokens"]
            .into_iter()
            .any(is)
        {
            StopReason::OutputCap
        } else if is("model_context_window_exceeded") {
            StopReason::ContextWindow
        } else if is("content_filter") {
            StopReason::ContentFilter
        } else {
            StopReason::Finished
        }
    }
}

/// 绑定到一个 [`ModelConfig`] 的流式 chat 客户端，可选地携带提供给
/// 模型的工具定义（`tools` 数组）。
#[derive(Debug, Clone)]
pub struct OpenAiClient {
    cfg: ModelConfig,
    /// Chat Completions 的 `tools` 数组（为空 → 无工具，省略
    /// `tool_choice`）。通过 [`OpenAiClient::with_tools`] 设置。
    tools: Vec<serde_json::Value>,
}

impl OpenAiClient {
    #[must_use]
    pub fn new(cfg: ModelConfig) -> Self {
        Self {
            cfg,
            tools: Vec::new(),
        }
    }

    /// 取本轮 provider 签发的 reasoning 数据，作用域限定在签发它的 route。
    /// 工具轮用它把 thinking 块 / reasoning item 带回去；被截断或空回复
    /// 的续写也用它，避免模型从零重推。
    pub fn provider_reasoning(
        &self,
        outcome: &mut StreamOutcome,
    ) -> Option<crate::wire::ProviderReasoning> {
        use crate::config::WireApi;
        use crate::wire::{
            AnthropicThinkingBlock, ProviderReasoning, ReasoningReplay, ReasoningRoute,
            ReasoningRouteKey,
        };
        match self.cfg.wire_api {
            WireApi::Chat => {
                let route = crate::wire::ChatReasoningRoute::for_config(&self.cfg)?;
                let replay = if let Some(details) = outcome.chat_reasoning_details.take() {
                    ReasoningReplay::Details(details.blocks.into(), details.bytes)
                } else {
                    let text = &outcome.text.reasoning;
                    if text.is_empty() || text.len() > crate::chat_reasoning::REPLAY_MAX_BYTES {
                        return None;
                    }
                    ReasoningReplay::Text(std::sync::Arc::from(text.as_str()))
                };
                Some(ProviderReasoning {
                    route: ReasoningRoute::Chat(route),
                    replay,
                })
            }
            WireApi::Anthropic => {
                let blocks = outcome.anthropic_thinking.take()?;
                let blocks: Vec<AnthropicThinkingBlock> = blocks
                    .into_iter()
                    .filter(|block| match block {
                        AnthropicThinkingBlock::Thinking { signature, .. } => !signature.is_empty(),
                        AnthropicThinkingBlock::Redacted { data } => !data.is_empty(),
                    })
                    .collect();
                if blocks.is_empty() {
                    return None;
                }
                Some(ProviderReasoning {
                    route: ReasoningRoute::Anthropic(ReasoningRouteKey::for_config(&self.cfg)),
                    replay: ReasoningReplay::AnthropicBlocks(blocks.into()),
                })
            }
            WireApi::Responses => {
                let items = outcome.responses_reasoning.take()?;
                let items: Vec<serde_json::Value> = items
                    .into_iter()
                    .filter(|item| {
                        item.get("encrypted_content")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|content| !content.is_empty())
                    })
                    .collect();
                if items.is_empty() {
                    return None;
                }
                Some(ProviderReasoning {
                    route: ReasoningRoute::Responses(ReasoningRouteKey::for_config(&self.cfg)),
                    replay: ReasoningReplay::ResponsesItems(items.into()),
                })
            }
            WireApi::Ollama => None,
        }
    }

    /// 向模型提供这些工具定义（作为 `tools` 数组以 `tool_choice:"auto"`
    /// 加入 payload）。为空则请求不带工具。
    #[must_use]
    pub fn with_tools(mut self, tools: Vec<serde_json::Value>) -> Self {
        self.tools = tools;
        self
    }

    /// 将此客户端指向同一 provider 上的另一个**模型** —— 即 agent
    /// 定义中的 `model:`（`docs/agents/subagents.md`）。
    ///
    /// thinking 模式、vision 判定和速度档位随切换一同丢弃：三者都是为
    /// 被替换的模型检测的，而向一个不推理的模型发送 `reasoning` 参数 ——
    /// 或向一个未列出任何档位的模型发送 `service_tier`
    /// （`docs/providers/fast-mode.md`）—— 正是 provider 拒绝整个请求的
    /// 原因。其他一切 —— base、key、headers、provider kwargs、temperature、
    /// cache key —— 都属于 provider 并保留。
    #[must_use]
    pub fn with_model(mut self, model: &str) -> Self {
        self.cfg.model = model.to_string();
        self.cfg.thinking = None;
        self.cfg.vision = None;
        self.cfg.service_tier = None;
        self
    }

    /// chat-completions endpoint（`{api_base}/chat/completions`），
    /// base 为空时回退到 OpenAI。
    #[must_use]
    pub fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url(None))
    }

    /// 每个请求所基于的 base：auth 接缝覆盖了它时使用该覆盖值（Copilot
    /// Business 席位自己的 host），否则用配置的 base，再否则用 OpenAI
    /// 本身。末尾斜杠会被裁掉。
    fn base_url(&self, override_base: Option<&str>) -> String {
        let base = override_base
            .filter(|b| !b.is_empty())
            .unwrap_or(&self.cfg.api_base);
        if base.is_empty() {
            "https://api.openai.com/v1".to_string()
        } else {
            base.trim_end_matches('/').to_string()
        }
    }

    /// 此请求的去向 —— 路径属于 wire 格式，而非 provider：Responses 和
    /// Chat Completions 是同一 base 上的不同 endpoint
    /// （`docs/providers/chatgpt.md`）。
    fn request_url(&self, override_base: Option<&str>) -> String {
        let base = self.base_url(override_base);
        match self.cfg.wire_api {
            crate::config::WireApi::Responses => format!("{base}/responses"),
            crate::config::WireApi::Anthropic => format!("{base}/messages"),
            crate::config::WireApi::Ollama => format!("{base}/api/chat"),
            crate::config::WireApi::Chat => format!("{base}/chat/completions"),
        }
    }

    /// 流式请求体作为 JSON 树 —— `chat_request` 整体序列化后的结果。
    /// 这是**测试**对请求的视图；wire 使用
    /// [`request_stream`](Self::request_stream)，它从不构建这棵树。
    #[must_use]
    pub fn build_payload(&self, messages: &[ChatMessage]) -> serde_json::Value {
        serde_json::to_value(self.chat_request(Cow::Borrowed(messages)))
            .unwrap_or(serde_json::Value::Null)
    }

    /// Chat Completions 请求：model、messages、`stream: true`（带标准的
    /// `stream_options.include_usage`，请求应用 token 统计所对齐的最终
    /// usage 帧）、可选的 temperature、prompt 缓存字段
    /// （`docs/providers/prompt-caching.md` ——
    /// 为需要的模型提供的显式 `cache_control` 断点，
    /// 以及作为 `prompt_cache_key` / OpenRouter 的 `session_id` 的会话
    /// cache-affinity key）、合并进来的任何 provider `extra_body`（例如
    /// `venice_parameters`），以及 —— 对支持推理的模型 ——
    /// 当前激活的 thinking 模式（`docs/providers/reasoning.md`）。
    ///
    /// 除 messages 外的每个字段都放在一棵小树里；messages
    /// **按引用**传递并就地序列化。把对话整体变成 `Value` 会在每一轮
    /// 多复制一次粘贴图片的数 MB base64，而 `docs/architecture/memory.md`
    /// 正是把这追溯为进程增长的原因。只有显式缓存的模型才复制 ——
    /// 一次浅拷贝，其图片共享 —— 以携带断点。
    fn chat_request<'a>(&'a self, messages: Cow<'a, [ChatMessage]>) -> ChatRequest<'a> {
        let mut fields = serde_json::Map::new();
        fields.insert("stream".to_string(), json!(true));
        // 两个随附的 provider 都遵守标准 OpenAI 开关，并以最终的
        // usage 帧作答（包含 cache 细节）。若某 provider 的 shim 不接受它，
        // 用 `drop_params`（下面的 `drop_refused`，最后执行）移除它 ——
        // kwarg 可以改变它，但由于 TOML 没有 null，绝不能移除它。
        fields.insert("stream_options".to_string(), json!({"include_usage": true}));
        // 显式缓存的模型（通过 OpenRouter 风格聚合器访问的
        // anthropic/qwen）只缓存被标记的块：用 ephemeral 断点标记
        // messages 的副本。隐式缓存的 provider（OpenAI、
        // Venice、……）保持未改动的纯字符串形式 —— 无 key 的 provider
        // 也是如此：用户自己运行的服务器（LM Studio 的 `qwen/qwen3-8b`）
        // 以聚合器的方式拼写其 id，但不为断点收取任何 prompt cache
        // 费用。
        let messages = if !self.cfg.auth.key_optional()
            && crate::cache::needs_cache_breakpoints(&self.cfg.model)
        {
            let mut marked = messages.into_owned();
            crate::cache::apply_cache_breakpoints(&mut marked);
            Cow::Owned(marked)
        } else {
            messages
        };
        if let Some(key) = self.cfg.cache_key.as_deref().filter(|k| !k.is_empty()) {
            // 每会话的 affinity key：标准的 OpenAI
            // `prompt_cache_key`（OpenRouter 和 Venice 都接受），
            // 加上 OpenRouter 自己的 `session_id`，这样其路由会把
            // 会话固定到一个上游 provider —— 在一个 provider 上写入的
            // cache 在另一个上不可读。Venice 拒绝未知
            // key（"Unrecognized key(s)"），因此 `session_id` 仍由
            // OpenRouter 门控。
            fields.insert("prompt_cache_key".to_string(), json!(key));
            if self
                .cfg
                .api_base
                .to_ascii_lowercase()
                .contains("openrouter")
            {
                fields.insert("session_id".to_string(), json!(key));
            }
        }
        if let Some(t) = self.cfg.temperature {
            fields.insert("temperature".to_string(), json!(t));
        }
        // 选中的速度档位（`docs/providers/fast-mode.md`）—— OpenAI 自己的
        // `service_tier` 参数，chat completions 与 Responses wire 完全一样地
        // 接受它。永远只是模型记录中列出的档位，因此这里的 provider
        // 不会看到其 shim 会拒绝的字段。
        if let Some(tier) = self.cfg.service_tier.as_deref() {
            fields.insert("service_tier".to_string(), json!(tier));
        }
        // 输出上限：模型声明的上界夹到保守默认值。在 `extra_body`
        // 之前插入，因此 provider block 自己的 `max_tokens` 仍然优先
        // （`drop_params` 可以移除它）。
        fields.insert(
            "max_tokens".to_string(),
            json!(
                self.cfg
                    .output_cap(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS)
            ),
        );
        if !self.tools.is_empty() {
            fields.insert("tools".to_string(), json!(self.tools));
            fields.insert("tool_choice".to_string(), json!("auto"));
        }
        for (k, v) in &self.cfg.extra_body {
            fields.insert(k.clone(), v.clone());
        }
        // thinking 模式在 extra_body 合并*之后*应用，这样用户的 Ctrl+T 选择
        // 优先于文件配置的静态值（页脚绝不能声称一个过期的
        // `disable_thinking: true` 会悄然否决的努力等级）。
        if self.cfg.thinking.is_some() && self.cfg.known_chat_model().is_some() {
            // 显式选择拥有这些字段。过期且不受支持的
            // 选择绝不能落穿到 extra_body 中的另一层级。
            for field in ["thinking", "reasoning_effort", "reasoning"] {
                fields.remove(field);
            }
        }
        if let Some(mode) = self.cfg.effective_chat_thinking() {
            {
                // provider 服务器读取它的字段：默认是 OpenRouter 的
                // `reasoning` 对象，或者在该块声明如此时用 OpenAI 自己的顶层
                // `reasoning_effort` —— 绝不同时出现，因为对读取其中一个的
                // 服务器来说，另一个是未知字段
                // （`docs/providers/user-providers.md`）。
                match self.cfg.reasoning_param {
                    crate::config::ReasoningParam::Reasoning => {
                        if let Some(body) = super::reasoning::reasoning_body(mode) {
                            fields.insert("reasoning".to_string(), body);
                        }
                    }
                    crate::config::ReasoningParam::ReasoningEffort => {
                        if let Some(effort) = super::reasoning::reasoning_effort_value(mode) {
                            fields.insert("reasoning_effort".to_string(), json!(effort));
                        }
                    }
                    // DeepSeek 的原生形状：`thinking` 对象说明模型是否推理，
                    // 而显式的梯级等级作为 `reasoning_effort` 与之并列 ——
                    // 绝不是 OpenRouter 的 `reasoning` 对象，DeepSeek 不读取它
                    // （`docs/research/deepseek-adaptation.md`）。
                    crate::config::ReasoningParam::DeepSeek => {
                        let enabled = mode != super::reasoning::ThinkingMode::Off;
                        fields.insert(
                            "thinking".to_string(),
                            json!({"type": if enabled { "enabled" } else { "disabled" }}),
                        );
                        if let Some(effort) = super::reasoning::effort_label(mode) {
                            fields.insert("reasoning_effort".to_string(), json!(effort));
                        }
                    }
                }
                // Venice 忽略 `reasoning.enabled` —— `venice_parameters.
                // disable_thinking` 才是它遵守的开关。携带 venice_parameters
                // 表（Venice 家族标记）的 provider 会将其与模式同步，
                // 其他表键保留；没有该表的 provider（OpenRouter）保持
                // 清洁的 payload。
                if let Some(venice) = fields
                    .get_mut("venice_parameters")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    venice.insert(
                        "disable_thinking".to_string(),
                        json!(mode == super::reasoning::ThinkingMode::Off),
                    );
                }
            }
        }
        // 最后执行，这样服务器拒绝的字段会移除所有把它放进去的东西
        // （`docs/providers/user-providers.md`）。
        self.cfg.drop_refused(&mut fields);
        ChatRequest {
            model: Cow::Borrowed(&self.cfg.model),
            messages: Messages {
                list: messages,
                reasoning_content: self.cfg.needs_reasoning_content(),
                reasoning_route: crate::wire::ChatReasoningRoute::for_config(&self.cfg),
            },
            fields,
        }
    }

    /// 此请求的 body **作为流**，采用 provider 所说的任一 wire 格式，
    /// 附带 `Content-Length` header 携带的字节计数：serializer 线程把
    /// JSON 写入一个小 chunk 的有界管道，transport 在上传时将其读出
    /// （[`streamed_request`]）。每种 wire 都**按引用**从 messages 写其
    /// 请求 —— 图片的 base64 是会话唯一的共享编码，借用 —— 因此携带
    /// 图片的 body 从不整体持有也从不复制：不构建、不缓冲、不在 send
    /// 之后释放，这正是让 turn 完全不分配图片大小内存的原因
    /// （`docs/architecture/memory.md`）。`messages` 按值接收：本轮对
    /// 对话的副本，其图片共享，移动到那个线程。
    ///
    /// # Errors
    /// 一条无法序列化的消息 —— 而没有任何 [`ChatMessage`] 是无法序列化的。
    pub fn request_stream(&self, messages: Vec<ChatMessage>) -> Result<(BodyReader, u64)> {
        self.request_body(messages)
    }

    /// [`request_stream`](Self::request_stream)，body 由 provider 所说的
    /// 任一 wire 格式构建。
    fn request_body(&self, messages: Vec<ChatMessage>) -> Result<(BodyReader, u64)> {
        match self.cfg.wire_api {
            crate::config::WireApi::Chat => {
                streamed_request(self.chat_request(Cow::Owned(messages)).into_owned())
            }
            crate::config::WireApi::Responses => {
                streamed_request(crate::responses::RequestSource::new(
                    self.cfg.clone(),
                    self.tools.clone(),
                    messages,
                ))
            }
            crate::config::WireApi::Anthropic => {
                streamed_request(crate::anthropic::RequestSource::new(
                    self.cfg.clone(),
                    self.tools.clone(),
                    messages,
                ))
            }
            crate::config::WireApi::Ollama => streamed_request(crate::ollama::RequestSource::new(
                self.cfg.clone(),
                self.tools.clone(),
                messages,
            )),
        }
    }

    /// 流式传输一个 completion，对每个非空拆分 delta 调用 `on_delta`。
    /// 在 SSE 帧之间轮询 `cancel`，一旦触发就立即停止。
    ///
    /// 返回最终累积的拆分结果。边界代码 —— 真实 HTTP。
    ///
    /// # Errors
    /// 传输失败、非 2xx 响应以及触发的 `cancel` 都会变成
    /// [`LlmError`]。
    pub fn stream_chat(
        &self,
        messages: Vec<ChatMessage>,
        cancel: &CancelToken,
        on_delta: impl FnMut(Delta),
    ) -> Result<StreamOutcome> {
        self.stream_chat_attempt(messages, cancel, on_delta, &mut false)
    }

    pub fn stream_chat_attempt(
        &self,
        messages: Vec<ChatMessage>,
        cancel: &CancelToken,
        on_delta: impl FnMut(Delta),
        sent: &mut bool,
    ) -> Result<StreamOutcome> {
        *sent = false;
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        let client = crate::util::http_client(NET_OP_TIMEOUT)?;
        // 请求用什么认证，以及它去哪里：按其 scheme 的 header 使用存储的
        // key，以及配置的 base —— 解析不涉及 I/O。
        let auth = crate::auth::request_auth(&self.cfg)?;
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        *sent = true;
        let url = self.request_url(auth.base.as_deref());
        // 发送失败时针对 host 的核查位置（`docs/providers/offline.md`）：
        // 同一个客户端，这样探测走的路径与请求一致。
        let reach = Reachability::new(client.clone(), &url);
        // Ollama 流式传输 NDJSON 而非 SSE；header 指明是哪种。
        let accept = match self.cfg.wire_api {
            crate::config::WireApi::Ollama => "application/x-ndjson",
            _ => "text/event-stream",
        };
        let mut req = client
            .post(url)
            .header("accept", accept)
            .header("content-type", "application/json");
        if let Some(key) = &auth.bearer {
            req = req.bearer_auth(key);
        }
        for (k, v) in &self.cfg.extra_headers {
            req = req.header(k, v);
        }
        // 凭证自身的身份 —— ChatGPT 请求所代表的账户，以及该账户
        // 期望的客户端身份。
        for (k, v) in &auth.headers {
            req = req.header(k, v);
        }
        // body 从 serializer 线程流出，随 transport 上传 ——
        // 从不整体持有（`docs/architecture/memory.md`）。
        let (body, len) = self.request_body(messages)?;
        req = req.body(reqwest::blocking::Body::sized(body, len));

        // 所有阻塞网络 I/O —— send/header 交换和每次 body 读取 —— 都在一个
        // 分离的 transport 线程上运行并喂给此 channel，这样下面的排空可以
        // 无论网络阻塞多久（一 MB 的图片上传、provider 卡在 header 上、
        // 流中途停滞）每 CANCEL_POLL_INTERVAL 轮询一次 `cancel`。取消时
        // receiver 被丢弃；transport 在其下一次 channel 发送时退出 —— 或
        // 当其当前网络操作在静默 socket 上触发 NET_OP_TIMEOUT 时 ——
        // 分离且有界，从不 join（loop 的 detach-don't-join 纪律，
        // docs/input/interrupt.md）。
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || run_transport(req, &tx, &reach));
        let outcome = match self.cfg.wire_api {
            crate::config::WireApi::Responses => drain_responses(&rx, cancel, on_delta),
            crate::config::WireApi::Anthropic => drain_anthropic(&rx, cancel, on_delta),
            crate::config::WireApi::Ollama => drain_ollama(&rx, cancel, on_delta),
            crate::config::WireApi::Chat => drain_chat(
                &rx,
                cancel,
                on_delta,
                self.cfg
                    .chat_route()
                    .and_then(|route| route.known_model())
                    .is_some_and(|model| model.endpoint == crate::route::Endpoint::OpenRouter),
            ),
        };
        outcome.map_err(|e| self.explain(e))
    }

    /// 重写 provider 解释得很差的失败。订阅服务有这样的映射 ——
    /// Copilot 的 wire body 只给出一个 `code`，没有任何用户能据以行动的
    /// 信息（其中最常见的 `model_not_supported` 甚至不是关于请求
    /// 格式错误），而 ChatGPT 的 401 意味着要重做登录而不是修复请求。
    /// 粘贴的 Anthropic 或 Cline key 共享其登录的建议，因为拒绝是
    /// 相同的；其他每个粘贴 key 的 provider 的错误都完全按原样
    /// 透传 —— 除了 Ollama wire，它的失败大多关于*机器*（服务器未
    /// 运行、模型未拉取、模型缺少某项能力），并用用户能据以行动的
    /// 措辞说明（`docs/providers/ollama.md`）—— 以及无 key 的
    /// 服务器，即用户自己运行的服务器：本机上被拒绝的连接意味着需要
    /// 启动它，比 LM Studio 加载模型时的 context 更长的 prompt 意味着
    /// 需要调高它，而服务器想要的 token 由 `/login` 获取
    /// （`docs/providers/local-models.md`）。
    fn explain(&self, error: LlmError) -> LlmError {
        if self.cfg.wire_api == crate::config::WireApi::Ollama {
            return match error {
                LlmError::Http(message) => {
                    let base = self.base_url(None);
                    match crate::ollama::connection_advice(&base, &message) {
                        Some(advice) => LlmError::Http(advice),
                        None => LlmError::Http(message),
                    }
                }
                // 本机上未运行的服务器不是需要等待恢复的
                // 故障：拒绝会变成有界重试上的 `ollama serve`
                // 建议，几秒内呈现。远程 host（Ollama 的云、在别处的
                // `OLLAMA_HOST`）则保留等待（`docs/providers/offline.md`）。
                LlmError::Unreachable { host, message } => {
                    let base = self.base_url(None);
                    match crate::ollama::connection_advice(&base, &message)
                        .filter(|_| crate::ollama::is_local_base(&base))
                    {
                        Some(advice) => LlmError::Http(advice),
                        None => LlmError::Unreachable { host, message },
                    }
                }
                LlmError::Api { status, body } => {
                    match crate::ollama::advice(status, &body, &self.cfg.model) {
                        Some(advice) => LlmError::Api {
                            status,
                            body: advice,
                        },
                        None => LlmError::Api { status, body },
                    }
                }
                other => other,
            };
        }
        // 本机上无 key 的服务器拒绝连接说明它未运行（LM Studio 已关闭、
        // llama.cpp 服务器未启动）：在有界重试上给出 `/login` 测试的
        // 句子，就像上面 Ollama wire 的建议一样，而不是等待互联网。
        // `localhost` 上带 key 的 provider 是转发代理，保留等待
        // （`docs/providers/offline.md`）。
        if self.cfg.auth.key_optional()
            && let LlmError::Unreachable { message, .. } = &error
            && let Some(advice) =
                crate::local::refused_advice(&self.cfg.provider_name, &self.base_url(None), message)
        {
            return LlmError::Http(advice);
        }
        let LlmError::Api { status, body } = &error else {
            return error;
        };
        let advice = match self.cfg.auth {
            // 粘贴的 Anthropic key 会遇到相同的拒绝，只是少了关于登录的那些：
            // advice 模块按 status 和 code 区分它们，因此能同时服务两者。
            crate::config::AuthScheme::ApiKey
                if self.cfg.wire_api == crate::config::WireApi::Anthropic =>
            {
                crate::advice::anthropic_advice(*status, body)
            }
            // 粘贴的 Cline key 会遇到登录的套餐和额度拒绝，以及一个针对
            // Cline 自有客户端措辞的 401，在这里它的意思是 key
            // （`docs/providers/cline.md`）。
            crate::config::AuthScheme::ApiKey
                if crate::advice::is_cline_base(&self.cfg.api_base) =>
            {
                crate::advice::cline_advice(*status, body)
            }
            // 用户自己运行的服务器：比 LM Studio 加载模型时的 context 更长的
            // prompt，以及服务器在 `/login` 保存其地址后被设为需要的 token
            // （docs/providers/local-models.md）。
            crate::config::AuthScheme::OptionalKey => crate::local::refusal_advice(
                &self.cfg.provider_name,
                &self.base_url(None),
                &self.cfg.model,
                *status,
                body,
            ),
            crate::config::AuthScheme::ApiKey => None,
        };
        match advice {
            Some(advice) => LlmError::Api {
                status: *status,
                body: advice,
            },
            None => error,
        }
    }
}

/// Chat Completions 请求序列化后的样子：model、**按引用**的对话
/// （或显式缓存的模型所取的标记副本 —— 浅拷贝，其图片共享），
/// 以及扁平化在它们旁边的一棵小树中的其他每个字段。由
/// [`OpenAiClient::chat_request`] 构建，由 [`serialize_exact`] 写出。
#[derive(serde::Serialize)]
struct ChatRequest<'a> {
    model: Cow<'a, str>,
    messages: Messages<'a>,
    #[serde(flatten)]
    fields: serde_json::Map<String, serde_json::Value>,
}

/// 请求中的对话部分。对于 assistant 消息：若当前路由签发了匹配的
/// reasoning 数据则按原形态回放（Echo）；对于要求每条 assistant 都必须
/// 携带 `reasoning_content` 的 provider，在缺失时补空串；其余情况原样序列化。
struct Messages<'a> {
    list: Cow<'a, [ChatMessage]>,
    reasoning_content: bool,
    reasoning_route: Option<crate::wire::ChatReasoningRoute>,
}

impl serde::Serialize for Messages<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::{Error as _, SerializeSeq};
        let mut seq = serializer.serialize_seq(Some(self.list.len()))?;
        for message in self.list.iter() {
            if message.role == "assistant" {
                let memo = message.provider_reasoning.as_ref().filter(|memo| {
                    matches!(
                        &memo.route,
                        crate::wire::ReasoningRoute::Chat(route)
                            if self.reasoning_route.as_ref() == Some(route)
                    )
                });
                if memo.is_some() || self.reasoning_content {
                    let mut value = serde_json::to_value(message).map_err(S::Error::custom)?;
                    if let Some(object) = value.as_object_mut() {
                        match memo.map(|memo| &memo.replay) {
                            Some(crate::wire::ReasoningReplay::Details(details, _)) => {
                                object.insert(
                                    "reasoning_details".to_string(),
                                    json!(details.as_ref()),
                                );
                            }
                            Some(crate::wire::ReasoningReplay::Text(text)) => {
                                object
                                    .insert("reasoning_content".to_string(), json!(text.as_ref()));
                            }
                            _ if self.reasoning_content => {
                                object.insert("reasoning_content".to_string(), json!(""));
                            }
                            _ => {}
                        }
                    }
                    seq.serialize_element(&value)?;
                    continue;
                }
            }
            seq.serialize_element(message)?;
        }
        seq.end()
    }
}

impl ChatRequest<'_> {
    /// 没有任何借用内容的请求 —— serializer 线程接收的就是它。
    /// 浅拷贝：图片保持共享。
    fn into_owned(self) -> ChatRequest<'static> {
        ChatRequest {
            model: Cow::Owned(self.model.into_owned()),
            messages: Messages {
                list: Cow::Owned(self.messages.list.into_owned()),
                reasoning_content: self.messages.reasoning_content,
                reasoning_route: self.messages.reasoning_route,
            },
            fields: self.fields,
        }
    }
}

impl BodySource for ChatRequest<'static> {
    fn write_to(&self, out: &mut dyn std::io::Write) -> serde_json::Result<()> {
        super::body::write_json_streaming(out, self)
    }
}

/// 发送失败如何与无法到达的 host 区分开
/// （`docs/providers/offline.md`）：请求自己的 URL，以及它经过的
/// 客户端 —— 相同的代理、信任根和连接池，因此探测到达的就是
/// 请求本会到达的。
///
/// `reqwest` 把普通的连接失败归咎于 connect（`is_connect`），
/// 这不需要第二种意见。但 chat 请求从管道中流式传输其 body
/// （`docs/architecture/memory.md`），当其 connect 失败时 body
/// pump 会先失去 receiver：返回的是 *body* 错误 —— `send
/// failed because receiver is gone` —— 其链条中任何地方都没有
/// connect 错误。因此，transport 不归咎于 connect 的发送失败要
/// 通过**询问 host** 来回答：对请求的 origin 做一次无 body 的
/// `GET`。能作答的 host —— 任何 status —— 就在那里，失败保留
/// 有界重试；探测无法连接的 host 不可达，探测自身的原因
///（`Connection refused`、`failed to
/// lookup address information`）才是用户读到的内容。
struct Reachability {
    client: reqwest::blocking::Client,
    url: Option<reqwest::Url>,
}

impl Reachability {
    fn new(client: reqwest::blocking::Client, url: &str) -> Self {
        Self {
            client,
            url: reqwest::Url::parse(url).ok(),
        }
    }

    /// 对发送失败分类：[`LlmError::transport`] 的判定，对于请求未归咎于
    /// connect 的 transport 错误，会针对 host 本身进行核查。边界代码 ——
    /// 探测是真实 HTTP。
    fn classify(&self, error: &reqwest::Error) -> LlmError {
        let direct = LlmError::transport(error);
        if !matches!(direct, LlmError::Http(_)) {
            return direct;
        }
        let Some(url) = &self.url else {
            return direct;
        };
        let Ok(origin) = url.join("/") else {
            return direct;
        };
        match self.client.get(origin).send() {
            Err(probe) if probe.is_connect() => LlmError::Unreachable {
                host: crate::util::host_label(url),
                message: crate::util::transport_message(&probe),
            },
            _ => direct,
        }
    }
}

/// transport 线程的主体：执行阻塞发送，然后以 chunk 形式把响应 body
/// 转发给 [`drain_stream`]。channel 上的每个事件都是 `Result` ——
/// body 字节，或结束流的失败（transport 错误，或带 body 的非 2xx
/// status）；干净的 EOF 只是丢弃 sender，断开本身就是信号。此处的
/// 每个阻塞操作都受 [`NET_OP_TIMEOUT`] 约束；channel 发送失败（排空
/// 在取消后丢弃了 receiver）会提前退出。边界代码 —— 真实 HTTP。
fn run_transport(
    req: reqwest::blocking::RequestBuilder,
    tx: &Sender<Result<Vec<u8>>>,
    reach: &Reachability,
) {
    let mut resp = match req.send() {
        Ok(resp) => resp,
        Err(e) => {
            // 在这里分类，此时类型化错误还在：无法建立的连接
            // 等待网络恢复，其他任何情况都走有界重试
            // （`docs/providers/offline.md`）。
            let _ = tx.send(Err(reach.classify(&e)));
            return;
        }
    };
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().unwrap_or_default();
        let _ = tx.send(Err(LlmError::Api { status, body }));
        return;
    }
    let mut buf = [0u8; 8192];
    loop {
        match resp.read(&mut buf) {
            Ok(0) => return, // EOF —— 丢弃 `tx` 即告知排空
            Ok(n) => {
                if tx.send(Ok(buf[..n].to_vec())).is_err() {
                    return; // 排空已消失（已取消）—— 停止读取
                }
            }
            Err(e) => {
                // 连接曾存在，因此这从不等待 —— 但原因（重置、流被提前
                // 关闭）才是用户读到的内容，而不是客户端裸的
                // `body error`。
                let _ = tx.send(Err(LlmError::body_read(&e)));
                return;
            }
        }
    }
}

/// 从 transport channel 排空一个流式响应：在任意 chunk 边界之间重组
/// SSE 行，每行通过 [`process_sse_line`] 分发，并在 channel 安静时
/// 每 [`CANCEL_POLL_INTERVAL`] 轮询一次 `cancel` —— 这样即使
/// transport 停在长时间网络操作中，Esc/退出也能被及时确认。断开的
/// channel 即干净的 EOF（先冲刷任何缓冲的最后一行，因此没有尾随换行
/// 的流仍能解析）。对网络是纯的 —— 通过直接喂给 channel 进行单元
/// 测试。
/// 排空一个 **Responses** 流（`docs/providers/chatgpt.md`）。与
/// [`drain_stream`] 相同的取消节奏和 transport 契约；只有帧词汇
/// 不同，因此两者产出相同的 [`StreamOutcome`] 货币，此模块之上的
/// 任何东西都无法区分它们。
///
/// 唯一的结构性差异：工具调用**整体**到达，在单个
/// `response.output_item.done` 帧上，而 Chat Completions 会把它
/// 滴流成 `tool_calls` 片段。因此这里没有累加器 —— *确实* 流式
/// 传输的片段，item 打开时的 name 以及之后的参数 delta，只在
/// item 的 `output_index` 下呈现给统计和实时预览，而完成的 item
/// 会补上那些片段都未携带的调用部分（`responses::ToolStreams`、
/// `docs/ui/write-streaming.md`）。
fn drain_responses(
    rx: &Receiver<Result<Vec<u8>>>,
    cancel: &CancelToken,
    mut on_delta: impl FnMut(Delta),
) -> Result<StreamOutcome> {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_calls: Vec<ToolCallRequest> = Vec::new();
    let mut finish_reason: Option<String> = None;
    let mut usage: Option<TokenUsage> = None;
    let mut reasoning_items: Vec<serde_json::Value> = Vec::new();
    // 每个帧属于哪个调用，以及每个调用已经发送了什么：
    // 这决定一个完成的 item 还欠预览和统计多少。
    let mut streams = crate::responses::ToolStreams::default();
    pump_lines(rx, cancel, &mut |line: &[u8]| {
        let Ok(frame) = std::str::from_utf8(line) else {
            return SseStep::Continue;
        };
        let Some(data) = sse_data(frame) else {
            return SseStep::Continue;
        };
        if data == "[DONE]" {
            return SseStep::Done;
        }
        match crate::responses::parse_event(data) {
            crate::responses::ResponseEvent::Text(chunk) => {
                if !chunk.is_empty() {
                    text.push_str(&chunk);
                    on_delta(Delta {
                        response: chunk,
                        ..Delta::default()
                    });
                }
            }
            crate::responses::ResponseEvent::Reasoning(chunk) => {
                if !chunk.is_empty() {
                    reasoning.push_str(&chunk);
                    on_delta(Delta {
                        reasoning: chunk,
                        ..Delta::default()
                    });
                }
            }
            crate::responses::ResponseEvent::ToolOpened { slot, name } => {
                if let Some(piece) = streams.opened(slot, &name) {
                    on_delta(Delta {
                        tool_calls: vec![piece],
                        ..Delta::default()
                    });
                }
            }
            crate::responses::ResponseEvent::ToolFragment { slot, delta } => {
                if !delta.is_empty() {
                    on_delta(Delta {
                        tool_calls: vec![streams.fragment(slot, delta)],
                        ..Delta::default()
                    });
                }
            }
            crate::responses::ResponseEvent::ToolCall { slot, call } => {
                if let Some(piece) = streams.finished(slot, &call) {
                    on_delta(Delta {
                        tool_calls: vec![piece],
                        ..Delta::default()
                    });
                }
                tool_calls.push(call);
            }
            crate::responses::ResponseEvent::ReasoningItem(item) => {
                push_reasoning_item(&mut reasoning_items, item);
            }
            crate::responses::ResponseEvent::Completed {
                usage: got,
                status,
                reason,
                reasoning_items: final_items,
            } => {
                for item in final_items.unwrap_or_default() {
                    push_reasoning_item(&mut reasoning_items, item);
                }
                if got.is_some() {
                    usage = got;
                }
                // 请求了工具的一轮是*为了*那些工具而结束的，
                // agent loop 据此决定是否再次循环。
                // 未完成的一轮说明它为何提前停止 —— 是 reason，
                // 而非裸的 `incomplete` status，才能把在输出上限处
                // 被截断的回复区分出来（docs/architecture/unfinished-replies.md）。
                finish_reason = Some(if tool_calls.is_empty() {
                    reason.or(status).unwrap_or_else(|| "stop".to_string())
                } else {
                    "tool_calls".to_string()
                });
                return SseStep::Done;
            }
            crate::responses::ResponseEvent::Failed(message) => {
                return SseStep::Fail(LlmError::Api {
                    status: 0,
                    body: message,
                });
            }
            crate::responses::ResponseEvent::Ignored => {}
        }
        SseStep::Continue
    })?;
    Ok(StreamOutcome {
        text: crate::thinking::ChatStreamResult {
            response: text,
            reasoning,
        },
        tool_calls,
        finish_reason,
        usage,
        chat_reasoning_details: None,
        anthropic_thinking: None,
        responses_reasoning: (!reasoning_items.is_empty()).then_some(reasoning_items),
    })
}

/// 把一个 reasoning item 并入列表，按 `id` 去重：流里的
/// `output_item.done` 和最终 `response.completed` 常各给一次。
fn push_reasoning_item(items: &mut Vec<serde_json::Value>, item: serde_json::Value) {
    let id = item.get("id").and_then(serde_json::Value::as_str);
    if id.is_some_and(|id| {
        items
            .iter()
            .any(|existing| existing.get("id").and_then(serde_json::Value::as_str) == Some(id))
    }) {
        return;
    }
    items.push(item);
}

/// [`drain_stream`] 的 Anthropic 姊妹，运行在相同的 [`pump_lines`] 字节
/// 循环上 —— 因此 Esc 在所有三种 wire 格式上得到相同的遵守。
///
/// 折叠本身位于 [`crate::anthropic::MessageAccumulator`]：此 API 的
/// 一轮是有状态的（一个工具调用跨帧打开、累积并关闭），因此分类是
/// 折叠而非纯的逐帧解析，而保持纯正是它可单元测试的原因。
fn drain_anthropic(
    rx: &Receiver<Result<Vec<u8>>>,
    cancel: &CancelToken,
    mut on_delta: impl FnMut(Delta),
) -> Result<StreamOutcome> {
    use crate::anthropic::Step;

    let mut acc = crate::anthropic::MessageAccumulator::default();
    let mut text = String::new();
    let mut reasoning = String::new();
    pump_lines(rx, cancel, &mut |line: &[u8]| {
        let Ok(frame) = std::str::from_utf8(line) else {
            return SseStep::Continue;
        };
        // `event:` 行命名 payload 自身 `type` 所命名的同一件事，
        // 因此只读取 data —— 少了一个两者可能不一致的地方。
        let Some(data) = sse_data(frame) else {
            return SseStep::Continue;
        };
        match acc.on_frame(data) {
            Step::Delta(delta) => {
                text.push_str(&delta.response);
                reasoning.push_str(&delta.reasoning);
                on_delta(delta);
                SseStep::Continue
            }
            Step::Continue => SseStep::Continue,
            Step::Done => SseStep::Done,
            Step::Failed(message) => SseStep::Fail(LlmError::Api {
                status: 0,
                body: message,
            }),
        }
    })?;
    let thinking = acc.thinking_blocks().to_vec();
    let (tool_calls, finish_reason, usage) = acc.finish();
    Ok(StreamOutcome {
        text: crate::thinking::ChatStreamResult {
            response: text,
            reasoning,
        },
        tool_calls,
        finish_reason,
        usage,
        chat_reasoning_details: None,
        anthropic_thinking: (!thinking.is_empty()).then_some(thinking),
        responses_reasoning: None,
    })
}

/// [`drain_stream`] 的 Ollama 姊妹，运行在相同的 [`pump_lines`] 字节
/// 循环上 —— NDJSON 流每行一个 JSON 对象，这正是行 pump 已经交出的
/// 内容 —— 因此 Esc 在所有四种 wire 格式上得到相同的遵守。折叠由
/// [`crate::ollama::ChatAccumulator`] 完成。
fn drain_ollama(
    rx: &Receiver<Result<Vec<u8>>>,
    cancel: &CancelToken,
    mut on_delta: impl FnMut(Delta),
) -> Result<StreamOutcome> {
    use crate::ollama::Step;

    let mut acc = crate::ollama::ChatAccumulator::default();
    pump_lines(rx, cancel, &mut |line: &[u8]| {
        let Ok(text) = std::str::from_utf8(line) else {
            return SseStep::Continue;
        };
        match acc.on_line(text) {
            Step::Delta(delta) => {
                on_delta(delta);
                // 最后一帧可以携带自己的文本；它仍然是
                // 最后一帧。
                if acc.is_finished() {
                    SseStep::Done
                } else {
                    SseStep::Continue
                }
            }
            Step::Continue => SseStep::Continue,
            Step::Done => SseStep::Done,
            Step::Failed(message) => SseStep::Fail(LlmError::Api {
                status: 0,
                body: message,
            }),
        }
    })?;
    if let Some(tail) = acc.flush() {
        on_delta(tail);
    }
    let text = acc.text();
    let (tool_calls, finish_reason, usage) = acc.finish();
    Ok(StreamOutcome {
        text,
        tool_calls,
        finish_reason,
        usage,
        chat_reasoning_details: None,
        anthropic_thinking: None,
        responses_reasoning: None,
    })
}

/// 把 transport 的字节拆分成 SSE 行并逐行交给 `on_line`，在 chunk
/// 之间轮询 `cancel`，这样无论网络阻塞多久，Esc 都能在
/// [`CANCEL_POLL_INTERVAL`] 内得到遵守。在遇到第一个 [`SseStep::Done`]
/// 时返回，或在干净的 EOF（先冲刷最终不完整的行），或带着结束流的失败
/// 返回。
///
/// 每个 wire 格式共享 —— 无论帧如何拼写，取消纪律和 transport
/// 契约都相同。
fn pump_lines(
    rx: &Receiver<Result<Vec<u8>>>,
    cancel: &CancelToken,
    on_line: &mut impl FnMut(&[u8]) -> SseStep,
) -> Result<()> {
    let mut line: Vec<u8> = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        match rx.recv_timeout(CANCEL_POLL_INTERVAL) {
            Ok(Ok(chunk)) => {
                for &byte in &chunk {
                    match byte {
                        b'\n' => {
                            let step = on_line(&line);
                            line.clear();
                            match step {
                                SseStep::Continue => {}
                                SseStep::Done => return Ok(()),
                                SseStep::Fail(err) => return Err(err),
                            }
                        }
                        b'\r' => {}
                        byte => line.push(byte),
                    }
                }
            }
            Ok(Err(err)) => return Err(err),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if !line.is_empty()
                    && let SseStep::Fail(err) = on_line(&line)
                {
                    return Err(err);
                }
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
fn drain_stream(
    rx: &Receiver<Result<Vec<u8>>>,
    cancel: &CancelToken,
    on_delta: impl FnMut(Delta),
) -> Result<StreamOutcome> {
    drain_chat(rx, cancel, on_delta, false)
}

fn drain_chat(
    rx: &Receiver<Result<Vec<u8>>>,
    cancel: &CancelToken,
    mut on_delta: impl FnMut(Delta),
    capture_details: bool,
) -> Result<StreamOutcome> {
    let mut details = capture_details.then(crate::chat_reasoning::DetailBuffer::default);
    let mut splitter = ThinkingSplitter::new();
    let mut tools = ToolCallAccumulator::default();
    let mut finish_reason: Option<String> = None;
    let mut usage: Option<TokenUsage> = None;
    // 忽略了 `stream:true` 的响应完全没有 SSE 分帧 ——
    // 收集它的原始行（有界），这样 EOF 可以回退为解析一个
    // 普通 JSON completion，而不是报告一个干净的空流。
    let mut saw_sse_framing = false;
    let mut raw_body: Vec<u8> = Vec::new();
    pump_lines(rx, cancel, &mut |line: &[u8]| {
        if !saw_sse_framing {
            if is_sse_framing(line) {
                saw_sse_framing = true;
                raw_body.clear();
            } else if raw_body.len() + line.len() < RAW_BODY_MAX_BYTES {
                raw_body.extend_from_slice(line);
                raw_body.push(b'\n');
            } // 超过上限后尾部被丢弃 —— 回退解析随后会报错
        }
        if let Some(details) = details.as_mut()
            && let Ok(line) = std::str::from_utf8(line)
            && let Some(data) = sse_data(line)
        {
            details.feed(data);
        }
        process_sse_line(
            line,
            &mut splitter,
            &mut tools,
            &mut finish_reason,
            &mut usage,
            &mut on_delta,
        )
    })?;
    // 完全没有 SSE 分帧：provider 以一个普通 body 作答 —— 一个忽略
    // `stream:true` 并返回整个 JSON completion 的 shim，或 200 上的
    // 裸 JSON 错误。把它作为一个 payload 解析；无法解析的非空
    // body 是解码失败，绝不是一个干净的空完成。
    if !saw_sse_framing {
        let body_text = String::from_utf8_lossy(&raw_body);
        let body = body_text.trim();
        if !body.is_empty() {
            if let Some(details) = details.as_mut() {
                details.feed(body);
            }
            let mut yielded = false;
            if let SseStep::Fail(err) = process_payload(
                body,
                &mut splitter,
                &mut tools,
                &mut finish_reason,
                &mut usage,
                &mut |d| {
                    yielded = true;
                    on_delta(d);
                },
            ) {
                return Err(err);
            }
            if !yielded && tools.is_empty() && finish_reason.is_none() {
                return Err(LlmError::Decode(
                    "the 200 response was not an SSE stream and did not parse as a chat completion"
                        .to_string(),
                ));
            }
        }
    }
    // 呈现任何在标签中途缓冲的尾部，这样在部分
    // ` thinking`/`</think>` 片段内部遇到 EOF 也不会丢弃它。
    let (resp_tail, reason_tail) = splitter.flush();
    if !resp_tail.is_empty() || !reason_tail.is_empty() {
        on_delta(Delta {
            response: resp_tail,
            reasoning: reason_tail,
            tool_calls: Vec::new(),
        });
    }
    Ok(StreamOutcome {
        text: splitter.finish(),
        tool_calls: tools.finish(),
        finish_reason,
        usage,
        chat_reasoning_details: details.and_then(crate::chat_reasoning::DetailBuffer::finish),
        anthropic_thinking: None,
        responses_reasoning: None,
    })
}

/// 把流式 `tool_calls` delta 折叠成完整的 [`ToolCallRequest`] ——
/// 每个以 `index` 为键，其 `id`/`name` 在第一个片段到达，其
/// `arguments` 以字符串片段到达。纯函数并有单元测试（分片方式
/// 因 provider 而异，很容易出错）。见 `docs/tools/tools.md`。
#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    calls: Vec<PartialToolCall>,
}

#[derive(Debug, Default)]
struct PartialToolCall {
    /// provider 发送时的 wire `index` —— 无 index 的条目为 `None`
    /// （非流式的 `message.tool_calls` 数组没有 index）。
    index: Option<usize>,
    id: String,
    name: String,
    arguments: String,
}

impl ToolCallAccumulator {
    /// 折叠一个流式工具调用 delta 片段。`id`/`name` 在非空时覆盖
    /// （它们只到达一次）；`arguments` 片段则拼接。一个携带的 `id`
    /// *不同*且非空的片段，相对于它本会继续的条目，是一个新的并行
    /// 调用，绝不是合并 —— 像 Gemini 的 OpenAI 层这样的 provider 会
    /// 为每个并行调用复用 index 0，而非流式的 `message.tool_calls`
    /// 形状完全省略 `index`，因此仅以 index 为键会把不同的调用
    /// 损坏成一个。
    ///
    /// 返回片段折叠进的 **slot** —— 其条目的位置，在本轮内稳定 ——
    /// 这是其流式片段携带的身份（[`ToolCallFragment::index`]、
    /// `docs/ui/write-streaming.md`）。仅凭 wire `index` 做不到：它在
    /// 上面的调用之间会重复。
    fn push(
        &mut self,
        index: Option<usize>,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
    ) -> usize {
        // 这个片段会继续哪个条目？有 index 时，是携带它的最新
        // 条目（这样后续内容跟随同 index 的拆分）；
        // 没有 index 时，直接是最新条目。
        let pos = match index {
            Some(i) => self.calls.iter().rposition(|c| c.index == Some(i)),
            None => self.calls.len().checked_sub(1),
        };
        let pos = pos.filter(|&p| match id {
            Some(id) if !id.is_empty() => self.calls[p].id.is_empty() || self.calls[p].id == id,
            _ => true,
        });
        let slot = pos.unwrap_or_else(|| {
            self.calls.push(PartialToolCall {
                index,
                ..Default::default()
            });
            self.calls.len() - 1
        });
        let entry = &mut self.calls[slot];
        if let Some(id) = id.filter(|s| !s.is_empty()) {
            entry.id = id.to_string();
        }
        if let Some(name) = name.filter(|s| !s.is_empty()) {
            entry.name = name.to_string();
        }
        if let Some(args) = arguments {
            entry.arguments.push_str(args);
        }
        slot
    }

    /// 是否看到过任何工具调用 delta？
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// 完成的工具调用，按流顺序（没有 name 的 delta 被丢弃 ——
    /// 一个不完整的片段）；没有 id 的调用会得到一个合成的
    /// `call_{index}`（没有 wire index 时用它的位置），这样结果
    /// 消息仍能与它配对。
    #[must_use]
    pub fn finish(self) -> Vec<ToolCallRequest> {
        self.calls
            .into_iter()
            .filter(|c| !c.name.is_empty())
            .enumerate()
            .map(|(pos, c)| ToolCallRequest {
                id: if c.id.is_empty() {
                    format!("call_{}", c.index.unwrap_or(pos))
                } else {
                    c.id
                },
                name: c.name,
                arguments: c.arguments,
            })
            .collect()
    }
}

/// 一条处理过的 SSE 行对排空循环意味着什么。
enum SseStep {
    /// 继续读取（发出了一个 delta，或该行可跳过）。
    Continue,
    /// `data: [DONE]` 哨兵 —— 流已完成。
    Done,
    /// provider 以带内 `{"error": …}` 帧报告了失败
    /// （聚合器在 HTTP 200 流上发送这些，然后不发送 `[DONE]` 就关闭）——
    /// 流失败了，本轮必须将其呈现出来。
    Fail(LlmError),
}

/// 解析并分发一条 SSE 行的字节：跳过非 `data:` 行和空
/// delta，把文本/推理喂给 `splitter`（通过 `on_delta` 发出），
/// 把任何 `tool_calls` 片段折叠进 `tools`，并记录 `finish_reason`。
/// 无效 UTF-8 被跳过，绝不致命。
fn process_sse_line(
    line: &[u8],
    splitter: &mut ThinkingSplitter,
    tools: &mut ToolCallAccumulator,
    finish_reason: &mut Option<String>,
    usage: &mut Option<TokenUsage>,
    on_delta: &mut impl FnMut(Delta),
) -> SseStep {
    let Ok(text) = std::str::from_utf8(line) else {
        return SseStep::Continue;
    };
    let Some(data) = sse_data(text) else {
        return SseStep::Continue;
    };
    if data == "[DONE]" {
        return SseStep::Done;
    }
    process_payload(data, splitter, tools, finish_reason, usage, on_delta)
}

/// 通过同一套机制解析并分发一个 JSON payload（`data:` 帧的 body ——
/// 或在 EOF 时，整个非 SSE 响应 body）：呈现带内错误，把文本/推理
/// 喂给 `splitter`，把 `tool_calls` 片段折叠进 `tools`，记录
/// `finish_reason`。
fn process_payload(
    data: &str,
    splitter: &mut ThinkingSplitter,
    tools: &mut ToolCallAccumulator,
    finish_reason: &mut Option<String>,
    usage: &mut Option<TokenUsage>,
    on_delta: &mut impl FnMut(Delta),
) -> SseStep {
    if let Some(err) = parse_sse_error(data) {
        return SseStep::Fail(err);
    }
    // 本轮的 usage 搭载在一个（通常是最后的）帧上 —— 捕获最后一个
    // 非空报告；在此之前 delta 帧携带 `"usage": null`。
    if let Some(report) = parse_sse_usage(data) {
        *usage = Some(report);
    }
    // 工具调用片段和 finish reason 与文本 delta 搭载在同一个 JSON 帧上 ——
    // 在内容提前返回之前先折叠它们，这样仅含工具调用的帧（无内容）
    // 从不会被跳过。每个 name/argument 片段也会在它折叠进的 slot
    // 下呈现，这样调用方可以统计模型*生成*调用
    //（docs/ui/status-indicator.md）并预览它
    //（docs/ui/write-streaming.md）。
    let (tool_deltas, reason) = parse_sse_tool_calls(data);
    let mut pieces: Vec<ToolCallFragment> = Vec::new();
    for td in tool_deltas {
        let slot = tools.push(
            td.index,
            td.id.as_deref(),
            td.name.as_deref(),
            td.arguments.as_deref(),
        );
        let piece = ToolCallFragment {
            index: slot,
            name: td.name.unwrap_or_default(),
            arguments: td.arguments.unwrap_or_default(),
        };
        if !piece.name.is_empty() || !piece.arguments.is_empty() {
            pieces.push(piece);
        }
    }
    if let Some(reason) = reason {
        *finish_reason = Some(reason);
    }
    let (content, reasoning) = parse_sse_data(data);
    // 本帧没有可呈现的内容（一个 keep-alive，或仅含 finish_reason 的帧）。
    if content.is_empty() && reasoning.is_empty() && pieces.is_empty() {
        return SseStep::Continue;
    }
    let (resp_delta, reason_delta) = splitter.feed(&content, &reasoning);
    if !resp_delta.is_empty() || !reason_delta.is_empty() || !pieces.is_empty() {
        on_delta(Delta {
            response: resp_delta,
            reasoning: reason_delta,
            tool_calls: pieces,
        });
    }
    SseStep::Continue
}

/// 带内错误帧的 wire 形状：`{"error": {"message", "code"?}}`。
/// 对于类似 HTTP 的 status，code 是数字（OpenRouter），但一些 provider
/// 发送字符串标签 —— 两者都映射为 [`LlmError::Api`]（字符串 code 变成
/// status 0，保留 message）。错误保持为借用的 slice，这样不命名错误的
/// 帧 —— 每个普通 delta，包括 `"error": null` —— 只花费它一贯的扫描
/// 开销，而字符串值的错误
///（`{"error": "Model unloaded."}`）按其 message 读取。
#[derive(Debug, Deserialize)]
struct ErrorPayload<'a> {
    #[serde(borrow)]
    error: &'a serde_json::value::RawValue,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    code: Option<serde_json::Value>,
}

/// 检测一个 SSE `data:` payload 中的带内失败：一个 `{"error": …}`
/// 帧，或一个**仅为 JSON 字符串**的帧 —— 这是 LM Studio 报告
/// prompt 比它加载模型时的 context 更长的方式，在它结束流之前
/// （`docs/providers/local-models.md`）；若被跳过，那会让本轮结束
/// 既无回复也无错误。普通 delta 帧返回 `None`（包括无法解析的
/// 帧 —— 它们仍被跳过，keep-alive 不应杀掉流）。
fn parse_sse_error(data: &str) -> Option<LlmError> {
    let in_band = |message: String| {
        (!message.trim().is_empty()).then_some(LlmError::Api {
            status: 0,
            body: message,
        })
    };
    if data.trim_start().starts_with('"') {
        return in_band(serde_json::from_str(data).ok()?);
    }
    let payload: ErrorPayload = serde_json::from_str(data).ok()?;
    let raw = payload.error.get();
    if raw.trim_start().starts_with('"') {
        return in_band(serde_json::from_str(raw).ok()?);
    }
    let error: ErrorBody = serde_json::from_str(raw).ok()?;
    let status = error
        .code
        .as_ref()
        .and_then(serde_json::Value::as_u64)
        .and_then(|c| u16::try_from(c).ok())
        .unwrap_or(0);
    let body = error
        .message
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| data.to_string());
    Some(LlmError::Api { status, body })
}

/// [`drain_stream`] 为 EOF 的 JSON-completion 回退所保留的非 SSE
/// 原始 body 字节上限 —— 普通 completion 轻松容纳；超过则回退解析
/// 失败并呈现解码错误，而不是膨胀。
const RAW_BODY_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 这一行是 SSE 分帧吗（任何字段行或注释行）？普通 JSON body
/// 行从不是：原始换行不能出现在 JSON 字符串内部，因此 body
/// 行以 `{`、空白或带引号的 key 开头 —— 从不是 `data:`/`:`。
fn is_sse_framing(line: &[u8]) -> bool {
    [b"data:" as &[u8], b"event:", b"id:", b"retry:", b":"]
        .iter()
        .any(|p| line.starts_with(p))
}

/// 从一条 SSE 行中提取 `data:` payload，对于注释/空行/其他字段返回
/// `None`。冒号后可选的一个空格会被剥掉。
fn sse_data(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("data:")?;
    Some(
        rest.strip_prefix(' ')
            .unwrap_or(rest)
            .trim_end_matches(['\r', '\n']),
    )
}

/// 一个流式 chunk 的 wire 形状。`choices[].delta` 携带
/// 增量文本；非流式服务器可能改为放在 `message` 下。
#[derive(Debug, Deserialize)]
struct StreamPayload {
    #[serde(default)]
    choices: Vec<StreamChoice>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Option<StreamDelta>,
    #[serde(default)]
    message: Option<StreamDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCallDelta>>,
}

/// 一个流式 `tool_calls[]` 条目 —— 分片的 Chat Completions 形状。
/// `index` 缺失时保持 `None`（非流式的 `message.tool_calls`
/// 数组没有它），这样累加器能区分“无 index”和“index 0”。
#[derive(Debug, Deserialize)]
struct ToolCallDelta {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FunctionDelta>,
}

#[derive(Debug, Default, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// 一个解析后的工具调用片段，为累加器展平。
struct ToolCallDeltaParsed {
    index: Option<usize>,
    id: Option<String>,
    name: Option<String>,
    arguments: Option<String>,
}

/// 从一个 SSE `data:` 帧中提取 `tool_calls` 片段和 `finish_reason`
/// （对同一 JSON 的第二次解析，[`parse_sse_data`] 则专注于
/// content/reasoning）。无法解析的帧不产出任何内容。
fn parse_sse_tool_calls(data: &str) -> (Vec<ToolCallDeltaParsed>, Option<String>) {
    let Ok(payload) = serde_json::from_str::<StreamPayload>(data) else {
        return (Vec::new(), None);
    };
    let mut calls = Vec::new();
    let mut finish = None;
    for choice in payload.choices {
        if let Some(reason) = choice.finish_reason.filter(|r| !r.is_empty()) {
            finish = Some(reason);
        }
        let delta = choice.delta.or(choice.message).unwrap_or_default();
        if let Some(tool_calls) = delta.tool_calls {
            for tc in tool_calls {
                let (name, arguments) = match tc.function {
                    Some(f) => (f.name, f.arguments),
                    None => (None, None),
                };
                calls.push(ToolCallDeltaParsed {
                    index: tc.index,
                    id: tc.id,
                    name,
                    arguments,
                });
            }
        }
    }
    (calls, finish)
}

/// 流式帧（或整个非 SSE completion）的 `usage` 块 ——
/// OpenAI 计费形状，prompt-cache 细节嵌套在
/// `prompt_tokens_details` 下，加上顶层 `cache_read_input_tokens` /
/// `cache_creation_input_tokens` 别名，这些是 Venice 和 Anthropic 风格
/// shim 发送的。所有字段都有默认值，因此部分报告仍能解析。
#[derive(Debug, Default, Deserialize)]
struct UsagePayload {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<CompletionTokensDetails>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    /// DeepSeek 对 cache **读取**的拼写（`prompt_cache_hit_tokens`），
    /// 顶层位于 `prompt_tokens` 旁边；它的 `prompt_cache_miss_tokens` 是
    /// 补集，因此不存在写入计数（`docs/providers/deepseek.md`）。
    #[serde(default)]
    prompt_cache_hit_tokens: Option<u64>,
    /// Kimi 对同一数字的顶层拼写（`cached_tokens`）。
    #[serde(default)]
    cached_tokens: Option<u64>,
}

/// `completion_tokens_details` 块：本轮*生成*内容的分项。
/// 我们只关心推理部分 —— 它是 `Thought for …` cell 报告的内容
///（`docs/ui/thinking-stream.md`）。
#[derive(Debug, Default, Deserialize)]
struct CompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
    /// OpenRouter 的 cache-write 拼写。
    #[serde(default)]
    cache_write_tokens: Option<u64>,
    /// 一些 shim 改为嵌套在此的 Anthropic 风格拼写。
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
}

/// 将帧的 usage 报告提取为 [`TokenUsage`]，当帧不携带任何 usage
///（delta 帧上的 `"usage": null`）或携带全零块（无意义 —— 绝不是真实
/// 一轮）时返回 `None`。对同一 JSON 的第三次针对性解析，如同
/// [`parse_sse_tool_calls`]。
fn parse_sse_usage(data: &str) -> Option<TokenUsage> {
    #[derive(Deserialize)]
    struct UsageEnvelope {
        #[serde(default)]
        usage: Option<UsagePayload>,
    }
    let envelope: UsageEnvelope = serde_json::from_str(data).ok()?;
    let u = envelope.usage?;
    let input = u.prompt_tokens.unwrap_or(0);
    let output = u.completion_tokens.unwrap_or(0);
    if input == 0 && output == 0 {
        return None;
    }
    let details = u.prompt_tokens_details.as_ref();
    let cached = details
        .and_then(|d| d.cached_tokens)
        // DeepSeek 和 Kimi 把命中计数放在顶层，而不是嵌套在
        // `prompt_tokens_details` 下
        //（`docs/providers/deepseek.md`）；只读取嵌套形状会把
        // 它们的 cache 读取计为全新输入，使它们看起来比实际
        // 更慢更贵。
        .or(u.prompt_cache_hit_tokens)
        .or(u.cached_tokens)
        .or(u.cache_read_input_tokens)
        .unwrap_or(0);
    let cache_write = details
        .and_then(|d| d.cache_write_tokens)
        .or_else(|| details.and_then(|d| d.cache_creation_input_tokens))
        .or(u.cache_creation_input_tokens)
        .unwrap_or(0);
    let reasoning = u
        .completion_tokens_details
        .as_ref()
        .and_then(|d| d.reasoning_tokens)
        .unwrap_or(0);
    Some(TokenUsage {
        input,
        output,
        cached,
        cache_write,
        reasoning,
    })
}

/// 将一个 SSE `data:` JSON payload 解析为 `(content, reasoning)`，跨
/// choices 拼接（chat completions 几乎总是恰好有一个）。无法解析的
/// payload 产出空 delta（被调用方跳过），绝不报错 —— provider 的
/// keep-alive 或非 delta 帧不应杀掉流。
fn parse_sse_data(data: &str) -> (String, String) {
    let Ok(payload) = serde_json::from_str::<StreamPayload>(data) else {
        return (String::new(), String::new());
    };
    let mut content = String::new();
    let mut reasoning = String::new();
    for choice in payload.choices {
        let delta = choice.delta.or(choice.message).unwrap_or_default();
        if let Some(c) = delta.content {
            content.push_str(&c);
        }
        if let Some(r) = delta.reasoning_content.or(delta.reasoning) {
            reasoning.push_str(&r);
        }
    }
    (content, reasoning)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod body_tests;
