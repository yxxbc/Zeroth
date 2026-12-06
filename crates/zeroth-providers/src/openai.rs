//! A streaming client for OpenAI-compatible endpoints.
//!
//! It speaks to anything that accepts the `/chat/completions` shape: OpenAI,
//! OpenRouter, Groq, Together, SambaNova, Ollama's compatibility layer, and
//! so on. The endpoint/payload builders and the SSE frame parsing are pure
//! and unit-tested; [`OpenAiClient::stream_chat`] is the boundary that issues
//! the blocking request and drains it. See `docs/providers/llm.md`.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;
use std::{borrow::Cow, io::Read};

use serde::Deserialize;
use serde_json::json;

use super::body::{BodyReader, BodySource, streamed_request};
use super::{ChatMessage, LlmError, Result};
use crate::config::ModelConfig;
use crate::thinking::ThinkingSplitter;
use zeroth_model::cancel::CancelToken;
use zeroth_model::events::{TokenUsage, ToolCallFragment};
use zeroth_model::tools::ToolCallRequest;

/// The per-operation deadline for the HTTP client (see
/// [`crate::util::http_client`]). It bounds the whole send/header exchange —
/// connect, upload, wait for headers — and every individual body read. It is
/// a **stall detector**, not a cancellation wake-up: draining polls the
/// [`CancelToken`] on its own `CANCEL_POLL_INTERVAL` schedule, so Esc is
/// honoured within that interval regardless of how long the network blocks.
pub const NET_OP_TIMEOUT: Duration = Duration::from_secs(120);

/// How often a drain loop checks for cancellation while waiting on bytes.
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// One split delta shown to the caller for each SSE frame: visible response
/// text, hidden reasoning text (separated by [`ThinkingSplitter`]), and any
/// tool-call fragments streamed by this frame. Each fragment carries the slot
/// of the call it belongs to, so the caller can count tokens spent *producing*
/// a call just as it counts reasoning (`docs/ui/status-indicator.md`) and can
/// preview a `write` while its arguments arrive
/// (`docs/ui/write-streaming.md`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delta {
    pub tool_calls: Vec<ToolCallFragment>,
    pub reasoning: String,
    pub response: String,
}

/// What a finished stream produced: accumulated text/reasoning, the tool
/// calls the model asked for (empty for a plain answer), the provider's
/// `finish_reason`, and its token usage when the last frame carried a real
/// report (`stream_options.include_usage`; the backend forwards it as
/// [`zeroth_model::events::StreamEvent::Usage`]). The backend inspects
/// `tool_calls` to decide whether to run tools and loop again (see
/// `docs/tools/tools.md`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamOutcome {
    pub text: crate::thinking::ChatStreamResult,
    pub usage: Option<TokenUsage>,
    pub finish_reason: Option<String>,
    pub tool_calls: Vec<ToolCallRequest>,
    // OpenRouter's blocks are not visible text returned by the splitter.
    pub chat_reasoning_details: Option<crate::chat_reasoning::ReasoningDetails>,
    /// Anthropic thinking / redacted_thinking blocks, signatures included.
    pub anthropic_thinking: Option<Vec<crate::wire::AnthropicThinkingBlock>>,
    /// Responses API reasoning items, encrypted content included.
    pub responses_reasoning: Option<Vec<serde_json::Value>>,
}

/// Why a stream ended, in the crate's own vocabulary. Every wire's spelling
/// of every cause collapses to one value, so the agent loop asks a single
/// question whatever the provider called it
/// (`docs/architecture/unfinished-replies.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// A content filter stopped the reply (`content_filter`).
    ContentFilter,
    /// The model ended its reply, or the provider gave no reason at all.
    Finished,
    /// The reply filled the model's whole context window (Anthropic's
    /// `model_context_window_exceeded`).
    ContextWindow,
    /// The provider stopped the model at the output-token cap before it was
    /// done: `length` on Chat Completions and Ollama, `max_tokens` on
    /// Anthropic, `max_output_tokens` on the Responses API.
    OutputCap,
}

impl StreamOutcome {
    /// Why this stream ended ([`StopReason`]), read case-insensitively from
    /// `finish_reason` — a shim may pass through its provider's own
    /// `MAX_TOKENS`. An unknown or missing reason counts as a normal finish.
    #[must_use]
    pub fn stop_reason(&self) -> StopReason {
        let Some(reason) = self.finish_reason.as_deref() else {
            return StopReason::Finished;
        };
        let lower = reason.to_ascii_lowercase();
        match lower.as_str() {
            "model_context_window_exceeded" => StopReason::ContextWindow,
            "content_filter" => StopReason::ContentFilter,
            "length" | "max_tokens" | "max_output_tokens" => StopReason::OutputCap,
            _ => StopReason::Finished,
        }
    }
}

/// A streaming chat client bound to one [`ModelConfig`], optionally carrying
/// the tool definitions offered to the model (the `tools` array).
#[derive(Debug, Clone)]
pub struct OpenAiClient {
    cfg: ModelConfig,
    /// The Chat Completions `tools` array. Empty means no tools, and
    /// `tool_choice` is omitted. Set through [`OpenAiClient::with_tools`].
    tools: Vec<serde_json::Value>,
}

impl OpenAiClient {
    #[must_use]
    pub fn new(cfg: ModelConfig) -> Self {
        let tools = Vec::new();
        Self { tools, cfg }
    }

