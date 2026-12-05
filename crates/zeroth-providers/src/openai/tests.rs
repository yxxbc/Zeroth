use super::*;

#[test]
fn endpoint_uses_default_when_empty() {
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = String::new();
    let client = OpenAiClient::new(cfg);
    assert_eq!(
        client.endpoint(),
        "https://api.openai.com/v1/chat/completions"
    );
}

#[test]
fn endpoint_trims_trailing_slash() {
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = "https://example.com/v1/".into();
    let client = OpenAiClient::new(cfg);
    assert_eq!(client.endpoint(), "https://example.com/v1/chat/completions");
}

#[test]
fn payload_contains_model_and_stream_flag() {
    let cfg = ModelConfig::fallback();
    let client = OpenAiClient::new(cfg);
    let p = client.build_payload(&[ChatMessage::user("hi")]);
    assert!(p["stream"].as_bool().unwrap());
    assert!(!p["model"].as_str().unwrap().is_empty());
    assert_eq!(p["messages"][0]["role"], "user");
    assert_eq!(p["messages"][0]["content"], "hi");
}

#[test]
fn payload_includes_temperature_when_set() {
    let mut cfg = ModelConfig::fallback();
    cfg.temperature = Some(0.5);
    let client = OpenAiClient::new(cfg);
    let p = client.build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["temperature"], json!(0.5));
}

#[test]
fn payload_omits_temperature_when_unset() {
    let client = OpenAiClient::new(ModelConfig::fallback());
    let p = client.build_payload(&[ChatMessage::user("hi")]);
    assert!(p.get("temperature").is_none());
}

#[test]
fn payload_carries_a_conservative_output_cap() {
    // 模型的 `max_output` 是上界；请求取它和 wire 默认值的较小者。
    // 省略 `max_tokens` 会让网关为一个 131072 token 的回复预留（并拒绝）额度。
    let mut cfg = ModelConfig::fallback();
    cfg.max_output = Some(384_000);
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(
        p["max_tokens"],
        json!(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS)
    );

    let mut small = ModelConfig::fallback();
    small.max_output = Some(8_000);
    let p = OpenAiClient::new(small).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["max_tokens"], json!(8_000));

    let p = OpenAiClient::new(ModelConfig::fallback()).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(
        p["max_tokens"],
        json!(zeroth_model::limits::DEFAULT_MAX_OUTPUT_TOKENS),
        "未知上限也会得到保守默认值"
    );
}

#[test]
fn extra_body_can_override_the_output_cap() {
    let mut cfg = ModelConfig::fallback();
    cfg.extra_body
        .insert("max_tokens".to_string(), json!(2_048));
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["max_tokens"], json!(2_048));
}

#[test]
fn payload_merges_provider_extra_body() {
    let mut cfg = ModelConfig::fallback();
    cfg.extra_body.insert(
        "venice_parameters".to_string(),
        json!({"disable_thinking": true}),
    );
    let client = OpenAiClient::new(cfg);
    let p = client.build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["venice_parameters"]["disable_thinking"], json!(true));
}

#[test]
fn payload_carries_the_reasoning_effort() {
    use crate::reasoning::{ReasoningEffort, ThinkingMode};
    let mut cfg = ModelConfig::fallback();
    cfg.thinking = Some(ThinkingMode::Effort(ReasoningEffort::High));
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["reasoning"], json!({"effort": "high"}));
    assert!(
        p.get("venice_parameters").is_none(),
        "no venice table is invented for a provider without one"
    );
}

#[test]
fn payload_disables_reasoning_when_off() {
    use crate::reasoning::ThinkingMode;
    let mut cfg = ModelConfig::fallback();
    cfg.thinking = Some(ThinkingMode::Off);
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["reasoning"], json!({"enabled": false}));
}

#[test]
fn a_deepseek_request_adds_reasoning_content_to_assistant_messages() {
    // DeepSeek 的 Chat Completions API 会拒绝不带 `reasoning_content` 的
    // assistant 工具调用消息，因此请求写入端会补上一个空值——与 pi 的
    // `requiresReasoningContentOnAssistantMessages` 完全一致
    // （`docs/research/deepseek-adaptation.md`）。只有 assistant 消息会带上
    // 它；user 和 tool 条目保持不变。
    let mut cfg = ModelConfig::fallback();
    cfg.provider_id = "deepseek".to_string();
    cfg.api_base = "https://api.deepseek.com".to_string();
    cfg.model = "deepseek-flash".to_string();
    let messages = vec![
        ChatMessage::user("hi"),
        ChatMessage::assistant_tool_calls(
            "",
            vec![crate::wire::ToolCallSpec::function("c1", "read", "{}")],
        ),
        ChatMessage::tool_result("c1", "file body"),
    ];
    let p = OpenAiClient::new(cfg).build_payload(&messages);
    assert_eq!(p["messages"][1]["reasoning_content"], json!(""));
    assert!(p["messages"][0].get("reasoning_content").is_none(), "{p}");
    assert!(p["messages"][2].get("reasoning_content").is_none(), "{p}");
}

#[test]
fn a_deepseek_model_behind_an_aggregator_also_gets_the_field() {
    // 路由是 OpenRouter，模型是 DeepSeek：拒绝该消息的上游是 DeepSeek，
    // 因此兼容处理跟随模型，而不是路由
    // （`docs/research/deepseek-adaptation.md`）。
    let mut cfg = ModelConfig::fallback();
    cfg.provider_id = "openrouter".to_string();
    cfg.api_base = "https://openrouter.ai/api/v1".to_string();
    cfg.model = "deepseek/deepseek-v4.1-flash".to_string();
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::assistant("hi")]);
    assert_eq!(p["messages"][0]["reasoning_content"], json!(""));
    let mut other = ModelConfig::fallback();
    other.provider_id = "openrouter".to_string();
    other.api_base = "https://openrouter.ai/api/v1".to_string();
    other.model = "anthropic/claude-sonnet-4".to_string();
    let p = OpenAiClient::new(other).build_payload(&[ChatMessage::assistant("hi")]);
    assert!(p["messages"][0].get("reasoning_content").is_none(), "{p}");
}

#[test]
fn a_deepseek_id_on_an_unverified_gateway_does_not_enable_native_replay() {
    let mut cfg = ModelConfig::fallback();
    cfg.provider_id = "gateway".to_string();
    cfg.api_base = "https://api.deepseek.com.gateway.example/v1".to_string();
    cfg.model = "deepseek-flash".to_string();
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::assistant("hello")]);
    assert_eq!(p["model"], "deepseek-flash");
    assert!(p["messages"][0].get("reasoning_content").is_none(), "{p}");
}

#[test]
fn deepseek_routes_do_not_send_an_unsupported_thinking_effort() {
    use crate::reasoning::{ReasoningEffort, ThinkingMode};
    let mut cfg = ModelConfig::fallback();
    cfg.provider_id = "deepseek".to_string();
    cfg.api_base = "https://api.deepseek.com".to_string();
    cfg.model = "deepseek-flash".to_string();
    cfg.reasoning_param = crate::config::ReasoningParam::DeepSeek;
    cfg.thinking = Some(ThinkingMode::Effort(ReasoningEffort::Medium));
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hello")]);
    assert!(p.get("reasoning_effort").is_none(), "{p}");
    assert!(p.get("thinking").is_none(), "{p}");

    let mut router = ModelConfig::fallback();
    router.provider_id = "openrouter".to_string();
    router.api_base = "https://openrouter.ai/api/v1".to_string();
    router.model = "deepseek/deepseek-v4-pro".to_string();
    router.thinking = Some(ThinkingMode::Effort(ReasoningEffort::Max));
    router
        .extra_body
        .insert("reasoning".to_string(), json!({"effort": "high"}));
    let p = OpenAiClient::new(router).build_payload(&[ChatMessage::user("hello")]);
    assert!(p.get("reasoning").is_none(), "{p}");
}

fn deepseek_route(provider: &str, base: &str, model: &str) -> ModelConfig {
    let mut cfg = ModelConfig::fallback();
    cfg.provider_id = provider.to_string();
    cfg.api_base = base.to_string();
    cfg.model = model.to_string();
    cfg
}

#[test]
fn deepseek_flash_uses_different_thinking_wire_fields_on_each_route() {
    use crate::reasoning::ThinkingMode;
    let mut direct = deepseek_route("deepseek", "https://api.deepseek.com", "deepseek-flash");
    direct.reasoning_param = crate::config::ReasoningParam::DeepSeek;
    direct.thinking = Some(ThinkingMode::Off);
    let mut router = deepseek_route(
        "openrouter",
        "https://openrouter.ai/api/v1",
        "deepseek/deepseek-v4.1-flash",
    );
    router.thinking = Some(ThinkingMode::Off);
    let direct = OpenAiClient::new(direct).build_payload(&[ChatMessage::user("hello")]);
    let router = OpenAiClient::new(router).build_payload(&[ChatMessage::user("hello")]);
    assert_eq!(direct["model"], "deepseek-flash");
    assert_eq!(direct["thinking"]["type"], "disabled");
    assert!(direct.get("reasoning").is_none(), "{direct}");
    assert_eq!(router["model"], "deepseek/deepseek-v4.1-flash");
    assert_eq!(router["reasoning"]["enabled"], false);
    assert!(router.get("thinking").is_none(), "{router}");
    assert!(router.get("reasoning_effort").is_none(), "{router}");
}

