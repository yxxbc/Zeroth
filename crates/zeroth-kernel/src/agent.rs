//! agentic 工具调用循环——一个**纯的、通用的驱动器**（类似
//! [`zeroth_providers::retry`] 的 `run_stream`），因此整个循环可以用
//! fake 且无需网络进行单元测试。见 `docs/tools/tools.md`。
//!
//! [`run_agent`] 驱动一个可能调用工具的回合：它请求 `round` 闭包
//! 流式输出一次模型响应；如果模型请求了工具调用，它就发出
//! TUI 已经知道如何渲染的 [`StreamEvent::ToolStart`]/[`StreamEvent::ToolEnd`] 事件对，
//! 通过 `execute` 闭包运行每次调用，把结果追加到
//! 运行中的消息列表，然后循环——直到模型用纯文本作答
//! （`StreamDone`）、失败（`Error`）、被取消（静默），或者
//! 工具调用上限触发。一个*什么都没*回答的回合——空回复，或者
//! provider 在其输出上限处截断的回复——会被要求继续，而不是
//! 结束回合（`docs/architecture/unfinished-replies.md`）。

use tokio::sync::mpsc::UnboundedSender;

use crate::exec::ToolProgress;
use crate::hooks::{HookSink, allowed_note, block_texts as hook_block_texts};
use crate::permission::Approval;
use crate::stream::{CancelToken, RoundCall, StreamEvent, ToolCallSummary};
use zeroth_model::hooks::HookEvent;
use zeroth_providers::wire::{
    ChatMessage, ContentPart, LlmError, ProviderReasoning, ReasoningReplay,
};
use zeroth_tools::{
    ToolCallRequest, ToolOutcome, display_name, image_attachment_note, summarize_call,
    summarize_call_naming,
};

pub use zeroth_model::limits::MAX_TOOL_ITERATIONS;

/// `--max-turns` 设置的**模型回复**的整个运行预算
/// （`docs/cli/headless.md`）：lead agent 发送的每个请求都会消耗一次，
/// 无论它是提示词所在回合还是本次运行启动的每个后续回合——各 clone 共享它。
/// subagent 的请求和 compaction 的请求不计入：它们的后端从不携带它。
/// 在后端的 round 闭包中、请求发出前进行检查，因此超过限制的回复
/// 永远不会被发送。
#[derive(Debug, Clone, Default)]
pub struct RoundBudget {
    inner: std::sync::Arc<RoundBudgetInner>,
}

#[derive(Debug, Default)]
struct RoundBudgetInner {
    limit: Option<usize>,
    used: std::sync::atomic::AtomicUsize,
    refused: std::sync::atomic::AtomicBool,
}

impl RoundBudget {
    /// 一个包含 `limit` 次回复的预算——`None` 只在限制意义上不计入：
    /// [`used`](Self::used) 仍会计数，用于本次运行的报告。
    #[must_use]
    pub fn new(limit: Option<std::num::NonZeroUsize>) -> Self {
        Self {
            inner: std::sync::Arc::new(RoundBudgetInner {
                limit: limit.map(std::num::NonZeroUsize::get),
                ..RoundBudgetInner::default()
            }),
        }
    }

    /// 从预算中取一次回复——一旦用完，返回 `false` 且不取任何东西。
    #[must_use]
    pub fn take(&self) -> bool {
        use std::sync::atomic::Ordering;
        let limit = self.inner.limit.unwrap_or(usize::MAX);
        let taken = self
            .inner
            .used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                (used < limit).then_some(used + 1)
            })
            .is_ok();
        if !taken {
            self.inner.refused.store(true, Ordering::SeqCst);
        }
        taken
    }

    /// 目前已取走的回复数。
    #[must_use]
    pub fn used(&self) -> usize {
        self.inner.used.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 预算是否拒绝过回复——本次运行因达到限制而停止。
    #[must_use]
    pub fn spent(&self) -> bool {
        self.inner.refused.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 被拒绝的回复结束其回合时所产生的错误。
    #[must_use]
    pub fn limit_message(&self) -> String {
        let limit = self.inner.limit.unwrap_or_default();
        format!(
            "Stopped after {limit} model repl{} — the run's --max-turns limit",
            if limit == 1 { "y" } else { "ies" }
        )
    }
}

/// 被 **Max tool calls** 上限拒绝的调用会解析成什么——cell 中的一行
/// 和工具结果都是如此。一句话，陈述事实。
///
/// 建议——在 `/settings` 中调高它，设为 `0` 表示不限制——有意
/// *不*放在这里，即使模型会读到这段。它已经在回合的
/// 结束错误中，而那个错误也会到达模型：一个
/// [`zeroth_model::types::Role::Error`] 通知会在上下文中派生为
/// `[error] …` 用户条目（`crate::context`）。每次拒绝调用都重复它
/// 等于把同一件事说两遍——而且被截断的批次会一次拒绝多个调用，
/// 那样一个事实就要花费屏幕和上下文窗口的好几段。见
/// `docs/state/settings.md`。
pub const TOOL_LIMIT_OUTPUT: &str = "Not run: this turn had already spent its tool-call limit.";

/// 结束一个耗尽工具调用预算的回合的错误。
///
/// 用户以一条裸露的红色通知看到它——上方没有 cell 解释
/// 上下文，下方没有提示行——因此它自己承载整个故事：**什么**
/// 停止了回合，**为什么**（他们设置的上限，而不是模型或 provider
/// 失败），以及**如何**更改它。点明该行的自身标签和
/// 命令，意味着用户无需再去查找就能采取行动。见
/// `docs/state/settings.md`。
fn limit_error(max_tool_calls: usize) -> String {
    format!(
        "Stopped after {max_tool_calls} tool calls — this turn hit the \
         \"Max tool calls\" limit before the model finished. \
         Run /settings to raise it, or set it to 0 for no limit."
    )
}

/// 回合放弃之前，**连续**多少轮可以以未完成状态结束——空回复，
/// 或被 provider 在其输出上限处截断的回复。每个这样的回合都会
/// 在新用户消息中用续写提示作答
/// （[`EMPTY_REPLY_NOTE`]、[`CUT_OFF_NOTE`]），同一回合再跑
/// 一轮；有进展的回合会把预算赚回来。值为二，因此总共三次
/// 尝试——Anthropic 自己的续写示例所用的界限。
/// 见 `docs/architecture/unfinished-replies.md`。
pub const MAX_CONTINUATIONS: usize = 2;

/// 空回复所得到的续写之上的 transcript 标题——即
/// Ctrl+O 视图显示的回合继续下去的原因。
pub const EMPTY_REPLY_LABEL: &str = "Empty reply";

/// 在既无回复也无工具调用的回合结束后，模型读到的内容。
/// 它给模型留了一条正确收尾的路——因完成而停止的模型必须说明
/// 这一点，而不是凭空制造更多工作。标记为 `[system]`，
/// 正如派生上下文会标记应用所说的每条通知
/// （`crate::context`）：它搭载在用户消息上，如果不打标记，
/// 就会被读作用户自己的话。
pub const EMPTY_REPLY_NOTE: &str = "[system] Your last response was empty: it had no reply and \
     no tool call. Continue with the task — no apology, no recap. If the task is already done, \
     reply with a short summary of what you did.";

/// 被截断回复所得到的续写之上的 transcript 标题。
pub const CUT_OFF_LABEL: &str = "Reply cut off";

/// provider 在其输出上限处停止的一轮之后，模型读到的内容——
/// 在它已经说过的内容之后，如果它说过的话。耗尽整个预算的思考
/// 通常是原因，因此有此建议。标记方式同
/// [`EMPTY_REPLY_NOTE`]。
pub const CUT_OFF_NOTE: &str = "[system] Your last response was cut off at the output token \
     limit. Continue directly from where it stopped — no apology, no recap. Keep your \
     reasoning short, and break the remaining work into smaller steps.";

/// 一轮为何以未完成状态结束（`docs/architecture/unfinished-replies.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unfinished {
    /// 没有回复也没有工具调用。
    Empty,
    /// 在 provider 的输出 token 上限处停止。
    CutOff,
}

impl Unfinished {
    /// transcript 标题以及模型接下来读到的提示。
    const fn continuation(self) -> (&'static str, &'static str) {
        match self {
            Self::Empty => (EMPTY_REPLY_LABEL, EMPTY_REPLY_NOTE),
            Self::CutOff => (CUT_OFF_LABEL, CUT_OFF_NOTE),
        }
    }

    /// 续写用尽后 `StopFailure` 的错误类型：对于反复触顶的回复是
    /// 的 `max_output_tokens`，对于从未到来的回复则是
    /// 它的兜底类型（`docs/tools/hooks.md`）。
    const fn stop_failure_kind(self) -> &'static str {
        match self {
            Self::Empty => "unknown",
            Self::CutOff => "max_output_tokens",
        }
    }
}

/// 结束这样一个回合的错误：它的各轮在每次续写用尽后仍不断
/// 以未完成状态结束。用户以一条裸露的红色通知看到它，因此
/// 它说明发生了什么、循环已经再次询问过，以及下一步该做什么——
/// 遵循 [`limit_error`] 的规则。
fn unfinished_error(kind: Unfinished) -> String {
    match kind {
        Unfinished::Empty => format!(
            "The model stopped without replying, even after being asked to continue \
             {MAX_CONTINUATIONS} times. Send a message to try again, or switch models with /model."
        ),
        Unfinished::CutOff => format!(
            "The model's reply kept getting cut off at its output token limit, even after \
             {MAX_CONTINUATIONS} continuations. Ask for the work in smaller steps, or lower the \
             thinking effort with Ctrl+T."
        ),
    }
}

