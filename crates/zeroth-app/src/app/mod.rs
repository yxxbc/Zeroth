//! The app's conversation state plus the I/O-free update rules that move it
//! forward.
//!
//! Keeping this layer free of side effects is what makes it directly unit
//! testable: `main.rs` owns the event loop, pushes keys in, acts on the
//! [`Action`]s that come back, and feeds streamed text through
//! [`App::push_chunk`].
//!
//! Each concern lives in its own module (the map is in
//! `docs/architecture/module-layout.md`); `docs/design.md` places the layer in
//! the loop. [`App`] itself is declared here so every child module — and the
//! test tree — can reach its private fields.

use std::collections::{HashSet, VecDeque};
use std::ops::Range;
use std::time::Duration;

use zeroth_model::input::{KeyCode, KeyEvent, KeyModifiers};
use zeroth_text::file_search::{FileMatch, at_token};
use zeroth_text::textarea::TextArea;

use zeroth_context::agents::AgentRun;
use zeroth_kernel::ask::AskRequest;
use zeroth_kernel::permission::{
    PermissionDecision, PermissionKind, PermissionMode, PermissionRequest,
};
use zeroth_kernel::session::SessionSummary;
use zeroth_kernel::stream::{AgentCallDone, AgentSpec, StreamEvent, ToolCallSummary};
use zeroth_model::catalog::{ModelEntry, ReasoningSupport, ServiceTier, SpeedState, ThinkingMode};
use zeroth_model::types::AgentStatus;

use std::path::PathBuf;

// State containers: one struct per slice of `App`'s fields.
mod composer_state;
mod context_state;
mod conversation_state;
mod host_state;
mod input_state;
mod interactions;
mod menus;
mod overlays;
mod pager_state;
mod panels_state;
mod roster_state;
mod turn_state;
mod view_state;

// Input handling and editing.
mod commands;
mod composer;
mod drafts;
mod file_picker;
mod input_history;
mod keys;
mod queue;

// The turn machinery: streams, tools, agents, and their live displays.
mod agent;
mod ask;
mod background;
mod compact;
mod context_usage;
mod permission;
mod reasoning;
mod spinner;
mod status;
mod tasks;
mod tool_group;
mod tools;
mod turn;

// Sessions, providers, and configuration surfaces.
mod config_review;
mod hooks_menu;
mod login;
mod model_picker;
mod resume;
mod secrets;
mod sessions;
mod settings;
mod skill_picker;
mod skills_menu;

// Presentation: chrome, themes, and standalone screens.
mod action;
mod backtrack;
mod diff;
mod donate;
mod export;
mod look;
mod theme;
mod tips;
mod views;

pub mod looping;
pub mod pressure;

pub use looping::{
    AUTONOMOUS_LOOP_PROMPT, GoalCommand, GoalState, LoopCommand, LoopMode, LoopState,
    MAX_GOAL_ROUNDS, MAX_LOOP_ROUNDS, ScheduleStatus, WAKEUP_MIN_SECS, parse_goal_command,
    parse_loop_command,
};

// Shared vocabulary: the model-side types the loop and the renderer both
// name.
pub use zeroth_model::status::{OfflineInfo, RetryInfo, TokenArrow, TurnStatus, TurnSummary};
pub use zeroth_model::tasks::TaskCallRecord;
pub use zeroth_model::types::BackgroundNotice;
pub use zeroth_model::types::Compaction;
pub use zeroth_model::types::Reasoning;
pub use zeroth_model::types::file_tool_header;
pub use zeroth_model::types::snap_reasoning_tokens;
pub use zeroth_model::types::tool_header_text;
pub use zeroth_model::types::{
    AgentGroup, AgentGroupEntry, AgentGroupLive, AgentNotice, AgentStop, IMAGE_INPUT_TOKENS,
    count_tokens,
};
pub use zeroth_model::types::{
    DebugPage, EntryJump, HistoryItem, HookNote, Message, Role, SessionInfo, Toast, ToastKind, View,
};
pub use zeroth_model::types::{
    STATUS_VERBS, StatusVerb, VERB_ROTATION, Withdrawn, format_elapsed, format_timeout,
};
pub use zeroth_model::types::{append_thinking, cap_reasoning_text};
pub use zeroth_model::types::{estimate_messages_tokens, message_tokens};

// Dispatched work and the prompt surfaces that produce it.
pub use self::action::Action;
pub use self::ask::{AskAnswerState, AskInput, AskPrompt, AskRow, ask_row_number, ask_rows};
pub use self::commands::{
    BUG_BUSY_NOTICE, BUG_PROMPT, BUG_REPORT_PLACEHOLDER, BUG_USAGE_NOTICE, CD_BUSY_NOTICE,
    CD_USAGE_NOTICE, COMMANDS, COMPACT_BUSY_NOTICE, COMPACT_EMPTY_NOTICE, COPY_EMPTY_NOTICE,
    COPY_OK_NOTICE, CommandEffect, CommandMenu, CommandTab, INIT_BUSY_NOTICE, INIT_PROMPT,
    PaletteItem, RESUME_BUSY_NOTICE, SlashCommand, bug_prompt, command_query, matching_commands,
};
pub use self::composer::{SHELL_EMPTY_NOTICE, shell_query};
pub use self::drafts::{ArgField, ArgsScanner, ToolDraft, ToolDrafts, previewed_display};
pub use self::input_history::{HistorySearch, InputHistory, SearchState};
pub use self::keys::edits_composer;
pub use self::permission::PermissionPrompt;
pub use self::queue::QueuedTurn;

// A turn in flight: streams, tools, agents, and their live indicators.
pub use self::agent::AGENT_STOPPED_OUTPUT;
pub use self::background::{BackgroundShell, BackgroundView, BgCompletion, Held};
pub use self::compact::COMPACT_VERB;
pub use self::context_usage::{ContextUsagePage, ContextUsageRow};
pub use self::spinner::{Spinner, SpinnerPicker, SpinnerRow};
pub use self::status::ThinkingState;
pub use self::tool_group::{
    EditLines, GROUP_HINT_HOLD, GroupCounts, GroupHintItem, GroupKind, ToolPlacement, edit_lines,
    group_counts, group_kind, group_run, is_group_member, leading_group_calls, pending_edit_lines,
};
pub use self::tools::{
    ERROR_TOOL_OUTPUT, INTERRUPT_TOOL_OUTPUT, LIVE_ACTIVE_SPAN, LiveTail, PathDisplay, ToolCall,
    ToolStatus, apply_tool_screen,
};
pub use self::turn::{
    CONNECTION_LOST_NOTICE, INTERRUPT_NOTICE, InterruptedTurn, SHELL_VERB, StreamError,
};