#[test]
fn native_tool_reasoning_only_replays_on_the_exact_issuing_route() {
    let direct = deepseek_route("deepseek", "https://api.deepseek.com", "deepseek-flash");
    let direct = OpenAiClient::new(direct);
    let call = ToolCallRequest {
        id: "call_1".into(),
        name: "read".into(),
        arguments: "{}".into(),
    };
    let mut outcome = StreamOutcome {
        text: crate::thinking::ChatStreamResult {
            reasoning: "opaque replay fixture
with whitespace "
                .into(),
            response: String::new(),
        },
        tool_calls: vec![call],
        ..StreamOutcome::default()
    };
    let mut assistant = ChatMessage::assistant_tool_calls(
        "",
        vec![crate::wire::ToolCallSpec::function("call_1", "read", "{}")],
    );
    assistant.provider_reasoning = direct.provider_reasoning(&mut outcome);
    assert!(
        !serde_json::to_string(&assistant)
            .unwrap()
            .contains("opaque replay")
    );
    assert!(!format!("{assistant:?}").contains("opaque replay"));
    let transcript = [assistant, ChatMessage::tool_result("call_1", "result")];
    let same = direct.build_payload(&transcript);
    assert_eq!(
        same["messages"][0]["reasoning_content"],
        "opaque replay fixture
with whitespace "
    );
    for cfg in [
        deepseek_route(
            "other-profile",
            "https://api.deepseek.com",
            "deepseek-flash",
        ),
        deepseek_route("deepseek", "https://api.deepseek.com", "deepseek-v4-flash"),
        deepseek_route(
            "openrouter",
            "https://openrouter.ai/api/v1",
            "deepseek/deepseek-v4.1-flash",
        ),
        deepseek_route("deepseek", "https://gateway.example/v1", "deepseek-flash"),
    ] {
        let other = OpenAiClient::new(cfg);
        let payload = other.build_payload(&transcript);
        assert!(!payload.to_string().contains("opaque replay"), "{payload}");
        assert_eq!(payload["messages"][0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(payload["messages"][1]["tool_call_id"], "call_1");
    }
}

#[test]
fn an_anthropic_tool_round_replays_its_signed_thinking_block() {
    let mut cfg = ModelConfig::fallback();
    cfg.wire_api = crate::config::WireApi::Anthropic;
    cfg.provider_id = "anthropic".into();
    cfg.api_base = "https://api.example/v1".into();
    cfg.model = "claude-sonnet".into();
    let wire_cfg = cfg.clone();
    let client = OpenAiClient::new(cfg);
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Ok(br#"data: {"type":"message_start","message":{"usage":{"input_tokens":1}}}
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan"}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}
data: {"type":"content_block_stop","index":0}
data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"read","input":{}}}
data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{}"}}
data: {"type":"content_block_stop","index":1}
data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":1}}
data: {"type":"message_stop"}
"#.to_vec())).unwrap();
    drop(tx);
    let mut outcome = drain_anthropic(&rx, &CancelToken::new(), |_| {}).unwrap();
    assert_eq!(outcome.tool_calls.len(), 1);
    let mut assistant = ChatMessage::assistant_tool_calls(
        "",
        vec![crate::wire::ToolCallSpec::function("toolu_1", "read", "{}")],
    );
    assistant.provider_reasoning = client.provider_reasoning(&mut outcome);
    let transcript = [assistant, ChatMessage::tool_result("toolu_1", "result")];
    let payload = crate::anthropic::build_payload(&wire_cfg, &[], &transcript);
    let content = payload["messages"][0]["content"]
        .as_array()
        .unwrap_or_else(|| panic!("{payload}"));
    assert_eq!(content[0]["type"], "thinking");
    assert_eq!(content[0]["thinking"], "plan");
    assert_eq!(content[0]["signature"], "sig");
    assert_eq!(content[1]["type"], "tool_use");
}

#[test]
fn a_responses_tool_round_replays_its_encrypted_reasoning_item() {
    let mut cfg = ModelConfig::fallback();
    cfg.wire_api = crate::config::WireApi::Responses;
    cfg.provider_id = "openai".into();
    cfg.api_base = "https://api.openai.com/v1".into();
    cfg.model = "gpt-test".into();
    let wire_cfg = cfg.clone();
    let client = OpenAiClient::new(cfg);
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Ok(br#"data: {"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs_1","encrypted_content":"opaque"}}
data: {"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","call_id":"call_1","name":"read","arguments":"{}"}}
data: {"type":"response.completed","response":{"status":"completed","output":[{"type":"reasoning","id":"rs_1","encrypted_content":"opaque"},{"type":"function_call","call_id":"call_1","name":"read","arguments":"{}"}]}}
data: [DONE]
"#.to_vec())).unwrap();
    drop(tx);
    let mut outcome = drain_responses(&rx, &CancelToken::new(), |_| {}).unwrap();
    assert_eq!(outcome.tool_calls.len(), 1);
    let mut assistant = ChatMessage::assistant_tool_calls(
        "",
        vec![crate::wire::ToolCallSpec::function("call_1", "read", "{}")],
    );
    assistant.provider_reasoning = client.provider_reasoning(&mut outcome);
    let transcript = [assistant, ChatMessage::tool_result("call_1", "result")];
    let payload = crate::responses::build_payload(&wire_cfg, &[], &transcript);
    let input = payload["input"]
        .as_array()
        .unwrap_or_else(|| panic!("{payload}"));
    assert_eq!(input[0]["type"], "reasoning");
    assert_eq!(input[0]["encrypted_content"], "opaque");
    assert_eq!(input[1]["type"], "function_call");
}

#[test]
fn anthropic_thinking_blocks_become_a_replay_memo() {
    let mut cfg = ModelConfig::fallback();
    cfg.wire_api = crate::config::WireApi::Anthropic;
    cfg.provider_id = "anthropic".into();
    cfg.api_base = "https://api.example/v1".into();
    cfg.model = "claude-sonnet".into();
    let client = OpenAiClient::new(cfg);
    let mut outcome = StreamOutcome {
        anthropic_thinking: Some(vec![crate::wire::AnthropicThinkingBlock::Thinking {
            thinking: "plan".into(),
            signature: "sig".into(),
        }]),
        ..StreamOutcome::default()
    };
    let memo = client.provider_reasoning(&mut outcome).expect("a memo");
    assert!(matches!(
        memo.replay,
        crate::wire::ReasoningReplay::AnthropicBlocks(_)
    ));
    assert!(outcome.anthropic_thinking.is_none(), "the memo took it");
}

#[test]
fn a_chat_round_cut_off_without_a_reply_keeps_its_reasoning() {
    let client = OpenAiClient::new(deepseek_route(
        "deepseek",
        "https://api.deepseek.com",
        "deepseek-flash",
    ));
    let mut outcome = StreamOutcome {
        text: crate::thinking::ChatStreamResult {
            reasoning: "the plan so far".into(),
            response: String::new(),
        },
        ..StreamOutcome::default()
    };
    let memo = client.provider_reasoning(&mut outcome).expect("a memo");
    assert!(matches!(memo.replay, crate::wire::ReasoningReplay::Text(_)));
}

#[test]
fn responses_reasoning_items_require_encrypted_content() {
    let mut cfg = ModelConfig::fallback();
    cfg.wire_api = crate::config::WireApi::Responses;
    cfg.provider_id = "openai".into();
    cfg.api_base = "https://api.openai.com/v1".into();
    cfg.model = "gpt-test".into();
    let client = OpenAiClient::new(cfg);
    let mut outcome = StreamOutcome {
        responses_reasoning: Some(vec![
            json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "opaque"}),
            json!({"type": "reasoning", "id": "rs_2"}),
        ]),
        ..StreamOutcome::default()
    };
    let memo = client.provider_reasoning(&mut outcome).expect("a memo");
    let crate::wire::ReasoningReplay::ResponsesItems(items) = memo.replay else {
        panic!("expected reasoning items");
    };
    assert_eq!(items.len(), 1, "only the encrypted item replays");
}

#[test]
fn openrouter_deepseek_replays_structured_reasoning_from_sse_only_on_its_route() {
    let router = OpenAiClient::new(deepseek_route(
        "openrouter",
        "https://openrouter.ai/api/v1",
        "deepseek/deepseek-v4.1-flash",
    ));
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Ok(br#"data: {"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","index":0,"text":"read ","signature":null}]}}]}
data: {"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","index":0,"text":"this","signature":"signed-fixture"},{"type":"reasoning.encrypted","index":1,"data":"opaque-fixture"}]}}]}
data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_x","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}
data: [DONE]
"#.to_vec())).unwrap();
    drop(tx);
    let mut outcome = drain_chat(&rx, &CancelToken::new(), |_| {}, true).unwrap();
    assert_eq!(outcome.tool_calls.len(), 1);
    let mut assistant = ChatMessage::assistant_tool_calls(
        "",
        vec![crate::wire::ToolCallSpec::function("call_x", "read", "{}")],
    );
    assistant.provider_reasoning = router.provider_reasoning(&mut outcome);
    let transcript = [assistant, ChatMessage::tool_result("call_x", "result")];
    let next = router.build_payload(&transcript);
    let details = &next["messages"][0]["reasoning_details"];
    assert_eq!(details[0]["text"], "read this");
    assert_eq!(details[0]["signature"], "signed-fixture");
    assert_eq!(details[1]["data"], "opaque-fixture");
    assert!(next["messages"][0].get("reasoning_content").is_none());
    let direct = OpenAiClient::new(deepseek_route(
        "deepseek",
        "https://api.deepseek.com",
        "deepseek-flash",
    ));
    let switched = direct.build_payload(&transcript);
    assert!(switched["messages"][0].get("reasoning_details").is_none());
    assert!(!switched.to_string().contains("signed-fixture"));
    assert_eq!(switched["messages"][1]["tool_call_id"], "call_x");
}

#[test]
fn an_ordinary_request_does_not_invent_reasoning_content() {
    // 其他所有 provider 的 assistant 消息保持原有形态。
    let messages = vec![ChatMessage::assistant("an answer")];
    let p = OpenAiClient::new(ModelConfig::fallback()).build_payload(&messages);
    assert!(p["messages"][0].get("reasoning_content").is_none(), "{p}");
}

#[test]
fn any_chat_route_echoes_its_own_reasoning_across_tool_rounds() {
    // 非白名单的 Chat Completions 模型在同路由工具轮也应回放 reasoning，
    // 切换模型/路由后不回放也不报错。
    let mut cfg = ModelConfig::fallback();
    cfg.provider_id = "custom".into();
    cfg.api_base = "https://gateway.example/v1".into();
    cfg.model = "gemini-4-hydrogen".into();
    let client = OpenAiClient::new(cfg.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Ok(br#"data: {"choices":[{"delta":{"reasoning_content":"step 1"}}]}
data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}
data: [DONE]
"#
    .to_vec()))
        .unwrap();
    drop(tx);
    let mut outcome = drain_chat(&rx, &CancelToken::new(), |_| {}, true).unwrap();
    let mut assistant = ChatMessage::assistant_tool_calls(
        "",
        vec![crate::wire::ToolCallSpec::function("call_1", "read", "{}")],
    );
    assistant.provider_reasoning = client.provider_reasoning(&mut outcome);
    assert!(assistant.provider_reasoning.is_some());

    let transcript = [assistant, ChatMessage::tool_result("call_1", "ok")];
    let same = client.build_payload(&transcript);
    assert_eq!(same["messages"][0]["reasoning_content"], "step 1");

    let mut other_cfg = cfg;
    other_cfg.model = "other-model".into();
    let switched = OpenAiClient::new(other_cfg).build_payload(&transcript);
    assert!(switched["messages"][0].get("reasoning_content").is_none());
}

