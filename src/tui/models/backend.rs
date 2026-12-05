//! 后端组装：把工具、子 agent、权限等共享句柄挂到一次 `session_backend` 构建上。

use super::*;

impl HookSetup {
    /// 以 `model` 作答的后端所用的 sink；当 hooks 关闭（或文件中没有可运行
    /// 内容）时为 `None`。
    fn sink(&self, model: &str) -> Option<std::sync::Arc<dyn zeroth::llm::hooks::HookSink>> {
        self.command_hooks(model).map(|hooks| {
            std::sync::Arc::new(hooks) as std::sync::Arc<dyn zeroth::llm::hooks::HookSink>
        })
    }

    /// [`sink`](Self::sink) 所包装的具体 sink——compact 回合改用它自己的
    /// `CompactHooks` 包装，边界也在它上面触发会话事件（`docs/tools/hooks.md`）——
    /// 这样两者永远不会构建出不同的 payload。
    pub(crate) fn command_hooks(&self, model: &str) -> Option<zeroth::llm::hooks::CommandHooks> {
        if !self.enabled {
            return None;
        }
        let context = zeroth::hooks::HookContext {
            session_id: self.session_id.clone(),
            // 每个 payload 都从共享 cell / gate 实时解析——
            // 这里只是两个句柄都不作答时的兜底值。
            transcript_path: None,
            cwd: self.cwd.display().to_string(),
            model: model.to_string(),
            permission_mode: None,
            agent_id: None,
            agent_type: None,
            scratchpad_dir: None,
        };
        zeroth::llm::hooks::CommandHooks::new(
            std::sync::Arc::clone(&self.file),
            context,
            self.detach_helper.clone(),
            self.cwd.clone(),
            self.handles.clone(),
        )
        .map(|hooks| {
            hooks
                .with_project_dir(self.project_dir.clone())
                .with_home(self.home.clone())
        })
    }
}

