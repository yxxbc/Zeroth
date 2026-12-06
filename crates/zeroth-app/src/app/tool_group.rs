//! Collapsed read/search runs (`docs/ui/tool-groups.md`). In the non-verbose
//! tool view a consecutive batch of reads, searches and listings occupies a
//! single cell: while the batch is live it reads
//! `● Reading 2 files, listing 1 directory…`, and when the batch finishes it
//! becomes `Read 2 files, listed 1 directory (ctrl+o to expand)`.
//!
//! Grouping follows the **history** — the same way the parallel MCP run works
//! (`docs/tools/mcp.md`) — so restoring scrollback and any later rebuild reach
//! the identical result. [`group_run`] locates a group at its head; the group
//! still collecting calls has not reached scrollback yet, so it is the history
//! from [`App::tool_group_range`]'s start onward, kept by the commit path until
//! an item outside the run shows up.

use std::collections::{HashSet, VecDeque};
use std::ops::Range;
use std::time::Duration;

use super::{App, HistoryItem, PathDisplay, ToolCall, ToolDraft, ToolStatus};
use zeroth_fs::read_only::ReadKind;

/// How long one call's value may occupy the open group's `⎿` row before the
/// next call's value takes its place; the reference calls this
/// `MIN_HINT_DISPLAY_MS`. A parallel read batch often finishes within a few
/// milliseconds, and a row pinned to the newest call would only ever show the
/// final value (`docs/ui/tool-groups.md`, *The hint row*).
pub const GROUP_HINT_HOLD: Duration = Duration::from_millis(700);

/// The clause a call contributes to a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupKind {
    /// A search such as `grep`, `rg` or `find`.
    Search,
    /// A file read: the `read` tool, `cat`, `head`, and the like.
    Read,
    /// A directory listing: `ls`, `tree`, `du`.
    List,
    /// A `write`/`edit` touching a file inside a session's scratchpad. The
    /// reference folds such scratch work too
    /// (`docs/ui/tool-groups.md`, *Scratchpad edits*).
    ScratchpadEdit,
}

impl From<ReadKind> for GroupKind {
    fn from(kind: ReadKind) -> Self {
        if kind == ReadKind::Search {
            Self::Search
        } else if kind == ReadKind::List {
            Self::List
        } else {
            Self::Read
        }
    }
}

/// The clause a call would contribute, or `None` when it never joins a group.
/// Excluded are: anything that is not a `Read`; a `Bash` command that does
/// more than read ([`zeroth_fs::read_only::read_kind`]); a scratchpad
/// `Write`/`Edit` test ([`PathDisplay::in_scratchpad`]); a user-issued `!`
/// command; a backgrounded command, whose cell represents the process it left
/// running; and an **image** read, whose cell is the picture printed beneath
/// it (`docs/ui/images.md`) and which would draw nothing once folded into a
/// group's line.
#[must_use]
pub fn group_kind(tool: &ToolCall, paths: &PathDisplay) -> Option<GroupKind> {
    if tool.shell {
        return None;
    }
    let name = tool.name.as_str();
    if name == "Bash" {
        if backgrounds(tool) {
            return None;
        }
        return zeroth_fs::read_only::read_kind(&tool.args).map(GroupKind::from);
    }
    if name == "Read" {
        return if zeroth_tools::is_image_path(&tool.args) {
            None
        } else {
            Some(GroupKind::Read)
        };
    }
    if name == "Grep" {
        return Some(GroupKind::Search);
    }
    if name == "Glob" {
        return Some(GroupKind::List);
    }
    if matches!(name, "Write" | "Edit") && paths.in_scratchpad(&tool.args) {
        return Some(GroupKind::ScratchpadEdit);
    }
    None
}

/// The count of lines a scratchpad edit added and removed, shown in its
/// clause as `+55 -2`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditLines {
    /// Number of lines added.
    pub added: usize,
    /// Number of lines removed.
    pub removed: usize,
}

impl std::ops::AddAssign for EditLines {
    fn add_assign(&mut self, other: Self) {
        self.added += other.added;
        self.removed += other.removed;
    }
}