#[test]
fn a_deepseek_provider_sends_its_thinking_object() {
    use crate::reasoning::{ReasoningEffort, ThinkingMode};
    // DeepSeek 的原生形态：由 `thinking: {type}` 控制推理是否开启，显式
    // 级别则作为 `reasoning_effort` 与它并排传递，而 OpenRouter 的
    // `reasoning` 对象绝不会出现
    // （`docs/research/deepseek-adaptation.md`）。
    let mut cfg = ModelConfig::fallback();
    cfg.reasoning_param = crate::config::ReasoningParam::DeepSeek;
    cfg.thinking = Some(ThinkingMode::Effort(ReasoningEffort::High));
    let p = OpenAiClient::new(cfg.clone()).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["thinking"], json!({"type": "enabled"}));
    assert_eq!(p["reasoning_effort"], json!("high"));
    assert!(p.get("reasoning").is_none(), "no OpenRouter object: {p}");
    // Off 会关闭该对象；On 会打开它但不指定级别。
    cfg.thinking = Some(ThinkingMode::Off);
    let p = OpenAiClient::new(cfg.clone()).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["thinking"], json!({"type": "disabled"}));
    assert!(p.get("reasoning_effort").is_none(), "{p}");
    cfg.thinking = Some(ThinkingMode::On);
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["thinking"], json!({"type": "enabled"}));
    assert!(p.get("reasoning_effort").is_none(), "{p}");
}

#[test]
fn payload_sends_nothing_for_thinking_on() {
    // On = 模型自身的默认行为：完全不发送 reasoning 键。
    use crate::reasoning::ThinkingMode;
    let mut cfg = ModelConfig::fallback();
    cfg.thinking = Some(ThinkingMode::On);
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert!(p.get("reasoning").is_none());
}

#[test]
fn payload_omits_reasoning_when_no_mode_is_set() {
    let p = OpenAiClient::new(ModelConfig::fallback()).build_payload(&[ChatMessage::user("hi")]);
    assert!(p.get("reasoning").is_none());
}

#[test]
fn a_venice_provider_gets_disable_thinking_toggled_with_the_mode() {
    // Venice 会忽略 `reasoning.enabled`——它真正遵循的开关是
    // `venice_parameters.disable_thinking`。携带 venice_parameters 表
    // （Venice 家族的标志）的 provider 会将其设置为与模式匹配，并保留
    // 表中的其他键；配置文件里过时的 `disable_thinking: true` 不得悄悄
    // 否决状态栏声称已生效的推理级别。
    use crate::reasoning::{ReasoningEffort, ThinkingMode};
    let mut cfg = ModelConfig::fallback();
    cfg.extra_body.insert(
        "venice_parameters".to_string(),
        json!({"include_venice_system_prompt": false, "disable_thinking": true}),
    );
    cfg.thinking = Some(ThinkingMode::Effort(ReasoningEffort::Medium));
    let p = OpenAiClient::new(cfg.clone()).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["reasoning"], json!({"effort": "medium"}));
    assert_eq!(p["venice_parameters"]["disable_thinking"], json!(false));
    assert_eq!(
        p["venice_parameters"]["include_venice_system_prompt"],
        json!(false),
        "the table's other keys survive"
    );

    cfg.thinking = Some(ThinkingMode::Off);
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["reasoning"], json!({"enabled": false}));
    assert_eq!(p["venice_parameters"]["disable_thinking"], json!(true));
}

#[test]
fn without_a_mode_the_file_configured_venice_table_passes_through() {
    // 没有 thinking 模式时（未知模型或不支持推理的模型）：provider 的
    // kwargs 像以前一样原样转发。
    let mut cfg = ModelConfig::fallback();
    cfg.extra_body.insert(
        "venice_parameters".to_string(),
        json!({"disable_thinking": true}),
    );
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["venice_parameters"]["disable_thinking"], json!(true));
    assert!(p.get("reasoning").is_none());
}

#[test]
fn the_shipped_venice_provider_sends_the_proxys_request_to_venice_itself() {
    // 直连 Venice provider 是 Agent Zero 代理的孪生体
    // （`docs/providers/venice.md`）。完全按照边界解析它的方式从随附文件中
    // 解析出来后，其请求必须携带代理请求所带的一切——与模式同步的
    // `venice_parameters` 表（含 `disable_thinking`）、会话的
    // `prompt_cache_key`（Venice 自家的缓存亲和性提示）——且不能带上任何
    // Venice 拒绝的东西：OpenRouter 的 `session_id` 在那里是无法识别的
    // 键。变化的只有端点。
    use crate::config::ProvidersFile;
    use crate::config::Selection;
    use crate::reasoning::ThinkingMode;
    let file = ProvidersFile::parse(
        r#"
[providers.a0_venice]
name = "Agent Zero API"
api_model_base = "https://api.venice.ai/api/v1"
[providers.a0_venice.kwargs]
api_base = "https://api.agent-zero.ai/venice/v1"
[providers.a0_venice.kwargs.venice_parameters]
include_venice_system_prompt = false

[providers.venice]
name = "Venice"
[providers.venice.kwargs]
api_base = "https://api.venice.ai/api/v1"
[providers.venice.kwargs.venice_parameters]
include_venice_system_prompt = false
"#,
    )
    .expect("parse");
    let resolve = |provider_id: &str| {
        file.model_config(&Selection {
            provider_id: provider_id.to_string(),
            model: "qwen3-235b".to_string(),
            api_key: Some("key".to_string()),
            thinking: Some(ThinkingMode::Off),
            cache_key: Some("zeroth-7".to_string()),
            service_tier: None,
            ..Selection::default()
        })
        .expect("shipped")
    };
    let venice = OpenAiClient::new(resolve("venice"));
    assert_eq!(
        venice.endpoint(),
        "https://api.venice.ai/api/v1/chat/completions"
    );
    let direct = venice.build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(direct["venice_parameters"]["disable_thinking"], json!(true));
    assert_eq!(
        direct["venice_parameters"]["include_venice_system_prompt"],
        json!(false)
    );
    assert_eq!(direct["prompt_cache_key"], json!("zeroth-7"));
    assert!(
        direct.get("session_id").is_none(),
        "Venice rejects unknown body keys"
    );
    // 与代理的请求体逐字节一致：两个 provider 只有发送目标不同。
    let proxy = OpenAiClient::new(resolve("a0_venice"));
    assert_eq!(direct, proxy.build_payload(&[ChatMessage::user("hi")]));
    assert_eq!(
        proxy.endpoint(),
        "https://api.agent-zero.ai/venice/v1/chat/completions"
    );
}

#[test]
fn payload_asks_for_the_streamed_usage_frame() {
    // 标准的 OpenAI `stream_options.include_usage`——两个随附 provider 都
    // 支持它，会返回最终的 usage 帧，应用据此校准 token 计数
    // （docs/providers/prompt-caching.md）。
    let p = OpenAiClient::new(ModelConfig::fallback()).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["stream_options"], json!({"include_usage": true}));
}

#[test]
fn a_provider_kwarg_can_override_stream_options() {
    // extra_body 在基础 payload 之后合并，因此如果某个 provider 的 shim
    // 无法处理 stream_options，可以从 providers.toml 中覆盖它。
    let mut cfg = ModelConfig::fallback();
    cfg.extra_body
        .insert("stream_options".to_string(), serde_json::Value::Null);
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["stream_options"], serde_json::Value::Null);
}

#[test]
fn payload_marks_cache_breakpoints_for_an_explicit_caching_model() {
    // 通过 OpenRouter 风格聚合器访问的 anthropic/ 模型只会缓存带标记的
    // 块：传输消息会携带 ephemeral 断点（system + frontier——纯放置逻辑
    // 属于 cache.rs，本测试固定的是构建器的接线）。参见
    // docs/providers/prompt-caching.md。
    let mut cfg = ModelConfig::fallback();
    cfg.model = "anthropic/claude-haiku-4.5".to_string();
    let p = OpenAiClient::new(cfg)
        .build_payload(&[ChatMessage::system("persona"), ChatMessage::user("hi")]);
    assert_eq!(
        p["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "the system prompt carries a breakpoint: {p}"
    );
    assert_eq!(
        p["messages"][1]["content"][0]["cache_control"],
        json!({"type": "ephemeral"}),
        "the frontier carries a breakpoint: {p}"
    );
}

#[test]
fn a_keyless_servers_publisher_model_id_gets_no_cache_breakpoints() {
    // LM Studio 将模型命名为 `publisher/model`——`qwen/qwen3-8b` 就是那种
    // 会被探测逻辑识别为显式缓存的聚合器写法。用户自己运行的服务器不会
    // 为断点收取 prompt 缓存费用，因此其消息保持朴素形式
    // （docs/providers/local-models.md）。
    let mut cfg = ModelConfig::fallback();
    cfg.auth = crate::config::AuthScheme::OptionalKey;
    cfg.api_base = "http://127.0.0.1:1234/v1".to_string();
    cfg.model = "qwen/qwen3-8b".to_string();
    let p = OpenAiClient::new(cfg)
        .build_payload(&[ChatMessage::system("persona"), ChatMessage::user("hi")]);
    assert_eq!(p["messages"][0]["content"], json!("persona"), "{p}");
    assert_eq!(p["messages"][1]["content"], json!("hi"), "{p}");
}

#[test]
fn payload_leaves_messages_plain_for_implicit_caching_models() {
    // OpenAI/Venice 风格的模型会自动缓存——它们的消息保持经典的裸字符串
    // 形式，与之前逐字节一致。
    let p = OpenAiClient::new(ModelConfig::fallback())
        .build_payload(&[ChatMessage::system("persona"), ChatMessage::user("hi")]);
    assert_eq!(p["messages"][0]["content"], json!("persona"));
    assert_eq!(p["messages"][1]["content"], json!("hi"));
}

#[test]
fn payload_carries_the_cache_key_as_prompt_cache_key() {
    // 每会话的亲和性键通过标准的 OpenAI `prompt_cache_key` 传递（已验证
    // OpenRouter 和 Venice 都接受），以便重复请求命中同一个热缓存。对于
    // 非 OpenRouter 的基础地址，不会带上仅 OpenRouter 支持的 `session_id`
    // ——Venice 会拒绝未知键。
    let mut cfg = ModelConfig::fallback();
    cfg.cache_key = Some("zeroth-42".to_string());
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["prompt_cache_key"], json!("zeroth-42"));
    assert!(
        p.get("session_id").is_none(),
        "session_id is OpenRouter-only: {p}"
    );
}

