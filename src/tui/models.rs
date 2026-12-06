//! 回复后端以及所有选择它的逻辑（`docs/providers/llm.md`）。
//!
//! [`ModelSession`] 掌管“谁来回复、如何回复”这一问题的答案：provider
//! 表、解析出的 key、当前激活的 model、它的 reasoning 模式
//! （`docs/providers/reasoning.md`）、它的图像支持与上下文窗口
//! （`docs/tools/tools.md`、`docs/architecture/compact.md`）——外加这一切
//! 最终解析成的 `Box<dyn ReplySource>`。它存在是因为这些旋钮是**联动
//! 变化**的：`/model`、`/login`、Ctrl+T 以及启动时的 capability probe
//! 都会从同一组设置重建后端，而一次遗漏了部分设置的重建，过去会
//! 静默丢掉 `agent` 工具，并在该会话余下的时间里不再请求权限。
//!
//! 这里遵循两条规则：
//!
//! - **每次重建都走 [`ModelSession::rebuild`]**，它会重新附加
//!   整套共享设置（background registry、subagent registry、permission
//!   gate）——这就是为什么这些句柄以 clone 形式被*拥有*在这里，而不是
//!   每次调用时传入。
//! - **环境变量优先，而且绝不固化。** 来自 `ZEROTH_PROVIDER` /
//!   `ZEROTH_MODEL` 的选择会被使用，但绝不会写回
//!   `config.json`，所以持久化它的 reasoning 状态不会劫持已保存的
//!   默认值（见 [`ModelSession::persist`]）。
//! - **选择属于工作目录的。** `config.json` 为每个 cwd 保存一条记录
//!   （`docs/state/per-directory-state.md`）：在这里执行的 `/model` 切换
//!   从此属于这个目录，而首次启动的目录会取用任意位置最后做出的选择，
//!   并在启动时把它固定为自己的选择——所以此后别处的切换不会再移动它。
//! - **……然后才属于会话自身的。** 目录的记录是*新*会话的起点；
//!   对话的 rollout 记录它实际运行的 model
//!   （[`ModelSession::session_selection`]），而 resume 会通过
//!   [`ModelSession::restore`] 把该记录带回来，且不写入
//!   `config.json`（`docs/state/session-model.md`）——所以同一目录中的
//!   两个实例各自保有自己的 model。
//!
//! dummy 后端自始至终都是回退方案，因此应用始终可以离线运行；只有当
//! provider、model 和 key 三者都解析成功时，真实 model 才会激活。

use std::path::Path;
use std::time::Duration;

use zeroth::agents::AgentRegistry;
use zeroth::app::{LocalChoice, ProviderChoice, ServerTest, ToastKind};
use zeroth::background::BackgroundRegistry;
use zeroth::llm::{
    self, EnvFile, LlmBackend, ModelConfig, ModelEntry, ModelSelection, ProvidersFile,
    ReasoningSupport, STANDARD_LABEL, ServiceTier, SpeedSettings, SpeedState, ThinkingMode,
};
use zeroth::permission::PermissionGate;
use zeroth::settings::SessionSettings;
use zeroth::stream::{self, CancelToken, DummyAi, ReplySource};
use zeroth::ui;

use super::workers::{ModelFetch, spawn_model_fetch};
use super::{Session, config};

mod backend;
mod session;
mod thinking;

use backend::session_backend;
use thinking::{Thinking, verified_thinking};

/// 回复后端，以及选择它的那份配置。
pub(crate) struct ModelSession {
    /// Web 工具的搜索状态（`docs/tools/web-search.md`）——持有它，好让每次
    /// 重建都重新附加同一张 cooldown 表。
    pub(crate) web_search: Option<std::sync::Arc<zeroth::web::walk::Search>>,
    /// provider 表：内置项叠加用户自己的 `providers.toml`，
    /// 或者仅使用 `ZEROTH_PROVIDERS_FILE`（`docs/providers/user-providers.md`）。
    /// 每当 `/login` 或 `/model` 打开时重新读取，因此会话中途新增的
    /// provider 无需重启即可出现。
    providers: ProvidersFile,
    /// 启动读取时在 provider 文件中发现的问题，留给
    /// bootstrap 的 toast 使用（[`Self::take_provider_issues`]）。
    provider_issues: Vec<String>,
    /// `$HOME`，这样重新读取时能像启动读取那样，用 `~` 相对路径
    /// 命名 provider 文件。
    home: Option<std::path::PathBuf>,
    /// `/login` 流程写入的 `.env` key 存储，及其路径。key 保存在这个
    /// map 中而不是进程环境里——`set_var` 是 `unsafe`，而本 crate
    /// 禁止使用。
    env_file: EnvFile,
    env_file_path: std::path::PathBuf,
    /// `/login` 的 provider 步骤提示中显示的 `~` 相对 `.env` 路径，
    /// 这样即使有 `ZEROTH_ENV_FILE` 覆盖，也能指向真实文件。
    env_path_display: String,
    /// `config.json` 的路径；`None` 会禁用持久化（没有配置主目录）。
    settings_path: Option<std::path::PathBuf>,
    /// 作为 `config.json` 条目键的工作目录——本会话读取和写入
    /// 哪一条目（`docs/state/per-directory-state.md`）。
    project: String,
    /// `config.json` 当前**为本目录**记录的 (provider, model) 对。
    /// Thinking / vision / context 写入只附加到**这一**对上。
    persisted_selection: Option<(String, String)>,
    /// 随每个请求一起发送的采样 temperature——初始来自
    /// `ZEROTH_TEMPERATURE`，之后由 `/settings` 的 **Temperature**
    /// 旋钮掌管（`docs/state/settings.md`）。
    temperature: Option<f32>,
    /// 是否提供 `bash`/`read`/`write`/`edit`/`agent` 工具——
    /// 初始来自 `ZEROTH_TOOLS`，之后由 `/settings` 的 **Tools**
    /// 旋钮掌管。每次重建都会读取它，所以会话中途切换会保持生效。
    tools: bool,
    /// 每一轮携带的重试预算——`/settings` 的 **Error retry**
    /// 旋钮（`docs/state/settings.md`）。
    max_retries: u32,
    /// 每一回合携带的工具轮次上限——`/settings` 的 **Max tool
    /// calls** 旋钮，`0`（默认值）表示完全不限制。
    max_tool_calls: usize,
    /// 每次重建都会继承的 persona + 环境 system prompt。
    system_prompt: Option<String>,
    /// 仅其运行时部分——环境块——用于 body 会替换 persona 的
    /// subagent 定义（`docs/agents/subagents.md`）。启动时在它旁边解析一次，
    /// 因此每次重建都能通过 clone 继承它。
    prompt_context: Option<String>,
    /// `ZEROTH_STALL_MS`——仅测试用的卡死后端（`docs/input/interrupt.md`）。
    stall_ms: Option<u64>,
    /// `ZEROTH_CONTEXT_WINDOW`，其优先级高于 provider 报告的任何值。
    env_context_window: Option<u64>,
    /// `ZEROTH_PROVIDER` / `ZEROTH_MODEL` 固定项，只读取一次：它们
    /// 决定启动时的选择，并以同样的方式优先于恢复的对话所记录的
    /// model（`docs/state/session-model.md`）。
    env_provider: Option<String>,
    env_model: Option<String>,
    /// 当前实时选择：哪个 provider、哪个 model、它能做什么。
    active_provider: Option<String>,
    active_model: String,
    active_vision: Option<bool>,
    active_context: Option<u64>,
    /// 当前激活 model 的运行时输出上限（`/models` 的 `limit.output`）。
    /// 随选择带入请求；`None` 表示未知，请求使用 wire 默认值。
    active_max_output: Option<u64>,
    /// 实时后端构建时所用的 thinking 模式，这样并非用户主动发起的
    /// 重建（`/settings` 旋钮）会把它延续下去，而不是
    /// 静默丢掉 Ctrl+T 的选择（`docs/providers/reasoning.md`）。
    active_thinking: Option<ThinkingMode>,
    /// 当前激活 model 列出的速度档位，以及随其请求发送的 `/fast`
    /// 选择（`docs/providers/fast-mode.md`）——当它一个档位都没列出时为 `None`
    /// （或者支持情况尚不可知：由 probe 查明）。跟踪它
    /// 是出于 `active_thinking` 同样的原因：并非用户主动发起的重建
    /// 必须把档位延续下去。
    active_speed: Option<SpeedState>,
    /// [`Self::active_speed`] 是**已知**而非仅仅缺失——
    /// 这从已保存的 blob、`/model` 切换或 probe 的答案中学到。
    /// 只有到那时 `persist` 才会写入 speed blob
    /// （`SpeedSettings::recorded`）：过去在 probe 给出答案前执行的 persist
    /// 会写入空的“未列出档位”标记，而下一次启动会把它读作
    /// 永远不再探测的理由。
    speed_known: bool,
    /// 会话自身的记录——实时后端运行的那一对，加上
    /// 会话对它所知的信息——rollout 会记录它，以便
    /// resume 时对话回到它上面（`docs/state/session-model.md`）。
    /// 在 dummy（以及卡死的测试后端）上为 `None`。
    session_selection: Option<ModelSelection>,
    /// 后端本身——除非真实的 provider/model/key 解析成功，否则为 dummy。
    backend: Box<dyn ReplySource>,
    /// [`Self::backend`] 是**真实** model 还是 dummy（或
    /// 卡死的测试后端）——
    ///
    /// 这一点必须跟踪，而不能重新推导：`ModelConfig::is_usable` 只能
    /// 证明某个 *key* 解析成功，所以一个已配置但没有选中 model 的 provider
    /// 仍会产生“可用”的 config——对 `active_model` 而言，那就是
    /// dummy 回答时用的值。由此推导出的一次性后端会
    /// 为 `dummy_model_name` 发送 `POST /chat/completions`，并让该回合失败
    /// （`Self::compact_backend`）。
    real_backend: bool,
    /// 每次重建都必须重新附加的共享附加集（见模块
    /// 文档）。它们是循环自身 registry 的廉价 `Arc` clone。
    registry: BackgroundRegistry,
    agents: AgentRegistry,
    /// 会话的回合中途消息队列（`docs/input/queue.md`）——像 registry 一样在每次重建时
    /// 重新附加，因此 `/model` 切换或
    /// `/settings` 变更绝不会让循环推入一个没有
    /// 后端在排空的队列。
    steer: zeroth::steer::SteerQueue,
    permissions: Option<PermissionGate>,
    /// `AskUserQuestion` gate——在 headless 运行中为 `None`，那里没人
    /// 能回答，因此该工具永远不会被提供（`docs/cli/headless.md`）。
    ask: Option<zeroth::ask::AskGate>,
    /// `schedule_wakeup` 的可选 wakeup sink（`/loop`、`/goal`）。
    wakeup: Option<zeroth::llm::tools::WakeupSink>,
    /// 会话的工作目录——每次
    /// 后端构建都会附加到其 executor 的共享 `/cd` 句柄（`docs/state/change-directory.md`），
    /// 因此目录移动无需重建就能到达下一次工具调用。
    work_dir: Option<zeroth::workdir::WorkDir>,
    /// headless 运行的回复预算（`--max-turns`，`docs/cli/headless.md`），
    /// 像 registry 一样在每次重建时重新附加；在 TUI 中为 `None`。
    round_budget: Option<zeroth::llm::agent::RoundBudget>,
    /// 共享任务列表（docs/tools/task-tools.md）——在每次重建时
    /// 启用四个 task 工具。
    tasks: zeroth::tasks::TaskRegistry,
    /// subagent 定义（`docs/agents/subagents.md`）——每次重建都会
    /// 重新附加的共享句柄，因此每回合重扫发现的类型
    /// 无需再次重建即可启动。
    subagents: zeroth::subagents::SubagentRegistry,
    /// 已发现的 skills（`docs/tools/skills.md`）——在每次重建时
    /// 启用 `skill` 工具，即使 `/settings` 的 **Skills** 行为关闭也保留它，
    /// 这样重新打开时无需重扫。`skills_enabled` 是旋钮。
    skills: zeroth::skills::SkillRegistry,
    /// 是否提供 `skill` 工具——`/settings` 的 **Skills**
    /// 旋钮，每次重建都会读取它，因此会话中途切换会保持生效。
    skills_enabled: bool,
    /// 是否提供 `remember` 工具——`/settings` 的 **Memory**
    /// 旋钮（`docs/state/agent-memory.md`），每次重建都会读取。
    memory_enabled: bool,
    /// **实时**后端构建时是否启用了 `skill` 工具。
    ///
    /// 这是跟踪而来而非重新推导的，因为它是*上一次构建的*
    /// 结论：[`Self::refresh_skills`] 现在每回合都运行（每回合
    /// 重扫），只有那些本字段与
    /// [`Self::skill_spec_offered`] 不一致的回合才需要重建。重新推导两边
    /// 会让它们按构造恒等，从而要么永不重建、要么总是重建。
    skills_attached: bool,
    /// 用户的生命周期 hooks（`docs/tools/hooks.md`），像上面的
    /// registry 一样在每次重建时重新附加。保存为 *setup* 而非
    /// 构建好的 sink，因为 payload 会带上 model 名，而 `/model` 切换
    /// 绝不能让过期的名字留在请求里——`session_backend` 会从
    /// 传给它的 config 构建 sink。
    hooks: Option<HookSetup>,
    /// 启动审查是否正在暂缓 `SessionStart`
    /// （`docs/state/config-review.md`）：它的 source 会一直排队，直到
    /// [`Self::release_session_start`]，因此审查第一页就信任的 hook
    /// 仍能听到为它配置的 `startup`。
    session_start_held: bool,
    /// `/model` picker 进行中的抓取，这样关闭 picker 就能取消它。
    fetch_cancel: Option<CancelToken>,
    /// 启动时的 capability probe 是否仍未完成——其 `select!`
    /// 分支的门控。由第一个结果清除，或者由亲手了解同样事实的
    /// `/model` 切换清除。
    probe_pending: bool,
    /// [`Self::resolve`] 从 `config.json` 恢复的 thinking 状态，
    /// 在 bootstrap 时一次性交给 `App`。
    thinking_seed: Option<Thinking>,
    /// bootstrap 应启动的 capability probe：当前激活 provider 的 **id**
    /// （`select!` 分支用它匹配 `active_provider`）以及用于
    /// 抓取的 config。只取用一次。
    probe: Option<(String, Option<ModelConfig>)>,
}