/// Extracts an edit's line delta from the first line of a **resolved**
/// `write`/`edit` cell (`llm::tools::write_report`/`update_report`). The
/// formats are `Wrote {N} lines to …` for a fresh file, `Updated … (+A -D)`
/// for a rewrite or edit, and the older `Created … ({N} lines)` found in
/// previous rollouts. `No changes to …`, errors and unrelated output yield
/// nothing.
#[must_use]
pub fn edit_lines(tool: &ToolCall) -> EditLines {
    let head = tool.output.lines().next().unwrap_or_default();
    let value = |text: &str| text.parse::<usize>().ok();

    if let Some(rest) = head.strip_prefix("Wrote ")
        && let Some(added) = rest.split(' ').next().and_then(value)
    {
        return EditLines { added, removed: 0 };
    }
    if head.starts_with("Updated ")
        && let Some(open) = head.rfind("(+")
        && let Some((added, removed)) = head[open + 2..]
            .strip_suffix(')')
            .and_then(|pair| pair.split_once(" -"))
        && let (Some(added), Some(removed)) = (value(added), value(removed))
    {
        return EditLines { added, removed };
    }
    if head.starts_with("Created ")
        && let Some(open) = head.rfind(" (")
        && let Some(added) = head[open + 2..].split(' ').next().and_then(value)
    {
        return EditLines { added, removed: 0 };
    }
    EditLines::default()
}

/// Forecasts how many lines a scratchpad edit that has **not run** will add.
/// Only a `write` has a forecast: its content comes from the `draft` that
/// streamed it when available, otherwise from its verbatim arguments. An
/// `edit` contributes nothing because only executing it reveals its diff.
#[must_use]
pub fn pending_edit_lines(tool: &ToolCall, draft: Option<&str>) -> EditLines {
    if tool.name != "Write" {
        return EditLines::default();
    }
    let content_lines = |content: &str| content.lines().count();
    let added = match draft {
        Some(content) => content_lines(content),
        None => match tool.arguments.as_deref() {
            Some(raw) => zeroth_tools::parse_args::<zeroth_tools::WriteArgs>(raw)
                .map_or(0, |args| content_lines(&args.content)),
            None => 0,
        },
    };
    EditLines { added, removed: 0 }
}

/// Whether a `bash` call backgrounds its command: its arguments carry
/// `wait: 0`, or the legacy `run_in_background: true`. (A trailing `&` is
/// rejected by the command classifier on its own.)
fn backgrounds(tool: &ToolCall) -> bool {
    match tool.arguments.as_deref() {
        Some(raw) => zeroth_tools::parse_args::<zeroth_tools::BashArgs>(raw)
            .ok()
            .is_some_and(|args| args.explicit_background()),
        None => false,
    }
}

/// Whether a **resolved** record earns a place in a group. That means a
/// successful call of a group kind, or a grep/rg no-match exit that was
/// recognised as such. Real execution errors keep a visible cell of their
/// own, as do calls that were refused, blocked, interrupted, never ran, never
/// finished, or were handed to the background.
///
/// A scratchpad edit counts only after it **succeeded**. A failed or refused
/// one never happened, so it keeps its red cell and the line's "made N edits"
/// remains truthful.
#[must_use]
pub fn is_group_member(tool: &ToolCall, paths: &PathDisplay) -> bool {
    let kind = group_kind(tool, paths);
    if kind.is_none() {
        return false;
    }
    if kind == Some(GroupKind::ScratchpadEdit) {
        return tool.status == ToolStatus::Ok;
    }
    match tool.status {
        ToolStatus::Ok => true,
        ToolStatus::Failed => {
            // A recognised grep/rg "nothing found" exit is a normal search
            // result; genuine execution failures keep their visible cell.
            let blank = tool.output.is_empty()
                || tool
                    .output
                    .strip_prefix("Exit code: 1")
                    .is_some_and(|body| body.trim().is_empty());
            let acceptable_kind = matches!(
                tool.run.error_kind,
                None | Some(zeroth_kernel::stream::ToolErrorKind::ToolError)
            );
            tool.name == "Bash"
                && tool.context_output.is_none()
                && tool.run.exit_code == Some(1)
                && acceptable_kind
                && blank
                && zeroth_fs::read_only::search_words(&tool.args).is_some()
        }
        ToolStatus::Waiting | ToolStatus::Running | ToolStatus::Backgrounded => false,
    }
}

/// Whether `item` is transparent to a group run: a task call and a cell-less
/// hook note leave no inline cell, while a thought emitted during the group
/// belongs to the run the line represents instead of ending it (it appears
/// only in the Ctrl+O transcript — `docs/ui/tool-groups.md`, *Thoughts*). A
/// hook note that carries the hooks' own cell is a cell in its own right
/// (`docs/tools/hooks.md`, *The hook-run cell*), so a group stops there.
fn passes_through(item: &HistoryItem) -> bool {
    if matches!(item, HistoryItem::TaskCall(_) | HistoryItem::Reasoning(_)) {
        return true;
    }
    matches!(item, HistoryItem::HookNote(note) if !note.has_cell())
}