#[test]
fn an_openrouter_base_also_gets_the_session_id() {
    // OpenRouter 会把一个模型路由到多个上游 provider；它的 `session_id`
    // 将会话固定到其中一个，从而让缓存写入可被读取。
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = "https://openrouter.ai/api/v1".to_string();
    cfg.cache_key = Some("zeroth-42".to_string());
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["prompt_cache_key"], json!("zeroth-42"));
    assert_eq!(p["session_id"], json!("zeroth-42"));
}

#[test]
fn payload_omits_affinity_fields_without_a_cache_key() {
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = "https://openrouter.ai/api/v1".to_string();
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert!(p.get("prompt_cache_key").is_none());
    assert!(p.get("session_id").is_none());
}

// --- GitHub Copilot 的 payload 形态（docs/providers/copilot.md） ---

// --- 传输层眼中的连接丢失（docs/providers/offline.md） ---

/// 一个无人监听的 loopback 端口：内核会立即拒绝连接到它。
fn refused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn no_proxy_client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
}

/// 在打开任何 socket 之前就失败的发送——因为使用了不支持的 scheme——
/// 因此这个失败是 `reqwest` 不归咎于连接本身的传输错误，也正是流式
/// 请求体连接被拒时呈现的形态。
fn non_connect_failure(client: &reqwest::blocking::Client) -> reqwest::Error {
    client.get("ftp://127.0.0.1/x").send().unwrap_err()
}

#[test]
fn a_streamed_request_to_a_refused_port_is_unreachable() {
    // 冒烟测试套件的发现：使用流式请求体时，连接被拒会从 `reqwest` 以
    // 请求体管道的 "send failed because receiver is gone" 形式浮现——
    // 这是请求体错误，而非连接错误——因此传输层必须自己探测主机。
    let port = refused_port();
    let client = no_proxy_client();
    let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let body = b"{\"model\":\"m\"}".to_vec();
    let len = body.len() as u64;
    let req = client.post(&url).body(reqwest::blocking::Body::sized(
        std::io::Cursor::new(body),
        len,
    ));
    let (tx, rx) = std::sync::mpsc::channel();
    run_transport(req, &tx, &Reachability::new(client, &url));
    match rx.recv() {
        Ok(Err(LlmError::Unreachable { host, .. })) => {
            assert_eq!(host, format!("127.0.0.1:{port}"));
        }
        other => panic!("expected Unreachable, got {other:?}"),
    }
}

#[test]
fn a_send_failure_on_a_host_that_answers_keeps_the_plain_transport_error() {
    // 能响应探测的主机——这里是任何请求都回 404 的监听器——不算故障，
    // 无论发送以何种方式失败。
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    });
    let client = no_proxy_client();
    let error = non_connect_failure(&client);
    let reach = Reachability::new(
        client,
        &format!("http://127.0.0.1:{port}/v1/chat/completions"),
    );
    let classified = reach.classify(&error);
    assert!(
        matches!(classified, LlmError::Http(_)),
        "a reachable host keeps the bounded retry: {classified:?}"
    );
}

#[test]
fn a_send_failure_whose_host_cannot_be_reached_is_unreachable() {
    let port = refused_port();
    let client = no_proxy_client();
    let error = non_connect_failure(&client);
    let reach = Reachability::new(
        client,
        &format!("http://127.0.0.1:{port}/v1/chat/completions"),
    );
    match reach.classify(&error) {
        LlmError::Unreachable { host, message } => {
            assert_eq!(host, format!("127.0.0.1:{port}"));
            assert!(
                message.to_ascii_lowercase().contains("refused"),
                "the probe's own cause is what the user reads: {message}"
            );
        }
        other => panic!("expected Unreachable, got {other:?}"),
    }
}

#[test]
fn a_connect_failure_needs_no_probe() {
    // `reqwest` 归咎于连接本身：立即分类，附带请求自身的原因链，且不向
    // 主机发起任何探测。
    let port = refused_port();
    let client = no_proxy_client();
    let url = format!("http://127.0.0.1:{port}/v1/models");
    let error = client.get(&url).send().unwrap_err();
    assert!(error.is_connect(), "the fixture is a connect failure");
    let reach = Reachability::new(client, &url);
    match reach.classify(&error) {
        LlmError::Unreachable { host, message } => {
            assert_eq!(host, format!("127.0.0.1:{port}"));
            assert!(message.contains("/v1/models"), "{message}");
        }
        other => panic!("expected Unreachable, got {other:?}"),
    }
}

#[test]
fn a_refused_local_ollama_is_advice_but_a_remote_one_is_waited_for() {
    // `docs/providers/offline.md`：本机上未运行的服务器需要执行
    // `ollama serve` 启动，这一提示会在有界重试时出现；位于别处、无法
    // 访问的主机则属于网络问题，需要等待。
    let unreachable = |host: &str| LlmError::Unreachable {
        host: host.to_string(),
        message: "client error (Connect): tcp connect error: Connection refused (os error 111)"
            .to_string(),
    };
    let mut local = ModelConfig::fallback();
    local.wire_api = crate::config::WireApi::Ollama;
    local.api_base = "http://127.0.0.1:11434".to_string();
    let explained = OpenAiClient::new(local).explain(unreachable("127.0.0.1:11434"));
    assert!(
        matches!(&explained, LlmError::Http(advice) if advice.contains("ollama serve")),
        "{explained:?}"
    );
    let mut remote = ModelConfig::fallback();
    remote.wire_api = crate::config::WireApi::Ollama;
    remote.api_base = "https://ollama.com".to_string();
    let kept = OpenAiClient::new(remote).explain(unreachable("ollama.com"));
    assert!(matches!(kept, LlmError::Unreachable { .. }), "{kept:?}");
}

#[test]
fn a_refused_local_keyless_server_is_advice_but_a_proxy_or_a_remote_one_is_waited_for() {
    // docs/providers/offline.md：LM Studio 未启动意味着需要启动服务器，
    // 提示措辞与 /login 测试一致，并在有界重试时给出。同一服务器位于
    // 另一台机器上则属于网络问题，而 localhost 上带密钥的 provider 是
    // 会自行恢复的转发代理（冒烟测试 Phase 129）：两者都保持等待。
    let unreachable = |host: &str| LlmError::Unreachable {
        host: host.to_string(),
        message: "client error (Connect): tcp connect error: Connection refused (os error 111)"
            .to_string(),
    };
    let keyless = |base: &str| {
        let mut cfg = ModelConfig::fallback();
        cfg.provider_name = "LM Studio".to_string();
        cfg.auth = crate::config::AuthScheme::OptionalKey;
        cfg.api_base = base.to_string();
        cfg
    };
    let explained = OpenAiClient::new(keyless("http://127.0.0.1:1234/v1"))
        .explain(unreachable("127.0.0.1:1234"));
    assert!(
        matches!(&explained, LlmError::Http(advice)
                if advice == "Nothing is answering at 127.0.0.1:1234 — is LM Studio's server running?"),
        "{explained:?}"
    );
    let remote =
        OpenAiClient::new(keyless("http://gpu-box:1234/v1")).explain(unreachable("gpu-box:1234"));
    assert!(matches!(remote, LlmError::Unreachable { .. }), "{remote:?}");
    let mut proxy = ModelConfig::fallback();
    proxy.api_base = "http://127.0.0.1:8080/v1".to_string();
    let kept = OpenAiClient::new(proxy).explain(unreachable("127.0.0.1:8080"));
    assert!(matches!(kept, LlmError::Unreachable { .. }), "{kept:?}");
}

#[test]
fn a_keyless_servers_refusals_are_explained_but_a_keyed_ones_pass_through() {
    // docs/providers/local-models.md：LM Studio 的提示词超出已加载的
    // 上下文，且在流内返回时，会转成建议提高上下文的提示；带粘贴密钥的
    // provider 自己的原话则保持不变。
    let overflow = || LlmError::Api {
        status: 0,
        body: "The number of tokens to keep from the initial prompt is greater than the \
                   context length."
            .to_string(),
    };
    let mut local = ModelConfig::fallback();
    local.provider_name = "LM Studio".to_string();
    local.auth = crate::config::AuthScheme::OptionalKey;
    local.api_base = "http://127.0.0.1:1234/v1".to_string();
    local.model = "qwen/qwen3-8b".to_string();
    let explained = OpenAiClient::new(local).explain(overflow()).to_string();
    assert!(
        explained.starts_with("qwen/qwen3-8b is loaded with a context window too small"),
        "{explained}"
    );
    assert!(explained.contains("lms load qwen/qwen3-8b"), "{explained}");

    let kept = OpenAiClient::new(ModelConfig::fallback()).explain(overflow());
    assert_eq!(kept.to_string(), overflow().to_string());
}

#[test]
fn a_pasted_cline_key_s_refusal_is_explained_as_the_key() {
    // 线上 API 对错误密钥返回的 401 是面向 Cline 自家客户端的措辞
    // （"…the latest version of Cline…"）——在粘贴密钥的场景下，它实际上
    // 表示密钥本身有问题（`docs/providers/cline.md`）。
    let body = r#"{"error":"Unauthorized: Please make sure you're using the latest version of Cline and re-authenticate your Cline account."}"#;
    let failure = || LlmError::Api {
        status: 401,
        body: body.to_string(),
    };
    let cline = crate::config::ProvidersFile::builtin()
        .model_config(&crate::config::Selection {
            provider_id: "cline".to_string(),
            model: "deepseek/deepseek-v4.1-flash".to_string(),
            ..crate::config::Selection::default()
        })
        .expect("shipped");
    assert_eq!(cline.auth, crate::config::AuthScheme::ApiKey);
    let explained = OpenAiClient::new(cline).explain(failure()).to_string();
    assert!(explained.contains("API key"), "{explained}");
    assert!(
        !explained.contains("latest version of Cline"),
        "{explained}"
    );
    // 其他 provider 的密钥遇到同样的措辞时会保留它们。
    let plain = OpenAiClient::new(ModelConfig::fallback()).explain(failure());
    assert_eq!(plain.to_string(), failure().to_string());
}

