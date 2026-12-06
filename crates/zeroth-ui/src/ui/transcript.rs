//! The Ctrl+O transcript overlay, plus the incremental cache that feeds it.
//!
//! [`TranscriptCache`] freezes the already-rendered prefix, one entry per
//! history item, so opening the overlay on a long session costs O(viewport)
//! rather than O(history). See `docs/ui/tool-view-performance.md`.

use super::agent::{AgentCellView, agent_cell_lines, agent_group_full_lines};
use super::cached_lines::CachedLines;
use super::conversation::is_shell_header;
use super::file_cell::draft_cell_lines;
use super::hook_cell::hook_report_full_lines;
use super::message::{compaction_full_lines, hook_note_lines, user_stamp_lines};
use super::reasoning::{reasoning_full_lines, reasoning_live_full_lines};
use super::theme::*;
use super::tool::tool_full_lines;
use super::wrap::cols;
use super::*;

/// The full conversation transcript the tool-output view shows: the startup
/// banner first (`docs/ui/header.md` — the overlay mirrors inline scrollback,
/// which also opens with it), then every user/assistant/error message and every
/// tool call's complete output in the order they happened (taken straight from
/// `App::conversation`), and finally the live tail — an in-progress reply, a
/// running tool, or both. Items are separated by a blank line, and tools appear
/// *expanded* (the inline view collapses them). Empty input yields the banner
/// over one placeholder row.
///
/// Only a **user** message gets a wall-clock stamp: dim, right-aligned on its
/// own row beneath the text (`user_stamp_lines`), and the **only** stamp shown
/// anywhere. AI replies, tools and turn summaries record one but never display
/// it; the inline view displays none at all — see `docs/ui/timestamps.md`.
#[must_use]
pub fn transcript_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    walk_transcript(app, width).0
}

/// Where the backtrack preview's highlighted user message sits in
/// [`transcript_lines`]' output, as a row range — the target
/// [`backtrack_scroll`] brings into view; `None` when no preview is active.
/// Produced by the same walk that applies the highlight (`walk_transcript`), so
/// styling and offsets cannot drift. See `docs/input/backtrack.md`.
#[must_use]
pub fn transcript_selection(app: &App, width: u16) -> Option<Range<usize>> {
    walk_transcript(app, width).1
}

/// The one transcript walk shared by [`transcript_lines`] and
/// [`transcript_selection`]: a fresh [`TranscriptCache`], refreshed once. The
/// incremental build *is* the transcript implementation — there is no second
/// code path, so cached and from-scratch renders cannot disagree. The draw loop
/// holds onto a long-lived cache instead of paying for this full rebuild.
fn walk_transcript(app: &App, width: u16) -> (Vec<Line<'static>>, Option<Range<usize>>) {
    let mut cache = TranscriptCache::new();
    cache.refresh(app, width);
    let total = cache.store.len();
    (cache.store.owned_range(0..total), cache.selection)
}

/// One committed history item's rows, **expanded** exactly as the Ctrl+O
/// transcript draws it — what the full-screen mode's click-to-expand produces
/// (`docs/ui/full-screen.md`): a tool's entire output, a thought's whole chain,
/// a group's members, a compaction's summary. The trailing spacer is part of
/// the result, so callers must not append another.
#[must_use]
pub fn expanded_item_lines(
    item: &HistoryItem,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    render_item(item, width, paths).0
}

/// Render a message item, returning its rows and, for a user message, the
/// number of rows the backtrack preview reverses.
fn message_item(
    m: &zeroth_model::types::Message,
    width: u16,
) -> (Vec<Line<'static>>, Option<usize>) {
    let mut rows = message_lines(m.role, &m.text, width);
    let user_rows = (m.role == Role::User).then_some(rows.len());
    if m.role == Role::User {
        rows.extend(user_stamp_lines(&m.timestamp, width));
    }
    (rows, user_rows)
}

