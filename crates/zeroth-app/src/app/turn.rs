//! A turn's life: opening the stream, feeding it, ending it (or cutting it
//! short), the live status tally, and the `Done for Ns` receipt committed
//! afterwards. Related notes live in `docs/ui/status-indicator.md` and
//! `docs/input/interrupt.md`.

use super::*;

/// Status verb worn by a `!` shell turn. Unlike the rotating AI verbs in
/// [`STATUS_VERBS`] this one never changes: the line simply reads
/// `Running…`. The same word serves as the (unrendered) past tense, because a
/// shell turn is closed by its output cell rather than a receipt —
/// [`App::end_turn`] answers `None` for it. See `docs/input/shell-command.md`.
pub const SHELL_VERB: &str = "Running";

/// Red terminal line written when the user presses Esc during a turn, minus
/// the `/feedback` hint that used to trail it. It goes in as a
/// [`Role::Error`] message, exactly like a provider failure, and the turn's
/// receipt (`Worked for 8s · ≈24.3k tokens`) is committed beneath it. See
/// `docs/input/interrupt.md`.
pub const INTERRUPT_NOTICE: &str =
    "Conversation interrupted - tell the model what to do differently.";

/// Toast shown when a retry has to throw away a reply the user could already
/// see: the connection dropped underneath it and the request is being issued
/// again ([`App::withdraw_attempt`], `docs/providers/offline.md`, section
/// *A connection lost mid-reply*). The toast explains where the text went;
/// the amber `retrying {n}/{max}` in the status line explains what happens
/// next. It is a toast and not a history line — once new text arrives there
/// is nothing worth keeping.
pub const CONNECTION_LOST_NOTICE: &str = "Connection lost mid-reply — starting it over";

/// Build a status object for a turn that is just starting.
fn open_status(
    verb: &'static str,
    done_verb: &'static str,
    rotates_from: Option<usize>,
    shell: bool,
) -> TurnStatus {
    TurnStatus {
        verb,
        done_verb,
        rotates_from,
        tokens: 0,
        arrow: TokenArrow::Down,
        elapsed: Duration::ZERO,
        thinking: None,
        shell,
        retry: None,
        offline: None,
        tip: None,
    }
}

impl App {
    /// Close the assistant text accumulated so far as one history message, so
    /// that a tool call arriving next is ordered after it, then leave a fresh
    /// empty buffer for whatever follows. The stream itself stays open.
    ///
    /// Returns the closed segment, or `None` when the buffer held nothing
    /// worth keeping.
    pub fn flush_streaming_segment(&mut self) -> Option<String> {
        let buffer = self.turn.streaming.as_mut()?;
        // Whitespace alone (a model writing `\n\n` in front of a tool call)
        // must not become a message: once trailing blanks are trimmed the
        // rendering is zero rows (`ui::assistant_lines`), and a repaint would
        // grow a `● ` bullet the live view never showed.
        if buffer.trim().is_empty() {
            buffer.clear(); // still Some("") — the stream remains open
            return None;
        }
        let segment = std::mem::take(buffer); // still Some("") afterwards
        self.record_message(Role::Assistant, segment.clone());
        Some(segment)
    }

    /// Append a context note injected by a hook (`docs/tools/hooks.md`). The
    /// resulting [`HistoryItem::HookNote`] carries both the hooks' report cell
    /// and the text that later requests replay. The event loop flushes any
    /// streaming segment first, so the note lands after the finalized text
    /// and before the next streamed content. This only appends — history is
    /// never rewritten here, and `history_generation` stays untouched.
    pub fn record_hook_note(
        &mut self,
        label: &str,
        text: &str,
        report: Option<zeroth_model::hooks::HookReport>,
    ) {
        let timestamp = self.now_stamp();
        let note = crate::app::HookNote {
            label: label.to_string(),
            text: text.to_string(),
            report,
            timestamp,
        };
        self.conversation.history.push(HistoryItem::HookNote(note));
    }

    /// Start a reply: install an empty streaming buffer (so the live region
    /// already shows the assistant before the first byte) and open the live
    /// status on the next rotating verb with a zeroed tally.
    pub fn begin_stream(&mut self) {
        self.turn.streaming = Some(String::new());
        // This turn has not been handed steering yet (docs/input/queue.md).
        self.steered_this_turn = false;
        // A round announced during the previous turn must not stamp this one.
        self.round = None;
        // Auto-compaction gets one attempt per real user turn
        // (docs/architecture/compact.md), so re-arm it here.
        self.auto_compact_blocked = false;
        // Begin with the one-row preview; the boundary injects the true row
        // count on every frame (a table being formed makes it grow).
        self.stream_preview_rows = 1;
        self.reset_turn_usage();
        // Nothing from the previous turn may leak in: an abandoned thinking
        // buffer would preview under the new status
        // (docs/ui/thinking-stream.md), and a half-generated call likewise
        // (docs/ui/write-streaming.md).
        self.drop_turn_phases();
        // Continue the verb walk one step past the last one a line wore;
        // `set_status_times` advances it from there
        // (docs/ui/status-indicator.md).
        let start = self.verb_cursor;
        let chosen = StatusVerb::at(start);
        self.verb_cursor = start.wrapping_add(1);
        self.turn.status = Some(open_status(chosen.working, chosen.done, Some(start), false));
    }

