//! `/resume` 会话文件 —— 纯核心（见 `docs/state/resume.md`）。
//!
//! 每段对话都被记录到一个 风格的 JSONL "rollout" 文件：
//! 第 1 行是一条 `session_meta` 记录，之后每个完成的 [`HistoryItem`] 在
//! 落入 `App::history` 时占一行 —— 只记录已完成条目，绝不记录流式增量
//! 。
//! `/resume` 选择器列出这些文件并加载其中一个。
//!
//! 本模块负责磁盘格式（serde 作用于它**自己的**记录类型 ——
//! 应用类型保持无 serde）、回读解析（格式错误/未知的行被跳过，
//! 的向前兼容读取器），以及选择器的纯函数素材：首条用户消息预览
//! 和人性化年龄。所有文件/时钟/pid I/O 都位于 `main.rs` 的边界层
//! （`SessionRecorder`），它把时间戳和 id 注入这些纯函数 ——
//! `set_clock` 模式。
//!

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agents::AgentStatus;
use crate::checkpoint::Checkpoint;
pub use zeroth_model::session::{
    SessionSnippet, SessionSummary, project_name_from_cwd, relative_age, title_of,
};
use zeroth_model::status::TurnSummary;
use zeroth_model::tools::{ToolCall, ToolStatus};
use zeroth_model::types::STATUS_VERBS;
use zeroth_model::types::{AgentGroup, AgentGroupEntry, AgentNotice, HistoryItem, Message, Role};
use zeroth_providers::settings::ModelSelection;

/// `session_meta` 载荷 —— 每个 rollout 文件的第一行（的 `SessionMeta`：
/// 身份标识，加上足够在之后标记该会话的上下文）。
/// `timestamp` 是会话开始时间（UTC，由边界层提供）；`cwd`/`model`
/// 在记录时镜像页脚的 [`SessionInfo`] 字符串。
///
/// [`SessionInfo`]: zeroth_model::types::SessionInfo
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// 唯一的会话 id —— 也嵌入文件名中。绝不回读解析
    /// （resume 依据*路径*）；唯一性才是关键。
    pub id: String,
    /// 会话开始时间戳。
    pub timestamp: String,
    /// 记录该会话时所用的工作目录。
    pub cwd: String,
    /// 后端的模型 id（[`ReplySource::model_name`]）。
    ///
    /// [`ReplySource::model_name`]: crate::stream::ReplySource::model_name
    pub model: String,
    /// 可选来源标识（新会话不再写入，保留以兼容旧 rollout 文件）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub originator: String,
    /// 记录所用 crate 的版本（`CARGO_PKG_VERSION`）。
    pub version: String,
    /// 稳定的项目指纹（可选，兼容旧 rollout 文件）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// 展示用的项目名称（可选，兼容旧 rollout 文件）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
}

/// 一行 JSONL：写入时的时间戳加上带标签的记录 —— 的
/// `RolloutLine { timestamp, type, payload }` 形状。
#[derive(Serialize, Deserialize)]
struct LineRecord {
    timestamp: String,
    #[serde(flatten)]
    item: ItemRecord,
}

