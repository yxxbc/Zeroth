//! Folding one streamed reply event into `App` and the terminal's scrollback.
//!
//! [`Session::on_stream_event`] is the counterpart to `App::on_key`: where that
//! turns a key press into a decision, this turns a backend event into committed
//! rows. It returns whether the stream just **ended**, so the loop knows to run
//! the turn-end dispatch.
//!
//! Three shapes repeat through the match, and they are the invariants:
//!
//! - **Flush before you interleave.** Anything that isn't text — a tool batch, a
//!   tool start, an agent group — first finalises the run of assistant text
//!   before it (`App::flush_streaming_segment`), so it slots *after* that text in
//!   scrollback and history alike (invariant 4).
//! - **Reseat before you commit.** A resolution collapses the streaming strip, so
//!   the viewport is reseated to the height the next draw will use *before* the
//!   lines are queued — otherwise the box rises off the bottom and leaves blank
//!   rows beneath it (invariant 3).
//! - **A notice settles where the model read it.** A background completion's
//!   cell is held until the agent announces it took the note
//!   (`StreamEvent::NoticeDelivered`, [`Session::settle_delivered_notice`]) —
//!   the next round boundary, right after the round's tool results — so a shell
//!   a command just killed reports right after that command's cell, and a note
//!   that landed while the model was generating a call reports *after* that
//!   call, where the model heard it. Tool boundaries are no settle points:
//!   settling there put such a note in front of the call it never informed
//!   (`docs/tools/background.md`).
//!
//! Committing is gated throughout on [`Session::commits_allowed`]: `App`
//! records regardless. Under an alternate-screen overlay the commits merely
//! queue (the return's draw flushes them); only an open agent session view
//! defers to a history rebuild (invariant 4).

use ratatui::text::Line;

use zeroth::app::{
    App, CONNECTION_LOST_NOTICE, Role, ToastKind, ToolPlacement, ToolStatus, View, group_kind,
};
use zeroth::session::RequestUsage;
use zeroth::stream::{StreamEvent, ToolRun};
use zeroth::ui;

use super::Session;

