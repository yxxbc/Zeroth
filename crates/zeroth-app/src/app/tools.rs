//! Tool-call bookkeeping: the parallel batch queue, the running call's live
//! output, and how a call resolves.
//! See `docs/tools/tools.md` and `docs/tools/parallel-tools.md`.

use super::*;
use zeroth_kernel::stream::RoundCall;

pub use zeroth_model::tools::{
    EMPTY_LIVE_TAIL, ERROR_TOOL_OUTPUT, INTERRUPT_TOOL_OUTPUT, LIVE_ACTIVE_SPAN, LiveTail,
    PathDisplay, ToolCall, ToolStatus, apply_tool_screen,
};

/// A call's wire identity as a batch announcement stamps it — the provider's
/// id, the call's position in its round and the model's verbatim arguments —
/// all `None` for a batch no round announced. Named fields rather than a
/// tuple: the id and the arguments are both `Option<String>`, and a swap
/// between them would still compile.
#[derive(Debug, Clone, Default)]
struct Identity {
    call_id: Option<String>,
    position: Option<usize>,
    arguments: Option<String>,
}

/// A tool round as the backend announced it ([`StreamEvent::RoundCalls`]):
/// the batch id its records share, and its calls in the model's order with a
/// cursor per kind — the visible calls pair with the batch announcement in
/// order, the task calls with their results in order, the agent launches by
/// the ids their specs carry — so every record the round resolves into is
/// stamped with the provider's id for *that* call (`docs/providers/prompt-caching.md`).
#[derive(Debug)]
pub(crate) struct OpenRound {
    pub(super) batch: u64,
    calls: Vec<RoundCall>,
    batch_announced: bool,
    tasks_taken: usize,
}

impl OpenRound {
    /// The next task call of the round, in the model's order — task calls
    /// resolve through their own events, one per call, in that order
    /// (`docs/tools/task-tools.md`) — with its position in the round.
    pub(super) fn take_task_call(&mut self) -> Option<(usize, &RoundCall)> {
        let index = self.tasks_taken;
        self.tasks_taken += 1;
        self.calls
            .iter()
            .enumerate()
            .filter(|(_, call)| zeroth_state::tasks::is_task_tool(&call.name))
            .nth(index)
    }

    /// The round's calls that get a cell — everything but a task call (no
    /// cell anywhere, `docs/tools/task-tools.md`) and an agent launch (its own
    /// group cell, `docs/agents/agent-tool.md`) — in the model's order, which is
    /// the order the batch announcement lists them in, each with its
    /// position in the round.
    fn visible(&self) -> impl Iterator<Item = (usize, &RoundCall)> {
        self.calls.iter().enumerate().filter(|(_, call)| {
            !zeroth_state::tasks::is_task_tool(&call.name)
                && call.name != zeroth_tools::AGENT_TOOL_NAME
        })
    }

    /// Where the call `id` sits in the round — how a subagent launch, which
    /// carries its call's id on its spec, learns its position.
    pub(super) fn position_of(&self, id: &str) -> Option<usize> {
        self.calls.iter().position(|call| call.id == id)
    }
}

impl App {
    /// The backend announced a tool round ([`StreamEvent::RoundCalls`]): open
    /// it under a fresh batch id so the records its cells resolve into share
    /// one round and carry the provider's own call ids.
    pub fn open_round(&mut self, calls: Vec<RoundCall>) {
        // The round's calls are all made: nothing more of them streams
        // (docs/ui/write-streaming.md).
        self.turn.tool_drafts.seal();
        self.next_batch += 1;
        self.round = Some(OpenRound {
            batch: self.next_batch,
            calls,
            batch_announced: false,
            tasks_taken: 0,
        });
    }