/// 每行的带标签载荷：一条 session-meta 行或
/// 一个已完成的历史条目。未知的 `type` 会解析失败并被读取器跳过 ——
/// 这就是向前兼容约定。
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
enum ItemRecord {
    SessionMeta(SessionMeta),
    Message(MessageRecord),
    Tool(ToolRecord),
    Summary(SummaryRecord),
    Background(BackgroundRecord),
    /// 一个文件系统检查点（`docs/state/checkpoint.md`）—— 不是 [`HistoryItem`]，
    /// 但记录在同一文件中，以便 resume 能重置代码。由 [`parse_checkpoints`]
    /// 解析，被 [`parse_session`] 跳过。旧构建会跳过未知记录类型
    /// （向前兼容约定）。
    Checkpoint(CheckpointRecord),
    /// 一个 `/compact` 标记（`docs/architecture/compact.md`）—— 持久化，使 `/resume`
    /// 后仍保持压缩。旧构建会跳过未知记录类型（并看到完整的未压缩上下文
    /// —— 即优雅降级）。
    Compaction(CompactionRecord),
    /// 一个已解析的 subagent 组（`docs/agents/agent-tool.md`）。旧构建会跳过
    /// 未知记录类型（向前兼容约定）。
    AgentGroup(AgentGroupRecord),
    /// 后台 agent 的完成通知（`docs/agents/agent-tool.md`）。
    AgentNotice(AgentNoticeRecord),
    /// 一个已结束的思考阶段（`docs/ui/thinking-stream.md`）—— 持久化，使
    /// `/resume` 能恢复 `Thought for …` 单元格及其思维链。旧构建会跳过未知
    /// 记录类型（向前兼容约定）。
    Reasoning(ReasoningRecord),
    /// 一个已解析的 task 工具调用（`docs/tools/task-tools.md`）—— 持久化，使
    /// `/resume` 能从最后一条记录的快照恢复清单。旧构建会跳过未知
    /// 记录类型（向前兼容约定）。
    TaskCall(TaskToolRecord),
    /// Hook 注入的对话文本（`docs/tools/hooks.md`）—— 持久化，使
    /// `/resume` 派生出的上下文仍携带模型在回合中途读到的内容，以及
    /// 旁边的 hooks 单元格。旧构建会跳过未知记录类型（向前兼容约定），
    /// 而早于该单元格的构建会读取文本并忽略报告。
    HookNote(HookNoteRecord),
    /// 一条**没有文本**的 hook 记录 —— 没有向模型提供任何内容的 hooks 的
    /// 单元格（`docs/tools/hooks.md` *The hook-run cell*）。它有自己的记录
    /// 类型，这样早于该单元格的构建会跳过它，而不是把空消息当作它认识的
    /// `hook_note` 重放。
    HookReport(HookNoteRecord),
    /// 会话自身的模型选择（`docs/state/session-model.md`）—— 不是
    /// [`HistoryItem`]，但记录在同一文件中，使 resume 能以其运行时的模型
    /// 恢复对话。载荷是 `config.json` 条目自身的形状。由 [`parse_model`]
    /// 解析（最新者胜出），被 [`parse_session`] 跳过。旧构建会跳过未知
    /// 记录类型（向前兼容约定）。
    Model(ModelSelection),
    /// 一次模型请求的用量，按 provider 报告的原样
    /// （`docs/state/rollout-records.md`）—— 的 `token_usage_record`，
    /// 写在请求完成之处。不是 [`HistoryItem`]：由 [`parse_usage`] 回读，
    /// 被 [`parse_session`] 跳过，并被早于它的构建作为未知记录类型跳过。
    Usage(UsageRecord),
    /// 会话自动生成的简短主题标题（旁路记录，最新者胜出，被 [`parse_session`] 跳过）。
    Title(TitleRecord),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TitleRecord {
    title: String,
}

/// 一次模型请求的用量，按 rollout 保存的原样
/// （`docs/state/rollout-records.md`）：provider 为该请求给出的计数 ——
/// [`TokenUsage`] 的计数，`input` 包含每次缓存读取和缓存写入，
/// `output` 为推理内容 —— 以及它在对话中完成的位置。
///
/// [`TokenUsage`]: crate::stream::TokenUsage
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestUsage {
    /// 请求完成时已记录了多少个历史条目：它的行就紧跟在它们之后。
    /// 从不写入 —— 文件自身的顺序就记录了它，[`parse_usage`] 从中回读。
    pub after: usize,
    /// provider 的计数。
    pub usage: crate::stream::TokenUsage,
    /// 该请求所属的 subagent，由其 `agent_group` 条目携带的 id 标识 ——
    /// 对话自身的请求为 `None`。
    pub agent: Option<String>,
    /// 一次 `/compact`（或自动压缩）摘要请求：像其他请求一样计费，
    /// 但不属于任何回合的 `summary`。
    pub compact: bool,
}

/// 磁盘上的一条 [`RequestUsage`]：每个计数总是写出（读取器无需默认值），
/// 回读时使用 `serde(default)`。
#[derive(Serialize, Deserialize)]
struct UsageRecord {
    #[serde(default)]
    input: u64,
    #[serde(default)]
    output: u64,
    #[serde(default)]
    cached: u64,
    #[serde(default)]
    cache_write: u64,
    #[serde(default)]
    reasoning: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    /// 仅在压缩请求时写出，使其他每一行都保持其形状。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    compact: bool,
}

impl From<&RequestUsage> for UsageRecord {
    fn from(record: &RequestUsage) -> Self {
        Self {
            input: record.usage.input,
            output: record.usage.output,
            cached: record.usage.cached,
            cache_write: record.usage.cache_write,
            reasoning: record.usage.reasoning,
            agent: record.agent.clone(),
            compact: record.compact,
        }
    }
}

impl UsageRecord {
    /// 回读的记录，放置在其前面的 `after` 个条目之后。
    fn into_request(self, after: usize) -> RequestUsage {
        RequestUsage {
            after,
            usage: crate::stream::TokenUsage {
                input: self.input,
                output: self.output,
                cached: self.cached,
                cache_write: self.cache_write,
                reasoning: self.reasoning,
            },
            agent: self.agent,
            compact: self.compact,
        }
    }
}

/// 磁盘上的一条 [`zeroth_model::types::HookNote`]：转录标题、逐字的
/// wire 文本和 hooks 单元格（`docs/tools/hooks.md`）。
#[derive(Serialize, Deserialize)]
struct HookNoteRecord {
    label: String,
    #[serde(default)]
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    report: Option<HookReportRecord>,
    #[serde(default)]
    timestamp: String,
}

/// 磁盘上的一条 [`zeroth_model::hooks::HookReport`] —— 每一行当时的措辞，
/// 与单元格所显示的一致，使 `/resume` 绘制的是记录而非今天的措辞。
#[derive(Serialize, Deserialize)]
struct HookReportRecord {
    event: String,
    #[serde(default)]
    hooks: Vec<RanHookRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
}

/// 磁盘上的一条 [`zeroth_model::hooks::RanHook`]。
#[derive(Serialize, Deserialize)]
struct RanHookRecord {
    command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    config: Option<String>,
    #[serde(default)]
    millis: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    said: Vec<HookSaidRecord>,
}

/// 磁盘上的一条 [`zeroth_model::hooks::HookSaid`]：其种类与行。
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum HookSaidRecord {
    Stopped { row: String },
    Feedback { row: String },
    Context { row: String, text: String },
    Message { row: String },
    Error { row: String },
}

impl From<&zeroth_model::hooks::HookReport> for HookReportRecord {
    fn from(report: &zeroth_model::hooks::HookReport) -> Self {
        use zeroth_model::hooks::HookSaid;
        Self {
            event: report.event.clone(),
            hooks: report
                .hooks
                .iter()
                .map(|hook| RanHookRecord {
                    command: hook.command.clone(),
                    config: hook.config.clone(),
                    millis: hook.millis,
                    said: hook
                        .said
                        .iter()
                        .map(|said| match said {
                            HookSaid::Stopped(row) => HookSaidRecord::Stopped { row: row.clone() },
                            HookSaid::Feedback(row) => {
                                HookSaidRecord::Feedback { row: row.clone() }
                            }
                            HookSaid::Context { row, text } => HookSaidRecord::Context {
                                row: row.clone(),
                                text: text.clone(),
                            },
                            HookSaid::Message(row) => HookSaidRecord::Message { row: row.clone() },
                            HookSaid::Error(row) => HookSaidRecord::Error { row: row.clone() },
                        })
                        .collect(),
                })
                .collect(),
            warnings: report.warnings.clone(),
        }
    }
}

impl From<HookReportRecord> for zeroth_model::hooks::HookReport {
    fn from(record: HookReportRecord) -> Self {
        use zeroth_model::hooks::{HookSaid, RanHook};
        Self {
            event: record.event,
            hooks: record
                .hooks
                .into_iter()
                .map(|hook| RanHook {
                    command: hook.command,
                    config: hook.config,
                    millis: hook.millis,
                    said: hook
                        .said
                        .into_iter()
                        .map(|said| match said {
                            HookSaidRecord::Stopped { row } => HookSaid::Stopped(row),
                            HookSaidRecord::Feedback { row } => HookSaid::Feedback(row),
                            HookSaidRecord::Context { row, text } => {
                                HookSaid::Context { row, text }
                            }
                            HookSaidRecord::Message { row } => HookSaid::Message(row),
                            HookSaidRecord::Error { row } => HookSaid::Error(row),
                        })
                        .collect(),
                })
                .collect(),
            warnings: record.warnings,
        }
    }
}

/// 磁盘上的一条 [`TaskCallRecord`]（`docs/tools/task-tools.md`）：调用的文本
/// 加上**调用后的快照** —— 每个任务以及 id 高水位标记 —— `/resume`
/// 据此重建实时列表。
///
/// [`TaskCallRecord`]: zeroth_model::tasks::TaskCallRecord
#[derive(Serialize, Deserialize)]
struct TaskToolRecord {
    name: String,
    args: String,
    /// 发起调用时所用的原始 JSON 参数 —— 不存在时省略，使字段出现之前
    /// 写下的 rollout 仍可解析（并重放为 `{}`，与当时完全一致）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    arguments: String,
    ok: bool,
    output: String,
    timestamp: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tasks: Vec<TaskEntryRecord>,
    #[serde(default, skip_serializing_if = "is_zero")]
    next_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<usize>,
}

/// 磁盘上快照中的一个任务。`status` 是 wire 名称
/// （`pending`/`in_progress`/`completed`）；未知状态解析为 `pending`
/// （保守的未完成状态）。
#[derive(Serialize, Deserialize)]
struct TaskEntryRecord {
    id: u64,
    subject: String,
    #[serde(default)]
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_form: Option<String>,
    status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocked_by: Vec<u64>,
}

/// 磁盘上的一条 [`Reasoning`]（`docs/ui/thinking-stream.md`）。`tokens` 是
/// 单元格最终确定的数值 —— 其 usage 帧到达时为 provider 的 `reasoning_tokens`，
/// 否则为 token 估算值 —— 并通过 `serde(default)` 默认为 0（未知），
/// 从而隐藏单元格的这一子句。
///
/// [`Reasoning`]: zeroth_model::types::Reasoning
#[derive(Serialize, Deserialize)]
struct ReasoningRecord {
    text: String,
    timestamp: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    secs: u64,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    tokens: usize,
}

/// 磁盘上的一个 [`AgentGroup`]（`docs/agents/agent-tool.md`）。
///
/// [`AgentGroup`]: zeroth_model::types::AgentGroup
#[derive(Serialize, Deserialize)]
struct AgentGroupRecord {
    background: bool,
    agents: Vec<AgentEntryRecord>,
    timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch: Option<u64>,
}

/// 磁盘上的一个 [`AgentGroupEntry`]。`status` 是小写状态名；未知状态
/// 解析为 `interrupted`（保守的红色）。
///
/// [`AgentGroupEntry`]: zeroth_model::types::AgentGroupEntry
#[derive(Serialize, Deserialize)]
struct AgentEntryRecord {
    id: String,
    description: String,
    agent_type: String,
    prompt: String,
    status: String,
    tool_uses: usize,
    tokens: u64,
    secs: u64,
    result: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tool_headers: Vec<String>,
    output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    arguments: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<usize>,
}

/// 磁盘上的一条 [`AgentNotice`]（`docs/agents/agent-tool.md`）。
///
/// [`AgentNotice`]: zeroth_model::types::AgentNotice
#[derive(Serialize, Deserialize)]
struct AgentNoticeRecord {
    id: String,
    description: String,
    status: String,
    secs: u64,
    result: String,
    timestamp: String,
    /// 用户直接发给该 agent 的消息 —— 在一条未列出任何消息的记录中缺席，
    /// 也在此字段之前的每个 rollout 中缺席。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    user_messages: Vec<String>,
    /// 用户重新启动了该 agent，而不是它自行结束
    /// （`docs/agents/agent-tools.md`）—— 为 false 时省略，使完成记录的
    /// 形状保持不变（background 记录的 `waiting` 规则）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    resumed: bool,
}

/// agent 状态在磁盘上的小写名称。
const fn agent_status_name(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Pending => "pending",
        AgentStatus::Running => "running",
        AgentStatus::Done => "done",
        AgentStatus::Failed => "failed",
        AgentStatus::Interrupted => "interrupted",
    }
}

