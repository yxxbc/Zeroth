//! The real model backend: an OpenAI-compatible streaming client, plus the
//! pieces that plug it into the app's [`ReplySource`](crate::stream::ReplySource)
//! seam.
//!
//! This is the I/O boundary for a real model, as `main.rs` and `term.rs` are for
//! the terminal: the only place in the binary that speaks HTTP. Everything that
//! can be pure sits beside it and is unit-tested — [`config`] parses
//! `providers.toml`, [`thinking`] splits reasoning from answer,
//! [`models::parse_models`] reads a model list, and [`openai`] builds payloads
//! and endpoints — while the network calls themselves are checked by hand
//! (`docs/providers/llm.md`).
//!
//! Streaming runs on a plain OS thread, as the
//! [`ReplySource::spawn`](crate::stream::ReplySource::spawn) contract asks, so
//! the client is blocking `reqwest`: a response is a `std::io::Read`, drained
//! line by line into SSE frames while the
//! [`CancelToken`](crate::stream::CancelToken) is polled. The cancel is
//! cooperative, the same shape `DummyAi` uses, and no nested tokio runtime is
//! involved.
//!
//! The re-exports below are the module map of that stack. They exist so the
//! binary keeps one import path per concept (`crate::llm::openai`, never the
//! crate that happens to host it), which is also what makes moving a piece
//! between crates invisible to its callers.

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

// The two clients share one policy crate; these keep their library paths.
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