/// One history item's transcript rows plus its trailing blank spacer (skipped
/// after a shell command's header, per `is_shell_header`, so the tool's `⎿`
/// output sits flush below it whether the tool is committed or still the live
/// tail — the overlay then shows the same exec cell the inline view does).
///
/// The `Option<usize>` is the message-row count for a **user** message (the span
/// Esc-Esc reverses; its timestamp line below stays normal — see
/// `docs/input/backtrack.md`), and `None` otherwise.
fn render_item(
    item: &HistoryItem,
    width: u16,
    paths: &PathDisplay,
) -> (Vec<Line<'static>>, Option<usize>) {
    let mut user_rows = None;
    let mut lines = Vec::new();
    match item {
        HistoryItem::Message(m) => {
            let (rows, span) = message_item(m, width);
            user_rows = span;
            lines.extend(rows);
        }
        HistoryItem::Tool(t) => lines.extend(tool_full_lines(t, width, paths)),
        // Task calls are invisible inline, but the transcript is the complete
        // record: expand one as an ordinary tool cell — `● TaskCreate(subject)`
        // over its `⎿` result (docs/tools/task-tools.md).
        HistoryItem::TaskCall(t) => {
            lines.extend(tool_full_lines(&t.as_tool_call(), width, paths));
        }
        HistoryItem::Summary(s) => lines.extend(summary_lines(s, width)),
        HistoryItem::Background(n) => lines.extend(background_notice_lines(n, width)),
        // The transcript expands a group into one `● Agent({description})` cell
        // per subagent — prompt, nested tool headers, response and the
        // Done/Interrupted footer (docs/agents/agent-tool.md) — where the inline
        // view keeps the collapsed tree cell.
        HistoryItem::AgentGroup(g) => lines.extend(agent_group_full_lines(g, width, paths)),
        HistoryItem::AgentNotice(n) => lines.extend(agent_notice_lines(n, width)),
        // Expanded with its summary body, unlike the inline collapsed marker
        // (docs/architecture/compact.md).
        HistoryItem::Compaction(c) => lines.extend(compaction_full_lines(c, width)),
        // Chain-of-thought lives here in full; inline it is one collapsed row
        // (docs/ui/thinking-stream.md).
        HistoryItem::Reasoning(r) => lines.extend(reasoning_full_lines(r, width)),
        // The expanded hook report: each hook that ran and what it said
        // (docs/tools/hooks.md *The hook-run cell*). Without a report, the note
        // keeps its label over the text the model read.
        HistoryItem::HookNote(n) => match n.report.as_ref() {
            Some(report) => lines.extend(hook_report_full_lines(report, width)),
            None => lines.extend(hook_note_lines(n, width)),
        },
    }
    // The transcript draws the same pictures as the inline view: reserved rows
    // are ordinary lines, so the overlay's paint stamps them exactly the way
    // scrollback's does (`docs/ui/images.md`).
    lines.extend(super::image::image_block_lines(item, width));
    if !is_shell_header(item) {
        lines.push(Line::default());
    }
    (lines, user_rows)
}

/// The Ctrl+O transcript for the **viewed agent's** session
/// (`docs/agents/agent-tool.md`), or `None` when no agent view is open (the
/// caller falls back to the main [`TranscriptCache`]). Contains the banner over
/// the agent's items — tools expanded like the main walk — plus its live tail:
/// the in-progress reply and the live tool queue. Built fresh each draw, since
/// one task's work bounds an agent transcript and the incremental cache is not
/// worth it there.
#[must_use]
pub fn agent_transcript_lines(app: &App, width: u16) -> Option<Vec<Line<'static>>> {
    let run = app.viewed_agent()?;
    let paths = app.path_display();
    let mut lines = header_lines_plain(app, width);
    lines.push(Line::default());
    let banner_rows = lines.len();
    for (position, item) in run.history.iter().enumerate() {
        if matches!(item, HistoryItem::Summary(_)) {
            lines.extend(super::status::review_turn_summary_lines(
                &run.history,
                position,
                width,
                paths,
            ));
            lines.push(Line::default());
            continue;
        }
        lines.extend(render_item(item, width, paths).0);
    }
    if let Some(text) = run.streaming.as_deref().filter(|text| !text.is_empty()) {
        lines.extend(message_lines(Role::Assistant, text, width));
        lines.push(Line::default());
    }
    // The agent's open thinking phase in full — the main tail's order, for the
    // same reason: the pager has no row budget, unlike the strip's windowed
    // block (`docs/ui/thinking-stream.md`, `docs/agents/agent-view-streaming.md`).
    if let Some(text) = run.reasoning() {
        lines.extend(reasoning_live_full_lines(text, width));
        lines.push(Line::default());
    }
    lines.extend(live_call_full_lines(
        &run.tool_queue,
        run.drafts(),
        width,
        paths,
    ));
    // What the user typed into this agent while it works: messages waiting for
    // its next-round boundary, and Tab follow-ups waiting for it to settle. Both
    // are included so the Ctrl+O view never hides a pending message — the main
    // tail's rule (`docs/input/queue.md`); a follow-up queued alone would
    // otherwise be invisible. `queued_lines` reads the viewed agent's own sets,
    // so this is that agent's backlog, not the session's.
    if !run.queued.is_empty() || !run.followups.is_empty() {
        lines.extend(queued_lines(app, width));
        lines.push(Line::default());
    }
    if lines.len() == banner_rows {
        lines.push(Line::from(Span::styled(
            TOOL_VIEW_EMPTY.to_string(),
            Style::new().fg(tool_dim_color()),
        )));
    }
    Some(lines)
}