    /// Take the reasoning data this round's provider issued, scoped to the
    /// route that issued it. Tool rounds use it to carry thinking blocks and
    /// reasoning items back; a continuation of a truncated or empty reply
    /// uses it too, so the model need not re-derive its reasoning from zero.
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
                let stored = outcome.anthropic_thinking.take()?;
                let useful: Vec<AnthropicThinkingBlock> = stored
                    .into_iter()
                    .filter(|block| match block {
                        AnthropicThinkingBlock::Thinking { signature, .. } => !signature.is_empty(),
                        AnthropicThinkingBlock::Redacted { data } => !data.is_empty(),
                    })
                    .collect();
                if useful.is_empty() {
                    return None;
                }
                Some(ProviderReasoning {
                    route: ReasoningRoute::Anthropic(ReasoningRouteKey::for_config(&self.cfg)),
                    replay: ReasoningReplay::AnthropicBlocks(useful.into()),
                })
            }
            WireApi::Responses => {
                let stored = outcome.responses_reasoning.take()?;
                let encrypted: Vec<serde_json::Value> = stored
                    .into_iter()
                    .filter(|item| {
                        item.get("encrypted_content")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|content| !content.is_empty())
                    })
                    .collect();
                if encrypted.is_empty() {
                    return None;
                }
                Some(ProviderReasoning {
                    route: ReasoningRoute::Responses(ReasoningRouteKey::for_config(&self.cfg)),
                    replay: ReasoningReplay::ResponsesItems(encrypted.into()),
                })
            }
            WireApi::Ollama => None,
        }
    }

    /// Offer these tool definitions to the model (added to the payload as
    /// `tools` with `tool_choice: "auto"`). Empty means no tools are sent.
    #[must_use]
    pub fn with_tools(mut self, tools: Vec<serde_json::Value>) -> Self {
        self.tools = tools;
        self
    }

    /// Point this client at another **model** on the same provider — the
    /// `model:` of an agent definition (`docs/agents/subagents.md`).
    ///
    /// Thinking mode, vision and speed tier are dropped across the switch:
    /// all three were detected for the model being replaced, and sending a
    /// `reasoning` parameter to a model that does not reason — or
    /// `service_tier` to one that lists no tiers
    /// (`docs/providers/fast-mode.md`) — is exactly what makes a provider
    /// reject the whole request. Everything else — base, key, headers,
    /// provider kwargs, temperature, cache key — belongs to the provider and
    /// stays.
    #[must_use]
    pub fn with_model(mut self, model: &str) -> Self {
        self.cfg.model = model.to_string();
        self.cfg.service_tier = None;
        self.cfg.vision = None;
        self.cfg.thinking = None;
        self
    }

    /// The chat-completions endpoint (`{api_base}/chat/completions`),
    /// falling back to OpenAI when the base is empty.
    #[must_use]
    pub fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url(None))
    }

    /// The base each request is built on: an auth-seam override when one is
    /// supplied (a Copilot Business seat's own host), else the configured
    /// base, else OpenAI itself. Trailing slashes are trimmed.
    fn base_url(&self, override_base: Option<&str>) -> String {
        let chosen = override_base
            .filter(|base| !base.is_empty())
            .unwrap_or(&self.cfg.api_base);
        if chosen.is_empty() {
            "https://api.openai.com/v1".to_string()
        } else {
            chosen.trim_end_matches('/').to_string()
        }
    }

    /// Where this request goes — the path belongs to the wire format, not
    /// the provider: Responses and Chat Completions are different endpoints
    /// under the same base (`docs/providers/chatgpt.md`).
    fn request_url(&self, override_base: Option<&str>) -> String {
        let base = self.base_url(override_base);
        let path = match self.cfg.wire_api {
            crate::config::WireApi::Responses => "/responses",
            crate::config::WireApi::Anthropic => "/messages",
            crate::config::WireApi::Ollama => "/api/chat",
            crate::config::WireApi::Chat => "/chat/completions",
        };
        format!("{base}{path}")
    }

    /// The streaming request body as a JSON tree — `chat_request` serialized
    /// whole. This is the **tests'** view of the request; the wire uses
    /// [`request_stream`](Self::request_stream), which never builds the tree.
    #[must_use]
    pub fn build_payload(&self, messages: &[ChatMessage]) -> serde_json::Value {
        serde_json::to_value(self.chat_request(Cow::Borrowed(messages)))
            .unwrap_or(serde_json::Value::Null)
    }

    /// A Chat Completions request: model, messages, `stream: true` with the
    /// standard `stream_options.include_usage` (requesting the final usage
    /// frame app token accounting aligns with), optional temperature, the
    /// prompt-cache fields (`docs/providers/prompt-caching.md` — explicit
    /// `cache_control` breakpoints where a model needs them, plus the
    /// session's affinity key as `prompt_cache_key` / OpenRouter's
    /// `session_id`), any provider `extra_body` merged in (e.g.
    /// `venice_parameters`), and — for models that reason — the active
    /// thinking mode (`docs/providers/reasoning.md`).
    ///
    /// Every field but messages lives in one small tree; messages goes in
    /// **by reference** and is serialized in place. Materializing the whole
    /// conversation as a `Value` would copy megabytes of pasted base64 images
    /// once per turn, which `docs/architecture/memory.md` traces to process
    /// growth. Only explicitly cached models make a copy — a shallow one
    /// whose images are shared — so they can carry breakpoints.
    fn chat_request<'a>(&'a self, messages: Cow<'a, [ChatMessage]>) -> ChatRequest<'a> {
        let mut fields = serde_json::Map::new();
        fields.insert("stream".to_string(), json!(true));
        // Both bundled providers honour the standard OpenAI switch and answer
        // with a final usage frame (cache details included). A shim that does
        // not accept it can have it removed with `drop_params` (through
        // `drop_refused`, applied last) — a kwarg can change it, but TOML has
        // no null, so never remove it there.
        fields.insert("stream_options".to_string(), json!({"include_usage": true}));

        // Models with explicit caching (anthropic/qwen ids reached through an
        // OpenRouter-style aggregator) cache only marked blocks: give a copy
        // of the conversation ephemeral breakpoints. Implicitly cached
        // providers (OpenAI, Venice, …) keep the untouched plain-string form
        // — and so does a keyless provider: a user-run server (LM Studio's
        // `qwen/qwen3-8b`) spells its id the aggregator's way but charges no
        // prompt-cache fee for breakpoints.
        let messages = if !self.cfg.auth.key_optional()
            && crate::cache::needs_cache_breakpoints(&self.cfg.model)
        {
            let mut marked = messages.into_owned();
            crate::cache::apply_cache_breakpoints(&mut marked);
            Cow::Owned(marked)
        } else {
            messages
        };

        if let Some(key) = self.cfg.cache_key.as_deref().filter(|key| !key.is_empty()) {
            // The per-session affinity key: the standard OpenAI
            // `prompt_cache_key` (OpenRouter and Venice both accept it),
            // plus OpenRouter's own `session_id` so its router pins the
            // session to one upstream provider — a cache written on one
            // provider is unreadable on another. Venice rejects unknown
            // keys ("Unrecognized key(s)"), so `session_id` stays
            // OpenRouter-gated.
            fields.insert("prompt_cache_key".to_string(), json!(key));
            let openrouter = self
                .cfg
                .api_base
                .to_ascii_lowercase()
                .contains("openrouter");
            if openrouter {
                fields.insert("session_id".to_string(), json!(key));
            }
        }
        if let Some(temperature) = self.cfg.temperature {
            fields.insert("temperature".to_string(), json!(temperature));
        }
        // The chosen speed tier (`docs/providers/fast-mode.md`) — OpenAI's
        // own `service_tier`, accepted identically by chat completions and
        // the Responses wire. Always a tier listed in the model's record, so
        // no provider here sees a field its shim would reject.
        if let Some(tier) = self.cfg.service_tier.as_deref() {
            fields.insert("service_tier".to_string(), json!(tier));
        }
        // Output cap: the model's declared ceiling clamped to the
        // conservative default. Inserted before `extra_body`, so a provider
        // block's own `max_tokens` still wins (`drop_params` can remove it).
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
        for (key, value) in &self.cfg.extra_body {
            fields.insert(key.clone(), value.clone());
        }
        // Thinking is applied *after* `extra_body`, so the user's Ctrl+T
        // choice outranks a static value configured in the file (the footer
        // must never claim an effort level that a stale
        // `disable_thinking: true` silently overrides).
        if self.cfg.thinking.is_some() && self.cfg.known_chat_model().is_some() {
            // An explicit choice owns these fields. A stale, unsupported
            // choice must not fall through to another level in `extra_body`.
            for field in ["thinking", "reasoning_effort", "reasoning"] {
                fields.remove(field);
            }
        }
        if let Some(mode) = self.cfg.effective_chat_thinking() {
            // The field the provider's server reads: OpenRouter's `reasoning`
            // object by default, or OpenAI's top-level `reasoning_effort`
            // when the block declares it — never both, since the other is an
            // unknown field to a server reading one
            // (`docs/providers/user-providers.md`).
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
                // Native DeepSeek: a `thinking` object says whether the model
                // reasons, and an explicit ladder level rides beside it as
                // `reasoning_effort` — never OpenRouter's `reasoning` object,
                // which DeepSeek does not read
                // (`docs/research/deepseek-adaptation.md`).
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
            // Venice ignores `reasoning.enabled` — its switch is
            // `venice_parameters.disable_thinking`. A provider carrying a
            // `venice_parameters` table (the Venice family marker) keeps it
            // in sync with the mode; other table keys survive. A provider
            // without the table (OpenRouter) stays clean.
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
        // Last, so a field the server rejects is removed after everything
        // that might have inserted it (`docs/providers/user-providers.md`).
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

    /// The streaming request as a body reader plus its exact byte length.
    ///
    /// # Errors
    ///
    /// Fails when the local serializer thread cannot be started or dies.
    pub fn request_stream(&self, messages: Vec<ChatMessage>) -> Result<(BodyReader, u64)> {
        self.request_body(messages)
    }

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

    /// Stream one completion, calling `on_delta` for each non-empty split
    /// delta. Polls `cancel` between SSE frames and stops as soon as it
    /// fires.
    ///
    /// Returns the final accumulated split result. Boundary code — real HTTP.
    ///
    /// # Errors
    ///
    /// Transport failures, non-2xx responses and a fired `cancel` all become
    /// [`LlmError`].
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
        // How the request authenticates and where it goes: the stored key on
        // its scheme's header, and the configured base — resolution needs no IO.
        let auth = crate::auth::request_auth(&self.cfg)?;
        if cancel.is_cancelled() {
            return Err(LlmError::Cancelled);
        }
        *sent = true;
        let url = self.request_url(auth.base.as_deref());
        // Where to probe the host when sending fails
        // (`docs/providers/offline.md`): the same client, so the probe takes
        // the same path as the request did.
        let reach = Reachability::new(client.clone(), &url);
        // Ollama streams NDJSON, not SSE; the header says which.
        let accept = match self.cfg.wire_api {
            crate::config::WireApi::Ollama => "application/x-ndjson",
            _ => "text/event-stream",
        };
        let mut request = client
            .post(url)
            .header("accept", accept)
            .header("content-type", "application/json");
        if let Some(key) = &auth.bearer {
            request = request.bearer_auth(key);
        }
        for (name, value) in &self.cfg.extra_headers {
            request = request.header(name, value);
        }
        // The credential's own identity — the account a ChatGPT request
        // speaks for, and the client identity that account expects.
        for (name, value) in &auth.headers {
            request = request.header(name, value);
        }
        // The body streams from the serializer thread as the transport
        // uploads it — never held whole (`docs/architecture/memory.md`).
        let (body, length) = self.request_body(messages)?;
        request = request.body(reqwest::blocking::Body::sized(body, length));

        // All blocking network IO — the send/header exchange and every body
        // read — runs on a detached transport thread feeding this channel, so
        // the drain below can poll `cancel` every CANCEL_POLL_INTERVAL no
        // matter how long the network blocks (a one-MB image upload, a
        // provider stuck on headers, a stream stalled midway). On cancel the
        // receiver is dropped; the transport exits at its next channel send,
        // or when its current operation trips NET_OP_TIMEOUT on a silent
        // socket. Detached and bounded, never joined (the loop's
        // detach-don't-join discipline, docs/input/interrupt.md).
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || run_transport(request, &tx, &reach));
        let outcome = match self.cfg.wire_api {
            crate::config::WireApi::Chat => drain_stream(&rx, cancel, on_delta),
            crate::config::WireApi::Responses => drain_responses(&rx, cancel, on_delta),
            crate::config::WireApi::Anthropic => drain_anthropic(&rx, cancel, on_delta),
            crate::config::WireApi::Ollama => drain_ollama(&rx, cancel, on_delta),
        };
        outcome.map_err(|error| self.explain(error))
    }

    /// Add guidance to a failure so it names the next step: for Ollama the
    /// server command, for local servers the `/login` test, and for hosted
    /// providers the plan/quota/billing page. The advice modules own the
    /// status/code vocabulary; this only picks which one applies.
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
                // A server that is not running on this machine is not an
                // outage to wait out: the refusal becomes a bounded-retry
                // `ollama serve` suggestion, shown within seconds. A remote
                // host (Ollama's cloud, an `OLLAMA_HOST` elsewhere) keeps
                // waiting (`docs/providers/offline.md`).
                LlmError::Unreachable { host, message } => {
                    let base = self.base_url(None);
                    let local = crate::ollama::is_local_base(&base);
                    match crate::ollama::connection_advice(&base, &message).filter(|_| local) {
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
        // A keyless server on this machine refusing a connection means it is
        // not running (LM Studio closed, llama.cpp server not started): offer
        // the sentence `/login` tests with, on a bounded retry, like the
        // Ollama advice above, rather than waiting for the internet. A keyed
        // provider on `localhost` is a forwarding proxy and keeps waiting
        // (`docs/providers/offline.md`).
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
            // A pasted Anthropic key sees the same refusals, minus the
            // login-specific ones: the advice module distinguishes them by
            // status and code, so one module serves both.
            crate::config::AuthScheme::ApiKey
                if self.cfg.wire_api == crate::config::WireApi::Anthropic =>
            {
                crate::advice::anthropic_advice(*status, body)
            }
            // A pasted Cline key meets the signed-in plan and credit
            // refusals, plus a 401 worded for Cline's own client, which here
            // means the key (`docs/providers/cline.md`).
            crate::config::AuthScheme::ApiKey
                if crate::advice::is_cline_base(&self.cfg.api_base) =>
            {
                crate::advice::cline_advice(*status, body)
            }
            // A server the user runs: prompts longer than LM Studio's loaded
            // context, and tokens the server came to require after `/login`
            // saved its address (`docs/providers/local-models.md`).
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

/// A serialized Chat Completions request: the model, the conversation
/// **by reference** (or a marked copy for explicitly cached models — a
/// shallow copy whose images are shared), and every other field flattened
/// beside them. Built by [`OpenAiClient::chat_request`], written by
/// [`BodySource::write_to`].
#[derive(serde::Serialize)]
struct ChatRequest<'a> {
    model: Cow<'a, str>,
    messages: Messages<'a>,
    #[serde(flatten)]
    fields: serde_json::Map<String, serde_json::Value>,
}

/// The conversation part of the request. Assistant messages replay the
/// reasoning data issued by the matching route exactly as stored; when the
/// provider requires `reasoning_content` on every assistant turn, a missing
/// value is filled with an empty string; everything else serializes as-is.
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
            let replayable = message.role == "assistant"
                && (self.reasoning_content
                    || message.provider_reasoning.as_ref().is_some_and(|memo| {
                        matches!(
                            &memo.route,
                            crate::wire::ReasoningRoute::Chat(route)
                                if self.reasoning_route.as_ref() == Some(route)
                        )
                    }));
            if !replayable {
                seq.serialize_element(message)?;
                continue;
            }
            let memo = message.provider_reasoning.as_ref().filter(|memo| {
                matches!(
                    &memo.route,
                    crate::wire::ReasoningRoute::Chat(route)
                        if self.reasoning_route.as_ref() == Some(route)
                )
            });
            let mut value = serde_json::to_value(message).map_err(S::Error::custom)?;
            if let Some(object) = value.as_object_mut() {
                match memo.map(|memo| &memo.replay) {
                    Some(crate::wire::ReasoningReplay::Details(details, _)) => {
                        object.insert("reasoning_details".to_string(), json!(details.as_ref()));
                    }
                    Some(crate::wire::ReasoningReplay::Text(text)) => {
                        object.insert("reasoning_content".to_string(), json!(text.as_ref()));
                    }
                    _ => {
                        object.insert("reasoning_content".to_string(), json!(""));
                    }
                }
            }
            seq.serialize_element(&value)?;
        }
        seq.end()
    }
}