    /// Run a `!` shell command as a turn, borrowing the ordinary AI turn
    /// machinery so the command gets the status strip, the spinner and timer,
    /// `esc to interrupt`, and the resize repaint (see
    /// `docs/input/shell-command.md`):
    ///
    /// - the command is recorded immediately as a [`Role::Shell`] header
    ///   (`! pwd`, drawn on the dark user-style line) — the top of the exec
    ///   cell, in history so a resize mid-run repaints it;
    /// - the streaming buffer is **empty** (a shell turn emits no assistant
    ///   text) — yet [`is_streaming`] still holds, so the strip is shown and
    ///   a mid-run Enter queues, while [`finish_stream`] records nothing;
    /// - the status uses the fixed [`SHELL_VERB`] (`Running…`) with the
    ///   `shell` flag, which makes [`end_turn`] skip the receipt — the cell
    ///   is the record;
    /// - the command runs as the **shell** tool, headerless, so its
    ///   `⎿ Running…` peek hangs right under the header and becomes the
    ///   `⎿ output` lines once the command completes.
    ///
    /// The boundary's runner then sends back a `ToolEnd`/`StreamDone` pair,
    /// which commits the cell through the usual paths.
    ///
    /// [`is_streaming`]: App::is_streaming
    /// [`finish_stream`]: App::finish_stream
    /// [`end_turn`]: App::end_turn
    pub fn begin_shell(&mut self, command: &str) {
        self.record_message(Role::Shell, command);
        self.turn.streaming = Some(String::new());
        // No usage (and no thinking) ever reaches a shell turn, but the
        // accumulators are still per-turn and reset here.
        self.reset_turn_usage();
        self.drop_turn_phases();
        self.turn.status = Some(open_status(SHELL_VERB, SHELL_VERB, None, true));
        self.start_tool(command, "", None);
        if let Some(tool) = self.turn.tool_queue.front_mut() {
            tool.shell = true;
        }
    }

    /// Add a streamed chunk to the reply being formed and grow the live token
    /// tally (arrow down, output arriving). Does nothing when no stream is
    /// open. During a `/compact` turn the chunk goes to the summary buffer
    /// instead, leaving the visible reply empty (the summary is never drawn)
    /// while the tally still climbs. See `docs/architecture/compact.md`.
    pub fn push_chunk(&mut self, chunk: &str) {
        if let Some(summary) = self.turn.compact_buffer.as_mut() {
            summary.push_str(chunk);
        } else if let Some(reply) = self.turn.streaming.as_mut() {
            reply.push_str(chunk);
        }
        if let Some(status) = self.turn.status.as_mut() {
            status.tokens += count_tokens(chunk);
            status.arrow = TokenArrow::Down;
            // Bytes arrived, so a retry or an offline wait just succeeded —
            // the live indicator comes down.
            status.recovered();
        }
    }

    /// The reply text gathered so far; `None` while idle.
    #[must_use]
    pub fn streaming_text(&self) -> Option<&str> {
        self.turn.streaming.as_deref()
    }

    /// Close the stream: return the final text segment (recording it in
    /// history) and clear the streaming state. Answers `None`, recording
    /// nothing, when the segment is empty (a turn that stopped right after a
    /// tool call) or when nothing was streaming at all.
    pub fn finish_stream(&mut self) -> Option<String> {
        // A call the round never finished creating stays out of history
        // (docs/ui/write-streaming.md).
        self.turn.tool_drafts.clear();
        let tail = self.turn.streaming.take()?;
        // Ending right after a tool call leaves no trailing text; a phantom
        // empty assistant message must not be recorded for it. Whitespace
        // alone counts as empty for the same reason as in
        // `flush_streaming_segment`: zero rendered rows, yet a stray `● `
        // bullet on repaint.
        if tail.trim().is_empty() {
            return None;
        }
        self.record_message(Role::Assistant, tail.clone());
        Some(tail)
    }