/// The pager's scrolling-body height: screen height less the title and footer
/// chrome.
#[must_use]
pub fn tool_view_body_rows(screen_height: u16) -> usize {
    screen_height.saturating_sub(TOOL_VIEW_TITLE_ROWS + TOOL_VIEW_FOOTER_ROWS) as usize
}

/// The largest scroll offset for a transcript of `line_count` rows — content
/// height minus the body window, so the final line can reach the bottom but not
/// go past it. Pure over the count, letting callers clamp against a cached build
/// (see [`TranscriptCache`]) rather than rebuilding the transcript.
#[must_use]
pub fn tool_view_max_scroll_for(line_count: usize, screen_height: u16) -> usize {
    line_count.saturating_sub(tool_view_body_rows(screen_height))
}

/// The largest transcript scroll offset on a `screen_height`-row screen.
/// Convenience over [`tool_view_max_scroll_for`] that builds the transcript
/// itself; the draw loop reuses [`TranscriptCache`] instead.
#[must_use]
pub fn tool_view_max_scroll(app: &App, width: u16, screen_height: u16) -> usize {
    let rows = transcript_lines(app, width).len();
    tool_view_max_scroll_for(rows, screen_height)
}

/// Caches the Ctrl+O transcript **incrementally**: opening the overlay,
/// scrolling it, and following a live stream beneath it then avoid re-rendering
/// history. That walk is O(history) and — with real grammar highlighting over
/// every expanded tool cell — took hundreds of milliseconds on a large resumed
/// session (the old open re-highlighted all of it onto a blank alt screen). The
/// event loop owns it like [`StreamRender`]; it is **retained across close**
/// (reopening costs O(live tail)) and pre-warmed at the boundary ([`warm`]), so
/// opening renders nothing.
///
/// Committed items are immutable and history only grows; every other mutation
/// (`/clear`, a `/resume` load, a backtrack truncation, an interrupt-undo pop)
/// bumps [`App::conversation`]. So `(generation, width)` exactly pins the
/// **frozen prefix**: the first `prefix_rows` rows hold the banner chrome plus
/// every committed item rendered once (`render_item`). Every refresh chops the
/// volatile tail (in-progress reply, live tools, queued backlog) off the end and
/// re-renders only that. The Esc-Esc backtrack highlight — REVERSED rows
/// *inside* the prefix — is an in-place style diff
/// (`Self::restyle_selection`), never a re-render. The signature check
/// short-circuits refreshes while nothing changed, making a scroll keypress
/// O(viewport). Rows use compact text/style storage; only the visible viewport
/// expands into ratatui lines when the pager paints.
///
/// [`warm`]: Self::warm
#[derive(Default)]
pub struct TranscriptCache {
    /// Pins the frozen prefix: `(history generation, width, session cwd)`. Any
    /// mismatch invalidates every rendered item, since the cwd feeds the banner
    /// above them. `None` before the first build.
    pub(super) key: Option<FrozenKey>,
    fingerprint: Option<TranscriptSig>,
    /// The full transcript in compact form. The pager expands just its visible
    /// window; text and styles are stored once.
    store: CachedLines,
    /// Filled only by the explicit whole-transcript `lines` accessor; the
    /// interactive pager never populates this compatibility view.
    pub(super) expanded: Option<Vec<Line<'static>>>,
    /// Banner chrome rows at the top of `store` (the empty-transcript
    /// placeholder keys on there being nothing beyond the banner).
    banner_rows: usize,
    /// End of the frozen prefix in `store`; the live tail is rebuilt above it.
    prefix_rows: usize,
    /// One entry per rendered history item: its row count (for selection
    /// offsets) and, for a user message, the reversible message-row span used by
    /// the backtrack preview ([`render_item`]).
    rendered: Vec<RenderedItem>,
    /// The frozen rows currently carrying the backtrack preview's REVERSED
    /// styling, so a selection step undoes exactly what it applied.
    highlighted: Option<Range<usize>>,
    pub(super) selection: Option<Range<usize>>,
    /// Test-only: refreshes that did rebuild work — lets a test prove a scroll
    /// (unchanged signature) is a cache hit, not a rebuild.
    #[cfg(test)]
    pub(super) builds: usize,
    /// Test-only: history items rendered, ever — lets a test prove the frozen
    /// prefix is reused rather than re-rendered.
    #[cfg(test)]
    pub(super) item_renders: usize,
}

/// What pins [`TranscriptCache`]'s frozen prefix — see the struct docs.
#[derive(PartialEq, Eq)]
pub(super) struct FrozenKey {
    generation: u64,
    pub(super) width: u16,
    pub(super) cwd: Option<String>,
    /// The theme the rows were painted in. A `/theme` switch re-renders every
    /// frozen item, because colours are baked into the rows
    /// (`docs/ui/theme.md`).
    theme: zeroth_app::app::Theme,
}

