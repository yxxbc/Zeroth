//! Agent-tool state on [`App`](super::App): roster, live group, recorded
//! groups and notices, and the inline session view.
//! Background: `docs/agents/agent-tool.md`.

use super::*;
pub use zeroth_model::types::AGENT_STOPPED_OUTPUT;

/// Ceiling on hook notes buffered for agents whose launch announcement has
/// not landed yet. One batch's `SubagentStart` notes fit; beyond it the oldest
/// is dropped, so a note whose agent never shows up is cheap.
const EARLY_AGENT_NOTES_MAX: usize = 32;

/// Notice owed when a user message revives a settled agent: the run is quoted
/// through `previous` (the state the lead last heard), built once the text is
/// on the run so `user_messages` already carries it.
fn restart_notice(run: &AgentRun, previous: AgentStatus, at: String) -> AgentNotice {
    AgentNotice {
        description: run.description.clone(),
        id: run.id.clone(),
        resumed: true,
        result: String::new(),
        secs: 0,
        status: previous,
        timestamp: at,
        user_messages: run.user_messages.clone(),
    }
}

/// Whether a settle must reach the lead as a notice. Background runs always
/// owe one (their group resolved earlier). A foreground run's settle rides
/// its live group's result; once that group is gone, only a run the user
/// started or steered still has something to report.
fn completion_due(run: &AgentRun, waiting_in_group: bool) -> bool {
    run.background || (!waiting_in_group && !run.user_messages.is_empty())
}

/// Notice for a run that settled on its own, quoting its result (or error).
fn completion_notice(run: &AgentRun, at: String) -> AgentNotice {
    AgentNotice {
        description: run.description.clone(),
        id: run.id.clone(),
        resumed: false,
        result: run
            .result
            .clone()
            .or_else(|| run.error.clone())
            .unwrap_or_default(),
        secs: run.runtime.as_secs(),
        status: run.status,
        timestamp: at,
        user_messages: run.user_messages.clone(),
    }
}

/// Notice for a run the lead or the user stopped: it reports the state, not
/// an answer, so `result` stays empty.
fn stopped_notice(run: &AgentRun, at: String) -> AgentNotice {
    AgentNotice {
        description: run.description.clone(),
        id: run.id.clone(),
        resumed: false,
        result: String::new(),
        secs: run.runtime.as_secs(),
        status: run.status,
        timestamp: at,
        user_messages: run.user_messages.clone(),
    }
}

/// Status a group's `AgentCallDone` implies for a member that never settled
/// from its own event stream.
fn call_status(call: &AgentCallDone) -> AgentStatus {
    if call.ok {
        AgentStatus::Done
    } else if call.output == AGENT_STOPPED_OUTPUT {
        AgentStatus::Interrupted
    } else {
        AgentStatus::Failed
    }
}

/// Recorded group entry for a call whose roster row was swept before the
/// group resolved: only what the call itself carries can be shown.
fn orphan_entry(call: &AgentCallDone) -> AgentGroupEntry {
    AgentGroupEntry {
        arguments: None,
        call_id: None,
        description: call.id.clone(),
        id: call.id.clone(),
        agent_type: zeroth_kernel::agents::GENERAL_PURPOSE.to_string(),
        output: call.output.clone(),
        position: None,
        prompt: String::new(),
        result: String::new(),
        secs: 0,
        status: if call.ok {
            AgentStatus::Done
        } else {
            AgentStatus::Failed
        },
        tokens: 0,
        tool_headers: Vec::new(),
        tool_uses: 0,
    }
}

/// Snapshot a roster row into a recorded [`AgentGroupEntry`], attaching the
/// model-facing `wire_output` (see [`App::finish_agent_group`]).
fn snapshot_entry(run: &AgentRun, wire_output: &str) -> AgentGroupEntry {
    AgentGroupEntry {
        agent_type: run.agent_type.clone(),
        arguments: run.arguments.clone(),
        call_id: run.call_id.clone(),
        description: run.description.clone(),
        id: run.id.clone(),
        output: wire_output.to_string(),
        position: run.position,
        prompt: run.prompt.clone(),
        result: run.result.clone().unwrap_or_default(),
        secs: run.runtime.as_secs(),
        status: run.status,
        tokens: run.tokens,
        tool_headers: snapshot_tool_headers(run),
        tool_uses: run.tool_uses,
    }
}

/// The `name(args)` one-liners of the agent's tool calls, kept for the Ctrl+O
/// cell after its roster row is swept.
fn snapshot_tool_headers(run: &AgentRun) -> Vec<String> {
    run.history
        .iter()
        .filter_map(|item| match item {
            HistoryItem::Tool(call) => Some(tool_header_text(&call.name, &call.args)),
            _ => None,
        })
        .collect()
}

impl App {
    // --- Subagents (`docs/agents/agent-tool.md`) ---

    /// The subagent roster, in launch order.
    #[must_use]
    pub fn agents(&self) -> &[AgentRun] {
        &self.roster.agents
    }

    /// The listed roster entry with this id, if any.
    #[must_use]
    pub fn agent(&self, id: &str) -> Option<&AgentRun> {
        self.roster.agents.iter().find(|run| run.id == id)
    }

    /// Counter bumped on every roster mutation; the Ctrl+O cache keys on it.
    #[must_use]
    pub const fn agents_generation(&self) -> u64 {
        self.roster.agents_generation
    }

