use super::*;

use crate::context::{ContextMessage, ContextRole, ContextToolCall};
use zeroth_providers::MessageContent;

/// 纯测试用的假编码器：每个路径都“编码”成
/// 命名其文件的数据 URL，因此断言可以区分附件。
fn fake_encode(path: &Path) -> Option<String> {
    Some(format!("data:image/png;base64,{}", path.display()))
}

/// 其文件全都不可读的编码器。
fn failing_encode(_path: &Path) -> Option<String> {
    None
}

#[test]
fn tool_search_acknowledges_names_without_echoing_the_schemas() {
    let deferred = zeroth_tools::task_specs();
    let loaded = std::sync::Mutex::new(Vec::new());
    let outcome = run_tool_search(&deferred, &loaded, r#"{"query":"taskcreate"}"#);
    assert!(outcome.ok, "{:?}", outcome.output);
    assert!(outcome.output.contains("taskcreate"), "{}", outcome.output);
    assert!(
        !outcome.output.contains("\"parameters\""),
        "the schema rides the next request, not the tool result: {}",
        outcome.output
    );
    assert_eq!(
        loaded.lock().expect("loaded").as_slice(),
        ["taskcreate".to_string()]
    );
}

#[test]
fn build_messages_sends_the_system_prompt_then_the_whole_context() {
    let context = vec![
        ContextMessage::new(ContextRole::User, "hello"),
        ContextMessage::new(ContextRole::Assistant, "hi!"),
        ContextMessage::new(ContextRole::User, "and again"),
    ];
    let msgs = build_messages(Some("be nice"), "and again", &context, fake_encode);
    assert_eq!(msgs.len(), 4);
    assert_eq!(msgs[0].role, "system");
    assert_eq!(msgs[0].content, MessageContent::Text("be nice".into()));
    assert_eq!(msgs[1].role, "user");
    assert_eq!(msgs[1].content, MessageContent::Text("hello".into()));
    assert_eq!(msgs[2].role, "assistant");
    assert_eq!(msgs[2].content, MessageContent::Text("hi!".into()));
    assert_eq!(msgs[3].role, "user");
    assert_eq!(msgs[3].content, MessageContent::Text("and again".into()));
}

#[test]
fn build_messages_translates_native_tool_calls_and_results() {
    // 从历史重放的工具轮次：assistant 的 `tool_calls` 条目
    // 及其 `tool` 角色结果变为 provider 原生的线路消息
    // （而非旧的括号文本）——参见 docs/architecture/context.md。
    let context = vec![
        ContextMessage::assistant_tool_calls(
            "let me check",
            vec![ContextToolCall::new("call_0", "read", r#"{"path":"f"}"#)],
        ),
        ContextMessage::tool_result("call_0", "L1"),
    ];
    let msgs = build_messages(None, "", &context, fake_encode);
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].role, "assistant");
    assert_eq!(msgs[0].content, MessageContent::Text("let me check".into()));
    assert_eq!(
        msgs[0].tool_calls,
        vec![ToolCallSpec::function("call_0", "read", r#"{"path":"f"}"#)]
    );
    assert!(msgs[0].tool_call_id.is_none());
    assert_eq!(msgs[1].role, "tool");
    assert_eq!(msgs[1].content, MessageContent::Text("L1".into()));
    assert!(msgs[1].tool_calls.is_empty());
    assert_eq!(msgs[1].tool_call_id.as_deref(), Some("call_0"));
}

#[test]
fn build_messages_omits_the_system_prompt_when_none() {
    let context = vec![ContextMessage::new(ContextRole::User, "hello")];
    let msgs = build_messages(None, "hello", &context, fake_encode);
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].role, "user");
}

#[test]
fn build_messages_falls_back_to_the_prompt_on_an_empty_context() {
    // 上下文总是以刚记录的用户消息结尾，但若它
    // 曾为空，请求仍必须携带用户的文本。
    let msgs = build_messages(None, "hello", &[], fake_encode);
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].role, "user");
    assert_eq!(msgs[0].content, MessageContent::Text("hello".into()));
}

#[test]
fn a_context_message_with_images_becomes_multimodal_parts() {
    let context = vec![ContextMessage {
        role: ContextRole::User,
        text: "[Image #1] what is this?".into(),
        images: vec![PathBuf::from("/tmp/shot.png")],
        tool_calls: vec![],
        tool_call_id: None,
    }];
    let msgs = build_messages(None, "", &context, fake_encode);
    // 构建器将文本与图片拆成 parts，且不触碰
    // 文本：命名保存路径是 `context_messages` 的职责，因此
    // Ctrl+D 与线路读取一致 (`docs/input/image-paste.md`)。
    assert_eq!(
        msgs[0].content,
        MessageContent::Parts(vec![
            ContentPart::text("[Image #1] what is this?"),
            ContentPart::image("data:image/png;base64,/tmp/shot.png"),
        ])
    );
}

#[test]
fn a_known_non_vision_model_gets_omission_notes_instead_of_parts() {
    // 模型记录显示 "no image input"：仍然发送 parts 数组
    // 会让整个请求失败（OpenRouter 会 404），因此每个
    // 附件——Ctrl+V 粘贴或重放的 read 工具图片——都变成
    // 一段指明被省略文件的文本注记。消息保持纯文本
    // （无 parts），且从不咨询编码器。
    let context = vec![ContextMessage {
        role: ContextRole::User,
        text: "[Image #1] what is this?".into(),
        images: vec![PathBuf::from("/tmp/shot.png")],
        tool_calls: vec![],
        tool_call_id: None,
    }];
    let msgs = build_messages_for(
        Some(false),
        None,
        "",
        &context,
        |_: &Path| -> Option<String> { panic!("a blind model must not encode attachments") },
    );
    assert_eq!(
        msgs[0].content,
        MessageContent::Text(
            "[Image #1] what is this?\n\
                 [image omitted: /tmp/shot.png — the current model does not support image input]"
                .into()
        )
    );
    // Some(true) / None（未知）保持现今的乐观 parts 形式。
    for vision in [Some(true), None] {
        let msgs = build_messages_for(vision, None, "", &context, fake_encode);
        assert!(
            matches!(msgs[0].content, MessageContent::Parts(_)),
            "vision {vision:?} still attaches"
        );
    }
}

#[test]
fn an_unreadable_image_is_noted_in_the_text_not_dropped_silently() {
    let context = vec![ContextMessage {
        role: ContextRole::User,
        text: "look".into(),
        images: vec![PathBuf::from("/tmp/gone.png")],
        tool_calls: vec![],
        tool_call_id: None,
    }];
    let msgs = build_messages(None, "", &context, failing_encode);
    // 没有图片被编码 → 回到纯文本，并注明损失。
    assert_eq!(
        msgs[0].content,
        MessageContent::Text("look\n[image unavailable: /tmp/gone.png]".into())
    );
}

#[test]
fn a_readable_and_an_unreadable_image_mix_into_parts_plus_a_note() {
    let context = vec![ContextMessage {
        role: ContextRole::User,
        text: "both".into(),
        images: vec![PathBuf::from("/tmp/gone.png"), PathBuf::from("/tmp/ok.png")],
        tool_calls: vec![],
        tool_call_id: None,
    }];
    let encode = |path: &Path| {
        (path == Path::new("/tmp/ok.png")).then(|| "data:image/png;base64,OK".to_string())
    };
    let msgs = build_messages(None, "", &context, encode);
    assert_eq!(
        msgs[0].content,
        MessageContent::Parts(vec![
            ContentPart::text("both\n[image unavailable: /tmp/gone.png]"),
            ContentPart::image("data:image/png;base64,OK"),
        ])
    );
}