/// One rendered history item's shape inside the frozen prefix.
struct RenderedItem {
    /// Rows occupied by the item (message + stamp + spacer, or an expanded
    /// tool cell).
    pub(super) rows: usize,
    /// `Some(message-row count)` for a user message — the span the backtrack
    /// preview reverses; `None` otherwise.
    user_rows: Option<usize>,
}

/// The cheap fingerprint of every input to a [`TranscriptCache`] refresh. The
/// struct docs explain why lengths suffice: history is append-only, and the
/// generation catches every non-append mutation (a same-length replace after an
/// interrupt-undo pop would fool lengths alone).
#[derive(PartialEq, Eq)]
struct TranscriptSig {
    generation: u64,
    /// The active theme, because row colours depend on it (`docs/ui/theme.md`).
    theme: zeroth_app::app::Theme,
    pub(super) width: u16,
    history_len: usize,
    /// Display length of the session cwd in the banner chrome (`None` before
    /// the boundary injects it). Set once at startup, but cheap enough to
    /// fingerprint that a late injection cannot leave a stale banner.
    cwd_len: Option<usize>,
    /// Live in-progress reply length (`None` when nothing is streaming).
    streaming_len: Option<usize>,
    /// The open thinking phase's length (`None` outside one), so a thought
    /// streaming under the overlay invalidates the tail like a streaming tool's
    /// output does — Ctrl+O mid-think follows it instead of freezing
    /// (`docs/ui/thinking-stream.md`).
    reasoning_len: Option<usize>,
    /// The live tool queue's shape: `(number of live calls, each call's status
    /// + output length)`. A **parallel batch** shrinks as calls commit (also
    /// bumping `history_len`), flips `Waiting`→`Running` per cell as workers
    /// start, and — with several running at once — any cell's **output length**
    /// changes while it streams
    /// ([`zeroth_model::events::StreamEvent::ToolOutput`]). So Ctrl+O rebuilds
    /// and tails the live output rather than freezing a snapshot
    /// (`docs/ui/tool-streaming.md`); see `docs/tools/parallel-tools.md`.
    pub(super) tool_queue: (usize, Vec<(ToolStatus, usize)>),
    /// The running call's revision ([`App::tool_revision`]): a terminal
    /// session's same-length redraw (`45%` → `46%`), or a refined header,
    /// changes none of the lengths above (`docs/tools/interactive-shell.md`).
    tool_revision: u64,
    /// The round's drafts' revision: a `write` streaming into its cell moves no
    /// length above, and the overlay follows it like streaming tool output
    /// (`docs/ui/write-streaming.md`).
    drafts_revision: u64,
    /// Counts kept separately for follow-up entries and messages handed to the
    /// running turn: reclaiming a steer changes its label even when the total is
    /// equal. Both matter, because pushing onto `App::steered` changes neither
    /// history length nor tool queue — a signature blind to it would leave the
    /// overlay frozen on a page that no longer matches the strip
    /// (`docs/input/queue.md`).
    queued_len: (usize, usize),
    backtrack_selected: Option<usize>,
    /// The subagent roster's mutation counter. A live agent streaming (its tree
    /// counters, its Ctrl+O cell) invalidates the tail exactly like a streaming
    /// tool (docs/agents/agent-tool.md).
    agents_generation: u64,
}

/// Above this many history items the boundary stops warming the transcript.
const WARM_MAX_ITEMS: usize = 500;

impl TranscriptSig {
    fn of(app: &App, width: u16) -> Self {
        let queue = app.tool_queue();
        let live_calls = queue
            .iter()
            .map(|tool| (tool.status, tool.output.len()))
            .collect();
        let session = app.host.session.as_ref();
        Self {
            generation: app.history_generation(),
            theme: super::palette::active_theme(),
            width,
            history_len: app.conversation.history.len(),
            cwd_len: session.map(|s| s.cwd.len()),
            streaming_len: app.streaming_text().map(str::len),
            reasoning_len: app.reasoning().map(str::len),
            tool_queue: (queue.len(), live_calls),
            tool_revision: app.tool_revision(),
            drafts_revision: app.tool_drafts().revision(),
            queued_len: (app.composer.queued.len(), app.steered.len()),
            backtrack_selected: app.composer.backtrack.selected,
            agents_generation: app.agents_generation(),
        }
    }
}