// Screen-sized pickers and menus.
pub use self::backtrack::{Backtrack, CHECKPOINT_RESTORED_NOTICE, CHECKPOINT_REWOUND_NOTICE};
// Crate-internal: `agents::AgentRun` snaps reasoning tokens over its own
// transcript the same way (`docs/agents/agent-view-streaming.md`).
pub use self::config_review::{
    ConfigReview, ItemChange, ReviewAnswer, ReviewChoice, ReviewItem, ReviewKey, ReviewKind,
    ReviewPage, ReviewSection,
};
pub use self::diff::{DiffFilter, DiffFocus, DiffReview};
pub use self::donate::{
    DONATION_ADDRESSES, DonatePicker, DonationAddress, SUPPORT_LINKS, SupportLink,
};
pub use self::export::{EXPORT_EMPTY_NOTICE, ExportPicker, ExportTarget, export_file_name};
pub use self::file_picker::FileSearch;
pub use self::hooks_menu::{HooksLevel, HooksMenu};
pub use self::login::{
    ConnectionChoice, KeyOnboarding, KeyStep, LocalChoice, LoginMethod, ProviderChoice, ServerPage,
    ServerSave, ServerTest, TokenAsk,
};
pub use self::look::{Look, LookFile, SpinnerFile};
pub use self::menus::Menus;
pub use self::model_picker::{ModelFetchError, ModelListRow, ModelLoad, ModelPicker};
pub use self::overlays::Overlays;
pub use self::resume::{ResumeControl, ResumeFilter, ResumeListRow, ResumePicker, ResumeSort};
pub use self::secrets::{SecretField, SecretForm, SecretsPage};
pub use self::settings::{SettingRow, SettingsPicker};
pub use self::skill_picker::SkillPicker;
pub use self::skills_menu::{SkillMenuRow, SkillsMenu};
pub use self::theme::{Theme, ThemePicker, ThemeRow, parse_theme_file, theme_file_json};
pub use self::tips::ShownTip;

// The per-area state bundles.
pub use self::composer_state::ComposerState;
pub use self::context_state::ContextState;
pub use self::conversation_state::ConversationState;
pub use self::host_state::HostState;
pub use self::input_state::InputState;
pub use self::interactions::Interactions;
pub use self::pager_state::PagerState;
pub use self::panels_state::PanelsState;
pub use self::roster_state::RosterState;
pub use self::turn_state::TurnState;
pub use self::view_state::ViewState;
/// The whole mutable model of a session: what the user is writing, the reply
/// in flight, the tool currently on screen, and the completed transcript.
///
/// Finished entries leave the live region for the terminal's scrollback, but
/// they are still kept in [`history`] so a resize — or a trip back from the
/// tool-output page — can repaint them.
///
/// [`history`]: App::conversation
#[derive(Debug, Default)]
pub struct App {
    /// The recorded transcript and the counter that marks it changed.
    pub conversation: ConversationState,
    /// The input buffer and where its caret sits.
    pub editor: InputState,
    /// Non-text composer state: history, queue, checkpointing.
    pub composer: ComposerState,
    /// Which page or overlay is currently on screen.
    pub nav: ViewState,
    /// The running turn and the cells it is drawing.
    pub turn: TurnState,
    /// Context-window gauge plus the tool schemas counted into it.
    pub context: ContextState,
    /// Open permission/ask prompts and the queues behind them.
    pub interactions: Interactions,
    /// Background shells, the diff view, and loop/goal automation.
    pub panels: PanelsState,
    /// Scroll and follow offsets for the two pagers.
    pub pager: PagerState,
    /// Subagent roster, its archived runs, and notices still held back.
    pub roster: RosterState,
    /// Session facts and clocks supplied by the host process.
    pub host: HostState,
    /// Menus that temporarily take over the composer (`docs/ui/menus.md`).
    pub menus: Menus,
    /// The remaining full-screen surfaces: pickers, onboarding, agent view.
    pub overlays: Overlays,

