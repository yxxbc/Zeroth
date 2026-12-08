//! Painting the live region: the streaming strip above the input box, the box
//! itself, and the band below it.
//!
//! Every commit clears and repaints this region inside one synchronized frame,
//! so no flushed state ever lacks the box (`docs/ui/flicker.md`). The strip's
//! preview shows a running tool's whole cell — the parallel batch in
//! `docs/tools/parallel-tools.md`, a streaming command's tail in
//! `docs/ui/tool-streaming.md`.

use super::agent::{agent_view_preview_lines, agent_view_rule_label};
use super::file_cell::draft_cell_lines;
use super::layout::{
    fit_preview_rows, input_box, key_onboarding_rows, live_layout, model_picker_rows,
    strip_other_rows, view_split,
};
use super::theme::*;
use super::tool::{
    ctrl_b_hint, is_command_tool, live_tool_lines, result_row, running_command_lines,
    shell_running_line,
};
use super::wrap::cols;
use super::*;
use unicode_width::UnicodeWidthChar;

/// Split one wrapped input row into spans: the Ctrl+R match previews in
/// [`SEARCH_HIGHLIGHT`], the pasted-picture placeholders (`[Image #N]`) in the
/// link dress and carrying their picture's `file://` target — the screen-owning
/// mode's click opens it, and a terminal with OSC 8 opens it on its own
/// (`docs/input/image-paste.md`). `row` is the text of the row whose byte range
/// into the whole input is `range`; `highlights` are sorted, non-overlapping
/// byte ranges into that same input ([`App::search_highlight_ranges`], a match
/// may span wrapped rows). With no marks the row comes back as one plain span.
fn input_row_spans(
    app: &App,
    row: &str,
    range: &Range<usize>,
    highlights: &[Range<usize>],
    selection: Option<&Range<usize>>,
) -> Vec<Span<'static>> {
    // Placeholders are whole within a row by construction (the wrapper never
    // splits one), so the row can be scanned on its own: a multi-megabyte
    // draft costs one pass per visible row, not one per row over the draft.
    let mut marks: Vec<(Range<usize>, Style)> = zeroth_text::paste::image_placeholder_ranges(row)
        .into_iter()
        .map(|range| {
            let style = link_style();
            let style = composer_image_url(app, &row[range.clone()])
                .map_or(style, |url| zeroth_text::links::linked(style, &url));
            (range, style)
        })
        .collect();
    for highlight in highlights {
        // This row's slice of the highlight.
        let start = highlight.start.clamp(range.start, range.end);
        let end = highlight.end.clamp(range.start, range.end);
        if start < end {
            marks.push((
                start - range.start..end - range.start,
                Style::new().add_modifier(SEARCH_HIGHLIGHT),
            ));
        }
    }
    // 草稿自己的选区：反色铺满，盖在正文原有的颜色上——它是「即将被替换
    // 掉的一段」，不是搜索命中那种一次性提示。搜索命中排在后面，仍然可见。
    if let Some(selection) = selection {
        let start = selection.start.clamp(range.start, range.end);
        let end = selection.end.clamp(range.start, range.end);
        if start < end {
            marks.insert(
                0,
                (
                    start - range.start..end - range.start,
                    Style::new().add_modifier(Modifier::REVERSED),
                ),
            );
        }
    }
    marks.sort_by_key(|(range, _)| range.start);
    let mut spans = Vec::new();
    let mut pos = 0;
    for (range, style) in marks {
        let start = range.start.max(pos);
        let end = range.end.min(row.len());
        if start >= end {
            continue;
        }
        if start > pos {
            spans.push(Span::raw(row[pos..start].to_string()));
        }
        spans.push(Span::styled(row[start..end].to_string(), style));
        pos = end;
    }
    if pos < row.len() {
        spans.push(Span::raw(row[pos..].to_string()));
    }
    spans
}

/// The dress a `[Image #N]` placeholder wears in the composer: the link ink,
/// underlined, so it reads as the one clickable token in a row of prose — and
/// it is one (`docs/input/image-paste.md`).
fn link_style() -> Style {
    Style::new()
        .fg(link_url_color())
        .add_modifier(Modifier::UNDERLINED)
}

/// The `file://` target of the picture a `[Image #N]` placeholder names, when
/// the paste boundary recorded it (`App::images`).
fn composer_image_url(app: &App, placeholder: &str) -> Option<String> {
    let (_, path) = app.images.iter().find(|(shown, _)| shown == placeholder)?;
    let path = path.to_str()?;
    app.path_display().file_url(path)
}

/// Render the bottom live region into `buf`. While a reply streams, the strip's
/// top row previews the in-progress line and the row below it is a blank gap, so
/// the reply never touches the rule-framed, **growing** input box; idle, the
/// strip collapses and the box sits at the top of the region. The input wraps
/// across as many rows as `area` allows; the prompt marks its first line and
/// continuation lines are indented to align under it. When the input is taller
/// than the box, it scrolls internally to keep the **cursor's wrapped row** in
/// view (`input_scroll` follows the cursor wherever the user has moved it).
pub fn render_live(area: Rect, buf: &mut Buffer, app: &App) {
    render_live_with_preview(area, buf, app, None);
}

