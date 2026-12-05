//! The task tools' app-side bookkeeping (`docs/tools/task-tools.md`): the hidden
//! `HistoryItem::TaskCall` record each resolved call appends, the live
//! checklist snapshot the strip renders under the status line, and the
//! restores that keep both in step with every history rewind.

use crate::tools::{ToolCall, ToolStatus};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCallRecord {
    /// The display name (`TaskCreate` …) — lowercased by the context replay
    /// back to the wire name.
    pub name: String,
    /// The one-line args summary the Ctrl+O header shows
    /// (`llm::tools::summarize_call`) — `#1 → completed`, a create's
    /// subject. Lossy by design: it is a header.
    pub args: String,
    /// The **raw JSON arguments** the model sent, kept beside the summary so
    /// `context::context_messages` can replay the call as it was
    /// made. Without it a later turn sees `taskupdate {}` over a result line
    /// and has lost *which* change it asked for — its own subjects,
    /// descriptions and dependency wiring drop out of the conversation.
    /// Empty only for a record written before the field existed (an old
    /// rollout), which replays as `{}` exactly as it used to.
    pub arguments: String,
    /// The model-facing result text (`Task #1 created successfully: …`).
    pub output: String,
    /// Whether the op succeeded (an unknown id, a bad value → red in Ctrl+O).
    pub ok: bool,
    /// The provider's own id for the call, as on [`ToolCall::call_id`]
    /// (`docs/providers/prompt-caching.md`).
    ///
    pub call_id: Option<String>,
    /// The round's batch id (`ToolCall::batch`'s twin): a task call made in
    /// the same round as other calls replays inside the same assistant
    /// message, the way the model made it.
    pub batch: Option<u64>,
    /// The call's index in that round (`ToolCall::position`'s twin).
    pub position: Option<usize>,
    /// Wall-clock stamp of when the call resolved (the [`ToolCall`] rule:
    /// recorded, never displayed).
    pub timestamp: String,
    /// The task list **after** this call ran.
    pub tasks: zeroth_state::tasks::TaskStore,
}

impl TaskCallRecord {
    /// The record as an ordinary [`ToolCall`] — what the Ctrl+O transcript
    /// renders (`ui::tool_full_lines`), so the expanded cell needs no second
    /// renderer.
    #[must_use]
    pub fn as_tool_call(&self) -> ToolCall {
        ToolCall {
            name: self.name.clone(),
            args: self.args.clone(),
            status: if self.ok {
                ToolStatus::Ok
            } else {
                ToolStatus::Failed
            },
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
