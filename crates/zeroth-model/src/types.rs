//! The conversation's shared vocabulary: roles, messages, and the history items
//! they are recorded into.
//!
//! Pure data with no behaviour beyond derives — the state machine that drives
//! them lives in `App` and its sibling modules (`docs/design.md`).
//! A type that belongs to one feature lives with it instead: `ToolCall` in
//! `tools`, `Compaction` in `compact`,
//! `TurnStatus` in [`status`](super::status).

/// Whether a display name is one of the three file tools (`docs/tools/tools.md`).
pub fn is_file_tool(display_name: &str) -> bool {
    matches!(display_name, "Read" | "Write" | "Edit")
}

use std::time::Duration;

use crate::status::TurnSummary;
use crate::tasks::TaskCallRecord;
use crate::tool_names::{
    BASH_KILL_TOOL, BASH_LIST_TOOL, BASH_SEND_TOOL, BASH_SESSION_TOOL_NAME, BASH_WAIT_TOOL,
};
use crate::tools::ToolCall;
use std::cell::RefCell;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Who authored a message — selects its bullet and colour when rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    /// A backend error notice (e.g. a real model failed mid-reply). Rendered like
    /// a message so it flows into scrollback and repaints on resize uniformly.
    Error,
    /// A one-off system notice (e.g. the hint an empty `!` shell posts).
    /// Rendered like a message — a distinct bullet colour — so it flows into
    /// scrollback and repaints uniformly.
    System,
    /// A `!` shell command the user ran — the header line of its cell, rendered
    /// like a user message but with a `! ` bullet (`! pwd` on the dark
    /// user-style background). Its tool's `⎿` output sits **flush** below it
    /// (no blank spacer), forming the exec cell. Recorded by
    /// `App::begin_shell` when the command starts, so a mid-run resize
    /// repaints it. See `docs/input/shell-command.md`.
    Shell,
}

/// One finished message in the conversation.
///
/// Finished messages are echoed into the terminal's scrollback as they happen,
/// but a copy is kept here too so the conversation can be *repainted* after a
/// terminal resize (a width shrink makes ratatui clear the screen — see
/// `main.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub text: String,
    /// Wall-clock stamp of when this message was recorded. Displayed **only**
    /// for user messages — right-aligned below the message in the Ctrl+O
    /// transcript, never inline; other roles record it but don't show it. Empty
    /// when no clock is injected (the unit-test default); set from `App`'s
    /// clock at the I/O boundary. See `docs/ui/timestamps.md`.
    pub timestamp: String,
    /// The temp-file paths of the Ctrl+V images attached to this message
    /// (user messages only — empty for every other role). The `[Image #N]`
    /// placeholders stay in `text`; the paths ride here so the conversation
    /// context can re-send the attachments to a vision backend on later turns
    /// and a `/resume` restores them. See `docs/input/image-paste.md`.
    pub images: Vec<PathBuf>,
}

/// One ordered entry of finished conversation history: a [`Message`], a
/// [`ToolCall`], or a turn [`TurnSummary`]. They share a single ordered list so
/// the inline conversation repaints (after a resize, or when returning from the
/// tool-output view) in the exact order things streamed — assistant text, tool
/// calls, and the per-turn "Done" summary interleaved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryItem {
    Message(Message),
    Tool(ToolCall),
    /// A resolved task tool call (`docs/tools/task-tools.md`) — **cell-less
    /// inline** (the live checklist is its display; `conversation_lines`
    /// skips it entirely) but recorded for the Ctrl+O transcript, the
    /// context replay, the rollout, and the snapshot the rewinds restore
    /// the list from.
    TaskCall(TaskCallRecord),
    Summary(TurnSummary),
    /// A background shell's completion notice (`docs/tools/background.md`).
    Background(BackgroundNotice),
    /// A resolved subagent group — the `agent` tool's tree cell
    /// (`docs/agents/agent-tool.md`).
    AgentGroup(AgentGroup),
    /// A background agent's completion notice (`docs/agents/agent-tool.md`).
    AgentNotice(AgentNotice),
    /// A settled thinking phase — the collapsed `Thought for {n} · {t}
    /// tokens` cell whose chain-of-thought expands in the Ctrl+O transcript
    /// (`docs/ui/thinking-stream.md`).
    Reasoning(Reasoning),
    /// A `/compact` marker (`docs/architecture/compact.md`): from here back, the model's
    /// context is the compacted shape — `context::context_messages`
    /// derives the budgeted recent user texts + the summary bridge in place of
    /// the earlier items. Appended (never a rewrite), so the transcript, the
    /// recorder, and the checkpoint keys are untouched.
    Compaction(Compaction),
    /// What the **lifecycle hooks** put into the conversation mid-turn, and
    /// what they said (`docs/tools/hooks.md`) — a `Stop` block's continuation
    /// feedback, a `UserPromptSubmit`/`SessionStart` hook's additional
    /// context, the `● Ran 1 Stop hook` cell. With a
    /// [`report`](HookNote::report) it is that cell, collapsed inline and
    /// expanded in Ctrl+O; without one it is **cell-less inline** (the loop's
    /// own continuation prompts, a note recorded before reports) and only
    /// the Ctrl+O transcript shows it, under its `label`.
    /// `context::context_messages` replays a non-empty `text`
    /// verbatim as the user-role message the model actually read.
    HookNote(HookNote),
}

/// One hook-injected conversation entry — see
/// [`HistoryItem::HookNote`] and `docs/tools/hooks.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookNote {
    /// The short transcript heading (`Stop hook`, `UserPromptSubmit hook`).
    pub label: String,
    /// Verbatim what the model reads as a user-role message — formatted by
    /// the producer (`Stop hook feedback:\n…`, the system-reminder-wrapped
    /// additional context), so the replay is exactly the wire text. Empty
    /// when the hooks gave the model nothing — a cell for a hook that broke,
    /// or a message meant for the user alone.
    pub text: String,
    /// What the hooks said, as their cell shows it (`docs/tools/hooks.md` *The
    /// hook-run cell*); `None` keeps the note cell-less inline.
    pub report: Option<crate::hooks::HookReport>,
    /// Wall-clock stamp (recorded like every item's; never displayed).
    pub timestamp: String,
}

impl HookNote {
    /// Whether the note shows inline — it carries the hooks' cell. A note
    /// without one is transcript-only, and lets an open read/search group
    /// run on through it (`docs/ui/tool-groups.md`).
    #[must_use]
    pub const fn has_cell(&self) -> bool {
        self.report.is_some()
    }
}

/// The number of tokens `text` is estimated to cost
/// ([`zeroth_state::tokens::estimate`]) — the single seam every app-side count
/// funnels through: the status-line tally (input, reply, reasoning, tool
/// output) and every context estimate. Provider-agnostic and vocabulary-free;
/// a provider's usage report snaps the tally to its own count, and its
/// reports calibrate the context estimates (`docs/architecture/token-estimate.md`).
#[must_use]
pub fn count_tokens(text: &str) -> usize {
    zeroth_state::tokens::estimate(text)
}

/// A flat token estimate charged per Ctrl+V-attached image
/// (`App::count_input_images`). The protocol carries no real usage and an
/// image has no text to size, so this is a demo stand-in for a vision model's
/// per-image cost. See `docs/input/image-paste.md`.
pub const IMAGE_INPUT_TOKENS: usize = 256;

/// Which screen is showing. The conversation is the inline TUI; the tool-output
/// view is a separate full-screen overlay listing every tool call's full output
/// (Ctrl+O toggles between them). The conversation keeps streaming underneath
/// either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    /// The inline conversation (default).
    #[default]
    Conversation,
    /// The full-screen tool-output viewer.
    ToolOutput,
    /// The full-screen `/resume` session picker — the other alternate-screen
    /// overlay . See `docs/state/resume.md`.
    ResumePicker,
    /// The full-screen Ctrl+D context-debug view: the raw LLM context window
    /// (system prompt + every derived context message, placeholders and
    /// bracketed tool formats unrendered). See `docs/architecture/context.md`.
    ContextDebug,
    /// The full-screen, read-only Git change review.
    DiffReview,
}