    /// The batch id of the round announced last, while one is open.
    #[must_use]
    pub fn open_round_batch(&self) -> Option<u64> {
        self.round.as_ref().map(|round| round.batch)
    }
    /// Announce a **parallel batch** of tool calls the model requested this
    /// round (each [`ToolCallSummary`]'s `name`/`args` for the `● name(args)`
    /// header), all queued as [`ToolStatus::Waiting`] so the live region shows
    /// every call at once — the ones not yet running as `⎿ Waiting…`. Each
    /// call's `ToolStart` flips its cell to `Running` in the model's order,
    /// whether the batch executes serially or on the worker pool, via
    /// [`start_tool`](App::start_tool). Called by the boundary on a
    /// [`zeroth_kernel::stream::StreamEvent::ToolBatch`]; a backend that never batches
    /// (the `!` shell, the dummy's lone calls) skips it and a lone
    /// [`start_tool`](App::start_tool) still works. See `docs/tools/parallel-tools.md`.
    pub fn start_tool_batch(&mut self, items: &[ToolCallSummary]) {
        // The round came back: a request that was retrying, or waiting for a
        // lost connection, got through — the wires that deliver a call whole
        // stream no delta ahead of this (`docs/providers/offline.md`).
        if let Some(status) = self.turn.status.as_mut() {
            status.recovered();
        }
        // One id per announced batch: what tells the renderer a run of MCP
        // cells was **parallel** (one `Called deepwiki 2 times` line) from two
        // sequential single calls that merely landed next to each other in
        // history (`docs/tools/mcp.md`). The round announced ahead of this batch
        // (docs/providers/prompt-caching.md) names it and, in the model's order, the
        // provider's id of each visible call — the announcement lists exactly
        // those, in that order, so the k-th cell is the k-th visible call. A
        // count that disagrees stamps no ids rather than guessing; a batch no
        // round announced (the offline dummy, a scripted test) numbers itself.
        let (batch, ids): (u64, Vec<Identity>) = match self.round.as_mut() {
            Some(round) if !round.batch_announced => {
                round.batch_announced = true;
                let visible: Vec<(usize, &RoundCall)> = round.visible().collect();
                let ids = if visible.len() == items.len() {
                    visible
                        .iter()
                        .map(|(position, call)| Identity {
                            call_id: Some(call.id.clone()),
                            position: Some(*position),
                            arguments: Some(call.arguments.clone()),
                        })
                        .collect()
                } else {
                    // The announcement still names its calls: route each cell
                    // by the id its summary carries even when no round lined
                    // the ids up (a scripted batch).
                    items
                        .iter()
                        .map(|item| Identity {
                            call_id: item.call_id.clone(),
                            ..Identity::default()
                        })
                        .collect()
                };
                (round.batch, ids)
            }
            _ => {
                self.next_batch += 1;
                let ids = items
                    .iter()
                    .map(|item| Identity {
                        call_id: item.call_id.clone(),
                        ..Identity::default()
                    })
                    .collect();
                (self.next_batch, ids)
            }
        };
        // The round's previews are queued cells now: each `Write` cell takes
        // its own (docs/ui/write-streaming.md).
        self.turn
            .tool_drafts
            .adopt(items.iter().map(|item| item.name.as_str()));
        self.tool_revision += 1;
        self.turn.tool_queue = items
            .iter()
            .zip(ids)
            .map(|(item, identity)| ToolCall {
                name: item.name.clone(),
                args: item.args.clone(),
                status: ToolStatus::Waiting,
                output: String::new(),
                timestamp: String::new(), // stamped when it finishes (see end_tool)
                shell: false,
                truncated: false,
                context_output: None,
                // The model's own arguments, from the round: what a call that
                // never reaches its `ToolStart` is recorded with — a waiting
                // sibling an Esc resolves still replays exactly as the model
                // made it (docs/input/interrupt.md). The call's own `ToolStart`
                // replaces them (`start_tool`): a `PreToolUse` hook may have
                // rewritten what runs.
                arguments: identity.arguments,
                approval_note: None,
                batch: Some(batch),
                call_id: identity.call_id,
                position: identity.position,
                run: zeroth_kernel::stream::ToolRun::default(),
            })
            .collect();
    }

    /// Begin a tool call that named no id — see
    /// [`start_tool_for`](App::start_tool_for): the `!` shell, a lone scripted
    /// call.
    pub fn start_tool(&mut self, name: &str, args: &str, arguments: Option<&str>) {
        self.start_tool_for(None, name, args, arguments);
    }