impl ChatRequest<'_> {
    /// A request that borrows nothing — what the serializer thread receives.
    /// A shallow copy: images stay shared.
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

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

/// Where to probe a host when a send fails (`docs/providers/offline.md`):
/// the request's own URL and the client it travelled through — same proxy,
/// trust roots and connection pool, so a successful probe proves the request
/// would have reached the host.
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

    /// Classify a send failure: [`LlmError::transport`] decides, and for a
    /// transport error the request does not blame on connect, the host
    /// itself is probed. Boundary code — the probe is real HTTP.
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

/// The transport thread: performs the blocking send, then forwards body
/// chunks to the drain over the channel. Every channel event is a `Result` —
/// bytes, or a failure that ends the stream (a transport error, or a
/// non-2xx status with its body); a clean EOF is just the sender being
/// dropped, and that disconnection is itself the signal. Every blocking
/// operation is bounded by [`NET_OP_TIMEOUT`]; a failed channel send (the
/// drain dropped the receiver after cancellation) exits early. Boundary
/// code — real HTTP.
fn run_transport(
    req: reqwest::blocking::RequestBuilder,
    tx: &Sender<Result<Vec<u8>>>,
    reach: &Reachability,
) {
    let mut response = match req.send() {
        Ok(response) => response,
        Err(error) => {
            // Classify here, while the typed error exists: a connection
            // that cannot be established waits for the network to return,
            // and everything else goes through bounded retries
            // (`docs/providers/offline.md`).
            let _ = tx.send(Err(reach.classify(&error)));
            return;
        }
    };
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body = response.text().unwrap_or_default();
        let _ = tx.send(Err(LlmError::Api { status, body }));
        return;
    }
    let mut chunk = [0u8; 8192];
    loop {
        let read = match response.read(&mut chunk) {
            // EOF: dropping `tx` tells the drain
            Ok(0) => return,
            Ok(read) => read,
            Err(error) => {
                // The connection existed, so this never waits — but the
                // cause (a reset, a stream closed early) is what the user
                // reads, not the client's bare `body error`.
                let _ = tx.send(Err(LlmError::body_read(&error)));
                return;
            }
        };
        // The drain is gone (cancelled): stop reading.
        if tx.send(Ok(chunk[..read].to_vec())).is_err() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Draining a stream
// ---------------------------------------------------------------------------

/// Drain a **Responses** stream (`docs/providers/chatgpt.md`). Same
/// cancellation rhythm and transport contract as [`drain_stream`]; only the
/// frame vocabulary differs, so both yield the same [`StreamOutcome`]
/// currency and nothing above this module can tell them apart.
///
/// The one structural difference: tool calls arrive **whole**, on a single
/// `response.output_item.done` frame, whereas Chat Completions trickles them
/// out as `tool_calls` fragments. So there is no accumulator here — the
/// fragments that *are* streamed (the name when an item opens, argument
/// deltas after it) are surfaced only under the item's `output_index`, for
/// the counters and the live preview, and the finished item supplies the
/// parts the fragments never carried (`responses::ToolStreams`,
/// `docs/ui/write-streaming.md`).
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
    // Which call each frame belongs to, and what each call has already sent:
    // that determines how much a finished item still owes the preview and
    // the counters.
    let mut previews = crate::responses::ToolStreams::default();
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
                if let Some(piece) = previews.opened(slot, &name) {
                    on_delta(Delta {
                        tool_calls: vec![piece],
                        ..Delta::default()
                    });
                }
            }
            crate::responses::ResponseEvent::ToolFragment { slot, delta } => {
                if !delta.is_empty() {
                    on_delta(Delta {
                        tool_calls: vec![previews.fragment(slot, delta)],
                        ..Delta::default()
                    });
                }
            }
            crate::responses::ResponseEvent::ToolCall { slot, call } => {
                if let Some(piece) = previews.finished(slot, &call) {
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
                usage: reported,
                status,
                reason,
                reasoning_items: final_items,
            } => {
                for item in final_items.unwrap_or_default() {
                    push_reasoning_item(&mut reasoning_items, item);
                }
                if reported.is_some() {
                    usage = reported;
                }
                // A round that asked for tools ended *for* those tools, and
                // the agent loop uses this to decide whether to go again. An
                // unfinished round says why it stopped early: the reason,
                // not the bare `incomplete` status, is what separates a reply
                // cut at the output cap from other truncations
                // (docs/architecture/unfinished-replies.md).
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
    let mut outcome = StreamOutcome {
        text: crate::thinking::ChatStreamResult {
            response: text,
            reasoning,
        },
        tool_calls,
        ..StreamOutcome::default()
    };
    outcome.finish_reason = finish_reason;
    outcome.usage = usage;
    outcome.responses_reasoning = (!reasoning_items.is_empty()).then_some(reasoning_items);
    Ok(outcome)
}

/// Add a reasoning item to the list, deduplicated by `id`: the stream's
/// `output_item.done` and the final `response.completed` often each deliver
/// it once.
fn push_reasoning_item(items: &mut Vec<serde_json::Value>, item: serde_json::Value) {
    if let Some(id) = item.get("id").and_then(serde_json::Value::as_str) {
        let duplicate = items.iter().any(|seen| {
            seen.get("id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|seen_id| seen_id == id)
        });
        if duplicate {
            return;
        }
    }
    items.push(item);
}

/// Drain an **Anthropic** Messages stream. The framing and cancel rhythm are
/// the ones every drain uses; folding a frame into a round is
/// [`crate::anthropic::MessageAccumulator`]'s job, kept separate from the
/// byte loop so it stays as testable as a pure per-frame parser would be.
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
        let frame = match std::str::from_utf8(line) {
            Ok(frame) => frame,
            Err(_) => return SseStep::Continue,
        };
        // An `event:` line names the same thing the payload's own `type`
        // does, so only `data` is read — one fewer place the two can disagree.
        let data = match sse_data(frame) {
            Some(data) => data,
            None => return SseStep::Continue,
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
            Step::Failed(message) => in_band_failure(message),
        }
    })?;
    let thinking = acc.thinking_blocks().to_vec();
    let (tool_calls, finish_reason, usage) = acc.finish();
    let mut outcome = StreamOutcome {
        text: crate::thinking::ChatStreamResult {
            response: text,
            reasoning,
        },
        tool_calls,
        finish_reason,
        usage,
        ..StreamOutcome::default()
    };
    outcome.anthropic_thinking = (!thinking.is_empty()).then_some(thinking);
    Ok(outcome)
}