#[test]
fn backend_reports_the_configured_model_name() {
    let mut cfg = ModelConfig::fallback();
    cfg.model = "anthropic/claude-fable-5".to_string();
    let backend = LlmBackend::new(cfg);
    assert_eq!(backend.model_name(), "anthropic/claude-fable-5");
}

#[test]
fn backend_surfaces_its_system_prompt_for_the_debug_view() {
    // 关闭工具，使 prompt 不被增强——不受环境中的
    // ZEROTH_TOOLS 影响，保持确定性（增强情形有自己的测试）。
    let backend = LlmBackend::configure(ModelConfig::fallback(), Some("be nice".into()), false);
    assert_eq!(
        ReplySource::system_prompt(&backend).as_deref(),
        Some("be nice")
    );
}

#[test]
fn backend_surfaces_the_classifier_prompt_for_the_debug_view() {
    // Ctrl+D 分类器页面展示每个判定所依据的评分准则
    // ——正是 `SafetyClassifier::classify` 发送的 system 消息，
    // 按其发送方式修剪。
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, false);
    assert_eq!(
        ReplySource::classifier_system_prompt(&backend).as_deref(),
        Some(crate::classifier::CLASSIFIER_SYSTEM_PROMPT.trim())
    );
}

#[test]
fn blank_system_prompt_is_dropped() {
    let backend = LlmBackend::with_system_prompt(ModelConfig::fallback(), Some("  ".into()));
    assert!(backend.system_prompt.is_none());
}

#[test]
fn agent_system_prompt_is_the_main_prompt_plus_the_subagent_note() {
    // 已启动子 agent 的首条 system 消息实际携带的内容
    // (`subagent_config`)——通过 trait 暴露，使 agent
    // 会话视图的 Ctrl+D 显示真实内容 (docs/agents/agent-tool.md)。
    // 为确定性关闭工具，与上面的同类测试一样。
    let backend = LlmBackend::configure(ModelConfig::fallback(), Some("be nice".into()), false);
    let prompt = ReplySource::agent_system_prompt(&backend, crate::agents::GENERAL_PURPOSE)
        .expect("subagents always get a prompt");
    assert!(
        prompt.starts_with("be nice\n\n"),
        "the main prompt leads: {prompt}"
    );
    assert!(
        prompt.ends_with(SUBAGENT_SYSTEM_SUFFIX.trim()),
        "the subagent note closes it: {prompt}"
    );
    assert_eq!(
        Some(prompt),
        backend
            .subagent_config()
            .system_prompt_for(crate::agents::GENERAL_PURPOSE),
        "the surfaced prompt IS the one a spawned subagent is sent"
    );
    // 主 prompt 保持无注记。
    assert!(
        !ReplySource::system_prompt(&backend)
            .unwrap()
            .contains("subagent"),
        "the note never leaks into the main prompt"
    );
}

#[test]
fn agent_model_is_the_definitions_pinned_model_or_none_when_it_inherits() {
    // agent 会话视图 footer 所命名者，也决定其 gauge 依据谁的
    // 上下文窗口运行 (docs/agents/agent-context-gauge.md)：
    // 固定到另一模型的类型在其上运行——正是启动时
    // 将 client 切换到的同一 `def.model.named()`——而
    // 继承的类型回答 `None`，即会话自己的模型。
    let pinned = crate::subagents::parse_agent(
        "---\ndescription: Reviews.\nmodel: kimi-k3\n---\n",
        "reviewer",
    )
    .expect("a valid definition");
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, false)
        .with_subagents(crate::subagents::SubagentRegistry::new(vec![pinned]));
    assert_eq!(
        ReplySource::agent_model(&backend, "reviewer").as_deref(),
        Some("kimi-k3")
    );
    assert_eq!(
        ReplySource::agent_model(&backend, crate::agents::GENERAL_PURPOSE),
        None,
        "the built-in inherits"
    );
    assert_eq!(
        ReplySource::agent_model(&backend, "no-such-type"),
        None,
        "an unknown type launches nothing, and names no model"
    );
}

#[test]
fn every_backend_knows_the_built_in_agent_types() {
    // 边界从未交给定义的后端——嵌入方、实时测试——仍会
    // 解析两个内置类型：`agent` 工具的
    // schema 将 `general-purpose` 命名为默认值，因此启动不得
    // 依赖某个文件已被找到 (`docs/agents/subagents.md`)。
    let backend = LlmBackend::configure(ModelConfig::fallback(), Some("be nice".into()), false);
    let config = backend.subagent_config();
    assert!(config.definition(crate::agents::GENERAL_PURPOSE).is_some());
    let explore = config.definition("explore").expect("explore is built in");
    assert!(!explore.tools.allows("write"), "explore stays read-only");
    assert_eq!(
        config.definitions.names(),
        vec![
            crate::agents::GENERAL_PURPOSE.to_string(),
            "explore".to_string()
        ]
    );
}

#[test]
fn an_agent_launch_spec_carries_the_call_it_answers() {
    let call = ToolCallRequest {
        id: "call_provider_7".to_string(),
        name: zeroth_tools::AGENT_TOOL_NAME.to_string(),
        arguments: r#"{"description":"Fetch","prompt":"p","subagent_type":"explore"}"#.to_string(),
    };
    let args: AgentArgs = zeroth_tools::parse_args(&call.arguments).expect("valid arguments");
    let spec = agent_spec("a1", &call, &args);
    assert_eq!(spec.id, "a1");
    assert_eq!(spec.description, "Fetch");
    assert_eq!(spec.agent_type, "explore");
    assert_eq!(spec.call_id.as_deref(), Some("call_provider_7"));
    assert_eq!(spec.arguments.as_deref(), Some(call.arguments.as_str()));
}

#[test]
fn an_unknown_agent_type_is_refused_without_launching_anything() {
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, false);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (agent_tx, _agent_rx) = tokio::sync::mpsc::unbounded_channel();
    let registry = AgentRegistry::new(agent_tx);
    let call = ToolCallRequest {
        id: "call_1".to_string(),
        name: zeroth_tools::AGENT_TOOL_NAME.to_string(),
        arguments: r#"{"description":"d","prompt":"p","subagent_type":"reviewer"}"#.to_string(),
    };
    let results = run_agent_calls(
        &backend.subagent_config(),
        &registry,
        None,
        &tx,
        &CancelToken::new(),
        &[call],
    );
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, "call_1");
    assert!(
        results[0].1.starts_with("Unknown agent type \"reviewer\""),
        "{}",
        results[0].1
    );
    assert!(
        results[0].1.contains("general-purpose"),
        "the model is told what does exist: {}",
        results[0].1
    );
    assert!(
        rx.try_recv().is_err(),
        "no group was announced: nothing was launched for a type that does not exist"
    );
}

#[test]
fn a_loaded_deferred_tool_reaches_the_next_request() {
    let deferred = zeroth_tools::task_specs();
    let loaded = Mutex::new(vec!["taskcreate".to_string()]);
    let client = with_loaded_tools(
        &OpenAiClient::new(ModelConfig::fallback()),
        &[],
        &deferred,
        &loaded,
    );
    let payload = client.build_payload(&[]);
    let names: Vec<&str> = payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|spec| spec["function"]["name"].as_str())
        .collect();
    assert_eq!(names, ["taskcreate"]);
}