    /// Begin the tool call `id` names: mark *that* cell `Running` so the
    /// bottom region shows it before any output arrives.
    ///
    /// A call the batch announced (`start_tool_batch`) is found by its
    /// `call_id` and flipped from `Waiting` to `Running` — the batch's
    /// `(name, args)` are authoritative and equal the ones passed here (both
    /// come from the same backend summary), so primarily the status changes,
    /// plus the `arguments`: the ones this call actually runs with, replacing
    /// whatever its round announced (a `PreToolUse` hook may have rewritten
    /// them, `docs/tools/hooks.md`). `id` is also what lets **several cells
    /// run at once**: each start flips its own call, and every later event
    /// carrying the same id lands on it (`docs/tools/parallel-tools.md`).
    ///
    /// `None` keeps the serial path's rule: flip the front if it is waiting,
    /// else push a fresh `Running` call (an empty queue — the `!` shell, the
    /// dummy's lone calls).
    ///
    /// `arguments` is the model's verbatim JSON, `None` when the caller has
    /// none ([`ToolCall::arguments`]). It is a **parameter, not a follow-up
    /// setter**, unlike [`set_tool_note`](App::set_tool_note): a note is
    /// optional and conditional, while every backend call has arguments, and
    /// a second call that a future path could forget would drop them
    /// silently — the derived context would quietly fall back to the lossy
    /// summary with nothing to notice.
    pub fn start_tool_for(
        &mut self,
        id: Option<&str>,
        name: &str,
        args: &str,
        arguments: Option<&str>,
    ) {
        // A lone call (no batch announced it) is the round coming back too.
        if let Some(status) = self.turn.status.as_mut() {
            status.recovered();
        }
        // This call's live rows are over; its siblings' are not.
        self.tool_live.remove(Self::live_key(id));
        // A new command has run no time yet: the boundary injects its clock
        // before the next draw, and until then the previous command's last
        // reading must not stamp this call's first live rows
        // ([`LiveTail::apply`]).
        self.command_elapsed = None;
        self.tool_revision += 1;
        let arguments = arguments.map(str::to_string);
        if let Some(index) = id.and_then(|id| self.tool_index_of(id)) {
            let tool = &mut self.turn.tool_queue[index];
            tool.status = ToolStatus::Running;
            // A start with no verbatim arguments (a hand-scripted event) leaves
            // the round's pre-stamped ones in place rather than dropping them.
            if arguments.is_some() {
                tool.arguments = arguments;
            }
            return;
        }
        if id.is_none()
            && let Some(front) = self.turn.tool_queue.front_mut()
            && front.status == ToolStatus::Waiting
        {
            front.status = ToolStatus::Running;
            if arguments.is_some() {
                front.arguments = arguments;
            }
            return;
        }
        // A call no batch announced is its round's whole announcement — when
        // it is the only call: pushed behind live ones, pairing drafts by
        // order could hand a cell another's file, so nothing previews
        // (docs/ui/write-streaming.md).
        if self.turn.tool_queue.is_empty() {
            self.turn.tool_drafts.adopt([name]);
        } else {
            self.turn.tool_drafts.clear();
        }
        self.turn.tool_queue.push_back(ToolCall {
            name: name.to_string(),
            args: args.to_string(),
            arguments,
            status: ToolStatus::Running,
            output: String::new(),
            timestamp: String::new(), // stamped when it finishes (see end_tool)
            shell: false,
            truncated: false,
            context_output: None,
            approval_note: None,
            // A lone call is nobody's batch sibling.
            batch: None,
            call_id: id.map(str::to_string),
            position: None,
            run: zeroth_kernel::stream::ToolRun::default(),
        });
    }

    /// The live queue position of the call the wire id `id` names.
    fn tool_index_of(&self, id: &str) -> Option<usize> {
        self.turn
            .tool_queue
            .iter()
            .position(|tool| tool.call_id.as_deref() == Some(id))
    }

    /// The key a call's live bookkeeping is stored under: its routing id, or
    /// the empty key for the queue-front call no id announced.
    fn live_key(id: Option<&str>) -> &str {
        id.unwrap_or("")
    }

    /// The running call `id` names, when it is in the live queue — what every
    /// live-output and provenance event targets, so chunks from two calls
    /// running at once never land on each other's cell.
    fn running_tool_mut(&mut self, id: Option<&str>) -> Option<&mut ToolCall> {
        let index = match id {
            Some(id) => self.tool_index_of(id)?,
            None => (!self.turn.tool_queue.is_empty()).then_some(0)?,
        };
        self.turn
            .tool_queue
            .get_mut(index)
            .filter(|tool| tool.status == ToolStatus::Running)
    }