impl View {
    /// Whether this view is painted on the terminal's **alternate screen**
    /// rather than inline — the Ctrl+O transcript, the Ctrl+D context view and
    /// the `/resume` picker.
    ///
    /// The one predicate that answers "is the inline live region on screen at
    /// all?", which is what decides whether the draw tick keeps re-arming the
    /// status animation's clock chain: under an overlay nothing it animates is
    /// visible, and repainting there for no reason is what dropped the
    /// terminal's text selection mid-turn (`docs/ui/overlay-repaint.md`).
    #[must_use]
    pub const fn is_overlay(self) -> bool {
        matches!(
            self,
            Self::ToolOutput | Self::ResumePicker | Self::ContextDebug | Self::DiffReview
        )
    }
}

/// Which page the Ctrl+D view is showing — Tab flips between them
/// (`docs/architecture/context.md`, `docs/state/permissions.md`). Two windows onto "what is
/// this turn actually sending", one key apart: the model's own context, and
/// the bounded task context auto mode's classifier reads before every
/// command and MCP call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DebugPage {
    /// The raw LLM context window (the view's original, and its default).
    #[default]
    Context,
    /// The classifier's task context, boundary-fed through
    /// `App::set_classifier_context`.
    ///
    Classifier,
}

impl DebugPage {
    /// The other page — what Tab shows.
    #[must_use]
    pub const fn flipped(self) -> Self {
        match self {
            Self::Context => Self::Classifier,
            Self::Classifier => Self::Context,
        }
    }
}

/// Which way a ←/→ press in the Ctrl+D view steps between the page's
/// entries (`docs/architecture/context.md`). The key records only the direction: where
/// the neighbouring entry starts is a fact about the rendered page — its
/// width, its wrapping — so the draw resolves it
/// (`App::resolve_debug_jump`).
///
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryJump {
    /// ← — back to the start of the entry at the window's top, or to the
    /// one before it when the window already starts there.
    Previous,
    /// → — on to the start of the next entry.
    Next,
}

/// The session context shown in the footer under the input box: the backend's
/// model name and the (display-ready, home-relativized) working directory.
/// Plain strings — `main.rs` formats them at the I/O boundary
/// (`App::set_session_info`) so the pure core never reads the environment.
/// See `docs/ui/footer.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// The model id the active `stream::ReplySource` answers as.
    pub model: String,
    /// The active provider's id (its `providers.toml` key), shown as the
    /// footer's `[provider]` bracket. Empty for the offline demo, which has
    /// no provider. See `docs/ui/footer.md`.
    pub provider: String,
    /// The working directory, already formatted for display (`~`-relative).
    pub cwd: String,
    /// 当前 Git 分支名（不在 Git 仓库中时为 `None`）。
    pub git_branch: Option<String>,
    /// 当前 Git 工作区是否有未提交或未跟踪改动。
    pub git_dirty: bool,
}

/// How a [`Toast`] is styled — a neutral confirmation or a failure. Drives the
/// row's colour in `ui::footer` (dim vs. a softened red). See `docs/ui/toast.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    /// A neutral confirmation or soft rejection (dim) — `Copied last message to
    /// clipboard`, `Switched model to …`, `/resume is disabled …`, `No agent
    /// response to copy`.
    Info,
    /// A failure (the theme's red softened toward the dim) — `Copy failed: …`,
    /// `Can't switch to …`, a config file that would not parse.
    Error,
}

/// A transient status line shown just above the input box that clears itself
/// after a few seconds — the ephemeral counterpart to a committed `Role::System`
/// / `Role::Error` message. Raised for confirmations and soft rejections the
/// user should see but never wants to keep (`/copy`, a model switch, a mid-turn
/// `/resume`), so nothing lands in `App::history`. The expiry is driven at the
/// I/O boundary via the timestamp pattern (`main.rs`'s `toast_deadline`); the
/// pure core only holds *what* it says. See `docs/ui/toast.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    /// The message shown (truncated to the width by the renderer).
    pub text: String,
    /// Whether it reads as a neutral info line or a red failure.
    pub kind: ToastKind,
}

/// One subagent of a recorded [`AgentGroup`] (`docs/agents/agent-tool.md`). The
/// display fields (`status`, counters, `result`, `tool_headers`) snapshot the
/// roster at resolution — and are **updated once more** when a background
/// agent later completes (`App::settle_agent_completion`, bumping the
/// history generation so the Ctrl+O cache re-renders). `output` is the
/// model-facing tool result the parent actually received (the framed final
/// response, a launch acknowledgement, or the stopped/failed note) — it is
/// what `context::context_messages` replays, and it never changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentGroupEntry {
    /// The registry id (`a7k2m9x4q`, …).
    pub id: String,
    /// The model's short task label — the tree row / `● Agent({description})`.
    pub description: String,
    /// The `subagent_type` argument (default `general-purpose`).
    pub agent_type: String,
    /// The full task prompt — the Ctrl+O cell's `⎿ Prompt:` block.
    pub prompt: String,
    /// The display status at the last snapshot.
    pub status: AgentStatus,
    pub tool_uses: usize,
    pub tokens: u64,
    /// Its runtime in whole seconds at the last snapshot.
    pub secs: u64,
    /// The final response text (the `⎿ Response:` block) — empty until known.
    pub result: String,
    /// The nested tool-call headers it ran (`Bash(curl …)` one-liners), for
    /// the Ctrl+O cell after the roster entry is swept.
    pub tool_headers: Vec<String>,
    /// The model-facing tool-result text (immutable — see the struct docs).
    pub output: String,
    /// The provider's own id for the `agent` call this entry answers
    /// (`ToolCall::call_id`'s twin, `docs/providers/prompt-caching.md`).
    pub call_id: Option<String>,
    /// The model's verbatim arguments for that call, replayed as sent; the
    /// typed fields above rebuild an equivalent object when a record made
    /// before the field existed carries none.
    pub arguments: Option<String>,
    /// The call's index in its round (`ToolCall::position`'s twin): the
    /// group resolves before the round's ordinary calls run, so its record
    /// lands first whatever order the model made the calls in.
    pub position: Option<usize>,
}

/// A resolved group of `agent` tool calls from one round, committed as a
/// single tree cell — `● {n} agents finished (ctrl+o to expand)` /
/// `● {n} background agents launched (↓ to manage)` — and expanded in the
/// Ctrl+O transcript as one `● Agent({description})` cell per entry. See
/// `docs/agents/agent-tool.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentGroup {
    /// Whether the group resolved by *launching in the background* (the calls
    /// returned launch acknowledgements and the agents keep running).
    pub background: bool,
    pub agents: Vec<AgentGroupEntry>,
    /// The round's batch id (`ToolCall::batch`'s twin): a group launched in
    /// the same round as other calls replays inside that round's assistant
    /// message.
    pub batch: Option<u64>,
    /// Wall-clock stamp (recorded like every item's; never displayed).
    pub timestamp: String,
}

impl AgentGroup {
    /// Did every agent in the group finish cleanly? Picks the committed
    /// cell's green vs red bullet (a background launch is green by
    /// definition — nothing has failed yet).
    #[must_use]
    pub fn ok(&self) -> bool {
        self.background || self.agents.iter().all(|agent| agent.status.ok())
    }
}

/// A **background** agent's completion notice, committed to history as a
/// one-line cell — `● Agent "{description}" finished · 35s` (green) /
/// `was stopped by user` / `failed` (red) — the background-shell notice's
/// agent twin. The `result` rides the item for the model's context (the
/// final response) but is never rendered. See `docs/agents/agent-tool.md`.
///
/// One kind reports no end ([`resumed`](Self::resumed)): the user's message
/// started a settled agent again — `● Agent "{description}" was resumed by
/// user` (cyan) — so the lead stops believing it is over
/// (`docs/agents/agent-tools.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentNotice {
    pub id: String,
    pub description: String,
    /// The terminal status (`Done` / `Failed` / `Interrupted`).
    pub status: AgentStatus,
    /// Its total runtime in whole seconds.
    pub secs: u64,
    /// The final response (or error) — context-only, never rendered.
    pub result: String,
    /// Wall-clock stamp (recorded like every item's; never displayed).
    pub timestamp: String,
    /// The messages the user sent the agent directly, in its session view,
    /// that this run answered (`AgentRun::user_messages`) — named in the
    /// note so the lead knows the conversation was the user's
    /// (`docs/agents/agent-tools.md`).
    pub user_messages: Vec<String>,
    /// The agent did **not** settle: the user's message started it again
    /// after its run had ended (`docs/agents/agent-tools.md`) — the shell notice's
    /// `waiting` twin, a notice that
    /// reports no end. `status` is then how that run had ended — what the
    /// lead last heard — `user_messages` the message that resumed it, and
    /// `secs`/`result` say nothing.
    pub resumed: bool,
}

