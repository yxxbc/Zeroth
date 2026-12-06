//! Shells running in the background: their events, and the rules for when
//! their notices may surface (`docs/tools/background.md`).
//!
//! A `bash` invocation that outlives its `wait` — a `wait: 0` spawn, or a
//! Ctrl+B hand-off — keeps running after the turn that started it. It has a
//! dedicated channel that is never swapped (the reply channel is), so an
//! interrupt leaves the shell alive, and `/clear` is what explicitly kills
//! it.
//!
//! One completion must reach two places, and that is the reason
//! [`Session::on_bg_event`] exists:
//!
//! - **The model, right away.** As soon as the process exits, the note is
//!   placed on the registry's notice board. An agent mid-flight therefore
//!   sees it before its next round: a shell it has just `kill`ed is known
//!   within the same turn. If a *subagent* launched the shell, the note goes
//!   to that agent first via the registry's pending-input seam.
//! - **The conversation, at the point the model read it.** The cell
//!   `● Background command "…" completed` waits until the in-flight agent
//!   reports taking the note ([`Session::settle_delivered_notice`], driven
//!   by `StreamEvent::NoticeDelivered`). That report comes at the round
//!   boundary from which the request went out — just after the previous
//!   round's tool results, with the streaming buffer empty (invariants 2/3).
//!   Notes nobody read settle at turn end
//!   ([`Session::settle_bg_completions`]) and travel with the next turn's
//!   context. Settling at the first tool boundary instead placed a note that
//!   arrived mid-generation *before* the call being written; the transcript
//!   then claimed the model had read it and continued regardless.
//!
//! When nothing is in flight, an unread completion from a model-launched
//! shell starts the automatic follow-up turn, letting the model report the
//! outcome.
//!
//! A session that stops to **ask for input** with no one watching reaches
//! both audiences the same way (`docs/tools/bash-tools.md`): the amber
//! `● … is waiting for input` cell plus a note naming the session, while the
//! shell itself keeps running.

use std::time::Instant;

use ratatui::text::Line;

use zeroth::app::{AgentNotice, BgCompletion};
use zeroth::background::BgEvent;
use zeroth::ui;

use super::Session;

