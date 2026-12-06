//! This module folds one event of a streamed reply into `App` plus the
//! terminal's scrollback.
//!
//! It is the mirror of `App::on_key`: a key press becomes a decision, while a
//! backend event becomes committed rows. The return value says whether the
//! stream has just **finished**, which tells the event loop to run the
//! turn-end dispatch.
//!
//! Three rules recur in the match below:
//!
//! - **Interleaving starts with a flush.** Every non-text item — a tool
//!   batch, a tool start, an agent group — first closes the assistant text
//!   that precedes it (`App::flush_streaming_segment`). Scrollback and
//!   history then both keep the new item after that text (invariant 4).
//! - **A commit is preceded by a reseat.** Resolving a tool shrinks the
//!   streaming strip, so the viewport is moved to the height of the next
//!   draw before its lines are queued. Otherwise the input box climbs and
//!   leaves empty rows under it (invariant 3).
//! - **A notice lands where the model heard it.** A background completion's
//!   cell waits for `StreamEvent::NoticeDelivered`
//!   ([`Session::settle_delivered_notice`]), which arrives at the next round
//!   boundary just after that round's tool results. A shell killed by a
//!   command therefore reports right after that command's cell, and a note
//!   that arrived while the model was writing a call reports after that call.
//!   Tool boundaries never settle a note: doing so placed it before the call
//!   it never informed (`docs/tools/background.md`).
//!
//! Every commit is gated by [`Session::commits_allowed`]; `App` records even
//! when no terminal takes the output. An alternate-screen overlay only queues
//! the commits (its return draw flushes them), and an open agent view defers
//! to a history rebuild (invariant 4).

use ratatui::text::Line;

use zeroth::app::{
    App, CONNECTION_LOST_NOTICE, Role, ToastKind, ToolPlacement, ToolStatus, View, group_kind,
};
use zeroth::session::RequestUsage;
use zeroth::stream::{StreamEvent, ToolRun};
use zeroth::ui;

use super::Session;

/// One backend tool result. What the model sees and what the cell shows are
/// not always the same string, so both survive until recording.
enum ToolResolution<'a> {
    Finished { output: &'a str, ok: bool },
    Rejected { display: &'a str, result: &'a str },
    Answered { display: &'a str, result: &'a str },
    Backgrounded { output: &'a str },
}

struct ToolSettlement<'a> {
    id: Option<&'a str>,
    truncated: bool,
    run: ToolRun,
    resolution: ToolResolution<'a>,
}

impl ToolSettlement<'_> {
    /// Fold the result into the conversation and report where the recorded
    /// tool belongs, with or without a terminal. A duplicate or stale result
    /// must never move a previously placed tool again.
    fn record(self, app: &mut App) -> Option<ToolPlacement> {
        if self.truncated {
            app.set_tool_truncated_for(self.id);
        }
        app.set_tool_run_for(self.id, self.run);
        match self.resolution {
            ToolResolution::Finished { output, ok } => app.end_tool_for(self.id, output, ok),
            ToolResolution::Rejected { display, result } => {
                app.reject_tool_for(self.id, display, result)
            }
            ToolResolution::Answered { display, result } => {
                app.answer_tool_for(self.id, display, result)
            }
            ToolResolution::Backgrounded { output } => app.background_tool_for(self.id, output),
        }?;
        Some(app.place_resolved_tool())
    }
}