/// The streaming strip's preview line(s) for `app` at `width` — exactly what the
/// preview slot draws, and whose count is [`preview_rows`] (they must agree, so
/// the box and cursor sit right). A running backend tool previews its **whole**
/// collapsed cell (the wrapped `● name(args)` header + its `⎿ Running…` row) so a
/// long command isn't clipped and the running state shows (req 2); a running `!`
/// shell command previews one `⎿ Running… (Ns)` row (its elapsed rides here since
/// the status line is hidden); a streaming reply previews its last line — or the
/// whole forming table (docs/ui/table-streaming.md) — `stream_preview` is the
/// boundary's cheap render of it ([`StreamRender::preview`], falling back to
/// re-rendering the last line from the buffer when absent, for unit tests).
/// An **open thinking phase** previews its live block — the blinking
/// `● Thinking…` header over the tail of the chain-of-thought
/// (`docs/ui/thinking-stream.md`) — after the agent/tool branches (what is
/// genuinely executing is what the user waits on) and before the reply's,
/// which cannot be streaming while the model is still thinking; an open
/// read/search group's cell outranks it, so a thought between two reads opens
/// no block at all (`docs/ui/tool-groups.md` *Thoughts*).
/// Empty when there is nothing to preview (the pre-stream pause / idle).
///
/// `rows` is the slot the caller reserved ([`fitted_preview_rows`], or the
/// unclamped [`preview_rows`] where nothing squeezes it): the walk builds what
/// the content wants and this **trims to it**, so the drawn rows can never
/// outrun the reserved ones. Which end survives is what the preview is *of* —
/// a reply's frontier tail-follows (its newest rows are the ones still
/// arriving, `StreamRender::preview`'s own rule), while a queue of live cells
/// or a thinking block keeps its head (the running call, the `● Thinking…`
/// header — the rows that say what is happening).
pub(super) fn preview_lines(
    app: &App,
    width: u16,
    stream_preview: Option<&[Line<'static>]>,
    rows: u16,
) -> Vec<Line<'static>> {
    let rows = usize::from(rows);
    // The screen-owning mode's conversation **is** the tail, live cells
    // included: the strip above the composer keeps only the status line and
    // its tip, so nothing here has a preview to draw
    // ([`conversation_live_lines`], docs/ui/full-screen.md). An agent session
    // view is the exception — its stream is a column of its own and keeps the
    // strip's cells.
    if app.fullscreen() && app.viewed_agent().is_none() {
        return Vec::new();
    }
    if let Some(run) = app.viewed_agent() {
        // The viewed agent's own strip — fed the same boundary-built frontier
        // the main branch below gets, since its commits go through the same
        // kind of `StreamRender` (`docs/agents/agent-view-streaming.md`).
        let streaming = run.tool_queue.is_empty()
            && run.drafts().previews().next().is_none()
            && run.reasoning().is_none();
        trim_preview(
            agent_view_preview_lines(run, app.pulse(), width, stream_preview, app.path_display()),
            rows,
            streaming,
        )
    } else if app.agent_group().is_some() || !app.tool_queue().is_empty() {
        trim_preview(preview_tool_lines(app, width), rows, false)
    } else if app.tool_drafts().previews().next().is_some() {
        // A `write` the model is still generating, its file streaming into
        // the cell (docs/ui/write-streaming.md) — before any batch exists, so
        // it never meets the queue above, and after the backend closed any
        // thinking phase, so it never meets the block below. Under the open
        // read/search group, which a scratchpad write streams into instead
        // of a cell of its own (docs/ui/tool-groups.md *Scratchpad edits*).
        trim_preview(drafting_lines(app, width), rows, false)
    } else {
        let group = open_group_lines(app, width);
        if !group.is_empty() {
            // Between rounds — the reads resolved, the model writing its
            // next call — the open group's cell stays up, its bullet still
            // blinking: the next call may well be another read. It holds the
            // slot alone through a thought too, which opens no block while
            // the group is up: the status line says the model is thinking
            // and Ctrl+O shows the text (docs/ui/tool-groups.md *Thoughts*).
            trim_preview(group, rows, false)
        } else if let Some(text) = app.reasoning() {
            trim_preview(
                super::reasoning::live_reasoning_lines_with_tokens(
                    text,
                    app.reasoning_tokens(),
                    app.pulse(),
                    width,
                    None,
                ),
                rows,
                false,
            )
        } else if let Some(lines) = stream_preview {
            trim_preview(lines.to_vec(), rows, true)
        } else {
            trim_preview(
                app.streaming_text()
                    .filter(|t| !t.is_empty())
                    .map(|text| {
                        message_lines(Role::Assistant, text, width)
                            .pop()
                            .unwrap_or_default()
                    })
                    .into_iter()
                    .collect(),
                rows,
                true,
            )
        }
    }
}

/// The live cells that belong at the **end of the conversation** in the
/// screen-owning mode: the running tool/agent/write cell, the open read group,
/// or an open thinking phase's block — the same content the inline strip
/// previews, growing in the transcript instead of sitting in a fixed slot above
/// the composer (`docs/ui/thinking-stream.md`, `docs/ui/tool-streaming.md`).
/// Appended after the streaming reply, so a turn's cells appear in the order it
/// produced them and scroll with it; when the phase or call settles, its
/// committed line takes their place.
///
/// Empty in the inline mode (a committed row cannot be taken back, so the live
/// block stays in the strip) and in an agent session view (which keeps its own
/// strip). The reasoning block here is the **whole** thought, not the strip's
/// three-row tail — that is the point of putting it in the conversation.
#[must_use]
pub fn conversation_live_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    conversation_live_lines_with_reasoning_expanded(app, width, false)
}

/// [`conversation_live_lines`] with explicit expansion state for the live
/// thinking block: collapsed by default (bounded tail preview), expandable on click.
#[must_use]
pub fn conversation_live_lines_with_reasoning_expanded(
    app: &App,
    width: u16,
    reasoning_expanded: bool,
) -> Vec<Line<'static>> {
    if !app.fullscreen() || app.viewed_agent().is_some() {
        return Vec::new();
    }
    // The precedence is `preview_lines`'s — what is genuinely executing wins,
    // then a forming write, then the open group, then the thought.
    // 全屏的 live 块长在会话流里，所以跟着会话的层级走（`docs/ui/redesign.md`
    // §1.3.1）：工具是第 2 级，思考是第 1 级。提交后同一份内容换成 rail 卡，
    // 缩进不变，不会跳一列。
    if app.agent_group().is_some() || !app.tool_queue().is_empty() {
        return indented(
            preview_tool_lines(app, width),
            super::conversation::TOOL_INDENT,
        );
    }
    if app.tool_drafts().previews().next().is_some() {
        return indented(drafting_lines(app, width), super::conversation::TOOL_INDENT);
    }
    let group = open_group_lines(app, width);
    if !group.is_empty() {
        return indented(group, super::conversation::TOOL_INDENT);
    }
    match app.reasoning() {
        Some(text) if reasoning_expanded => indented(
            super::reasoning::live_reasoning_stream_lines_with_tokens(
                text,
                app.reasoning_tokens(),
                app.pulse(),
                width,
                Some(true),
            ),
            LEVEL_INDENT,
        ),
        Some(text) => indented(
            super::reasoning::live_reasoning_lines_with_tokens(
                text,
                app.reasoning_tokens(),
                app.pulse(),
                width,
                Some(false),
            ),
            LEVEL_INDENT,
        ),
        None => Vec::new(),
    }
}

/// 把一整块右移 `cols` 列——会话流里的层级缩进，见 [`LEVEL_INDENT`]。
fn indented(mut lines: Vec<Line<'static>>, cols: usize) -> Vec<Line<'static>> {
    if cols == 0 {
        return lines;
    }
    let pad = " ".repeat(cols);
    for line in &mut lines {
        line.spans.insert(0, Span::raw(pad.clone()));
    }
    lines
}

/// The strip while the model generates a `write`: the open group — which a
/// write into the scratchpad joins, counting its lines as they arrive — over
/// the cells of the writes that are no part of it, among them one whose path
/// is not out yet (`docs/ui/tool-groups.md` *Scratchpad edits*). The one walk
/// [`preview_lines`] and `preview_rows` share for the branch, so the rows
/// reserved and the rows drawn agree.
pub(super) fn drafting_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let mut lines = open_group_lines(app, width);
    for draft in app
        .tool_drafts()
        .previews()
        .filter(|draft| !app.is_group_draft(draft))
    {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(draft_cell_lines(
            draft,
            None,
            Some(app.pulse()),
            width,
            app.path_display(),
            false,
        ));
    }
    lines
}

/// The open collapsed group's live cell in the strip — empty when no group is
/// open (or **Verbose output** is on). The one call [`preview_lines`] and
/// `preview_rows` share for the branches the group shows in alone, so the
/// rows reserved and the rows drawn agree (`docs/ui/tool-groups.md`).
pub(super) fn open_group_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    super::tool_group::live_group_lines(app, width, Some(app.pulse()), true)
}

