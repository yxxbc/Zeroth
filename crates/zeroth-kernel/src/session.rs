//! The pure core of `/resume` session files (see `docs/state/resume.md`).
//!
//! A conversation is logged as a JSONL "rollout" in the upstream style: the
//! first line is a `session_meta` record, and from then on every finished
//! [`HistoryItem`] gets a line as it lands in `App::history` — completed items
//! only, never streaming deltas. The `/resume` picker lists those files and
//! loads one.
//!
//! This module owns the disk format (serde runs on its **own** record types so
//! the application types stay serde-free), the read-back parser (malformed and
//! unknown lines are skipped, the upstream forward-compatibility rule), and the
//! picker's pure inputs: a preview of the first user message and a
//! human-readable age. All file/clock/pid I/O sits in the `SessionRecorder`
//! boundary in `main.rs`, which feeds timestamps and ids into these pure
//! functions — the `set_clock` pattern.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agents::AgentStatus;
use crate::checkpoint::Checkpoint;
use zeroth_model::hooks::{HookReport, HookSaid, RanHook};
pub use zeroth_model::session::{
    SessionSnippet, SessionSummary, project_name_from_cwd, relative_age, title_of,
};
use zeroth_model::status::TurnSummary;
use zeroth_model::tools::{ToolCall, ToolStatus};
use zeroth_model::types::STATUS_VERBS;
use zeroth_model::types::{AgentGroup, AgentGroupEntry, AgentNotice, HistoryItem, Message, Role};
use zeroth_providers::settings::ModelSelection;

/// Payload of a `session_meta` line, the first line of every rollout: the
/// upstream `SessionMeta`, i.e. identity plus enough context to label the
/// session later. `timestamp` is the start time (UTC, supplied by the
/// boundary); `cwd`/`model` mirror the footer's [`SessionInfo`] text at write
/// time.
///
/// [`SessionInfo`]: zeroth_model::types::SessionInfo
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SessionMeta {
    /// Unique session id — also embedded in the file name. Never parsed back
    /// (resume goes by *path*); uniqueness is what matters.
    pub id: String,
    /// When the session began.
    pub timestamp: String,
    /// Working directory captured for the session.
    pub cwd: String,
    /// Backend model id ([`ReplySource::model_name`]).
    ///
    /// [`ReplySource::model_name`]: crate::stream::ReplySource::model_name
    pub model: String,
    /// Optional origin marker; new sessions omit it, old rollouts keep it.
    #[serde(default)]
    #[serde(skip_serializing_if = "String::is_empty")]
    pub originator: String,
    /// Version of the crate that wrote the file (`CARGO_PKG_VERSION`).
    pub version: String,
    /// Stable project fingerprint, omitted when unknown (old files lack it).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Display name of the project, likewise optional.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
}

/// One JSONL row: the write timestamp plus a tagged record, matching the
/// upstream `RolloutLine { timestamp, type, payload }` shape.
#[derive(Deserialize, Serialize)]
struct LineRecord {
    /// Wall clock at write time.
    timestamp: String,
    /// The tagged payload.
    #[serde(flatten)]
    item: ItemRecord,
}

/// The tagged payload of a row: a session-meta record or one finished history
/// item. An unknown `type` fails to parse and the reader skips it — that is the
/// forward-compatibility contract.
#[derive(Deserialize, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
enum ItemRecord {
    /// A filesystem checkpoint (`docs/state/checkpoint.md`). Not a
    /// [`HistoryItem`], but stored in the same file so resume can reset code;
    /// [`parse_checkpoints`] reads it, [`parse_session`] skips it. Older builds
    /// skip the unknown type (forward compatibility).
    Checkpoint(CheckpointRecord),
    /// A `/compact` marker (`docs/architecture/compact.md`), persisted so
    /// `/resume` stays compacted. Older builds skip an unknown type and see the
    /// full, uncompacted context — graceful degradation.
    Compaction(CompactionRecord),
    /// A resolved subagent group (`docs/agents/agent-tool.md`); older builds
    /// skip it.
    AgentGroup(AgentGroupRecord),
    /// A background agent's completion notice (`docs/agents/agent-tool.md`).
    AgentNotice(AgentNoticeRecord),
    /// A finished thinking phase (`docs/ui/thinking-stream.md`), persisted so
    /// `/resume` restores the `Thought for …` cell and its chain of thought.
    /// Older builds skip it.
    Reasoning(ReasoningRecord),
    /// A resolved task-tool call (`docs/tools/task-tools.md`), persisted so
    /// `/resume` can rebuild the list from the newest snapshot. Older builds
    /// skip it.
    TaskCall(TaskToolRecord),
    /// Hook-injected conversation text (`docs/tools/hooks.md`), persisted so
    /// derived resume context still carries what the model read mid-turn and
    /// the hooks cell beside it. Older builds skip the unknown type; builds
    /// older than the cell read the text and ignore the report.
    HookNote(HookNoteRecord),
    /// A hook record with **no text** — the cell of hooks that gave the model
    /// nothing (`docs/tools/hooks.md`, *The hook-run cell*). It has its own
    /// record type so builds older than the cell skip it rather than treating
    /// an empty message as a `hook_note` replay.
    HookReport(HookNoteRecord),
    /// The session's own model choice (`docs/state/session-model.md`). Not a
    /// [`HistoryItem`], but kept in the same file so resume restores the model
    /// the conversation ran on; the payload has the shape of a `config.json`
    /// entry. [`parse_model`] reads it (latest wins), [`parse_session`] skips
    /// it, and older builds skip the unknown type.
    Model(ModelSelection),
    /// One model request's usage, as the provider reported it
    /// (`docs/state/rollout-records.md`) — upstream's `token_usage_record`,
    /// written where the request completed. Not a [`HistoryItem`]:
    /// [`parse_usage`] reads it, [`parse_session`] skips it, and builds older
    /// than it skip the unknown type.
    Usage(UsageRecord),
    /// A short auto-generated topic title (sidecar record, latest wins,
    /// skipped by [`parse_session`]).
    Title(TitleRecord),
    /// The first record of every file.
    SessionMeta(SessionMeta),
    /// A finished conversation message.
    Message(MessageRecord),
    /// A finished tool call.
    Tool(ToolRecord),
    /// A finished turn summary.
    Summary(SummaryRecord),
    /// A background shell's completion notice.
    Background(BackgroundRecord),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct TitleRecord {
    title: String,
}

/// One model request's usage, as saved in the rollout
/// (`docs/state/rollout-records.md`): the provider's counts — the
/// [`TokenUsage`] numbers, with `input` including every cache read and write
/// and `output` covering reasoning — plus where in the conversation the request
/// finished.
///
/// [`TokenUsage`]: crate::stream::TokenUsage
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestUsage {
    /// How many history items existed when the request finished: its line
    /// follows them. Never written — the file's own order records it, and
    /// [`parse_usage`] reads it back from there.
    pub after: usize,
    /// The provider's counts.
    pub usage: crate::stream::TokenUsage,
    /// Subagent this request belongs to, identified by the id carried in its
    /// `agent_group` entry; `None` for the conversation itself.
    pub agent: Option<String>,
    /// A `/compact` (or auto-compaction) summary request: billed like any
    /// other, but not part of any turn's `summary`.
    pub compact: bool,
}

/// On-disk form of [`RequestUsage`]. Every count is always written (readers
/// need no defaults) and read back leniently; the structure itself defaults on
/// deserialization.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct UsageRecord {
    input: u64,
    output: u64,
    cached: u64,
    cache_write: u64,
    reasoning: u64,
    /// Set only for a subagent's request.
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    /// Written only for compaction requests, keeping every other row's shape.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    compact: bool,
}