/// 记录的名称映射回来的 agent 状态。未知名称 —— 以及运行中途被截断的
/// rollout 的瞬态 `pending`/`running`（被 resume 的会话的 agent 已不存在）
/// —— 回读为 `interrupted`，即保守的“从未完成”红色。
fn agent_status_from(name: &str) -> AgentStatus {
    match name {
        "done" => AgentStatus::Done,
        "failed" => AgentStatus::Failed,
        _ => AgentStatus::Interrupted,
    }
}

/// 磁盘上的一个 [`Compaction`] 标记（`docs/architecture/compact.md`）：上下文
/// 派生所桥接的、由模型撰写的交接摘要，加上计量器的前/后 token 计数和自动
/// 标记 —— 使用 `serde(default)`（并在默认值时不出现在 wire 上），使早于
/// 计量器的文件仍可解析，未更改的行保持其形状。
///
/// [`Compaction`]: zeroth_model::types::Compaction
#[derive(Serialize, Deserialize)]
struct CompactionRecord {
    summary: String,
    timestamp: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    before: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    after: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto: bool,
    /// 摘要回合的运行时长（单元格的 ` · 36s` 子句）——
    /// 像计量器计数一样使用 `serde(default)`，0 表示未知。
    #[serde(default, skip_serializing_if = "is_zero")]
    secs: u64,
}

/// 用于计量器计数 0 表示未知默认值的 `skip_serializing_if` 辅助函数。
#[allow(clippy::trivially_copy_pass_by_ref)] // the signature serde requires
const fn is_zero(count: &u64) -> bool {
    *count == 0
}

/// 用于 `usize` 计数（一次思考的 token）的 [`is_zero`]。
#[allow(clippy::trivially_copy_pass_by_ref)] // the signature serde requires
const fn is_zero_usize(count: &usize) -> bool {
    *count == 0
}

/// 磁盘上的一条 [`Message`]。`role` 是小写角色名；未知角色（未来的变体）
/// 在解析时跳过该行，而不是使整个文件失败。
#[derive(Serialize, Deserialize)]
struct MessageRecord {
    role: String,
    text: String,
    /// 条目携带的显示时间戳（`hh:mm AM/PM`，可能为空）——
    /// 逐字往返；见 `docs/ui/timestamps.md`。
    timestamp: String,
    /// 用户消息携带的 Ctrl+V 附件路径（`docs/architecture/context.md`）。
    /// 为空时省略，使无图片的行保持图片功能之前的形状，字段出现之前写下的
    /// 文件仍可解析。以普通字符串存储（写入时有损转换）：序列化非 UTF8 的
    /// `PathBuf` 会造成 serde_json *错误*，这会破坏 [`line`] 的不可失败性并
    /// 使记录器 panic —— 而损坏的路径只会在之后打开失败，并表现为后端的
    /// `[image unavailable]` 提示。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<String>,
}

/// 磁盘上一个已完成的 [`ToolCall`]。历史中只存在已完成状态，因此状态
/// 塌缩为 `ok: bool` —— 另外还有 `backgrounded`，用于因转入后台而
/// 结束的调用（[`ToolStatus::Backgrounded`]）；为 false 时省略，使字段
/// 出现之前写下的文件保持其形状并仍可解析（`docs/tools/background.md`）。
#[derive(Serialize, Deserialize)]
struct ToolRecord {
    name: String,
    args: String,
    ok: bool,
    /// 调用的运行方式（[`crate::stream::ToolRun`]，`docs/state/rollout-records.md`）：
    /// 命令在调用期间退出时的退出状态、调用运行了多久，以及失败者为何失败。
    /// 各自在不存在时省略（`context_output` 规则），使没有任何度量值的调用
    /// 保持它一贯的行 —— 而字段出现之前的行回读时皆为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    /// [`crate::stream::ToolErrorKind::wire`] 的拼写；本构建不认识的
    /// 会回读为不存在，而不是使该行失败。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error_kind: Option<String>,
    output: String,
    timestamp: String,
    shell: bool,
    truncated: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    backgrounded: bool,
    /// 模型**逐字**的 JSON 参数（[`zeroth_model::tools::ToolCall::arguments`]）——
    /// 派生上下文在 assistant 的 `tool_calls` 条目上重放的内容，使被 resume
    /// 的会话中的 `write` 仍携带它写入的内容，而不仅仅是路径
    /// （`docs/architecture/context.md`）。不存在时省略（`context_output` 规则），
    /// 使字段出现之前写下的文件保持其形状并仍可解析 —— 此类记录回退到
    /// 按工具重建，这正是它一向使用的方式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    arguments: Option<String>,
    /// 权限被拒绝的调用的模型侧结果，当它不同于显示的 `output` 时
    /// （`docs/state/permissions.md`）—— 携带 Tab 修改后的指令。不存在时
    /// 省略，使字段出现之前写下的文件保持其形状并仍可解析。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context_output: Option<String>,
    /// auto 模式分类器的来源说明（`Allowed by auto mode
    /// classifier`，`docs/state/permissions.md`）—— 单元格末尾的暗色行。
    /// 不存在时省略（`context_output` 规则）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    /// 该调用被宣告所在的**并行批次**
    /// （[`zeroth_model::tools::ToolCall::batch`]）—— 它使被 resume 的会话中
    /// 一串 MCP 单元格塌缩为与重新加载前相同的单行
    /// `Called deepwiki 2 times`（`docs/tools/mcp.md`）。不存在时省略
    /// （`context_output` 规则），使单独的调用和所有旧文件保持其形状。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<usize>,
}

