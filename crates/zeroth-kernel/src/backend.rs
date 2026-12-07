//! [`ReplySource`] 桥接层：把 [`OpenAiClient`] 的拆分增量转换为应用的
//! [`StreamEvent`] 协议，使真实模型可以直接替换 `DummyAi`。
//!
//! 属于边界代码（它会启动流式线程），但消息组装被抽到纯函数
//! [`build_messages`] 中以便单元测试。见 `docs/providers/llm.md`。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use tokio::sync::mpsc::UnboundedSender;

use crate::agent::{self, RoundOutcome};
use crate::agents::{AgentEvent, AgentRegistry};
use crate::approval;
use crate::ask::AskGate;
use crate::classifier::{ClassifierContext, SafetyClassifier};
use crate::context::ContextMessage;
use crate::context_usage::ToolDefinition;
use crate::exec::{RealToolExecutor, ToolExecutor};
use crate::hooks::{HookSink, NoHooks};
use crate::permission::PermissionGate;
use crate::stream::{
    AgentCallDone, AgentChatDelivery, AgentSpec, CancelToken, ReplySource, StreamEvent,
};
use zeroth_model::types::AttachmentUrl;
use zeroth_providers::config::ModelConfig;
use zeroth_providers::openai::{Delta, OpenAiClient};
use zeroth_providers::retry::{self, AttemptResult, MAX_RETRIES};
use zeroth_providers::wire::{ChatMessage, ContentPart, LlmError, ToolCallSpec};
use zeroth_state::steer::SteerQueue;
use zeroth_tools::{self, AgentArgs, ToolCallRequest};

mod agents;
use agents::*;
pub use agents::{agent_handoff_text, agent_launch_text, run_tool_search};

/// 真实后端的默认系统提示词 —— "Zeroth" agent 身份，撰写于
/// [`prompts/zeroth.md`](../../prompts/zeroth.md)，并通过 `include_str!`
/// 编译进来，使措辞保存在可维护的 markdown 文件中（放入新的
/// `prompts/*.md` 并让此常量指向它即可换人格）。保持简短以节省 token。
/// 边界层在启动时把运行时**环境上下文**（date/os/user/cwd）折叠到此
/// 之上，使 agent 具备上下文感知 —— 见 [`augment_with_environment`] 和
/// `docs/architecture/environment.md`。用 `ZEROTH_SYSTEM_PROMPT` 覆盖人格。
pub const DEFAULT_SYSTEM_PROMPT: &str = include_str!("../../../prompts/zeroth.md");

/// 一个真实的 OpenAI 兼容后端。持有流式客户端（启用工具时携带工具定义）、
/// 它应答时使用的模型 id（用于会话页脚）、是否启用工具，以及可选的系统
/// 提示词。
/// 附加到 [`LlmBackend`] 的共享运行时能力和注册表，用于工具执行、权限、
/// subagent、skills、hooks 和 secrets。
#[derive(Debug, Clone)]
struct ToolRuntimeContext {
    background: Option<crate::background::BackgroundRegistry>,
    agents: Option<AgentRegistry>,
    subagents: crate::subagents::SubagentRegistry,
    permissions: Option<PermissionGate>,
    ask: Option<AskGate>,
    tasks: Option<zeroth_state::tasks::TaskRegistry>,
    skills: Option<crate::skills::SkillRegistry>,
    #[cfg(feature = "web-tools")]
    web: Option<std::sync::Arc<zeroth_web::web::walk::Search>>,
    hooks: Arc<dyn HookSink>,
    secrets: Option<zeroth_model::secrets::SecretRegistry>,
    wakeup: Option<zeroth_tools::WakeupSink>,
    /// 会话的工作目录（`/cd`，`docs/state/change-directory.md`）：附加到
    /// 此后端构建的每个执行器，使目录移动无需重建即可到达下一次工具调用。
    work_dir: Option<zeroth_fs::workdir::WorkDir>,
    /// 提供 `remember` 工具（`docs/state/agent-memory.md`）：即 `/settings`
    /// 的 **Project memory** 行，默认开启。关闭时记忆变成只读文件，
    /// 由用户编辑或 `/remember` 追加。
    memory: bool,
}