    /// The live (announced but unresolved) agent group, if one is.
    #[must_use]
    pub const fn agent_group(&self) -> Option<&AgentGroupLive> {
        self.turn.agent_group.as_ref()
    }

    /// ↓ roster selection: `Some(0)` is the `● main` row, `Some(i + 1)` the
    /// i-th visible roster entry.
    #[must_use]
    pub const fn agent_selection(&self) -> Option<usize> {
        self.agent_selection
    }

    /// Rows the footer list shows: every entry the user's `x` has not
    /// cleared. A stopped agent stays red, a finished one green, until the
    /// linger sweep runs or a second `x` removes it.
    #[must_use]
    pub fn visible_agents(&self) -> Vec<&AgentRun> {
        self.roster
            .agents
            .iter()
            .filter(|run| !run.hidden)
            .collect()
    }

    /// The entry the composer's session view shows, when a view is open.
    #[must_use]
    pub fn viewed_agent(&self) -> Option<&AgentRun> {
        self.agent(self.overlays.agent_view.as_deref()?)
    }

    /// Is the viewed agent still running, i.e. may Tab queue a follow-up
    /// turn on it? Mirrors `is_streaming()` for the main session: idle means
    /// Tab does nothing and the draft survives (`docs/input/queue.md`).
    #[must_use]
    pub fn viewed_agent_running(&self) -> bool {
        self.viewed_agent()
            .is_some_and(|run| !run.status.is_final())
    }

    /// One agent's open chain-of-thought — the session view's strip preview.
    #[must_use]
    pub fn agent_reasoning(&self, id: &str) -> Option<&str> {
        self.agent(id)?.reasoning()
    }

    /// Model the viewed agent's type is pinned to, when a view is open and
    /// the type does not simply inherit the session's.
    #[must_use]
    pub fn viewed_agent_model(&self) -> Option<&str> {
        self.viewed_agent()?;
        self.agent_model.as_deref()
    }

    /// Footer context gauge as `(used, window)` for what is on screen, or
    /// `None` if that window is unknown. In a session view it is the viewed
    /// agent's usage against its own window; otherwise the main session's.
    /// Auto-compact keeps reading the main pair via
    /// [`context_used`](App::context_used) / [`context_window`](App::context_window),
    /// since it concerns the lead's conversation regardless of the screen.
    ///
    /// [`AgentRun::context_used`]: zeroth_kernel::agents::AgentRun::context_used
    #[must_use]
    pub fn context_gauge(&self) -> Option<(u64, u64)> {
        match self.viewed_agent() {
            Some(run) => Some((run.context_used(), self.context.agent_context_window?)),
            None => Some((self.context_used(), self.context_window()?)),
        }
    }

    /// A [`StreamEvent::AgentBatch`] announcement: one roster entry per spec,
    /// then the live group cell. Streaming text was already flushed by the
    /// ToolBatch handling, so the cell lands after that text.
    pub fn start_agent_group(&mut self, background: bool, specs: &[AgentSpec]) {
        self.turn.tool_drafts.seal();
        for spec in specs {
            let position = self.round.as_ref().and_then(|round| {
                let id = spec.call_id.as_deref()?;
                round.position_of(id)
            });
            let mut run = AgentRun::new(
                spec.id.clone(),
                spec.description.clone(),
                spec.agent_type.clone(),
                spec.prompt.clone(),
                spec.background,
            )
            .with_call(spec.call_id.clone(), spec.arguments.clone(), position);
            for note in self.take_early_agent_notes(&spec.id) {
                run.apply(&note);
            }
            self.roster.agents.push(run);
        }
        self.turn.agent_group = Some(AgentGroupLive {
            batch: self.round.as_ref().map(|round| round.batch),
            background,
            ids: specs.iter().map(|spec| spec.id.clone()).collect(),
        });
        self.roster.agents_generation += 1;
    }

    /// Buffer a note that arrived for an agent not yet announced. Only hook
    /// notes wait (a launch's `SubagentStart` can beat its announcement on
    /// another channel); anything else is a chunk racing a sweep and drops.
    fn hold_early_agent_note(&mut self, id: &str, event: &StreamEvent) {
        if !matches!(event, StreamEvent::HookNote { .. }) {
            return;
        }
        if self.early_agent_notes.len() == EARLY_AGENT_NOTES_MAX {
            self.early_agent_notes.pop_front();
        }
        self.early_agent_notes
            .push_back((id.to_string(), event.clone()));
    }

    /// Take the notes buffered for `id`, oldest first
    /// ([`hold_early_agent_note`]).
    ///
    /// [`hold_early_agent_note`]: Self::hold_early_agent_note
    fn take_early_agent_notes(&mut self, id: &str) -> Vec<StreamEvent> {
        let mut taken = Vec::new();
        let mut still_waiting = VecDeque::with_capacity(self.early_agent_notes.len());
        for (owner, note) in std::mem::take(&mut self.early_agent_notes) {
            if owner == id {
                taken.push(note);
            } else {
                still_waiting.push_back((owner, note));
            }
        }
        self.early_agent_notes = still_waiting;
        taken
    }