/// 磁盘上的一条 [`BackgroundNotice`] —— 后台 shell 的完成通知
/// （`docs/tools/background.md`）。旧构建会跳过未知记录类型
/// （向前兼容约定）。
///
/// [`BackgroundNotice`]: zeroth_model::types::BackgroundNotice
#[derive(Serialize, Deserialize)]
struct BackgroundRecord {
    description: String,
    id: String,
    code: Option<i32>,
    killed: bool,
    output_tail: String,
    /// 启动该 shell 的 subagent 的类型标签（当由 subagent 启动时）
    /// （`docs/agents/agent-tool.md`）—— 不存在时省略，使旧 rollout
    /// 保持其形状并仍可解析。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    /// 会话停下来请求输入而非结束
    /// （`docs/tools/bash-tools.md`）—— 为 false 时省略，使完成记录的
    /// 形状保持不变。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    waiting: bool,
    timestamp: String,
}

/// 磁盘上的一个 [`Checkpoint`]（`docs/state/checkpoint.md`）：隔离存储的提交
/// SHA，以及它捕获代码状态时的历史长度。
#[derive(Serialize, Deserialize)]
struct CheckpointRecord {
    commit: String,
    after: usize,
}

/// 磁盘上的一条 [`TurnSummary`]。`verb` 在加载时映射回其静态字符串 —— 一个
/// [`STATUS_VERBS`] 过去式或一个 [`LEGACY_DONE_VERBS`] 条目，对本构建不认识的
/// 动词则为 `Done` —— 因为 `TurnSummary::verb` 是 `&'static str`。真实用量
/// （`tokens`/`cached`，`docs/providers/prompt-caching.md`）会被持久化 —— 这是
/// 回合的事实，不同于瞬态的 `shells` 计数 —— 并使用 `serde(default)`，使
/// 字段出现之前记录的 rollout 仍可解析。
#[derive(Serialize, Deserialize)]
struct SummaryRecord {
    verb: String,
    secs: u64,
    timestamp: String,
    #[serde(default)]
    tokens: usize,
    /// 被中断回合的估算份额（`docs/input/interrupt.md`）—— 为零时省略，
    /// 使每个已完成回合的行保持它一贯的样子。
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    estimated: usize,
    #[serde(default)]
    cached: usize,
    #[serde(default)]
    cache_write: usize,
}

/// 为 `item` 序列化一行 JSONL，时间戳为 `stamp`。序列化这些记录类型不会
/// 失败（字符串、布尔、整数 —— 没有可失败的实现，没有非字符串的 map 键），
/// 因此使用 `expect`。
fn line(stamp: &str, item: ItemRecord) -> String {
    serde_json::to_string(&LineRecord {
        timestamp: stamp.to_string(),
        item,
    })
    .expect("session record types serialize infallibly")
}

/// `role` 在磁盘上的小写名称。
const fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Error => "error",
        Role::System => "system",
        Role::Shell => "shell",
    }
}

/// 记录的名称映射回来的角色；本构建不认识的名称返回 `None`
/// （该行被跳过 —— 向前兼容）。
fn role_from(name: &str) -> Option<Role> {
    match name {
        "user" => Some(Role::User),
        "assistant" => Some(Role::Assistant),
        "error" => Some(Role::Error),
        "system" => Some(Role::System),
        "shell" => Some(Role::Shell),
        _ => None,
    }
}

/// 旧构建记录的摘要动词，当时摘要从其自有的列表而非该行所用动词的
/// 过去式中取动词（`docs/ui/status-indicator.md`）—— 仍按值映射回来，
/// 使被 resume 的旧对话中 `Finished for 12s` 的显示与记录时完全一致。
/// 首个 `Done` 同时兼作本构建完全不认识的动词的兜底。
const LEGACY_DONE_VERBS: &[&str] = &["Done", "Finished", "Completed", "Wrapped up", "Ready"];

/// 匹配记录摘要动词的静态字符串 —— 一个 [`STATUS_VERBS`] 过去式或一个
/// [`LEGACY_DONE_VERBS`] 条目 —— 或对本构建不认识的动词返回 `Done`：
/// [`TurnSummary::verb`] 是 `&'static str`。
fn done_verb(name: &str) -> &'static str {
    STATUS_VERBS
        .iter()
        .map(|verb| verb.done)
        .chain(LEGACY_DONE_VERBS.iter().copied())
        .find(|verb| *verb == name)
        .unwrap_or(LEGACY_DONE_VERBS[0])
}

/// 序列化 `session_meta` 行（新 rollout 文件的第一行）。
/// `stamp` 是写入时的时间戳，像 meta 自身的会话开始时间戳一样由边界层提供。
#[must_use]
pub fn meta_line(meta: &SessionMeta, stamp: &str) -> String {
    line(stamp, ItemRecord::SessionMeta(meta.clone()))
}

/// 把会话的模型选择序列化为一条 rollout 行
/// （`docs/state/session-model.md`）—— 紧跟在 meta 行之后写入，并在每次
/// 选择变化时再次写入，使文件中最新的一条就是该对话运行的模型。
/// `stamp` 是写入时的时间戳。
#[must_use]
pub fn model_line(selection: &ModelSelection, stamp: &str) -> String {
    line(stamp, ItemRecord::Model(selection.clone()))
}

/// rollout 对话所运行的模型：其**最新**的 `model` 行
/// （`docs/state/session-model.md`）—— `/model` 选择、Ctrl+T 循环或探测的
/// 回答只会追加记录而不会重写文件，因此从末尾向前遍历，并在解析到的
/// 第一条处停止。格式错误的行和其他记录类型会被跳过，如同
/// [`parse_checkpoints`]；文件中没有记录时返回 `None`（运行在 dummy 上的
/// 会话，或由记录存在之前的构建写下的文件），此时 resume 保持该会话
/// 原有的模型。
#[must_use]
pub fn parse_model(text: &str) -> Option<ModelSelection> {
    text.lines().rev().find_map(|line| {
        match serde_json::from_str::<LineRecord>(line.trim()).ok()?.item {
            ItemRecord::Model(selection) => Some(selection),
            _ => None,
        }
    })
}