impl Default for ToolRuntimeContext {
    fn default() -> Self {
        Self {
            background: None,
            agents: None,
            subagents: crate::subagents::SubagentRegistry::new(crate::subagent::builtin_agents()),
            permissions: None,
            ask: None,
            tasks: None,
            skills: None,
            #[cfg(feature = "web-tools")]
            web: None,
            hooks: Arc::new(NoHooks),
            secrets: None,
            wakeup: None,
            work_dir: None,
            memory: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LlmBackend {
    client: OpenAiClient,
    /// 上一次请求的精确前缀，仅当下一回合重建的上下文在语义上完全一致时
    /// 才复用。后端重建时随模型/工具配置一起重置。
    wire_history: Arc<Mutex<crate::wire_history::WireHistory>>,
    model: String,
    system_prompt: Option<String>,
    tools_enabled: bool,
    compact: bool,
    /// 客户端的 `tools` 数组，按 `/context` 页面的计数方式 —— 每个工具的
    /// wire 名称及按原样发送的 schema（`docs/architecture/context-usage.md`）。
    /// 与数组本身一起在设置它的两处重建，使二者不会漂移；按句柄共享，
    /// 因此页面的每次迭代拉取只需一次指针复制。
    tool_definitions: Arc<[ToolDefinition]>,
    core_tools: Arc<Vec<serde_json::Value>>,
    deferred_tools: Arc<Vec<serde_json::Value>>,
    loaded_deferred: Arc<Mutex<Vec<String>>>,
    /// `agent_tool_definitions` 上次构建的 subagent 工具集，与其构建所依据的
    /// 类型和允许列表一同保留 —— 重新扫描会原地重写这一种输入。skills 判定
    /// 是后端构建时既定的，且当它变化时边界层会重建后端，因此无需作为键。
    /// 随客户端自身的工具集一起重置。
    agent_tools: Arc<Mutex<Option<AgentToolsMemo>>>,
    /// 附加的工具执行注册表、门控、hooks 和 secrets。
    runtime: ToolRuntimeContext,
    /// 模型的图像输入支持（[`ModelConfig::vision`]）：同时门控消息组装
    /// （在已知非视觉模型上附件降级为 `[image omitted: …]` 提示）和
    /// `read` 工具的图像分支（`docs/tools/tools.md`）。
    vision: Option<bool>,
    /// 仅 [`system_prompt`](Self::system_prompt) 的运行时那一半 —— 环境块，
    /// 不含人格（`docs/agents/subagents.md`）。分开保留，使主体**替换**
    /// 人格的 agent 定义仍能携带关于本次会话的事实：日期、操作系统、
    /// 用户和 cwd。当边界层未组合任何上下文时为 `None`（测试、嵌入器）。
    prompt_context: Option<String>,
    /// 绑定到此后端 provider 的 auto 模式分类器
    /// （`docs/state/permissions.md`）：在
    /// [`crate::permission::PermissionMode::Auto`] 下由审批接缝为 `bash`
    /// 调用咨询 —— 在其他所有模式下闲置，无门控时也无意义。
    classifier: SafetyClassifier,
    /// 分类器的**实时任务上下文**（`docs/state/permissions.md`），共享以便
    /// 能比一个回合存活更久并被读取：[`spawn`] 把每条新用户消息压入其滚动
    /// 窗口，工具闭包追加动作，而 [`classifier_context`] 为 Ctrl+D 视图的
    /// 分类器页面读出它。它随会话存活而非每次 spawn 重置，因为这两半都是
    /// 对*对话*的窗口 —— 也因为日志是用户其他方式无法看到的裁决组成部分。
    ///
    /// [`spawn`]: ReplySource::spawn
    /// [`classifier_context`]: ReplySource::classifier_context
    turn_context: Arc<Mutex<ClassifierContext>>,
    /// 失败请求在错误浮现之前重试多少次 —— 除非 `/settings` 的
    /// **Error retry** 旋钮另有指定，否则为 [`retry::MAX_RETRIES`]
    /// （[`with_max_retries`](LlmBackend::with_max_retries)）。它作用于
    /// 每一轮，主回合和 subagent 的都一样。见 `docs/state/settings.md`。
    max_retries: u32,
    /// 一个回合在放弃前最多可运行多少轮工具调用 —— 除非 `/settings` 的
    /// **Max tool calls** 旋钮另有指定，否则为
    /// [`agent::MAX_TOOL_ITERATIONS`]，且 **`0` 表示不限制**（应用自身的
    /// 默认值）。见 `docs/state/settings.md`。
    max_tool_calls: usize,
    /// 本次运行的模型回复预算 —— `--max-turns`，无头运行所用
    /// （`docs/cli/headless.md`）。其他所有后端上为 `None`：TUI 从不计数，
    /// subagent 和压缩也不计。
    round_budget: Option<agent::RoundBudget>,
    /// 会话的**回合中途消息队列**（`docs/input/queue.md`）：用户在本回合
    /// 已运行时输入的内容。每个回合边界都会排空，使消息在它被提交进入的
    /// 回合内送达模型，而无需等待下一回合。默认空而非 `Option`，因为
    /// “无人排队”是常态，且每回合只需一次无竞争的锁；边界层每次重建都
    /// 附加它自己的队列，使 `/model` 切换时循环所推入的仍是同一个队列。
    /// subagent 改为使用注册表的按 agent 队列（同类型，低一层），而一次性的
    /// `/compact` 后端保持为空 —— 它的回合只有一轮，无可干预。
    steer: SteerQueue,
}

impl LlmBackend {
    /// 从已解析的 [`ModelConfig`] 构建后端，使用默认系统提示词。
    #[must_use]
    pub fn new(cfg: ModelConfig) -> Self {
        Self::with_system_prompt(cfg, Some(DEFAULT_SYSTEM_PROMPT.to_string()))
    }

    /// 用显式系统提示词构建后端（`None` 表示不发送系统消息）。边界层通过
    /// 这里传入 `ZEROTH_SYSTEM_PROMPT`。除非 `ZEROTH_TOOLS` 为假值，否则
    /// 启用工具（见 `docs/tools/tools.md`）。
    #[must_use]
    pub fn with_system_prompt(cfg: ModelConfig, system_prompt: Option<String>) -> Self {
        Self::configure(cfg, system_prompt, tools_enabled_from_env())
    }

    /// 用显式的工具开关构建后端（测试用的接缝；应用走
    /// [`with_system_prompt`]，从环境变量读取）。
    ///
    /// [`with_system_prompt`]: LlmBackend::with_system_prompt
    #[must_use]
    pub fn configure(cfg: ModelConfig, system_prompt: Option<String>, tools_enabled: bool) -> Self {
        let model = cfg.model.clone();
        let vision = cfg.vision;
        let classifier = SafetyClassifier::new(&cfg);
        let mut client = OpenAiClient::new(cfg);
        // 去除空白，使提示词文件末尾的换行（或仅含空白的覆盖值）被归一
        // 掉；此时为空的提示词不发送系统消息。
        let system_prompt = system_prompt
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mut tool_definitions = Arc::default();
        let mut core_tools = Arc::new(Vec::new());
        let mut deferred_tools = Arc::new(Vec::new());
        let loaded_deferred = Arc::new(Mutex::new(Vec::new()));
        if tools_enabled {
            let all_specs = zeroth_tools::tool_specs();
            tool_definitions = ToolDefinition::from_specs(&all_specs);
            let (initial, deferred) = zeroth_tools::partition_initial_specs(all_specs);
            core_tools = Arc::new(initial.clone());
            deferred_tools = Arc::new(deferred);
            client = client.with_tools(initial);
        }
        Self {
            client,
            wire_history: Arc::new(Mutex::new(crate::wire_history::WireHistory::default())),
            model,
            system_prompt,
            tools_enabled,
            compact: false,
            tool_definitions,
            core_tools,
            deferred_tools,
            loaded_deferred,
            agent_tools: Arc::default(),
            vision,
            prompt_context: None,
            runtime: ToolRuntimeContext::default(),
            classifier,
            turn_context: Arc::new(Mutex::new(ClassifierContext::new())),
            max_retries: MAX_RETRIES,
            max_tool_calls: agent::MAX_TOOL_ITERATIONS,
            round_budget: None,
            steer: SteerQueue::new(),
        }
    }

    /// 构建一次性的、无工具的摘要器，带输入溢出恢复。调用方把交接内容作为
    /// 最后一条上下文消息追加；开启时的 hooks 可在其后添加记录。二者都
    /// 不会被裁剪。
    #[must_use]
    pub fn for_compact(cfg: ModelConfig, system_prompt: Option<String>) -> Self {
        let mut backend = Self::configure(cfg, system_prompt, false);
        backend.compact = true;
        backend
    }

    /// 附加共享的后台 shell 注册表，使执行器能启动并接管后台任务
    /// （`docs/tools/background.md`）。边界层在每个它构建的后端上调用此方法；
    /// 测试和离线工具跳过它。
    #[must_use]
    pub fn with_background(mut self, registry: crate::background::BackgroundRegistry) -> Self {
        self.runtime.background = Some(registry);
        self
    }

    /// 附加共享的 subagent 注册表，**启用 `agent` 工具**
    /// （`docs/agents/agent-tool.md`）：客户端的工具集获得 `agent` 规格
    /// （工具必须已启用 —— 关闭工具的后端保持无 agent）。边界层在每个它构建
    /// 的主后端上调用此方法；一次性的 `/compact` 后端和 subagent 自身从不调用。
    #[must_use]
    pub fn with_agents(mut self, registry: AgentRegistry) -> Self {
        if self.tools_enabled {
            self.runtime.agents = Some(registry);
            self.sync_tool_specs();
        }
        self
    }

    /// 附加系统提示词的运行时那一半 —— 仅环境块
    /// （`docs/agents/subagents.md`）。只有定义**覆盖**人格的 subagent 会读取
    /// 它；主提示词已包含它。
    #[must_use]
    pub fn with_prompt_context(mut self, context: Option<String>) -> Self {
        self.prompt_context = context
            .map(|context| context.trim().to_string())
            .filter(|context| !context.is_empty());
        self
    }

    /// 附加 subagent **定义** —— `agents/*.md` 类型
    /// （`docs/agents/subagents.md`）。与 [`with_agents`](Self::with_agents)
    /// 不同，它自身不启用任何东西：它是启动时解析 `subagent_type` 所依据的
    /// 名册，句柄是共享的，因此循环每回合的重新扫描无需它也能到达每次后端重建。
    #[must_use]
    pub fn with_subagents(mut self, registry: crate::subagents::SubagentRegistry) -> Self {
        self.runtime.subagents = registry;
        self
    }

    /// 附加共享的工具权限门控，使每个 `write`/`edit`/`bash` 调用 —— 此后端的
    /// 及其 subagent 的 —— 先询问用户（`docs/state/permissions.md`）。除非
    /// `ZEROTH_PERMISSIONS` 为假值，边界层会在它构建的后端上调用此方法。
    #[must_use]
    pub fn with_permissions(mut self, gate: PermissionGate) -> Self {
        self.runtime.permissions = Some(gate);
        self
    }

    /// 附加用户的 secrets（`docs/state/secrets.md`）：工具调用运行时其占位符
    /// 会被展开，输出会被脱敏。边界层把共享注册表附加到它构建的每个后端；
    /// 没有它时占位符就是普通文本。
    #[must_use]
    pub fn with_secrets(mut self, secrets: zeroth_model::secrets::SecretRegistry) -> Self {
        self.runtime.secrets = Some(secrets);
        self
    }

    /// 附加用户的生命周期 hooks（`docs/tools/hooks.md`）。当 `hooks.json`
    /// 解析成功且其中有可运行内容时，边界层在它构建的每个后端上调用此方法；
    /// 没有它时后端保留 [`NoHooks`]，行为与该功能之前完全一致。
    #[must_use]
    pub fn with_hooks(mut self, hooks: Arc<dyn HookSink>) -> Self {
        self.runtime.hooks = hooks;
        self
    }

    /// 附加共享的 ask 门控，**启用 `askuserquestion` 工具**
    /// （`docs/tools/ask.md`）：客户端的工具集获得 ask 规格（工具必须已启用
    /// —— 关闭工具的后端无法询问）。边界层在每个它构建的主后端上调用此方法；
    /// 一次性的 `/compact` 后端和 subagent 自身从不调用。
    #[must_use]
    pub fn with_ask(mut self, gate: AskGate) -> Self {
        if self.tools_enabled {
            self.runtime.ask = Some(gate);
            self.sync_tool_specs();
        }
        self
    }

    /// 附加唤醒接收器，为 `/loop` 和 `/goal` 调度启用 `schedule_wakeup` 工具。
    #[must_use]
    pub fn with_wakeup(mut self, sink: zeroth_tools::WakeupSink) -> Self {
        if self.tools_enabled {
            self.runtime.wakeup = Some(sink);
            self.sync_tool_specs();
        }
        self
    }

    /// 附加共享的任务列表，**启用任务工具**
    /// （`docs/tools/task-tools.md`）：客户端的工具集获得四个任务规格
    /// （工具必须已启用）。边界层在每个它构建的主后端上调用此方法；
    /// 一次性的 `/compact` 后端和 subagent 自身从不调用。
    #[must_use]
    pub fn with_tasks(mut self, registry: zeroth_state::tasks::TaskRegistry) -> Self {
        if self.tools_enabled {
            self.runtime.tasks = Some(registry);
            self.sync_tool_specs();
        }
        self
    }

    /// 附加会话的回合中途消息队列（`docs/input/queue.md`）：用户在回合运行
    /// 期间提交的内容会在下一个回合边界折叠进**该回合的**上下文。与工具附加
    /// 不同，这不启用任何规格，因此不受 `tools_enabled` 门控 —— 无工具的后端
    /// 仍会运行回合，向它排队的消息仍属于它。边界层每次重建都重新附加同一个
    /// 共享队列。
    #[must_use]
    pub fn with_steer(mut self, queue: SteerQueue) -> Self {
        self.steer = queue;
        self
    }

    /// 附加已发现的 skills，**启用 `skill` 工具**
    /// （`docs/tools/skills.md`）：客户端的工具集获得 skill 规格（工具必须已
    /// 启用）。**未启用任何内容**的注册表不会附加任何东西 —— 提供一个只能
    /// 永远回答 "unknown skill" 的工具会把模型的注意力浪费在死路上。这里故意
    /// 用 `has_enabled` 而非 `!is_empty`：在 `/skills` 中关闭所有 skill 必须
    /// 与未安装任何 skill 时一样收回该工具。
    #[must_use]
    pub fn with_skills(mut self, registry: crate::skills::SkillRegistry) -> Self {
        if self.tools_enabled && registry.has_enabled() {
            self.runtime.skills = Some(registry);
            self.sync_tool_specs();
        }
        self
    }

    /// 附加搜索规则，**启用 `web_search` 和 `web_fetch`**
    /// （`docs/tools/web-search.md`）。仅当工具已启用且规则至少指定一个来源时
    /// 附加 —— 没有来源就无可查询。
    #[cfg(feature = "web-tools")]
    #[must_use]
    pub fn with_web(mut self, search: std::sync::Arc<zeroth_web::web::walk::Search>) -> Self {
        if self.tools_enabled && !search.rules().order.is_empty() {
            self.runtime.web = Some(search);
            self.sync_tool_specs();
        }
        self
    }

    /// 提供 `remember` 工具（`docs/state/agent-memory.md`）：`/settings` 的
    /// **Project memory** 行开启（默认）时即开启，使模型能把持久事实写入项目文件，
    /// 之后它每回合读取该文件。关闭时记忆为只读 —— 即用户编辑、`/remember`
    /// 追加的文件。
    #[must_use]
    pub fn with_memory(mut self, memory: bool) -> Self {
        if self.tools_enabled {
            self.runtime.memory = memory;
            self.sync_tool_specs();
        }
        self
    }

    /// 附加会话的工作目录（`/cd`，`docs/state/change-directory.md`）：此后端
    /// 构建的每个执行器都在其中运行命令并解析相对路径，每次调用都读取共享
    /// 句柄，因此移动目录无需重建。auto 模式分类器读取同一句柄，因此其下一次
    /// 裁决也会指向移动后的目录。
    #[must_use]
    pub fn with_work_dir(mut self, dir: zeroth_fs::workdir::WorkDir) -> Self {
        self.classifier = self.classifier.clone().with_work_dir(dir.clone());
        self.runtime.work_dir = Some(dir);
        self
    }

    /// 根据已附加的内容重建客户端的工具集 —— 有 subagent 注册表时加
    /// `agent` 规格，有 ask 门控时加 ask 规格，有任务注册表时加任务规格 ——
    /// 使 [`with_agents`](Self::with_agents)/[`with_ask`](Self::with_ask)/
    /// [`with_tasks`](Self::with_tasks) 可按任意顺序组合。
    fn sync_tool_specs(&mut self) {
        let mut specs = if self.runtime.agents.is_some() {
            zeroth_tools::tool_specs_with_agents()
        } else {
            zeroth_tools::tool_specs()
        };
        if self.runtime.ask.is_some() {
            specs.push(zeroth_tools::ask_spec());
        }
        if self.runtime.tasks.is_some() {
            specs.extend(zeroth_tools::task_specs());
        }
        if self.runtime.skills.is_some() {
            specs.push(zeroth_tools::skill_spec());
        }
        if self.runtime.memory {
            specs.push(zeroth_tools::remember_spec());
        }
        #[cfg(feature = "web-tools")]
        if self.runtime.web.is_some() {
            specs.extend(zeroth_tools::web_specs());
        }
        if self.runtime.wakeup.is_some() {
            specs.push(zeroth_tools::schedule_wakeup_spec());
        }
        if !self.tools_enabled {
            self.tool_definitions = Arc::default();
            self.core_tools = Arc::new(Vec::new());
            self.deferred_tools = Arc::new(Vec::new());
            self.loaded_deferred = Arc::new(Mutex::new(Vec::new()));
            self.agent_tools = Arc::default();
            self.wire_history = Arc::new(Mutex::new(crate::wire_history::WireHistory::default()));
            return;
        }
        self.tool_definitions = ToolDefinition::from_specs(&specs);
        let (initial, deferred) = zeroth_tools::partition_initial_specs(specs);
        self.core_tools = Arc::new(initial.clone());
        self.deferred_tools = Arc::new(deferred);
        self.loaded_deferred = Arc::new(Mutex::new(Vec::new()));
        self.agent_tools = Arc::default();
        self.client = self.client.clone().with_tools(initial);
        self.wire_history = Arc::new(Mutex::new(crate::wire_history::WireHistory::default()));
    }

    /// 设置失败请求在错误浮现之前重试多少次 —— `/settings` 的
    /// **Error retry** 旋钮（`docs/state/settings.md`）。`0` 表示从不重试。
    /// 默认为 [`retry::MAX_RETRIES`]。
    #[must_use]
    pub const fn with_max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// 设置一个回合最多可运行多少轮工具调用 —— `/settings` 的
    /// **Max tool calls** 旋钮（`docs/state/settings.md`）。**`0` 表示不限制**；
    /// 默认为 [`agent::MAX_TOOL_ITERATIONS`]。
    #[must_use]
    pub const fn with_max_tool_calls(mut self, max_tool_calls: usize) -> Self {
        self.max_tool_calls = max_tool_calls;
        self
    }

    /// 把此后端各回合发送的每个请求都计入 `budget` ——
    /// `--max-turns`（`docs/cli/headless.md`）。预算拒绝的请求绝不会被发送：
    /// 其回合以预算的消息结束。clone 时共享，因此重新附加它的重建会继续计数。
    #[must_use]
    pub fn with_round_budget(mut self, budget: agent::RoundBudget) -> Self {
        self.round_budget = Some(budget);
        self
    }

    /// [`with_round_budget`](Self::with_round_budget) 附加的预算。
    #[must_use]
    pub const fn round_budget(&self) -> Option<&agent::RoundBudget> {
        self.round_budget.as_ref()
    }

    /// 是否向模型提供 `bash`/`read`/`write`/`edit` 工具。
    #[must_use]
    pub fn tools_enabled(&self) -> bool {
        self.tools_enabled
    }

    /// 此后端每个回合携带的工具轮次上限（`0` = 无）。
    #[must_use]
    pub const fn max_tool_calls(&self) -> usize {
        self.max_tool_calls
    }

    /// 此后端各回合每一轮携带的重试预算。
    #[must_use]
    pub const fn max_retries(&self) -> u32 {
        self.max_retries
    }
}

/// `bash`/`read`/`write`/`edit` 工具是否启用？默认开启；由假值的
/// `ZEROTH_TOOLS`（`0`/`false`/`no`/`off`）禁用。见 `docs/tools/tools.md`。
fn tools_enabled_from_env() -> bool {
    match std::env::var("ZEROTH_TOOLS") {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        ),
        Err(_) => true,
    }
}

/// 追加到系统提示词的环境上下文模板，用于 agent 的运行时感知 —— 撰写于
/// [`prompts/environment.md`](../../prompts/environment.md)（简洁，采用人格
/// 自身的风格），含 `{date}`/`{os}`/`{user}`/`{cwd}` 占位符，由
/// [`render_environment`] 填充。见 `docs/architecture/environment.md`。
const ENVIRONMENT_TEMPLATE: &str = include_str!("../../../prompts/environment.md");

/// 用会话的 `date`、`os`、`user`（其运行账户的 [`user_label`]）和 `cwd`
/// 填充环境模板。纯函数：边界层（`tui::host`）收集这些值（与
/// `App::set_clock` 相同的时钟注入模式），使库不进行时间、CWD 和
/// uid 读取。
///
#[must_use]
pub fn render_environment(date: &str, os: &str, user: &str, cwd: &str) -> String {
    ENVIRONMENT_TEMPLATE
        .trim()
        .replace("{date}", date)
        .replace("{os}", os)
        .replace("{user}", user)
        .replace("{cwd}", cwd)
}

/// 把环境上下文追加到基础系统提示词，使 agent 知道其 date/os/user/cwd
/// （`docs/architecture/environment.md`）。空白基础提示词原样返回，以保持
/// “空 `ZEROTH_SYSTEM_PROMPT` → 无系统消息”的约定
/// （`docs/architecture/context.md`）；不追加任何其他内容 —— 最终提示词为
/// 人格 → 环境（工具 schema 自带其细节）。
#[must_use]
pub fn augment_with_environment(base: &str, date: &str, os: &str, user: &str, cwd: &str) -> String {
    if base.trim().is_empty() {
        return base.to_string();
    }
    format!(
        "{}\n\n{}",
        base.trim_end(),
        render_environment(date, os, user, cwd)
    )
}

/// 追加到无屏幕运行的系统提示词的无头块 —— 撰写于
/// [`prompts/headless.md`](../../prompts/headless.md)，采用人格自身的简洁风格
/// （`docs/cli/headless.md`）。
const HEADLESS_TEMPLATE: &str = include_str!("../../../prompts/headless.md");

/// 把无头块追加到基础系统提示词，使模型知道无人能回答它、需要审批的调用会
/// 被拒绝，以及运行在其回合结束时结束（`docs/cli/headless.md`）。它在
/// [`augment_with_environment`] *之后*组合，作为提示词的最后块；空白基础
/// 提示词原样返回，保持“空 `ZEROTH_SYSTEM_PROMPT` → 无系统消息”的约定
/// （`docs/architecture/context.md`）。
#[must_use]
pub fn augment_with_headless(base: &str) -> String {
    if base.trim().is_empty() {
        return base.to_string();
    }
    format!("{}\n\n{}", base.trim_end(), HEADLESS_TEMPLATE.trim())
}

/// 从 `/etc/os-release` 内容中提取人类可读的发行版名称 —— 优先
/// `PRETTY_NAME`（例如 `Ubuntu 24.04.4 LTS`），否则 `NAME`。值可能带双引号
/// 或单引号（freedesktop os-release 格式）。当两个键都没有非空值时返回
/// `None`。纯函数：边界层（`main.rs`）读取该文件，且仅在 Linux 上，
/// 因此 agent 的 `OS` 行读作例如 `linux (Ubuntu 24.04.4 LTS)`。见
/// `docs/architecture/environment.md`。
#[must_use]
pub fn os_release_name(contents: &str) -> Option<String> {
    let value = |key: &str| {
        contents.lines().find_map(|line| {
            // 锚定的 `key=` 匹配，使带后缀的键（例如 `CPE_NAME`）绝不会
            // 冒充 `NAME`。
            let rest = line.trim().strip_prefix(key)?.strip_prefix('=')?.trim();
            let unquoted = rest
                .strip_prefix('"')
                .and_then(|r| r.strip_suffix('"'))
                .or_else(|| rest.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))
                .unwrap_or(rest)
                .trim();
            (!unquoted.is_empty()).then(|| unquoted.to_string())
        })
    };
    value("PRETTY_NAME").or_else(|| value("NAME"))
}

/// `/etc/passwd` 为 `uid` 给出的账户名：第一个携带它的
/// `name:password:uid:…` 条目，与 `getpwuid` 的答复一致。注释（macOS 打开
/// 该文件时会遇到一段注释）和 NIS 兼容条目（`+`/`-`，不指向任何本地账户）
/// 会被跳过，任何 uid 字段不是数字的行也会跳过。纯函数：边界层
/// （`tui::host`）读取该文件。见 `docs/architecture/environment.md`。
#[must_use]
pub fn passwd_name(contents: &str, uid: u32) -> Option<String> {
    contents.lines().find_map(|line| {
        let line = line.trim_start();
        if line.starts_with(['#', '+', '-']) {
            return None;
        }
        let mut fields = line.split(':');
        let name = fields.next()?.trim();
        // uid 是第三个字段 —— `nth(1)` 跳过密码。
        let id: u32 = fields.nth(1)?.trim().parse().ok()?;
        (id == uid && !name.is_empty()).then(|| name.to_string())
    })
}

/// 环境块的 `User` 值 —— 会话运行所用的账户，使 agent 知道它是否为 root
/// （`docs/architecture/environment.md`）。**uid** 决定 root，名称仅作标签：
/// uid 0 读作 `root`，若它另有名称则读作 `toor (root)`；其他任何 uid 读作
/// 其名称 —— 绝不读作 `root`，否则陈旧的 `$USER` 可能冒称 root —— 否则
/// 读作 `uid 1000`。无 uid 可读时（非 unix）按给定名称处理，否则为
/// `unknown`。空白名称视为无名称。
#[must_use]
pub fn user_label(uid: Option<u32>, name: Option<&str>) -> String {
    let name = name.map(str::trim).filter(|name| !name.is_empty());
    match (uid, name) {
        (Some(0), None | Some("root")) => "root".to_string(),
        (Some(0), Some(name)) => format!("{name} (root)"),
        (Some(uid), None | Some("root")) => format!("uid {uid}"),
        (_, Some(name)) => name.to_string(),
        (None, None) => "unknown".to_string(),
    }
}

/// 为一个回合组装请求消息：可选的系统提示词，然后按顺序排列整个对话
/// 上下文 —— 多轮记忆（见 `docs/architecture/context.md`）。带图像附件的
/// 上下文消息会变成多模态 parts 形式，每个附件由 `encode_image` 编码为
/// `data:` URL（注入的 I/O 接缝 —— 生产环境中为
/// [`zeroth_media::images::attachment_data_url`]，即会话对每张图片共享的
/// 唯一编码；测试中为假实现，保持本函数纯粹）。编码失败的附件（其临时
/// 文件可能已被清理）会在文本中注明，而不是被静默丢弃。若上下文为空，
/// 则发送裸 `prompt`，使请求绝不会没有用户消息。
///
/// 等价于 vision 未知时的 [`build_messages_for`]（乐观附加）—— 这是所有
/// 视觉检测之前的调用方所用的形状。
#[must_use]
pub fn build_messages<U: Into<AttachmentUrl>>(
    system_prompt: Option<&str>,
    prompt: &str,
    context: &[ContextMessage],
    encode_image: impl Fn(&Path) -> Option<U>,
) -> Vec<ChatMessage> {
    build_messages_for(None, system_prompt, prompt, context, encode_image)
}

/// 应用了当前模型图像输入支持的 [`build_messages`]：当模型是**已知非视觉**
/// 模型（`vision == Some(false)`）时，每个附件 —— Ctrl+V 粘贴或重放的
/// read 工具图像 —— 都会变成 `[image omitted: …]` 文本提示，而不是
/// `image_url` part，否则 provider 会使整个请求失败（OpenRouter 404
/// "No endpoints found that support image input"）。`Some(true)`/`None`
/// 完全像以前一样附加。见 `docs/tools/tools.md`。
#[must_use]
pub fn build_messages_for<U: Into<AttachmentUrl>>(
    vision: Option<bool>,
    system_prompt: Option<&str>,
    prompt: &str,
    context: &[ContextMessage],
    encode_image: impl Fn(&Path) -> Option<U>,
) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    if let Some(sys) = system_prompt {
        messages.push(ChatMessage::system(sys));
    }
    for message in context {
        messages.push(chat_message(message, vision, &encode_image));
    }
    if context.is_empty() {
        messages.push(ChatMessage::user(prompt));
    }
    messages
}