impl TranscriptCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop the entire cache, rendered transcript included. Not part of the
    /// overlay lifecycle (the cache is deliberately retained across closes so
    /// reopening stays O(live tail)); this is for callers that want the memory
    /// back.
    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// Pre-render the frozen prefix at the boundary, before any overlay draw —
    /// after a `/resume` load and after each committed item — so Ctrl+O finds
    /// every history item already rendered and pays only for the live tail. When
    /// nothing changed this is a handful of integer compares.
    ///
    /// A **width-only** mismatch is skipped on purpose: resize events arrive in
    /// bursts (a drag delivers dozens), and a full O(history) re-render per event
    /// would freeze the loop. The first overlay draw at the new width pays the
    /// rebuild instead, behind the still-painted inline screen.
    pub fn warm(&mut self, app: &App, width: u16) {
        // Beyond this many history items, loop-bottom warm stops pre-rendering.
        // A 10,000-turn session's transcript is tens of megabytes; Ctrl+O can
        // build it on demand and the live conversation only draws the tail. The
        // memory goal (`docs/ops/performance.md`) needs idle resume to stay flat,
        // not to pay for a view nobody opened.
        if app.conversation.history.len() > WARM_MAX_ITEMS {
            return;
        }
        let session_cwd = app.host.session.as_ref();
        let same_content = self.key.as_ref().is_some_and(|k| {
            k.generation == app.history_generation()
                && k.theme == super::palette::active_theme()
                && k.cwd.as_deref() == session_cwd.map(|s| s.cwd.as_str())
        });
        if same_content && self.key.as_ref().is_some_and(|k| k.width != width) {
            return;
        }
        if self.ensure_frozen(app, width) {
            self.expanded = None;
            // The tail was chopped off (or the prefix reset), so the next
            // refresh must rebuild it even if the volatile signature matches.
            self.fingerprint = None;
        }
    }

    /// Bring the frozen prefix up to date with `app.conversation.history` at
    /// `width`: reset it when [`FrozenKey`] mismatches, then render and append
    /// any items not yet cached. Returns whether anything changed; if so,
    /// `store` holds **only** chrome + frozen items (the live tail was chopped
    /// off) and the caller must rebuild the tail.
    fn ensure_frozen(&mut self, app: &App, width: u16) -> bool {
        let generation = app.history_generation();
        let session = app.host.session.as_ref();
        let theme = super::palette::active_theme();
        let up_to_date = self.key.as_ref().is_some_and(|k| {
            k.generation == generation
                && k.width == width
                && k.theme == theme
                && k.cwd.as_deref() == session.map(|s| s.cwd.as_str())
        });
        if !up_to_date {
            self.key = Some(FrozenKey {
                generation,
                width,
                cwd: session.map(|s| s.cwd.clone()),
                theme,
            });
            // The banner tops the transcript just as it tops the inline
            // conversation (docs/ui/header.md): the overlay mirrors real
            // scrollback, so Ctrl+O never hides it.
            self.store.clear();
            self.store.extend(header_lines_plain(app, width));
            self.store.extend([Line::default()]);
            self.banner_rows = self.store.len();
            self.prefix_rows = self.banner_rows;
            self.rendered.clear();
            self.highlighted = None;
        } else if self.rendered.len() == app.conversation.history.len() {
            return false;
        } else {
            self.store.truncate(self.prefix_rows);
        }
        // Append the items not yet rendered — all of them after a reset. The
        // generation guarantees the cached prefix is a prefix of `history`.
        for index in self.rendered.len()..app.conversation.history.len() {
            let item = &app.conversation.history[index];
            let (rows, user_rows) = if matches!(item, HistoryItem::Summary(_)) {
                let mut rows = super::status::review_turn_summary_lines(
                    &app.conversation.history,
                    index,
                    width,
                    app.path_display(),
                );
                rows.push(Line::default());
                (rows, None)
            } else {
                render_item(item, width, app.path_display())
            };
            self.prefix_rows += rows.len();
            self.rendered.push(RenderedItem {
                rows: rows.len(),
                user_rows,
            });
            self.store.extend(rows);
            #[cfg(test)]
            {
                self.item_renders += 1;
            }
        }
        true
    }

    /// Apply the backtrack preview's REVERSED highlight to the selected user
    /// message's rows: an in-place style diff over the frozen prefix (undo the
    /// previous span, style the new one) that mirrors what a from-scratch build
    /// would style, so stepping the selection never re-renders.
    fn restyle_selection(&mut self, app: &App) {
        let target = app.composer.backtrack.selected.and_then(|ordinal| {
            let mut row = self.banner_rows;
            let mut seen = 0usize;
            self.rendered.iter().find_map(|item| {
                let span = item.user_rows.filter(|_| seen == ordinal).map(|count| {
                    let start = row;
                    start..start + count
                });
                if item.user_rows.is_some() {
                    seen += 1;
                }
                row += item.rows;
                span
            })
        });
        if self.highlighted != target {
            if let Some(previous) = self.highlighted.take() {
                self.store.set_reversed(previous, false);
            }
            if let Some(next) = target.as_ref() {
                self.store.set_reversed(next.clone(), true);
            }
            self.highlighted = target.clone();
        }
        self.selection = target;
    }

    /// Rebuild the live tail above the frozen prefix: in-progress assistant
    /// text, then every live tool call — the running one plus any `⎿ Waiting…`
    /// siblings of a parallel batch, in order, so Ctrl+O shows the whole live
    /// picture and never hides a waiting call (docs/tools/parallel-tools.md) —
    /// then the still-queued backlog ([`queued_lines`]' inset rows,
    /// docs/input/queue.md). If nothing follows the banner, the placeholder is
    /// added.
    fn build_tail(&mut self, app: &App, width: u16) {
        if let Some(text) = app.streaming_text()
            && !text.is_empty()
        {
            self.store
                .extend(message_lines(Role::Assistant, text, width));
            self.store.extend([Line::default()]);
        }
        // An open thinking phase in full; the pager has no row budget, unlike
        // the strip's windowed block (docs/ui/thinking-stream.md).
        if let Some(text) = app.reasoning() {
            self.store.extend(reasoning_live_full_lines(text, width));
            self.store.extend([Line::default()]);
        }
        // The live agent group's members expand into their own `● Agent(…)`
        // cells, activity live, ahead of the tool queue — the strip's order
        // (docs/agents/agent-tool.md). Committed groups render from history.
        if let Some(live) = app.agent_group() {
            for id in &live.ids {
                let Some(run) = app.agent(id) else {
                    continue;
                };
                self.store.extend(agent_cell_lines(
                    &AgentCellView::of_run(run),
                    width,
                    app.path_display(),
                ));
                self.store.extend([Line::default()]);
            }
        }
        self.store.extend(live_call_full_lines(
            app.tool_queue(),
            app.tool_drafts(),
            width,
            app.path_display(),
        ));
        let pending = !app.composer.queued.is_empty() || !app.steered.is_empty();
        if pending {
            self.store.extend(queued_lines(app, width));
            self.store.extend([Line::default()]);
        }
        if self.store.len() == self.banner_rows {
            self.store.extend([Line::from(Span::styled(
                TOOL_VIEW_EMPTY.to_string(),
                Style::new().fg(tool_dim_color()),
            ))]);
        }
    }

    /// Rebuild whatever changed since the last call — nothing when the
    /// signature matches, otherwise the frozen-prefix append, selection restyle
    /// and live tail (see the struct docs).
    fn refresh(&mut self, app: &App, width: u16) {
        let sig = TranscriptSig::of(app, width);
        if self.fingerprint.as_ref() == Some(&sig) {
            return;
        }
        self.expanded = None;
        if !self.ensure_frozen(app, width) {
            // Only the volatile tail changed: drop it, keep the prefix.
            self.store.truncate(self.prefix_rows);
        }
        self.restyle_selection(app);
        self.build_tail(app, width);
        self.fingerprint = Some(sig);
        #[cfg(test)]
        {
            self.builds += 1;
        }
    }

    /// The complete, owned transcript rows — rebuilding first only when stale.
    /// Use [`Self::render`] to paint a pager without materializing every row.
    pub fn lines(&mut self, app: &App, width: u16) -> &[Line<'static>] {
        self.refresh(app, width);
        self.expanded
            .get_or_insert_with(|| self.store.owned_range(0..self.store.len()))
    }

    /// Paint the pager from compact rows, expanding only the visible window.
    /// Warming and scrolling keep the whole transcript without holding a
    /// `String` and a full `Style` for every highlighted token.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer, app: &App) {
        self.refresh(app, area.width);
        // A caller may have asked for every owned row via `lines`; the pager
        // needs only a window, so release that compatibility view.
        self.expanded = None;
        let count = self.store.len();
        let body = tool_view_body_rows(area.height);
        let scroll = app.pager.tool_scroll.min(count.saturating_sub(body));
        let end = (scroll + body).min(count);
        render_tool_view_window(area, buf, app, count, self.store.range(scroll..end));
    }

    /// The cached row count (for clamping the scroll) — no borrow held.
    pub fn line_count(&mut self, app: &App, width: u16) -> usize {
        self.refresh(app, width);
        self.store.len()
    }

    /// The cached backtrack-preview selection range, rebuilding first if stale.
    pub fn selection(&mut self, app: &App, width: u16) -> Option<Range<usize>> {
        self.refresh(app, width);
        self.selection.clone()
    }
}