    /// True while the composer is in `!` shell mode. The bang itself is
    /// swallowed (kept here, not in the text) so the box can draw `! pwd`
    /// instead of `❯ !pwd`; Backspace/Esc on an empty line, or submitting,
    /// leaves the mode. A red `Shell mode` note sits in the footer meanwhile
    /// (`docs/input/shell-command.md`).
    pub shell_mode: bool,
    /// Messages already handed to the turn that is running — Enter's mid-turn
    /// steering (`docs/input/queue.md`). They are displayed like the queue
    /// until the next round boundary delivers them through
    /// [`StreamEvent::Steered`] ([`deliver_steered`]); if the turn finishes
    /// first, [`reclaim_steered`] returns them as the next submission. Mirrors
    /// the boundary-side [`SteerQueue`](zeroth_state::steer::SteerQueue), and
    /// is only ever populated during a turn.
    ///
    /// [`deliver_steered`]: App::deliver_steered
    /// [`reclaim_steered`]: App::reclaim_steered
    /// [`StreamEvent::Steered`]: zeroth_kernel::stream::StreamEvent::Steered
    pub steered: VecDeque<String>,
    /// Did a steered message reach this turn? [`begin_stream`](App::begin_stream)
    /// clears it. The Esc undo reads the history tail to decide whether the
    /// turn is still an untouched submission; a delivered steer leaves a user
    /// message at that tail after replies and tool cells were committed, so
    /// this flag vetoes the undo and prevents pulling already-read input back
    /// into the composer.
    steered_this_turn: bool,
    /// Whether the `?` shortcut sheet below the input is open. `?` on an empty
    /// composer opens it; any other key closes it (`docs/ui/shortcuts.md`).
    pub shortcuts_open: bool,
    /// While a thinking phase is open, the streamed chain-of-thought it is
    /// collecting. The strip previews the tail; [`finish_reasoning`] folds it
    /// into a committed `Thought for …` cell. `None` outside a phase, and
    /// never `Some` with the display disabled (`ZEROTH_SHOW_THINKING=0`)
    /// (`docs/ui/thinking-stream.md`).
    ///
    /// [`finish_reasoning`]: App::finish_reasoning
    reasoning: Option<String>,
    /// Estimated tokens in the open thought, summed per chunk ahead of the
    /// display buffer's byte cap; the committed cell copies it.
    reasoning_tokens: usize,
    /// History indices of this round's settled thought cells, so the round's
    /// usage frame can snap their token counts to the real ones. Every
    /// [`apply_usage`](App::apply_usage) and every turn start clears it.
    round_reasoning: Vec<usize>,
    /// History length when the reply attempt now streaming first produced
    /// output. A [`StreamEvent::Retrying`] rewinds to this mark
    /// ([`withdraw_attempt`], `docs/providers/offline.md`); any other event
    /// closes the mark, which keeps it inside the current round.
    ///
    /// [`StreamEvent::Retrying`]: zeroth_kernel::stream::StreamEvent::Retrying
    attempt_floor: Option<usize>,
    /// Was the running `/compact` started automatically rather than typed?
    /// Copied onto the marker so its cell can append `· auto`; only meaningful
    /// while [`compact_buffer`](Self::compact_buffer) exists.
    compact_auto: bool,
    /// Context gauge reading when the current compaction opened — the
    /// marker's `before` value.
    compact_before: u64,
    /// Per-text estimates cached from the last full-context count, so a usage
    /// report only has to measure new text.
    context_memo: zeroth_model::context_usage::CountMemo,
    /// True once an auto-compaction has been attempted this user turn — set
    /// however that turn ended (success, interrupt, failure), cleared at the
    /// next real turn start. This is what stops a compaction that cannot
    /// shrink anything from retrying in a loop, and what keeps Esc from
    /// immediately restarting one (`docs/architecture/compact.md`).
    auto_compact_blocked: bool,
    /// How many rows the live stream preview occupies, injected by the
    /// boundary before each draw (like [`set_status_times`]): one for an
    /// ordinary reply, more while a table is forming, so
    /// `ui::preview_rows` reserves the space `ui::StreamRender::preview`
    /// will fill (`docs/ui/table-streaming.md`).
    ///
    /// [`set_status_times`]: App::set_status_times
    stream_preview_rows: u16,
    /// Tails of the running calls' output, keyed by routing id
    /// ([`ToolCall::call_id`]; the empty key means the queue head never
    /// announced one). Each value is the slice the next
    /// [`push_tool_screen`](App::push_tool_screen) overwrites, plus the time
    /// it last changed so the window can follow moving rows
    /// (`docs/tools/interactive-shell.md`, `docs/ui/tool-streaming.md`). An
    /// entry vanishes when its call starts or finishes.
    tool_live: std::collections::HashMap<String, LiveTail>,
    /// Incremented on every mutation of the running call's output or header,
    /// so a same-length redraw still invalidates the transcript cache.
    tool_revision: u64,
    /// Start index in [`history`](App::conversation) of the collapsed tool
    /// group currently open — the reads and searches recorded since, withheld
    /// from scrollback while the strip shows them as one cell, until a
    /// non-member arrives and the boundary commits the group as one line
    /// (`docs/ui/tool-groups.md`). `None` when no group is open, always so
    /// under **Verbose output**.
    tool_group: Option<usize>,
    /// Which call the open group's `⎿` hint row is showing, and the clock
    /// stamp it changed at; the boundary advances it so each call takes a
    /// turn (`docs/ui/tool-groups.md`).
    group_hint: tool_group::GroupHint,
    /// Counter that stamps the next announced parallel batch
    /// ([`ToolCall::batch`]), so calls from different rounds are never merged
    /// into one MCP cell (`docs/tools/mcp.md`).
    next_batch: u64,
    /// The most recent tool round announced by the backend
    /// ([`StreamEvent::RoundCalls`] → [`open_round`](App::open_round)): its
    /// batch id and calls in model order, used to stamp records with the
    /// provider's ids (`docs/providers/prompt-caching.md`). Cleared on
    /// [`begin_stream`](App::begin_stream).
    round: Option<tools::OpenRound>,
    /// The model's task checklist, kept in sync with history on rewinds and
    /// drawn under the status line during a turn
    /// (`docs/tools/task-tools.md`).
    tasks: zeroth_state::tasks::TaskStore,
    /// Whether the screen-owning viewport is active (`--fullscreen`,
    /// `docs/ui/full-screen.md`). Set once at bootstrap; the pure key routing
    /// only consults it to claim PgUp/PgDn/Ctrl+Home/Ctrl+End for transcript
    /// scrolling.
    fullscreen: bool,
    /// A pending ←/→ step on the showing Ctrl+D page, to be resolved against
    /// the built page at draw time ([`resolve_debug_jump`]). Tab and closing
    /// the page discard it, so a step cannot land on a different page.
    ///
    /// [`resolve_debug_jump`]: App::resolve_debug_jump
    pub debug_jump: Option<EntryJump>,
    /// Rendered task context the auto-mode classifier will read, injected
    /// per draw from the backend log (`ReplySource::classifier_context`).
    /// `None` when there is no log or nothing recorded yet
    /// (`docs/state/permissions.md`).
    pub(crate) classifier_context: Option<String>,
    /// The classifier's fixed rubric (`prompts/classifier.md`), injected from
    /// `ReplySource::classifier_system_prompt` so the Ctrl+D classifier page
    /// can show it above the task context. `None` for a backend without a
    /// classifier.
    pub(crate) classifier_system_prompt: Option<String>,
    /// The backend's system prompt, injected at the boundary so the Ctrl+D
    /// view can display the complete context window. `None` for the dummy.
    pub system_prompt: Option<String>,
    /// System prompt sent to a launched subagent (the main prompt plus the
    /// subagent note), injected from `ReplySource::agent_system_prompt`; the
    /// agent session view's Ctrl+D uses it (`docs/agents/agent-tool.md`).
    pub agent_system_prompt: Option<String>,
    /// The `<system-reminder>` a launched subagent starts with — its skills
    /// roster, wrapped exactly as the launch sent it, injected from
    /// `ReplySource::agent_system_reminder`. The agent session view puts it
    /// at the head of the derived context, matching what the agent read
    /// (`docs/agents/subagents.md`).
    pub agent_system_reminder: Option<String>,
    /// The model pinned by the viewed subagent's type (`model:` in its
    /// definition), or `None` to inherit the session's; shown in that
    /// session view's footer (`docs/agents/subagents.md`).
    agent_model: Option<String>,
    /// The project's AGENTS.md material, rendered as the reminder's
    /// instructions section and injected at the boundary from
    /// `project_doc::load_user_instructions` (loaded at startup and again at
    /// each turn start). Used by the context derivation, the Ctrl+D view, and
    /// the offline token estimate (`docs/state/project-doc.md`).
    pub user_instructions: Option<String>,
    /// Agent memory from the project and user files, rendered as the
    /// reminder's memory section and injected from
    /// `tui::config::load_memory` at startup and every turn start. It follows
    /// the instructions and precedes the listings; memory records what the
    /// agent learned rather than how to work
    /// (`docs/state/agent-memory.md`).
    pub memory: Option<String>,
    /// The reminder's listing sections — skills this session can use and
    /// subagent types the `agent` tool may launch — injected from
    /// `subagents::listing_sections` and wrapped with the instructions in the
    /// Ctrl+D view and the token estimate. `None` when both sections are
    /// empty.
    pub listings: Option<String>,
    /// The slash-command palette, open while the input is a bare command
    /// token and `None` otherwise. Esc dismisses it for that token
    /// (`App::refresh_command_menu`).
    pub command_menu: Option<CommandMenu>,
    /// Enabled skills the composer may `$`-mention, injected by the boundary
    /// so the picker, the listing, and the `skill` tool stay in agreement.
    skills: Vec<zeroth_kernel::skills::SkillMetadata>,
    /// The chosen spinner style (`docs/ui/spinner.md`).
    spinner: Spinner,
    /// The chosen colour theme, mirrored into the ambient palette
    /// (`docs/ui/theme.md`).
    theme: Theme,
    /// Every usage frame since the process started, from the main session and
    /// all subagents — the `/context` page's **Since launch** row.
    usage_since_launch: zeroth_model::context_usage::UsageLedger,
    /// The open `/secrets` page, `None` when closed; values are always masked
    /// (`docs/state/secrets.md`).
    pub secrets_page: Option<SecretsPage>,
    /// Secret names and context (never values) as supplied by the boundary at
    /// startup and after each change (`docs/state/secrets.md`).
    secret_metas: Vec<zeroth_model::secrets::SecretMeta>,
    /// The boundary's redactor for stored secret values; it can only replace
    /// a value with its placeholder, so the pure core still holds none
    /// (`docs/state/secrets.md`).
    secret_redactor: zeroth_model::secrets::SecretRedactor,
    /// Names of secrets masked in outgoing sends since the boundary last
    /// checked; the toast reads them (`App::take_masked_secrets`).
    masked_secrets: Vec<String>,
    /// Session-wide switches shown by `/settings` and read by the boundary
    /// before streaming, offering tools, snapshotting, or auto-compacting
    /// (`docs/state/settings.md`).
    settings: crate::settings::SessionSettings,
    /// [`STATUS_VERBS`] index the next turn opens on: one past the last verb
    /// shown, so consecutive summaries never repeat a verb. Advanced by
    /// [`begin_stream`] and by rotations in [`set_status_times`]; fixed-verb
    /// turns leave it alone.
    ///
    /// [`begin_stream`]: App::begin_stream
    /// [`set_status_times`]: App::set_status_times
    verb_cursor: usize,
    /// Position of the tip walk (`crate::tips::TIPS` index), or `None` before
    /// the boundary seeds it from `tips.json` — the unit-test default, which
    /// shows no tip. Advanced when a turn draws a tip and persisted by the
    /// boundary (`docs/ui/tips.md`).
    tip_cursor: Option<usize>,
    /// Billed tokens summed from the provider's per-round usage frames for
    /// this turn; the live tally snaps to this and the summary records it.
    /// Reset by [`begin_stream`](App::begin_stream) and
    /// [`begin_shell`](App::begin_shell)
    /// (`docs/providers/prompt-caching.md`).
    turn_usage_tokens: usize,
    /// Cached-read portion of [`turn_usage_tokens`](Self::turn_usage_tokens).
    turn_usage_cached: usize,
    /// Cache-write portion of [`turn_usage_tokens`](Self::turn_usage_tokens).
    turn_usage_cache_write: usize,
    /// Is the active backend the offline demo? The startup banner picks its
    /// hint from this. Injected at the boundary (`docs/ui/header.md`).
    pub offline_demo: bool,
    /// How file-tool paths are rendered — cwd-relative, `~`-relative, or
    /// absolute ([`PathDisplay`]), injected once at the boundary. The
    /// verbatim default is what unit tests and unreadable-cwd sessions use
    /// (`docs/tools/tools.md`).
    path_display: PathDisplay,
    /// The model's reasoning capability and the chosen mode, `None` when it
    /// has none (or the dummy backend). Injected at the boundary, cycled by
    /// Ctrl+T, shown in the footer (`docs/providers/reasoning.md`).
    pub thinking: Option<ThinkingState>,
    /// The model's speed tiers and the selected one, `None` when it offers
    /// none. Injected at the boundary, toggled by palette commands
    /// (`/fast`, `/ultrafast`, …), shown in the footer
    /// (`docs/providers/fast-mode.md`).
    pub speed: Option<SpeedState>,
    /// Text behind each large-paste placeholder in the composer, as
    /// `(placeholder, text)` in insertion order. A paste above
    /// [`zeroth_text::paste::LARGE_PASTE_CHAR_THRESHOLD`] shows a compact
    /// placeholder and parks the text here; `take_input` splices it back on
    /// send. Cleared when the composer empties, though not by `/clear`
    /// (`docs/input/paste.md`).
    pub pasted: Vec<(String, String)>,
    /// Images pasted into the composer as `(placeholder, path)` in insertion
    /// order. The `[Image #N]` placeholder stays in the sent text; the path
    /// travels separately via [`take_submission_images`]. `take_input` clears
    /// them, so the idle submit path stages them into `submission_images`
    /// first (`docs/input/image-paste.md`).
    ///
    /// [`take_submission_images`]: App::take_submission_images
    pub images: Vec<(String, PathBuf)>,
    /// Image pairs staged for the turn just submitted, so the loop can drain
    /// them while the names let recording match paths to placeholders
    /// (`docs/input/image-paste.md`).
    submission_images: Vec<(String, PathBuf)>,
    /// The problem last filed with `/bug`, so a blocked or interrupted bug
    /// turn recalls `/bug <problem>` instead of the whole prompt
    /// (`docs/state/bug.md`).
    last_bug_report: Option<String>,
    /// Temp-PNG paths of attachments dropped without being sent (placeholder
    /// delete, Ctrl+C, `/clear`); the boundary drains and removes them.
    /// Submitted images are not listed — their files outlive the send
    /// (`docs/input/image-paste.md`).
    discarded_images: Vec<PathBuf>,
    /// The live status-line toast, if any. A toast is UI, never history, and
    /// expires on the boundary's clock (`docs/ui/toast.md`).
    toast: Option<Toast>,
    /// The lowest [`history`](App::conversation) index the interrupt undo may
    /// pop. Normally 0, since a prior turn's tail already stops the pop; a
    /// `/resume` of a mid-turn rollout or a backtrack can leave an older user
    /// message at the tail, and this floor keeps it out of the composer.
    undo_floor: usize,
    /// Running background shells, oldest first. Supplies the footer's shell
    /// count, the summary's `shells still running` suffix, and the manager
    /// band (`docs/tools/background.md`).
    background: Vec<BackgroundShell>,
    /// Whether the footer's shell indicator has focus, waiting for Enter to
    /// open the manager band. ↓ from an idle composer sets it; any other key
    /// clears it (`docs/tools/background.md`).
    background_focus: bool,
    /// How long the current command (a model `bash` call or a `!` run) has
    /// been executing, injected each frame by the boundary. `None` when idle.
    /// Drives the running cell's `(Ns)` and gates the delayed Ctrl+B hint
    /// (`docs/tools/background.md`, `docs/ui/tool-streaming.md`).
    command_elapsed: Option<Duration>,
    /// Loop time injected before every draw; used only as an animation phase
    /// for the blinking running bullets (`docs/ui/tool-pulse.md`).
    pulse: Duration,
    /// Hook notes from an agent not yet in the roster, oldest first — a
    /// `SubagentStart` note can arrive before the lead's
    /// [`StreamEvent::AgentBatch`]. Each waits for that announcement, at most
    /// `EARLY_AGENT_NOTES_MAX` deep (`docs/tools/hooks.md`).
    early_agent_notes: VecDeque<(String, StreamEvent)>,
    /// Which tab the full-screen bar highlights (`None` = composer).
    session_bar: Option<sessions::TabFocus>,
    /// Per-workspace draft buffers, keyed by workspace identity.
    workspace_drafts: std::collections::HashMap<Option<String>, sessions::WorkspaceDraft>,
    /// ↓ roster position: `Some(0)` for the `● main` row, `Some(i+1)` for the
    /// i-th visible entry. The footer swaps to selection hints while set
    /// (`docs/agents/agent-tool.md`).
    agent_selection: Option<usize>,
}

