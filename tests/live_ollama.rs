//! 集成测试（live）：真实 Ollama 服务器上的完整生产链路——`/api/tags` 与
//! `/api/show` 组成的目录、`LlmBackend::spawn` → 原生 `/api/chat` 的 NDJSON
//! 流 → `StreamEvent`，覆盖思考、一次工具往返、一张图、请求要的窗口，以及它
//! 给出的报错说明。
//!
//! 全部 `#[ignore]`，所以 `cargo test` 仍然离线、确定性。要对着一个备好三个
//! 小模型的服务器跑，显式执行：
//!
//! ```sh
//! ollama pull qwen3:1.7b && ollama pull gemma3:270m && ollama pull moondream
//! cargo test --test live_ollama -- --ignored --nocapture
//! ```
//!
//! `OLLAMA_HOST` 可以把它们指向另一台服务器（按 Ollama 自己的语法，例如
//! `myhost:11434`）；`ZEROTH_LIVE_OLLAMA_MODEL` 则替换那个能调工具、会思考
//! 的模型（默认 `qwen3:1.7b`——0.6b 那个会思考也会聊天，但对着真实的工具
//! schema 组不出调用，那是模型的限制而不是协议的限制）。

use std::path::PathBuf;

use zeroth::context::{ContextMessage, ContextRole};
use zeroth::llm::models::fetch_models;
use zeroth::llm::{
    LlmBackend, ModelConfig, ModelEntry, ProvidersFile, ReasoningEffort, Selection, ThinkingMode,
};
use zeroth::stream::{CancelToken, ReplySource, StreamEvent, TokenUsage};

/// 被测的那个能调工具、会思考的模型。
fn tool_model() -> String {
    std::env::var("ZEROTH_LIVE_OLLAMA_MODEL").unwrap_or_else(|_| "qwen3:1.7b".to_string())
}

/// 内建 `ollama` 提供方上 `model` 的解析结果，主机名取自 `OLLAMA_HOST`，与
/// 边界取法一致。
fn ollama_config(model: &str, thinking: Option<ThinkingMode>, context: Option<u64>) -> ModelConfig {
    let selection = Selection {
        provider_id: "ollama".to_string(),
        model: model.to_string(),
        api_key: std::env::var("OLLAMA_HOST_API_KEY").ok(),
        temperature: Some(0.0),
        thinking,
        vision: None,
        context,
        max_output: None,
        api_base: std::env::var("OLLAMA_HOST").ok(),
        cache_key: None,
        service_tier: None,
    };
    ProvidersFile::builtin()
        .model_config(&selection)
        .expect("ollama is a built-in provider")
}

/// `model` 的后端，工具开着。
fn tool_backend(model: &str, thinking: Option<ThinkingMode>, context: Option<u64>) -> LlmBackend {
    named_backend(model, thinking, context, true)
}

/// `model` 的后端，是否提供工具由 `tools` 决定。纯聊天的那几个测试把它关掉：
/// 一个小的本地模型拿到四份真实工具 schema 之后，可能对一个普通问题回一个
/// 残缺的工具调用、一个字的正文都没有——那是模型的限制，不是那些测试要测
/// 的东西。
fn named_backend(
    model: &str,
    thinking: Option<ThinkingMode>,
    context: Option<u64>,
    tools: bool,
) -> LlmBackend {
    let system = "You are a terse assistant. Answer in as few words as possible.".to_string();
    LlmBackend::configure(ollama_config(model, thinking, context), Some(system), tools)
}

/// 终态事件：这一轮到此为止。
fn is_final(event: &StreamEvent) -> bool {
    matches!(event, StreamEvent::StreamDone | StreamEvent::Error(_))
}

/// 一轮里按顺序流出的全部事件。
fn stream_turn(backend: &LlmBackend, prompt: &str, images: Vec<PathBuf>) -> Vec<StreamEvent> {
    let mut context = vec![ContextMessage::new(ContextRole::User, prompt)];
    context[0].images = images.clone();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = backend.spawn(prompt.to_string(), images, context, tx, CancelToken::new());

    let mut events = Vec::new();
    let mut done = false;
    while !done {
        let Some(event) = rx.blocking_recv() else {
            break;
        };
        if let StreamEvent::Retrying { attempt, max } = &event {
            println!("retrying {attempt}/{max}…");
        }
        done = is_final(&event);
        events.push(event);
    }
    handle.join().expect("backend thread joins");
    events
}