    /// Mark the running tool's output as **truncated** (set by the boundary just
    /// before [`end_tool`] when a `!` command's output exceeded the in-memory
    /// cap): the cell will append a dim `…` marker at the end of the expanded
    /// output. No-op when no tool is running. See `docs/input/shell-command.md`.
    ///
    /// [`end_tool`]: App::end_tool
    pub fn set_tool_truncated(&mut self) {
        self.set_tool_truncated_for(None);
    }

    /// [`set_tool_truncated`](App::set_tool_truncated) for the call `id`
    /// names.
    pub fn set_tool_truncated_for(&mut self, id: Option<&str>) {
        if let Some(tool) = self.running_tool_mut(id) {
            tool.truncated = true;
        }
    }

    /// Record how the **running** call ran — its exit code, its duration,
    /// why it failed — as the event resolving it stated
    /// ([`zeroth_kernel::stream::StreamEvent::ToolEnd`]'s `run` and its siblings'),
    /// set by the boundary just before the resolution so the recorded call
    /// and its rollout line keep them (`docs/state/rollout-records.md`). A no-op
    /// unless the front call is [`ToolStatus::Running`]: a batch sibling
    /// still waiting has not run.
    pub fn set_tool_run(&mut self, run: zeroth_kernel::stream::ToolRun) {
        self.set_tool_run_for(None, run);
    }

    /// [`set_tool_run`](App::set_tool_run) for the call `id` names — the
    /// batch's other running cells keep their own.
    pub fn set_tool_run_for(&mut self, id: Option<&str>, run: zeroth_kernel::stream::ToolRun) {
        if let Some(tool) = self.running_tool_mut(id) {
            tool.run = run;
        }
    }

    /// Record how the **running** tool came to run without the user — the
    /// auto mode classifier's `Allowed by auto mode classifier` — so the
    /// resolved cell appends it as a dim `⎿` row (the boundary's handler for
    /// [`zeroth_kernel::stream::StreamEvent::ToolNote`]; see `docs/state/permissions.md`),
    /// after any note the call already carries ([`ToolCall::add_note`]). A
    /// no-op unless the call is [`ToolStatus::Running`] — the note always
    /// follows its call's `ToolStart`.
    pub fn set_tool_note(&mut self, note: &str) {
        self.set_tool_note_for(None, note);
    }

    /// [`set_tool_note`](App::set_tool_note) for the call `id` names.
    pub fn set_tool_note_for(&mut self, id: Option<&str>, note: &str) {
        if let Some(tool) = self.running_tool_mut(id) {
            tool.add_note(note);
        }
    }

    /// Append a chunk of live output to the **running** call at the front of
    /// the queue so its cell tails the output as it streams (the boundary's
    /// handler for [`zeroth_kernel::stream::StreamEvent::ToolOutput`]; see
    /// `docs/ui/tool-streaming.md`). A no-op unless the call is
    /// [`ToolStatus::Running`] — a `Waiting` batch sibling has not started and an
    /// empty queue has nothing to tail. Does **not** count tokens: the tally is
    /// charged once from the authoritative `ToolEnd` output in
    /// [`end_tool`](App::end_tool), which overwrites this partial, so the live
    /// tail and the final cell never double-count. Text appended after a
    /// [`push_tool_screen`](App::push_tool_screen)'s live rows makes them
    /// final: the next screen update replaces nothing of them.
    pub fn push_tool_output(&mut self, chunk: &str) {
        self.push_tool_output_for(None, chunk);
    }

    /// [`push_tool_output`](App::push_tool_output) for the call `id` names —
    /// the chunk lands on that cell even while its siblings stream too.
    pub fn push_tool_output_for(&mut self, id: Option<&str>, chunk: &str) {
        let key = Self::live_key(id).to_string();
        let Some(tool) = self.running_tool_mut(id) else {
            return;
        };
        tool.output.push_str(chunk);
        self.tool_live.remove(&key);
        self.tool_revision += 1;
    }