    /// Finish the turn: write its `"{done verb} for {elapsed_secs}s"` receipt
    /// into history (persisting it across a resize and listing it in the
    /// transcript) and clear the live status. Returns the [`TurnSummary`] for
    /// the loop to commit to scrollback, or `None` when no turn was running.
    /// Called from the boundary on `StreamDone`, right after [`finish_stream`]
    /// has flushed any final text.
    ///
    /// [`finish_stream`]: App::finish_stream
    pub fn end_turn(&mut self, elapsed_secs: u64) -> Option<TurnSummary> {
        let receipt = self.take_turn_summary(elapsed_secs)?;
        self.record_turn_summary(receipt.clone());
        Some(receipt)
    }

    /// Clear the live status and **build** the turn's receipt without
    /// recording it. The split from [`end_turn`](App::end_turn) lets the
    /// boundary settle a background completion that was pending at turn end
    /// **between** the two steps, so the completion notice lands above the
    /// `Done for Ns` line in both history and scrollback (invariant 3), just
    /// as a mid-turn tool boundary places it (`docs/tools/background.md`).
    /// Still clears the status and answers `None` for an idle composer or a
    /// `!` shell turn, whose cell is its own record
    /// (`docs/input/shell-command.md`).
    pub fn take_turn_summary(&mut self, elapsed_secs: u64) -> Option<TurnSummary> {
        let status = self.turn.status.take()?;
        // Without a usage frame from the turn's end, the gauge stands on the
        // estimate (folded in here) so it — and auto-compaction — keep
        // working; docs/architecture/token-estimate.md.
        self.refresh_context_used();
        if status.shell {
            return None;
        }
        // A completed turn's token count comes only from its usage frames;
        // nothing is guessed (docs/providers/prompt-caching.md).
        Some(self.turn_summary(&status, elapsed_secs, 0))
    }

    /// Build the receipt for a turn whose line was `status` and which lasted
    /// `elapsed_secs`. Both endings share this builder —
    /// [`take_turn_summary`](App::take_turn_summary) for a completed turn and
    /// [`interrupt_turn`](App::interrupt_turn) for an interrupt that is kept —
    /// and they differ only in the `estimated` share passed in: zero for a
    /// completed turn, the unfinished round's estimate for an interrupted one
    /// (`docs/input/interrupt.md`).
    fn turn_summary(
        &self,
        status: &TurnStatus,
        elapsed_secs: u64,
        estimated: usize,
    ) -> TurnSummary {
        // The background count feeds the `· {n} shells still running` suffix
        // (docs/tools/background.md). A shell that exited has already been
        // removed from `self.background` in `bg_exited`, so settling its
        // notice afterwards does not disturb this number.
        let shells = self.background.len();
        TurnSummary {
            cache_write: self.turn_usage_cache_write,
            cached: self.turn_usage_cached,
            // Real billed usage from `apply_usage`; 0 hides the clause when
            // the backend reported none (docs/providers/prompt-caching.md).
            tokens: self.turn_usage_tokens,
            estimated,
            shells,
            timestamp: self.now_stamp(),
            secs: elapsed_secs,
            verb: status.done_verb,
        }
    }

    /// Write a receipt built by [`take_turn_summary`](App::take_turn_summary),
    /// or handed back by [`interrupt_turn`](App::interrupt_turn), into
    /// history, so it survives a resize and appears in the transcript.
    pub fn record_turn_summary(&mut self, summary: TurnSummary) {
        self.conversation
            .history
            .push(HistoryItem::Summary(summary));
    }

    /// Close the active stream because the backend reported an error.
    ///
    /// Any non-empty partial reply becomes an assistant message; every live
    /// tool call — the running one plus each batch sibling still waiting
    /// behind it — is resolved as [`ToolStatus::Failed`] with
    /// [`ERROR_TOOL_OUTPUT`] (the stream contract permits `Error` in place of
    /// `StreamDone` while a `ToolEnd` is still owed; leaving one live would
    /// freeze a phantom in the preview strip, the transcript and a later
    /// turn's interrupt record, and dropping a sibling would lose a call the
    /// model made). The error itself is recorded as a [`Role::Error`]
    /// message, and the streaming state is cleared. Returns the
    /// [`StreamError`] for the event loop to flush to scrollback, or `None`
    /// when no reply was in progress. The stream-order twin of
    /// [`App::interrupt_turn`].
    pub fn fail_stream(&mut self, error: &str) -> Option<StreamError> {
        self.turn.tool_drafts.clear();
        let streamed = self.turn.streaming.take()?;
        // A half-written `/compact` summary dies with the request: the marker
        // is only laid down at StreamDone, so the old context remains
        // (docs/architecture/compact.md). A failed compaction also suppresses
        // the automatic re-trigger until the next real turn, since it would
        // fail identically in a tight loop.
        if self.turn.compact_buffer.take().is_some() {
            self.auto_compact_blocked = true;
        }
        let partial = if streamed.is_empty() {
            None
        } else {
            self.record_message(Role::Assistant, streamed.clone());
            Some(streamed)
        };
        // The running call and each `⎿ Waiting…` sibling: none will ever see
        // its ToolEnd now (docs/input/interrupt.md).
        let tools = self.fail_live_queue(
            ERROR_TOOL_OUTPUT,
            zeroth_kernel::stream::ToolErrorKind::BackendError,
        );
        // A live agent group dies with the turn. Resolve it locally (the
        // channel swap drops the backend's own AgentGroupDone); the loop
        // stops its subagents and commits the tree cell. See
        // `docs/agents/agent-tool.md`.
        let agents = self.resolve_live_agent_group();
        self.record_message(Role::Error, error);
        // The error notice is the turn's terminal state, so the status is
        // cleared without a "Done" receipt.
        self.turn.status = None;
        Some(StreamError {
            error: error.to_string(),
            agents,
            tools,
            partial,
        })
    }