    /// Fold a subagent event into its roster entry. A background run's settle
    /// returns a notice; a foreground one's rides its group's resolution.
    /// Unknown ids are dropped (a chunk racing a sweep).
    ///
    /// A user-queued message that reaches an already-ended run
    /// (`StreamEvent::Steered`, the continuation its own thread starts —
    /// `docs/input/queue.md`) restarts it. The lead heard it end, so it must
    /// hear the restart too, unless the lead still waits on the run in a live
    /// group, whose result will carry it (`docs/agents/agent-tools.md`).
    pub fn apply_agent_event(&mut self, id: &str, event: &StreamEvent) -> Option<AgentNotice> {
        if let StreamEvent::Usage(usage) = event {
            self.usage_since_launch.record(usage);
        }
        if self.agent(id).is_none() {
            self.hold_early_agent_note(id, event);
            return None;
        }
        let at = self.now_stamp();
        let waiting = self.in_live_agent_group(id);
        let run = self.roster.agents.iter_mut().find(|run| run.id == id)?;
        let previous = run.status;
        let settled = run.apply(event);
        self.roster.agents_generation += 1;
        if !settled {
            // Reopened by the user's message. Only a user's message counts
            // into `user_messages`; the lead's `agentsend` arrives unqueued.
            let restarted = previous.is_final()
                && !run.status.is_final()
                && !run.user_messages.is_empty()
                && !waiting;
            return restarted.then(|| restart_notice(run, previous, at));
        }
        let due = completion_due(run, waiting);
        due.then(|| completion_notice(run, at))
    }

    /// Is `id` a member of the group the lead's round is still waiting on?
    /// Such a run's settle is carried by the group result, never a notice.
    fn in_live_agent_group(&self, id: &str) -> bool {
        self.turn
            .agent_group
            .as_ref()
            .is_some_and(|group| !group.background && group.ids.iter().any(|live| live == id))
    }