impl App {
    /// Build an empty, idle app.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Is a reply being streamed right now?
    #[must_use]
    pub const fn is_streaming(&self) -> bool {
        self.turn.streaming.is_some()
    }

    /// Is an inline modal — a tool-permission prompt or an `AskUserQuestion`
    /// call — currently holding the screen? The two never coexist; whichever
    /// arrives second queues behind the first.
    ///
    /// Three callers must answer this identically, which is why it lives in
    /// one place: key routing ([`on_key`]) lets a modal go first, the region
    /// painter (`crate::ui::region_is_modal`) draws and re-pins it, and
    /// [`overlay_esc_backtracks`] declines to rewind while a thread is parked
    /// on the user. A separately written copy is how those three drift apart.
    ///
    /// [`on_key`]: Self::on_key
    /// [`overlay_esc_backtracks`]: Self::overlay_esc_backtracks
    #[must_use]
    pub const fn modal_open(&self) -> bool {
        self.interactions.permission.is_some() || self.interactions.ask.is_some()
    }

    /// The transcript's mutation counter. Appends leave it alone; clears,
    /// replacements, truncations and pops bump it. Pinning a cached rendered
    /// prefix needs exactly `(generation, history.len())`.
    #[must_use]
    pub const fn history_generation(&self) -> u64 {
        self.conversation.history_generation
    }

