//! What a backend hands the event loop while a reply is being produced.
//!
//! The vocabulary covers a single tool round (in the order the model emitted
//! it), the fragments of a streamed reply, the provider's usage frame and the
//! details of how one call ended up running. None of it performs I/O or knows
//! anything about the app; `stream` re-exports everything here, so old
//! `stream::…` paths keep resolving.

use crate::ask::AskRequest;
use crate::permission::PermissionRequest;
use zeroth_state::tasks::TaskStore;

/// A single tool invocation from one round, described exactly as the model
/// produced it: the provider's identifier, the tool name as sent over the
/// wire, and the untouched JSON arguments.
///
/// `StreamEvent::RoundCalls` announces these in emission order before the
/// round's cells exist; the cells then inherit the id that the following
/// request has to echo back (`docs/providers/prompt-caching.md`). When a call
/// never gets as far as its own `StreamEvent::ToolStart` — an Esc-interrupted
/// `⎿ Waiting…` sibling, say — these arguments are still what gets recorded,
/// so a replay matches the original request (`docs/input/interrupt.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundCall {
    pub arguments: String,
    pub id: String,
    pub name: String,
}

/// A piece of a tool call that is still being **generated**, carried by
/// `StreamEvent::ToolCallDelta`.
///
/// Providers emit a call in dribs and drabs before the round closes. Knowing
/// which call each drib belongs to is what lets the loop show a `write` while
/// its body is still arriving (`docs/ui/write-streaming.md`); the opaque
/// fragment this replaced could only be counted, not previewed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCallFragment {
    /// The wire's own slot for this call, as the accumulator saw it: a Chat
    /// Completions `tool_calls[].index`, an Anthropic content-block index, a
    /// Responses `output_index`, an Ollama call position. It stays fixed for
    /// every piece of one call and differs between calls — think identity,
    /// not sequence number, since an Anthropic text block consumes one too.
    pub index: usize,
    /// The tool's **wire** name (`write`) on whichever piece names the call,
    /// normally the first; blank on the rest.
    pub name: String,
    /// The next slice of the call's JSON arguments, byte for byte; blank on a
    /// piece that carries only the name.
    pub arguments: String,
}

/// One entry of a `StreamEvent::ToolBatch` announcement.
///
/// Holds the `name` and the short `args` summary that the `● name(args)`
/// header displays — identical strings to the ones the call's
/// `StreamEvent::ToolStart` later carries, so a `⎿ Waiting…` cell already
/// shows the header it will keep once running. Output and status are not
/// here; they come with `ToolStart`/`ToolEnd`
/// (`docs/tools/parallel-tools.md`).
///
/// `call_id` is the wire identity the call's own events repeat. The app opens
/// one cell per summary and uses the id to route later events, which keeps
/// overlapping calls (several `Running` cells) correct. A scripted or dummy
/// batch leaves it `None`: those calls are serial and rely on queue-front
/// routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallSummary {
    pub call_id: Option<String>,
    pub name: String,
    pub args: String,
}

/// One subagent in a `StreamEvent::AgentBatch`, i.e. the seed of a roster
/// entry (`agents::AgentRun`).
///
/// `id` is the registry key that the agent channel's events will mention;
/// `background` repeats the batch flag, which every spec of a batch shares
/// (`docs/agents/agent-tool.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSpec {
    pub id: String,
    pub agent_type: String,
    pub description: String,
    pub prompt: String,
    pub background: bool,
    /// The provider id of the `agent` call this launch answers plus the
    /// model's raw arguments, both copied onto the group record so the next
    /// request can replay the call the way the provider issued it
    /// (`docs/providers/prompt-caching.md`). A scripted launch has `None`.
    pub call_id: Option<String>,
    pub arguments: Option<String>,
}

/// The resolution of one `agent` call, inside
/// `StreamEvent::AgentGroupDone`: the text the model sees as the tool result
/// for agent `id` — a framed final reply (foreground), a launch
/// acknowledgement (background), or a stopped/failed note.
///
/// `ok` decides red vs green on the recorded entry when the roster can no
/// longer tell; it simply echoes the subagent's own outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCallDone {
    pub ok: bool,
    pub output: String,
    pub id: String,
}