#[test]
fn the_backend_surfaces_the_tool_set_it_sends() {
    // `/context` 统计工具所依据者 (docs/architecture/context-usage.md)：
    // 正是 client 发送的那套，每个 schema 按发送时的样子序列化。
    let names = |backend: &LlmBackend| -> Vec<String> {
        ReplySource::tool_definitions(backend)
            .iter()
            .map(|definition| definition.name.clone())
            .collect()
    };
    let off = LlmBackend::configure(ModelConfig::fallback(), None, false);
    assert!(names(&off).is_empty(), "a tools-off backend offers nothing");
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, true);
    let sent: Vec<String> = zeroth_tools::tool_specs()
        .iter()
        .map(|spec| spec["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names(&backend), sent);
    assert_eq!(
        ReplySource::tool_definitions(&backend)[0].schema,
        zeroth_tools::tool_specs()[0].to_string()
    );
    // 每个拓宽该集合的附加项也拓宽其报告内容。
    let backend = backend.with_ask(AskGate::new());
    assert!(names(&backend).contains(&"askuserquestion".to_string()));
}

#[test]
fn a_subagents_tool_set_follows_its_types_allowlist() {
    let defs = crate::subagents::SubagentRegistry::new(vec![
        crate::subagents::parse_agent(
            "---\nname: reader\ndescription: d\ntools: Read\n---\n",
            "reader",
        )
        .expect("parses"),
    ]);
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, true).with_subagents(defs);
    let names = |agent_type: &str| -> Vec<String> {
        ReplySource::agent_tool_definitions(&backend, agent_type)
            .iter()
            .map(|definition| definition.name.clone())
            .collect()
    };
    assert_eq!(names("reader"), ["read"]);
    let general = names(crate::agents::GENERAL_PURPOSE);
    assert!(general.contains(&"bash".to_string()), "{general:?}");
    assert!(
        !general.contains(&"agent".to_string()),
        "subagents never nest: {general:?}"
    );
}

#[test]
fn a_subagents_tool_set_is_built_once_until_its_allowlist_moves() {
    // agent 视图的 `/context` 页面在每个循环底部都会询问
    // (docs/architecture/context-usage.md)：同一 allowlist 下的同一类型是
    // 同一集合，以句柄形式交还；而原地重写该类型 `tools:`
    // 的重扫描则是一个新的。
    let reader = |tools: &str| {
        crate::subagents::parse_agent(
            &format!("---\nname: reader\ndescription: d\ntools: {tools}\n---\n"),
            "reader",
        )
        .expect("parses")
    };
    let defs = crate::subagents::SubagentRegistry::new(vec![reader("Read")]);
    let backend =
        LlmBackend::configure(ModelConfig::fallback(), None, true).with_subagents(defs.clone());
    let first = ReplySource::agent_tool_definitions(&backend, "reader");
    let again = ReplySource::agent_tool_definitions(&backend, "reader");
    assert!(
        Arc::ptr_eq(&first, &again),
        "an unchanged type is not rebuilt"
    );
    defs.replace(vec![reader("Read, Bash")]);
    let moved = ReplySource::agent_tool_definitions(&backend, "reader");
    assert!(
        moved.iter().any(|definition| definition.name == "bash"),
        "the rewritten allowlist is what counts: {moved:?}"
    );
}

#[test]
fn a_types_briefing_follows_its_tools_allowlist() {
    // skills roster 与 `skill` 工具一起传递
    // (`docs/agents/subagents.md`)：可以加载 skill 的类型会收到可加载
    // 名称的简报；`tools:` 扣留了 `Skill` 的类型
    // 不收到任何简报，因为它用不上的 roster 只会浪费
    // 一轮在死路上。一条规则，由发送它的启动与显示它的
    // 视图共同读取。
    let skills = crate::skills::SkillRegistry::new(vec![crate::skills::SkillMetadata {
        name: "dataviz".to_string(),
        description: "Charts.".to_string(),
        dir: std::path::PathBuf::from("/skills/dataviz"),
        path: std::path::PathBuf::from("/skills/dataviz/SKILL.md"),
    }]);
    let defs = crate::subagents::SubagentRegistry::new(vec![
        crate::subagents::parse_agent(
            "---\nname: reader\ndescription: d\ntools: Bash, Read\n---\n",
            "reader",
        )
        .expect("parses"),
    ]);
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, true)
        .with_skills(skills)
        .with_subagents(defs);
    let general = ReplySource::agent_system_reminder(&backend, crate::agents::GENERAL_PURPOSE)
        .expect("an all-tools type is briefed");
    assert!(general.contains("dataviz"), "{general}");
    assert!(
        ReplySource::agent_system_reminder(&backend, "reader").is_none(),
        "a type without the Skill tool is briefed with no roster"
    );
}

#[test]
fn a_subagent_is_briefed_on_the_secrets_its_tools_can_use() {
    // 子 agent 从全新上下文开始，因此主 agent 的 reminder 永远
    // 到不了它那里：能运行命令或写文件的类型会自己被告知
    // 占位符——列在 skills 旁边，绝不包含值——而
    // 其工具无法使用占位符的类型则什么都收不到 (docs/state/secrets.md)。
    let mut store = zeroth_model::secrets::SecretStore::new();
    store
        .apply(&zeroth_model::secrets::SecretDraft {
            original: None,
            name: "TOKEN".into(),
            value: Some(zeroth_model::secrets::SecretValue::new(
                "sk-live-0123456789",
            )),
            context: "The staging API key".into(),
        })
        .unwrap();
    let defs = crate::subagents::SubagentRegistry::new(vec![
        crate::subagents::parse_agent(
            "---\nname: reader\ndescription: d\ntools: Bash, Read\n---\n",
            "reader",
        )
        .expect("parses"),
        crate::subagents::parse_agent(
            "---\nname: planner\ndescription: d\ntools: TaskCreate\n---\n",
            "planner",
        )
        .expect("parses"),
    ]);
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, true)
        .with_subagents(defs)
        .with_secrets(zeroth_model::secrets::SecretRegistry::new(store));
    for agent_type in [crate::agents::GENERAL_PURPOSE, "reader"] {
        let briefing = ReplySource::agent_system_reminder(&backend, agent_type)
            .expect("a type that can use a secret is briefed");
        assert!(briefing.contains("<system-reminder>"), "{briefing}");
        assert!(
            briefing.contains("- <secret:TOKEN>: The staging API key"),
            "{briefing}"
        );
        assert!(!briefing.contains("sk-live"), "{briefing}");
    }
    assert!(ReplySource::agent_system_reminder(&backend, "planner").is_none());
}

#[test]
fn a_promptless_backend_still_hands_subagents_the_note() {
    // 空的 ZEROTH_SYSTEM_PROMPT 会完全丢弃主 prompt，
    // 但子 agent 仍需要其框架——仅注记就是它的
    // prompt（`subagent_config` 的 None 分支），视图必须显示它。
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, false);
    assert!(ReplySource::system_prompt(&backend).is_none());
    assert_eq!(
        ReplySource::agent_system_prompt(&backend, crate::agents::GENERAL_PURPOSE).as_deref(),
        Some(SUBAGENT_SYSTEM_SUFFIX.trim())
    );
}

#[test]
fn enabling_tools_flags_the_backend_without_touching_the_prompt() {
    // 工具 schema 承载完整的能力说明——system prompt 中的
    // 散文注记只会每轮重复花掉那些 token。
    let backend = LlmBackend::configure(ModelConfig::fallback(), Some("be nice".into()), true);
    assert!(backend.tools_enabled());
    assert_eq!(backend.system_prompt.as_deref(), Some("be nice"));
}