/// 把一个已完成的历史条目序列化为一条 rollout 行。`stamp` 是
/// 写入时的时间戳（UTC，由边界层提供）。
#[must_use]
pub fn item_line(item: &HistoryItem, stamp: &str) -> String {
    let record = match item {
        HistoryItem::Message(message) => ItemRecord::Message(MessageRecord {
            role: role_name(message.role).to_string(),
            text: message.text.clone(),
            timestamp: message.timestamp.clone(),
            images: message
                .images
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        }),
        // 只有已完成的工具会进入历史，因此状态塌缩为 ok/failed
        // （Running 状态 —— 在此不可能 —— 会记录为 failed），另加
        // backgrounded 标记（记录为 ok：一次移交出去的启动）。
        HistoryItem::Tool(tool) => ItemRecord::Tool(ToolRecord {
            name: tool.name.clone(),
            args: tool.args.clone(),
            ok: matches!(tool.status, ToolStatus::Ok | ToolStatus::Backgrounded),
            exit_code: tool.run.exit_code,
            duration_ms: tool.run.duration_ms,
            error_kind: tool.run.error_kind.map(|kind| kind.wire().to_string()),
            output: tool.output.clone(),
            timestamp: tool.timestamp.clone(),
            shell: tool.shell,
            truncated: tool.truncated,
            backgrounded: matches!(tool.status, ToolStatus::Backgrounded),
            context_output: tool.context_output.clone(),
            arguments: tool.arguments.clone(),
            approval_note: tool.approval_note.clone(),
            batch: tool.batch,
            call_id: tool.call_id.clone(),
            position: tool.position,
        }),
        HistoryItem::Summary(summary) => ItemRecord::Summary(SummaryRecord {
            verb: summary.verb.to_string(),
            secs: summary.secs,
            timestamp: summary.timestamp.clone(),
            tokens: summary.tokens,
            estimated: summary.estimated,
            cached: summary.cached,
            cache_write: summary.cache_write,
        }),
        HistoryItem::Background(notice) => ItemRecord::Background(BackgroundRecord {
            description: notice.description.clone(),
            id: notice.id.clone(),
            code: notice.code,
            killed: notice.killed,
            output_tail: notice.output_tail.clone(),
            origin: notice.origin.clone(),
            waiting: notice.waiting,
            timestamp: notice.timestamp.clone(),
        }),
        HistoryItem::HookNote(note) => {
            let record = HookNoteRecord {
                label: note.label.clone(),
                text: note.text.clone(),
                report: note.report.as_ref().map(HookReportRecord::from),
                timestamp: note.timestamp.clone(),
            };
            // 没有文本的单元格没有向模型提供任何内容：它使用自己的记录
            // 类型，早于该单元格的构建会跳过。
            if note.text.is_empty() && note.report.is_some() {
                ItemRecord::HookReport(record)
            } else {
                ItemRecord::HookNote(record)
            }
        }
        HistoryItem::Compaction(compaction) => ItemRecord::Compaction(CompactionRecord {
            summary: compaction.summary.clone(),
            timestamp: compaction.timestamp.clone(),
            before: compaction.before,
            after: compaction.after,
            auto: compaction.auto,
            secs: compaction.secs,
        }),
        // 记录器以只追加的方式镜像历史，因此后台条目的后续完成更新
        // （`App::settle_agent_completion`）绝不重写这一行 —— 之后记录的
        // AgentNotice 行携带结果，而被 resume 后仍为 `running` 的条目
        // 回读为 interrupted（agent 不会跨会话存活）。
        HistoryItem::AgentGroup(group) => ItemRecord::AgentGroup(AgentGroupRecord {
            background: group.background,
            agents: group
                .agents
                .iter()
                .map(|entry| AgentEntryRecord {
                    id: entry.id.clone(),
                    description: entry.description.clone(),
                    agent_type: entry.agent_type.clone(),
                    prompt: entry.prompt.clone(),
                    status: agent_status_name(entry.status).to_string(),
                    tool_uses: entry.tool_uses,
                    tokens: entry.tokens,
                    secs: entry.secs,
                    result: entry.result.clone(),
                    tool_headers: entry.tool_headers.clone(),
                    output: entry.output.clone(),
                    call_id: entry.call_id.clone(),
                    arguments: entry.arguments.clone(),
                    position: entry.position,
                })
                .collect(),
            timestamp: group.timestamp.clone(),
            batch: group.batch,
        }),
        HistoryItem::AgentNotice(notice) => ItemRecord::AgentNotice(AgentNoticeRecord {
            id: notice.id.clone(),
            description: notice.description.clone(),
            status: agent_status_name(notice.status).to_string(),
            secs: notice.secs,
            result: notice.result.clone(),
            timestamp: notice.timestamp.clone(),
            user_messages: notice.user_messages.clone(),
            resumed: notice.resumed,
        }),
        HistoryItem::Reasoning(reasoning) => ItemRecord::Reasoning(ReasoningRecord {
            text: reasoning.text.clone(),
            timestamp: reasoning.timestamp.clone(),
            secs: reasoning.secs,
            tokens: reasoning.tokens,
        }),
        HistoryItem::TaskCall(record) => ItemRecord::TaskCall(TaskToolRecord {
            name: record.name.clone(),
            args: record.args.clone(),
            arguments: record.arguments.clone(),
            ok: record.ok,
            output: record.output.clone(),
            timestamp: record.timestamp.clone(),
            tasks: record
                .tasks
                .tasks()
                .iter()
                .map(|task| TaskEntryRecord {
                    id: task.id,
                    subject: task.subject.clone(),
                    description: task.description.clone(),
                    active_form: task.active_form.clone(),
                    status: task.status.wire().to_string(),
                    blocked_by: task.blocked_by.clone(),
                })
                .collect(),
            next_id: record.tasks.high_water(),
            call_id: record.call_id.clone(),
            batch: record.batch,
            position: record.position,
        }),
    };
    line(stamp, record)
}

/// 把一个文件系统检查点序列化为一条 rollout 行（`docs/state/checkpoint.md`）。
/// 与条目行交错写在同一文件中；由 [`parse_checkpoints`] 提取，
/// 被 [`parse_session`] 忽略。
#[must_use]
pub fn checkpoint_line(checkpoint: &Checkpoint, stamp: &str) -> String {
    line(
        stamp,
        ItemRecord::Checkpoint(CheckpointRecord {
            commit: checkpoint.commit.clone(),
            after: checkpoint.after,
        }),
    )
}

/// 把一次模型请求的用量序列化为一条 rollout 行
/// （`docs/state/rollout-records.md`）。`stamp` 是写入时的时间戳。
#[must_use]
pub fn usage_line(record: &RequestUsage, stamp: &str) -> String {
    line(stamp, ItemRecord::Usage(UsageRecord::from(record)))
}

/// 返回 `items` 的 rollout 行 —— 从索引 `first` 起的历史 —— 并把每个请求的
/// `usage` 行放在请求完成的位置：紧挨在它之后记录的第一个条目之前
/// （[`RequestUsage::after`]），若其后尚未记录任何内容则放在末尾
/// （`docs/state/rollout-records.md`）。每行都以换行结尾。这是记录器两条
/// 路径共用的唯一写入者：追加（自上次写入以来的新条目和用量）与
/// 重写（从 `first` 为 0 起的全部内容），因此重写会把每条 usage 行
/// 重新放到与追加时完全相同的位置。`usage` 按请求完成的顺序排列，
/// 这也是其位置的顺序。
#[must_use]
pub fn history_lines(
    items: &[HistoryItem],
    first: usize,
    usage: &[RequestUsage],
    stamp: &str,
) -> String {
    let mut text = String::new();
    let mut usage = usage.iter().peekable();
    for (offset, item) in items.iter().enumerate() {
        while let Some(record) = usage.next_if(|record| record.after <= first + offset) {
            text.push_str(&usage_line(record, stamp));
            text.push('\n');
        }
        text.push_str(&item_line(item, stamp));
        text.push('\n');
    }
    for record in usage {
        text.push_str(&usage_line(record, stamp));
        text.push('\n');
    }
    text
}

