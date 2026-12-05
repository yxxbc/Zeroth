//! 子 agent 的启动、轮次流式与结果文本。
//!
//! 这些内容原属 `backend.rs`，依赖父模块的 `LlmBackend` 私有字段与消息构造；
//! 拆到这里只改变文件组织，不改变行为。

use super::*;

/// 子 agent 运行需要从 backend 取得的一切，打包在一起，使启动闭包
/// 与聊天续接共享同一种形态。
#[derive(Clone)]
pub(super) struct SubagentConfig {
    pub(super) client: OpenAiClient,
    /// 会话自身组装好的 system prompt（persona → environment）——不含 body 的定义
    /// 保留的部分，外加 subagent 提示 (`prompts/subagent.md`)。
    pub(super) base_system_prompt: Option<String>,
    /// 仅其运行时部分，用于 body 会替换 persona 的定义
    /// (`docs/agents/subagents.md`)。
    pub(super) prompt_context: Option<String>,
    /// 本次启动用于解析 `subagent_type` 的子 agent 定义——共享句柄，
    /// 因此会话中途新增的类型可立即启动。
    pub(super) definitions: crate::subagents::SubagentRegistry,
    pub(super) vision: Option<bool>,
    pub(super) detach_helper: Option<std::path::PathBuf>,
    /// 共享的后台 shell 注册表，使子 agent 的 `bash` 也能
    /// `run_in_background`——其 shell 计入同一个 footer 计数
    /// 和 ↓ 管理器，并归属发起者 (`docs/agents/agent-tool.md`,
    /// `docs/tools/background.md`)。
    pub(super) background: Option<crate::background::BackgroundRegistry>,
    /// 共享的权限门控，使子 agent 的 `write`/`edit`/`bash` 调用同样
    /// 需要询问——提示中会指明发问的 agent
    /// (`docs/state/permissions.md`)。
    pub(super) permissions: Option<PermissionGate>,
    /// auto 模式分类器，使子 agent 的 `bash` 调用在 auto 模式下
    /// 与主轮次完全一样地接受审查 (`docs/state/permissions.md`)。
    pub(super) classifier: SafetyClassifier,
    /// web 工具的搜索状态，使子 agent 使用与主 agent 相同的
    /// 冷却表进行搜索 (`docs/tools/web-search.md` *Subagents*)。
    #[cfg(feature = "web-tools")]
    pub(super) web: Option<std::sync::Arc<zeroth_web::web::walk::Search>>,
    /// 会话的 skills，使子 agent 也能加载 (`docs/tools/skills.md`)
    /// ——side agent 从作者编写的 `SKILL.md` 中获益，正如主 agent
    /// 一样，而加载只是纯文本，因此无需自己的门控。
    pub(super) skills: Option<crate::skills::SkillRegistry>,
    /// 会话的重试预算，使子 agent 的轮次与主轮次完全一样地
    /// 重试 (`docs/state/settings.md`)。
    pub(super) max_retries: u32,
    /// 会话的工具轮次上限，使子 agent 运行在同一上限下
    /// (`0` = 无 —— `docs/state/settings.md`)。
    pub(super) max_tool_calls: usize,
    /// 会话的生命周期 hooks，在 [`spawn_subagent_run`] 内按 agent 重新打标签，
    /// 使 `PreToolUse` 载荷携带 `agent_id` /
    /// `agent_type`，hook 便能区分子 agent 的调用与主 agent 的调用
    /// (`docs/tools/hooks.md`)。
    pub(super) hooks: Arc<dyn HookSink>,
    /// 用户的 secrets，使子 agent 的工具调用与主 agent 一样地
    /// 展开并脱敏——其简报中也会列出它们
    /// (`docs/state/secrets.md`)。
    pub(super) secrets: Option<zeroth_model::secrets::SecretRegistry>,
    /// 会话的工作目录，使子 agent 的工具在会话的工作位置
    /// 运行 (`docs/state/change-directory.md`)。
    pub(super) work_dir: Option<zeroth_fs::workdir::WorkDir>,
}

impl LlmBackend {
    /// 子 agent 运行所需的打包配置 (参见 [`SubagentConfig`])。
    pub(super) fn subagent_config(&self) -> SubagentConfig {
        SubagentConfig {
            client: self.client.clone(),
            base_system_prompt: self.system_prompt.clone(),
            prompt_context: self.prompt_context.clone(),
            definitions: self.runtime.subagents.clone(),
            vision: self.vision,
            detach_helper: self
                .runtime
                .background
                .as_ref()
                .and_then(crate::background::BackgroundRegistry::detach_helper),
            background: self.runtime.background.clone(),
            permissions: self.runtime.permissions.clone(),
            classifier: self.classifier.clone(),
            #[cfg(feature = "web-tools")]
            web: self.runtime.web.clone(),
            skills: self.runtime.skills.clone(),
            max_retries: self.max_retries,
            max_tool_calls: self.max_tool_calls,
            hooks: Arc::clone(&self.runtime.hooks),
            secrets: self.runtime.secrets.clone(),
            work_dir: self.runtime.work_dir.clone(),
        }
    }
}

impl SubagentConfig {
    /// `agent_type` 解析到的定义；若磁盘上（及内置中）无任何定义声明该类型，
    /// 则为 `None`。每次运行都重新解析，而非保存在
    /// 注册表上，因此聊天续接与其启动读取同一个文件
    /// ——两者之间的编辑会生效，这正是
    /// 每轮重扫描的全部意义。
    pub(super) fn definition(&self, agent_type: &str) -> Option<crate::subagents::AgentDefinition> {
        self.definitions.find(agent_type)
    }