impl ModelSession {
    /// 从环境变量、已保存的选择和 provider 表中解析整个 model
    /// 配置，并构建它命名的后端。优先级遵循 dotenv：
    /// 真实的 env 变量优先于 `config.json`，后者又优先于
    /// provider 文件中的默认值。
    #[allow(clippy::too_many_arguments)] // 循环的完整共享附加集
    pub(crate) fn resolve(
        cwd: &Path,
        home: Option<&Path>,
        registry: &BackgroundRegistry,
        agents: &AgentRegistry,
        steer: &zeroth::steer::SteerQueue,
        permissions: Option<&PermissionGate>,
        ask: Option<&zeroth::ask::AskGate>,
        tasks: &zeroth::tasks::TaskRegistry,
        web_search: Option<&std::sync::Arc<zeroth::web::walk::Search>>,
        skills: &zeroth::skills::SkillRegistry,
        subagents: &zeroth::subagents::SubagentRegistry,
        settings: &SessionSettings,
        hooks: Option<HookSetup>,
        round_budget: Option<&zeroth::llm::agent::RoundBudget>,
        host: Option<&super::host::Host>,
        work_dir: Option<&zeroth::workdir::WorkDir>,
    ) -> Self {
        let (providers, provider_issues) = match host {
            Some(host) => (host.providers.clone(), host.provider_issues.clone()),
            None => config::startup_providers(home),
        };
        // 持久化的 API-key 存储：配置主目录中的 `.env`（或
        // `ZEROTH_ENV_FILE`），由 `/login` 流程写入，并在
        // key 解析期间查询（真实进程环境变量仍然优先）。
        let env_file_path = config::env_file_path();
        let env_file = match host {
            Some(host) => host.env_file.clone(),
            None => config::load_env_file(&env_file_path),
        };
        llm::keystore::set_store_path(env_file_path.clone());
        llm::keystore::set_provider_keys(
            providers
                .providers
                .iter()
                .map(|(id, p)| (id.clone(), p.key_env(id))),
        );
        // The persisted `/model` choice lives in `~/.zeroth/config.json` and
        // is keyed by working directory (docs/state/per-directory-state.md).
        // This directory's own entry wins; on a first run the last choice made
        // anywhere is adopted and pinned to this directory now, so a later
        // switch elsewhere can never drag it along.
        let project = cwd.display().to_string();
        let settings_path = config::settings_file_path();
        let recorded = match host {
            Some(host) => host.saved_selection.clone(),
            None => config::adopt_selection(settings_path.as_deref(), &project),
        };
        let recorded_provider = recorded.as_ref().map(|s| s.provider.clone());
        // `/settings` knobs the backend is assembled from; the caller has
        // already folded the matching `ZEROTH_*` overrides into them
        // (`config::apply_setting_overrides`, docs/state/settings.md).
        let temperature = settings.temperature;
        let tools = settings.tools;
        let max_retries = settings.error_retry;
        let max_tool_calls = settings.max_tool_calls;
        // The **skills** switch is independent of the discovered set: an
        // empty registry attaches nothing either way, but keeping it across
        // an off period means flipping the switch back needs no rescan.
        let skills_enabled = settings.skills;
        let memory_enabled = settings.project_memory;
        let skills = skills.clone();
        let subagents = subagents.clone();
        let system_prompt = config::system_prompt(cwd).map(|prompt| {
            // Only a headless run (the one carrying a reply budget) needs the
            // prompt to say that nobody is watching (docs/cli/headless.md).
            if round_budget.is_some() {
                llm::backend::augment_with_headless(&prompt)
            } else {
                prompt
            }
        });
        // The runtime half alone, for agent definitions whose body replaces
        // the persona (docs/agents/subagents.md).
        let prompt_context = config::prompt_context(cwd);
        // Provider chosen for the `/model` picker and for switching: the
        // environment first, then the recorded choice, then the file default.
        let env_provider = std::env::var("ZEROTH_PROVIDER")
            .ok()
            .filter(|s| !s.is_empty());
        let active_provider = env_provider
            .clone()
            .or_else(|| recorded_provider.clone())
            .or_else(|| providers.default_provider());
        // Provider and model are one choice: a recorded model paired with a
        // *different* (environment-overridden) provider would ask that
        // provider for a model it may not serve. So the recorded model is
        // reused only when the provider resolved now is the one that saved it.
        let recorded_model = recorded
            .as_ref()
            .map(|s| s.model.clone())
            .filter(|_| active_provider == recorded_provider);
        let model_pin = std::env::var("ZEROTH_MODEL").ok().filter(|s| !s.is_empty());
        let wanted_model = model_pin.clone().or(recorded_model);
        let stall_ms = config::stall_ms();
        let env_context_window = config::context_window_override();
        // The stored thinking blob describes the saved (provider, model)
        // pair. Like recorded_model it applies only when exactly that pair
        // resolved; otherwise the outer `None` means "support unknown" and the
        // probe below fills it in. `Some(None)` is known-not-supported,
        // `Some(Some(state))` seeds the Ctrl+T cycle.
        // See docs/providers/reasoning.md.
        let recorded_applies = active_provider == recorded_provider
            && wanted_model.is_some()
            && wanted_model == recorded.as_ref().map(|s| s.model.clone());
        let recorded_vision: Option<bool> = recorded
            .as_ref()
            .and_then(|s| s.vision)
            .filter(|_| recorded_applies);
        let recorded_context: Option<u64> = recorded
            .as_ref()
            .and_then(|s| s.context)
            .filter(|_| recorded_applies);
        // Saved speed (docs/providers/fast-mode.md) follows the same rule:
        // `None` = unknown (the probe will ask), an empty blob = the model is
        // known to list no tiers, otherwise the tier and the /fast choice that
        // seeds it.
        let recorded_speed: Option<SpeedSettings> = recorded
            .as_ref()
            .and_then(|s| s.speed.clone())
            .filter(|_| recorded_applies);
        let recorded_thinking: Option<Option<Thinking>> = recorded
            .as_ref()
            .and_then(|s| s.thinking.as_ref())
            .filter(|thinking| recorded_applies && thinking.has_verified_modes())
            .map(llm::ThinkingSettings::to_selection);
        // Known image support and window size for a recorded model are tied
        // to that same pair; `None` means the probe still has to learn them.
        let initial_thinking = recorded_thinking.clone().flatten();
        let initial_speed: Option<SpeedState> =
            recorded_speed.as_ref().and_then(SpeedSettings::to_state);
        // The provider/model pair as currently resolved, available to the
        // three places that need to ask "what did we land on?".
        let live_pair = || active_provider.as_deref().zip(wanted_model.as_deref());

        // A real model wins only when provider, model and key all resolve and
        // `ZEROTH_DUMMY` has not forced the demo; every other path falls back
        // to the dummy, so the app always starts offline-capable.
        let mut live_cfg = (!config::dummy_forced())
            .then(live_pair)
            .flatten()
            .and_then(|(provider, model)| {
                config::model_config_for(
                    &providers,
                    &env_file,
                    provider,
                    model,
                    temperature,
                    initial_thinking.as_ref().and_then(|(_, mode)| *mode),
                    recorded_vision,
                    // The window for the first request: an environment
                    // override beats the stored value, matching how the gauge
                    // itself reads those overrides (docs/providers/ollama.md).
                    env_context_window.or(recorded_context),
                    None,
                    initial_speed.as_ref().and_then(|s| s.tier.clone()),
                )
            })
            .filter(|cfg| {
                cfg.is_usable()
                    || env_file.is_disabled(&cfg.provider_id)
                    || env_file.key_disabled(&config::key_env_name(&providers, &cfg.provider_id))
            });
        let initial_thinking = live_cfg.as_ref().map_or_else(
            || initial_thinking.clone(),
            |cfg| verified_thinking(cfg, recorded_thinking.clone()),
        );
        if let Some(cfg) = live_cfg.as_mut() {
            cfg.thinking = initial_thinking.as_ref().and_then(|(_, mode)| *mode);
        }
        // Whether a *real* backend is in play rather than the dummy fallback:
        // capability state and its probe only mean anything against a live
        // provider. `ZEROTH_STALL_MS` installs a test-only stalled backend and
        // pre-empts both.
        let live = stall_ms.is_none() && live_cfg.is_some();
        // The session's own record (docs/state/session-model.md): the pair a
        // real backend is running, plus the facts the file holds and that
        // still apply. Facts we do not know stay unknown, so resume probes for
        // them exactly as this launch did.
        let rollout = live.then(live_pair).flatten().map(|(provider, model)| {
            ModelSelection::new(provider, model)
                .with_thinking(
                    initial_thinking
                        .as_ref()
                        .map(|state| config::thinking_settings_of(Some(state)))
                        .or_else(|| {
                            recorded_thinking
                                .as_ref()
                                .map(|_| llm::ThinkingSettings::unsupported())
                        }),
                )
                .with_vision(recorded_vision)
                .with_context(recorded_context)
                // ... and the /fast state, so resuming this conversation
                // returns to the tier it was running then
                // (docs/providers/fast-mode.md).
                .with_speed(recorded_speed.clone())
        });
        let backend: Box<dyn ReplySource> = match (stall_ms, live_cfg) {
            (Some(ms), _) => Box::new(stream::StallAi::new(Duration::from_millis(ms))),
            (None, Some(cfg)) => Box::new(session_backend(
                cfg,
                system_prompt.clone(),
                prompt_context.clone(),
                tools,
                max_retries,
                max_tool_calls,
                registry,
                agents,
                steer,
                permissions,
                ask,
                tasks,
                web_search,
                skills_enabled.then_some(&skills),
                &subagents,
                hooks.as_ref(),
                round_budget,
                None,
                work_dir,
                memory_enabled,
            )),
            (None, None) => {
                // The subagent registry rides along with the dummy too: the
                // "subagent" demo streams a spawned agent's own turn on that
                // channel, which is the only offline way to drive an agent
                // view (docs/agents/agent-view-streaming.md).
                let dummy = DummyAi::with_startup_delay(config::startup_delay())
                    // ... plus the per-chunk pacing, so
                    // `ZEROTH_CHUNK_DELAY_MS` makes the demo dribble like a
                    // struggling model (docs/ui/slow-stream.md).
                    .with_chunk_delay(config::chunk_delay())
                    .with_agents(agents.clone())
                    // ... plus the mid-turn queue, so an offline demo takes
                    // a queued message after its tool round settles exactly
                    // like a real turn boundary (docs/input/queue.md), and
                    // the notice board beside it, so a background notice
                    // arriving mid-turn lands where that turn reads it
                    // (docs/tools/background.md).
                    .with_steer(steer.clone())
                    .with_background(registry.clone());
                // Offer the ask demo only where someone can answer it.
                let dummy = match ask {
                    Some(gate) => dummy.with_ask(gate.clone()),
                    None => dummy,
                };
                Box::new(match permissions {
                    Some(gate) => dummy.with_permissions(gate.clone()),
                    None => dummy,
                })
            }
        };
        // The current model follows whatever name the backend really answers
        // under, so the dummy fallback shows `dummy_model_name`.
        let active_model = backend.model_name();
        // Capability probe (docs/providers/reasoning.md, docs/tools/tools.md):
        // when a real backend is up but the stored settings do not say whether
        // its model reasons or sees images (a model picked via the
        // environment, or an upgraded first run predating the blob), fetch the
        // provider's `/models` once in the background and read the record from
        // it.
        let capability_probe = (live
            && (recorded_thinking.is_none()
                || recorded_vision.is_none()
                || recorded_speed.is_none()))
        .then(live_pair)
        .flatten()
        .map(|(p, m)| {
            let cfg = config::model_config_for(
                &providers,
                &env_file,
                p,
                m,
                temperature,
                None,
                None,
                None,
                None,
                None,
            );
            (p.to_string(), cfg)
        });
        Self {
            web_search: web_search.cloned(),
            providers,
            provider_issues,
            home: home.map(Path::to_path_buf),
            env_path_display: ui::display_cwd(&env_file_path, home),
            env_file,
            env_file_path,
            settings_path,
            project,
            persisted_selection: recorded
                .as_ref()
                .map(|s| (s.provider.clone(), s.model.clone())),
            temperature,
            tools,
            max_retries,
            max_tool_calls,
            system_prompt,
            prompt_context,
            stall_ms,
            env_context_window,
            env_provider,
            env_model: model_pin,
            active_provider,
            active_model,
            active_vision: live.then_some(recorded_vision).flatten(),
            active_context: live.then_some(recorded_context).flatten(),
            active_max_output: None,
            active_thinking: initial_thinking.as_ref().and_then(|(_, mode)| *mode),
            active_speed: live.then_some(initial_speed).flatten(),
            speed_known: live && recorded_speed.is_some(),
            session_selection: rollout,
            backend,
            real_backend: live,
            registry: registry.clone(),
            agents: agents.clone(),
            steer: steer.clone(),
            permissions: permissions.cloned(),
            ask: ask.cloned(),
            wakeup: None,
            work_dir: work_dir.cloned(),
            round_budget: round_budget.cloned(),
            tasks: tasks.clone(),
            subagents,
            // What the backend built above was handed: the same three gates,
            // so the first `refresh_skills` measures a real change rather than
            // the spelling difference between two ways of saying "on".
            skills_attached: live && tools && skills_enabled && skills.has_enabled(),
            skills,
            skills_enabled,
            memory_enabled,
            hooks,
            fetch_cancel: None,
            probe_pending: capability_probe.is_some(),
            session_start_held: false,
            thinking_seed: live.then_some(initial_thinking).flatten(),
            probe: capability_probe,
        }
    }