/// 重写到 `len` 个历史条目时保留的用量
/// （`docs/state/rollout-records.md`）：保留每个位置尚存的请求，原样保留。
/// 越过切割点后，对话自身的请求随其产生的回合一起消失，正如那些回合自身的
/// 行一样；而 subagent 的请求则留下 —— 无论其周围对话如何变化，它的请求
/// 都已计费，而一次重试的撤回或一次撤销的提交可能会切掉后台 agent 请求
/// 完成的位置 —— 移至末尾，即 `len`。
pub fn retain_usage(usage: &mut Vec<RequestUsage>, len: usize) {
    usage.retain_mut(|record| {
        if record.after <= len {
            return true;
        }
        record.after = len;
        record.agent.is_some()
    });
}

/// 按文件顺序提取 rollout 文件中记录的 [`Checkpoint`] —— 这是 `/resume` 与
/// [`parse_session`] 的转录并行读取的代码重置旁路。格式错误的行和非
/// checkpoint 行会被跳过；空 vec 表示该会话没有记录任何检查点（较旧的
/// rollout，或禁用了该功能的运行），此时 resume 不改动代码。
#[must_use]
pub fn parse_checkpoints(text: &str) -> Vec<Checkpoint> {
    text.lines()
        .filter_map(|line| serde_json::from_str::<LineRecord>(line.trim()).ok())
        .filter_map(|record| match record.item {
            ItemRecord::Checkpoint(cp) => Some(Checkpoint {
                after: cp.after,
                commit: cp.commit,
            }),
            _ => None,
        })
        .collect()
}

/// 单遍流式解析 rollout 文件产出的完整会话状态。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSession {
    pub meta: SessionMeta,
    pub items: Vec<HistoryItem>,
    pub checkpoints: Vec<Checkpoint>,
    pub model: Option<ModelSelection>,
    pub usage: Vec<RequestUsage>,
    pub has_title: bool,
    pub torn: bool,
}

/// 从带缓冲读取器**单遍流式**解析整份 rollout：避免先把整文件读入大 `String`，
/// 也避免 `parse_session` / `parse_checkpoints` / `parse_model` / `parse_usage`
/// 四次重复反序列化与构建两份 `Vec<HistoryItem>`。
pub fn parse_session_reader<R: std::io::BufRead>(
    mut reader: R,
) -> std::io::Result<Option<ParsedSession>> {
    let mut meta: Option<SessionMeta> = None;
    let mut items = Vec::new();
    let mut checkpoints = Vec::new();
    let mut model: Option<ModelSelection> = None;
    let mut usage = Vec::new();
    let mut has_title = false;
    let mut line = String::new();
    let mut has_bytes = false;
    let mut ended_with_newline = true;
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        has_bytes = true;
        ended_with_newline = line.ends_with('\n');
        match parse_line(&line) {
            Some(ItemRecord::SessionMeta(parsed)) => {
                meta.get_or_insert(parsed);
            }
            Some(ItemRecord::Checkpoint(cp)) => checkpoints.push(Checkpoint {
                after: cp.after,
                commit: cp.commit,
            }),
            Some(ItemRecord::Model(selection)) => {
                model = Some(selection);
            }
            Some(ItemRecord::Title(_)) => has_title = true,
            Some(ItemRecord::Usage(record)) => usage.push(record.into_request(items.len())),
            Some(record) => push_history_item(&mut items, record),
            None => {}
        }
    }
    let torn = has_bytes && !ended_with_newline;
    Ok(meta.map(|meta| ParsedSession {
        meta,
        items,
        checkpoints,
        model,
        usage,
        has_title,
        torn,
    }))
}

/// 打开并单遍流式解析指定路径的 rollout 文件。
pub fn parse_session_file(path: &std::path::Path) -> std::io::Result<Option<ParsedSession>> {
    let file = std::fs::File::open(path)?;
    parse_session_reader(std::io::BufReader::new(file))
}

/// 按文件顺序把 rollout 文件的文本解析回其 meta + 历史条目。格式错误的
/// 行、未知记录类型和未知角色会被**跳过**；
/// 当不存在有效的 `session_meta` 行时返回 `None`（空文件或外来文件）。
/// 无论条目位于 meta 行之前还是之后都会被收集 —— 实践中 meta 是
/// 第 1 行，但读取器并不强求。
#[must_use]
pub fn parse_session(text: &str) -> Option<(SessionMeta, Vec<HistoryItem>)> {
    let mut meta: Option<SessionMeta> = None;
    let mut items = Vec::new();
    for line in text.lines() {
        match parse_line(line) {
            // 第一个 meta 胜出。
            Some(ItemRecord::SessionMeta(parsed)) => {
                meta.get_or_insert(parsed);
            }
            Some(record) => push_history_item(&mut items, record),
            None => {} // 格式错误或未知类型的行：跳过，不失败
        }
    }
    meta.map(|meta| (meta, items))
}

/// rollout 记录的每次模型请求的用量，按文件顺序，每个都放在文件中位于
/// 其之前的历史条目之后（`docs/state/rollout-records.md`）—— resume 将其
/// 交给记录器，使之后的重写把每条 `usage` 行保留在原处。位置计数与
/// [`parse_session`] 产出的条目完全一致，使用相同的转换：格式错误的
/// 行、未知记录类型、本构建不认识的角色的消息以及每种旁路都不移动位置。
/// 没有 usage 行的文件返回空（运行在 dummy 上记录的，或由它们之前的
/// 构建写下的）。
#[must_use]
pub fn parse_usage(text: &str) -> Vec<RequestUsage> {
    let mut items = Vec::new();
    let mut usage = Vec::new();
    for line in text.lines() {
        match parse_line(line) {
            Some(ItemRecord::Usage(record)) => usage.push(record.into_request(items.len())),
            Some(record) => push_history_item(&mut items, record),
            None => {}
        }
    }
    usage
}

/// 一条 rollout 行的记录，对空行、格式错误或未知类型的行返回 `None`
/// —— 每个读取器都会跳过这些行。
fn parse_line(line: &str) -> Option<ItemRecord> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    serde_json::from_str::<LineRecord>(line)
        .ok()
        .map(|record| record.item)
}