impl Session<'_> {
    /// Fold a single reply event in and, in the conversation view, commit the
    /// lines it finished. `true` means the stream has just **ended**
    /// (`StreamDone`/`Error`) and the caller owes the turn-end dispatch. What
    /// is committed here matches what a resize repaints from history.
    pub(crate) fn on_stream_event(&mut self, event: StreamEvent) -> bool {
        // Mark where this reply attempt started. A later `Retrying` rewinds to
        // this point (docs/providers/offline.md *A connection lost mid-reply*).
        // This happens for every event, before any folding.
        self.conversation.app.track_attempt(&event);
        let width = self.screen.screen().width;
        let can_commit = self.commits_allowed();
        match event {
            StreamEvent::AgentBatch { background, agents } => {
                // A subagent group was launched. As with a tool batch, the
                // preceding text is finalised first, then the roster and the
                // live group cell are seeded. Nothing goes to scrollback yet:
                // the cell stays live until the group resolves
                // (docs/agents/agent-tool.md). A launch is not a read, so an
                // open read/search group closes before it
                // (docs/ui/tool-groups.md).
                self.close_tool_group(can_commit, width);
                self.flush_segment(can_commit, width);
                self.view.render.reset();
                self.conversation.app.start_agent_group(background, &agents);
                // Start the clock behind the delayed Ctrl+B hint: a foreground
                // group can be backgrounded just like a running command
                // (docs/tools/background.md).
                if !background {
                    self.conversation.clocks.command_start = Some(std::time::Instant::now());
                }
                false
            }
            StreamEvent::AgentGroupDone { background, agents } => {
                // The group is done: record its tree cell and commit it, the
                // same boundary as a ToolEnd. The caller has already drained
                // the agent channel, so every roster snapshot is final
                // (docs/agents/agent-tool.md). The launch closed any open
                // read/search group, but closing again keeps this tree cell's
                // record and commit adjacent (docs/ui/tool-groups.md).
                self.close_tool_group(can_commit, width);
                let group = self
                    .conversation
                    .app
                    .finish_agent_group(background, &agents);
                if can_commit {
                    let height = self.live_region_height();
                    self.screen.set_view_height(height);
                    self.screen
                        .insert_before(ui::agent_group_lines(&group, width));
                    self.screen.insert_before(vec![Line::default()]);
                }
                self.conversation.clocks.command_start = None;
                false
            }
            StreamEvent::Chunk(chunk) => {
                // No newline means no source line is complete, so there is
                // nothing to commit: the incremental renderer sees only the
                // growing tail, which the draw path previews. Such a chunk
                // skips the per-chunk `commit` scan. With a newline, the lines
                // it completed are still flushed; `flush_segment` handles the
                // final tail.
                let newline_seen = chunk.contains('\n');
                self.conversation.app.push_chunk(&chunk);
                // Real reply text closes an open read/search group, placing
                // its line above the reply's first row. Whitespace records
                // nothing, so it closes nothing (docs/ui/tool-groups.md).
                if self
                    .conversation
                    .app
                    .streaming_text()
                    .is_some_and(|text| !text.trim().is_empty())
                {
                    self.close_tool_group(can_commit, width);
                }
                if newline_seen
                    && can_commit
                    && let Some(text) = self.conversation.app.streaming_text()
                {
                    let lines = self.view.render.commit(text, width);
                    self.screen.insert_before(lines);
                }
                false
            }
            StreamEvent::RoundCalls(calls) => {
                // Round identity on the wire
                // (docs/providers/prompt-caching.md): opened before the
                // round's cells, so every record they produce carries the
                // provider's id. Nothing is painted here.
                self.conversation.app.open_round(calls);
                false
            }
            StreamEvent::ToolBatch(items) => {
                // A batch of tool calls arrived. Close the preceding assistant
                // text first so the cells land after it in scrollback, then
                // register the batch as `Waiting` in the live region: all
                // calls appear together, the queued ones as `⎿ Waiting…`.
                // Nothing is committed — the batch stays live until its calls
                // end. Each per-call ToolStart later turns the front entry
                // from `Waiting` into `Running`
                // (`docs/tools/parallel-tools.md`).
                self.flush_segment(can_commit, width);
                self.view.render.reset();
                self.conversation.app.start_tool_batch(&items);
                // If the batch starts with a non-read call, close the open
                // read/search group; a leading read joins it instead
                // (docs/ui/tool-groups.md).
                self.close_group_unless_the_front_reads(can_commit, width);
                false
            }
            StreamEvent::ToolStart {
                call_id,
                name,
                args,
                arguments,
                ..
            } => {
                // Close the assistant text so the tool follows it in
                // scrollback, then show the call as running (pulsing grey) in
                // the live region until its ToolEnd. The flush always happens
                // and records history; only its commit depends on the view.
                // For a batched call the buffer is empty (ToolBatch already
                // flushed), so this is a no-op and `start_tool` promotes the
                // front `Waiting`; a lone call (dummy or shell, no batch)
                // pushes a new running entry.
                self.flush_segment(can_commit, width);
                self.view.render.reset();
                self.conversation.app.start_tool_for(
                    call_id.as_deref(),
                    &name,
                    &args,
                    arguments.as_deref(),
                );
                // A non-read call closes the open read/search group before
                // running, keeping the group's line above this cell
                // (docs/ui/tool-groups.md).
                self.close_group_unless_the_front_reads(can_commit, width);
                // Give this command its own clock, which the delayed Ctrl+B
                // hint reads: a quick command never flashes the hint, and a
                // tool starting late in a turn cannot borrow the turn's
                // elapsed time. A second worker in the same batch leaves it
                // alone — the batch's calls began together and share elapsed.
                self.conversation
                    .clocks
                    .command_start
                    .get_or_insert_with(std::time::Instant::now);
                false
            }
            StreamEvent::ToolEnd {
                call_id,
                output,
                ok,
                truncated,
                run,
            } => self.settle_tool_event(
                ToolSettlement {
                    id: call_id.as_deref(),
                    truncated,
                    run,
                    resolution: ToolResolution::Finished {
                        output: &output,
                        ok,
                    },
                },
                can_commit,
                width,
            ),
            StreamEvent::ToolRejected {
                call_id,
                display,
                result,
                truncated,
                run,
            } => self.settle_tool_event(
                ToolSettlement {
                    id: call_id.as_deref(),
                    truncated,
                    run,
                    resolution: ToolResolution::Rejected {
                        display: &display,
                        result: &result,
                    },
                },
                can_commit,
                width,
            ),
            StreamEvent::ToolAnswered {
                call_id,
                display,
                result,
                truncated,
                run,
            } => self.settle_tool_event(
                ToolSettlement {
                    id: call_id.as_deref(),
                    truncated,
                    run,
                    resolution: ToolResolution::Answered {
                        display: &display,
                        result: &result,
                    },
                },
                can_commit,
                width,
            ),
            StreamEvent::ToolBackgrounded {
                id: _,
                call_id,
                output,
                run,
            } => self.settle_tool_event(
                ToolSettlement {
                    id: call_id.as_deref(),
                    truncated: false,
                    run,
                    resolution: ToolResolution::Backgrounded { output: &output },
                },
                can_commit,
                width,
            ),
            StreamEvent::TaskCall {
                name,
                args,
                arguments,
                output,
                ok,
                tasks,
            } => {
                // A task tool resolved (docs/tools/task-tools.md). Close the
                // preceding text first, the way ToolBatch does, so each
                // round's narration is its own `●` bullet. Recording appends
                // the hidden history entry and installs the checklist
                // snapshot; the strip repaints on the scheduled frame.
                // **Nothing is committed**: this call has no cell, and the
                // checklist below the status line is all it shows.
                self.flush_segment(can_commit, width);
                self.view.render.reset();
                self.conversation
                    .app
                    .record_task_call(&name, &args, &arguments, &output, ok, tasks);
                false
            }
            StreamEvent::ToolOutput { call_id, chunk } => {
                // Running tool output: append it to the live call so the cell
                // tails it (docs/ui/tool-streaming.md). Nothing is committed;
                // the tail stays live until ToolEnd commits the final cell,
                // and the next draw tick repaints the preview with the new
                // text.
                self.conversation
                    .app
                    .push_tool_output_for(call_id.as_deref(), &chunk);
                false
            }
            StreamEvent::ToolScreen {
                call_id,
                settled,
                live,
            } => {
                // Interactive command output: settled lines append while live
                // rows replace the previous ones, so a progress bar redraws
                // in place (docs/tools/interactive-shell.md). Like
                // ToolOutput, this stays live.
                self.conversation
                    .app
                    .push_tool_screen_for(call_id.as_deref(), &settled, &live);
                false
            }
            StreamEvent::ToolTitle { call_id, title } => {
                // The executor refined the header, e.g. a `bash_session`
                // call's session command next to its keys.
                self.conversation
                    .app
                    .set_tool_title_for(call_id.as_deref(), &title);
                false
            }
            StreamEvent::HookNote {
                label,
                text,
                report,
            } => {
                // A lifecycle hook added conversation text mid-turn, or
                // reported something shown in its cell
                // (docs/tools/hooks.md *The hook-run cell*). Close the
                // assistant run first (invariant 4), letting any continuation
                // stream as a separate message, then record the note and
                // commit its cell — the `● Ran 1 Stop hook` under the reply.
                // Notes from a compact turn (PreCompact's instructions) are
                // ephemeral like its chunks: they went into the summarization
                // request, so their text must stay out of the conversation's
                // record. Only their cell enters it, as the compact hook
                // trace above `Context compacted`.
                if self.conversation.app.is_compacting() {
                    if report.is_some() {
                        self.commit_hook_note(&label, "", report, can_commit, width);
                    }
                } else {
                    self.flush_segment(can_commit, width);
                    self.view.render.reset();
                    self.commit_hook_note(&label, &text, report, can_commit, width);
                }
                false
            }
            StreamEvent::Steered { text } => {
                // A queued message reached the running turn at a round
                // boundary and was taken (docs/input/queue.md). The model has
                // it now, so the pending row above the box becomes a real
                // user bubble. `deliver_steered` closes the assistant run in
                // front of it (invariant 4), records the message and adds it
                // to the turn's `↑` count.
                //
                // Compact turns never get here: `App::turn_steerable`
                // rejects them, so nothing was ever queued to take. The
                // bubble also closes the open read/search group
                // (docs/ui/tool-groups.md).
                self.flush_segment(can_commit, width);
                self.close_tool_group(can_commit, width);
                self.view.render.reset();
                self.conversation.app.deliver_steered(&text);
                if can_commit {
                    // The bubble removes the strip's pending row, so reseat
                    // before committing (invariant 3).
                    let height = self.live_region_height();
                    self.screen.set_view_height(height);
                    self.screen
                        .insert_before(ui::message_lines(Role::User, &text, width));
                    self.screen.insert_before(vec![Line::default()]);
                }
                false
            }
            StreamEvent::NoticeDelivered { seq } => {
                // At a round boundary the turn took a background notice off
                // the board (docs/tools/background.md). The model reads it in
                // the outgoing request, just after the previous round's tool
                // results, so the held cell settles here and history,
                // scrollback and later contexts all agree with the wire. The
                // `Steered` dance applies: close the assistant run first
                // (invariant 4). That is a no-op at a round top, where a tool
                // resolution already flushed, but a Stop hook continuation
                // opens on the reply it streamed.
                //
                // A `/compact` turn must not record it now: the cell would sit
                // before the marker and vanish with everything else. It stays
                // held until after the marker at turn end, so the next context
                // still has it (the HookNote rule).
                if !self.conversation.app.is_compacting() {
                    self.flush_segment(can_commit, width);
                    self.view.render.reset();
                    self.settle_delivered_notice(seq);
                }
                false
            }
            StreamEvent::PromptBlocked { reason } => {
                // A UserPromptSubmit hook rejected the prompt before the
                // first request (docs/tools/hooks.md), ending the turn. Tear
                // it down, remove the submission from history, and show the
                // red notice: erased from context, still visible to the user.
                self.halt_for_block(&reason);
                true
            }
            StreamEvent::ToolNote { call_id, note } => {
                // The auto-mode classifier allowed the running call. Attach
                // the provenance note so the resolved cell gains the dim
                // `⎿ Allowed by auto mode classifier` row
                // (docs/state/permissions.md). Nothing commits now; the note
                // travels with the call until its ToolEnd.
                self.conversation
                    .app
                    .set_tool_note_for(call_id.as_deref(), &note);
                false
            }
            StreamEvent::Permission(request) => {
                // A tool needs the user's answer. Raise the inline prompt,
                // which stashes the composer draft; the backend thread stays
                // parked on the gate until `Action::ResolvePermission`
                // answers (docs/state/permissions.md). The prompt is live-only
                // and no call has started, so nothing commits. A main-turn
                // non-read call will close the read/search group on
                // resolution regardless, so its line commits now above the
                // question. A read under question keeps the group open, at
                // rest over the prompt (docs/ui/tool-groups.md).
                if request.agent_id.is_none() {
                    self.close_group_unless_the_front_reads(can_commit, width);
                }
                self.conversation.app.open_permission(request);
                false
            }
            StreamEvent::AskUser(request) => {
                // The model asked the user something. Raise the inline
                // modal, stashing the composer draft; the backend thread waits
                // on the ask gate until `Action::ResolveAsk` answers
                // (docs/tools/ask.md). If the user is away, the idle clock
                // started by the next draw expires and resolves it unanswered.
                self.conversation.app.open_ask(request);
                false
            }
            StreamEvent::ThinkingStart => {
                // A new phase begins: start its clock so the status line can
                // read `Thinking for Ns`. Thoughts themselves never commit
                // (they are live-only). When display is on, the reasoning
                // buffer opens so the strip can preview the chain of thought
                // as it arrives (docs/ui/thinking-stream.md).
                self.conversation.clocks.thinking_start = Some(std::time::Instant::now());
                // The `/settings` **Hide thinking** knob is read once per
                // phase, so toggling it mid-session affects the next phase
                // immediately (docs/state/settings.md).
                if self.conversation.app.settings().show_thinking() {
                    // First rule: flush before interleaving. The live block
                    // is a cell like a tool's, so the preceding assistant
                    // text is closed **here**, as the block appears. The
                    // flush's blank spacer is what the `● Thinking…` header
                    // sits beneath; without it the header crowded the
                    // paragraph still streaming (the reported bug) and then
                    // jumped when the phase collapsed and `settle_reasoning`
                    // flushed later. Gated on the display: a hidden phase
                    // shows nothing, so it must not split the reply. A shown
                    // phase that turns out empty still leaves the split, but
                    // the header was visible, so the break is honest — and a
                    // real backend only opens a phase that holds a reasoning
                    // delta (`llm::backend`).
                    self.flush_segment(can_commit, width);
                    self.view.render.reset();
                    self.conversation.app.begin_reasoning();
                }
                false
            }
            StreamEvent::ThinkingChunk(chunk) => {
                // A reasoning delta counts toward the token tally and, while
                // a phase is open, accumulates into the live block. It never
                // commits; only the collapsed cell at phase end does.
                self.conversation.app.push_thinking(&chunk);
                false
            }
            StreamEvent::ToolCallDelta(piece) => {
                // A tool call is being generated. Count it into the token
                // tally like reasoning so the status ticks, and for a `write`
                // preview the file as it streams into the live cell
                // (docs/ui/write-streaming.md). The cell commits only when the
                // call resolves.
                //
                // First rule again: the piece that opens a preview cell means
                // the text before it is finalised **now**, with its withheld
                // last line, and the new cell sits under the blank spacer the
                // committed cell will keep.
                if self.conversation.app.push_tool_call_fragment(&piece) {
                    self.flush_segment(can_commit, width);
                    self.view.render.reset();
                }
                // A `write` is not a read, but a scratchpad write belongs to
                // the group (docs/ui/tool-groups.md *Scratchpad edits*).
                // Close the group above the write's cell only once the target
                // path says it writes elsewhere.
                if self.conversation.app.draft_ends_group() {
                    self.close_tool_group(can_commit, width);
                }
                false
            }
            StreamEvent::ThinkingEnd => {
                // The phase ended: collapse the live block into the
                // committed `Thought for … · … tokens` cell. Landing now,
                // before the round's reply or tool calls exist, is what keeps
                // it ahead of them in scrollback and history
                // (docs/ui/thinking-stream.md).
                self.settle_reasoning();
                false
            }
            StreamEvent::StreamDone => self.finish_stream(can_commit, width),
            StreamEvent::Retrying { attempt, max } => {
                // A request failed and is being retried, either before any
                // content or after its connection dropped mid-reply. The
                // failed attempt is void (docs/providers/offline.md *A
                // connection lost mid-reply*): its streamed text is withdrawn
                // before the next attempt's first byte, an opened phase is
                // discarded without settling (stopping its clock), and any
                // rows it committed are rebuilt away. Then the retry appears
                // live in the status line.
                let had_committed = self.view.render.has_committed();
                let withdrawn = self.conversation.app.withdraw_attempt();
                self.view.render.reset();
                self.conversation.clocks.thinking_start = None;
                self.conversation.app.set_retry(attempt, max);
                // Only mention the loss where it was visible. In an agent
                // session view the main reply is off screen, and the toast
                // would wrongly blame that agent (`tui::agent` reports its
                // own losses). Raise it before the rebuild below, which
                // repaints the live region at once, so the same frame that
                // removes the text also explains why.
                if withdrawn.anything() && self.conversation.app.overlays.agent_view.is_none() {
                    self.toast(CONNECTION_LOST_NOTICE, ToastKind::Info);
                }
                if had_committed || withdrawn.records > 0 {
                    self.rewind_withdrawn_rows();
                }
                false
            }
            StreamEvent::Offline { host, attempts } => {
                // The backend could not connect and is retrying every few
                // seconds until it can (docs/providers/offline.md). This is
                // live state only: the status line shows `Waiting for
                // internet…` above the host row, timed by the turn clock the
                // draw tick already injects. Nothing commits, and the next
                // content clears it.
                self.conversation.app.set_offline(&host, attempts);
                false
            }
            StreamEvent::Usage(usage) => {
                // The provider's real usage for the round: replace the
                // app-side estimate with its accounting, cache detail
                // included (docs/providers/prompt-caching.md). The live tally
                // is not committed — StreamDone commits the turn total — but
                // the request's `usage` line is recorded where it finished,
                // among the items recorded so far
                // (docs/state/rollout-records.md).
                self.conversation.app.apply_usage(&usage);
                self.conversation.recorder.record_usage(RequestUsage {
                    after: self.conversation.app.conversation.history.len(),
                    usage,
                    agent: None,
                    // A summarization request marks itself: it belongs to
                    // no turn's `summary`, because its marker lands only at
                    // StreamDone and the turn is still compacting here.
                    compact: self.conversation.app.is_compacting(),
                });
                false
            }
            StreamEvent::Error(message) => {
                // A phase open when the backend died keeps what it streamed.
                // Settle it first so its cell precedes the partial reply and
                // the red notice (docs/ui/thinking-stream.md).
                self.settle_reasoning();
                // The read/search group then closes on everything it held,
                // including that thought, above the failure's remains
                // (docs/ui/tool-groups.md).
                self.close_tool_group(can_commit, width);
                // The failure also takes down a live foreground agent group:
                // `App::resolve_live_agent_group` interrupts each member, and
                // one member may be the conversation on screen. That settle
                // produces no event of its own, so the session view's
                // pre-fold work must run here
                // (`docs/agents/agent-view-streaming.md`).
                let agent_debt = self.begin_turn_agent_settle(width);
                // Read the command clock now: a headless run draws no frame
                // that would otherwise inject it
                // (docs/state/rollout-records.md).
                self.conversation.app.set_command_elapsed(
                    self.conversation
                        .clocks
                        .command_start
                        .map(|start| start.elapsed()),
                );
                let failed = self.conversation.app.fail_stream(&message);
                self.finish_turn_agent_settle(agent_debt, width);
                if let Some(failure) = failed {
                    // Until the user moves past it, the herdr pane shows the
                    // turn as needing attention rather than finished
                    // (docs/architecture/herdr.md).
                    self.herdr_turn_failed(&failure.error);
                    // A live group died with the turn, but its subagent
                    // threads survive unless killed here, since the backend
                    // thread owning their wait loop is gone. This is
                    // idempotent for agents the backend already resolved
                    // (docs/agents/agent-tool.md).
                    if let Some(group) = &failure.agents {
                        for entry in &group.agents {
                            let _ = self.conversation.agent_registry.kill(&entry.id);
                        }
                    }
                    if can_commit {
                        // Flush the text streamed before the failure, then
                        // the tool killed mid-run (resolved red), then the red
                        // error notice: the same commit shape as an Esc
                        // interrupt.
                        self.commit_turn_failure(
                            failure.partial,
                            &failure.tools,
                            failure.agents,
                            Some(&failure.error),
                        );
                    }
                }
                self.view.render.reset();
                self.conversation.clocks.end_turn();
                true
            }
        }
    }

    /// Show a record the reply reducer has already applied. A tool event
    /// never ends its enclosing turn.
    fn settle_tool_event(
        &mut self,
        settlement: ToolSettlement<'_>,
        can_commit: bool,
        width: u16,
    ) -> bool {
        if let Some(cell_at) = settlement.record(&mut self.conversation.app) {
            self.present_tool_cell(cell_at, can_commit, width);
        }
        self.conversation.stop_command_clock_if_idle();
        false
    }

    /// The `StreamDone` arm. A `/compact` turn ends quietly; otherwise this is
    /// the final reply, the held completions, and the `Done for Ns` summary,
    /// in that order, which keeps a late completion's notice *above* the
    /// summary.
    fn finish_stream(&mut self, can_commit: bool, width: u16) -> bool {
        // Ending the turn closes any open read/search group above whatever
        // the turn's own close paints (docs/ui/tool-groups.md).
        self.close_tool_group(can_commit, width);
        // The end of a /compact turn (docs/architecture/compact.md). The
        // marker is appended here, an append the loop-bottom recorder sync
        // writes while checkpoint keys stay valid; nothing reached the
        // transcript, so there is no final text and no Done-for-Ns summary.
        // The `● Context compacted` cell is the record. dispatch_after_turn
        // then snapshots and drains the queue as at any turn end, so a batch
        // queued during compaction leaves over the compacted context. The
        // turn's wall-clock goes into the marker, letting the cell show how
        // long compaction took.
        if let Some(compaction) = self.conversation.app.finish_compact(
            self.conversation
                .clocks
                .turn_start
                .map_or(0, |start| start.elapsed().as_secs()),
        ) {
            if can_commit {
                let height = self.live_region_height();
                self.screen.set_view_height(height);
                self.screen
                    .insert_before(ui::compaction_lines(&compaction, width));
                self.screen.insert_before(vec![Line::default()]); // blank spacer
            }
            self.settle_bg_completions();
            self.view.render.reset();
            self.conversation.clocks.end_turn();
            return true;
        }
        let closing_text = self.conversation.app.finish_stream();
        let elapsed = self
            .conversation
            .clocks
            .turn_start
            .map_or(0, |start| start.elapsed().as_secs());
        // Clear the status and BUILD the summary, but hold off recording it.
        // A background completion no agent read — a shell that finished while
        // this final text streamed, with no later round to take its note —
        // must place its notice ABOVE the "Done for Ns" summary in both
        // history and scrollback (invariant 3): after the reply it never
        // informed, where the next turn's context picks it up. Hence the
        // order: reseat to idle (status already cleared), commit the final
        // reply, settle held completions, then record and commit the summary.
        // The usual case has nothing pending, so `settle_bg_completions` is a
        // no-op (docs/tools/background.md).
        let turn_summary = self.conversation.app.take_turn_summary(elapsed);
        if can_commit {
            // With the reply ended, the streaming strip (preview, gap and
            // status, drawn *above* the box) is gone. Reseat the viewport to
            // its idle height *before* committing, so the final reply and the
            // "Done for Ns" summary replace those strip rows in place and the
            // box stays flush at the bottom instead of climbing and leaving
            // empty rows below.
            let height = self.live_region_height();
            self.screen.set_view_height(height);
            if let Some(text) = closing_text {
                self.screen
                    .insert_before(self.view.render.finish(&text, width));
                self.screen.insert_before(vec![Line::default()]); // blank spacer
            }
        }
        // Settle before recording the summary; the commit inside is
        // history-gated (invariant 4), so the notice always lands above the
        // summary.
        self.settle_bg_completions();
        if let Some(summary) = turn_summary {
            self.commit_turn_summary(summary);
        }
        self.view.render.reset();
        self.conversation.clocks.end_turn();
        true
    }

    /// End an open thinking phase: stop its clock, record the phase as a
    /// [`zeroth_model::types::Reasoning`] item, and commit the collapsed
    /// `Thought for … · … tokens` cell together with the live block that
    /// previewed it (`docs/ui/thinking-stream.md`).
    ///
    /// This is the single settle helper for all three ways a phase ends — its
    /// own `ThinkingEnd`, an Esc interrupt, or a backend error. Running it
    /// *before* the latter two record anything keeps the thought ahead of the
    /// partial reply it came before.
    ///
    /// With no phase open (display off, or no text produced) it does nothing,
    /// so callers need no guard of their own.
    ///
    /// Two module rules apply. **Flush before you interleave:** a model can
    /// reason *after* it started answering, so the assistant text before the
    /// phase is finalised first (`App::flush_streaming_segment`, as ToolStart
    /// does). Otherwise the cell splices into the streaming paragraph:
    /// `history`, where the thought is appended now, would disagree with
    /// scrollback, where the text already sits, and a resize repaint would
    /// reorder them (invariant 4). **Reseat before you commit:** committing
    /// the cell removes the live block's rows, so the box must not rise off
    /// the bottom (invariant 3).
    pub(crate) fn settle_reasoning(&mut self) {
        let thinking_secs = self
            .conversation
            .clocks
            .thinking_start
            .map_or(0, |start| start.elapsed().as_secs());
        self.conversation.clocks.thinking_start = None;
        // Nothing was thought: no phase was open (display off), or the phase
        // produced no text. Drop it and leave the reply intact — flushing here
        // would split the paragraph for a cell that never gets recorded.
        if self
            .conversation
            .app
            .reasoning()
            .is_none_or(|text| text.trim().is_empty())
        {
            self.conversation.app.finish_reasoning(thinking_secs);
            return;
        }
        let width = self.screen.screen().width;
        let can_commit = self.commits_allowed();
        // Text before the phase becomes a history message of its own, so the
        // thought follows it in scrollback and history. Usually already done:
        // `ThinkingStart` flushed as the live block appeared, leaving one
        // spacer for both header and settled cell. For a model that reasons
        // before answering it is a no-op too. It remains because this is also
        // the settle point for an Esc or error mid-phase, and for a phase
        // whose block never appeared.
        self.flush_segment(can_commit, width);
        self.view.render.reset();
        let Some(reasoning) = self.conversation.app.finish_reasoning(thinking_secs) else {
            return;
        };
        // A thought settled while a read/search group is open stays held with
        // that group: it is part of the work the group's line represents and
        // commits with it at close. Until then the thought appears only under
        // Ctrl+O (docs/ui/tool-groups.md *Thoughts*).
        if self.conversation.app.tool_group_range().is_some() {
            return;
        }
        if can_commit {
            let height = self.live_region_height();
            self.screen.set_view_height(height);
            self.screen
                .insert_before(ui::reasoning_lines(&reasoning, width));
            self.screen.insert_before(vec![Line::default()]);
        }
    }

    /// Close the assistant text preceding an interleaved cell, so it follows
    /// that text in scrollback and history. The flush **always** happens and
    /// records history; the commit alone depends on the view. An empty buffer
    /// makes it a no-op, which is usual for a batched call whose batch event
    /// already flushed.
    fn flush_segment(&mut self, can_commit: bool, width: u16) {
        // Text cannot belong to an open read/search group, so close the group
        // before recording the text after it (docs/ui/tool-groups.md).
        if self
            .conversation
            .app
            .streaming_text()
            .is_some_and(|text| !text.trim().is_empty())
        {
            self.close_tool_group(can_commit, width);
        }
        if let Some(segment) = self.conversation.app.flush_streaming_segment()
            && can_commit
        {
            self.screen
                .insert_before(self.view.render.finish(&segment, width));
            self.screen.insert_before(vec![Line::default()]);
        }
    }
}