impl From<&RequestUsage> for UsageRecord {
    fn from(record: &RequestUsage) -> Self {
        let counts = &record.usage;
        Self {
            cached: counts.cached,
            cache_write: counts.cache_write,
            input: counts.input,
            output: counts.output,
            reasoning: counts.reasoning,
            agent: record.agent.clone(),
            compact: record.compact,
        }
    }
}

impl UsageRecord {
    /// Rebuild a record that sat after `after` earlier entries.
    fn into_request(self, after: usize) -> RequestUsage {
        let counts = crate::stream::TokenUsage {
            reasoning: self.reasoning,
            cache_write: self.cache_write,
            cached: self.cached,
            output: self.output,
            input: self.input,
        };
        RequestUsage {
            usage: counts,
            after,
            agent: self.agent,
            compact: self.compact,
        }
    }
}

/// On-disk form of a [`zeroth_model::types::HookNote`]: the transcript label,
/// the verbatim wire text and the hooks cell (`docs/tools/hooks.md`).
#[derive(Deserialize, Serialize)]
struct HookNoteRecord {
    /// Text shown as the note's label.
    label: String,
    /// Empty for a cell-only record.
    #[serde(default)]
    text: String,
    /// What the hooks cell showed, when there was one.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    report: Option<HookReportRecord>,
    /// When the note was recorded.
    #[serde(default)]
    timestamp: String,
}

/// On-disk form of a [`zeroth_model::hooks::HookReport`] — each row's wording
/// at the time, matching what the cell displayed, so `/resume` redraws the
/// record rather than today's phrasing.
#[derive(Deserialize, Serialize)]
struct HookReportRecord {
    /// Event name.
    event: String,
    /// Handlers that ran.
    #[serde(default)]
    hooks: Vec<RanHookRecord>,
    /// Configuration complaints.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
}

/// On-disk form of one [`zeroth_model::hooks::RanHook`].
#[derive(Deserialize, Serialize)]
struct RanHookRecord {
    /// The command's label.
    command: String,
    /// Config file, when known.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    config: Option<String>,
    /// Runtime in milliseconds.
    #[serde(default)]
    millis: u64,
    /// What the handler said, in order.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    said: Vec<HookSaidRecord>,
}

/// On-disk form of a [`zeroth_model::hooks::HookSaid`]: its kind and row.
#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum HookSaidRecord {
    Error { row: String },
    Context { row: String, text: String },
    Feedback { row: String },
    Stopped { row: String },
    Message { row: String },
}

fn said_record(said: &HookSaid) -> HookSaidRecord {
    match said {
        HookSaid::Stopped(row) => HookSaidRecord::Stopped { row: row.clone() },
        HookSaid::Feedback(row) => HookSaidRecord::Feedback { row: row.clone() },
        HookSaid::Context { row, text } => HookSaidRecord::Context {
            row: row.clone(),
            text: text.clone(),
        },
        HookSaid::Message(row) => HookSaidRecord::Message { row: row.clone() },
        HookSaid::Error(row) => HookSaidRecord::Error { row: row.clone() },
    }
}

fn said_from(record: HookSaidRecord) -> HookSaid {
    match record {
        HookSaidRecord::Stopped { row } => HookSaid::Stopped(row),
        HookSaidRecord::Feedback { row } => HookSaid::Feedback(row),
        HookSaidRecord::Context { row, text } => HookSaid::Context { row, text },
        HookSaidRecord::Message { row } => HookSaid::Message(row),
        HookSaidRecord::Error { row } => HookSaid::Error(row),
    }
}

fn ran_hook_record(hook: &RanHook) -> RanHookRecord {
    RanHookRecord {
        millis: hook.millis,
        command: hook.command.clone(),
        config: hook.config.clone(),
        said: hook.said.iter().map(said_record).collect(),
    }
}

fn ran_hook_from(record: RanHookRecord) -> RanHook {
    let said = record.said.into_iter().map(said_from).collect();
    RanHook {
        millis: record.millis,
        command: record.command,
        config: record.config,
        said,
    }
}

impl From<&HookReport> for HookReportRecord {
    fn from(report: &HookReport) -> Self {
        Self {
            hooks: report.hooks.iter().map(ran_hook_record).collect(),
            warnings: report.warnings.clone(),
            event: report.event.clone(),
        }
    }
}

impl From<HookReportRecord> for HookReport {
    fn from(record: HookReportRecord) -> Self {
        Self {
            event: record.event,
            hooks: record.hooks.into_iter().map(ran_hook_from).collect(),
            warnings: record.warnings,
        }
    }
}

/// On-disk form of a [`TaskCallRecord`] (`docs/tools/task-tools.md`): the
/// call's text plus the **post-call snapshot** — every task and the id high
/// water mark — from which `/resume` rebuilds the live list.
///
/// [`TaskCallRecord`]: zeroth_model::tasks::TaskCallRecord
#[derive(Deserialize, Serialize)]
struct TaskToolRecord {
    name: String,
    args: String,
    /// Raw JSON arguments the call was made with, omitted when empty so
    /// rollouts written before the field existed still parse (and replay as
    /// `{}`, exactly as they did then).
    #[serde(default)]
    #[serde(skip_serializing_if = "String::is_empty")]
    arguments: String,
    ok: bool,
    output: String,
    timestamp: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tasks: Vec<TaskEntryRecord>,
    /// Next id to hand out.
    #[serde(default)]
    #[serde(skip_serializing_if = "count_zero")]
    next_id: u64,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    batch: Option<u64>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<usize>,
}

/// One task in a snapshot. `status` is the wire name
/// (`pending`/`in_progress`/`completed`); an unknown status parses as
/// `pending`, the conservative not-done state.
#[derive(Deserialize, Serialize)]
struct TaskEntryRecord {
    id: u64,
    subject: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    active_form: Option<String>,
    status: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    blocked_by: Vec<u64>,
}

/// On-disk form of a [`Reasoning`] (`docs/ui/thinking-stream.md`). `tokens` is
/// the value the cell settled on — the provider's `reasoning_tokens` when its
/// usage frame arrived, otherwise the token estimate — and defaults to 0
/// (unknown) so that clause is hidden.
///
/// [`Reasoning`]: zeroth_model::types::Reasoning
#[derive(Deserialize, Serialize)]
struct ReasoningRecord {
    text: String,
    timestamp: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "count_zero")]
    secs: u64,
    #[serde(default)]
    #[serde(skip_serializing_if = "usize_zero")]
    tokens: usize,
}

