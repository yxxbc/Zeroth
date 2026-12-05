//! hook 将结果返回给 agent 循环的判定类型。

use super::*;

/// agent 循环对 `PreToolUse` 判定的处理方式。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreToolVerdict {
    /// 拒绝这次调用，并标明是哪个 hook 做的。[`block_texts`] 会把它写两遍
    /// —— 给单元格的版本包含事件、hook，以及从用户主目录命名的 `hooks.json`；
    /// 给模型的版本相同，但用文件的绝对路径，并说明该做什么 —— 也就是
    /// [`crate::permission::Approval::Reject`] 的分工。
    pub blocked: Option<HookBlock>,
    /// 跳过这次调用的权限闸门（`permissionDecision: "allow"`）。
    pub pre_approved: bool,
    /// 即使已有常驻规则会允许，也仍交给用户确认
    /// （`permissionDecision: "ask"`）。
    pub force_ask: bool,
    /// 改写后的 `tool_input`，为 JSON 对象文本。
    pub updated_input: Option<String>,
    /// 追加到模型从这次调用读回的内容之后。
    pub context: Option<String>,
    /// 给用户的一行暗色 `⎿`，以及此事发生原因的记录。
    pub note: Option<String>,
}

/// agent 循环对 `PostToolUse` 判定的处理方式。调用已经
/// 执行完，因此没有可拒绝的 —— 只有可说的。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostToolVerdict {
    /// 追加到模型从这次调用读回的内容之后。
    pub context: Option<String>,
    /// 给用户的一行暗色 `⎿`，以及记录。
    pub note: Option<String>,
}

impl PostToolVerdict {
    /// 下游无事可做。
    #[must_use]
    pub fn is_quiet(&self) -> bool {
        self.context.is_none() && self.note.is_none()
    }
}

/// `UserPromptSubmit` hook 对提示词给出的说法（`docs/tools/hooks.md`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptVerdict {
    /// 拒绝该提示词：本轮永远不会到达模型，提交会回滚，原因就是那条红色提示。
    /// （`continue: false` 也会映射到这里 —— codex 的解读；该提示词永远不会被记录。）
    pub blocked: Option<String>,
    /// `additionalContext` 条目，按 handler 顺序 —— **即使被阻止也会注入**，
    /// 这是两个参考实现的规则。
    pub contexts: Vec<String>,
    /// hook 的单元格（`docs/tools/hooks.md` *The hook-run cell*）—— 当它们没有
    /// 说出任何可显示的内容时为 `None`。阻止归红色提示，永远不是这里的行。
    pub report: Option<HookReport>,
}

/// `Stop` / `SubagentStop` hook 作出的决定（`docs/tools/hooks.md`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StopVerdict {
    /// 继续，依据这条反馈 —— [`stop_feedback_texts`] 会生成下一条用户消息的文字。
    /// `None` 让本轮结束：没有阻止任何东西，或者某个 hook 回答了 `continue: false`，
    /// 后者优先于阻止。
    pub block: Option<HookBlock>,
    /// hook 的单元格 —— 当它们没有说出任何可显示的内容时为 `None`。
    pub report: Option<HookReport>,
}

/// 某个事件的 hook 把上下文交给模型后返回的内容
/// （`SessionStart`、`SubagentStart`、`PreCompact`）：上下文（按 handler 顺序）
/// 以及 hook 的单元格。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookContexts {
    pub contexts: Vec<String>,
    /// 当 hook 没有说出单元格会显示的内容时为 `None`。
    pub report: Option<HookReport>,
}

/// `PermissionRequest` hook 代替用户作出的决定（如果有的话）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookPermissionVerdict {
    /// 运行它；`note` 记录这是 hook —— 而非用户 —— 说的。
    Allow { note: String },
    /// 拒绝它，包含单元格文本和面向模型的文本。
    Deny { display: String, result: String },
}

/// `StopFailure` 的 `error` —— Claude Code 的错误类型，取自后端所报告的内容
/// （`docs/tools/hooks.md`）。它也是该事件的 matcher，因此 hook 可以只选择
/// `rate_limit`。本应用不再进一步归类的失败是 `unknown`，即参考实现自己的
/// 兜底值。
#[must_use]
pub fn stop_failure_kind(error: &zeroth_providers::wire::LlmError) -> &'static str {
    use zeroth_providers::wire::LlmError;
    match error {
        LlmError::Api { status, .. } => match status {
            429 => "rate_limit",
            529 => "overloaded",
            401 | 403 => "authentication_failed",
            402 => "billing_error",
            404 => "model_not_found",
            400..=499 => "invalid_request",
            _ => "server_error",
        },
        LlmError::Http(_) | LlmError::Unreachable { .. } => "server_error",
        LlmError::Decode(_) | LlmError::Cancelled => "unknown",
    }
}