/// 把 `record` 对应的历史条目压入 `items` —— 对不构成条目的记录什么也
/// 不做：meta、旁路、本构建不认识角色的消息。这是 [`parse_session`] 和
/// [`parse_usage`] 共用的唯一转换，因此 usage 行的位置计数绝不会与它所
/// 处的历史不同。
fn push_history_item(items: &mut Vec<HistoryItem>, record: ItemRecord) {
    match record {
        ItemRecord::Message(message) => {
            if let Some(role) = role_from(&message.role) {
                items.push(HistoryItem::Message(Message {
                    role,
                    text: message.text,
                    timestamp: message.timestamp,
                    images: message.images.into_iter().map(PathBuf::from).collect(),
                }));
            }
        }
        ItemRecord::Tool(tool) => items.push(HistoryItem::Tool(ToolCall {
            name: tool.name,
            args: tool.args,
            status: if tool.backgrounded {
                ToolStatus::Backgrounded
            } else if tool.ok {
                ToolStatus::Ok
            } else {
                ToolStatus::Failed
            },
            output: tool.output,
            timestamp: tool.timestamp,
            shell: tool.shell,
            truncated: tool.truncated,
            context_output: tool.context_output,
            arguments: tool.arguments,
            approval_note: tool.approval_note,
            batch: tool.batch,
            call_id: tool.call_id,
            position: tool.position,
            run: crate::stream::ToolRun {
                exit_code: tool.exit_code,
                duration_ms: tool.duration_ms,
                error_kind: tool
                    .error_kind
                    .as_deref()
                    .and_then(crate::stream::ToolErrorKind::from_wire),
            },
        })),
        ItemRecord::Summary(summary) => items.push(HistoryItem::Summary(TurnSummary {
            verb: done_verb(&summary.verb),
            secs: summary.secs,
            timestamp: summary.timestamp,
            // 不持久化：被 resume 的会话的 shell 已不存在，因此后缀
            // 不得声称它们仍在运行（docs/tools/background.md）。
            shells: 0,
            tokens: summary.tokens,
            estimated: summary.estimated,
            cached: summary.cached,
            cache_write: summary.cache_write,
        })),
        ItemRecord::Background(notice) => {
            items.push(HistoryItem::Background(
                zeroth_model::types::BackgroundNotice {
                    description: notice.description,
                    id: notice.id,
                    code: notice.code,
                    killed: notice.killed,
                    output_tail: notice.output_tail,
                    origin: notice.origin,
                    waiting: notice.waiting,
                    timestamp: notice.timestamp,
                },
            ));
        }
        ItemRecord::AgentGroup(group) => {
            items.push(HistoryItem::AgentGroup(AgentGroup {
                background: group.background,
                agents: group
                    .agents
                    .into_iter()
                    .map(|entry| AgentGroupEntry {
                        id: entry.id,
                        description: entry.description,
                        agent_type: entry.agent_type,
                        prompt: entry.prompt,
                        status: agent_status_from(&entry.status),
                        tool_uses: entry.tool_uses,
                        tokens: entry.tokens,
                        secs: entry.secs,
                        result: entry.result,
                        tool_headers: entry.tool_headers,
                        output: entry.output,
                        call_id: entry.call_id,
                        arguments: entry.arguments,
                        position: entry.position,
                    })
                    .collect(),
                timestamp: group.timestamp,
                batch: group.batch,
            }));
        }
        ItemRecord::AgentNotice(notice) => {
            items.push(HistoryItem::AgentNotice(AgentNotice {
                id: notice.id,
                description: notice.description,
                status: agent_status_from(&notice.status),
                secs: notice.secs,
                result: notice.result,
                timestamp: notice.timestamp,
                user_messages: notice.user_messages,
                resumed: notice.resumed,
            }));
        }
        ItemRecord::HookNote(note) | ItemRecord::HookReport(note) => {
            items.push(HistoryItem::HookNote(zeroth_model::types::HookNote {
                label: note.label,
                text: note.text,
                report: note.report.map(zeroth_model::hooks::HookReport::from),
                timestamp: note.timestamp,
            }));
        }
        ItemRecord::Compaction(compaction) => {
            items.push(HistoryItem::Compaction(zeroth_model::types::Compaction {
                summary: compaction.summary,
                timestamp: compaction.timestamp,
                before: compaction.before,
                after: compaction.after,
                auto: compaction.auto,
                secs: compaction.secs,
            }));
        }
        ItemRecord::Reasoning(reasoning) => {
            items.push(HistoryItem::Reasoning(zeroth_model::types::Reasoning {
                text: reasoning.text,
                secs: reasoning.secs,
                tokens: reasoning.tokens,
                timestamp: reasoning.timestamp,
            }));
        }
        ItemRecord::TaskCall(record) => {
            let tasks: Vec<zeroth_state::tasks::Task> = record
                .tasks
                .into_iter()
                .map(|task| zeroth_state::tasks::Task {
                    id: task.id,
                    subject: task.subject,
                    description: task.description,
                    active_form: task.active_form,
                    // 未知状态名读作 pending —— 保守的未完成状态。
                    status: zeroth_state::tasks::TaskStatus::from_wire(&task.status)
                        .unwrap_or_default(),
                    blocked_by: task.blocked_by,
                })
                .collect();
            items.push(HistoryItem::TaskCall(zeroth_model::tasks::TaskCallRecord {
                name: record.name,
                args: record.args,
                arguments: record.arguments,
                output: record.output,
                ok: record.ok,
                timestamp: record.timestamp,
                tasks: zeroth_state::tasks::TaskStore::from_parts(tasks, record.next_id),
                call_id: record.call_id,
                batch: record.batch,
                position: record.position,
            }));
        }
        // 检查点位于同一文件中但不是转录条目 —— `parse_checkpoints` 为
        // 代码重置读取它们。此处跳过，使加载的历史与用户实际所说的内容
        // 一致。会话的模型记录也是同类旁路（`parse_model`，
        // docs/state/session-model.md），请求的用量也是如此
        // （`parse_usage`，docs/state/rollout-records.md）。meta 由调用方处理。
        ItemRecord::SessionMeta(_)
        | ItemRecord::Checkpoint(_)
        | ItemRecord::Model(_)
        | ItemRecord::Usage(_)
        | ItemRecord::Title(_) => {}
    }
}

/// 选择器预览：`items` 中第一条用户输入 —— 一条 [`Role::User`] 消息，或
/// 显示为 `! {command}` 的 [`Role::Shell`] 标题（我们的 `!` 单元格也是
/// 用户输入；见 `docs/state/resume.md` 的差异）—— 其中所有空白连续段都
/// 压平成单个空格，使多行消息保持为一行。仅含空白的消息（粘贴的空内容
/// 可能进入记录）会被跳过，而不是让预览变成空且不可搜索的字符串。会话
/// 没有非空白用户输入时返回 `None`（此类文件不会列出）。
#[must_use]
pub fn preview_of(items: &[HistoryItem]) -> Option<String> {
    items.iter().find_map(|item| {
        let HistoryItem::Message(message) = item else {
            return None;
        };
        let flat = message
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if flat.is_empty() {
            return None; // 空输入：继续寻找真正的消息
        }
        match message.role {
            Role::User => Some(flat),
            Role::Shell => Some(format!("! {flat}")),
            Role::Assistant | Role::Error | Role::System => None,
        }
    })
}

/// rollout 文件名的 `{id}` 段 —— [`rollout_rel_path`] 的
/// `rollout-YYYY-MM-DDThh-mm-ss-{id}.jsonl` 形状的逆运算，它使记录器的
/// 会话 id 变得*可寻址*：`--resume {id}` 通过将此段与参数匹配来找到文件
/// （`docs/cli/cli.md`）。对于不是 rollout 文件、或其时间戳不具备记录
/// 形状的名称返回 `None`（逐位置检查，因此一个杂散的
/// `rollout-notes.jsonl` 不会产生垃圾 id）；id 本身可能包含 `-`
/// （纳秒-pid 十六进制），因此解析是从左侧定宽进行，绝不从右侧切分。
#[must_use]
pub fn rollout_file_id(file_name: &str) -> Option<&str> {
    let rest = file_name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    // `YYYY-MM-DDThh-mm-ss` 恰好是 19 字节；连接用的 `-` 是第 19 字节。
    // `str::get` 也会拒绝非边界的切片，因此时间戳位置上的多字节垃圾
    // 会返回 `None` 而不是 panic。
    let stamp = rest.get(..19)?;
    let id = rest.get(20..)?;
    let stamp_ok = stamp.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 | 13 | 16 => b == b'-',
        10 => b == b'T',
        _ => b.is_ascii_digit(),
    });
    (stamp_ok && rest.as_bytes()[19] == b'-' && !id.is_empty()).then_some(id)
}