/// On-disk form of an [`AgentGroup`] (`docs/agents/agent-tool.md`).
///
/// [`AgentGroup`]: zeroth_model::types::AgentGroup
#[derive(Deserialize, Serialize)]
struct AgentGroupRecord {
    background: bool,
    agents: Vec<AgentEntryRecord>,
    timestamp: String,
    /// Parallel batch the group was announced in.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    batch: Option<u64>,
}

/// On-disk form of an [`AgentGroupEntry`]. `status` is the lowercase status
/// name; an unknown one parses as `interrupted` (the conservative red).
///
/// [`AgentGroupEntry`]: zeroth_model::types::AgentGroupEntry
#[derive(Deserialize, Serialize)]
struct AgentEntryRecord {
    id: String,
    description: String,
    agent_type: String,
    prompt: String,
    status: String,
    tool_uses: usize,
    tokens: u64,
    secs: u64,
    result: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_headers: Vec<String>,
    output: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<usize>,
}

/// On-disk form of an [`AgentNotice`] (`docs/agents/agent-tool.md`).
///
/// [`AgentNotice`]: zeroth_model::types::AgentNotice
#[derive(Deserialize, Serialize)]
struct AgentNoticeRecord {
    id: String,
    description: String,
    status: String,
    secs: u64,
    result: String,
    timestamp: String,
    /// Messages the user sent this agent directly; absent from a record that
    /// lists none, and from every rollout older than the field.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    user_messages: Vec<String>,
    /// The user restarted this agent instead of it finishing on its own
    /// (`docs/agents/agent-tools.md`); omitted when false so completion records
    /// keep their shape (the background record's `waiting` rule).
    #[serde(default)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    resumed: bool,
}

/// Lowercase on-disk name for an agent status.
const fn status_wire(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Pending => "pending",
        AgentStatus::Running => "running",
        AgentStatus::Done => "done",
        AgentStatus::Failed => "failed",
        AgentStatus::Interrupted => "interrupted",
    }
}

/// Map a recorded status name back. Unknown names — and the transient
/// `pending`/`running` of a rollout cut off mid-run (a resumed session's agents
/// are gone) — read as `interrupted`, the conservative "never finished" red.
fn status_parse(name: &str) -> AgentStatus {
    match name {
        "failed" => AgentStatus::Failed,
        "done" => AgentStatus::Done,
        _ => AgentStatus::Interrupted,
    }
}

/// On-disk form of a [`Compaction`] marker
/// (`docs/architecture/compact.md`): the model-written handoff summary plus the
/// meter's before/after token counts and the auto flag. `serde(default)` and
/// omission at default let pre-meter files parse and unchanged rows keep their
/// shape.
///
/// [`Compaction`]: zeroth_model::types::Compaction
#[derive(Deserialize, Serialize)]
struct CompactionRecord {
    summary: String,
    timestamp: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "count_zero")]
    before: u64,
    #[serde(default)]
    #[serde(skip_serializing_if = "count_zero")]
    after: u64,
    #[serde(default)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    auto: bool,
    /// How long the summary turn ran (the cell's ` · 36s` clause); defaults
    /// like the meter counts, with 0 meaning unknown.
    #[serde(default)]
    #[serde(skip_serializing_if = "count_zero")]
    secs: u64,
}

/// `skip_serializing_if` helper for a meter count where 0 means unknown.
#[allow(clippy::trivially_copy_pass_by_ref)] // the signature serde requires
const fn count_zero(count: &u64) -> bool {
    *count == 0
}

/// The [`count_zero`] rule for a `usize` count (one thought's tokens).
#[allow(clippy::trivially_copy_pass_by_ref)] // the signature serde requires
const fn usize_zero(count: &usize) -> bool {
    *count == 0
}

/// On-disk form of a [`Message`]. `role` is the lowercase role name; an unknown
/// role (a future variant) makes the reader skip that row instead of failing
/// the whole file.
#[derive(Deserialize, Serialize)]
struct MessageRecord {
    role: String,
    text: String,
    /// Display timestamp carried by the entry (`hh:mm AM/PM`, possibly empty),
    /// round-tripped verbatim; see `docs/ui/timestamps.md`.
    timestamp: String,
    /// Ctrl+V attachment paths of a user message
    /// (`docs/architecture/context.md`). Omitted when empty so rows without
    /// images keep their pre-image shape and older files still parse. Stored
    /// as plain strings (lossily converted on write): serializing a non-UTF8
    /// `PathBuf` would be a serde_json *error*, breaking [`encode_line`]'s
    /// infallibility and panicking the recorder — while a mangled path only
    /// fails later when opened and shows the backend's `[image unavailable]`
    /// hint.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    images: Vec<String>,
}

/// On-disk form of a finished [`ToolCall`]. History only holds completed
/// states, so status collapses to `ok: bool` — plus `backgrounded` for calls
/// that ended by moving to the background ([`ToolStatus::Backgrounded`]);
/// omitted when false so files written before the field keep their shape and
/// still parse (`docs/tools/background.md`).
#[derive(Deserialize, Serialize)]
struct ToolRecord {
    name: String,
    args: String,
    ok: bool,
    /// How the call ran ([`crate::stream::ToolRun`],
    /// `docs/state/rollout-records.md`): the exit status when the command
    /// exited during the call, its duration, and why a failure failed. Each is
    /// omitted when absent (the `context_output` rule) so a call with no
    /// measurements keeps its usual row, and rows from before the fields read
    /// back empty.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    /// The spelling of [`crate::stream::ToolErrorKind::wire`]; names this
    /// build does not know read back as absent rather than failing the row.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    error_kind: Option<String>,
    output: String,
    timestamp: String,
    shell: bool,
    truncated: bool,
    #[serde(default)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    backgrounded: bool,
    /// The model's **verbatim** JSON arguments
    /// ([`zeroth_model::tools::ToolCall::arguments`]) — what derived context
    /// replays on the assistant's `tool_calls` entry so a resumed `write` still
    /// carries its contents, not just the path
    /// (`docs/architecture/context.md`). Omitted when absent (the
    /// `context_output` rule) so files from before the field keep their shape
    /// and still parse; such records fall back to per-tool reconstruction, the
    /// way they always did.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<String>,
    /// Model-side result of a permission-denied call when it differs from the
    /// displayed `output` (`docs/state/permissions.md`) — it carries the
    /// Tab-amended instruction. Omitted when absent, so older files keep their
    /// shape and still parse.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    context_output: Option<String>,
    /// The auto-mode classifier's provenance note (`Allowed by auto mode
    /// classifier`, `docs/state/permissions.md`) — the dim line at the cell's
    /// end. Omitted when absent (the `context_output` rule).
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    approval_note: Option<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    /// The **parallel batch** the call was announced in
    /// ([`zeroth_model::tools::ToolCall::batch`]) — it collapses a run of MCP
    /// cells in a resumed session back into the same one-line
    /// `Called deepwiki 2 times` it had before reloading (`docs/tools/mcp.md`).
    /// Omitted when absent (the `context_output` rule), so lone calls and all
    /// old files keep their shape.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    batch: Option<u64>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<usize>,
}