#[test]
fn sse_data_strips_the_prefix_and_optional_space() {
    assert_eq!(sse_data("data: hello\n"), Some("hello"));
    assert_eq!(sse_data("data:hello\n"), Some("hello"));
    assert_eq!(sse_data("data: [DONE]\n"), Some("[DONE]"));
}

#[test]
fn sse_data_ignores_non_data_lines() {
    assert_eq!(sse_data(": keep-alive\n"), None);
    assert_eq!(sse_data("event: message\n"), None);
    assert_eq!(sse_data("\n"), None);
}

#[test]
fn parse_sse_data_reads_content_delta() {
    let (c, r) = parse_sse_data(r#"{"choices":[{"delta":{"content":"Hi"}}]}"#);
    assert_eq!(c, "Hi");
    assert!(r.is_empty());
}

#[test]
fn parse_sse_data_reads_native_reasoning() {
    let (c, r) = parse_sse_data(r#"{"choices":[{"delta":{"reasoning_content":"hmm"}}]}"#);
    assert!(c.is_empty());
    assert_eq!(r, "hmm");
}

#[test]
fn parse_sse_data_reads_the_reasoning_alias() {
    let (_c, r) = parse_sse_data(r#"{"choices":[{"delta":{"reasoning":"why"}}]}"#);
    assert_eq!(r, "why");
}

#[test]
fn parse_sse_data_falls_back_to_message_for_non_streaming() {
    let (c, _r) = parse_sse_data(r#"{"choices":[{"message":{"content":"full"}}]}"#);
    assert_eq!(c, "full");
}

#[test]
fn parse_sse_data_of_garbage_is_empty_not_a_panic() {
    assert_eq!(parse_sse_data("not json"), (String::new(), String::new()));
    assert_eq!(parse_sse_data("{}"), (String::new(), String::new()));
}

/// 将一行的字节送入 `process_sse_line`，收集发出的 delta。
/// 位于槽位 `index` 下的一个流式工具调用片段。
fn fragment(index: usize, name: &str, arguments: &str) -> ToolCallFragment {
    ToolCallFragment {
        index,
        name: name.to_string(),
        arguments: arguments.to_string(),
    }
}

fn drive_line(line: &str) -> (SseStep, Vec<Delta>) {
    let mut splitter = ThinkingSplitter::new();
    let mut tools = ToolCallAccumulator::default();
    let mut finish = None;
    let mut usage = None;
    let mut out = Vec::new();
    let step = process_sse_line(
        line.as_bytes(),
        &mut splitter,
        &mut tools,
        &mut finish,
        &mut usage,
        &mut |d| out.push(d),
    );
    (step, out)
}

#[test]
fn process_sse_line_emits_a_content_delta() {
    let (step, deltas) = drive_line(r#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#);
    assert!(matches!(step, SseStep::Continue));
    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0].response, "Hi");
}

#[test]
fn process_sse_line_reports_the_done_sentinel() {
    let (step, deltas) = drive_line("data: [DONE]");
    assert!(matches!(step, SseStep::Done), "the caller stops on [DONE]");
    assert!(deltas.is_empty());
}

#[test]
fn process_sse_line_surfaces_an_in_band_error_frame() {
    // OpenRouter（以及其他聚合器）会把流中途的失败报告成一个看起来正常
    // 的 `data:` 帧，其中携带 "error" 对象，然后在不带 [DONE] 的情况下
    // 结束流。吞掉它会让失败或被截断的流变成一个悄无声息的"成功"回合。
    let (step, deltas) =
        drive_line(r#"data: {"error":{"message":"Provider returned error","code":429}}"#);
    let SseStep::Fail(err) = step else {
        panic!("an in-band error frame must fail the stream, got a pass-through");
    };
    assert!(deltas.is_empty());
    let shown = err.to_string();
    assert!(shown.contains("429"), "carries the code: {shown}");
    assert!(
        shown.contains("Provider returned error"),
        "carries the message: {shown}"
    );
}

#[test]
fn a_bare_string_frame_is_the_servers_error_not_a_skipped_line() {
    // LM Studio 把超出模型加载上下文的提示词报告成一个仅含 JSON 字符串
    // 的帧，然后结束流。若被跳过，本回合会以既无回复也无错误的状态结束。
    let (step, deltas) = drive_line(
        r#"data: "The number of tokens to keep from the initial prompt is greater than the context length.""#,
    );
    let SseStep::Fail(LlmError::Api { status, body }) = step else {
        panic!("a bare string frame must fail the stream");
    };
    assert!(deltas.is_empty());
    assert_eq!(status, 0, "an in-band failure has no HTTP status");
    assert_eq!(
        body,
        "The number of tokens to keep from the initial prompt is greater than the context length."
    );
}

#[test]
fn an_error_named_by_a_string_fails_the_stream_too() {
    let (step, _deltas) = drive_line(r#"data: {"error":"Model unloaded."}"#);
    let SseStep::Fail(LlmError::Api { status: 0, body }) = step else {
        panic!("a string-valued error must fail the stream");
    };
    assert_eq!(body, "Model unloaded.");
}

#[test]
fn a_frame_whose_error_is_null_is_an_ordinary_delta() {
    let (step, deltas) = drive_line(
        r#"data: {"error":null,"choices":[{"delta":{"content":"hi"},"finish_reason":null}]}"#,
    );
    assert!(matches!(step, SseStep::Continue), "not a failure");
    assert_eq!(deltas.len(), 1);
}

#[test]
fn process_sse_line_in_band_error_with_a_string_code_still_fails() {
    let (step, _deltas) =
        drive_line(r#"data: {"error":{"message":"quota exhausted","code":"rate_limited"}}"#);
    let SseStep::Fail(err) = step else {
        panic!("expected a failure step");
    };
    assert!(err.to_string().contains("quota exhausted"));
}

#[test]
fn process_sse_line_skips_non_data_and_empty_lines() {
    assert_eq!(drive_line(": keep-alive").1.len(), 0);
    assert_eq!(drive_line("").1.len(), 0);
    assert_eq!(drive_line(r#"data: {"choices":[]}"#).1.len(), 0);
}

#[test]
fn process_sse_line_ignores_invalid_utf8() {
    let mut splitter = ThinkingSplitter::new();
    let mut tools = ToolCallAccumulator::default();
    let mut finish = None;
    let mut usage = None;
    let mut emitted = false;
    // 前缀之后单独一个 0xFF 字节不是合法的 UTF-8。
    let step = process_sse_line(
        &[b'd', b'a', b't', b'a', b':', 0xFF],
        &mut splitter,
        &mut tools,
        &mut finish,
        &mut usage,
        &mut |_| {
            emitted = true;
        },
    );
    assert!(matches!(step, SseStep::Continue));
    assert!(!emitted);
}

#[test]
fn process_sse_line_routes_reasoning_through_the_splitter() {
    let (_done, deltas) =
        drive_line(r#"data: {"choices":[{"delta":{"reasoning_content":"why"}}]}"#);
    assert_eq!(deltas.len(), 1);
    assert!(deltas[0].response.is_empty());
    assert_eq!(deltas[0].reasoning, "why");
}

#[test]
fn process_sse_line_surfaces_tool_call_fragments_for_counting() {
    // 仅含工具调用的帧（没有 content/reasoning）仍必须发出一个携带流式
    // name/arguments 片段的 Delta，这样在模型*生成*调用时实时 token 计数
    // 会随之增长（见 docs/ui/status-indicator.md）。
    let (step, deltas) = drive_line(
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"bash","arguments":"{\"command\":"}}]}}]}"#,
    );
    assert!(matches!(step, SseStep::Continue));
    assert_eq!(deltas.len(), 1, "the frame surfaces one delta");
    assert!(deltas[0].response.is_empty(), "no visible reply text");
    assert!(deltas[0].reasoning.is_empty(), "not reasoning");
    assert_eq!(
        deltas[0].tool_calls,
        [fragment(0, "bash", r#"{"command":"#)],
        "the name + arguments piece rides under its call's slot"
    );
    assert_eq!(deltas[0].tool_calls[0].tally_text(), r#"bash{"command":"#);
}

#[test]
fn process_sse_line_counts_an_argument_only_tool_fragment() {
    // 后续片段只携带更多 `arguments`（没有 name/id）——仍会被暴露，以便
    // 它的 token 也被计入。
    let (_step, deltas) = drive_line(
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"ls\"}"}}]}}]}"#,
    );
    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0].tool_calls, [fragment(0, "", r#""ls"}"#)]);
}

#[test]
fn parallel_calls_stream_their_pieces_under_distinct_slots() {
    // 预览需要知道每个片段属于哪一次调用
    // （docs/ui/write-streaming.md）：每个片段都会标明累加器将它归入的
    // 槽位。
    let (_, deltas) = drain_queued(vec![
            Ok(br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"write","arguments":"{\"pa"}}]}}]}
data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"bash","arguments":"{}"}}]}}]}
data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"x\"}"}}]}}]}
data: [DONE]
"#
            .to_vec()),
        ]);
    let pieces: Vec<ToolCallFragment> = deltas.into_iter().flat_map(|d| d.tool_calls).collect();
    assert_eq!(
        pieces,
        [
            fragment(0, "write", r#"{"pa"#),
            fragment(1, "bash", "{}"),
            fragment(0, "", r#"th":"x"}"#),
        ]
    );
}

#[test]
fn a_reused_index_with_a_new_id_streams_under_a_slot_of_its_own() {
    // Gemini 的 OpenAI 层把每个并行调用都编号为 0；累加器已经按 id 将它们
    // 区分开，片段也必须如此。
    let (_, deltas) = drain_queued(vec![
            Ok(br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{}"}}]}}]}
data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"b","function":{"name":"write","arguments":"{"}}]}}]}
data: [DONE]
"#
            .to_vec()),
        ]);
    let slots: Vec<usize> = deltas
        .iter()
        .flat_map(|d| &d.tool_calls)
        .map(|piece| piece.index)
        .collect();
    assert_eq!(slots, [0, 1]);
}