/// 应答一个以未完成状态结束的回合——保留它说过的内容，用新的用户消息
/// 索要其余部分——并报告回合是否继续
/// （`docs/architecture/unfinished-replies.md`）。
///
/// 提示搭载在 [`StreamEvent::HookNote`] 上，这正是 `Stop` 钩子的
/// 续写已经使用的事件，因此循环会在它之前冲刷流式文本，
/// Ctrl+O transcript 会显示回合继续的原因，之后每个
/// 上下文——以及 `/resume`——都会重放模型读过的内容。空回复
/// 绝不会被发回：已完成的空响应再发一次，只会再次告诉模型
/// 它的回合结束了。连续超过 [`MAX_CONTINUATIONS`] 后，回合
/// 会像失败那样通过 `StopFailure` 结束，并附上说明这一点的通知。
/// 一个**没有正文**的回合，是否仍要以 assistant 消息留在历史里？
///
/// 取决于 reasoning 的形态，因为两种 wire 对它的要求正好相反：
///
/// - **Anthropic 的 thinking 块**（`AnthropicBlocks`）带签名，必须随它所属
///   的那条 assistant 消息原样回放——丢掉就断了签名链，下一轮会被拒。
/// - **Responses 的 reasoning 条目**（`ResponsesItems`）在请求里本就是独立的
///   `input` 条目，空正文的 assistant 消息在那边会被序列化器直接省掉，留着无害。
/// - **Chat 的文本 reasoning**（`Text` / `Details`）相反：DeepSeek 明确说
///   上一轮的 `reasoning_content` 不要回传，而确实要求该字段的 provider 由
///   [`ModelConfig::needs_reasoning_content`] 补空串——所以这条空消息只会
///   给模型一个「我已经答完了」的假信号。
///
/// [`ModelConfig::needs_reasoning_content`]:
///     zeroth_providers::config::ModelConfig::needs_reasoning_content
fn keeps_empty_turn(reasoning: Option<&ProviderReasoning>) -> bool {
    matches!(
        reasoning.map(|memo| &memo.replay),
        Some(ReasoningReplay::AnthropicBlocks(_) | ReasoningReplay::ResponsesItems(_))
    )
}

#[allow(clippy::too_many_arguments)] // 循环的完整接缝集合，与 run_agent 一致
fn continue_unfinished(
    kind: Unfinished,
    said: &str,
    provider_reasoning: Option<ProviderReasoning>,
    unfinished_rounds: &mut usize,
    messages: &mut Vec<ChatMessage>,
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    hooks: &dyn HookSink,
) -> bool {
    // Esc 在回合返回时落下：静默停止，不再要求
    // 更多——通知由 UI 负责。
    if cancel.is_cancelled() {
        return false;
    }
    if *unfinished_rounds >= MAX_CONTINUATIONS {
        let message = unfinished_error(kind);
        send_hook_report(
            tx,
            hooks.stop_failure(kind.stop_failure_kind(), &message, cancel),
        );
        let _ = tx.send(StreamEvent::Error(message));
        return false;
    }
    *unfinished_rounds += 1;
    // 说过话的回合进历史；没说话但带着**块状** reasoning 的回合也进——
    // 见 [`keeps_empty_turn`]。
    if !said.trim().is_empty() || keeps_empty_turn(provider_reasoning.as_ref()) {
        let mut assistant = ChatMessage::new("assistant", said);
        assistant.provider_reasoning = provider_reasoning;
        messages.push(assistant);
    }
    let (label, note) = kind.continuation();
    // 这是应用在说话，不是钩子：没有 report，因此该 note 保持无 cell。
    let _ = tx.send(StreamEvent::HookNote {
        label: label.to_string(),
        text: note.to_string(),
        report: None,
    });
    messages.push(ChatMessage::user(note));
    true
}

/// 当钩子说了些什么时，发送一个未向对话放入任何内容的钩子事件的 cell
/// ——一个放行回合结束的 `Stop`、一个 `StopFailure`（`docs/tools/hooks.md`
/// *The hook-run cell*）：一个无文本的钩子 note，
/// 这样循环会记录并提交该 cell，而模型的上下文保持
/// 与原来完全一致。
fn send_hook_report(
    tx: &UnboundedSender<StreamEvent>,
    report: Option<zeroth_model::hooks::HookReport>,
) {
    if let Some(report) = report {
        let _ = tx.send(StreamEvent::HookNote {
            label: report.note_label(),
            text: String::new(),
            report: Some(report),
        });
    }
}

/// 一次流式轮次产生了什么（以 [`run_agent`] 的视角）。`round`
/// 闭包自己发出 `Chunk`/`Thinking*` 事件；这里只报告
/// 处置结果，并且对于工具调用轮次，还报告要追加的 assistant 消息
/// 以及要运行的调用。
pub enum RoundOutcome {
    /// assistant 用纯文本作答（没有工具调用）——回合完成，
    /// 除非某个 `Stop` 钩子阻止（`docs/tools/hooks.md`）。`text` 是
    /// 该轮的完整回复：stop payload 的 `last_assistant_message`，以及在
    /// 续写时下一轮上下文保留的 assistant 消息。
    /// **空的**回复不算答案：循环会要求模型
    /// 继续（`docs/architecture/unfinished-replies.md`）。
    Complete {
        text: String,
        /// 本轮的 provider reasoning 数据；Stop 钩子续写时原样带回。
        provider_reasoning: Option<ProviderReasoning>,
    },
    /// provider 在模型说完之前于输出 token 上限处停止了回复
    /// （`docs/architecture/unfinished-replies.md`）。`text` 是到那时为止
    /// 已流式输出的内容——当一段长思考耗尽整个预算时，往往什么都没有。
    CutOff {
        text: String,
        /// 本轮已产生的 reasoning。回复有正文时随该 assistant 消息一起
        /// 带回，模型不必从零重推；正文为空时丢弃——空 assistant 消息不该
        /// 发回（`continue_unfinished` 里的 `keeps_empty_turn` 是这条规则的
        /// 唯一出口，它按 reasoning 的 wire 形态决定）。
        provider_reasoning: Option<ProviderReasoning>,
    },
    /// assistant 请求了工具调用。`assistant` 是要逐字追加的消息
    /// （携带其 `tool_calls`）；`calls` 是解析后的请求。
    ToolCalls {
        assistant: ChatMessage,
        calls: Vec<ToolCallRequest>,
    },
    /// 请求被取消（Esc/quit）——静默停止，通知由 UI 负责。
    Cancelled,
    /// 请求失败。
    Failed(LlmError),
    /// 请求从未发出：达到了本次运行设置的限制——`--max-turns`
    /// 预算（[`RoundBudget`]）。回合以这条消息结束，
    /// 就像工具调用上限结束回合那样。
    Limit(String),
}

/// 一件等待被折入下一轮上下文的东西，由 [`run_agent`] 的 `pending_inputs`
/// 接缝在每个轮次边界取出。两个变体都会变成 user 角色的消息；
/// 区别在于它是否是*用户*说的。
///
/// 它们背后的队列是每对话独立的：主回合使用会话自己的
/// [`SteerQueue`](zeroth_state::steer::SteerQueue)，subagent 使用 agent
/// 注册表的——同一机制，两处（`docs/input/queue.md`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingInput {
    /// 一个后台 shell 或 agent 已完成，或一个会话停下来请求
    /// 输入（`docs/tools/background.md`）——模型读到的 note，`seq` 是它在
    /// 注册表看板上的编号。被取出时用
    /// [`StreamEvent::NoticeDelivered`] 宣布，这样循环会在模型读到它的确切位置
    /// 记录被保留的 notice cell。
    Notice { seq: u64, text: String },
    /// **用户**在回合运行期间排队的消息
    /// （`docs/input/queue.md`）。被取出时用 [`StreamEvent::Steered`] 宣布，
    /// 这样循环可以把它排队的行变成真正的用户气泡。
    User(String),
}

/// 并行工具接缝：用于普通文件/命令工具的 **`Sync`** 执行器、分类器日志
/// 回调，以及允许多少 worker 运行执行器。串行 [`run_agent`] 传入 `None`；
/// 真正的后端传入包裹在 secret/logging wrapper 之后的执行器，其 `Fn`
/// 形状可跨线程共享。不在
/// [`is_parallel_safe`](zeroth_tools::is_parallel_safe) 之列的工具
/// （subagent、ask、skills、tasks）保留串行路径：它们的执行器拥有
/// worker 不得竞争的状态。
#[derive(Clone, Copy)]
#[allow(clippy::type_complexity)] // 两个借用的接缝和一个 worker 数量
pub struct ParallelTools<'a> {
    /// 运行一次普通工具调用。`Sync`：从每个 worker 调用。
    pub execute:
        &'a (dyn Fn(&ToolCallRequest, &mut dyn FnMut(ToolProgress<'_>)) -> ToolOutcome + Sync),
    /// 在权限分类器读取的 action log 中记录一次调用
    /// （`docs/state/permissions.md`）。在循环的线程上、按模型的顺序、
    /// 在任何 worker 启动之前调用——这样之后的裁决会按请求的顺序
    /// 看到该批次，而不是 worker 取走它们的顺序。
    pub record: &'a (dyn Fn(&ToolCallRequest) + Sync),
    /// 同时可以运行多少次调用（调用方会将其限制到机器能力）。
    pub workers: usize,
}