    /// Apply a running command's live update to the call
    /// ([`zeroth_kernel::stream::StreamEvent::ToolScreen`],
    /// `docs/tools/interactive-shell.md`): `settled` is final text appended for
    /// good, `live` the rows that replace the `live` appended last time — so
    /// a redrawn progress bar is one row changing in place. Like
    /// [`push_tool_output`](App::push_tool_output) it counts no tokens and is
    /// a no-op unless the call is running. Each live row that changed
    /// is stamped with the command's own clock as last injected
    /// ([`set_command_elapsed`](App::set_command_elapsed) — at most a frame
    /// stale), which is what lets the running cell's window follow the rows
    /// still moving ([`LiveTail::anchor`], `docs/ui/tool-streaming.md`).
    pub fn push_tool_screen(&mut self, settled: &str, live: &str) {
        self.push_tool_screen_for(None, settled, live);
    }

    /// [`push_tool_screen`](App::push_tool_screen) for the call `id` names.
    pub fn push_tool_screen_for(&mut self, id: Option<&str>, settled: &str, live: &str) {
        let key = Self::live_key(id).to_string();
        let now = self.command_elapsed.unwrap_or_default();
        let mut tail = self.tool_live.remove(&key).unwrap_or_default();
        let Some(tool) = self.running_tool_mut(id) else {
            // The call is gone (or never started): its rows have nowhere to
            // land, and the id will not come back.
            return;
        };
        tail.apply(&mut tool.output, settled, live, now);
        self.tool_live.insert(key, tail);
        self.tool_revision += 1;
    }

    /// Replace the running call's header summary with the executor's refined
    /// one ([`zeroth_kernel::stream::StreamEvent::ToolTitle`]) — a `bash_session`
    /// call's session command beside its typed keys.
    pub fn set_tool_title(&mut self, title: &str) {
        self.set_tool_title_for(None, title);
    }

    /// [`set_tool_title`](App::set_tool_title) for the call `id` names.
    pub fn set_tool_title_for(&mut self, id: Option<&str>, title: &str) {
        if let Some(tool) = self.running_tool_mut(id) {
            title.clone_into(&mut tool.args);
            self.tool_revision += 1;
        }
    }

    /// The running call's revision — see the field.
    #[must_use]
    pub fn tool_revision(&self) -> u64 {
        self.tool_revision
    }

    /// The front call's live rows and when each last changed — what the
    /// running cell's window follows ([`LiveTail`]). Empty when no call is
    /// running, and for a call that has streamed no screen update; a call
    /// with an id reads its own through
    /// [`live_tail_for`](App::live_tail_for).
    #[must_use]
    pub fn live_tail(&self) -> &LiveTail {
        self.tool_live
            .get(Self::live_key(None))
            .unwrap_or(&EMPTY_LIVE_TAIL)
    }

    /// The **live rows** of `tool`'s call, keyed by its routing id: the tail
    /// its running cell follows while a sibling call streams its own. An
    /// empty tail for a call that has not streamed a screen update.
    #[must_use]
    pub fn live_tail_for(&self, tool: &ToolCall) -> &LiveTail {
        self.tool_live
            .get(Self::live_key(tool.call_id.as_deref()))
            .unwrap_or(&EMPTY_LIVE_TAIL)
    }

    /// The tool currently at the front of the live queue — the running (or, in
    /// the brief gap between a batch's calls, about-to-run) call, if any.
    #[must_use]
    pub fn current_tool(&self) -> Option<&ToolCall> {
        self.turn.tool_queue.front()
    }

    /// The whole live tool queue, front-first: the running/next call followed by
    /// any [`ToolStatus::Waiting`] batch siblings. The renderer walks this to show
    /// every call in a parallel batch (the running one live, the rest as
    /// `⎿ Waiting…`). Empty when no tool is in flight. See `docs/tools/parallel-tools.md`.
    #[must_use]
    pub fn tool_queue(&self) -> &VecDeque<ToolCall> {
        &self.turn.tool_queue
    }