#[test]
fn payload_includes_the_tools_array_and_auto_choice_when_set() {
    let client = OpenAiClient::new(ModelConfig::fallback()).with_tools(zeroth_tools::tool_specs());
    let p = client.build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["tool_choice"], json!("auto"));
    assert_eq!(p["tools"][0]["function"]["name"], "bash");
    assert_eq!(
        p["tools"].as_array().unwrap().len(),
        zeroth_tools::TOOL_NAMES.len()
    );
}

#[test]
fn payload_omits_tools_when_none_are_offered() {
    let client = OpenAiClient::new(ModelConfig::fallback());
    let p = client.build_payload(&[ChatMessage::user("hi")]);
    assert!(p.get("tools").is_none());
    assert!(p.get("tool_choice").is_none());
}

/// 像真实流那样，把一串 SSE 行送入同一个累加器，并返回完成的工具调用。
fn drive_tool_stream(lines: &[&str]) -> Vec<ToolCallRequest> {
    let mut splitter = ThinkingSplitter::new();
    let mut tools = ToolCallAccumulator::default();
    let mut finish = None;
    let mut usage = None;
    for line in lines {
        process_sse_line(
            line.as_bytes(),
            &mut splitter,
            &mut tools,
            &mut finish,
            &mut usage,
            &mut |_| {},
        );
    }
    tools.finish()
}

#[test]
fn tool_call_arguments_accumulate_across_fragments() {
    // name + id 在第一个片段中到达；arguments 字符串分片流出，拼接后必须
    // 构成合法的 JSON。
    let calls = drive_tool_stream(&[
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"bash","arguments":"{\"comm"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"and\":\"ls\"}"}}]}}]}"#,
    ]);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_a");
    assert_eq!(calls[0].name, "bash");
    assert_eq!(calls[0].arguments, r#"{"command":"ls"}"#);
}

#[test]
fn two_parallel_tool_calls_accumulate_by_index() {
    let calls = drive_tool_stream(&[
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{}"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"bash","arguments":"{}"}}]}}]}"#,
    ]);
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (calls[0].name.as_str(), calls[1].name.as_str()),
        ("read", "bash")
    );
}

#[test]
fn a_tool_call_without_an_id_gets_a_synthetic_one() {
    let calls = drive_tool_stream(&[
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":2,"function":{"name":"edit","arguments":"{}"}}]}}]}"#,
    ]);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_2");
}

#[test]
fn index_less_parallel_tool_calls_stay_distinct() {
    // 非流式 `message.tool_calls` 数组（以及某些流式 provider）会完全
    // 省略 `index`——两个不同的调用绝不能被合并成一个损坏的条目。
    let calls = drive_tool_stream(&[
        r#"data: {"choices":[{"message":{"tool_calls":[{"id":"a","function":{"name":"read","arguments":"{\"path\":\"x\"}"}},{"id":"b","function":{"name":"bash","arguments":"{\"command\":\"ls\"}"}}]}}]}"#,
    ]);
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (calls[0].id.as_str(), calls[0].name.as_str()),
        ("a", "read")
    );
    assert_eq!(calls[0].arguments, r#"{"path":"x"}"#);
    assert_eq!(
        (calls[1].id.as_str(), calls[1].name.as_str()),
        ("b", "bash")
    );
    assert_eq!(calls[1].arguments, r#"{"command":"ls"}"#);
}

#[test]
fn a_new_id_at_the_same_index_starts_a_new_call() {
    // 某些 OpenAI 兼容层（比如 Gemini 的）每个并行调用的流式 index 都是
    // 0：区分它们靠 id，而不带 id 的续接片段属于最近的那次调用。
    let calls = drive_tool_stream(&[
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{}"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"b","function":{"name":"bash","arguments":"{\"comm"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"and\":\"ls\"}"}}]}}]}"#,
    ]);
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (calls[0].id.as_str(), calls[0].name.as_str()),
        ("a", "read")
    );
    assert_eq!(calls[1].id, "b");
    assert_eq!(calls[1].arguments, r#"{"command":"ls"}"#);
}

#[test]
fn a_content_only_stream_yields_no_tool_calls() {
    let calls = drive_tool_stream(&[r#"data: {"choices":[{"delta":{"content":"hi"}}]}"#]);
    assert!(calls.is_empty());
}

/// 将 `events` 排入传输通道，断开它（干净的 EOF 信号），然后排空——返回
/// 结果以及所有已暴露的 delta。
fn drain_queued(events: Vec<Result<Vec<u8>>>) -> (Result<StreamOutcome>, Vec<Delta>) {
    let (tx, rx) = std::sync::mpsc::channel();
    for e in events {
        tx.send(e).unwrap();
    }
    drop(tx);
    let mut deltas = Vec::new();
    let out = drain_stream(&rx, &CancelToken::new(), |d| deltas.push(d));
    (out, deltas)
}

/// Anthropic 排空函数版本的 [`drain_queued`]。
fn drain_anthropic_queued(events: Vec<Result<Vec<u8>>>) -> (Result<StreamOutcome>, Vec<Delta>) {
    let (tx, rx) = std::sync::mpsc::channel();
    for e in events {
        tx.send(e).unwrap();
    }
    drop(tx);
    let mut deltas = Vec::new();
    let out = drain_anthropic(&rx, &CancelToken::new(), |d| deltas.push(d));
    (out, deltas)
}

#[test]
fn drain_anthropic_reads_a_whole_round_off_the_wire() {
    // 这些帧与文档中打印的完全一致，包括 `event:` 行——而本排空逻辑会
    // 忽略它们，改为读取每个 payload 自带的 `type`。
    let (out, deltas) = drain_anthropic_queued(vec![
            Ok(b"event: message_start
data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"cache_read_input_tokens\":100,\"output_tokens\":1}}}

".to_vec()),
            Ok(b"event: ping
data: {\"type\":\"ping\"}

".to_vec()),
            Ok(b"event: content_block_delta
data: {\"type\":\"content_bl".to_vec()),
            Ok(b"ock_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}
".to_vec()),
            Ok(b"event: message_delta
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":9}}
".to_vec()),
            Ok(b"event: message_stop
data: {\"type\":\"message_stop\"}
".to_vec()),
        ]);
    let out = out.expect("a clean stream");
    assert_eq!(out.text.response, "Hi");
    assert_eq!(deltas.len(), 1, "the ping and the frames carry no text");
    assert_eq!(out.finish_reason.as_deref(), Some("end_turn"));
    let usage = out.usage.expect("usage");
    assert_eq!(
        usage.input, 125,
        "the uncached remainder plus the cache read"
    );
    assert_eq!(usage.cached, 100);
    assert_eq!(usage.output, 9);
}

#[test]
fn drain_anthropic_surfaces_an_in_band_error_frame() {
    // 一个 529 会在 200 之后作为 SSE 事件到达。
    let (out, _) = drain_anthropic_queued(vec![Ok(b"event: error
data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}
"
    .to_vec())]);
    let Err(LlmError::Api { body, .. }) = out else {
        panic!("an in-band error must fail the stream: {out:?}");
    };
    assert_eq!(body, "Overloaded");
}

#[test]
fn drain_anthropic_stops_at_message_stop_and_ignores_later_bytes() {
    let (out, deltas) = drain_anthropic_queued(vec![
            Ok(b"data: {\"type\":\"message_stop\"}
".to_vec()),
            Ok(b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"late\"}}
".to_vec()),
        ]);
    assert!(deltas.is_empty(), "nothing after the stop is read");
    assert_eq!(out.expect("a clean stream").text.response, "");
}

#[test]
fn drain_stream_reassembles_a_frame_split_across_chunks() {
    // 传输线程交来的是每次 socket 读取返回的任意内容——一个 `data:` 帧
    // 可能在任何位置被拆开（甚至从 JSON 键中间），并且 CRLF 结尾必须经受
    // 住重组过程。
    let (out, deltas) = drain_queued(vec![
        Ok(b"data: {\"choices\":[{\"delta\":{\"cont".to_vec()),
        Ok(b"ent\":\"Hello\"}}]}\r\n".to_vec()),
        Ok(b"data: [DONE]\n".to_vec()),
    ]);
    assert_eq!(deltas.len(), 1, "one frame, one delta");
    assert_eq!(deltas[0].response, "Hello");
    assert_eq!(
        out.expect("a [DONE] stream succeeds").text.response,
        "Hello"
    );
}

#[test]
fn drain_stream_flushes_a_trailing_line_at_disconnect() {
    // 没有 [DONE] 或末尾换行的 EOF——缓冲区里残存的一行仍会被解析
    // （对应旧读取器在 EOF 时的刷新）。
    let (out, deltas) = drain_queued(vec![Ok(
        br#"data: {"choices":[{"delta":{"content":"tail"}}]}"#.to_vec(),
    )]);
    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0].response, "tail");
    assert!(out.is_ok());
}

#[test]
fn drain_stream_stops_at_done_and_ignores_later_bytes() {
    let chunk = format!(
        "data: {first}\ndata: [DONE]\ndata: {never}\n",
        first = r#"{"choices":[{"delta":{"content":"first"}}]}"#,
        never = r#"{"choices":[{"delta":{"content":"never"}}]}"#,
    );
    let (out, deltas) = drain_queued(vec![Ok(chunk.into_bytes())]);
    assert_eq!(deltas.len(), 1, "nothing after [DONE] is processed");
    assert_eq!(deltas[0].response, "first");
    assert_eq!(out.unwrap().text.response, "first");
}

#[test]
fn drain_stream_surfaces_a_transport_failure_after_content() {
    // 发送/读取失败会以 Err 事件的形式经通道传递；在此之前流出的 delta
    // 依然有效（接下来如何处理由重试驱动决定）。
    let (out, deltas) = drain_queued(vec![
        Ok(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n".to_vec()),
        Err(LlmError::Http("connection reset".into())),
    ]);
    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0].response, "Hi");
    assert!(
        matches!(out, Err(LlmError::Http(msg)) if msg.contains("connection reset")),
        "the transport error surfaces"
    );
}

#[test]
fn drain_stream_surfaces_an_in_band_error_frame() {
    let (out, deltas) = drain_queued(vec![Ok(
        br#"data: {"error":{"message":"Provider returned error","code":429}}
"#
        .to_vec(),
    )]);
    assert!(deltas.is_empty());
    match out {
        Err(LlmError::Api { status, body }) => {
            assert_eq!(status, 429);
            assert!(body.contains("Provider returned error"));
        }
        other => panic!("expected the in-band Api error, got {other:?}"),
    }
}

#[test]
fn drain_stream_returns_cancelled_without_waiting_for_the_transport() {
    // 通道打开但静默（传输仍阻塞在 send() 中）；预先触发的 token 必须
    // 立即返回，而不是等到某个超时之后。
    let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<u8>>>();
    let cancel = CancelToken::new();
    cancel.cancel();
    let out = drain_stream(&rx, &cancel, |_| {});
    drop(tx);
    assert!(matches!(out, Err(LlmError::Cancelled)));
}

#[test]
fn drain_stream_wakes_to_observe_a_cancel_during_a_stall() {
    // 静默的传输（发送停滞 / socket 无数据）在停滞中途触发取消：排空逻辑
    // 的轮询唤醒必须及时观察到它——这就是 Esc 中断的延迟，不再与任何
    // 网络超时挂钩。
    let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<u8>>>();
    let cancel = CancelToken::new();
    let canceller = {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            cancel.cancel();
        })
    };
    let started = std::time::Instant::now();
    let out = drain_stream(&rx, &cancel, |_| {});
    let waited = started.elapsed();
    canceller.join().unwrap();
    drop(tx);
    assert!(matches!(out, Err(LlmError::Cancelled)));
    assert!(
        waited < Duration::from_secs(2),
        "the cancel is observed within the poll cadence, waited {waited:?}"
    );
}

#[test]
fn drain_stream_accumulates_tool_calls_and_finish_reason() {
    let (out, deltas) = drain_queued(vec![
            Ok(br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"bash","arguments":"{}"}}]}}]}
"#
            .to_vec()),
            Ok(b"data: {\"choices\":[{\"finish_reason\":\"tool_calls\"}]}\n".to_vec()),
            Ok(b"data: [DONE]\n".to_vec()),
        ]);
    let outcome = out.unwrap();
    assert_eq!(outcome.tool_calls.len(), 1);
    assert_eq!(outcome.tool_calls[0].name, "bash");
    assert_eq!(outcome.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(
        deltas.len(),
        1,
        "the generation fragment surfaced for counting"
    );
    assert_eq!(deltas[0].tool_calls, [fragment(0, "bash", "{}")]);
}