/// 驱动一个 agentic 回合直至完成，发送终止性的 `StreamDone` /
/// `Error`（取消时什么也不发）以及每个工具的 `ToolStart`/`ToolEnd`
/// 事件。对 `round`（一次流式请求）、`execute`（运行一个工具）和
/// `pending_inputs`（自上次请求以来对话新增的内容）泛型，
/// 因此可以用 fake 进行全面单元测试。
///
/// `messages` 是初始请求列表（system prompt + 对话
/// 上下文）；随着循环运行，它会就地追加每条 assistant/tool 消息，
/// 因此每一轮都能看到完整历史。
///
/// `pending_inputs` 在**每一**轮的开头被取出，正是它让回合
/// *在运行中仍可触达*。两类 [`PendingInput`] 会到达那里，二者都会作为
/// user 角色消息追加到上一轮工具结果之后（与
/// `context::context_messages` 重放到后续轮次上下文中的形式相同）：
///
/// - [`PendingInput::Notice`] —— 自上次请求以来完成的后台 shell 或
///   agent：一个完成，或模型自己刚运行的 kill（bash 调用中的
///   `kill`/`pkill`，或用户在 ↓ 管理器中的 `x`）。不可见；
///   循环已经记录了它（`docs/tools/background.md`）。
/// - [`PendingInput::User`] —— 用户**在本回合运行期间**排队的消息。
///   被取出时用 [`StreamEvent::Steered`] 宣布，这样循环会在模型
///   真正拿到它的那一刻（`docs/input/queue.md`）把排队的行变成
///   真正的用户气泡。
///
/// 通知在前，用户自己的消息在后：完成是一条*结果*，
/// 属于它紧随的那些结果，而用户说的最新内容
/// 必须是模型最后读到的。取出动作位于取消检查之后，
/// 这样被放弃的回合无法偷走欠边界自动后续回合的
/// note，也无法偷走边界即将作为下一回合重新分派的排队消息。
///
/// `approve` 是权限门控（`docs/state/permissions.md`），对每次普通调用在
/// 其 `ToolStart` **之前**进行咨询——这样在用户决定时，没有任何东西
/// 已经运行，也没有任何东西显示为运行中。一个
/// [`Approval::Reject`] 会在不执行调用的情况下解决它：
/// Start/End 对仍会发出（带着简短的 `display` 输出，红色），
/// 好让 cell 落入历史和 transcript，同时较长的 `result`
/// 成为模型读到的工具结果。它的 `bool` 参数是
/// `PreToolUse` 钩子的 `permissionDecision: "ask"`——*即使某条常设规则
/// 本会允许，也要把这件事交给用户*（`docs/tools/hooks.md`）。
///
/// `hooks` 是生命周期钩子接缝（`docs/tools/hooks.md`），每次调用
/// 咨询两次：`PreToolUse` 在 `approve` **之前**（这样钩子可以拒绝、
/// 重写参数，或不经用户预先批准），以及针对结果的 `PostToolUse`
/// （这样钩子可以向模型反馈刚发生的事情）。
/// [`NoHooks`](crate::hooks::NoHooks) 是空操作的默认值，只花费
/// 一次 vtable 分派。
///
/// `session_command` 将会话 id 映射到该会话运行的命令——
/// 即权限提示所做的查找——这样 `bash_session` 调用的
/// 头部从调用被宣布的那一刻起，就会在其提示上方以及被拒绝的 cell 上
/// 同样点明其按键所去的程序（`docs/tools/interactive-shell.md`）。
/// 不认识任何会话的实现会保留该 id。
///
/// 以**未完成**状态结束的一轮——空回复，或被 provider 在其输出上限处
/// 截断的回复（[`RoundOutcome::CutOff`]）——不会结束回合：
/// 循环会保留它说过的内容，并用新的用户消息索要其余部分，
/// 最多连续 [`MAX_CONTINUATIONS`] 轮，只有在那之后才以说明
/// 情况的错误结束回合（`docs/architecture/unfinished-replies.md`）。
#[allow(clippy::too_many_arguments)] // 循环的完整接缝集合（docs/agents/agent-tool.md）
pub fn run_agent(
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max_tool_calls: usize,
    messages: &mut Vec<ChatMessage>,
    round: impl FnMut(&[ChatMessage]) -> RoundOutcome,
    execute: impl FnMut(&ToolCallRequest, &mut dyn FnMut(ToolProgress<'_>)) -> ToolOutcome,
    pending_inputs: impl FnMut() -> Vec<PendingInput>,
    run_agents: impl FnMut(&[ToolCallRequest]) -> Vec<(String, String)>,
    approve: impl FnMut(&ToolCallRequest, bool) -> Approval,
    hooks: &dyn HookSink,
    session_command: &dyn Fn(&str) -> Option<String>,
) {
    run_agent_inner(
        tx,
        cancel,
        max_tool_calls,
        messages,
        round,
        execute,
        pending_inputs,
        run_agents,
        approve,
        hooks,
        session_command,
        None,
    );
}

/// [`run_agent`]，但允许普通工具批次并发执行——一批独立的
/// [`is_parallel_safe`](zeroth_tools::is_parallel_safe) 调用会在
/// `tools.workers` 个 worker 上运行；其他所有轮次形态都保留串行循环
/// （[`batch_is_parallelizable`](zeroth_tools::batch_is_parallelizable)）。
/// cell 仍按模型的顺序解析：批次中的第一个调用显示其
/// 实时输出，其余的在顺序到达它们时启动和完成。
#[allow(clippy::too_many_arguments)] // 循环的完整接缝集合
pub fn run_agent_parallel(
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max_tool_calls: usize,
    messages: &mut Vec<ChatMessage>,
    round: impl FnMut(&[ChatMessage]) -> RoundOutcome,
    execute: impl FnMut(&ToolCallRequest, &mut dyn FnMut(ToolProgress<'_>)) -> ToolOutcome,
    pending_inputs: impl FnMut() -> Vec<PendingInput>,
    run_agents: impl FnMut(&[ToolCallRequest]) -> Vec<(String, String)>,
    approve: impl FnMut(&ToolCallRequest, bool) -> Approval,
    hooks: &dyn HookSink,
    session_command: &dyn Fn(&str) -> Option<String>,
    tools: ParallelTools<'_>,
) {
    run_agent_inner(
        tx,
        cancel,
        max_tool_calls,
        messages,
        round,
        execute,
        pending_inputs,
        run_agents,
        approve,
        hooks,
        session_command,
        Some(tools),
    );
}

#[allow(clippy::too_many_arguments)] // the loop's full seam set
fn run_agent_inner(
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    max_tool_calls: usize,
    messages: &mut Vec<ChatMessage>,
    mut round: impl FnMut(&[ChatMessage]) -> RoundOutcome,
    mut execute: impl FnMut(&ToolCallRequest, &mut dyn FnMut(ToolProgress<'_>)) -> ToolOutcome,
    mut pending_inputs: impl FnMut() -> Vec<PendingInput>,
    mut run_agents: impl FnMut(&[ToolCallRequest]) -> Vec<(String, String)>,
    mut approve: impl FnMut(&ToolCallRequest, bool) -> Approval,
    hooks: &dyn HookSink,
    session_command: &dyn Fn(&str) -> Option<String>,
    parallel: Option<ParallelTools<'_>>,
) {
    let mut used_calls = 0usize;
    // 从第一次由 Stop/SubagentStop 强制产生的续写起为 true——
    // 即 payload 的循环保护标志（docs/tools/hooks.md）。
    let mut stop_hook_active = false;
    // 连续以未完成状态结束的轮数；任何进展都会将其归零
    // （docs/architecture/unfinished-replies.md）。
    let mut unfinished_rounds = 0usize;
    // 本回合内的只读工具重复调用追踪，用于打断原地打转。
    let mut repeat_tracker = RepeatTracker::default();
    loop {
        if cancel.is_cancelled() {
            return;
        }
        // 通知在前，用户自己的消息在后：完成 note 是一条*结果*，
        // 属于它紧随的工具结果，而用户刚说的内容是
        // 对话中最新的东西，必须是模型最后读到的。
        let (notices, steered): (Vec<_>, Vec<_>) = pending_inputs()
            .into_iter()
            .partition(|input| matches!(input, PendingInput::Notice { .. }));
        for input in notices.into_iter().chain(steered) {
            match input {
                // 被保留的 notice cell 也落在这里，即模型读到它的地方——
                // 而不是 TUI 最先到达的某个工具边界
                // （docs/tools/background.md）。
                PendingInput::Notice { seq, text } => {
                    let _ = tx.send(StreamEvent::NoticeDelivered { seq });
                    messages.push(ChatMessage::user(&text));
                }
                // 用户输入框上方排队的行会在模型真正拿到文本的那一刻
                // 变成真正的气泡（docs/input/queue.md）。
                PendingInput::User(text) => {
                    let _ = tx.send(StreamEvent::Steered { text: text.clone() });
                    messages.push(ChatMessage::user(&text));
                }
            }
        }
        let outcome = if let Some(pruned) = prune_old_tool_results(messages) {
            round(&pruned)
        } else {
            round(messages)
        };
        match outcome {
            // 完全没有答案：一轮只思考，或什么也没说，
            // 就结束了回合。用它结束回合看起来像完成了，实际上
            // 什么也没完成（docs/architecture/unfinished-replies.md）。
            RoundOutcome::Complete {
                text,
                provider_reasoning,
            } if text.trim().is_empty() => {
                if !continue_unfinished(
                    Unfinished::Empty,
                    &text,
                    provider_reasoning,
                    &mut unfinished_rounds,
                    messages,
                    tx,
                    cancel,
                    hooks,
                ) {
                    return;
                }
            }
            // 半个答案，或没有答案：provider 在其输出上限处停止了回复，
            // 通常是在一段耗尽整个预算的思考之后。
            RoundOutcome::CutOff {
                text,
                provider_reasoning,
            } => {
                if !continue_unfinished(
                    Unfinished::CutOff,
                    &text,
                    provider_reasoning,
                    &mut unfinished_rounds,
                    messages,
                    tx,
                    cancel,
                    hooks,
                ) {
                    return;
                }
            }
            RoundOutcome::Complete {
                text,
                provider_reasoning,
            } => {
                unfinished_rounds = 0;
                // `Stop` / `SubagentStop`（docs/tools/hooks.md），在“模型
                // 完成回答”这一原生位置触发——而且*只*在这里：
                // 绝不在取消时、
                // 错误时（它的参考实现触发 StopFailure，我们未建模）、
                // `/compact` 回合时（该后端携带 NoHooks）或 `!` shell 时
                // （没有 agent 循环）。block 是续写反馈：到目前为止的回复变成
                // assistant 消息，反馈变成下一条用户消息——通过 HookNote
                // 记录，好让 transcript 和之后每个回合的上下文都保留它——
                // 并且同一回合再跑一轮。StreamDone 会等待，因此回合结束
                // 检查点落在每次续写之后，backtrack 也能恢复钩子驱动的
                // 工作。引擎从不拒绝再次 block：`stop_hook_active` 是
                // 钩子自己的保护（参考实现的确切姿态），而 Esc 仍是停止
                // 按钮（runner 轮询 token；中断从不会触发 Stop，因此
                // 它总能打断链条）。
                //
                // 钩子所说的内容作为它们的 cell 搭载在 note 上——
                // 反馈的 cell，或当它们放行回合结束时它们自己的 cell
                // （docs/tools/hooks.md *The hook-run cell*）。
                if !cancel.is_cancelled() {
                    let verdict = hooks.stop(stop_hook_active, &text, cancel);
                    // 它们运行时按下的 Esc 会收割它们，因此它们所说的话
                    // 已无意义：没有可继续的反馈（用户停止了回合），
                    // 没有 cell 说钩子因此出错，也没有 StreamDone——
                    // 被取消的轮次什么也不发，中断通知由边界来写。
                    if cancel.is_cancelled() {
                        return;
                    }
                    if let Some(block) = verdict.block {
                        let (label, feedback) = crate::hooks::stop_feedback_texts(&block);
                        let _ = tx.send(StreamEvent::HookNote {
                            label,
                            text: feedback.clone(),
                            report: verdict.report,
                        });
                        // 同上：空回复只有在带着块状 reasoning 时才进历史。
                        if !text.trim().is_empty() || keeps_empty_turn(provider_reasoning.as_ref())
                        {
                            let mut assistant = ChatMessage::new("assistant", &text);
                            assistant.provider_reasoning = provider_reasoning;
                            messages.push(assistant);
                        }
                        messages.push(ChatMessage::user(&feedback));
                        stop_hook_active = true;
                        continue;
                    }
                    send_hook_report(tx, verdict.report);
                }
                let _ = tx.send(StreamEvent::StreamDone);
                return;
            }
            RoundOutcome::Cancelled => return,
            // 本次运行预算拒绝的请求：回合以限制自身的消息结束，
            // 形态与工具调用上限相同——其 `StopFailure` 类型是
            // 参考实现对本地限制的兜底类型。
            RoundOutcome::Limit(message) => {
                send_hook_report(tx, hooks.stop_failure("unknown", &message, cancel));
                let _ = tx.send(StreamEvent::Error(message));
                return;
            }
            RoundOutcome::Failed(err) => {
                // `StopFailure`（docs/tools/hooks.md）：回合因错误结束。
                // 在 Error 发出之前触发，正如 Stop 在 StreamDone 之前——
                // 边界可能一听到就启动下一个排队的回合，而那个回合的
                // 钩子绝不能越过这一个。
                let details = err.to_string();
                send_hook_report(
                    tx,
                    hooks.stop_failure(crate::hooks::stop_failure_kind(&err), &details, cancel),
                );
                let _ = tx.send(StreamEvent::Error(details));
                return;
            }
            RoundOutcome::ToolCalls { assistant, calls } => {
                unfinished_rounds = 0;
                // 上限约束的是工具调用，而不是最终答案：一旦预算用完，
                // 模型仍会得到一次请求机会，在那里用纯文本回复即可完成
                // 回合——只有进一步的工具请求才会触发错误
                // （docs/tools/tools.md）。在这里、在本轮工具运行之前检查，
                // 还能避免一个预算已负担不起的调用被执行后只落得结果
                // 被丢弃。
                //
                // **零会完全解除这道兜底**——`/settings` 中
                // **Max tool calls** 的默认值（docs/state/settings.md）：一个长的
                // agentic 任务会按自己的节奏跑到结束，而不是在完成一半时
                // 被中途切断。用户的 Esc 就是停止按钮；上限是给那些想要
                // 硬性天花板的人准备的。
                if max_tool_calls > 0 && used_calls >= max_tool_calls {
                    let message = limit_error(max_tool_calls);
                    // 上限像错误一样结束回合：`unknown` 是参考实现的
                    // 兜底类型——本地限制并不是 API 错误类型。
                    send_hook_report(tx, hooks.stop_failure("unknown", &message, cancel));
                    let _ = tx.send(StreamEvent::Error(message));
                    return;
                }
                messages.push(assistant);
                // **预算按调用消耗，而不是按轮。** 一轮可以请求
                // 整个并行批次（docs/tools/parallel-tools.md），因此按轮计数
                // 会让一轮多次超支上限——`Max tool calls` 为 5 却运行了 15 个
                // 调用，即所报告的那个 bug。按预算仍允许的数量取走本轮
                // 尽可能多的调用，**按模型自身的顺序**；其余的在下面
                // 被拒绝，并予以应答，使存储的消息列表保持格式良好，
                // 然后回合结束。
                //
                // 截断而不是拒绝整个轮次很重要：否则一个以
                // 比整个上限还宽的批次开场的模型将什么也做不了，
                // 只会报错。
                let budget = if max_tool_calls == 0 {
                    calls.len()
                } else {
                    max_tool_calls.saturating_sub(used_calls)
                };
                let allowed_n = calls.len().min(budget);
                let (allowed, refused) = calls.split_at(allowed_n);
                used_calls += allowed_n;
                // 本轮中的 `agent` 调用走自己的路径
                // （docs/agents/agent-tool.md）：`run_agents` 闭包**并发**启动
                // 它们全部，发出 AgentBatch /
                // AgentGroupDone 事件，等待前台完成
                // （轮询同一个 cancel），并返回每个调用的工具
                // 结果。普通调用在串行循环上运行，或当整个批次独立时
                // 在共享 worker 池上运行
                // （docs/tools/parallel-tools.md）；随后每个结果按
                // 模型最初的调用顺序追加（严格的 provider 按相邻性
                // 配对结果）。
                let (agent_calls, rest): (Vec<&ToolCallRequest>, Vec<&ToolCallRequest>) = allowed
                    .iter()
                    .partition(|call| call.name == zeroth_tools::AGENT_TOOL_NAME);
                // 超出预算的普通调用：在下面以红色显示并解析，而不是
                // 丢弃，好让 cell 说明为什么什么都没运行。被拒绝的 *task*
                // 调用会被应答，但——就像被拒绝的 agent 调用一样——不显示
                // cell：它从一开始就没有 cell（docs/tools/task-tools.md）。
                let refused_rest: Vec<&ToolCallRequest> = refused
                    .iter()
                    .filter(|call| {
                        call.name != zeroth_tools::AGENT_TOOL_NAME
                            && !zeroth_state::tasks::is_task_tool(&call.name)
                    })
                    .collect();
                // 本轮的 wire 标识，先于它发出的任何其他内容
                // （docs/providers/prompt-caching.md）：每个会解析成记录的
                // 调用——允许的各类调用按模型的顺序，然后是仍会得到
                // cell 的被拒绝普通调用——都置于 provider 自己的 id 之下，
                // 好让应用给那些 cell 变成的记录打上戳。被拒绝的
                // task 或 agent 调用没有记录，会被排除在外。
                let _ = tx.send(StreamEvent::RoundCalls(
                    allowed
                        .iter()
                        .chain(refused_rest.iter().copied())
                        .map(|call| RoundCall {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        })
                        .collect(),
                ));
                let mut results: Vec<(String, String)> = Vec::with_capacity(calls.len());
                if !agent_calls.is_empty() {
                    // `PreToolUse` 也会门控 subagent 的启动
                    // 为其 Task 工具触发它，而 `Task` 在匹配器中别名到我们的
                    // `agent`（docs/tools/hooks.md）。block 会以普通的红色
                    // cell 拒绝启动；`updatedInput` 会重写它。门控侧的
                    // 裁决（`pre_approved`、`force_ask`）无事可做——启动从不
                    // 请求权限——而被启动 agent 的上下文无处落地：
                    // 启动方拥有调用结果。
                    let mut launchable: Vec<ToolCallRequest> = Vec::new();
                    for call in agent_calls {
                        let hook = hooks.pre_tool_use(call, cancel);
                        if let Some(block) = &hook.blocked {
                            let result = refuse_by_hook(
                                tx,
                                call,
                                session_command,
                                block,
                                &hook,
                                hooks.home(),
                            );
                            results.push((call.id.clone(), result));
                            continue;
                        }
                        launchable.push(match hook.updated_input {
                            Some(arguments) => ToolCallRequest {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                arguments,
                            },
                            None => call.clone(),
                        });
                    }
                    if !launchable.is_empty() {
                        results.extend(run_agents(&launchable));
                    }
                }
                // 预先宣布普通批次——在任何工具运行之前——这样 UI
                // 会一次性显示所有请求的调用，尚未执行的显示为
                // `⎿ Waiting…`。每个条目的 (name, args) 与对应的 ToolStart
                // 相同。当批次独立时，下面的执行可能
                // 在 worker 池上重叠，但每个 cell 仍按这个宣布的顺序
                // 解析。被拒绝的尾部跟随同一宣布，因此被截断的批次
                // 仍能完整显示。见 `docs/tools/parallel-tools.md`。
                // Task 调用被排除：它们在任何地方都不渲染 cell——
                // 实时检查清单就是它们的显示（docs/tools/task-tools.md）。
                let announced: Vec<&ToolCallRequest> = rest
                    .iter()
                    .copied()
                    .filter(|call| !zeroth_state::tasks::is_task_tool(&call.name))
                    .chain(refused_rest.iter().copied())
                    .collect();
                if !announced.is_empty() {
                    let _ = tx.send(StreamEvent::ToolBatch(
                        announced
                            .iter()
                            .map(|call| ToolCallSummary {
                                name: display_name(&call.name),
                                args: summarize_call_naming(
                                    &call.name,
                                    &call.arguments,
                                    session_command,
                                ),
                                call_id: Some(call.id.clone()),
                            })
                            .collect(),
                    ));
                }
                // 图像 `read` 的像素：按调用收集，并附加在本轮工具结果
                // **之后**，工具结果必须保持连续（严格的 provider 要求
                // 每个 tool_call 都直接在 assistant 消息之后得到应答）。
                // 每个附件都是一条 user 角色的 parts 消息——这是所有
                // OpenAI 兼容视觉端点都接受的唯一多模态形状；`tool` 角色的
                // 消息会拒绝图像 parts。上下文会以相同形状重放到后续
                // 回合（`crate::context`）。见
                // `docs/tools/tools.md`。
                let mut attachments: Vec<ChatMessage> = Vec::new();
                let mut cancelled_mid_tools = false;
                // 将 `rest` 划分为最大的连续可并行段
                // （`docs/tools/parallel-tools.md`），这样一个不兼容的尾部
                // 调用（例如 `[read A, read B, bash C]`）也绝不会迫使
                // 前面的独立 read 串行运行。
                let mut cursor = 0usize;
                while cursor < rest.len() {
                    let mut run_end = cursor + 1;
                    if parallel.is_some_and(|tools| tools.workers >= 2) {
                        while run_end < rest.len()
                            && zeroth_tools::batch_is_parallelizable(&rest[cursor..=run_end])
                        {
                            run_end += 1;
                        }
                    }
                    if run_end - cursor >= 2
                        && let Some(tools) = parallel
                    {
                        if run_parallel_batch(
                            &rest[cursor..run_end],
                            tx,
                            cancel,
                            &mut approve,
                            hooks,
                            session_command,
                            tools,
                            &mut results,
                            &mut attachments,
                        ) {
                            cancelled_mid_tools = true;
                            break;
                        }
                        cursor = run_end;
                        continue;
                    }
                    let call = rest[cursor];
                    cursor += 1;
                    {
                        if cancel.is_cancelled() {
                            cancelled_mid_tools = true;
                            break;
                        }
                        // task 工具调用（docs/tools/task-tools.md）：无需权限、
                        // 即时、无 cell——通过单个 TaskCall 事件解析，而不是
                        // announce/Start/End 三件套，调用后的快照搭载在结果上，
                        // 好让实时检查清单恰好在操作运行时更新，位于本轮
                        // 可见调用之间，按模型自身的顺序。结果仍像任何
                        // 工具的结果一样反馈。
                        if zeroth_state::tasks::is_task_tool(&call.name) {
                            let mut sink = |_: ToolProgress<'_>| {};
                            let outcome = execute(call, &mut sink);
                            let _ = tx.send(StreamEvent::TaskCall {
                                name: display_name(&call.name),
                                args: summarize_call(&call.name, &call.arguments),
                                arguments: call.arguments.clone(),
                                output: outcome.output.clone(),
                                ok: outcome.ok,
                                tasks: outcome.tasks.clone().unwrap_or_default(),
                            });
                            results.push((call.id.clone(), outcome.context_text().to_string()));
                            continue;
                        }
                        // `PreToolUse`（docs/tools/hooks.md），位于门控之前，
                        // 原因与门控位于 ToolStart 之前相同：在用户自己的
                        // 命令做决定时，没有任何东西已运行，也没有任何东西
                        // 显示为运行中。钩子可以拒绝调用、重写其参数，
                        // 或自行回答门控的问题。
                        let hook = hooks.pre_tool_use(call, cancel);
                        if let Some(block) = &hook.blocked {
                            let result = refuse_by_hook(
                                tx,
                                call,
                                session_command,
                                block,
                                &hook,
                                hooks.home(),
                            );
                            results.push((call.id.clone(), result));
                            continue;
                        }
                        // 钩子的 `updatedInput` 会替换所有下游环节的参数——
                        // 门控的提示、执行器以及记录的 cell 都看到实际
                        // 将要运行的内容。
                        let rewritten =
                            hook.updated_input
                                .as_ref()
                                .map(|arguments| ToolCallRequest {
                                    id: call.id.clone(),
                                    name: call.name.clone(),
                                    arguments: arguments.clone(),
                                });
                        let call = rewritten.as_ref().unwrap_or(call);
                        // 权限门控（docs/state/permissions.md），在 ToolStart 之前
                        // 询问，这样在用户（或 auto 模式的分类器）决定时，
                        // 没有任何东西已运行——也没有任何东西被宣布为
                        // 运行中。拒绝仍会发出 Start/End 对，因此调用会作为
                        // 红色 cell 落入历史和 transcript，而*模型*读到的是
                        // 更长的指示。
                        let approval = if hook.pre_approved {
                            // `permissionDecision: "allow"` 整体跳过门控——
                            // 连同跳过 `PermissionRequest` 钩子，它问的是
                            // “这可以在没有用户的情况下运行吗？”，而这个问题已得到回答。
                            // 分类器的来源行，上面带有钩子的事件。
                            let allowed = allowed_note(HookEvent::PreToolUse.name(), None);
                            Approval::AllowNoted {
                                note: match &hook.note {
                                    // 两个事实都成立，而用户两者都想要：
                                    // *为什么它在没有他们的情况下运行了*，以及钩子
                                    // 还做了什么。
                                    Some(note) => format!("{allowed} · {note}"),
                                    None => allowed,
                                },
                            }
                        } else {
                            approve(call, hook.force_ask)
                        };
                        if let Approval::Reject {
                            display,
                            result,
                            kind,
                        } = approval
                        {
                            let _ = tx.send(tool_start_event(call, session_command));
                            // 是 ToolRejected 而非 ToolEnd：它同时携带两个文本，
                            // 因此记录的调用会将面向模型的 `result` 与简短的
                            // cell 行一并保留，后续回合会重放
                            // 本轮实际发送的内容（docs/state/permissions.md）。
                            let _ = tx.send(StreamEvent::ToolRejected {
                                call_id: Some(call.id.clone()),
                                display,
                                result: result.clone(),
                                // 拒绝：没有运行任何东西，因此没有截断输出。
                                truncated: false,
                                // ……也没有时长：只有是谁拒绝了它
                                // （docs/state/rollout-records.md）。
                                run: crate::stream::ToolRun::refused(kind),
                            });
                            results.push((call.id.clone(), result));
                            continue;
                        }
                        let _ = tx.send(tool_start_event(call, session_command));
                        // 带 note 的批准（auto 模式分类器的 allow）
                        // 搭载在自己的事件上，好让解析后的 cell 追加
                        // 来源行（docs/state/permissions.md）。
                        if let Approval::AllowNoted { note } = approval {
                            let _ = tx.send(StreamEvent::ToolNote {
                                call_id: Some(call.id.clone()),
                                note,
                            });
                            // 预先批准的钩子已将自己的 note 折入上面
                            // AllowNoted 文本中；任何*其他*带 note 的批准
                            // （分类器、PermissionRequest 钩子）绝不能
                            // 吞掉 PreToolUse 钩子的来源行。
                            if !hook.pre_approved
                                && let Some(note) = &hook.note
                            {
                                let _ = tx.send(StreamEvent::ToolNote {
                                    call_id: Some(call.id.clone()),
                                    note: note.clone(),
                                });
                            }
                        } else if let Some(note) = &hook.note {
                            // 添加了上下文、发出警告或对用户说话但未对调用
                            // 做决定的钩子，仍会留下它暗淡的 `⎿` 行——
                            // 同一来源通道，因此记录和 `/resume` 免费获得。
                            let _ = tx.send(StreamEvent::ToolNote {
                                call_id: Some(call.id.clone()),
                                note: note.clone(),
                            });
                        }
                        // 在工具的实时输出产生时将其转发给 UI，
                        // 好让运行中的 cell 持续跟踪它（docs/ui/tool-streaming.md）。
                        // sink 在应用侧指向最前面的运行中调用；不流式的工具
                        // （read/write/edit）则从不调用它。
                        let mut on_output = |progress: ToolProgress<'_>| {
                            let event = match progress {
                                // 已定文本追加，实时行替换
                                // 最后几行（docs/tools/interactive-shell.md）。
                                ToolProgress::Screen { settled, live } => StreamEvent::ToolScreen {
                                    call_id: Some(call.id.clone()),
                                    settled: settled.to_string(),
                                    live: live.to_string(),
                                },
                                ToolProgress::Title(title) => StreamEvent::ToolTitle {
                                    call_id: Some(call.id.clone()),
                                    title: title.to_string(),
                                },
                            };
                            let _ = tx.send(event);
                        };
                        // 仅围绕执行器计时，正如 对 spawn 和等待计时：
                        // 权限提示和钩子不属于调用的运行时长
                        // （docs/state/rollout-records.md）。
                        let started = std::time::Instant::now();
                        let mut outcome = execute(call, &mut on_output);
                        let ran = outcome.run(started.elapsed());
                        // `PostToolUse`（docs/tools/hooks.md）：调用已运行，因此
                        // 没有什么可拒绝的了——只有话要说。钩子添加的任何内容
                        // 都通过结果已有的双文本拆分进入**面向模型**的文本，
                        // 这样 cell 继续显示工具自己的输出，而 `context_output`
                        // 携带模型实际读到的内容（并且 `/resume` 会重放它）。
                        // 它**只对成功的调用**触发——两个参考实现都是如此
                        // （将失败路由到其单独的 `PostToolUseFailure`
                        // 事件，根本不构建 payload），因此为两者编写的
                        // write 后格式化钩子，在写入失败后绝不会在这里运行。
                        // 后台化的调用尚未产生输出，因此也同样不触发。
                        // 运行了但失败的调用走参考实现单独的
                        // `PostToolUseFailure`，答案相同。
                        let post = match (&outcome.background, outcome.ok) {
                            (Some(_), _) => crate::hooks::PostToolVerdict::default(),
                            (None, true) => hooks.post_tool_use(call, &outcome, cancel),
                            (None, false) => hooks.post_tool_use_failure(call, &outcome, cancel),
                        };
                        if let Some(note) = post.note {
                            let _ = tx.send(StreamEvent::ToolNote {
                                call_id: Some(call.id.clone()),
                                note,
                            });
                        }
                        // PreToolUse 钩子的上下文是在调用运行前承诺的，
                        // 因此它会折入发生的任何事情——包括失败和
                        // 后台启动。
                        let added: Vec<String> =
                            hook.context.into_iter().chain(post.context).collect();
                        if !added.is_empty() {
                            outcome.context = Some(format!(
                                "{}\n\n{}",
                                outcome.context_text(),
                                added.join("\n\n")
                            ));
                        }
                        // 后台化的调用通过自己的事件解析——cell 显示固定的
                        // 后台化行，而启动文本仍会成为模型读到的工具结果
                        // （docs/tools/background.md）。面向模型的 `context`
                        // 与显示文本不同（ask 工具的解析，`docs/tools/ask.md`）
                        // 的结果则改为搭载双文本事件——`ToolAnswered` 绿色、
                        // `ToolRejected` 红色——好让记录的调用保留两者。
                        match (&outcome.background, &outcome.context) {
                            (Some(id), _) => {
                                let _ = tx.send(StreamEvent::ToolBackgrounded {
                                    id: id.clone(),
                                    call_id: Some(call.id.clone()),
                                    // 模型读到的内容——包括钩子的上下文——
                                    // 因为记录保留这个，而 cell 无论哪种情况
                                    // 都显示其固定行。
                                    output: outcome.context_text().to_string(),
                                    run: ran,
                                });
                            }
                            (None, Some(context)) if outcome.ok => {
                                let _ = tx.send(StreamEvent::ToolAnswered {
                                    call_id: Some(call.id.clone()),
                                    display: outcome.output.clone(),
                                    result: context.clone(),
                                    // 调用已运行：被钩子修改过的 `bash`，若其
                                    // 输出触达字节上限，仍需要它的 `…`
                                    // 标记（docs/tools/hooks.md）。
                                    truncated: outcome.truncated,
                                    run: ran,
                                });
                            }
                            (None, Some(context)) => {
                                let _ = tx.send(StreamEvent::ToolRejected {
                                    call_id: Some(call.id.clone()),
                                    display: outcome.output.clone(),
                                    result: context.clone(),
                                    truncated: outcome.truncated,
                                    run: ran,
                                });
                            }
                            (None, None) => {
                                let _ = tx.send(StreamEvent::ToolEnd {
                                    call_id: Some(call.id.clone()),
                                    output: outcome.output.clone(),
                                    ok: outcome.ok,
                                    truncated: outcome.truncated,
                                    run: ran,
                                });
                            }
                        }
                        // 当结果拆分了两者时，模型读取上下文文本
                        // （对每个普通调用，它等于显示文本）。
                        results.push((call.id.clone(), outcome.context_text().to_string()));
                        if let Some(url) = outcome.image {
                            let path = summarize_call(&call.name, &call.arguments);
                            attachments.push(ChatMessage::with_parts(
                                "user",
                                vec![
                                    ContentPart::text(image_attachment_note(&path)),
                                    ContentPart::image(url),
                                ],
                            ));
                        }
                    }
                }
                // 被上限拒绝的调用：每一个都显示为自己的红色 cell
                // （一个从未获得运行机会的批次兄弟），并用模型读到的
                // 相同文本应答，好让存储的消息列表对 `/resume` 或续写
                // 保持格式良好。
                for call in &refused_rest {
                    let _ = tx.send(tool_start_event(call, session_command));
                    // 一个普通的 ToolEnd：cell 文本和工具结果是
                    // 同一行，因此没有第二个文本可供
                    // `ToolRejected` 携带（docs/state/settings.md）。
                    let _ = tx.send(StreamEvent::ToolEnd {
                        call_id: Some(call.id.clone()),
                        output: TOOL_LIMIT_OUTPUT.to_string(),
                        ok: false,
                        truncated: false,
                        run: crate::stream::ToolRun::refused(
                            crate::stream::ToolErrorKind::ToolCallLimit,
                        ),
                    });
                }
                // 被拒绝的 `agent` 调用从未启动，因此没有 cell——
                // 只有模型需要的答案。
                for call in refused {
                    results.push((call.id.clone(), TOOL_LIMIT_OUTPUT.to_string()));
                }
                // 结果按模型最初的调用顺序追加。未执行的调用——因为取消
                // 先到——也会被应答，好让存储的列表对续写保持格式良好，
                // 并使用其 cell 显示的措辞（`Interrupted by user`），
                // 这样被停止的 subagent 的续写读到的内容与其会话视图
                // 显示的一致（docs/input/interrupt.md）。
                for call in &calls {
                    let mut output = results.iter().find(|(id, _)| id == &call.id).map_or_else(
                        || zeroth_model::tools::INTERRUPT_TOOL_OUTPUT.to_string(),
                        |(_, out)| out.clone(),
                    );
                    if !cancelled_mid_tools
                        && results.iter().any(|(id, _)| id == &call.id)
                        && let Some(note) = repeat_tracker.record_and_note(call)
                    {
                        output.push_str(note);
                    }
                    messages.push(ChatMessage::tool_result(&call.id, &output));
                }
                messages.append(&mut attachments);
                // 在工具运行期间落下的取消会在这里收割我们，而不是
                // 再花一轮去只返回 Cancelled。
                if cancelled_mid_tools || cancel.is_cancelled() {
                    return;
                }
                // 上限截断了本轮：放得下的都运行了，每个调用都已应答，
                // 因此在这里结束回合，而不是请求一个预算已然耗尽的
                // 轮次。
                if !refused.is_empty() {
                    let message = limit_error(max_tool_calls);
                    send_hook_report(tx, hooks.stop_failure("unknown", &message, cancel));
                    let _ = tx.send(StreamEvent::Error(message));
                    return;
                }
            }
        }
    }
}

/// 并行批次中的一次调用：要么是要运行的任务，要么是在能运行之前就被
/// 拒绝的调用（钩子 block 或权限拒绝）。step 的位置就是模型的顺序——
/// 即使任务以另一种顺序完成，cell 也按该顺序解析。
enum ParallelStep {
    Job {
        call: ToolCallRequest,
        notes: Vec<String>,
        context: Option<String>,
    },
    Refused {
        call: ToolCallRequest,
        display: String,
        result: String,
        run: crate::stream::ToolRun,
        notes: Vec<String>,
    },
}

impl ParallelStep {
    fn call(&self) -> &ToolCallRequest {
        match self {
            Self::Job { call, .. } | Self::Refused { call, .. } => call,
        }
    }

    fn notes(&self) -> &[String] {
        match self {
            Self::Job { notes, .. } | Self::Refused { notes, .. } => notes,
        }
    }
}

/// 一个 step 的宣布：它的 `ToolStart` 以及门控/钩子留下的 note，
/// 在这里——在调用方的线程上、`session_command` 所在之处——构建，
/// 这样 worker 只需发送就绪的事件。`session_command` 不是 `Sync`，
/// 因此无法搭乘进 worker 线程。
fn step_announcement(
    step: &ParallelStep,
    session_command: &dyn Fn(&str) -> Option<String>,
) -> Vec<StreamEvent> {
    let call = step.call();
    let mut events = vec![tool_start_event(call, session_command)];
    events.extend(step.notes().iter().map(|note| StreamEvent::ToolNote {
        call_id: Some(call.id.clone()),
        note: note.clone(),
    }));
    events
}

/// 运行一批独立的并行安全调用：钩子和批准串行执行，执行在
/// `tools.workers` 个 worker 上进行，cell 按模型的顺序解析。
/// 调用方通过
/// [`batch_is_parallelizable`](zeroth_tools::batch_is_parallelizable) 对批次进行门控。
/// 第一个调用是队列的前端，因此其实时输出会到达 TUI；
/// 其余的静默运行，直到顺序到达它们。当批次运行期间回合被取消时
/// 返回 `true`。
#[allow(clippy::too_many_arguments)] // 批次的接缝集合
#[allow(clippy::type_complexity)] // 每次调用的结果槽
fn run_parallel_batch(
    calls: &[&ToolCallRequest],
    tx: &UnboundedSender<StreamEvent>,
    cancel: &CancelToken,
    approve: &mut impl FnMut(&ToolCallRequest, bool) -> Approval,
    hooks: &dyn HookSink,
    session_command: &dyn Fn(&str) -> Option<String>,
    tools: ParallelTools<'_>,
    results: &mut Vec<(String, String)>,
    attachments: &mut Vec<ChatMessage>,
) -> bool {
    let mut steps: Vec<ParallelStep> = Vec::with_capacity(calls.len());
    for call in calls {
        if cancel.is_cancelled() {
            break;
        }
        let hook = hooks.pre_tool_use(call, cancel);
        if let Some(block) = &hook.blocked {
            let (display, mut result) =
                hook_block_texts(HookEvent::PreToolUse.name(), block, hooks.home());
            if let Some(context) = &hook.context {
                result.push_str("\n\n");
                result.push_str(context);
            }
            steps.push(ParallelStep::Refused {
                call: (*call).clone(),
                display,
                result,
                run: crate::stream::ToolRun::refused(crate::stream::ToolErrorKind::HookBlocked),
                notes: hook.note.iter().cloned().collect(),
            });
            continue;
        }
        let rewritten = hook
            .updated_input
            .as_ref()
            .map(|arguments| ToolCallRequest {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: arguments.clone(),
            });
        let call = rewritten.as_ref().unwrap_or(call);
        let approval = if hook.pre_approved {
            let allowed = allowed_note(HookEvent::PreToolUse.name(), None);
            Approval::AllowNoted {
                note: match &hook.note {
                    Some(note) => format!("{allowed} · {note}"),
                    None => allowed,
                },
            }
        } else {
            approve(call, hook.force_ask)
        };
        if let Approval::Reject {
            display,
            result,
            kind,
        } = approval
        {
            steps.push(ParallelStep::Refused {
                call: call.clone(),
                display,
                result,
                run: crate::stream::ToolRun::refused(kind),
                notes: Vec::new(),
            });
            continue;
        }
        let mut notes = Vec::new();
        if let Approval::AllowNoted { note } = approval {
            notes.push(note);
            if !hook.pre_approved
                && let Some(note) = &hook.note
            {
                notes.push(note.clone());
            }
        } else if let Some(note) = &hook.note {
            notes.push(note.clone());
        }
        // 分类器的 action log 按模型的顺序、在任何 worker 运行之前
        // 写入：本批次中较晚的裁决会看到模型先前请求的调用，
        // 与串行循环的日志完全一致。
        (tools.record)(call);
        steps.push(ParallelStep::Job {
            call: call.clone(),
            notes,
            context: hook.context,
        });
    }
    let jobs: Vec<(usize, ToolCallRequest)> = steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| match step {
            ParallelStep::Job { call, .. } => Some((index, call.clone())),
            ParallelStep::Refused { .. } => None,
        })
        .collect();
    let outcomes: Vec<std::sync::Mutex<Option<(ToolOutcome, std::time::Duration)>>> = (0..steps
        .len())
        .map(|_| std::sync::Mutex::new(None))
        .collect();
    // 哪些调用已从取走它们的 worker 那里宣布了自己的 `ToolStart`
    // （以及 note）。下面的解析过程只宣布没有 worker 触及的那些——
    // 被拒绝的调用，或 Esc 在启动前取消的任务——因此 note
    // 永远不会发送两次。
    let started: Vec<std::sync::atomic::AtomicBool> = (0..steps.len())
        .map(|_| std::sync::atomic::AtomicBool::new(false))
        .collect();
    let announce: Vec<Vec<StreamEvent>> = steps
        .iter()
        .map(|step| step_announcement(step, session_command))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    if !jobs.is_empty() {
        let workers = tools.workers.clamp(2, 64).min(jobs.len());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let job = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((index, call)) = jobs.get(job) else {
                            break;
                        };
                        // 串行循环永远不会触及的调用：Esc 在这个 worker 取走它
                        // 之前就落下了。让它的槽位保持为空；解析过程会将其
                        // 作为中断应答，而不会为一个从未运行的工具
                        // 触发 PostToolUse 失败钩子。
                        if cancel.is_cancelled() {
                            break;
                        }
                        // 每个 worker 在实际启动自己的调用时才宣布它，
                        // 因此每个执行中的调用都显示 `Running`
                        // （并跟踪自己的输出），即使它的兄弟正在运行——
                        // 批次在 wire 上和屏幕上都重叠，只有记录
                        // 等待模型的顺序。
                        if let Some(events) = announce.get(*index) {
                            started[*index].store(true, std::sync::atomic::Ordering::SeqCst);
                            for event in events {
                                let _ = tx.send(event.clone());
                            }
                        }
                        let started_at = std::time::Instant::now();
                        let mut sink = |progress: ToolProgress<'_>| {
                            let event = match progress {
                                ToolProgress::Screen { settled, live } => StreamEvent::ToolScreen {
                                    call_id: Some(call.id.clone()),
                                    settled: settled.to_string(),
                                    live: live.to_string(),
                                },
                                ToolProgress::Title(title) => StreamEvent::ToolTitle {
                                    call_id: Some(call.id.clone()),
                                    title: title.to_string(),
                                },
                            };
                            let _ = tx.send(event);
                        };
                        let outcome = (tools.execute)(call, &mut sink);
                        let elapsed = started_at.elapsed();
                        if let Ok(mut slot) = outcomes[*index].lock() {
                            *slot = Some((outcome, elapsed));
                        }
                    }
                });
            }
        });
    }
    for (index, step) in steps.into_iter().enumerate() {
        // 没有 worker 触及的 step——被拒绝的调用（没有 worker 运行它），
        // 或 Esc 在分派前取消的任务——在这里按模型的顺序宣布自己。
        // 每个被 worker 触及的 step 在启动时已经宣布过自己，
        // 因此它的 note 不会被发送两次。
        if !started[index].load(std::sync::atomic::Ordering::SeqCst) {
            for event in &announce[index] {
                let _ = tx.send(event.clone());
            }
        }
        match step {
            ParallelStep::Refused {
                call,
                display,
                result,
                run,
                ..
            } => {
                let _ = tx.send(StreamEvent::ToolRejected {
                    call_id: Some(call.id.clone()),
                    display,
                    result: result.clone(),
                    truncated: false,
                    run,
                });
                results.push((call.id.clone(), result));
            }
            ParallelStep::Job { call, context, .. } => {
                let slot = outcomes[index].lock().ok().and_then(|mut slot| slot.take());
                let (mut outcome, elapsed, dispatched) = match slot {
                    Some((outcome, elapsed)) => (outcome, elapsed, true),
                    None => (
                        ToolOutcome::error(zeroth_model::tools::INTERRUPT_TOOL_OUTPUT),
                        std::time::Duration::ZERO,
                        false,
                    ),
                };
                let ran = if dispatched {
                    outcome.run(elapsed)
                } else {
                    crate::stream::ToolRun::refused(crate::stream::ToolErrorKind::Interrupted)
                };
                let post = match (&outcome.background, outcome.ok) {
                    (Some(_), _) => crate::hooks::PostToolVerdict::default(),
                    _ if !dispatched => crate::hooks::PostToolVerdict::default(),
                    (None, true) => hooks.post_tool_use(&call, &outcome, cancel),
                    (None, false) => hooks.post_tool_use_failure(&call, &outcome, cancel),
                };
                if let Some(note) = post.note {
                    let _ = tx.send(StreamEvent::ToolNote {
                        call_id: Some(call.id.clone()),
                        note,
                    });
                }
                let added: Vec<String> = context.into_iter().chain(post.context).collect();
                if !added.is_empty() {
                    outcome.context = Some(format!(
                        "{}\n\n{}",
                        outcome.context_text(),
                        added.join("\n\n")
                    ));
                }
                match (&outcome.background, &outcome.context) {
                    (Some(id), _) => {
                        let _ = tx.send(StreamEvent::ToolBackgrounded {
                            id: id.clone(),
                            call_id: Some(call.id.clone()),
                            output: outcome.context_text().to_string(),
                            run: ran,
                        });
                    }
                    (None, Some(context)) if outcome.ok => {
                        let _ = tx.send(StreamEvent::ToolAnswered {
                            call_id: Some(call.id.clone()),
                            display: outcome.output.clone(),
                            result: context.clone(),
                            truncated: outcome.truncated,
                            run: ran,
                        });
                    }
                    (None, Some(context)) => {
                        let _ = tx.send(StreamEvent::ToolRejected {
                            call_id: Some(call.id.clone()),
                            display: outcome.output.clone(),
                            result: context.clone(),
                            truncated: outcome.truncated,
                            run: ran,
                        });
                    }
                    (None, None) => {
                        let _ = tx.send(StreamEvent::ToolEnd {
                            call_id: Some(call.id.clone()),
                            output: outcome.output.clone(),
                            ok: outcome.ok,
                            truncated: outcome.truncated,
                            run: ran,
                        });
                    }
                }
                results.push((call.id.clone(), outcome.context_text().to_string()));
                if let Some(url) = outcome.image {
                    let path = summarize_call(&call.name, &call.arguments);
                    attachments.push(ChatMessage::with_parts(
                        "user",
                        vec![
                            ContentPart::text(image_attachment_note(&path)),
                            ContentPart::image(url),
                        ],
                    ));
                }
            }
        }
    }
    cancel.is_cancelled()
}

