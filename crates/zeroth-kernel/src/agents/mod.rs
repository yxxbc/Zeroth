//! Subagents — the model's `Agent` tool (`docs/agents/agent-tool.md`).
//!
//! The **pure state** ([`AgentRun`], [`AgentStatus`]) folds a subagent's own
//! [`StreamEvent`] stream into a roster entry: its transcript
//! (`Vec<HistoryItem>` — what the agent session view renders), its live tool
//! queue, its token tally and tool-use count, and its lifecycle status. The
//! **boundary** [`AgentRegistry`] (like [`crate::background::BackgroundRegistry`])
//! is the cloneable handle the event loop and the backend share: it allocates
//! ids, keeps each running subagent's [`crate::stream::CancelToken`] + completion slot +
//! pending chat inputs, and carries the dedicated [`AgentEvent`] channel the
//! subagent threads report on (agents outlive turns, so their events must
//! survive the reply channel's interrupt swaps).

pub use zeroth_model::tool_names::GENERAL_PURPOSE;
pub use zeroth_model::types::AgentStatus;
pub use zeroth_model::types::user_messages_note;

use crate::stream::StreamEvent;
pub use zeroth_context::agents::{
    ACTIVITY_UPDATE_MAX_CHARS, AGENT_FOLLOW_UP_MARK, AGENT_LINGER, AGENT_REPORT_CALL_CHARS,
    AGENT_REPORT_CALLS_MAX, AGENT_REPORT_UPDATE_CHARS, AGENT_RETAINED_MAX, AGENT_STOPPED_LINGER,
    AGENT_UPDATE_LABEL, AgentCall, AgentRun, FollowUp, ParagraphStart, ProgressUpdate,
};

/// What a subagent's forwarder keeps of the run it relays
/// (`llm::backend::spawn_subagent_run`): the run of reply text since the
/// agent last did anything else — its **answer**, if nothing follows it —
/// and, as the run goes, the record `agentoutput` reports from: each call it
/// starts, each run of text that more work followed, as a **progress
/// update**, and the mark of each message the agent read, where the stream
/// announces it (`docs/agents/agent-progress.md`). Pure bookkeeping over the events
/// the forwarder relays, so the rule is tested here rather than in a thread
/// body.
#[derive(Debug)]
pub struct RunRecorder {
    registry: AgentRegistry,
    id: String,
    text: String,
}

impl RunRecorder {
    /// A recorder for agent `id`'s run, keeping its record on `registry`.
    #[must_use]
    pub fn new(registry: AgentRegistry, id: impl Into<String>) -> Self {
        Self {
            registry,
            id: id.into(),
            text: String::new(),
        }
    }

    /// Take one event of the run into account.
    pub fn observe(&mut self, event: &StreamEvent) {
        match event {
            StreamEvent::Chunk(chunk) => self.text.push_str(chunk),
            // The text before a call is something it said on the way — on
            // the record ahead of the call, where it said it.
            StreamEvent::ToolStart { name, args, .. } => {
                self.said();
                self.registry
                    .record_call(&self.id, &zeroth_model::types::tool_header_text(name, args));
            }
            // More work follows the text: a tool round, or a message landing
            // mid-run — whatever the agent had said before it is no longer
            // its final answer, so the parent must not be handed the two
            // concatenated (docs/input/queue.md). Every round that reaches a
            // boundary emits a tool event first today, which already ends the
            // text — but that is a property of the current paths, not of the
            // rule, and the rule is what belongs here. A stop hook's
            // continuation (docs/tools/hooks.md) turns the answer so far into
            // something said on the way, too.
            StreamEvent::ToolBatch(_)
            | StreamEvent::AgentBatch { .. }
            | StreamEvent::HookNote { .. } => self.said(),
            // A message the loop read: what the agent said before it, then
            // the mark, placed here in the stream's order.
            StreamEvent::Steered { .. } => {
                self.said();
                self.registry.announce_read(&self.id);
            }
            // The attempt that streamed it is void and its request is being
            // sent again (docs/providers/offline.md *A connection lost mid-reply*): the
            // text is neither the answer nor something said on the way.
            StreamEvent::Retrying { .. } => self.text.clear(),
            _ => {}
        }
    }

    /// The run's answer: the text since the agent last did anything else.
    #[must_use]
    pub fn into_answer(self) -> String {
        self.text
    }

    /// The text so far was said on the way: a progress update, not the
    /// answer.
    fn said(&mut self) {
        self.registry
            .record_update(&self.id, &std::mem::take(&mut self.text));
    }
}

/// The base36 alphabet agent ids are drawn from (the task-id alphabet).
const AGENT_ID_ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// A Claude-Code-style agent id — an `a` prefix + 8 lowercase base36 chars
/// (`a7k2m9x4q`), the background registry's `task_id` shape with its own
/// prefix so a shell id can never be mistaken for an agent id. Deterministic
/// in `seed` (pure, testable); the registry feeds fresh entropy per launch.
#[must_use]
pub fn agent_id(seed: u64) -> String {
    let mut mixed = splitmix64(seed);
    let mut id = String::with_capacity(9);
    id.push('a');
    for _ in 0..8 {
        id.push(AGENT_ID_ALPHABET[(mixed % 36) as usize] as char);
        mixed /= 36;
    }
    id
}

/// SplitMix64 (the `background::splitmix64` mixer — duplicated rather than
/// exported so the two modules stay independent).
fn splitmix64(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Fresh entropy for one id roll (the `background::entropy_seed` pattern).
fn entropy_seed(counter: u64) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let folded = (nanos as u64) ^ ((nanos >> 64) as u64);
    folded ^ (u64::from(std::process::id()) << 32) ^ counter
}

mod registry;
#[cfg(test)]
mod tests;

pub use self::registry::*;