/// Token accounting the provider reported for one finished request round —
/// the closing `usage` frame of an OpenAI-compatible stream (requested via
/// `stream_options.include_usage`).
///
/// It is not the app's estimate: it counts everything that was billed
/// (system prompt, whole context, reasoning) and includes prompt-cache
/// detail. The loop folds it into the live tally through
/// `app::App::apply_usage` (`docs/providers/prompt-caching.md`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    /// Completion tokens produced by the round (`completion_tokens`).
    pub output: u64,
    /// Prompt tokens billed (`prompt_tokens`), cached reads included — the
    /// OpenAI accounting shape.
    pub input: u64,
    /// The part of `input` served from the prompt cache:
    /// `prompt_tokens_details.cached_tokens`, DeepSeek's top-level
    /// `prompt_cache_hit_tokens`, Kimi's top-level `cached_tokens`, or the
    /// `cache_read_input_tokens` alias used by Venice/Anthropic-style shims.
    pub cached: u64,
    /// Input tokens this round wrote into the cache (Anthropic-style explicit
    /// caching): `prompt_tokens_details.cache_write_tokens` or
    /// `cache_creation_input_tokens`.
    pub cache_write: u64,
    /// Tokens of `output` spent **thinking**:
    /// `completion_tokens_details.reasoning_tokens`. The committed
    /// `Thought for …` cell snaps its estimate to this in
    /// `app::App::apply_usage`; providers that omit the detail report 0 and
    /// the estimate stays (`docs/ui/thinking-stream.md`).
    pub reasoning: u64,
}

/// Why a tool call failed, as the rollout's `error_kind` records it
/// (`docs/state/rollout-records.md`). A successful call never carries one.
///
/// Four spellings predate this app (`tool_error`, `timed_out`,
/// `interrupted`, `rejected`); the others name situations only this app has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolErrorKind {
    /// The call executed and failed — nonzero exit, missing file, an edit
    /// that matched nothing, an MCP error, unreadable arguments. This is the
    /// fallback for any failure nothing more specific explains.
    ToolError,
    /// The call hit its time limit: a command with no place to keep running
    /// after its `wait`, or a question that went unanswered.
    TimedOut,
    /// Esc stopped it, either while running or before it got its turn.
    Interrupted,
    /// The user said no: a refusal at the permission prompt (including Tab's
    /// amended no and Ctrl+E), or a declined question.
    Rejected,
    /// Auto mode's classifier turned it down
    /// (`docs/state/permissions.md`).
    ClassifierDenied,
    /// A hook stopped it — a `PreToolUse` block or a `PermissionRequest`
    /// deny (`docs/tools/hooks.md`).
    HookBlocked,
    /// Approval was needed but nobody could give it — a headless run
    /// (`docs/cli/headless.md`).
    ApprovalRequired,
    /// The **Max tool calls** setting blocked it.
    ToolCallLimit,
    /// The turn's request failed while this call was in flight.
    BackendError,
}

/// How one tool call ran, the facts its rollout line keeps next to the
/// output (`docs/state/rollout-records.md`). Shaped like a command record but
/// applied to every tool: each event that resolves a call carries it, so
/// every resolution path has to fill it in, and it stays on the recorded
/// `app::ToolCall::run`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolRun {
    /// Why the call failed; `None` when it succeeded.
    pub error_kind: Option<ToolErrorKind>,
    /// Exit status if the command exited during the call. `None` for a call
    /// that is not a command, one still running when it returned, one killed
    /// by a signal, or one stopped by its time limit.
    pub exit_code: Option<i32>,
    /// Whole milliseconds from the start of execution (after any permission
    /// prompt) to the result; `None` if the call never ran.
    pub duration_ms: Option<u64>,
}

impl ToolCallFragment {
    /// The characters this fragment contributes to the live token tally: its
    /// name plus its argument text, the same amount the old opaque string
    /// held (`docs/ui/status-indicator.md`).
    #[must_use]
    pub fn tally_text(&self) -> String {
        let mut text = String::with_capacity(self.name.len() + self.arguments.len());
        text.push_str(&self.name);
        text.push_str(&self.arguments);
        text
    }
}