/// Trim built preview rows to the `rows` the strip reserved — from the front
/// when the newest rows are the point (`tail`), off the end otherwise. A no-op
/// while the slot is big enough, which is every terminal that isn't cramped.
fn trim_preview(mut lines: Vec<Line<'static>>, rows: usize, tail: bool) -> Vec<Line<'static>> {
    if lines.len() > rows {
        if tail {
            lines.drain(..lines.len() - rows);
        } else {
            lines.truncate(rows);
        }
    }
    lines
}

/// One live call's strip rows: a `!` shell run's single `⎿ Running… (Ns)`
/// row, a running backend command tool (`bash`) **tailing its streamed
/// output** (`running_command_lines` — the header + last lines + a
/// `+N lines (Ns · wait …)` clock row, or `⎿ Running… (Ns · wait …)`
/// before any output, `docs/ui/tool-streaming.md`), else the plain live
/// cell whose running bullet pulses (`docs/ui/tool-pulse.md`).
///
/// The one renderer for a live cell, shared by the main strip
/// ([`preview_tool_lines`]) and the **agent session view's**
/// ([`super::agent::agent_view_preview_lines`]) — a subagent's running
/// command tails its output exactly like the main turn's, which a second
/// thinner copy of this walk did not (`docs/agents/agent-view-streaming.md`).
/// `elapsed` is the **running command's own** runtime — what every `(Ns)`
/// here shows: the main strip's boundary-injected [`App::command_elapsed`],
/// the agent view's [`AgentRun::command_elapsed`](zeroth_context::agents::AgentRun::command_elapsed)
/// — never the turn's or the agent's elapsed, which the status line counts.
/// `live` is that session's running call's live rows and when each last
/// changed ([`App::live_tail`], [`AgentRun::live_tail`](zeroth_context::agents::AgentRun::live_tail)),
/// which the command tail's window follows (`docs/ui/tool-streaming.md`).
///
/// `draft` is the call's adopted draft when it is a previewed call the
/// round streamed (`docs/ui/write-streaming.md`): a queued `Write` keeps the
/// head of the file it streamed under its `Waiting…`/`Running…` corner
/// instead of the bare row, so the cell does not collapse and grow back when
/// it resolves.
pub(super) fn live_call_lines(
    tool: &ToolCall,
    draft: Option<&zeroth_model::drafts::ToolDraft>,
    live: &LiveTail,
    elapsed: Duration,
    pulse: Duration,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    if let Some(draft) = draft
        && matches!(tool.status, ToolStatus::Waiting | ToolStatus::Running)
    {
        return draft_cell_lines(draft, Some(tool), Some(pulse), width, paths, false);
    }
    if tool.shell && tool.status == ToolStatus::Running {
        return vec![shell_running_line(elapsed)];
    }
    if is_command_tool(tool) && tool.status == ToolStatus::Running {
        return running_command_lines(tool, live, elapsed, pulse, width, paths);
    }
    live_tool_lines(tool, width, pulse, paths)
}

/// The live tool queue rendered as preview rows: each call's collapsed cell,
/// blank-line-separated so a **parallel batch** reads like the committed
/// scrollback (the running call live, each not-yet-started sibling a dim
/// `⎿ Waiting…` cell — `docs/tools/parallel-tools.md`). A running backend `bash` cell
/// that has streamed output **tails** it — the header + last lines + a
/// `+N lines (Ns · wait …)` clock row (`running_command_lines`; the mock,
/// `docs/ui/tool-streaming.md`) — before any output arrives it is the
/// `⎿ Running… (Ns · wait …)` row, the same clock on the corner row. A
/// lone `!` shell run collapses to its single
/// `⎿ Running… (Ns)` row (the elapsed rides the preview since a shell turn hides
/// the status line); the shell is never batched, so it is always the only call.
/// Shared by [`preview_lines`] (drawn) and [`preview_rows`] (sized) so the two
/// agree by construction (the strip's `debug_assert`).
pub(super) fn preview_tool_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    // The `(Ns)` a running command shows is the command's **own** runtime —
    // the boundary's per-command clock (`App::command_elapsed`, started at
    // the call's `ToolStart` / the `!` shell's launch), never the turn's
    // `elapsed` the status line counts: a `bash` call that started a minute
    // into a turn used to open on `+N lines (60s)`, the status indicator's
    // number copied under a cell that had just begun
    // (docs/ui/tool-streaming.md). Never masked — `background_hint_elapsed` is
    // the Ctrl+B hint's *gate*, blanked under a picker that keeps this strip
    // on screen. Zero until the first injection (the boundary injects before
    // every draw; a unit test may not).
    let elapsed = app.command_elapsed().unwrap_or(Duration::ZERO);
    // The shared animation phase every running bullet in this strip blinks
    // against (`docs/ui/tool-pulse.md`) — distinct from `elapsed`, which is a
    // measurement and is displayed.
    let pulse = app.pulse();
    let mut lines = Vec::new();
    // The round's live agent group leads the strip — its blue tree cell over
    // any ordinary tool cells of a mixed round (docs/agents/agent-tool.md).
    lines.extend(live_agent_group_lines(app, width));
    // The open collapsed group (docs/ui/tool-groups.md): the reads it holds and
    // the ones leading the queue are one live cell; the queue's other calls
    // keep cells of their own below it.
    let group = super::tool_group::live_group_lines(app, width, Some(pulse), true);
    let grouped = if group.is_empty() {
        0
    } else {
        zeroth_app::app::leading_group_calls(app.tool_queue(), app.path_display()).count()
    };
    if !group.is_empty() {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(group);
        // A long search can go to the background like any command — its
        // cell is the group's, so the hint hangs off the group's.
        if let Some(front) = app.tool_queue().front().filter(|_| grouped > 0)
            && front.status == ToolStatus::Running
            && let Some(hint) = ctrl_b_hint(front)
            && app
                .background_hint_elapsed()
                .is_some_and(|elapsed| elapsed >= TOOL_BACKGROUND_HINT_DELAY)
        {
            lines.push(result_row(1, hint.to_string()));
        }
    }
    // Each queued previewed call owns the next adopted draft, in queue order
    // (docs/ui/write-streaming.md) — the group's own included: a scratchpad
    // write it counts took its draft along.
    let mut drafts = app.tool_drafts().queued();
    for tool in app.tool_queue().iter().take(grouped) {
        if zeroth_model::drafts::previewed_display(&tool.name) {
            drafts.next();
        }
    }
    for tool in app.tool_queue().iter().skip(grouped) {
        if !lines.is_empty() {
            lines.push(Line::default()); // blank row between batch cells
        }
        let draft = zeroth_model::drafts::previewed_display(&tool.name)
            .then(|| drafts.next())
            .flatten();
        lines.extend(live_call_lines(
            tool,
            draft,
            app.live_tail_for(tool),
            elapsed,
            pulse,
            width,
            app.path_display(),
        ));
        // A running command (a model `bash` call or the `!` shell) can be
        // moved to the background with Ctrl+B, and a wait on a session that
        // already runs there ended — hint what the key does under the live
        // cell (`ctrl_b_hint`), but only once the command has been running a
        // few seconds (`TOOL_BACKGROUND_HINT_DELAY`), : a
        // command that finishes right away never flashes the hint (Ctrl+B
        // still works the whole time — only the hint waits). The command's
        // own elapsed is boundary-injected each frame
        // (`App::command_elapsed`). Live-only by construction: this renderer
        // never feeds scrollback commits, so the hint is never committed
        // (docs/tools/background.md).
        if tool.status == ToolStatus::Running
            && let Some(hint) = ctrl_b_hint(tool)
            && app
                .background_hint_elapsed()
                .is_some_and(|elapsed| elapsed >= TOOL_BACKGROUND_HINT_DELAY)
        {
            lines.push(result_row(1, hint.to_string()));
        }
    }
    lines
}

/// The previewed calls a round is still generating — a `write` streaming
/// into its cell (`docs/ui/write-streaming.md`) — blank-separated like a batch.
/// The one builder for the main strip ([`preview_lines`], sized by
/// `preview_rows` through the same walk) and the agent session view's
/// ([`super::agent::agent_view_preview_lines`]), so a subagent's file
/// streams exactly as the main turn's does.
pub(super) fn draft_preview_lines(
    drafts: &zeroth_model::drafts::ToolDrafts,
    pulse: Duration,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for draft in drafts.previews() {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(draft_cell_lines(
            draft,
            None,
            Some(pulse),
            width,
            paths,
            false,
        ));
    }
    lines
}