#[test]
fn the_settings_budgets_ride_the_backend_and_default_to_the_library_backstops() {
    // `/settings` 的 **Error retry** 与 **Max tool calls** 旋钮
    // 通过这两个构建器触及每一轮 (docs/state/settings.md)。若不加干预，
    // backend 保留库自身的兜底——无人看管的嵌入方
    // 也仍能得到它们。
    let plain = LlmBackend::configure(ModelConfig::fallback(), None, false);
    assert_eq!(plain.max_retries, MAX_RETRIES);
    assert_eq!(plain.max_tool_calls(), agent::MAX_TOOL_ITERATIONS);

    let tuned = plain.with_max_retries(0).with_max_tool_calls(0);
    assert_eq!(tuned.max_retries, 0, "never retry");
    assert_eq!(tuned.max_tool_calls(), 0, "no tool-round limit");
    // ……且子 agent 在同一预算下运行，因此长 side-task
    // 不会被主轮次没有的上限截断。
    let sub = tuned.subagent_config();
    assert_eq!(sub.max_retries, 0);
    assert_eq!(sub.max_tool_calls, 0);
}

#[test]
fn disabling_tools_leaves_the_prompt_untouched() {
    let backend = LlmBackend::configure(ModelConfig::fallback(), Some("be nice".into()), false);
    assert!(!backend.tools_enabled());
    assert_eq!(backend.system_prompt.as_deref(), Some("be nice"));
}

#[test]
fn an_empty_skill_registry_attaches_nothing() {
    // 提供一个只会回答 "unknown skill" 的工具，会把模型的注意力
    // 浪费在死路上，因此空集合不会被附加，且
    // spec 从不发送 (`docs/tools/skills.md`)。
    let backend = LlmBackend::configure(ModelConfig::fallback(), None, true)
        .with_skills(crate::skills::SkillRegistry::new(Vec::new()));
    assert!(backend.runtime.skills.is_none());
}

#[test]
fn skills_attach_only_when_tools_are_enabled() {
    // `with_ask`/`with_tasks` 规则：关闭工具的 backend 不提供任何
    // 工具，因此附加到它必须是空操作，而非一个
    // 随 `tools` 数组为空的请求发送的 spec。
    let registry = crate::skills::SkillRegistry::new(vec![crate::skills::SkillMetadata {
        name: "commit".to_string(),
        description: "d".to_string(),
        dir: std::path::PathBuf::from("/s/commit"),
        path: std::path::PathBuf::from("/s/commit/SKILL.md"),
    }]);
    assert!(
        LlmBackend::configure(ModelConfig::fallback(), None, true)
            .with_skills(registry.clone())
            .runtime
            .skills
            .is_some()
    );
    assert!(
        LlmBackend::configure(ModelConfig::fallback(), None, false)
            .with_skills(registry)
            .runtime
            .skills
            .is_none()
    );
}

#[cfg(feature = "web-tools")]
#[test]
fn the_web_tools_are_offered_only_once_the_search_is_attached() {
    // 本测试针对的缺陷：工具、executor 和
    // spec 集合都已构建，却没有一个接入会话，
    // 因此 release 二进制包含整个功能却从未提供
    // 它。对 spec 集合断言是唯一能暴露它的地方。
    let rules = zeroth_web::web::load_builtin().expect("the shipped file parses");
    let search = std::sync::Arc::new(zeroth_web::web::walk::Search::new(rules));

    let without = LlmBackend::configure(ModelConfig::fallback(), None, true);
    let names = |backend: &LlmBackend| -> Vec<String> {
        backend
            .tool_definitions
            .iter()
            .map(|definition| definition.name.clone())
            .collect()
    };
    assert!(!names(&without).contains(&"web_search".to_string()));

    let with = LlmBackend::configure(ModelConfig::fallback(), None, true).with_web(search.clone());
    let offered = names(&with);
    assert!(offered.contains(&"web_search".to_string()), "{offered:?}");
    assert!(offered.contains(&"web_fetch".to_string()), "{offered:?}");

    // `with_skills` 规则：关闭工具的 backend 不提供任何工具。
    assert!(
        LlmBackend::configure(ModelConfig::fallback(), None, false)
            .with_web(search)
            .runtime
            .web
            .is_none()
    );
}

#[test]
fn a_subagent_carrying_the_skill_tool_is_told_which_skills_exist() {
    // 工具 spec 自身的文本说可用 skills 列在一个
    // system-reminder 中——而子 agent 得到的是全新上下文，因此没有
    // 这个，它就带着一个工具却无法使用，除非先猜一个
    // 名字，再从错误中反读出名字。清单与工具
    // 集合在每个界面上都一起传递 (`docs/tools/skills.md`)。
    let registry = crate::skills::SkillRegistry::new(vec![crate::skills::SkillMetadata {
        name: "commit".to_string(),
        description: "Write a commit message".to_string(),
        dir: std::path::PathBuf::from("/s/commit"),
        path: std::path::PathBuf::from("/s/commit/SKILL.md"),
    }]);
    let reminder = subagent_briefing(Some(&registry), None).expect("a reminder");
    assert!(reminder.contains("<system-reminder>"), "{reminder}");
    assert!(
        reminder.contains("commit: Write a commit message"),
        "{reminder}"
    );
    // 无注册表（或没有启用任何项）意味着无工具，因此无 reminder。
    assert!(subagent_briefing(None, None).is_none());
    registry.set_disabled(["commit".to_string()].into_iter().collect());
    assert!(subagent_briefing(Some(&registry), None).is_none());
}

#[test]
fn agent_launch_text_names_the_id_and_steers_off_polling() {
    // 该 id 现在有了消费者——`agentsend`、`agentoutput`、`agentkill`
    // 会回指它 (docs/agents/agent-tools.md)——因此启动会交出它，
    // 放在命名该 agent 的句子中，而不是作为裸的
    // `agentId:` 标签行。
    let text = agent_launch_text("a7k2m9x4q", "Scan the logs");
    assert!(text.contains("\"Scan the logs\""), "got {text}");
    assert!(text.contains("a7k2m9x4q"), "got {text}");
    assert!(!text.contains("agentId:"), "no label line: {text}");
    assert!(text.contains("Do not poll"), "got {text}");
    // 完成承诺读起来像 `bash` 的：同一个机制用同一套
    // 词汇，表述为模型得到什么，而非
    // harness 自身的重新调用 (exec::background_launch_text)。
    assert!(
        text.contains("notified with its final response when it finishes"),
        "got {text}"
    );
    assert!(!text.contains("re-invoked"), "got {text}");
    // 等待是例外，且被明确标为例外。
    assert!(text.contains("agentoutput"), "got {text}");
}

#[test]
fn a_foreground_result_names_the_agent_it_can_continue() {
    let (done, ok) = agent_result_text("a7k2m9x4q", Some(Ok("It has 12 repos.".into())), &[]);
    assert!(ok);
    assert!(
        done.starts_with("It has 12 repos."),
        "the answer leads: {done}"
    );
    assert!(
        done.ends_with("[agent a7k2m9x4q — agentsend continues this conversation]"),
        "{done}"
    );
    let (failed, ok) = agent_result_text("a7k2m9x4q", Some(Err("rate limited".into())), &[]);
    assert!(!ok);
    assert!(
        failed.contains("rate limited") && failed.contains("a7k2m9x4q"),
        "{failed}"
    );
    // 用户的停止是最终的，因此其说明不提供任何可续接内容。
    let (stopped, _) = agent_result_text("a7k2m9x4q", Some(Err("stopped by the user".into())), &[]);
    assert_eq!(stopped, zeroth_model::types::AGENT_STOPPED_OUTPUT);
}