    /// `agent_type` 的子 agent 打开时看到的 **briefing**：列出其可加载 skills
    /// 的 `<system-reminder>` (`docs/tools/skills.md`)
    /// 以及其工具可用的 secrets (`docs/state/secrets.md`)——若两节都无可说，
    /// 则为 `None`，因为本会话没有它们，
    /// 或该类型的 `tools:` 扣留了所有会用到它们的工具。
    ///
    /// 子 agent 从全新上下文开始，因此主 agent 的 reminder 永远
    /// 到不了它那里：只有 spec 而无 roster，它就得猜一个名字，
    /// 再从错误里反读出真实的名字。工具与清单
    /// 在每个界面上都一起传递——`skills_offered` 对主 agent 强制
    /// 执行的规则——这就是为何排除 `Skill` 的定义两者都得不到。
    ///
    /// 集中在一处，因为两者回答同一个问题：**发送**它的启动
    /// (`run_agent_calls`) 与 agent 视图中**显示**它的 Ctrl+D
    /// (`ReplySource::agent_system_reminder`)。规则的
    /// 第二份副本，正是视图声称 agent 从未收到某简报的原因。
    pub(super) fn briefing_for(&self, agent_type: &str) -> Option<String> {
        let allowed = self
            .definition(agent_type)
            .map_or(crate::subagents::AgentTools::All, |def| def.tools);
        subagent_briefing(
            self.skills
                .as_ref()
                .filter(|_| allowed.allows(crate::skills::SKILL_TOOL_NAME)),
            self.secrets.as_ref().filter(|_| allowed.reaches_secrets()),
        )
    }

    /// `agent_type` 的子 agent 在其定义固定了某个模型
    /// (`model: kimi-k3`) 时使用的模型，`None` 表示继承会话的——即定义自身的
    /// `model.named()`，也正是 `spawn_subagent_run`
    /// 将 client 切换到的模型，因此 agent 视图的 footer
    /// (`ReplySource::agent_model`) 绝不会命名一个 agent 启动时
    /// 并未使用的模型 (`docs/agents/agent-context-gauge.md`)。
    pub(super) fn pinned_model(&self, agent_type: &str) -> Option<String> {
        self.definition(agent_type)
            .and_then(|def| def.model.named().map(str::to_string))
    }

    /// 发送给 `agent_type` 子 agent 的 system prompt
    /// (`crate::subagents::system_prompt_for`)。
    pub(super) fn system_prompt_for(&self, agent_type: &str) -> Option<String> {
        crate::subagents::system_prompt_for(
            self.definition(agent_type).as_ref(),
            self.base_system_prompt.as_deref(),
            self.prompt_context.as_deref(),
            SUBAGENT_SYSTEM_SUFFIX,
        )
    }
}

/// 执行一次按需的 `tool_search` 调用，为本会话后续轮次激活所有匹配的
/// 延迟工具 schema，并向模型确认（schema 本身随下一次请求发送）。
pub fn run_tool_search(
    deferred_tools: &[serde_json::Value],
    loaded_deferred: &Mutex<Vec<String>>,
    arguments: &str,
) -> zeroth_tools::ToolOutcome {
    #[derive(serde::Deserialize)]
    struct ToolSearchArgs {
        query: String,
    }
    let args: ToolSearchArgs = match zeroth_tools::parse_args(arguments) {
        Ok(args) => args,
        Err(err) => {
            return zeroth_tools::ToolOutcome::error(format!("invalid tool_search args: {err}"));
        }
    };
    let matches = zeroth_tools::search_deferred_specs(deferred_tools, &args.query);
    if matches.is_empty() {
        return zeroth_tools::ToolOutcome::ok(format!(
            "No deferred tools matched {:?}. Try query='*' to list all deferred tools.",
            args.query
        ));
    }
    let mut names: Vec<String> = Vec::with_capacity(matches.len());
    if let Ok(mut loaded) = loaded_deferred.lock() {
        for (name, _) in &matches {
            names.push(name.clone());
            if !loaded
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                loaded.push(name.clone());
            }
        }
    }
    // 完整 schema 随下一次请求的 tools 数组发送（轮次闭包
    // 会从 `loaded_deferred` 重建 client），因此在此回显它们会
    // 把同样的 token 花两遍。一句简洁的确认足矣。
    zeroth_tools::ToolOutcome::ok(format!(
        "Loaded {} deferred tool(s): {}. Their full schemas are available in the next request; call them directly.",
        names.len(),
        names.join(", "),
    ))
}

/// backend 为 `/context` 页面最后构建的子 agent 工具集，附带
/// 构建所用的类型与 allowlist (`docs/architecture/context-usage.md`)。
#[derive(Debug)]
pub(super) struct AgentToolsMemo {
    pub(super) agent_type: String,
    pub(super) allowed: crate::subagents::AgentTools,
    pub(super) tools: Arc<[ToolDefinition]>,
}

/// 子 agent 的工具集：其定义的 `allowed` 列表允许的内置工具
/// （绝不含 `agent`——不允许嵌套），当会话找到任何 skill 时
/// 再通过同一 allowlist 加上 `skill` 工具 (`docs/tools/skills.md`)。
/// 只有一个函数，因为
/// 两者回答同一个问题：**发送**它的启动
/// ([`spawn_subagent_run`]) 与**统计**它的 agent 视图 `/context` 页面
/// (`ReplySource::agent_tool_definitions`)。
pub(super) fn subagent_tool_specs(
    skills: bool,
    allowed: &crate::subagents::AgentTools,
) -> Vec<serde_json::Value> {
    let mut specs = zeroth_tools::subagent_tool_specs(allowed);
    let mut extras = Vec::new();
    if skills {
        extras.push(zeroth_tools::skill_spec());
    }
    specs.extend(zeroth_tools::allowed_specs(extras, allowed));
    specs
}