/// 依据 `call` 的 `PreToolUse` 钩子 block 拒绝它，并交回模型读到的内容。
/// 完整复用权限门控自身的拒绝事件——红色 cell、`context_output` 上面向
/// 模型的文本，以及会重放两者的 `/resume`——同时保留而不是丢弃钩子
/// 所说的其他内容：它的 note（某个兄弟处理器的警告、一个
/// `systemMessage`）在 cell 的暗淡行上，以及拒绝之后它的上下文。
/// cell 会从 `home`（即 sink 的 [`HookSink::home`]）处点明钩子的
/// `hooks.json`（`docs/tools/hooks.md` *What the user sees*）。
fn refuse_by_hook(
    tx: &UnboundedSender<StreamEvent>,
    call: &ToolCallRequest,
    session_command: &dyn Fn(&str) -> Option<String>,
    block: &zeroth_model::hooks::HookBlock,
    hook: &crate::hooks::PreToolVerdict,
    home: Option<&std::path::Path>,
) -> String {
    let (display, mut result) = hook_block_texts(HookEvent::PreToolUse.name(), block, home);
    if let Some(context) = &hook.context {
        result.push_str("\n\n");
        result.push_str(context);
    }
    let _ = tx.send(tool_start_event(call, session_command));
    if let Some(note) = &hook.note {
        let _ = tx.send(StreamEvent::ToolNote {
            call_id: Some(call.id.clone()),
            note: note.clone(),
        });
    }
    let _ = tx.send(StreamEvent::ToolRejected {
        call_id: Some(call.id.clone()),
        display,
        result: result.clone(),
        // 拒绝：没有运行任何东西，因此没有截断输出。
        truncated: false,
        run: crate::stream::ToolRun::refused(crate::stream::ToolErrorKind::HookBlocked),
    });
    result
}