#[test]
fn a_foreground_result_names_what_the_user_told_the_agent() {
    // 用户在主 agent 等待期间从其会话视图引导该 agent：
    // 主 agent 读到的答案会说明是谁要求了什么。
    let user = vec!["also check Manila".to_string()];
    let (done, _) = agent_result_text("a7k2m9x4q", Some(Ok("31°C".into())), &user);
    assert_eq!(
        done,
        "31°C\n\nThe user messaged this agent directly in its session view — these \
             came from the user, not from you:\n- also check Manila\n\n\
             [agent a7k2m9x4q — agentsend continues this conversation]"
    );
    let (stopped, _) =
        agent_result_text("a7k2m9x4q", Some(Err("stopped by the user".into())), &user);
    assert!(
        stopped.starts_with(zeroth_model::types::AGENT_STOPPED_OUTPUT)
            && stopped.contains("- also check Manila"),
        "{stopped}"
    );
}

#[test]
fn render_environment_fills_every_placeholder() {
    let block = render_environment("Sunday 2026-07-19", "linux", "devuser", "/home/user/proj");
    assert!(
        block.starts_with("## Environment"),
        "the section header leads: {block}"
    );
    // 每一项都是一行 `- 标签: 值`，标签与模板一致
    // （prompts/environment.md）；值逐个钉住，好让某次改模板时这里会说话。
    for expected in [
        "- Date: Sunday 2026-07-19",
        "- OS: linux",
        "- User: devuser",
        "- Working directory: /home/user/proj",
    ] {
        assert!(
            block.lines().any(|line| line == expected),
            "{expected:?} is not its own line: {block}"
        );
    }
    // 用户单独一行，因此 `root` 无法藏在其他事实中。
    assert!(
        block.lines().any(|line| line.starts_with("- User: ")),
        "user is its own line: {block}"
    );
    // 每个 `{token}` 占位符都被替换——无一残留。
    assert!(!block.contains('{'), "no leftover placeholder: {block}");
    // 行数与模板一致：没有多出来的空行，也没有丢掉的字段。
    assert_eq!(
        block.lines().count(),
        ENVIRONMENT_TEMPLATE.trim().lines().count()
    );
}

#[test]
fn augment_with_environment_appends_the_block_after_the_base() {
    let out = augment_with_environment(
        "You are Zeroth",
        "Sunday 2026-07-19",
        "linux",
        "root",
        "/tmp/x",
    );
    assert!(out.starts_with("You are Zeroth"), "persona leads: {out}");
    let persona = out.find("You are Zeroth").unwrap();
    let cwd = out.find("/tmp/x").unwrap();
    assert!(persona < cwd, "environment follows the persona: {out}");
    assert!(
        out.contains("Sunday 2026-07-19")
            && out.contains("OS: linux")
            && out.contains("User: root"),
        "{out}"
    );
}

#[test]
fn augment_with_environment_leaves_a_blank_base_unchanged() {
    // "空 ZEROTH_SYSTEM_PROMPT → 无 system 消息" 的约定
    // (docs/architecture/context.md) 必须保持：空白基础不会获得 environment
    // 块，因此 `configure` 仍会将其丢弃为 `None`。
    assert_eq!(augment_with_environment("   ", "d", "o", "u", "c"), "   ");
    assert_eq!(augment_with_environment("", "d", "o", "u", "c"), "");
}

#[test]
fn boundary_assembly_is_persona_then_environment_and_nothing_else() {
    // 边界产生的完整组装：persona 附加
    // environment 一节——`configure` 不再额外添加
    // （工具 schema 承载能力细节），因此 Ctrl+D
    // 调试视图读到的是完整的 persona → environment。
    let base = augment_with_environment(
        "You are Zeroth",
        "Sunday 2026-07-19",
        "linux",
        "root",
        "/repo",
    );
    let backend = LlmBackend::configure(ModelConfig::fallback(), Some(base.clone()), true);
    let prompt = backend.system_prompt.as_deref().unwrap();
    assert_eq!(prompt, base, "tools add no prompt suffix");
    let persona = prompt.find("Zeroth").expect("persona present");
    let env = prompt.find("/repo").expect("environment present");
    assert!(persona < env, "order persona<env: {prompt}");
}

#[test]
fn augment_with_headless_appends_the_block_last() {
    let base = augment_with_environment("You are Zeroth", "d", "linux", "root", "/repo");
    let out = augment_with_headless(&base);
    assert!(out.starts_with(&base), "{out}");
    let block = &out[base.len()..];
    assert!(block.starts_with("\n\n## Headless run\n"), "{block}");
    // 四条约束都必须在（prompts/headless.md）：不许提问、审批一律拒绝、
    // 后台随回合结束、最后一条消息就是输出。
    for needle in [
        "Do not ask",
        "refused",
        "background",
        "last message is the output",
    ] {
        assert!(block.contains(needle), "{needle}: {block}");
    }
    // 空白基础保持空白：完全没有 system 消息。
    assert_eq!(augment_with_headless("  "), "  ");
}

#[test]
fn os_release_name_prefers_pretty_name() {
    let contents = "\
PRETTY_NAME=\"Ubuntu 24.04.4 LTS\"
NAME=\"Ubuntu\"
VERSION_ID=\"24.04\"
ID=ubuntu
";
    assert_eq!(
        os_release_name(contents).as_deref(),
        Some("Ubuntu 24.04.4 LTS")
    );
}

#[test]
fn os_release_name_falls_back_to_name_without_pretty_name() {
    // 单引号值，无 PRETTY_NAME——某些精简发行版就是这样。
    let contents = "NAME='Alpine Linux'\nVERSION_ID=3.20.0\n";
    assert_eq!(os_release_name(contents).as_deref(), Some("Alpine Linux"));
}

#[test]
fn os_release_name_is_none_when_absent_or_blank() {
    assert_eq!(os_release_name("ID=void\nVERSION_ID=rolling\n"), None);
    assert_eq!(os_release_name("PRETTY_NAME=\"\"\n"), None);
    assert_eq!(os_release_name(""), None);
}

#[test]
fn os_release_name_does_not_match_a_suffix_key() {
    // 仅仅以 NAME 结尾的键 (CPE_NAME) 不得被读作 NAME。
    let contents = "CPE_NAME=\"cpe:/o:fedoraproject:fedora:40\"\n";
    assert_eq!(os_release_name(contents), None);
}

#[test]
fn passwd_name_finds_the_account_for_a_uid() {
    let contents = "\
root:x:0:0:root:/root:/bin/bash
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin
devuser:x:1000:1000:Dev User,,,:/home/devuser:/bin/bash
";
    assert_eq!(passwd_name(contents, 0).as_deref(), Some("root"));
    assert_eq!(passwd_name(contents, 1000).as_deref(), Some("devuser"));
}

#[test]
fn passwd_name_takes_the_first_account_sharing_a_uid() {
    // BSD 在 `root` 旁提供 `toor`，二者 uid 均为 0；`getpwuid` 返回
    // 第一个，解析也如此。
    let contents = "root:*:0:0:Charlie &:/root:/bin/sh\ntoor:*:0:0:Bourne-again Superuser:/root:\n";
    assert_eq!(passwd_name(contents, 0).as_deref(), Some("root"));
}

#[test]
fn passwd_name_skips_comments_blank_lines_and_nis_compat_entries() {
    // macOS 打开该文件时先遇到注释块，而 NIS 兼容条目
    // (`+`/`-`) 不命名任何自己的本地账户。
    let contents = "\
##
# User Database
##

+devuser::1000:1000:::
nobody:*:-2:-2:Unprivileged User:/var/empty:/usr/bin/false
root:*:0:0:System Administrator:/var/root:/bin/sh
";
    assert_eq!(passwd_name(contents, 0).as_deref(), Some("root"));
    assert_eq!(passwd_name(contents, 1000), None);
}