/// 子 agent 的完整 briefing——其可加载的 skills，以及其后的、
/// 其工具可用的 secrets（与主 agent 的 reminder 顺序一致，
/// `docs/state/secrets.md`）——包装为一个 `<system-reminder>`，若两者皆无可说
/// （无注册表、所有 skill 已关闭、无
/// secrets）则为 `None`。
///
/// 子 agent 从**全新**上下文开始，因此主 agent 的清单永远
/// 到不了它那里；没有这段内容，它就会带着一个 `skill` spec，
/// 而该 spec 自己的描述说可用名称列在一个
/// 并不存在的 system-reminder 中。预算采用默认值而非模型的
/// 窗口：`SubagentConfig` 不携带该值，而 roster 很小。
pub(super) fn subagent_briefing(
    skills: Option<&crate::skills::SkillRegistry>,
    secrets: Option<&zeroth_model::secrets::SecretRegistry>,
) -> Option<String> {
    let skills = skills
        .map(|skills| skills.listing(crate::skills::listing_budget(None)))
        .unwrap_or_default();
    let secrets = secrets
        .map(zeroth_model::secrets::SecretRegistry::listing)
        .unwrap_or_default();
    let rendered = zeroth_state::reminder::reminder_message(&[
        &crate::skills::skill_section(&skills),
        &zeroth_model::secrets::secret_section(&secrets),
    ]);
    (!rendered.is_empty()).then_some(rendered)
}

/// 追加到子 agent system prompt 的子 agent 提示，编写于
/// [`prompts/subagent.md`](../../prompts/subagent.md)（每个 prompt 片段
/// 都使用的可维护 markdown 接缝）。
pub(super) const SUBAGENT_SYSTEM_SUFFIX: &str = include_str!("../../../../prompts/subagent.md");

/// 前台等待循环轮询其 agents / 父级 cancel /
/// Ctrl+B 锁存的频率。
pub(super) const AGENT_WAIT_POLL: std::time::Duration = std::time::Duration::from_millis(30);

/// 后台 agent 启动时面向模型的确认——`run_in_background` 的 `agent` 调用
/// 立即返回的工具结果。它以任务**及其 id** 命名该 agent，companion
/// 会用它们回指 (`docs/agents/agent-tools.md`)，并引导模型不要轮询：
/// 完成结果会送达，等待只用于现在就需要结果的时候。
#[must_use]
pub fn agent_launch_text(id: &str, description: &str) -> String {
    format!(
        "Async agent \"{description}\" launched as {id} and working in the \
         background. You will be notified with its final response when it \
         finishes. Do not poll for it — continue with the rest of the task \
         (or end your turn) and briefly tell the user what you launched. If \
         you need its result to go on, agentoutput with `wait` blocks until \
         it finishes."
    )
}

/// 正在运行的前台 agent 组发生 **Ctrl+B 移交** 时面向模型的结果
/// ——用户在等待中途将其移到后台，因此模型
/// 不应指望响应出现在此结果中（与 bash 移交对应，
/// `docs/tools/background.md`）。
#[must_use]
pub fn agent_handoff_text(id: &str, description: &str) -> String {
    format!(
        "The user moved this agent to the background while it was running — \
         it keeps running there, so its final response will not arrive in \
         this result.\n{}",
        agent_launch_text(id, description),
    )
}

/// 已落定的前台 agent 的工具结果：其最终响应——或其无内容作答时的
/// 占位符、用户终止时的 stopped
/// 说明、其他情况下的失败说明——并以一行
/// 指明 `agentsend` 可续接该 agent 的文字收尾 (`docs/agents/agent-tools.md`)。用户的
/// 停止是最终的，因此其说明不提供任何可续接内容。用户在主 agent
/// 等待期间从会话视图发给该 agent 的消息会列在
/// 两者之间 (`agents::user_messages_note`)：主 agent 从未写过
/// 它们，而对一个它从未问过的问题的回答读起来就像答非所问。
pub(super) fn agent_result_text(
    id: &str,
    outcome: Option<Result<String, String>>,
    user_messages: &[String],
) -> (String, bool) {
    // 答案（或代替答案的内容）、对话能否
    // 继续，以及该调用的判定。
    let (answer, continues, ok) = match outcome {
        Some(Ok(text)) if text.trim().is_empty() => (
            "(Subagent completed but returned no output.)".to_string(),
            true,
            true,
        ),
        Some(Ok(text)) => (text.trim_end().to_string(), true, true),
        Some(Err(error)) if error == "stopped by the user" => (
            zeroth_model::types::AGENT_STOPPED_OUTPUT.to_string(),
            false,
            false,
        ),
        Some(Err(error)) => (format!("[agent failed: {error}]"), true, false),
        None => (
            zeroth_model::types::AGENT_STOPPED_OUTPUT.to_string(),
            false,
            false,
        ),
    };
    let mut parts = vec![answer];
    parts.extend(crate::agents::user_messages_note(user_messages));
    if continues {
        parts.push(format!(
            "[agent {id} — agentsend continues this conversation]"
        ));
    }
    (parts.join("\n\n"), ok)
}

/// 等待循环跟踪的已启动子 agent。
pub(super) struct LaunchedAgent {
    call_id: String,
    spec: AgentSpec,
}

/// 一次 `agent` 调用的启动公告：其运行所用的注册表 id、
/// 模型的请求，以及它应答的调用——provider 自身的
/// id 与模型的原文参数，组的记录会
/// 携带它们，使下一次请求按 provider 所见原样重放这次启动
/// (`docs/providers/prompt-caching.md`)。
pub(super) fn agent_spec(id: &str, call: &ToolCallRequest, args: &AgentArgs) -> AgentSpec {
    AgentSpec {
        id: id.to_string(),
        description: args.description.clone(),
        agent_type: args.agent_type().to_string(),
        prompt: args.prompt.clone(),
        background: args.background(),
        call_id: Some(call.id.clone()),
        arguments: Some(call.arguments.clone()),
    }
}