impl Session<'_> {
    /// Close the open read/search group unless the live queue's front call is
    /// a read, search or listing that will join it (docs/ui/tool-groups.md).
    /// Batch announcements, call starts and main-turn permission prompts all
    /// ask this question. An empty queue closes the group, since whatever
    /// comes next cannot be a read.
    fn close_group_unless_the_front_reads(&mut self, can_commit: bool, width: u16) {
        let front_joins = self
            .conversation
            .app
            .tool_queue()
            .front()
            .is_some_and(|call| group_kind(call, self.conversation.app.path_display()).is_some());
        if !front_joins {
            self.close_tool_group(can_commit, width);
        }
    }

    /// The reply-channel branch: fold one event while keeping its subagent
    /// bookkeeping in step, then run the turn-end dispatch if the stream
    /// ended.
    ///
    /// Draining the subagent channel first is what makes a group resolution
    /// correct: each member's terminal event was queued there *before* the
    /// backend sent the resolution, so draining first leaves the roster
    /// snapshots final when group entries are recorded
    /// (`docs/agents/agent-tool.md`).
    pub(crate) fn on_reply_event(&mut self, event: StreamEvent) {
        // For a launched agent group, start each member's runtime clock. The
        // boundary owns these clocks (docs/agents/agent-tool.md).
        if let StreamEvent::AgentBatch { agents, .. } = &event {
            for spec in agents {
                self.conversation
                    .agent_clocks
                    .insert(spec.id.clone(), std::time::Instant::now());
            }
        }
        let linger_ids: Option<Vec<String>> =
            if let StreamEvent::AgentGroupDone { agents, background } = &event {
                (!background).then(|| agents.iter().map(|a| a.id.clone()).collect())
            } else {
                None
            };
        if matches!(&event, StreamEvent::AgentGroupDone { .. }) {
            self.drain_agent_events();
        }
        let ended = self.on_stream_event(event);
        // Foreground members have now settled, so arm their linger sweeps; a
        // background group's members keep running.
        if let Some(ids) = linger_ids {
            self.conversation.settle_group_members(ids);
        }
        if ended {
            // The stream ended. Settle every background completion still held
            // — most settled earlier where an agent read the note; this
            // catches those no round took — then send the next queued batch as
            // the following turn. Enter messages batch into one turn; each
            // Tab-opened follow-up flushes at its own turn end, so they run in
            // order. With nothing queued, a model-launched completion whose
            // note the agent never took from the board dispatches the
            // automatic follow-up turn instead (docs/tools/background.md).
            // This also runs under the Ctrl+O overlay: the queue drains at
            // turn end whatever its Ctrl+T view shows, and the transcript
            // follows. Dispatching records history and *queues* the user
            // bubbles, because `term` never flushes pending lines into the
            // alternate screen; the return draw flushes them, preserving
            // invariant 4.
            self.dispatch_after_turn();
        }
        if ended {
            self.frame.schedule_frame();
        } else {
            // Coalesce chunks onto the status cadence (~30 fps) instead of
            // drawing once per chunk: a model streaming 50 chunks/s would
            // otherwise render 50 frames/s of the same text. A keystroke can
            // still pull the pending frame forward via the scheduler's urgent
            // path, and the turn's last event draws immediately.
            self.frame
                .schedule_frame_in(std::time::Duration::from_millis(80));
        }
    }
}

