//! 循环里的 `/model`、`/login`、Ctrl+T 与启动探测分支。

use super::*;

// ===== 循环里的 `/model`、`/login`、Ctrl+T 与探测分支 =====

impl Session<'_> {
    /// 把活动后端的身份推入 `App`：footer 的模型名、
    /// Ctrl+D 视图展示的 system prompts，以及 context-window 量表。
    /// 在任何改变了由哪个模型作答的切换之后运行。
    pub(crate) fn sync_backend_info(&mut self) {
        let name = self.conversation.models.model_name();
        let offline = !self.conversation.models.is_real_backend();
        // dummy 兜底仍能记住已保存的 provider 选择；
        // footer 的方括号标出由谁作答，所以 demo 没有它。
        let provider = if offline {
            String::new()
        } else {
            self.conversation
                .models
                .active_provider()
                .unwrap_or_default()
                .to_string()
        };
        self.conversation
            .app
            .set_session_info(name, self.conversation.cwd_display.clone());
        self.conversation.app.set_session_provider(provider);
        self.conversation.app.set_offline_demo(offline);
        // 后端的 system prompt 一路进入 App，这样 Ctrl+D 视图能展示
        // 整个 context window（docs/architecture/context.md）。dummy 为 None。
        // subagent 变体（主 prompt + subagent 注解）跟随其后，
        // 这样 agent 会话视图的 Ctrl+D 能展示启动的 agent 实际
        // 收到什么（docs/agents/agent-tool.md）。
        let prompt = self.conversation.models.backend().system_prompt();
        self.conversation.app.set_system_prompt(prompt);
        // classifier 的 rubric 跟随其后，用于 Ctrl+D 的 classifier
        // 页面（docs/state/permissions.md）。dummy 为 None，因为它没有
        // classifier。
        let classifier_prompt = self
            .conversation
            .models
            .backend()
            .classifier_system_prompt();
        self.conversation
            .app
            .set_classifier_system_prompt(classifier_prompt);
        self.conversation.sync_agent_view_context();
        // footer 量表 + auto-compact 窗口（docs/architecture/compact.md）。
        let window = self.conversation.models.context_window();
        self.conversation.app.set_context_window(window);
        // skill 列表的预算取自同一个窗口（按字符计为其 1%），
        // 所以它在这里重新渲染，而不是启动时只渲染一次：
        // `/model` 切换到更宽敞的模型时，列表也随之变宽。
        self.sync_listings();
    }

    /// 把会话的 `<system-reminder>` **listing sections** 渲染进
    /// `App`（`subagents::listing_sections` → `App::listings`），这样派生上下文
    /// 打头的那一个块就在项目的 AGENTS.md 指令之后承载它们
    ///（`docs/tools/skills.md`、
    /// `docs/agents/subagents.md`；外层包装来自 `context::context_messages_full`）。
    ///
    /// 两个 section，分别门控，因为它们是两个不同的工具：
    ///
    /// - **skills**——没有加载任何 skill、`/settings` 的 **Skills** 行关闭、
    ///   **或者工具完全关闭**时为 `None`：listing 与工具集
    ///   共用一个 gate（`skills_offered`），因为一个点名了请求从不携带的工具的
    ///   reminder 比没有 reminder 更糟。
    /// - **agent types**——同一条规则挪到另一个工具上：它们恰好在
    ///   `agent` 工具存在时一起出现（`agents_offered`）。离线的 dummy 会脚本化
    ///   它的 agent demo，而不是拿到一份 spec，所以它不发送 agent
    ///   section，离线上下文与这些定义存在之前逐字节相同。
    ///
    /// composer 的 `$` picker 跟随 skills gate：**enabled**
    /// 快照连同 reminder 一起进入 `App`（`App::set_skills`），这样
    /// picker 只会补全 listing 点名、且 registry 的查找
    /// 会认的 mention（`docs/input/skill-mentions.md`）。每个
    /// 改变所提供内容的站点——每回合重扫描、`/skills`
    /// 开关、`/settings` 的 Skills/Tools 行、`/model` 切换——都已
    /// 汇聚到这里，这正是让两者保持同步的原因。
    pub(crate) fn sync_listings(&mut self) {
        // 预算为模型 context window 按字符计的 1%，所以
        // 它在这里重新渲染，而不是启动时只渲染一次：`/model`
        // 切换到更宽敞的模型时，两个 listing 也随之变宽。整个
        // reminder 共用**一份**预算，优先花在 skills 上，剩余
        // 给 agents（`subagents::agent_budget`）——一个片段，一个 1%。
        let window = self
            .conversation
            .models
            .context_window()
            .and_then(|w| usize::try_from(w).ok());
        let budget = zeroth::skills::listing_budget(window);
        let skills_offered = self.conversation.app.settings().skills_offered();
        let skills = if skills_offered {
            self.conversation.skill_registry.listing(budget)
        } else {
            String::new()
        };
        let agents = if self.conversation.models.agents_offered() {
            self.conversation
                .subagents
                .listing(zeroth::subagents::agent_budget(budget, &skills))
        } else {
            String::new()
        };
        // 用户的 secrets（docs/state/secrets.md）放在最后：它们变化
        // 最少，而变动项之后的每个 section 都会重新渲染进
        // prompt cache。以 Tools 为门控——占位符只会在
        // 工具调用内部变为值。
        let secrets = if self.conversation.app.settings().tools {
            self.secrets.listing()
        } else {
            String::new()
        };
        let listings = zeroth::reminder::join_sections(&[
            &zeroth::subagents::listing_sections(&skills, &agents),
            &zeroth::secrets::secret_section(&secrets),
        ]);
        self.conversation
            .app
            .set_listings((!listings.is_empty()).then_some(listings));
        self.conversation.app.set_skills(if skills_offered {
            self.conversation.skill_registry.enabled()
        } else {
            Vec::new()
        });
    }

    /// 报告 provider 文件有问题——skills toast 的规则
    ///（`docs/providers/user-providers.md`）：用户写的一个 provider 静默地
    /// 从不出现，会让"我的 provider 不在 /login 里"和"我把
    /// 文件打错了"读成两个不相关的问题。一行点名第一个问题；
    /// 其余只计数。
    pub(crate) fn report_provider_issues(&mut self, issues: &[String]) {
        let Some(first) = issues.first() else {
            return;
        };
        let more = issues.len() - 1;
        let tail = if more > 0 {
            zeroth::i18n::tui::more_problems(more)
        } else {
            String::new()
        };
        self.toast(format!("{first}{tail}"), ToastKind::Error);
    }

    /// 在基于 provider 文件构建的页面打开前重新读取它——
    /// `/login` 的列表与 `/model` 的获取——并说明它有什么问题
    ///（`docs/providers/user-providers.md`）。
    pub(crate) fn reload_providers(&mut self) {
        let issues = self.conversation.models.reload_providers();
        self.report_provider_issues(&issues);
    }

    /// 空闲 composer 中的 `/model`（`docs/providers/llm.md`）：打开内联 picker
    ///（它会替换 composer——不使用 alternate screen），并在其他线程上并行获取
    /// 每个已配置 provider 的列表；picker 在每份列表落地时展示它，
    /// 再把它们合并成一个列表。若一个都没有配置，则跳过获取，
    /// 转而指引用户去 `/login`。provider 文件会先被重新读取，
    /// 所以启动后新增的 provider 也会被获取。
    pub(crate) fn open_model_picker(&mut self) {
        self.reload_providers();
        let current = self.conversation.models.active_model().to_string();
        self.conversation.app.open_model_picker(current);
        if let Some(provider) = self.conversation.models.active_provider() {
            self.conversation.app.set_active_provider(provider);
        }
        match self
            .conversation
            .models
            .begin_model_fetch(&self.conversation.model_tx)
        {
            0 => self.conversation.app.set_models_needs_login(),
            providers => self.conversation.app.begin_model_load(providers),
        }
    }

    /// 在 picker 某一行上按 Enter：为选定的 provider/model 重建后端
    ///（`docs/providers/llm.md`）。picker 已经关闭（由 `on_key` 完成）；
    /// 取消任何挂起的获取，然后在配置可用（有 key）时切换，否则保留
    /// 当前后端。结果是临时 toast——回合中途的切换
    /// 不得把流式回复在 scrollback 中切开（`docs/ui/toast.md`）。
    #[allow(clippy::too_many_arguments)] // 一次模型切换所需的扁平参数集
    pub(crate) fn select_model(
        &mut self,
        provider: &str,
        id: &str,
        reasoning: Option<ReasoningSupport>,
        vision: Option<bool>,
        context: Option<u64>,
        max_output: Option<u64>,
        service_tiers: Vec<ServiceTier>,
    ) {
        self.conversation.models.cancel_model_fetch();
        // 新选中的模型使用其 provider 默认值，直到 Ctrl+T
        // 显式选择某个已公布的模式。
        let thinking = reasoning.map(|support| (support, None));
        let thinking = match self
            .conversation
            .models
            .config_for(provider, id, None, vision, context, max_output, None)
        {
            Some(cfg) => verified_thinking(&cfg, Some(thinking)),
            None => thinking,
        };
        if self.conversation.models.switch_to(
            provider,
            id,
            thinking.as_ref(),
            vision,
            context,
            max_output,
            service_tiers,
        ) {
            self.sync_backend_info();
            self.conversation.app.set_thinking_selection(thinking);
            // ……并且它列出的 speed tier 会为 /fast 播种（docs/providers/fast-mode.md）。
            let speed = self.conversation.models.speed_state();
            self.conversation.app.set_speed(speed);
            // 从此刻起该选择就是本会话的模型——它的
            // rollout 会记录下来（docs/state/session-model.md）。
            self.conversation.record_session_model(true);
            self.toast(zeroth::i18n::switched_model(id), ToastKind::Info);
        } else {
            let fix = self.conversation.login_fix(provider);
            self.toast(
                zeroth::i18n::tui::cannot_switch_model(id, &fix),
                ToastKind::Error,
            );
        }
    }

    /// 把恢复的会话带回其 rollout 记录的模型
    ///（`docs/state/session-model.md`）——`/resume` picker 的分支与
    /// `--continue`/`--resume` 启动都一样。恢复时 footer、
    /// Ctrl+D prompts、context 量表与 Ctrl+T 种子随之跟进，并为
    /// 记录从未获知的内容启动一次探测。`None`（没有记录的文件）
    /// 不恢复任何东西。
    pub(crate) fn restore_session_model(
        &mut self,
        recorded: Option<&ModelSelection>,
    ) -> ModelRestore {
        let Some(recorded) = recorded else {
            return ModelRestore {
                honoured: false,
                failure: None,
            };
        };
        match self.conversation.models.restore(recorded) {
            Restore::Restored(thinking) => {
                self.sync_backend_info();
                self.conversation.app.set_thinking_selection(thinking);
                // ……以及它当时运行的 tier，这样 footer 和 `/fast`
                // 与请求保持一致（docs/providers/fast-mode.md）。
                let speed = self.conversation.models.speed_state();
                self.conversation.app.set_speed(speed);
                self.conversation.spawn_pending_probe();
                ModelRestore {
                    honoured: true,
                    failure: None,
                }
            }
            Restore::AlreadyActive => ModelRestore {
                honoured: true,
                failure: None,
            },
            Restore::Pinned => ModelRestore {
                honoured: false,
                failure: None,
            },
            Restore::Unusable => ModelRestore {
                honoured: false,
                failure: Some(zeroth::i18n::tui::cannot_resume_on(
                    &recorded.model,
                    &self.conversation.login_fix(&recorded.provider),
                )),
            },
        }
    }

    /// Ctrl+T 推进了 thinking 模式（纯状态已经移动——
    /// `docs/providers/reasoning.md`）。重绑定*下一*回合的后端，让模式随
    /// 其请求一起走（运行中的回合在自己的线程上流式输出，不受影响——即
    /// `/model` 模式），把选择持久化到 model selection 旁边，并
    /// 用一个临时 toast 确认。
    pub(crate) fn set_thinking(&mut self, mode: ThinkingMode) {
        self.conversation.models.rebind_thinking(mode);
        let thinking = self
            .conversation
            .app
            .thinking
            .as_ref()
            .map(|t| (t.support.clone(), t.mode));
        self.conversation.models.persist(thinking.as_ref());
        self.conversation.record_session_model(false);
        self.toast(zeroth::i18n::thinking_set(mode.label()), ToastKind::Info);
    }

    /// 某个 tier 的 palette 命令切换了 speed tier（纯状态
    /// 已经移动——`docs/providers/fast-mode.md`）。重绑定*下一*回合的后端，让
    /// tier 随其请求一起走（运行中的回合在自己的线程上流式输出，
    /// 不受影响——即 Ctrl+T 模式），把选择持久化到 model
    /// selection 旁边，并用一个临时 toast 确认，该 toast 复述
    /// 后端自己对该 tier 的成本说明——`Speed: fast — 1.5x speed,
    /// increased usage`——因为速度的代价值得在购买处说出来。
    pub(crate) fn set_speed(&mut self, tier: Option<ServiceTier>) {
        self.conversation
            .models
            .rebind_speed(tier.as_ref().map(|t| t.id.clone()));
        let thinking = self
            .conversation
            .app
            .thinking
            .as_ref()
            .map(|t| (t.support.clone(), t.mode));
        self.conversation.models.persist(thinking.as_ref());
        let text = match &tier {
            Some(tier) if !tier.description.is_empty() => {
                zeroth::i18n::tui::speed_with_description(&tier.label(), &tier.description)
            }
            Some(tier) => zeroth::i18n::tui::speed(&tier.label()),
            None => zeroth::i18n::tui::speed(STANDARD_LABEL),
        };
        self.toast(text, ToastKind::Info);
    }

    /// 把一个 key 持久化到 `.env` store 并确认——或报告为何无法
    /// 写入。内存中的副本随之刷新，这样下一次 `/model`
    /// 获取或切换能立即解析它。
    pub(crate) fn save_api_key(&mut self, provider: &str, env_var: &str, key: &str) {
        match self
            .conversation
            .models
            .save_connection(provider, env_var, key)
        {
            Ok(()) => self.toast(
                zeroth::i18n::tui::saved_api_key(env_var, provider),
                ToastKind::Info,
            ),
            Err(reason) => self.toast(reason, ToastKind::Error),
        }
    }

    /// 启动能力探测作答了（`docs/providers/reasoning.md`、
    /// `docs/tools/tools.md`）：采纳活动模型的 reasoning / image / context
    /// 事实，如果这会改变请求就重绑定下一回合的后端，并
    /// 持久化——这样后续启动从文件播种而不是探测。与探测
    /// 竞争的 `/model` 切换已经直接知道那些事实并
    /// 胜出；获取失败只是让支持信息保持未知（没有 toast——这是
    /// 用户从未要求的后台记账）。
    pub(crate) fn apply_capability_probe(
        &mut self,
        provider: &str,
        result: Result<Vec<ModelEntry>, String>,
    ) {
        self.conversation.models.settle_probe();
        if let Ok(entries) = result
            && let Some(thinking) = self.conversation.models.apply_probe(provider, &entries)
        {
            self.conversation.app.set_thinking_selection(thinking);
            // 列出的 speed tier，供 /fast 使用（docs/providers/fast-mode.md）。
            let speed = self.conversation.models.speed_state();
            self.conversation.app.set_speed(speed);
            let window = self.conversation.models.context_window();
            self.conversation.app.set_context_window(window);
            // 继承型 subagent 的量表共享该窗口
            //（`docs/agents/agent-context-gauge.md`）。
            self.conversation.sync_agent_view_context();
            // ……会话记录也学到同样的事实
            //（docs/state/session-model.md）。
            self.conversation.record_session_model(false);
            self.frame.schedule_frame();
        }
    }
}

impl Session<'_> {
    /// 来自某个 provider 工作线程的一次已完成的 `/model` 获取：把它的
    /// models 合并进已打开的 picker，或把失败记录在已成功加载的 provider
    /// 旁边。如果 picker 已被关闭，两者都是 no-op。见
    /// `docs/providers/llm.md`。
    pub(crate) fn on_model_fetch(
        &mut self,
        label: String,
        result: Result<Vec<ModelEntry>, String>,
    ) {
        match result {
            Ok(models) => self.conversation.app.add_models(models),
            Err(reason) => self.conversation.app.add_model_error(label, reason),
        }
        self.frame.schedule_frame();
    }
}
