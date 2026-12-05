//! The real LLM backend: an OpenAI-compatible streaming client and the pieces
//! that plug it into the app's [`ReplySource`](crate::stream::ReplySource) seam.
//!
//! This is the **I/O boundary** for a real model (like `main.rs`/`term.rs`): the
//! only place that speaks HTTP. The pure cores — [`config`] (the `providers.toml`
//! parse), [`thinking`] (the reasoning splitter), [`models::parse_models`], and
//! the payload/endpoint builders in [`openai`] — are unit-tested; the network
//! calls are verified by hand. See `docs/providers/llm.md`.
//!
//! Streaming runs on a plain OS thread (the
//! [`ReplySource::spawn`](crate::stream::ReplySource::spawn) contract), so
//! the HTTP client is **blocking** `reqwest`: a response is a `std::io::Read` we
//! drain line-by-line for SSE frames while polling the
//! [`CancelToken`](crate::stream::CancelToken) — the same cooperative-cancel
//! shape as `DummyAi`, with no nested tokio runtime.

pub use zeroth_kernel::agent;
pub use zeroth_kernel::agent_tools;
pub use zeroth_kernel::approval;
pub use zeroth_kernel::ask_gate as ask;
pub use zeroth_kernel::backend;
pub use zeroth_kernel::classifier;
pub use zeroth_kernel::compact_retry;
pub use zeroth_kernel::exec;
pub use zeroth_kernel::hooks;
pub use zeroth_kernel::secret_exec;
pub use zeroth_kernel::skill;
pub use zeroth_kernel::subagent;
pub use zeroth_kernel::task;
pub use zeroth_kernel::web_exec;
pub use zeroth_kernel::wire_history;
pub use zeroth_providers::advice;
pub use zeroth_providers::anthropic;
pub use zeroth_providers::auth;
pub use zeroth_providers::body;
pub use zeroth_providers::cache;
pub use zeroth_providers::chat_reasoning;
pub use zeroth_providers::config;
pub use zeroth_providers::keystore;
pub use zeroth_providers::local;
pub use zeroth_providers::models;
pub use zeroth_providers::ollama;
pub use zeroth_providers::openai;
pub use zeroth_providers::opencode;
pub use zeroth_providers::responses;
pub use zeroth_providers::retry;
pub use zeroth_providers::settings;
pub use zeroth_providers::thinking;
pub use zeroth_providers::tool_arguments;
pub use zeroth_tools as tools;

// Keep the existing library paths while both clients use one policy crate.
pub use zeroth_providers::{reasoning, service_tier};

pub use crate::images::AttachmentUrl;
pub use backend::LlmBackend;
pub use config::{AuthScheme, ModelConfig, ProvidersFile, ReasoningParam, Selection, WireApi};
pub use keystore::EnvFile;
pub use models::ModelEntry;
pub use reasoning::{ReasoningEffort, ReasoningSupport, ThinkingMode};
pub use service_tier::{STANDARD_LABEL, ServiceTier, SpeedState};
pub use settings::{ModelSelection, Settings, SpeedSettings, ThinkingSettings, env_outranks};
pub use tool_arguments::ToolArguments;
pub type Result<T> = std::result::Result<T, LlmError>;

pub use zeroth_providers::wire::{
    CacheControl, ChatMessage, ContentPart, LlmError, MessageContent, ProviderReasoning,
    ToolCallSpec,
};