/// Measures the group that `items` starts with, as the number of items it
/// spans. The span runs from its first member across members and pass-through
/// items until the first item that is neither: a reply, an unrelated call, a
/// refused read, a user message, the end of the turn. `None` is returned when
/// `items` does not begin with a member. A single read forms a group of one.
#[must_use]
pub fn group_run(items: &[HistoryItem], paths: &PathDisplay) -> Option<usize> {
    let HistoryItem::Tool(first) = items.first()? else {
        return None;
    };
    if !is_group_member(first, paths) {
        return None;
    }
    let span = items
        .iter()
        .take_while(|item| match item {
            HistoryItem::Tool(tool) => is_group_member(tool, paths),
            other => passes_through(other),
        })
        .count();
    Some(span)
}

/// Locates the start of the member run at the end of the history — the group
/// that a turn in flight would be holding. Returns `None` unless the history
/// ends in such a run (only members and pass-through items appear since the
/// last item that is neither).
fn trailing_group_start(history: &[HistoryItem], paths: &PathDisplay) -> Option<usize> {
    let joins =
        |item: &HistoryItem| matches!(item, HistoryItem::Tool(tool) if is_group_member(tool, paths));
    let begin = match history
        .iter()
        .rposition(|item| !joins(item) && !passes_through(item))
    {
        Some(breaker) => breaker + 1,
        None => 0,
    };
    history[begin..]
        .iter()
        .position(|item| joins(item))
        .map(|offset| begin + offset)
}

/// A group's tally: searches, files read, listings, scratchpad edits, and the
/// line delta of those edits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GroupCounts {
    /// Search calls — not the count of expressions inside each command.
    pub searches: usize,
    /// Files read. Each `Read` path counts once no matter how often it was
    /// read; every reading command adds one (its files are not named by the
    /// words).
    pub reads: usize,
    /// Listing commands.
    pub lists: usize,
    /// Scratchpad edits. Every `write`/`edit` call counts, matching the
    /// reference's "scratchpad edits".
    pub edits: usize,
    /// The added and removed lines of those edits.
    pub lines: EditLines,
}

impl GroupCounts {
    /// Whether every counter is zero.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.searches == 0 && self.reads == 0 && self.lists == 0 && self.edits == 0
    }

    /// Adds one more scratchpad edit — for example a `write` the model is
    /// still producing, which no call holds yet — together with its line
    /// delta.
    pub fn add_edit(&mut self, lines: EditLines) {
        self.edits += 1;
        self.lines += lines;
    }
}

/// Tallies `calls` according to [`group_kind`]; calls of no kind contribute
/// nothing. A scratchpad edit's lines are added once it has **resolved**
/// ([`edit_lines`]). An edit that is still queued or running is counted as an
/// edit, but its pending lines are left to the caller
/// ([`pending_edit_lines`]), because only the caller knows the draft that may
/// carry them.
#[must_use]
pub fn group_counts<'a>(
    calls: impl IntoIterator<Item = &'a ToolCall>,
    paths: &PathDisplay,
) -> GroupCounts {
    let mut counts = GroupCounts::default();
    let mut seen_reads: HashSet<&str> = HashSet::new();
    for call in calls {
        match group_kind(call, paths) {
            Some(GroupKind::Search) => counts.searches += 1,
            Some(GroupKind::List) => counts.lists += 1,
            Some(GroupKind::Read) => {
                let repeated = call.name == "Read" && !seen_reads.insert(call.args.as_str());
                if !repeated {
                    counts.reads += 1;
                }
            }
            Some(GroupKind::ScratchpadEdit) => {
                counts.edits += 1;
                if call.status == ToolStatus::Ok {
                    counts.lines += edit_lines(call);
                }
            }
            None => {}
        }
    }
    counts
}

/// The front of a live tool queue that joins the open group: every call up to
/// the first one of another kind. That first call keeps its own cell and, when
/// it starts, closes the group.
pub fn leading_group_calls<'a>(
    queue: &'a VecDeque<ToolCall>,
    paths: &'a PathDisplay,
) -> impl Iterator<Item = &'a ToolCall> {
    queue
        .iter()
        .take_while(move |tool| group_kind(tool, paths).is_some())
}

/// Which call of the open group owns its `⎿` row, and from when. Advanced by
/// [`App::advance_group_hint`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct GroupHint {
    /// The displayed value, as an index into [`App::group_hint_items`].
    shown: usize,
    /// The frame clock's value when that value went up; `None` until a tick
    /// has observed the row.
    since: Option<Duration>,
}