/// 把一条上下文消息转为 wire [`ChatMessage`]：assistant 的 tool-call 回合
/// 或 `tool` 角色的结果采用 provider 原生形状，无图片时为纯文本，附件编码
/// 成功时为多模态 parts 数组 —— 除非模型是已知非视觉模型，此时附件变成
/// `[image omitted: …]` 文本提示（见 [`build_messages_for`]）。
fn chat_message<U: Into<AttachmentUrl>>(
    message: &ContextMessage,
    vision: Option<bool>,
    encode_image: &impl Fn(&Path) -> Option<U>,
) -> ChatMessage {
    let role = message.role.wire_name();
    // 工具结果携带其调用 id；assistant 条目可能携带它请求的原生工具调用
    // —— 二者都以 Chat Completions 的工具形状重放
    // （见 docs/architecture/context.md），且都绝不会有图像附件。
    if let Some(id) = &message.tool_call_id {
        return ChatMessage::tool_result(id, &message.text);
    }
    if !message.tool_calls.is_empty() {
        let specs = message
            .tool_calls
            .iter()
            .map(|c| ToolCallSpec::function(&c.id, &c.name, &c.arguments))
            .collect();
        return ChatMessage::assistant_tool_calls(&message.text, specs);
    }
    if message.images.is_empty() {
        return ChatMessage::new(role, &message.text);
    }
    if vision == Some(false) {
        // 已知非视觉模型：image_url part 会使整个请求失败，因此附件降级为
        // 模型可读的提示 —— 它知道曾有一张图片，也明白为何看不见它。
        let mut text = message.text.clone();
        for path in &message.images {
            text.push_str(&format!(
                "\n[image omitted: {} — the current model does not support image input]",
                path.display()
            ));
        }
        return ChatMessage::new(role, text);
    }
    // 文本到达时已标明每张图片保存的位置 ——
    // `[Image #1: /home/…/image-cache/{session}/1.png]`，由
    // `context::context_messages` 打上，使 Ctrl+D 显示相同内容
    // （docs/input/image-paste.md）。
    let mut text = message.text.clone();
    let mut image_parts = Vec::new();
    for path in &message.images {
        match encode_image(path) {
            Some(url) => image_parts.push(ContentPart::image(url)),
            None => {
                // 临时文件已不存在（例如在会话之间被清理）——
                // 告诉模型，而不是静默丢弃图片。
                text.push_str(&format!("\n[image unavailable: {}]", path.display()));
            }
        }
    }
    if image_parts.is_empty() {
        return ChatMessage::new(role, text);
    }
    let mut parts = vec![ContentPart::text(text)];
    parts.extend(image_parts);
    ChatMessage::with_parts(role, parts)
}