/// 运行一轮的 `agent` 工具调用 (`docs/agents/agent-tool.md`)：解析每个
/// 调用，**并发**启动每个子 agent，公告后台与
/// 前台组 (`StreamEvent::AgentBatch`)，用启动确认立即解析
/// 后台组，等待前台组
/// ——其间轮询父级 `cancel`（Esc 会终止该组）和后台
/// 注册表的 Ctrl+B 锁存（将组内其余 agent 移到后台）——并解析
/// 它 (`StreamEvent::AgentGroupDone`)。返回每个调用的 `(call id, tool
/// result)`。
pub(super) fn run_agent_calls(
    config: &SubagentConfig,
    registry: &AgentRegistry,
    background: Option<&crate::background::BackgroundRegistry>,
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    calls: &[ToolCallRequest],
) -> Vec<(String, String)> {
    let mut results: Vec<(String, String)> = Vec::new();
    let mut foreground: Vec<LaunchedAgent> = Vec::new();
    let mut launched_background: Vec<LaunchedAgent> = Vec::new();
    for call in calls {
        let args: AgentArgs = match zeroth_tools::parse_args(&call.arguments) {
            Ok(args) => args,
            Err(e) => {
                results.push((call.id.clone(), e));
                continue;
            }
        };
        // 未知的 `subagent_type` 是可恢复错误，并列出存在的类型，
        // 而不是悄悄变成一个模型从未要求的 general-purpose agent
        // (`docs/agents/subagents.md`)。
        if config.definition(args.agent_type()).is_none() {
            results.push((
                call.id.clone(),
                crate::subagents::unknown_agent_message(
                    args.agent_type(),
                    &config.definitions.names(),
                ),
            ));
            continue;
        }
        let (id, agent_cancel) =
            registry.register_agent(args.agent_type(), &args.description, &args.prompt);
        let spec = agent_spec(&id, call, &args);
        // 子 agent 对话从全新开始：（增强后的）system
        // prompt、briefing，然后是作为首条用户消息的任务。
        //
        // briefing 领在前，正如主 agent 的 `<system-reminder>` 领在
        // 其自身上下文之前 (`docs/architecture/context.md`)：它是关于会话的常驻信息，
        // 不是对任务的回答，而在它本应提示的指令*之后*才读到
        // roster，就是读得太晚了。在此组装——启动构建的唯一位置——
        // 因此聊天续接会恢复一个已携带它的消息列表，
        // 绝不会再推入第二份副本 (`docs/agents/subagents.md`)。
        let mut messages = Vec::new();
        if let Some(system) = config.system_prompt_for(args.agent_type()) {
            messages.push(ChatMessage::system(&system));
        }
        if let Some(briefing) = config.briefing_for(args.agent_type()) {
            messages.push(ChatMessage::user(&briefing));
        }
        messages.push(ChatMessage::user(&args.prompt));
        spawn_subagent_run(
            config,
            registry.clone(),
            id.clone(),
            args.agent_type().to_string(),
            messages,
            agent_cancel,
        );
        let launched = LaunchedAgent {
            call_id: call.id.clone(),
            spec,
        };
        if args.background() {
            launched_background.push(launched);
        } else {
            foreground.push(launched);
        }
    }
    // 后台组：公告并立即用启动确认解析——agents 继续在
    // 各自的线程上运行。
    if !launched_background.is_empty() {
        let _ = tx.send(StreamEvent::AgentBatch {
            background: true,
            agents: launched_background.iter().map(|l| l.spec.clone()).collect(),
        });
        let mut dones = Vec::new();
        for launched in &launched_background {
            let text = agent_launch_text(&launched.spec.id, &launched.spec.description);
            results.push((launched.call_id.clone(), text.clone()));
            dones.push(AgentCallDone {
                id: launched.spec.id.clone(),
                output: text,
                ok: true,
            });
        }
        let _ = tx.send(StreamEvent::AgentGroupDone {
            background: true,
            agents: dones,
        });
    }
    // 前台组：先公告，再等待。
    if !foreground.is_empty() {
        let _ = tx.send(StreamEvent::AgentBatch {
            background: false,
            agents: foreground.iter().map(|l| l.spec.clone()).collect(),
        });
        let mut handed_off = false;
        let mut poll = std::time::Duration::from_millis(2);
        loop {
            if foreground
                .iter()
                .all(|launched| registry.is_done(&launched.spec.id))
            {
                break;
            }
            if cancel.is_cancelled() {
                // Esc：停止组内仍在运行的 agents（上面启动的后台
                // agents 继续运行——它们是独立的）。
                for launched in &foreground {
                    let _ = registry.kill(&launched.spec.id);
                }
                break;
            }
            if background
                .is_some_and(crate::background::BackgroundRegistry::take_background_request)
            {
                // Ctrl+B：组内其余 agent 移到后台。
                handed_off = true;
                break;
            }
            std::thread::sleep(poll);
            poll = (poll * 2).min(AGENT_WAIT_POLL);
        }
        let mut dones = Vec::new();
        for launched in &foreground {
            let (text, ok) = if handed_off && !registry.is_done(&launched.spec.id) {
                (
                    agent_handoff_text(&launched.spec.id, &launched.spec.description),
                    true,
                )
            } else {
                agent_result_text(
                    &launched.spec.id,
                    registry.outcome(&launched.spec.id),
                    &registry.user_messages(&launched.spec.id),
                )
            };
            results.push((launched.call_id.clone(), text.clone()));
            dones.push(AgentCallDone {
                id: launched.spec.id.clone(),
                output: text,
                ok,
            });
        }
        let _ = tx.send(StreamEvent::AgentGroupDone {
            background: handed_off,
            agents: dones,
        });
    }
    results
}