    /// Switch the app into (or out of) screen-owning viewport mode. Set once
    /// by the boundary at startup, much like
    /// [`set_path_display`](Self::set_path_display).
    ///
    /// In this mode PgUp/PgDn/Ctrl+Home/Ctrl+End scroll the transcript rather
    /// than the composer, and ↓ on an empty input may step onto the session
    /// bar (`docs/ui/full-screen.md`, `docs/ui/workspace.md`). The inline
    /// viewport does neither.
    pub const fn set_fullscreen(&mut self, on: bool) {
        self.fullscreen = on;
    }

    /// Is the screen-owning viewport active? Read by the frame composition for
    /// the session bar; the inline path ignores it.
    #[must_use]
    pub const fn fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Force the next transcript rebuild even though history itself did not
    /// change — for when only the *rendering* rules changed.
    ///
    /// The Ctrl+O transcript caches a prefix keyed on
    /// `(generation, width, cwd)`, which works while history only grows. A
    /// `/settings` toggle such as **Show images** changes what existing rows
    /// become without touching their contents; the inline view rebuilds and
    /// loses the pictures while the warm cache would happily keep the rows
    /// that still reserve space for them (`docs/ui/images.md`).
    pub const fn invalidate_rendered_history(&mut self) {
        self.conversation.history_generation += 1;
    }