/// Every row of the streaming strip for `app` at `width`, in paint order:
/// the preview slot and its trailing gap, the status line with its hanging
/// rows — the task checklist, else the spinner tip (`docs/ui/tips.md`) — and its
/// trailing gap, the queued messages, and the toast on the last row. Exactly
/// `strip_rows(has_status, preview_n, hang_rows) + queued_rows + toast_rows`
/// lines, so the rows `live_height` / `live_layout` reserve and the rows this
/// draws agree by construction.
///
/// `preview_n` is the preview slot's size — `render_live` passes the content's
/// **full ask**, so a squeezed region's strip is taller than its rect and the
/// bottom anchor drops the head (which `ui::view_flow`'s strip branch
/// commits to scrollback instead — `docs/ui/strip-flow.md`); `render_strip_above` passes the
/// rows its own split left, where nothing flows and the list fits exactly.
pub(super) fn strip_lines(
    app: &App,
    width: u16,
    stream_preview: Option<&[Line<'static>]>,
    preview_n: u16,
) -> Vec<Line<'static>> {
    let mut lines = preview_lines(app, width, stream_preview, preview_n);
    if !lines.is_empty() {
        // The blank gap under the preview, so the reply/cell never touches
        // the status line below it (GAP_ROWS).
        lines.push(Line::default());
    }
    // The task checklist directly under the status line (inside the status
    // slot, above its trailing gap — docs/tools/task-tools.md). Built from the same
    // (app, width) as `task_rows` — the checklist's half of `hang_rows` — so
    // the reserved rows and the painted ones agree by construction.
    let tasks = super::tasks::task_lines(app, width);
    // The automation row: what a `/loop` or `/goal` is doing and when the next
    // wakeup fires (`docs/ui/schedule.md`). It outlives the turn — the whole
    // point is to be visible while the session sits idle waiting on the timer —
    // so it renders in both branches below.
    let schedule = super::schedule::schedule_lines(app, width);
    let has_status = strip_has_status(app);
    if has_status {
        // The live status line, just above the box while a turn is in flight
        // — suppressed for a `!` shell turn (has_status false), whose elapsed
        // rides the preview above. An agent session view shows the *viewed
        // agent's* synthesized status instead of the main turn's
        // (docs/agents/agent-tool.md). Either opens with the session's chosen
        // spinner style (`/spinner`, docs/ui/spinner.md). A blank row stands
        // in if the status somehow went while `has_status` said otherwise,
        // so the count still matches `strip_rows`' STATUS_ROWS.
        let line = if let Some(run) = app.viewed_agent() {
            Some(styled_status_line(
                &agent_view_status(run),
                None,
                app.spinner(),
                width,
            ))
        } else {
            // While some task is in progress the spinner wears its
            // activeForm instead of the turn's verb (docs/tools/task-tools.md).
            app.status()
                .map(|status| styled_status_line(status, app.task_verb(), app.spinner(), width))
        };
        lines.push(line.unwrap_or_default());
        // The rows hanging off the status line, in `hang_rows`' sum: the
        // lost-connection row first, right under the line whose verb it
        // explains (docs/providers/offline.md); then the checklist's `⎿` rows — Claude
        // Code's live task list (docs/tools/task-tools.md) — or, with no list and
        // no wait, the tip, once the turn has run a few seconds
        // (docs/ui/tips.md).
        lines.extend(super::offline::status_offline_lines(app, width));
        lines.extend(schedule);
        lines.extend(tasks);
        lines.extend(super::tips::status_tip_lines(app, width));
        lines.push(Line::default()); // STATUS_GAP_ROWS
    } else if !tasks.is_empty() || !schedule.is_empty() {
        // No status line to hang from (the turn is over, or a `!` shell run
        // owns the strip): the standalone block — its count line over the
        // rows — sits at the strip top instead, so a plan with work left
        // stays visible while the user reads and types (docs/tools/task-tools.md).
        // The automation row joins it here: an armed wakeup is most useful to
        // see exactly when nothing else is happening (`docs/ui/schedule.md`).
        lines.extend(schedule);
        lines.extend(tasks);
        lines.push(Line::default());
    }
    // The queued messages, styled like sent user messages (❯ bullet, dark
    // background, wrapped), stacked below the status's gap and just above the
    // box's top rule — only while a turn streams (the only time the queue is
    // non-empty). pending-input preview, in our user-message style.
    lines.extend(queued_lines(app, width));
    // The transient toast, on the strip's very last row — directly above the
    // box's top rule, below the status/queue when a turn streams and directly
    // above the box when idle. Self-clears after a few seconds (the expiry is
    // timed at the boundary). See docs/ui/toast.md.
    if toast_rows(app) > 0 {
        lines.push(toast_line(app, width));
    }
    lines
}

/// The composer's cells for one frame: its rule-framed box, the agent view's
/// right-aligned description chip, and every visible wrapped draft row with
/// its prompt/indent and Ctrl+R highlights.
fn render_composer(
    buf: &mut Buffer,
    app: &App,
    bx: &super::layout::InputBox,
    highlights: &[std::ops::Range<usize>],
) {
    let mut block = Block::new()
        .borders(Borders::TOP | Borders::BOTTOM)
        .border_style(Style::new().fg(border_color()));
    // A description is the model's own sentence, so the label is clipped to
    // half the rule before it is right-aligned into it: ratatui cuts an
    // over-wide right-aligned title off its LEFT end, which ate the whole
    // frame and lost the head of the description with it.
    if let Some(label) = app
        .viewed_agent()
        .and_then(|run| agent_view_rule_label(&run.description, bx.frame.width))
    {
        // The label as a lit chip — the theme's accent under the on-accent
        // ink, its padding spaces inside the fill — with a bare border cell
        // after it, so the rule resumes for one glyph past the text
        // (`── {description} ─`) and the chip reads as set into the frame
        // rather than dangling off its right end.
        block = block.title_top(
            Line::from(vec![
                Span::styled(
                    label,
                    Style::new()
                        .fg(agent_view_label_fg())
                        .bg(agent_view_label_bg()),
                ),
                Span::styled(
                    AGENT_VIEW_RULE_TAIL.to_string(),
                    Style::new().fg(border_color()),
                ),
            ])
            .right_aligned(),
        );
    }
    block.render(bx.frame, buf);

    // While a Ctrl+R search previews a match, the query's occurrences in it
    // light up reversed+bold ; otherwise the rows
    // render as single plain spans.
    // 草稿的选区（拖动或全选留下的）：整段反色，等下一次编辑替换它。
    let selection = app.editor.input.selection();
    let lines: Vec<Line> = bx
        .rows
        .iter()
        .zip(bx.row_ranges.iter())
        .enumerate()
        .skip(bx.scroll)
        .take(bx.text.height as usize)
        .map(|(i, (line, range))| {
            // The prompt prefixes the real first line; wrapped/continuation lines
            // get a matching-width indent so the text stays aligned under it. In
            // shell mode the absorbed `!` renders back as a red prompt (`! pwd`
            // instead of `❯ pwd` — docs/input/shell-command.md).
            let (prefix, style) = if i != 0 {
                (INDENT, Style::default())
            } else if app.shell_mode {
                (SHELL_BULLET, Style::new().fg(shell_mode_color()))
            } else {
                (PROMPT, Style::new().fg(prompt_color()))
            };
            let mut spans = vec![Span::styled(prefix, style)];
            spans.extend(input_row_spans(
                app,
                line,
                range,
                highlights,
                selection.as_ref(),
            ));
            Line::from(spans)
        })
        .collect();
    Paragraph::new(lines).render(bx.text, buf);
}