/// 宣布 `call` 的 `ToolStart`：显示名称、单行头部摘要、模型自己给出的
/// `description`（如果提供了的话）——以及**逐字参数**，正是它让记录的调用
/// 能在下一回合无损重放，而不是从摘要重建
/// （`docs/architecture/context.md`）。
fn tool_start_event(
    call: &ToolCallRequest,
    session_command: &dyn Fn(&str) -> Option<String>,
) -> StreamEvent {
    StreamEvent::ToolStart {
        call_id: Some(call.id.clone()),
        name: display_name(&call.name),
        args: summarize_call_naming(&call.name, &call.arguments, session_command),
        detail: zeroth_tools::call_description(&call.name, &call.arguments),
        arguments: Some(call.arguments.clone()),
    }
}

/// 发送给模型时始终完整保留的最近工具调用轮次数，避免短中程排查回看代码时被迫重读。
const KEEP_RECENT_TOOL_ROUNDS: usize = 5;
/// 再往前这么多轮仍保留头尾：它们是"刚才的工作"，细节还有用。
const NEAR_TOOL_ROUNDS: usize = 20;
/// 所有工具输出总字节数超过该预算时，才启动早期工具结果折叠。
///
/// 为什么按**体积**而不是按轮数：每次请求都要把整份上下文发上去，`cached`
/// 只省模型侧的 prefill，**不省上传**。一次 2.8 MB 的请求在 2 Mbit/s 的上行上
/// 就是 11 秒的"没有反应"——用户量到的 10 秒正是这个，不是 provider 慢
/// （同一会话的用量记录里 99% 的输入命中缓存）。折叠把最老的输出降到几百字节，
/// 上传量落到几百 KB。
const TOTAL_TOOL_BYTES_BUDGET: usize = 48 * 1024;
/// 折叠早期工具结果时保留的头部字节数（近层）。
const NEAR_TOOL_HEAD_BYTES: usize = 512;
/// 折叠早期工具结果时保留的尾部字节数（近层）。
const NEAR_TOOL_TAIL_BYTES: usize = 256;
/// 更老的层只留开头一点点：几十轮之前的输出几乎不再被直接引用。
const FAR_TOOL_HEAD_BYTES: usize = 160;
/// 更老的层不留尾巴——尾巴属于"刚才"。
const FAR_TOOL_TAIL_BYTES: usize = 0;