/// 一次调用把命令留在了运行中时，把这组伴随工具提升为下一请求可用。
///
/// 为什么必需：`bashsend`/`bashwait`/`bashkill`/`bashlist` 都是延迟工具，初始
/// 工具集里没有它们。所以一条 `bash` 超时变成会话之后，模型手里**只有 `bash`**，
/// 而它读到的提示说的是"用 bashwait"——一个它此刻叫不出来的名字。它的下一个动作
/// 于是变成 `bash "sleep 20"` 硬等（实测：一条 `sleep 20; echo ok` 的会话被反复
/// 轮询，而不是用 `bashwait`）。
///
/// 判据是 [`ToolOutcome`] 上的两个标记：`session`（调用结束时发现命令还在跑）与
/// `background`（调用开始就要求后台）。两者都意味着"必须用伴随工具继续操作它"。
fn promote_session_companions(
    outcome: &zeroth_tools::ToolOutcome,
    loaded_deferred: &Mutex<Vec<String>>,
) {
    if outcome.session.is_none() && outcome.background.is_none() {
        return;
    }
    const COMPANIONS: [&str; 4] = ["bashsend", "bashwait", "bashkill", "bashlist"];
    if let Ok(mut loaded) = loaded_deferred.lock() {
        for name in COMPANIONS {
            if !loaded
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                loaded.push(name.to_string());
            }
        }
    }
}