impl TokenUsage {
    /// What the tally grows by this round: input plus output.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.input + self.output
    }
}

impl ToolErrorKind {
    /// Every kind, in the order the docs list them.
    pub const ALL: [Self; 9] = [
        Self::ToolError,
        Self::TimedOut,
        Self::Interrupted,
        Self::Rejected,
        Self::ClassifierDenied,
        Self::HookBlocked,
        Self::ApprovalRequired,
        Self::ToolCallLimit,
        Self::BackendError,
    ];

    /// The spelling a rollout line uses.
    #[must_use]
    pub const fn wire(self) -> &'static str {
        match self {
            Self::BackendError => "backend_error",
            Self::ToolCallLimit => "tool_call_limit",
            Self::ApprovalRequired => "approval_required",
            Self::HookBlocked => "hook_blocked",
            Self::ClassifierDenied => "classifier_denied",
            Self::Rejected => "rejected",
            Self::Interrupted => "interrupted",
            Self::TimedOut => "timed_out",
            Self::ToolError => "tool_error",
        }
    }

    /// Look a spelling up. Unknown spellings (from a newer build, say) come
    /// back as `None`, which readers treat as "no kind" rather than as some
    /// guessed kind.
    #[must_use]
    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.wire() == name)
    }
}

impl ToolRun {
    /// A call refused before it ran: a reason, and neither exit code nor
    /// duration.
    #[must_use]
    pub const fn refused(kind: ToolErrorKind) -> Self {
        Self {
            error_kind: Some(kind),
            exit_code: None,
            duration_ms: None,
        }
    }

    /// Convert `elapsed` to whole milliseconds, saturating instead of
    /// wrapping.
    #[must_use]
    pub fn millis(elapsed: std::time::Duration) -> u64 {
        u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
    }
}

