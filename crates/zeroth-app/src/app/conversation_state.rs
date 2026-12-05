//! The recorded conversation: the history items and the generation counter
//! every transcript/rollout cache compares against.

use super::*;

/// One session's recorded history.
#[derive(Debug, Default)]
pub struct ConversationState {
    pub history: Vec<HistoryItem>,
    pub history_generation: u64,
}