/// Every live call of a conversation, expanded for the pager with a blank row
/// after each: the queue's cells in order — a queued previewed call with the
/// whole file it streamed under its `Waiting…`/`Running…` corner — then each
/// call still being generated, every line so far
/// (`docs/ui/write-streaming.md`). The main transcript's tail and an agent's
/// share this one walk, so both pagers show a streaming file alike.
fn live_call_full_lines(
    queue: &VecDeque<ToolCall>,
    drafts: &zeroth_model::drafts::ToolDrafts,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut adopted = drafts.queued();
    for call in queue {
        let previewed = zeroth_model::drafts::previewed_display(&call.name)
            .then(|| adopted.next())
            .flatten();
        let waits_or_runs = matches!(call.status, ToolStatus::Waiting | ToolStatus::Running);
        match (previewed, waits_or_runs) {
            (Some(draft), true) => lines.extend(draft_cell_lines(
                draft,
                Some(call),
                None,
                width,
                paths,
                true,
            )),
            _ => lines.extend(tool_full_lines(call, width, paths)),
        }
        lines.push(Line::default());
    }
    for draft in drafts.previews() {
        lines.extend(draft_cell_lines(draft, None, None, width, paths, true));
        lines.push(Line::default());
    }
    lines
}

/// Where the transcript scroll must sit to show `target` in a `viewport`-row
/// window: at its top when it lies above, down just enough when it lies below,
/// unchanged when already visible — and at its top when it is taller than the
/// window.
pub(super) fn scroll_into_view(current: usize, target: &Range<usize>, viewport: usize) -> usize {
    if target.start < current {
        return target.start;
    }
    if target.end > current + viewport {
        return target.end.saturating_sub(viewport).min(target.start);
    }
    current
}