/// The messages a backend pushes to the event loop.
///
/// Only replies travel here; keystrokes take the terminal event stream
/// instead (see `main.rs`). It is a tokio unbounded channel so the async loop
/// can `select!` over it while the backend thread sends without entering the
/// runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// A slice of reply text, usually a word or so.
    Chunk(String),
    /// All tool calls of the round the model just emitted, in its order —
    /// wire identities ([`RoundCall`]) that the round's records are stamped
    /// with.
    ///
    /// Visible calls pair, in order, with the [`ToolBatch`](Self::ToolBatch)
    /// that follows; task calls pair with their [`TaskCall`](Self::TaskCall)
    /// events; agent launches match by the id in their [`AgentSpec`]. This
    /// always precedes every other event of the round. A backend that omits
    /// it (the offline dummy) leaves records unstamped, which replays as it
    /// always has (`docs/providers/prompt-caching.md`).
    RoundCalls(Vec<RoundCall>),
    /// A **parallel batch** of calls for this round, announced before the
    /// first [`StreamEvent::ToolStart`] so the UI can lay out every requested
    /// call at once, not-yet-running ones as dim `⎿ Waiting…` cells.
    ///
    /// Each [`ToolCallSummary`] holds the `name`/`args` shown by the
    /// `● name(args)` header, the same pair the matching `ToolStart` carries.
    /// Calls then move through [`StreamEvent::ToolStart`] and
    /// [`StreamEvent::ToolEnd`] one by one in announcement order, even when
    /// they execute concurrently. Backends that never batch (the `!` shell,
    /// the dummy's lone calls) leave it out entirely; a solitary `ToolStart`
    /// works fine (`docs/tools/parallel-tools.md`).
    ToolBatch(Vec<ToolCallSummary>),
    /// Execution of a tool call began. The loop renders it live (blue) until
    /// the matching [`StreamEvent::ToolEnd`]; `args` is the short summary
    /// behind `name(args)`. When a [`StreamEvent::ToolBatch`] announced this
    /// call, its `⎿ Waiting…` cell now becomes `⎿ Running…`.
    ///
    /// `detail` carries the model's **human-readable description** when it
    /// gave one (a `bash` call's `description`), `None` otherwise. Main tool
    /// cells ignore it because their headers show the command; the agent
    /// roster prefers it for the sticky `{Name}: {detail}` activity line
    /// (`docs/agents/agent-tool.md`).
    ToolStart {
        /// The call's wire identity if the backend has one — the id its
        /// [`ToolBatch`](Self::ToolBatch) summary held. The app flips *that*
        /// queued cell to `Running`; without it the queue front is assumed
        /// (the `!` shell, a scripted test).
        call_id: Option<String>,
        name: String,
        args: String,
        detail: Option<String>,
        /// The model's **verbatim** JSON arguments, i.e. the source the
        /// derived `args` summary was condensed from. Keeping them whole lets
        /// the recorded call (`app::ToolCall::arguments`) replay the original
        /// `tool_calls` entry next turn rather than the lossy reconstruction
        /// the summary permits. Emitters without them (`!` shell, hand-built
        /// events) send `None` and replay falls back to that reconstruction
        /// (`docs/architecture/context.md`).
        arguments: Option<String>,
    },
    /// The in-flight call finished, producing `output` and an outcome (`ok`
    /// green, otherwise red). It always follows a
    /// [`StreamEvent::ToolStart`].
    ///
    /// `truncated` means the output passed the in-memory cap and was cut:
    /// `output` then holds only the retained head and the cell appends a `…`
    /// marker (`docs/input/shell-command.md`). Only the `!` shell runner sets
    /// it; a backend tool always sends `false`.
    ToolEnd {
        /// The call being resolved, when the backend has its wire id;
        /// otherwise `None` means the queue front
        /// (`docs/tools/parallel-tools.md`).
        call_id: Option<String>,
        output: String,
        ok: bool,
        truncated: bool,
        /// How the call ran — exit code, elapsed time, failure reason
        /// (`docs/state/rollout-records.md`). Present on every resolving
        /// event so new resolution paths must say; [`ToolRun::default`] where
        /// nothing measured it (the offline demo).
        run: ToolRun,
    },
    /// An `AskUserQuestion` call was resolved with the answers the user
    /// **submitted** (`docs/tools/ask.md`), sent **instead of**
    /// [`StreamEvent::ToolEnd`] — the green counterpart of
    /// [`StreamEvent::ToolRejected`].
    ///
    /// `display` is the committed cell's text (`User answered Zeroth's
    /// questions:` above the `· Q → A` rows); `result` is the answers JSON
    /// the tool returns to the model. The loop keeps both on the recorded
    /// call (`app::App::answer_tool`) so the derived context replays what the
    /// model actually read.
    ///
    /// `truncated` matches [`StreamEvent::ToolEnd`]. This event also resolves
    /// an **executed** call whose output a `PostToolUse` hook amended
    /// (`docs/tools/hooks.md`); that output can hit the byte cap, so the
    /// expanded cell still needs its `…`. The ask tool, which never
    /// truncates, always sends `false`.
    ToolAnswered {
        call_id: Option<String>,
        display: String,
        result: String,
        truncated: bool,
        /// How the call ran, same as [`StreamEvent::ToolEnd`]'s `run`.
        run: ToolRun,
    },
    /// The permission prompt **refused** the in-flight call (option 3, a
    /// Tab-amended rejection, or Ctrl+E explain-instead). Sent **in place of**
    /// [`StreamEvent::ToolEnd`] because the tool never ran.
    ///
    /// `AskUserQuestion` also resolves through here when the user declines or
    /// picks `Chat about this`: nothing was answered, and the model reads the
    /// stop-and-wait `result` (`docs/tools/ask.md`).
    ///
    /// The two texts differ on purpose
    /// (`docs/state/permissions.md`). `display` is the short red cell output
    /// for the user (`User rejected write to hello.py`, plus any instructions
    /// from Tab); `result` is the longer stop-and-wait text the *model* gets
    /// as the tool result. Both are kept on the recorded call
    /// (`app::App::reject_tool`) so `context::context_messages` replays what
    /// was really sent; otherwise a later turn would see only the one-liner
    /// and lose the user's instructions.
    ///
    /// `truncated` mirrors [`StreamEvent::ToolEnd`] for the reason given on
    /// [`StreamEvent::ToolAnswered`]: a **failed** call amended by a
    /// `PostToolUse` hook resolves here (`docs/tools/hooks.md`) and its output
    /// can have reached the byte cap. It is `false` for every refusal, where
    /// nothing ran.
    ToolRejected {
        call_id: Option<String>,
        display: String,
        result: String,
        truncated: bool,
        /// How the call ran, same as [`StreamEvent::ToolEnd`]'s `run`; a
        /// refusal carries only the reason, from [`ToolRun::refused`].
        run: ToolRun,
    },
    /// A provenance note about the **in-flight** call: the auto-mode
    /// classifier's `Allowed by auto mode classifier`
    /// (`docs/state/permissions.md`) or the scratchpad's `Allowed in the
    /// session scratchpad` (`docs/tools/scratchpad.md`).
    ///
    /// It arrives right after the call's [`StreamEvent::ToolStart`]; the loop
    /// stores it on the running call (`app::App::set_tool_note`), and the
    /// resolved cell appends it as a dim `⎿` row recording that no human
    /// approved the call. Backends that never act on the user's behalf never
    /// send it.
    ToolNote {
        /// Which call the note is about (`ToolStart`'s `call_id`), or `None`
        /// for the running queue front.
        call_id: Option<String>,
        note: String,
    },
    /// The in-flight call was resolved by **going to the background** (a
    /// `run_in_background` bash call, or Ctrl+B on a running command), sent
    /// **instead of** [`StreamEvent::ToolEnd`].
    ///
    /// `id` is the registry task id and internal only. `output` is the
    /// model-facing launch text — the interim-output path plus completion
    /// promise, followed by any context a `PreToolUse` hook added — and
    /// becomes the tool result; the cell itself renders the fixed
    /// `⎿ Running in the background (↓ to manage)` row instead
    /// (`app::ToolStatus::Backgrounded`). The process reports through the
    /// separate background channel (`docs/tools/background.md`).
    ToolBackgrounded {
        /// Registry task id under which the process reports; internal only.
        id: String,
        /// The call being resolved, matching its `ToolStart`'s `call_id`.
        call_id: Option<String>,
        output: String,
        /// How the call ran up to the handoff to the background, same as
        /// [`StreamEvent::ToolEnd`]'s `run`.
        run: ToolRun,
    },
    /// Live output from the **currently running** tool, emitted as it is
    /// produced (one or more complete lines, stdout and stderr merged in
    /// arrival order) between the call's [`StreamEvent::ToolStart`] and
    /// [`StreamEvent::ToolEnd`].
    ///
    /// The loop appends it to the running call
    /// (`app::App::push_tool_output`) so the cell **tails** it like a running
    /// command (`docs/ui/tool-streaming.md`). `ToolEnd` still delivers the
    /// authoritative full output and overwrites the tailed partial, so losing
    /// a chunk can never corrupt the final cell. This is the append-only
    /// form; the offline dummy's scripted commands use it while the real
    /// executor uses [`ToolScreen`](Self::ToolScreen). Backends that never
    /// stream send neither.
    ToolOutput {
        /// The call this chunk belongs to (`ToolStart`'s `call_id`); `None`
        /// targets the running front.
        call_id: Option<String>,
        chunk: String,
    },
    /// A running command's output as a screen that keeps changing: folded
    /// lines of a plain `bash` call, or the rows of a terminal session
    /// (`docs/tools/interactive-shell.md`).
    ///
    /// `settled` is text that just became final and is appended to the
    /// running call's output; `live` is what is still on screen and may
    /// change again, replacing the `live` this call last received. A progress
    /// bar therefore stays one row that changes in place rather than a
    /// hundred rows. The authoritative output still arrives with the
    /// resolving event. Like [`ToolOutput`](Self::ToolOutput), live-only.
    ToolScreen {
        call_id: Option<String>,
        settled: String,
        live: String,
    },
    /// The running call's header, refined by the executor once it knows more
    /// than the arguments revealed — a `bash_session` call's session command
    /// next to its typed keys (`docs/tools/interactive-shell.md`). Replaces
    /// the call's `args` summary.
    ToolTitle {
        call_id: Option<String>,
        title: String,
    },
    /// A **task tool** call resolved (`taskcreate`, `taskget`, `tasklist`,
    /// `taskupdate`; `docs/tools/task-tools.md`), delivered whole in this one
    /// event **instead of** the `ToolBatch`/`ToolStart`/`ToolEnd` trio.
    ///
    /// A task call is instant, needs no permission and streams no output, and
    /// — following Claude Code — it renders **no tool cell** inline.
    /// `name`/`args` form the display header (`TaskCreate` plus its one-line
    /// summary) in the Ctrl+O transcript; `arguments` is the **raw JSON the
    /// model sent**, kept next to the lossy header so derived context can
    /// replay the call exactly. `output` is the model-facing result text
    /// (`Task #1 created successfully: …`), `ok` the outcome, and `tasks` the
    /// **post-call snapshot** rendered by the live checklist under the status
    /// line (`app::App::record_task_call`). `llm::agent::run_agent` emits it
    /// in the model's call order; the dummy scripts it for the demo.
    TaskCall {
        name: String,
        args: String,
        arguments: String,
        output: String,
        ok: bool,
        tasks: TaskStore,
    },
    /// A lifecycle hook injected **conversation text** mid-turn
    /// (`docs/tools/hooks.md`): continuation feedback from a `Stop` or
    /// `SubagentStop` block, or extra context from a `UserPromptSubmit` or
    /// `SessionStart` hook.
    ///
    /// `text` is exactly what the model reads as a user-role message and is
    /// **empty** when the hooks said nothing. The loop finalizes the assistant
    /// run before it (invariant 4: flush before interleaving) and records the
    /// `app::HistoryItem::HookNote`, so the transcript explains why the turn
    /// continued, derived context replays the text on later turns, and
    /// `/resume` restores it. `label` is the short transcript heading (`Stop
    /// hook`, `UserPromptSubmit hook`).
    ///
    /// `report` is the hooks' **cell** — `● Ran 1 Stop hook` plus their words,
    /// committed inline and expanded under Ctrl+O (`docs/tools/hooks.md`, *The
    /// hook-run cell*). It is `None` when no hook spoke (the loop's own
    /// continuation prompts), and such a note stays cell-less inline.
    HookNote {
        label: String,
        text: String,
        report: Option<crate::hooks::HookReport>,
    },
    /// A message the user queued **while this turn was running** has been
    /// folded into the context at the round boundary the agent loop reached,
    /// just after the previous round's tool results. This is steering, the
    /// entire purpose of the mid-turn queue (`docs/input/queue.md`); `text`
    /// is verbatim what the model now reads as a user-role message.
    ///
    /// The loop's side of the handoff turns the inset `❯ …` row above the box
    /// into a **real user bubble**: recorded in history, committed to
    /// scrollback, counted in the turn's `↑` tally — because the model truly
    /// has it now. It travels the main reply channel for the session's queue
    /// and the **agent** channel for a subagent's, landing on that agent's
    /// transcript — one event, both queues
    /// (`docs/agents/agent-tool.md`).
    Steered { text: String },
    /// At a round boundary the running turn took a background **notice** off
    /// the registry's board — a shell or agent finished, or a session stopped
    /// to ask for input — and the model will read it in the request now going
    /// out, right after the previous round's tool results
    /// (`docs/tools/background.md`). `seq` is the board note's number
    /// (`background::PendingNotice::seq`).
    ///
    /// It is [`StreamEvent::Steered`]'s twin for notices and exists for the
    /// same reason: the loop records the held notice cell **here**, where the
    /// model has it, rather than at whichever tool boundary came first. A
    /// notice that landed while the model was generating a call only reaches
    /// it after that call's result; recorded in front of the call, the
    /// transcript and every later turn's context would claim the model read
    /// the note and ignored it. Main session only: a subagent hears about a
    /// shell it launched through its own queue, as a
    /// [`StreamEvent::Steered`] message.
    NoticeDelivered { seq: u64 },
    /// A `UserPromptSubmit` hook **blocked the prompt**
    /// (`docs/tools/hooks.md`): the turn ends before the first request.
    ///
    /// The loop rolls the just-recorded user message back out of history (the
    /// recorder's shrink-rewrite erases it from the rollout: "erased from
    /// context"), returns the text to the composer, purge-repaints, and
    /// commits the red one-line `Prompt blocked by UserPromptSubmit hook:
    /// {reason}` notice. It replaces [`StreamEvent::StreamDone`]; nothing
    /// follows.
    PromptBlocked { reason: String },
    /// The model launched a **group of subagents** this round through its
    /// `agent` tool calls, announced up front like a
    /// [`StreamEvent::ToolBatch`].
    ///
    /// The loop seeds the roster (one `agents::AgentRun` per spec) and shows
    /// the live group cell — `● Running {n} agents…` above the per-agent tree
    /// rows — while each agent's stream reports on the dedicated agent
    /// channel. A `background` group resolves at once (its
    /// [`StreamEvent::AgentGroupDone`] follows immediately); a foreground
    /// group stays live until every agent finishes
    /// (`docs/agents/agent-tool.md`).
    AgentBatch {
        background: bool,
        agents: Vec<AgentSpec>,
    },
    /// The announced agent group resolved: all foreground agents finished, or
    /// the background launch was acknowledged, or Ctrl+B moved the rest to
    /// the background — `background` reports the *resolved* mode.
    ///
    /// It carries each call's model-facing tool-result text. The loop drains
    /// the agent channel first (terminal roster events were enqueued before
    /// this event was sent), then records the `app::AgentGroup` history item
    /// and commits the group cell (`docs/agents/agent-tool.md`).
    AgentGroupDone {
        background: bool,
        agents: Vec<AgentCallDone>,
    },
    /// The model entered a "thinking" (reasoning) phase. The loop shows
    /// `· Thinking for Ns` in the live status line until the matching
    /// [`StreamEvent::ThinkingEnd`].
    ThinkingStart,
    /// A slice of reasoning text from the thinking phase (a real API's
    /// reasoning delta). It is opaque, never rendered, but counted into the
    /// live token tally so the count keeps moving while the model thinks.
    /// Only sent between a [`StreamEvent::ThinkingStart`] and its
    /// [`StreamEvent::ThinkingEnd`].
    ThinkingChunk(String),
    /// The thinking phase is over. Always follows a
    /// [`StreamEvent::ThinkingStart`]; the `Thinking for Ns` suffix goes away.
    ThinkingEnd,
    /// A piece of a tool call the model is **generating**: the streamed
    /// `name`/`arguments` parts of a `tool_calls` delta, before execution,
    /// each tagged with its call's slot.
    ///
    /// It counts into the live token tally (like
    /// [`StreamEvent::ThinkingChunk`]) so the status keeps ticking while the
    /// call is generated (`docs/ui/status-indicator.md`), and a `write` is
    /// previewed by decoding the pieces as they arrive, the strip showing the
    /// file being written (`docs/ui/write-streaming.md`). A real backend
    /// emits it during a tool-calling round, ahead of the round's
    /// [`StreamEvent::RoundCalls`] and the [`StreamEvent::ToolStart`] that
    /// begins execution.
    ToolCallDelta(ToolCallFragment),
    /// A request failed and is being retried — the connection or send failed
    /// before content streamed, the server returned a transient status, or
    /// the connection dropped under a reply. Carries the 1-based retry number
    /// and the ceiling; the status line shows `retrying {attempt}/{max}`.
    /// Only a real backend sends it (see `llm::retry`); the loop displays it
    /// and keeps the turn alive.
    ///
    /// It **voids the failed attempt**: everything that attempt streamed —
    /// its [attempt output](Self::is_attempt_output) since the last event of
    /// another kind — is withdrawn by every consumer before the next attempt
    /// emits its first byte, so re-sending after content streamed never
    /// duplicates it (`docs/providers/offline.md`, *A connection lost
    /// mid-reply*). An attempt that streamed nothing leaves nothing to
    /// withdraw.
    Retrying { attempt: u32, max: u32 },
    /// No connection to the provider could be made — either the machine is
    /// offline or `host` is (the request host, with its port when the URL
    /// names one). The backend **waits for it to return**, retrying every few
    /// seconds indefinitely instead of spending the bounded retry budget.
    ///
    /// It is sent after each failed connection attempt, with `attempts`
    /// counting them since the host last answered. The loop shows the wait
    /// live: the amber `Waiting for internet…` verb and the ripple row naming
    /// the host, cleared by the next streamed content. Nothing commits. Only
    /// a real backend sends it (`llm::retry`); see
    /// `docs/providers/offline.md`.
    Offline { host: String, attempts: u32 },
    /// Real token usage for one finished request round — the stream's final
    /// usage frame, sent once per round by a real backend, so an agentic turn
    /// reports one per tool round.
    ///
    /// The loop snaps the live tally to it (`app::App::apply_usage`), which
    /// replaces the app-side estimate with the provider's own accounting,
    /// prompt-cache detail included. The dummy never sends it
    /// (`docs/providers/prompt-caching.md`).
    Usage(TokenUsage),
    /// A `write`, `edit` or `bash` call is **waiting for approval**
    /// (`docs/state/permissions.md`).
    ///
    /// The backend thread sends it just before blocking on the
    /// `permission::PermissionGate`. The loop raises the inline prompt
    /// (`app::App::open_permission`) and posts the answer back on the gate
    /// under this request's `id`. Nothing runs while it is up; the call's
    /// `ToolStart` follows only on a yes. A backend without a gate never
    /// sends it.
    Permission(PermissionRequest),
    /// An `AskUserQuestion` call is **waiting for the user's answers**
    /// (`docs/tools/ask.md`).
    ///
    /// The backend thread sends it just before blocking on the `ask::AskGate`;
    /// the loop raises the inline question modal (`app::App::open_ask`) and
    /// posts the `ask::AskDecision` back on the gate under this request's
    /// `id`. Unlike a permission request, the call's `ToolStart` already
    /// fired — the ask *is* the tool's execution. Without an ask gate the
    /// tool is never offered, so this is never sent.
    AskUser(AskRequest),
    /// The backend failed; the message is for the user to read.
    Error(String),
    /// Everything has been delivered.
    StreamDone,
}