impl Session<'_> {
    /// A `UserPromptSubmit` hook blocked the prompt (docs/tools/hooks.md).
    /// Roll the submission back with
    /// [`zeroth::app::App::block_prompt`]: the message leaves history and
    /// returns to the composer, and the red reason-only notice is recorded.
    /// Then purge and repaint so the echoed `❯` message disappears from both
    /// screen and scrollback; the loop-bottom `recorder.sync` observes the
    /// shrunken history and rewrites the rollout without it. The caller's
    /// event arm returns `true`, so `dispatch_after_turn` still snapshots and
    /// drains the queue.
    fn halt_for_block(&mut self, reason: &str) {
        self.conversation.app.block_prompt(reason);
        self.view.render.reset();
        self.conversation.clocks.command_start = None;
        // The hook replies on the backend thread, so the block may arrive
        // while an alternate-screen overlay covers the inline view — say the
        // user pressed Ctrl+O right after Enter. Reflowing now would draw on
        // the alternate screen, so defer instead: the flag makes the overlay's
        // return run the purge-rebuild this rollback requires, since history
        // shrank.
        if self.conversation.app.nav.view != zeroth::app::View::Conversation {
            self.overlay_resized = true;
            return;
        }
        // Best-effort, like every repaint from inside an event handler: a
        // failed write means the terminal is gone, and the next draw tick
        // repaints regardless.
        let _ = self.repaint_conversation();
    }

    /// A withdrawn reply attempt had already reached scrollback — committed
    /// lines, text finalised before a phase, a settled thought — and history
    /// now holds none of it. Rebuild the conversation from history, the purge
    /// every rewind performs, so the screen matches
    /// (docs/providers/offline.md *A connection lost mid-reply*). An
    /// alternate-screen overlay defers the rebuild until its return (the purge
    /// discards the queued commits the attempt left), and an open agent
    /// session view means the main conversation is off screen anyway; leaving
    /// that view rebuilds it.
    fn rewind_withdrawn_rows(&mut self) {
        if self.conversation.app.nav.view != View::Conversation {
            self.overlay_resized = true;
            return;
        }
        if self.conversation.app.overlays.agent_view.is_some() {
            return;
        }
        // Best-effort, following `halt_for_block`.
        let _ = self.repaint_conversation();
    }
}