/// [`drain_stream`]'s Ollama sibling, running on the same [`pump_lines`]
/// byte loop — an NDJSON stream is one JSON object per line, exactly what
/// the pump already hands out — so Esc is honoured identically on all four
/// wire formats. The folding is [`crate::ollama::ChatAccumulator`]'s.
fn drain_ollama(
    rx: &Receiver<Result<Vec<u8>>>,
    cancel: &CancelToken,
    mut on_delta: impl FnMut(Delta),
) -> Result<StreamOutcome> {
    use crate::ollama::Step;

    let mut acc = crate::ollama::ChatAccumulator::default();
    pump_lines(rx, cancel, &mut |line: &[u8]| {
        let text = match std::str::from_utf8(line) {
            Ok(text) => text,
            Err(_) => return SseStep::Continue,
        };
        match acc.on_line(text) {
            Step::Delta(delta) => {
                on_delta(delta);
                // The final frame may carry its own text; it is still the
                // final frame.
                match acc.is_finished() {
                    true => SseStep::Done,
                    false => SseStep::Continue,
                }
            }
            Step::Continue => SseStep::Continue,
            Step::Done => SseStep::Done,
            Step::Failed(message) => in_band_failure(message),
        }
    })?;
    if let Some(tail) = acc.flush() {
        on_delta(tail);
    }
    let text = acc.text();
    let (tool_calls, finish_reason, usage) = acc.finish();
    Ok(StreamOutcome {
        usage,
        finish_reason,
        tool_calls,
        text,
        ..StreamOutcome::default()
    })
}