/// 在独立线程上启动一次子 agent 运行（初始任务或聊天续接）：
/// 其 `run_agent` 循环通过转发器把带标签的事件流式送入 agent
/// 通道，其聊天输入经由注册表的待处理输入接缝到达，
/// 其结果与最终消息列表回落到注册表，供父级等待循环 /
/// 后续续接使用。参见
/// `docs/agents/agent-tool.md`。
pub(super) fn spawn_subagent_run(
    config: &SubagentConfig,
    registry: AgentRegistry,
    id: String,
    agent_type: String,
    mut messages: Vec<ChatMessage>,
    cancel: CancelToken,
) {
    let skills = config.skills.clone();
    #[cfg(feature = "web-tools")]
    let web = config.web.clone();
    let secrets = config.secrets.clone();
    // 完整保留，供最底部的 settle 窗口续接使用。
    let respawn_config = config.clone();
    // 该类型的定义 (`docs/agents/subagents.md`)：其工具 allowlist、
    // 模型和 system prompt。在此解析而非传入，因此
    // 聊天续接读取的文件与启动时相同。
    let definition = config.definition(&agent_type);
    let allowed = definition
        .as_ref()
        .map_or(crate::subagents::AgentTools::All, |def| def.tools.clone());
    let specs = subagent_tool_specs(skills.is_some(), &allowed);
    // 定义可以固定自己的模型 (`model: kimi-k3`)：provider、base 与 key
    // 相同，而会话的 thinking 模式 / vision 判定被丢弃
    // ——两者描述的是被替换的模型，而非这个。
    let client = match definition.as_ref().and_then(|def| def.model.named()) {
        Some(model) => config.client.clone().with_model(model),
        None => config.client.clone(),
    };
    let vision = definition
        .as_ref()
        .and_then(|def| def.model.named())
        .map_or(config.vision, |_| None);
    let client = client.with_tools(specs);
    let detach = config.detach_helper.clone();
    let work_dir = config.work_dir.clone();
    let background = config.background.clone();
    let permissions = config.permissions.clone();
    let classifier = config.classifier.clone();
    let max_retries = config.max_retries;
    let max_tool_calls = config.max_tool_calls;
    // 子 agent 自己的 hooks 视图：它产生的每个载荷都会标明
    // 该 agent，使 hook 能区分子 agent 的调用与主 agent 的
    // (`docs/tools/hooks.md`)。
    let hooks = config
        .hooks
        .for_subagent(&id, &agent_type)
        .unwrap_or_else(|| Arc::clone(&config.hooks));
    thread::spawn(move || {
        // 分类器针对**本** agent 本次运行的任务上下文，以启动
        // prompt（或续接它的聊天消息）为种子——在此刻读取，
        // 以防 reminder/hook 说明推入更多 user 角色消息，
        // 从而赢下最新用户文本扫描 (`docs/state/permissions.md`)。
        //
        // 上下文属于 **registry**（在 `register` 中随 id 生成），
        // 而非局部变量：该 agent 的会话视图打开时，Ctrl+D 分类器页面
        // 会从事件循环中读取它，而此处的局部变量
        // 正是该页面过去显示主 agent 日志的原因。聊天
        // 续接会找到同一句柄，并把其请求推入
        // 同样的滚动窗口——一个对话，一个上下文。回退分支
        // 覆盖已被移除的槽位，那里无论如何都不会有人读取它。
        let turn_context = registry
            .classifier_handle(&id)
            .unwrap_or_else(|| Arc::new(std::sync::Mutex::new(ClassifierContext::new())));
        if let Ok(mut log) = turn_context.lock() {
            log.push_request(&crate::classifier::latest_user_text(&messages));
        }
        // `SubagentStart` (docs/tools/hooks.md) 在此运行，在 agent **自己的**
        // 线程而非 `registry.register` 处，原因有二：
        // 父级一次启动一批 agents 时，不能逐个阻塞在每个 agent 的
        // hook 上；且 hook 返回的任何内容都是*这个*
        // agent 的上下文——所以必须在第一轮之前落地，也就是这里，
        // 并加以包装，使其读起来绝不是主 agent 在说话。该说明也会写入
        // agent 自己的 transcript，一旦其通道在下方存在：即其会话视图的
        // hooks 单元格，以及它为 Ctrl+D 读取的上下文
        // (docs/tools/hooks.md *The hook-run cell*)。
        let start_note =
            crate::hooks::subagent_start_note(hooks.as_ref(), &id, &agent_type, &cancel);
        if let Some(note) = start_note.as_ref().filter(|note| !note.text.is_empty()) {
            messages.push(ChatMessage::user(&note.text));
        }
        // 转发器为每个事件打上 agent id 标签并跟踪
        // 终止结果，而其 `RunRecorder` 保留最终回复
        // 文本（最后一段未中断的文本是 agent 的最终消息
        // ——新的工具轮次会结束它）以及 `agentoutput` 报告所依据的
        // 记录：agent 启动的每个调用，以其 `Name(args)` 单行形式，
        // 以及文本之后还有更多工作的每一段，作为进度更新
        // (docs/agents/agent-tools.md, docs/agents/agent-progress.md)。**终止**
        // 事件被暂扣：它在下方通过 `registry.settle` 发出，
        // 一旦结果被记录——立即发出，或发给等待它的 `agentoutput`，
        // 后者随后报告结果，而非重复它的通知。
        let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel::<StreamEvent>();
        let forward_registry = registry.clone();
        let forward_id = id.clone();
        let forwarder = thread::spawn(move || {
            let mut recorder =
                crate::agents::RunRecorder::new(forward_registry.clone(), forward_id.clone());
            let mut outcome: Option<Result<(), String>> = None;
            let mut terminal: Option<StreamEvent> = None;
            while let Some(event) = rx2.blocking_recv() {
                recorder.observe(&event);
                match &event {
                    StreamEvent::StreamDone => outcome = Some(Ok(())),
                    StreamEvent::Error(e) => outcome = Some(Err(e.clone())),
                    _ => {}
                }
                if matches!(event, StreamEvent::StreamDone | StreamEvent::Error(_)) {
                    terminal = Some(event);
                    continue;
                }
                forward_registry.send(AgentEvent::Stream {
                    id: forward_id.clone(),
                    event,
                });
            }
            (recorder.into_answer(), outcome, terminal)
        });
        if let Some(note) = start_note {
            let _ = tx2.send(StreamEvent::HookNote {
                label: note.label,
                text: note.text,
                report: note.report,
            });
        }
        let mut executor = RealToolExecutor::new()
            .with_vision(vision)
            .with_detach_helper(detach);
        if let Some(dir) = work_dir.clone() {
            executor = executor.with_work_dir(dir);
        }
        // 子 agent 也能获得 web 工具——研究正是 side
        // agent 存在的意义 (`docs/tools/web-search.md` *Subagents*)。
        #[cfg(feature = "web-tools")]
        if let Some(search) = web.clone() {
            executor = executor.with_web(search);
        }
        // 共享的后台注册表一并传入，使子 agent 的 `bash`
        // 能 `run_in_background`——每次启动都归属此 agent，
        // 且 Ctrl+B 锁存保持不变 (docs/agents/agent-tool.md)。
        if let Some(bg) = background.clone() {
            executor =
                executor
                    .with_background(bg)
                    .with_background_origin(crate::background::BgOrigin {
                        agent_id: id.clone(),
                        agent_type: agent_type.clone(),
                    });
        }
        let executor = executor;
        let inputs_registry = registry.clone();
        let inputs_id = id.clone();
        let mut loaded_skills = skills
            .as_ref()
            .map(|registry| {
                crate::skill_history::loaded_skills(registry, &messages, secrets.as_ref())
            })
            .unwrap_or_default();
        agent::run_agent(
            &tx2,
            &cancel,
            max_tool_calls,
            &mut messages,
            |msgs| stream_round(&client, msgs, &tx2, &cancel, max_retries),
            |call, on_output| {
                // agent companion 仅属于主 agent——此处绝不提供，
                // 幻觉出的调用会以可恢复方式拒绝，就像
                // 嵌套启动 (docs/agents/agent-tools.md)。
                if zeroth_tools::is_agent_companion(&call.name) {
                    return zeroth_tools::ToolOutcome::error(
                        "agents cannot message, wait on or stop other agents",
                    );
                }
                // 定义的 allowlist，在调用**运行**处强制执行，
                // 而不仅是在提供 specs 的地方：模型可能命名
                // 一个从未给它的工具，而一条只塑造了请求的
                // `tools:` 行，将是 executor 不会兑现的承诺
                // (`docs/agents/subagents.md`)。
                if !allowed.allows(&call.name) {
                    return zeroth_tools::ToolOutcome::error(
                        crate::subagents::withheld_tool_message(&call.name, &agent_type),
                    );
                }
                // 分类器的任务上下文，每次执行的调用一行——
                // 与主 agent 的模式一致 (`docs/state/permissions.md`)，包括
                // 占位符。
                if let Ok(mut log) = turn_context.lock() {
                    log.record_call(&call.name, &call.arguments);
                }
                // 主 agent 的 secrets 接缝，下沉一层 (docs/state/secrets.md)。
                crate::secret_exec::run_with_secrets(
                    secrets.as_ref(),
                    call,
                    on_output,
                    |call, on_output| {
                        // 子 agent 的 `skill` 调用加载与主 agent
                        // 相同的 `SKILL.md` (docs/tools/skills.md)。
                        if let Some(registry) = skills
                            .as_ref()
                            .filter(|_| crate::skills::is_skill_tool(&call.name))
                        {
                            return crate::skill::run_skill_tool(
                                registry,
                                &mut loaded_skills,
                                call,
                            );
                        }
                        executor.execute(call, &cancel, on_output)
                    },
                )
            },
            // 聊天接缝：用户排入此 agent 会话的消息
            // 在其下一个轮次边界到达——主会话队列
            // 下沉一层 (`docs/input/queue.md`, `docs/agents/agent-tool.md`)。
            || {
                inputs_registry
                    .take_pending_inputs(&inputs_id)
                    .into_iter()
                    .map(agent::PendingInput::User)
                    .collect()
            },
            // 子 agent 不能嵌套 agent（该工具不提供；
            // 幻觉出的调用会以可恢复方式拒绝）。
            |calls| {
                calls
                    .iter()
                    .map(|call| {
                        (
                            call.id.clone(),
                            "agents cannot launch further agents".to_string(),
                        )
                    })
                    .collect()
            },
            // 子 agent 的工具调用同样需要询问——提示会说明是哪个
            // agent 在发问 (docs/state/permissions.md)。事件经由 tx2 传递，因此
            // 转发器会像其他事件一样为其打上此 agent 的 id；在
            // auto 模式下，其命令交给同一个分类器。
            |call, force_ask| {
                let classify = |request: &crate::permission::PermissionRequest| {
                    // 在锁内渲染，在锁外分类——判定
                    // 是一次网络往返。
                    let context = turn_context
                        .lock()
                        .map(|log| log.render())
                        .unwrap_or_default();
                    classifier.classify(request, &context, &cancel)
                };
                let describe = |key: &str| describe_for_prompt(key, background.as_ref());
                // 调用将运行的目录——共享的 `/cd` 句柄，
                // 在调用时读取 (docs/state/change-directory.md)。
                let cwd = work_dir.as_ref().map(zeroth_fs::workdir::WorkDir::path);
                let approval = approval::approve_call_in(
                    permissions.as_ref(),
                    Some(&classify),
                    Some(&describe),
                    hooks.as_ref(),
                    force_ask,
                    &tx2,
                    &cancel,
                    Some(&agent_type),
                    call,
                    secrets.as_ref(),
                    cwd.as_deref(),
                );
                // 拒绝绝不会到达 executor——在此记录并标记。
                if matches!(approval, crate::permission::Approval::Reject { .. })
                    && let Ok(mut log) = turn_context.lock()
                {
                    log.record_denied(&call.name, &call.arguments);
                }
                approval
            },
            hooks.as_ref(),
            &|id: &str| {
                background
                    .as_ref()
                    .and_then(|registry| registry.session(id))
                    .map(|session| session.command)
            },
        );
        drop(tx2);
        let (final_text, outcome, terminal) = forwarder.join().unwrap_or_default();
        let outcome = match outcome {
            Some(Ok(())) => {
                // 保存最终回复，使聊天续接从
                // 完整往来继续。
                if !final_text.is_empty() {
                    messages.push(ChatMessage::new("assistant", &final_text));
                }
                Ok(final_text)
            }
            Some(Err(error)) => Err(error),
            // 已取消（被终止）——注册表的终止结果保持不变。
            None => Err("stopped by the user".to_string()),
        };
        // `SubagentStop` 现在在 agent 自己的循环内触发——与主 agent 的
        // `Stop` 相同的 `HookSink::stop` 接缝，由带标签的 sink 路由——
        // 因此自然完成可以被阻塞并转为续接，
        // 而被终止或出错的 agent 不触发任何东西（Claude Code 的
        // 姿态），注册表在运行结束的瞬间就落定，而非
        // 等到清理 hook 超时之后。暂扣的终止事件随结果
        // 一同发出 (docs/agents/agent-tools.md *One notice per answer*)。
        registry.settle(&id, outcome, messages, terminal);
        // settle 窗口 (`docs/input/queue.md`)：一条在此运行最后一次排空之后、
        // 但在 `finish` 落地之前排入的消息，会滞留在无人
        // 会读取的地方——槽位仍是 `busy`，所以 `spawn_agent_chat`
        // 排队而非续接，而 roster 的终止事件可能
        // 已经折叠，于是边界的对账已经过去。既然槽位
        // 已落定，就在这里运行那次续接。（反方向竞速的消息
        // 看到 `busy == false`，会自行走续接路径，因此它们之间
        // 不会有东西被搁置。）
        // 被终止的 agent 不续接任何东西——`x` 已经说了停止。
        if registry.has_pending_inputs(&id)
            && !cancel.is_cancelled()
            && let Some((messages, cancel)) = registry.begin_continuation(&id)
        {
            spawn_subagent_run(&respawn_config, registry, id, agent_type, messages, cancel);
        }
    });
}

