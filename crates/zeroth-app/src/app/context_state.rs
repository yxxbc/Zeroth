//! The context-window gauge: the meter, its last synced history signature,
//! the tool schemas counted into it and the last usage frame. The counting
//! logic stays in `compact`/`context_usage`.

use std::sync::Arc;

use zeroth_model::context::ToolDefinition;

/// Gauge state for the main session and the viewed agent's context.
#[derive(Debug, Default)]
pub struct ContextState {
    pub context_window: Option<u64>,
    pub context_used: u64,
    pub context_meter: zeroth_state::tokens::ContextMeter,
    pub context_base_at: Option<(u64, usize)>,
    pub context_synced: Option<(u64, usize)>,
    pub tools_estimate: u64,
    pub tool_definitions: Arc<[ToolDefinition]>,
    pub agent_tool_definitions: Arc<[ToolDefinition]>,
    pub tool_definitions_revision: u64,
    pub last_usage: Option<zeroth_kernel::stream::TokenUsage>,
    pub agent_context_window: Option<u64>,
}