    /// Record where the reply attempt currently streaming started. The
    /// boundary calls this for **every** reply event before folding it: the
    /// first piece of [attempt output] after an event of another kind stakes
    /// out the history length at that point, and any other event closes the
    /// stake, because each marks a boundary an attempt cannot cross — a usage
    /// frame, the round's calls, a resolving tool, a steered message, the
    /// turn's end. A [`Retrying`](zeroth_kernel::stream::StreamEvent::Retrying)
    /// leaves the stake in place for [`withdraw_attempt`](App::withdraw_attempt)
    /// to consume (`docs/providers/offline.md`, *A connection lost mid-reply*).
    ///
    /// [attempt output]: zeroth_kernel::stream::StreamEvent::is_attempt_output
    pub fn track_attempt(&mut self, event: &zeroth_kernel::stream::StreamEvent) {
        if event.is_attempt_output() {
            self.attempt_floor
                .get_or_insert(self.conversation.history.len());
        } else if !matches!(event, zeroth_kernel::stream::StreamEvent::Retrying { .. }) {
            self.attempt_floor = None;
        }
    }

    /// Where a retry's floor sits: every history entry except what the reply
    /// attempt now streaming recorded ([`withdraw_attempt`](App::withdraw_attempt)'s
    /// mark). This is what a headless run may report as settled
    /// (`docs/cli/headless.md`).
    #[must_use]
    pub fn settled_history_len(&self) -> usize {
        let total = self.conversation.history.len();
        self.attempt_floor.unwrap_or(total).min(total)
    }

    /// Throw away everything the failed reply attempt produced, since its
    /// request is being sent again
    /// ([`zeroth_kernel::stream::StreamEvent::Retrying`]). Without this, the
    /// re-sent request would duplicate whatever it had already streamed
    /// (`docs/providers/offline.md`, *A connection lost mid-reply*).
    ///
    /// Dropped: streamed reply text (the stream stays open for the next
    /// attempt), an open thinking phase (discarded, never settled into a
    /// cell), calls still being generated, the `/compact` summary so far, and
    /// every history item recorded after [`track_attempt`](App::track_attempt)'s
    /// mark — finalized text from when a phase or a `write` preview opened,
    /// and a settled thought. An attempt records nothing else, and this never
    /// pops an item of another kind, so a stale mark can only remove too
    /// little, never too much. A retry that arrives before any content finds
    /// nothing and returns the default.
    pub fn withdraw_attempt(&mut self) -> Withdrawn {
        let had_text = self
            .turn
            .streaming
            .as_deref()
            .is_some_and(|text| !text.is_empty());
        let live = had_text
            || self.reasoning.is_some()
            || self.turn.tool_drafts.previews().next().is_some();
        if let Some(text) = self.turn.streaming.as_mut() {
            text.clear();
        }
        if let Some(summary) = self.turn.compact_buffer.as_mut() {
            summary.clear();
        }
        self.reasoning = None;
        self.turn.tool_drafts.clear();
        let mut records = 0;
        if let Some(mark) = self.attempt_floor.take() {
            let history = &mut self.conversation.history;
            while history.len() > mark {
                let withdrawable = history.last().is_some_and(|item| match item {
                    HistoryItem::Reasoning(_) => true,
                    HistoryItem::Message(message) => message.role == Role::Assistant,
                    _ => false,
                });
                if !withdrawable {
                    break;
                }
                history.pop();
                records += 1;
            }
        }
        if records > 0 {
            // Non-append mutation: both the Ctrl+O cache's frozen prefix and
            // the rollout watermark read the generation
            // (docs/ui/tool-view-performance.md).
            self.conversation.history_generation += 1;
            // A withdrawn thought cannot be the snap target for the round's
            // usage frame — that count belongs to the attempt that succeeds.
            let len = self.conversation.history.len();
            self.round_reasoning.retain(|&index| index < len);
        }
        Withdrawn { records, live }
    }