    /// A [`StreamEvent::AgentGroupDone`]: snapshot each call's roster row
    /// around its model-facing `output`, record the [`AgentGroup`], and clear
    /// the live cell. The loop commits the returned group's tree cell. Rows
    /// linger until the sweep; background members keep running.
    pub fn finish_agent_group(
        &mut self,
        background: bool,
        results: &[AgentCallDone],
    ) -> AgentGroup {
        for call in results {
            let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == call.id) else {
                continue;
            };
            if background {
                // Background resolution (a `run_in_background` launch or
                // Ctrl+B) marks rows so each later completion posts a notice.
                // Re-marking a final row changes nothing.
                run.background = true;
            } else if !run.status.is_final() {
                // A foreground resolution settles its members too: a row
                // whose events raced the drain (or the offline dummy, which
                // scripts none) settles from the call's outcome, so the tree
                // can show `⎿ Done` and its linger can arm. A stopped note
                // becomes Interrupted, never Failed. Settling goes through
                // the shared path so in-flight cells are given up as well
                // (`AgentRun::settle_from_group`).
                let status = call_status(call);
                let cell = if status == AgentStatus::Interrupted {
                    crate::app::INTERRUPT_TOOL_OUTPUT
                } else {
                    &call.output
                };
                run.settle_from_group(status, cell);
                if call.ok && run.result.is_none() {
                    run.result = Some(call.output.clone());
                }
            }
        }
        let mut entries = Vec::with_capacity(results.len());
        for call in results {
            let entry = match self.roster.agents.iter().find(|run| run.id == call.id) {
                Some(run) => snapshot_entry(run, &call.output),
                None => orphan_entry(call),
            };
            entries.push(entry);
        }
        let group = AgentGroup {
            agents: entries,
            background,
            batch: self.turn.agent_group.as_ref().and_then(|live| live.batch),
            timestamp: self.now_stamp(),
        };
        self.conversation
            .history
            .push(HistoryItem::AgentGroup(group.clone()));
        self.turn.agent_group = None;
        self.roster.agents_generation += 1;
        group
    }

    /// Resolve the live group locally (Esc interrupt / backend error — the
    /// channel swap drops the backend's `AgentGroupDone`). Every member not
    /// yet final is interrupted, the [`AgentGroup`] is recorded with stopped
    /// outputs, and the live cell clears. `None` when no group was live.
    pub(super) fn resolve_live_agent_group(&mut self) -> Option<AgentGroup> {
        let live = self.turn.agent_group.take()?;
        let at = self.now_stamp();
        let mut entries = Vec::with_capacity(live.ids.len());
        for id in &live.ids {
            let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == *id) else {
                continue;
            };
            run.interrupt();
            let output = if run.status == AgentStatus::Done {
                run.result.clone().unwrap_or_default()
            } else {
                AGENT_STOPPED_OUTPUT.to_string()
            };
            entries.push(snapshot_entry(run, &output));
        }
        self.roster.agents_generation += 1;
        let group = AgentGroup {
            agents: entries,
            background: live.background,
            batch: live.batch,
            timestamp: at,
        };
        self.conversation
            .history
            .push(HistoryItem::AgentGroup(group.clone()));
        Some(group)
    }

    /// Inject one agent's runtime just before a draw (like
    /// [`set_status_times`](App::set_status_times)) and advance the status
    /// verb as the clock does ([`AgentRun::rotate_verb`]), so the session
    /// view's line cycles verbs each [`VERB_ROTATION`]. A settled agent's
    /// runtime is frozen, since its tree keeps the final elapsed.
    ///
    /// [`AgentRun::rotate_verb`]: zeroth_kernel::agents::AgentRun::rotate_verb
    pub fn set_agent_runtime(&mut self, id: &str, runtime: Duration) {
        let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) else {
            return;
        };
        if run.status.is_final() {
            return;
        }
        run.runtime = runtime;
        run.rotate_verb();
    }

    /// Freeze one agent's runtime when an event arrives — the boundary calls
    /// this before each agent event so a settling turn records its exact
    /// elapsed. Only the runtime moves: drawing a frame is what rotates the
    /// verb ([`set_agent_runtime`](App::set_agent_runtime)), so a turn ending
    /// just past a rotation no frame drew still names the verb it displayed
    /// (`docs/ui/status-indicator.md`).
    pub fn freeze_agent_runtime(&mut self, id: &str, runtime: Duration) {
        let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) else {
            return;
        };
        if !run.status.is_final() {
            run.runtime = runtime;
        }
    }

    /// Start a thinking phase on one agent; the boundary calls this on
    /// `ThinkingStart` only when the display is on (the entire gate — see
    /// [`AgentRun::begin_reasoning`]). `docs/agents/agent-view-streaming.md`.
    ///
    /// [`AgentRun::begin_reasoning`]: zeroth_kernel::agents::AgentRun::begin_reasoning
    pub fn begin_agent_reasoning(&mut self, id: &str) {
        let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) else {
            return;
        };
        run.begin_reasoning();
        self.roster.agents_generation += 1;
    }

    /// End one agent's thinking phase, recording the cell on its own
    /// transcript and returning it for the session view to commit
    /// ([`AgentRun::finish_reasoning`]; `None` when nothing was thought).
    ///
    /// [`AgentRun::finish_reasoning`]: zeroth_kernel::agents::AgentRun::finish_reasoning
    pub fn finish_agent_reasoning(&mut self, id: &str, secs: u64) -> Option<Reasoning> {
        let settled = self
            .roster
            .agents
            .iter_mut()
            .find(|run| run.id == id)?
            .finish_reasoning(secs)?;
        self.roster.agents_generation += 1;
        Some(settled)
    }

    /// Withdraw what agent `id`'s failed reply attempt streamed
    /// ([`AgentRun::withdraw_attempt`]) and report it. The session view calls
    /// this before folding the agent's [`StreamEvent::Retrying`] to learn what
    /// its screen must give back (`docs/providers/offline.md` *A connection
    /// lost mid-reply*). Returns the default when nothing was withdrawn or no
    /// such agent is listed.
    pub fn withdraw_agent_attempt(&mut self, id: &str) -> Withdrawn {
        let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) else {
            return Withdrawn::default();
        };
        let withdrawn = run.withdraw_attempt();
        if withdrawn.anything() {
            self.roster.agents_generation += 1;
        }
        withdrawn
    }

    /// Inject one agent's open thinking-phase elapsed before a draw (sibling
    /// of [`set_agent_runtime`](App::set_agent_runtime)), so its session
    /// view's status line reads `Thinking for Ns`.
    pub fn set_agent_thinking(&mut self, id: &str, elapsed: Duration) {
        if let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) {
            run.set_thinking(Some(elapsed));
        }
    }

    /// Clear every agent's injected thinking elapsed before the live clocks
    /// are re-injected each frame, so a finished phase drops its
    /// `Thinking for Ns` clause rather than freezing it.
    pub fn clear_agent_thinking(&mut self) {
        for run in &mut self.roster.agents {
            run.set_thinking(None);
        }
    }

    /// Inject one agent's running-command elapsed before a draw (sibling of
    /// [`set_agent_thinking`](App::set_agent_thinking)), so the `bash` tail in
    /// its session view counts its `+N lines (Ns · wait …)` row from the
    /// call's start instead of the whole runtime
    /// (`docs/agents/agent-view-streaming.md`).
    pub fn set_agent_command_elapsed(&mut self, id: &str, elapsed: Duration) {
        if let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) {
            run.set_command_elapsed(Some(elapsed));
        }
    }

    /// Clear every injected command elapsed before the live clocks are
    /// re-injected each frame (the
    /// [`clear_agent_thinking`](App::clear_agent_thinking) rule), so a
    /// resolved command drops its `(Ns)` rather than freezing it.
    pub fn clear_agent_command_elapsed(&mut self) {
        for run in &mut self.roster.agents {
            run.set_command_elapsed(None);
        }
    }

    /// [`apply_agent_event`](App::apply_agent_event) for a run's terminal
    /// event as the registry delivers it
    /// ([`zeroth_kernel::agents::AgentEvent::Settled`]). `observed` means an
    /// `agentoutput` already handed the lead the outcome: no notice is owed,
    /// but the recorded group entry still learns it for its Ctrl+O cell
    /// (`docs/agents/agent-tools.md` *One notice per answer*).
    pub fn apply_agent_settled(
        &mut self,
        id: &str,
        event: &StreamEvent,
        observed: bool,
    ) -> Option<AgentNotice> {
        let notice = self.apply_agent_event(id, event)?;
        if !observed {
            return Some(notice);
        }
        self.settle_agent_completion(&notice);
        None
    }

    /// `x` on a roster row: stop a running agent or clear a settled one
    /// (`docs/agents/agent-tool.md`).
    ///
    /// On a running agent the row settles as interrupted and stays visible:
    /// its red `◯` lingers for
    /// [`AGENT_STOPPED_LINGER`](zeroth_kernel::agents::AGENT_STOPPED_LINGER),
    /// and a *background* agent also owes a notice (a foreground one resolves
    /// with its group once the registry kill unblocks the backend's wait
    /// loop). On a settled row — the user's second `x`, or a naturally
    /// finished agent still lingering — it clears the row at once
    /// ([`AgentStop::Cleared`]). `None` when the id is not listed.
    pub fn stop_agent(&mut self, id: &str) -> Option<AgentStop> {
        let at = self.now_stamp();
        let waiting = self.in_live_agent_group(id);
        // A cleared row is off the roster; nothing is left to act on even
        // while it waits for its group's resolution.
        let run = self
            .roster
            .agents
            .iter_mut()
            .find(|run| run.id == id && !run.hidden)?;
        if !run.interrupt() {
            run.hidden = true;
            // A cleared agent cannot stay on screen: the session view renders
            // from this row and the sweep is about to drop it. The boundary
            // repaints the main conversation, so the screen follows the row.
            if self.overlays.agent_view.as_deref() == Some(id) {
                self.close_agent_view();
            }
            self.discard_workspace_draft(id);
            self.forget_agent_selection(id);
            self.clamp_agent_selection();
            self.roster.agents_generation += 1;
            return Some(AgentStop::Cleared);
        }
        run.stopped_by_user = true;
        let notice = completion_due(run, waiting).then(|| stopped_notice(run, at));
        self.roster.agents_generation += 1;
        self.withdraw_agent_permissions(id);
        Some(AgentStop::Stopped(notice))
    }

    /// The lead stopped `id` (`agentkill`, `docs/agents/agent-tools.md`):
    /// settle the row as interrupted like the user's `x`, keeping any partial
    /// answer, but without marking it user-stopped. The row lingers naturally,
    /// offers no `x to clear`, and stays resumable. The lead's own result
    /// reported the stop, so no notice is owed; the recorded group entry
    /// still learns the outcome. `false` when nothing was running.
    pub fn stop_agent_by_lead(&mut self, id: &str) -> bool {
        let at = self.now_stamp();
        let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) else {
            return false;
        };
        if !run.interrupt() {
            return false;
        }
        let notice = stopped_notice(run, at);
        self.roster.agents_generation += 1;
        self.settle_agent_completion(&notice);
        self.withdraw_agent_permissions(id);
        true
    }

    /// The lead resumed `id` (`agentsend` on a settled agent,
    /// `docs/agents/agent-tools.md`): bring the row back from the roster, from
    /// the retired list with its transcript, or rebuilt from its prompt when
    /// even that is gone. It is marked background, since its group resolved
    /// long ago and only a notice can reach the lead. The continuation's
    /// first round then announces the message (`StreamEvent::Steered`), which
    /// reopens the row and records it.
    pub fn resume_agent(&mut self, id: &str, description: &str, agent_type: &str, prompt: &str) {
        if self.agent(id).is_none() {
            let retired = self
                .roster
                .retired_agents
                .iter()
                .position(|run| run.id == id)
                .map(|index| self.roster.retired_agents.remove(index))
                .unwrap_or(None);
            self.roster.agents.push(
                retired.unwrap_or_else(|| AgentRun::new(id, description, agent_type, prompt, true)),
            );
        }
        if let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) {
            run.background = true;
            run.hidden = false;
        }
        self.roster.agents_generation += 1;
    }

    /// Sweep one roster row whose linger expired. The boundary defers this
    /// while the user is inside that agent's session view. Also drops the
    /// selection/view if they pointed at it. The row retires rather than
    /// disappears: the newest [`zeroth_kernel::agents::AGENT_RETAINED_MAX`]
    /// are kept for a resume (`docs/agents/agent-tools.md` *Retention*).
    pub fn remove_agent(&mut self, id: &str) {
        let Some(index) = self.roster.agents.iter().position(|run| run.id == id) else {
            return;
        };
        let retired = self.roster.agents.remove(index);
        self.roster.retired_agents.push_back(retired);
        self.trim_retired_agents();
        self.roster.agents_generation += 1;
        if self.overlays.agent_view.as_deref() == Some(id) {
            self.close_agent_view();
        }
        self.discard_workspace_draft(id);
        self.forget_agent_selection(id);
        self.clamp_agent_selection();
    }

    /// Evict retired runs past the retention cap or the retired-byte budget
    /// (the newest is always kept).
    fn trim_retired_agents(&mut self) {
        const RETIRED_AGENT_MAX_BYTES: usize = 4 * 1024 * 1024;
        let mut total_bytes: usize = self
            .roster
            .retired_agents
            .iter()
            .map(Self::retired_run_bytes)
            .sum();
        while self.roster.retired_agents.len() > zeroth_kernel::agents::AGENT_RETAINED_MAX
            || (self.roster.retired_agents.len() > 1 && total_bytes > RETIRED_AGENT_MAX_BYTES)
        {
            let Some(evicted) = self.roster.retired_agents.pop_front() else {
                break;
            };
            total_bytes = total_bytes.saturating_sub(Self::retired_run_bytes(&evicted));
        }
    }

    /// Rough heap bytes held by one retired `AgentRun`.
    fn retired_run_bytes(run: &AgentRun) -> usize {
        run.streaming.as_ref().map_or(0, String::len)
            + run
                .history
                .iter()
                .map(|item| match item {
                    HistoryItem::Message(message) => message.text.len(),
                    HistoryItem::Tool(call) => {
                        call.arguments.as_deref().map_or(0, str::len) + call.output.len()
                    }
                    HistoryItem::Reasoning(reasoning) => reasoning.text.len(),
                    _ => 128,
                })
                .sum::<usize>()
    }

    /// A background agent completed: refresh its recorded group entry
    /// (status, counters, answer) so the Ctrl+O cell shows the final state.
    /// This is the one sanctioned mutation of a committed item, paid for with
    /// a generation bump (full cache re-render); the model-facing `output` is
    /// left alone so the wire history stays faithful. A
    /// [`resumed`](AgentNotice::resumed) notice carries no outcome, so the
    /// entry keeps the previous one until the run reports its own.
    pub fn settle_agent_completion(&mut self, notice: &AgentNotice) {
        if notice.resumed {
            return;
        }
        let counters = self
            .agent(&notice.id)
            .map(|run| (run.tokens, snapshot_tool_headers(run), run.tool_uses));
        let mut changed = false;
        for item in &mut self.conversation.history {
            let HistoryItem::AgentGroup(group) = item else {
                continue;
            };
            for entry in &mut group.agents {
                if entry.id != notice.id {
                    continue;
                }
                entry.status = notice.status;
                entry.secs = notice.secs;
                entry.result.clone_from(&notice.result);
                if let Some((tokens, headers, uses)) = &counters {
                    entry.tokens = *tokens;
                    entry.tool_headers.clone_from(headers);
                    entry.tool_uses = *uses;
                }
                changed = true;
            }
        }
        if changed {
            self.conversation.history_generation += 1;
        }
    }

    /// Hold a background completion until the lead reads it; `seq` is the
    /// board note that carries it there (sibling of
    /// [`defer_bg_completion`](App::defer_bg_completion)).
    pub fn defer_agent_notice(&mut self, notice: AgentNotice, seq: Option<u64>) {
        self.roster
            .pending_agents
            .push_back(super::Held { notice, seq });
    }

    /// Take the held completion that board note `seq` carried, now that the
    /// lead has read it (`StreamEvent::NoticeDelivered`).
    pub fn take_delivered_agent_notice(&mut self, seq: u64) -> Option<AgentNotice> {
        let index = self
            .roster
            .pending_agents
            .iter()
            .position(|held| held.seq == Some(seq))?;
        self.roster
            .pending_agents
            .remove(index)
            .map(|held| held.notice)
    }

    /// Drain held completions that no agent consumed, settled at the same
    /// turn ends as shell completions.
    pub fn take_pending_agent_notices(&mut self) -> Vec<super::Held<AgentNotice>> {
        self.roster.pending_agents.drain(..).collect()
    }

    /// Are completions waiting for a settle? (An idle arrival is dispatched
    /// immediately, like background shells.)
    #[must_use]
    pub fn has_pending_agent_notices(&self) -> bool {
        !self.roster.pending_agents.is_empty()
    }

    /// Record a settled agent notice (stamped) in history for the loop to
    /// commit.
    pub fn record_agent_notice(&mut self, notice: &AgentNotice) {
        self.conversation
            .history
            .push(HistoryItem::AgentNotice(notice.clone()));
    }

    /// Inject the viewed subagent's context window, from the boundary's model
    /// bookkeeping (sibling of
    /// [`set_agent_system_prompt`](App::set_agent_system_prompt)). A type
    /// that inherits the model uses the session's window; one pinned to a
    /// model whose window this session cannot know passes `None` (or 0), and
    /// the gauge is hidden. See `docs/agents/agent-context-gauge.md`.
    pub fn set_agent_context_window(&mut self, window: Option<u64>) {
        self.context.agent_context_window = window.filter(|&value| value > 0);
    }

    /// Inject the model the viewed subagent's type is pinned to (from
    /// `ReplySource::agent_model`, next to the window); `None` when it
    /// inherits the session's. See `docs/agents/agent-context-gauge.md`.
    pub fn set_agent_model(&mut self, model: Option<String>) {
        self.agent_model = model.filter(|name| !name.trim().is_empty());
    }

    /// Open an agent's session view (Enter on the roster selection). The pick
    /// is remembered as where the next ↓ returns.
    pub fn open_agent_view(&mut self, id: &str) {
        if self.fullscreen && self.overlays.agent_view.as_deref() != Some(id) {
            self.swap_workspace_draft(Some(id));
        }
        self.overlays.agent_view = Some(id.to_string());
        self.roster.agent_selection_memory = Some(id.to_string());
        self.shortcuts_open = false;
        self.composer.backtrack = Backtrack::default();
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
    }

    /// Leave the agent session view, back to the main conversation.
    pub fn close_agent_view(&mut self) {
        if self.fullscreen && self.overlays.agent_view.is_some() {
            self.swap_workspace_draft(None);
        }
        self.overlays.agent_view = None;
    }

    /// A message typed into a running agent's session: park it on that
    /// agent's queue (`docs/input/queue.md`). It shows above the box until
    /// the agent's loop takes it at a round boundary, where
    /// [`StreamEvent::Steered`] turns it into a real user message on that
    /// transcript — the main session's steering one level down.
    ///
    /// The registry, not the roster, decides between this and
    /// [`agent_chat`](App::agent_chat): only it knows whether the loop still
    /// runs, and a status lagging by one event would either strand the row or
    /// record the message twice.
    pub fn queue_agent_chat(&mut self, id: &str, text: &str) {
        if let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) {
            run.queue_chat(text);
            self.roster.agents_generation += 1;
        }
    }

    /// **Tab** in an agent session view: park the text as a follow-up turn
    /// for the agent on screen, on its own queue rather than the main
    /// session's (`App::composer.queued`, which Tab used to reach: a message
    /// typed into a subagent then ran as a follow-up turn of the lead once the
    /// lead's turn ended). It waits below the steered rows until the agent's
    /// loop settles, then the boundary hands it over as a chat continuation.
    /// See `docs/input/queue.md`. No-op when no session view is open.
    pub fn queue_agent_followup(&mut self, text: &str) {
        let Some(id) = self.overlays.agent_view.clone() else {
            return;
        };
        if let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id) {
            run.queue_followup(text);
            self.roster.agents_generation += 1;
        }
    }

    /// Tab's full path in an agent session view: consume the composer, record
    /// the text for ↑ recall (a queued message recalls like a submitted one,
    /// as [`queue_draft`](App::queue_draft) does), and park it as that agent's
    /// next follow-up turn.
    pub(super) fn queue_agent_draft(&mut self) {
        let text = self.take_input();
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.input_history.record(&text);
        self.queue_agent_followup(&text);
    }

    /// Take `id`'s next follow-up turn; the boundary drains one per settle,
    /// mirroring [`drain_next_batch`](App::drain_next_batch) one level down.
    /// Takes an id rather than the viewed agent, because an agent settles
    /// whether or not its session is on screen.
    pub fn take_agent_followup(&mut self, id: &str) -> Option<String> {
        let run = self.roster.agents.iter_mut().find(|run| run.id == id)?;
        let text = run.take_followup()?;
        self.roster.agents_generation += 1;
        Some(text)
    }

    /// Ids of every agent with a follow-up turn waiting, for the boundary's
    /// per-settle sweep. Usually empty, so the per-tick cost is one
    /// `is_empty` per row.
    #[must_use]
    pub fn agents_awaiting_followup(&self) -> Vec<String> {
        self.roster
            .agents
            .iter()
            .filter(|run| !run.followups.is_empty())
            .map(|run| run.id.clone())
            .collect()
    }

    /// Alt+Up in an agent session view: pull that agent's last follow-up back
    /// into the composer to edit, extend or drop; earlier ones stay queued
    /// (twin of [`recall_last_queued`](App::recall_last_queued)). Returns
    /// whether anything came back.
    pub(super) fn recall_last_agent_followup(&mut self) -> bool {
        let Some(id) = self.overlays.agent_view.clone() else {
            return false;
        };
        let Some(text) = self
            .roster
            .agents
            .iter_mut()
            .find(|run| run.id == id)
            .and_then(AgentRun::take_last_followup)
        else {
            return false;
        };
        self.roster.agents_generation += 1;
        self.recall_input(&text);
        true
    }

    /// Alt+Up's full path in an agent session view: the deliberate backlog
    /// first (that agent's last follow-up turn), and only when none is left
    /// the message its loop has not read, which requires asking the registry
    /// ([`Action::ReclaimAgentChat`]). These are the main session's two Alt+Up
    /// arms one level down; it never falls through to the main session's
    /// backlog, which belongs to a conversation the user is not looking at.
    pub(super) fn recall_agent_pending(&mut self) -> Action {
        if self.recall_last_agent_followup() {
            return Action::None;
        }
        match self.viewed_agent() {
            Some(run) if !run.queued.is_empty() => Action::ReclaimAgentChat { id: run.id.clone() },
            _ => Action::None,
        }
    }

    /// The boundary's answer to [`Action::ReclaimAgentChat`]: the loop had
    /// not read `text`, so drop its pending row and put it back in the
    /// composer to edit, extend or drop (twin of
    /// [`recall_steered`](App::recall_steered)).
    pub fn recall_agent_chat(&mut self, id: &str, text: &str) {
        if let Some(run) = self.roster.agents.iter_mut().find(|run| run.id == id)
            && let Some(index) = run.queued.iter().rposition(|pending| pending == text)
        {
            run.queued.remove(index);
            self.roster.agents_generation += 1;
        }
        self.recall_input(text);
    }

    /// A chat message that started a continuation run on a settled agent:
    /// record it on the agent's transcript right away (the run carries it as
    /// its newest user turn, so no round boundary announces it) and reopen
    /// the row so the continuation's events fold in. The idle-submit half of
    /// [`queue_agent_chat`](App::queue_agent_chat).
    ///
    /// The run answers the user, so its settle owes the lead a notice naming
    /// the message ([`AgentRun::user_messages`]) — foreground too, since its
    /// group resolved before this conversation existed
    /// (`docs/agents/agent-tools.md`).
    ///
    /// The restart itself is news once the agent had settled: the lead last
    /// heard it end and would otherwise keep believing that, free to redo the
    /// work meanwhile. The [`resumed`](AgentNotice::resumed) notice that says
    /// otherwise comes back for the loop to post; none while the lead still
    /// waits on the agent in a live group, whose result carries the run.
    pub fn agent_chat(&mut self, id: &str, text: &str) -> Option<AgentNotice> {
        let at = self.now_stamp();
        let waiting = self.in_live_agent_group(id);
        let run = self.roster.agents.iter_mut().find(|run| run.id == id)?;
        let previous = run.status;
        if previous.is_final() {
            run.reopen();
        }
        run.push_user_message(text);
        run.user_messages.push(text.to_string());
        self.roster.agents_generation += 1;
        (previous.is_final() && !waiting).then(|| restart_notice(run, previous, at))
    }

    /// Should ↓ open the roster selection? Mirrors
    /// [`background_focusable`](App::background_focusable): an idle-looking
    /// composer plus at least one visible roster row.
    pub(super) fn agent_selectable(&self) -> bool {
        !self.visible_agents().is_empty()
            && self.editor.input.is_empty()
            && !self.shell_mode
            && self.command_menu.is_none()
            && self.overlays.file_search.is_none()
    }

    /// Where ↓ opens the roster selection: the last picked agent's row if it
    /// is still listed, else `0` (the `● main` row). This makes stepping
    /// between agents resume where the previous visit left off instead of
    /// restarting at `main` (`docs/agents/agent-tool.md`). Entering a session
    /// view counts as a pick, so Enter-then-↓ returns to that agent; walking
    /// the `❯` onto `● main` forgets it.
    pub(super) fn agent_selection_start(&self) -> usize {
        let Some(id) = self.roster.agent_selection_memory.as_deref() else {
            return 0;
        };
        self.visible_agents()
            .iter()
            .position(|run| run.id == id)
            .map_or(0, |index| index + 1)
    }

    /// Remember the row the selection just landed on. Landing on `● main`
    /// forgets, so the next ↓ opens on `main` again.
    fn remember_agent_selection(&mut self, selected: usize) {
        self.roster.agent_selection_memory = selected
            .checked_sub(1)
            .and_then(|index| self.visible_agents().get(index).map(|run| run.id.clone()));
    }

    /// Drop the memory when it points at `id` as that agent leaves the roster;
    /// ↓ then falls back to `● main`.
    fn forget_agent_selection(&mut self, id: &str) {
        if self.roster.agent_selection_memory.as_deref() == Some(id) {
            self.roster.agent_selection_memory = None;
        }
    }

    /// Keep the selection on a real row while the roster shrinks.
    fn clamp_agent_selection(&mut self) {
        let rows = self.visible_agents().len();
        if rows == 0 {
            self.agent_selection = None;
        } else if let Some(selected) = self.agent_selection {
            self.agent_selection = Some(selected.min(rows));
        }
    }

    /// Keys while the ↓ roster selection is active, following the
    /// [`on_key_background_focus`](App::on_key_background_focus) contract:
    /// ↑/↓ move (↑ from `main` steps back onto the footer's shell indicator
    /// when a shell runs — the reverse of ↓'s walk — else exits to the
    /// composer), Enter views (`main` leaves an open agent view), `x` stops
    /// the selected agent, Esc/Ctrl+C dismiss, and any other key clears the
    /// selection and falls through.
    pub(super) fn on_key_agent_selection(&mut self, key: KeyEvent) -> Option<Action> {
        let selected = self.agent_selection?;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.agent_selection = None;
            return Some(Action::None);
        }
        let rows = self.visible_agents().len();
        match key.code {
            KeyCode::Down => {
                let next = (selected + 1).min(rows);
                self.agent_selection = Some(next);
                self.remember_agent_selection(next);
                Some(Action::None)
            }
            KeyCode::Up => {
                if selected == 0 {
                    // Retrace ↓: `● main` steps onto the footer's shell
                    // indicator while a shell runs (a second ↑ dismisses it
                    // to the composer), otherwise straight to the composer.
                    self.agent_selection = None;
                    if self.background_focusable() {
                        self.background_focus = true;
                    }
                } else {
                    let previous = selected - 1;
                    self.agent_selection = Some(previous);
                    self.remember_agent_selection(previous);
                }
                Some(Action::None)
            }
            KeyCode::Enter
                if !key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
            {
                if selected == 0 {
                    // `● main`: return from an open agent view, or simply
                    // close the selection when already in the main session.
                    self.agent_selection = None;
                    if self.overlays.agent_view.take().is_some() {
                        return Some(Action::LeaveAgentView);
                    }
                    return Some(Action::None);
                }
                let chosen = self
                    .visible_agents()
                    .get(selected - 1)
                    .map(|run| run.id.clone());
                let Some(id) = chosen else {
                    return Some(Action::None);
                };
                // The selection hands over to the view: the composer takes
                // the keys again and the `❯` goes with the selection; the
                // roster marks the viewed agent with a filled bullet instead
                // (`ui::agent_list_lines`).
                self.agent_selection = None;
                if self.overlays.agent_view.as_deref() == Some(id.as_str()) {
                    return Some(Action::None);
                }
                self.open_agent_view(&id);
                Some(Action::ViewAgent(id))
            }
            KeyCode::Char('x') if selected > 0 => {
                let target = self
                    .visible_agents()
                    .get(selected - 1)
                    .map(|run| run.id.clone());
                target.map_or(Some(Action::None), |id| Some(Action::StopAgent(id)))
            }
            KeyCode::Esc => {
                self.agent_selection = None;
                Some(Action::None)
            }
            _ => {
                self.agent_selection = None;
                None
            }
        }
    }
}
