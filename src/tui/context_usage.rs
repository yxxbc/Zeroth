//! Keeping the `/context` page live, at the boundary
//! (`docs/architecture/context-usage.md`).
//!
//! Counting the window and drawing the page are the pure side's job. Two
//! things only the boundary can supply are missing there: the tool set the
//! backend is about to send — which a Tools setting or a skills rescan can
//! replace while the page sits open — and the nudge to re-count once any of
//! the page's inputs has moved.

impl super::conversation::Conversation {
    /// Refreshes an open `/context` page. With the page closed this returns
    /// immediately; with it open it hands `App` the tool set of whatever the
    /// page is describing (the conversation's own, or the viewed subagent
    /// type's) and lets `App` decide whether a re-count is due — a pointer
    /// copy and a few hashes when nothing changed.
    ///
    /// Called on every loop bottom, and once when the page opens so its first
    /// frame is already counted against the right tools.
    pub(crate) fn sync_context_usage(&mut self) {
        let page_closed = self.app.menus.context_usage.is_none();
        if page_closed {
            return;
        }
        let backend = self.models.backend();
        let viewed = self
            .app
            .viewed_agent()
            .map(|agent| agent.agent_type.clone());
        let (tools, for_agent) = match viewed {
            Some(agent_type) => (backend.agent_tool_definitions(&agent_type), true),
            None => (backend.tool_definitions(), false),
        };
        if for_agent {
            self.app.set_agent_tool_definitions(tools);
        } else {
            self.app.set_tool_definitions(tools);
        }
        self.app.refresh_context_usage();
    }
}
