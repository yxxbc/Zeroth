//! The subagent roster and its held notices: the live/retired runs, the
//! selection memory and the completion queues. Behaviour stays in `agent.rs`
//! and `background.rs`.

use super::*;

/// One session's roster state.
#[derive(Debug, Default)]
pub struct RosterState {
    pub agents: Vec<AgentRun>,
    pub retired_agents: std::collections::VecDeque<AgentRun>,
    pub agents_generation: u64,
    pub agent_selection_memory: Option<String>,
    pub pending_agents: std::collections::VecDeque<Held<AgentNotice>>,
    pub pending_bg: std::collections::VecDeque<Held<BgCompletion>>,
}