/// Responses 排空函数版本的 [`drain_queued`]。
fn drain_responses_queued(events: Vec<Result<Vec<u8>>>) -> (Result<StreamOutcome>, Vec<Delta>) {
    let (tx, rx) = std::sync::mpsc::channel();
    for e in events {
        tx.send(e).unwrap();
    }
    drop(tx);
    let mut deltas = Vec::new();
    let out = drain_responses(&rx, &CancelToken::new(), |d| deltas.push(d));
    (out, deltas)
}

#[test]
fn a_responses_call_is_named_when_its_item_opens_and_streams_under_its_output_index() {
    let (out, deltas) = drain_responses_queued(vec![Ok(br#"data: {"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","id":"fc_1","call_id":"call_a","name":"write","arguments":""}}
data: {"type":"response.function_call_arguments.delta","item_id":"fc_1","output_index":1,"delta":"{\"path\":"}
data: {"type":"response.function_call_arguments.delta","item_id":"fc_1","output_index":1,"delta":"\"a.py\"}"}
data: {"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","id":"fc_1","call_id":"call_a","name":"write","arguments":"{\"path\":\"a.py\"}"}}
data: {"type":"response.completed","response":{"status":"completed"}}
"#
        .to_vec())]);
    let pieces: Vec<ToolCallFragment> = deltas.into_iter().flat_map(|d| d.tool_calls).collect();
    // 只在条目打开时命名一次——完成后的条目不会再命名，因此计数中 name
    // 恰好只计一次。
    assert_eq!(
        pieces,
        [
            fragment(1, "write", ""),
            fragment(1, "", r#"{"path":"#),
            fragment(1, "", r#""a.py"}"#),
        ]
    );
    let outcome = out.expect("the stream completes");
    assert_eq!(outcome.tool_calls.len(), 1);
    assert_eq!(outcome.tool_calls[0].arguments, r#"{"path":"a.py"}"#);
}

#[test]
fn a_responses_call_never_seen_opening_is_named_when_it_finishes() {
    // 跳过 `output_item.added` 的服务器：参数片段在无名称的情况下流出，
    // 完成后的条目再为调用命名（仅当没有参数流出时才计入其 arguments，
    // 因此不会有任何东西被重复计数）。
    let (_, deltas) = drain_responses_queued(vec![Ok(br#"data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{}"}
data: {"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"call_a","name":"read","arguments":"{}"}}
data: {"type":"response.output_item.done","output_index":2,"item":{"type":"function_call","call_id":"call_b","name":"bash","arguments":"{\"command\":\"ls\"}"}}
data: {"type":"response.completed","response":{"status":"completed"}}
"#
        .to_vec())]);
    let pieces: Vec<ToolCallFragment> = deltas.into_iter().flat_map(|d| d.tool_calls).collect();
    assert_eq!(
        pieces,
        [
            fragment(0, "", "{}"),
            fragment(0, "read", ""),
            fragment(2, "bash", r#"{"command":"ls"}"#),
        ]
    );
}

#[test]
fn a_responses_call_named_as_it_opens_gets_arguments_that_arrive_only_when_it_finishes() {
    // 不流出参数 delta 的服务器：完成后的条目是第一个携带参数的帧，预览
    // 和计数仍然能拿到它们——且只一次（docs/ui/write-streaming.md）。
    let (out, deltas) = drain_responses_queued(vec![Ok(br#"data: {"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","call_id":"call_a","name":"write","arguments":""}}
data: {"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","call_id":"call_a","name":"write","arguments":"{\"path\":\"a.py\",\"content\":\"x\\n\"}"}}
data: {"type":"response.completed","response":{"status":"completed"}}
"#
        .to_vec())]);
    let pieces: Vec<ToolCallFragment> = deltas.into_iter().flat_map(|d| d.tool_calls).collect();
    assert_eq!(
        pieces,
        [
            fragment(1, "write", ""),
            fragment(1, "", r#"{"path":"a.py","content":"x\n"}"#),
        ]
    );
    assert_eq!(out.expect("the stream completes").tool_calls.len(), 1);
}

#[test]
fn a_responses_round_its_reasoning_cut_off_says_it_hit_the_output_cap() {
    // 一段很长的思考耗尽了全部输出预算，且其后没有消息条目：响应会以
    // `incomplete` 结束，真正告诉循环回复是被截断而非完成的，是它的
    // reason——而不是单纯的状态（docs/architecture/unfinished-replies.md）。
    let (out, _) = drain_responses_queued(vec![Ok(br#"data: {"type":"response.reasoning_summary_text.delta","delta":"Weighing the options"}
data: {"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}
"#
        .to_vec())]);
    let outcome = out.expect("the stream ends cleanly");
    assert_eq!(outcome.text.response, "");
    assert_eq!(outcome.finish_reason.as_deref(), Some("max_output_tokens"));
    assert_eq!(outcome.stop_reason(), StopReason::OutputCap);
}

#[test]
fn every_wires_spelling_of_a_stop_reads_as_one_reason() {
    let ended = |reason: Option<&str>| {
        StreamOutcome {
            finish_reason: reason.map(str::to_string),
            ..StreamOutcome::default()
        }
        .stop_reason()
    };
    // Chat Completions 和 Ollama、Anthropic、Responses API——以及会把
    // provider 自己的大写写法原样透传的 shim。
    for reason in ["length", "max_tokens", "max_output_tokens", "MAX_TOKENS"] {
        assert_eq!(ended(Some(reason)), StopReason::OutputCap, "{reason}");
    }
    assert_eq!(
        ended(Some("model_context_window_exceeded")),
        StopReason::ContextWindow
    );
    assert_eq!(ended(Some("content_filter")), StopReason::ContentFilter);
    // 模型自身的结束、运行过工具的回合，以及完全没有 reason
    // （从不发送 reason 的 shim）都属于完成。
    for reason in [Some("stop"), Some("end_turn"), Some("tool_calls"), None] {
        assert_eq!(ended(reason), StopReason::Finished, "{reason:?}");
    }
}

#[test]
fn responses_frames_without_an_output_index_still_key_each_call_apart() {
    // index 是否发送由服务器决定。省略它的服务器会逐个流出条目，因此一个
    // delta 属于最后打开的那次调用，每次打开都是新调用，而其他调用完成后
    // 整块到达的调用也是新调用——绝不会被折进第一次调用的预览，其名称也
    // 不会丢失。
    let (out, deltas) = drain_responses_queued(vec![Ok(br#"data: {"type":"response.output_item.added","item":{"type":"function_call","call_id":"call_a","name":"write","arguments":""}}
data: {"type":"response.function_call_arguments.delta","delta":"{\"path\":\"a\"}"}
data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"call_a","name":"write","arguments":"{\"path\":\"a\"}"}}
data: {"type":"response.output_item.added","item":{"type":"function_call","call_id":"call_b","name":"bash","arguments":""}}
data: {"type":"response.function_call_arguments.delta","delta":"{}"}
data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"call_b","name":"bash","arguments":"{}"}}
data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"call_c","name":"read","arguments":"{}"}}
data: {"type":"response.completed","response":{"status":"completed"}}
"#
        .to_vec())]);
    let pieces: Vec<ToolCallFragment> = deltas.into_iter().flat_map(|d| d.tool_calls).collect();
    assert_eq!(
        pieces,
        [
            fragment(0, "write", ""),
            fragment(0, "", r#"{"path":"a"}"#),
            fragment(1, "bash", ""),
            fragment(1, "", "{}"),
            fragment(2, "read", "{}"),
        ]
    );
    assert_eq!(out.expect("the stream completes").tool_calls.len(), 3);
}