/// Split transport bytes into SSE lines and hand each to `on_line`, polling
/// `cancel` between chunks so Esc is honoured within
/// [`CANCEL_POLL_INTERVAL`] however long the network blocks. Returns at the
/// first [`SseStep::Done`], at a clean EOF (flushing a final incomplete
/// line first), or with the failure that ends the stream.
///
/// Shared by every wire format — cancellation discipline and the transport
/// contract are identical however a frame is spelled.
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
                    if byte == b'\n' {
                        let step = on_line(&line);
                        line.clear();
                        match step {
                            SseStep::Continue => {}
                            SseStep::Done => return Ok(()),
                            SseStep::Fail(error) => return Err(error),
                        }
                    } else {
                        line.push(byte);
                    }
                }
            }
            Ok(Err(error)) => return Err(error),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                // A clean EOF. A server that wrote its last frame without a
                // trailing newline still gets it parsed; a bare `[DONE]`
                // becomes a no-op line.
                if !line.is_empty()
                    && let SseStep::Fail(error) = on_line(&line)
                {
                    return Err(error);
                }
                return Ok(());
            }
        }
    }
}

/// Drain a streamed Chat Completions response: reassemble SSE lines across
/// arbitrary chunk boundaries, dispatch each through [`process_sse_line`],
/// and poll `cancel` every [`CANCEL_POLL_INTERVAL`] whenever the channel is
/// quiet — so Esc/quit is acknowledged promptly even if the transport is
/// stuck in a long network operation. A disconnected channel is a clean EOF
/// (flush any final buffered line first, so a stream with no trailing
/// newline still parses). Pure with respect to the network — unit-tested by
/// feeding the channel directly.
///
/// A last-resort EOF: if the whole series of buffers turned out to be one
/// JSON completion — because the provider ignored `stream: true` or a shim
/// does not stream buffered replies — parse it once as a complete response
/// (content, reasoning and usage all together). Without this, a
/// `stream_options`-carrying request to a server that rejects or ignores
/// frames would yield nothing at all. The signature of "not SSE" is strict:
/// not one line in the series was SSE framing, not even a keep-alive comment —
/// a plain-JSON body never uses those forms (raw newlines cannot appear in a
/// JSON string), so a response carrying *any* stream evidence goes down the
/// SSE path. Ordinary SSE already parsed dully returns unchanged; only the
/// empty path is examined.
fn drain_stream(
    rx: &Receiver<Result<Vec<u8>>>,
    cancel: &CancelToken,
    on_delta: impl FnMut(Delta),
) -> Result<StreamOutcome> {
    drain_chat(rx, cancel, on_delta, false)
}