/// background-shell registry、subagent registry（启用 `agent` 工具）以及权限
/// gate。会话里的每次后端（重）构建都走这里：初始选择与每次重绑定（`/model`
/// 切换、Ctrl+T 思考模式变更、启动探测）都一视同仁——只挂上部分集合的重建会静默
/// 丢掉 `agent` 工具，并在本次会话剩余时间里不再询问权限（这正是该辅助函数修复的 bug）。
#[allow(clippy::too_many_arguments)] // 一次构建所需各项开关的扁平列表
pub(super) fn session_backend(
    cfg: ModelConfig,
    system_prompt: Option<String>,
    prompt_context: Option<String>,
    tools: bool,
    max_retries: u32,
    max_tool_calls: usize,
    registry: &BackgroundRegistry,
    agents: &AgentRegistry,
    steer: &zeroth::steer::SteerQueue,
    permissions: Option<&PermissionGate>,
    ask: Option<&zeroth::ask::AskGate>,
    tasks: &zeroth::tasks::TaskRegistry,
    web_search: Option<&std::sync::Arc<zeroth::web::walk::Search>>,
    skills: Option<&zeroth::skills::SkillRegistry>,
    subagents: &zeroth::subagents::SubagentRegistry,
    hooks: Option<&HookSetup>,
    round_budget: Option<&zeroth::llm::agent::RoundBudget>,
    wakeup: Option<&zeroth::llm::tools::WakeupSink>,
    work_dir: Option<&zeroth::workdir::WorkDir>,
    memory: bool,
) -> LlmBackend {
    // 在 `configure` 消费 config 之前捕获：hooks payload
    // 要指明即将作答的 model（docs/tools/hooks.md）。
    let model = cfg.model.clone();
    // 用 `configure` 而不是 `with_system_prompt`：工具开关现在是
    // `/settings` 的 **Tools** 旋钮（由 `ZEROTH_TOOLS` 播种），所以它
    // 通过参数传入，而不是每次构建都从环境变量重新读取
    //（`docs/state/settings.md`）。
    let mut backend = LlmBackend::configure(cfg, system_prompt, tools)
        .with_max_retries(max_retries)
        .with_max_tool_calls(max_tool_calls)
        // prompt 的运行时那一半，用于 body 替换 persona 的
        // subagent 定义（docs/agents/subagents.md）。
        .with_prompt_context(prompt_context)
        .with_background(registry.clone())
        .with_agents(agents.clone())
        // `agent` 工具的类型来源所在的 subagent 定义
        //（docs/agents/subagents.md）——共享句柄，所以每回合的重扫描
        // 无需重建即可抵达这个后端。
        .with_subagents(subagents.clone())
        // 回合中途的消息队列（docs/input/queue.md）：每次构建都排空同一个
        // 队列，所以针对被 `/model` 切换替换掉的那个回合排队的消息
        // 仍能抵达它的继任者。
        .with_steer(steer.clone())
        // 共享任务列表（docs/tools/task-tools.md）：启用四个 task
        // 工具——始终挂载；checklist 属于会话，所以每次
        // 重建都重新绑定同一个 registry。
        .with_tasks(tasks.clone());
    // web 工具（`docs/tools/web-search.md`）：搜索规则及其
    // 冷却表。为 `None` 表示配置无法加载，
    // 此时这两个工具不提供给任何人——一个只能回答
    // "not configured" 的 spec 是模型会走进去的死胡同。
    if let Some(search) = web_search {
        backend = backend.with_web(search.clone());
    }
    // 工具运行所在的目录（`/cd`，`docs/state/change-directory.md`）：
    // 共享句柄，所以一次移动无需重建即可抵达这个后端上的
    // 下一次工具调用。
    if let Some(dir) = work_dir {
        backend = backend.with_work_dir(dir.clone());
    }
    // Agent memory（docs/state/agent-memory.md）：`/settings` 的 **Memory**
    // 行提供 `remember` 工具。关闭后 memory 为只读——即用户编辑、
    // `/remember` 写入的那个文件，模型只读取它。
    backend = backend.with_memory(memory);
    // ask gate（docs/tools/ask.md）：启用 `askuserquestion` 工具——
    // 只要有人能作答就挂载（提问不是权限），
    // 除 headless 运行外处处如此（docs/cli/headless.md）。
    if let Some(ask) = ask {
        backend = backend.with_ask(ask.clone());
    }
    if let Some(wakeup) = wakeup {
        backend = backend.with_wakeup(wakeup.clone());
    }
    // headless 运行的回复预算（`--max-turns`，docs/cli/headless.md）：lead
    // 发出的每个请求都计入其中，跨越每次重建。
    if let Some(budget) = round_budget {
        backend = backend.with_round_budget(budget.clone());
    }
    // 已发现的 skills（docs/tools/skills.md）：启用 `skill` 工具，并
    // 随每次重建一起带上，这样 `/model` 切换也能保留它们。`None` 表示
    // `/settings` 的 **Skills** 行关闭；空 registry 不挂载任何东西。
    if let Some(skills) = skills {
        backend = backend.with_skills(skills.clone());
    }
    // 工具权限 gate（docs/state/permissions.md）——当
    // `ZEROTH_PERMISSIONS` 为假值时缺席，此时每个工具都无需询问即可运行。
    if let Some(gate) = permissions {
        backend = backend.with_permissions(gate.clone());
    }
    // 用户的生命周期 hooks（docs/tools/hooks.md）。在这里按每次重建构建，所以
    // payload 的 `model` 就是即将作答的那个——`/model` 切换
    // 不会在线上留下过时的名字。`None`（没有文件、其中没有可运行内容，
    // 或 `/settings` 的 **Hooks** 行关闭）会保留后端的 no-op
    // sink，且不产生任何开销。
    if let Some(sink) = hooks.and_then(|setup| setup.sink(&model)) {
        backend = backend.with_hooks(sink);
    }
    // 用户的 secrets（docs/state/secrets.md）随每个 runner 已经共享的 shell
    // registry 一起走，所以每次重建都重新挂载同一个 store，
    // 一次 `/secrets` 保存无需重建即可抵达下一次工具调用。
    if let Some(secrets) = registry.secrets() {
        backend = backend.with_secrets(secrets.clone());
    }
    backend
}