impl AgentNotice {
    /// Did the agent finish cleanly? Green vs red bullet.
    #[must_use]
    pub const fn ok(&self) -> bool {
        self.status.ok()
    }

    /// The rendered one-liner (the user's reference wording). The runtime
    /// humanizes past a minute (`· 6m 2s`, never a bare `362s`) — the
    /// [`format_elapsed`] contract every runtime display shares.
    #[must_use]
    pub fn headline(&self) -> String {
        if self.resumed {
            return format!("Agent \"{}\" was resumed by user", self.description);
        }
        match self.status {
            AgentStatus::Interrupted => {
                format!("Agent \"{}\" was stopped by user", self.description)
            }
            AgentStatus::Failed => format!("Agent \"{}\" failed", self.description),
            _ => format!(
                "Agent \"{}\" finished · {}",
                self.description,
                format_elapsed(self.secs)
            ),
        }
    }

    /// The model-facing context note: outcome + the final response — the
    /// bracketed user-role form `context::context_messages` sends,
    /// and the automatic follow-up turn's prompt text (the background-shell
    /// pattern, `docs/tools/background.md`).
    #[must_use]
    pub fn context_text(&self) -> String {
        if self.resumed {
            return self.resumed_text();
        }
        let outcome = match self.status {
            AgentStatus::Interrupted => "was stopped by the user".to_string(),
            AgentStatus::Failed => "failed".to_string(),
            _ => format!("completed in {}", format_elapsed(self.secs)),
        };
        let body = if self.result.trim().is_empty() {
            "(no output)"
        } else {
            self.result.trim_end_matches('\n')
        };
        // The id rides beside the task: `agentsend` continues the
        // conversation this note reports on (docs/agents/agent-tools.md).
        let mut text = format!(
            "[background agent] Agent \"{}\" ({}) {outcome}.\n",
            self.description, self.id,
        );
        if let Some(note) = user_messages_note(&self.user_messages) {
            text.push_str(&note);
            text.push('\n');
        }
        text.push_str("Final response:\n");
        text.push_str(body);
        text
    }

    /// The note of a [`resumed`](Self::resumed) agent: it is working again,
    /// on the user's word, over the outcome the lead last heard — and the
    /// task is its, so the lead neither redoes the work nor launches a
    /// replacement (`docs/agents/agent-tools.md`).
    fn resumed_text(&self) -> String {
        let after = match self.status {
            AgentStatus::Failed => "failed",
            AgentStatus::Interrupted => "was stopped",
            _ => "finished",
        };
        let mut text = format!(
            "[background agent] Agent \"{}\" ({}) is running again: the user resumed it \
             after it {after}. It continues its own conversation, and you will be notified \
             with its final response when it finishes. Leave its task to it — don't redo \
             the work or launch another agent for it; if you need its result to go on, \
             agentoutput with `wait` blocks until it finishes.",
            self.description, self.id,
        );
        if let Some(note) = user_messages_note(&self.user_messages) {
            text.push('\n');
            text.push_str(&note);
        }
        text
    }
}

/// The **live** agent group — the round's `agent` calls between their
/// `StreamEvent::AgentBatch` announcement and their resolution: the strip
/// previews it as the blue `● Running {n} agents…` tree cell (rendered from
/// the roster entries these ids name). Cleared by
/// `App::finish_agent_group`; an interrupt / backend error resolves it
/// locally (`App::resolve_live_agent_group`) because the channel swap drops
/// the backend's own `AgentGroupDone`. See `docs/agents/agent-tool.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentGroupLive {
    pub ids: Vec<String>,
    pub background: bool,
    /// The batch of the round the group was launched in — what its record
    /// carries when it resolves (`docs/providers/prompt-caching.md`).
    pub batch: Option<u64>,
}

/// What the user's `x` on a roster row did — the two halves of the
/// stop-then-clear grammar (`App::stop_agent`, `docs/agents/agent-tool.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentStop {
    /// A **running** agent was interrupted. Its row stays, red, for the
    /// longer `agents::AGENT_STOPPED_LINGER` — the boundary kills
    /// the thread and arms that sweep. Carries the completion notice a
    /// *background* agent owes (a foreground one resolves with its group).
    Stopped(Option<AgentNotice>),
    /// An already-settled row was **cleared** — the second `x`. It leaves the
    /// roster at once (the entry's data stays for its group's resolution
    /// until the sweep collects it).
    Cleared,
}

/// One background shell's completion, committed to history as a one-line
/// notice cell (`● Background command "{description}" completed (exit code
/// 0)` — green bullet on success, red on failure or a user stop). The
/// `output_tail` rides the item for the model's context
/// (`context::context_messages`) but is never rendered — the model
/// summarises it in the automatic follow-up turn. See `docs/tools/background.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundNotice {
    /// The human description shown in the headline: the model-supplied
    /// `description` argument, falling back to the command line.
    pub description: String,
    /// The registry task id (`bvyo7tkbe`, …) — the record's internal key
    /// (never model-facing: the launch text and the context note both
    /// identify the shell by its description alone).
    pub id: String,
    /// The exit code, or `None` when the process died to a signal.
    pub code: Option<i32>,
    /// Whether the user stopped it (the manager's `x` / a `/clear` sweep).
    pub killed: bool,
    /// The last lines of output at exit — context-only, never rendered.
    pub output_tail: String,
    /// The launching subagent's **type label** (`general-purpose`), when a
    /// subagent launched the shell — the headline's ` · from the {type}
    /// agent` suffix and the context note's attribution
    /// (`docs/agents/agent-tool.md`). `None` = the main conversation.
    pub origin: Option<String>,
    /// The session did not end: it **stopped to ask for input** nobody was
    /// there to see (`docs/tools/bash-tools.md`). Still running, so the note names
    /// its session for `bashsend`/`bashkill`, and `output_tail` is its
    /// screen; `code` and `killed` say nothing.
    pub waiting: bool,
    /// Wall-clock stamp of when the completion was recorded. Recorded but not
    /// displayed, like tool stamps. See `docs/ui/timestamps.md`.
    pub timestamp: String,
}

impl BackgroundNotice {
    /// Did the command succeed (exit code 0, not stopped by the user)? Picks
    /// the notice bullet colour: green for success, red otherwise — amber for
    /// a session [`waiting`](Self::waiting) for input, which has not ended.
    #[must_use]
    pub fn ok(&self) -> bool {
        !self.waiting && !self.killed && self.code == Some(0)
    }

    /// The rendered one-liner: `Background command "{description}" {outcome}`
    /// — plus a ` · from the {type} agent` suffix when a subagent launched
    /// the shell.
    #[must_use]
    pub fn headline(&self) -> String {
        let outcome = self.outcome_phrase();
        let mut headline = format!("Background command \"{}\" {outcome}", self.description);
        if let Some(origin) = &self.origin {
            headline.push_str(&format!(" · from the {origin} agent"));
        }
        headline
    }

    /// The outcome clause of the headline / context note — an ended shell's
    /// in the words a companion call naming it uses too
    /// ([`exit_outcome`]).
    #[must_use]
    pub fn outcome_phrase(&self) -> String {
        if self.waiting {
            return "is waiting for input".to_string();
        }
        exit_outcome(self.code, self.killed)
    }