#[test]
fn passwd_name_is_none_for_an_unknown_uid_or_a_malformed_line() {
    let contents = "root:x:0:0:root:/root:/bin/bash\nbroken:x:\n:x:1001:1001::/:\n";
    assert_eq!(passwd_name(contents, 1000), None, "no such uid");
    assert_eq!(passwd_name(contents, 1001), None, "an entry with no name");
    assert_eq!(passwd_name("", 0), None);
    // uid 字段整体匹配，绝不按前缀匹配。
    assert_eq!(passwd_name("svc:x:10000:10000::/:\n", 1000), None);
}

#[test]
fn user_label_names_uid_zero_root() {
    assert_eq!(user_label(Some(0), Some("root")), "root");
    // 无 passwd 条目也无 `$USER`（裸容器）：uid 0 仍然
    // 是 root。
    assert_eq!(user_label(Some(0), None), "root");
}

#[test]
fn user_label_marks_a_uid_zero_account_with_another_name_as_root() {
    // `toor`，或 `su` 遗留的 `$USER`——无论名字如何，
    // agent 仍必须得知它是 root。
    assert_eq!(user_label(Some(0), Some("toor")), "toor (root)");
    assert_eq!(user_label(Some(0), Some("devuser")), "devuser (root)");
}

#[test]
fn user_label_names_an_ordinary_account() {
    assert_eq!(user_label(Some(1000), Some("devuser")), "devuser");
}

#[test]
fn user_label_never_claims_root_without_uid_zero() {
    // 非特权进程中过期的 `$USER=root`：由 uid 决定，
    // 因此标签回退到它，而不是说 `root`。
    assert_eq!(user_label(Some(1000), Some("root")), "uid 1000");
}

#[test]
fn user_label_falls_back_to_the_uid_then_unknown() {
    // 没有对应账户的 `docker run --user 1000`：能说的
    // 只有 uid。
    assert_eq!(user_label(Some(1000), None), "uid 1000");
    assert_eq!(
        user_label(Some(1000), Some("  ")),
        "uid 1000",
        "blank is none"
    );
    // 非 unix 平台没有 uid：名字按原样采用。
    assert_eq!(user_label(None, Some("devuser")), "devuser");
    assert_eq!(user_label(None, None), "unknown");
}

#[test]
fn to_tool_call_specs_echoes_id_name_and_arguments() {
    let calls = vec![ToolCallRequest {
        id: "c1".into(),
        name: "bash".into(),
        arguments: r#"{"command":"ls"}"#.into(),
    }];
    let specs = to_tool_call_specs(&calls);
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].id, "c1");
    assert_eq!(specs[0].function.name, "bash");
    assert_eq!(specs[0].function.arguments, r#"{"command":"ls"}"#);
}

#[derive(Debug, Default)]
struct TestCompactHooks {
    calls: Mutex<Vec<String>>,
}

impl HookSink for TestCompactHooks {
    fn user_prompt_submit(
        &self,
        _prompt: &str,
        _cancel: &CancelToken,
    ) -> crate::hooks::PromptVerdict {
        self.calls.lock().unwrap().push("pre".into());
        crate::hooks::PromptVerdict {
            contexts: vec!["keep this instruction".into()],
            ..Default::default()
        }
    }

    fn prompt_hook_label(&self) -> &'static str {
        "PreCompact"
    }

    fn stop(
        &self,
        _active: bool,
        summary: &str,
        _cancel: &CancelToken,
    ) -> crate::hooks::StopVerdict {
        self.calls.lock().unwrap().push(format!("post: {summary}"));
        crate::hooks::StopVerdict::default()
    }
}

const INPUT_OVERFLOW_BODY: &str = r#"{"error":{"code":"context_length_exceeded","message":"The model's maximum context length was exceeded."}}"#;

fn run_compact_requests(
    answers: &[&str],
    compact: bool,
    context: Vec<ContextMessage>,
) -> (Vec<serde_json::Value>, Vec<StreamEvent>, Vec<String>) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let answers: Vec<_> = answers.iter().map(|answer| (*answer).to_owned()).collect();
    let (requests_tx, requests_rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for answer in answers {
            let (stream, _) = listener.accept().unwrap();
            let (mut stream, body) = read_request(stream);
            requests_tx
                .send(serde_json::from_slice(&body).unwrap())
                .unwrap();
            stream.write_all(answer.as_bytes()).unwrap();
        }
        // 意外的额外请求应让测试快速失败，而不是让
        // backend 等待一个不再应答的服务器。
        drop(listener);
    });
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = format!("http://127.0.0.1:{port}/v1");
    cfg.api_key = Some("not-a-real-key".into());
    let hooks = Arc::new(TestCompactHooks::default());
    let system = Some("preserve system".into());
    let backend = if compact {
        LlmBackend::for_compact(cfg, system)
    } else {
        LlmBackend::configure(cfg, system, false)
    };
    let backend = backend.with_hooks(hooks.clone()).with_max_retries(0);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    backend
        .spawn("handoff".into(), vec![], context, tx, CancelToken::new())
        .join()
        .unwrap();
    let requests = requests_rx.try_iter().collect();
    let events = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    let calls = hooks.calls.lock().unwrap().clone();
    (requests, events, calls)
}