    /// Install the wall-clock function used to stamp history items. The
    /// boundary calls this once; the resulting timestamps are visible only in
    /// the Ctrl+O transcript.
    pub fn set_clock(&mut self, clock: fn() -> String) {
        self.host.clock = Some(clock);
    }

    /// Preload earlier sessions' input history so ↑/↓ recall and Ctrl+R reach
    /// beyond this process (`docs/input/history-persistence.md`).
    pub fn seed_input_history(&mut self, entries: Vec<String>) {
        self.composer.input_history.seed(entries);
    }

    /// Hand the boundary the inputs recorded since the last call so they can
    /// be appended to the on-disk history (`docs/input/history-persistence.md`).
    pub fn take_unpersisted_inputs(&mut self) -> Vec<String> {
        self.composer.input_history.take_unpersisted()
    }

    /// The working directory named in the footer: the anchor for a permission
    /// rule's "don't ask again … in {dir}" clause, since allowlists are scoped
    /// per project (`docs/state/permissions.md`, `docs/tools/mcp.md`). Stays
    /// `None` until the boundary injects session info.
    #[must_use]
    pub fn project_dir(&self) -> Option<&str> {
        self.host.session.as_ref().map(|info| info.cwd.as_str())
    }

    /// Inject the footer's model name and working directory. A change of model
    /// also invalidates what earlier usage reports taught about the tokenizer
    /// (`docs/architecture/token-estimate.md`).
    pub fn set_session_info(&mut self, model: impl Into<String>, cwd: impl Into<String>) {
        let model = model.into();
        let previous = self.host.session.as_ref();
        if previous.is_some_and(|session| session.model != model) {
            self.context.context_meter.model_changed();
        }
        let carried = previous
            .map(|session| {
                (
                    session.provider.clone(),
                    session.git_branch.clone(),
                    session.git_dirty,
                )
            })
            .unwrap_or_default();
        let (provider, git_branch, git_dirty) = carried;
        self.host.session = Some(SessionInfo {
            cwd: cwd.into(),
            git_branch,
            git_dirty,
            model,
            provider,
        });
    }

    /// 刷新状态栏里的 Git 分支与脏标记。
    pub fn set_git_status(&mut self, branch: Option<String>, dirty: bool) {
        if let Some(session) = self.host.session.as_mut() {
            session.git_dirty = dirty;
            session.git_branch = branch;
        }
    }

    /// Record which provider the footer's `[provider]` bracket should name.
    /// The boundary knows the id; the pure core just displays it. Does nothing
    /// before session info exists.
    pub fn set_session_provider(&mut self, provider: impl Into<String>) {
        if let Some(session) = self.host.session.as_mut() {
            session.provider = provider.into();
        }
    }

    /// Point the footer at a new working directory — `/cd`'s display-only
    /// half (`docs/state/change-directory.md`). The boundary has already
    /// resolved and checked the path and made it `~`-relative; this side never
    /// touches the filesystem. Project-scoped facts (permissions, checkpoints,
    /// the rollout) stay tied to the launch directory, so only the footer path
    /// moves. Does nothing before session info exists.
    pub fn set_working_dir(&mut self, cwd: impl Into<String>) {
        if let Some(session) = self.host.session.as_mut() {
            session.cwd = cwd.into();
        }
    }

    /// Record whether the offline demo backend is active — the single bit the
    /// startup banner hints from (`docs/ui/header.md`).
    pub fn set_offline_demo(&mut self, offline: bool) {
        self.offline_demo = offline;
    }

    /// Is the offline demo backend the active one (no provider resolved)?
    #[must_use]
    pub fn offline_demo(&self) -> bool {
        self.offline_demo
    }

    /// Install the active model's reasoning support and selected mode. Called
    /// by a `/model` switch, at startup, or from the boundary's capability
    /// probe. `None` means the model has no reasoning, which both blanks the
    /// footer's mode and makes Ctrl+T explain rather than cycle
    /// (`docs/providers/reasoning.md`).
    pub fn set_thinking(&mut self, thinking: Option<(ReasoningSupport, ThinkingMode)>) {
        self.set_thinking_selection(thinking.map(|(support, mode)| (support, Some(mode))));
    }

    /// Store the offered reasoning modes and an optional explicit choice. A
    /// choice the support no longer allows is dropped, not replaced.
    pub fn set_thinking_selection(
        &mut self,
        thinking: Option<(ReasoningSupport, Option<ThinkingMode>)>,
    ) {
        self.thinking = thinking.map(|(support, requested)| ThinkingState {
            mode: requested.filter(|&mode| support.supports(mode)),
            support,
        });
    }

    /// Install the active model's speed tiers and selection, from a `/model`
    /// switch, the startup seed, or the boundary's capability probe. `None`
    /// for a model with no tiers removes both the footer's tier word and the
    /// palette rows (`docs/providers/fast-mode.md`).
    pub fn set_speed(&mut self, speed: Option<SpeedState>) {
        self.speed = speed;
    }

    /// Ctrl+T: step to the next reasoning mode and tell the loop about it via
    /// [`Action::SetThinking`]. A model without reasoning gets an explanatory
    /// toast instead.
    fn cycle_thinking(&mut self) -> Action {
        let Some(state) = self.thinking.as_mut() else {
            let model = self
                .host
                .session
                .as_ref()
                .map_or("This model", |s| s.model.as_str());
            return Action::Toast(zeroth_state::i18n::app::thinking_controls_unverified(model));
        };
        let next = state.mode.map_or_else(
            || state.support.default_mode(),
            |mode| state.support.next_mode(mode),
        );
        state.mode = Some(next);
        Action::SetThinking(next)
    }

    /// A tier's palette row (`/fast`, `/ultrafast`, …) selected: flip that
    /// tier in the model's speed state and hand the loop the result via
    /// [`Action::SetSpeed`]. The row only exists while [`App::speed`] names
    /// the tier, and nothing clears the state between building the row and
    /// dispatching it, so a vanished state means this is a no-op — never a
    /// toast about a row that was just on screen
    /// (`docs/providers/fast-mode.md`).
    fn toggle_speed_tier(&mut self, tier: &ServiceTier) -> Action {
        self.speed.as_mut().map_or(Action::None, |state| {
            Action::SetSpeed(state.toggle(&tier.id))
        })
    }