/// 一轮事件里的回复正文；遇到后端报错就 panic。
fn answer_text(events: &[StreamEvent]) -> String {
    let mut text = String::new();
    for event in events {
        match event {
            StreamEvent::Chunk(chunk) => text.push_str(chunk),
            StreamEvent::Error(e) => panic!("backend error: {e}"),
            _ => {}
        }
    }
    text
}

/// 一轮里报出来的用量帧。
fn usage_frames(events: &[StreamEvent]) -> Vec<TokenUsage> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::Usage(usage) => Some(*usage),
            _ => None,
        })
        .collect()
}

/// 一张 64×64 的纯红 PNG，写到临时目录里。
fn red_square_png() -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("zeroth-live-ollama-red-{}.png", std::process::id()));
    let mut picture = image::RgbImage::new(64, 64);
    for pixel in picture.pixels_mut() {
        *pixel = image::Rgb([0xff, 0x00, 0x00]);
    }
    picture.save(&path).expect("write the png");
    path
}

#[test]
#[ignore = "needs a running Ollama with qwen3:1.7b, gemma3:270m and moondream pulled"]
fn live_catalog_carries_capabilities_and_windows() {
    // 三个能力问题都从 `/api/tags` + `/api/show` 上答出来：视觉与思考取自
    // capabilities 清单，窗口取模型自己的最大值再套上上限。
    let cfg = ollama_config(&tool_model(), None, None);
    let models = fetch_models(&cfg, &CancelToken::new()).expect("the catalog");
    for model in &models {
        println!(
            "{:<24} vision={:?} reasoning={:?} context={:?}",
            model.id, model.vision, model.reasoning, model.context
        );
    }
    let find = |id: &str| -> Option<&ModelEntry> { models.iter().find(|m| m.id == id) };

    if let Some(qwen) = find(&tool_model()) {
        assert_eq!(qwen.vision, Some(false));
        let support = qwen.reasoning.clone().expect("qwen3 thinks");
        assert!(support.efforts.is_empty(), "an on/off reasoner");
        assert!(support.can_disable);
        assert_eq!(
            qwen.context,
            Some(zeroth::llm::ollama::DEFAULT_NUM_CTX_CAP),
            "40960 capped"
        );
    }
    if let Some(moondream) = find("moondream:latest") {
        assert_eq!(moondream.vision, Some(true));
        assert_eq!(moondream.reasoning, None);
        assert_eq!(moondream.context, Some(2048), "under the cap: its own");
    }
    if let Some(gemma) = find("gemma3:270m") {
        assert_eq!(gemma.vision, Some(false));
        assert_eq!(gemma.reasoning, None);
        assert_eq!(gemma.context, Some(32_768));
    }
    assert!(
        models.iter().all(|m| m.provider == "ollama"),
        "every row is tagged with the provider"
    );
}

#[test]
#[ignore = "needs a running Ollama with qwen3:1.7b pulled"]
fn live_thinking_streams_as_its_own_phase_and_usage_lands() {
    let backend = named_backend(&tool_model(), Some(ThinkingMode::On), Some(8192), false);
    let events = stream_turn(&backend, "Say hi in two words.", vec![]);

    let text = answer_text(&events);
    println!("reply: {text:?}");
    assert!(!text.trim().is_empty());

    let thinking: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ThinkingChunk(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    println!("thought: {} chars", thinking.len());
    assert!(!thinking.is_empty(), "qwen3 thinks by default");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ThinkingStart))
    );
    assert!(events.iter().any(|e| matches!(e, StreamEvent::ThinkingEnd)));

    let usage = usage_frames(&events);
    assert_eq!(usage.len(), 1, "one round, one usage frame: {usage:?}");
    assert!(usage[0].input > 0 && usage[0].output > 0, "{usage:?}");
}

#[test]
#[ignore = "needs a running Ollama with qwen3:1.7b pulled"]
fn live_thinking_off_sends_no_thinking() {
    let backend = named_backend(&tool_model(), Some(ThinkingMode::Off), Some(8192), false);
    let events = stream_turn(&backend, "Say hi in two words.", vec![]);
    assert!(!answer_text(&events).trim().is_empty());
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::ThinkingChunk(_))),
        "think:false silences the trace"
    );
}