/// On-disk form of a [`BackgroundNotice`] — a background shell's completion
/// notice (`docs/tools/background.md`). Older builds skip the unknown record
/// type (forward compatibility).
///
/// [`BackgroundNotice`]: zeroth_model::types::BackgroundNotice
#[derive(Deserialize, Serialize)]
struct BackgroundRecord {
    description: String,
    id: String,
    code: Option<i32>,
    killed: bool,
    output_tail: String,
    /// Type label of the subagent that launched the shell, when one did
    /// (`docs/agents/agent-tool.md`); omitted when absent so old rollouts keep
    /// their shape and still parse.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    /// The session stopped to ask for input instead of finishing
    /// (`docs/tools/bash-tools.md`); omitted when false, keeping completion
    /// records unchanged.
    #[serde(default)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    waiting: bool,
    timestamp: String,
}

/// On-disk form of a [`Checkpoint`] (`docs/state/checkpoint.md`): the isolated
/// commit SHA and the history length when it captured the code state.
#[derive(Deserialize, Serialize)]
struct CheckpointRecord {
    commit: String,
    after: usize,
}

/// On-disk form of a [`TurnSummary`]. On load `verb` maps back to its static
/// string — a [`STATUS_VERBS`] past tense or a [`LEGACY_DONE_VERBS`] entry, and
/// otherwise `Done` — because `TurnSummary::verb` is `&'static str`. Real usage
/// (`tokens`/`cached`, `docs/providers/prompt-caching.md`) is persisted — it is
/// a fact about the turn, unlike the transient `shells` count — with
/// `serde(default)` so rollouts recorded before the fields still parse.
#[derive(Deserialize, Serialize)]
struct SummaryRecord {
    verb: String,
    secs: u64,
    timestamp: String,
    #[serde(default)]
    tokens: usize,
    /// Estimated share of an interrupted turn (`docs/input/interrupt.md`);
    /// omitted at zero so each completed turn's row keeps its usual look.
    #[serde(default)]
    #[serde(skip_serializing_if = "usize_zero")]
    estimated: usize,
    #[serde(default)]
    cached: usize,
    #[serde(default)]
    cache_write: usize,
}

/// Serialize one JSONL row for `item` with timestamp `stamp`. Serializing
/// these record types cannot fail (strings, booleans, integers — no failing
/// impls, no non-string map keys), hence the `expect`.
fn encode_line(stamp: &str, item: ItemRecord) -> String {
    let record = LineRecord {
        item,
        timestamp: stamp.to_string(),
    };
    serde_json::to_string(&record).expect("session record types serialize infallibly")
}

/// Lowercase on-disk name of `role`.
const fn role_wire(role: Role) -> &'static str {
    match role {
        Role::Shell => "shell",
        Role::System => "system",
        Role::Error => "error",
        Role::Assistant => "assistant",
        Role::User => "user",
    }
}

/// Map a recorded role name back; names this build does not know yield `None`
/// and the row is skipped (forward compatibility).
fn role_parse(name: &str) -> Option<Role> {
    match name {
        "user" => Some(Role::User),
        "assistant" => Some(Role::Assistant),
        "error" => Some(Role::Error),
        "system" => Some(Role::System),
        "shell" => Some(Role::Shell),
        _ => None,
    }
}

/// Summary verbs written by older builds, which took the verb from their own
/// list rather than the past tense the row used (`docs/ui/status-indicator.md`)
/// — still mapped back by value, so `Finished for 12s` in a resumed old
/// conversation displays exactly as recorded. The leading `Done` doubles as the
/// fallback for verbs this build does not know at all.
const LEGACY_DONE_VERBS: &[&str] = &["Done", "Finished", "Completed", "Wrapped up", "Ready"];

/// The static string matching a recorded summary verb — a [`STATUS_VERBS`] past
/// tense or a [`LEGACY_DONE_VERBS`] entry — or `Done` for one this build does
/// not know: [`TurnSummary::verb`] is `&'static str`.
fn verb_static(name: &str) -> &'static str {
    let mut known = STATUS_VERBS
        .iter()
        .map(|verb| verb.done)
        .chain(LEGACY_DONE_VERBS.iter().copied());
    known
        .find(|verb| *verb == name)
        .unwrap_or(LEGACY_DONE_VERBS[0])
}

/// Serialize the `session_meta` row (the first line of a new rollout).
/// `stamp` is the write timestamp, supplied by the boundary like the meta's own
/// session start time.
#[must_use]
pub fn meta_line(meta: &SessionMeta, stamp: &str) -> String {
    encode_line(stamp, ItemRecord::SessionMeta(meta.clone()))
}

/// Serialize the session's model choice as a rollout row
/// (`docs/state/session-model.md`) — written right after the meta line and
/// again on every change, so the newest one in the file is the model the
/// conversation ran on. `stamp` is the write timestamp.
#[must_use]
pub fn model_line(selection: &ModelSelection, stamp: &str) -> String {
    encode_line(stamp, ItemRecord::Model(selection.clone()))
}

/// The model a rollout conversation ran on: its **newest** `model` row
/// (`docs/state/session-model.md`). `/model` choices, Ctrl+T cycles and probe
/// answers only append, never rewrite, so walk from the end and stop at the
/// first row that parses. Malformed rows and other record types are skipped,
/// like [`parse_checkpoints`]; `None` when the file holds no record (a session
/// run on dummy, or one written before the record existed), and resume then
/// keeps the session's existing model.
#[must_use]
pub fn parse_model(text: &str) -> Option<ModelSelection> {
    for raw in text.lines().rev() {
        let parsed = match serde_json::from_str::<LineRecord>(raw.trim()) {
            Ok(record) => record.item,
            Err(_) => continue,
        };
        match parsed {
            ItemRecord::Model(selection) => return Some(selection),
            _ => continue,
        }
    }
    None
}

