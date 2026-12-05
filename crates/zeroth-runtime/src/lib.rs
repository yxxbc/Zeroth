//! The process runtime Zeroth's tools drive.
//!
//! A pty session with its screen model, the background-shell registry, and the
//! detached spawn every child goes through: the terminal-detach tier chain
//! (`setsid`, the helper re-exec), the group kill and the process-table probe.
//! Nothing here names the app, the model loop or a frontend: a tool executor
//! hands this crate a command, an origin and a channel, and reads the events
//! back. [`RoutedNotes`] is the one seam a subagent's registry implements so a
//! shell exit can be claimed from that agent's own queue.

pub mod background;
pub mod pty;
pub mod subprocess;

/// One agent's queue of shell notices, as the background board sees it.
///
/// A subagent's shell reports its exit to that agent, so the agent's own call
/// can claim it; the board must reach that queue without naming the agent
/// type. The kernel's agent registry implements this.
pub trait RoutedNotes: Send + Sync {
    /// Take agent `id`'s note for shell `shell` back, with its number.
    fn claim_routed_exit(&self, id: &str, shell: &str) -> Option<(background::ClaimedExit, u64)>;

    /// Take back every note agent `id` still holds for shell `shell`.
    fn withdraw_routed_notes(&self, id: &str, shell: &str) -> Vec<u64>;
}