#[test]
fn drain_stream_captures_the_final_usage_frame() {
    // 使用 `stream_options.include_usage` 时，provider 的最后一个 data 帧
    // （choices 为空或为最终帧）携带本回合的真实 usage——它会被捕获到
    // 结果中，包含缓存细节（OpenRouter 的形态）。
    let (out, deltas) = drain_queued(vec![
            Ok(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n".to_vec()),
            Ok(br#"data: {"choices":[],"usage":{"prompt_tokens":8080,"completion_tokens":5,"total_tokens":8085,"prompt_tokens_details":{"cached_tokens":8063,"cache_write_tokens":17,"audio_tokens":0}}}
"#
            .to_vec()),
            Ok(b"data: [DONE]\n".to_vec()),
        ]);
    let outcome = out.expect("the stream succeeds");
    assert_eq!(
        outcome.usage,
        Some(TokenUsage {
            input: 8080,
            output: 5,
            cached: 8063,
            cache_write: 17,
            ..TokenUsage::default()
        })
    );
    assert_eq!(deltas.len(), 1, "the usage frame emits no delta");
    assert_eq!(outcome.text.response, "Hi");
}

#[test]
fn usage_reports_the_reasoning_token_detail() {
    // 推理模型会在 `completion_tokens_details.reasoning_tokens` 下计入其
    // 思维链（已对 OpenRouter 线上验证）。已提交的 `Thought for …` 单元格
    // 就是据此校准其估算值的——见 docs/ui/thinking-stream.md。
    let (out, _deltas) = drain_queued(vec![
            Ok(br#"data: {"choices":[],"usage":{"prompt_tokens":33,"completion_tokens":74,"total_tokens":107,"prompt_tokens_details":{"cached_tokens":0},"completion_tokens_details":{"reasoning_tokens":23,"image_tokens":0}}}
"#
            .to_vec()),
            Ok(b"data: [DONE]\n".to_vec()),
        ]);
    let usage = out.unwrap().usage.expect("the frame reports usage");
    assert_eq!(usage.reasoning, 23);
    assert_eq!(usage.output, 74, "the reasoning share is part of output");
}

#[test]
fn usage_without_the_reasoning_detail_reports_none_of_it() {
    // 非推理模型（或省略该细节的 provider）会报告 0，从而保留单元格的
    // token 估算值。
    let (out, _deltas) = drain_queued(vec![
            Ok(br#"data: {"choices":[],"usage":{"prompt_tokens":13,"completion_tokens":2,"total_tokens":15}}
"#
            .to_vec()),
            Ok(b"data: [DONE]\n".to_vec()),
        ]);
    assert_eq!(out.unwrap().usage.unwrap().reasoning, 0);
}

#[test]
fn drain_stream_reads_the_venice_style_usage_aliases() {
    // Venice 会同时以 prompt_tokens_details.cached_tokens 和顶层的
    // cache_read_input_tokens 两种方式报告缓存读取；Anthropic 风格的 shim
    // 可能只发送顶层别名。两种写法都必须归入同一个 TokenUsage。
    let (out, _deltas) = drain_queued(vec![
            Ok(br#"data: {"choices":[],"usage":{"prompt_tokens":3215,"completion_tokens":2,"total_tokens":3217,"cache_read_input_tokens":3072,"cache_creation_input_tokens":11,"cost":{"usd":0,"diem":0.0003}}}
"#
            .to_vec()),
            Ok(b"data: [DONE]\n".to_vec()),
        ]);
    assert_eq!(
        out.unwrap().usage,
        Some(TokenUsage {
            input: 3215,
            output: 2,
            cached: 3072,
            cache_write: 11,
            ..TokenUsage::default()
        })
    );
}

#[test]
fn drain_stream_reads_deepseek_and_kimi_cache_hit_spellings() {
    // DeepSeek 在顶层以 `prompt_cache_hit_tokens` 报告缓存读取（其未命中
    // 数是它的补数），Kimi 则用顶层的 `cached_tokens`。只读取嵌套的
    // OpenAI/OpenRouter 形态会把二者都按全新输入计费，这使得一次命中缓存
    // 的 DeepSeek 回合看起来比实际更慢、更贵
    // （`docs/providers/deepseek.md`）。
    let (deepseek, _deltas) = drain_queued(vec![
            Ok(br#"data: {"choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":5,"total_tokens":1005,"prompt_cache_hit_tokens":900,"prompt_cache_miss_tokens":100}}
"#
            .to_vec()),
            Ok(b"data: [DONE]\n".to_vec()),
        ]);
    assert_eq!(
        deepseek.unwrap().usage,
        Some(TokenUsage {
            input: 1000,
            output: 5,
            cached: 900,
            ..TokenUsage::default()
        })
    );
    let (kimi, _deltas) = drain_queued(vec![
            Ok(br#"data: {"choices":[],"usage":{"prompt_tokens":500,"completion_tokens":1,"total_tokens":501,"cached_tokens":400}}
"#
            .to_vec()),
            Ok(b"data: [DONE]\n".to_vec()),
        ]);
    assert_eq!(kimi.unwrap().usage.unwrap().cached, 400);
}

#[test]
fn null_or_empty_usage_frames_are_not_a_report() {
    // OpenAI 风格的流在最终帧之前的每个 delta 帧上都带 `"usage": null`；
    // 全零的块同样没有意义。结果对这两种情况都不得报告 usage。
    let (out, _deltas) = drain_queued(vec![
            Ok(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}],\"usage\":null}\n".to_vec()),
            Ok(br#"data: {"choices":[],"usage":{"prompt_tokens":0,"completion_tokens":0,"total_tokens":0}}
"#
            .to_vec()),
            Ok(b"data: [DONE]\n".to_vec()),
        ]);
    assert_eq!(out.unwrap().usage, None);
}

#[test]
fn a_plain_json_completion_body_carries_its_usage_too() {
    // 非 SSE 的回退路径（忽略了 stream:true 的 shim）：整个 JSON 补全的
    // usage 块会像流式的那样被捕获。
    let body = br#"{"choices":[{"message":{"content":"full"},"finish_reason":"stop"}],"usage":{"prompt_tokens":13,"completion_tokens":2,"total_tokens":15,"prompt_tokens_details":{"cached_tokens":0}}}"#
            .to_vec();
    let (out, _deltas) = drain_queued(vec![Ok(body)]);
    assert_eq!(
        out.unwrap().usage,
        Some(TokenUsage {
            input: 13,
            output: 2,
            cached: 0,
            cache_write: 0,
            ..TokenUsage::default()
        })
    );
}

#[test]
fn a_plain_json_completion_body_is_parsed_not_dropped() {
    // 忽略 `stream:true` 的 OpenAI 兼容 shim 会以一个普通 JSON 补全应答
    // ——完全没有 SSE 分帧。回复绝不能消失在干净的空 StreamDone 中。
    let body =
        br#"{"choices":[{"message":{"content":"full answer"},"finish_reason":"stop"}]}"#.to_vec();
    let (out, deltas) = drain_queued(vec![Ok(body)]);
    let outcome = out.expect("a parseable JSON completion succeeds");
    assert_eq!(outcome.text.response, "full answer");
    assert_eq!(outcome.finish_reason.as_deref(), Some("stop"));
    assert!(deltas.iter().any(|d| d.response.contains("full answer")));
}

#[test]
fn a_plain_json_error_body_fails_the_stream() {
    // 一个 200 响应，其 body 是裸的 JSON 错误对象（没有 SSE 分帧）。
    let body = br#"{"error":{"message":"quota exhausted","code":429}}"#.to_vec();
    let (out, deltas) = drain_queued(vec![Ok(body)]);
    assert!(deltas.is_empty());
    match out {
        Err(LlmError::Api { status, body }) => {
            assert_eq!(status, 429);
            assert!(body.contains("quota exhausted"));
        }
        other => panic!("expected the plain-body Api error, got {other:?}"),
    }
}

#[test]
fn a_non_sse_garbage_body_is_an_error_not_a_clean_empty_finish() {
    let (out, deltas) = drain_queued(vec![Ok(b"<html>bad gateway</html>".to_vec())]);
    assert!(deltas.is_empty());
    assert!(
        out.is_err(),
        "an unparseable non-SSE body must surface, not finish clean: {out:?}"
    );
}

#[test]
fn a_keep_alive_only_stream_still_finishes_clean() {
    // 真实的 SSE 分帧（一个注释行）不含 data 帧时仍是干净的空完成——只有
    // 完全没有分帧的 body 才会走 JSON 回退路径。
    let (out, deltas) = drain_queued(vec![Ok(b": keep-alive\n\n".to_vec())]);
    let outcome = out.expect("an empty keep-alive stream is not an error");
    assert!(outcome.text.response.is_empty());
    assert!(deltas.is_empty());
}

// --- 速度档位（docs/providers/fast-mode.md） ---

#[test]
fn a_chat_payload_carries_the_selected_service_tier() {
    // OpenAI 的 chat completions 接受与 Responses 传输相同的
    // `service_tier`；标准选择不会发送该字段。
    let mut cfg = ModelConfig::fallback();
    cfg.service_tier = Some("priority".to_string());
    let p = OpenAiClient::new(cfg.clone()).build_payload(&[ChatMessage::user("hi")]);
    assert_eq!(p["service_tier"], "priority");
    cfg.service_tier = None;
    let p = OpenAiClient::new(cfg).build_payload(&[ChatMessage::user("hi")]);
    assert!(p.get("service_tier").is_none(), "{p}");
}

#[test]
fn a_pinned_model_drops_the_sessions_speed_tier_with_its_thinking_mode() {
    // 子代理定义中的 `model:` 会替换模型；该档位是为被替换的模型探测出来
    // 的，而新模型不提供的档位是后端可能拒绝的请求——因此它会像 thinking
    // 模式和视觉判定一样被丢弃。
    let mut cfg = ModelConfig::fallback();
    cfg.service_tier = Some("priority".to_string());
    let p = OpenAiClient::new(cfg)
        .with_model("other")
        .build_payload(&[ChatMessage::user("hi")]);
    assert!(p.get("service_tier").is_none(), "{p}");
}
