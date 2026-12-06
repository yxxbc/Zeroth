use super::*;

impl App {
    /// Keeps one task-tool invocation that has finished: its hidden
    /// [`HistoryItem::TaskCall`] entry joins the conversation, the snapshot it
    /// brought becomes the current checklist, and its result is billed to the
    /// token tally the way a rendered tool result is (`↑`, since it goes back
    /// to the provider next round).
    ///
    /// The record stays invisible inline — the checklist is what the user
    /// sees — yet everything else treats it as a normal call: Ctrl+O expands
    /// it through [`TaskCallRecord::as_tool_call`], the derived context sends
    /// it again so the model remembers making it, rollouts carry it, and the
    /// snapshot it holds is the state `/resume` and Esc-Esc backtracking
    /// rebuild the list from (whatever the last record before the cut saw).
    /// The format is documented in `docs/tools/task-tools.md`.
    pub fn record_task_call(
        &mut self,
        name: &str,
        args: &str,
        arguments: &str,
        output: &str,
        ok: bool,
        tasks: zeroth_state::tasks::TaskStore,
    ) {
        // Every call of this round has been emitted by now
        // (docs/ui/write-streaming.md).
        self.turn.tool_drafts.seal();
        if let Some(status) = self.turn.status.as_mut() {
            status.arrow = TokenArrow::Up;
            status.tokens += count_tokens(output);
        }

        // Identify the round (docs/providers/prompt-caching.md): records from
        // one round share its batch, and the provider-issued id belongs to
        // the next task call that round announced.
        let mut call_id = None;
        let mut batch = None;
        let mut position = None;
        if let Some(round) = self.round.as_mut() {
            batch = Some(round.batch);
            if let Some((index, call)) = round.take_task_call() {
                call_id = Some(call.id.clone());
                position = Some(index);
            }
        }

        self.conversation
            .history
            .push(HistoryItem::TaskCall(TaskCallRecord {
                name: name.to_string(),
                args: args.to_string(),
                arguments: arguments.to_string(),
                output: output.to_string(),
                ok,
                call_id,
                batch,
                position,
                timestamp: self.now_stamp(),
                tasks: tasks.clone(),
            }));
        self.tasks = tasks;
    }

    /// Drops a plan that has run out of work at the end of a turn. Once all
    /// of its tasks are complete the checklist has served its purpose, so the
    /// whole list goes away: it disappears from the strip and does not return
    /// on the next turn, and a plan the model starts later is a fresh one
    /// instead of old completed rows plus a new entry (the reappearance users
    /// reported). The completed state is still visible for the rest of the
    /// turn that finished it, because this sweep happens only at the
    /// boundary.
    ///
    /// Any unfinished work keeps the plan alive across later turns, matching
    /// the reference transcript's "continue" behaviour. The return value says
    /// whether a plan was dropped, which tells the boundary to refresh the
    /// shared registry so a following `tasklist` call agrees with the strip.
    /// See `docs/tools/task-tools.md`.
    pub fn retire_finished_tasks(&mut self) -> bool {
        self.tasks.retire_if_finished()
    }

    /// The current task list: the source for the checklist beneath the status
    /// line and for the registry sync that follows a rewind.
    #[must_use]
    pub const fn tasks(&self) -> &zeroth_state::tasks::TaskStore {
        &self.tasks
    }

    /// The spinner verb to use while a task is running: the `activeForm` of
    /// the first such task, or its subject when no active form is set. `None`
    /// means the turn's own verb applies. This is computed on demand rather
    /// than stored, so finishing a task changes the verb immediately
    /// (`ui::status_line_with_verb`).
    #[must_use]
    pub fn task_verb(&self) -> Option<&str> {
        self.tasks.running_form()
    }

    /// Rebuilds the checklist after history is rewound — by a `/resume` load
    /// or a backtrack truncation. The newest [`HistoryItem::TaskCall`] left
    /// in the history carries the list as it stood at that point; without one
    /// there were no tasks. `/clear` takes this path too, over empty history.
    ///
    /// The restored list is swept by the same rule as a live one
    /// ([`retire_finished_tasks`](Self::retire_finished_tasks)): a rewind
    /// falls between turns, so a plan already complete at that point is
    /// complete now, and bringing its rows back would undo the earlier
    /// retirement.
    pub(super) fn reset_tasks_from_history(&mut self) {
        let saved = self.conversation.history.iter().rev().find_map(|item| {
            if let HistoryItem::TaskCall(record) = item {
                Some(record.tasks.clone())
            } else {
                None
            }
        });
        self.tasks = saved.unwrap_or_default();
        self.tasks.retire_if_finished();
    }
}
