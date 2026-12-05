//! The composer's non-text state: submitted-input recall, the mid-turn queue,
//! and the backtrack selection. Grouped so `App` holds one slot; the behaviour
//! stays in the feature modules.

use super::*;

/// One composer's transient state.
#[derive(Debug, Default)]
pub struct ComposerState {
    pub input_history: InputHistory,
    pub queued: std::collections::VecDeque<QueuedTurn>,
    pub backtrack: Backtrack,
}