    /// The model-facing context note: the headline plus the output tail (the
    /// bracketed user-role form `context::context_messages` sends). Also the
    /// automatic follow-up turn's prompt text. A subagent-launched shell is
    /// attributed (`launched by the {type} agent`) so the reader knows whose
    /// task it belonged to.
    ///
    /// A session [`waiting`](Self::waiting) for input is still running, so its
    /// note names the session — the id `bashsend` and `bashkill` take — and
    /// shows its screen rather than a final output.
    #[must_use]
    pub fn context_text(&self) -> String {
        let tail = if self.output_tail.trim().is_empty() {
            "(no output)"
        } else {
            self.output_tail.trim_end_matches('\n')
        };
        let origin = self
            .origin
            .as_ref()
            .map(|agent| format!(" (launched by the {agent} agent)"))
            .unwrap_or_default();
        if self.waiting {
            return format!(
                "[background] Background command \"{}\"{origin} {} (session {}).\n\
                 Screen (tail):\n{tail}\n\
                 Answer it with bashsend, or stop it with bashkill.",
                self.description,
                self.outcome_phrase(),
                self.id,
            );
        }
        format!(
            "[background] Background command \"{}\"{origin} {}.\nFinal output (tail):\n{tail}",
            self.description,
            self.outcome_phrase(),
        )
    }
}

/// A `/compact` marker's payload: the model-written handoff summary the
/// context derivation bridges into every later request, local
/// compaction (`docs/architecture/compact.md`). Renders as the `● Context compacted` cell
/// (the summary body expands in the Ctrl+O transcript only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compaction {
    /// The compact turn's full streamed reply — the handoff summary (may be
    /// empty when the model streamed nothing; the derivation substitutes
    /// "(no summary available)").
    pub summary: String,
    /// Wall-clock stamp (recorded like every item's; never displayed).
    pub timestamp: String,
    /// The context gauge when the compaction began (tokens) — the cell shows
    /// `· {before} → {after} tokens`. 0 = unknown (an old rollout), hiding
    /// the clause.
    pub before: u64,
    /// The re-estimated context size right after the compaction (tokens).
    pub after: u64,
    /// Whether this compaction was **auto-triggered** by the context gauge
    /// crossing the threshold (the cell appends `· auto`), vs the manual
    /// `/compact` command. See `docs/architecture/compact.md`.
    pub auto: bool,
    /// How long the summarization turn ran, in whole seconds — the cell's
    /// ` · {elapsed}` clause ([`format_elapsed`]-humanized). 0 = unknown (an
    /// old rollout), hiding the clause.
    pub secs: u64,
}

/// One settled thinking phase: the model's whole chain-of-thought for it, how
/// long it ran, and what it cost.
///
/// Recorded as [`HistoryItem::Reasoning`] the moment the phase ends — before
/// the round's reply text or tool calls exist — so it slots ahead of them in
/// history and in scrollback alike. Rendered collapsed inline
/// (`ui::reasoning_lines`) and expanded in the Ctrl+O transcript, the
/// same contract a tool call has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reasoning {
    /// The whole streamed chain-of-thought. Shown only in the live block while
    /// it streams and in the Ctrl+O transcript afterwards — never inline, and
    /// never replayed to the model (`context::context_messages` skips
    /// it).
    pub text: String,
    /// How long the phase ran, in whole seconds (the boundary's thinking
    /// clock) — the cell's `Thought for {…}` clause, humanized by
    /// [`format_elapsed`].
    pub secs: u64,
    /// What the phase cost: the token estimate at first, **snapped** to
    /// the provider's `completion_tokens_details.reasoning_tokens` when the
    /// round's usage frame arrives (`App::apply_usage`). 0 hides the clause.
    pub tokens: usize,
    /// Wall-clock stamp (recorded like every item's; never displayed).
    pub timestamp: String,
}

/// The note telling the lead which messages the **user** sent an agent
/// directly, in its session view (`docs/agents/agent-tools.md`): the completion
/// notice and a foreground result both carry it, because a model that reads
/// an answer to a question it never asked cannot otherwise know who asked.
/// One `- ` bullet per message, a multi-line one indented beneath its own.
/// `None` when the user sent nothing.
#[must_use]
pub fn user_messages_note(messages: &[String]) -> Option<String> {
    if messages.is_empty() {
        return None;
    }
    let mut lines = vec![
        "The user messaged this agent directly in its session view — these came from the \
         user, not from you:"
            .to_string(),
    ];
    for message in messages {
        let mut rows = message.trim_end_matches('\n').lines();
        lines.push(format!("- {}", rows.next().unwrap_or_default()));
        lines.extend(rows.map(|row| format!("  {row}")));
    }
    Some(lines.join("\n"))
}

/// How a shell ended, in the words its notice and a companion call naming it
/// share: `completed (exit code 0)`, `failed (exit code 2)`, `was terminated
/// by a signal` (no code), `was stopped by the user` (the registry's own
/// kill).
#[must_use]
pub fn exit_outcome(code: Option<i32>, killed: bool) -> String {
    if killed {
        return "was stopped by the user".to_string();
    }
    match code {
        Some(0) => "completed (exit code 0)".to_string(),
        Some(code) => format!("failed (exit code {code})"),
        None => "was terminated by a signal".to_string(),
    }
}

/// A subagent's lifecycle — the tree row / footer `◯` colour and the
/// `⎿ Done` / `⎿ Interrupted` footers key off it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    /// Announced but no event has arrived yet — `⎿ Initializing…`.
    Pending,
    /// Its loop is streaming rounds / running tools.
    Running,
    /// Finished with a final response (green).
    Done,
    /// Its backend errored (red).
    Failed,
    /// Stopped by the user (`x`, Esc on the foreground group, `/clear`) (red).
    Interrupted,
}

impl AgentStatus {
    /// Has the agent reached a terminal state?
    #[must_use]
    pub const fn is_final(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Interrupted)
    }

    /// Did it finish successfully? Picks the green vs red colouring.
    #[must_use]
    pub const fn ok(self) -> bool {
        matches!(self, Self::Done)
    }

    /// The `⎿ {label}` status word shown for a settled agent.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "Initializing…",
            Self::Running => "Running…",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Interrupted => "Interrupted",
        }
    }
}