fn response(status: &str, mime: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: {mime}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn compact_input_overflow_retries_whole_units_without_reopening_hooks() {
    let overflow = response("400 Bad Request", "application/json", INPUT_OVERFLOW_BODY);
    let answer = response(
        "200 OK",
        "text/event-stream",
        &format!(
            "data: {}\n\ndata: [DONE]\n\n",
            delta_frame("content", "summary")
        ),
    );
    let (requests, events, hooks) = run_compact_requests(
        &[&overflow, &overflow, &answer],
        true,
        vec![
            ContextMessage::new(ContextRole::User, "oldest"),
            ContextMessage::assistant_tool_calls(
                "old tool batch",
                vec![
                    ContextToolCall::new("a", "read", "{}"),
                    ContextToolCall::new("b", "read", "{}"),
                ],
            ),
            ContextMessage::tool_result("a", "a result"),
            ContextMessage::tool_result("b", "b result"),
            ContextMessage::new(ContextRole::User, "recent"),
            ContextMessage::new(ContextRole::User, "handoff"),
        ],
    );
    assert_eq!(requests.len(), 3);
    let messages = requests[0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 8);
    assert_eq!(messages[0]["content"], "preserve system");
    assert_eq!(messages[6]["content"], "handoff");
    assert!(
        messages[7]["content"]
            .as_str()
            .unwrap()
            .contains("keep this instruction")
    );
    assert_eq!(
        requests[1]["messages"],
        serde_json::json!([&messages[0..1], &messages[2..]].concat())
    );
    assert_eq!(
        requests[2]["messages"],
        serde_json::json!([&messages[0..1], &messages[5..]].concat())
    );
    assert_eq!(hooks, ["pre", "post: summary"]);
    assert!(
        matches!(events.as_slice(), [StreamEvent::HookNote { .. }, StreamEvent::Chunk(text), StreamEvent::StreamDone] if text == "summary")
    );
}

fn compact_test_context() -> Vec<ContextMessage> {
    ["oldest", "recent", "handoff"]
        .map(|text| ContextMessage::new(ContextRole::User, text))
        .to_vec()
}

#[test]
fn compact_does_not_retry_other_rejections_or_change_normal_turns() {
    let overflow = response("400 Bad Request", "application/json", INPUT_OVERFLOW_BODY);
    let invalid_model = response(
        "400 Bad Request",
        "application/json",
        r#"{"error":{"code":"model_not_found"}}"#,
    );
    for (compact, reject, expected) in [
        (false, &overflow, "context_length_exceeded"),
        (true, &invalid_model, "model_not_found"),
    ] {
        let (requests, events, hooks) =
            run_compact_requests(&[reject], compact, compact_test_context());
        assert_eq!(requests.len(), 1);
        assert_eq!(hooks, ["pre"]);
        assert!(
            matches!(events.as_slice(), [StreamEvent::HookNote { .. }, StreamEvent::Error(error)] if error.contains(expected))
        );
    }
}

#[test]
fn compact_does_not_retry_in_band_overflow_after_any_delta() {
    // Chat 的 SSE 错误解析器可能使用数字状态，正如
    // HTTP 拒绝一样。状态和响应体都不能证明它是安全的。
    let error = r#"{"error":{"code":400,"message":"prompt is too long"}}"#;
    let piece = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{}"}}]}}]}"#;
    for (i, delta) in [
        delta_frame("content", "partial"),
        delta_frame("reasoning_content", "thought"),
        piece.into(),
    ]
    .into_iter()
    .enumerate()
    {
        let answer = response(
            "200 OK",
            "text/event-stream",
            &format!("data: {delta}\n\ndata: {error}\n\n"),
        );
        let (requests, events, hooks) =
            run_compact_requests(&[&answer], true, compact_test_context());
        assert_eq!(requests.len(), 1);
        assert_eq!(hooks, ["pre"]);
        assert!(
            matches!(events.last(), Some(StreamEvent::Error(error)) if error.contains("prompt is too long"))
        );
        match i {
            0 => assert!(
                matches!(events.as_slice(), [StreamEvent::HookNote { .. }, StreamEvent::Chunk(text), StreamEvent::Error(_)] if text == "partial")
            ),
            1 => assert!(
                matches!(events.as_slice(), [StreamEvent::HookNote { .. }, StreamEvent::ThinkingStart, StreamEvent::ThinkingChunk(text), StreamEvent::Error(_)] if text == "thought")
            ),
            _ => assert!(matches!(
                events.as_slice(),
                [
                    StreamEvent::HookNote { .. },
                    StreamEvent::ToolCallDelta(_),
                    StreamEvent::Error(_)
                ]
            )),
        }
    }
}

#[test]
fn compact_retries_in_band_input_overflow_before_output() {
    let overflow = response(
        "200 OK",
        "text/event-stream",
        "data: {\"error\":{\"message\":\"prompt is too long\"}}\n\n",
    );
    let answer = response(
        "200 OK",
        "text/event-stream",
        &format!(
            "data: {}\n\ndata: [DONE]\n\n",
            delta_frame("content", "summary")
        ),
    );
    let (requests, events, hooks) =
        run_compact_requests(&[&overflow, &answer], true, compact_test_context());
    assert_eq!(requests.len(), 2);
    assert_eq!(hooks, ["pre", "post: summary"]);
    assert!(
        matches!(events.as_slice(), [StreamEvent::HookNote { .. }, StreamEvent::Chunk(text), StreamEvent::StreamDone] if text == "summary")
    );
}

// --- 回复中途连接丢失 (docs/providers/offline.md) ---------------------

/// [`sse_server`] 的一个应答：其 `data:` 帧，以及在这些帧之后
/// 连接是否被**切断**——一个永远收不到终止块的 chunked 体，
/// 即流之下连接死亡所留下的形态。
struct SseAnswer {
    frames: Vec<String>,
    cut: bool,
}

/// 一个回环 chat-completions 服务器，用 `answers[n]` 应答其第 `n` 个
/// 连接，然后关闭它。
fn sse_server(answers: Vec<SseAnswer>) -> u16 {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for answer in answers {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let (mut stream, _) = read_request(stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                      transfer-encoding: chunked\r\n\r\n",
            );
            let mut frames = answer.frames;
            if !answer.cut {
                frames.push("[DONE]".to_string());
            }
            for frame in frames {
                let data = format!("data: {frame}\n\n");
                let _ = write!(stream, "{:x}\r\n{data}\r\n", data.len());
                let _ = stream.flush();
            }
            if !answer.cut {
                let _ = stream.write_all(b"0\r\n\r\n");
            }
            let _ = stream.flush();
        }
    });
    port
}

fn read_request(stream: std::net::TcpStream) -> (std::net::TcpStream, Vec<u8>) {
    use std::io::{BufRead, BufReader, Read};
    let mut reader = BufReader::new(stream);
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    // 带着未读字节关闭的 socket 会被重置，而非正常关闭。
    let mut body = vec![0u8; length];
    let _ = reader.read_exact(&mut body);
    (reader.into_inner(), body)
}

/// 一个 chat-completions 帧，其 delta 在 `field` 下携带 `text`。
fn delta_frame(field: &str, text: &str) -> String {
    serde_json::json!({"choices": [{"index": 0, "delta": {field: text}}]}).to_string()
}

/// 一个未请求任何工具的已完成流：它显示了 `reply`，思考了
/// `thought`，并因 `reason` 结束。
fn ended_stream(
    reply: &str,
    thought: &str,
    reason: &str,
) -> zeroth_providers::openai::StreamOutcome {
    zeroth_providers::openai::StreamOutcome {
        text: zeroth_providers::thinking::ChatStreamResult {
            response: reply.to_string(),
            reasoning: thought.to_string(),
        },
        finish_reason: Some(reason.to_string()),
        ..Default::default()
    }
}

#[test]
fn a_round_stopped_at_the_output_cap_is_cut_off_rather_than_answered() {
    // 所报告的卡顿：一段长思考花光了整个输出预算，
    // 什么都没说，回合却结束得像是模型已经
    // 回答 (docs/architecture/unfinished-replies.md)。
    let RoundOutcome::CutOff { text, .. } =
        round_outcome(ended_stream("", "Weighing the options", "length"))
    else {
        panic!("a reply stopped at the cap is not the model's answer");
    };
    assert_eq!(text, "");
    // 半个回复被保留，因此续接从其后继续。
    let RoundOutcome::CutOff { text, .. } =
        round_outcome(ended_stream("The plan: first", "", "max_tokens"))
    else {
        panic!("a reply stopped at the cap is not the model's answer");
    };
    assert_eq!(text, "The plan: first");
}