/// The `tool_scroll` that brings a backtrack preview's `selection` into a
/// `screen_height`-row pager, given the `current` scroll — or `None` without a
/// selection. Pure over the range, so the draw loop can pass a cached selection
/// ([`TranscriptCache::selection`]) instead of rebuilding.
#[must_use]
pub fn backtrack_scroll_for(
    selection: Option<Range<usize>>,
    current: usize,
    screen_height: u16,
) -> Option<usize> {
    let range = selection?;
    let viewport = tool_view_body_rows(screen_height);
    Some(scroll_into_view(current, &range, viewport))
}

/// The overlay draw's scroll decision while a backtrack preview is active: the
/// `tool_scroll` that brings the highlighted user message into the pager's body
/// window, or `None` with no selection. Convenience over
/// [`backtrack_scroll_for`] that builds the selection itself (the draw loop
/// reuses [`TranscriptCache`]). See `docs/input/backtrack.md`.
#[must_use]
pub fn backtrack_scroll(app: &App, width: u16, screen_height: u16) -> Option<usize> {
    backtrack_scroll_for(
        transcript_selection(app, width),
        app.pager.tool_scroll,
        screen_height,
    )
}

/// The pager's title row: `/ ` tiled across the width (a `/` on every even
/// column) with `/ Transcript` overlaid from the left edge, all dim — the
/// ordinary sheet header, not spaced caps.
fn tool_view_header(width: u16) -> Line<'static> {
    overlay_header(TOOL_VIEW_TITLE, width)
}

/// A full-screen overlay's title row: the slash tiling with `title` overlaid
/// from the left edge, all dim — shared by the transcript pager, the `/resume`
/// picker and both Ctrl+D pages.
pub(super) fn overlay_header(title: &str, width: u16) -> Line<'static> {
    // Cut by display columns, not characters: the Ctrl+D title may carry an
    // agent's description, whatever the model wrote — CJK included — and a cut
    // at `width` characters can be twice the row wide.
    let mut text = super::wrap::truncate_cols(&format!("/ {title}"), width as usize);
    // The tiling opens with a blank after the title so it never glues a `/`
    // onto the title's last character. An agent's description can end on either
    // parity, whereas every spaced-caps title ends on the same one.
    let start = cols(&text);
    text.extend((start..width as usize).map(|col| {
        if (col - start).is_multiple_of(2) {
            ' '
        } else {
            '/'
        }
    }));
    Line::from(Span::styled(text, Style::new().fg(tool_dim_color())))
}

/// The pager's bottom rule: a dim `─` separator carrying the scroll position as
/// a right-aligned ` {pct}% ` one dash in from the right edge — 0% at the top,
/// 100% at the bottom (or whenever everything fits). This is the transcript
/// overlay's bottom bar.
pub(super) fn tool_view_separator(width: u16, scroll: usize, max: usize) -> Line<'static> {
    labeled_separator(width, scroll, max, None)
}

/// [`tool_view_separator`] with a `lead` set into the rule's left end, one dash
/// in — the Ctrl+D view's `5 messages · ≈1.2k tokens` summary
/// (`docs/architecture/context.md`). The percentage keeps its place; a lead the
/// rule cannot hold beside it, separated by a dash, is omitted whole rather than
/// cut.
pub(super) fn labeled_separator(
    width: u16,
    scroll: usize,
    max: usize,
    lead: Option<&str>,
) -> Line<'static> {
    let pct = if max == 0 {
        100
    } else {
        // 四舍五入到整百分比。
        (scroll.min(max) * 100).div_ceil(max).min(100)
    };
    rule_with_labels(width, lead, &format!(" {pct}% "))
}