/// Serialize one finished history item as a rollout row. `stamp` is the write
/// timestamp (UTC, supplied by the boundary).
#[must_use]
pub fn item_line(item: &HistoryItem, stamp: &str) -> String {
    let record = match item {
        HistoryItem::Message(message) => ItemRecord::Message(MessageRecord {
            images: message
                .images
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            timestamp: message.timestamp.clone(),
            text: message.text.clone(),
            role: role_wire(message.role).to_string(),
        }),
        // Only finished tools enter history, so status collapses to ok/failed
        // (a Running status — impossible here — would be recorded as failed),
        // plus the backgrounded flag (recorded as ok: a launch handed off).
        HistoryItem::Tool(tool) => ItemRecord::Tool(ToolRecord {
            position: tool.position,
            call_id: tool.call_id.clone(),
            batch: tool.batch,
            approval_note: tool.approval_note.clone(),
            arguments: tool.arguments.clone(),
            context_output: tool.context_output.clone(),
            backgrounded: matches!(tool.status, ToolStatus::Backgrounded),
            truncated: tool.truncated,
            shell: tool.shell,
            timestamp: tool.timestamp.clone(),
            output: tool.output.clone(),
            error_kind: tool.run.error_kind.map(|kind| kind.wire().to_string()),
            duration_ms: tool.run.duration_ms,
            exit_code: tool.run.exit_code,
            ok: matches!(tool.status, ToolStatus::Ok | ToolStatus::Backgrounded),
            args: tool.args.clone(),
            name: tool.name.clone(),
        }),
        HistoryItem::Summary(summary) => ItemRecord::Summary(SummaryRecord {
            cache_write: summary.cache_write,
            cached: summary.cached,
            estimated: summary.estimated,
            tokens: summary.tokens,
            timestamp: summary.timestamp.clone(),
            secs: summary.secs,
            verb: summary.verb.to_string(),
        }),
        HistoryItem::Background(notice) => ItemRecord::Background(BackgroundRecord {
            timestamp: notice.timestamp.clone(),
            waiting: notice.waiting,
            origin: notice.origin.clone(),
            output_tail: notice.output_tail.clone(),
            killed: notice.killed,
            code: notice.code,
            id: notice.id.clone(),
            description: notice.description.clone(),
        }),
        HistoryItem::HookNote(note) => {
            let record = HookNoteRecord {
                timestamp: note.timestamp.clone(),
                report: note.report.as_ref().map(HookReportRecord::from),
                text: note.text.clone(),
                label: note.label.clone(),
            };
            // A cell with no text gave the model nothing: it gets its own
            // record type, which builds older than the cell skip.
            if note.text.is_empty() && note.report.is_some() {
                ItemRecord::HookReport(record)
            } else {
                ItemRecord::HookNote(record)
            }
        }
        HistoryItem::Compaction(compaction) => ItemRecord::Compaction(CompactionRecord {
            secs: compaction.secs,
            auto: compaction.auto,
            after: compaction.after,
            before: compaction.before,
            timestamp: compaction.timestamp.clone(),
            summary: compaction.summary.clone(),
        }),
        // The recorder mirrors history append-only, so a background entry's
        // later completion update (`App::settle_agent_completion`) never
        // rewrites this row — the AgentNotice recorded afterwards carries the
        // result, and an entry that is still `running` at resume reads back as
        // interrupted (agents do not outlive sessions).
        HistoryItem::AgentGroup(group) => ItemRecord::AgentGroup(AgentGroupRecord {
            batch: group.batch,
            timestamp: group.timestamp.clone(),
            agents: group
                .agents
                .iter()
                .map(|entry| AgentEntryRecord {
                    position: entry.position,
                    arguments: entry.arguments.clone(),
                    call_id: entry.call_id.clone(),
                    output: entry.output.clone(),
                    tool_headers: entry.tool_headers.clone(),
                    result: entry.result.clone(),
                    secs: entry.secs,
                    tokens: entry.tokens,
                    tool_uses: entry.tool_uses,
                    status: status_wire(entry.status).to_string(),
                    prompt: entry.prompt.clone(),
                    agent_type: entry.agent_type.clone(),
                    description: entry.description.clone(),
                    id: entry.id.clone(),
                })
                .collect(),
            background: group.background,
        }),
        HistoryItem::AgentNotice(notice) => ItemRecord::AgentNotice(AgentNoticeRecord {
            resumed: notice.resumed,
            user_messages: notice.user_messages.clone(),
            timestamp: notice.timestamp.clone(),
            result: notice.result.clone(),
            secs: notice.secs,
            status: status_wire(notice.status).to_string(),
            description: notice.description.clone(),
            id: notice.id.clone(),
        }),
        HistoryItem::Reasoning(reasoning) => ItemRecord::Reasoning(ReasoningRecord {
            tokens: reasoning.tokens,
            secs: reasoning.secs,
            timestamp: reasoning.timestamp.clone(),
            text: reasoning.text.clone(),
        }),
        HistoryItem::TaskCall(record) => ItemRecord::TaskCall(TaskToolRecord {
            position: record.position,
            batch: record.batch,
            call_id: record.call_id.clone(),
            next_id: record.tasks.high_water(),
            tasks: record
                .tasks
                .tasks()
                .iter()
                .map(|task| TaskEntryRecord {
                    blocked_by: task.blocked_by.clone(),
                    status: task.status.wire().to_string(),
                    active_form: task.active_form.clone(),
                    description: task.description.clone(),
                    subject: task.subject.clone(),
                    id: task.id,
                })
                .collect(),
            timestamp: record.timestamp.clone(),
            output: record.output.clone(),
            ok: record.ok,
            arguments: record.arguments.clone(),
            args: record.args.clone(),
            name: record.name.clone(),
        }),
    };
    encode_line(stamp, record)
}

/// Serialize a filesystem checkpoint as a rollout row
/// (`docs/state/checkpoint.md`). It is interleaved with item rows in the same
/// file; [`parse_checkpoints`] extracts it and [`parse_session`] ignores it.
#[must_use]
pub fn checkpoint_line(checkpoint: &Checkpoint, stamp: &str) -> String {
    let record = CheckpointRecord {
        after: checkpoint.after,
        commit: checkpoint.commit.clone(),
    };
    encode_line(stamp, ItemRecord::Checkpoint(record))
}

/// Serialize one model request's usage as a rollout row
/// (`docs/state/rollout-records.md`). `stamp` is the write timestamp.
#[must_use]
pub fn usage_line(record: &RequestUsage, stamp: &str) -> String {
    encode_line(stamp, ItemRecord::Usage(UsageRecord::from(record)))
}

/// The rollout rows for `items` — history starting at index `first` — with each
/// request's `usage` row at the position where it completed: immediately before
/// the first item recorded after it ([`RequestUsage::after`]), or at the end
/// when nothing has been recorded since (`docs/state/rollout-records.md`). Every
/// row ends in a newline. This is the single writer shared by the recorder's
/// two paths — append (new items and usage since the last write) and rewrite
/// (everything from `first` = 0) — so a rewrite re-places every usage row
/// exactly where the append put it. `usage` is in request-completion order,
/// which is also its positional order.
#[must_use]
pub fn history_lines(
    items: &[HistoryItem],
    first: usize,
    usage: &[RequestUsage],
    stamp: &str,
) -> String {
    let mut out = String::new();
    let mut pending = usage.iter().peekable();
    for (offset, item) in items.iter().enumerate() {
        while let Some(record) = pending.next_if(|record| record.after <= first + offset) {
            let _ = writeln!(out, "{}", usage_line(record, stamp));
        }
        let _ = writeln!(out, "{}", item_line(item, stamp));
    }
    for record in pending {
        let _ = writeln!(out, "{}", usage_line(record, stamp));
    }
    out
}

/// The usage kept when rewriting to `len` history items
/// (`docs/state/rollout-records.md`): every request whose position still exists
/// is kept as it is. Past the cut, the conversation's own requests vanish with
/// the turns that produced them, just like those turns' rows; a subagent's
/// request stays — billed regardless of the surrounding conversation, while a
/// retry's withdrawal or a rolled-back commit can cut the spot where a
/// background agent's request completed — moved to the end, i.e. `len`.
pub fn retain_usage(usage: &mut Vec<RequestUsage>, len: usize) {
    usage.retain_mut(|record| {
        if record.after <= len {
            return true;
        }
        record.after = len;
        record.agent.is_some()
    });
}