    /// The call Ctrl+B should hand to the background: the first running cell
    /// that offers the hand-off (a `Bash`, a session wait, the `!` shell),
    /// with its wire id. `None` when no such call is running — the key then
    /// raises the **global** latch, which the agent group's or the shell's
    /// wait loop consumes (a `!` shell cell names no call).
    ///
    /// Naming the call is what keeps a parallel batch honest: the hint is
    /// drawn under each running command, and the user's key press backgrounds
    /// the first of them — never whichever runner happens to poll first
    /// (`docs/tools/background.md`).
    #[must_use]
    pub fn background_target(&self) -> Option<&str> {
        self.turn
            .tool_queue
            .iter()
            .filter(|tool| tool.status == ToolStatus::Running && tool.backgroundable())
            .find_map(|tool| tool.call_id.as_deref())
    }

    /// Finish the in-flight tool call with its final `output` and outcome
    /// (`ok` → [`ToolStatus::Ok`], else [`ToolStatus::Failed`]), record it in the
    /// history, and remove it from the front of the live queue — the next batch
    /// sibling (if any) becomes the front. Returns the finished call (for the
    /// event loop to commit to scrollback), or `None` if no tool was running.
    pub fn end_tool(&mut self, output: &str, ok: bool) -> Option<ToolCall> {
        self.end_tool_for(None, output, ok)
    }

    /// [`end_tool`](App::end_tool) for the call `id` names — the batch's
    /// cells resolve independently, in whatever order their events land
    /// (the agent loop still records them in the model's order,
    /// `docs/tools/parallel-tools.md`).
    pub fn end_tool_for(&mut self, id: Option<&str>, output: &str, ok: bool) -> Option<ToolCall> {
        let status = if ok {
            ToolStatus::Ok
        } else {
            ToolStatus::Failed
        };
        self.resolve_tool(id, output, None, status)
    }

    /// Resolve **every** call still in the live queue as
    /// [`ToolStatus::Failed`] with `output` — the running (or asked-about)
    /// front call and each `⎿ Waiting…` sibling behind it, in the batch's
    /// order — recording each one exactly as [`end_tool`](App::end_tool)
    /// would, and return them for the boundary to commit. What a turn's death
    /// owes its batch: an Esc ([`INTERRUPT_TOOL_OUTPUT`]) or a backend error
    /// ([`ERROR_TOOL_OUTPUT`]) ends every call the model asked for at once,
    /// and a call that never started is still a call the model made — its
    /// cell stays on screen and its record keeps it in the next request's
    /// context (`docs/input/interrupt.md`). Empty when nothing was in flight.
    ///
    /// Each record says why it failed (`kind`), and the running call how
    /// long it had run: the command clock the running cell displays, so to
    /// within a frame. A sibling still waiting never ran, so it has no
    /// duration (`docs/state/rollout-records.md`).
    pub(super) fn fail_live_queue(
        &mut self,
        output: &str,
        kind: zeroth_kernel::stream::ToolErrorKind,
    ) -> Vec<ToolCall> {
        let ran_for = self
            .command_elapsed
            .map(zeroth_kernel::stream::ToolRun::millis);
        let mut resolved = Vec::with_capacity(self.turn.tool_queue.len());
        while let Some(front) = self.turn.tool_queue.front_mut() {
            front.run = zeroth_kernel::stream::ToolRun {
                duration_ms: ran_for.filter(|_| front.status == ToolStatus::Running),
                ..zeroth_kernel::stream::ToolRun::refused(kind)
            };
            let Some(tool) = self.end_tool(output, false) else {
                break;
            };
            resolved.push(tool);
        }
        self.tool_live.clear();
        resolved
    }

    /// Resolve the in-flight call as **refused at the permission prompt**: red
    /// like any failure, with `display` on the cell and `result` — the longer
    /// stop-and-wait instruction the *model* reads, carrying Tab's amend
    /// feedback — kept beside it as [`ToolCall::context_output`] so the derived
    /// context replays what was really sent. The boundary's handler for
    /// [`zeroth_kernel::stream::StreamEvent::ToolRejected`]. See `docs/state/permissions.md`.
    pub fn reject_tool(&mut self, display: &str, result: &str) -> Option<ToolCall> {
        self.reject_tool_for(None, display, result)
    }

    /// [`reject_tool`](App::reject_tool) for the call `id` names.
    pub fn reject_tool_for(
        &mut self,
        id: Option<&str>,
        display: &str,
        result: &str,
    ) -> Option<ToolCall> {
        self.resolve_tool(id, display, Some(result.to_string()), ToolStatus::Failed)
    }