/// One value that can appear on the open group's `⎿` row
/// ([`App::group_hint_items`]).
#[derive(Debug, Clone, Copy)]
pub enum GroupHintItem<'a> {
    /// A call inside the group, or one at the head of the live queue.
    Call(&'a ToolCall),
    /// A scratchpad `write` the model is still generating, with its path
    /// ([`App::is_group_draft`]).
    Draft(&'a ToolDraft),
}

impl<'a> GroupHintItem<'a> {
    /// What the value concerns: a call's summary (a path or a command), or a
    /// draft's path.
    #[must_use]
    pub fn target(&self) -> &'a str {
        match self {
            Self::Call(tool) => &tool.args,
            Self::Draft(draft) => draft.path().unwrap_or_default(),
        }
    }
}

/// Where a just-resolved call goes ([`App::place_resolved_tool`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolPlacement {
    /// It joined the open group, so nothing reaches scrollback until the
    /// group closes.
    Held,
    /// It becomes a cell of its own — after the group it closed, if it closed
    /// one. `closed` is the held history range that must be committed first.
    Commit { closed: Option<Range<usize>> },
}

impl App {
    /// Decides where the just-resolved call — the last record in the history —
    /// goes. Every resolution (`ToolEnd`, a rejection, an answer, a background
    /// launch) runs this before committing (`docs/ui/tool-groups.md`). A group
    /// member is **held** in the open group, which opens at the member if none
    /// exists; any other call closes the open group before itself. Nothing is
    /// ever held while **Verbose output** is on.
    pub fn place_resolved_tool(&mut self) -> ToolPlacement {
        let len = self.conversation.history.len();
        let member = matches!(
            self.conversation.history.last(),
            Some(HistoryItem::Tool(tool)) if is_group_member(tool, &self.path_display)
        );
        if member && !self.settings.verbose {
            self.tool_group.get_or_insert(len - 1);
            return ToolPlacement::Held;
        }

        let end = if member { len } else { len.saturating_sub(1) };
        let closed = self
            .tool_group
            .take()
            .map(|start| start..end)
            .filter(|range| !range.is_empty());
        if closed.is_some() {
            self.group_hint = GroupHint::default();
        }
        ToolPlacement::Commit { closed }
    }

    /// Closes the open group and returns the history range it held, so the
    /// boundary can commit it; `None` when no group is open. This runs
    /// whenever something outside the group is about to reach scrollback: a
    /// reply, a call of another kind, a steered message, a notice, or the end
    /// of the turn.
    pub fn close_tool_group(&mut self) -> Option<Range<usize>> {
        let start = match self.tool_group.take() {
            Some(start) => start,
            None => return None,
        };
        self.group_hint = GroupHint::default();
        let range = start..self.conversation.history.len();
        if range.is_empty() {
            None
        } else {
            Some(range)
        }
    }

    /// The history range the open group holds: recorded, but absent from
    /// scrollback and omitted by every rebuild while the strip shows it.
    /// `None` when no group is open.
    #[must_use]
    pub fn tool_group_range(&self) -> Option<Range<usize>> {
        let len = self.conversation.history.len();
        self.tool_group.map(|start| start.min(len)..len)
    }

    /// Releases the open group without committing it. The rebuild that follows
    /// renders the history it held — used when **Verbose output** flips, or
    /// the conversation is cleared or rewound.
    pub(super) fn drop_tool_group(&mut self) {
        self.tool_group = None;
        self.group_hint = GroupHint::default();
    }

    /// Takes over the reads a running turn already committed as separate
    /// cells when **Verbose output** is switched off mid-turn. The rebuild
    /// that the switch triggers paints them as the open group, and the next
    /// read joins them, so a later rebuild draws the single line scrollback
    /// will show — never one line for the reads before the switch and another
    /// for those after it.
    ///
    /// Nothing is held between turns (a rebuild can draw a settled run's line
    /// by itself), nor after the run has been ended by reply text, by a
    /// different kind of call that is running or being written (a scratchpad
    /// write counts as part of the run), or by a subagent launch.
    pub(super) fn hold_trailing_group(&mut self) {
        let streamed = self
            .streaming_text()
            .is_some_and(|text| !text.trim().is_empty());
        let foreign_queued = self
            .turn
            .tool_queue
            .front()
            .is_some_and(|tool| group_kind(tool, &self.path_display).is_none());
        let interrupted =
            streamed || foreign_queued || self.draft_ends_group() || self.agent_group().is_some();
        if self.settings.verbose || !self.is_streaming() || self.tool_group.is_some() || interrupted
        {
            return;
        }

        self.tool_group = trailing_group_start(&self.conversation.history, &self.path_display);
        // The row points at the newest of them; earlier ones were cells.
        let held = self.group_hint_items(false).len();
        self.group_hint = GroupHint {
            shown: held.saturating_sub(1),
            since: None,
        };
    }