pub use zeroth_providers::util::{
    antigravity_transport_text, ephemeral_client, host_label, http_client, transport_message,
    truncate_chars,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_constructors_set_role() {
        assert_eq!(ChatMessage::system("a").role, "system");
        assert_eq!(ChatMessage::user("a").role, "user");
        assert_eq!(ChatMessage::assistant("a").role, "assistant");
    }

    #[test]
    fn text_content_serializes_as_a_bare_string() {
        // The classic chat-completions shape: `"content": "hi"` — every
        // OpenAI-compatible endpoint accepts it, so imageless messages (the
        // overwhelmingly common case) never pay the parts-array form.
        let json = serde_json::to_value(ChatMessage::user("hi")).unwrap();
        assert_eq!(json, serde_json::json!({"role": "user", "content": "hi"}));
    }

    #[test]
    fn parts_content_serializes_as_the_openai_multimodal_array() {
        let msg = ChatMessage::with_parts(
            "user",
            vec![
                ContentPart::text("what is this?"),
                ContentPart::image("data:image/png;base64,AAAA"),
            ],
        );
        let json = serde_json::to_value(msg).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": "what is this?"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
                ],
            })
        );
    }

    #[test]
    fn cloning_a_message_shares_its_image_bytes() {
        // A turn's request is built from a copy of the conversation and every
        // agentic round copies it again: an attachment's megabytes of base64
        // must ride those copies by reference (`docs/architecture/memory.md`).
        let msg = ChatMessage::with_parts(
            "user",
            vec![
                ContentPart::text("look"),
                ContentPart::image("data:image/png;base64,AAAA"),
            ],
        );
        let copy = msg.clone();
        let (MessageContent::Parts(a), MessageContent::Parts(b)) = (&msg.content, &copy.content)
        else {
            panic!("parts");
        };
        let (ContentPart::ImageUrl { image_url: a }, ContentPart::ImageUrl { image_url: b }) =
            (&a[1], &b[1])
        else {
            panic!("an image part");
        };
        assert!(
            AttachmentUrl::ptr_eq(&a.url, &b.url),
            "one allocation, shared"
        );
    }

    #[test]
    fn assistant_tool_call_message_serializes_the_tool_calls_array() {
        let msg = ChatMessage::assistant_tool_calls(
            "",
            vec![ToolCallSpec::function(
                "call_1",
                "bash",
                r#"{"command":"ls"}"#,
            )],
        );
        let json = serde_json::to_value(msg).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}
                }]
            })
        );
    }

    #[test]
    fn cloning_a_message_shares_its_verbatim_tool_arguments() {
        let arguments = r#" { "path": "猫.tsx", "content": "a\n\"b\"\\c" } "#;
        let message = ChatMessage::assistant_tool_calls(
            "",
            vec![ToolCallSpec::function("call_write", "write", arguments)],
        );
        let copy = message.clone();
        let original = &message.tool_calls[0].function.arguments;
        let cloned = &copy.tool_calls[0].function.arguments;
        assert_eq!(original.as_str(), arguments);
        assert_eq!(cloned.as_str(), arguments);
        assert_eq!(
            original.as_ptr(),
            cloned.as_ptr(),
            "request snapshots must share the generated source allocation"
        );
    }

    #[test]
    fn tool_arguments_serialize_with_the_original_json_bytes() {
        let arguments = r#" { "path": "猫.tsx", "content": "a\n\"b\"\\c" } "#;
        let message = ChatMessage::assistant_tool_calls(
            "",
            vec![ToolCallSpec::function("call_write", "write", arguments)],
        );
        assert_eq!(
            serde_json::to_string(&message).expect("message serializes"),
            r#"{"role":"assistant","content":"","tool_calls":[{"id":"call_write","type":"function","function":{"name":"write","arguments":" { \"path\": \"猫.tsx\", \"content\": \"a\\n\\\"b\\\"\\\\c\" } "}}]}"#,
        );
    }

    #[test]
    fn the_retained_wire_prefix_reuses_its_tool_arguments_allocation() {
        let arguments = r#" { "path": "猫.tsx", "content": "a\n\"b\"\\c" } "#;
        let request = vec![
            ChatMessage::assistant_tool_calls(
                "",
                vec![ToolCallSpec::function("provider_call", "write", arguments)],
            ),
            ChatMessage::tool_result("provider_call", "written"),
        ];
        let original = request[0].tool_calls[0].function.arguments.as_ptr();
        let mut history = wire_history::WireHistory::default();
        history.remember(&request);
        let mut reconstructed = vec![
            ChatMessage::assistant_tool_calls(
                "",
                vec![ToolCallSpec::function("replayed_call", "write", arguments)],
            ),
            ChatMessage::tool_result("replayed_call", "written"),
            ChatMessage::user("continue"),
        ];
        history.restore(&mut reconstructed);
        assert_eq!(reconstructed[0].tool_calls[0].id, "provider_call");
        assert_eq!(
            reconstructed[0].tool_calls[0].function.arguments.as_ptr(),
            original,
            "remembering the wire prefix must share its source bytes"
        );
    }

    #[test]
    fn tool_result_message_carries_the_call_id() {
        let msg = ChatMessage::tool_result("call_1", "hello\n");
        let json = serde_json::to_value(msg).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "role": "tool",
                "content": "hello\n",
                "tool_call_id": "call_1"
            })
        );
    }

    #[test]
    fn a_plain_message_omits_the_tool_fields() {
        // The skip_serializing_if guards mean ordinary messages are unchanged.
        let json = serde_json::to_value(ChatMessage::user("hi")).unwrap();
        assert_eq!(json, serde_json::json!({"role": "user", "content": "hi"}));
        assert!(json.get("tool_calls").is_none());
        assert!(json.get("tool_call_id").is_none());
    }

    #[test]
    fn api_error_flattens_and_trims_the_body() {
        let e = LlmError::Api {
            status: 401,
            body: "  {\n  \"error\": \"bad key\"\n}  ".to_string(),
        };
        let shown = e.to_string();
        assert!(shown.starts_with("HTTP 401: "));
        assert!(!shown.contains('\n'), "flattened to one line");
        assert!(shown.contains("bad key"));
    }

    #[test]
    fn api_error_with_empty_body_reports_the_status() {
        let e = LlmError::Api {
            status: 500,
            body: String::new(),
        };
        assert_eq!(e.to_string(), "provider returned HTTP 500");
    }

    #[test]
    fn an_in_band_failure_names_no_http_status() {
        // Status 0 is a failure the server reported inside a 200 stream
        // (`openai::parse_sse_error`): there is no status to name, and
        // `HTTP 0` would read as one.
        let e = LlmError::Api {
            status: 0,
            body: "Model unloaded.".to_string(),
        };
        assert_eq!(e.to_string(), "Model unloaded.");
    }

    #[test]
    fn truncate_chars_adds_an_ellipsis_when_cut() {
        assert_eq!(truncate_chars("hello", 10), "hello");
        assert_eq!(truncate_chars("hello", 3), "hel…");
    }

    // --- a lost connection (`docs/providers/offline.md`) -----------------------------

    #[test]
    fn an_unreachable_host_displays_as_could_not_reach_it() {
        let err = LlmError::Unreachable {
            host: "api.venice.ai".into(),
            message: "tcp connect error: Network is unreachable".into(),
        };
        assert_eq!(
            err.to_string(),
            "could not reach api.venice.ai: tcp connect error: Network is unreachable"
        );
    }

    #[test]
    fn host_label_names_the_host_and_only_a_non_default_port() {
        let label = |s: &str| host_label(&reqwest::Url::parse(s).unwrap());
        assert_eq!(label("https://api.venice.ai/api/v1/chat"), "api.venice.ai");
        assert_eq!(label("http://127.0.0.1:11434/api/chat"), "127.0.0.1:11434");
        assert_eq!(label("https://proxy.example:443/v1"), "proxy.example");
    }

    #[test]
    fn a_refused_connect_classifies_as_unreachable_naming_the_host() {
        // Offline-safe: the kernel refuses a connect to a loopback port nothing
        // listens on at once — the shape a provider gives when the machine has
        // no route to it.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let err = client
            .get(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .send()
            .unwrap_err();
        match LlmError::transport(&err) {
            LlmError::Unreachable { host, message } => {
                assert_eq!(host, format!("127.0.0.1:{port}"));
                assert!(
                    message.to_ascii_lowercase().contains("connect"),
                    "the transport's own words are kept: {message}"
                );
            }
            other => panic!("a refused connect should be Unreachable, got {other:?}"),
        }
    }

    #[test]
    fn a_body_read_failure_names_its_cause_chain() {
        // A streamed body's read error reaches the transport as an
        // `io::Error` wrapping the HTTP client's own error, whose cause — the
        // connection reset, the stream closed early — is further down. The
        // message walks the whole chain, as `transport` does for a send.
        #[derive(Debug)]
        struct Reset;
        impl std::fmt::Display for Reset {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("connection reset by peer")
            }
        }
        impl std::error::Error for Reset {}
        #[derive(Debug)]
        struct BodyError(Reset);
        impl std::fmt::Display for BodyError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("request or response body error")
            }
        }
        impl std::error::Error for BodyError {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let io = std::io::Error::other(BodyError(Reset));
        assert_eq!(
            LlmError::body_read(&io).to_string(),
            "request failed: request or response body error: connection reset by peer"
        );
        // A bare I/O error keeps its one line.
        let plain = std::io::Error::new(std::io::ErrorKind::TimedOut, "operation timed out");
        assert_eq!(
            LlmError::body_read(&plain).to_string(),
            "request failed: operation timed out"
        );
    }

    #[test]
    fn a_failure_to_build_the_request_stays_a_plain_transport_error() {
        // A reqwest error that is not about connecting — here an unsupported
        // scheme, which fails before any socket is opened — keeps the old
        // `Http` shape, so only a connection that cannot be made waits for
        // one (`docs/providers/offline.md`).
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let err = client.get("ftp://127.0.0.1/x").send().unwrap_err();
        assert!(
            matches!(LlmError::transport(&err), LlmError::Http(_)),
            "not a connect failure: {err}"
        );
    }
}