impl super::conversation::Conversation {
    /// Stop the per-command clock when no call remains `Running`. Other cells
    /// in the batch keep it counting after one resolves, and the delayed
    /// Ctrl+B hint continues to wait on the batch's own elapsed time.
    fn stop_command_clock_if_idle(&mut self) {
        if !self
            .app
            .tool_queue()
            .iter()
            .any(|tool| tool.status == ToolStatus::Running)
        {
            self.clocks.command_start = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroth::app::HistoryItem;

    #[test]
    fn tool_results_record_without_a_terminal_and_keep_model_output() {
        let cases = [
            (
                ToolResolution::Finished {
                    output: "output",
                    ok: true,
                },
                ToolStatus::Ok,
                "output",
                "output",
            ),
            (
                ToolResolution::Finished {
                    output: "error",
                    ok: false,
                },
                ToolStatus::Failed,
                "error",
                "error",
            ),
            (
                ToolResolution::Rejected {
                    display: "not approved",
                    result: "stop and wait",
                },
                ToolStatus::Failed,
                "not approved",
                "stop and wait",
            ),
            (
                ToolResolution::Answered {
                    display: "user answered",
                    result: r#"{"answer":"yes"}"#,
                },
                ToolStatus::Ok,
                "user answered",
                r#"{"answer":"yes"}"#,
            ),
            (
                ToolResolution::Backgrounded {
                    output: "started in the background",
                },
                ToolStatus::Backgrounded,
                "started in the background",
                "started in the background",
            ),
        ];
        for (resolution, status, display, model_output) in cases {
            let mut app = App::new();
            app.start_tool_for(Some("selected"), "bash", "example", None);
            app.start_tool_for(Some("sibling"), "bash", "other", None);
            let run = ToolRun {
                duration_ms: Some(42),
                ..ToolRun::default()
            };
            let placement = ToolSettlement {
                id: Some("selected"),
                truncated: true,
                run,
                resolution,
            }
            .record(&mut app);
            assert_eq!(placement, Some(ToolPlacement::Commit { closed: None }));
            assert_eq!(app.tool_queue().len(), 1);
            assert_eq!(app.tool_queue()[0].args, "other");
            let Some(HistoryItem::Tool(tool)) = app.conversation.history.last() else {
                panic!("tool settlement was not recorded");
            };
            assert_eq!(tool.status, status);
            assert_eq!(tool.output, display);
            assert_eq!(tool.context_text(), model_output);
            assert_eq!(tool.run, run);
            assert!(tool.truncated);
        }
    }

    #[test]
    fn stale_result_does_not_place_history_and_read_group_still_closes() {
        let mut app = App::new();
        let finish = |app: &mut App, id| {
            ToolSettlement {
                id: Some(id),
                truncated: false,
                run: ToolRun::default(),
                resolution: ToolResolution::Finished {
                    output: "output",
                    ok: true,
                },
            }
            .record(app)
        };

        app.start_tool_for(Some("read"), "Read", "README.md", None);
        assert_eq!(finish(&mut app, "read"), Some(ToolPlacement::Held));
        assert_eq!(finish(&mut app, "read"), None);
        assert_eq!(app.conversation.history.len(), 1);
        assert_eq!(app.tool_group_range(), Some(0..1));

        app.start_tool_for(Some("write"), "Write", "notes.md", None);
        assert_eq!(
            finish(&mut app, "write"),
            Some(ToolPlacement::Commit { closed: Some(0..1) })
        );
        assert_eq!(app.conversation.history.len(), 2);
        assert!(app.tool_group_range().is_none());
    }
}