    /// Show a transient toast above the input box, replacing any existing one.
    /// The toast disappears on a timer owned by the boundary; this records
    /// only the content. A toast is UI, so it never enters
    /// [`history`](Self::conversation) (`docs/ui/toast.md`).
    pub fn show_toast(&mut self, text: impl Into<String>, kind: ToastKind) {
        self.toast = Some(Toast {
            kind,
            text: text.into(),
        });
    }

    /// Remove the live toast (boundary expiry, or `/clear`).
    pub fn clear_toast(&mut self) {
        self.toast = None;
    }

    /// The toast currently on screen, if any; the renderer reads it.
    #[must_use]
    pub const fn toast(&self) -> Option<&Toast> {
        self.toast.as_ref()
    }

    /// Current time from the injected clock, or an empty string when none was
    /// installed (the unit-test default, which keeps recorded-item equality
    /// stable).
    fn now_stamp(&self) -> String {
        self.host.clock.map_or_else(String::new, |clock| clock())
    }

    /// Append one message of `role` to history, stamped by the injected clock.
    /// Every recording path funnels through here so all messages share one
    /// shape.
    fn record_message(&mut self, role: Role, text: impl Into<String>) {
        self.record_message_with_images(role, text, Vec::new());
    }

    /// [`record_message`](Self::record_message) plus Ctrl+V attachments, so a
    /// later turn can re-send the images the user included with the prompt
    /// (`docs/architecture/context.md`).
    fn record_message_with_images(
        &mut self,
        role: Role,
        text: impl Into<String>,
        images: Vec<PathBuf>,
    ) {
        let timestamp = self.now_stamp();
        let message = Message {
            images,
            role,
            text: text.into(),
            timestamp,
        };
        self.conversation
            .history
            .push(HistoryItem::Message(message));
    }

    /// The newest non-empty assistant segment on the conversation the screen
    /// currently shows — what `/copy` puts on the clipboard.
    ///
    /// Assistant prose is split around tool calls, so "newest message" means
    /// the latest segment, in the same way `last_agent_markdown` takes the
    /// latest agent message. Still-streaming text does not count: only
    /// finished history. Answers `None` when there is no assistant message or
    /// the newest one is empty (`docs/ui/copy.md`).
    ///
    /// While an agent session view is open, the visible conversation is that
    /// subagent's transcript rather than [`history`](Self::conversation) —
    /// the same switch `ui::context_lines` and
    /// `ui::agent_transcript_lines` make. Copying the lead's answer while a
    /// subagent's screen was showing was the bug reported in
    /// `docs/agents/agent-view-streaming.md`.
    #[must_use]
    pub fn last_assistant_text(&self) -> Option<String> {
        let source = match self.viewed_agent() {
            Some(run) => run.history.as_slice(),
            None => self.conversation.history.as_slice(),
        };
        let latest = source.iter().rev().find_map(|item| match item {
            HistoryItem::Message(message) if message.role == Role::Assistant => Some(&message.text),
            _ => None,
        })?;
        if latest.is_empty() {
            None
        } else {
            Some(latest.clone())
        }
    }

    /// Install the backend's system prompt (from `ReplySource::system_prompt`
    /// at startup and whenever `/model` changes) so the Ctrl+D view can show
    /// the full context window (`docs/architecture/context.md`).
    pub fn set_system_prompt(&mut self, prompt: Option<String>) {
        self.system_prompt = prompt;
    }

    /// Install the auto-mode classifier's rendered task context, pulled by the
    /// boundary on every draw while the classifier page is open, so the Ctrl+D
    /// view can show what the next verdict reads
    /// (`docs/state/permissions.md`).
    pub fn set_classifier_context(&mut self, context: Option<String>) {
        self.classifier_context = context;
    }

    /// The classifier task context installed by
    /// [`set_classifier_context`](Self::set_classifier_context), if any.
    #[must_use]
    pub fn classifier_context(&self) -> Option<&str> {
        self.classifier_context.as_deref()
    }

    /// Install the classifier's system prompt, which the boundary ships beside
    /// the model's own [`set_system_prompt`](Self::set_system_prompt), so the
    /// Ctrl+D classifier page can print the rubric above the task context
    /// (`docs/state/permissions.md`).
    pub fn set_classifier_system_prompt(&mut self, prompt: Option<String>) {
        self.classifier_system_prompt = prompt;
    }

    /// The classifier system prompt installed by
    /// [`set_classifier_system_prompt`](Self::set_classifier_system_prompt), if
    /// any.
    #[must_use]
    pub fn classifier_system_prompt(&self) -> Option<&str> {
        self.classifier_system_prompt.as_deref()
    }

    /// Install the prompt sent to a launched subagent — the main prompt plus
    /// the subagent note — so the agent session view's Ctrl+D can show it
    /// (`docs/agents/agent-tool.md`).
    pub fn set_agent_system_prompt(&mut self, prompt: Option<String>) {
        self.agent_system_prompt = prompt;
    }

    /// Install the briefing a launched subagent opens on, shipped beside
    /// [`set_agent_system_prompt`](Self::set_agent_system_prompt), so the agent
    /// session view's Ctrl+D starts with it (`docs/agents/subagents.md`).
    pub fn set_agent_system_reminder(&mut self, reminder: Option<String>) {
        self.agent_system_reminder = reminder;
    }

    /// Install the project's rendered AGENTS.md instructions — loaded at
    /// startup and refreshed at each turn start — so the context derivation,
    /// the Ctrl+D view and the token estimate all include them
    /// (`docs/state/project-doc.md`).
    pub fn set_user_instructions(&mut self, instructions: Option<String>) {
        self.user_instructions = instructions;
    }

    /// Install the rendered **agent memory** section,
    /// refreshed like the instructions at startup and each turn start, so the
    /// context derivation, the Ctrl+D view and the token estimate carry it.
    /// Memory records what the agent learned rather than how to work, which
    /// keeps it a section apart from AGENTS.md
    /// (`docs/state/agent-memory.md`).
    pub fn set_memory(&mut self, memory: Option<String>) {
        self.memory = memory;
    }