/// What occupies the footer row: the Ctrl+R search line, the `!` shell hint,
/// the primed-backtrack hint or the roster hint take the slot outright; the
/// session context line otherwise (`docs/ui/footer.md`).
fn footer_slot_line(app: &App, width: u16) -> Line<'static> {
    if let Some(search) = app.overlays.history_search.as_ref() {
        search_line(search)
    } else if app.shell_mode {
        shell_mode_line()
    } else if app.composer.backtrack.primed {
        backtrack_hint_line()
    } else if app.agent_selection().is_some() {
        agent_hint_line(app)
    } else {
        footer_line(app, width)
    }
}

/// The key the footer surface is cached on: every input `footer_line` reads —
/// session facts, the thinking/speed labels, the gauge, the background count,
/// the permission mode, and the slot-taking lines — plus the theme and width
/// (the rect holds the width too, but the key keeps it explicit).
fn footer_key(app: &App, width: u16) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    super::active_theme().hash(&mut hasher);
    width.hash(&mut hasher);
    if let Some(session) = &app.host.session {
        session.model.hash(&mut hasher);
        session.provider.hash(&mut hasher);
        session.cwd.hash(&mut hasher);
        session.git_branch.hash(&mut hasher);
        session.git_dirty.hash(&mut hasher);
    }
    app.viewed_agent_model().hash(&mut hasher);
    app.viewed_agent_running().hash(&mut hasher);
    app.thinking
        .as_ref()
        .and_then(|thinking| thinking.mode)
        .map(|mode| mode.label())
        .hash(&mut hasher);
    app.speed
        .as_ref()
        .and_then(|speed| speed.selected())
        .map(|tier| tier.label())
        .hash(&mut hasher);
    app.context_gauge().hash(&mut hasher);
    let ledger = app.usage_since_launch();
    (ledger.input, ledger.cached).hash(&mut hasher);
    app.context_usage_threshold().hash(&mut hasher);
    app.background().len().hash(&mut hasher);
    app.background_focused().hash(&mut hasher);
    app.permission_mode()
        .map(|mode| mode.label())
        .hash(&mut hasher);
    app.overlays
        .history_search
        .as_ref()
        .map(|search| (search.query.as_str(), format!("{:?}", search.state)))
        .hash(&mut hasher);
    app.shell_mode.hash(&mut hasher);
    app.composer.backtrack.primed.hash(&mut hasher);
    app.agent_selection().hash(&mut hasher);
    app.turn_steerable().hash(&mut hasher);
    app.editor.input.is_empty().hash(&mut hasher);
    app.images.len().hash(&mut hasher);
    // The footer's crest logo (`docs/ui/footer.md`) is a picture the paint
    // boundary draws from a carrier; the gate that decides whether it exists
    // (graphics available, images on, the crest chosen) must re-sign the
    // surface, and so must the mascot and the materialized path.
    zeroth_media::images::graphics_available().hash(&mut hasher);
    hasher.finish()
}

/// The key the composer surface is cached on: everything that changes its
/// cells, without hashing the draft itself ([`TextArea::revision`] is the
/// draft's own mutation counter). A cursor-only move changes `scroll` when it
/// follows the caret and nothing otherwise, which is exactly what the rendered
/// rows depend on.
fn composer_key(
    app: &App,
    bx: &super::layout::InputBox,
    highlights: &[std::ops::Range<usize>],
) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    app.editor.input.revision().hash(&mut hasher);
    // 选区不是正文的一部分（正文没变，revision 也不变），但它改变了画出来
    // 的样式，所以必须进缓存键——否则拖动时画面上什么也不会动。
    app.editor.input.selection().hash(&mut hasher);
    app.shell_mode.hash(&mut hasher);
    bx.scroll.hash(&mut hasher);
    bx.text.height.hash(&mut hasher);
    highlights.hash(&mut hasher);
    super::active_theme().hash(&mut hasher);
    app.images.hash(&mut hasher);
    app.viewed_agent()
        .map(|run| (run.id.as_str(), run.description.as_str()))
        .hash(&mut hasher);
    hasher.finish()
}