/// 流式处理对话的一轮：一次 HTTP 请求（带既有的
/// 逐请求重试），在文本和推理到达时发出 `Chunk`/`Thinking*` 事件，
/// 并通过纯函数 [`round_outcome`] 报告 agent 循环所依据的 [`RoundOutcome`]
/// ——`Complete`（普通回答）、`CutOff`（在输出上限处停止）、
/// `ToolCalls`（模型想运行工具）、`Cancelled` 或 `Failed`。
/// 边界代码（真实 HTTP）；调用它的循环
/// 与它包装的重试另行单元测试。
pub(super) fn stream_round(
    client: &OpenAiClient,
    messages: &[ChatMessage],
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max_retries: u32,
) -> RoundOutcome {
    stream_round_with_provenance(client, messages, tx, cancel, max_retries).0
}

/// 该标志用于区分：任何输出之前的 provider 请求错误、
/// 为已完成流合成的失败、认证失败，以及
/// 文本、推理或工具增量已转发之后发生的错误。
pub(super) fn stream_round_with_provenance(
    client: &OpenAiClient,
    messages: &[ChatMessage],
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max_retries: u32,
) -> (RoundOutcome, bool) {
    let mut pre_output_provider_error = false;
    // 成功尝试的结果（文本 + 工具调用）暂存在此，以便
    // 它在重试驱动器之后仍保留，后者只报告处置结果。
    let mut captured = None;
    // 一次流式尝试：将增量作为事件流式发出，并报告结果
    // 以及是否发出了任何内容。`retry::run_attempts` 会重跑它——
    // 在 `Retrying` 公告 + 退避之后——针对未发出任何内容
    // 的可重试失败，以及在其发出内容后连接中断的情况：
    // `Retrying` 会作废失败的尝试，其消费者会撤回它
    // 流式发出的内容，因此重试绝不会重复已流出的文本 (docs/providers/offline.md)。
    let attempt = || {
        let mut emitted = false;
        // 跟踪 thinking 阶段，使一段推理恰好打开一个
        // ThinkingStart，而其后的首段响应文本以一个
        // ThinkingEnd 关闭——状态行所期望的配对。
        let mut thinking = false;
        let result = {
            let mut sent = false;
            let result = client.stream_chat_attempt(
                messages.to_vec(),
                cancel,
                |delta: Delta| {
                    if !delta.reasoning.is_empty() {
                        emitted = true;
                        if !thinking {
                            thinking = true;
                            let _ = tx.send(StreamEvent::ThinkingStart);
                        }
                        let _ = tx.send(StreamEvent::ThinkingChunk(delta.reasoning));
                    }
                    if !delta.response.is_empty() {
                        emitted = true;
                        if thinking {
                            thinking = false;
                            let _ = tx.send(StreamEvent::ThinkingEnd);
                        }
                        let _ = tx.send(StreamEvent::Chunk(delta.response));
                    }
                    if !delta.tool_calls.is_empty() {
                        // 模型正在生成工具调用：每一片段都在其调用的槽位下
                        // 发出，使状态持续跳动
                        // (docs/ui/status-indicator.md)，且 `write` 会在内容到达时
                        // 预览 (docs/ui/write-streaming.md)。若调用之前有推理爆发，
                        // 先关闭 thinking 阶段。
                        emitted = true;
                        if thinking {
                            thinking = false;
                            let _ = tx.send(StreamEvent::ThinkingEnd);
                        }
                        for piece in delta.tool_calls {
                            let _ = tx.send(StreamEvent::ToolCallDelta(piece));
                        }
                    }
                },
                &mut sent,
            );
            // `sent` 仅在请求认证后设置；成功的 HTTP
            // 流也可能从带内帧产生 LlmError::Api
            // （即便带有数字状态码），所以仅凭状态并不安全。
            pre_output_provider_error =
                sent && !emitted && matches!(&result, Err(LlmError::Api { .. }));
            result
        };
        // 在仍处于 "thinking" 时完成的流（仅有推理、无
        // 响应）仍必须关闭该阶段。失败的流则让它保持打开：
        // 错误和中断在它们落地处落定它，而
        // 随后可能的重试会作废它——在此关闭会提交一个
        // `Thought for …` 单元格，结果又被重试收回
        // (docs/providers/offline.md *A connection lost mid-reply*)。
        if thinking && result.is_ok() {
            let _ = tx.send(StreamEvent::ThinkingEnd);
        }
        match result {
            Ok(outcome) => {
                // 工具调用轮次不发出可见的回复文本，因此也将其视为
                // "已发出"——重试会重跑工具，这是我们绝不
                // 想要的（这里绝不会重复，因为 Ok 不会被重试）。
                let had_tools = !outcome.tool_calls.is_empty();
                captured = Some(outcome);
                (AttemptResult::Ok, emitted || had_tools)
            }
            Err(LlmError::Cancelled) => (AttemptResult::Cancelled, emitted),
            Err(e) => (AttemptResult::Failed(e), emitted),
        }
    };
    match retry::run_attempts(tx, cancel, max_retries, attempt, retry::sleep_cancellable) {
        AttemptResult::Ok => {
            let mut outcome = captured.unwrap_or_default();
            // 本轮真实的 usage 帧 (stream_options.include_usage)：
            // 转发它，使应用将其计数对齐到 provider 自身的
            // 统计——每轮一次报告，因此一个 agentic 回合会
            // 累积它们 (docs/providers/prompt-caching.md)。
            if let Some(usage) = outcome.usage {
                let _ = tx.send(StreamEvent::Usage(usage));
            }
            let mut reasoning = client.provider_reasoning(&mut outcome);
            let mut round = round_outcome(outcome);
            match &mut round {
                RoundOutcome::ToolCalls { assistant, .. } => {
                    assistant.provider_reasoning = reasoning.take();
                }
                RoundOutcome::Complete {
                    provider_reasoning, ..
                }
                | RoundOutcome::CutOff {
                    provider_reasoning, ..
                } => *provider_reasoning = reasoning.take(),
                RoundOutcome::Cancelled | RoundOutcome::Failed(_) | RoundOutcome::Limit(_) => {}
            }
            (round, false)
        }
        AttemptResult::Cancelled => (RoundOutcome::Cancelled, false),
        AttemptResult::Failed(e) => (RoundOutcome::Failed(e), pre_output_provider_error),
    }
}