/// 从已解析的历史条目中提取消息总数与用于预览窗格的对话摘录（最多 4 条，每条最多 180 字符）。
#[must_use]
pub fn extract_summary_details(items: &[HistoryItem]) -> (usize, Vec<SessionSnippet>) {
    let mut messages = Vec::new();
    for item in items {
        let HistoryItem::Message(message) = item else {
            continue;
        };
        let is_user = match message.role {
            Role::User | Role::Shell => true,
            Role::Assistant => false,
            Role::Error | Role::System => continue,
        };
        let flat = message
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if flat.is_empty() {
            continue;
        }
        let text = if message.role == Role::Shell {
            format!("! {flat}")
        } else {
            flat
        };
        let clipped: String = text.chars().take(180).collect();
        let text = if text.chars().count() > 180 {
            format!("{clipped}…")
        } else {
            clipped
        };
        messages.push(SessionSnippet { is_user, text });
    }
    let count = messages.len();
    let snippet = if count <= 4 {
        messages
    } else {
        let mut head: Vec<SessionSnippet> = messages.drain(..2).collect();
        let tail_start = messages.len().saturating_sub(2);
        head.extend(messages.drain(tail_start..));
        head
    };
    (count, snippet)
}

/// 按项目匹配规则选出最近更新的会话 —— 用于 `--continue`（支持项目目录移动后的续接）。
#[must_use]
pub fn latest_for_project<'a>(
    sessions: &'a [SessionSummary],
    project_id: &str,
    project_name: &str,
    cwd: &str,
) -> Option<&'a Path> {
    sessions
        .iter()
        .filter(|session| session.matches_project(project_id, project_name, cwd))
        .min_by_key(|session| session.updated_secs)
        .map(|session| session.path.as_path())
}

/// `cwd` 中记录的最近更新的会话 —— `--continue` 的选择
/// （`docs/cli/cli.md`）：在记录的 cwd 逐字匹配的行中，取最小的
/// `updated_secs`（年龄是秒*之前*，在扫描时冻结）—— 即选择器的 `Cwd`
/// 过滤规则，两侧都采用记录器的 `Path::display` 格式化。此处没有记录
/// 任何会话时返回 `None`。
#[must_use]
pub fn latest_for_cwd<'a>(sessions: &'a [SessionSummary], cwd: &str) -> Option<&'a Path> {
    sessions
        .iter()
        .filter(|session| session.cwd == cwd)
        .min_by_key(|session| session.updated_secs)
        .map(|session| session.path.as_path())
}

/// rollout 文件相对于 sessions 根目录的路径：
/// `YYYY/MM/DD/rollout-YYYY-MM-DDThh-mm-ss-{id}.jsonl` —— 的布局，
/// 时间中用 `-` 代替 `:`，使文件名在文件系统上安全。`date`/`time` 来自
/// 边界层的时钟。
#[must_use]
pub fn rollout_rel_path(date: (i32, u32, u32), time: (u32, u32, u32), id: &str) -> PathBuf {
    let (year, month, day) = date;
    let (hour, minute, second) = time;
    PathBuf::from(format!("{year:04}"))
        .join(format!("{month:02}"))
        .join(format!("{day:02}"))
        .join(format!(
            "rollout-{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}-{id}.jsonl"
        ))
}

/// 序列化一条会话自动标题记录（JSONL 旁路行）。
#[must_use]
pub fn title_line(title: &str, stamp: &str) -> String {
    let record = LineRecord {
        timestamp: stamp.to_string(),
        item: ItemRecord::Title(TitleRecord {
            title: title.to_string(),
        }),
    };
    serde_json::to_string(&record).unwrap_or_default()
}

/// 从 rollout 文本中读取最新的会话标题（最新一条 `title` 记录胜出）。
#[must_use]
pub fn parse_title(text: &str) -> Option<String> {
    text.lines().rev().find_map(|line| {
        match serde_json::from_str::<LineRecord>(line.trim()).ok()?.item {
            ItemRecord::Title(record) => {
                let cleaned = clean_generated_title(&record.title);
                (!cleaned.is_empty()).then_some(cleaned)
            }
            _ => None,
        }
    })
}

/// 仅以追加方式向已有 rollout 文件末尾写入一条会话标题记录，避免重写整文件。
pub fn append_session_title(path: &Path, title: &str, stamp: &str) -> std::io::Result<()> {
    use std::io::Write;
    let cleaned = clean_generated_title(title);
    if cleaned.is_empty() {
        return Ok(());
    }
    let line = title_line(&cleaned, stamp);
    if line.is_empty() {
        return Ok(());
    }
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

/// 从历史条目中提取首轮的用户输入与助手回复（各自截取前 400 个字符用于生成标题）。
#[must_use]
pub fn first_turn_texts(items: &[HistoryItem]) -> Option<(String, String)> {
    let user = items.iter().find_map(|item| match item {
        HistoryItem::Message(m) if m.role == Role::User && !m.text.trim().is_empty() => {
            Some(clip_chars(m.text.trim(), 400))
        }
        HistoryItem::Message(m) if m.role == Role::Shell && !m.text.trim().is_empty() => {
            Some(clip_chars(&format!("! {}", m.text.trim()), 400))
        }
        _ => None,
    })?;
    let assistant = items
        .iter()
        .find_map(|item| match item {
            HistoryItem::Message(m) if m.role == Role::Assistant && !m.text.trim().is_empty() => {
                Some(clip_chars(m.text.trim(), 400))
            }
            _ => None,
        })
        .unwrap_or_default();
    Some((user, assistant))
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// 清洗模型返回的标题：去首尾引号、换行、Markdown 前缀，并压缩为单行主题。
#[must_use]
pub fn clean_generated_title(raw: &str) -> String {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let stripped = first_line
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’'))
        .trim_start_matches(|c: char| matches!(c, '#' | '-' | '*' | '>') || c.is_whitespace())
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`'))
        .trim();
    if stripped.is_empty() {
        String::new()
    } else {
        title_of(stripped)
    }
}

/// 使用当前模型配置在后台生成简短会话标题（不带工具、不写盘，纯推理返回）。
#[must_use]
pub fn summarize_session_title(
    cfg: &zeroth_providers::config::ModelConfig,
    user_text: &str,
    assistant_text: &str,
    cancel: &crate::stream::CancelToken,
) -> Option<String> {
    let user_clip = clip_chars(user_text.trim(), 400);
    if user_clip.is_empty() {
        return None;
    }
    let assistant_clip = clip_chars(assistant_text.trim(), 400);
    let prompt = if assistant_clip.is_empty() {
        format!("User: {user_clip}")
    } else {
        format!("User: {user_clip}\nAssistant: {assistant_clip}")
    };
    let messages = vec![
        zeroth_providers::wire::ChatMessage::system(
            "Summarize the conversation topic into a concise title (max 8 words, same language as the user, no quotes, no markdown). Output ONLY the title.",
        ),
        zeroth_providers::wire::ChatMessage::user(prompt),
    ];
    let client = zeroth_providers::openai::OpenAiClient::new(cfg.clone());
    let outcome = client.stream_chat(messages, cancel, |_| {}).ok()?;
    let cleaned = clean_generated_title(&outcome.text.response);
    (!cleaned.is_empty()).then_some(cleaned)
}

#[cfg(test)]
mod tests;