/// [`render_workspace_live_cached`] with a throwaway cache — the entry point
/// for callers that paint one frame in isolation (unit tests, the headless
/// dummy). A real draw path keeps the cache across frames.
pub fn render_workspace_live(
    area: Rect,
    buf: &mut Buffer,
    app: &App,
    stream_preview: Option<&[Line<'static>]>,
) -> SessionBarHits {
    render_workspace_live_cached(area, buf, app, stream_preview, &mut SurfaceCache::default())
}

/// Paint the streaming strip into `strip`, **bottom-anchored**: a strip whose
/// content outgrew its rows keeps its *last* ones — the newest streamed rows,
/// the `+N lines` footer, the status line — and its head goes to scrollback
/// through `ui::view_flow`'s strip branch rather than nowhere at all
/// (`docs/ui/strip-flow.md`). A no-op reshuffle while everything fits, which is
/// every terminal with room for the turn.
fn render_strip(
    strip: Rect,
    buf: &mut Buffer,
    app: &App,
    stream_preview: Option<&[Line<'static>]>,
    preview_n: u16,
) {
    super::view_flow::render_framed_tail(
        strip,
        buf,
        strip_lines(app, strip.width, stream_preview, preview_n),
    );
}

/// The preview rows the strip's **content** is built at in the conversation
/// view — the content's full ask ([`preview_rows`]) for the live cells that
/// reach no other buffer until they resolve (a running tool queue, an agent
/// group, a thinking block), so the rows the region cannot paint can flow
/// into scrollback instead of being trimmed away.
///
/// A streaming **reply's** frontier is the exception, and takes the reserved
/// count ([`fitted_preview_rows`]) so it contributes nothing to the flow:
/// `StreamRender` commits every completed line to scrollback as it lands, so
/// the frontier's dropped rows are not lost — they are the rows *about to be*
/// committed — and flowing a frontier that grows on every chunk would re-sign
/// the flow, and purge-rebuild the screen, once per chunk
/// (`docs/ui/strip-flow.md`).
pub(super) fn strip_content_preview_rows(app: &App, width: u16, term_height: u16) -> u16 {
    if strip_preview_is_live_cells(app) {
        preview_rows(app, width)
    } else {
        fitted_preview_rows(app, width, term_height)
    }
}

/// Whether the preview slot is showing **live cells** — a running/queued tool
/// call, a live agent group, or an open thinking phase — rather than a
/// streaming reply's frontier. What [`strip_content_preview_rows`] branches
/// on; mirrors [`preview_rows`]' own branch order.
pub(super) fn strip_preview_is_live_cells(app: &App) -> bool {
    if let Some(run) = app.viewed_agent() {
        return !run.tool_queue.is_empty()
            || run.drafts().previews().next().is_some()
            || run.reasoning().is_some();
    }
    app.agent_group().is_some()
        || !app.tool_queue().is_empty()
        || app.tool_drafts().previews().next().is_some()
        || app.reasoning().is_some()
        || app.tool_group_range().is_some()
}

/// The rows the strip's content occupies at `preview_n` preview rows —
/// [`strip_lines`]' length, without building it. The cheap early-out the flow
/// check runs on every draw tick: a strip that fits its slice cannot flow, and
/// wrapping every queued message to find that out would cost a build per frame
/// (`docs/ui/strip-flow.md`).
///
/// An over-estimate at worst, never an under-estimate: for a streaming reply's
/// frontier the caller passes the *reserved* count and the fallback build can
/// come back shorter, so "fits" here always means "fits".
pub(super) fn strip_content_rows(app: &App, width: u16, preview_n: u16) -> u16 {
    super::layout::strip_rows(
        strip_has_status(app),
        preview_n,
        super::layout::hang_rows(app, width),
    )
    .saturating_add(queued_rows(app, width))
    .saturating_add(toast_rows(app))
}

/// The key the strip's scrollback flow is **signed** on
/// (`ui::view_flow`'s `FlowSign::Frozen`, `docs/ui/strip-flow.md`): what the
/// strip is *of*, with every ticking part left out.
///
/// The strip moves on its own at the turn's 32 ms animation cadence — output
/// streams into the running cell, the elapsed and the token tally advance,
/// the bullet blinks — so signing its rows would purge-rebuild the screen
/// thirty times a second. This hashes only what a **structural** change moves:
/// which conversation is on screen, whether a turn's status line is up, each
/// queued call's name/arguments/status, the live agent group's members,
/// whether a thinking phase is open, and each `write` still being generated
/// — its path and whether it has finished (`docs/ui/write-streaming.md`). A new
/// call, a resolution, a new round or the turn ending re-signs it, and so
/// does a `write` flipping from its tail to its head; a streamed line
/// does not, so the flowed rows freeze where they were committed. (The width
/// and the flowed row count are hashed by the caller, so a resize — and any
/// change to how much overflows — re-signs too.)
pub(super) fn strip_flow_key(app: &App) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    app.overlays.agent_view.hash(&mut hasher);
    strip_has_status(app).hash(&mut hasher);
    app.reasoning().is_some().hash(&mut hasher);
    app.streaming_text().is_some().hash(&mut hasher);
    let queue = app
        .viewed_agent()
        .map_or_else(|| app.tool_queue(), |run| &run.tool_queue);
    queue.len().hash(&mut hasher);
    for call in queue {
        call.name.hash(&mut hasher);
        call.args.hash(&mut hasher);
        // `ToolStatus` is a plain enum with no payload — its debug name is a
        // stable discriminant and needs no `Hash` derive on a public type.
        format!("{:?}", call.status).hash(&mut hasher);
    }
    if let Some(group) = app.agent_group() {
        group.background.hash(&mut hasher);
        group.ids.hash(&mut hasher);
    }
    // The open collapsed group: a read joining it re-signs the strip, a
    // command's output streaming under it does not (docs/ui/tool-groups.md).
    if app.viewed_agent().is_none() {
        app.tool_group_range().hash(&mut hasher);
    }
    // A previewed call is signed on what its cell is *of* — its path, and
    // whether it shows the tail it follows while streaming or the head it
    // settles on — never on its rows: a streamed line re-signs nothing,
    // while the flip, which replaces every row, does
    // (docs/ui/write-streaming.md).
    let drafts = app
        .viewed_agent()
        .map_or_else(|| app.tool_drafts(), |run| run.drafts());
    for draft in drafts.previews() {
        draft.path().hash(&mut hasher);
        draft.finished().hash(&mut hasher);
    }
    hasher.finish()
}

/// Paint the streaming strip above a **composer-replacing** inline view — the
/// `/model` picker, the `/login` flow, the `/settings` menu, the ↓ background
/// manager band. They stand in for the composer only, so what is executing
/// stays on screen above them: the running tool's live cell, the spinner
/// status line, the queued follow-ups, the toast (`docs/providers/llm.md`,
/// `docs/tools/background.md`). `strip` is the top half of [`view_split`], whose
/// bottom half is the view's own frame; `layout::strip_above_rows` reserves
/// exactly these rows.
fn render_strip_above(
    strip: Rect,
    buf: &mut Buffer,
    app: &App,
    stream_preview: Option<&[Line<'static>]>,
) {
    // The strip here is `view_split`'s leftover, so the fit is against the
    // rows it actually got: the view's own frame is pinned and the preview
    // gives way, which is the same order `preview_budget` enforces in the
    // composer's region. Without it a tall forming table clipped the status
    // line off the bottom of its own strip.
    let preview_n = super::layout::cap_preview(
        app,
        fit_preview_rows(
            strip.height,
            preview_rows(app, strip.width),
            strip_other_rows(app, strip.width),
        ),
    );
    debug_assert_eq!(
        usize::from(preview_n),
        preview_lines(app, strip.width, stream_preview, preview_n).len(),
        "preview_rows() must equal the drawn preview_lines()"
    );
    render_strip(strip, buf, app, stream_preview, preview_n);
}

/// The composer's caret offset for a click at screen `(col, row)`, in
/// **bytes into `app.editor.input`** — the screen-owning mode's click-to-place-caret
/// (`docs/ui/full-screen.md`). `area` is the live region (the bottom
/// `live_region_height` rows). `None` when the cell is not on the composer's
/// text rows; a click on the prompt/indent seats the row's start.
///
/// It rebuilds the same `input_box` layout the frame paints with, so the
/// drawn rows and the hit test cannot drift. Wrapped rows are mapped back to
/// their source ranges; a wide glyph counts its columns. Tabs are rare in a
/// draft and the renderer expands them, so a click past a tab lands on the
/// nearest source column.
pub fn composer_cursor_at(area: Rect, app: &App, col: u16, row: u16) -> Option<usize> {
    // Pickers and pages replace the composer's frame with their own body; the
    // coordinates no longer describe the text box.
    if app.ask().is_some() || app.permission().is_some() || app.menus.config_review.is_some() {
        return None;
    }
    let band = band_rows(app, area.width);
    let queued = queued_rows(app, area.width);
    let toast = toast_rows(app);
    let footer = footer_rows(app, band);
    let agent_rows = agent_list_rows(app);
    let preview_n = fitted_preview_rows(app, area.width, area.height);
    let has_status = strip_has_status(app);
    let hang_n = super::layout::hang_rows(app, area.width);
    let bx = input_box(
        area,
        &app.editor.input,
        has_status,
        preview_n,
        hang_n,
        queued,
        toast,
        band,
        footer,
        agent_rows,
    );
    if col < bx.text.x || col >= bx.text.right() || row < bx.text.y || row >= bx.text.bottom() {
        return None;
    }
    let visual = bx.scroll + usize::from(row - bx.text.y);
    let range = bx.row_ranges.get(visual)?.clone();
    let prompt = u16::try_from(cols(PROMPT)).unwrap_or(0);
    let column = col.saturating_sub(bx.text.x).saturating_sub(prompt);
    let source = &app.editor.input.text()[range.clone()];
    let mut width = 0u16;
    let mut offset = range.start;
    for (index, ch) in source.char_indices() {
        if width >= column {
            offset = range.start + index;
            break;
        }
        width = width.saturating_add(u16::try_from(ch.width().unwrap_or(0)).unwrap_or(0));
        offset = range.start + index + ch.len_utf8();
    }
    Some(offset)
}

/// The pasted picture under a click at screen `(col, row)`, if the cell is on
/// a `[Image #N]` placeholder in the composer — the screen-owning mode's
/// click-to-open (`docs/input/image-paste.md`). `area` is the live region, as
/// for [`composer_cursor_at`]; the hit test rides the same `input_box` layout
/// and the same byte-offset mapping, so a click on a placeholder can never be
/// sent to the cell beside it.
#[must_use]
pub fn composer_image_at(area: Rect, app: &App, col: u16, row: u16) -> Option<std::path::PathBuf> {
    let offset = composer_cursor_at(area, app, col, row)?;
    let text = app.editor.input.text();
    let range = zeroth_text::paste::image_placeholder_ranges(text)
        .into_iter()
        .find(|range| range.contains(&offset))?;
    let placeholder = &text[range];
    app.images
        .iter()
        .find(|(shown, _)| shown == placeholder)
        .map(|(_, path)| path.clone())
}

/// [`render_live`], but with the streaming strip's assistant-preview line(s)
/// supplied by the caller (the boundary's cheap [`StreamRender::preview`] —
/// O(one line), or the forming table's rows) instead of re-rendering the whole
/// reply here (which was O(reply) *every animation frame* and starved the
/// status spinner — `docs/ui/markdown.md`). A `None` `stream_preview` falls back
/// to rendering the last line from the buffer, so unit tests (which don't
/// thread a `StreamRender`) keep their old behaviour; production always passes
/// `Some`, its row count injected via [`App::set_stream_preview_rows`] so
/// [`preview_rows`] sizes the same rows this draws (docs/ui/table-streaming.md).
pub fn render_live_with_preview(
    area: Rect,
    buf: &mut Buffer,
    app: &App,
    stream_preview: Option<&[Line<'static>]>,
) {
    let _ = render_workspace_live(area, buf, app, stream_preview);
}

/// [`render_workspace_live`] with a caller-owned surface cache, so a frame
/// between keystrokes reuses the composer's rows instead of rebuilding every
/// span (`ui::Scene`, `docs/research/tui-rendering.md`).
pub fn render_workspace_live_cached(
    area: Rect,
    buf: &mut Buffer,
    app: &App,
    stream_preview: Option<&[Line<'static>]>,
    cache: &mut SurfaceCache,
) -> SessionBarHits {
    // composer-replacing 页面（picker / 只读页 / modal）和 composer 一样停在
    // 104 列；条带、footer 和 roster 保持区域全宽。
    let page_width = super::layout::composer_width(area.width);
    let page = Rect {
        width: page_width,
        ..area
    };
    // The `AskUserQuestion` modal replaces the whole live region — the
    // streaming strip included, since the turn is blocked on the answers.
    // Checked first: the two modals queue behind each other, so at most one
    // is ever open. See `docs/tools/ask.md`.
    if app.ask().is_some() {
        render_ask(page, buf, app);
        return SessionBarHits::default();
    }
    // A pending tool-permission request replaces the whole live region — the
    // streaming strip included, since the turn is blocked on the answer. It
    // wins over every other inline view (it is modal). See
    // `docs/state/permissions.md`.
    if app.permission().is_some() {
        let options = render_permission(page, buf, app);
        return SessionBarHits::default().with_options(options);
    }
    // The startup review replaces the composer next — only a modal outranks
    // it, the key routing's order (`docs/state/config-review.md`). The strip keeps
    // its rows above it, like every picker's.
    if app.menus.config_review.is_some() {
        let [strip, body] = view_split(
            page,
            u16::try_from(
                super::config_review_view::config_review_lines(app, page_width, area.height).len(),
            )
            .unwrap_or(u16::MAX),
        );
        render_strip_above(strip, buf, app, stream_preview);
        render_config_review(body, buf, app);
        return SessionBarHits::default();
    }
    // The inline `/model` picker replaces the **composer** — its own framed
    // body takes the composer's rows plus the band's and the footer's — but
    // never the streaming strip: a running tool's live cell, the status line,
    // the queued messages and the toast keep their rows above it, so opening
    // `/model` mid-turn never hides the turn it was opened beside (the
    // reported bug; the ↓ manager band's rule — `docs/providers/llm.md`,
    // `docs/tools/background.md`). `model_picker_height` reserves the same sum.
    if let Some(picker) = &app.overlays.model_picker {
        let [strip, body] = view_split(page, model_picker_rows(picker, page_width, area.height));
        render_strip_above(strip, buf, app, stream_preview);
        render_model_picker(body, buf, picker);
        return SessionBarHits::default();
    }
    // The inline `/login` onboarding flow sits under the same strip.
    if let Some(onboarding) = &app.overlays.key_onboarding {
        let [strip, body] = view_split(
            page,
            key_onboarding_rows(onboarding, page_width, area.height),
        );
        render_strip_above(strip, buf, app, stream_preview);
        render_key_onboarding(body, buf, onboarding);
        return SessionBarHits::default();
    }
    // …and so does the inline `/settings` menu. See `docs/state/settings.md`.
    if app.menus.settings_picker.is_some() {
        let [strip, body] = view_split(
            page,
            super::settings_view::settings_rows(app, page_width, area.height),
        );
        render_strip_above(strip, buf, app, stream_preview);
        render_settings(body, buf, app);
        return SessionBarHits::default();
    }
    // …and the inline `/spinner` picker, the `/mascot` picker's twin — the
    // one picker whose subject is the strip it keeps above itself. See
    // `docs/ui/spinner.md`.
    if app.menus.spinner_picker.is_some() {
        let [strip, body] = view_split(
            page,
            super::spinner_view::spinner_menu_rows(app, page_width, area.height),
        );
        render_strip_above(strip, buf, app, stream_preview);
        render_spinner_picker(body, buf, app);
        return SessionBarHits::default();
    }
    // …and the inline `/theme` picker, theme picker in the family's
    // frame (its preview beside the list on a wide terminal). See
    // `docs/ui/theme.md`.
    if app.menus.theme_picker.is_some() {
        let [strip, body] = view_split(
            page,
            super::theme_view::theme_menu_rows(app, page_width, area.height),
        );
        render_strip_above(strip, buf, app, stream_preview);
        render_theme_picker(body, buf, app);
        return SessionBarHits::default();
    }
    // …and the inline `/skills` menu, the `/settings` menu's twin (its
    // compact page on a short terminal). See `docs/tools/skills.md`.
    if app.menus.skills_menu.is_some() {
        let [strip, body] = view_split(
            page,
            super::skills_view::skills_menu_rows(app, page_width, area.height),
        );
        render_strip_above(strip, buf, app, stream_preview);
        render_skills_menu(body, buf, app);
        return SessionBarHits::default();
    }
    // …and the read-only `/hooks` menu — its body is the built line count,
    // the ↓ manager band's rule. See `docs/tools/hooks-menu.md`.
    if app.menus.hooks_menu.is_some() {
        let body_h = u16::try_from(super::hooks_view::hooks_view_lines(app, page_width).len())
            .unwrap_or(u16::MAX);
        let [strip, body] = view_split(page, body_h);
        render_strip_above(strip, buf, app, stream_preview);
        render_hooks_menu(body, buf, app);
        return SessionBarHits::default();
    }
    // …and the read-only `/donate` page, its sibling — the same built-line
    // body. See `docs/ui/donate.md`.
    if app.menus.donate_picker.is_some() {
        let [strip, body] = view_split(
            page,
            super::donate_view::donate_menu_rows(app, page_width, area.height),
        );
        render_strip_above(strip, buf, app, stream_preview);
        render_donate_picker(body, buf, app);
        return SessionBarHits::default();
    }
    // …and the `/secrets` page, the same built-line body — its values
    // masked in the builder. See `docs/state/secrets.md`.
    if app.secrets_page.is_some() {
        let [strip, body] = view_split(
            page,
            super::secrets_view::secrets_menu_rows(app, page_width, area.height),
        );
        render_strip_above(strip, buf, app, stream_preview);
        render_secrets_picker(body, buf, app);
        return SessionBarHits::default();
    }
    // …and the read-only `/export` page, the `/donate` page's sibling. See
    // `docs/ui/export.md`.
    if app.menus.export_picker.is_some() {
        let [strip, body] = view_split(page, super::export_view::export_menu_rows(app, page_width));
        render_strip_above(strip, buf, app, stream_preview);
        super::export_view::render_export_picker(body, buf, app);
        return SessionBarHits::default();
    }
    // …and the read-only `/context` page, its sibling too. See
    // `docs/architecture/context-usage.md`.
    if app.menus.context_usage.is_some() {
        let [strip, body] = view_split(
            page,
            super::context_usage_view::context_usage_menu_rows(app, page_width, area.height),
        );
        render_strip_above(strip, buf, app, stream_preview);
        super::context_usage_view::render_context_usage(body, buf, app);
        return SessionBarHits::default();
    }
    // The ↓ background manager band replaces the composer (and the band/footer
    // slots below it) — but **not** the streaming strip: a running tool's live
    // cell, the status line, the queued messages and the toast keep their rows
    // above it, so opening the manager mid-turn never hides what is executing
    // (the user-reported fix). The band is pinned at the bottom with its full
    // height (`Length` wins when the clamped region can't fit both, squeezing
    // the strip first); `background_view_height` reserves the same sum. See
    // `docs/tools/background.md`.
    if app.panels.background_view.is_some() {
        let band_h =
            u16::try_from(background_view_lines(app, page_width).len()).unwrap_or(u16::MAX);
        let [strip, band] = view_split(page, band_h);
        render_strip_above(strip, buf, app, stream_preview);
        render_background_view(band, buf, app);
        return SessionBarHits::default();
    }
    // The band below the box holds the palette, the shortcuts overview, *or* the
    // `@` file picker (band_rows — mutually exclusive). Queued messages render
    // in the strip *above* the box instead; the session-context footer takes
    // the very last row unless a band displaces it, and the agent roster's
    // rows sit below it (docs/agents/agent-tool.md).
    let band = band_rows(app, area.width);
    let queued = queued_rows(app, area.width);
    let toast = toast_rows(app);
    let footer = footer_rows(app, band);
    let agent_rows = agent_list_rows(app);
    // The preview row + its gap are only reserved when there is something to
    // preview; the pre-stream pause shows status-only (no stray blank line).
    // The status row + its gap are reserved unless this is a `!` shell turn,
    // which hides the spinner status and shows its elapsed in the preview.
    // The preview line(s): a running backend tool's whole cell (wrapped header +
    // `⎿ Running…`), a shell run's `⎿ Running… (Ns)`, or the reply's last line —
    // empty during the pre-stream pause / idle. `preview_rows` is the **single
    // source of truth** the box + cursor geometry size by (`cursor_position`,
    // `main.rs`); the strip layout here uses it too, and the drawn `preview_lines`
    // must match it exactly — same state, same width, so they agree by
    // construction. The `debug_assert` catches any future drift (a desync would
    // reserve one height but paint another, unseating the box/cursor).
    let preview_n = fitted_preview_rows(app, area.width, area.height);
    debug_assert_eq!(
        usize::from(preview_n),
        preview_lines(app, area.width, stream_preview, preview_n).len(),
        "fitted_preview_rows() must equal the drawn preview_lines()"
    );
    let has_status = strip_has_status(app);
    let hang_n = super::layout::hang_rows(app, area.width);
    let [strip, band_area, _, footer_area, agent_area] = live_layout(
        area, has_status, preview_n, hang_n, queued, toast, band, footer, agent_rows,
    );
    // The strip's *content* is built at the preview's full ask, not the rows
    // the region reserved: a squeezed strip then bottom-anchors, keeping its
    // newest rows on screen while its head flows into scrollback frozen
    // (`ui::view_flow`'s strip branch, `docs/ui/strip-flow.md`). They are the
    // same list when
    // everything fits, which is the ordinary terminal.
    render_strip(
        strip,
        buf,
        app,
        stream_preview,
        strip_content_preview_rows(app, area.width, area.height),
    );

    // The input box: a top/bottom rule framing the wrapped input rows. An
    // agent session view carries the agent's description as a right-aligned
    // label on the top rule (docs/agents/agent-tool.md).
    //
    // The box is a surface of its own: a frame between keystrokes (the strip
    // still animating, a tool streaming) reuses its cells instead of walking
    // every draft row and re-resolving every placeholder/highlight span.
    let bx = input_box(
        area,
        &app.editor.input,
        has_status,
        preview_n,
        hang_n,
        queued,
        toast,
        band,
        footer,
        agent_rows,
    );
    let highlights = app.search_highlight_ranges();
    let key = composer_key(app, &bx, &highlights);
    let mut scene = Scene::new(area, cache);
    scene.surface(SurfaceId::Composer, bx.frame, key, |_, sbuf| {
        render_composer(sbuf, app, &bx, &highlights);
    });

    // The palette, the shortcuts overview, the file picker, or the skill
    // picker, pinned in the band above the box (at most one is open —
    // band_rows). Palette/file/skill sheets stop at the 104-column measure;
    // the shortcuts grid keeps the full width for its columns.
    if menu_rows(app, page_width) > 0 {
        Paragraph::new(command_menu_lines(app, page_width)).render(band_area, buf);
    } else if shortcuts_rows(app, area.width) > 0 {
        Paragraph::new(super::menu::shortcuts_for_app(
            app,
            band_area.width,
            band_area.height,
        ))
        .render(band_area, buf);
    } else if file_menu_rows(app, page_width) > 0 {
        Paragraph::new(file_menu_lines(app, page_width)).render(band_area, buf);
    } else if skill_menu_rows(app, page_width) > 0 {
        Paragraph::new(skill_menu_lines(app, page_width)).render(band_area, buf);
    }

    // The session-context footer on the region's last row — only when no band
    // is open (the band takes its place; see docs/ui/footer.md). An open Ctrl+R
    // search (docs/input/history-search.md), a `!command` shell mode
    // (docs/input/shell-command.md), a primed backtrack (docs/input/backtrack.md), or the
    // roster selection's hints (docs/agents/agent-tool.md) take the same slot with
    // their own line.
    if footer > 0 {
        // The footer is static while a turn animates: caching it means the
        // 32 ms status cadence rebuilds the strip only, not the whole
        // model/cwd/gauge row every frame.
        scene.surface(
            SurfaceId::Footer,
            footer_area,
            footer_key(app, footer_area.width),
            |area, sbuf| {
                Paragraph::new(footer_slot_line(app, area.width)).render(area, sbuf);
            },
        );
    }
    scene.compose(buf);

    // The agent roster below the footer — the persistent `● main` + `◯ …`
    // list while agents exist (docs/agents/agent-tool.md).
    if app.fullscreen() {
        return super::session_bar::render_session_bar(agent_area, buf, app);
    }
    if agent_rows > 0 {
        Paragraph::new(agent_list_lines(app, agent_area.width)).render(agent_area, buf);
    }
    SessionBarHits::default()
}