/// 当回复被内容过滤器停止时结束一个回合的说明——provider
/// 省略了其余部分，再问一次也只会遇到同一个过滤器。
pub(super) const CONTENT_FILTER_NOTICE: &str = "the provider's content filter stopped the reply";

/// 当回复填满模型上下文窗口时结束一个回合的说明——
/// 续接也无法容纳，而压缩才能腾出空间。
pub(super) const CONTEXT_WINDOW_NOTICE: &str = "the reply filled the model's context window before it \
     finished — run /compact to make room, then send a message to go on";

/// 已完成的流对 agent 循环意味着什么
/// (`docs/architecture/unfinished-replies.md`)：请求了工具的轮次会运行它们，
/// 无论其停止原因是什么；被上下文窗口或内容
/// 过滤器停止的轮次会失败，并说明是哪一种，因为两者都无法续接；在
/// 输出上限处停止的轮次是 [`RoundOutcome::CutOff`]，循环会续接它；
/// 其他任何情况都是模型的回答。*空*回答能否结束
/// 回合，是循环的问题，而非线路的问题。
pub(super) fn round_outcome(outcome: zeroth_providers::openai::StreamOutcome) -> RoundOutcome {
    use zeroth_providers::openai::StopReason;
    if !outcome.tool_calls.is_empty() {
        let assistant = ChatMessage::assistant_tool_calls(
            outcome.text.response,
            to_tool_call_specs(&outcome.tool_calls),
        );
        return RoundOutcome::ToolCalls {
            assistant,
            calls: outcome.tool_calls,
        };
    }
    let failed = |notice: &str| {
        // 带内错误，像拒绝一样：200 的流没有状态码可指明。
        RoundOutcome::Failed(LlmError::Api {
            status: 0,
            body: notice.to_string(),
        })
    };
    match outcome.stop_reason() {
        StopReason::ContextWindow => failed(CONTEXT_WINDOW_NOTICE),
        StopReason::ContentFilter => failed(CONTENT_FILTER_NOTICE),
        StopReason::OutputCap => RoundOutcome::CutOff {
            text: outcome.text.response,
            provider_reasoning: None,
        },
        StopReason::Finished => RoundOutcome::Complete {
            text: outcome.text.response,
            provider_reasoning: None,
        },
    }
}

/// 将模型请求的工具调用回显为 assistant 消息的
/// `tool_calls` 数组，使 provider 能将每个 `role:"tool"` 结果配对到
/// 其调用。
pub(super) fn to_tool_call_specs(calls: &[ToolCallRequest]) -> Vec<ToolCallSpec> {
    calls
        .iter()
        .map(|c| ToolCallSpec::function(&c.id, &c.name, &c.arguments))
        .collect()
}

/// approve 接缝的描述查找 ([`approval::DescribeTool`])：会话
/// id → 该会话运行的命令 (`docs/tools/interactive-shell.md`)。
pub(super) fn describe_for_prompt(
    key: &str,
    background: Option<&crate::background::BackgroundRegistry>,
) -> Option<String> {
    background
        .and_then(|registry| registry.session(key))
        .map(|session| session.command)
}
