//! Where a tool is running, as the tool sees it.
//!
//! A tool must never ask "am I in the TUI?" — the client owns that fact and
//! hands it in. The host carries the frontend, the directory the call runs in,
//! and whether the run may stop to ask a human. A tool that needs something
//! the host cannot offer (a prompt in a headless batch, a pane on a plain
//! terminal) returns a recoverable error instead of branching on a client type.

use std::path::PathBuf;

/// The client driving this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Frontend {
    /// The inline terminal UI.
    #[default]
    Tui,
    /// A desktop shell attached to the same core.
    Desktop,
    /// A headless run (`-p`, a batch job): nobody is watching.
    Headless,
}

/// What a tool may assume about its caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolHost {
    /// The client that started the run.
    pub frontend: Frontend,
    /// The directory this call's paths resolve against.
    pub cwd: PathBuf,
    /// Whether the run may block on a human. False in a headless run, where a
    /// prompt would hang the batch.
    pub interactive: bool,
}

impl ToolHost {
    /// A host for `frontend` working in `cwd`, interactive unless headless.
    #[must_use]
    pub fn new(frontend: Frontend, cwd: impl Into<PathBuf>) -> Self {
        Self {
            frontend,
            cwd: cwd.into(),
            interactive: frontend != Frontend::Headless,
        }
    }

    /// Whether a tool may stop and wait for a human answer.
    #[must_use]
    pub const fn may_prompt(&self) -> bool {
        self.interactive
    }

    /// Whether a tool may ask the client to open a pane or a window.
    #[must_use]
    pub const fn may_open_pane(&self) -> bool {
        matches!(self.frontend, Frontend::Tui | Frontend::Desktop)
    }
}

impl Default for ToolHost {
    fn default() -> Self {
        Self::new(Frontend::Tui, ".")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_headless_host_may_not_prompt_or_open_a_pane() {
        let host = ToolHost::new(Frontend::Headless, "/tmp");
        assert!(!host.may_prompt());
        assert!(!host.may_open_pane());
    }

    #[test]
    fn a_watched_frontend_may_prompt_and_open_a_pane() {
        for frontend in [Frontend::Tui, Frontend::Desktop] {
            let host = ToolHost::new(frontend, "/tmp");
            assert_eq!(host.cwd, std::path::PathBuf::from("/tmp"));
            assert!(host.may_prompt());
            assert!(host.may_open_pane());
        }
    }
}