/// 对早期轮次中体积过大的工具输出做头尾折叠，仅用于本次请求视图，
/// 不修改持久化与回放用的原始 `messages`。
///
/// 分层按**距末尾的轮数**取样，而不是按体积挑：折叠集合必须随上下文增长单调
/// 扩张，否则同一个老条目有时折叠、有时不折叠，前缀缓存每次都要重算
/// （`docs/providers/prompt-caching.md`）。最近 [`KEEP_RECENT_TOOL_ROUNDS`] 轮原样；
/// 再往前到 [`NEAR_TOOL_ROUNDS`] 轮留头尾；更老的只留开头。
fn prune_old_tool_results(messages: &[ChatMessage]) -> Option<Vec<ChatMessage>> {
    let total_tool_bytes: usize = messages
        .iter()
        .filter(|m| m.role == "tool")
        .filter_map(|m| match &m.content {
            zeroth_providers::wire::MessageContent::Text(t) => Some(t.len()),
            _ => None,
        })
        .sum();
    if total_tool_bytes <= TOTAL_TOOL_BYTES_BUDGET {
        return None;
    }
    let round_starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == "assistant" && !m.tool_calls.is_empty())
        .map(|(i, _)| i)
        .collect();
    let rounds = round_starts.len();
    if rounds <= KEEP_RECENT_TOOL_ROUNDS {
        return None;
    }
    let near_cutoff = round_starts[rounds.saturating_sub(NEAR_TOOL_ROUNDS)];
    let keep_cutoff = round_starts[rounds - KEEP_RECENT_TOOL_ROUNDS];
    let mut cloned: Option<Vec<ChatMessage>> = None;
    for (idx, msg) in messages[..keep_cutoff].iter().enumerate() {
        if msg.role != "tool" {
            continue;
        }
        let zeroth_providers::wire::MessageContent::Text(text) = &msg.content else {
            continue;
        };
        let (head, tail) = if idx < near_cutoff {
            (FAR_TOOL_HEAD_BYTES, FAR_TOOL_TAIL_BYTES)
        } else {
            (NEAR_TOOL_HEAD_BYTES, NEAR_TOOL_TAIL_BYTES)
        };
        let folded = fold_tool_text(text, head, tail);
        if folded.len() >= text.len() {
            continue;
        }
        let list = cloned.get_or_insert_with(|| messages.to_vec());
        list[idx].content = zeroth_providers::wire::MessageContent::Text(folded);
    }
    cloned
}

