//! 工具执行结果：回给模型的输出、成功与否、截断标记，以及图片/任务/退出码等附加信息。

/// 一次工具执行的结果：回给模型的 `output`、`ok` 成功标志（绿色/红色单元格），
/// 以及输出是否在字节上限处被 `truncated`。与循环发出的 `StreamEvent::ToolEnd`
/// 载荷对应——例外是 `background: Some(id)` 的结果，agent 循环会把它转成
/// `StreamEvent::ToolBackgrounded`（见 `docs/tools/background.md`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    pub output: String,
    pub ok: bool,
    pub truncated: bool,
    /// 调用通过转入后台而结束时为 `Some(task_id)`（`run_in_background` 或
    /// Ctrl+B 交接）：此时 `output` 是面向模型的启动文本，单元格渲染固定的
    /// 后台行。普通结果一律为 `None`。
    pub background: Option<String>,
    /// 工具读取了图片时为 `Some(data: URL)`（`read` 读取
    /// png/jpg/jpeg/gif/webp）：像素由 agent 循环作为后续**用户**消息附加——
    /// 绝不放进 `output`；`output` 始终是可读的小文本（受字节上限约束、显示在
    /// 单元格、计入 token、记入会话）。见 `docs/tools/tools.md`。
    pub image: Option<zeroth_model::types::AttachmentUrl>,
    /// 调用是 **task 工具**操作时为 `Some(snapshot)`
    /// （`docs/tools/task-tools.md`）：共享任务列表在调用后的状态。
    /// `run_agent` 把它作为 `StreamEvent::TaskCall` 发出——这个单一事件替代了
    /// 这些调用的 `ToolStart`/`ToolEnd` 对——状态线下方的实时清单因此能跟踪
    /// 每次变化。其他工具一律为 `None`。
    pub tasks: Option<zeroth_state::tasks::TaskStore>,
    /// **面向模型的结果与单元格显示文本不同**时为 `Some(text)`。有三类工具
    /// 这样拆分：`write`/`edit`，单元格保留编号内容或 diff 块，模型读到的是一行
    /// 确认（[`crate::diff::write_ack`]/[`crate::diff::edit_ack`]，`docs/tools/tools.md`）；`skill`，单元格
    /// 是渲染正文上方的一行绿色文本（`docs/tools/skills.md`）；以及
    /// `AskUserQuestion`（`docs/tools/ask.md`），其中 `output` 是已提交单元格的
    /// 文本（`User answered Zeroth's questions:` 下面是 `· Q → A` 行），
    /// 而这里才是工具调用返回给模型的内容（答案 JSON，或拒绝/转聊天的停等
    /// 指令）。agent 循环把这对文本作为 `StreamEvent::ToolAnswered`（成功）/
    /// `ToolRejected`（失败）发出，而不是普通 `ToolEnd`，这样记录下来的调用能
    /// 保留两份文本（`app::ToolCall::context_output`）。普通结果一律为 `None`，
    /// 其显示内容**就是**模型读到的内容。
    pub context: Option<String>,
    /// 调用**把命令留在了运行中**时为 `Some(session_id)`：`wait` 到了而命令还在
    /// 跑（`bash` 的终端/管道执行器都是），或者 Ctrl+B 把它接管走。与
    /// `background` 的区别是"谁决定的"：`background` 是**调用开始时**就决定的
    /// 后台启动，`session` 是**调用结束时**发现它还没完。两者的共同后果是模型
    /// 必须用 `bashwait`/`bashsend`/`bashkill` 才能继续操作它，agent 循环因此
    /// 在见到任一个时把这组伴随工具提升为可用——否则模型手里只有 `bash`，
    /// 就会用 `sleep` 硬等（`docs/tools/background.md`）。
    pub session: Option<String>,
    /// 命令在调用期间退出时的退出码——rollout 的 `tool` 行把它记录为
    /// `exit_code`（`docs/state/rollout-records.md`）。执行器知道就设置：管道
    /// 执行器、终端执行器、看到退出的 session 调用。其他结果一律为 `None`。
    pub exit_code: Option<i32>,
    /// 执行器知道失败原因（比“失败了”更具体）时记录——例如命令到达时间上限。
    /// 失败结果若为空，就是工具自身的失败（[`ToolOutcome::run`]）。
    pub error_kind: Option<zeroth_model::events::ToolErrorKind>,
}