/// Extract the [`Checkpoint`]s recorded in a rollout, in file order — the code
/// reset sidecar that `/resume` reads alongside the transcript from
/// [`parse_session`]. Malformed rows and non-checkpoint rows are skipped; an
/// empty vec means the session recorded no checkpoints (an older rollout, or a
/// run with the feature off), and resume then leaves code untouched.
#[must_use]
pub fn parse_checkpoints(text: &str) -> Vec<Checkpoint> {
    let mut checkpoints = Vec::new();
    for raw in text.lines() {
        if let Ok(record) = serde_json::from_str::<LineRecord>(raw.trim())
            && let ItemRecord::Checkpoint(cp) = record.item
        {
            checkpoints.push(Checkpoint {
                after: cp.after,
                commit: cp.commit,
            });
        }
    }
    checkpoints
}

/// The complete session state produced by one streaming pass over a rollout.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSession {
    pub meta: SessionMeta,
    pub items: Vec<HistoryItem>,
    pub checkpoints: Vec<Checkpoint>,
    pub model: Option<ModelSelection>,
    pub usage: Vec<RequestUsage>,
    pub has_title: bool,
    pub torn: bool,
}

/// Parse a whole rollout **in one streaming pass** from a buffered reader:
/// avoiding reading the entire file into a large `String`, and avoiding the
/// four repeated deserializations (and two `Vec<HistoryItem>` builds) that
/// `parse_session` / `parse_checkpoints` / `parse_model` / `parse_usage` would
/// otherwise do.
pub fn parse_session_reader<R: BufRead>(mut reader: R) -> std::io::Result<Option<ParsedSession>> {
    let mut meta: Option<SessionMeta> = None;
    let mut items = Vec::new();
    let mut checkpoints = Vec::new();
    let mut model: Option<ModelSelection> = None;
    let mut usage = Vec::new();
    let mut has_title = false;
    let mut raw = String::new();
    let mut has_bytes = false;
    let mut ended_with_newline = true;
    loop {
        raw.clear();
        if reader.read_line(&mut raw)? == 0 {
            break;
        }
        has_bytes = true;
        ended_with_newline = raw.ends_with('\n');
        match decode_line(&raw) {
            Some(ItemRecord::SessionMeta(parsed)) => {
                // The first meta wins.
                meta.get_or_insert(parsed);
            }
            Some(ItemRecord::Checkpoint(cp)) => checkpoints.push(Checkpoint {
                after: cp.after,
                commit: cp.commit,
            }),
            Some(ItemRecord::Model(selection)) => model = Some(selection),
            Some(ItemRecord::Title(_)) => has_title = true,
            Some(ItemRecord::Usage(record)) => usage.push(record.into_request(items.len())),
            Some(record) => push_history_item(&mut items, record),
            None => {}
        }
    }
    let torn = has_bytes && !ended_with_newline;
    Ok(meta.map(|meta| ParsedSession {
        meta,
        items,
        checkpoints,
        model,
        usage,
        has_title,
        torn,
    }))
}

/// Open and stream-parse the rollout at `path` in one pass.
pub fn parse_session_file(path: &std::path::Path) -> std::io::Result<Option<ParsedSession>> {
    let file = std::fs::File::open(path)?;
    parse_session_reader(BufReader::new(file))
}

/// Parse rollout text back into its meta + history items in file order.
/// Malformed rows, unknown record types and unknown roles are **skipped**, and
/// `None` is returned when no valid `session_meta` row exists (an empty or
/// foreign file). Items count whether they appear before or after the meta row
/// — in practice meta is line 1, but the reader does not insist on it.
#[must_use]
pub fn parse_session(text: &str) -> Option<(SessionMeta, Vec<HistoryItem>)> {
    let mut meta: Option<SessionMeta> = None;
    let mut items = Vec::new();
    for raw in text.lines() {
        match decode_line(raw) {
            Some(ItemRecord::SessionMeta(parsed)) => {
                meta.get_or_insert(parsed);
            }
            Some(record) => push_history_item(&mut items, record),
            None => {}
        }
    }
    meta.map(|meta| (meta, items))
}

/// Every model request's usage in a rollout, in file order, each placed after
/// the history items that preceded it (`docs/state/rollout-records.md`). Resume
/// hands these to the recorder so later rewrites keep every `usage` row where
/// it was. Position counting matches the items produced by [`parse_session`]
/// exactly, through the same conversion: malformed rows, unknown record types,
/// messages with roles this build does not know, and every sidecar do not move
/// the position. A file with no usage rows yields an empty vec (recorded on
/// dummy, or written by a build older than them).
#[must_use]
pub fn parse_usage(text: &str) -> Vec<RequestUsage> {
    let mut items = Vec::new();
    let mut usage = Vec::new();
    for raw in text.lines() {
        match decode_line(raw) {
            Some(ItemRecord::Usage(record)) => usage.push(record.into_request(items.len())),
            Some(record) => push_history_item(&mut items, record),
            None => {}
        }
    }
    usage
}

/// The record on one rollout row; `None` for a blank, malformed or
/// unknown-type row — every reader skips those.
fn decode_line(line: &str) -> Option<ItemRecord> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<LineRecord>(trimmed)
        .ok()
        .map(|record| record.item)
}