/// [`drain_stream`], with `capture_details` selecting whether OpenRouter's
/// structured reasoning blocks are also collected.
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
    // A response that ignored `stream: true` has no SSE framing at all —
    // collect its raw lines (bounded) so EOF can fall back to parsing one
    // plain JSON completion rather than reporting a clean empty stream.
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
            } // past the cap the tail is dropped — the fallback then errors
        }
        if let Some(buffer) = details.as_mut()
            && let Ok(text) = std::str::from_utf8(line)
            && let Some(data) = sse_data(text)
        {
            buffer.feed(data);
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
    // No SSE framing at all: the provider answered with a plain body — a
    // shim ignoring `stream:true` and returning the whole JSON completion,
    // or a bare JSON error on a 200. Parse it as one payload; an
    // unparseable non-empty body is a decoding failure, never a clean empty
    // completion.
    if !saw_sse_framing {
        let body_text = String::from_utf8_lossy(&raw_body);
        let body = body_text.trim();
        if !body.is_empty() {
            if let Some(buffer) = details.as_mut() {
                buffer.feed(body);
            }
            let mut yielded = false;
            if let SseStep::Fail(error) = process_payload(
                body,
                &mut splitter,
                &mut tools,
                &mut finish_reason,
                &mut usage,
                &mut |delta| {
                    yielded = true;
                    on_delta(delta);
                },
            ) {
                return Err(error);
            }
            if !yielded && tools.is_empty() && finish_reason.is_none() {
                return Err(LlmError::Decode(
                    "the 200 response was not an SSE stream and did not parse as a chat completion"
                        .to_string(),
                ));
            }
        }
    }
    // Surface anything buffered mid-tag, so an EOF inside a partial
    // ` thinking`/`</think>` fragment does not swallow it.
    let (response_tail, reasoning_tail) = splitter.flush();
    if !response_tail.is_empty() || !reasoning_tail.is_empty() {
        on_delta(Delta {
            response: response_tail,
            reasoning: reasoning_tail,
            tool_calls: Vec::new(),
        });
    }
    Ok(StreamOutcome {
        text: splitter.finish(),
        tool_calls: tools.finish(),
        finish_reason,
        usage,
        chat_reasoning_details: details.and_then(crate::chat_reasoning::DetailBuffer::finish),
        ..StreamOutcome::default()
    })
}

// ---------------------------------------------------------------------------
// Tool-call accumulation
// ---------------------------------------------------------------------------

/// Folds streamed `tool_calls` fragments into complete calls. Streamed
/// arguments arrive as raw JSON string pieces that must be concatenated
/// before parsing; the shape varies by provider, which makes this a brittle
/// spot worth separating and unit-testing. See `docs/tools/tools.md`.
#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    calls: Vec<PartialToolCall>,
}

#[derive(Debug, Default)]
struct PartialToolCall {
    /// The wire `index`, when the provider sends one (some reuse it for
    /// parallel calls; the non-streaming `message.tool_calls` array omits it).
    index: Option<usize>,
    id: String,
    name: String,
    arguments: String,
}

impl ToolCallAccumulator {
    /// Fold one streamed tool-call fragment. `id`/`name` override when
    /// non-empty (they arrive once); `arguments` pieces concatenate. A
    /// fragment carrying a *different*, non-empty `id` from the entry it
    /// would continue is a new parallel call, never a merge — providers such
    /// as Gemini's OpenAI layer reuse index 0 for each parallel call, and the
    /// non-streaming `message.tool_calls` shape omits `index` entirely, so
    /// keying on index alone would corrupt distinct calls into one.
    ///
    /// Returns the **slot** the fragment folded into — its entry's position,
    /// stable within the round — which is the identity its streamed piece
    /// carries ([`ToolCallFragment::index`],
    /// `docs/ui/write-streaming.md`). The wire `index` alone cannot serve:
    /// it repeats across the calls above.
    fn push(
        &mut self,
        index: Option<usize>,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
    ) -> usize {
        // Which entry would this fragment continue? With an index, the latest
        // entry carrying it (so later content follows the same split); with
        // none, simply the latest entry.
        let candidate = match index {
            Some(wire_index) => self
                .calls
                .iter()
                .rposition(|call| call.index == Some(wire_index)),
            None => self.calls.len().checked_sub(1),
        };
        let candidate = candidate.filter(|&position| match id {
            Some(id) if !id.is_empty() => {
                self.calls[position].id.is_empty() || self.calls[position].id == id
            }
            _ => true,
        });
        let slot = match candidate {
            Some(position) => position,
            None => {
                self.calls.push(PartialToolCall {
                    index,
                    ..PartialToolCall::default()
                });
                self.calls.len() - 1
            }
        };
        {
            let entry = &mut self.calls[slot];
            if let Some(fresh) = id.filter(|id| !id.is_empty()) {
                entry.id = fresh.to_string();
            }
            if let Some(fresh) = name.filter(|name| !name.is_empty()) {
                entry.name = fresh.to_string();
            }
            if let Some(fragment) = arguments {
                entry.arguments.push_str(fragment);
            }
        }
        slot
    }

    /// Has any tool-call delta been seen?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// The finished calls in stream order (deltas with no name are dropped —
    /// an incomplete fragment); a call with no id gets a synthesized
    /// `call_{index}` (its position when the wire sent no index), so result
    /// messages can still pair with it.
    #[must_use]
    pub fn finish(self) -> Vec<ToolCallRequest> {
        let mut finished = Vec::with_capacity(self.calls.len());
        for (position, call) in self.calls.into_iter().enumerate() {
            if call.name.is_empty() {
                continue;
            }
            let id = if call.id.is_empty() {
                format!("call_{}", call.index.unwrap_or(position))
            } else {
                call.id
            };
            finished.push(ToolCallRequest {
                id,
                name: call.name,
                arguments: call.arguments,
            });
        }
        finished
    }
}

/// What one processed SSE line means to the drain loop.
enum SseStep {
    /// Keep reading (a delta was emitted, or the line was skippable).
    Continue,
    /// The `data: [DONE]` sentinel — the stream is complete.
    Done,
    /// The provider reported a failure in-band with an `{"error": …}` frame
    /// (aggregators send these on an HTTP 200 stream and then close without
    /// `[DONE]`) — the stream failed, and the round must surface it.
    Fail(LlmError),
}

/// Parse and dispatch one SSE line's bytes: skip non-`data:` lines and empty
/// deltas, feed text/reasoning to `splitter` (emitting through `on_delta`),
/// fold any `tool_calls` fragments into `tools`, and record
/// `finish_reason`. Invalid UTF-8 is skipped, never fatal.
fn process_sse_line(
    line: &[u8],
    splitter: &mut ThinkingSplitter,
    tools: &mut ToolCallAccumulator,
    finish_reason: &mut Option<String>,
    usage: &mut Option<TokenUsage>,
    on_delta: &mut impl FnMut(Delta),
) -> SseStep {
    match std::str::from_utf8(line).ok().and_then(sse_data) {
        Some("[DONE]") => SseStep::Done,
        Some(data) => process_payload(data, splitter, tools, finish_reason, usage, on_delta),
        None => SseStep::Continue,
    }
}

