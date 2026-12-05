//! Where a background shell was launched from, when not the main
//! conversation (`docs/tools/background.md`).

/// The launching subagent's registry id and type label: the boundary routes
/// the completion note back into that agent's running loop, and the manager's
/// `From:` field names the type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgOrigin {
    /// The launching subagent's registry id (`a7k2m9x4q`).
    pub agent_id: String,
    /// Its subagent type (`general-purpose`, `explore`).
    pub agent_type: String,
}