    /// Stop the running turn because the user pressed Esc, after
    /// `elapsed_secs` on the boundary's clock. Returns the
    /// [`InterruptedTurn`] telling the loop how to settle the screen, or
    /// `None` when no turn was active. There are two outcomes (see
    /// `docs/input/interrupt.md`):
    ///
    /// - **No output yet** — no non-empty partial reply, no tool call running
    ///   or waiting, and an empty queue: the submission is **undone**, not
    ///   interrupted. The user message(s) just submitted go back into the
    ///   composer (`take_trailing_user_messages` + `recall_input`) and leave
    ///   history, the status clears, and no `Conversation interrupted` line
    ///   is written — there is nothing to keep, so the state rolls back to
    ///   before the submit (the user's "move it back to the textarea" case).
    ///   A non-empty queue rules the undo out: follow-ups are wanted, so the
    ///   keep path runs.
    /// - **Something streamed** — any non-empty partial reply is kept as an
    ///   assistant message, every live tool call is resolved as
    ///   [`ToolStatus::Failed`] with [`INTERRUPT_TOOL_OUTPUT`] (the running
    ///   one **and** each parallel sibling still `Waiting`, since a call that
    ///   never started was still made by the model,
    ///   `docs/input/interrupt.md`), and the [`INTERRUPT_NOTICE`] is recorded
    ///   as a [`Role::Error`] message — **except for a `!` shell turn**,
    ///   whose `⎿ Interrupted by user` cell already says it, so no duplicate
    ///   line is committed. History receives them in this order: partial,
    ///   calls in model order, interrupted agent group, notice. The live
    ///   status clears after handing over the turn's **receipt** —
    ///   `Worked for 8s · ≈24.3k tokens`, built from the tally the line was
    ///   showing — which the boundary records under the notice
    ///   ([`InterruptedTurn::Kept`]).
    pub fn interrupt_turn(&mut self, elapsed_secs: u64) -> Option<InterruptedTurn> {
        self.interrupt_turn_inner(elapsed_secs, true)
    }

    /// Stop a turn during process shutdown, keeping the submitted prompt even
    /// when no output has arrived yet. Unlike an interactive Esc, a headless
    /// shutdown has no composer into which an undone submission could be
    /// restored.
    pub fn interrupt_for_shutdown(&mut self, elapsed_secs: u64) -> Option<InterruptedTurn> {
        self.interrupt_turn_inner(elapsed_secs, false)
    }

