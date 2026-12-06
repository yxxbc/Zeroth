//! Provenance for a background shell that a subagent, not the main
//! conversation, started (`docs/tools/background.md`).

/// Which agent started the shell, and of what type.
///
/// The boundary uses `agent_id` to steer the completion note back into that
/// agent's loop; the manager's `From:` line and the notice cell's
/// `· from the {type} agent` suffix use `agent_type`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgOrigin {
    /// Registry id of the launching subagent, e.g. `a7k2m9x4q`.
    pub agent_id: String,
    /// That subagent's type — `general-purpose`, `explore`, …
    pub agent_type: String,
}