/// Push the history item for `record`, doing nothing for records that are not
/// items: meta, sidecars, and messages whose role this build does not know.
/// This is the one conversion [`parse_session`] and [`parse_usage`] share, so
/// usage positions can never diverge from the history they describe.
fn push_history_item(items: &mut Vec<HistoryItem>, record: ItemRecord) {
    match record {
        ItemRecord::Message(message) => {
            if let Some(role) = role_parse(&message.role) {
                items.push(HistoryItem::Message(Message {
                    role,
                    text: message.text,
                    timestamp: message.timestamp,
                    images: message.images.into_iter().map(PathBuf::from).collect(),
                }));
            }
        }
        ItemRecord::Tool(tool) => items.push(HistoryItem::Tool(ToolCall {
            run: crate::stream::ToolRun {
                error_kind: tool
                    .error_kind
                    .as_deref()
                    .and_then(crate::stream::ToolErrorKind::from_wire),
                duration_ms: tool.duration_ms,
                exit_code: tool.exit_code,
            },
            position: tool.position,
            call_id: tool.call_id,
            batch: tool.batch,
            approval_note: tool.approval_note,
            arguments: tool.arguments,
            context_output: tool.context_output,
            truncated: tool.truncated,
            shell: tool.shell,
            timestamp: tool.timestamp,
            output: tool.output,
            status: if tool.backgrounded {
                ToolStatus::Backgrounded
            } else if tool.ok {
                ToolStatus::Ok
            } else {
                ToolStatus::Failed
            },
            args: tool.args,
            name: tool.name,
        })),
        ItemRecord::Summary(summary) => items.push(HistoryItem::Summary(TurnSummary {
            // Not persisted: a resumed session's shells no longer exist, so
            // the suffix must not claim they are running
            // (docs/tools/background.md).
            shells: 0,
            verb: verb_static(&summary.verb),
            secs: summary.secs,
            timestamp: summary.timestamp,
            tokens: summary.tokens,
            estimated: summary.estimated,
            cached: summary.cached,
            cache_write: summary.cache_write,
        })),
        ItemRecord::Background(notice) => {
            items.push(HistoryItem::Background(
                zeroth_model::types::BackgroundNotice {
                    description: notice.description,
                    id: notice.id,
                    code: notice.code,
                    killed: notice.killed,
                    output_tail: notice.output_tail,
                    origin: notice.origin,
                    waiting: notice.waiting,
                    timestamp: notice.timestamp,
                },
            ));
        }
        ItemRecord::AgentGroup(group) => {
            let agents: Vec<AgentGroupEntry> = group
                .agents
                .into_iter()
                .map(|entry| AgentGroupEntry {
                    status: status_parse(&entry.status),
                    id: entry.id,
                    description: entry.description,
                    agent_type: entry.agent_type,
                    prompt: entry.prompt,
                    tool_uses: entry.tool_uses,
                    tokens: entry.tokens,
                    secs: entry.secs,
                    result: entry.result,
                    tool_headers: entry.tool_headers,
                    output: entry.output,
                    call_id: entry.call_id,
                    arguments: entry.arguments,
                    position: entry.position,
                })
                .collect();
            items.push(HistoryItem::AgentGroup(AgentGroup {
                background: group.background,
                agents,
                timestamp: group.timestamp,
                batch: group.batch,
            }));
        }
        ItemRecord::AgentNotice(notice) => {
            items.push(HistoryItem::AgentNotice(AgentNotice {
                status: status_parse(&notice.status),
                id: notice.id,
                description: notice.description,
                secs: notice.secs,
                result: notice.result,
                timestamp: notice.timestamp,
                user_messages: notice.user_messages,
                resumed: notice.resumed,
            }));
        }
        ItemRecord::HookNote(note) | ItemRecord::HookReport(note) => {
            items.push(HistoryItem::HookNote(zeroth_model::types::HookNote {
                report: note.report.map(HookReport::from),
                label: note.label,
                text: note.text,
                timestamp: note.timestamp,
            }));
        }
        ItemRecord::Compaction(compaction) => {
            items.push(HistoryItem::Compaction(zeroth_model::types::Compaction {
                secs: compaction.secs,
                auto: compaction.auto,
                after: compaction.after,
                before: compaction.before,
                timestamp: compaction.timestamp,
                summary: compaction.summary,
            }));
        }
        ItemRecord::Reasoning(reasoning) => {
            items.push(HistoryItem::Reasoning(zeroth_model::types::Reasoning {
                tokens: reasoning.tokens,
                secs: reasoning.secs,
                timestamp: reasoning.timestamp,
                text: reasoning.text,
            }));
        }
        ItemRecord::TaskCall(record) => {
            let tasks: Vec<zeroth_state::tasks::Task> = record
                .tasks
                .into_iter()
                .map(|task| zeroth_state::tasks::Task {
                    // An unknown status name reads as pending — the conservative
                    // not-done state.
                    status: zeroth_state::tasks::TaskStatus::from_wire(&task.status)
                        .unwrap_or_default(),
                    blocked_by: task.blocked_by,
                    id: task.id,
                    subject: task.subject,
                    description: task.description,
                    active_form: task.active_form,
                })
                .collect();
            items.push(HistoryItem::TaskCall(zeroth_model::tasks::TaskCallRecord {
                tasks: zeroth_state::tasks::TaskStore::from_parts(tasks, record.next_id),
                position: record.position,
                call_id: record.call_id,
                batch: record.batch,
                name: record.name,
                args: record.args,
                arguments: record.arguments,
                output: record.output,
                ok: record.ok,
                timestamp: record.timestamp,
            }));
        }
        // Checkpoints live in the same file but are not transcript entries —
        // `parse_checkpoints` reads them for code reset. Skipping them here
        // keeps loaded history to what the user actually said. The session's
        // model record is the same kind of sidecar (`parse_model`,
        // docs/state/session-model.md), and so is request usage
        // (`parse_usage`, docs/state/rollout-records.md). Meta is the caller's
        // job.
        ItemRecord::SessionMeta(_)
        | ItemRecord::Checkpoint(_)
        | ItemRecord::Model(_)
        | ItemRecord::Usage(_)
        | ItemRecord::Title(_) => {}
    }
}

/// Picker preview: the first user input in `items` — a [`Role::User`] message,
/// or a [`Role::Shell`] heading shown as `! {command}` (our `!` cells are user
/// input too; see the divergence note in `docs/state/resume.md`) — with every
/// whitespace run flattened to one space so multi-line messages stay on one
/// line. Whitespace-only messages (an empty paste can reach the record) are
/// skipped rather than making the preview empty and unsearchable. Returns
/// `None` when the session has no non-blank user input (such files are not
/// listed).
#[must_use]
pub fn preview_of(items: &[HistoryItem]) -> Option<String> {
    for item in items {
        let HistoryItem::Message(message) = item else {
            continue;
        };
        let flat = message
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if flat.is_empty() {
            continue;
        }
        let preview = match message.role {
            Role::User => flat,
            Role::Shell => format!("! {flat}"),
            Role::Assistant | Role::Error | Role::System => continue,
        };
        return Some(preview);
    }
    None
}

/// The `{id}` segment of a rollout file name — the inverse of
/// [`rollout_rel_path`]'s `rollout-YYYY-MM-DDThh-mm-ss-{id}.jsonl` shape, which
/// makes the recorder's session ids *addressable*: `--resume {id}` finds the
/// file by matching this segment against its argument (`docs/cli/cli.md`).
/// Returns `None` for names that are not rollouts or whose timestamp does not
/// have the recorded shape (checked position by position, so a stray
/// `rollout-notes.jsonl` cannot yield a garbage id); the id itself may contain
/// `-` (nanos-pid hex), so parsing is fixed-width from the left and never cuts
/// from the right.
#[must_use]
pub fn rollout_file_id(file_name: &str) -> Option<&str> {
    let stem = file_name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let stamp = stem.get(..19)?;
    let id = stem.get(20..)?;
    let stamp_ok = stamp.bytes().enumerate().all(|(index, byte)| match index {
        4 | 7 | 13 | 16 => byte == b'-',
        10 => byte == b'T',
        _ => byte.is_ascii_digit(),
    });
    let separator_ok = stem.as_bytes().get(19) == Some(&b'-');
    (stamp_ok && separator_ok && !id.is_empty()).then_some(id)
}

/// Pull the message count and the conversation excerpt for the preview pane
/// out of parsed history (at most 4 snippets, each at most 180 characters).
#[must_use]
pub fn extract_summary_details(items: &[HistoryItem]) -> (usize, Vec<SessionSnippet>) {
    let mut messages = Vec::new();
    for item in items {
        let HistoryItem::Message(message) = item else {
            continue;
        };
        let is_user = match message.role {
            Role::User | Role::Shell => true,
            Role::Assistant => false,
            Role::Error | Role::System => continue,
        };
        let flat = message
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if flat.is_empty() {
            continue;
        }
        let text = if message.role == Role::Shell {
            format!("! {flat}")
        } else {
            flat
        };
        let clipped: String = text.chars().take(180).collect();
        let text = if text.chars().count() > 180 {
            format!("{clipped}…")
        } else {
            clipped
        };
        messages.push(SessionSnippet { is_user, text });
    }
    let count = messages.len();
    if count <= 4 {
        return (count, messages);
    }
    let tail = messages.split_off(count - 2);
    let mut head: Vec<SessionSnippet> = messages.into_iter().take(2).collect();
    head.extend(tail);
    (count, head)
}

