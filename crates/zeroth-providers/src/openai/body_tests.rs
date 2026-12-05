//! 传输线上的请求体（`docs/architecture/memory.md`）：从消息按引用序列化，
//! 通过由小块组成的管道流式发送，从不整体持有。

use super::*;
use crate::wire::{ContentPart, MessageContent};

fn client(model: &str) -> OpenAiClient {
    let mut cfg = ModelConfig::fallback();
    cfg.model = model.to_string();
    cfg.temperature = Some(0.5);
    cfg.extra_body.insert(
        "venice_parameters".into(),
        json!({"include_venice_system_prompt": false}),
    );
    OpenAiClient::new(cfg).with_tools(vec![
        json!({"type": "function", "function": {"name": "bash"}}),
    ])
}

fn vision_messages() -> Vec<ChatMessage> {
    vec![
        ChatMessage::system("persona"),
        ChatMessage::with_parts(
            "user",
            vec![
                ContentPart::text("[Image #1: /tmp/1.png] what is this?"),
                ContentPart::image("data:image/png;base64,AAAA"),
            ],
        ),
        ChatMessage::assistant("a cat"),
        ChatMessage::user("and this?"),
    ]
}

use crate::body::drain;

#[test]
fn the_streamed_body_is_the_payload_serialized_without_a_tree_of_the_messages() {
    let client = client("gpt-4o-mini");
    let messages = vision_messages();
    let (body, len) = client.request_stream(messages.clone()).expect("streams");
    let bytes = drain(body);
    assert_eq!(
        bytes,
        serde_json::to_vec(&client.build_payload(&messages)).unwrap(),
        "byte-for-byte what the tree form would have sent"
    );
    assert_eq!(len, bytes.len() as u64, "the declared length is the truth");
}

#[test]
fn a_breakpoint_model_gets_its_markers_in_the_body_too() {
    let client = client("anthropic/claude-sonnet-4.6");
    let messages = vision_messages();
    let (body, _) = client.request_stream(messages.clone()).expect("streams");
    let tree: serde_json::Value = serde_json::from_slice(&drain(body)).unwrap();
    assert_eq!(tree, client.build_payload(&messages));
    assert_eq!(
        tree["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "the system prefix is marked"
    );
    assert_eq!(
        tree["messages"][1]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "the previous user message is marked on its text part"
    );
    assert!(
        tree["messages"][1]["content"][1]
            .get("cache_control")
            .is_none(),
        "never the image part"
    );
    assert_eq!(
        tree["messages"][3]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert!(
        messages[0].content == MessageContent::Text("persona".into()),
        "the caller's messages are untouched"
    );
}