/// Parse and dispatch one JSON payload through the same machinery (the body
/// of a `data:` frame — or, at EOF, a whole non-SSE response body): surface
/// in-band errors, feed text/reasoning to `splitter`, fold `tool_calls`
/// fragments into `tools`, and record `finish_reason`.
fn process_payload(
    data: &str,
    splitter: &mut ThinkingSplitter,
    tools: &mut ToolCallAccumulator,
    finish_reason: &mut Option<String>,
    usage: &mut Option<TokenUsage>,
    on_delta: &mut impl FnMut(Delta),
) -> SseStep {
    if let Some(error) = failure_in_frame(data) {
        return SseStep::Fail(error);
    }
    // The round's usage rides on one (usually final) frame — capture the last
    // non-empty report; before it, delta frames carry `"usage": null`.
    if let Some(report) = counts_in_frame(data) {
        *usage = Some(report);
    }
    // Tool-call fragments and the finish reason ride the same JSON frame as
    // text deltas — fold them before the content early-return, so a
    // tool-only frame (no content) is never skipped. Each name/argument
    // fragment is also surfaced under the slot it folded into, so the caller
    // can count tokens spent *producing* the call
    // (docs/ui/status-indicator.md) and preview it
    // (docs/ui/write-streaming.md).
    let (fragments, reason) = calls_in_frame(data);
    if reason.is_some() {
        *finish_reason = reason;
    }
    let mut pieces: Vec<ToolCallFragment> = Vec::new();
    for fragment in fragments {
        let slot = tools.push(
            fragment.index,
            fragment.id.as_deref(),
            fragment.name.as_deref(),
            fragment.arguments.as_deref(),
        );
        let ToolCallDeltaParsed {
            name, arguments, ..
        } = fragment;
        let piece = ToolCallFragment {
            index: slot,
            name: name.unwrap_or_default(),
            arguments: arguments.unwrap_or_default(),
        };
        if piece.name.is_empty() && piece.arguments.is_empty() {
            continue;
        }
        pieces.push(piece);
    }
    let (content, reasoning) = parse_sse_data(data);
    // Nothing presentable in this frame (a keep-alive, or a finish_reason-only
    // frame).
    if content.is_empty() && reasoning.is_empty() && pieces.is_empty() {
        return SseStep::Continue;
    }
    let (response_delta, reasoning_delta) = splitter.feed(&content, &reasoning);
    if !response_delta.is_empty() || !reasoning_delta.is_empty() || !pieces.is_empty() {
        on_delta(Delta {
            response: response_delta,
            reasoning: reasoning_delta,
            tool_calls: pieces,
        });
    }
    SseStep::Continue
}

/// An SSE-frame failure with no HTTP status of its own.
fn in_band_failure(message: String) -> SseStep {
    SseStep::Fail(LlmError::Api {
        status: 0,
        body: message,
    })
}

/// The wire shape of an in-band error frame: `{"error": {"message", "code"?}}`.
/// A code is usually numeric to resemble an HTTP status (OpenRouter), but
/// some providers send a string label — both map to [`LlmError::Api`] (a
/// string code becomes status 0, keeping the message). The error stays a
/// borrowed slice, so a frame not naming one — every ordinary delta,
/// including `"error": null` — costs only its usual scan, while a
/// string-valued error (`{"error": "Model unloaded."}`) is read as its
/// message.
#[derive(Debug, Deserialize)]
struct ErrorPayload<'a> {
    #[serde(borrow, rename = "error")]
    alert: &'a serde_json::value::RawValue,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    #[serde(default, rename = "message")]
    text: Option<String>,
    #[serde(default, rename = "code")]
    status: Option<serde_json::Value>,
}

/// Detect an in-band failure in one SSE `data:` payload: an `{"error": …}`
/// frame, or a frame that is **only a JSON string** — how LM Studio reports
/// that the prompt outgrew the context its model was loaded with, before it
/// closes the stream (`docs/providers/local-models.md`); skipped, that would
/// end the round with neither reply nor error. An ordinary delta frame
/// returns `None` (including unparsable ones — they are still skipped, and a
/// keep-alive should not kill the stream).
fn failure_in_frame(data: &str) -> Option<LlmError> {
    fn api_error(body: String) -> Option<LlmError> {
        if body.trim().is_empty() {
            return None;
        }
        Some(LlmError::Api { status: 0, body })
    }
    if data.trim_start().starts_with('"') {
        return api_error(serde_json::from_str(data).ok()?);
    }
    let payload: ErrorPayload = serde_json::from_str(data).ok()?;
    let raw = payload.alert.get();
    if raw.trim_start().starts_with('"') {
        return api_error(serde_json::from_str(raw).ok()?);
    }
    let error: ErrorBody = serde_json::from_str(raw).ok()?;
    let status = match error.status.as_ref().and_then(serde_json::Value::as_u64) {
        Some(code) => u16::try_from(code).unwrap_or(0),
        None => 0,
    };
    let body = match error.text.filter(|text| !text.trim().is_empty()) {
        Some(text) => text,
        None => data.to_string(),
    };
    Some(LlmError::Api { status, body })
}

/// The cap on raw body bytes kept by [`drain_stream`] for the EOF
/// JSON-completion fallback — an ordinary completion fits comfortably; past
/// it the fallback gives up and reports a decoding error rather than growing.
const RAW_BODY_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Is this line SSE framing (any field line or comment line)? A plain JSON
/// body line never is: a raw newline cannot appear inside a JSON string, so
/// body lines begin with `{`, whitespace or a quoted key — never
/// `data:`/`:`.
fn is_sse_framing(line: &[u8]) -> bool {
    const FIELD_PREFIXES: [&[u8]; 5] = [b"data:", b"event:", b"id:", b"retry:", b":"];
    FIELD_PREFIXES.iter().any(|prefix| line.starts_with(prefix))
}

/// Extract the `data:` payload of an SSE line, or `None` for a comment, an
/// empty line, or another field. One optional space after the colon is
/// stripped.
fn sse_data(line: &str) -> Option<&str> {
    let payload = line.strip_prefix("data:")?;
    let payload = match payload.strip_prefix(' ') {
        Some(trimmed) => trimmed,
        None => payload,
    };
    Some(payload.trim_end_matches(['\r', '\n']))
}

/// The wire shape of one streamed chunk. `choices[].delta` carries
/// incremental text; a non-streaming server may put it under `message`
/// instead.
#[derive(Debug, Deserialize)]
struct StreamPayload {
    #[serde(default, rename = "choices")]
    frames: Vec<StreamChoice>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default, rename = "finish_reason")]
    stop: Option<String>,
    #[serde(default, rename = "message")]
    whole: Option<StreamDelta>,
    #[serde(default, rename = "delta")]
    step: Option<StreamDelta>,
}

#[derive(Debug, Default, Deserialize)]
struct StreamDelta {
    #[serde(default, rename = "tool_calls")]
    calls: Option<Vec<ToolCallDelta>>,
    #[serde(default, rename = "reasoning")]
    thought: Option<String>,
    #[serde(default, rename = "reasoning_content")]
    thought_alt: Option<String>,
    #[serde(default, rename = "content")]
    visible: Option<String>,
}