/// Humanize an elapsed count of whole seconds — combined two-unit, so the
/// display scales past a bare seconds counter: `{s}s` under a minute (the
/// live seconds keep ticking so a running timer never looks frozen),
/// `{m}m {s}s` under an hour, `{h}h {m}m` past an hour (`h` grows
/// unbounded). Distinct from `crate::session::relative_age`, which is a
/// **single-unit** static age label (`2m`, `1h`). Shared by the live status
/// line, its `Thinking for …` clause, the committed `… for …` summary, and
/// every other runtime display — tool footers, the shell manager's Runtime
/// field, an agent's counters and completion notice — so they all read the
/// same (`docs/ui/status-indicator.md`). Lives in the pure core (beside the
/// state whose display strings use it); `ui` re-exports it.
#[must_use]
pub fn format_elapsed(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let minutes = secs / 60;
    if minutes < 60 {
        return format!("{minutes}m {}s", secs % 60);
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// `/init` prompt (`prompts/init.md`, its `prompt_for_init_command.md`
/// verbatim): generate an `AGENTS.md` contributor guide — never overwriting an
/// existing one. Submitted as a **regular user turn** (`Action::Submit`), so
/// the model's agentic tool loop does the exploring and writing; the prompt is
/// the whole feature. See `docs/state/init.md`.
pub const INIT_PROMPT: &str = include_str!("../../../prompts/init.md");

/// The model-facing tool result for an `agent` call the user (or an Esc
/// interrupt) stopped before completion — what the recorded group entry's
/// `output` replays into later contexts.
pub const AGENT_STOPPED_OUTPUT: &str = "[agent stopped by the user before completion]";

/// Which tools a subagent type is offered.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AgentTools {
    /// No `tools:` key (or a bare `*`) — every tool the session has.
    #[default]
    All,
    /// The allowlist as the file wrote it: built-in display names
    /// (`Bash`, `Read`, …), wire names, and `*`-suffixed globs.
    Only(Vec<String>),
}

impl AgentTools {
    /// Read a `tools:` value. Tolerant of the three spellings a file may use
    /// — `Bash, Read`, `[Bash, Read]`, and a YAML block sequence (which the
    /// frontmatter scanner folds to `- Bash - Read`) — because the difference
    /// is the author's habit, not an intent.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        let entries: Vec<String> = value
            .split([',', '\n'])
            .flat_map(|part| part.split_whitespace())
            .map(|entry| {
                // Brackets and quotes at either end are punctuation; a `-` is
                // only ever a YAML sequence dash, which is at the FRONT — a
                // trailing one belongs to the name (tool names may contain
                // hyphens).
                entry
                    .trim_matches(['[', ']', '"', '\''])
                    .trim_start_matches('-')
                    .trim()
            })
            .filter(|entry| !entry.is_empty())
            .map(str::to_string)
            .collect();
        if entries.is_empty() || entries.iter().any(|entry| entry == ALL_TOOLS) {
            return Self::All;
        }
        Self::Only(entries)
    }

    /// Is the tool whose **wire** name is `name` (`bash`, `read`,
    /// `web_search`) in this allowlist?
    ///
    /// Case-insensitive — the file writes `Bash` and the wire says `bash` —
    /// and a trailing `*` globs, so one `task*` entry covers the task tools.
    #[must_use]
    pub fn allows(&self, name: &str) -> bool {
        let Self::Only(entries) = self else {
            return true;
        };
        let name = name.trim().to_ascii_lowercase();
        let listed = |name: &str| {
            entries.iter().any(|entry| {
                let entry = entry.trim().to_ascii_lowercase();
                match entry.strip_suffix('*') {
                    Some(prefix) => name.starts_with(prefix),
                    None => entry == name,
                }
            })
        };
        // `bashsend`, `bashwait`, `bashkill` and `bashlist` continue what a
        // `bash` call started, so a type that may run commands may finish the
        // ones it starts (docs/tools/bash-tools.md) — the legacy `bash_session`
        // too.
        listed(&name) || (is_bash_family(&name) && listed("bash"))
    }

    /// Whether this set reaches a tool that expands secret placeholders
    /// (`crate::secrets::expands_placeholders`) — what decides whether a
    /// subagent of the type is briefed on the user's secrets
    /// (`docs/state/secrets.md`).
    #[must_use]
    pub fn reaches_secrets(&self) -> bool {
        if matches!(self, Self::All) {
            return true;
        }
        [
            "bash",
            crate::tool_names::BASH_SEND_TOOL,
            crate::tool_names::BASH_SESSION_TOOL_NAME,
            "read",
            "write",
            "edit",
        ]
        .into_iter()
        .any(|tool| self.allows(tool))
    }

    /// How the listing renders this set: `*`, or the allowlist as written.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::All => ALL_TOOLS.to_string(),
            Self::Only(entries) => entries.join(", "),
        }
    }
}

/// An attachment's encoded `data:` URL, shared rather than copied.
///
#[derive(Clone, PartialEq, Eq)]
enum AttachmentInner {
    Inline(String),
    File {
        mime: Box<str>,
        path: PathBuf,
        bytes_len: u64,
    },
}

/// 附件图片引用：优先保存磁盘路径与长度，仅在测试或内联 URL 场景持有完整字符串；
/// 真正走流式 HTTP 发送时按 48 KiB 分块从磁盘读出并现编 base64，不在内存保留整图数据。
#[derive(Clone, PartialEq, Eq)]
pub struct AttachmentUrl(Arc<AttachmentInner>);

/// 线程局部流式附件注册钩子：由 `zeroth-providers::body` 在写出请求体期间激活，
/// 把磁盘文件附件注册为流式 base64 占位标记，使 `zeroth-model` 保持零反向依赖。
pub type AttachmentStreamHook = fn(&str, &Path, u64, bool) -> Option<String>;

thread_local! {
    static STREAM_HOOK: RefCell<Option<AttachmentStreamHook>> = const { RefCell::new(None) };
}

/// 在当前线程设置或清除附件流式序列化钩子，并返回旧值。
pub fn swap_attachment_stream_hook(
    hook: Option<AttachmentStreamHook>,
) -> Option<AttachmentStreamHook> {
    STREAM_HOOK.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), hook))
}

fn try_stream_token(mime: &str, path: &Path, bytes_len: u64, with_prefix: bool) -> Option<String> {
    STREAM_HOOK
        .with(|slot| (*slot.borrow()).and_then(|hook| hook(mime, path, bytes_len, with_prefix)))
}

impl AttachmentUrl {
    /// 构造指向磁盘图片文件的轻量附件句柄（不在内存分配 `data:` URL 字符串）。
    #[must_use]
    pub fn from_file(mime: impl Into<Box<str>>, path: PathBuf, bytes_len: u64) -> Self {
        Self(Arc::new(AttachmentInner::File {
            mime: mime.into(),
            path,
            bytes_len,
        }))
    }

    /// 两个句柄是否共享同一份底层分配。
    #[must_use]
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }

    /// 若是内联字符串变体，返回其切片；磁盘流式附件返回 `None`。
    #[must_use]
    pub fn inline_str(&self) -> Option<&str> {
        match self.0.as_ref() {
            AttachmentInner::Inline(s) => Some(s.as_str()),
            AttachmentInner::File { .. } => None,
        }
    }

    /// 若是磁盘流式附件，返回 `(mime, path, bytes_len)`。
    #[must_use]
    pub fn file_parts(&self) -> Option<(&str, &Path, u64)> {
        match self.0.as_ref() {
            AttachmentInner::File {
                mime,
                path,
                bytes_len,
            } => Some((mime, path, *bytes_len)),
            AttachmentInner::Inline(_) => None,
        }
    }

    /// 该句柄在内存缓存中的估算字节占用。
    #[must_use]
    pub fn resident_bytes(&self) -> usize {
        match self.0.as_ref() {
            AttachmentInner::Inline(s) => s.len(),
            AttachmentInner::File { path, mime, .. } => {
                std::mem::size_of::<AttachmentInner>() + mime.len() + path.as_os_str().len()
            }
        }
    }

    /// 读取为完整 `data:` URL（仅用于非流式测试或序列化回退路径）。
    #[must_use]
    pub fn to_data_url(&self) -> std::borrow::Cow<'_, str> {
        match self.0.as_ref() {
            AttachmentInner::Inline(s) => std::borrow::Cow::Borrowed(s.as_str()),
            AttachmentInner::File {
                mime,
                path,
                bytes_len,
            } => {
                let mut out = format!("data:{mime};base64,");
                if let Ok(file) = std::fs::File::open(path) {
                    let mut reader = std::io::BufReader::new(file);
                    let len_hint = usize::try_from(*bytes_len).unwrap_or(0);
                    out.reserve(len_hint.div_ceil(3) * 4);
                    let mut buf = vec![0u8; 48 * 1024];
                    loop {
                        let mut filled = 0;
                        while filled < buf.len() {
                            match std::io::Read::read(&mut reader, &mut buf[filled..]) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => filled += n,
                            }
                        }
                        base64_encode_into(&buf[..filled], &mut out);
                        if filled < buf.len() {
                            break;
                        }
                    }
                }
                std::borrow::Cow::Owned(out)
            }
        }
    }
}

/// 仅序列化纯 base64 主体（不含 `data:<mime>;base64,` 前缀）的轻量包装，供 Anthropic / Ollama 使用。
pub struct AttachmentBase64<'a>(pub &'a AttachmentUrl);

impl serde::Serialize for AttachmentBase64<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.0.as_ref() {
            AttachmentInner::Inline(s) => {
                let payload = s
                    .strip_prefix("data:")
                    .and_then(|rest| rest.split_once(";base64,"))
                    .map_or(s.as_str(), |(_, p)| p);
                serializer.serialize_str(payload)
            }
            AttachmentInner::File {
                mime,
                path,
                bytes_len,
            } => {
                if let Some(token) = try_stream_token(mime, path, *bytes_len, false) {
                    return serializer.serialize_str(&token);
                }
                let url = self.0.to_data_url();
                let payload = url
                    .strip_prefix("data:")
                    .and_then(|rest| rest.split_once(";base64,"))
                    .map_or(url.as_ref(), |(_, p)| p);
                serializer.serialize_str(payload)
            }
        }
    }
}