    fn interrupt_turn_inner(
        &mut self,
        elapsed_secs: u64,
        allow_undo: bool,
    ) -> Option<InterruptedTurn> {
        if !self.is_streaming() && !self.turn_active() {
            return None;
        }
        // A `/compact` turn: the half-streamed summary is dropped, since the
        // swap only happens at StreamDone, so the old context survives the
        // interrupt. Taking the buffer also stops the undo branch from firing:
        // the history tail may be an unrelated user message (no marker was
        // appended), and moving it into the composer would undo a submission
        // this turn never made. See docs/architecture/compact.md.
        let compacting = self.turn.compact_buffer.take().is_some();
        if compacting {
            // The user declined it, so it must not restart at this same turn
            // end (the one-attempt-per-turn rule in docs/architecture/compact.md).
            self.auto_compact_blocked = true;
        }
        // Take the partial first; either way the streaming buffer ends empty.
        let partial = self.turn.streaming.take().filter(|text| !text.is_empty());
        // A file streaming into its cell is output the user saw, while the
        // undo is meant for a turn that showed nothing. The call itself was
        // never completed, so nothing of it is recorded
        // (docs/ui/write-streaming.md).
        let previewed = self.turn.tool_drafts.previews().next().is_some();
        self.turn.tool_drafts.clear();

        // Nothing produced (no partial, no tool running or waiting) and an
        // empty queue → undo the whole submission: put the user's message(s)
        // back into the composer, drop them from history, and record no
        // notice. The tool queue is only peeked here, never resolved, so the
        // undo touches neither history nor the tally. A shell turn always has
        // a running tool and can never reach this branch (it takes the keep
        // path below and skips the notice); likewise any call of a parallel
        // batch, running *or* `Waiting`, keeps the queue non-empty and blocks
        // the undo mid-batch.
        //
        // The trailing-user-message guard is what makes this safe under the
        // backend's multi-round tool loop: after an earlier round committed an
        // assistant segment plus a tool, the buffer is `Some("")` again and
        // the queue empty, so those three empties alone would fire the undo
        // mid-turn — dropping the notice, orphaning committed output, and
        // (via `recall_input("")`) wiping a typed draft. When the just-submitted
        // user message(s) are still the tail, nothing was committed since, so
        // undoing is right; otherwise the turn already produced output and
        // the keep path records the notice. See `docs/tools/tools.md` and
        // `docs/input/interrupt.md`.
        let submission_is_intact = matches!(self.conversation.history.last(), Some(HistoryItem::Message(m)) if m.role == Role::User);
        let quiet_turn = partial.is_none()
            && !previewed
            && self.turn.tool_queue.is_empty()
            && self.turn.agent_group.is_none();
        let nothing_handed_over = self.steered.is_empty() && self.composer.queued.is_empty();
        if allow_undo
            && !compacting
            && submission_is_intact
            && quiet_turn
            && nothing_handed_over
            // Nothing handed to this turn and never read: the interrupt is
            // what sends those (docs/input/queue.md), so restoring the
            // submission while they dispatch as the next turn would make the
            // undo look like it did nothing.
            //
            // And nothing already read: that leaves a user message as the
            // tail even though the turn has committed a reply and tool cells.
            && !self.steered_this_turn
        {
            self.turn.status = None;
            let (text, pairs) = self.take_trailing_user_messages();
            // An `/init` turn's recorded message is the canned prompt, while
            // the user typed just "/init". Restoring 1.8KB the composer never
            // held would flood it, and a later Ctrl+C would put the prompt
            // into ↑ recall, breaking docs/state/init.md's no-recall rule. So
            // recall the command instead; refresh_command_menu reopens the
            // palette on it — the exact pre-submit state. The same text typed
            // by hand lands here too, and resubmits the same prompt, so
            // nothing is lost.
            self.restore_submission(&text, pairs);
            return Some(InterruptedTurn::Undone);
        }

        // The receipt reads the live status before anything below charges the
        // tally: the `Interrupted by user` answers the calls resolve with are
        // the next request's upload, not part of this turn
        // (docs/input/interrupt.md).
        let summary = self.interrupted_turn_summary(elapsed_secs, compacting);
        // Keep what streamed in stream order: the partial (Assistant) before
        // the calls the interrupt resolves. A ToolStart flushes the buffer,
        // so both cannot be non-empty at once, but the order holds anyway.
        if let Some(text) = &partial {
            self.record_message(Role::Assistant, text.clone());
        }
        // Every call of the batch in flight — the running (or asked-about)
        // one plus each `⎿ Waiting…` sibling — resolves as `Interrupted by
        // user` and is recorded. The cells stay visible and the next request
        // replays the whole round, so the model keeps every call it made
        // (docs/input/interrupt.md).
        let tools = self.fail_live_queue(
            INTERRUPT_TOOL_OUTPUT,
            zeroth_kernel::stream::ToolErrorKind::Interrupted,
        );
        // A live agent group is stopped with the turn: its members settle as
        // interrupted and the tree cell is recorded — the loop kills the
        // subagent threads through the registry (docs/agents/agent-tool.md).
        let agents = self.resolve_live_agent_group();
        // A `!` shell turn's `⎿ Interrupted by user` cell speaks for itself; a
        // second `Conversation interrupted` line would be noise, so skip it.
        let notice = if self.turn.status.as_ref().is_some_and(|s| s.shell) {
            None
        } else {
            self.record_message(Role::Error, INTERRUPT_NOTICE);
            Some(INTERRUPT_NOTICE)
        };
        self.turn.status = None;
        Some(InterruptedTurn::Kept {
            summary,
            agents,
            notice,
            tools,
            partial,
        })
    }

    /// The receipt an interrupted turn keeps under its notice — the same
    /// summary a completed turn ends on, from the same builder
    /// ([`turn_summary`](App::turn_summary)), over the tally the status line
    /// showed as Esc landed. The usage frames' share becomes
    /// [`TurnSummary::tokens`]; the remainder — the round the Esc cut short,
    /// which never reports — is the app's estimate,
    /// [`TurnSummary::estimated`]. `None` for a `!` shell or `/compact` turn,
    /// whose cells are their own records. Built but not recorded: the
    /// boundary writes it once the completions held during the turn have
    /// settled above it (`docs/input/interrupt.md`).
    fn interrupted_turn_summary(&self, elapsed_secs: u64, compacting: bool) -> Option<TurnSummary> {
        let status = self.turn.status.as_ref()?;
        if status.shell || compacting {
            return None;
        }
        let estimated = status.tokens.saturating_sub(self.turn_usage_tokens);
        Some(self.turn_summary(status, elapsed_secs, estimated))
    }

    /// Reset the per-turn usage accumulators
    /// (docs/providers/prompt-caching.md).
    fn reset_turn_usage(&mut self) {
        self.turn_usage_tokens = 0;
        self.turn_usage_cached = 0;
        self.turn_usage_cache_write = 0;
    }