impl ToolOutcome {
    /// 成功（绿色）结果。
    #[must_use]
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            ok: true,
            truncated: false,
            background: None,
            session: None,
            image: None,
            tasks: None,
            context: None,
            exit_code: None,
            error_kind: None,
        }
    }

    /// 失败（红色）结果——消息就是模型看到的内容，好让它自行恢复
    /// 。
    #[must_use]
    pub fn error(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            ok: false,
            truncated: false,
            background: None,
            session: None,
            image: None,
            tasks: None,
            context: None,
            exit_code: None,
            error_kind: None,
        }
    }

    /// 通过转入后台结束的调用：`output` 是面向模型的启动文本（中间输出路径 +
    /// 完成承诺）。见 `docs/tools/background.md`。
    #[must_use]
    pub fn backgrounded(id: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            ok: true,
            truncated: false,
            background: Some(id.into()),
            session: None,
            image: None,
            tasks: None,
            context: None,
            exit_code: None,
            error_kind: None,
        }
    }

    /// 标记输出已在字节上限处截断。
    #[must_use]
    pub fn with_truncated(mut self, truncated: bool) -> Self {
        self.truncated = truncated;
        self
    }

    /// 附加图片的 `data:` URL（`read` 工具的图片分支）。
    #[must_use]
    pub fn with_image(mut self, url: impl Into<zeroth_model::types::AttachmentUrl>) -> Self {
        self.image = Some(url.into());
        self
    }

    /// 标记"这次调用把命令留在了运行中"，并记下它的会话 id
    /// （`session` 字段文档）。
    #[must_use]
    pub fn with_session(mut self, id: impl Into<String>) -> Self {
        self.session = Some(id.into());
        self
    }

    /// 附加与显示 `output` 不同的面向模型结果（`AskUserQuestion` 的解析——
    /// 见字段文档）。
    #[must_use]
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }

    /// 附加 task 工具操作后的快照（`tasks` 字段文档——`docs/tools/task-tools.md`）。
    #[must_use]
    pub fn with_tasks(mut self, tasks: zeroth_state::tasks::TaskStore) -> Self {
        self.tasks = Some(tasks);
        self
    }

    /// **模型**读到的本次调用结果——显示与模型结果分叉时为 `context`，否则为
    /// 显示的 `output`（`app::ToolCall::context_text` 在结果侧的对应物）。
    #[must_use]
    pub fn context_text(&self) -> &str {
        self.context.as_deref().unwrap_or(&self.output)
    }

    /// 记录命令的退出码（`exit_code` 字段文档）。
    #[must_use]
    pub const fn with_exit_code(mut self, code: i32) -> Self {
        self.exit_code = Some(code);
        self
    }

    /// 记录失败原因（`error_kind` 字段文档）。
    #[must_use]
    pub const fn with_error_kind(mut self, kind: zeroth_model::events::ToolErrorKind) -> Self {
        self.error_kind = Some(kind);
        self
    }

    /// 调用运行了 `elapsed` 后的运行记录（`docs/state/rollout-records.md`）：
    /// 退出码、耗时，以及失败时的失败类型——执行器没给就用工具自身的失败。
    /// 成功不记录失败。
    #[must_use]
    pub fn run(&self, elapsed: std::time::Duration) -> zeroth_model::events::ToolRun {
        zeroth_model::events::ToolRun {
            exit_code: self.exit_code,
            duration_ms: Some(zeroth_model::events::ToolRun::millis(elapsed)),
            error_kind: (!self.ok).then(|| {
                self.error_kind
                    .unwrap_or(zeroth_model::events::ToolErrorKind::ToolError)
            }),
        }
    }
}