/// The `tools:` value (and the listing's rendering) meaning every tool.
pub const ALL_TOOLS: &str = "*";

/// Is `name` one of the bash tools — `bash`, a companion, or the legacy
/// `bash_session` — by wire name? What a `tools: Bash` grant covers
/// (`docs/tools/bash-tools.md`).
#[must_use]
pub fn is_bash_family(name: &str) -> bool {
    matches!(
        name,
        "bash" | BASH_SEND_TOOL | BASH_WAIT_TOOL | BASH_KILL_TOOL | BASH_LIST_TOOL
    ) || name == BASH_SESSION_TOOL_NAME
}

impl fmt::Display for AttachmentUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_data_url())
    }
}

impl fmt::Debug for AttachmentUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.as_ref() {
            AttachmentInner::Inline(s) => fmt::Debug::fmt(s.as_str(), f),
            AttachmentInner::File {
                mime,
                path,
                bytes_len,
            } => f
                .debug_struct("AttachmentUrl::File")
                .field("mime", mime)
                .field("path", path)
                .field("bytes_len", bytes_len)
                .finish(),
        }
    }
}

impl From<String> for AttachmentUrl {
    fn from(url: String) -> Self {
        Self(Arc::new(AttachmentInner::Inline(url)))
    }
}

impl From<&str> for AttachmentUrl {
    fn from(url: &str) -> Self {
        Self(Arc::new(AttachmentInner::Inline(url.to_string())))
    }
}

impl serde::Serialize for AttachmentUrl {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.as_ref() {
            AttachmentInner::Inline(s) => serializer.serialize_str(s.as_str()),
            AttachmentInner::File {
                mime,
                path,
                bytes_len,
            } => {
                if let Some(token) = try_stream_token(mime, path, *bytes_len, true) {
                    return serializer.serialize_str(&token);
                }
                serializer.serialize_str(&self.to_data_url())
            }
        }
    }
}

/// The wire tool name (lowercase, as declared to the provider) for a finished
/// tool's display `name` (title-cased by `llm::tools::display_name`). The four
/// known tools reverse exactly; anything else falls back to a lowercase of the
/// display name.
pub fn wire_tool_name(display: &str) -> String {
    match display {
        "Bash" => "bash".to_string(),
        "Read" => "read".to_string(),
        "Write" => "write".to_string(),
        "Edit" => "edit".to_string(),
        // The wire names with an underscore, which the lowercase fallback
        // would miss (docs/tools/interactive-shell.md, docs/tools/web-search.md).
        crate::tool_names::BASH_SESSION_TOOL_DISPLAY => {
            crate::tool_names::BASH_SESSION_TOOL_NAME.to_string()
        }
        crate::tool_names::WEB_SEARCH_DISPLAY => crate::tool_names::WEB_SEARCH_TOOL.to_string(),
        crate::tool_names::WEB_FETCH_DISPLAY => crate::tool_names::WEB_FETCH_TOOL.to_string(),
        other => other.to_ascii_lowercase(),
    }
}

/// One of the banner mascots — a small block-character creature drawn
/// flush-left in the startup header, wearing the banner's cyan → blue
/// gradient. The catalog is fixed; [`Mascot::ALL`] lists it in picker order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mascot {
    /// The crested hatchling — the default.
    #[default]
    Crest,
    Bloom,
    Sprout,
    Twin,
    Skiter,
    Gem,
}

/// `base64_encode`, appended onto `out` — so a `data:` URL can be built
/// around a multi-megabyte image in one allocation instead of encoding into a
/// string and copying it into a second one behind the prefix.
pub fn base64_encode_into(bytes: &[u8], out: &mut String) {
    out.reserve(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_ALPHABET[(n >> 18) & 0x3f] as char);
        out.push(BASE64_ALPHABET[(n >> 12) & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            BASE64_ALPHABET[(n >> 6) & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_ALPHABET[n & 0x3f] as char
        } else {
            '='
        });
    }
}

/// The base64 alphabet (RFC 4648, standard `+/` variant).
pub const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The product's own name — what the agent is called wherever the app speaks
/// about itself to the user: the startup banner's title
/// (`ui::theme::HEADER_NAME`) and the `AskUserQuestion` cell's headline
/// (`ask::ANSWERED_HEADLINE`, `docs/tools/ask.md`). One place, because a name that
/// lives in several literals is a name that ends up disagreeing with itself —
/// the ported reference's `User answered Claude's questions:` being exactly
/// that bug.
pub const APP_NAME: &str = "Zeroth";

impl Mascot {
    /// Every mascot, in the order the `/mascot` picker lists them.
    pub const ALL: [Self; 6] = [
        Self::Crest,
        Self::Bloom,
        Self::Sprout,
        Self::Twin,
        Self::Skiter,
        Self::Gem,
    ];

    /// The lowercase name the picker lists and `mascot.json` records.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Crest => "crest",
            Self::Bloom => "bloom",
            Self::Sprout => "sprout",
            Self::Twin => "twin",
            Self::Skiter => "skiter",
            Self::Gem => "gem",
        }
    }

    /// The one-line description the picker's preview caption shows under
    /// the mascot's name, over its banner.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Crest => "A crested hatchling flaring its frill",
            Self::Bloom => "A round little creature in full bloom",
            Self::Sprout => "A seedling pushing up its first leaf",
            Self::Twin => "Two tufted ears over one shared grin",
            Self::Skiter => "A many-legged skitterer on the move",
            Self::Gem => "A cut gem catching the terminal light",
        }
    }

    /// The block-character art, one `&str` per row, drawn verbatim (leading
    /// spaces included — a `\`-continued literal would strip them). Every
    /// glyph is single-width (`docs/ui/table-streaming.md` *Wide glyphs*).
    #[must_use]
    pub const fn art(self) -> &'static [&'static str] {
        match self {
            Self::Crest => &[" ▙▄▙▄▟▄▟", "▝▜▄███▄▛▘", "  ▘▘ ▝▝"],
            Self::Bloom => &[" ▄█████▄", "▀█▄███▄█▀", " ▝▝   ▘▘"],
            Self::Sprout => &["    █", "▗▟▀███▀▙▖", " ▝▛▛▀▜▜▘"],
            Self::Twin => &[" ██▄▄▄██", "▝▜▄███▄▛▘", "  ▘▘ ▝▝"],
            Self::Skiter => &["▗▟▀███▀▙▖", "▝▜█████▛▘", " ▘▘▝ ▘▝▝"],
            Self::Gem => &["  ▄▟█▙▄", "▝▀██▄██▀▘", "   ▝▀▘"],
        }
    }

    /// The widest art row in display columns — where the banner's metadata
    /// column starts (past the `crate::ui` gap). The art is pure ASCII-width
    /// block glyphs (one column each), so `chars().count()` *is* the display
    /// width; asserted by the catalog tests against the real width measure.
    #[must_use]
    pub fn art_width(self) -> usize {
        self.art()
            .iter()
            .map(|row| row.chars().count())
            .max()
            .unwrap_or(0)
    }

    /// The mascot with this name (case-insensitive), if the catalog holds one
    /// — how `mascot.json` reads back (`Look::from_name`).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|m| m.name().eq_ignore_ascii_case(name))
    }
}

/// The ways in, in the order the method step lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginMethod {
    /// Paste a provider's API key.
    ApiKey,
    /// Connect a model server running on this machine or the network
    /// (Ollama, LM Studio) — no key, an address (`docs/providers/local-models.md`).
    Local,
    /// Manage connections and remove saved credentials.
    Connections,
}

impl LoginMethod {
    /// The methods in list order.
    pub const ALL: [Self; 3] = [Self::ApiKey, Self::Local, Self::Connections];

    /// The row label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::ApiKey => zeroth_state::i18n::app::login_method_api_key(),
            Self::Local => zeroth_state::i18n::app::login_method_local(),
            Self::Connections => zeroth_state::i18n::app::login_method_connections(),
        }
    }
}