    /// Forget everything a previous turn was mid-way through producing.
    fn drop_turn_phases(&mut self) {
        self.drop_reasoning();
        self.turn.tool_drafts.clear();
    }

    /// Put a rolled-back submission back in the composer: recall the text
    /// (mapping an `/init` turn to its command, per docs/state/init.md), drop
    /// the image pairs that backed the *current* draft as orphans, and
    /// restore the submission's own pairs.
    fn restore_submission(&mut self, text: &str, pairs: Vec<(String, PathBuf)>) {
        let recalled = self.recall_label(text);
        self.recall_input(&recalled);
        // recall_input replaced the draft and so unanchored any pairs behind
        // it; discard them (the boundary deletes the orphaned temp files) and
        // put the undone submission's pairs back so the placeholders now in
        // the composer are backed again.
        let stale = std::mem::take(&mut self.images);
        self.discarded_images
            .extend(stale.into_iter().map(|(_, path)| path));
        self.images = pairs;
    }

    /// Remove and return the turn's just-submitted user message(s) — the
    /// longest run of trailing [`Role::User`] messages in [`history`] — joined
    /// with newlines (a batch flushed as one turn records several; Alt+Up
    /// joins them identically), along with their image attachments rebuilt as
    /// `(placeholder, path)` pairs. Each message stores its paths in the order
    /// its text's placeholders occur (`paste::distribute_images`), so zipping
    /// occurrences over paths per message is exact; a duplicated `[Image #1]`
    /// across a merged batch re-keys to each message's own path. The undo path
    /// of [`interrupt_turn`] gives the text to [`recall_input`] and the pairs
    /// to the composer. Empty when no trailing user message exists (a bare
    /// `begin_stream` with nothing submitted). A previous turn always ends
    /// with a summary, notice, or tool — never a user message — so this only
    /// ever reclaims the current turn's own input.
    ///
    /// [`history`]: App::conversation
    /// [`interrupt_turn`]: App::interrupt_turn
    /// [`recall_input`]: App::recall_input
    fn take_trailing_user_messages(&mut self) -> (String, Vec<(String, PathBuf)>) {
        let mut reclaimed = Vec::new();
        loop {
            let is_current_user = self.conversation.history.len() > self.undo_floor
                && matches!(self.conversation.history.last(), Some(HistoryItem::Message(m)) if m.role == Role::User);
            if !is_current_user {
                break;
            }
            match self.conversation.history.pop() {
                Some(HistoryItem::Message(m)) => reclaimed.push(m),
                _ => break,
            }
        }
        if !reclaimed.is_empty() {
            self.conversation.history_generation += 1;
        }
        reclaimed.reverse();
        let mut pairs = Vec::new();
        let mut texts = Vec::with_capacity(reclaimed.len());
        for message in reclaimed {
            let found = zeroth_text::paste::image_placeholder_occurrences(&message.text);
            pairs.extend(found.into_iter().zip(message.images));
            texts.push(message.text);
        }
        (texts.join("\n"), pairs)
    }
}

impl App {
    /// A `UserPromptSubmit` hook refused the prompt before the first request
    /// (`docs/tools/hooks.md`): end the turn and roll the submission back —
    /// "erased from context". The user message(s) just recorded leave history
    /// (the recorder's shrink-rewrite erases them from the rollout too), the
    /// text goes back to the composer exactly as in the interrupt undo (so
    /// nothing typed is lost and nothing censored reaches a later turn), and
    /// a red notice carrying only the *reason* remains as the visible record.
    /// Trailing `HookNote`s survive the pop — a SessionStart hook's context
    /// persists even when the prompt is refused, the rule both references
    /// state. Returns whether a submission was rolled back (a stale event
    /// rolls nothing).
    pub fn block_prompt(&mut self, reason: &str) -> bool {
        self.turn.tool_drafts.clear();
        if self.turn.streaming.take().is_none() {
            return false;
        }
        self.turn.status = None;
        // Session-start notes recorded after the submission stay: lift them
        // off, take the user messages beneath, then put them back.
        let mut kept: Vec<HistoryItem> = Vec::new();
        while matches!(
            self.conversation.history.last(),
            Some(HistoryItem::HookNote(_))
        ) {
            if let Some(note) = self.conversation.history.pop() {
                kept.push(note);
            }
        }
        let rolled = matches!(self.conversation.history.last(), Some(HistoryItem::Message(m)) if m.role == Role::User);
        let restored = rolled.then(|| self.take_trailing_user_messages());
        kept.reverse();
        self.conversation.history.append(&mut kept);
        if let Some((text, pairs)) = restored {
            self.restore_submission(&text, pairs);
        }
        self.record_message(
            Role::Error,
            format!("Prompt blocked by UserPromptSubmit hook: {reason}"),
        );
        // The pop is a non-append mutation even if the take already bumped
        // the generation — cheap insurance for the transcript cache's frozen
        // prefix (docs/ui/tool-view-performance.md).
        self.conversation.history_generation += 1;
        rolled
    }
}