/// Pick the most recently updated session under the project matching rules —
/// used by `--continue` (so a moved project directory can still be continued).
#[must_use]
pub fn latest_for_project<'a>(
    sessions: &'a [SessionSummary],
    project_id: &str,
    project_name: &str,
    cwd: &str,
) -> Option<&'a Path> {
    sessions
        .iter()
        .filter(|entry| entry.matches_project(project_id, project_name, cwd))
        .min_by(|a, b| a.updated_secs.cmp(&b.updated_secs))
        .map(|entry| entry.path.as_path())
}

/// The most recently updated session recorded in `cwd` — the `--continue`
/// choice (`docs/cli/cli.md`): among rows whose recorded cwd matches verbatim,
/// take the smallest `updated_secs` (age is seconds *ago*, frozen at scan time)
/// — the picker's `Cwd` filter, with the recorder's `Path::display` formatting
/// on both sides. `None` when no session was recorded here.
#[must_use]
pub fn latest_for_cwd<'a>(sessions: &'a [SessionSummary], cwd: &str) -> Option<&'a Path> {
    sessions
        .iter()
        .filter(|entry| entry.cwd == cwd)
        .min_by(|a, b| a.updated_secs.cmp(&b.updated_secs))
        .map(|entry| entry.path.as_path())
}

/// Path of a rollout relative to the sessions root:
/// `YYYY/MM/DD/rollout-YYYY-MM-DDThh-mm-ss-{id}.jsonl` — the upstream layout,
/// with `-` instead of `:` in the time so the name is safe on every
/// filesystem. `date`/`time` come from the boundary's clock.
#[must_use]
pub fn rollout_rel_path(date: (i32, u32, u32), time: (u32, u32, u32), id: &str) -> PathBuf {
    let (year, month, day) = date;
    let (hour, minute, second) = time;
    let dir = PathBuf::from(format!("{year:04}"))
        .join(format!("{month:02}"))
        .join(format!("{day:02}"));
    let stamp = format!("{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}");
    dir.join(format!("rollout-{stamp}-{id}.jsonl"))
}

/// Serialize an automatic session-title record (a JSONL sidecar row).
#[must_use]
pub fn title_line(title: &str, stamp: &str) -> String {
    let record = LineRecord {
        timestamp: stamp.to_string(),
        item: ItemRecord::Title(TitleRecord {
            title: title.to_string(),
        }),
    };
    serde_json::to_string(&record).unwrap_or_default()
}

/// Read the newest session title out of rollout text (the latest `title`
/// record wins).
#[must_use]
pub fn parse_title(text: &str) -> Option<String> {
    for raw in text.lines().rev() {
        let parsed = match serde_json::from_str::<LineRecord>(raw.trim()) {
            Ok(record) => record.item,
            Err(_) => continue,
        };
        if let ItemRecord::Title(title) = parsed {
            let cleaned = clean_generated_title(&title.title);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

/// Append one session-title record to an existing rollout, avoiding a rewrite
/// of the whole file.
pub fn append_session_title(path: &Path, title: &str, stamp: &str) -> std::io::Result<()> {
    let cleaned = clean_generated_title(title);
    if cleaned.is_empty() {
        return Ok(());
    }
    let row = title_line(&cleaned, stamp);
    if row.is_empty() {
        return Ok(());
    }
    // ONE write, not `writeln!`: the recorder appends to the same rollout from
    // the turn thread, and `write_fmt` can issue several `write` calls (the row,
    // then the newline). With `O_APPEND` each call lands at end-of-file, so the
    // recorder's line could slip between the row and its newline — producing a
    // line with trailing characters that no reader can parse (caught by
    // `tests/headless.rs`). A single `write_all` under `O_APPEND` is atomic.
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    let mut bytes = row.into_bytes();
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    Ok(())
}

/// Pull the first turn's user input and assistant reply out of history (each
/// clipped to 400 characters for title generation).
#[must_use]
pub fn first_turn_texts(items: &[HistoryItem]) -> Option<(String, String)> {
    let user = items.iter().find_map(|item| match item {
        HistoryItem::Message(m) if m.role == Role::User && !m.text.trim().is_empty() => {
            Some(clip_chars(m.text.trim(), 400))
        }
        HistoryItem::Message(m) if m.role == Role::Shell && !m.text.trim().is_empty() => {
            Some(clip_chars(&format!("! {}", m.text.trim()), 400))
        }
        _ => None,
    })?;
    let assistant = items
        .iter()
        .find_map(|item| match item {
            HistoryItem::Message(m) if m.role == Role::Assistant && !m.text.trim().is_empty() => {
                Some(clip_chars(m.text.trim(), 400))
            }
            _ => None,
        })
        .unwrap_or_default();
    Some((user, assistant))
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Sanitize a model-produced title: drop surrounding quotes, newlines and
/// Markdown prefixes, and squeeze it onto a single-line topic.
#[must_use]
pub fn clean_generated_title(raw: &str) -> String {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let stripped = first_line
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’'))
        .trim_start_matches(|c: char| matches!(c, '#' | '-' | '*' | '>') || c.is_whitespace())
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`'))
        .trim();
    if stripped.is_empty() {
        String::new()
    } else {
        title_of(stripped)
    }
}

/// Generate a short session title in the background with the current model
/// config (no tools, no disk writes — a pure reasoning round trip).
#[must_use]
pub fn summarize_session_title(
    cfg: &zeroth_providers::config::ModelConfig,
    user_text: &str,
    assistant_text: &str,
    cancel: &crate::stream::CancelToken,
) -> Option<String> {
    let user_clip = clip_chars(user_text.trim(), 400);
    if user_clip.is_empty() {
        return None;
    }
    let assistant_clip = clip_chars(assistant_text.trim(), 400);
    let prompt = if assistant_clip.is_empty() {
        format!("User: {user_clip}")
    } else {
        format!("User: {user_clip}\nAssistant: {assistant_clip}")
    };
    let messages = vec![
        zeroth_providers::wire::ChatMessage::system(
            "Summarize the conversation topic into a concise title (max 8 words, same language as the user, no quotes, no markdown). Output ONLY the title.",
        ),
        zeroth_providers::wire::ChatMessage::user(prompt),
    ];
    let client = zeroth_providers::openai::OpenAiClient::new(cfg.clone());
    let outcome = client.stream_chat(messages, cancel, |_| {}).ok()?;
    let cleaned = clean_generated_title(&outcome.text.response);
    (!cleaned.is_empty()).then_some(cleaned)
}

#[cfg(test)]
mod tests;