/// The whimsical status verbs, walked in order: a turn's line opens on the
/// entry after the last one a line wore (`App`'s verb cursor) and moves to
/// the next every [`VERB_ROTATION`], and its summary reads the past tense of
/// whichever it wore last. Deterministic so the demo varies yet stays testable
/// — no RNG (mirrors how `dummy_response`
/// picks a reply).
pub const STATUS_VERBS: &[StatusVerb] = &[
    StatusVerb::new("Working", "Worked"),
    StatusVerb::new("Generating", "Generated"),
    StatusVerb::new("Pondering", "Pondered"),
    StatusVerb::new("Cooking", "Cooked"),
    StatusVerb::new("Brewing", "Brewed"),
    StatusVerb::new("Crunching", "Crunched"),
    StatusVerb::new("Conjuring", "Conjured"),
    StatusVerb::new("Churning", "Churned"),
    StatusVerb::new("Computing", "Computed"),
    StatusVerb::new("Synthesizing", "Synthesized"),
];

/// Humanize a **timeout** — a limit, not a measurement — for the running
/// `bash` cell's `(22s · wait 1m 50s)` clock row (`docs/ui/tool-streaming.md`):
/// [`format_elapsed`]'s units with every zero part dropped, since a limit
/// reads whole (`2m` for the tool's 120 000 ms default, never `2m 0s`, where
/// the elapsed beside it keeps its seconds because it moves): `10m`,
/// `1m 50s`, `30s`, `1h 1m 1s`; and a sub-second remainder kept as a
/// fraction with its trailing zeros trimmed (`1.5s`, `0.25s`), because a
/// model may send any millisecond count and a limit shown rounded is a limit
/// misreported. `0s` for zero.
#[must_use]
pub fn format_timeout(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms / 60_000) % 60;
    let secs = (ms / 1_000) % 60;
    let millis = ms % 1_000;
    let mut parts = Vec::with_capacity(3);
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    if millis > 0 {
        let fraction = format!("{millis:03}");
        parts.push(format!("{secs}.{}s", fraction.trim_end_matches('0')));
    } else if secs > 0 || parts.is_empty() {
        parts.push(format!("{secs}s"));
    }
    parts.join(" ")
}

/// What `App::withdraw_attempt` took back of a failed reply attempt, for the
/// boundary to settle the screen by (`docs/providers/offline.md` *A connection lost
/// mid-reply*). The default — nothing at all — is a retry before any content.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[must_use]
pub struct Withdrawn {
    /// History items the attempt had recorded and the withdrawal popped — a
    /// finalised run of its text, a thought it settled. Whatever of them
    /// reached scrollback is now on screen with nothing behind it, so the
    /// boundary rebuilds from history.
    pub records: usize,
    /// Whether the strip was showing any of the attempt's output — reply text,
    /// an open thought, a `write` previewing — which goes with the next frame.
    pub live: bool,
}

/// The estimate of a derived context: every message's text, a flat
/// `IMAGE_INPUT_TOKENS` per attachment, and each tool call's name and
/// arguments. The one counting rule behind both context gauges — the main
/// session's (`App::estimate_context`, which adds the system prompt
/// and hands in the fragments-led derivation) and a subagent's
/// (`crate::agents::AgentRun`, over its own transcript) — so the two can
/// never disagree about what a message costs (`docs/agents/agent-context-gauge.md`).
#[must_use]
pub fn estimate_messages_tokens(messages: &[crate::context::ContextMessage]) -> usize {
    let mut count = count_tokens;
    messages
        .iter()
        .map(|message| message_tokens(message, &mut count))
        .sum()
}

/// [`estimate_messages_tokens`]' rule for **one** message, counting with
/// `count`: its text, a flat `IMAGE_INPUT_TOKENS` per attachment, and each
/// tool call's name and arguments. The Ctrl+D view labels every entry with
/// it (`docs/architecture/context.md`), handing in a memoized counter so a rebuild
/// tokenizes only what is new — and since the gauge sums the very same rule,
/// the entries add up to what the footer reads.
pub fn message_tokens(
    message: &crate::context::ContextMessage,
    count: &mut dyn FnMut(&str) -> usize,
) -> usize {
    let calls: usize = message
        .tool_calls
        .iter()
        .map(|call| count(&call.name) + count(&call.arguments))
        .sum();
    count(&message.text) + message.images.len() * IMAGE_INPUT_TOKENS + calls
}

/// The nested `Name(args)` one-liner of one tool call an agent ran — the
/// Ctrl+O agent cell's summary row (`agent_tool_headers`, and the live
/// cell's for a call still on the run); `file_tool_header` is its inverse.
/// The `args` are the call's summary as recorded — a file tool's path the
/// model's own — so the entry round-trips the rollout unchanged and the cell
/// shows the path by the session's rule at paint time (`docs/tools/tools.md` *Path
/// display*).
pub fn tool_header_text(name: &str, args: &str) -> String {
    format!("{name}({args})")
}

/// Append a streamed reasoning delta to the live buffer, stopping at the
/// module cap and leaving a marker so a truncated block says so.
pub fn append_thinking(buf: &mut String, chunk: &str) {
    let room = REASONING_TEXT_MAX_BYTES.saturating_sub(buf.len());
    if room == 0 {
        return;
    }
    if chunk.len() <= room {
        buf.push_str(chunk);
        return;
    }
    const MARKER: &str = "\n… [thought truncated]";
    if room <= MARKER.len() {
        return;
    }
    let keep_room = room - MARKER.len();
    let mut keep = keep_room.min(chunk.len());
    while keep > 0 && !chunk.is_char_boundary(keep) {
        keep -= 1;
    }
    buf.push_str(&chunk[..keep]);
    buf.push_str(MARKER);
}

/// Cap a settled thought's display/persistence text at the module cap on a
/// UTF-8 boundary, naming how much was cut.
pub fn cap_reasoning_text(text: String) -> String {
    if text.len() <= REASONING_TEXT_MAX_BYTES {
        return text;
    }
    let mut end = REASONING_TEXT_MAX_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated {} bytes]", &text[..end], text.len() - end)
}

/// Replace the token estimates of the [`HistoryItem::Reasoning`] cells at
/// `targets` with the provider's own `reasoning_tokens`, split over them by
/// weight ([`distribute`]).
///
/// The pure core of `App::snap_round_reasoning`, shared with
/// `crate::agents::AgentRun`'s own usage arm — a subagent's thinking cells
/// live on *its* transcript and need the identical snap
/// (`docs/agents/agent-view-streaming.md`), and one round's accounting rule copied
/// into two places is one that drifts.
///
/// Defensive about its indices: a history mutation between the recording and
/// the frame (a `/clear`, a backtrack) simply leaves nothing to snap.
pub fn snap_reasoning_tokens(
    history: &mut [HistoryItem],
    targets: &[usize],
    reasoning_tokens: u64,
) {
    if reasoning_tokens == 0 || targets.is_empty() {
        return;
    }
    let weights: Vec<usize> = targets
        .iter()
        .map(|&i| match history.get(i) {
            Some(HistoryItem::Reasoning(r)) => r.tokens,
            _ => 0,
        })
        .collect();
    let parts = distribute(
        usize::try_from(reasoning_tokens).unwrap_or(usize::MAX),
        &weights,
    );
    for (&i, tokens) in targets.iter().zip(parts) {
        if let Some(HistoryItem::Reasoning(r)) = history.get_mut(i) {
            r.tokens = tokens;
        }
    }
}

/// A status verb in both of its forms: the live one the spinner line
/// shimmers while a turn runs (`Working…`) and its past tense, which the
/// committed summary opens with (`Worked for 12s`). One entry is one verb, so
/// a summary can never name a different verb than the line wore. See
/// `docs/ui/status-indicator.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusVerb {
    /// The live form, drawn with a trailing `…` (`Working`).
    pub working: &'static str,
    /// Its past tense, the summary's first word (`Worked`).
    pub done: &'static str,
}