#[test]
#[ignore = "needs a running Ollama with qwen3:1.7b pulled"]
fn live_tool_round_trip() {
    // 原生协议上的完整 agent 循环：模型要 `bash`，调用整份落地、参数是对象，
    // 执行器跑它，结果以一条点名了对应工具的 `tool` 消息回去，模型据此作答。
    // 思考保持开着：小的 qwen3 只有先想一遍才稳定地组出调用。
    let backend = tool_backend(&tool_model(), Some(ThinkingMode::On), Some(8192));
    let events = stream_turn(
        &backend,
        "Run the shell command `echo zeroth-live-ok` with the bash tool, then reply \
         with exactly what it printed.",
        vec![],
    );

    let text = answer_text(&events);
    println!("reply: {text:?}");

    let started: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolStart { name, args, .. } => Some(format!("{name}({args})")),
            _ => None,
        })
        .collect();
    println!("tool calls: {started:?}");
    assert!(
        started
            .iter()
            .any(|call| call.to_ascii_lowercase().starts_with("bash(")),
        "the model called bash: {started:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolEnd { ok: true, .. })),
        "the call ran and succeeded"
    );
    assert!(
        usage_frames(&events).len() >= 2,
        "a tool round and an answer round each report usage"
    );
}

#[test]
#[ignore = "needs a running Ollama with moondream pulled"]
fn live_image_round_on_a_vision_model() {
    // moondream 没有 `tools` capability，所以后端一个都不提供——开着工具的
    // 请求会被直接拒绝（见 `live_refusals_are_explained`）。
    let backend = LlmBackend::configure(ollama_config("moondream", None, None), None, false);
    let png = red_square_png();
    // moondream 对措辞敏感到有些说法会换来一句立刻结束本轮的空话；这一句它
    // 会答。
    let events = stream_turn(&backend, "What color is this image?", vec![png.clone()]);
    std::fs::remove_file(&png).ok();

    let text = answer_text(&events);
    println!("reply: {text:?}");
    assert!(text.to_ascii_lowercase().contains("red"), "{text:?}");
}

#[test]
#[ignore = "needs a running Ollama with gemma3:270m pulled"]
fn live_num_ctx_is_what_the_server_loads() {
    // 原生协议存在的理由：会话据以量窗口的那个值，就是服务器真正持有的窗口
    // （`/api/ps` 报告已加载模型的上下文长度）。
    let cfg = ollama_config("gemma3:270m", None, Some(6144));
    let backend = LlmBackend::configure(cfg.clone(), None, false);
    let text = answer_text(&stream_turn(&backend, "Say hi.", vec![]));
    assert!(!text.trim().is_empty());

    let ps: serde_json::Value = reqwest::blocking::get(format!("{}/api/ps", cfg.api_base))
        .expect("ps")
        .json()
        .expect("json");
    let loaded = ps["models"]
        .as_array()
        .expect("models")
        .iter()
        .find(|m| m["model"] == "gemma3:270m")
        .expect("gemma3 is loaded");
    assert_eq!(loaded["context_length"], 6144, "{loaded}");
}

#[test]
#[ignore = "needs a running Ollama with gemma3:270m pulled"]
fn live_refusals_are_explained() {
    // 两个场景：模型根本不在，以及模型缺这项能力。两种都说清该怎么办。
    let missing = tool_backend("definitely-not-a-model:latest", None, None);
    let events = stream_turn(&missing, "hi", vec![]);
    let Some(StreamEvent::Error(reason)) = events.last() else {
        panic!("a missing model fails the turn: {events:?}");
    };
    println!("missing: {reason}");
    assert!(
        reason.contains("ollama pull definitely-not-a-model:latest"),
        "{reason}"
    );

    // gemma3:270m 没有 `tools` capability：开着工具的请求被拒，而拒绝里点名
    // 了能改过来的那一行 /settings。
    let no_tools = tool_backend("gemma3:270m", None, Some(4096));
    let events = stream_turn(&no_tools, "hi", vec![]);
    let Some(StreamEvent::Error(reason)) = events.last() else {
        panic!("a tools request to a no-tools model fails the turn: {events:?}");
    };
    println!("no tools: {reason}");
    assert!(reason.contains("/settings"), "{reason}");
}

#[test]
#[ignore = "needs a running Ollama with qwen3:1.7b pulled"]
fn live_an_effort_level_is_accepted_by_a_switched_reasoner() {
    // 对一个只认开关的模型来说，档位字符串会被服务器当成“开”，而不是被拒
    // ——这样一个陈旧的持久化模式不会让每一轮都失败。
    let backend = named_backend(
        &tool_model(),
        Some(ThinkingMode::Effort(ReasoningEffort::High)),
        Some(8192),
        false,
    );
    let events = stream_turn(&backend, "Say hi in two words.", vec![]);
    assert!(!answer_text(&events).trim().is_empty());
}