    // ----- 循环读取的内容 -----

    /// 回合在其上启动的后端。
    pub(crate) fn backend(&self) -> &dyn ReplySource {
        self.backend.as_ref()
    }

    /// 是否有真实 model 在回答——而非离线演示——headless
    /// 运行要求如此，除非明确要求演示
    /// （`docs/cli/headless.md`）。
    pub(crate) const fn is_real(&self) -> bool {
        self.real_backend
    }

    /// footer 显示的 model id（`docs/ui/footer.md`）。
    pub(crate) fn model_name(&self) -> String {
        self.backend.model_name()
    }

    /// 是否解析出了真实的 provider/model/key（离线
    /// 演示的反面）。banner 提示通过 `App::offline_demo` 读取它。
    pub(crate) fn is_real_backend(&self) -> bool {
        self.real_backend
    }

    /// 当前激活 model 的 id，以*选择*命名它的方式——重建和
    /// `/model` picker 的“当前”标记都以此为依据。
    pub(crate) fn active_model(&self) -> &str {
        &self.active_model
    }

    /// 返回当前可用于后台生成会话标题的真实模型配置；Dummy 或未配置模型返回 `None`。
    pub(crate) fn title_model_config(&self) -> Option<ModelConfig> {
        if !self.real_backend {
            return None;
        }
        let provider = self.active_provider.as_deref()?;
        self.config_for(provider, &self.active_model, None, None, None, None, None)
            .filter(ModelConfig::is_usable)
    }

    /// footer gauge + auto-compact 窗口：环境变量覆盖优先，否则为
    /// 当前激活 model 已知的窗口（`docs/architecture/compact.md`）。
    pub(crate) fn context_window(&self) -> Option<u64> {
        self.env_context_window.or(self.active_context)
    }

    /// **subagent** 的 gauge 所依据的窗口
    /// （`docs/agents/agent-context-gauge.md`）：继承 model 的类型共享
    /// [`context_window`](Self::context_window)，而固定到另一个
    /// model 的类型拥有的窗口是本会话从未学到的——列表只为
    /// *选中的* model 读取——所以那里只有 `ZEROTH_CONTEXT_WINDOW`
    /// 覆盖项能给出答案，而 `None` 隐藏该视图的 gauge，正如
    /// 未知窗口隐藏主 gauge 一样。
    pub(crate) fn agent_context_window(&self, inherits: bool) -> Option<u64> {
        if inherits {
            self.context_window()
        } else {
            self.env_context_window
        }
    }

    /// 当前激活 model 是否已知**不**接受图像——Ctrl+V
    /// 粘贴警告的门控（`docs/tools/tools.md`）。
    pub(crate) fn is_blind(&self) -> bool {
        self.active_vision == Some(false)
    }

    /// 这是否是仅测试用的卡死后端？它会忽略脚本化回复，所以
    /// `/compact` 和自动压缩会退出（`docs/input/interrupt.md`）。
    pub(crate) fn is_stalled_test_backend(&self) -> bool {
        self.stall_ms.is_some()
    }