impl Session<'_> {
    /// Fold a single background-shell event into `App`: start/stop its
    /// runtime clock, append streamed output, or route a completion (see the
    /// module doc). If an exit arrives with nothing in flight, it settles
    /// immediately and may kick off the follow-up turn.
    pub(crate) fn on_bg_event(&mut self, event: BgEvent) {
        match event {
            BgEvent::Started {
                id,
                command,
                description,
                from_model,
                origin,
            } => {
                self.conversation
                    .bg_clocks
                    .insert(id.clone(), Instant::now());
                self.conversation
                    .app
                    .bg_started(&id, &command, description, from_model, origin);
            }
            BgEvent::Output { id, chunk } => {
                self.conversation.app.bg_output(&id, &chunk);
                self.watch_open_panels();
            }
            BgEvent::Screen { id, text } => self.conversation.app.bg_screen(&id, &text),
            BgEvent::Exited {
                id,
                code,
                killed,
                observed,
            } => self.shell_exited(&id, code, killed, observed),
            // A session with no waiting reader has stopped for input
            // (docs/tools/bash-tools.md). Reported like an exit, except the
            // shell keeps running and keeps its row.
            BgEvent::Waiting { id } => {
                if let Some(waiting) = self.conversation.app.bg_waiting(&id) {
                    self.report_bg_completion(waiting);
                }
            }
        }
        self.frame.schedule_frame();
    }

    /// Drop a finished shell's clock and either settle silently or report
    /// its completion. `observed` marks the exit the model already read — a
    /// `bash_session` call reported it (`docs/tools/interactive-shell.md`):
    /// the shell leaves the list and nobody is owed a notice.
    fn shell_exited(&mut self, id: &str, code: Option<i32>, killed: bool, observed: bool) {
        self.conversation.bg_clocks.remove(id);
        if observed {
            let _ = self.conversation.app.bg_exited(id, None, false);
            return;
        }
        match self.conversation.app.bg_exited(id, code, killed) {
            Some(completion) => self.report_bg_completion(completion),
            // Already swept by `/clear`: no notice is owed, so the registry
            // does not need to keep the exit claimable.
            None => self.conversation.registry.forget_exit(id),
        }
    }

    /// While a loop/goal panel is open and nothing is in flight or watched,
    /// keep output flowing by pushing the watch deadline a few seconds out,
    /// so the panel is repainted rather than left stale.
    fn watch_open_panels(&mut self) {
        let panels = &self.conversation.app.panels;
        let relevant = panels.active_loop.is_some() || panels.active_goal.is_some();
        if !relevant
            || self.conversation.inflight.is_some()
            || self.conversation.watch_deadline.is_some()
        {
            return;
        }
        self.conversation.watch_deadline =
            Some(tokio::time::Instant::now() + std::time::Duration::from_secs(3));
    }

    /// Tell the model what a background shell did — exited, or stopped to
    /// ask for input — and hold the notice until the model reads it.
    fn report_bg_completion(&mut self, completion: BgCompletion) {
        // A subagent-launched shell reports to its launcher first: the note
        // is queued on that agent's seam and heard at its next round
        // boundary, the same seam a user's chat message rides
        // (docs/input/queue.md). Queueing is the whole job here:
        // `StreamEvent::Steered` records the note on the agent's transcript
        // once the loop actually accepts it, and the session view commits it
        // from there. Recording it here too would put it on the transcript
        // twice — eagerly and again on the echo — permanently, in history,
        // the rollout and every rebuild.
        //
        // A launcher that has already settled cannot hear it; the shared
        // board takes the note instead so the main turn (or the idle
        // follow-up) relays the outcome (docs/agents/agent-tool.md).
        //
        // In either case a companion call may have got there first — a
        // `bashsend` into a session that ended while the model was writing
        // it reports the exit itself, and looking at a session shows the
        // prompt a waiting note would — and then the model already has it:
        // no note, no cell (docs/tools/bash-tools.md *One notice per exit*).
        // The registry decides that under its own lock, atomically with the
        // claim.
        let note = completion.context_text();
        let routed = match &completion.origin {
            Some(origin) => match self.conversation.agent_registry.route_shell_note(
                &origin.agent_id,
                &completion.id,
                &note,
                completion.waiting,
                &self.conversation.registry,
            ) {
                zeroth::agents::Route::Covered => return,
                zeroth::agents::Route::Routed(seq) => Some(seq),
                zeroth::agents::Route::Unheard => None,
            },
            None => None,
        };
        // A routed note belongs to its launcher, never the lead: its cell
        // settles at turn end — unless the agent's own call took the note
        // back first, which retracts the number like a board note's.
        let seq = match routed {
            Some(seq) => seq,
            None => match self.board_notice(&completion, note) {
                Some(seq) => seq,
                None => return,
            },
        };
        self.conversation
            .app
            .defer_bg_completion(completion, Some(seq));
        if !self.conversation.app.turn_active() {
            self.dispatch_after_turn();
        }
    }

    /// Post `note` on the shared notice board, choosing the waiting or exit
    /// flavour. `None` means the registry declined the claim (already
    /// covered), and the caller must not settle a cell.
    fn board_notice(&mut self, completion: &BgCompletion, note: String) -> Option<u64> {
        let registry = &self.conversation.registry;
        if completion.waiting {
            registry.post_waiting_notice(&completion.id, note, completion.from_model)
        } else {
            registry.post_exit_notice(&completion.id, note, completion.from_model)
        }
    }

    /// Settle the notice board note `seq` that the in-flight agent just read
    /// (`StreamEvent::NoticeDelivered`). The held cell is recorded and
    /// committed **here**, at the round boundary of the request that read
    /// it, so history, scrollback and later context carry it exactly where
    /// the wire did (`docs/tools/background.md`). Without a held cell (already
    /// settled) nothing changes.
    pub(crate) fn settle_delivered_notice(&mut self, seq: u64) {
        if let Some(completion) = self.conversation.app.take_delivered_bg_completion(seq) {
            self.settle_bg_completion(&completion);
        } else if let Some(notice) = self.conversation.app.take_delivered_agent_notice(seq) {
            self.settle_agent_notice(&notice);
        }
    }

    /// Settle every still-held notice — the ones no agent read — recording
    /// and committing each in arrival order: shells first, then agents. Runs
    /// at each turn end (`StreamDone` above the summary, a backend error,
    /// both Esc outcomes) and on an idle arrival; the next turn's context
    /// carries them onward. A note a report took back before any model read
    /// it owes no cell (docs/agents/agent-tools.md *One notice per answer*).
    pub(crate) fn settle_bg_completions(&mut self) {
        for held in self.conversation.app.take_pending_bg_completions() {
            if !self.conversation.retracted(held.seq) {
                self.settle_bg_completion(&held.notice);
            }
        }
        // Background-agent completions settle at the same turn ends — the
        // green `● Agent "…" finished` / red stopped cell — and refresh the
        // recorded group entry so Ctrl+O shows the final response
        // (docs/agents/agent-tool.md).
        for held in self.conversation.app.take_pending_agent_notices() {
            if self.conversation.retracted(held.seq) {
                // An `agentoutput` report took the note back before the lead
                // read it: the cell would show a notice nobody sent. The
                // recorded group entry still learns the final state.
                self.conversation.app.settle_agent_completion(&held.notice);
                continue;
            }
            self.settle_agent_notice(&held.notice);
        }
    }

    /// Record and commit one shell's notice cell. Commits are view-gated
    /// (invariant 4: history always records, and an overlay return repaints
    /// from it).
    fn settle_bg_completion(&mut self, completion: &BgCompletion) {
        let committing = self.commits_allowed();
        self.close_tool_group(committing, self.screen.screen().width);
        let notice = self.conversation.app.record_background_notice(completion);
        if committing {
            let lines = ui::background_notice_lines(&notice, self.screen.screen().width);
            // A completion may settle just after a turn whose strip has
            // collapsed; reseat the viewport like every post-stream commit
            // so the notice takes the strip's rows in place (invariant 3).
            // Mid-turn this re-asserts the current strip-aware height (a
            // no-op sync; `paint_live` re-syncs before any pending flush).
            self.commit_notice_lines(lines);
        }
    }

    /// Record and commit one background agent's notice cell, updating its
    /// group entry first so Ctrl+O shows the final response
    /// (docs/agents/agent-tool.md).
    fn settle_agent_notice(&mut self, notice: &AgentNotice) {
        let committing = self.commits_allowed();
        self.close_tool_group(committing, self.screen.screen().width);
        self.conversation.app.settle_agent_completion(notice);
        self.conversation.app.record_agent_notice(notice);
        if committing {
            let lines = ui::agent_notice_lines(notice, self.screen.screen().width);
            self.commit_notice_lines(lines);
        }
    }

    /// Put a settled notice into scrollback above a blank spacer, after
    /// re-syncing the live viewport height (the post-stream commit ritual
    /// shared by both notice kinds).
    fn commit_notice_lines(&mut self, lines: Vec<Line<'static>>) {
        let height = self.live_region_height();
        self.screen.set_view_height(height);
        self.screen.insert_before(lines);
        self.screen.insert_before(vec![Line::default()]);
    }
}

impl super::conversation::Conversation {
    /// Whether held note `seq` was taken back off the board unread.
    fn retracted(&self, seq: Option<u64>) -> bool {
        seq.is_some_and(|seq| self.registry.take_retracted(seq))
    }

    /// Ctrl+B on a running command: set the latch the runner's poll loop
    /// reads to hand its child over. When several commands run at once (a
    /// parallel batch), the latch names the call whose hint was drawn — the
    /// first running cell offering the hand-off — so a sibling runner leaves
    /// it alone. Without such a cell (the agent group's wait, the `!` shell)
    /// the latch is global, as it has always been.
    pub(crate) fn move_to_background(&self) {
        match self.app.background_target() {
            Some(call_id) => self.registry.request_background_for(call_id),
            None => self.registry.request_background(),
        }
    }

    /// `x` in the ↓ manager: stop the task. The registry's `Exited` event
    /// then removes the row and commits the stopped notice.
    pub(crate) fn kill_background(&self, id: &str) {
        self.registry.kill(id);
    }
}