    /// Resolve the in-flight call as **answered by the user** — the
    /// `AskUserQuestion` submission (`docs/tools/ask.md`): green, with the
    /// `User answered Zeroth's questions:` cell text on `display` and the
    /// model-facing answers JSON kept beside it as
    /// [`ToolCall::context_output`], [`reject_tool`](Self::reject_tool)'s
    /// green twin. The boundary's handler for
    /// [`zeroth_kernel::stream::StreamEvent::ToolAnswered`].
    pub fn answer_tool(&mut self, display: &str, result: &str) -> Option<ToolCall> {
        self.answer_tool_for(None, display, result)
    }

    /// [`answer_tool`](App::answer_tool) for the call `id` names.
    pub fn answer_tool_for(
        &mut self,
        id: Option<&str>,
        display: &str,
        result: &str,
    ) -> Option<ToolCall> {
        self.resolve_tool(id, display, Some(result.to_string()), ToolStatus::Ok)
    }

    /// Resolve the in-flight tool call as **moved to the background** (a
    /// `run_in_background` bash call, or Ctrl+B on a running command):
    /// [`ToolStatus::Backgrounded`], with `output` holding the model-facing
    /// launch text (interim-output path + completion promise) that the cell never shows —
    /// it renders the fixed `⎿ Running in the background (↓ to manage)` row.
    /// The boundary's handler for `StreamEvent::ToolBackgrounded`. See
    /// `docs/tools/background.md`.
    pub fn background_tool(&mut self, output: &str) -> Option<ToolCall> {
        self.background_tool_for(None, output)
    }

    /// [`background_tool`](App::background_tool) for the call `id` names.
    pub fn background_tool_for(&mut self, id: Option<&str>, output: &str) -> Option<ToolCall> {
        self.resolve_tool(id, output, None, ToolStatus::Backgrounded)
    }

    /// The shared tail of [`end_tool`]/[`reject_tool`]/[`background_tool`]:
    /// remove the call `id` names (the queue front for `None`), stamp + record
    /// it with `status`, and fold its output into the token tally (arrow up —
    /// uploaded back; the count is *added to*, never reset — see
    /// `docs/ui/status-indicator.md`). The tally charges the **model-facing**
    /// text ([`ToolCall::context_text`]), which is what the next request
    /// actually uploads — for a rejection that is the longer `context_output`,
    /// not the short cell line.
    ///
    /// [`end_tool`]: App::end_tool
    /// [`reject_tool`]: App::reject_tool
    /// [`background_tool`]: App::background_tool
    fn resolve_tool(
        &mut self,
        id: Option<&str>,
        output: &str,
        context_output: Option<String>,
        status: ToolStatus,
    ) -> Option<ToolCall> {
        let index = match id {
            Some(id) => self.tool_index_of(id)?,
            None => (!self.turn.tool_queue.is_empty()).then_some(0)?,
        };
        let mut tool = self.turn.tool_queue.remove(index)?;
        // A resolved `Write` gives its draft up (docs/ui/write-streaming.md).
        self.turn.tool_drafts.resolve(&tool.name);
        self.tool_live.remove(Self::live_key(id));
        self.tool_revision += 1;
        tool.output = output.to_string();
        tool.context_output = context_output;
        tool.status = status;
        tool.timestamp = self.now_stamp();
        if let Some(turn) = self.turn.status.as_mut() {
            turn.tokens += count_tokens(tool.context_text());
            turn.arrow = TokenArrow::Up;
        }
        self.conversation
            .history
            .push(HistoryItem::Tool(tool.clone()));
        Some(tool)
    }
}

impl App {
    /// Inject the session's file-path display rule ([`PathDisplay`]) — called
    /// once at the I/O boundary with the process cwd and the user's home,
    /// like [`set_clock`](App::set_clock). Every `Read`/`Write`/`Edit` cell
    /// the session paints, inline or in the Ctrl+O transcript, reads its path
    /// through it; the records themselves are untouched.
    pub fn set_path_display(&mut self, paths: PathDisplay) {
        self.path_display = paths;
    }

    /// The session's file-path display rule — [`PathDisplay::VERBATIM`]
    /// until the boundary injects one.
    #[must_use]
    pub fn path_display(&self) -> &PathDisplay {
        &self.path_display
    }
}