/// A backend tool result. The model-facing text can differ from what the
/// tool cell displays, so keep both values through the recorder.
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
    /// Update the conversation and decide where the settled record belongs,
    /// even when no terminal is attached. A stale or duplicate result must
    /// not re-place the last recorded tool.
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
    /// Apply one streamed reply event, committing finished lines to scrollback in
    /// the conversation view. Returns whether the stream just **ended**
    /// (`StreamDone`/`Error`), so the caller can run the turn-end dispatch. The
    /// commit work mirrors how a resize repaints the same items from history.
    pub(crate) fn on_stream_event(&mut self, event: StreamEvent) -> bool {
        // Where the reply attempt now streaming began — what a `Retrying`
        // withdraws back to (docs/providers/offline.md *A connection lost mid-reply*).
        // Every event, before it is folded.
        self.conversation.app.track_attempt(&event);
        let width = self.screen.screen().width;
        let committing = self.commits_allowed();
        match event {
            StreamEvent::AgentBatch { background, agents } => {
                // The model launched a group of subagents: finalise the text
                // before them (the ToolBatch dance), then seed the roster + the
                // live group cell. No scrollback commit — the cell is live
                // until the group resolves. See docs/agents/agent-tool.md. A launch
                // is no read: the open read/search group closes ahead of it
                // (docs/ui/tool-groups.md).
                self.close_tool_group(committing, width);
                self.flush_segment(committing, width);
                self.view.render.reset();
                self.conversation.app.start_agent_group(background, &agents);
                // The delayed Ctrl+B hint clock — a foreground group can be moved
                // to the background like a running command (docs/tools/background.md).
                if !background {
                    self.conversation.clocks.command_start = Some(std::time::Instant::now());
                }
                false
            }
            StreamEvent::AgentGroupDone { background, agents } => {
                // The group resolved: record the tree cell and commit it — a tool
                // resolution boundary like ToolEnd (the caller drained the agent
                // channel first, so the roster snapshots are final). See
                // docs/agents/agent-tool.md.
                // Its launch closed any open read/search group already; this
                // close keeps the tree cell's record and commit together even
                // so (docs/ui/tool-groups.md).
                self.close_tool_group(committing, width);
                let group = self
                    .conversation
                    .app
                    .finish_agent_group(background, &agents);
                if committing {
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
                // A chunk with no newline cannot complete a source line, so it
                // cannot commit anything to scrollback: the incremental
                // renderer has only the growing tail to look at, and the draw
                // path previews that. Skip its per-chunk `commit` scan; a
                // chunk that does carry a newline still flushes the lines it
                // completed. (`flush_segment` commits the final tail.)
                let may_commit = chunk.contains('\n');
                self.conversation.app.push_chunk(&chunk);
                // A reply that says something ends the open read/search group
                // — its line lands above the reply's first row. Whitespace
                // records nothing, so it ends nothing (docs/ui/tool-groups.md).
                if self
                    .conversation
                    .app
                    .streaming_text()
                    .is_some_and(|text| !text.trim().is_empty())
                {
                    self.close_tool_group(committing, width);
                }
                if may_commit
                    && committing
                    && let Some(text) = self.conversation.app.streaming_text()
                {
                    let lines = self.view.render.commit(text, width);
                    self.screen.insert_before(lines);
                }
                false
            }
            StreamEvent::RoundCalls(calls) => {
                // The round's wire identity (docs/providers/prompt-caching.md): opened
                // before its cells arrive, so each record they resolve into
                // is stamped with the provider's id. No paint of its own.
                self.conversation.app.open_round(calls);
                false
            }
            StreamEvent::ToolBatch(items) => {
                // The model requested a batch of tool calls. Finalise the
                // assistant text before them (so they slot after it in
                // scrollback), then register the whole batch as `Waiting` in the
                // live region — every call shows at once, the ones not yet
                // running as `⎿ Waiting…`. No scrollback commit: the batch is
                // live-only until each call ends. The subsequent per-call
                // ToolStart flips its front `Waiting` to `Running`. See
                // `docs/tools/parallel-tools.md`.
                self.flush_segment(committing, width);
                self.view.render.reset();
                self.conversation.app.start_tool_batch(&items);
                // A batch led by a call that is no read closes the open
                // read/search group; one led by a read joins it
                // (docs/ui/tool-groups.md).
                self.close_group_unless_the_front_reads(committing, width);
                false
            }
            StreamEvent::ToolStart {
                call_id,
                name,
                args,
                arguments,
                ..
            } => {
                // Finalise the current run of assistant text so the tool slots
                // after it in scrollback, then show the tool running (pulsing
                // grey) in the live region until its ToolEnd arrives. The flush
                // always runs (it records history); only the commit is
                // view-gated. For a batched call the flush already ran on
                // ToolBatch (the buffer is empty, so this is a no-op) and
                // `start_tool` flips the front `Waiting` to `Running`; a lone
                // call (dummy/shell, no batch) pushes a fresh running call.
                self.flush_segment(committing, width);
                self.view.render.reset();
                self.conversation.app.start_tool_for(
                    call_id.as_deref(),
                    &name,
                    &args,
                    arguments.as_deref(),
                );
                // A call that is no read closes the open read/search group
                // before it runs, so the group's line sits above its cell
                // (docs/ui/tool-groups.md).
                self.close_group_unless_the_front_reads(committing, width);
                // Start this command's own clock — the delayed Ctrl+B hint waits
                // on it, so a fast command never flashes the hint (a model tool
                // that starts deep into a turn can't inherit the turn's elapsed).
                // A batch's second worker does not restart it: its calls began
                // together, and the clock is the batch's own elapsed.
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
                committing,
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
                committing,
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
                committing,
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
                committing,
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
                // A task tool call resolved (docs/tools/task-tools.md): finalise
                // the text before it — each round's narration becomes its own
                // `●` bullet, the ToolBatch dance. Then record: the hidden
                // history record appends, the checklist snapshot installs,
                // and the strip re-renders on the scheduled frame. **No
                // scrollback commit** — the call has no cell; the checklist
                // under the status line is its whole display.
                self.flush_segment(committing, width);
                self.view.render.reset();
                self.conversation
                    .app
                    .record_task_call(&name, &args, &arguments, &output, ok, tasks);
                false
            }
            StreamEvent::ToolOutput { call_id, chunk } => {
                // Live tool output: append it to the running call so the live cell
                // tails it (docs/ui/tool-streaming.md). No scrollback commit — the
                // tail is live-only until the ToolEnd commits the finished cell;
                // the next draw tick repaints the preview with the grown output.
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
                // A command's output as it builds up: settled text appends,
                // the live rows replace the last ones — a progress bar
                // redraws in place (docs/tools/interactive-shell.md). Live-only,
                // like ToolOutput.
                self.conversation
                    .app
                    .push_tool_screen_for(call_id.as_deref(), &settled, &live);
                false
            }
            StreamEvent::ToolTitle { call_id, title } => {
                // The executor's refined header — a `bash_session` call's
                // session command beside its keys.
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
                // A lifecycle hook injected conversation text mid-turn, or
                // said something its cell shows (docs/tools/hooks.md *The hook-run
                // cell*): finalise the assistant run before it — invariant
                // 4's flush-before-you-interleave, so the continuation that
                // may follow streams as its own message — then record the
                // note and commit its cell, the `● Ran 1 Stop hook` under
                // the reply. A compact turn's notes (PreCompact's
                // instructions) are ephemeral like its chunks: they reached
                // the summarization request, and their text must not enter
                // the conversation's own record — their cell alone does, the
                // compact hooks' trace above the `Context compacted` line.
                if self.conversation.app.is_compacting() {
                    if report.is_some() {
                        self.commit_hook_note(&label, "", report, committing, width);
                    }
                } else {
                    self.flush_segment(committing, width);
                    self.view.render.reset();
                    self.commit_hook_note(&label, &text, report, committing, width);
                }
                false
            }
            StreamEvent::Steered { text } => {
                // The running turn reached a round boundary and took a message
                // the user queued into it (docs/input/queue.md). The model has it
                // now, so it stops being a pending row above the box and
                // becomes a real user bubble: `deliver_steered` finalises the
                // assistant run ahead of it — invariant 4's
                // flush-before-you-interleave — records the message and counts
                // it into the turn's `↑` tally.
                //
                // Never a compact turn: `App::turn_steerable` refuses one, so
                // nothing was ever queued against it to take. The bubble ends
                // the open read/search group (docs/ui/tool-groups.md).
                self.flush_segment(committing, width);
                self.close_tool_group(committing, width);
                self.view.render.reset();
                self.conversation.app.deliver_steered(&text);
                if committing {
                    // The strip loses the pending row as the bubble lands, so
                    // reseat before committing (invariant 3).
                    let height = self.live_region_height();
                    self.screen.set_view_height(height);
                    self.screen
                        .insert_before(ui::message_lines(Role::User, &text, width));
                    self.screen.insert_before(vec![Line::default()]);
                }
                false
            }
            StreamEvent::NoticeDelivered { seq } => {
                // The running turn took a background notice off the board at
                // a round boundary (docs/tools/background.md): the model reads it in
                // the request now going out, right after the previous round's
                // tool results — so its held cell settles here, and history,
                // scrollback and every later turn's context agree with the
                // wire. `Steered`'s dance: finalise the assistant run ahead of
                // it first (invariant 4's flush-before-you-interleave — a
                // no-op at a round top, which a tool resolution already
                // flushed, but a Stop hook's continuation round opens on the
                // reply it just streamed).
                //
                // Never inside a `/compact` turn's record: settled now, the
                // cell would sit in front of the marker and be compacted away
                // with everything else. It stays held and settles after the
                // marker at the turn's end, so the next context still carries
                // it (the HookNote rule).
                if !self.conversation.app.is_compacting() {
                    self.flush_segment(committing, width);
                    self.view.render.reset();
                    self.settle_delivered_notice(seq);
                }
                false
            }
            StreamEvent::PromptBlocked { reason } => {
                // A UserPromptSubmit hook refused the prompt before the first
                // request (docs/tools/hooks.md): the turn is over. Tear it down and
                // roll the submission back out of history with a red notice —
                // Claude Code's "erased from context, shown to the user".
                self.prompt_blocked(&reason);
                true
            }
            StreamEvent::ToolNote { call_id, note } => {
                // The auto mode classifier allowed the running call: keep the
                // provenance note on it so the resolved cell appends the dim
                // `⎿ Allowed by auto mode classifier` row (docs/state/permissions.md).
                // No commit — the note rides the call into its ToolEnd.
                self.conversation
                    .app
                    .set_tool_note_for(call_id.as_deref(), &note);
                false
            }
            StreamEvent::Permission(request) => {
                // A tool is waiting on the user: raise the inline prompt (which
                // stashes the composer draft) — the backend thread is parked on
                // the gate until an `Action::ResolvePermission` answers it.
                // Nothing is committed: the prompt is live-only, and no call has
                // started. See docs/state/permissions.md. A main-turn call that is
                // no read will close the open read/search group when it
                // resolves either way, so the group's line commits now, above
                // the question; a read being asked about keeps it open, shown
                // at rest over the prompt (docs/ui/tool-groups.md).
                if request.agent_id.is_none() {
                    self.close_group_unless_the_front_reads(committing, width);
                }
                self.conversation.app.open_permission(request);
                false
            }
            StreamEvent::AskUser(request) => {
                // The model is asking the user questions: raise the inline
                // modal (which stashes the composer draft) — the backend
                // thread is parked on the ask gate until an
                // `Action::ResolveAsk` answers it — or, with the user away,
                // the idle clock the next draw starts runs out and resolves
                // it unanswered. See docs/tools/ask.md.
                self.conversation.app.open_ask(request);
                false
            }
            StreamEvent::ThinkingStart => {
                // Phase boundary: start the thinking clock so the status line
                // shows `Thinking for Ns`. The thought itself never commits
                // (it is live-only) — but with the display on, open the
                // reasoning buffer so the strip previews the chain-of-thought
                // as it streams (docs/ui/thinking-stream.md).
                self.conversation.clocks.thinking_start = Some(std::time::Instant::now());
                // The `/settings` **Hide thinking** knob, read per phase — so
                // flipping it mid-session takes effect on the very next one
                // (docs/state/settings.md).
                if self.conversation.app.settings().show_thinking() {
                    // Flush before you interleave (the module's first rule):
                    // the live block is a cell like a tool's, so the run of
                    // assistant text before it is finalised **here**, as the
                    // block goes up. That spacer is the blank row the
                    // `● Thinking…` header sits under — without it the header
                    // butted against the paragraph that was still streaming
                    // (the reported bug) and then jolted down a row when the
                    // phase collapsed and `settle_reasoning` flushed instead.
                    // Gated on the display: a hidden phase shows nothing, so
                    // it must not split the reply. A shown phase that ends up
                    // with no text still leaves the split — but the header was
                    // on screen, so the break is honest, and the real backend
                    // only ever opens a phase holding a reasoning delta
                    // (`llm::backend`).
                    self.flush_segment(committing, width);
                    self.view.render.reset();
                    self.conversation.app.begin_reasoning();
                }
                false
            }
            StreamEvent::ThinkingChunk(chunk) => {
                // Reasoning delta: counted into the token tally, and — while a
                // phase is open — accumulated for the live block. Never
                // committed: only the collapsed cell at the phase's end is.
                self.conversation.app.push_thinking(&chunk);
                false
            }
            StreamEvent::ToolCallDelta(piece) => {
                // The model is generating a tool call: counted into the token
                // tally (like reasoning) so the status ticks while it
                // generates, and — for a `write` — previewed, the file
                // streaming into its live cell (docs/ui/write-streaming.md).
                // Never committed: the cell commits when the call resolves.
                //
                // Flush before you interleave (the module's first rule): the
                // piece that opens a previewed call puts a cell up, so the
                // run of text before it is finalised **now** — committed with
                // its withheld last line — and the cell sits under it, under
                // the blank spacer the committed cell will keep.
                if self.conversation.app.push_tool_call_fragment(&piece) {
                    self.flush_segment(committing, width);
                    self.view.render.reset();
                }
                // A `write` is no read — but one into the scratchpad is part
                // of the group (docs/ui/tool-groups.md *Scratchpad edits*), so
                // the group closes above the write's cell only once its path
                // says it writes somewhere else.
                if self.conversation.app.draft_ends_group() {
                    self.close_tool_group(committing, width);
                }
                false
            }
            StreamEvent::ThinkingEnd => {
                // The phase is over: collapse the live block into the
                // committed `Thought for … · … tokens` cell. It lands here,
                // before the round's reply text or tool calls exist, which is
                // what puts it ahead of them in scrollback and history alike
                // (docs/ui/thinking-stream.md).
                self.settle_reasoning();
                false
            }
            StreamEvent::StreamDone => self.on_stream_done(committing, width),
            StreamEvent::Retrying { attempt, max } => {
                // A failed request is being retried — before any content
                // streamed, or after its connection was lost under the reply.
                // The failed attempt is void (docs/providers/offline.md *A connection
                // lost mid-reply*): what it streamed is withdrawn before the
                // next attempt's first byte — a phase it opened goes without
                // settling, so its clock stops, and rows it had committed are
                // rebuilt away — then the retry shows live in the status line.
                let shown = self.view.render.has_committed();
                let withdrawn = self.conversation.app.withdraw_attempt();
                self.view.render.reset();
                self.conversation.clocks.thinking_start = None;
                self.conversation.app.set_retry(attempt, max);
                // Said only where it was seen: inside an agent's session view
                // the main reply is not on screen, and a toast there would
                // blame the agent's (`tui::agent` says so for its own). Raised
                // before the rebuild below, which paints the live region at
                // once — so the frame that takes the text away says why.
                if withdrawn.anything() && self.conversation.app.overlays.agent_view.is_none() {
                    self.toast(CONNECTION_LOST_NOTICE, ToastKind::Info);
                }
                if shown || withdrawn.records > 0 {
                    self.retract_withdrawn_rows();
                }
                false
            }
            StreamEvent::Offline { host, attempts } => {
                // No connection could be made and the backend is waiting for
                // one, re-sending the request every few seconds for as long
                // as that takes (docs/providers/offline.md). Live only: the status line
                // wears `Waiting for internet…` over the row naming the host,
                // off the turn clock this draw tick already injects — nothing
                // commits, and the next content takes it down.
                self.conversation.app.set_offline(&host, attempts);
                false
            }
            StreamEvent::Usage(usage) => {
                // The round's real usage frame: snap the live tally from the
                // app-side estimate to the provider's own accounting (cache
                // detail included). Live — the turn summary commits the total
                // at StreamDone (docs/providers/prompt-caching.md) — and recorded: the
                // request's own `usage` line, where it finished, among the
                // items recorded so far (docs/state/rollout-records.md).
                self.conversation.app.apply_usage(&usage);
                self.conversation.recorder.record_usage(RequestUsage {
                    after: self.conversation.app.conversation.history.len(),
                    usage,
                    agent: None,
                    // A summarization request says so: it is part of no
                    // turn's `summary` (its marker lands at StreamDone, so
                    // the turn is still compacting here).
                    compact: self.conversation.app.is_compacting(),
                });
                false
            }
            StreamEvent::Error(message) => {
                // A phase still open when the backend died keeps what streamed
                // — settled first, so its cell sits ahead of the partial reply
                // and the red notice (docs/ui/thinking-stream.md).
                self.settle_reasoning();
                // …and the open read/search group closes on what it held, the
                // settled thought included, above the failure's remains
                // (docs/ui/tool-groups.md).
                self.close_tool_group(committing, width);
                // The failure takes a live foreground agent group down with it
                // (`App::resolve_live_agent_group` interrupts every member),
                // and one of those members may be the conversation on screen —
                // a settle that carries no event of its own, so the session
                // view's pre-fold work has to run here (`docs/agents/agent-view-streaming.md`).
                let owed = self.begin_turn_agent_settle(width);
                // The running command's clock, read now: a headless run draws
                // no frame to have injected it (docs/state/rollout-records.md).
                self.conversation.app.set_command_elapsed(
                    self.conversation
                        .clocks
                        .command_start
                        .map(|start| start.elapsed()),
                );
                let failed = self.conversation.app.fail_stream(&message);
                self.finish_turn_agent_settle(owed, width);
                if let Some(failure) = failed {
                    // The herdr pane shows the turn as needing attention, not
                    // finished, until the user moves past it (docs/architecture/herdr.md).
                    self.herdr_turn_failed(&failure.error);
                    // A live agent group died with the turn: its subagent threads
                    // keep running unless killed here (the backend thread that
                    // owned the wait loop is gone). Idempotent for agents the
                    // backend already resolved. See docs/agents/agent-tool.md.
                    if let Some(group) = &failure.agents {
                        for entry in &group.agents {
                            let _ = self.conversation.agent_registry.kill(&entry.id);
                        }
                    }
                    if committing {
                        // Flush whatever streamed before the failure, then the
                        // tool the error killed mid-run (resolved red), then the
                        // red error notice — the Esc interrupt's exact commit
                        // shape.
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

    /// Present the record after the reply reducer has applied it. A tool
    /// event never ends the enclosing turn.
    fn settle_tool_event(
        &mut self,
        settlement: ToolSettlement<'_>,
        committing: bool,
        width: u16,
    ) -> bool {
        if let Some(placement) = settlement.record(&mut self.conversation.app) {
            self.present_tool_cell(placement, committing, width);
        }
        self.conversation.stop_command_clock_if_idle();
        false
    }

    /// The `StreamDone` arm: a `/compact` turn's quiet end, else the final reply
    /// text, the held completions, and the `Done for Ns` summary — in that order,
    /// which is what keeps a late completion's notice *above* the summary.
    fn on_stream_done(&mut self, committing: bool, width: u16) -> bool {
        // The turn's end closes the open read/search group above whatever
        // closes the turn (docs/ui/tool-groups.md).
        self.close_tool_group(committing, width);
        // A /compact turn's end (docs/architecture/compact.md): the marker is appended here
        // (an append — the loop-bottom recorder sync writes it, the checkpoint
        // keys stay valid) and nothing streamed to the transcript, so there is no
        // final text and no Done-for-Ns summary — the `● Context compacted` cell
        // is the record. dispatch_after_turn then snapshots + drains the queue
        // like any turn end, so a batch queued mid-compact goes out over the
        // freshly compacted context. The turn's wall-clock rides the marker so
        // the cell shows how long the compaction worked.
        if let Some(compaction) = self.conversation.app.finish_compact(
            self.conversation
                .clocks
                .turn_start
                .map_or(0, |start| start.elapsed().as_secs()),
        ) {
            if committing {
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
        let final_text = self.conversation.app.finish_stream();
        let elapsed = self
            .conversation
            .clocks
            .turn_start
            .map_or(0, |start| start.elapsed().as_secs());
        // Clear the status and BUILD the summary, but don't record it yet: a
        // background completion no agent read (a shell that finished during
        // this final text, with no round after it to take its note) must land
        // its notice ABOVE the "Done for Ns" summary — after the reply it
        // never informed, where the next turn's context will carry it — in
        // both history and scrollback (invariant 3). So the order is: reseat
        // to idle (the status is now cleared), commit the final reply, settle
        // the held completions, THEN record + commit the summary. The common
        // case (nothing pending) is unchanged — `settle_bg_completions` is
        // then a no-op. See `docs/tools/background.md`.
        let summary = self.conversation.app.take_turn_summary(elapsed);
        if committing {
            // The reply just ended, so the streaming strip (preview + gap +
            // status, drawn *above* the box) is gone. Reseat the viewport to its
            // idle height *before* committing so the final reply line and the
            // "Done for Ns" summary replace the strip's rows in place and the box
            // stays flush at the bottom (instead of rising and leaving blank rows
            // beneath it).
            let height = self.live_region_height();
            self.screen.set_view_height(height);
            if let Some(text) = final_text {
                self.screen
                    .insert_before(self.view.render.finish(&text, width));
                self.screen.insert_before(vec![Line::default()]); // blank spacer
            }
        }
        // Settle before recording the summary — history-gated commit inside
        // (invariant 4), so the notice sits above the summary either way.
        self.settle_bg_completions();
        if let Some(summary) = summary {
            self.commit_turn_summary(summary);
        }
        self.view.render.reset();
        self.conversation.clocks.end_turn();
        true
    }

    /// Close an open thinking phase: stop the thinking clock, record the phase
    /// as a [`zeroth_model::types::Reasoning`] item, and commit its collapsed
    /// `Thought for … · … tokens` cell — the live block that was previewing
    /// it goes with it (`docs/ui/thinking-stream.md`).
    ///
    /// The one settle helper, called from all three places a phase can end: its
    /// own `ThinkingEnd`, an Esc interrupt, and a backend error. Calling it
    /// *before* those two record anything of their own is what keeps the thought
    /// ahead of the partial reply it preceded.
    ///
    /// A no-op when no phase is open (the display is off, or the phase produced
    /// no text) — so the sites need no condition of their own.
    ///
    /// Two of the module's three shapes apply. **Flush before you interleave**:
    /// a model can reason *after* it has begun answering, so the run of
    /// assistant text before the phase is finalised first
    /// (`App::flush_streaming_segment`, the `ToolStart` dance) — otherwise the
    /// cell splices itself into the paragraph that was streaming, and `history`
    /// (where the thought is appended now) disagrees with scrollback (where the
    /// text came first), so a resize repaint would reorder them (invariant 4).
    /// And **reseat before you commit**: the strip loses the live block's rows
    /// as the cell commits, so the box must not rise off the bottom
    /// (invariant 3).
    pub(crate) fn settle_reasoning(&mut self) {
        let secs = self
            .conversation
            .clocks
            .thinking_start
            .map_or(0, |start| start.elapsed().as_secs());
        self.conversation.clocks.thinking_start = None;
        // Nothing was thought — no phase open (the display is off), or one that
        // streamed no text. Drop it and leave the reply alone: flushing its
        // segment would split the paragraph in two for a cell that will never
        // be recorded.
        if self
            .conversation
            .app
            .reasoning()
            .is_none_or(|text| text.trim().is_empty())
        {
            self.conversation.app.finish_reasoning(secs);
            return;
        }
        let width = self.screen.screen().width;
        let committing = self.commits_allowed();
        // The text before the phase becomes its own history message, so the
        // thought slots after it in scrollback and history alike. Normally
        // already done — the `ThinkingStart` arm flushes as the live block
        // goes up, so the header and the settled cell share one spacer — and
        // a no-op anyway for the common case (a model that reasons before it
        // answers). It stays because this is also the settle point for an
        // Esc/error mid-phase, and for a phase whose block never showed.
        self.flush_segment(committing, width);
        self.view.render.reset();
        let Some(reasoning) = self.conversation.app.finish_reasoning(secs) else {
            return;
        };
        // A thought settled inside an open read/search group is held with it:
        // part of the work its line stands for, which commits alone when the
        // group closes — the thought shows only in Ctrl+O
        // (docs/ui/tool-groups.md *Thoughts*).
        if self.conversation.app.tool_group_range().is_some() {
            return;
        }
        if committing {
            let height = self.live_region_height();
            self.screen.set_view_height(height);
            self.screen
                .insert_before(ui::reasoning_lines(&reasoning, width));
            self.screen.insert_before(vec![Line::default()]);
        }
    }

    /// Finalise the run of assistant text before an interleaved cell, so it slots
    /// after that text in scrollback and history alike. The flush **always** runs
    /// (it records history); only the commit is view-gated. A no-op when the
    /// buffer is already empty — which is the common case for a batched call,
    /// whose batch event flushed first.
    fn flush_segment(&mut self, committing: bool, width: u16) {
        // Text is no part of an open read/search group: the group closes
        // before the text is recorded behind it (docs/ui/tool-groups.md).
        if self
            .conversation
            .app
            .streaming_text()
            .is_some_and(|text| !text.trim().is_empty())
        {
            self.close_tool_group(committing, width);
        }
        if let Some(segment) = self.conversation.app.flush_streaming_segment()
            && committing
        {
            self.screen
                .insert_before(self.view.render.finish(&segment, width));
            self.screen.insert_before(vec![Line::default()]);
        }
    }
}

impl Session<'_> {
    /// Close the open read/search group unless the live queue's front call is
    /// itself a read, search or listing that will join it
    /// (`docs/ui/tool-groups.md`) — what a batch announcement, a call's start and
    /// a main-turn permission prompt each decide. With no call queued at all
    /// the group closes: whatever comes next is no read.
    fn close_group_unless_the_front_reads(&mut self, committing: bool, width: u16) {
        let joins = self
            .conversation
            .app
            .tool_queue()
            .front()
            .is_some_and(|call| group_kind(call, self.conversation.app.path_display()).is_some());
        if !joins {
            self.close_tool_group(committing, width);
        }
    }

    /// The reply channel's branch: fold one event in, keeping the subagent
    /// bookkeeping around it in step, and run the turn-end dispatch when the
    /// stream resolved.
    ///
    /// Draining the subagent channel first is what makes a group's resolution
    /// correct: the members' terminal events were enqueued there *before* the
    /// backend sent the resolution, so taking them first is what makes the roster
    /// snapshots the recorded group entries are built from final
    /// (`docs/agents/agent-tool.md`).
    pub(crate) fn on_reply_event(&mut self, event: StreamEvent) {
        // A launched agent group: start each member's runtime clock (the boundary
        // owns the clocks — docs/agents/agent-tool.md).
        if let StreamEvent::AgentBatch { agents, .. } = &event {
            for spec in agents {
                self.conversation
                    .agent_clocks
                    .insert(spec.id.clone(), std::time::Instant::now());
            }
        }
        let group_done_ids: Option<Vec<String>> =
            if let StreamEvent::AgentGroupDone { agents, background } = &event {
                (!background).then(|| agents.iter().map(|a| a.id.clone()).collect())
            } else {
                None
            };
        if matches!(&event, StreamEvent::AgentGroupDone { .. }) {
            self.drain_agent_events();
        }
        let resolved = self.on_stream_event(event);
        // A foreground group's members are settled now — arm their linger sweeps
        // (a background group's keep running).
        if let Some(ids) = group_done_ids {
            self.conversation.settle_group_members(ids);
        }
        if resolved {
            // The stream ended. Settle any background completions still held
            // (most settle earlier, where the agent read their notes — this
            // catches the ones no round took), then send the next queued batch as
            // the following turn — Enter messages batch into one turn, while
            // Tab-opened follow-up batches each flush at their own turn-end, so
            // they iterate in order; with nothing queued, a model-launched
            // completion the agent never heard about (its note untaken on the
            // board) dispatches the automatic follow-up turn instead
            // (docs/tools/background.md). This runs under the Ctrl+O overlay too
            // (codex's queue drains at turn end regardless of its Ctrl+T view,
            // the transcript following along): dispatching records history and
            // *queues* the user bubbles — `term` never flushes pending lines
            // into the alternate screen; the return's draw flushes them — so
            // invariant 4 holds.
            self.dispatch_after_turn();
        }
        if resolved {
            self.frame.schedule_frame();
        } else {
            // Coalesce streamed chunks into the status cadence (~30 fps)
            // instead of one draw per chunk: a 50 chunk/s model otherwise
            // renders ~50 frames/s for the same text. A keystroke still pulls
            // the pending frame forward through the scheduler's urgent path,
            // and the turn's final event draws at once.
            self.frame
                .schedule_frame_in(std::time::Duration::from_millis(80));
        }
    }
}

impl Session<'_> {
    /// A `UserPromptSubmit` hook blocked the prompt (`docs/tools/hooks.md`): roll
    /// the submission back ([`zeroth::app::App::block_prompt`] — the
    /// message out of history and back into the composer, the red
    /// reason-only notice recorded) and purge-repaint so the echoed `❯`
    /// message leaves the screen and the scrollback alike; the loop-bottom
    /// `recorder.sync` sees history shrink and rewrites the rollout without
    /// it. The caller returns `true` from the event arm, so
    /// `dispatch_after_turn` still snapshots and drains the queue.
    fn prompt_blocked(&mut self, reason: &str) {
        self.conversation.app.block_prompt(reason);
        self.view.render.reset();
        self.conversation.clocks.command_start = None;
        // The hook answers on the backend thread, so the block can land while
        // an alternate-screen overlay covers the inline view (the user hit
        // Ctrl+O right after Enter): a reflow now would write onto the alt
        // screen, so defer — the flag makes the overlay's return take the
        // purge-rebuild this rollback needs (history shrank).
        if self.conversation.app.nav.view != zeroth::app::View::Conversation {
            self.overlay_resized = true;
            return;
        }
        // Best-effort like every mid-event repaint: a failed write means the
        // terminal is gone, and the next draw tick repaints anyway.
        let _ = self.repaint_conversation();
    }

    /// A withdrawn reply attempt had reached scrollback — its committed lines,
    /// a run of its text finalised before a phase, a thought it settled — and
    /// history no longer holds any of it: rebuild the conversation from
    /// history, the purge every rewind takes, so the screen agrees with it
    /// (`docs/providers/offline.md` *A connection lost mid-reply*). Under an
    /// alternate-screen overlay the rebuild waits for the return (the purge
    /// drops the queued commits the attempt left), and with an agent session
    /// view open the main conversation is not on screen at all — leaving the
    /// view rebuilds it.
    fn retract_withdrawn_rows(&mut self) {
        if self.conversation.app.nav.view != View::Conversation {
            self.overlay_resized = true;
            return;
        }
        if self.conversation.app.overlays.agent_view.is_some() {
            return;
        }
        // Best-effort, `prompt_blocked`'s rule.
        let _ = self.repaint_conversation();
    }
}

impl super::conversation::Conversation {
    /// Stop the per-command clock once no call is still `Running`: a batch's
    /// other cells keep it counting after one resolves, and the delayed
    /// Ctrl+B hint keeps waiting on the batch's own elapsed.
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