    /// 启动时的 capability probe 是否仍未完成？门控其 `select!`
    /// 分支，这样迟到的结果无法撤销与它竞争的 `/model` 切换。
    pub(crate) fn probe_pending(&self) -> bool {
        self.probe_pending
    }

    /// `/login` 提示中命名的 `~` 相对 `.env` 路径。
    pub(crate) fn env_path_display(&self) -> &str {
        &self.env_path_display
    }

    /// 启动读取时在 provider 文件中发现的问题，用于
    /// bootstrap 的 toast——只取用一次（`docs/providers/user-providers.md`）。
    pub(crate) fn take_provider_issues(&mut self) -> Vec<String> {
        std::mem::take(&mut self.provider_issues)
    }

    /// 重新读取 provider 表，这样即将打开的页面基于
    /// 文件当前的样子构建——会话中途写入的 provider（无论是手动还是
    /// agent 自己写入）无需重启即可出现（`docs/providers/user-providers.md`）。
    ///
    /// 实时后端不受影响：它是从已解析的 config 构建的，
    /// 并继续在其上流式输出。只有接下来读取该表的东西——页面、
    /// 从页面做出的选择、稍后的重建——才会看到变化。保存到一半的
    /// 文件绝不能把正在运行的 model 的 provider 一并带走，因为
    /// 每次重建（`/settings` 旋钮、Ctrl+T）都会重新解析它，而一个
    /// 从表中消失的 provider 会导致一次无声跳过的重建：完全
    /// 无法使用的文件会让整张表保持原样，而可用的文件会在
    /// 当前激活 provider 不再给出可用定义时，保留它的定义。
    ///
    /// 每次都会返回文件的所有问题：启动时说过一次的问题
    /// 很容易被下一个 toast 淹没，而有人打开“缺少其 provider”
    /// 的页面的那一刻，正是再次说明它的时机。
    pub(crate) fn reload_providers(&mut self) -> Vec<String> {
        // 轮换和登出可能来自另一个终端。
        match std::fs::read_to_string(&self.env_file_path) {
            Ok(text) => self.env_file = EnvFile::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.env_file = EnvFile::default()
            }
            Err(error) => {
                return vec![zeroth::i18n::tui::credential_store_read_failed(
                    &error.to_string(),
                )];
            }
        }
        let in_use = self
            .active_provider
            .as_deref()
            .and_then(|id| Some((id, self.providers.get(id)?)));
        match config::load_providers(self.home.as_deref(), in_use) {
            Ok((providers, issues)) => {
                self.providers = providers;
                llm::keystore::set_provider_keys(
                    self.providers
                        .providers
                        .iter()
                        .map(|(id, p)| (id.clone(), p.key_env(id))),
                );
                issues
            }
            Err(reason) => vec![zeroth::i18n::tui::providers_kept(&reason)],
        }
    }

    /// 读取 provider key 所用的环境变量——“运行
    /// /login 来设置 X”的提示。
    pub(crate) fn key_env(&self, provider: &str) -> String {
        config::key_env_name(&self.providers, provider)
    }

    /// `/login` 流程显示的 **API-key** 行，每一行都标记
    /// 是否已能解析出 key。订阅型 provider 不在其中——
    /// 它没有可粘贴的 key（`docs/providers/copilot.md`）。
    pub(crate) fn provider_choices(&self) -> Vec<ProviderChoice> {
        config::provider_choices(&self.providers, &self.env_file)
    }

    pub(crate) fn connection_choices(&self) -> Vec<zeroth::app::ConnectionChoice> {
        self.providers
            .providers
            .iter()
            .filter(|(_, p)| !p.auth.key_optional())
            .filter_map(|(id, p)| {
                config::resolve_api_key(&self.providers, &self.env_file, id)?;
                Some(zeroth::app::ConnectionChoice {
                    provider: id.clone(),
                    name: p.name.clone(),
                })
            })
            .collect()
    }

    pub(crate) fn credential_warnings(&self) -> Vec<String> {
        llm::keystore::take_credential_warnings(&self.env_file_path)
    }

    pub(crate) fn disconnect_provider(
        &mut self,
        provider: &str,
    ) -> Result<(String, Vec<String>), String> {
        let name = self
            .providers
            .get(provider)
            .ok_or_else(|| zeroth::i18n::tui::provider_not_configured().to_string())?
            .name
            .clone();
        let key = self.key_env(provider);
        let fresh = std::fs::read_to_string(&self.env_file_path)
            .map(|text| EnvFile::parse(&text))
            .unwrap_or_else(|_| self.env_file.clone());
        let mut tokens: Vec<String> = [
            config::resolve_api_key(&self.providers, &self.env_file, provider),
            fresh.get(&key).map(str::to_string),
        ]
        .into_iter()
        .flatten()
        .collect();
        tokens.sort();
        tokens.dedup();
        let text = EnvFile::disconnect(&self.env_file_path, provider, &key, &[])
            .map_err(|error| zeroth::i18n::tui::connection_remove_failed(&error.to_string()))?;
        self.env_file = EnvFile::parse(&text);
        self.cancel_model_fetch();
        self.probe_pending = false;
        if let Some(active) = self.active_provider.clone()
            && self.key_env(&active) == key
            && let Some(cfg) = self.config_for(
                &active,
                &self.active_model.clone(),
                self.active_thinking,
                self.active_vision,
                self.active_context,
                self.active_max_output,
                self.chosen_tier(),
            )
        {
            self.rebuild_backend(cfg);
        }
        Ok((name, tokens))
    }

    pub(crate) fn save_connection(
        &mut self,
        provider: &str,
        env_var: &str,
        key: &str,
    ) -> Result<(), String> {
        let text = EnvFile::activate(&self.env_file_path, provider, env_var, key)
            .map_err(|error| zeroth::i18n::tui::connection_save_failed(&error.to_string()))?;
        self.env_file = EnvFile::parse(&text);
        self.refresh_backend();
        Ok(())
    }

    /// `/login` 流程显示的**本地 model** 行——key 可选的
    /// 服务器——每行都带有当前生效的地址
    /// （`docs/providers/local-models.md`）。
    pub(crate) fn local_choices(&self) -> Vec<LocalChoice> {
        config::local_choices(&self.providers, &self.env_file)
    }

    /// `/login` 对本地服务器做连接测试时所针对的内容：
    /// 用被测试的地址替换 provider 变量中所持值的 config——
    /// 由每个请求所用的同一语法补全——以及为它输入的 token，
    /// 否则就是已经能解析出的那个，正如真实请求会发送的那样。provider 的
    /// 标签随之用于判定语句，它自己的地址则作为
    /// 拼写错误的示例。provider 离开表时为 `None`。见
    /// `docs/providers/local-models.md`。
    pub(crate) fn local_test_config(
        &self,
        provider: &str,
        test: &ServerTest,
    ) -> Option<(String, String, ModelConfig)> {
        let definition = self.providers.get(provider)?;
        let sel = llm::Selection {
            provider_id: provider.to_string(),
            api_key: test
                .token
                .clone()
                .or_else(|| config::resolve_api_key(&self.providers, &self.env_file, provider)),
            // 由 block 固定位置的服务器就在其所在处测试。
            api_base: definition.api_base_env.as_ref().map(|_| test.host.clone()),
            ..llm::Selection::default()
        };
        let cfg = self.providers.model_config(&sel)?;
        Some((
            definition.name.clone(),
            config::own_address(definition),
            cfg,
        ))
    }

    /// 进程环境中导出的变量是否会覆盖 `/login` 刚为它保存到
    /// `.env` 中的值？环境变量会先被读取
    /// （`config::resolve_env`），所以一个含义不同的导出值才是
    /// 每个请求实际使用的内容。host 按它所命名的服务器比较
    /// （`localhost:1234` 和 `http://localhost:1234/v1` 是同一个地址），
    /// token 则按原样输入比较。见 `docs/providers/local-models.md`。
    pub(crate) fn exported_overrides(&self, provider: &str, var: &str, saved: &str) -> bool {
        let Some(exported) = std::env::var(var).ok().filter(|v| !v.is_empty()) else {
            return false;
        };
        let host_var = self
            .providers
            .get(provider)
            .and_then(|p| p.api_base_env.as_deref());
        if host_var != Some(var) {
            return exported != saved;
        }
        let base = |host: &str| {
            let test = ServerTest {
                host: host.to_string(),
                token: None,
            };
            self.local_test_config(provider, &test)
                .map(|(_, _, cfg)| cfg.api_base)
        };
        base(&exported) != base(saved)
    }

    /// 当前激活的 provider id，用于 `/model` picker 的“在此
    /// provider 内切换”默认值。
    pub(crate) fn active_provider(&self) -> Option<&str> {
        self.active_provider.as_deref()
    }

    /// 从 `config.json` 恢复的 thinking 状态，一次性交给 `App`。
    pub(crate) fn take_thinking_seed(&mut self) -> Option<Thinking> {
        self.thinking_seed.take()
    }

    /// 当前激活 model 的速度状态——每次切换、probe 和启动后
    /// 都传给 `App::set_speed`（`docs/providers/fast-mode.md`）。当
    /// model 未列出任何档位或尚不知晓时为 `None`。
    pub(crate) fn speed_state(&self) -> Option<SpeedState> {
        self.active_speed.clone()
    }

    /// 所选速度档位的 wire id——每次重建都会把它传入
    /// 请求（`None` = 标准）。
    fn chosen_tier(&self) -> Option<String> {
        self.active_speed.as_ref().and_then(|s| s.tier.clone())
    }

    /// 如果到期，bootstrap 时应启动的 capability probe。
    pub(crate) fn take_probe(&mut self) -> Option<(String, Option<ModelConfig>)> {
        self.probe.take()
    }

    // ----- 重建 -----

    /// 给定能力下 provider/model 解析出的 config，
    /// 若 provider 不在表中则为 `None`。`context` 是
    /// 构建请求所用的窗口——这里的优先级环境变量覆盖高于它，
    /// 正如它高于 gauge 一样（`docs/providers/ollama.md`）。
    #[allow(clippy::too_many_arguments)] // 一次后端配置所需的扁平参数集
    fn config_for(
        &self,
        provider: &str,
        model: &str,
        thinking: Option<ThinkingMode>,
        vision: Option<bool>,
        context: Option<u64>,
        max_output: Option<u64>,
        service_tier: Option<String>,
    ) -> Option<ModelConfig> {
        config::model_config_for(
            &self.providers,
            &self.env_file,
            provider,
            model,
            self.temperature,
            thinking,
            vision,
            self.env_context_window.or(context),
            max_output,
            service_tier,
        )
    }

    /// 该 provider 的 wire 是否**发送**上下文窗口？只有 Ollama 的
    /// （`options.num_ctx`），所以只有那里，学到窗口才会改变
    /// 请求的样子。
    fn wire_carries_window(&self, provider: &str) -> bool {
        self.providers
            .get(provider)
            .is_some_and(|p| p.wire_api == llm::WireApi::Ollama)
    }

    /// 用**完整**共享附加集为 `cfg` 重建后端——
    /// background registry、subagent registry（启用 `agent`
    /// 工具）以及 permission gate。会话中的每次（重）建都
    /// 经过这里：初始选择以及每次重绑（`/model` 切换、
    /// Ctrl+T thinking 变更、capability probe）都一样。
    fn rebuild_backend(&mut self, cfg: ModelConfig) {
        // 记录在这里，因为这是实际构建后端的唯一位置——
        // `set_tools`、`/model` 切换和 skill 开关都会落到它上面，
        // 其中任何一项都可能改变结论。
        self.skills_attached = self.skill_spec_offered();
        self.backend = Box::new(session_backend(
            cfg,
            self.system_prompt.clone(),
            self.prompt_context.clone(),
            self.tools,
            self.max_retries,
            self.max_tool_calls,
            &self.registry,
            &self.agents,
            &self.steer,
            self.permissions.as_ref(),
            self.ask.as_ref(),
            &self.tasks,
            self.web_search.as_ref(),
            self.skills_enabled.then_some(&self.skills),
            &self.subagents,
            self.hooks.as_ref(),
            self.round_budget.as_ref(),
            self.wakeup.as_ref(),
            self.work_dir.as_ref(),
            self.memory_enabled,
        ));
    }

    pub(crate) fn set_wakeup(&mut self, sink: zeroth::llm::tools::WakeupSink) {
        self.wakeup = Some(sink);
        self.refresh_backend();
    }

    /// 重建*当前*选择的 backend——每个会改变请求形态的
    /// `/settings` 旋钮都需要它。在 dummy 上是 no-op（没有
    /// 请求需要重塑），在 config 不可用的选择上也是。
    /// 见 `docs/state/settings.md`。
    fn refresh_backend(&mut self) {
        if !self.real_backend {
            return;
        }
        if let Some(provider) = self.active_provider.clone()
            && let Some(cfg) = self
                .config_for(
                    &provider,
                    &self.active_model.clone(),
                    self.active_thinking,
                    self.active_vision,
                    self.active_context,
                    self.active_max_output,
                    self.chosen_tier(),
                )
                .filter(ModelConfig::is_usable)
        {
            self.rebuild_backend(cfg);
        }
    }

    /// 随 `/cd` 移动会话的环境块：从 `cwd` 重新组合 system
    /// prompt（persona → environment）及其运行时部分，然后
    /// 重建后端，使下一个请求指明移动后的目录。
    ///
    /// 该块在启动时只组合一次，所以过去移动后会
    /// 让 model 以为仍在启动目录中——工具调用
    /// 跟随句柄，而 prompt 没有
    /// （`docs/state/change-directory.md` *Cache*）。在边界上重新组合
    /// 与 `/model` 重建使用的是同一个接缝；prompt-cache 键是按
    /// 进程的，所以移动除该块自身的 token 外
    /// 不会给对话带来任何成本。
    pub(crate) fn set_working_dir(&mut self, cwd: &Path) {
        self.system_prompt = config::system_prompt(cwd).map(|prompt| {
            if self.round_budget.is_some() {
                llm::backend::augment_with_headless(&prompt)
            } else {
                prompt
            }
        });
        self.prompt_context = config::prompt_context(cwd);
        self.refresh_backend();
    }

    /// `/settings` 的 **Tools** 旋钮：从此开始提供（或不再提供）
    /// 工具集。见 `docs/state/settings.md`。
    pub(crate) fn set_tools(&mut self, tools: bool) {
        self.tools = tools;
        self.refresh_backend();
    }

    /// 会话是否根本运行其 hooks——`/settings` 的 **Hooks**
    /// 行（`docs/tools/hooks.md`）。运行的内容是已配置 hooks 中
    /// 受信任的部分（`docs/state/config-review.md`）。
    pub(crate) fn hooks_enabled(&self) -> bool {
        self.hooks.as_ref().is_some_and(|setup| setup.enabled)
    }

    /// 替换会话运行的已解析 hooks config——信任接缝
    /// （`docs/state/config-review.md`）：每个审查答案和 `/hooks` 开关
    /// 都会重绑用户和项目 hooks 中受信任的部分。即使
    /// 文件为空，setup 也存在，因此可以换入一个。重建
    /// 会把它带入下一次后端构建；实时句柄
    /// （gate、transcript、SessionStart sources）原样随行。
    pub(crate) fn set_hooks_file(&mut self, file: zeroth::hooks::HooksFile) {
        if let Some(setup) = self.hooks.as_mut() {
            setup.file = std::sync::Arc::new(file);
        }
        self.refresh_backend();
    }

    /// 排队一个 `SessionStart` source（`startup` / `resume` / `clear`）——
    /// 由下一次 [`fire_session_start`](Self::fire_session_start) 触发，或者
    /// 当会话没有 hooks 或没有真实后端可触发时，由下一回合的 drain
    /// 触发（`docs/tools/hooks.md`）。没有 hooks 时为 no-op。
    fn push_session_source(&self, source: &str) {
        if let Some(setup) = &self.hooks
            && let Ok(mut sources) = setup.handles.sources.lock()
        {
            sources.push(source.to_string());
        }
    }

    /// **边界**事件触发的 sink（`docs/tools/hooks.md`）：没有真实后端时为 `None`
    /// ——离线演示不运行任何 hooks，因此也不触发
    /// 边界事件——或者没有 hooks 可运行时也是。
    fn boundary_hook_sink(&self) -> Option<zeroth::llm::hooks::CommandHooks> {
        if !self.real_backend {
            return None;
        }
        self.hooks
            .as_ref()
            .and_then(|setup| setup.command_hooks(&self.model_name()))
    }

    /// 立即在后台触发已排队的 `SessionStart` source——
    /// 的时序：用户可以立刻输入，第一回合
    /// 等待 hooks，因此它们的上下文仍能落位（`docs/tools/hooks.md`）。
    /// 没有 hooks 或没有真实后端时，source 会继续排队，等待
    /// 第一个同时具备两者的回合。
    pub(crate) fn fire_session_start(&self) {
        if self.session_start_held {
            return;
        }
        if let Some(hooks) = self.boundary_hook_sink() {
            hooks.fire_session_start();
        }
    }

    /// 在启动审查询问可以运行什么时暂缓 `SessionStart`
    /// （`docs/state/config-review.md`）：每次触发都会让其 source 保持排队。
    pub(crate) fn hold_session_start(&mut self) {
        self.session_start_held = true;
    }

    /// 审查已回答：用它信任的 hooks 触发被暂缓的内容。
    pub(crate) fn release_session_start(&mut self) {
        self.session_start_held = false;
        self.fire_session_start();
    }

    /// 对话即将结束——`reason` 为 `clear`（`/clear`）、`resume`
    /// （`/resume` 切换走）或 `prompt_input_exit`（退出）：
    /// `SessionEnd` 会指明结束的对话，所以要**在**
    /// recorder 继续之前调用它。任何没有回合读取的 `SessionStart` 上下文都会
    /// 先被遗忘。一个 `SessionStart` 从未触发的对话——
    /// 仍在排队：hooks 关闭、还没有真实后端、裸 `--resume` 启动
    /// 仍停在 picker 中——对 hooks 而言从未开始，所以其结束也不会
    /// 被宣布，其待处理 source 也随之消失。sink 内部有界
    /// （整个事件 2 秒），所以任何路径都不会卡在 hook 上。
    pub(crate) fn end_conversation(&self, reason: &str) {
        use zeroth::llm::hooks::HookSink;
        let Some(setup) = &self.hooks else {
            return;
        };
        setup.handles.discard_session_start();
        let never_started = setup
            .handles
            .sources
            .lock()
            .map(|mut queue| {
                let pending = !queue.is_empty();
                queue.clear();
                pending
            })
            .unwrap_or(false);
        if never_started {
            return;
        }
        if let Some(hooks) = self.boundary_hook_sink() {
            hooks.session_end(reason);
        }
    }

    /// 取代它的对话开始了：在后台以 `source` 触发 `SessionStart`
    /// ——在 recorder 继续**之后**调用它，以便
    /// 事件指明新对话。
    pub(crate) fn begin_conversation(&self, source: &str) {
        self.push_session_source(source);
        self.fire_session_start();
    }

    /// 用 `source` 替换所有待处理 source——启动路径的变体：
    /// `--continue`/`--resume` 启动跨越的是 *resume* 边界，而不是
    /// bootstrap 在尚不知情时种下的 startup 边界（`docs/tools/hooks.md`）。
    pub(crate) fn set_session_source(&self, source: &str) {
        if let Some(setup) = &self.hooks
            && let Ok(mut sources) = setup.handles.sources.lock()
        {
            sources.clear();
            sources.push(source.to_string());
        }
    }

    /// 将下一个生成的回合标记为**循环发起**（background
    /// 完成后的后续回合）：其 prompt 是合成的，所以
    /// `UserPromptSubmit` hook 不得为它触发（`docs/tools/hooks.md`）。
    pub(crate) fn mark_synthetic_turn(&self) {
        self.store_synthetic_flag(true);
    }

    /// 丢弃无人消费的 synthetic-turn 标记——在每个
    /// **用户**回合之前调用。只有运行该回合 hooks 的 sink 才会消费该标记，
    /// 所以过去在 hooks 关闭时（或在运行
    /// 无 hooks 的离线演示时）设置的标记会存活到其回合之后，并让用户下一个真实
    /// prompt 的 `UserPromptSubmit` 静默（`docs/tools/hooks.md`）。
    pub(crate) fn clear_synthetic_turn(&self) {
        self.store_synthetic_flag(false);
    }

    fn store_synthetic_flag(&self, synthetic: bool) {
        if let Some(setup) = &self.hooks {
            setup
                .handles
                .synthetic_turn
                .store(synthetic, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// `/settings` 的 **Hooks** 旋钮：运行用户的生命周期 hooks，
    /// 或不运行。后端会被重建，以便下一回合真正停止（或
    /// 开始）查询它们——不存在会漂移的第二份标志副本。
    pub(crate) fn set_hooks(&mut self, enabled: bool) {
        if let Some(setup) = self.hooks.as_mut() {
            setup.enabled = enabled;
        }
        self.refresh_backend();
    }

    /// `/settings` 的 **Memory** 旋钮：从此开始是否提供 `remember` 工具
    /// （`docs/state/agent-memory.md`）。执行一次重建，使下一
    /// 回合的请求真正获得（或失去）该 spec。
    pub(crate) fn set_memory(&mut self, enabled: bool) {
        self.memory_enabled = enabled;
        self.refresh_backend();
    }

    /// `/settings` 的 **Skills** 旋钮：从此开始是否提供 `skill` 工具
    /// 及其列表（`docs/tools/skills.md`）。
    pub(crate) fn set_skills(&mut self, enabled: bool) {
        self.skills_enabled = enabled;
        self.refresh_backend();
    }

    /// 现在构建是否会把 `agent` spec 放到 wire 上——agent
    /// 类型列表所依赖的门控（`docs/agents/subagents.md`）。registry
    /// 会附加到每次真实构建，所以这就是 tools 旋钮加上
    /// dummy，后者脚本化其 agent 演示，而不是被提供 spec。
    pub(crate) fn agents_offered(&self) -> bool {
        self.real_backend && self.tools
    }

    /// 现在构建是否会把 `skill` spec 放到 wire 上：`with_skills`
    /// 应用的三个门控（是否启用 tools、`/settings` 的
    /// **Skills** 行，以及确有启用的项），再加上 dummy——它
    /// 永远不会被交给 registry，所以永远不会过期。
    fn skill_spec_offered(&self) -> bool {
        self.real_backend && self.tools && self.skills_enabled && self.skills.has_enabled()
    }

    /// 在 registry 内容变动后重新附加它——`/skills` 菜单
    /// 启用或禁用 skill，或者每回合重扫发现（或失去）
    /// 一个。句柄是共享的，所以 executor 和列表已经看到
    /// 变化；这仅关乎**工具集**，而工具集在
    /// `with_skills` 运行时决定：禁用最后一个 skill 必须撤回 spec，
    /// 而不是留下一个只会失败的工具（`docs/tools/skills.md`）。
    ///
    /// 仅当该结论实际翻转时才重建。切换五个 skills 中的一个
    /// 不会改变请求的形态，而这段代码每回合都运行——
    /// 无条件重建会为每一回合白白重新推导整个后端。
    pub(crate) fn refresh_skills(&mut self) {
        if self.skill_spec_offered() != self.skills_attached {
            self.refresh_backend();
        }
    }

    /// `/settings` 的 **Error retry** 旋钮：从此开始失败请求
    /// 重试多少次。
    pub(crate) fn set_max_retries(&mut self, max_retries: u32) {
        self.max_retries = max_retries;
        self.refresh_backend();
    }

    /// `/settings` 的 **Temperature** 旋钮：`None` 完全不发送
    /// `temperature`，交由 provider 决定。
    pub(crate) fn set_temperature(&mut self, temperature: Option<f32>) {
        self.temperature = temperature;
        self.refresh_backend();
    }

    /// `/settings` 的 **Max tool calls** 旋钮：一回合可以运行
    /// 多少个工具轮次，`0` 表示不限制。
    pub(crate) fn set_max_tool_calls(&mut self, max_tool_calls: usize) {
        self.max_tool_calls = max_tool_calls;
        self.refresh_backend();
    }

    /// 切换到 `/model` picker 的一行：为所选
    /// provider/model 重建后端并采纳其能力，同时持久化该选择，使
    /// 它成为下次运行的默认值。config 不可用（无 key）时返回 `false`——
    /// 当前后端保持不变，由调用方说明原因。
    #[allow(clippy::too_many_arguments)] // 一次模型切换所需的扁平参数集
    pub(crate) fn switch_to(
        &mut self,
        provider: &str,
        id: &str,
        thinking: Option<&Thinking>,
        vision: Option<bool>,
        context: Option<u64>,
        max_output: Option<u64>,
        service_tiers: Vec<ServiceTier>,
    ) -> bool {
        let mode = thinking.and_then(|(_, mode)| *mode);
        // 当新 model 列出相同档位时，/fast 选择会跨切换延续——
        // 会为任何支持它的 model 保留已配置的档位——否则回退到
        // 标准（docs/providers/fast-mode.md）。
        let speed = SpeedState::new(service_tiers, self.chosen_tier());
        let tier = speed.as_ref().and_then(|s| s.tier.clone());
        let Some(cfg) = self
            .config_for(provider, id, mode, vision, context, max_output, tier)
            .filter(ModelConfig::is_usable)
        else {
            return false;
        };
        self.rebuild_backend(cfg);
        // 选中的行命名的 model 由 provider 提供，所以从此开始
        // 一次性后端可以从它推导。
        self.real_backend = true;
        self.active_provider = Some(provider.to_string());
        self.active_model = id.to_string();
        self.active_vision = vision;
        self.active_context = context;
        self.active_max_output = max_output;
        self.active_thinking = mode;
        self.active_speed = speed;
        self.speed_known = true;
        // 该切换亲手了解其支持情况——仍在进行中的启动
        // probe 已过期。
        self.probe_pending = false;
        self.persisted_selection = Some((provider.to_string(), id.to_string()));
        let selection = ModelSelection::new(provider, id)
            .with_thinking(Some(config::thinking_settings_of(thinking)))
            .with_vision(vision)
            .with_context(context)
            .with_speed(SpeedSettings::recorded(true, self.active_speed.as_ref()));
        // 从此开始这是本目录的选择——也是任意位置最后做出的
        // 选择，即下一个新目录启动时采用的值。
        config::save_selection(self.settings_path.as_deref(), &self.project, &selection);
        // ……以及本会话自己的选择，由其 rollout 记录
        // （docs/state/session-model.md）。
        self.session_selection = Some(selection);
        // 此前一直运行离线演示的会话——先 `/login` 再
        // 选择——其 `startup` 仍在排队：现在会在
        // 让它成真的后端上触发（docs/tools/hooks.md）。对已经真实的会话是 no-op。
        self.fire_session_start();
        true
    }

    /// 让恢复的对话回到其 rollout 记录的 model
    /// （`docs/state/session-model.md`）：一次 [`switch_to`](Self::switch_to) 减去
    /// `config.json` 写入——resume 不做任何选择，目录的
    /// 条目仍是*新*会话的起点。记录的 thinking
    /// 模式、vision 和窗口随重建一起带上；记录从未
    /// 学到的事实（在其 probe 回答前记录的会话）会再次
    /// 探测，遵循启动规则——由调用方启动
    /// [`take_probe`](Self::take_probe)。
    ///
    /// 当环境变量固定项优先于记录（启动
    /// 优先级，`llm::env_outranks`）或无法为其解析出可用 config 时
    /// （provider 不在表中，或它的 key 已消失）拒绝；此时
    /// 会话保留它已有的 model。
    pub(crate) fn restore(&mut self, recorded: &ModelSelection) -> Restore {
        if llm::env_outranks(
            self.env_provider.as_deref(),
            self.env_model.as_deref(),
            recorded,
        ) {
            return Restore::Pinned;
        }
        // 已经完全在这个 model 上——常见情形是在目录条目就是
        // 该对话所运行条目的目录中执行 `--continue`：无需重建，且
        // 为它排队的 probe 会继续排队，而不会被
        // 一个相同的 probe 替换。比较的是整个选择，而不是
        // 该对：携带另一个 Ctrl+T 模式的记录仍会恢复。
        if self.session_selection.as_ref() == Some(recorded) {
            return Restore::AlreadyActive;
        }
        // 外层 None = 支持情况未知（probe）；Some(None) = 已知
        // 不支持 reasoning；Some(Some(state)) = 为 Ctrl+T 循环提供种子。
        let thinking: Option<Option<Thinking>> = recorded
            .thinking
            .as_ref()
            .filter(|thinking| thinking.has_verified_modes())
            .map(llm::ThinkingSettings::to_selection);
        let seed = thinking.clone().flatten();
        let mode = seed.as_ref().and_then(|(_, mode)| *mode);
        // 以同样方式记录 `/fast` 状态（docs/providers/fast-mode.md）：blob
        // 的档位以及其中选中的档位，记录从未学到任何档位
        // 时为 `None`——因此切换到 fast 的对话会回到该状态，
        // 而不是无声地以标准速度运行。
        let speed = recorded.speed.as_ref().and_then(SpeedSettings::to_state);
        let tier = speed.as_ref().and_then(|s| s.tier.clone());
        let Some(mut cfg) = self
            .config_for(
                &recorded.provider,
                &recorded.model,
                mode,
                recorded.vision,
                recorded.context,
                // 旧记录没有 max_output：让静态行或 wire 默认值兜底。
                None,
                tier,
            )
            .filter(ModelConfig::is_usable)
        else {
            return Restore::Unusable;
        };
        let seed = verified_thinking(&cfg, thinking.clone());
        let mode = seed.as_ref().and_then(|(_, mode)| *mode);
        cfg.thinking = mode;
        self.rebuild_backend(cfg);
        self.real_backend = true;
        self.active_provider = Some(recorded.provider.clone());
        self.active_model = recorded.model.clone();
        self.active_vision = recorded.vision;
        self.active_context = recorded.context;
        self.active_thinking = mode;
        self.active_speed = speed;
        self.speed_known = recorded.speed.is_some();
        self.session_selection = Some(
            recorded.clone().with_thinking(
                seed.as_ref()
                    .map(|state| config::thinking_settings_of(Some(state)))
                    .or_else(|| {
                        thinking
                            .as_ref()
                            .map(|_| llm::ThinkingSettings::unsupported())
                    }),
            ),
        );
        // 记录从未学到的东西，由 probe 查明——即启动
        // 规则（docs/providers/reasoning.md，docs/tools/tools.md，docs/providers/fast-mode.md）。它会
        // 替换为被本记录取代的 model 仍在排队的任何 probe。
        self.probe = (thinking.is_none() || recorded.vision.is_none() || recorded.speed.is_none())
            .then(|| {
                let cfg = config::model_config_for(
                    &self.providers,
                    &self.env_file,
                    &recorded.provider,
                    &recorded.model,
                    self.temperature,
                    None,
                    None,
                    None,
                    None,
                    None,
                );
                (recorded.provider.clone(), cfg)
            });
        self.probe_pending = self.probe.is_some();
        Restore::Restored(seed)
    }

    /// 会话自身的记录，用于 rollout 的 `model` 记录
    /// （`docs/state/session-model.md`）；在 dummy 上为 `None`。
    pub(crate) fn session_selection(&self) -> Option<&ModelSelection> {
        self.session_selection.as_ref()
    }

    /// 重绑*下一个*回合的 backend，使 Ctrl+T thinking 模式随其
    /// 请求发送（运行中的回合在自己的线程上流式输出，不受影响——
    /// `/model` 模式）。无可用的 config 的 model 保持不变。
    pub(crate) fn rebind_thinking(&mut self, mode: ThinkingMode) {
        if !self.real_backend {
            return; // 无可重绑：dummy 没有可承载模式的请求
        }
        self.active_thinking = Some(mode);
        if let Some(provider) = self.active_provider.clone()
            && let Some(cfg) = self
                .config_for(
                    &provider,
                    &self.active_model.clone(),
                    Some(mode),
                    self.active_vision,
                    self.active_context,
                    self.active_max_output,
                    self.chosen_tier(),
                )
                .filter(ModelConfig::is_usable)
        {
            self.rebuild_backend(cfg);
        }
    }

    /// 重绑*下一个*回合的 backend，使 `/fast` 选择随其
    /// 请求发送（`docs/providers/fast-mode.md`）——`rebind_thinking` 的孪生：运行中的
    /// 回合在自己的线程上流式输出，不受影响。`tier` 是所选
    /// 档位的 wire id，标准为 `None`；未列出任何档位的 model 没有
    /// 可移动的状态，保持不变。
    pub(crate) fn rebind_speed(&mut self, tier: Option<String>) {
        if !self.real_backend {
            return; // 无可重绑：dummy 没有可承载档位的请求
        }
        let Some(speed) = self.active_speed.as_mut() else {
            return;
        };
        speed.tier = tier;
        if let Some(provider) = self.active_provider.clone()
            && let Some(cfg) = self
                .config_for(
                    &provider,
                    &self.active_model.clone(),
                    self.active_thinking,
                    self.active_vision,
                    self.active_context,
                    self.active_max_output,
                    self.chosen_tier(),
                )
                .filter(ModelConfig::is_usable)
        {
            self.rebuild_backend(cfg);
        }
    }

    /// 将当前选择及其 reasoning 状态一并持久化。只写入
    /// `config.json` 已为本目录记录的那一对：被环境变量覆盖的选择
    /// 绝不写回（环境变量始终优先，绝不固化），所以持久化其 thinking
    /// 会劫持已保存的默认值。会话自身的记录
    /// 无论哪种情况都会跟随（`docs/state/session-model.md`）：
    /// 以条目之外的 model 恢复的对话仍会
    /// 在其 rollout 中保持事实新鲜。
    pub(crate) fn persist(&mut self, thinking: Option<&Thinking>) {
        if !self.real_backend {
            return; // dummy 没有可描述的选择
        }
        let Some(provider) = self.active_provider.clone() else {
            return;
        };
        let selection = ModelSelection::new(&provider, &self.active_model)
            .with_thinking(Some(config::thinking_settings_of(thinking)))
            .with_vision(self.active_vision)
            .with_context(self.active_context)
            // 档位仍未知时完全不写——空
            // blob 会阻止下次启动时的 probe
            // （`SpeedSettings::recorded`，docs/providers/fast-mode.md）。
            .with_speed(SpeedSettings::recorded(
                self.speed_known,
                self.active_speed.as_ref(),
            ));
        if self
            .persisted_selection
            .as_ref()
            .is_some_and(|(p, m)| *p == provider && *m == self.active_model)
        {
            config::save_capabilities(self.settings_path.as_deref(), &self.project, &selection);
        }
        self.session_selection = Some(selection);
    }

    /// 应用 `provider` 的 capability probe 答案（`docs/providers/reasoning.md`，
    /// `docs/tools/tools.md`）：读取当前激活 model 的记录，采纳其 reasoning /
    /// vision / context，当这改变请求形态时重绑下一回合的 backend，
    /// 并持久化，以便后续启动从文件提供种子
    /// 而不是探测。不再激活的 provider 的记录会被忽略。
    pub(crate) fn apply_probe(
        &mut self,
        provider: &str,
        models: &[ModelEntry],
    ) -> Option<Option<Thinking>> {
        if self.active_provider.as_deref() != Some(provider) {
            return None;
        }
        let entry = models.iter().find(|m| m.id == self.active_model);
        let vision = entry.and_then(|entry| entry.vision);
        let context = entry.and_then(|entry| entry.context);
        let max_output = entry.and_then(|entry| entry.max_output);
        let thinking = entry
            .and_then(|entry| entry.reasoning.clone())
            .map(|support| {
                let mode = self.active_thinking.filter(|&mode| support.supports(mode));
                (support, mode)
            });
        let thinking = match self.config_for(
            provider,
            &self.active_model,
            None,
            vision,
            context,
            max_output,
            None,
        ) {
            Some(cfg) => verified_thinking(&cfg, Some(thinking)),
            None => thinking,
        };
        // 列出的速度档位，仅当记录仍提供当前 /fast 选择时
        // 才保留它（docs/providers/fast-mode.md）。
        let speed = SpeedState::new(
            entry
                .map(|entry| entry.service_tiers.clone())
                .unwrap_or_default(),
            self.chosen_tier(),
        );
        let tier = speed.as_ref().and_then(|s| s.tier.clone());
        // 当某事物实际改变请求时才重绑：要随请求发送的 thinking 模式、
        // 一个已知失明且其附件必须降级的 model
        // （Some(true)/None 都会附加——无需为它重绑）、记录不再列出的
        // 选中档位，或者——在唯一发送
        // 它的 wire 上——现在已知的窗口（docs/providers/ollama.md）。
        let window_matters = context.is_some() && self.wire_carries_window(provider);
        let tier_dropped = tier != self.chosen_tier();
        if (thinking.as_ref().and_then(|(_, mode)| *mode) != self.active_thinking
            || vision == Some(false)
            || max_output != self.active_max_output
            || window_matters
            || tier_dropped)
            && let Some(cfg) = self
                .config_for(
                    provider,
                    &self.active_model.clone(),
                    thinking.as_ref().and_then(|(_, mode)| *mode),
                    vision,
                    context,
                    max_output,
                    tier,
                )
                .filter(ModelConfig::is_usable)
        {
            self.rebuild_backend(cfg);
        }
        self.active_vision = vision;
        self.active_context = context;
        self.active_thinking = thinking.as_ref().and_then(|(_, mode)| *mode);
        self.active_speed = speed;
        self.speed_known = true;
        self.persist(thinking.as_ref());
        Some(thinking)
    }

    /// `/compact` 回合所运行的、一次性**无 tools** 后端（
    /// 发送不带工具的 summarize 请求）：同样的 persona +
    /// environment prompt，不注入 background-notice。见 `docs/architecture/compact.md`。
    ///
    /// 当会话本身未与真实 model 通信时（dummy、
    /// `ZEROTH_DUMMY` 或卡死的测试后端）为 `None`，调用方
    /// 随后会回退到会话后端（dummy 会脚本化一个仅文本的
    /// 预设摘要）。那唯一一处 [`Self::real_backend`] 检查至关重要：
    /// 改为以*可用的 config* 作为门控只能证明某个 key 已解析，因此
    /// 一个已配置但未选中 model 的 provider 会针对
    /// `dummy_model_name` 做摘要，并让该回合以 HTTP 错误失败。
    pub(crate) fn compact_backend(
        &self,
        thinking: Option<ThinkingMode>,
        auto: bool,
    ) -> Option<LlmBackend> {
        if !self.real_backend {
            return None;
        }
        self.active_provider
            .as_deref()
            .and_then(|provider| {
                self.config_for(
                    provider,
                    &self.active_model,
                    thinking,
                    self.active_vision,
                    self.active_context,
                    self.active_max_output,
                    self.chosen_tier(),
                )
            })
            .filter(ModelConfig::is_usable)
            .map(|cfg| {
                let model = cfg.model.clone();
                let mut backend = LlmBackend::for_compact(cfg, self.system_prompt.clone());
                // compact 事件（docs/tools/hooks.md）：PreCompact 的上下文
                // 成为额外的摘要指令，PostCompact 听到
                // 摘要——通过 wrapper 实现，因此普通的会话
                // 事件（UserPromptSubmit、Stop、source drain）绝不会
                // 为摘要回合触发。
                if let Some(inner) = self
                    .hooks
                    .as_ref()
                    .and_then(|setup| setup.command_hooks(&model))
                {
                    backend = backend.with_hooks(std::sync::Arc::new(
                        zeroth::llm::hooks::CompactHooks::new(inner, auto),
                    ));
                }
                backend
            })
    }

    // ----- `/model` 抓取与 `/login` key 写入 -----

    /// 启动 `/model` picker 的抓取：先取消进行中的抓取，然后在线程外
    /// 并行 GET **每个**已配置 provider 的列表（picker
    /// 在各项返回时显示并合并它们）。返回正在抓取的 provider 数量
    /// ——`0` 表示一个都未配置，调用方应引导
    /// 用户去 `/login`。
    pub(crate) fn begin_model_fetch(
        &mut self,
        tx: &tokio::sync::mpsc::UnboundedSender<ModelFetch>,
    ) -> usize {
        self.cancel_model_fetch();
        // 每个拥有可解析凭据的 provider——粘贴的 key *或*
        // 订阅型 provider 存储的 token。`provider_choices` 回答的是另一个
        // 问题（哪些 provider 在 `/login` 中提供 key 输入框），
        // 从该列表抓取会让已登录的 GitHub Copilot
        // 在 picker 中完全没有 model（`docs/providers/copilot.md`）。
        let configured: Vec<ProviderChoice> =
            config::all_provider_choices(&self.providers, &self.env_file)
                .into_iter()
                .filter(|c| c.configured)
                .collect();
        if configured.is_empty() {
            return 0;
        }
        let cancel = CancelToken::new();
        self.fetch_cancel = Some(cancel.clone());
        for choice in &configured {
            let cfg = self.config_for(&choice.id, &self.active_model, None, None, None, None, None);
            // block 的静态 catalog 会在其自身 `/models`
            // 不提供时给出答案（`docs/research/deepseek-adaptation.md`）。
            let statics = cfg
                .as_ref()
                .map(|cfg| {
                    zeroth::llm::models::static_entries(
                        &choice.id,
                        &self.providers.route_catalog(cfg),
                    )
                })
                .unwrap_or_default();
            spawn_model_fetch(
                choice.name.clone(),
                cfg,
                statics,
                cancel.clone(),
                tx.clone(),
            );
        }
        configured.len()
    }

    /// 取消进行中的 `/model` 抓取——picker 关闭、选中了某行
    /// 或应用正在退出。其分离的 worker 会因取消而退出。
    pub(crate) fn cancel_model_fetch(&mut self) {
        if let Some(cancel) = self.fetch_cancel.take() {
            cancel.cancel();
        }
    }

    /// 清除 capability-probe 门控：它的答案已到达（或现在已无意义）。
    pub(crate) fn settle_probe(&mut self) {
        self.probe_pending = false;
    }

    /// 将 API key 持久化到 `.env` 存储并刷新内存副本，
    /// 以便下一次 `/model` 抓取或切换立即解析它。该值
    /// 绝不进入进程环境——`set_var` 是 `unsafe`，而本 crate
    /// 禁止使用。`Err` 携带调用方显示的消息。
    pub(crate) fn save_api_key(&mut self, env_var: &str, key: &str) -> Result<(), String> {
        match EnvFile::update(&self.env_file_path, env_var, key) {
            Ok(updated) => {
                self.env_file = EnvFile::parse(&updated);
                Ok(())
            }
            Err(e) => Err(zeroth::i18n::tui::could_not_write(
                &self.env_file_path.display().to_string(),
                &e.to_string(),
            )),
        }
    }
}

/// [`ModelSession::restore`] 对恢复对话所记录的
/// model 做了什么（`docs/state/session-model.md`）。
pub(crate) enum Restore {
    /// 会话现在运行该记录；给 `App` 的 Ctrl+T 种子（`None`
    /// = 该 model 没有 thinking，或其支持情况仍未知且
    /// 有 probe 在排队）。
    Restored(Option<Thinking>),
    /// 会话已经正好在运行该记录——没有重建任何东西，
    /// 也无需同步任何东西。
    AlreadyActive,
    /// 环境变量固定项优先于记录——会话保留
    /// 固定的 model，静默处理：该固定项是用户自己的行为。
    Pinned,
    /// 无法为记录解析出可用 config——会话保留它现有的
    /// model，由调用方说明原因。
    Unusable,
}

/// 一次 resume 对已记录 model 做了什么
/// （[`Session::restore_session_model`]，`docs/state/session-model.md`）。
pub(crate) struct ModelRestore {
    /// 会话现在运行该记录——这是告知 recorder 的内容，这样它无法
    /// 兑现的记录会被保留，而不是被
    /// 回退覆盖。
    pub(crate) honoured: bool,
    /// 为什么无法兑现——调用方**最后**弹出的 toast，这样
    /// 可操作的失败优先于它本来会
    /// 与之共用一行的 checkpoint 确认。
    pub(crate) failure: Option<String>,
}

/// 使用**完整共享附加集**构建会话 [`LlmBackend`]——
/// 边界对用户生命周期 hooks 所知道的一切
/// （`docs/tools/hooks.md`），持有它们以便**每次**后端重建都重新附加它们——
/// registry 的模式，原因相同：遗漏它们的重建
/// 会在该会话余下的时间里静默停止防护。
///
/// *sink* 每次重建时构建而非存储，因为 payload
/// 携带 model 名称，而 `/model` 切换绝不能把过期的名字留在
/// 请求里。
#[derive(Debug, Clone)]
pub(crate) struct HookSetup {
    /// 已解析的 `hooks.json`。
    pub(crate) file: std::sync::Arc<zeroth::hooks::HooksFile>,
    /// 会话的启动 id——payload 的 `session_id`，直到
    /// recorder 发布该对话的 id（对于
    /// 新会话的首次对话，它就是同一个 id，`docs/tools/hooks.md`）。
    pub(crate) session_id: String,
    /// 处理器运行的位置。
    pub(crate) cwd: std::path::PathBuf,
    /// `*_PROJECT_DIR` 指向的内容：项目根目录
    /// （`trust::hooks_project_dir`），在仓库外则为 `cwd`。
    pub(crate) project_dir: std::path::PathBuf,
    /// tty-detach 辅助程序，使 hook 子进程像
    /// 其他所有 shell 子进程一样与终端分离（`docs/tools/tty-detach.md`）。
    pub(crate) detach_helper: Option<std::path::PathBuf>,
    /// `/settings` 的 **Hooks** 行。`false` 不附加任何东西，因此会话中途
    /// 将其关闭会真正停止运行它们。
    pub(crate) enabled: bool,
    /// 实时句柄——gate（Ctrl+T 循环能到达紧随其后的
    /// payload）、recorder 发布的对话、已排队及
    /// 后台的 SessionStart，以及 synthetic-turn 标记——共享到
    /// 每个构建出的 sink 中，在每次重建后存活（`docs/tools/hooks.md`）。
    pub(crate) handles: zeroth::llm::hooks::HookHandles,
    /// 用户的主目录，被拒绝调用的单元格用它命名其 hook 的
    /// `hooks.json`——`~/.zeroth/hooks.json`，正如启动审查
    /// 命名它那样（`docs/tools/hooks.md` *What the user sees*）。
    pub(crate) home: Option<std::path::PathBuf>,
}

impl super::conversation::Conversation {
    /// 启动 [`ModelSession`] 已排队的 capability probe（如果有）——
    /// 在 bootstrap 时，以及在 resume 到一个记录从未学到事实的 model 后
    /// （`docs/state/session-model.md`）。其答案落在
    /// `probe_rx`，由 `probe_pending` 门控。
    pub(crate) fn spawn_pending_probe(&mut self) {
        if let Some((provider, cfg)) = self.models.take_probe() {
            let statics = cfg
                .as_ref()
                .map(|cfg| {
                    zeroth::llm::models::static_entries(
                        &provider,
                        &self.models.providers.route_catalog(cfg),
                    )
                })
                .unwrap_or_default();
            spawn_model_fetch(
                provider,
                cfg,
                statics,
                CancelToken::new(),
                self.probe_tx.clone(),
            );
        }
    }

    /// 将会话的 model 选择镜像到 recorder
    /// （`docs/state/session-model.md`），在每一个移动它或了解到
    /// 它的位置之后：`/model` 选择（`chosen`，它还会覆盖保留的
    /// 记录）、Ctrl+T 循环、probe 的答案、一次 resume。recorder
    /// 会在循环底部将变更后的选择作为 rollout 的下一条 `model` 行
    /// 刷出。
    pub(crate) fn record_session_model(&mut self, chosen: bool) {
        let name = self.models.model_name();
        let selection = self.models.session_selection().cloned();
        if chosen {
            self.recorder.pick_model(&name, selection);
        } else {
            self.recorder.set_model(&name, selection);
        }
    }

    /// 能让 `provider` 变得可用的 `/login` 步骤——被拒绝的 `/model`
    /// 选择和被拒绝的 resume 共用这段措辞。宿主配置的
    /// provider 永远不会走到这里：没有 key，就没有拒绝。
    fn login_fix(&self, provider: &str) -> String {
        zeroth::i18n::tui::login_to_set(&self.models.key_env(provider))
    }

    /// Esc/Ctrl+C 关闭了内联 picker：取消待处理的抓取，并让
    /// 该区域在下一次绘制时折叠回 composer。
    pub(crate) fn close_model_picker(&mut self) {
        self.models.cancel_model_fetch();
    }

    /// 将**正在查看**的 subagent 类型的 system prompt *及其简报*
    /// 推入 `App`，使 agent 会话视图的 Ctrl+D 显示*该* agent
    /// 收到的内容——有 body 时就是其定义自己的 body，以及
    /// 其新上下文开启时的 skills `<system-reminder>`（`docs/agents/subagents.md`）。
    /// 没有打开视图时由默认类型作答，也就是未带 `subagent_type`
    /// 启动时得到的内容。
    ///
    /// 在每个 `sync_backend_info` 旁边以及进入视图时运行：两者都是
    /// 按类型区分的——`tools:` 未包含 `Skill` 的类型
    /// 不会被简报任何内容——所以只在启动时读一次会为其他
    /// 每个类型显示错误的一对。
    pub(crate) fn sync_agent_view_context(&mut self) {
        let agent_type = self.app.viewed_agent().map_or_else(
            || zeroth::agents::GENERAL_PURPOSE.to_string(),
            |agent| agent.agent_type.clone(),
        );
        let prompt = self.models.backend().agent_system_prompt(&agent_type);
        let briefing = self.models.backend().agent_system_reminder(&agent_type);
        self.app.set_agent_system_prompt(prompt);
        self.app.set_agent_system_reminder(briefing);
        // 视图的 footer 也属于正在查看的类型：其定义固定
        // model 时它运行在哪个 model 上，以及其上下文 gauge 所依据的
        // 窗口——继承类型用会话的，固定类型则未知（无 gauge）
        // （`docs/agents/agent-context-gauge.md`）。
        let pinned = self.models.backend().agent_model(&agent_type);
        let window = self.models.agent_context_window(pinned.is_none());
        self.app.set_agent_context_window(window);
        self.app.set_agent_model(pinned);
    }
}

#[cfg(test)]
mod strict_thinking_tests {
    use super::*;

    #[test]
    fn an_old_max_is_not_selected_or_advertised_on_a_route_without_max() {
        use llm::ReasoningEffort::{High, Low, Max};
        let mut cfg = ModelConfig::fallback();
        cfg.provider_id = "openrouter".into();
        cfg.api_base = "https://openrouter.ai/api/v1".into();
        cfg.model = "deepseek/deepseek-v4-pro".into();
        let saved = ReasoningSupport {
            efforts: vec![Low, High, Max],
            can_disable: false,
            default_effort: None,
        };
        let state =
            verified_thinking(&cfg, Some(Some((saved, Some(ThinkingMode::Effort(Max)))))).unwrap();
        assert_eq!(state.0.efforts, [High]);
        assert!(!state.0.can_disable);
        assert_eq!(state.1, None);
        assert_eq!(verified_thinking(&cfg, Some(None)), None);
    }
}
