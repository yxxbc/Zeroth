//! Bookkeeping for the task tools, on the application side
//! (`docs/tools/task-tools.md`): the invisible `HistoryItem::TaskCall` entry
//! appended after a call resolves, the checklist snapshot shown beneath the
//! status line, and the restore logic that keeps history rewinds consistent.

use crate::tools::{ToolCall, ToolStatus};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCallRecord {
    /// Display name such as `TaskCreate`; replay lowercases it back to the
    /// name used on the wire.
    pub name: String,
    /// Model-facing result text (`Task #1 created successfully: …`).
    pub output: String,
    /// One-line argument summary for the Ctrl+O header
    /// (`llm::tools::summarize_call`), e.g. `#1 → completed` or a create's
    /// subject. Deliberately lossy — it is only a header.
    pub args: String,
    /// The raw JSON arguments exactly as the model supplied them, stored
    /// next to the summary so `context::context_messages` can replay the
    /// call faithfully. Without this, a later turn sees `taskupdate {}`
    /// beside the result and no longer knows which change was requested, so
    /// subjects, descriptions and dependency wiring vanish from the
    /// conversation. Empty only for records predating this field (old
    /// rollouts); those replay as `{}`, matching the former behaviour.
    pub arguments: String,
    /// Whether the operation succeeded; an unknown id or bad value turns the
    /// Ctrl+O row red.
    pub ok: bool,
    /// The provider's identifier for this call, mirroring
    /// [`ToolCall::call_id`] (`docs/providers/prompt-caching.md`).
    pub call_id: Option<String>,
    /// The batch of the round (`ToolCall::batch`'s counterpart), so a task
    /// call made alongside other calls replays in the same assistant message,
    /// exactly as the model issued it.
    pub batch: Option<u64>,
    /// This call's position within that round (`ToolCall::position`'s
    /// counterpart).
    pub position: Option<usize>,
    /// The task list **after** this call completed.
    pub tasks: zeroth_state::tasks::TaskStore,
    /// When the call resolved, in wall-clock terms (recorded per the
    /// [`ToolCall`] rule; never displayed).
    pub timestamp: String,
}

impl TaskCallRecord {
    /// Present the record as an ordinary [`ToolCall`], which is what the
    /// Ctrl+O transcript renders (`ui::tool_full_lines`); the expanded cell
    /// therefore needs no separate renderer.
    #[must_use]
    pub fn as_tool_call(&self) -> ToolCall {
        let status = if self.ok {
            ToolStatus::Ok
        } else {
            ToolStatus::Failed
        };
        ToolCall {
            name: self.name.clone(),
            args: self.args.clone(),
            status,
            output: self.output.clone(),
            timestamp: self.timestamp.clone(),
            shell: false,
            truncated: false,
            context_output: None,
            arguments: None,
            approval_note: None,
            batch: None,
            call_id: None,
            position: None,
            run: crate::events::ToolRun::default(),
        }
    }
}