/// One streamed `tool_calls[]` entry — the fragmented Chat Completions
/// shape. `index` stays `None` when absent (the non-streaming
/// `message.tool_calls` array has none), so the accumulator can tell "no
/// index" from "index 0".
#[derive(Debug, Deserialize)]
struct ToolCallDelta {
    #[serde(default, rename = "function")]
    body: Option<FunctionDelta>,
    #[serde(default, rename = "id")]
    call_id: Option<String>,
    #[serde(default, rename = "index")]
    slot: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct FunctionDelta {
    #[serde(default, rename = "arguments")]
    args: Option<String>,
    #[serde(default, rename = "name")]
    label: Option<String>,
}

/// One parsed tool-call fragment, flattened for the accumulator.
struct ToolCallDeltaParsed {
    arguments: Option<String>,
    name: Option<String>,
    id: Option<String>,
    index: Option<usize>,
}

/// Extract `tool_calls` fragments and the `finish_reason` from one SSE
/// `data:` frame (a second parse of the same JSON; [`parse_sse_data`] focuses
/// on content/reasoning). An unparsable frame yields nothing.
fn calls_in_frame(data: &str) -> (Vec<ToolCallDeltaParsed>, Option<String>) {
    let Ok(payload) = serde_json::from_str::<StreamPayload>(data) else {
        return (Vec::new(), None);
    };
    let mut calls = Vec::new();
    let mut finish = None;
    for choice in payload.frames {
        if let Some(reason) = choice.stop.filter(|reason| !reason.is_empty()) {
            finish = Some(reason);
        }
        let delta = choice.step.or(choice.whole).unwrap_or_default();
        for call in delta.calls.into_iter().flatten() {
            let (name, arguments) = match call.body {
                Some(function) => (function.label, function.args),
                None => (None, None),
            };
            calls.push(ToolCallDeltaParsed {
                index: call.slot,
                id: call.call_id,
                name,
                arguments,
            });
        }
    }
    (calls, finish)
}

/// The `usage` block of a streamed frame (or a whole non-SSE completion) —
/// OpenAI's billing shape, with prompt-cache details nested under
/// `prompt_tokens_details`, plus the top-level `cache_read_input_tokens` /
/// `cache_creation_input_tokens` aliases that Venice- and Anthropic-style
/// shims send. Every field defaults, so a partial report still parses.
#[derive(Debug, Default, Deserialize)]
struct UsagePayload {
    #[serde(default, rename = "cache_creation_input_tokens")]
    cache_write: Option<u64>,
    #[serde(default, rename = "cache_read_input_tokens")]
    cache_read: Option<u64>,
    #[serde(default, rename = "completion_tokens_details")]
    output_detail: Option<CompletionTokensDetails>,
    #[serde(default, rename = "prompt_tokens_details")]
    input_detail: Option<PromptTokensDetails>,
    #[serde(default, rename = "completion_tokens")]
    output: Option<u64>,
    #[serde(default, rename = "prompt_tokens")]
    input: Option<u64>,
    /// DeepSeek's spelling of a cache **read** (`prompt_cache_hit_tokens`),
    /// top-level beside `prompt_tokens`; its `prompt_cache_miss_tokens` is
    /// the complement, so there is no write count
    /// (`docs/providers/deepseek.md`).
    #[serde(default, rename = "prompt_cache_hit_tokens")]
    hits: Option<u64>,
    /// Kimi's top-level spelling of the same number (`cached_tokens`).
    #[serde(default, rename = "cached_tokens")]
    plain_cached: Option<u64>,
}

/// The `completion_tokens_details` block: a breakdown of what the round
/// *generated*. Only the reasoning part matters here — it is what the
/// `Thought for …` cell reports (`docs/ui/thinking-stream.md`).
#[derive(Debug, Default, Deserialize)]
struct CompletionTokensDetails {
    #[serde(default, rename = "reasoning_tokens")]
    thoughts: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct PromptTokensDetails {
    /// The Anthropic-style spelling some shims nest here instead.
    #[serde(default, rename = "cache_creation_input_tokens")]
    written_alt: Option<u64>,
    /// OpenRouter's cache-write spelling.
    #[serde(default, rename = "cache_write_tokens")]
    written: Option<u64>,
    #[serde(default, rename = "cached_tokens")]
    read: Option<u64>,
}

/// Extract one frame's usage report as [`TokenUsage`], or `None` when the
/// frame carries no usage (`"usage": null` on delta frames) or an all-zero
/// block (meaningless — never a real round). A third targeted parse of the
/// same JSON, like [`parse_sse_tool_calls`].
fn counts_in_frame(data: &str) -> Option<TokenUsage> {
    #[derive(Deserialize)]
    struct UsageEnvelope {
        #[serde(default, rename = "usage")]
        report: Option<UsagePayload>,
    }
    let envelope: UsageEnvelope = serde_json::from_str(data).ok()?;
    let counts = envelope.report?;
    let input = counts.input.unwrap_or(0);
    let output = counts.output.unwrap_or(0);
    if input == 0 && output == 0 {
        return None;
    }
    let details = counts.input_detail.as_ref();
    let cached = details
        .and_then(|details| details.read)
        // DeepSeek and Kimi put the hit count at the top level rather than
        // under `prompt_tokens_details` (`docs/providers/deepseek.md`);
        // reading only the nested shape would count their cache reads as
        // fresh input, making them look slower and dearer than they are.
        .or(counts.hits)
        .or(counts.plain_cached)
        .or(counts.cache_read)
        .unwrap_or(0);
    let cache_write = details
        .and_then(|details| details.written)
        .or_else(|| details.and_then(|details| details.written_alt))
        .or(counts.cache_write)
        .unwrap_or(0);
    let reasoning = counts
        .output_detail
        .as_ref()
        .and_then(|details| details.thoughts)
        .unwrap_or(0);
    Some(TokenUsage {
        reasoning,
        cache_write,
        cached,
        output,
        input,
    })
}

/// Parse an SSE `data:` JSON payload into `(content, reasoning)`,
/// concatenating across choices (chat completions almost always has exactly
/// one). An unparsable payload yields empty deltas (skipped by the caller),
/// never an error — a provider's keep-alive or non-delta frame must not kill
/// the stream.
fn parse_sse_data(data: &str) -> (String, String) {
    let Ok(payload) = serde_json::from_str::<StreamPayload>(data) else {
        return (String::new(), String::new());
    };
    let mut content = String::new();
    let mut reasoning = String::new();
    for choice in payload.frames {
        let delta = choice.step.or(choice.whole).unwrap_or_default();
        if let Some(chunk) = delta.visible {
            content.push_str(&chunk);
        }
        if let Some(chunk) = delta.thought_alt.or(delta.thought) {
            reasoning.push_str(&chunk);
        }
    }
    (content, reasoning)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod body_tests;