/// 按 `loaded_deferred` 重建下一轮的 client：核心工具始终在，加载过的
/// 延迟工具在后续请求里追加自己的完整 schema。工具集小是主上下文
/// 可控的关键。
fn with_loaded_tools(
    client: &OpenAiClient,
    core: &[serde_json::Value],
    deferred: &[serde_json::Value],
    loaded: &Mutex<Vec<String>>,
) -> OpenAiClient {
    let loaded = loaded.lock().map(|names| names.clone()).unwrap_or_default();
    if loaded.is_empty() {
        return client.clone();
    }
    let mut specs = core.to_vec();
    for name in loaded {
        let found = deferred.iter().find(|spec| {
            spec.get("function")
                .and_then(|function| function.get("name"))
                .and_then(serde_json::Value::as_str)
                == Some(name.as_str())
        });
        if let Some(spec) = found {
            specs.push(spec.clone());
        }
    }
    client.clone().with_tools(specs)
}

impl ReplySource for LlmBackend {
    fn spawn(
        &self,
        prompt: String,
        _images: Vec<PathBuf>, // 上下文最后一条用户消息携带它们
        context: Vec<ContextMessage>,
        tx: UnboundedSender<StreamEvent>,
        cancel: CancelToken,
    ) -> JoinHandle<()> {
        let client = self.client.clone();
        let core_tools = Arc::clone(&self.core_tools);
        let deferred_tools = Arc::clone(&self.deferred_tools);
        let loaded_deferred = Arc::clone(&self.loaded_deferred);
        let wire_history = Arc::clone(&self.wire_history);
        let system = self.system_prompt.clone();
        let background = self.runtime.background.clone();
        let vision = self.vision;
        let agents = self.runtime.agents.clone();
        let subagent = self.subagent_config();
        let permissions = self.runtime.permissions.clone();
        let ask = self.runtime.ask.clone();
        let wakeup = self.runtime.wakeup.clone();
        let task_list = self.runtime.tasks.clone();
        let skills = self.runtime.skills.clone();
        let classifier = self.classifier.clone();
        let turn_context = Arc::clone(&self.turn_context);
        let max_retries = self.max_retries;
        let max_tool_calls = self.max_tool_calls;
        let compact = self.compact;
        // 本次运行的回复预算（若有）（docs/cli/headless.md）。
        let round_budget = self.round_budget.clone();
        let hooks = Arc::clone(&self.runtime.hooks);
        let secrets = self.runtime.secrets.clone();
        // 本回合所响应的回合中途队列（docs/input/queue.md）：循环在回合运行
        // 期间向它推入，agent 循环在每个回合边界排空它。
        let steer = self.steer.clone();
        // web 工具的搜索状态，在 spawn 取得所有权之前克隆出来 ——
        // `self` 绝不能逸出到线程中（`docs/tools/web-search.md`）。
        #[cfg(feature = "web-tools")]
        let web = self.runtime.web.clone();
        let work_dir = self.runtime.work_dir.clone();
        thread::spawn(move || {
            // 编码附件需要读取文件 —— 在后端线程上完成，使大图片绝不会
            // 阻塞事件循环。已知非视觉模型得到省略提示而非 parts
            // （docs/tools/tools.md）。
            // 此上下文携带的图片正是会话为 wire 保持编码的那些；其他所有
            // —— 被回溯的粘贴、`/compact` 留下的 —— 在此释放，而其中每张
            // 都在首次发送它的回合编码，并由之后每个回合共享
            // （`docs/architecture/memory.md`）。
            #[cfg(feature = "images")]
            let carried: Vec<&Path> = context
                .iter()
                .flat_map(|message| message.images.iter().map(PathBuf::as_path))
                .collect();
            #[cfg(feature = "images")]
            zeroth_media::images::retain_attachments(&carried);
            #[cfg(feature = "images")]
            let encode = zeroth_media::images::attachment_data_url;
            #[cfg(not(feature = "images"))]
            let encode = |_: &Path| None::<zeroth_model::types::AttachmentUrl>;
            let mut messages =
                build_messages_for(vision, system.as_deref(), &prompt, &context, encode);
            let mut compact_retry =
                compact.then(|| crate::compact_retry::CompactRetry::new(&messages));
            // 回合的开启 hooks（docs/tools/hooks.md）：先排空 SessionStart，
            // 再 UserPromptSubmit —— 都在后端线程上，的放置方式，因此
            // 什么都不会阻塞循环或首帧绘制，Esc 通过运行器的取消轮询收割
            // 慢 hook。每条记录都会被记录（HookNote → 转录、rollout、之后
            // 每个上下文），并追加到提示词之后的边缘处 —— 绝不在前面，那会
            // 使提示词缓存失效。被阻止的提示词发送 PromptBlocked 而绝不
            // 到达模型：循环会回滚该提交。
            let opening = crate::hooks::turn_start(hooks.as_ref(), &prompt, &cancel);
            for note in opening.notes {
                // 没有文本的记录仅有 hooks 单元格：它没有向模型提供任何内容
                // （docs/tools/hooks.md *The hook-run cell*）。
                if !note.text.is_empty() {
                    messages.push(ChatMessage::user(&note.text));
                }
                let _ = tx.send(StreamEvent::HookNote {
                    label: note.label,
                    text: note.text,
                    report: note.report,
                });
            }
            if let Some(reason) = opening.blocked {
                if !cancel.is_cancelled() {
                    let _ = tx.send(StreamEvent::PromptBlocked { reason });
                }
                return;
            }
            // 保留的前缀（docs/providers/prompt-caching.md），仅在回合即将
            // 发出时才拼接：被阻止的提示词不发送任何内容，为它取用前缀会
            // 让下一个真实回合失去 provider 的缓存副本。上面的 hook 记录
            // 位于前缀之后、边缘处，无论拼接如何进行。
            if !compact && let Ok(mut previous) = wire_history.lock() {
                previous.restore(&mut messages);
            }
            let mut loaded_skills = skills
                .as_ref()
                .map(|registry| {
                    crate::skill_history::loaded_skills(registry, &messages, secrets.as_ref())
                })
                .unwrap_or_default();
            // 有回复预算的运行是无头批处理（`-p`）；无人在旁观看，因此
            // 工具不得停下来询问。
            let frontend = if round_budget.is_some() {
                zeroth_tools::host::Frontend::Headless
            } else {
                zeroth_tools::host::Frontend::Tui
            };
            let mut executor = RealToolExecutor::new()
                .with_host(zeroth_tools::host::ToolHost::new(frontend, "."))
                .with_vision(vision);
            if let Some(dir) = work_dir.clone() {
                executor = executor.with_work_dir(dir);
            }
            // web 工具的执行器那一半（`docs/tools/web-search.md`）：构建规格集
            // 所用的同一个 `Search`，使一次搜索记录的冷却时间正是下一次搜索
            // 读取的那个。
            #[cfg(feature = "web-tools")]
            if let Some(search) = web.clone() {
                executor = executor.with_web(search);
            }
            let notices = background.clone();
            if let Some(registry) = background.clone() {
                // 注册表携带来自 `main.rs` 的终端分离辅助函数；把它交给
                // 执行器，使前台 `bash` 子进程像 `launch` 的那些一样分离
                // （crate::spawn）。
                executor = executor
                    .with_detach_helper(registry.detach_helper())
                    .with_background(registry);
            }
            // auto 模式分类器的任务上下文（`docs/state/permissions.md`）：
            // 本回合的用户消息加入滚动窗口，下面的工具闭包每动作追加一行，
            // 使裁决能读懂它所处的工作 —— 包括之前的回合，因为解释一条命令的
            // 请求常常不是最新的那个。日志位于后端而非此栈上：它必须比回合
            // 存活更久，且 Ctrl+D 视图会实时读取它。
            if let Ok(mut log) = turn_context.lock() {
                log.push_request(&prompt);
            }
            // agent 循环：`run_agent` 流式处理一轮，执行模型请求的任何工具调用
            // （通过 `executor`，发出 TUI 渲染的 ToolStart/ToolEnd 对），追加
            // 结果，并循环直到模型以纯文本作答 —— 由它自己发送终止的
            // StreamDone/Error。每一轮在内部重试瞬时失败（见 `stream_round`）。
            // 工具禁用时模型从不请求任何工具，因此这塌缩为单轮 —— 旧有的纯流
            // 行为。见 `docs/tools/tools.md`。每轮之前它取注册表的完成通知板，
            // 使自上次请求以来完成（或被杀）的后台 shell 在同一回合内即为
            // 模型所知（docs/tools/background.md）。该轮中的 `agent` 调用改为
            // 交给 subagent 启动器（docs/agents/agent-tool.md）。
            // 并行工具接缝（`docs/tools/parallel-tools.md`）：普通的文件/命令
            // 工具可在小型工作池上运行，使一批慢命令重叠执行而非累加。它携带
            // 与下面串行闭包相同的分类器日志和 secret 展开；拥有状态的工具
            // （ask、skills、agents、tasks）留在串行路径上。
            let parallel_execute = |call: &zeroth_tools::ToolCallRequest,
                                    on_output: &mut dyn FnMut(crate::exec::ToolProgress<'_>)|
             -> zeroth_tools::ToolOutcome {
                let outcome = crate::secret_exec::run_with_secrets(
                    secrets.as_ref(),
                    call,
                    on_output,
                    |call, on_output| executor.execute(call, &cancel, on_output),
                );
                // The parallel seam is the one a batch of ordinary calls takes;
                // a `bash` there can outlive its call just like a serial one,
                // and the companions must be offered the same way.
                promote_session_companions(&outcome, &loaded_deferred);
                outcome
            };
            // 分类器的动作日志由循环按模型顺序在工作线程启动之前写入 ——
            // 绝不由工作线程在领取时写入（那个顺序是调度，不是请求）。
            let parallel_record = |call: &zeroth_tools::ToolCallRequest| {
                if let Ok(mut log) = turn_context.lock() {
                    log.record_call(&call.name, &call.arguments);
                }
            };
            let parallel_tools = agent::ParallelTools {
                execute: &parallel_execute,
                record: &parallel_record,
                workers: std::thread::available_parallelism()
                    .map_or(4, |cores| cores.get())
                    .clamp(2, 8),
            };
            agent::run_agent_parallel(
                &tx,
                &cancel,
                max_tool_calls,
                &mut messages,
                |msgs| {
                    // `--max-turns`（docs/cli/headless.md）：运行预算无力
                    // 支付的回复绝不会被请求。
                    if let Some(budget) = &round_budget
                        && !budget.take()
                    {
                        return agent::RoundOutcome::Limit(budget.limit_message());
                    }
                    let round_client =
                        with_loaded_tools(&client, &core_tools, &deferred_tools, &loaded_deferred);
                    if let Some(retry) = &mut compact_retry {
                        return retry.run(msgs, &cancel, |request| {
                            stream_round_with_provenance(
                                &round_client,
                                request,
                                &tx,
                                &cancel,
                                max_retries,
                            )
                        });
                    }
                    if let Ok(mut previous) = wire_history.lock() {
                        previous.remember(msgs);
                    }
                    let outcome = stream_round(&round_client, msgs, &tx, &cancel, max_retries);
                    if let agent::RoundOutcome::ToolCalls { calls, .. } = &outcome
                        && calls.len() >= 2
                    {
                        let describe = |key: &str| describe_for_prompt(key, background.as_ref());
                        let cwd = work_dir.as_ref().map(zeroth_fs::workdir::WorkDir::path);
                        let pending_classify = approval::collect_batch_classifier_requests(
                            permissions.as_ref(),
                            Some(&describe),
                            calls,
                            secrets.as_ref(),
                            cwd.as_deref(),
                        );
                        if pending_classify.len() >= 2 {
                            let context = turn_context
                                .lock()
                                .map(|log| log.render())
                                .unwrap_or_default();
                            std::thread::scope(|scope| {
                                for request in &pending_classify {
                                    scope.spawn(|| {
                                        let _ = classifier.classify(request, &context, &cancel);
                                    });
                                }
                            });
                        }
                    }
                    outcome
                },
                // `askuserquestion` 调用走 ask 路径 —— 弹出模态框并让此线程
                // 阻塞等待用户回答（docs/tools/ask.md）；任务工具调用针对共享
                // 列表运行（docs/tools/task-tools.md）；其他一切都交给真实
                // 执行器。
                |call, on_output| {
                    // 每个被执行的调用都会成为分类器任务上下文的一行 ——
                    // 之后的裁决据此读取该动作的日志（`docs/state/permissions.md`）。
                    // 在 secrets 展开之前记录，使审查者读到占位符。
                    if let Ok(mut log) = turn_context.lock() {
                        log.record_call(&call.name, &call.arguments);
                    }
                    // 每个调用都会经过的唯一接缝（docs/state/secrets.md）：
                    // 有动作的工具的占位符会被展开，任何工具报告的内容都会
                    // 脱敏后返回。
                    crate::secret_exec::run_with_secrets(
                        secrets.as_ref(),
                        call,
                        on_output,
                        |call, on_output| {
                            if call
                                .name
                                .eq_ignore_ascii_case(zeroth_tools::TOOL_SEARCH_TOOL)
                            {
                                return run_tool_search(
                                    &deferred_tools,
                                    &loaded_deferred,
                                    &call.arguments,
                                );
                            }
                            if zeroth_tools::is_deferred_tool(&call.name)
                                && let Ok(mut loaded) = loaded_deferred.lock()
                                && !loaded.iter().any(|n| n.eq_ignore_ascii_case(&call.name))
                            {
                                loaded.push(call.name.clone());
                            }
                            if let Some(registry) = task_list
                                .as_ref()
                                .filter(|_| zeroth_state::tasks::is_task_tool(&call.name))
                            {
                                return crate::task::run_task_tool(registry, call);
                            }
                            // `skill` 调用（docs/tools/skills.md）：读取指定的
                            // `SKILL.md`，将其主体作为模型侧结果返回，单元格
                            // 保持其单行 `Successfully loaded skill`。不运行任何
                            // 东西，因此没有门控需要通过。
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
                            // `agent` 的伴随工具（docs/agents/agent-tools.md）：
                            // 向会话的 agent 发消息、读取、停止或列出 —— 已结束
                            // 者的延续启动方式与会话视图聊天完全一致。
                            if zeroth_tools::is_agent_companion(&call.name) {
                                let Some(registry) = &agents else {
                                    return zeroth_tools::ToolOutcome::error(
                                        "the agent tools are not available here",
                                    );
                                };
                                let resume = |continuation: crate::agent_tools::Continuation| {
                                    spawn_subagent_run(
                                        &subagent,
                                        registry.clone(),
                                        continuation.id,
                                        continuation.agent_type,
                                        continuation.messages,
                                        continuation.cancel,
                                    );
                                };
                                let ctx = crate::agent_tools::AgentToolContext {
                                    registry,
                                    cancel: &cancel,
                                    background: background.as_ref(),
                                    resume: &resume,
                                };
                                return crate::agent_tools::run_agent_tool(&ctx, call, on_output);
                            }
                            match (&ask, &wakeup, call.name.as_str()) {
                                (Some(gate), _, zeroth_tools::ASK_TOOL_NAME) => {
                                    crate::ask_gate::ask_user(gate, &tx, &cancel, call)
                                }
                                (_, Some(sink), zeroth_tools::WAKEUP_TOOL_NAME) => {
                                    zeroth_tools::run_wakeup(sink, &call.arguments)
                                }
                                _ => {
                                    let outcome = executor.execute(call, &cancel, on_output);
                                    promote_session_companions(&outcome, &loaded_deferred);
                                    outcome
                                }
                            }
                        },
                    )
                },
                // 自上次请求以来对话新增的内容（docs/input/queue.md）：模型
                // 尚未获知的后台完成，然后是用户在本回合运行期间排队的消息
                // —— 回合中途队列的投递。
                || {
                    let mut pending: Vec<agent::PendingInput> = notices
                        .iter()
                        .flat_map(crate::background::BackgroundRegistry::take_pending_notices)
                        .map(|note| agent::PendingInput::Notice {
                            seq: note.seq,
                            text: note.context,
                        })
                        .collect();
                    pending.extend(steer.take().into_iter().map(agent::PendingInput::User));
                    pending
                },
                |calls| {
                    // subagent 启动也是本回合的一个动作 —— 分类器应看到
                    // `Agent(explore the repo)` 与其后的调用并列。
                    if let Ok(mut log) = turn_context.lock() {
                        for call in calls {
                            log.record_call(&call.name, &call.arguments);
                        }
                    }
                    match &agents {
                        Some(registry) => run_agent_calls(
                            &subagent,
                            registry,
                            background.as_ref(),
                            &tx,
                            &cancel,
                            calls,
                        ),
                        // 未附加注册表（未提供该工具）—— 以某种方式到达的调用
                        // 会被可恢复地拒绝。
                        None => calls
                            .iter()
                            .map(|call| {
                                (
                                    call.id.clone(),
                                    "the agent tool is not available here".to_string(),
                                )
                            })
                            .collect(),
                    }
                },
                // 权限门控：`write`/`edit`/`bash` 调用会弹出内联提示并让此
                // 线程阻塞等待回答，除非一项长期审批已覆盖它 —— 或者在 auto
                // 模式下，由分类器代替用户审查该命令
                // （docs/state/permissions.md）。
                |call, force_ask| {
                    let classify = |request: &crate::permission::PermissionRequest| {
                        // 在锁内渲染，在锁外分类 —— 裁决是一次网络往返。
                        let context = turn_context
                            .lock()
                            .map(|log| log.render())
                            .unwrap_or_default();
                        classifier.classify(request, &context, &cancel)
                    };
                    // 会话提示会显示它运行的命令
                    // （docs/tools/interactive-shell.md）。
                    let describe = |key: &str| describe_for_prompt(key, background.as_ref());
                    // 调用实际将运行的目录 —— 现在读取 `/cd` 句柄，使提示的
                    // 预览和 auto 模式的只读路径看向命令将要前往的地方
                    // （docs/state/change-directory.md）。
                    let cwd = work_dir.as_ref().map(zeroth_fs::workdir::WorkDir::path);
                    let approval = approval::approve_call_in(
                        permissions.as_ref(),
                        Some(&classify),
                        Some(&describe),
                        hooks.as_ref(),
                        force_ask,
                        &tx,
                        &cancel,
                        None,
                        call,
                        secrets.as_ref(),
                        cwd.as_deref(),
                    );
                    // 拒绝绝不会到达执行器，因此在这里记录 —— 带标记，因为
                    // agent 重试被拒调用的变体时应能被看到。
                    if matches!(approval, crate::permission::Approval::Reject { .. })
                        && let Ok(mut log) = turn_context.lock()
                    {
                        log.record_denied(&call.name, &call.arguments);
                    }
                    approval
                },
                hooks.as_ref(),
                // 会话的命令，用于 `bash_session` 调用的标题 —— 即其权限
                // 提示所做的查找（docs/tools/interactive-shell.md）—— 以及
                // agent 的任务，用于 agent 伴随工具
                // （docs/agents/agent-tools.md）。
                &|id: &str| {
                    background
                        .as_ref()
                        .and_then(|registry| registry.session(id))
                        .map(|session| session.command)
                        .or_else(|| {
                            agents
                                .as_ref()
                                .and_then(|registry| registry.description(id))
                        })
                },
                parallel_tools,
            );
        })
    }

    fn model_name(&self) -> String {
        self.model.clone()
    }

    /// 分类器的实时任务上下文，为 Ctrl+D 视图渲染
    /// （`docs/state/permissions.md`）。在锁内读取并以拥有所有权的字符串
    /// 交出 —— 边界层绝不能在绘制期间持有后端锁。中毒的锁（某个工具线程
    /// panic）返回空，而不是连同 UI 一起拖垮。
    fn classifier_context(&self) -> Option<String> {
        self.turn_context.lock().ok().map(|log| log.render())
    }

    /// 分类器的系统提示词 —— 即其 `classify` 发送的内容，按它发送时的
    /// 方式修剪 —— 用于 Ctrl+D 分类器页面
    /// （`docs/state/permissions.md`）。
    fn classifier_system_prompt(&self) -> Option<String> {
        Some(self.classifier.system_prompt().to_string())
    }

    fn system_prompt(&self) -> Option<String> {
        self.system_prompt.clone()
    }

    /// `agent_type` 的 subagent 所携带的提示词 —— 其定义自带主体时用主体，
    /// 否则用主提示词，两种情况下都加上 subagent 说明：与
    /// `spawn_subagent_run` 组合的完全一致，使 agent 会话视图的 Ctrl+D 显示
    /// 该 agent 实际收到的内容
    /// （`docs/agents/agent-tool.md`、`docs/agents/subagents.md`）。
    fn agent_system_prompt(&self, agent_type: &str) -> Option<String> {
        self.subagent_config().system_prompt_for(agent_type)
    }

    /// `agent_type` 的 subagent 在其任务之前开启的 `<system-reminder>` ——
    /// 启动时推送的同一个 `briefing_for`，使 agent 视图的 Ctrl+D 以其实际
    /// 读到的内容开头（`docs/agents/subagents.md`）。
    fn agent_system_reminder(&self, agent_type: &str) -> Option<String> {
        self.subagent_config().briefing_for(agent_type)
    }

    /// 下一次请求提供的工具 —— `sync_tool_specs` 最后交给客户端的集合，
    /// 按句柄共享（`docs/architecture/context-usage.md`）。
    fn tool_definitions(&self) -> Arc<[ToolDefinition]> {
        Arc::clone(&self.tool_definitions)
    }

    /// `agent_type` 的 subagent 启动时所使用的工具 —— 由其启动所调用的同一个
    /// `subagent_tool_specs` 经该类型的允许列表构建。其会话视图的 `/context`
    /// 页面在每个循环底部询问，因此该集合会保留到类型或其允许列表变化为止；
    /// 与 lead 自身的一样，它是此后端构建时既定的。
    fn agent_tool_definitions(&self, agent_type: &str) -> Arc<[ToolDefinition]> {
        if !self.tools_enabled {
            return Arc::default();
        }
        let allowed = self
            .runtime
            .subagents
            .find(agent_type)
            .map_or(crate::subagents::AgentTools::All, |def| def.tools);
        let Ok(mut memo) = self.agent_tools.lock() else {
            return ToolDefinition::from_specs(&subagent_tool_specs(
                self.runtime.skills.is_some(),
                &allowed,
            ));
        };
        if let Some(kept) = memo.as_ref()
            && kept.agent_type == agent_type
            && kept.allowed == allowed
        {
            return Arc::clone(&kept.tools);
        }
        let tools = ToolDefinition::from_specs(&subagent_tool_specs(
            self.runtime.skills.is_some(),
            &allowed,
        ));
        *memo = Some(AgentToolsMemo {
            agent_type: agent_type.to_string(),
            allowed,
            tools: Arc::clone(&tools),
        });
        tools
    }

    /// 当 `agent_type` 的定义固定了模型时，其 subagent 启动所用的模型 ——
    /// 从 `spawn_subagent_run` 为其切换客户端的同一份定义中读取
    /// （`docs/agents/agent-context-gauge.md`）。
    fn agent_model(&self, agent_type: &str) -> Option<String> {
        self.subagent_config().pinned_model(agent_type)
    }

    /// 向 subagent 的会话发送聊天消息（`docs/agents/agent-tool.md`）：
    /// 排入其正在运行的循环，或在空闲时基于其存储的对话运行一次延续。
    /// 当此处未启用 agents 或 id 未知/忙碌且未存储时返回 `false`。
    fn spawn_agent_chat(&self, id: &str, text: &str) -> AgentChatDelivery {
        let Some(registry) = &self.runtime.agents else {
            return AgentChatDelivery::Declined;
        };
        // 仍在运行：消息随其队列到达下一个回合边界，与主会话的完全一样
        // （docs/input/queue.md）—— 记为用户的，因为 lead 从未写过它
        // （docs/agents/agent-tools.md）。
        if registry.queue_user_input(id, text) {
            return AgentChatDelivery::Queued;
        }
        let Some((mut messages, cancel)) = registry.begin_continuation(id) else {
            return AgentChatDelivery::Declined;
        };
        // 已在对话中，因此不会有排空来标记它：此处告知 `agentoutput`
        // 时间线（docs/agents/agent-tools.md）。
        registry.note_user_message(id, text);
        messages.push(ChatMessage::user(text));
        spawn_subagent_run(
            &self.subagent_config(),
            registry.clone(),
            id.to_string(),
            registry.agent_type(id),
            messages,
            cancel,
        );
        AgentChatDelivery::Started
    }

    fn agent_ready_for_turn(&self, id: &str) -> bool {
        self.runtime
            .agents
            .as_ref()
            .is_some_and(|registry| registry.ready_for_turn(id))
    }

    fn reclaim_agent_input(&self, id: &str) -> Option<String> {
        self.runtime.agents.as_ref()?.take_last_input(id)
    }
}

#[cfg(test)]
mod tests;