/// 按 UTF-8 字符边界截取工具文本的头尾，并在中间标明省略字节数。
fn fold_tool_text(text: &str, head_bytes: usize, tail_bytes: usize) -> String {
    let mut head_end = head_bytes.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(tail_bytes);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if head_end >= tail_start {
        return text.to_string();
    }
    let omitted = tail_start - head_end;
    format!(
        "{}\n... [omitted {omitted} bytes from earlier tool output] ...\n{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

/// 记录本回合内只读工具的调用次数，在重复打转时向模型追加简短提醒。
#[derive(Default)]
struct RepeatTracker {
    exact_calls: std::collections::HashMap<(String, String), usize>,
    read_paths: std::collections::HashMap<String, usize>,
}

impl RepeatTracker {
    fn record_and_note(&mut self, call: &ToolCallRequest) -> Option<&'static str> {
        let name = call.name.to_ascii_lowercase();
        if !matches!(name.as_str(), "read" | "grep" | "glob") {
            return None;
        }
        let exact_count = self
            .exact_calls
            .entry((name.clone(), call.arguments.trim().to_string()))
            .or_insert(0);
        *exact_count += 1;
        if *exact_count >= 2 {
            return Some(
                "\n\n[Note: You already ran this exact tool call earlier in this turn. Avoid repeating identical searches/reads; use the results already in context or narrow your query.]",
            );
        }
        if name == "read" {
            let path = summarize_call(&call.name, &call.arguments);
            if !path.is_empty() {
                let path_count = self.read_paths.entry(path).or_insert(0);
                *path_count += 1;
                if *path_count >= 3 {
                    return Some(
                        "\n\n[Note: You have read this file multiple times in this turn. Use grep to locate the exact symbol/line, or batch remaining sections in parallel.]",
                    );
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests;