    /// The open group's values in arrival order: the calls it holds, then the
    /// started reads leading the live queue, then the scratchpad writes still
    /// being generated ([`group_drafts`](App::group_drafts)). These are all the
    /// values the `⎿` row steps through, preceded by the batch's first call
    /// when it is about to run. With `with_queue` false only the held calls
    /// are returned — the permission prompt's still frame, where the call
    /// being asked about has its own cell. Empty while **Verbose output** is
    /// on.
    #[must_use]
    pub fn group_hint_items(&self, with_queue: bool) -> Vec<GroupHintItem<'_>> {
        if self.settings.verbose {
            return Vec::new();
        }

        let mut items: Vec<GroupHintItem<'_>> = Vec::new();
        if let Some(range) = self.tool_group_range() {
            items.extend(
                self.conversation.history[range]
                    .iter()
                    .filter_map(|item| match item {
                        HistoryItem::Tool(tool) if is_group_member(tool, &self.path_display) => {
                            Some(GroupHintItem::Call(tool))
                        }
                        _ => None,
                    }),
            );
        }
        if !with_queue {
            return items;
        }

        let leading: Vec<&ToolCall> =
            leading_group_calls(&self.turn.tool_queue, &self.path_display).collect();
        let started = leading
            .iter()
            .take_while(|tool| tool.status == ToolStatus::Running)
            .count();
        items.extend(leading[..started].iter().map(|tool| GroupHintItem::Call(tool)));
        items.extend(self.group_drafts().map(GroupHintItem::Draft));
        if items.is_empty()
            && let Some(first) = leading.first()
        {
            items.push(GroupHintItem::Call(first));
        }
        items
    }

    /// The value currently on the open group's `⎿` row: whichever one
    /// [`advance_group_hint`](App::advance_group_hint) has moved to among
    /// [`group_hint_items`](App::group_hint_items). `None` when there is no
    /// group to show.
    #[must_use]
    pub fn group_hint(&self, with_queue: bool) -> Option<GroupHintItem<'_>> {
        let items = self.group_hint_items(with_queue);
        let index = self.group_hint.shown.min(items.len().checked_sub(1)?);
        items.get(index).copied()
    }

    /// Whether `draft` — a `write` still being generated — belongs to the
    /// open group instead of having a cell of its own. That is true for a
    /// write into a session's scratchpad once its path is known, with
    /// **Verbose output** off (`docs/ui/tool-groups.md`, *Scratchpad edits*).
    #[must_use]
    pub fn is_group_draft(&self, draft: &ToolDraft) -> bool {
        !self.settings.verbose
            && draft
                .path()
                .is_some_and(|path| self.path_display.in_scratchpad(path))
    }

    /// The still-generating writes that belong to the group
    /// ([`is_group_draft`](App::is_group_draft)), in the order each was
    /// opened.
    pub fn group_drafts(&self) -> impl Iterator<Item = &ToolDraft> {
        self.turn
            .tool_drafts
            .previews()
            .filter(|draft| self.is_group_draft(draft))
    }

    /// Whether a still-generating write ends the open group: one whose path is
    /// known and falls outside every scratchpad. While the path is unknown
    /// there is no telling where it writes, so the group stays open over its
    /// cell (`docs/ui/tool-groups.md`, *Scratchpad edits*).
    #[must_use]
    pub fn draft_ends_group(&self) -> bool {
        self.turn.tool_drafts.previews().any(|draft| match draft.path() {
            Some(path) => !self.path_display.in_scratchpad(path),
            None => false,
        })
    }

    /// Advances the open group's `⎿` row by the boundary's frame clock `now`
    /// (injected before each draw, next to [`set_pulse`](App::set_pulse)).
    /// After the current call has held the row for [`GROUP_HINT_HOLD`], the
    /// next call that ran takes over — one move per hold and in run order, so
    /// a batch resolving inside one frame still shows each value rather than
    /// only the last. (The reference throttles the row instead, losing a value
    /// that arrives during a hold.) With nothing to show, the row resets so
    /// the next group begins at its own first call.
    pub fn advance_group_hint(&mut self, now: Duration) {
        let reached = self.group_hint_items(true).len();
        let Some(last) = reached.checked_sub(1) else {
            self.group_hint = GroupHint::default();
            return;
        };

        let hint = &mut self.group_hint;
        hint.shown = hint.shown.min(last);
        let since = *hint.since.get_or_insert(now);
        if hint.shown < last && now.saturating_sub(since) >= GROUP_HINT_HOLD {
            hint.shown += 1;
            hint.since = Some(now);
        }
    }
}