/// What a backend error leaves behind, handed to the event loop for
/// scrollback. The partial reply (when there is one), the calls the error cut
/// short (when any were live), and the error text are also recorded in
/// [`App::conversation`], so a later resize repaints them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamError {
    /// Reply text streamed before the failure, when any non-empty text
    /// arrived.
    pub partial: Option<String>,
    /// Every call live when the backend died — the one mid-run plus each
    /// parallel sibling still waiting, in model order — now resolved as
    /// [`ToolStatus::Failed`] with [`ERROR_TOOL_OUTPUT`]; empty when none.
    /// The stream contract allows `Error` in place of `StreamDone` at any
    /// point with a `ToolEnd` still owed (the interrupt's
    /// [`InterruptedTurn::Kept`] twin).
    pub tools: Vec<ToolCall>,
    /// The live agent group the error resolved (foreground agents marked
    /// interrupted, the [`AgentGroup`] recorded in history) — the loop
    /// commits its tree cell like the interrupt path does. `None` when no
    /// group was live. See `docs/agents/agent-tool.md`.
    pub agents: Option<AgentGroup>,
    /// The message shown to the user.
    pub error: String,
}

/// What interrupting a turn leaves behind ([`App::interrupt_turn`]), handed
/// to the event loop to decide how the screen settles.
///
/// Two outcomes, mirroring "keep what streamed" versus this codebase's
/// "nothing streamed yet, so undo it" divergence (see
/// `docs/input/interrupt.md`):
#[derive(Debug, Clone, PartialEq, Eq)]
// `Kept` is far larger than the empty `Undone`, and deliberately so: it
// carries the whole settled turn. One is built per Esc press and consumed at
// once — never stored, never collected — so the size gap this lint guards
// against costs nothing here.
#[allow(clippy::large_enum_variant)]
pub enum InterruptedTurn {
    /// The turn produced **no output** (no partial reply, no tool running or
    /// waiting) with an empty queue, so the submission was rolled back rather
    /// than interrupted: [`App::interrupt_turn`] has already moved the turn's
    /// user message(s) into the composer and dropped them from
    /// [`App::conversation`], recording **no** `Conversation interrupted`
    /// notice (there was nothing to keep). The loop repaints scrollback
    /// without the undone message. The user's "there's no output yet, move it
    /// back to the textarea" case.
    Undone,
    /// Some output streamed — a partial reply and/or tool calls — so it is
    /// **kept** in the transcript. Everything but the receipt is also
    /// recorded in [`App::conversation`] so a later resize repaints it; the
    /// boundary records the receipt itself.
    Kept {
        /// Reply text streamed before the interrupt, when any non-empty text
        /// arrived since the last flush.
        partial: Option<String>,
        /// Every call live at the interrupt — the one mid-run plus each
        /// parallel sibling still waiting, in model order — now resolved as
        /// failed with [`INTERRUPT_TOOL_OUTPUT`]; empty when none was
        /// (`docs/input/interrupt.md`).
        tools: Vec<ToolCall>,
        /// The red terminal line for scrollback: [`INTERRUPT_NOTICE`] for a
        /// normal turn, or **`None`** for a `!` shell turn, whose
        /// `⎿ Interrupted by user` cell already says it (a second
        /// `Conversation interrupted` line would be redundant). Whatever it
        /// holds, [`App::interrupt_turn`] has already recorded it in
        /// [`App::conversation`] to match.
        notice: Option<&'static str>,
        /// The live agent group the interrupt resolved (foreground agents
        /// marked interrupted, the [`AgentGroup`] recorded in history). The
        /// loop commits its tree cell before the notice and kills the group's
        /// subagents via the registry. `None` when no group was live. See
        /// `docs/agents/agent-tool.md`.
        agents: Option<AgentGroup>,
        /// The turn's receipt, to be committed under the notice: the summary
        /// a completed turn ends on, its tokens taken from the tally the line
        /// showed (`≈`-marked for the share no usage frame reported).
        /// **Built, not recorded** — same split as
        /// [`App::take_turn_summary`]: the boundary first settles the
        /// background completions held during the turn, so they land above
        /// the receipt as they do above a completed turn's, then calls
        /// [`App::record_turn_summary`]. `None` for a `!` shell or `/compact`
        /// turn, whose cells are their own records
        /// (`docs/input/interrupt.md`).
        summary: Option<TurnSummary>,
    },
}
