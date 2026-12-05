use super::*;

/// One resolved task tool call — [`ToolCall`]'s cell-less sibling. It renders
/// **nothing** inline (Claude Code hides these calls; the live checklist is
/// their display) but is recorded for everything else: the Ctrl+O transcript
/// expands it as an ordinary tool cell ([`TaskCallRecord::as_tool_call`]),
/// the derived context replays it natively so the model keeps its memory of
/// the call, the rollout round-trips it, and the **post-call snapshot** it
/// carries is what `/resume` and the Esc-Esc backtrack restore the list from
/// (the last record before the cut holds the state the conversation had
/// there). See `docs/tools/task-tools.md`.
impl App {
    /// Record one resolved task tool call (the boundary's handler for
    /// [`zeroth_kernel::stream::StreamEvent::TaskCall`]): append the hidden history
    /// record, install the post-call snapshot as the live checklist, and
    /// charge the result text to the token tally exactly like a visible tool
    /// result (`↑` — it is uploaded back next round).
    pub fn record_task_call(
        &mut self,
        name: &str,
        args: &str,
        arguments: &str,
        output: &str,
        ok: bool,
        tasks: zeroth_state::tasks::TaskStore,
    ) {
        // The round's calls are all made (docs/ui/write-streaming.md).
        self.turn.tool_drafts.seal();
        if let Some(turn) = self.turn.status.as_mut() {
            turn.tokens += count_tokens(output);
            turn.arrow = TokenArrow::Up;
        }
        // The round's identity (docs/providers/prompt-caching.md): the batch every
        // record of the round shares, and the provider's id of the next
        // task call the round announced.
        let (call_id, batch, position) = match self.round.as_mut() {
            Some(round) => {
                let batch = Some(round.batch);
                match round.take_task_call() {
                    Some((position, call)) => (Some(call.id.clone()), batch, Some(position)),
                    None => (None, batch, None),
                }
            }
            None => (None, None, None),
        };
        self.conversation
            .history
            .push(HistoryItem::TaskCall(TaskCallRecord {
                name: name.to_string(),
                args: args.to_string(),
                arguments: arguments.to_string(),
                output: output.to_string(),
                ok,
                timestamp: self.now_stamp(),
                tasks: tasks.clone(),
                call_id,
                batch,
                position,
            }));
        self.tasks = tasks;
    }

    /// **Retire a finished plan** at the turn boundary: once every task is
    /// completed the list has done its job, so it is dropped whole — the
    /// checklist stops showing *and stays gone*, and the next plan the model
    /// starts is genuinely new rather than the old ticks with a fresh row
    /// appended (the user-reported reappearance). The all-green moment is
    /// still seen: the sweep runs at the **end** of the turn that completed
    /// it, so those rows stand under the spinner until then.
    ///
    /// A plan with any work left is untouched — it rides every later turn,
    /// the reference transcript's "continue" flow. Returns whether anything
    /// was retired, so the boundary knows to re-sync the shared registry
    /// (the model's next `tasklist` must agree with the strip). See
    /// `docs/tools/task-tools.md`.
    pub fn retire_finished_tasks(&mut self) -> bool {
        self.tasks.retire_if_finished()
    }

    /// The live task list — what the checklist under the status line renders
    /// and the boundary syncs the shared registry from after a rewind.
    #[must_use]
    pub const fn tasks(&self) -> &zeroth_state::tasks::TaskStore {
        &self.tasks
    }

    /// The spinner-verb override while some task is in progress: the first
    /// such task's `activeForm` (or its subject) — Claude Code's rule — else
    /// `None` and the turn's own verb stands. Derived, never stored, so
    /// completing the task snaps the verb back mid-turn
    /// (`ui::status_line_with_verb`).
    #[must_use]
    pub fn task_verb(&self) -> Option<&str> {
        self.tasks.running_form()
    }

    /// Re-derive the checklist after a **history rewind** (a `/resume` load,
    /// a backtrack truncation): the last [`HistoryItem::TaskCall`] record
    /// still in history carries the state the conversation had there; none
    /// means no tasks. `/clear` passes through here too via its empty
    /// history.
    ///
    /// The restored snapshot is retired by the same rule as a live one
    /// ([`retire_finished_tasks`](Self::retire_finished_tasks)): a rewind
    /// lands *between* turns, so a plan that was already finished there is
    /// finished now — restoring its ticks would put back exactly what the
    /// retirement removed.
    pub(super) fn reset_tasks_from_history(&mut self) {
        self.tasks = self
            .conversation
            .history
            .iter()
            .rev()
            .find_map(|item| match item {
                HistoryItem::TaskCall(record) => Some(record.tasks.clone()),
                _ => None,
            })
            .unwrap_or_default();
        self.tasks.retire_if_finished();
    }
}