impl StreamEvent {
    /// Whether this event is part of what a streaming request emits — the
    /// output a [`Retrying`](Self::Retrying) withdraws.
    ///
    /// That means reply text, a thinking phase, and a call still being
    /// generated, and nothing else: every other event either marks where a
    /// request ended (usage, calls, end, retry) or a boundary between rounds
    /// (a tool resolving, a message delivered). The first of these after the
    /// last of the others is where an attempt began (`App::track_attempt`,
    /// `AgentRun::apply`), and it is what a retry rewinds to
    /// (`docs/providers/offline.md`, *A connection lost mid-reply*).
    ///
    /// The match is exhaustive on purpose, so a new event must pick a side.
    #[must_use]
    pub const fn is_attempt_output(&self) -> bool {
        match self {
            Self::Chunk(_) | Self::ToolCallDelta(_) => true,
            Self::ThinkingStart | Self::ThinkingChunk(_) | Self::ThinkingEnd => true,
            Self::RoundCalls(_) | Self::ToolBatch(_) => false,
            Self::ToolStart { .. } | Self::ToolEnd { .. } => false,
            Self::ToolAnswered { .. } | Self::ToolRejected { .. } => false,
            Self::ToolNote { .. } | Self::ToolBackgrounded { .. } => false,
            Self::ToolOutput { .. } | Self::ToolScreen { .. } => false,
            Self::ToolTitle { .. } | Self::TaskCall { .. } => false,
            Self::HookNote { .. } | Self::Steered { .. } => false,
            Self::NoticeDelivered { .. } | Self::PromptBlocked { .. } => false,
            Self::AgentBatch { .. } | Self::AgentGroupDone { .. } => false,
            Self::Retrying { .. } | Self::Offline { .. } => false,
            Self::Usage(_) | Self::Permission(_) | Self::AskUser(_) => false,
            Self::Error(_) | Self::StreamDone => false,
        }
    }
}
