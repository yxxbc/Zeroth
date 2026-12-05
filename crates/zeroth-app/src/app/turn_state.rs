//! The in-flight turn's state: the streaming text and its compact buffer,
//! the status line, the tool queue/drafts and the agent group cell. The
//! behaviour stays in `turn`, `status`, `tools` and `agent`.

use super::*;

/// One turn's live state.
#[derive(Debug, Default)]
pub struct TurnState {
    pub streaming: Option<String>,
    pub compact_buffer: Option<String>,
    pub status: Option<TurnStatus>,
    pub tool_queue: std::collections::VecDeque<ToolCall>,
    pub tool_drafts: ToolDrafts,
    pub agent_group: Option<AgentGroupLive>,
}