#[test]
fn a_round_that_asked_for_tools_runs_them_whatever_its_stop_reason() {
    let mut outcome = ended_stream("Reading it.", "", "length");
    outcome.tool_calls = vec![ToolCallRequest {
        id: "call_1".into(),
        name: "read".into(),
        arguments: r#"{"path":"a.rs"}"#.into(),
    }];
    let RoundOutcome::ToolCalls { assistant, calls } = round_outcome(outcome) else {
        panic!("the round's finished call must run");
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(assistant.tool_calls.len(), 1);
}

#[test]
fn a_reply_a_content_filter_stopped_fails_naming_the_filter() {
    // provider 切断了模型，无论回复是否已显示一部分
    // ——再问一次也只会遇到同一个过滤器。
    for reply in ["", "Partly said"] {
        let RoundOutcome::Failed(error) = round_outcome(ended_stream(reply, "", "content_filter"))
        else {
            panic!("a filtered reply must not end the turn as an answer");
        };
        assert!(error.to_string().contains("content filter"), "{error}");
    }
}

#[test]
fn a_reply_that_filled_the_context_window_fails_pointing_at_compact() {
    // 续接也无法容纳：它需要的空间正是对话所占用的
    // 空间，只有压缩才能收回。
    let RoundOutcome::Failed(error) = round_outcome(ended_stream(
        "",
        "Weighing it",
        "model_context_window_exceeded",
    )) else {
        panic!("a reply stopped by the context window is no answer");
    };
    let error = error.to_string();
    assert!(error.contains("context window"), "{error}");
    assert!(error.contains("/compact"), "names the way out: {error}");
}

#[test]
fn a_round_the_model_ended_is_its_answer_even_an_empty_one() {
    // 空回答能否结束回合是循环的问题
    // （`agent::run_agent` 会续接它），而非线路的问题。
    for reply in ["Done.", ""] {
        let RoundOutcome::Complete { text, .. } = round_outcome(ended_stream(reply, "", "stop"))
        else {
            panic!("a stop is the model's answer");
        };
        assert_eq!(text, reply);
    }
    // 完全没有原因——从不发送原因的 shim——也算完成。
    let mut outcome = ended_stream("Hi", "", "stop");
    outcome.finish_reason = None;
    assert!(matches!(
        round_outcome(outcome),
        RoundOutcome::Complete { .. }
    ));
}

#[test]
fn a_round_the_server_stops_at_its_output_cap_comes_back_cut_off() {
    let port = sse_server(vec![SseAnswer {
        frames: vec![
            delta_frame("reasoning_content", "Weighing it"),
            serde_json::json!({
                "choices": [{"index": 0, "delta": {}, "finish_reason": "length"}]
            })
            .to_string(),
        ],
        cut: false,
    }]);
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = format!("http://127.0.0.1:{port}/v1");
    cfg.api_key = Some("not-a-real-key".into());
    let client = OpenAiClient::new(cfg);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let outcome = stream_round(
        &client,
        &[ChatMessage::user("hi")],
        &tx,
        &CancelToken::new(),
        MAX_RETRIES,
    );
    let RoundOutcome::CutOff { text, .. } = outcome else {
        panic!("a round stopped at the cap must come back cut off");
    };
    assert_eq!(text, "");
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    // 思考仍会落定：流干净地结束了。
    assert_eq!(
        events,
        vec![
            StreamEvent::ThinkingStart,
            StreamEvent::ThinkingChunk("Weighing it".into()),
            StreamEvent::ThinkingEnd,
        ]
    );
}

#[test]
fn a_round_whose_connection_drops_mid_thought_restarts_without_settling_it() {
    // 第一个应答流式发出一段思考后丢失连接；
    // 第二个流式发出整轮。失败尝试的阶段
    // 保持打开，供重试作废——关闭它会提交一个
    // `Thought for …` 单元格，随后撤回又得收回
    // (docs/providers/offline.md *A connection lost mid-reply*)。
    let port = sse_server(vec![
        SseAnswer {
            frames: vec![delta_frame("reasoning_content", "Weighing it")],
            cut: true,
        },
        SseAnswer {
            frames: vec![
                delta_frame("reasoning_content", "Weighed."),
                delta_frame("content", "The whole reply."),
                serde_json::json!({
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
                })
                .to_string(),
            ],
            cut: false,
        },
    ]);
    let mut cfg = ModelConfig::fallback();
    cfg.api_base = format!("http://127.0.0.1:{port}/v1");
    cfg.api_key = Some("not-a-real-key".into());
    let client = OpenAiClient::new(cfg);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let outcome = stream_round(
        &client,
        &[ChatMessage::user("hi")],
        &tx,
        &CancelToken::new(),
        MAX_RETRIES,
    );
    let RoundOutcome::Complete { text, .. } = outcome else {
        panic!("the restarted round did not complete");
    };
    assert_eq!(text, "The whole reply.");
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert_eq!(
        events,
        vec![
            StreamEvent::ThinkingStart,
            StreamEvent::ThinkingChunk("Weighing it".into()),
            StreamEvent::Retrying {
                attempt: 1,
                max: MAX_RETRIES
            },
            StreamEvent::ThinkingStart,
            StreamEvent::ThinkingChunk("Weighed.".into()),
            StreamEvent::ThinkingEnd,
            StreamEvent::Chunk("The whole reply.".into()),
        ]
    );
}

#[test]
fn a_call_that_leaves_a_session_promotes_the_bash_companions() {
    // The companions are deferred, so a bash call that timed out left the model
    // with only `bash` — and its next move was `bash "sleep 20"` against a
    // session it could have waited on with `bashwait`. Seeing the session marker
    // is what makes the next request offer them.
    let loaded = Mutex::new(Vec::new());
    let outcome = zeroth_tools::ToolOutcome::ok("running").with_session("bxingbsud");
    promote_session_companions(&outcome, &loaded);
    let names = loaded.lock().expect("the list").clone();
    for companion in ["bashsend", "bashwait", "bashkill", "bashlist"] {
        assert!(
            names.iter().any(|n| n == companion),
            "{companion}: {names:?}"
        );
    }
}

#[test]
fn a_backgrounded_launch_promotes_them_too() {
    let loaded = Mutex::new(Vec::new());
    let outcome = zeroth_tools::ToolOutcome::backgrounded("bxingbsud", "started");
    promote_session_companions(&outcome, &loaded);
    assert!(
        loaded
            .lock()
            .expect("the list")
            .iter()
            .any(|n| n == "bashwait"),
        "a backgrounded launch needs the same companions"
    );
}

#[test]
fn an_ordinary_call_promotes_nothing() {
    // A `read` or a finished `bash` must not quietly grow the tool set: that is
    // the whole reason the companions are deferred.
    let loaded = Mutex::new(Vec::new());
    promote_session_companions(&zeroth_tools::ToolOutcome::ok("done"), &loaded);
    assert!(loaded.lock().expect("the list").is_empty());
}

#[test]
fn promoting_twice_does_not_duplicate() {
    let loaded = Mutex::new(Vec::new());
    let outcome = zeroth_tools::ToolOutcome::ok("running").with_session("s1");
    promote_session_companions(&outcome, &loaded);
    promote_session_companions(&outcome, &loaded);
    assert_eq!(loaded.lock().expect("the list").len(), 4);
}

#[test]
fn promoted_companions_land_in_the_next_tools_array() {
    // End to end through the two pieces the loop actually uses: the deferred
    // split, then the rebuild. A session outcome promotes the four companions,
    // and the next request's tool list is core + those four — which is what
    // lets the model call bashwait instead of sleeping.
    let all = zeroth_tools::tool_specs();
    let (core, deferred) = zeroth_tools::partition_initial_specs(all);
    let initially: Vec<String> = core
        .iter()
        .filter_map(|spec| spec.pointer("/function/name")?.as_str())
        .map(str::to_owned)
        .collect();
    assert!(
        !initially.contains(&"bashwait".to_string()),
        "the companions are deferred to begin with: {initially:?}"
    );

    let loaded = Mutex::new(Vec::new());
    promote_session_companions(
        &zeroth_tools::ToolOutcome::ok("running").with_session("s1"),
        &loaded,
    );
    let loaded = loaded.into_inner().expect("the list");
    let offered: Vec<String> = core
        .iter()
        .chain(loaded.iter().filter_map(|name| {
            deferred.iter().find(|spec| {
                spec.pointer("/function/name")
                    .and_then(serde_json::Value::as_str)
                    == Some(name.as_str())
            })
        }))
        .filter_map(|spec| spec.pointer("/function/name")?.as_str())
        .map(str::to_owned)
        .collect();
    assert!(
        offered.contains(&"bashwait".to_string()),
        "the promoted companion must be offered next round: {offered:?}"
    );
}