/// A dim full-width `─` rule with `label` embedded right-aligned one dash in
/// from the edge — the bottom bar shared by the transcript pager (scroll
/// percentage) and the `/resume` picker (selection count).
pub(super) fn rule_with_label(width: u16, label: &str) -> Line<'static> {
    rule_with_labels(width, None, label)
}

/// [`rule_with_label`] with an optional `lead` label set in from the left edge
/// the way `label` is set in from the right ([`labeled_separator`]). Both are
/// placed one cell per character.
fn rule_with_labels(width: u16, lead: Option<&str>, label: &str) -> Line<'static> {
    let width = width as usize;
    let mut rule = vec!['─'; width];
    let start = width.saturating_sub(cols(label) + 1);
    for (offset, ch) in label.chars().enumerate() {
        if let Some(cell) = rule.get_mut(start + offset) {
            *cell = ch;
        }
    }
    if let Some(lead) = lead {
        let lead = format!(" {lead} ");
        // A dash before the lead, and at least one between it and `label`.
        if cols(&lead) + 2 <= start {
            for (offset, ch) in lead.chars().enumerate() {
                if let Some(cell) = rule.get_mut(1 + offset) {
                    *cell = ch;
                }
            }
        }
    }
    Line::from(Span::styled(
        rule.into_iter().collect::<String>(),
        Style::new().fg(tool_dim_color()),
    ))
}

/// Render the full-screen tool-output view — the Ctrl+T transcript pager: the
/// slash-tiled title row, the scrolling conversation transcript (messages plus
/// every tool call's full output) windowed by `App::tool_scroll` (clamped so it
/// cannot run past the end), `~` filler on body rows past its end, then the
/// percentage separator and the dim key-hint rows. Pure; `term.rs` paints it
/// onto the overlay.
pub fn render_tool_view(area: Rect, buf: &mut Buffer, app: &App, lines: &[Line<'static>]) {
    let body = tool_view_body_rows(area.height);
    let scroll = app.pager.tool_scroll.min(lines.len().saturating_sub(body));
    let visible = lines.iter().skip(scroll).take(body).cloned().collect();
    render_tool_view_window(area, buf, app, lines.len(), visible);
}

/// The shared pager chrome and body painter. The compact cache hands in a
/// borrowed viewport; the standalone renderer hands in owned rows.
fn render_tool_view_window(
    area: Rect,
    buf: &mut Buffer,
    app: &App,
    line_count: usize,
    mut visible: Vec<Line<'_>>,
) {
    let [title_area, body_area, separator_area, hints_area] = Layout::vertical([
        Constraint::Length(TOOL_VIEW_TITLE_ROWS),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(TOOL_VIEW_FOOTER_ROWS - 1),
    ])
    .areas(area);

    Paragraph::new(tool_view_header(area.width)).render(title_area, buf);

    // Rows are built at the full width, which this split preserves.
    let max = line_count.saturating_sub(body_area.height as usize);
    let scroll = app.pager.tool_scroll.min(max);
    visible.resize_with(body_area.height as usize, || Line::from(TOOL_VIEW_FILL));
    Paragraph::new(visible.clone()).render(body_area, buf);
    super::paint_card_backgrounds(&visible, body_area, buf);

    let bar = tool_view_separator(area.width, scroll, max);
    Paragraph::new(bar).render(separator_area, buf);

    let dim = Style::new().fg(tool_dim_color());
    // During a backtrack preview the close-hint row shows the preview's keys
    // instead (highlighted-pager footer — docs/input/backtrack.md); the scroll
    // keys above keep working either way. Outside a preview the row tells the
    // truth about Esc: when Esc would *begin* the preview (idle, with a previous
    // user message — the shared `App::overlay_esc_backtracks`, the very
    // predicate the key arm guards on), the hint reads `esc to edit prev` and
    // drops Esc from the quit keys. Only when Esc genuinely closes the overlay
    // does the classic `q/esc/ctrl+o to quit` stand.
    let closing = if app.composer.backtrack.selected.is_some() {
        TOOL_VIEW_HINT_BACKTRACK
    } else if app.overlay_esc_backtracks() {
        TOOL_VIEW_HINT_QUIT_EDIT
    } else {
        TOOL_VIEW_HINT_QUIT
    };
    Paragraph::new(vec![
        Line::from(Span::styled(TOOL_VIEW_HINT_KEYS.to_string(), dim)),
        Line::from(Span::styled(closing.to_string(), dim)),
    ])
    .render(hints_area, buf);
}