    /// Install the `<system-reminder>`'s listing sections — the skills roster
    /// and the subagent-type roster, rendered at the boundary at startup, on
    /// each turn's rescan, and whenever an offering changes — so the context
    /// derivation, the Ctrl+D view and the token estimate include them
    /// (`docs/tools/skills.md`, `docs/agents/subagents.md`).
    pub fn set_listings(&mut self, listings: Option<String>) {
        self.listings = listings;
    }

    /// Record a user message that has been submitted.
    pub fn record_user_message(&mut self, text: &str) {
        self.record_message(Role::User, text);
    }

    /// Record a submitted user message together with its Ctrl+V image paths,
    /// so the conversation context and the session file keep the attachments
    /// (`docs/architecture/context.md`).
    pub fn record_user_message_with_images(&mut self, text: &str, images: Vec<PathBuf>) {
        self.record_message_with_images(Role::User, text, images);
    }

    /// Record a slash-command notice as a [`Role::System`] message, so it
    /// repaints on resize like any other line. The loop also writes it to
    /// scrollback (`docs/ui/notices.md`).
    pub fn record_system_message(&mut self, text: &str) {
        self.record_message(Role::System, text);
    }

    /// Record a red [`Role::Error`] notice that repaints on resize. Used for a
    /// failed Ctrl+V clipboard read, for example
    /// (`docs/input/image-paste.md`).
    pub fn record_error_message(&mut self, text: &str) {
        self.record_message(Role::Error, text);
    }

    /// Reset the session to a blank slate — what `/clear` does. Transcript,
    /// any turn state in flight, and the queued backlog all disappear, and
    /// **nothing** is recorded in their place: no partial reply, no interrupt
    /// notice, no receipt. The user asked for an empty screen, not a finished
    /// turn. If this happens mid-turn the loop also kills the backend and
    /// drains its channel before repainting, so a late chunk cannot restore
    /// what was cleared. (Deliberately unlike a runner that *disables*
    /// `/new`/`/clear` during a task by setting `available_during_task`;
    /// killing the task is our choice.) ↑ recall survives, because drafts are
    /// not conversation (`clear_command_keeps_the_recall_history`).
    fn clear_conversation(&mut self) {
        self.wipe_transcript();
        self.wipe_turn_scene();
        self.wipe_background();
        self.wipe_agents();
        self.discard_permissions();
        self.discard_asks();
    }

    /// Drop the recorded conversation and everything derived from it.
    fn wipe_transcript(&mut self) {
        self.conversation.history.clear();
        self.conversation.history_generation += 1;
        // The open group's calls lived in the history just cleared.
        self.drop_tool_group();
        // No tasks survive a blank slate; the boundary resets the shared
        // registry alongside this (`docs/tools/task-tools.md`).
        self.tasks = zeroth_state::tasks::TaskStore::default();
    }

    /// Remove every trace of the turn that was running.
    fn wipe_turn_scene(&mut self) {
        self.turn.streaming = None;
        self.turn.compact_buffer = None;
        self.panels.active_loop = None;
        self.panels.active_goal = None;
        // Any open thinking phase belongs to the turn being erased
        // (`docs/ui/thinking-stream.md`).
        self.drop_reasoning();
        self.context.last_usage = None;
        self.turn.tool_queue.clear();
        // The running calls vanished with history, so their live rows go too
        // and the next transcript rebuild starts from an empty queue.
        self.tool_live.clear();
        self.tool_revision += 1;
        self.turn.tool_drafts.clear();
        self.turn.status = None;
        // A message the running turn never read is erased with it
        // (`docs/input/queue.md`).
        self.steered.clear();
        // Attachments belonging to wiped batches will never be dispatched;
        // list their temp files for the boundary to delete.
        let queued = std::mem::take(&mut self.composer.queued);
        for entry in queued {
            if let QueuedTurn::Messages { images, .. } = entry {
                self.discarded_images
                    .extend(images.into_iter().map(|(_, path)| path));
            }
        }
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.undo_floor = 0;
        self.toast = None;
        // A blank slate, but the system prompt and AGENTS.md still ride the
        // next request, so the gauge re-seats on its estimate instead of
        // zeroing (a bare session still reads 0). Auto-compaction re-arms.
        self.refresh_context_used();
        self.auto_compact_blocked = false;
    }

    /// Stop tracking background shells; the loop's Clear arm kills their
    /// processes, and late exit events find nothing and owe no notice
    /// (`docs/tools/background.md`).
    fn wipe_background(&mut self) {
        self.background.clear();
        self.panels.background_view = None;
        self.background_focus = false;
        self.roster.pending_bg.clear();
    }

    /// Forget every subagent. The loop's Clear arm kills their threads through
    /// the registry; the wiped roster simply drops any late events
    /// (`docs/agents/agent-tool.md`).
    fn wipe_agents(&mut self) {
        self.roster.agents.clear();
        // The retired ones go too: the conversation that knew their ids is
        // gone, so nothing can bring them back (`docs/agents/agent-tools.md`).
        self.roster.retired_agents.clear();
        self.early_agent_notes.clear();
        self.roster.agents_generation += 1;
        self.turn.agent_group = None;
        self.agent_selection = None;
        self.roster.agent_selection_memory = None;
        self.overlays.agent_view = None;
        self.session_bar = None;
        let drafts = std::mem::take(&mut self.workspace_drafts);
        for (_, draft) in drafts {
            self.discarded_images
                .extend(draft.images.into_iter().map(|(_, path)| path));
        }
        self.roster.pending_agents.clear();
    }
}

/// Advance a selection by one row over `len` rows, **wrapping** at both ends:
/// one step down from the last lands on the first, one step up from the first
/// lands on the last. Every selection list uses this — the command palette,
/// the `@`/`$` pickers, inline menus, `/resume`, permission and ask modals,
/// the shell manager — so the navigation grammar stays uniform.
///
/// An empty list pins index 0, and a stale index past the end re-enters from
/// the last real row. Only single steps wrap; paging and Home/End still clamp,
/// and the history-style walks (↑ recall, Ctrl+R, Esc-Esc backtrack, the
/// roster walk) keep their own saturating behavior.
fn wrap_step(selected: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let last = len - 1;
    let base = selected.min(last) as isize;
    (base + delta).rem_euclid(len as isize) as usize
}

#[cfg(test)]
mod tests;