/// What every call in this module returns.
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

    /// A message's wire form, as JSON.
    fn wire(message: ChatMessage) -> serde_json::Value {
        serde_json::to_value(message).expect("a message serializes")
    }

    /// The image part of a parts message.
    fn image_part(content: &MessageContent) -> &AttachmentUrl {
        let MessageContent::Parts(parts) = content else {
            panic!("a parts message");
        };
        match parts.last() {
            Some(ContentPart::ImageUrl { image_url }) => &image_url.url,
            other => panic!("an image part, got {other:?}"),
        }
    }

    /// The verbatim, pre-serialized arguments of a tool call.
    fn raw_arguments(message: &ChatMessage) -> &str {
        message.tool_calls[0].function.arguments.as_str()
    }

    #[test]
    fn each_constructor_sets_its_role() {
        for (message, role) in [
            (ChatMessage::system("a"), "system"),
            (ChatMessage::user("a"), "user"),
            (ChatMessage::assistant("a"), "assistant"),
        ] {
            assert_eq!(message.role, role);
        }
    }

    mod text_content {
        use super::*;

        #[test]
        fn a_bare_string_is_the_classic_chat_shape() {
            // `"content": "hi"` — accepted by every OpenAI-compatible endpoint,
            // so the common imageless message never pays for the parts array.
            assert_eq!(
                wire(ChatMessage::user("hi")),
                serde_json::json!({"role": "user", "content": "hi"})
            );
        }

        #[test]
        fn the_parts_array_is_the_openai_multimodal_shape() {
            let message = ChatMessage::with_parts(
                "user",
                vec![
                    ContentPart::text("what is this?"),
                    ContentPart::image("data:image/png;base64,AAAA"),
                ],
            );
            assert_eq!(
                wire(message),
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
        fn ordinary_messages_carry_no_tool_fields() {
            // The skip_serializing_if guards keep a plain message plain.
            let json = wire(ChatMessage::user("hi"));
            assert_eq!(json, serde_json::json!({"role": "user", "content": "hi"}));
            assert!(json.get("tool_calls").is_none());
            assert!(json.get("tool_call_id").is_none());
        }
    }

    mod tool_traffic {
        use super::*;

        const VERBATIM: &str = r#" { "path": "猫.tsx", "content": "a\n\"b\"\\c" } "#;

        fn one_call(id: &str, name: &str, arguments: &str) -> ChatMessage {
            ChatMessage::assistant_tool_calls("", vec![ToolCallSpec::function(id, name, arguments)])
        }

        #[test]
        fn an_assistant_call_serializes_its_tool_calls_array() {
            assert_eq!(
                wire(one_call("call_1", "bash", r#"{"command":"ls"}"#)),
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
        fn a_tool_result_carries_the_id_it_answers() {
            assert_eq!(
                wire(ChatMessage::tool_result("call_1", "hello\n")),
                serde_json::json!({
                    "role": "tool",
                    "content": "hello\n",
                    "tool_call_id": "call_1"
                })
            );
        }

        #[test]
        fn arguments_are_passed_through_as_the_generated_bytes() {
            let message = one_call("call_write", "write", VERBATIM);
            assert_eq!(raw_arguments(&message), VERBATIM);
            assert_eq!(
                serde_json::to_string(&message).expect("message serializes"),
                r#"{"role":"assistant","content":"","tool_calls":[{"id":"call_write","type":"function","function":{"name":"write","arguments":" { \"path\": \"猫.tsx\", \"content\": \"a\\n\\\"b\\\"\\\\c\" } "}}]}"#,
            );
        }
    }

    mod sharing {
        use super::*;

        const VERBATIM: &str = r#" { "path": "猫.tsx", "content": "a\n\"b\"\\c" } "#;

        fn with_image() -> ChatMessage {
            ChatMessage::with_parts(
                "user",
                vec![
                    ContentPart::text("look"),
                    ContentPart::image("data:image/png;base64,AAAA"),
                ],
            )
        }

        #[test]
        fn a_cloned_message_shares_the_image_bytes() {
            // A turn's request is a copy of the conversation, and every agentic
            // round copies it again: an attachment's megabytes of base64 must
            // ride those copies by reference (docs/architecture/memory.md).
            let original = with_image();
            let copy = original.clone();
            assert!(
                AttachmentUrl::ptr_eq(
                    image_part(&original.content),
                    image_part(&copy.content)
                ),
                "one allocation, shared"
            );
        }

        #[test]
        fn a_cloned_message_shares_the_generated_arguments() {
            let original = ChatMessage::assistant_tool_calls(
                "",
                vec![ToolCallSpec::function("call_write", "write", VERBATIM)],
            );
            let copy = original.clone();
            assert_eq!(raw_arguments(&original), VERBATIM);
            assert_eq!(raw_arguments(&copy), VERBATIM);
            assert_eq!(
                original.tool_calls[0].function.arguments.as_ptr(),
                copy.tool_calls[0].function.arguments.as_ptr(),
                "request snapshots must share the generated source allocation"
            );
        }

        #[test]
        fn a_remembered_wire_prefix_keeps_its_arguments_allocation() {
            let sent = vec![
                ChatMessage::assistant_tool_calls(
                    "",
                    vec![ToolCallSpec::function("provider_call", "write", VERBATIM)],
                ),
                ChatMessage::tool_result("provider_call", "written"),
            ];
            let original = sent[0].tool_calls[0].function.arguments.as_ptr();

            let mut history = wire_history::WireHistory::default();
            history.remember(&sent);

            // A reconstruction that names the calls differently: restoring the
            // remembered prefix must bring back the ids the provider saw, and
            // share the bytes rather than rebuild them.
            let mut rebuilt = vec![
                ChatMessage::assistant_tool_calls(
                    "",
                    vec![ToolCallSpec::function("replayed_call", "write", VERBATIM)],
                ),
                ChatMessage::tool_result("replayed_call", "written"),
                ChatMessage::user("continue"),
            ];
            history.restore(&mut rebuilt);
            assert_eq!(rebuilt[0].tool_calls[0].id, "provider_call");
            assert_eq!(
                rebuilt[0].tool_calls[0].function.arguments.as_ptr(),
                original,
                "remembering the wire prefix must share its source bytes"
            );
        }
    }

    mod errors {
        use super::*;

        #[test]
        fn an_api_error_is_flattened_to_one_trimmed_line() {
            let error = LlmError::Api {
                status: 401,
                body: "  {\n  \"error\": \"bad key\"\n}  ".to_string(),
            };
            let shown = error.to_string();
            assert!(shown.starts_with("HTTP 401: "));
            assert!(!shown.contains('\n'), "flattened to one line");
            assert!(shown.contains("bad key"));
        }

        #[test]
        fn an_api_error_with_no_body_names_the_status() {
            let error = LlmError::Api {
                status: 500,
                body: String::new(),
            };
            assert_eq!(error.to_string(), "provider returned HTTP 500");
        }

        #[test]
        fn a_failure_reported_inside_a_200_names_no_status() {
            // Status 0 is a failure the server put inside a 200 stream
            // (openai::parse_sse_error). There is no status to name, and
            // `HTTP 0` would read like one.
            let error = LlmError::Api {
                status: 0,
                body: "Model unloaded.".to_string(),
            };
            assert_eq!(error.to_string(), "Model unloaded.");
        }

        #[test]
        fn truncation_adds_an_ellipsis_only_when_it_cuts() {
            assert_eq!(truncate_chars("hello", 10), "hello");
            assert_eq!(truncate_chars("hello", 3), "hel…");
        }
    }

    // A lost connection (`docs/providers/offline.md`).
    mod offline {
        use super::*;

        fn client() -> reqwest::blocking::Client {
            reqwest::blocking::Client::builder()
                .no_proxy()
                .build()
                .expect("a client")
        }

        #[test]
        fn an_unreachable_host_says_it_could_not_reach_it() {
            let error = LlmError::Unreachable {
                host: "api.venice.ai".into(),
                message: "tcp connect error: Network is unreachable".into(),
            };
            assert_eq!(
                error.to_string(),
                "could not reach api.venice.ai: tcp connect error: Network is unreachable"
            );
        }

        #[test]
        fn a_host_label_omits_a_default_port_and_keeps_any_other() {
            let label = |url: &str| host_label(&reqwest::Url::parse(url).expect("a url"));
            assert_eq!(label("https://api.venice.ai/api/v1/chat"), "api.venice.ai");
            assert_eq!(label("http://127.0.0.1:11434/api/chat"), "127.0.0.1:11434");
            assert_eq!(label("https://proxy.example:443/v1"), "proxy.example");
        }

        #[test]
        fn a_refused_connect_is_unreachable_and_names_the_host() {
            // Offline-safe: the kernel refuses a connect to a loopback port
            // nothing listens on immediately — the same shape a provider gives
            // when the machine has no route to it.
            let port = {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
                listener.local_addr().expect("an address").port()
            };
            let error = client()
                .get(format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .send()
                .expect_err("nothing listens there");
            let LlmError::Unreachable { host, message } = LlmError::transport(&error) else {
                panic!("a refused connect should be Unreachable");
            };
            assert_eq!(host, format!("127.0.0.1:{port}"));
            assert!(
                message.to_ascii_lowercase().contains("connect"),
                "the transport's own words are kept: {message}"
            );
        }

        #[test]
        fn a_failure_before_any_socket_stays_a_plain_transport_error() {
            // An unsupported scheme fails while the request is built, so it is
            // not a connect failure and keeps the old `Http` shape — only a
            // connection that cannot be made waits for one.
            let error = client()
                .get("ftp://127.0.0.1/x")
                .send()
                .expect_err("ftp is not supported");
            assert!(
                matches!(LlmError::transport(&error), LlmError::Http(_)),
                "not a connect failure: {error}"
            );
        }

        #[test]
        fn a_body_read_failure_walks_its_cause_chain() {
            // A streamed body's read error arrives as an `io::Error` around the
            // HTTP client's error, whose cause — connection reset, stream closed
            // early — sits further down. The message walks the whole chain, as
            // `transport` does for a send.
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

            let chained = std::io::Error::other(BodyError(Reset));
            assert_eq!(
                LlmError::body_read(&chained).to_string(),
                "request failed: request or response body error: connection reset by peer"
            );
            // A bare I/O error keeps its one line.
            let plain = std::io::Error::new(std::io::ErrorKind::TimedOut, "operation timed out");
            assert_eq!(
                LlmError::body_read(&plain).to_string(),
                "request failed: operation timed out"
            );
        }
    }
}