pub const REASONING_TEXT_MAX_BYTES: usize = 64 * 1024;

impl StatusVerb {
    /// One [`STATUS_VERBS`] row — a constructor so the table reads one verb
    /// per line.
    const fn new(working: &'static str, done: &'static str) -> Self {
        Self { working, done }
    }

    /// The verb at `index` in the walk through [`STATUS_VERBS`], wrapping.
    #[must_use]
    pub fn at(index: usize) -> Self {
        STATUS_VERBS[index % STATUS_VERBS.len()]
    }

    /// The walk index a rotating line has reached `elapsed` into a turn that
    /// opened on `start`: one entry further per whole [`VERB_ROTATION`],
    /// wrapped into the table.
    #[must_use]
    pub fn rotated(start: usize, elapsed: Duration) -> usize {
        let len = STATUS_VERBS.len();
        let steps = elapsed.as_millis() / VERB_ROTATION.as_millis() % len as u128;
        // `steps < len`, so the narrowing is exact.
        (start % len + steps as usize) % len
    }
}

/// How long a turn's status line wears one verb before moving on to the
/// next [`STATUS_VERBS`] entry. Thirty seconds: a quick answer keeps a single
/// verb, so its summary names the one the user watched, while a long agentic
/// turn gets a fresh word every half minute — enough to show it is still
/// going without pulling the eye off the reply streaming above it. It is a
/// whole number of the verb's shimmer sweeps (two seconds each), so a swap
/// always lands at the start of a sweep, while the band is still off the
/// text. See `docs/ui/status-indicator.md`.
pub const VERB_ROTATION: Duration = Duration::from_secs(30);

/// Split `total` over `weights` proportionally, the last part taking the
/// remainder so the parts sum to exactly `total`.
///
/// This is how one round's `reasoning_tokens` is shared out when the model
/// thought more than once in it. With a single weight — the overwhelmingly
/// common case — it is just `[total]`; with all-zero weights the whole lot
/// goes to the last part rather than vanishing.
pub fn distribute(total: usize, weights: &[usize]) -> Vec<usize> {
    let mut parts = vec![0usize; weights.len()];
    let Some((last, head)) = parts.split_last_mut() else {
        return parts;
    };
    let sum: usize = weights.iter().sum();
    let mut given = 0usize;
    for (part, weight) in head.iter_mut().zip(weights) {
        // `total * weight` can be large but both are token counts — a
        // saturating product keeps a pathological report from wrapping.
        *part = total.saturating_mul(*weight).checked_div(sum).unwrap_or(0);
        given += *part;
    }
    *last = total.saturating_sub(given);
    parts
}

impl Withdrawn {
    /// Did the withdrawal take back anything the user could see?
    #[must_use]
    pub const fn anything(self) -> bool {
        self.records > 0 || self.live
    }
}

/// Format a working directory for the footer, /// (`format_directory_display`): `~` for the home directory itself, `~/rel`
/// for paths under it (component-wise, so `/home/userx` is *not* under
/// `/home/user`), and the absolute path as-is otherwise — or when no home is
/// known, or the one given is not absolute (`$HOME` set but empty, whose
/// empty prefix would strip from every path into `~//…`). Pure: `main.rs`
/// reads the environment and passes both paths in.
#[must_use]
pub fn display_cwd(cwd: &Path, home: Option<&Path>) -> String {
    if let Some(rel) = home
        .filter(|home| home.is_absolute())
        .and_then(|home| cwd.strip_prefix(home).ok())
    {
        if rel.as_os_str().is_empty() {
            return "~".to_string();
        }
        return format!("~{}{}", std::path::MAIN_SEPARATOR, rel.display());
    }
    cwd.display().to_string()
}

/// `1` on every process herdr starts in a pane — herdr's own marker, which
/// its integrations and its agent skill all require to be exactly `1`.
pub const HERDR_ENV: &str = "HERDR_ENV";

/// The pane's id, set on every process in a herdr pane.
pub const PANE_ID_ENV: &str = "HERDR_PANE_ID";

/// herdr's API socket, set on every process in a herdr pane.
pub const SOCKET_PATH_ENV: &str = "HERDR_SOCKET_PATH";

/// Was this `read` output an image read ([`format_read_image`])? The context
/// replay uses it to reconstruct the follow-up attachment message.
#[must_use]
pub fn is_image_read_output(output: &str) -> bool {
    output.starts_with(READ_IMAGE_HEAD)
}

pub const READ_IMAGE_HEAD: &str = "Read image ";

/// Was this `show_image` output a displayed image ([`format_show_image`])?
#[must_use]
pub fn is_image_shown_output(output: &str) -> bool {
    output.starts_with(SHOWN_IMAGE_HEAD)
}

pub const SHOWN_IMAGE_HEAD: &str = "Shown image ";

/// The model-facing (and cell-displayed) output of `show_image`: one concise
/// fact line (`Shown image (PNG, 512x512, 17 KB)`), without attaching pixels
/// to the model's context.
#[must_use]
pub fn format_show_image(format: &str, width: u32, height: u32, bytes: usize) -> String {
    format!(
        "{SHOWN_IMAGE_HEAD}({format}, {width}x{height}, {size})",
        size = human_size(bytes),
    )
}

/// The model-facing (and cell-displayed) output of an image `read`: one
/// concise fact line — the `READ_IMAGE_HEAD` marker, then the sniffed format,
/// the pixel dimensions, and the humanized byte size
/// (`Read image (PNG, 512x512, 17 KB)`). The path is deliberately absent —
/// the `● Read({path})` header already shows the argument verbatim, and the
/// follow-up `[image] …` user note (`image_attachment_note`) names it for
/// the model along with where the pixels are. See `docs/tools/tools.md`.
#[must_use]
pub fn format_read_image(format: &str, width: u32, height: u32, bytes: usize) -> String {
    format!(
        "{READ_IMAGE_HEAD}({format}, {width}x{height}, {size})",
        size = human_size(bytes),
    )
}

/// [`format_read_image`] for a read that `/settings` **Auto-resize images**
/// shrank before uploading (`docs/ui/images.md`): the **file's own** facts
/// first, then what was actually sent.
///
/// That order is load-bearing twice over. The model needs the original
/// dimensions to map a coordinate it reads off the picture back to the file,
/// and the renderer takes the first `WxH` on the line as the size of the
/// picture it is about to draw from disk
/// (`images::read_image_size`) — which is the original, since the
/// downscale never touched the file.
#[must_use]
pub fn format_read_image_resized(
    format: &str,
    width: u32,
    height: u32,
    bytes: usize,
    sent: (u32, u32),
    sent_bytes: usize,
) -> String {
    format!(
        "{READ_IMAGE_HEAD}({format}, {width}x{height}, {size}; sent resized to {sw}x{sh}, {ssize})",
        size = human_size(bytes),
        sw = sent.0,
        sh = sent.1,
        ssize = human_size(sent_bytes),
    )
}

/// `512 B` / `240 KB` / `2.5 MB` — the size clause of [`format_read_image`].
pub fn human_size(bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = 1024 * 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

/// The `User-Agent` an outbound request speaks: `zeroth/{version}`.
///
/// Shared by the update check's two requests (`update::fetch_installer` and
/// the release-metadata read), which is why it lives here rather than beside
/// either of them.
#[must_use]
pub fn user_agent(version: &str) -> String {
    format!("zeroth/{version}")
}

/// The `(name, path)` of a recorded [`tool_header_text`] one-liner **when it
/// is a file tool's** (`Read`/`Write`/`Edit`) — what the Ctrl+O agent cell
/// re-shows with the path by the session's rule. `None` for every other
/// tool's header, which the cell renders as recorded: a `Bash(…)` command or
/// an MCP `server - tool (MCP)` name carries parentheses of its own, and only
/// the three file names are known to have none, which is what makes the
/// first `(` theirs.
pub fn file_tool_header(header: &str) -> Option<(&str, &str)> {
    let open = header.find('(')?;
    let name = &header[..open];
    if !is_file_tool(name) {
        return None;
    }
    let args = header[open + 1..].strip_suffix(')')?;
    Some((name, args))
}
